//! Comprehensive behavioral coverage for workflow step implementations:
//! `zabbix`, `production_verify`, `from_another_tool`, `domain_steps`
//! (`page-*`, `runbook-run`, `ai-generate-text`), `openstack_fix`, `record_files`,
//! and `irc`.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::State as AxumState;
use axum::http::{header, StatusCode};
use axum::routing::post;
use axum::Router;
use base64::Engine as _;
use chrono::Utc;
use ou_config::js_json::JsValue;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_sandbox::{DnsLookup, SandboxError, SandboxRunner};
use ou_workflow::principal::RunPrincipal;
use ou_workflow::{
    AiGenerateTextRequest, AiGenerateTextResult, AiTextBackend, ApprovalStore, BaseModelStore,
    ChildWorkflowInvoker, CohortMetrics, ComponentRunContext, ComponentRunOutcome,
    InMemoryApprovalStorage, InMemoryBaseModelStore, IntegrationBackend, IrcAsyncStream,
    IrcTlsConnector, LiveIntegrationBackend, MonitorObservation, OnCallPageBackend,
    OnCallPageRequest, OnCallPageResult, OpenStackFixProposalOutcome, OpenStackFixProposalRequest,
    OpenStackFixProposer, PageTargetKind, PagedPerson, ProductionHealthQuery,
    ProductionHealthReader, ProductionHealthSnapshot, RunbookStartBackend, RunbookStartRequest,
    RunbookStartResult, SloObservation, WorkflowError,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StaticDns(Result<Vec<IpAddr>, String>);

#[async_trait]
impl DnsLookup for StaticDns {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        self.0.clone().map_err(SandboxError::HttpError)
    }
}

#[derive(Debug)]
struct NoChildren;

#[async_trait]
impl ChildWorkflowInvoker for NoChildren {
    async fn invoke_child(
        &self,
        target_workflow_id: &str,
        _payload: JsValue,
    ) -> Result<(), WorkflowError> {
        Err(WorkflowError::NotFound(format!(
            "No child {target_workflow_id}"
        )))
    }
}

fn map_of(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn local_ssrf_policy() -> SsrfPolicy {
    SsrfPolicy {
        allowlist: vec![
            AllowlistEntry::ExactHost("zabbix.test".to_string()),
            AllowlistEntry::ExactHost("127.0.0.1".to_string()),
        ],
        ..SsrfPolicy::default()
    }
}

pub(crate) async fn exec_step(
    backend: &LiveIntegrationBackend,
    component_id: &str,
    args: Value,
    models: &Arc<InMemoryBaseModelStore>,
    project_id: &str,
    remaining_ms: u64,
) -> Result<(ComponentRunOutcome, Vec<String>), WorkflowError> {
    let policy = local_ssrf_policy();
    let dns: Arc<dyn DnsLookup> = Arc::new(StaticDns(Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])));
    let runner = SandboxRunner::default();
    let principal = RunPrincipal {
        project_id: project_id.to_string(),
        workflow_id: "wf-cov-1".to_string(),
        workflow_name: Some("Coverage Flow".to_string()),
        ..RunPrincipal::default()
    };
    let approval_store = Arc::new(ApprovalStore::new(Arc::new(
        InMemoryApprovalStorage::default(),
    )));
    let integration: Arc<dyn IntegrationBackend> = Arc::new(backend.clone());
    let child: Arc<dyn ChildWorkflowInvoker> = Arc::new(NoChildren);
    let mut logs = Vec::new();
    let mut ctx = ComponentRunContext {
        project_id,
        workflow_id: "wf-cov-1",
        workflow_name: Some("Coverage Flow"),
        workflow_log_id: "log-cov-1",
        node_id: "node-cov-1",
        is_resume: false,
        started_by_user_id: None,
        remaining_workflow_ms: remaining_ms,
        script_timeout_ms: 5_000,
        configured_arguments: None,
        now: Utc::now(),
        ssrf_policy: &policy,
        dns_lookup: dns,
        sandbox_http_bridge: None,
        sandbox_runner: &runner,
        principal: &principal,
        model_store: Arc::clone(models) as Arc<dyn BaseModelStore>,
        approval_store,
        integration_backend: integration,
        child_invoker: child,
        logs: &mut logs,
    };
    let outcome = backend
        .execute_step(component_id, &map_of(args), &mut ctx)
        .await?;
    Ok((outcome, logs))
}

// ============================================================================
// 1. Zabbix Update Problem (`zabbix.rs`)
// ============================================================================

type ZabbixReceived = Arc<Mutex<Vec<(Option<String>, Value)>>>;

#[derive(Clone)]
struct ZabbixServerState {
    next_responses: Arc<Mutex<Vec<(StatusCode, String)>>>,
    received: ZabbixReceived,
}

async fn start_zabbix_mock() -> Result<(String, ZabbixServerState), std::io::Error> {
    let state = ZabbixServerState {
        next_responses: Arc::new(Mutex::new(Vec::new())),
        received: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route(
            "/api_jsonrpc.php",
            post(
                |AxumState(st): AxumState<ZabbixServerState>,
                 headers: axum::http::HeaderMap,
                 body: String| async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .map(ToString::to_string);
                    let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                    st.received.lock().push((auth, parsed));
                    let mut q = st.next_responses.lock();
                    if q.is_empty() {
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "application/json")],
                            json!({ "jsonrpc": "2.0", "result": [], "id": 1 }).to_string(),
                        )
                    } else {
                        let (code, resp_body) = q.remove(0);
                        (
                            code,
                            [(header::CONTENT_TYPE, "application/json")],
                            resp_body,
                        )
                    }
                },
            ),
        )
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://zabbix.test:{port}"), state))
}

#[tokio::test]
async fn zabbix_update_problem_covers_all_actions_skip_and_error_paths() -> TestResult {
    let (base_url, state) = start_zabbix_mock().await?;
    let models = Arc::new(InMemoryBaseModelStore::default());
    let project_id = Uuid::new_v4().to_string();
    let backend = LiveIntegrationBackend::new()
        .with_smtp_ssrf_policy(local_ssrf_policy())
        .with_dns_lookup(Arc::new(StaticDns(Ok(vec![IpAddr::V4(
            Ipv4Addr::LOCALHOST,
        )]))));

    // Validation & unchanged paths
    for (args, expected_port) in [
        (json!({}), "unchanged"),
        (json!({ "what-to-do": "bogus" }), "unchanged"),
        (
            json!({ "what-to-do": "ack", "event-id": "not-digits" }),
            "error",
        ),
        (
            json!({ "what-to-do": "ack", "event-id": "123", "api-token": "" }),
            "error",
        ),
        (
            json!({ "what-to-do": "ack", "event-id": "123", "api-token": "tok", "zabbix-url": "" }),
            "error",
        ),
        (
            json!({ "what-to-do": "ack", "event-id": "123", "api-token": "tok", "zabbix-url": "://bad url" }),
            "error",
        ),
        (
            json!({ "what-to-do": "message", "event-id": "123", "api-token": "tok", "zabbix-url": base_url, "message": "   " }),
            "unchanged",
        ),
        (
            json!({ "what-to-do": "message", "event-id": "123", "api-token": "bad\ntok", "zabbix-url": base_url, "message": "hi" }),
            "error",
        ),
    ] {
        let (out, _) = exec_step(
            &backend,
            "zabbix-update-problem",
            args,
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(out.execute_port, expected_port);
    }

    // DNS empty, DNS error, and SSRF blocked
    let empty_dns = LiveIntegrationBackend::new()
        .with_smtp_ssrf_policy(local_ssrf_policy())
        .with_dns_lookup(Arc::new(StaticDns(Ok(Vec::new()))));
    let (out, _) = exec_step(
        &empty_dns,
        "zabbix-update-problem",
        json!({ "what-to-do": "ack", "event-id": "123", "api-token": "tok", "zabbix-url": base_url }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(out.execute_port, "error");

    let err_dns = LiveIntegrationBackend::new()
        .with_smtp_ssrf_policy(local_ssrf_policy())
        .with_dns_lookup(Arc::new(StaticDns(Err("nxdomain".to_string()))));
    let (out, _) = exec_step(
        &err_dns,
        "zabbix-update-problem",
        json!({ "what-to-do": "ack", "event-id": "123", "api-token": "tok", "zabbix-url": base_url }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(out.execute_port, "error");

    let strict_backend = LiveIntegrationBackend::new()
        .with_smtp_ssrf_policy(SsrfPolicy::default())
        .with_dns_lookup(Arc::new(StaticDns(Ok(vec![IpAddr::V4(
            Ipv4Addr::LOCALHOST,
        )]))));
    let (out, _) = exec_step(
        &strict_backend,
        "zabbix-update-problem",
        json!({ "what-to-do": "ack", "event-id": "123", "api-token": "tok", "zabbix-url": base_url }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(out.execute_port, "error");

    // 1. Message with zabbix-6-0 = true (token in body, long message truncated)
    state.next_responses.lock().push((
        StatusCode::OK,
        json!({ "jsonrpc": "2.0", "result": { "eventids": ["42"] }, "id": 1 }).to_string(),
    ));
    let long_msg = "x".repeat(2_200);
    let (out, _) = exec_step(
        &backend,
        "zabbix-update-problem",
        json!({
            "what-to-do": "note",
            "event-id": 42,
            "api-token": "tok-6",
            "zabbix-url": base_url,
            "message": long_msg,
            "zabbix-6-0": "true"
        }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(out.execute_port, "updated");

    // 2. Acknowledge: missing problem, already resolved, already acked, unacked (with & without msg)
    for (ev_resp, msg, want_port) in [
        (json!([]), "", "unchanged"),
        (
            json!([{ "eventid": "42", "r_eventid": "99", "acknowledged": "0" }]),
            "",
            "unchanged",
        ),
        (
            json!([{ "eventid": "42", "r_eventid": "0", "acknowledged": "1" }]),
            "",
            "unchanged",
        ),
        (
            json!([{ "eventid": "42", "r_eventid": "0", "acknowledged": "0" }]),
            "",
            "updated",
        ),
        (
            json!([{ "eventid": "42", "r_eventid": "0", "acknowledged": "0" }]),
            "investigating",
            "updated",
        ),
    ] {
        state.next_responses.lock().push((
            StatusCode::OK,
            json!({ "jsonrpc": "2.0", "result": ev_resp, "id": 1 }).to_string(),
        ));
        if want_port == "updated" {
            state.next_responses.lock().push((
                StatusCode::OK,
                json!({ "jsonrpc": "2.0", "result": { "eventids": ["42"] }, "id": 1 }).to_string(),
            ));
        }
        let (out, _) = exec_step(
            &backend,
            "zabbix-update-problem",
            json!({
                "what-to-do": "acknowledge",
                "event-id": "42",
                "api-token": "tok-7",
                "zabbix-url": base_url,
                "message": msg
            }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(out.execute_port, want_port);
    }

    // 3. Close: manual_close=1 (with & without msg) and manual_close=0 fallback (with & without msg)
    for (manual_close, msg) in [
        ("1", ""),
        ("1", "fixed"),
        ("0", ""),
        ("0", "fixed remotely"),
    ] {
        state.next_responses.lock().push((
            StatusCode::OK,
            json!({
                "jsonrpc": "2.0",
                "result": [{
                    "eventid": "42",
                    "r_eventid": "0",
                    "acknowledged": "0",
                    "relatedObject": { "manual_close": manual_close }
                }],
                "id": 1
            })
            .to_string(),
        ));
        state.next_responses.lock().push((
            StatusCode::OK,
            json!({ "jsonrpc": "2.0", "result": { "eventids": ["42"] }, "id": 1 }).to_string(),
        ));
        let (out, _) = exec_step(
            &backend,
            "zabbix-update-problem",
            json!({
                "what-to-do": "close",
                "event-id": "42",
                "api-token": "tok-7",
                "zabbix-url": base_url,
                "message": msg
            }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(out.execute_port, "updated");
    }

    // 4. What Zabbix answers in place of a result, in the step's words
    // (UpdateProblem.ts `call`).
    let no_api = "The answer did not come from Zabbix's API. Check that the Zabbix URL is the address you open Zabbix at.";
    for (status, body, said) in [
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "boom".to_string(),
            "Zabbix answered 500: an error",
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "Database is down" }).to_string(),
            "Zabbix answered 500: Database is down",
        ),
        (
            StatusCode::FORBIDDEN,
            json!({ "error": { "message": "No API access" } }).to_string(),
            "Zabbix answered 403: No API access",
        ),
        (
            StatusCode::OK,
            format!("\"{}\"", "x".repeat(1024 * 1024)),
            "Zabbix's answer was larger than 1\u{a0}MB, so it was not read.",
        ),
        (StatusCode::OK, "not json".to_string(), no_api),
        (StatusCode::OK, "[1,2]".to_string(), no_api),
        (
            StatusCode::OK,
            json!({ "jsonrpc": "2.0", "error": { "message": "Denied", "data": "No perm" }, "id": 1 }).to_string(),
            "Zabbix said: Denied No perm",
        ),
        (
            StatusCode::OK,
            json!({ "jsonrpc": "2.0", "error": {}, "id": 1 }).to_string(),
            "Zabbix said: an error with no message",
        ),
        (
            StatusCode::OK,
            json!({ "jsonrpc": "2.0", "id": 1 }).to_string(),
            no_api,
        ),
    ] {
        state.next_responses.lock().push((status, body));
        let (out, logs) = exec_step(
            &backend,
            "zabbix-update-problem",
            json!({
                "what-to-do": "message",
                "event-id": "42",
                "api-token": "tok-7",
                "zabbix-url": base_url,
                "message": "ping"
            }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(out.execute_port, "error");
        let said = format!("Zabbix did not update problem 42: {said}");
        assert_eq!(out.return_values["error"], said.as_str());
        assert_eq!(logs, [said]);
    }

    // Closing reads the problem first; a server that is not there was not reached.
    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let nobodys = format!("http://zabbix.test:{port}");
    let not_there = format!("Could not reach Zabbix: connect ECONNREFUSED 127.0.0.1:{port}");
    for (url, said) in [
        (
            &base_url,
            "Could not read Zabbix problem 42: Zabbix answered 502: an error",
        ),
        (&nobodys, not_there.as_str()),
    ] {
        let answer = (StatusCode::BAD_GATEWAY, String::new());
        *state.next_responses.lock() = vec![answer];
        let (out, _) = exec_step(
            &backend,
            "zabbix-update-problem",
            json!({
                "what-to-do": "close",
                "event-id": "42",
                "api-token": "tok-7",
                "zabbix-url": url,
            }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(out.execute_port, "error");
        assert_eq!(out.return_values["error"], said);
    }

    Ok(())
}

// ============================================================================
// 2. Verify Production Health (`production_verify.rs`)
// ============================================================================

#[derive(Debug)]
struct FakeHealthReader {
    response: Mutex<Result<ProductionHealthSnapshot, String>>,
}

#[async_trait]
impl ProductionHealthReader for FakeHealthReader {
    async fn read_health(
        &self,
        _query: &ProductionHealthQuery,
    ) -> Result<ProductionHealthSnapshot, WorkflowError> {
        self.response
            .lock()
            .clone()
            .map_err(WorkflowError::ServiceUnavailable)
    }
}

#[tokio::test]
async fn verify_production_health_covers_validation_single_canary_slo_monitors_and_fallback(
) -> TestResult {
    let models = Arc::new(InMemoryBaseModelStore::default());
    let project_id = Uuid::new_v4().to_string();
    let svc_id = Uuid::new_v4().to_string();
    let reader = Arc::new(FakeHealthReader {
        response: Mutex::new(Ok(ProductionHealthSnapshot::default())),
    });
    let backend = LiveIntegrationBackend::new()
        .with_production_health_reader(Arc::clone(&reader) as Arc<dyn ProductionHealthReader>);

    // Validation errors
    for bad in [
        json!({}),
        json!({ "service-id": 123 }),
        json!({ "service-id": "not-a-uuid" }),
        json!({ "service-id": svc_id, "window-minutes": 0 }),
        json!({ "service-id": svc_id, "window-minutes": 9999 }),
        json!({ "service-id": svc_id, "window-minutes": "abc" }),
        json!({ "service-id": svc_id, "window-minutes": true }),
        json!({ "service-id": svc_id, "baseline-version": "v1" }),
        json!({ "service-id": svc_id, "max-error-rate-percent": 150.0 }),
        json!({ "service-id": svc_id, "max-error-rate-percent": -1.0 }),
        json!({ "service-id": svc_id, "max-p99-latency-ms": 0.0 }),
        json!({ "service-id": svc_id, "max-exception-rate-percent": "bad" }),
        json!({ "service-id": svc_id, "max-slo-burn-rate": 0.0 }),
    ] {
        let (out, _) = exec_step(
            &backend,
            "verify-production-health",
            bad,
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(out.execute_port, "regressed");
    }

    // Reader error
    *reader.response.lock() = Err("clickhouse down".to_string());
    let (out, _) = exec_step(
        &backend,
        "verify-production-health",
        json!({ "service-id": svc_id }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(out.execute_port, "regressed");

    // Single-service healthy
    *reader.response.lock() = Ok(ProductionHealthSnapshot {
        service_name: Some("checkout".to_string()),
        service: Some(CohortMetrics {
            span_count: 500,
            error_rate_percent: 0.5,
            p99_latency_ms: 120.0,
            exception_rate_percent: 0.1,
        }),
        baseline: None,
        canary: None,
        slos: vec![SloObservation {
            name: "Checkout Availability".to_string(),
            burn_rate: 0.4,
            deployment_frozen: false,
        }],
        monitors: vec![MonitorObservation {
            name: "Checkout HTTP".to_string(),
            status_name: "Operational".to_string(),
            is_operational: true,
        }],
    });
    let (out, _) = exec_step(
        &backend,
        "verify-production-health",
        json!({
            "service-id": svc_id,
            "window-minutes": "15",
            "max-error-rate-percent": "5",
            "max-p99-latency-ms": 500,
            "max-exception-rate-percent": 2.0,
            "check-slos": "true",
            "max-slo-burn-rate": 1.5,
            "check-monitors": true
        }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(out.execute_port, "healthy");

    // Single-service regressed on all thresholds + SLO burn & freeze + degraded monitor
    *reader.response.lock() = Ok(ProductionHealthSnapshot {
        service_name: Some("checkout".to_string()),
        service: Some(CohortMetrics {
            span_count: 500,
            error_rate_percent: 12.0,
            p99_latency_ms: 950.0,
            exception_rate_percent: 8.5,
        }),
        baseline: None,
        canary: None,
        slos: vec![SloObservation {
            name: "Checkout SLO".to_string(),
            burn_rate: 3.5,
            deployment_frozen: true,
        }],
        monitors: vec![MonitorObservation {
            name: "Checkout HTTP".to_string(),
            status_name: "Offline".to_string(),
            is_operational: false,
        }],
    });
    let (out, _) = exec_step(
        &backend,
        "verify-production-health",
        json!({
            "service-id": svc_id,
            "max-error-rate-percent": 5.0,
            "max-p99-latency-ms": 500.0,
            "max-exception-rate-percent": 2.0,
            "check-slos": true,
            "max-slo-burn-rate": 1.0,
            "check-monitors": true
        }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(out.execute_port, "regressed");

    // Single-service insufficient data (allow false -> regressed, allow true -> healthy)
    *reader.response.lock() = Ok(ProductionHealthSnapshot {
        service_name: Some("checkout".to_string()),
        service: Some(CohortMetrics::default()),
        ..ProductionHealthSnapshot::default()
    });
    for (allow, expected) in [(false, "regressed"), (true, "healthy")] {
        let (out, _) = exec_step(
            &backend,
            "verify-production-health",
            json!({ "service-id": svc_id, "allow-insufficient-data": allow }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(out.execute_port, expected);
    }

    // Canary mode: healthy, regressed (error/p99/exception), insufficient baseline/canary
    *reader.response.lock() = Ok(ProductionHealthSnapshot {
        service_name: Some("checkout".to_string()),
        baseline: Some(CohortMetrics {
            span_count: 1_000,
            error_rate_percent: 0.5,
            p99_latency_ms: 100.0,
            exception_rate_percent: 0.2,
        }),
        canary: Some(CohortMetrics {
            span_count: 200,
            error_rate_percent: 0.6,
            p99_latency_ms: 105.0,
            exception_rate_percent: 0.2,
        }),
        ..ProductionHealthSnapshot::default()
    });
    let (out, _) = exec_step(
        &backend,
        "verify-production-health",
        json!({
            "service-id": svc_id,
            "baseline-version": "v1",
            "canary-version": "v2",
            "max-p99-latency-ms": 200.0,
            "max-exception-rate-percent": 2.0
        }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(out.execute_port, "healthy");

    *reader.response.lock() = Ok(ProductionHealthSnapshot {
        service_name: Some("checkout".to_string()),
        baseline: Some(CohortMetrics {
            span_count: 1_000,
            error_rate_percent: 0.5,
            p99_latency_ms: 100.0,
            exception_rate_percent: 0.1,
        }),
        canary: Some(CohortMetrics {
            span_count: 200,
            error_rate_percent: 15.0,
            p99_latency_ms: 450.0,
            exception_rate_percent: 9.0,
        }),
        ..ProductionHealthSnapshot::default()
    });
    let (out, _) = exec_step(
        &backend,
        "verify-production-health",
        json!({
            "service-id": svc_id,
            "baseline-version": "v1",
            "canary-version": "v2",
            "max-p99-latency-ms": 200.0,
            "max-exception-rate-percent": 2.0
        }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(out.execute_port, "regressed");

    *reader.response.lock() = Ok(ProductionHealthSnapshot {
        baseline: Some(CohortMetrics::default()),
        canary: Some(CohortMetrics::default()),
        ..ProductionHealthSnapshot::default()
    });
    let (out, _) = exec_step(
        &backend,
        "verify-production-health",
        json!({
            "service-id": svc_id,
            "baseline-version": "v1",
            "canary-version": "v2",
            "allow-insufficient-data": false
        }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(out.execute_port, "regressed");

    // Fallback without live reader (reads Service / Monitor / ServiceLevelObjective from model store)
    let fallback_backend = LiveIntegrationBackend::new();
    let (out_missing, _) = exec_step(
        &fallback_backend,
        "verify-production-health",
        json!({ "service-id": svc_id }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(out_missing.execute_port, "regressed");

    let op_status = Uuid::new_v4().to_string();
    let mon_id = Uuid::new_v4().to_string();
    models.seed_record(
        "Service",
        &project_id,
        &svc_id,
        map_of(json!({ "name": "Checkout API" })),
        false,
    );
    models.seed_record(
        "MonitorStatus",
        &project_id,
        &op_status,
        map_of(json!({ "name": "Operational", "isOperationalState": true })),
        false,
    );
    models.seed_record(
        "Monitor",
        &project_id,
        &mon_id,
        map_of(json!({ "name": "Checkout Mon", "currentMonitorStatusId": op_status })),
        false,
    );
    models.seed_record(
        "ServiceMonitor",
        &project_id,
        &Uuid::new_v4().to_string(),
        map_of(json!({ "serviceId": svc_id, "monitorId": mon_id })),
        false,
    );
    models.seed_record(
        "ServiceLevelObjective",
        &project_id,
        &Uuid::new_v4().to_string(),
        map_of(json!({ "serviceId": svc_id, "name": "SLO 1", "currentBurnRate": 0.2, "isDeploymentFrozen": false })),
        false,
    );
    let (out_fb, _) = exec_step(
        &fallback_backend,
        "verify-production-health",
        json!({
            "service-id": svc_id,
            "check-monitors": true,
            "check-slos": true,
            "allow-insufficient-data": true
        }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(out_fb.execute_port, "healthy");

    Ok(())
}

// ============================================================================
// 3. Incident / Alert From Another Tool (`from_another_tool.rs`)
// ============================================================================

#[tokio::test]
async fn from_another_tool_covers_incident_and_alert_lifecycles_and_errors() -> TestResult {
    let models = Arc::new(InMemoryBaseModelStore::default());
    let project_id = Uuid::new_v4().to_string();
    let backend = LiveIntegrationBackend::new();

    for (sev_tbl, state_tbl) in [
        ("IncidentSeverity", "IncidentState"),
        ("AlertSeverity", "AlertState"),
    ] {
        for (i, name) in ["Critical", "High", "Low"].iter().enumerate() {
            models.seed_record(
                sev_tbl,
                &project_id,
                &Uuid::new_v4().to_string(),
                map_of(json!({ "name": name, "order": i + 1 })),
                false,
            );
        }
        models.seed_record(
            state_tbl,
            &project_id,
            &Uuid::new_v4().to_string(),
            map_of(json!({ "name": "Investigating", "order": 1, "isCreatedState": true, "isAcknowledgedState": false, "isResolvedState": false })),
            false,
        );
        models.seed_record(
            state_tbl,
            &project_id,
            &Uuid::new_v4().to_string(),
            map_of(json!({ "name": "Acknowledged", "order": 2, "isCreatedState": false, "isAcknowledgedState": true, "isResolvedState": false })),
            false,
        );
        models.seed_record(
            state_tbl,
            &project_id,
            &Uuid::new_v4().to_string(),
            map_of(json!({ "name": "Monitoring", "order": 3, "isCreatedState": false, "isAcknowledgedState": false, "isResolvedState": false })),
            false,
        );
        models.seed_record(
            state_tbl,
            &project_id,
            &Uuid::new_v4().to_string(),
            map_of(json!({ "name": "Resolved", "order": 4, "isCreatedState": false, "isAcknowledgedState": false, "isResolvedState": true })),
            false,
        );
    }

    for component_id in ["incident-from-another-tool", "alert-from-another-tool"] {
        // Validation errors & unchanged
        for (args, expected) in [
            (json!({}), "unchanged"),
            (json!({ "what-happened": "state:" }), "unchanged"),
            (
                json!({ "what-happened": "open", "outside-id": "" }),
                "error",
            ),
            (
                json!({ "what-happened": "open", "outside-id": "x".repeat(505) }),
                "error",
            ),
            (
                json!({ "what-happened": "open", "outside-id": "ext-1", "outside-id-field": "123-bad" }),
                "error",
            ),
            (
                json!({ "what-happened": "open", "outside-id": "ext-1", "title": "T", "custom-fields": "not-json" }),
                "error",
            ),
            (
                json!({ "what-happened": "open", "outside-id": "ext-1", "title": "T", "custom-fields": 42 }),
                "error",
            ),
            (
                json!({ "what-happened": "open", "outside-id": "ext-1", "title": "T", "custom-fields": "[1,2]" }),
                "error",
            ),
            (
                json!({ "what-happened": "ack", "outside-id": "never-opened" }),
                "unchanged",
            ),
            (
                json!({ "what-happened": "resolve", "outside-id": "never-opened" }),
                "unchanged",
            ),
            (
                json!({ "what-happened": "note", "outside-id": "never-opened", "note": "hi" }),
                "unchanged",
            ),
        ] {
            let (out, _) =
                exec_step(&backend, component_id, args, &models, &project_id, 30_000).await?;
            assert_eq!(out.execute_port, expected, "{component_id}");
        }

        // Open fresh record with severity phrase + custom-fields JSON string
        let ext_id = format!("ext-{}", Uuid::new_v4());
        let (opened, _) = exec_step(
            &backend,
            component_id,
            json!({
                "what-happened": "firing",
                "outside-id": ext_id,
                "title": "CPU high\nline 2",
                "description": "Host overheating",
                "severity": "middle",
                "custom-fields": "{\"source\": \"zabbix\"}"
            }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert!(
            matches!(opened.execute_port.as_str(), "opened" | "created"),
            "got {}",
            opened.execute_port
        );

        // Open again on existing open record -> unchanged
        let (dup_open, _) = exec_step(
            &backend,
            component_id,
            json!({ "what-happened": "open", "outside-id": ext_id, "title": "CPU high" }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(dup_open.execute_port, "unchanged");

        // Add note (empty -> unchanged, non-empty -> updated)
        let (empty_note, _) = exec_step(
            &backend,
            component_id,
            json!({ "what-happened": "comment added", "outside-id": ext_id, "note": "" }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(empty_note.execute_port, "unchanged");

        let (added_note, _) = exec_step(
            &backend,
            component_id,
            json!({ "what-happened": "note", "outside-id": ext_id, "note": "Checked graphs" }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(added_note.execute_port, "updated");

        // Acknowledge, then acknowledge again (already acked -> unchanged)
        let (acked, _) = exec_step(
            &backend,
            component_id,
            json!({ "what-happened": "ack", "outside-id": ext_id, "note": "On it" }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(acked.execute_port, "updated");

        let (acked2, _) = exec_step(
            &backend,
            component_id,
            json!({ "what-happened": "acknowledged", "outside-id": ext_id }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(acked2.execute_port, "unchanged");

        // MoveToState (valid custom state, already in state, unknown state)
        let (moved, _) = exec_step(
            &backend,
            component_id,
            json!({ "what-happened": "state:Monitoring", "outside-id": ext_id }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(moved.execute_port, "updated");

        let (moved_same, _) = exec_step(
            &backend,
            component_id,
            json!({ "what-happened": "Monitoring", "outside-id": ext_id }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(moved_same.execute_port, "unchanged");

        let (moved_unknown, _) = exec_step(
            &backend,
            component_id,
            json!({ "what-happened": "state:NoSuchState", "outside-id": ext_id }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(moved_unknown.execute_port, "unchanged");

        // Resolve, then resolve again (already resolved -> unchanged)
        let (resolved, _) = exec_step(
            &backend,
            component_id,
            json!({ "what-happened": "recovered", "outside-id": ext_id, "note": "All clear" }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(resolved.execute_port, "updated");

        let (resolved2, _) = exec_step(
            &backend,
            component_id,
            json!({ "what-happened": "resolved", "outside-id": ext_id }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(resolved2.execute_port, "unchanged");

        // Severity lookup by name, most severe, least severe, unknown fallback
        for sev in ["High", "most severe", "least severe", "unknown-sev"] {
            let ext2 = format!("ext-sev-{}", Uuid::new_v4());
            let (o, _) = exec_step(
                &backend,
                component_id,
                json!({
                    "what-happened": "open",
                    "outside-id": ext2,
                    "title": format!("Long {}", "t".repeat(120)),
                    "severity": sev,
                    "custom-fields": { "k": "v" }
                }),
                &models,
                &project_id,
                30_000,
            )
            .await?;
            assert!(matches!(o.execute_port.as_str(), "opened" | "created"));
        }
    }

    Ok(())
}

// ============================================================================
// 4. Domain Steps (`page-*`, `runbook-run`, `ai-generate-text`)
// ============================================================================

#[derive(Debug)]
struct FakePageBackend {
    mode: Mutex<u8>, // 0 = ok succeeded, 1 = ok failed, 2 = err
}

#[async_trait]
impl OnCallPageBackend for FakePageBackend {
    async fn page(&self, req: OnCallPageRequest) -> Result<OnCallPageResult, WorkflowError> {
        match *self.mode.lock() {
            0 => Ok(OnCallPageResult {
                succeeded: true,
                summary: "Paged 1 responder".to_string(),
                paged_users: vec![PagedPerson {
                    user_id: Uuid::new_v4().to_string(),
                    name: "Alice".to_string(),
                    email: Some("alice@example.com".to_string()),
                }],
                started_policy_ids: req.target_ids,
                alert_id: Some(Uuid::new_v4().to_string()),
                incident_id: None,
                error: None,
            }),
            1 => Ok(OnCallPageResult {
                succeeded: false,
                summary: "Nobody available".to_string(),
                paged_users: Vec::new(),
                started_policy_ids: Vec::new(),
                alert_id: None,
                incident_id: Some(Uuid::new_v4().to_string()),
                error: Some("No one on duty".to_string()),
            }),
            _ => Err(WorkflowError::ServiceUnavailable("oncall down".to_string())),
        }
    }
}

#[derive(Debug)]
struct FakeRunbookBackend {
    mode: Mutex<u8>,
}

#[async_trait]
impl RunbookStartBackend for FakeRunbookBackend {
    async fn start_runbook(
        &self,
        _req: RunbookStartRequest,
    ) -> Result<RunbookStartResult, WorkflowError> {
        match *self.mode.lock() {
            0 => Ok(RunbookStartResult {
                started: true,
                execution_id: Uuid::new_v4().to_string(),
                status: "Scheduled".to_string(),
                error: None,
            }),
            1 => Ok(RunbookStartResult {
                started: false,
                execution_id: String::new(),
                status: "Failed".to_string(),
                error: Some("Disabled".to_string()),
            }),
            _ => Err(WorkflowError::Internal("runbook err".to_string())),
        }
    }
}

#[derive(Debug)]
struct FakeAiBackend {
    mode: Mutex<u8>,
}

#[async_trait]
impl AiTextBackend for FakeAiBackend {
    async fn generate(
        &self,
        req: AiGenerateTextRequest,
    ) -> Result<AiGenerateTextResult, WorkflowError> {
        match *self.mode.lock() {
            0 => Ok(AiGenerateTextResult {
                content: format!(
                    "Answering {}",
                    &req.user_prompt[..req.user_prompt.len().min(20)]
                ),
                structured_output: req.output_schema.map(|_| json!({ "ok": true })),
                provider_name: "OpenAI".to_string(),
                model_name: "gpt-4o".to_string(),
                total_tokens: 150,
                completion_tokens: 40,
                tool_calls: 1,
                steps_used: 2,
                llm_log_id: Uuid::new_v4().to_string(),
            }),
            _ => Err(WorkflowError::ServiceUnavailable("llm down".to_string())),
        }
    }
}

#[tokio::test]
async fn domain_steps_cover_paging_runbook_and_ai_with_backends_and_fallbacks() -> TestResult {
    assert_eq!(PageTargetKind::from_component_id("nope"), None);
    assert_eq!(PageTargetKind::Users.argument_id(), "users");
    assert_eq!(PageTargetKind::Teams.argument_id(), "teams");
    assert_eq!(
        PageTargetKind::OnCallSchedules.argument_id(),
        "on-call-schedules"
    );
    assert_eq!(
        PageTargetKind::OnCallPolicies.argument_id(),
        "on-call-policies"
    );

    let models = Arc::new(InMemoryBaseModelStore::default());
    let project_id = Uuid::new_v4().to_string();
    let user_id = Uuid::new_v4().to_string();
    let team_id = Uuid::new_v4().to_string();
    let sched_id = Uuid::new_v4().to_string();
    let policy_id = Uuid::new_v4().to_string();
    let alert_id = Uuid::new_v4().to_string();
    let incident_id = Uuid::new_v4().to_string();
    let runbook_id = Uuid::new_v4().to_string();

    // Seed BaseModelStore records for fallback testing
    models.seed_record(
        "User",
        &project_id,
        &user_id,
        map_of(json!({ "name": "Alice", "email": "alice@example.com" })),
        false,
    );
    models.seed_record(
        "TeamMember",
        &project_id,
        &Uuid::new_v4().to_string(),
        map_of(json!({ "teamId": team_id, "userId": user_id, "hasAcceptedInvitation": true })),
        false,
    );
    models.seed_record(
        "OnCallDutyPolicySchedule",
        &project_id,
        &sched_id,
        map_of(json!({ "currentUserIdOnRoster": user_id })),
        false,
    );
    models.seed_record(
        "OnCallDutyPolicy",
        &project_id,
        &policy_id,
        map_of(json!({ "name": "Primary Policy" })),
        false,
    );
    models.seed_record(
        "AlertSeverity",
        &project_id,
        &Uuid::new_v4().to_string(),
        map_of(json!({ "name": "Critical", "order": 1 })),
        false,
    );
    models.seed_record(
        "AlertState",
        &project_id,
        &Uuid::new_v4().to_string(),
        map_of(json!({ "name": "Triggered", "isCreatedState": true })),
        false,
    );
    models.seed_record(
        "Alert",
        &project_id,
        &alert_id,
        map_of(json!({ "title": "Existing Alert" })),
        false,
    );
    models.seed_record(
        "Incident",
        &project_id,
        &incident_id,
        map_of(json!({ "title": "Existing Incident" })),
        false,
    );
    models.seed_record(
        "Runbook",
        &project_id,
        &runbook_id,
        map_of(json!({
            "name": "Restart Pod",
            "steps": [{ "id": "s1", "type": "HttpRequest", "title": "Restart", "order": 1 }]
        })),
        false,
    );

    // 1. Live mock backends for page-*, runbook-run, ai-generate-text
    let page_be = Arc::new(FakePageBackend {
        mode: Mutex::new(0),
    });
    let rb_be = Arc::new(FakeRunbookBackend {
        mode: Mutex::new(0),
    });
    let ai_be = Arc::new(FakeAiBackend {
        mode: Mutex::new(0),
    });
    let live = LiveIntegrationBackend::new()
        .with_on_call_page_backend(Arc::clone(&page_be) as Arc<dyn OnCallPageBackend>)
        .with_runbook_backend(Arc::clone(&rb_be) as Arc<dyn RunbookStartBackend>)
        .with_ai_backend(Arc::clone(&ai_be) as Arc<dyn AiTextBackend>);

    // page-users live backend: ok, failed, err, unreadable targets, missing targets, observers without record
    let (o, _) = exec_step(
        &live,
        "page-users",
        json!({
            "users": [user_id, "alice@example.com", "not-valid"],
            "about": "new-alert",
            "title": "Wake up",
            "message": "Disk full",
            "alert-severity": Uuid::new_v4().to_string()
        }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o.execute_port, "success");

    *page_be.mode.lock() = 1;
    let (o, _) = exec_step(
        &live,
        "page-team",
        json!({
            "teams": team_id,
            "about": "incident",
            "incident-id": incident_id,
            "page-as": "observers"
        }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o.execute_port, "error");

    *page_be.mode.lock() = 2;
    let (o, _) = exec_step(
        &live,
        "page-on-call",
        json!({
            "on-call-schedules": [sched_id],
            "about": "alert",
            "alert-id": alert_id
        }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o.execute_port, "error");

    // Targets that name nobody
    let (o, _) = exec_step(
        &live,
        "page-users",
        json!({ "users": ["not-an-id"], "about": "new-alert", "title": "Wake" }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o.execute_port, "error");

    // A step with nobody to page was never set up, and stops the run.
    for never_set_up in [
        json!({ "users": [], "about": "new-alert", "title": "Wake" }),
        json!({ "about": "new-alert", "title": "Wake" }),
    ] {
        let ran = exec_step(
            &live,
            "page-users",
            never_set_up,
            &models,
            &project_id,
            30_000,
        );
        assert!(ran.await.is_err());
    }

    // BaseModelStore fallbacks for ALL 4 page-* steps (both populated and empty results)
    let fallback = LiveIntegrationBackend::new();
    for (cid, args) in [
        (
            "page-users",
            json!({ "users": [user_id, "alice@example.com"], "about": "new-alert", "title": "User Alert", "message": "Details" }),
        ),
        (
            "page-team",
            json!({ "teams": [team_id], "about": "incident", "incident-id": incident_id, "page-as": "observers" }),
        ),
        (
            "page-on-call",
            json!({ "on-call-schedules": [sched_id], "about": "alert", "alert-id": alert_id }),
        ),
        (
            "page-on-call-policy",
            json!({ "on-call-policies": [policy_id], "about": "incident", "incident-id": incident_id }),
        ),
        (
            "page-on-call-policy",
            json!({ "on-call-policies": [Uuid::new_v4().to_string()], "about": "alert", "alert-id": alert_id }),
        ),
        (
            "page-on-call",
            json!({ "on-call-schedules": [Uuid::new_v4().to_string()], "about": "alert", "alert-id": alert_id }),
        ),
        (
            "page-team",
            json!({ "teams": [Uuid::new_v4().to_string()], "about": "alert", "alert-id": alert_id }),
        ),
        (
            "page-users",
            json!({ "users": [Uuid::new_v4().to_string()], "about": "alert", "alert-id": alert_id }),
        ),
    ] {
        let (res, _) = exec_step(&fallback, cid, args, &models, &project_id, 30_000).await?;
        assert!(matches!(res.execute_port.as_str(), "success" | "error"));
    }

    // 2. runbook-run: validation errors, live backend (started/failed/err), model-store fallback (found & missing)
    for bad in [
        json!({}),
        json!({ "runbookId": "bad-id" }),
        json!({ "runbookId": runbook_id, "inputs": "not-json" }),
        json!({ "runbookId": runbook_id, "inputs": 99 }),
        json!({ "runbookId": runbook_id, "incidentId": "bad-inc" }),
        json!({ "runbookId": runbook_id, "alertId": "bad-alert" }),
    ] {
        let (o, _) = exec_step(&live, "runbook-run", bad, &models, &project_id, 30_000).await?;
        assert_eq!(o.execute_port, "error");
    }

    for (mode, expected) in [(0u8, "out"), (1, "error"), (2, "error")] {
        *rb_be.mode.lock() = mode;
        let (o, _) = exec_step(
            &live,
            "runbook-run",
            json!({
                "runbookId": runbook_id,
                "inputs": "{\"env\":\"prod\"}",
                "incidentId": incident_id,
                "alertId": alert_id
            }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(o.execute_port, expected);
    }

    let (o_fb_ok, _) = exec_step(
        &fallback,
        "runbook-run",
        json!({ "runbookId": runbook_id, "inputs": { "k": "v" }, "incidentId": incident_id, "alertId": alert_id }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o_fb_ok.execute_port, "out");
    let created_exec_id = o_fb_ok.return_values["runbookExecutionId"]
        .as_str()
        .ok_or("missing runbookExecutionId")?;
    let fb_principal = RunPrincipal {
        project_id: project_id.clone(),
        ..RunPrincipal::default()
    };
    let created_execs = models
        .find_many(
            "RunbookExecution",
            &fb_principal,
            &map_of(json!({ "_id": created_exec_id })),
            None,
            1,
        )
        .await?;
    let created_exec = created_execs
        .first()
        .ok_or("RunbookExecution must exist in model store")?;
    assert!(
        created_exec
            .get("stepExecutions")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.len() == 1 && arr[0]["step"]["id"] == json!("s1")),
        "model-store fallback must snapshot stepExecutions: {created_exec:?}"
    );
    assert!(created_exec.get("stuckAfter").is_some());

    // #16599: empty-steps runbook must be refused by model-store fallback too
    let empty_rb_id = Uuid::new_v4().to_string();
    models.seed_record(
        "Runbook",
        &project_id,
        &empty_rb_id,
        map_of(json!({ "name": "Empty", "steps": [] })),
        false,
    );
    let (o_fb_empty, _) = exec_step(
        &fallback,
        "runbook-run",
        json!({ "runbookId": empty_rb_id }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o_fb_empty.execute_port, "error");

    let (o_fb_miss, _) = exec_step(
        &fallback,
        "runbook-run",
        json!({ "runbookId": Uuid::new_v4().to_string() }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o_fb_miss.execute_port, "error");

    // 3. ai-generate-text: validation errors, truncation, missing backend, live backend ok & err
    for bad in [
        json!({}),
        json!({ "prompt": "hi", "temperature": 2.5 }),
        json!({ "prompt": "hi", "temperature": "nan" }),
        json!({ "prompt": "hi", "max-output-tokens": 0 }),
        json!({ "prompt": "hi", "max-output-tokens": 99_999 }),
        json!({ "prompt": "hi", "max-steps": 99 }),
        json!({ "prompt": "hi", "output-schema": "not-json" }),
    ] {
        let (o, _) =
            exec_step(&live, "ai-generate-text", bad, &models, &project_id, 30_000).await?;
        assert_eq!(o.execute_port, "error");
    }

    // Missing backend -> error
    let (o_no_ai, _) = exec_step(
        &fallback,
        "ai-generate-text",
        json!({ "prompt": "Summarize" }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o_no_ai.execute_port, "error");

    // Oversized input (> MAX_WORKFLOW_AI_INPUT_CHARS) -> error
    let huge_ctx = "c".repeat(60_000);
    let (o_ai_huge, _) = exec_step(
        &live,
        "ai-generate-text",
        json!({
            "prompt": "Summarize incident",
            "context": huge_ctx,
        }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o_ai_huge.execute_port, "error");

    // Success with inline data-URI stripping, system-prompt, JSON object context, schema, toolbox
    let (o_ai_ok, _) = exec_step(
        &live,
        "ai-generate-text",
        json!({
            "prompt": "Summarize incident ![img](data:image/png;base64,iVBORw0KGgo=)",
            "system-prompt": "Be concise",
            "context": { "service": "checkout", "errorRate": 12.5 },
            "temperature": 0.4,
            "max-output-tokens": 512,
            "enable-observability-toolbox": true,
            "max-steps": 4,
            "output-schema": { "type": "object" }
        }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o_ai_ok.execute_port, "success");

    *ai_be.mode.lock() = 1;
    let (o_ai_err, _) = exec_step(
        &live,
        "ai-generate-text",
        json!({ "prompt": "Summarize" }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o_ai_err.execute_port, "error");

    Ok(())
}

// ============================================================================
// 5. OpenStack Propose Fix (`openstack_fix.rs`) & Record Files (`record_files.rs`)
// ============================================================================

#[derive(Debug)]
struct FakeOpenStackProposer {
    mode: Mutex<u8>,
}

#[async_trait]
impl OpenStackFixProposer for FakeOpenStackProposer {
    async fn propose(
        &self,
        _req: OpenStackFixProposalRequest,
    ) -> Result<OpenStackFixProposalOutcome, WorkflowError> {
        match *self.mode.lock() {
            0 => Ok(OpenStackFixProposalOutcome::Proposed {
                suggestion_id: Uuid::new_v4().to_string(),
                tier_name: "Safe".to_string(),
                was_already_waiting: false,
            }),
            1 => Ok(OpenStackFixProposalOutcome::Proposed {
                suggestion_id: Uuid::new_v4().to_string(),
                tier_name: "Riskier".to_string(),
                was_already_waiting: true,
            }),
            2 => Ok(OpenStackFixProposalOutcome::Refused(
                "Read-only".to_string(),
            )),
            _ => Err(WorkflowError::Internal("db down".to_string())),
        }
    }
}

#[tokio::test]
async fn openstack_propose_fix_and_record_files_cover_proposer_fallback_and_attachments(
) -> TestResult {
    let models = Arc::new(InMemoryBaseModelStore::default());
    let project_id = Uuid::new_v4().to_string();
    let cloud_id = Uuid::new_v4().to_string();
    let alert_id = Uuid::new_v4().to_string();

    models.seed_record(
        "OpenStackCloud",
        &project_id,
        &cloud_id,
        map_of(json!({ "name": "Prod OpenStack" })),
        false,
    );
    models.seed_record(
        "Alert",
        &project_id,
        &alert_id,
        map_of(json!({ "title": "Nova down", "openStackCloudId": cloud_id })),
        false,
    );

    // 1. Live proposer modes + bad project ID + bad UUIDs
    let prop = Arc::new(FakeOpenStackProposer {
        mode: Mutex::new(0),
    });
    let live = LiveIntegrationBackend::new()
        .with_openstack_fix_proposer(Arc::clone(&prop) as Arc<dyn OpenStackFixProposer>);

    for bad_arg in [
        json!({ "alert-id": "not-uuid", "command": "openstack server reboot vm-1" }),
        json!({ "incident-id": "not-uuid", "command": "openstack server reboot vm-1" }),
        json!({ "cloud-id": "not-uuid", "command": "openstack server reboot vm-1" }),
    ] {
        let (o, _) = exec_step(
            &live,
            "openstack-propose-fix",
            bad_arg,
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(o.execute_port, "error");
    }

    let (o_bad_proj, _) = exec_step(
        &live,
        "openstack-propose-fix",
        json!({ "cloud-id": cloud_id, "command": "openstack server reboot vm-1" }),
        &models,
        "not-a-uuid",
        30_000,
    )
    .await?;
    assert_eq!(o_bad_proj.execute_port, "error");

    for (mode, expected) in [(0u8, "success"), (1, "success"), (2, "error"), (3, "error")] {
        *prop.mode.lock() = mode;
        let (o, _) = exec_step(
            &live,
            "openstack-propose-fix",
            json!({ "alert-id": alert_id, "command": "openstack server reboot vm-1", "reason": "hung" }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(o.execute_port, expected);
    }

    // 2. Fallback in-memory proposer: validation, safe/riskier, duplicate waiting, 20/hr cap
    let fb = LiveIntegrationBackend::new();
    for bad in [
        json!({ "cloud-id": cloud_id }),
        json!({ "cloud-id": cloud_id, "command": "rm -rf /" }),
        json!({ "command": "openstack server reboot vm-1" }),
        json!({ "cloud-id": Uuid::new_v4().to_string(), "command": "openstack server reboot vm-1" }),
    ] {
        let (o, _) = exec_step(
            &fb,
            "openstack-propose-fix",
            bad,
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(o.execute_port, "error");
    }

    let (o1, _) = exec_step(
        &fb,
        "openstack-propose-fix",
        json!({ "cloud-id": cloud_id, "command": "openstack server reboot vm-1", "reason": "stuck" }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o1.execute_port, "success");
    // Same command again -> already-waiting dedup
    let (o2, _) = exec_step(
        &fb,
        "openstack-propose-fix",
        json!({ "cloud-id": cloud_id, "command": "openstack server reboot vm-1" }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o2.execute_port, "success");
    assert_eq!(o2.return_values["already-waiting"], json!(true));

    // 3. get-files-from-markdown & get-attachments-from-record
    let f1_id = Uuid::new_v4().to_string();
    let f2_id = Uuid::new_v4().to_string();
    let missing_file_id = Uuid::new_v4().to_string();
    let inc_id = Uuid::new_v4().to_string();
    let priv_inc_id = Uuid::new_v4().to_string();
    let access_tok = "tok_abc123XYZ0987654321";

    models.seed_record(
        "File",
        &project_id,
        &f1_id,
        map_of(json!({ "name": "graph.png", "fileType": "image/png", "accessToken": access_tok, "file": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=" })),
        false,
    );
    models.seed_record(
        "File",
        &project_id,
        &f2_id,
        map_of(json!({ "name": "dump.txt", "fileType": "text/plain", "file": "aGVsbG8=" })),
        false,
    );
    models.seed_record(
        "Incident",
        &project_id,
        &inc_id,
        map_of(json!({
            "description": format!("![a](/file/image/access-token/{access_tok}) ![b](/file/image/{f2_id}) [c](/file/{missing_file_id})"),
            "customFields": { "notes": format!("dup ![a](/file/image/access-token/{access_tok})") },
            "attachments": [f1_id, { "_id": f2_id }, missing_file_id]
        })),
        false,
    );
    models.seed_record(
        "Incident",
        &project_id,
        &priv_inc_id,
        map_of(json!({ "description": "secret" })),
        true,
    );

    for cid in ["get-files-from-markdown", "get-attachments-from-record"] {
        // BadData validation errors
        assert!(exec_step(&fb, cid, json!({}), &models, &project_id, 30_000)
            .await
            .is_err());
        assert!(exec_step(
            &fb,
            cid,
            json!({ "recordType": "NotATable", "recordId": inc_id }),
            &models,
            &project_id,
            30_000
        )
        .await
        .is_err());
        assert!(exec_step(
            &fb,
            cid,
            json!({ "recordType": "Incident" }),
            &models,
            &project_id,
            30_000
        )
        .await
        .is_err());
        assert!(exec_step(
            &fb,
            cid,
            json!({ "recordType": "Incident", "recordId": null }),
            &models,
            &project_id,
            30_000
        )
        .await
        .is_err());
        assert!(exec_step(
            &fb,
            cid,
            json!({ "recordType": "Incident", "recordId": "" }),
            &models,
            &project_id,
            30_000
        )
        .await
        .is_err());

        // Error-port runtime errors: unresolved template, invalid UUID, long invalid UUID, private, missing
        for bad_id in [
            json!("{{trigger.id}}"),
            json!("not-a-uuid"),
            json!("x".repeat(90)),
            json!(priv_inc_id),
            json!(Uuid::new_v4().to_string()),
        ] {
            let (o, _) = exec_step(
                &fb,
                cid,
                json!({ "recordType": "Incident", "recordId": bad_id }),
                &models,
                &project_id,
                30_000,
            )
            .await?;
            assert_eq!(o.execute_port, "error");
        }

        // Success with object-wrapped recordId
        let (ok_out, _) = exec_step(
            &fb,
            cid,
            json!({ "recordType": "Incident", "recordId": { "_id": inc_id } }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(ok_out.execute_port, "success");
        let expected_count = if cid == "get-files-from-markdown" {
            1
        } else {
            2
        };
        assert_eq!(
            ok_out.return_values["count"],
            json!(expected_count),
            "{cid}"
        );
    }

    Ok(())
}

// ============================================================================
// 6. IRC Send Message (`irc.rs`)
// ============================================================================

#[derive(Debug)]
struct FailingIrcTls;

#[async_trait]
impl IrcTlsConnector for FailingIrcTls {
    async fn connect(
        &self,
        _server_name: &str,
        _tcp: TcpStream,
    ) -> std::io::Result<Box<dyn IrcAsyncStream>> {
        Err(std::io::Error::other("tls alert handshake_failure"))
    }
}

#[derive(Debug)]
struct SlowIrcTls;

#[async_trait]
impl IrcTlsConnector for SlowIrcTls {
    async fn connect(
        &self,
        _server_name: &str,
        _tcp: TcpStream,
    ) -> std::io::Result<Box<dyn IrcAsyncStream>> {
        tokio::time::sleep(Duration::from_secs(30)).await;
        Err(std::io::Error::other("late"))
    }
}

/// An IRC server for one connection: it answers what `script` answers to a line, and a PING.
async fn spawn_scripted_irc(
    script: fn(String) -> Vec<&'static str>,
) -> Result<u16, std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let (rh, mut wh) = tokio::io::split(stream);
            let mut reader = BufReader::new(rh);
            let mut line = String::new();
            while let Ok(n) = reader.read_line(&mut line).await {
                if n == 0 {
                    break;
                }
                let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
                if let Some(token) = trimmed.strip_prefix("PING ") {
                    let pong = format!(":srv PONG srv {token}\r\n");
                    let _ = wh.write_all(pong.as_bytes()).await;
                }
                let replies = script(trimmed.clone());
                for rep in replies {
                    if rep == "__CLOSE__" {
                        return;
                    }
                    let _ = wh.write_all(rep.as_bytes()).await;
                    let _ = wh.flush().await;
                }
                if trimmed.starts_with("QUIT") {
                    break;
                }
                line.clear();
            }
        }
    });
    Ok(port)
}

#[tokio::test]
async fn irc_send_message_covers_settings_tls_nick_collision_sasl_join_and_error_paths(
) -> TestResult {
    let models = Arc::new(InMemoryBaseModelStore::default());
    let project_id = Uuid::new_v4().to_string();
    let backend = LiveIntegrationBackend::new().with_smtp_ssrf_policy(local_ssrf_policy());

    // parse_irc_settings validation errors
    for bad_args in [
        json!({ "server": "", "channel": "#ops", "text": "hi" }),
        json!({ "server": "irc://irc.example.org", "channel": "#ops", "text": "hi" }),
        json!({ "server": "a".repeat(260), "channel": "#ops", "text": "hi" }),
        json!({ "server": "irc.example.org/path", "channel": "#ops", "text": "hi" }),
        json!({ "server": "irc.example.org:6697", "channel": "#ops", "text": "hi" }),
        json!({ "server": "irc.example.org", "channel": "", "text": "hi" }),
        json!({ "server": "irc.example.org", "channel": "#", "text": "hi" }),
        json!({ "server": "irc.example.org", "channel": "#bad chan", "text": "hi" }),
        json!({ "server": "irc.example.org", "channel": format!("#{}", "c".repeat(70)), "text": "hi" }),
        json!({ "server": "irc.example.org", "channel": "#ops", "text": "   " }),
        json!({ "server": "irc.example.org", "channel": "#ops", "text": "hi", "port": 0 }),
        json!({ "server": "irc.example.org", "channel": "#ops", "text": "hi", "port": -5 }),
        json!({ "server": "irc.example.org", "channel": "#ops", "text": "hi", "port": "bad" }),
        json!({ "server": "irc.example.org", "channel": "#ops", "text": "hi", "port": true }),
        json!({ "server": "irc.example.org", "channel": "#ops", "text": "hi", "nickname": "1badnick" }),
        json!({ "server": "irc.example.org", "channel": "#ops", "text": "hi", "nickname": "n".repeat(35) }),
        json!({ "server": "irc.example.org", "channel": "#ops", "text": "hi", "channel-key": "bad key" }),
        json!({ "server": "irc.example.org", "channel": "#ops", "text": "hi", "server-password": "a\nb" }),
        json!({ "server": "irc.example.org", "channel": "#ops", "text": "hi", "sasl-username": "u\nb", "sasl-password": "p" }),
    ] {
        assert!(exec_step(
            &backend,
            "irc-send-message-to-channel",
            bad_args,
            &models,
            &project_id,
            30_000
        )
        .await
        .is_err());
    }

    // Remaining workflow time too short (< 5_000 ms)
    let (o_short, _) = exec_step(
        &backend,
        "irc-send-message-to-channel",
        json!({ "server": "127.0.0.1", "port": "6667", "disable-tls": true, "channel": "#ops", "text": "hi" }),
        &models,
        &project_id,
        3_000,
    )
    .await?;
    assert_eq!(
        o_short.execute_port_reason.as_deref(),
        Some("Not enough of the workflow's run time is left to send a message to IRC.")
    );

    // SSRF blocked address
    let strict = LiveIntegrationBackend::new().with_smtp_ssrf_policy(SsrfPolicy::default());
    let (o_ssrf, _) = exec_step(
        &strict,
        "irc-send-message-to-channel",
        json!({ "server": "127.0.0.1", "port": 6667, "disable-tls": true, "channel": "#ops", "text": "hi" }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o_ssrf.execute_port, "error");

    // A taken nickname, a channel key, a server password and a PING while it joins: delivered.
    let p_nick_ok = spawn_scripted_irc(|line| {
        if line.starts_with("USER ") {
            vec![":srv 433 * Bot :Nick in use\r\n"]
        } else if line == "NICK Bot_" {
            vec![":srv 001 Bot_ :Welcome\r\n"]
        } else if line == "JOIN #ops k123" {
            vec!["PING :jtok\r\n"]
        } else if line == "PONG :jtok" {
            vec![":Bot_ JOIN #ops\r\n"]
        } else {
            vec![]
        }
    })
    .await?;
    let (o_nick_ok, logs) = exec_step(
        &backend,
        "irc-send-message-to-channel",
        json!({
            "server": "127.0.0.1",
            "port": p_nick_ok,
            "disable-tls": "true",
            "nickname": "Bot",
            "channel": "#ops",
            "channel-key": "k123",
            "server-password": "pw",
            "text": "hello world"
        }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o_nick_ok.execute_port, "success");
    assert_eq!(
        logs,
        [
            format!("Connecting to the IRC server 127.0.0.1:{p_nick_ok} without TLS."),
            "The nickname \"Bot\" is taken. Trying \"Bot_\".".to_string(),
            "Registered with the IRC server as \"Bot_\".".to_string(),
            "Joined #ops.".to_string(),
            "Sent 1 line to #ops.".to_string(),
        ]
    );

    // What a server refuses, the author is told, `{server}` being its address.
    let nothing: fn(String) -> Vec<&'static str> = |_| vec![];
    for (script, extra_args, reason) in [
        (
            (|line: String| {
                if line.starts_with("CAP LS") {
                    vec![":srv CAP * LS :multi-prefix sasl=PLAIN,EXTERNAL\r\n"]
                } else if line.starts_with("CAP REQ") {
                    vec![":srv CAP * NAK :sasl\r\n"]
                } else {
                    vec![]
                }
            }) as fn(String) -> Vec<&'static str>,
            json!({ "sasl-username": "u", "sasl-password": "p" }),
            "The IRC server {server} refused to start SASL.",
        ),
        (
            |line: String| {
                if line.starts_with("CAP LS") {
                    vec![":srv CAP * LS :sasl\r\n"]
                } else if line.starts_with("CAP REQ") {
                    vec![":srv CAP * ACK :sasl\r\n"]
                } else if line == "AUTHENTICATE PLAIN" {
                    vec!["AUTHENTICATE +\r\n"]
                } else if line.starts_with("AUTHENTICATE ") {
                    vec![":srv 904 * :SASL failed\r\n"]
                } else {
                    vec![]
                }
            },
            json!({ "sasl-username": "u", "sasl-password": "p" }),
            "SASL sign-in failed: SASL failed. Check SASL Username and SASL Password.",
        ),
        (
            |line: String| {
                if line.starts_with("USER ") {
                    vec!["ERROR :Banned\r\n"]
                } else {
                    vec![]
                }
            },
            json!({}),
            "The IRC server closed the connection: Banned.",
        ),
        (
            |line: String| {
                if line.starts_with("USER ") {
                    vec![":srv 464 * :Bad password\r\n"]
                } else {
                    vec![]
                }
            },
            json!({}),
            "The IRC server refused the connection: Bad password. It needs a password: fill in Server Password.",
        ),
        (
            |line: String| {
                if line.starts_with("USER ") {
                    vec!["__CLOSE__"]
                } else {
                    vec![]
                }
            },
            json!({}),
            "The IRC server {server} closed the connection without a word. If the port takes TLS connections (6697 usually does), turn off Disable TLS.",
        ),
        (
            |line: String| {
                if line.starts_with("USER ") {
                    vec![":srv 001 OneUptime :Welcome\r\n"]
                } else if line.starts_with("JOIN ") {
                    vec![":srv 475 OneUptime #ops :Bad key\r\n"]
                } else {
                    vec![]
                }
            },
            json!({}),
            "Could not join #ops: Bad key. Check Channel Key.",
        ),
        (
            |line: String| {
                if line.starts_with("USER ") {
                    vec![":srv 001 OneUptime :Welcome\r\n"]
                } else if line.starts_with("JOIN ") {
                    vec!["ERROR :Dropped\r\n"]
                } else {
                    vec![]
                }
            },
            json!({}),
            "The IRC server closed the connection: Dropped.",
        ),
        (
            |line: String| {
                if line.starts_with("USER ") {
                    vec![":srv 001 OneUptime :Welcome\r\n"]
                } else if line.starts_with("JOIN ") {
                    vec!["__CLOSE__"]
                } else {
                    vec![]
                }
            },
            json!({}),
            "The IRC server {server} closed the connection while joining #ops.",
        ),
        (
            |line: String| {
                if line.starts_with("USER ") {
                    vec![":srv 001 OneUptime :Welcome\r\n"]
                } else if line.starts_with("PRIVMSG ") {
                    vec![":srv 404 OneUptime #ops :Cannot send to channel\r\n"]
                } else {
                    vec![]
                }
            },
            json!({ "send-without-joining": true }),
            "Could not send to #ops: Cannot send to channel. The channel may take messages from its members only: turn off Send Without Joining.",
        ),
    ] {
        let port = spawn_scripted_irc(script).await?;
        let mut args = map_of(json!({
            "server": "127.0.0.1",
            "port": port,
            "disable-tls": true,
            "channel": "#ops",
            "text": "hi"
        }));
        if let Some(ext) = extra_args.as_object() {
            for (k, v) in ext {
                args.insert(k.clone(), v.clone());
            }
        }
        let (out, _) = exec_step(
            &backend,
            "irc-send-message-to-channel",
            Value::Object(args),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        let reason = reason.replace("{server}", &format!("127.0.0.1:{port}"));
        assert_eq!(out.execute_port, "error");
        assert_eq!(out.execute_port_reason, Some(reason));
    }

    // Every nickname is taken: the number in two of them is another one each time.
    let p_nick_fail = spawn_scripted_irc(|line| {
        if line.starts_with("USER ") || line.starts_with("NICK ") {
            vec![":srv 433 * Bot :Nick in use\r\n"]
        } else {
            vec![]
        }
    })
    .await?;
    let (o_nick_fail, _) = exec_step(
        &backend,
        "irc-send-message-to-channel",
        json!({ "server": "127.0.0.1", "port": p_nick_fail, "disable-tls": true, "nickname": "Bot", "channel": "#ops", "text": "hi" }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o_nick_fail.execute_port, "error");
    let reason = o_nick_fail.execute_port_reason.unwrap_or_default();
    assert!(
        reason.starts_with(
            "Every nickname tried is taken or refused on this IRC server: Bot, Bot_, Bot__, Bot"
        ),
        "{reason}"
    );

    // A TLS handshake that fails, and one that takes longer than the workflow has left.
    let p_tls = spawn_scripted_irc(nothing).await?;
    let tls_fail = LiveIntegrationBackend::new()
        .with_smtp_ssrf_policy(local_ssrf_policy())
        .with_irc_tls_connector(Arc::new(FailingIrcTls));
    let (o_tls_fail, _) = exec_step(
        &tls_fail,
        "irc-send-message-to-channel",
        json!({ "server": "127.0.0.1", "port": p_tls, "disable-tls": false, "channel": "#ops", "text": "hi" }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o_tls_fail.execute_port, "error");
    assert_eq!(
        o_tls_fail.execute_port_reason,
        Some(format!("Could not start TLS with the IRC server 127.0.0.1:{p_tls}: tls alert handshake_failure. Check Port: 6697 is the usual port for TLS, and 6667 for connections without it."))
    );

    let p_tls2 = spawn_scripted_irc(nothing).await?;
    let tls_slow = LiveIntegrationBackend::new()
        .with_smtp_ssrf_policy(local_ssrf_policy())
        .with_irc_tls_connector(Arc::new(SlowIrcTls));
    let (o_tls_to, _) = exec_step(
        &tls_slow,
        "irc-send-message-to-channel",
        json!({ "server": "127.0.0.1", "port": p_tls2, "disable-tls": false, "channel": "#ops", "text": "hi" }),
        &models,
        &project_id,
        7_300, // The step has 5,300 of them; with less than 5,000 it does not start.
    )
    .await?;
    assert_eq!(o_tls_to.execute_port, "error");
    assert_eq!(
        o_tls_to.execute_port_reason,
        Some(format!(
            "Timed out after 5 seconds while connecting to the IRC server 127.0.0.1:{p_tls2}."
        ))
    );

    Ok(())
}

// ============================================================================
// 7. Domain Steps Fallback, OpenStack Tiers/Rate-Limit, & Record File Formats
// ============================================================================

#[tokio::test]
async fn domain_steps_fallback_openstack_tiers_and_record_file_formats() -> TestResult {
    let models = Arc::new(InMemoryBaseModelStore::default());
    let project_id = Uuid::new_v4().to_string();
    let fb = LiveIntegrationBackend::new();

    // --- 7a. Fallback paging steps (`domain_steps.rs` lines 530-850) ---
    let u1 = Uuid::new_v4().to_string();
    let team_ok = Uuid::new_v4().to_string();
    let team_empty = Uuid::new_v4().to_string();
    let sched_ok = Uuid::new_v4().to_string();
    let sched_empty = Uuid::new_v4().to_string();
    let policy_ok = Uuid::new_v4().to_string();
    let policy_miss = Uuid::new_v4().to_string();
    let inc_id = Uuid::new_v4().to_string();
    let alert_id = Uuid::new_v4().to_string();
    let sev_id = Uuid::new_v4().to_string();

    models.seed_record(
        "User",
        &project_id,
        &u1,
        map_of(json!({ "email": "oncall@wf.test", "name": "Alice" })),
        false,
    );
    models.seed_record(
        "TeamMember",
        &project_id,
        &Uuid::new_v4().to_string(),
        map_of(json!({ "teamId": team_ok, "userId": u1 })),
        false,
    );
    models.seed_record(
        "OnCallDutyPolicyScheduleLayerUser",
        &project_id,
        &Uuid::new_v4().to_string(),
        map_of(json!({ "onCallDutyPolicyScheduleId": sched_ok, "userId": u1 })),
        false,
    );
    models.seed_record(
        "OnCallDutyPolicy",
        &project_id,
        &policy_ok,
        map_of(json!({ "name": "Primary Policy" })),
        false,
    );
    models.seed_record(
        "Incident",
        &project_id,
        &inc_id,
        map_of(json!({ "title": "API Outage" })),
        false,
    );
    models.seed_record(
        "Alert",
        &project_id,
        &alert_id,
        map_of(json!({ "title": "Disk Full" })),
        false,
    );

    // CreateAlert with severity + message; existing Incident (found & missing); existing Alert (found & missing)
    let (pu_create, _) = exec_step(
        &fb,
        "page-users",
        json!({
            "users": [u1],
            "about": "new-alert",
            "title": "High error rate",
            "message": "Check logs",
            "alert-severity": sev_id
        }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(pu_create.execute_port, "success");

    // Empty users -> error
    let (pu_none, _) = exec_step(
        &fb,
        "page-users",
        json!({ "users": [Uuid::new_v4().to_string()], "about": "incident", "incident-id": inc_id }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(pu_none.execute_port, "error");

    // Missing incident / missing alert -> error
    let (pu_miss_inc, _) = exec_step(
        &fb,
        "page-users",
        json!({ "users": [u1], "about": "incident", "incident-id": Uuid::new_v4().to_string() }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(pu_miss_inc.execute_port, "error");
    let (pu_miss_alert, _) = exec_step(
        &fb,
        "page-users",
        json!({ "users": [u1], "about": "alert", "alert-id": Uuid::new_v4().to_string() }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(pu_miss_alert.execute_port, "error");

    // Teams: populated (with alert-id + observers) & empty
    let (pt_ok, _) = exec_step(
        &fb,
        "page-team",
        json!({ "teams": [team_ok], "about": "alert", "alert-id": alert_id, "page-as": "observers" }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(pt_ok.execute_port, "success");
    let (pt_empty, _) = exec_step(
        &fb,
        "page-team",
        json!({ "teams": [team_empty], "about": "alert", "alert-id": alert_id }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(pt_empty.execute_port, "error");

    // On-call schedules: populated & empty
    let (ps_ok, _) = exec_step(
        &fb,
        "page-on-call",
        json!({ "on-call-schedules": [sched_ok], "about": "incident", "incident-id": inc_id }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(ps_ok.execute_port, "success");
    let (ps_empty, _) = exec_step(
        &fb,
        "page-on-call",
        json!({ "on-call-schedules": [sched_empty], "about": "incident", "incident-id": inc_id }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(ps_empty.execute_port, "error");

    // On-call policies: populated (with incident + alert) & missing
    let (pp_ok, _) = exec_step(
        &fb,
        "page-on-call-policy",
        json!({ "on-call-policies": [policy_ok], "about": "incident", "incident-id": inc_id }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(pp_ok.execute_port, "success");
    let (pp_alert, _) = exec_step(
        &fb,
        "page-on-call-policy",
        json!({ "on-call-policies": [policy_ok], "about": "alert", "alert-id": alert_id }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(pp_alert.execute_port, "success");
    let (pp_miss, _) = exec_step(
        &fb,
        "page-on-call-policy",
        json!({ "on-call-policies": [policy_miss], "about": "incident", "incident-id": inc_id }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(pp_miss.execute_port, "error");

    // --- 7b. OpenStack fallback: command tiers, rejections, cloud discovery, disabled cloud, 20/hr cap ---
    let cloud_id = Uuid::new_v4().to_string();
    let disabled_cloud_id = Uuid::new_v4().to_string();
    models.seed_record(
        "OpenStackCloud",
        &project_id,
        &cloud_id,
        map_of(json!({ "name": "Prod Cloud" })),
        false,
    );

    // Alert/Incident discovery (missing alert, missing incident, single cloud discovered via incident)
    for bad in [
        json!({ "alert-id": Uuid::new_v4().to_string(), "command": "openstack server start vm-1" }),
        json!({ "incident-id": Uuid::new_v4().to_string(), "command": "openstack server start vm-1" }),
        json!({ "cloud-id": cloud_id, "command": "openstack server start vm-1; whoami" }),
        json!({ "cloud-id": cloud_id, "command": "openstack server delete vm-1" }),
        json!({ "cloud-id": cloud_id, "command": "openstack flavor list extra" }),
    ] {
        let (o, _) = exec_step(
            &fb,
            "openstack-propose-fix",
            bad,
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(o.execute_port, "error");
    }

    // Single cloud auto-discovered from incident-id
    let (o_disc, _) = exec_step(
        &fb,
        "openstack-propose-fix",
        json!({ "incident-id": inc_id, "command": "openstack server reboot --hard vm-1" }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o_disc.execute_port, "success");
    assert_eq!(o_disc.return_values["tier"], json!("Riskier"));

    // Second cloud (ReadOnly) -> ambiguous auto-discovery AND explicit ReadOnly refusal
    models.seed_record(
        "OpenStackCloud",
        &project_id,
        &disabled_cloud_id,
        map_of(json!({ "name": "Locked Cloud", "aiRemediationMode": "ReadOnly" })),
        false,
    );
    let (o_ambig, _) = exec_step(
        &fb,
        "openstack-propose-fix",
        json!({ "alert-id": alert_id, "command": "openstack server start vm-2" }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o_ambig.execute_port, "error");
    let (o_ro, _) = exec_step(
        &fb,
        "openstack-propose-fix",
        json!({ "cloud-id": disabled_cloud_id, "command": "openstack server start vm-2" }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o_ro.execute_port, "error");

    // Exercise additional command tiers + hit the 20/hr rate limit cap
    let commands = [
        "openstack compute service set --disable h1 nova-compute",
        "openstack volume service set --disable h1 cinder-volume",
        "openstack network agent set --disable a1",
        "openstack server start vm-a",
        "openstack server unpause vm-b",
        "openstack server resume vm-c",
        "openstack server stop vm-d",
        "openstack server pause vm-e",
        "openstack server suspend vm-f",
        "openstack server shelve vm-g",
        "openstack server migrate vm-h",
        "openstack server live-migrate vm-i h2",
        "openstack server evacuate vm-j",
        "openstack host evacuate h3",
        "openstack port set --disable p1",
        "openstack router set --disable r1",
        "openstack loadbalancer failover lb1",
        "openstack server reboot vm-k",
        "openstack server reboot vm-l",
    ];
    for cmd in commands {
        let (o, _) = exec_step(
            &fb,
            "openstack-propose-fix",
            json!({ "cloud-id": cloud_id, "command": cmd }),
            &models,
            &project_id,
            30_000,
        )
        .await?;
        assert_eq!(o.execute_port, "success", "{cmd}");
    }
    // 21st proposal in the same hour -> refused by hourly cap!
    let (o_cap, _) = exec_step(
        &fb,
        "openstack-propose-fix",
        json!({ "cloud-id": cloud_id, "command": "openstack server reboot vm-over-cap" }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(o_cap.execute_port, "error");

    // --- 7c. Record files magic-byte formats, bad PDF, oversized, and >20 files cap ---
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let mut attachment_ids: Vec<Value> = Vec::new();
    let sample_files: &[(&str, &str, Vec<u8>)] = &[
        ("a.jpg", "image/jpg", vec![0xFF, 0xD8, 0xFF, 0xE0]),
        ("b.gif", "image/gif", b"GIF89a\x01\x00".to_vec()),
        ("c.webp", "image/webp", b"RIFF\x00\x00\x00\x00WEBP".to_vec()),
        ("d.bmp", "image/x-ms-bmp", b"BM\x00\x00".to_vec()),
        ("e.tiff", "image/tiff", b"II*\x00\x08\x00".to_vec()),
        ("f.ico", "image/ico", vec![0x00, 0x00, 0x01, 0x00]),
        ("g.avif", "image/avif", b"\x00\x00\x00\x1cftypavif".to_vec()),
        ("h.pdf", "application/pdf", b"%PDF-1.7\n".to_vec()),
        ("bad.pdf", "application/pdf", b"not-a-pdf".to_vec()),
        ("empty.png", "image/png", Vec::new()),
        ("disallowed.exe", "application/x-msdownload", b"MZ".to_vec()),
    ];
    for (name, mime, bytes) in sample_files {
        let fid = Uuid::new_v4().to_string();
        models.seed_record(
            "File",
            &project_id,
            &fid,
            map_of(json!({ "name": name, "fileType": mime, "file": b64(bytes) })),
            false,
        );
        attachment_ids.push(json!(fid));
    }
    // Add 15 more valid text files so total valid exceeds 20 -> triggers TooMany!
    for i in 0..15 {
        let fid = Uuid::new_v4().to_string();
        models.seed_record(
            "File",
            &project_id,
            &fid,
            map_of(json!({ "name": format!("extra-{i}.txt"), "fileType": "text/plain", "file": b64(b"ok") })),
            false,
        );
        attachment_ids.push(json!(fid));
    }
    let rich_inc_id = Uuid::new_v4().to_string();
    models.seed_record(
        "Incident",
        &project_id,
        &rich_inc_id,
        map_of(json!({ "attachments": attachment_ids })),
        false,
    );
    let (att_out, _) = exec_step(
        &fb,
        "get-attachments-from-record",
        json!({ "recordType": "Incident", "recordId": rich_inc_id }),
        &models,
        &project_id,
        30_000,
    )
    .await?;
    assert_eq!(att_out.execute_port, "success");
    assert_eq!(att_out.return_values["count"], json!(20));
    assert!(att_out
        .return_values
        .get("leftOut")
        .and_then(JsValue::as_array)
        .is_some_and(|arr| !arr.is_empty()));

    Ok(())
}
