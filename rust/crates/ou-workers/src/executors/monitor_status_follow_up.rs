//! `MonitorStatusTimeline:FollowUpStatusChanges` (Node's job, and
//! `MonitorStatusTimelineService.followUpWaitingStatusChanges` and
//! `createStatusChangeFeedItem`): what follows a monitor's status change, run after it was
//! made rather than while the monitor's status was written, so a slow Slack workspace never
//! holds up the monitor's next result (#12321).
//!
//! Its feed item, `🔴 Changed Monitor **[API](…) State** to **Offline**`, filed when the
//! status changed and credited to whoever changed it, posted to the monitor's Slack,
//! Microsoft Teams and Mattermost channels and to those its project's rules name, led by
//! that person.
//!
//! Each status change has a job of its own (`monitor-status-followup:<id>`), queued as it
//! is made ([`queue_key`]); a run that fails is tried again by the queue. Node keeps a
//! monitor's status changes waiting in a line, followed up one at a time in the order they
//! were made: here two made moments apart may be followed up side by side, so their
//! messages can reach a channel in either order.
//!
//! The network devices bound to the monitor take its status where the status change is
//! made, right after it is written (`ou_domain_core`'s status timeline), as Node bridges a
//! status change made outside a result's evaluation. The monitor's owners are told by
//! `MonitorOwner:SendStatusChangeNotification`, not here.

use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::support::ExecutorDeps;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceMessage, WorkspaceRecord};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{create_feed_item, FeedItem, FeedTable};
use ou_model_hooks::DashboardUrl;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The job's name (`MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB`).
pub const MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB: &str = "MonitorStatusTimeline:FollowUpStatusChanges";

/// `MonitorFeedEventType.MonitorStatusChanged`.
pub const MONITOR_STATUS_CHANGED: &str = "MonitorStatusChanged";

/// A monitor's feed (`MonitorFeed`).
pub const MONITOR_FEED: FeedTable = FeedTable {
    table: "MonitorFeed",
    record_column: "monitorId",
    event_type_column: "monitorFeedEventType",
};

/// The key a status change's follow-up job is queued under: one job per status change.
pub fn queue_key(status_change_id: Uuid) -> String {
    format!("monitor-status-followup:{status_change_id}")
}

/// A status change, as its follow-up reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusChange {
    pub id: Uuid,
    pub project_id: Uuid,
    pub monitor_id: Uuid,
    pub monitor_status_id: Uuid,
    pub root_cause: Option<String>,
    /// Who made it, when a person did.
    pub created_by_user_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

/// What following up one status change did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusChangeFollowedUp {
    /// Whether the status change was there to follow up: false when it, or its monitor, was
    /// deleted since.
    pub found: bool,
    /// Whether its feed item was written.
    pub feed_item_written: bool,
    /// Channels and chats its message went to.
    pub posts: usize,
}

/// Reads status change `id` as OneUptime (`isRoot`): none when it was deleted since.
pub async fn read_status_change(
    pool: &PgPool,
    id: Uuid,
) -> Result<Option<StatusChange>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "monitorId", "monitorStatusId",
                  "rootCause", "createdByUserId", "createdAt"
           FROM "MonitorStatusTimeline"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(StatusChange {
        id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        monitor_id: row.try_get("monitorId")?,
        monitor_status_id: row.try_get("monitorStatusId")?,
        root_cause: row.try_get("rootCause")?,
        created_by_user_id: row.try_get("createdByUserId")?,
        created_at: row.try_get("createdAt")?,
    }))
}

/// The emoji a status change opens with (`MonitorStatusChangeMessage.getStateEmoji`):
/// green for up, red for offline, an arrow for any other.
pub fn state_emoji(is_operational: bool, is_offline: bool) -> &'static str {
    if is_operational {
        "🟢"
    } else if is_offline {
        "🔴"
    } else {
        "➡️"
    }
}

/// One monitor's status change, as its feed item and its message in a channel say it
/// (`MonitorStatusChangeMessage.ofOne`): `🔴 Changed Monitor **[API](…) State** to
/// **Offline**`, the names placed as text.
pub fn status_change_markdown(
    state_emoji: &str,
    monitor_name: &str,
    monitor_link: &str,
    state_name: &str,
) -> String {
    FeedMarkdown::template(
        &["", " Changed Monitor **[", "](", ") State** to **", "**"],
        &[
            MarkdownArg::Text(state_emoji),
            MarkdownArg::Text(monitor_name),
            MarkdownArg::Text(monitor_link),
            MarkdownArg::Text(state_name),
        ],
    )
    .into_string()
}

/// What the feed item says beside, folded away: the status change's cause, as the
/// Markdown it was written in.
pub fn status_change_cause_markdown(root_cause: Option<&str>) -> String {
    let cause = FeedMarkdown::as_markdown(root_cause.unwrap_or_default());
    FeedMarkdown::template(&["**Cause:**\n    ", ""], &[MarkdownArg::Markdown(&cause)])
        .into_string()
}

/// The status change's feed item, as `createStatusChangeFeedItem` makes it; none when its
/// monitor was deleted since.
pub async fn status_change_feed_item(
    pool: &PgPool,
    dashboard_url: &DashboardUrl,
    change: &StatusChange,
) -> Result<Option<FeedItem>, sqlx::Error> {
    let monitor_name: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "name" FROM "Monitor" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(change.monitor_id)
    .fetch_optional(pool)
    .await?;
    let Some(monitor_name) = monitor_name else {
        return Ok(None);
    };
    let status = sqlx::query(
        r#"SELECT "name", "color", "isOperationalState", "isOfflineState"
           FROM "MonitorStatus" WHERE "_id" = $1"#,
    )
    .bind(change.monitor_status_id)
    .fetch_optional(pool)
    .await?;
    let (state_name, color, is_operational, is_offline) = match &status {
        Some(status) => (
            status
                .try_get::<Option<String>, _>("name")?
                .unwrap_or_default(),
            status.try_get::<Option<String>, _>("color")?,
            status
                .try_get::<Option<bool>, _>("isOperationalState")?
                .unwrap_or(false),
            status
                .try_get::<Option<bool>, _>("isOfflineState")?
                .unwrap_or(false),
        ),
        None => (String::new(), None, false, false),
    };
    let monitor_link = dashboard_url.add_route(&format!(
        "/{}/monitors/{}",
        change.project_id, change.monitor_id
    ));
    Ok(Some(FeedItem {
        record_id: change.monitor_id.to_string(),
        project_id: change.project_id.to_string(),
        event_type: MONITOR_STATUS_CHANGED.to_string(),
        feed_info_in_markdown: status_change_markdown(
            state_emoji(is_operational, is_offline),
            monitor_name.as_deref().unwrap_or_default(),
            &monitor_link,
            &state_name,
        ),
        more_information_in_markdown: Some(status_change_cause_markdown(
            change.root_cause.as_deref(),
        )),
        display_color: color,
        user_id: change.created_by_user_id.map(|id| id.to_string()),
        posted_at: Some(
            change
                .created_at
                .to_rfc3339_opts(SecondsFormat::Millis, true),
        ),
        extra: Map::new(),
    }))
}

/// Follows up one status change (`followUpStatusChange`): its feed item, posted to the
/// monitor's channels led by whoever made it. A read that fails fails the caller, for its
/// job to be tried again; a status change, or a monitor, deleted since has nothing to
/// follow up.
pub async fn follow_up_status_change(
    deps: &ExecutorDeps,
    status_change_id: Uuid,
) -> Result<StatusChangeFollowedUp, sqlx::Error> {
    let mut done = StatusChangeFollowedUp::default();
    let Some(change) = read_status_change(&deps.pool, status_change_id).await? else {
        return Ok(done);
    };
    let dashboard_url = DashboardUrl::from_env(&deps.env);
    let Some(item) = status_change_feed_item(&deps.pool, &dashboard_url, &change).await? else {
        return Ok(done);
    };
    done.found = true;
    let markdown = item.feed_info_in_markdown.clone();
    if create_feed_item(&deps.service, MONITOR_FEED, item)
        .await
        .is_none()
    {
        return Ok(done);
    }
    done.feed_item_written = true;
    let mut message = WorkspaceMessage::new(
        WorkspaceRecord::new(
            change.project_id.to_string(),
            WorkspaceEventType::Monitor,
            change.monitor_id.to_string(),
        ),
        markdown,
    );
    message.author_user_id = change.created_by_user_id.map(|id| id.to_string());
    done.posts = deps.workspace_messaging.post_message(&message).await.len();
    Ok(done)
}

/// The job: follows up the status change it names (`monitorStatusTimelineId`). A job that
/// names no monitor is dropped, as Node drops one; one that names no status change has none
/// waiting, as each status change is queued with a job of its own.
pub async fn follow_up_status_changes(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let id_of = |key: &str| {
        data.get(key)
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
    };
    let Some(monitor_id) = id_of("monitorId") else {
        tracing::warn!(
            "{MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB}: a job that does not say which monitor it is for was dropped."
        );
        return Ok(0);
    };
    let Some(status_change_id) = id_of("monitorStatusTimelineId") else {
        tracing::debug!(
            %monitor_id,
            "{MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB}: the job names no status change of the monitor; none is waiting."
        );
        return Ok(0);
    };
    let done = follow_up_status_change(deps, status_change_id)
        .await
        .map_err(|error| {
            HandlerError::Failed(format!(
                "Monitor {monitor_id}: status change {status_change_id} could not be followed up: {error}"
            ))
        })?;
    Ok(u64::from(done.found))
}
