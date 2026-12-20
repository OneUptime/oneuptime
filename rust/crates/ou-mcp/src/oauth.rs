//! MCP OAuth 2.1 Authorization Server:
//! - RFC 9728 Protected Resource Metadata & RFC 8414 Authorization Server Metadata
//! - Mandatory PKCE `S256` (`plain` rejected)
//! - Dynamic Client Registration (DCR) with fail-closed rate limiting (60/15m -> `503`)
//! - Client ID Metadata Documents (CIMD) with public-only DNS-pinned SSRF guard + 5m–24h cache
//! - Single-use authorization codes (`oumcp_ac_`), opaque access (`oumcp_at_`) & refresh (`oumcp_rt_`)
//!   tokens stored as unkeyed SHA-256 hex digests, CAS refresh rotation + 60s reuse grace window +
//!   post-grace replay family revocation
//! - Uncached live access enforcement & 60s signed `McpDelegationToken` (never forwarding raw OAuth tokens)

use crate::authorization::{
    AuthorizationDisplayErrorCode, AuthorizationRefusal, McpOAuthAuthorizationRequest,
    McpOAuthClientKind,
};
use async_trait::async_trait;
use base64::alphabet;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, URL_SAFE_NO_PAD};
use base64::engine::DecodePaddingMode;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http::{HeaderMap, Method, StatusCode};
use moka::future::Cache as MokaCache;
use ou_base_api::SsoEvidence;
use ou_cache::{record_moka_eviction, CacheBackend};
use ou_db_pg::UserPermission;
use ou_http_kit::{send_pinned_request, AllowlistEntry, RetryConfig, SsrfPolicy};
use ou_runtime::app_metrics::cache::{
    count_cache_eviction, count_cache_lookups, CacheOutcome, CacheTier, EvictionReason,
};
use ou_security::{
    count_client_request, seconds_until_window_end, sign_mcp_delegation_token,
    verify_mcp_delegation_token, window_index_for, CacheRateLimitStore, ClientCounterSpec,
    FixedCounterSpec, McpDelegationClaims, McpOAuthRateLimit, McpOAuthRateLimitConfig,
    RateLimitStore, RATE_LIMIT_TTL_MULTIPLIER,
};
use parking_lot::RwLock;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
// Tokio's clock, so a test can let a cached metadata document's lifetime pass.
use subtle::ConstantTimeEq;
use thiserror::Error;
use tokio::time::Instant;
use url::Url;
use uuid::Uuid;

// ============================================================================
// 1. Constants, Token Prefixes & TTLs
// ============================================================================

/// Namespace prefix shared by every secret issued by the MCP OAuth server.
pub const MCP_SECRET_NAMESPACE: &str = "oumcp_";
/// Authorization code prefix (`oumcp_ac_`).
pub const MCP_AUTH_CODE_PREFIX: &str = "oumcp_ac_";
/// Access token prefix (`oumcp_at_`).
pub const MCP_ACCESS_TOKEN_PREFIX: &str = "oumcp_at_";
/// Refresh token prefix (`oumcp_rt_`).
pub const MCP_REFRESH_TOKEN_PREFIX: &str = "oumcp_rt_";
/// Confidential client secret prefix (`oumcp_cs_`).
pub const MCP_CLIENT_SECRET_PREFIX: &str = "oumcp_cs_";

/// Authorization code TTL (`5 minutes`).
pub const AUTH_CODE_TTL_SECS: i64 = 5 * 60;
/// Access token TTL (`1 hour`).
pub const ACCESS_TOKEN_TTL_SECS: i64 = 60 * 60;
/// Refresh token sliding TTL (`30 days`).
pub const REFRESH_TOKEN_TTL_SECS: i64 = 30 * 24 * 60 * 60;
/// Refresh token reuse grace window (`60 seconds`).
pub const REFRESH_REUSE_GRACE_SECS: i64 = 60;
/// Pending consent authorization request TTL (`10 minutes`).
pub const AUTH_REQUEST_TTL_SECS: i64 = 10 * 60;
/// Internal `McpDelegationToken` TTL (`60 seconds`).
pub const DELEGATION_TOKEN_TTL_SECS: i64 = 60;
/// How long an expired refresh token is kept before it is let go (`1 day`).
pub const EXPIRED_TOKEN_RETENTION_SECS: i64 = 24 * 60 * 60;

/// One answer for every way an authorization code can be no good (`TokenEndpoint.ts`): the
/// client's remedy is the same in each case - start authorization again - and naming the check
/// that failed would tell someone probing with a stolen code how far it got.
pub const INVALID_CODE_DESCRIPTION: &str =
    "The authorization code is invalid, expired or has already been used.";
/// The same for refresh tokens.
pub const INVALID_REFRESH_TOKEN_DESCRIPTION: &str =
    "The refresh token is invalid, expired or has been revoked.";

/// Maximum OAuth HTTP request body size (`64 KiB`).
pub const OAUTH_MAX_BODY_BYTES: usize = 64 * 1024;
/// Maximum CIMD client_id URL length (`500` chars).
pub const MAX_CLIENT_ID_URL_LENGTH: usize = 500;
/// Maximum CIMD document response size (`64 KiB`).
pub const CIMD_MAX_DOCUMENT_BYTES: usize = 64 * 1024;
/// CIMD HTTP fetch timeout (`5 seconds`).
pub const CIMD_FETCH_TIMEOUT_SECS: u64 = 5;
/// CIMD default cache TTL (`15 minutes`).
pub const CIMD_DEFAULT_CACHE_TTL_SECS: u64 = 15 * 60;
/// CIMD minimum cache TTL (`5 minutes`).
pub const CIMD_MIN_CACHE_TTL_SECS: u64 = 5 * 60;
/// CIMD maximum cache TTL (`24 hours`).
pub const CIMD_MAX_CACHE_TTL_SECS: u64 = 24 * 60 * 60;
/// CIMD negative error cache TTL (`60 seconds`).
pub const CIMD_FAILURE_CACHE_TTL_SECS: u64 = 60;
/// CIMD in-memory LRU cache capacity (`1,000` entries).
pub const CIMD_MAX_CACHE_ENTRIES: u64 = 1_000;

/// RFC 9728 well-known path suffix.
pub const PROTECTED_RESOURCE_WELL_KNOWN_SUFFIX: &str = "/.well-known/oauth-protected-resource";
/// RFC 8414 well-known path suffix.
pub const AUTHORIZATION_SERVER_WELL_KNOWN_SUFFIX: &str = "/.well-known/oauth-authorization-server";

// ============================================================================
// 2. Canonical OAuth Configuration & Discovery Metadata
// ============================================================================

/// Canonical OAuth 2.1 configuration strictly derived from server settings (NEVER from `Host` header).
#[derive(Clone)]
pub struct McpOAuthConfig {
    /// Server scheme (`"https"` or `"http"`).
    pub protocol: String,
    /// Server canonical host authority (e.g. `"oneuptime.example.com"`).
    pub host: String,
    /// When `true` (`DISABLE_MCP_OAUTH=true`), disables MCP OAuth entirely.
    pub disabled: bool,
    /// Whether Client ID Metadata Documents (CIMD) are enabled.
    pub cimd_enabled: bool,
    /// Secret signing key for 60s HS256 `McpDelegationToken`.
    pub token_signing_key: String,
    /// Optional documentation URL advertised in discovery metadata.
    pub documentation_url: String,
}

impl std::fmt::Debug for McpOAuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpOAuthConfig")
            .field("protocol", &self.protocol)
            .field("host", &self.host)
            .field("disabled", &self.disabled)
            .field("cimd_enabled", &self.cimd_enabled)
            .field("token_signing_key", &"[REDACTED]")
            .field("documentation_url", &self.documentation_url)
            .finish()
    }
}

impl McpOAuthConfig {
    /// Builds canonical OAuth configuration from server scheme, host, and signing key.
    pub fn new(
        protocol: impl Into<String>,
        host: impl Into<String>,
        token_signing_key: impl Into<String>,
    ) -> Self {
        let proto = protocol.into().trim_end_matches("://").to_string();
        let host_clean = host.into().trim_end_matches('/').to_string();
        let docs = format!("{proto}://{host_clean}/docs/ai/mcp-server");
        Self {
            protocol: proto,
            host: host_clean,
            disabled: false,
            cimd_enabled: true,
            token_signing_key: token_signing_key.into(),
            documentation_url: docs,
        }
    }

    /// Canonical issuer AND resource identifier (`"<protocol>://<host>/mcp"`).
    pub fn issuer(&self) -> String {
        format!("{}://{}/mcp", self.protocol, self.host)
    }

    /// Canonical protected resource identifier (identical to `issuer`).
    pub fn resource(&self) -> String {
        self.issuer()
    }

    /// Whether a `resource` value names this MCP server (`McpOAuthConfig.isThisResource`).
    ///
    /// Compared as URLs, so what does not change where a URL points is tolerated: letter case
    /// in the scheme and host, a default port spelled out, a trailing slash. Another host,
    /// scheme, port or path is a token meant for somewhere else, and a query, a fragment or
    /// credentials - none of which a resource identifier may carry (RFC 8707 section 2) - are
    /// refused, checked on the raw string since the parser drops an empty `?` or `#`.
    pub fn is_this_resource(&self, value: &str) -> bool {
        if value.contains('?') || value.contains('#') {
            return false;
        }
        let (Ok(candidate), Ok(expected)) = (Url::parse(value), Url::parse(&self.resource()))
        else {
            return false;
        };
        let without_trailing_slash =
            |path: &str| path.strip_suffix('/').unwrap_or(path).to_string();
        candidate.username().is_empty()
            && candidate.password().is_none()
            && candidate.origin() == expected.origin()
            && without_trailing_slash(candidate.path()) == without_trailing_slash(expected.path())
    }

    /// Canonical protected resource metadata URL referenced in `WWW-Authenticate`.
    pub fn protected_resource_metadata_url(&self) -> String {
        format!("{}{PROTECTED_RESOURCE_WELL_KNOWN_SUFFIX}", self.issuer())
    }

    /// Authorization endpoint URL.
    pub fn authorization_endpoint(&self) -> String {
        format!("{}/oauth/authorize", self.issuer())
    }

    /// Token endpoint URL.
    pub fn token_endpoint(&self) -> String {
        format!("{}/oauth/token", self.issuer())
    }

    /// Dynamic Client Registration endpoint URL.
    pub fn registration_endpoint(&self) -> String {
        format!("{}/oauth/register", self.issuer())
    }

    /// Token revocation endpoint URL.
    pub fn revocation_endpoint(&self) -> String {
        format!("{}/oauth/revoke", self.issuer())
    }

    /// The consent page the authorization endpoint sends the browser to
    /// (`McpOAuthConfig.getConsentPageUrl`).
    pub fn consent_page_url(&self) -> String {
        format!("{}://{}/accounts/mcp-authorize", self.protocol, self.host)
    }

    /// Builds RFC 9728 Protected Resource Metadata document.
    pub fn protected_resource_metadata(&self) -> Value {
        json!({
            "resource": self.resource(),
            "authorization_servers": [self.issuer()],
            "scopes_supported": ["mcp:read", "mcp:write"],
            "bearer_methods_supported": ["header"],
            "resource_name": "OneUptime MCP Server",
            "resource_documentation": self.documentation_url,
        })
    }

    /// Builds RFC 8414 Authorization Server Metadata document.
    pub fn authorization_server_metadata(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("issuer".to_string(), json!(self.issuer()));
        obj.insert(
            "authorization_endpoint".to_string(),
            json!(self.authorization_endpoint()),
        );
        obj.insert("token_endpoint".to_string(), json!(self.token_endpoint()));
        obj.insert(
            "registration_endpoint".to_string(),
            json!(self.registration_endpoint()),
        );
        obj.insert(
            "revocation_endpoint".to_string(),
            json!(self.revocation_endpoint()),
        );
        obj.insert(
            "scopes_supported".to_string(),
            json!(["mcp:read", "mcp:write", "offline_access"]),
        );
        obj.insert("response_types_supported".to_string(), json!(["code"]));
        obj.insert("response_modes_supported".to_string(), json!(["query"]));
        obj.insert(
            "grant_types_supported".to_string(),
            json!(["authorization_code", "refresh_token"]),
        );
        obj.insert(
            "token_endpoint_auth_methods_supported".to_string(),
            json!(["none", "client_secret_post", "client_secret_basic"]),
        );
        obj.insert(
            "revocation_endpoint_auth_methods_supported".to_string(),
            json!(["none", "client_secret_post", "client_secret_basic"]),
        );
        obj.insert(
            "code_challenge_methods_supported".to_string(),
            json!(["S256"]),
        );
        obj.insert(
            "authorization_response_iss_parameter_supported".to_string(),
            json!(true),
        );
        obj.insert(
            "service_documentation".to_string(),
            json!(self.documentation_url),
        );
        if self.cimd_enabled {
            obj.insert(
                "client_id_metadata_document_supported".to_string(),
                json!(true),
            );
        }
        Value::Object(obj)
    }
}

// ============================================================================
// 3. Scopes, Secrets, PKCE S256 & Bearer Challenges
// ============================================================================

/// OAuth 2.1 scopes issued by OneUptime MCP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum McpOAuthScope {
    /// Read-only access to MCP tools (`mcp:read`).
    #[serde(rename = "mcp:read")]
    Read,
    /// Read and write access (`mcp:write`, implies `mcp:read`).
    #[serde(rename = "mcp:write")]
    Write,
    /// OpenID Connect offline access compatibility scope (`offline_access`).
    #[serde(rename = "offline_access")]
    OfflineAccess,
}

impl McpOAuthScope {
    /// Wire string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "mcp:read",
            Self::Write => "mcp:write",
            Self::OfflineAccess => "offline_access",
        }
    }

    /// Parses a single scope token.
    pub fn parse(token: &str) -> Option<Self> {
        match token {
            "mcp:read" => Some(Self::Read),
            "mcp:write" => Some(Self::Write),
            "offline_access" => Some(Self::OfflineAccess),
            _ => None,
        }
    }

    /// Parses a space-delimited scope string into `(canonical_scopes, unknown_tokens)`.
    pub fn parse_list(raw: &str) -> (Vec<Self>, Vec<String>) {
        let mut seen = HashSet::new();
        let mut unknown = Vec::new();
        for tok in raw.split_whitespace() {
            if let Some(s) = Self::parse(tok) {
                seen.insert(s);
            } else {
                unknown.push(tok.to_string());
            }
        }
        let mut ordered = Vec::new();
        for candidate in [Self::Read, Self::Write, Self::OfflineAccess] {
            if seen.contains(&candidate) {
                ordered.push(candidate);
            }
        }
        (ordered, unknown)
    }

    /// Formats scopes in canonical order.
    pub fn format_list(scopes: &[Self]) -> String {
        let set: HashSet<Self> = scopes.iter().copied().collect();
        [Self::Read, Self::Write, Self::OfflineAccess]
            .into_iter()
            .filter(|s| set.contains(s))
            .map(Self::as_str)
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Returns `true` if `scopes` authorizes write tools.
    pub fn grants_write(scopes: &[Self]) -> bool {
        scopes.contains(&Self::Write)
    }

    /// Returns `true` if `scopes` authorizes read tools (`mcp:write` implies `mcp:read`).
    pub fn grants_read(scopes: &[Self]) -> bool {
        scopes.contains(&Self::Read) || scopes.contains(&Self::Write)
    }

    /// Whether every space-separated token of `value` is syntactically a scope token
    /// (RFC 6749 section 3.3: `1*( %x21 / %x23-5B / %x5D-7E )`), as `isWellFormed` checks.
    pub fn is_well_formed(value: &str) -> bool {
        value.split(' ').all(|token| {
            !token.is_empty()
                && token
                    .bytes()
                    .all(|b| matches!(b, 0x21 | 0x23..=0x5B | 0x5D..=0x7E))
        })
    }

    /// Whether `granted` covers everything in `required`, write implying read (`satisfies`).
    pub fn satisfies(granted: &[Self], required: &[Self]) -> bool {
        required.iter().all(|scope| match scope {
            Self::Read => Self::grants_read(granted),
            other => granted.contains(other),
        })
    }
}

/// Token kind minted by `McpOAuthSecret`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum McpOAuthTokenType {
    /// Single-use authorization code (`oumcp_ac_`).
    AuthorizationCode,
    /// Short-lived access token (`oumcp_at_`).
    AccessToken,
    /// Rotating refresh token (`oumcp_rt_`).
    RefreshToken,
}

impl McpOAuthTokenType {
    /// Returns the exact typed prefix (`oumcp_ac_`, `oumcp_at_`, `oumcp_rt_`).
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::AuthorizationCode => MCP_AUTH_CODE_PREFIX,
            Self::AccessToken => MCP_ACCESS_TOKEN_PREFIX,
            Self::RefreshToken => MCP_REFRESH_TOKEN_PREFIX,
        }
    }

    /// Returns Node's `"McpOAuthToken"."tokenType"` column value.
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::AuthorizationCode => "authorization_code",
            Self::AccessToken => "access_token",
            Self::RefreshToken => "refresh_token",
        }
    }

    /// Parses Node's `"McpOAuthToken"."tokenType"` column value.
    pub fn parse_db_str(raw: &str) -> Option<Self> {
        match raw.trim() {
            "authorization_code" => Some(Self::AuthorizationCode),
            "access_token" => Some(Self::AccessToken),
            "refresh_token" => Some(Self::RefreshToken),
            _ => None,
        }
    }
}

/// Generates, validates, hashes, and constant-time compares MCP OAuth secrets.
#[derive(Debug, Default)]
pub struct McpOAuthSecret;

impl McpOAuthSecret {
    /// Mints a 256-bit CSPRNG secret (`<prefix><43 base64url chars>`).
    pub fn mint(token_type: McpOAuthTokenType) -> String {
        format!("{}{}", token_type.prefix(), Self::random_body())
    }

    /// Mints a confidential client secret (`oumcp_cs_<43 base64url chars>`).
    pub fn mint_client_secret() -> String {
        format!("{MCP_CLIENT_SECRET_PREFIX}{}", Self::random_body())
    }

    /// Unkeyed SHA-256 lowercase hex digest (64 chars) stored in the database.
    pub fn hash(secret: &str) -> String {
        hex::encode(Sha256::digest(secret.as_bytes()))
    }

    /// Constant-time comparison of two SHA-256 hex digests.
    pub fn is_hash_equal(a: &str, b: &str) -> bool {
        if a.len() != b.len() {
            return false;
        }
        bool::from(a.as_bytes().ct_eq(b.as_bytes()))
    }

    /// Validates that `secret` has exact prefix + 43 base64url chars for `token_type`.
    pub fn is_valid_shape(secret: &str, token_type: McpOAuthTokenType) -> bool {
        secret
            .strip_prefix(token_type.prefix())
            .is_some_and(is_43_base64url)
    }

    /// Validates that `secret` has exact `oumcp_cs_` prefix + 43 base64url chars.
    pub fn is_valid_client_secret_shape(secret: &str) -> bool {
        secret
            .strip_prefix(MCP_CLIENT_SECRET_PREFIX)
            .is_some_and(is_43_base64url)
    }

    /// Returns `true` when `value` starts with `oumcp_at_`.
    pub fn looks_like_access_token(value: &str) -> bool {
        value.starts_with(MCP_ACCESS_TOKEN_PREFIX)
    }

    /// Returns `true` when `value` starts with `oumcp_` (any issued MCP secret).
    pub fn looks_like_issued_secret(value: &str) -> bool {
        value.starts_with(MCP_SECRET_NAMESPACE)
    }

    fn random_body() -> String {
        let mut bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        URL_SAFE_NO_PAD.encode(bytes)
    }
}

fn is_43_base64url(s: &str) -> bool {
    s.len() == 43
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Mandatory PKCE `S256` verifier/challenge checker (RFC 7636; `plain` is strictly refused).
#[derive(Debug, Default)]
pub struct Pkce;

impl Pkce {
    /// Required PKCE method (`"S256"`).
    pub const METHOD_S256: &'static str = "S256";

    /// Returns `true` iff `challenge` is a 43-char base64url string.
    pub fn is_valid_code_challenge(challenge: &str) -> bool {
        is_43_base64url(challenge)
    }

    /// Returns `true` iff `verifier` is `43..=128` chars from RFC 7636 `[A-Za-z0-9\-._~]`.
    pub fn is_valid_code_verifier(verifier: &str) -> bool {
        (43..=128).contains(&verifier.len())
            && verifier
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
    }

    /// Computes `base64url(SHA-256(verifier))`.
    pub fn compute_challenge(verifier: &str) -> String {
        URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
    }

    /// Verifies `verifier` against `challenge` in constant time.
    pub fn verify(verifier: &str, challenge: &str) -> bool {
        if !Self::is_valid_code_verifier(verifier) || !Self::is_valid_code_challenge(challenge) {
            return false;
        }
        let actual = Self::compute_challenge(verifier);
        actual.len() == challenge.len() && bool::from(actual.as_bytes().ct_eq(challenge.as_bytes()))
    }
}

/// RFC 6750 / RFC 9728 `WWW-Authenticate` Bearer challenge payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BearerChallenge {
    /// HTTP status code (`401` or `403`).
    pub status: StatusCode,
    /// Full `WWW-Authenticate` header value.
    pub header_value: String,
    /// OAuth error code (`invalid_token` or `insufficient_scope`).
    pub error: &'static str,
    /// Human-readable error description.
    pub error_description: String,
}

/// Why a presented access token did not authenticate (`AccessTokenAuthenticator.authenticate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessTokenRefusal {
    /// The token is no good, or whoever it was issued to may no longer use MCP: the client is
    /// challenged to authorize again.
    Challenged(BearerChallenge),
    /// Whether its holder may still use MCP could not be looked up (`LiveAccessChecker` failed,
    /// with this reason). Node does not catch the lookup's exception: the request fails, and
    /// the App answers it as a failure it cannot explain.
    LookupFailed(String),
}

impl From<BearerChallenge> for AccessTokenRefusal {
    fn from(challenge: BearerChallenge) -> Self {
        Self::Challenged(challenge)
    }
}

impl BearerChallenge {
    /// Builds a `401 invalid_token` challenge pointing to protected resource metadata.
    pub fn unauthorized(cfg: &McpOAuthConfig, description: impl Into<String>) -> Self {
        Self::build(
            cfg,
            StatusCode::UNAUTHORIZED,
            "invalid_token",
            description.into(),
        )
    }

    /// Builds a `403 insufficient_scope` challenge asking for `mcp:read mcp:write`.
    pub fn insufficient_scope(cfg: &McpOAuthConfig, description: impl Into<String>) -> Self {
        Self::build(
            cfg,
            StatusCode::FORBIDDEN,
            "insufficient_scope",
            description.into(),
        )
    }

    fn build(
        cfg: &McpOAuthConfig,
        status: StatusCode,
        error: &'static str,
        description: String,
    ) -> Self {
        // `BearerChallengeBuilder.quote`: anything but printable ASCII other than `"` and `\`
        // becomes `'` - one per UTF-16 unit, as the JavaScript pattern replaces them.
        let quoted_desc: String = description
            .chars()
            .flat_map(|c| {
                let keep = matches!(c, ' '..='~') && c != '"' && c != '\\';
                let replaced = if keep { 0 } else { c.len_utf16() };
                std::iter::repeat_n('\'', replaced).chain(keep.then_some(c))
            })
            .collect();
        let meta = cfg.protected_resource_metadata_url();
        let header_value = format!(
            "Bearer error=\"{error}\", resource_metadata=\"{meta}\", scope=\"mcp:read mcp:write\", error_description=\"{quoted_desc}\""
        );
        Self {
            status,
            header_value,
            error,
            error_description: description,
        }
    }
}

// ============================================================================
// 4. OAuth Errors, Client Auth Methods & Redirect URI Validation
// ============================================================================

/// OAuth 2.1 error returned by authorization, token, registration, consent, or revocation routes.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("{code}: {description}")]
pub struct OAuthError {
    /// HTTP status code.
    pub status: StatusCode,
    /// OAuth 2.1 error identifier (`invalid_request`, `invalid_client`, `invalid_grant`, etc.).
    pub code: &'static str,
    /// Human-readable explanation.
    pub description: String,
    /// `WWW-Authenticate` value to answer with: a failed attempt to authenticate in the
    /// `Authorization` header names the scheme the client used (RFC 6749 section 5.2).
    pub challenge: Option<String>,
}

impl OAuthError {
    /// Creates an `OAuthError`.
    pub fn new(status: StatusCode, code: &'static str, description: impl Into<String>) -> Self {
        Self {
            status,
            code,
            description: description.into(),
            challenge: None,
        }
    }

    /// The same error, answered with `WWW-Authenticate: <challenge>`.
    pub fn with_challenge(mut self, challenge: impl Into<String>) -> Self {
        self.challenge = Some(challenge.into());
        self
    }

    /// Serializes as RFC 6749 error JSON.
    pub fn to_json(&self) -> Value {
        json!({
            "error": self.code,
            "error_description": self.description
        })
    }
}

/// Supported OAuth 2.1 token endpoint client authentication methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientAuthMethod {
    /// Public client (PKCE only, no client secret).
    #[serde(rename = "none")]
    None,
    /// Confidential client sending `client_secret` in POST form/JSON body.
    #[serde(rename = "client_secret_post")]
    ClientSecretPost,
    /// Confidential client sending HTTP Basic auth (`Authorization: Basic ...`).
    #[serde(rename = "client_secret_basic")]
    ClientSecretBasic,
}

impl ClientAuthMethod {
    /// Returns Node's `"McpOAuthClient"."tokenEndpointAuthMethod"` column value.
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ClientSecretPost => "client_secret_post",
            Self::ClientSecretBasic => "client_secret_basic",
        }
    }

    /// Parses Node's `"McpOAuthClient"."tokenEndpointAuthMethod"` column value.
    pub fn parse_db_str(raw: &str) -> Option<Self> {
        match raw.trim() {
            "none" => Some(Self::None),
            "client_secret_post" => Some(Self::ClientSecretPost),
            "client_secret_basic" => Some(Self::ClientSecretBasic),
            _ => None,
        }
    }
}

/// The longest redirect URI a client may register (`MAX_REDIRECT_URI_LENGTH`).
pub const MAX_REDIRECT_URI_LENGTH: usize = 1024;
/// More redirect URIs than any real client registers, few enough that an anonymous
/// registration cannot park a large document (`MAX_REDIRECT_URIS`).
pub const MAX_REDIRECT_URIS: usize = 10;
/// A client name is cut to this many characters (`MAX_CLIENT_NAME_LENGTH`).
pub const MAX_CLIENT_NAME_LENGTH: usize = 100;
/// A `client_uri` longer than this is dropped (`MAX_CLIENT_URI_LENGTH`).
pub const MAX_CLIENT_URI_LENGTH: usize = 500;
/// The name of a client that gave none usable (`DEFAULT_CLIENT_NAME`).
pub const DEFAULT_CLIENT_NAME: &str = "MCP Client";

/// The three spellings of "this machine" a native client may use (RFC 8252 section 7.3, plus
/// `localhost`, which real clients declare).
const LOOPBACK_HOSTNAMES: [&str; 3] = ["localhost", "127.0.0.1", "[::1]"];

/// Schemes that are never a place to send a browser carrying a code (`FORBIDDEN_SCHEMES` in
/// `RedirectUri.ts`): they run or render something in the page that navigates to them, or name
/// a local resource or a non-web transport.
const FORBIDDEN_REDIRECT_SCHEMES: [&str; 17] = [
    "javascript",
    "data",
    "vbscript",
    "blob",
    "about",
    "view-source",
    "file",
    "filesystem",
    "jar",
    "resource",
    "chrome",
    "ftp",
    "ws",
    "wss",
    "mailto",
    "tel",
    "sms",
];

/// Printable ASCII and no spaces: the URL parser forgives whitespace that would let two
/// different strings name one URI.
fn is_printable_ascii(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| (0x21..=0x7E).contains(&b))
}

/// The length JavaScript gives a string (UTF-16 code units).
fn js_length(value: &str) -> usize {
    value.chars().map(char::len_utf16).sum()
}

/// Why `value` may not be registered as a redirect URI, or `None` when it may
/// (`RedirectUri.getRegistrationProblem`).
///
/// `https` anywhere; `http` to this machine only (plain http elsewhere would put the code on
/// the wire in the clear); or a private scheme (`cursor://...`, `com.example.app:/callback`), how
/// a desktop or mobile app has the browser hand back to it (RFC 8252 section 7.1). Never a
/// fragment, never credentials, never a scheme that runs something in the page. The URL parser
/// refuses an http(s) URL without a host, so there is no hostless one left to refuse.
pub fn redirect_uri_problem(value: &str) -> Option<String> {
    if value.is_empty() {
        return Some("A redirect URI must be a non-empty string.".to_string());
    }
    if js_length(value) > MAX_REDIRECT_URI_LENGTH {
        return Some(format!(
            "A redirect URI cannot be longer than {MAX_REDIRECT_URI_LENGTH} characters."
        ));
    }
    if !is_printable_ascii(value) {
        return Some(
            "A redirect URI must contain only printable ASCII characters and no spaces."
                .to_string(),
        );
    }
    if value.contains('#') {
        return Some("A redirect URI must not contain a fragment.".to_string());
    }
    let Ok(parsed) = Url::parse(value) else {
        return Some("A redirect URI must be an absolute URI.".to_string());
    };
    let scheme = parsed.scheme();
    if FORBIDDEN_REDIRECT_SCHEMES.contains(&scheme) {
        return Some(format!("A redirect URI cannot use the {scheme}: scheme."));
    }
    if scheme == "https" || scheme == "http" {
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Some("A redirect URI must not contain credentials.".to_string());
        }
        if scheme == "http" && !is_loopback_url(&parsed) {
            return Some("A redirect URI must use https, unless it points at this machine (localhost, 127.0.0.1 or [::1]).".to_string());
        }
    }
    None
}

/// An http(s) URL pointing at the machine the browser runs on (`RedirectUri.isLoopbackUrl`).
fn is_loopback_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && LOOPBACK_HOSTNAMES.contains(&url.host_str().unwrap_or_default())
}

/// Whether a redirect URI points back at the machine the browser is running on
/// (`RedirectUri.isLoopback`).
pub fn is_loopback_redirect_uri(value: &str) -> bool {
    Url::parse(value).is_ok_and(|url| is_loopback_url(&url))
}

/// Whether the redirect URI on a request is one the client registered (`RedirectUri.matches`).
///
/// An exact match, with the one exception RFC 8252 section 7.3 requires: a loopback URI matches
/// on any port, because a native client is given its port when it starts listening. Only the
/// port is relaxed - scheme, host, path and query still agree, `localhost` does not match
/// `127.0.0.1`, and the request may not carry credentials or a fragment.
pub fn redirect_uri_matches(requested: &str, registered: &str) -> bool {
    if requested == registered {
        return true;
    }
    if !is_printable_ascii(requested) || requested.contains('#') {
        return false;
    }
    let (Ok(requested), Ok(registered)) = (Url::parse(requested), Url::parse(registered)) else {
        return false;
    };
    let search = |url: &Url| url.query().filter(|q| !q.is_empty()).map(str::to_string);
    is_loopback_url(&requested)
        && is_loopback_url(&registered)
        && requested.scheme() == registered.scheme()
        && requested.host_str() == registered.host_str()
        && requested.path() == registered.path()
        && search(&requested) == search(&registered)
        && requested.username().is_empty()
        && requested.password().is_none()
}

/// Validates a redirect URI for registration: the URI itself, or `invalid_redirect_uri`
/// saying why not.
pub fn validate_redirect_uri(uri: &str) -> Result<String, OAuthError> {
    match redirect_uri_problem(uri) {
        None => Ok(uri.to_string()),
        Some(problem) => Err(OAuthError::new(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            problem,
        )),
    }
}

/// What a client says about itself, and what of that is believed (`ClientMetadata.ts`). The
/// same few fields arrive in a registration request (RFC 7591) or a Client ID Metadata Document,
/// and everything else is dropped rather than kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientMetadata {
    /// Display name, cleaned for showing to a person.
    pub client_name: String,
    /// The client's home page: an https address, or nothing.
    pub client_uri: Option<String>,
    /// Checked, de-duplicated redirect URIs.
    pub redirect_uris: Vec<String>,
    /// How the client authenticates at the token endpoint.
    pub token_endpoint_auth_method: ClientAuthMethod,
}

impl ClientMetadata {
    /// A registration request body (RFC 7591 section 2). An omitted
    /// `token_endpoint_auth_method` means `client_secret_basic`, as the RFC says, so such a
    /// client is issued a secret; clients that cannot keep one say `none`.
    pub fn parse_registration_request(body: &Value) -> Result<Self, OAuthError> {
        let metadata = as_metadata_object(body)?;
        let (client_name, client_uri) = parse_descriptive_fields(metadata)?;
        Ok(Self {
            client_name,
            client_uri,
            redirect_uris: parse_redirect_uris(metadata)?,
            token_endpoint_auth_method: parse_auth_method(
                metadata.get("token_endpoint_auth_method"),
                ClientAuthMethod::ClientSecretBasic,
            )?,
        })
    }

    /// A Client ID Metadata Document fetched from `client_id`. It must name that URL as its own
    /// client id (so one site cannot serve another's document and borrow its name), and the
    /// client is public by construction: a document that does not let it authenticate with
    /// `none`, or that holds a secret, is refused.
    pub fn parse_metadata_document(client_id: &str, document: &Value) -> Result<Self, OAuthError> {
        let metadata = as_metadata_object(document)?;
        if metadata.get("client_id").and_then(Value::as_str) != Some(client_id) {
            return Err(invalid_client_metadata(
                "The client metadata document's client_id does not match the URL it was fetched from.",
            ));
        }
        if metadata.contains_key("client_secret")
            || metadata.contains_key("client_secret_expires_at")
        {
            return Err(invalid_client_metadata(
                "A client metadata document must not contain a client secret.",
            ));
        }
        let token_endpoint_auth_method = parse_metadata_document_auth_method(metadata)?;
        let (client_name, client_uri) = parse_descriptive_fields(metadata)?;
        Ok(Self {
            client_name,
            client_uri,
            redirect_uris: parse_redirect_uris(metadata)?,
            token_endpoint_auth_method,
        })
    }
}

fn invalid_client_metadata(description: impl Into<String>) -> OAuthError {
    OAuthError::new(
        StatusCode::BAD_REQUEST,
        "invalid_client_metadata",
        description,
    )
}

fn as_metadata_object(value: &Value) -> Result<&Map<String, Value>, OAuthError> {
    value
        .as_object()
        .ok_or_else(|| invalid_client_metadata("Client metadata must be a JSON object."))
}

/// A document may list every method the client can use in
/// `token_endpoint_auth_methods_supported`; one with `none` in it is enough whatever the single
/// field prefers (ChatGPT's document prefers `private_key_jwt` and lists both).
fn parse_metadata_document_auth_method(
    metadata: &Map<String, Value>,
) -> Result<ClientAuthMethod, OAuthError> {
    let supports_none = metadata
        .get("token_endpoint_auth_methods_supported")
        .and_then(Value::as_array)
        .is_some_and(|methods| methods.iter().any(|m| m.as_str() == Some("none")));
    if supports_none {
        return Ok(ClientAuthMethod::None);
    }
    match parse_auth_method(
        metadata.get("token_endpoint_auth_method"),
        ClientAuthMethod::None,
    )? {
        ClientAuthMethod::None => Ok(ClientAuthMethod::None),
        _ => Err(invalid_client_metadata(
            "A client identified by a metadata document must use token_endpoint_auth_method \"none\".",
        )),
    }
}

fn parse_auth_method(
    value: Option<&Value>,
    default: ClientAuthMethod,
) -> Result<ClientAuthMethod, OAuthError> {
    match value {
        None | Some(Value::Null) => Ok(default),
        Some(value) => serde_json::from_value(value.clone()).map_err(|_| {
            invalid_client_metadata(
                "token_endpoint_auth_method must be one of: none, client_secret_post, client_secret_basic.",
            )
        }),
    }
}

fn parse_redirect_uris(metadata: &Map<String, Value>) -> Result<Vec<String>, OAuthError> {
    let invalid = |description: String| {
        OAuthError::new(StatusCode::BAD_REQUEST, "invalid_redirect_uri", description)
    };
    let listed = metadata
        .get("redirect_uris")
        .and_then(Value::as_array)
        .filter(|uris| !uris.is_empty())
        .ok_or_else(|| {
            invalid(
                "redirect_uris is required and must list at least one redirect URI.".to_string(),
            )
        })?;
    if listed.len() > MAX_REDIRECT_URIS {
        return Err(invalid(format!(
            "A client can register at most {MAX_REDIRECT_URIS} redirect URIs."
        )));
    }
    let mut parsed: Vec<String> = Vec::with_capacity(listed.len());
    for uri in listed {
        let uri = uri.as_str().unwrap_or_default();
        if let Some(problem) = redirect_uri_problem(uri) {
            return Err(invalid(problem));
        }
        if !parsed.iter().any(|known| known == uri) {
            parsed.push(uri.to_string());
        }
    }
    Ok(parsed)
}

/// The fields that only describe the client, after the two that say which flow it wants: this
/// server offers the authorization code flow and nothing else.
fn parse_descriptive_fields(
    metadata: &Map<String, Value>,
) -> Result<(String, Option<String>), OAuthError> {
    if !lists_if_present(metadata.get("grant_types"), "authorization_code") {
        return Err(invalid_client_metadata(
            "grant_types must include \"authorization_code\"; it is the only flow this server offers.",
        ));
    }
    if !lists_if_present(metadata.get("response_types"), "code") {
        return Err(invalid_client_metadata(
            "response_types must include \"code\"; it is the only response type this server offers.",
        ));
    }
    Ok((
        parse_client_name(metadata.get("client_name")),
        metadata
            .get("client_uri")
            .and_then(Value::as_str)
            .and_then(parse_client_uri),
    ))
}

/// Absent, or an array holding `wanted` (a `null` is not absent: Node refuses it too).
fn lists_if_present(value: Option<&Value>, wanted: &str) -> bool {
    value.is_none_or(|value| {
        value
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(wanted)))
    })
}

/// The name is shown to a person deciding whether to trust the client, so it is cleaned for
/// display: control and formatting characters (which can reorder or hide text) become spaces,
/// runs of whitespace collapse, and it is cut to 100 characters. An unusable name becomes a
/// generic one rather than an error.
fn parse_client_name(value: Option<&Value>) -> String {
    let Some(name) = value.and_then(Value::as_str) else {
        return DEFAULT_CLIENT_NAME.to_string();
    };
    let cleaned = name
        .chars()
        .map(|c| if is_displayable(c) { c } else { ' ' })
        .collect::<String>();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated = collapsed
        .chars()
        .take(MAX_CLIENT_NAME_LENGTH)
        .collect::<String>();
    match truncated.trim() {
        "" => DEFAULT_CLIENT_NAME.to_string(),
        name => name.to_string(),
    }
}

/// Whether a character may appear in a name shown to a person: no C0 or C1 controls, and none
/// of the zero-width or bidirectional formatting characters.
fn is_displayable(c: char) -> bool {
    !matches!(
        u32::from(c),
        0x00..=0x1F | 0x7F..=0x9F | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFEFF
    )
}

/// Kept only when it is an https address of reasonable length, without credentials; anything
/// else is dropped silently - it is a courtesy link, not worth refusing a registration over.
fn parse_client_uri(value: &str) -> Option<String> {
    if js_length(value) > MAX_CLIENT_URI_LENGTH {
        return None;
    }
    let parsed = Url::parse(value).ok()?;
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    // Normalising can lengthen it (punycode), so the cap is applied again.
    let normalized = parsed.to_string();
    (js_length(&normalized) <= MAX_CLIENT_URI_LENGTH).then_some(normalized)
}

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
    allow_http_for_tests: bool,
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
/// authorization-server endpoints, and `POST /mcp`, which is counted per address and per
/// presented credential.
pub use ou_security::McpOAuthRateLimitBucket as McpRateLimitBucket;

/// Node's `McpOAuthRateLimit`: one fixed-window counter per bucket for the client's address -
/// and, for an IPv6 client, one for its `/64` as well, with room for ten addresses, since one host
/// can send from every address of its `/64` - plus, on `POST /mcp`, one for the presented
/// credential. An IPv6 address that only carries an IPv4 one (IPv4-mapped, NAT64, 6to4, Teredo)
/// is counted as that IPv4 address.
///
/// Counted by ou-security's `count_client_request` (Node's `ClientRateLimitCounter`) in a
/// `RateLimitStore`, whose increments are atomic, under Node's keys
/// (`mcpoauth:rl:<bucket>:<client>:<window>`), each kept for two windows from the write that made
/// it. The budgets are ou-security's (`McpOAuthRateLimit::bucket_limits`), and the
/// `MCP_REQUEST_RATE_LIMIT_*` settings are read as Node reads them.
#[derive(Debug)]
pub struct McpRateLimiter {
    store: Arc<dyn RateLimitStore>,
    budgets: McpOAuthRateLimit,
    overrides: RwLock<HashMap<McpRateLimitBucket, u64>>,
}

impl McpRateLimiter {
    /// Counts in `cache`, one increment at a time within this process. Replicas that share one
    /// cache need its lock as well, to count as one: give them `with_store` and a
    /// `CacheRateLimitStore::new`.
    pub fn new(cache: Arc<dyn CacheBackend>) -> Self {
        Self::with_store(
            Arc::new(CacheRateLimitStore::from_cache(cache)),
            McpOAuthRateLimitConfig::default(),
        )
    }

    /// Counts in `store`, with `config`'s window and limits for `POST /mcp`.
    pub fn with_store(store: Arc<dyn RateLimitStore>, config: McpOAuthRateLimitConfig) -> Self {
        Self {
            budgets: McpOAuthRateLimit::new(Arc::clone(&store), config),
            store,
            overrides: RwLock::new(HashMap::new()),
        }
    }

    /// Overrides the per-address limit of `bucket`, so a test can reach it in a few requests.
    /// Node's budgets are fixed (only `POST /mcp`'s are settings), and so are these unless this
    /// is called.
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
        let prefix = format!("{}{}:", McpOAuthRateLimit::KEY_PREFIX, bucket.as_str());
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
#[derive(Debug, Default)]
pub struct InMemoryLiveAccessChecker {
    records: RwLock<HashMap<(String, String), LiveUserAccess>>,
}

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

// ============================================================================
// 8. Core OAuth 2.1 Server Engine (DCR, Authorize, Consent, Token, Revoke)
// ============================================================================

/// Response returned by `POST /mcp/oauth/register` (`RegistrationEndpoint.ts`): what was
/// registered, which is not always what was asked for.
#[derive(Clone, Serialize, Deserialize)]
pub struct RegisterClientResponse {
    /// Issued client ID (a UUID).
    pub client_id: String,
    /// When the client ID was issued, in Unix seconds.
    pub client_id_issued_at: i64,
    /// Client display name.
    pub client_name: String,
    /// Registered redirect URIs.
    pub redirect_uris: Vec<String>,
    /// Client auth method.
    pub token_endpoint_auth_method: ClientAuthMethod,
    /// The one flow this server offers: `authorization_code` and `refresh_token`.
    pub grant_types: Vec<String>,
    /// Always `["code"]`.
    pub response_types: Vec<String>,
    /// The client's home page, when it gave a usable one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_uri: Option<String>,
    /// Plaintext `oumcp_cs_*` client secret (returned ONCE for confidential clients).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// `0` (the secret does not expire), sent alongside a secret as RFC 7591 requires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret_expires_at: Option<i64>,
}

impl std::fmt::Debug for RegisterClientResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisterClientResponse")
            .field("client_id", &self.client_id)
            .field("client_id_issued_at", &self.client_id_issued_at)
            .field("client_name", &self.client_name)
            .field("redirect_uris", &self.redirect_uris)
            .field(
                "token_endpoint_auth_method",
                &self.token_endpoint_auth_method,
            )
            .field("grant_types", &self.grant_types)
            .field("response_types", &self.response_types)
            .field("client_uri", &self.client_uri)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("client_secret_expires_at", &self.client_secret_expires_at)
            .finish()
    }
}

/// A request's parameters as Node's OAuth endpoints read them (`OAuthHttp.getParameters`): the
/// members of a JSON or form body, or of a query. A body that is no object - a JSON array, or
/// one no parser read - has none.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OAuthParameters(Map<String, Value>);

impl OAuthParameters {
    /// The parameters in a body or query as Node holds it (`req.body`, `req.query`).
    pub fn from_value(value: Value) -> Self {
        match value {
            Value::Object(members) => Self(members),
            _ => Self::default(),
        }
    }

    /// `OAuthHttp.getString` and `AuthorizationRequest.single`: a parameter sent once, as a
    /// string that is not empty. One sent twice - which a form makes an array - or as anything
    /// else is not sent, so "which of the two was used" is never a question.
    pub fn string(&self, name: &str) -> Option<String> {
        self.0
            .get(name)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    /// A parameter as it was sent, for those whose other shapes are refused, not ignored.
    pub fn value(&self, name: &str) -> ParamValue {
        match self.0.get(name) {
            None => ParamValue::Absent,
            Some(Value::String(text)) => ParamValue::Text(text.clone()),
            Some(_) => ParamValue::NotText,
        }
    }
}

/// A parameter Node reads as it came rather than as one string or none (`readState`,
/// `readScopes`, `assertScopeNotWidened`): a value that is no string is refused.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ParamValue {
    /// Not sent.
    #[default]
    Absent,
    /// Sent once, as a string, which may be empty.
    Text(String),
    /// Sent as something else: twice or with brackets in a form, or as a JSON number, array,
    /// object or `null`.
    NotText,
}

/// Parameters for `GET|POST /mcp/oauth/authorize`. A parameter that is absent reads as empty,
/// and an empty one counts as not sent (`AuthorizationRequest.single`).
#[derive(Debug, Clone, Default)]
pub struct AuthorizeParams {
    /// Must be `"code"`.
    pub response_type: String,
    /// Registered or CIMD client ID.
    pub client_id: String,
    /// Redirect URI matching the client's registered list.
    pub redirect_uri: String,
    /// Mandatory PKCE S256 code challenge.
    pub code_challenge: String,
    /// Mandatory `"S256"` (`"plain"` rejected).
    pub code_challenge_method: String,
    /// Requested space-delimited scopes (default `"mcp:read"`).
    pub scope: ParamValue,
    /// Optional client CSRF `state`, kept even when empty.
    pub state: ParamValue,
    /// Optional RFC 8707 `resource` (must match canonical issuer when provided).
    pub resource: Option<String>,
}

impl AuthorizeParams {
    /// The authorization request in a query or form, read as `AuthorizationRequest` reads it.
    pub fn from_parameters(parameters: &OAuthParameters) -> Self {
        let single = |name: &str| parameters.string(name).unwrap_or_default();
        Self {
            response_type: single("response_type"),
            client_id: single("client_id"),
            redirect_uri: single("redirect_uri"),
            code_challenge: single("code_challenge"),
            code_challenge_method: single("code_challenge_method"),
            scope: parameters.value("scope"),
            state: parameters.value("state"),
            resource: parameters.string("resource"),
        }
    }
}

/// Parameters for `POST /mcp/oauth/token`. A parameter sent empty counts as not sent
/// (`OAuthHttp.getString`).
#[derive(Clone, Default)]
pub struct TokenEndpointParams {
    /// `"authorization_code"` or `"refresh_token"`.
    pub grant_type: String,
    /// Authorization code (`oumcp_ac_*`).
    pub code: Option<String>,
    /// Optional (OAuth 2.1); when sent, must be the `redirect_uri` the code was delivered to.
    pub redirect_uri: Option<String>,
    /// PKCE code verifier.
    pub code_verifier: Option<String>,
    /// Refresh token (`oumcp_rt_*`).
    pub refresh_token: Option<String>,
    /// Client ID (may also arrive via HTTP Basic auth).
    pub client_id: Option<String>,
    /// Client secret (may also arrive via HTTP Basic auth).
    pub client_secret: Option<String>,
    /// Optional RFC 8707 resource check.
    pub resource: Option<String>,
    /// Refresh only: the scopes wanted, which may narrow but never widen the grant's.
    pub scope: ParamValue,
}

impl std::fmt::Debug for TokenEndpointParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenEndpointParams")
            .field("grant_type", &self.grant_type)
            .field("code", &self.code.as_ref().map(|_| "[REDACTED]"))
            .field("redirect_uri", &self.redirect_uri)
            .field(
                "code_verifier",
                &self.code_verifier.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("resource", &self.resource)
            .field("scope", &self.scope)
            .finish()
    }
}

impl TokenEndpointParams {
    /// A token request's parameters, read as `TokenEndpoint` and `ClientAuthentication` read them.
    pub fn from_parameters(parameters: &OAuthParameters) -> Self {
        Self {
            grant_type: parameters.string("grant_type").unwrap_or_default(),
            code: parameters.string("code"),
            redirect_uri: parameters.string("redirect_uri"),
            code_verifier: parameters.string("code_verifier"),
            refresh_token: parameters.string("refresh_token"),
            client_id: parameters.string("client_id"),
            client_secret: parameters.string("client_secret"),
            resource: parameters.string("resource"),
            scope: parameters.value("scope"),
        }
    }
}

/// Parameters for `POST /mcp/oauth/revoke` (RFC 7009). `token_type_hint` is only a hint, and
/// both kinds of token are simply tried, so it is not read.
#[derive(Clone, Default)]
pub struct RevocationParams {
    /// The access or refresh token to revoke.
    pub token: Option<String>,
    /// Client ID (may also arrive via HTTP Basic auth).
    pub client_id: Option<String>,
    /// Client secret (may also arrive via HTTP Basic auth).
    pub client_secret: Option<String>,
}

impl std::fmt::Debug for RevocationParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RevocationParams")
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl RevocationParams {
    /// A revocation's parameters, read as `RevocationEndpoint` reads them.
    pub fn from_parameters(parameters: &OAuthParameters) -> Self {
        Self {
            token: parameters.string("token"),
            client_id: parameters.string("client_id"),
            client_secret: parameters.string("client_secret"),
        }
    }
}

/// Response returned by `POST /mcp/oauth/token`.
#[derive(Clone, Serialize, Deserialize)]
pub struct TokenEndpointResponse {
    /// Opaque access token (`oumcp_at_*`).
    pub access_token: String,
    /// Always `"Bearer"`.
    pub token_type: String,
    /// Access token lifetime in seconds (`3600`).
    pub expires_in: i64,
    /// Rotating refresh token (`oumcp_rt_*`).
    pub refresh_token: String,
    /// Canonical space-delimited granted scopes.
    pub scope: String,
}

impl std::fmt::Debug for TokenEndpointResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenEndpointResponse")
            .field("access_token", &"[REDACTED]")
            .field("token_type", &self.token_type)
            .field("expires_in", &self.expires_in)
            .field("refresh_token", &"[REDACTED]")
            .field("scope", &self.scope)
            .finish()
    }
}

/// Persisted OAuth 2.1 grant record (`"McpOAuthGrant"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthGrantRecord {
    /// Grant UUID (`_id`).
    pub grant_id: String,
    /// Client ID (`clientId` — registered client UUID or CIMD URL).
    pub client_id: String,
    /// Display name of the client (`name`).
    pub client_name: String,
    /// Acting user UUID (`userId`).
    pub user_id: String,
    /// Pinned project UUID (`projectId`).
    pub project_id: String,
    /// Granted scopes (`scope`).
    pub scopes: Vec<McpOAuthScope>,
    /// Canonical MCP resource URL (`resource`).
    pub resource: String,
    /// The SSO sign-in the member approved it under (`ssoProviderType`, `ssoProviderId`,
    /// `ssoExpiresAt`), where the project asked for one: every use is held to it.
    pub sso: Option<SsoEvidence>,
    /// True once revoked (`deletedAt IS NOT NULL`).
    pub revoked: bool,
}

/// Persisted OAuth 2.1 token record (`"McpOAuthToken"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredOAuthToken {
    /// Authorization code, access token, or refresh token.
    pub token_type: McpOAuthTokenType,
    /// Owning grant UUID (`mcpOAuthGrantId`).
    pub grant_id: String,
    /// Redirect URI bound to an authorization code (`redirectUri`).
    pub redirect_uri: Option<String>,
    /// PKCE S256 code challenge bound to an authorization code (`codeChallenge`).
    pub code_challenge: Option<String>,
    /// Expiration timestamp (`expiresAt`).
    pub expires_at: DateTime<Utc>,
    /// Atomic single-use consumption timestamp (`consumedAt`).
    pub consumed_at: Option<DateTime<Utc>>,
    /// True once revoked (`deletedAt IS NOT NULL`).
    pub revoked: bool,
}

/// Pluggable persistence backend for MCP OAuth 2.1 clients, grants, authorization codes,
/// access tokens, and rotating refresh tokens.
#[async_trait]
pub trait McpOAuthStore: Send + Sync + std::fmt::Debug {
    /// Persists a newly registered OAuth client (`"McpOAuthClient"`).
    async fn insert_client(
        &self,
        client: &RegisteredOAuthClient,
        now: DateTime<Utc>,
    ) -> Result<(), String>;

    /// Looks up a registered OAuth client by `client_id`.
    async fn find_client(&self, client_id: &str) -> Result<Option<RegisteredOAuthClient>, String>;

    /// Atomically creates a pending grant (`"McpOAuthGrant"`) and its initial authorization
    /// code (`"McpOAuthToken"`).
    async fn create_grant_with_code(
        &self,
        grant: &OAuthGrantRecord,
        code_hash: &str,
        code: &StoredOAuthToken,
        now: DateTime<Utc>,
    ) -> Result<(), String>;

    /// Looks up a live (non-revoked) token by its SHA-256 hex digest and expected type,
    /// returning both the token record and its live owning grant.
    async fn find_live_token(
        &self,
        token_hash: &str,
        token_type: McpOAuthTokenType,
    ) -> Result<Option<(StoredOAuthToken, OAuthGrantRecord)>, String>;

    /// Atomically marks an unconsumed authorization code as consumed at `now`.
    /// Returns `Ok(true)` if this caller claimed it, or `Ok(false)` if already consumed/gone.
    async fn consume_auth_code(&self, token_hash: &str, now: DateTime<Utc>)
        -> Result<bool, String>;

    /// Removes or soft-deletes an expired token that is past retention.
    async fn delete_expired_token(&self, token_hash: &str) -> Result<(), String>;

    /// Atomically verifies `grant_id` is still active, marks `claim_refresh_hash` (if any)
    /// consumed at `now` if not already consumed, and inserts the new access + refresh token pair.
    /// Returns `Ok(Some(grant))` if issued, or `Ok(None)` if the grant was revoked/missing.
    #[allow(clippy::too_many_arguments)]
    async fn issue_token_pair(
        &self,
        grant_id: &str,
        claim_refresh_hash: Option<&str>,
        access_hash: &str,
        access_expires_at: DateTime<Utc>,
        refresh_hash: &str,
        refresh_expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Option<OAuthGrantRecord>, String>;

    /// Atomically revokes `grant_id` and every token issued under it.
    async fn revoke_grant_family(&self, grant_id: &str, now: DateTime<Utc>) -> Result<(), String>;

    /// Revokes the grants `grant`'s client holds beside it for the same member and project, and
    /// every token issued under them (`McpOAuthGrantService.revokeEarlierGrantsOfClient`).
    async fn revoke_earlier_grants(
        &self,
        grant: &OAuthGrantRecord,
        now: DateTime<Utc>,
    ) -> Result<(), String>;
}

#[derive(Debug, Default)]
struct OAuthMemoryState {
    clients: HashMap<String, RegisteredOAuthClient>,
    grants: HashMap<String, OAuthGrantRecord>,
    /// Keyed strictly by unkeyed SHA-256 hex digest of the token.
    tokens_by_hash: HashMap<String, StoredOAuthToken>,
}

/// In-memory [`McpOAuthStore`] for unit tests and single-process test fixtures.
#[derive(Debug, Default)]
pub struct InMemoryMcpOAuthStore {
    inner: RwLock<OAuthMemoryState>,
}

impl InMemoryMcpOAuthStore {
    /// Creates an empty in-memory OAuth store.
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl McpOAuthStore for InMemoryMcpOAuthStore {
    async fn insert_client(
        &self,
        client: &RegisteredOAuthClient,
        _now: DateTime<Utc>,
    ) -> Result<(), String> {
        self.inner
            .write()
            .clients
            .insert(client.client_id.clone(), client.clone());
        Ok(())
    }

    async fn find_client(&self, client_id: &str) -> Result<Option<RegisteredOAuthClient>, String> {
        Ok(self.inner.read().clients.get(client_id).cloned())
    }

    async fn create_grant_with_code(
        &self,
        grant: &OAuthGrantRecord,
        code_hash: &str,
        code: &StoredOAuthToken,
        _now: DateTime<Utc>,
    ) -> Result<(), String> {
        let mut store = self.inner.write();
        store.grants.insert(grant.grant_id.clone(), grant.clone());
        store
            .tokens_by_hash
            .insert(code_hash.to_owned(), code.clone());
        Ok(())
    }

    async fn find_live_token(
        &self,
        token_hash: &str,
        token_type: McpOAuthTokenType,
    ) -> Result<Option<(StoredOAuthToken, OAuthGrantRecord)>, String> {
        let store = self.inner.read();
        let Some(token) = store
            .tokens_by_hash
            .get(token_hash)
            .filter(|t| t.token_type == token_type && !t.revoked)
            .cloned()
        else {
            return Ok(None);
        };
        let Some(grant) = store
            .grants
            .get(&token.grant_id)
            .filter(|g| !g.revoked)
            .cloned()
        else {
            return Ok(None);
        };
        Ok(Some((token, grant)))
    }

    async fn consume_auth_code(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let mut store = self.inner.write();
        let Some(token) = store.tokens_by_hash.get_mut(token_hash) else {
            return Ok(false);
        };
        if token.revoked
            || token.token_type != McpOAuthTokenType::AuthorizationCode
            || token.consumed_at.is_some()
        {
            return Ok(false);
        }
        token.consumed_at = Some(now);
        Ok(true)
    }

    async fn delete_expired_token(&self, token_hash: &str) -> Result<(), String> {
        self.inner.write().tokens_by_hash.remove(token_hash);
        Ok(())
    }

    async fn issue_token_pair(
        &self,
        grant_id: &str,
        claim_refresh_hash: Option<&str>,
        access_hash: &str,
        access_expires_at: DateTime<Utc>,
        refresh_hash: &str,
        refresh_expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Option<OAuthGrantRecord>, String> {
        let mut store = self.inner.write();
        let Some(grant) = store.grants.get(grant_id).filter(|g| !g.revoked).cloned() else {
            return Ok(None);
        };
        if let Some(token) = claim_refresh_hash.and_then(|hash| store.tokens_by_hash.get_mut(hash))
        {
            token.consumed_at.get_or_insert(now);
        }
        store.tokens_by_hash.insert(
            access_hash.to_owned(),
            StoredOAuthToken {
                token_type: McpOAuthTokenType::AccessToken,
                grant_id: grant.grant_id.clone(),
                redirect_uri: None,
                code_challenge: None,
                expires_at: access_expires_at,
                consumed_at: None,
                revoked: false,
            },
        );
        store.tokens_by_hash.insert(
            refresh_hash.to_owned(),
            StoredOAuthToken {
                token_type: McpOAuthTokenType::RefreshToken,
                grant_id: grant.grant_id.clone(),
                redirect_uri: None,
                code_challenge: None,
                expires_at: refresh_expires_at,
                consumed_at: None,
                revoked: false,
            },
        );
        Ok(Some(grant))
    }

    async fn revoke_grant_family(&self, grant_id: &str, _now: DateTime<Utc>) -> Result<(), String> {
        let mut store = self.inner.write();
        store
            .grants
            .entry(grant_id.to_owned())
            .and_modify(|grant| grant.revoked = true);
        for tok in store.tokens_by_hash.values_mut() {
            if tok.grant_id == grant_id {
                tok.revoked = true;
            }
        }
        Ok(())
    }

    async fn revoke_earlier_grants(
        &self,
        grant: &OAuthGrantRecord,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let earlier: Vec<String> = self
            .inner
            .read()
            .grants
            .values()
            .filter(|held| {
                held.grant_id != grant.grant_id
                    && held.user_id == grant.user_id
                    && held.project_id == grant.project_id
                    && held.client_id == grant.client_id
            })
            .map(|held| held.grant_id.clone())
            .collect();
        for grant_id in earlier {
            self.revoke_grant_family(&grant_id, now).await?;
        }
        Ok(())
    }
}

/// Complete MCP OAuth 2.1 authorization engine.
pub struct McpOAuthServer {
    /// Canonical server OAuth config.
    pub config: McpOAuthConfig,
    /// Client ID Metadata Document resolver with SSRF guard & cache.
    pub cimd: Arc<CimdResolver>,
    /// Live uncached user/project/team/SSO access oracle.
    pub live_access: Arc<dyn LiveAccessChecker>,
    /// Fixed-window rate limiter.
    pub rate_limiter: Arc<McpRateLimiter>,
    /// Backing store for clients, grants, codes, and tokens.
    pub store: Arc<dyn McpOAuthStore>,
}

impl std::fmt::Debug for McpOAuthServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpOAuthServer")
            .field("issuer", &self.config.issuer())
            .field("disabled", &self.config.disabled)
            .finish()
    }
}

impl McpOAuthServer {
    /// Creates an `McpOAuthServer` backed by an in-memory store.
    pub fn new(
        config: McpOAuthConfig,
        cimd: Arc<CimdResolver>,
        live_access: Arc<dyn LiveAccessChecker>,
        rate_limiter: Arc<McpRateLimiter>,
    ) -> Self {
        Self::with_store(
            config,
            cimd,
            live_access,
            rate_limiter,
            Arc::new(InMemoryMcpOAuthStore::new()),
        )
    }

    /// Creates an `McpOAuthServer` backed by a pluggable [`McpOAuthStore`] (e.g. `PgMcpOAuthStore`).
    pub fn with_store(
        config: McpOAuthConfig,
        cimd: Arc<CimdResolver>,
        live_access: Arc<dyn LiveAccessChecker>,
        rate_limiter: Arc<McpRateLimiter>,
        store: Arc<dyn McpOAuthStore>,
    ) -> Self {
        Self {
            config,
            cimd,
            live_access,
            rate_limiter,
            store,
        }
    }

    fn ensure_enabled(&self) -> Result<(), OAuthError> {
        if self.config.disabled {
            return Err(OAuthError::new(
                StatusCode::NOT_FOUND,
                "oauth_disabled",
                "MCP OAuth is disabled on this server.",
            ));
        }
        Ok(())
    }

    /// Dynamic Client Registration (`POST /mcp/oauth/register`).
    pub async fn register_client(
        &self,
        metadata: ClientMetadata,
        now: DateTime<Utc>,
    ) -> Result<RegisterClientResponse, OAuthError> {
        self.ensure_enabled()?;
        let client_id = Uuid::new_v4().to_string();
        let auth_method = metadata.token_endpoint_auth_method;
        let client_secret =
            (auth_method != ClientAuthMethod::None).then(McpOAuthSecret::mint_client_secret);
        let record = RegisteredOAuthClient {
            client_id: client_id.clone(),
            client_name: metadata.client_name.clone(),
            client_uri: metadata.client_uri.clone(),
            redirect_uris: metadata.redirect_uris.clone(),
            token_endpoint_auth_method: auth_method,
            client_secret_hash: client_secret.as_deref().map(McpOAuthSecret::hash),
            is_cimd: false,
        };
        self.store
            .insert_client(&record, now)
            .await
            .map_err(|_| server_error())?;

        Ok(RegisterClientResponse {
            client_id,
            client_id_issued_at: now.timestamp(),
            client_name: metadata.client_name,
            redirect_uris: metadata.redirect_uris,
            token_endpoint_auth_method: auth_method,
            grant_types: vec![
                "authorization_code".to_string(),
                "refresh_token".to_string(),
            ],
            response_types: vec!["code".to_string()],
            client_uri: metadata.client_uri,
            client_secret_expires_at: client_secret.as_ref().map(|_| 0),
            client_secret,
        })
    }

    /// The client `client_id` names, or `None` when there is no such client
    /// (`ClientResolver.resolve`). Errs only for a metadata document that could not be read or
    /// is not valid: that fix is the client's, not the member's.
    async fn find_client(
        &self,
        client_id: &str,
    ) -> Result<Option<RegisteredOAuthClient>, OAuthError> {
        if let Some(existing) = self
            .store
            .find_client(client_id)
            .await
            .map_err(|_| server_error())?
        {
            return Ok(Some(existing));
        }
        if self.config.cimd_enabled
            && (CimdResolver::is_metadata_document_url(client_id)
                || (self.cimd.allow_http_for_tests && client_id.starts_with("http://")))
        {
            return self.cimd.resolve(client_id).await.map(Some);
        }
        Ok(None)
    }

    /// The client a token or revocation request authenticates as
    /// (`ClientAuthentication.authenticate`).
    ///
    /// A public client names itself with `client_id`; PKCE, not a secret, is what keeps its
    /// stolen code useless. A client that registered with a secret presents it as HTTP Basic or
    /// in the body - whichever it likes, but not both (RFC 6749 section 2.3). An unknown client
    /// or a wrong secret is `invalid_client` (401, with a Basic challenge for a client that used
    /// Basic); a request that authenticates two ways or names two clients is `invalid_request`.
    pub async fn authenticate_client(
        &self,
        authorization: Option<&str>,
        body_client_id: Option<&str>,
        body_client_secret: Option<&str>,
    ) -> Result<RegisteredOAuthClient, OAuthError> {
        let basic = match authorization {
            Some(value) => parse_basic_client_auth(value)?,
            None => None,
        };
        let body_client_id = present(body_client_id);
        let body_client_secret = present(body_client_secret);
        if basic.is_some() && body_client_secret.is_some() {
            return Err(invalid_request(
                "Send client credentials either in the Authorization header or in the request body, not both.",
            ));
        }
        if let (Some((basic_id, _)), Some(body_id)) = (&basic, body_client_id) {
            if basic_id != body_id {
                return Err(invalid_request(
                    "The client_id in the request body does not match the Authorization header.",
                ));
            }
        }
        let used_basic = basic.is_some();
        let (client_id, secret) = match &basic {
            Some((id, secret)) => (Some(id.as_str()), present(Some(secret.as_str()))),
            None => (body_client_id, body_client_secret),
        };
        let Some(client_id) = client_id else {
            return Err(invalid_client("client_id is required.", used_basic));
        };
        let client = match self.find_client(client_id).await {
            Ok(Some(client)) => client,
            Ok(None) => {
                return Err(invalid_client(
                    "Unknown client. Register the client again, then restart authorization.",
                    used_basic,
                ))
            }
            // A document that cannot be read right now keeps its temporarily_unavailable:
            // invalid_client is a verdict clients act on by forgetting their registration.
            Err(err) if err.code == "temporarily_unavailable" => return Err(err),
            Err(err) => return Err(invalid_client(err.description, used_basic)),
        };
        if client.token_endpoint_auth_method == ClientAuthMethod::None {
            return Ok(client);
        }
        let secret = secret.unwrap_or("");
        let expected = client.client_secret_hash.as_deref().unwrap_or("");
        if !McpOAuthSecret::is_valid_client_secret_shape(secret)
            || !McpOAuthSecret::is_hash_equal(&McpOAuthSecret::hash(secret), expected)
        {
            return Err(invalid_client("Client authentication failed.", used_basic));
        }
        Ok(client)
    }

    /// Checks an authorization request in the two stages the protocol requires
    /// (`AuthorizationRequest.resolveClientAndRedirectUri`, then `readState` and `parse`): who is
    /// asking and where a code would go, which a person is shown when they fail; then everything
    /// else, which the now-verified client is told.
    ///
    /// `redirect_uri` is required even when the client registered only one: it is the one value
    /// that decides where a code is delivered, and every MCP client sends it.
    pub async fn check_authorization(
        &self,
        params: AuthorizeParams,
    ) -> Result<McpOAuthAuthorizationRequest, AuthorizationRefusal> {
        use AuthorizationDisplayErrorCode as Display;
        let refuse = |code| Err(AuthorizationRefusal::Display(code));
        if self.config.disabled {
            return refuse(Display::OAuthDisabled);
        }
        if params.client_id.is_empty() {
            return refuse(Display::MissingClientId);
        }
        // Only what the lookup said about the client is the client's problem; a document that
        // cannot be read right now is told apart from one that is not valid.
        let client = match self.find_client(&params.client_id).await {
            Ok(Some(client)) => client,
            Ok(None) => return refuse(Display::UnknownClient),
            Err(err) if err.code == "temporarily_unavailable" => {
                return refuse(Display::ClientMetadataUnavailable)
            }
            Err(_) => return refuse(Display::ClientMetadataInvalid),
        };
        if params.redirect_uri.is_empty() {
            return refuse(Display::MissingRedirectUri);
        }
        if !client
            .redirect_uris
            .iter()
            .any(|registered| redirect_uri_matches(&params.redirect_uri, registered))
        {
            return refuse(Display::RedirectUriMismatch);
        }

        // From here a problem is the client's to hear about. `state` is read first and on its
        // own, so it can be echoed even when the rest of the request is refused; a state that is
        // itself unusable is simply not echoed.
        let redirect_uri = params.redirect_uri.clone();
        let state = read_state(&params.state).ok().flatten();
        self.parse_authorization(params, client)
            .map_err(|error| AuthorizationRefusal::Client {
                redirect_uri,
                state,
                error,
            })
    }

    /// Stage two of an authorization request (`AuthorizationRequest.parse`), in Node's order
    /// and words.
    fn parse_authorization(
        &self,
        params: AuthorizeParams,
        client: RegisteredOAuthClient,
    ) -> Result<McpOAuthAuthorizationRequest, OAuthError> {
        let state = read_state(&params.state)?;
        if params.response_type != "code" {
            let code = if params.response_type.is_empty() {
                "invalid_request"
            } else {
                "unsupported_response_type"
            };
            return Err(OAuthError::new(
                StatusCode::BAD_REQUEST,
                code,
                "response_type must be \"code\".",
            ));
        }
        if params.code_challenge.is_empty() {
            return Err(invalid_request(
                "code_challenge is required: this server requires PKCE.",
            ));
        }
        // RFC 7636 defaults a missing method to "plain", which is not offered: refused, not
        // defaulted.
        if params.code_challenge_method != Pkce::METHOD_S256 {
            return Err(invalid_request("code_challenge_method must be \"S256\"."));
        }
        if !Pkce::is_valid_code_challenge(&params.code_challenge) {
            return Err(invalid_request(
                "code_challenge is not a valid S256 challenge (43 base64url characters).",
            ));
        }
        let resource = self.config.resource();
        if let Some(requested) = params.resource.as_deref() {
            if !self.config.is_this_resource(requested) {
                return Err(invalid_target(&resource));
            }
        }
        let client_kind = if client.is_cimd {
            McpOAuthClientKind::MetadataDocument
        } else {
            McpOAuthClientKind::Registered
        };
        Ok(McpOAuthAuthorizationRequest {
            client_id: client.client_id,
            client_kind,
            client_name: client.client_name,
            client_uri: client.client_uri.filter(|uri| !uri.is_empty()),
            redirect_uri: params.redirect_uri,
            code_challenge: params.code_challenge,
            state,
            scopes: read_requested_scopes(&params.scope)?,
            resource,
        })
    }

    /// Records a member's approval of `request` in `project_id` with `scopes`, and issues the
    /// 5-minute single-use code its client collects the tokens with
    /// (`McpOAuthGrantService.createPendingGrant`, `McpOAuthTokenService.issueAuthorizationCode`).
    /// `sso` is the sign-in the project let them in by, where it asks for one.
    pub async fn grant_consent(
        &self,
        request: &McpOAuthAuthorizationRequest,
        user_id: &str,
        project_id: &str,
        scopes: Vec<McpOAuthScope>,
        sso: Option<SsoEvidence>,
        now: DateTime<Utc>,
    ) -> Result<String, OAuthError> {
        let grant_id = Uuid::new_v4().to_string();
        let code = McpOAuthSecret::mint(McpOAuthTokenType::AuthorizationCode);
        let grant = OAuthGrantRecord {
            grant_id: grant_id.clone(),
            client_id: request.client_id.clone(),
            client_name: request.client_name.clone(),
            user_id: user_id.to_string(),
            project_id: project_id.to_string(),
            scopes,
            resource: request.resource.clone(),
            sso,
            revoked: false,
        };
        let token = StoredOAuthToken {
            token_type: McpOAuthTokenType::AuthorizationCode,
            grant_id,
            redirect_uri: Some(request.redirect_uri.clone()),
            code_challenge: Some(request.code_challenge.clone()),
            expires_at: now + ChronoDuration::seconds(AUTH_CODE_TTL_SECS),
            consumed_at: None,
            revoked: false,
        };
        self.store
            .create_grant_with_code(&grant, &McpOAuthSecret::hash(&code), &token, now)
            .await
            .map_err(|_| server_error())?;
        Ok(code)
    }

    /// Token Endpoint (`POST /mcp/oauth/token`): exchanges `authorization_code` or rotates `refresh_token`.
    ///
    /// `authorization` is the request's `Authorization` header, where a confidential client may
    /// present its credentials as HTTP Basic.
    pub async fn exchange_token(
        &self,
        params: TokenEndpointParams,
        authorization: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<TokenEndpointResponse, OAuthError> {
        self.ensure_enabled()?;
        let is_authorization_code = match present(Some(params.grant_type.as_str())) {
            None => return Err(invalid_request("grant_type is required.")),
            Some("authorization_code") => true,
            Some("refresh_token") => false,
            Some(_) => {
                return Err(OAuthError::new(
                    StatusCode::BAD_REQUEST,
                    "unsupported_grant_type",
                    "grant_type must be \"authorization_code\" or \"refresh_token\".",
                ))
            }
        };
        // RFC 8707: a client may repeat the resource it wants the token for; it must be this one.
        if let Some(resource) = present(params.resource.as_deref()) {
            if !self.config.is_this_resource(resource) {
                return Err(invalid_target(&self.config.resource()));
            }
        }
        let client = self
            .authenticate_client(
                authorization,
                params.client_id.as_deref(),
                params.client_secret.as_deref(),
            )
            .await?;
        if is_authorization_code {
            self.exchange_auth_code(&client, &params, now).await
        } else {
            self.exchange_refresh_token(&client, &params, now).await
        }
    }

    async fn exchange_auth_code(
        &self,
        client: &RegisteredOAuthClient,
        params: &TokenEndpointParams,
        now: DateTime<Utc>,
    ) -> Result<TokenEndpointResponse, OAuthError> {
        let Some(code) = present(params.code.as_deref()) else {
            return Err(invalid_request("code is required."));
        };
        let Some(verifier) = present(params.code_verifier.as_deref()) else {
            return Err(invalid_request(
                "code_verifier is required: this server requires PKCE.",
            ));
        };
        let grant = self.spend_code(client, code, params, verifier, now).await?;
        // The member approved a moment ago, but a moment is long enough to be blocked or removed
        // in, so they are asked again, the way every later use of the grant will be.
        if let Err(err) = self
            .check_grant_access(&grant, INVALID_CODE_DESCRIPTION)
            .await
        {
            self.revoke_grant(&grant.grant_id, now).await;
            return Err(err);
        }
        let issued = self
            .issue_tokens(&grant.grant_id, None, INVALID_CODE_DESCRIPTION, now)
            .await?;
        // A registered client's id is its installation's own, so one that connects again
        // replaces what it held before. A metadata document's is shared by every installation of
        // the client: replacing there would sign out a member's other ones. What could not be
        // removed stays what it was; the client keeps the tokens it has just been given.
        if !client.is_cimd {
            if let Err(error) = self.store.revoke_earlier_grants(&grant, now).await {
                tracing::warn!(%error, "MCP OAuth: could not remove a client's earlier grants.");
            }
        }
        Ok(issued)
    }

    /// Claims an authorization code for `client`, as `TokenEndpoint.exchangeAuthorizationCode`
    /// does before it issues anything.
    ///
    /// A code is good only for the client it was issued to, and that is checked before anything
    /// else happens to it, so another client presenting it can neither spend it nor revoke what
    /// it issued. A code presented twice was intercepted or repeated - the two cannot be told
    /// apart - so whatever the first exchange issued is revoked (OAuth 2.1 section 4.1.3). Once
    /// claimed, a code is spent whatever happens: it gets one attempt, and a failed attempt takes
    /// the grant it would have activated with it.
    async fn spend_code(
        &self,
        client: &RegisteredOAuthClient,
        code: &str,
        params: &TokenEndpointParams,
        verifier: &str,
        now: DateTime<Utc>,
    ) -> Result<OAuthGrantRecord, OAuthError> {
        let invalid = || invalid_grant(INVALID_CODE_DESCRIPTION);
        let Some((hash, token, grant)) = self
            .find_live_secret(code, McpOAuthTokenType::AuthorizationCode)
            .await?
        else {
            return Err(invalid());
        };
        if grant.client_id != client.client_id {
            return Err(invalid());
        }
        if token.consumed_at.is_some() {
            self.revoke_grant(&grant.grant_id, now).await;
            return Err(invalid());
        }
        if now >= token.expires_at {
            return Err(invalid());
        }
        let claimed = self
            .store
            .consume_auth_code(&hash, now)
            .await
            .map_err(|_| server_error())?;
        if !claimed {
            self.revoke_grant(&grant.grant_id, now).await;
            return Err(invalid());
        }
        // OAuth 2.1 no longer asks for the redirect URI here (PKCE does its job), so it may be
        // left out; one that is sent must be the one the code was delivered to.
        let redirect_uri_matches = present(params.redirect_uri.as_deref())
            .is_none_or(|uri| token.redirect_uri.as_deref() == Some(uri));
        let challenge = token.code_challenge.as_deref().unwrap_or_default();
        if !redirect_uri_matches || !Pkce::verify(verifier, challenge) {
            self.revoke_grant(&grant.grant_id, now).await;
            return Err(invalid());
        }
        Ok(grant)
    }

    async fn exchange_refresh_token(
        &self,
        client: &RegisteredOAuthClient,
        params: &TokenEndpointParams,
        now: DateTime<Utc>,
    ) -> Result<TokenEndpointResponse, OAuthError> {
        let Some(refresh_token) = present(params.refresh_token.as_deref()) else {
            return Err(invalid_request("refresh_token is required."));
        };
        let invalid = || invalid_grant(INVALID_REFRESH_TOKEN_DESCRIPTION);
        let Some((hash, token, grant)) = self
            .find_live_secret(refresh_token, McpOAuthTokenType::RefreshToken)
            .await?
        else {
            return Err(invalid());
        };
        if grant.client_id != client.client_id {
            return Err(invalid());
        }
        if now >= token.expires_at {
            // Nothing can come of an expired token, so a day on it is let go.
            if now.signed_duration_since(token.expires_at).num_seconds()
                > EXPIRED_TOKEN_RETENTION_SECS
            {
                let _ = self.store.delete_expired_token(&hash).await;
            }
            return Err(invalid());
        }
        assert_scope_not_widened(&params.scope, &grant.scopes)?;
        // Rotated out a while ago and presented again: somebody holds a copy, so the grant
        // goes and both holders are signed out. Inside the grace period it is a retry of a
        // refresh whose answer was lost, or a second worker of the same client, and it gets
        // a pair of its own.
        if let Some(consumed_at) = token.consumed_at {
            if now.signed_duration_since(consumed_at).num_milliseconds()
                > REFRESH_REUSE_GRACE_SECS * 1000
            {
                self.revoke_grant(&grant.grant_id, now).await;
                return Err(invalid());
            }
        }
        // Asked before the token is spent, so a refusal leaves the client a refresh token that
        // still works rather than one that would look like a replay next time.
        self.check_grant_access(&grant, INVALID_REFRESH_TOKEN_DESCRIPTION)
            .await?;
        self.issue_tokens(
            &grant.grant_id,
            Some(&hash),
            INVALID_REFRESH_TOKEN_DESCRIPTION,
            now,
        )
        .await
    }

    async fn find_live_secret(
        &self,
        secret: &str,
        token_type: McpOAuthTokenType,
    ) -> Result<Option<(String, StoredOAuthToken, OAuthGrantRecord)>, OAuthError> {
        if !McpOAuthSecret::is_valid_shape(secret, token_type) {
            return Ok(None);
        }
        let hash = McpOAuthSecret::hash(secret);
        let found = self
            .store
            .find_live_token(&hash, token_type)
            .await
            .map_err(|_| server_error())?;
        Ok(found.map(|(tok, grant)| (hash, tok, grant)))
    }

    /// Whether the member behind `grant` may still use it: `invalid_grant` with
    /// `invalid_description` when not, `server_error` when that could not be found out.
    async fn check_grant_access(
        &self,
        grant: &OAuthGrantRecord,
        invalid_description: &str,
    ) -> Result<(), OAuthError> {
        match self
            .live_access
            .check_live_access(&grant.user_id, &grant.project_id, grant.sso.as_ref())
            .await
        {
            Ok(Some(access)) if access.allows_mcp() => Ok(()),
            Ok(_) => Err(invalid_grant(invalid_description)),
            Err(_) => Err(server_error()),
        }
    }

    /// Issues a pair for a grant this request has been allowed to use, spending the refresh
    /// token `claim` (by hash) if it is not spent yet.
    ///
    /// The grant can be revoked under the request - a replayed code or refresh token, while
    /// this one was asking about the member - and a pair issued from it then has nothing to
    /// belong to. That is the replay answer, `invalid_grant` (`TokenEndpoint.issueTokens`).
    async fn issue_tokens(
        &self,
        grant_id: &str,
        claim: Option<&str>,
        invalid_description: &str,
        now: DateTime<Utc>,
    ) -> Result<TokenEndpointResponse, OAuthError> {
        let at = McpOAuthSecret::mint(McpOAuthTokenType::AccessToken);
        let rt = McpOAuthSecret::mint(McpOAuthTokenType::RefreshToken);
        let at_hash = McpOAuthSecret::hash(&at);
        let rt_hash = McpOAuthSecret::hash(&rt);
        let access_expires_at = now + ChronoDuration::seconds(ACCESS_TOKEN_TTL_SECS);
        let refresh_expires_at = now + ChronoDuration::seconds(REFRESH_TOKEN_TTL_SECS);

        let Some(grant) = self
            .store
            .issue_token_pair(
                grant_id,
                claim,
                &at_hash,
                access_expires_at,
                &rt_hash,
                refresh_expires_at,
                now,
            )
            .await
            .map_err(|_| server_error())?
        else {
            return Err(invalid_grant(invalid_description));
        };

        Ok(TokenEndpointResponse {
            access_token: at,
            token_type: "Bearer".to_string(),
            expires_in: ACCESS_TOKEN_TTL_SECS,
            refresh_token: rt,
            scope: McpOAuthScope::format_list(&grant.scopes),
        })
    }

    async fn revoke_grant(&self, grant_id: &str, now: DateTime<Utc>) {
        if let Err(error) = self.store.revoke_grant_family(grant_id, now).await {
            tracing::error!(grant_id, %error, "Failed to revoke MCP OAuth grant family");
        }
    }

    /// Token revocation (`POST /mcp/oauth/revoke`, RFC 7009; `RevocationEndpoint.ts`).
    ///
    /// Revoking either token of a connection ends all of it - the grant and everything issued
    /// under it - because a client that hands back its refresh token while its access token keeps
    /// working for an hour has not been disconnected. Only the client a token was issued to may
    /// revoke it; anything else is left alone, and the answer is the same either way, so the
    /// endpoint cannot be used to test tokens. Authorization codes are not revoked here.
    pub async fn revoke_token(
        &self,
        params: RevocationParams,
        authorization: Option<&str>,
    ) -> Result<(), OAuthError> {
        self.ensure_enabled()?;
        let client = self
            .authenticate_client(
                authorization,
                params.client_id.as_deref(),
                params.client_secret.as_deref(),
            )
            .await?;
        let Some(token) = present(params.token.as_deref()) else {
            return Err(invalid_request("token is required."));
        };
        let found = match self
            .find_live_secret(token, McpOAuthTokenType::RefreshToken)
            .await?
        {
            Some(found) => Some(found),
            None => {
                self.find_live_secret(token, McpOAuthTokenType::AccessToken)
                    .await?
            }
        };
        if let Some((_, _, grant)) =
            found.filter(|(_, _, grant)| grant.client_id == client.client_id)
        {
            self.revoke_grant(&grant.grant_id, Utc::now()).await;
        }
        Ok(())
    }

    /// Authenticates a Bearer `oumcp_at_*` access token with uncached live checks and mints a
    /// fresh 60s `McpDelegationToken` for the API calls it makes (never forwarding the raw OAuth
    /// token).
    pub async fn authenticate_access_token(
        &self,
        raw_token: &str,
        now: DateTime<Utc>,
    ) -> Result<AuthenticatedOAuthPrincipal, AccessTokenRefusal> {
        // Every refusal says the same thing: why a token is refused is for the logs, not for
        // whoever holds it (AccessTokenAuthenticator).
        let refused = || BearerChallenge::unauthorized(&self.config, INVALID_TOKEN_DESCRIPTION);
        if self.config.disabled
            || !McpOAuthSecret::is_valid_shape(raw_token, McpOAuthTokenType::AccessToken)
        {
            return Err(refused().into());
        }

        let token_hash = McpOAuthSecret::hash(raw_token);
        let (stored, grant) = self
            .store
            .find_live_token(&token_hash, McpOAuthTokenType::AccessToken)
            .await
            .map_err(AccessTokenRefusal::LookupFailed)?
            .ok_or_else(refused)?;
        if stored.revoked
            || now >= stored.expires_at
            || grant.revoked
            || !self.config.is_this_resource(&grant.resource)
        {
            return Err(refused().into());
        }

        // Uncached live access check on EVERY tool invocation. A lookup that fails is not a
        // refusal: as in Node, where the exception reaches the App's error handler, the request
        // fails with a 500 and the client keeps its token to try again.
        let live = self
            .live_access
            .check_live_access(&grant.user_id, &grant.project_id, grant.sso.as_ref())
            .await
            .map_err(AccessTokenRefusal::LookupFailed)?
            .filter(LiveUserAccess::allows_mcp)
            .ok_or_else(refused)?;

        let can_write = McpOAuthScope::grants_write(&grant.scopes);
        let delegation_token = delegation_token(
            &grant,
            &live,
            can_write,
            &self.config.token_signing_key,
            now,
        )
        .ok_or_else(refused)?;

        Ok(AuthenticatedOAuthPrincipal {
            grant_id: grant.grant_id,
            client_id: grant.client_id,
            client_name: grant.client_name,
            user_id: live.user_id,
            user_email: live.user_email,
            user_name: live.user_name,
            project_id: grant.project_id,
            scopes: grant.scopes,
            can_write,
            permissions: live.permissions,
            delegation_token,
        })
    }

    /// The claims of a `McpDelegationToken` this server minted, read as the API reads them
    /// (`McpDelegationToken.verify`): one that is not, or is no longer, current is refused.
    pub fn verify_delegation_token(
        &self,
        raw_token: &str,
        now: DateTime<Utc>,
    ) -> Result<McpDelegationClaims, OAuthError> {
        verify_mcp_delegation_token(
            raw_token,
            &self.config.token_signing_key,
            now.timestamp_millis(),
        )
        .ok_or_else(|| {
            OAuthError::new(
                StatusCode::UNAUTHORIZED,
                "invalid_token",
                "Invalid or expired MCP delegation token",
            )
        })
    }
}

/// `McpDelegationToken.sign`, as `McpCredentialUtil.getApiHeaders` mints it for a call to the
/// API: Node's `v1.<claims>.<signature>`, signed with the key derived for the API's delegation
/// tokens and good for a minute, so the API checks it as it checks Node's. Claims the API would
/// refuse (an id that is not a UUID, an address `Email.isValid` refuses) are never signed.
fn delegation_token(
    grant: &OAuthGrantRecord,
    live: &LiveUserAccess,
    can_write: bool,
    token_signing_key: &str,
    now: DateTime<Utc>,
) -> Option<String> {
    sign_mcp_delegation_token(
        &McpDelegationClaims {
            user_id: live.user_id.clone(),
            user_email: live.user_email.clone(),
            user_name: live.user_name.clone(),
            project_id: grant.project_id.clone(),
            grant_id: grant.grant_id.clone(),
            client_id: grant.client_id.clone(),
            client_name: grant.client_name.clone(),
            can_write,
        },
        token_signing_key,
        now.timestamp_millis(),
        DELEGATION_TOKEN_TTL_SECS.unsigned_abs(),
    )
}

/// A refresh may narrow the access it was issued with or keep it, never widen it
/// (RFC 6749 section 6); asking for more goes through the consent screen again.
fn assert_scope_not_widened(
    scope: &ParamValue,
    granted: &[McpOAuthScope],
) -> Result<(), OAuthError> {
    let scope = match scope {
        ParamValue::Absent => return Ok(()),
        ParamValue::Text(scope) if scope.is_empty() => return Ok(()),
        ParamValue::Text(scope) if McpOAuthScope::is_well_formed(scope) => scope,
        _ => return Err(malformed_scope()),
    };
    let (requested, _unknown) = McpOAuthScope::parse_list(scope);
    if !McpOAuthScope::satisfies(granted, &requested) {
        return Err(OAuthError::new(
            StatusCode::BAD_REQUEST,
            "invalid_scope",
            "A refresh token cannot be exchanged for more access than it was issued with. Start authorization again to request more.",
        ));
    }
    Ok(())
}

/// What `WWW-Authenticate` says beside the 401 to a client that tried HTTP Basic and failed
/// (RFC 6749 section 5.2; `BASIC_CHALLENGE` in `ClientAuthentication.ts`). A public client that
/// sent no `Authorization` header is not told to.
pub const BASIC_CLIENT_CHALLENGE: &str = "Basic realm=\"OneUptime MCP\", charset=\"UTF-8\"";

const INVALID_BASIC_DESCRIPTION: &str =
    "The Authorization header is not valid HTTP Basic client credentials.";

/// Base64 the way `Buffer.from(value, "base64")` reads it: padding optional, stray low bits of
/// the last character ignored.
const LENIENT_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// HTTP Basic client credentials (RFC 6749 section 2.3.1) from an `Authorization` header value,
/// as `ClientAuthentication.readBasicCredentials` reads them.
///
/// `Ok(None)` for any other scheme: a Bearer header at the token endpoint is simply not client
/// authentication. A Basic header that is not base64 of `<id>:<secret>`, each form-encoded, with
/// a non-empty id, is `invalid_client` with the Basic challenge.
pub fn parse_basic_client_auth(
    authorization: &str,
) -> Result<Option<(String, String)>, OAuthError> {
    let Some(encoded) = strip_auth_scheme(authorization, "Basic") else {
        return Ok(None);
    };
    let encoded = encoded.trim();
    let digits = encoded.trim_end_matches('=');
    let padding = encoded.len() - digits.len();
    if digits.is_empty()
        || padding > 2
        || !digits
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    {
        return Err(invalid_client(INVALID_BASIC_DESCRIPTION, true));
    }
    // A last group of one character carries no whole byte; Buffer.from drops it.
    let whole = &digits[..digits.len() - usize::from(digits.len() % 4 == 1)];
    let decoded = LENIENT_BASE64.decode(whole).unwrap_or_default();
    let decoded = String::from_utf8_lossy(&decoded);
    let credentials = decoded
        .split_once(':')
        .filter(|(id, _)| !id.is_empty())
        .and_then(|(id, secret)| Some((form_decode(id)?, form_decode(secret)?)));
    match credentials {
        Some(credentials) => Ok(Some(credentials)),
        None => Err(invalid_client(INVALID_BASIC_DESCRIPTION, true)),
    }
}

/// The credentials after `scheme` in an `Authorization` header value, matched as
/// `/^<scheme>\s+(.*)$/i` matches them: the scheme in any case, then at least one space.
pub(crate) fn strip_auth_scheme<'a>(value: &'a str, scheme: &str) -> Option<&'a str> {
    let rest = value
        .get(..scheme.len())
        .filter(|head| head.eq_ignore_ascii_case(scheme))
        .and_then(|_| value.get(scheme.len()..))?;
    let credentials = rest.trim_start_matches(char::is_whitespace);
    (credentials.len() < rest.len()).then_some(credentials)
}

/// `decodeURIComponent(value.replace(/\+/g, " "))`: `None` where that throws - a `%` not
/// followed by two hex digits, or bytes that are not UTF-8.
fn form_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'+' => decoded.push(b' '),
            b'%' => {
                let hex = value
                    .get(index + 1..index + 3)
                    .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))?;
                decoded.push(u8::from_str_radix(hex, 16).ok()?);
                index += 2;
            }
            other => decoded.push(other),
        }
        index += 1;
    }
    String::from_utf8(decoded).ok()
}

/// A parameter as `OAuthHttp.getString` reads it: an empty value is no value.
fn present(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.is_empty())
}

fn invalid_request(description: impl Into<String>) -> OAuthError {
    OAuthError::new(StatusCode::BAD_REQUEST, "invalid_request", description)
}

fn invalid_target(resource: &str) -> OAuthError {
    OAuthError::new(
        StatusCode::BAD_REQUEST,
        "invalid_target",
        format!("The resource must be {resource}."),
    )
}

/// The request's `state` (`AuthorizationRequest.readState`): kept even when empty, and anything
/// but one string of at most `MAX_STATE_LENGTH` UTF-16 units is refused - it rides in the ticket,
/// which has to fit in a URL and a cookie.
fn read_state(state: &ParamValue) -> Result<Option<String>, OAuthError> {
    match state {
        ParamValue::Absent => Ok(None),
        ParamValue::Text(state) if js_length(state) <= MAX_STATE_LENGTH => Ok(Some(state.clone())),
        _ => Err(invalid_request(format!(
            "state must be a single value of at most {MAX_STATE_LENGTH} characters."
        ))),
    }
}

/// The access an authorization request asks for (`AuthorizationRequest.readScopes`).
///
/// Scopes this server does not issue are ignored, as RFC 6749 section 3.3 allows - clients
/// habitually append `openid`, `profile` or `email`. A request naming no access scope gets the
/// least there is, read-only, and write is spelled out as read and write.
fn read_requested_scopes(scope: &ParamValue) -> Result<Vec<McpOAuthScope>, OAuthError> {
    let scope = match scope {
        ParamValue::Absent => return Ok(vec![McpOAuthScope::Read]),
        ParamValue::Text(scope) if scope.is_empty() => return Ok(vec![McpOAuthScope::Read]),
        ParamValue::Text(scope) if McpOAuthScope::is_well_formed(scope) => scope,
        _ => return Err(malformed_scope()),
    };
    let (mut scopes, _ignored) = McpOAuthScope::parse_list(scope);
    if !scopes.contains(&McpOAuthScope::Read) {
        scopes.insert(0, McpOAuthScope::Read);
    }
    Ok(scopes)
}

/// A `scope` that is not one space-delimited list of scope names - or not one string at all.
fn malformed_scope() -> OAuthError {
    OAuthError::new(
        StatusCode::BAD_REQUEST,
        "invalid_scope",
        "scope must be a space-delimited list of scope names.",
    )
}

fn invalid_grant(description: &str) -> OAuthError {
    OAuthError::new(StatusCode::BAD_REQUEST, "invalid_grant", description)
}

/// A fault of ours; the cause goes to the log, never into the response.
pub(crate) fn server_error() -> OAuthError {
    OAuthError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "server_error",
        "The authorization server encountered an unexpected error.",
    )
}

fn invalid_client(description: impl Into<String>, used_basic: bool) -> OAuthError {
    let err = OAuthError::new(StatusCode::UNAUTHORIZED, "invalid_client", description);
    if used_basic {
        err.with_challenge(BASIC_CLIENT_CHALLENGE)
    } else {
        err
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;

    /// What Node answers, which the API's checks are pinned to: among it the delegation tokens
    /// Node's MCP server signed (`McpDelegationToken.sign`), with the claims and at the time
    /// each carries.
    const NODE_ANSWERS: &str = include_str!("../../ou-base-api/tests/fixtures/node_answers.json");

    /// The token signing key the fixture's tokens are signed with.
    const SIGNING_KEY: &str = concat!("pg-auth-", "fixture-", "signing-", "value");

    fn text(claims: &Value, key: &str) -> Result<String, String> {
        claims[key]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| format!("no {key}"))
    }

    #[test]
    fn a_delegation_token_is_the_one_node_signs() -> Result<(), Box<dyn std::error::Error>> {
        let answers: Value = serde_json::from_str(NODE_ANSWERS)?;
        let mut signed = HashSet::new();
        for case in answers["mcpDelegation"].as_array().ok_or("no tokens")? {
            let payload = text(&case["token"], "payload")?;
            let mac = hex::decode(text(&case["token"], "mac")?)?;
            let node = format!(
                "v1.{}.{}",
                URL_SAFE_NO_PAD.encode(&payload),
                URL_SAFE_NO_PAD.encode(mac)
            );
            if !signed.insert(node.clone()) {
                continue;
            }
            let envelope: Value = serde_json::from_str(&payload)?;
            let claims = &envelope["c"];
            let grant = OAuthGrantRecord {
                grant_id: text(claims, "g")?,
                client_id: text(claims, "ci")?,
                client_name: text(claims, "cn")?,
                user_id: text(claims, "u")?,
                project_id: text(claims, "p")?,
                scopes: Vec::new(),
                resource: String::new(),
                sso: None,
                revoked: false,
            };
            let live = LiveUserAccess {
                user_id: text(claims, "u")?,
                user_email: text(claims, "e")?,
                user_name: text(claims, "n")?,
                user_active: true,
                is_project_member: true,
                project_active: true,
                has_authorize_mcp_permission: true,
                sso_fresh: true,
                permissions: Vec::new(),
            };
            let can_write = claims["w"].as_bool().ok_or("no w")?;
            let issued = DateTime::from_timestamp_millis(envelope["i"].as_i64().ok_or("no i")?)
                .ok_or("not a time")?;
            assert_eq!(
                delegation_token(&grant, &live, can_write, SIGNING_KEY, issued),
                Some(node),
                "{payload}"
            );
        }
        // One that may write, and one that may only read.
        assert_eq!(signed.len(), 2);
        Ok(())
    }

    #[test]
    fn claims_the_api_would_refuse_are_never_signed() {
        let grant = OAuthGrantRecord {
            grant_id: "93000000-0000-4000-8000-000000000001".to_string(),
            client_id: "client-1".to_string(),
            client_name: "Claude".to_string(),
            user_id: "user-1".to_string(),
            project_id: "b0000000-0000-4000-8000-000000000001".to_string(),
            scopes: Vec::new(),
            resource: String::new(),
            sso: None,
            revoked: false,
        };
        let live = LiveUserAccess {
            user_id: "user-1".to_string(),
            user_email: "alice@example.com".to_string(),
            user_name: "Alice".to_string(),
            user_active: true,
            is_project_member: true,
            project_active: true,
            has_authorize_mcp_permission: true,
            sso_fresh: true,
            permissions: Vec::new(),
        };
        assert_eq!(
            delegation_token(&grant, &live, true, SIGNING_KEY, Utc::now()),
            None
        );
    }

    #[test]
    fn oauth_structs_redact_secrets_and_tokens_in_debug() {
        let cfg = McpOAuthConfig::new("https", "oneuptime.example", "signing-secret-key-xyz");
        let cfg_dbg = format!("{cfg:?}");
        assert!(cfg_dbg.contains("[REDACTED]"));
        assert!(!cfg_dbg.contains("signing-secret-key-xyz"));

        let reg = RegisterClientResponse {
            client_id: "cid".into(),
            client_id_issued_at: 1,
            client_name: "c".into(),
            redirect_uris: vec![],
            token_endpoint_auth_method: ClientAuthMethod::ClientSecretPost,
            grant_types: vec![],
            response_types: vec![],
            client_uri: None,
            client_secret: Some("oumcp_cs_raw_client_secret".into()),
            client_secret_expires_at: Some(0),
        };
        let reg_dbg = format!("{reg:?}");
        assert!(reg_dbg.contains("[REDACTED]"));
        assert!(!reg_dbg.contains("oumcp_cs_raw_client_secret"));

        let params = TokenEndpointParams {
            grant_type: "authorization_code".into(),
            code: Some("oumcp_ac_secret_code".into()),
            redirect_uri: None,
            code_verifier: Some("pkce-secret-verifier".into()),
            refresh_token: Some("oumcp_rt_secret_refresh".into()),
            client_id: Some("cid".into()),
            client_secret: Some("oumcp_cs_secret_param".into()),
            resource: None,
            scope: ParamValue::Absent,
        };
        let params_dbg = format!("{params:?}");
        assert!(params_dbg.contains("[REDACTED]"));
        for s in [
            "oumcp_ac_secret_code",
            "pkce-secret-verifier",
            "oumcp_rt_secret_refresh",
            "oumcp_cs_secret_param",
        ] {
            assert!(!params_dbg.contains(s), "leaked {s}: {params_dbg}");
        }

        let rev = RevocationParams {
            token: Some("oumcp_at_revoke_secret".into()),
            client_id: Some("cid".into()),
            client_secret: Some("oumcp_cs_revoke_secret".into()),
        };
        let rev_dbg = format!("{rev:?}");
        assert!(rev_dbg.contains("[REDACTED]"));
        assert!(!rev_dbg.contains("oumcp_at_revoke_secret"));
        assert!(!rev_dbg.contains("oumcp_cs_revoke_secret"));

        let resp = TokenEndpointResponse {
            access_token: "oumcp_at_issued_secret".into(),
            token_type: "Bearer".into(),
            expires_in: 3600,
            refresh_token: "oumcp_rt_issued_secret".into(),
            scope: "mcp:read".into(),
        };
        let resp_dbg = format!("{resp:?}");
        assert!(resp_dbg.contains("[REDACTED]"));
        assert!(!resp_dbg.contains("oumcp_at_issued_secret"));
        assert!(!resp_dbg.contains("oumcp_rt_issued_secret"));
    }
}
