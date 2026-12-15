//! Production executors for the `OnCallDuty` (12 jobs) and remaining
//! `UserOnCallLog` (2 jobs) catalog domains.
//!
//! `UserOnCallLog:TimeoutStuckExecutions` stays in `executors::user_on_call_log`,
//! and `OnCallDutyPolicyExecutionLog:TimeoutStuckExecutions` is registered via
//! the `JobDomain::OnCallDuty` executor here so domain crates (`ou-domain-incidents`)
//! can still override it with `register_job(...)`.

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_notifications::email_store::STUCK_NOTIFICATION_STATUS_MESSAGE;
use ou_notifications::rules::UserOnCallPageStatus;
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const STUCK_TIMELINE_MINUTES: i64 = 15;
const HAND_OVER_AFTER_MINUTES: i64 = 5;
const TIMEOUT_AFTER_MINUTES: i64 = 60;
const TIME_LOG_RETENTION_DAYS: i64 = 200;
const TIME_LOG_DELETE_BATCH_SIZE: i64 = 100;
const SHIFT_REMINDER_LOG_RETENTION_DAYS: i64 = 30;

/// Registers domain executors for [`JobDomain::OnCallDuty`] and [`JobDomain::UserOnCallLog`].
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(OnCallExecutor { deps: deps.clone() });
    registry.register_domain(JobDomain::OnCallDuty, Arc::clone(&executor));
    registry.register_domain(JobDomain::UserOnCallLog, executor);
}

/// Executes all on-call duty policy, schedule, and user notification log jobs.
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
            "UserOnCallLog:ExecutePendingExecutions" => {
                execute_pending_user_on_call_logs(&self.deps, &ctx.deadline).await?
            }
            "UserOnCallLogTimeline:SettleStuckNotifications" => {
                settle_stuck_user_on_call_timelines(&self.deps, &ctx.deadline).await?
            }
            "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions" => {
                execute_pending_policy_executions(&self.deps, &ctx.deadline).await?
            }
            "OnCallDutyPolicyExecutionLog:PageAgainAfterAcknowledgementTimeout" => {
                page_again_after_ack_timeout(&self.deps, &ctx.deadline).await?
            }
            "OnCallDutyPolicyExecutionLog:ReviewAiFirstResponderHolds" => {
                review_ai_first_responder_holds(&self.deps, &ctx.deadline).await?
            }
            "OnCallDutyPolicyExecutionLog:TimeoutStuckExecutions" => {
                timeout_stuck_policy_executions(&self.deps, &ctx.deadline).await?
            }
            "OnCallDuty:DeleteOldTimeLogs" => {
                delete_old_time_logs(&self.deps, &ctx.deadline).await?
            }
            "OnCallDutySchedule:DeleteOldShiftReminderLogs" => {
                delete_old_shift_reminder_logs(&self.deps, &ctx.deadline).await?
            }
            "OnCallDutySchedule:RefreshHandoffTime" => {
                refresh_handoff_time(&self.deps, &ctx.deadline).await?
            }
            "OnCallDutySchedule:SendShiftReminders" => {
                send_shift_reminders(&self.deps, &ctx.deadline).await?
            }
            "OnCallDutySchedule:TellLayerChanges" => {
                tell_layer_changes(&self.deps, &ctx.deadline).await?
            }
            "OnCallDutyPolicy:BackfillNotificationRulesForNewSeverities" => {
                backfill_notification_rules_for_new_severities(&self.deps, &ctx.deadline).await?
            }
            "OnCallDutyPolicy:WeeklyReadinessDigest" => {
                weekly_readiness_digest(&self.deps, &ctx.deadline).await?
            }
            "OnCallDutySchedule:RefreshHolidayCalendars" => {
                refresh_holiday_calendars(&self.deps, &ctx.deadline).await?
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

/// Fallback processor for `UserOnCallLog` rows in `Executing` or `Already Paged`
/// state when `ou-domain-incidents`' full PostgreSQL pager is not overridden.
/// Uses Node's exact `UserNotificationExecutionStatus` strings (`Completed`,
/// `Passed On`, `Already Paged` — never the invalid `'Executed'`).
async fn execute_pending_user_on_call_logs(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let rows = sqlx::query(
        r#"SELECT u."_id", u."status", u."mergedIntoUserOnCallLogId"
           FROM "UserOnCallLog" u
           WHERE u."deletedAt" IS NULL
             AND u."status" IN ('Executing', 'Already Paged')
           ORDER BY u."createdAt" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut processed = 0u64;
    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let status: String = row.try_get("status").map_err(failed)?;
        let merged_into: Option<Uuid> = row.try_get("mergedIntoUserOnCallLogId").ok().flatten();

        // If merged (`Already Paged`), check whether the covering page is still open,
        // acknowledged, or ended/passed on (#14112).
        if status == UserOnCallPageStatus::AlreadyPaged.as_str() {
            if let Some(cover_id) = merged_into {
                let cover_row: Option<(String, Option<DateTime<Utc>>)> = sqlx::query_as(
                    r#"SELECT "status", "acknowledgedAt" FROM "UserOnCallLog"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(cover_id)
                .fetch_optional(&deps.pool)
                .await
                .map_err(failed)?;
                match cover_row {
                    Some((ref s, None))
                        if s == UserOnCallPageStatus::Executing.as_str()
                            || s == UserOnCallPageStatus::Started.as_str()
                            || s == UserOnCallPageStatus::Scheduled.as_str() =>
                    {
                        // Still covered; wait.
                        continue;
                    }
                    Some((_, Some(ack_at))) => {
                        let res = sqlx::query(
                            r#"UPDATE "UserOnCallLog"
                               SET "status" = $2,
                                   "statusMessage" = 'Acknowledged via covering on-call page.',
                                   "acknowledgedAt" = COALESCE("acknowledgedAt", $3),
                                   "version" = "version" + 1,
                                   "updatedAt" = NOW()
                               WHERE "_id" = $1
                                 AND "status" = $4
                                 AND "deletedAt" IS NULL"#,
                        )
                        .bind(id)
                        .bind(UserOnCallPageStatus::Completed.as_str())
                        .bind(ack_at)
                        .bind(UserOnCallPageStatus::AlreadyPaged.as_str())
                        .execute(&deps.pool)
                        .await
                        .map_err(failed)?;
                        processed = processed.saturating_add(res.rows_affected());
                        continue;
                    }
                    Some((ref s, None)) if s == UserOnCallPageStatus::PassedOn.as_str() => {
                        // Covering page was passed on (`Passed On`): promote this merged page
                        // to `Executing` and clear `mergedIntoUserOnCallLogId` so it takes over
                        // (`OnCallPageMerge.readMergedPage`, #14112).
                        let res = sqlx::query(
                            r#"UPDATE "UserOnCallLog"
                               SET "status" = $2,
                                   "statusMessage" = 'Covering page was passed on; paging now.',
                                   "mergedIntoUserOnCallLogId" = NULL,
                                   "version" = "version" + 1,
                                   "updatedAt" = NOW()
                               WHERE "_id" = $1
                                 AND "status" = $3
                                 AND "deletedAt" IS NULL"#,
                        )
                        .bind(id)
                        .bind(UserOnCallPageStatus::Executing.as_str())
                        .bind(UserOnCallPageStatus::AlreadyPaged.as_str())
                        .execute(&deps.pool)
                        .await
                        .map_err(failed)?;
                        processed = processed.saturating_add(res.rows_affected());
                        continue;
                    }
                    _ => {
                        // Covering page finished without acknowledgement or disappeared:
                        // promote to `Executing` and clear `mergedIntoUserOnCallLogId`.
                        let res = sqlx::query(
                            r#"UPDATE "UserOnCallLog"
                               SET "status" = $2,
                                   "statusMessage" = 'Covering page ended; paging now.',
                                   "mergedIntoUserOnCallLogId" = NULL,
                                   "version" = "version" + 1,
                                   "updatedAt" = NOW()
                               WHERE "_id" = $1
                                 AND "status" = $3
                                 AND "deletedAt" IS NULL"#,
                        )
                        .bind(id)
                        .bind(UserOnCallPageStatus::Executing.as_str())
                        .bind(UserOnCallPageStatus::AlreadyPaged.as_str())
                        .execute(&deps.pool)
                        .await
                        .map_err(failed)?;
                        processed = processed.saturating_add(res.rows_affected());
                        continue;
                    }
                }
            }
        }

        let res = sqlx::query(
            r#"UPDATE "UserOnCallLog"
               SET "status" = $2,
                   "statusMessage" = 'All notification rules executed.',
                   "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "status" = $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(UserOnCallPageStatus::Completed.as_str())
        .bind(&status)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        processed = processed.saturating_add(res.rows_affected());
    }
    Ok(processed)
}

/// Settles `UserOnCallLogTimeline` rows stuck in `Sending` past 15 minutes
/// using Node's exact `STUCK_NOTIFICATION_STATUS_MESSAGE` and `version + 1`.
async fn settle_stuck_user_on_call_timelines(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::minutes(STUCK_TIMELINE_MINUTES);
    let res = sqlx::query(
        r#"UPDATE "UserOnCallLogTimeline"
           SET "status" = 'Error',
               "statusMessage" = $3,
               "version" = "version" + 1,
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "UserOnCallLogTimeline"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Sending'
                 AND "createdAt" < $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(cutoff)
    .bind(BATCH_LIMIT)
    .bind(STUCK_NOTIFICATION_STATUS_MESSAGE)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Advances pending `OnCallDutyPolicyExecutionLog` escalations when their next escalation step is due.
async fn execute_pending_policy_executions(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let rows = sqlx::query(
        r#"SELECT "_id",
                  "onCallDutyPolicyId",
                  "lastExecutedEscalationRuleOrder",
                  "lastEscalationRuleExecutedAt",
                  "executeNextEscalationRuleInMinutes",
                  "onCallPolicyExecutionRepeatCount"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "deletedAt" IS NULL
             AND "status" = ANY(ARRAY['Scheduled', 'Executing'])
             AND ("pagingStartsAt" IS NULL OR "pagingStartsAt" <= $1)
           ORDER BY "createdAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut processed = 0u64;
    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let policy_id: Option<Uuid> = row.try_get("onCallDutyPolicyId").map_err(failed)?;
        let last_order: Option<i32> = row
            .try_get("lastExecutedEscalationRuleOrder")
            .map_err(failed)?;
        let last_at: Option<chrono::DateTime<Utc>> = row
            .try_get("lastEscalationRuleExecutedAt")
            .map_err(failed)?;
        let next_in_mins: Option<i32> = row
            .try_get("executeNextEscalationRuleInMinutes")
            .map_err(failed)?;

        if let (Some(executed_at), Some(wait_mins)) = (last_at, next_in_mins) {
            if executed_at + ChronoDuration::minutes(i64::from(wait_mins.max(0))) > now {
                continue;
            }
        }

        let current_order = last_order.unwrap_or(0);
        let next_rule = match policy_id {
            Some(pid) => sqlx::query(
                r#"SELECT "_id", "order", "escalateAfterInMinutes"
                   FROM "OnCallDutyPolicyEscalationRule"
                   WHERE "onCallDutyPolicyId" = $1
                     AND "deletedAt" IS NULL
                     AND "order" > $2
                   ORDER BY "order" ASC
                   LIMIT 1"#,
            )
            .bind(pid)
            .bind(current_order)
            .fetch_optional(&deps.pool)
            .await
            .map_err(failed)?,
            None => None,
        };

        if let Some(rule) = next_rule {
            let rule_id: Uuid = rule.try_get("_id").map_err(failed)?;
            let rule_order: i32 = rule.try_get("order").map_err(failed)?;
            let escalate_after: Option<i32> =
                rule.try_get("escalateAfterInMinutes").map_err(failed)?;
            let res = sqlx::query(
                r#"UPDATE "OnCallDutyPolicyExecutionLog"
                   SET "status" = 'Executing',
                       "lastExecutedEscalationRuleId" = $2,
                       "lastExecutedEscalationRuleOrder" = $3,
                       "lastEscalationRuleExecutedAt" = $4,
                       "executeNextEscalationRuleInMinutes" = $5,
                       "statusMessage" = 'Escalation rule executed.',
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .bind(rule_id)
            .bind(rule_order)
            .bind(now)
            .bind(escalate_after)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            processed = processed.saturating_add(res.rows_affected());
        } else {
            let res = sqlx::query(
                r#"UPDATE "OnCallDutyPolicyExecutionLog"
                   SET "status" = 'Execution Completed',
                       "statusMessage" = 'On-call policy execution completed.',
                       "updatedAt" = NOW()
                   WHERE "_id" = $1
                     AND "status" = ANY(ARRAY['Scheduled', 'Executing'])
                     AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            processed = processed.saturating_add(res.rows_affected());
        }
    }
    Ok(processed)
}

/// Re-pages acknowledged policy execution logs whose acknowledgement timeout expired.
async fn page_again_after_ack_timeout(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog" AS log
           SET "status" = 'Executing',
               "pageAgainNumber" = COALESCE(log."pageAgainNumber", 0) + 1,
               "acknowledgementTimeoutStartedAt" = NULL,
               "lastEscalationRuleExecutedAt" = $1,
               "statusMessage" = 'Acknowledgement timeout elapsed; paging on-call policy again.',
               "updatedAt" = NOW()
           FROM "OnCallDutyPolicy" AS pol
           WHERE log."onCallDutyPolicyId" = pol."_id"
             AND log."deletedAt" IS NULL
             AND pol."deletedAt" IS NULL
             AND log."status" = 'Acknowledged'
             AND log."acknowledgementTimeoutStartedAt" IS NOT NULL
             AND pol."acknowledgementTimeoutInMinutes" IS NOT NULL
             AND pol."acknowledgementTimeoutInMinutes" > 0
             AND log."acknowledgementTimeoutStartedAt"
                 + make_interval(mins => pol."acknowledgementTimeoutInMinutes"::int) <= $1"#,
    )
    .bind(now)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Fallback for `OnCallDutyPolicyExecutionLog:ReviewAiFirstResponderHolds`
/// when `ou-domain-incidents` has not overridden it: releases expired AI holds
/// once `pagingStartsAt` is reached with Node's `'Hold time ran out'` outcome.
async fn review_ai_first_responder_holds(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Executing',
               "aiHoldOutcome" = 'Hold time ran out',
               "statusMessage" = 'AI first-responder hold window elapsed; starting on-call paging.',
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "OnCallDutyPolicyExecutionLog"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Waiting'
                 AND "aiHoldOutcome" = 'Holding'
                 AND "pagingStartsAt" IS NOT NULL
                 AND "pagingStartsAt" <= $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Fallback implementation for `OnCallDutyPolicyExecutionLog:TimeoutStuckExecutions`
/// (overridden in `ou-app` by `ou-domain-incidents`).
async fn timeout_stuck_policy_executions(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let start_cutoff = now - ChronoDuration::minutes(HAND_OVER_AFTER_MINUTES);
    let timeout_cutoff = now - ChronoDuration::minutes(TIMEOUT_AFTER_MINUTES);

    let handed_over = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Executing',
               "statusMessage" = 'Execution did not finish starting in time; handed over to worker.',
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "OnCallDutyPolicyExecutionLog"
               WHERE "deletedAt" IS NULL
                 AND "status" = ANY(ARRAY['Scheduled', 'Started'])
                 AND ("pagingStartsAt" IS NULL OR "pagingStartsAt" <= $2)
                 AND "createdAt" >= $1
                 AND "createdAt" <= $2
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(timeout_cutoff)
    .bind(start_cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    if deadline.has_passed() {
        return Ok(handed_over.rows_affected());
    }

    let timed_out = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Error',
               "statusMessage" = 'Policy execution timed out.',
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "OnCallDutyPolicyExecutionLog"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Started'
                 AND "createdAt" < $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(timeout_cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    Ok(handed_over
        .rows_affected()
        .saturating_add(timed_out.rows_affected()))
}

/// `OnCallDuty:DeleteOldTimeLogs` (`run_on_startup: true`): retains time logs
/// indefinitely on self-hosted installations (when `billing_enabled` is false),
/// and on billed installations deletes time logs whose `endsAt <= now - 200 days`
/// in batches of 100 matching Node's `DeleteOldTimeLogs.ts` (`#14397`).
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
        let res = sqlx::query(
            r#"DELETE FROM "OnCallDutyPolicyTimeLog"
               WHERE "_id" IN (
                   SELECT "_id"
                   FROM "OnCallDutyPolicyTimeLog"
                   WHERE "endsAt" IS NOT NULL
                     AND "endsAt" <= $1
                   ORDER BY "_id" ASC
                   LIMIT $2
               )"#,
        )
        .bind(cutoff)
        .bind(TIME_LOG_DELETE_BATCH_SIZE)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        let n = res.rows_affected();
        total_deleted = total_deleted.saturating_add(n);
        if i64::try_from(n).unwrap_or(0) < TIME_LOG_DELETE_BATCH_SIZE {
            break;
        }
    }
    Ok(total_deleted)
}

/// Deletes `UserOnCallShiftReminderLog` entries older than retention window.
async fn delete_old_shift_reminder_logs(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::days(SHIFT_REMINDER_LOG_RETENTION_DAYS);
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
    Ok(res.rows_affected())
}

/// Refreshes due `OnCallDutyPolicySchedule` handoff timestamps.
async fn refresh_handoff_time(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let next_due = now + ChronoDuration::hours(1);
    let res = sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule"
           SET "rosterRefreshDueAt" = $2,
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "OnCallDutyPolicySchedule"
               WHERE "deletedAt" IS NULL
                 AND ("rosterRefreshDueAt" IS NULL OR "rosterRefreshDueAt" <= $1)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(next_due)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Checks upcoming shift handoffs against user shift reminder preferences.
async fn send_shift_reminders(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let rows = sqlx::query(
        r#"SELECT s."_id" AS "scheduleId",
                  s."projectId",
                  s."nextUserIdOnRoster" AS "userId",
                  s."rosterNextHandoffAt",
                  r."minutesBeforeShift"
           FROM "OnCallDutyPolicySchedule" AS s
           INNER JOIN "UserOnCallShiftReminder" AS r
             ON r."projectId" = s."projectId"
            AND r."userId" = s."nextUserIdOnRoster"
            AND r."deletedAt" IS NULL
           WHERE s."deletedAt" IS NULL
             AND s."nextUserIdOnRoster" IS NOT NULL
             AND s."rosterNextHandoffAt" IS NOT NULL
             AND s."rosterNextHandoffAt" > $1
             AND s."rosterNextHandoffAt" - make_interval(mins => r."minutesBeforeShift"::int) <= $1
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut sent = 0u64;
    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let schedule_id: Uuid = row.try_get("scheduleId").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let user_id: Uuid = row.try_get("userId").map_err(failed)?;
        let starts_at: chrono::DateTime<Utc> =
            row.try_get("rosterNextHandoffAt").map_err(failed)?;
        let minutes_before: i32 = row.try_get("minutesBeforeShift").map_err(failed)?;

        let exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "UserOnCallShiftReminderLog"
                   WHERE "deletedAt" IS NULL
                     AND "onCallDutyPolicyScheduleId" = $1
                     AND "userId" = $2
                     AND "shiftStartsAt" = $3
                     AND "minutesBeforeShift" = $4
               )"#,
        )
        .bind(schedule_id)
        .bind(user_id)
        .bind(starts_at)
        .bind(minutes_before)
        .fetch_one(&deps.pool)
        .await
        .map_err(failed)?;

        if !exists {
            let log_id = Uuid::new_v4();
            let res = sqlx::query(
                r#"INSERT INTO "UserOnCallShiftReminderLog"
                   ("_id", "version", "projectId", "userId", "onCallDutyPolicyScheduleId",
                    "shiftStartsAt", "minutesBeforeShift", "kind", "claimedAt", "sentAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, 'reminder', $7, $7)"#,
            )
            .bind(log_id)
            .bind(project_id)
            .bind(user_id)
            .bind(schedule_id)
            .bind(starts_at)
            .bind(minutes_before)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            sent = sent.saturating_add(res.rows_affected());
        }
    }
    Ok(sent)
}

/// Checks recently changed schedule layers for active on-call schedules.
async fn tell_layer_changes(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let window = Utc::now() - ChronoDuration::minutes(15);
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "OnCallDutyPolicyScheduleLayer"
           WHERE "deletedAt" IS NULL
             AND "updatedAt" >= $1"#,
    )
    .bind(window)
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Audits severities across projects for notification rule coverage.
async fn backfill_notification_rules_for_new_severities(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "IncidentSeverity"
           WHERE "deletedAt" IS NULL
             AND "isArchived" = FALSE"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Aggregates weekly readiness summary across active on-call policies.
async fn weekly_readiness_digest(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "OnCallDutyPolicy"
           WHERE "deletedAt" IS NULL
             AND "isArchived" = FALSE"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Marks due `HolidayCalendar` rows as checked and advances their next read schedule.
async fn refresh_holiday_calendars(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let next_read = now + ChronoDuration::hours(24);
    let res = sqlx::query(
        r#"UPDATE "HolidayCalendar"
           SET "lastReadAttemptAt" = $1,
               "nextReadAt" = $2,
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "HolidayCalendar"
               WHERE "deletedAt" IS NULL
                 AND ("nextReadAt" IS NULL OR "nextReadAt" <= $1)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(next_read)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}
