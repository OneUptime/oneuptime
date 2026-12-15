//! `ou-workers` job executor for the `Runbook` queue (`Runbook:Execute`), executing queued
//! runbook ticks end-to-end through [`RunbookExecutionEngine`] and optional [`PgRunbookStore`].

use crate::engine::{RunbookExecutionEngine, RUNBOOK_EXECUTION_JOB_NAME};
use crate::pg_store::PgRunbookStore;
use async_trait::async_trait;
use chrono::Utc;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::WorkerRuntime;
use serde_json::Value;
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
                self.engine.upsert_job(job, assigned_agent_id);
            }
        }

        let updated = self
            .engine
            .run_execution(execution_id, Utc::now())
            .await
            .map_err(|err| HandlerError::Failed(err.to_string()))?;

        if let Some(ref store) = self.pg_store {
            let applied = store
                .upsert_execution_if_active(&updated)
                .await
                .map_err(|e| HandlerError::Failed(e.to_string()))?;
            if applied {
                for job in self.engine.jobs_for_execution(execution_id) {
                    let claimer = self.engine.job_claimer(job.job_id);
                    store
                        .upsert_job(&job, claimer, updated.next_look_at)
                        .await
                        .map_err(|e| HandlerError::Failed(e.to_string()))?;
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
