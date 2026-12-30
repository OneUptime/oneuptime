//! A Slack channel by its name (Node's `SlackUtil.getWorkspaceChannelByName`).
//!
//! Slack finds a channel by its id only. A name is looked for among the channels the project's
//! connection keeps, then in the list Slack gives page by page. The channels read on the way are
//! kept, whether or not the name was among them, so that the next message does not read them
//! all again: Slack takes about 20 pages a minute, from everything of a workspace together.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, LazyLock};

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_runtime::job_places::WaitsOutside;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::sync::watch;
use uuid::Uuid;

use super::{SlackClient, SlackError};
use crate::workspace_user_groups::organization::{workspace_ids_to_search, OrganizationConnection};

/// The most pages of a workspace's channels read for one name.
const MAX_CHANNEL_PAGES: usize = 500;

/// JSONB field on `WorkspaceProjectAuthToken.miscData` holding recently not-found Slack channel
/// names (`{ "<key>": "<rfc3339>" }`) so missing channels do not repeatedly scan every page of
/// `conversations.list` (#21685).
pub const MISSING_CHANNELS_FIELD: &str = "missingChannelCache";

/// How long a channel name that Slack did not return is remembered as missing before another
/// `conversations.list` scan runs (#21685).
pub(super) const MISSING_CHANNEL_TTL: ChronoDuration = ChronoDuration::minutes(10);

/// Result broadcast by the leader of a coalesced `conversations.list` scan to waiting callers
/// (#21685).
#[derive(Clone)]
enum InFlightOutcome {
    /// Every page of the workspace was scanned; `channels` holds every channel found.
    FullScan(Arc<HashMap<String, NamedSlackChannel>>),
    /// The leader stopped early upon finding its target; `channels` holds pages fetched so far.
    PartialScan(Arc<HashMap<String, NamedSlackChannel>>),
    /// Slack returned `429 Retry-After` with the given wait in seconds.
    RateLimited(u64),
    /// The leader failed with a non-rate-limit error, or was cancelled before finishing.
    Failed,
}

/// Process-wide singleflight registry coalescing concurrent `conversations.list` scans for the
/// same Slack connection/workspace (#21685).
static IN_FLIGHT_LOOKUPS: LazyLock<
    Mutex<HashMap<String, watch::Receiver<Option<InFlightOutcome>>>>,
> = LazyLock::new(|| Mutex::new(HashMap::new()));

struct InFlightGuard {
    key: String,
    tx: watch::Sender<Option<InFlightOutcome>>,
    outcome: Option<InFlightOutcome>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        IN_FLIGHT_LOOKUPS.lock().remove(&self.key);
        let outcome = self.outcome.take().unwrap_or(InFlightOutcome::Failed);
        let _ = self.tx.send(Some(outcome));
    }
}

/// Clears cached missing Slack channel names for `project_id` (called when channels are listed
/// on the settings page, a notification rule is saved, or Slack is reconnected, #21685).
pub async fn clear_missing_slack_channels(pool: &PgPool, project_id: Uuid) {
    let cleared = sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = "miscData" - $2,
               "updatedAt" = NOW(), "version" = "version" + 1
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack'
             AND "deletedAt" IS NULL
             AND jsonb_typeof("miscData") = 'object'
             AND "miscData" ? $2"#,
    )
    .bind(project_id)
    .bind(MISSING_CHANNELS_FIELD)
    .execute(pool)
    .await;
    if let Err(error) = cleared {
        tracing::warn!(%project_id, %error, "the missing Slack channel cache could not be cleared");
    }
}

/// A channel, found by its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedSlackChannel {
    pub id: String,
    pub name: String,
    /// The workspace it is in, where OneUptime is in a whole Enterprise organization.
    pub team_id: Option<String>,
    /// Whether the connection kept it since an earlier message: Slack may not have it any more.
    pub was_kept: bool,
}

/// The channels of a project's connection to Slack.
#[derive(Clone, Copy)]
pub struct SlackChannelNames<'a> {
    pub slack: &'a SlackClient,
    /// The database the connection is in, and its project: without them no channel is kept.
    pub kept_in: Option<(&'a PgPool, Uuid)>,
    /// The workspace, or the organization, the connection is to.
    pub workspace_project_id: &'a str,
    pub auth_token: &'a str,
    pub misc_data: &'a Value,
}

/// The token is not printed.
impl fmt::Debug for SlackChannelNames<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlackChannelNames")
            .field("workspace_project_id", &self.workspace_project_id)
            .finish_non_exhaustive()
    }
}

impl SlackChannelNames<'_> {
    /// The channel of that name: the one the connection keeps, as it was read or as a message
    /// posted since left it, else the first in the list Slack gives now ([`Self::look_for`]).
    /// Remembers missing names for [`MISSING_CHANNEL_TTL`] and coalesces concurrent scans per
    /// connection so storms do not burn Slack's Tier 2 `conversations.list` quota (#21685).
    pub async fn find(
        &self,
        name: &str,
        team_id: Option<&str>,
        organization: Option<&OrganizationConnection>,
    ) -> Result<Option<NamedSlackChannel>, SlackError> {
        let now = Utc::now();
        if let Some(kept) = self.kept(name, team_id) {
            return Ok(Some(kept));
        }
        let miss_key = missing_key(name, team_id);
        if is_recently_missing(self.missing_entry(&miss_key), now) {
            return Ok(None);
        }
        let (kept_since, missing_since) = self.cached_since(&key_of(name), &miss_key).await;
        if let Some(kept) = kept_since.and_then(|entry| read_kept(&entry, name, team_id)) {
            return Ok(Some(kept));
        }
        if is_recently_missing(missing_since.as_ref(), now) {
            return Ok(None);
        }
        self.look_for_coalesced(name, team_id, organization).await
    }

    /// Whether `name` is already remembered as missing in the connection's snapshot (#21685).
    pub fn is_known_missing(&self, name: &str, team_id: Option<&str>) -> bool {
        is_recently_missing(self.missing_entry(&missing_key(name, team_id)), Utc::now())
    }

    /// The channel the connection kept under a name when it was read (`readChannelFromCache`).
    pub fn kept(&self, name: &str, team_id: Option<&str>) -> Option<NamedSlackChannel> {
        read_kept(self.entry(&key_of(name))?, name, team_id)
    }

    fn entry(&self, name: &str) -> Option<&Value> {
        self.misc_data.get("channelCache")?.get(name)
    }

    fn missing_entry(&self, miss_key: &str) -> Option<&Value> {
        self.misc_data.get(MISSING_CHANNELS_FIELD)?.get(miss_key)
    }

    /// What the connection keeps under `name` (found or recently missing) in PostgreSQL now.
    async fn cached_since(&self, name: &str, miss_key: &str) -> (Option<Value>, Option<Value>) {
        let Some((pool, project_id)) = self.kept_in else {
            return (None, None);
        };
        let row = sqlx::query_as::<_, (Option<Value>, Option<Value>)>(
            r#"SELECT "miscData" -> 'channelCache' -> $3,
                      "miscData" -> 'missingChannelCache' -> $4
               FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1 AND "workspaceType" = 'Slack'
                 AND "workspaceProjectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(self.workspace_project_id)
        .bind(name)
        .bind(miss_key)
        .fetch_optional(pool)
        .await;
        match row {
            Ok(Some(found)) => found,
            Ok(None) => (None, None),
            Err(error) => {
                tracing::warn!(%project_id, %error, "the Slack channels a project keeps could not be read");
                (None, None)
            }
        }
    }

    /// Coalesces concurrent `conversations.list` scans on the same Slack connection/workspace so
    /// parallel messages share a single scan (#21685).
    async fn look_for_coalesced(
        &self,
        name: &str,
        team_id: Option<&str>,
        organization: Option<&OrganizationConnection>,
    ) -> Result<Option<NamedSlackChannel>, SlackError> {
        let lookup_key = match self.kept_in {
            Some((_, project_id)) => format!(
                "{project_id}:{}:{}",
                self.workspace_project_id,
                team_id.unwrap_or_default()
            ),
            None => format!(
                "{}:{}",
                self.workspace_project_id,
                team_id.unwrap_or_default()
            ),
        };
        let wanted = key_of(name);
        let miss_key = missing_key(name, team_id);
        loop {
            enum Role {
                Leader(InFlightGuard),
                Waiter(watch::Receiver<Option<InFlightOutcome>>),
            }
            let role = {
                let mut map = IN_FLIGHT_LOOKUPS.lock();
                if let Some(existing) = map.get(&lookup_key) {
                    Role::Waiter(existing.clone())
                } else {
                    let (tx, rx) = watch::channel(None);
                    map.insert(lookup_key.clone(), rx);
                    Role::Leader(InFlightGuard {
                        key: lookup_key.clone(),
                        tx,
                        outcome: None,
                    })
                }
            };
            match role {
                Role::Waiter(mut rx) => {
                    let waited = loop {
                        if let Some(outcome) = rx.borrow().clone() {
                            break Some(outcome);
                        }
                        if rx.changed().outside().await.is_err() {
                            break rx.borrow().clone();
                        }
                    };
                    match waited {
                        Some(InFlightOutcome::FullScan(channels)) => {
                            if let Some(found) = channels.get(&wanted) {
                                return Ok(Some(found.clone()));
                            }
                            self.keep_missing(&miss_key).await;
                            return Ok(None);
                        }
                        Some(InFlightOutcome::PartialScan(channels)) => {
                            if let Some(found) = channels.get(&wanted) {
                                return Ok(Some(found.clone()));
                            }
                            let (kept_since, missing_since) =
                                self.cached_since(&wanted, &miss_key).await;
                            if let Some(kept) =
                                kept_since.and_then(|entry| read_kept(&entry, name, team_id))
                            {
                                return Ok(Some(kept));
                            }
                            if is_recently_missing(missing_since.as_ref(), Utc::now()) {
                                return Ok(None);
                            }
                            // The leader stopped early on a different channel; scan for ours.
                        }
                        Some(InFlightOutcome::RateLimited(secs)) => {
                            return Err(SlackError::Api {
                                code: "HTTP 429".to_owned(),
                                message: format!("Retry-After: {secs}"),
                            });
                        }
                        Some(InFlightOutcome::Failed) | None => {
                            let (kept_since, missing_since) =
                                self.cached_since(&wanted, &miss_key).await;
                            if let Some(kept) =
                                kept_since.and_then(|entry| read_kept(&entry, name, team_id))
                            {
                                return Ok(Some(kept));
                            }
                            if is_recently_missing(missing_since.as_ref(), Utc::now()) {
                                return Ok(None);
                            }
                        }
                    }
                }
                Role::Leader(mut guard) => {
                    let (found, seen) = self.look_for_collecting(name, team_id, organization).await;
                    match &found {
                        Ok(None) => {
                            self.keep_missing(&miss_key).await;
                            guard.outcome = Some(InFlightOutcome::FullScan(Arc::new(seen)));
                        }
                        Ok(Some(_)) => {
                            guard.outcome = Some(InFlightOutcome::PartialScan(Arc::new(seen)));
                        }
                        Err(err) => {
                            if let Some(wait) = err.rate_limit_retry_after() {
                                guard.outcome =
                                    Some(InFlightOutcome::RateLimited(wait.as_secs().max(1)));
                            } else {
                                guard.outcome = Some(InFlightOutcome::Failed);
                            }
                        }
                    }
                    return found;
                }
            }
        }
    }

    /// The first channel of that name in the list Slack gives now, plus all channels read during
    /// the scan so coalesced waiters can reuse them without re-scanning (#21685).
    async fn look_for_collecting(
        &self,
        name: &str,
        team_id: Option<&str>,
        organization: Option<&OrganizationConnection>,
    ) -> (
        Result<Option<NamedSlackChannel>, SlackError>,
        HashMap<String, NamedSlackChannel>,
    ) {
        let wanted = key_of(name);
        let workspaces: Vec<Option<String>> = match (organization, team_id) {
            (Some(_), Some(team_id)) => vec![Some(team_id.to_owned())],
            (Some(organization), None) => workspace_ids_to_search(organization, None)
                .into_iter()
                .map(Some)
                .collect(),
            (None, _) => vec![None],
        };
        let mut read = Map::new();
        let mut seen = HashMap::new();
        let mut found = Ok(None);
        let mut had_workspace_error = false;
        for workspace in workspaces {
            found = self
                .read_until(&wanted, workspace.as_deref(), &mut read, &mut seen)
                .await;
            match &found {
                Ok(None) => {}
                // One workspace of an organization that does not answer is looked past.
                Err(error) if organization.is_some() => {
                    tracing::warn!(%error, "a workspace of a Slack organization did not list its channels");
                    had_workspace_error = true;
                    found = Ok(None);
                }
                _ => break,
            }
        }
        self.keep(read, organization).await;
        if had_workspace_error && matches!(found, Ok(None)) {
            return (
                Err(SlackError::Transport(
                    "One or more Slack organization workspaces did not list their channels."
                        .to_owned(),
                )),
                seen,
            );
        }
        (found, seen)
    }

    /// Reads the channels of a workspace page by page until the one named `wanted`, writing each
    /// into `read` as the connection keeps it (`listChannelPages`).
    async fn read_until(
        &self,
        wanted: &str,
        workspace: Option<&str>,
        read: &mut Map<String, Value>,
        seen: &mut HashMap<String, NamedSlackChannel>,
    ) -> Result<Option<NamedSlackChannel>, SlackError> {
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_CHANNEL_PAGES {
            let (channels, next) = self
                .slack
                .conversations_list_in(
                    self.auth_token,
                    "public_channel,private_channel",
                    workspace,
                    cursor.as_deref(),
                )
                .await?;
            for channel in channels.into_iter().filter(|it| !it.name.is_empty()) {
                let name = key_of(&channel.name);
                let is_wanted = name == wanted;
                let mut kept = json!({
                    "id": channel.id,
                    "name": channel.name,
                    "workspaceType": "Slack",
                    "lastUpdated": now,
                });
                if let Some(workspace) = workspace {
                    kept["teamId"] = json!(workspace);
                }
                read.entry(name.clone()).or_insert(kept);
                let named = NamedSlackChannel {
                    id: channel.id,
                    name: channel.name,
                    team_id: workspace.map(str::to_owned),
                    was_kept: false,
                };
                seen.entry(name).or_insert_with(|| named.clone());
                if is_wanted {
                    return Ok(Some(named));
                }
            }
            match next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok(None)
    }

    /// Keeps the channels read beside those the connection keeps (`updateChannelsInCache`): a
    /// channel of the organization's default workspace is not replaced by another workspace's of
    /// the same name. When they cannot be kept they are read again for the next message.
    async fn keep(
        &self,
        mut read: Map<String, Value>,
        organization: Option<&OrganizationConnection>,
    ) {
        if let Some(default) = organization.and_then(|it| it.default_workspace_id.as_deref()) {
            let is_of_default =
                |channel: &Value| channel.get("teamId").and_then(Value::as_str) == Some(default);
            read.retain(|name, channel| {
                is_of_default(channel) || !self.entry(name).is_some_and(is_of_default)
            });
        }
        let Some((pool, project_id)) = self.kept_in.filter(|_| !read.is_empty()) else {
            return;
        };
        let mut found_miss_keys: Vec<String> = Vec::with_capacity(read.len() * 2);
        for (name, channel) in &read {
            found_miss_keys.push(name.clone());
            if let Some(team) = channel
                .get("teamId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                found_miss_keys.push(format!("{team}:{name}"));
            }
        }
        let kept = sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken"
               SET "miscData" =
                     CASE WHEN jsonb_typeof("miscData") = 'object'
                          THEN "miscData" ELSE '{}'::jsonb END
                     || jsonb_build_object(
                          'channelCache',
                          CASE WHEN jsonb_typeof("miscData" -> 'channelCache') = 'object'
                               THEN "miscData" -> 'channelCache' ELSE '{}'::jsonb END
                          || $3::jsonb,
                          'missingChannelCache',
                          (CASE WHEN jsonb_typeof("miscData" -> 'missingChannelCache') = 'object'
                                THEN "miscData" -> 'missingChannelCache' ELSE '{}'::jsonb END)
                          - $4::text[]
                     ),
                   "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "projectId" = $1 AND "workspaceType" = 'Slack'
                 AND "workspaceProjectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(self.workspace_project_id)
        .bind(Value::Object(read))
        .bind(&found_miss_keys)
        .execute(pool)
        .await;
        if let Err(error) = kept {
            tracing::warn!(%project_id, %error, "the Slack channels read could not be kept");
        }
    }

    /// Remembers that `miss_key` was not found in Slack's channel list so subsequent messages do
    /// not re-scan `conversations.list` for [`MISSING_CHANNEL_TTL`] (#21685).
    async fn keep_missing(&self, miss_key: &str) {
        let Some((pool, project_id)) = self.kept_in else {
            return;
        };
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let patch = json!({ miss_key: now });
        let saved = sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken"
               SET "miscData" =
                     CASE WHEN jsonb_typeof("miscData") = 'object'
                          THEN "miscData" ELSE '{}'::jsonb END
                     || jsonb_build_object(
                          'missingChannelCache',
                          CASE WHEN jsonb_typeof("miscData" -> 'missingChannelCache') = 'object'
                               THEN "miscData" -> 'missingChannelCache' ELSE '{}'::jsonb END
                          || $3::jsonb
                     ),
                   "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "projectId" = $1 AND "workspaceType" = 'Slack'
                 AND "workspaceProjectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(self.workspace_project_id)
        .bind(patch)
        .execute(pool)
        .await;
        if let Err(error) = saved {
            tracing::warn!(%project_id, %error, "a missing Slack channel could not be cached");
        }
    }

    /// The channel of that name instead of `gone`, which the connection kept and Slack does not
    /// have any more: deleted, and maybe made again. `gone` is forgotten.
    pub async fn find_instead_of(
        &self,
        gone: &str,
        name: &str,
        team_id: Option<&str>,
        organization: Option<&OrganizationConnection>,
    ) -> Result<Option<NamedSlackChannel>, SlackError> {
        self.forget(gone, &key_of(name)).await;
        let found = self.look_for_coalesced(name, team_id, organization).await?;
        let replaced = found.filter(|found| found.id != gone);
        if replaced.is_none() {
            self.keep_missing(&missing_key(name, team_id)).await;
        }
        Ok(replaced)
    }

    async fn forget(&self, channel_id: &str, name: &str) {
        let Some((pool, project_id)) = self.kept_in else {
            return;
        };
        let forgotten = sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken"
               SET "miscData" = "miscData" #- ARRAY['channelCache', $3],
                   "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "projectId" = $1 AND "workspaceType" = 'Slack'
                 AND "workspaceProjectId" = $2 AND "deletedAt" IS NULL
                 AND "miscData" #>> ARRAY['channelCache', $3, 'id'] = $4"#,
        )
        .bind(project_id)
        .bind(self.workspace_project_id)
        .bind(name)
        .bind(channel_id)
        .execute(pool)
        .await;
        if let Err(error) = forgotten {
            tracing::warn!(%project_id, %error, "a Slack channel that is gone could not be forgotten");
        }
    }
}

/// What a channel is kept under: its name in lower case, without the "#" it may be written with.
fn key_of(name: &str) -> String {
    name.strip_prefix('#').unwrap_or(name).to_lowercase()
}

/// Key under `miscData.missingChannelCache` scoped by workspace when an Enterprise workspace is
/// explicitly named (#21685).
fn missing_key(name: &str, team_id: Option<&str>) -> String {
    let key = key_of(name);
    match team_id.map(str::trim).filter(|id| !id.is_empty()) {
        Some(team) => format!("{team}:{key}"),
        None => key,
    }
}

/// Whether `entry` carries a `missingChannelCache` timestamp within [`MISSING_CHANNEL_TTL`].
fn is_recently_missing(entry: Option<&Value>, now: DateTime<Utc>) -> bool {
    let Some(raw) = entry.and_then(Value::as_str) else {
        return false;
    };
    let Ok(recorded_at) = DateTime::parse_from_rfc3339(raw) else {
        return false;
    };
    let elapsed = now.signed_duration_since(recorded_at.with_timezone(&Utc));
    elapsed >= ChronoDuration::zero() && elapsed < MISSING_CHANNEL_TTL
}

/// A channel as the connection keeps it. For one workspace of an Enterprise organization, only
/// one kept as that workspace's, or kept before workspaces were.
fn read_kept(entry: &Value, name: &str, team_id: Option<&str>) -> Option<NamedSlackChannel> {
    let text = |key: &str| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let kept_team = text("teamId");
    if team_id.is_some_and(|wanted| kept_team.is_some_and(|kept| kept != wanted)) {
        return None;
    }
    Some(NamedSlackChannel {
        id: text("id")?.to_owned(),
        name: text("name").map_or_else(|| key_of(name), str::to_owned),
        team_id: kept_team.map(str::to_owned),
        was_kept: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_the_connection_keeps_is_used_unless_it_is_another_workspaces() {
        let misc_data = json!({
            "channelCache": { "ops": { "id": "C1", "name": "ops", "teamId": "T1" } }
        });
        let slack = SlackClient::new("http://127.0.0.1:9", false);
        let names = SlackChannelNames {
            slack: &slack,
            kept_in: None,
            workspace_project_id: "E1",
            auth_token: "xoxb-1",
            misc_data: &misc_data,
        };
        let kept = |name: &str, team| names.kept(name, team).map(|channel| channel.id);
        assert_eq!(kept("ops", None).as_deref(), Some("C1"));
        assert_eq!(kept("#Ops", Some("T1")).as_deref(), Some("C1"));
        assert_eq!(kept("ops", Some("T2")), None);
        assert_eq!(kept("dev", None), None);
        assert!(!format!("{names:?}").contains("xoxb-1"));
    }
}
