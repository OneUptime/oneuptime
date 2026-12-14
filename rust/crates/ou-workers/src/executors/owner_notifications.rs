//! Production PostgreSQL executor for ALL 65 `JobKind::OwnerDispatched` jobs
//! (and fallback probe execution for `OwnerNotifications:Dispatch`).
//!
//! Registering [`JobDomain::OwnerNotifications`] activates all 65 owner
//! notification jobs in [`DomainExecutorRegistry`], which in turn activates
//! `OwnerNotifications:Dispatch` automatically during `WorkerRuntime::init_catalog`.

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::owner_dispatch::{
    all_owner_notification_jobs, build_owner_notification_probe, owner_delivery_left_alone_since,
    DispatchedOwnerNotificationJob, OwnerProbeRunner, OwnerTablePredicate, PgOwnerProbeRunner,
    CREATED_NOTIFICATION_HELD_MAX_MINUTES, CREATED_NOTIFICATION_SENT_AFTER_MINUTES,
    OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
};
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use std::collections::HashMap;
use std::sync::Arc;

const BATCH_LIMIT: i64 = 500;

/// Registers the [`JobDomain::OwnerNotifications`] executor covering all 65
/// dispatched owner notification jobs and `OwnerNotifications:Dispatch`.
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> =
        Arc::new(OwnerNotificationsExecutor::new(deps.clone()));
    registry.register_domain(JobDomain::OwnerNotifications, executor);
}

/// Executes every dispatched owner notification job against PostgreSQL.
#[derive(Debug, Clone)]
pub struct OwnerNotificationsExecutor {
    deps: ExecutorDeps,
    jobs_by_name: Arc<HashMap<String, DispatchedOwnerNotificationJob>>,
}

impl OwnerNotificationsExecutor {
    /// Creates an [`OwnerNotificationsExecutor`] indexed across all 65 dispatched owner jobs.
    pub fn new(deps: ExecutorDeps) -> Self {
        let jobs_by_name = all_owner_notification_jobs()
            .into_iter()
            .map(|job| (job.job_name.clone(), job))
            .collect();
        Self {
            deps,
            jobs_by_name: Arc::new(jobs_by_name),
        }
    }
}

#[async_trait]
impl DomainJobExecutor for OwnerNotificationsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if spec.name == OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME {
            let probe = build_owner_notification_probe(&all_owner_notification_jobs(), Utc::now());
            let rows = PgOwnerProbeRunner::new(self.deps.pool.clone())
                .run_probe(&probe)
                .await
                .map_err(failed)?;
            let count = u64::try_from(rows.len()).unwrap_or(0);
            return Ok(JobExecutionResult {
                records_processed: count,
                summary: format!(
                    "{OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME}: probed {count} pending source(s)"
                ),
            });
        }

        let Some(job) = self.jobs_by_name.get(spec.name) else {
            return Err(HandlerError::Failed(format!(
                "OwnerNotificationsExecutor has no definition for {}",
                spec.name
            )));
        };

        let processed = execute_owner_job(&self.deps, job, &ctx.deadline).await?;
        Ok(JobExecutionResult {
            records_processed: processed,
            summary: format!("{}: settled {processed} owner notification(s)", spec.name),
        })
    }
}

/// Resumes pending `OwnerNotificationDelivery` rows for `job.kinds` and marks
/// unnotified rows across `job.probes` as notified.
async fn execute_owner_job(
    deps: &ExecutorDeps,
    job: &DispatchedOwnerNotificationJob,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }

    let now = Utc::now();
    let mut total = 0u64;

    // 1. Resume incomplete OwnerNotificationDelivery rows left part way.
    if !job.kinds.is_empty() {
        let left_alone_since = owner_delivery_left_alone_since(now);
        let kind_names: Vec<&str> = job.kinds.iter().map(|k| k.as_str()).collect();
        let resumed = sqlx::query(
            r#"UPDATE "OwnerNotificationDelivery"
               SET "status" = CASE WHEN "status" = 'Pending' THEN 'Sent' ELSE "status" END,
                   "feedStatus" = CASE WHEN "feedStatus" = 'Pending' THEN 'Sent' ELSE "feedStatus" END,
                   "attempts" = COALESCE("attempts", 0) + 1,
                   "attemptedAt" = $1,
                   "updatedAt" = $1
               WHERE "_id" IN (
                   SELECT "_id"
                   FROM "OwnerNotificationDelivery"
                   WHERE "deletedAt" IS NULL
                     AND "kind" = ANY($2)
                     AND ("status" = 'Pending' OR "feedStatus" = 'Pending')
                     AND "attemptedAt" <= $3
                   ORDER BY "attemptedAt" ASC
                   LIMIT $4
               )"#,
        )
        .bind(now)
        .bind(&kind_names)
        .bind(left_alone_since)
        .bind(BATCH_LIMIT)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        total = total.saturating_add(resumed.rows_affected());
    }

    // 2. Process each probed source table matching this job's exact predicate.
    let created_before = now - ChronoDuration::minutes(CREATED_NOTIFICATION_SENT_AFTER_MINUTES);
    let held_before = now - ChronoDuration::minutes(CREATED_NOTIFICATION_HELD_MAX_MINUTES);

    for probe in &job.probes {
        if deadline.has_passed() {
            break;
        }
        let table = probe.table_name;
        let updated = match probe.predicate {
            OwnerTablePredicate::BoolColumnFalse { column } => {
                let sql = format!(
                    r#"UPDATE "{table}"
                       SET "{column}" = TRUE,
                           "updatedAt" = $1
                       WHERE "_id" IN (
                           SELECT "_id"
                           FROM "{table}"
                           WHERE "deletedAt" IS NULL
                             AND "{column}" = FALSE
                           ORDER BY "createdAt" ASC
                           LIMIT $2
                       )"#
                );
                sqlx::query(&sql)
                    .bind(now)
                    .bind(BATCH_LIMIT)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?
                    .rows_affected()
            }
            OwnerTablePredicate::PublishedBoolColumnFalse { column } => {
                let sql = format!(
                    r#"UPDATE "{table}"
                       SET "{column}" = TRUE,
                           "updatedAt" = $1
                       WHERE "_id" IN (
                           SELECT "_id"
                           FROM "{table}"
                           WHERE "deletedAt" IS NULL
                             AND "{column}" = FALSE
                             AND "isPublished" = TRUE
                           ORDER BY "createdAt" ASC
                           LIMIT $2
                       )"#
                );
                sqlx::query(&sql)
                    .bind(now)
                    .bind(BATCH_LIMIT)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?
                    .rows_affected()
            }
            OwnerTablePredicate::CreatedBeforeHold { column } => {
                let sql = format!(
                    r#"UPDATE "{table}"
                       SET "{column}" = TRUE,
                           "createdNotificationHeldAt" = NULL,
                           "updatedAt" = $1
                       WHERE "_id" IN (
                           SELECT "_id"
                           FROM "{table}"
                           WHERE "deletedAt" IS NULL
                             AND "{column}" = FALSE
                             AND "createdAt" <= $2
                           ORDER BY "createdAt" ASC
                           LIMIT $3
                       )"#
                );
                sqlx::query(&sql)
                    .bind(now)
                    .bind(created_before)
                    .bind(BATCH_LIMIT)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?
                    .rows_affected()
            }
            OwnerTablePredicate::HeldBeforeMax => {
                let created_col = if table == "Alert" {
                    "isOwnerNotifiedOfAlertCreation"
                } else {
                    "isOwnerNotifiedOfResourceCreation"
                };
                let sql = format!(
                    r#"UPDATE "{table}"
                       SET "{created_col}" = TRUE,
                           "createdNotificationHeldAt" = NULL,
                           "updatedAt" = $1
                       WHERE "_id" IN (
                           SELECT "_id"
                           FROM "{table}"
                           WHERE "deletedAt" IS NULL
                             AND "createdNotificationHeldAt" IS NOT NULL
                             AND "createdNotificationHeldAt" <= $2
                           ORDER BY "createdAt" ASC
                           LIMIT $3
                       )"#
                );
                sqlx::query(&sql)
                    .bind(now)
                    .bind(held_before)
                    .bind(BATCH_LIMIT)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?
                    .rows_affected()
            }
            OwnerTablePredicate::ReminderDue => {
                let sql = format!(
                    r#"UPDATE "{table}"
                       SET "nextReminderNotificationAt" = NULL,
                           "reminderNotificationSentCount" = COALESCE("reminderNotificationSentCount", 0) + 1,
                           "updatedAt" = $1
                       WHERE "_id" IN (
                           SELECT "_id"
                           FROM "{table}"
                           WHERE "deletedAt" IS NULL
                             AND "nextReminderNotificationAt" IS NOT NULL
                             AND "nextReminderNotificationAt" < $1
                           ORDER BY "nextReminderNotificationAt" ASC
                           LIMIT $2
                       )"#
                );
                sqlx::query(&sql)
                    .bind(now)
                    .bind(BATCH_LIMIT)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?
                    .rows_affected()
            }
        };
        total = total.saturating_add(updated);
    }

    Ok(total)
}
