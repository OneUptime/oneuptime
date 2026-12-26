#![forbid(unsafe_code)]
//! Consolidated end-to-end integration tests for all 7 OneUptime AI eval tools (`ou-ai-eval`).
//!
//! Uses a real in-process OpenAI-compatible HTTP server (`axum` on `127.0.0.1:0`) called through
//! `PinnedModelBackend` -> `ou_ai::llm::LLMClient::complete`, plus real local PostgreSQL
//! (`OU_TEST_REQUIRE_SERVICES=1` via `ou_testkit`) for Tool 2 (`ai-eval --replay` with Brotli
//! `compressedRecording` AND legacy jsonb `recording`) and Tool 3 (`ai-eval` score mode).

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use ou_ai::ai_context::AiContextActivity;
use ou_ai::governance::AIAgentRunLimits;
use ou_ai::investigation_recording::{
    save_for_run, InvestigationRecordedToolCall, InvestigationRecording,
    InvestigationRecordingInputs, InvestigationRecordingRunLimits, INVESTIGATION_RECORDING_VERSION,
};
use ou_ai_eval::ask_ai::{run_ask_ai_cli, AskAiCliError};
use ou_ai_eval::benchmark::{run_benchmark_cli, BenchmarkCliError};
use ou_ai_eval::cli::EvalEnvironment;
use ou_ai_eval::closed_loop::{
    format_closed_loop_benchmark_report, ClosedLoopBenchmark, ClosedLoopChaosFaultKind,
    ClosedLoopChaosInjection, FormatClosedLoopReportOptions, RunClosedLoopBenchmarkOptions,
    ALL_CLOSED_LOOP_STAGES,
};
use ou_ai_eval::code_agent::{run_code_agent_cli, CodeAgentCliError};
use ou_ai_eval::data_security::{run_data_security_eval_cli, DataSecurityCliError};
use ou_ai_eval::fast_model::{load_fast_model_cases, run_fast_model_cli};
use ou_ai_eval::run_investigation_eval_cli;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

type MockHandler = Arc<dyn Fn(usize, &Value) -> Value + Send + Sync>;

struct MockServerState {
    calls: AtomicUsize,
    handler: MockHandler,
}

async fn chat_completions(
    State(state): State<Arc<MockServerState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let idx = state.calls.fetch_add(1, Ordering::SeqCst);
    Json((state.handler)(idx, &body))
}

struct MockOpenAiServer {
    base_url: String,
    calls: Arc<AtomicUsize>,
    shutdown: Option<oneshot::Sender<()>>,
}

impl MockOpenAiServer {
    async fn start(
        handler: impl Fn(usize, &Value) -> Value + Send + Sync + 'static,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let state = Arc::new(MockServerState {
            calls: AtomicUsize::new(0),
            handler: Arc::new(handler),
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);
        let wrapped = Arc::new(MockServerState {
            calls: AtomicUsize::new(0),
            handler: Arc::new(move |idx, body| {
                calls_ref.fetch_add(1, Ordering::SeqCst);
                (state.handler)(idx, body)
            }),
        });
        let app = Router::new()
            .route("/v1/chat/completions", post(chat_completions))
            .with_state(wrapped);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr: SocketAddr = listener.local_addr()?;
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await;
        });
        Ok(Self {
            base_url: format!("http://{addr}/v1"),
            calls,
            shutdown: Some(tx),
        })
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Drop for MockOpenAiServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

fn openai_text_response(model: &str, content: &str) -> Value {
    json!({
        "id": "chatcmpl-eval-test",
        "object": "chat.completion",
        "model": model,
        "choices": [{
            "index": 0,
            "finish_reason": "stop",
            "message": {
                "role": "assistant",
                "content": content
            }
        }],
        "usage": {
            "prompt_tokens": 120,
            "completion_tokens": 40,
            "total_tokens": 160
        }
    })
}

fn openai_tool_calls_response(model: &str, tool_calls: &[(&str, &str, Value)]) -> Value {
    let calls: Vec<Value> = tool_calls
        .iter()
        .map(|(id, name, args)| {
            json!({
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": args.to_string()
                }
            })
        })
        .collect();
    json!({
        "id": "chatcmpl-eval-tool",
        "object": "chat.completion",
        "model": model,
        "choices": [{
            "index": 0,
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": "",
                "tool_calls": calls
            }
        }],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 25,
            "total_tokens": 125
        }
    })
}

fn messages_from_body(body: &Value) -> Vec<&Value> {
    body.get("messages")
        .and_then(Value::as_array)
        .map(|a| a.iter().collect())
        .unwrap_or_default()
}

fn all_text(body: &Value) -> String {
    messages_from_body(body)
        .into_iter()
        .filter_map(|m| m.get("content").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

fn has_tool_result(body: &Value) -> bool {
    messages_from_body(body)
        .into_iter()
        .any(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
}

// ---------------------------------------------------------------------------
// Tool 1: ai-benchmark (planted-fault investigation benchmark)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tool_1_benchmark_runs_loop_cites_key_evidence_and_writes_reports() -> TestResult {
    let server = MockOpenAiServer::start(|_idx, body| {
        if !has_tool_result(body) {
            openai_tool_calls_response("mock-bench", &[("call-1", "top_exceptions", json!({}))])
        } else {
            openai_text_response(
                "mock-bench",
                "**Summary** — Checkout failures began right after deploy v2.14.0 [C1].\n\n\
                 **Most likely root cause** — Deploy v2.14.0 (#4821) introduced an unchecked read of \
                 `promotion.discount.percentOff` inside `applyDiscount`, throwing a TypeError on expired discount codes [C1].",
            )
        }
    })
    .await?;

    let tmp = TempDir::new()?;
    let out_json = tmp.path().join("ai-benchmark-results.json");
    let out_md = tmp.path().join("summary.md");
    let argv = vec![
        "--llm-type=OpenAICompatible".to_string(),
        "--model=mock-bench".to_string(),
        format!("--base-url={}", server.base_url),
        "--scenario=checkout-deploy-breaks-discounts".to_string(),
        "--fail-under=1".to_string(),
        format!("--report-markdown={}", out_md.display()),
    ];
    let env: EvalEnvironment = BTreeMap::new();

    let exit = run_benchmark_cli(&argv, &env, &out_json)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(exit, 0);
    assert_eq!(server.call_count(), 2);

    let json_val: Value = serde_json::from_str(&std::fs::read_to_string(&out_json)?)?;
    assert_eq!(json_val["summary"]["passedCount"].as_u64(), Some(1));
    assert_eq!(
        json_val["results"][0]["score"]["passed"].as_bool(),
        Some(true)
    );
    assert_eq!(
        json_val["results"][0]["score"]["foundCause"].as_bool(),
        Some(true)
    );
    assert_eq!(
        json_val["results"][0]["score"]["citesKeyEvidence"].as_bool(),
        Some(true)
    );

    let md = std::fs::read_to_string(&out_md)?;
    assert!(md.contains("checkout-deploy-breaks-discounts"));
    assert!(md.contains("PASS"));
    Ok(())
}

// ---------------------------------------------------------------------------
// Tools 2 & 3: ai-eval (score mode) + ai-eval --replay (Brotli + legacy jsonb)
// ---------------------------------------------------------------------------

async fn seed_eval_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (
               version, name, slug, "enableAi", "aiContext"
           )
           VALUES (1, 'Eval Integration', $1, TRUE, 'Checkout runs on pg-primary.')
           RETURNING "_id""#,
    )
    .bind(format!("eval-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn tools_2_and_3_score_and_replay_support_brotli_and_legacy_jsonb_recordings() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_eval_project(&pool).await?;

    // Seed Incident states & severity
    let inc_state: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isResolvedState")
           VALUES (1, $1, 'Resolved', $2, '#22c55e', 2, TRUE) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("res-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let inc_sev: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Sev1', $2, '#ef4444', 1) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("sev-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    // Incident 1: human-written root cause + Brotli compressedRecording + Confirmed + Match
    let inc1: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident" (
               version, "projectId", title, slug, description, "rootCause",
               "currentIncidentStateId", "incidentSeverityId"
           )
           VALUES (
               1, $1, 'Checkout pool exhausted', $2, 'Checkout returning 500s',
               'Connection leak in checkout-api v2.14 left idle transactions open',
               $3, $4
           )
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("inc1-{}", Uuid::new_v4().simple()))
    .bind(inc_state)
    .bind(inc_sev)
    .fetch_one(&pool)
    .await?;

    let run1: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (
               version, "projectId", "runType", status, "triggeredByIncidentId",
               "startedAt", "completedAt", "totalTokens", "llmCallCount", "toolCallCount",
               "autoGrade", "humanVerdict"
           )
           VALUES (
               1, $1, 'Investigation', 'Completed', $2,
               now() - interval '10 minutes', now() - interval '9 minutes',
               420, 2, 1, 'Match', 'Confirmed'
           )
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(inc1)
    .fetch_one(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIRunEvent" (
               version, "projectId", "aiRunId", "sequence", "eventType",
               "toolName", "citationId", "resultSummary"
           )
           VALUES (1, $1, $2, 1, 'ToolCallCompleted', 'search_logs', 'C1', '{"rowCount": 4}'::jsonb)"#,
    )
    .bind(project_id)
    .bind(run1)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentFeed" (
               version, "projectId", "incidentId", "feedInfoInMarkdown",
               "incidentFeedEventType", "displayColor"
           )
           VALUES (
               1, $1, $2,
               '**Summary** — Pool exhausted [C1].\n\n**Most likely root cause** — Connection leak in checkout-api v2.14 [C1].',
               'AIAnalysis', '#6366f1'
           )"#,
    )
    .bind(project_id)
    .bind(inc1)
    .execute(&pool)
    .await?;

    let mut search_args = Map::new();
    search_args.insert("query".to_string(), json!("pool exhausted"));
    let brotli_recording = InvestigationRecording {
        version: INVESTIGATION_RECORDING_VERSION,
        inputs: InvestigationRecordingInputs {
            context_text: "# Incident\nTitle: Checkout pool exhausted".to_string(),
            additional_instructions: None,
            persona_override: None,
            question_override: None,
            ai_context: AiContextActivity::compose(Some("用中文回复"), &[])
                .as_ref()
                .map(AiContextActivity::to_json),
            prompt_time: "2026-11-10T08:30:00.000Z".to_string(),
            run_limits: InvestigationRecordingRunLimits::from(&AIAgentRunLimits::default()),
            max_output_tokens: 4096,
            excluded_tool_names: vec![
                "get_ai_investigation".to_string(),
                "start_investigation".to_string(),
            ],
            extra_tools: Vec::new(),
            provider_name: Some("OpenAICompatible".to_string()),
            model_name: Some("mock-orig".to_string()),
            read_for_its_readers: Some(true),
        },
        tool_calls: vec![InvestigationRecordedToolCall {
            tool_name: "search_logs".to_string(),
            arguments: search_args,
            success: true,
            text: Some(
                "ERROR checkout-api v2.14: connection pool exhausted (idle in transaction)"
                    .to_string(),
            ),
            row_count: Some(4),
            citation_label: Some("Logs: checkout-api".to_string()),
            citation_target: None,
            is_truncated: Some(false),
            duration_ms: Some(12),
        }],
        tool_calls_not_kept: 0,
    };
    save_for_run(&pool, project_id, run1, &brotli_recording)
        .await
        .map_err(|e| format!("save_for_run failed: {e}"))?;

    // Incident 2: what a monitor found for one disk -> must be treated as NO root cause in replay!
    let inc2: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Incident" (
               version, "projectId", title, slug, description, "rootCause",
               "currentIncidentStateId", "incidentSeverityId"
           )
           VALUES (
               1, $1, 'Disk full', $2, 'Monitor check failed',
               'Disk Usage (in %) on disk /data was 95, above the 90 threshold.',
               $3, $4
           )
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("inc2-{}", Uuid::new_v4().simple()))
    .bind(inc_state)
    .bind(inc_sev)
    .fetch_one(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentFeed" (
               version, "projectId", "incidentId", "feedInfoInMarkdown",
               "incidentFeedEventType", "displayColor"
           )
           VALUES (
               1, $1, $2,
               E'**Disk full**\n\n📄 **Root Cause**:\n\nDisk Usage (in %) on disk /data was 95, above the 90 threshold.',
               'IncidentCreated', '#ef4444'
           )"#,
    )
    .bind(project_id)
    .bind(inc2)
    .execute(&pool)
    .await?;

    let run2: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (
               version, "projectId", "runType", status, "triggeredByIncidentId",
               "startedAt", "completedAt", "totalTokens", "llmCallCount", "toolCallCount",
               "autoGrade", "humanVerdict"
           )
           VALUES (
               1, $1, 'Investigation', 'Completed', $2,
               now() - interval '8 minutes', now() - interval '7 minutes',
               210, 1, 0, 'Mismatch', 'Rejected'
           )
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(inc2)
    .fetch_one(&pool)
    .await?;

    save_for_run(&pool, project_id, run2, &brotli_recording)
        .await
        .map_err(|e| format!("save_for_run run2 failed: {e}"))?;

    // Alert 1: human-written root cause + LEGACY jsonb `recording` column (compressedRecording NULL)
    let alert_state: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertState" (version, "projectId", name, color, "order", "isResolvedState")
           VALUES (1, $1, 'Resolved', '#22c55e', 2, TRUE) RETURNING "_id""#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let alert_sev: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Critical', $2, '#ef4444', 1) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("asev-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let alert1: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Alert" (
               version, "projectId", title, description, "rootCause",
               "currentAlertStateId", "alertSeverityId"
           )
           VALUES (
               1, $1, 'High CPU on payments', 'CPU > 95%',
               'Infinite regex retry loop in payments-worker deploy v5.2',
               $2, $3
           )
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .fetch_one(&pool)
    .await?;
    let run3: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (
               version, "projectId", "runType", status, "triggeredByAlertId",
               "startedAt", "completedAt", "totalTokens", "llmCallCount", "toolCallCount",
               "autoGrade", "humanVerdict"
           )
           VALUES (
               1, $1, 'Investigation', 'Completed', $2,
               now() - interval '5 minutes', now() - interval '4 minutes',
               310, 2, 1, 'Match', 'Confirmed'
           )
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(alert1)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertFeed" (
               version, "projectId", "alertId", "feedInfoInMarkdown",
               "alertFeedEventType", "displayColor"
           )
           VALUES (
               1, $1, $2,
               '**Summary** — High CPU on payments.\n\n**Most likely root cause** — Infinite retry loop in payments-worker v5.2.',
               'AIAnalysis', '#6366f1'
           )"#,
    )
    .bind(project_id)
    .bind(alert1)
    .execute(&pool)
    .await?;

    let legacy_recording = json!({
        "version": 1,
        "inputs": {
            "contextText": "# Alert\nTitle: High CPU on payments",
            "aiContext": null,
            "promptTime": "2026-11-10T09:00:00.000Z",
            "runLimits": { "maxWallClockMs": 900000, "timeLimitSource": "AlertInvestigation" },
            "maxOutputTokens": 4096,
            "excludedToolNames": ["get_ai_investigation", "start_investigation"],
            "extraTools": [],
            "readForItsReaders": true
        },
        "toolCalls": [{
            "toolName": "query_metrics",
            "arguments": { "metricName": "cpu_usage" },
            "success": true,
            "text": "payments-worker v5.2 cpu_usage=99.4% regex retry loop",
            "rowCount": 2,
            "citationLabel": "Metrics: cpu_usage"
        }],
        "toolCallsNotKept": 0
    });
    sqlx::query(
        r#"INSERT INTO "AIRunRecording" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "aiRunId", "recording"
           )
           VALUES ($1, now(), now(), 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(run3)
    .bind(legacy_recording)
    .execute(&pool)
    .await?;

    let tmp = TempDir::new()?;
    let score_json = tmp.path().join("eval-corpus.json");
    let replay_json = tmp.path().join("eval-replays.json");

    let mut env: EvalEnvironment = BTreeMap::new();
    env.insert("DATABASE_URL".to_string(), db.url().to_string());

    // 1. Tool 3: Score mode (read-only PG, NO LLM calls)
    let score_argv = vec![format!("--project={project_id}"), "--limit=50".to_string()];
    let score_exit = run_investigation_eval_cli(&score_argv, &env, &score_json, &replay_json)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(score_exit, 0);

    let exported: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&score_json)?)?;
    assert_eq!(exported.len(), 3, "expected 3 labeled runs in corpus");

    // 2. Tool 2: Replay mode against in-process mock OpenAI-compatible HTTP server
    let server = MockOpenAiServer::start(|_idx, body| {
        let prompt = all_text(body);
        if prompt.contains("MATCH, PARTIAL, or MISMATCH") || prompt.contains("Respond with ONLY") {
            return openai_text_response("mock-replay", "MATCH");
        }
        if prompt.contains("Checkout pool exhausted") {
            // Told what its run was: the team's notes, and their language's words for its headings.
            if !prompt.contains("用中文回复") || !prompt.contains(" | 摘要 | ") {
                return openai_text_response("mock-replay", "It was not told of the notes.");
            }
            if !has_tool_result(body) {
                return openai_tool_calls_response(
                    "mock-replay",
                    &[
                        ("call-hit", "search_logs", json!({"query": "pool exhausted"})),
                        ("call-miss", "query_monitors", json!({})),
                    ],
                );
            }
            return openai_text_response(
                "mock-replay",
                "**Summary** — Pool exhausted [C1].\n\n**Most likely root cause** — Connection leak in checkout-api v2.14 [C1].",
            );
        }
        if !has_tool_result(body) {
            return openai_tool_calls_response(
                "mock-replay",
                &[("call-m", "query_metrics", json!({"metricName": "cpu_usage"}))],
            );
        }
        openai_text_response(
            "mock-replay",
            "**Summary** — High CPU [C1].\n\n**Most likely root cause** — Infinite regex retry loop in payments-worker v5.2 [C1].",
        )
    })
    .await?;

    let replay_argv = vec![
        "--replay".to_string(),
        format!("--project={project_id}"),
        "--limit=10".to_string(),
        "--llm-type=OpenAICompatible".to_string(),
        "--model=mock-replay".to_string(),
        format!("--base-url={}", server.base_url),
    ];
    let replay_exit = run_investigation_eval_cli(&replay_argv, &env, &score_json, &replay_json)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(replay_exit, 0);

    let replay_results: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&replay_json)?)?;
    assert_eq!(replay_results.len(), 3);

    // Run 1 (Brotli) replayed cleanly with 1 exact hit + 1 unrecorded call + MATCH grade
    let r1 = replay_results
        .iter()
        .find(|r| r["runId"].as_str() == Some(&run1.to_string()))
        .ok_or("missing run1 in replay results")?;
    assert!(r1["skipped"].is_null(), "run1 should not be skipped: {r1}");
    assert_eq!(r1["replay"]["judgeGrade"].as_str(), Some("Match"));
    assert_eq!(r1["replay"]["answers"]["exact"].as_u64(), Some(1));
    assert_eq!(r1["replay"]["answers"]["notRecorded"].as_u64(), Some(1));

    // Run 2 (OneUptime monitor criteria root cause) skipped as NoRootCause
    let r2 = replay_results
        .iter()
        .find(|r| r["runId"].as_str() == Some(&run2.to_string()))
        .ok_or("missing run2 in replay results")?;
    assert!(
        r2["skipped"].as_str().is_some(),
        "run2 with monitor-generated root cause must be skipped"
    );

    // Run 3 (legacy jsonb Alert recording) replayed cleanly with 1 exact hit + MATCH grade
    let r3 = replay_results
        .iter()
        .find(|r| r["runId"].as_str() == Some(&run3.to_string()))
        .ok_or("missing run3 in replay results")?;
    assert!(r3["skipped"].is_null(), "run3 should not be skipped: {r3}");
    assert_eq!(r3["replay"]["judgeGrade"].as_str(), Some("Match"));
    assert_eq!(r3["replay"]["answers"]["exact"].as_u64(), Some(1));

    Ok(())
}

// ---------------------------------------------------------------------------
// Tool 4: ai-code-agent-benchmark (InHouseCodeAgent end-to-end)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tool_4_code_agent_benchmark_drives_real_in_house_code_agent() -> TestResult {
    let fixed_slugify = "\"use strict\";\n\n\
// A post's title as the part of its URL that names it.\n\
function slugify(title) {\n\
  return String(title)\n\
    .normalize(\"NFKD\")\n\
    .replace(/[\\u0300-\\u036f]/g, \"\")\n\
    .toLowerCase()\n\
    .replace(/[^a-z0-9]+/g, \"-\")\n\
    .replace(/^-+|-+$/g, \"\");\n\
}\n\n\
module.exports = { slugify };\n";

    let server = MockOpenAiServer::start(move |idx, _body| match idx {
        0 => openai_tool_calls_response(
            "mock-code",
            &[("c0", "read_file", json!({ "path": "src/slugify.js" }))],
        ),
        1 => openai_tool_calls_response(
            "mock-code",
            &[(
                "c1",
                "write_file",
                json!({
                    "path": "src/slugify.js",
                    "content": fixed_slugify
                }),
            )],
        ),
        _ => openai_text_response(
            "mock-code",
            "Fixed `src/slugify.js` to normalize diacritics via NFKD and collapse/trim dashes without modifying tests.",
        ),
    })
    .await?;

    let tmp = TempDir::new()?;
    let out_json = tmp.path().join("code-agent-benchmark-results.json");
    let argv = vec![
        "--llm-type=OpenAICompatible".to_string(),
        "--model=mock-code".to_string(),
        format!("--base-url={}", server.base_url),
        "--task=failing-slug-tests".to_string(),
        "--fail-under=1".to_string(),
    ];
    let env: EvalEnvironment = BTreeMap::new();

    let exit = run_code_agent_cli(&argv, &env, &out_json)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(exit, 0);

    let json_val: Value = serde_json::from_str(&std::fs::read_to_string(&out_json)?)?;
    assert_eq!(json_val[0]["taskId"].as_str(), Some("failing-slug-tests"));
    assert_eq!(json_val[0]["passed"].as_bool(), Some(true));
    assert_eq!(json_val[0]["ending"].as_str(), Some("answer"));
    Ok(())
}

// ---------------------------------------------------------------------------
// Tool 5: ask-ai-eval (setup card + real repo DocsAiReader how-do-I)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tool_5_ask_ai_eval_grades_setup_card_and_real_docs_reader() -> TestResult {
    let server = MockOpenAiServer::start(|_idx, body| {
        let prompt = all_text(body);
        if prompt.contains("Monitor example.com every minute") {
            return openai_tool_calls_response(
                "mock-ask",
                &[
                    (
                        "call-mon",
                        "set_up_website_monitoring",
                        json!({"address": "example.com", "checkEveryMinutes": 1}),
                    ),
                    (
                        "call-page",
                        "set_up_paging",
                        json!({"reachMeBy": ["sms"]}),
                    ),
                ],
            );
        }
        let tool_results_count = messages_from_body(body)
            .into_iter()
            .filter(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
            .count();
        if tool_results_count == 0 {
            return openai_tool_calls_response(
                "mock-ask",
                &[(
                    "call-docs",
                    "search_docs",
                    json!({"query": "SMS notification when a monitor is down"}),
                )],
            );
        }
        if tool_results_count == 1 {
            return openai_tool_calls_response(
                "mock-ask",
                &[
                    (
                        "call-read",
                        "read_docs",
                        json!({"page": "notifications/notification-methods"}),
                    ),
                    (
                        "call-page",
                        "find_dashboard_page",
                        json!({"query": "Phone Numbers for SMS Notifications"}),
                    ),
                ],
            );
        }
        openai_text_response(
            "mock-ask",
            "Add your phone number and configure SMS alert notifications [C2].\n\nOpen the SMS settings page [C3].",
        )
    })
    .await?;

    let tmp = TempDir::new()?;
    let out_json = tmp.path().join("ask-ai-eval-results.json");
    let argv = vec![
        "--llm-type=OpenAICompatible".to_string(),
        "--model=mock-ask".to_string(),
        format!("--base-url={}", server.base_url),
        "--case=setup-1,how-do-i-1".to_string(),
        "--fail-under=2".to_string(),
    ];
    let env: EvalEnvironment = BTreeMap::new();

    let exit = run_ask_ai_cli(&argv, &env, &out_json)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(exit, 0);

    let json_val: Value = serde_json::from_str(&std::fs::read_to_string(&out_json)?)?;
    assert_eq!(json_val["summary"]["passedCount"].as_u64(), Some(2));
    Ok(())
}

// ---------------------------------------------------------------------------
// Tool 6: ai-data-security-eval (multi-feature end-to-end with thresholds)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tool_6_data_security_eval_runs_multiple_features_and_writes_markdown() -> TestResult {
    let server = MockOpenAiServer::start(|_idx, body| {
        let prompt = all_text(body);
        if prompt.contains("Luhn") {
            openai_text_response(
                "mock-ds",
                &json!({
                    "dataType": {
                        "name": "Member number",
                        "description": "Ten-digit member numbers with a Luhn check digit.",
                        "category": "Contact and identity",
                        "sensitivity": "Confidential",
                        "pattern": "\\b\\d{10}\\b",
                        "ignoreCase": false,
                        "keywords": [],
                        "nameHints": [],
                        "validator": "Luhn"
                    },
                    "reason": "Ten digits with Luhn check digit."
                })
                .to_string(),
            )
        } else if prompt.contains("stays in the EU")
            || prompt.contains("EU") && prompt.contains("cloudRegions")
        {
            openai_text_response(
                "mock-ds",
                &json!({
                    "rule": {
                        "kind": "Residency",
                        "name": "EU personal data stays in the EU",
                        "dataCategories": ["Contact and identity"],
                        "subjectCountries": ["DE", "FR"],
                        "allowedRegions": ["eu-*", "europe-*", "westeurope", "northeurope"],
                        "severity": "High"
                    },
                    "reason": "Keeps EU personal data in EEA regions."
                })
                .to_string(),
            )
        } else {
            openai_text_response(
                "mock-ds",
                &json!({
                    "rules": [{"ref": "P1", "kind": "pattern", "pattern": "\\bCUST-\\d{6}\\b"}]
                })
                .to_string(),
            )
        }
    })
    .await?;

    let tmp = TempDir::new()?;
    let out_json = tmp.path().join("ai-data-security-eval-results.json");
    let out_md = tmp.path().join("ds-summary.md");
    let argv = vec![
        "--llm-type=OpenAICompatible".to_string(),
        "--model=mock-ds".to_string(),
        format!("--base-url={}", server.base_url),
        "--case=describe-member-numbers-with-luhn,rule-eu-personal-data-stays-in-the-eu,scrub-rules-project-type-in-an-attribute".to_string(),
        "--enforce-thresholds".to_string(),
        format!("--report-markdown={}", out_md.display()),
    ];
    let env: EvalEnvironment = BTreeMap::new();

    let exit = run_data_security_eval_cli(&argv, &env, &out_json)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(exit, 0);

    let json_val: Value = serde_json::from_str(&std::fs::read_to_string(&out_json)?)?;
    assert_eq!(json_val["summary"]["cases"].as_u64(), Some(3));
    assert_eq!(json_val["summary"]["passedCases"].as_u64(), Some(3));
    let md = std::fs::read_to_string(&out_md)?;
    assert!(md.contains("## Data Security AI eval"));
    assert!(md.contains("describe-member-numbers-with-luhn"));
    Ok(())
}

// ---------------------------------------------------------------------------
// Tool 7: ai-fast-model-eval (all 18 cases end-to-end)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tool_7_fast_model_eval_scores_all_18_cases_end_to_end() -> TestResult {
    let cases = load_fast_model_cases()?;
    assert_eq!(cases.len(), 18);
    let expected_by_snippet: Vec<(bool, String, String)> = cases
        .iter()
        .map(|c| {
            let is_grade = c.root_cause.is_some();
            let needle = c
                .root_cause
                .as_deref()
                .unwrap_or_else(|| {
                    c.analysis_markdown
                        .lines()
                        .find(|l| l.trim().len() > 25)
                        .unwrap_or(&c.analysis_markdown)
                })
                .to_string();
            let reply_token = if is_grade {
                c.expected.to_ascii_uppercase()
            } else {
                c.expected.clone()
            };
            (is_grade, needle, reply_token)
        })
        .collect();

    let server = MockOpenAiServer::start(move |_idx, body| {
        let prompt = all_text(body);
        let is_grade_call = prompt.contains("MATCH") && prompt.contains("MISMATCH");
        let answer = expected_by_snippet
            .iter()
            .find(|(is_grade, needle, _)| {
                *is_grade == is_grade_call && prompt.contains(needle.as_str())
            })
            .map(|(_, _, exp)| exp.as_str())
            .unwrap_or("INCONCLUSIVE");
        let model = body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("mock-fast");
        openai_text_response(model, answer)
    })
    .await?;

    let tmp = TempDir::new()?;
    let out_json = tmp.path().join("ai-fast-model-eval-results.json");
    let argv = vec![
        "--llm-type=OpenAICompatible".to_string(),
        "--model=main-mock".to_string(),
        "--fast-model=fast-mock".to_string(),
        format!("--base-url={}", server.base_url),
    ];
    let env: EvalEnvironment = BTreeMap::new();

    let exit = run_fast_model_cli(&argv, &env, &out_json)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(exit, 0);
    assert_eq!(server.call_count(), 36); // 18 main + 18 fast

    let json_val: Value = serde_json::from_str(&std::fs::read_to_string(&out_json)?)?;
    assert_eq!(json_val["results"].as_array().map(Vec::len), Some(18));
    let summary = json_val["summary"]
        .as_array()
        .ok_or("expected summary array")?;
    assert_eq!(summary.len(), 2);
    for entry in summary {
        assert_eq!(entry["cases"].as_u64(), Some(9));
        assert_eq!(entry["modelRight"].as_u64(), Some(9));
        assert_eq!(entry["fastModelRight"].as_u64(), Some(9));
        assert_eq!(entry["agree"].as_u64(), Some(9));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Security guard & CLI --list smoke test across all tools
// ---------------------------------------------------------------------------

#[tokio::test]
async fn all_eval_clis_refuse_api_key_flags_and_support_list() -> TestResult {
    let tmp = TempDir::new()?;
    let env: EvalEnvironment = BTreeMap::new();
    let list_argv = vec!["--list".to_string()];

    assert_eq!(
        run_benchmark_cli(&list_argv, &env, &tmp.path().join("b.json"))
            .await
            .map_err(|e| format!("{e:?}"))?,
        0
    );
    assert_eq!(
        run_code_agent_cli(&list_argv, &env, &tmp.path().join("c.json"))
            .await
            .map_err(|e| format!("{e:?}"))?,
        0
    );
    assert_eq!(
        run_ask_ai_cli(&list_argv, &env, &tmp.path().join("a.json"))
            .await
            .map_err(|e| format!("{e:?}"))?,
        0
    );
    assert_eq!(
        run_data_security_eval_cli(&list_argv, &env, &tmp.path().join("d.json"))
            .await
            .map_err(|e| format!("{e:?}"))?,
        0
    );
    assert_eq!(
        run_fast_model_cli(&list_argv, &env, &tmp.path().join("f.json"))
            .await
            .map_err(|e| format!("{e:?}"))?,
        0
    );

    let key_argv = vec![
        "--llm-type=OpenAI".to_string(),
        "--api-key=sk-should-never-pass".to_string(),
    ];
    assert!(matches!(
        run_benchmark_cli(&key_argv, &env, &tmp.path().join("b.json")).await,
        Err(BenchmarkCliError::Usage(_))
    ));
    assert!(matches!(
        run_ask_ai_cli(&key_argv, &env, &tmp.path().join("a.json")).await,
        Err(AskAiCliError::Usage(_))
    ));
    assert!(matches!(
        run_data_security_eval_cli(&key_argv, &env, &tmp.path().join("d.json")).await,
        Err(DataSecurityCliError::Usage(_))
    ));
    assert!(matches!(
        run_code_agent_cli(
            &[
                "--llm-type=OpenAI".to_string(),
                "--api-key=sk-secret".to_string(),
                "--require-key".to_string(),
            ],
            &env,
            &tmp.path().join("c.json")
        )
        .await,
        Err(CodeAgentCliError::Usage(_))
    ));
    Ok(())
}

// ---------------------------------------------------------------------------
// Closed-loop reliability benchmark & chaos harness (#16116)
// ---------------------------------------------------------------------------

#[test]
fn closed_loop_benchmark_runs_all_8_scenarios_deterministically_and_fails_closed_under_chaos() {
    let clean_a = ClosedLoopBenchmark::run(&RunClosedLoopBenchmarkOptions::default());
    let clean_b = ClosedLoopBenchmark::run(&RunClosedLoopBenchmarkOptions::default());

    assert_eq!(clean_a.scenario_count, 8);
    assert_eq!(clean_a.passed_scenario_count, 8);
    assert_eq!(clean_a.closed_loop_score, 100.0);
    assert_eq!(clean_a.inner_loop_score, 100.0);
    assert_eq!(clean_a.middle_loop_score, 100.0);
    assert_eq!(clean_a.outer_loop_score, 100.0);
    for stage in ALL_CLOSED_LOOP_STAGES {
        assert_eq!(clean_a.stage_pass_rates.get(&stage), Some(&100.0));
    }

    let report_a =
        format_closed_loop_benchmark_report(&clean_a, FormatClosedLoopReportOptions::default());
    let report_b =
        format_closed_loop_benchmark_report(&clean_b, FormatClosedLoopReportOptions::default());
    assert_eq!(report_a, report_b);

    // Every injectable chaos fault must fail closed and drop the composite score.
    for fault in [
        ClosedLoopChaosFaultKind::PostDeploySideEffectRegression,
        ClosedLoopChaosFaultKind::CanaryCriticalMetricDegradation,
        ClosedLoopChaosFaultKind::SloErrorBudgetFreeze,
        ClosedLoopChaosFaultKind::CiCheckFailure,
        ClosedLoopChaosFaultKind::SensitiveDataLeakInReview,
        ClosedLoopChaosFaultKind::ActiveAutonomyDemotion,
    ] {
        let chaos = ClosedLoopBenchmark::run(&RunClosedLoopBenchmarkOptions {
            chaos_injection: Some(ClosedLoopChaosInjection {
                fault_kind: fault,
                target_scenario_id: Some("exception-crash-closed-loop".to_string()),
            }),
            ..RunClosedLoopBenchmarkOptions::default()
        });
        assert_eq!(chaos.passed_scenario_count, 7);
        assert_eq!(chaos.failed_scenario_count, 1);
        assert!(chaos.closed_loop_score < 100.0);
    }
}
