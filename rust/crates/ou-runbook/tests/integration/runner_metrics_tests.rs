//! The Runner's HTTP port, against Node's `packages/Runner/API/Metrics.ts`:
//! the queue size KEDA scales the code-fix lane by; and against Node's
//! `StatusAPI` and `Utils/RunnerReadiness.ts`: the probes the Helm chart and
//! the Compose healthcheck ask.

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use http_body_util::BodyExt as _;
use ou_config::EnvSource;
use ou_runbook::{
    build_metrics_router, poll_code_fix_work_once, run_claimed_job_lifecycle, ClaimedRunnerJob,
    CodeFixBackendClient, RunbookStepType, RunnerCapabilitySet, RunnerConfig, RunnerHeartbeatReply,
    RunnerIngestClient, RunnerJobOrigin, RunnerMetricsState, RunnerOtlpExporter, RunnerStanding,
    RunnerStepExecutor,
};
use ou_runtime::app_metrics::automation::{
    RUNNER_JOB_ACTIVE, RUNNER_JOB_COUNT, RUNNER_JOB_DURATION,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

type Answers = Arc<(Vec<(StatusCode, Value)>, Mutex<usize>)>;

/// A OneUptime stand-in whose pending-task count answers are `answers` in
/// turn, the last one repeating; it counts the times it is asked.
async fn oneuptime(
    answers: Vec<(StatusCode, Value)>,
) -> Result<(String, Answers), Box<dyn std::error::Error>> {
    let state: Answers = Arc::new((answers, Mutex::new(0)));
    let app = Router::new()
        .route(
            "/api/ai-agent-task/get-pending-task-count",
            post(|State(state): State<Answers>| async move {
                let mut asked = state.1.lock();
                let answer = state.0.get(*asked).or(state.0.last()).cloned();
                *asked += 1;
                let (status, body) = answer.unwrap_or((StatusCode::OK, json!({})));
                (status, Json(body))
            }),
        )
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((format!("http://{address}"), state))
}

async fn get(
    router: &Router,
    path: &str,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let response = router
        .clone()
        .oneshot(Request::get(path).body(Body::empty())?)
        .await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    Ok((status, String::from_utf8(body.to_vec())?))
}

async fn queue_size(router: &Router) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (status, body) = get(router, "/metrics/queue-size").await?;
    Ok((status, serde_json::from_str(&body)?))
}

const TAKES_CODE_FIXES: RunnerCapabilitySet = RunnerCapabilitySet {
    can_run_runbooks: true,
    can_run_code_fix_tasks: true,
    can_run_ai_commands: false,
};

#[tokio::test]
async fn a_queue_size_oneuptime_does_not_give_is_an_error_and_nothing_is_kept() -> TestResult {
    let (base, asked) = oneuptime(vec![
        (StatusCode::SERVICE_UNAVAILABLE, json!({"error": "down"})),
        (StatusCode::SERVICE_UNAVAILABLE, json!({"error": "down"})),
        (StatusCode::OK, json!({"count": 7})),
    ])
    .await?;
    let state = Arc::new(RunnerMetricsState::new(
        TAKES_CODE_FIXES,
        Some(CodeFixBackendClient::new(&base, "agent", "key")?),
    ));
    let router = build_metrics_router(state.clone());

    // Node hands the failure to Express (`next(err)`): an error, not 0.
    let (status, body) = queue_size(&router).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|error| error.contains("503")),
        "{body}"
    );
    // The Prometheus page leaves the count out instead of reporting 0.
    let (status, page) = get(&router, "/metrics").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("oneuptime_runner_active_jobs 0"), "{page}");
    assert!(
        !page.contains("oneuptime_runner_code_fix_queue_size"),
        "{page}"
    );

    // Nothing was kept: the next request asks again, and that count is
    // kept for 10 seconds.
    assert_eq!(
        queue_size(&router).await?,
        (StatusCode::OK, json!({"queueSize": 7}))
    );
    assert_eq!(
        queue_size(&router).await?,
        (StatusCode::OK, json!({"queueSize": 7}))
    );
    let (_, page) = get(&router, "/metrics").await?;
    assert!(
        page.contains("oneuptime_runner_code_fix_queue_size 7"),
        "{page}"
    );
    assert_eq!(*asked.1.lock(), 3);

    // A Runner that takes no code fixes answers 0 without asking, and
    // forgets the count it kept.
    *state.capabilities.write() = RunnerCapabilitySet {
        can_run_code_fix_tasks: false,
        ..TAKES_CODE_FIXES
    };
    assert_eq!(
        queue_size(&router).await?,
        (StatusCode::OK, json!({"queueSize": 0}))
    );
    *state.capabilities.write() = TAKES_CODE_FIXES;
    assert_eq!(
        queue_size(&router).await?,
        (StatusCode::OK, json!({"queueSize": 7}))
    );
    assert_eq!(*asked.1.lock(), 4);
    Ok(())
}

#[tokio::test]
async fn requests_that_arrive_together_share_one_question_to_oneuptime() -> TestResult {
    let (base, asked) = oneuptime(vec![(StatusCode::OK, json!({"count": "4"}))]).await?;
    let router = build_metrics_router(Arc::new(RunnerMetricsState::new(
        TAKES_CODE_FIXES,
        Some(CodeFixBackendClient::new(&base, "agent", "key")?),
    )));
    let (first, second, third) = tokio::join!(
        queue_size(&router),
        queue_size(&router),
        queue_size(&router)
    );
    for answer in [first?, second?, third?] {
        assert_eq!(answer, (StatusCode::OK, json!({"queueSize": 4})));
    }
    assert_eq!(*asked.1.lock(), 1);
    Ok(())
}

#[tokio::test]
async fn a_runner_with_no_code_fix_client_reports_an_empty_queue() -> TestResult {
    let router = build_metrics_router(Arc::new(RunnerMetricsState::new(TAKES_CODE_FIXES, None)));
    assert_eq!(
        queue_size(&router).await?,
        (StatusCode::OK, json!({"queueSize": 0}))
    );
    Ok(())
}

/// What Node's `RunnerReadiness.checkReady` says at each step (recorded from
/// Node's own code), and the status its `ServerException` answers with.
const NODE_NOT_REGISTERED: &str = "Runner is not registered with the OneUptime server yet.";
const NODE_THREE_FAILURES: &str = "Runner has failed 3 consecutive heartbeats (HTTP 502).";
const NODE_FOUR_FAILURES: &str = "Runner has failed 4 consecutive heartbeats (HTTP 401).";

async fn ready(router: &Router) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (status, body) = get(router, "/status/ready").await?;
    Ok((status, serde_json::from_str(&body)?))
}

#[tokio::test]
async fn the_runner_is_live_at_once_and_ready_as_nodes_runner_is() -> TestResult {
    let state = Arc::new(RunnerMetricsState::new(TAKES_CODE_FIXES, None));
    let router = build_metrics_router(state.clone());
    let ok = (StatusCode::OK, json!({"status": "ok"}));
    let not_ready = |why: &str| (StatusCode::INTERNAL_SERVER_ERROR, json!({ "message": why }));

    for path in ["/status", "/status/live", "/health"] {
        let (status, body) = get(&router, path).await?;
        assert_eq!(
            (status, serde_json::from_str::<Value>(&body)?),
            ok,
            "{path}"
        );
    }
    assert_eq!(ready(&router).await?, not_ready(NODE_NOT_REGISTERED));

    // Heartbeats that fail before OneUptime answered one leave it unregistered.
    for _ in 0..3 {
        state.note_heartbeat_failed("HTTP 503");
    }
    assert_eq!(ready(&router).await?, not_ready(NODE_NOT_REGISTERED));

    state.note_heartbeat_answered();
    assert_eq!(ready(&router).await?, ok);
    state.note_heartbeat_failed("HTTP 503");
    state.note_heartbeat_failed("connect ECONNREFUSED 127.0.0.1:9");
    assert_eq!(ready(&router).await?, ok);
    state.note_heartbeat_failed("HTTP 502");
    assert_eq!(ready(&router).await?, not_ready(NODE_THREE_FAILURES));
    state.note_heartbeat_failed("HTTP 401");
    assert_eq!(ready(&router).await?, not_ready(NODE_FOUR_FAILURES));
    state.note_heartbeat_answered();
    assert_eq!(ready(&router).await?, ok);

    // Live whatever the heartbeats say.
    assert_eq!(get(&router, "/status/live").await?.0, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn runner_jobs_record_count_duration_and_active_across_prometheus_and_otlp() -> TestResult {
    // 1. Mock OneUptime ingest + code-fix server.
    let pending_calls: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let pending_for_route = pending_calls.clone();
    let mock_server = Router::new()
        .route(
            "/api/ai-agent-task/get-pending-task",
            post(move || {
                let calls = pending_for_route.clone();
                async move {
                    let mut n = calls.lock();
                    *n += 1;
                    if *n == 1 {
                        // First poll: empty queue -> must record no code_fix metrics.
                        (StatusCode::OK, Json(json!({ "task": null })))
                    } else {
                        // Second poll: unknown task type -> records error outcome cleanly.
                        (
                            StatusCode::OK,
                            Json(json!({
                                "task": {
                                    "id": Uuid::new_v4().to_string(),
                                    "projectId": Uuid::new_v4().to_string(),
                                    "taskType": "UnknownMetricsTestType"
                                }
                            })),
                        )
                    }
                }
            }),
        )
        .fallback(|| async {
            (
                StatusCode::OK,
                Json(json!({ "accepted": true, "ok": true, "status": "ok" })),
            )
        });
    let server_listener = TcpListener::bind("127.0.0.1:0").await?;
    let server_url = format!("http://{}", server_listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(server_listener, mock_server).await;
    });

    // 2. Mock OTLP metrics collector.
    let otlp_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let otlp_for_route = otlp_bodies.clone();
    let otlp_app = Router::new().route(
        "/v1/metrics",
        post(move |Json(body): Json<Value>| {
            let bodies = otlp_for_route.clone();
            async move {
                bodies.lock().push(body);
                StatusCode::OK
            }
        }),
    );
    let otlp_listener = TcpListener::bind("127.0.0.1:0").await?;
    let otlp_url = format!("http://{}", otlp_listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(otlp_listener, otlp_app).await;
    });

    let temp = TempDir::new()?;
    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", &server_url);
    env.set("ONEUPTIME_RUNNER_ID", Uuid::new_v4().to_string());
    env.set("ONEUPTIME_RUNNER_KEY", "runner-metrics-key");
    env.set("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", &otlp_url);
    env.set("OPENTELEMETRY_EXPORTER_OTLP_HEADERS", "none");
    env.set("TMPDIR", temp.path().display().to_string());
    let cfg = RunnerConfig::from_env(&env)?;
    let (roots, _) = cfg.trust_roots();
    let ingest = RunnerIngestClient::new(&server_url, Uuid::new_v4(), "runner-metrics-key")?;
    let executor = RunnerStepExecutor::new(cfg.clone(), "runner-metrics-key");

    let ok_attrs = [
        ("job.kind", "runbook"),
        ("job.subtype", "Bash"),
        ("outcome", "success"),
    ];
    let fail_attrs = [
        ("job.kind", "runbook"),
        ("job.subtype", "Kubectl"),
        ("outcome", "failed"),
    ];
    let code_fix_err_attrs = [
        ("job.kind", "code_fix"),
        ("job.subtype", "UnknownMetricsTestType"),
        ("outcome", "error"),
    ];

    let ok_before = RUNNER_JOB_COUNT.sum_of(&ok_attrs);
    let ok_dur_before = RUNNER_JOB_DURATION.count_of(&ok_attrs);
    let fail_before = RUNNER_JOB_COUNT.sum_of(&fail_attrs);
    let cf_before = RUNNER_JOB_COUNT.sum_of(&code_fix_err_attrs);

    // Run a succeeding Bash runbook job.
    let bash_job = ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "step-ok".to_string(),
        step_type: RunbookStepType::Bash,
        script: "echo runner-metric-ok".to_string(),
        timeout_in_ms: 5_000,
        payload: json!({}),
        credential: None,
        inputs: json!({}),
        trigger: None,
        lease_expires_at: None,
        secret_values: Vec::new(),
    };
    assert!(
        run_claimed_job_lifecycle(&ingest, &executor, bash_job, Duration::from_secs(10)).await?
    );

    // Run a failing Kubectl runbook job (missing required kubectl instructions).
    let kubectl_job = ClaimedRunnerJob {
        job_id: Uuid::new_v4(),
        runbook_execution_id: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "step-fail".to_string(),
        step_type: RunbookStepType::Kubectl,
        script: String::new(),
        timeout_in_ms: 5_000,
        payload: json!({}),
        credential: None,
        inputs: json!({}),
        trigger: None,
        lease_expires_at: None,
        secret_values: Vec::new(),
    };
    assert!(
        run_claimed_job_lifecycle(&ingest, &executor, kubectl_job, Duration::from_secs(10)).await?
    );

    // Empty code-fix poll records nothing; claimed unknown-type task records error outcome.
    let code_fix_client = CodeFixBackendClient::new(&server_url, "agent-1", "key-1")?;
    let standing = RunnerStanding::new(&cfg);
    standing.note_heartbeat(&RunnerHeartbeatReply {
        capabilities: Some(TAKES_CODE_FIXES),
        is_global_runner: Some(false),
        raised_log_level: None,
    });
    assert!(poll_code_fix_work_once(&code_fix_client, &cfg, &standing)
        .await?
        .is_none());
    let cf_outcome = poll_code_fix_work_once(&code_fix_client, &cfg, &standing)
        .await?
        .ok_or("expected claimed code-fix task outcome")?;
    assert_eq!(cf_outcome.reported_status, "Error");

    // Verify in-process metrics (counts, histograms, and balanced active gauges).
    assert_eq!(RUNNER_JOB_COUNT.sum_of(&ok_attrs), ok_before + 1.0);
    assert_eq!(RUNNER_JOB_DURATION.count_of(&ok_attrs), ok_dur_before + 1);
    assert_eq!(RUNNER_JOB_COUNT.sum_of(&fail_attrs), fail_before + 1.0);
    assert_eq!(
        RUNNER_JOB_COUNT.sum_of(&code_fix_err_attrs),
        cf_before + 1.0
    );
    assert_eq!(RUNNER_JOB_ACTIVE.sum_of(&[("job.kind", "runbook")]), 0.0);
    assert_eq!(RUNNER_JOB_ACTIVE.sum_of(&[("job.kind", "code_fix")]), 0.0);

    // Verify Prometheus `/metrics` exposition includes all 3 metrics.
    let metrics_state = Arc::new(RunnerMetricsState::new(TAKES_CODE_FIXES, None));
    let router = build_metrics_router(metrics_state.clone());
    let (status, prom) = get(&router, "/metrics").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        prom.contains("oneuptime_runner_job_count_total{job_kind=\"runbook\",job_subtype=\"Bash\",outcome=\"success\"}"),
        "{prom}"
    );
    assert!(
        prom.contains("oneuptime_runner_job_count_total{job_kind=\"code_fix\",job_subtype=\"UnknownMetricsTestType\",outcome=\"error\"}"),
        "{prom}"
    );
    assert!(
        prom.contains("oneuptime_runner_job_duration_count{"),
        "{prom}"
    );
    assert!(
        prom.contains("oneuptime_runner_job_active{job_kind=\"runbook\"} 0"),
        "{prom}"
    );

    // Verify OTLP `/v1/metrics` export carries all 3 metrics.
    let exporter = RunnerOtlpExporter::from_config(&cfg, &roots).ok_or("expected OTLP exporter")?;
    exporter.export_metrics_once(&metrics_state, 5.0).await?;
    let bodies = otlp_bodies.lock();
    assert_eq!(bodies.len(), 1);
    let metrics_arr = bodies[0]["resourceMetrics"][0]["scopeMetrics"][0]["metrics"]
        .as_array()
        .ok_or("missing scopeMetrics.metrics array")?;
    let names: Vec<&str> = metrics_arr
        .iter()
        .filter_map(|m| m["name"].as_str())
        .collect();
    for expected in [
        "oneuptime.runner.job.count",
        "oneuptime.runner.job.duration",
        "oneuptime.runner.job.active",
    ] {
        assert!(
            names.contains(&expected),
            "expected {expected} in OTLP export, got {names:?}"
        );
    }
    Ok(())
}
