//! `ou-workers` job executor for the `Runbook` queue (`Runbook:Execute`), executing queued
//! runbook ticks end-to-end through [`RunbookExecutionEngine`] and optional [`PgRunbookStore`].

use crate::engine::{RunbookExecutionEngine, RUNBOOK_EXECUTION_JOB_NAME};
use crate::governance::RunnerJobStatus;
use crate::pg_store::PgRunbookStore;
use async_trait::async_trait;
use chrono::Utc;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::WorkerRuntime;
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// Default timeout for a single non-blocking Runbook execution tick (2 minutes).
pub const DEFAULT_RUNBOOK_JOB_TIMEOUT_MS: u64 = 120_000;

/// Executes queued `Runbook:Execute` jobs from `ou_workers::WorkerRuntime` using
/// [`RunbookExecutionEngine`] and optional PostgreSQL persistence ([`PgRunbookStore`]).
#[derive(Clone)]
pub struct RunbookJobExecutor {
    engine: Arc<RunbookExecutionEngine>,
    pg_store: Option<Arc<PgRunbookStore>>,
    timeout_ms: u64,
}

impl fmt::Debug for RunbookJobExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunbookJobExecutor")
            .field("has_pg_store", &self.pg_store.is_some())
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}

impl RunbookJobExecutor {
    /// Creates an in-memory `RunbookJobExecutor` backed by `engine`.
    pub fn new(engine: Arc<RunbookExecutionEngine>) -> Self {
        Self {
            engine,
            pg_store: None,
            timeout_ms: DEFAULT_RUNBOOK_JOB_TIMEOUT_MS,
        }
    }

    /// Creates a PostgreSQL-backed `RunbookJobExecutor` that hydrates executions and
    /// runner jobs from `pg_store` before each tick and persists state changes afterward.
    pub fn with_pg_store(
        engine: Arc<RunbookExecutionEngine>,
        pg_store: Arc<PgRunbookStore>,
    ) -> Self {
        engine.set_pg_store(pg_store.clone());
        Self {
            engine,
            pg_store: Some(pg_store),
            timeout_ms: DEFAULT_RUNBOOK_JOB_TIMEOUT_MS,
        }
    }

    /// Overrides the per-job timeout registered on `WorkerRuntime`.
    pub fn with_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = timeout_ms;
        self
    }

    /// Registers this executor on `runtime` for [`RUNBOOK_EXECUTION_JOB_NAME`] (`"Runbook:Execute"`)
    /// and marks [`QueueName::Runbook`] as worked by `runtime`.
    pub fn register_on(self: &Arc<Self>, runtime: &WorkerRuntime) {
        runtime.dictionary().register_handler(
            RUNBOOK_EXECUTION_JOB_NAME,
            Some(self.timeout_ms),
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
            HandlerError::Failed(format!(
                "Runbook:Execute job payload has invalid 'runbookExecutionId' `{raw}`: {err}"
            ))
        })
    }

    /// Executes a single Runbook tick for `execution_id`, hydrating from and persisting to
    /// PostgreSQL whenever [`PgRunbookStore`] is configured.
    pub async fn execute_by_id(&self, execution_id: Uuid) -> Result<usize, HandlerError> {
        let mut pre_tick_statuses: HashMap<Uuid, RunnerJobStatus> = HashMap::new();
        if let Some(ref store) = self.pg_store {
            if let Some(exec) = store
                .get_execution(execution_id)
                .await
                .map_err(|e| HandlerError::Failed(e.to_string()))?
            {
                self.engine.upsert_execution(exec);
            }
            let jobs = store
                .list_jobs_for_execution(execution_id)
                .await
                .map_err(|e| HandlerError::Failed(e.to_string()))?;
            for (job, assigned_agent_id) in jobs {
                pre_tick_statuses.insert(job.job_id, job.status);
                self.engine.upsert_job(job, assigned_agent_id);
            }
        }

        let now = Utc::now();
        let updated = self
            .engine
            .run_execution(execution_id, now)
            .await
            .map_err(|err| HandlerError::Failed(err.to_string()))?;

        if let Some(ref store) = self.pg_store {
            let post_jobs = self.engine.jobs_for_execution(execution_id);

            // Apply explicit engine TimedOut transitions with strict source-state WHERE guards
            // BEFORE persisting the execution (`A4-T6-03`): if a Runner concurrently claimed or
            // finished a Pending job while this tick ran, the guard returns `false` and we must
            // re-hydrate rather than overwrite the job or fail the execution prematurely.
            let mut stale_timeout_race = false;
            for job in &post_jobs {
                if let Some(&before) = pre_tick_statuses.get(&job.job_id) {
                    if job.status == RunnerJobStatus::TimedOut
                        && before != RunnerJobStatus::TimedOut
                    {
                        let allowed_from: &[RunnerJobStatus] = if before == RunnerJobStatus::Pending
                        {
                            &[RunnerJobStatus::Pending]
                        } else {
                            &[RunnerJobStatus::Claimed, RunnerJobStatus::Running]
                        };
                        let err_msg = job
                            .result
                            .as_ref()
                            .and_then(|r| r.error_message.as_deref())
                            .unwrap_or("Runner job timed out.");
                        let transitioned = store
                            .timeout_job_from_status(job.job_id, allowed_from, err_msg, now)
                            .await
                            .map_err(|e| HandlerError::Failed(e.to_string()))?;
                        if !transitioned && before == RunnerJobStatus::Pending {
                            stale_timeout_race = true;
                        }
                    }
                }
            }
            if stale_timeout_race {
                if let Some(fresh_exec) = store
                    .get_execution(execution_id)
                    .await
                    .map_err(|e| HandlerError::Failed(e.to_string()))?
                {
                    self.engine.upsert_execution(fresh_exec);
                }
                let fresh_jobs = store
                    .list_jobs_for_execution(execution_id)
                    .await
                    .map_err(|e| HandlerError::Failed(e.to_string()))?;
                for (job, assigned_agent_id) in fresh_jobs {
                    self.engine.upsert_job(job, assigned_agent_id);
                }
                return Ok(updated.step_executions.len());
            }

            let applied = store
                .upsert_execution_if_active(&updated)
                .await
                .map_err(|e| HandlerError::Failed(e.to_string()))?;
            if applied {
                for job in post_jobs {
                    match pre_tick_statuses.get(&job.job_id).copied() {
                        // Brand-new job created during this tick: insert-only (`DO NOTHING` on conflict).
                        None => {
                            let claimer = self.engine.job_claimer(job.job_id);
                            store
                                .insert_job_if_new(&job, claimer, updated.next_look_at)
                                .await
                                .map_err(|e| HandlerError::Failed(e.to_string()))?;
                        }
                        // Explicit cancellation transition from an active status.
                        Some(before)
                            if job.status == RunnerJobStatus::Cancelled
                                && !before.is_terminal() =>
                        {
                            let err_msg =
                                job.result.as_ref().and_then(|r| r.error_message.as_deref());
                            store
                                .cancel_job_if_active(job.job_id, err_msg, now)
                                .await
                                .map_err(|e| HandlerError::Failed(e.to_string()))?;
                        }
                        // Existing Pending/Claimed/Running/terminal job unchanged (or TimedOut already applied):
                        // NEVER overwrite PG row so concurrent Runner claim/lease/result updates stay intact.
                        Some(_) => {}
                    }
                }
            } else {
                // Another replica already finalized (e.g. Cancelled) this execution
                // while we ran. Do not persist newly created active jobs; cancel any
                // in-memory jobs and re-hydrate the authoritative terminal state.
                self.engine.cancel_jobs_for_execution(execution_id);
                if let Some(terminal) = store
                    .get_execution(execution_id)
                    .await
                    .map_err(|e| HandlerError::Failed(e.to_string()))?
                {
                    self.engine.upsert_execution(terminal);
                }
            }
        }

        Ok(updated.step_executions.len())
    }
}

#[async_trait]
impl WorkerJobHandler for RunbookJobExecutor {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        if ctx.deadline.has_passed() {
            return Err(HandlerError::Timeout(
                "Runbook:Execute job deadline passed before execution started".to_owned(),
            ));
        }
        let execution_id = Self::parse_execution_id(&ctx.payload)?;
        self.execute_by_id(execution_id).await.map(|_| ())
    }
}

#[async_trait]
impl DomainJobExecutor for RunbookJobExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if ctx.deadline.has_passed() {
            return Err(HandlerError::Timeout(
                "Runbook:Execute job deadline passed before execution started".to_owned(),
            ));
        }
        let execution_id = Self::parse_execution_id(&ctx.payload)?;
        let steps = self.execute_by_id(execution_id).await?;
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
        let exec = Arc::new(RunbookJobExecutor::new(Arc::clone(&engine)).with_timeout_ms(30_000));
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
                step_type: RunbookStepType::HttpRequest,
                script: String::new(),
                payload: json!({}),
                runner_id: None,
                resource_ai_agent_id: None,
                cluster_identifier: None,
                resource_identifier: None,
                external_mcp_server_id: None,
                secret_variable_names: Vec::new(),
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
