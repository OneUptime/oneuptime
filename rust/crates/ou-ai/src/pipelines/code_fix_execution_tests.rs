//! Behavioral HTTP router, mock-store, and live-PostgreSQL tests covering
//! `pipelines/code_fix_execution.rs`.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use chrono::{Duration as ChronoDuration, Utc};
use ou_code_host::github::app::GitHubApp;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpMethod, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_db_pg::{DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_runtime::testing::{answered, unexplained};
use ou_wire::ErrorField;
use serde_json::{json, Map, Value};
use tower::ServiceExt;
use uuid::Uuid;

use super::*;
use crate::agentic::LlmCompletionBackend;
use crate::auto_remediation::pull_request_notes::PullRequestOpened;
use crate::code_fix::pull_request_opener::CodeHosts;
use crate::code_fix::telemetry_scope::TelemetryScope;
use crate::code_task::access::table;
use crate::llm::{
    LLMCompletionRequest, LLMCompletionResponse, LLMProviderConfig, LLMToolCall, LLMUsage,
    LlmError, LlmType,
};
use crate::pipelines::{build_app_pipelines_router, AiState};
use crate::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use crate::store::{
    AiAgentRecord, AiPipelineStore, AiRunRecord, CodeFixAgentSource, CodeFixRepositoryRecord,
    InMemoryAiPipelinesStore, LlmLogRecord, LlmLogStatus,
};
use crate::PgAiPipelinesStore;

#[derive(Debug, Default)]
struct RecordingPrOpened {
    count: AtomicUsize,
}

#[async_trait]
impl PullRequestOpened for RecordingPrOpened {
    async fn opened(&self, _project_id: &str, _run_id: &str, _url: &str, _title: &str) {
        self.count.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Debug)]
struct MockGitLabExecTransport {
    fail_open: bool,
}

#[async_trait]
impl CodeHostTransport for MockGitLabExecTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = &request.url;
        if request.method == CodeHostHttpMethod::Post && url.contains("/merge_requests") {
            if self.fail_open {
                return Ok(CodeHostHttpResponse::new(
                    500,
                    "gitlab error".to_string(),
                    BTreeMap::new(),
                ));
            }
            return Ok(CodeHostHttpResponse::new(
                201,
                json!({
                    "id": 9001,
                    "iid": 17,
                    "title": "Fix NPE on checkout",
                    "web_url": "https://gitlab.example/acme/gl-svc/-/merge_requests/17",
                    "state": "opened",
                    "source_branch": "oneuptime-fix",
                    "target_branch": "main"
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        if request.method == CodeHostHttpMethod::Get && url.contains("/merge_requests") {
            return Ok(CodeHostHttpResponse::new(
                200,
                "[]".to_string(),
                BTreeMap::new(),
            ));
        }
        Ok(CodeHostHttpResponse::new(
            200,
            "{}".to_string(),
            BTreeMap::new(),
        ))
    }
}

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

#[derive(Debug)]
struct MockLlmBackend {
    with_tool_call: bool,
}

#[async_trait]
impl LlmCompletionBackend for MockLlmBackend {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let tool_calls = self.with_tool_call.then(|| {
            vec![LLMToolCall {
                id: "call-1".to_string(),
                name: "read_file".to_string(),
                arguments: Map::from_iter([("path".to_string(), json!("src/main.rs"))]),
                arguments_parse_error: None,
            }]
        });
        Ok(LLMCompletionResponse {
            content: "Applied fix".to_string(),
            tool_calls,
            stop_reason: None,
            reasoning: None,
            model_name: Some("gpt-4o".to_string()),
            usage: Some(LLMUsage {
                prompt_tokens: 100,
                completion_tokens: 30,
                total_tokens: 130,
                cached_input_tokens: None,
                cache_creation_tokens: None,
            }),
        })
    }
}

#[derive(Debug)]
struct MockCodeProjectLlm;

#[async_trait]
impl ProjectLlm for MockCodeProjectLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.llm_type = Some("OpenAI".to_string());
        log.model_name = Some("gpt-4o".to_string());
        log.total_tokens = 200;
        log.completion_tokens = 50;
        Ok(AiLogResponse {
            content: "Patched bug".to_string(),
            tool_calls: Some(vec![LLMToolCall {
                id: "tc-9".to_string(),
                name: "edit_file".to_string(),
                arguments: Map::new(),
                arguments_parse_error: None,
            }]),
            stop_reason: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

async fn post_agent(
    app: &axum::Router,
    uri: &str,
    body: Value,
    agent_id: Option<&str>,
    agent_key: Option<&str>,
) -> Result<(StatusCode, Value, axum::http::HeaderMap), Box<dyn std::error::Error>> {
    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let (Some(id), Some(key)) = (agent_id, agent_key) {
        builder = builder
            .header("x-ai-agent-id", id)
            .header("x-ai-agent-key", key);
    }
    let resp = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_string()))?)
        .await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), 1024 * 1024).await?;
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed, headers))
}

#[tokio::test]
async fn covers_runner_llm_parsers_refusals_and_completion_helpers() -> TestResult {
    // 1. parse_runner_llm_messages: system, assistant+toolCalls, tool, user, non-object skipped, empty fallback
    let mut body = Map::new();
    body.insert(
        "messages".to_string(),
        json!([
            "not-an-object",
            { "role": "system", "content": "System prompt" },
            {
                "role": "assistant",
                "content": "Calling tool",
                "toolCalls": [
                    { "id": "tc1", "name": "read_file", "arguments": { "path": "a.rs" } },
                    { "missing": true }
                ]
            },
            { "role": "tool", "toolCallId": "tc1", "content": "file contents" },
            { "role": "user", "content": "Fix it" }
        ]),
    );
    let msgs = parse_runner_llm_messages(&body);
    assert_eq!(msgs.len(), 4);

    let mut fallback_body = Map::new();
    fallback_body.insert("messages".to_string(), json!([]));
    fallback_body.insert("prompt".to_string(), json!("Fallback prompt"));
    let fb = parse_runner_llm_messages(&fallback_body);
    assert_eq!(fb.len(), 2);

    // 1b. Source code in runner messages must reach the model verbatim (never redacted into code).
    let source_fixture = concat!(
        "const password = process.env.DB_PASSWORD;\n",
        "interface LoginProps { password: string; contact: 'ops@acme.test'; }\n",
        "uses: actions/checkout@0123456789abcdef0123456789abcdef01234567\n",
        "const icon = \"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=\";\n",
        "const dsn = \"postgres://shop:${POSTGRES_PASSWORD}@db/shop\";\n",
    );
    let mut raw_body = Map::new();
    raw_body.insert(
        "messages".to_string(),
        json!([
            { "role": "tool", "toolCallId": "read-1", "content": source_fixture },
            { "role": "user", "content": "secret=settings.SECRET_KEY)" }
        ]),
    );
    let raw_msgs = parse_runner_llm_messages(&raw_body);
    assert_eq!(raw_msgs.len(), 2);
    assert_eq!(raw_msgs[0].content, source_fixture);
    assert_eq!(raw_msgs[1].content, "secret=settings.SECRET_KEY)");

    // 2. parse_runner_llm_tools: global runner strips command tool, project agent keeps it
    let global_runner = AiAgentRecord {
        id: Uuid::new_v4().to_string(),
        project_id: None,
        is_global_ai_agent: true,
        source: CodeFixAgentSource::Runner,
        key: "k".to_string(),
    };
    let project_agent = AiAgentRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Some(Uuid::new_v4().to_string()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::AIAgent,
        key: "k".to_string(),
    };
    let mut tool_body = Map::new();
    tool_body.insert(
        "tools".to_string(),
        json!([
            { "name": "", "description": "skip blank" },
            { "name": CODE_AGENT_COMMAND_TOOL_NAME, "description": "run cmd", "parameters": { "type": "object" } },
            { "name": "read_file", "description": "read", "inputSchema": { "type": "object" } }
        ]),
    );
    let kept_global =
        parse_runner_llm_tools(&tool_body, Some(&global_runner)).ok_or("expected tools")?;
    assert_eq!(kept_global.len(), 1);
    assert_eq!(kept_global[0].name, "read_file");

    let kept_proj =
        parse_runner_llm_tools(&tool_body, Some(&project_agent)).ok_or("expected tools")?;
    assert_eq!(kept_proj.len(), 2);

    let mut only_cmd = Map::new();
    only_cmd.insert(
        "tools".to_string(),
        json!([{ "name": CODE_AGENT_COMMAND_TOOL_NAME }]),
    );
    assert!(parse_runner_llm_tools(&only_cmd, Some(&global_runner)).is_none());

    // 3. model_call_refusal: TooManyRequestsRetryAfter adds Retry-After header + failureKind
    let retry_resp = model_call_refusal(&AiError::TooManyRequestsRetryAfter {
        message: "Rate limit exceeded".to_string(),
        retry_after_seconds: 42,
    });
    assert_eq!(retry_resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        retry_resp
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok()),
        Some("42")
    );
    let retry_json: Value =
        serde_json::from_slice(&to_bytes(retry_resp.into_body(), 1024 * 64).await?)?;
    assert!(retry_json.get("failureKind").is_some());
    // A failure of the server's own says its kind, and not the database's words.
    let why = "pool timed out while waiting for an open connection";
    let failed = answered(move || model_call_refusal(&AiError::Internal(why.into()))).await?;
    let mut told = unexplained(ErrorField::Message);
    told["failureKind"] = json!(classify_failure(why).as_str());
    assert_eq!((failed.status, failed.body), (500, told));

    // 4. code_fix_completion_answer stopReason
    let stop_ans = code_fix_completion_answer("done".to_string(), Vec::new(), Some(128_000));
    assert_eq!(stop_ans["stopReason"], "stop");
    let tool_ans = code_fix_completion_answer(
        "calling".to_string(),
        vec![LLMToolCall {
            id: "1".to_string(),
            name: "read".to_string(),
            arguments: Map::new(),
            arguments_parse_error: None,
        }],
        None,
    );
    assert_eq!(tool_ans["stopReason"], "tool_use");

    // 5. read_telemetry_task_id
    assert!(read_telemetry_task_id(None).is_err());
    let mut bad_tid = Map::new();
    bad_tid.insert("taskId".to_string(), json!("not-a-uuid"));
    assert!(read_telemetry_task_id(Some(&bad_tid)).is_err());

    Ok(())
}

#[tokio::test]
async fn covers_repo_token_open_record_pr_github_review_llm_and_telemetry_routes() -> TestResult {
    let project_id = Uuid::new_v4().to_string();
    let other_project_id = Uuid::new_v4().to_string();
    let agent_id = Uuid::new_v4().to_string();
    let other_agent_id = Uuid::new_v4().to_string();
    let agent_key = "exec-test-key";
    let repo_id = Uuid::new_v4().to_string();
    let gitlab_repo_id = Uuid::new_v4().to_string();
    let other_repo_id = Uuid::new_v4().to_string();

    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &test_provider(),
    ));
    store.register_ai_agent(AiAgentRecord {
        id: agent_id.clone(),
        project_id: Some(project_id.clone()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::AIAgent,
        key: agent_key.to_string(),
    });
    store.register_ai_agent(AiAgentRecord {
        id: other_agent_id.clone(),
        project_id: Some(other_project_id.clone()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::AIAgent,
        key: "other-key".to_string(),
    });
    store.seed_code_repository(CodeFixRepositoryRecord {
        id: repo_id.clone(),
        project_id: project_id.clone(),
        name: "api".to_string(),
        repository_hosted_at: "GitHub".to_string(),
        organization_name: "acme".to_string(),
        repository_name: "api".to_string(),
        main_branch_name: "main".to_string(),
        github_app_installation_id: Some("inst-1".to_string()),
        max_open_fix_pull_requests: Some(1),
        ..CodeFixRepositoryRecord::default()
    });
    store.seed_code_repository(CodeFixRepositoryRecord {
        id: gitlab_repo_id.clone(),
        project_id: project_id.clone(),
        name: "gl-api".to_string(),
        repository_hosted_at: "GitLab".to_string(),
        organization_name: "acme".to_string(),
        repository_name: "gl-api".to_string(),
        main_branch_name: "main".to_string(),
        ..CodeFixRepositoryRecord::default()
    });
    store.seed_code_repository(CodeFixRepositoryRecord {
        id: other_repo_id.clone(),
        project_id: project_id.clone(),
        name: "web".to_string(),
        repository_hosted_at: "GitHub".to_string(),
        organization_name: "acme".to_string(),
        repository_name: "web".to_string(),
        main_branch_name: "main".to_string(),
        github_app_installation_id: None,
        ..CodeFixRepositoryRecord::default()
    });

    // Active FixException run claimed by agent_id
    let run_id = Uuid::new_v4().to_string();
    let mut run = AiRunRecord::new(&run_id, &project_id, "CodeFix", "Running");
    run.ai_agent_id = Some(agent_id.clone());
    run.code_fix_task_type = Some("FixException".to_string());
    run.code_repository_id = Some(repo_id.clone());
    run.started_at = Some(Utc::now());
    store.create_run(run).await?;

    // Active CodeRequest run bound to other_repo_id
    let req_run_id = Uuid::new_v4().to_string();
    let mut req_run = AiRunRecord::new(&req_run_id, &project_id, "CodeFix", "Running");
    req_run.ai_agent_id = Some(agent_id.clone());
    req_run.code_fix_task_type = Some("CodeRequest".to_string());
    req_run.code_repository_id = Some(other_repo_id.clone());
    req_run.started_at = Some(Utc::now());
    store.create_run(req_run).await?;

    // Active GitHubPullRequestReview run
    let rev_run_id = Uuid::new_v4().to_string();
    let mut rev_run = AiRunRecord::new(&rev_run_id, &project_id, "CodeFix", "Running");
    rev_run.ai_agent_id = Some(agent_id.clone());
    rev_run.code_fix_task_type = Some("GitHubPullRequestReview".to_string());
    rev_run.code_repository_id = Some(repo_id.clone());
    rev_run.task_context = Some(json!({
        "github": {
            "installationId": "inst-1",
            "organizationName": "acme",
            "repositoryName": "api",
            "codeRepositoryId": repo_id,
            "commandType": "Review",
            "pullRequestNumber": 77,
            "requestedAt": "2026-12-01T00:00:00.000Z"
        }
    }));
    store.create_run(rev_run).await?;

    let state = Arc::new(AiState::over_store(
        test_provider(),
        Arc::new(MockLlmBackend {
            with_tool_call: true,
        }),
        store.clone(),
    ));
    let app = build_app_pipelines_router(Arc::clone(&state));

    // 1. get-repository-token error & gate branches
    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({}),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // GitLab without code_hosts -> 400
    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({ "taskId": run_id, "codeRepositoryId": gitlab_repo_id }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Missing installation ID -> 400
    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({ "taskId": run_id, "codeRepositoryId": other_repo_id }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Unbound installation ID -> 400
    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({ "taskId": run_id, "codeRepositoryId": repo_id }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Bind installation -> CodeRequest in wrong repo -> 400
    store.bind_project_github_installation(&project_id, "inst-1");
    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({ "taskId": req_run_id, "codeRepositoryId": repo_id }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // FixException without github_app -> 400 GITHUB_APP_NOT_CONFIGURED_MESSAGE
    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({ "taskId": run_id, "codeRepositoryId": repo_id }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Record an open PR on acme/api -> now max_open_fix_pull_requests=1 trips the cap!
    let (st, rec_body, _) = post_agent(
        &app,
        "/api/ai-agent-data/record-pull-request",
        json!({
            "taskId": run_id,
            "codeRepositoryId": repo_id,
            "pullRequestUrl": "https://github.com/acme/api/pull/10",
            "pullRequestNumber": 10,
            "title": "Fix NPE",
            "headRefName": format!("oneuptime-fix-{}", &run_id[..8]),
            "baseRefName": "main"
        }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rec_body["success"], true);

    // Now get-repository-token is rejected by the open PR cap!
    let (st, cap_body, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({ "taskId": run_id, "codeRepositoryId": repo_id }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(cap_body.to_string().contains("acme/api"));

    // 2. open-pull-request branches: non-PR-opening review run, wrong branch, already recorded same branch & different branch
    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/open-pull-request",
        json!({
            "taskId": rev_run_id,
            "codeRepositoryId": repo_id,
            "title": "Review",
            "body": "Notes",
            "headRefName": format!("oneuptime-fix-{}", &rev_run_id[..8]),
            "baseRefName": "main"
        }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Wrong branch (not named after run)
    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/open-pull-request",
        json!({
            "taskId": run_id,
            "codeRepositoryId": repo_id,
            "title": "Fix NPE",
            "body": "Body",
            "headRefName": "random-branch",
            "baseRefName": "main"
        }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Already recorded for this run & same branch -> returns isNew: false!
    let (st, dup_open, _) = post_agent(
        &app,
        "/api/ai-agent-data/open-pull-request",
        json!({
            "taskId": run_id,
            "codeRepositoryId": repo_id,
            "title": "Fix NPE",
            "body": "Body",
            "headRefName": format!("oneuptime-fix-{}", &run_id[..8]),
            "baseRefName": "main"
        }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dup_open["isNew"], false);

    // Already recorded for this run on a DIFFERENT valid branch -> 400 (L391-394)!
    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/open-pull-request",
        json!({
            "taskId": run_id,
            "codeRepositoryId": repo_id,
            "title": "Fix NPE",
            "body": "Body",
            "headRefName": format!("oneuptime/fix-{}", &run_id[..8]),
            "baseRefName": "main"
        }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 3. post-github-review branches: non-GitHub run, blank body, github_app not configured
    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/post-github-review",
        json!({ "taskId": run_id, "body": "LGTM" }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/post-github-review",
        json!({ "taskId": rev_run_id, "body": "   " }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/post-github-review",
        json!({ "taskId": rev_run_id, "body": "Looks solid", "comments": [] }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 4. llm-completion: missing taskId -> 400 with failureKind; direct backend path -> 200; project_llm path -> 200!
    let (st, err_body, _) = post_agent(
        &app,
        "/api/ai-agent-data/llm-completion",
        json!({ "prompt": "hi" }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(err_body.get("failureKind").is_some());

    let (st, llm_ok, _) = post_agent(
        &app,
        "/api/ai-agent-data/llm-completion",
        json!({
            "taskId": run_id,
            "prompt": "Fix the crash",
            "tools": [{ "name": "read_file", "description": "read" }]
        }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(llm_ok["stopReason"], "tool_use");
    assert!(llm_ok.get("limits").is_some());
    assert!(llm_ok.get("budget").is_some());

    // With ProjectLlm attached
    let state_pllm = Arc::new(
        (*state)
            .clone()
            .with_project_llm(Arc::new(MockCodeProjectLlm)),
    );
    let app_pllm = build_app_pipelines_router(state_pllm);
    let (st, pllm_ok, _) = post_agent(
        &app_pllm,
        "/api/ai-agent-data/llm-completion",
        json!({ "taskId": run_id, "prompt": "Fix via project_llm", "maxTokens": 1000 }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pllm_ok["content"], "Patched bug");
    assert_eq!(pllm_ok["stopReason"], "tool_use");

    // Run far past deadline -> Refused!
    let old_run_id = Uuid::new_v4().to_string();
    let mut old_run = AiRunRecord::new(&old_run_id, &project_id, "CodeFix", "Running");
    old_run.ai_agent_id = Some(agent_id.clone());
    old_run.started_at = Some(Utc::now() - ChronoDuration::hours(5));
    store.create_run(old_run).await?;
    let (st, _, _) = post_agent(
        &app_pllm,
        "/api/ai-agent-data/llm-completion",
        json!({ "taskId": old_run_id, "prompt": "Too late" }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 5. Telemetry tools & run-telemetry-tool (in-memory refusal gates + cross-tenant + wrong status/agent)
    let (st, t_req, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-telemetry-tools",
        json!({ "taskId": req_run_id }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(t_req["tools"], json!([]));
    assert!(t_req["reason"].is_string());

    let (st, t_fix, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-telemetry-tools",
        json!({ "taskId": run_id }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(t_fix["tools"], json!([]));

    // Cross-tenant agent -> 400 "Task not found"
    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-telemetry-tools",
        json!({ "taskId": run_id }),
        Some(&other_agent_id),
        Some("other-key"),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Missing toolName & refused offer on run-telemetry-tool
    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({ "taskId": run_id }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({ "taskId": run_id, "toolName": "list_services" }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 6. Live PG check for is_cap_exempt on a CodeRequest with an open working PR!
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let pg_store = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&db),
    ));
    let pg_state = AiState::new(test_provider()).with_store(pg_store);
    let pg_proj = Uuid::new_v4();
    let pg_repo = Uuid::new_v4();
    let pg_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "gitHubAppInstallationId")
           VALUES ($1, 1, 'Cap Proj', $2, 'inst-9')"#,
    )
    .bind(pg_proj)
    .bind(format!("cap-proj-{}", pg_proj.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName", "gitHubAppInstallationId"
           )
           VALUES ($1, 1, $2, 'svc', $3, 'GitHub', 'acme', 'svc', 'main', 'inst-9')"#,
    )
    .bind(pg_repo)
    .bind(pg_proj)
    .bind(format!("svc-{}", pg_repo.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "codeRepositoryId"
           )
           VALUES ($1, 1, $2, 'CodeFix', 'Running', 'CodeRequest', $3)"#,
    )
    .bind(pg_run)
    .bind(pg_proj)
    .bind(pg_repo)
    .execute(&pool)
    .await?;

    let mut pg_run_rec = AiRunRecord::new(
        pg_run.to_string(),
        pg_proj.to_string(),
        "CodeFix",
        "Running",
    );
    pg_run_rec.code_fix_task_type = Some("CodeRequest".to_string());
    pg_run_rec.code_repository_id = Some(pg_repo.to_string());
    assert!(!is_cap_exempt(&pg_state, &pg_run_rec, &pg_repo.to_string()).await?);

    // Insert an open PR on a branch for this task -> now is_cap_exempt == true!
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "codeRepositoryId", "aiRunId",
               "title", "pullRequestState", "headRefName"
           )
           VALUES ($1, 1, $2, $3, $4, 'Working PR', 'open', 'oneuptime/work-1')"#,
    )
    .bind(Uuid::new_v4())
    .bind(pg_proj)
    .bind(pg_repo)
    .bind(pg_run)
    .execute(&pool)
    .await?;
    assert!(is_cap_exempt(&pg_state, &pg_run_rec, &pg_repo.to_string()).await?);

    // 7. Live PG Scoped telemetry offer & run-telemetry-tool (unknown tool, bad args, real find_production_incidents!)
    let pg_svc = Uuid::new_v4();
    let pg_fix_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "isArchived")
           VALUES ($1, 1, $2, 'svc', $3, FALSE)"#,
    )
    .bind(pg_svc)
    .bind(pg_proj)
    .bind(format!("svc-{}", pg_svc.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "codeRepositoryId"
           )
           VALUES ($1, 1, $2, 'CodeFix', 'Running', 'FixException', $3)"#,
    )
    .bind(pg_fix_run)
    .bind(pg_proj)
    .bind(pg_repo)
    .execute(&pool)
    .await?;

    let scope = Arc::new(TelemetryScope::new(Arc::clone(&db), pool.clone()));
    let pg_tel_state = Arc::new(pg_state.with_telemetry_scope(scope));
    let pg_tel_app = crate::pipelines::build_test_pipelines_router_without_auth(pg_tel_state);

    let (st, tools_resp, _) = post_agent(
        &pg_tel_app,
        "/api/ai-agent-data/get-telemetry-tools",
        json!({ "taskId": pg_fix_run }),
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(!tools_resp["tools"].as_array().is_none_or(Vec::is_empty));
    assert_eq!(tools_resp["services"][0]["name"], "svc");

    // Unknown tool -> 400; non-object arguments -> 400; valid find_production_incidents -> 200!
    let (st, _, _) = post_agent(
        &pg_tel_app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({ "taskId": pg_fix_run, "toolName": "unknown_tool" }),
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = post_agent(
        &pg_tel_app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({ "taskId": pg_fix_run, "toolName": "find_production_incidents", "arguments": "not-obj" }),
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, run_tool_resp, _) = post_agent(
        &pg_tel_app,
        "/api/ai-agent-data/run-telemetry-tool",
        json!({ "taskId": pg_fix_run, "toolName": "find_production_incidents", "arguments": {} }),
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(run_tool_resp.get("output").is_some());
    assert!(run_tool_resp.get("limits").is_some());

    // 8. Additional execution paths: missing/non-UUID codeRepositoryId on mint-repository-token,
    //    GitLab repository token minting & live PR opening (both failure and success + PullRequestOpened callback),
    //    and context-window fallback to provider.model_name!
    let (st, refused, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({ "taskId": run_id, "codeRepositoryId": Uuid::new_v4() }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(refused["message"], json!("Code repository not found"));

    // Non-UUID repo id on in-memory store -> 400 (GitHub app not configured on non-PG path).
    store.seed_code_repository(CodeFixRepositoryRecord {
        id: "not-a-uuid-repo".to_string(),
        project_id: project_id.clone(),
        name: "bad-id".to_string(),
        repository_hosted_at: "GitHub".to_string(),
        organization_name: "acme".to_string(),
        repository_name: "bad-id".to_string(),
        main_branch_name: "main".to_string(),
        ..CodeFixRepositoryRecord::default()
    });
    let (st, _, _) = post_agent(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({ "taskId": run_id, "codeRepositoryId": "not-a-uuid-repo" }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Log with model_name = None -> falls back to provider.model_name for context window!
    let mut no_model_log = LlmLogRecord::new(project_id.parse()?, LlmLogStatus::Success);
    no_model_log.ai_run_id = Some(run_id.parse()?);
    no_model_log.model_name = None;
    no_model_log.total_tokens = 100;
    let win = code_fix_context_window(&state, &no_model_log).await;
    let _ = win;

    // Live PG GitLab repo: mint-repository-token (connection token) + open-pull-request (fail & success + PullRequestOpened)!
    let gl_conn_id = Uuid::new_v4();
    let gl_repo_id = Uuid::new_v4();
    let gl_run_id = Uuid::new_v4();
    let conn_map: Map<String, Value> = json!({
        "_id": gl_conn_id.to_string(),
        "projectId": pg_proj.to_string(),
        "provider": "GitLab",
        "hostUrl": "https://gitlab.example",
        "accountLogin": "bot",
        "credentials": json!({ "token": "glpat-exec-test", "username": "bot" }).to_string(),
        "isReachableFromServer": true,
    })
    .as_object()
    .cloned()
    .ok_or("conn obj")?;
    let pg_enc_db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "exec-test-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let conn_desc = table("CodeRepositoryConnection")?;
    pg_enc_db
        .create(conn_desc, conn_map, &InteractionProps::root(), Vec::new())
        .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName", "codeRepositoryConnectionId"
           )
           VALUES ($1, 1, $2, 'gl-svc', $3, 'GitLab', 'acme', 'gl-svc', 'main', $4)"#,
    )
    .bind(gl_repo_id)
    .bind(pg_proj)
    .bind(format!("gl-svc-{}", gl_repo_id.simple()))
    .bind(gl_conn_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "codeRepositoryId"
           )
           VALUES ($1, 1, $2, 'CodeFix', 'Running', 'FixException', $3)"#,
    )
    .bind(gl_run_id)
    .bind(pg_proj)
    .bind(gl_repo_id)
    .execute(&pool)
    .await?;

    let opened_cb = Arc::new(RecordingPrOpened::default());
    let pg_gl_store: Arc<dyn AiPipelineStore> = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&pg_enc_db),
    ));
    let pg_gl_state_fail = Arc::new(
        AiState::new(test_provider())
            .with_store(Arc::clone(&pg_gl_store))
            .with_code_hosts(CodeHosts::new(
                Arc::clone(&pg_enc_db),
                Arc::new(MockGitLabExecTransport { fail_open: true }),
            )),
    );
    let pg_gl_app_fail =
        crate::pipelines::build_test_pipelines_router_without_auth(pg_gl_state_fail);
    let (st, minted_gl, _) = post_agent(
        &pg_gl_app_fail,
        "/api/ai-agent-data/get-repository-token",
        json!({
            "taskId": gl_run_id,
            "codeRepositoryId": gl_repo_id,
            "supportedCodeHosts": ["GitLab"]
        }),
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(minted_gl["token"], "glpat-exec-test");
    let branch_gl = format!("oneuptime-fix-{}", &gl_run_id.to_string()[..8]);
    let (st, _, _) = post_agent(
        &pg_gl_app_fail,
        "/api/ai-agent-data/open-pull-request",
        json!({
            "taskId": gl_run_id,
            "codeRepositoryId": gl_repo_id,
            "title": "Fix NPE on checkout",
            "body": "Patched null dereference",
            "headRefName": branch_gl,
            "baseRefName": "main"
        }),
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let pg_gl_state_ok = Arc::new(
        AiState::new(test_provider())
            .with_store(pg_gl_store)
            .with_code_hosts(CodeHosts::new(
                Arc::clone(&pg_enc_db),
                Arc::new(MockGitLabExecTransport { fail_open: false }),
            ))
            .with_pull_request_opened(Arc::clone(&opened_cb) as Arc<dyn PullRequestOpened>),
    );
    let pg_gl_app_ok = crate::pipelines::build_test_pipelines_router_without_auth(pg_gl_state_ok);
    let (st, opened_gl, _) = post_agent(
        &pg_gl_app_ok,
        "/api/ai-agent-data/open-pull-request",
        json!({
            "taskId": gl_run_id,
            "codeRepositoryId": gl_repo_id,
            "title": "Fix NPE on checkout",
            "body": "Patched null dereference",
            "headRefName": branch_gl,
            "baseRefName": "main",
            "runnerVerificationStatus": "Passed",
            "runnerVerificationSummary": "cargo test passed"
        }),
        None,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(opened_gl["success"], true);
    assert_eq!(opened_gl["pullRequestNumber"], 17);
    assert_eq!(opened_cb.count.load(Ordering::SeqCst), 1);

    // 9. Additional execution paths:
    //    - Non-UUID GitLab repo with CodeHosts attached -> L118-121 NotFound!
    //    - post-github-review with GitHubApp attached (bound installation fails on bad PEM -> L640,
    //      unbound installation -> L604-606)!
    let mem_gl_store = Arc::new(InMemoryAiPipelinesStore::new());
    mem_gl_store.register_ai_agent(AiAgentRecord {
        id: agent_id.clone(),
        project_id: Some(project_id.clone()),
        is_global_ai_agent: false,
        key: agent_key.to_string(),
        source: CodeFixAgentSource::AIAgent,
    });
    mem_gl_store.seed_code_repository(CodeFixRepositoryRecord {
        id: "not-a-uuid-gl".to_string(),
        project_id: project_id.clone(),
        name: "bad-gl".to_string(),
        repository_hosted_at: "GitLab".to_string(),
        organization_name: "acme".to_string(),
        repository_name: "bad-gl".to_string(),
        main_branch_name: "main".to_string(),
        ..CodeFixRepositoryRecord::default()
    });
    let bad_gl_run_id = Uuid::new_v4().to_string();
    let mut bad_gl_run = AiRunRecord::new(&bad_gl_run_id, &project_id, "CodeFix", "Running");
    bad_gl_run.ai_agent_id = Some(agent_id.clone());
    bad_gl_run.code_fix_task_type = Some("FixException".to_string());
    mem_gl_store.create_run(bad_gl_run).await?;
    let app_gl_bad_id = build_app_pipelines_router(Arc::new(
        AiState::new(test_provider())
            .with_store(mem_gl_store)
            .with_code_hosts(CodeHosts::new(
                Arc::clone(&pg_enc_db),
                Arc::new(MockGitLabExecTransport { fail_open: false }),
            )),
    ));
    let (st, _, _) = post_agent(
        &app_gl_bad_id,
        "/api/ai-agent-data/get-repository-token",
        json!({ "taskId": bad_gl_run_id, "codeRepositoryId": "not-a-uuid-gl" }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // post-github-review with GitHubApp attached (bound inst -> reaches create_pull_request_review & maps error at L640;
    // unbound inst -> refuses at L604-606)!
    let state_with_gh = Arc::new(
        (*state)
            .clone()
            .with_github_app(Arc::new(GitHubApp::new("10001", "invalid-pem"))),
    );
    let app_with_gh = build_app_pipelines_router(state_with_gh);
    let (st, _, _) = post_agent(
        &app_with_gh,
        "/api/ai-agent-data/post-github-review",
        json!({
            "taskId": rev_run_id,
            "body": "Looks good overall",
            "comments": [{ "path": "src/main.rs", "line": 10, "body": "Nit" }]
        }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let unbound_rev_id = Uuid::new_v4().to_string();
    let mut unbound_rev = AiRunRecord::new(&unbound_rev_id, &project_id, "CodeFix", "Running");
    unbound_rev.ai_agent_id = Some(agent_id.clone());
    unbound_rev.code_fix_task_type = Some("GitHubPullRequestReview".to_string());
    unbound_rev.code_repository_id = Some(repo_id.clone());
    unbound_rev.task_context = Some(json!({
        "githubCommand": {
            "commandType": "review",
            "installationId": "inst-UNBOUND",
            "organizationName": "acme",
            "repositoryName": "api",
            "pullRequestNumber": 7
        }
    }));
    store.create_run(unbound_rev).await?;
    let (st, _, _) = post_agent(
        &app_with_gh,
        "/api/ai-agent-data/post-github-review",
        json!({ "taskId": unbound_rev_id, "body": "Blocked" }),
        Some(&agent_id),
        Some(agent_key),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    Ok(())
}
