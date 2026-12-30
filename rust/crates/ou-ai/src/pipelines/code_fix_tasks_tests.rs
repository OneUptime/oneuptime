//! Behavioral HTTP router, mock-store, and live-PostgreSQL tests covering
//! `pipelines/code_fix_tasks.rs`.

use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use ou_cache::LocalCacheBackend;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use tower::ServiceExt;
use uuid::Uuid;

use super::*;
use crate::code_fix::github_review::CiRepairTaskContext;
use crate::code_fix::lessons::store::LessonStore;
use crate::llm::{LLMProviderConfig, LlmType};
use crate::pipelines::{
    build_app_pipelines_router, build_test_pipelines_router_without_auth, AiState,
    CodeFixTaskRecord,
};
use crate::store::{
    AiAgentRecord, AiPipelineStore, AiRunRecord, CodeFixAgentSource, CodeFixExceptionDetails,
    CodeFixRepositoryRecord, CodeWorkerKind, InMemoryAiPipelinesStore,
};
use crate::PgAiPipelinesStore;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn test_provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: None,
        base_url: None,
        model_name: Some("gpt-4o".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

async fn post_agent(
    app: &axum::Router,
    uri: &str,
    body: Value,
    agent: Option<(&str, &str)>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some((id, key)) = agent {
        builder = builder
            .header("x-ai-agent-id", id)
            .header("x-ai-agent-key", key);
    }
    let resp = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_string()))?)
        .await?;
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await?;
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed))
}

#[test]
fn covers_worker_kind_repo_serialization_claimer_and_ci_repair_json() {
    let proj_id = Uuid::new_v4().to_string();
    let global_runner = AiAgentRecord {
        id: Uuid::new_v4().to_string(),
        project_id: None,
        is_global_ai_agent: true,
        source: CodeFixAgentSource::Runner,
        key: "k".to_string(),
    };
    let project_runner = AiAgentRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Some(proj_id.clone()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::Runner,
        key: "k".to_string(),
    };
    let project_agent = AiAgentRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Some(proj_id.clone()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::AIAgent,
        key: "k".to_string(),
    };

    assert_eq!(code_worker_kind(None), CodeWorkerKind::Unauthenticated);
    assert_eq!(
        code_worker_kind(Some(&global_runner)),
        CodeWorkerKind::GlobalRunner
    );
    assert_eq!(
        code_worker_kind(Some(&project_runner)),
        CodeWorkerKind::ProjectRunner
    );
    assert_eq!(
        code_worker_kind(Some(&project_agent)),
        CodeWorkerKind::ProjectAgent
    );

    let repo = CodeFixRepositoryRecord {
        id: Uuid::new_v4().to_string(),
        project_id: proj_id.clone(),
        name: "api".to_string(),
        repository_hosted_at: "GitHub".to_string(),
        organization_name: "acme".to_string(),
        repository_name: "api".to_string(),
        main_branch_name: "main".to_string(),
        setup_command: Some("npm ci".to_string()),
        build_command: Some("npm run build".to_string()),
        test_command: Some("npm test".to_string()),
        ..CodeFixRepositoryRecord::default()
    };
    let hidden = serialize_repository_for_agent(&repo, Some(&global_runner));
    assert_eq!(hidden["setupCommand"], Value::Null);
    assert_eq!(hidden["buildCommand"], Value::Null);
    assert_eq!(hidden["testCommand"], Value::Null);

    let visible = serialize_repository_for_agent(&repo, Some(&project_agent));
    assert_eq!(visible["setupCommand"], "npm ci");
    assert_eq!(visible["buildCommand"], "npm run build");
    assert_eq!(visible["testCommand"], "npm test");

    let state = AiState::new(test_provider());
    let mut body = Map::new();
    body.insert(
        "codeFixCapabilities".to_string(),
        json!(["serverOpensPullRequests"]),
    );
    body.insert(
        "supportedTaskTypes".to_string(),
        json!(["FixException", "CodeRequest"]),
    );
    let claimer = code_fix_claimer(
        &state,
        Some(&project_runner),
        Some(proj_id),
        &body,
        CodeFixTaskType::runner_task_types(),
    );
    assert!(claimer.pushes_with_run_tokens);
    assert_eq!(claimer.claimable_task_types.len(), 2);

    let repair_json = ci_repair_json(&CiRepairTaskContext {
        attempt_number: 2,
        max_attempts: 3,
        trigger_source: "CheckSuite".to_string(),
        head_sha: Some("deadbeef".to_string()),
        head_ref_name: "oneuptime-fix-1".to_string(),
        failing_check_names: vec!["unit-tests".to_string()],
        failure_summary: "test failed".to_string(),
    });
    assert_eq!(repair_json["attemptNumber"], 2);
    assert_eq!(repair_json["failingCheckNames"], json!(["unit-tests"]));
}

#[tokio::test]
async fn a_global_ai_agent_is_told_what_to_start_instead() -> TestResult {
    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &test_provider(),
    ));
    let agent_id = Uuid::new_v4().to_string();
    store.register_ai_agent(AiAgentRecord {
        id: agent_id.clone(),
        project_id: None,
        is_global_ai_agent: true,
        source: CodeFixAgentSource::AIAgent,
        key: "global-agent-key".to_string(),
    });
    let state = Arc::new(AiState::new(test_provider()).with_store(store));
    let app = build_app_pipelines_router(state);
    let alive = "/api/ai-agent/alive";
    let its_own = Some((agent_id.as_str(), "global-agent-key"));
    let (status, answer) = post_agent(&app, alive, json!({}), its_own).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // A Runner started with them knows this sentence, and logs it.
    assert_eq!(answer["message"], ou_security::GLOBAL_AI_AGENT_GONE_MESSAGE);
    assert_eq!(answer["message"], "This is a global AI agent, which OneUptime no longer uses: global Runners do its AI code fixes now. In the Admin Dashboard, open Settings > Global Runners, create a global Runner, and start this Runner with that Runner's ID and key instead.");

    // Who does not have its key learns nothing of it.
    let another = Some((agent_id.as_str(), "another-key"));
    let (status, answer) = post_agent(&app, alive, json!({}), another).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer["message"], "Invalid AI Agent ID or AI Agent Key");
    Ok(())
}

#[tokio::test]
async fn covers_alive_pending_status_logs_exceptions_repos_and_task_detail_routes() -> TestResult {
    let project_id = Uuid::new_v4().to_string();
    let agent_id = Uuid::new_v4().to_string();
    let runner_id = Uuid::new_v4().to_string();
    let global_runner_id = Uuid::new_v4().to_string();
    let repo_id = Uuid::new_v4().to_string();
    let exc_id = Uuid::new_v4().to_string();

    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &test_provider(),
    ));
    store.register_ai_agent(AiAgentRecord {
        id: agent_id.clone(),
        project_id: Some(project_id.clone()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::AIAgent,
        key: "agent-key".to_string(),
    });
    store.register_runner(AiAgentRecord {
        id: runner_id.clone(),
        project_id: Some(project_id.clone()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::Runner,
        key: "runner-key".to_string(),
    });
    store.register_runner(AiAgentRecord {
        id: global_runner_id.clone(),
        project_id: None,
        is_global_ai_agent: true,
        source: CodeFixAgentSource::Runner,
        key: "global-key".to_string(),
    });
    store.seed_code_repository(CodeFixRepositoryRecord {
        id: repo_id.clone(),
        project_id: project_id.clone(),
        name: "api".to_string(),
        repository_hosted_at: "GitHub".to_string(),
        organization_name: "acme".to_string(),
        repository_name: "api".to_string(),
        main_branch_name: "main".to_string(),
        github_app_installation_id: Some("inst-42".to_string()),
        ..CodeFixRepositoryRecord::default()
    });
    store.seed_exception(CodeFixExceptionDetails {
        id: exc_id.clone(),
        project_id: project_id.clone(),
        message: "TypeError: cannot read property".to_string(),
        stack_trace: "at checkout (src/checkout.ts:42:10)".to_string(),
        exception_type: "TypeError".to_string(),
        fingerprint: Some("fp-exc-1".to_string()),
        service_id: Some(Uuid::new_v4().to_string()),
        service_name: Some("checkout".to_string()),
        service_description: Some("Takes payments".to_string()),
        service_language: Some("TypeScript".to_string()),
        ..CodeFixExceptionDetails::default()
    });

    let state = Arc::new(AiState::new(test_provider()).with_store(store.clone()));
    let app = build_app_pipelines_router(Arc::clone(&state));
    let app_unauth = build_test_pipelines_router_without_auth(Arc::clone(&state));

    // 1. /api/ai-agent/alive across Runner, AIAgent, unauthenticated with & without aiAgentId
    let (st, b) = post_agent(
        &app,
        "/api/ai-agent/alive",
        json!({}),
        Some((&runner_id, "runner-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b["aiAgentId"], runner_id);
    assert_eq!(b["agentKind"], "Runner");

    let (st, b) = post_agent(
        &app,
        "/api/ai-agent/alive",
        json!({}),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b["aiAgentId"], agent_id);
    assert_eq!(b["agentKind"], "AIAgent");
    assert!(store.agent_last_alive(&agent_id).is_some());

    let (st, b) = post_agent(
        &app_unauth,
        "/api/ai-agent/alive",
        json!({ "aiAgentId": agent_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b["aiAgentId"], agent_id);

    let (st, b) = post_agent(&app_unauth, "/api/ai-agent/alive", json!({}), None).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b["aiAgentId"], "unknown");

    // 2. Pending count & claim when empty, then with a Queued FixException run!
    let (st, b) = post_agent(
        &app,
        "/api/ai-agent-task/get-pending-task-count",
        json!({ "projectId": project_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b["count"]["value"], 0);

    let (st, b) = post_agent(
        &app,
        "/api/ai-agent-task/get-pending-task",
        json!({ "projectId": project_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b["task"], Value::Null);

    let queued_run_id = Uuid::new_v4().to_string();
    store
        .create_code_fix_task(CodeFixTaskRecord {
            id: queued_run_id.clone(),
            project_id: project_id.clone(),
            task_type: "FixException".to_string(),
            status: "Queued".to_string(),
            source_id: Some(exc_id.clone()),
            pull_request_url: None,
        })
        .await?;
    store
        .link_run_to_repository(&queued_run_id, &repo_id)
        .await?;

    // 2b. While Code is switched off on the server, pending count is 0 and claim returns null.
    let mut off_state = (*state).clone();
    let dummy_db = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::InMemoryPgExecutor::new()),
        ou_db_pg::PgServiceConfig::default(),
    ));
    off_state.server_products = Some(ou_db_pg::server_products::ServerProducts::new(
        dummy_db, "monitors", false,
    ));
    let app_code_off = build_test_pipelines_router_without_auth(Arc::new(off_state));
    let (st_off_count, b_off_count) = post_agent(
        &app_code_off,
        "/api/ai-agent-task/get-pending-task-count",
        json!({ "projectId": project_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st_off_count, StatusCode::OK);
    assert_eq!(b_off_count["count"]["value"], 0);
    let (st_off_claim, b_off_claim) = post_agent(
        &app_code_off,
        "/api/ai-agent-task/get-pending-task",
        json!({ "projectId": project_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st_off_claim, StatusCode::OK);
    assert_eq!(b_off_claim["task"], Value::Null);
    assert_eq!(b_off_claim["message"], "No pending tasks available");

    let (st, b) = post_agent(
        &app,
        "/api/ai-agent-task/get-pending-task-count",
        json!({ "projectId": project_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b["count"]["value"], 1);

    let (st, claimed) = post_agent(
        &app,
        "/api/ai-agent-task/get-pending-task",
        json!({ "projectId": project_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(claimed["task"]["_id"], queued_run_id);
    assert_eq!(claimed["task"]["exceptionId"], exc_id);

    // 3. create-log: invalid severity -> 400; valid with toolName/toolResult/toolArguments -> 200
    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-task-log/create-log",
        json!({ "taskId": queued_run_id, "severity": "Verbose", "message": "hi" }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, log_ok) = post_agent(
        &app,
        "/api/ai-agent-task-log/create-log",
        json!({
            "taskId": queued_run_id,
            "severity": "Information",
            "message": "Read checkout.ts",
            "toolName": "read_file",
            "toolArguments": { "path": "src/checkout.ts" },
            "toolResult": "export function checkout() {}"
        }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(log_ok["taskId"], queued_run_id);

    // 4. get-exception-details: global runner without taskId refused; project agent with & without taskId succeeds; unauthenticated missing -> null
    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({ "exceptionId": exc_id }),
        Some((&global_runner_id, "global-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, exc_resp) = post_agent(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({ "taskId": queued_run_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(exc_resp["exception"]["id"], exc_id);
    assert_eq!(exc_resp["exception"]["service"]["name"], "checkout");

    let (st, exc_no_tid) = post_agent(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({ "exceptionId": exc_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(exc_no_tid["exception"]["id"], exc_id);

    let (st, missing_unauth) = post_agent(
        &app_unauth,
        "/api/ai-agent-data/get-exception-details",
        json!({ "exceptionId": Uuid::new_v4() }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(missing_unauth["exception"], Value::Null);

    // 5. get-code-repositories: global runner without ids -> 400; agent by taskId, exceptionId, projectId; unauthenticated paths
    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({}),
        Some((&global_runner_id, "global-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, r1) = post_agent(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({ "taskId": queued_run_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r1["repositories"].as_array().map(Vec::len), Some(1));

    let (st, r2) = post_agent(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({ "exceptionId": exc_id, "taskId": queued_run_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r2["repositories"].as_array().map(Vec::len), Some(1));

    let (st, r3) = post_agent(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({ "projectId": project_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r3["repositories"].as_array().map(Vec::len), Some(1));

    let (st, r4) = post_agent(
        &app_unauth,
        "/api/ai-agent-data/get-code-repositories",
        json!({ "exceptionId": exc_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r4["repositories"].as_array().map(Vec::len), Some(1));

    // 6. update-task-status: invalid status, InProgress, Completed with unrecordedPullRequests & pullRequestUrls, NoFixFound, Error!
    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-task/update-task-status",
        json!({ "taskId": queued_run_id, "status": "Bogus" }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-task/update-task-status",
        json!({ "taskId": queued_run_id, "status": "InProgress" }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-task/update-task-status",
        json!({
            "taskId": queued_run_id,
            "status": "Completed",
            "statusMessage": "Opened fix PR",
            "pullRequestUrls": ["https://github.com/acme/api/pull/5"],
            "unrecordedPullRequests": [{
                "codeRepositoryId": repo_id,
                "pullRequestUrl": "https://github.com/acme/api/pull/5",
                "pullRequestNumber": 5,
                "title": "Fix checkout crash",
                "headRefName": "oneuptime-fix-1",
                "baseRefName": "main"
            }]
        }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(store.recorded_pull_requests().len(), 1);

    // NoFixFound & Error transitions on fresh runs
    let nofix_run_id = Uuid::new_v4().to_string();
    let mut nofix_run = AiRunRecord::new(&nofix_run_id, &project_id, "CodeFix", "Running");
    nofix_run.ai_agent_id = Some(agent_id.clone());
    store.create_run(nofix_run).await?;
    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-task/update-task-status",
        json!({ "taskId": nofix_run_id, "status": "NoFixFound", "statusMessage": "Cannot reproduce" }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let err_run_id = Uuid::new_v4().to_string();
    let mut err_run = AiRunRecord::new(&err_run_id, &project_id, "CodeFix", "Running");
    err_run.ai_agent_id = Some(agent_id.clone());
    store.create_run(err_run).await?;
    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-task/update-task-status",
        json!({ "taskId": err_run_id, "status": "Error", "statusMessage": "fatal build error" }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 7. get-instrumentation-task-details: FixPerformance (trace), ImproveLogging (service), FixFromIncident (no PG -> 500), generic!
    let perf_run_id = Uuid::new_v4().to_string();
    let mut perf_run = AiRunRecord::new(&perf_run_id, &project_id, "CodeFix", "Running");
    perf_run.ai_agent_id = Some(agent_id.clone());
    perf_run.code_fix_task_type = Some("FixPerformance".to_string());
    perf_run.task_context = Some(json!({
        "traceId": "4bf92f3577b34da6a3ce929d0e0e4736",
        "serviceName": "checkout",
        "performanceFindings": [{
            "findingType": "DominantSpan",
            "headline": "Slow SELECT on orders",
            "evidence": "Single query took 850ms",
            "spanCount": 1,
            "combinedDurationMs": 850.0,
            "traceDurationMs": 1000.0,
            "percentOfTrace": 85.0,
            "normalizedSpanName": "SELECT orders",
            "implicatedSpans": [{ "spanId": "s1", "name": "SELECT orders", "durationMs": 850.0 }]
        }]
    }));
    store.create_run(perf_run).await?;
    let (st, perf_b) = post_agent(
        &app,
        "/api/ai-agent-data/get-instrumentation-task-details",
        json!({ "taskId": perf_run_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(perf_b["subjectType"], "trace");
    assert!(perf_b["resolutionError"].is_string());

    let log_run_id = Uuid::new_v4().to_string();
    let mut log_run = AiRunRecord::new(&log_run_id, &project_id, "CodeFix", "Running");
    log_run.ai_agent_id = Some(agent_id.clone());
    log_run.code_fix_task_type = Some("ImproveLogging".to_string());
    log_run.task_context = Some(json!({
        "telemetryServiceId": Uuid::new_v4().to_string(),
        "serviceName": "checkout",
        "analysisMarkdown": "Add structured error logs"
    }));
    store.create_run(log_run).await?;
    let (st, log_b) = post_agent(
        &app,
        "/api/ai-agent-data/get-instrumentation-task-details",
        json!({ "taskId": log_run_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(log_b["subjectType"], "service");

    let inc_fix_id = Uuid::new_v4().to_string();
    let mut inc_fix = AiRunRecord::new(&inc_fix_id, &project_id, "CodeFix", "Running");
    inc_fix.ai_agent_id = Some(agent_id.clone());
    inc_fix.code_fix_task_type = Some("FixFromIncident".to_string());
    store.create_run(inc_fix).await?;
    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-instrumentation-task-details",
        json!({ "taskId": inc_fix_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    let generic_run_id = Uuid::new_v4().to_string();
    let mut generic_run = AiRunRecord::new(&generic_run_id, &project_id, "CodeFix", "Running");
    generic_run.ai_agent_id = Some(agent_id.clone());
    generic_run.code_fix_task_type = Some("FixException".to_string());
    generic_run.code_repository_id = Some(repo_id.clone());
    store.create_run(generic_run).await?;
    let (st, gen_b) = post_agent(
        &app,
        "/api/ai-agent-data/get-instrumentation-task-details",
        json!({ "taskId": generic_run_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(gen_b["repositories"].as_array().map(Vec::len), Some(1));

    // 8. get-github-task-details: non-GitHub task, unbound installation, no github_app, and GitLab CI repair branch!
    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-github-task-details",
        json!({ "taskId": generic_run_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let gh_run_id = Uuid::new_v4().to_string();
    let mut gh_run = AiRunRecord::new(&gh_run_id, &project_id, "CodeFix", "Running");
    gh_run.ai_agent_id = Some(agent_id.clone());
    gh_run.code_fix_task_type = Some("GitHubPullRequestReview".to_string());
    gh_run.task_context = Some(json!({
        "github": {
            "installationId": "inst-42",
            "organizationName": "acme",
            "repositoryName": "api",
            "codeRepositoryId": repo_id,
            "commandType": "Review",
            "pullRequestNumber": 12,
            "requestedAt": "2026-12-01T00:00:00.000Z"
        }
    }));
    store.create_run(gh_run).await?;

    // Unbound installation -> 400
    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-github-task-details",
        json!({ "taskId": gh_run_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Bound installation, no github_app -> 400 GITHUB_APP_NOT_CONFIGURED_TO_READ_MESSAGE
    store.bind_project_github_installation(&project_id, "inst-42");
    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-github-task-details",
        json!({ "taskId": gh_run_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // GitLab/Forgejo CI repair branch -> CONNECTION_NOT_REACHABLE_MESSAGE (400)
    let repair_run_id = Uuid::new_v4().to_string();
    let mut repair_run = AiRunRecord::new(&repair_run_id, &project_id, "CodeFix", "Running");
    repair_run.ai_agent_id = Some(agent_id.clone());
    repair_run.code_fix_task_type = Some("GitHubPullRequestRevision".to_string());
    repair_run.task_context = Some(json!({
        "codeHostPullRequest": {
            "codeRepositoryId": repo_id,
            "number": 5,
            "url": "https://gitlab.example/acme/api/-/merge_requests/5",
            "isFromFork": false
        },
        "ciRepair": {
            "attemptNumber": 1,
            "maxAttempts": 2,
            "triggerSource": "Pipeline",
            "headSha": "deadbeef",
            "headRefName": "oneuptime-fix-1",
            "failingCheckNames": ["test"],
            "failureSummary": "AssertionError"
        }
    }));
    store.create_run(repair_run).await?;
    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-github-task-details",
        json!({ "taskId": repair_run_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 9. get-code-task-details: non-CodeRequest -> 400; missing repo -> 400; non-PG store -> 500
    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-code-task-details",
        json!({ "taskId": generic_run_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let code_req_id = Uuid::new_v4().to_string();
    let mut code_req = AiRunRecord::new(&code_req_id, &project_id, "CodeFix", "Running");
    code_req.ai_agent_id = Some(agent_id.clone());
    code_req.code_fix_task_type = Some("CodeRequest".to_string());
    code_req.code_repository_id = Some(repo_id.clone());
    code_req.task_context = Some(json!({
        "request": { "message": "Add health endpoint" }
    }));
    store.create_run(code_req).await?;
    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-code-task-details",
        json!({ "taskId": code_req_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    // 10. Live PG check for get-code-task-details & FixFromIncident task details!
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let pg_store = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&db),
    ));
    let pg_proj = Uuid::new_v4();
    let pg_repo = Uuid::new_v4();
    let pg_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId")
           VALUES ($1, 1, 'CodeTask Proj', $2, 'inst-77')"#,
    )
    .bind(pg_proj)
    .bind(format!("codetask-{}", pg_proj.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName", "gitHubAppInstallationId"
           )
           VALUES ($1, 1, $2, 'api', $3, 'GitHub', 'acme', 'api', 'main', 'inst-77')"#,
    )
    .bind(pg_repo)
    .bind(pg_proj)
    .bind(format!("api-{}", pg_repo.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "codeRepositoryId", "taskContext"
           )
           VALUES ($1, 1, $2, 'CodeFix', 'Running', 'CodeRequest', $3, $4)"#,
    )
    .bind(pg_run)
    .bind(pg_proj)
    .bind(pg_repo)
    .bind(json!({ "request": { "message": "Add /readyz endpoint" } }))
    .execute(&pool)
    .await?;

    let pg_state = Arc::new(AiState::new(test_provider()).with_store(pg_store));
    let pg_app = build_test_pipelines_router_without_auth(pg_state);
    let (st, ct_resp) = post_agent(
        &pg_app,
        "/api/ai-agent-data/get-code-task-details",
        json!({ "taskId": pg_run }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ct_resp["repository"]["name"], "api");

    // FixFromIncident on live PG -> incident_or_alert_task_details!
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let inc_fix_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isArchived")
           VALUES ($1, 1, $2, 'Investigating', 'inv', '#ffaa00', 1, FALSE)"#,
    )
    .bind(inc_state)
    .bind(pg_proj)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(pg_proj)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
               "incidentSeverityId", "declaredAt", "isOwnerNotifiedOfResourceCreation",
               "isScopedToStatusPages", "linkedAlertCount", "pauseMonitoring"
           )
           VALUES ($1, 1, $2, 'API timeout', 'api-timeout', $3, $4, NOW(), FALSE, FALSE, 0, FALSE)"#,
    )
    .bind(inc_id)
    .bind(pg_proj)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "triggeredByIncidentId", "codeRepositoryId", "taskContext"
           )
           VALUES ($1, 1, $2, 'CodeFix', 'Running', 'FixFromIncident', $3, $4, $5)"#,
    )
    .bind(inc_fix_run)
    .bind(pg_proj)
    .bind(inc_id)
    .bind(pg_repo)
    .bind(json!({
        "sourceInvestigationRunId": Uuid::new_v4().to_string(),
        "sourceInvestigationAnalysisMarkdown": "Database pool exhausted in src/db.ts",
        "serviceName": "api"
    }))
    .execute(&pool)
    .await?;
    let (st, inc_b) = post_agent(
        &pg_app,
        "/api/ai-agent-data/get-instrumentation-task-details",
        json!({ "taskId": inc_fix_run }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(inc_b["subjectType"], "incident");
    assert_eq!(inc_b["repositories"].as_array().map(Vec::len), Some(1));

    // 11. Additional code_fix_tasks.rs branches:
    //     - FixException with exceptionId / sourceId in taskContext (no triggeredByTelemetryExceptionId)
    //     - get-exception-details with mismatched taskId -> 400
    //     - post-agent-log missing taskId / severity / message -> 400
    //     - get-code-repositories refused when repo pinned to different runner -> 400
    //     - get-code-task-details when run has no codeRepositoryId -> 400
    //     - get-code-agent-memory on live PG (pool is Some) -> 200
    //     - get-instrumentation-task-details with no pinned repo (falls back to list_project_code_repositories)
    //       and with unbound GitHub installation -> 200 (skips unbound installation)
    let ctx_exc_run_id = Uuid::new_v4().to_string();
    let mut ctx_exc_run = AiRunRecord::new(&ctx_exc_run_id, &project_id, "CodeFix", "Running");
    ctx_exc_run.ai_agent_id = Some(agent_id.clone());
    ctx_exc_run.code_fix_task_type = Some("FixException".to_string());
    ctx_exc_run.task_context = Some(json!({ "exceptionId": exc_id }));
    store.create_run(ctx_exc_run).await?;
    let (st, exc_via_ctx) = post_agent(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({ "taskId": ctx_exc_run_id, "exceptionId": exc_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(exc_via_ctx["exception"]["id"], exc_id);
    let (st, r_ctx) = post_agent(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({ "taskId": ctx_exc_run_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(!r_ctx["repositories"].as_array().is_none_or(Vec::is_empty));

    // Mismatched taskId on get-exception-details (both authenticated & unauthenticated named_run branch L645-651) -> 400!
    let other_run_id = Uuid::new_v4().to_string();
    let mut other_run = AiRunRecord::new(&other_run_id, &project_id, "CodeFix", "Running");
    other_run.ai_agent_id = Some(agent_id.clone());
    other_run.code_fix_task_type = Some("FixPerformance".to_string());
    other_run.task_context = Some(json!({ "sourceId": Uuid::new_v4().to_string() }));
    store.create_run(other_run).await?;
    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-exception-details",
        json!({ "taskId": other_run_id, "exceptionId": exc_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = post_agent(
        &app_unauth,
        "/api/ai-agent-data/get-exception-details",
        json!({ "taskId": other_run_id, "exceptionId": exc_id }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Generic FixException with NO code_repository_id -> falls back to list_project_code_repositories (L915-918)!
    let unpinned_log_run_id = Uuid::new_v4().to_string();
    let mut unpinned_log_run =
        AiRunRecord::new(&unpinned_log_run_id, &project_id, "CodeFix", "Running");
    unpinned_log_run.ai_agent_id = Some(agent_id.clone());
    unpinned_log_run.code_fix_task_type = Some("FixException".to_string());
    store.create_run(unpinned_log_run).await?;
    let (st, perf_list) = post_agent(
        &app,
        "/api/ai-agent-data/get-instrumentation-task-details",
        json!({ "taskId": unpinned_log_run_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(!perf_list["repositories"]
        .as_array()
        .is_none_or(Vec::is_empty));

    // FixException run with no exceptionId at all -> exercises empty-exception fallback in get-code-repositories!
    let empty_exc_run_id = Uuid::new_v4().to_string();
    let mut empty_exc_run = AiRunRecord::new(&empty_exc_run_id, &project_id, "CodeFix", "Running");
    empty_exc_run.ai_agent_id = Some(agent_id.clone());
    empty_exc_run.code_fix_task_type = Some("FixException".to_string());
    store.create_run(empty_exc_run).await?;
    let (st, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-code-repositories",
        json!({ "taskId": empty_exc_run_id }),
        Some((&agent_id, "agent-key")),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // create-log missing required fields -> 400!
    for bad_log in [
        json!({ "severity": "Information", "message": "hi" }),
        json!({ "taskId": queued_run_id, "message": "hi" }),
        json!({ "taskId": queued_run_id, "severity": "Information" }),
    ] {
        let (st, _) = post_agent(
            &app,
            "/api/ai-agent-task-log/create-log",
            bad_log,
            Some((&agent_id, "agent-key")),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Repo pinned to another runner on live PG -> ensure_worker_works_in_repository refuses!
    let other_runner_id = Uuid::new_v4();
    let pinned_repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" (
               "_id", "version", "projectId", "name", "slug", "key",
               "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive"
           )
           VALUES ($1, 1, $2, 'Pinned Runner', $3, 'rk-pinned', FALSE, FALSE, TRUE, TRUE, NOW())"#,
    )
    .bind(other_runner_id)
    .bind(pg_proj)
    .bind(format!("pinned-{}", other_runner_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName", "runnerId"
           )
           VALUES ($1, 1, $2, 'pinned-svc', $3, 'GitHub', 'acme', 'pinned-svc', 'main', $4)"#,
    )
    .bind(pinned_repo_id)
    .bind(pg_proj)
    .bind(format!("pinned-svc-{}", pinned_repo_id.simple()))
    .bind(other_runner_id)
    .execute(&pool)
    .await?;
    let wrong_runner_agent = AiAgentRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Some(pg_proj.to_string()),
        is_global_ai_agent: false,
        key: "wrong-key".to_string(),
        source: CodeFixAgentSource::Runner,
    };
    let pg_refusal_state = AiState::new(test_provider()).with_store(Arc::new(
        PgAiPipelinesStore::with_service(pool.clone(), Arc::clone(&db)),
    ));
    assert!(ensure_worker_works_in_repository(
        &pg_refusal_state,
        Some(&wrong_runner_agent),
        &pinned_repo_id.to_string(),
    )
    .await
    .is_err());

    // get-code-task-details on live PG with no codeRepositoryId -> 400!
    let no_repo_ct_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status", "codeFixTaskType", "taskContext"
           )
           VALUES ($1, 1, $2, 'CodeFix', 'Running', 'CodeRequest', $3)"#,
    )
    .bind(no_repo_ct_run)
    .bind(pg_proj)
    .bind(json!({ "request": { "message": "Hello" } }))
    .execute(&pool)
    .await?;
    let (st, _) = post_agent(
        &pg_app,
        "/api/ai-agent-data/get-code-task-details",
        json!({ "taskId": no_repo_ct_run }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // get-instrumentation-task-details with lesson_store attached on live PG (exercises pool.is_some() PgService construction in memory_brief_of L1391-1395)!
    let pg_mem_state = Arc::new(
        AiState::new(test_provider())
            .with_store(Arc::new(PgAiPipelinesStore::with_service(
                pool.clone(),
                Arc::clone(&db),
            )))
            .with_lesson_store(LessonStore::new(Arc::new(LocalCacheBackend::new(100)))),
    );
    let pg_mem_app = build_test_pipelines_router_without_auth(pg_mem_state);
    let (st, mem_pg) = post_agent(
        &pg_mem_app,
        "/api/ai-agent-data/get-instrumentation-task-details",
        json!({ "taskId": inc_fix_run }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mem_pg["subjectType"], "incident");

    // Live PG unbound GitHub installation on FixFromIncident with no pinned repo -> falls back to list_project_code_repositories & refuses unbound installation!
    let unbound_repo = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName", "gitHubAppInstallationId"
           )
           VALUES ($1, 1, $2, 'unbound-api', $3, 'GitHub', 'acme', 'unbound-api', 'main', 'inst-OTHER')"#,
    )
    .bind(unbound_repo)
    .bind(pg_proj)
    .bind(format!("unbound-{}", unbound_repo.simple()))
    .execute(&pool)
    .await?;
    let unpinned_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "triggeredByIncidentId", "taskContext"
           )
           VALUES ($1, 1, $2, 'CodeFix', 'Running', 'FixFromIncident', $3, $4)"#,
    )
    .bind(unpinned_run)
    .bind(pg_proj)
    .bind(inc_id)
    .bind(json!({
        "sourceInvestigationRunId": Uuid::new_v4().to_string(),
        "sourceInvestigationAnalysisMarkdown": "Pool exhaustion in api",
        "serviceName": "api"
    }))
    .execute(&pool)
    .await?;
    let (st, unpinned_b) = post_agent(
        &pg_app,
        "/api/ai-agent-data/get-instrumentation-task-details",
        json!({ "taskId": unpinned_run }),
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(unpinned_b["repositories"].is_array());

    Ok(())
}

#[test]
fn opaque_exception_run_error_hides_access_refusals_but_propagates_outages() {
    assert!(matches!(
        opaque_exception_run_error(AiError::NotFound("gone".into())),
        AiError::BadData(ref m) if m == "Exception not found"
    ));
    assert!(matches!(
        opaque_exception_run_error(AiError::NotAuthorized("denied".into())),
        AiError::BadData(ref m) if m == "Exception not found"
    ));
    assert!(matches!(
        opaque_exception_run_error(AiError::Internal("db down".into())),
        AiError::Internal(ref m) if m == "db down"
    ));
    assert!(matches!(
        opaque_exception_run_error(AiError::ServiceUnavailable("unavailable".into())),
        AiError::ServiceUnavailable(ref m) if m == "unavailable"
    ));
    assert!(matches!(
        opaque_exception_run_error(AiError::QueryTimeout("timed out".into())),
        AiError::QueryTimeout(ref m) if m == "timed out"
    ));
}
