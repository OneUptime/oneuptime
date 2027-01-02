//! With a database, a server's process keeps nothing of the runs it starts and of the jobs it
//! hands out: every process reads them there. One that kept a copy of each would grow until it
//! runs out of memory, for everybody it serves.

use crate::run_access_pg_tests::{api_key, ask_with, row, webhook_runbook, Grant, SECRET};
use axum::http::StatusCode;
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_runbook::{build_router, PgRunbookStore, RunbookExecutionEngine, RunbookServerState};
use serde_json::json;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A runbook that is run by a person and by its webhook, whose webhook key is made, shown and
/// replaced, and that is deleted in the end.
#[tokio::test]
async fn a_runbook_is_read_from_the_database_each_time_and_not_kept() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let engine = Arc::new(engine);
    let resolver = PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(SECRET.to_string()),
            previous_encryption_secret: None,
            billing_enabled: false,
            subscription_plans: Vec::new(),
            mcp_oauth_enabled: false,
            enterprise_edition: false,
        },
        SECRET.to_string(),
    );
    let state = RunbookServerState::new(Arc::clone(&engine))
        .with_pg_store(Arc::new(PgRunbookStore::new(pool.clone())))
        .with_auth_resolver(Arc::new(resolver));
    let app = build_router(Arc::new(state));

    let project = json!({ "name": "Acme", "slug": "acme" });
    let project = row(&pool, "Project", project).await?;
    let label = json!({ "projectId": project, "name": "api", "slug": "api", "color": "#000000" });
    let label = row(&pool, "Label", label).await?;
    let runbook = webhook_runbook(&pool, project, "recover", label, None).await?;
    let owner = Grant {
        permission: "ProjectOwner",
        is_block: false,
        labels: &[],
    };
    let key = api_key(&pool, project, &[owner]).await?;

    let mut webhook_key = String::new();
    for path in ["run", "webhook-secret", "webhook-secret-reset", "webhook"] {
        let asked = match path {
            "webhook-secret-reset" => format!("webhook-secret/{runbook}/reset"),
            "webhook" => format!("webhook/{runbook}/{webhook_key}"),
            _ => format!("{path}/{runbook}"),
        };
        let (status, answer) = ask_with(&app, project, ("apikey", &key), &asked).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        assert!(engine.get_runbook(runbook).is_none(), "{path} kept it");
        if let Some(key) = answer["secretKey"].as_str() {
            webhook_key = key.to_owned();
        }
    }

    // Deleted through the API: nobody starts it any more, whoever has its webhook's address
    // neither.
    sqlx::query(r#"UPDATE "Runbook" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(runbook)
        .execute(&pool)
        .await?;
    for asked in [
        format!("run/{runbook}"),
        format!("webhook-secret/{runbook}"),
        format!("webhook/{runbook}/{webhook_key}"),
    ] {
        let (status, answer) = ask_with(&app, project, ("apikey", &key), &asked).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{asked}: {answer}");
    }
    let runs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunbookExecution""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(runs, 2);
    Ok(())
}
