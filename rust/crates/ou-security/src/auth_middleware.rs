//! Authentication and inbound webhook signature verification middleware for
//! OneUptime Axum services:
//! - `ClusterKeyAuthorization` (internal service-to-service key verification)
//! - `McpDelegationAuthorization` (`v1.<b64url>.<sig>` signed MCP delegation tokens)
//! - `SlackAuthorization` (`v0=` HMAC-SHA256 + timestamp + atomic replay guard)
//! - `WhatsAppAuthorization` (`sha256=` HMAC-SHA256)
//! - `TelemetryIngestionDisabled` (`200` short-circuit when ingestion is disabled)

use crate::client_ip::ClientIpResolver;
use crate::node_text::{is_hyphenated_uuid, is_javascript_space};
use crate::rate_limit::{
    build_rate_limit_response, Clock, RateLimitStore, SystemClock, WrongClusterKeyLimit,
};
use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Request, Response, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_config::EnvSource;
use ou_crypto::{derive_purpose_key, timing_safe_equal};
use ou_http_kit::{encode_cluster_key_header_value, is_shipped_secret_value, CLUSTER_KEY_HEADER};
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::sync::Arc;
use subtle::ConstantTimeEq;

/// Key derivation label for fallback installation cluster keys (`ClusterKeyAuthorization.ts`).
pub const INSTALLATION_CLUSTER_KEY_LABEL: &str = "oneuptime-installation-cluster-key";

/// Request header carrying an MCP OAuth API delegation token.
pub const MCP_DELEGATION_HEADER: &str = "x-oneuptime-mcp-delegation";

/// Key derivation label for MCP delegation tokens (`McpDelegationToken.ts`).
pub const MCP_DELEGATION_KEY_LABEL: &str = "oneuptime:mcp:oauth:api-delegation-token:v1";

/// Maximum length of a signed MCP delegation token.
pub const MCP_DELEGATION_MAX_LENGTH: usize = 4096;

/// Default lifetime of an MCP delegation token (60 seconds).
pub const MCP_DELEGATION_TTL_SECONDS: u64 = 60;

/// Maximum future clock skew permitted on `issued_at_ms` (5 minutes).
pub const MCP_DELEGATION_MAX_CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;

/// Maximum request age accepted for Slack webhooks (±300 seconds).
pub const SLACK_MAX_REQUEST_AGE_SECONDS: i64 = 5 * 60;

/// Replay cache prefix for Slack webhook digests: Node's `GlobalCache` key of the
/// `slack-request-replay` namespace (`<namespace>-<digest>`).
pub const SLACK_REPLAY_CACHE_PREFIX: &str = "slack-request-replay-";

const MAX_WEBHOOK_VERIFY_BODY_BYTES: usize = 50 * 1024 * 1024;
const MULTI_TENANT_QUERY_HEADER: &str = "is-multi-tenant-query";
const API_KEY_HEADER: &str = "apikey";

/// Whether one `name=value` pair of a query string names the cluster key, as
/// `namesClusterKey` (`ClusterKeyAuthorization.ts`) judges the top-level name `qs`
/// gives it: lower-cased, without `-`, `_` and JavaScript's `\s` characters.
fn query_name_names_cluster_key(pair: &str) -> bool {
    let pair = pair
        .replace("%5B", "[")
        .replace("%5b", "[")
        .replace("%5D", "]")
        .replace("%5d", "]");
    let raw_name = match pair.find("]=") {
        Some(at) => &pair[..=at],
        None => pair.split('=').next().unwrap_or_default(),
    };
    let decoded = percent_decode_str(&raw_name.replace('+', " "))
        .decode_utf8_lossy()
        .into_owned();
    let normalized: String = top_level_query_name(&decoded)
        .to_lowercase()
        .chars()
        .filter(|&c| !matches!(c, '-' | '_') && !is_javascript_space(c))
        .collect();
    normalized == CLUSTER_KEY_HEADER || normalized == format!("x{CLUSTER_KEY_HEADER}")
}

/// The top-level key `qs` makes of a decoded name: what comes before its first
/// `[`, or, for a name that opens with a bracket group, what that group holds.
fn top_level_query_name(name: &str) -> &str {
    match name.find('[') {
        Some(0) => first_bracket_group(name).unwrap_or(name),
        Some(at) => &name[..at],
        None => name,
    }
}

/// What the balanced bracket group `name` opens with holds, or `None` when it is
/// never closed.
fn first_bracket_group(name: &str) -> Option<&str> {
    let mut depth = 0usize;
    for (at, c) in name.char_indices() {
        depth = match c {
            '[' => depth + 1,
            ']' => depth - 1,
            _ => depth,
        };
        if depth == 0 {
            return Some(&name[1..at]);
        }
    }
    None
}

/// Infallible RFC 2104 HMAC-SHA256 helper (accepts keys of any length).
pub(crate) fn hmac_sha256_bytes(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        let hashed = Sha256::digest(key);
        block[..32].copy_from_slice(&hashed);
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= block[i];
        opad[i] ^= block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let mut out = [0u8; 32];
    out.copy_from_slice(&outer.finalize());
    out
}

/// A refusal as `Response.sendErrorResponse` sends it: `{ "message": ... }`.
fn json_error(status: StatusCode, message: impl Into<String>) -> Response<Body> {
    (
        status,
        Json(serde_json::json!({ "message": message.into() })),
    )
        .into_response()
}

/// The 32 bytes a digest of 64 hex characters (`/^[a-f0-9]{64}$/i`) spells, or
/// `None` for any other value.
fn hex_digest(value: &str) -> Option<[u8; 32]> {
    let mut digest = [0u8; 32];
    hex::decode_to_slice(value, &mut digest).ok()?;
    Some(digest)
}

// ============================================================================
// 1. ClusterKeyAuthorization
// ============================================================================

/// Server-side verification configuration for internal OneUptime cluster-key routes.
#[derive(Clone)]
pub struct ClusterKeyAuthorization {
    /// Configured `ONEUPTIME_SECRET`, if set.
    configured_secret: Option<String>,
    /// Installation token signing key used to derive the fallback key when
    /// `ONEUPTIME_SECRET` is unset or a shipped placeholder.
    token_signing_key: String,
    /// Distinct wrong-key limiter (`cluster-key:wrong-keys:`).
    wrong_key_limit: Arc<WrongClusterKeyLimit>,
    /// Trusted proxy IP resolver.
    ip_resolver: ClientIpResolver,
}

/// The cluster key and the key it falls back to are secrets: neither is printed.
impl std::fmt::Debug for ClusterKeyAuthorization {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClusterKeyAuthorization")
            .field("has_configured_secret", &self.configured_secret.is_some())
            .field("ip_resolver", &self.ip_resolver)
            .finish_non_exhaustive()
    }
}

impl ClusterKeyAuthorization {
    /// Creates a new `ClusterKeyAuthorization` verifier.
    pub fn new(
        configured_secret: Option<String>,
        token_signing_key: impl Into<String>,
        wrong_key_limit: Arc<WrongClusterKeyLimit>,
        ip_resolver: ClientIpResolver,
    ) -> Self {
        Self {
            configured_secret,
            token_signing_key: token_signing_key.into(),
            wrong_key_limit,
            ip_resolver,
        }
    }

    /// Returns the prefixed alternate header name (`x-` + `CLUSTER_KEY_HEADER`).
    pub fn prefixed_header_name() -> String {
        format!("x-{CLUSTER_KEY_HEADER}")
    }

    /// Returns the raw installation cluster key (configured secret if non-shipped,
    /// otherwise `HMAC-SHA256(token_signing_key, "oneuptime-installation-cluster-key")` hex).
    pub fn installation_cluster_key(&self) -> String {
        match self.configured_secret.as_deref() {
            Some(secret) if !is_shipped_secret_value(Some(secret)) => secret.to_string(),
            _ => hex::encode(derive_purpose_key(
                &self.token_signing_key,
                INSTALLATION_CLUSTER_KEY_LABEL,
            )),
        }
    }

    /// Returns the wire-encoded cluster key (`encodeURIComponent(installation_cluster_key)`).
    pub fn expected_wire_key(&self) -> String {
        let raw = self.installation_cluster_key();
        encode_cluster_key_header_value(&raw).unwrap_or(raw)
    }

    /// Returns `true` if `presented` is a shipped placeholder secret (raw or URL-decoded).
    pub fn is_shipped_presented_key(presented: &str) -> bool {
        if is_shipped_secret_value(Some(presented)) {
            return true;
        }
        if let Ok(decoded) = percent_decode_str(presented).decode_utf8() {
            if is_shipped_secret_value(Some(decoded.as_ref())) {
                return true;
            }
        }
        false
    }

    /// Returns `true` if the URI query string carries a parameter naming the cluster key
    /// (any case, ignoring `-`, `_`, and whitespace separators).
    ///
    /// A name is read as Express's query parser (`qs`) reads it, so that every name
    /// `carriesClusterKeyInUrl` refuses is refused here too: `+` is a space, `%5B`
    /// and `%5D` are brackets, and the key's name followed by `[x]`, or within brackets,
    /// names the key. Unlike `qs`, every parameter is read, not only the first 1000.
    /// Node also refuses a route's path parameter named for the key; no Rust route
    /// has one.
    pub fn carries_cluster_key_in_url(uri: &Uri) -> bool {
        uri.query()
            .is_some_and(|query| query.split('&').any(query_name_names_cluster_key))
    }

    /// Reads the cluster key from request headers only (`CLUSTER_KEY_HEADER`, then
    /// `x-{CLUSTER_KEY_HEADER}`) as Node's `req.headers` holds it: a header sent more than
    /// once is its values joined with `", "`, and each byte of a value is one character
    /// (latin1). The first that holds anything is the key, as in `getPresentedClusterKey`:
    /// an empty header is no key. `None` when neither holds one.
    pub fn presented_cluster_key(headers: &HeaderMap) -> Option<String> {
        let prefixed = Self::prefixed_header_name();
        for name in [CLUSTER_KEY_HEADER, prefixed.as_str()] {
            let presented = headers
                .get_all(name)
                .iter()
                .map(|value| value.as_bytes().iter().copied().map(char::from).collect())
                .collect::<Vec<String>>()
                .join(", ");
            if !presented.is_empty() {
                return Some(presented);
            }
        }
        None
    }

    /// Returns a copy of `headers` with both cluster-key headers stripped.
    pub fn without_cluster_key_headers(headers: &HeaderMap) -> HeaderMap {
        let prefixed = Self::prefixed_header_name();
        let mut out = HeaderMap::new();
        for (name, value) in headers {
            let lower = name.as_str().to_ascii_lowercase();
            if lower != CLUSTER_KEY_HEADER && lower != prefixed {
                out.append(name.clone(), value.clone());
            }
        }
        out
    }

    /// Constant-time SHA-256 verification against the installation's wire cluster key,
    /// always refusing empty and shipped placeholder values first.
    pub fn is_accepted_key(&self, presented: &str) -> bool {
        if presented.is_empty() || Self::is_shipped_presented_key(presented) {
            return false;
        }
        let expected = self.expected_wire_key();
        timing_safe_equal(presented, &expected)
    }

    /// Computes the HMAC-SHA256 digest of a wrong key under the installation's key
    /// so raw wrong keys are never stored in Redis/Valkey.
    pub fn wrong_key_digest(&self, presented: Option<&str>) -> String {
        match presented {
            Some(s) => {
                let expected = self.expected_wire_key();
                hex::encode(hmac_sha256_bytes(expected.as_bytes(), s.as_bytes()))
            }
            None => "not-text".to_string(),
        }
    }

    /// The wrong-key limit's step for a request that presented `presented`, once it was
    /// compared (`is_accepted`), as `ClusterKeyAuthorization` takes it for every route that
    /// takes the cluster key: the 429 to answer it with when its client is over the limit -
    /// a wrong key counted first, as its digest - or `None` when it may be answered as its key
    /// deserves (`WrongClusterKeyLimit`). The client is the address the proxies
    /// `TRUSTED_PROXY_HOPS` counts wrote, else `peer`, else `"unknown"`.
    pub async fn refusal_for_wrong_keys(
        &self,
        headers: &HeaderMap,
        peer: Option<std::net::IpAddr>,
        presented: &str,
        is_accepted: bool,
    ) -> Option<Response<Body>> {
        let client_ip = self
            .ip_resolver
            .resolve(headers, peer)
            .unwrap_or_else(|| "unknown".to_string());
        let digest = (!is_accepted).then(|| self.wrong_key_digest(Some(presented)));
        let refusal = self
            .wrong_key_limit
            .check(&client_ip, digest.as_deref())
            .await?;
        Some(build_rate_limit_response(
            StatusCode::TOO_MANY_REQUESTS,
            WrongClusterKeyLimit::REFUSAL_MESSAGE,
            Some(refusal.retry_after_seconds),
        ))
    }

    /// Axum middleware enforcing cluster-key header authentication and distinct wrong-key limits.
    pub async fn authorize_request(
        self: Arc<Self>,
        req: Request<Body>,
        next: Next,
    ) -> Response<Body> {
        if Self::carries_cluster_key_in_url(req.uri()) {
            return json_error(
                StatusCode::BAD_REQUEST,
                format!(
                    "OneUptime takes the cluster key only in the \"{CLUSTER_KEY_HEADER}\" request header, never in the URL, which proxies and access logs keep. Send it in the header, and if it was sent in a URL, change ONEUPTIME_SECRET on the OneUptime app and on every service that uses it."
                ),
            );
        }

        let Some(presented) = Self::presented_cluster_key(req.headers()) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                format!(
                    "Cluster key not found. OneUptime's services send it in the \"{CLUSTER_KEY_HEADER}\" request header."
                ),
            );
        };

        if Self::is_shipped_presented_key(&presented) {
            return json_error(
                StatusCode::BAD_REQUEST,
                "This cluster key is a value the OneUptime repository ships (\"secret\", or a \"please-change-this-to-random-value\" placeholder), so OneUptime does not accept it. Set ONEUPTIME_SECRET to the same long random value on the OneUptime app and on this service.",
            );
        }

        let is_accepted = self.is_accepted_key(&presented);

        let peer = req
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|info| info.0.ip());
        if let Some(refusal) = self
            .refusal_for_wrong_keys(req.headers(), peer, &presented, is_accepted)
            .await
        {
            return refusal;
        }

        if !is_accepted {
            return json_error(StatusCode::BAD_REQUEST, "Invalid cluster key provided");
        }

        next.run(req).await
    }
}

// ============================================================================
// 2. McpDelegationAuthorization
// ============================================================================

/// Verified claims carried inside a signed `v1.<b64url>.<sig>` MCP delegation token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpDelegationClaims {
    /// Acting user UUID.
    pub user_id: String,
    /// Acting user email address.
    pub user_email: String,
    /// Acting user display name.
    pub user_name: String,
    /// Pinned project/tenant UUID.
    pub project_id: String,
    /// OAuth grant UUID.
    pub grant_id: String,
    /// OAuth client identifier.
    pub client_id: String,
    /// OAuth client display name.
    pub client_name: String,
    /// Explicit write permission (`false` forces read-only mode).
    pub can_write: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct McpTokenEnvelope {
    v: u8,
    c: McpTokenClaimsWire,
    i: i64,
    x: i64,
}

#[derive(Debug, Serialize, Deserialize)]
struct McpTokenClaimsWire {
    u: String,
    e: String,
    n: String,
    p: String,
    g: String,
    ci: String,
    cn: String,
    w: bool,
}

/// Verified delegation context attached to request extensions by `McpDelegationAuthorization`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpDelegationContext {
    /// Pinned project/tenant ID from the token (never from caller headers).
    pub tenant_id: String,
    /// Acting user ID.
    pub user_id: String,
    /// Acting user email.
    pub user_email: String,
    /// Acting user name.
    pub user_name: String,
    /// OAuth grant ID.
    pub grant_id: String,
    /// OAuth client ID.
    pub client_id: String,
    /// OAuth client name.
    pub client_name: String,
    /// Always `false`: delegated MCP calls never assume master-admin authority.
    pub is_master_admin: bool,
    /// `true` when `!claims.can_write`.
    pub is_read_only: bool,
}

/// Pluggable database/cache policy check for MCP delegated requests.
#[async_trait]
pub trait McpDelegationPolicyCheck: Send + Sync + std::fmt::Debug {
    /// Returns `true` if `user_id` is blocked (`401`).
    async fn is_user_blocked(&self, user_id: &str) -> bool;
    /// Returns `true` if `project_id` is blocked (`403`).
    async fn is_project_blocked(&self, project_id: &str) -> bool;
    /// Returns `true` if `user_id` still belongs to `project_id` (`401` if false).
    async fn is_project_member(&self, user_id: &str, project_id: &str) -> bool;
}

/// Default permissive policy check (for unit tests or deployments checking membership downstream).
#[derive(Debug, Default, Clone, Copy)]
pub struct AllowAllMcpPolicyCheck;

#[async_trait]
impl McpDelegationPolicyCheck for AllowAllMcpPolicyCheck {
    async fn is_user_blocked(&self, _user_id: &str) -> bool {
        false
    }
    async fn is_project_blocked(&self, _project_id: &str) -> bool {
        false
    }
    async fn is_project_member(&self, _user_id: &str, _project_id: &str) -> bool {
        true
    }
}

/// Signs an MCP delegation token (`v1.<b64url(json)>.<b64url(hmac-sha256)>`).
/// Returns `None` if the encoded token exceeds `MCP_DELEGATION_MAX_LENGTH` or fails verification.
pub fn sign_mcp_delegation_token(
    claims: &McpDelegationClaims,
    token_signing_key: &str,
    now_ms: i64,
    ttl_seconds: u64,
) -> Option<String> {
    let ttl_ms = i64::try_from(ttl_seconds.saturating_mul(1000)).ok()?;
    let envelope = McpTokenEnvelope {
        v: 1,
        c: McpTokenClaimsWire {
            u: claims.user_id.clone(),
            e: claims.user_email.clone(),
            n: claims.user_name.clone(),
            p: claims.project_id.clone(),
            g: claims.grant_id.clone(),
            ci: claims.client_id.clone(),
            cn: claims.client_name.clone(),
            w: claims.can_write,
        },
        i: now_ms,
        x: now_ms.checked_add(ttl_ms)?,
    };

    let json_bytes = serde_json::to_vec(&envelope).ok()?;
    let payload_b64 = URL_SAFE_NO_PAD.encode(&json_bytes);
    let sig_b64 = mcp_token_signature(token_signing_key, &payload_b64);
    let token = format!("v1.{payload_b64}.{sig_b64}");

    // Round-trip verify so `sign` never hands out an unverifiable token.
    verify_mcp_delegation_token(&token, token_signing_key, now_ms).map(|_| token)
}

/// Verifies an MCP delegation token in constant time; never panics and returns `None` on any error.
pub fn verify_mcp_delegation_token(
    token: &str,
    token_signing_key: &str,
    now_ms: i64,
) -> Option<McpDelegationClaims> {
    if token.len() > MCP_DELEGATION_MAX_LENGTH {
        return None;
    }

    let mut parts = token.split('.');
    let version = parts.next()?;
    let payload_b64 = parts.next()?;
    let supplied_sig = parts.next()?;
    if parts.next().is_some()
        || version != "v1"
        || payload_b64.is_empty()
        || supplied_sig.len() != 43
        || !is_base64url(payload_b64)
        || !is_base64url(supplied_sig)
    {
        return None;
    }

    let expected_sig = mcp_token_signature(token_signing_key, payload_b64);
    if supplied_sig.len() != expected_sig.len()
        || !bool::from(supplied_sig.as_bytes().ct_eq(expected_sig.as_bytes()))
    {
        return None;
    }

    let decoded = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
    let envelope: McpTokenEnvelope = serde_json::from_slice(&decoded).ok()?;
    if envelope.v != 1 {
        return None;
    }

    if envelope.i > now_ms.saturating_add(MCP_DELEGATION_MAX_CLOCK_SKEW_MS) {
        return None;
    }
    if now_ms >= envelope.x {
        return None;
    }

    let c = envelope.c;
    if !is_hyphenated_uuid(&c.u)
        || !is_hyphenated_uuid(&c.p)
        || !is_hyphenated_uuid(&c.g)
        || !is_valid_email(&c.e)
        || c.ci.is_empty()
    {
        return None;
    }

    Some(McpDelegationClaims {
        user_id: c.u,
        user_email: c.e,
        user_name: c.n,
        project_id: c.p,
        grant_id: c.g,
        client_id: c.ci,
        client_name: c.cn,
        can_write: c.w,
    })
}

fn mcp_token_signature(token_signing_key: &str, payload_b64: &str) -> String {
    let derived = derive_purpose_key(token_signing_key, MCP_DELEGATION_KEY_LABEL);
    let signing_input = format!("v1.{payload_b64}");
    let mac = hmac_sha256_bytes(&derived, signing_input.as_bytes());
    URL_SAFE_NO_PAD.encode(mac)
}

fn is_base64url(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `Email.isValid` (`Types/Email.ts`): at most 254 characters, and one address as its
/// `ONE_EMAIL_ADDRESS` pattern reads one: a dot-atom or quoted local part, then a
/// host of two or more labels or a bracketed literal.
fn is_valid_email(email: &str) -> bool {
    let bytes = email.as_bytes();
    if bytes.is_empty() || bytes.len() > 254 {
        return false;
    }
    local_part_length(bytes)
        .is_some_and(|at| bytes.get(at) == Some(&b'@') && is_email_domain(&bytes[at + 1..]))
}

/// How many bytes the local part `address` opens with takes, if it opens with one.
fn local_part_length(address: &[u8]) -> Option<usize> {
    if address.first() == Some(&b'"') {
        let mut at = 1;
        loop {
            match *address.get(at)? {
                b'"' => return Some(at + 1),
                b'\\' if matches!(address.get(at + 1)?, 0x01..=0x09 | 0x0b | 0x0c | 0x0e..=0x7f) => {
                    at += 2;
                }
                0x01..=0x08 | 0x0b | 0x0c | 0x0e..=0x1f | 0x21 | 0x23..=0x5b | 0x5d..=0x7f => {
                    at += 1
                }
                _ => return None,
            }
        }
    }
    let atom_text = |b: &u8| b.is_ascii_alphanumeric() || b"!#$%&'*+/=?^_`{|}~-".contains(b);
    let length = address
        .iter()
        .position(|b| !atom_text(b) && *b != b'.')
        .unwrap_or(address.len());
    let local = &address[..length];
    local
        .split(|b| *b == b'.')
        .all(|atom| !atom.is_empty())
        .then_some(length)
}

/// A host of two or more labels (letters, digits and inner hyphens), or a literal
/// of 1 to 64 letters, digits, `:`, `.`, `_` and `-` in brackets.
fn is_email_domain(domain: &[u8]) -> bool {
    if let Some(literal) = domain.strip_prefix(b"[").and_then(|d| d.strip_suffix(b"]")) {
        return (1..=64).contains(&literal.len())
            && literal
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'.' | b'_' | b'-'));
    }
    let mut labels = 0;
    domain.split(|b| *b == b'.').all(|label| {
        labels += 1;
        label.first().is_some_and(u8::is_ascii_alphanumeric)
            && label.last().is_some_and(u8::is_ascii_alphanumeric)
            && label
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
    }) && labels >= 2
}

/// Axum middleware enforcing `x-oneuptime-mcp-delegation` authorization rules.
#[derive(Clone)]
pub struct McpDelegationAuthorization {
    enabled: bool,
    token_signing_key: String,
    policy: Arc<dyn McpDelegationPolicyCheck>,
    clock: Arc<dyn Clock>,
}

/// The key delegation tokens are signed with is a secret: it is not printed.
impl std::fmt::Debug for McpDelegationAuthorization {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpDelegationAuthorization")
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

impl McpDelegationAuthorization {
    /// Creates a new `McpDelegationAuthorization` middleware configuration.
    pub fn new(
        enabled: bool,
        token_signing_key: impl Into<String>,
        policy: Arc<dyn McpDelegationPolicyCheck>,
    ) -> Self {
        Self {
            enabled,
            token_signing_key: token_signing_key.into(),
            policy,
            clock: Arc::new(SystemClock),
        }
    }

    /// Overrides the clock source for deterministic expiry / clock-skew testing.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Returns `true` if the request carries `x-oneuptime-mcp-delegation`.
    pub fn has_delegation_token(headers: &HeaderMap) -> bool {
        headers.contains_key(MCP_DELEGATION_HEADER)
    }

    /// Axum middleware handler enforcing MCP delegation authentication & tenant pinning.
    pub async fn authorize_request(
        self: Arc<Self>,
        mut req: Request<Body>,
        next: Next,
    ) -> Response<Body> {
        const INVALID_MSG: &str = "The MCP delegation token is invalid or has expired.";

        if !self.enabled {
            return json_error(StatusCode::UNAUTHORIZED, INVALID_MSG);
        }

        if req.headers().contains_key(API_KEY_HEADER) {
            return json_error(
                StatusCode::BAD_REQUEST,
                "A request cannot carry both an API key and an MCP delegation token.",
            );
        }

        let values: Vec<&HeaderValue> = req
            .headers()
            .get_all(MCP_DELEGATION_HEADER)
            .iter()
            .collect();
        if values.len() != 1 {
            return json_error(StatusCode::UNAUTHORIZED, INVALID_MSG);
        }
        let Ok(raw_token) = values[0].to_str() else {
            return json_error(StatusCode::UNAUTHORIZED, INVALID_MSG);
        };

        let now_ms = i64::try_from(self.clock.now_ms()).unwrap_or(i64::MAX);
        let Some(claims) = verify_mcp_delegation_token(raw_token, &self.token_signing_key, now_ms)
        else {
            return json_error(StatusCode::UNAUTHORIZED, INVALID_MSG);
        };

        if self.policy.is_user_blocked(&claims.user_id).await {
            return json_error(
                StatusCode::UNAUTHORIZED,
                "Your account has been blocked. Please contact your administrator.",
            );
        }

        if self.policy.is_project_blocked(&claims.project_id).await {
            return json_error(
                StatusCode::FORBIDDEN,
                "This project has been blocked. Please contact your administrator.",
            );
        }

        if !self
            .policy
            .is_project_member(&claims.user_id, &claims.project_id)
            .await
        {
            return json_error(
                StatusCode::UNAUTHORIZED,
                "You are no longer a member of the project this MCP client is connected to.",
            );
        }

        // Strip multi-tenant query header so downstream readers cannot widen scope.
        req.headers_mut()
            .remove(HeaderName::from_static(MULTI_TENANT_QUERY_HEADER));

        let ctx = McpDelegationContext {
            tenant_id: claims.project_id,
            user_id: claims.user_id,
            user_email: claims.user_email,
            user_name: claims.user_name,
            grant_id: claims.grant_id,
            client_id: claims.client_id,
            client_name: claims.client_name,
            is_master_admin: false,
            is_read_only: !claims.can_write,
        };
        req.extensions_mut().insert(ctx);

        next.run(req).await
    }
}

// ============================================================================
// 3. SlackAuthorization
// ============================================================================

/// What a Slack request's signature check says of the request
/// (`WorkspaceAppOutcomes.slackRequest`): whether it was accepted, its
/// `Content-Type` and its raw body. Told only of a request that is fresh and
/// well formed - accepted, or refused because its signature does not match
/// the signing secret - so OneUptime Health can say a wrong
/// `SLACK_APP_SIGNING_SECRET` (#12944). It must not hold the request up.
pub type SlackRequestOutcomeHook = Arc<dyn Fn(bool, Option<&str>, &[u8]) + Send + Sync>;

/// Slack webhook signature verification + atomic replay guard middleware.
#[derive(Clone)]
pub struct SlackAuthorization {
    signing_secret: Option<String>,
    replay_store: Arc<dyn RateLimitStore>,
    clock: Arc<dyn Clock>,
    outcome_hook: Option<SlackRequestOutcomeHook>,
}

/// Slack's signing secret is not printed.
impl std::fmt::Debug for SlackAuthorization {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlackAuthorization")
            .field("has_signing_secret", &self.signing_secret.is_some())
            .finish_non_exhaustive()
    }
}

impl SlackAuthorization {
    /// Creates a new `SlackAuthorization` middleware.
    ///
    /// The secret is trimmed, unlike Node's `SLACK_APP_SIGNING_SECRET`, which is used
    /// as written: whitespace around it, such as a mounted secret file's trailing
    /// newline, is no part of the secret Slack signs with, and keeping it would only
    /// refuse every genuine request.
    pub fn new(signing_secret: Option<String>, replay_store: Arc<dyn RateLimitStore>) -> Self {
        Self {
            signing_secret: signing_secret
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            replay_store,
            clock: Arc::new(SystemClock),
            outcome_hook: None,
        }
    }

    /// Overrides the clock source for deterministic timestamp freshness tests.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Tells `hook` of each request whose signature was checked: accepted, or
    /// refused because it does not match the signing secret.
    pub fn with_outcome_hook(mut self, hook: SlackRequestOutcomeHook) -> Self {
        self.outcome_hook = Some(hook);
        self
    }

    /// Tells the hook, if there is one, how a request's signature check went.
    fn tell(&self, is_accepted: bool, headers: &HeaderMap, raw_body: &[u8]) {
        if let Some(hook) = &self.outcome_hook {
            let content_type = headers
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok());
            hook(is_accepted, content_type, raw_body);
        }
    }

    /// Computes a valid `v0=<64-hex>` Slack signature over `v0:{timestamp}:{raw_body}`.
    pub fn sign_body(signing_secret: &str, timestamp_secs: i64, raw_body: &[u8]) -> String {
        let mut msg = format!("v0:{timestamp_secs}:").into_bytes();
        msg.extend_from_slice(raw_body);
        format!(
            "v0={}",
            hex::encode(hmac_sha256_bytes(signing_secret.as_bytes(), &msg))
        )
    }

    /// Axum middleware verifying Slack signatures and enforcing atomic replay protection.
    pub async fn authorize_request(
        self: Arc<Self>,
        req: Request<Body>,
        next: Next,
    ) -> Response<Body> {
        let Some(ref secret) = self.signing_secret else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "SLACK_APP_SIGNING_SECRET env variable not found.",
            );
        };

        let (parts, body) = req.into_parts();

        let ts_raw = parts
            .headers
            .get("x-slack-request-timestamp")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if ts_raw.is_empty() || !ts_raw.bytes().all(|b| b.is_ascii_digit()) {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Slack Signature Verification Failed.",
            );
        }
        let Ok(ts_secs) = ts_raw.parse::<i64>() else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Slack Signature Verification Failed.",
            );
        };
        let now_secs = i64::try_from(self.clock.now_ms() / 1000).unwrap_or(i64::MAX);
        if (now_secs - ts_secs).abs() > SLACK_MAX_REQUEST_AGE_SECONDS {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Slack Signature Verification Failed.",
            );
        }

        let sig_raw = parts
            .headers
            .get("x-slack-signature")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let Some(provided) = sig_raw.strip_prefix("v0=").and_then(hex_digest) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Slack Signature Verification Failed.",
            );
        };

        let Ok(raw_body) = to_bytes(body, MAX_WEBHOOK_VERIFY_BODY_BYTES).await else {
            return json_error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large.");
        };

        let mut base = format!("v0:{ts_raw}:").into_bytes();
        base.extend_from_slice(&raw_body);
        let expected_bytes = hmac_sha256_bytes(secret.as_bytes(), &base);
        if !bool::from(provided.ct_eq(&expected_bytes)) {
            // Signed, fresh and well formed, and still not this server's
            // signing secret's: told, with the workspaces it names (#13058).
            self.tell(false, &parts.headers, &raw_body);
            return json_error(
                StatusCode::BAD_REQUEST,
                "Slack Signature Verification Failed.",
            );
        }
        // Slack's request matches the signing secret: it works (#12944).
        self.tell(true, &parts.headers, &raw_body);

        let is_options_load = parts.uri.path() == "/slack/options-load"
            || parts.uri.path().ends_with("/slack/options-load");
        let is_url_verification = is_slack_url_verification(&parts.headers, &raw_body);

        if !is_options_load && !is_url_verification {
            let expected_hex = hex::encode(expected_bytes);
            let replay_key = format!("{SLACK_REPLAY_CACHE_PREFIX}{expected_hex}");
            let ttl_secs =
                u64::try_from((ts_secs + SLACK_MAX_REQUEST_AGE_SECONDS - now_secs + 1).max(1))
                    .unwrap_or(1);

            // The claim holds the request's timestamp, as Node's does.
            match self
                .replay_store
                .claim_once(&replay_key, ts_raw, ttl_secs)
                .await
            {
                Ok(true) => {}
                Ok(false) => {
                    return (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                        "",
                    )
                        .into_response();
                }
                Err(_) => {
                    return json_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Slack request verification is temporarily unavailable.",
                    );
                }
            }
        }

        let rebuilt = Request::from_parts(parts, Body::from(raw_body));
        next.run(rebuilt).await
    }
}

/// Whether the body Node's parsers read is Slack's `url_verification`
/// (`req.body?.["type"] === "url_verification"`): the JSON parser reads an
/// `application/json` body, the extended form parser (qs) an
/// `application/x-www-form-urlencoded` one, and no other body has a `type`.
/// qs makes a `type` sent twice, or in brackets, an array or object, which is no
/// `"url_verification"`.
fn is_slack_url_verification(headers: &axum::http::HeaderMap, raw_body: &[u8]) -> bool {
    let media_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(|media| media.trim().to_ascii_lowercase());
    match media_type.as_deref() {
        Some("application/json") => serde_json::from_slice::<serde_json::Value>(raw_body)
            .ok()
            .is_some_and(|body| {
                body.get("type").and_then(|t| t.as_str()) == Some("url_verification")
            }),
        Some("application/x-www-form-urlencoded") => {
            let mut types = url::form_urlencoded::parse(raw_body)
                .filter(|(key, _)| key.split('[').next() == Some("type"));
            matches!(
                (types.next(), types.next()),
                (Some((key, value)), None) if key == "type" && value == "url_verification"
            )
        }
        _ => false,
    }
}

// ============================================================================
// 4. WhatsAppAuthorization
// ============================================================================

/// Meta WhatsApp Cloud API webhook signature (`X-Hub-Signature-256`) middleware.
#[derive(Clone)]
pub struct WhatsAppAuthorization {
    app_secret: Option<String>,
}

/// Meta's app secret is not printed.
impl std::fmt::Debug for WhatsAppAuthorization {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WhatsAppAuthorization")
            .field("has_app_secret", &self.app_secret.is_some())
            .finish()
    }
}

impl WhatsAppAuthorization {
    /// Creates a new `WhatsAppAuthorization` verifier.
    ///
    /// The secret is trimmed, unlike Node's, for the reason `SlackAuthorization::new`
    /// gives: whitespace around it is no part of the secret Meta signs with.
    pub fn new(app_secret: Option<String>) -> Self {
        Self {
            app_secret: app_secret
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        }
    }

    /// Computes a valid `sha256=<64-hex>` header value for `raw_body`.
    pub fn sign_body(app_secret: &str, raw_body: &[u8]) -> String {
        format!(
            "sha256={}",
            hex::encode(hmac_sha256_bytes(app_secret.as_bytes(), raw_body))
        )
    }

    /// Axum middleware validating `x-hub-signature-256` in constant time.
    pub async fn authorize_request(
        self: Arc<Self>,
        req: Request<Body>,
        next: Next,
    ) -> Response<Body> {
        let (parts, body) = req.into_parts();

        let Some(sig_raw) = parts
            .headers
            .get("x-hub-signature-256")
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty())
        else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Missing X-Hub-Signature-256 header.",
            );
        };

        let Some(provided) = sig_raw.strip_prefix("sha256=").and_then(hex_digest) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "WhatsApp webhook signature verification failed.",
            );
        };

        let Some(ref secret) = self.app_secret else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Meta WhatsApp App Secret is not configured.",
            );
        };

        let Ok(raw_body) = to_bytes(body, MAX_WEBHOOK_VERIFY_BODY_BYTES).await else {
            return json_error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large.");
        };

        let expected_bytes = hmac_sha256_bytes(secret.as_bytes(), &raw_body);
        if !bool::from(provided.ct_eq(&expected_bytes)) {
            return json_error(
                StatusCode::BAD_REQUEST,
                "WhatsApp webhook signature verification failed.",
            );
        }

        let rebuilt = Request::from_parts(parts, Body::from(raw_body));
        next.run(rebuilt).await
    }
}

// ============================================================================
// 5. TelemetryIngestionDisabled
// ============================================================================

/// Short-circuit middleware returning `200 OK` and `{}` when telemetry ingestion is
/// disabled (`DISABLE_TELEMETRY_INGESTION=true`), preventing client retries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TelemetryIngestionDisabled {
    /// Whether telemetry ingestion is currently disabled.
    pub disabled: bool,
}

impl TelemetryIngestionDisabled {
    /// Creates a new `TelemetryIngestionDisabled` gate.
    pub fn new(disabled: bool) -> Self {
        Self { disabled }
    }

    /// Parses `DISABLE_TELEMETRY_INGESTION` from `env` as `parseBooleanEnvVar` does:
    /// trimmed and in any case, `"true"` disables ingestion; anything else, `"false"`
    /// or a value it refuses (such as `"1"`), leaves the default, enabled.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            disabled: env
                .get("DISABLE_TELEMETRY_INGESTION")
                .is_some_and(|raw| raw.trim().eq_ignore_ascii_case("true")),
        }
    }

    /// Axum middleware that short-circuits with `200 OK` and `{}` when disabled, as
    /// `Response.sendEmptySuccessResponse` does.
    pub async fn handle(self, req: Request<Body>, next: Next) -> Response<Body> {
        if self.disabled {
            return (StatusCode::OK, Json(serde_json::json!({}))).into_response();
        }
        next.run(req).await
    }
}
