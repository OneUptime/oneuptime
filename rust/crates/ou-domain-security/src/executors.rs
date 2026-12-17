//! The jobs of the security responses (`Server/Workers/Jobs/Security*`).

use crate::playbook::engine::{execute_run, recover_runs, RUN_PLAYBOOK_JOB};
use async_trait::async_trait;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

const RECOVER_RUNS_JOB: &str = "SecurityPlaybooks:RecoverRuns";

/// Registers the jobs, over those of the same name registered before.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(SecurityResponseExecutor {
        deps: deps.clone(),
    });
    for job in [RUN_PLAYBOOK_JOB, RECOVER_RUNS_JOB] {
        registry.register_job(job, Arc::clone(&executor));
    }
}

#[derive(Debug)]
struct SecurityResponseExecutor {
    deps: ExecutorDeps,
}

fn id_in(ctx: &WorkerJobContext, key: &str) -> Result<Uuid, HandlerError> {
    ctx.payload
        .get(key)
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| HandlerError::Failed(format!("The job names no {key}.")))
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
                let run_id = id_in(ctx, "runId")?;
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
                        "Queued {} playbook run(s) again and ended {} a worker had left",
                        recovered.queued, recovered.ended
                    ),
                })
            }
            other => Err(HandlerError::Failed(format!(
                "{other} is not a job of the security responses."
            ))),
        }
    }
}
