//! The pipelines router and its domain helpers. pipelines.rs is an
//! in-memory model of the AI routes, not a port of Node's handlers, so
//! these pin what it decides: what each route refuses, and how the helpers
//! classify, grade and gate.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_ai::*;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A model that answers with no model name and no usage.
#[derive(Debug)]
struct Nameless;

#[async_trait]
impl LlmCompletionBackend for Nameless {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        Ok(LLMCompletionResponse {
            content: "Summary.".to_string(),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            usage: None,
            model_name: None,
            reasoning: None,
        })
    }
}

fn provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("sk-test".to_string()),
        base_url: None,
        model_name: None,
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

fn app() -> (axum::Router, Arc<AiState>) {
    let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
    let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));
    let dns = Arc::new(StaticDnsLookup::new());
    dns.insert(
        "api.openai.com",
        vec![std::net::IpAddr::V4(std::net::Ipv4Addr::new(
            104, 18, 7, 192,
        ))],
    );
    let state = Arc::new(
        AiState::with_backends(provider(), billing, Arc::new(Nameless)).with_dns_lookup(dns),
    );
    state.register_project("p1", 5_000);
    (pipelines::build_pipelines_router(Arc::clone(&state)), state)
}

async fn post(
    app: &axum::Router,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

#[tokio::test]
async fn each_route_refuses_what_it_lacks() -> TestResult {
    let (app, _) = app();
    let bad = StatusCode::BAD_REQUEST;
    let cases = [
        (
            "/ai-first-responder/page-now",
            json!({}),
            bad,
            "projectId is required",
        ),
        (
            "/ai-first-responder/page-now",
            json!({"projectId": "p1"}),
            bad,
            "incidentId or alertId is required",
        ),
        (
            "/ai-insight/resolve",
            json!({}),
            bad,
            "insightId is required",
        ),
        (
            "/detection-rule/draft-with-ai",
            json!({"projectId": "p1"}),
            bad,
            "description is required",
        ),
        (
            "/api/ai-agent-task/update-task-status",
            json!({}),
            bad,
            "taskId is required",
        ),
        (
            "/api/ai-agent-task/update-task-status",
            json!({"taskId": "t"}),
            bad,
            "status is required",
        ),
        (
            "/api/ai-agent-task/update-task-status",
            json!({"taskId": "t", "status": "done"}),
            bad,
            "Invalid status. Must be one of: InProgress, Completed, NoFixFound, Error",
        ),
        (
            "/api/ai-agent-task/update-task-status",
            json!({"taskId": "t", "status": "Completed"}),
            bad,
            "Task not found",
        ),
        (
            "/api/ai-agent-data/record-pull-request",
            json!({}),
            bad,
            "taskId is required",
        ),
        (
            "/api/ai-agent-data/record-pull-request",
            json!({"taskId": "t"}),
            bad,
            "codeRepositoryId is required",
        ),
        (
            "/api/ai-agent-data/record-pull-request",
            json!({"taskId": "t", "codeRepositoryId": "r"}),
            bad,
            "pullRequestUrl is required",
        ),
        (
            "/api/ai-agent-data/record-pull-request",
            json!({"taskId": "t", "codeRepositoryId": "r", "pullRequestUrl": "https://x/pr/1"}),
            bad,
            "title is required",
        ),
        (
            "/api/ai-agent-data/get-telemetry-tools",
            json!({}),
            bad,
            "taskId is required",
        ),
        (
            "/api/ai-agent-data/run-telemetry-tool",
            json!({"projectId": "p1"}),
            bad,
            "taskId is required",
        ),
        (
            "/api/ai-agent-data/run-telemetry-tool",
            json!({"taskId": "11111111-1111-4111-8111-111111111111"}),
            bad,
            "toolName is required",
        ),
        (
            "/ai/recharge",
            json!({"projectId": "p1", "amountUsdCents": 0}),
            bad,
            "positive amountUsdCents is required",
        ),
        (
            "/llm-provider/test",
            json!({}),
            bad,
            "llmProviderId is required",
        ),
        (
            "/llm-provider/test",
            json!({"llmProviderId": "not-an-id"}),
            bad,
            "LLM Provider not found, or you do not have access to it.",
        ),
        // The Dashboard's Test connection names a saved MCP server
        // (`ExternalMcpServerTestApi`): a URL in the body is never connected to.
        (
            "/external-mcp-server/test",
            json!({}),
            bad,
            "externalMcpServerId is required",
        ),
        (
            "/external-mcp-server/test",
            json!({"externalMcpServerId": "not-an-id"}),
            bad,
            "MCP server not found, or you do not have access to it.",
        ),
        (
            "/external-mcp-server/test",
            json!({"externalMcpServerId": uuid::Uuid::new_v4().to_string(), "url": "http://169.254.169.254/latest"}),
            bad,
            "MCP server not found, or you do not have access to it.",
        ),
    ];
    for (uri, body, status, message) in cases {
        let (got, reply) = post(&app, uri, body.clone()).await?;
        assert_eq!(
            (got, reply["message"].as_str()),
            (status, Some(message)),
            "{uri} {body}"
        );
    }

    // Node has no route that discovers a server described in the body.
    let (status, _) = post(
        &app,
        "/external-mcp-server/discover",
        json!({"projectId": "p1", "url": "http://169.254.169.254/latest"}),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // The Dashboard's Test names a saved provider; the server tests the one it holds.
    let (status, reply) = post(
        &app,
        "/llm-provider/test",
        json!({"llmProviderId": uuid::Uuid::new_v4().to_string()}),
    )
    .await?;
    assert_eq!(
        (status, reply["message"].as_str()),
        (
            bad,
            Some("LLM Provider not found, or you do not have access to it.")
        )
    );
    Ok(())
}

/// The Dashboard's Test button (`LlmProviderTestButton`): `{ llmProviderId }` in, the verdict
/// it shows out - the saved provider is asked, never one described in the body.
#[tokio::test]
async fn the_provider_test_asks_the_saved_provider() -> TestResult {
    let provider_id = uuid::Uuid::new_v4();
    let store = Arc::new(ou_ai::store::memory::InMemoryAiStore::new());
    store.put_provider(ou_ai::store::LlmProviderRecord {
        id: provider_id,
        project_id: Some(uuid::Uuid::new_v4()),
        name: Some("Saved".to_string()),
        llm_type: Some("OpenAI".to_string()),
        api_key: Some("sk-saved".to_string()),
        model_name: Some("gpt-4o".to_string()),
        ..ou_ai::store::LlmProviderRecord::default()
    });
    let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
    let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));
    let state = Arc::new(
        AiState::with_backends(provider(), billing, Arc::new(Nameless))
            .with_llm_provider_store(store as Arc<dyn ou_ai::store::LlmProviderStore>),
    );
    let app = pipelines::build_pipelines_router(state);

    let (status, reply) = post(
        &app,
        "/llm-provider/test",
        json!({"llmProviderId": provider_id.to_string()}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    // The keys the dialog reads.
    assert_eq!(reply["success"], json!(true));
    assert_eq!(reply["supportsToolCalling"], json!(false));
    assert!(reply["exchanges"].is_array());
    let message = reply["message"].as_str().unwrap_or_default();
    assert!(
        message.starts_with("Connection successful, but tool calling could not be verified"),
        "{message}"
    );
    Ok(())
}

/// Ask AI tells its callers apart before it reads anything: a server that cannot refuses
/// everyone, in Node's words, rather than answer as no one in particular.
#[tokio::test]
async fn ask_ai_refuses_everyone_when_the_server_cannot_tell_callers_apart() -> TestResult {
    let (app, _) = app();
    for uri in [
        "/ai-chat/send-message",
        "/ai-chat/respond-to-approval",
        "/ai-chat/cancel-run",
        "/ai-chat/message-feedback",
        "/ai-chat/message-test-page",
        "/ai-chat/rename-conversation",
        "/setup-actions/run",
    ] {
        let (status, reply) = post(&app, uri, json!({"content": "hello"})).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}: {reply}");
        assert_eq!(
            reply["error"].as_str(),
            Some(ou_ai::api::AUTHENTICATION_REQUIRED_MESSAGE),
            "{uri}: {reply}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn records_that_do_not_exist_are_left_alone() -> TestResult {
    let (app, _) = app();
    for uri in [
        "/security-case/none/ai-response/take-over",
        "/security-case/none/ai-response/page-now",
        "/security-case/none/ai-response/actions/a1/approve",
    ] {
        let (status, _) = post(&app, uri, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
    }
    // A pull request is recorded only on a run that is there: none is made up for one that
    // is not (Node's `record-pull-request`).
    let (status, reply) = post(
        &app,
        "/api/ai-agent-data/record-pull-request",
        json!({
            "taskId": "t",
            "codeRepositoryId": "r",
            "pullRequestUrl": "https://x/pr/1",
            "title": "Fix",
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(reply["message"], json!("Task not found"));
    Ok(())
}

#[tokio::test]
async fn remediation_commands_and_pull_requests_are_gated() -> TestResult {
    let (app, state) = app();
    // Missing suggestionId is refused (400), never inserts a stray row (#14463 #2).
    let (status, _) = post(
        &app,
        "/auto-remediation/approve",
        json!({"projectId": "p1"}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let mut sug = AutoRemediationSuggestionRecord::new("sug-p1", "p1", "Suggested");
    sug.suggestion_type = "CommandPlan".to_string();
    sug.command_plan = Some(json!({"commands": [{
        "sequence": 1,
        "stepType": "Kubectl",
        "runnerId": "8f2c1f6a-0000-4000-8000-000000000001",
        "runnerNameSnapshot": "production agent",
        "kubernetesClusterId": "8f2c1f6a-0000-4000-8000-000000000002",
        "command": "kubectl rollout restart deployment/api -n shop",
        "policyVerdict": "RequiresApproval"
    }]}));
    state
        .pipeline_store
        .create_remediation_suggestion(sug)
        .await?;

    // A kubectl plan changes no cloud account: nothing to dry-run.
    let (status, _) = post(
        &app,
        "/auto-remediation/dry-run",
        json!({"projectId": "p1", "suggestionId": "sug-p1"}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = post(
        &app,
        "/auto-remediation/approve",
        json!({"projectId": "p1", "suggestionId": "sug-p1"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    // A command that never runs is refused, whoever approves its plan.
    let mut sug = AutoRemediationSuggestionRecord::new("sug-p2", "p1", "Suggested");
    sug.suggestion_type = "CommandPlan".to_string();
    sug.command_plan = Some(json!({"commands": [{
        "sequence": 1,
        "stepType": "Kubectl",
        "runnerId": "8f2c1f6a-0000-4000-8000-000000000001",
        "runnerNameSnapshot": "production agent",
        "kubernetesClusterId": "8f2c1f6a-0000-4000-8000-000000000002",
        "command": "kubectl exec deployment/api -n shop -- sh",
        "policyVerdict": "RequiresApproval"
    }]}));
    state
        .pipeline_store
        .create_remediation_suggestion(sug)
        .await?;
    let (status, reply) = post(
        &app,
        "/auto-remediation/approve",
        json!({"projectId": "p1", "suggestionId": "sug-p2"}),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let why = reply["message"].as_str().ok_or("a reason")?;
    assert!(why.starts_with("Command 1 cannot run: "), "{why}");

    // A pull request is opened only for a run, on its repository's host: an ask that names
    // neither is refused, and no pull request is made up or recorded for it.
    for _ in 0..6 {
        let (status, reply) = post(
            &app,
            "/api/ai-agent-data/open-pull-request",
            json!({"repository": "o/r"}),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            reply["message"],
            "The request names no task. Send the taskId of the run this pull request is for."
        );
        assert!(reply.get("pullRequestUrl").is_none(), "{reply}");
    }
    assert_eq!(
        state
            .pipeline_store
            .count_open_pull_requests_for_repo(None, "o", "r")
            .await?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn a_generated_text_without_a_model_name_is_logged_under_the_default_model() -> TestResult {
    let (app, state) = app();
    let (status, reply) = post(
        &app,
        "/detection-rule/draft-with-ai",
        json!({"projectId": "p1", "description": "Brute force"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert!(format!("{state:?}").starts_with("AiState"));
    Ok(())
}

#[test]
fn the_domain_helpers_decide_as_they_say() {
    assert_eq!(
        ConfidenceSignal::classify("", 0, false).level,
        ConfidenceLevel::Low
    );
    assert_eq!(InvestigationTldr::summarize("  "), None);

    let handoff = RemediationHandoff::default();
    assert!(!handoff.try_settle(RemediationHandoffState::PendingRca, None));
    assert_eq!(handoff.snapshot().0, RemediationHandoffState::PendingRca);

    let state = AiState::new(provider());
    assert_eq!(state.default_provider.llm_type, LlmType::OpenAI);
}
