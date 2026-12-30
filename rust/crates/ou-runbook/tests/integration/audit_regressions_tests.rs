//! Regression tests for Runbook, Runner, and AI-Agent audit findings:
//! - `#14460`: Dual-format `RunbookStep` & `RunbookStepExecutionState` wire parity,
//!   `RunbookExecutionStatus` wire strings, cross-replica Cancel CAS & write-before-enqueue,
//!   Runner concurrency slot claiming & poll backoff, optional OTLP self-telemetry, and
//!   deprecated kubernetes-agent chart (14.0.2–14.0.8) registration.
//! - `#14407`: `RunnerJobStatus::Completed` serialized as `"Succeeded"` (decoding both
//!   `"Succeeded"` and `"Completed"`), and persisting rotated webhook secrets & agent keys with 500 on DB error.
//! - `#14412`: Bounded `Content-Encoding: gzip` JSON body inflation on Runner & AI-agent
//!   ingest routes (including `data-observability/result` without `Content-Type`).

use axum::{
    body::Body,
    extract::{Request as AxumRequest, State},
    http::{HeaderMap, HeaderValue, Method, Request, StatusCode},
    routing::post,
    Json, Router,
};
use chrono::Utc;
use flate2::write::GzEncoder;
use flate2::Compression;
use http_body_util::BodyExt as _;
use ou_config::EnvSource;
use ou_http_kit::SsrfPolicy;
use ou_runbook::{
    build_router, compute_next_poll_delay_ms, inflate_ingest_json_body, DefaultWorkerStepExecutor,
    EngineError, InMemoryRunbookQueue, PgRunbookStore, RegisteredKubernetesAiAgent,
    RegisteredResourceAiAgent, RegisteredRunner, Runbook, RunbookExecutionEngine,
    RunbookExecutionStatus, RunbookServerState, RunbookStep, RunbookStepExecutionState,
    RunbookStepExecutionStatus, RunbookStepType, RunbookTriggerType, RunnerCapabilitySet,
    RunnerConfig, RunnerConnectionStatus, RunnerIngestClient, RunnerJobStatus, RunnerMetricsState,
    RunnerOtlpExporter, RunnerRegistrationMode, RunnerRuntime, StartRunbookRequest,
    WorkerStepExecutor, MAX_IDLE_POLL_INTERVAL_MS, MAX_INGEST_DECOMPRESSED_BODY_BYTES,
    MAX_POLL_BACKOFF_MS, MAX_RETRY_AFTER_MS,
};
use ou_runtime::app_metrics::process;
use ou_runtime::own_telemetry::{
    TracesSampler, NOTHING_EXPORTED_WITHOUT_A_HEADER, NOT_SERVED_WITH_TELEMETRY_OFF,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::io::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn free_port() -> Result<u16, Box<dyn std::error::Error>> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

fn gzip_bytes(input: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(input)?;
    Ok(encoder.finish()?)
}

async fn send_request(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut req = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = router.clone().oneshot(req.body(Body::from(body))?).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed))
}

#[test]
fn dashboard_and_flat_runbook_step_dual_format_roundtrip() -> TestResult {
    let runner_id = Uuid::new_v4();
    let k8s_runner_id = Uuid::new_v4();

    // Dashboard / Node wire format (RunbookStep.ts: type, title, order, continueOnFailure, config: {...}).
    let dashboard_steps = json!([
        {
            "id": "step-manual",
            "type": "Manual",
            "title": "Confirm rollback window",
            "description": "Coordinate with on-call lead",
            "order": 1,
            "continueOnFailure": true,
            "config": {
                "instructions": "Verify error budget before proceeding"
            }
        },
        {
            "id": "step-js",
            "type": "JavaScript",
            "title": "Compute target replicas",
            "order": 2,
            "config": {
                "script": "console.log('replicas=3'); return 3;",
                "agentId": "global",
                "timeoutInMs": 12000
            }
        },
        {
            "id": "step-bash",
            "type": "Bash",
            "title": "Restart service",
            "order": 3,
            "requireApprovalBeforeRunning": true,
            "config": {
                "script": "systemctl restart api",
                "agentId": runner_id.to_string(),
                "claimTimeoutInMs": 90000
            }
        },
        {
            "id": "step-http",
            "type": "HttpRequest",
            "title": "Notify webhook",
            "order": 4,
            "config": {
                "url": "https://hooks.example.com/notify",
                "method": "POST",
                "headersJson": "{\"X-Custom\":\"yes\"}",
                "body": "{\"ok\":true}"
            }
        },
        {
            "id": "step-ai",
            "type": "AI",
            "title": "Summarize incident",
            "order": 5,
            "config": {
                "prompt": "Summarize recent error logs",
                "outputSchema": { "type": "object", "properties": { "summary": { "type": "string" } } }
            }
        },
        {
            "id": "step-ssh",
            "type": "SSH",
            "title": "Check disk",
            "order": 6,
            "config": {
                "host": "10.0.0.5",
                "username": "ops",
                "port": 2222,
                "signIn": "key",
                "hostKey": "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA",
                "script": "df -h",
                "agentId": ""
            }
        },
        {
            "id": "step-k8s",
            "type": "Kubernetes",
            "title": "Check pods",
            "order": 7,
            "config": {
                "kubeconfig": "apiVersion: v1",
                "script": "kubectl get pods",
                "agentId": k8s_runner_id.to_string()
            }
        }
    ]);

    let decoded: Vec<RunbookStep> = serde_json::from_value(dashboard_steps)?;
    assert_eq!(decoded.len(), 7);

    assert_eq!(decoded[0].id, "step-manual");
    assert_eq!(decoded[0].name, "Confirm rollback window");
    assert_eq!(decoded[0].step_type, RunbookStepType::Manual);
    assert!(decoded[0].continue_on_error);
    assert_eq!(decoded[0].order, Some(1));
    assert_eq!(
        decoded[0]
            .payload
            .get("instructions")
            .and_then(Value::as_str),
        Some("Verify error budget before proceeding")
    );
    assert_eq!(
        decoded[0]
            .payload
            .get("description")
            .and_then(Value::as_str),
        Some("Coordinate with on-call lead")
    );

    // `agentId: "global"` decodes as `runner_id: None` without error.
    assert_eq!(decoded[1].step_type, RunbookStepType::JavaScript);
    assert_eq!(decoded[1].runner_id, None);
    assert_eq!(decoded[1].timeout_in_ms, 12_000);
    assert_eq!(decoded[1].script, "console.log('replicas=3'); return 3;");

    // `agentId: "<uuid>"` and `claimTimeoutInMs` and `requireApprovalBeforeRunning`.
    assert_eq!(decoded[2].step_type, RunbookStepType::Bash);
    assert_eq!(decoded[2].runner_id, Some(runner_id));
    assert_eq!(decoded[2].claim_timeout_ms, Some(90_000));
    assert!(decoded[2].require_approval_before_running);

    // HttpRequest `headersJson` preserved inside payload.
    assert_eq!(decoded[3].step_type, RunbookStepType::HttpRequest);
    assert_eq!(
        decoded[3]
            .payload
            .get("headersJson")
            .and_then(Value::as_str),
        Some("{\"X-Custom\":\"yes\"}")
    );

    // AI step `prompt` & `outputSchema` preserved.
    assert_eq!(decoded[4].step_type, RunbookStepType::Ai);
    assert_eq!(
        decoded[4].payload.get("prompt").and_then(Value::as_str),
        Some("Summarize recent error logs")
    );
    assert!(decoded[4].payload.get("outputSchema").is_some());

    // SSH step with empty `agentId: ""` decodes cleanly as `runner_id: None`.
    assert_eq!(decoded[5].step_type, RunbookStepType::Ssh);
    assert_eq!(decoded[5].runner_id, None);
    assert_eq!(decoded[5].script, "df -h");
    assert_eq!(
        decoded[5].payload.get("host").and_then(Value::as_str),
        Some("10.0.0.5")
    );

    // Kubernetes step.
    assert_eq!(decoded[6].step_type, RunbookStepType::Kubernetes);
    assert_eq!(decoded[6].runner_id, Some(k8s_runner_id));
    assert_eq!(decoded[6].script, "kubectl get pods");

    // Re-serialize to Dashboard wire JSON and verify round-trip fidelity!
    let reserialized = serde_json::to_value(&decoded)?;
    let arr = reserialized
        .as_array()
        .ok_or("expected JSON array for serialized steps")?;
    assert_eq!(arr[0]["type"], "Manual");
    assert_eq!(arr[0]["title"], "Confirm rollback window");
    assert_eq!(arr[0]["continueOnFailure"], true);
    assert_eq!(
        arr[0]["config"]["instructions"],
        "Verify error budget before proceeding"
    );
    assert_eq!(arr[2]["config"]["agentId"], runner_id.to_string());
    assert_eq!(arr[2]["config"]["script"], "systemctl restart api");

    let roundtripped: Vec<RunbookStep> = serde_json::from_value(reserialized)?;
    assert_eq!(roundtripped.len(), 7);
    assert_eq!(roundtripped[2].runner_id, Some(runner_id));
    assert_eq!(roundtripped[2].script, "systemctl restart api");
    assert_eq!(
        roundtripped[3].payload["headersJson"],
        "{\"X-Custom\":\"yes\"}"
    );

    // Existing flat Rust format still deserializes cleanly.
    let flat_step: RunbookStep = serde_json::from_value(json!({
        "id": "flat-1",
        "name": "Flat bash",
        "stepType": "Bash",
        "script": "echo hi",
        "runnerId": runner_id,
        "continueOnError": true,
        "claimTimeoutMs": 60000,
        "timeoutInMs": 45000
    }))?;
    assert_eq!(flat_step.id, "flat-1");
    assert_eq!(flat_step.name, "Flat bash");
    assert_eq!(flat_step.step_type, RunbookStepType::Bash);
    assert_eq!(flat_step.script, "echo hi");
    assert_eq!(flat_step.runner_id, Some(runner_id));
    assert!(flat_step.continue_on_error);
    assert_eq!(flat_step.claim_timeout_ms, Some(60_000));
    assert_eq!(flat_step.timeout_in_ms, 45_000);

    Ok(())
}

#[test]
fn node_format_step_execution_state_and_status_wire_parity() -> TestResult {
    // RunbookExecutionStatus wire parity with Dashboard RunbookExecutionStatus.ts.
    assert_eq!(
        serde_json::to_value(RunbookExecutionStatus::WaitingOnRunner)?,
        json!("Running")
    );
    assert_eq!(
        serde_json::from_value::<RunbookExecutionStatus>(json!("WaitingOnRunner"))?,
        RunbookExecutionStatus::WaitingOnRunner
    );
    assert_eq!(
        serde_json::from_value::<RunbookExecutionStatus>(json!("Running"))?,
        RunbookExecutionStatus::Running
    );
    assert_eq!(
        serde_json::to_value(RunbookExecutionStatus::WaitingForManualStep)?,
        json!("WaitingForManualStep")
    );

    // RunnerJobStatus wire parity (#14407): Completed -> "Succeeded", decodes both.
    assert_eq!(RunnerJobStatus::Completed.as_str(), "Succeeded");
    assert_eq!(
        serde_json::to_value(RunnerJobStatus::Completed)?,
        json!("Succeeded")
    );
    assert_eq!(
        serde_json::from_value::<RunnerJobStatus>(json!("Succeeded"))?,
        RunnerJobStatus::Completed
    );
    assert_eq!(
        serde_json::from_value::<RunnerJobStatus>(json!("Completed"))?,
        RunnerJobStatus::Completed
    );

    // RunbookStepExecutionState in Node/Dashboard format.
    let node_step_exec: RunbookStepExecutionState = serde_json::from_value(json!({
        "step": {
            "id": "m1",
            "type": "Manual",
            "title": "Approve deploy",
            "order": 1,
            "config": { "instructions": "Review diff" }
        },
        "status": "WaitingForUser",
        "runnerJobId": "",
        "startedAt": "",
        "notes": "Waiting on SRE",
        "structuredOutput": { "approved": false }
    }))?;
    assert_eq!(
        node_step_exec.status,
        RunbookStepExecutionStatus::WaitingForManualStep
    );
    assert_eq!(node_step_exec.runner_job_id, None);
    assert_eq!(node_step_exec.started_at, None);
    assert_eq!(node_step_exec.note.as_deref(), Some("Waiting on SRE"));
    assert_eq!(
        node_step_exec.structured_output,
        Some(json!({ "approved": false }))
    );

    let wire = serde_json::to_value(&node_step_exec)?;
    assert_eq!(wire["status"], "WaitingForUser");
    assert_eq!(wire["notes"], "Waiting on SRE");
    assert_eq!(wire["structuredOutput"], json!({ "approved": false }));

    // Legacy `note` field and `Cancelled` status decode cleanly too.
    let cancelled_exec: RunbookStepExecutionState = serde_json::from_value(json!({
        "step": {
            "id": "b1",
            "name": "Run check",
            "stepType": "Bash",
            "script": "true"
        },
        "status": "Cancelled",
        "note": "Stopped by operator"
    }))?;
    assert_eq!(cancelled_exec.status, RunbookStepExecutionStatus::Cancelled);
    assert_eq!(cancelled_exec.note.as_deref(), Some("Stopped by operator"));
    assert_eq!(
        serde_json::to_value(RunbookStepExecutionStatus::WaitingOnRunner)?,
        json!("Running")
    );
    Ok(())
}

#[tokio::test]
async fn http_step_executor_parses_dashboard_headers_json() -> TestResult {
    let seen_headers: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let capture = seen_headers.clone();
    let app = Router::new().route(
        "/hook",
        post(move |headers: HeaderMap| {
            let capture = capture.clone();
            async move {
                let mut guard = capture.lock();
                for (k, v) in &headers {
                    if let Ok(s) = v.to_str() {
                        guard.push((k.as_str().to_string(), s.to_string()));
                    }
                }
                (StatusCode::OK, Json(json!({ "received": true })))
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let step: RunbookStep = serde_json::from_value(json!({
        "id": "http-1",
        "type": "HttpRequest",
        "title": "Post dashboard headersJson",
        "order": 1,
        "config": {
            "url": format!("http://127.0.0.1:{}/hook", addr.port()),
            "method": "POST",
            "headersJson": "{\"X-Dashboard-Header\":\"from-json-string\"}",
            "body": "{\"hello\":\"world\"}"
        }
    }))?;

    let executor = DefaultWorkerStepExecutor {
        ssrf_policy: SsrfPolicy {
            allow_private_networks: true,
            allowlist: ou_http_kit::AllowlistEntry::parse("127.0.0.1")
                .into_iter()
                .collect(),
            ..SsrfPolicy::default()
        },
        fixed_ips: None,
        ..DefaultWorkerStepExecutor::default()
    };
    let result = executor.execute_http_step(&step).await;
    assert!(result.success, "expected HTTP step success: {result:?}");
    let captured = seen_headers.lock().clone();
    assert!(
        captured
            .iter()
            .any(|(k, v)| k == "x-dashboard-header" && v == "from-json-string"),
        "expected X-Dashboard-Header in {captured:?}"
    );
    Ok(())
}

#[tokio::test]
async fn gzip_ingest_body_inflation_across_runner_and_ai_agent_routes() -> TestResult {
    // 1. Direct unit checks on `inflate_ingest_json_body`.
    let mut gzip_hdrs = HeaderMap::new();
    gzip_hdrs.insert("content-encoding", HeaderValue::from_static("gzip"));

    let valid_gz = gzip_bytes(br#"{"ok":true,"count":42}"#)?;
    let parsed =
        inflate_ingest_json_body(&gzip_hdrs, &valid_gz, MAX_INGEST_DECOMPRESSED_BODY_BYTES)
            .map_err(|_| "expected valid gzip JSON object to inflate")?;
    assert_eq!(parsed, json!({ "ok": true, "count": 42 }));

    // UTF-8 BOM, lone surrogate escapes (cut UTF-16 emoji), and overflow numbers are accepted
    // both plain and gzipped.
    let surrogate_plain = br#"{"success":true,"output":"bad \ud83d","n":1e400}"#;
    let parsed_surrogate = inflate_ingest_json_body(
        &HeaderMap::new(),
        surrogate_plain,
        MAX_INGEST_DECOMPRESSED_BODY_BYTES,
    )
    .map_err(|_| "expected lone surrogate JSON to parse")?;
    assert_eq!(
        parsed_surrogate,
        json!({ "success": true, "output": "bad \u{fffd}", "n": null })
    );
    let bom_gz = gzip_bytes(b"\xef\xbb\xbf{\"success\":true,\"output\":\"cut \\ud83d\"}")?;
    let parsed_bom =
        inflate_ingest_json_body(&gzip_hdrs, &bom_gz, MAX_INGEST_DECOMPRESSED_BODY_BYTES)
            .map_err(|_| "expected gzipped BOM + lone surrogate JSON to parse")?;
    assert_eq!(
        parsed_bom,
        json!({ "success": true, "output": "cut \u{fffd}" })
    );

    // Empty body with Content-Encoding: gzip -> 400.
    let err_empty = inflate_ingest_json_body(&gzip_hdrs, b"", MAX_INGEST_DECOMPRESSED_BODY_BYTES)
        .err()
        .ok_or("expected error for empty gzip body")?;
    assert_eq!(err_empty.status(), StatusCode::BAD_REQUEST);

    // Corrupt gzip -> 400.
    let err_corrupt =
        inflate_ingest_json_body(&gzip_hdrs, b"not-gzip", MAX_INGEST_DECOMPRESSED_BODY_BYTES)
            .err()
            .ok_or("expected error for corrupt gzip")?;
    assert_eq!(err_corrupt.status(), StatusCode::BAD_REQUEST);

    // Gzipped JSON array (non-object) -> 400.
    let arr_gz = gzip_bytes(b"[1,2,3]")?;
    let err_non_obj =
        inflate_ingest_json_body(&gzip_hdrs, &arr_gz, MAX_INGEST_DECOMPRESSED_BODY_BYTES)
            .err()
            .ok_or("expected error for non-object gzip JSON")?;
    assert_eq!(err_non_obj.status(), StatusCode::BAD_REQUEST);

    // Unsupported encoding (br) -> 415.
    let mut br_hdrs = HeaderMap::new();
    br_hdrs.insert("content-encoding", HeaderValue::from_static("br"));
    let err_br = inflate_ingest_json_body(&br_hdrs, b"{}", MAX_INGEST_DECOMPRESSED_BODY_BYTES)
        .err()
        .ok_or("expected 415 for br")?;
    assert_eq!(err_br.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

    // Oversized decompressed payload -> 413.
    let big_payload = format!("{{\"data\":\"{}\"}}", "a".repeat(2_048));
    let big_gz = gzip_bytes(big_payload.as_bytes())?;
    let err_bomb = inflate_ingest_json_body(&gzip_hdrs, &big_gz, 512)
        .err()
        .ok_or("expected 413 for oversized decompressed gzip body")?;
    assert_eq!(err_bomb.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // More JSON values than are read -> 413, packed or not.
    let many = format!("{{\"data\":[{}]}}", vec!["[]"; 1_000_000].join(","));
    for (headers, sent) in [
        (&gzip_hdrs, gzip_bytes(many.as_bytes())?),
        (&HeaderMap::new(), many.into_bytes()),
    ] {
        let refused = inflate_ingest_json_body(headers, &sent, MAX_INGEST_DECOMPRESSED_BODY_BYTES)
            .err()
            .ok_or("expected 413 for more JSON values than are read")?;
        assert_eq!(refused.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    // 2. End-to-end HTTP route checks with gzipped bodies across runner, k8s AI, and resource AI ingest!
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let engine = Arc::new(engine);
    let state = Arc::new(RunbookServerState::new(engine.clone()));
    let project_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let k8s_agent_id = Uuid::new_v4();
    let resource_agent_id = Uuid::new_v4();

    state.upsert_runner(RegisteredRunner {
        id: runner_id,
        project_id: Some(project_id),
        key: "rk-gzip".to_string(),
        is_global_runner: false,
        is_kubernetes_agent: false,
        cluster_identifier: None,
        capabilities: RunnerCapabilitySet::default(),
        version: None,
        host_info: json!({}),
        takes_code_fixes: None,
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(Utc::now()),
    });
    state.upsert_kubernetes_ai_agent(RegisteredKubernetesAiAgent {
        id: k8s_agent_id,
        project_id,
        cluster_identifier: "prod-gzip".to_string(),
        key: ou_runbook::sha256_hex("k8s-gzip"),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(Utc::now()),
        version: None,
    });
    state.upsert_resource_ai_agent(RegisteredResourceAiAgent {
        id: resource_agent_id,
        project_id,
        resource_type: "Postgres".to_string(),
        resource_identifier: "pg-main".to_string(),
        resource_name: "pg-main".to_string(),
        key: ou_runbook::sha256_hex("res-gzip"),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(Utc::now()),
        version: None,
    });

    let router = build_router(state.clone());

    // Simulate `ou-agent`'s `submit_data_observability_result`: Content-Encoding: gzip,
    // x-agent-id / x-agent-key headers, and NO Content-Type header!
    let db_obs_payload = json!({
        "storeId": Uuid::new_v4(),
        "tables": [{ "name": "orders", "rowCount": 12345 }]
    });
    let db_obs_gz = gzip_bytes(&serde_json::to_vec(&db_obs_payload)?)?;
    let (status, resp) = send_request(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/data-observability/result",
        &[
            ("content-encoding", "gzip"),
            ("x-agent-id", &resource_agent_id.to_string()),
            ("x-agent-key", "res-gzip"),
        ],
        db_obs_gz,
    )
    .await?;
    // Read and authenticated, and then refused: this server is built without Data Observability.
    assert_eq!(
        status,
        StatusCode::NOT_IMPLEMENTED,
        "gzipped DB obs result was not read: {resp}"
    );
    assert_eq!(
        resp["message"],
        ou_runbook::DATA_OBSERVABILITY_NOT_SERVED_MESSAGE
    );

    // Gzipped runner heartbeat with `x-gzip` encoding.
    let hb_gz = gzip_bytes(&serde_json::to_vec(&json!({
        "agentId": runner_id,
        "agentKey": "rk-gzip",
        "agentVersion": "18.8.0"
    }))?)?;
    let (status, resp) = send_request(
        &router,
        Method::POST,
        "/runner-ingest/heartbeat",
        &[
            ("content-encoding", "x-gzip"),
            ("content-type", "application/json"),
        ],
        hb_gz,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "x-gzip runner heartbeat failed: {resp}"
    );
    assert_eq!(resp["status"], "ok");

    // Gzipped Kubernetes AI agent heartbeat.
    let k8s_hb_gz = gzip_bytes(&serde_json::to_vec(&json!({
        "agentId": k8s_agent_id,
        "agentKey": "k8s-gzip"
    }))?)?;
    let (status, resp) = send_request(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/heartbeat",
        &[("content-encoding", "gzip")],
        k8s_hb_gz,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "gzip k8s AI heartbeat failed: {resp}"
    );
    assert_eq!(resp["status"], "ok");

    Ok(())
}

#[tokio::test]
async fn runner_concurrency_claims_multiple_jobs_per_tick_and_poll_backoff() -> TestResult {
    // 1. Unit tests for `compute_next_poll_delay_ms` (Node PollRunbookWork.ts parity).
    let steady_min = compute_next_poll_delay_ms(5_000, 0, 0, None, 0.0);
    let steady_max = compute_next_poll_delay_ms(5_000, 0, 0, None, 1.0);
    assert_eq!(steady_min, Duration::from_millis(4_250));
    assert_eq!(steady_max, Duration::from_millis(5_000));

    // Exponential failure backoff capped at MAX_POLL_BACKOFF_MS (60s) with ±25% jitter.
    let fail1 = compute_next_poll_delay_ms(5_000, 1, 0, None, 1.0);
    assert_eq!(fail1, Duration::from_millis(5_000));
    let fail2 = compute_next_poll_delay_ms(5_000, 2, 0, None, 0.5);
    assert_eq!(fail2, Duration::from_millis(10_000));
    let fail10 = compute_next_poll_delay_ms(5_000, 10, 0, None, 0.5);
    assert_eq!(fail10, Duration::from_millis(MAX_POLL_BACKOFF_MS));

    // Retry-After floor + positive jitter, capped at MAX_RETRY_AFTER_MS (300s).
    let retry_after = compute_next_poll_delay_ms(5_000, 1, 0, Some(Duration::from_secs(20)), 0.0);
    assert_eq!(retry_after, Duration::from_secs(20));
    let retry_after_capped =
        compute_next_poll_delay_ms(5_000, 1, 0, Some(Duration::from_secs(900)), 0.0);
    assert_eq!(
        retry_after_capped,
        Duration::from_millis(MAX_RETRY_AFTER_MS)
    );

    // Idle backoff after 3+ consecutive empty polls ramps toward MAX_IDLE_POLL_INTERVAL_MS (15s).
    let idle = compute_next_poll_delay_ms(5_000, 0, 10, None, 0.5);
    assert_eq!(idle, Duration::from_millis(MAX_IDLE_POLL_INTERVAL_MS));

    // 2. Live loop test: with CONCURRENCY=4 and POLL_INTERVAL_MS=60000 (60s), ALL 4 jobs
    //    must be claimed in the FIRST poll tick (not 1 per 60s!).
    let remaining_jobs = Arc::new(AtomicUsize::new(4));
    let results_received = Arc::new(AtomicUsize::new(0));
    let rem_clone = remaining_jobs.clone();
    let res_clone = results_received.clone();
    let app = Router::new().fallback(move |req: AxumRequest| {
        let rem = rem_clone.clone();
        let res = res_clone.clone();
        async move {
            let path = req.uri().path().to_string();
            if path.ends_with("/claim-next-job") {
                let prev = rem.try_update(Ordering::SeqCst, Ordering::SeqCst, |v| v.checked_sub(1));
                if prev.is_ok() {
                    return (
                        StatusCode::OK,
                        Json(json!({
                            "job": {
                                "jobId": Uuid::new_v4(),
                                "stepId": "concurrent-step",
                                "stepType": "Bash",
                                "script": "echo ok",
                                "timeoutInMs": 15_000
                            }
                        })),
                    );
                }
                return (StatusCode::OK, Json(json!({ "job": null })));
            }
            if path.ends_with("/result") {
                res.fetch_add(1, Ordering::SeqCst);
                return (StatusCode::OK, Json(json!({ "accepted": true })));
            }
            (StatusCode::OK, Json(json!({ "status": "ok" })))
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let temp = TempDir::new()?;
    let port = free_port()?;
    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", base);
    env.set("ONEUPTIME_RUNNER_ID", Uuid::new_v4().to_string());
    env.set("ONEUPTIME_RUNNER_KEY", "concurrent-runner-key");
    env.set("ONEUPTIME_RUNNER_CONCURRENCY", "4");
    // 60s poll interval proves all 4 jobs were claimed on tick 1, with room
    // for a loaded machine to run them!
    env.set("ONEUPTIME_RUNNER_POLL_INTERVAL_MS", "60000");
    env.set("PORT", port.to_string());
    env.set("TMPDIR", temp.path().display().to_string());

    let runtime = RunnerRuntime::from_config(RunnerConfig::from_env(&env)?)?;
    let (stop_tx, stop_rx) = watch::channel(false);
    let handle = tokio::spawn(runtime.run_until(stop_rx));

    let start = Instant::now();
    let deadline = start + Duration::from_secs(30);
    while results_received.load(Ordering::SeqCst) < 4 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let elapsed = start.elapsed();
    let _ = stop_tx.send(true);
    tokio::time::timeout(Duration::from_secs(10), handle).await???;

    assert_eq!(
        results_received.load(Ordering::SeqCst),
        4,
        "expected all 4 jobs claimed & completed on tick 1 (elapsed {elapsed:?})"
    );
    assert!(
        elapsed < Duration::from_secs(30),
        "all 4 jobs should finish well inside the 60s poll interval (took {elapsed:?})"
    );
    Ok(())
}

#[tokio::test]
async fn runner_legacy_k8s_agent_registration_retries_403_and_redacts_secrets() -> TestResult {
    let ingest_secret = format!("super-secret-ingest-{}", Uuid::new_v4());
    let otlp_secret = format!("super-secret-otlp-{}", Uuid::new_v4());
    let issued_runner_id = Uuid::new_v4();
    let issued_runner_key = format!("issued-runner-key-{}", Uuid::new_v4());

    let reg_attempts = Arc::new(AtomicUsize::new(0));
    let heartbeats = Arc::new(AtomicUsize::new(0));
    let reg_clone = reg_attempts.clone();
    let hb_clone = heartbeats.clone();
    let echo_secret = ingest_secret.clone();
    let issued_key_clone = issued_runner_key.clone();

    let app = Router::new().fallback(move |req: AxumRequest| {
        let reg = reg_clone.clone();
        let hb = hb_clone.clone();
        let echo_secret = echo_secret.clone();
        let issued_key_clone = issued_key_clone.clone();
        async move {
            let path = req.uri().path().to_string();
            if path == "/runner-ingest/register-kubernetes-agent" {
                let attempt = reg.fetch_add(1, Ordering::SeqCst);
                if attempt == 0 {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({
                            "message": format!("Previous instance online for key {echo_secret}"),
                            "reason": "previous_instance_online",
                            "retryAfterSeconds": 0.05
                        })),
                    );
                }
                return (
                    StatusCode::OK,
                    Json(json!({
                        "runnerId": issued_runner_id,
                        "runnerKey": issued_key_clone,
                        "clusterId": "eks-chart-14-0-8",
                        "isBoundToCluster": true,
                        "bindingState": "first_bind",
                        "capabilities": {
                            "canRunRunbooks": false,
                            "canRunCodeFixTasks": false,
                            "canRunAiCommands": true
                        }
                    })),
                );
            }
            if path == "/runner-ingest/heartbeat" {
                hb.fetch_add(1, Ordering::SeqCst);
            }
            (StatusCode::OK, Json(json!({ "status": "ok", "job": null })))
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let temp = TempDir::new()?;
    let port = free_port()?;
    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", base.clone());
    env.set("ONEUPTIME_KUBERNETES_CLUSTER_NAME", "eks-chart-14-0-8");
    env.set("ONEUPTIME_INGESTION_KEY", ingest_secret.clone());
    env.set("ONEUPTIME_KUBERNETES_AGENT_CHART_VERSION", "14.0.8");
    env.set("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:9");
    env.set(
        "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
        format!("x-oneuptime-token={otlp_secret}"),
    );
    env.set("PORT", port.to_string());
    env.set("TMPDIR", temp.path().display().to_string());

    let cfg = RunnerConfig::from_env(&env)?;
    // Verify Debug output never prints ingestion_key or otlp_headers secrets.
    let reg_mode = cfg.validate_registration()?;
    let (roots, _) = cfg.trust_roots();
    let otlp = RunnerOtlpExporter::from_config(&cfg, &roots)
        .ok_or("expected OTLP exporter to be enabled")?;
    for shown in [
        format!("{cfg:?}"),
        format!("{reg_mode:?}"),
        format!("{otlp:?}"),
    ] {
        assert!(
            !shown.contains(&ingest_secret),
            "leaked ingestion key: {shown}"
        );
        assert!(!shown.contains(&otlp_secret), "leaked OTLP header: {shown}");
    }
    assert!(matches!(
        reg_mode,
        RunnerRegistrationMode::KubernetesAgent { .. }
    ));

    // Direct call on attempt 0 gets 403, redacts ingestion key, and returns retryAfterSeconds.
    let first_err = RunnerIngestClient::register_kubernetes_agent(
        &base,
        "eks-chart-14-0-8",
        &ingest_secret,
        "1.0.0",
        &Map::new(),
        None,
        None,
    )
    .await
    .err()
    .ok_or("expected first registration attempt to fail with 403")?;
    assert_eq!(first_err.status, Some(403));
    assert_eq!(
        first_err.reason.as_deref(),
        Some("previous_instance_online")
    );
    assert!(!first_err.message.contains(&ingest_secret));
    assert!(first_err.message.contains("[redacted ingestion key]"));
    assert!(first_err.retry_after.is_some());

    // Reset attempt counter so RunnerRuntime experiences 403 -> retry -> 200 -> heartbeat!
    reg_attempts.store(0, Ordering::SeqCst);
    // Disable OTLP for this runtime loop check so it doesn't hit port 9.
    let mut loop_cfg = cfg;
    loop_cfg.disable_telemetry = true;

    let runtime = RunnerRuntime::from_config(loop_cfg)?;
    let (stop_tx, stop_rx) = watch::channel(false);
    let handle = tokio::spawn(runtime.run_until(stop_rx));

    let deadline = Instant::now() + Duration::from_secs(10);
    while heartbeats.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(reg_attempts.load(Ordering::SeqCst) >= 2);
    assert!(heartbeats.load(Ordering::SeqCst) >= 1);

    let _ = stop_tx.send(true);
    tokio::time::timeout(Duration::from_secs(10), handle).await???;
    Ok(())
}

#[tokio::test]
async fn runner_otlp_self_telemetry_exports_metrics_and_job_spans() -> TestResult {
    #[derive(Clone, Default)]
    struct OtlpCapture {
        metrics: Arc<Mutex<Vec<(String, Value)>>>,
        traces: Arc<Mutex<Vec<(String, Value)>>>,
    }

    async fn handle_metrics(
        State(cap): State<OtlpCapture>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> StatusCode {
        let tok = headers
            .get("x-oneuptime-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        cap.metrics.lock().push((tok, body));
        StatusCode::OK
    }

    async fn handle_traces(
        State(cap): State<OtlpCapture>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> StatusCode {
        let tok = headers
            .get("x-oneuptime-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        cap.traces.lock().push((tok, body));
        StatusCode::OK
    }

    let cap = OtlpCapture::default();
    let otlp_app = Router::new()
        .route("/v1/metrics", post(handle_metrics))
        .route("/v1/traces", post(handle_traces))
        .with_state(cap.clone());
    let otlp_listener = TcpListener::bind("127.0.0.1:0").await?;
    let otlp_url = format!("http://{}", otlp_listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(otlp_listener, otlp_app).await;
    });

    // Mock OneUptime serving 1 Bash job so RunnerRuntime emits a real `runner.job runbook/Bash` span!
    let served = Arc::new(AtomicUsize::new(0));
    let served_clone = served.clone();
    let ou_app = Router::new().fallback(move |req: AxumRequest| {
        let served = served_clone.clone();
        async move {
            let path = req.uri().path().to_string();
            if path.ends_with("/claim-next-job") && served.fetch_add(1, Ordering::SeqCst) == 0 {
                return (
                    StatusCode::OK,
                    Json(json!({
                        "job": {
                            "jobId": Uuid::new_v4(),
                            "stepId": "otlp-step",
                            "stepType": "Bash",
                            "script": "echo telemetry-ok",
                            "timeoutInMs": 15_000
                        }
                    })),
                );
            }
            (
                StatusCode::OK,
                Json(json!({ "status": "ok", "accepted": true, "job": null })),
            )
        }
    });
    let ou_listener = TcpListener::bind("127.0.0.1:0").await?;
    let ou_url = format!("http://{}", ou_listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(ou_listener, ou_app).await;
    });

    let temp = TempDir::new()?;
    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", ou_url);
    env.set("ONEUPTIME_RUNNER_ID", Uuid::new_v4().to_string());
    env.set("ONEUPTIME_RUNNER_KEY", "otlp-runner-key");
    env.set("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", otlp_url);
    env.set(
        "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
        "x-oneuptime-token=otlp-token-123",
    );
    env.set("OTEL_SERVICE_NAME", "custom-runner-svc");
    env.set("PORT", free_port()?.to_string());
    env.set("TMPDIR", temp.path().display().to_string());

    let cfg = RunnerConfig::from_env(&env)?;
    let (roots, _) = cfg.trust_roots();
    let exporter = RunnerOtlpExporter::from_config(&cfg, &roots).ok_or("expected OTLP exporter")?;
    let metrics_state = RunnerMetricsState::new(RunnerCapabilitySet::default(), None);
    exporter.export_metrics_once(&metrics_state, 12.5).await?;
    {
        let m = cap.metrics.lock();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].0, "otlp-token-123");
        let service_name_attr = m[0].1["resourceMetrics"][0]["resource"]["attributes"]
            .as_array()
            .and_then(|attrs| attrs.iter().find(|a| a["key"] == "service.name"))
            .and_then(|a| a["value"]["stringValue"].as_str());
        assert_eq!(service_name_attr, Some("custom-runner-svc"));
    }

    let runtime = RunnerRuntime::from_config(cfg)?;
    let (stop_tx, stop_rx) = watch::channel(false);
    let handle = tokio::spawn(runtime.run_until(stop_rx));

    let deadline = Instant::now() + Duration::from_secs(10);
    while cap.traces.lock().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let _ = stop_tx.send(true);
    tokio::time::timeout(Duration::from_secs(10), handle).await???;

    let spans = cap.traces.lock();
    assert!(!spans.is_empty(), "expected runner.job OTLP span export");
    assert_eq!(spans[0].0, "otlp-token-123");
    let span = &spans[0].1["resourceSpans"][0]["scopeSpans"][0]["spans"][0];
    assert_eq!(span["name"], "runner.job runbook/Bash");
    assert_eq!(span["status"]["code"], 1);
    Ok(())
}

// ============================================================================
// Live PostgreSQL Regression Tests
// ============================================================================

async fn try_fresh_pg(
) -> Result<Option<(ou_testkit::TestPgDatabase, sqlx::PgPool)>, Box<dyn std::error::Error>> {
    match ou_db_pg::testing::fresh_pool().await {
        Ok(Some(pair)) => Ok(Some(pair)),
        Ok(None) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            Ok(None)
        }
        Ok(None) => Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into()),
        Err(err) if std::env::var("OU_TEST_REQUIRE_SERVICES").ok().as_deref() != Some("1") => {
            eprintln!("skipping live PG regression test: {err}");
            Ok(None)
        }
        Err(err) => Err(err.into()),
    }
}

async fn seed_pg_project(pool: &sqlx::PgPool) -> Result<Uuid, Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    let slug = format!("audit-proj-{}", &project_id.simple().to_string()[..10]);
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, NOW(), NOW(), 1, 'Audit Project', $2)"#,
    )
    .bind(project_id)
    .bind(slug)
    .execute(pool)
    .await?;
    Ok(project_id)
}

#[tokio::test]
async fn pg_dashboard_format_steps_and_step_executions_never_wiped_on_cancel() -> TestResult {
    let Some((_db, pool)) = try_fresh_pg().await? else {
        return Ok(());
    };
    let project_id = seed_pg_project(&pool).await?;
    let runbook_id = Uuid::new_v4();
    let exec_id = Uuid::new_v4();

    // Seed Runbook with Dashboard-format steps JSON directly in Postgres.
    let dashboard_steps = json!([
        {
            "id": "dash-manual-1",
            "type": "Manual",
            "title": "Confirm mitigation",
            "order": 1,
            "continueOnFailure": false,
            "config": { "instructions": "Confirm canary looks healthy" }
        },
        {
            "id": "dash-bash-2",
            "type": "Bash",
            "title": "Scale deployment",
            "order": 2,
            "config": { "script": "echo scaled", "agentId": "" }
        }
    ]);
    sqlx::query(
        r#"INSERT INTO "Runbook" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "name", "slug", "isEnabled", "isWebhookEnabled", "steps"
           ) VALUES ($1, NOW(), NOW(), 1, $2, 'Dashboard Runbook', $3, TRUE, FALSE, $4)"#,
    )
    .bind(runbook_id)
    .bind(project_id)
    .bind(format!("dash-rb-{}", runbook_id.simple()))
    .bind(&dashboard_steps)
    .execute(&pool)
    .await?;

    let store = Arc::new(PgRunbookStore::new(pool.clone()));
    let loaded_rb = store
        .get_runbook(runbook_id)
        .await?
        .ok_or("expected dashboard runbook from PG")?;
    assert_eq!(loaded_rb.steps.len(), 2);
    assert_eq!(loaded_rb.steps[0].id, "dash-manual-1");
    assert_eq!(loaded_rb.steps[0].name, "Confirm mitigation");
    assert_eq!(loaded_rb.steps[1].script, "echo scaled");

    // Seed RunbookExecution with Node-format stepExecutions (`WaitingForUser`, `notes`).
    let node_step_execs = json!([
        {
            "step": dashboard_steps[0],
            "status": "WaitingForUser",
            "notes": "Initial check"
        },
        {
            "step": dashboard_steps[1],
            "status": "Pending"
        }
    ]);
    sqlx::query(
        r#"INSERT INTO "RunbookExecution" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "runbookId",
               "runbookNameSnapshot", "status", "triggerType", "stepExecutions"
           ) VALUES ($1, NOW(), NOW(), 1, $2, $3, 'Legacy Dash Runbook', 'WaitingForManualStep', 'Manual', $4)"#,
    )
    .bind(exec_id)
    .bind(project_id)
    .bind(runbook_id)
    .bind(&node_step_execs)
    .execute(&pool)
    .await?;

    let loaded_exec = store
        .get_execution(exec_id)
        .await?
        .ok_or("expected execution from PG")?;
    assert_eq!(loaded_exec.step_executions.len(), 2);
    assert_eq!(
        loaded_exec.step_executions[0].status,
        RunbookStepExecutionStatus::WaitingForManualStep
    );
    assert_eq!(
        loaded_exec.step_executions[0].note.as_deref(),
        Some("Initial check")
    );

    // Cancel via HTTP router -> must preserve stepExecutions in Postgres (NEVER wipe to `[]`)!
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let state = Arc::new(RunbookServerState::new(Arc::new(engine)).with_pg_store(store.clone()));
    let router = build_router(state);
    let user_id = Uuid::new_v4();
    let (status, cancel_body) = send_request(
        &router,
        Method::POST,
        &format!("/runbook/execution/{exec_id}/cancel"),
        &[
            ("x-user-id", &user_id.to_string()),
            ("x-project-id", &project_id.to_string()),
            ("x-permissions", "runbook:execute"),
        ],
        b"{}".to_vec(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "cancel failed: {cancel_body}");
    assert_eq!(cancel_body["status"], "Cancelled");

    let after_cancel = store
        .get_execution(exec_id)
        .await?
        .ok_or("missing cancelled exec")?;
    assert_eq!(after_cancel.status, RunbookExecutionStatus::Cancelled);
    assert_eq!(
        after_cancel.step_executions.len(),
        2,
        "cancel must never overwrite stepExecutions with []"
    );

    // A step of no type this server knows is never dropped: its run says that it cannot carry it
    // out, and runs the others (#17046).
    let bad_rb_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "name", "slug", "isEnabled", "isWebhookEnabled", "steps"
           ) VALUES ($1, NOW(), NOW(), 1, $2, 'Corrupt Runbook', $3, TRUE, FALSE, $4)"#,
    )
    .bind(bad_rb_id)
    .bind(project_id)
    .bind(format!("corrupt-rb-{}", bad_rb_id.simple()))
    .bind(json!([{"id": "broken-no-type"}]))
    .execute(&pool)
    .await?;
    let odd = store
        .get_runbook(bad_rb_id)
        .await?
        .ok_or("the runbook is gone")?;
    assert_eq!(odd.steps.len(), 1);
    assert_eq!(odd.steps[0].id, "broken-no-type");
    assert_eq!(odd.steps[0].step_type.known(), None);

    Ok(())
}

#[tokio::test]
async fn pg_cross_replica_cancel_cas_and_write_before_enqueue() -> TestResult {
    let Some((_db, pool)) = try_fresh_pg().await? else {
        return Ok(());
    };
    let project_id = seed_pg_project(&pool).await?;
    let store = Arc::new(PgRunbookStore::new(pool.clone()));

    // 1. Write-before-enqueue: when queue.enqueue fails, the execution row ALREADY existed in PG
    //    and is marked Failed instead of disappearing or stranding Scheduled!
    let runbook_id = Uuid::new_v4();
    let rb = Runbook {
        id: runbook_id,
        project_id,
        name: "Write Before Enqueue".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![serde_json::from_value(json!({
            "id": "s1",
            "type": "Manual",
            "title": "Wait",
            "order": 1,
            "config": { "instructions": "Check" }
        }))?],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    };
    store.upsert_runbook(&rb).await?;

    let queue = Arc::new(InMemoryRunbookQueue::default());
    queue.fail_next_enqueue("simulated queue outage");
    let engine = Arc::new(
        RunbookExecutionEngine::new(
            queue.clone(),
            Arc::new(DefaultWorkerStepExecutor::default()),
        )
        .with_pg_store(store.clone()),
    );
    engine.upsert_runbook(rb.clone());

    let start_err = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id,
                project_id,
                trigger_type: RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            Utc::now(),
        )
        .await
        .err()
        .ok_or("expected QueueDispatchFailed")?;
    assert!(matches!(start_err, EngineError::QueueDispatchFailed(_)));
    let failed_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "RunbookExecution" WHERE "runbookId" = $1 AND "status" = 'Failed'"#,
    )
    .bind(runbook_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(failed_count, 1);

    // 3. Cross-replica Cancel CAS: API replica cancels in Postgres while worker replica tries
    //    to upsert a stale Running/Completed snapshot.
    let exec = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id,
                project_id,
                trigger_type: RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            Utc::now(),
        )
        .await?;
    let mut stale_worker_snapshot = exec.clone();
    stale_worker_snapshot.status = RunbookExecutionStatus::Completed;

    // Simulate API replica cancelling directly in Postgres.
    sqlx::query(r#"UPDATE "RunbookExecution" SET "status" = 'Cancelled' WHERE "_id" = $1"#)
        .bind(exec.id)
        .execute(&pool)
        .await?;

    let applied = store
        .upsert_execution_if_active(&stale_worker_snapshot)
        .await?;
    assert!(
        !applied,
        "stale worker upsert must NOT overwrite Cancelled execution in Postgres"
    );
    let pg_status = store.get_execution_status(exec.id).await?;
    assert_eq!(pg_status, Some(RunbookExecutionStatus::Cancelled));

    // Worker's `run_execution` reloads PG status and refuses to advance past Cancelled.
    let after_run = engine.run_execution(exec.id, Utc::now()).await?;
    assert_eq!(after_run.status, RunbookExecutionStatus::Cancelled);

    Ok(())
}

#[tokio::test]
async fn pg_rotated_webhook_secret_and_agent_keys_return_500_on_db_error() -> TestResult {
    let Some((_db, pool)) = try_fresh_pg().await? else {
        return Ok(());
    };
    let project_id = seed_pg_project(&pool).await?;
    let store = Arc::new(PgRunbookStore::new(pool.clone()));

    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let engine = Arc::new(engine);
    let runbook_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();

    let rb = Runbook {
        id: runbook_id,
        project_id,
        name: "Secret Rotation Test".to_string(),
        is_enabled: true,
        is_webhook_enabled: true,
        webhook_secret_key: None,
        steps: Vec::new(),
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    };
    store.upsert_runbook(&rb).await?;
    engine.upsert_runbook(rb);

    let state = Arc::new(RunbookServerState::new(engine).with_pg_store(store));
    state.add_telemetry_ingest_key("ingest-err-key", project_id);

    // Seed existing runner & AI agents in memory so re-key branches also hit DB write!
    state.upsert_runner(RegisteredRunner {
        id: Uuid::new_v4(),
        project_id: Some(project_id),
        key: "old-k8s-runner-key".to_string(),
        is_global_runner: false,
        is_kubernetes_agent: true,
        cluster_identifier: Some("cluster-err".to_string()),
        capabilities: RunnerCapabilitySet {
            can_run_runbooks: false,
            can_run_code_fix_tasks: false,
            can_run_ai_commands: true,
        },
        version: None,
        host_info: json!({}),
        takes_code_fixes: None,
        connection_status: RunnerConnectionStatus::Disconnected,
        last_alive: None,
    });
    state.upsert_kubernetes_ai_agent(RegisteredKubernetesAiAgent {
        id: Uuid::new_v4(),
        project_id,
        cluster_identifier: "cluster-k8s-ai-err".to_string(),
        key: ou_runbook::sha256_hex("old-k8s-ai-key"),
        connection_status: RunnerConnectionStatus::Disconnected,
        last_alive: None,
        version: None,
    });
    state.upsert_resource_ai_agent(RegisteredResourceAiAgent {
        id: Uuid::new_v4(),
        project_id,
        resource_type: "Host".to_string(),
        resource_identifier: "host-err".to_string(),
        resource_name: "host-err".to_string(),
        key: ou_runbook::sha256_hex("old-res-ai-key"),
        connection_status: RunnerConnectionStatus::Disconnected,
        last_alive: None,
        version: None,
    });

    // 1. Live-pool write errors (SELECT succeeds, INSERT fails FK constraint on unknown Project ID)
    //    must return 500 instead of returning an unsaved runnerKey / agentKey!
    let missing_project_id = Uuid::new_v4();
    state.add_telemetry_ingest_key("fk-err-key", missing_project_id);
    let router = build_router(state.clone());
    let fk_headers = [
        ("content-type", "application/json"),
        ("x-oneuptime-token", "fk-err-key"),
    ];
    let (status, body) = send_request(
        &router,
        Method::POST,
        "/runner-ingest/register-kubernetes-agent",
        &fk_headers,
        serde_json::to_vec(&json!({ "clusterName": "cluster-fk-err" }))?,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "new k8s runner FK failure should return 500: {body}"
    );
    assert!(body.get("runnerKey").is_none());

    let (status, body) = send_request(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/register",
        &fk_headers,
        serde_json::to_vec(&json!({ "clusterName": "cluster-k8s-ai-fk-err" }))?,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "new k8s AI agent FK failure should return 500: {body}"
    );
    assert!(body.get("agentKey").is_none());

    let (status, body) = send_request(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/register",
        &fk_headers,
        serde_json::to_vec(&json!({
            "resourceType": "Host",
            "resourceIdentifier": "host-fk-err"
        }))?,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "new resource AI agent FK failure should return 500: {body}"
    );
    assert!(body.get("agentKey").is_none());

    // 2. Live-pool webhook secret write error (SELECT succeeds, UPDATE raises via trigger)
    //    must return 500 instead of handing out an unsaved rotated secretKey!
    sqlx::query(
        r#"
        CREATE OR REPLACE FUNCTION reject_runbook_webhook_secret_update()
        RETURNS TRIGGER AS $$
        BEGIN
            RAISE EXCEPTION 'simulated webhookSecretKey persistence failure';
        END;
        $$ LANGUAGE plpgsql;
        "#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"
        CREATE TRIGGER trg_reject_webhook_secret
        BEFORE UPDATE OF "webhookSecretKey" ON "Runbook"
        FOR EACH ROW EXECUTE FUNCTION reject_runbook_webhook_secret_update();
        "#,
    )
    .execute(&pool)
    .await?;

    let user_id_str = user_id.to_string();
    let project_id_str = project_id.to_string();
    let op_headers = [
        ("content-type", "application/json"),
        ("x-user-id", user_id_str.as_str()),
        ("x-project-id", project_id_str.as_str()),
        ("x-permissions", "runbook:execute,runbook:manage-webhook"),
    ];

    // Webhook secret reset fails with 500 instead of handing out an unsaved key.
    let (status, body) = send_request(
        &router,
        Method::POST,
        &format!("/runbook/webhook-secret/{runbook_id}/reset"),
        &op_headers,
        b"{}".to_vec(),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "reset body: {body}"
    );
    assert!(body.get("secretKey").is_none());

    // First-read auto-generated webhook secret fails with 500 too.
    let (status, body) = send_request(
        &router,
        Method::POST,
        &format!("/runbook/webhook-secret/{runbook_id}"),
        &op_headers,
        b"{}".to_vec(),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "read body: {body}"
    );
    assert!(body.get("secretKey").is_none());

    // 3. Closed-pool re-key writes also return 500 instead of handing out unsaved rotated keys.
    pool.close().await;

    let ingest_headers = [
        ("content-type", "application/json"),
        ("x-oneuptime-token", "ingest-err-key"),
    ];
    let (status, body) = send_request(
        &router,
        Method::POST,
        "/runner-ingest/register-kubernetes-agent",
        &ingest_headers,
        serde_json::to_vec(&json!({ "clusterName": "cluster-err" }))?,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "k8s runner body: {body}"
    );
    assert!(body.get("runnerKey").is_none());

    let (status, body) = send_request(
        &router,
        Method::POST,
        "/kubernetes-ai-agent-ingest/register",
        &ingest_headers,
        serde_json::to_vec(&json!({ "clusterName": "cluster-k8s-ai-err" }))?,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "k8s AI body: {body}"
    );
    assert!(body.get("agentKey").is_none());

    let (status, body) = send_request(
        &router,
        Method::POST,
        "/resource-ai-agent-ingest/register",
        &ingest_headers,
        serde_json::to_vec(&json!({
            "resourceType": "Host",
            "resourceIdentifier": "host-err"
        }))?,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "res AI body: {body}"
    );
    assert!(body.get("agentKey").is_none());

    Ok(())
}

#[test]
fn runner_telemetry_settings_follow_nodes_headers_sampling_and_prometheus() -> TestResult {
    // 1. Semicolon-separated OneUptime headers (including '=' in base64/token values) +
    //    per-signal standard OTEL headers merged underneath.
    let env = EnvSource::from_pairs([
        (
            "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
            "https://oneuptime.example.com/otlp/",
        ),
        (
            "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
            "x-oneuptime-token=abc==;x-team=core",
        ),
        ("OTEL_EXPORTER_OTLP_HEADERS", "x-team=fallback,x-std=1"),
        ("OTEL_EXPORTER_OTLP_LOGS_HEADERS", "x-log-only=yes"),
        ("OTEL_METRIC_EXPORT_INTERVAL", "15000"),
        ("OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE", "Delta"),
        ("OPENTELEMETRY_TRACES_SAMPLE_RATIO", "0.25"),
        ("OTEL_TRACES_SAMPLER", "traceidratio"),
        ("OTEL_TRACES_SAMPLER_ARG", "0.75"),
        ("OPENTELEMETRY_PROMETHEUS_PORT", "9464"),
        ("HOSTNAME", "runner-node-1"),
        ("NODE_ENV", "production"),
    ]);
    let cfg = RunnerConfig::from_env(&env)?;
    assert!(cfg.otlp_telemetry_enabled());
    assert!(cfg.otlp_export_traces && cfg.otlp_export_metrics && cfg.otlp_export_logs);
    assert_eq!(
        cfg.otlp_traces_headers
            .get("x-oneuptime-token")
            .map(String::as_str),
        Some("abc==")
    );
    assert_eq!(
        cfg.otlp_traces_headers.get("x-team").map(String::as_str),
        Some("core")
    );
    assert_eq!(
        cfg.otlp_traces_headers.get("x-std").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        cfg.otlp_logs_headers.get("x-log-only").map(String::as_str),
        Some("yes")
    );
    assert_eq!(cfg.otlp_metric_export_interval_ms, 15_000);
    assert!(cfg.otlp_metrics_delta);
    assert!((cfg.otlp_traces_sample_ratio - 0.25).abs() < f64::EPSILON);
    assert_eq!(
        cfg.otlp_traces_sampler.map(TracesSampler::ratio),
        Some(0.75)
    );
    assert_eq!(cfg.prometheus_port, Some(9464));
    assert!(
        cfg.warnings.is_empty(),
        "unexpected warnings: {:?}",
        cfg.warnings
    );

    // 2. Endpoint with no headers sends nothing and emits Node's exact warning.
    let no_header_env = EnvSource::from_pairs([(
        "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
        "http://collector:4318",
    )]);
    let no_header_cfg = RunnerConfig::from_env(&no_header_env)?;
    assert!(!no_header_cfg.otlp_telemetry_enabled());
    assert!(no_header_cfg
        .warnings
        .iter()
        .any(|w| w == NOTHING_EXPORTED_WITHOUT_A_HEADER));

    // 3. `none` opts into headerless export; unreadable headers warn by position without secrets.
    let headerless_env = EnvSource::from_pairs([
        (
            "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
            "http://collector:4318",
        ),
        ("OPENTELEMETRY_EXPORTER_OTLP_HEADERS", "none"),
    ]);
    let headerless_cfg = RunnerConfig::from_env(&headerless_env)?;
    assert!(headerless_cfg.otlp_telemetry_enabled());
    assert!(headerless_cfg.otlp_without_headers);
    assert!(headerless_cfg.warnings.is_empty());

    let bad_header_env = EnvSource::from_pairs([
        (
            "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
            "http://collector:4318",
        ),
        (
            "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
            "x-ok=1;super-secret-without-equals",
        ),
    ]);
    let bad_header_cfg = RunnerConfig::from_env(&bad_header_env)?;
    assert!(bad_header_cfg.otlp_telemetry_enabled());
    assert_eq!(bad_header_cfg.warnings.len(), 1);
    assert!(
        !bad_header_cfg.warnings[0].contains("super-secret-without-equals"),
        "warning must never leak secret header values: {}",
        bad_header_cfg.warnings[0]
    );

    // 4. DISABLE_TELEMETRY=true disables OTLP + warns on OPENTELEMETRY_PROMETHEUS_PORT.
    let disabled_env = EnvSource::from_pairs([
        ("DISABLE_TELEMETRY", "true"),
        ("OPENTELEMETRY_PROMETHEUS_PORT", "9464"),
    ]);
    let disabled_cfg = RunnerConfig::from_env(&disabled_env)?;
    assert!(!disabled_cfg.otlp_telemetry_enabled());
    assert_eq!(disabled_cfg.prometheus_port, None);
    assert!(disabled_cfg
        .warnings
        .iter()
        .any(|w| w == NOT_SERVED_WITH_TELEMETRY_OFF));
    Ok(())
}

/// The Runner names a setting that nothing in OneUptime reads any more as it starts, with why, as
/// the server and the probe do (#19586): it has no profiler, so the switch for one does nothing,
/// with an exporter configured or without. At the value every release shipped, it says nothing.
#[test]
fn runner_names_a_switch_for_profiles_that_is_on() -> TestResult {
    let exporter = [
        (
            "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
            "https://oneuptime.example.com/otlp",
        ),
        (
            "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
            "x-oneuptime-token=abc",
        ),
    ];
    let warnings_with = |switch: &str, exporter: &[(&str, &str)]| {
        let settings = exporter
            .iter()
            .copied()
            .chain([("ENABLE_PROFILING", switch)]);
        RunnerConfig::from_env(&EnvSource::from_pairs(settings)).map(|cfg| cfg.warnings)
    };
    for exporter in [&exporter[..], &[]] {
        assert_eq!(
            warnings_with("true", exporter)?,
            ["ENABLE_PROFILING is set, and OneUptime does not read it: OneUptime's services have no profiler, so there is nothing to turn on. Remove it from config.env, or from the Helm chart's values and extraEnv."]
        );
        assert!(warnings_with("false", exporter)?.is_empty());
        assert!(warnings_with("", exporter)?.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn runner_exports_traces_metrics_logs_and_serves_prometheus_port() -> TestResult {
    #[derive(Clone, Default)]
    struct OtlpSignalsCapture {
        metrics: Arc<Mutex<Vec<(String, Value)>>>,
        traces: Arc<Mutex<Vec<(String, Value)>>>,
        logs: Arc<Mutex<Vec<(String, Value)>>>,
    }

    let cap = OtlpSignalsCapture::default();
    let otlp_app = Router::new()
        .route(
            "/v1/metrics",
            post(
                |State(c): State<OtlpSignalsCapture>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let tok = headers
                        .get("x-oneuptime-token")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    c.metrics.lock().push((tok, body));
                    StatusCode::OK
                },
            ),
        )
        .route(
            "/v1/traces",
            post(
                |State(c): State<OtlpSignalsCapture>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let tok = headers
                        .get("x-oneuptime-token")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    c.traces.lock().push((tok, body));
                    StatusCode::OK
                },
            ),
        )
        .route(
            "/v1/logs",
            post(
                |State(c): State<OtlpSignalsCapture>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let tok = headers
                        .get("x-oneuptime-token")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    c.logs.lock().push((tok, body));
                    StatusCode::OK
                },
            ),
        )
        .with_state(cap.clone());
    let otlp_listener = TcpListener::bind("127.0.0.1:0").await?;
    let otlp_url = format!("http://{}", otlp_listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(otlp_listener, otlp_app).await;
    });

    // Mock OneUptime ingest server serving two Bash jobs. It stops the second before it runs.
    let job_handed = Arc::new(AtomicUsize::new(0));
    let stopped = Uuid::new_v4();
    let ou_app = Router::new().fallback({
        let job_handed = Arc::clone(&job_handed);
        move |req: AxumRequest| {
            let job_handed = Arc::clone(&job_handed);
            async move {
                let path = req.uri().path().to_string();
                if path == "/runner-ingest/heartbeat" {
                    return (
                        StatusCode::OK,
                        Json(json!({
                            "capabilities": {
                                "canRunRunbooks": true,
                                "canRunCodeFixTasks": false,
                                "canRunAiCommands": false
                            }
                        })),
                    );
                }
                if path == format!("/runner-ingest/job/{stopped}/heartbeat") {
                    let reason = "postgres://ops:hunter2@db.example.com is closed";
                    return (
                        StatusCode::OK,
                        Json(json!({ "stop": true, "reason": reason })),
                    );
                }
                let handed = match path.as_str() {
                    "/runner-ingest/claim-next-job" => job_handed.fetch_add(1, Ordering::SeqCst),
                    _ => usize::MAX,
                };
                if handed < 2 {
                    let job_id = if handed == 0 { Uuid::new_v4() } else { stopped };
                    return (
                        StatusCode::OK,
                        Json(json!({
                            "job": {
                                "jobId": job_id,
                                "stepId": "otlp-all-signals",
                                "stepType": "Bash",
                                "script": "echo all-signals-ok",
                                "timeoutInMs": 15_000
                            }
                        })),
                    );
                }
                (
                    StatusCode::OK,
                    Json(json!({ "status": "ok", "accepted": true, "job": null })),
                )
            }
        }
    });
    let ou_listener = TcpListener::bind("127.0.0.1:0").await?;
    let ou_url = format!("http://{}", ou_listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(ou_listener, ou_app).await;
    });

    let prom_port = free_port()?;
    let temp = TempDir::new()?;
    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", ou_url);
    env.set("ONEUPTIME_RUNNER_ID", Uuid::new_v4().to_string());
    env.set("ONEUPTIME_RUNNER_KEY", "otlp-all-signals-key");
    env.set("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", otlp_url.clone());
    env.set(
        "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
        "x-oneuptime-token=tok-semicolon==;x-extra=ok",
    );
    env.set("OPENTELEMETRY_PROMETHEUS_PORT", prom_port.to_string());
    env.set("OTEL_EXPORTER_PROMETHEUS_HOST", "127.0.0.1");
    env.set("PORT", free_port()?.to_string());
    env.set("TMPDIR", temp.path().display().to_string());

    let cfg = RunnerConfig::from_env(&env)?;
    let runtime = RunnerRuntime::from_config(cfg)?;
    let (stop_tx, stop_rx) = watch::channel(false);
    let handle = tokio::spawn(runtime.run_until(stop_rx));

    // Wait for both jobs' trace & log export AND verify Prometheus scrape endpoint answers.
    let said_of_the_stopped = |signal: &Mutex<Vec<(String, Value)>>| {
        let bodies = signal.lock();
        let mut texts = bodies.iter().map(|(_, body)| body.to_string());
        texts.find(|text| text.contains("db.example.com is closed"))
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while (said_of_the_stopped(&cap.traces).is_none() || said_of_the_stopped(&cap.logs).is_none())
        && Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    for signal in [&cap.traces, &cap.logs] {
        let said = said_of_the_stopped(signal).ok_or("nothing said of the stopped job")?;
        assert!(!said.contains("hunter2"), "{said}");
    }

    let prom_body = reqwest::Client::new()
        .get(format!("http://127.0.0.1:{prom_port}/metrics"))
        .send()
        .await?
        .text()
        .await?;
    assert!(
        prom_body.contains("oneuptime_runner_jobs_completed_total"),
        "expected Prometheus metrics on OPENTELEMETRY_PROMETHEUS_PORT: {prom_body}"
    );
    for metric in process::ALL {
        let name = metric.name.replace('.', "_");
        assert!(
            prom_body.contains(&format!("\n{name}")),
            "{name}: {prom_body}"
        );
    }

    // Shutdown triggers final OTLP metrics flush!
    let _ = stop_tx.send(true);
    tokio::time::timeout(Duration::from_secs(10), handle).await???;

    assert!(
        !cap.traces.lock().is_empty(),
        "expected OTLP /v1/traces span"
    );
    assert!(!cap.logs.lock().is_empty(), "expected OTLP /v1/logs record");
    assert!(
        !cap.metrics.lock().is_empty(),
        "expected OTLP /v1/metrics flush on shutdown"
    );
    assert_eq!(cap.traces.lock()[0].0, "tok-semicolon==");
    assert_eq!(cap.logs.lock()[0].0, "tok-semicolon==");
    assert_eq!(cap.metrics.lock()[0].0, "tok-semicolon==");
    let sent = cap
        .metrics
        .lock()
        .last()
        .map(|(_, body)| body.to_string())
        .unwrap_or_default();
    for metric in process::ALL {
        let name = format!("\"{}\"", metric.name);
        assert!(sent.contains(&name), "{name}: {sent}");
    }

    // Verify OPENTELEMETRY_TRACES_SAMPLE_RATIO=0 suppresses trace export while logs still send.
    let mut zero_sample_env = EnvSource::new();
    zero_sample_env.set("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", otlp_url);
    zero_sample_env.set("OPENTELEMETRY_EXPORTER_OTLP_HEADERS", "none");
    zero_sample_env.set("OPENTELEMETRY_TRACES_SAMPLE_RATIO", "0");
    let zero_cfg = RunnerConfig::from_env(&zero_sample_env)?;
    let (roots, _) = zero_cfg.trust_roots();
    let exporter =
        RunnerOtlpExporter::from_config(&zero_cfg, &roots).ok_or("expected headerless exporter")?;
    let before_traces = cap.traces.lock().len();
    let before_logs = cap.logs.lock().len();
    exporter
        .export_job_span(
            "runbook",
            "Bash",
            "unsampled-id",
            "success",
            None,
            Utc::now(),
            Utc::now(),
        )
        .await?;
    exporter
        .export_log_event(9, "INFO", "sampled-log-ok", &[])
        .await?;
    assert_eq!(
        cap.traces.lock().len(),
        before_traces,
        "ratio 0 must suppress spans"
    );
    assert_eq!(
        cap.logs.lock().len(),
        before_logs + 1,
        "ratio 0 must still export logs"
    );
    Ok(())
}

#[tokio::test]
async fn pg_runbook_execution_clips_overlong_failure_reason() -> TestResult {
    let Some((_db, pool)) = try_fresh_pg().await? else {
        return Ok(());
    };
    let project_id = seed_pg_project(&pool).await?;
    let store = PgRunbookStore::new(pool.clone());
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let runbook_id = Uuid::new_v4();
    let rb = Runbook {
        id: runbook_id,
        project_id,
        name: "Overlong Failure Reason Test".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![serde_json::from_value(json!({
            "id": "s1",
            "type": "Manual",
            "title": "Wait",
            "order": 1,
            "config": { "instructions": "Check" }
        }))?],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    };
    store.upsert_runbook(&rb).await?;
    engine.upsert_runbook(rb);
    let mut exec = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id,
                project_id,
                trigger_type: RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            Utc::now(),
        )
        .await?;

    // 1. upsert_execution_if_active clips >500-char failureReason to varchar(500).
    let long_a = "a".repeat(700);
    exec.status_message = Some(long_a);
    assert!(store.upsert_execution_if_active(&exec).await?);
    let stored_a: Option<String> =
        sqlx::query_scalar(r#"SELECT "failureReason" FROM "RunbookExecution" WHERE "_id" = $1"#)
            .bind(exec.id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored_a.as_deref().map(|s| s.chars().count()), Some(500));

    // 2. save_execution also clips >500-char failureReason when transitioning to Failed.
    let long_b = "b".repeat(700);
    exec.status = RunbookExecutionStatus::Failed;
    exec.status_message = Some(long_b);
    assert!(store.save_execution(&exec, None).await?.is_some());
    let (status, stored_b): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "status", "failureReason" FROM "RunbookExecution" WHERE "_id" = $1"#,
    )
    .bind(exec.id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "Failed");
    assert_eq!(stored_b.as_deref(), Some("b".repeat(500).as_str()));
    Ok(())
}
