//! The job of the `Runbook` queue (`Runbook:Execute`), which takes a runbook's run as far as it
//! goes ([`RunbookExecutionEngine`]).

use crate::engine::{EngineError, RunbookExecutionEngine};
use crate::pg_store::PgRunbookStore;
use async_trait::async_trait;
use ou_jobs::RUNBOOK_EXECUTION_JOB_NAME;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::WorkerRuntime;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

/// The longest one job may be at a run. A run holds its steps to their own time limits, and how
/// many steps it has is not known here: this only ends a job that would never end by itself.
const RUN_JOB_TIMEOUT_MS: u64 = 30 * 24 * 60 * 60 * 1_000;

/// Works on the runs of runbooks as `ou_workers::WorkerRuntime` takes their jobs.
#[derive(Debug, Clone)]
pub struct RunbookJobExecutor {
    engine: Arc<RunbookExecutionEngine>,
}

impl RunbookJobExecutor {
    /// Works on the runs `engine` keeps.
    pub fn new(engine: Arc<RunbookExecutionEngine>) -> Self {
        Self { engine }
    }

    /// Works on the runs kept in PostgreSQL, which `engine` reads and writes through `pg_store`.
    pub fn with_pg_store(
        engine: Arc<RunbookExecutionEngine>,
        pg_store: Arc<PgRunbookStore>,
    ) -> Self {
        engine.set_pg_store(pg_store);
        Self::new(engine)
    }

    /// Registers this executor on `runtime` for [`RUNBOOK_EXECUTION_JOB_NAME`] (`"Runbook:Execute"`)
    /// and marks [`QueueName::Runbook`] as worked by `runtime`.
    pub fn register_on(self: &Arc<Self>, runtime: &WorkerRuntime) {
        runtime.dictionary().register_handler(
            RUNBOOK_EXECUTION_JOB_NAME,
            Some(RUN_JOB_TIMEOUT_MS),
            Arc::clone(self) as Arc<dyn WorkerJobHandler>,
        );
        runtime.also_work(QueueName::Runbook);
    }

    /// Extracts `runbookExecutionId` from either a `WorkerRuntime` job envelope
    /// (`{ jobName, data: { runbookExecutionId } }`) or a flat `{ runbookExecutionId }` payload.
    pub fn parse_execution_id(payload: &Value) -> Result<Uuid, HandlerError> {
        let raw = payload
            .get("data")
            .and_then(|d| d.get("runbookExecutionId"))
            .or_else(|| payload.get("runbookExecutionId"))
            .or_else(|| {
                payload
                    .get("data")
                    .and_then(|d| d.get("runbook_execution_id"))
            })
            .or_else(|| payload.get("runbook_execution_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                HandlerError::Failed(
                    "Runbook:Execute job payload is missing required 'runbookExecutionId'"
                        .to_owned(),
                )
            })?;

        Uuid::parse_str(raw).map_err(|err| {
            HandlerError::failed_because(
                format!(
                    "Runbook:Execute job payload has invalid 'runbookExecutionId' `{raw}`: {err}"
                ),
                &err,
            )
        })
    }

    /// Takes the run `execution_id` as far as it goes, and answers how many steps it has.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn execute_by_id(&self, execution_id: Uuid) -> Result<usize, HandlerError> {
        self.engine
            .work_on_run(execution_id)
            .await
            .map(|run| run.step_executions.len())
            .map_err(|err| HandlerError::caused_by(&err))
    }

    /// Does a job: takes its run as far as it goes. A run deleted since it was queued is no work.
    async fn do_job(&self, ctx: &WorkerJobContext) -> Result<(Uuid, usize), HandlerError> {
        if ctx.deadline.has_passed() {
            return Err(HandlerError::Timeout(
                "Runbook:Execute job deadline passed before execution started".to_owned(),
            ));
        }
        let execution_id = Self::parse_execution_id(&ctx.payload)?;
        match self.engine.work_on_run(execution_id).await {
            Ok(run) => Ok((execution_id, run.step_executions.len())),
            Err(EngineError::ExecutionNotFound) => {
                tracing::warn!(%execution_id, "a runbook's run is gone, so its job does nothing");
                Ok((execution_id, 0))
            }
            Err(err) => Err(HandlerError::caused_by(&err)),
        }
    }
}

#[async_trait]
impl WorkerJobHandler for RunbookJobExecutor {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        self.do_job(&ctx).await.map(|_| ())
    }
}

#[async_trait]
impl DomainJobExecutor for RunbookJobExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let (execution_id, steps) = self.do_job(ctx).await?;
        Ok(JobExecutionResult {
            records_processed: u64::try_from(steps).unwrap_or(0),
            summary: format!("runbook execution {execution_id} ticked"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Runbook, RunbookStep, RunbookTriggerType, StartRunbookRequest};
    use crate::governance::RunbookStepType;
    use chrono::Utc;
    use ou_config::EnvSource;
    use ou_workers::catalog::core_job_catalog;
    use ou_workers::execution::{
        DeadlineReason, InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder,
        JobDeadline,
    };
    use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
    use ou_workers::{InMemoryQueueBackend, WorkerConfig};
    use serde_json::json;
    use std::time::Duration;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn runbook_job_executor_covers_parsing_registration_deadlines_and_execution() -> TestResult
    {
        let (raw_engine, _queue) = RunbookExecutionEngine::in_memory();
        let engine = Arc::new(raw_engine);
        let exec = Arc::new(RunbookJobExecutor::new(Arc::clone(&engine)));
        assert!(format!("{exec:?}").contains("RunbookJobExecutor"));

        let proj_id = Uuid::new_v4();
        let rb_id = Uuid::new_v4();
        let now = Utc::now();
        engine.upsert_runbook(Runbook {
            id: rb_id,
            project_id: proj_id,
            name: "Worker Exec Test".to_string(),
            is_enabled: true,
            is_webhook_enabled: false,
            webhook_secret_key: None,
            steps: vec![RunbookStep {
                id: "s1".to_string(),
                name: "Quick HTTP".to_string(),
                step_type: RunbookStepType::HttpRequest.into(),
                script: String::new(),
                payload: json!({}),
                runner_id: None,
                claim_timeout_ms: Some(5_000),
                timeout_in_ms: 10_000,
                continue_on_error: false,
                order: None,
                require_approval_before_running: false,
                require_approval: false,
            }],
            next_scheduled_run_at: None,
            schedule_interval_secs: None,
        });
        let started = engine
            .start_execution(
                StartRunbookRequest {
                    project_id: proj_id,
                    runbook_id: rb_id,
                    trigger_type: RunbookTriggerType::Manual,
                    trigger_details: None,
                    inputs_body: None,
                    raw_body_len: None,
                    incident_id: None,
                    alert_id: None,
                    scheduled_maintenance_id: None,
                    triggered_by_user_id: None,
                },
                now,
            )
            .await?;
        let exec_id = started.id;

        // parse_execution_id: envelope, flat, snake_case, missing, invalid UUID
        assert_eq!(
            RunbookJobExecutor::parse_execution_id(&json!({
                "jobName": RUNBOOK_EXECUTION_JOB_NAME,
                "data": { "runbookExecutionId": exec_id.to_string() }
            }))?,
            exec_id
        );
        assert_eq!(
            RunbookJobExecutor::parse_execution_id(&json!({
                "runbookExecutionId": exec_id.to_string()
            }))?,
            exec_id
        );
        assert_eq!(
            RunbookJobExecutor::parse_execution_id(&json!({
                "data": { "runbook_execution_id": exec_id.to_string() }
            }))?,
            exec_id
        );
        assert_eq!(
            RunbookJobExecutor::parse_execution_id(&json!({
                "runbook_execution_id": exec_id.to_string()
            }))?,
            exec_id
        );
        assert!(RunbookJobExecutor::parse_execution_id(&json!({})).is_err());
        assert!(RunbookJobExecutor::parse_execution_id(&json!({
            "runbookExecutionId": "not-a-uuid"
        }))
        .is_err());

        // register_on wires handler and marks Runbook queue as driven
        let runtime = WorkerRuntime::new(
            WorkerConfig::from_env(&EnvSource::new()),
            Arc::new(InMemoryQueueBackend::default()),
            Arc::new(InMemoryCronLeaseStore::default()),
            Arc::new(ou_cache::LocalCacheBackend::new(64)),
            Arc::new(InMemoryProcessRegistry::default()),
            Arc::new(InMemoryRunRecorder::default()),
            Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
                InMemoryOwnerProbeRunner::new(),
            ))),
        );
        exec.register_on(&runtime);
        assert!(runtime
            .dictionary()
            .get_handler(RUNBOOK_EXECUTION_JOB_NAME)
            .is_some());
        assert!(runtime.driven_queues().contains(&QueueName::Runbook));

        // Expired deadline refused by both WorkerJobHandler::run and DomainJobExecutor::execute
        let expired = JobDeadline::with_timeout(Duration::ZERO);
        expired.end(DeadlineReason::Timeout("expired".to_string()));
        let exp_ctx = WorkerJobContext::new(
            RUNBOOK_EXECUTION_JOB_NAME,
            QueueName::Runbook,
            json!({ "runbookExecutionId": exec_id.to_string() }),
            expired,
        );
        assert!(exec.run(exp_ctx.clone()).await.is_err());
        let spec = core_job_catalog().first().ok_or("catalog non-empty")?;
        assert!(exec.execute(spec, &exp_ctx).await.is_err());

        // Live execution through WorkerJobHandler::run and DomainJobExecutor::execute
        let ok_ctx = WorkerJobContext::new(
            RUNBOOK_EXECUTION_JOB_NAME,
            QueueName::Runbook,
            json!({ "runbookExecutionId": exec_id.to_string() }),
            JobDeadline::with_timeout(Duration::from_secs(30)),
        );
        exec.run(ok_ctx.clone()).await?;
        let res = exec.execute(spec, &ok_ctx).await?;
        assert!(res.summary.contains(&exec_id.to_string()));

        // Missing execution id -> Failed
        assert!(exec.execute_by_id(Uuid::new_v4()).await.is_err());

        Ok(())
    }
}
