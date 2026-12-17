//! The AI routes on the project's own LLM provider: with `AiState::with_project_llm` every model
//! call goes through `AiService` (the project's provider, or the global one, its credits, daily
//! limits and AI Log), never through the static provider the state was built with; and the
//! insight triage panel, which polls, starts no model call at all.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::*;
use ou_db_pg::DbError;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The project's provider, as `AiService` reaches it: records each call and answers it.
#[derive(Debug, Default)]
struct RecordingProjectLlm {
    seen: Mutex<Vec<AiLogRequest>>,
    tool_call: Option<String>,
}

#[async_trait]
impl ProjectLlm for RecordingProjectLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.total_tokens = 42;
        log.completion_tokens = 12;
        log.model_name = Some("project-model".to_string());
        self.seen.lock().push(request);
        Ok(AiLogResponse {
            content: "Written by the project's provider.".to_string(),
            tool_calls: self.tool_call.as_ref().map(|name| {
                vec![LLMToolCall {
                    id: "call-1".to_string(),
                    name: name.clone(),
                    arguments: Map::new(),
                    arguments_parse_error: None,
                }]
            }),
            stop_reason: Some(if self.tool_call.is_some() {
                StopReason::ToolUse
            } else {
                StopReason::Stop
            }),
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

/// The static provider the state was built with: counts the calls that reach it.
#[derive(Debug, Default)]
struct CountingBackend {
    calls: AtomicUsize,
}

#[async_trait]
impl LlmCompletionBackend for CountingBackend {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(LlmError::Unanswered(
            "the static provider must not be asked".to_string(),
        ))
    }
}

struct Fixture {
    app: axum::Router,
    state: Arc<AiState>,
    project_llm: Arc<RecordingProjectLlm>,
    fallback: Arc<CountingBackend>,
    project_id: String,
}

fn fixture(project_llm: RecordingProjectLlm) -> Fixture {
    let project_llm = Arc::new(project_llm);
    let fallback = Arc::new(CountingBackend::default());
    let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
    let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));
    let state = Arc::new(
        AiState::with_backends(
            LLMProviderConfig {
                llm_type: LlmType::OpenAI,
                api_key: Some("sk-static".to_string()),
                base_url: None,
                model_name: Some("static-model".to_string()),
                is_global_provider: false,
                request_timeout_in_seconds: None,
                azure_api_version: None,
            },
            billing,
            Arc::clone(&fallback) as Arc<dyn LlmCompletionBackend>,
        )
        .with_project_llm(Arc::clone(&project_llm) as Arc<dyn ProjectLlm>),
    );
    let project_id = Uuid::new_v4().to_string();
    state.register_project(&project_id, 5_000);
    Fixture {
        app: pipelines::build_pipelines_router(Arc::clone(&state)),
        state,
        project_llm,
        fallback,
        project_id,
    }
}

async fn post(
    app: &axum::Router,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::to_vec(&body)?))?,
        )
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

#[tokio::test]
async fn generated_text_comes_from_the_projects_provider() -> TestResult {
    let f = fixture(RecordingProjectLlm::default());

    let (status, reply) = post(
        &f.app,
        "/incident-video-call/call-1/call-summary",
        json!({ "projectId": f.project_id }),
    )
    .await?;

    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(
        reply["summary"],
        json!("Written by the project's provider.")
    );
    assert_eq!(f.fallback.calls.load(Ordering::SeqCst), 0);
    let seen = f.project_llm.seen.lock();
    assert_eq!(seen.len(), 1);
    let call = &seen[0];
    assert_eq!(call.project_id.to_string(), f.project_id);
    assert_eq!(call.feature, AI_INCIDENT_CALL_SUMMARY_FEATURE);
    // An interactive call: one attempt, the person waiting gets an answer or an error.
    assert_eq!(call.request_retries, Some(0));
    assert!(call.incident_id.is_none() && call.alert_id.is_none());
    Ok(())
}

#[tokio::test]
async fn the_coding_agents_completion_runs_on_the_projects_provider() -> TestResult {
    let f = fixture(RecordingProjectLlm {
        tool_call: Some("read_file".to_string()),
        ..RecordingProjectLlm::default()
    });

    let (status, reply) = post(
        &f.app,
        "/api/ai-agent-data/llm-completion",
        json!({
            "projectId": f.project_id,
            "messages": [
                { "role": "system", "content": "You fix code." },
                { "role": "user", "content": "Fix the null check." }
            ],
            "tools": [
                { "name": "read_file", "description": "Reads a file.", "inputSchema": { "type": "object" } }
            ],
            "maxTokens": 100_000
        }),
    )
    .await?;

    assert_eq!(status, StatusCode::OK, "{reply}");
    // The keys the Runner's coding agent reads.
    assert_eq!(reply["stopReason"], json!("tool_use"));
    assert_eq!(reply["toolCalls"][0]["name"], json!("read_file"));
    assert_eq!(reply["message"]["role"], json!("assistant"));
    assert_eq!(f.fallback.calls.load(Ordering::SeqCst), 0);

    let seen = f.project_llm.seen.lock();
    assert_eq!(seen.len(), 1);
    let call = &seen[0];
    assert_eq!(call.feature, AI_CODE_FIX_FEATURE);
    assert_eq!(call.messages.len(), 2);
    assert_eq!(call.tools.as_ref().map(Vec::len), Some(1));
    // At most 16,384 output tokens a call, whatever the agent asks for.
    assert_eq!(call.max_tokens, Some(16_384));
    // Source code stays out of the AI Log, and embedded files reach the agent whole.
    assert!(!call.store_content_previews);
    assert!(call.keep_embedded_data);
    Ok(())
}

#[tokio::test]
async fn the_insight_triage_panel_reads_and_never_calls_the_model() -> TestResult {
    let f = fixture(RecordingProjectLlm::default());
    let insight_id = Uuid::new_v4().to_string();
    let now = Utc::now();
    f.state
        .pipeline_store
        .create_insight(AiInsightRecord {
            id: insight_id.clone(),
            project_id: f.project_id.clone(),
            insight_type: "ErrorSpike".to_string(),
            status: "ActionRequired".to_string(),
            severity: "High".to_string(),
            fingerprint: "fp-triage".to_string(),
            title: "Checkout errors doubled".to_string(),
            detail_markdown: "Errors doubled after the deploy.".to_string(),
            service_name: Some("checkout".to_string()),
            evidence: None,
            first_seen_at: now,
            last_seen_at: now,
            occurrence_count: 3,
            triage_ai_run_id: None,
            fix_ai_run_id: None,
            triage_summary_markdown: None,
            triage_completed_at: None,
            human_verdict: None,
            human_verdict_at: None,
            human_verdict_by_user_id: None,
            classification: None,
        })
        .await?;

    // The Dashboard polls the panel: each poll reads, none starts a model call.
    for _ in 0..3 {
        let (status, reply) = post(
            &f.app,
            "/ai-insight/triage-run",
            json!({ "projectId": f.project_id, "insightId": insight_id }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(
            reply,
            json!({
                "run": null,
                "events": [],
                "hasEarlierEvents": false,
                "mayTryAgain": false,
            })
        );
    }

    // Try again is refused in words: this server cannot run an insight's triage yet.
    let (status, reply) = post(
        &f.app,
        "/ai-insight/triage-try-again",
        json!({ "projectId": f.project_id, "insightId": insight_id }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(
        reply["message"],
        json!(pipelines::INSIGHT_TRIAGE_NOT_AVAILABLE_MESSAGE)
    );

    // Another project's insight, or none, is not found.
    let (status, _) = post(
        &f.app,
        "/ai-insight/triage-run",
        json!({ "projectId": f.project_id, "insightId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    assert!(f.project_llm.seen.lock().is_empty());
    assert_eq!(f.fallback.calls.load(Ordering::SeqCst), 0);
    let insight = f
        .state
        .pipeline_store
        .get_insight(&insight_id)
        .await?
        .ok_or("the insight is still there")?;
    assert!(insight.triage_summary_markdown.is_none());
    Ok(())
}

#[tokio::test]
async fn telemetry_tools_without_postgres_say_they_read_nothing() -> TestResult {
    let executor = UnavailableObservabilityExecutor;
    let outcome = executor
        .execute_observability_tool(&Uuid::new_v4().to_string(), "query_logs", &Map::new())
        .await;
    assert_eq!(
        outcome.err().as_deref(),
        Some(OBSERVABILITY_TOOLS_UNAVAILABLE_MESSAGE)
    );
    Ok(())
}
