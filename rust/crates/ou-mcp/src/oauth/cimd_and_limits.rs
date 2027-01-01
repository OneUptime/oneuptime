//! Client ID Metadata Documents (CIMD), rate limiting, and live user access checks.

use async_trait::async_trait;
use http::{HeaderMap, Method, StatusCode};
use moka::future::Cache as MokaCache;
use ou_base_api::SsoEvidence;
use ou_cache::record_moka_eviction;
#[cfg(any(test, feature = "testkit"))]
use ou_cache::CacheBackend;
use ou_db_pg::UserPermission;
use ou_http_kit::{send_pinned_request, AllowlistEntry, RetryConfig, SsrfPolicy};
use ou_runtime::app_metrics::cache::{
    count_cache_eviction, count_cache_lookups, CacheOutcome, CacheTier, EvictionReason,
};
#[cfg(any(test, feature = "testkit"))]
use ou_security::CacheRateLimitStore;
use ou_security::{
    count_client_request, seconds_until_window_end, window_index_for, ClientCounterSpec,
    FixedCounterSpec, McpOAuthRateLimitConfig, RateLimitStore, RATE_LIMIT_TTL_MULTIPLIER,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
// Tokio's clock, so a test can let a cached metadata document's lifetime pass.
use tokio::time::Instant;
use url::Url;

use super::*;

// ============================================================================
// 5. Client ID Metadata Documents (CIMD) — Strict Public SSRF + Caching
// ============================================================================

/// Pluggable DNS lookup for CIMD fetching (production uses system DNS; tests can pin mock servers).
#[async_trait]
pub trait CimdDnsLookup: Send + Sync + std::fmt::Debug {
    /// Resolves `host:port` into IP addresses.
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String>;
}

/// Default production DNS resolver for CIMD fetches.
#[derive(Debug, Default)]
pub struct SystemCimdDnsLookup;

#[async_trait]
impl CimdDnsLookup for SystemCimdDnsLookup {
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String> {
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Ok(vec![ip]);
        }
        let addrs = tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| e.to_string())?;
        Ok(addrs.map(|sa| sa.ip()).collect())
    }
}

/// Resolved OAuth client metadata (from DCR or CIMD).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredOAuthClient {
    /// Unique client identifier (UUID/DCR ID or `https://...` CIMD URL).
    pub client_id: String,
    /// Human-readable client display name.
    pub client_name: String,
    /// The client's home page, when it gave a usable one.
    pub client_uri: Option<String>,
    /// Allowed redirect URIs.
    pub redirect_uris: Vec<String>,
    /// Token endpoint auth method.
    pub token_endpoint_auth_method: ClientAuthMethod,
    /// Unkeyed SHA-256 hex digest of `oumcp_cs_*` client secret for confidential clients.
    #[serde(skip_serializing)]
    pub client_secret_hash: Option<String>,
    /// True if resolved dynamically from a CIMD URL.
    pub is_cimd: bool,
}

impl std::fmt::Debug for RegisteredOAuthClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisteredOAuthClient")
            .field("client_id", &self.client_id)
            .field("client_name", &self.client_name)
            .field("client_uri", &self.client_uri)
            .field("redirect_uris", &self.redirect_uris)
            .field(
                "token_endpoint_auth_method",
                &self.token_endpoint_auth_method,
            )
            .field(
                "client_secret_hash",
                &self.client_secret_hash.as_ref().map(|_| "[REDACTED]"),
            )
            .field("is_cimd", &self.is_cimd)
            .finish()
    }
}

#[derive(Debug, Clone)]
struct CimdCacheEntry {
    result: Result<RegisteredOAuthClient, OAuthError>,
    expires_at: Instant,
}

/// Fetches, validates, and caches Client ID Metadata Documents with strict public-only SSRF enforcement.
pub struct CimdResolver {
    cache: MokaCache<String, CimdCacheEntry>,
    dns: Arc<dyn CimdDnsLookup>,
    test_allowlist: Vec<AllowlistEntry>,
    pub(super) allow_http_for_tests: bool,
}

impl std::fmt::Debug for CimdResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CimdResolver")
            .field("entry_count", &self.cache.entry_count())
            .finish()
    }
}

impl Default for CimdResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl CimdResolver {
    /// Builds a production `CimdResolver` (strictly `https://`, strictly public-only, 1,000-entry LRU).
    pub fn new() -> Self {
        Self {
            cache: MokaCache::builder()
                .max_capacity(CIMD_MAX_CACHE_ENTRIES)
                .eviction_listener(|_k, _v, cause| {
                    record_moka_eviction(CacheTier::MemoryLru, cause);
                })
                .build(),
            dns: Arc::new(SystemCimdDnsLookup),
            test_allowlist: Vec::new(),
            allow_http_for_tests: false,
        }
    }

    /// Configures a custom DNS resolver and SSRF allowlist (intended for local mock server tests).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_test_transport(
        mut self,
        dns: Arc<dyn CimdDnsLookup>,
        allowlist: Vec<AllowlistEntry>,
        allow_http: bool,
    ) -> Self {
        self.dns = dns;
        self.test_allowlist = allowlist;
        self.allow_http_for_tests = allow_http;
        self
    }

    /// Checks whether `client_id` is a valid Client ID Metadata Document URL (`https://`, non-root
    /// path, no userinfo/fragment/dot-segments including `%2e`, `<= 500` printable ASCII chars).
    pub fn is_metadata_document_url(client_id: &str) -> bool {
        if !client_id.starts_with("https://")
            || client_id.len() > MAX_CLIENT_ID_URL_LENGTH
            || client_id.contains('#')
            || !client_id.bytes().all(|b| (0x21..=0x7E).contains(&b))
        {
            return false;
        }
        let Ok(parsed) = Url::parse(client_id) else {
            return false;
        };
        if parsed.scheme() != "https"
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return false;
        }
        let path = parsed.path();
        if path.is_empty() || path == "/" {
            return false;
        }
        // Inspect raw path segments BEFORE URL parser normalization so `/./` and `/../` (or `%2e`) are rejected.
        let after_scheme = &client_id["https://".len()..];
        let without_query = after_scheme.split('?').next().unwrap_or(after_scheme);
        let segments = without_query.split('/').skip(1);
        for seg in segments {
            let decoded = seg.to_ascii_lowercase().replace("%2e", ".");
            if decoded == "." || decoded == ".." {
                return false;
            }
        }
        true
    }

    /// Fetches (or returns cached) CIMD client metadata for `client_id`.
    pub async fn resolve(&self, client_id: &str) -> Result<RegisteredOAuthClient, OAuthError> {
        if let Some(cached) = self.cache.get(client_id).await {
            if Instant::now() < cached.expires_at {
                count_cache_lookups(CacheTier::MemoryLru, CacheOutcome::Hit, 1);
                return cached.result;
            }
            count_cache_eviction(CacheTier::MemoryLru, EvictionReason::Ttl, 1);
            self.cache.invalidate(client_id).await;
        }
        count_cache_lookups(CacheTier::MemoryLru, CacheOutcome::Miss, 1);

        let is_valid_url = Self::is_metadata_document_url(client_id)
            || (self.allow_http_for_tests
                && client_id.starts_with("http://")
                && client_id.len() <= MAX_CLIENT_ID_URL_LENGTH);
        if !is_valid_url {
            return Err(OAuthError::new(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "client_id is not a valid HTTPS Client ID Metadata Document URL",
            ));
        }

        let (result, ttl_secs) = self.fetch_and_validate(client_id).await;
        self.cache
            .insert(
                client_id.to_string(),
                CimdCacheEntry {
                    result: result.clone(),
                    expires_at: Instant::now() + Duration::from_secs(ttl_secs),
                },
            )
            .await;
        result
    }

    async fn fetch_and_validate(
        &self,
        client_id: &str,
    ) -> (Result<RegisteredOAuthClient, OAuthError>, u64) {
        let fetched = self.fetch_document(client_id).await;
        let parsed = fetched.and_then(|(document, ttl)| {
            Ok((
                ClientMetadata::parse_metadata_document(client_id, &document)?,
                ttl,
            ))
        });
        match parsed {
            Ok((metadata, ttl)) => (
                Ok(RegisteredOAuthClient {
                    client_id: client_id.to_string(),
                    client_name: metadata.client_name,
                    client_uri: metadata.client_uri,
                    redirect_uris: metadata.redirect_uris,
                    token_endpoint_auth_method: metadata.token_endpoint_auth_method,
                    client_secret_hash: None,
                    is_cimd: true,
                }),
                ttl,
            ),
            Err(err) => (Err(err), CIMD_FAILURE_CACHE_TTL_SECS),
        }
    }

    /// The document served at `client_id` and how long to trust it
    /// (`ClientIdMetadataDocument.fetch`). Anything but a `200` - a host that does not resolve,
    /// or resolves somewhere it must not be reached, a refused or failed request, another
    /// status - is `temporarily_unavailable`, naming nothing about the host's network to an
    /// anonymous caller. A body that is not JSON is no object, which the document parse refuses.
    async fn fetch_document(&self, client_id: &str) -> Result<(Value, u64), OAuthError> {
        let unavailable = |detail: String| {
            OAuthError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "temporarily_unavailable",
                format!("The client metadata document could not be retrieved{detail}."),
            )
        };
        let parsed = Url::parse(client_id).map_err(|_| unavailable(String::new()))?;
        let host = parsed
            .host_str()
            .unwrap_or_default()
            .trim_start_matches('[')
            .trim_end_matches(']');
        let port = parsed.port_or_known_default().unwrap_or(443);
        let policy = SsrfPolicy {
            allowed_protocols: if self.allow_http_for_tests {
                vec!["https".to_string(), "http".to_string()]
            } else {
                vec!["https".to_string()]
            },
            allow_private_networks: false, // STRICTLY public-only on EVERY install
            allowlist: self.test_allowlist.clone(),
            opaque_errors: true,
            ..SsrfPolicy::default()
        };
        let ips = self
            .dns
            .resolve(host, port)
            .await
            .map_err(|_| unavailable(String::new()))?;
        let retry = RetryConfig {
            max_attempts: 1,
            base_delay: Duration::from_millis(50),
            max_delay: Duration::from_millis(50),
            request_timeout: Duration::from_secs(CIMD_FETCH_TIMEOUT_SECS),
            max_response_bytes: CIMD_MAX_DOCUMENT_BYTES,
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::ACCEPT,
            http::HeaderValue::from_static("application/json"),
        );
        let resp = send_pinned_request(&policy, &retry, Method::GET, client_id, ips, headers, None)
            .await
            .map_err(|_| unavailable(String::new()))?;
        if resp.status != StatusCode::OK {
            return Err(unavailable(format!(" (HTTP {})", resp.status.as_u16())));
        }
        let document = serde_json::from_slice(&resp.body).unwrap_or(Value::Null);
        Ok((document, cache_ttl_secs(&resp.headers)))
    }
}

/// How long a document is trusted (`getCacheTtlInMs`): fifteen minutes, or what a
/// `max-age` of at most nine digits says, held between five minutes and a day - a client must
/// neither pin a stale document for weeks nor make every authorization a fresh fetch.
fn cache_ttl_secs(headers: &HeaderMap) -> u64 {
    headers
        .get(http::header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .and_then(max_age_directive)
        .map_or(CIMD_DEFAULT_CACHE_TTL_SECS, |secs| {
            secs.clamp(CIMD_MIN_CACHE_TTL_SECS, CIMD_MAX_CACHE_TTL_SECS)
        })
}

/// The first `max-age = <1-9 digits>` directive, spaces allowed around each part, as
/// `/(?:^|,)\s*max-age\s*=\s*(\d{1,9})\s*(?:,|$)/i` finds it.
fn max_age_directive(cache_control: &str) -> Option<u64> {
    cache_control.split(',').find_map(|directive| {
        let (name, value) = directive.split_once('=')?;
        let value = value.trim();
        let is_max_age = name.trim().eq_ignore_ascii_case("max-age")
            && (1..=9).contains(&value.len())
            && value.bytes().all(|b| b.is_ascii_digit());
        is_max_age.then(|| value.parse().ok()).flatten()
    })
}

// ============================================================================
// 6. Rate Limiter (McpOAuthRateLimit: 15m Fixed Windows, Address + IPv6 /64, Fail-Closed DCR)
// ============================================================================

/// The rate-limit buckets of Node's `McpOAuthRateLimit` (ou-security's port of them): the five
/// authorization-server endpoints, and `McpRequest` - `POST /mcp`, `GET /mcp/tools`,
/// `GET /mcp/events` and `/mcp/webhooks` together - which is counted per address and per
/// presented credential.
pub use ou_security::McpOAuthRateLimitBucket as McpRateLimitBucket;

/// Node's `McpOAuthRateLimit`: one fixed-window counter per bucket for the client's address -
/// and, for an IPv6 client, one for its `/64` as well, with room for ten addresses, since one host
/// can send from every address of its `/64` - plus, for `McpRequest`, one for the presented
/// credential. An IPv6 address that only carries an IPv4 one (IPv4-mapped, NAT64, 6to4, Teredo)
/// is counted as that IPv4 address.
///
/// Counted by ou-security's `count_client_request` (Node's `ClientRateLimitCounter`) in a
/// `RateLimitStore`, whose increments are atomic, under Node's keys
/// (`mcpoauth:rl:<bucket>:<client>:<window>`), each kept for two windows from the write that made
/// it. The budgets are ou-security's (`McpOAuthRateLimitConfig::bucket_limits`), and the
/// `MCP_REQUEST_RATE_LIMIT_*` settings are read as Node reads them.
#[derive(Debug)]
pub struct McpRateLimiter {
    store: Arc<dyn RateLimitStore>,
    budgets: McpOAuthRateLimitConfig,
    overrides: RwLock<HashMap<McpRateLimitBucket, u64>>,
}

impl McpRateLimiter {
    /// Counts in `cache`, one increment at a time within this process. Replicas that share one
    /// cache need its lock as well, to count as one: give them `with_store` and a
    /// `CacheRateLimitStore::new`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn new(cache: Arc<dyn CacheBackend>) -> Self {
        Self::with_store(
            Arc::new(CacheRateLimitStore::from_cache(cache)),
            McpOAuthRateLimitConfig::default(),
        )
    }

    /// Counts in `store`, with `config`'s window and limits for `McpRequest`.
    pub fn with_store(store: Arc<dyn RateLimitStore>, config: McpOAuthRateLimitConfig) -> Self {
        Self {
            budgets: config,
            store,
            overrides: RwLock::new(HashMap::new()),
        }
    }

    /// Overrides the per-address limit of `bucket`, so a test can reach it in a few requests.
    /// Node's budgets are fixed (only `McpRequest`'s are settings), and so are these unless this
    /// is called.
    #[cfg(any(test, feature = "testkit"))]
    pub fn set_limit_override(&self, bucket: McpRateLimitBucket, limit: u64) {
        self.overrides.write().insert(bucket, limit);
    }

    /// Counts one request in `bucket` from `client_ip` (the resolved address, or `unknown`) and,
    /// where the bucket counts credentials, `credential_key` (`McpOAuthRateLimit.consume`).
    ///
    /// Refuses once a window's budget is spent, saying how long until the next window. When the
    /// counter store cannot be reached, a fail-closed bucket (registration) refuses and every
    /// other bucket lets the request through: a cache blip must not sign connected clients out.
    pub async fn check(
        &self,
        bucket: McpRateLimitBucket,
        client_ip: &str,
        credential_key: Option<&str>,
    ) -> Result<(), RateLimitRefusal> {
        let (window_seconds, limit, per_key_limit) = self.budgets.bucket_limits(bucket);
        let limit = self.overrides.read().get(&bucket).copied().unwrap_or(limit);
        let now_ms = self.store.now_ms();
        let window = window_index_for(now_ms, window_seconds);
        let prefix = format!("mcpoauth:rl:{}:", bucket.as_str());
        let credential_counters: Vec<FixedCounterSpec<McpRateLimitBucket>> = per_key_limit
            .zip(credential_key)
            .map(|(limit, key)| FixedCounterSpec {
                scope: bucket,
                key: format!("{prefix}key:{key}:{window}"),
                limit,
            })
            .into_iter()
            .collect();
        let address_counter = ClientCounterSpec {
            scope: bucket,
            limit,
            ipv6_network_limit: None,
            key_prefix: prefix,
            window_index: window,
        };
        let counted = count_client_request(
            self.store.as_ref(),
            client_ip,
            window_seconds.saturating_mul(RATE_LIMIT_TTL_MULTIPLIER),
            &credential_counters,
            &[address_counter],
        )
        .await;
        match counted {
            Ok(None) => Ok(()),
            Ok(Some(_)) => Err(RateLimitRefusal::TooManyRequests {
                retry_after_secs: seconds_until_window_end(now_ms, window_seconds),
            }),
            Err(_) if bucket.fails_closed() => Err(RateLimitRefusal::Unavailable),
            Err(_) => Ok(()),
        }
    }
}

/// Why the rate limiter turned a request away (`McpOAuthRateLimitOutcome`).
///
/// Each endpoint words the refusal in its own format, as Node's `onRejected` handlers do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateLimitRefusal {
    /// The window's budget is spent; the next window opens in `retry_after_secs` (at least 1).
    TooManyRequests {
        /// Seconds until the window ends, sent as `Retry-After`.
        retry_after_secs: u64,
    },
    /// The counter store is unreachable and the bucket fails closed (registration only).
    Unavailable,
}

impl RateLimitRefusal {
    /// The status the refusal is answered with: `429`, or `503` when no counter was available.
    pub fn status(self) -> StatusCode {
        match self {
            Self::TooManyRequests { .. } => StatusCode::TOO_MANY_REQUESTS,
            Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    /// The refusal as an OAuth error document, as the authorization server's back channel answers.
    pub fn to_oauth_error(self) -> OAuthError {
        match self {
            Self::TooManyRequests { .. } => OAuthError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_requests",
                TOO_MANY_REQUESTS_DESCRIPTION,
            ),
            Self::Unavailable => OAuthError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "temporarily_unavailable",
                "The authorization server is temporarily unavailable. Please try again later.",
            ),
        }
    }

    /// The `Retry-After` value, for a refusal that has one.
    pub fn retry_after_secs(self) -> Option<u64> {
        match self {
            Self::TooManyRequests { retry_after_secs } => Some(retry_after_secs),
            Self::Unavailable => None,
        }
    }
}

/// The longest `state` an authorization request may carry, in UTF-16 units (`MAX_STATE_LENGTH`).
pub const MAX_STATE_LENGTH: usize = 1024;

/// What an MCP request with a refused access token is told (`RequestGate.INVALID_TOKEN_DESCRIPTION`).
pub const INVALID_TOKEN_DESCRIPTION: &str =
    "The access token is invalid, expired or has been revoked.";

/// What a rate-limited authorization-server request is told (`TOO_MANY_REQUESTS_DESCRIPTION`).
pub const TOO_MANY_REQUESTS_DESCRIPTION: &str = "Too many requests. Please try again later.";

// ============================================================================
// 7. Live Uncached Access Verification & 60s Signed McpDelegationToken
// ============================================================================

/// Live user/project standing checked uncached on EVERY OAuth MCP tool invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveUserAccess {
    /// User UUID.
    pub user_id: String,
    /// User email (embedded in 60s delegation token).
    pub user_email: String,
    /// User display name (embedded in 60s delegation token).
    pub user_name: String,
    /// True if user is active and unblocked.
    pub user_active: bool,
    /// True if user is a member of `project_id`.
    pub is_project_member: bool,
    /// True if project exists and is unblocked.
    pub project_active: bool,
    /// True if one of user's teams holds `AuthorizeMcpClient`.
    pub has_authorize_mcp_permission: bool,
    /// Whether the SSO sign-in shown for the project still lets them in, or none is asked for.
    pub sso_fresh: bool,
    /// What the user's teams give them in the project, each row with its labels, its scope and
    /// whether it is a block.
    pub permissions: Vec<UserPermission>,
}

impl LiveUserAccess {
    /// Whether this standing lets the member use MCP at all (`McpOAuthGrantAccess.evaluate`):
    /// an active account, a member of an active project, `AuthorizeMcpClient` not blocked, and a
    /// current SSO sign-in where the project requires one.
    pub fn allows_mcp(&self) -> bool {
        self.user_active
            && self.project_active
            && self.is_project_member
            && self.has_authorize_mcp_permission
            && self.sso_fresh
    }
}

/// Uncached live access oracle consulted on every OAuth tool call.
#[async_trait]
pub trait LiveAccessChecker: Send + Sync + std::fmt::Debug {
    /// Loads live user, membership, project, `AuthorizeMcpClient`, and SSO standing, the last by
    /// `sso`: the sign-in the grant was approved under.
    async fn check_live_access(
        &self,
        user_id: &str,
        project_id: &str,
        sso: Option<&SsoEvidence>,
    ) -> Result<Option<LiveUserAccess>, String>;
}

/// In-memory `LiveAccessChecker` for deterministic unit and integration testing.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryLiveAccessChecker {
    records: RwLock<HashMap<(String, String), LiveUserAccess>>,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryLiveAccessChecker {
    /// Creates an empty live access store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Upserts live access standing for `(user_id, project_id)`.
    pub fn upsert(&self, project_id: impl Into<String>, access: LiveUserAccess) {
        let key = (access.user_id.clone(), project_id.into());
        self.records.write().insert(key, access);
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl LiveAccessChecker for InMemoryLiveAccessChecker {
    async fn check_live_access(
        &self,
        user_id: &str,
        project_id: &str,
        _sso: Option<&SsoEvidence>,
    ) -> Result<Option<LiveUserAccess>, String> {
        Ok(self
            .records
            .read()
            .get(&(user_id.to_string(), project_id.to_string()))
            .cloned())
    }
}

/// Authenticated OAuth principal returned after live uncached access checks succeed.
#[derive(Clone, PartialEq, Eq)]
pub struct AuthenticatedOAuthPrincipal {
    /// Grant UUID.
    pub grant_id: String,
    /// Client ID.
    pub client_id: String,
    /// Client display name.
    pub client_name: String,
    /// Acting user ID.
    pub user_id: String,
    /// Acting user email.
    pub user_email: String,
    /// Acting user name.
    pub user_name: String,
    /// Pinned project ID.
    pub project_id: String,
    /// Scopes granted to this token.
    pub scopes: Vec<McpOAuthScope>,
    /// True iff `mcp:write` is granted.
    pub can_write: bool,
    /// What the user holds in `project_id` now ([`LiveUserAccess::permissions`]).
    pub permissions: Vec<UserPermission>,
    /// Fresh 60-second HS256-signed delegation token (never the raw `oumcp_at_` access token!).
    pub delegation_token: String,
}

impl std::fmt::Debug for AuthenticatedOAuthPrincipal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthenticatedOAuthPrincipal")
            .field("grant_id", &self.grant_id)
            .field("client_id", &self.client_id)
            .field("client_name", &self.client_name)
            .field("user_id", &self.user_id)
            .field("user_email", &self.user_email)
            .field("user_name", &self.user_name)
            .field("project_id", &self.project_id)
            .field("scopes", &self.scopes)
            .field("can_write", &self.can_write)
            .field("permissions", &self.permissions)
            .field("delegation_token", &"[REDACTED]")
            .finish()
    }
}
