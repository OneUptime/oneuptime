//! MCP JSON-RPC 2.0 Streamable HTTP server, Transport Negotiation, Lazy RequestGate,
//! OAuth 2.1 HTTP route handlers, Audit Log emission, Live Closed-Loop SSE events (`/mcp/events`),
//! and SSRF-guarded Agent Webhooks (`/mcp/webhooks`).

use crate::always_ask::{ASKS_IN_EVERY_MODE_REFUSAL_PREFIX, ASKS_IN_EVERY_MODE_SUGGESTION};
use crate::authorization::authorization_location;
use crate::catalog::{
    parse_toolsets_param, unknown_toolsets_message, InMemoryMcpBackend, McpCatalog, McpToolAccess,
    McpToolBackend, McpToolDescriptor, McpToolFailure, ToolCallRefusal, ToolExecutionContext,
    WritePolicy, AVAILABLE_TOOLSETS, CALL_READ_TOOL_NAME, NOT_OFFERED_YET_SUGGESTION,
};
use crate::closed_loop_events::{
    format_sse_comment, format_sse_event, format_sse_retry, parse_mcp_event_filter_query,
    to_public_webhook_subscription, validate_webhook_subscription_input, McpClosedLoopEvent,
    McpEventFilterQueryInput,
};
use crate::consent::{self, ConsentCall, InMemoryProjectDirectory, ProjectDirectory};
use crate::event_broadcaster::{
    McpEventBroadcaster, McpEventPublishResult, McpSseSubscribeRefusal, McpSseSubscription,
    RegisterWebhookRequest, WebhookRegistrationError,
};
use crate::oauth::{
    strip_auth_scheme, AccessTokenRefusal, AuthenticatedOAuthPrincipal, AuthorizeParams,
    BearerChallenge, CimdResolver, ClientMetadata, InMemoryLiveAccessChecker, LiveAccessChecker,
    McpOAuthConfig, McpOAuthSecret, McpOAuthServer, McpRateLimitBucket, McpRateLimiter, OAuthError,
    OAuthParameters, RateLimitRefusal, RevocationParams, TokenEndpointParams,
    AUTHORIZATION_SERVER_WELL_KNOWN_SUFFIX, OAUTH_MAX_BODY_BYTES,
    PROTECTED_RESOURCE_WELL_KNOWN_SUFFIX, TOO_MANY_REQUESTS_DESCRIPTION,
};
use crate::qs::{self, FormRefusal};
use crate::sdk_schema;
use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Path, RawQuery, State};
use axum::http::{header, Extensions, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use flate2::read::ZlibDecoder;
use futures::{stream, StreamExt as _};
use ou_base_api::AuthResolver;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{holds_project_wide, UserPermission};
use ou_http_kit::sign_oneuptime_webhook;
use ou_runtime::app_metrics::automation;
use ou_security::{
    is_json_body_content_type, CorsConfig, GzipBodyError, GzipRequestBody, JsonElementLimit,
    JsonElementTally, RequestBodyLimit, CORS_EXPOSED_HEADERS, CORS_PREFLIGHT_MAX_AGE_SECONDS,
    DEFAULT_REQUEST_BODY_BYTES,
};
use ou_wire::{
    build_error_response, is_valid_request_id, ErrorField, ExceptionCode, HEADER_REQUEST_ID,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Supported MCP protocol revisions (oldest-first for highest-common-version negotiation).
///
/// The MCP SDK's own list, which Node's server speaks (`SUPPORTED_PROTOCOL_VERSIONS` in
/// `@modelcontextprotocol/sdk`), oldest first.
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
/// not parse.
pub fn parse_json_body(body: &[u8]) -> Result<Value, BodyRefusal> {
    if body.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    serde_json::from_slice::<Value>(body)
        .ok()
        .filter(|v| v.is_object() || v.is_array())
        .ok_or(BodyRefusal::InvalidJson)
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

/// Pluggable API key verifier for legacy non-OAuth MCP callers.
#[async_trait]
pub trait ApiKeyVerifier: Send + Sync + std::fmt::Debug {
    /// Resolves `raw_key`, returning `None` if invalid/unknown.
    async fn verify_api_key(&self, raw_key: &str) -> Option<ApiKeyIdentity>;
}

/// In-memory API key store for unit & integration tests.
#[derive(Default)]
pub struct InMemoryApiKeyVerifier {
    keys: RwLock<HashMap<String, ApiKeyIdentity>>,
}

impl std::fmt::Debug for InMemoryApiKeyVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InMemoryApiKeyVerifier")
            .field("key_count", &self.keys.read().len())
            .field("keys", &"[REDACTED]")
            .finish()
    }
}

impl InMemoryApiKeyVerifier {
    /// Creates an empty API key store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an API key mapping.
    pub fn insert(&self, raw_key: impl Into<String>, identity: ApiKeyIdentity) {
        self.keys.write().insert(raw_key.into(), identity);
    }
}

#[async_trait]
impl ApiKeyVerifier for InMemoryApiKeyVerifier {
    async fn verify_api_key(&self, raw_key: &str) -> Option<ApiKeyIdentity> {
        self.keys.read().get(raw_key.trim()).cloned()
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
    },
    /// Live-verified OAuth 2.1 principal carrying a 60s signed `McpDelegationToken`.
    OAuth(AuthenticatedOAuthPrincipal),
}

impl std::fmt::Debug for McpCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::ApiKey { identity, .. } => f
                .debug_struct("ApiKey")
                .field("raw_key", &"[REDACTED]")
                .field("identity", identity)
                .finish(),
            Self::OAuth(principal) => f.debug_tuple("OAuth").field(principal).finish(),
        }
    }
}

impl McpCredential {
    /// Builds `ToolExecutionContext` (forwarding ONLY the 60s `McpDelegationToken`, NEVER raw
    /// `oumcp_at_`; an API key, which is the caller's own credential, as it came).
    ///
    /// A key this server could not verify is still sent on, and nothing else of it is known: a
    /// tool that calls a route as the caller is told by the route why it was refused, as Node's
    /// tools were (an unknown key, a blocked project, a plan without API keys).
    pub fn to_execution_context(&self) -> ToolExecutionContext {
        match self {
            Self::None => ToolExecutionContext::default(),
            Self::ApiKey { raw_key, identity } => match identity {
                Some(id) => ToolExecutionContext {
                    project_id: id.project_id.clone(),
                    api_key: Some(raw_key.clone()),
                    mcp_client_name: Some(id.key_name.clone()),
                    permissions: id.permissions.clone(),
                    can_write: id.can_write,
                    is_master_admin: id.is_master_admin,
                    ..ToolExecutionContext::default()
                },
                None => ToolExecutionContext {
                    api_key: Some(raw_key.clone()),
                    ..ToolExecutionContext::default()
                },
            },
            Self::OAuth(p) => ToolExecutionContext {
                project_id: Some(p.project_id.clone()),
                user_id: Some(p.user_id.clone()),
                user_email: Some(p.user_email.clone()),
                user_name: Some(p.user_name.clone()),
                is_oauth: true,
                delegation_token: Some(p.delegation_token.clone()),
                mcp_client_id: Some(p.client_id.clone()),
                mcp_client_name: Some(p.client_name.clone()),
                permissions: p.permissions.clone(),
                can_write: p.can_write,
                is_master_admin: false,
                api_key: None,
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
#[derive(Debug, Default)]
pub struct InMemoryMcpAuditStore {
    entries: RwLock<Vec<McpAuditEntry>>,
}

impl InMemoryMcpAuditStore {
    /// Creates an empty in-memory audit store.
    pub fn new() -> Self {
        Self::default()
    }
}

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
    pub(crate) project_directory: Arc<dyn ProjectDirectory>,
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
    /// Creates an `McpState` with in-process cache, Schema-IR catalog, and in-memory backends.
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
            project_directory: Arc::new(InMemoryProjectDirectory::new()),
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
        self.project_directory = directory;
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
        Err(AccessTokenRefusal::LookupFailed(_)) => Err(CredentialRefusal::LookupFailed {
            request_id: request_id_of(headers),
        }),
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
    McpCredential::ApiKey {
        raw_key: raw_key.to_string(),
        identity: state.api_keys.verify_api_key(raw_key).await,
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

// ============================================================================
// 5. MCP Streamable HTTP Endpoints (`/mcp`, `/mcp/tools`, `/mcp/health`)
// ============================================================================

/// Every value a query gives `toolsets`, as Express's query parser (`qs`) gathers them: the
/// parameter repeated, or written `toolsets[]`, makes an array of its values. qs's other forms
/// (`toolsets[0]`, `toolsets[name]`) are not read, as no client writes them.
fn toolsets_query_values(query: Option<&str>) -> Vec<String> {
    // `parseToolsetsQuery(req.query.toolsets)`: a string, or the strings in an array.
    match qs::parse_query(query.unwrap_or_default())
        .get_mut("toolsets")
        .map(Value::take)
    {
        Some(Value::String(toolsets)) => vec![toolsets],
        Some(Value::Array(entries)) => entries
            .into_iter()
            .filter_map(|entry| match entry {
                Value::String(toolsets) => Some(toolsets),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The toolsets a request asked for, or Node's refusal of those it does not know.
fn requested_toolsets(query: Option<&str>) -> Result<Option<Vec<&'static str>>, Vec<String>> {
    let values = toolsets_query_values(query);
    parse_toolsets_param(values.iter().map(String::as_str))
}

async fn mcp_post_handler(
    State(state): State<Arc<McpState>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    extensions: Extensions,
    body: Body,
) -> Response {
    // 0. Rate limits, before anything else is read (Node's mcpRateLimitMiddleware)
    if let Err(refusal) = check_mcp_request_rate_limits(&state, &headers, &extensions).await {
        return mcp_rate_limit_refusal(refusal);
    }
    let limit = state.request_body_limit;
    let raw_body = match read_bounded_body(body, limit.bytes).await {
        Ok(raw) => raw,
        Err(refusal) => return refusal.into_response(),
    };

    // 1. The body, bounded, and read as JSON when it is labelled JSON or - with a body - labelled
    //    as plain text or bytes, or not at all (labelJsonRpcBodyAsJson). Under any other label
    //    it is not read, and the transport refuses it below, once the caller is known.
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    let read_as_json = reads_mcp_body_as_json(content_type, !raw_body.is_empty());
    //    Its JSON values are counted whatever its label. Node's App counts those of a body
    //    labelled JSON as it reads it, and the route then parses one it relabelled uncounted,
    //    which would let any caller past the limit by labelling its body text/plain.
    let read = match read_as_json {
        true => decode_bounded_body(&headers, &raw_body, limit, true)
            .and_then(|decoded| parse_json_body(&decoded)),
        false => Ok(Value::Null),
    };
    let parsed = match read {
        Ok(v) => v,
        Err(refusal) => return refusal.into_response(),
    };

    // 2. The toolsets asked for; any it does not know is refused, all of them named
    let explicit_toolsets = match requested_toolsets(query.as_deref()) {
        Ok(toolsets) => toolsets,
        Err(invalid) => {
            let data = json!({
                "invalidToolsets": invalid,
                "availableToolsets": AVAILABLE_TOOLSETS,
            });
            let message = unknown_toolsets_message(&invalid);
            return transport_refusal_with(
                StatusCode::BAD_REQUEST,
                JSONRPC_INVALID_PARAMS,
                &message,
                data,
            );
        }
    };

    // 3. Resolve the credential
    let cred = match resolve_request_credential(&state, &headers).await {
        Ok(c) => c,
        Err(ch) => return challenge_to_response(ch),
    };

    // 4. Lazy RequestGate BEFORE JSON-RPC dispatch
    let explicit = explicit_toolsets.as_deref();
    if let Err(ch) = check_lazy_request_gate(&state, &parsed, explicit, &cred) {
        return challenge_to_response(ch);
    }

    // 5. MCP-Protocol-Version negotiation (an unusable header is dropped on `initialize`)
    let proto_hdr = headers
        .get(HEADER_MCP_PROTOCOL_VERSION)
        .and_then(|v| v.to_str().ok());
    // A newer dated version is taken as the newest spoken; nothing is said of it in the answer,
    // as the SDK says nothing of the version a request was answered on.
    match negotiate_protocol_version(proto_hdr) {
        ProtocolNegotiationOutcome::Unsupported(requested) if !is_initialize_body(&parsed) => {
            let supported = SUPPORTED_PROTOCOL_VERSIONS.join(", ");
            let message = format!("Bad Request: Unsupported MCP protocol version: {requested}. This server supports {supported}. Send an MCP-Protocol-Version header with one of those versions, or omit the header to use the version agreed during initialize.");
            let data = json!({
                "requestedProtocolVersion": requested,
                "supportedProtocolVersions": SUPPORTED_PROTOCOL_VERSIONS,
            });
            return transport_refusal_with(StatusCode::BAD_REQUEST, -32000, &message, data);
        }
        _ => {}
    }

    // 6. Accept header negotiation (Node reads repeated headers as one, joined with ", ")
    let accept = joined_header(&headers, header::ACCEPT);
    let format = negotiate_response_format(accept.as_deref());
    if format == ResponseFormat::Unacceptable {
        let requested = accept.as_deref().map(str::trim).unwrap_or_default();
        let message = format!("Not Acceptable: This endpoint responds with application/json or text/event-stream, but the request's Accept header (\"{requested}\") allows neither.");
        let data = json!({
            "requestedAccept": requested,
            "supportedContentTypes": ["application/json", "text/event-stream"],
        });
        return transport_refusal_with(StatusCode::NOT_ACCEPTABLE, -32000, &message, data);
    }

    // 7. A body under a label the route does not read, refused as the SDK's transport refuses it
    if !read_as_json {
        let message = "Unsupported Media Type: Content-Type must be application/json";
        return transport_refusal(StatusCode::UNSUPPORTED_MEDIA_TYPE, -32000, message);
    }

    // 8. The messages, read and refused as the MCP SDK's transport reads and refuses them
    let items = match parsed {
        Value::Array(items) => items,
        single => vec![single],
    };
    if items.len() > MAX_JSONRPC_BATCH_SIZE {
        let message =
            format!("Invalid Request: Batch must not exceed {MAX_JSONRPC_BATCH_SIZE} messages");
        return transport_refusal(StatusCode::BAD_REQUEST, JSONRPC_INVALID_REQUEST, &message);
    }
    let Some(messages) = items
        .iter()
        .map(read_jsonrpc_message)
        .collect::<Option<Vec<_>>>()
    else {
        let message = "Parse error: Invalid JSON-RPC message";
        return transport_refusal(StatusCode::BAD_REQUEST, JSONRPC_PARSE_ERROR, message);
    };
    if messages.len() > 1 && items.iter().any(is_initialize_request) {
        let message = "Invalid Request: Only one initialization request is allowed";
        return transport_refusal(StatusCode::BAD_REQUEST, JSONRPC_INVALID_REQUEST, message);
    }

    // 9. Each request answered in turn; notifications and responses are answered with nothing
    let mut responses = Vec::new();
    for message in &messages {
        if let JsonRpcMessage::Request(request) = message {
            let explicit = explicit_toolsets.as_deref();
            responses.push(dispatch_jsonrpc_request(&state, request, explicit, &cred).await);
        }
    }

    // 10. Answered as the SDK's stateless transport answers - with no session, and nothing said
    //     of the version: nothing to answer is a 202; otherwise a lone answer as itself and
    //     several as an array, or each as an event of its own on an event stream.
    if responses.is_empty() {
        return StatusCode::ACCEPTED.into_response();
    }
    match format {
        ResponseFormat::ServerSentEvents => {
            let events: String = responses
                .iter()
                .map(|response| format!("event: message\ndata: {response}\n\n"))
                .collect();
            let headers = [
                (header::CONTENT_TYPE, "text/event-stream"),
                (header::CACHE_CONTROL, "no-cache, no-transform"),
                (HeaderName::from_static("x-accel-buffering"), "no"),
            ];
            (StatusCode::OK, headers, events).into_response()
        }
        ResponseFormat::Json | ResponseFormat::Unacceptable => {
            let body = match <[Value; 1]>::try_from(responses) {
                Ok([one]) => one,
                Err(several) => Value::Array(several),
            };
            (StatusCode::OK, Json(body)).into_response()
        }
    }
}

/// A JSON-RPC request: a message that expects an answer.
#[derive(Debug)]
struct JsonRpcRequest<'a> {
    id: &'a Value,
    method: &'a str,
    params: Option<&'a Map<String, Value>>,
}

/// What a JSON-RPC message is, read as the MCP SDK's transport reads one
/// (`JSONRPCMessageSchema`): each kind strict, holding no member beyond its own. Notifications
/// (`notifications/initialized`, `notifications/cancelled`, ...) and a client's answers to a
/// server's requests - this server sends none - are taken and answered with nothing.
#[derive(Debug)]
enum JsonRpcMessage<'a> {
    Request(JsonRpcRequest<'a>),
    NotificationOrResponse,
}

/// A JavaScript safe integer, as zod's `number().int()` takes one.
fn is_safe_integer(value: &Value) -> bool {
    const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
    value
        .as_f64()
        .is_some_and(|n| n.fract() == 0.0 && n.abs() <= MAX_SAFE_INTEGER)
}

/// A request id, as the SDK's `RequestIdSchema` takes one: a string or a safe integer (no null).
fn is_request_id(value: &Value) -> bool {
    value.is_string() || is_safe_integer(value)
}

/// Params or a result, as the SDK reads them: an object whose `_meta`, if any, is an object whose
/// progress token is an id and whose related task names its own (`RequestMetaSchema`).
fn has_valid_meta(object: &Map<String, Value>) -> bool {
    match object.get("_meta") {
        None => true,
        Some(Value::Object(meta)) => {
            meta.get("progressToken").is_none_or(is_request_id)
                && meta
                    .get(RELATED_TASK_META_KEY)
                    .is_none_or(|task| task.get("taskId").is_some_and(Value::is_string))
        }
        Some(_) => false,
    }
}

fn read_jsonrpc_message(value: &Value) -> Option<JsonRpcMessage<'_>> {
    let message = value
        .as_object()
        .filter(|m| m.get("jsonrpc").and_then(Value::as_str) == Some("2.0"))?;
    let has_only = |members: &[&str]| message.keys().all(|key| members.contains(&key.as_str()));
    let params = match message.get("params") {
        None => None,
        Some(Value::Object(params)) if has_valid_meta(params) => Some(params),
        Some(_) => return None,
    };
    let id = message.get("id");
    match message.get("method") {
        Some(Value::String(method)) => match id {
            Some(id) if is_request_id(id) && has_only(&["jsonrpc", "id", "method", "params"]) => {
                Some(JsonRpcMessage::Request(JsonRpcRequest {
                    id,
                    method,
                    params,
                }))
            }
            None if has_only(&["jsonrpc", "method", "params"]) => {
                Some(JsonRpcMessage::NotificationOrResponse)
            }
            _ => None,
        },
        Some(_) => None,
        None => {
            let result = id.is_some_and(is_request_id)
                && has_only(&["jsonrpc", "id", "result"])
                && message
                    .get("result")
                    .and_then(Value::as_object)
                    .is_some_and(has_valid_meta);
            let error = id.is_none_or(is_request_id)
                && has_only(&["jsonrpc", "id", "error"])
                && message.get("error").is_some_and(|error| {
                    error.get("code").is_some_and(is_safe_integer)
                        && error.get("message").is_some_and(Value::is_string)
                });
            (result || error).then_some(JsonRpcMessage::NotificationOrResponse)
        }
    }
}

/// An `initialize` request, as the SDK's `isInitializeRequest` tells one: with the protocol
/// version, capabilities and client name and version its `InitializeRequestSchema` requires.
fn is_initialize_request(message: &Value) -> bool {
    let params = message.get("params");
    let client = params.and_then(|p| p.get("clientInfo"));
    message.get("method").and_then(Value::as_str) == Some("initialize")
        && params
            .and_then(|p| p.get("protocolVersion"))
            .is_some_and(Value::is_string)
        && params
            .and_then(|p| p.get("capabilities"))
            .is_some_and(Value::is_object)
        && client
            .and_then(|c| c.get("name"))
            .is_some_and(Value::is_string)
        && client
            .and_then(|c| c.get("version"))
            .is_some_and(Value::is_string)
}

/// A request the MCP SDK's transport refuses as a whole, as it refuses one
/// (`createJsonErrorResponse`): a JSON-RPC error with no id.
fn transport_refusal(status: StatusCode, code: i64, message: &str) -> Response {
    (status, Json(jsonrpc_error(Value::Null, code, message))).into_response()
}

/// A refusal of Node's own negotiation (`RouteHandler`), shaped as the SDK's, with `data`.
fn transport_refusal_with(status: StatusCode, code: i64, message: &str, data: Value) -> Response {
    let mut refusal = jsonrpc_error(Value::Null, code, message);
    refusal["error"]["data"] = data;
    (status, Json(refusal)).into_response()
}

/// A header as Node reads it: its values joined with ", " (as Node's HTTP parser joins repeated
/// headers), or nothing when there is none.
fn joined_header(headers: &HeaderMap, name: HeaderName) -> Option<String> {
    let values: Vec<&str> = headers
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// Answers one request as Node's `McpServer` does: it offers tools alone, so `initialize`,
/// `ping`, `tools/list` and `tools/call` are answered and every other method is "Method not
/// found" (the SDK's `Protocol`). A request asking for a task is refused before its params are
/// read, as the server offers no tasks; params that do not fit the SDK's schema for the method
/// are refused with zod's issue list (`sdk_schema`).
async fn dispatch_jsonrpc_request(
    state: &McpState,
    request: &JsonRpcRequest<'_>,
    explicit_toolsets: Option<&[&str]>,
    cred: &McpCredential,
) -> Value {
    let params = request.params.cloned().map(Value::Object);
    let params = params.as_ref();
    let (id, method) = (request.id.clone(), request.method);
    let read: fn(Option<&Value>) -> Result<(), String> = match method {
        "initialize" => sdk_schema::read_initialize_params,
        "ping" => |_: Option<&Value>| Ok(()),
        "tools/list" => sdk_schema::read_list_tools_params,
        "tools/call" => sdk_schema::read_call_tool_params,
        _ => return jsonrpc_error(id, JSONRPC_METHOD_NOT_FOUND, "Method not found"),
    };
    if sdk_schema::asks_for_task(params) {
        let message = format!("Server does not support task creation (required for {method})");
        return jsonrpc_error(id, JSONRPC_INTERNAL_ERROR, &message);
    }
    if let Err(issues) = read(params) {
        return jsonrpc_error(id, JSONRPC_INTERNAL_ERROR, &issues);
    }
    let member = |name: &str| params.and_then(|p| p.get(name));
    match method {
        "initialize" => {
            // The version asked for when it is spoken, else the newest (the SDK's
            // `_oninitialize`); no session is opened, as none is in stateless mode.
            let requested = member("protocolVersion").and_then(Value::as_str);
            let agreed = requested
                .filter(|v| SUPPORTED_PROTOCOL_VERSIONS.contains(v))
                .unwrap_or(LATEST_PROTOCOL_VERSION);
            let result = json!({
                "protocolVersion": agreed,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": MCP_SERVER_NAME, "version": state.server_version },
            });
            jsonrpc_ok(id, result)
        }
        "tools/list" => {
            let list: Vec<Value> = state
                .catalog
                .list_tools(explicit_toolsets, state.write_policy)
                .into_iter()
                .map(McpToolDescriptor::to_mcp_wire_json)
                .collect();
            jsonrpc_ok(id, json!({ "tools": list }))
        }
        "tools/call" => {
            let name = member("name").and_then(Value::as_str).unwrap_or_default();
            let arguments = member("arguments")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            match call_tool(state, name, &arguments, explicit_toolsets, cred).await {
                Ok(result) => jsonrpc_ok(id, result),
                Err(message) => jsonrpc_error(id, JSONRPC_METHOD_NOT_FOUND, &message),
            }
        }
        _ => jsonrpc_ok(id, json!({})),
    }
}

/// Runs a tool as Node's tool handler runs one (`executeCallTool`), answering with its result,
/// or with an error result the agent can read; a tool the request may not call by that name is
/// a protocol error (`Err`, "Method not found").
///
/// Node holds a read-only connection's call of a tool that writes a second time here; the gate
/// before dispatch is the only way to a tool in this port and refuses it, so it is held once.
async fn call_tool(
    state: &McpState,
    name: &str,
    arguments: &Map<String, Value>,
    explicit_toolsets: Option<&[&str]>,
    cred: &McpCredential,
) -> Result<Value, String> {
    let started = Instant::now();
    let answered = call_tool_uncounted(state, name, arguments, explicit_toolsets, cred).await;
    count_tool_call(state, name, &answered, started);
    answered
}

/// Counts a tool call in OneUptime's own metrics, as Node's tool handler counted it
/// (`recordToolMetric`): by the tool's name, `unknown` for a name no tool has, and by outcome:
/// `success`, `refused` for an error result the agent reads, `error` for a call that failed.
fn count_tool_call(
    state: &McpState,
    name: &str,
    answered: &Result<Value, String>,
    started: Instant,
) {
    let is_known = !matches!(
        state
            .catalog
            .resolve_callable_tool(name, None, state.write_policy),
        Err(ToolCallRefusal::Unknown { .. })
    );
    let outcome = match answered {
        Ok(result) if result.get("isError").and_then(Value::as_bool) == Some(true) => "refused",
        Ok(_) => "success",
        Err(_) => "error",
    };
    automation::record(
        &automation::MCP_TOOL_CALL_COUNT,
        &automation::MCP_TOOL_CALL_DURATION,
        started.elapsed().as_secs_f64() * 1000.0,
        &[
            ("mcp.tool.name", if is_known { name } else { "unknown" }),
            ("outcome", outcome),
        ],
    );
}

async fn call_tool_uncounted(
    state: &McpState,
    name: &str,
    arguments: &Map<String, Value>,
    explicit_toolsets: Option<&[&str]>,
    cred: &McpCredential,
) -> Result<Value, String> {
    let tool = match state.catalog.resolve_callable_tool(
        name,
        explicit_toolsets,
        state.write_policy,
    ) {
        Ok(tool) => tool,
        Err(refusal @ ToolCallRefusal::TurnedOff(_)) => {
            let suggestion = "Do not retry this tool: it is turned off on this server. The tools it lists still work.";
            return Ok(tool_error_result(
                name,
                &refusal.message(),
                Some(suggestion),
            ));
        }
        // One of OneUptime's tools this server does not offer yet: in-band, so the agent reads
        // that nothing was done rather than a protocol error it may not show (#14465).
        Err(refusal @ ToolCallRefusal::NotOfferedYet { .. }) => {
            return Ok(tool_error_result(
                name,
                &refusal.message(),
                Some(NOT_OFFERED_YET_SUGGESTION),
            ));
        }
        Err(refusal) => return Err(refusal.message()),
    };
    // `oneuptime_call_read_tool` runs the read-only tool it names, as that tool is run.
    let mut target_arguments: Option<Map<String, Value>> = None;
    let tool = if tool.name == CALL_READ_TOOL_NAME {
        match resolve_read_tool_call(state, arguments, explicit_toolsets) {
            Ok((target, target_args)) => {
                target_arguments = Some(target_args);
                target
            }
            Err((error, suggestion)) => {
                return Ok(tool_error_result(
                    CALL_READ_TOOL_NAME,
                    &error,
                    Some(&suggestion),
                ));
            }
        }
    } else {
        tool
    };
    let arguments = target_arguments.as_ref().unwrap_or(arguments);
    if matches!(cred, McpCredential::None) && tool.access != McpToolAccess::Public {
        // Node's generated tools say where to learn more; its workflow tools do not.
        let message = match tool.table_name {
            Some(_) => "API key is required. Please provide the x-api-key header in your MCP server configuration. Use 'oneuptime_help' to learn more.",
            None => "API key is required. Please provide the x-api-key header in your MCP server configuration.",
        };
        return Ok(tool_error_result(name, message, None));
    }

    let ctx = cred.to_execution_context();
    // Removing a store's owners deletes them: refused when MCP_ALLOW_DESTRUCTIVE=false.
    if !state.write_policy.allow_destructive
        && ctx.is_oauth
        && crate::data_security_tools::is_deleting_call(&tool.name, arguments)
    {
        return Ok(tool_error_result(name, state.write_policy.refusal(), None));
    }
    let result = state
        .backend
        .execute_tool_reporting_status(&state.catalog, tool, arguments, &ctx)
        .await;
    state
        .record_audit_async(McpAuditEntry {
            timestamp: Utc::now(),
            tool_name: tool.name.clone(),
            project_id: ctx.project_id.clone(),
            user_id: ctx.user_id.clone(),
            mcp_client_id: ctx.mcp_client_id.clone(),
            mcp_client_name: ctx.mcp_client_name.clone(),
            success: result.is_ok(),
        })
        .await;
    Ok(match result {
        Ok(value) => tool_result(&value),
        Err(failure) => {
            // A write OneUptime asks a person about is never retried (getAsksAPersonSuggestion).
            let asks = is_asks_in_every_mode_failure(&failure.message);
            let suggestion = if asks {
                Some(ASKS_IN_EVERY_MODE_SUGGESTION)
            } else if tool.is_analytics {
                // A filter to write again, or what the status the API answered with means.
                crate::telemetry_tools::suggestion_for_failure(&failure, ctx.is_oauth)
            } else if crate::docs_tools::is_docs_tool(&tool.name) {
                // The docs this server could not read are read where OneUptime publishes them.
                Some(crate::docs_tools::NO_DOCS_SUGGESTION)
            } else {
                // What a refusal's status code means (`buildErrorResult`'s
                // `getSuggestionForStatusCode`, for every `OneUptimeApiError`).
                failure.status_code.map(|status| {
                    crate::telemetry_tools::suggestion_for_status(status, ctx.is_oauth)
                })
            };
            api_error_result(name, &failure, suggestion)
        }
    })
}

/// Matches Node's `getAsksAPersonSuggestion`: strips the `"API request failed: <status> - "`
/// prefix before checking whether the underlying refusal starts with
/// [`ASKS_IN_EVERY_MODE_REFUSAL_PREFIX`].
fn is_asks_in_every_mode_failure(message: &str) -> bool {
    let body = message
        .strip_prefix("API request failed: ")
        .and_then(|rest| {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0 {
                rest[digits..].strip_prefix(" - ")
            } else {
                None
            }
        })
        .unwrap_or(message);
    body.starts_with(ASKS_IN_EVERY_MODE_REFUSAL_PREFIX)
}

/// Why `oneuptime_call_read_tool` runs nothing, and what to do next.
type ReadToolCallRefusal = (String, String);

/// What `oneuptime_call_read_tool` runs (`resolveReadToolCall`): the read-only tool its `tool`
/// names, among those the request may call, with its `arguments` - or what it is told instead,
/// and what to do next.
fn resolve_read_tool_call<'a>(
    state: &'a McpState,
    arguments: &Map<String, Value>,
    explicit_toolsets: Option<&[&str]>,
) -> Result<(&'a McpToolDescriptor, Map<String, Value>), ReadToolCallRefusal> {
    let Some(target_name) = arguments
        .get("tool")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return Err((
            "Missing required string parameter 'tool'.".to_owned(),
            "Pass the name of a read-only tool (such as 'list_security_events', 'get_runbook', or 'list_incidents'). Use 'oneuptime_list_resources' to discover tool names.".to_owned(),
        ));
    };
    let target_args = match arguments.get("arguments") {
        None => Map::new(),
        Some(Value::Object(args)) => args.clone(),
        Some(_) => {
            return Err((
                "Parameter 'arguments' must be a JSON object.".to_owned(),
                "Pass an object matching the target tool's parameters, or omit 'arguments' if the tool takes none.".to_owned(),
            ));
        }
    };
    if target_name == CALL_READ_TOOL_NAME {
        return Err((
            format!("Cannot invoke '{CALL_READ_TOOL_NAME}' recursively."),
            "Pass the name of the read-only resource or workflow tool directly in 'tool'."
                .to_owned(),
        ));
    }
    let modifies = |target_name: &str, reconnect: String| {
        (
            format!("Tool '{target_name}' modifies data and cannot be invoked through '{CALL_READ_TOOL_NAME}', which is strictly read-only."),
            format!("Do not retry write tools through '{CALL_READ_TOOL_NAME}'. {reconnect}"),
        )
    };
    let target = match state.catalog.resolve_callable_tool(
        target_name,
        explicit_toolsets,
        state.write_policy,
    ) {
        Ok(target) => target,
        Err(refusal @ ToolCallRefusal::NotOfferedYet { .. }) => {
            return Err((refusal.message(), NOT_OFFERED_YET_SUGGESTION.to_owned()));
        }
        Err(_)
            if crate::workflow_tools::is_workflow_tool(target_name)
                || crate::setup_tools::is_mutating_setup_tool(target_name)
                || crate::data_security_tools::is_mutating_data_security_tool(target_name)
                || crate::closed_loop_tools::is_closed_loop_tool(target_name) =>
        {
            return Err(modifies(
                target_name,
                format!("Connect with ?toolsets=all (when write tools are enabled on this server) to call '{target_name}' directly."),
            ));
        }
        Err(_) => {
            return Err((
                format!("Tool '{target_name}' is not available in the active toolsets (or does not exist)."),
                "Use 'oneuptime_list_resources' to see available resources and their read-only tools, or connect with ?toolsets=all.".to_owned(),
            ));
        }
    };
    let direct =
        || format!("Call '{target_name}' directly instead of through '{CALL_READ_TOOL_NAME}'.");
    if target.access == McpToolAccess::Public {
        return Err((
            format!("Tool '{target_name}' is a public tool already listed directly on this server and does not run through '{CALL_READ_TOOL_NAME}'."),
            direct(),
        ));
    }
    if target.access != McpToolAccess::Read || !target.annotations.read_only_hint {
        let reconnect = match state.catalog.domain_toolsets_of(target).first() {
            Some(toolset) => format!(
                "Reconnect with ?toolsets=core,{toolset} or ?toolsets=all to call '{target_name}' directly."
            ),
            None => format!("Reconnect with ?toolsets=all to call '{target_name}' directly."),
        };
        return Err(modifies(target_name, reconnect));
    }
    if target.annotations.open_world_hint {
        return Err((
            format!("Tool '{target_name}' reaches outside the project and cannot be invoked through '{CALL_READ_TOOL_NAME}'."),
            direct(),
        ));
    }
    Ok((target, target_args))
}

/// A tool's result as Node answers it (`toToolResult`, `textToToolResult`): its JSON as text for
/// every client, and as `structuredContent` too when it is an object.
fn tool_result(value: &Value) -> Value {
    let mut result = json!({ "content": [{ "type": "text", "text": value.to_string() }] });
    if value.is_object() {
        result["structuredContent"] = value.clone();
    }
    result
}

/// A tool call that failed, as Node answers one so the agent can read why and correct itself
/// (`buildErrorResult`): `isError`, with what failed and what to try next, as text and as
/// `structuredContent`.
fn tool_error_result(tool: &str, error: &str, suggestion: Option<&str>) -> Value {
    api_error_result(tool, &McpToolFailure::from(error.to_owned()), suggestion)
}

/// A failed tool call as Node's `buildErrorResult` answered it: what went wrong and what to do
/// next, and for a request one of OneUptime's routes refused, the status code it answered with
/// and what it answered (`statusCode`, `details`).
fn api_error_result(tool: &str, failure: &McpToolFailure, suggestion: Option<&str>) -> Value {
    let default =
        "Check the tool's input schema for required parameters. Use 'oneuptime_help' for guidance.";
    let mut payload = Map::new();
    payload.insert("success".to_owned(), Value::Bool(false));
    payload.insert("tool".to_owned(), json!(tool));
    payload.insert("error".to_owned(), json!(failure.message));
    if let Some(status_code) = failure.status_code {
        payload.insert("statusCode".to_owned(), json!(status_code));
        if let Some(details) = failure.details.clone() {
            payload.insert("details".to_owned(), details);
        }
    }
    payload.insert(
        "suggestion".to_owned(),
        json!(suggestion.unwrap_or(default)),
    );
    let payload = Value::Object(payload);
    json!({
        "content": [{ "type": "text", "text": payload.to_string() }],
        "structuredContent": payload,
        "isError": true,
    })
}

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

/// `GET /mcp` (createMCPHandler): a browser or probe gets a discovery payload naming the protocol
/// versions this build speaks; a client asking for a standalone SSE stream is told there is none
/// in stateless mode (`405`), which compliant clients take in their stride.
async fn mcp_get_handler(State(state): State<Arc<McpState>>, headers: HeaderMap) -> Response {
    // Node reads the header as one string, repeated headers joined with ", ".
    let accept: Vec<&str> = headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    if accept.join(", ").contains("text/event-stream") {
        let body = json!({
            "jsonrpc": "2.0",
            "error": {
                "code": -32000,
                "message": "Method Not Allowed: this server does not offer a standalone SSE stream (stateless mode).",
            },
            "id": null,
        });
        return (StatusCode::METHOD_NOT_ALLOWED, Json(body)).into_response();
    }
    let mut body = json!({
        "name": "oneuptime-mcp",
        "status": "running",
        "message": "This is a Model Context Protocol (MCP) server endpoint. Use an MCP client to connect.",
        "protocolVersions": SUPPORTED_PROTOCOL_VERSIONS,
        "latestProtocolVersion": LATEST_PROTOCOL_VERSION,
    });
    if !state.oauth.config.disabled {
        body["oauth"] = json!({
            "protectedResourceMetadata": state.oauth.config.protected_resource_metadata_url(),
        });
    }
    Json(body).into_response()
}

/// `DELETE /mcp`: there is no server-side session to end in Node's stateless mode, so it answers
/// `200` with nothing.
async fn mcp_delete_handler() -> StatusCode {
    StatusCode::OK
}

async fn mcp_tools_rest_handler(
    State(state): State<Arc<McpState>>,
    RawQuery(query): RawQuery,
) -> Response {
    let explicit = match requested_toolsets(query.as_deref()) {
        Ok(toolsets) => toolsets,
        Err(invalid) => {
            let body = json!({
                "error": unknown_toolsets_message(&invalid),
                "invalidToolsets": invalid,
                "availableToolsets": AVAILABLE_TOOLSETS,
            });
            return (StatusCode::BAD_REQUEST, Json(body)).into_response();
        }
    };
    let tools: Vec<Value> = state
        .catalog
        .list_tools(explicit.as_deref(), state.write_policy)
        .into_iter()
        .map(|tool| json!({ "name": tool.name, "description": tool.description }))
        .collect();
    let active = explicit.unwrap_or_else(|| vec!["core"]);
    Json(json!({
        "tools": tools,
        "count": tools.len(),
        "activeToolsets": active,
        "availableToolsets": AVAILABLE_TOOLSETS,
    }))
    .into_response()
}

/// `GET /mcp/health` (`setupHealthEndpoint`): what this server is, and how many tools it holds
/// once its write policy is applied. It keeps no sessions, so it counts none.
async fn mcp_health_handler(State(state): State<Arc<McpState>>) -> Json<Value> {
    let tools = state
        .catalog
        .list_tools(Some(&["all"]), state.write_policy)
        .len();
    let mut body = json!({
        "status": "healthy",
        "service": "oneuptime-mcp",
        "mode": "stateless",
        "tools": tools,
        "activeSessions": 0,
        "protocolVersions": SUPPORTED_PROTOCOL_VERSIONS,
        "latestProtocolVersion": LATEST_PROTOCOL_VERSION,
    });
    if !state.oauth.config.disabled {
        body["oauth"] = json!({
            "protectedResourceMetadata": state.oauth.config.protected_resource_metadata_url(),
        });
    }
    Json(body)
}

// ============================================================================
// 6. Live Closed-Loop SSE Events (`/mcp/events`) & Outbound Webhooks (`/mcp/webhooks`)
// ============================================================================
//
// Full port of Node's `McpEventsRouteHandler`:
//   - `GET    /mcp/events`       Authenticated, tenant-scoped live SSE notification stream
//   - `POST   /mcp/webhooks`     Register a signed outbound agent event webhook
//   - `GET    /mcp/webhooks`     List registered agent event webhooks (secrets omitted)
//   - `DELETE /mcp/webhooks/:id` Delete a registered agent event webhook

const EVENTS_SIGN_IN_REQUIRED_DESCRIPTION: &str = "Authentication is required for MCP events and webhooks. Sign in with OneUptime, or send a OneUptime API key in the x-api-key header.";
const EVENTS_READ_ONLY_SCOPE_DESCRIPTION: &str = "This connection was authorized as read-only, and managing MCP event webhooks makes changes. Authorize again and allow read and write access to use it.";

fn no_store_json(status: StatusCode, body: Value) -> Response {
    let mut resp = (status, Json(body)).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn events_write_policy_refusal(policy: WritePolicy) -> &'static str {
    if policy.read_only {
        "This MCP server is running in read-only mode (MCP_READ_ONLY), so managing MCP event webhooks is disabled."
    } else {
        "Destructive operations are disabled on this MCP server (MCP_ALLOW_DESTRUCTIVE=false), so deleting MCP event webhooks is disabled."
    }
}

struct AuthenticatedEventContext {
    project_id: String,
}

async fn authenticate_mcp_event_request(
    state: &McpState,
    headers: &HeaderMap,
    require_write: bool,
) -> Result<AuthenticatedEventContext, Response> {
    let cred = resolve_request_credential(state, headers)
        .await
        .map_err(challenge_to_response)?;

    let required_permissions = if require_write {
        MCP_WEBHOOKS_WRITE_PERMISSIONS
    } else {
        MCP_EVENTS_READ_PERMISSIONS
    };

    match cred {
        McpCredential::None => {
            if !state.oauth.config.disabled {
                return Err(challenge_to_response(BearerChallenge::unauthorized(
                    &state.oauth.config,
                    EVENTS_SIGN_IN_REQUIRED_DESCRIPTION,
                )));
            }
            Err(no_store_json(
                StatusCode::UNAUTHORIZED,
                json!({
                    "error": "unauthorized",
                    "error_description": EVENTS_SIGN_IN_REQUIRED_DESCRIPTION
                }),
            ))
        }
        McpCredential::OAuth(principal) => {
            if require_write && !principal.can_write {
                return Err(challenge_to_response(BearerChallenge::insufficient_scope(
                    &state.oauth.config,
                    EVENTS_READ_ONLY_SCOPE_DESCRIPTION,
                )));
            }
            let project_id = principal.project_id.trim().to_string();
            if project_id.is_empty() {
                return Err(challenge_to_response(BearerChallenge::unauthorized(
                    &state.oauth.config,
                    "The access token is not bound to a project.",
                )));
            }
            if let Some(guard) = &state.project_event_guard {
                if guard.is_project_blocked(&project_id).await {
                    return Err(no_store_json(
                        StatusCode::FORBIDDEN,
                        json!({
                            "error": "project_blocked",
                            "error_description": "This project has been blocked."
                        }),
                    ));
                }
            }
            if !holds_project_wide(&principal.permissions, required_permissions) {
                return Err(no_store_json(
                    StatusCode::FORBIDDEN,
                    json!({
                        "error": "forbidden",
                        "error_description": if require_write {
                            "You do not have permission to manage MCP event webhooks in this project."
                        } else {
                            "You do not have permission to read MCP events in this project."
                        }
                    }),
                ));
            }
            Ok(AuthenticatedEventContext { project_id })
        }
        McpCredential::ApiKey { identity: None, .. } => Err(no_store_json(
            StatusCode::UNAUTHORIZED,
            json!({
                "error": "invalid_api_key",
                "error_description": "Invalid API Key."
            }),
        )),
        McpCredential::ApiKey {
            identity: Some(id), ..
        } => {
            let Some(project_id) = id
                .project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
            else {
                return Err(no_store_json(
                    StatusCode::UNAUTHORIZED,
                    json!({
                        "error": "invalid_api_key",
                        "error_description": "Invalid API Key."
                    }),
                ));
            };
            if let Some(guard) = &state.project_event_guard {
                if guard.is_project_blocked(&project_id).await {
                    return Err(no_store_json(
                        StatusCode::FORBIDDEN,
                        json!({
                            "error": "project_blocked",
                            "error_description": "This project has been blocked."
                        }),
                    ));
                }
                if let Some(reason) = guard.api_key_plan_cutoff_refusal(&project_id).await {
                    return Err(no_store_json(
                        StatusCode::PAYMENT_REQUIRED,
                        json!({
                            "error": "payment_required",
                            "error_description": reason
                        }),
                    ));
                }
            }
            if require_write && !id.can_write {
                return Err(no_store_json(
                    StatusCode::FORBIDDEN,
                    json!({
                        "error": "insufficient_scope",
                        "error_description": EVENTS_READ_ONLY_SCOPE_DESCRIPTION
                    }),
                ));
            }
            // Events are the whole project's, so a key limited to some of its labels reads none.
            if !id.is_master_admin && !holds_project_wide(&id.permissions, required_permissions) {
                return Err(no_store_json(
                    StatusCode::FORBIDDEN,
                    json!({
                        "error": "forbidden",
                        "error_description": if require_write {
                            "This API key does not have permission to manage MCP event webhooks in this project."
                        } else {
                            "This API key does not have permission to read MCP events in this project."
                        }
                    }),
                ));
            }
            Ok(AuthenticatedEventContext { project_id })
        }
    }
}

fn reject_if_cross_tenant_project(
    requested_project_id: Option<&Value>,
    authenticated_project_id: &str,
) -> Option<Response> {
    let val = requested_project_id?;
    if val.is_null() {
        return None;
    }
    let candidate = match val {
        Value::String(s) => s.trim().to_ascii_lowercase(),
        Value::Array(items) => items
            .first()
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default(),
        other => other.to_string().trim().to_ascii_lowercase(),
    };
    if !candidate.is_empty() && candidate != authenticated_project_id.trim().to_ascii_lowercase() {
        return Some(no_store_json(
            StatusCode::FORBIDDEN,
            json!({
                "error": "forbidden",
                "error_description": "The requested projectId does not match the authenticated project."
            }),
        ));
    }
    None
}

fn query_strings(query: &Map<String, Value>, key: &str) -> Vec<String> {
    match query.get(key) {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(ToString::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

async fn mcp_events_sse_handler(
    State(state): State<Arc<McpState>>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    // Rate limits, before anything else is read (Node's mcpRateLimitMiddleware on these routes).
    if let Err(refusal) = check_mcp_request_rate_limits(&state, &headers, &extensions).await {
        return mcp_rate_limit_refusal(refusal);
    }
    let auth = match authenticate_mcp_event_request(&state, &headers, false).await {
        Ok(auth) => auth,
        Err(resp) => return resp,
    };

    let parsed_query = qs::parse_query(raw_query.as_deref().unwrap_or(""));
    let query_map = parsed_query.as_object().cloned().unwrap_or_default();

    if let Some(resp) = reject_if_cross_tenant_project(query_map.get("projectId"), &auth.project_id)
    {
        return resp;
    }

    let filter_input = McpEventFilterQueryInput {
        types: query_strings(&query_map, "types"),
        event_types: query_strings(&query_map, "eventTypes"),
        service_id: query_strings(&query_map, "serviceId"),
        service_ids: query_strings(&query_map, "serviceIds"),
        repository_id: query_strings(&query_map, "repositoryId"),
        code_repository_id: query_strings(&query_map, "codeRepositoryId"),
        code_repository_ids: query_strings(&query_map, "codeRepositoryIds"),
    };
    let filter = match parse_mcp_event_filter_query(&filter_input) {
        Ok(filter) => filter,
        Err(err) => {
            return no_store_json(
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "invalid_filter",
                    "error_description": err
                }),
            );
        }
    };

    let subscription =
        match state
            .broadcaster
            .register_sse_subscriber(&auth.project_id, filter.clone(), None)
        {
            Ok(sub) => sub,
            Err(refusal) => {
                let status = match refusal {
                    McpSseSubscribeRefusal::ProjectLimitReached { .. } => {
                        StatusCode::TOO_MANY_REQUESTS
                    }
                    McpSseSubscribeRefusal::GlobalLimitReached { .. } => {
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                };
                return no_store_json(
                    status,
                    json!({
                        "error": refusal.error_code(),
                        "error_description": refusal.message()
                    }),
                );
            }
        };

    let mut initial = format!(
        "{}{}",
        format_sse_retry(MCP_EVENTS_RETRY_MS),
        format_sse_comment("connected")
    );
    let mut replayed_ids = HashSet::new();
    if let Some(last_id) = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        for ev in state
            .broadcaster
            .replay_after(&auth.project_id, &filter, last_id)
        {
            replayed_ids.insert(ev.event_id.clone());
            initial.push_str(&format_sse_event(&ev));
        }
    }

    let heartbeat_period = state.sse_heartbeat_interval;
    let mut heartbeat = tokio::time::interval(heartbeat_period);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Consume the immediate first tick so the first heartbeat fires after one full interval.
    heartbeat.tick().await;

    struct SseStreamState {
        pending_initial: Option<Bytes>,
        subscription: McpSseSubscription,
        replayed_ids: HashSet<String>,
        heartbeat: tokio::time::Interval,
    }

    let sse_stream = stream::unfold(
        SseStreamState {
            pending_initial: Some(Bytes::from(initial)),
            subscription,
            replayed_ids,
            heartbeat,
        },
        |mut st| async move {
            if let Some(first_chunk) = st.pending_initial.take() {
                return Some((Ok::<Bytes, Infallible>(first_chunk), st));
            }
            loop {
                tokio::select! {
                    maybe_event = st.subscription.recv() => {
                        let event = maybe_event?;
                        if st.replayed_ids.remove(&event.event_id) {
                            continue;
                        }
                        let frame = format_sse_event(&event);
                        return Some((Ok(Bytes::from(frame)), st));
                    }
                    _ = st.heartbeat.tick() => {
                        let comment = format_sse_comment(&format!("heartbeat {}", Utc::now().to_rfc3339()));
                        return Some((Ok(Bytes::from(comment)), st));
                    }
                }
            }
        },
    );

    let mut resp = Response::new(Body::from_stream(sse_stream));
    *resp.status_mut() = StatusCode::OK;
    let resp_headers = resp.headers_mut();
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    resp_headers.insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    resp
}

async fn mcp_webhook_create(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    body_bytes: Bytes,
) -> Response {
    // Rate limits, before anything else is read (Node's mcpRateLimitMiddleware on these routes).
    if let Err(refusal) = check_mcp_request_rate_limits(&state, &headers, &extensions).await {
        return mcp_rate_limit_refusal(refusal);
    }
    if state.write_policy.read_only {
        return no_store_json(
            StatusCode::FORBIDDEN,
            json!({
                "error": "read_only",
                "error_description": events_write_policy_refusal(state.write_policy)
            }),
        );
    }

    let auth = match authenticate_mcp_event_request(&state, &headers, true).await {
        Ok(auth) => auth,
        Err(resp) => return resp,
    };

    let body_value: Value = match serde_json::from_slice(&body_bytes) {
        Ok(v) => v,
        Err(_) => {
            return no_store_json(
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "invalid_webhook_subscription",
                    "error_description": "Request body must be a JSON object."
                }),
            );
        }
    };

    if let Some(obj) = body_value.as_object() {
        if let Some(resp) = reject_if_cross_tenant_project(obj.get("projectId"), &auth.project_id) {
            return resp;
        }
    }

    let validated = match validate_webhook_subscription_input(&body_value) {
        Ok(data) => data,
        Err(err) => {
            return no_store_json(
                StatusCode::BAD_REQUEST,
                json!({
                    "error": "invalid_webhook_subscription",
                    "error_description": err
                }),
            );
        }
    };

    match state
        .broadcaster
        .register_webhook_subscription(RegisterWebhookRequest {
            project_id: auth.project_id,
            url: validated.url,
            secret: validated.secret,
            event_types: Some(validated.event_types),
            service_ids: validated.service_ids,
            code_repository_ids: validated.code_repository_ids,
            enabled: Some(validated.enabled),
        })
        .await
    {
        Ok(created) => {
            let public = to_public_webhook_subscription(&created);
            no_store_json(
                StatusCode::CREATED,
                json!({
                    "subscription": public,
                    "secret": created.secret
                }),
            )
        }
        Err(WebhookRegistrationError::BadData(msg)) => no_store_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "invalid_webhook_url",
                "error_description": msg
            }),
        ),
        Err(WebhookRegistrationError::Store(msg)) => {
            tracing::error!(error = %msg, "MCP webhook registration failed");
            no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({
                    "error": "server_error",
                    "error_description": "Failed to persist webhook subscription."
                }),
            )
        }
    }
}

async fn mcp_webhook_list(
    State(state): State<Arc<McpState>>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    // Rate limits, before anything else is read (Node's mcpRateLimitMiddleware on these routes).
    if let Err(refusal) = check_mcp_request_rate_limits(&state, &headers, &extensions).await {
        return mcp_rate_limit_refusal(refusal);
    }
    let auth = match authenticate_mcp_event_request(&state, &headers, false).await {
        Ok(auth) => auth,
        Err(resp) => return resp,
    };

    let parsed_query = qs::parse_query(raw_query.as_deref().unwrap_or(""));
    let query_map = parsed_query.as_object().cloned().unwrap_or_default();
    if let Some(resp) = reject_if_cross_tenant_project(query_map.get("projectId"), &auth.project_id)
    {
        return resp;
    }

    match state
        .broadcaster
        .list_webhook_subscriptions(&auth.project_id)
        .await
    {
        Ok(subs) => {
            let public_list: Vec<_> = subs.iter().map(to_public_webhook_subscription).collect();
            let count = public_list.len();
            no_store_json(
                StatusCode::OK,
                json!({
                    "subscriptions": public_list,
                    "count": count
                }),
            )
        }
        Err(err) => {
            tracing::error!(error = %err, "Failed to list MCP webhook subscriptions");
            no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({
                    "error": "server_error",
                    "error_description": "Failed to list webhook subscriptions."
                }),
            )
        }
    }
}

async fn mcp_webhook_delete(
    State(state): State<Arc<McpState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    extensions: Extensions,
) -> Response {
    // Rate limits, before anything else is read (Node's mcpRateLimitMiddleware on these routes).
    if let Err(refusal) = check_mcp_request_rate_limits(&state, &headers, &extensions).await {
        return mcp_rate_limit_refusal(refusal);
    }
    if state.write_policy.read_only || !state.write_policy.allow_destructive {
        return no_store_json(
            StatusCode::FORBIDDEN,
            json!({
                "error": "read_only",
                "error_description": events_write_policy_refusal(state.write_policy)
            }),
        );
    }

    let auth = match authenticate_mcp_event_request(&state, &headers, true).await {
        Ok(auth) => auth,
        Err(resp) => return resp,
    };

    let subscription_id = id.trim().to_string();
    if subscription_id.is_empty() {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "invalid_subscription_id",
                "error_description": "Webhook subscription id is required."
            }),
        );
    }

    match state
        .broadcaster
        .delete_webhook_subscription(&auth.project_id, &subscription_id)
        .await
    {
        Ok(true) => no_store_json(
            StatusCode::OK,
            json!({
                "deleted": true,
                "id": subscription_id
            }),
        ),
        Ok(false) => no_store_json(
            StatusCode::NOT_FOUND,
            json!({
                "error": "not_found",
                "error_description": "Webhook subscription not found."
            }),
        ),
        Err(err) => {
            tracing::error!(error = %err, "Failed to delete MCP webhook subscription");
            no_store_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({
                    "error": "server_error",
                    "error_description": "Failed to delete webhook subscription."
                }),
            )
        }
    }
}

// ============================================================================
// 7. Well-Known Discovery & OAuth 2.1 HTTP Handlers
// ============================================================================

async fn well_known_protected_resource(State(state): State<Arc<McpState>>) -> Response {
    let mut resp = Json(state.oauth.config.protected_resource_metadata()).into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300"),
    );
    resp
}

async fn well_known_authorization_server(State(state): State<Arc<McpState>>) -> Response {
    let mut resp = Json(state.oauth.config.authorization_server_metadata()).into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300"),
    );
    resp
}

async fn oauth_register_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    body: Body,
) -> Response {
    let body = match read_oauth_body(&headers, body).await {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    if let Err(refusal) =
        rate_limit(&state, McpRateLimitBucket::Register, &headers, &extensions).await
    {
        return oauth_rate_limit_refusal(refusal);
    }
    // `ClientMetadata.parseRegistrationRequest(req.body)`: the body itself, whatever it is.
    let registered = match ClientMetadata::parse_registration_request(&body) {
        Ok(metadata) => state.oauth.register_client(metadata, Utc::now()).await,
        Err(err) => Err(err),
    };
    match registered {
        Ok(created) => oauth_json(StatusCode::CREATED, created),
        Err(err) => oauth_err_to_response(err),
    }
}

async fn oauth_authorize_get(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    RawQuery(query): RawQuery,
) -> Response {
    if let Err(refusal) =
        rate_limit(&state, McpRateLimitBucket::Authorize, &headers, &extensions).await
    {
        return authorize_rate_limit_refusal(refusal);
    }
    let query = qs::parse_query(query.as_deref().unwrap_or_default());
    start_authorization(&state, &OAuthParameters::from_value(query)).await
}

/// RFC 6749 section 3.1 lets a client POST the authorization parameters as a form.
async fn oauth_authorize_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    body: Body,
) -> Response {
    let body = match read_oauth_body(&headers, body).await {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    if let Err(refusal) =
        rate_limit(&state, McpRateLimitBucket::Authorize, &headers, &extensions).await
    {
        return authorize_rate_limit_refusal(refusal);
    }
    start_authorization(&state, &OAuthParameters::from_value(body)).await
}

/// Answers an authorization request whose parameters were read after it was counted, as Node
/// counts it before its handler reads anything (`OAuthRoutes`): always a redirect
/// (`AuthorizationEndpoint.handle`), unless not even the consent page's address can be written.
async fn start_authorization(state: &McpState, parameters: &OAuthParameters) -> Response {
    let params = AuthorizeParams::from_parameters(parameters);
    let checked = state.oauth.check_authorization(params).await;
    match authorization_location(&state.oauth.config, checked, Utc::now()) {
        Ok(location) => authorization_redirect(&location),
        Err(err) => oauth_err_to_response(err),
    }
}

/// A `302` to `location`, never stored and sent on with no `Referer`: the address being left
/// carries the client's `state` and challenge, which are nobody else's business
/// (`AuthorizationEndpoint.redirect`).
///
/// `location` is a URL as WHATWG writes it, which Express's `encodeurl` leaves as it is. The
/// short "Found. Redirecting to ..." body Express negotiates on `Accept` is left out: a browser
/// follows the `Location`.
fn authorization_redirect(location: &str) -> Response {
    let mut resp = StatusCode::FOUND.into_response();
    let headers = resp.headers_mut();
    set_no_store(headers);
    headers.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    headers.extend(
        HeaderValue::from_str(location)
            .ok()
            .map(|value| (header::LOCATION, value)),
    );
    resp
}

async fn oauth_consent_details_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    RawQuery(query): RawQuery,
    body: Body,
) -> Response {
    consent_call(
        &state,
        ConsentCall::Details,
        headers,
        extensions,
        query,
        body,
    )
    .await
}

async fn oauth_consent_approve_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    RawQuery(query): RawQuery,
    body: Body,
) -> Response {
    consent_call(
        &state,
        ConsentCall::Approve,
        headers,
        extensions,
        query,
        body,
    )
    .await
}

async fn oauth_consent_deny_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    RawQuery(query): RawQuery,
    body: Body,
) -> Response {
    consent_call(&state, ConsentCall::Deny, headers, extensions, query, body).await
}

/// A consent call through Node's chain (`OAuthRoutes`): the body read as the App reads it, the
/// call counted and refused in the API's envelope (`rejectAsApiError`), then `UserMiddleware`
/// and the endpoint (`ConsentEndpoint`).
async fn consent_call(
    state: &McpState,
    call: ConsentCall,
    headers: HeaderMap,
    extensions: Extensions,
    query: Option<String>,
    body: Body,
) -> Response {
    let body = match read_oauth_body(&headers, body).await {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    let request_id = request_id_of(&headers);
    if let Err(refusal) =
        rate_limit(state, McpRateLimitBucket::Consent, &headers, &extensions).await
    {
        return with_retry_after(consent::rate_limit_refusal(refusal, &request_id), refusal);
    }
    let query_params = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .into_owned()
        .collect();
    consent::answer(state, call, &headers, query_params, &body, &request_id).await
}

async fn oauth_token_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    body: Body,
) -> Response {
    let body = match read_oauth_body(&headers, body).await {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    let now = Utc::now();
    if let Err(refusal) = rate_limit(&state, McpRateLimitBucket::Token, &headers, &extensions).await
    {
        return oauth_rate_limit_refusal(refusal);
    }
    let params = TokenEndpointParams::from_parameters(&OAuthParameters::from_value(body));
    let authorization = authorization_header(&headers);
    match state
        .oauth
        .exchange_token(params, authorization.as_deref(), now)
        .await
    {
        Ok(token_resp) => oauth_json(StatusCode::OK, token_resp),
        Err(err) => oauth_err_to_response(err),
    }
}

async fn oauth_revoke_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    body: Body,
) -> Response {
    let body = match read_oauth_body(&headers, body).await {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    if let Err(refusal) =
        rate_limit(&state, McpRateLimitBucket::Revoke, &headers, &extensions).await
    {
        return oauth_rate_limit_refusal(refusal);
    }
    let params = RevocationParams::from_parameters(&OAuthParameters::from_value(body));
    let authorization = authorization_header(&headers);
    match state
        .oauth
        .revoke_token(params, authorization.as_deref())
        .await
    {
        Ok(()) => oauth_json(StatusCode::OK, json!({})),
        Err(err) => oauth_err_to_response(err),
    }
}

/// What an OAuth endpoint finds in `req.body`, read and refused as Node's App reads a body before
/// any route (`AppBodyParsers`), under `OAUTH_REQUEST_BODY_LIMIT`:
///
/// - `application/json`: parsed, its values counted, in UTF-8 only (`express.json` and its
///   `verify`);
/// - a form: parsed as body-parser's extended reader parses one (`qs`), in UTF-8 only;
/// - a body whose `Content-Encoding` names gzip in lower case: inflated, a JSON one's values
///   counted, and handed to the route as its bytes (`GzipRequestBody`), which hold no parameters
///   when an endpoint reads them as an object - so a gzipped OAuth request reads as an empty one,
///   as it does in Node;
/// - anything else: not read, and `{}`.
async fn read_oauth_body(headers: &HeaderMap, body: Body) -> Result<Value, BodyRefusal> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    let media_type = content_type.map(|value| {
        let media = value.split(';').next().unwrap_or_default();
        media.trim().to_ascii_lowercase()
    });
    let charset = content_type.and_then(charset_of);
    let gzip = headers
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .any(|value| String::from_utf8_lossy(value.as_bytes()).contains("gzip"));
    let is_json = media_type.as_deref() == Some("application/json");
    let is_form = media_type.as_deref() == Some("application/x-www-form-urlencoded");
    if !gzip && !is_json && !is_form {
        return Ok(Value::Object(Map::new()));
    }
    // body-parser refuses a charset it cannot decode before it reads a byte: JSON in no
    // `utf-*`, a form in anything but UTF-8. The App's JSON `verify` then refuses the other
    // `utf-*`s, before it counts the values.
    let utf8 = charset.as_deref().is_none_or(|charset| charset == "utf-8");
    let unreadable = match charset.as_deref() {
        Some(charset) if is_json => !charset.starts_with("utf-"),
        _ => is_form && !utf8,
    };
    if !gzip && unreadable {
        return Err(BodyRefusal::CharsetUnsupported);
    }
    let raw = read_bounded_body(body, OAUTH_REQUEST_BODY_LIMIT.bytes).await?;
    let count_json_values = is_json_body_content_type(content_type) && (gzip || utf8);
    let decoded = decode_bounded_body(headers, &raw, OAUTH_REQUEST_BODY_LIMIT, count_json_values)?;
    if gzip {
        return Ok(Value::Object(Map::new()));
    }
    if is_form {
        return Ok(qs::parse_form(&String::from_utf8_lossy(&decoded))?);
    }
    if !utf8 {
        return Err(BodyRefusal::CharsetUnsupported);
    }
    parse_json_body(&decoded)
}

/// The `charset` a `Content-Type` names, lowercased (body-parser's `getCharset`).
fn charset_of(content_type: &str) -> Option<String> {
    content_type.split(';').skip(1).find_map(|parameter| {
        let (name, value) = parameter.split_once('=')?;
        name.trim().eq_ignore_ascii_case("charset").then(|| {
            let value = value.trim();
            let unquoted = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value);
            unquoted.to_ascii_lowercase()
        })
    })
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
        };
        let cred_dbg = format!("{cred:?}");
        assert!(cred_dbg.contains("[REDACTED]"));
        assert!(!cred_dbg.contains("raw-mcp-api-key-123"));

        let verifier = InMemoryApiKeyVerifier::new();
        verifier.insert(
            "secret-map-api-key",
            ApiKeyIdentity {
                project_id: None,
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
