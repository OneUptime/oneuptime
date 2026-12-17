//! Live PostgreSQL-backed [`WorkspaceMessaging`] engine (`#14450`):
//! - What is said of a record in Slack, Microsoft Teams, Mattermost and Matrix, and the channels
//!   opened for it ([`crate::record_channels`]).
//! - Live on-call policy run messages (`WorkspaceLiveMessage`) with coalesced refreshes.
//! - Security playbook approval messages and refreshes.
//! - What was said in a record's channels, for Generate with AI ([`LiveWorkspaceMessaging::channel_messages`]).
//! - Microsoft Teams reaction-note sync (`sync_microsoft_teams_reaction_notes`) and workspace
//!   app health checks. On-call user groups are kept in step by
//!   [`crate::workspace_user_groups`], and workspace summaries are posted by
//!   [`crate::workspace_bot_posts`].

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceAccount, WorkspaceChannelNameSource,
    WorkspaceChannelsCreated, WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessage,
    WorkspaceMessagesOfMany, WorkspaceMessaging, WorkspacePostedMessage, WorkspaceRecord,
    WorkspaceRecordChannel, WorkspaceType, WorkspaceUpdateKind,
};
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService};
use ou_http_kit::{trusting_process_roots, SsrfPolicy};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{user_text, FEED_NOBODY_NAMED};
use parking_lot::Mutex;
use reqwest::Client;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::chat_members::{
    create_as_member, member_in_project, read_as_member, ChatRecordKind, ChatWorkspace,
};
use crate::record_channels::record::channels_of;
use crate::record_channels::RecordChannels;
use crate::slack::SlackClient;
use crate::teams::MicrosoftTeamsClient;
use crate::workspace_bot_posts::{PostBlock, PostButton, WorkspaceBotPosts};
use crate::workspace_connection::{matrix_credentials, mattermost_credentials};
use crate::workspace_people;
use crate::workspace_user_groups::teams::TeamsAppCredentials;

/// How many pages of a channel's messages are read at most.
pub(crate) const MAX_CHANNEL_HISTORY_PAGES: usize = 10;

/// One message of a Slack or Microsoft Teams channel (`WorkspaceChannelMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelMessage {
    /// What it says.
    pub text: String,
    /// The chat's id of its author.
    pub user_id: Option<String>,
    /// The chat's name of its author.
    pub username: Option<String>,
    /// When it was posted.
    pub timestamp: DateTime<Utc>,
}

/// Decrypted workspace project authentication row loaded from `WorkspaceProjectAuthToken`.
#[derive(Debug, Clone)]
pub struct DecryptedWorkspaceAuth {
    pub workspace_type: WorkspaceType,
    pub workspace_project_id: String,
    pub auth_token: String,
    pub misc_data: Value,
}

impl DecryptedWorkspaceAuth {
    /// Service URL for Microsoft Teams Bot Framework proactive posts.
    pub fn teams_service_url(&self) -> Option<String> {
        self.misc_data
            .get("serviceUrl")
            .or_else(|| self.misc_data.get("service_url"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    /// Mattermost server URL & bot token parsed from `authToken` JSON or `miscData`.
    pub fn mattermost_credentials(&self) -> Option<(String, String, Option<String>)> {
        mattermost_credentials(&self.auth_token, &self.misc_data)
    }

    /// Matrix homeserver URL & access token parsed from `authToken` / `miscData`.
    pub fn matrix_credentials(&self) -> Option<(String, String)> {
        matrix_credentials(&self.auth_token, &self.misc_data)
    }
}

/// Live PostgreSQL-backed implementation of [`WorkspaceMessaging`].
#[derive(Clone)]
pub struct LiveWorkspaceMessaging {
    records: RecordChannels,
    /// Tracks coalesced background refreshes of `OnCallDutyPolicyExecutionLog` live messages:
    /// value is `true` when another refresh was requested while one was in flight.
    on_call_refresh_state: Arc<Mutex<HashMap<String, bool>>>,
}

impl fmt::Debug for LiveWorkspaceMessaging {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveWorkspaceMessaging")
            .field("records", &self.records)
            .finish_non_exhaustive()
    }
}

impl LiveWorkspaceMessaging {
    /// Builds a live workspace messaging engine from a PostgreSQL pool and [`PgService`].
    pub fn new(pool: PgPool, service: Arc<PgService>, public_base_url: impl Into<String>) -> Self {
        let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service));
        Self {
            records: RecordChannels::new(pool, service, posts, public_base_url),
            on_call_refresh_state: Arc::default(),
        }
    }

    /// Overrides the Slack client (e.g., to point at a local mock server in tests).
    #[must_use]
    pub fn with_slack_client(mut self, slack: SlackClient) -> Self {
        self.records.posts = self.records.posts.with_slack_client(slack);
        self
    }

    /// Overrides the Microsoft Teams client.
    #[must_use]
    pub fn with_teams_client(mut self, teams: MicrosoftTeamsClient) -> Self {
        self.records.posts = self.records.posts.with_teams_client(teams);
        self
    }

    /// Overrides the Microsoft Teams app this server is configured with.
    #[must_use]
    pub fn with_teams_app(mut self, app: TeamsAppCredentials) -> Self {
        self.records.posts = self.records.posts.with_teams_app(app);
        self
    }

    /// Overrides the SSRF policy (for Mattermost / Matrix tests).
    #[must_use]
    pub fn with_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.records.posts = self.records.posts.with_ssrf_policy(policy);
        self
    }

    /// How long a record's changes settle before its channels' topic follows them: five seconds,
    /// so several edits are one update of the topic.
    #[must_use]
    pub fn with_topic_settle_time(mut self, settle: Duration) -> Self {
        self.records = self.records.with_settle_time(settle);
        self
    }

    /// Loads all active `WorkspaceProjectAuthToken` rows for `project_id` with decrypted tokens.
    pub async fn load_project_workspace_auths(
        &self,
        project_id: &str,
    ) -> Vec<DecryptedWorkspaceAuth> {
        let Some(table) = find_table("WorkspaceProjectAuthToken") else {
            return Vec::new();
        };
        let mut query = Map::new();
        query.insert("projectId".to_owned(), Value::String(project_id.to_owned()));
        let found = self
            .records
            .service
            .find_by(
                table,
                query,
                None,
                None,
                0,
                50,
                &InteractionProps::root(),
                false,
            )
            .await;
        let Ok(found) = found else {
            return Vec::new();
        };
        found
            .rows
            .iter()
            .filter_map(|row| {
                Some(DecryptedWorkspaceAuth {
                    workspace_type: WorkspaceType::from_value(&row_str(row, "workspaceType")?)?,
                    workspace_project_id: row_str(row, "workspaceProjectId").unwrap_or_default(),
                    auth_token: row_str(row, "authToken")?,
                    misc_data: row.get("miscData").cloned().unwrap_or(Value::Null),
                })
            })
            .collect()
    }

    /// What was said in a record's channels since `oldest`, oldest first, at most `limit`
    /// messages of each (`getWorkspaceMessagesForIncident`). `channels` is the record's
    /// `postUpdatesToWorkspaceChannels`; one that cannot be read adds nothing.
    pub async fn channel_messages(
        &self,
        project_id: &str,
        channels: &Value,
        limit: usize,
        oldest: Option<DateTime<Utc>>,
    ) -> Vec<ChannelMessage> {
        let channels = channels_of(Some(channels)).unwrap_or_default();
        if channels.is_empty() {
            return Vec::new();
        }
        let auths = self.load_project_workspace_auths(project_id).await;
        let mut messages = Vec::new();
        for channel in &channels {
            let Some(auth) = auths
                .iter()
                .find(|auth| auth.workspace_type == channel.workspace_type)
            else {
                continue;
            };
            let read = match (channel.workspace_type, channel.team_id.as_deref()) {
                (WorkspaceType::Slack, _) => self
                    .records
                    .posts
                    .slack_client()
                    .channel_messages(&auth.auth_token, &channel.id, limit, oldest)
                    .await
                    .map_err(|error| error.to_string()),
                (WorkspaceType::MicrosoftTeams, Some(team_id)) => {
                    let token = self.teams_graph_token(auth).await;
                    self.records
                        .posts
                        .teams_client()
                        .channel_messages(&token, team_id, &channel.id, limit, oldest)
                        .await
                        .map_err(|error| error.to_string())
                }
                _ => continue,
            };
            match read {
                Ok(read) => messages.extend(read),
                Err(error) => {
                    tracing::error!(project_id, channel_id = %channel.id, "could not read a channel's messages: {error}");
                }
            }
        }
        messages.sort_by_key(|message| message.timestamp);
        messages
    }

    /// The token Microsoft Graph is read with for a project's Microsoft Teams: one for its
    /// tenant with the app's credentials, else the connection's own (`getValidAccessToken`).
    async fn teams_graph_token(&self, auth: &DecryptedWorkspaceAuth) -> String {
        let set = |name: &str| std::env::var(name).ok().filter(|s| !s.trim().is_empty());
        let tenant_id = auth.workspace_project_id.trim();
        if let (Some(client_id), Some(client_secret), false) = (
            set("MICROSOFT_TEAMS_APP_CLIENT_ID"),
            set("MICROSOFT_TEAMS_APP_CLIENT_SECRET"),
            tenant_id.is_empty(),
        ) {
            if let Ok(token) = self
                .records
                .posts
                .teams_client()
                .get_graph_access_token(tenant_id, &client_id, &client_secret)
                .await
            {
                return token;
            }
        }
        auth.auth_token.clone()
    }

    /// The bot's token for a project's Microsoft Teams: one from Entra ID with
    /// the app's credentials, else the connection's own.
    pub async fn teams_bot_token(&self, auth: &DecryptedWorkspaceAuth) -> Option<String> {
        let setting = |name: &str| {
            std::env::var(name)
                .ok()
                .filter(|value| !value.trim().is_empty())
        };
        let tenant_id = setting("MICROSOFT_TEAMS_APP_TENANT_ID")
            .or_else(|| {
                (!auth.workspace_project_id.trim().is_empty())
                    .then(|| auth.workspace_project_id.clone())
            })
            .unwrap_or_else(|| "botframework.com".to_owned());
        if let (Some(client_id), Some(client_secret)) = (
            setting("MICROSOFT_TEAMS_APP_CLIENT_ID"),
            setting("MICROSOFT_TEAMS_APP_CLIENT_SECRET"),
        ) {
            if let Ok(token) = self
                .records
                .posts
                .teams_client()
                .get_bot_access_token(&tenant_id, &client_id, &client_secret)
                .await
            {
                return Some(token);
            }
        }
        (!auth.auth_token.trim().is_empty()).then(|| auth.auth_token.clone())
    }

    /// Who an on-call policy run paged and what became of it, in the channels of the record it is
    /// about: posted once, then edited as the run goes.
    async fn refresh_on_call_run(&self, execution_log_id: &str) -> Result<(), sqlx::Error> {
        let pool = &self.records.pool;
        let Ok(run_id) = Uuid::try_parse(execution_log_id) else {
            return Ok(());
        };
        let run = sqlx::query(
            r#"SELECT "projectId", "status"::text AS "status", "statusMessage",
                      "triggeredByIncidentId", "triggeredByAlertId",
                      "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId"
               FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .fetch_optional(pool)
        .await?;
        let Some(run) = run else {
            return Ok(());
        };
        let project_id = run.try_get::<Uuid, _>("projectId")?.to_string();
        let mut record = None;
        for (column, event_type) in [
            ("triggeredByIncidentId", WorkspaceEventType::Incident),
            ("triggeredByAlertId", WorkspaceEventType::Alert),
            (
                "triggeredByIncidentEpisodeId",
                WorkspaceEventType::IncidentEpisode,
            ),
            (
                "triggeredByAlertEpisodeId",
                WorkspaceEventType::AlertEpisode,
            ),
        ] {
            if let Some(id) = run.try_get::<Option<Uuid>, _>(column)? {
                record = Some(WorkspaceRecord::new(
                    &project_id,
                    event_type,
                    id.to_string(),
                ));
                break;
            }
        }
        let Some(record) = record else {
            return Ok(());
        };
        let paged: Vec<(Option<Uuid>, Option<String>)> = sqlx::query_as(
            r#"SELECT "userId", "status"::text FROM "UserOnCallLog"
               WHERE "onCallDutyPolicyExecutionLogId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" LIMIT 25"#,
        )
        .bind(run_id)
        .fetch_all(pool)
        .await?;
        let status: Option<String> = run.try_get("status")?;
        let mut lines = vec![FeedMarkdown::template(
            &["**On-Call Policy Run** — Status: **", "**"],
            &[MarkdownArg::Text(status.as_deref().unwrap_or("Executing"))],
        )
        .into_string()];
        let said: Option<String> = run.try_get("statusMessage")?;
        if let Some(said) = said.filter(|said| !said.trim().is_empty()) {
            lines.push(
                FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(said.trim())]).into_string(),
            );
        }
        for (user_id, status) in paged {
            let user_id = user_id.map(|id| id.to_string()).unwrap_or_default();
            let name = user_text(&self.records.service, &user_id, Some(&project_id))
                .await
                .ok()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| FEED_NOBODY_NAMED.to_string());
            lines.push(
                FeedMarkdown::template(
                    &["- ", ": ", ""],
                    &[
                        MarkdownArg::Text(&name),
                        MarkdownArg::Text(status.as_deref().unwrap_or("Notified")),
                    ],
                )
                .into_string(),
            );
        }
        let blocks = [PostBlock::Markdown(lines.join("\n"))];
        let key = format!("on-call-run:{run_id}");
        if self
            .records
            .update_everywhere(&project_id, &key, &blocks)
            .await?
            == 0
        {
            self.records
                .post_everywhere(&record, &[WorkspaceUpdateKind::Paging], &blocks, &key)
                .await;
        }
        Ok(())
    }

    async fn read_playbook_run(&self, project_id: &str, run_id: &str) -> Option<PlaybookRun> {
        let (project_id, run_id) = (
            Uuid::try_parse(project_id).ok()?,
            Uuid::try_parse(run_id).ok()?,
        );
        let row = sqlx::query(
            r#"SELECT "playbookName", "securityCaseId", "status"::text AS "status"
               FROM "SecurityPlaybookRun"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(project_id)
        .fetch_optional(&self.records.pool)
        .await
        .ok()
        .flatten()?;
        let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
        Some(PlaybookRun {
            playbook: text("playbookName").unwrap_or_else(|| "Security Playbook".to_owned()),
            case_id: row
                .try_get::<Option<Uuid>, _>("securityCaseId")
                .ok()
                .flatten()
                .map(|id| id.to_string()),
            status: text("status").unwrap_or_else(|| "Completed".to_owned()),
        })
    }
}

/// What an approval message says of its playbook's run.
struct PlaybookRun {
    playbook: String,
    case_id: Option<String>,
    status: String,
}

fn row_str(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The ids that read as one.
fn ids_of(ids: &[String]) -> Vec<Uuid> {
    ids.iter()
        .filter_map(|id| Uuid::try_parse(id).ok())
        .collect()
}

#[async_trait]
impl WorkspaceMessaging for LiveWorkspaceMessaging {
    async fn open_record_channels(
        &self,
        record: &WorkspaceRecord,
        name: &WorkspaceChannelNameSource,
        is_private: bool,
    ) -> WorkspaceChannelsCreated {
        if !record.event_type.has_record_channels() {
            return WorkspaceChannelsCreated::default();
        }
        self.records.open(record, name, is_private).await
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        match self.records.read(record).await {
            Some(reads) => self.records.open_for_rules_that_now_match(&reads).await,
            None => Vec::new(),
        }
    }

    async fn note_members_not_added(
        &self,
        record: &WorkspaceRecord,
        members: &[ChannelMembersNotAdded],
    ) {
        if !members.is_empty() {
            self.records.note_not_added(record, members).await;
        }
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.records.post_message(message).await
    }

    async fn post_held_messages(&self, record: &WorkspaceRecord) -> Result<(), String> {
        self.records
            .post_held_messages(record)
            .await
            .map_err(|error| error.to_string())
    }

    async fn post_messages_together(&self, messages: &WorkspaceMessagesOfMany) {
        self.records.post_messages_together(messages).await;
    }

    async fn connected_workspaces(&self, project_id: &str) -> Vec<WorkspaceType> {
        let mut workspaces = Vec::new();
        for auth in self.load_project_workspace_auths(project_id).await {
            if !workspaces.contains(&auth.workspace_type) {
                workspaces.push(auth.workspace_type);
            }
        }
        workspaces
    }

    async fn account_in_workspace(
        &self,
        project_id: &str,
        user_id: &str,
        workspace_type: WorkspaceType,
    ) -> Option<WorkspaceAccount> {
        // Only Slack is asked what it calls somebody, with the project's token.
        let auth_token = if workspace_type == WorkspaceType::Slack {
            self.load_project_workspace_auths(project_id)
                .await
                .into_iter()
                .find(|auth| auth.workspace_type == workspace_type)?
                .auth_token
        } else {
            String::new()
        };
        workspace_people::account(
            &self.records.pool,
            self.records.posts.slack_client(),
            &auth_token,
            project_id,
            user_id,
            workspace_type,
        )
        .await
    }

    async fn invite_users(
        &self,
        record: &WorkspaceRecord,
        user_ids: &[String],
        reason: WorkspaceInviteReason,
    ) {
        self.records
            .invite_joined(record, &ids_of(user_ids), reason)
            .await;
    }

    async fn invite_teams(&self, record: &WorkspaceRecord, team_ids: &[String]) {
        self.records.invite_teams(record, &ids_of(team_ids)).await;
    }

    async fn archive_record_channels(&self, record: &WorkspaceRecord, markdown: &str) {
        self.records.archive(record, markdown).await;
    }

    async fn refresh_channel_topic(&self, record: &WorkspaceRecord) {
        self.records.refresh_topic_soon(record);
    }

    async fn refresh_announcement_card(&self, record: &WorkspaceRecord) {
        self.records.refresh_card_soon(record);
    }

    fn refresh_on_call_policy_run_message(&self, execution_log_id: &str) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let key = execution_log_id.to_owned();
        {
            let mut state = self.on_call_refresh_state.lock();
            if let Some(pending_again) = state.get_mut(&key) {
                *pending_again = true;
                return;
            }
            state.insert(key.clone(), false);
        }
        let engine = self.clone();
        runtime.spawn(async move {
            loop {
                if let Err(error) = engine.refresh_on_call_run(&key).await {
                    tracing::error!(
                        execution_log_id = %key,
                        error = %error,
                        "an on-call policy run's message could not be updated"
                    );
                }
                let mut state = engine.on_call_refresh_state.lock();
                if state.get(&key).copied().unwrap_or(false) {
                    state.insert(key.clone(), false);
                } else {
                    state.remove(&key);
                    break;
                }
            }
        });
    }

    async fn post_playbook_approval(&self, approval: &PlaybookApproval) -> usize {
        let Some(run) = self
            .read_playbook_run(&approval.project_id, &approval.run_id)
            .await
        else {
            return 0;
        };
        let Some(case_id) = run.case_id else {
            return 0;
        };
        let value = json!({
            "runId": approval.run_id,
            "stepIndex": approval.step_index
        })
        .to_string();
        let button = |title: &str, action_id: &str, is_primary: bool| PostButton {
            title: title.to_owned(),
            action_id: action_id.to_owned(),
            value: value.clone(),
            url: None,
            is_primary,
        };
        let step = (approval.step_index + 1).to_string();
        let blocks = [
            PostBlock::Header(format!("Approval required: {}", run.playbook)),
            PostBlock::Markdown(
                FeedMarkdown::template(
                    &[
                        "Step **#",
                        "** of playbook **",
                        "** is waiting for approval.",
                    ],
                    &[MarkdownArg::Text(&step), MarkdownArg::Text(&run.playbook)],
                )
                .into_string(),
            ),
            PostBlock::Buttons(vec![
                button("Approve", "ApproveSecurityPlaybookStep", true),
                button("Reject", "RejectSecurityPlaybookStep", false),
            ]),
        ];
        let record = WorkspaceRecord::new(
            &approval.project_id,
            WorkspaceEventType::SecurityCase,
            case_id,
        );
        self.records
            .post_everywhere(
                &record,
                &[WorkspaceUpdateKind::ApprovalRequested],
                &blocks,
                &format!(
                    "{}{}",
                    playbook_approvals_key(&approval.run_id),
                    approval.step_index
                ),
            )
            .await
    }

    async fn refresh_playbook_approvals(&self, project_id: &str, run_id: &str) {
        let Some(run) = self.read_playbook_run(project_id, run_id).await else {
            return;
        };
        let blocks = [
            PostBlock::Header(format!("Playbook approval updated: {}", run.playbook)),
            PostBlock::Markdown(
                FeedMarkdown::template(
                    &["Playbook **", "** is now **", "**."],
                    &[
                        MarkdownArg::Text(&run.playbook),
                        MarkdownArg::Text(&run.status),
                    ],
                )
                .into_string(),
            ),
        ];
        let updated = self
            .records
            .update_everywhere(project_id, &playbook_approvals_key(run_id), &blocks)
            .await;
        if let Err(error) = updated {
            tracing::error!(
                run_id,
                error = %error,
                "a security playbook's approval messages could not be updated"
            );
        }
    }
}

/// What the keys of a run's approval messages start with, before the step
/// (`forSecurityPlaybookApproval`).
fn playbook_approvals_key(run_id: &str) -> String {
    format!("SecurityPlaybookApproval:{}:", run_id.to_lowercase())
}

/// Records Microsoft Teams / Slack app health in `GlobalConfig` using Node's exact
/// `WorkspaceAppHealthStatus` JSON shape (`#14450` Finding 8).
pub fn build_workspace_app_health_status(ok: bool, error: Option<&str>) -> Value {
    json!({
        "status": if ok { "ok" } else { "error" },
        "checkedAt": Utc::now().to_rfc3339(),
        "error": error
    })
}

/// Polls Microsoft Teams channel messages for reaction-saved notes (📌 / pushpin / megaphone)
/// on active incidents with Teams channels (`#14450` Finding 8): a message is saved once, as a
/// private note on the incident, by the first person who reacted whose Microsoft Teams account
/// is connected in the incident's project and who may add the note - created as that member
/// through `PgService` ([`crate::chat_members`]). A reaction of anybody else saves nothing.
pub async fn sync_microsoft_teams_reaction_notes(
    pool: &PgPool,
    service: &Arc<PgService>,
    teams: &MicrosoftTeamsClient,
) -> usize {
    let rows = sqlx::query(
        r#"
        SELECT "_id", "projectId", "postUpdatesToWorkspaceChannels"
        FROM "Incident"
        WHERE "postUpdatesToWorkspaceChannels" IS NOT NULL
          AND "deletedAt" IS NULL
        ORDER BY "updatedAt" DESC
        LIMIT 50
        "#,
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let engine = LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(service), "")
        .with_teams_client(teams.clone());
    let http = trusting_process_roots(Client::builder())
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap_or_default();
    let mut created_notes = 0usize;

    for row in rows {
        let incident_id: Uuid = row.get("_id");
        let project_id: Uuid = row.get("projectId");
        let channels = channels_of(
            row.try_get::<Option<Value>, _>("postUpdatesToWorkspaceChannels")
                .ok()
                .flatten()
                .as_ref(),
        )
        .unwrap_or_default();
        let teams_channels: Vec<&WorkspaceRecordChannel> = channels
            .iter()
            .filter(|c| c.workspace_type == WorkspaceType::MicrosoftTeams)
            .collect();
        if teams_channels.is_empty() {
            continue;
        }
        let auths = engine
            .load_project_workspace_auths(&project_id.to_string())
            .await;
        let Some(auth) = auths
            .iter()
            .find(|a| a.workspace_type == WorkspaceType::MicrosoftTeams)
        else {
            continue;
        };

        for ch in teams_channels {
            let Some(team_id) = ch.team_id.as_deref() else {
                continue;
            };
            let url = format!(
                "{}/v1.0/teams/{team_id}/channels/{}/messages?$top=20",
                teams.cloud.hosts().graph_origin.trim_end_matches('/'),
                ch.id
            );
            let Ok(resp) = http.get(&url).bearer_auth(&auth.auth_token).send().await else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(body) = resp.json::<Value>().await else {
                continue;
            };
            let Some(messages) = body.get("value").and_then(Value::as_array) else {
                continue;
            };
            for msg in messages {
                let Some(msg_id) = msg.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let reactors = note_reactors(msg);
                if reactors.is_empty() {
                    continue;
                }
                let content = msg
                    .pointer("/body/content")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let Some(note_text) = content else {
                    continue;
                };
                let marker = json!({
                    "workspaceType": "MicrosoftTeams",
                    "channelId": ch.id,
                    "messageId": msg_id
                });
                let exists: i64 = sqlx::query_scalar(
                    r#"
                    SELECT COUNT(*)
                    FROM "IncidentInternalNote"
                    WHERE "incidentId" = $1
                      AND "savedFromChatMessage"->>'messageId' = $2
                      AND "deletedAt" IS NULL
                    "#,
                )
                .bind(incident_id)
                .bind(msg_id)
                .fetch_one(pool)
                .await
                .unwrap_or(0);
                if exists > 0 {
                    continue;
                }
                if save_teams_reaction_note(
                    pool,
                    service,
                    ChatWorkspace::MicrosoftTeams(&auth.workspace_project_id),
                    project_id,
                    incident_id,
                    &reactors,
                    note_text,
                    &marker,
                )
                .await
                {
                    created_notes += 1;
                }
            }
        }
    }
    created_notes
}

/// Who reacted to a Microsoft Teams message with a note's reaction (📌, 📣), as Microsoft Graph
/// names them: their Microsoft Teams (Azure AD) account ids, in the order they reacted.
pub fn note_reactors(message: &Value) -> Vec<String> {
    let mut reactors: Vec<String> = Vec::new();
    for reaction in message
        .get("reactions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let kind = reaction
            .get("reactionType")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !matches!(kind, "📌" | "pushpin" | "megaphone" | "📣") {
            continue;
        }
        let Some(id) = reaction
            .pointer("/user/user/id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        if !reactors.iter().any(|kept| kept == id) {
            reactors.push(id.to_owned());
        }
    }
    reactors
}

/// Saves `note_text` as a private note on the incident `incident_id`, as the first of
/// `reactors` whose Microsoft Teams account is connected in `project_id` and who may add it:
/// created through `PgService` as that member, so their permissions, the plan, private
/// incidents and the note's hooks hold. `marker` - which message it came from - is written by
/// OneUptime itself. Whether a note was saved.
#[allow(clippy::too_many_arguments)]
pub async fn save_teams_reaction_note(
    pool: &PgPool,
    service: &PgService,
    workspace: ChatWorkspace<'_>,
    project_id: Uuid,
    incident_id: Uuid,
    reactors: &[String],
    note_text: &str,
    marker: &Value,
) -> bool {
    const ACTION: &str = "add a private note to this incident";
    for reactor in reactors {
        let saved = async {
            let member = member_in_project(pool, None, workspace, project_id, reactor).await?;
            read_as_member(
                service,
                pool,
                &member,
                ChatRecordKind::Incident,
                incident_id,
                &[],
                ACTION,
            )
            .await?;
            let mut data = Map::new();
            data.insert("incidentId".to_owned(), json!(incident_id.to_string()));
            data.insert("note".to_owned(), json!(note_text));
            let mut server_set = Map::new();
            server_set.insert("savedFromChatMessage".to_owned(), marker.clone());
            create_as_member(
                service,
                &member,
                "IncidentInternalNote",
                data,
                server_set,
                ACTION,
            )
            .await
        }
        .await;
        match saved {
            Ok(_) => return true,
            Err(refusal) => tracing::debug!(
                refusal = %refusal.text(workspace),
                "A Microsoft Teams reaction was not saved as a note for this person."
            ),
        }
    }
    false
}
