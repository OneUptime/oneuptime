//! Security middleware, dual-backend rate limiters, client IP resolution,
//! webhook/delegation authentication, and HTTP abuse guards for OneUptime (`ou-security`).

pub mod auth_middleware;
pub mod client_ip;
pub mod connector_normalizers;
pub mod disposable_email;
pub mod edge_action;
pub mod email_domain_blocklist;
pub mod event_normalizer;
pub mod file_content;
pub mod google_secops_udm;
pub mod http_guards;
pub mod log_parsers;
pub mod malware_scan;
pub mod mitre;
mod node_env;
mod node_text;
pub mod normalized_event;
pub mod qs;
pub mod rate_limit;
pub mod record_reading;
pub mod request_body;
pub mod siem_events;
pub mod sigma;
pub mod subscriber_messages;
pub mod telemetry_signals;
mod valkey_counters;
pub mod wrong_key_limit;

pub use auth_middleware::{
    sign_mcp_delegation_token, verify_mcp_delegation_token, AllowAllMcpPolicyCheck,
    ClusterKeyAuthorization, McpDelegationAuthorization, McpDelegationClaims, McpDelegationContext,
    McpDelegationPolicyCheck, SlackAuthorization, SlackRequestOutcomeHook,
    TelemetryIngestionDisabled, WhatsAppAuthorization, INSTALLATION_CLUSTER_KEY_LABEL,
    MCP_DELEGATION_HEADER, MCP_DELEGATION_KEY_LABEL, MCP_DELEGATION_MAX_CLOCK_SKEW_MS,
    MCP_DELEGATION_MAX_LENGTH, MCP_DELEGATION_TTL_SECONDS, SLACK_MAX_REQUEST_AGE_SECONDS,
    SLACK_REPLAY_CACHE_PREFIX,
};
pub use client_ip::{
    canonicalize_ip, get_embedded_ipv4, get_ipv6_network_64, get_ipv6_network_rate_limit,
    ip_allowlist_allows, is_private_network_address, normalize_ip_candidate, resolve_client_ip,
    ClientIp, ClientIpResolver, RateLimitClient, DEFAULT_TRUSTED_PROXY_HOPS,
    IPV6_NETWORK_RATE_LIMIT_ROOM_IN_ADDRESSES, MAX_IP_CANDIDATE_LENGTH,
};
pub use http_guards::{
    is_compatible_ingest_path, is_ingest_request_path, is_json_body_content_type,
    reads_body_after_authentication, request_body_limit_for_path, request_body_too_large_message,
    request_body_too_large_response, CaptchaError, CaptchaVerifier, CorsConfig, GzipBodyError,
    GzipRequestBody, JsonElementLimit, JsonElementTally, JsonElementTallyCount, MultipartError,
    MultipartField, MultipartFile, MultipartFormData, MultipartLimits, ParsedMultipart,
    RedirectTarget, RedirectTargetError, RequestBodyLimit, SameOriginRequest,
    StatusPageContentSecurityPolicy, StatusPageIndexDocument, CAPTCHA_TIMEOUT,
    CLOUD_EVENTS_ALLOWED_ORIGIN_HEADER, CLOUD_EVENTS_ALLOWED_RATE_HEADER,
    CLOUD_EVENTS_REQUEST_ORIGIN_HEADER, CORS_EXPOSED_HEADERS, CORS_PREFLIGHT_MAX_AGE_SECONDS,
    DEFAULT_REQUEST_BODY_BYTES, DEFAULT_REQUEST_BODY_JSON_VALUES, DOCS_REPORT_REQUEST_BODY_BYTES,
    HCAPTCHA_VERIFY_URL, LARGE_REQUEST_BODY_BYTES, LARGE_REQUEST_BODY_JSON_VALUES,
    MAX_MULTIPART_FIELDS, MAX_MULTIPART_FIELD_BYTES, MAX_MULTIPART_FIELD_NESTING_DEPTH,
    MAX_MULTIPART_FILES, MAX_MULTIPART_FILE_BYTES, MCP_OAUTH_REQUEST_BODY_BYTES,
    OPAMP_MESSAGE_MAX_BYTES, REPORT_REQUEST_BODY_JSON_VALUES, STATUS_PAGE_FALLBACK_CSP,
};
/// The rate limit metrics (`oneuptime.rate_limit.rejected.count`, `.unavailable.count`), for the
/// limiters that count in a store of their own rather than with [`count_client_request`].
pub use ou_runtime::app_metrics::access::{
    count_rate_limit_refusal, count_rate_limit_unavailable, RateLimitGranularity,
};
pub use rate_limit::{
    build_rate_limit_response, count_client_request, mcp_oauth_rate_limit_middleware,
    resolve_subscriber_notification_user_key, sanitize_key_segment, seconds_until_window_end,
    window_index_for, CacheRateLimitStore, ClientCounterSpec, Clock, CounterRefusal,
    DistinctRefusal, FixedCounterSpec, FormRateLimit, FormRateLimitBucket, FormRateLimitConfig,
    FormRateLimitScope, IdentityBucketConfig, IdentityRateLimit, IdentityRateLimitBucket,
    IdentityRateLimitConfig, IdentityRateLimitScope, InMemoryRateLimitStore, ManualClock,
    McpOAuthRateLimit, McpOAuthRateLimitBucket, McpOAuthRateLimitConfig,
    OnCallCalendarFeedRateLimit, OnCallCalendarFeedRateLimitConfig,
    OnCallCalendarFeedRateLimitScope, PublicDashboardRateLimit, PublicDashboardRateLimitBucket,
    PublicDashboardRateLimitConfig, PublicDashboardRateLimitScope, RateLimitDecision,
    RateLimitScopeName, RateLimitStore, RateLimitStoreError, SecurityBlocklistFeedRateLimit,
    SecurityBlocklistFeedRateLimitScope, SubscriberNotificationPreviewRateLimit,
    SubscriberNotificationRateLimitScope, SubscriberNotificationTestSendRateLimit, SystemClock,
    VerificationBucketConfig, VerificationCodeRateLimit, VerificationCodeRateLimitBucket,
    VerificationCodeRateLimitConfig, VerificationCodeRateLimitScope, WrongClusterKeyLimit,
    WrongClusterKeyRefusal, MAX_KEY_SEGMENT_LENGTH, RATE_LIMIT_TTL_MULTIPLIER,
    SECURITY_BLOCKLIST_FEED_RATE_LIMITED_MESSAGE,
};
pub use wrong_key_limit::{
    ComponentKeyCheck, ComponentKeyKind, WrongComponentKeyLimit, WrongKeyCount, WrongKeyLimit,
    WrongKeyLimitSpec, WrongKeyRefusal, GLOBAL_AI_AGENT_GONE_MESSAGE, WRONG_AGENT_KEYS_MESSAGE,
    WRONG_COMPONENT_KEYS_PER_ADDRESS, WRONG_COMPONENT_KEY_DIGEST_LABEL,
    WRONG_COMPONENT_KEY_WINDOW_SECONDS, WRONG_KEY_COUNT_TIMEOUT, WRONG_PROBE_KEYS_MESSAGE,
    WRONG_PROBE_REGISTRATION_KEYS_MESSAGE,
};
