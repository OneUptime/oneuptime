//! Live Slack & Microsoft Teams message updates for on-call policy runs
//! (`OnCallPolicyRunMessage.ts`, `OnCallPolicyRunMessageView.ts`, `WorkspaceLiveMessages.ts`, `#14051`).
//!
//! - Renders the current progress of an `OnCallDutyPolicyExecutionLog` (waiting, paging,
//!   escalated, acknowledged, or completed) into markdown and plain text;
//! - Computes a deterministic SHA-256 `contentHash` to avoid redundant workspace edits
//!   (`WorkspaceLiveMessageEdit::Unchanged`);
//! - Updates every kept `WorkspaceLiveMessage` row matching `OnCallPolicyRun:<executionLogId>`
//!   via Slack `chat.update` (`ou_notifications::slack::SlackClient`) or Microsoft Teams Bot
//!   Framework activity updates (`ou_notifications::teams::build_adaptive_card_v15`);
//! - Provides [`OnCallWorkspaceMessaging`], a real [`WorkspaceMessaging`] implementation with
//!   Node's per-run refresh coalescing (concurrent refreshes for the same run collapse into one
//!   follow-up pass).

use crate::on_their_way;
use crate::pg::pg_err;
use crate::state::DomainError;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_crypto::decrypt_with_rotation;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, NotPortedWorkspaceMessaging, PlaybookApproval, WorkspaceAccount,
    WorkspaceChannelNameSource, WorkspaceChannelsCreated, WorkspaceInviteReason, WorkspaceMessage,
    WorkspaceMessagesOfMany, WorkspaceMessaging, WorkspacePostedMessage, WorkspaceRecord,
    WorkspaceRecordChannel, WorkspaceType,
};
use ou_notifications::slack::{build_slack_blocks, SlackBlockInput, SlackClient};
use ou_notifications::teams::{build_adaptive_card_v15, MicrosoftTeamsServiceUrl};
use ou_runtime::job_places::WaitsOutside;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, LazyLock};
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// Why a live message whose stored Bot Framework address is not a Microsoft Teams host is not
/// updated (Node's `MicrosoftTeamsServiceUrl.resolve`).
pub const UNTRUSTED_TEAMS_SERVICE_URL_MESSAGE: &str = "The Microsoft Teams service URL stored for this conversation is not a Microsoft Bot Framework endpoint, so OneUptime will not send to it. Remove the OneUptime app from this team or chat in Microsoft Teams and add it again.";

/// Prefix of `WorkspaceLiveMessage.messageKey` for on-call policy runs (`WorkspaceLiveMessageKey.forOnCallPolicyRun`).
pub const ON_CALL_POLICY_RUN_MESSAGE_KEY_PREFIX: &str = "OnCallPolicyRun:";

/// Default Slack Web API base URL.
pub const DEFAULT_SLACK_API_BASE_URL: &str = "https://slack.com/api";

/// HTTP timeout for live workspace message updates.
const WORKSPACE_UPDATE_TIMEOUT: StdDuration = StdDuration::from_secs(10);

/// Configuration for [`refresh_on_call_policy_run_message_now`] and [`OnCallWorkspaceMessaging`].
#[derive(Debug, Clone)]
pub struct RunMessageConfig {
    /// Slack Web API base URL (overrideable in tests to point at a local mock server).
    pub slack_api_base_url: String,
    /// Whether to enforce Slack's official hostname allowlist (true in prod, false for mock tests).
    pub enforce_slack_hosts: bool,
    /// Optional Teams Bot Framework service URL override for mock tests.
    pub teams_service_url_override: Option<String>,
    /// Primary encryption secret for decrypting `WorkspaceProjectAuthToken.authToken`.
    pub encryption_secret: String,
    /// Optional previous encryption secret during key rotation.
    pub previous_encryption_secret: Option<String>,
}

impl Default for RunMessageConfig {
    fn default() -> Self {
        Self {
            slack_api_base_url: DEFAULT_SLACK_API_BASE_URL.to_string(),
            enforce_slack_hosts: true,
            teams_service_url_override: None,
            encryption_secret: String::new(),
            previous_encryption_secret: None,
        }
    }
}

/// Summary of one refresh pass across all `WorkspaceLiveMessage` rows kept for a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunMessageRefreshReport {
    /// Messages edited in place in Slack or Teams.
    pub updated: u64,
    /// Messages whose `contentHash` already matched (no API call made).
    pub unchanged: u64,
    /// Messages whose workspace API call failed (logged; next refresh retries).
    pub failed: u64,
}

/// Per-person progress line rendered in an on-call run's live chat message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunPersonLine {
    /// Display name (or email) of the responder.
    pub name: String,
    /// Distinct delivery channels used (e.g. `"SMS"`, `"Call"`, `"Push"`).
    pub channels: Vec<String>,
    /// How many notifications went out to this responder in this run.
    pub notification_count: usize,
    /// Whether this responder acknowledged the page.
    pub acknowledged: bool,
    /// Whether this responder escalated / passed on the page.
    pub passed_on: bool,
}

/// Snapshot of an `OnCallDutyPolicyExecutionLog` used to render its live chat message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnCallPolicyRunView {
    /// Execution log UUID.
    pub execution_log_id: Uuid,
    /// Project UUID.
    pub project_id: Uuid,
    /// On-call duty policy name (or `"On-Call Policy"` for direct pages).
    pub policy_name: String,
    /// Current status string (`Waiting`, `Executing`, `Execution Completed`, etc.).
    pub status: String,
    /// Human-readable status message.
    pub status_message: String,
    /// Triggered record label (e.g. `"Incident INC-42"` or `"Alert #7"`).
    pub record_label: String,
    /// Optional page message / title.
    pub page_message: Option<String>,
    /// Name of who acknowledged the run, if acknowledged.
    pub acknowledged_by_name: Option<String>,
    /// When paging starts (for `Waiting` runs).
    pub paging_starts_at: Option<DateTime<Utc>>,
    /// Non-zero when this run is a page-again reminder.
    pub page_again_number: i32,
    /// Per-person progress lines in order.
    pub people: Vec<RunPersonLine>,
}

/// Formats the canonical `WorkspaceLiveMessage.messageKey` for `execution_log_id`.
pub fn message_key_for_run(execution_log_id: Uuid) -> String {
    format!("{ON_CALL_POLICY_RUN_MESSAGE_KEY_PREFIX}{execution_log_id}")
}

/// Computes the deterministic SHA-256 hex content hash of a rendered live message.
pub fn content_hash_of(plain_text: &str, markdown: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(plain_text.as_bytes());
    hasher.update(b"\n---\n");
    hasher.update(markdown.as_bytes());
    hex::encode(hasher.finalize())
}

/// Renders Node's plain-text notification summary (`OnCallPolicyRunMessageView.getPlainText`).
pub fn render_run_message_plain_text(view: &OnCallPolicyRunView) -> String {
    let again_suffix = if view.page_again_number > 0 {
        format!(" (reminder #{})", view.page_again_number)
    } else {
        String::new()
    };
    if let Some(ref ack_name) = view.acknowledged_by_name {
        return format!(
            "{ack_name} acknowledged {}, so {} stopped paging.",
            view.record_label, view.policy_name
        );
    }
    match view.status.as_str() {
        "Waiting" => format!(
            "{} is waiting to page for {}{again_suffix}.",
            view.policy_name, view.record_label
        ),
        "Execution Completed - No One Notified" => format!(
            "{} could not reach anyone for {}{again_suffix}.",
            view.policy_name, view.record_label
        ),
        "Execution Completed" | "Executed" => format!(
            "{} finished paging for {}{again_suffix}.",
            view.policy_name, view.record_label
        ),
        "Error" => format!(
            "{} stopped with an error for {}: {}",
            view.policy_name, view.record_label, view.status_message
        ),
        _ => format!(
            "{} is paging for {}{again_suffix}.",
            view.policy_name, view.record_label
        ),
    }
}

/// Renders Node's markdown live message body (`OnCallPolicyRunMessageView.render`).
pub fn render_run_message_markdown(view: &OnCallPolicyRunView) -> String {
    let again_suffix = if view.page_again_number > 0 {
        format!(" (reminder #{})", view.page_again_number)
    } else {
        String::new()
    };
    let mut lines = Vec::new();

    if let Some(ref ack_name) = view.acknowledged_by_name {
        lines.push(format!(
            "**{} acknowledged {}, so {} stopped paging**",
            ack_name, view.record_label, view.policy_name
        ));
    } else {
        let header = match view.status.as_str() {
            "Waiting" => format!(
                "**{} is waiting to page for {}{again_suffix}**",
                view.policy_name, view.record_label
            ),
            "Execution Completed - No One Notified" => format!(
                "**{} could not reach anyone for {}{again_suffix}**",
                view.policy_name, view.record_label
            ),
            "Execution Completed" | "Executed" => format!(
                "**{} finished paging for {}{again_suffix}**",
                view.policy_name, view.record_label
            ),
            "Error" => format!(
                "**{} stopped with an error for {}**",
                view.policy_name, view.record_label
            ),
            _ => format!(
                "**{} is paging for {}{again_suffix}**",
                view.policy_name, view.record_label
            ),
        };
        lines.push(header);
    }

    if let Some(ref msg) = view.page_message {
        let trimmed = msg.trim();
        if !trimmed.is_empty() {
            lines.push(format!("> {trimmed}"));
        }
    }

    if view.status == "Waiting" {
        if let Some(starts_at) = view.paging_starts_at {
            lines.push(format!(
                "Waiting for working hours. Paging starts at {}.",
                starts_at.format("%Y-%m-%d %H:%M UTC")
            ));
        } else {
            lines.push("Waiting for working hours.".to_string());
        }
    } else if !view.people.is_empty() {
        for person in &view.people {
            let mut parts = Vec::new();
            if person.acknowledged {
                parts.push("acknowledged".to_string());
            } else if person.passed_on {
                parts.push("escalated".to_string());
            }
            let times = match person.notification_count {
                0 => String::new(),
                1 => "paged once".to_string(),
                n => format!("paged {n} times"),
            };
            if !times.is_empty() {
                parts.push(times);
            }
            if !person.channels.is_empty() {
                parts.push(format!("by {}", person.channels.join(" and ")));
            }
            let detail = if parts.is_empty() {
                "paged".to_string()
            } else {
                parts.join(" · ")
            };
            lines.push(format!("• {}: {detail}", person.name));
        }
    } else if !view.status_message.trim().is_empty() {
        lines.push(view.status_message.trim().to_string());
    }

    lines.join("\n\n")
}

/// Reads an [`OnCallPolicyRunView`] directly from PostgreSQL for `execution_log_id`.
pub async fn read_run_message_view(
    pool: &PgPool,
    execution_log_id: Uuid,
) -> Result<Option<OnCallPolicyRunView>, DomainError> {
    let row = sqlx::query(
        r#"SELECT e."_id", e."projectId", e."status", e."statusMessage",
                  e."pagingStartsAt", e."pageMessage", e."pageAgainNumber",
                  e."acknowledgedByUserId",
                  COALESCE(p."name", 'On-Call Policy') AS policy_name,
                  COALESCE(u."name", u."email") AS ack_user_name,
                  e."triggeredByIncidentId", e."triggeredByAlertId",
                  e."triggeredByIncidentEpisodeId", e."triggeredByAlertEpisodeId",
                  (SELECT COALESCE(NULLIF(i."incidentNumberWithPrefix", ''), '#' || i."incidentNumber"::text)
                     FROM "Incident" i WHERE i."_id" = e."triggeredByIncidentId") AS inc_num,
                  (SELECT COALESCE(NULLIF(a."alertNumberWithPrefix", ''), '#' || a."alertNumber"::text)
                     FROM "Alert" a WHERE a."_id" = e."triggeredByAlertId") AS alert_num,
                  (SELECT COALESCE(NULLIF(ie."episodeNumberWithPrefix", ''), '#' || ie."episodeNumber"::text)
                     FROM "IncidentEpisode" ie WHERE ie."_id" = e."triggeredByIncidentEpisodeId") AS ie_num,
                  (SELECT COALESCE(NULLIF(ae."episodeNumberWithPrefix", ''), '#' || ae."episodeNumber"::text)
                     FROM "AlertEpisode" ae WHERE ae."_id" = e."triggeredByAlertEpisodeId") AS ae_num
           FROM "OnCallDutyPolicyExecutionLog" e
           LEFT JOIN "OnCallDutyPolicy" p ON p."_id" = e."onCallDutyPolicyId" AND p."deletedAt" IS NULL
           LEFT JOIN "User" u ON u."_id" = e."acknowledgedByUserId" AND u."deletedAt" IS NULL
           WHERE e."_id" = $1 AND e."deletedAt" IS NULL"#,
    )
    .bind(execution_log_id)
    .fetch_optional(pool)
    .await
    .map_err(pg_err("on_call_run_message"))?;

    let Some(row) = row else {
        return Ok(None);
    };

    let project_id: Uuid = row
        .try_get("projectId")
        .map_err(pg_err("on_call_run_message"))?;
    let policy_name: String = row
        .try_get("policy_name")
        .map_err(pg_err("on_call_run_message"))?;
    let status: String = row
        .try_get("status")
        .map_err(pg_err("on_call_run_message"))?;
    let status_message: String = row
        .try_get::<Option<String>, _>("statusMessage")
        .map_err(pg_err("on_call_run_message"))?
        .unwrap_or_default();
    let paging_starts_at: Option<DateTime<Utc>> = row
        .try_get("pagingStartsAt")
        .map_err(pg_err("on_call_run_message"))?;
    let page_message: Option<String> = row
        .try_get("pageMessage")
        .map_err(pg_err("on_call_run_message"))?;
    let page_again_number: i32 = row
        .try_get::<Option<i32>, _>("pageAgainNumber")
        .map_err(pg_err("on_call_run_message"))?
        .unwrap_or(0);
    let acknowledged_by_user_id: Option<Uuid> = row
        .try_get("acknowledgedByUserId")
        .map_err(pg_err("on_call_run_message"))?;
    let ack_user_name: Option<String> = row
        .try_get("ack_user_name")
        .map_err(pg_err("on_call_run_message"))?;
    let acknowledged_by_name =
        acknowledged_by_user_id.map(|uid| ack_user_name.unwrap_or_else(|| uid.to_string()));

    let record_label = if row
        .try_get::<Option<Uuid>, _>("triggeredByIncidentId")
        .map_err(pg_err("on_call_run_message"))?
        .is_some()
    {
        match row
            .try_get::<Option<String>, _>("inc_num")
            .map_err(pg_err("on_call_run_message"))?
        {
            Some(num) => format!("Incident {num}"),
            None => "this incident".to_string(),
        }
    } else if row
        .try_get::<Option<Uuid>, _>("triggeredByAlertId")
        .map_err(pg_err("on_call_run_message"))?
        .is_some()
    {
        match row
            .try_get::<Option<String>, _>("alert_num")
            .map_err(pg_err("on_call_run_message"))?
        {
            Some(num) => format!("Alert {num}"),
            None => "this alert".to_string(),
        }
    } else if row
        .try_get::<Option<Uuid>, _>("triggeredByIncidentEpisodeId")
        .map_err(pg_err("on_call_run_message"))?
        .is_some()
    {
        match row
            .try_get::<Option<String>, _>("ie_num")
            .map_err(pg_err("on_call_run_message"))?
        {
            Some(num) => format!("Incident Episode {num}"),
            None => "this incident episode".to_string(),
        }
    } else if row
        .try_get::<Option<Uuid>, _>("triggeredByAlertEpisodeId")
        .map_err(pg_err("on_call_run_message"))?
        .is_some()
    {
        match row
            .try_get::<Option<String>, _>("ae_num")
            .map_err(pg_err("on_call_run_message"))?
        {
            Some(num) => format!("Alert Episode {num}"),
            None => "this alert episode".to_string(),
        }
    } else {
        "this page".to_string()
    };

    // Read responder notification attempts for this execution log.
    let timeline_rows = sqlx::query(
        r#"SELECT t."userId",
                  COALESCE(NULLIF(u."name", ''), u."email", t."userId"::text) AS display_name,
                  t."status",
                  CASE WHEN t."userCallId" IS NOT NULL THEN 'call'
                       WHEN t."userSmsId" IS NOT NULL THEN 'SMS'
                       WHEN t."userEmailId" IS NOT NULL THEN 'email'
                       WHEN t."userPushId" IS NOT NULL THEN 'push'
                       WHEN t."userWhatsAppId" IS NOT NULL THEN 'WhatsApp'
                       WHEN t."userTelegramId" IS NOT NULL THEN 'Telegram'
                       WHEN t."userSlackId" IS NOT NULL THEN 'Slack'
                       WHEN t."userMicrosoftTeamsId" IS NOT NULL THEN 'Microsoft Teams'
                       ELSE 'notification' END AS channel_name
           FROM "UserOnCallLogTimeline" t
           LEFT JOIN "User" u ON u."_id" = t."userId" AND u."deletedAt" IS NULL
           WHERE t."onCallDutyPolicyExecutionLogId" = $1 AND t."deletedAt" IS NULL
           ORDER BY t."createdAt" ASC, t."_id" ASC"#,
    )
    .bind(execution_log_id)
    .fetch_all(pool)
    .await
    .map_err(pg_err("on_call_run_message"))?;

    let mut order: Vec<Uuid> = Vec::new();
    let mut by_user: BTreeMap<Uuid, (String, BTreeSet<String>, usize, bool, bool)> =
        BTreeMap::new();
    for trow in timeline_rows {
        let uid: Uuid = trow
            .try_get("userId")
            .map_err(pg_err("on_call_run_message"))?;
        let display_name: String = trow
            .try_get("display_name")
            .map_err(pg_err("on_call_run_message"))?;
        let st: String = trow
            .try_get::<Option<String>, _>("status")
            .map_err(pg_err("on_call_run_message"))?
            .unwrap_or_default();
        let ch: String = trow
            .try_get("channel_name")
            .map_err(pg_err("on_call_run_message"))?;
        if !by_user.contains_key(&uid) {
            order.push(uid);
        }
        let entry = by_user
            .entry(uid)
            .or_insert_with(|| (display_name, BTreeSet::new(), 0, false, false));
        entry.1.insert(ch);
        entry.2 += 1;
        if st == "Acknowledged" {
            entry.3 = true;
        }
        if st == "Passed On" {
            entry.4 = true;
        }
    }

    let people = order
        .into_iter()
        .filter_map(|uid| {
            let (name, ch_set, count, acked, passed_on) = by_user.remove(&uid)?;
            Some(RunPersonLine {
                name,
                channels: ch_set.into_iter().collect(),
                notification_count: count,
                acknowledged: acked,
                passed_on,
            })
        })
        .collect();

    Ok(Some(OnCallPolicyRunView {
        execution_log_id,
        project_id,
        policy_name,
        status,
        status_message,
        record_label,
        page_message,
        acknowledged_by_name,
        paging_starts_at,
        page_again_number,
        people,
    }))
}

/// Refreshes every kept `WorkspaceLiveMessage` row for `execution_log_id` right now.
/// Skips rows whose `contentHash` is unchanged; updates Slack via `chat.update` and Microsoft
/// Teams via Bot Framework activity PUT; never panics and logs per-message errors while
/// continuing with the remaining kept messages.
pub async fn refresh_on_call_policy_run_message_now(
    pool: &PgPool,
    execution_log_id: Uuid,
    config: &RunMessageConfig,
) -> Result<RunMessageRefreshReport, DomainError> {
    let key = message_key_for_run(execution_log_id);
    let kept_rows = sqlx::query(
        r#"SELECT "_id", "projectId", "workspaceType", "channelId", "messageId",
                  "contentHash", "messageData"
           FROM "WorkspaceLiveMessage"
           WHERE "messageKey" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(&key)
    .fetch_all(pool)
    .await
    .map_err(pg_err("on_call_run_message"))?;

    if kept_rows.is_empty() {
        return Ok(RunMessageRefreshReport::default());
    }

    let Some(view) = read_run_message_view(pool, execution_log_id).await? else {
        return Ok(RunMessageRefreshReport::default());
    };

    let plain_text = render_run_message_plain_text(&view);
    let markdown = render_run_message_markdown(&view);
    let new_hash = content_hash_of(&plain_text, &markdown);

    let slack_client = SlackClient::new(&config.slack_api_base_url, config.enforce_slack_hosts);
    // The bot's token goes to the Bot Framework address alone: no redirect is followed.
    let http_client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .timeout(WORKSPACE_UPDATE_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_default();

    let mut report = RunMessageRefreshReport::default();

    for row in kept_rows {
        let live_id: Uuid = row.try_get("_id").map_err(pg_err("on_call_run_message"))?;
        let project_id: Uuid = row
            .try_get("projectId")
            .map_err(pg_err("on_call_run_message"))?;
        let workspace_type: String = row
            .try_get("workspaceType")
            .map_err(pg_err("on_call_run_message"))?;
        let channel_id: String = row
            .try_get("channelId")
            .map_err(pg_err("on_call_run_message"))?;
        let message_id: String = row
            .try_get("messageId")
            .map_err(pg_err("on_call_run_message"))?;
        let existing_hash: Option<String> = row
            .try_get("contentHash")
            .map_err(pg_err("on_call_run_message"))?;
        let message_data: Option<Value> = row
            .try_get("messageData")
            .map_err(pg_err("on_call_run_message"))?;

        if message_id.trim().is_empty() {
            continue;
        }
        if existing_hash.as_deref() == Some(new_hash.as_str()) {
            report.unchanged += 1;
            continue;
        }

        let token = load_workspace_auth_token(pool, project_id, &workspace_type, config).await;
        let Some(auth_token) = token else {
            tracing::warn!(
                execution_log_id = %execution_log_id,
                workspace_type = %workspace_type,
                "No active workspace auth token found while refreshing on-call policy run live message"
            );
            report.failed += 1;
            continue;
        };

        let update_res: Result<(), String> = match workspace_type.as_str() {
            "Slack" => {
                let empty_images: HashMap<String, String> = HashMap::new();
                let built = build_slack_blocks(
                    &[SlackBlockInput::Markdown(markdown.clone())],
                    &empty_images,
                    true,
                );
                slack_client
                    .chat_update(
                        &auth_token,
                        &channel_id,
                        &message_id,
                        &plain_text,
                        &built.blocks,
                    )
                    .outside()
                    .await
                    .map(|_| ())
                    .map_err(|err| err.to_string())
            }
            "MicrosoftTeams" => 'teams: {
                let stored = message_data
                    .as_ref()
                    .and_then(|d| d.get("serviceUrl"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|url| !url.is_empty());
                // A stored address is sent the bot's token only when it is a Microsoft Teams host
                // (Node's `MicrosoftTeamsServiceUrl.resolve`).
                if config.teams_service_url_override.is_none()
                    && stored.is_some_and(|url| !MicrosoftTeamsServiceUrl::is_trusted(url))
                {
                    break 'teams Err(UNTRUSTED_TEAMS_SERVICE_URL_MESSAGE.to_string());
                }
                let service_url = config
                    .teams_service_url_override
                    .as_deref()
                    .or(stored)
                    .unwrap_or("https://smba.trafficmanager.net/amer/")
                    .trim_end_matches('/');
                let card = build_adaptive_card_v15(&plain_text, &markdown, &[], 0, false);
                let activity = json!({
                    "type": "message",
                    "id": message_id,
                    "text": plain_text,
                    "attachments": [{
                        "contentType": "application/vnd.microsoft.card.adaptive",
                        "content": card,
                    }],
                });
                let url =
                    format!("{service_url}/v3/conversations/{channel_id}/activities/{message_id}");
                match http_client
                    .put(&url)
                    .bearer_auth(&auth_token)
                    .json(&activity)
                    .send()
                    .outside()
                    .await
                {
                    Ok(resp) if resp.status().is_success() => Ok(()),
                    Ok(resp) => Err(format!(
                        "Teams updateActivity returned HTTP {}",
                        resp.status()
                    )),
                    Err(err) => Err(err.to_string()),
                }
            }
            other => Err(format!(
                "Unsupported workspace type '{other}' for live run message"
            )),
        };

        match update_res {
            Ok(()) => {
                if let Err(err) = sqlx::query(
                    r#"UPDATE "WorkspaceLiveMessage"
                       SET "contentHash" = $2, "updatedAt" = now(), "version" = "version" + 1
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(live_id)
                .bind(&new_hash)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        live_message_id = %live_id,
                        error = %err,
                        "Failed persisting WorkspaceLiveMessage contentHash"
                    );
                }
                report.updated += 1;
            }
            Err(err) => {
                tracing::warn!(
                    execution_log_id = %execution_log_id,
                    workspace_type = %workspace_type,
                    channel_id = %channel_id,
                    error = %err,
                    "Failed to refresh live workspace message for on-call policy run"
                );
                report.failed += 1;
            }
        }
    }

    Ok(report)
}

async fn load_workspace_auth_token(
    pool: &PgPool,
    project_id: Uuid,
    workspace_type: &str,
    config: &RunMessageConfig,
) -> Option<String> {
    let raw: Option<String> = sqlx::query_scalar(
        r#"SELECT "authToken" FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = $2 AND "deletedAt" IS NULL
           ORDER BY "updatedAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .bind(workspace_type)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let raw = raw.filter(|s| !s.trim().is_empty())?;
    if config.encryption_secret.is_empty() || !raw.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX) {
        return Some(raw);
    }
    match decrypt_with_rotation(
        &raw,
        &config.encryption_secret,
        config.previous_encryption_secret.as_deref(),
    ) {
        Ok(plain) => Some(plain),
        Err(_) => Some(raw),
    }
}

/// Real [`WorkspaceMessaging`] implementation backed by PostgreSQL, Slack `chat.update`, and
/// Microsoft Teams Bot Framework activity updates for `OnCallPolicyRunMessage.refresh` (`#14051`).
///
/// Coalesces concurrent `refresh_on_call_policy_run_message(execution_log_id)` calls per run so
/// bursts of timeline updates produce at most one in-flight edit plus one follow-up pass.
pub struct OnCallWorkspaceMessaging {
    refresher: RunMessageRefresher,
    fallback: Arc<dyn WorkspaceMessaging>,
}

/// The runs whose message is being drawn again now, each with how it is to be drawn once more
/// after that, when it was asked for meanwhile.
static BEING_DRAWN: LazyLock<Mutex<HashMap<Uuid, Option<RunMessageRefresher>>>> =
    LazyLock::new(Mutex::default);

/// Draws the live Slack and Microsoft Teams message of an on-call run again in the background
/// (`OnCallPolicyRunMessage.refresh`): it returns at once and never waits on a workspace, and
/// the refreshes asked for one run while one is running join into one more pass, as Node's do.
#[derive(Clone)]
pub struct RunMessageRefresher {
    pool: PgPool,
    config: RunMessageConfig,
}

impl std::fmt::Debug for RunMessageRefresher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunMessageRefresher")
            .field("slack_api_base_url", &self.config.slack_api_base_url)
            .finish_non_exhaustive()
    }
}

impl RunMessageRefresher {
    /// A refresher reading `pool` and editing the messages as `config` says.
    pub fn new(pool: PgPool, config: RunMessageConfig) -> Self {
        Self { pool, config }
    }

    /// Draws the message of the run `execution_log_id` again, awaited.
    pub async fn refresh_now(
        &self,
        execution_log_id: Uuid,
    ) -> Result<RunMessageRefreshReport, DomainError> {
        refresh_on_call_policy_run_message_now(&self.pool, execution_log_id, &self.config).await
    }

    /// Asks for the message of the run `execution_log_id` to be drawn again, in the
    /// background. Outside a Tokio runtime nothing is drawn.
    pub fn refresh(&self, execution_log_id: Uuid) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        match BEING_DRAWN.lock().entry(execution_log_id) {
            Entry::Occupied(mut once_more) => {
                once_more.insert(Some(self.clone()));
                return;
            }
            Entry::Vacant(first) => {
                first.insert(None);
            }
        }
        let first = self.clone();
        on_their_way::draw(async move {
            let mut next = Some(first);
            while let Some(refresher) = next {
                if let Err(err) = refresher.refresh_now(execution_log_id).await {
                    tracing::warn!(
                        execution_log_id = %execution_log_id,
                        error = %err,
                        "Background OnCallPolicyRunMessage.refresh failed"
                    );
                }
                let mut being_drawn = BEING_DRAWN.lock();
                next = being_drawn
                    .get_mut(&execution_log_id)
                    .and_then(Option::take);
                if next.is_none() {
                    being_drawn.remove(&execution_log_id);
                }
            }
        });
    }
}

/// Draws the message of a run again behind the job that moved it on.
pub(super) fn refresh_in_background(pool: &PgPool, config: &RunMessageConfig, run_id: Uuid) {
    RunMessageRefresher::new(pool.clone(), config.clone()).refresh(run_id);
}

impl std::fmt::Debug for OnCallWorkspaceMessaging {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnCallWorkspaceMessaging")
            .field("refresher", &self.refresher)
            .finish_non_exhaustive()
    }
}

impl OnCallWorkspaceMessaging {
    /// Creates an `OnCallWorkspaceMessaging` that handles `refresh_on_call_policy_run_message`
    /// and delegates unported non-on-call workspace operations to `NotPortedWorkspaceMessaging`.
    pub fn new(pool: PgPool, config: RunMessageConfig) -> Self {
        Self {
            refresher: RunMessageRefresher::new(pool, config),
            fallback: Arc::new(NotPortedWorkspaceMessaging),
        }
    }

    /// Creates an `OnCallWorkspaceMessaging` wrapping a custom fallback `WorkspaceMessaging`.
    pub fn with_fallback(
        pool: PgPool,
        config: RunMessageConfig,
        fallback: Arc<dyn WorkspaceMessaging>,
    ) -> Self {
        Self {
            refresher: RunMessageRefresher::new(pool, config),
            fallback,
        }
    }

    /// Runs a synchronous (awaited) refresh for `execution_log_id`, useful in workers & tests.
    pub async fn refresh_now(
        &self,
        execution_log_id: Uuid,
    ) -> Result<RunMessageRefreshReport, DomainError> {
        self.refresher.refresh_now(execution_log_id).await
    }
}

#[async_trait]
impl WorkspaceMessaging for OnCallWorkspaceMessaging {
    async fn open_record_channels(
        &self,
        record: &WorkspaceRecord,
        name: &WorkspaceChannelNameSource,
        is_private: bool,
    ) -> WorkspaceChannelsCreated {
        self.fallback
            .open_record_channels(record, name, is_private)
            .await
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        self.fallback
            .open_channels_for_rules_that_now_match(record)
            .await
    }

    async fn note_members_not_added(
        &self,
        record: &WorkspaceRecord,
        members: &[ChannelMembersNotAdded],
    ) {
        self.fallback.note_members_not_added(record, members).await;
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.fallback.post_message(message).await
    }

    async fn post_held_messages(&self, record: &WorkspaceRecord) -> Result<(), String> {
        self.fallback.post_held_messages(record).await
    }

    async fn post_messages_together(&self, messages: &WorkspaceMessagesOfMany) {
        self.fallback.post_messages_together(messages).await;
    }

    async fn connected_workspaces(&self, project_id: &str) -> Vec<WorkspaceType> {
        self.fallback.connected_workspaces(project_id).await
    }

    async fn account_in_workspace(
        &self,
        project_id: &str,
        user_id: &str,
        workspace_type: WorkspaceType,
    ) -> Option<WorkspaceAccount> {
        self.fallback
            .account_in_workspace(project_id, user_id, workspace_type)
            .await
    }

    async fn invite_users(
        &self,
        record: &WorkspaceRecord,
        user_ids: &[String],
        reason: WorkspaceInviteReason,
    ) {
        self.fallback.invite_users(record, user_ids, reason).await;
    }

    async fn invite_teams(&self, record: &WorkspaceRecord, team_ids: &[String]) {
        self.fallback.invite_teams(record, team_ids).await;
    }

    async fn archive_record_channels(&self, record: &WorkspaceRecord, markdown: &str) {
        self.fallback
            .archive_record_channels(record, markdown)
            .await;
    }

    async fn refresh_channel_topic(&self, record: &WorkspaceRecord) {
        self.fallback.refresh_channel_topic(record).await;
    }

    async fn refresh_announcement_card(&self, record: &WorkspaceRecord) {
        self.fallback.refresh_announcement_card(record).await;
    }

    fn refresh_on_call_policy_run_message(&self, execution_log_id: &str) {
        if let Ok(run_uuid) = Uuid::parse_str(execution_log_id.trim()) {
            self.refresher.refresh(run_uuid);
        }
    }

    async fn post_playbook_approval(&self, approval: &PlaybookApproval) -> usize {
        self.fallback.post_playbook_approval(approval).await
    }

    async fn refresh_playbook_approvals(&self, project_id: &str, run_id: &str) {
        self.fallback
            .refresh_playbook_approvals(project_id, run_id)
            .await;
    }
}
