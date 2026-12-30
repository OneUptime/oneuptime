//! Writes down how the server's own Slack and Microsoft Teams apps fare, as
//! the code that uses them tells it (#12944, Node's
//! `WorkspaceAppHealthStatus.recordOutcome`), on the one settings row:
//! `GlobalConfig.slackAppHealth` and `.microsoftTeamsAppHealth`.
//!
//! Only an app whose every setting is set learns anything: a half-set app
//! says so from its settings alone. A request refused for its signature
//! counts only when it names a Slack workspace or Enterprise organization a
//! project here is connected to (#13058), and a token the Teams bot refused
//! only from a tenant a project here is connected to (#13057): anyone can
//! send either route something that does not match. The ids connections are
//! stored under are read at most once a minute however many are refused, so
//! a flood of forged ones costs one read.
//!
//! News is decided on what this process read in the last minute, and
//! decided again on a fresh read before it is written, so two servers that
//! learn the same thing at once lose nothing but the order of their news.
//! Every write is one statement with no hooks, and leaves `updatedAt` alone.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::WorkspaceType;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;

use crate::workspace_app_health::{
    is_microsoft_teams_incoming_news, is_microsoft_teams_post_news,
    is_microsoft_teams_sign_in_news, is_refusal_counted, is_slack_exchange_news,
    is_slack_request_news, read_slack_workspace_ids, read_workspace_app_health,
    with_microsoft_teams_incoming, with_microsoft_teams_post, with_microsoft_teams_sign_in,
    with_slack_exchange, with_slack_request, write_microsoft_teams_app_health,
    write_slack_app_health, MicrosoftTeamsAppHealthEntry, MicrosoftTeamsAppSettings,
    MicrosoftTeamsIncomingOutcome, SlackAppHealthEntry, SlackAppSettings,
};
use crate::workspace_app_outcomes::{register, WorkspaceAppOutcome, WorkspaceAppOutcomeRecorder};

/// How long this process keeps what it read before it reads it again
/// (`WORKSPACE_APP_HEALTH_CACHE_TTL_MS`).
pub const WORKSPACE_APP_HEALTH_CACHE_TTL: Duration = Duration::from_secs(60);

/// How long this process keeps the ids of the Slack workspaces and Microsoft
/// Teams tenants projects here are connected to
/// (`SLACK_CONNECTED_WORKSPACES_CACHE_TTL_MS`).
pub const CONNECTED_WORKSPACES_CACHE_TTL: Duration = Duration::from_secs(60);

/// Both entries, as this process last read them.
#[derive(Debug, Clone)]
struct CachedEntries {
    slack: Option<Value>,
    microsoft_teams: Option<Value>,
    read_at: Instant,
}

/// The ids connections of one kind are stored under, as last read.
#[derive(Debug, Clone)]
struct ConnectedWorkspaces {
    ids: Arc<HashSet<String>>,
    read_at: Instant,
}

/// Writes down what the code that uses the apps tells, when it is news.
#[derive(Debug)]
pub struct WorkspaceAppHealthRecorder {
    pool: PgPool,
    slack: SlackAppSettings,
    microsoft_teams: MicrosoftTeamsAppSettings,
    entries: Mutex<Option<CachedEntries>>,
    connected: Mutex<HashMap<&'static str, ConnectedWorkspaces>>,
    /// The read of the connected workspaces under way, which every refusal
    /// meanwhile waits for.
    connected_read: tokio::sync::Mutex<()>,
}

impl WorkspaceAppHealthRecorder {
    /// A recorder of the apps with these settings.
    pub fn new(
        pool: PgPool,
        slack: SlackAppSettings,
        microsoft_teams: MicrosoftTeamsAppSettings,
    ) -> Self {
        Self {
            pool,
            slack,
            microsoft_teams,
            entries: Mutex::new(None),
            connected: Mutex::new(HashMap::new()),
            connected_read: tokio::sync::Mutex::new(()),
        }
    }

    /// A recorder of the apps with the settings `lookup` reads, as the server
    /// runs with them.
    pub fn from_lookup(pool: PgPool, lookup: impl Fn(&str) -> Option<String>) -> Self {
        Self::new(
            pool,
            SlackAppSettings::from_lookup(&lookup),
            MicrosoftTeamsAppSettings::from_lookup(&lookup),
        )
    }

    /// Forgets what this process read (`clearCache`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn clear_cache(&self) {
        *self.entries.lock() = None;
        self.connected.lock().clear();
    }

    async fn read_from_database(&self) -> Result<CachedEntries, sqlx::Error> {
        let (slack, microsoft_teams) = read_workspace_app_health(&self.pool).await?;
        let read = CachedEntries {
            slack,
            microsoft_teams,
            read_at: Instant::now(),
        };
        *self.entries.lock() = Some(read.clone());
        Ok(read)
    }

    async fn read_cached(&self) -> Result<CachedEntries, sqlx::Error> {
        let cached = self
            .entries
            .lock()
            .clone()
            .filter(|cached| cached.read_at.elapsed() < WORKSPACE_APP_HEALTH_CACHE_TTL);
        match cached {
            Some(cached) => Ok(cached),
            None => self.read_from_database().await,
        }
    }

    /// Writes the Slack entry when what was learned is news: decided on what
    /// this process read lately, then again on a fresh read, which the entry
    /// written is made from (`writeIfNews`).
    async fn write_slack_if_news(
        &self,
        is_news: impl Fn(&SlackAppHealthEntry) -> bool,
        next: impl Fn(&SlackAppHealthEntry) -> SlackAppHealthEntry,
    ) -> Result<(), sqlx::Error> {
        let known = self
            .slack
            .current_entry(self.read_cached().await?.slack.as_ref());
        if !is_news(&known) {
            return Ok(());
        }
        let fresh = self
            .slack
            .current_entry(self.read_from_database().await?.slack.as_ref());
        if !is_news(&fresh) {
            return Ok(());
        }
        let written = next(&fresh);
        write_slack_app_health(&self.pool, &written).await?;
        if let Some(cached) = self.entries.lock().as_mut() {
            cached.slack = Some(written.to_json());
        }
        Ok(())
    }

    /// The same, for the Microsoft Teams entry.
    async fn write_microsoft_teams_if_news(
        &self,
        is_news: impl Fn(&MicrosoftTeamsAppHealthEntry) -> bool,
        next: impl Fn(&MicrosoftTeamsAppHealthEntry) -> MicrosoftTeamsAppHealthEntry,
    ) -> Result<(), sqlx::Error> {
        let known = self
            .microsoft_teams
            .current_entry(self.read_cached().await?.microsoft_teams.as_ref());
        if !is_news(&known) {
            return Ok(());
        }
        let fresh = self
            .microsoft_teams
            .current_entry(self.read_from_database().await?.microsoft_teams.as_ref());
        if !is_news(&fresh) {
            return Ok(());
        }
        let written = next(&fresh);
        write_microsoft_teams_app_health(&self.pool, &written).await?;
        if let Some(cached) = self.entries.lock().as_mut() {
            cached.microsoft_teams = Some(written.to_json());
        }
        Ok(())
    }

    /// The ids connections of one kind are stored under, read at most once a
    /// minute: every refusal while a read is under way waits for it.
    async fn read_connected(
        &self,
        workspace_type: WorkspaceType,
    ) -> Result<Arc<HashSet<String>>, sqlx::Error> {
        let key = workspace_type.as_str();
        let fresh = |connected: &HashMap<&'static str, ConnectedWorkspaces>| {
            connected
                .get(key)
                .filter(|read| read.read_at.elapsed() < CONNECTED_WORKSPACES_CACHE_TTL)
                .map(|read| Arc::clone(&read.ids))
        };
        if let Some(ids) = fresh(&self.connected.lock()) {
            return Ok(ids);
        }
        let _reading = self.connected_read.lock().await;
        if let Some(ids) = fresh(&self.connected.lock()) {
            return Ok(ids);
        }
        let rows: Vec<String> = sqlx::query_scalar(
            r#"SELECT DISTINCT "workspaceProjectId" FROM "WorkspaceProjectAuthToken"
                WHERE "workspaceType" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(key)
        .fetch_all(&self.pool)
        .await?;
        let ids: Arc<HashSet<String>> = Arc::new(
            rows.into_iter()
                .filter(|id| !id.is_empty())
                .collect::<HashSet<String>>(),
        );
        self.connected.lock().insert(
            key,
            ConnectedWorkspaces {
                ids: Arc::clone(&ids),
                read_at: Instant::now(),
            },
        );
        Ok(ids)
    }

    /// Whether a request refused for its signature names a Slack workspace or
    /// Enterprise organization a project on this server is connected to
    /// (#13058, `isOfConnectedSlackWorkspace`). False when it names none, or
    /// they cannot be read: a refusal not counted leaves the Slack app as it
    /// stands.
    pub async fn is_of_connected_slack_workspace(&self, workspace_ids: &[String]) -> bool {
        if read_slack_workspace_ids(workspace_ids).is_empty() {
            return false;
        }
        match self.read_connected(WorkspaceType::Slack).await {
            Ok(connected) => is_refusal_counted(workspace_ids, &connected),
            Err(err) => {
                tracing::warn!(error = %err, "Could not read the Slack workspaces this server is connected to.");
                false
            }
        }
    }

    /// Whether the activity of a token the Teams bot refused names a tenant a
    /// project on this server is connected to (#13057,
    /// `isOfConnectedMicrosoftTeamsTenant`). A tenant ID is a GUID, which no
    /// one case writes. False when it names none, or they cannot be read.
    pub async fn is_of_connected_microsoft_teams_tenant(&self, tenant_id: Option<&str>) -> bool {
        let id = tenant_id.unwrap_or_default().trim().to_lowercase();
        if id.is_empty() {
            return false;
        }
        match self.read_connected(WorkspaceType::MicrosoftTeams).await {
            Ok(connected) => connected
                .iter()
                .any(|connected| connected.trim().to_lowercase() == id),
            Err(err) => {
                tracing::warn!(error = %err, "Could not read the Microsoft Teams tenants this server is connected to.");
                false
            }
        }
    }

    /// Writes down what the code that uses an app told, when it is news
    /// (`recordOutcome`), as of `now`.
    pub async fn record_at(
        &self,
        outcome: &WorkspaceAppOutcome,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        match outcome {
            WorkspaceAppOutcome::SlackRequest {
                is_accepted,
                workspace_ids,
            } => {
                if !self.slack.is_set_up() {
                    return Ok(());
                }
                // A forged request must not say the signing secret is wrong.
                if !is_accepted && !self.is_of_connected_slack_workspace(workspace_ids).await {
                    return Ok(());
                }
                let is_accepted = *is_accepted;
                self.write_slack_if_news(
                    |entry| is_slack_request_news(entry, is_accepted, now),
                    |entry| with_slack_request(entry, is_accepted, now),
                )
                .await
            }
            WorkspaceAppOutcome::SlackExchange(exchange) => {
                if !self.slack.is_set_up() {
                    return Ok(());
                }
                self.write_slack_if_news(
                    |entry| is_slack_exchange_news(entry, exchange, now),
                    |entry| with_slack_exchange(entry, exchange, now),
                )
                .await
            }
            WorkspaceAppOutcome::MicrosoftTeamsPost(post) => {
                if !self.microsoft_teams.is_set_up() {
                    return Ok(());
                }
                self.write_microsoft_teams_if_news(
                    |entry| is_microsoft_teams_post_news(entry, post, now),
                    |entry| with_microsoft_teams_post(entry, post, now),
                )
                .await
            }
            WorkspaceAppOutcome::MicrosoftTeamsIncoming {
                outcome: incoming,
                tenant_id,
            } => {
                if !self.microsoft_teams.is_set_up() {
                    return Ok(());
                }
                // A refused token counts only from a tenant a project here is connected to.
                if matches!(incoming, MicrosoftTeamsIncomingOutcome::Refused { .. })
                    && !self
                        .is_of_connected_microsoft_teams_tenant(tenant_id.as_deref())
                        .await
                {
                    return Ok(());
                }
                self.write_microsoft_teams_if_news(
                    |entry| is_microsoft_teams_incoming_news(entry, incoming, now),
                    |entry| with_microsoft_teams_incoming(entry, incoming, now),
                )
                .await
            }
            WorkspaceAppOutcome::MicrosoftTeamsSignIn(sign_in) => {
                if !self.microsoft_teams.is_set_up() {
                    return Ok(());
                }
                self.write_microsoft_teams_if_news(
                    |entry| is_microsoft_teams_sign_in_news(entry, sign_in, now),
                    |entry| with_microsoft_teams_sign_in(entry, sign_in, now),
                )
                .await
            }
        }
    }
}

#[async_trait]
impl WorkspaceAppOutcomeRecorder for WorkspaceAppHealthRecorder {
    async fn record(&self, outcome: WorkspaceAppOutcome) {
        if let Err(err) = self.record_at(&outcome, Utc::now()).await {
            tracing::warn!(
                error = %err,
                "Could not write down how the Slack or Microsoft Teams app this server runs with fared."
            );
        }
    }
}

/// Points the outcomes the code that uses the apps tells at a recorder of the
/// apps with the settings `lookup` reads (`startRecordingOutcomes`). Called
/// once as the server starts: every process of this server serves Slack's
/// requests or posts to Slack and Teams.
pub fn start_recording_outcomes(pool: PgPool, lookup: impl Fn(&str) -> Option<String>) {
    register(Some(Arc::new(WorkspaceAppHealthRecorder::from_lookup(
        pool, lookup,
    ))));
}
