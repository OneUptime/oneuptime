//! PostgreSQL per-user notification rule pager (`#14107`):
//! - `UserOnCallLog:ExecutePendingExecutions`
//! - `UserOnCallLogTimeline:SettleStuckNotifications`
//!
//! Runs every minute over `"UserOnCallLog"` (`status IN ('Executing', 'Already Paged')`),
//! evaluating each responder's due `"UserNotificationRule"` rows by `notifyAfterMinutes`
//! and push-only `repeatEveryMinutes`, atomically claiming each execution in
//! `"UserOnCallLog"."executedNotificationRules"` JSONB with Valkey crash-recovery
//! claims (`on-call-rule-claims-in-flight-<logId>`), settling merged `Already Paged`
//! pages via `evaluate_merged_page_standing`, running zero-rule fallback via
//! `choose_fallback_methods`, writing `"UserOnCallLogTimeline"` + all channel logs,
//! and settling completed logs via `PgService` so `PageHooks` updates
//! `"OnCallDutyPolicyExecutionLogTimeline"`.

use crate::live_notifications::{DispatchChannel, LiveNotificationDispatcher, LoadedPageRow};
use crate::policy_runs::execute_pending::{
    read_record_lifecycle_state, PendingRecordKind, RecordLifecycleState,
};
use crate::state::DomainError;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::{InteractionProps, PgService};
use ou_delivery_ledger::timing::{self, ScheduledSendMoment};
use ou_notifications::email_store::STUCK_NOTIFICATION_STATUS_MESSAGE;
use ou_notifications::rules::{
    evaluate_merged_page_standing, get_due_rule_execution, get_first_owed_rule_execution,
    get_repeat_claim_key, get_rule_execution_due_after_minutes, is_rule_fully_executed,
    OnCallMergedPageStanding, OnCallRuleClaimInFlight, OnCallRunDescriptor, PolicyRunStatus,
    UserNotificationEventType, UserOnCallPageRecord, UserOnCallPageStatus, FALLBACK_CLAIM_KEY,
    ON_CALL_RULE_CLAIM_CACHE_NAMESPACE, ON_CALL_RULE_CLAIM_CACHE_TTL_SECS,
    ON_CALL_RULE_CLAIM_SETTLE_AFTER_SECS,
};
use ou_runtime::app_metrics::notification::SendSchedule;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

/// Exact catalog job name for the per-user notification rule pager.
pub const USER_ON_CALL_EXECUTE_PENDING: &str = "UserOnCallLog:ExecutePendingExecutions";

/// Exact catalog job name for settling stuck `UserOnCallLogTimeline` rows.
pub const USER_ON_CALL_SETTLE_STUCK_TIMELINES: &str =
    "UserOnCallLogTimeline:SettleStuckNotifications";

const PAGE_SIZE: i64 = 100;
const STUCK_TIMELINE_MINUTES: i64 = 15;
const FAILURE_BACKOFF_NAMESPACE: &str = "on-call-user-log-failures";
const FAILURE_BACKOFF_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const MAX_RETRY_TRIES: u32 = 10;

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
}

impl UserOnCallPendingReport {
    /// Total logs touched across all outcomes.
    pub fn processed(&self) -> u64 {
        self.rules_dispatched
            .saturating_add(self.completed)
            .saturating_add(self.merged_settled)
            .saturating_add(self.claims_recovered)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LogFailureBackoff {
    failed_tries: u32,
    first_failed_at: i64,
    last_failed_at: i64,
    retry_at: i64,
    last_error: String,
}

fn failure_key(log_id: Uuid) -> String {
    format!("{FAILURE_BACKOFF_NAMESPACE}-{log_id}")
}

fn in_flight_claim_key(log_id: Uuid) -> String {
    format!("{ON_CALL_RULE_CLAIM_CACHE_NAMESPACE}-{log_id}")
}

fn backoff_minutes(tries: u32) -> i64 {
    let shift = tries.saturating_sub(1).min(4);
    i64::from(1u32 << shift).min(5)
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

fn parse_policy_run_status(raw: &str) -> PolicyRunStatus {
    match raw {
        "Scheduled" => PolicyRunStatus::Scheduled,
        "Started" => PolicyRunStatus::Started,
        "Executing" => PolicyRunStatus::Executing,
        "Acknowledged" => PolicyRunStatus::Acknowledged,
        "Execution Completed" | "Execution Completed - No One Notified" => {
            PolicyRunStatus::Completed
        }
        "Error" => PolicyRunStatus::Error,
        _ => PolicyRunStatus::Executing,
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
    } else if page
        .test_page_record_kind
        .as_deref()
        .is_some_and(|k| k.eq_ignore_ascii_case("Alert"))
    {
        "When alert on-call policy is executed"
    } else {
        "When incident on-call policy is executed"
    }
}

async fn update_user_on_call_log_status(
    deps: &UserOnCallPendingDeps<'_>,
    log_id: Uuid,
    status: UserOnCallPageStatus,
    status_message: &str,
) -> Result<(), DomainError> {
    if let Some(table) = ou_db_pg::find_table("UserOnCallLog") {
        let mut data = Map::new();
        data.insert("status".to_string(), json!(status.as_str()));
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
           SET "status" = $2,
               "statusMessage" = $3,
               "version" = "version" + 1,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(log_id)
    .bind(status.as_str())
    .bind(status_message)
    .execute(deps.pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(e.to_string()))?;
    Ok(())
}

/// Atomically claims `claim_key` in `"UserOnCallLog"."executedNotificationRules"` JSONB.
/// Returns `true` iff this caller won the claim (key was not previously present).
pub async fn atomic_claim_notification_rule(
    pool: &PgPool,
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
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

/// Atomically releases a previously claimed key ONLY if its stored value matches
/// `expected_claimed_at` (pre-send failure give-back / crash recovery).
pub async fn atomic_release_notification_rule_claim(
    pool: &PgPool,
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
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

enum InFlightSettlement {
    None,
    NotYet,
    Settled,
    GivenBack(String),
}

async fn settle_in_flight_claim(
    deps: &UserOnCallPendingDeps<'_>,
    log_id: Uuid,
    executed_map: &HashMap<String, String>,
    now: DateTime<Utc>,
) -> InFlightSettlement {
    let cache_key = in_flight_claim_key(log_id);
    let raw = match deps.cache.get(&cache_key).await {
        Ok(Some(v)) => v,
        _ => return InFlightSettlement::None,
    };
    let Ok(claim) = serde_json::from_str::<OnCallRuleClaimInFlight>(&raw) else {
        let _ = deps.cache.delete(&cache_key).await;
        return InFlightSettlement::Settled;
    };

    let age_secs = (now.timestamp_millis() - claim.claimed_at_ms) / 1000;
    if !claim.owed && age_secs < ON_CALL_RULE_CLAIM_SETTLE_AFTER_SECS {
        return InFlightSettlement::NotYet;
    }

    let Some(stored_val) = executed_map.get(&claim.claim_key) else {
        let _ = deps.cache.delete(&cache_key).await;
        return InFlightSettlement::Settled;
    };
    let stored_ms = DateTime::parse_from_rfc3339(stored_val)
        .ok()
        .map(|dt| dt.timestamp_millis())
        .or_else(|| stored_val.parse::<i64>().ok());
    if stored_ms != Some(claim.claimed_at_ms) {
        let _ = deps.cache.delete(&cache_key).await;
        return InFlightSettlement::Settled;
    }

    if !claim.owed {
        let claimed_dt = DateTime::from_timestamp_millis(claim.claimed_at_ms).unwrap_or(now);
        let since = claimed_dt - ChronoDuration::seconds(30);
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
            .await
            .unwrap_or(false)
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
            .await
            .unwrap_or(false)
        };
        if timeline_exists {
            let _ = deps.cache.delete(&cache_key).await;
            return InFlightSettlement::Settled;
        }
    }

    if let Ok(released) =
        atomic_release_notification_rule_claim(deps.pool, log_id, &claim.claim_key, stored_val)
            .await
    {
        if released {
            let _ = deps.cache.delete(&cache_key).await;
            return InFlightSettlement::GivenBack(claim.claim_key);
        }
    }
    let _ = deps.cache.delete(&cache_key).await;
    InFlightSettlement::Settled
}

async fn load_record_title_and_severity(
    pool: &PgPool,
    page: &LoadedPageRow,
) -> (Option<String>, Option<Uuid>, bool) {
    if let Some(inc_id) = page.incident_id {
        let row: Option<(String, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "title", "incidentSeverityId" FROM "Incident"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(inc_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        return match row {
            Some((t, sev)) => (Some(t), sev, true),
            None => (None, None, true),
        };
    }
    if let Some(alert_id) = page.alert_id {
        let row: Option<(String, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "title", "alertSeverityId" FROM "Alert"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        return match row {
            Some((t, sev)) => (Some(t), sev, false),
            None => (None, None, false),
        };
    }
    if let Some(ep_id) = page.incident_episode_id {
        let row: Option<(String, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "title", "incidentSeverityId" FROM "IncidentEpisode"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(ep_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        return match row {
            Some((t, sev)) => (Some(t), sev, true),
            None => (None, None, true),
        };
    }
    if let Some(ep_id) = page.alert_episode_id {
        let row: Option<(String, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "title", "alertSeverityId" FROM "AlertEpisode"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(ep_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        return match row {
            Some((t, sev)) => (Some(t), sev, false),
            None => (None, None, false),
        };
    }
    let is_incident_sev = !page
        .test_page_record_kind
        .as_deref()
        .is_some_and(|k| k.eq_ignore_ascii_case("Alert"));
    (None, page.test_page_severity_id, is_incident_sev)
}

/// Runs `UserOnCallLog:ExecutePendingExecutions` (`#14107`) until `has_passed()`.
pub async fn execute_pending_user_on_call_logs(
    deps: UserOnCallPendingDeps<'_>,
    now: DateTime<Utc>,
    has_passed: &(dyn Fn() -> bool + Sync),
) -> Result<UserOnCallPendingReport, DomainError> {
    let mut report = UserOnCallPendingReport::default();
    let mut after_id: Option<Uuid> = None;

    loop {
        if has_passed() {
            break;
        }
        let rows = sqlx::query(
            r#"SELECT u."_id", u."projectId", u."createdAt", u."status",
                      u."mergedIntoUserOnCallLogId", u."statusMessage",
                      u."executedNotificationRules", u."userId",
                      u."userNotificationEventType", u."triggeredByIncidentId",
                      u."triggeredByAlertId", u."triggeredByAlertEpisodeId",
                      u."triggeredByIncidentEpisodeId", u."onCallDutyPolicyEscalationRuleId",
                      u."onCallDutyPolicyExecutionLogTimelineId", u."onCallDutyPolicyExecutionLogId",
                      u."onCallDutyPolicyId",
                      COALESCE(e."pageAgainNumber", 0) AS "pageAgainNumber",
                      e."acknowledgedAt" AS "runAcknowledgedAt",
                      e."triggeredByUserId", e."triggeredByWorkflowId",
                      COALESCE(e."isObserverPage", FALSE) AS "isObserverPage",
                      e."testPageRecordKind", e."testPageSeverityId"
               FROM "UserOnCallLog" u
               LEFT JOIN "OnCallDutyPolicyExecutionLog" e
                 ON e."_id" = u."onCallDutyPolicyExecutionLogId" AND e."deletedAt" IS NULL
               WHERE u."deletedAt" IS NULL
                 AND u."status" IN ('Executing', 'Already Paged')
                 AND ($1::uuid IS NULL OR u."_id" > $1)
               ORDER BY u."_id" ASC
               LIMIT $2"#,
        )
        .bind(after_id)
        .bind(PAGE_SIZE)
        .fetch_all(deps.pool)
        .await
        .map_err(|e| DomainError::ServiceUnavailable(e.to_string()))?;

        if rows.is_empty() {
            break;
        }

        for row in &rows {
            let log_id: Uuid = row
                .try_get("_id")
                .map_err(|e| DomainError::ServiceUnavailable(e.to_string()))?;
            after_id = Some(log_id);
            if has_passed() {
                break;
            }
            process_single_user_on_call_log(&deps, row, log_id, now, &mut report).await;
        }

        if i64::try_from(rows.len()).unwrap_or(0) < PAGE_SIZE {
            break;
        }
    }

    Ok(report)
}

/// Typed state carried across the steps of [`process_single_user_on_call_log`].
struct PendingLogCtx {
    log_id: Uuid,
    failure_key: String,
    now: DateTime<Utc>,
    project_id: Uuid,
    user_id: Uuid,
    created_at: DateTime<Utc>,
    status_str: String,
    merged_into_id: Option<Uuid>,
    exec_log_id: Uuid,
    exec_tl_id: Uuid,
    policy_id: Option<Uuid>,
    esc_rule_id: Option<Uuid>,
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
    fn from_row(row: &sqlx::postgres::PgRow, log_id: Uuid, now: DateTime<Utc>) -> Option<Self> {
        let project_id = row.try_get::<Uuid, _>("projectId").ok()?;
        let user_id = row.try_get::<Uuid, _>("userId").ok()?;
        let created_at = row.try_get::<DateTime<Utc>, _>("createdAt").ok()?;
        let exec_log_id: Uuid = row.try_get("onCallDutyPolicyExecutionLogId").ok()?;
        let exec_tl_id: Uuid = row.try_get("onCallDutyPolicyExecutionLogTimelineId").ok()?;
        let raw_executed: Option<Value> = row.try_get("executedNotificationRules").ok().flatten();
        Some(Self {
            log_id,
            failure_key: failure_key(log_id),
            now,
            project_id,
            user_id,
            created_at,
            status_str: row.try_get("status").unwrap_or_default(),
            merged_into_id: row.try_get("mergedIntoUserOnCallLogId").ok().flatten(),
            exec_log_id,
            exec_tl_id,
            policy_id: row.try_get("onCallDutyPolicyId").ok().flatten(),
            esc_rule_id: row
                .try_get("onCallDutyPolicyEscalationRuleId")
                .ok()
                .flatten(),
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

    fn ends_only_by_answer(&self) -> bool {
        self.page_again_number > 0
            || self.is_observer_page
            || (self.triggered_by_user_id.is_some() && self.triggered_by_workflow_id.is_none())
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
            event_type: self.event_type.clone(),
            incident_id: self.incident_id,
            alert_id: self.alert_id,
            incident_episode_id: self.incident_episode_id,
            alert_episode_id: self.alert_episode_id,
            is_test_page: self.test_page_kind.is_some()
                || self.event_type.eq_ignore_ascii_case("Test Page"),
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

async fn complete_pending_log(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    message: &str,
    clear_backoff: bool,
    report: &mut UserOnCallPendingReport,
) {
    if update_user_on_call_log_status(deps, ctx.log_id, UserOnCallPageStatus::Completed, message)
        .await
        .is_ok()
    {
        report.completed = report.completed.saturating_add(1);
        if clear_backoff {
            let _ = deps.cache.delete(&ctx.failure_key).await;
        }
    }
}

async fn is_in_retry_backoff(
    deps: &UserOnCallPendingDeps<'_>,
    failure_key: &str,
    now: DateTime<Utc>,
) -> bool {
    if let Ok(Some(raw_fail)) = deps.cache.get(failure_key).await {
        if let Ok(fail_rec) = serde_json::from_str::<LogFailureBackoff>(&raw_fail) {
            if now.timestamp_millis() < fail_rec.retry_at - 30_000 {
                return true;
            }
        }
    }
    false
}

/// Steps 3 & 4: verify accepted project membership and short-circuit test pages.
/// Returns `true` when processing should continue.
async fn check_membership_and_test_page(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    report: &mut UserOnCallPendingReport,
) -> bool {
    // 3. Project membership check (`TeamMember.hasAcceptedInvitation = TRUE`).
    //    NEVER treat a transient DB error as "removed from project" (`#14414` Finding 4c).
    let is_member: bool = match sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "TeamMember"
               WHERE "projectId" = $1 AND "userId" = $2
                 AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
           )"#,
    )
    .bind(ctx.project_id)
    .bind(ctx.user_id)
    .fetch_one(deps.pool)
    .await
    {
        Ok(flag) => flag,
        Err(err) => {
            record_transient_failure(deps, ctx.log_id, ctx.now, &err.to_string(), report).await;
            return false;
        }
    };
    if !is_member {
        complete_pending_log(
            deps,
            ctx,
            "Execution stopped because this user is no longer a member of the project.",
            true,
            report,
        )
        .await;
        return false;
    }

    // 4. Test page check.
    let is_test_page =
        ctx.event_type.eq_ignore_ascii_case("Test Page") || ctx.test_page_kind.is_some();
    if is_test_page {
        complete_pending_log(
            deps,
            ctx,
            "Test page notification rules executed.",
            true,
            report,
        )
        .await;
        return false;
    }

    true
}

/// Step 5: confirm the target record exists and is still active for this page.
async fn resolve_active_record(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    report: &mut UserOnCallPendingReport,
) -> Option<(PendingRecordKind, Uuid)> {
    let Some((record_kind, record_id)) = ctx.record_ref() else {
        complete_pending_log(
            deps,
            ctx,
            "Execution completed because this page names no incident, alert or episode.",
            false,
            report,
        )
        .await;
        return None;
    };

    let lifecycle = match read_record_lifecycle_state(
        deps.pool,
        ctx.project_id,
        record_kind,
        record_id,
    )
    .await
    {
        Ok(st) => st,
        Err(err) => {
            record_transient_failure(deps, ctx.log_id, ctx.now, &err.to_string(), report).await;
            return None;
        }
    };

    let ends_only_by_answer = ctx.ends_only_by_answer();
    match lifecycle {
        RecordLifecycleState::Deleted => {
            let msg = format!(
                "Execution completed because {} is deleted.",
                record_kind.noun()
            );
            complete_pending_log(deps, ctx, &msg, true, report).await;
            None
        }
        RecordLifecycleState::Resolved => {
            let msg = format!(
                "Execution completed because {} is already resolved.",
                record_kind.noun()
            );
            complete_pending_log(deps, ctx, &msg, true, report).await;
            None
        }
        RecordLifecycleState::Acknowledged => {
            if !ends_only_by_answer || ctx.run_acknowledged_at.is_some() {
                let msg = format!(
                    "Execution completed because {} is already acknowledged.",
                    record_kind.noun()
                );
                complete_pending_log(deps, ctx, &msg, true, report).await;
                return None;
            }
            Some((record_kind, record_id))
        }
        RecordLifecycleState::Open => {
            if ends_only_by_answer && ctx.run_acknowledged_at.is_some() {
                complete_pending_log(
                    deps,
                    ctx,
                    "Execution completed because this page is already acknowledged.",
                    true,
                    report,
                )
                .await;
                return None;
            }
            Some((record_kind, record_id))
        }
    }
}

/// Step 6: resolve `Already Paged` merged pages via `evaluate_merged_page_standing`.
/// Returns `true` when this log should proceed to rule evaluation.
async fn resolve_already_paged_merge(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &mut PendingLogCtx,
    record_id: Uuid,
    report: &mut UserOnCallPendingReport,
) -> bool {
    if ctx.status_str != UserOnCallPageStatus::AlreadyPaged.as_str() {
        return true;
    }

    let cover_record = match ctx.merged_into_id {
        Some(cover_id) => load_cover_page_record(deps.pool, cover_id, record_id).await,
        None => None,
    };
    let reading = evaluate_merged_page_standing(cover_record.as_ref(), ctx.policy_id.is_none());
    match reading.standing {
        OnCallMergedPageStanding::Waits => {
            report.skipped = report.skipped.saturating_add(1);
            false
        }
        OnCallMergedPageStanding::Answered => {
            let ack_at = reading.acknowledged_at.unwrap_or(ctx.now);
            if let Err(err) = sqlx::query(
                r#"UPDATE "UserOnCallLog"
                   SET "status" = $2,
                       "statusMessage" = 'Acknowledged via covering on-call page.',
                       "acknowledgedAt" = COALESCE("acknowledgedAt", $3),
                       "acknowledgedByUserId" = COALESCE("acknowledgedByUserId", "userId"),
                       "version" = "version" + 1,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(ctx.log_id)
            .bind(UserOnCallPageStatus::Completed.as_str())
            .bind(ack_at)
            .execute(deps.pool)
            .await
            {
                tracing::error!(
                    log_id = %ctx.log_id,
                    error = %err,
                    "Failed marking merged UserOnCallLog as acknowledged"
                );
                report.failed = report.failed.saturating_add(1);
                return false;
            }
            let acknowledged: Result<Option<Option<String>>, sqlx::Error> = sqlx::query_scalar(
                r#"UPDATE "OnCallDutyPolicyExecutionLogTimeline" AS t
                   SET "status" = 'Successfully Acknowledged',
                       "acknowledgedAt" = COALESCE(t."acknowledgedAt", $2),
                       "isAcknowledged" = TRUE,
                       "version" = t."version" + 1,
                       "updatedAt" = NOW()
                   FROM (SELECT "_id", "status" FROM "OnCallDutyPolicyExecutionLogTimeline"
                         WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE) AS before
                   WHERE t."_id" = before."_id"
                   RETURNING before."status""#,
            )
            .bind(ctx.exec_tl_id)
            .bind(ack_at)
            .fetch_optional(deps.pool)
            .await;
            if let (Ok(Some(before)), Some(feed)) = (&acknowledged, deps.dispatcher.paging_feed()) {
                feed.step_status_written(
                    ctx.exec_tl_id,
                    Some(before.as_deref().unwrap_or_default()),
                )
                .await;
            }
            if let Err(err) = acknowledged {
                tracing::error!(
                    log_id = %ctx.log_id,
                    timeline_id = %ctx.exec_tl_id,
                    error = %err,
                    "Failed marking execution log timeline as acknowledged for merged page"
                );
                report.failed = report.failed.saturating_add(1);
                return false;
            }
            report.merged_settled = report.merged_settled.saturating_add(1);
            let _ = deps.cache.delete(&ctx.failure_key).await;
            false
        }
        OnCallMergedPageStanding::TakesOver => {
            for (k, ms) in reading.claims_to_import {
                let iso = DateTime::from_timestamp_millis(ms)
                    .unwrap_or(ctx.now)
                    .to_rfc3339();
                ctx.executed_map.entry(k).or_insert(iso);
            }
            let merged_json: Value = Value::Object(
                ctx.executed_map
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                    .collect(),
            );
            let take_over_msg = reading
                .take_over_message
                .unwrap_or_else(|| "Covering page ended; paging now.".to_string());
            if let Err(err) = sqlx::query(
                r#"UPDATE "UserOnCallLog"
                   SET "status" = $2,
                       "statusMessage" = $3,
                       "executedNotificationRules" = $4,
                       "mergedIntoUserOnCallLogId" = NULL,
                       "version" = "version" + 1,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(ctx.log_id)
            .bind(UserOnCallPageStatus::Executing.as_str())
            .bind(&take_over_msg)
            .bind(&merged_json)
            .execute(deps.pool)
            .await
            {
                tracing::error!(
                    log_id = %ctx.log_id,
                    error = %err,
                    "Failed transitioning merged UserOnCallLog to Executing on takeover"
                );
                report.failed = report.failed.saturating_add(1);
                return false;
            }
            let taken_over: Result<Option<Option<String>>, sqlx::Error> = sqlx::query_scalar(
                r#"UPDATE "OnCallDutyPolicyExecutionLogTimeline" AS t
                   SET "status" = $2,
                       "statusMessage" = $3,
                       "version" = t."version" + 1,
                       "updatedAt" = NOW()
                   FROM (SELECT "_id", "status" FROM "OnCallDutyPolicyExecutionLogTimeline"
                         WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE) AS before
                   WHERE t."_id" = before."_id"
                   RETURNING before."status""#,
            )
            .bind(ctx.exec_tl_id)
            .bind(UserOnCallPageStatus::Executing.as_str())
            .bind(&take_over_msg)
            .fetch_optional(deps.pool)
            .await;
            if let (Ok(Some(before)), Some(feed)) = (&taken_over, deps.dispatcher.paging_feed()) {
                feed.step_status_written(
                    ctx.exec_tl_id,
                    Some(before.as_deref().unwrap_or_default()),
                )
                .await;
            }
            if let Err(err) = taken_over {
                tracing::error!(
                    log_id = %ctx.log_id,
                    timeline_id = %ctx.exec_tl_id,
                    error = %err,
                    "Failed transitioning execution log timeline to Executing on takeover"
                );
                report.failed = report.failed.saturating_add(1);
                return false;
            }
            report.merged_settled = report.merged_settled.saturating_add(1);
            true
        }
    }
}

/// Step 7: load matching `UserNotificationRule` rows (NULL-safe `isOptOut`).
async fn load_matching_pending_rules(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    dispatch: &RuleDispatchContext<'_>,
    report: &mut UserOnCallPendingReport,
) -> Option<Vec<PendingRuleRow>> {
    let all_rules: Vec<PendingRuleRow> = match sqlx::query_as(
        r#"SELECT "_id", "notifyAfterMinutes", COALESCE("repeatEveryMinutes", 0),
                  "incidentSeverityId", "alertSeverityId",
                  "userEmailId", "userSmsId", "userCallId", "userPushId",
                  "userWhatsAppId", "userTelegramId", "userSlackId",
                  "userMicrosoftTeamsId", "userMattermostId",
                  "userWebhookId", "customNotificationChannelId"
           FROM "UserNotificationRule"
           WHERE "projectId" = $1
             AND "userId" = $2
             AND "ruleType" = $3
             AND ("isOptOut" IS NULL OR "isOptOut" = FALSE)
             AND "deletedAt" IS NULL
           ORDER BY "notifyAfterMinutes" ASC, "createdAt" ASC"#,
    )
    .bind(ctx.project_id)
    .bind(ctx.user_id)
    .bind(dispatch.rule_type)
    .fetch_all(deps.pool)
    .await
    {
        Ok(r) => r,
        Err(err) => {
            record_transient_failure(deps, ctx.log_id, ctx.now, &err.to_string(), report).await;
            return None;
        }
    };

    Some(
        all_rules
            .into_iter()
            .filter(|r| {
                let rule_sev = if dispatch.is_incident_sev { r.3 } else { r.4 };
                match (dispatch.severity_id, rule_sev) {
                    (Some(wanted), Some(actual)) => wanted == actual,
                    _ => true,
                }
            })
            .collect(),
    )
}

/// Step 8: zero-rule fallback re-entry when no rules matched and nothing executed yet.
async fn run_zero_rule_fallback(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    dispatch: &RuleDispatchContext<'_>,
    executed_keys: &mut HashSet<String>,
    report: &mut UserOnCallPendingReport,
) {
    // Scope opt-out check strictly to this record's severity (`#14414` Finding 4e) so
    // opting out of a low severity never suppresses paging for a higher severity!
    let sev_col = if dispatch.is_incident_sev {
        "incidentSeverityId"
    } else {
        "alertSeverityId"
    };
    let opted_out: bool = match dispatch.severity_id {
        Some(sev_id) => sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "UserNotificationRule"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "ruleType" = $3
                     AND "{sev_col}" = $4
                     AND "isOptOut" = TRUE AND "deletedAt" IS NULL
               )"#
        )))
        .bind(ctx.project_id)
        .bind(ctx.user_id)
        .bind(dispatch.rule_type)
        .bind(sev_id)
        .fetch_one(deps.pool)
        .await
        .unwrap_or(false),
        None => sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "UserNotificationRule"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "ruleType" = $3
                     AND "isOptOut" = TRUE AND "deletedAt" IS NULL
               )"#,
        )
        .bind(ctx.project_id)
        .bind(ctx.user_id)
        .bind(dispatch.rule_type)
        .fetch_one(deps.pool)
        .await
        .unwrap_or(false),
    };

    if opted_out {
        if let Err(err) = sqlx::query(
            r#"UPDATE "UserOnCallLog"
               SET "status" = $2,
                   "statusMessage" = 'User opted out of notifications for this severity.',
                   "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(ctx.log_id)
        .bind(UserOnCallPageStatus::Completed.as_str())
        .execute(deps.pool)
        .await
        {
            tracing::error!(
                log_id = %ctx.log_id,
                error = %err,
                "Failed marking opted-out UserOnCallLog as Completed"
            );
            report.failed = report.failed.saturating_add(1);
            return;
        }
        let skipped: Result<Option<Option<String>>, sqlx::Error> = sqlx::query_scalar(
            r#"UPDATE "OnCallDutyPolicyExecutionLogTimeline" AS t
               SET "status" = 'Skipped',
                   "statusMessage" = 'User opted out of notifications for this severity.',
                   "version" = t."version" + 1,
                   "updatedAt" = NOW()
               FROM (SELECT "_id", "status" FROM "OnCallDutyPolicyExecutionLogTimeline"
                     WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE) AS before
               WHERE t."_id" = before."_id"
               RETURNING before."status""#,
        )
        .bind(ctx.exec_tl_id)
        .fetch_optional(deps.pool)
        .await;
        if let (Ok(Some(before)), Some(feed)) = (&skipped, deps.dispatcher.paging_feed()) {
            feed.step_status_written(ctx.exec_tl_id, Some(before.as_deref().unwrap_or_default()))
                .await;
        }
        if let Err(err) = skipped {
            tracing::error!(
                log_id = %ctx.log_id,
                timeline_id = %ctx.exec_tl_id,
                error = %err,
                "Failed marking opted-out execution log timeline as Skipped"
            );
            report.failed = report.failed.saturating_add(1);
            return;
        }
        report.completed = report.completed.saturating_add(1);
        let _ = deps.cache.delete(&ctx.failure_key).await;
        return;
    }

    let disable_fallback: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("disableOnCallNotificationFallback", FALSE)
           FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(ctx.project_id)
    .fetch_optional(deps.pool)
    .await
    .ok()
    .flatten()
    .unwrap_or(false);

    if disable_fallback {
        if let Err(err) = update_user_on_call_log_status(
            deps,
            ctx.log_id,
            UserOnCallPageStatus::Error,
            "No notification rules found for this user.",
        )
        .await
        {
            tracing::error!(
                log_id = %ctx.log_id,
                error = %err,
                "Failed to mark UserOnCallLog Error when fallback is disabled"
            );
        }
        report.failed = report.failed.saturating_add(1);
        let _ = deps.cache.delete(&ctx.failure_key).await;
        return;
    }

    let claimed_at_iso = ctx.now.to_rfc3339();
    let in_flight = OnCallRuleClaimInFlight {
        claim_key: FALLBACK_CLAIM_KEY.to_string(),
        rule_id: String::new(),
        claimed_at_ms: ctx.now.timestamp_millis(),
        owed: false,
    };
    if let Ok(serialized) = serde_json::to_string(&in_flight) {
        let _ = deps
            .cache
            .set(
                &in_flight_claim_key(ctx.log_id),
                serialized,
                Duration::from_secs(ON_CALL_RULE_CLAIM_CACHE_TTL_SECS),
            )
            .await;
    }
    match atomic_claim_notification_rule(deps.pool, ctx.log_id, FALLBACK_CLAIM_KEY, &claimed_at_iso)
        .await
    {
        Ok(true) => {
            match deps
                .dispatcher
                .execute_rule_delivery_for_pending_log(
                    dispatch.page,
                    None,
                    &[],
                    0,
                    true,
                    dispatch.message,
                )
                .await
            {
                Ok(sent) => {
                    let _ = deps.cache.delete(&in_flight_claim_key(ctx.log_id)).await;
                    executed_keys.insert(FALLBACK_CLAIM_KEY.to_string());
                    if sent {
                        report.rules_dispatched = report.rules_dispatched.saturating_add(1);
                        match update_user_on_call_log_status(
                            deps,
                            ctx.log_id,
                            UserOnCallPageStatus::Completed,
                            "Fallback notification sent.",
                        )
                        .await
                        {
                            Ok(()) => {
                                report.completed = report.completed.saturating_add(1);
                            }
                            Err(err) => {
                                tracing::error!(
                                    log_id = %ctx.log_id,
                                    error = %err,
                                    "Failed to mark UserOnCallLog Completed after fallback delivery"
                                );
                                report.failed = report.failed.saturating_add(1);
                            }
                        }
                    } else {
                        if let Err(err) = update_user_on_call_log_status(
                            deps,
                            ctx.log_id,
                            UserOnCallPageStatus::Error,
                            "No verified notification methods available for fallback.",
                        )
                        .await
                        {
                            tracing::error!(
                                log_id = %ctx.log_id,
                                error = %err,
                                "Failed to mark UserOnCallLog Error after empty fallback"
                            );
                        }
                        report.failed = report.failed.saturating_add(1);
                    }
                    let _ = deps.cache.delete(&ctx.failure_key).await;
                }
                Err(err) => {
                    give_back_claim(
                        deps,
                        ctx.log_id,
                        FALLBACK_CLAIM_KEY,
                        "",
                        ctx.now.timestamp_millis(),
                        &claimed_at_iso,
                    )
                    .await;
                    record_transient_failure(deps, ctx.log_id, ctx.now, &err.to_string(), report)
                        .await;
                }
            }
        }
        Ok(false) => {
            let _ = deps.cache.delete(&in_flight_claim_key(ctx.log_id)).await;
        }
        Err(err) => {
            let _ = deps.cache.delete(&in_flight_claim_key(ctx.log_id)).await;
            record_transient_failure(deps, ctx.log_id, ctx.now, &err.to_string(), report).await;
        }
    }
}

/// Step 9: dispatch due notification rules & repeats, record check timing, and mark completed.
async fn dispatch_due_rules_and_finalize(
    deps: &UserOnCallPendingDeps<'_>,
    ctx: &PendingLogCtx,
    dispatch: &RuleDispatchContext<'_>,
    rules: &[PendingRuleRow],
    executed_keys: &mut HashSet<String>,
    report: &mut UserOnCallPendingReport,
) {
    let minutes_since_start =
        u32::try_from((ctx.now - ctx.created_at).num_minutes().max(0)).unwrap_or(0);
    let mut is_all_executed = true;
    let mut dispatched_any = false;
    let log_id_str = ctx.log_id.to_string();
    let mut rules_checked_at_loaded: Option<Option<DateTime<Utc>>> = None;

    for rule in rules {
        let rule_id = rule.0;
        let rule_id_str = rule_id.to_string();
        let notify_after = u32::try_from(rule.1.max(0)).unwrap_or(0);
        let repeat_every = u32::try_from(rule.2.max(0)).unwrap_or(0);

        if is_rule_fully_executed(executed_keys, &rule_id_str, repeat_every) {
            continue;
        }
        is_all_executed = false;

        let Some(exec_num) = get_due_rule_execution(
            executed_keys,
            &rule_id_str,
            notify_after,
            repeat_every,
            i64::from(minutes_since_start),
            false,
        ) else {
            continue;
        };

        // Compute when this rule delivery came due (`OnCallRulesTick.getScheduledSend`) BEFORE
        // inserting its claim into `executed_keys`, so a coalesced repeat is timed from the first
        // missed repeat (`get_first_owed_rule_execution`).
        let rules_checked_at = match rules_checked_at_loaded {
            Some(cached) => cached,
            None => {
                let read = timing::read_rules_checked_at(deps.cache, &log_id_str).await;
                rules_checked_at_loaded = Some(read);
                read
            }
        };
        let owed_exec = get_first_owed_rule_execution(executed_keys, &rule_id_str, exec_num);
        let owed_after_minutes =
            get_rule_execution_due_after_minutes(notify_after, repeat_every, owed_exec);
        let scheduled_at = ctx.created_at + ChronoDuration::minutes(i64::from(owed_after_minutes));
        let scheduled_send = ScheduledSendMoment {
            due_at: timing::get_rule_delivery_due_at(scheduled_at, rules_checked_at, ctx.now),
            schedule: if exec_num > 0 {
                SendSchedule::Repeat
            } else {
                SendSchedule::RuleWait
            },
        };

        let claim_key = if exec_num == 0 {
            rule_id_str.clone()
        } else {
            get_repeat_claim_key(&rule_id_str, exec_num)
        };
        let claimed_at_iso = ctx.now.to_rfc3339();
        let in_flight = OnCallRuleClaimInFlight {
            claim_key: claim_key.clone(),
            rule_id: rule_id_str.clone(),
            claimed_at_ms: ctx.now.timestamp_millis(),
            owed: false,
        };
        if let Ok(serialized) = serde_json::to_string(&in_flight) {
            let _ = deps
                .cache
                .set(
                    &in_flight_claim_key(ctx.log_id),
                    serialized,
                    Duration::from_secs(ON_CALL_RULE_CLAIM_CACHE_TTL_SECS),
                )
                .await;
        }

        let won_claim = match atomic_claim_notification_rule(
            deps.pool,
            ctx.log_id,
            &claim_key,
            &claimed_at_iso,
        )
        .await
        {
            Ok(won) => won,
            Err(err) => {
                let _ = deps.cache.delete(&in_flight_claim_key(ctx.log_id)).await;
                record_transient_failure(deps, ctx.log_id, ctx.now, &err.to_string(), report).await;
                return;
            }
        };

        if !won_claim {
            let _ = deps.cache.delete(&in_flight_claim_key(ctx.log_id)).await;
            executed_keys.insert(claim_key);
            continue;
        }

        let method_ids: Vec<(DispatchChannel, Uuid)> = [
            (DispatchChannel::Email, rule.5),
            (DispatchChannel::Sms, rule.6),
            (DispatchChannel::Call, rule.7),
            (DispatchChannel::Push, rule.8),
            (DispatchChannel::WhatsApp, rule.9),
            (DispatchChannel::Telegram, rule.10),
            (DispatchChannel::Slack, rule.11),
            (DispatchChannel::MicrosoftTeams, rule.12),
            (DispatchChannel::Mattermost, rule.13),
            (DispatchChannel::Webhook, rule.14),
            (DispatchChannel::CustomChannel, rule.15),
        ]
        .into_iter()
        .filter_map(|(ch, id_opt)| id_opt.map(|id| (ch, id)))
        .collect();

        match timing::run_as_scheduled_send(
            scheduled_send,
            deps.dispatcher.execute_rule_delivery_for_pending_log(
                dispatch.page,
                Some(rule_id),
                &method_ids,
                exec_num,
                false,
                dispatch.message,
            ),
        )
        .await
        {
            Ok(_) => {
                let _ = deps.cache.delete(&in_flight_claim_key(ctx.log_id)).await;
                executed_keys.insert(claim_key);
                dispatched_any = true;
            }
            Err(err) => {
                give_back_claim(
                    deps,
                    ctx.log_id,
                    &claim_key,
                    &rule_id_str,
                    ctx.now.timestamp_millis(),
                    &claimed_at_iso,
                )
                .await;
                record_transient_failure(deps, ctx.log_id, ctx.now, &err.to_string(), report).await;
                return;
            }
        }
    }

    // Record when this tick finished checking the log's rules (`OnCallRulesTick.finish`) so a
    // rule added or modified before the next tick is timed from this check rather than reading as
    // platform lateness. A log that was already done is not ticked again.
    if !is_all_executed {
        timing::remember_rules_checked_at(deps.cache, &log_id_str, ctx.now).await;
    }

    if dispatched_any {
        report.rules_dispatched = report.rules_dispatched.saturating_add(1);
    }

    // Re-check whether all rules are now fully executed after this tick's deliveries.
    let all_done_now = is_all_executed
        || rules.iter().all(|r| {
            let repeat_every = u32::try_from(r.2.max(0)).unwrap_or(0);
            is_rule_fully_executed(executed_keys, &r.0.to_string(), repeat_every)
        });

    if all_done_now && !ctx.waits_for_claim_in_flight {
        complete_pending_log(deps, ctx, "All notification rules executed.", false, report).await;
    } else if !dispatched_any {
        report.skipped = report.skipped.saturating_add(1);
    }
    let _ = deps.cache.delete(&ctx.failure_key).await;
}

async fn process_single_user_on_call_log(
    deps: &UserOnCallPendingDeps<'_>,
    row: &sqlx::postgres::PgRow,
    log_id: Uuid,
    now: DateTime<Utc>,
    report: &mut UserOnCallPendingReport,
) {
    // 1. Retry backoff check.
    let fk = failure_key(log_id);
    if is_in_retry_backoff(deps, &fk, now).await {
        report.skipped = report.skipped.saturating_add(1);
        return;
    }

    let Some(mut ctx) = PendingLogCtx::from_row(row, log_id, now) else {
        return;
    };

    // 2. Settle any stale Valkey in-flight claim.
    match settle_in_flight_claim(deps, log_id, &ctx.executed_map, now).await {
        InFlightSettlement::NotYet => {
            ctx.waits_for_claim_in_flight = true;
        }
        InFlightSettlement::GivenBack(key) => {
            ctx.executed_map.remove(&key);
            report.claims_recovered = report.claims_recovered.saturating_add(1);
        }
        InFlightSettlement::None | InFlightSettlement::Settled => {}
    }

    // 3–4. Project membership & test page checks.
    if !check_membership_and_test_page(deps, &ctx, report).await {
        return;
    }

    // 5. Record existence & lifecycle state check.
    let Some((record_kind, record_id)) = resolve_active_record(deps, &ctx, report).await else {
        return;
    };

    // 6. `Already Paged` merge resolution.
    if !resolve_already_paged_merge(deps, &mut ctx, record_id, report).await {
        return;
    }

    let page = ctx.to_loaded_page_row();
    let (record_title, severity_id, is_incident_sev) =
        load_record_title_and_severity(deps.pool, &page).await;
    let message = record_title.unwrap_or_else(|| format!("On-call {}", record_kind.noun()));
    let rule_type = rule_type_for_record(&page);
    let dispatch = RuleDispatchContext {
        page: &page,
        rule_type,
        severity_id,
        is_incident_sev,
        message: &message,
    };

    // 7. Load matching `UserNotificationRule` rows.
    let Some(rules) = load_matching_pending_rules(deps, &ctx, &dispatch, report).await else {
        return;
    };

    let mut executed_keys: HashSet<String> = ctx.executed_map.keys().cloned().collect();

    // 8. Zero-rule fallback re-entry when no rules matched and nothing executed yet.
    if rules.is_empty() && executed_keys.is_empty() && !ctx.waits_for_claim_in_flight {
        run_zero_rule_fallback(deps, &ctx, &dispatch, &mut executed_keys, report).await;
        return;
    }

    // 9. Due rule & push-only repeat loop.
    dispatch_due_rules_and_finalize(deps, &ctx, &dispatch, &rules, &mut executed_keys, report)
        .await;
}

async fn give_back_claim(
    deps: &UserOnCallPendingDeps<'_>,
    log_id: Uuid,
    claim_key: &str,
    rule_id: &str,
    claimed_at_ms: i64,
    claimed_at_iso: &str,
) {
    let owed = OnCallRuleClaimInFlight {
        claim_key: claim_key.to_string(),
        rule_id: rule_id.to_string(),
        claimed_at_ms,
        owed: true,
    };
    if let Ok(serialized) = serde_json::to_string(&owed) {
        let _ = deps
            .cache
            .set(
                &in_flight_claim_key(log_id),
                serialized,
                Duration::from_secs(ON_CALL_RULE_CLAIM_CACHE_TTL_SECS),
            )
            .await;
    }
    if let Ok(true) =
        atomic_release_notification_rule_claim(deps.pool, log_id, claim_key, claimed_at_iso).await
    {
        let _ = deps.cache.delete(&in_flight_claim_key(log_id)).await;
    }
}

async fn record_transient_failure(
    deps: &UserOnCallPendingDeps<'_>,
    log_id: Uuid,
    now: DateTime<Utc>,
    err_msg: &str,
    report: &mut UserOnCallPendingReport,
) {
    let fk = failure_key(log_id);
    let prev = deps
        .cache
        .get(&fk)
        .await
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<LogFailureBackoff>(&s).ok());
    let tries = prev
        .as_ref()
        .map_or(1, |p| p.failed_tries.saturating_add(1));
    if tries >= MAX_RETRY_TRIES {
        if let Err(err) = update_user_on_call_log_status(
            deps,
            log_id,
            UserOnCallPageStatus::Error,
            &format!("Notification rule execution failed after {tries} attempts: {err_msg}"),
        )
        .await
        {
            tracing::error!(
                log_id = %log_id,
                error = %err,
                "Failed to settle UserOnCallLog to Error after max retry tries"
            );
        }
        let _ = deps.cache.delete(&fk).await;
    } else {
        let retry_at = now.timestamp_millis() + backoff_minutes(tries) * 60_000;
        let rec = LogFailureBackoff {
            failed_tries: tries,
            first_failed_at: prev
                .as_ref()
                .map_or(now.timestamp_millis(), |p| p.first_failed_at),
            last_failed_at: now.timestamp_millis(),
            retry_at,
            last_error: err_msg.chars().take(300).collect(),
        };
        if let Ok(serialized) = serde_json::to_string(&rec) {
            let _ = deps.cache.set(&fk, serialized, FAILURE_BACKOFF_TTL).await;
        }
    }
    report.failed = report.failed.saturating_add(1);
}

async fn load_cover_page_record(
    pool: &PgPool,
    cover_log_id: Uuid,
    record_id: Uuid,
) -> Option<UserOnCallPageRecord> {
    let row = sqlx::query(
        r#"SELECT u."_id", u."userId", u."status", u."acknowledgedAt", u."createdAt",
                  u."executedNotificationRules", u."userNotificationEventType",
                  u."onCallDutyPolicyExecutionLogId",
                  e."status" AS "runStatus",
                  e."onCallDutyPolicyId",
                  p."name" AS "policyName",
                  e."triggeredByUserId",
                  e."triggeredByWorkflowId",
                  COALESCE(e."pageAgainNumber", 0) AS "pageAgainNumber",
                  COALESCE(e."isObserverPage", FALSE) AS "isObserverPage",
                  e."testPageRecordKind"
           FROM "UserOnCallLog" u
           LEFT JOIN "OnCallDutyPolicyExecutionLog" e
             ON e."_id" = u."onCallDutyPolicyExecutionLogId" AND e."deletedAt" IS NULL
           LEFT JOIN "OnCallDutyPolicy" p
             ON p."_id" = e."onCallDutyPolicyId" AND p."deletedAt" IS NULL
           WHERE u."_id" = $1 AND u."deletedAt" IS NULL"#,
    )
    .bind(cover_log_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()?;

    let id: Uuid = row.try_get("_id").ok()?;
    let user_id: Uuid = row.try_get("userId").ok()?;
    let status: String = row.try_get("status").ok()?;
    let acknowledged_at: Option<DateTime<Utc>> = row.try_get("acknowledgedAt").ok().flatten();
    let created_at: DateTime<Utc> = row.try_get("createdAt").ok()?;
    let raw_exec: Option<Value> = row.try_get("executedNotificationRules").ok().flatten();
    let event_type: String = row
        .try_get("userNotificationEventType")
        .unwrap_or_else(|_| "Incident Created".to_string());
    let exec_log_id: Uuid = row.try_get("onCallDutyPolicyExecutionLogId").ok()?;
    let run_status: String = row
        .try_get::<Option<String>, _>("runStatus")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Executing".to_string());
    let policy_id: Option<Uuid> = row.try_get("onCallDutyPolicyId").ok().flatten();
    let policy_name: Option<String> = row.try_get("policyName").ok().flatten();
    let trig_user: Option<Uuid> = row.try_get("triggeredByUserId").ok().flatten();
    let trig_wf: Option<Uuid> = row.try_get("triggeredByWorkflowId").ok().flatten();
    let page_again: i32 = row.try_get("pageAgainNumber").unwrap_or(0);
    let is_observer: bool = row.try_get("isObserverPage").unwrap_or(false);
    let test_kind: Option<String> = row.try_get("testPageRecordKind").ok().flatten();

    let parsed_event_type = if test_kind.is_some() || event_type.eq_ignore_ascii_case("Test Page") {
        UserNotificationEventType::Test
    } else {
        parse_event_type(&event_type)
    };

    Some(UserOnCallPageRecord {
        user_on_call_log_id: id.to_string(),
        user_id: user_id.to_string(),
        record_key: record_id.to_string(),
        status: parse_page_status(&status),
        run_status: parse_policy_run_status(&run_status),
        acknowledged_at,
        created_at,
        executed_claims: parse_executed_rules_timestamps(raw_exec.as_ref()),
        run: OnCallRunDescriptor {
            execution_log_id: exec_log_id.to_string(),
            event_type: parsed_event_type,
            policy_id: policy_id.map(|u| u.to_string()),
            policy_name,
            triggered_by_user_id: trig_user.map(|u| u.to_string()),
            triggered_by_user_name: None,
            triggered_by_workflow_id: trig_wf.map(|u| u.to_string()),
            triggered_by_workflow_name: None,
            page_again_number: u32::try_from(page_again.max(0)).unwrap_or(0),
            is_observer_page: is_observer,
        },
    })
}

/// How long a notification may say Sending before the stuck check settles it
/// (`STUCK_NOTIFICATION_AFTER_MINUTES`).
pub const STUCK_NOTIFICATION_AFTER_MINUTES: i64 = STUCK_TIMELINE_MINUTES;

/// How far back the check reads through the records' service: a notification written before is
/// settled straight to the table (`STUCK_NOTIFICATION_LOOK_BACK_HOURS`).
pub const STUCK_NOTIFICATION_LOOK_BACK_HOURS: i64 = 24;

/// The most notifications one run settles through the records' service
/// (`MAX_STUCK_NOTIFICATIONS_PER_RUN`).
pub const MAX_STUCK_NOTIFICATIONS_PER_RUN: i64 = 500;

/// How many notifications written before the look-back one statement settles
/// (`MAX_SETTLED_BEFORE_THE_CHECK_PER_STATEMENT`).
pub const MAX_SETTLED_BEFORE_THE_CHECK_PER_STATEMENT: i64 = 1000;

/// How many times a write reads the notification again when it changed under it
/// (`MAX_NOTIFICATION_WRITE_ATTEMPTS`).
const MAX_NOTIFICATION_WRITE_ATTEMPTS: usize = 3;

/// What settling the notifications of the look-back came to (`StuckNotificationCheckSummary`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StuckNotificationCheckSummary {
    /// Read as still Sending past the limit.
    pub found: u64,
    /// Written as not sent.
    pub settled: u64,
    /// Not written, as something else landed first: a result, an acknowledgement.
    pub moved_on: u64,
    /// Could not be read or written.
    pub failed: u64,
}

/// What settling the notifications written before the look-back came to
/// (`NotificationsSettledBeforeTheCheckSummary`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SettledBeforeTheCheckSummary {
    /// Read as still Sending, written before the look-back.
    pub found: u64,
    /// Written as not sent.
    pub settled: u64,
    /// How many statements it took.
    pub statements: u64,
}

/// What one run of the stuck check came to (`StuckNotificationCheckRunSummary`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StuckNotificationCheckRun {
    /// Written within the look-back: settled through the records' service.
    pub within_the_look_back: StuckNotificationCheckSummary,
    /// Written before it: settled straight to the table.
    pub before_the_look_back: SettledBeforeTheCheckSummary,
}

impl StuckNotificationCheckRun {
    /// Every notification the run settled.
    pub fn settled(&self) -> u64 {
        self.within_the_look_back
            .settled
            .saturating_add(self.before_the_look_back.settled)
    }
}

/// Writes `status` and `status_message` on the notification `id` while it still has one of
/// `from`, at the version read, through the records' service as OneUptime - so its hooks tell
/// the record's feed, the step's channel list and the run's chat message
/// (`writeNotificationStatusWhileStill`). Whether it was written: false when the notification
/// is gone, says something else, or kept changing under every try.
pub async fn write_notification_status_while_still(
    service: &PgService,
    id: Uuid,
    from: &[&str],
    status: &str,
    status_message: &str,
) -> Result<bool, DomainError> {
    let table = ou_db_pg::find_table("UserOnCallLogTimeline").ok_or_else(|| {
        DomainError::Internal("The schema has no table UserOnCallLogTimeline.".to_string())
    })?;
    let root = InteractionProps::root();
    let mut select = Map::new();
    for column in ["_id", "status", "version"] {
        select.insert(column.to_string(), Value::Bool(true));
    }
    let mut data = Map::new();
    data.insert("status".to_string(), json!(status));
    data.insert(
        "statusMessage".to_string(),
        json!(status_message.chars().take(500).collect::<String>()),
    );
    for _ in 0..MAX_NOTIFICATION_WRITE_ATTEMPTS {
        let Some(notification) = service
            .find_one_by_id(table, id, Some(&select), &root)
            .await
            .map_err(|e| DomainError::ServiceUnavailable(e.to_string()))?
        else {
            return Ok(false);
        };
        let Some(current) = notification.get("status").and_then(Value::as_str) else {
            return Ok(false);
        };
        if !from.contains(&current) {
            return Ok(false);
        }
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(id.to_string()));
        query.insert("status".to_string(), json!(current));
        if let Some(version) = notification.get("version").and_then(Value::as_i64) {
            query.insert("version".to_string(), json!(version));
        }
        let written = service
            .update_one_by(table, query, data.clone(), &root)
            .await
            .map_err(|e| DomainError::ServiceUnavailable(e.to_string()))?;
        if written > 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Settles the notifications still Sending fifteen minutes after they were written, within the
/// last day (`settleStuckNotifications`): the oldest first, at most 500 a run, each as Error
/// with the check's verdict - over Sending only, at the version read, so a result or an
/// acknowledgement landing meanwhile stays - through the records' service, whose hooks tell
/// the record's feed that the page could not be sent, the step's channel list and the run's
/// chat message. Never fails for one notification: it is logged and tried again by the next
/// run. A failure to read them fails.
pub async fn settle_stuck_notifications(
    service: &PgService,
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<StuckNotificationCheckSummary, DomainError> {
    let stuck_before = now - ChronoDuration::minutes(STUCK_NOTIFICATION_AFTER_MINUTES);
    let look_back_from = now - ChronoDuration::hours(STUCK_NOTIFICATION_LOOK_BACK_HOURS);
    let stuck: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "UserOnCallLogTimeline"
           WHERE "status" = 'Sending' AND "deletedAt" IS NULL
             AND "createdAt" >= $1 AND "createdAt" <= $2
           ORDER BY "createdAt" ASC
           LIMIT $3"#,
    )
    .bind(look_back_from)
    .bind(stuck_before)
    .bind(MAX_STUCK_NOTIFICATIONS_PER_RUN)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(e.to_string()))?;
    let mut summary = StuckNotificationCheckSummary {
        found: stuck.len() as u64,
        ..StuckNotificationCheckSummary::default()
    };
    for id in stuck {
        match write_notification_status_while_still(
            service,
            id,
            &["Sending"],
            "Error",
            STUCK_NOTIFICATION_STATUS_MESSAGE,
        )
        .await
        {
            Ok(true) => summary.settled += 1,
            Ok(false) => summary.moved_on += 1,
            Err(err) => {
                summary.failed += 1;
                tracing::error!(
                    "On-call notification {id}: could not settle it as not sent after {STUCK_NOTIFICATION_AFTER_MINUTES} minutes at Sending: {err}"
                );
            }
        }
    }
    if summary.found > 0 {
        tracing::info!(
            "Stuck on-call notifications: {} still Sending after {STUCK_NOTIFICATION_AFTER_MINUTES} minutes, {} settled as not sent, {} moved on meanwhile, {} failed.",
            summary.found,
            summary.settled,
            summary.moved_on,
            summary.failed
        );
    }
    Ok(summary)
}

/// Settles every notification still Sending that was written before the check's look-back
/// (`settleNotificationsStuckBeforeTheCheck`): Error with the check's verdict, the oldest
/// first, 1000 a statement, straight to the table with no hooks - their pages are long over,
/// and the hooks would tell the record's feed and edit the run's chat message about each of
/// them now. Over Sending only, in the same statement, with the version moved on. Idempotent.
pub async fn settle_notifications_stuck_before_the_check(
    pool: &PgPool,
    now: DateTime<Utc>,
    per_statement: i64,
) -> Result<SettledBeforeTheCheckSummary, DomainError> {
    let written_before = now - ChronoDuration::hours(STUCK_NOTIFICATION_LOOK_BACK_HOURS);
    let per_statement = per_statement.max(1);
    let mut summary = SettledBeforeTheCheckSummary::default();
    loop {
        let (found, settled): (i64, i64) = sqlx::query_as(
            r#"WITH "page" AS (
                   SELECT "_id" FROM "UserOnCallLogTimeline"
                   WHERE "status" = 'Sending' AND "deletedAt" IS NULL AND "createdAt" < $1
                   ORDER BY "createdAt" ASC
                   LIMIT $2
               ), "settled" AS (
                   UPDATE "UserOnCallLogTimeline" AS "notification"
                   SET "status" = 'Error', "statusMessage" = $3,
                       "version" = "notification"."version" + 1, "updatedAt" = now()
                   FROM "page"
                   WHERE "notification"."_id" = "page"."_id"
                     AND "notification"."status" = 'Sending'
                     AND "notification"."deletedAt" IS NULL
                     AND "notification"."createdAt" < $1
                   RETURNING "notification"."_id"
               )
               SELECT (SELECT COUNT(*) FROM "page"), (SELECT COUNT(*) FROM "settled")"#,
        )
        .bind(written_before)
        .bind(per_statement)
        .bind(STUCK_NOTIFICATION_STATUS_MESSAGE)
        .fetch_one(pool)
        .await
        .map_err(|e| DomainError::ServiceUnavailable(e.to_string()))?;
        summary.statements += 1;
        summary.found += u64::try_from(found).unwrap_or(0);
        summary.settled += u64::try_from(settled).unwrap_or(0);
        // A page that was not full was the last; one that settled none ends the walk.
        if found < per_statement || settled == 0 {
            break;
        }
    }
    if summary.found > 0 {
        tracing::info!(
            "On-call notifications still Sending more than {STUCK_NOTIFICATION_LOOK_BACK_HOURS} hours after they were written: {} found, {} settled as not sent.",
            summary.found,
            summary.settled
        );
    }
    Ok(summary)
}

/// One run of `UserOnCallLogTimeline:SettleStuckNotifications` (`runStuckNotificationCheck`):
/// the notifications still Sending past fifteen minutes written within the look-back, through
/// the records' service, then those written before it, straight to the table - both as of
/// `now`, so every notification still Sending fifteen minutes after it was written is settled
/// by one or the other. One failing never keeps the other from running: each is tried, a
/// failure is logged, and the run then fails with the first failure.
pub async fn run_stuck_notification_check(
    service: &PgService,
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<StuckNotificationCheckRun, DomainError> {
    let within = settle_stuck_notifications(service, pool, now).await;
    if let Err(err) = &within {
        tracing::error!(
            "Stuck on-call notifications: could not settle those written in the last {STUCK_NOTIFICATION_LOOK_BACK_HOURS} hours: {err}"
        );
    }
    let before = settle_notifications_stuck_before_the_check(
        pool,
        now,
        MAX_SETTLED_BEFORE_THE_CHECK_PER_STATEMENT,
    )
    .await;
    if let Err(err) = &before {
        tracing::error!(
            "Stuck on-call notifications: could not settle those written more than {STUCK_NOTIFICATION_LOOK_BACK_HOURS} hours ago: {err}"
        );
    }
    Ok(StuckNotificationCheckRun {
        within_the_look_back: within?,
        before_the_look_back: before?,
    })
}
