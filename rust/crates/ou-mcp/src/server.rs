//! MCP JSON-RPC 2.0 Streamable HTTP server, Transport Negotiation, Lazy RequestGate,
//! OAuth 2.1 HTTP route handlers, Audit Log emission, Live Closed-Loop SSE events (`/mcp/events`),
//! and SSRF-guarded Agent Webhooks (`/mcp/webhooks`).

use crate::catalog::{
    parse_toolsets_param, InMemoryMcpBackend, McpCatalog, McpToolAccess, McpToolBackend,
    McpToolDescriptor, ToolExecutionContext, WritePolicy,
};
use crate::oauth::{
    ip_rate_limit_key, strip_auth_scheme, AuthenticatedOAuthPrincipal, AuthorizeParams,
    BearerChallenge, CimdResolver, ClientMetadata, InMemoryLiveAccessChecker, LiveAccessChecker,
    McpOAuthConfig, McpOAuthScope, McpOAuthSecret, McpOAuthServer, McpRateLimitBucket,
    McpRateLimiter, OAuthError, RateLimitRefusal, RevocationParams, TokenEndpointParams,
    AUTHORIZATION_SERVER_WELL_KNOWN_SUFFIX, OAUTH_MAX_BODY_BYTES,
    PROTECTED_RESOURCE_WELL_KNOWN_SUFFIX, TOO_MANY_REQUESTS_DESCRIPTION,
};
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Path, Query, RawQuery, State};
use axum::http::{header, Extensions, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::middleware;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use flate2::read::{GzDecoder, ZlibDecoder};
use futures::stream;
use ou_base_api::{extract_user_access_token, AuthResolver};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_http_kit::{sign_oneuptime_webhook, SsrfPolicy};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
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
/// Maximum JSON-RPC request body size (both raw and decompressed gzip) (`1 MiB`).
pub const MAX_MCP_BODY_BYTES: usize = 1024 * 1024;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyRefusal {
    /// Larger than the route takes, as sent or once inflated (`entity.too.large`).
    TooLarge {
        /// The route's limit, in bytes.
        limit: usize,
    },
    /// A `Content-Encoding` other than gzip, deflate or identity (`encoding.unsupported`).
    EncodingUnsupported,
    /// Not the gzip or deflate data its `Content-Encoding` says it is (`INFLATE_FAILED_TYPE`).
    NotInflated,
    /// Not JSON, or JSON whose top level is neither an object nor an array
    /// (`entity.parse.failed`: body-parser's strict mode).
    InvalidJson,
}

impl BodyRefusal {
    /// The status Node answers with.
    pub fn status(self) -> StatusCode {
        match self {
            Self::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            Self::EncodingUnsupported => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::NotInflated | Self::InvalidJson => StatusCode::BAD_REQUEST,
        }
    }

    /// What Node tells the client (`REQUEST_BODY_REFUSAL_MESSAGES`, and
    /// `getTooLargeForRouteMessage` for a route's own limit).
    pub fn message(self) -> String {
        match self {
            Self::TooLarge { limit } => format!(
                "What was sent is larger than the {} OneUptime takes in one request to this address, so this did not finish. Try again with less at once.",
                describe_body_limit(limit)
            ),
            Self::EncodingUnsupported => "The request body is compressed in a way OneUptime does not read, so this did not finish. Send it uncompressed, or with a Content-Encoding of gzip or deflate.".to_string(),
            Self::NotInflated => "The request body is not the gzip or deflate data its Content-Encoding header says it is, so this did not finish. Compress the body as the header says, or send it uncompressed without the header.".to_string(),
            Self::InvalidJson => "The request body is not valid JSON, so this did not finish. Check the JSON, and that the Content-Type header names what the body is, then send the request again.".to_string(),
        }
    }
}

impl IntoResponse for BodyRefusal {
    fn into_response(self) -> Response {
        (self.status(), Json(json!({ "error": self.message() }))).into_response()
    }
}

/// A body limit as Node's `describeBodyLimit` writes it: megabytes to a tenth from 1 MiB, else
/// whole kilobytes, each with a no-break space before the unit.
fn describe_body_limit(bytes: usize) -> String {
    const KIB: usize = 1024;
    const MIB: usize = 1024 * KIB;
    if bytes < MIB {
        return format!("{}\u{a0}KB", (bytes.saturating_add(KIB / 2) / KIB).max(1));
    }
    let tenths = bytes.saturating_mul(10).saturating_add(MIB / 2) / MIB;
    match tenths % 10 {
        0 => format!("{}\u{a0}MB", tenths / 10),
        tenth => format!("{}.{tenth}\u{a0}MB", tenths / 10),
    }
}

/// The bytes of a request body as sent, inflated when its `Content-Encoding` is gzip or deflate,
/// and held to `max_bytes` both as sent and once inflated (a zip bomb inflates no further than
/// one byte past it), as Node's StartServer and body-parser hold every route's body.
pub fn decode_bounded_body(
    headers: &HeaderMap,
    raw: &[u8],
    max_bytes: usize,
) -> Result<Vec<u8>, BodyRefusal> {
    let too_large = BodyRefusal::TooLarge { limit: max_bytes };
    if raw.len() > max_bytes {
        return Err(too_large);
    }
    let encoding = headers.get(header::CONTENT_ENCODING).map(|v| {
        String::from_utf8_lossy(v.as_bytes())
            .trim()
            .to_ascii_lowercase()
    });
    let limit = u64::try_from(max_bytes.saturating_add(1)).unwrap_or(u64::MAX);
    let mut out = Vec::new();
    let inflated = match encoding.as_deref() {
        None | Some("identity") => return Ok(raw.to_vec()),
        Some("gzip") => GzDecoder::new(raw).take(limit).read_to_end(&mut out),
        Some("deflate") => ZlibDecoder::new(raw).take(limit).read_to_end(&mut out),
        Some(_) => return Err(BodyRefusal::EncodingUnsupported),
    };
    match inflated {
        Err(_) => Err(BodyRefusal::NotInflated),
        Ok(_) if out.len() > max_bytes => Err(too_large),
        Ok(_) => Ok(out),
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
    /// Effective permissions.
    pub permissions: BTreeSet<String>,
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
#[derive(Debug, Default)]
pub struct InMemoryApiKeyVerifier {
    keys: RwLock<HashMap<String, ApiKeyIdentity>>,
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
#[derive(Debug, Clone)]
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

impl McpCredential {
    /// Returns whether this credential is allowed to invoke write tools.
    pub fn can_write(&self) -> bool {
        match self {
            Self::None => false,
            Self::ApiKey { identity, .. } => identity.as_ref().is_some_and(|i| i.can_write),
            Self::OAuth(p) => p.can_write,
        }
    }

    /// Builds `ToolExecutionContext` (forwarding ONLY the 60s `McpDelegationToken`, NEVER raw `oumcp_at_`).
    pub fn to_execution_context(&self) -> ToolExecutionContext {
        match self {
            Self::None => ToolExecutionContext {
                project_id: None,
                user_id: None,
                delegation_token: None,
                mcp_client_id: None,
                mcp_client_name: None,
                permissions: BTreeSet::new(),
                can_write: false,
                is_master_admin: false,
            },
            Self::ApiKey { identity, .. } => match identity {
                Some(id) => ToolExecutionContext {
                    project_id: id.project_id.clone(),
                    user_id: None,
                    delegation_token: None,
                    mcp_client_id: None,
                    mcp_client_name: Some(id.key_name.clone()),
                    permissions: id.permissions.clone(),
                    can_write: id.can_write,
                    is_master_admin: id.is_master_admin,
                },
                None => ToolExecutionContext {
                    project_id: None,
                    user_id: None,
                    delegation_token: None,
                    mcp_client_id: None,
                    mcp_client_name: None,
                    permissions: BTreeSet::new(),
                    can_write: false,
                    is_master_admin: false,
                },
            },
            Self::OAuth(p) => ToolExecutionContext {
                project_id: Some(p.project_id.clone()),
                user_id: Some(p.user_id.clone()),
                delegation_token: Some(p.delegation_token.clone()),
                mcp_client_id: Some(p.client_id.clone()),
                mcp_client_name: Some(p.client_name.clone()),
                permissions: p.permissions.iter().cloned().collect(),
                can_write: p.can_write,
                is_master_admin: false,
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

/// Closed-loop live event published over `GET /mcp/events`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpClosedLoopEvent {
    /// Monotonic event ID used for `Last-Event-ID` resume.
    pub id: u64,
    /// Project UUID owning this event.
    pub project_id: String,
    /// Event topic (e.g. `"incident.created"`, `"investigation.completed"`).
    pub event_type: String,
    /// Event JSON payload (stripped of sensitive headers).
    pub payload: Value,
}

/// Project-scoped outbound webhook registered via `POST /mcp/webhooks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpWebhookSubscription {
    /// Webhook UUID.
    pub id: String,
    /// Owning project UUID.
    pub project_id: String,
    /// Target HTTPS URL (SSRF-validated).
    pub url: String,
    /// Subscribed event types.
    pub events: Vec<String>,
    /// HMAC signing secret (returned once on creation; masked on list).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    /// Created UTC timestamp.
    pub created_at: DateTime<Utc>,
}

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
    /// Optional active session IDs tracked for `Mcp-Session-Id` lifecycle compatibility.
    sessions: RwLock<HashSet<String>>,
    /// Emitted audit log entries.
    audit_log: RwLock<Vec<McpAuditEntry>>,
    /// Bounded closed-loop event ring buffer for `GET /mcp/events` + `Last-Event-ID` resume.
    events: RwLock<(u64, VecDeque<McpClosedLoopEvent>)>,
    /// Registered project-scoped outbound agent webhooks.
    webhooks: RwLock<HashMap<String, McpWebhookSubscription>>,
    /// Verifies the browser session of the member on the consent screen (`UserMiddleware` in
    /// `ConsentEndpoint.ts`). `None` refuses every consent call: a grant can only ever come from
    /// a signed-in member, so a server without a way to check sessions grants nothing.
    consent_auth: Option<Arc<dyn AuthResolver>>,
    /// Reverse proxies we control in front of this server (`TRUSTED_PROXY_HOPS`).
    trusted_proxy_hops: usize,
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
            sessions: RwLock::new(HashSet::new()),
            audit_log: RwLock::new(Vec::new()),
            events: RwLock::new((0, VecDeque::new())),
            webhooks: RwLock::new(HashMap::new()),
            consent_auth: None,
            trusted_proxy_hops: DEFAULT_TRUSTED_PROXY_HOPS,
        }
    }

    /// Sets how many reverse proxies we control append to `X-Forwarded-For` (`0` reads only
    /// the transport peer).
    pub fn with_trusted_proxy_hops(mut self, trusted_proxy_hops: usize) -> Self {
        self.trusted_proxy_hops = trusted_proxy_hops;
        self
    }

    /// Verifies consent-screen sessions with `resolver` (the `user-token` cookie, or an
    /// `Authorization: Bearer` session token, exactly as `UserMiddleware` reads them).
    pub fn with_consent_auth(mut self, resolver: Arc<dyn AuthResolver>) -> Self {
        self.consent_auth = Some(resolver);
        self
    }

    /// Appends an audit entry.
    pub fn record_audit(&self, entry: McpAuditEntry) {
        self.audit_log.write().push(entry);
    }

    /// Returns a snapshot of recorded audit entries.
    pub fn audit_entries(&self) -> Vec<McpAuditEntry> {
        self.audit_log.read().clone()
    }

    /// Publishes a closed-loop event for `project_id` and returns its monotonic ID.
    pub fn publish_event(
        &self,
        project_id: impl Into<String>,
        event_type: impl Into<String>,
        payload: Value,
    ) -> McpClosedLoopEvent {
        let mut guard = self.events.write();
        guard.0 = guard.0.saturating_add(1);
        let ev = McpClosedLoopEvent {
            id: guard.0,
            project_id: project_id.into(),
            event_type: event_type.into(),
            payload,
        };
        guard.1.push_back(ev.clone());
        while guard.1.len() > 500 {
            guard.1.pop_front();
        }
        ev
    }

    /// Computes a signed webhook payload header using `ou-http-kit::sign_oneuptime_webhook`.
    pub fn sign_webhook_payload(secret: &str, body: &[u8]) -> String {
        sign_oneuptime_webhook(secret, body)
    }

    /// Checks whether a tracked session ID is currently open.
    pub fn is_session_active(&self, session_id: &str) -> bool {
        self.sessions.read().contains(session_id)
    }
}

// ============================================================================
// 3. Complete Axum Router Mounting MCP + OAuth 2.1 + Well-Known + Events + Webhooks
// ============================================================================

/// Builds the complete `ou-mcp` Axum router.
///
/// Cross-origin access follows Node: the discovery documents and the back channel are open to
/// any origin (`OAuthHttp.setCorsHeaders`), and the MCP and events routes add the headers a
/// browser-based client needs (`mcpCorsMiddleware`) to whatever the host's own CORS layer sends.
pub fn build_mcp_router(state: Arc<McpState>) -> Router {
    let mcp_routes = Router::new()
        // Core MCP Streamable HTTP & discovery endpoints
        .route(
            "/mcp",
            post(mcp_post_handler)
                .get(mcp_get_handler)
                .delete(mcp_delete_handler)
                .options(mcp_preflight),
        )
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
        .layer(middleware::map_response_with_state(
            Arc::clone(&state),
            with_mcp_cors,
        ));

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
        .layer(middleware::map_response_with_state(
            Arc::clone(&state),
            with_oauth_cors,
        ));

    Router::new()
        .merge(mcp_routes)
        .merge(open_routes)
        .route("/mcp/tools", get(mcp_tools_rest_handler))
        .route("/mcp/health", get(mcp_health_handler))
        // OAuth 2.1 front channel and the consent screen's calls (same origin only, no CORS)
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
        .with_state(state)
}

/// `OAuthHttp.setCorsHeaders`: these endpoints take no ambient credential, so a page on another
/// origin calling them can do nothing its own server could not. Not sent while OAuth is off,
/// when Node's routes step aside.
async fn with_oauth_cors(State(state): State<Arc<McpState>>, mut resp: Response) -> Response {
    if !state.oauth.config.disabled {
        let headers = resp.headers_mut();
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, POST, OPTIONS"),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("Content-Type, Accept, Authorization, mcp-protocol-version"),
        );
    }
    resp
}

/// A preflight for the discovery documents and the back channel: `204`, or `404` with OAuth off.
async fn oauth_preflight(State(state): State<Arc<McpState>>) -> StatusCode {
    if state.oauth.config.disabled {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::NO_CONTENT
    }
}

/// `mcpCorsMiddleware`: the request headers an MCP client sends, and - with OAuth on - the
/// challenge header exposed beside whatever the host's CORS layer already exposes.
async fn with_mcp_cors(State(state): State<Arc<McpState>>, mut resp: Response) -> Response {
    let headers = resp.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(
            "Content-Type, Accept, Authorization, mcp-protocol-version, x-api-key",
        ),
    );
    if !state.oauth.config.disabled {
        // Appended, never replacing what is exposed already: a list header may be repeated.
        headers.append(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("WWW-Authenticate"),
        );
    }
    resp
}

/// The MCP and events routes answer a preflight `200` with no body.
async fn mcp_preflight() -> StatusCode {
    StatusCode::OK
}

// ============================================================================
// 4. RequestGate & Credential Extraction
// ============================================================================

async fn resolve_request_credential(
    state: &McpState,
    headers: &HeaderMap,
) -> Result<McpCredential, BearerChallenge> {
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
            ));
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
        ));
    }

    let principal = state
        .oauth
        .authenticate_access_token(bearer, Utc::now())
        .await?;
    Ok(McpCredential::OAuth(principal))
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
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        if method != "tools/call" {
            // initialize, notifications/initialized, ping, tools/list, resources/*, prompts/* pass through lazily!
            continue;
        }
        let tool_name = msg
            .get("params")
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let Some(tool) = state.catalog.find_tool(tool_name) else {
            continue;
        };
        match tool.access {
            McpToolAccess::Public => {}
            McpToolAccess::Read => {
                if matches!(cred, McpCredential::None) {
                    return Err(BearerChallenge::unauthorized(
                        &state.oauth.config,
                        "Authentication is required for this tool. Sign in with OneUptime, or send a OneUptime API key in the x-api-key header.",
                    ));
                }
            }
            McpToolAccess::Write => match cred {
                McpCredential::None => {
                    return Err(BearerChallenge::unauthorized(
                        &state.oauth.config,
                        "Authentication is required for this tool. Sign in with OneUptime, or send a OneUptime API key in the x-api-key header.",
                    ));
                }
                McpCredential::OAuth(p) if !p.can_write => {
                    return Err(BearerChallenge::insufficient_scope(
                        &state.oauth.config,
                        "This connection was authorized as read-only, and this tool makes changes. Authorize again and allow read and write access to use it.",
                    ));
                }
                _ => {}
            },
        }
    }
    Ok(())
}

fn challenge_to_response(ch: BearerChallenge) -> Response {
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

/// What a consent call without a signed-in member is answered with.
const CONSENT_SIGN_IN_REQUIRED: &str = "Sign in to OneUptime to approve or deny MCP clients.";

/// The member signed in to the browser session making a consent call, or the refusal to send.
///
/// Node mounts the consent endpoints behind `UserMiddleware` and takes the member from the
/// session (`ConsentEndpoint.requireSession`), never from the request: anything else would let
/// anybody approve a client on any member's behalf. A blocked member is nobody.
async fn signed_in_member(state: &McpState, headers: &HeaderMap) -> Result<String, Response> {
    let Some(resolver) = state.consent_auth.as_ref() else {
        return Err(consent_sign_in_required());
    };
    let Some(token) = extract_user_access_token(headers) else {
        return Err(consent_sign_in_required());
    };
    let Ok(session) = resolver.resolve_user_session(&token).await else {
        return Err(consent_sign_in_required());
    };
    if resolver
        .is_user_blocked(&session.user_id)
        .await
        .unwrap_or(true)
    {
        return Err(consent_sign_in_required());
    }
    Ok(session.user_id)
}

fn consent_sign_in_required() -> Response {
    oauth_err_to_response(OAuthError::new(
        StatusCode::UNAUTHORIZED,
        "access_denied",
        CONSENT_SIGN_IN_REQUIRED,
    ))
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

/// The rate-limit subject for this request: the resolved client address, or `unknown` (one
/// shared bucket, the conservative direction) when none can be established.
fn client_rate_limit_key(state: &McpState, headers: &HeaderMap, extensions: &Extensions) -> String {
    let peer = extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip());
    match resolve_client_ip(headers, peer, state.trusted_proxy_hops) {
        Some(ip) => ip_rate_limit_key(ip),
        None => "unknown".to_string(),
    }
}

/// Counts a request against its address in `bucket` (Node's `McpOAuthRateLimit` middleware).
async fn rate_limit(
    state: &McpState,
    bucket: McpRateLimitBucket,
    headers: &HeaderMap,
    extensions: &Extensions,
) -> Result<(), RateLimitRefusal> {
    let ip_key = client_rate_limit_key(state, headers, extensions);
    state
        .oauth
        .rate_limiter
        .check(bucket, &ip_key, Utc::now())
        .await
}

/// Counts a `POST /mcp` request against its address (3000 per window) and, when it carries a
/// credential, against that credential (1500 per window), as Node's `McpRequest` bucket does.
async fn check_mcp_request_rate_limits(
    state: &McpState,
    headers: &HeaderMap,
    extensions: &Extensions,
) -> Result<(), RateLimitRefusal> {
    rate_limit(state, McpRateLimitBucket::McpRequestIp, headers, extensions).await?;
    match credential_rate_limit_key(headers) {
        Some(key) => {
            let limiter = &state.oauth.rate_limiter;
            limiter
                .check(McpRateLimitBucket::McpRequestCredential, &key, Utc::now())
                .await
        }
        None => Ok(()),
    }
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

/// A rate-limited back-channel (or consent) request, as an OAuth error (`rejectAsOAuthError`).
///
/// The consent endpoints use it too: Node answers them in the API's `{ message }` envelope, but
/// the Rust consent endpoints answer every error in the OAuth format until Node's consent API
/// (`ConsentEndpoint.ts`) is ported, and one refusal in another format would help no caller.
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

#[derive(Debug, Deserialize, Default)]
struct ToolsetsQuery {
    toolsets: Option<String>,
}

async fn mcp_post_handler(
    State(state): State<Arc<McpState>>,
    Query(query): Query<ToolsetsQuery>,
    headers: HeaderMap,
    extensions: Extensions,
    raw_body: Bytes,
) -> Response {
    // 0. Rate limits, before anything else is read (Node's mcpRateLimitMiddleware)
    if let Err(refusal) = check_mcp_request_rate_limits(&state, &headers, &extensions).await {
        return mcp_rate_limit_refusal(refusal);
    }

    // 1. The body, bounded, and read as JSON when it is labelled JSON or - with a body - labelled
    //    as plain text or bytes, or not at all (labelJsonRpcBodyAsJson). Under any other label
    //    it is not read, and the transport refuses it below, once the caller is known.
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    let read_as_json = reads_mcp_body_as_json(content_type, !raw_body.is_empty());
    let read = match read_as_json {
        true => decode_bounded_body(&headers, &raw_body, MAX_MCP_BODY_BYTES)
            .and_then(|decoded| parse_json_body(&decoded)),
        false if raw_body.len() > MAX_MCP_BODY_BYTES => Err(BodyRefusal::TooLarge {
            limit: MAX_MCP_BODY_BYTES,
        }),
        false => Ok(Value::Null),
    };
    let parsed = match read {
        Ok(v) => v,
        Err(refusal) => return refusal.into_response(),
    };

    // 2. Toolsets query validation
    let explicit_toolsets = match parse_toolsets_param(query.toolsets.as_deref()) {
        Ok(ts) => ts,
        Err(msg) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response()
        }
    };

    // 3. Resolve the credential
    let cred = match resolve_request_credential(&state, &headers).await {
        Ok(c) => c,
        Err(ch) => return challenge_to_response(ch),
    };

    // 4. Lazy RequestGate BEFORE JSON-RPC dispatch
    if let Err(ch) = check_lazy_request_gate(&state, &parsed, &cred) {
        return challenge_to_response(ch);
    }

    // 5. MCP-Protocol-Version negotiation (an unusable header is dropped on `initialize`)
    let proto_hdr = headers
        .get(HEADER_MCP_PROTOCOL_VERSION)
        .and_then(|v| v.to_str().ok());
    let negotiated_version = match negotiate_protocol_version(proto_hdr) {
        ProtocolNegotiationOutcome::NotRequested => LATEST_PROTOCOL_VERSION.to_string(),
        ProtocolNegotiationOutcome::Supported(v) => v,
        ProtocolNegotiationOutcome::DowngradedToSupported { negotiated, .. } => negotiated,
        ProtocolNegotiationOutcome::Unsupported(_) if is_initialize_body(&parsed) => {
            LATEST_PROTOCOL_VERSION.to_string()
        }
        ProtocolNegotiationOutcome::Unsupported(requested) => {
            let supported = SUPPORTED_PROTOCOL_VERSIONS.join(", ");
            let message = format!("Bad Request: Unsupported MCP protocol version: {requested}. This server supports {supported}. Send an MCP-Protocol-Version header with one of those versions, or omit the header to use the version agreed during initialize.");
            let data = json!({
                "requestedProtocolVersion": requested,
                "supportedProtocolVersions": SUPPORTED_PROTOCOL_VERSIONS,
            });
            return transport_refusal_with(StatusCode::BAD_REQUEST, -32000, &message, data);
        }
    };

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
    let (is_batch, items) = match parsed {
        Value::Array(items) => (true, items),
        single => (false, vec![single]),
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
    let mut created_session_id: Option<String> = None;
    let mut responses = Vec::new();
    for message in &messages {
        if let JsonRpcMessage::Request(request) = message {
            let explicit = explicit_toolsets.as_deref();
            let cred = &cred;
            let answer =
                dispatch_jsonrpc_request(&state, request, explicit, cred, &mut created_session_id);
            responses.push(answer.await);
        }
    }
    let payload = match (responses.len(), is_batch) {
        (0, _) => None,
        (_, true) => Some(Value::Array(responses)),
        (_, false) => responses.pop(),
    };

    let Some(response_value) = payload else {
        let mut resp = StatusCode::ACCEPTED.into_response();
        attach_mcp_headers(
            &mut resp,
            &negotiated_version,
            created_session_id.as_deref(),
        );
        return resp;
    };

    let mut resp = match format {
        ResponseFormat::ServerSentEvents => {
            let data = response_value.to_string();
            let sse_body = format!("event: message\ndata: {data}\n\n");
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/event-stream")],
                sse_body,
            )
                .into_response()
        }
        ResponseFormat::Json | ResponseFormat::Unacceptable => {
            (StatusCode::OK, Json(response_value)).into_response()
        }
    };
    attach_mcp_headers(
        &mut resp,
        &negotiated_version,
        created_session_id.as_deref(),
    );
    resp
}

fn attach_mcp_headers(resp: &mut Response, protocol_version: &str, session_id: Option<&str>) {
    // Both are always valid header values (a dated version this server speaks, a UUID).
    let version = HeaderValue::from_str(protocol_version).ok();
    let session = session_id.and_then(|sid| HeaderValue::from_str(sid).ok());
    let headers = resp.headers_mut();
    headers.extend(version.map(|v| (HeaderName::from_static(HEADER_MCP_PROTOCOL_VERSION), v)));
    headers.extend(session.map(|v| (HeaderName::from_static(HEADER_MCP_SESSION_ID), v)));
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

/// Answers one request. The transport around it reads and refuses messages as the MCP SDK's
/// does; the methods are this port's own, and differ from Node's `McpServer` (follow-ups, with
/// the catalog rewrite): Node's server offers tools only, so `resources/*` and `prompts/*`,
/// answered here, are "Method not found" there; each method reads the params it uses, and one
/// missing is `-32602` here where the SDK's schemas answer `-32603` with zod's issue list; and
/// `initialize` names this port's server and capabilities.
async fn dispatch_jsonrpc_request(
    state: &McpState,
    request: &JsonRpcRequest<'_>,
    explicit_toolsets: Option<&[&str]>,
    cred: &McpCredential,
    created_session_id: &mut Option<String>,
) -> Value {
    let params = request.params.cloned().unwrap_or_default();
    let (id, method) = (request.id.clone(), request.method);
    match method {
        "initialize" => {
            let client_ver = params.get("protocolVersion").and_then(Value::as_str);
            let agreed = match negotiate_protocol_version(client_ver) {
                ProtocolNegotiationOutcome::Supported(v) => v,
                ProtocolNegotiationOutcome::DowngradedToSupported { negotiated, .. } => negotiated,
                _ => LATEST_PROTOCOL_VERSION.to_string(),
            };
            let sid = Uuid::new_v4().to_string();
            state.sessions.write().insert(sid.clone());
            *created_session_id = Some(sid);
            jsonrpc_ok(
                id,
                json!({
                    "protocolVersion": agreed,
                    "capabilities": {
                        "tools": { "listChanged": false },
                        "resources": { "subscribe": false, "listChanged": false },
                        "prompts": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "OneUptime MCP Server",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            )
        }
        "ping" => jsonrpc_ok(id, json!({})),
        "tools/list" => {
            // Unauthenticated callers see full server-policy tools (lazy gating happens on call);
            // authenticated read-only credentials see only read-only tools!
            let allow_write_listing = match cred {
                McpCredential::None => !state.write_policy.read_only,
                _ => cred.can_write(),
            };
            let list: Vec<Value> = state
                .catalog
                .list_tools(explicit_toolsets, state.write_policy, allow_write_listing)
                .into_iter()
                .map(McpToolDescriptor::to_mcp_wire_json)
                .collect();
            jsonrpc_ok(id, json!({ "tools": list }))
        }
        "tools/call" => {
            let Some(tool_name) = params.get("name").and_then(Value::as_str) else {
                return jsonrpc_error(
                    id,
                    JSONRPC_INVALID_PARAMS,
                    "params.name is required for tools/call",
                );
            };
            let arguments = params
                .get("arguments")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();

            let cred_can_write = match cred {
                McpCredential::None => false,
                _ => cred.can_write(),
            };

            let tool = match state.catalog.resolve_callable_tool(
                tool_name,
                explicit_toolsets,
                state.write_policy,
                cred_can_write,
            ) {
                Ok(t) => t,
                Err(msg) => {
                    return jsonrpc_ok(
                        id,
                        json!({
                            "isError": true,
                            "content": [{ "type": "text", "text": msg }]
                        }),
                    );
                }
            };

            let ctx = cred.to_execution_context();
            let result = state
                .backend
                .execute_tool(&state.catalog, tool, &arguments, &ctx)
                .await;

            state.record_audit(McpAuditEntry {
                timestamp: Utc::now(),
                tool_name: tool.name.clone(),
                project_id: ctx.project_id.clone(),
                user_id: ctx.user_id.clone(),
                mcp_client_id: ctx.mcp_client_id.clone(),
                mcp_client_name: ctx.mcp_client_name.clone(),
                success: result.is_ok(),
            });

            match result {
                Ok(val) => {
                    let text = val.to_string();
                    jsonrpc_ok(
                        id,
                        json!({
                            "isError": false,
                            "content": [{ "type": "text", "text": text }]
                        }),
                    )
                }
                Err(err_msg) => jsonrpc_ok(
                    id,
                    json!({
                        "isError": true,
                        "content": [{ "type": "text", "text": err_msg }]
                    }),
                ),
            }
        }
        "resources/list" => jsonrpc_ok(id, json!({ "resources": state.catalog.list_resources() })),
        "resources/read" => {
            let Some(uri) = params.get("uri").and_then(Value::as_str) else {
                return jsonrpc_error(
                    id,
                    JSONRPC_INVALID_PARAMS,
                    "params.uri is required for resources/read",
                );
            };
            match state.catalog.read_resource(uri) {
                Ok((mime, text)) => jsonrpc_ok(
                    id,
                    json!({
                        "contents": [{
                            "uri": uri,
                            "mimeType": mime,
                            "text": text
                        }]
                    }),
                ),
                Err(err) => jsonrpc_error(id, JSONRPC_INVALID_PARAMS, &err),
            }
        }
        "prompts/list" => jsonrpc_ok(id, json!({ "prompts": state.catalog.list_prompts() })),
        "prompts/get" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return jsonrpc_error(
                    id,
                    JSONRPC_INVALID_PARAMS,
                    "params.name is required for prompts/get",
                );
            };
            let args = params
                .get("arguments")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            match state.catalog.get_prompt(name, &args) {
                Ok(rendered) => jsonrpc_ok(id, rendered),
                Err(err) => jsonrpc_error(id, JSONRPC_INVALID_PARAMS, &err),
            }
        }
        // As the SDK's Protocol answers a method it has no handler for.
        _ => jsonrpc_error(id, JSONRPC_METHOD_NOT_FOUND, "Method not found"),
    }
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
/// `200` with nothing. A session id this port issued is forgotten.
async fn mcp_delete_handler(State(state): State<Arc<McpState>>, headers: HeaderMap) -> StatusCode {
    if let Some(sid) = headers
        .get(HEADER_MCP_SESSION_ID)
        .and_then(|v| v.to_str().ok())
    {
        state.sessions.write().remove(sid.trim());
    }
    StatusCode::OK
}

async fn mcp_tools_rest_handler(
    State(state): State<Arc<McpState>>,
    Query(query): Query<ToolsetsQuery>,
) -> Response {
    let explicit = match parse_toolsets_param(query.toolsets.as_deref()) {
        Ok(ts) => ts,
        Err(msg) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response()
        }
    };
    let tools: Vec<Value> = state
        .catalog
        .list_tools(
            explicit.as_deref(),
            state.write_policy,
            !state.write_policy.read_only,
        )
        .into_iter()
        .map(McpToolDescriptor::to_mcp_wire_json)
        .collect();
    Json(json!({ "count": tools.len(), "tools": tools })).into_response()
}

async fn mcp_health_handler(State(state): State<Arc<McpState>>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "service": "oneuptime-mcp",
        "totalTools": state.catalog.total_tool_count(),
        "pgMcpTables": state.catalog.pg_mcp_table_count(),
        "chMcpTables": state.catalog.ch_mcp_table_count()
    }))
}

// ============================================================================
// 6. Live Closed-Loop SSE Events (`/mcp/events`) & Outbound Webhooks (`/mcp/webhooks`)
// ============================================================================

async fn mcp_events_sse_handler(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
) -> Response {
    let cred = match resolve_request_credential(&state, &headers).await {
        Ok(c) => c,
        Err(ch) => return challenge_to_response(ch),
    };
    let project_id = match cred.to_execution_context().project_id {
        Some(pid) => pid,
        None => {
            return challenge_to_response(BearerChallenge::unauthorized(
                &state.oauth.config,
                "Authentication is required to stream MCP events.",
            ));
        }
    };
    let last_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);

    let replay: Vec<Result<Event, Infallible>> = {
        let guard = state.events.read();
        guard
            .1
            .iter()
            .filter(|e| e.project_id == project_id && e.id > last_id)
            .map(|e| {
                let data = e.payload.to_string();
                Ok(Event::default()
                    .id(e.id.to_string())
                    .event(e.event_type.clone())
                    .retry(Duration::from_millis(MCP_EVENTS_RETRY_MS))
                    .data(data))
            })
            .collect()
    };

    let mut items = Vec::with_capacity(replay.len() + 1);
    items.push(Ok(Event::default()
        .comment("connected")
        .retry(Duration::from_millis(MCP_EVENTS_RETRY_MS))));
    items.extend(replay);

    Sse::new(stream::iter(items))
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(MCP_EVENTS_HEARTBEAT_SECS))
                .text("heartbeat"),
        )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct CreateWebhookBody {
    url: String,
    #[serde(default)]
    events: Vec<String>,
}

async fn mcp_webhook_create(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    Json(body): Json<CreateWebhookBody>,
) -> Response {
    let cred = match resolve_request_credential(&state, &headers).await {
        Ok(c) => c,
        Err(ch) => return challenge_to_response(ch),
    };
    if state.write_policy.read_only {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Webhooks cannot be created when MCP_READ_ONLY is enabled." })),
        )
            .into_response();
    }
    let ctx = cred.to_execution_context();
    let Some(project_id) = ctx.project_id else {
        return challenge_to_response(BearerChallenge::unauthorized(
            &state.oauth.config,
            "Authentication is required to create MCP webhooks.",
        ));
    };
    if !ctx.can_write {
        return challenge_to_response(BearerChallenge::insufficient_scope(
            &state.oauth.config,
            "Write scope (mcp:write) is required to manage MCP webhooks.",
        ));
    }

    // Strict public-only SSRF check for webhook URL
    let policy = SsrfPolicy {
        allowed_protocols: vec!["https".to_string()],
        allow_private_networks: false,
        allowlist: Vec::new(),
        opaque_errors: false,
    };
    let sample_public_ip = IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34));
    if let Err(e) = policy.validate_url_and_ips(&body.url, &[sample_public_ip]) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("Webhook URL rejected by SSRF policy: {e}") })),
        )
            .into_response();
    }

    let secret = format!("whsec_{}", Uuid::new_v4().simple());
    let sub = McpWebhookSubscription {
        id: Uuid::new_v4().to_string(),
        project_id,
        url: body.url,
        events: if body.events.is_empty() {
            vec!["*".to_string()]
        } else {
            body.events
        },
        secret: Some(secret),
        created_at: Utc::now(),
    };
    state.webhooks.write().insert(sub.id.clone(), sub.clone());
    (StatusCode::CREATED, Json(json!({ "webhook": sub }))).into_response()
}

async fn mcp_webhook_list(State(state): State<Arc<McpState>>, headers: HeaderMap) -> Response {
    let cred = match resolve_request_credential(&state, &headers).await {
        Ok(c) => c,
        Err(ch) => return challenge_to_response(ch),
    };
    let Some(project_id) = cred.to_execution_context().project_id else {
        return challenge_to_response(BearerChallenge::unauthorized(
            &state.oauth.config,
            "Authentication is required to list MCP webhooks.",
        ));
    };
    let list: Vec<McpWebhookSubscription> = state
        .webhooks
        .read()
        .values()
        .filter(|w| w.project_id == project_id)
        .cloned()
        .map(|mut w| {
            w.secret = None;
            w
        })
        .collect();
    Json(json!({ "webhooks": list })).into_response()
}

async fn mcp_webhook_delete(
    State(state): State<Arc<McpState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let cred = match resolve_request_credential(&state, &headers).await {
        Ok(c) => c,
        Err(ch) => return challenge_to_response(ch),
    };
    if state.write_policy.read_only {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Webhooks cannot be deleted when MCP_READ_ONLY is enabled." })),
        )
            .into_response();
    }
    let ctx = cred.to_execution_context();
    let Some(project_id) = ctx.project_id else {
        return challenge_to_response(BearerChallenge::unauthorized(
            &state.oauth.config,
            "Authentication is required to delete MCP webhooks.",
        ));
    };
    if !ctx.can_write {
        return challenge_to_response(BearerChallenge::insufficient_scope(
            &state.oauth.config,
            "Write scope (mcp:write) is required to delete MCP webhooks.",
        ));
    }
    let mut guard = state.webhooks.write();
    if guard.get(&id).is_some_and(|w| w.project_id == project_id) {
        guard.remove(&id);
        return (StatusCode::OK, Json(json!({ "deleted": true, "id": id }))).into_response();
    }
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "Webhook not found" })),
    )
        .into_response()
}

// ============================================================================
// 7. Well-Known Discovery & OAuth 2.1 HTTP Handlers
// ============================================================================

async fn well_known_protected_resource(State(state): State<Arc<McpState>>) -> Response {
    if state.oauth.config.disabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut resp = Json(state.oauth.config.protected_resource_metadata()).into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300"),
    );
    resp
}

async fn well_known_authorization_server(State(state): State<Arc<McpState>>) -> Response {
    if state.oauth.config.disabled {
        return StatusCode::NOT_FOUND.into_response();
    }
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
    raw: Bytes,
) -> Response {
    let raw = match decode_bounded_body(&headers, &raw, OAUTH_MAX_BODY_BYTES) {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    if let Err(refusal) =
        rate_limit(&state, McpRateLimitBucket::Register, &headers, &extensions).await
    {
        return oauth_rate_limit_refusal(refusal);
    }
    let body = match parse_json_body(&raw) {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    let registered = ClientMetadata::parse_registration_request(&body)
        .and_then(|metadata| state.oauth.register_client(metadata, Utc::now()));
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
    let params = parse_form(query.unwrap_or_default().as_bytes());
    start_authorization(&state, params).await
}

/// RFC 6749 section 3.1 lets a client POST the authorization parameters as a form.
async fn oauth_authorize_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    raw: Bytes,
) -> Response {
    let raw = match decode_bounded_body(&headers, &raw, OAUTH_MAX_BODY_BYTES) {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    if let Err(refusal) =
        rate_limit(&state, McpRateLimitBucket::Authorize, &headers, &extensions).await
    {
        return authorize_rate_limit_refusal(refusal);
    }
    let params = match parse_json_or_form(&headers, &raw) {
        Ok(params) => params,
        Err(refusal) => return refusal.into_response(),
    };
    start_authorization(&state, params).await
}

/// Answers an authorization request whose parameters were read after it was counted, as Node
/// counts it before its handler reads anything (`OAuthRoutes`).
async fn start_authorization(
    state: &McpState,
    params: Result<AuthorizeParams, OAuthError>,
) -> Response {
    let started = match params {
        Ok(params) => state.oauth.start_authorization(params, Utc::now()).await,
        Err(err) => Err(err),
    };
    match started {
        Ok(pending) => oauth_json(StatusCode::OK, json!({ "authorizationRequest": pending })),
        Err(err) => oauth_err_to_response(err),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConsentDetailsBody {
    request_id: String,
}

async fn oauth_consent_details_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    Json(body): Json<ConsentDetailsBody>,
) -> Response {
    let now = Utc::now();
    if let Err(refusal) =
        rate_limit(&state, McpRateLimitBucket::Consent, &headers, &extensions).await
    {
        return oauth_rate_limit_refusal(refusal);
    }
    if let Err(refusal) = signed_in_member(&state, &headers).await {
        return refusal;
    }
    match state.oauth.consent_details(&body.request_id, now) {
        Ok(details) => oauth_json(StatusCode::OK, json!({ "authorizationRequest": details })),
        Err(err) => oauth_err_to_response(err),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConsentApproveBody {
    request_id: String,
    project_id: String,
    #[serde(default)]
    scopes: Option<Vec<McpOAuthScope>>,
}

async fn oauth_consent_approve_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    Json(body): Json<ConsentApproveBody>,
) -> Response {
    let now = Utc::now();
    if let Err(refusal) =
        rate_limit(&state, McpRateLimitBucket::Consent, &headers, &extensions).await
    {
        return oauth_rate_limit_refusal(refusal);
    }
    let user_id = match signed_in_member(&state, &headers).await {
        Ok(user_id) => user_id,
        Err(refusal) => return refusal,
    };
    match state
        .oauth
        .approve_consent(
            &body.request_id,
            &user_id,
            &body.project_id,
            body.scopes,
            now,
        )
        .await
    {
        Ok((code, redirect_uri)) => oauth_json(
            StatusCode::OK,
            json!({ "code": code, "redirectUri": redirect_uri }),
        ),
        Err(err) => oauth_err_to_response(err),
    }
}

async fn oauth_consent_deny_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    Json(body): Json<ConsentDetailsBody>,
) -> Response {
    let now = Utc::now();
    if let Err(refusal) =
        rate_limit(&state, McpRateLimitBucket::Consent, &headers, &extensions).await
    {
        return oauth_rate_limit_refusal(refusal);
    }
    if let Err(refusal) = signed_in_member(&state, &headers).await {
        return refusal;
    }
    match state.oauth.deny_consent(&body.request_id, now) {
        Ok(redirect_uri) => oauth_json(StatusCode::OK, json!({ "redirectUri": redirect_uri })),
        Err(err) => oauth_err_to_response(err),
    }
}

async fn oauth_token_post(
    State(state): State<Arc<McpState>>,
    headers: HeaderMap,
    extensions: Extensions,
    raw: Bytes,
) -> Response {
    let raw = match decode_bounded_body(&headers, &raw, OAUTH_MAX_BODY_BYTES) {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    let now = Utc::now();
    if let Err(refusal) = rate_limit(&state, McpRateLimitBucket::Token, &headers, &extensions).await
    {
        return oauth_rate_limit_refusal(refusal);
    }
    let params: TokenEndpointParams = match parse_json_or_form(&headers, &raw) {
        Ok(Ok(p)) => p,
        Ok(Err(err)) => return oauth_err_to_response(err),
        Err(refusal) => return refusal.into_response(),
    };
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
    raw: Bytes,
) -> Response {
    let raw = match decode_bounded_body(&headers, &raw, OAUTH_MAX_BODY_BYTES) {
        Ok(body) => body,
        Err(refusal) => return refusal.into_response(),
    };
    if let Err(refusal) =
        rate_limit(&state, McpRateLimitBucket::Revoke, &headers, &extensions).await
    {
        return oauth_rate_limit_refusal(refusal);
    }
    let params: RevocationParams = match parse_json_or_form(&headers, &raw) {
        Ok(Ok(p)) => p,
        Ok(Err(err)) => return oauth_err_to_response(err),
        Err(refusal) => return refusal.into_response(),
    };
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

/// An OAuth endpoint's parameters, from a form or - as Node's StartServer parses JSON before
/// any route - a JSON body. A body that is no JSON is refused as any route refuses it; JSON that
/// does not fit the parameters is the endpoint's own `invalid_request`.
fn parse_json_or_form<T: for<'de> Deserialize<'de>>(
    headers: &HeaderMap,
    raw: &[u8],
) -> Result<Result<T, OAuthError>, BodyRefusal> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ct.contains("application/x-www-form-urlencoded") {
        return Ok(parse_form(raw));
    }
    let json = parse_json_body(raw)?;
    Ok(serde_json::from_value(json).map_err(|e| {
        OAuthError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            format!("Invalid JSON body: {e}"),
        )
    }))
}

/// Reads `application/x-www-form-urlencoded` parameters: a form body, or a query string.
fn parse_form<T: for<'de> Deserialize<'de>>(raw: &[u8]) -> Result<T, OAuthError> {
    let map: Map<String, Value> = url::form_urlencoded::parse(raw)
        .map(|(k, v)| (k.into_owned(), Value::String(v.into_owned())))
        .collect();
    serde_json::from_value(Value::Object(map)).map_err(|e| {
        OAuthError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            format!("Invalid parameters: {e}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A form whose fields do not fit the target type is an OAuth `invalid_request`. No parameter
    /// type the endpoints read can fail this way - every field is an optional string - so only a
    /// stricter type shows it.
    #[test]
    fn a_form_that_does_not_fit_is_an_invalid_request() {
        let refused = parse_form::<u32>(b"count=many").err();
        assert_eq!(
            refused.map(|e| (e.status, e.code.to_string())),
            Some((StatusCode::BAD_REQUEST, "invalid_request".to_string()))
        );
    }

    /// Node's `describeBodyLimit`: megabytes to a tenth from 1 MiB, else whole kilobytes.
    #[test]
    fn a_body_limit_is_described_as_node_describes_it() {
        let described: Vec<String> = [100, 64 * 1024, 1024 * 1024, 1536 * 1024]
            .into_iter()
            .map(describe_body_limit)
            .collect();
        assert_eq!(
            described,
            ["1\u{a0}KB", "64\u{a0}KB", "1\u{a0}MB", "1.5\u{a0}MB"]
        );
    }
}
