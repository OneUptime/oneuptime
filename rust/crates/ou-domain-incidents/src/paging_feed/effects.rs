//! What writing a step of an on-call run (`OnCallDutyPolicyExecutionLogTimeline`), or a
//! notification of one of its pages (`UserOnCallLogTimeline`), does beyond its own row - Node's
//! hooks of `OnCallDutyPolicyExecutionLogTimelineService` and `UserOnCallLogTimelineService`:
//!
//! - the feed of the incident, alert or episode the run is for hears of each step whose status
//!   is news - paged, acknowledged, escalated, failed, paged nobody, merged
//!   (`addToIncidentOrAlertFeed`) - once, when its status changes;
//! - and of a notification its person's rules sent later, one that was held and went out in a
//!   summary, one that could not be sent, and a call not answered, each channel once a page
//!   (`addNotificationToFeed`);
//! - the step keeps the channels its page went out by (`refreshNotificationChannels`), for the
//!   run's Execution Timeline, whoever can read the run;
//! - the run's live Slack and Microsoft Teams message is drawn again
//!   (`OnCallPolicyRunMessage.refresh`).
//!
//! A write through the records' service runs these from the tables' hooks
//! (`crate::hooks`); the paging engine's own statements ask for them here, as each writes. None
//! of them fails the write it follows: what goes wrong is logged.

use super::channels::{
    answered_channels, channels_of_columns, channels_out, channels_out_or_sending,
    is_out_or_sending, notification_news, OnCallPageChannel, OnCallPageNotification,
    OnCallPageNotificationEvent, PageAnswer, CHANNEL_COLUMNS,
};
use super::own_entry;
use super::runs::{
    news_of_status_change, recover_pending_initial_feed_entry,
    recover_started_feed_entry_for_escalation, recover_waiting_feed_entry, tell_run, RunFeedNews,
};
use super::text::{
    direct_page_step_markdown, direct_page_step_notification_markdown,
    is_level_skipped_by_escalation, is_machine_answered, is_passed_on_skip_line, read_call_outcome,
    step_markdown, step_notification_markdown, DirectPagePager, DirectPageStepFeedTextInput,
    StepFeedTextInput, ALREADY_PAGED_TIMELINE_MESSAGE, STEP_ACKNOWLEDGED, STEP_ALREADY_PAGED,
    STEP_ERROR, STEP_NOTIFICATION_SENT, STEP_PASSED_ON, STEP_SKIPPED,
};
use crate::on_their_way;
use crate::policy_runs::in_flight::StartedFeedPending;
use crate::policy_runs::run_message::{RunMessageConfig, RunMessageRefresher};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::on_call_run_feed::{OnCallRunFeedNews, OnCallRunFeedTeller};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceMessaging, WorkspaceRecord};
use ou_db_pg::PgService;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::alert_episode_feed::AlertEpisodeFeedEventType;
use ou_model_hooks::alert_feed::AlertFeedEventType;
use ou_model_hooks::feed::{user_markdown, BLUE_500, GREEN_500, RED_500, YELLOW_500};
use ou_model_hooks::incident_episode_feed::IncidentEpisodeFeedEventType;
use ou_model_hooks::incident_feed::IncidentFeedEventType;
use ou_model_hooks::record_entries::{RecordEntry, RecordFeeds};
use ou_model_hooks::DashboardUrl;
use ou_notifications::held_messages::SENT_IN_SUMMARY;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

/// The most rows Node reads of a project's list in one go (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// What the feed of a run's pages is written with: the database, the records' service the
/// feed entries are written through, where the Dashboard is for the links they hold, and what
/// draws the run's chat message again (none: it is not drawn).
#[derive(Clone, Copy)]
pub struct PagingFeedDeps<'a> {
    /// The database the steps and notifications are read from.
    pub pool: &'a PgPool,
    /// The records' service, with its hooks.
    pub service: &'a PgService,
    /// Where the Dashboard is.
    pub dashboard_url: &'a DashboardUrl,
    /// The chats the run's message is posted and edited in.
    pub workspace_messaging: Option<&'a Arc<dyn WorkspaceMessaging>>,
    /// Shared cache holding `OnCallRunStartedFeedPending` retry markers (`#13627`).
    pub cache: Option<&'a dyn CacheBackend>,
}

impl std::fmt::Debug for PagingFeedDeps<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PagingFeedDeps")
            .field("dashboard_url", self.dashboard_url)
            .field("workspace_messaging", &self.workspace_messaging.is_some())
            .finish_non_exhaustive()
    }
}

/// [`PagingFeedDeps`] a store keeps, for the statements the paging engine runs itself.
#[derive(Clone)]
pub struct PagingFeed {
    pool: PgPool,
    service: Arc<PgService>,
    dashboard_url: DashboardUrl,
    workspace_messaging: Option<Arc<dyn WorkspaceMessaging>>,
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for PagingFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PagingFeed")
            .field("dashboard_url", &self.dashboard_url)
            .field("workspace_messaging", &self.workspace_messaging.is_some())
            .finish_non_exhaustive()
    }
}

impl PagingFeed {
    /// The feed on `pool`, written through `service`, linking to `dashboard_url`; the run's
    /// chat message is not drawn again until [`PagingFeed::with_workspace_messaging`] says where.
    pub fn new(pool: PgPool, service: Arc<PgService>, dashboard_url: DashboardUrl) -> Self {
        Self {
            pool,
            service,
            dashboard_url,
            workspace_messaging: None,
            cache: None,
        }
    }

    /// The same, posting the run's message in the chats of `messaging` and editing it there.
    #[must_use]
    pub fn with_workspace_messaging(mut self, messaging: Arc<dyn WorkspaceMessaging>) -> Self {
        self.workspace_messaging = Some(messaging);
        self
    }

    /// The same, keeping failed initial feed writes in `cache` for worker retry (`#13627`).
    #[must_use]
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// What draws the chat messages of the runs it tells of.
    pub(crate) fn run_message_config(&self) -> RunMessageConfig {
        RunMessageConfig {
            messaging: self.workspace_messaging.clone(),
            dashboard_url: self.dashboard_url.clone(),
        }
    }

    /// What it is written with.
    pub fn deps(&self) -> PagingFeedDeps<'_> {
        PagingFeedDeps {
            pool: &self.pool,
            service: &self.service,
            dashboard_url: &self.dashboard_url,
            workspace_messaging: self.workspace_messaging.as_ref(),
            cache: self.cache.as_deref(),
        }
    }

    /// The step `step_id` was written: told of in its record's feed when its status is news.
    pub async fn step_created(&self, step_id: Uuid) {
        step_written(self.deps(), step_id, true).await;
    }

    /// The step `step_id` was given a status: told of when it changed from `status_before`
    /// (none: it was not read, and counts as a change).
    pub async fn step_status_written(&self, step_id: Uuid, status_before: Option<&str>) {
        let changed = match (status_before, read_step_status(&self.pool, step_id).await) {
            (Some(before), Some(now)) => before != now,
            _ => true,
        };
        step_written(self.deps(), step_id, changed).await;
    }

    /// Tells the feed of the record the run `run_id` pages about what became of it
    /// ([`super::runs`]).
    pub async fn tell_run(&self, run_id: Uuid, news: RunFeedNews) {
        tell_run(self.deps(), run_id, news).await;
    }

    /// Retries a pending initial `"started"` or `"waiting"` feed entry from
    /// `OnCallRunStartedFeedPending` (`recoverPendingInitialFeedEntry`, `#13627`).
    pub async fn recover_pending_initial_feed_entry(
        &self,
        run_id: Uuid,
        pending: &StartedFeedPending,
    ) {
        recover_pending_initial_feed_entry(self.deps(), run_id, pending).await;
    }

    /// Ensures a run handed over to its escalation has its `"started"` feed entry written before
    /// Level 1 pages (`recoverStartedFeedEntryForEscalation`, `#13627`).
    pub async fn recover_started_feed_entry_for_escalation(&self, run_id: Uuid) {
        recover_started_feed_entry_for_escalation(self.deps(), run_id).await;
    }

    /// The run `run_id` was written with status `after`, having had `before` (none: it was
    /// created): a run that waited started paging, or how a run ended, told in its record's
    /// feed ([`super::runs::news_of_status_change`]). Its chat message follows every change.
    pub async fn run_status_written(
        &self,
        run_id: Uuid,
        before: Option<&str>,
        after: Option<&str>,
    ) {
        if let Some(news) = news_of_status_change(before, after) {
            tell_run(self.deps(), run_id, news).await;
        } else if before.is_some() && before != after {
            refresh_run_message(self.deps(), Some(run_id));
        }
    }

    /// The notifications `ids` were written.
    pub async fn notifications_created(&self, ids: &[Uuid]) {
        notifications_created(self.deps(), ids).await;
    }

    /// The notification `id` was given `status`, having `status_before` (none: it was not
    /// read).
    pub async fn notification_status_written(
        &self,
        id: Uuid,
        status: &str,
        status_before: Option<&str>,
    ) {
        let before = status_before.map(|before| (id, before.to_string()));
        notifications_status_written(self.deps(), &[id], status, before.as_slice()).await;
    }

    /// The first try of the notification `id` failed, and it is tried again: told of now like one
    /// that could not be sent.
    pub(crate) async fn notification_waits(&self, id: Uuid) {
        self.tell_of(id, OnCallPageNotificationEvent::Failed).await;
    }

    /// The notification `id`, told of as one that could not be sent, went out with a later try.
    pub(crate) async fn notification_went_out_after_all(&self, id: Uuid) {
        self.tell_of(id, OnCallPageNotificationEvent::SentLater)
            .await;
    }

    /// The record `id` of `table_name` holds now when somebody was first paged about it: its
    /// measurements are worked out again, and the page does not wait for them.
    pub(crate) fn first_paged(&self, table_name: &'static str, project_id: Uuid, id: Uuid) {
        let service = Arc::clone(&self.service);
        on_their_way::after_pages(async move {
            service
                .follow_bookkeeping(table_name, project_id, &[id], &["firstPagedAt"])
                .await;
        });
    }

    async fn tell_of(&self, id: Uuid, event: OnCallPageNotificationEvent) {
        for notification in read_notifications(&self.pool, &[id]).await {
            add_notification_row_to_feed(self.deps(), &notification, event).await;
        }
    }
}

#[async_trait]
impl OnCallRunFeedTeller for PagingFeed {
    async fn tell_run(&self, run_id: Uuid, news: OnCallRunFeedNews) {
        let mapped = match news {
            OnCallRunFeedNews::Created => RunFeedNews::Created,
            OnCallRunFeedNews::StartedFromWaiting => RunFeedNews::StartedFromWaiting,
            OnCallRunFeedNews::StatusWritten => RunFeedNews::StatusWritten,
        };
        tell_run(self.deps(), run_id, mapped).await;
    }

    async fn recover_waiting_run(&self, run_id: Uuid) {
        recover_waiting_feed_entry(self.deps(), run_id).await;
    }

    fn draw_run(&self, run_id: Uuid) {
        refresh_run_message(self.deps(), Some(run_id));
    }
}

/// The status the step `step_id` has now.
async fn read_step_status(pool: &PgPool, step_id: Uuid) -> Option<String> {
    sqlx::query_scalar(
        r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLogTimeline"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(step_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

/// Draws the chat message of the run `run_id` again (`OnCallPolicyRunMessage.refresh`).
pub(crate) fn refresh_run_message(deps: PagingFeedDeps<'_>, run_id: Option<Uuid>) {
    let Some(run_id) = run_id else {
        return;
    };
    if let Some(messaging) = deps.workspace_messaging {
        let config = RunMessageConfig {
            messaging: Some(Arc::clone(messaging)),
            dashboard_url: deps.dashboard_url.clone(),
        };
        RunMessageRefresher::new(deps.pool.clone(), config).refresh(run_id);
    }
}

/// A step was written, or given a status (`OnCallDutyPolicyExecutionLogTimelineService`'s
/// `onCreateSuccess` and `onUpdateSuccess`): its record's feed hears of it when its status
/// `changed`, and the run's chat message names it now.
pub async fn step_written(deps: PagingFeedDeps<'_>, step_id: Uuid, changed: bool) {
    if changed {
        add_step_to_feed(deps, step_id).await;
    }
    let run_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "onCallDutyPolicyExecutionLogId" FROM "OnCallDutyPolicyExecutionLogTimeline"
           WHERE "_id" = $1"#,
    )
    .bind(step_id)
    .fetch_optional(deps.pool)
    .await
    .ok()
    .flatten();
    refresh_run_message(deps, run_id);
}

/// One notification of a page, read with what its effects need.
#[derive(Debug, Clone)]
struct NotificationRow {
    id: Uuid,
    status: Option<String>,
    run_id: Option<Uuid>,
    step_id: Option<Uuid>,
    channels: Vec<OnCallPageChannel>,
}

/// The select list of a notification's method columns, each read as whether it is set.
fn channel_columns_select() -> String {
    CHANNEL_COLUMNS
        .iter()
        .map(|column| format!(r#"("{column}" IS NOT NULL) AS "{column}""#))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The channels the method columns of `row` name.
fn channels_of_row(row: &PgRow) -> Vec<OnCallPageChannel> {
    channels_of_columns(|column| row.try_get::<bool, _>(column).unwrap_or(false))
}

/// The notifications `ids`, as Node reads them by id as OneUptime.
async fn read_notifications(pool: &PgPool, ids: &[Uuid]) -> Vec<NotificationRow> {
    let sql = format!(
        r#"SELECT "_id", "status", "onCallDutyPolicyExecutionLogId",
               "onCallDutyPolicyExecutionLogTimelineId", {}
           FROM "UserOnCallLogTimeline"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL
           LIMIT {LIMIT_PER_PROJECT}"#,
        channel_columns_select()
    );
    match sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(ids)
        .fetch_all(pool)
        .await
    {
        Ok(rows) => rows
            .iter()
            .filter_map(|row| {
                Some(NotificationRow {
                    id: row.try_get("_id").ok()?,
                    status: row.try_get("status").ok().flatten(),
                    run_id: row.try_get("onCallDutyPolicyExecutionLogId").ok().flatten(),
                    step_id: row
                        .try_get("onCallDutyPolicyExecutionLogTimelineId")
                        .ok()
                        .flatten(),
                    channels: channels_of_row(row),
                })
            })
            .collect(),
        Err(err) => {
            tracing::error!("Could not read on-call notifications to tell of them: {err}");
            Vec::new()
        }
    }
}

/// The steps the channel lists of `notifications` are kept on: each once, of the ones that
/// name a step and a channel (`refreshStepNotificationChannels`).
async fn refresh_steps_of(pool: &PgPool, notifications: &[NotificationRow]) {
    let steps: BTreeSet<Uuid> = notifications
        .iter()
        .filter(|notification| !notification.channels.is_empty())
        .filter_map(|notification| notification.step_id)
        .collect();
    for step_id in steps {
        refresh_step_channels(pool, step_id).await;
    }
}

/// Notifications were written (`UserOnCallLogTimelineService.onCreateSuccess`): the run's chat
/// message names them, their steps keep their channels, and one that could not be sent, or one
/// on its way after the page's own entry, is told of in the record's feed.
pub async fn notifications_created(deps: PagingFeedDeps<'_>, ids: &[Uuid]) {
    if ids.is_empty() {
        return;
    }
    let notifications = read_notifications(deps.pool, ids).await;
    for notification in &notifications {
        refresh_run_message(deps, notification.run_id);
    }
    refresh_steps_of(deps.pool, &notifications).await;
    for notification in &notifications {
        let status = notification.status.as_deref();
        let event = if status == Some("Error") {
            OnCallPageNotificationEvent::Failed
        } else if is_out_or_sending(status) {
            OnCallPageNotificationEvent::SentLater
        } else {
            continue;
        };
        add_notification_row_to_feed(deps, notification, event).await;
    }
}

/// What the record's feed is told of a notification an update gives `status`: one that could
/// not be sent, a call not answered, or one that was held and goes out now, in a summary; none
/// for any other status (`getFeedEventOfStatus`).
pub fn feed_event_of_status(status: &str) -> Option<OnCallPageNotificationEvent> {
    match status {
        "Error" => Some(OnCallPageNotificationEvent::Failed),
        "Not Answered" => Some(OnCallPageNotificationEvent::NotAnswered),
        SENT_IN_SUMMARY => Some(OnCallPageNotificationEvent::SentLater),
        _ => None,
    }
}

/// Notifications were given `status` (`UserOnCallLogTimelineService.onUpdateSuccess`): the
/// run's chat message is drawn again, their steps' channel lists worked out again, and one
/// that could not be sent, or a call not answered, told of in the record's feed - once: a
/// notification `statuses_before` says had `status` already is no news.
pub async fn notifications_status_written(
    deps: PagingFeedDeps<'_>,
    ids: &[Uuid],
    status: &str,
    statuses_before: &[(Uuid, String)],
) {
    if ids.is_empty() || status.is_empty() {
        return;
    }
    let notifications = read_notifications(deps.pool, ids).await;
    for notification in &notifications {
        refresh_run_message(deps, notification.run_id);
    }
    refresh_steps_of(deps.pool, &notifications).await;
    let Some(event) = feed_event_of_status(status) else {
        return;
    };
    for notification in &notifications {
        let was_so_before = statuses_before
            .iter()
            .any(|(id, before)| *id == notification.id && before == status);
        if notification.status.as_deref() == Some(status) && !was_so_before {
            add_notification_row_to_feed(deps, notification, event).await;
        }
    }
}

/// Tells the record's feed of one notification of a page, after the page's own entry: only one
/// that belongs to a page and names the channel it went out by
/// (`UserOnCallLogTimelineService.addNotificationToFeed`).
async fn add_notification_row_to_feed(
    deps: PagingFeedDeps<'_>,
    notification: &NotificationRow,
    event: OnCallPageNotificationEvent,
) {
    let Some(step_id) = notification.step_id else {
        return;
    };
    if notification.channels.is_empty() {
        return;
    }
    own_entry::written().await;
    add_notification_to_feed(deps, step_id, notification.id, event).await;
}

/// A step, read with all its feed entries say of it (`findStepForFeed`).
#[derive(Debug, Clone, Default)]
struct StepForFeed {
    id: Uuid,
    project_id: Uuid,
    run_id: Option<Uuid>,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    alert_episode_id: Option<Uuid>,
    incident_episode_id: Option<Uuid>,
    status: Option<String>,
    status_message: Option<String>,
    alert_sent_to_user_id: Option<Uuid>,
    /// The policy, while it is there: its id and name.
    policy: Option<(Uuid, String)>,
    /// Whether the step names a policy at all: a direct page's names none.
    names_policy: bool,
    rule_name: Option<String>,
    rule_order: Option<i64>,
    schedule_name: Option<String>,
    is_next_in_rotation: bool,
    team_name: Option<String>,
    overrided_by_user_id: Option<Uuid>,
    workflow_name: Option<String>,
    triggered_by_user_id: Option<Uuid>,
    is_observer_page: bool,
}

impl StepForFeed {
    /// A direct page's step names no policy (`isOnCallDirectPage`).
    fn is_direct_page(&self) -> bool {
        !self.names_policy && self.policy.is_none()
    }
}

/// The step `step_id`, read with all its feed entries say of it - or none when the feed tells
/// nothing of it: it is of no record, it is a direct page's second line for somebody it paged
/// already, it is a line for somebody who escalated the page, passed over later, or its policy
/// is gone (`findStepForFeed`).
async fn find_step_for_feed(pool: &PgPool, step_id: Uuid) -> Option<StepForFeed> {
    let row = sqlx::query(
        r#"SELECT t."_id", t."projectId", t."onCallDutyPolicyExecutionLogId",
               t."triggeredByIncidentId", t."triggeredByAlertId",
               t."triggeredByAlertEpisodeId", t."triggeredByIncidentEpisodeId",
               t."status", t."statusMessage", t."alertSentToUserId",
               (t."onCallDutyPolicyId" IS NOT NULL) AS "namesPolicy",
               p."_id" AS "policyId", p."name" AS "policyName",
               r."name" AS "ruleName", r."order" AS "ruleOrder",
               s."name" AS "scheduleName", COALESCE(t."isNextInRotation", false) AS "isNextInRotation",
               tm."name" AS "teamName", u."_id" AS "overridedByUserId",
               e."triggeredByWorkflowName", e."triggeredByUserId",
               COALESCE(e."isObserverPage", false) AS "isObserverPage"
           FROM "OnCallDutyPolicyExecutionLogTimeline" t
           LEFT JOIN "OnCallDutyPolicy" p
               ON p."_id" = t."onCallDutyPolicyId" AND p."deletedAt" IS NULL
           LEFT JOIN "OnCallDutyPolicyEscalationRule" r
               ON r."_id" = t."onCallDutyPolicyEscalationRuleId" AND r."deletedAt" IS NULL
           LEFT JOIN "OnCallDutyPolicySchedule" s
               ON s."_id" = t."onCallDutyScheduleId" AND s."deletedAt" IS NULL
           LEFT JOIN "Team" tm ON tm."_id" = t."userBelongsToTeamId" AND tm."deletedAt" IS NULL
           LEFT JOIN "User" u ON u."_id" = t."overridedByUserId" AND u."deletedAt" IS NULL
           LEFT JOIN "OnCallDutyPolicyExecutionLog" e
               ON e."_id" = t."onCallDutyPolicyExecutionLogId" AND e."deletedAt" IS NULL
           WHERE t."_id" = $1 AND t."deletedAt" IS NULL"#,
    )
    .bind(step_id)
    .fetch_optional(pool)
    .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return None,
        Err(err) => {
            tracing::error!("Could not read on-call step {step_id} to tell its feed: {err}");
            return None;
        }
    };
    let uuid = |column: &str| row.try_get::<Option<Uuid>, _>(column).ok().flatten();
    let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
    let step = StepForFeed {
        id: uuid("_id")?,
        project_id: uuid("projectId")?,
        run_id: uuid("onCallDutyPolicyExecutionLogId"),
        incident_id: uuid("triggeredByIncidentId"),
        alert_id: uuid("triggeredByAlertId"),
        alert_episode_id: uuid("triggeredByAlertEpisodeId"),
        incident_episode_id: uuid("triggeredByIncidentEpisodeId"),
        status: text("status"),
        status_message: text("statusMessage"),
        alert_sent_to_user_id: uuid("alertSentToUserId"),
        policy: uuid("policyId").map(|id| (id, text("policyName").unwrap_or_default())),
        names_policy: row.try_get("namesPolicy").unwrap_or(false),
        rule_name: text("ruleName"),
        rule_order: row
            .try_get::<Option<i32>, _>("ruleOrder")
            .ok()
            .flatten()
            .map(i64::from),
        schedule_name: text("scheduleName"),
        is_next_in_rotation: row.try_get("isNextInRotation").unwrap_or(false),
        team_name: text("teamName"),
        overrided_by_user_id: uuid("overridedByUserId"),
        workflow_name: text("triggeredByWorkflowName"),
        triggered_by_user_id: uuid("triggeredByUserId"),
        is_observer_page: row.try_get("isObserverPage").unwrap_or(false),
    };
    if step.incident_id.is_none()
        && step.alert_id.is_none()
        && step.alert_episode_id.is_none()
        && step.incident_episode_id.is_none()
    {
        return None;
    }
    let is_direct_page = step.is_direct_page();
    if is_direct_page && step.status_message.as_deref() == Some(ALREADY_PAGED_TIMELINE_MESSAGE) {
        return None;
    }
    if is_passed_on_skip_line(step.status_message.as_deref()) {
        return None;
    }
    if !is_direct_page && step.policy.is_none() {
        return None;
    }
    Some(step)
}

/// The notifications of a step's page, oldest first (`findStepNotifications`): none for a step
/// that paged nobody, and none when they cannot be read - an entry written without them still
/// says who was paged.
async fn find_step_notifications(pool: &PgPool, step: &StepForFeed) -> Vec<OnCallPageNotification> {
    if step.alert_sent_to_user_id.is_none() {
        return Vec::new();
    }
    let sql = format!(
        r#"SELECT "_id", "status", "statusMessage", COALESCE("isAcknowledged", false) AS "isAcknowledged",
               "acknowledgedAt", "createdAt", {}
           FROM "UserOnCallLogTimeline"
           WHERE "projectId" = $1 AND "onCallDutyPolicyExecutionLogTimelineId" = $2
             AND ($3::uuid IS NULL OR "onCallDutyPolicyExecutionLogId" = $3)
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT {LIMIT_PER_PROJECT}"#,
        channel_columns_select()
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(step.project_id)
        .bind(step.id)
        .bind(step.run_id)
        .fetch_all(pool)
        .await;
    match rows {
        Ok(rows) => rows
            .iter()
            .map(|row| OnCallPageNotification {
                id: row
                    .try_get::<Uuid, _>("_id")
                    .map(|id| id.to_string())
                    .unwrap_or_default(),
                status: row.try_get("status").ok().flatten(),
                status_message: row.try_get("statusMessage").ok().flatten(),
                is_acknowledged: row.try_get("isAcknowledged").unwrap_or(false),
                acknowledged_at: row
                    .try_get::<Option<DateTime<Utc>>, _>("acknowledgedAt")
                    .ok()
                    .flatten(),
                created_at: row
                    .try_get::<Option<DateTime<Utc>>, _>("createdAt")
                    .ok()
                    .flatten(),
                channels: channels_of_row(row),
            })
            .collect(),
        Err(err) => {
            tracing::debug!(
                "Could not read the notifications of on-call step {}: {err}",
                step.id
            );
            Vec::new()
        }
    }
}

/// How many levels a policy has, for "Level 2 of 3" - none when they cannot be counted
/// (`countPolicyLevels`).
async fn count_policy_levels(pool: &PgPool, policy_id: Uuid) -> Option<i64> {
    let count: Option<i64> = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRule"
           WHERE "onCallDutyPolicyId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(policy_id)
    .fetch_one(pool)
    .await
    .ok();
    count.filter(|count| *count > 0)
}

/// A person, as a feed entry names them (`UserService.getUserMarkdownString`); none when they
/// cannot be read.
pub(super) async fn person(
    deps: PagingFeedDeps<'_>,
    user_id: Uuid,
    project_id: Uuid,
) -> Option<MarkdownText> {
    let project = project_id.to_string();
    match user_markdown(
        deps.service,
        deps.dashboard_url,
        &user_id.to_string(),
        Some(&project),
    )
    .await
    {
        Ok(markdown) => Some(markdown).filter(|markdown| !markdown.is_empty()),
        Err(err) => {
            tracing::debug!("Could not name user {user_id} in an on-call feed entry: {err}");
            None
        }
    }
}

/// What a step's entries are written from (`getStepFeedTextInput`): a policy's page, or a
/// direct page's.
enum StepText {
    Policy(StepFeedTextInput),
    Direct(DirectPageStepFeedTextInput),
}

/// `getStepFeedTextInput`.
async fn step_text(
    deps: PagingFeedDeps<'_>,
    step: &StepForFeed,
    channels: Vec<OnCallPageChannel>,
) -> StepText {
    let status = step.status.clone().unwrap_or_default();
    let recipient = match step.alert_sent_to_user_id {
        Some(user_id) => person(deps, user_id, step.project_id).await,
        None => None,
    };
    let overridden_user = match (&recipient, step.overrided_by_user_id) {
        (Some(_), Some(user_id)) => person(deps, user_id, step.project_id).await,
        _ => None,
    };
    if let Some((policy_id, policy_name)) = step.policy.as_ref().filter(|_| !step.is_direct_page())
    {
        let link = deps.dashboard_url.add_route(&format!(
            "/{}/on-call-duty/policies/{policy_id}",
            step.project_id
        ));
        let rule_order = step.rule_order.filter(|order| *order != 0);
        let rule_count = match rule_order {
            Some(_) => count_policy_levels(deps.pool, *policy_id).await,
            None => None,
        };
        return StepText::Policy(StepFeedTextInput {
            status,
            policy_link: FeedMarkdown::link(MarkdownArg::Text(policy_name), &link),
            rule_name: step.rule_name.clone(),
            rule_order,
            rule_count,
            schedule_name: step.schedule_name.clone(),
            is_next_in_rotation: step.is_next_in_rotation,
            team_name: step.team_name.clone(),
            recipient,
            overridden_user,
            status_message: step.status_message.clone(),
            is_observer_page: step.is_observer_page,
            channels,
        });
    }
    let workflow_name = step
        .workflow_name
        .clone()
        .filter(|name| !ou_model_hooks::js::trim(name).is_empty());
    let started_by_user = match (&workflow_name, step.triggered_by_user_id) {
        (None, Some(user_id)) => person(deps, user_id, step.project_id).await,
        _ => None,
    };
    StepText::Direct(DirectPageStepFeedTextInput {
        status,
        pager: DirectPagePager {
            workflow_name,
            started_by_user,
        },
        schedule_name: step.schedule_name.clone(),
        team_name: step.team_name.clone(),
        recipient,
        overridden_user,
        status_message: step.status_message.clone(),
        is_observer_page: step.is_observer_page,
        channels,
    })
}

/// How an entry of a step of `status` is drawn (`getColorBasedOnStatus`).
fn color_of_status(status: &str) -> &'static str {
    match status {
        "Executing" | STEP_PASSED_ON => YELLOW_500,
        STEP_ERROR | STEP_SKIPPED => RED_500,
        STEP_NOTIFICATION_SENT | STEP_ACKNOWLEDGED | STEP_ALREADY_PAGED => GREEN_500,
        _ => BLUE_500,
    }
}

/// How an entry of one notification is drawn (`getNotificationColor`): a failure red, a call
/// not answered as a warning, one sent later as a page sent is.
fn color_of_event(event: OnCallPageNotificationEvent) -> &'static str {
    match event {
        OnCallPageNotificationEvent::Failed => color_of_status(STEP_ERROR),
        OnCallPageNotificationEvent::NotAnswered => YELLOW_500,
        OnCallPageNotificationEvent::SentLater => color_of_status(STEP_NOTIFICATION_SENT),
    }
}

/// One entry, in the feed of each record the step's page is about (`writeToRecordFeeds`). The
/// record's feed only: Slack and Microsoft Teams hear of the step through the run's one
/// message (`OnCallPolicyRunMessage.refresh`, refreshed via [`refresh_run_message`]).
async fn write_to_record_feeds(
    deps: PagingFeedDeps<'_>,
    step: &StepForFeed,
    color: &str,
    markdown: &str,
) {
    let feeds = RecordFeeds::default();
    let project = step.project_id.to_string();
    for (record_id, event_type, feed_event) in [
        (
            step.incident_id,
            WorkspaceEventType::Incident,
            IncidentFeedEventType::ON_CALL_POLICY.as_str(),
        ),
        (
            step.alert_id,
            WorkspaceEventType::Alert,
            AlertFeedEventType::ON_CALL_POLICY.as_str(),
        ),
        (
            step.alert_episode_id,
            WorkspaceEventType::AlertEpisode,
            AlertEpisodeFeedEventType::ON_CALL_NOTIFICATION.as_str(),
        ),
        (
            step.incident_episode_id,
            WorkspaceEventType::IncidentEpisode,
            IncidentEpisodeFeedEventType::ON_CALL_NOTIFICATION.as_str(),
        ),
    ] {
        if let Some(record_id) = record_id {
            let record = WorkspaceRecord::new(project.clone(), event_type, record_id.to_string());
            let entry = RecordEntry::new(feed_event, markdown).color(color);
            let _ = feeds.write(deps.service, &record, entry).await;
        }
    }
}

/// The step's statuses the record's feed hears of
/// (`addToIncidentOrAlertFeed`): what became of a page, never one under way.
fn is_feed_status(status: &str) -> bool {
    matches!(
        status,
        STEP_SKIPPED
            | STEP_ERROR
            | STEP_ACKNOWLEDGED
            | STEP_PASSED_ON
            | STEP_NOTIFICATION_SENT
            | STEP_ALREADY_PAGED
    )
}

/// One entry for a step, in the feed of each record its page is about
/// (`OnCallDutyPolicyExecutionLogTimelineService.addToIncidentOrAlertFeed`): a page sent,
/// acknowledged, escalated, failed, merged, or a level that paged nobody.
pub async fn add_step_to_feed(deps: PagingFeedDeps<'_>, step_id: Uuid) {
    let Some(step) = find_step_for_feed(deps.pool, step_id).await else {
        return;
    };
    let status = step.status.clone().unwrap_or_default();
    if !is_feed_status(&status) {
        return;
    }
    let color = if is_level_skipped_by_escalation(step.status_message.as_deref()) {
        color_of_status(STEP_PASSED_ON)
    } else {
        color_of_status(&status)
    };
    let channels = match status.as_str() {
        STEP_NOTIFICATION_SENT => {
            channels_out_or_sending(&find_step_notifications(deps.pool, &step).await)
        }
        STEP_ACKNOWLEDGED => answered_channels(
            &find_step_notifications(deps.pool, &step).await,
            PageAnswer::Acknowledged,
        ),
        STEP_PASSED_ON => answered_channels(
            &find_step_notifications(deps.pool, &step).await,
            PageAnswer::Escalated,
        ),
        _ => Vec::new(),
    };
    let markdown = match step_text(deps, &step, channels).await {
        StepText::Policy(input) => step_markdown(&input),
        StepText::Direct(input) => direct_page_step_markdown(&input),
    };
    write_to_record_feeds(deps, &step, color, &markdown).await;
}

/// One notification of a person's page, told of after the page's own entry: one their rules
/// sent later, one that could not be sent, or a call they did not pick up - each channel once a
/// page (`OnCallDutyPolicyExecutionLogTimelineService.addNotificationToFeed`).
pub async fn add_notification_to_feed(
    deps: PagingFeedDeps<'_>,
    step_id: Uuid,
    notification_id: Uuid,
    event: OnCallPageNotificationEvent,
) {
    let Some(step) = find_step_for_feed(deps.pool, step_id).await else {
        return;
    };
    let Some(status) = step
        .status
        .clone()
        .filter(|_| step.alert_sent_to_user_id.is_some())
    else {
        return;
    };
    // Sent later: once the page's own entry is written. Once the person has answered, their
    // notifications stop.
    if event == OnCallPageNotificationEvent::SentLater && status != STEP_NOTIFICATION_SENT {
        return;
    }
    // Could not be sent, or a call not answered: not once the person has answered.
    if matches!(
        event,
        OnCallPageNotificationEvent::Failed | OnCallPageNotificationEvent::NotAnswered
    ) && matches!(
        status.as_str(),
        STEP_ACKNOWLEDGED | STEP_PASSED_ON | STEP_SKIPPED
    ) {
        return;
    }
    let notifications = find_step_notifications(deps.pool, &step).await;
    let id = notification_id.to_string();
    let Some(notification) = notifications.iter().find(|item| item.id == id) else {
        return;
    };
    let Some(mut news) = notification_news(event, notification, &notifications) else {
        return;
    };
    if event == OnCallPageNotificationEvent::NotAnswered {
        let outcome = read_call_outcome(notification.status_message.as_deref());
        if is_machine_answered(outcome) {
            news.call_outcome = outcome;
        }
    }
    let markdown = match step_text(deps, &step, Vec::new()).await {
        StepText::Policy(input) => step_notification_markdown(&input, &news),
        StepText::Direct(input) => direct_page_step_notification_markdown(&input, &news),
    };
    if markdown.is_empty() {
        return;
    }
    write_to_record_feeds(deps, &step, color_of_event(event), &markdown).await;
}

/// The channels a step's page went out by, kept on the step (`notificationChannels`) for the
/// run's Execution Timeline, worked out again from all of the step's notifications
/// (`refreshNotificationChannels`). The step's row is held while the list is worked out and
/// written, so notifications that change at once take turns. Never fails: what goes wrong is
/// logged.
pub async fn refresh_step_channels(pool: &PgPool, step_id: Uuid) {
    if let Err(err) = try_refresh_step_channels(pool, step_id).await {
        tracing::error!("Could not keep the channels of on-call step {step_id}: {err}");
    }
}

async fn try_refresh_step_channels(pool: &PgPool, step_id: Uuid) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let kept: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "notificationChannels" FROM "OnCallDutyPolicyExecutionLogTimeline"
           WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE"#,
    )
    .bind(step_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(kept) = kept else {
        return tx.commit().await;
    };
    let sql = format!(
        r#"SELECT "status", {} FROM "UserOnCallLogTimeline"
           WHERE "onCallDutyPolicyExecutionLogTimelineId" = $1 AND "deletedAt" IS NULL"#,
        channel_columns_select()
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(step_id)
        .fetch_all(&mut *tx)
        .await?;
    let notifications: Vec<OnCallPageNotification> = rows
        .iter()
        .map(|row| OnCallPageNotification {
            status: row.try_get("status").ok().flatten(),
            channels: channels_of_row(row),
            ..OnCallPageNotification::default()
        })
        .collect();
    let channels = Value::Array(
        channels_out(&notifications)
            .into_iter()
            .map(|channel| Value::String(channel.as_str().to_string()))
            .collect(),
    );
    if kept.as_ref() == Some(&channels) {
        return tx.commit().await;
    }
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLogTimeline" SET "notificationChannels" = $1::jsonb
           WHERE "_id" = $2"#,
    )
    .bind(&channels)
    .bind(step_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_a_call_not_answered_and_a_summary_are_news_of_an_update() {
        assert_eq!(
            feed_event_of_status("Error"),
            Some(OnCallPageNotificationEvent::Failed)
        );
        assert_eq!(
            feed_event_of_status("Not Answered"),
            Some(OnCallPageNotificationEvent::NotAnswered)
        );
        // The feed said nothing of it while it was held.
        assert_eq!(
            feed_event_of_status("Sent in Summary"),
            Some(OnCallPageNotificationEvent::SentLater)
        );
        for status in [
            "Sent",
            "Sending",
            "Held",
            "Acknowledged",
            "Passed On",
            "Skipped",
        ] {
            assert_eq!(feed_event_of_status(status), None);
        }
    }

    #[test]
    fn entries_are_drawn_in_the_colours_of_their_status() {
        assert_eq!(color_of_status(STEP_NOTIFICATION_SENT), GREEN_500);
        assert_eq!(color_of_status(STEP_SKIPPED), RED_500);
        assert_eq!(color_of_status(STEP_PASSED_ON), YELLOW_500);
        assert_eq!(color_of_status("Started"), BLUE_500);
        assert_eq!(color_of_event(OnCallPageNotificationEvent::Failed), RED_500);
        assert_eq!(
            color_of_event(OnCallPageNotificationEvent::NotAnswered),
            YELLOW_500
        );
        assert_eq!(
            color_of_event(OnCallPageNotificationEvent::SentLater),
            GREEN_500
        );
        assert!(!is_feed_status("Executing"));
        assert!(is_feed_status(STEP_ALREADY_PAGED));
    }
}
