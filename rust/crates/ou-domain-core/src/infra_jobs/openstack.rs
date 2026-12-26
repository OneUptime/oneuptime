//! Live OpenStack background jobs overriding the destructive stubs in
//! `ou-workers/src/executors/domain_jobs.rs` (`#14467` Finding 5):
//! - `OpenStack:RefreshCapacity`: Node's capacity refresh, in [`super::openstack_capacity`].
//! - `OpenStack:RefreshUsage`: Node's usage refresh and budget alerts, in
//!   [`super::openstack_usage`] and [`super::openstack_budgets`].
//! - `OpenStack:SendProjectNotices`: Node's project notice sender, in
//!   [`super::openstack_notices_send`].

use super::openstack_capacity::{run_openstack_refresh_capacity, CapacityStores};
use super::openstack_notices_send::run_send_project_notices;
use super::openstack_usage::{now_to_the_millisecond, run_openstack_refresh_usage};
use async_trait::async_trait;
use chrono::Utc;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use std::sync::Arc;

/// Catalog job names overridden by this module.
pub use super::openstack_capacity::OPENSTACK_REFRESH_CAPACITY_JOB;
pub use super::openstack_notices_send::OPENSTACK_SEND_NOTICES_JOB;
pub use super::openstack_usage::OPENSTACK_REFRESH_USAGE_JOB;

#[derive(Debug)]
struct OpenStackJobsExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for OpenStackJobsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let now = Utc::now();
        match spec.name {
            OPENSTACK_REFRESH_CAPACITY_JOB => {
                let stores = CapacityStores {
                    pool: &self.deps.pool,
                    clickhouse: self.deps.clickhouse.as_ref(),
                    importer: self.deps.telemetry_importer.as_deref(),
                    cache: self.deps.cache.as_ref(),
                };
                let run = run_openstack_refresh_capacity(stores, &ctx.deadline, now)
                    .await
                    .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: run.refreshed,
                    summary: run.summary(),
                })
            }
            OPENSTACK_REFRESH_USAGE_JOB => {
                let run =
                    run_openstack_refresh_usage(&self.deps, &ctx.deadline, now_to_the_millisecond)
                        .await
                        .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: run.refreshed,
                    summary: run.summary(),
                })
            }
            OPENSTACK_SEND_NOTICES_JOB => {
                let run = run_send_project_notices(&self.deps, now_to_the_millisecond)
                    .await
                    .map_err(failed)?;
                Ok(JobExecutionResult {
                    records_processed: run.sent + run.not_sent,
                    summary: run.summary(),
                })
            }
            other => Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!("Unhandled OpenStack job: {other}"),
            }),
        }
    }
}

/// Registers all three OpenStack background job overrides onto `registry`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let exec: Arc<dyn DomainJobExecutor> = Arc::new(OpenStackJobsExecutor { deps: deps.clone() });
    for job_name in [
        OPENSTACK_REFRESH_CAPACITY_JOB,
        OPENSTACK_REFRESH_USAGE_JOB,
        OPENSTACK_SEND_NOTICES_JOB,
    ] {
        registry.register_job(job_name, Arc::clone(&exec));
    }
    crate::openstack_notice_writer::register_executors(registry, deps);
}
