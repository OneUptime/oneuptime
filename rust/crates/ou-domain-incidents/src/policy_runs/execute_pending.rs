//! `OnCallDutyPolicyExecutionLog:ExecutePendingExecutions` (`#14051`, Node's
//! `Workers/Jobs/OnCallDutyPolicyExecutionLog/ExecutePendingExecutions.ts`).
//!
//! Scans due policy execution logs across all projects (in keyset pages of 100, honoring
//! `has_passed` job deadlines):
//! - Ends runs whose policy was archived or whose underlying record was deleted, resolved, or
//!   (for normal responder runs) already acknowledged;
//! - Wakes `Waiting` runs once `pagingStartsAt <= now` (off-hours / AI holds);
//! - Advances `Executing` runs whose escalation timer elapsed via [`EscalationEngine`] over
//!   PostgreSQL (`PgOnCallStore`) — resolving users, teams, schedules (with DST, restrictions,
//!   holidays, overrides), next-in-rotation schedules, empty-level skips, active-page merges,
//!   policy repeats, and dispatching person pages via [`NotificationDispatcher`];
//! - Ends a direct page nobody answered once its pages are over and it has waited for an answer
//!   (`endDirectPageIfItsPagesAreOver`);
//! - Coordinates active level execution with Node's Valkey `OnCallLevelsInFlight` claims;
//! - Has each updated run's live Slack / Microsoft Teams message drawn again
//!   ([`refresh_in_background`]).
//!
//! Several runs are worked on at the same time, and no provider is waited for: the pages go out
//! behind the job.

use crate::escalation::direct_page::{
    has_direct_page_waited_for_acknowledgement, DIRECT_PAGE_STATUSES_STILL_OUT,
};
use crate::escalation::{
    EscalationEngine, LevelWait, OnCallDutyPolicyStatus, RunPlace, TriggeredRecordKind,
    PAGING_LEVEL_MESSAGE_START, RUN_WENT_THROUGH_EVERY_RULE_MESSAGE, TEST_PAGE_ANSWER_MINUTES,
    TEST_PAGE_ENDED_UNANSWERED_MESSAGE,
};
use crate::hooks::ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE;
use crate::paging_feed::run_text::{
    run_ended_while_waiting_message, run_record_handled_message, run_record_resolved_message,
    PAGE_NAMES_NO_RECORD_MESSAGE, RUN_COMPLETED_NO_ONE_NOTIFIED,
};
use crate::paging_feed::RunFeedNews;
use crate::pg::{pg_err, STORE_UNAVAILABLE_MESSAGE};
use crate::policy_runs::ai_holds::{classify_ended_ai_hold, AI_HOLD_HOLDING, AI_HOLD_TIME_RAN_OUT};
use crate::policy_runs::in_flight::{
    forget_level_in_flight, forget_move_on_in_flight, forget_started_feed, keep_level_in_flight,
    level_in_flight, move_on_in_flight, read_started_feeds_pending, LevelInFlight, MoveOnInFlight,
    PageStart, ScheduledSend, StartedFeedPending,
};
use crate::policy_runs::page_endings::{
    ends_only_by_answer, record_deleted_message, RunOrigin, PAGE_POLICY_DELETED_MESSAGE,
};
use crate::policy_runs::retries::{FailedTries, DATABASE_FAILED};
use crate::policy_runs::rounds::{work_on, Round};
use crate::policy_runs::run_message::{refresh_in_background, RunMessageConfig};
use crate::policy_runs::undelivered_level::undelivered_level_of;
use crate::state::{DomainClock, DomainError, NotificationDispatcher, OnCallStore, RunningClock};
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use ou_cache::CacheBackend;
use ou_db_pg::announce_update;
use ou_db_pg::on_call_run_feed::ON_CALL_RUN_EXECUTION_STARTED_MESSAGE;
use ou_delivery_ledger::timing::{self, PageStartMoment, ScheduledSendMoment};
use ou_runtime::app_metrics::notification::{PageStartKind, SendSchedule};
use ou_runtime::job_failures::one_failed;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// Catalog job name (`OnCallDutyPolicyExecutionLog:ExecutePendingExecutions`).
pub const EXECUTE_PENDING_EXECUTIONS: &str =
    "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions";

/// Page size for keyset pagination across `OnCallDutyPolicyExecutionLog` (`POLICY_RUN_PAGE_SIZE`).
const PAGE_SIZE: usize = 100;

/// How long the failed tries of a run's step are kept.
const FAILED_TRIES_KEPT_FOR: StdDuration = StdDuration::from_secs(24 * 60 * 60);

fn run_failure_key(run_id: Uuid) -> String {
    format!("OnCallPolicyRunStepFailure:{run_id}")
}

/// Status message when a run stops because its policy was deleted.
pub const POLICY_DELETED_STOPPED_MESSAGE: &str =
    "Execution stopped because the on-call duty policy was deleted.";

/// Status message when a waiting run never started because its policy was deleted.
pub const POLICY_DELETED_NOT_STARTED_MESSAGE: &str =
    "On-call policy was deleted. Execution did not start.";

/// Status message when a run stops because its policy was archived.
pub const POLICY_ARCHIVED_STOPPED_MESSAGE: &str = "Execution stopped because the on-call policy was archived. The remaining escalation rules were not run.";

/// Dependencies for [`execute_pending_runs`].
#[derive(Clone)]
pub struct ExecutePendingDeps<'a> {
    /// Primary PostgreSQL pool.
    pub pool: &'a PgPool,
    /// Shared cache (Valkey) holding `OnCallLevelsInFlight` & `OnCallRunStartedFeedPending`.
    pub cache: &'a dyn CacheBackend,
    /// On-call store backed by PostgreSQL (or a test store).
    pub oncall_store: Arc<dyn OnCallStore>,
    /// Notification dispatcher for person paging.
    pub dispatcher: Arc<dyn NotificationDispatcher>,
    /// Configuration for refreshing kept Slack / Teams live run messages.
    pub run_message_config: &'a RunMessageConfig,
}

impl std::fmt::Debug for ExecutePendingDeps<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecutePendingDeps")
            .field("run_message_config", self.run_message_config)
            .finish_non_exhaustive()
    }
}

/// Summary of one tick of `ExecutePendingExecutions`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PendingRunsExecuted {
    /// Runs that woke from `Waiting` or advanced to a new escalation level / repeat pass.
    pub advanced: u64,
    /// Runs that reached a terminal state (record handled/resolved/deleted, archived policy,
    /// finished all levels, or a direct page whose pages are over).
    pub ended: u64,
    /// Runs not due yet, held in flight by another worker, or whose CAS claim was won elsewhere.
    pub skipped: u64,
    /// Runs whose step failed with an error (marked stopped in Valkey for retry on next tick).
    pub failed: u64,
}

impl PendingRunsExecuted {
    fn add(&mut self, other: Self) {
        self.advanced += other.advanced;
        self.ended += other.ended;
        self.skipped += other.skipped;
        self.failed += other.failed;
    }

    /// Total runs processed (advanced + ended).
    pub fn processed(&self) -> u64 {
        self.advanced + self.ended
    }
}

/// An on-call policy run, as the jobs that move it on read it.
#[derive(Debug)]
pub(crate) struct PendingRunRow {
    pub(crate) id: Uuid,
    pub(crate) project_id: Uuid,
    pub(crate) status: String,
    pub(crate) status_message: String,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) paging_starts_at: Option<DateTime<Utc>>,
    pub(crate) paging_started_early_reason: Option<String>,
    pub(crate) on_call_duty_policy_id: Option<Uuid>,
    pub(crate) policy_is_archived: bool,
    pub(crate) policy_is_deleted: bool,
    pub(crate) last_executed_rule_id: Option<Uuid>,
    pub(crate) last_rule_executed_at: Option<DateTime<Utc>>,
    pub(crate) execute_next_in_minutes: i64,
    /// Whether somebody on its level has escalated their page.
    pub(crate) has_escalated_page: bool,
    /// Whether a message of its level failed, or is not out yet, or held.
    pub(crate) has_unsent_page: bool,
    pub(crate) page_again_number: i32,
    pub(crate) is_observer_page: bool,
    pub(crate) triggered_by_user_id: Option<Uuid>,
    pub(crate) triggered_by_workflow_id: Option<Uuid>,
    pub(crate) is_test_page: bool,
    pub(crate) is_acknowledged: bool,
    pub(crate) ai_hold_outcome: Option<String>,
    pub(crate) record: Option<(PendingRecordKind, Uuid)>,
}

impl PendingRunRow {
    /// The run, and what the record it pages about is called.
    fn named(&self) -> (Uuid, Option<&'static str>) {
        (self.id, self.record.map(|(kind, _)| kind.noun()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingRecordKind {
    Incident,
    Alert,
    IncidentEpisode,
    AlertEpisode,
}

impl PendingRecordKind {
    pub(crate) const ALL: [Self; 4] = [
        Self::Incident,
        Self::Alert,
        Self::IncidentEpisode,
        Self::AlertEpisode,
    ];

    /// The kind of record that a run is about. None for a test page, which is about no record.
    pub(crate) const fn of(kind: TriggeredRecordKind) -> Option<Self> {
        Some(match kind {
            TriggeredRecordKind::Incident => Self::Incident,
            TriggeredRecordKind::Alert => Self::Alert,
            TriggeredRecordKind::IncidentEpisode => Self::IncidentEpisode,
            TriggeredRecordKind::AlertEpisode => Self::AlertEpisode,
            TriggeredRecordKind::TestPage => return None,
        })
    }

    pub(crate) const fn noun(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
            Self::IncidentEpisode => "incident episode",
            Self::AlertEpisode => "alert episode",
        }
    }

    /// Whether it is an incident, or a group of them, rather than alerts.
    pub(crate) const fn is_about_incidents(self) -> bool {
        matches!(self, Self::Incident | Self::IncidentEpisode)
    }

    /// The column of a run that names the record it pages about.
    pub(crate) const fn run_column(self) -> &'static str {
        match self {
            Self::Incident => "triggeredByIncidentId",
            Self::Alert => "triggeredByAlertId",
            Self::IncidentEpisode => "triggeredByIncidentEpisodeId",
            Self::AlertEpisode => "triggeredByAlertEpisodeId",
        }
    }

    /// The table of its records.
    pub(crate) const fn table(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::IncidentEpisode => "IncidentEpisode",
            Self::AlertEpisode => "AlertEpisode",
        }
    }

    /// When a `record` of its kind began, in SQL. Whoever declares an incident may say that it
    /// happened earlier.
    pub(crate) const fn began_at_sql(self) -> &'static str {
        match self {
            Self::Incident | Self::IncidentEpisode => {
                r#"COALESCE(record."declaredAt", record."createdAt")"#
            }
            Self::Alert | Self::AlertEpisode => r#"record."createdAt""#,
        }
    }

    /// The table of the states it goes through.
    pub(crate) const fn state_table(self) -> &'static str {
        match self {
            Self::Incident | Self::IncidentEpisode => "IncidentState",
            Self::Alert | Self::AlertEpisode => "AlertState",
        }
    }
}

/// Resolved / acknowledged status of a triggered record read from PostgreSQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordLifecycleState {
    /// The record was soft-deleted or does not exist.
    Deleted,
    /// The record is in a resolved state.
    Resolved,
    /// The record is acknowledged (or past acknowledged) and not resolved.
    Acknowledged,
    /// The record is still open / unacknowledged.
    Open,
}

/// [`record_lifecycle_state`], for whoever answers a request or runs a policy.
pub(crate) async fn read_record_lifecycle_state(
    pool: &PgPool,
    project_id: Uuid,
    kind: PendingRecordKind,
    record_id: Uuid,
) -> Result<RecordLifecycleState, DomainError> {
    record_lifecycle_state(pool, project_id, kind, record_id)
        .await
        .map_err(pg_err("execute_pending_runs"))
}

/// Reads the current lifecycle state of a record directly from PostgreSQL.
pub(crate) async fn record_lifecycle_state(
    pool: &PgPool,
    project_id: Uuid,
    kind: PendingRecordKind,
    record_id: Uuid,
) -> Result<RecordLifecycleState, sqlx::Error> {
    let (record_sql, state_table) = match kind {
        PendingRecordKind::Incident => (
            r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            "IncidentState",
        ),
        PendingRecordKind::Alert => (
            r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            "AlertState",
        ),
        PendingRecordKind::IncidentEpisode => (
            r#"SELECT "currentIncidentStateId" FROM "IncidentEpisode" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            "IncidentState",
        ),
        PendingRecordKind::AlertEpisode => (
            r#"SELECT "currentAlertStateId" FROM "AlertEpisode" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            "AlertState",
        ),
    };

    let current_state_opt: Option<Option<Uuid>> =
        sqlx::query_scalar(sqlx::AssertSqlSafe(record_sql))
            .bind(record_id)
            .fetch_optional(pool)
            .await?;

    let Some(state_id_opt) = current_state_opt else {
        return Ok(RecordLifecycleState::Deleted);
    };
    let Some(current_state_id) = state_id_opt else {
        return Ok(RecordLifecycleState::Open);
    };

    let state_sql = format!(
        r#"SELECT "_id", COALESCE("order", 0) AS ord,
                  COALESCE("isAcknowledgedState", false) AS is_ack,
                  COALESCE("isResolvedState", false) AS is_res
           FROM "{state_table}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(state_sql.as_str()))
        .bind(project_id)
        .fetch_all(pool)
        .await?;

    let mut current_order: Option<i32> = None;
    let mut current_is_ack = false;
    let mut current_is_res = false;
    let mut ack_order: Option<i32> = None;
    let mut res_order: Option<i32> = None;

    for row in rows {
        let sid: Uuid = row.try_get("_id")?;
        let ord: i32 = row.try_get("ord")?;
        let is_ack: bool = row.try_get("is_ack")?;
        let is_res: bool = row.try_get("is_res")?;
        if is_ack {
            ack_order = Some(ack_order.map_or(ord, |prev| prev.min(ord)));
        }
        if is_res {
            res_order = Some(res_order.map_or(ord, |prev| prev.min(ord)));
        }
        if sid == current_state_id {
            current_order = Some(ord);
            current_is_ack = is_ack;
            current_is_res = is_res;
        }
    }

    if current_is_res || matches!((current_order, res_order), (Some(cur), Some(res)) if cur >= res)
    {
        return Ok(RecordLifecycleState::Resolved);
    }
    if current_is_ack || matches!((current_order, ack_order), (Some(cur), Some(ack)) if cur >= ack)
    {
        return Ok(RecordLifecycleState::Acknowledged);
    }
    Ok(RecordLifecycleState::Open)
}

/// Runs one tick of `OnCallDutyPolicyExecutionLog:ExecutePendingExecutions` at `now`.
pub async fn execute_pending_runs(
    deps: ExecutePendingDeps<'_>,
    now: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Send + Sync),
) -> Result<PendingRunsExecuted, DomainError> {
    let mut summary = PendingRunsExecuted::default();
    let clock = RunningClock::set_to(now);
    let mut round = Round::begin(deps.cache, EXECUTE_PENDING_EXECUTIONS).await;

    loop {
        let page = fetch_pending_page(deps.pool, now, round.next()).await?;
        let run_ids: Vec<Uuid> = page.iter().map(|r| r.id).collect();
        let pending_started_feeds = read_started_feeds_pending(deps.cache, &run_ids).await;

        let mut runs: Vec<BoxFuture<'_, PendingRunsExecuted>> = Vec::with_capacity(page.len());
        for run in &page {
            let (deps, clock) = (&deps, &clock);
            let feed = pending_started_feeds.get(&run.id);
            runs.push(Box::pin(async move {
                let mut of_run = PendingRunsExecuted::default();
                // Boxed again, so that a run that is not begun yet takes little room.
                Box::pin(process_pending_run(
                    deps,
                    run,
                    feed,
                    clock.now(),
                    &mut of_run,
                ))
                .await;
                of_run
            }));
        }
        let done = work_on(runs, has_passed).await;
        for of_run in &done {
            summary.add(*of_run);
        }
        if !round.goes_on(&run_ids, done.len(), PAGE_SIZE).await {
            break;
        }
    }

    Ok(summary)
}

/// The columns of a [`PendingRunRow`], of the run `e` and its policy `p`.
const RUN_COLUMNS: &str = r#"SELECT e."_id", e."projectId", e."status", e."statusMessage", e."createdAt",
       e."pagingStartsAt", e."pagingStartedEarlyReason", e."onCallDutyPolicyId",
       COALESCE(p."isArchived", false) AS policy_is_archived,
       (e."onCallDutyPolicyId" IS NOT NULL AND p."_id" IS NULL) AS policy_is_deleted,
       e."lastExecutedEscalationRuleId",
       e."lastEscalationRuleExecutedAt",
       COALESCE(e."executeNextEscalationRuleInMinutes", 0) AS execute_next_mins,
       EXISTS (SELECT 1 FROM "OnCallDutyPolicyExecutionLogTimeline" line
               WHERE line."onCallDutyPolicyExecutionLogId" = e."_id"
                 AND line."onCallDutyPolicyEscalationRuleId" = e."lastExecutedEscalationRuleId"
                 AND line."status" = 'Passed On'
                 AND line."deletedAt" IS NULL) AS has_escalated_page,
       EXISTS (SELECT 1 FROM "UserOnCallLogTimeline" sent
               WHERE sent."onCallDutyPolicyExecutionLogId" = e."_id"
                 AND sent."onCallDutyPolicyEscalationRuleId" = e."lastExecutedEscalationRuleId"
                 AND sent."status" IN ('Error', 'Sending', 'Held')
                 AND sent."deletedAt" IS NULL) AS has_unsent_page,
       COALESCE(e."pageAgainNumber", 0) AS page_again_num,
       COALESCE(e."isObserverPage", false) AS is_observer_page,
       e."triggeredByUserId",
       e."triggeredByWorkflowId",
       (e."testPageRecordKind" IS NOT NULL OR e."userNotificationEventType" = 'Test Page') AS is_test_page,
       e."acknowledgedAt" IS NOT NULL AS is_acknowledged,
       e."aiHoldOutcome",
       e."triggeredByIncidentId",
       e."triggeredByAlertId",
       e."triggeredByIncidentEpisodeId",
       e."triggeredByAlertEpisodeId"
FROM "OnCallDutyPolicyExecutionLog" e
LEFT JOIN "OnCallDutyPolicy" p ON p."_id" = e."onCallDutyPolicyId" AND p."deletedAt" IS NULL"#;

async fn fetch_pending_page(
    pool: &PgPool,
    now: DateTime<Utc>,
    (after, up_to): (Option<Uuid>, Option<Uuid>),
) -> Result<Vec<PendingRunRow>, DomainError> {
    let sql = format!(
        r#"{RUN_COLUMNS}
           WHERE e."deletedAt" IS NULL
             AND (
               e."status" IN ('Executing', 'Waiting')
               OR (e."status" = 'Scheduled' AND (e."pagingStartsAt" IS NULL OR e."pagingStartsAt" <= $1))
             )
             AND ($2::uuid IS NULL OR e."_id" > $2)
             AND ($3::uuid IS NULL OR e."_id" <= $3)
           ORDER BY e."_id" ASC
           LIMIT $4"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(now)
        .bind(after)
        .bind(up_to)
        .bind(PAGE_SIZE as i64)
        .fetch_all(pool)
        .await
        .map_err(pg_err("execute_pending_runs"))?;
    rows.iter()
        .map(|row| run_of(row).map_err(pg_err("execute_pending_runs")))
        .collect()
}

/// The run `id`, or `None` when there is none.
pub(crate) async fn read_run(
    pool: &PgPool,
    id: Uuid,
) -> Result<Option<PendingRunRow>, DomainError> {
    let sql = format!(r#"{RUN_COLUMNS} WHERE e."_id" = $1 AND e."deletedAt" IS NULL"#);
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(pool)
        .await
        .and_then(|row| row.as_ref().map(run_of).transpose())
        .map_err(pg_err("execute_pending_runs"))
}

/// A row of [`RUN_COLUMNS`].
fn run_of(row: &PgRow) -> Result<PendingRunRow, sqlx::Error> {
    let mut record = None;
    for (column, kind) in [
        ("triggeredByIncidentId", PendingRecordKind::Incident),
        ("triggeredByAlertId", PendingRecordKind::Alert),
        (
            "triggeredByIncidentEpisodeId",
            PendingRecordKind::IncidentEpisode,
        ),
        ("triggeredByAlertEpisodeId", PendingRecordKind::AlertEpisode),
    ] {
        if let Some(id) = row.try_get::<Option<Uuid>, _>(column)? {
            record = Some((kind, id));
            break;
        }
    }
    Ok(PendingRunRow {
        id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        status: row.try_get("status")?,
        status_message: row
            .try_get::<Option<String>, _>("statusMessage")?
            .unwrap_or_default(),
        created_at: row.try_get("createdAt")?,
        paging_starts_at: row.try_get("pagingStartsAt")?,
        paging_started_early_reason: row.try_get("pagingStartedEarlyReason")?,
        on_call_duty_policy_id: row.try_get("onCallDutyPolicyId")?,
        policy_is_archived: row.try_get("policy_is_archived")?,
        policy_is_deleted: row.try_get("policy_is_deleted")?,
        last_executed_rule_id: row.try_get("lastExecutedEscalationRuleId")?,
        last_rule_executed_at: row.try_get("lastEscalationRuleExecutedAt")?,
        execute_next_in_minutes: i64::from(row.try_get::<i32, _>("execute_next_mins")?),
        has_escalated_page: row.try_get("has_escalated_page")?,
        has_unsent_page: row.try_get("has_unsent_page")?,
        page_again_number: row.try_get("page_again_num")?,
        is_observer_page: row.try_get("is_observer_page")?,
        triggered_by_user_id: row.try_get("triggeredByUserId")?,
        triggered_by_workflow_id: row.try_get("triggeredByWorkflowId")?,
        is_test_page: row.try_get("is_test_page")?,
        is_acknowledged: row.try_get("is_acknowledged")?,
        ai_hold_outcome: row.try_get("aiHoldOutcome")?,
        record,
    })
}

async fn stop_deleted_or_archived_policy_run(
    deps: &ExecutePendingDeps<'_>,
    run: &PendingRunRow,
    run_id_str: &str,
    is_ai_held: bool,
    summary: &mut PendingRunsExecuted,
) {
    let (target_status, msg, ai_hold_update) = if run.status != "Executing" {
        (
            "Error",
            if run.policy_is_deleted {
                POLICY_DELETED_NOT_STARTED_MESSAGE
            } else {
                ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE
            },
            if is_ai_held {
                AiHoldOutcomeUpdate::Clear
            } else {
                AiHoldOutcomeUpdate::Keep
            },
        )
    } else {
        (
            "Execution Completed",
            if run.policy_is_deleted {
                POLICY_DELETED_STOPPED_MESSAGE
            } else {
                POLICY_ARCHIVED_STOPPED_MESSAGE
            },
            AiHoldOutcomeUpdate::Keep,
        )
    };
    match settle_run_in_pg(
        deps.pool,
        run.id,
        &run.status,
        target_status,
        msg,
        ai_hold_update,
    )
    .await
    {
        Ok(true) => {
            if run.policy_is_deleted {
                if let Err(err) = sqlx::query(
                    r#"UPDATE "UserOnCallLog"
                       SET "status" = 'Completed',
                           "statusMessage" = $2,
                           "updatedAt" = NOW()
                       WHERE "onCallDutyPolicyExecutionLogId" = $1
                         AND "status" IN ('Scheduled', 'Started', 'Executing', 'Already Paged')
                         AND "deletedAt" IS NULL"#,
                )
                .bind(run.id)
                .bind(PAGE_POLICY_DELETED_MESSAGE)
                .execute(deps.pool)
                .await
                {
                    tracing::error!(
                        run_id = %run.id,
                        error = %err,
                        "Failed to cancel UserOnCallLog rows for deleted-policy run"
                    );
                    one_failed("on-call runs", &err);
                }
            }
            tokio::join!(
                forget_level_in_flight(deps.cache, run_id_str),
                forget_move_on_in_flight(deps.cache, run_id_str),
            );
            deps.oncall_store
                .tell_run_feed(run_id_str, RunFeedNews::StatusWritten)
                .await;
            refresh_in_background(deps.pool, deps.run_message_config, run.id);
            summary.ended += 1;
        }
        Ok(false) => summary.skipped += 1,
        Err(err) => {
            tracing::error!(run_id = %run.id, error = %err, "Failed to stop archived/deleted policy run");
            one_failed("on-call runs", &err);
            summary.failed += 1;
        }
    }
}

async fn check_pending_run_record_state(
    deps: &ExecutePendingDeps<'_>,
    run: &PendingRunRow,
    is_ai_held: bool,
    summary: &mut PendingRunsExecuted,
) -> bool {
    if run.is_test_page {
        return false;
    }
    let Some((kind, record_id)) = run.record else {
        // The API takes such a run. It is no test page, which has nothing to page about either.
        return end_run(
            deps,
            run,
            (RUN_COMPLETED_NO_ONE_NOTIFIED, PAGE_NAMES_NO_RECORD_MESSAGE),
            AiHoldOutcomeUpdate::Clear,
            summary,
        )
        .await;
    };
    let ended_only_by_answer = ends_only_by_answer(RunOrigin {
        page_again_number: run.page_again_number,
        is_observer_page: run.is_observer_page,
        is_started_by_person: run.triggered_by_user_id.is_some(),
        is_started_by_workflow: run.triggered_by_workflow_id.is_some(),
    });
    match read_record_lifecycle_state(deps.pool, run.project_id, kind, record_id).await {
        Ok(RecordLifecycleState::Deleted) => {
            let msg = record_deleted_message(kind.noun());
            let ai_update = if run.status == "Waiting" && is_ai_held {
                AiHoldOutcomeUpdate::Set(
                    classify_ended_ai_hold(deps.pool, run.project_id, kind, record_id).await,
                )
            } else {
                AiHoldOutcomeUpdate::Keep
            };
            finish_handled_run(deps, run, &msg, ai_update, summary).await
        }
        Ok(RecordLifecycleState::Resolved) => {
            // Canonical `OnCallPolicyRunLine` sentences (`#14414` Finding 4j); a run
            // that waited never paged (`getOnCallPolicyRunEndedWhileWaitingMessage`).
            let msg = if run.status == "Waiting" {
                run_ended_while_waiting_message(kind.noun())
            } else if ended_only_by_answer {
                run_record_resolved_message(kind.noun())
            } else {
                run_record_handled_message(kind.noun())
            };
            let ai_update = if run.status == "Waiting" && is_ai_held {
                AiHoldOutcomeUpdate::Set(
                    classify_ended_ai_hold(deps.pool, run.project_id, kind, record_id).await,
                )
            } else {
                AiHoldOutcomeUpdate::Keep
            };
            finish_handled_run(deps, run, &msg, ai_update, summary).await
        }
        Ok(RecordLifecycleState::Acknowledged) if !ended_only_by_answer => {
            let msg = if run.status == "Waiting" {
                run_ended_while_waiting_message(kind.noun())
            } else {
                run_record_handled_message(kind.noun())
            };
            let ai_update = if run.status == "Waiting" && is_ai_held {
                AiHoldOutcomeUpdate::Set(
                    classify_ended_ai_hold(deps.pool, run.project_id, kind, record_id).await,
                )
            } else {
                AiHoldOutcomeUpdate::Keep
            };
            finish_handled_run(deps, run, &msg, ai_update, summary).await
        }
        Ok(_) => false,
        Err(err) => {
            tracing::error!(
                run_id = %run.id,
                error = %err,
                "Failed to read record state for pending on-call execution"
            );
            one_failed("on-call runs", &err);
            summary.failed += 1;
            true
        }
    }
}

async fn advance_waiting_or_scheduled_run(
    deps: &ExecutePendingDeps<'_>,
    run: &PendingRunRow,
    existing_in_flight: Option<LevelInFlight>,
    is_ai_held: bool,
    now: DateTime<Utc>,
    summary: &mut PendingRunsExecuted,
) {
    let run_id_str = run.id.to_string();
    let run_id_str = run_id_str.as_str();
    let existing_page_start = existing_in_flight
        .as_ref()
        .and_then(|level| level.page_start.as_ref())
        .and_then(|start| {
            Some(PageStartMoment {
                started_at: start.started_at,
                start: PageStartKind::parse(&start.start)?,
            })
        });
    let page_start = if let Some(ps) = existing_page_start {
        ps
    } else if run.status == "Waiting" {
        PageStartMoment {
            started_at: timing::get_due_moment(run.paging_starts_at, now),
            start: PageStartKind::PageStarted,
        }
    } else if let Some(kept) = timing::take_run_page_start(deps.cache, run_id_str).await {
        kept
    } else if run.paging_started_early_reason.is_none()
        && run.page_again_number <= 0
        && run.triggered_by_user_id.is_none()
        && !run.is_test_page
        && run.record.is_some()
    {
        PageStartMoment {
            started_at: timing::get_due_moment(Some(run.created_at), now),
            start: PageStartKind::RecordCreated,
        }
    } else {
        PageStartMoment {
            started_at: timing::get_due_moment(run.paging_starts_at, now),
            start: PageStartKind::PageStarted,
        }
    };
    let clock = Arc::new(RunningClock::set_to(now));
    let engine = EscalationEngine::new(
        Arc::clone(&deps.oncall_store),
        Arc::clone(&deps.dispatcher),
        clock,
    );
    // What is resumed when the start fails before its first level is recorded: a page again's
    // own start, which says where it starts and whom it pages first. The level itself is kept
    // by whoever wins the run, once it pages it.
    let in_flight = LevelInFlight {
        rule_id: run
            .last_executed_rule_id
            .map(|u| u.to_string())
            .unwrap_or_default(),
        started_at: now,
        heartbeat_at: now,
        stopped: false,
        first_user_ids: existing_in_flight
            .as_ref()
            .map(|l| l.first_user_ids.clone())
            .unwrap_or_default(),
        scheduled_send: None,
        page_start: Some(PageStart {
            started_at: page_start.started_at,
            start: page_start.start.as_str().to_string(),
        }),
        page_again: existing_in_flight.and_then(|l| l.page_again),
    };

    let outcome_res = if run.status == "Waiting" {
        let res = timing::run_in_page_start(
            page_start,
            engine.wake_waiting_execution_with_cache(run_id_str, Some(deps.cache)),
        )
        .await;
        if is_ai_held && matches!(&res, Ok(outcome) if outcome.claimed) {
            if let Err(err) = sqlx::query(
                r#"UPDATE "OnCallDutyPolicyExecutionLog"
                   SET "aiHoldOutcome" = $2,
                       "updatedAt" = now()
                   WHERE "_id" = $1
                     AND "aiHoldOutcome" = $3
                     AND "deletedAt" IS NULL"#,
            )
            .bind(run.id)
            .bind(AI_HOLD_TIME_RAN_OUT)
            .bind(AI_HOLD_HOLDING)
            .execute(deps.pool)
            .await
            {
                tracing::error!(
                    run_id = %run.id,
                    error = %err,
                    "Failed marking aiHoldOutcome='TimeRanOut' when waking held execution"
                );
            }
        }
        res
    } else {
        // Atomically claim Scheduled -> Executing, then advance first level immediately.
        match promote_scheduled_to_executing(deps.pool, run.id).await {
            Ok(Some(taken_at)) => {
                deps.oncall_store
                    .tell_run_feed(run_id_str, RunFeedNews::ScheduledRunStarted)
                    .await;
                if run.last_executed_rule_id.is_none()
                    && run.page_again_number <= 0
                    && !run.is_test_page
                    && run.on_call_duty_policy_id.is_some()
                {
                    deps.oncall_store
                        .recover_started_feed_entry_for_escalation(run_id_str)
                        .await;
                }
                timing::run_in_page_start(page_start, async {
                    if let Some(page_again) = &in_flight.page_again {
                        engine
                            .start_page_again(run_id_str, page_again, Some(deps.cache))
                            .await
                    } else {
                        engine
                            .start_first_level(run_id_str, &taken_at, Some(deps.cache))
                            .await
                    }
                })
                .await
            }
            // Somebody else pages it, and keeps its markers.
            Ok(None) => {
                summary.skipped += 1;
                return;
            }
            Err(err) => Err(err),
        }
    };

    record_advance_outcome(deps, run.named(), &in_flight, now, outcome_res, summary).await;
}

async fn advance_executing_run(
    deps: &ExecutePendingDeps<'_>,
    run: &PendingRunRow,
    move_on: Option<MoveOnInFlight>,
    level: Option<LevelInFlight>,
    now: DateTime<Utc>,
    summary: &mut PendingRunsExecuted,
) {
    let run_id_str = run.id.to_string();
    let run_id_str = run_id_str.as_str();
    let mut last_rule_executed_at = run.last_rule_executed_at;
    let mut execute_next_in_minutes = run.execute_next_in_minutes;

    // 1. Settle any move-on in flight whose worker died after claiming (issue #8410).
    if let Some(move_on) = move_on {
        if !settle_move_on_in_flight(
            deps,
            run,
            run_id_str,
            &move_on,
            now,
            MoveOnSettlementState {
                last_rule_executed_at: &mut last_rule_executed_at,
                execute_next_in_minutes: &mut execute_next_in_minutes,
                summary,
            },
        )
        .await
        {
            return;
        }
    }

    // 2. Resume any escalation level in flight whose paging stopped part way (issues #8406 / #8514)
    //    BEFORE checking the level's wait window so unpaged responders are paged immediately.
    if let Some(level) = &level.or_else(|| level_still_paging(run)) {
        if handle_level_in_flight(deps, run, run_id_str, level, now, summary).await {
            return;
        }
    }

    // 3. Wait check: skip early if the current level's escalation window has not expired yet.
    //    Nobody is waited for on a level that everybody has escalated, or none of whose pages
    //    was delivered.
    let wait_from = |started_at| LevelWait::new(started_at, execute_next_in_minutes);
    let is_waiting =
        last_rule_executed_at.is_some_and(|started_at| !wait_from(started_at).is_over_at(now));
    let not_delivered = if is_waiting && run.has_unsent_page {
        undelivered_level_of(deps.pool, deps.cache, run, now).await
    } else {
        None
    };
    if is_waiting && !run.has_escalated_page && not_delivered.is_none() {
        summary.skipped += 1;
        return;
    }
    let wait = wait_from(last_rule_executed_at.unwrap_or(run.created_at));
    let due_at = if is_waiting {
        now
    } else {
        timing::get_due_moment(Some(wait.ends_at()), now)
    };
    let scheduled_send = ScheduledSendMoment {
        due_at,
        schedule: SendSchedule::Escalation,
    };

    // A run handed over to its escalation before Level 1 ever started (e.g. after a server stop
    // or a start failure) ensures its "started" feed entry exists before Level 1 pages
    // (`OnCallEscalationAdvance` -> `recoverStartedFeedEntryForEscalation`, `#13627`).
    if run.last_executed_rule_id.is_none()
        && run.page_again_number <= 0
        && !run.is_test_page
        && run.on_call_duty_policy_id.is_some()
    {
        deps.oncall_store
            .recover_started_feed_entry_for_escalation(run_id_str)
            .await;
    }

    let clock = Arc::new(RunningClock::set_to(now));
    let engine = EscalationEngine::new(
        Arc::clone(&deps.oncall_store),
        Arc::clone(&deps.dispatcher),
        clock,
    );
    let in_flight = LevelInFlight {
        rule_id: run
            .last_executed_rule_id
            .map(|u| u.to_string())
            .unwrap_or_default(),
        started_at: now,
        heartbeat_at: now,
        stopped: false,
        first_user_ids: Vec::new(),
        scheduled_send: Some(ScheduledSend {
            due_at: scheduled_send.due_at,
            schedule: scheduled_send.schedule.as_str().to_string(),
        }),
        page_start: None,
        page_again: None,
    };
    let cache = Some(deps.cache);
    let moving_on = async {
        if let Some(level) = &not_delivered {
            engine
                .advance_from_undelivered(run_id_str, level, cache)
                .await
        } else if is_waiting {
            engine.leave_escalated_level(run_id_str, cache).await
        } else {
            engine
                .advance_execution_with_cache(run_id_str, None, false, cache)
                .await
        }
    };
    let outcome_res = timing::run_as_scheduled_send(scheduled_send, moving_on).await;
    record_advance_outcome(deps, run.named(), &in_flight, now, outcome_res, summary).await;
}

struct MoveOnSettlementState<'a> {
    last_rule_executed_at: &'a mut Option<DateTime<Utc>>,
    execute_next_in_minutes: &'a mut i64,
    summary: &'a mut PendingRunsExecuted,
}

/// Settles a `MoveOnInFlight` claim (`ExecutePendingExecutions.settleMoveOnInFlight`, issue #8410).
/// Returns `true` to continue evaluating the run on this tick, or `false` to stop early.
async fn settle_move_on_in_flight(
    deps: &ExecutePendingDeps<'_>,
    run: &PendingRunRow,
    run_id_str: &str,
    move_on: &MoveOnInFlight,
    now: DateTime<Utc>,
    state: MoveOnSettlementState<'_>,
) -> bool {
    let MoveOnSettlementState {
        last_rule_executed_at,
        execute_next_in_minutes,
        summary,
    } = state;
    if !move_on.is_to_give_back(now) {
        let same_rule = run
            .last_executed_rule_id
            .map(|id| id.to_string())
            .as_deref()
            .zip(move_on.last_executed_escalation_rule_id.as_deref())
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
            || (run.last_executed_rule_id.is_none()
                && move_on.last_executed_escalation_rule_id.is_none());
        if last_rule_executed_at.map(|dt| dt.timestamp_millis())
            == Some(move_on.claimed_at.timestamp_millis())
            && same_rule
        {
            summary.skipped += 1;
            return false;
        }
        return true;
    }

    let expected_rule_uuid = move_on
        .last_executed_escalation_rule_id
        .as_deref()
        .and_then(|raw| Uuid::parse_str(raw).ok());
    let expected_repeat = move_on
        .on_call_policy_execution_repeat_count
        .and_then(|n| i32::try_from(n).ok());

    let res = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "lastEscalationRuleExecutedAt" = $3,
               "executeNextEscalationRuleInMinutes" = CASE
                   WHEN $6 THEN 0
                   ELSE "executeNextEscalationRuleInMinutes"
               END,
               "updatedAt" = now(),
               "version" = "version" + 1
           WHERE "_id" = $1
             AND "status" = 'Executing'
             AND date_trunc('milliseconds', "lastEscalationRuleExecutedAt") = date_trunc('milliseconds', $2::timestamptz)
             AND "lastExecutedEscalationRuleId" IS NOT DISTINCT FROM $4
             AND ($5::int4 IS NULL OR "onCallPolicyExecutionRepeatCount" = $5)
             AND "deletedAt" IS NULL"#,
    )
    .bind(run.id)
    .bind(move_on.claimed_at)
    .bind(move_on.previous_last_escalation_rule_executed_at)
    .bind(expected_rule_uuid)
    .bind(expected_repeat)
    .bind(move_on.passes_empty_level)
    .execute(deps.pool)
    .await;

    let given_back = match res {
        Ok(done) => done.rows_affected() > 0,
        Err(err) => {
            tracing::error!(
                run_id = %run.id,
                error = %err,
                "Failed giving back stale on-call move-on claim; leaving in flight for retry"
            );
            one_failed("on-call runs", &err);
            summary.failed += 1;
            return false;
        }
    };

    forget_move_on_in_flight(deps.cache, run_id_str).await;
    if given_back {
        tracing::warn!(
            run_id = %run.id,
            claimed_at = %move_on.claimed_at.to_rfc3339(),
            "On-call execution log move-on never finished; claim given back and moving on now"
        );
        *last_rule_executed_at = move_on.previous_last_escalation_rule_executed_at;
        if move_on.passes_empty_level {
            *execute_next_in_minutes = 0;
        }
    }
    true
}

/// The level a run says it is paging, when no marker of it is kept: a server without Valkey keeps
/// its markers itself, and loses them as it stops. Its last sign of life is its start.
fn level_still_paging(run: &PendingRunRow) -> Option<LevelInFlight> {
    if !run.status_message.starts_with(PAGING_LEVEL_MESSAGE_START) {
        return None;
    }
    let started_at = run.last_rule_executed_at?;
    Some(LevelInFlight {
        rule_id: run.last_executed_rule_id?.to_string(),
        started_at,
        heartbeat_at: started_at,
        stopped: false,
        first_user_ids: Vec::new(),
        scheduled_send: None,
        page_start: None,
        page_again: None,
    })
}

/// Inspects an existing `LevelInFlight` marker (`ExecutePendingExecutions.resumeLevelInFlight`).
/// Returns `true` when the level was handled (either actively in progress -> skipped, or resumed
/// on this tick), or `false` when the marker was stale and forgotten so normal escalation proceeds.
async fn handle_level_in_flight(
    deps: &ExecutePendingDeps<'_>,
    run: &PendingRunRow,
    run_id_str: &str,
    level: &LevelInFlight,
    now: DateTime<Utc>,
    summary: &mut PendingRunsExecuted,
) -> bool {
    let preserved_page_start = level.page_start.as_ref().and_then(|start| {
        Some(PageStartMoment {
            started_at: start.started_at,
            start: PageStartKind::parse(&start.start)?,
        })
    });
    let preserved_send = if preserved_page_start.is_some() {
        None
    } else {
        level.scheduled_send.as_ref().and_then(|send| {
            Some(ScheduledSendMoment {
                due_at: send.due_at,
                schedule: SendSchedule::parse(&send.schedule)?,
            })
        })
    };

    // Case 1: Page-again start that failed/stopped before its first rule was recorded (#8514).
    if let Some(page_again) = level
        .page_again
        .as_ref()
        .filter(|_| run.last_executed_rule_id.is_none())
    {
        if !level.is_to_resume(now) {
            summary.skipped += 1;
            return true;
        }
        let clock = Arc::new(RunningClock::set_to(now));
        let engine = EscalationEngine::new(
            Arc::clone(&deps.oncall_store),
            Arc::clone(&deps.dispatcher),
            clock,
        );
        let start = engine.start_page_again(run_id_str, page_again, Some(deps.cache));
        let outcome_res = if let Some(ps) = preserved_page_start {
            timing::run_in_page_start(ps, start).await
        } else if let Some(ss) = preserved_send {
            timing::run_as_scheduled_send(ss, start).await
        } else {
            start.await
        };
        record_advance_outcome(deps, run.named(), level, now, outcome_res, summary).await;
        return true;
    }

    // Case 2: Marker belongs to a rule the run is no longer on -> forget stale marker.
    let matches_current_rule = run
        .last_executed_rule_id
        .is_some_and(|cur| cur.to_string().eq_ignore_ascii_case(&level.rule_id));
    if !matches_current_rule {
        forget_level_in_flight(deps.cache, run_id_str).await;
        return false;
    }

    // Case 3: Current level is still actively paging (not stopped and heartbeat fresh) -> wait.
    if !level.is_to_resume(now) {
        summary.skipped += 1;
        return true;
    }

    // Case 4: Current level stopped or heartbeat went stale -> resume paging remaining responders.
    tracing::warn!(
        run_id = %run.id,
        rule_id = %level.rule_id,
        started_at = %level.started_at.to_rfc3339(),
        "On-call escalation level stopped part way; resuming unpaged responders"
    );
    let clock = Arc::new(RunningClock::set_to(now));
    let engine = EscalationEngine::new(
        Arc::clone(&deps.oncall_store),
        Arc::clone(&deps.dispatcher),
        clock,
    );
    let outcome_res = if let Some(ps) = preserved_page_start {
        timing::run_in_page_start(ps, engine.resume_level(run_id_str, level, Some(deps.cache)))
            .await
    } else if let Some(ss) = preserved_send {
        timing::run_as_scheduled_send(ss, engine.resume_level(run_id_str, level, Some(deps.cache)))
            .await
    } else {
        engine
            .resume_level(run_id_str, level, Some(deps.cache))
            .await
    };
    record_advance_outcome(deps, run.named(), level, now, outcome_res, summary).await;
    true
}

/// Moves one run on as far as it can go now: it ends, starts its first level, goes on to its
/// next, or is left as it is.
pub(crate) async fn process_pending_run(
    deps: &ExecutePendingDeps<'_>,
    run: &PendingRunRow,
    pending_started_feed: Option<&StartedFeedPending>,
    now: DateTime<Utc>,
    summary: &mut PendingRunsExecuted,
) {
    let run_id_str = run.id.to_string();

    // Retry any missing "started" or "waiting" feed entry before advancing or ending the run
    // (`ExecutePendingExecutions.workOnRun`, `#13627`). Never fails paging.
    if let Some(pending) = pending_started_feed {
        deps.oncall_store
            .recover_pending_initial_feed_entry(&run_id_str, pending)
            .await;
    }

    let is_ai_held = run.ai_hold_outcome.as_deref() == Some(AI_HOLD_HOLDING);

    // 1. Deleted or archived policy stops paging immediately (`#14406` Finding 1).
    if run.policy_is_deleted || run.policy_is_archived {
        stop_deleted_or_archived_policy_run(deps, run, &run_id_str, is_ai_held, summary).await;
        return;
    }

    // 2. Check underlying record state (for non-test runs).
    if check_pending_run_record_state(deps, run, is_ai_held, summary).await {
        return;
    }

    // 2b. Unanswered test pages (both policy and direct-person test pages where
    //     `onCallDutyPolicyId IS NULL`) end cleanly after 15 minutes (`#14414` Finding 4i),
    //     before the wait of their level is looked at: a test of the first level alone waits
    //     there as long.
    let answer_time = LevelWait::new(run.created_at, TEST_PAGE_ANSWER_MINUTES);
    if run.is_test_page && answer_time.is_over_at(now) {
        let message = TEST_PAGE_ENDED_UNANSWERED_MESSAGE;
        if finish_handled_run(deps, run, message, AiHoldOutcomeUpdate::Keep, summary).await {
            return;
        }
    }

    // A direct page - people, a team or a schedule paged with no policy behind the page - has
    // no escalation rules to go through and none to look up: it paged everybody when it
    // started, and ends once their pages are over and it has waited for somebody to acknowledge.
    // A test page with no policy is ended above, once its answer window is over.
    if run.on_call_duty_policy_id.is_none() {
        if run.status == "Executing" && !run.is_test_page {
            end_direct_page_if_its_pages_are_over(deps, run, now, summary).await;
        } else {
            summary.skipped += 1;
        }
        return;
    }

    // Only a held run waits for its moment. The one of a scheduled run is when it was written,
    // by another clock than this one maybe.
    if run.status == "Waiting" && run.paging_starts_at.is_some_and(|at| now < at) {
        summary.skipped += 1;
        return;
    }

    // What a step that failed left behind (`onRunStepFailed`, `#14414` Finding 2), and what a
    // server that stopped part way did.
    let (is_backing_off, move_on, level) = tokio::join!(
        is_step_backing_off(deps.cache, run.id, now),
        move_on_in_flight(deps.cache, &run_id_str),
        level_in_flight(deps.cache, &run_id_str),
    );
    if is_backing_off {
        summary.skipped += 1;
        return;
    }

    // 3. Handle `Waiting` and due `Scheduled` runs.
    if run.status == "Waiting" || run.status == "Scheduled" {
        advance_waiting_or_scheduled_run(deps, run, level, is_ai_held, now, summary).await;
        return;
    }

    // 4. Handle `Executing` runs.
    advance_executing_run(deps, run, move_on, level, now, summary).await;
}

/// Whether the last step of the run failed, and it is not to be tried again yet.
async fn is_step_backing_off(cache: &dyn CacheBackend, run_id: Uuid, now: DateTime<Utc>) -> bool {
    failed_tries_of(cache, run_id)
        .await
        .is_some_and(|failed| !failed.may_try_again(now))
}

/// The tries of the run's step that failed in a row, when the last one did.
async fn failed_tries_of(cache: &dyn CacheBackend, run_id: Uuid) -> Option<FailedTries> {
    let kept = cache.get(&run_failure_key(run_id)).await.ok().flatten()?;
    serde_json::from_str(&kept).ok()
}

enum AiHoldOutcomeUpdate {
    Keep,
    Clear,
    Set(&'static str),
}

async fn finish_handled_run(
    deps: &ExecutePendingDeps<'_>,
    run: &PendingRunRow,
    msg: &str,
    ai_hold_update: AiHoldOutcomeUpdate,
    summary: &mut PendingRunsExecuted,
) -> bool {
    end_run(
        deps,
        run,
        ("Execution Completed", msg),
        ai_hold_update,
        summary,
    )
    .await
}

/// Ends a run in the status and with the sentence given, unless something else moved it on since
/// it was read. Always answers that the run is done with for now.
async fn end_run(
    deps: &ExecutePendingDeps<'_>,
    run: &PendingRunRow,
    (status, message): (&str, &str),
    ai_hold_update: AiHoldOutcomeUpdate,
    summary: &mut PendingRunsExecuted,
) -> bool {
    let run_id_str = run.id.to_string();
    match settle_run_in_pg(
        deps.pool,
        run.id,
        &run.status,
        status,
        message,
        ai_hold_update,
    )
    .await
    {
        Ok(true) => {
            deps.oncall_store
                .tell_run_feed(&run_id_str, RunFeedNews::StatusWritten)
                .await;
            forget_markers(deps.cache, &run_id_str).await;
            refresh_in_background(deps.pool, deps.run_message_config, run.id);
            summary.ended += 1;
            true
        }
        Ok(false) => {
            summary.skipped += 1;
            true
        }
        Err(err) => {
            tracing::error!(run_id = %run.id, error = %err, "Could not end an on-call run");
            one_failed("on-call runs", &err);
            summary.failed += 1;
            true
        }
    }
}

/// Ends a direct page whose pages are all over
/// (`OnCallDutyPolicyExecutionLogService.endDirectPageIfItsPagesAreOver`).
///
/// A policy's run ends once it has gone through its escalation rules. A direct page has none: it
/// paged everybody at once, and is over when every one of those pages is - each person's own
/// notification rules have sent everything they had to send (a call after ten minutes, a push
/// that repeats), with nobody acknowledging. Until then it stays open, so its Slack and Microsoft
/// Teams message goes on saying people are being paged while they are. A page of it merged into
/// the person's open page from another run waits on that page and keeps it open too
/// ([`DIRECT_PAGE_STATUSES_STILL_OUT`]): it pages them itself should that page end without their
/// answer.
///
/// It stays open for a while after paging started in any case
/// ([`has_direct_page_waited_for_acknowledgement`]). A record acknowledged or resolved ends the
/// run before this is asked, so a page that ends here ended with nobody on it, in the words a
/// policy's run that went through every rule is given. It ends only while it is still paging: an
/// answer that ended it since it was read keeps its own words.
async fn end_direct_page_if_its_pages_are_over(
    deps: &ExecutePendingDeps<'_>,
    run: &PendingRunRow,
    now: DateTime<Utc>,
    summary: &mut PendingRunsExecuted,
) {
    // When its paging started: when the run recorded it, or when the run was written.
    let paging_started_at = run.last_rule_executed_at.unwrap_or(run.created_at);
    if !has_direct_page_waited_for_acknowledgement(paging_started_at, now) {
        summary.skipped += 1;
        return;
    }
    match count_pages_still_out(deps.pool, run.id).await {
        Ok(0) => {
            finish_handled_run(
                deps,
                run,
                RUN_WENT_THROUGH_EVERY_RULE_MESSAGE,
                AiHoldOutcomeUpdate::Keep,
                summary,
            )
            .await;
        }
        Ok(_) => summary.skipped += 1,
        Err(err) => {
            tracing::error!(
                run_id = %run.id,
                error = %err,
                "Failed to read whether a direct page's pages are over; it is read again next minute"
            );
            one_failed("on-call runs", &err);
            summary.failed += 1;
        }
    }
}

/// How many of the run's pages are still out ([`DIRECT_PAGE_STATUSES_STILL_OUT`]).
async fn count_pages_still_out(pool: &PgPool, run_id: Uuid) -> Result<i64, DomainError> {
    sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserOnCallLog"
           WHERE "onCallDutyPolicyExecutionLogId" = $1
             AND "status" = ANY($2)
             AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(&DIRECT_PAGE_STATUSES_STILL_OUT[..])
    .fetch_one(pool)
    .await
    .map_err(pg_err("execute_pending_runs"))
}

/// Notes what came of a step of the run `run_id`, about a record of the kind `noun`: one that
/// failed is tried again after a wait, and the run ends in error once it ran out of tries.
pub(super) async fn record_advance_outcome(
    deps: &ExecutePendingDeps<'_>,
    (run_id, noun): (Uuid, Option<&str>),
    in_flight: &LevelInFlight,
    now: DateTime<Utc>,
    outcome_res: Result<crate::escalation::AdvanceOutcome, DomainError>,
    summary: &mut PendingRunsExecuted,
) {
    let run_id_str = run_id.to_string();
    match outcome_res {
        Ok(outcome) => {
            // The markers of a run somebody else moves on are theirs.
            if outcome.claimed {
                let failure_key = run_failure_key(run_id);
                let (_, _) = tokio::join!(
                    forget_markers(deps.cache, &run_id_str),
                    deps.cache.delete(&failure_key),
                );
                refresh_in_background(deps.pool, deps.run_message_config, run_id);
                if matches!(
                    outcome.status,
                    OnCallDutyPolicyStatus::ExecutionCompleted
                        | OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified
                        | OnCallDutyPolicyStatus::Error
                ) {
                    summary.ended += 1;
                } else {
                    summary.advanced += 1;
                }
            } else {
                summary.skipped += 1;
            }
        }
        Err(err) => {
            tracing::error!(%run_id, error = %err, "Could not move an on-call run on");
            one_failed("on-call runs", &err);
            let earlier = failed_tries_of(deps.cache, run_id).await;
            let failed = FailedTries::with_one_more(earlier, now, &failed_with(&err));
            let failure_key = run_failure_key(run_id);
            if failed.is_out_of_tries() && end_out_of_tries(deps, run_id, noun, &failed).await {
                forget_level_in_flight(deps.cache, &run_id_str).await;
                forget_move_on_in_flight(deps.cache, &run_id_str).await;
                let _ = deps.cache.delete(&failure_key).await;
            } else {
                let already_stopped = level_in_flight(deps.cache, &run_id_str)
                    .await
                    .is_some_and(|existing| existing.stopped);
                // The start of a page again, which says where it starts. A level that stopped part
                // way is kept by whoever paged it; one that is done is not to be paged again.
                if !already_stopped && in_flight.page_again.is_some() {
                    let mut stopped = in_flight.clone();
                    stopped.stopped = true;
                    stopped.heartbeat_at = now;
                    keep_level_in_flight(deps.cache, &run_id_str, &stopped).await;
                }
                if let Ok(kept) = serde_json::to_string(&failed) {
                    let _ = deps
                        .cache
                        .set(&failure_key, kept, FAILED_TRIES_KEPT_FOR)
                        .await;
                }
            }
            summary.failed += 1;
        }
    }
}

/// What a step of a run failed with, for the run's log. The store tells whoever asked for
/// something to try again, which is nothing the readers of a log can do, or has the database's
/// own words, which are for the server's log.
fn failed_with(error: &DomainError) -> String {
    let said = error.to_string();
    if said == STORE_UNAVAILABLE_MESSAGE || matches!(error, DomainError::Internal(_)) {
        DATABASE_FAILED.to_string()
    } else {
        said
    }
}

/// Ends a run that ran out of tries, and says whether it paged anybody. `false` when that could
/// not be written: it ends after its next try.
async fn end_out_of_tries(
    deps: &ExecutePendingDeps<'_>,
    run_id: Uuid,
    noun: Option<&str>,
    failed: &FailedTries,
) -> bool {
    // Of a level that was deleted since, a run keeps the place alone.
    let ended = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Error',
               "statusMessage" = CASE WHEN "lastExecutedEscalationRuleId" IS NULL
                                          AND COALESCE("lastExecutedEscalationRuleOrder", 0) = 0
                                      THEN $2 ELSE $3 END,
               "version" = "version" + 1,
               "updatedAt" = now()
           WHERE "_id" = $1
             AND "status" IN ('Scheduled', 'Started', 'Executing', 'Waiting')
             AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(failed.ending_of_run(noun, false))
    .bind(failed.ending_of_run(noun, true))
    .execute(deps.pool)
    .await;
    match ended {
        Ok(done) if done.rows_affected() > 0 => {
            announce_run_ended(run_id).await;
            deps.oncall_store
                .tell_run_feed(&run_id.to_string(), RunFeedNews::StatusWritten)
                .await;
            true
        }
        Ok(_) => true,
        Err(error) => {
            tracing::error!(%run_id, %error, "Could not end an on-call run that ran out of tries; it ends after its next one");
            false
        }
    }
}

/// Forgets what was kept of what the run was doing, and that it is still to be told of.
async fn forget_markers(cache: &dyn CacheBackend, run_id: &str) {
    tokio::join!(
        forget_level_in_flight(cache, run_id),
        forget_move_on_in_flight(cache, run_id),
        forget_started_feed(cache, run_id),
    );
}

/// Starts the workflows that wait for a run of an on-call policy that ended, and says why.
pub(super) async fn announce_run_ended(run_id: Uuid) {
    let written = ["status", "statusMessage"];
    announce_update("OnCallDutyPolicyExecutionLog", &[run_id], &written).await;
}

async fn settle_run_in_pg(
    pool: &PgPool,
    run_id: Uuid,
    expected_status: &str,
    target_status: &str,
    status_message: &str,
    ai_hold_update: AiHoldOutcomeUpdate,
) -> Result<bool, DomainError> {
    let res = match ai_hold_update {
        AiHoldOutcomeUpdate::Keep => sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
                   SET "status" = $3,
                       "statusMessage" = $4,
                       "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "status" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(expected_status)
        .bind(target_status)
        .bind(status_message)
        .execute(pool)
        .await
        .map_err(pg_err("execute_pending_runs"))?,
        AiHoldOutcomeUpdate::Clear => sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
                   SET "status" = $3,
                       "statusMessage" = $4,
                       "aiHoldOutcome" = NULL,
                       "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "status" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(expected_status)
        .bind(target_status)
        .bind(status_message)
        .execute(pool)
        .await
        .map_err(pg_err("execute_pending_runs"))?,
        AiHoldOutcomeUpdate::Set(outcome) => sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
                   SET "status" = $3,
                       "statusMessage" = $4,
                       "aiHoldOutcome" = $5,
                       "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "status" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(expected_status)
        .bind(target_status)
        .bind(status_message)
        .bind(outcome)
        .execute(pool)
        .await
        .map_err(pg_err("execute_pending_runs"))?,
    };
    let is_settled = res.rows_affected() > 0;
    // A run that only waited ends unheard (`endWaitingRun`).
    if is_settled && expected_status != "Waiting" {
        announce_run_ended(run_id).await;
    }
    Ok(is_settled)
}

/// Takes a run that is to start, and answers where that leaves it; none when somebody else has
/// taken it. One that waited keeps when it began to page, and one that never did has no such
/// moment.
async fn promote_scheduled_to_executing(
    pool: &PgPool,
    run_id: Uuid,
) -> Result<Option<RunPlace>, DomainError> {
    let taken = sqlx::query_as(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Executing',
               "statusMessage" = $2,
               "pagingStartsAt" = CASE WHEN "pagingStartedEarlyReason" IS NOT NULL
                                       THEN "pagingStartsAt" END,
               "version" = "version" + 1,
               "updatedAt" = now()
           WHERE "_id" = $1 AND "status" = 'Scheduled' AND "deletedAt" IS NULL
           RETURNING "lastExecutedEscalationRuleId", "lastEscalationRuleExecutedAt""#,
    )
    .bind(run_id)
    .bind(ON_CALL_RUN_EXECUTION_STARTED_MESSAGE)
    .fetch_optional(pool)
    .await
    .map_err(pg_err("execute_pending_runs"))?;
    if taken.is_some() {
        let written = ["status", "statusMessage"];
        announce_update("OnCallDutyPolicyExecutionLog", &[run_id], &written).await;
    }
    Ok(taken.map(RunPlace::taken))
}
