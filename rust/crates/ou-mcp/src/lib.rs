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

pub mod ai_outcomes;
pub mod always_ask;
pub mod api_client;
pub mod authorization;
mod caller;
pub mod catalog;
pub mod closed_loop_events;
pub mod closed_loop_tools;
mod consent;
pub mod data_security_tools;
pub mod data_table_tools;
pub mod docs_tools;
pub mod event_broadcaster;
pub mod oauth;
pub mod pg_store;
pub mod public_status_page_tools;
mod record_tools;
mod sdk_schema;
pub mod server;
pub mod setup_health_tool;
pub mod setup_tools;
pub mod telemetry_tools;
mod toolbox;
mod toolsets;
pub mod workflow_runs;
pub mod workflow_tools;

use axum::Router;
use std::sync::Arc;

pub use ai_outcomes::{AiOutcomeRecordsAsk, AiOutcomesReadError, McpAiOutcomes};
pub use always_ask::{
    asks_in_every_mode_refusal, find_always_ask_changes, ASKS_IN_EVERY_MODE_REFUSAL_PREFIX,
    ASKS_IN_EVERY_MODE_SUGGESTION,
};
pub use api_client::{McpApiClient, McpApiResponse};
pub use authorization::{
    authorization_location, error_redirect, redirect_display_target, success_redirect,
    with_parameters, AuthorizationDisplayErrorCode, AuthorizationRefusal,
    McpOAuthAuthorizationRequest, McpOAuthClientKind, McpOAuthSignedToken,
    AUTHORIZATION_REQUEST_KEY_LABEL, AUTHORIZATION_REQUEST_TICKET, MCP_OAUTH_TICKET_MAX_LENGTH,
};
#[cfg(any(test, feature = "testkit"))]
pub use catalog::InMemoryMcpBackend;
pub use catalog::{
    execute_read_with_column_retry, extract_create_data, extract_owners_on_create,
    extract_update_data, find_closest_tool_names, not_run_message, takes_owners_on_create,
    tool_name_form, waits_on, BackendReadError, McpCatalog, McpOperation, McpToolAccess,
    McpToolBackend, McpToolDescriptor, ToolAnnotations, ToolCallRefusal, ToolExecutionContext,
    WaitsOn, WritePolicy, CALL_READ_TOOL_NAME, LIST_DEFAULT_LIMIT, LIST_MAX_LIMIT,
    MAX_SELECT_COLUMN_RETRIES, NOT_OFFERED_YET_SUGGESTION, OWNER_TEAMS_ON_CREATE_KEY,
    OWNER_USERS_ON_CREATE_KEY, RETIRED_LEGACY_TOOL_ALIASES, TABLES_TAKING_OWNERS_ON_CREATE,
};
pub use closed_loop_events::{
    format_sse_comment, format_sse_event, format_sse_retry, matches_mcp_event_filter,
    matches_webhook_subscription, normalize_mcp_event_severity, parse_mcp_event_filter_query,
    redact_private_record_event, sanitize_event_for_delivery, scrub_secrets_from_record,
    scrub_secrets_from_text, to_public_webhook_subscription, validate_mcp_closed_loop_event,
    validate_mcp_closed_loop_event_struct, validate_webhook_subscription_input,
    AgentEventWebhookSubscription, McpClosedLoopEvent, McpClosedLoopEventSeverity,
    McpClosedLoopEventType, McpEventFilter, McpEventFilterQueryInput,
    PublicAgentEventWebhookSubscription, ValidatedWebhookSubscriptionInput,
    MAX_MCP_EVENT_DETAILS_BYTES, MAX_MCP_EVENT_DETAIL_STRING_LENGTH, MAX_MCP_EVENT_FILTER_IDS,
    MAX_MCP_EVENT_SUMMARY_LENGTH, MAX_MCP_WEBHOOK_SECRET_LENGTH, MAX_MCP_WEBHOOK_URL_LENGTH,
    MCP_CLOSED_LOOP_EVENT_SEVERITIES, MCP_CLOSED_LOOP_EVENT_TYPES, MCP_EVENT_REDACTED_PLACEHOLDER,
    MIN_MCP_WEBHOOK_SECRET_LENGTH,
};
#[cfg(any(test, feature = "testkit"))]
pub use consent::InMemoryProjectDirectory;
pub use consent::ProjectDirectory;
pub use data_security_tools::{
    data_security_api_key_refusal, is_data_security_tool, is_deleting_call,
    is_mutating_data_security_tool, DATA_SECURITY_ACTION_RUN_PATH, DATA_SECURITY_READ_TOOL_NAMES,
    DATA_SECURITY_TOOL_NAMES, DATA_SECURITY_WRITE_TOOL_NAMES,
};
pub use data_table_tools::{
    is_data_table_tool, GET_DATA_TABLE_FRESHNESS_TOOL_NAME, GET_DATA_TABLE_LINEAGE_TOOL_NAME,
};
pub use docs_tools::{
    is_docs_tool, McpDocsHit, McpDocsPage, McpDocsReader, McpDocsSection, READ_DOCS_TOOL_NAME,
    SEARCH_DOCS_TOOL_NAME,
};
pub use event_broadcaster::{
    default_webhook_ssrf_policy, is_retryable_agent_webhook_status, sign_agent_webhook_payload,
    validate_webhook_url, verify_agent_webhook_signature, webhook_dedupe_cache_key,
    webhook_store_cache_key, AgentEventWebhookStore, AgentWebhookDeliveryResult, BroadcasterLimits,
    CacheAgentEventWebhookStore, CiFailureInput, CodeFaultInsightInput, DeployRegressionInput,
    FixProductionVerdict, FixVerdictInput, McpEventBroadcaster, McpEventPublishResult,
    McpSseSubscribeRefusal, McpSseSubscription, RegisterWebhookRequest, StaticWebhookDnsResolver,
    SystemWebhookDnsResolver, WebhookDnsResolver, WebhookRegistrationError,
    AGENT_WEBHOOK_DEDUPE_NAMESPACE, AGENT_WEBHOOK_DEDUPE_TTL_SECONDS,
    AGENT_WEBHOOK_DELIVERY_HEADER, AGENT_WEBHOOK_EVENT_HEADER, AGENT_WEBHOOK_MAX_ATTEMPTS,
    AGENT_WEBHOOK_REQUEST_TIMEOUT_MS, AGENT_WEBHOOK_RETRY_DELAYS_MS,
    AGENT_WEBHOOK_SIGNATURE_HEADER, AGENT_WEBHOOK_STORE_NAMESPACE, AGENT_WEBHOOK_STORE_TTL_SECONDS,
    AGENT_WEBHOOK_TIMESTAMP_HEADER, AGENT_WEBHOOK_USER_AGENT, DEFAULT_MAX_SSE_QUEUE_PER_SUBSCRIBER,
    DEFAULT_MAX_SSE_SUBSCRIBERS_PER_PROJECT, DEFAULT_MAX_TOTAL_SSE_SUBSCRIBERS,
    DEFAULT_MAX_WEBHOOK_SUBSCRIPTIONS_PER_PROJECT, MCP_EVENTS_REDIS_CHANNEL,
};
pub use oauth::{
    is_loopback_redirect_uri, parse_basic_client_auth, redirect_uri_matches, redirect_uri_problem,
    validate_redirect_uri, AccessTokenRefusal, AuthenticatedOAuthPrincipal, AuthorizeParams,
    BearerChallenge, CimdDnsLookup, CimdResolver, ClientAuthMethod, ClientMetadata,
    LiveAccessChecker, LiveUserAccess, McpOAuthConfig, McpOAuthScope, McpOAuthSecret,
    McpOAuthServer, McpOAuthStore, McpOAuthTokenType, McpRateLimitBucket, McpRateLimiter,
    OAuthError, OAuthGrantRecord, OAuthParameters, ParamValue, Pkce, RateLimitRefusal,
    RegisterClientResponse, RegisteredOAuthClient, RevocationParams, StoredOAuthToken,
    SystemCimdDnsLookup, TokenEndpointParams, TokenEndpointResponse, ACCESS_TOKEN_TTL_SECS,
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
#[cfg(any(test, feature = "testkit"))]
pub use oauth::{InMemoryLiveAccessChecker, InMemoryMcpOAuthStore};
pub use pg_store::{
    PgApiKeyVerifier, PgLiveAccessChecker, PgMcpAuditStore, PgMcpBackend, PgMcpOAuthStore,
    PgProjectDirectory, PgProjectEventAccessGuard,
};
pub use server::{
    build_mcp_router, decode_bounded_body, mcp_server_version, negotiate_protocol_version,
    negotiate_response_format, parse_json_body, read_bounded_body, reads_mcp_body_as_json,
    resolve_client_ip, ApiKeyIdentity, ApiKeyVerificationError, ApiKeyVerifier, BodyRefusal,
    McpAuditEntry, McpAuditStore, McpCredential, McpState, ProjectEventAccessGuard,
    ProtocolNegotiationOutcome, ResponseFormat, DEFAULT_TRUSTED_PROXY_HOPS,
    HEADER_MCP_PROTOCOL_VERSION, HEADER_MCP_SESSION_ID, HEADER_X_API_KEY, JSONRPC_INTERNAL_ERROR,
    JSONRPC_INVALID_PARAMS, JSONRPC_INVALID_REQUEST, JSONRPC_METHOD_NOT_FOUND, JSONRPC_PARSE_ERROR,
    LATEST_PROTOCOL_VERSION, MAX_JSONRPC_BATCH_SIZE, MAX_MCP_BODY_BYTES, MCP_EVENTS_HEARTBEAT_SECS,
    MCP_EVENTS_READ_PERMISSIONS, MCP_EVENTS_RETRY_MS, MCP_SERVER_NAME,
    MCP_WEBHOOKS_WRITE_PERMISSIONS, OAUTH_REQUEST_BODY_LIMIT, SUPPORTED_PROTOCOL_VERSIONS,
};
#[cfg(any(test, feature = "testkit"))]
pub use server::{InMemoryApiKeyVerifier, InMemoryMcpAuditStore};
pub use setup_health_tool::{is_setup_health_tool, GET_SETUP_HEALTH_TOOL_NAME};
pub use setup_tools::{is_setup_tool, SETUP_TOOL_NAMES};
pub use toolsets::{
    normalize_toolset_name, parse_toolsets_param, unknown_toolsets_message, AVAILABLE_TOOLSETS,
    CORE_TOOLSET_MAX_BYTES, CORE_TOOLSET_MAX_TOOLS, CORE_TOOL_NAMES,
};
pub use workflow_runs::{McpWorkflowRuns, WorkflowRunAsk, WorkflowRunRefusal};

/// Builds the complete `ou-mcp` Axum router combining Streamable HTTP JSON-RPC 2.0,
/// OAuth 2.1 + PKCE + DCR + CIMD, RFC 9728/8414 discovery metadata, live SSE events, and webhooks.
pub fn build_router(state: Arc<McpState>) -> Router {
    server::build_mcp_router(state)
}
