//! The telemetry usage jobs as the worker runs them: each an executor of
//! `ou-workers`' catalog job of Node's name, reading and writing through the
//! worker's stores ([`ExecutorDeps`]).

use crate::clock::{to_iso_string, JobClock, SystemClock};
use crate::telemetry_usage::meter::{MeterTelemetryUsage, METER_TELEMETRY_USAGE};
use crate::telemetry_usage::retention::{delete_usage_older_than_retention, UsageDeleted};
use crate::telemetry_usage::usage_metrics::{
    PublishTelemetryUsageMetrics, PUBLISH_TELEMETRY_USAGE_METRICS,
};
use async_trait::async_trait;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use std::sync::Arc;

/// Deletes the usage rows of the days past the instance's telemetry usage
/// retention, daily (`DELETE_OLD_TELEMETRY_USAGE_JOB_NAME`).
pub const DELETE_OLD_TELEMETRY_USAGE: &str = "TelemetryUsage:DeleteOldTelemetryUsage";

/// Puts the telemetry usage jobs on the worker's executors, reading and
/// writing through `deps`: [`DELETE_OLD_TELEMETRY_USAGE`],
/// [`METER_TELEMETRY_USAGE`] and [`PUBLISH_TELEMETRY_USAGE_METRICS`].
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        DELETE_OLD_TELEMETRY_USAGE,
        Arc::new(DeleteOldTelemetryUsage::new(
            deps.pool.clone(),
            Arc::new(SystemClock),
        )),
    );
    registry.register_job(
        METER_TELEMETRY_USAGE,
        Arc::new(MeterTelemetryUsage::from_deps(deps)),
    );
    registry.register_job(
        PUBLISH_TELEMETRY_USAGE_METRICS,
        Arc::new(PublishTelemetryUsageMetrics::new(deps.clone())),
    );
}

/// Runs `TelemetryUsage:DeleteOldTelemetryUsage`
/// ([`delete_usage_older_than_retention`]) until the run's deadline: a large
/// backlog is deleted over a few days.
#[derive(Debug)]
pub struct DeleteOldTelemetryUsage {
    pool: PgPool,
    clock: Arc<dyn JobClock>,
}

impl DeleteOldTelemetryUsage {
    /// The job, deleting from `pool` at the times `clock` gives.
    pub fn new(pool: PgPool, clock: Arc<dyn JobClock>) -> Self {
        Self { pool, clock }
    }
}

#[async_trait]
impl DomainJobExecutor for DeleteOldTelemetryUsage {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let deadline = ctx.deadline.clone();
        let has_passed = move || deadline.has_passed();
        let result =
            delete_usage_older_than_retention(&self.pool, self.clock.as_ref(), &has_passed)
                .await
                .map_err(failed)?;
        let summary = deleted_words(&result, ctx.deadline.has_passed());
        tracing::debug!("{summary}");
        Ok(JobExecutionResult {
            records_processed: result.deleted,
            summary,
        })
    }
}

/// What a run says it did, as Node's job logs it.
fn deleted_words(result: &UsageDeleted, deadline_passed: bool) -> String {
    format!(
        "{DELETE_OLD_TELEMETRY_USAGE}: deleted {} usage row(s) of the days before {} (kept {} days){}.",
        result.deleted,
        to_iso_string(result.cutoff),
        result.retention_in_days,
        if deadline_passed {
            "; its deadline passed, and its next run deletes the rest"
        } else {
            ""
        }
    )
}
