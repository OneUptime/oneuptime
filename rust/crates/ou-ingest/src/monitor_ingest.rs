//! Phase 3.5 (#13719): `ServerMonitorIngest` and `IncomingRequestIngest`
//! (header sanitization, webhook signature masking, all 5 inline verification
//! handshakes, edge secret gate, job coalescing, and 503 backpressure).

use crate::auth::{JobEnqueuer, MemoryJobEnqueuer, REDACTED};
use crate::probe_ingest::WrongKeyLimiter;
use crate::secondary::LARGE_BODY_LIMIT;
use crate::wire::{
    ct_eq_bytes, decode_http_body, header_str, json_error, json_error_with_retry_after, sha256_hex,
    wrong_key_client, ClientPeer, WireCodecError,
};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{SecondsFormat, Utc};
use ou_http_kit::{
    verify_sha256_signature, verify_slack_signature, verify_timestamped_v1, CLUSTER_KEY_HEADER,
};
use ou_jobs::EnqueueJob;
use ou_monitor::ingest_jobs::{ingest_job, jobs};
use ou_security::ClientIpResolver;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// Maximum length preserved from `x-oneuptime-agent-version`.
pub const MAX_AGENT_VERSION_LENGTH: usize = 128;
/// Retry-After seconds returned on 503 queue failure.
pub const MONITOR_INGEST_RETRY_AFTER_SECS: u64 = 5;
/// Maximum presented secrets hashed from one incoming request.
pub const MAX_PRESENTED_SECRETS: usize = 10;
/// Maximum verification token/challenge length echoed in handshakes.
pub const MAX_VERIFICATION_TOKEN_LEN: usize = 512;
/// Maximum DNS hostname length echoed in CloudEvents `WebHook-Allowed-Origin`.
pub const MAX_VERIFICATION_ORIGIN_LEN: usize = 253;
/// Redacted sentinel for masked third-party webhook signature headers.
pub const REDACTED_VALUE: &str = "[REDACTED]";

/// Node's answer to an `application/json` body that is not a JSON object or
/// array (RequestBodyRefusal's invalidJson).
pub const INVALID_JSON_BODY_MESSAGE: &str = "The request body is not valid JSON, so this did not finish. Check the JSON, and that the Content-Type header names what the body is, then send the request again.";

/// Node's refusal when a monitor whose project requires a secret gets a
/// request that presents none (INCOMING_REQUEST_SECRET_MISSING_MESSAGE).
pub const INCOMING_REQUEST_SECRET_MISSING_MESSAGE: &str = "This project requires a secret on every incoming request. Send one of the project's incoming request secrets in the X-OneUptime-Secret header or as a Bearer token in the Authorization header, or sign the request with one (X-OneUptime-Signature). Whoever manages them finds them under Monitors > Settings > Inbound Webhook Secrets.";

/// Node's refusal when what a request presents is not one of the project's
/// secrets, or its signature was not made with one
/// (INCOMING_REQUEST_SECRET_NOT_RECOGNIZED_MESSAGE).
pub const INCOMING_REQUEST_SECRET_NOT_RECOGNIZED_MESSAGE: &str = "The secret sent with this request is not one of this project's incoming request secrets that this monitor accepts, or its signature was not made with one. Check the value in the X-OneUptime-Secret header, the Authorization header or the signature against Monitors > Settings > Inbound Webhook Secrets, where whoever manages them can also create a new one.";

/// Node's refusal when the only signatures a request carries were made too
/// far from now to be checked (INCOMING_REQUEST_SIGNATURE_EXPIRED_MESSAGE).
pub const INCOMING_REQUEST_SIGNATURE_EXPIRED_MESSAGE: &str = "This request's signature was made more than 5 minutes away from OneUptime's clock, so it is refused: a request someone captured cannot be sent again later. Sign each request when you send it, with the current time, and check the sender's clock.";

/// How far from now a signature's time may be
/// (INCOMING_REQUEST_SIGNATURE_TOLERANCE_SECONDS).
const SIGNATURE_TOLERANCE_SECS: i64 = 300;

// ============================================================================
// 1. ServerMonitorIngest & IncomingRequestIngest State Models
// ============================================================================

/// Registered server monitor configuration (keyed by secret key).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerMonitorRecord {
    /// Monitor ID.
    pub monitor_id: String,
    /// Server monitor secret key.
    pub secret_key: String,
    /// Process filters watched by this monitor's criteria.
    pub watched_processes: Vec<String>,
}

/// The monitor's secret key is a credential: never printed.
impl std::fmt::Debug for ServerMonitorRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerMonitorRecord")
            .field("monitor_id", &self.monitor_id)
            .field("secret_key", &REDACTED)
            .field("watched_processes", &self.watched_processes)
            .finish()
    }
}

/// Incoming request monitor secret policy enforced at the edge.
#[derive(Clone, PartialEq, Eq)]
pub struct IncomingRequestMonitorPolicy {
    /// Monitor ID.
    pub monitor_id: String,
    /// URL secret key (`:secretkey`).
    pub secret_key: String,
    /// Whether this project requires an incoming request secret (`X-OneUptime-Secret`,
    /// `Authorization: Bearer`, or HMAC webhook signature).
    pub require_secret: bool,
    /// Raw active project secrets (hashed to SHA-256 for header checks and used for HMAC).
    pub project_secrets: Vec<String>,
    /// Whether pending jobs for this monitor should coalesce via idempotency key.
    pub coalesce_pending: bool,
}

/// The monitor's key and its project's secrets are credentials: never printed.
impl std::fmt::Debug for IncomingRequestMonitorPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IncomingRequestMonitorPolicy")
            .field("monitor_id", &self.monitor_id)
            .field("secret_key", &REDACTED)
            .field("require_secret", &self.require_secret)
            .field("project_secrets", &self.project_secrets.len())
            .field("coalesce_pending", &self.coalesce_pending)
            .finish()
    }
}

/// Shared runtime state for `ServerMonitorIngest` and `IncomingRequestIngest`.
#[derive(Debug, Clone)]
pub struct MonitorIngestState {
    /// Registered server monitors.
    pub server_monitors: Arc<RwLock<Vec<ServerMonitorRecord>>>,
    /// Registered incoming request monitors.
    pub incoming_monitors: Arc<RwLock<Vec<IncomingRequestMonitorPolicy>>>,
    /// Pluggable job enqueuer (`PgJobEnqueuer` or `MemoryJobEnqueuer`).
    pub job_enqueuer: Arc<dyn JobEnqueuer>,
    /// Brute-force wrong-secret limiter for incoming request edge gate.
    pub wrong_secret_limiter: Arc<WrongKeyLimiter>,
    /// Who a wrong secret is counted for (`TRUSTED_PROXY_HOPS`).
    pub client_ip: ClientIpResolver,
}

impl MonitorIngestState {
    /// Creates a new `MonitorIngestState`.
    pub fn new(job_enqueuer: Arc<dyn JobEnqueuer>) -> Self {
        Self {
            server_monitors: Arc::new(RwLock::new(Vec::new())),
            incoming_monitors: Arc::new(RwLock::new(Vec::new())),
            job_enqueuer,
            wrong_secret_limiter: Arc::new(WrongKeyLimiter::new(5, Duration::from_secs(60))),
            client_ip: ClientIpResolver::default(),
        }
    }

    /// Creates an in-memory `MonitorIngestState` for tests.
    pub fn in_memory() -> (Self, Arc<MemoryJobEnqueuer>) {
        let jobs = Arc::new(MemoryJobEnqueuer::new());
        (Self::new(jobs.clone()), jobs)
    }

    /// Registers a server monitor record.
    pub fn register_server_monitor(&self, rec: ServerMonitorRecord) {
        let mut guard = self.server_monitors.write();
        guard.retain(|m| m.monitor_id != rec.monitor_id);
        guard.push(rec);
    }

    /// Registers an incoming request monitor policy.
    pub fn register_incoming_monitor(&self, policy: IncomingRequestMonitorPolicy) {
        let mut guard = self.incoming_monitors.write();
        guard.retain(|m| m.monitor_id != policy.monitor_id);
        guard.push(policy);
    }

    fn find_server_monitor(&self, secret_key: &str) -> Option<ServerMonitorRecord> {
        let guard = self.server_monitors.read();
        for rec in guard.iter() {
            if ct_eq_bytes(rec.secret_key.as_bytes(), secret_key.as_bytes()) {
                return Some(rec.clone());
            }
        }
        None
    }

    fn find_incoming_monitor(&self, secret_key: &str) -> Option<IncomingRequestMonitorPolicy> {
        let guard = self.incoming_monitors.read();
        for rec in guard.iter() {
            if ct_eq_bytes(rec.secret_key.as_bytes(), secret_key.as_bytes()) {
                return Some(rec.clone());
            }
        }
        None
    }
}

/// Builds the Axum router mounting `ServerMonitorIngest` under
/// `["/server-monitor-ingest", "/"]` and `IncomingRequestIngest` under
/// `["/incoming-request-ingest", "/"]`.
pub fn router(state: MonitorIngestState) -> Router {
    let server_mon = Router::new()
        .route(
            "/server-monitor/secret-key/verify/{secretkey}",
            get(verify_server_monitor_secret),
        )
        .route(
            "/server-monitor/response/ingest/{secretkey}",
            post(ingest_server_monitor_response),
        )
        .with_state(state.clone());

    let incoming_req = Router::new()
        .route(
            "/incoming-request/{secretkey}",
            post(handle_incoming_request)
                .get(handle_incoming_request)
                .options(handle_incoming_request),
        )
        .with_state(state);

    Router::new()
        .nest("/server-monitor-ingest", server_mon.clone())
        .merge(server_mon)
        .nest("/incoming-request-ingest", incoming_req.clone())
        .merge(incoming_req)
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
}

// ============================================================================
// 2. ServerMonitorIngest Handlers
// ============================================================================

async fn verify_server_monitor_secret(
    State(state): State<MonitorIngestState>,
    Path(secret_key): Path<String>,
) -> Response {
    let trimmed = secret_key.trim();
    if trimmed.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Invalid Secret Key");
    }
    let Some(monitor) = state.find_server_monitor(trimmed) else {
        return json_error(StatusCode::BAD_REQUEST, "Monitor not found");
    };
    (
        StatusCode::OK,
        Json(json!({ "watchedProcesses": monitor.watched_processes })),
    )
        .into_response()
}

async fn ingest_server_monitor_response(
    State(state): State<MonitorIngestState>,
    Path(secret_key): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let trimmed_key = secret_key.trim();
    if trimmed_key.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Invalid Secret Key");
    }

    let decoded = match decode_http_body(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)
    {
        Ok(b) => b,
        Err(WireCodecError::TooLarge { max_bytes }) => {
            return json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("Payload exceeds {max_bytes} bytes."),
            )
        }
        Err(err) => return json_error(StatusCode::BAD_REQUEST, err.to_string()),
    };

    let mut payload: Value = match serde_json::from_slice(&decoded) {
        Ok(Value::Object(obj)) => Value::Object(obj),
        Ok(_) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Request body must be a JSON object.",
            )
        }
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "Invalid JSON payload."),
    };

    // Copy `x-oneuptime-agent-version` (<= 128 chars) onto nested `serverMonitorResponse.agentVersion` if absent.
    if let Some(raw_ver) = header_str(&headers, "x-oneuptime-agent-version")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let version: String = raw_ver.chars().take(MAX_AGENT_VERSION_LENGTH).collect();
        if let Some(nested) = payload
            .get_mut("serverMonitorResponse")
            .and_then(Value::as_object_mut)
        {
            let already_set = nested
                .get("agentVersion")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            if !already_set {
                nested.insert("agentVersion".to_string(), json!(version));
            }
        }
    }

    let job = EnqueueJob::new(
        "server-monitor-ingest",
        json!({
            "secretKey": trimmed_key,
            "serverMonitorResponse": payload,
            "receivedAt": Utc::now().to_rfc3339(),
        }),
    );

    match state.job_enqueuer.enqueue(&job).await {
        Ok(_) => (StatusCode::OK, Json(json!({}))).into_response(),
        Err(_) => json_error_with_retry_after(
            StatusCode::SERVICE_UNAVAILABLE,
            "OneUptime's monitoring queue is temporarily unavailable. Retry this server monitor report shortly.",
            MONITOR_INGEST_RETRY_AFTER_SECS,
        ),
    }
}

// ============================================================================
// 3. Header Sanitization, Signature Masking & All 5 Webhook Verifications
// ============================================================================

/// Result of sanitizing incoming request headers before queueing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedIncomingHeaders {
    /// Headers safe to store/queue (cluster key & `X-OneUptime-Secret` removed;
    /// third-party signatures masked with `[REDACTED]`).
    pub safe_headers: HashMap<String, String>,
    /// Deduplicated SHA-256 hex digests of presented `X-OneUptime-Secret` / Bearer secrets.
    pub presented_secret_hashes: Vec<String>,
}

/// Strips cluster-key headers, `X-OneUptime-Secret`, and `X-OneUptime-Signature`,
/// replaces presented secrets with SHA-256 hex hashes, and masks third-party
/// webhook signatures (`X-Hub-Signature*`, `X-Slack-Signature`, `Stripe-Signature`).
pub fn sanitize_incoming_headers(headers: &HeaderMap) -> SanitizedIncomingHeaders {
    let mut safe_headers = HashMap::new();
    let mut presented_hashes = Vec::new();
    let mut seen_hashes = HashSet::new();

    for (name, value) in headers {
        let Ok(val_str) = value.to_str() else {
            continue;
        };
        let lower = name.as_str().to_ascii_lowercase();

        // Never forward internal cluster key headers into monitor payloads
        if lower == "x-oneuptime-cluster-key" || lower == CLUSTER_KEY_HEADER {
            continue;
        }

        // Hash X-OneUptime-Secret (and comma-joined proxy duplicates) and strip header
        if lower == "x-oneuptime-secret" {
            record_secret_candidates(val_str, &mut presented_hashes, &mut seen_hashes);
            continue;
        }

        // Strip OneUptime's own signature header
        if lower == "x-oneuptime-signature" {
            continue;
        }

        // Extract Bearer token candidate from Authorization (keep header for criteria; worker masks if matched)
        if lower == "authorization" {
            if let Some(token) = incoming_bearer_token(val_str) {
                present_secret(token, &mut presented_hashes, &mut seen_hashes);
            }
        }

        // Mask third-party webhook signature headers so stored payloads cannot be replayed
        if matches!(
            lower.as_str(),
            "x-hub-signature" | "x-hub-signature-256" | "x-slack-signature" | "stripe-signature"
        ) {
            safe_headers.insert(lower, REDACTED_VALUE.to_string());
            continue;
        }

        safe_headers.insert(lower, val_str.to_string());
    }

    SanitizedIncomingHeaders {
        safe_headers,
        presented_secret_hashes: presented_hashes,
    }
}

fn record_secret_candidates(raw: &str, out: &mut Vec<String>, seen: &mut HashSet<String>) {
    let mut candidates = vec![raw];
    if raw.contains(',') {
        candidates.extend(raw.split(','));
    }
    for cand in candidates {
        present_secret(cand, out, seen);
    }
}

/// Adds a presented secret's hash, as Node's `hashAll` does: at most
/// `MAX_PRESENTED_SECRETS`, none for a blank one, and each hash once.
fn present_secret(secret: &str, out: &mut Vec<String>, seen: &mut HashSet<String>) {
    let trimmed = secret.trim();
    if out.len() >= MAX_PRESENTED_SECRETS || trimmed.is_empty() {
        return;
    }
    let digest = sha256_hex(trimmed.as_bytes());
    if seen.insert(digest.clone()) {
        out.push(digest);
    }
}

/// The token of `Authorization: Bearer <token>` as Node's `getBearerToken`
/// reads it: the scheme in any case, then any whitespace, then the token.
fn incoming_bearer_token(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    let scheme = trimmed.get(..6)?;
    let rest = &trimmed[6..];
    (scheme.eq_ignore_ascii_case("bearer") && rest.starts_with(char::is_whitespace))
        .then(|| rest.trim())
}

/// Recognized inline webhook verification handshake provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationProvider {
    /// Azure Event Grid (`SubscriptionValidationEvent`).
    AzureEventGrid,
    /// Slack Events API (`url_verification`).
    Slack,
    /// Microsoft Graph change notifications (`?validationToken=`).
    MicrosoftGraph,
    /// Okta event hooks (`X-Okta-Verification-Challenge`).
    Okta,
    /// CloudEvents 1.0 webhook abuse protection (`OPTIONS` `WebHook-Request-Origin`).
    CloudEvents,
}

impl VerificationProvider {
    /// The provider as Node names it (`WebhookVerificationProvider`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AzureEventGrid => "Azure Event Grid",
            Self::Slack => "Slack",
            Self::MicrosoftGraph => "Microsoft Graph",
            Self::Okta => "Okta",
            Self::CloudEvents => "CloudEvents",
        }
    }
}

/// Response payload & headers for a recognized webhook verification handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationAnswer {
    /// Matched provider.
    pub provider: VerificationProvider,
    /// Optional JSON response body.
    pub json_body: Option<Value>,
    /// Optional `text/plain` response body.
    pub text_body: Option<String>,
    /// Extra protocol headers (`WebHook-Allowed-Origin`, `WebHook-Allowed-Rate`, `Allow`).
    pub extra_headers: Vec<(String, String)>,
}

impl VerificationAnswer {
    /// Converts the verification answer into an HTTP 200 response with `no-store` and `nosniff`.
    pub fn into_response(self) -> Response {
        let mut resp = if let Some(j) = self.json_body {
            (StatusCode::OK, Json(j)).into_response()
        } else if let Some(t) = self.text_body {
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                t,
            )
                .into_response()
        } else {
            StatusCode::OK.into_response()
        };

        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        resp.headers_mut().insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        for (k, v) in self.extra_headers {
            if let (Ok(hn), Ok(hv)) = (
                header::HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(&v),
            ) {
                resp.headers_mut().insert(hn, hv);
            }
        }
        resp
    }
}

/// Recognizes all 5 supported inline webhook verification handshakes.
pub fn recognize_webhook_verification(
    method: &Method,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
    parsed_body: &Value,
    raw_body_empty: bool,
) -> Option<VerificationAnswer> {
    match *method {
        Method::POST => recognize_event_grid(headers, parsed_body)
            .or_else(|| recognize_slack(parsed_body))
            .or_else(|| recognize_microsoft_graph(query, raw_body_empty)),
        Method::GET => recognize_okta(headers),
        Method::OPTIONS => recognize_cloudevents(headers),
        _ => None,
    }
}

fn is_opaque_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_VERIFICATION_TOKEN_LEN
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
        })
}

fn is_graph_text_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_VERIFICATION_TOKEN_LEN
        && s.trim() == s
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b' ' | b'.'
                        | b'_'
                        | b'~'
                        | b'+'
                        | b'/'
                        | b'='
                        | b':'
                        | b';'
                        | b','
                        | b'('
                        | b')'
                        | b'@'
                        | b'!'
                        | b'?'
                        | b'#'
                        | b'*'
                        | b'$'
                        | b'%'
                        | b'['
                        | b']'
                        | b'{'
                        | b'}'
                        | b'|'
                        | b'^'
                        | b'-'
                )
        })
}

fn is_valid_hostname(s: &str) -> bool {
    if s.is_empty() || s.len() > MAX_VERIFICATION_ORIGIN_LEN {
        return false;
    }
    s.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

fn recognize_event_grid(headers: &HeaderMap, body: &Value) -> Option<VerificationAnswer> {
    if header_str(headers, "aeg-event-type")?.trim() != "SubscriptionValidation" {
        return None;
    }
    let arr = body.as_array()?;
    if arr.len() != 1 {
        return None;
    }
    let ev = arr[0].as_object()?;
    if ev.get("eventType").and_then(Value::as_str)?
        != "Microsoft.EventGrid.SubscriptionValidationEvent"
    {
        return None;
    }
    let code = ev
        .get("data")
        .and_then(Value::as_object)?
        .get("validationCode")
        .and_then(Value::as_str)?;
    if !is_opaque_token(code) {
        return None;
    }
    Some(VerificationAnswer {
        provider: VerificationProvider::AzureEventGrid,
        json_body: Some(json!({ "validationResponse": code })),
        text_body: None,
        extra_headers: Vec::new(),
    })
}

fn recognize_slack(body: &Value) -> Option<VerificationAnswer> {
    let obj = body.as_object()?;
    if obj.get("type").and_then(Value::as_str)? != "url_verification" {
        return None;
    }
    let challenge = obj.get("challenge").and_then(Value::as_str)?;
    if !is_opaque_token(challenge) {
        return None;
    }
    Some(VerificationAnswer {
        provider: VerificationProvider::Slack,
        json_body: Some(json!({ "challenge": challenge })),
        text_body: None,
        extra_headers: Vec::new(),
    })
}

fn recognize_microsoft_graph(
    query: &HashMap<String, String>,
    raw_body_empty: bool,
) -> Option<VerificationAnswer> {
    if !raw_body_empty {
        return None;
    }
    let token = query.get("validationToken")?;
    if !is_graph_text_token(token) {
        return None;
    }
    Some(VerificationAnswer {
        provider: VerificationProvider::MicrosoftGraph,
        json_body: None,
        text_body: Some(token.clone()),
        extra_headers: Vec::new(),
    })
}

fn recognize_okta(headers: &HeaderMap) -> Option<VerificationAnswer> {
    let challenge = header_str(headers, "x-okta-verification-challenge")?.trim();
    if !is_opaque_token(challenge) {
        return None;
    }
    Some(VerificationAnswer {
        provider: VerificationProvider::Okta,
        json_body: Some(json!({ "verification": challenge })),
        text_body: None,
        extra_headers: Vec::new(),
    })
}

fn recognize_cloudevents(headers: &HeaderMap) -> Option<VerificationAnswer> {
    if header_str(headers, "access-control-request-method").is_some() {
        return None;
    }
    let origin = header_str(headers, "webhook-request-origin")?.trim();
    if !is_valid_hostname(origin) {
        return None;
    }
    Some(VerificationAnswer {
        provider: VerificationProvider::CloudEvents,
        json_body: None,
        text_body: None,
        extra_headers: vec![
            ("WebHook-Allowed-Origin".to_string(), origin.to_string()),
            ("WebHook-Allowed-Rate".to_string(), "*".to_string()),
            ("Allow".to_string(), "GET, POST, OPTIONS".to_string()),
        ],
    })
}

// ============================================================================
// 4. IncomingRequestIngest Handler (`POST|GET|OPTIONS /incoming-request/{secretkey}`)
// ============================================================================

async fn handle_incoming_request(
    State(state): State<MonitorIngestState>,
    method: Method,
    Path(secret_key): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let trimmed_key = secret_key.trim();
    if trimmed_key.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Invalid Secret Key");
    }

    let decoded = match decode_http_body(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)
    {
        Ok(b) => b,
        Err(WireCodecError::TooLarge { max_bytes }) => {
            return json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("Incoming request body exceeds {max_bytes} bytes."),
            )
        }
        Err(err) => return json_error(StatusCode::BAD_REQUEST, err.to_string()),
    };

    let Some(parsed_body) = parse_incoming_body(&headers, &decoded) else {
        return json_error(StatusCode::BAD_REQUEST, INVALID_JSON_BODY_MESSAGE);
    };
    let raw_empty = decoded.is_empty();
    let sanitized = sanitize_incoming_headers(&headers);

    let verification =
        recognize_webhook_verification(&method, &headers, &query, &parsed_body, raw_empty);

    // Edge secret gate enforcement when monitor requires a secret
    let monitor_policy = state.find_incoming_monitor(trimmed_key);
    let mut signed_secret_hash: Option<String> = None;

    if let Some(ref policy) = monitor_policy {
        if policy.require_secret {
            let bucket = wrong_key_client(&headers, peer, &state.client_ip)
                .map(|client| format!("incoming-secret:{client}:{trimmed_key}"));

            if let Some(retry_after) = bucket
                .as_deref()
                .and_then(|bucket| state.wrong_secret_limiter.check_blocked(bucket))
            {
                return json_error_with_retry_after(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Too many invalid incoming request secrets. Try again later.",
                    retry_after,
                );
            }

            let project_hashes: Vec<String> = policy
                .project_secrets
                .iter()
                .map(|s| sha256_hex(s.trim().as_bytes()))
                .collect();

            let header_matched = sanitized.presented_secret_hashes.iter().any(|ph| {
                project_hashes
                    .iter()
                    .any(|eh| ct_eq_bytes(ph.as_bytes(), eh.as_bytes()))
            });

            if !header_matched {
                signed_secret_hash =
                    verify_incoming_webhook_signature(&headers, &decoded, &policy.project_secrets);
            }

            if !header_matched && signed_secret_hash.is_none() {
                // Track wrong secret attempts for brute-force 429 protection
                if let (Some(first_wrong), Some(bucket)) =
                    (sanitized.presented_secret_hashes.first(), bucket.as_deref())
                {
                    if let Some(retry_after) = state
                        .wrong_secret_limiter
                        .record_wrong_key(bucket, first_wrong)
                    {
                        return json_error_with_retry_after(
                            StatusCode::TOO_MANY_REQUESTS,
                            "Too many invalid incoming request secrets. Try again later.",
                            retry_after,
                        );
                    }
                }
                return json_error(
                    StatusCode::UNAUTHORIZED,
                    incoming_secret_refusal(&sanitized.presented_secret_hashes, &headers),
                );
            }
        }
    }

    // CloudEvents OPTIONS validation does not enqueue a monitor heartbeat
    let is_for_monitor = method != Method::OPTIONS;
    if is_for_monitor {
        let mut all_hashes = sanitized.presented_secret_hashes.clone();
        // A signature is checked only when no presented secret matched, so
        // the secret it was made with is never among them already.
        all_hashes.extend(signed_secret_hash.clone());
        // On MonitorIngest, in Node's fields (`IncomingRequestIngestJobData`),
        // for ou-monitor's IncomingRequestJob. Each request is a job of its
        // own, as Node queues them with coalescing off: a job waiting under
        // an idempotency key keeps the oldest request and drops the newer
        // ones, where Node's coalescing keeps the newest.
        let mut data = json!({
            "secretKey": trimmed_key,
            "requestHeaders": sanitized.safe_headers,
            "requestBody": parsed_body,
            "requestMethod": method.as_str(),
            "ingestionTimestamp": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            "presentedSecretHashes": all_hashes,
        });
        if let Some(answer) = &verification {
            data["answeredVerification"] = json!(answer.provider.as_str());
        }
        let job = ingest_job(jobs::INCOMING_REQUEST_INGEST, data);

        if state.job_enqueuer.enqueue(&job).await.is_err() {
            return json_error_with_retry_after(
                StatusCode::SERVICE_UNAVAILABLE,
                "This request could not be queued for its monitor. Send it again.",
                MONITOR_INGEST_RETRY_AFTER_SECS,
            );
        }
    }

    if let Some(answer) = verification {
        return answer.into_response();
    }

    (StatusCode::OK, Json(json!({}))).into_response()
}

/// What a monitor whose project requires a secret answers a request that
/// matched none, as Node's IncomingRequestSecretPolicy words it: "not
/// recognized" when it presented a secret or a signature that was checked,
/// "expired" when its only signatures were too old to check, else "missing".
/// A signature header Node cannot parse presents nothing.
fn incoming_secret_refusal(
    presented_secret_hashes: &[String],
    headers: &HeaderMap,
) -> &'static str {
    if !presented_secret_hashes.is_empty() {
        return INCOMING_REQUEST_SECRET_NOT_RECOGNIZED_MESSAGE;
    }
    // The time of each signature Node's readPresentedSignatures parses;
    // `None` for GitHub's, which has none and so is always checked.
    let mut times: Vec<Option<i64>> = Vec::new();
    for name in ["x-oneuptime-signature", "stripe-signature"] {
        let time = header_str(headers, name).and_then(timed_signature_time);
        times.extend(time.map(Some));
    }
    if header_str(headers, "x-hub-signature-256").is_some_and(|v| is_digest_after(v, "sha256=")) {
        times.push(None);
    }
    if header_str(headers, "x-slack-signature").is_some_and(|v| is_digest_after(v, "v0=")) {
        let time = header_str(headers, "x-slack-request-timestamp").and_then(unix_seconds);
        times.extend(time.map(Some));
    }
    let now = Utc::now().timestamp();
    let checked =
        |time: &Option<i64>| time.is_none_or(|t| (now - t).abs() <= SIGNATURE_TOLERANCE_SECS);
    if times.is_empty() {
        INCOMING_REQUEST_SECRET_MISSING_MESSAGE
    } else if times.iter().any(checked) {
        INCOMING_REQUEST_SECRET_NOT_RECOGNIZED_MESSAGE
    } else {
        INCOMING_REQUEST_SIGNATURE_EXPIRED_MESSAGE
    }
}

/// `<prefix><SHA-256 hex digest>`, the prefix in any case, as Node's
/// GITHUB_SIGNATURE and SLACK_SIGNATURE match.
fn is_digest_after(value: &str, prefix: &str) -> bool {
    let value = value.trim();
    value
        .get(..prefix.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
        && is_sha256_hex(&value[prefix.len()..])
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Seconds as Node's UNIX_SECONDS reads them: one to twelve digits.
fn unix_seconds(value: &str) -> Option<i64> {
    let value = value.trim();
    let is_seconds = (1..=12).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_digit());
    is_seconds.then(|| value.bytes().fold(0, |n, b| n * 10 + i64::from(b - b'0')))
}

/// The time of a `t=<secs>,v1=<hex>` signature as Node's parseTimedList
/// reads one: every part `key=value`, one `t`, each `v1` a digest and at
/// least one of them; `None` when it does not parse.
fn timed_signature_time(value: &str) -> Option<i64> {
    let mut time = None;
    let mut has_digest = false;
    for part in value.trim().split(',') {
        let (key, part_value) = part.split_once('=').filter(|(key, _)| !key.is_empty())?;
        match (key.trim(), part_value.trim()) {
            ("t", secs) if time.is_none() => time = Some(unix_seconds(secs)?),
            ("v1", digest) if is_sha256_hex(digest) => has_digest = true,
            ("t" | "v1", _) => return None,
            _ => {}
        }
    }
    time.filter(|_| has_digest)
}

/// The body as Node's parsers leave it for the monitor: StartServer's JSON
/// and form parsers, then WebhookRequestBody for `text/plain` and
/// `application/*+json`; a body of any other type, or of none, is `{}`.
/// `None` for an `application/json` body that is not a JSON object or
/// array, which Node's JSON parser refuses.
fn parse_incoming_body(headers: &HeaderMap, bytes: &[u8]) -> Option<Value> {
    let content_type = header_str(headers, "content-type").unwrap_or("");
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if bytes.is_empty() {
        return Some(Value::Object(Map::new()));
    }
    let is_json_suffix = media_type.starts_with("application/") && media_type.ends_with("+json");
    match media_type.as_str() {
        "application/json" => serde_json::from_slice::<Value>(bytes)
            .ok()
            .filter(|v| v.is_object() || v.is_array()),
        "application/x-www-form-urlencoded" => {
            let form = url::form_urlencoded::parse(bytes)
                .map(|(k, v)| (k.into_owned(), Value::String(v.into_owned())));
            Some(Value::Object(form.collect()))
        }
        "text/plain" => Some(webhook_text_body(bytes)),
        _ if is_json_suffix => Some(webhook_text_body(bytes)),
        _ => Some(Value::Object(Map::new())),
    }
}

/// Node's WebhookRequestBody.fromText: without a byte order mark, a blank
/// body is `{}`, a JSON object or array is read as JSON (how Amazon SNS
/// posts), anything else is the text.
fn webhook_text_body(bytes: &[u8]) -> Value {
    let text = String::from_utf8_lossy(bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if text.trim().is_empty() {
        return Value::Object(Map::new());
    }
    match serde_json::from_str::<Value>(text) {
        Ok(json @ (Value::Object(_) | Value::Array(_))) => json,
        _ => Value::String(text.to_string()),
    }
}

fn verify_incoming_webhook_signature(
    headers: &HeaderMap,
    raw_body: &[u8],
    secrets: &[String],
) -> Option<String> {
    let now_secs = Utc::now().timestamp();

    // 1. GitHub `X-Hub-Signature-256: sha256=<hex>`
    if let Some(sig) = header_str(headers, "x-hub-signature-256") {
        for secret in secrets {
            if verify_sha256_signature(secret, raw_body, sig) {
                return Some(sha256_hex(secret.trim().as_bytes()));
            }
        }
    }

    // 2. Slack `X-Slack-Signature: v0=<hex>` + `X-Slack-Request-Timestamp`
    if let (Some(sig), Some(ts)) = (
        header_str(headers, "x-slack-signature"),
        header_str(headers, "x-slack-request-timestamp"),
    ) {
        for secret in secrets {
            if verify_slack_signature(secret, raw_body, ts, sig, now_secs, 300) {
                return Some(sha256_hex(secret.trim().as_bytes()));
            }
        }
    }

    // 3. Stripe `Stripe-Signature` or OneUptime `X-OneUptime-Signature` (`t=<secs>,v1=<hex>`)
    for hdr_name in ["x-oneuptime-signature", "stripe-signature"] {
        if let Some(sig) = header_str(headers, hdr_name) {
            for secret in secrets {
                if verify_timestamped_v1(secret, raw_body, sig, now_secs, 300) {
                    return Some(sha256_hex(secret.trim().as_bytes()));
                }
            }
        }
    }

    None
}
