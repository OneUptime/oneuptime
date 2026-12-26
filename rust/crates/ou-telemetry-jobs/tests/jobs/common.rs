//! What the tests share: the worker's stores on a test database, a clock of
//! the test's own, and a run of a job as the worker runs it.

use chrono::{DateTime, TimeZone, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_telemetry_jobs::clock::JobClock;
use ou_workers::catalog::{find_job_spec, DomainJobExecutor, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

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
        Arc::new(LocalCacheBackend::new(1000)),
    )
}

/// The rows of `pool` as a server writes them, with every hook.
pub fn service_with_hooks(pool: &PgPool) -> Result<PgService, AnyError> {
    let mut hooks = PgHookRegistry::new();
    let hook_deps = ModelHookDeps::new().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &hook_deps)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// The id of the row a person adds to `table_name`, over the hooks of a server.
pub async fn add_by_hand(pool: &PgPool, table_name: &str, row: Value) -> Result<Uuid, AnyError> {
    let service = service_with_hooks(pool)?;
    let table = find_table(table_name).ok_or("there is no such table")?;
    let row = row.as_object().cloned().ok_or("a row is an object")?;
    let person = InteractionProps::master_admin(None::<String>);
    let added = service.create(table, row, &person, Vec::new()).await?;
    let id = added.record.get("_id").and_then(Value::as_str);
    Ok(Uuid::parse_str(id.ok_or("the row has no id")?)?)
}

/// The stores of a server whose cache is `cache`.
pub fn stores_on(pool: &PgPool, cache: Arc<dyn CacheBackend>) -> ExecutorDeps {
    let mut stores = deps(pool);
    stores.cache = cache;
    stores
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

/// A ClickHouse database of the test's own holding only the baseline's
/// `tables` (each with its storage table), as `oneuptime migrate` creates
/// them; `None` to skip. The whole baseline is some seventy `ON CLUSTER`
/// statements, minutes on a busy server.
pub async fn clickhouse_with(
    tables: &[&str],
) -> Result<
    Option<(
        ou_testkit::TestClickHouseDatabase,
        ou_db_ch::ClickHouseClient,
    )>,
    AnyError,
> {
    let Some(db) = ou_testkit::TestClickHouseDatabase::reserve()? else {
        return Ok(None);
    };
    let client = ou_db_ch::testing::client_for(&db)?;
    let mut text = String::new();
    for object in ou_db_ch::ClickHouseBaseline::embedded()?.objects() {
        let name = object.name();
        if tables
            .iter()
            .any(|table| name == *table || name == format!("{table}Local"))
        {
            text.push_str(&format!(
                "-- ou:statement {name}\n{}\n\n",
                object.statement()
            ));
        }
    }
    let baseline = ou_db_ch::ClickHouseBaseline::parse(&text)?;
    let target =
        ou_db_ch::ClusterTarget::new(db.database(), ou_db_ch::testing::TEST_CLUSTER, None)?;
    ou_db_ch::apply_clickhouse_baseline(&client, &baseline, &target).await?;
    Ok(Some((db, client)))
}

/// A PostgreSQL pool pointed at a closed local port so every query fails fast.
pub fn unreachable_pool() -> Result<PgPool, sqlx::Error> {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(200))
        .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")
}

/// A ClickHouse client pointed at a closed local port so every query/insert fails fast.
pub fn unreachable_clickhouse() -> Result<ou_db_ch::ClickHouseClient, AnyError> {
    let mut cfg = ou_db_ch::ClickHouseConfig::new("http://127.0.0.1:1");
    cfg.request_timeout = std::time::Duration::from_millis(250);
    Ok(ou_db_ch::ClickHouseClient::new(cfg)?)
}
