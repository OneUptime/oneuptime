//! MCP JSON-RPC 2.0 Streamable HTTP server, Transport Negotiation, Lazy RequestGate,
//! OAuth 2.1 HTTP route handlers, Audit Log emission, Live Closed-Loop SSE events (`/mcp/events`),
//! and SSRF-guarded Agent Webhooks (`/mcp/webhooks`).

#[cfg(any(test, feature = "testkit"))]
use crate::catalog::InMemoryMcpBackend;
use crate::catalog::{
    McpCatalog, McpToolAccess, McpToolBackend, ToolExecutionContext, WritePolicy,
};
use crate::closed_loop_events::McpClosedLoopEvent;
use crate::consent::ProjectDirectory;
use crate::event_broadcaster::{McpEventBroadcaster, McpEventPublishResult};
use crate::oauth::{
    strip_auth_scheme, AccessTokenRefusal, AuthenticatedOAuthPrincipal, BearerChallenge,
    McpOAuthSecret, McpOAuthServer, McpRateLimitBucket, OAuthError, RateLimitRefusal,
    AUTHORIZATION_SERVER_WELL_KNOWN_SUFFIX, OAUTH_MAX_BODY_BYTES,
    PROTECTED_RESOURCE_WELL_KNOWN_SUFFIX, TOO_MANY_REQUESTS_DESCRIPTION,
};
#[cfg(any(test, feature = "testkit"))]
use crate::oauth::{
    CimdResolver, InMemoryLiveAccessChecker, LiveAccessChecker, McpOAuthConfig, McpRateLimiter,
};
use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, State};
use axum::http::{header, Extensions, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use flate2::read::ZlibDecoder;
use futures::StreamExt as _;
use ou_base_api::AuthResolver;
#[cfg(any(test, feature = "testkit"))]
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::UserPermission;
use ou_http_kit::sign_oneuptime_webhook;
use ou_security::qs::FormRefusal;
use ou_security::{
    CorsConfig, GzipBodyError, GzipRequestBody, JsonElementLimit, JsonElementTally,
    RequestBodyLimit, CORS_EXPOSED_HEADERS, CORS_PREFLIGHT_MAX_AGE_SECONDS,
    DEFAULT_REQUEST_BODY_BYTES,
};
use ou_wire::{
    build_error_response, is_valid_request_id, read_whole_numbers, ErrorField, ExceptionCode,
    HEADER_REQUEST_ID,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
#[cfg(any(test, feature = "testkit"))]
use std::collections::HashMap;
use std::collections::VecDeque;
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Supported MCP protocol revisions (oldest-first for highest-common-version negotiation).
///
/// The MCP SDK's own list, which Node's server speaks (`SUPPORTED_PROTOCOL_VERSIONS` in
/// `@modelcontextprotocol/sdk`), oldest first.
mod events_and_oauth;
mod jsonrpc;

use events_and_oauth::{
    mcp_events_sse_handler, mcp_webhook_create, mcp_webhook_delete, mcp_webhook_list,
    oauth_authorize_get, oauth_authorize_post, oauth_consent_approve_post, oauth_consent_deny_post,
    oauth_consent_details_post, oauth_register_post, oauth_revoke_post, oauth_token_post,
    well_known_authorization_server, well_known_protected_resource,
};
use jsonrpc::{
    mcp_delete_handler, mcp_get_handler, mcp_health_handler, mcp_post_handler,
    mcp_tools_rest_handler,
};

pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &[
    "2024-10-07",
    "2024-11-05",
    "2025-03-26",
    "2025-06-18",
    "2025-11-25",
];
/// Latest protocol revision spoken by this server.
pub const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";
/// The most a JSON-RPC request body may be by default, as sent and once inflated (`1 MiB`: the
/// App's ordinary limit, `ORDINARY_REQUEST_BODY_LIMIT`, which also holds it to 100,000 JSON
/// values; [`McpState::with_request_body_limit`] sets another, as `REQUEST_BODY_MAX_BYTES` and
/// `REQUEST_BODY_MAX_JSON_VALUES` do in Node).
pub const MAX_MCP_BODY_BYTES: usize = DEFAULT_REQUEST_BODY_BYTES;
/// SSE heartbeat comment interval on `GET /mcp/events` (`25 seconds`).
pub const MCP_EVENTS_HEARTBEAT_SECS: u64 = 25;
/// SSE client reconnect delay hint on `GET /mcp/events` (`5000 ms`).
pub const MCP_EVENTS_RETRY_MS: u64 = 5_000;

/// Header name for MCP protocol version negotiation.
pub const HEADER_MCP_PROTOCOL_VERSION: &str = "mcp-protocol-version";
/// Header name for optional MCP session lifecycle tracking.
pub const HEADER_MCP_SESSION_ID: &str = "mcp-session-id";
/// Header name for legacy OneUptime project/master API keys.
pub const HEADER_X_API_KEY: &str = "x-api-key";

// Standard JSON-RPC 2.0 error codes
/// Parse error (`-32700`).
pub const JSONRPC_PARSE_ERROR: i64 = -32700;
/// The name the server gives itself in `initialize` (`MCP_SERVER_NAME`).
pub const MCP_SERVER_NAME: &str = "oneuptime-mcp";

/// The version the server gives itself in `initialize` (`MCP_SERVER_VERSION`): the release's
/// `APP_VERSION` (Node reads an empty one as `unknown`), or `1.0.0` when it has none.
pub fn mcp_server_version(app_version: Option<&str>) -> String {
    match app_version {
        Some(version) if !version.is_empty() && version != "unknown" => version.to_string(),
        _ => "1.0.0".to_string(),
    }
}
/// The most messages one JSON-RPC batch may hold (the MCP SDK's `MAX_BATCH_SIZE`).
pub const MAX_JSONRPC_BATCH_SIZE: usize = 100;
/// The `_meta` member naming the task a request belongs to (the MCP SDK's `RELATED_TASK_META_KEY`).
const RELATED_TASK_META_KEY: &str = "io.modelcontextprotocol/related-task";
/// Invalid Request (`-32600`).
pub const JSONRPC_INVALID_REQUEST: i64 = -32600;
/// Method not found (`-32601`).
pub const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;
/// Invalid params (`-32602`).
pub const JSONRPC_INVALID_PARAMS: i64 = -32602;
/// Internal error (`-32603`).
pub const JSONRPC_INTERNAL_ERROR: i64 = -32603;

// ============================================================================
// 1. Transport Negotiation (Protocol Version, Accept, Content-Type, Anti-Zip-Bomb Gzip)
// ============================================================================

/// Outcome of negotiating `MCP-Protocol-Version`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolNegotiationOutcome {
    /// Header absent; server uses `LATEST_PROTOCOL_VERSION`.
    NotRequested,
    /// Client requested a directly supported version.
    Supported(String),
    /// Client requested a newer dated version; downgraded to highest supported version.
    DowngradedToSupported {
        /// Client's requested version.
        requested: String,
        /// Server's highest compatible version.
        negotiated: String,
    },
    /// Older than all supported versions or invalid date format.
    Unsupported(String),
}

/// Negotiates `MCP-Protocol-Version` using dated lexicographical ordering (`YYYY-MM-DD`).
pub fn negotiate_protocol_version(raw_header: Option<&str>) -> ProtocolNegotiationOutcome {
    let first = raw_header
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(requested) = first else {
        return ProtocolNegotiationOutcome::NotRequested;
    };
    if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
        return ProtocolNegotiationOutcome::Supported(requested.to_string());
    }
    if !is_valid_dated_version(requested) {
        return ProtocolNegotiationOutcome::Unsupported(requested.to_string());
    }
    let best = SUPPORTED_PROTOCOL_VERSIONS
        .iter()
        .copied()
        .rfind(|&v| v < requested);
    match best {
        Some(negotiated) => ProtocolNegotiationOutcome::DowngradedToSupported {
            requested: requested.to_string(),
            negotiated: negotiated.to_string(),
        },
        None => ProtocolNegotiationOutcome::Unsupported(requested.to_string()),
    }
}

fn is_valid_dated_version(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
}

/// Negotiated response media type for `POST /mcp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseFormat {
    /// Single `application/json` response body.
    Json,
    /// `text/event-stream` response carrying JSON-RPC events.
    ServerSentEvents,
    /// Client accepts neither JSON nor SSE (`406 Not Acceptable`).
    Unacceptable,
}

/// Negotiates `Accept` header (SSE if explicitly requested, JSON for JSON/wildcard/absent, else `406`).
pub fn negotiate_response_format(accept_header: Option<&str>) -> ResponseFormat {
    let Some(raw) = accept_header.map(str::trim).filter(|s| !s.is_empty()) else {
        return ResponseFormat::Json;
    };
    let mut accepts_sse = false;
    let mut accepts_json = false;
    for part in raw.split(',') {
        let media = part
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if media == "text/event-stream" || media == "text/*" {
            accepts_sse = true;
        }
        if media == "application/json" || media == "application/*" || media == "*/*" {
            accepts_json = true;
        }
    }
    if accepts_sse {
        ResponseFormat::ServerSentEvents
    } else if accepts_json {
        ResponseFormat::Json
    } else {
        ResponseFormat::Unacceptable
    }
}

/// Whether `POST /mcp` reads its body as JSON, as Node's route does: labelled
/// `application/json` (in any case, with any parameters), or - when there is a body - labelled
/// `text/plain` or `application/octet-stream`, or not labelled at all, as some clients send
/// JSON-RPC (`negotiateRequestContentType`). Any other label, `+json` types among them, the
/// SDK's transport refuses (`isJsonContentType`).
pub fn reads_mcp_body_as_json(content_type: Option<&str>, has_body: bool) -> bool {
    // A blank header is no label; a label's media type is what comes before its parameters.
    let label = content_type.map(str::trim).filter(|ct| !ct.is_empty());
    let media_type = label.map(|ct| {
        let essence = ct.split(';').next().unwrap_or_default();
        essence.trim().to_ascii_lowercase()
    });
    match media_type.as_deref() {
        Some("application/json") => true,
        None | Some("text/plain" | "application/octet-stream") => has_body,
        Some(_) => false,
    }
}

/// A request body refused before it is used, answered as Node's StartServer answers one on any
/// route (`RequestBodyRefusal.ts`): with its status and `{"error": <what to do about it>}`.
///
/// What ou-security's body readers refuse - a body over its route's limit, JSON with more values
/// than the route reads, a body that does not inflate - is said in their words (`GzipBodyError`).
/// ou-security has no words for the rest, so those are this crate's, Node's
/// (`REQUEST_BODY_REFUSAL_MESSAGES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyRefusal {
    /// Larger than the route takes, as sent or once inflated (`entity.too.large`).
    TooLarge {
        /// The route's limit, in bytes.
        limit: usize,
    },
    /// JSON holding more values than the route reads, counted before it is parsed
    /// (`entity.too.many.values`).
    TooManyJsonValues {
        /// Which of the route's two ceilings it passed.
        passed: JsonElementLimit,
        /// That ceiling.
        limit: usize,
    },
    /// The client stopped sending before the body was in (`request.aborted`).
    CutOff,
    /// A `Content-Encoding` other than gzip, deflate or identity (`encoding.unsupported`).
    EncodingUnsupported,
    /// Not the gzip or deflate data its `Content-Encoding` says it is (`INFLATE_FAILED_TYPE`).
    NotInflated,
    /// Not JSON, or JSON whose top level is neither an object nor an array
    /// (`entity.parse.failed`: body-parser's strict mode).
    InvalidJson,
    /// A form of more fields than body-parser reads (`parameters.too.many`).
    TooManyFields,
    /// A form whose keys nest deeper than body-parser reads (`querystring.parse.rangeError`).
    TooDeep,
    /// A JSON or form body in a character set other than UTF-8 (`charset.unsupported`).
    CharsetUnsupported,
}

impl BodyRefusal {
    /// The status Node answers with.
    pub fn status(self) -> StatusCode {
        match self {
            Self::TooLarge { .. } | Self::TooManyJsonValues { .. } | Self::TooManyFields => {
                StatusCode::PAYLOAD_TOO_LARGE
            }
            Self::EncodingUnsupported | Self::CharsetUnsupported => {
                StatusCode::UNSUPPORTED_MEDIA_TYPE
            }
            Self::CutOff | Self::NotInflated | Self::InvalidJson | Self::TooDeep => {
                StatusCode::BAD_REQUEST
            }
        }
    }

    /// What Node tells the client.
    pub fn message(self) -> String {
        match self {
            Self::TooLarge { limit } => GzipBodyError::TooLarge { limit }.to_string(),
            Self::TooManyJsonValues { passed, limit } => {
                GzipBodyError::TooManyJsonValues { passed, limit }.to_string()
            }
            Self::NotInflated => GzipBodyError::CorruptGzip.to_string(),
            Self::CutOff => "The request body did not arrive in full, so this did not finish. Send the request again.".to_string(),
            Self::EncodingUnsupported => "The request body is compressed in a way OneUptime does not read, so this did not finish. Send it uncompressed, or with a Content-Encoding of gzip or deflate.".to_string(),
            Self::InvalidJson => "The request body is not valid JSON, so this did not finish. Check the JSON, and that the Content-Type header names what the body is, then send the request again.".to_string(),
            Self::TooManyFields => "The form sent has more fields than OneUptime reads in one request, so this did not finish. Send fewer fields at once, or send the body as JSON.".to_string(),
            Self::TooDeep => "The form sent nests its fields deeper than OneUptime reads, so this did not finish. Send it with fewer levels of nesting.".to_string(),
            Self::CharsetUnsupported => "The request body is in a character set OneUptime does not read, so this did not finish. Send it in UTF-8.".to_string(),
        }
    }
}

impl From<FormRefusal> for BodyRefusal {
    fn from(refusal: FormRefusal) -> Self {
        match refusal {
            FormRefusal::TooManyFields => Self::TooManyFields,
            FormRefusal::TooDeep => Self::TooDeep,
        }
    }
}

impl From<GzipBodyError> for BodyRefusal {
    fn from(refusal: GzipBodyError) -> Self {
        match refusal {
            GzipBodyError::TooLarge { limit } => Self::TooLarge { limit },
            GzipBodyError::TooManyJsonValues { passed, limit } => {
                Self::TooManyJsonValues { passed, limit }
            }
            GzipBodyError::CorruptGzip => Self::NotInflated,
        }
    }
}

impl IntoResponse for BodyRefusal {
    fn into_response(self) -> Response {
        (self.status(), Json(json!({ "error": self.message() }))).into_response()
    }
}

/// What the OAuth endpoints' bodies are held to (`MCP_OAUTH_REQUEST_BODY_LIMIT`): 64 KB, and as
/// many JSON values as that holds (`heldBySize`), so counting them refuses nothing its size
/// lets through.
pub const OAUTH_REQUEST_BODY_LIMIT: RequestBodyLimit = RequestBodyLimit {
    bytes: OAUTH_MAX_BODY_BYTES,
    values: OAUTH_MAX_BODY_BYTES.div_ceil(2),
    objects_arrays_and_strings: OAUTH_MAX_BODY_BYTES.div_ceil(2),
};

/// Reads a request body as it comes, refusing it at the chunk that takes it past `limit` bytes -
/// not a byte more is read - and refusing one whose client stops sending part-way, as Node's
/// readers do (`RequestBodyParser`).
pub async fn read_bounded_body(body: Body, limit: usize) -> Result<Bytes, BodyRefusal> {
    let mut chunks = body.into_data_stream();
    let mut read = Vec::new();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(cut_off)?;
        if read.len().saturating_add(chunk.len()) > limit {
            return Err(BodyRefusal::TooLarge { limit });
        }
        read.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(read))
}

fn cut_off(_: axum::Error) -> BodyRefusal {
    BodyRefusal::CutOff
}

/// The bytes of a request body as sent, inflated when its `Content-Encoding` says gzip or
/// deflate, and held to `limit` as Node's StartServer holds a route's body (`RequestBodyLimit`):
/// its size as sent and once inflated - a zip bomb inflates no further than a byte past it -
/// and, with `count_json_values`, how many JSON values it holds, counted before it is parsed.
///
/// A body is gzip as Node's `isGzip` reads its `Content-Encoding` (holding `gzip` anywhere, in
/// that case) or as body-parser does (in any case), and is ou-security's to inflate and count
/// (`GzipRequestBody`); deflate and identity are body-parser's, and any other encoding is one no
/// reader takes.
pub fn decode_bounded_body(
    headers: &HeaderMap,
    raw: &[u8],
    limit: RequestBodyLimit,
    count_json_values: bool,
) -> Result<Vec<u8>, BodyRefusal> {
    if raw.len() > limit.bytes {
        return Err(BodyRefusal::TooLarge { limit: limit.bytes });
    }
    // Node reads a repeated header as one value, joined with ", ".
    let encoding = headers
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
        .collect::<Vec<_>>()
        .join(", ");
    let lowercase = encoding.trim().to_ascii_lowercase();
    if encoding.contains("gzip") || lowercase == "gzip" {
        return GzipRequestBody::new(limit)
            .inflate_bytes(raw, count_json_values)
            .map_err(BodyRefusal::from);
    }
    let body = match lowercase.as_str() {
        "" | "identity" => raw.to_vec(),
        "deflate" => inflate_deflate(raw, limit.bytes)?,
        _ => return Err(BodyRefusal::EncodingUnsupported),
    };
    if count_json_values {
        hold_json_values(&body, limit)?;
    }
    Ok(body)
}

fn inflate_deflate(raw: &[u8], limit: usize) -> Result<Vec<u8>, BodyRefusal> {
    let most = u64::try_from(limit.saturating_add(1)).unwrap_or(u64::MAX);
    let mut out = Vec::new();
    match ZlibDecoder::new(raw).take(most).read_to_end(&mut out) {
        Err(_) => Err(BodyRefusal::NotInflated),
        Ok(_) if out.len() > limit => Err(BodyRefusal::TooLarge { limit }),
        Ok(_) => Ok(out),
    }
}

/// Refuses JSON with more values - or more objects, arrays and strings - than `limit` reads,
/// counted over its bytes as ou-security counts them (`JsonElementTally`).
fn hold_json_values(body: &[u8], limit: RequestBodyLimit) -> Result<(), BodyRefusal> {
    let mut tally = JsonElementTally::new(limit);
    tally.add(body);
    match tally.count().passed {
        None => Ok(()),
        Some(passed) => Err(BodyRefusal::TooManyJsonValues {
            passed,
            limit: ceiling_of(limit, passed),
        }),
    }
}

fn ceiling_of(limit: RequestBodyLimit, passed: JsonElementLimit) -> usize {
    match passed {
        JsonElementLimit::Values => limit.values,
        JsonElementLimit::ObjectsArraysAndStrings => limit.objects_arrays_and_strings,
    }
}

/// The JSON in a body, read as Node's `express.json` reads it (strict): an empty body is `{}`,
/// and a body whose top level is neither an object nor an array is refused like one that does
/// not parse. A whole number is one however it is written: an assistant's `10.0` is 10.
pub fn parse_json_body(body: &[u8]) -> Result<Value, BodyRefusal> {
    if body.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    let mut value = serde_json::from_slice::<Value>(body)
        .ok()
        .filter(|v| v.is_object() || v.is_array())
        .ok_or(BodyRefusal::InvalidJson)?;
    read_whole_numbers(&mut value);
    Ok(value)
}

fn is_initialize_body(body: &Value) -> bool {
    match body {
        Value::Array(items) => items
            .iter()
            .any(|v| v.get("method").and_then(Value::as_str) == Some("initialize")),
        other => other.get("method").and_then(Value::as_str) == Some("initialize"),
    }
}

// ============================================================================
// 2. Credential Verification, Audit Logging, Live Events & Webhooks
// ============================================================================

/// Verified API key identity (legacy `x-api-key` or non-`oumcp_` Bearer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyIdentity {
    /// Project UUID (`None` for Master API key).
    pub project_id: Option<String>,
    /// The key's UUID (`None` for the Master API key): what a record it makes is told apart by.
    pub key_id: Option<String>,
    /// Key display name for audit logs.
    pub key_name: String,
    /// What the key was given in its project, each row with its labels, its scope and whether it
    /// is a block: what a tool may do with the key is what the key may do on the API.
    pub permissions: Vec<UserPermission>,
    /// True if key permits mutations.
    pub can_write: bool,
    /// True for Master API Key.
    pub is_master_admin: bool,
}

/// Structured reason a legacy API key failed verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiKeyVerificationError {
    /// Project plan does not include API keys (`402 Payment Required`).
    PaymentRequired(String),
    /// Project is blocked (`403 Forbidden`).
    Blocked(String),
    /// Backend or database lookup error (`500 Internal Server Error`).
    Internal(String),
}

/// Pluggable API key verifier for legacy non-OAuth MCP callers.
#[async_trait]
pub trait ApiKeyVerifier: Send + Sync + std::fmt::Debug {
    /// Resolves `raw_key`, returning `None` if invalid/unknown.
    async fn verify_api_key(&self, raw_key: &str) -> Option<ApiKeyIdentity>;

    /// Resolves `raw_key`, preserving structured failures (plan cutoff `402`, blocked project
    /// `403`, or backend lookup error `500`) instead of collapsing them into `None`.
    async fn verify_api_key_detailed(
        &self,
        raw_key: &str,
    ) -> Result<Option<ApiKeyIdentity>, ApiKeyVerificationError> {
        Ok(self.verify_api_key(raw_key).await)
    }
}

/// In-memory API key store for unit & integration tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Default)]
pub struct InMemoryApiKeyVerifier {
    keys: RwLock<HashMap<String, ApiKeyIdentity>>,
    errors: RwLock<HashMap<String, ApiKeyVerificationError>>,
}

#[cfg(any(test, feature = "testkit"))]
impl std::fmt::Debug for InMemoryApiKeyVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InMemoryApiKeyVerifier")
            .field("key_count", &self.keys.read().len())
            .field("keys", &"[REDACTED]")
            .finish()
    }
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryApiKeyVerifier {
    /// Creates an empty API key store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an API key mapping.
    pub fn insert(&self, raw_key: impl Into<String>, identity: ApiKeyIdentity) {
        self.keys.write().insert(raw_key.into(), identity);
    }

    /// Registers a structured verification error for `raw_key` (e.g. `402` plan cutoff).
    pub fn insert_error(&self, raw_key: impl Into<String>, error: ApiKeyVerificationError) {
        self.errors.write().insert(raw_key.into(), error);
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl ApiKeyVerifier for InMemoryApiKeyVerifier {
    async fn verify_api_key(&self, raw_key: &str) -> Option<ApiKeyIdentity> {
        self.keys.read().get(raw_key.trim()).cloned()
    }

    async fn verify_api_key_detailed(
        &self,
        raw_key: &str,
    ) -> Result<Option<ApiKeyIdentity>, ApiKeyVerificationError> {
        let trimmed = raw_key.trim();
        if let Some(error) = self.errors.read().get(trimmed).cloned() {
            return Err(error);
        }
        Ok(self.keys.read().get(trimmed).cloned())
    }
}

/// Resolved request credential from `RequestGate`.
#[derive(Clone)]
pub enum McpCredential {
    /// Anonymous unauthenticated caller (allowed for `initialize`, `tools/list`, public tools).
    None,
    /// Legacy API key (`x-api-key` or non-`oumcp_` Bearer).
    ApiKey {
        /// Raw presented key (used only for rate-limit hash and verification).
        raw_key: String,
        /// Verified identity, if valid.
        identity: Option<ApiKeyIdentity>,
        /// Structured verification error when verification failed for a specific reason.
        error: Option<ApiKeyVerificationError>,
    },
    /// Live-verified OAuth 2.1 principal carrying a 60s signed `McpDelegationToken`.
    OAuth(AuthenticatedOAuthPrincipal),
}

impl std::fmt::Debug for McpCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::ApiKey {
                identity, error, ..
            } => f
                .debug_struct("ApiKey")
                .field("raw_key", &"[REDACTED]")
                .field("identity", identity)
                .field("error", error)
                .finish(),
            Self::OAuth(principal) => f.debug_tuple("OAuth").field(principal).finish(),
        }
    }
}

impl McpCredential {
    /// Builds `ToolExecutionContext` (forwarding ONLY the 60s `McpDelegationToken`, NEVER raw
    /// `oumcp_at_`; an API key, which is the caller's own credential, as it came).
    ///
    /// A key this server could not verify is still sent on, alongside its structured
    /// `api_key_refusal`: tools that call a route as the caller receive the route's own refusal,
    /// while PG-backed tools and `oneuptime_whoami` surface the preserved 401/402/403/500 error.
    pub fn to_execution_context(&self) -> ToolExecutionContext {
        match self {
            Self::None => ToolExecutionContext::default(),
            Self::ApiKey {
                raw_key,
                identity,
                error,
            } => match identity {
                Some(id) => ToolExecutionContext {
                    project_id: id.project_id.clone(),
                    api_key: Some(raw_key.clone()),
                    api_key_id: id.key_id.clone(),
                    mcp_client_name: Some(id.key_name.clone()),
                    permissions: id.permissions.clone(),
                    can_write: id.can_write,
                    is_master_admin: id.is_master_admin,
                    ..ToolExecutionContext::default()
                },
                None => {
                    let api_key_refusal = match error {
                        Some(ApiKeyVerificationError::PaymentRequired(msg)) => {
                            Some((402, msg.clone()))
                        }
                        Some(ApiKeyVerificationError::Blocked(msg)) => Some((403, msg.clone())),
                        Some(ApiKeyVerificationError::Internal(msg)) => Some((500, msg.clone())),
                        None => Some((401, "Invalid API Key.".to_owned())),
                    };
                    ToolExecutionContext {
                        api_key: Some(raw_key.clone()),
                        api_key_refusal,
                        ..ToolExecutionContext::default()
                    }
                }
            },
            Self::OAuth(p) => ToolExecutionContext {
                project_id: Some(p.project_id.clone()),
                user_id: Some(p.user_id.clone()),
                user_email: Some(p.user_email.clone()),
                user_name: Some(p.user_name.clone()),
                is_oauth: true,
                delegation_token: Some(p.delegation_token.clone()),
                mcp_oauth_grant_id: Some(p.grant_id.clone()),
                mcp_client_id: Some(p.client_id.clone()),
                mcp_client_name: Some(p.client_name.clone()),
                permissions: p.permissions.clone(),
                can_write: p.can_write,
                ..ToolExecutionContext::default()
            },
        }
    }
}

/// Audit log record emitted for every MCP tool invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpAuditEntry {
    /// Timestamp.
    pub timestamp: DateTime<Utc>,
    /// Invoked JSON-RPC method or tool name.
    pub tool_name: String,
    /// Project UUID if authenticated.
    pub project_id: Option<String>,
    /// User UUID if OAuth-authenticated.
    pub user_id: Option<String>,
    /// OAuth client ID (`mcpClientId`).
    pub mcp_client_id: Option<String>,
    /// OAuth client name (`mcpClientName`).
    pub mcp_client_name: Option<String>,
    /// True if invocation succeeded.
    pub success: bool,
}

/// Project permissions permitting read access to `GET /mcp/events` and `GET /mcp/webhooks`
/// (`MCP_EVENTS_READ_PERMISSIONS`).
pub const MCP_EVENTS_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "CodeAdmin",
    "CodeMember",
    "CodeViewer",
    "ReadCodeRepository",
    "ReadProjectAIAgent",
    "ReadProjectAIAgentTask",
    "ServiceAdmin",
    "ServiceMember",
    "ServiceViewer",
    "ReadAllOperationalResources",
];

/// Project permissions permitting mutations on `POST /mcp/webhooks` and `DELETE /mcp/webhooks/{id}`
/// (`MCP_WEBHOOKS_WRITE_PERMISSIONS`).
pub const MCP_WEBHOOKS_WRITE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "CodeAdmin",
    "CodeMember",
    "EditCodeRepository",
    "CreateProjectAIAgent",
    "EditProjectAIAgent",
    "CreateAllOperationalResources",
    "EditAllOperationalResources",
];

/// Optional guard checking whether a project is blocked or an API key is cut off by plan rules
/// (`ProjectService.isProjectBlocked` / `PlanCutoffCredentialAccess.getRefusal`).
#[async_trait]
pub trait ProjectEventAccessGuard: Send + Sync + std::fmt::Debug {
    /// Returns `true` if `project_id` has been blocked (HTTP 403 `project_blocked`).
    async fn is_project_blocked(&self, project_id: &str) -> bool;

    /// Returns `Some(message)` if API-key access to `project_id` is cut off by plan limits
    /// (HTTP 402 `payment_required`).
    async fn api_key_plan_cutoff_refusal(&self, project_id: &str) -> Option<String>;
}

/// Pluggable persistence backend for [`McpAuditEntry`] records.
#[async_trait]
pub trait McpAuditStore: Send + Sync + std::fmt::Debug {
    /// Persists a single MCP tool audit entry.
    async fn record(&self, entry: &McpAuditEntry) -> Result<(), String>;

    /// Lists recent audit entries (optionally filtered by `project_id`), newest first.
    async fn list(
        &self,
        project_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<McpAuditEntry>, String>;
}

/// In-memory [`McpAuditStore`] used by default in tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryMcpAuditStore {
    entries: RwLock<Vec<McpAuditEntry>>,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryMcpAuditStore {
    /// Creates an empty in-memory audit store.
    pub fn new() -> Self {
        Self::default()
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl McpAuditStore for InMemoryMcpAuditStore {
    async fn record(&self, entry: &McpAuditEntry) -> Result<(), String> {
        self.entries.write().push(entry.clone());
        Ok(())
    }

    async fn list(
        &self,
        project_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<McpAuditEntry>, String> {
        let guard = self.entries.read();
        Ok(guard
            .iter()
            .rev()
            .filter(|e| project_id.is_none_or(|pid| e.project_id.as_deref() == Some(pid)))
            .take(limit)
            .cloned()
            .collect())
    }
}

/// How many audit entries a server keeps in memory, beside the store that keeps them all.
const AUDIT_LOG_LIMIT: usize = 1_000;

/// Shared application state for the `ou-mcp` Axum server.
pub struct McpState {
    /// Compiled `ou-schema-ir`-driven tool, resource, and prompt catalog.
    pub catalog: Arc<McpCatalog>,
    /// Complete OAuth 2.1 authorization server.
    pub oauth: Arc<McpOAuthServer>,
    /// Server-level write policy (`MCP_READ_ONLY`, `MCP_ALLOW_DESTRUCTIVE`).
    pub write_policy: WritePolicy,
    /// Pluggable tool execution backend.
    pub backend: Arc<dyn McpToolBackend>,
    /// Pluggable legacy API key verifier.
    pub api_keys: Arc<dyn ApiKeyVerifier>,
    /// Optional persistent audit log store (e.g. `PgMcpAuditStore`).
    pub audit_store: Option<Arc<dyn McpAuditStore>>,
    /// The last [`AUDIT_LOG_LIMIT`] audit entries, newest last.
    audit_log: RwLock<VecDeque<McpAuditEntry>>,
    /// Live closed-loop event broadcaster (Valkey webhook persistence, Pub/Sub fan-out,
    /// DNS-pinned SSRF-guarded signed outbound webhooks, and tenant-scoped SSE streams).
    pub broadcaster: Arc<McpEventBroadcaster>,
    /// Optional blocked-project / plan-cutoff guard for `/mcp/events` and `/mcp/webhooks`.
    project_event_guard: Option<Arc<dyn ProjectEventAccessGuard>>,
    /// Heartbeat interval on `GET /mcp/events` SSE streams (default 25s).
    sse_heartbeat_interval: Duration,
    /// Resolves who is making a consent call, as `UserMiddleware` does before
    /// `ConsentEndpoint.ts`. `None` refuses every consent call: a grant can only ever come from
    /// a signed-in member, so a server without a way to check sessions grants nothing.
    pub(crate) consent_auth: Option<Arc<dyn AuthResolver>>,
    /// The names of the projects the consent screen lists.
    pub(crate) project_directory: Option<Arc<dyn ProjectDirectory>>,
    /// Reverse proxies we control in front of this server (`TRUSTED_PROXY_HOPS`).
    trusted_proxy_hops: usize,
    /// What a JSON-RPC request body is held to (the App's ordinary limit).
    request_body_limit: RequestBodyLimit,
    /// The version `initialize` names (`MCP_SERVER_VERSION`).
    server_version: String,
}

impl std::fmt::Debug for McpState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpState")
            .field("total_tools", &self.catalog.total_tool_count())
            .field("write_policy", &self.write_policy)
            .finish()
    }
}

impl McpState {
    /// Creates an `McpState` with in-process cache, Schema-IR catalog, and in-memory backends
    /// (for tests). Production servers use [`Self::with_components`].
    #[cfg(any(test, feature = "testkit"))]
    pub fn new(oauth_config: McpOAuthConfig, write_policy: WritePolicy) -> Self {
        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(10_000));
        let rate_limiter = Arc::new(McpRateLimiter::new(cache));
        let cimd = Arc::new(CimdResolver::new());
        let live_access: Arc<dyn LiveAccessChecker> = Arc::new(InMemoryLiveAccessChecker::new());
        let oauth = Arc::new(McpOAuthServer::new(
            oauth_config,
            cimd,
            live_access,
            rate_limiter,
        ));
        Self::with_components(
            Arc::new(McpCatalog::build_from_schema_ir()),
            oauth,
            write_policy,
            Arc::new(InMemoryMcpBackend::new()),
            Arc::new(InMemoryApiKeyVerifier::new()),
        )
    }

    /// Creates an `McpState` with explicit catalog, OAuth server, tool backend, and API key verifier.
    pub fn with_components(
        catalog: Arc<McpCatalog>,
        oauth: Arc<McpOAuthServer>,
        write_policy: WritePolicy,
        backend: Arc<dyn McpToolBackend>,
        api_keys: Arc<dyn ApiKeyVerifier>,
    ) -> Self {
        Self {
            catalog,
            oauth,
            write_policy,
            backend,
            api_keys,
            audit_store: None,
            audit_log: RwLock::new(VecDeque::new()),
            broadcaster: Arc::new(McpEventBroadcaster::new()),
            project_event_guard: None,
            sse_heartbeat_interval: Duration::from_secs(MCP_EVENTS_HEARTBEAT_SECS),
            consent_auth: None,
            project_directory: None,
            trusted_proxy_hops: DEFAULT_TRUSTED_PROXY_HOPS,
            request_body_limit: RequestBodyLimit::ordinary(),
            server_version: mcp_server_version(None),
        }
    }

    /// Names this release in `initialize` as Node's `MCP_SERVER_VERSION` does: `APP_VERSION`,
    /// when it is set and not `unknown`, else `1.0.0` ([`mcp_server_version`]).
    pub fn with_app_version(mut self, app_version: Option<&str>) -> Self {
        self.server_version = mcp_server_version(app_version);
        self
    }

    /// Holds JSON-RPC request bodies to `limit` - the App's ordinary limit as
    /// `REQUEST_BODY_MAX_BYTES` and `REQUEST_BODY_MAX_JSON_VALUES` set it
    /// (`RequestBodyLimit::ordinary_from_env`) - instead of the default 1 MiB and 100,000 values.
    pub fn with_request_body_limit(mut self, limit: RequestBodyLimit) -> Self {
        self.request_body_limit = limit;
        self
    }

    /// Sets how many reverse proxies we control append to `X-Forwarded-For` (`0` reads only
    /// the transport peer).
    pub fn with_trusted_proxy_hops(mut self, trusted_proxy_hops: usize) -> Self {
        self.trusted_proxy_hops = trusted_proxy_hops;
        self
    }

    /// Resolves who makes a consent call with `resolver`, as `UserMiddleware` does
    /// ([`ou_base_api::resolve_user_middleware`]): the `user-token` cookie or an
    /// `Authorization: Bearer` session token, an API key, or an MCP delegation token.
    pub fn with_consent_auth(mut self, resolver: Arc<dyn AuthResolver>) -> Self {
        self.consent_auth = Some(resolver);
        self
    }

    /// Names the projects the consent screen lists from `directory`.
    pub fn with_project_directory(mut self, directory: Arc<dyn ProjectDirectory>) -> Self {
        self.project_directory = Some(directory);
        self
    }

    /// Attaches a persistent [`McpAuditStore`] (such as `PgMcpAuditStore`) to persist audit records.
    pub fn with_audit_store(mut self, store: Arc<dyn McpAuditStore>) -> Self {
        self.audit_store = Some(store);
        self
    }

    /// Replaces the closed-loop [`McpEventBroadcaster`] (e.g. with Valkey cache + Pub/Sub).
    pub fn with_event_broadcaster(mut self, broadcaster: Arc<McpEventBroadcaster>) -> Self {
        self.broadcaster = broadcaster;
        self
    }

    /// Attaches a [`ProjectEventAccessGuard`] enforcing blocked-project and plan-cutoff refusals
    /// on `/mcp/events` and `/mcp/webhooks`.
    pub fn with_project_event_guard(mut self, guard: Arc<dyn ProjectEventAccessGuard>) -> Self {
        self.project_event_guard = Some(guard);
        self
    }

    /// Overrides the SSE heartbeat comment interval on `GET /mcp/events` (default 25s).
    pub fn with_sse_heartbeat_interval(mut self, interval: Duration) -> Self {
        self.sse_heartbeat_interval = interval.max(Duration::from_millis(10));
        self
    }

    /// Appends an audit entry to the in-memory log, which keeps the last ones.
    pub fn record_audit(&self, entry: McpAuditEntry) {
        let mut log = self.audit_log.write();
        if log.len() >= AUDIT_LOG_LIMIT {
            log.pop_front();
        }
        log.push_back(entry);
    }

    /// Persists an audit entry to `audit_store` (if configured) and appends it to the in-memory log.
    pub async fn record_audit_async(&self, entry: McpAuditEntry) {
        if let Some(store) = &self.audit_store {
            if let Err(error) = store.record(&entry).await {
                tracing::warn!(tool = %entry.tool_name, %error, "Failed to persist MCP audit entry");
            }
        }
        self.record_audit(entry);
    }

    /// Returns a snapshot of recorded audit entries.
    pub fn audit_entries(&self) -> Vec<McpAuditEntry> {
        self.audit_log.read().iter().cloned().collect()
    }

    /// Publishes a closed-loop event through [`McpEventBroadcaster`] to local SSE streams,
    /// sibling replicas over Valkey Pub/Sub, and matching signed outbound webhooks.
    pub async fn publish_closed_loop_event(
        &self,
        event: McpClosedLoopEvent,
    ) -> McpEventPublishResult {
        self.broadcaster.publish(event).await
    }

    /// Computes a signed webhook payload header using `ou-http-kit::sign_oneuptime_webhook`.
    pub fn sign_webhook_payload(secret: &str, body: &[u8]) -> String {
        sign_oneuptime_webhook(secret, body)
    }
}

// ============================================================================
// 3. Complete Axum Router Mounting MCP + OAuth 2.1 + Well-Known + Events + Webhooks
// ============================================================================

/// Builds the complete `ou-mcp` Axum router.
///
/// Cross-origin access follows Node's App and routes together (`with_cors`): every route answers
/// as the App's `cors` middleware does - a preflight before any route sees it, and every other
/// answer open to any origin with the App's headers exposed - and adds what Node's route adds:
/// the headers an MCP client sends on the MCP and events routes (`mcpCorsMiddleware`), and
/// `OAuthHttp.setCorsHeaders` on the discovery documents and the back channel.
///
/// With OAuth off the authorization server's routes - discovery, authorize, token, register,
/// revoke and consent - are not mounted, as Node's step aside (`requireOAuthEnabled` calls
/// `next("route")`): a request for one gets the host's not-found answer, which in Node is the
/// App's `404 {"message": "Page not found - <url>"}`. This router has no fallback of its own -
/// two routers that both have one cannot be merged - so served alone it answers axum's `404`.
pub fn build_mcp_router(state: Arc<McpState>) -> Router {
    let exposes_challenge = !state.oauth.config.disabled;
    let mcp_route = Router::new()
        // Core MCP Streamable HTTP & discovery endpoints
        .route(
            "/mcp",
            post(mcp_post_handler)
                .get(mcp_get_handler)
                .delete(mcp_delete_handler)
                .options(mcp_preflight),
        )
        .route_layer(middleware::from_fn_with_state(
            RouteCors::Mcp {
                allowed_headers: MCP_ALLOWED_HEADERS,
                exposes_challenge,
            },
            with_cors,
        ));
    let events_routes = Router::new()
        // Live closed-loop SSE events & signed agent webhooks
        .route(
            "/mcp/events",
            get(mcp_events_sse_handler).options(mcp_preflight),
        )
        .route(
            "/mcp/webhooks",
            post(mcp_webhook_create)
                .get(mcp_webhook_list)
                .options(mcp_preflight),
        )
        .route(
            "/mcp/webhooks/{id}",
            delete(mcp_webhook_delete).options(mcp_preflight),
        )
        .route_layer(middleware::from_fn_with_state(
            RouteCors::Mcp {
                allowed_headers: MCP_EVENTS_ALLOWED_HEADERS,
                exposes_challenge,
            },
            with_cors,
        ));
    let app_routes = Router::new()
        .route("/mcp/tools", get(mcp_tools_rest_handler))
        .route("/mcp/health", get(mcp_health_handler))
        .route_layer(middleware::from_fn_with_state(RouteCors::App, with_cors));

    let router = Router::new()
        .merge(mcp_route)
        .merge(events_routes)
        .merge(app_routes);
    if state.oauth.config.disabled {
        router.with_state(state)
    } else {
        router.merge(oauth_routes()).with_state(state)
    }
}

/// The authorization server's routes, mounted only while OAuth is on.
fn oauth_routes() -> Router<Arc<McpState>> {
    let open_routes = Router::new()
        // RFC 9728 Protected Resource Metadata (all 3 paths)
        .route(
            &format!("/mcp{PROTECTED_RESOURCE_WELL_KNOWN_SUFFIX}"),
            get(well_known_protected_resource).options(oauth_preflight),
        )
        .route(
            &format!("{PROTECTED_RESOURCE_WELL_KNOWN_SUFFIX}/mcp"),
            get(well_known_protected_resource).options(oauth_preflight),
        )
        .route(
            PROTECTED_RESOURCE_WELL_KNOWN_SUFFIX,
            get(well_known_protected_resource).options(oauth_preflight),
        )
        // RFC 8414 Authorization Server Metadata (all 3 paths)
        .route(
            &format!("{AUTHORIZATION_SERVER_WELL_KNOWN_SUFFIX}/mcp"),
            get(well_known_authorization_server).options(oauth_preflight),
        )
        .route(
            &format!("/mcp{AUTHORIZATION_SERVER_WELL_KNOWN_SUFFIX}"),
            get(well_known_authorization_server).options(oauth_preflight),
        )
        .route(
            AUTHORIZATION_SERVER_WELL_KNOWN_SUFFIX,
            get(well_known_authorization_server).options(oauth_preflight),
        )
        // OAuth 2.1 back channel
        .route(
            "/mcp/oauth/token",
            post(oauth_token_post).options(oauth_preflight),
        )
        .route(
            "/mcp/oauth/register",
            post(oauth_register_post).options(oauth_preflight),
        )
        .route(
            "/mcp/oauth/revoke",
            post(oauth_revoke_post).options(oauth_preflight),
        )
        .route_layer(middleware::from_fn_with_state(RouteCors::OAuth, with_cors));

    // The front channel and the consent screen's calls: the App's CORS alone. The consent calls
    // ride on the member's session, which a browser sends to another origin only when the
    // answer names that origin and allows credentials - never with `*`.
    let app_routes = Router::new()
        .route(
            "/mcp/oauth/authorize",
            get(oauth_authorize_get).post(oauth_authorize_post),
        )
        .route(
            "/mcp/oauth/consent/details",
            post(oauth_consent_details_post),
        )
        .route(
            "/mcp/oauth/consent/approve",
            post(oauth_consent_approve_post),
        )
        .route("/mcp/oauth/consent/deny", post(oauth_consent_deny_post))
        .route_layer(middleware::from_fn_with_state(RouteCors::App, with_cors));
    open_routes.merge(app_routes)
}

/// The request headers an MCP client sends (`mcpCorsMiddleware`).
const MCP_ALLOWED_HEADERS: &str =
    "Content-Type, Accept, Authorization, mcp-protocol-version, x-api-key";

/// The request headers an events client sends (`eventsCorsMiddleware`): an MCP client's, and
/// the id of the last event it read.
const MCP_EVENTS_ALLOWED_HEADERS: &str =
    "Content-Type, Accept, Authorization, mcp-protocol-version, x-api-key, Last-Event-ID";

/// What the App's `setDefaultHeaders` allows when it answers for CORS in `cors`'s place
/// (`CORS_ALLOWED_HEADERS_HEADER` in `StartServer.ts`).
const APP_ALLOWED_HEADERS: &str = "X-Requested-With, X-HTTP-Method-Override, Content-Type, Accept, Authorization, DNT, X-CustomHeader, Keep-Alive, User-Agent, If-Modified-Since, Cache-Control, x-oneuptime-token, x-oneuptime-app-identifier";

/// What a route adds to the App's CORS headers.
#[derive(Debug, Clone, Copy)]
enum RouteCors {
    /// `mcpCorsMiddleware` (and `eventsCorsMiddleware`, which wraps it): the request headers its
    /// clients send, and - while OAuth is on - the challenge header exposed beside the App's, so
    /// a browser-based client can read where to sign in.
    Mcp {
        allowed_headers: &'static str,
        exposes_challenge: bool,
    },
    /// `OAuthHttp.setCorsHeaders`: these endpoints take no ambient credential, so a page on
    /// another origin calling them can do nothing its own server could not.
    OAuth,
    /// Nothing of its own.
    App,
}

/// Node's App-level CORS (`CorsMiddleware`: the `cors` package with `CorsOptions`), and then the
/// route's own.
///
/// The App answers a preflight itself, before any route sees it (`cors_preflight`). It lets a
/// CloudEvents validation request through to the route's own `OPTIONS` answer, with the CORS
/// headers `setDefaultHeaders` sends when `cors` has stepped aside. Every other answer is open
/// to any origin and exposes the App's headers.
async fn with_cors(
    State(route): State<RouteCors>,
    request: axum::extract::Request,
    next: middleware::Next,
) -> Response {
    let validation = CorsConfig::is_cloud_events_validation(request.method(), request.headers());
    if request.method() == http::Method::OPTIONS && !validation {
        return cors_preflight(request.headers());
    }
    let mut resp = next.run(request).await;
    let headers = resp.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    // `cors` joins the App's list with ","; `setDefaultHeaders`, answering in its place, with ", ".
    let mut exposed = CORS_EXPOSED_HEADERS.join(if validation { ", " } else { "," });
    if validation {
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET,PUT,POST,DELETE,OPTIONS"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static(APP_ALLOWED_HEADERS),
        );
        headers.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from(CORS_PREFLIGHT_MAX_AGE_SECONDS),
        );
    }
    match route {
        RouteCors::Mcp {
            allowed_headers,
            exposes_challenge,
        } => {
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static(allowed_headers),
            );
            if exposes_challenge {
                exposed.push_str(", WWW-Authenticate");
            }
        }
        RouteCors::OAuth => {
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET, POST, OPTIONS"),
            );
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static(
                    "Content-Type, Accept, Authorization, mcp-protocol-version",
                ),
            );
        }
        RouteCors::App => {}
    }
    headers.extend(
        HeaderValue::from_str(&exposed)
            .ok()
            .map(|value| (header::ACCESS_CONTROL_EXPOSE_HEADERS, value)),
    );
    resp
}

/// The `cors` package's answer to a preflight, with `CorsOptions`: `204`, any origin, its
/// default methods, the requested headers (no list of allowed ones is configured, so the
/// answer varies with them), a day's `Max-Age` and the App's exposed headers.
fn cors_preflight(request: &HeaderMap) -> Response {
    // Node reads a repeated header as one value, joined with ", ".
    let requested = request
        .get_all(header::ACCESS_CONTROL_REQUEST_HEADERS)
        .iter()
        .map(HeaderValue::as_bytes)
        .collect::<Vec<_>>()
        .join(&b", "[..]);
    let mut resp = StatusCode::NO_CONTENT.into_response();
    let headers = resp.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET,HEAD,PUT,PATCH,POST,DELETE"),
    );
    headers.insert(
        header::VARY,
        HeaderValue::from_static("Access-Control-Request-Headers"),
    );
    headers.extend(
        HeaderValue::from_bytes(&requested)
            .ok()
            .filter(|value| !value.is_empty())
            .map(|value| (header::ACCESS_CONTROL_ALLOW_HEADERS, value)),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from(CORS_PREFLIGHT_MAX_AGE_SECONDS),
    );
    headers.extend(
        HeaderValue::from_str(&CORS_EXPOSED_HEADERS.join(","))
            .ok()
            .map(|value| (header::ACCESS_CONTROL_EXPOSE_HEADERS, value)),
    );
    // Some browsers wait for a body after a 204 that does not say it has none.
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from_static("0"));
    resp
}

/// The MCP and events routes' own answer to an `OPTIONS` request the App's CORS lets through -
/// a CloudEvents validation request (`RouteHandler`): `200` with no body.
async fn mcp_preflight() -> StatusCode {
    StatusCode::OK
}

/// The discovery documents' and the back channel's own answer to the same: `204` with no body.
async fn oauth_preflight() -> StatusCode {
    StatusCode::NO_CONTENT
}

// ============================================================================
// 4. RequestGate & Credential Extraction
// ============================================================================

/// Why a request's credential was not taken (`RequestGate.resolveCredential`).
enum CredentialRefusal {
    /// The client is challenged to authenticate (`RequestGate.getChallenge`).
    Challenged(BearerChallenge),
    /// Its access could not be looked up. Node lets the lookup's exception reach the App's
    /// error handler (`createMCPHandler` hands it to `next`), which answers it as a failure it
    /// cannot explain, naming the request's reference.
    LookupFailed { request_id: String },
}

impl From<BearerChallenge> for CredentialRefusal {
    fn from(challenge: BearerChallenge) -> Self {
        Self::Challenged(challenge)
    }
}

async fn resolve_request_credential(
    state: &McpState,
    headers: &HeaderMap,
) -> Result<McpCredential, CredentialRefusal> {
    let config = &state.oauth.config;
    // With OAuth off, nothing this server issues exists, so an `oumcp_` value is just a key
    // (RequestGate.isIssuedSecret).
    let is_issued_secret =
        |value: &str| !config.disabled && McpOAuthSecret::looks_like_issued_secret(value);

    // 1. x-api-key header: a OneUptime API key, never one of this server's OAuth secrets
    if let Some(raw_key) = headers
        .get(HEADER_X_API_KEY)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if is_issued_secret(raw_key) {
            return Err(BearerChallenge::unauthorized(
                config,
                "The x-api-key header is for a OneUptime API key. Send an OAuth access token in the Authorization header, as a Bearer token.",
            )
            .into());
        }
        return Ok(api_key_credential(state, raw_key).await);
    }

    // 2. Authorization header: a Bearer token in any letter case, or a bare legacy API key
    let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(McpCredential::None);
    };
    let bearer = bearer_value(auth);
    if !is_issued_secret(bearer) {
        return Ok(api_key_credential(state, bearer).await);
    }

    // One of this server's secrets: only an access token is a credential here
    if !McpOAuthSecret::looks_like_access_token(bearer) {
        return Err(BearerChallenge::unauthorized(
            config,
            "Only an access token can be used here. Refresh tokens, authorization codes and client secrets are for the token endpoint.",
        )
        .into());
    }

    match state
        .oauth
        .authenticate_access_token(bearer, Utc::now())
        .await
    {
        Ok(principal) => Ok(McpCredential::OAuth(principal)),
        Err(AccessTokenRefusal::Challenged(challenge)) => Err(challenge.into()),
        Err(AccessTokenRefusal::LookupFailed(why)) => {
            ou_runtime::requests::failed_because(&why);
            Err(CredentialRefusal::LookupFailed {
                request_id: request_id_of(headers),
            })
        }
    }
}

/// The request's id as Node's `RequestId` middleware resolves it: the `X-Request-Id` it came
/// with when that is one well-formed id (Node reads a repeated header as one value, joined
/// with `, `, which is never well-formed), or a fresh one.
fn request_id_of(headers: &HeaderMap) -> String {
    let mut sent = headers.get_all(HEADER_REQUEST_ID).iter();
    match (sent.next().map(HeaderValue::to_str), sent.next()) {
        (Some(Ok(id)), None) if is_valid_request_id(id) => id.to_string(),
        _ => Uuid::new_v4().to_string(),
    }
}

async fn api_key_credential(state: &McpState, raw_key: &str) -> McpCredential {
    match state.api_keys.verify_api_key_detailed(raw_key).await {
        Ok(identity) => McpCredential::ApiKey {
            raw_key: raw_key.to_string(),
            identity,
            error: None,
        },
        Err(error) => McpCredential::ApiKey {
            raw_key: raw_key.to_string(),
            identity: None,
            error: Some(error),
        },
    }
}

fn check_lazy_request_gate(
    state: &McpState,
    body: &Value,
    explicit_toolsets: Option<&[&str]>,
    cred: &McpCredential,
) -> Result<(), BearerChallenge> {
    // With OAuth off there is nowhere to send a client to sign in (RequestGate.getChallenge).
    if state.oauth.config.disabled {
        return Ok(());
    }
    let msgs: Vec<&Value> = match body {
        Value::Array(arr) => arr.iter().collect(),
        single => vec![single],
    };

    for msg in msgs {
        if msg.get("method").and_then(Value::as_str) != Some("tools/call") {
            continue;
        }
        let Some(tool_name) = msg
            .get("params")
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        // What a call needs is read from the tools the request may call (getToolAccess): one it
        // may not call needs nothing, and is told why it cannot be called rather than to sign in.
        let Ok(tool) =
            state
                .catalog
                .resolve_callable_tool(tool_name, explicit_toolsets, state.write_policy)
        else {
            continue;
        };
        match (tool.access, cred) {
            (McpToolAccess::Public, _) => {}
            (_, McpCredential::None) => {
                return Err(BearerChallenge::unauthorized(
                    &state.oauth.config,
                    "Authentication is required for this tool. Sign in with OneUptime, or send a OneUptime API key in the x-api-key header.",
                ));
            }
            (McpToolAccess::Write, McpCredential::OAuth(p)) if !p.can_write => {
                return Err(BearerChallenge::insufficient_scope(
                    &state.oauth.config,
                    "This connection was authorized as read-only, and this tool makes changes. Authorize again and allow read and write access to use it.",
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// The answer to a refused credential: a challenge, or - when its access could not be looked
/// up - the App's answer to a failure it cannot explain (`expressErrorHandler`, which sends
/// `sendUnexplainedError`'s `500`, and `RequestId`'s header).
fn challenge_to_response(refusal: impl Into<CredentialRefusal>) -> Response {
    let ch = match refusal.into() {
        CredentialRefusal::Challenged(challenge) => challenge,
        CredentialRefusal::LookupFailed { request_id } => {
            return unexplained_failure(&request_id);
        }
    };
    let mut resp = (
        ch.status,
        Json(json!({
            "error": ch.error,
            "error_description": ch.error_description
        })),
    )
        .into_response();
    // A challenge naming an unusable configured host is sent without the header.
    let challenge = HeaderValue::from_str(&ch.header_value).ok();
    resp.headers_mut()
        .extend(challenge.map(|val| (header::WWW_AUTHENTICATE, val)));
    // RouteHandler's sendChallenge: a refusal names a credential, so it is never stored.
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// `500 {"error": <the unexplained-failure sentence>, "reference": <the request's>}`, sent as
/// Express sends an object, with the request's id beside it.
fn unexplained_failure(request_id: &str) -> Response {
    let answer = build_error_response(
        ExceptionCode::ServerException,
        "",
        ErrorField::Error,
        None,
        Some(request_id),
        None,
    );
    let mut resp = (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(Value::Object(answer.body)),
    )
        .into_response();
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.extend(
        HeaderValue::from_str(request_id)
            .ok()
            .map(|id| (HeaderName::from_static("x-request-id"), id)),
    );
    resp
}

/// An OAuth endpoint's JSON answer, never to be stored (`OAuthHttp.sendJson`).
fn oauth_json(status: StatusCode, body: impl Serialize) -> Response {
    let mut resp = (status, Json(body)).into_response();
    set_no_store(resp.headers_mut());
    resp
}

fn oauth_err_to_response(err: OAuthError) -> Response {
    let mut resp = oauth_json(err.status, err.to_json());
    if let Some(challenge) = err
        .challenge
        .as_deref()
        .and_then(|value| HeaderValue::from_str(value).ok())
    {
        resp.headers_mut()
            .insert(header::WWW_AUTHENTICATE, challenge);
    }
    resp
}

/// The request's `Authorization` header, however it is encoded.
fn authorization_header(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
}

/// How many reverse proxies we control sit in front of the server and append to
/// `X-Forwarded-For` (`TRUSTED_PROXY_HOPS`, default `1`: the bundled ingress).
pub const DEFAULT_TRUSTED_PROXY_HOPS: usize = 1;

/// No address is longer than this (`MAX_IP_CANDIDATE_LENGTH` in `ClientIp.ts`).
const MAX_IP_CANDIDATE_LENGTH: usize = 64;

/// The client address a request is attributed to for rate limiting, as `resolveClientIp` in
/// `packages/Common/Server/Utils/ClientIp.ts` reads it.
///
/// Only the RIGHT-hand end of `X-Forwarded-For` is trustworthy: every proxy appends the peer it
/// accepted the connection from, so the leftmost entries are whatever the caller sent. The entry
/// `trusted_proxy_hops` in from the right is the one our own proxy wrote. Entries are never
/// dropped, so a caller cannot slide its own value into that position, and an unparseable entry
/// there is no address at all rather than a reason to read further left. With fewer entries than
/// trusted hops (or `0` hops) only the transport peer is used.
pub fn resolve_client_ip(
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    trusted_proxy_hops: usize,
) -> Option<IpAddr> {
    let peer = peer.map(|ip| ip.to_canonical());
    if trusted_proxy_hops == 0 {
        return peer;
    }
    let joined = headers
        .get_all("x-forwarded-for")
        .iter()
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
        .collect::<Vec<_>>()
        .join(",");
    if joined.trim().is_empty() {
        return peer;
    }
    let entries: Vec<&str> = joined.split(',').collect();
    match entries.len().checked_sub(trusted_proxy_hops) {
        Some(index) => normalize_ip_candidate(entries[index]),
        None => peer,
    }
}

/// One `X-Forwarded-For` entry as a bare address (`normalizeIpCandidate` in `ClientIp.ts`):
/// surrounding whitespace and quotes, `[v6]:port`, `v4:port` and the IPv4-mapped IPv6 spelling
/// are all accepted; anything else (`unknown`, `_hidden`) is no address. An IPv4 host written as
/// IPv4-mapped IPv6 is that IPv4 host, as `getRateLimitClient` counts it.
fn normalize_ip_candidate(candidate: &str) -> Option<IpAddr> {
    if candidate.is_empty() || candidate.len() > MAX_IP_CANDIDATE_LENGTH {
        return None;
    }
    let mut value = candidate.trim();
    value = value.strip_prefix('"').unwrap_or(value);
    value = value.strip_suffix('"').unwrap_or(value).trim();
    if let Some(inner) = value
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .filter(|(_, port)| port.is_empty() || is_port_suffix(port))
        .map(|(inner, _)| inner)
    {
        value = inner;
    }
    if let Some((address, _)) = value
        .split_once(':')
        .filter(|(address, port)| address.contains('.') && !port.contains(':'))
    {
        value = address;
    }
    value.parse::<IpAddr>().ok().map(|ip| ip.to_canonical())
}

fn is_port_suffix(value: &str) -> bool {
    value
        .strip_prefix(':')
        .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
}

/// The client this request is counted against: its resolved address, or `unknown` (one shared
/// counter, the conservative direction) when none can be established (`resolveClientIp`).
fn rate_limit_client(state: &McpState, headers: &HeaderMap, extensions: &Extensions) -> String {
    let peer = extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip());
    resolve_client_ip(headers, peer, state.trusted_proxy_hops)
        .map_or_else(|| "unknown".to_string(), |ip| ip.to_string())
}

/// Counts a request against its client in `bucket` (Node's `McpOAuthRateLimit` middleware).
async fn rate_limit(
    state: &McpState,
    bucket: McpRateLimitBucket,
    headers: &HeaderMap,
    extensions: &Extensions,
) -> Result<(), RateLimitRefusal> {
    let client = rate_limit_client(state, headers, extensions);
    state.oauth.rate_limiter.check(bucket, &client, None).await
}

/// Counts a `POST /mcp` request against its client (3000 per window) and, when it carries a
/// credential, against that credential (1500 per window), together, as Node's `McpRequest`
/// bucket counts them.
async fn check_mcp_request_rate_limits(
    state: &McpState,
    headers: &HeaderMap,
    extensions: &Extensions,
) -> Result<(), RateLimitRefusal> {
    let client = rate_limit_client(state, headers, extensions);
    let credential = credential_rate_limit_key(headers);
    state
        .oauth
        .rate_limiter
        .check(
            McpRateLimitBucket::McpRequest,
            &client,
            credential.as_deref(),
        )
        .await
}

/// The presented credential as a counter key (`McpOAuthRateLimit.resolveCredentialKey`).
///
/// Read from the raw headers before anything is verified - `x-api-key`, then `apikey`, then
/// the `Authorization` header's Bearer value (or the whole header when it is not Bearer) - and
/// hashed, so no secret is written into a cache key. A request whose credential would be
/// refused is counted all the same: refusing it is work too.
fn credential_rate_limit_key(headers: &HeaderMap) -> Option<String> {
    let header_value = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    let credential = header_value(HEADER_X_API_KEY)
        .or_else(|| header_value("apikey"))
        .or_else(|| header_value(header::AUTHORIZATION.as_str()).map(bearer_value))?;
    let mut key = McpOAuthSecret::hash(credential);
    key.truncate(32);
    Some(key)
}

/// The token of an `Authorization: Bearer <token>` header, the scheme matched in any letter
/// case (`/^Bearer\s+(.+)$/i`); a header in any other form is taken whole.
fn bearer_value(authorization: &str) -> &str {
    strip_auth_scheme(authorization, "Bearer")
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .unwrap_or(authorization)
}

/// A rate-limited JSON-RPC request: Node's `mcpRateLimitMiddleware` refusal.
fn mcp_rate_limit_refusal(refusal: RateLimitRefusal) -> Response {
    let body = json!({
        "jsonrpc": "2.0",
        "error": { "code": -32000, "message": "Too many MCP requests. Please try again later." },
        "id": null,
    });
    with_retry_after((refusal.status(), Json(body)).into_response(), refusal)
}

/// A rate-limited back-channel request, as an OAuth error (`rejectAsOAuthError`).
fn oauth_rate_limit_refusal(refusal: RateLimitRefusal) -> Response {
    with_retry_after(oauth_err_to_response(refusal.to_oauth_error()), refusal)
}

/// A rate-limited authorization request (`rejectAuthorization`): a browser navigation, so a short
/// plain-text page rather than a redirect that would bounce the flood back through consent.
fn authorize_rate_limit_refusal(refusal: RateLimitRefusal) -> Response {
    let mut resp = (
        refusal.status(),
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        TOO_MANY_REQUESTS_DESCRIPTION,
    )
        .into_response();
    set_no_store(resp.headers_mut());
    with_retry_after(resp, refusal)
}

fn with_retry_after(mut resp: Response, refusal: RateLimitRefusal) -> Response {
    if let Some(secs) = refusal.retry_after_secs() {
        resp.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(secs));
    }
    resp
}

/// Nothing an OAuth endpoint says may be stored (`OAuthHttp.setNoStore`, RFC 6749 section 5.1).
fn set_no_store(headers: &mut HeaderMap) {
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The refusal names the ceiling a body passed: the objects, arrays and strings it holds,
    /// when a route reads fewer of those than values (none of this crate's routes does).
    #[test]
    fn a_body_over_its_objects_ceiling_is_told_that_ceiling() {
        let limit = RequestBodyLimit {
            bytes: 1024,
            values: 10,
            objects_arrays_and_strings: 2,
        };
        assert_eq!(hold_json_values(br#"["a", 1]"#, limit), Ok(()));
        assert_eq!(
            hold_json_values(b"[1,2,3,4,5,6,7,8,9,10]", limit),
            Err(BodyRefusal::TooManyJsonValues {
                passed: JsonElementLimit::Values,
                limit: 10,
            })
        );
        let refused = hold_json_values(br#"["a", "b", 1]"#, limit);
        assert_eq!(
            refused,
            Err(BodyRefusal::TooManyJsonValues {
                passed: JsonElementLimit::ObjectsArraysAndStrings,
                limit: 2,
            })
        );
        assert_eq!(
            refused.err().map(BodyRefusal::message),
            Some("The request body holds more than 2 JSON objects, arrays and strings, the most OneUptime reads in one request to this address, so this did not finish. Send less in each request.".to_string())
        );
    }

    #[test]
    fn mcp_server_credentials_and_webhook_secrets_redacted_in_debug() {
        let cred = McpCredential::ApiKey {
            raw_key: "raw-mcp-api-key-123".into(),
            identity: None,
            error: None,
        };
        let cred_dbg = format!("{cred:?}");
        assert!(cred_dbg.contains("[REDACTED]"));
        assert!(!cred_dbg.contains("raw-mcp-api-key-123"));

        let verifier = InMemoryApiKeyVerifier::new();
        verifier.insert(
            "secret-map-api-key",
            ApiKeyIdentity {
                project_id: None,
                key_id: None,
                key_name: "k".into(),
                permissions: Vec::new(),
                can_write: false,
                is_master_admin: false,
            },
        );
        let ver_dbg = format!("{verifier:?}");
        assert!(ver_dbg.contains("[REDACTED]"));
        assert!(!ver_dbg.contains("secret-map-api-key"));

        let sub = crate::closed_loop_events::AgentEventWebhookSubscription {
            id: "wh-1".into(),
            project_id: "p-1".into(),
            url: "https://hooks.example".into(),
            secret: "whsec_mcp_secret_999".into(),
            event_types: vec![crate::closed_loop_events::McpClosedLoopEventType::FixRegressed],
            service_ids: None,
            code_repository_ids: None,
            enabled: true,
            created_at: Utc::now().to_rfc3339(),
        };
        let sub_dbg = format!("{sub:?}");
        assert!(sub_dbg.contains("[REDACTED]"));
        assert!(!sub_dbg.contains("whsec_mcp_secret_999"));
    }
}
