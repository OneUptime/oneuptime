//! End-to-end tests for `#14097` (`/api/ai-agent/*`, `/api/ai-agent-task/*`,
//! `/api/ai-agent-task-log/create-log`, and `/api/ai-agent-data/*`) across
//! both `InMemoryAiPipelinesStore` and live PostgreSQL (`PgAiPipelinesStore`).

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_ai::store::{
    AiAgentRecord, AiPipelineStore, AiRunRecord, CodeFixAgentSource, CodeFixExceptionDetails,
    CodeFixRepositoryRecord, InMemoryAiPipelinesStore, PgAiPipelinesStore,
};
use ou_ai::*;
use ou_cache::LocalCacheBackend;
use ou_crypto::encrypt;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::Row;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
struct RecordingLlm {
    seen_tools: Mutex<Vec<Vec<String>>>,
}

#[async_trait]
impl LlmCompletionBackend for RecordingLlm {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let names = request
            .tools
            .as_ref()
            .map(|defs| defs.iter().map(|d| d.name.clone()).collect())
            .unwrap_or_default();
        self.seen_tools.lock().push(names);
        Ok(LLMCompletionResponse {
            content: "Applied fix in handler.rs".to_string(),
            tool_calls: Some(vec![LLMToolCall {
                id: "call_1".to_string(),
                name: "read_file".to_string(),
                arguments: serde_json::Map::from_iter([(
                    "path".to_string(),
                    json!("src/handler.rs"),
                )]),
                arguments_parse_error: None,
            }]),
            stop_reason: Some(StopReason::ToolUse),
            usage: Some(LLMUsage {
                prompt_tokens: 100,
                completion_tokens: 40,
                total_tokens: 140,
                cached_input_tokens: None,
                cache_creation_tokens: None,
            }),
            model_name: Some("gpt-4o-mini".to_string()),
            reasoning: None,
        })
    }
}

fn default_provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("test-key".to_string()),
        base_url: None,
        model_name: Some("gpt-4o-mini".to_string()),
        is_global_provider: true,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

async fn post_json(
    app: &axum::Router,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed))
}

#[tokio::test]
async fn code_fix_routes_enforce_runner_auth_run_ownership_and_global_runner_restrictions(
) -> TestResult {
    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &default_provider(),
    ));
    let llm = Arc::new(RecordingLlm::default());
    let cache = Arc::new(LocalCacheBackend::new(128));
    let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));

    let project_id = Uuid::new_v4().to_string();
    billing.upsert_project(ProjectBillingState::enabled(&project_id, 10_000));
    let repo_id = Uuid::new_v4().to_string();
    let exc_id = Uuid::new_v4().to_string();

    // Seed: (1) retired global AIAgent (must be rejected!), (2) global Runner, (3) two project Runners.
    let global_agent_id = Uuid::new_v4().to_string();
    let global_agent_key = "retired-global-agent-key-999999999999";
    store.register_ai_agent(AiAgentRecord {
        id: global_agent_id.clone(),
        project_id: None,
        is_global_ai_agent: true,
        source: CodeFixAgentSource::AIAgent,
        key: global_agent_key.to_string(),
    });

    let global_runner_id = Uuid::new_v4().to_string();
    let global_runner_key = "global-runner-key-aaaaaaaaaaaaaaaaaaaa";
    store.register_runner(AiAgentRecord {
        id: global_runner_id.clone(),
        project_id: None,
        is_global_ai_agent: true,
        source: CodeFixAgentSource::Runner,
        key: global_runner_key.to_string(),
    });

    let project_runner_id = Uuid::new_v4().to_string();
    let project_runner_key = "project-runner-key-bbbbbbbbbbbbbbbbbbb";
    store.register_runner(AiAgentRecord {
        id: project_runner_id.clone(),
        project_id: Some(project_id.clone()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::Runner,
        key: project_runner_key.to_string(),
    });

    let other_runner_id = Uuid::new_v4().to_string();
    let other_runner_key = "other-runner-key-ccccccccccccccccccccc";
    store.register_runner(AiAgentRecord {
        id: other_runner_id.clone(),
        project_id: Some(project_id.clone()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::Runner,
        key: other_runner_key.to_string(),
    });

    store.seed_exception(CodeFixExceptionDetails {
        id: exc_id.clone(),
        project_id: project_id.clone(),
        message: "NullPointerException in Checkout".to_string(),
        stack_trace: "at checkout.ts:42".to_string(),
        exception_type: "TypeError".to_string(),
        fingerprint: Some("fp-checkout-42".to_string()),
        ai_classification: Some("NullDereference".to_string()),
        service_id: Some(Uuid::new_v4().to_string()),
        service_name: Some("checkout-api".to_string()),
        service_language: Some("TypeScript".to_string()),
        service_repository_url: Some("https://github.com/acme/checkout".to_string()),
    });
    store.seed_code_repository(CodeFixRepositoryRecord {
        id: repo_id.clone(),
        project_id: project_id.clone(),
        name: "checkout".to_string(),
        repository_hosted_at: "GitHub".to_string(),
        organization_name: "acme".to_string(),
        repository_name: "checkout".to_string(),
        repository_url: Some("https://github.com/acme/checkout.git".to_string()),
        main_branch_name: "main".to_string(),
        setup_command: Some("npm ci".to_string()),
        build_command: Some("npm run build".to_string()),
        test_command: Some("npm test".to_string()),
        max_open_fix_pull_requests: Some(5),
        github_app_installation_id: None,
        gitlab_project_id: None,
        secret_token: Some("ghs_live_repo_token_xyz".to_string()),
        connection_provider: Some("GitHub".to_string()),
        connection_host_url: Some("https://github.com".to_string()),
        connection_credentials: None,
    });

    let task_id = Uuid::new_v4().to_string();
    store
        .create_code_fix_task(CodeFixTaskRecord {
            id: task_id.clone(),
            project_id: project_id.clone(),
            task_type: "FixException".to_string(),
            status: "Scheduled".to_string(),
            source_id: Some(exc_id.clone()),
            pull_request_url: None,
        })
        .await?;

    let state = Arc::new(AiState::with_pipeline_store(
        default_provider(),
        billing,
        llm.clone(),
        store.clone(),
    ));
    let app = build_app_pipelines_router(state);

    // 1. Shipped default secret key ("secret") is rejected before DB lookup.
    let (st, _) = post_json(
        &app,
        "/api/ai-agent/alive",
        json!({ "aiAgentId": global_runner_id, "aiAgentKey": "secret" }),
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 2. Retired global AIAgent (projectId = None) is rejected.
    let (st, _) = post_json(
        &app,
        "/api/ai-agent/alive",
        json!({ "aiAgentId": global_agent_id, "aiAgentKey": global_agent_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 3. Global Runner heartbeats and reads PositiveNumber pending count.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent/alive",
        json!({ "aiAgentId": global_runner_id, "aiAgentKey": global_runner_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["aiAgentId"], json!(global_runner_id));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task/get-pending-task-count",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "supportedTaskTypes": ["FixException"]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["count"]["_type"], json!("PositiveNumber"));
    assert_eq!(body["count"]["value"], json!(1));

    // Unmatched supportedTaskTypes returns 0.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task/get-pending-task-count",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "supportedTaskTypes": ["GitHubPullRequestReview"]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["count"]["value"], json!(0));

    // 4. Global Runner claims the pending task.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task/get-pending-task",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "supportedTaskTypes": ["FixException"]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["task"]["id"], json!(task_id));
    assert_eq!(body["task"]["exceptionId"], json!(exc_id));

    // 5. Another Runner in the SAME project CANNOT read or mutate this claimed run (run ownership!).
    let (st, _) = post_json(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({
            "aiAgentId": other_runner_id,
            "aiAgentKey": other_runner_key,
            "taskId": task_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = post_json(
        &app,
        "/api/ai-agent-task-log/create-log",
        json!({
            "aiAgentId": other_runner_id,
            "aiAgentKey": other_runner_key,
            "taskId": task_id,
            "severity": "Information",
            "message": "hijack attempt"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 6. Claiming Global Runner reads exception details, repositories (with commands ZEROED!),
    //    repository token, instrumentation/github/code task details, logs, LLM (with `run_command` stripped!),
    //    telemetry tools, and posts review + opens PR + updates status.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["exception"]["id"], json!(exc_id));
    assert_eq!(body["exception"]["service"]["name"], json!("checkout-api"));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["repositories"][0]["id"], json!(repo_id));
    // Global Runner MUST NEVER receive setupCommand / buildCommand / testCommand!
    assert_eq!(body["repositories"][0]["setupCommand"], Value::Null);
    assert_eq!(body["repositories"][0]["buildCommand"], Value::Null);
    assert_eq!(body["repositories"][0]["testCommand"], Value::Null);

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "codeRepositoryId": repo_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["token"], json!("ghs_live_repo_token_xyz"));
    assert_eq!(body["serverOpensPullRequest"], json!(true));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-instrumentation-task-details",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["taskId"], json!(task_id));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-github-task-details",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["taskId"], json!(task_id));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-code-task-details",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["repository"]["setupCommand"], Value::Null);

    // create-log records ProgressLog event on AIRun.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task-log/create-log",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "severity": "Information",
            "message": "Cloning repository"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["severity"], json!("Information"));

    // llm-completion resolves projectId from taskId, strips `run_command` for Global Runner,
    // and returns both Runner top-level `content`/`toolCalls` and Node `message`.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/llm-completion",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "messages": [{ "role": "user", "content": "Fix checkout null deref" }],
            "tools": [
                { "name": "read_file", "description": "Read", "parameters": { "type": "object" } },
                { "name": "run_command", "description": "Shell", "parameters": { "type": "object" } }
            ]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["content"], json!("Applied fix in handler.rs"));
    assert_eq!(body["toolCalls"][0]["name"], json!("read_file"));
    assert_eq!(body["message"]["role"], json!("assistant"));
    assert_eq!(llm.seen_tools.lock()[0], vec!["read_file".to_string()]);

    // run-telemetry-tool resolves projectId from taskId and executes real observability executor.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "toolName": "search_logs",
            "arguments": { "query": "checkout" }
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["allowed"], json!(true));
    assert!(body["output"].is_string());

    // post-github-review records GitHubReviewPosted event.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/post-github-review",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "body": "Looks solid after null guard.",
            "event": "COMMENT"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["success"], json!(true));

    // open-pull-request accepts Runner's `headBranch`/`baseBranch`/`body` fields.
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/open-pull-request",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "codeRepositoryId": repo_id,
            "headBranch": "oneuptime/fix-checkout",
            "baseBranch": "main",
            "title": "Fix checkout null dereference",
            "body": "Guards null cart before reading items."
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["repository"], json!("acme/checkout"));
    let pr_url = body["pullRequestUrl"]
        .as_str()
        .ok_or("expected pullRequestUrl")?
        .to_string();

    // update-task-status accepts InProgress (keeps run Running) then Completed.
    let (st, _) = post_json(
        &app,
        "/api/ai-agent-task/update-task-status",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "status": "InProgress",
            "statusMessage": "Running verification"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task/update-task-status",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
            "status": "Completed",
            "statusMessage": "PR opened",
            "pullRequestUrls": [pr_url]
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], json!("Completed"));

    // After terminal Completed, Work endpoints reject further data reads on that run!
    let (st, _) = post_json(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({
            "aiAgentId": global_runner_id,
            "aiAgentKey": global_runner_key,
            "taskId": task_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Verify a Project Runner DOES receive repository setup/build/test commands!
    let task2_id = Uuid::new_v4().to_string();
    store
        .create_code_fix_task(CodeFixTaskRecord {
            id: task2_id.clone(),
            project_id: project_id.clone(),
            task_type: "CodeRequest".to_string(),
            status: "Scheduled".to_string(),
            source_id: None,
            pull_request_url: None,
        })
        .await?;
    let (st, _) = post_json(
        &app,
        "/api/ai-agent-task/get-pending-task",
        json!({ "aiAgentId": project_runner_id, "aiAgentKey": project_runner_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({
            "aiAgentId": project_runner_id,
            "aiAgentKey": project_runner_key,
            "taskId": task2_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["repositories"][0]["setupCommand"], json!("npm ci"));
    assert_eq!(
        body["repositories"][0]["buildCommand"],
        json!("npm run build")
    );
    assert_eq!(body["repositories"][0]["testCommand"], json!("npm test"));

    let events = store.list_run_events(&task_id).await?;
    let event_types: Vec<&str> = events.iter().map(|e| e.event_type.as_str()).collect();
    assert!(event_types.contains(&"ProgressLog"), "{event_types:?}");
    assert!(
        event_types.contains(&"GitHubReviewPosted"),
        "{event_types:?}"
    );
    assert!(event_types.contains(&"RunCompleted"), "{event_types:?}");
    Ok(())
}

#[tokio::test]
async fn pg_code_fix_runner_auth_encrypted_keys_k8s_exclusion_and_fk_safe_prs() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let enc_secret = "unit-test-encryption-secret-14097";

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "aiCurrentBalanceInUSDCents")
           VALUES ($1, 1, 'CodeFix PG', $2, true, 10000)"#,
    )
    .bind(project_id)
    .bind(format!("codefix-pg-{project_id}"))
    .execute(&pool)
    .await?;

    let service_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "serviceLanguage")
           VALUES ($1, 1, $2, 'billing-svc', $3, 'Rust')"#,
    )
    .bind(service_id)
    .bind(project_id)
    .bind(format!("svc-{service_id}"))
    .execute(&pool)
    .await?;

    let exc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "message", "stackTrace", "exceptionType", "fingerprint")
           VALUES ($1, 1, $2, $3, 'divide by zero', 'billing.rs:88', 'ArithmeticError', 'fp-div-0')"#,
    )
    .bind(exc_id)
    .bind(project_id)
    .bind(service_id)
    .execute(&pool)
    .await?;

    // Seed a Project Runner with an AES-256 encrypted key, a Kubernetes-agent Runner (must be rejected!),
    // and a CodeRepository assigned to the Project Runner with an encrypted secretToken.
    let runner_id = Uuid::new_v4();
    let runner_key_plain = "live-runner-secret-key-0123456789abcdef";
    let runner_key_enc = encrypt(runner_key_plain, enc_secret);
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes")
           VALUES ($1, 1, $2, 'CI Runner', $3, $4, false, false, true, true)"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("runner-{runner_id}"))
    .bind(&runner_key_enc)
    .execute(&pool)
    .await?;

    let k8s_runner_id = Uuid::new_v4();
    let k8s_runner_key = "k8s-agent-ingestion-key-0123456789abcdef";
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "hostInfo")
           VALUES ($1, 1, $2, 'oneuptime-k8s-ai-agent:prod', $3, $4, false, true, true, '{"agentPosture":"observe"}'::jsonb)"#,
    )
    .bind(k8s_runner_id)
    .bind(project_id)
    .bind(format!("k8s-runner-{k8s_runner_id}"))
    .bind(k8s_runner_key)
    .execute(&pool)
    .await?;

    let repo_id = Uuid::new_v4();
    let repo_token_enc = encrypt("ghp_pg_encrypted_repo_token", enc_secret);
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName", "setupCommand", "runnerId", "secretToken")
           VALUES ($1, 1, $2, 'billing', $3, 'GitHub', 'acme', 'billing', 'main', 'cargo fetch', $4, $5)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("repo-{repo_id}"))
    .bind(runner_id)
    .bind(&repo_token_enc)
    .execute(&pool)
    .await?;

    let store =
        Arc::new(PgAiPipelinesStore::new(pool.clone()).with_encryption_keys(enc_secret, None));
    let task_id = Uuid::new_v4();
    let mut run = AiRunRecord::new(
        task_id.to_string(),
        project_id.to_string(),
        "CodeFix",
        "Scheduled",
    );
    run.code_fix_task_type = Some("FixException".to_string());
    run.triggered_by_telemetry_exception_id = Some(exc_id.to_string());
    store.create_run(run).await?;

    let cache = Arc::new(LocalCacheBackend::new(64));
    let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));
    let state = Arc::new(AiState::with_pipeline_store(
        default_provider(),
        billing,
        Arc::new(RecordingLlm::default()),
        store.clone(),
    ));
    let app = build_app_pipelines_router(state);

    // 1. Kubernetes-agent Runner MUST be rejected even with a matching key!
    let (st, _) = post_json(
        &app,
        "/api/ai-agent/alive",
        json!({ "aiAgentId": k8s_runner_id, "aiAgentKey": k8s_runner_key }),
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 2. Project Runner with encrypted key authenticates, heartbeats Runner table, counts & claims task!
    let (st, _) = post_json(
        &app,
        "/api/ai-agent/alive",
        json!({ "aiAgentId": runner_id, "aiAgentKey": runner_key_plain }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let conn_status: Option<String> =
        sqlx::query_scalar(r#"SELECT "connectionStatus" FROM "Runner" WHERE "_id" = $1"#)
            .bind(runner_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(conn_status.as_deref(), Some("connected"));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task/get-pending-task-count",
        json!({ "aiAgentId": runner_id, "aiAgentKey": runner_key_plain }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["count"]["value"], json!(1));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-task/get-pending-task",
        json!({ "aiAgentId": runner_id, "aiAgentKey": runner_key_plain }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["task"]["id"], json!(task_id.to_string()));

    // 3. Reads joined TelemetryException + Service and decrypted CodeRepository secretToken!
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key_plain,
            "taskId": task_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["exception"]["service"]["name"], json!("billing-svc"));
    assert_eq!(body["exception"]["message"], json!("divide by zero"));

    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key_plain,
            "taskId": task_id,
            "codeRepositoryId": repo_id,
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["token"], json!("ghp_pg_encrypted_repo_token"));

    // 4. Opening a PR as a Runner MUST succeed without violating the FK on AIAgentTaskPullRequest.aiAgentId!
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/open-pull-request",
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key_plain,
            "taskId": task_id,
            "codeRepositoryId": repo_id,
            "headBranch": "fix/div-zero",
            "baseBranch": "main",
            "title": "Guard division by zero",
            "body": "Avoids panic when denominator is zero."
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let pr_record_id = Uuid::parse_str(
        body["pullRequestRecordId"]
            .as_str()
            .ok_or("missing pullRequestRecordId")?,
    )?;
    let pr_row = sqlx::query(
        r#"SELECT "aiAgentId", "headRefName", "baseRefName" FROM "AIAgentTaskPullRequest" WHERE "_id" = $1"#,
    )
    .bind(pr_record_id)
    .fetch_one(&pool)
    .await?;
    let stored_agent: Option<Uuid> = pr_row.try_get("aiAgentId")?;
    let head_ref: Option<String> = pr_row.try_get("headRefName")?;
    assert_eq!(
        stored_agent, None,
        "Runner ID must not be written into AIAgent FK"
    );
    assert_eq!(head_ref.as_deref(), Some("fix/div-zero"));

    // 5. create-log persists ProgressLog into AIRunEvent & touches AIRun.lastHeartbeatAt.
    let (st, _) = post_json(
        &app,
        "/api/ai-agent-task-log/create-log",
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key_plain,
            "taskId": task_id,
            "severity": "Information",
            "message": "Opened PR successfully"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let events = store.list_run_events(&task_id.to_string()).await?;
    assert!(events.iter().any(|e| e.event_type == "ProgressLog"));
    Ok(())
}
