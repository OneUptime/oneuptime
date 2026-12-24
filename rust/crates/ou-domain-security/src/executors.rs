//! The jobs of the security responses (`Workers/Jobs/SecurityPlaybooks` and
//! `Workers/Jobs/SecurityAutomaticResponse`): one playbook run's turn
//! (`SecurityPlaybooks:RunPlaybook`), the pass that keeps runs from waiting forever
//! (`SecurityPlaybooks:RecoverRuns`), and one automatic response decision
//! (`SecurityAutomaticResponse:Decide`).

use crate::automatic_response::run_decision;
use crate::playbook::engine::{
    execute_run_with_code_tasks, recover_runs, RECOVER_RUNS_JOB, RUN_PLAYBOOK_JOB,
};
use async_trait::async_trait;
use ou_domain_platform::security_automatic_response::decide::DECIDE_JOB;
use ou_domain_platform::security_playbook_ai_fix::CodeTaskApiState;
use ou_domain_platform::security_playbook_containment::{Clouds, ConnectorTransport};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

/// What a run's job is refused with when it names no run (`runSecurityPlaybook`).
pub const NO_RUN_MESSAGE: &str = "A valid security playbook run ID is required.";

/// Registers the jobs, over those of the same name registered before. A step that asks OneUptime
/// AI to fix a Data Security case's code has nothing to ask with: see
/// [`register_executors_with_code_tasks`].
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    register(registry, SecurityResponseExecutor::new(deps.clone()));
}

/// Registers the jobs as the server runs them: the steps that ask OneUptime AI to fix code start
/// their tasks through `code_tasks`.
pub fn register_executors_with_code_tasks(
    registry: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
    code_tasks: Arc<CodeTaskApiState>,
) {
    let mut executor = SecurityResponseExecutor::new(deps.clone());
    executor.code_tasks = Some(code_tasks);
    register(registry, executor);
}

fn register(registry: &mut DomainExecutorRegistry, executor: SecurityResponseExecutor) {
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(executor);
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
    containment_transport: Option<Arc<dyn ConnectorTransport>>,
    clouds: Option<Arc<Clouds>>,
    ssrf_policy: Option<SsrfPolicy>,
    code_tasks: Option<Arc<CodeTaskApiState>>,
}

impl SecurityResponseExecutor {
    /// The jobs, over `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self {
            deps,
            containment_transport: None,
            clouds: None,
            ssrf_policy: None,
            code_tasks: None,
        }
    }

    /// Overrides the HTTP transport used by external product containment steps (for tests).
    #[must_use]
    pub fn with_containment_transport(mut self, transport: Arc<dyn ConnectorTransport>) -> Self {
        self.containment_transport = Some(transport);
        self
    }

    /// Overrides the cloud SDK clients used by data store response steps (for tests).
    #[must_use]
    pub fn with_clouds(mut self, clouds: Arc<Clouds>) -> Self {
        self.clouds = Some(clouds);
        self
    }

    /// Overrides the outbound SSRF policy used by blocklist reconciliation during runs (for tests).
    #[must_use]
    pub fn with_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.ssrf_policy = Some(policy);
        self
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
                execute_run_with_code_tasks(
                    &self.deps,
                    run_id,
                    self.containment_transport.clone(),
                    self.clouds.clone(),
                    self.ssrf_policy.clone(),
                    self.code_tasks.clone(),
                )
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
