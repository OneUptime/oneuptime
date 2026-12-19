//! The jobs of the security responses (`Workers/Jobs/SecurityPlaybooks` and
//! `Workers/Jobs/SecurityAutomaticResponse`): one playbook run's turn
//! (`SecurityPlaybooks:RunPlaybook`), the pass that keeps runs from waiting forever
//! (`SecurityPlaybooks:RecoverRuns`), and one automatic response decision
//! (`SecurityAutomaticResponse:Decide`).

use crate::automatic_response::run_decision;
use crate::playbook::engine::{execute_run, recover_runs, RECOVER_RUNS_JOB, RUN_PLAYBOOK_JOB};
use async_trait::async_trait;
use ou_domain_platform::security_automatic_response::decide::DECIDE_JOB;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

/// What a run's job is refused with when it names no run (`runSecurityPlaybook`).
pub const NO_RUN_MESSAGE: &str = "A valid security playbook run ID is required.";

/// Registers the jobs, over those of the same name registered before.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> =
        Arc::new(SecurityResponseExecutor { deps: deps.clone() });
    for job in [RUN_PLAYBOOK_JOB, RECOVER_RUNS_JOB, DECIDE_JOB] {
        registry.register_job(job, Arc::clone(&executor));
    }
}

/// The run a job names: `data.runId` of the queue's envelope, as Node queued it.
fn run_of(ctx: &WorkerJobContext) -> Result<Uuid, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    data.get("runId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::try_parse(id).ok())
        .ok_or_else(|| HandlerError::Failed(NO_RUN_MESSAGE.to_string()))
}

/// Runs the security responses' jobs.
#[derive(Debug)]
pub struct SecurityResponseExecutor {
    deps: ExecutorDeps,
}

impl SecurityResponseExecutor {
    /// The jobs, over `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for SecurityResponseExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        match spec.name {
            RUN_PLAYBOOK_JOB => {
                let run_id = run_of(ctx)?;
                execute_run(&self.deps, run_id)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: 1,
                    summary: format!("Took playbook run {run_id} as far as it goes"),
                })
            }
            RECOVER_RUNS_JOB => {
                let recovered = recover_runs(&self.deps)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: recovered.queued + recovered.ended,
                    summary: format!(
                        "Queued {} playbook run(s) again and failed {} a worker had left",
                        recovered.queued, recovered.ended
                    ),
                })
            }
            DECIDE_JOB => {
                let summary = run_decision(&self.deps, ctx).await?;
                Ok(JobExecutionResult {
                    records_processed: 1,
                    summary,
                })
            }
            other => Err(HandlerError::Failed(format!(
                "{other} is not a job of the security responses."
            ))),
        }
    }
}
