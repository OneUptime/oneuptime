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
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::watch;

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
    /// Lifecycle phase (`"starting"`, `"registering"`, `"running"`, `"stopping"`).
    pub phase: String,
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
}

#[derive(Debug)]
struct InnerHealth {
    agent: String,
    started_at: DateTime<Utc>,
    ready: bool,
    healthy: bool,
    phase: String,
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
        }
    }
}

fn json_response(status: StatusCode, body: &Value, head_only: bool) -> Response {
    let serialized = body.to_string();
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
    let value = serde_json::to_value(&snap).unwrap_or_default();
    json_response(status, &value, head_only)
}

async fn handle_status(method: Method, State(state): State<Arc<HealthState>>) -> Response {
    let head_only = match check_get_or_head(&method) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let snap = state.snapshot();
    let value = serde_json::to_value(&snap).unwrap_or_default();
    json_response(StatusCode::OK, &value, head_only)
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

/// Starts the local health HTTP server bound to `addr`, stopping cleanly when
/// `shutdown` transitions to `true`. Returns the actual bound address and join handle.
pub async fn start_health_server(
    addr: SocketAddr,
    state: Arc<HealthState>,
    mut shutdown: watch::Receiver<bool>,
) -> std::io::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind(addr).await?;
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
        let addr: SocketAddr = "127.0.0.1:0".parse()?;
        let (bound, handle) = start_health_server(addr, state, rx).await?;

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
        let addr: SocketAddr = "127.0.0.1:0".parse()?;
        let (_, handle) =
            start_health_server(addr, Arc::new(HealthState::new("test-agent")), rx).await?;
        tokio::time::timeout(std::time::Duration::from_secs(5), handle).await??;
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
}
