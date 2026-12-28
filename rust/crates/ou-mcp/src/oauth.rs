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
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use http::StatusCode;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
// Tokio's clock, so a test can let a cached metadata document's lifetime pass.
use subtle::ConstantTimeEq;
use thiserror::Error;
use url::Url;

mod cimd_and_limits;
mod server_engine;

#[cfg(any(test, feature = "testkit"))]
pub use cimd_and_limits::InMemoryLiveAccessChecker;
pub use cimd_and_limits::{
    AuthenticatedOAuthPrincipal, CimdDnsLookup, CimdResolver, LiveAccessChecker, LiveUserAccess,
    McpRateLimitBucket, McpRateLimiter, RateLimitRefusal, RegisteredOAuthClient,
    SystemCimdDnsLookup, INVALID_TOKEN_DESCRIPTION, MAX_STATE_LENGTH,
    TOO_MANY_REQUESTS_DESCRIPTION,
};
#[cfg(any(test, feature = "testkit"))]
pub use server_engine::InMemoryMcpOAuthStore;
pub use server_engine::{
    parse_basic_client_auth, AuthorizeParams, McpOAuthServer, McpOAuthStore, OAuthGrantRecord,
    OAuthParameters, ParamValue, RegisterClientResponse, RevocationActor, RevocationParams,
    StoredOAuthToken, TokenEndpointParams, TokenEndpointResponse, BASIC_CLIENT_CHALLENGE,
};
pub(crate) use server_engine::{server_error, strip_auth_scheme};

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
#[cfg(any(test, feature = "testkit"))]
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

#[cfg(test)]
mod tests {
    use super::server_engine::delegation_token;
    use super::*;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    use chrono::{DateTime, Utc};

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
