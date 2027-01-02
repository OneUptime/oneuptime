//! With a database, a server's process keeps nothing of the runs it starts and of the jobs it
//! hands out: every process reads them there. One that kept a copy of each would grow until it
//! runs out of memory, for everybody it serves.

use crate::deleted_agents_pg_tests::send;
use crate::run_access_pg_tests::{api_key, ask_with, row, webhook_runbook, Grant, SECRET};
use crate::runs_at_work_tests::{database, runner, Server};
use axum::http::StatusCode;
use ou_base_api::{PgAuthResolver, PgAuthSettings};
use ou_runbook::{build_router, PgRunbookStore, RunbookExecutionEngine, RunbookServerState};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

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

/// An AI agent that registers, as a new one and again in its own place.
#[tokio::test]
async fn an_ai_agent_that_registers_is_not_kept() -> TestResult {
    let (_db, pool, project) = ou_testkit::or_skip!(database().await?);
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let state = RunbookServerState::new(Arc::new(engine))
        .with_pg_store(Arc::new(PgRunbookStore::new(pool)));
    state.add_telemetry_ingest_key("ingest", project);
    let state = Arc::new(state);
    let app = build_router(Arc::clone(&state));
    for (kind, mut agent) in [
        (
            "kubernetes-ai-agent-ingest",
            json!({ "clusterName": "production" }),
        ),
        (
            "resource-ai-agent-ingest",
            json!({ "resourceType": "Host", "resourceIdentifier": "web-1" }),
        ),
    ] {
        for _ in 0..2 {
            let path = format!("/{kind}/register");
            let key = [("x-oneuptime-token", "ingest")];
            let (status, registered) = send(&app, &path, &key, agent.clone()).await?;
            assert_eq!(status, StatusCode::OK, "{registered}");
            let id: Uuid = registered["agentId"].as_str().ok_or("no ID")?.parse()?;
            assert!(state.get_kubernetes_ai_agent(id).is_none());
            assert!(state.get_resource_ai_agent(id).is_none());
            agent["previousAgentKey"] = registered["agentKey"].clone();
        }
    }
    Ok(())
}

/// Every request that names a Runner reads what the Runner said of its host, before it is known
/// whether the request has the Runner's key.
#[tokio::test]
async fn a_runner_says_no_more_of_its_host_than_real_ones_do() -> TestResult {
    let (_db, pool, project) = ou_testkit::or_skip!(database().await?);
    let server = Server::new(&pool, "one").await?;
    let runner = runner(&server, project).await?;

    // A real one says far less than this: it may write to a thousand namespaces.
    let namespaces: Vec<String> = (0..1_000).map(|n| format!("team-{n:0>40}")).collect();
    let real = json!({ "hostname": "runner-1", "kubernetes": { "writeNamespaces": namespaces } });
    let longer = json!({ "hostname": "runner-1", "more": "x".repeat(64 * 1024) });
    let of_more_values = json!({ "hostname": "runner-1", "more": vec![1; 4_000] });
    for said in [&real, &longer, &of_more_values] {
        let heartbeat = json!({ "hostInfo": said });
        server.answer_runner(runner, "heartbeat", heartbeat).await?;
        let kept: Value = sqlx::query_scalar(r#"SELECT "hostInfo" FROM "Runner" WHERE "_id" = $1"#)
            .bind(runner)
            .fetch_one(&pool)
            .await?;
        assert!(kept == real, "{} bytes were kept", kept.to_string().len());
    }

    // One that an earlier release let say more works on, and that is not read.
    sqlx::query(
        r#"UPDATE "Runner" SET "name" = 'kubernetes-agent/production', "hostInfo" = $2
           WHERE "_id" = $1"#,
    )
    .bind(runner)
    .bind(json!({ "more": "x".repeat(128 * 1024) }))
    .execute(&pool)
    .await?;
    let store = server.state.store();
    for (said, known) in [(json!({}), json!({})), (json!({ "hostInfo": real }), real)] {
        let found = store.get_runner(runner).await?;
        let named = store
            .find_kubernetes_agent_runner(project, "production")
            .await?;
        for found in [found, named] {
            let read = found.ok_or("no Runner")?.host_info;
            assert!(
                read == json!({}),
                "{} bytes were read",
                read.to_string().len()
            );
        }
        server.answer_runner(runner, "heartbeat", said).await?;
        let found = store.get_runner(runner).await?;
        assert!(found.ok_or("no Runner")?.host_info == known);
    }
    Ok(())
}
