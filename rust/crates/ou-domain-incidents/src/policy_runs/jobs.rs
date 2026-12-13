//! The on-call policy run jobs as the worker runs them: each an executor of `ou-workers`'
//! catalog job of Node's name, reading and writing through the worker's stores
//! ([`ExecutorDeps`]). The server puts them on its executors with [`register_executors`].

use crate::policy_runs::stuck::{settle_stuck_runs, StuckRunsDeps, TIMEOUT_STUCK_EXECUTIONS};
use async_trait::async_trait;
use chrono::Utc;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use std::sync::Arc;

/// Puts the on-call policy run jobs this crate runs on the worker's executors, reading and
/// writing through `deps`: `OnCallDutyPolicyExecutionLog:TimeoutStuckExecutions`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        TIMEOUT_STUCK_EXECUTIONS,
        Arc::new(TimeoutStuckExecutions { deps: deps.clone() }),
    );
}

/// Runs `OnCallDutyPolicyExecutionLog:TimeoutStuckExecutions` ([`settle_stuck_runs`]) until the
/// run's deadline.
#[derive(Debug)]
struct TimeoutStuckExecutions {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for TimeoutStuckExecutions {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let deps = StuckRunsDeps {
            pool: &self.deps.pool,
            service: &self.deps.service,
            cache: self.deps.cache.as_ref(),
        };
        let deadline = ctx.deadline.clone();
        let has_passed = move || deadline.has_passed();
        let settled = settle_stuck_runs(deps, Utc::now(), &has_passed)
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: settled.total(),
            summary: format!(
                "{TIMEOUT_STUCK_EXECUTIONS}: {} handed to their escalation, {} ended, {} moved on",
                settled.handed_over, settled.ended, settled.moved_on
            ),
        })
    }
}
