//! Shared local health HTTP server for `oneuptime-agent`.
//!
//! Serves all probe and inspection endpoints across every migrated agent:
//! - `GET|HEAD /livez` and `/status/live`: liveness (`200 {"status":"alive"}`)
//! - `GET|HEAD /healthz` and `/`: readiness + collector/export diagnostics (`200`/`503`)
//! - `GET|HEAD /status/ready`: readiness (`200 {"status":"ready"}` / `503 {"status":"starting"}`)
//! - `GET|HEAD /status`: full JSON diagnostic snapshot (never exposes credentials)
//! - `GET|HEAD /scrape-targets`: Prometheus `http_sd` JSON target groups (`200`)

use axum::extract::State;
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::Router;
use chrono::{DateTime, Utc};
use ou_runtime::listen::listen;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::watch;

pub use crate::ai_agent::status::{AiAgentStatus, ClusterStatus};

/// Prometheus `http_sd` scrape target group returned by `/scrape-targets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrapeTargetGroup {
    /// List of `host:port` targets.
    pub targets: Vec<String>,
    /// Labels applied to all targets in the group.
    pub labels: BTreeMap<String, String>,
}

/// Per-collector health summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectorHealth {
    /// State string (e.g., `"running"`, `"stopped"`, `"error"`).
    pub state: String,
    /// Last error message, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Timestamp of last update.
    pub updated_at: DateTime<Utc>,
}

/// Cost engine identity surfaced on `/healthz` for `troubleshoot.sh`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostEngineHealth {
    /// Engine kind (`"Kubecost"` or `"OpenCost"`).
    pub engine: String,
    /// Discovered Kubernetes service (`"<namespace>/<service>"` or `""`).
    pub service: String,
    /// Whether the bundled OpenCost is unused because an existing engine was selected.
    pub bundled_engine_unused: bool,
    /// Pricing source label.
    pub pricing_source: String,
    /// Pricing provider label.
    pub pricing_provider: String,
}

/// The Prometheus that the memory peaks come from, on `/healthz`. `troubleshoot.sh` reads
/// `origin`, which stays first, and `note`, which stays before `cluster`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostPrometheusHealth {
    /// `"bundled"`, `"engine"`, or `"configured"`.
    pub origin: String,
    /// Where its address was found.
    pub source: String,
    /// The scrape job whose series are read.
    pub cadvisor_job: String,
    /// What somebody who looks at it should know.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// What only this cluster's series have, where it holds several clusters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cluster: Option<CostPrometheusCluster>,
}

/// A label of a Prometheus and its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostPrometheusCluster {
    /// The label that holds a cluster's name.
    pub label: String,
    /// The name of this cluster.
    pub value: String,
}

/// Kubecost billing-reconciliation state (`windowsToReadAgain` then `windowsCorrected` for `troubleshoot.sh`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostCorrectionsHealth {
    /// Number of previously shipped windows scheduled for later billing reconciliation reads.
    pub windows_to_read_again: usize,
    /// Total windows re-shipped after billing reconciliation changed their cost.
    pub windows_corrected: u64,
    /// Most recent correction read/ship error, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_correction_error: Option<String>,
}

/// Snapshot serialized by `/status` and `/healthz`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthSnapshot {
    /// Agent identifier / binary label.
    pub agent: String,
    /// Whether overall health is OK (`200`) or degraded (`503`).
    pub healthy: bool,
    /// `"ok"` or `"degraded"`.
    pub status: String,
    /// Whether the agent finished startup initialization.
    pub ready: bool,
    /// Lifecycle phase (`"starting"`, `"running"`, `"stopping"`; an AI agent's `"misconfigured"`,
    /// `"registering"`, `"connected"`).
    pub phase: String,
    /// Resolved cost engine base URL (`k8s-cost`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_engine_url: Option<String>,
    /// Resolved cost engine details (`k8s-cost`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_engine: Option<CostEngineHealth>,
    /// Resolved cost engine price metrics URL (`k8s-cost`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_engine_metrics_url: Option<String>,
    /// Diagnostic error when engine price metrics could not be located (`k8s-cost`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_engine_metrics_error: Option<String>,
    /// Resolved Prometheus URL for memory peaks (`k8s-cost`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_prometheus_url: Option<String>,
    /// Prometheus origin metadata (`k8s-cost`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_prometheus: Option<CostPrometheusHealth>,
    /// Diagnostic error when Prometheus could not be located (`k8s-cost`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_prometheus_error: Option<String>,
    /// Billing reconciliation tracking (`k8s-cost`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_corrections: Option<CostCorrectionsHealth>,
    /// Registered AI agent ID (never the secret key).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Active log stream count (for `k8s-logs`).
    pub active_streams: usize,
    /// Last OTLP export error, if any.
    pub last_export_error: Option<String>,
    /// Last cost poll error, if any.
    pub last_poll_error: Option<String>,
    /// Last cost ship error, if any.
    pub last_ship_error: Option<String>,
    /// Number of completed cost windows.
    pub windows_completed: u64,
    /// Number of AI jobs run.
    pub jobs_run: u64,
    /// Currently running AI job ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running_job_id: Option<String>,
    /// True if server lacks the AI agent API (404/405/HTML).
    pub api_missing: bool,
    /// Human-readable degradation reasons.
    pub reasons: Vec<String>,
    /// Process uptime in seconds.
    pub uptime_seconds: u64,
    /// Per-collector statuses.
    pub collectors: BTreeMap<String, CollectorHealth>,
    /// What an AI agent says of itself besides.
    #[serde(flatten)]
    pub ai_agent: Option<AiAgentStatus>,
}

#[derive(Debug)]
struct InnerHealth {
    agent: String,
    started_at: DateTime<Utc>,
    ready: bool,
    healthy: bool,
    phase: String,
    cost_engine_url: Option<String>,
    cost_engine: Option<CostEngineHealth>,
    cost_engine_metrics_url: Option<String>,
    cost_engine_metrics_error: Option<String>,
    cost_prometheus_url: Option<String>,
    cost_prometheus: Option<CostPrometheusHealth>,
    cost_prometheus_error: Option<String>,
    cost_corrections: Option<CostCorrectionsHealth>,
    agent_id: Option<String>,
    active_streams: usize,
    last_export_error: Option<String>,
    last_poll_error: Option<String>,
    last_ship_error: Option<String>,
    windows_completed: u64,
    jobs_run: u64,
    running_job_id: Option<String>,
    api_missing: bool,
    reasons: Vec<String>,
    collectors: BTreeMap<String, CollectorHealth>,
    scrape_targets: Vec<ScrapeTargetGroup>,
    ai_agent: Option<AiAgentStatus>,
}

/// Thread-safe health and diagnostics state shared by collectors and the HTTP server.
#[derive(Debug)]
pub struct HealthState {
    inner: RwLock<InnerHealth>,
}

impl HealthState {
    /// Creates a new `HealthState` marked healthy and starting.
    pub fn new(agent: impl Into<String>) -> Self {
        Self {
            inner: RwLock::new(InnerHealth {
                agent: agent.into(),
                started_at: Utc::now(),
                ready: false,
                healthy: true,
                phase: "starting".to_string(),
                cost_engine_url: None,
                cost_engine: None,
                cost_engine_metrics_url: None,
                cost_engine_metrics_error: None,
                cost_prometheus_url: None,
                cost_prometheus: None,
                cost_prometheus_error: None,
                cost_corrections: None,
                agent_id: None,
                active_streams: 0,
                last_export_error: None,
                last_poll_error: None,
                last_ship_error: None,
                windows_completed: 0,
                jobs_run: 0,
                running_job_id: None,
                api_missing: false,
                reasons: Vec::new(),
                collectors: BTreeMap::new(),
                scrape_targets: Vec::new(),
                ai_agent: None,
            }),
        }
    }

    /// Marks the agent ready (or starting).
    pub fn set_ready(&self, ready: bool) {
        let mut guard = self.inner.write();
        guard.ready = ready;
        if ready && guard.phase == "starting" {
            guard.phase = "running".to_string();
        }
    }

    /// Returns whether the agent is ready.
    pub fn is_ready(&self) -> bool {
        self.inner.read().ready
    }

    /// Sets the lifecycle phase label.
    pub fn set_phase(&self, phase: impl Into<String>) {
        self.inner.write().phase = phase.into();
    }

    /// Updates overall health flag and degradation reasons.
    pub fn set_health(&self, healthy: bool, reasons: Vec<String>) {
        let mut guard = self.inner.write();
        guard.healthy = healthy;
        guard.reasons = reasons;
    }

    /// Records the registered AI agent ID (never stores the agent key).
    pub fn set_agent_id(&self, agent_id: Option<String>) {
        self.inner.write().agent_id = agent_id;
    }

    /// Updates active log stream count.
    pub fn set_active_streams(&self, count: usize) {
        self.inner.write().active_streams = count;
    }

    /// Updates last OTLP export error.
    pub fn set_last_export_error(&self, err: Option<String>) {
        self.inner.write().last_export_error = err;
    }

    /// Updates cost poller/shipper telemetry fields.
    pub fn set_cost_status(
        &self,
        last_poll_error: Option<String>,
        last_ship_error: Option<String>,
        windows_completed: u64,
    ) {
        let mut guard = self.inner.write();
        guard.last_poll_error = last_poll_error;
        guard.last_ship_error = last_ship_error;
        guard.windows_completed = windows_completed;
    }

    /// Updates discovered/active cost engine URL and metadata for `/healthz`.
    pub fn set_cost_engine(&self, url: Option<String>, engine: Option<CostEngineHealth>) {
        let mut guard = self.inner.write();
        guard.cost_engine_url = url;
        guard.cost_engine = engine;
    }

    /// Updates discovered cost engine price-metrics URL or error for `/healthz`.
    pub fn set_cost_engine_metrics(&self, url: Option<String>, error: Option<String>) {
        let mut guard = self.inner.write();
        guard.cost_engine_metrics_url = url;
        guard.cost_engine_metrics_error = error;
    }

    /// Updates Prometheus URL/origin/error used for per-container memory peaks.
    pub fn set_cost_prometheus(
        &self,
        url: Option<String>,
        info: Option<CostPrometheusHealth>,
        error: Option<String>,
    ) {
        let mut guard = self.inner.write();
        guard.cost_prometheus_url = url;
        guard.cost_prometheus = info;
        guard.cost_prometheus_error = error;
    }

    /// Updates Kubecost billing-reconciliation summary for `/healthz`.
    pub fn set_cost_corrections(&self, corrections: Option<CostCorrectionsHealth>) {
        self.inner.write().cost_corrections = corrections;
    }

    /// Updates AI job execution counters.
    pub fn set_running_job(&self, job_id: Option<String>) {
        let mut guard = self.inner.write();
        if job_id.is_none() && guard.running_job_id.is_some() {
            guard.jobs_run += 1;
        }
        guard.running_job_id = job_id;
    }

    /// Marks whether OneUptime lacked the AI agent API.
    pub fn set_api_missing(&self, missing: bool) {
        self.inner.write().api_missing = missing;
    }

    /// Changes what is said of the AI agent.
    pub(crate) fn note_ai_agent(&self, note: impl FnOnce(&mut AiAgentStatus)) {
        note(self.inner.write().ai_agent.get_or_insert_default());
    }

    /// Updates a collector's individual status entry.
    pub fn set_collector_status(
        &self,
        name: impl Into<String>,
        state: impl Into<String>,
        last_error: Option<String>,
    ) {
        self.inner.write().collectors.insert(
            name.into(),
            CollectorHealth {
                state: state.into(),
                last_error,
                updated_at: Utc::now(),
            },
        );
    }

    /// Replaces the Prometheus `http_sd` scrape target groups.
    pub fn set_scrape_targets(&self, targets: Vec<ScrapeTargetGroup>) {
        self.inner.write().scrape_targets = targets;
    }

    /// Returns a cloned copy of the current scrape target groups.
    pub fn scrape_targets(&self) -> Vec<ScrapeTargetGroup> {
        self.inner.read().scrape_targets.clone()
    }

    /// Produces a JSON-serializable snapshot of current health state.
    pub fn snapshot(&self) -> HealthSnapshot {
        let guard = self.inner.read();
        let uptime_seconds = u64::try_from(
            Utc::now()
                .signed_duration_since(guard.started_at)
                .num_seconds()
                .max(0),
        )
        .unwrap_or(0);
        HealthSnapshot {
            agent: guard.agent.clone(),
            healthy: guard.healthy,
            status: if guard.healthy { "ok" } else { "degraded" }.to_string(),
            ready: guard.ready,
            phase: guard.phase.clone(),
            cost_engine_url: guard.cost_engine_url.clone(),
            cost_engine: guard.cost_engine.clone(),
            cost_engine_metrics_url: guard.cost_engine_metrics_url.clone(),
            cost_engine_metrics_error: guard.cost_engine_metrics_error.clone(),
            cost_prometheus_url: guard.cost_prometheus_url.clone(),
            cost_prometheus: guard.cost_prometheus.clone(),
            cost_prometheus_error: guard.cost_prometheus_error.clone(),
            cost_corrections: guard.cost_corrections.clone(),
            agent_id: guard.agent_id.clone(),
            active_streams: guard.active_streams,
            last_export_error: guard.last_export_error.clone(),
            last_poll_error: guard.last_poll_error.clone(),
            last_ship_error: guard.last_ship_error.clone(),
            windows_completed: guard.windows_completed,
            jobs_run: guard.jobs_run,
            running_job_id: guard.running_job_id.clone(),
            api_missing: guard.api_missing,
            reasons: guard.reasons.clone(),
            uptime_seconds,
            collectors: guard.collectors.clone(),
            ai_agent: guard.ai_agent.clone(),
        }
    }
}

fn raw_json_response(status: StatusCode, serialized: String, head_only: bool) -> Response {
    let mut resp = if head_only {
        (status, "").into_response()
    } else {
        (status, serialized).into_response()
    };
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn json_response(status: StatusCode, body: &Value, head_only: bool) -> Response {
    raw_json_response(status, body.to_string(), head_only)
}

fn check_get_or_head(method: &Method) -> Result<bool, Response> {
    if *method == Method::GET {
        Ok(false)
    } else if *method == Method::HEAD {
        Ok(true)
    } else {
        let mut resp = StatusCode::METHOD_NOT_ALLOWED.into_response();
        resp.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        Err(resp)
    }
}

async fn handle_livez(method: Method) -> Response {
    let head_only = match check_get_or_head(&method) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    json_response(StatusCode::OK, &json!({ "status": "alive" }), head_only)
}

async fn handle_ready(method: Method, State(state): State<Arc<HealthState>>) -> Response {
    let head_only = match check_get_or_head(&method) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let ready = state.is_ready();
    let status = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    json_response(
        status,
        &json!({ "status": if ready { "ready" } else { "starting" } }),
        head_only,
    )
}

async fn handle_healthz(method: Method, State(state): State<Arc<HealthState>>) -> Response {
    let head_only = match check_get_or_head(&method) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let snap = state.snapshot();
    let status = if snap.healthy {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let serialized = serde_json::to_string(&snap).unwrap_or_else(|_| "{}".to_string());
    raw_json_response(status, serialized, head_only)
}

async fn handle_status(method: Method, State(state): State<Arc<HealthState>>) -> Response {
    let head_only = match check_get_or_head(&method) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let snap = state.snapshot();
    let serialized = serde_json::to_string(&snap).unwrap_or_else(|_| "{}".to_string());
    raw_json_response(StatusCode::OK, serialized, head_only)
}

async fn handle_scrape_targets(method: Method, State(state): State<Arc<HealthState>>) -> Response {
    let head_only = match check_get_or_head(&method) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let targets = state.scrape_targets();
    let value = serde_json::to_value(&targets).unwrap_or_default();
    json_response(StatusCode::OK, &value, head_only)
}

/// Builds the Axum router serving all agent health and status routes.
pub fn health_router(state: Arc<HealthState>) -> Router {
    Router::new()
        .route("/", any(handle_healthz))
        .route("/healthz", any(handle_healthz))
        .route("/livez", any(handle_livez))
        .route("/status/live", any(handle_livez))
        .route("/status/ready", any(handle_ready))
        .route("/status", any(handle_status))
        .route("/scrape-targets", any(handle_scrape_targets))
        .with_state(state)
}

/// Starts the local health HTTP server on `port` of `host` ([`listen`]), stopping cleanly when
/// `shutdown` transitions to `true`. Returns the actual bound address and join handle.
pub async fn start_health_server(
    host: &str,
    port: u16,
    state: Arc<HealthState>,
    mut shutdown: watch::Receiver<bool>,
) -> std::io::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = listen(host, port).await?;
    let local_addr = listener.local_addr()?;
    let router = health_router(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                if !*shutdown.borrow() {
                    let _ = shutdown.changed().await;
                }
            })
            .await;
    });
    Ok((local_addr, handle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::joined;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn call_route(
        app: &Router,
        method: Method,
        uri: &str,
    ) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .body(Body::empty())?;
        let resp = app.clone().oneshot(req).await?;
        let status = resp.status();
        let bytes = resp.into_body().collect().await?.to_bytes();
        Ok((status, String::from_utf8(bytes.to_vec())?))
    }

    #[test]
    fn only_an_ai_agent_says_whether_it_is_registered() -> Result<(), serde_json::Error> {
        let health = HealthState::new("oneuptime-agent");
        let status = serde_json::to_value(health.snapshot())?;
        assert_eq!(status.get("registered"), None, "{status}");
        health.note_ai_agent(|agent| agent.note_error("OneUptime does not answer."));
        let status = serde_json::to_value(health.snapshot())?;
        assert_eq!(status["registered"], false, "{status}");
        assert_eq!(status["lastError"], "OneUptime does not answer.");
        assert!(status["lastErrorAt"].is_string(), "{status}");
        assert_eq!(status["phase"], "starting", "{status}");
        Ok(())
    }

    #[tokio::test]
    async fn health_router_serves_all_endpoints_and_methods(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let state = Arc::new(HealthState::new("oneuptime-agent"));
        let app = health_router(state.clone());

        let (st, body) = call_route(&app, Method::GET, "/livez").await?;
        assert_eq!(st, StatusCode::OK);
        assert!(body.contains("alive"));

        let (st, body) = call_route(&app, Method::HEAD, "/status/live").await?;
        assert_eq!(st, StatusCode::OK);
        assert!(body.is_empty());

        // Not ready yet -> 503
        let (st, body) = call_route(&app, Method::GET, "/status/ready").await?;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
        assert!(body.contains("starting"));

        // Ready -> 200
        state.set_ready(true);
        state.set_agent_id(Some("agent-1".to_string()));
        state.set_active_streams(3);
        state.set_last_export_error(Some("temp err".to_string()));
        state.set_cost_status(None, None, 4);
        state.set_running_job(Some("job-1".to_string()));
        state.set_running_job(None);
        state.set_api_missing(false);
        state.set_phase("running");
        state.set_collector_status("host", "running", None);
        state.set_scrape_targets(vec![ScrapeTargetGroup {
            targets: vec!["opencost:9003".to_string()],
            labels: BTreeMap::from([("job".to_string(), "cost".to_string())]),
        }]);

        let (st, body) = call_route(&app, Method::GET, "/status/ready").await?;
        assert_eq!(st, StatusCode::OK);
        assert!(body.contains("ready"));

        let (st, body) = call_route(&app, Method::GET, "/status").await?;
        assert_eq!(st, StatusCode::OK);
        assert!(body.contains("\"agentId\":\"agent-1\""));
        assert!(body.contains("\"jobsRun\":1"));
        assert!(body.contains("\"activeStreams\":3"));

        let (st, body) = call_route(&app, Method::GET, "/scrape-targets").await?;
        assert_eq!(st, StatusCode::OK);
        assert!(body.contains("opencost:9003"));

        // Degraded health -> /healthz returns 503, /status still 200
        state.set_health(false, vec!["cost engine down".to_string()]);
        let (st, body) = call_route(&app, Method::GET, "/healthz").await?;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
        assert!(body.contains("degraded"));
        assert!(body.contains("cost engine down"));

        let (st, _) = call_route(&app, Method::POST, "/status/live").await?;
        assert_eq!(st, StatusCode::METHOD_NOT_ALLOWED);
        Ok(())
    }

    #[tokio::test]
    async fn start_health_server_binds_and_shuts_down() -> Result<(), Box<dyn std::error::Error>> {
        let state = Arc::new(HealthState::new("test-agent"));
        state.set_ready(true);
        let (tx, rx) = watch::channel(false);
        let (bound, handle) = start_health_server("127.0.0.1", 0, state, rx).await?;

        let resp = reqwest::get(format!("http://{bound}/livez")).await?;
        assert_eq!(resp.status(), StatusCode::OK);

        let _ = tx.send(true);
        joined(handle).await?;
        Ok(())
    }

    #[tokio::test]
    async fn start_health_server_stops_at_once_when_shutdown_was_already_requested(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_tx, rx) = watch::channel(true);
        let state = Arc::new(HealthState::new("test-agent"));
        let (_, handle) = start_health_server("127.0.0.1", 0, state, rx).await?;
        tokio::time::timeout(std::time::Duration::from_secs(5), handle).await??;
        Ok(())
    }

    #[tokio::test]
    async fn without_a_setting_the_port_answers_over_ipv4_and_over_ipv6(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use crate::config::{default_health_host_for_collectors, CollectorKind};
        let mut loopbacks = vec!["127.0.0.1"];
        if std::net::TcpListener::bind("[::1]:0").is_ok() {
            loopbacks.push("[::1]");
        } else {
            eprintln!("not asked over IPv6: this host has none");
        }
        for kind in [
            CollectorKind::K8sLogs,
            CollectorKind::K8sCost,
            CollectorKind::K8sAi,
        ] {
            let state = Arc::new(HealthState::new("test-agent"));
            let (stop, stopped) = watch::channel(false);
            let host = default_health_host_for_collectors(&[kind]);
            let (bound, handle) = start_health_server(host, 0, state, stopped).await?;
            for loopback in &loopbacks {
                let url = format!("http://{loopback}:{}/livez", bound.port());
                let answer = reqwest::get(&url).await?;
                assert_eq!(answer.status(), StatusCode::OK, "{url} of {kind:?}");
            }
            stop.send(true)?;
            joined(handle).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn every_route_rejects_methods_other_than_get_and_head(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = health_router(Arc::new(HealthState::new("test-agent")));
        for uri in [
            "/",
            "/healthz",
            "/livez",
            "/status/live",
            "/status/ready",
            "/status",
            "/scrape-targets",
        ] {
            let req = Request::builder()
                .method(Method::POST)
                .uri(uri)
                .body(Body::empty())?;
            let resp = app.clone().oneshot(req).await?;
            assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED, "{uri}");
            assert_eq!(
                resp.headers().get(header::ALLOW),
                Some(&HeaderValue::from_static("GET, HEAD")),
                "{uri}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn healthy_agent_answers_ok_on_root_and_healthz() -> Result<(), Box<dyn std::error::Error>>
    {
        let app = health_router(Arc::new(HealthState::new("test-agent")));
        for uri in ["/", "/healthz"] {
            let (st, body) = call_route(&app, Method::GET, uri).await?;
            assert_eq!(st, StatusCode::OK, "{uri}");
            assert!(body.contains("\"status\":\"ok\""), "{uri}: {body}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn json_bodies_are_compact_and_uncacheable() -> Result<(), Box<dyn std::error::Error>> {
        let resp = json_response(StatusCode::OK, &json!({ "a": [1, 2], "b": "x" }), false);
        assert_eq!(
            resp.headers().get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static("no-store"))
        );
        let bytes = resp.into_body().collect().await?.to_bytes();
        assert_eq!(&bytes[..], br#"{"a":[1,2],"b":"x"}"#);
        Ok(())
    }

    #[tokio::test]
    async fn healthz_preserves_cost_field_order_for_troubleshoot_sh(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let state = Arc::new(HealthState::new("oneuptime-agent"));
        state.set_cost_engine(
            Some("http://kubecost.kubecost.svc.cluster.local:9090".to_string()),
            Some(CostEngineHealth {
                engine: "Kubecost".to_string(),
                service: "kubecost/kubecost-cost-analyzer".to_string(),
                bundled_engine_unused: true,
                pricing_source: "cloud".to_string(),
                pricing_provider: "aws".to_string(),
            }),
        );
        state.set_cost_engine_metrics(
            Some("http://kubecost.kubecost.svc.cluster.local:9003/metrics".to_string()),
            None,
        );
        state.set_cost_prometheus(
            Some("http://prometheus.oneuptime.svc.cluster.local:9090".to_string()),
            Some(CostPrometheusHealth {
                origin: "bundled".to_string(),
                source: "the chart's own Prometheus".to_string(),
                cadvisor_job: "kubelet".to_string(),
                note: Some("reading memory peaks from bundled Prometheus".to_string()),
                cluster: Some(CostPrometheusCluster {
                    label: "cluster_id".to_string(),
                    value: "prod".to_string(),
                }),
            }),
            None,
        );
        state.set_cost_corrections(Some(CostCorrectionsHealth {
            windows_to_read_again: 3,
            windows_corrected: 1,
            last_correction_error: None,
        }));
        let app = health_router(state);
        let (st, body) = call_route(&app, Method::GET, "/healthz").await?;
        assert_eq!(st, StatusCode::OK);
        // Exact prefix order required by troubleshoot.sh sed expressions
        assert!(
            body.contains(r#""costPrometheus":{"origin":"bundled""#),
            "costPrometheus must place origin first: {body}"
        );
        // Nothing that is in braces of its own may stand before the note.
        let (_, prometheus) = body.split_once(r#""costPrometheus":{"#).unwrap_or_default();
        let (before_note, _) = prometheus.split_once(r#""note":""#).unwrap_or_default();
        assert!(before_note.contains("cadvisorJob"), "{body}");
        assert!(!before_note.contains('}'), "{body}");
        assert!(
            body.contains(r#""costCorrections":{"windowsToReadAgain":3,"windowsCorrected":1}"#),
            "costCorrections must place windowsToReadAgain before windowsCorrected: {body}"
        );
        assert!(
            body.contains(r#""costEngineUrl":"http://kubecost.kubecost.svc.cluster.local:9090""#)
        );
        assert!(body.contains(r#""service":"kubecost/kubecost-cost-analyzer""#));
        assert!(body.contains(
            r#""costEngineMetricsUrl":"http://kubecost.kubecost.svc.cluster.local:9003/metrics""#
        ));
        Ok(())
    }
}
