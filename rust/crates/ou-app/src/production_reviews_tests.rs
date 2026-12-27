//! Tests covering GitHub App wiring, env warning logging, and unreachable-DB
//! error paths in `production_reviews.rs`.

use super::{
    ask, register_executors, ReviewJobs, FIND_PULL_REQUESTS_TO_REVIEW_JOB_NAME,
    REVIEW_PULL_REQUESTS_JOB_NAME,
};
use crate::database::AppDatabase;
use crate::datastores::Datastores;
use async_trait::async_trait;
use ou_ai::code_task::telemetry::{LogLine, LogSearch, TelemetryReads, TraceSpan};
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_config::EnvSource;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_runtime::StartupGate;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug)]
struct StubLlm;

#[async_trait]
impl ProjectLlm for StubLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData("stub".to_string()))
    }
}

#[derive(Debug)]
struct StubProfiles;

#[async_trait]
impl TelemetryReads for StubProfiles {
    async fn trace_spans(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _trace_id: &str,
        _limit: u32,
    ) -> Result<Vec<TraceSpan>, DbError> {
        Ok(Vec::new())
    }

    async fn log_lines(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _search: &LogSearch,
    ) -> Result<Vec<LogLine>, DbError> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn production_reviews_github_app_wiring_warnings_and_dead_pool_errors() -> TestResult {
    crate::test_logged();
    let Some((db, _pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let parsed = url::Url::parse(db.url())?;
    let env = EnvSource::from_pairs([
        ("DATABASE_HOST", parsed.host_str().unwrap_or("127.0.0.1")),
        ("DATABASE_PORT", &parsed.port().unwrap_or(5432).to_string()),
        ("DATABASE_USERNAME", parsed.username()),
        ("DATABASE_PASSWORD", parsed.password().unwrap_or_default()),
        ("DATABASE_NAME", parsed.path().trim_start_matches('/')),
        ("CLICKHOUSE_HOST", "127.0.0.1"),
        ("CLICKHOUSE_PORT", "58123"),
        ("CLICKHOUSE_USER", "default"),
        ("CLICKHOUSE_PASSWORD", "password"),
        ("BLOB_STORE_BACKEND", "memory"),
        ("GITHUB_APP_ID", "12345"),
        ("GITHUB_APP_PRIVATE_KEY", "test-pem-key"),
        ("GITHUB_APP_NAME", "oneuptime-test-bot"),
        ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "not-a-bool"),
    ]);

    let mut ds = Datastores::connect(&env, Duration::from_secs(5)).await?;
    let app_db = AppDatabase::new(&env, &ds)?;

    // Exercises `ask` + `hosts` with GitHubApp + warning path in `code_hosts`.
    let _ask = ask(&env, &ds, &app_db);

    // Swap in an unreachable pool so both registered executors surface HandlerError::Failed.
    let dead_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(25))
        .connect_lazy("postgres://127.0.0.1:1/unused")?;
    ds.postgres.close().await;
    ds.postgres = dead_pool.clone();
    let dead_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(dead_pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let deps = ExecutorDeps::new(dead_pool, Arc::clone(&dead_service), ds.cache_backend());
    let jobs = ReviewJobs {
        env: &env,
        datastores: &ds,
        database: &app_db,
        llm: Arc::new(StubLlm),
        profiles: Arc::new(StubProfiles),
        server_products: ServerProducts::new(dead_service, "", false),
        gate: StartupGate::new("OneUptime", "postgres"),
        dashboard_url: "http://localhost/dashboard".to_string(),
        product_name: "OneUptime".to_string(),
    };
    assert!(format!("{jobs:?}").contains("ReviewJobs"));

    let mut executors = DomainExecutorRegistry::ported_only();
    let reviews = register_executors(&mut executors, &deps, jobs);

    let deadline = JobDeadline::with_timeout(Duration::from_secs(10));
    for name in [
        FIND_PULL_REQUESTS_TO_REVIEW_JOB_NAME,
        REVIEW_PULL_REQUESTS_JOB_NAME,
    ] {
        let spec = find_job_spec(name, false).ok_or("production review job spec missing")?;
        let ctx = WorkerJobContext::new(name, spec.queue, json!({}), deadline.clone());
        assert!(
            executors.resolve(spec).execute(spec, &ctx).await.is_err(),
            "{name} should error on unreachable database"
        );
    }
    // None was begun.
    reviews.finish().await;
    Ok(())
}
