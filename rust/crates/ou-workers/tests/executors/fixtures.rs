//! What the executor tests share: the stores a job is given, and running a job
//! as the worker runs it.

use async_trait::async_trait;
use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    DbError, InteractionProps, PgHooks, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_schema_ir::PgTableDescriptor;
use ou_workers::catalog::{find_job_spec, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::{CronRunReport, DeadlineReason, JobDeadline};
use ou_workers::{register_executors, ExecutorDeps, WorkerRuntime};
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The stores a job is given: `pool`, a service with `hooks` registered, and an
/// in-process cache that is also the publisher.
pub fn deps(
    pool: &PgPool,
    hooks: Vec<(&'static str, Arc<dyn PgHooks>)>,
) -> (ExecutorDeps, Arc<LocalCacheBackend>) {
    let mut service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    for (table, hook) in hooks {
        service.register_hooks(table, hook);
    }
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let deps = ExecutorDeps::new(pool.clone(), Arc::new(service), cache.clone())
        .with_pubsub(cache.clone());
    (deps, cache)
}

/// Runs `job_name` as the worker does: the executor the registry resolves for
/// its catalog entry, never the stub.
pub async fn run_job(
    deps: &ExecutorDeps,
    job_name: &str,
    deadline: JobDeadline,
) -> Result<JobExecutionResult, Box<dyn std::error::Error>> {
    let (stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut registry, deps);
    let spec = find_job_spec(job_name, false).ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext {
        job_name: job_name.to_string(),
        queue: spec.queue,
        payload: json!({}),
        deadline,
        report: CronRunReport::new(),
        attempt: 1,
    };
    let result = registry.resolve(spec).execute(spec, &ctx).await;
    assert_eq!(stub.execution_count(job_name), 0, "{job_name} ran the stub");
    Ok(result?)
}

/// Runs `job_name` with no deadline, expecting it to fail.
pub async fn run_job_failing(
    deps: &ExecutorDeps,
    job_name: &str,
) -> Result<HandlerError, Box<dyn std::error::Error>> {
    match run_job(deps, job_name, JobDeadline::none()).await {
        Ok(result) => Err(format!("{job_name} did not fail: {}", result.summary).into()),
        Err(err) => Ok(*err.downcast::<HandlerError>()?),
    }
}

/// Hooks that refuse a write of one record, or end a run's deadline when a
/// record is written.
#[derive(Debug, Default)]
pub struct WriteHooks {
    /// Creates whose `field` is `value` are refused.
    pub refuse_create: Option<(&'static str, String)>,
    /// Updates setting `status` to this are refused.
    pub refuse_update_to_status: Option<&'static str>,
    /// Updates of this record fail once written.
    pub fail_after_update_of: Option<Uuid>,
    /// Ended on the first create.
    pub end_on_create: Option<JobDeadline>,
}

#[async_trait]
impl PgHooks for WriteHooks {
    async fn on_before_create(
        &self,
        _table: &'static PgTableDescriptor,
        data: PgRow,
        _props: &InteractionProps,
    ) -> Result<PgRow, DbError> {
        if let Some(deadline) = &self.end_on_create {
            deadline.end(DeadlineReason::Timeout("time is up".to_string()));
        }
        if let Some((field, value)) = &self.refuse_create {
            if data.get(*field) == Some(&json!(value)) {
                return Err(DbError::BadData("the test refuses this record".to_string()));
            }
        }
        Ok(data)
    }

    async fn on_before_update(
        &self,
        _table: &'static PgTableDescriptor,
        data: PgRow,
        _props: &InteractionProps,
    ) -> Result<PgRow, DbError> {
        if let Some(status) = self.refuse_update_to_status {
            if data.get("status") == Some(&json!(status)) {
                return Err(DbError::BadData("the test refuses this status".to_string()));
            }
        }
        Ok(data)
    }

    async fn on_update_success(
        &self,
        _table: &'static PgTableDescriptor,
        id: Uuid,
        _affected: u64,
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        if self.fail_after_update_of == Some(id) {
            return Err(DbError::BadData("the test fails this record".to_string()));
        }
        Ok(())
    }
}
