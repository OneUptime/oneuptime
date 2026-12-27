//! `TelemetryUsage:MeterTelemetryUsage`, daily: every project's telemetry
//! usage, one project at a time, each product of it on its own, as Node's
//! job and `TelemetryUsageMeter.meterAllProjects` count it - so Project
//! Settings > Telemetry & APM > Usage and the Admin Dashboard show what
//! each project and service sends.
//!
//! - Each project and product stages the days of the last week it has
//!   telemetry for and no usage yet ([`UsageStaging::stage_unstaged_days`]):
//!   so the work of a run is the days that ended since the last one.
//! - Oldest project first, the same order every run. A product that fails is
//!   logged and retried by the next run while its days are in the week; it
//!   stops none of the others.
//! - A run stops starting new work after two hours, once its deadline passes
//!   or once it loses its lock, leaving the rest to the next run.
//! - One run at a time: the run takes its own lock in Valkey, held and
//!   refreshed for as long as it lasts, and a run that finds it held skips.
//!   Staging a day is read-then-write, so two runs over the same days could
//!   count a project's usage twice.
//!
//! Where billing is off, the rows cost nothing. Where it is on, this does
//! nothing: the Enterprise billing report stages usage itself
//! (`MeteredPlan:ReportTelemetryMeteredPlan`), at its price, for the projects
//! that pay for it and from the day they do.

use crate::clock::{JobClock, SystemClock};
use crate::telemetry_usage::billed::UsageProduct;
use crate::telemetry_usage::staging::{UsageCost, UsageStaging};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::redis_semaphore::{HeldLock, LockRequest, Semaphore};
use ou_db_ch::ClickHouseClient;
use ou_runtime::job_failures::one_failed;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The job's name, forever: Node's `METER_TELEMETRY_USAGE_JOB_NAME`.
pub const METER_TELEMETRY_USAGE: &str = "TelemetryUsage:MeterTelemetryUsage";

/// A run stops starting new work after this long
/// (`METER_TELEMETRY_USAGE_DEADLINE_IN_MINUTES`).
pub const METER_TELEMETRY_USAGE_DEADLINE_IN_MINUTES: i64 = 120;

/// How long the run's lock lasts each time it is taken or refreshed: the
/// run's own two hours and a quarter of an hour more (`JOB_TIMEOUT_MS`).
pub const METER_TELEMETRY_USAGE_LOCK_TIMEOUT: Duration =
    Duration::from_secs(((METER_TELEMETRY_USAGE_DEADLINE_IN_MINUTES + 15) * 60) as u64);

/// How often the run's lock is refreshed (`LOCK_REFRESH_INTERVAL_MS`).
pub const METER_TELEMETRY_USAGE_LOCK_REFRESH: Duration = Duration::from_secs(30);

/// The run locks' namespace (`Workers.Cron`).
pub const RUN_LOCK_NAMESPACE: &str = "Workers.Cron";

const PROJECTS_SQL: &str =
    r#"SELECT "_id" FROM "Project" WHERE "deletedAt" IS NULL ORDER BY "createdAt" ASC, "_id" ASC"#;

/// Why a run stopped (`TelemetryUsageMeterStopReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeterStopReason {
    /// Every project was counted.
    Done,
    /// Its two hours, or the run's deadline, passed.
    Deadline,
    /// It lost its lock.
    LostLock,
}

impl MeterStopReason {
    /// As Node's summary says it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Deadline => "deadline",
            Self::LostLock => "lost-lock",
        }
    }
}

/// What a run did (`TelemetryUsageMeterSummary`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeterSummary {
    /// Why it stopped.
    pub stop_reason: MeterStopReason,
    /// The projects it counted every product of.
    pub projects_metered: u64,
    /// The project and product pairs that failed; each is retried next run.
    pub failures: u64,
    /// The usage rows it wrote.
    pub rows_written: u64,
}

/// Counts every project's usage of every product (`meterAllProjects`), until
/// `should_stop` answers why it should stop.
pub async fn meter_all_projects(
    staging: &UsageStaging<'_>,
    now: DateTime<Utc>,
    should_stop: &(dyn Fn() -> Option<MeterStopReason> + Send + Sync),
) -> Result<MeterSummary, sqlx::Error> {
    let mut summary = MeterSummary {
        stop_reason: MeterStopReason::Done,
        projects_metered: 0,
        failures: 0,
        rows_written: 0,
    };
    // Oldest first, the same order every run: no project waits on its name.
    let projects: Vec<Uuid> = sqlx::query_scalar(PROJECTS_SQL)
        .fetch_all(staging.pool)
        .await?;
    for project_id in projects {
        for product in UsageProduct::ALL {
            if let Some(reason) = should_stop() {
                summary.stop_reason = reason;
                return Ok(summary);
            }
            match staging
                .stage_unstaged_days(project_id, product, None, UsageCost::Free, now)
                .await
            {
                Ok(rows) => summary.rows_written += rows,
                Err(error) => {
                    summary.failures += 1;
                    tracing::error!(
                        "TelemetryUsage: could not count the {product} usage of project {project_id}; the next run tries again: {error}"
                    );
                    one_failed("projects", &error);
                }
            }
        }
        summary.projects_metered += 1;
    }
    Ok(summary)
}

/// Runs [`METER_TELEMETRY_USAGE`] as the worker runs it.
#[derive(Debug)]
pub struct MeterTelemetryUsage {
    pool: PgPool,
    clickhouse: Option<ClickHouseClient>,
    semaphore: Semaphore,
    billing_enabled: bool,
    clock: Arc<dyn JobClock>,
}

impl MeterTelemetryUsage {
    /// The job, over the worker's stores and settings.
    pub fn from_deps(deps: &ExecutorDeps) -> Self {
        Self {
            pool: deps.pool.clone(),
            clickhouse: deps.clickhouse.clone(),
            semaphore: Semaphore::from_backend(deps.valkey.as_deref()),
            billing_enabled: deps.billing_enabled,
            clock: Arc::new(SystemClock),
        }
    }

    /// The same job, reading the time from `clock`.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn JobClock>) -> Self {
        self.clock = clock;
        self
    }

    /// Takes the run's lock: `None` when another run holds it.
    async fn take_run_lock(&self) -> Result<Option<HeldLock>, HandlerError> {
        let request = LockRequest {
            namespace: RUN_LOCK_NAMESPACE.to_string(),
            key: METER_TELEMETRY_USAGE.to_string(),
            lock_timeout: Some(METER_TELEMETRY_USAGE_LOCK_TIMEOUT),
            acquire_attempts_limit: Some(1),
            refresh_interval: Some(METER_TELEMETRY_USAGE_LOCK_REFRESH),
            on_lock_lost: Some(Arc::new(|error| {
                tracing::warn!(
                    "{METER_TELEMETRY_USAGE}: lost the run's lock; the run stops at its next signal: {error}"
                );
            })),
            ..LockRequest::default()
        };
        match self.semaphore.lock(request).await {
            Ok(lock) => Ok(Some(lock)),
            Err(error) if error.is_timeout() => Ok(None),
            // Valkey could not be asked: the run fails, and says why.
            Err(error) => Err(HandlerError::failed_because(
                format!(
                "{METER_TELEMETRY_USAGE} could not take the run's lock, so it did not run: {error}"
            ),
                &error,
            )),
        }
    }
}

#[async_trait]
impl DomainJobExecutor for MeterTelemetryUsage {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if self.billing_enabled {
            let summary = format!(
                "{METER_TELEMETRY_USAGE}: billing is on, and billing stages telemetry usage. Skipping."
            );
            tracing::debug!("{summary}");
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary,
            });
        }
        let Some(clickhouse) = self.clickhouse.as_ref() else {
            return Err(HandlerError::Failed(format!(
                "{METER_TELEMETRY_USAGE} needs ClickHouse, where the telemetry it counts is, and this server has none."
            )));
        };
        // Never queue behind a run in flight: two would scan the same days.
        let Some(lock) = self.take_run_lock().await? else {
            let summary = format!(
                "{METER_TELEMETRY_USAGE}: a run is already counting usage; skipping this one."
            );
            tracing::debug!("{summary}");
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary,
            });
        };

        let now = self.clock.now();
        let stop_at = now + ChronoDuration::minutes(METER_TELEMETRY_USAGE_DEADLINE_IN_MINUTES);
        let clock = Arc::clone(&self.clock);
        let deadline = ctx.deadline.clone();
        let should_stop = || {
            if !lock.is_acquired() {
                Some(MeterStopReason::LostLock)
            } else if deadline.has_passed() || clock.now() >= stop_at {
                Some(MeterStopReason::Deadline)
            } else {
                None
            }
        };
        let staging = UsageStaging {
            pool: &self.pool,
            clickhouse,
        };
        let outcome = meter_all_projects(&staging, now, &should_stop).await;
        if let Err(error) = self.semaphore.release(&lock).await {
            // A failed release only means the lock expires on its own timeout.
            tracing::error!("{METER_TELEMETRY_USAGE}: could not release the run's lock: {error}");
        }
        let summary = outcome.map_err(|error| {
            HandlerError::failed_because(
                format!("{METER_TELEMETRY_USAGE}: the run failed reading the projects: {error}"),
                &error,
            )
        })?;
        let words = format!(
            "{METER_TELEMETRY_USAGE}: {}, {} project(s) counted, {} usage row(s) written, {} failure(s) left for the next run.",
            summary.stop_reason.as_str(),
            summary.projects_metered,
            summary.rows_written,
            summary.failures
        );
        tracing::debug!("{words}");
        Ok(JobExecutionResult {
            records_processed: summary.rows_written,
            summary: words,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_db_ch::ClickHouseConfig;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_workers::catalog::find_job_spec;
    use ou_workers::execution::{DeadlineReason, JobDeadline};
    use serde_json::json;
    use sqlx::postgres::PgPoolOptions;

    fn make_deps(pool: PgPool) -> ExecutorDeps {
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        ExecutorDeps::new(pool, service, Arc::new(LocalCacheBackend::new(64)))
    }

    #[tokio::test]
    async fn meter_telemetry_usage_covers_stop_reasons_billing_skip_no_ch_and_failures(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(MeterStopReason::Done.as_str(), "done");
        assert_eq!(MeterStopReason::Deadline.as_str(), "deadline");
        assert_eq!(MeterStopReason::LostLock.as_str(), "lost-lock");

        let spec =
            find_job_spec(METER_TELEMETRY_USAGE, false).ok_or("missing METER_TELEMETRY_USAGE")?;
        let ctx = WorkerJobContext::new(
            METER_TELEMETRY_USAGE,
            spec.queue,
            json!({}),
            JobDeadline::none(),
        );

        let lazy_pool = PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(150))
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/postgres")?;

        // 1. Billing enabled -> skips immediately.
        let mut billing_deps = make_deps(lazy_pool.clone());
        billing_deps.billing_enabled = true;
        let res_billing = MeterTelemetryUsage::from_deps(&billing_deps)
            .execute(spec, &ctx)
            .await?;
        assert_eq!(res_billing.records_processed, 0);
        assert!(res_billing.summary.contains("billing is on"));

        // 2. Missing ClickHouse -> explicit HandlerError::Failed.
        let no_ch_deps = make_deps(lazy_pool.clone());
        let err_no_ch = MeterTelemetryUsage::from_deps(&no_ch_deps)
            .execute(spec, &ctx)
            .await
            .err()
            .ok_or("expected missing ClickHouse error")?;
        assert!(err_no_ch.to_string().contains("needs ClickHouse"));

        // 3. Unreachable PG fails reading projects cleanly.
        let bad_ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
        let bad_pg_deps = make_deps(lazy_pool).with_clickhouse(bad_ch.clone());
        let err_pg = MeterTelemetryUsage::from_deps(&bad_pg_deps)
            .execute(spec, &ctx)
            .await
            .err()
            .ok_or("expected PG read error")?;
        assert!(err_pg.to_string().contains("reading the projects"));

        // 4. Live PG with unreachable CH records per-product failures without aborting;
        //    expired deadline stops cleanly with `deadline` stop reason.
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", version, name, slug)
               VALUES ($1, NOW(), NOW(), 1, 'MeterEdge', $2)"#,
        )
        .bind(project_id)
        .bind(format!("meter-edge-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        let live_deps = make_deps(pool.clone()).with_clickhouse(bad_ch);
        let res_fail = MeterTelemetryUsage::from_deps(&live_deps)
            .execute(spec, &ctx)
            .await?;
        assert!(res_fail
            .summary
            .contains("failure(s) left for the next run"));

        let expired_dl = JobDeadline::none();
        expired_dl.end(DeadlineReason::Timeout("expired".to_string()));
        let expired_ctx =
            WorkerJobContext::new(METER_TELEMETRY_USAGE, spec.queue, json!({}), expired_dl);
        let res_dl = MeterTelemetryUsage::from_deps(&live_deps)
            .execute(spec, &expired_ctx)
            .await?;
        assert!(res_dl.summary.contains("deadline"));
        Ok(())
    }
}
