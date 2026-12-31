//! PostgreSQL per-user notification rule pager (`#14107`):
//! - `UserOnCallLog:ExecutePendingExecutions`
//! - `UserOnCallLogTimeline:SettleStuckNotifications`
//!
//! Runs every minute over `"UserOnCallLog"` (`status IN ('Executing', 'Already Paged')`, and
//! those whose start came to nothing), evaluating each responder's due
//! `"UserNotificationRule"` rows by `notifyAfterMinutes` and push-only `repeatEveryMinutes`,
//! claiming each execution in `"UserOnCallLog"."executedNotificationRules"` JSONB together
//! with its `"UserOnCallLogTimeline"` rows, settling merged `Already Paged` pages via
//! `evaluate_merged_page_standing`, starting a page whose start failed, and settling
//! completed logs via `PgService` so `PageHooks` updates
//! `"OnCallDutyPolicyExecutionLogTimeline"`. A try that fails is made again
//! (`OnCallPolicyRunRetry`). Beside it, the notifications that did not go out yet are sent
//! again ([`send_again`]), and the summaries of those that were held go out ([`summaries`]).

use crate::escalation::TestedKind;
use crate::live_notifications::{
    DispatchChannel, LaterRule, LiveNotificationDispatcher, LoadedPageRow,
    WAITING_FOR_LATER_RULES_MESSAGE,
};
use crate::paging_feed::text::read_merged_line;
use crate::policy_runs::execute_pending::{
    record_lifecycle_state, PendingRecordKind, RecordLifecycleState,
};
use crate::policy_runs::page_endings::{
    answered_reason, ends_only_by_answer, page_ended_message, RunOrigin,
};
use crate::policy_runs::rounds::{work_on, Round};
use crate::state::{DispatchPageOutcome, DomainError};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures::future::BoxFuture;
use ou_cache::CacheBackend;
use ou_db_pg::{InteractionProps, PgService};
use ou_delivery_ledger::timing::{self, ScheduledSendMoment};
use ou_notifications::email_store::STUCK_NOTIFICATION_STATUS_MESSAGE;
use ou_notifications::rules::{
    evaluate_merged_page_standing, get_due_rule_execution, get_first_owed_rule_execution,
    get_on_call_page_cover_name, get_on_call_page_merge_taken_over_message, get_repeat_claim_key,
    get_rule_execution_due_after_minutes, is_rule_for_severity, is_rule_fully_executed,
    OnCallMergedPageStanding, OnCallRuleClaimInFlight, OnCallRunDescriptor, PolicyRunStatus,
    UserNotificationEventType, UserOnCallPageRecord, UserOnCallPageStatus,
    ON_CALL_RULE_CLAIM_SETTLE_AFTER_SECS,
};
use ou_runtime::app_metrics::notification::SendSchedule;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgExecutor, PgPool, Postgres, Row, Transaction};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::sync::Notify;
use uuid::Uuid;

mod execution;
mod send_again;
mod stuck_notifications;
mod summaries;

pub(crate) use execution::load_cover_page_record;
use execution::process_single_user_on_call_log;
#[cfg(test)]
pub(crate) use send_again::every_because;
pub use stuck_notifications::{
    run_stuck_notification_check, settle_notifications_stuck_before_the_check,
    settle_stuck_notifications, write_notification_status_while_still,
    SettledBeforeTheCheckSummary, StuckNotificationCheckRun, StuckNotificationCheckSummary,
    MAX_SETTLED_BEFORE_THE_CHECK_PER_STATEMENT, MAX_STUCK_NOTIFICATIONS_PER_RUN,
    STUCK_NOTIFICATION_AFTER_MINUTES, STUCK_NOTIFICATION_LOOK_BACK_HOURS,
};
/// Exact catalog job name for the per-user notification rule pager.
pub const USER_ON_CALL_EXECUTE_PENDING: &str = "UserOnCallLog:ExecutePendingExecutions";

/// Exact catalog job name for settling stuck `UserOnCallLogTimeline` rows.
pub const USER_ON_CALL_SETTLE_STUCK_TIMELINES: &str =
    "UserOnCallLogTimeline:SettleStuckNotifications";

const PAGE_SIZE: usize = 100;
const STUCK_TIMELINE_MINUTES: i64 = 15;
const FAILURE_BACKOFF_NAMESPACE: &str = "on-call-user-log-failures";
const FAILURE_BACKOFF_TTL: Duration = Duration::from_secs(6 * 60 * 60);

/// What a page says that stopped because its person left the project
/// (`NO_LONGER_A_PROJECT_MEMBER_STATUS_MESSAGE`).
pub(crate) const NO_LONGER_MEMBER_MESSAGE: &str = "Stopped because this user is no longer a member of the project. Their remaining notification rules were not run.";

/// How long a page has to start before this job looks after it, and until when: whoever paged
/// the person could not even write that the start failed.
const START_OVERDUE: ChronoDuration = ChronoDuration::minutes(1);
const START_GIVEN_UP: ChronoDuration = ChronoDuration::minutes(60);

/// Dependencies for [`execute_pending_user_on_call_logs`].
pub struct UserOnCallPendingDeps<'a> {
    /// PostgreSQL pool.
    pub pool: &'a PgPool,
    /// `PgService` with `PageHooks` registered.
    pub service: &'a PgService,
    /// Shared cache / Valkey backend for retry backoff and in-flight claim recovery.
    pub cache: &'a dyn CacheBackend,
    /// Live notification dispatcher writing timelines, channel logs, and billing.
    pub dispatcher: &'a LiveNotificationDispatcher,
}

impl std::fmt::Debug for UserOnCallPendingDeps<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserOnCallPendingDeps")
            .field("dispatcher", &self.dispatcher)
            .finish_non_exhaustive()
    }
}

/// Summary counters returned by [`execute_pending_user_on_call_logs`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserOnCallPendingReport {
    /// Logs whose due rules were delivered (at least one claim executed).
    pub rules_dispatched: u64,
    /// Logs settled to `'Completed'`.
    pub completed: u64,
    /// Merged `Already Paged` logs acknowledged or taken over.
    pub merged_settled: u64,
    /// Stale in-flight claims recovered and given back.
    pub claims_recovered: u64,
    /// Logs skipped (waiting on cover, backoff, or future rule).
    pub skipped: u64,
    /// Logs marked `'Error'` or failed transiently.
    pub failed: u64,
    /// Notifications that did not go out before, sent again.
    pub notifications_sent_again: u64,
    /// Notifications that did not go out, and are not sent again.
    pub notifications_given_up: u64,
    /// Summaries of held messages that were due.
    pub summaries_begun: u64,
}

impl UserOnCallPendingReport {
    fn add(&mut self, other: &Self) {
        self.rules_dispatched += other.rules_dispatched;
        self.completed += other.completed;
        self.merged_settled += other.merged_settled;
        self.claims_recovered += other.claims_recovered;
        self.skipped += other.skipped;
        self.failed += other.failed;
        self.notifications_sent_again += other.notifications_sent_again;
        self.notifications_given_up += other.notifications_given_up;
        self.summaries_begun += other.summaries_begun;
    }

    /// Total logs touched across all outcomes.
    pub fn processed(&self) -> u64 {
        self.rules_dispatched
            .saturating_add(self.completed)
            .saturating_add(self.merged_settled)
            .saturating_add(self.claims_recovered)
            .saturating_add(self.notifications_sent_again)
            .saturating_add(self.notifications_given_up)
            .saturating_add(self.summaries_begun)
    }
}

fn failure_key(log_id: Uuid) -> String {
    format!("{FAILURE_BACKOFF_NAMESPACE}-{log_id}")
}

fn parse_executed_rules_map(raw: Option<&Value>) -> HashMap<String, String> {
    let Some(Value::Object(obj)) = raw else {
        return HashMap::new();
    };
    obj.iter()
        .filter_map(|(k, v)| match v {
            Value::String(s) => Some((k.clone(), s.clone())),
            Value::Number(n) => Some((k.clone(), n.to_string())),
            _ => None,
        })
        .collect()
}

fn parse_executed_rules_timestamps(raw: Option<&Value>) -> HashMap<String, i64> {
    let Some(Value::Object(obj)) = raw else {
        return HashMap::new();
    };
    obj.iter()
        .filter_map(|(k, v)| {
            let ms = match v {
                Value::Number(n) => n.as_i64(),
                Value::String(s) => DateTime::parse_from_rfc3339(s)
                    .ok()
                    .map(|dt| dt.timestamp_millis())
                    .or_else(|| s.parse::<i64>().ok()),
                _ => None,
            }?;
            Some((k.clone(), ms))
        })
        .collect()
}

fn parse_page_status(raw: &str) -> UserOnCallPageStatus {
    match raw {
        "Scheduled" => UserOnCallPageStatus::Scheduled,
        "Started" => UserOnCallPageStatus::Started,
        "Executing" => UserOnCallPageStatus::Executing,
        "Completed" => UserOnCallPageStatus::Completed,
        "Acknowledged" => UserOnCallPageStatus::Acknowledged,
        "Escalated" => UserOnCallPageStatus::Escalated,
        "Error" => UserOnCallPageStatus::Error,
        "Passed On" => UserOnCallPageStatus::PassedOn,
        "Already Paged" => UserOnCallPageStatus::AlreadyPaged,
        _ => UserOnCallPageStatus::Executing,
    }
}

/// Whether a run is still paging, of the status it has: one that is gone, or waits for its
/// hours, is not (`PAGING_RUN_STATUSES`).
fn run_status_of(status: Option<&str>) -> PolicyRunStatus {
    match status {
        Some("Scheduled") => PolicyRunStatus::Scheduled,
        Some("Started") => PolicyRunStatus::Started,
        Some("Executing") => PolicyRunStatus::Executing,
        Some("Error") => PolicyRunStatus::Error,
        _ => PolicyRunStatus::Completed,
    }
}

fn parse_event_type(raw: &str) -> UserNotificationEventType {
    match raw {
        "Alert Created" => UserNotificationEventType::AlertCreated,
        "Incident Episode Created" => UserNotificationEventType::IncidentEpisodeCreated,
        "Alert Episode Created" => UserNotificationEventType::AlertEpisodeCreated,
        _ => UserNotificationEventType::IncidentCreated,
    }
}

fn rule_type_for_record(page: &LoadedPageRow) -> &'static str {
    if page.incident_id.is_some() {
        "When incident on-call policy is executed"
    } else if page.incident_episode_id.is_some() {
        "When incident episode on-call policy is executed"
    } else if page.alert_id.is_some() {
        "When alert on-call policy is executed"
    } else if page.alert_episode_id.is_some() {
        "When alert episode on-call policy is executed"
    } else {
        TestedKind::of_run(page.test_page_record_kind.as_deref()).rule_type()
    }
}

/// Writes where a page stands, and with it the run's line that paged the person; what both say
/// stays without a `status_message`.
async fn update_user_on_call_log_status(
    deps: &UserOnCallPendingDeps<'_>,
    log_id: Uuid,
    status: UserOnCallPageStatus,
    status_message: Option<&str>,
) -> Result<(), sqlx::Error> {
    if let Some(table) = ou_db_pg::find_table("UserOnCallLog") {
        let mut data = Map::new();
        data.insert("status".to_string(), json!(status.as_str()));
        if let Some(message) = status_message {
            data.insert("statusMessage".to_string(), json!(message));
        }
        if deps
            .service
            .update_one_by_id(table, log_id, data, None, &InteractionProps::root())
            .await
            .is_ok()
        {
            return Ok(());
        }
    }
    sqlx::query(
        r#"UPDATE "UserOnCallLog"
           SET "status" = $2,
               "statusMessage" = COALESCE($3, "statusMessage"),
               "version" = "version" + 1,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(log_id)
    .bind(status.as_str())
    .bind(status_message)
    .execute(deps.pool)
    .await?;
    Ok(())
}

/// Updates only `statusMessage` on a page whose `status` has not changed (for example, once the
/// first delayed notification rule fires while further rules remain pending), leaving the run's
/// timeline step at `Notification Sent` instead of reverting it to `Executing` (#21651).
async fn update_user_on_call_log_message(
    deps: &UserOnCallPendingDeps<'_>,
    log_id: Uuid,
    status_message: &str,
) -> Result<(), sqlx::Error> {
    if let Some(table) = ou_db_pg::find_table("UserOnCallLog") {
        let mut data = Map::new();
        data.insert("statusMessage".to_string(), json!(status_message));
        if deps
            .service
            .update_one_by_id(table, log_id, data, None, &InteractionProps::root())
            .await
            .is_ok()
        {
            return Ok(());
        }
    }
    sqlx::query(
        r#"UPDATE "UserOnCallLog"
           SET "statusMessage" = $2,
               "version" = "version" + 1,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(log_id)
    .bind(status_message)
    .execute(deps.pool)
    .await?;
    Ok(())
}

/// Atomically claims `claim_key` in `"UserOnCallLog"."executedNotificationRules"` JSONB.
/// Returns `true` iff this caller won the claim (key was not previously present).
pub async fn atomic_claim_notification_rule<'e>(
    db: impl PgExecutor<'e>,
    log_id: Uuid,
    claim_key: &str,
    claimed_at_iso: &str,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query(
        r#"UPDATE "UserOnCallLog"
           SET "executedNotificationRules" = jsonb_set(
                 COALESCE("executedNotificationRules", '{}'::jsonb),
                 ARRAY[$2::text],
                 to_jsonb($3::text),
                 TRUE
               ),
               "updatedAt" = NOW()
           WHERE "_id" = $1::uuid
             AND "deletedAt" IS NULL
             AND NOT (COALESCE("executedNotificationRules", '{}'::jsonb) ? $2::text)
           RETURNING "_id""#,
    )
    .bind(log_id)
    .bind(claim_key)
    .bind(claimed_at_iso)
    .fetch_optional(db)
    .await?;
    Ok(row.is_some())
}

/// Atomically releases a previously claimed key ONLY if its stored value matches
/// `expected_claimed_at` (pre-send failure give-back / crash recovery).
pub async fn atomic_release_notification_rule_claim(
    db: impl PgExecutor<'_>,
    log_id: Uuid,
    claim_key: &str,
    expected_claimed_at: &str,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        r#"UPDATE "UserOnCallLog"
           SET "executedNotificationRules" = COALESCE("executedNotificationRules", '{}'::jsonb) - $2::text,
               "updatedAt" = NOW()
           WHERE "_id" = $1::uuid
             AND "deletedAt" IS NULL
             AND (COALESCE("executedNotificationRules", '{}'::jsonb) ->> $2::text) = $3::text"#,
    )
    .bind(log_id)
    .bind(claim_key)
    .bind(expected_claimed_at)
    .execute(db)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// What became of a rule a server of the Node release claimed and may not have sent: this one
/// writes a claim and its notifications at once.
enum InFlightSettlement {
    None,
    NotYet,
    Settled,
    GivenBack(String),
}

async fn settle_in_flight_claim(
    deps: &UserOnCallPendingDeps<'_>,
    log_id: Uuid,
    in_flight: Option<String>,
    executed_map: &HashMap<String, String>,
    now: DateTime<Utc>,
) -> Result<InFlightSettlement, sqlx::Error> {
    let cache_key = OnCallRuleClaimInFlight::cache_key(log_id);
    let Some(raw) = in_flight else {
        return Ok(InFlightSettlement::None);
    };
    let Ok(claim) = serde_json::from_str::<OnCallRuleClaimInFlight>(&raw) else {
        let _ = deps.cache.delete(&cache_key).await;
        return Ok(InFlightSettlement::Settled);
    };

    let age_secs = (now.timestamp_millis() - claim.claimed_at_ms) / 1000;
    if !claim.owed && age_secs < ON_CALL_RULE_CLAIM_SETTLE_AFTER_SECS {
        return Ok(InFlightSettlement::NotYet);
    }

    let Some(stored_val) = executed_map.get(&claim.claim_key) else {
        let _ = deps.cache.delete(&cache_key).await;
        return Ok(InFlightSettlement::Settled);
    };
    let stored_ms = DateTime::parse_from_rfc3339(stored_val)
        .ok()
        .map(|dt| dt.timestamp_millis())
        .or_else(|| stored_val.parse::<i64>().ok());
    if stored_ms != Some(claim.claimed_at_ms) {
        let _ = deps.cache.delete(&cache_key).await;
        return Ok(InFlightSettlement::Settled);
    }

    let claimed_dt = DateTime::from_timestamp_millis(claim.claimed_at_ms).unwrap_or(now);
    let since = claimed_dt - ChronoDuration::seconds(30);
    if !claim.owed {
        let timeline_exists: bool = if let Ok(rule_uuid) = Uuid::parse_str(&claim.rule_id) {
            sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "UserOnCallLogTimeline"
                       WHERE "userNotificationLogId" = $1
                         AND "userNotificationRuleId" = $2
                         AND "createdAt" >= $3
                         AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(log_id)
            .bind(rule_uuid)
            .bind(since)
            .fetch_one(deps.pool)
            .await?
        } else {
            sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "UserOnCallLogTimeline"
                       WHERE "userNotificationLogId" = $1
                         AND "createdAt" >= $2
                         AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(log_id)
            .bind(since)
            .fetch_one(deps.pool)
            .await?
        };
        if timeline_exists {
            let _ = deps.cache.delete(&cache_key).await;
            return Ok(InFlightSettlement::Settled);
        }
    }

    let is_released = give_back(deps.pool, log_id, &claim, stored_val, since).await?;
    let _ = deps.cache.delete(&cache_key).await;
    Ok(if is_released {
        InFlightSettlement::GivenBack(claim.claim_key)
    } else {
        InFlightSettlement::Settled
    })
}

/// Gives `claim` back, so that its rule runs again. When only the answer to the write was lost
/// (`owed`), the rule's notifications are stored and nobody sends them: they go with it, those
/// that were held too, and so do its lines about methods that cannot be used, which are "Error"
/// as they are written; those of a fallback name the rules. `false` when it is another claim by
/// now, or [`send_again`] sent one of them already, or a summary told of one.
async fn give_back(
    pool: &PgPool,
    log_id: Uuid,
    claim: &OnCallRuleClaimInFlight,
    claimed_at: &str,
    since: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    if claim.owed {
        let rule = Uuid::parse_str(&claim.rule_id).ok();
        sqlx::query(
            r#"DELETE FROM "UserOnCallLogTimeline"
               WHERE "userNotificationLogId" = $1 AND "createdAt" >= $3 AND "version" = 1
                 AND (("status" IN ('Sending', 'Held')
                       AND "userNotificationRuleId" IS NOT DISTINCT FROM $2)
                      OR ("status" = 'Error'
                          AND ($2::uuid IS NULL OR "userNotificationRuleId" = $2)))"#,
        )
        .bind(log_id)
        .bind(rule)
        .bind(since)
        .execute(&mut *tx)
        .await?;
        let is_sent_again: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "UserOnCallLogTimeline"
                   WHERE "userNotificationLogId" = $1 AND "createdAt" >= $3
                     AND "userNotificationRuleId" IS NOT DISTINCT FROM $2
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(log_id)
        .bind(rule)
        .bind(since)
        .fetch_one(&mut *tx)
        .await?;
        if is_sent_again {
            return Ok(false);
        }
    }
    let is_released =
        atomic_release_notification_rule_claim(&mut *tx, log_id, &claim.claim_key, claimed_at)
            .await?;
    tx.commit().await?;
    Ok(is_released)
}

async fn load_record_title_and_severity(
    pool: &PgPool,
    page: &LoadedPageRow,
) -> Result<(Option<String>, Option<Uuid>, bool), sqlx::Error> {
    if let Some(inc_id) = page.incident_id {
        let row: Option<(String, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "title", "incidentSeverityId" FROM "Incident"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(inc_id)
        .fetch_optional(pool)
        .await?;
        return Ok(match row {
            Some((t, sev)) => (Some(t), sev, true),
            None => (None, None, true),
        });
    }
    if let Some(alert_id) = page.alert_id {
        let row: Option<(String, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "title", "alertSeverityId" FROM "Alert"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .fetch_optional(pool)
        .await?;
        return Ok(match row {
            Some((t, sev)) => (Some(t), sev, false),
            None => (None, None, false),
        });
    }
    if let Some(ep_id) = page.incident_episode_id {
        let row: Option<(String, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "title", "incidentSeverityId" FROM "IncidentEpisode"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(ep_id)
        .fetch_optional(pool)
        .await?;
        return Ok(match row {
            Some((t, sev)) => (Some(t), sev, true),
            None => (None, None, true),
        });
    }
    if let Some(ep_id) = page.alert_episode_id {
        let row: Option<(String, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "title", "alertSeverityId" FROM "AlertEpisode"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(ep_id)
        .fetch_optional(pool)
        .await?;
        return Ok(match row {
            Some((t, sev)) => (Some(t), sev, false),
            None => (None, None, false),
        });
    }
    let tested = TestedKind::of_run(page.test_page_record_kind.as_deref());
    Ok((None, page.test_page_severity_id, !tested.is_about_alerts()))
}

/// Runs `UserOnCallLog:ExecutePendingExecutions` (`#14107`) until `has_passed()`: the rules that
/// are due, and beside them the notifications that did not go out yet, and the summaries of
/// those that were held. One failing does not keep the others from running.
pub async fn execute_pending_user_on_call_logs(
    deps: UserOnCallPendingDeps<'_>,
    now: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Sync),
) -> Result<UserOnCallPendingReport, DomainError> {
    let is_done = Notify::new();
    let the_rest = async {
        let done = tokio::join!(
            run_the_rules_due(&deps, now, has_passed),
            send_again::send_what_is_due_again(&deps, has_passed)
        );
        is_done.notify_one();
        done
    };
    let ((rules, again), held) =
        tokio::join!(the_rest, summaries::send_what_was_held(&deps, &is_done));
    let mut report = rules?;
    for beside in [again, held] {
        report.add(&beside.map_err(|e| DomainError::ServiceUnavailable(e.to_string()))?);
    }
    Ok(report)
}

/// Goes through the pages that may have rules due.
async fn run_the_rules_due(
    deps: &UserOnCallPendingDeps<'_>,
    now: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Sync),
) -> Result<UserOnCallPendingReport, DomainError> {
    let mut report = UserOnCallPendingReport::default();
    let mut round = Round::begin(deps.cache, USER_ON_CALL_EXECUTE_PENDING).await;

    loop {
        let rows = fetch_pending_logs(deps.pool, round.next(), now)
            .await
            .map_err(|e| DomainError::ServiceUnavailable(e.to_string()))?;
        let log_ids = rows
            .iter()
            .map(|row| row.try_get("_id"))
            .collect::<Result<Vec<Uuid>, _>>()
            .map_err(|e| DomainError::ServiceUnavailable(e.to_string()))?;

        let mut logs: Vec<BoxFuture<'_, UserOnCallPendingReport>> = Vec::with_capacity(rows.len());
        for (row, log_id) in rows.iter().zip(&log_ids) {
            logs.push(Box::pin(async move {
                let mut of_log = UserOnCallPendingReport::default();
                // Boxed again, so that a log that is not begun yet takes little room.
                Box::pin(process_single_user_on_call_log(
                    deps,
                    row,
                    *log_id,
                    now,
                    &mut of_log,
                ))
                .await;
                of_log
            }));
        }
        let done = work_on(logs, has_passed).await;
        for of_log in &done {
            report.add(of_log);
        }
        if !round.goes_on(&log_ids, done.len(), PAGE_SIZE).await {
            break;
        }
    }

    Ok(report)
}

/// A person's page, with its run: what [`PendingLogCtx::from_row`] reads.
const PAGE_WITH_ITS_RUN: &str = r#"
    SELECT u."_id", u."projectId", u."createdAt", u."status",
           u."mergedIntoUserOnCallLogId", u."statusMessage",
           u."executedNotificationRules", u."userId", u."acknowledgedAt",
           u."userNotificationEventType", u."triggeredByIncidentId",
           u."triggeredByAlertId", u."triggeredByAlertEpisodeId",
           u."triggeredByIncidentEpisodeId", u."onCallDutyPolicyEscalationRuleId",
           u."onCallDutyPolicyExecutionLogTimelineId", u."onCallDutyPolicyExecutionLogId",
           u."onCallDutyPolicyId", u."userBelongsToTeamId", u."onCallDutyScheduleId",
           COALESCE(e."pageAgainNumber", 0) AS "pageAgainNumber",
           e."acknowledgedAt" AS "runAcknowledgedAt",
           e."triggeredByUserId", e."triggeredByWorkflowId",
           COALESCE(e."isObserverPage", FALSE) AS "isObserverPage",
           e."testPageRecordKind", e."testPageSeverityId"
    FROM "UserOnCallLog" u
    LEFT JOIN "OnCallDutyPolicyExecutionLog" e
      ON e."_id" = u."onCallDutyPolicyExecutionLogId" AND e."deletedAt" IS NULL
    WHERE u."deletedAt" IS NULL"#;

/// The pages that may have rules due, a page of them.
async fn fetch_pending_logs(
    pool: &PgPool,
    (after, up_to): (Option<Uuid>, Option<Uuid>),
    now: DateTime<Utc>,
) -> Result<Vec<PgRow>, sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"{PAGE_WITH_ITS_RUN}
             AND (u."status" IN ('Executing', 'Already Paged')
                  OR (u."status" IN ('Scheduled', 'Started')
                      AND u."createdAt" BETWEEN $4 AND $5))
             AND ($1::uuid IS NULL OR u."_id" > $1)
             AND ($2::uuid IS NULL OR u."_id" <= $2)
           ORDER BY u."_id" ASC
           LIMIT $3"#
    )))
    .bind(after)
    .bind(up_to)
    .bind(PAGE_SIZE as i64)
    .bind(now - START_GIVEN_UP)
    .bind(now - START_OVERDUE)
    .fetch_all(pool)
    .await
}

/// Typed state carried across the steps of [`process_single_user_on_call_log`].
struct PendingLogCtx {
    log_id: Uuid,
    now: DateTime<Utc>,
    project_id: Uuid,
    user_id: Uuid,
    created_at: DateTime<Utc>,
    acknowledged_at: Option<DateTime<Utc>>,
    status_str: String,
    status_message: String,
    merged_into_id: Option<Uuid>,
    exec_log_id: Uuid,
    exec_tl_id: Uuid,
    policy_id: Option<Uuid>,
    esc_rule_id: Option<Uuid>,
    team_id: Option<Uuid>,
    schedule_id: Option<Uuid>,
    event_type: String,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    incident_episode_id: Option<Uuid>,
    alert_episode_id: Option<Uuid>,
    page_again_number: i32,
    run_acknowledged_at: Option<DateTime<Utc>>,
    triggered_by_user_id: Option<Uuid>,
    triggered_by_workflow_id: Option<Uuid>,
    is_observer_page: bool,
    test_page_kind: Option<String>,
    test_page_sev_id: Option<Uuid>,
    executed_map: HashMap<String, String>,
    waits_for_claim_in_flight: bool,
}

impl PendingLogCtx {
    fn from_row(row: &PgRow, log_id: Uuid, now: DateTime<Utc>) -> Option<Self> {
        let project_id = row.try_get::<Uuid, _>("projectId").ok()?;
        let user_id = row.try_get::<Uuid, _>("userId").ok()?;
        let created_at = row.try_get::<DateTime<Utc>, _>("createdAt").ok()?;
        let exec_log_id: Uuid = row.try_get("onCallDutyPolicyExecutionLogId").ok()?;
        let exec_tl_id: Uuid = row.try_get("onCallDutyPolicyExecutionLogTimelineId").ok()?;
        let raw_executed: Option<Value> = row.try_get("executedNotificationRules").ok().flatten();
        Some(Self {
            log_id,
            now,
            project_id,
            user_id,
            created_at,
            acknowledged_at: row.try_get("acknowledgedAt").ok().flatten(),
            status_str: row.try_get("status").unwrap_or_default(),
            status_message: row.try_get("statusMessage").unwrap_or_default(),
            merged_into_id: row.try_get("mergedIntoUserOnCallLogId").ok().flatten(),
            exec_log_id,
            exec_tl_id,
            policy_id: row.try_get("onCallDutyPolicyId").ok().flatten(),
            esc_rule_id: row
                .try_get("onCallDutyPolicyEscalationRuleId")
                .ok()
                .flatten(),
            team_id: row.try_get("userBelongsToTeamId").ok().flatten(),
            schedule_id: row.try_get("onCallDutyScheduleId").ok().flatten(),
            event_type: row
                .try_get("userNotificationEventType")
                .unwrap_or_else(|_| "Incident Created".to_string()),
            incident_id: row.try_get("triggeredByIncidentId").ok().flatten(),
            alert_id: row.try_get("triggeredByAlertId").ok().flatten(),
            incident_episode_id: row.try_get("triggeredByIncidentEpisodeId").ok().flatten(),
            alert_episode_id: row.try_get("triggeredByAlertEpisodeId").ok().flatten(),
            page_again_number: row.try_get("pageAgainNumber").unwrap_or(0),
            run_acknowledged_at: row.try_get("runAcknowledgedAt").ok().flatten(),
            triggered_by_user_id: row.try_get("triggeredByUserId").ok().flatten(),
            triggered_by_workflow_id: row.try_get("triggeredByWorkflowId").ok().flatten(),
            is_observer_page: row.try_get("isObserverPage").unwrap_or(false),
            test_page_kind: row.try_get("testPageRecordKind").ok().flatten(),
            test_page_sev_id: row.try_get("testPageSeverityId").ok().flatten(),
            executed_map: parse_executed_rules_map(raw_executed.as_ref()),
            waits_for_claim_in_flight: false,
        })
    }

    fn record_ref(&self) -> Option<(PendingRecordKind, Uuid)> {
        if let Some(id) = self.incident_id {
            Some((PendingRecordKind::Incident, id))
        } else if let Some(id) = self.alert_id {
            Some((PendingRecordKind::Alert, id))
        } else if let Some(id) = self.incident_episode_id {
            Some((PendingRecordKind::IncidentEpisode, id))
        } else {
            self.alert_episode_id
                .map(|id| (PendingRecordKind::AlertEpisode, id))
        }
    }

    fn is_test_page(&self) -> bool {
        self.test_page_kind.is_some() || self.event_type.eq_ignore_ascii_case("Test Page")
    }

    fn ends_only_by_answer(&self) -> bool {
        ends_only_by_answer(RunOrigin {
            page_again_number: self.page_again_number,
            is_observer_page: self.is_observer_page,
            is_started_by_person: self.triggered_by_user_id.is_some(),
            is_started_by_workflow: self.triggered_by_workflow_id.is_some(),
        })
    }

    fn to_loaded_page_row(&self) -> LoadedPageRow {
        LoadedPageRow {
            user_on_call_log_id: self.log_id,
            project_id: self.project_id,
            user_id: self.user_id,
            execution_log_id: self.exec_log_id,
            policy_id: self.policy_id,
            execution_log_timeline_id: self.exec_tl_id,
            escalation_rule_id: self.esc_rule_id,
            team_id: self.team_id,
            schedule_id: self.schedule_id,
            event_type: self.event_type.clone(),
            incident_id: self.incident_id,
            alert_id: self.alert_id,
            incident_episode_id: self.incident_episode_id,
            alert_episode_id: self.alert_episode_id,
            is_test_page: self.is_test_page(),
            test_page_record_kind: self.test_page_kind.clone(),
            test_page_severity_id: self.test_page_sev_id,
        }
    }
}

type PendingRuleRow = (
    Uuid,
    i32,
    i32,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
);

struct RuleDispatchContext<'a> {
    page: &'a LoadedPageRow,
    rule_type: &'a str,
    severity_id: Option<Uuid>,
    is_incident_sev: bool,
    message: &'a str,
}
