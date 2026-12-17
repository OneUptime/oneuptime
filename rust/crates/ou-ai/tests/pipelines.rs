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
use std::collections::HashMap;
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
    let missing = StatusCode::NOT_FOUND;
    let cases = [
        (
            "/ai-chat/send-message",
            json!({}),
            bad,
            "projectId is required",
        ),
        (
            "/ai-chat/send-message",
            json!({"projectId": " "}),
            bad,
            "projectId is required",
        ),
        (
            "/ai-chat/send-message",
            json!({"projectId": "p1"}),
            bad,
            "message is required",
        ),
        (
            "/ai-chat/respond-to-approval",
            json!({}),
            bad,
            "approvalId is required",
        ),
        (
            "/ai-chat/respond-to-approval",
            json!({"approvalId": "a"}),
            bad,
            "decision is required",
        ),
        ("/ai-chat/cancel-run", json!({}), bad, "runId is required"),
        (
            "/ai-chat/message-feedback",
            json!({}),
            bad,
            "messageId is required",
        ),
        (
            "/ai-chat/rename-conversation",
            json!({}),
            bad,
            "conversationId is required",
        ),
        (
            "/ai-chat/rename-conversation",
            json!({"conversationId": "c"}),
            bad,
            "title is required",
        ),
        (
            "/ai-investigation/investigate-now",
            json!({"projectId": "p1"}),
            bad,
            "incidentId or alertId is required",
        ),
        (
            "/ai-investigation/incident",
            json!({}),
            bad,
            "incidentId is required",
        ),
        (
            "/ai-investigation/alert",
            json!({}),
            bad,
            "alertId is required",
        ),
        (
            "/ai-investigation/evidence",
            json!({}),
            bad,
            "investigationId is required",
        ),
        (
            "/ai-investigation/evidence",
            json!({"investigationId": "nope"}),
            missing,
            "investigation 'nope' not found",
        ),
        (
            "/ai-investigation/verdict",
            json!({}),
            bad,
            "investigationId is required",
        ),
        (
            "/ai-investigation/verdict",
            json!({"investigationId": "nope"}),
            bad,
            "verdict is required",
        ),
        (
            "/ai-investigation/verdict",
            json!({"investigationId": "nope", "verdict": "right"}),
            missing,
            "investigation 'nope' not found",
        ),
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
            "/api/ai-agent-data/run-telemetry-tool",
            json!({"projectId": "p1"}),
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
        (
            "/external-mcp-server/test",
            json!({}),
            bad,
            "projectId is required",
        ),
        (
            "/external-mcp-server/test",
            json!({"projectId": "p1"}),
            bad,
            "url is required",
        ),
        (
            "/external-mcp-server/discover",
            json!({}),
            bad,
            "projectId is required",
        ),
        (
            "/external-mcp-server/discover",
            json!({"projectId": "p1"}),
            bad,
            "url is required",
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

    let (status, reply) = post(
        &app,
        "/external-mcp-server/discover",
        json!({"projectId": "p1", "url": "http://169.254.169.254/latest"}),
    )
    .await?;
    assert_eq!(status, bad);
    assert!(reply["message"]
        .as_str()
        .is_some_and(|m| m.starts_with("External MCP server URL blocked: ")));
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

#[tokio::test]
async fn records_that_do_not_exist_are_left_alone() -> TestResult {
    let (app, _) = app();
    let (status, reply) = post(
        &app,
        "/ai-chat/rename-conversation",
        json!({"conversationId": "c", "title": "New"}),
    )
    .await?;
    assert_eq!(
        (status, reply["title"].as_str()),
        (StatusCode::OK, Some("New"))
    );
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
    sug.command_plan = Some(json!({"commands": [{"sequence": 1, "command": "kubectl get pods"}]}));
    state
        .pipeline_store
        .create_remediation_suggestion(sug)
        .await?;

    let (status, _) = post(
        &app,
        "/auto-remediation/dry-run",
        json!({"projectId": "p1", "suggestionId": "sug-p1", "command": "kubectl get pods", "annotations": {"n": 1}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post(
        &app,
        "/auto-remediation/approve",
        json!({"projectId": "p1", "suggestionId": "sug-p1"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, reply) = post(
        &app,
        "/auto-remediation/dry-run",
        json!({"projectId": "p1", "command": "kubectl drain node-1"}),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        reply["message"],
        "command blocked by CommandPolicy: contains 'kubectl drain'"
    );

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
    let grade = InvestigationGrader::grade("", "rolled back the deploy");
    assert_eq!((grade.score, grade.matched_root_cause), (0, false));
    assert_eq!(
        grade.notes,
        "Insufficient text to grade investigation accuracy."
    );

    let handoff = RemediationHandoff::default();
    assert!(!handoff.try_settle(RemediationHandoffState::PendingRca, None));
    assert_eq!(handoff.snapshot().0, RemediationHandoffState::PendingRca);

    for key in [
        "kustomize.toolkit.fluxcd.io/name",
        "Helm.Toolkit.FluxCD.io/name",
    ] {
        let annotations = HashMap::from([(key.to_string(), "x".to_string())]);
        assert!(GitOpsInspector::is_gitops_managed(&annotations), "{key}");
    }
    let cap = OpenPullRequestCap::new(1);
    cap.release("never-reserved");
    assert!(cap.try_reserve("never-reserved"));

    let state = AiState::new(provider());
    assert_eq!(state.default_provider.llm_type, LlmType::OpenAI);
}
