//! What the tests share: the worker's stores on a test database, a clock of
//! the test's own, and a run of a job as the worker runs it.

use chrono::{DateTime, TimeZone, Utc};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_telemetry_jobs::clock::JobClock;
use ou_workers::catalog::{find_job_spec, DomainJobExecutor, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::ExecutorDeps;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;
pub type AnyError = Box<dyn std::error::Error>;

/// A clock that always reads `at`.
#[derive(Debug, Clone, Copy)]
pub struct FixedClock(pub DateTime<Utc>);

impl JobClock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        self.0
    }
}

/// A UTC instant, or an error when the fields name none.
pub fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> Result<DateTime<Utc>, AnyError> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, 0)
        .single()
        .ok_or_else(|| format!("no such time {y}-{mo}-{d} {h}:{mi}").into())
}

/// The worker's stores on `pool`, with a service with no hooks and an
/// in-process cache.
pub fn deps(pool: &PgPool) -> ExecutorDeps {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    ExecutorDeps::new(
        pool.clone(),
        Arc::new(service),
        Arc::new(ou_cache::LocalCacheBackend::new(1000)),
    )
}

/// A deadline that has passed already.
pub fn passed_deadline() -> JobDeadline {
    let deadline = JobDeadline::none();
    deadline.end(DeadlineReason::Shutdown(
        "the server is shutting down".into(),
    ));
    deadline
}

/// Runs `executor` as the worker runs the catalog's job `name`, until
/// `deadline`.
pub async fn run_job(
    executor: &dyn DomainJobExecutor,
    name: &str,
    deadline: JobDeadline,
) -> Result<Result<JobExecutionResult, HandlerError>, AnyError> {
    let spec = find_job_spec(name, false).ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(name, spec.queue, json!({}), deadline);
    Ok(executor.execute(spec, &ctx).await)
}

/// Runs `sql` on `pool` with its foreign keys and triggers off, as a test
/// writes rows whose project is not there.
pub async fn write_unchecked(pool: &PgPool, sql: &str) -> Result<(), sqlx::Error> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .execute(&mut *conn)
        .await?;
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    Ok(())
}
