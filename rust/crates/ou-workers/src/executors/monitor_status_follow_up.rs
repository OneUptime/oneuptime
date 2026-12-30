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
//! A monitor's status changes are followed up one at a time, in the order they were made,
//! so the last message a channel hears about a monitor is its current status. Each has a
//! job of its own ([`follow_up_job`]), queued as it is made, under the monitor's status
//! lock; one whose monitor has an earlier status change still to follow up waits for its
//! turn ([`HandlerError::NotItsTurn`]), and looks again shortly. A run that fails is tried
//! again, up to three times, with the later ones waiting behind it; after the last it is
//! left out, with an error logged, so that one status change can never hold up the rest.
//!
//! A status that was over already when it was added is no news of the monitor
//! ([`history_follow_up_job`]): its feed and its channels are told what was added to its history.
//!
//! The status changes one change made to many monitors - an incident declared on them, a
//! maintenance event starting or ending - are followed up together, in one job
//! ([`follow_up_together_job`]): each files its feed item, and each channel hears of them in
//! one message naming the monitors it would have heard of one at a time
//! (`followUpTogether`, #12330).
//!
//! The network devices bound to the monitor take its status where the status change is
//! made, right after it is written (`ou_domain_core`'s status timeline), as Node bridges a
//! status change made outside a result's evaluation. The monitor's owners are told by
//! `MonitorOwner:SendStatusChangeNotification`, not here.

use crate::cron::{HandlerError, WorkerJobContext};
use crate::executors::support::ExecutorDeps;
use crate::queues::QueueName;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMessage, WorkspaceMessageOfMany, WorkspaceMessagesOfMany,
    WorkspaceRecord,
};
use ou_jobs::{EnqueueJob, JobError, PgJobQueue};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::entry_words::state_added_to_history;
use ou_model_hooks::feed::{create_feed_item, FeedItem, FeedTable};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::time::Duration;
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

/// What the key a status change's follow-up job is queued under starts with; its id follows.
const QUEUE_KEY_PREFIX: &str = "monitor-status-followup:";

/// The same, for the job of status changes followed up together; their first one's id follows.
const TOGETHER_KEY_PREFIX: &str = "monitor-status-followup-together:";

/// What a create of a status change says beside it when others made with it are followed up
/// with it: its own follow-up is then left to them ([`follow_up_together_job`]).
pub const FOLLOWED_UP_TOGETHER: &str = "followedUpTogether";

/// What a create of a status event says beside it when a pause, rather than the monitor's
/// own switch, leaves its time out of uptime or counts it again: `{"isOff", "pausedBy"}`
/// (`recordMonitoringSwitch` with a root cause).
pub const MARKS_MONITORING: &str = "marksMonitoring";

/// What the state event that resolves an incident says beside it when a monitor's own check
/// resolves it and decides that monitor's status: the monitor's id. The incident lets go of the
/// monitor, and leaves its status as the check decides it.
pub const STATUS_DECIDED_BY_CHECK_OF: &str = "statusDecidedByCheckOf";

/// What a status event equal to the one before it is refused with.
pub const MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE: &str =
    "Monitor Status cannot be same as previous status.";

/// What a status event is refused with while the monitor's status lock cannot be taken.
pub const MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE: &str =
    "Could not acquire the monitor status timeline lock for this monitor.";

/// How often a status change's follow-up is tried before it is left out
/// (`MonitorStatusChangeFollowUp.JOB_ATTEMPTS`): the first retry waits 5 seconds and the
/// next 10, as the Worker queue's jobs do.
pub const JOB_ATTEMPTS: i32 = 3;

/// How long a status change waits before it looks again whether the ones made before it
/// were followed up.
pub const LOOK_AGAIN_AFTER: Duration = Duration::from_secs(2);

/// Where the job of a status that was over as it was added says when that ended.
const ENDED_AT: &str = "endedAt";

/// The key a status change's follow-up job is queued under: one job per status change.
pub fn queue_key(status_change_id: Uuid) -> String {
    format!("{QUEUE_KEY_PREFIX}{status_change_id}")
}

/// The job that follows up status change `status_change_id` of `monitor_id`. Queue it
/// before a later status change of the monitor can be made (under its status lock), as a
/// later one waits only for those queued.
pub fn follow_up_job(project_id: Uuid, monitor_id: Uuid, status_change_id: Uuid) -> EnqueueJob {
    let mut job = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({
            "jobName": MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB,
            "isScheduledRun": false,
            "dueAt": Utc::now().to_rfc3339(),
            "data": {
                "monitorId": monitor_id.to_string(),
                "monitorStatusTimelineId": status_change_id.to_string(),
                "projectId": project_id.to_string(),
            },
        }),
    );
    job.idempotency_key = Some(queue_key(status_change_id));
    job.max_attempts = JOB_ATTEMPTS;
    job
}

/// [`follow_up_job`] of a status that was over already, at `ended_at`, as it was added to the
/// monitor's timeline. That is said as it is written: a status that ends before its job runs is
/// still a change of the monitor's status.
pub fn history_follow_up_job(
    project_id: Uuid,
    monitor_id: Uuid,
    status_change_id: Uuid,
    ended_at: DateTime<Utc>,
) -> EnqueueJob {
    let mut job = follow_up_job(project_id, monitor_id, status_change_id);
    job.payload["data"][ENDED_AT] = json!(ended_at.to_rfc3339());
    job
}

/// The job that follows up the status changes one change made, in their order: none for
/// none, and one's own job for one.
pub fn follow_up_together_job(
    project_id: Uuid,
    status_changes: &[(Uuid, Uuid)],
) -> Option<EnqueueJob> {
    let (first_monitor, first) = status_changes.first()?;
    if status_changes.len() == 1 {
        return Some(follow_up_job(project_id, *first_monitor, *first));
    }
    let ids: Vec<String> = status_changes
        .iter()
        .map(|(_, id)| id.to_string())
        .collect();
    let mut job = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({
            "jobName": MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB,
            "isScheduledRun": false,
            "dueAt": Utc::now().to_rfc3339(),
            "data": {
                "projectId": project_id.to_string(),
                "monitorStatusTimelineIds": ids,
            },
        }),
    );
    job.idempotency_key = Some(format!("{TOGETHER_KEY_PREFIX}{first}"));
    job.max_attempts = JOB_ATTEMPTS;
    Some(job)
}

/// Queues the follow-up of the status changes one change made ([`follow_up_together_job`]).
pub async fn queue_follow_up_together(
    pool: &PgPool,
    project_id: Uuid,
    status_changes: &[(Uuid, Uuid)],
) -> Result<(), JobError> {
    if let Some(job) = follow_up_together_job(project_id, status_changes) {
        PgJobQueue::new(pool.clone()).enqueue(&job).await?;
    }
    Ok(())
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
    /// When it starts: its place among the monitor's status changes.
    pub starts_at: DateTime<Utc>,
    /// When it ended, where it was over already as it was added to the monitor's timeline.
    pub was_over_at: Option<DateTime<Utc>>,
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

/// Reads status change `id` as OneUptime (`isRoot`): none when it was deleted since. Whether it was
/// over as it was added, its job says.
pub async fn read_status_change(
    pool: &PgPool,
    id: Uuid,
) -> Result<Option<StatusChange>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "monitorId", "monitorStatusId",
                  "rootCause", "createdByUserId",
                  COALESCE("startsAt", "createdAt") AS "startsAt", "createdAt"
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
        starts_at: row.try_get("startsAt")?,
        was_over_at: None,
        created_at: row.try_get("createdAt")?,
    }))
}

/// Whether a status change of the monitor made before `change` is still to be followed up,
/// or is being, by a job other than `own_key`'s: its job, or that of the ones made with it,
/// is queued (for the first time, or to be tried again) or running. Those made in the last
/// day count (`LINE_TTL_SECONDS`).
pub async fn is_behind_an_earlier_one(
    pool: &PgPool,
    change: &StatusChange,
    own_key: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
             SELECT 1
             FROM "MonitorStatusTimeline" earlier
             WHERE earlier."monitorId" = $1
               AND earlier."startsAt" <= $2
               AND earlier."startsAt" > $2 - INTERVAL '1 day'
               AND (earlier."startsAt", earlier."createdAt", earlier."_id") < ($2, $3, $4)
               AND EXISTS (
                 SELECT 1
                 FROM "ou_jobs" job
                 WHERE job."queue" = $5
                   AND job."status" IN ('queued', 'running')
                   AND job."idempotency_key" <> $8
                   AND (
                     job."idempotency_key" = $6 || earlier."_id"::text
                     OR (
                       starts_with(job."idempotency_key", $7)
                       AND job."payload"->'data'->'monitorStatusTimelineIds' ? earlier."_id"::text
                     )
                   )
               )
           )"#,
    )
    .bind(change.monitor_id)
    .bind(change.starts_at)
    .bind(change.created_at)
    .bind(change.id)
    .bind(QueueName::Worker.as_str())
    .bind(QUEUE_KEY_PREFIX)
    .bind(TOGETHER_KEY_PREFIX)
    .bind(own_key)
    .fetch_one(pool)
    .await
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

/// What a status change is said with (`MonitorStatusChangeText`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusChangeText {
    /// The monitor's name: placed as text.
    pub monitor_name: String,
    /// The monitor's page in the Dashboard.
    pub monitor_link: String,
    /// The status's name: placed as text.
    pub state_name: String,
    /// What it opens with ([`state_emoji`]).
    pub state_emoji: &'static str,
    /// The status's colour, its feed item's.
    pub color: Option<String>,
}

impl StatusChangeText {
    /// One monitor's status change: its feed item, and its message in a channel.
    pub fn of_one(&self) -> String {
        status_change_markdown(
            self.state_emoji,
            &self.monitor_name,
            &self.monitor_link,
            &self.state_name,
        )
    }

    /// A status that was over, `held` from the one moment to the other, before it was added to the
    /// monitor's history.
    fn of_history(&self, held: [DateTime<Utc>; 2]) -> String {
        let link = FeedMarkdown::link(MarkdownArg::Text(&self.monitor_name), &self.monitor_link);
        let monitor = FeedMarkdown::template(&["Monitor ", ""], &[MarkdownArg::Markdown(&link)]);
        state_added_to_history(&monitor, &self.state_name, held).into_string()
    }

    /// What is said of `change`, in the monitor's feed and in its channels.
    fn of(&self, change: &StatusChange) -> String {
        match change.was_over_at {
            Some(ended_at) => self.of_history([change.starts_at, ended_at]),
            None => self.of_one(),
        }
    }

    /// What a message about several of the monitors one change put in this status opens with
    /// (`MonitorStatusChangeMessage.ofMany`): `🔴 Changed the State of **3 Monitors** to
    /// **Offline**:`, `{count}` where it counts them. A link to each follows
    /// ([`Self::line_of_many`]).
    pub fn heading_of_many(&self) -> String {
        let opening = format!(
            "{} Changed the State of **{{count}} Monitors** to **",
            self.state_emoji
        );
        FeedMarkdown::template(&[&opening, "**:"], &[MarkdownArg::Text(&self.state_name)])
            .into_string()
    }

    /// The monitor's line in a message about several: a link to it.
    pub fn line_of_many(&self) -> String {
        FeedMarkdown::link(MarkdownArg::Text(&self.monitor_name), &self.monitor_link).into_string()
    }
}

/// What a status change is said with, read as it is now; none when its monitor was deleted
/// since.
pub async fn status_change_text(
    pool: &PgPool,
    dashboard_url: &DashboardUrl,
    change: &StatusChange,
) -> Result<Option<StatusChangeText>, sqlx::Error> {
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
    Ok(Some(StatusChangeText {
        monitor_name: monitor_name.unwrap_or_default(),
        monitor_link: dashboard_url.add_route(&format!(
            "/{}/monitors/{}",
            change.project_id, change.monitor_id
        )),
        state_name,
        state_emoji: state_emoji(is_operational, is_offline),
        color,
    }))
}

/// The status change's feed item, as `createStatusChangeFeedItem` makes it.
pub fn status_change_feed_item(change: &StatusChange, text: &StatusChangeText) -> FeedItem {
    FeedItem {
        record_id: change.monitor_id.to_string(),
        project_id: change.project_id.to_string(),
        event_type: MONITOR_STATUS_CHANGED.to_string(),
        feed_info_in_markdown: text.of(change),
        more_information_in_markdown: Some(status_change_cause_markdown(
            change.root_cause.as_deref(),
        )),
        display_color: text.color.clone(),
        user_id: change.created_by_user_id.map(|id| id.to_string()),
        posted_at: Some(
            change
                .created_at
                .to_rfc3339_opts(SecondsFormat::Millis, true),
        ),
        extra: Map::new(),
    }
}

/// A status change's message to the monitor's channels, led by whoever made it.
fn status_change_message(change: &StatusChange, text: &StatusChangeText) -> WorkspaceMessage {
    let mut message = WorkspaceMessage::new(
        WorkspaceRecord::new(
            change.project_id.to_string(),
            WorkspaceEventType::Monitor,
            change.monitor_id.to_string(),
        ),
        text.of(change),
    );
    message.author_user_id = change.created_by_user_id.map(|id| id.to_string());
    message
}

/// Follows up one status change (`followUpStatusChange`): its feed item, posted to the
/// monitor's channels led by whoever made it. A read that fails fails the caller, for its
/// job to be tried again; a status change whose monitor was deleted since has nothing to
/// follow up.
pub async fn follow_up_status_change(
    deps: &ExecutorDeps,
    change: &StatusChange,
) -> Result<StatusChangeFollowedUp, sqlx::Error> {
    let mut done = StatusChangeFollowedUp::default();
    let dashboard_url = DashboardUrl::from_env(&deps.env);
    let Some(text) = status_change_text(&deps.pool, &dashboard_url, change).await? else {
        return Ok(done);
    };
    done.found = true;
    let item = status_change_feed_item(change, &text);
    if create_feed_item(&deps.service, MONITOR_FEED, item)
        .await
        .is_none()
    {
        return Ok(done);
    }
    done.feed_item_written = true;
    let message = status_change_message(change, &text);
    done.posts = deps.workspace_messaging.post_message(&message).await.len();
    Ok(done)
}

/// Follows up the status changes one change made together (`followUpStatusChangesTogether`):
/// each files its feed item, then each channel is told once of every monitor it would have
/// heard of. Everything is read before anything is filed, so a read that fails leaves all of
/// them to the next try. How many were still there to follow up.
async fn follow_up_together(
    deps: &ExecutorDeps,
    changes: &[StatusChange],
) -> Result<u64, sqlx::Error> {
    let dashboard_url = DashboardUrl::from_env(&deps.env);
    let mut said = Vec::with_capacity(changes.len());
    for change in changes {
        if let Some(text) = status_change_text(&deps.pool, &dashboard_url, change).await? {
            said.push((change, text));
        }
    }
    let mut messages = Vec::with_capacity(said.len());
    for (change, text) in &said {
        let item = status_change_feed_item(change, text);
        // One whose feed item could not be filed has nothing to say.
        if create_feed_item(&deps.service, MONITOR_FEED, item)
            .await
            .is_some()
        {
            messages.push(WorkspaceMessageOfMany {
                message: status_change_message(change, text),
                say_together_as: change.monitor_status_id.to_string(),
                heading: text.heading_of_many(),
                line: text.line_of_many(),
            });
        }
    }
    deps.workspace_messaging
        .post_messages_together(&WorkspaceMessagesOfMany {
            messages,
            ..WorkspaceMessagesOfMany::default()
        })
        .await;
    Ok(said.len() as u64)
}

/// The job: follows up the status change it names (`monitorStatusTimelineId`), or those made
/// together it names (`monitorStatusTimelineIds`), once those made to their monitors before
/// them were. A job that names no monitor is dropped, as Node drops one; one that names no
/// status change has none waiting, as each status change is queued with a job of its own;
/// one deleted since has nothing to follow up.
pub async fn follow_up_status_changes(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let read_id = |id: &Value| id.as_str().and_then(|id| Uuid::parse_str(id).ok());
    let was_over_at = data.get(ENDED_AT).and_then(Value::as_str);
    let was_over_at = was_over_at.and_then(|at| at.parse::<DateTime<Utc>>().ok());
    let (ids, own_key, subject) = match data
        .get("monitorStatusTimelineIds")
        .and_then(Value::as_array)
    {
        Some(ids) => {
            let ids: Vec<Uuid> = ids.iter().filter_map(read_id).collect();
            let Some(first) = ids.first() else {
                return Ok(0);
            };
            let key = format!("{TOGETHER_KEY_PREFIX}{first}");
            let subject = format!("{} monitors' status changes made together", ids.len());
            (ids, key, subject)
        }
        None => {
            let Some(monitor_id) = data.get("monitorId").and_then(read_id) else {
                tracing::warn!(
                    "{MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB}: a job that does not say which monitor it is for was dropped."
                );
                return Ok(0);
            };
            let Some(id) = data.get("monitorStatusTimelineId").and_then(read_id) else {
                tracing::debug!(
                    %monitor_id,
                    "{MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB}: the job names no status change of the monitor; none is waiting."
                );
                return Ok(0);
            };
            let subject = format!("Monitor {monitor_id}: status change {id}");
            (vec![id], queue_key(id), subject)
        }
    };
    let followed_up = async {
        let mut changes = Vec::with_capacity(ids.len());
        for id in &ids {
            if let Some(change) = read_status_change(&deps.pool, *id).await? {
                let change = StatusChange {
                    was_over_at,
                    ..change
                };
                if is_behind_an_earlier_one(&deps.pool, &change, &own_key).await? {
                    return Ok(None);
                }
                changes.push(change);
            }
        }
        if let ([_], [change]) = (ids.as_slice(), changes.as_slice()) {
            let done = follow_up_status_change(deps, change).await?;
            return Ok(Some(u64::from(done.found)));
        }
        follow_up_together(deps, &changes).await.map(Some)
    }
    .await;
    match followed_up {
        Ok(Some(done)) => Ok(done),
        Ok(None) => Err(HandlerError::NotItsTurn {
            wait: LOOK_AGAIN_AFTER,
            reason: format!("{subject}: an earlier one of the monitor is followed up first"),
        }),
        Err(error) => {
            let error: sqlx::Error = error;
            if ctx.is_last_attempt() {
                tracing::error!(
                    "{subject}: left out of the feed, Slack, Microsoft Teams and Mattermost, after the follow-up failed {} times: {error}",
                    ctx.attempt
                );
            }
            Err(HandlerError::failed_because(
                format!("{subject}: could not be followed up: {error}"),
                &error,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::JobDeadline;
    use crate::test_helpers::test_deps;

    #[tokio::test]
    async fn follow_up_jobs_emojis_empty_payloads_and_last_attempt_failure_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pid = Uuid::new_v4();
        let m1 = Uuid::new_v4();
        let s1 = Uuid::new_v4();
        let m2 = Uuid::new_v4();
        let s2 = Uuid::new_v4();

        assert!(follow_up_together_job(pid, &[]).is_none());
        let one = follow_up_together_job(pid, &[(m1, s1)]).ok_or("one job")?;
        assert_eq!(one.idempotency_key.as_deref(), Some(queue_key(s1).as_str()));
        let two = follow_up_together_job(pid, &[(m1, s1), (m2, s2)]).ok_or("two jobs")?;
        assert!(two
            .idempotency_key
            .as_deref()
            .is_some_and(|k| k.starts_with(TOGETHER_KEY_PREFIX)));

        assert_eq!(state_emoji(true, false), "🟢");
        assert_eq!(state_emoji(false, true), "🔴");
        assert_eq!(state_emoji(false, false), "➡️");

        let bad_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(100))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        let deps = test_deps(bad_pool);

        // Dropped/empty payload paths return Ok(0) without touching DB!
        for payload in [
            json!({ "monitorStatusTimelineIds": [] }),
            json!({}),
            json!({ "monitorId": m1.to_string() }),
        ] {
            let ctx = WorkerJobContext::new(
                MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB,
                QueueName::Worker,
                payload,
                JobDeadline::none(),
            );
            assert_eq!(follow_up_status_changes(&deps, &ctx).await?, 0);
        }

        // Last-attempt DB error returns HandlerError::Failed and logs final drop error!
        let err_ctx = WorkerJobContext::new(
            MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB,
            QueueName::Worker,
            json!({ "monitorId": m1.to_string(), "monitorStatusTimelineId": s1.to_string() }),
            JobDeadline::none(),
        )
        .with_attempt(JOB_ATTEMPTS, JOB_ATTEMPTS);
        assert!(matches!(
            follow_up_status_changes(&deps, &err_ctx).await,
            Err(HandlerError::Failed(_) | HandlerError::Caused { .. })
        ));
        Ok(())
    }
}
