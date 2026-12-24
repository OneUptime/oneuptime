//! A project's Runner on both of the servers' ways in, on one database: the Runner ingress it
//! heartbeats to, and the code-fix routes it asks for the fixes of the code repository that
//! picks it.

use std::sync::Arc;

use axum::http::StatusCode;
use axum::Router;
use ou_ai::store::PgAiPipelinesStore;
use ou_ai::{build_app_pipelines_router, AIBillingService, AiState, AlwaysSucceedCharger};
use ou_cache::LocalCacheBackend;
use ou_runbook::{
    DefaultWorkerStepExecutor, PgRunbookServerState, PgRunbookStore, ServerSecurityConfig,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::code_fix_agent_routes::{default_provider, post_json, RecordingLlm};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const RUNNER_KEY: &str = concat!("key-of-", "the-build-box");

/// The server's Runner ingress and its code-fix routes.
fn routes(pool: &PgPool) -> [Router; 2] {
    let cache = Arc::new(LocalCacheBackend::new(64));
    let ingress = PgRunbookServerState::with_store(
        Arc::new(PgRunbookStore::new(pool.clone())),
        Arc::new(DefaultWorkerStepExecutor::default()),
        ServerSecurityConfig::default(),
        None,
        None,
        "code-fix-runner:",
        cache.clone(),
    );
    let code_fixes = AiState::with_pipeline_store(
        default_provider(),
        Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger))),
        Arc::new(RecordingLlm::default()),
        Arc::new(PgAiPipelinesStore::new(pool.clone())),
    );
    [
        ingress.router(),
        build_app_pipelines_router(Arc::new(code_fixes)),
    ]
}

/// A row of `table`: `columns`, and the values the database gives the rest.
async fn seed(pool: &PgPool, table: &str, columns: Value) -> TestResult<Uuid> {
    let mut row = columns.as_object().cloned().unwrap_or_default();
    row.insert("version".to_owned(), json!(1));
    let names: Vec<String> = row.keys().map(|name| format!("\"{name}\"")).collect();
    let names = names.join(", ");
    let sql = format!(
        r#"INSERT INTO "{table}" ({names})
           SELECT {names} FROM jsonb_populate_record(NULL::"{table}", $1) RETURNING "_id""#
    );
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(Value::Object(row))
        .fetch_one(pool)
        .await?)
}

/// A project and its Runner.
async fn runner(pool: &PgPool) -> TestResult<(Uuid, Uuid)> {
    let project = seed(pool, "Project", json!({ "name": "Acme", "slug": "acme" })).await?;
    let runner = json!({
        "projectId": project, "name": "Build box", "slug": "build-box", "key": RUNNER_KEY,
    });
    Ok((project, seed(pool, "Runner", runner).await?))
}

/// The job that watches the Runners marks one it finds gone, and tells its owners from that mark
/// that it is back (#16984): a Runner that says on the code-fix routes that it runs leaves the
/// mark where it is.
#[tokio::test]
async fn a_runner_that_says_it_runs_leaves_the_mark_that_it_was_gone() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, runner) = runner(&pool).await?;
    let picks_it = json!({
        "projectId": project, "name": "web", "slug": "web", "repositoryHostedAt": "GitHub",
        "organizationName": "acme", "repositoryName": "web", "runnerId": runner,
    });
    seed(&pool, "CodeRepository", picks_it).await?;
    sqlx::query(
        r#"UPDATE "Runner"
           SET "connectionStatus" = 'disconnected', "markedOfflineAt" = NOW() - INTERVAL '9 minutes',
               "lastAlive" = NOW() - INTERVAL '15 minutes'"#,
    )
    .execute(&pool)
    .await?;
    let [_, code_fixes] = routes(&pool);
    let alive = json!({ "aiAgentId": runner, "aiAgentKey": RUNNER_KEY });
    let (status, answer) = post_json(&code_fixes, "/api/ai-agent/alive", alive).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let standing: (String, bool, bool) = sqlx::query_as(
        r#"SELECT "connectionStatus", "lastAlive" > NOW() - INTERVAL '1 minute',
                  "markedOfflineAt" < NOW() - INTERVAL '8 minutes'
           FROM "Runner""#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(standing, ("connected".to_owned(), true, true));
    Ok(())
}

/// A Runner of a release before 14.0.103 does not say on its heartbeat whether it takes AI code
/// fixes. It does, as every release did: the fixes of the repository that picks it are handed to
/// it (#16985).
#[tokio::test]
async fn a_runner_that_does_not_say_whether_it_takes_code_fixes_is_handed_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, runner) = runner(&pool).await?;
    // Only a global Runner still has the switch that older releases had for each.
    sqlx::query(r#"UPDATE "Runner" SET "canRunCodeFixes" = FALSE"#)
        .execute(&pool)
        .await?;
    let [ingress, code_fixes] = routes(&pool);
    let heartbeat =
        json!({ "agentId": runner, "agentKey": RUNNER_KEY, "agentVersion": "14.0.102" });
    let ask = json!({ "aiAgentId": runner, "aiAgentKey": RUNNER_KEY });

    // No repository works on it: it is not told to ask, and is refused if it does.
    let told = post_json(&ingress, "/runner-ingest/heartbeat", heartbeat.clone()).await?;
    assert_eq!(told.0, StatusCode::OK, "{}", told.1);
    assert_eq!(told.1["capabilities"]["canRunCodeFixTasks"], json!(false));
    let path = "/api/ai-agent-task/get-pending-task";
    let (status, answer) = post_json(&code_fixes, path, ask.clone()).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{answer}");

    let picks_it = json!({
        "projectId": project, "name": "web", "slug": "web", "repositoryHostedAt": "GitHub",
        "organizationName": "acme", "repositoryName": "web", "runnerId": runner,
    });
    let repository = seed(&pool, "CodeRepository", picks_it).await?;
    let fix = json!({
        "projectId": project, "runType": "CodeFix", "status": "Queued",
        "codeFixTaskType": "FixException", "codeRepositoryId": repository,
    });
    let fix = seed(&pool, "AIRun", fix).await?;
    let told = post_json(&ingress, "/runner-ingest/heartbeat", heartbeat).await?;
    assert_eq!(told.0, StatusCode::OK, "{}", told.1);
    assert_eq!(told.1["capabilities"]["canRunCodeFixTasks"], json!(true));
    let (status, answer) = post_json(&code_fixes, path, ask).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["task"]["_id"], json!(fix), "{answer}");
    Ok(())
}
