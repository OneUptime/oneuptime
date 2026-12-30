//! Production executors for the two on-call housekeeping jobs owned by
//! `ou-workers`:
//! - `OnCallDuty:DeleteOldTimeLogs`
//! - `OnCallDutySchedule:DeleteOldShiftReminderLogs`
//!
//! All 12 active on-call policy execution, paging, hold, schedule roster, shift
//! reminder, holiday calendar, and digest jobs are owned by
//! `ou_domain_incidents::register_executors` (`#14397` Finding 7). They are
//! deliberately NOT registered here so a process that forgets to wire
//! `ou-domain-incidents` refuses them with `NoRustExecutor` instead of silently
//! marking pending pages as completed without sending notifications.
//!
//! `UserOnCallLog:TimeoutStuckExecutions` lives in `executors::user_on_call_log`.

use crate::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use std::sync::Arc;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const SHIFT_REMINDER_MAX_BATCHES: usize = 50;
const TIME_LOG_RETENTION_DAYS: i64 = 200;
const TIME_LOG_DELETE_BATCH_SIZE: i64 = 100;
const SHIFT_REMINDER_LOG_RETENTION_DAYS: i64 = 30;

/// The 12 on-call jobs owned and registered exclusively by
/// `ou_domain_incidents::register_executors` (`#14397` Finding 7).
/// `ou-workers` does not ship fallback stubs for these jobs.
#[cfg(any(test, feature = "testkit"))]
pub const REPLACED_BY_DOMAIN_INCIDENTS: &[&str] = &[
    "OnCallDutyPolicy:BackfillNotificationRulesForNewSeverities",
    "OnCallDutyPolicy:WeeklyReadinessDigest",
    "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions",
    "OnCallDutyPolicyExecutionLog:PageAgainAfterAcknowledgementTimeout",
    "OnCallDutyPolicyExecutionLog:ReviewAiFirstResponderHolds",
    "OnCallDutyPolicyExecutionLog:TimeoutStuckExecutions",
    "OnCallDutySchedule:RefreshHandoffTime",
    "OnCallDutySchedule:RefreshHolidayCalendars",
    "OnCallDutySchedule:SendShiftReminders",
    "OnCallDutySchedule:TellLayerChanges",
    "UserOnCallLog:ExecutePendingExecutions",
    "UserOnCallLogTimeline:SettleStuckNotifications",
];

/// Registers the two on-call housekeeping jobs owned by `ou-workers`.
///
/// The 12 policy execution, paging, and schedule roster jobs in
/// [`REPLACED_BY_DOMAIN_INCIDENTS`] are registered by
/// `ou_domain_incidents::register_executors` in `ou-app`.
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(OnCallExecutor { deps: deps.clone() });
    registry.register_job("OnCallDuty:DeleteOldTimeLogs", Arc::clone(&executor));
    registry.register_job("OnCallDutySchedule:DeleteOldShiftReminderLogs", executor);
}

/// Executes the `ou-workers`-owned on-call housekeeping jobs.
#[derive(Debug, Clone)]
pub struct OnCallExecutor {
    deps: ExecutorDeps,
}

impl OnCallExecutor {
    /// Constructs a new [`OnCallExecutor`] backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for OnCallExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = match spec.name {
            "OnCallDuty:DeleteOldTimeLogs" => {
                delete_old_time_logs(&self.deps, &ctx.deadline).await?
            }
            "OnCallDutySchedule:DeleteOldShiftReminderLogs" => {
                delete_old_shift_reminder_logs(&self.deps, &ctx.deadline).await?
            }
            _ => {
                return Err(HandlerError::Failed(format!(
                    "OnCallExecutor received unexpected job {}",
                    spec.name
                )));
            }
        };

        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!("{}: processed {count} records", spec.name),
        })
    }
}

/// `OnCallDuty:DeleteOldTimeLogs` (`run_on_startup: true`): retains time logs
/// indefinitely on self-hosted installations (when `billing_enabled` is false),
/// and on billed installations deletes ended time logs whose
/// `endsAt <= now - 200 days` in batches of 100 matching Node's
/// `DeleteOldTimeLogs.ts` (`#14397` Finding 4). Open rows (`endsAt IS NULL`)
/// are never deleted.
async fn delete_old_time_logs(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() || !deps.billing_enabled {
        // Retain on-call time history on self-hosted installations where billing is not enabled.
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::days(TIME_LOG_RETENTION_DAYS);
    let mut total_deleted = 0u64;
    loop {
        if deadline.has_passed() {
            break;
        }
        let deleted: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"DELETE FROM "OnCallDutyPolicyTimeLog"
               WHERE "_id" IN (
                   SELECT "_id"
                   FROM "OnCallDutyPolicyTimeLog"
                   WHERE "endsAt" IS NOT NULL
                     AND "endsAt" <= $1
                   ORDER BY "_id" ASC
                   LIMIT $2
               )
               RETURNING "_id", "projectId""#,
        )
        .bind(cutoff)
        .bind(TIME_LOG_DELETE_BATCH_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;
        for (id, project_id) in &deleted {
            deps.service
                .announce_delete("OnCallDutyPolicyTimeLog", &[*id], *project_id)
                .await;
        }
        let n = deleted.len() as u64;
        total_deleted = total_deleted.saturating_add(n);
        if i64::try_from(n).unwrap_or(0) < TIME_LOG_DELETE_BATCH_SIZE {
            break;
        }
    }
    Ok(total_deleted)
}

/// Deletes `UserOnCallShiftReminderLog` entries older than 30 days in bounded batches.
async fn delete_old_shift_reminder_logs(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::days(SHIFT_REMINDER_LOG_RETENTION_DAYS);
    let mut total_deleted = 0u64;
    for _ in 0..SHIFT_REMINDER_MAX_BATCHES {
        if deadline.has_passed() {
            break;
        }
        let res = sqlx::query(
            r#"DELETE FROM "UserOnCallShiftReminderLog"
               WHERE "_id" IN (
                   SELECT "_id"
                   FROM "UserOnCallShiftReminderLog"
                   WHERE "createdAt" < $1
                   ORDER BY "_id" ASC
                   LIMIT $2
               )"#,
        )
        .bind(cutoff)
        .bind(BATCH_LIMIT)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        let n = res.rows_affected();
        total_deleted = total_deleted.saturating_add(n);
        if i64::try_from(n).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }
    Ok(total_deleted)
}
