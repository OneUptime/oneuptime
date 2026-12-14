//! OneUptime Model Context Protocol (MCP) Server (`ou-mcp`, Phase 6.6 / `#13751`):
//! - `oauth`: Complete OAuth 2.1 authorization server (RFC 9728 / RFC 8414 discovery metadata,
//!   mandatory PKCE `S256`, Dynamic Client Registration with fail-closed rate limit, SSRF-guarded
//!   Client ID Metadata Documents with LRU cache, single-use auth codes, rotating refresh tokens
//!   with 60s reuse grace window & post-grace replay family revocation, uncached live access checks,
//!   and 60s HS256-signed `McpDelegationToken`).
//! - `catalog`: Dynamic MCP tool generator driven directly by `ou-schema-ir`
//!   (`PgTableDescriptor::enable_mcp` + `ChTableDescriptor::enable_mcp`), all 18 toolsets + aliases
//!   with the default `core` budget (`<= 60` tools, `< 64 KiB`), `MCP_READ_ONLY` /
//!   `MCP_ALLOW_DESTRUCTIVE` / `AlwaysAskWrites` enforcement, and 10-attempt restricted-column strip
//!   retries.
//! - `server`: Stateless Streamable HTTP JSON-RPC 2.0 server (`POST/GET/DELETE /mcp`),
//!   `TransportNegotiation` (protocol version, `Accept`, `Content-Type`, anti-zip-bomb gzip),
//!   lazy `RequestGate`, audit log emission, live closed-loop SSE events (`/mcp/events`), and
//!   SSRF-guarded signed outbound webhooks (`/mcp/webhooks`).

pub mod authorization;
pub mod catalog;
mod consent;
pub mod oauth;
pub mod pg_store;
mod qs;
mod sdk_schema;
pub mod server;

use axum::Router;
use std::sync::Arc;

pub use authorization::{
    authorization_location, error_redirect, redirect_display_target, success_redirect,
    with_parameters, AuthorizationDisplayErrorCode, AuthorizationRefusal,
    McpOAuthAuthorizationRequest, McpOAuthClientKind, McpOAuthSignedToken,
    AUTHORIZATION_REQUEST_KEY_LABEL, AUTHORIZATION_REQUEST_TICKET, MCP_OAUTH_TICKET_MAX_LENGTH,
};
pub use catalog::{
    check_always_ask_writes, execute_read_with_column_retry, find_closest_tool_names,
    normalize_toolset_name, parse_toolsets_param, sanitize_tool_suffix, unknown_toolsets_message,
    BackendReadError, InMemoryMcpBackend, McpCatalog, McpOperation, McpToolAccess, McpToolBackend,
    McpToolDescriptor, ToolAnnotations, ToolCallRefusal, ToolExecutionContext, WritePolicy,
    ASKS_IN_EVERY_MODE_REFUSAL_PREFIX, ASKS_IN_EVERY_MODE_SUGGESTION, AVAILABLE_TOOLSETS,
    CORE_TOOLSET_MAX_BYTES, CORE_TOOLSET_MAX_TOOLS, CORE_TOOL_NAMES, LIST_DEFAULT_LIMIT,
    LIST_MAX_LIMIT, MAX_SELECT_COLUMN_RETRIES,
};
pub use consent::{InMemoryProjectDirectory, ProjectDirectory};
pub use oauth::{
    is_loopback_redirect_uri, parse_basic_client_auth, redirect_uri_matches, redirect_uri_problem,
    validate_redirect_uri, AccessTokenRefusal, AuthenticatedOAuthPrincipal, AuthorizeParams,
    BearerChallenge, CimdDnsLookup, CimdResolver, ClientAuthMethod, ClientMetadata,
    InMemoryLiveAccessChecker, InMemoryMcpOAuthStore, LiveAccessChecker, LiveUserAccess,
    McpOAuthConfig, McpOAuthScope, McpOAuthSecret, McpOAuthServer, McpOAuthStore,
    McpOAuthTokenType, McpRateLimitBucket, McpRateLimiter, OAuthError, OAuthGrantRecord,
    OAuthParameters, ParamValue, Pkce, RateLimitRefusal, RegisterClientResponse,
    RegisteredOAuthClient, RevocationParams, StoredOAuthToken, SystemCimdDnsLookup,
    TokenEndpointParams, TokenEndpointResponse, ACCESS_TOKEN_TTL_SECS,
    AUTHORIZATION_SERVER_WELL_KNOWN_SUFFIX, AUTH_CODE_TTL_SECS, AUTH_REQUEST_TTL_SECS,
    BASIC_CLIENT_CHALLENGE, CIMD_DEFAULT_CACHE_TTL_SECS, CIMD_FAILURE_CACHE_TTL_SECS,
    CIMD_FETCH_TIMEOUT_SECS, CIMD_MAX_CACHE_ENTRIES, CIMD_MAX_CACHE_TTL_SECS,
    CIMD_MAX_DOCUMENT_BYTES, CIMD_MIN_CACHE_TTL_SECS, DEFAULT_CLIENT_NAME,
    DELEGATION_TOKEN_TTL_SECS, EXPIRED_TOKEN_RETENTION_SECS, INVALID_CODE_DESCRIPTION,
    INVALID_REFRESH_TOKEN_DESCRIPTION, INVALID_TOKEN_DESCRIPTION, MAX_CLIENT_ID_URL_LENGTH,
    MAX_CLIENT_NAME_LENGTH, MAX_CLIENT_URI_LENGTH, MAX_REDIRECT_URIS, MAX_REDIRECT_URI_LENGTH,
    MAX_STATE_LENGTH, MCP_ACCESS_TOKEN_PREFIX, MCP_AUTH_CODE_PREFIX, MCP_CLIENT_SECRET_PREFIX,
    MCP_REFRESH_TOKEN_PREFIX, MCP_SECRET_NAMESPACE, OAUTH_MAX_BODY_BYTES,
    PROTECTED_RESOURCE_WELL_KNOWN_SUFFIX, REFRESH_REUSE_GRACE_SECS, REFRESH_TOKEN_TTL_SECS,
    TOO_MANY_REQUESTS_DESCRIPTION,
};
pub use pg_store::{
    PgApiKeyVerifier, PgLiveAccessChecker, PgMcpAuditStore, PgMcpBackend, PgMcpOAuthStore,
    PgProjectDirectory,
};
pub use server::{
    build_mcp_router, decode_bounded_body, mcp_server_version, negotiate_protocol_version,
    negotiate_response_format, parse_json_body, read_bounded_body, reads_mcp_body_as_json,
    resolve_client_ip, ApiKeyIdentity, ApiKeyVerifier, BodyRefusal, InMemoryApiKeyVerifier,
    InMemoryMcpAuditStore, McpAuditEntry, McpAuditStore, McpClosedLoopEvent, McpCredential,
    McpState, McpWebhookSubscription, ProtocolNegotiationOutcome, ResponseFormat,
    DEFAULT_TRUSTED_PROXY_HOPS, HEADER_MCP_PROTOCOL_VERSION, HEADER_MCP_SESSION_ID,
    HEADER_X_API_KEY, JSONRPC_INTERNAL_ERROR, JSONRPC_INVALID_PARAMS, JSONRPC_INVALID_REQUEST,
    JSONRPC_METHOD_NOT_FOUND, JSONRPC_PARSE_ERROR, LATEST_PROTOCOL_VERSION, MAX_JSONRPC_BATCH_SIZE,
    MAX_MCP_BODY_BYTES, MCP_EVENTS_HEARTBEAT_SECS, MCP_EVENTS_RETRY_MS, MCP_SERVER_NAME,
    OAUTH_REQUEST_BODY_LIMIT, SUPPORTED_PROTOCOL_VERSIONS,
};

/// Builds the complete `ou-mcp` Axum router combining Streamable HTTP JSON-RPC 2.0,
/// OAuth 2.1 + PKCE + DCR + CIMD, RFC 9728/8414 discovery metadata, live SSE events, and webhooks.
pub fn build_router(state: Arc<McpState>) -> Router {
    server::build_mcp_router(state)
}
