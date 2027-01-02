//! Core HTTP/process runtime primitives for OneUptime Rust services:
//! - `StartupGate` (503 HTML/JSON gate until all routes and dependencies are mounted)
//! - `/status`, `/status/live`, `/status/ready`, `/health`, `/ready`, `/app-name`, `/version`
//! - The process's log ([`init_tracing`], [`log_lines`]) and graceful shutdown drain coordination
//! - OneUptime's metrics about itself ([`app_metrics`]), in Prometheus's text format and sent over
//!   OTLP, with the requests telemetry arrives by ([`ingest_metrics`])
//! - A log level raised for a while from the Admin Dashboard ([`log_level`])
//! - What the process prints, and the thread that does it for a server ([`printing`])
//! - What the process does when its own code panics ([`faults`])
//! - How many files and connections it may have open at once ([`open_files`])
//! - Opening the port a program answers on, over IPv4 and IPv6 ([`listen`])
//! - The limits of a process that the server starts for one task ([`helper_process`])
//! - How much of one kind of work it does at a time, shared fairly among probes or projects
//!   ([`keyed_limiter`])
//! - Long work that lets others have their turn on its thread ([`turns`])
//! - A step that is done again until it works ([`again`])
//! - The first line of every program's `main` ([`start_program`])

pub mod again;
pub mod answer_memory;
pub mod app_metrics;
pub mod faults;
pub mod fleet_logs;
pub mod helper_process;
pub mod hidden_values;
pub mod ingest_metrics;
pub mod job_failures;
pub mod job_places;
pub mod job_time;
pub mod keyed_limiter;
pub mod listen;
pub mod log_level;
mod log_lines;
pub mod on_their_way;
pub mod open_files;
pub mod own_telemetry;
pub mod printing;
pub mod requests;
pub mod shared_memory;
mod start;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod turns;

use app_metrics::{database, health, http};
use axum::{
    body::HttpBody as _,
    extract::{MatchedPath, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use parking_lot::{Mutex, RwLock};
use printing::Printer;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
pub use start::{choose_tls_cryptography, help_or_version, start_program};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tracing::field::{Field, Visit};
use tracing::level_filters::LevelFilter;
use tracing::Instrument as _;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::fmt::writer::BoxMakeWriter;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::Registry;

/// Current lifecycle phase of a service's `StartupGate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum GateState {
    /// Service is still initializing dependencies or mounting routes.
    Starting {
        /// Human-readable component being awaited (e.g. `"postgres"`, `"routes"`).
        waiting_for: String,
    },
    /// Service is fully initialized and accepting traffic.
    Open,
    /// Service received a shutdown signal and is draining.
    ShuttingDown,
}

/// Thread-safe startup gate matching `packages/Common/Server/Utils/StartupGate.ts`.
#[derive(Debug, Clone)]
pub struct StartupGate {
    product_name: Arc<String>,
    state: Arc<RwLock<GateState>>,
    shutdown_tx: Arc<watch::Sender<bool>>,
}

impl StartupGate {
    /// Creates a new `StartupGate` initially closed while awaiting `waiting_for`.
    pub fn new(product_name: impl Into<String>, waiting_for: impl Into<String>) -> Self {
        let (shutdown_tx, _rx) = watch::channel(false);
        Self {
            product_name: Arc::new(product_name.into()),
            state: Arc::new(RwLock::new(GateState::Starting {
                waiting_for: waiting_for.into(),
            })),
            shutdown_tx: Arc::new(shutdown_tx),
        }
    }

    /// Updates the dependency label while still starting.
    pub fn set_waiting_for(&self, waiting_for: impl Into<String>) {
        let mut guard = self.state.write();
        if matches!(*guard, GateState::Starting { .. }) {
            *guard = GateState::Starting {
                waiting_for: waiting_for.into(),
            };
        }
    }

    /// Opens the gate so all routes begin serving traffic.
    pub fn open(&self) {
        *self.state.write() = GateState::Open;
    }

    /// Transitions the gate into graceful shutdown (readiness immediately returns 503)
    /// and wakes all tasks awaiting [`Self::wait_for_shutdown`].
    pub fn begin_shutdown(&self) {
        *self.state.write() = GateState::ShuttingDown;
        let _ = self.shutdown_tx.send(true);
    }

    /// Returns a snapshot of the current gate state.
    pub fn state(&self) -> GateState {
        self.state.read().clone()
    }

    /// Returns `true` iff the gate is open.
    pub fn is_open(&self) -> bool {
        matches!(*self.state.read(), GateState::Open)
    }

    /// Returns `true` iff [`Self::begin_shutdown`] has been called.
    pub fn is_shutting_down(&self) -> bool {
        matches!(*self.state.read(), GateState::ShuttingDown)
    }

    /// Resolves immediately if shutdown has already begun, or awaits
    /// [`Self::begin_shutdown`] without polling.
    pub async fn wait_for_shutdown(&self) {
        let mut rx = self.shutdown_tx.subscribe();
        if *rx.borrow_and_update() || self.is_shutting_down() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() || self.is_shutting_down() {
                return;
            }
        }
    }

    /// Product display name used in user-facing 503 messages.
    pub fn product_name(&self) -> &str {
        self.product_name.as_str()
    }
}

/// Callback type for synchronous liveness/readiness checks.
pub type HealthCheckFn = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// What a server that is ready goes on without: a sentence for each, for anybody to read.
pub type GoesOnWithoutFn = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

/// What `/status/ready` answers of a server that is not ready, while it has more to say than the
/// reason its check gives: the whole answer.
pub type NotReadyAnswerFn = Arc<dyn Fn() -> Option<Value> + Send + Sync>;

/// Process metadata, startup gate, health checks, and Prometheus counters.
#[derive(Clone)]
pub struct RuntimeState {
    app_name: Arc<String>,
    version: Arc<String>,
    commit: Arc<String>,
    gate: StartupGate,
    started_at: Instant,
    http_requests_total: Arc<AtomicU64>,
    live_check: HealthCheckFn,
    ready_check: HealthCheckFn,
    goes_on_without: GoesOnWithoutFn,
    not_ready_answer: NotReadyAnswerFn,
}

impl std::fmt::Debug for RuntimeState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeState")
            .field("app_name", &self.app_name)
            .field("version", &self.version)
            .field("commit", &self.commit)
            .field("gate", &self.gate.state())
            .finish()
    }
}

impl RuntimeState {
    /// Creates a new `RuntimeState` with default OK liveness and readiness checks.
    pub fn new(
        app_name: impl Into<String>,
        product_name: impl Into<String>,
        version: impl Into<String>,
        commit: impl Into<String>,
    ) -> Self {
        Self {
            app_name: Arc::new(app_name.into()),
            version: Arc::new(version.into()),
            commit: Arc::new(commit.into()),
            gate: StartupGate::new(product_name, "startup"),
            started_at: Instant::now(),
            http_requests_total: Arc::new(AtomicU64::new(0)),
            live_check: Arc::new(|| Ok(())),
            ready_check: Arc::new(|| Ok(())),
            goes_on_without: Arc::new(Vec::new),
            not_ready_answer: Arc::new(|| None),
        }
    }

    /// Installs a custom readiness check callback.
    pub fn with_ready_check(mut self, check: HealthCheckFn) -> Self {
        self.ready_check = check;
        self
    }

    /// Has `/status/ready` say what the server goes on without.
    pub fn with_goes_on_without(mut self, goes_on_without: GoesOnWithoutFn) -> Self {
        self.goes_on_without = goes_on_without;
        self
    }

    /// Has `/status/ready` answer this while the server is not ready.
    pub fn with_not_ready_answer(mut self, answer: NotReadyAnswerFn) -> Self {
        self.not_ready_answer = answer;
        self
    }

    /// Returns a handle to the `StartupGate`.
    pub fn gate(&self) -> &StartupGate {
        &self.gate
    }

    /// Increments the HTTP request counter (used by metrics middleware).
    pub fn record_request(&self) {
        self.http_requests_total.fetch_add(1, Ordering::Relaxed);
    }

    /// Renders Prometheus text exposition metrics.
    pub fn render_prometheus_metrics(&self) -> String {
        self.format_prometheus_metrics(read_process_rss_bytes())
    }

    /// Renders Prometheus text exposition metrics without
    /// blocking the Tokio runtime thread on `/proc/self/status` I/O (`#14409`).
    pub async fn render_prometheus_metrics_async(&self) -> String {
        let rss_bytes = read_process_rss_bytes_async().await;
        self.format_prometheus_metrics(rss_bytes)
    }

    fn format_prometheus_metrics(&self, rss_bytes: u64) -> String {
        let ready_val = u8::from(self.gate.is_open() && (self.ready_check)().is_ok());
        let requests = self.http_requests_total.load(Ordering::Relaxed);
        let uptime_secs = self.started_at.elapsed().as_secs_f64();
        format!(
            "# HELP oneuptime_up Process liveness gauge (1 = up).\n\
             # TYPE oneuptime_up gauge\n\
             oneuptime_up{{app=\"{app}\"}} 1\n\
             # HELP oneuptime_ready Process readiness gauge (1 = ready).\n\
             # TYPE oneuptime_ready gauge\n\
             oneuptime_ready{{app=\"{app}\"}} {ready_val}\n\
             # HELP oneuptime_http_requests_total Total HTTP requests handled.\n\
             # TYPE oneuptime_http_requests_total counter\n\
             oneuptime_http_requests_total{{app=\"{app}\"}} {requests}\n\
             # HELP oneuptime_uptime_seconds Process uptime in seconds.\n\
             # TYPE oneuptime_uptime_seconds gauge\n\
             oneuptime_uptime_seconds{{app=\"{app}\"}} {uptime_secs:.3}\n\
             # HELP oneuptime_process_rss_bytes Resident set size in bytes.\n\
             # TYPE oneuptime_process_rss_bytes gauge\n\
             oneuptime_process_rss_bytes{{app=\"{app}\"}} {rss_bytes}\n\
             {recorded}",
            app = self.app_name,
            recorded = app_metrics::prometheus_text()
        )
    }
}

/// Reads current process resident set size (VmRSS) in bytes on Linux, or 0 if unavailable.
pub fn read_process_rss_bytes() -> u64 {
    parse_vm_rss_bytes(&std::fs::read_to_string("/proc/self/status").unwrap_or_default())
}

/// Asynchronously reads current process resident set size (VmRSS) in bytes on Linux,
/// avoiding blocking filesystem I/O on async executor threads (`#14409`).
pub async fn read_process_rss_bytes_async() -> u64 {
    let text = tokio::fs::read_to_string("/proc/self/status")
        .await
        .unwrap_or_default();
    parse_vm_rss_bytes(&text)
}

/// Parses `VmRSS:` in KiB from Linux `/proc/self/status` text into bytes.
pub fn parse_vm_rss_bytes(status_text: &str) -> u64 {
    status_text
        .lines()
        .filter_map(|line| line.strip_prefix("VmRSS:"))
        .filter_map(|rest| rest.split_whitespace().next())
        .filter_map(|kib_str| kib_str.parse::<u64>().ok())
        .next()
        .map_or(0, |kib| kib.saturating_mul(1024))
}

fn escape_html(input: &str) -> String {
    ou_config::escape::escape_html(input)
}

fn no_store_response(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn retry_after_503(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
    no_store_response(resp)
}

/// `{"status":"ok"}`: what each status check answers when it holds.
fn ok_answer() -> Response {
    no_store_response((StatusCode::OK, Json(json!({ "status": "ok" }))).into_response())
}

/// What a server that is ready answers: that it is, and in `degraded` what it goes on `without`.
fn ready_with(without: Vec<String>) -> Response {
    if without.is_empty() {
        return ok_answer();
    }
    let answer = Json(json!({ "status": "ok", "degraded": without }));
    no_store_response((StatusCode::OK, answer).into_response())
}

/// `/status`, counted in `status.check.success` (Node's StatusAPI).
async fn status_ok() -> Response {
    app_metrics::health::CHECK_SUCCESS.add(1.0, &[]);
    ok_answer()
}

/// `/status/live`, counted in `status.live.success` or `status.live.failed`.
async fn status_live(State(state): State<RuntimeState>) -> Response {
    match (state.live_check)() {
        Ok(()) => {
            app_metrics::health::LIVE_SUCCESS.add(1.0, &[]);
            ok_answer()
        }
        Err(reason) => {
            app_metrics::health::LIVE_FAILED.add(1.0, &[]);
            no_store_response(
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "status": "error", "error": reason })),
                )
                    .into_response(),
            )
        }
    }
}

/// `/status/ready`, counted in `status.ready.success`, or in `status.ready.failed` whatever
/// kept it from being ready: still starting, shutting down, or a datastore not answering.
async fn status_ready(State(state): State<RuntimeState>) -> Response {
    let answer = ready_answer(&state);
    if answer.status() == StatusCode::OK {
        app_metrics::health::READY_SUCCESS.add(1.0, &[]);
    } else {
        app_metrics::health::READY_FAILED.add(1.0, &[]);
    }
    answer
}

fn ready_answer(state: &RuntimeState) -> Response {
    match state.gate.state() {
        GateState::Starting { waiting_for } => retry_after_503(
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "error": format!("{} is starting. Please try again in a few seconds.", state.gate.product_name()),
                    "waitingFor": waiting_for,
                })),
            )
                .into_response(),
        ),
        GateState::ShuttingDown => retry_after_503(
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "error": format!("{} is shutting down.", state.gate.product_name()),
                    "waitingFor": "shutdown",
                })),
            )
                .into_response(),
        ),
        GateState::Open => match (state.ready_check)() {
            Ok(()) => ready_with((state.goes_on_without)()),
            Err(reason) => retry_after_503(
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json((state.not_ready_answer)().unwrap_or_else(|| {
                        json!({
                            "error": reason,
                            "waitingFor": "dependencies",
                        })
                    })),
                )
                    .into_response(),
            ),
        },
    }
}

async fn app_name_handler(State(state): State<RuntimeState>) -> Response {
    no_store_response(
        (
            StatusCode::OK,
            Json(json!({ "app": state.app_name.as_str() })),
        )
            .into_response(),
    )
}

async fn version_handler(State(state): State<RuntimeState>) -> Response {
    no_store_response(
        (
            StatusCode::OK,
            Json(json!({
                "version": state.version.as_str(),
                "commit": state.commit.as_str(),
            })),
        )
            .into_response(),
    )
}

/// Axum middleware that blocks non-probe traffic with `503 Service Unavailable`
/// while the gate is starting or shutting down (until `StartupGate::open()` is
/// called, and again once `StartupGate::begin_shutdown()` is called).
pub async fn startup_gate_middleware(
    State(state): State<RuntimeState>,
    req: Request,
    next: Next,
) -> Response {
    state.record_request();
    let is_shutting_down = match state.gate.state() {
        GateState::Open => return next.run(req).await,
        GateState::Starting { .. } => false,
        GateState::ShuttingDown => true,
    };

    let status_phrase = if is_shutting_down {
        "is shutting down"
    } else {
        "is starting"
    };

    let wants_html = matches!(*req.method(), Method::GET | Method::HEAD)
        && req
            .headers()
            .get(header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|accept| accept.contains("text/html"));

    if wants_html {
        let escaped_name = escape_html(state.gate.product_name());
        // `no-referrer`: the address may hold the key of an emailed link, and the browser would
        // name it where it asks for the icon, to the ingress that logs a request nobody answers.
        let html = format!(
            "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"referrer\" content=\"no-referrer\"><meta http-equiv=\"refresh\" content=\"5\"><title>{name} {status_phrase}</title></head><body><h1>{name} {status_phrase}</h1><p>Please try again in a few seconds.</p></body></html>",
            name = escaped_name
        );
        let mut resp = (StatusCode::SERVICE_UNAVAILABLE, html).into_response();
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        retry_after_503(resp)
    } else {
        retry_after_503(
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "error": format!(
                        "{} {status_phrase}. Please try again in a few seconds.",
                        state.gate.product_name()
                    )
                })),
            )
                .into_response(),
        )
    }
}

/// A route's pattern as Express wrote it, as the metrics name it: `:id` where axum writes
/// `{id}`, and `*` for a wildcard (`{*rest}`).
pub fn express_route_pattern(pattern: &str) -> String {
    let mut route = String::with_capacity(pattern.len());
    let mut rest = pattern;
    while let Some(open) = rest.find('{') {
        route.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            route.push_str(&rest[open..]);
            return route;
        };
        let name = &after[..close];
        if name.starts_with('*') {
            route.push('*');
        } else {
            route.push(':');
            route.push_str(name);
        }
        rest = &after[close + 1..];
    }
    route.push_str(rest);
    route
}

/// A body's size as its `Content-Length` says, else as the body knows it exactly; `0` when
/// neither says.
fn body_bytes(headers: &HeaderMap, exact: Option<u64>) -> u64 {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .or(exact)
        .unwrap_or(0)
}

/// The route a request is counted under in the HTTP metrics: the pattern of the route matched
/// by the last router it passed through that [`http_metrics_middleware`] layers. A server may
/// hand requests on unrouted to a router of its own (the routes `ou-app` mounts once it has
/// booted, the pages `ou-home` serves), whose routing the router they came in through never
/// sees: layered too, that router notes here the route it matched, as Express's `req.route`
/// named it when the answer was sent.
#[derive(Clone, Default)]
struct NotedRoute(Arc<Mutex<Option<String>>>);

impl NotedRoute {
    /// Notes the route `request` matched in the router it is in now, if it matched one.
    fn note(&self, request: &Request) {
        if let Some(path) = request.extensions().get::<MatchedPath>() {
            *self.0.lock() = Some(express_route_pattern(path.as_str()));
        }
    }

    /// The route noted last, or [`app_metrics::http::UNMATCHED_ROUTE`] when no router matched.
    fn route(&self) -> String {
        self.0
            .lock()
            .clone()
            .unwrap_or_else(|| app_metrics::http::UNMATCHED_ROUTE.to_string())
    }
}

/// Says that no route took `request`, though one has its path: that one does not take its method.
/// The HTTP metrics count it as [`app_metrics::http::UNMATCHED_ROUTE`].
pub fn note_that_no_route_took(request: &Request) {
    if let Some(noted) = request.extensions().get::<NotedRoute>() {
        *noted.0.lock() = None;
    }
}

/// One request being answered, for the HTTP metrics: counted as active from its start, and
/// counted once when it is answered, or when it is dropped unanswered.
struct AnsweringRequest {
    method: &'static str,
    route: NotedRoute,
    started: Instant,
    request_bytes: u64,
    finished: bool,
}

impl AnsweringRequest {
    fn start(method: &'static str, route: NotedRoute, request_bytes: u64) -> Self {
        app_metrics::http::SERVER_ACTIVE_REQUESTS.add(1.0, &[("http.request.method", method)]);
        Self {
            method,
            route,
            started: Instant::now(),
            request_bytes,
            finished: false,
        }
    }

    fn finish(&mut self, status_code: u16, response_bytes: u64) {
        if self.finished {
            return;
        }
        self.finished = true;
        let duration_ms = self.started.elapsed().as_secs_f64() * 1000.0;
        let code = status_code.to_string();
        let class = http::status_class(status_code);
        let method = self.method;
        let route = self.route.route();
        let route = route.as_str();
        let answered = [
            ("http.request.method", method),
            ("http.route", route),
            ("http.response.status_code", code.as_str()),
            ("status_class", class.as_str()),
        ];
        http::SERVER_REQUEST_COUNT.add(1.0, &answered);
        http::SERVER_REQUEST_DURATION.record(duration_ms, &answered);
        http::SERVER_ACTIVE_REQUESTS.add(-1.0, &[("http.request.method", method)]);
        if self.request_bytes > 0 {
            http::SERVER_REQUEST_BODY_SIZE.record(
                self.request_bytes as f64,
                &[("http.request.method", method), ("http.route", route)],
            );
        }
        if response_bytes > 0 {
            http::SERVER_RESPONSE_BODY_SIZE.record(
                response_bytes as f64,
                &[
                    ("http.request.method", method),
                    ("http.route", route),
                    ("status_class", class.as_str()),
                ],
            );
        }
    }
}

impl Drop for AnsweringRequest {
    /// A request whose client went away before it was answered: status `0`, class
    /// `unknown`, rather than a success it never was.
    fn drop(&mut self) {
        self.finish(0, 0);
    }
}

/// Records each request a server answers in the HTTP metrics of the Monitor OneUptime page
/// (Node's `HttpMetricsMiddleware`): how many, how long each took to answer, how many are
/// being answered now, and the size of each request's and answer's body. Attributes stay a
/// few values: the method ([`app_metrics::http::OTHER_METHOD`] for one that is not HTTP's), the
/// route's pattern ([`app_metrics::http::UNMATCHED_ROUTE`] when no route took the request, never
/// the address itself), the status code and its class.
///
/// Layer a router that a server hands requests on to unrouted with it too: a request counted
/// where it came in is not counted again there, and is counted under the route that router
/// matched ([`NotedRoute`]).
pub async fn http_metrics_middleware(mut request: Request, next: Next) -> Response {
    if let Some(noted) = request.extensions().get::<NotedRoute>().cloned() {
        noted.note(&request);
        return next.run(request).await;
    }
    let noted = NotedRoute::default();
    noted.note(&request);
    request.extensions_mut().insert(noted.clone());
    let method = http::known_method(request.method().as_str());
    let span_name = if method == http::OTHER_METHOD {
        "HTTP"
    } else {
        method
    };
    let request_bytes = body_bytes(request.headers(), request.body().size_hint().exact());
    let server_span = if own_telemetry::own_telemetry_collector().traces_enabled() {
        let path = request.uri().path();
        let is_self_telemetry = request
            .headers()
            .get(own_telemetry::SELF_TELEMETRY_HEADER)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
        if !is_self_telemetry && own_telemetry::should_trace_incoming_request(method, path) {
            let parent = request
                .headers()
                .get("traceparent")
                .and_then(|v| v.to_str().ok())
                .and_then(own_telemetry::parse_traceparent);
            let is_ingest = own_telemetry::is_ingest_request_path(path);
            let parent_trace = parent
                .as_ref()
                .map(|p| p.trace_id.as_str())
                .unwrap_or_default();
            let parent_span = parent
                .as_ref()
                .map(|p| p.parent_span_id.as_str())
                .unwrap_or_default();
            let parent_sampled = parent.as_ref().is_none_or(|p| p.sampled);
            Some(tracing::info_span!(
                target: "ou_runtime::http",
                "http.server.request",
                "otel.span_kind" = "server",
                "otel.name" = span_name,
                "otel.is_ingest" = is_ingest,
                "otel.parent_trace_id" = parent_trace,
                "otel.parent_span_id" = parent_span,
                "otel.parent_sampled" = parent_sampled,
                "http.request.method" = method,
                "http.route" = tracing::field::Empty,
                "http.response.status_code" = tracing::field::Empty,
                "otel.status_error" = tracing::field::Empty,
                "otel.ended" = tracing::field::Empty,
            ))
        } else {
            None
        }
    } else {
        None
    };
    let mut answering = AnsweringRequest::start(method, noted.clone(), request_bytes);
    let response = match server_span.as_ref() {
        Some(span) => next.run(request).instrument(span.clone()).await,
        None => next.run(request).await,
    };
    let status = response.status().as_u16();
    if let Some(span) = server_span {
        let route = noted.route();
        if route != http::UNMATCHED_ROUTE {
            let full_name = format!("{span_name} {route}");
            span.record("otel.name", full_name.as_str());
            span.record("http.route", route.as_str());
        }
        span.record("http.response.status_code", i64::from(status));
        // An answer that is no failure says so, whatever was logged on the way to it.
        let failure = if status >= 500 {
            format!("HTTP {status}")
        } else {
            String::new()
        };
        span.record("otel.status_error", failure.as_str());
        span.record("otel.ended", true);
    }
    if status >= 400
        && response
            .extensions()
            .get::<health::RecordedFault>()
            .is_none()
    {
        if let Some((class, error_type)) = health::fault_for_http_status(status) {
            health::record_fault(class, error_type);
        }
    }
    let response_bytes = body_bytes(response.headers(), response.body().size_hint().exact());
    answering.finish(status, response_bytes);
    response
}

/// Builds the system/probe router (`/status`, `/status/live`, `/status/ready`,
/// `/health`, `/ready`, `/app-name`, `/version` and `/api/...` aliases), merged with an
/// application router guarded by `StartupGate`. It serves no metrics: whoever reaches this port
/// is on the internet (#17174). Every request either answers
/// is recorded in the HTTP metrics ([`http_metrics_middleware`]); a router `app_routes` hands
/// requests on to unrouted is layered with it too, so they are counted under the route that
/// router matched. Each is worked on to its end, whatever its client does, and answered 500
/// when its handler panics ([`requests::work_to_the_end`]).
pub fn build_runtime_router(state: RuntimeState, app_routes: Router) -> Router {
    let probes = Router::new()
        .route("/status", get(status_ok))
        .route("/status/live", get(status_live))
        .route("/status/ready", get(status_ready))
        .route("/health", get(status_live))
        .route("/ready", get(status_ready))
        .route("/app-name", get(app_name_handler))
        .route("/version", get(version_handler))
        .route("/api/status", get(status_ok))
        .route("/api/status/live", get(status_live))
        .route("/api/status/ready", get(status_ready))
        .route("/api/app-name", get(app_name_handler))
        .route("/api/version", get(version_handler))
        .with_state(state.clone());

    let guarded_app = app_routes.layer(middleware::from_fn_with_state(
        state,
        startup_gate_middleware,
    ));

    probes
        .merge(guarded_app)
        .layer(middleware::from_fn(requests::work_to_the_end))
        .layer(middleware::from_fn(http_metrics_middleware))
}

/// Graceful shutdown coordinator notifying subscribers and running drain callbacks.
#[derive(Debug)]
pub struct ShutdownController {
    tx: watch::Sender<bool>,
    rx: watch::Receiver<bool>,
}

impl ShutdownController {
    /// Creates a new `ShutdownController`.
    pub fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self { tx, rx }
    }

    /// Triggers shutdown and flips the provided `StartupGate` to `ShuttingDown`.
    pub fn trigger(&self, gate: &StartupGate) {
        gate.begin_shutdown();
        let _ = self.tx.send(true);
    }

    /// Subscribes to shutdown notifications.
    pub fn subscribe(&self) -> ShutdownSignal {
        ShutdownSignal {
            rx: self.rx.clone(),
        }
    }
}

impl Default for ShutdownController {
    fn default() -> Self {
        Self::new()
    }
}

/// Receiver handle resolved when graceful shutdown begins.
#[derive(Debug, Clone)]
pub struct ShutdownSignal {
    rx: watch::Receiver<bool>,
}

impl ShutdownSignal {
    /// Waits until shutdown is triggered.
    pub async fn wait(mut self) {
        if *self.rx.borrow() {
            return;
        }
        let _ = self.rx.changed().await;
    }
}

/// Tracks the remaining wall-clock budget across sequential shutdown tiers
/// (HTTP drain -> worker job drain -> buffer flushes -> datastore close) (`#14396`).
#[derive(Debug, Clone, Copy)]
pub struct GracefulShutdownBudget {
    started_at: Instant,
    total: Duration,
}

impl GracefulShutdownBudget {
    /// Begins a shutdown budget of `total` starting now.
    pub fn start(total: Duration) -> Self {
        Self {
            started_at: Instant::now(),
            total,
        }
    }

    /// Returns the total budget configured for shutdown.
    pub fn total(&self) -> Duration {
        self.total
    }

    /// Returns the time remaining before the total shutdown budget is exhausted.
    pub fn remaining(&self) -> Duration {
        self.total.saturating_sub(self.started_at.elapsed())
    }

    /// Returns the time available to the current shutdown tier while keeping
    /// `reserve` for subsequent tiers (capped by `tier_cap` when provided).
    pub fn tier_budget(&self, reserve: Duration, tier_cap: Option<Duration>) -> Duration {
        let available = self.remaining().saturating_sub(reserve);
        match tier_cap {
            Some(cap) => available.min(cap),
            None => available,
        }
    }
}

/// Where log lines are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogStream {
    /// Standard output: a server's logs.
    Stdout,
    /// Standard error: the logs of a command that prints its report on
    /// standard output, so the report stays readable by a program.
    Stderr,
}

/// How a process's log lines look, and where they go.
#[derive(Debug, Clone, Copy)]
pub struct LogOutput {
    /// The process's name in a JSON line (`service`), as its telemetry about itself names it.
    pub service: &'static str,
    /// One JSON object a line (`LOG_FORMAT=json`), not text.
    pub json: bool,
    /// Where they are written.
    pub stream: LogStream,
}

/// Sets up this process's logs at the level [`log_filter`] gives for its `RUST_LOG` and
/// `LOG_LEVEL`. A `LOG_LEVEL` it cannot use is logged as a warning once the logs are set up, as
/// Node logs it at boot.
pub fn init_tracing(output: LogOutput) {
    let rust_log = std::env::var("RUST_LOG").ok();
    let log_level = std::env::var("LOG_LEVEL").ok();
    let (directives, warning) = log_filter_directives(rust_log.as_deref(), log_level.as_deref());
    init_tracing_with_collector(output, &directives, None);
    if let Some(warning) = warning {
        tracing::warn!("{warning}");
    }
}

/// Sets up this process's logs once, printed as `output` says ([`log_lines`]), letting through
/// what the `EnvFilter` `directives` do - and, while a raise holds, more
/// ([`log_level::apply_raised_log_level`]): they are filtered through the process's
/// [`log_level::LogLevelSwitch`]. A line with the field `operator_notice` is let through
/// too, unless nothing is. A separate per-layer filtered [`sqlx_slow_query_layer`]
/// counts `sqlx::query` slow-statement warnings in `db.client.slow_query.count` even when
/// `LOG_LEVEL` hides `WARN` lines from stdout. A later call changes nothing.
///
/// The logs and spans go into `collector` too when provided, so binaries like
/// `oneuptime-runner` and `oneuptime-probe` can export their own OTLP logs and spans without
/// feedback loops (`#14100`). The warnings and errors are held for OneUptime Health to show
/// ([`fleet_logs`]).
pub fn init_tracing_with_collector(
    output: LogOutput,
    directives: &str,
    collector: Option<&own_telemetry::OwnTelemetryCollector>,
) {
    let writer = BoxMakeWriter::new(move || Printer(output.stream));
    app_metrics::process::starts_now();
    let (switch, filter) = log_level::filter_of_lines(directives);
    let lines = log_lines::LogLines::new(
        writer,
        output.json.then_some(output.service),
        Some(fleet_logs::this_process()),
    );
    let inner_dispatch = tracing::Dispatch::new(
        Registry::default()
            .with(LogLineCounter.and_then(lines).with_filter(filter))
            .with(sqlx_slow_query_layer()),
    );
    let tee = match collector {
        Some(collector) => collector.tee_subscriber(inner_dispatch),
        None => own_telemetry::own_telemetry_collector()
            .tee_subscriber_filtering_events_by_inner(inner_dispatch),
    };
    if tee.try_init().is_ok() {
        log_level::install_log_level_switch(switch);
        open_files::warn_if_few();
    }
}

/// Counts each line the logs let through in `oneuptime.log.count`, by its severity, as
/// Node's logger counted each record it emitted. Behind the level filter, it never sees a
/// line the filter keeps out.
struct LogLineCounter;

impl<S: tracing::Subscriber> Layer<S> for LogLineCounter {
    fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
        app_metrics::health::record_log_line(event.metadata().level());
    }
}

/// What a `sqlx::query` event says of a statement (sqlx's `QueryLogger::finish`).
#[derive(Default)]
struct StatementTold {
    elapsed_secs: Option<f64>,
    /// From when on one is slow, such as `250ms`. Only the event of a slow one says so.
    slow_from: Option<String>,
}

impl Visit for StatementTold {
    fn record_f64(&mut self, field: &Field, value: f64) {
        if field.name() == "elapsed_secs" {
            self.elapsed_secs = Some(value);
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "slow_threshold" {
            self.slow_from = Some(format!("{value:?}"));
        }
    }
}

impl StatementTold {
    /// Why the statement was slow, if it was: the database took that long, or it did not and its
    /// answer waited until this process, held up, read it.
    fn slow_cause(&self) -> Option<database::SlowQueryCause> {
        let slow_from = seconds_in(self.slow_from.as_deref()?);
        let held_up = app_metrics::process::held_up_before_now();
        let waited = match (self.elapsed_secs, held_up, slow_from) {
            (Some(took), Some(held_up), Some(slow)) => took - held_up.as_secs_f64() < slow,
            _ => false,
        };
        Some(if waited {
            database::SlowQueryCause::EventLoop
        } else {
            database::SlowQueryCause::Database
        })
    }
}

/// The seconds in a `Duration`'s text, such as `250ms` or `1.5s`.
fn seconds_in(text: &str) -> Option<f64> {
    let (number, in_a_second) = match text.strip_suffix("ms") {
        Some(number) => (number, 1000.0),
        None => (text.strip_suffix('s')?, 1.0),
    };
    Some(number.parse::<f64>().ok()? / in_a_second)
}

struct SqlxSlowQueryLayer;

impl<S: tracing::Subscriber> Layer<S> for SqlxSlowQueryLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
        if event.metadata().target() != "sqlx::query" {
            return;
        }
        let mut statement = StatementTold::default();
        event.record(&mut statement);
        if let Some(cause) = statement.slow_cause() {
            database::record_slow_query(database::DbSystem::Postgres, cause);
        }
    }
}

/// A per-layer filtered tracing layer that counts `sqlx::query` slow-statement warnings in
/// `db.client.slow_query.count{db.system.name="postgresql"}`, by what made each slow, regardless
/// of the process's `LOG_LEVEL` filter (#14608).
pub fn sqlx_slow_query_layer<S>() -> impl Layer<S>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    SqlxSlowQueryLayer.with_filter(Targets::new().with_target("sqlx::query", LevelFilter::WARN))
}

/// The levels `LOG_LEVEL` takes, as Node's `CONFIG_LOG_LEVELS` lists them.
const LOG_LEVELS: &str = "DEBUG, INFO, WARN, ERROR, OFF";

/// What compiles the script engine. At DEBUG it tells of every step it takes for every function,
/// tens of thousands of lines at a process's first script, among which nobody finds OneUptime's.
const SCRIPT_COMPILER: &str = "cranelift=info,regalloc2=info,wasmtime=info";

/// The `EnvFilter` directives for a level of `LOG_LEVEL`: DEBUG is asked for to see what OneUptime
/// does, so what compiles the script engine stays at INFO. `RUST_LOG` can ask for that by name.
pub fn directives_of_level(level: &str) -> String {
    let level = level.to_ascii_lowercase();
    match level.as_str() {
        "debug" | "trace" => format!("{level},{SCRIPT_COMPILER}"),
        _ => level,
    }
}

/// What the logs let through: `rust_log` (`RUST_LOG`) when it is set and
/// valid, for whoever debugs the Rust code; else `log_level` (`LOG_LEVEL`),
/// read as Node's `readLogLevel` (Common/Server/EnvironmentConfig.ts) reads
/// it: unset or blank, INFO; else DEBUG, INFO, WARN (or WARNING), ERROR or
/// OFF, in any case and with any space around it. Anything else is INFO, with
/// Node's warning, which comes back beside the filter.
pub fn log_filter(
    rust_log: Option<&str>,
    log_level: Option<&str>,
) -> (tracing_subscriber::EnvFilter, Option<String>) {
    let (directives, warning) = log_filter_directives(rust_log, log_level);
    let filter = tracing_subscriber::EnvFilter::try_new(&directives)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    (filter, warning)
}

/// [`log_filter`]'s filter as `EnvFilter` directives, with its warning.
pub fn log_filter_directives(
    rust_log: Option<&str>,
    log_level: Option<&str>,
) -> (String, Option<String>) {
    if let Some(directives) = rust_log
        .filter(|directives| !directives.trim().is_empty())
        .filter(|directives| tracing_subscriber::EnvFilter::try_new(directives).is_ok())
    {
        return (directives.to_string(), None);
    }
    let Some(raw) = log_level.filter(|raw| !raw.trim().is_empty()) else {
        return ("info".to_string(), None);
    };
    let directive = match raw.trim().to_uppercase().as_str() {
        "DEBUG" => "debug",
        "INFO" => "info",
        "WARN" | "WARNING" => "warn",
        "ERROR" => "error",
        "OFF" => "off",
        _ => {
            return (
                "info".to_string(),
                Some(format!(
                    "Invalid environment variable LOG_LEVEL=\"{raw}\" (expected one of {LOG_LEVELS}, in any case). Logging at INFO instead."
                )),
            );
        }
    };
    (directives_of_level(directive), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_metrics::health;
    use axum::body::Body;
    use axum::routing::post;
    use http_body_util::BodyExt;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;
    use tower::ServiceExt;
    use tracing_subscriber::EnvFilter;

    impl RuntimeState {
        /// Installs a custom liveness check callback.
        fn with_live_check(mut self, check: HealthCheckFn) -> Self {
            self.live_check = check;
            self
        }
    }

    impl ShutdownController {
        /// Returns `true` iff [`Self::trigger`] has been called.
        fn is_triggered(&self) -> bool {
            *self.tx.borrow()
        }
    }

    impl ShutdownSignal {
        /// Returns `true` iff shutdown has already been triggered.
        fn is_triggered(&self) -> bool {
            *self.rx.borrow()
        }
    }

    /// Default process-wide graceful shutdown budget matching Node's `GracefulShutdown.ts` (45s).
    const DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(45);

    impl GracefulShutdownBudget {
        /// Returns `true` when the total budget has been spent.
        fn is_exhausted(&self) -> bool {
            self.remaining().is_zero()
        }
    }

    async fn read_body(resp: Response) -> String {
        let bytes = resp
            .into_body()
            .collect()
            .await
            .map(|c| c.to_bytes())
            .unwrap_or_default();
        String::from_utf8_lossy(&bytes).to_string()
    }

    #[test]
    fn a_route_is_named_as_express_named_it() {
        assert_eq!(
            express_route_pattern("/api/monitor/{id}"),
            "/api/monitor/:id"
        );
        assert_eq!(
            express_route_pattern("/api/{tableName}/{id}/get-item"),
            "/api/:tableName/:id/get-item"
        );
        assert_eq!(
            express_route_pattern("/status-page/{*rest}"),
            "/status-page/*"
        );
        assert_eq!(express_route_pattern("/status"), "/status");
        assert_eq!(express_route_pattern("/odd/{open"), "/odd/{open");
    }

    #[tokio::test]
    async fn each_answered_request_is_in_the_http_metrics() -> Result<(), Box<dyn std::error::Error>>
    {
        let state = RuntimeState::new("api", "OneUptime", "18.8.0", "abc1234");
        state.gate().open();
        let app = build_runtime_router(
            state,
            Router::new()
                .route("/api/test-http-metrics/{id}", get(|| async { "found" }))
                .route(
                    "/api/test-http-metrics/things",
                    post(|body: String| async move { (StatusCode::CREATED, body) }),
                )
                .route(
                    "/api/test-http-metrics/broken",
                    get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
                )
                .route(
                    "/api/test-http-metrics/hangs",
                    axum::routing::patch(std::future::pending::<&'static str>),
                ),
        );
        let send = |method: Method, uri: &str, body: &'static str| {
            let request = Request::builder()
                .method(method)
                .uri(uri)
                .header(header::CONTENT_LENGTH, body.len())
                .body(Body::from(body));
            let app = app.clone();
            async move {
                app.oneshot(request?)
                    .await
                    .map_err(Box::<dyn std::error::Error>::from)
            }
        };

        assert_eq!(
            send(Method::GET, "/api/test-http-metrics/42", "")
                .await?
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            send(Method::POST, "/api/test-http-metrics/things", "hello world")
                .await?
                .status(),
            StatusCode::CREATED
        );
        assert_eq!(
            send(Method::GET, "/api/test-http-metrics/broken", "")
                .await?
                .status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            send(Method::GET, "/api/test-http-metrics-nowhere/7", "")
                .await?
                .status(),
            StatusCode::NOT_FOUND
        );

        let answered = |route: &str, method: &str, code: &str, class: &str| {
            let attributes = [
                ("http.request.method", method),
                ("http.route", route),
                ("http.response.status_code", code),
                ("status_class", class),
            ];
            (
                http::SERVER_REQUEST_COUNT.sum_of(&attributes),
                http::SERVER_REQUEST_DURATION.count_of(&attributes),
            )
        };
        // By the route's pattern, never the address.
        assert_eq!(
            answered("/api/test-http-metrics/:id", "GET", "200", "2xx"),
            (1.0, 1)
        );
        assert_eq!(
            answered("/api/test-http-metrics/things", "POST", "201", "2xx"),
            (1.0, 1)
        );
        assert_eq!(
            answered("/api/test-http-metrics/broken", "GET", "500", "5xx"),
            (1.0, 1)
        );
        // A request no route took is counted as unmatched.
        assert!(answered(http::UNMATCHED_ROUTE, "GET", "404", "4xx").0 >= 1.0);

        // The bodies' sizes: the request's from its Content-Length, the answer's as it is.
        let things = [
            ("http.request.method", "POST"),
            ("http.route", "/api/test-http-metrics/things"),
        ];
        assert_eq!(http::SERVER_REQUEST_BODY_SIZE.count_of(&things), 1);
        assert_eq!(http::SERVER_REQUEST_BODY_SIZE.sum_of(&things), 11.0);
        let created = [
            ("http.request.method", "POST"),
            ("http.route", "/api/test-http-metrics/things"),
            ("status_class", "2xx"),
        ];
        assert_eq!(http::SERVER_RESPONSE_BODY_SIZE.sum_of(&created), 11.0);
        // An empty body has no size to record.
        assert_eq!(
            http::SERVER_REQUEST_BODY_SIZE.count_of(&[
                ("http.request.method", "GET"),
                ("http.route", "/api/test-http-metrics/:id"),
            ]),
            0
        );

        // A request dropped before it was answered: status 0, unknown, and no longer active.
        let hung = tokio::time::timeout(
            Duration::from_millis(50),
            send(Method::PATCH, "/api/test-http-metrics/hangs", ""),
        )
        .await;
        assert!(hung.is_err());
        assert_eq!(
            answered("/api/test-http-metrics/hangs", "PATCH", "0", "unknown"),
            (1.0, 1)
        );
        assert_eq!(
            http::SERVER_ACTIVE_REQUESTS.sum_of(&[("http.request.method", "PATCH")]),
            0.0
        );

        // Served for Prometheus as OpenTelemetry's exporter writes them.
        let text = app_metrics::prometheus_text();
        assert!(
            text.contains(
                "http_server_request_count_total{http_request_method=\"GET\",http_response_status_code=\"200\",http_route=\"/api/test-http-metrics/:id\",status_class=\"2xx\"} 1\n"
            ),
            "{text}"
        );
        assert!(
            text.contains("# TYPE http_server_active_requests gauge\n"),
            "{text}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_request_handed_on_to_another_router_is_counted_once_under_the_route_it_matched(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // As `ou-app` reaches the routes it mounts once it has booted: through a fallback that
        // hands each request on, unrouted, to a router the middleware layers too.
        let mounted = Router::new()
            .route("/api/test-handed-on/{id}", get(|| async { "found" }))
            .route(
                "/api/test-handed-on/hangs",
                axum::routing::put(std::future::pending::<&'static str>),
            )
            .layer(middleware::from_fn(http_metrics_middleware));
        let forward = move |request: Request| {
            let mounted = mounted.clone();
            async move {
                match mounted.oneshot(request).await {
                    Ok(response) => response,
                    Err(never) => match never {},
                }
            }
        };
        let state = RuntimeState::new("api", "OneUptime", "18.8.0", "abc1234");
        state.gate().open();
        // And behind the middleware once more, as `ou-app` counts each request ahead of its
        // body limits, where Node counted it.
        let app = build_runtime_router(state, Router::new().fallback(forward))
            .layer(middleware::from_fn(http_metrics_middleware));
        let send = |method: Method, uri: &str| {
            let request = Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty());
            let app = app.clone();
            async move {
                app.oneshot(request?)
                    .await
                    .map_err(Box::<dyn std::error::Error>::from)
            }
        };

        for id in ["42", "43"] {
            let uri = format!("/api/test-handed-on/{id}");
            assert_eq!(send(Method::GET, &uri).await?.status(), StatusCode::OK);
        }
        assert_eq!(
            send(Method::GET, "/api/test-handed-on-nowhere")
                .await?
                .status(),
            StatusCode::NOT_FOUND
        );
        let found = [
            ("http.request.method", "GET"),
            ("http.route", "/api/test-handed-on/:id"),
            ("http.response.status_code", "200"),
            ("status_class", "2xx"),
        ];
        // Each once, under the route the mounted router matched: never twice, never unmatched.
        assert_eq!(http::SERVER_REQUEST_COUNT.sum_of(&found), 2.0);
        assert_eq!(http::SERVER_REQUEST_DURATION.count_of(&found), 2);
        assert_eq!(
            http::SERVER_REQUEST_COUNT.sum_of(&[
                ("http.request.method", "GET"),
                ("http.route", http::UNMATCHED_ROUTE),
                ("http.response.status_code", "200"),
                ("status_class", "2xx"),
            ]),
            0.0
        );
        assert!(
            http::SERVER_REQUEST_COUNT.sum_of(&[
                ("http.request.method", "GET"),
                ("http.route", http::UNMATCHED_ROUTE),
                ("http.response.status_code", "404"),
                ("status_class", "4xx"),
            ]) >= 1.0
        );

        // Dropped unanswered after the mounted router took it: under that router's route.
        let hung = tokio::time::timeout(
            Duration::from_millis(50),
            send(Method::PUT, "/api/test-handed-on/hangs"),
        )
        .await;
        assert!(hung.is_err());
        assert_eq!(
            http::SERVER_REQUEST_COUNT.sum_of(&[
                ("http.request.method", "PUT"),
                ("http.route", "/api/test-handed-on/hangs"),
                ("http.response.status_code", "0"),
                ("status_class", "unknown"),
            ]),
            1.0
        );
        assert_eq!(
            http::SERVER_ACTIVE_REQUESTS.sum_of(&[("http.request.method", "PUT")]),
            0.0
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_method_and_a_route_of_the_metrics_are_ones_the_server_knows(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let collector = own_telemetry::own_telemetry_collector();
        collector.configure(false, true, false, 1.0);
        let _guard =
            tracing::subscriber::set_default(collector.tee_subscriber(tracing::Dispatch::none()));
        let _ = collector.drain_spans(100);

        let state = RuntimeState::new("api", "OneUptime", "18.8.0", "abc1234");
        state.gate().open();
        // As `ou-app` answers what none of its routes takes.
        let not_found = |request: Request| async move {
            note_that_no_route_took(&request);
            StatusCode::NOT_FOUND
        };
        let routes = Router::new()
            .route("/api/test-known-names/{id}", get(|| async { "found" }))
            .route(
                "/api/test-any-method",
                axum::routing::any(|| async { "ok" }),
            )
            .fallback(not_found)
            .method_not_allowed_fallback(not_found);
        let app = build_runtime_router(state, routes);
        let send = |method: &str, uri: &str| {
            let request = Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty());
            let app = app.clone();
            async move {
                let answer = app.oneshot(request?).await?;
                Ok::<_, Box<dyn std::error::Error>>(answer.status())
            }
        };
        for method in ["REPORT", "PURGE"] {
            let status = send(method, "/api/test-any-method").await?;
            assert_eq!(status, StatusCode::OK, "{method}");
        }
        for (method, uri) in [
            ("DELETE", "/api/test-known-names/1"),
            ("REPORT", "/api/test-known-names/2"),
        ] {
            let status = send(method, uri).await?;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method}");
        }

        let answered = |method: &str, route: &str, code: &str, class: &str| {
            http::SERVER_REQUEST_COUNT.sum_of(&[
                ("http.request.method", method),
                ("http.route", route),
                ("http.response.status_code", code),
                ("status_class", class),
            ])
        };
        // A method that is none of HTTP's is counted under one name for them all.
        let any = "/api/test-any-method";
        assert_eq!(answered(http::OTHER_METHOD, any, "200", "2xx"), 2.0);
        assert_eq!(answered("REPORT", any, "200", "2xx"), 0.0);
        let other = [("http.request.method", http::OTHER_METHOD)];
        assert_eq!(http::SERVER_ACTIVE_REQUESTS.sum_of(&other), 0.0);
        // A request no route took is unmatched, also where another method has a route.
        let unmatched = http::UNMATCHED_ROUTE;
        assert!(answered("DELETE", unmatched, "404", "4xx") >= 1.0);
        assert!(answered(http::OTHER_METHOD, unmatched, "404", "4xx") >= 1.0);
        let by_id = "/api/test-known-names/:id";
        assert_eq!(answered("DELETE", by_id, "404", "4xx"), 0.0);

        // The traces say the same, and name such a request as OpenTelemetry does.
        let spans = collector.drain_spans(100);
        let names: Vec<&str> = spans.iter().map(|span| span.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "HTTP /api/test-any-method",
                "HTTP /api/test-any-method",
                "DELETE",
                "HTTP"
            ]
        );
        let written = format!("{spans:?}");
        assert!(written.contains(http::OTHER_METHOD), "{written}");
        assert!(!written.contains("REPORT"), "{written}");
        assert!(!written.contains("PURGE"), "{written}");
        collector.configure(false, false, false, 1.0);
        Ok(())
    }

    #[tokio::test]
    async fn each_status_answer_is_counted_as_node_counted_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let datastores_answer = Arc::new(AtomicBool::new(true));
        let answering = Arc::clone(&datastores_answer);
        let process_alive = Arc::new(AtomicBool::new(true));
        let alive = Arc::clone(&process_alive);
        let state = RuntimeState::new("api", "OneUptime", "18.8.0", "abc1234")
            .with_ready_check(Arc::new(move || {
                if answering.load(Ordering::SeqCst) {
                    Ok(())
                } else {
                    Err("PostgreSQL is not ready".to_string())
                }
            }))
            .with_live_check(Arc::new(move || {
                if alive.load(Ordering::SeqCst) {
                    Ok(())
                } else {
                    Err("a queue worker stopped taking jobs".to_string())
                }
            }));
        state.gate().set_waiting_for("postgres");
        let app = build_runtime_router(state.clone(), Router::new());
        let status_of = |uri: &'static str| {
            let app = app.clone();
            async move {
                let request = Request::builder().uri(uri).body(Body::empty())?;
                Ok::<_, Box<dyn std::error::Error>>(app.oneshot(request).await?.status())
            }
        };
        let counts = || {
            [
                &health::CHECK_SUCCESS,
                &health::READY_SUCCESS,
                &health::READY_FAILED,
                &health::LIVE_SUCCESS,
                &health::LIVE_FAILED,
            ]
            .map(|metric| metric.sum_of(&[]))
        };
        let before = counts();

        // Still starting: not ready.
        assert_eq!(
            status_of("/status/ready").await?,
            StatusCode::SERVICE_UNAVAILABLE
        );
        state.gate().open();
        assert_eq!(status_of("/status/ready").await?, StatusCode::OK);
        assert_eq!(status_of("/api/status/ready").await?, StatusCode::OK);
        // A datastore that does not answer: not ready.
        datastores_answer.store(false, Ordering::SeqCst);
        assert_eq!(
            status_of("/status/ready").await?,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(status_of("/status").await?, StatusCode::OK);
        assert_eq!(status_of("/status/live").await?, StatusCode::OK);
        process_alive.store(false, Ordering::SeqCst);
        assert_eq!(
            status_of("/status/live").await?,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        // Shutting down: not ready, whatever the datastores say.
        datastores_answer.store(true, Ordering::SeqCst);
        state.gate().begin_shutdown();
        assert_eq!(
            status_of("/status/ready").await?,
            StatusCode::SERVICE_UNAVAILABLE
        );

        let after = counts();
        let counted: Vec<f64> = after
            .iter()
            .zip(before.iter())
            .map(|(after, before)| after - before)
            .collect();
        // status, ready (twice) and not ready (three times), live and not live.
        assert_eq!(counted, vec![1.0, 2.0, 3.0, 1.0, 1.0]);
        assert!(
            app_metrics::prometheus_text().contains("\n# TYPE status_ready_failed_total counter\n"),
            "served for Prometheus"
        );
        Ok(())
    }

    /// A server that goes on without ClickHouse or Valkey is ready, and says so (#17777).
    #[tokio::test]
    async fn a_ready_server_says_what_it_goes_on_without() -> Result<(), Box<dyn std::error::Error>>
    {
        let is_away = Arc::new(AtomicBool::new(true));
        let away = Arc::clone(&is_away);
        let state = RuntimeState::new("api", "OneUptime", "18.8.0", "abc1234")
            .with_goes_on_without(Arc::new(move || {
                let without = away.load(Ordering::SeqCst);
                without
                    .then(|| "ClickHouse does not answer.".to_string())
                    .into_iter()
                    .collect()
            }));
        state.gate().open();
        let app = build_runtime_router(state, Router::new());
        let ready = || {
            let app = app.clone();
            async move {
                let request = Request::builder()
                    .uri("/status/ready")
                    .body(Body::empty())?;
                let answer = app.oneshot(request).await?;
                let status = answer.status();
                let said: Value = serde_json::from_str(&read_body(answer).await)?;
                Ok::<_, Box<dyn std::error::Error>>((status, said))
            }
        };
        let degraded = json!({"status": "ok", "degraded": ["ClickHouse does not answer."]});
        assert_eq!(ready().await?, (StatusCode::OK, degraded));
        is_away.store(false, Ordering::SeqCst);
        assert_eq!(ready().await?, (StatusCode::OK, json!({"status": "ok"})));
        Ok(())
    }

    #[test]
    fn each_line_the_logs_let_through_is_counted_by_its_severity() {
        let counted = |severity: &str| health::LOG_COUNT.sum_of(&[("severity", severity)]);
        let before = ["info", "warn", "error", "debug"].map(counted);
        let logs = Registry::default()
            .with(EnvFilter::new("info"))
            .with(LogLineCounter);
        tracing::subscriber::with_default(logs, || {
            tracing::info!("one line");
            tracing::warn!("a warning");
            tracing::error!("an error");
            tracing::error!("another error");
            tracing::debug!("a line the filter keeps out");
        });
        let after = ["info", "warn", "error", "debug"].map(counted);
        let lines: Vec<f64> = after
            .iter()
            .zip(before.iter())
            .map(|(after, before)| after - before)
            .collect();
        assert_eq!(lines, vec![1.0, 1.0, 2.0, 0.0]);
    }

    #[tokio::test]
    async fn startup_gate_and_health_endpoints() -> Result<(), Box<dyn std::error::Error>> {
        let state = RuntimeState::new("api", "OneUptime", "18.7.0", "abc1234");
        state.gate().set_waiting_for("postgres");
        assert_eq!(
            format!("{state:?}"),
            r#"RuntimeState { app_name: "api", version: "18.7.0", commit: "abc1234", gate: Starting { waiting_for: "postgres" } }"#
        );
        assert_eq!(
            state.gate().state(),
            GateState::Starting {
                waiting_for: "postgres".to_string()
            }
        );

        let app = build_runtime_router(
            state.clone(),
            Router::new().route("/hello", get(|| async { "world" })),
        );

        // Before gate opens: /status/live is 200, /status/ready is 503, /hello is 503 JSON or HTML
        let live = app
            .clone()
            .oneshot(Request::builder().uri("/status/live").body(Body::empty())?)
            .await?;
        assert_eq!(live.status(), StatusCode::OK);
        assert_eq!(
            live.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );

        let ready_before = app
            .clone()
            .oneshot(Request::builder().uri("/ready").body(Body::empty())?)
            .await?;
        assert_eq!(ready_before.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            ready_before
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("5")
        );
        let ready_body = read_body(ready_before).await;
        assert!(ready_body.contains("postgres"));

        let gated_json = app
            .clone()
            .oneshot(Request::builder().uri("/hello").body(Body::empty())?)
            .await?;
        assert_eq!(gated_json.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(read_body(gated_json)
            .await
            .contains("OneUptime is starting"));

        let gated_html = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/hello")
                    .header(header::ACCEPT, "text/html")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(gated_html.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(read_body(gated_html)
            .await
            .contains("<h1>OneUptime is starting</h1>"));

        // Open gate -> /ready 200, /hello 200, /app-name, /version
        state.gate().open();
        // Calling set_waiting_for once open is a no-op
        state.gate().set_waiting_for("ignored");
        assert!(state.gate().is_open());

        let ready_open = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/status/ready")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(ready_open.status(), StatusCode::OK);

        let hello = app
            .clone()
            .oneshot(Request::builder().uri("/hello").body(Body::empty())?)
            .await?;
        assert_eq!(hello.status(), StatusCode::OK);
        assert_eq!(read_body(hello).await, "world");

        let app_name = app
            .clone()
            .oneshot(Request::builder().uri("/app-name").body(Body::empty())?)
            .await?;
        assert_eq!(app_name.status(), StatusCode::OK);
        assert!(read_body(app_name).await.contains("\"api\""));

        let version = app
            .clone()
            .oneshot(Request::builder().uri("/version").body(Body::empty())?)
            .await?;
        assert_eq!(version.status(), StatusCode::OK);
        let ver_body = read_body(version).await;
        assert!(ver_body.contains("18.7.0") && ver_body.contains("abc1234"));

        app_metrics::probe::INGEST_DROPPED_COUNT.add(2.0, &[("reason", "queue_full")]);
        let metrics_text = state.render_prometheus_metrics_async().await;
        assert!(metrics_text.contains("oneuptime_ready{app=\"api\"} 1"));
        assert!(metrics_text.contains("oneuptime_http_requests_total{app=\"api\"} 3"));
        // With them, OneUptime's own metrics this process recorded.
        assert!(
            metrics_text.contains("probe_ingest_dropped_count_total{reason=\"queue_full\"} 2\n"),
            "{metrics_text}"
        );
        // Anybody can ask this port, so it does not serve them (#17174).
        let metrics = app
            .clone()
            .oneshot(Request::builder().uri("/metrics").body(Body::empty())?)
            .await?;
        assert_eq!(metrics.status(), StatusCode::NOT_FOUND);

        // Shutdown flips the gate to ShuttingDown; a signal taken afterwards resolves at once
        let shutdown = ShutdownController::default();
        shutdown.trigger(state.gate());
        tokio::time::timeout(Duration::from_secs(1), shutdown.subscribe().wait()).await?;

        let ready_shutting_down = app
            .oneshot(
                Request::builder()
                    .uri("/status/ready")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(
            ready_shutting_down.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert!(read_body(ready_shutting_down)
            .await
            .contains("shutting down"));

        Ok(())
    }

    #[tokio::test]
    async fn custom_failing_live_and_ready_checks() -> Result<(), Box<dyn std::error::Error>> {
        let state = RuntimeState::new("api", "OneUptime", "18.7.0", "sha")
            .with_live_check(Arc::new(|| Err("event loop stalled".to_string())))
            .with_ready_check(Arc::new(|| Err("postgres unreachable".to_string())));
        state.gate().open();

        let app = build_runtime_router(state, Router::new());

        let live = app
            .clone()
            .oneshot(Request::builder().uri("/health").body(Body::empty())?)
            .await?;
        assert_eq!(live.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(read_body(live).await.contains("event loop stalled"));

        let ready = app
            .oneshot(
                Request::builder()
                    .uri("/status/ready")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(ready.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(read_body(ready).await.contains("postgres unreachable"));

        Ok(())
    }

    /// What a server that starts is busy with takes the place of the reason, and no longer (#18170).
    #[tokio::test]
    async fn a_server_that_is_not_ready_may_say_more_than_why(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let migrates = json!({
            "error": "Applying a migration.",
            "waitingFor": null,
            "phase": "migrating",
        });
        for says in [Some(migrates), None] {
            let answer = says.clone();
            let state = RuntimeState::new("api", "OneUptime", "18.8.0", "sha")
                .with_ready_check(Arc::new(|| Err("it starts".to_string())))
                .with_not_ready_answer(Arc::new(move || answer.clone()));
            state.gate().open();
            let request = Request::builder()
                .uri("/status/ready")
                .body(Body::empty())?;
            let answer = build_runtime_router(state, Router::new())
                .oneshot(request)
                .await?;
            assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert!(answer.headers().contains_key("retry-after"));
            let said: Value = serde_json::from_str(&read_body(answer).await)?;
            let reason = json!({"error": "it starts", "waitingFor": "dependencies"});
            assert_eq!(said, says.unwrap_or(reason));
        }
        Ok(())
    }

    #[test]
    fn vm_rss_parsing_and_tracing_init() {
        assert_eq!(
            parse_vm_rss_bytes("Name:\ttest\nVmRSS:\t   2048 kB\n"),
            2048 * 1024
        );
        assert_eq!(parse_vm_rss_bytes("VmRSS:\tinvalid\n"), 0);
        assert_eq!(parse_vm_rss_bytes("Name:\ttest\n"), 0);
        let output = LogOutput {
            service: "api",
            json: false,
            stream: LogStream::Stdout,
        };
        init_tracing(output);
        assert!(tracing::dispatcher::has_been_set());
        // A second call (e.g. JSON logs requested later) leaves the first subscriber in place.
        init_tracing(LogOutput {
            json: true,
            stream: LogStream::Stderr,
            ..output
        });
        assert!(tracing::dispatcher::has_been_set());
    }

    /// The filter's level, as `EnvFilter` reports the most detailed one it lets through.
    fn level_of(rust_log: Option<&str>, log_level: Option<&str>) -> (String, Option<String>) {
        let (filter, warning) = log_filter(rust_log, log_level);
        let level = filter
            .max_level_hint()
            .map_or_else(|| "none".to_string(), |level| level.to_string());
        (level, warning)
    }

    #[test]
    fn logs_are_at_log_level_as_node_reads_it() {
        let invalid = |raw: &str| {
            Some(format!(
                "Invalid environment variable LOG_LEVEL=\"{raw}\" (expected one of DEBUG, INFO, WARN, ERROR, OFF, in any case). Logging at INFO instead."
            ))
        };
        // Unset or blank: INFO, as Node.
        assert_eq!(level_of(None, None), ("info".to_string(), None));
        assert_eq!(level_of(None, Some("  ")), ("info".to_string(), None));
        // Each level, in any case and with space around it.
        assert_eq!(level_of(None, Some("debug")), ("debug".to_string(), None));
        assert_eq!(level_of(None, Some(" Info ")), ("info".to_string(), None));
        assert_eq!(level_of(None, Some("WARN")), ("warn".to_string(), None));
        assert_eq!(level_of(None, Some("warning")), ("warn".to_string(), None));
        assert_eq!(level_of(None, Some("Error")), ("error".to_string(), None));
        assert_eq!(level_of(None, Some("off")), ("off".to_string(), None));
        // Anything else: INFO, and Node's warning with the value as written.
        assert_eq!(
            level_of(None, Some("trace")),
            ("info".to_string(), invalid("trace"))
        );
        assert_eq!(
            level_of(None, Some(" 2 ")),
            ("info".to_string(), invalid(" 2 "))
        );
        // RUST_LOG, when set and valid, wins over LOG_LEVEL.
        assert_eq!(
            level_of(Some("trace"), Some("error")),
            ("trace".to_string(), None)
        );
        assert_eq!(
            level_of(Some(" "), Some("error")),
            ("error".to_string(), None)
        );
        assert_eq!(
            level_of(Some("=["), Some("warn")),
            ("warn".to_string(), None)
        );
    }

    #[test]
    fn the_starting_page_escapes_the_product_name() {
        assert_eq!(
            escape_html("A&B <\"c\"> 'd'"),
            "A&amp;B &lt;&quot;c&quot;&gt; &#39;d&#39;"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn process_rss_is_read_from_proc_self_status() {
        assert!(read_process_rss_bytes() > 0);
    }

    #[tokio::test]
    async fn shutdown_wakes_a_waiter_that_subscribed_before_the_trigger(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let gate = StartupGate::new("OneUptime", "startup");
        gate.open();
        let shutdown = ShutdownController::new();
        let waiter = tokio::spawn(shutdown.subscribe().wait());

        // The waiter parks on the watch channel and stays parked until the trigger.
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiter.is_finished());
        assert!(gate.is_open());

        shutdown.trigger(&gate);
        tokio::time::timeout(Duration::from_secs(1), waiter).await??;
        assert_eq!(gate.state(), GateState::ShuttingDown);
        Ok(())
    }

    #[tokio::test]
    async fn starting_page_escapes_the_product_name() -> Result<(), Box<dyn std::error::Error>> {
        let state = RuntimeState::new("api", r#"R&D <"Ops"> 'Team'"#, "18.7.0", "sha");
        let app = build_runtime_router(
            state.clone(),
            Router::new().route("/", get(|| async { "home" })),
        );
        let browser_get = || {
            Request::builder()
                .uri("/")
                .header(header::ACCEPT, "text/html,application/xhtml+xml")
                .body(Body::empty())
        };

        let page = app.clone().oneshot(browser_get()?).await?;
        assert_eq!(page.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            page.headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/html; charset=utf-8")
        );
        let html = read_body(page).await;
        assert!(
            html.contains("<h1>R&amp;D &lt;&quot;Ops&quot;&gt; &#39;Team&#39; is starting</h1>")
        );
        assert!(!html.contains(r#"<"Ops">"#));
        // The address it is shown at may hold a key, which goes to nobody.
        let tells_nobody = r#"<meta name="referrer" content="no-referrer">"#;
        assert!(html.contains(tells_nobody), "{html}");

        // Once the gate opens the same request reaches the application route.
        state.gate().open();
        let home = app.clone().oneshot(browser_get()?).await?;
        assert_eq!(home.status(), StatusCode::OK);
        assert_eq!(read_body(home).await, "home");

        // During graceful shutdown the middleware reports shutting down rather than starting.
        state.gate().begin_shutdown();
        let shutting_down_html = app.clone().oneshot(browser_get()?).await?;
        assert_eq!(shutting_down_html.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            shutting_down_html
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("5")
        );
        let shutdown_page = read_body(shutting_down_html).await;
        assert!(shutdown_page.contains(
            "<title>R&amp;D &lt;&quot;Ops&quot;&gt; &#39;Team&#39; is shutting down</title>"
        ));
        assert!(shutdown_page
            .contains("<h1>R&amp;D &lt;&quot;Ops&quot;&gt; &#39;Team&#39; is shutting down</h1>"));
        assert!(!shutdown_page.contains("is starting"));
        assert!(shutdown_page.contains(tells_nobody), "{shutdown_page}");

        let shutting_down_json = app
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(header::ACCEPT, "application/json")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(shutting_down_json.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            shutting_down_json
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
            Some("5")
        );
        let shutdown_json = read_body(shutting_down_json).await;
        assert!(shutdown_json.contains("is shutting down"));
        assert!(!shutdown_json.contains("is starting"));
        Ok(())
    }

    #[tokio::test]
    async fn startup_gate_wait_for_shutdown_wakes_immediately_on_begin_shutdown(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let gate = StartupGate::new("OneUptime", "startup");
        gate.open();
        assert!(!gate.is_shutting_down());

        let waiter = {
            let gate = gate.clone();
            tokio::spawn(async move {
                gate.wait_for_shutdown().await;
            })
        };
        tokio::time::sleep(Duration::from_millis(15)).await;
        assert!(!waiter.is_finished());

        gate.begin_shutdown();
        assert!(gate.is_shutting_down());
        tokio::time::timeout(Duration::from_secs(1), waiter).await??;

        // Subsequent callers return immediately once shutting down.
        tokio::time::timeout(Duration::from_millis(100), gate.wait_for_shutdown()).await?;
        Ok(())
    }

    #[test]
    fn graceful_shutdown_budget_reserves_time_for_later_tiers() {
        let budget = GracefulShutdownBudget::start(Duration::from_secs(45));
        assert_eq!(budget.total(), DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT);
        assert!(!budget.is_exhausted());

        let http_budget = budget.tier_budget(Duration::from_secs(35), Some(Duration::from_secs(5)));
        assert_eq!(http_budget, Duration::from_secs(5));

        let worker_budget = budget.tier_budget(Duration::from_secs(8), None);
        assert!(worker_budget <= Duration::from_secs(37));
        assert!(worker_budget >= Duration::from_secs(36));

        let zero = GracefulShutdownBudget::start(Duration::ZERO);
        assert!(zero.is_exhausted());
        assert_eq!(
            zero.tier_budget(Duration::from_secs(5), None),
            Duration::ZERO
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn async_metrics_render_reads_rss_without_blocking() {
        let state = RuntimeState::new("api", "OneUptime", "18.7.0", "sha");
        state.gate().open();
        assert!(read_process_rss_bytes_async().await > 0);
        let body = state.render_prometheus_metrics_async().await;
        assert!(body.contains("oneuptime_ready{app=\"api\"} 1"));
        assert!(body.contains("oneuptime_process_rss_bytes{app=\"api\"} "));
    }

    #[tokio::test]
    async fn http_metrics_middleware_creates_server_spans_and_skips_self_telemetry(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let collector = own_telemetry::own_telemetry_collector();
        collector.configure(false, true, false, 1.0);
        let sub = collector.tee_subscriber(tracing::Dispatch::none());
        let _guard = tracing::subscriber::set_default(sub);
        let _ = collector.drain_spans(100);

        let state = RuntimeState::new("api", "OneUptime", "18.8.0", "sha");
        state.gate().open();
        let app = build_runtime_router(
            state,
            Router::new().route("/api/traced/{id}", get(|| async { StatusCode::OK })),
        );

        // Regular request with incoming traceparent continues the caller's trace.
        let req = Request::builder()
            .method(Method::GET)
            .uri("/api/traced/42")
            .header(
                "traceparent",
                "00-abcdef0123456789abcdef0123456789-0123456789abcdef-01",
            )
            .body(Body::empty())?;
        let resp = app.clone().oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::OK);

        // Self-telemetry request is never traced (loop guard).
        let self_req = Request::builder()
            .method(Method::GET)
            .uri("/api/traced/99")
            .header(own_telemetry::SELF_TELEMETRY_HEADER, "true")
            .body(Body::empty())?;
        let resp = app.clone().oneshot(self_req).await?;
        assert_eq!(resp.status(), StatusCode::OK);

        // /status health probe is never traced.
        let status_req = Request::builder()
            .method(Method::GET)
            .uri("/status")
            .body(Body::empty())?;
        let resp = app.oneshot(status_req).await?;
        assert_eq!(resp.status(), StatusCode::OK);

        let spans = collector.drain_spans(100);
        assert_eq!(
            spans.len(),
            1,
            "expected only the non-self API span: {spans:?}"
        );
        assert_eq!(spans[0].kind, 2);
        assert_eq!(spans[0].name, "GET /api/traced/:id");
        assert_eq!(spans[0].trace_id, "abcdef0123456789abcdef0123456789");
        assert_eq!(spans[0].parent_span_id.as_deref(), Some("0123456789abcdef"));

        collector.configure(false, false, false, 1.0);
        Ok(())
    }

    #[test]
    fn sqlx_slow_query_layer_counts_slow_statements_even_when_log_level_hides_warn() {
        let (_switch, filter) = log_level::LogLevelSwitch::new("error");
        let subscriber = Registry::default()
            .with(LogLineCounter.with_filter(filter))
            .with(sqlx_slow_query_layer());

        let slow_before = database::SLOW_QUERY_COUNT
            .sum_of(&[("db.system.name", "postgresql"), ("cause", "database")]);
        let warn_logs_before = health::LOG_COUNT.sum_of(&[("severity", "warn")]);

        tracing::subscriber::with_default(subscriber, || {
            assert!(tracing::enabled!(target: "sqlx::query", tracing::Level::WARN));
            // Slow statement event matching sqlx-core QueryLogger::finish:
            tracing::warn!(
                target: "sqlx::query",
                summary = "SELECT 1",
                slow_threshold = ?Duration::from_millis(250),
                "slow statement: execution time exceeded alert threshold"
            );
            // Fast INFO event or WARN without slow_threshold must NOT count as slow:
            tracing::info!(target: "sqlx::query", summary = "SELECT 1", "fast");
            tracing::warn!(target: "sqlx::query", summary = "SELECT 1", "other warn");
        });

        let slow_after = database::SLOW_QUERY_COUNT
            .sum_of(&[("db.system.name", "postgresql"), ("cause", "database")]);
        let warn_logs_after = health::LOG_COUNT.sum_of(&[("severity", "warn")]);
        assert_eq!(slow_after - slow_before, 1.0);
        assert_eq!(
            warn_logs_after - warn_logs_before,
            0.0,
            "LOG_LEVEL=error must keep sqlx WARN events out of oneuptime.log.count"
        );
    }

    // One worker, so that what holds it up holds everything up.
    #[tokio::test(flavor = "current_thread")]
    async fn a_statement_whose_answer_waited_for_this_process_is_not_slow_by_the_database() {
        let counted = |cause: &'static str| {
            database::SLOW_QUERY_COUNT.sum_of(&[("db.system.name", "postgresql"), ("cause", cause)])
        };
        let told = |elapsed_secs: f64| {
            let subscriber = Registry::default().with(sqlx_slow_query_layer());
            tracing::subscriber::with_default(subscriber, || {
                tracing::warn!(
                    target: "sqlx::query",
                    elapsed_secs,
                    slow_threshold = ?Duration::from_millis(250),
                    "slow statement: execution time exceeded alert threshold"
                );
            });
        };

        let _measuring = app_metrics::process::measure();
        let give_up = Instant::now() + Duration::from_secs(20);
        while counted("event_loop") == 0.0 && Instant::now() < give_up {
            tokio::time::sleep(Duration::from_millis(50)).await;
            std::thread::sleep(Duration::from_millis(400));
            told(0.6);
        }
        assert_eq!(counted("event_loop"), 1.0);
        let by_the_database = counted("database");
        told(3600.0);
        assert_eq!(counted("database"), by_the_database + 1.0);
        assert_eq!(counted("event_loop"), 1.0);

        for (text, seconds) in [("250ms", 0.25), ("1s", 1.0), ("1.5s", 1.5)] {
            assert_eq!(seconds_in(text), Some(seconds), "{text}");
        }
        assert_eq!(seconds_in("900µs"), None);
    }

    #[tokio::test]
    async fn http_metrics_middleware_counts_faults_once_and_respects_recorded_fault_marker(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let state = RuntimeState::new("api", "OneUptime", "18.8.0", "sha");
        state.gate().open();
        let app = build_runtime_router(
            state,
            Router::new()
                .route("/unmarked-400", get(|| async { StatusCode::BAD_REQUEST }))
                .route(
                    "/marked-400",
                    get(|| async {
                        health::record_fault(health::FaultClass::UserError, "NameTakenException");
                        let mut resp = StatusCode::BAD_REQUEST.into_response();
                        resp.extensions_mut().insert(health::RecordedFault);
                        resp
                    }),
                )
                .route(
                    "/unmarked-503",
                    get(|| async { StatusCode::SERVICE_UNAVAILABLE }),
                ),
        );

        let bad_data_before = health::FAULT_COUNT.sum_of(&[
            ("error.class", "user-error"),
            ("error.type", "BadDataException"),
        ]);
        let name_taken_before = health::FAULT_COUNT.sum_of(&[
            ("error.class", "user-error"),
            ("error.type", "NameTakenException"),
        ]);
        let unavailable_before = health::FAULT_COUNT.sum_of(&[
            ("error.class", "infrastructure"),
            ("error.type", "ServiceUnavailableException"),
        ]);

        for path in ["/unmarked-400", "/marked-400", "/unmarked-503"] {
            let req = axum::http::Request::builder()
                .uri(path)
                .body(Body::empty())?;
            let _ = tower::ServiceExt::oneshot(app.clone(), req).await?;
        }

        assert_eq!(
            health::FAULT_COUNT.sum_of(&[
                ("error.class", "user-error"),
                ("error.type", "BadDataException"),
            ]) - bad_data_before,
            1.0
        );
        assert_eq!(
            health::FAULT_COUNT.sum_of(&[
                ("error.class", "user-error"),
                ("error.type", "NameTakenException"),
            ]) - name_taken_before,
            1.0
        );
        assert_eq!(
            health::FAULT_COUNT.sum_of(&[
                ("error.class", "infrastructure"),
                ("error.type", "ServiceUnavailableException"),
            ]) - unavailable_before,
            1.0
        );

        // render_prometheus_metrics & ShutdownController/ShutdownSignal::is_triggered.
        let state = RuntimeState::new("api", "OneUptime", "18.8.0", "sha");
        assert!(state
            .render_prometheus_metrics()
            .contains("oneuptime_uptime_seconds"));

        let controller = ShutdownController::new();
        let rx = controller.subscribe();
        assert!(!controller.is_triggered());
        assert!(!rx.is_triggered());
        controller.trigger(state.gate());
        assert!(controller.is_triggered());
        assert!(rx.is_triggered());
        Ok(())
    }
}
