//! Live PostgreSQL + ClickHouse integration tests for the code agent's production telemetry
//! endpoints (`/api/ai-agent-data/get-telemetry-tools`, `/api/ai-agent-data/run-telemetry-tool`),
//! `CodeAgentTelemetryScope`, run limits & atomic tool-call counting (`reserve_code_agent_tool_call`),
//! `ReadAudience` narrowing, and all 7 scoped `CodeAgentTelemetryTools` (#14464).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_fix::agent_telemetry::MAX_TELEMETRY_TOOL_OUTPUT_CHARS;
use ou_ai::code_fix::telemetry_scope::TelemetryScope;
use ou_ai::governance::{AIBillingService, AlwaysSucceedCharger};
use ou_ai::llm::LLMClient;
use ou_ai::store::pg::PgAiStore;
use ou_ai::{
    build_app_pipelines_router, AiPipelineStore, AiState, ClickHouseQueryClient,
    HttpClickHouseQueryClient, LLMProviderConfig, PgAiPipelinesStore,
};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tower::ServiceExt;
use uuid::Uuid;

use crate::shared_reads::{fields, install};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn default_provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: ou_ai::llm::LlmType::OpenAI,
        api_key: Some("test-key".to_string()),
        base_url: None,
        model_name: Some("gpt-4o-mini".to_string()),
        azure_api_version: None,
        is_global_provider: true,
        request_timeout_in_seconds: None,
    }
}

fn precise(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

fn to_the_second(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

async fn post_json(app: &Router, uri: &str, body: Value) -> TestResult<(StatusCode, Value)> {
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await?;
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed))
}

async fn build_pg_app(
    pool: PgPool,
    clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
) -> (Router, Arc<PgAiPipelinesStore>, Arc<TelemetryScope>) {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let store = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&service),
    ));
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
    let ai_billing = AiBilling::new(
        ai_store.clone(),
        RechargeGuard::without_valkey(),
        false,
        None,
    );
    let scope = Arc::new(TelemetryScope::new(Arc::clone(&service), pool));
    let cache = Arc::new(LocalCacheBackend::new(256));
    let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));
    let llm = Arc::new(LLMClient::new());
    let mut state = AiState::with_pipeline_store(default_provider(), billing, llm, store.clone())
        .with_log_store(ai_store.clone())
        .with_live_billing(ai_billing, ai_store)
        .with_telemetry_scope(Arc::clone(&scope));
    if let Some(ch) = clickhouse {
        state = state.with_clickhouse_client(ch);
    }
    (build_app_pipelines_router(Arc::new(state)), store, scope)
}

async fn seed_project(pool: &PgPool, project_id: Uuid, name: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, '4242', now(), now())"#,
    )
    .bind(project_id)
    .bind(name)
    .bind(format!("{name}-{project_id}"))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_agent(pool: &PgPool, project_id: Uuid, agent_id: Uuid, key: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "AIAgent" ("_id", "version", "key", "name", "slug", "aiAgentVersion", "projectId")
           VALUES ($1, 1, $2, 'Code Agent', $3, '1.0.0', $4)"#,
    )
    .bind(agent_id)
    .bind(key)
    .bind(format!("agent-{agent_id}"))
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_repo(
    pool: &PgPool,
    project_id: Uuid,
    repo_id: Uuid,
    name: &str,
    repo_name: &str,
    installation_id: Option<&str>,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "CodeRepository"
           ("_id", "projectId", "name", "slug", "organizationName", "repositoryName",
            "repositoryHostedAt", "gitHubAppInstallationId", "mainBranchName", "version",
            "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 'acme', $5, 'GitHub', $6, 'main', 1, now(), now())"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("{repo_name}-{repo_id}"))
    .bind(repo_name)
    .bind(installation_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_service(pool: &PgPool, project_id: Uuid, service_id: Uuid, name: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(service_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("{name}-{service_id}"))
    .execute(pool)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn seed_run(
    pool: &PgPool,
    run_id: Uuid,
    project_id: Uuid,
    run_type: &str,
    status: &str,
    agent_id: Option<Uuid>,
    task_type: Option<&str>,
    repo_id: Option<Uuid>,
    started_at: Option<DateTime<Utc>>,
    exception_id: Option<Uuid>,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "AIRun"
           ("_id", "version", "projectId", "runType", "status", "aiAgentId",
            "codeFixTaskType", "codeRepositoryId", "startedAt",
            "triggeredByTelemetryExceptionId", "toolCallCount", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 0, now(), now())"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(run_type)
    .bind(status)
    .bind(agent_id)
    .bind(task_type)
    .bind(repo_id)
    .bind(started_at)
    .bind(exception_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn read_run_counts(pool: &PgPool, run_id: Uuid) -> TestResult<(i64, Option<DateTime<Utc>>)> {
    let row = sqlx::query(
        r#"SELECT COALESCE("toolCallCount", 0)::bigint AS cnt, "lastHeartbeatAt"
           FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    Ok((row.try_get("cnt")?, row.try_get("lastHeartbeatAt")?))
}

/// Scripted ClickHouse client for testing failed-read 200 error results and 12,000-char clipping.
#[derive(Debug)]
struct ScriptedClickHouse {
    calls: AtomicUsize,
}

#[async_trait]
impl ClickHouseQueryClient for ScriptedClickHouse {
    async fn query_json_rows(&self, _sql: &str) -> Result<Vec<Value>, String> {
        let idx = self.calls.fetch_add(1, Ordering::SeqCst);
        if idx == 0 {
            Err("clickhouse connection reset".to_string())
        } else {
            // Return 10 spans each named with ~2,000 chars so the written tree exceeds 12,000 chars.
            let name = "x".repeat(2_000);
            Ok((0..10)
                .map(|i| {
                    json!({
                        "spanId": format!("span-{i}"),
                        "name": format!("row-{i}-{name}"),
                        "durationUnixNano": 1_000_000,
                        "statusCode": 1,
                    })
                })
                .collect())
        }
    }
}

struct LiveClickHouse {
    _database: TestClickHouseDatabase,
    client: ClickHouseClient,
    reader: Arc<dyn ClickHouseQueryClient>,
}

impl LiveClickHouse {
    async fn fresh() -> TestResult<Option<Self>> {
        let Some((database, client)) = fresh_clickhouse().await? else {
            return Ok(None);
        };
        let server = database.server();
        let reader = Arc::new(HttpClickHouseQueryClient::new(
            server.base_url.clone(),
            server.username.clone(),
            server.password.clone(),
            database.database(),
        )?);
        Ok(Some(Self {
            _database: database,
            client,
            reader,
        }))
    }

    async fn insert(&self, table: &str, rows: &[Value]) -> TestResult {
        let payload: String = rows.iter().map(|r| format!("{r}\n")).collect();
        self.client
            .insert_json_each_row_bytes(table, payload.as_bytes())
            .await?;
        Ok(())
    }
}

#[tokio::test]
async fn telemetry_routes_enforce_run_scope_validation_and_limits_on_postgres() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };

    let project_a = Uuid::new_v4();
    let project_b = Uuid::new_v4();
    seed_project(&pool, project_a, "alpha").await?;
    seed_project(&pool, project_b, "beta").await?;
    // Set project limits: 2 tool calls, 5 model calls, 10_000 tokens, 30 minutes.
    sqlx::query(
        r#"UPDATE "Project"
           SET "aiRunMaxToolCalls" = 2,
               "aiRunMaxModelCalls" = 5,
               "aiRunMaxTokens" = 10000,
               "aiRunTimeLimitInMinutes" = 30
           WHERE "_id" = $1"#,
    )
    .bind(project_a)
    .execute(&pool)
    .await?;

    let agent_a = Uuid::new_v4();
    let agent_a_key = "telemetry-live-key-a-1234567890";
    let agent_other = Uuid::new_v4();
    let agent_other_key = "telemetry-live-key-other-123456";
    seed_agent(&pool, project_a, agent_a, agent_a_key).await?;
    seed_agent(&pool, project_a, agent_other, agent_other_key).await?;

    // Connected multi-service repo: matches both service "cart-api" (via name) and "checkout"
    // (via repositoryName). Second repo "payments" prevents only-repository fallback.
    let checkout_repo = Uuid::new_v4();
    let payments_repo = Uuid::new_v4();
    let empty_repo = Uuid::new_v4();
    let disconnected_repo = Uuid::new_v4();
    seed_repo(
        &pool,
        project_a,
        checkout_repo,
        "cart-api",
        "checkout",
        Some("4242"),
    )
    .await?;
    seed_repo(
        &pool,
        project_a,
        payments_repo,
        "payments",
        "payments",
        Some("4242"),
    )
    .await?;
    seed_repo(&pool, project_a, empty_repo, "empty", "empty", Some("4242")).await?;
    seed_repo(
        &pool,
        project_a,
        disconnected_repo,
        "disconnected",
        "disconnected",
        None,
    )
    .await?;

    let cart_svc = Uuid::new_v4();
    let checkout_svc = Uuid::new_v4();
    let payments_svc = Uuid::new_v4();
    seed_service(&pool, project_a, cart_svc, "cart-api").await?;
    seed_service(&pool, project_a, checkout_svc, "checkout").await?;
    seed_service(&pool, project_a, payments_svc, "payments").await?;

    let scripted = Arc::new(ScriptedClickHouse {
        calls: AtomicUsize::new(0),
    });
    let (app, store, _scope) = build_pg_app(pool.clone(), Some(scripted)).await;

    // 1. Missing/invalid taskId & toolName
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-telemetry-tools",
        json!({ "aiAgentId": agent_a, "aiAgentKey": agent_a_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!("taskId is required"));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({ "aiAgentId": agent_a, "aiAgentKey": agent_a_key, "taskId": "not-a-uuid" }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!("taskId is required"));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({
            "aiAgentId": agent_a,
            "aiAgentKey": agent_a_key,
            "taskId": Uuid::new_v4(),
            "toolName": "   "
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!("toolName is required"));

    // 2. Missing run and cross-project run answer identically ("Task not found").
    let run_b = Uuid::new_v4();
    seed_run(
        &pool,
        run_b,
        project_b,
        "CodeFix",
        "Running",
        Some(agent_a),
        Some("FixException"),
        None,
        Some(Utc::now()),
        None,
    )
    .await?;
    for id in [Uuid::new_v4(), run_b] {
        let (st, body) = post_json(
            &app,
            "/api/ai-agent-data/get-telemetry-tools",
            json!({ "aiAgentId": agent_a, "aiAgentKey": agent_a_key, "taskId": id }),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["message"], json!("Task not found"));
    }

    // 3. Non-CodeFix runType, non-Running status, claimed by another agent.
    let non_code_fix = Uuid::new_v4();
    seed_run(
        &pool,
        non_code_fix,
        project_a,
        "AskAI",
        "Running",
        Some(agent_a),
        None,
        None,
        Some(Utc::now()),
        None,
    )
    .await?;
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-telemetry-tools",
        json!({ "aiAgentId": agent_a, "aiAgentKey": agent_a_key, "taskId": non_code_fix }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!("Production telemetry is only served for code-fix runs")
    );

    let queued_run = Uuid::new_v4();
    seed_run(
        &pool,
        queued_run,
        project_a,
        "CodeFix",
        "Queued",
        Some(agent_a),
        Some("FixException"),
        Some(checkout_repo),
        None,
        None,
    )
    .await?;
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-telemetry-tools",
        json!({ "aiAgentId": agent_a, "aiAgentKey": agent_a_key, "taskId": queued_run }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!("This task is not running (status: Queued) — production telemetry is only served for claimed, running tasks")
    );

    let other_agents_run = Uuid::new_v4();
    seed_run(
        &pool,
        other_agents_run,
        project_a,
        "CodeFix",
        "Running",
        Some(agent_other),
        Some("FixException"),
        Some(checkout_repo),
        Some(Utc::now()),
        None,
    )
    .await?;
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-telemetry-tools",
        json!({ "aiAgentId": agent_a, "aiAgentKey": agent_a_key, "taskId": other_agents_run }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!("This task is claimed by a different agent — production telemetry is only served to the agent that claimed the run")
    );

    // 4. Offer refusals: unsupported taskType, no repo, disconnected repo, no services mapped.
    let offer_refusals = [
        (
            Some("WriteRegressionTest"),
            Some(checkout_repo),
            "Production telemetry is offered to reviews and to fixes of an exception, a slow trace or an incident, and this task is none of them.",
        ),
        (
            Some("FixException"),
            None,
            "This task works in no repository OneUptime knows, so there are no services whose telemetry it may read.",
        ),
        (
            Some("FixException"),
            Some(disconnected_repo),
            "This task's repository is no longer connected to the project through the GitHub App, so OneUptime cannot tell which services it serves.",
        ),
        (
            Some("FixException"),
            Some(empty_repo),
            "No service of this project whose telemetry a pull request may show maps to acme/empty: none of their recent stack traces runs through its files, none is named like it, and the project has other repositories. There is no production telemetry to read for it.",
        ),
    ];
    for (task_type, repo_id, expected_reason) in offer_refusals {
        let run_id = Uuid::new_v4();
        seed_run(
            &pool,
            run_id,
            project_a,
            "CodeFix",
            "Running",
            Some(agent_a),
            task_type,
            repo_id,
            Some(Utc::now()),
            None,
        )
        .await?;
        let (st, list) = post_json(
            &app,
            "/api/ai-agent-data/get-telemetry-tools",
            json!({ "aiAgentId": agent_a, "aiAgentKey": agent_a_key, "taskId": run_id }),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{list}");
        assert_eq!(list["tools"], json!([]));
        assert_eq!(list["repository"], Value::Null);
        assert_eq!(list["services"], json!([]));
        assert_eq!(list["reason"], json!(expected_reason));
        assert_eq!(list["limits"]["maxToolCalls"], json!(2));

        let (st, refused) = post_json(
            &app,
            "/api/ai-agent-data/run-telemetry-tool",
            json!({
                "aiAgentId": agent_a,
                "aiAgentKey": agent_a_key,
                "taskId": run_id,
                "toolName": "search_logs",
                "arguments": {}
            }),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(refused["message"], json!(expected_reason));
    }

    // 5. Valid scoped run: list tools, verify validation costs 0 calls, verify error result &
    //    clipping & heartbeat & atomic tool call cap.
    let good_run = Uuid::new_v4();
    seed_run(
        &pool,
        good_run,
        project_a,
        "CodeFix",
        "Running",
        Some(agent_a),
        Some("GitHubPullRequestReview"),
        Some(checkout_repo),
        Some(Utc::now()),
        None,
    )
    .await?;

    let (st, list) = post_json(
        &app,
        "/api/ai-agent-data/get-telemetry-tools",
        json!({ "aiAgentId": agent_a, "aiAgentKey": agent_a_key, "taskId": good_run }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert_eq!(list["repository"], json!("acme/checkout"));
    assert_eq!(list["reason"], Value::Null);
    let tool_names: Vec<&str> = list["tools"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|t| t.get("name").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        tool_names,
        vec![
            "find_production_exceptions",
            "query_traces",
            "get_trace",
            "search_logs",
            "query_metrics",
            "find_production_incidents",
            "recent_deploys",
        ]
    );
    let svc_names: Vec<&str> = list["services"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|s| s.get("name").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(svc_names, vec!["cart-api", "checkout"]);
    assert_eq!(list["limits"]["toolCallsUsed"], json!(0));
    assert_eq!(list["limits"]["maxToolCalls"], json!(2));
    assert_eq!(list["limits"]["maxModelCalls"], json!(5));
    assert_eq!(list["limits"]["maxTokens"], json!(10_000));
    assert_eq!(list["limits"]["timeLimitInMinutes"], json!(30));
    assert!(list["budget"].is_object());

    // Unknown tool, non-object args, missing serviceId, and foreign serviceId all return 400
    // and cost 0 tool calls.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({
            "aiAgentId": agent_a,
            "aiAgentKey": agent_a_key,
            "taskId": good_run,
            "toolName": "drop_table",
            "arguments": {}
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("\"drop_table\" is not a production telemetry tool. The tools are:"),
        "{body}"
    );

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({
            "aiAgentId": agent_a,
            "aiAgentKey": agent_a_key,
            "taskId": good_run,
            "toolName": "search_logs",
            "arguments": ["not", "an", "object"]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        json!("The arguments of search_logs must be a JSON object.")
    );

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({
            "aiAgentId": agent_a,
            "aiAgentKey": agent_a_key,
            "taskId": good_run,
            "toolName": "search_logs",
            "arguments": {}
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("This repository serves 2 services: pass serviceId"),
        "{body}"
    );

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({
            "aiAgentId": agent_a,
            "aiAgentKey": agent_a_key,
            "taskId": good_run,
            "toolName": "search_logs",
            "arguments": { "serviceId": payments_svc }
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("is not one of the services this repository serves"),
        "{body}"
    );
    assert_eq!(read_run_counts(&pool, good_run).await?, (0, None));

    // Call #1: ClickHouse fails -> answered as 200 error result, counts as 1 call, updates heartbeat.
    let (st, call1) = post_json(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({
            "aiAgentId": agent_a,
            "aiAgentKey": agent_a_key,
            "taskId": good_run,
            "toolName": "get_trace",
            "arguments": { "traceId": "trace-1", "serviceId": cart_svc }
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{call1}");
    assert_eq!(
        call1["output"],
        json!("Error: get_trace could not read production telemetry (clickhouse connection reset). Continue with what you have.")
    );
    assert_eq!(call1["rowCount"], json!(0));
    assert_eq!(call1["citationLabel"], json!("get_trace"));
    assert_eq!(call1["isTruncated"], json!(false));
    assert_eq!(call1["limits"]["toolCallsUsed"], json!(1));
    let (cnt1, hb1) = read_run_counts(&pool, good_run).await?;
    assert_eq!(cnt1, 1);
    assert!(hb1.is_some(), "heartbeat must be stamped after a tool call");

    // Call #2: Giant ClickHouse result -> clipped at MAX_TELEMETRY_TOOL_OUTPUT_CHARS with notice.
    let (st, call2) = post_json(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({
            "aiAgentId": agent_a,
            "aiAgentKey": agent_a_key,
            "taskId": good_run,
            "toolName": "get_trace",
            "arguments": { "traceId": "trace-1", "serviceId": "cart-api" }
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{call2}");
    let out2 = call2["output"].as_str().unwrap_or_default();
    assert!(
        out2.ends_with(
            "\n… [truncated: narrow the query - a shorter window, one service, fewer paths]"
        ),
        "expected clipping notice, got tail: {}",
        &out2[out2.len().saturating_sub(120)..]
    );
    assert!(
        out2.len() > MAX_TELEMETRY_TOOL_OUTPUT_CHARS,
        "clipped output should contain 12k prefix + notice"
    );
    assert_eq!(call2["isTruncated"], json!(true));
    assert_eq!(call2["limits"]["toolCallsUsed"], json!(2));
    assert_eq!(read_run_counts(&pool, good_run).await?.0, 2);

    // Call #3: Tool call limit reached -> 400 refusal, count stays 2.
    let (st, call3) = post_json(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({
            "aiAgentId": agent_a,
            "aiAgentKey": agent_a_key,
            "taskId": good_run,
            "toolName": "search_logs",
            "arguments": { "serviceId": cart_svc }
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{call3}");
    let msg3 = call3["message"].as_str().unwrap_or_default();
    assert!(
        msg3.starts_with("This run has made 2 tool calls")
            && msg3.ends_with(" Finish with what you have."),
        "{msg3}"
    );
    assert_eq!(read_run_counts(&pool, good_run).await?.0, 2);

    // Direct atomic reservation check at cap returns false.
    assert!(
        !store
            .reserve_code_agent_tool_call(
                &good_run.to_string(),
                Some(&agent_a.to_string()),
                Some(2)
            )
            .await?
    );

    // 6. Time limit, model calls limit, and tokens limit refusals.
    let expired_run = Uuid::new_v4();
    seed_run(
        &pool,
        expired_run,
        project_a,
        "CodeFix",
        "Running",
        Some(agent_a),
        Some("FixException"),
        Some(checkout_repo),
        Some(Utc::now() - Duration::minutes(35)),
        None,
    )
    .await?;
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({
            "aiAgentId": agent_a,
            "aiAgentKey": agent_a_key,
            "taskId": expired_run,
            "toolName": "search_logs",
            "arguments": { "serviceId": cart_svc }
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("This run has reached its time limit of 30 minutes"),
        "{body}"
    );

    let model_capped_run = Uuid::new_v4();
    seed_run(
        &pool,
        model_capped_run,
        project_a,
        "CodeFix",
        "Running",
        Some(agent_a),
        Some("FixException"),
        Some(checkout_repo),
        Some(Utc::now()),
        None,
    )
    .await?;
    for _ in 0..5 {
        sqlx::query(
            r#"INSERT INTO "LlmLog"
               ("version", "projectId", "status", "createdAt", "modelName", "totalTokens",
                "cachedInputTokens", "cacheCreationTokens", "costInUSDCents", "wasBilled",
                "feature", "aiRunId")
               VALUES (1, $1, 'Success', now(), 'gpt-4o-mini', 100, 0, 0, 0, false, 'CodeFix', $2)"#,
        )
        .bind(project_a)
        .bind(model_capped_run)
        .execute(&pool)
        .await?;
    }
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({
            "aiAgentId": agent_a,
            "aiAgentKey": agent_a_key,
            "taskId": model_capped_run,
            "toolName": "search_logs",
            "arguments": { "serviceId": cart_svc }
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("This run has made 5 model calls"),
        "{body}"
    );

    let token_capped_run = Uuid::new_v4();
    seed_run(
        &pool,
        token_capped_run,
        project_a,
        "CodeFix",
        "Running",
        Some(agent_a),
        Some("FixException"),
        Some(checkout_repo),
        Some(Utc::now()),
        None,
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmLog"
           ("version", "projectId", "status", "createdAt", "modelName", "totalTokens",
            "cachedInputTokens", "cacheCreationTokens", "costInUSDCents", "wasBilled",
            "feature", "aiRunId")
           VALUES (1, $1, 'Success', now(), 'gpt-4o-mini', 10000, 0, 0, 0, false, 'CodeFix', $2)"#,
    )
    .bind(project_a)
    .bind(token_capped_run)
    .execute(&pool)
    .await?;
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({
            "aiAgentId": agent_a,
            "aiAgentKey": agent_a_key,
            "taskId": token_capped_run,
            "toolName": "search_logs",
            "arguments": { "serviceId": cart_svc }
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("This run has used this project's limit of 10,000 tokens"),
        "{body}"
    );

    Ok(())
}

#[tokio::test]
async fn all_seven_scoped_telemetry_tools_query_real_postgres_and_clickhouse_within_scope(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(ch) = LiveClickHouse::fresh().await? else {
        return Ok(());
    };

    let project_id = Uuid::new_v4();
    seed_project(&pool, project_id, "shop").await?;
    let agent_id = Uuid::new_v4();
    let agent_key = "live-seven-tools-agent-key-1234";
    seed_agent(&pool, project_id, agent_id, agent_key).await?;

    let checkout_repo = Uuid::new_v4();
    let payments_repo = Uuid::new_v4();
    seed_repo(
        &pool,
        project_id,
        checkout_repo,
        "cart-api",
        "checkout",
        Some("4242"),
    )
    .await?;
    seed_repo(
        &pool,
        project_id,
        payments_repo,
        "payments-secret",
        "payments-secret",
        Some("4242"),
    )
    .await?;

    let cart_svc = Uuid::new_v4();
    let checkout_svc = Uuid::new_v4();
    let foreign_svc = Uuid::new_v4();
    seed_service(&pool, project_id, cart_svc, "cart-api").await?;
    seed_service(&pool, project_id, checkout_svc, "checkout").await?;
    seed_service(&pool, project_id, foreign_svc, "payments-secret").await?;

    let run_id = Uuid::new_v4();
    seed_run(
        &pool,
        run_id,
        project_id,
        "CodeFix",
        "Running",
        Some(agent_id),
        Some("GitHubPullRequestReview"),
        Some(checkout_repo),
        Some(Utc::now()),
        None,
    )
    .await?;

    let now = Utc::now();

    // --- 1. Exceptions (PG TelemetryException + CH ExceptionItemV3, including merged group) ---
    let exc_primary = Uuid::new_v4();
    let exc_merged = Uuid::new_v4();
    let exc_foreign = Uuid::new_v4();
    let cart_stack = "TypeError: Cannot read properties of undefined (reading 'cents')\n    at chargeCard (/app/src/cart/total.ts:42:11)";
    let foreign_stack =
        "TypeError: Secret vault crash\n    at chargeCard (/app/src/cart/total.ts:42:11)";
    sqlx::query(
        r#"INSERT INTO "TelemetryException"
           ("_id", "version", "projectId", "primaryEntityId", "exceptionType", "message",
            "stackTrace", "fingerprint", "occuranceCount", "firstSeenAt", "lastSeenAt",
            "isArchived", "isResolved", "mergedIntoTelemetryExceptionId")
           VALUES
           ($1, 1, $4, $5, 'TypeError', 'Cannot read cents', $8, 'fp-cart-1', 120, now() - interval '2 days', now() - interval '10 minutes', false, false, NULL),
           ($2, 1, $4, $5, 'TypeError', 'Cannot read cents (merged)', $8, 'fp-cart-merged', 30, now() - interval '2 days', now() - interval '5 minutes', false, false, $1),
           ($3, 1, $4, $6, 'TypeError', 'Secret vault crash', $7, 'fp-foreign-1', 9999, now() - interval '2 days', now() - interval '1 minute', false, false, NULL)"#,
    )
    .bind(exc_primary)
    .bind(exc_merged)
    .bind(exc_foreign)
    .bind(project_id)
    .bind(cart_svc)
    .bind(foreign_svc)
    .bind(foreign_stack)
    .bind(cart_stack)
    .execute(&pool)
    .await?;

    let exc_row = |svc: Uuid, fp: &str, trace: &str, at: DateTime<Utc>| {
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": svc.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": precise(at),
            "timeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
            "exceptionType": "TypeError",
            "message": "boom",
            "stackTrace": cart_stack,
            "fingerprint": fp,
            "traceId": trace,
            "spanId": "span-ex",
            "sessionId": "",
            "userId": "",
            "duplicateOf": "",
            "attributes": {},
            "entityKeys": [],
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "retentionDate": to_the_second(at + Duration::days(15)),
            "createdAt": to_the_second(at),
        })
    };
    ch.insert(
        "ExceptionItemV3",
        &[
            exc_row(
                cart_svc,
                "fp-cart-1",
                "trace-exc-older",
                now - Duration::hours(2),
            ),
            exc_row(
                cart_svc,
                "fp-cart-merged",
                "trace-exc-latest",
                now - Duration::minutes(15),
            ),
            exc_row(
                foreign_svc,
                "fp-foreign-1",
                "trace-foreign",
                now - Duration::minutes(5),
            ),
        ],
    )
    .await?;

    // --- 2 & 3. Traces & Spans (SpanItemV3) ---
    let span_row = |svc: Uuid,
                    trace_id: &str,
                    span_id: &str,
                    parent_span_id: Option<&str>,
                    name: &str,
                    at: DateTime<Utc>,
                    dur_ms: i64,
                    status_code: i32,
                    has_exception: bool,
                    is_root: bool| {
        let end = at + Duration::milliseconds(dur_ms);
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": svc.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "startTime": precise(at),
            "endTime": precise(end),
            "startTimeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
            "endTimeUnixNano": end.timestamp_nanos_opt().unwrap_or_default(),
            "durationUnixNano": dur_ms * 1_000_000,
            "traceId": trace_id,
            "spanId": span_id,
            "sessionId": "",
            "parentSpanId": parent_span_id,
            "attributes": {},
            "entityKeys": [],
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "events": "[]",
            "links": "[]",
            "statusCode": status_code,
            "statusMessage": if status_code == 2 { "Internal error" } else { "" },
            "name": name,
            "kind": "SPAN_KIND_SERVER",
            "hasException": has_exception,
            "isRootSpan": is_root,
            "isLlmSpan": false,
            "llmInputTokens": 0,
            "llmOutputTokens": 0,
            "llmTotalTokens": 0,
            "llmCost": 0.0,
            "llmConversationId": "",
            "llmCallKind": "",
            "llmIssues": [],
            "llmUserMessagePreview": "",
            "retentionDate": to_the_second(at + Duration::days(15)),
            "createdAt": to_the_second(at),
        })
    };
    let trace_start = now - Duration::minutes(10);
    ch.insert(
        "SpanItemV3",
        &[
            span_row(
                cart_svc,
                "trace-1",
                "span-root",
                None,
                "POST /checkout",
                trace_start,
                250,
                2,
                true,
                true,
            ),
            // Foreign service sits in the middle of trace-1: must be omitted by get_trace!
            span_row(
                foreign_svc,
                "trace-1",
                "span-foreign",
                Some("span-root"),
                "POST /secret-charge",
                trace_start + Duration::milliseconds(20),
                100,
                1,
                false,
                false,
            ),
            // Scoped second service is a child of the foreign span: promoted to root in get_trace!
            span_row(
                checkout_svc,
                "trace-1",
                "span-child",
                Some("span-foreign"),
                "process_order",
                trace_start + Duration::milliseconds(30),
                40,
                1,
                false,
                false,
            ),
            span_row(
                cart_svc,
                "trace-2",
                "span-health",
                None,
                "GET /health",
                now - Duration::minutes(8),
                10,
                1,
                false,
                true,
            ),
            span_row(
                foreign_svc,
                "trace-foreign-only",
                "span-f-root",
                None,
                "POST /checkout",
                now - Duration::minutes(7),
                900,
                2,
                true,
                true,
            ),
        ],
    )
    .await?;

    // --- 4. Logs (LogItemV3) ---
    let log_row = |svc: Uuid, sev: &str, body: &str, trace: &str, at: DateTime<Utc>| {
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": svc.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": precise(at),
            "timeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
            "severityText": sev,
            "severityNumber": if sev == "ERROR" { 17 } else { 9 },
            "attributes": {},
            "entityKeys": [],
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "traceId": trace,
            "spanId": "span-root",
            "sessionId": "",
            "body": body,
            "retentionDate": to_the_second(at + Duration::days(15)),
            "createdAt": to_the_second(at),
        })
    };
    ch.insert(
        "LogItemV3",
        &[
            log_row(
                cart_svc,
                "ERROR",
                "cart total failed for order 42",
                "trace-1",
                now - Duration::minutes(9),
            ),
            log_row(
                cart_svc,
                "INFO",
                "cart health ok",
                "trace-2",
                now - Duration::minutes(8),
            ),
            log_row(
                foreign_svc,
                "ERROR",
                "cart total failed in secret vault",
                "trace-foreign-only",
                now - Duration::minutes(7),
            ),
        ],
    )
    .await?;

    // --- 5. Metrics (PG MetricType + MetricTypeService, CH MetricItemV3) ---
    let cart_metric_id = Uuid::new_v4();
    let foreign_metric_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MetricType" ("_id", "version", "projectId", "name", "unit", "description")
           VALUES
           ($1, 1, $3, 'checkout.latency_ms', 'ms', 'Checkout request latency'),
           ($2, 1, $3, 'payments.secret_metric', 'count', 'Secret payment metric')"#,
    )
    .bind(cart_metric_id)
    .bind(foreign_metric_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MetricTypeService" ("metricTypeId", "serviceId")
           VALUES ($1, $2), ($3, $4)"#,
    )
    .bind(cart_metric_id)
    .bind(cart_svc)
    .bind(foreign_metric_id)
    .bind(foreign_svc)
    .execute(&pool)
    .await?;

    let metric_row = |svc: Uuid, val: f64, route: &str, at: DateTime<Utc>| {
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": svc.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "name": "checkout.latency_ms",
            "time": precise(at),
            "timeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
            "attributes": { "env": "prod", "route": route },
            "entityKeys": [],
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "value": val,
            "bucketCounts": [],
            "explicitBounds": [],
            "retentionDate": to_the_second(at + Duration::days(15)),
            "createdAt": to_the_second(at),
        })
    };
    ch.insert(
        "MetricItemV3",
        &[
            metric_row(cart_svc, 100.0, "/checkout", now - Duration::minutes(12)),
            metric_row(cart_svc, 200.0, "/checkout", now - Duration::minutes(6)),
            metric_row(foreign_svc, 9999.0, "/secret", now - Duration::minutes(6)),
        ],
    )
    .await?;

    // --- 6. Incidents (PG Incident + IncidentService + prior AIRun linked to repo) ---
    let state_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'Investigating', 'investigating', 1, '#ff0000')"#,
    )
    .bind(state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'Critical', 'critical', 1, '#ff0000')"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let inc_service = Uuid::new_v4();
    let inc_fix = Uuid::new_v4();
    let inc_private = Uuid::new_v4();
    let inc_foreign = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
            "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "isPrivate",
            "rootCause", "createdAt")
           VALUES
           ($1, 1, $5, 'Checkout outage', 'inc-1', $6, $7, 1, 'INC-1', false, 'Bug in src/cart/total.ts', now() - interval '2 hours'),
           ($2, 1, $5, 'Prior fix incident', 'inc-2', $6, $7, 2, 'INC-2', false, 'Fixed by repo run', now() - interval '3 hours'),
           ($3, 1, $5, 'Private HR incident', 'inc-3', $6, $7, 3, 'INC-3', true, 'Bug in src/cart/total.ts', now() - interval '1 hour'),
           ($4, 1, $5, 'Foreign vault outage', 'inc-4', $6, $7, 4, 'INC-4', false, 'Bug in src/cart/total.ts', now() - interval '1 hour')"#,
    )
    .bind(inc_service)
    .bind(inc_fix)
    .bind(inc_private)
    .bind(inc_foreign)
    .bind(project_id)
    .bind(state_id)
    .bind(sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentService" ("incidentId", "serviceId")
           VALUES ($1, $4), ($1, $5), ($2, $4), ($3, $5)"#,
    )
    .bind(inc_service)
    .bind(inc_private)
    .bind(inc_foreign)
    .bind(cart_svc)
    .bind(foreign_svc)
    .execute(&pool)
    .await?;
    // Link inc_fix ONLY through a prior AIRun in checkout_repo (no IncidentService row).
    sqlx::query(
        r#"INSERT INTO "AIRun"
           ("_id", "version", "projectId", "runType", "status", "codeRepositoryId",
            "triggeredByIncidentId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3, $4, now() - interval '3 hours', now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(checkout_repo)
    .bind(inc_fix)
    .execute(&pool)
    .await?;

    // --- 7. Recent deploys (CH ChangeEventV1 + before/after SpanItemV3 for SUSPECT verdict) ---
    let deploy_at = now - Duration::minutes(45);
    let change_row = |svc: Uuid, title: &str, sha: &str| {
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": svc.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": precise(deploy_at),
            "eventType": "deployment",
            "title": title,
            "description": "Production deploy",
            "attributes": {
                "source": "github",
                "commit_sha": sha,
                "version": "v2.4.0",
                "environment": "production"
            },
            "retentionDate": to_the_second(deploy_at + Duration::days(30)),
            "createdAt": to_the_second(deploy_at),
        })
    };
    ch.insert(
        "ChangeEventV1",
        &[
            change_row(cart_svc, "Deploy cart-api v2.4.0", "abcdef1234567890"),
            change_row(
                foreign_svc,
                "Deploy payments-secret v9.9.9",
                "9999999999999999",
            ),
        ],
    )
    .await?;
    // Seed 60 healthy spans before deploy and 60 failing spans right after deploy on cart_svc
    // (>= MIN_SPANS_PER_WINDOW = 50) so check_impact judges the deploy SUSPECT.
    let mut deploy_spans = Vec::new();
    for i in 0..60 {
        deploy_spans.push(span_row(
            cart_svc,
            &format!("pre-deploy-{i}"),
            &format!("pre-s-{i:04}"),
            None,
            "POST /cart",
            deploy_at - Duration::minutes(20) + Duration::seconds(i * 10),
            20,
            1,
            false,
            true,
        ));
        deploy_spans.push(span_row(
            cart_svc,
            &format!("post-deploy-{i}"),
            &format!("post-s-{i:04}"),
            None,
            "POST /cart",
            deploy_at + Duration::minutes(5) + Duration::seconds(i * 10),
            600,
            2,
            true,
            true,
        ));
    }
    ch.insert("SpanItemV3", &deploy_spans).await?;

    install();
    let (app, _store, _scope) = build_pg_app(pool.clone(), Some(ch.reader)).await;

    let call = |tool: &'static str, arguments: Value| {
        let app = app.clone();
        async move {
            post_json(
                &app,
                "/api/ai-agent-data/run-telemetry-tool",
                json!({
                    "aiAgentId": agent_id,
                    "aiAgentKey": agent_key,
                    "taskId": run_id,
                    "toolName": tool,
                    "arguments": arguments,
                }),
            )
            .await
        }
    };

    // Tool 1: find_production_exceptions
    let (st, res) = call(
        "find_production_exceptions",
        json!({ "paths": ["src/cart/total.ts"], "functionName": "chargeCard", "days": 7 }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{res}");
    let out = res["output"].as_str().unwrap_or_default();
    assert!(out.contains("TypeError"), "{out}");
    assert!(out.contains("trace-exc-latest"), "{out}");
    assert!(out.contains("cart-api"), "{out}");
    assert!(!out.contains("Secret vault crash"), "foreign leaked: {out}");
    assert!(!out.contains("payments-secret"), "foreign leaked: {out}");
    assert_eq!(res["rowCount"], json!(1), "{res}");
    assert_eq!(res["limits"]["toolCallsUsed"], json!(1));

    // Tool 2: query_traces
    let (st, res) = call(
        "query_traces",
        json!({
            "serviceId": cart_svc,
            "nameSearchText": "checkout",
            "hasException": true,
            "rootOnly": true,
            "startTime": (now - Duration::hours(1)).to_rfc3339_opts(SecondsFormat::Secs, true),
            "endTime": (now + Duration::minutes(1)).to_rfc3339_opts(SecondsFormat::Secs, true),
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{res}");
    let out = res["output"].as_str().unwrap_or_default();
    assert!(out.contains("POST /checkout"), "{out}");
    assert!(out.contains("errorCount=1"), "{out}");
    assert!(
        out.starts_with(&format!(
            "Service \"cart-api\" ({cart_svc}):\nTrace analytics by name (p95Duration), "
        )),
        "{out}"
    );
    // The other service's span took 900 ms.
    assert_eq!(fields(out, "p95Ms"), ["250"], "{out}");
    assert!(
        !out.contains("GET /health"),
        "non-matching span leaked: {out}"
    );
    assert_eq!(res["rowCount"], json!(1), "{res}");
    assert!(
        res["citationLabel"]
            .as_str()
            .is_some_and(|label| label.starts_with("Trace analytics by name")
                && label.ends_with(" · cart-api")),
        "{res}"
    );

    // Tool 3: get_trace
    let (st, res) = call("get_trace", json!({ "traceId": "trace-1" })).await?;
    assert_eq!(st, StatusCode::OK, "{res}");
    let out = res["output"].as_str().unwrap_or_default();
    assert!(out.contains("POST /checkout"), "{out}");
    assert!(out.contains("process_order"), "{out}");
    assert!(
        !out.contains("POST /secret-charge"),
        "foreign span leaked: {out}"
    );
    assert!(!out.contains("payments-secret"), "foreign leaked: {out}");
    assert_eq!(res["rowCount"], json!(2), "{res}");

    // Tool 4: search_logs
    let (st, res) = call(
        "search_logs",
        json!({
            "serviceId": cart_svc,
            "severityTexts": ["ERROR"],
            "bodySearchText": "cart total failed",
            "startTime": (now - Duration::hours(1)).to_rfc3339_opts(SecondsFormat::Secs, true),
            "endTime": (now + Duration::minutes(1)).to_rfc3339_opts(SecondsFormat::Secs, true),
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{res}");
    let out = res["output"].as_str().unwrap_or_default();
    assert!(out.contains("cart total failed for order 42"), "{out}");
    assert!(!out.contains("secret vault"), "foreign log leaked: {out}");
    assert!(!out.contains("cart health ok"), "INFO log leaked: {out}");
    assert_eq!(res["rowCount"], json!(1), "{res}");

    // Tool 5a: query_metrics (list metrics for cart_svc)
    let (st, res) = call("query_metrics", json!({ "serviceId": cart_svc })).await?;
    assert_eq!(st, StatusCode::OK, "{res}");
    let out = res["output"].as_str().unwrap_or_default();
    assert!(out.contains("checkout.latency_ms"), "{out}");
    assert!(
        !out.contains("payments.secret_metric"),
        "foreign metric leaked: {out}"
    );
    assert_eq!(res["rowCount"], json!(1), "{res}");

    // Tool 5b: query_metrics: the metric as it went on, each value with its time (#18045).
    let (st, res) = call(
        "query_metrics",
        json!({
            "serviceId": cart_svc,
            "metricName": "checkout.latency_ms",
            "attributes": { "env": "prod" },
            "groupBy": ["route"],
            "aggregationType": "Avg",
            "startTime": (now - Duration::hours(1)).to_rfc3339_opts(SecondsFormat::Secs, true),
            "endTime": (now + Duration::minutes(1)).to_rfc3339_opts(SecondsFormat::Secs, true),
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{res}");
    let out = res["output"].as_str().unwrap_or_default();
    assert_eq!(fields(out, "series"), ["route=/checkout"], "{out}");
    assert_eq!(fields(out, "min"), ["100"], "{out}");
    assert_eq!(fields(out, "latest"), ["200"], "{out}");
    assert_eq!(res["rowCount"], json!(1), "{res}");
    let of_the_hour = json!({
        "serviceId": cart_svc,
        "metricName": "checkout.latency_ms",
        "startTime": (now - Duration::hours(1)).to_rfc3339_opts(SecondsFormat::Secs, true),
    });
    let (_, res) = call("query_metrics", of_the_hour).await?;
    let out = res["output"].as_str().unwrap_or_default();
    // The newest first.
    assert_eq!(fields(out, "value"), ["200", "100"], "{out}");
    assert_eq!(fields(out, "timestamp").len(), 2, "{out}");

    // Without a time, the logs of the last hour are read, the newest first.
    let (_, logs) = call("search_logs", json!({ "serviceId": cart_svc })).await?;
    let logs = logs["output"].as_str().unwrap_or_default();
    assert_eq!(
        fields(logs, "body"),
        ["cart health ok", "cart total failed for order 42"],
        "{logs}"
    );

    // Tool 6a: find_production_incidents (path match)
    let (st, res) = call(
        "find_production_incidents",
        json!({ "paths": ["src/cart/total.ts"], "days": 90 }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{res}");
    let out = res["output"].as_str().unwrap_or_default();
    assert!(out.contains("Checkout outage"), "{out}");
    assert!(out.contains("INC-1"), "{out}");
    assert!(
        !out.contains("Private HR incident"),
        "private leaked: {out}"
    );
    assert!(
        !out.contains("Foreign vault outage"),
        "foreign incident leaked: {out}"
    );
    assert!(
        !out.contains("payments-secret"),
        "foreign service leaked in linkedBy: {out}"
    );
    assert_eq!(res["rowCount"], json!(1), "{res}");

    // Tool 6b: find_production_incidents (unfiltered -> includes fix-linked incident too)
    let (st, res) = call("find_production_incidents", json!({ "days": 90 })).await?;
    assert_eq!(st, StatusCode::OK, "{res}");
    let out = res["output"].as_str().unwrap_or_default();
    assert!(out.contains("Checkout outage"), "{out}");
    assert!(out.contains("Prior fix incident"), "{out}");
    assert!(
        !out.contains("Private HR incident"),
        "private leaked: {out}"
    );
    assert!(
        !out.contains("Foreign vault outage"),
        "foreign leaked: {out}"
    );
    assert_eq!(res["rowCount"], json!(2), "{res}");

    // Tool 7: recent_deploys
    let (st, res) = call("recent_deploys", json!({ "days": 7 })).await?;
    assert_eq!(st, StatusCode::OK, "{res}");
    let out = res["output"].as_str().unwrap_or_default();
    assert!(out.contains("Deploy cart-api v2.4.0"), "{out}");
    assert!(out.contains("abcdef1"), "{out}");
    assert!(out.contains("SUSPECT"), "{out}");
    assert!(
        !out.contains("payments-secret"),
        "foreign deploy leaked: {out}"
    );
    assert_eq!(res["rowCount"], json!(1), "{res}");
    assert_eq!(res["limits"]["toolCallsUsed"], json!(11));
    assert_eq!(read_run_counts(&pool, run_id).await?.0, 11);

    Ok(())
}

#[tokio::test]
async fn read_audience_narrows_services_and_incidents_for_pull_request_tasks() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };

    let project_id = Uuid::new_v4();
    seed_project(&pool, project_id, "audience-co").await?;
    let agent_id = Uuid::new_v4();
    let agent_key = "audience-live-agent-key-1234567";
    seed_agent(&pool, project_id, agent_id, agent_key).await?;

    let checkout_repo = Uuid::new_v4();
    let other_repo = Uuid::new_v4();
    seed_repo(
        &pool,
        project_id,
        checkout_repo,
        "public-svc",
        "restricted-svc",
        Some("4242"),
    )
    .await?;
    seed_repo(
        &pool,
        project_id,
        other_repo,
        "other",
        "other",
        Some("4242"),
    )
    .await?;

    let public_svc = Uuid::new_v4();
    let restricted_svc = Uuid::new_v4();
    seed_service(&pool, project_id, public_svc, "public-svc").await?;
    seed_service(&pool, project_id, restricted_svc, "restricted-svc").await?;

    // Set up label-scoped permissions so the project's ReadAudience sets aside resources
    // carrying `restricted_label` for the Ops team (unlabeled resources remain readable by
    // everyone, while `restricted_label` resources are hidden unless named by the task itself).
    let team_id = Uuid::new_v4();
    let restricted_label = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Ops', 'ops')"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'Restricted', 'restricted', '#aa0000')"#,
    )
    .bind(restricted_label)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for perm in ["ReadService", "ReadProjectIncident"] {
        let perm_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
               VALUES ($1, 1, $2, $3, $4, false, 'All')"#,
        )
        .bind(perm_id)
        .bind(project_id)
        .bind(team_id)
        .bind(perm)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(perm_id)
        .bind(restricted_label)
        .execute(&pool)
        .await?;
    }
    sqlx::query(r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ($1, $2)"#)
        .bind(restricted_svc)
        .bind(restricted_label)
        .execute(&pool)
        .await?;

    let state_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'Investigating', 'inv', 1, '#ff0000')"#,
    )
    .bind(state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'High', 'high', 1, '#ff0000')"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let inc_public = Uuid::new_v4();
    let inc_restricted = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
            "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "isPrivate", "createdAt")
           VALUES
           ($1, 1, $3, 'Public outage', 'inc-pub', $4, $5, 1, 'INC-1', false, now() - interval '1 hour'),
           ($2, 1, $3, 'Restricted team outage', 'inc-res', $4, $5, 2, 'INC-2', false, now() - interval '1 hour')"#,
    )
    .bind(inc_public)
    .bind(inc_restricted)
    .bind(project_id)
    .bind(state_id)
    .bind(sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentService" ("incidentId", "serviceId")
           VALUES ($1, $3), ($2, $3)"#,
    )
    .bind(inc_public)
    .bind(inc_restricted)
    .bind(public_svc)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
        .bind(inc_restricted)
        .bind(restricted_label)
        .execute(&pool)
        .await?;

    let (app, _store, _scope) = build_pg_app(pool.clone(), None).await;

    // 1. Pull request review run: ReadAudience hides `restricted-svc` and `inc_unlabeled`.
    let review_run = Uuid::new_v4();
    seed_run(
        &pool,
        review_run,
        project_id,
        "CodeFix",
        "Running",
        Some(agent_id),
        Some("GitHubPullRequestReview"),
        Some(checkout_repo),
        Some(Utc::now()),
        None,
    )
    .await?;
    let (st, list) = post_json(
        &app,
        "/api/ai-agent-data/get-telemetry-tools",
        json!({ "aiAgentId": agent_id, "aiAgentKey": agent_key, "taskId": review_run }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{list}");
    let svc_names: Vec<&str> = list["services"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|s| s.get("name").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(svc_names, vec!["public-svc"]);

    let (st, incidents) = post_json(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({
            "aiAgentId": agent_id,
            "aiAgentKey": agent_key,
            "taskId": review_run,
            "toolName": "find_production_incidents",
            "arguments": { "days": 90 }
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{incidents}");
    let out = incidents["output"].as_str().unwrap_or_default();
    assert!(out.contains("Public outage"), "{out}");
    assert!(
        !out.contains("Restricted team outage"),
        "audience-excluded incident leaked: {out}"
    );

    // 2. FixException run whose own exception is on `restricted-svc`: the task's own subject
    //    service stays readable even though it lacks `public_label`.
    let exc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException"
           ("_id", "version", "projectId", "primaryEntityId", "exceptionType", "message",
            "stackTrace", "fingerprint", "occuranceCount", "firstSeenAt", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'Error', 'boom', 'at x.ts:1', 'fp-res', 1, now(), now())"#,
    )
    .bind(exc_id)
    .bind(project_id)
    .bind(restricted_svc)
    .execute(&pool)
    .await?;
    let fix_run = Uuid::new_v4();
    seed_run(
        &pool,
        fix_run,
        project_id,
        "CodeFix",
        "Running",
        Some(agent_id),
        Some("FixException"),
        Some(checkout_repo),
        Some(Utc::now()),
        Some(exc_id),
    )
    .await?;
    let (st, list) = post_json(
        &app,
        "/api/ai-agent-data/get-telemetry-tools",
        json!({ "aiAgentId": agent_id, "aiAgentKey": agent_key, "taskId": fix_run }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{list}");
    let svc_names: Vec<&str> = list["services"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|s| s.get("name").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(svc_names, vec!["public-svc", "restricted-svc"]);

    Ok(())
}
