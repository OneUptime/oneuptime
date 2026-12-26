//! Probe control HTTP endpoints (`/status/live`, `/status/ready`, `/metrics/queue-size`,
//! `/metrics/network-device-poll`) and optional `IncomingRequestIngress` listener
//! (`GET/POST /incoming-request/:secretkey`, `GET/POST /heartbeat/:secretkey`).

use crate::client::ProbeApiClient;
use crate::config::ProbeConfig;
use crate::device_poll_places::DevicePollPlaces;
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{header::CONTENT_ENCODING, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use ou_runtime::{build_runtime_router, RuntimeState};
use ou_security::request_body::read_webhook_body;
use ou_security::{GzipRequestBody, RequestBodyLimit};
use parking_lot::Mutex;
use reqwest::{Client, Url};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

/// Maximum incoming request body forwarded by `IncomingRequestIngress` (`50 MiB`), as it is sent
/// and as it is unpacked.
pub const INGRESS_MAX_BODY_BYTES: usize = 50 * 1024 * 1024;

/// Maximum concurrent in-flight background forwards permitted by `IncomingRequestIngress`. A
/// request takes one more for each [`BODY_BYTES_PER_PLACE`] of its body, so that what waits here
/// comes to 256 MiB.
pub const INGRESS_MAX_IN_FLIGHT_FORWARDS: usize = 256;

/// How much of an unpacked body goes into one of the [`INGRESS_MAX_IN_FLIGHT_FORWARDS`].
const BODY_BYTES_PER_PLACE: usize = 1024 * 1024;

/// Maximum length of a valid incoming request / heartbeat secret key.
const MAX_INGRESS_SECRET_KEY_LEN: usize = 256;

const STRIPPED_FORWARD_HEADERS: &[&str] = &[
    "host",
    "connection",
    "content-length",
    "transfer-encoding",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "upgrade",
];

/// What a `Content-Encoding` may still say once a body was read here, where gzip and deflate are
/// unpacked and the header taken off: OneUptime's route unpacks these itself.
const UNPACKED_BY_ONEUPTIME: &[&str] = &[
    "", "identity", "gzip", "x-gzip", "deflate", "br", "brotli", "zstd", "x-zstd",
];

const FORWARD_REFUSED: &str =
    "probe ingress forward permanently refused by OneUptime; not retrying";
const FORWARD_RETRYABLE: &str = "probe ingress forward returned retryable HTTP error";
const FORWARD_FAILED: &str = "probe ingress forward transport error";
/// The docs quote this and the next one (Incoming Request Ingress, Troubleshooting).
const FORWARD_GIVEN_UP: &str = "Probe ingress: failed to forward to";
const NO_PROBE_ID: &str = "Probe ingress: probe ID not available, forwarding without it";
const TURNED_AWAY: &str = "Probe ingress: too many requests wait to be forwarded to OneUptime.";

/// How long the listener only counts the requests that it turns away, once it has said so.
const TURNED_AWAY_SAID_EVERY: Duration = Duration::from_secs(60);

/// Shared state for the probe control HTTP server.
#[derive(Debug, Clone)]
pub(crate) struct ProbeControlState {
    /// Control-plane API client for `/monitor/pending-count`.
    pub(crate) client: ProbeApiClient,
    /// The places of the network device polls.
    pub(crate) device_poll_places: Arc<DevicePollPlaces>,
}

/// Builds the probe control Axum router including `ou_runtime` health endpoints
/// (`/status`, `/status/live`, `/status/ready`, `/version`, `/app-name`)
/// plus `GET /metrics/queue-size` and `GET /metrics/network-device-poll`.
pub(crate) fn build_probe_control_router(
    runtime_state: RuntimeState,
    control_state: ProbeControlState,
) -> Router {
    let probe_routes = Router::new()
        .route("/metrics/queue-size", get(queue_size_handler))
        .route(
            "/metrics/network-device-poll",
            get(network_device_poll_handler),
        )
        .with_state(control_state);

    build_runtime_router(runtime_state, probe_routes)
}

async fn queue_size_handler(State(state): State<ProbeControlState>) -> Response {
    if state.client.probe_id().is_none() {
        return (StatusCode::OK, Json(json!({ "queueSize": 0 }))).into_response();
    }
    match state.client.fetch_pending_count().await {
        Ok(queue_size) => {
            (StatusCode::OK, Json(json!({ "queueSize": queue_size }))).into_response()
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn network_device_poll_handler(State(state): State<ProbeControlState>) -> Response {
    (StatusCode::OK, Json(state.device_poll_places.status())).into_response()
}

/// Shared state for the optional `IncomingRequestIngress` listener (`PROBE_INGRESS_PORT`).
#[derive(Debug, Clone)]
pub struct IngressState {
    /// Base OneUptime URL (without `/probe-ingest`).
    pub oneuptime_base_url: String,
    /// Control-plane client (used to read current registered `probe_id`).
    pub client: ProbeApiClient,
    /// HTTP client used to forward requests upstream.
    pub forward_http: Client,
    /// Retry limit for transient upstream failures.
    pub forward_retry_limit: u32,
    /// Base retry backoff delay (configurable for fast tests).
    pub forward_retry_base_delay: Duration,
    /// Maximum allowed incoming request body size in bytes.
    pub max_body_bytes: usize,
    /// Semaphore bounding concurrent in-flight background forwards.
    pub forward_concurrency: Arc<Semaphore>,
    /// How many requests were turned away since the log last said so. `None` when it has not
    /// lately.
    turned_away: Arc<Mutex<Option<u64>>>,
}

impl IngressState {
    /// Constructs an `IngressState` from `ProbeConfig` and `ProbeApiClient`. What it passes on
    /// keeps its caller's `User-Agent`, and gets the probe's when the caller sent none.
    pub fn new(config: &ProbeConfig, client: ProbeApiClient) -> Result<Self, String> {
        Self::with_forward_client_builder(config, client, config.client_for_oneuptime())
    }

    /// [`Self::new`], starting the forward client from `builder` (which can carry
    /// settings the client then fails to build with).
    fn with_forward_client_builder(
        config: &ProbeConfig,
        client: ProbeApiClient,
        builder: reqwest::ClientBuilder,
    ) -> Result<Self, String> {
        let forward_http = builder
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_millis(config.ingress_forward_timeout_ms))
            .build()
            .map_err(|e| format!("failed to build ingress forward HTTP client: {e}"))?;
        Ok(Self {
            oneuptime_base_url: config.oneuptime_base_url.trim_end_matches('/').to_string(),
            client,
            forward_http,
            forward_retry_limit: config.ingress_forward_retry_limit,
            forward_retry_base_delay: Duration::from_secs(2),
            max_body_bytes: INGRESS_MAX_BODY_BYTES,
            forward_concurrency: Arc::new(Semaphore::new(INGRESS_MAX_IN_FLIGHT_FORWARDS)),
            turned_away: Arc::default(),
        })
    }

    /// Says that a request was turned away, as too many wait. The first is said at once, and those
    /// after it once a minute, with how many they were.
    fn say_turned_away(&self) {
        let mut since = self.turned_away.lock();
        if let Some(count) = since.as_mut() {
            *count += 1;
            return;
        }
        *since = Some(0);
        tracing::warn!("{TURNED_AWAY} Answered with a 503 and not forwarded: 1.");
        let turned_away = Arc::clone(&self.turned_away);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(TURNED_AWAY_SAID_EVERY).await;
                let mut since = turned_away.lock();
                let Some(count) = since.take().filter(|count| *count > 0) else {
                    return;
                };
                *since = Some(0);
                tracing::warn!("{TURNED_AWAY} Answered with a 503 and not forwarded: {count}.");
            }
        });
    }
}

/// Returns `true` when `secret_key` is a safe single-segment incoming-request/heartbeat key
/// (non-empty ASCII alphanumeric, `-`, or `_`, at most 256 bytes — preventing percent-decoded
/// path traversal, query injection, and fragment smuggling).
pub fn is_valid_ingress_secret_key(secret_key: &str) -> bool {
    !secret_key.is_empty()
        && secret_key.len() <= MAX_INGRESS_SECRET_KEY_LEN
        && secret_key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Builds the upstream OneUptime forward URL matching `IncomingRequestIngress.getForwardUrl`,
/// appending `secret_key` as a single URL path segment so traversal characters cannot escape
/// `/incoming-request-ingest/incoming-request/`.
pub fn build_ingress_forward_url(oneuptime_base_url: &str, secret_key: &str) -> String {
    let trimmed_base = oneuptime_base_url.trim_end_matches('/');
    if let Ok(mut parsed) = Url::parse(trimmed_base) {
        if let Ok(mut segments) = parsed.path_segments_mut() {
            segments.pop_if_empty();
            segments.push("incoming-request-ingest");
            segments.push("incoming-request");
            segments.push(secret_key);
        }
        return parsed.to_string();
    }
    let encoded: String = url::form_urlencoded::byte_serialize(secret_key.as_bytes()).collect();
    format!("{trimmed_base}/incoming-request-ingest/incoming-request/{encoded}")
}

/// `forward_url` as a log line names it: whoever has a monitor's key can report for it, so only the
/// key's last four characters are there, by which its monitor is found.
fn without_secret_key(forward_url: &str) -> String {
    let (address, secret_key) = forward_url.rsplit_once('/').unwrap_or_default();
    let shown_from = secret_key.len().saturating_sub(4);
    let end = secret_key.get(shown_from..).filter(|_| shown_from >= 8);
    format!("{address}/...{}", end.unwrap_or_default())
}

/// Returns `true` for 4xx responses that will fail identically on retry (all 4xx except 408 and 429).
pub fn is_permanent_ingress_refusal(status: StatusCode) -> bool {
    status.is_client_error()
        && status != StatusCode::REQUEST_TIMEOUT
        && status != StatusCode::TOO_MANY_REQUESTS
}

/// Filters hop-by-hop headers and injects `OneUptime-Probe-Id`. A `Content-Encoding` that is
/// still there goes on with the body it tells of.
pub fn build_forward_headers(incoming: &HeaderMap, probe_id: Option<&str>) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, val) in incoming {
        let lower = name.as_str().to_ascii_lowercase();
        if STRIPPED_FORWARD_HEADERS.contains(&lower.as_str()) {
            continue;
        }
        out.append(name.clone(), val.clone());
    }
    if let Some(id) = probe_id.filter(|s| !s.is_empty()) {
        if let Ok(hv) = HeaderValue::from_str(id) {
            out.insert(HeaderName::from_static("oneuptime-probe-id"), hv);
        }
    }
    out
}

/// Builds the optional `IncomingRequestIngress` Axum router accepting
/// `GET/POST /incoming-request/{secretkey}` and `GET/POST /heartbeat/{secretkey}`. Other methods
/// get a `404`, as other paths do.
///
/// A body is read as OneUptime reads one that is sent there: unpacked where it came as gzip or
/// deflate, and refused in the same words where it is too large, does not unpack, or is not the
/// JSON or the form it says it is.
pub fn build_incoming_request_ingress_router(state: IngressState) -> Router {
    let body = GzipRequestBody::new(RequestBodyLimit {
        bytes: state.max_body_bytes,
        ..RequestBodyLimit::large()
    });
    let read_body = move |request: Request, next: Next| body.handle(request, next);
    let forwards = || {
        get(ingress_forward_handler)
            .post(ingress_forward_handler)
            .fallback(|| async { StatusCode::NOT_FOUND })
    };
    Router::new()
        .route("/incoming-request/{secretkey}", forwards())
        .route("/heartbeat/{secretkey}", forwards())
        .layer(DefaultBodyLimit::max(state.max_body_bytes))
        .route_layer(middleware::from_fn(read_body))
        .with_state(state)
}

async fn ingress_forward_handler(
    State(state): State<IngressState>,
    Path(secret_key): Path<String>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_valid_ingress_secret_key(&secret_key) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid Secret Key" })),
        )
            .into_response();
    }
    let encoding = headers.get(CONTENT_ENCODING).map(HeaderValue::to_str);
    let encoding = encoding.and_then(Result::ok).unwrap_or_default().trim();
    if !UNPACKED_BY_ONEUPTIME.contains(&encoding.to_ascii_lowercase().as_str()) {
        let error = format!("unsupported content encoding: {encoding}");
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": error }))).into_response();
    }
    // OneUptime refuses a body that is not the JSON or the form its `Content-Type` says it is. Its
    // sender hears of that here or not at all: the answer does not wait for OneUptime's.
    let is_unpacked = encoding.is_empty() || encoding.eq_ignore_ascii_case("identity");
    if method == Method::POST && is_unpacked {
        let limit = RequestBodyLimit {
            bytes: state.max_body_bytes,
            ..RequestBodyLimit::large()
        };
        if let Err(refusal) = read_webhook_body(&headers, &body, limit) {
            return refusal.into_response();
        }
    }
    let more_places = u32::try_from(body.len() / BODY_BYTES_PER_PLACE).unwrap_or(u32::MAX);
    let places = more_places.saturating_add(1);
    let Ok(permit) = Arc::clone(&state.forward_concurrency).try_acquire_many_owned(places) else {
        state.say_turned_away();
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "Ingress forward queue is saturated" })),
        )
            .into_response();
    };

    let forward_url = build_ingress_forward_url(&state.oneuptime_base_url, &secret_key);
    let probe_id = state.client.probe_id();
    if probe_id.is_none() {
        tracing::warn!("{NO_PROBE_ID}");
    }
    let forward_headers = build_forward_headers(&headers, probe_id.as_deref());
    let forward_method = if method == Method::POST {
        reqwest::Method::POST
    } else {
        reqwest::Method::GET
    };

    tokio::spawn(async move {
        let _permit = permit;
        forward_with_retry(&state, &forward_url, forward_method, forward_headers, body).await;
    });

    (StatusCode::OK, Json(json!({}))).into_response()
}

async fn forward_with_retry(
    state: &IngressState,
    forward_url: &str,
    method: reqwest::Method,
    headers: HeaderMap,
    body: Bytes,
) {
    let shown_url = without_secret_key(forward_url);
    for attempt in 0..=state.forward_retry_limit {
        let mut req = state
            .forward_http
            .request(method.clone(), forward_url)
            .headers(headers.clone());
        if method == reqwest::Method::POST && !body.is_empty() {
            req = req.body(body.clone());
        }
        match req.send().await {
            Ok(resp) if resp.status().is_success() => return,
            Ok(resp) if is_permanent_ingress_refusal(resp.status()) => {
                let status = resp.status();
                tracing::warn!(%status, url = shown_url, "{FORWARD_REFUSED}");
                return;
            }
            Ok(resp) => {
                let status = resp.status();
                tracing::warn!(%status, attempt, url = shown_url, "{FORWARD_RETRYABLE}");
            }
            Err(error) => {
                let error = error.without_url();
                tracing::warn!(%error, attempt, url = shown_url, "{FORWARD_FAILED}");
            }
        }
        if attempt < state.forward_retry_limit {
            let factor = 1u32.checked_shl(attempt.min(4)).unwrap_or(16);
            let backoff = state
                .forward_retry_base_delay
                .saturating_mul(factor)
                .min(Duration::from_secs(15));
            if !backoff.is_zero() {
                tokio::time::sleep(backoff).await;
            }
        }
    }
    let attempts = state.forward_retry_limit.saturating_add(1);
    tracing::error!(
        "{FORWARD_GIVEN_UP} {shown_url} after {attempts} attempts, so this request is dropped"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{capture_logs, serve, wait_until};
    use axum::body::Body;
    use axum::http::header::USER_AGENT;
    use axum::http::Request;
    use axum::routing::post;
    use flate2::write::{GzEncoder, ZlibEncoder};
    use flate2::Compression;
    use http_body_util::BodyExt;
    use ou_config::EnvSource;
    use ou_http_kit::testing::CalledServer;
    use sha2::{Digest, Sha256};
    use std::collections::VecDeque;
    use std::io::{self, Write as _};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tower::ServiceExt;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn what_a_probe_passes_on_keeps_the_name_of_its_sender() -> TestResult {
        let oneuptime = CalledServer::answering("{}").await?;
        let url = oneuptime.url();
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", url.as_str()),
            ("PROBE_ID", "probe-ingress"),
            ("PROBE_KEY", "a-strong-random-ingress-key-456"),
            ("APP_VERSION", "19.0.0"),
        ]);
        let config = ProbeConfig::from_env(&env, None)?;
        let state = IngressState::new(&config, ProbeApiClient::new(&config)?)?;
        let ingress = build_incoming_request_ingress_router(state);
        for sender in [Some("nightly-backup/2.1"), None] {
            let mut request = Request::builder().uri("/heartbeat/a-key");
            if let Some(name) = sender {
                request = request.header(USER_AGENT, name);
            }
            let request = request.body(Body::empty())?;
            let answer = ingress.clone().oneshot(request).await?;
            assert_eq!(answer.status(), StatusCode::OK);
        }
        // They are passed on after their answers, in any order.
        wait_until(&|| oneuptime.callers().len() == 2).await?;
        let mut callers = oneuptime.callers();
        callers.sort();
        assert_eq!(
            callers,
            [
                "GET /incoming-request-ingest/incoming-request/a-key OneUptime-Probe/19.0.0",
                "GET /incoming-request-ingest/incoming-request/a-key nightly-backup/2.1",
            ]
        );
        Ok(())
    }

    fn ingress_config() -> Result<ProbeConfig, Box<dyn std::error::Error>> {
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("PROBE_ID", "probe-ingress"),
            ("PROBE_KEY", "a-strong-random-ingress-key-456"),
        ]);
        Ok(ProbeConfig::from_env(&env, None)?)
    }

    fn ingress_state(
        retry_limit: u32,
        base_delay: Duration,
    ) -> Result<IngressState, Box<dyn std::error::Error>> {
        let cfg = ingress_config()?;
        let mut state = IngressState::new(&cfg, ProbeApiClient::new(&cfg)?)?;
        state.forward_retry_limit = retry_limit;
        state.forward_retry_base_delay = base_delay;
        Ok(state)
    }

    /// An upstream answering forwards with scripted statuses (then 200); returns
    /// its forward URL and the number of forwards it received.
    async fn scripted_upstream(
        statuses: &[StatusCode],
    ) -> Result<(String, Arc<AtomicUsize>), Box<dyn std::error::Error>> {
        #[derive(Clone)]
        struct Script(Arc<Mutex<VecDeque<StatusCode>>>, Arc<AtomicUsize>);
        async fn answer(State(script): State<Script>) -> StatusCode {
            script.1.fetch_add(1, Ordering::SeqCst);
            script.0.lock().pop_front().unwrap_or(StatusCode::OK)
        }
        let attempts = Arc::new(AtomicUsize::new(0));
        let script = Script(
            Arc::new(Mutex::new(statuses.iter().copied().collect())),
            Arc::clone(&attempts),
        );
        let app = Router::new()
            .route("/forward", get(answer))
            .with_state(script);
        Ok((format!("http://{}/forward", serve(app).await?), attempts))
    }

    #[derive(Clone, Default)]
    struct UpstreamState {
        received_headers: Arc<Mutex<Vec<(String, String)>>>,
        received_bodies: Arc<Mutex<Vec<Vec<u8>>>>,
        forward_attempts: Arc<AtomicUsize>,
        fail_first: Arc<AtomicUsize>,
        refuse_401: Arc<std::sync::atomic::AtomicBool>,
    }

    async fn spawn_upstream(st: UpstreamState) -> Result<String, Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/probe-ingest/monitor/pending-count",
                post(|| async { Json(json!({ "count": 17 })) }),
            )
            .route(
                "/incoming-request-ingest/incoming-request/{secretkey}",
                get(
                    |State(st): State<UpstreamState>, headers: HeaderMap| async move {
                        st.forward_attempts.fetch_add(1, Ordering::SeqCst);
                        *st.received_headers.lock() = headers
                            .iter()
                            .map(|(k, v)| {
                                (k.as_str().to_string(), v.to_str().unwrap_or("").to_string())
                            })
                            .collect();
                        if st.refuse_401.load(Ordering::SeqCst) {
                            return StatusCode::UNAUTHORIZED.into_response();
                        }
                        if st.fail_first.load(Ordering::SeqCst) > 0 {
                            st.fail_first.fetch_sub(1, Ordering::SeqCst);
                            return StatusCode::SERVICE_UNAVAILABLE.into_response();
                        }
                        StatusCode::OK.into_response()
                    },
                )
                .post(
                    |State(st): State<UpstreamState>, headers: HeaderMap, body: Bytes| async move {
                        st.forward_attempts.fetch_add(1, Ordering::SeqCst);
                        *st.received_headers.lock() = headers
                            .iter()
                            .map(|(k, v)| {
                                (k.as_str().to_string(), v.to_str().unwrap_or("").to_string())
                            })
                            .collect();
                        st.received_bodies.lock().push(body.to_vec());
                        StatusCode::OK.into_response()
                    },
                ),
            )
            .layer(DefaultBodyLimit::max(INGRESS_MAX_BODY_BYTES + 1))
            .with_state(st);

        Ok(format!("http://{}", serve(app).await?))
    }

    #[tokio::test]
    async fn control_router_and_incoming_request_ingress_forward(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let up = UpstreamState::default();
        let base_url = spawn_upstream(up.clone()).await?;
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", base_url.as_str()),
            ("PROBE_ID", "probe-ingress-1"),
            ("PROBE_KEY", "a-strong-random-ingress-key-123"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&cfg)?;

        // Control router endpoints
        let runtime = RuntimeState::new("probe", "OneUptime", "18.7.0", "dev");
        runtime.gate().open();
        let places = DevicePollPlaces::new(3);
        let round = places.begin_round();
        let poll = places.begin_poll("device-1", round.places(1).await?);
        round.more_are_due();

        let control_app = build_probe_control_router(
            runtime,
            ProbeControlState {
                client: client.clone(),
                device_poll_places: Arc::clone(&places),
            },
        );

        let live = control_app
            .clone()
            .oneshot(Request::builder().uri("/status/live").body(Body::empty())?)
            .await?;
        assert_eq!(live.status(), StatusCode::OK);

        let ready = control_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/status/ready")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(ready.status(), StatusCode::OK);

        let qs = control_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/metrics/queue-size")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(qs.status(), StatusCode::OK);
        let qs_json: serde_json::Value =
            serde_json::from_slice(&qs.into_body().collect().await?.to_bytes())?;
        assert_eq!(qs_json["queueSize"], json!(17));

        let ndp = control_app
            .oneshot(
                Request::builder()
                    .uri("/metrics/network-device-poll")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(ndp.status(), StatusCode::OK);
        let mut said: serde_json::Value =
            serde_json::from_slice(&ndp.into_body().collect().await?.to_bytes())?;
        assert!(said["saturatedForMs"].take().is_u64());
        assert_eq!(
            said,
            json!({
                "inUse": 1, "capacity": 3, "free": 2, "waiting": 0, "utilization": 0.3333,
                "isFetching": true, "saturatedForMs": null
            })
        );
        drop((round, poll));
        assert_eq!(
            places.status(),
            json!({
                "inUse": 0, "capacity": 3, "free": 3, "waiting": 0, "utilization": 0,
                "isFetching": false, "saturatedForMs": 0
            })
        );

        // IncomingRequestIngress POST preserves exact raw signed bytes + strips hop-by-hop + adds OneUptime-Probe-Id
        let mut ingress_state = IngressState::new(&cfg, client)?;
        ingress_state.forward_retry_base_delay = Duration::from_millis(5);
        ingress_state.max_body_bytes = 1024;
        let ingress_app = build_incoming_request_ingress_router(ingress_state);

        let raw_payload = b"{\"event\":\"ping\", \"sig\":1}";
        let resp = ingress_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/incoming-request/my-secret-key")
                    .header("x-signature", "sha256=abc")
                    .header("content-encoding", "gzip")
                    .header("connection", "keep-alive")
                    .body(Body::from(packed("gzip", raw_payload)?))?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::OK);

        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            up.received_bodies.lock().as_slice(),
            &[raw_payload.to_vec()]
        );
        let fwd_hdrs = up.received_headers.lock().clone();
        assert!(fwd_hdrs
            .iter()
            .any(|(k, v)| k == "oneuptime-probe-id" && v == "probe-ingress-1"));
        assert!(fwd_hdrs
            .iter()
            .any(|(k, v)| k == "x-signature" && v == "sha256=abc"));
        assert!(!fwd_hdrs.iter().any(|(k, _)| k == "content-encoding"));

        // Retry on 503 succeeds on retry
        up.fail_first.store(1, Ordering::SeqCst);
        let before = up.forward_attempts.load(Ordering::SeqCst);
        let hb = ingress_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/heartbeat/hb-secret")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(hb.status(), StatusCode::OK);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(up.forward_attempts.load(Ordering::SeqCst), before + 2);

        // Permanent 401 is not retried
        up.refuse_401.store(true, Ordering::SeqCst);
        let before_401 = up.forward_attempts.load(Ordering::SeqCst);
        let _ = ingress_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/heartbeat/bad-secret")
                    .body(Body::empty())?,
            )
            .await?;
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(up.forward_attempts.load(Ordering::SeqCst), before_401 + 1);

        // Body over limit rejected with 413
        let too_big = ingress_app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/incoming-request/k")
                    .body(Body::from(vec![b'x'; 2048]))?,
            )
            .await?;
        assert_eq!(too_big.status(), StatusCode::PAYLOAD_TOO_LARGE);

        assert!(is_permanent_ingress_refusal(StatusCode::UNAUTHORIZED));
        assert!(!is_permanent_ingress_refusal(StatusCode::TOO_MANY_REQUESTS));
        assert!(!is_permanent_ingress_refusal(StatusCode::REQUEST_TIMEOUT));
        assert!(!is_permanent_ingress_refusal(
            StatusCode::INTERNAL_SERVER_ERROR
        ));

        // Unregistered probe returns queueSize: 0; unreachable control plane returns 502;
        // blank secretKey rejected with 400; transport error retries with small backoff
        let unreg_env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", base_url.as_str()),
            ("PROBE_KEY", "a-strong-random-key-for-unreg-ing"),
            ("REGISTER_PROBE_KEY", "a-strong-random-register-ing"),
        ]);
        let unreg_client = ProbeApiClient::new(&ProbeConfig::from_env(&unreg_env, None)?)?;
        let unreg_rt = RuntimeState::new("probe", "OneUptime", "18.7.0", "dev");
        unreg_rt.gate().open();
        let unreg_ctrl = build_probe_control_router(
            unreg_rt,
            ProbeControlState {
                client: unreg_client,
                device_poll_places: DevicePollPlaces::new(4),
            },
        );
        let q0 = unreg_ctrl
            .oneshot(
                Request::builder()
                    .uri("/metrics/queue-size")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(q0.status(), StatusCode::OK);
        let q0_json: serde_json::Value =
            serde_json::from_slice(&q0.into_body().collect().await?.to_bytes())?;
        assert_eq!(q0_json["queueSize"], json!(0));

        let dead_env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("PROBE_ID", "probe-dead"),
            ("PROBE_KEY", "a-strong-random-key-for-dead-ing"),
        ]);
        let dead_cfg = ProbeConfig::from_env(&dead_env, None)?;
        let dead_client = ProbeApiClient::new(&dead_cfg)?;
        let dead_rt = RuntimeState::new("probe", "OneUptime", "18.7.0", "dev");
        dead_rt.gate().open();
        let dead_ctrl = build_probe_control_router(
            dead_rt,
            ProbeControlState {
                client: dead_client.clone(),
                device_poll_places: DevicePollPlaces::new(4),
            },
        );
        let q502 = dead_ctrl
            .oneshot(
                Request::builder()
                    .uri("/metrics/queue-size")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(q502.status(), StatusCode::BAD_GATEWAY);

        // Blank secret key -> 400; dead upstream forward transport retry with non-zero tiny delay
        let mut dead_ing_state = IngressState::new(&dead_cfg, dead_client)?;
        dead_ing_state.forward_retry_limit = 1;
        dead_ing_state.forward_retry_base_delay = Duration::from_millis(5);
        let dead_ing_app = build_incoming_request_ingress_router(dead_ing_state);
        let blank_res = dead_ing_app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/heartbeat/%20")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(blank_res.status(), StatusCode::BAD_REQUEST);

        let err_fwd = dead_ing_app
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/heartbeat/transport-err")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(err_fwd.status(), StatusCode::OK);
        tokio::time::sleep(Duration::from_millis(50)).await;
        Ok(())
    }

    #[tokio::test]
    async fn a_permanent_refusal_is_logged_and_not_retried() -> TestResult {
        let (url, attempts) = scripted_upstream(&[StatusCode::UNAUTHORIZED]).await?;
        let state = ingress_state(3, Duration::ZERO)?;
        let (logs, _guard) = capture_logs();
        forward_with_retry(
            &state,
            &url,
            reqwest::Method::GET,
            HeaderMap::new(),
            Bytes::new(),
        )
        .await;
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert_eq!(logs.count(FORWARD_REFUSED), 1);
        assert_eq!(logs.count("status=401 Unauthorized"), 1);
        Ok(())
    }

    #[tokio::test]
    async fn retryable_answers_are_logged_and_retried_at_once_without_a_backoff() -> TestResult {
        let (url, attempts) = scripted_upstream(&[StatusCode::SERVICE_UNAVAILABLE]).await?;
        let state = ingress_state(2, Duration::ZERO)?;
        let (logs, _guard) = capture_logs();
        forward_with_retry(
            &state,
            &url,
            reqwest::Method::GET,
            HeaderMap::new(),
            Bytes::new(),
        )
        .await;
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(logs.count(FORWARD_RETRYABLE), 1);
        assert_eq!(logs.count("attempt=0"), 1);
        assert_eq!(logs.count(FORWARD_GIVEN_UP), 0);
        Ok(())
    }

    #[tokio::test]
    async fn transport_errors_are_logged_for_every_attempt() -> TestResult {
        let state = ingress_state(1, Duration::from_millis(1))?;
        let (logs, _guard) = capture_logs();
        let url = "http://127.0.0.1:1/forward/0f1e2d3c4b5a69788796";
        forward_with_retry(
            &state,
            url,
            reqwest::Method::GET,
            HeaderMap::new(),
            Bytes::new(),
        )
        .await;
        assert_eq!(logs.count(FORWARD_FAILED), 2);
        // Neither the line nor the client's own words hold the monitor's key.
        assert_eq!(logs.count("url=\"http://127.0.0.1:1/forward/...8796\""), 2);
        let given_up = "http://127.0.0.1:1/forward/...8796 after 2 attempts";
        assert_eq!(logs.count(&format!("{FORWARD_GIVEN_UP} {given_up}")), 1);
        assert_eq!(logs.count("0f1e2d3c"), 0);
        assert_eq!(
            without_secret_key("http://a.example/in/short"),
            "http://a.example/in/..."
        );
        Ok(())
    }

    #[tokio::test]
    async fn another_method_is_answered_as_a_path_that_is_not_there() -> TestResult {
        let listener = build_incoming_request_ingress_router(ingress_state(0, Duration::ZERO)?);
        for path in ["/heartbeat/a-key", "/incoming-request/a-key", "/else"] {
            for method in [Method::PUT, Method::PATCH, Method::DELETE] {
                let request = Request::builder().method(&method).uri(path);
                let answer = listener.clone().oneshot(request.body(Body::empty())?);
                assert_eq!(
                    answer.await?.status(),
                    StatusCode::NOT_FOUND,
                    "{method} {path}"
                );
            }
        }
        Ok(())
    }

    /// While too many requests wait, the log says so at once, and then once a minute how many more
    /// were turned away (#18770).
    #[tokio::test(start_paused = true)]
    async fn requests_that_are_turned_away_are_counted_in_the_log() -> TestResult {
        let state = ingress_state(0, Duration::ZERO)?;
        let places = Arc::clone(&state.forward_concurrency);
        let all = INGRESS_MAX_IN_FLIGHT_FORWARDS as u32;
        let _held = places.acquire_many(all).await?;
        let listener = build_incoming_request_ingress_router(state);
        let (logs, _guard) = capture_logs();
        let said = |count: u64| logs.count(&format!("not forwarded: {count}."));
        for _ in 0..3 {
            let request = Request::builder().uri("/heartbeat/a-key");
            let answer = listener.clone().oneshot(request.body(Body::empty())?);
            assert_eq!(answer.await?.status(), StatusCode::SERVICE_UNAVAILABLE);
        }
        assert_eq!((said(1), said(2)), (1, 0));
        tokio::time::sleep(TURNED_AWAY_SAID_EVERY + Duration::from_secs(1)).await;
        assert_eq!((said(1), said(2)), (1, 1));
        // None in the next minute: nothing is said, and the next one is said at once again.
        tokio::time::sleep(TURNED_AWAY_SAID_EVERY).await;
        assert_eq!(logs.count(TURNED_AWAY), 2);
        let request = Request::builder().uri("/heartbeat/a-key");
        listener.oneshot(request.body(Body::empty())?).await?;
        assert_eq!((said(1), logs.count(TURNED_AWAY)), (2, 3));
        Ok(())
    }

    #[test]
    fn forward_headers_carry_only_a_usable_probe_id() {
        for probe_id in [None, Some(""), Some("bad\nid")] {
            let headers = build_forward_headers(&HeaderMap::new(), probe_id);
            assert!(headers.get("oneuptime-probe-id").is_none(), "{probe_id:?}");
        }
        let headers = build_forward_headers(&HeaderMap::new(), Some("probe-1"));
        assert_eq!(
            headers.get("oneuptime-probe-id").map(HeaderValue::as_bytes),
            Some(&b"probe-1"[..])
        );
    }

    #[test]
    fn a_forward_client_that_cannot_be_built_is_reported() -> TestResult {
        let cfg = ingress_config()?;
        // No TLS version is both at least 1.3 and at most 1.2.
        let impossible = Client::builder()
            .min_tls_version(reqwest::tls::Version::TLS_1_3)
            .max_tls_version(reqwest::tls::Version::TLS_1_2);
        let err =
            IngressState::with_forward_client_builder(&cfg, ProbeApiClient::new(&cfg)?, impossible)
                .err()
                .unwrap_or_default();
        assert!(
            err.starts_with("failed to build ingress forward HTTP client: "),
            "{err}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn ingress_rejects_path_traversal_ssrf_and_encodes_forward_segment() -> TestResult {
        let traversed = Arc::new(AtomicUsize::new(0));
        let hit_flag = Arc::clone(&traversed);
        let app = Router::new()
            .route(
                "/internal/admin",
                post(move || {
                    let flag = Arc::clone(&hit_flag);
                    async move {
                        flag.fetch_add(1, Ordering::SeqCst);
                        StatusCode::OK
                    }
                })
                .get(|| async { StatusCode::OK }),
            )
            .route(
                "/incoming-request-ingest/incoming-request/{secretkey}",
                post(|| async { StatusCode::OK }),
            );
        let base_url = format!("http://{}", serve(app).await?);
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", base_url.as_str()),
            ("PROBE_ID", "probe-ssrf-test"),
            ("PROBE_KEY", "a-strong-random-key-for-ssrf-test"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let state = IngressState::new(&cfg, ProbeApiClient::new(&cfg)?)?;
        let router = build_incoming_request_ingress_router(state);

        for malicious_uri in [
            "/incoming-request/..%2F..%2Finternal%2Fadmin",
            "/incoming-request/a%2Fb",
            "/incoming-request/key%3Fquery=1",
            "/incoming-request/key%23fragment",
            "/heartbeat/..%5Cinternal",
            "/heartbeat/..",
            "/incoming-request/valid%20space",
        ] {
            let resp = router
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri(malicious_uri)
                        .body(Body::from("pwn"))?,
                )
                .await?;
            assert_eq!(
                resp.status(),
                StatusCode::BAD_REQUEST,
                "malicious URI {malicious_uri} must be rejected"
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            traversed.load(Ordering::SeqCst),
            0,
            "traversal payload must never reach upstream internal endpoints"
        );

        // Defense-in-depth: build_ingress_forward_url encodes traversal chars as a single segment.
        let encoded_url = build_ingress_forward_url("https://ou.example.com", "../../admin?x=1");
        assert_eq!(
            encoded_url,
            "https://ou.example.com/incoming-request-ingest/incoming-request/..%2F..%2Fadmin%3Fx=1"
        );
        assert!(is_valid_ingress_secret_key(
            "550e8400-e29b-41d4-a716-446655440000"
        ));
        assert!(is_valid_ingress_secret_key("key_123-ABC"));
        assert!(!is_valid_ingress_secret_key(""));
        assert!(!is_valid_ingress_secret_key("../admin"));
        assert!(!is_valid_ingress_secret_key(&"a".repeat(257)));
        Ok(())
    }

    /// `body` as a service sends it that names `encoding`.
    fn packed(encoding: &str, body: &[u8]) -> io::Result<Vec<u8>> {
        match encoding {
            "gzip" => {
                let mut packing = GzEncoder::new(Vec::new(), Compression::default());
                packing.write_all(body)?;
                packing.finish()
            }
            "deflate" => {
                let mut packing = ZlibEncoder::new(Vec::new(), Compression::default());
                packing.write_all(body)?;
                packing.finish()
            }
            _ => Ok(body.to_vec()),
        }
    }

    /// A listener that passes on to `up`, whose bodies are at most `max_body_bytes` long.
    async fn listener_to(up: &UpstreamState, max_body_bytes: usize) -> TestResult<Router> {
        let url = spawn_upstream(up.clone()).await?;
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", url.as_str()),
            ("PROBE_ID", "probe-ingress"),
            ("PROBE_KEY", "a-strong-random-ingress-key-456"),
        ]);
        let config = ProbeConfig::from_env(&env, None)?;
        let mut state = IngressState::new(&config, ProbeApiClient::new(&config)?)?;
        state.max_body_bytes = max_body_bytes;
        state.forward_concurrency = Arc::new(Semaphore::new(4));
        Ok(build_incoming_request_ingress_router(state))
    }

    /// Sends `body` to `listener`: the status and what the answer says.
    async fn answer_to(
        listener: &Router,
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> TestResult<(StatusCode, String)> {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/heartbeat/a-key");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Body::from(body))?;
        let answer = listener.clone().oneshot(request).await?;
        let status = answer.status();
        let said = answer.into_body().collect().await?.to_bytes();
        Ok((status, String::from_utf8(said.to_vec())?))
    }

    #[tokio::test]
    async fn a_compressed_body_arrives_as_the_one_that_was_compressed() -> TestResult {
        let up = UpstreamState::default();
        let listener = listener_to(&up, INGRESS_MAX_BODY_BYTES).await?;
        let sent = [
            (
                "application/json",
                "{\"status\": \"down\",  \"job\": \"nightly\"}",
            ),
            (
                "application/x-www-form-urlencoded",
                "status=down&job=nightly",
            ),
            ("text/plain; charset=utf-8", "The nightly job is down."),
            (
                "application/cloudevents+json",
                "{ \"type\": \"job.failed\" }",
            ),
        ];
        for (encoding, (content_type, body)) in ["gzip", "deflate", "identity"]
            .into_iter()
            .flat_map(|encoding| sent.map(|sent| (encoding, sent)))
        {
            up.received_bodies.lock().clear();
            // Made of the body before it is packed, as OneUptime checks it.
            let signature = hex::encode(Sha256::digest(format!("a secret.{body}")));
            let headers = [
                ("content-encoding", encoding),
                ("content-type", content_type),
                ("x-oneuptime-signature", signature.as_str()),
            ];
            let answer = answer_to(&listener, &headers, packed(encoding, body.as_bytes())?).await?;
            assert_eq!(answer, (StatusCode::OK, "{}".to_owned()), "{encoding}");

            wait_until(&|| !up.received_bodies.lock().is_empty()).await?;
            assert_eq!(
                *up.received_bodies.lock(),
                [body.as_bytes()],
                "{encoding} {content_type}"
            );
            let arrived = up.received_headers.lock().clone();
            let header = |name: &str| {
                let mut named = arrived.iter().filter(|(key, _)| key == name);
                named.next().map(|(_, value)| value.clone())
            };
            assert_eq!(header("content-type").as_deref(), Some(content_type));
            assert_eq!(
                header("x-oneuptime-signature").as_deref(),
                Some(signature.as_str())
            );
            let length = body.len().to_string();
            assert_eq!(header("content-length").as_deref(), Some(length.as_str()));
            assert_ne!(header("content-encoding").as_deref(), Some("gzip"));
            assert_ne!(header("content-encoding").as_deref(), Some("deflate"));
        }

        // What only OneUptime unpacks goes on as it came, and says so.
        up.received_bodies.lock().clear();
        let headers = [("content-encoding", "br"), ("content-type", "text/plain")];
        let answer = answer_to(&listener, &headers, b"\x0b\x02\x80down\x03".to_vec()).await?;
        assert_eq!(answer.0, StatusCode::OK);
        wait_until(&|| !up.received_bodies.lock().is_empty()).await?;
        assert_eq!(*up.received_bodies.lock(), [b"\x0b\x02\x80down\x03"]);
        let arrived = up.received_headers.lock().clone();
        assert!(arrived.contains(&("content-encoding".to_owned(), "br".to_owned())));
        Ok(())
    }

    #[tokio::test]
    async fn a_body_that_oneuptime_refuses_is_refused_before_it_is_taken() -> TestResult {
        let up = UpstreamState::default();
        let listener = listener_to(&up, 1024).await?;
        let mut cut_off = packed("gzip", b"The nightly job is down.")?;
        cut_off.truncate(cut_off.len() - 12);
        let too_large = "What was sent is larger than the 1\u{a0}KB OneUptime takes in one request to this address";
        let not_packed = "The request body is not the gzip or deflate data its Content-Encoding header says it is";
        for (encoding, body, status, words) in [
            (
                "gzip",
                packed("gzip", &[b' '; 1025])?,
                StatusCode::PAYLOAD_TOO_LARGE,
                too_large,
            ),
            (
                "deflate",
                packed("deflate", &[b' '; 1025])?,
                StatusCode::PAYLOAD_TOO_LARGE,
                too_large,
            ),
            (
                "identity",
                vec![b' '; 1025],
                StatusCode::PAYLOAD_TOO_LARGE,
                too_large,
            ),
            ("gzip", cut_off, StatusCode::BAD_REQUEST, not_packed),
            (
                "deflate",
                b"{\"status\":\"down\"}".to_vec(),
                StatusCode::BAD_REQUEST,
                not_packed,
            ),
            (
                "compress",
                b"down".to_vec(),
                StatusCode::BAD_REQUEST,
                "unsupported content encoding: compress",
            ),
        ] {
            let answer = answer_to(&listener, &[("content-encoding", encoding)], body).await?;
            assert_eq!(answer.0, status, "{encoding}: {}", answer.1);
            assert!(answer.1.contains(words), "{encoding}: {}", answer.1);
        }
        assert_eq!(up.received_bodies.lock().len(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_body_that_is_not_the_json_it_says_it_is_is_refused_and_not_passed_on() -> TestResult
    {
        let up = UpstreamState::default();
        let listener = listener_to(&up, INGRESS_MAX_BODY_BYTES).await?;
        let not_json = "The request body is not valid JSON";
        let character_set = "The request body is in a character set OneUptime does not read";
        for (content_type, encoding, body, status, words) in [
            (
                "application/json",
                "identity",
                r#"{"status": "down""#,
                StatusCode::BAD_REQUEST,
                not_json,
            ),
            (
                "application/json; charset=utf-8",
                "gzip",
                "status=down",
                StatusCode::BAD_REQUEST,
                not_json,
            ),
            (
                "application/json",
                "deflate",
                r#""down""#,
                StatusCode::BAD_REQUEST,
                not_json,
            ),
            (
                "application/json; charset=no-such-set",
                "identity",
                "{}",
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                character_set,
            ),
        ] {
            let headers = [
                ("content-type", content_type),
                ("content-encoding", encoding),
            ];
            let answer = answer_to(&listener, &headers, packed(encoding, body.as_bytes())?).await?;
            assert_eq!(answer.0, status, "{body}: {}", answer.1);
            assert!(answer.1.contains(words), "{body}: {}", answer.1);
        }
        assert_eq!(up.received_bodies.lock().len(), 0);

        // What OneUptime takes goes on: a text that is no JSON, bytes, and a request without a body.
        for (content_type, body) in [
            ("text/plain", r#"{"status": "#),
            ("application/octet-stream", "\u{1}\u{2}"),
            ("application/json", ""),
        ] {
            up.received_bodies.lock().clear();
            let headers = [("content-type", content_type)];
            let answer = answer_to(&listener, &headers, body.as_bytes().to_vec()).await?;
            assert_eq!(answer, (StatusCode::OK, "{}".to_owned()), "{content_type}");
            wait_until(&|| !up.received_bodies.lock().is_empty()).await?;
            assert_eq!(*up.received_bodies.lock(), [body.as_bytes()]);
        }
        Ok(())
    }

    /// Whoever sends to the listener looks up on this page what its answers mean.
    #[tokio::test]
    async fn the_page_in_each_language_names_each_refusal_of_the_listener() -> TestResult {
        let listener = listener_to(&UpstreamState::default(), 1024).await?;
        // Another method, and one too many of those that wait.
        let mut refusals = vec![StatusCode::NOT_FOUND, StatusCode::SERVICE_UNAVAILABLE];
        for (content_type, body, status) in [
            ("application/json", "{".to_owned(), StatusCode::BAD_REQUEST),
            (
                "application/json; charset=no-such-set",
                "{}".to_owned(),
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ),
            (
                "text/plain",
                " ".repeat(1025),
                StatusCode::PAYLOAD_TOO_LARGE,
            ),
        ] {
            let headers = [("content-type", content_type)];
            let answer = answer_to(&listener, &headers, body.into_bytes()).await?;
            assert_eq!(answer.0, status, "{content_type}: {}", answer.1);
            refusals.push(status);
        }

        let content = "../../../packages/App/FeatureSet/Docs/Content";
        let content = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(content);
        let mut languages = 0;
        for language in std::fs::read_dir(content)? {
            let page = language?.path().join("probe/incoming-request-ingress.md");
            if !page.is_file() {
                continue;
            }
            languages += 1;
            let text = std::fs::read_to_string(&page)?;
            for refusal in &refusals {
                let named = text.contains(&format!("`{}`", refusal.as_str()));
                assert!(named, "{refusal}: {}", page.display());
            }
        }
        assert!(languages >= 17, "{languages}");
        Ok(())
    }

    #[tokio::test]
    async fn a_body_has_places_for_what_it_is_when_it_is_unpacked() -> TestResult {
        let up = UpstreamState::default();
        let listener = listener_to(&up, INGRESS_MAX_BODY_BYTES).await?;
        // The listener has four places here.
        for (mib, status) in [(4, StatusCode::SERVICE_UNAVAILABLE), (3, StatusCode::OK)] {
            let body = packed("gzip", &vec![b' '; mib * BODY_BYTES_PER_PLACE])?;
            let answer = answer_to(&listener, &[("content-encoding", "gzip")], body).await?;
            assert_eq!(answer.0, status, "{mib}: {}", answer.1);
        }
        wait_until(&|| !up.received_bodies.lock().is_empty()).await?;
        let lengths: Vec<usize> = up.received_bodies.lock().iter().map(Vec::len).collect();
        assert_eq!(lengths, [3 * BODY_BYTES_PER_PLACE]);
        Ok(())
    }

    #[tokio::test]
    async fn ingress_accepts_bodies_above_axum_2mib_default_up_to_50mib_and_bounds_concurrency(
    ) -> TestResult {
        let up = UpstreamState::default();
        let base_url = spawn_upstream(up.clone()).await?;
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", base_url.as_str()),
            ("PROBE_ID", "probe-large-body"),
            ("PROBE_KEY", "a-strong-random-key-for-large-body"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let state = IngressState::new(&cfg, ProbeApiClient::new(&cfg)?)?;
        let sem = Arc::clone(&state.forward_concurrency);
        let router = build_incoming_request_ingress_router(state);

        // 3 MiB payload exceeds Axum's default 2 MiB extractor cap, must succeed (200 OK).
        let three_mib = vec![b'a'; 3 * 1024 * 1024];
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/incoming-request/550e8400-e29b-41d4-a716-446655440000")
                    .body(Body::from(three_mib.clone()))?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::OK);

        // Wait for background forward to complete and verify exact body size arrived.
        for _ in 0..40 {
            if !up.received_bodies.lock().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(
            up.received_bodies.lock().first().map(Vec::len),
            Some(three_mib.len())
        );

        // Exhaust concurrency permits -> ingress responds 503 instead of spawning unbounded tasks.
        let held = sem
            .acquire_many(INGRESS_MAX_IN_FLIGHT_FORWARDS as u32)
            .await?;
        let saturated = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/incoming-request/550e8400-e29b-41d4-a716-446655440000")
                    .body(Body::from("overflow"))?,
            )
            .await?;
        assert_eq!(saturated.status(), StatusCode::SERVICE_UNAVAILABLE);
        drop(held);

        // Once permits are released, requests succeed again.
        let recovered = router
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/heartbeat/550e8400-e29b-41d4-a716-446655440000")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(recovered.status(), StatusCode::OK);
        Ok(())
    }
}
