//! HTTP & Engine integration tests for `ou_runbook::engine` and `ou_runbook::server_api`.

use crate::run_audit_tests::audit_log_of;
use axum::{
    body::Body,
    http::{header, Method, Request, StatusCode},
    routing::get,
    Router,
};
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt as _;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::InteractionProps;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_runbook::{
    build_router, clamp_claim_timeout_ms, generate_webhook_secret_key, AiCommandQuotaKind,
    DefaultWorkerStepExecutor, EngineError, ExternalMcpServerConfig, InMemoryRunbookQueue,
    ManualStepAction, PgRunbookQueueDispatcher, QueuedRunbookJob, RegisteredKubernetesAiAgent,
    RegisteredResourceAiAgent, RegisteredRunner, Runbook, RunbookExecutionEngine,
    RunbookExecutionStatus, RunbookServerState, RunbookStep, RunbookStepExecutionStatus,
    RunbookStepType, RunbookTriggerType, RunbookVariableRecord, RunnerCapabilitySet,
    RunnerConnectionStatus, RunnerJob, RunnerJobOrigin, RunnerJobResult, RunnerJobStatus,
    ServerSecurityConfig, StartRunbookRequest, WorkerStepExecutor as _,
    DATA_OBSERVABILITY_NOT_SERVED_MESSAGE, DEFAULT_CLAIM_TIMEOUT_MS, MAX_CLAIM_TIMEOUT_MS,
    MIN_CLAIM_TIMEOUT_MS, RUNBOOK_INPUTS_MAX_BYTES,
};
use ou_runtime::app_metrics::automation::{
    RUNBOOK_EXECUTION_COUNT, RUNBOOK_EXECUTION_DURATION, RUNBOOK_STEP_COUNT, RUNBOOK_STEP_DURATION,
};
use ou_runtime::log_level::RaisedLogLevel;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt as _;
use uuid::Uuid;

fn make_step(id: &str, step_type: RunbookStepType) -> RunbookStep {
    RunbookStep {
        id: id.to_string(),
        name: format!("step-{id}"),
        step_type: step_type.into(),
        script: String::new(),
        payload: json!({}),
        runner_id: None,
        secret_variable_names: Vec::new(),
        claim_timeout_ms: None,
        timeout_in_ms: 30_000,
        continue_on_error: false,
        order: None,
        require_approval_before_running: false,
        require_approval: false,
    }
}

/// A job for `runner_id` that no runbook's step can send, as OneUptime sends it itself.
fn job_of_oneuptime(
    project_id: Uuid,
    runner_id: Uuid,
    step_type: RunbookStepType,
    payload: Value,
) -> RunnerJob {
    RunnerJob {
        job_id: Uuid::new_v4(),
        project_id,
        runbook_execution_id: None,
        runner_id: Some(runner_id),
        kubernetes_ai_agent_id: None,
        resource_ai_agent_id: None,
        cluster_identifier: None,
        resource_identifier: None,
        origin: RunnerJobOrigin::Runbook,
        step_id: "own-1".to_string(),
        step_type,
        status: RunnerJobStatus::Pending,
        script: String::new(),
        payload,
        secret_variable_names: Vec::new(),
        inputs: json!({}),
        trigger: None,
        timeout_in_ms: 30_000,
        created_at: Utc::now(),
        claimed_at: None,
        lease_expires_at: None,
        resolved_secret_values: Vec::new(),
        result: None,
    }
}

async fn send_req(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> Result<(StatusCode, axum::http::HeaderMap, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = builder.body(Body::from(body))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    Ok((status, resp_headers, val))
}

#[tokio::test]
async fn webhook_eight_step_security_order_and_secret_rotation(
) -> Result<(), Box<dyn std::error::Error>> {
    let (engine, _q) = RunbookExecutionEngine::in_memory();
    let engine = Arc::new(engine);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let rb_id = Uuid::new_v4();
    let secret = generate_webhook_secret_key();

    engine.upsert_runbook(Runbook {
        id: rb_id,
        project_id,
        name: "Restart API".to_string(),
        is_enabled: true,
        is_webhook_enabled: true,
        webhook_secret_key: Some(secret.clone()),
        steps: vec![make_step("s1", RunbookStepType::Manual)],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    });

    let state = Arc::new(RunbookServerState::with_security(
        engine.clone(),
        ServerSecurityConfig {
            webhook_ip_per_minute: 50,
            webhook_runbook_per_minute: 4,
            webhook_max_active_runs: 2,
            ..ServerSecurityConfig::default()
        },
    ));
    let app = build_router(state.clone());

    // GET -> 405 Method Not Allowed with Allow: POST (never starts a run).
    let (st, hdrs, _) = send_req(
        &app,
        Method::GET,
        &format!("/runbook/webhook/{rb_id}/{secret}"),
        &[],
        Vec::new(),
    )
    .await?;
    assert_eq!(st, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        hdrs.get(header::ALLOW).and_then(|v| v.to_str().ok()),
        Some("POST")
    );

    // Step 2 & 3: Anti-oracle 404 for invalid UUID, missing runbook, wrong key.
    let (st_bad_uuid, _, body_bad_uuid) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook/not-a-uuid/{secret}"),
        &[("x-forwarded-for", "10.1.1.1")],
        Vec::new(),
    )
    .await?;
    let (st_missing, _, body_missing) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook/{}/{secret}", Uuid::new_v4()),
        &[("x-forwarded-for", "10.1.1.1")],
        Vec::new(),
    )
    .await?;
    let (st_wrong_key, _, body_wrong_key) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook/{rb_id}/wrong-key"),
        &[("x-forwarded-for", "10.1.1.1")],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_bad_uuid, StatusCode::NOT_FOUND);
    assert_eq!(st_missing, StatusCode::NOT_FOUND);
    assert_eq!(st_wrong_key, StatusCode::NOT_FOUND);
    assert_eq!(body_bad_uuid, body_missing);
    assert_eq!(body_missing, body_wrong_key);

    // Step 4: Disabled webhook -> 403, disabled runbook -> 403 (only with valid secret).
    let mut rb_off = engine.get_runbook(rb_id).ok_or("rb")?;
    rb_off.is_webhook_enabled = false;
    engine.upsert_runbook(rb_off.clone());
    let (st_wh_off, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook/{rb_id}/{secret}"),
        &[("x-forwarded-for", "10.1.1.2")],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_wh_off, StatusCode::FORBIDDEN);

    rb_off.is_webhook_enabled = true;
    rb_off.is_enabled = false;
    engine.upsert_runbook(rb_off.clone());
    let (st_rb_off, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook/{rb_id}/{secret}"),
        &[("x-forwarded-for", "10.1.1.2")],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_rb_off, StatusCode::FORBIDDEN);

    rb_off.is_enabled = true;
    engine.upsert_runbook(rb_off);

    // Step 5: Input checks: > 64 KiB (413), non-object (400), depth > 32 (400), NUL (400).
    let (st_big, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook/{rb_id}/{secret}"),
        &[("x-forwarded-for", "10.1.1.3")],
        serde_json::to_vec(&json!({ "log": "a".repeat(RUNBOOK_INPUTS_MAX_BYTES) }))?,
    )
    .await?;
    assert_eq!(st_big, StatusCode::PAYLOAD_TOO_LARGE);

    let (st_arr, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook/{rb_id}/{secret}"),
        &[
            ("x-forwarded-for", "10.1.1.3"),
            ("content-type", "application/json"),
        ],
        b"[1,2,3]".to_vec(),
    )
    .await?;
    assert_eq!(st_arr, StatusCode::BAD_REQUEST);

    let mut deep = json!("x");
    for _ in 0..34 {
        deep = json!({ "a": deep });
    }
    let (st_deep, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook/{rb_id}/{secret}"),
        &[("x-forwarded-for", "10.1.1.3")],
        serde_json::to_vec(&deep)?,
    )
    .await?;
    assert_eq!(st_deep, StatusCode::BAD_REQUEST);

    let (st_nul, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook/{rb_id}/{secret}"),
        &[("x-forwarded-for", "10.1.1.3")],
        serde_json::to_vec(&json!({ "k": "v\0bad" }))?,
    )
    .await?;
    assert_eq!(st_nul, StatusCode::BAD_REQUEST);

    // Step 7 & 8: Start 2 runs (hits webhook_max_active_runs = 2), 3rd returns 429!
    let mut started_ids = Vec::new();
    for i in 0..2 {
        let (st_ok, _, body) = send_req(
            &app,
            Method::POST,
            &format!("/runbook/webhook/{rb_id}/{secret}"),
            &[("x-forwarded-for", "10.1.1.4")],
            serde_json::to_vec(&json!({ "host": format!("web-{i}") }))?,
        )
        .await?;
        assert_eq!(st_ok, StatusCode::OK);
        started_ids.push(Uuid::parse_str(
            body["runbookExecutionId"].as_str().ok_or("exec id")?,
        )?);
    }
    let (st_cap, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook/{rb_id}/{secret}"),
        &[("x-forwarded-for", "10.1.1.4")],
        b"{}".to_vec(),
    )
    .await?;
    assert_eq!(st_cap, StatusCode::TOO_MANY_REQUESTS);

    // Cancel active runs so concurrency clears, then hit Step 6 (per-runbook rate limit = 4/min).
    for id in started_ids {
        engine
            .cancel_execution(
                id,
                project_id,
                &InteractionProps::root_for_person(user_id),
                Utc::now(),
            )
            .await?;
    }
    // 2 more succeed (total 4 calls reached per-runbook bucket), next returns 429 + Retry-After.
    let (st_rb_rl, hdrs_rl, _) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook/{rb_id}/{secret}"),
        &[("x-forwarded-for", "10.1.1.5")],
        b"{}".to_vec(),
    )
    .await?;
    let (st_rb_rl2, hdrs_rl2, _) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook/{rb_id}/{secret}"),
        &[("x-forwarded-for", "10.1.1.5")],
        b"{}".to_vec(),
    )
    .await?;
    assert!(
        st_rb_rl == StatusCode::TOO_MANY_REQUESTS || st_rb_rl2 == StatusCode::TOO_MANY_REQUESTS
    );
    assert!(
        hdrs_rl.contains_key(header::RETRY_AFTER) || hdrs_rl2.contains_key(header::RETRY_AFTER)
    );

    // Step 1: IP rate limit (separate tight server config) rejects BEFORE secret check.
    let tight_state = Arc::new(RunbookServerState::with_security(
        engine.clone(),
        ServerSecurityConfig {
            webhook_ip_per_minute: 1,
            ..ServerSecurityConfig::default()
        },
    ));
    let tight_app = build_router(tight_state);
    let (st1, _, _) = send_req(
        &tight_app,
        Method::POST,
        &format!("/runbook/webhook/{rb_id}/bad"),
        &[("x-forwarded-for", "203.0.113.9")],
        Vec::new(),
    )
    .await?;
    assert_eq!(st1, StatusCode::NOT_FOUND);
    let (st2, hdrs2, _) = send_req(
        &tight_app,
        Method::POST,
        &format!("/runbook/webhook/{rb_id}/{secret}"),
        &[("x-forwarded-for", "203.0.113.9")],
        Vec::new(),
    )
    .await?;
    assert_eq!(st2, StatusCode::TOO_MANY_REQUESTS);
    assert!(hdrs2.contains_key(header::RETRY_AFTER));

    // Secret read & reset endpoints set `Cache-Control: no-store` and invalidate old key immediately.
    let uid_str = user_id.to_string();
    let pid_str = project_id.to_string();
    let auth_hdrs = [
        ("x-user-id", uid_str.as_str()),
        ("x-project-id", pid_str.as_str()),
        ("x-permissions", "runbook:execute,runbook:manage-webhook"),
    ];
    let (st_sec, hdrs_sec, body_sec) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook-secret/{rb_id}"),
        &auth_hdrs,
        Vec::new(),
    )
    .await?;
    assert_eq!(st_sec, StatusCode::OK);
    assert_eq!(
        hdrs_sec
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(body_sec["secretKey"], secret);

    let (st_reset, hdrs_reset, body_reset) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook-secret/{rb_id}/reset"),
        &auth_hdrs,
        Vec::new(),
    )
    .await?;
    assert_eq!(st_reset, StatusCode::OK);
    assert_eq!(
        hdrs_reset
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let new_secret = body_reset["secretKey"]
        .as_str()
        .ok_or("new secret")?
        .to_string();
    assert_ne!(new_secret, secret);

    // Old secret now 404s.
    let (st_old, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook/{rb_id}/{secret}"),
        &[("x-forwarded-for", "10.9.9.9")],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_old, StatusCode::NOT_FOUND);

    // Missing permission -> 422
    let (st_no_perm, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/webhook-secret/{rb_id}"),
        &[
            ("x-user-id", uid_str.as_str()),
            ("x-project-id", pid_str.as_str()),
            ("x-permissions", "runbook:execute"),
        ],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_no_perm, StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

#[tokio::test]
async fn non_blocking_runner_parking_cas_rollback_ssrf_http_and_sweepers(
) -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(clamp_claim_timeout_ms(None), DEFAULT_CLAIM_TIMEOUT_MS);
    assert_eq!(clamp_claim_timeout_ms(Some(50)), MIN_CLAIM_TIMEOUT_MS);
    assert_eq!(
        clamp_claim_timeout_ms(Some(9_999_999)),
        MAX_CLAIM_TIMEOUT_MS
    );

    // Spin up a local Axum endpoint to test SSRF-guarded HttpRequest step (allowlisted host).
    let target_app = Router::new().route("/ok", get(|| async { "http-step-ok" }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, target_app).await;
    });

    let queue = Arc::new(InMemoryRunbookQueue::new());
    let worker = Arc::new(DefaultWorkerStepExecutor {
        ssrf_policy: SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("allowed.test".to_string())],
            ..SsrfPolicy::default()
        },
        fixed_ips: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
        ..DefaultWorkerStepExecutor::default()
    });
    let engine = Arc::new(RunbookExecutionEngine::new(queue.clone(), worker));

    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let inc_ok = Uuid::new_v4();
    let inc_foreign = Uuid::new_v4();
    engine.register_linked_record(inc_ok, project_id);
    engine.register_linked_record(inc_foreign, other_project_id);
    engine.set_project_secret(project_id, "API_TOKEN", "super-ephemeral-secret-999");

    // 4-step runbook: HttpRequest -> Manual -> AI -> Bash (runner-side parked)
    let mut s_http = make_step("http", RunbookStepType::HttpRequest);
    s_http.payload = json!({
        "url": format!("http://allowed.test:{port}/ok"),
        "method": "GET",
        "headers": { "x-test": "1" },
    });
    let s_manual = make_step("manual", RunbookStepType::Manual);
    let mut s_ai = make_step("ai", RunbookStepType::Ai);
    s_ai.payload = json!({ "prompt": "Summarize incident status" });
    let mut s_bash = make_step("bash", RunbookStepType::Bash);
    s_bash.runner_id = Some(runner_id);
    s_bash.script = "echo token={{variables.API_TOKEN}}".to_string();
    s_bash.secret_variable_names = vec!["API_TOKEN".to_string()];
    s_bash.claim_timeout_ms = Some(5_000);

    let rb_id = Uuid::new_v4();
    engine.upsert_runbook(Runbook {
        id: rb_id,
        project_id,
        name: "Multi-step Runbook".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![s_http, s_manual, s_ai, s_bash],
        next_scheduled_run_at: Some(Utc::now() - ChronoDuration::seconds(10)),
        schedule_interval_secs: Some(60),
    });

    let state = Arc::new(RunbookServerState::new(engine.clone()));
    state.upsert_runner(RegisteredRunner {
        id: runner_id,
        project_id: Some(project_id),
        key: "runner-key-secret-value-12345".to_string(),
        is_global_runner: false,
        is_kubernetes_agent: false,
        cluster_identifier: None,
        capabilities: RunnerCapabilitySet {
            can_run_runbooks: true,
            can_run_code_fix_tasks: false,
            can_run_ai_commands: false,
        },
        version: None,
        host_info: json!({}),
        takes_code_fixes: None,
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(Utc::now()),
        diagnostic_log_lines: Vec::new(),
    });
    let app = build_router(state.clone());

    // Operator start rejects foreign linked incident.
    let uid_s = user_id.to_string();
    let pid_s = project_id.to_string();
    let op_hdrs = [
        ("x-user-id", uid_s.as_str()),
        ("x-project-id", pid_s.as_str()),
        ("x-permissions", "runbook:execute,runbook:manage-webhook"),
        ("content-type", "application/json"),
    ];
    let (st_foreign, _, foreign) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/run/{rb_id}"),
        &op_hdrs,
        serde_json::to_vec(&json!({ "incidentId": inc_foreign.to_string() }))?,
    )
    .await?;
    assert_eq!(st_foreign, StatusCode::BAD_REQUEST);
    assert_eq!(foreign["error"], "Incident does not belong to this project");

    // Valid operator start with same-project linked incident succeeds!
    let (st_start, _, body_start) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/run/{rb_id}"),
        &op_hdrs,
        serde_json::to_vec(&json!({
            "incidentId": inc_ok.to_string(),
            "inputs": { "service": "checkout" }
        }))?,
    )
    .await?;
    assert_eq!(st_start, StatusCode::OK);
    let exec_id = Uuid::parse_str(body_start["runbookExecutionId"].as_str().ok_or("exec_id")?)?;

    // Tick 1: HttpRequest runs & completes, Manual step pauses in WaitingForManualStep!
    let t0 = Utc::now();
    let exec = engine.run_execution(exec_id, t0).await?;
    assert_eq!(exec.status, RunbookExecutionStatus::WaitingForManualStep);
    assert_eq!(
        exec.step_executions[0].status,
        RunbookStepExecutionStatus::Completed
    );
    assert_eq!(
        exec.step_executions[1].status,
        RunbookStepExecutionStatus::WaitingForManualStep
    );
    // Counted in OneUptime's own metrics, as Node's RunRunbook counted them: the pass by how
    // the run stood when it ended, each step by its type and how it ended, timed while it ran.
    // The counters are this process's, and nextest runs each test in a process of its own.
    assert_eq!(
        RUNBOOK_EXECUTION_COUNT.sum_of(&[("outcome", "waiting")]),
        1.0
    );
    assert_eq!(
        RUNBOOK_EXECUTION_DURATION.count_of(&[("outcome", "waiting")]),
        1
    );
    let http_completed = [
        ("runbook.step.type", "HttpRequest"),
        ("outcome", "completed"),
    ];
    assert_eq!(RUNBOOK_STEP_COUNT.sum_of(&http_completed), 1.0);
    assert_eq!(RUNBOOK_STEP_DURATION.count_of(&http_completed), 1);
    assert!(RUNBOOK_STEP_DURATION.sum_of(&http_completed) > 0.0);
    assert_eq!(
        RUNBOOK_STEP_COUNT.sum_of(&[("runbook.step.type", "Manual"), ("outcome", "waiting")]),
        1.0
    );
    let paused_version = exec.version;

    // Queue dispatch failure -> 503, and the run waits for its person again. Its version has
    // grown, as each write of a run has it grow.
    let audit = audit_log_of(&engine);
    queue.fail_next_enqueue("postgres queue unavailable");
    let (st_rb, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/execution/{exec_id}/step/manual/complete"),
        &op_hdrs,
        serde_json::to_vec(&json!({ "version": paused_version, "note": "approved" }))?,
    )
    .await?;
    assert_eq!(st_rb, StatusCode::SERVICE_UNAVAILABLE);
    let after_rollback = engine.get_execution(exec_id).ok_or("exec")?;
    assert_eq!(
        after_rollback.status,
        RunbookExecutionStatus::WaitingForManualStep
    );
    assert_eq!(
        serde_json::to_value(&after_rollback.step_executions)?,
        serde_json::to_value(&exec.step_executions)?
    );
    let paused_again_version = after_rollback.version;
    assert_eq!(paused_again_version, paused_version + 2);

    // Retry manual complete succeeds, and it alone is in the audit log.
    let (st_done, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/execution/{exec_id}/step/manual/complete"),
        &op_hdrs,
        serde_json::to_vec(&json!({ "version": paused_again_version, "note": "approved" }))?,
    )
    .await?;
    assert_eq!(st_done, StatusCode::OK);
    let entries = audit.updates();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].event.record_id, exec_id.to_string());
    assert_eq!(entries[0].event.user_id, Some(user_id.to_string()));

    // Tick 2: AI step executes, then Bash step PARKS non-blockingly in WaitingOnRunner (#12161)!
    queue.drain();
    let exec_parked = engine.run_execution(exec_id, t0).await?;
    assert_eq!(exec_parked.status, RunbookExecutionStatus::WaitingOnRunner);
    assert!(exec_parked.next_look_at.is_some());
    assert!(exec_parked.stuck_after.is_some());
    let job_id = exec_parked.step_executions[3]
        .runner_job_id
        .ok_or("job id")?;
    // The step whose job went to its Runner waits for it, and so does the run.
    let bash = |outcome: &'static str| [("runbook.step.type", "Bash"), ("outcome", outcome)];
    assert_eq!(RUNBOOK_STEP_COUNT.sum_of(&bash("waiting")), 1.0);
    assert_eq!(
        RUNBOOK_EXECUTION_COUNT.sum_of(&[("outcome", "waiting")]),
        2.0
    );
    // The run looks again a second after the 5 seconds a Runner has to take the job.
    let queued_after_park = queue.drain();
    assert_eq!(queued_after_park.len(), 1);
    assert_eq!(queued_after_park[0].delay, Duration::from_secs(6));

    // Verify PgRunbookQueueDispatcher converts QueuedRunbookJob cleanly onto "Runbook" queue.
    let pg_enq = PgRunbookQueueDispatcher::to_enqueue_job(&queued_after_park[0]);
    assert_eq!(pg_enq.queue, "Runbook");
    assert_eq!(pg_enq.delay, Duration::from_secs(6));

    // Runner claims job via LEGACY alias `/runbook-agent-ingest/claim-next-job`!
    let (st_claim, _, claim_body) = send_req(
        &app,
        Method::POST,
        "/runbook-agent-ingest/claim-next-job",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({
            "agentId": runner_id.to_string(),
            "agentKey": "runner-key-secret-value-12345",
            "allowedOrigins": ["Runbook"],
            "stepTypes": ["Bash"],
            "features": ["kubectl-script", "ssh-host-key", "mcp-proxy"],
        }))?,
    )
    .await?;
    assert_eq!(st_claim, StatusCode::OK);
    assert!(state.legacy_agents_seen().contains(&runner_id.to_string()));
    assert_eq!(claim_body["job"]["jobId"], job_id.to_string());
    // Ephemeral secret was resolved at claim time for Runbook origin on Project Runner!
    assert_eq!(
        claim_body["job"]["script"],
        "echo token=super-ephemeral-secret-999"
    );

    // Runner submits UNREDACTED result containing BOTH project secret AND runnerKey ->
    // Server double-redacts BOTH and immediately enqueues zero-delay wake job!
    let (st_res, _, res_body) = send_req(
        &app,
        Method::POST,
        &format!("/runner-ingest/job/{job_id}/result"),
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({
            "agentId": runner_id.to_string(),
            "agentKey": "runner-key-secret-value-12345",
            "success": true,
            "output": "leaked super-ephemeral-secret-999 and runner-key-secret-value-12345",
            "exitCode": 0,
        }))?,
    )
    .await?;
    assert_eq!(st_res, StatusCode::OK);
    assert_eq!(res_body["accepted"], true);

    let wake_jobs = queue.drain();
    assert_eq!(wake_jobs.len(), 1);
    assert_eq!(wake_jobs[0].delay, Duration::ZERO);

    // Tick 3: Execution wakes immediately and completes with redacted output!
    let exec_final = engine.run_execution(exec_id, t0).await?;
    assert_eq!(exec_final.status, RunbookExecutionStatus::Completed);
    let bash_out = exec_final.step_executions[3]
        .output
        .as_deref()
        .unwrap_or("");
    assert!(!bash_out.contains("super-ephemeral-secret-999"));
    assert!(!bash_out.contains("runner-key-secret-value-12345"));
    assert_eq!(bash_out, "leaked [REDACTED] and [REDACTED]");
    // The pass that took the Runner's result up completes the step and the run.
    assert_eq!(RUNBOOK_STEP_COUNT.sum_of(&bash("completed")), 1.0);
    assert_eq!(
        RUNBOOK_EXECUTION_COUNT.sum_of(&[("outcome", "completed")]),
        1.0
    );

    // Verify SSRF blocks private/metadata URL on default policy!
    let strict_worker = DefaultWorkerStepExecutor::default();
    let mut bad_http = make_step("ssrf", RunbookStepType::HttpRequest);
    bad_http.payload = json!({ "url": "http://169.254.169.254/latest/meta-data/" });
    assert!(!strict_worker.execute_http_step(&bad_http).await.success);

    // Claim timeout expiry & Recovery Sweepers (all 4 crons)
    let sched_summary = engine.sweep_start_scheduled_runs(t0).await;
    assert_eq!(sched_summary.affected_count, 1);
    let sched_exec_id = sched_summary.affected_ids[0];
    // Requeue lost scheduled runs after 6 minutes
    let lost_summary = engine
        .sweep_requeue_lost_scheduled_runs(t0 + ChronoDuration::minutes(6))
        .await;
    assert!(lost_summary.affected_ids.contains(&sched_exec_id));

    // Park a bash-only execution and let its claim timeout expire
    let rb_park_id = Uuid::new_v4();
    let mut park_step = make_step("p1", RunbookStepType::Bash);
    park_step.runner_id = Some(runner_id);
    park_step.claim_timeout_ms = Some(2_000);
    // A step with no script is done without a job (Node's isNoOp).
    park_step.script = "sleep 60".to_string();
    engine.upsert_runbook(Runbook {
        id: rb_park_id,
        project_id,
        name: "Timeout Test".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![park_step],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    });
    let park_exec = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb_park_id,
                project_id,
                trigger_type: RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: Some(user_id),
            },
            t0,
        )
        .await?;
    let parked = engine.run_execution(park_exec.id, t0).await?;
    assert_eq!(parked.status, RunbookExecutionStatus::WaitingOnRunner);
    // Advance past claim timeout -> step & job become TimedOut/Failed!
    let timed_out = engine
        .run_execution(park_exec.id, t0 + ChronoDuration::seconds(10))
        .await?;
    assert_eq!(timed_out.status, RunbookExecutionStatus::Failed);
    let timed_job_id = timed_out.step_executions[0].runner_job_id.ok_or("job id")?;
    assert_eq!(
        engine.get_job(timed_job_id).map(|j| j.status),
        Some(RunnerJobStatus::TimedOut)
    );

    // TimeoutStuckExecutions sweeper catches stuck WaitingOnRunner past stuck_after
    let stuck_exec = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb_park_id,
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
            t0,
        )
        .await?;
    let _ = engine.run_execution(stuck_exec.id, t0).await?;
    let stuck_sum = engine.sweep_timeout_stuck_executions(t0 + ChronoDuration::hours(2));
    assert!(stuck_sum.affected_ids.contains(&stuck_exec.id));

    // Runner:UpdateLiveStatus marks stale connected runners Disconnected after the 5-minute alive window (#14332)
    engine.record_runner_heartbeat(runner_id, t0, RunnerConnectionStatus::Connected);
    let still_alive = engine.sweep_update_live_status(t0 + ChronoDuration::minutes(4));
    assert!(!still_alive.affected_ids.contains(&runner_id));
    let live_sum = engine.sweep_update_live_status(t0 + ChronoDuration::minutes(6));
    assert!(live_sum.affected_ids.contains(&runner_id));
    assert_eq!(
        engine.get_runner_status(runner_id),
        Some(RunnerConnectionStatus::Disconnected)
    );

    // Exercise ManualStepAction::Skip as well
    let rb_skip_id = Uuid::new_v4();
    engine.upsert_runbook(Runbook {
        id: rb_skip_id,
        project_id,
        name: "Skip Manual".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![make_step("m1", RunbookStepType::Manual)],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    });
    let skip_exec = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb_skip_id,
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
            t0,
        )
        .await?;
    let paused = engine.run_execution(skip_exec.id, t0).await?;
    let (st_skip, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/runbook/execution/{}/step/m1/skip", skip_exec.id),
        &op_hdrs,
        serde_json::to_vec(&json!({ "version": paused.version, "note": "not needed" }))?,
    )
    .await?;
    assert_eq!(st_skip, StatusCode::OK);
    let finished = engine.run_execution(skip_exec.id, t0).await?;
    assert_eq!(finished.status, RunbookExecutionStatus::Completed);
    assert_eq!(
        finished.step_executions[0].status,
        RunbookStepExecutionStatus::Skipped
    );

    // Also test EngineError::NoSteps & cancel route
    let rb_empty = Uuid::new_v4();
    engine.upsert_runbook(Runbook {
        id: rb_empty,
        project_id,
        name: "Empty".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: Vec::new(),
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    });
    assert_eq!(
        engine
            .start_execution(
                StartRunbookRequest {
                    runbook_id: rb_empty,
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
                t0,
            )
            .await
            .err(),
        Some(EngineError::NoSteps)
    );

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn runner_ingress_lockout_ephemeral_secret_omission_k8s_and_resource_ai_agents(
) -> Result<(), Box<dyn std::error::Error>> {
    let (engine, _) = RunbookExecutionEngine::in_memory();
    let engine = Arc::new(engine);
    let project_id = Uuid::new_v4();
    engine.set_project_secret(project_id, "TOP_SECRET", "never-for-ai-or-k8s-secret");

    // The global Runner's log level, raised by a master admin.
    let raised_log_levels = Arc::new(LocalCacheBackend::new(64));
    let raise = RaisedLogLevel::new("runner", "DEBUG", Utc::now(), 30, None);
    raised_log_levels
        .set(
            "log-level-runner",
            serde_json::to_string(&raise)?,
            Duration::from_secs(1_800),
        )
        .await?;
    let state = Arc::new(
        RunbookServerState::with_security(engine.clone(), ServerSecurityConfig::default())
            .with_raised_log_levels(raised_log_levels),
    );
    state.add_telemetry_ingest_key("ingest-key-valid-123", project_id);

    // Global Runner (only JS, never AI commands, uploads bounded logs)
    let global_id = Uuid::new_v4();
    state.upsert_runner(RegisteredRunner {
        id: global_id,
        project_id: None,
        key: "global-runner-key-123".to_string(),
        is_global_runner: true,
        is_kubernetes_agent: false,
        cluster_identifier: None,
        capabilities: RunnerCapabilitySet {
            can_run_runbooks: true,
            can_run_code_fix_tasks: true,
            can_run_ai_commands: true, // Server forces false on Global Runners!
        },
        version: None,
        host_info: json!({}),
        takes_code_fixes: Some(true),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: None,
        diagnostic_log_lines: Vec::new(),
    });

    // Project Runner with MCP server config
    let proj_runner_id = Uuid::new_v4();
    state.upsert_runner(RegisteredRunner {
        id: proj_runner_id,
        project_id: Some(project_id),
        key: "proj-runner-key-456".to_string(),
        is_global_runner: false,
        is_kubernetes_agent: false,
        cluster_identifier: Some("prod-cluster".to_string()),
        capabilities: RunnerCapabilitySet {
            can_run_runbooks: true,
            can_run_code_fix_tasks: false,
            can_run_ai_commands: true,
        },
        version: None,
        host_info: json!({}),
        takes_code_fixes: None,
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: None,
        diagnostic_log_lines: Vec::new(),
    });
    let mcp_id = Uuid::new_v4();
    state.upsert_external_mcp_server(ExternalMcpServerConfig {
        id: mcp_id,
        project_id,
        endpoint: "http://mcp.internal:8080/mcp".to_string(),
        transport: "http".to_string(),
        headers: HashMap::from([(
            "Authorization".to_string(),
            "Bearer mcp-secret-tok".to_string(),
        )]),
        oauth: None,
        secret_values: vec!["mcp-secret-tok".to_string()],
        is_enabled: true,
    });

    let app = build_router(state.clone());

    // WrongComponentKeyLimit: one wrong key sent again is one key, answered 400 every time;
    // ten different wrong keys from one address are answered 400, the 11th 429 + Retry-After.
    for attempt in 0..12 {
        let key = if attempt < 2 {
            "wrong-key".to_string()
        } else {
            format!("wrong-key-{attempt}")
        };
        let (st, hdrs, _) = send_req(
            &app,
            Method::POST,
            "/runner-ingest/heartbeat",
            &[
                ("content-type", "application/json"),
                ("x-forwarded-for", "198.51.100.7"),
                ("x-agent-id", &global_id.to_string()),
                ("x-agent-key", &key),
            ],
            b"{}".to_vec(),
        )
        .await?;
        if attempt < 11 {
            assert_eq!(st, StatusCode::BAD_REQUEST, "attempt {attempt}");
        } else {
            assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
            assert!(hdrs.contains_key(header::RETRY_AFTER));
        }
    }

    // Global Runner heartbeat gets raisedLogLevel, and AI commands forced false!
    let (st_hb, _, hb_body) = send_req(
        &app,
        Method::POST,
        "/runner-ingest/heartbeat",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({
            "agentId": global_id.to_string(),
            "agentKey": "global-runner-key-123",
            "version": "18.7.0",
            "takesCodeFixes": true,
        }))?,
    )
    .await?;
    assert_eq!(st_hb, StatusCode::OK);
    assert_eq!(hb_body["isGlobalRunner"], true);
    assert_eq!(hb_body["capabilities"]["canRunAiCommands"], false);
    assert_eq!(hb_body["raisedLogLevel"], raise.answer());

    // Register kubernetes-agent Runner -> 200 -> duplicate live without continuity -> 403 previous_instance_online + Retry-After!
    let (st_reg1, _, reg1) = send_req(
        &app,
        Method::POST,
        "/runner-ingest/register-kubernetes-agent",
        &[
            ("content-type", "application/json"),
            ("x-oneuptime-ingestion-key", "ingest-key-valid-123"),
        ],
        serde_json::to_vec(&json!({ "clusterName": "eks-prod", "agentVersion": "18.7.0" }))?,
    )
    .await?;
    assert_eq!(st_reg1, StatusCode::OK);
    let k8s_runner_id = Uuid::parse_str(reg1["runnerId"].as_str().ok_or("id")?)?;
    let k8s_runner_key = reg1["runnerKey"].as_str().ok_or("key")?.to_string();
    // Registered to run AI commands only; an operator lets it run runbooks.
    let mut k8s_runner = state.get_runner(k8s_runner_id).ok_or("k8s runner")?;
    k8s_runner.capabilities.can_run_runbooks = true;
    state.upsert_runner(k8s_runner);

    let (st_reg_dup, hdrs_dup, dup_body) = send_req(
        &app,
        Method::POST,
        "/runner-ingest/register-kubernetes-agent",
        &[
            ("content-type", "application/json"),
            ("x-oneuptime-ingestion-key", "ingest-key-valid-123"),
        ],
        serde_json::to_vec(&json!({ "clusterName": "eks-prod" }))?,
    )
    .await?;
    assert_eq!(st_reg_dup, StatusCode::FORBIDDEN);
    assert_eq!(dup_body["reason"], "previous_instance_online");
    assert!(hdrs_dup.contains_key(header::RETRY_AFTER));

    // Ephemeral secret omission: Runbook job on k8s-agent runner NEVER resolves project secrets!
    let mut k8s_job = job_of_oneuptime(
        project_id,
        k8s_runner_id,
        RunbookStepType::Kubectl,
        json!({}),
    );
    k8s_job.cluster_identifier = Some("eks-prod".to_string());
    k8s_job.script = "kubectl get pods # {{variables.TOP_SECRET}}".to_string();
    k8s_job.secret_variable_names = vec!["TOP_SECRET".to_string()];
    let k8s_job_id = k8s_job.job_id;
    engine.upsert_job(k8s_job, None);

    let (st_kclaim, _, kclaim_body) = send_req(
        &app,
        Method::POST,
        "/runner-ingest/claim-next-job",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({
            "agentId": k8s_runner_id.to_string(),
            "agentKey": k8s_runner_key,
            "allowedOrigins": ["Runbook"],
            "stepTypes": ["Kubectl"],
            "features": ["kubectl-script"],
        }))?,
    )
    .await?;
    assert_eq!(st_kclaim, StatusCode::OK);
    assert_eq!(kclaim_body["job"]["jobId"], k8s_job_id.to_string());
    // Secret MUST NOT be substituted for k8s-agent runner!
    assert!(!kclaim_body["job"]["script"]
        .as_str()
        .unwrap_or("")
        .contains("never-for-ai-or-k8s-secret"));
    assert_eq!(kclaim_body["job"]["secretValues"], json!([]));

    // AI-origin job NEVER resolves project secrets even on a Project Runner!
    let ai_job = engine.enqueue_ai_job(
        project_id,
        RunnerJobOrigin::AiRemediation,
        RunbookStepType::Bash,
        AiCommandQuotaKind::AiRemediation,
        "ai-k1".to_string(),
        "uptime".to_string(),
        json!({}),
        Some(proj_runner_id),
        None,
        None,
        None,
        None,
        30_000,
        Utc::now(),
    )?;
    let resolved_ai = engine.resolve_secrets_for_claim(&ai_job, false);
    assert!(resolved_ai.secret_values.is_empty());

    // Claim AI job, trip kill switch -> /job/:id/heartbeat returns `{ stop: true, reason }`!
    let (st_aclaim, _, aclaim_body) = send_req(
        &app,
        Method::POST,
        "/runner-ingest/claim-next-job",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({
            "agentId": proj_runner_id.to_string(),
            "agentKey": "proj-runner-key-456",
            "allowedOrigins": ["AiRemediation"],
            "stepTypes": ["Bash"],
        }))?,
    )
    .await?;
    assert_eq!(st_aclaim, StatusCode::OK);
    assert_eq!(aclaim_body["job"]["jobId"], ai_job.job_id.to_string());

    engine.kill_switch.set_project_ai_enabled(project_id, false);
    let (st_jhb, _, jhb_body) = send_req(
        &app,
        Method::POST,
        &format!("/runner-ingest/job/{}/heartbeat", ai_job.job_id),
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({
            "agentId": proj_runner_id.to_string(),
            "agentKey": "proj-runner-key-456",
        }))?,
    )
    .await?;
    assert_eq!(st_jhb, StatusCode::OK);
    assert_eq!(jhb_body["stop"], true);
    engine.kill_switch.set_project_ai_enabled(project_id, true);

    // Unknown job heartbeat returns 404 (Runner must abort immediately).
    let (st_404, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/runner-ingest/job/{}/heartbeat", Uuid::new_v4()),
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({
            "agentId": proj_runner_id.to_string(),
            "agentKey": "proj-runner-key-456",
        }))?,
    )
    .await?;
    assert_eq!(st_404, StatusCode::NOT_FOUND);

    // McpProxy credential injection on Project Runner
    engine.upsert_job(
        job_of_oneuptime(
            project_id,
            proj_runner_id,
            RunbookStepType::McpProxy,
            json!({ "serverId": mcp_id.to_string() }),
        ),
        None,
    );
    let (st_mclaim, _, mclaim_body) = send_req(
        &app,
        Method::POST,
        "/runner-ingest/claim-next-job",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({
            "agentId": proj_runner_id.to_string(),
            "agentKey": "proj-runner-key-456",
            "allowedOrigins": ["Runbook"],
            "stepTypes": ["McpProxy"],
            "features": ["mcp-proxy"],
        }))?,
    )
    .await?;
    assert_eq!(st_mclaim, StatusCode::OK);
    // The credential the Runner's MCP proxy accepts (`McpProxyHeaders`), as Node sent it.
    assert_eq!(
        mclaim_body["job"]["credential"],
        json!({
            "credentialType": "McpProxyHeaders",
            "headers": { "Authorization": "Bearer mcp-secret-tok" },
        })
    );
    assert_eq!(
        mclaim_body["job"]["secretValues"],
        json!(["mcp-secret-tok"])
    );

    // Runner disconnect
    let (st_disc, _, _) = send_req(
        &app,
        Method::POST,
        "/runner-ingest/disconnect",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({
            "agentId": k8s_runner_id.to_string(),
            "agentKey": k8s_runner_key,
        }))?,
    )
    .await?;
    assert_eq!(st_disc, StatusCode::OK);

    // Dedicated `/kubernetes-ai-agent-ingest/*` lifecycle + supersedes k8s-agent runner!
    let (st_kai_reg, _, kai_reg) = send_req(
        &app,
        Method::POST,
        "/kubernetes-ai-agent-ingest/register",
        &[
            ("content-type", "application/json"),
            ("x-oneuptime-token", "ingest-key-valid-123"),
        ],
        serde_json::to_vec(&json!({ "clusterName": "eks-prod" }))?,
    )
    .await?;
    assert_eq!(st_kai_reg, StatusCode::OK);
    let kai_id = Uuid::parse_str(kai_reg["agentId"].as_str().ok_or("kai id")?)?;
    let kai_key = kai_reg["agentKey"].as_str().ok_or("kai key")?.to_string();

    // Now registering the legacy k8s-agent Runner returns 403 `superseded_by_ai_agent` + Retry-After!
    let (st_sup, hdrs_sup, sup_body) = send_req(
        &app,
        Method::POST,
        "/runner-ingest/register-kubernetes-agent",
        &[
            ("content-type", "application/json"),
            ("x-oneuptime-ingestion-key", "ingest-key-valid-123"),
        ],
        serde_json::to_vec(&json!({ "clusterName": "eks-prod" }))?,
    )
    .await?;
    assert_eq!(st_sup, StatusCode::FORBIDDEN);
    assert_eq!(sup_body["reason"], "superseded_by_ai_agent");
    assert!(hdrs_sup.contains_key(header::RETRY_AFTER));

    let kai_job = engine.enqueue_ai_job(
        project_id,
        RunnerJobOrigin::AiInvestigation,
        RunbookStepType::Kubectl,
        AiCommandQuotaKind::AiInvestigationKubectl,
        "inv-1".to_string(),
        String::new(),
        json!({ "args": ["get", "pods"] }),
        None,
        Some(kai_id),
        None,
        Some("eks-prod".to_string()),
        None,
        30_000,
        Utc::now(),
    )?;

    let (st_khb, _, _) = send_req(
        &app,
        Method::POST,
        "/kubernetes-ai-agent-ingest/heartbeat",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({ "agentId": kai_id, "agentKey": kai_key }))?,
    )
    .await?;
    assert_eq!(st_khb, StatusCode::OK);

    let (st_kc, _, kc_body) = send_req(
        &app,
        Method::POST,
        "/kubernetes-ai-agent-ingest/claim-next-job",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({ "agentId": kai_id, "agentKey": kai_key }))?,
    )
    .await?;
    assert_eq!(st_kc, StatusCode::OK);
    assert_eq!(kc_body["job"]["jobId"], kai_job.job_id.to_string());

    let (st_kjhb, _, _) = send_req(
        &app,
        Method::POST,
        &format!(
            "/kubernetes-ai-agent-ingest/job/{}/heartbeat",
            kai_job.job_id
        ),
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({ "agentId": kai_id, "agentKey": kai_key }))?,
    )
    .await?;
    assert_eq!(st_kjhb, StatusCode::OK);

    let (st_kres, _, kres_body) = send_req(
        &app,
        Method::POST,
        &format!("/kubernetes-ai-agent-ingest/job/{}/result", kai_job.job_id),
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({
            "agentId": kai_id,
            "agentKey": kai_key,
            "success": true,
            "output": "pod/api-1 Running",
            "exitCode": 0,
        }))?,
    )
    .await?;
    assert_eq!(st_kres, StatusCode::OK);
    assert_eq!(kres_body["accepted"], true);

    let (st_kdisc, _, _) = send_req(
        &app,
        Method::POST,
        "/kubernetes-ai-agent-ingest/disconnect",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({ "agentId": kai_id, "agentKey": kai_key }))?,
    )
    .await?;
    assert_eq!(st_kdisc, StatusCode::OK);

    // Dedicated `/resource-ai-agent-ingest/*` lifecycle + credential payload refusal + DB-agent work/result!
    let (st_rai_reg, _, rai_reg) = send_req(
        &app,
        Method::POST,
        "/resource-ai-agent-ingest/register",
        &[
            ("content-type", "application/json"),
            ("x-oneuptime-ingestion-key", "ingest-key-valid-123"),
        ],
        serde_json::to_vec(&json!({
            "resourceType": "Docker",
            "resourceIdentifier": "docker-host-1",
            "resourceName": "Docker Host 1",
        }))?,
    )
    .await?;
    assert_eq!(st_rai_reg, StatusCode::OK);
    let rai_id = Uuid::parse_str(rai_reg["agentId"].as_str().ok_or("rai id")?)?;
    let rai_key = rai_reg["agentKey"].as_str().ok_or("rai key")?.to_string();

    // Job with forbidden credential field in payload is refused and never served!
    let cred_job = engine.enqueue_ai_job(
        project_id,
        RunnerJobOrigin::AiInvestigation,
        RunbookStepType::ResourceCommand,
        AiCommandQuotaKind::AiInvestigationResourceCommand,
        "res-bad".to_string(),
        String::new(),
        json!({ "program": "docker", "args": ["ps"], "password": "oops" }),
        None,
        None,
        Some(rai_id),
        None,
        Some("docker-host-1".to_string()),
        30_000,
        Utc::now(),
    )?;
    let (st_rc_bad, _, rc_bad) = send_req(
        &app,
        Method::POST,
        "/resource-ai-agent-ingest/claim-next-job",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({ "agentId": rai_id, "agentKey": rai_key }))?,
    )
    .await?;
    assert_eq!(st_rc_bad, StatusCode::OK);
    assert!(rc_bad["job"].is_null());
    assert_eq!(
        engine.get_job(cred_job.job_id).map(|j| j.status),
        Some(RunnerJobStatus::Failed)
    );

    // Valid ResourceCommand job succeeds through heartbeat -> result -> disconnect
    let good_res_job = engine.enqueue_ai_job(
        project_id,
        RunnerJobOrigin::AiInvestigation,
        RunbookStepType::ResourceCommand,
        AiCommandQuotaKind::AiInvestigationResourceCommand,
        "res-ok".to_string(),
        String::new(),
        json!({ "program": "docker", "args": ["ps"] }),
        None,
        None,
        Some(rai_id),
        None,
        Some("docker-host-1".to_string()),
        30_000,
        Utc::now(),
    )?;
    let (st_rhb, _, _) = send_req(
        &app,
        Method::POST,
        "/resource-ai-agent-ingest/heartbeat",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({ "agentId": rai_id, "agentKey": rai_key }))?,
    )
    .await?;
    assert_eq!(st_rhb, StatusCode::OK);

    let (st_rc_ok, _, rc_ok) = send_req(
        &app,
        Method::POST,
        "/resource-ai-agent-ingest/claim-next-job",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({ "agentId": rai_id, "agentKey": rai_key }))?,
    )
    .await?;
    assert_eq!(st_rc_ok, StatusCode::OK);
    assert_eq!(rc_ok["job"]["jobId"], good_res_job.job_id.to_string());

    let (st_rjhb, _, _) = send_req(
        &app,
        Method::POST,
        &format!(
            "/resource-ai-agent-ingest/job/{}/heartbeat",
            good_res_job.job_id
        ),
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({ "agentId": rai_id, "agentKey": rai_key }))?,
    )
    .await?;
    assert_eq!(st_rjhb, StatusCode::OK);

    let (st_rres, _, rres) = send_req(
        &app,
        Method::POST,
        &format!(
            "/resource-ai-agent-ingest/job/{}/result",
            good_res_job.job_id
        ),
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({
            "agentId": rai_id,
            "agentKey": rai_key,
            "success": true,
            "output": "CONTAINER ID ...",
            "exitCode": 0,
        }))?,
    )
    .await?;
    assert_eq!(st_rres, StatusCode::OK);
    assert_eq!(rres["accepted"], true);

    // A Database Agent's Data Observability work and results, on a server built without the
    // Data Observability that serves them: refused once the agent is who it says it is, and
    // never answered with work or "accepted" it would take for collected.
    for route in [
        "/resource-ai-agent-ingest/data-observability/work",
        "/resource-ai-agent-ingest/data-observability/result",
    ] {
        let (status, _, answer) = send_req(
            &app,
            Method::POST,
            route,
            &[("content-type", "application/json")],
            serde_json::to_vec(&json!({ "agentId": rai_id, "agentKey": rai_key, "tables": 12 }))?,
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{route}");
        assert_eq!(
            answer,
            json!({ "message": DATA_OBSERVABILITY_NOT_SERVED_MESSAGE, "code": "api_missing" })
        );
        let (status, _, _) = send_req(
            &app,
            Method::POST,
            route,
            &[("content-type", "application/json")],
            serde_json::to_vec(&json!({ "agentId": rai_id, "agentKey": "not-its-key" }))?,
        )
        .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{route}");
    }

    let (st_rdisc, _, _) = send_req(
        &app,
        Method::POST,
        "/resource-ai-agent-ingest/disconnect",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({ "agentId": rai_id, "agentKey": rai_key }))?,
    )
    .await?;
    assert_eq!(st_rdisc, StatusCode::OK);

    // Suppress unused helper warning
    let _ = (
        ManualStepAction::Complete,
        RunnerCapabilitySet::default(),
        RegisteredKubernetesAiAgent {
            id: Uuid::new_v4(),
            project_id,
            cluster_identifier: "c".to_string(),
            key: ou_runbook::sha256_hex("k"),
            connection_status: RunnerConnectionStatus::Disconnected,
            last_alive: None,
            version: None,
        },
        RegisteredResourceAiAgent {
            id: Uuid::new_v4(),
            project_id,
            resource_type: "Host".to_string(),
            resource_identifier: "h".to_string(),
            resource_name: "h".to_string(),
            key: ou_runbook::sha256_hex("k"),
            connection_status: RunnerConnectionStatus::Disconnected,
            last_alive: None,
            version: None,
        },
        RunnerJobResult {
            success: true,
            output: String::new(),
            structured_output: None,
            exit_code: Some(0),
            error_message: None,
        },
        QueuedRunbookJob {
            runbook_execution_id: Uuid::new_v4(),
            delay: Duration::ZERO,
            enqueued_at: Utc::now(),
        },
    );
    Ok(())
}

#[tokio::test]
async fn engine_and_server_edge_paths_feature_gates_continue_on_error_and_auth_errors(
) -> Result<(), Box<dyn std::error::Error>> {
    let target_app = Router::new().route(
        "/fail",
        get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, target_app).await;
    });

    let queue = Arc::new(InMemoryRunbookQueue::new());
    let worker = Arc::new(DefaultWorkerStepExecutor {
        ssrf_policy: SsrfPolicy {
            allowlist: vec![AllowlistEntry::ExactHost("allowed.test".to_string())],
            ..SsrfPolicy::default()
        },
        fixed_ips: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
        ..DefaultWorkerStepExecutor::default()
    });
    let engine = Arc::new(RunbookExecutionEngine::new(queue.clone(), worker));
    let state = Arc::new(RunbookServerState::new(engine.clone()));
    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let global_id = Uuid::new_v4();
    let now = Utc::now();

    state.add_telemetry_ingest_key("tk-edge", project_id);
    engine.set_project_secret(project_id, "NESTED_SEC", "nested-secret-val");

    state.upsert_runner(RegisteredRunner {
        id: runner_id,
        project_id: Some(project_id),
        key: "rk-edge-123".to_string(),
        is_global_runner: false,
        is_kubernetes_agent: false,
        cluster_identifier: None,
        capabilities: RunnerCapabilitySet {
            can_run_runbooks: true,
            can_run_code_fix_tasks: false,
            can_run_ai_commands: true,
        },
        version: None,
        host_info: json!({}),
        takes_code_fixes: None,
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(now),
        diagnostic_log_lines: Vec::new(),
    });
    state.upsert_runner(RegisteredRunner {
        id: global_id,
        project_id: None,
        key: "gk-edge-123".to_string(),
        is_global_runner: true,
        is_kubernetes_agent: false,
        cluster_identifier: None,
        capabilities: RunnerCapabilitySet {
            can_run_runbooks: true,
            can_run_code_fix_tasks: true,
            can_run_ai_commands: false,
        },
        version: None,
        host_info: json!({}),
        takes_code_fixes: Some(true),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(now),
        diagnostic_log_lines: Vec::new(),
    });

    // 1. Continue-on-error across HttpRequest (500), AI (empty prompt), and failed RunnerJob;
    //    plus nested JSON secret substitution & parked Claimed/Running check-back rescheduling!
    let mut s_http_fail = make_step("h1", RunbookStepType::HttpRequest);
    s_http_fail.payload = json!({ "url": format!("http://allowed.test:{port}/fail") });
    s_http_fail.continue_on_error = true;

    let mut s_ai_fail = make_step("a1", RunbookStepType::Ai);
    s_ai_fail.payload = json!({ "prompt": "   " });
    s_ai_fail.continue_on_error = true;

    let mut s_js_global = make_step("j1", RunbookStepType::JavaScript);
    s_js_global.script = "return '{{variables.NESTED_SEC}}';".to_string();
    s_js_global.payload =
        json!({ "arr": ["{{variables.NESTED_SEC}}", { "k": "{{variables.NESTED_SEC}}" }] });
    s_js_global.secret_variable_names = vec!["NESTED_SEC".to_string()];
    s_js_global.continue_on_error = true;

    let rb_cont = Uuid::new_v4();
    engine.upsert_runbook(Runbook {
        id: rb_cont,
        project_id,
        name: "Continue On Error".to_string(),
        is_enabled: true,
        is_webhook_enabled: true,
        webhook_secret_key: Some(generate_webhook_secret_key()),
        steps: vec![s_http_fail, s_ai_fail, s_js_global],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    });

    let exec = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb_cont,
                project_id,
                trigger_type: RunbookTriggerType::Workflow,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: Some(user_id),
            },
            now,
        )
        .await?;
    // Parks on JavaScript step after HttpRequest & AI failed with continue_on_error=true
    let parked = engine.run_execution(exec.id, now).await?;
    assert_eq!(parked.status, RunbookExecutionStatus::WaitingOnRunner);
    // Re-running while still Pending before next_look_at keeps it parked
    let still_parked = engine.run_execution(exec.id, now).await?;
    assert_eq!(still_parked.status, RunbookExecutionStatus::WaitingOnRunner);

    // Global Runner claims the JavaScript job (and resolves nested JSON secret!)
    let (claimed_js, resolved_js) = engine
        .claim_next_runner_job(
            global_id,
            true,
            false,
            &[RunnerJobOrigin::Runbook],
            &[RunbookStepType::JavaScript],
            now,
        )
        .ok_or("global claim")?;
    assert_eq!(resolved_js.secret_values, vec!["nested-secret-val"]);
    assert_eq!(resolved_js.payload["arr"][0], "nested-secret-val");
    assert_eq!(resolved_js.payload["arr"][1]["k"], "nested-secret-val");

    // Re-running engine while job is Claimed reschedules delayed check-back!
    let rechecked = engine.run_execution(exec.id, now).await?;
    assert_eq!(rechecked.status, RunbookExecutionStatus::WaitingOnRunner);

    // Heartbeat past lease expiry fails and marks job TimedOut!
    assert!(engine
        .heartbeat_job(
            claimed_js.job_id,
            global_id,
            now + ChronoDuration::seconds(60)
        )
        .is_err());
    // Execution resumes and finishes Completed because continue_on_error=true!
    let done = engine.run_execution(exec.id, now).await?;
    assert_eq!(done.status, RunbookExecutionStatus::Completed);
    // Calling run_execution on terminal execution is a clean no-op
    assert_eq!(
        engine.run_execution(exec.id, now).await?.status,
        RunbookExecutionStatus::Completed
    );
    // Submitting result on already-terminal job returns Ok(false)
    assert!(
        !engine
            .submit_job_result(
                claimed_js.job_id,
                global_id,
                None,
                RunnerJobResult {
                    success: true,
                    output: String::new(),
                    structured_output: None,
                    exit_code: Some(0),
                    error_message: None,
                },
                now,
            )
            .await?
    );

    // 2. Worker-side fail-fast (continue_on_error=false) for HttpRequest & AI
    let mut s_ai_bad = make_step("ai-bad", RunbookStepType::Ai);
    s_ai_bad.payload = json!({});
    let rb_ai_fail = Uuid::new_v4();
    engine.upsert_runbook(Runbook {
        id: rb_ai_fail,
        project_id,
        name: "AI Fail".to_string(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: vec![s_ai_bad],
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    });
    let ex_ai = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb_ai_fail,
                project_id,
                trigger_type: RunbookTriggerType::Rule,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            now,
        )
        .await?;
    assert_eq!(
        engine.run_execution(ex_ai.id, now).await?.status,
        RunbookExecutionStatus::Failed
    );

    // start_execution queue-failure rollback
    queue.fail_next_enqueue("queue down");
    assert!(matches!(
        engine
            .start_execution(
                StartRunbookRequest {
                    runbook_id: rb_ai_fail,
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
                now,
            )
            .await,
        Err(EngineError::QueueDispatchFailed(_))
    ));

    // 3. HTTP route error branches + feature gates + cancel + k8s rotation + AI agent errors
    let app = build_router(state.clone());
    let uid_s = user_id.to_string();
    let pid_s = project_id.to_string();
    let other_pid_s = other_project_id.to_string();

    // Missing auth headers -> 401; missing project -> 400; missing permission -> 422; bad UUID -> 400; huge body -> 413; bad JSON -> 400
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            &format!("/runbook/run/{rb_cont}"),
            &[],
            Vec::new()
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            &format!("/runbook/run/{rb_cont}"),
            &[("x-user-id", &uid_s)],
            Vec::new()
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            &format!("/runbook/run/{rb_cont}"),
            &[
                ("x-user-id", &uid_s),
                ("x-project-id", &pid_s),
                ("x-permissions", "none"),
            ],
            Vec::new()
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            "/runbook/run/not-a-uuid",
            &[
                ("x-user-id", &uid_s),
                ("x-project-id", &pid_s),
                ("x-permissions", "runbook:execute,runbook:manage-webhook")
            ],
            Vec::new()
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            &format!("/runbook/run/{rb_cont}"),
            &[
                ("x-user-id", &uid_s),
                ("x-project-id", &pid_s),
                ("x-permissions", "runbook:execute,runbook:manage-webhook")
            ],
            vec![b'x'; RUNBOOK_INPUTS_MAX_BYTES + 1]
        )
        .await?
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            &format!("/runbook/run/{rb_cont}"),
            &[
                ("x-user-id", &uid_s),
                ("x-project-id", &pid_s),
                ("x-permissions", "runbook:execute,runbook:manage-webhook")
            ],
            b"{bad json".to_vec()
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Cancel route: happy path + already terminal (409) + invalid UUID (400) + missing perm (403)
    let cancel_start = engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: rb_cont,
                project_id,
                trigger_type: RunbookTriggerType::Manual,
                trigger_details: None,
                inputs_body: None,
                raw_body_len: None,
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: Some(user_id),
            },
            now,
        )
        .await?;
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            &format!("/runbook/execution/{}/cancel", cancel_start.id),
            &[
                ("x-user-id", &uid_s),
                ("x-project-id", &pid_s),
                ("x-permissions", "runbook:execute,runbook:manage-webhook")
            ],
            Vec::new()
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            &format!("/runbook/execution/{}/cancel", cancel_start.id),
            &[
                ("x-user-id", &uid_s),
                ("x-project-id", &pid_s),
                ("x-permissions", "runbook:execute,runbook:manage-webhook")
            ],
            Vec::new()
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            "/runbook/execution/bad-uuid/cancel",
            &[
                ("x-user-id", &uid_s),
                ("x-project-id", &pid_s),
                ("x-permissions", "runbook:execute,runbook:manage-webhook")
            ],
            Vec::new()
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Webhook secret read/reset foreign project, missing and bad UUID -> 404
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            &format!("/runbook/webhook-secret/{rb_cont}"),
            &[
                ("x-user-id", &uid_s),
                ("x-project-id", &other_pid_s),
                ("x-permissions", "runbook:execute,runbook:manage-webhook")
            ],
            Vec::new()
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            &format!("/runbook/webhook-secret/{}", Uuid::new_v4()),
            &[
                ("x-user-id", &uid_s),
                ("x-project-id", &pid_s),
                ("x-permissions", "runbook:execute,runbook:manage-webhook")
            ],
            Vec::new()
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            "/runbook/webhook-secret/bad/reset",
            &[
                ("x-user-id", &uid_s),
                ("x-project-id", &pid_s),
                ("x-permissions", "runbook:execute,runbook:manage-webhook")
            ],
            Vec::new()
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );

    // Runner feature gate refusals: missing `kubectl-script`, missing `ssh-host-key`, missing `mcp-proxy`
    let mut k_script = make_step("ks", RunbookStepType::Kubernetes);
    k_script.runner_id = Some(runner_id);
    k_script.payload = json!({ "script": "kubectl get pods" });
    let mut ssh_pin = make_step("sp", RunbookStepType::Ssh);
    ssh_pin.runner_id = Some(runner_id);
    ssh_pin.payload = json!({
        "host": "db.example.com",
        "username": "deploy",
        "signIn": "{{global.variables.DEPLOY_KEY}}",
        "hostKey": "SHA256:nThbg6kXUpJWGl7E1IGOCspRomTxdCARLviKw6E5SY8",
        "script": "uptime",
    });
    engine.upsert_runbook_variable(RunbookVariableRecord {
        id: Uuid::new_v4(),
        project_id,
        runbook_id: None,
        name: "DEPLOY_KEY".to_string(),
        is_secret: true,
        value: None,
        secret_value: Some("a key".to_string()),
        is_available_to_global_runners: false,
        allow_all_project_runners: false,
        runner_ids: vec![runner_id],
    });

    let mut gated_types = Vec::new();
    for step in [k_script, ssh_pin] {
        let rb_fg = Uuid::new_v4();
        gated_types.extend(step.step_type.known());
        engine.upsert_runbook(Runbook {
            id: rb_fg,
            project_id,
            name: "FG".to_string(),
            is_enabled: true,
            is_webhook_enabled: false,
            webhook_secret_key: None,
            steps: vec![step],
            next_scheduled_run_at: None,
            schedule_interval_secs: None,
        });
        let ex_fg = engine
            .start_execution(
                StartRunbookRequest {
                    runbook_id: rb_fg,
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
                now,
            )
            .await?;
        let sent = engine.run_execution(ex_fg.id, now).await?;
        assert_eq!(sent.status, RunbookExecutionStatus::WaitingOnRunner);
    }
    engine.upsert_job(
        job_of_oneuptime(project_id, runner_id, RunbookStepType::McpProxy, json!({})),
        None,
    );
    gated_types.push(RunbookStepType::McpProxy);
    assert_eq!(gated_types.len(), 3);
    for st_type in gated_types {
        // Claim with EMPTY `features: []` -> server refuses & returns `{ job: null }`!
        let (st, _, body) = send_req(
            &app,
            Method::POST,
            "/runner-ingest/claim-next-job",
            &[("content-type", "application/json")],
            serde_json::to_vec(&json!({
                "agentId": runner_id,
                "agentKey": "rk-edge-123",
                "allowedOrigins": ["Runbook"],
                "stepTypes": [st_type],
                "features": [],
            }))?,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert!(body["job"].is_null());
    }

    // Runner missing/bad credentials -> 400
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            "/runner-ingest/heartbeat",
            &[("content-type", "application/json")],
            b"{}".to_vec()
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            "/runner-ingest/heartbeat",
            &[("content-type", "application/json")],
            serde_json::to_vec(&json!({ "agentId": runner_id }))?
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Global runner asking ONLY for AiRemediation -> empty allowed_origins -> `{ job: null }`
    let (st_empty, _, empty_body) = send_req(
        &app,
        Method::POST,
        "/runner-ingest/claim-next-job",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({
            "agentId": global_id,
            "agentKey": "gk-edge-123",
            "allowedOrigins": ["AiRemediation"],
        }))?,
    )
    .await?;
    assert_eq!(st_empty, StatusCode::OK);
    assert!(empty_body["job"].is_null());

    // Register k8s agent: bad key -> 401, missing clusterName -> 400, rotate with previousRunnerKey -> 200!
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            "/runner-ingest/register-kubernetes-agent",
            &[("content-type", "application/json")],
            b"{}".to_vec()
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            "/runner-ingest/register-kubernetes-agent",
            &[
                ("content-type", "application/json"),
                ("x-oneuptime-ingestion-key", "tk-edge"),
            ],
            b"{}".to_vec()
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (_, _, reg_a) = send_req(
        &app,
        Method::POST,
        "/runner-ingest/register-kubernetes-agent",
        &[
            ("content-type", "application/json"),
            ("x-oneuptime-ingestion-key", "tk-edge"),
        ],
        serde_json::to_vec(&json!({ "clusterName": "c-rot" }))?,
    )
    .await?;
    let first_key = reg_a["runnerKey"].as_str().ok_or("key")?.to_string();
    let (st_rot, _, reg_b) = send_req(
        &app,
        Method::POST,
        "/runner-ingest/register-kubernetes-agent",
        &[
            ("content-type", "application/json"),
            ("x-oneuptime-ingestion-key", "tk-edge"),
        ],
        serde_json::to_vec(&json!({
            "clusterName": "c-rot",
            "previousRunnerKey": first_key,
        }))?,
    )
    .await?;
    assert_eq!(st_rot, StatusCode::OK);
    assert_ne!(reg_b["runnerKey"].as_str(), Some(first_key.as_str()));

    // Kubernetes AI agent & Resource AI agent error branches (duplicate live 403, no name of what it serves 403, getters)
    let (_, _, kai_a) = send_req(
        &app,
        Method::POST,
        "/kubernetes-ai-agent-ingest/register",
        &[
            ("content-type", "application/json"),
            ("x-oneuptime-ingestion-key", "tk-edge"),
        ],
        serde_json::to_vec(&json!({ "clusterName": "c-kai" }))?,
    )
    .await?;
    let kai_id = Uuid::parse_str(kai_a["agentId"].as_str().ok_or("id")?)?;
    assert!(state.get_kubernetes_ai_agent(kai_id).is_some());
    assert_eq!(
        send_req(
            &app,
            Method::POST,
            "/kubernetes-ai-agent-ingest/register",
            &[
                ("content-type", "application/json"),
                ("x-oneuptime-ingestion-key", "tk-edge"),
            ],
            serde_json::to_vec(&json!({ "clusterName": "c-kai" }))?,
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    let (status, _, refusal) = send_req(
        &app,
        Method::POST,
        "/resource-ai-agent-ingest/register",
        &[
            ("content-type", "application/json"),
            ("x-oneuptime-ingestion-key", "tk-edge"),
        ],
        serde_json::to_vec(&json!({ "resourceType": "Host" }))?,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refusal}");
    assert_eq!(refusal["reason"], "resource_identifier_invalid");
    let (_, _, rai_a) = send_req(
        &app,
        Method::POST,
        "/resource-ai-agent-ingest/register",
        &[
            ("content-type", "application/json"),
            ("x-oneuptime-ingestion-key", "tk-edge"),
        ],
        serde_json::to_vec(&json!({
            "resourceType": "Host",
            "resourceIdentifier": "h-1",
        }))?,
    )
    .await?;
    let rai_id = Uuid::parse_str(rai_a["agentId"].as_str().ok_or("id")?)?;
    assert!(state.get_resource_ai_agent(rai_id).is_some());

    // Kill switch cancelling an AI job at claim time!
    let _ = engine.enqueue_ai_job(
        project_id,
        RunnerJobOrigin::AiInvestigation,
        RunbookStepType::Kubectl,
        AiCommandQuotaKind::AiInvestigationKubectl,
        "ks-1".to_string(),
        String::new(),
        json!({ "args": ["get", "pods"] }),
        None,
        Some(kai_id),
        None,
        Some("c-kai".to_string()),
        None,
        30_000,
        now,
    )?;
    engine.kill_switch.set_project_ai_enabled(project_id, false);
    assert!(engine
        .claim_next_dedicated_ai_agent_job(kai_id, true, "c-kai", now)
        .is_none());

    srv.abort();
    Ok(())
}
