//! OpenID Connect (all 5 scopes: Project, Global, StatusPage, Dashboard, Form),
//! strict asymmetric JWS/JWKS verification via `aws-lc-rs`, SSRF egress guard via `ou-http-kit`,
//! `OidcEmailVerificationGate`, Continue with Google, Sign in with Microsoft (anti-nOAuth),
//! and `MobileSsoHandOff` (PKCE `S256` + AES-256-GCM sealed one-time code payload).

use crate::crypto_tokens::{BuiltCookie, DecodeOptions, JsonWebToken, SameSite, TokenSigningKey};
use crate::passkeys::{
    challenge_keys::sha256_b64url, encode_rsa_pkcs1_public_key_der, generate_webauthn_challenge,
    is_valid_b64url_32, is_valid_pkce_value, ChallengeStore,
};
use crate::{AuthError, HttpProtocol};
use async_trait::async_trait;
use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use aws_lc_rs::signature::{
    UnparsedPublicKey, ECDSA_P256_SHA256_FIXED, ECDSA_P384_SHA384_FIXED, ECDSA_P521_SHA512_FIXED,
    ED25519, RSA_PKCS1_2048_8192_SHA256, RSA_PKCS1_2048_8192_SHA384, RSA_PKCS1_2048_8192_SHA512,
    RSA_PSS_2048_8192_SHA256, RSA_PSS_2048_8192_SHA384, RSA_PSS_2048_8192_SHA512,
};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use http::{HeaderMap, HeaderValue, Method};
use ou_config::EnvSource;
use ou_http_kit::client::{send_pinned_request, RetryConfig};
use ou_http_kit::ssrf::SsrfPolicy;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256, Sha384, Sha512};
use std::net::IpAddr;
use std::time::Duration;
use subtle::ConstantTimeEq;
use url::Url;
use uuid::Uuid;

// ============================================================================
// 1. Constants & Strict Asymmetric Algorithm Allowlist
// ============================================================================

/// Exact clock tolerance for ID token `exp` / `nbf` validation (60 seconds).
pub const ID_TOKEN_CLOCK_TOLERANCE_SECONDS: i64 = 60;

/// OIDC state cookie lifetime (10 minutes).
pub const OIDC_STATE_COOKIE_TTL_SECONDS: i64 = 10 * 60;

/// Strict asymmetric JWS algorithms accepted for OIDC ID tokens (`none` and `HS*` rejected).
pub const ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHMS: &[&str] = &[
    "RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES256", "ES384", "ES512", "EdDSA",
];

/// Microsoft Identity Platform hosts that must NOT receive `max_age` on Sign In Again.
pub const MICROSOFT_IDENTITY_PLATFORM_HOSTNAMES: &[&str] = &[
    "login.microsoftonline.com",
    "login.windows.net",
    "login.microsoft.com",
    "sts.windows.net",
    "login.microsoftonline.us",
    "login.usgovcloudapi.net",
    "login-us.microsoftonline.com",
    "login.partner.microsoftonline.cn",
    "login.chinacloudapi.cn",
    "sts.chinacloudapi.cn",
    "login.microsoftonline.de",
];

/// Google ID token issuers.
pub const GOOGLE_ISSUERS: &[&str] = &["https://accounts.google.com", "accounts.google.com"];

/// Gmail authoritative consumer domains.
pub const GMAIL_DOMAINS: &[&str] = &["gmail.com", "googlemail.com"];

/// Microsoft consumer tenant ID (personal accounts whose email Microsoft verified).
pub const MICROSOFT_CONSUMER_TENANT_ID: &str = "9188040d-6c67-4c5b-b112-36a304b66dad";

/// Mobile SSO deep link callback URL.
pub const MOBILE_SSO_CALLBACK_URL: &str = "oneuptime://sso-callback";

/// Mobile SSO flow TTL (15 minutes).
pub const MOBILE_SSO_FLOW_TTL: Duration = Duration::from_secs(15 * 60);

/// Mobile SSO one-time code TTL (120 seconds).
pub const MOBILE_SSO_CODE_TTL: Duration = Duration::from_secs(120);

/// Mobile SSO intent cookie TTL (15 minutes).
pub const MOBILE_SSO_INTENT_TTL_SECONDS: i64 = 15 * 60;

/// AES-256-GCM sealing key domain separation label matching `MobileSsoHandOffService.ts`.
pub const MOBILE_SSO_SEALING_KEY_LABEL: &str = "oneuptime-mobile-sso-sealing-key:";

/// Mobile SSO hand-off expiration message.
pub const MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE: &str =
    "This sign-in link has expired or was already used. Return to the app and sign in again.";

/// Mobile SSO hand-off error code when a flow expired or was already consumed.
pub const MOBILE_SSO_HAND_OFF_EXPIRED_ERROR: &str = "sso_mobile_hand_off_expired";

/// Mobile SSO hand-off error code when a mobile sign-in start or hand-off failed
/// (`MOBILE_SSO_HAND_OFF_FAILED_ERROR` in `MobileSso.ts`).
pub const MOBILE_SSO_HAND_OFF_FAILED_ERROR: &str = "sso_mobile_sign_in_failed";

/// Mobile SSO flow mismatch sentinel when RelayState names another browser's flow.
pub const MOBILE_SSO_FLOW_OF_ANOTHER_BROWSER: &str = "another-browser";

// ============================================================================
// 2. OIDC Scopes, State Cookies & PKCE
// ============================================================================

/// All 5 OneUptime OIDC scopes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OidcScope {
    /// Per-project OIDC (`oidc-state-<providerId>`).
    Project,
    /// Instance-wide Global OIDC (`global-oidc-state-<providerId>`).
    Global,
    /// Status page OIDC (`status-page-oidc-state-<providerId>`).
    StatusPage,
    /// Public dashboard OIDC (`dashboard-oidc-state-<providerId>`).
    Dashboard,
    /// Public form OIDC (`form-oidc-state-<providerId>`).
    Form,
}

impl OidcScope {
    /// Returns the exact signed HttpOnly state cookie name for `provider_id`.
    pub fn state_cookie_name(self, provider_id: &str) -> String {
        match self {
            Self::Project => format!("oidc-state-{provider_id}"),
            Self::Global => format!("global-oidc-state-{provider_id}"),
            Self::StatusPage => format!("status-page-oidc-state-{provider_id}"),
            Self::Dashboard => format!("dashboard-oidc-state-{provider_id}"),
            Self::Form => format!("form-oidc-state-{provider_id}"),
        }
    }

    /// What a callback answers when the browser brings no login session
    /// cookie: a dashboard's and a form's say "sign-in session"
    /// (`OIDC.ts`, `GlobalOIDC.ts`, `StatusPageOIDC.ts`, `DashboardOIDC.ts`,
    /// `FormOIDC.ts`).
    pub const fn session_expired_message(self) -> &'static str {
        match self {
            Self::Project | Self::Global | Self::StatusPage => {
                "OIDC login session expired. Please try signing in again."
            }
            Self::Dashboard | Self::Form => {
                "OIDC sign-in session expired. Please try signing in again."
            }
        }
    }

    /// What a callback answers when its cookie is not one this server
    /// signed, or has expired.
    pub const fn session_invalid_message(self) -> &'static str {
        match self {
            Self::Project | Self::Global | Self::StatusPage => {
                "OIDC login session is invalid. Please try signing in again."
            }
            Self::Dashboard | Self::Form => {
                "OIDC sign-in session is invalid. Please try signing in again."
            }
        }
    }

    /// What a callback answers when its provider is not there, or is off.
    pub const fn provider_not_found_message(self) -> &'static str {
        match self {
            Self::Project | Self::StatusPage => "OIDC Config not found",
            Self::Global => "Global OIDC Config not found",
            Self::Dashboard => "This OpenID Connect provider is not set up for this dashboard, or is turned off. Ask the dashboard's team to check its Single Sign-On settings.",
            Self::Form => "This OpenID Connect provider is not set up for this form, or is turned off. Ask the form's team to check its Single Sign-On settings.",
        }
    }

    /// What a callback answers when its provider lacks its Discovery URL,
    /// Issuer URL, client ID or client secret.
    pub const fn provider_incomplete_message(self) -> &'static str {
        match self {
            Self::Project | Self::StatusPage => "OIDC Config is incomplete",
            Self::Global => "Global OIDC Config is incomplete",
            Self::Dashboard => "This OpenID Connect provider is missing its Discovery URL, Issuer URL, client ID or client secret. Ask the dashboard's team to complete it on the dashboard's Single Sign-On page.",
            Self::Form => "This OpenID Connect provider is missing its Discovery URL, Issuer URL, client ID or client secret. Ask the form's team to complete it on the form's Single Sign-On page.",
        }
    }
}

/// Signed payload stored inside the 10-minute HttpOnly OIDC state cookie.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OidcStateCookiePayload {
    /// Anti-CSRF `state` parameter.
    pub state: String,
    /// ID token `nonce` parameter.
    pub nonce: String,
    /// PKCE `S256` code verifier.
    pub code_verifier: String,
    /// Whether this flow was started from the mobile app.
    #[serde(default)]
    pub is_mobile: bool,
    /// Optional mobile hand-off flow ID.
    #[serde(default)]
    pub mobile_flow_id: Option<String>,
    /// Optional Sign-In-Again timestamp (ms since epoch).
    #[serde(default)]
    pub sign_in_again_requested_at: Option<i64>,
}

/// The nonce and the PKCE code verifier are the sign-in's secrets: they are not printed.
impl std::fmt::Debug for OidcStateCookiePayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcStateCookiePayload")
            .field("state", &self.state)
            .field("is_mobile", &self.is_mobile)
            .field("mobile_flow_id", &self.mobile_flow_id)
            .field(
                "sign_in_again_requested_at",
                &self.sign_in_again_requested_at,
            )
            .finish_non_exhaustive()
    }
}

/// Generates a fresh PKCE `S256` `(code_verifier, code_challenge)` pair, plus `state` and `nonce`.
#[derive(Clone, PartialEq, Eq)]
pub struct OidcAuthParameters {
    /// Anti-CSRF state (32 random bytes, base64url).
    pub state: String,
    /// Nonce (32 random bytes, base64url).
    pub nonce: String,
    /// PKCE code verifier (48 random bytes, base64url -> 64 chars).
    pub code_verifier: String,
    /// PKCE S256 code challenge (`base64url(SHA256(code_verifier))`).
    pub code_challenge: String,
}

/// The nonce and the PKCE code verifier are the sign-in's secrets: they are not printed.
impl std::fmt::Debug for OidcAuthParameters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcAuthParameters")
            .field("state", &self.state)
            .field("code_challenge", &self.code_challenge)
            .finish_non_exhaustive()
    }
}

impl OidcAuthParameters {
    /// Generates fresh CSPRNG `state`, `nonce`, `code_verifier`, and S256 `code_challenge`.
    pub fn generate() -> Self {
        let mut verifier_bytes = [0u8; 48];
        rand::rngs::OsRng.fill_bytes(&mut verifier_bytes);
        let code_verifier = URL_SAFE_NO_PAD.encode(verifier_bytes);
        let code_challenge = sha256_b64url(&code_verifier);
        Self {
            state: generate_webauthn_challenge(),
            nonce: generate_webauthn_challenge(),
            code_verifier,
            code_challenge,
        }
    }
}

/// Builds a signed 10-minute HttpOnly OIDC state cookie for `scope` and `provider_id`.
pub fn build_oidc_state_cookie(
    key: &TokenSigningKey,
    scope: OidcScope,
    provider_id: &str,
    payload: &OidcStateCookiePayload,
    protocol: HttpProtocol,
    now: Option<DateTime<Utc>>,
) -> Result<BuiltCookie, AuthError> {
    // A struct of strings always serialises to an object.
    let obj = serde_json::to_value(payload)
        .ok()
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let signed = JsonWebToken::sign_json_payload(key, obj, OIDC_STATE_COOKIE_TTL_SECONDS, now)?;
    Ok(
        BuiltCookie::new(scope.state_cookie_name(provider_id), signed, protocol)
            .http_only(true)
            .same_site(SameSite::Lax)
            .max_age(OIDC_STATE_COOKIE_TTL_SECONDS),
    )
}

/// Verifies and decodes a signed OIDC state cookie.
pub fn verify_oidc_state_cookie(
    key: &TokenSigningKey,
    cookie_value: &str,
    now: Option<DateTime<Utc>>,
) -> Result<OidcStateCookiePayload, AuthError> {
    let map = JsonWebToken::decode_json_payload(
        key,
        cookie_value,
        DecodeOptions {
            accept_expired: false,
            now,
        },
    )?;
    serde_json::from_value(Value::Object(map))
        .map_err(|_| AuthError::BadData("Invalid or expired OIDC state cookie.".to_string()))
}

/// Builds an OIDC authorization URL with PKCE `S256`, `state`, and `nonce`.
pub fn build_oidc_authorization_url(
    authorization_endpoint: &str,
    client_id: &str,
    redirect_uri: &str,
    scopes: &str,
    params: &OidcAuthParameters,
    is_sign_in_again: bool,
) -> Result<String, AuthError> {
    let mut url = Url::parse(authorization_endpoint)
        .map_err(|_| AuthError::BadData("Invalid OIDC authorization_endpoint URL.".to_string()))?;
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", client_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", scopes)
            .append_pair("state", &params.state)
            .append_pair("nonce", &params.nonce)
            .append_pair("code_challenge", &params.code_challenge)
            .append_pair("code_challenge_method", "S256");

        if is_sign_in_again {
            if host == "accounts.google.com" {
                q.append_pair("claims", r#"{"id_token":{"auth_time":{"essential":true}}}"#);
            } else if MICROSOFT_IDENTITY_PLATFORM_HOSTNAMES.contains(&host.as_str()) {
                q.append_pair("prompt", "login");
            } else {
                q.append_pair("prompt", "login");
                q.append_pair("max_age", "0");
            }
        }
    }
    Ok(url.to_string())
}

// ============================================================================
// 3. OIDC Discovery, SSRF-Guarded HTTP Fetcher & Asymmetric JWKS Verifier
// ============================================================================

/// Subset of OpenID Connect Discovery 1.0 metadata required by OneUptime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OidcDiscoveryDocument {
    /// Issuer identifier (`iss`).
    pub issuer: String,
    /// Authorization endpoint URL.
    pub authorization_endpoint: String,
    /// Token endpoint URL.
    pub token_endpoint: String,
    /// JWKS endpoint URL.
    pub jwks_uri: String,
    /// Optional userinfo endpoint URL.
    #[serde(default)]
    pub userinfo_endpoint: Option<String>,
    /// Optional advertised ID token signing algorithms.
    #[serde(default)]
    pub id_token_signing_alg_values_supported: Option<Vec<String>>,
    /// Optional advertised token endpoint client authentication methods
    /// (`client_secret_basic`, `client_secret_post`, etc., `#14488` #7).
    #[serde(default)]
    pub token_endpoint_auth_methods_supported: Option<Vec<String>>,
    /// Where the provider ends its sessions (RP-Initiated Logout's `end_session_endpoint`), when
    /// it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_session_endpoint: Option<String>,
}

/// Resolves the intersection of provider-advertised algorithms and `ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHMS`.
pub fn resolve_allowed_id_token_algorithms(advertised: Option<&[String]>) -> Vec<String> {
    let Some(list) = advertised else {
        return vec!["RS256".to_string()];
    };
    let mut allowed = Vec::new();
    for alg in list {
        if ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHMS.contains(&alg.as_str())
            && !allowed.iter().any(|existing| existing == alg)
        {
            allowed.push(alg.clone());
        }
    }
    allowed
}

/// HTTP response returned by `OidcHttpFetcher`.
#[derive(Debug, Clone)]
pub struct OidcHttpResponse {
    /// HTTP status code.
    pub status: u16,
    /// Response body bytes.
    pub body: Vec<u8>,
}

/// Pluggable SSRF-guarded HTTP fetcher for OIDC discovery, JWKS, token, and userinfo calls.
#[async_trait]
pub trait OidcHttpFetcher: Send + Sync + std::fmt::Debug {
    /// Executes an HTTP GET or POST with SSRF validation.
    async fn fetch(
        &self,
        method: Method,
        url: &str,
        headers: HeaderMap,
        body: Option<Bytes>,
    ) -> Result<OidcHttpResponse, AuthError>;
}

/// Production `OidcHttpFetcher` backed by `ou-http-kit` SSRF policy + DNS pinning.
#[derive(Debug, Clone)]
pub struct SsrfGuardedOidcHttpFetcher {
    /// SSRF validation policy (loopback/link-local/IMDS always blocked; private allowed only if configured).
    pub policy: SsrfPolicy,
    /// Retry / timeout / max response size config.
    pub retry: RetryConfig,
}

impl Default for SsrfGuardedOidcHttpFetcher {
    fn default() -> Self {
        Self {
            policy: SsrfPolicy {
                allowed_protocols: vec!["https".to_string(), "http".to_string()],
                allow_private_networks: false,
                allowlist: Vec::new(),
                opaque_errors: false,
            },
            retry: RetryConfig::default(),
        }
    }
}

impl SsrfGuardedOidcHttpFetcher {
    /// Builds an OIDC fetcher from the server environment matching Node's `EgressGuard.ts`:
    /// private networks (RFC 1918 / ULA / CGNAT) stay reachable on self-hosted installs and
    /// are blocked only when `BILLING_ENABLED=true` or `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true`
    /// (`#14488` Finding 2). Loopback, link-local, and cloud metadata IPs remain always blocked.
    pub fn from_env(env: &EnvSource) -> Self {
        let billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, &mut Vec::new());
        let block_private = env.parse_switch(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            false,
            false,
            &mut Vec::new(),
        );
        let blocks_private = billing_enabled || block_private;
        Self {
            policy: SsrfPolicy {
                allowed_protocols: vec!["https".to_string(), "http".to_string()],
                allow_private_networks: !blocks_private,
                allowlist: Vec::new(),
                // Where private addresses are refused, a host that does not resolve, resolves to
                // no address or to one refused is answered alike (Node's `EgressGuard`), so the
                // answer says nothing of the names and addresses of the server's own network.
                opaque_errors: blocks_private,
            },
            retry: RetryConfig::default(),
        }
    }

    /// Validates a URL and resolved IPs against `self.policy` (exposed for direct egress checks).
    pub fn validate_target(
        &self,
        raw_url: &str,
        resolved_ips: &[IpAddr],
    ) -> Result<Url, AuthError> {
        self.policy
            .validate_url_and_ips(raw_url, resolved_ips)
            .map_err(AuthError::from)
    }
}

#[async_trait]
impl OidcHttpFetcher for SsrfGuardedOidcHttpFetcher {
    async fn fetch(
        &self,
        method: Method,
        raw_url: &str,
        headers: HeaderMap,
        body: Option<Bytes>,
    ) -> Result<OidcHttpResponse, AuthError> {
        let parsed = Url::parse(raw_url)
            .map_err(|e| AuthError::BadData(format!("Invalid OIDC URL: {e}")))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| AuthError::BadData("OIDC URL missing host.".to_string()))?;
        let bare = host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(host);
        let port = parsed.port_or_known_default().unwrap_or(443);

        let opaque = self.policy.opaque_errors;
        let unreachable =
            || AuthError::BadData(format!("OIDC provider host {bare} could not be reached."));
        let resolved_ips: Vec<IpAddr> = if let Ok(ip) = bare.parse::<IpAddr>() {
            vec![ip]
        } else {
            match tokio::net::lookup_host((bare, port)).await {
                Ok(found) => found.map(|sa| sa.ip()).collect(),
                Err(_) if opaque => return Err(unreachable()),
                Err(e) => {
                    return Err(AuthError::ServiceUnavailable(format!(
                        "Failed to resolve OIDC host '{bare}': {e}"
                    )))
                }
            }
        };

        let resp = send_pinned_request(
            &self.policy,
            &self.retry,
            method,
            raw_url,
            resolved_ips,
            headers,
            body,
        )
        .await
        .map_err(|error| match error {
            ou_http_kit::client::HttpClientError::Ssrf(_) if opaque => unreachable(),
            other => AuthError::from(other),
        })?;
        Ok(OidcHttpResponse {
            status: resp.status.as_u16(),
            body: resp.body.to_vec(),
        })
    }
}

/// JSON Web Key Set (`jwks_uri` response).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JwkSet {
    /// List of public JWKs.
    pub keys: Vec<Jwk>,
}

/// Single JSON Web Key supporting RSA, EC (P-256/P-384/P-521), and OKP (Ed25519).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Jwk {
    /// Key type (`"RSA"`, `"EC"`, `"OKP"`).
    pub kty: String,
    /// Optional Key ID.
    #[serde(default)]
    pub kid: Option<String>,
    /// Optional intended use (`"sig"`).
    #[serde(rename = "use", default)]
    pub key_use: Option<String>,
    /// Optional JWS algorithm hint.
    #[serde(default)]
    pub alg: Option<String>,
    /// RSA modulus (base64url).
    #[serde(default)]
    pub n: Option<String>,
    /// RSA public exponent (base64url).
    #[serde(default)]
    pub e: Option<String>,
    /// EC / OKP curve name (`"P-256"`, `"P-384"`, `"P-521"`, `"Ed25519"`).
    #[serde(default)]
    pub crv: Option<String>,
    /// EC / OKP X coordinate (base64url).
    #[serde(default)]
    pub x: Option<String>,
    /// EC Y coordinate (base64url).
    #[serde(default)]
    pub y: Option<String>,
}

/// Options for validating an asymmetric OIDC ID token.
#[derive(Debug, Clone)]
pub struct IdTokenValidation<'a> {
    /// Allowed asymmetric signing algorithms (must all be in `ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHMS`).
    pub allowed_algs: &'a [String],
    /// Expected `iss` values (at least one must match exactly; if empty, issuer check is delegated).
    pub expected_issuers: &'a [&'a str],
    /// Expected `aud` (`client_id`).
    pub expected_audience: &'a str,
    /// Expected `nonce` (if `Some`, checked in constant time).
    pub expected_nonce: Option<&'a str>,
    /// Clock tolerance in seconds (default `60`).
    pub clock_tolerance_seconds: i64,
    /// Current time (for deterministic tests).
    pub now: Option<DateTime<Utc>>,
}

/// Strictly verifies an asymmetric JWS ID token against `jwks` using `aws-lc-rs`.
///
/// Explicitly rejects `alg == "none"`, `HS256`/`HS384`/`HS512`, or any algorithm not in
/// `ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHMS` & `validation.allowed_algs`.
pub fn verify_asymmetric_id_token(
    id_token: &str,
    jwks: &JwkSet,
    validation: &IdTokenValidation<'_>,
) -> Result<Map<String, Value>, AuthError> {
    verify_id_token_and_alg(id_token, jwks, validation).map(|(claims, _)| claims)
}

/// [`verify_asymmetric_id_token`], answering the algorithm the token was
/// signed with too.
fn verify_id_token_and_alg(
    id_token: &str,
    jwks: &JwkSet,
    validation: &IdTokenValidation<'_>,
) -> Result<(Map<String, Value>, String), AuthError> {
    let mut parts = id_token.split('.');
    let header_b64 = parts
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AuthError::BadData("Malformed ID token: missing header.".to_string()))?;
    let payload_b64 = parts
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AuthError::BadData("Malformed ID token: missing payload.".to_string()))?;
    let sig_b64 = parts
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AuthError::BadData("Malformed ID token: missing signature.".to_string()))?;
    if parts.next().is_some() {
        return Err(AuthError::BadData(
            "Malformed ID token: unexpected trailing segment.".to_string(),
        ));
    }

    let header_bytes = URL_SAFE_NO_PAD
        .decode(header_b64)
        .map_err(|_| AuthError::BadData("Invalid ID token header encoding.".to_string()))?;
    let header: Map<String, Value> = serde_json::from_slice(&header_bytes)
        .map_err(|_| AuthError::BadData("Invalid ID token header JSON.".to_string()))?;

    let alg = header
        .get("alg")
        .and_then(Value::as_str)
        .ok_or_else(|| AuthError::BadData("ID token header missing alg.".to_string()))?;

    if !ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHMS.contains(&alg)
        || !validation.allowed_algs.iter().any(|a| a == alg)
    {
        return Err(AuthError::BadData(format!(
            "Disallowed ID token signing algorithm '{alg}'."
        )));
    }

    let kid = header.get("kid").and_then(Value::as_str);
    let signature_bytes = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|_| AuthError::BadData("Invalid ID token signature encoding.".to_string()))?;
    let signing_input = format!("{header_b64}.{payload_b64}");

    let candidates: Vec<&Jwk> = jwks
        .keys
        .iter()
        .filter(|k| {
            k.key_use.as_deref().is_none_or(|u| u == "sig")
                && kid.is_none_or(|wanted| k.kid.as_deref() == Some(wanted))
        })
        .collect();

    if candidates.is_empty() {
        return Err(AuthError::BadData(
            "No matching public signing key found in JWKS.".to_string(),
        ));
    }

    let mut verified = false;
    for jwk in candidates {
        if verify_jws_with_jwk(alg, jwk, signing_input.as_bytes(), &signature_bytes) {
            verified = true;
            break;
        }
    }
    if !verified {
        return Err(AuthError::BadData(
            "ID token cryptographic signature verification failed.".to_string(),
        ));
    }

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| AuthError::BadData("Invalid ID token payload encoding.".to_string()))?;
    let claims: Map<String, Value> = serde_json::from_slice(&payload_bytes)
        .map_err(|_| AuthError::BadData("Invalid ID token payload JSON.".to_string()))?;

    let now_ts = validation.now.unwrap_or_else(Utc::now).timestamp();
    let skew = validation.clock_tolerance_seconds.max(0);

    // Its times as JSON numbers, as openid-client and jsonwebtoken read
    // them: a fraction is one; a string is not, and is refused rather than
    // read as no limit.
    let Some(exp) = numeric_claim(&claims, "exp")? else {
        return Err(AuthError::BadData(
            "ID token missing exp claim.".to_string(),
        ));
    };
    if (now_ts - skew) as f64 >= exp {
        return Err(AuthError::BadData("ID token has expired.".to_string()));
    }
    if let Some(nbf) = numeric_claim(&claims, "nbf")? {
        if nbf > (now_ts + skew) as f64 {
            return Err(AuthError::BadData("ID token is not valid yet.".to_string()));
        }
    }

    if !validation.expected_issuers.is_empty() {
        let iss = claims
            .get("iss")
            .and_then(Value::as_str)
            .ok_or_else(|| AuthError::BadData("ID token missing iss claim.".to_string()))?;
        let tid = claims.get("tid").and_then(Value::as_str);
        let issuer_matches = validation.expected_issuers.iter().any(|&expected| {
            if expected == iss {
                return true;
            }
            // Entra / Azure AD multi-tenant discovery returns `.../{tenantid}/v2.0` (#14488 #16).
            if expected.contains("{tenantid}") {
                if let Some(tenant_id) = tid.filter(|t| !t.is_empty()) {
                    return expected.replace("{tenantid}", tenant_id) == iss;
                }
            }
            false
        });
        if !issuer_matches {
            return Err(AuthError::BadData(format!(
                "ID token issuer '{iss}' does not match expected issuer."
            )));
        }
    }

    // Audience check (OIDC Core §3.1.3.7): string or array of strings; if array with >1, azp must match.
    let aud_ok = match claims.get("aud") {
        Some(Value::String(s)) => s == validation.expected_audience,
        Some(Value::Array(arr)) => {
            let contains = arr
                .iter()
                .any(|v| v.as_str() == Some(validation.expected_audience));
            if !contains {
                false
            } else if arr.len() > 1 {
                claims.get("azp").and_then(Value::as_str) == Some(validation.expected_audience)
            } else {
                true
            }
        }
        _ => false,
    };
    if !aud_ok {
        return Err(AuthError::BadData(
            "ID token audience does not match client_id.".to_string(),
        ));
    }

    if let Some(expected_nonce) = validation.expected_nonce {
        let presented = claims
            .get("nonce")
            .and_then(Value::as_str)
            .ok_or_else(|| AuthError::BadData("ID token missing nonce claim.".to_string()))?;
        if !bool::from(presented.as_bytes().ct_eq(expected_nonce.as_bytes())) {
            return Err(AuthError::BadData("ID token nonce mismatch.".to_string()));
        }
    }

    Ok((claims, alg.to_string()))
}

/// What openid-client's `tokenHash.validate` asks of an ID token's
/// `at_hash` when the token endpoint also answered an access token: the
/// base64url of the left half of the access token's hash, by the hash the
/// token's signing algorithm uses (an Ed25519 signature's is SHA-512).
fn check_access_token_hash(
    claims: &Map<String, Value>,
    alg: &str,
    access_token: Option<&str>,
) -> Result<(), AuthError> {
    let (Some(claimed), Some(access_token)) = (claims.get("at_hash"), access_token) else {
        return Ok(());
    };
    let claimed = claimed
        .as_str()
        .filter(|claimed| !claimed.is_empty())
        .ok_or_else(|| AuthError::BadData("at_hash must be a non-empty string".to_string()))?;
    let digest = match alg {
        "RS256" | "PS256" | "ES256" => Sha256::digest(access_token).to_vec(),
        "RS384" | "PS384" | "ES384" => Sha384::digest(access_token).to_vec(),
        _ => Sha512::digest(access_token).to_vec(),
    };
    let expected = URL_SAFE_NO_PAD.encode(&digest[..digest.len() / 2]);
    if claimed != expected {
        return Err(AuthError::BadData(format!(
            "at_hash mismatch, expected {expected}, got: {claimed}"
        )));
    }
    Ok(())
}

/// The longest ID token Continue with Google and Sign in with Microsoft
/// read (`RemoteJwtVerifier`'s `MAX_TOKEN_LENGTH`).
const MAX_PROVIDER_TOKEN_LENGTH: usize = 16 * 1024;

/// The keys of `jwks` that may have signed a Google or Microsoft ID token,
/// as `RemoteJwtVerifier` picks them: the token is signed with RS256 and
/// names its key, and the key is one of the set's RSA signing keys by that
/// ID. A token that breaks a rule is refused with Node's words for it.
pub fn provider_signing_keys(id_token: &str, jwks: &JwkSet) -> Result<JwkSet, String> {
    if id_token.is_empty() || id_token.len() > MAX_PROVIDER_TOKEN_LENGTH {
        return Err("The token is missing or malformed.".to_string());
    }
    let header = match id_token.find('.') {
        Some(end) if end > 0 => &id_token[..end],
        _ => return Err("The token is malformed.".to_string()),
    };
    let header: Map<String, Value> = URL_SAFE_NO_PAD
        .decode(header)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| "The token header is malformed.".to_string())?;
    if header.get("alg").and_then(Value::as_str) != Some("RS256") {
        return Err("The token is not signed with RS256.".to_string());
    }
    let kid = header
        .get("kid")
        .and_then(Value::as_str)
        .filter(|kid| !kid.is_empty())
        .ok_or_else(|| "The token does not name its key.".to_string())?;
    let keys: Vec<Jwk> = jwks
        .keys
        .iter()
        .filter(|key| {
            key.kty == "RSA"
                && key.kid.as_deref() == Some(kid)
                && key.n.is_some()
                && key.e.is_some()
                && key
                    .key_use
                    .as_deref()
                    .is_none_or(|key_use| key_use == "sig")
        })
        .cloned()
        .collect();
    if keys.is_empty() {
        return Err("The token is signed with an unknown key.".to_string());
    }
    Ok(JwkSet { keys })
}

/// A time claim as a JSON number, or `None` when absent; one that is there
/// but is not a number is refused (openid-client: "must be a JSON numeric value").
fn numeric_claim(claims: &Map<String, Value>, name: &str) -> Result<Option<f64>, AuthError> {
    let Some(value) = claims.get(name) else {
        return Ok(None);
    };
    match value.as_f64() {
        Some(number) => Ok(Some(number)),
        None => Err(AuthError::BadData(format!(
            "JWT {name} claim must be a JSON numeric value"
        ))),
    }
}

fn verify_jws_with_jwk(alg: &str, jwk: &Jwk, message: &[u8], signature: &[u8]) -> bool {
    match (alg, jwk.kty.as_str()) {
        ("RS256" | "RS384" | "RS512" | "PS256" | "PS384" | "PS512", "RSA") => {
            let (Some(n_b64), Some(e_b64)) = (jwk.n.as_deref(), jwk.e.as_deref()) else {
                return false;
            };
            let (Ok(n), Ok(e)) = (URL_SAFE_NO_PAD.decode(n_b64), URL_SAFE_NO_PAD.decode(e_b64))
            else {
                return false;
            };
            let der = encode_rsa_pkcs1_public_key_der(&n, &e);
            let verifier = match alg {
                "RS256" => &RSA_PKCS1_2048_8192_SHA256,
                "RS384" => &RSA_PKCS1_2048_8192_SHA384,
                "RS512" => &RSA_PKCS1_2048_8192_SHA512,
                "PS256" => &RSA_PSS_2048_8192_SHA256,
                "PS384" => &RSA_PSS_2048_8192_SHA384,
                _ => &RSA_PSS_2048_8192_SHA512,
            };
            UnparsedPublicKey::new(verifier, &der)
                .verify(message, signature)
                .is_ok()
        }
        ("ES256" | "ES384" | "ES512", "EC") => {
            let expected_crv = match alg {
                "ES256" => ("P-256", 32usize),
                "ES384" => ("P-384", 48usize),
                _ => ("P-521", 66usize),
            };
            if jwk.crv.as_deref() != Some(expected_crv.0) {
                return false;
            }
            let (Some(x_b64), Some(y_b64)) = (jwk.x.as_deref(), jwk.y.as_deref()) else {
                return false;
            };
            let (Ok(x), Ok(y)) = (URL_SAFE_NO_PAD.decode(x_b64), URL_SAFE_NO_PAD.decode(y_b64))
            else {
                return false;
            };
            if x.len() != expected_crv.1 || y.len() != expected_crv.1 {
                return false;
            }
            let mut point = Vec::with_capacity(1 + x.len() + y.len());
            point.push(0x04);
            point.extend_from_slice(&x);
            point.extend_from_slice(&y);
            let verifier = match alg {
                "ES256" => &ECDSA_P256_SHA256_FIXED,
                "ES384" => &ECDSA_P384_SHA384_FIXED,
                _ => &ECDSA_P521_SHA512_FIXED,
            };
            UnparsedPublicKey::new(verifier, &point)
                .verify(message, signature)
                .is_ok()
        }
        ("EdDSA", "OKP") => {
            if jwk.crv.as_deref() != Some("Ed25519") {
                return false;
            }
            let Some(x_b64) = jwk.x.as_deref() else {
                return false;
            };
            let Ok(x) = URL_SAFE_NO_PAD.decode(x_b64) else {
                return false;
            };
            UnparsedPublicKey::new(&ED25519, &x)
                .verify(message, signature)
                .is_ok()
        }
        _ => false,
    }
}

/// What the provider's userinfo says of the ID token's `subject`, read with
/// `access_token`: nothing when it cannot be asked, fails, or answers about
/// anyone else (openid-client's "userinfo sub mismatch").
async fn fetch_userinfo(
    fetcher: &dyn OidcHttpFetcher,
    userinfo_url: &str,
    access_token: &str,
    subject: Option<&Value>,
) -> Option<Map<String, Value>> {
    let bearer = HeaderValue::from_str(&format!("Bearer {access_token}")).ok()?;
    let mut headers = HeaderMap::new();
    headers.insert(http::header::AUTHORIZATION, bearer);
    let answer = fetcher
        .fetch(Method::GET, userinfo_url, headers, None)
        .await
        .ok()
        .filter(|answer| (200..300).contains(&answer.status))?;
    serde_json::from_slice::<Map<String, Value>>(&answer.body)
        .ok()
        .filter(|userinfo| userinfo.get("sub") == subject)
}

/// Complete OIDC discovery -> token exchange -> JWKS verify -> optional userinfo fallback pipeline.
#[derive(Clone)]
pub struct OidcCallbackOutcome {
    /// Verified email address.
    pub email: String,
    /// Email verification verdict read from the claims that supplied `email`.
    pub email_verification: ProviderEmailVerification,
    /// Optional display name.
    pub name: Option<String>,
    /// Verified issuer URL.
    pub issuer: String,
    /// Raw verified ID token string (for OIDC RP-initiated logout `id_token_hint`).
    pub id_token: String,
    /// Raw merged claims map.
    pub claims: Map<String, Value>,
    /// Optional `auth_time` (for Sign In Again verification).
    pub auth_time: Option<DateTime<Utc>>,
    /// The provider's discovery's `end_session_endpoint`, when it named one (`OIDCUtil.getEndSessionEndpoint`).
    pub end_session_endpoint: Option<String>,
}

/// The ID token is a credential, and its claims say more than a log needs: neither is printed.
impl std::fmt::Debug for OidcCallbackOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcCallbackOutcome")
            .field("email", &self.email)
            .field("email_verification", &self.email_verification)
            .field("name", &self.name)
            .field("issuer", &self.issuer)
            .field("auth_time", &self.auth_time)
            .finish_non_exhaustive()
    }
}

/// Completes an OIDC discovery URL lacking `/.well-known/` just as `openid-client`'s
/// `Issuer.discover` does (`#14488` Finding 16).
pub fn normalize_oidc_discovery_url(discovery_url: &str) -> String {
    let trimmed = discovery_url.trim();
    if trimmed.contains("/.well-known/") {
        trimmed.to_string()
    } else {
        format!(
            "{}/.well-known/openid-configuration",
            trimmed.trim_end_matches('/')
        )
    }
}

/// Chooses between `client_secret_basic` (HTTP Basic, default per OIDC Core §9 / openid-client)
/// and `client_secret_post` based on `token_endpoint_auth_methods_supported` (`#14488` #7).
fn should_use_client_secret_post(advertised: Option<&[String]>) -> bool {
    let Some(methods) = advertised else {
        return false;
    };
    !methods.iter().any(|m| m == "client_secret_basic")
        && methods.iter().any(|m| m == "client_secret_post")
}

/// The provider's discovery document, fetched from its `discoveryURL` as
/// openid-client's `Issuer.discover` does (SSRF-guarded by `fetcher`).
pub async fn discover_oidc_provider(
    fetcher: &dyn OidcHttpFetcher,
    discovery_url: &str,
) -> Result<OidcDiscoveryDocument, AuthError> {
    let resolved_url = normalize_oidc_discovery_url(discovery_url);
    let disc_resp = fetcher
        .fetch(Method::GET, &resolved_url, HeaderMap::new(), None)
        .await?;
    if !(200..300).contains(&disc_resp.status) {
        return Err(AuthError::BadData(format!(
            "OIDC discovery failed with HTTP {}.",
            disc_resp.status
        )));
    }
    serde_json::from_slice(&disc_resp.body)
        .map_err(|_| AuthError::BadData("Invalid OIDC discovery JSON document.".to_string()))
}

/// Executes OIDC discovery, code exchange, strict asymmetric ID token verification, and userinfo lookup.
#[allow(clippy::too_many_arguments)]
pub async fn complete_oidc_code_exchange(
    fetcher: &dyn OidcHttpFetcher,
    discovery_url: &str,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    code: &str,
    code_verifier: &str,
    expected_nonce: &str,
    email_claim_name: &str,
    now: Option<DateTime<Utc>>,
) -> Result<OidcCallbackOutcome, AuthError> {
    complete_oidc_code_exchange_with_name_claim(
        fetcher,
        discovery_url,
        client_id,
        client_secret,
        redirect_uri,
        code,
        code_verifier,
        expected_nonce,
        email_claim_name,
        None,
        now,
    )
    .await
}

/// Like [`complete_oidc_code_exchange`], also honoring a provider-configured `name_claim_name`
/// before falling back to `name` or `given_name` + `family_name` (`#14488` Finding 16).
#[allow(clippy::too_many_arguments)]
pub async fn complete_oidc_code_exchange_with_name_claim(
    fetcher: &dyn OidcHttpFetcher,
    discovery_url: &str,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    code: &str,
    code_verifier: &str,
    expected_nonce: &str,
    email_claim_name: &str,
    name_claim_name: Option<&str>,
    now: Option<DateTime<Utc>>,
) -> Result<OidcCallbackOutcome, AuthError> {
    // 1. Discovery (SSRF-guarded)
    let discovery = discover_oidc_provider(fetcher, discovery_url).await?;

    let allowed_algs = resolve_allowed_id_token_algorithms(
        discovery.id_token_signing_alg_values_supported.as_deref(),
    );
    if allowed_algs.is_empty() {
        return Err(AuthError::BadData(
            "OIDC provider advertises no allowed asymmetric ID token signing algorithms."
                .to_string(),
        ));
    }

    // 2. Token endpoint exchange (SSRF-guarded): HTTP Basic (`client_secret_basic`) by default,
    // or form body (`client_secret_post`) when discovery omits `client_secret_basic` (#14488 #7).
    let use_post =
        should_use_client_secret_post(discovery.token_endpoint_auth_methods_supported.as_deref());
    let (token_headers, form_body) = {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        serializer
            .append_pair("grant_type", "authorization_code")
            .append_pair("code", code)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("code_verifier", code_verifier);
        let mut token_headers = HeaderMap::new();
        token_headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        if use_post {
            serializer
                .append_pair("client_id", client_id)
                .append_pair("client_secret", client_secret);
        } else {
            let encoded_id: String =
                url::form_urlencoded::byte_serialize(client_id.as_bytes()).collect();
            let encoded_secret: String =
                url::form_urlencoded::byte_serialize(client_secret.as_bytes()).collect();
            let credentials = STANDARD.encode(format!("{encoded_id}:{encoded_secret}"));
            if let Ok(auth_header) = HeaderValue::from_str(&format!("Basic {credentials}")) {
                token_headers.insert(http::header::AUTHORIZATION, auth_header);
            }
        }
        (token_headers, serializer.finish())
    };
    let token_resp = fetcher
        .fetch(
            Method::POST,
            &discovery.token_endpoint,
            token_headers,
            Some(Bytes::from(form_body)),
        )
        .await?;
    if !(200..300).contains(&token_resp.status) {
        return Err(AuthError::BadData(format!(
            "OIDC token endpoint refused authorization code (HTTP {}).",
            token_resp.status
        )));
    }
    let token_json: Map<String, Value> = serde_json::from_slice(&token_resp.body)
        .map_err(|_| AuthError::BadData("Invalid OIDC token response JSON.".to_string()))?;
    let id_token = token_json
        .get("id_token")
        .and_then(Value::as_str)
        .ok_or_else(|| AuthError::BadData("OIDC token response missing id_token.".to_string()))?
        .to_string();
    let access_token = token_json
        .get("access_token")
        .and_then(Value::as_str)
        .map(ToString::to_string);

    // 3. JWKS fetch (SSRF-guarded) & strict asymmetric ID token verification
    let jwks_resp = fetcher
        .fetch(Method::GET, &discovery.jwks_uri, HeaderMap::new(), None)
        .await?;
    if !(200..300).contains(&jwks_resp.status) {
        return Err(AuthError::BadData(format!(
            "OIDC JWKS fetch failed with HTTP {}.",
            jwks_resp.status
        )));
    }
    let jwks: JwkSet = serde_json::from_slice(&jwks_resp.body)
        .map_err(|_| AuthError::BadData("Invalid OIDC JWKS JSON.".to_string()))?;

    let (claims, alg) = verify_id_token_and_alg(
        &id_token,
        &jwks,
        &IdTokenValidation {
            allowed_algs: &allowed_algs,
            expected_issuers: &[discovery.issuer.as_str()],
            expected_audience: client_id,
            expected_nonce: Some(expected_nonce),
            clock_tolerance_seconds: ID_TOKEN_CLOCK_TOLERANCE_SECONDS,
            now,
        },
    )?;

    // openid-client requires an ID token to say when it was issued, as a
    // JSON number (validateJWT), and holds its at_hash, when it has one,
    // to the access token the token endpoint answered (validateIdToken).
    if numeric_claim(&claims, "iat")?.is_none() {
        return Err(AuthError::BadData(
            "missing required JWT property iat".to_string(),
        ));
    }
    check_access_token_hash(&claims, &alg, access_token.as_deref())?;

    // As openid-client checks an ID token (OIDC.ts signs in through it): it
    // names its subject, and an authorized party, whenever there is one, is
    // this client (OIDC Core §3.1.3.7 step 5) - a token issued to another
    // party is not this client's sign-in.
    if !claims.contains_key("sub") {
        return Err(AuthError::BadData(
            "ID token missing sub claim.".to_string(),
        ));
    }
    if claims
        .get("azp")
        .is_some_and(|azp| azp.as_str() != Some(client_id))
    {
        return Err(AuthError::BadData(
            "ID token authorized party (azp) is not this client.".to_string(),
        ));
    }

    // 4. Extract email (falling back to userinfo if absent in ID token)
    let email_in_id_token = claims
        .get(email_claim_name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    // OIDC.ts asks userinfo only for what the ID token lacks, and a userinfo
    // that fails - no endpoint, an error, an answer about someone else -
    // leaves it missing.
    let (email, email_source_claims) = match email_in_id_token {
        Some(email) => (Some(email), claims.clone()),
        None => {
            let userinfo = match (
                discovery.userinfo_endpoint.as_deref(),
                access_token.as_deref(),
            ) {
                (Some(userinfo_url), Some(at)) => {
                    fetch_userinfo(fetcher, userinfo_url, at, claims.get("sub")).await
                }
                _ => None,
            };
            let userinfo = userinfo.unwrap_or_default();
            let found = userinfo
                .get(email_claim_name)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            (found, userinfo)
        }
    };
    let email = email.ok_or_else(|| {
        AuthError::BadData(format!(
            "{OIDC_RESPONSE_REFUSAL} a usable '{email_claim_name}' claim"
        ))
    })?;
    if !is_valid_email(&email) {
        return Err(AuthError::BadData(format!(
            "{OIDC_RESPONSE_REFUSAL} a valid email address"
        )));
    }

    let email_verification =
        OidcEmailVerification::read(email_claim_name, email_source_claims.get("email_verified"));

    let name = extract_oidc_name(&email_source_claims, name_claim_name)
        .or_else(|| extract_oidc_name(&claims, name_claim_name));
    let auth_time = claims
        .get("auth_time")
        .and_then(Value::as_i64)
        .filter(|&v| v > 0)
        .and_then(|s| DateTime::from_timestamp(s, 0));

    let resolved_issuer = claims
        .get("iss")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .unwrap_or(discovery.issuer);
    let end_session_endpoint = discovery
        .end_session_endpoint
        .filter(|endpoint| !endpoint.is_empty());

    Ok(OidcCallbackOutcome {
        email: email.to_ascii_lowercase(),
        email_verification,
        name,
        issuer: resolved_issuer,
        id_token,
        claims,
        auth_time,
        end_session_endpoint,
    })
}

fn extract_oidc_name(
    claims: &Map<String, Value>,
    configured_claim: Option<&str>,
) -> Option<String> {
    if let Some(claim_key) = configured_claim.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(val) = claims
            .get(claim_key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val.to_string());
        }
    }
    if let Some(full) = claims
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(full.to_string());
    }
    let given = claims
        .get("given_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let family = claims
        .get("family_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (given, family) {
        (Some(g), Some(f)) => Some(format!("{g} {f}")),
        (Some(g), None) => Some(g.to_string()),
        (None, Some(f)) => Some(f.to_string()),
        (None, None) => None,
    }
}

/// Whether `raw` (whitespace around it aside) is one email address, as
/// Node's `Email.isValid` reads one (`ONE_EMAIL_ADDRESS`, Email.ts): an RFC
/// 5322 dot-atom or quoted local part, `@`, and dotted labels or a bracketed
/// literal, at most 254 characters, all ASCII. A list, a display name with
/// an address, or text around one is not read as whichever address sits
/// inside it.
pub fn is_valid_email(raw: &str) -> bool {
    let value = raw.trim();
    if value.is_empty() || value.len() > 254 {
        return false;
    }
    // A quoted local part may hold an "@"; the domain never does.
    let Some((local, domain)) = value.rsplit_once('@') else {
        return false;
    };
    is_email_local_part(local) && is_email_domain(domain)
}

fn is_email_local_part(local: &str) -> bool {
    let Some(quoted) = local.strip_prefix('"') else {
        return local.split('.').all(|atom| {
            !atom.is_empty()
                && atom
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+/=?^_`{|}~-".contains(&b))
        });
    };
    let Some(inner) = quoted.strip_suffix('"') else {
        return false;
    };
    let mut bytes = inner.bytes();
    while let Some(b) = bytes.next() {
        let allowed = match b {
            b'\\' => matches!(bytes.next(), Some(0x01..=0x09 | 0x0b | 0x0c | 0x0e..=0x7f)),
            _ => {
                matches!(b, 0x01..=0x08 | 0x0b | 0x0c | 0x0e..=0x1f | 0x21 | 0x23..=0x5b | 0x5d..=0x7f)
            }
        };
        if !allowed {
            return false;
        }
    }
    true
}

fn is_email_domain(domain: &str) -> bool {
    if let Some(literal) = domain.strip_prefix('[') {
        return literal.strip_suffix(']').is_some_and(|inner| {
            (1..=64).contains(&inner.len())
                && inner
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b":._-".contains(&b))
        });
    }
    domain.contains('.')
        && domain.split('.').all(|label| {
            label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && label
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_alphanumeric())
                && label
                    .bytes()
                    .last()
                    .is_some_and(|b| b.is_ascii_alphanumeric())
        })
}

// ============================================================================
// 4. OidcEmailVerification & OidcEmailVerificationGate (GHSA-8gwc-w386-fh6w)
// ============================================================================

/// Standard OIDC email claim name.
pub const STANDARD_EMAIL_CLAIM: &str = "email";

/// Reason code sent on mobile deep link when OIDC email is unverified.
pub const PROVIDER_EMAIL_NOT_VERIFIED_ERROR: &str = "provider_email_not_verified";

/// Web refusal title when OIDC email is unverified.
pub const PROVIDER_EMAIL_NOT_VERIFIED_TITLE: &str =
    "Your identity provider did not confirm your email address.";

/// Web refusal message when OIDC email is unverified.
pub const PROVIDER_EMAIL_NOT_VERIFIED_MESSAGE: &str =
    "OneUptime signs you in with the email address your identity provider sends, once your identity provider says it has verified it. Verify your email address with your identity provider, or ask your administrator to mark it verified there, then sign in again.";

/// Verdict of inspecting the `email_verified` claim alongside `email`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderEmailVerification {
    /// `email_verified` is `true` / `1` / `"true"` / `"1"`.
    Verified,
    /// `email_verified` is `false` / `0` / `"false"` / `"0"`.
    Unverified,
    /// Present with an unreadable / non-boolean value.
    Unreadable,
    /// Absent / `null`, OR email came from a non-standard claim (`upn`, `preferred_username`).
    NotStated,
}

/// Pure evaluator matching `OidcEmailVerification.ts`.
#[derive(Debug, Clone, Copy)]
pub struct OidcEmailVerification;

impl OidcEmailVerification {
    /// Evaluates `email_verified` for `email_claim_name`.
    pub fn read(
        email_claim_name: &str,
        email_verified: Option<&Value>,
    ) -> ProviderEmailVerification {
        if email_claim_name != STANDARD_EMAIL_CLAIM {
            return ProviderEmailVerification::NotStated;
        }
        match email_verified {
            None | Some(Value::Null) => ProviderEmailVerification::NotStated,
            Some(Value::Bool(true)) => ProviderEmailVerification::Verified,
            Some(Value::Bool(false)) => ProviderEmailVerification::Unverified,
            Some(Value::Number(n)) if n.as_i64() == Some(1) => ProviderEmailVerification::Verified,
            Some(Value::Number(n)) if n.as_i64() == Some(0) => {
                ProviderEmailVerification::Unverified
            }
            Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
                "true" | "1" => ProviderEmailVerification::Verified,
                "false" | "0" => ProviderEmailVerification::Unverified,
                _ => ProviderEmailVerification::Unreadable,
            },
            _ => ProviderEmailVerification::Unreadable,
        }
    }

    /// Returns `true` when sign-in MUST be refused (`Unverified` or `Unreadable`).
    pub const fn refuses_sign_in(verification: ProviderEmailVerification) -> bool {
        matches!(
            verification,
            ProviderEmailVerification::Unverified | ProviderEmailVerification::Unreadable
        )
    }
}

/// Gate response produced when an OIDC provider sends an unverified/unreadable standard `email`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcEmailGateRefusal {
    /// Stable error code (`"provider_email_not_verified"`).
    pub error: &'static str,
    /// Human-readable title.
    pub title: &'static str,
    /// Human-readable message.
    pub message: &'static str,
}

/// Gate matching `OidcEmailVerificationGate.ts`.
#[derive(Debug, Clone, Copy)]
pub struct OidcEmailVerificationGate;

impl OidcEmailVerificationGate {
    /// Checks `verification` and returns `Some(OidcEmailGateRefusal)` if sign-in must stop.
    pub fn check(verification: ProviderEmailVerification) -> Option<OidcEmailGateRefusal> {
        if OidcEmailVerification::refuses_sign_in(verification) {
            Some(OidcEmailGateRefusal {
                error: PROVIDER_EMAIL_NOT_VERIFIED_ERROR,
                title: PROVIDER_EMAIL_NOT_VERIFIED_TITLE,
                message: PROVIDER_EMAIL_NOT_VERIFIED_MESSAGE,
            })
        } else {
            None
        }
    }
}

// ============================================================================
// 5. Continue with Google, Sign in with Microsoft & Shared Account Gate
// ============================================================================

/// Configuration for Continue with Google.
#[derive(Clone)]
pub struct GoogleSignInConfig {
    /// Google OAuth 2.0 Client ID.
    pub client_id: String,
    /// Google OAuth 2.0 Client Secret.
    pub client_secret: String,
    /// Callback redirect URI (`{identity_address}/google/callback`).
    pub redirect_uri: String,
}

/// The client secret is not printed.
impl std::fmt::Debug for GoogleSignInConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoogleSignInConfig")
            .field("client_id", &self.client_id)
            .field("redirect_uri", &self.redirect_uri)
            .finish_non_exhaustive()
    }
}

/// Verified Google account identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleIdentity {
    /// Verified authoritative email address.
    pub email: String,
    /// Optional display name.
    pub name: Option<String>,
    /// Immutable Google subject (`sub`).
    pub subject: String,
    /// Google Workspace hosted domain (`hd`), or `None` for Gmail consumer accounts.
    pub hosted_domain: Option<String>,
    /// Optional `auth_time`.
    pub authenticated_at: Option<DateTime<Utc>>,
}

/// Continue with Google helper matching `GoogleSignInClient.ts`.
#[derive(Debug, Clone, Copy)]
pub struct GoogleSignIn;

impl GoogleSignIn {
    /// Builds the Google OAuth2 authorization URL with PKCE `S256`, `state`, `nonce`, `prompt=select_account`.
    pub fn build_authorization_url(
        cfg: &GoogleSignInConfig,
        params: &OidcAuthParameters,
        is_sign_in_again: bool,
    ) -> Result<String, AuthError> {
        let mut q = url::form_urlencoded::Serializer::new(String::new());
        {
            q.append_pair("client_id", &cfg.client_id)
                .append_pair("response_type", "code")
                .append_pair("redirect_uri", &cfg.redirect_uri)
                .append_pair("scope", "openid email profile")
                .append_pair("state", &params.state)
                .append_pair("nonce", &params.nonce)
                .append_pair("code_challenge", &params.code_challenge)
                .append_pair("code_challenge_method", "S256")
                .append_pair("prompt", "select_account");
            if is_sign_in_again {
                q.append_pair("claims", r#"{"id_token":{"auth_time":{"essential":true}}}"#);
            }
        }
        Ok(format!(
            "https://accounts.google.com/o/oauth2/v2/auth?{}",
            q.finish()
        ))
    }

    /// Reads and validates verified Google ID token claims (`iss`, `nonce`, `sub`, `email`,
    /// `email_verified == true`, and `hd` OR `@gmail.com`/`@googlemail.com`).
    pub fn read_identity(
        claims: &Map<String, Value>,
        expected_nonce: &str,
    ) -> Result<GoogleIdentity, AuthError> {
        let iss = claims.get("iss").and_then(Value::as_str).ok_or_else(|| {
            AuthError::BadData("The Google ID token was not issued by Google.".to_string())
        })?;
        if !GOOGLE_ISSUERS.contains(&iss) {
            return Err(AuthError::BadData(
                "The Google ID token was not issued by Google.".to_string(),
            ));
        }

        let nonce = claims.get("nonce").and_then(Value::as_str).ok_or_else(|| {
            AuthError::BadData("The Google ID token does not belong to this sign-in.".to_string())
        })?;
        if !bool::from(nonce.as_bytes().ct_eq(expected_nonce.as_bytes())) {
            return Err(AuthError::BadData(
                "The Google ID token does not belong to this sign-in.".to_string(),
            ));
        }

        let sub = claims
            .get("sub")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AuthError::BadData("The Google ID token names no user.".to_string()))?;

        let email = claims
            .get("email")
            .and_then(Value::as_str)
            .filter(|e| is_valid_email(e))
            .ok_or_else(|| {
                AuthError::BadData(
                    "Your Google account did not share an email address with OneUptime. Please sign in with your email and password."
                        .to_string(),
                )
            })?;

        // A boolean, or the string "true" some Google tokens carry.
        let email_verified = match claims.get("email_verified") {
            Some(Value::Bool(verified)) => *verified,
            Some(Value::String(verified)) => verified == "true",
            _ => false,
        };
        if !email_verified {
            return Err(AuthError::BadData(
                "Google has not verified your Google account's email address, so OneUptime cannot sign you in with it. Please sign in with your email and password."
                    .to_string(),
            ));
        }

        let hosted_domain = claims
            .get("hd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let domain = email
            .rsplit_once('@')
            .map(|(_, d)| d.to_ascii_lowercase())
            .unwrap_or_default();
        if hosted_domain.is_none() && !GMAIL_DOMAINS.contains(&domain.as_str()) {
            return Err(AuthError::BadData(
                "Your Google account uses an email address from another provider, which Google cannot confirm is still yours, so OneUptime cannot sign you in with it. Please sign in with your email and password."
                    .to_string(),
            ));
        }

        let name = claims
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let authenticated_at = claims
            .get("auth_time")
            .and_then(Value::as_i64)
            .filter(|&v| v > 0)
            .and_then(|s| DateTime::from_timestamp(s, 0));

        Ok(GoogleIdentity {
            email: email.to_ascii_lowercase(),
            name,
            subject: sub.to_string(),
            hosted_domain,
            authenticated_at,
        })
    }
}

/// Configuration for Sign in with Microsoft.
#[derive(Clone)]
pub struct MicrosoftSignInConfig {
    /// Entra App Client ID.
    pub client_id: String,
    /// Entra App Client Secret.
    pub client_secret: String,
    /// Callback redirect URI (`{identity_address}/microsoft/callback`).
    pub redirect_uri: String,
}

/// The client secret is not printed.
impl std::fmt::Debug for MicrosoftSignInConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MicrosoftSignInConfig")
            .field("client_id", &self.client_id)
            .field("redirect_uri", &self.redirect_uri)
            .finish_non_exhaustive()
    }
}

/// Verified Microsoft account identity (anti-nOAuth protected).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MicrosoftIdentity {
    /// Verified email address.
    pub email: String,
    /// Optional display name.
    pub name: Option<String>,
    /// Tenant UUID (`tid`).
    pub tenant_id: String,
    /// Immutable object UUID (`oid`).
    pub object_id: String,
    /// Optional `auth_time`.
    pub authenticated_at: Option<DateTime<Utc>>,
}

/// Sign in with Microsoft helper matching `MicrosoftSignInClient.ts`.
#[derive(Debug, Clone, Copy)]
pub struct MicrosoftSignIn;

impl MicrosoftSignIn {
    /// Builds the Microsoft multi-tenant v2.0 authorization URL with PKCE `S256`.
    pub fn build_authorization_url(
        cfg: &MicrosoftSignInConfig,
        params: &OidcAuthParameters,
        is_sign_in_again: bool,
    ) -> Result<String, AuthError> {
        let mut q = url::form_urlencoded::Serializer::new(String::new());
        {
            q.append_pair("client_id", &cfg.client_id)
                .append_pair("response_type", "code")
                .append_pair("redirect_uri", &cfg.redirect_uri)
                .append_pair("response_mode", "query")
                .append_pair("scope", "openid profile email")
                .append_pair("state", &params.state)
                .append_pair("nonce", &params.nonce)
                .append_pair("code_challenge", &params.code_challenge)
                .append_pair("code_challenge_method", "S256")
                .append_pair(
                    "prompt",
                    if is_sign_in_again {
                        "login"
                    } else {
                        "select_account"
                    },
                );
        }
        Ok(format!(
            "https://login.microsoftonline.com/common/oauth2/v2.0/authorize?{}",
            q.finish()
        ))
    }

    /// Reads and validates verified Microsoft ID token claims (`tid`, exact tenant `iss`, `nonce`,
    /// `oid`, `email`, and consumer tenant OR `xms_edov == true/1/"1"/"true"` anti-nOAuth gate).
    pub fn read_identity(
        claims: &Map<String, Value>,
        expected_nonce: &str,
    ) -> Result<MicrosoftIdentity, AuthError> {
        let tid = claims
            .get("tid")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AuthError::BadData("The Microsoft ID token has no tenant.".to_string())
            })?;

        let expected_iss = format!("https://login.microsoftonline.com/{tid}/v2.0");
        if claims.get("iss").and_then(Value::as_str) != Some(expected_iss.as_str()) {
            return Err(AuthError::BadData(
                "The Microsoft ID token was not issued by the tenant it names.".to_string(),
            ));
        }

        let nonce = claims.get("nonce").and_then(Value::as_str).ok_or_else(|| {
            AuthError::BadData(
                "The Microsoft ID token does not belong to this sign-in.".to_string(),
            )
        })?;
        if !bool::from(nonce.as_bytes().ct_eq(expected_nonce.as_bytes())) {
            return Err(AuthError::BadData(
                "The Microsoft ID token does not belong to this sign-in.".to_string(),
            ));
        }

        let oid = claims
            .get("oid")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AuthError::BadData("The Microsoft ID token names no user.".to_string())
            })?;

        let email = claims
            .get("email")
            .and_then(Value::as_str)
            .filter(|e| is_valid_email(e))
            .ok_or_else(|| {
                AuthError::BadData(
                    "Your Microsoft account did not share an email address with OneUptime. Please sign in with your email and password."
                        .to_string(),
                )
            })?;

        let is_personal = tid == MICROSOFT_CONSUMER_TENANT_ID;
        let is_domain_verified = match claims.get("xms_edov") {
            Some(Value::Bool(true)) => true,
            Some(Value::Number(n)) => n.as_i64() == Some(1),
            Some(Value::String(s)) => matches!(s.as_str(), "1" | "true"),
            _ => false,
        };
        if !is_personal && !is_domain_verified {
            return Err(AuthError::BadData(
                "Your organization's Microsoft account does not confirm this email address, so OneUptime cannot sign you in with it. Please sign in with your email and password."
                    .to_string(),
            ));
        }

        let name = claims
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let authenticated_at = claims
            .get("auth_time")
            .and_then(Value::as_i64)
            .filter(|&v| v > 0)
            .and_then(|s| DateTime::from_timestamp(s, 0));

        Ok(MicrosoftIdentity {
            email: email.to_ascii_lowercase(),
            name,
            tenant_id: tid.to_string(),
            object_id: oid.to_string(),
            authenticated_at,
        })
    }
}

/// Account state checked by `ProviderSignInGate` (Google & Microsoft Sign-In).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderSignInAccountCheck {
    /// Whether the whole server requires SSO.
    pub is_sso_required: bool,
    /// Whether this server is waiting for its first admin account.
    pub awaiting_first_account: bool,
    /// Whether sign-up is disabled on this server.
    pub disable_signup: bool,
}

/// Existing user snapshot evaluated by `ProviderSignInGate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExistingProviderUser {
    /// Whether account is blocked.
    pub is_blocked: bool,
    /// Whether 2FA is enabled.
    pub enable_two_factor_auth: bool,
    /// Whether account is a master admin.
    pub is_master_admin: bool,
    /// Whether email is verified.
    pub is_email_verified: bool,
}

/// Decision produced by `ProviderSignInGate` (matches `ProviderSignIn.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderSignInDecision {
    /// Sign in the existing verified user.
    SignInExisting,
    /// Create a new verified user and sign them in.
    CreateAndSignIn,
    /// Refuse with `(title, message)`.
    Refuse {
        /// Human-readable page title.
        title: String,
        /// Human-readable refusal message.
        message: String,
    },
}

/// How OIDCUtil's own refusals of an answer begin: the ones a visitor is
/// shown as they are (`exchangeCodeAndValidate`).
pub const OIDC_RESPONSE_REFUSAL: &str = "OIDC response did not include";

/// What a sign-in that is not single sign-on is told while the server
/// requires it (`SSO_REQUIRED_SIGN_IN_MESSAGE`).
pub const SSO_REQUIRED_SIGN_IN_MESSAGE: &str =
    "This server requires single sign-on (SSO). Sign in with SSO instead.";

/// What a sign-up is refused with while the server requires single sign-on
/// (`SSO_REQUIRED_SIGN_UP_MESSAGE`): no account is made with a password it
/// could not sign in with.
pub const SSO_REQUIRED_SIGN_UP_MESSAGE: &str = "This server requires single sign-on (SSO), so accounts are not created with a password. Sign in with SSO instead.";

/// Enforces Google/Microsoft Sign-In rules: refuses blocked, 2FA, master-admin, SSO-required,
/// unverified existing, signup-disabled, and awaiting-first-account sign-ins.
pub fn evaluate_provider_sign_in_gate(
    provider_name: &str,
    server: ProviderSignInAccountCheck,
    existing: Option<ExistingProviderUser>,
) -> ProviderSignInDecision {
    if server.is_sso_required {
        return ProviderSignInDecision::Refuse {
            title: "Sign in with SSO instead.".to_string(),
            message: SSO_REQUIRED_SIGN_IN_MESSAGE.to_string(),
        };
    }

    if let Some(u) = existing {
        if u.is_blocked {
            return ProviderSignInDecision::Refuse {
                title: "Account blocked.".to_string(),
                message: "Your account has been blocked. Please contact your administrator."
                    .to_string(),
            };
        }
        if u.enable_two_factor_auth || u.is_master_admin {
            return ProviderSignInDecision::Refuse {
                title: "Please sign in with your password.".to_string(),
                message: format!(
                    "This OneUptime account signs in with its email and password, and its second factor where it has one, rather than with {provider_name}."
                ),
            };
        }
        if !u.is_email_verified {
            return ProviderSignInDecision::Refuse {
                title: "Email not verified.".to_string(),
                message: "Email is not verified. We have sent you an email with the verification link. Please do not forget to check spam.".to_string(),
            };
        }
        return ProviderSignInDecision::SignInExisting;
    }

    if server.disable_signup {
        return ProviderSignInDecision::Refuse {
            title: "Sign up is disabled.".to_string(),
            message:
                "Sign up is disabled on this OneUptime server. Please contact your server admin."
                    .to_string(),
        };
    }

    if server.awaiting_first_account {
        return ProviderSignInDecision::Refuse {
            title: "Create the admin account first.".to_string(),
            message: format!(
                "This OneUptime server has no accounts yet, and only the person who installed it can create the first one, which becomes its admin, with the sign-up link the install printed. Once that account exists, you can sign up with {provider_name}."
            ),
        };
    }

    ProviderSignInDecision::CreateAndSignIn
}

// ============================================================================
// 6. MobileSsoHandOff (PKCE S256 + AES-256-GCM Sealed Payload + Intent Cookie)
// ============================================================================

/// Mobile SSO PKCE hand-off start request (`?mobile=true&state=...&codeChallenge=...&codeChallengeMethod=S256`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileSsoHandOffRequest {
    /// 43-char base64url S256 challenge.
    pub code_challenge: String,
    /// Must be `"S256"`.
    pub code_challenge_method: String,
    /// 43..=128-char RFC 7636 state.
    pub state: String,
}

/// Completed mobile SSO session payload sealed inside AES-256-GCM under the one-time code.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileSsoSignIn {
    /// Access token JWT.
    pub access_token: String,
    /// Refresh token.
    pub refresh_token: String,
    /// ISO-8601 expiry timestamp for refresh token.
    pub refresh_token_expires_at: String,
    /// User UUID.
    pub user_id: String,
    /// User email.
    pub email: String,
    /// User name.
    pub name: String,
    /// Master admin flag.
    pub is_master_admin: bool,
    /// Optional Global SSO proof JWT.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub global_sso_token: Option<String>,
    /// Optional Per-Project SSO proof JWT.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sso_token: Option<String>,
    /// Optional project UUID paired with `sso_token`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

/// The tokens the app is given are credentials: none is printed.
impl std::fmt::Debug for MobileSsoSignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MobileSsoSignIn")
            .field("refresh_token_expires_at", &self.refresh_token_expires_at)
            .field("user_id", &self.user_id)
            .field("email", &self.email)
            .field("is_master_admin", &self.is_master_admin)
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

/// Request body for `POST /mobile-sso-exchange`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileSsoExchangeRequest {
    /// 43-char base64url one-time authorization code.
    pub code: String,
    /// 43..=128-char PKCE code verifier.
    pub code_verifier: String,
    /// Original app state string.
    pub state: String,
}

/// The one-time code and the PKCE code verifier are credentials: neither is printed.
impl std::fmt::Debug for MobileSsoExchangeRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MobileSsoExchangeRequest")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// Mobile SSO hand-off with AES-256-GCM sealed storage and `sso-mobile-intent-<providerId>` anti-CSRF cookie.
#[derive(Debug, Clone, Copy)]
pub struct MobileSsoHandOff;

impl MobileSsoHandOff {
    /// Exact mobile intent cookie name: `sso-mobile-intent-<providerId>`.
    pub fn intent_cookie_name(provider_id: &str) -> String {
        format!("sso-mobile-intent-{provider_id}")
    }

    /// Builds the `sso-mobile-intent-<providerId>` cookie (`SameSite=None; Secure` on HTTPS).
    pub fn build_intent_cookie(
        provider_id: &str,
        flow_id: Option<&str>,
        protocol: HttpProtocol,
    ) -> BuiltCookie {
        let mut cookie = BuiltCookie::new(
            Self::intent_cookie_name(provider_id),
            flow_id.unwrap_or("true"),
            protocol,
        )
        .http_only(true)
        .max_age(MOBILE_SSO_INTENT_TTL_SECONDS);
        if protocol.is_https() {
            cookie = cookie.same_site(SameSite::None);
        }
        cookie
    }

    /// Resolves the mobile flow ID with anti-CSRF browser binding on HTTPS
    /// (RelayState flow ID MUST equal intent cookie flow ID on HTTPS!).
    pub fn resolve_flow_id(
        carried: Option<&str>,
        relay_state: Option<&str>,
        intent_cookie: Option<&str>,
        protocol: HttpProtocol,
    ) -> Option<String> {
        if let Some(c) = carried.filter(|s| !s.is_empty()) {
            return Some(c.to_string());
        }
        let claimed = relay_state.and_then(|rs| rs.strip_prefix("mobile:"));
        let intent = intent_cookie.filter(|v| !v.is_empty() && *v != "true");
        let Some(claimed_id) = claimed else {
            return intent.map(ToString::to_string);
        };
        if protocol.is_https() && intent != Some(claimed_id) {
            return Some(MOBILE_SSO_FLOW_OF_ANOTHER_BROWSER.to_string());
        }
        Some(claimed_id.to_string())
    }

    /// Reads optional PKCE hand-off parameters from a start route's query
    /// (`MobileSsoHandOffService.readRequest`).
    ///
    /// - When none of `codeChallenge`, `codeChallengeMethod`, `state` are
    ///   provided, returns `Ok(None)` (legacy `?mobile=true`).
    /// - When any parameter is present, validates all three and returns
    ///   `Ok(Some(request))` or `Err(AuthError::BadData(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE))`.
    pub fn read_request(
        query: &std::collections::HashMap<String, String>,
    ) -> Result<Option<MobileSsoHandOffRequest>, AuthError> {
        let challenge = query.get("codeChallenge").map(String::as_str).unwrap_or("");
        let method = query
            .get("codeChallengeMethod")
            .map(String::as_str)
            .unwrap_or("");
        let state = query.get("state").map(String::as_str).unwrap_or("");
        if challenge.is_empty() && method.is_empty() && state.is_empty() {
            return Ok(None);
        }
        Self::validate_request(&MobileSsoHandOffRequest {
            code_challenge: challenge.to_string(),
            code_challenge_method: method.to_string(),
            state: state.to_string(),
        })
        .map(Some)
    }

    /// Validates incoming PKCE hand-off parameters.
    pub fn validate_request(
        req: &MobileSsoHandOffRequest,
    ) -> Result<MobileSsoHandOffRequest, AuthError> {
        if !is_valid_b64url_32(&req.code_challenge)
            || req.code_challenge_method != "S256"
            || !is_valid_pkce_value(&req.state)
        {
            return Err(AuthError::BadData(
                MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string(),
            ));
        }
        Ok(req.clone())
    }

    /// Stores a mobile hand-off flow for 15 minutes (`mobile-sso-flow-<s256(flowId)>`).
    pub async fn start_flow(
        store: &dyn ChallengeStore,
        req: &MobileSsoHandOffRequest,
    ) -> Result<String, AuthError> {
        let validated = Self::validate_request(req)?;
        let flow_id = generate_webauthn_challenge();
        let key = format!("mobile-sso-flow-{}", sha256_b64url(&flow_id));
        // A struct of strings always serialises.
        let json_str = serde_json::to_string(&validated).unwrap_or_default();
        let ok = store.set_nx(&key, json_str, MOBILE_SSO_FLOW_TTL).await?;
        if !ok {
            return Err(AuthError::BadData(
                MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string(),
            ));
        }
        Ok(flow_id)
    }

    /// Atomically consumes a flow (`GET` + `DEL`). Returns `None` if invalid, expired, or taken.
    pub async fn take_flow(
        store: &dyn ChallengeStore,
        flow_id: &str,
    ) -> Result<Option<MobileSsoHandOffRequest>, AuthError> {
        if !is_valid_b64url_32(flow_id) {
            return Ok(None);
        }
        let key = format!("mobile-sso-flow-{}", sha256_b64url(flow_id));
        let Some(raw) = store.take(&key).await? else {
            return Ok(None);
        };
        let Ok(parsed) = serde_json::from_str::<MobileSsoHandOffRequest>(&raw) else {
            return Ok(None);
        };
        Ok(Self::validate_request(&parsed).ok())
    }

    /// Seals `sign_in` with AES-256-GCM keyed by `SHA256("oneuptime-mobile-sso-sealing-key:" || code)`,
    /// stores under `mobile-sso-code-<s256(code)>` (120s TTL), and returns `(code, deep_link)`.
    pub async fn create_authorization_code(
        store: &dyn ChallengeStore,
        request: &MobileSsoHandOffRequest,
        sign_in: &MobileSsoSignIn,
    ) -> Result<(String, String), AuthError> {
        let validated = Self::validate_request(request)?;
        let code = generate_webauthn_challenge();
        let sealed = Self::seal(&code, sign_in)?;
        let key = format!("mobile-sso-code-{}", sha256_b64url(&code));
        let stored = json!({
            "codeChallenge": validated.code_challenge,
            "codeChallengeMethod": "S256",
            "state": validated.state,
            "sealed": sealed,
        });
        let ok = store
            .set_nx(&key, stored.to_string(), MOBILE_SSO_CODE_TTL)
            .await?;
        if !ok {
            return Err(AuthError::BadData(
                MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string(),
            ));
        }
        let mut qs = url::form_urlencoded::Serializer::new(String::new());
        qs.append_pair("code", &code)
            .append_pair("state", &validated.state);
        let callback = format!("{MOBILE_SSO_CALLBACK_URL}?{}", qs.finish());
        Ok((code, callback))
    }

    /// Atomically verifies PKCE `S256(codeVerifier) == codeChallenge` and `state`, deletes the
    /// one-time entry, and AES-256-GCM unseals the `MobileSsoSignIn` payload.
    pub async fn exchange_authorization_code(
        store: &dyn ChallengeStore,
        req: &MobileSsoExchangeRequest,
    ) -> Result<MobileSsoSignIn, AuthError> {
        if !is_valid_b64url_32(&req.code)
            || !is_valid_pkce_value(&req.code_verifier)
            || !is_valid_pkce_value(&req.state)
        {
            return Err(AuthError::BadData(
                MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string(),
            ));
        }
        let key = format!("mobile-sso-code-{}", sha256_b64url(&req.code));
        let expected_challenge = sha256_b64url(&req.code_verifier);
        let raw = store
            .take_if_json_matches(
                &key,
                &[
                    ("codeChallenge", &expected_challenge),
                    ("codeChallengeMethod", "S256"),
                    ("state", &req.state),
                ],
            )
            .await?
            .ok_or_else(|| AuthError::BadData(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string()))?;
        let parsed: Value = serde_json::from_str(&raw)
            .map_err(|_| AuthError::BadData(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string()))?;
        let sealed = parsed["sealed"]
            .as_str()
            .ok_or_else(|| AuthError::BadData(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string()))?;
        let sign_in = Self::unseal(&req.code, sealed)?;
        if Uuid::parse_str(&sign_in.user_id).is_err() {
            return Err(AuthError::BadData(
                MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string(),
            ));
        }
        Ok(sign_in)
    }

    /// Builds a clamped mobile SSO error deep link (`oneuptime://sso-callback?error=...`).
    /// Builds the legacy mobile deep link carrying session tokens directly
    /// (`buildMobileSsoSuccessUrl` in `MobileSso.ts`), used ONLY when the mobile
    /// app started with `?mobile=true` without PKCE hand-off parameters.
    pub fn build_legacy_success_url(sign_in: &MobileSsoSignIn) -> String {
        let mut qs = url::form_urlencoded::Serializer::new(String::new());
        qs.append_pair("accessToken", &sign_in.access_token);
        qs.append_pair("refreshToken", &sign_in.refresh_token);
        qs.append_pair("refreshTokenExpiresAt", &sign_in.refresh_token_expires_at);
        qs.append_pair("userId", &sign_in.user_id);
        qs.append_pair("email", &sign_in.email);
        qs.append_pair("name", &sign_in.name);
        qs.append_pair(
            "isMasterAdmin",
            if sign_in.is_master_admin {
                "true"
            } else {
                "false"
            },
        );
        if let Some(global) = sign_in
            .global_sso_token
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            qs.append_pair("globalSsoToken", global);
        }
        if let (Some(sso), Some(project_id)) = (
            sign_in.sso_token.as_deref().filter(|s| !s.is_empty()),
            sign_in.project_id.as_deref().filter(|s| !s.is_empty()),
        ) {
            qs.append_pair("ssoToken", sso);
            qs.append_pair("projectId", project_id);
        }
        format!("{MOBILE_SSO_CALLBACK_URL}?{}", qs.finish())
    }

    /// Builds `oneuptime://sso-callback?error=...&errorDescription=...` (clamped to 512 chars).
    pub fn build_error_url(error: &str, error_description: Option<&str>) -> String {
        let clamp = |s: &str| -> String { s.chars().take(512).collect() };
        let mut qs = url::form_urlencoded::Serializer::new(String::new());
        qs.append_pair("error", &clamp(error));
        if let Some(desc) = error_description.filter(|d| !d.is_empty()) {
            qs.append_pair("errorDescription", &clamp(desc));
        }
        format!("{MOBILE_SSO_CALLBACK_URL}?{}", qs.finish())
    }

    fn sealing_key(code: &str) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(MOBILE_SSO_SEALING_KEY_LABEL.as_bytes());
        hasher.update(code.as_bytes());
        let digest = hasher.finalize();
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        out
    }

    /// AES-256-GCM seal: `base64url(iv_12 || tag_16 || ciphertext)` (exact parity with Node).
    pub fn seal(code: &str, sign_in: &MobileSsoSignIn) -> Result<String, AuthError> {
        let mut iv = [0u8; 12];
        rand::rngs::OsRng.fill_bytes(&mut iv);
        let nonce = Nonce::assume_unique_for_key(iv);

        // A struct of strings always serialises, and aws-lc takes a 32-byte
        // key and seals a short message without fail, so the error is built
        // up front rather than in branches that never run.
        let mut in_out = serde_json::to_vec(sign_in).unwrap_or_default();
        let tag = UnboundKey::new(&AES_256_GCM, &Self::sealing_key(code))
            .map(LessSafeKey::new)
            .and_then(|key| key.seal_in_place_separate_tag(nonce, Aad::empty(), &mut in_out))
            .ok()
            .ok_or(AuthError::Internal("AES-256-GCM seal failed.".to_string()))?;

        let mut packed = Vec::with_capacity(12 + 16 + in_out.len());
        packed.extend_from_slice(&iv);
        packed.extend_from_slice(tag.as_ref());
        packed.extend_from_slice(&in_out);
        Ok(URL_SAFE_NO_PAD.encode(packed))
    }

    /// AES-256-GCM unseal matching `MobileSsoHandOffService.unseal`.
    pub fn unseal(code: &str, sealed_b64: &str) -> Result<MobileSsoSignIn, AuthError> {
        let raw = URL_SAFE_NO_PAD
            .decode(sealed_b64)
            .map_err(|_| AuthError::BadData(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string()))?;
        if raw.len() <= 28 {
            return Err(AuthError::BadData(
                MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string(),
            ));
        }
        let mut iv = [0u8; 12];
        iv.copy_from_slice(&raw[..12]);
        let tag = &raw[12..28];
        let ct = &raw[28..];

        let mut buf = Vec::with_capacity(ct.len() + tag.len());
        buf.extend_from_slice(ct);
        buf.extend_from_slice(tag);
        // A 32-byte key is always taken, so the one refusal is the open's.
        let plaintext = UnboundKey::new(&AES_256_GCM, &Self::sealing_key(code))
            .map(LessSafeKey::new)
            .and_then(|key| {
                key.open_in_place(Nonce::assume_unique_for_key(iv), Aad::empty(), &mut buf)
                    .map(|opened| opened.to_vec())
            })
            .map_err(|_| AuthError::BadData(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string()))?;
        serde_json::from_slice(&plaintext)
            .map_err(|_| AuthError::BadData(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::passkeys::InMemoryChallengeStore;
    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::rsa::KeySize;
    use aws_lc_rs::signature::{
        EcdsaKeyPair, Ed25519KeyPair, KeyPair, RsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING,
        ECDSA_P384_SHA384_FIXED_SIGNING, RSA_PKCS1_SHA256, RSA_PSS_SHA256,
    };
    use chrono::TimeZone;
    use std::collections::HashMap;
    use std::net::Ipv4Addr;

    #[derive(Debug)]
    struct MockOidcFetcher {
        responses: HashMap<String, OidcHttpResponse>,
    }

    #[async_trait]
    impl OidcHttpFetcher for MockOidcFetcher {
        async fn fetch(
            &self,
            _method: Method,
            url: &str,
            _headers: HeaderMap,
            _body: Option<Bytes>,
        ) -> Result<OidcHttpResponse, AuthError> {
            self.responses
                .get(url)
                .cloned()
                .ok_or(AuthError::NotFound(format!(
                    "Mock URL not registered: {url}"
                )))
        }
    }

    fn sign_es256_jwt(
        kp: &EcdsaKeyPair,
        kid: &str,
        claims: &Value,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let hdr = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({
            "alg": "ES256",
            "typ": "JWT",
            "kid": kid
        }))?);
        // Every provider's ID token says when it was issued (OIDC Core 2);
        // a claim given as null is left out.
        let mut signed = Map::new();
        signed.insert("iat".to_string(), json!(1_780_000_000));
        signed.extend(claims.as_object().cloned().unwrap_or_default());
        signed.retain(|_, value| !value.is_null());
        let pay = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&signed)?);
        let input = format!("{hdr}.{pay}");
        let sig = kp.sign(&SystemRandom::new(), input.as_bytes())?;
        Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref())))
    }

    fn ec_jwk(crv: &str, kid: &str, uncompressed: &[u8]) -> Jwk {
        let coord_len = (uncompressed.len() - 1) / 2;
        Jwk {
            kty: "EC".to_string(),
            kid: Some(kid.to_string()),
            key_use: Some("sig".to_string()),
            alg: None,
            n: None,
            e: None,
            crv: Some(crv.to_string()),
            x: Some(URL_SAFE_NO_PAD.encode(&uncompressed[1..1 + coord_len])),
            y: Some(URL_SAFE_NO_PAD.encode(&uncompressed[1 + coord_len..])),
        }
    }

    #[test]
    fn oidc_scopes_state_cookies_and_authorization_urls() -> Result<(), Box<dyn std::error::Error>>
    {
        let key = TokenSigningKey::from_encryption_secret(Some("oidc-state-secret-key-01"));
        let now = Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .ok_or("now")?;
        let params = OidcAuthParameters::generate();
        assert_eq!(params.state.len(), 43);
        assert_eq!(params.code_challenge, sha256_b64url(&params.code_verifier));

        for (scope, expected_prefix) in [
            (OidcScope::Project, "oidc-state-p1"),
            (OidcScope::Global, "global-oidc-state-p1"),
            (OidcScope::StatusPage, "status-page-oidc-state-p1"),
            (OidcScope::Dashboard, "dashboard-oidc-state-p1"),
            (OidcScope::Form, "form-oidc-state-p1"),
        ] {
            assert_eq!(scope.state_cookie_name("p1"), expected_prefix);
            let payload = OidcStateCookiePayload {
                state: params.state.clone(),
                nonce: params.nonce.clone(),
                code_verifier: params.code_verifier.clone(),
                is_mobile: false,
                mobile_flow_id: None,
                sign_in_again_requested_at: None,
            };
            let cookie = build_oidc_state_cookie(
                &key,
                scope,
                "p1",
                &payload,
                HttpProtocol::Https,
                Some(now),
            )?;
            assert!(cookie.to_header_value().contains("HttpOnly"));
            let verified = verify_oidc_state_cookie(&key, &cookie.value, Some(now))?;
            assert_eq!(verified, payload);
        }

        // Sign In Again URL tailoring (Google claims, Microsoft no max_age, Okta max_age=0)
        let google_url = build_oidc_authorization_url(
            "https://accounts.google.com/o/oauth2/v2/auth",
            "cid",
            "https://app.example.com/cb",
            "openid email",
            &params,
            true,
        )?;
        assert!(google_url.contains("auth_time"));
        assert!(!google_url.contains("max_age"));

        let ms_url = build_oidc_authorization_url(
            "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
            "cid",
            "https://app.example.com/cb",
            "openid email",
            &params,
            true,
        )?;
        assert!(ms_url.contains("prompt=login"));
        assert!(!ms_url.contains("max_age"));

        let okta_url = build_oidc_authorization_url(
            "https://acme.okta.com/oauth2/v1/authorize",
            "cid",
            "https://app.example.com/cb",
            "openid email",
            &params,
            true,
        )?;
        assert!(okta_url.contains("max_age=0"));
        assert!(okta_url.contains("code_challenge_method=S256"));
        let first_url = build_oidc_authorization_url(
            "https://acme.okta.com/oauth2/v1/authorize",
            "cid",
            "https://app.example.com/cb",
            "openid email",
            &params,
            false,
        );
        assert!(!first_url?.contains("prompt"));
        Ok(())
    }

    #[tokio::test]
    async fn oidc_strict_asymmetric_algs_ssrf_guard_and_end_to_end_exchange(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Algorithm filtering rejects none & HS*
        assert_eq!(resolve_allowed_id_token_algorithms(None), vec!["RS256"]);
        assert_eq!(
            resolve_allowed_id_token_algorithms(Some(&[
                "none".to_string(),
                "HS256".to_string(),
                "ES256".to_string(),
                "RS256".to_string(),
                "ES256".to_string(),
            ])),
            vec!["ES256", "RS256"]
        );
        assert!(resolve_allowed_id_token_algorithms(Some(&["HS256".to_string()])).is_empty());

        // SSRF egress guard blocks loopback & cloud IMDS
        let ssrf_fetcher = SsrfGuardedOidcHttpFetcher::default();
        assert!(ssrf_fetcher
            .validate_target("http://169.254.169.254/latest/meta-data", &[])
            .is_err());
        assert!(ssrf_fetcher
            .validate_target(
                "http://127.0.0.1:8080/.well-known/openid-configuration",
                &[]
            )
            .is_err());
        assert!(ssrf_fetcher
            .validate_target(
                "https://idp.example.com/.well-known/openid-configuration",
                &[IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))]
            )
            .is_ok());

        let rng = SystemRandom::new();
        let now = Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .ok_or("now")?;
        let now_ts = now.timestamp();

        // Generate real ES256, ES384, Ed25519, and RS256/PS256 keys!
        let es256_pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)?;
        let es256_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, es256_pkcs8.as_ref())?;

        let es384_pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P384_SHA384_FIXED_SIGNING, &rng)?;
        let es384_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P384_SHA384_FIXED_SIGNING, es384_pkcs8.as_ref())?;

        let ed_pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)?;
        let ed_kp = Ed25519KeyPair::from_pkcs8(ed_pkcs8.as_ref())?;

        let rsa_kp = RsaKeyPair::generate(KeySize::Rsa2048)?;
        let rsa_pub_components = rsa_kp.public_key().as_ref();
        // Extract n and e from RSA PKCS#1 public key DER for JWK!
        let (rsa_n, rsa_e) = extract_rsa_n_e_from_pkcs1_der(rsa_pub_components)?;

        let jwks = JwkSet {
            keys: vec![
                ec_jwk("P-256", "es256-1", es256_kp.public_key().as_ref()),
                ec_jwk("P-384", "es384-1", es384_kp.public_key().as_ref()),
                Jwk {
                    kty: "OKP".to_string(),
                    kid: Some("ed-1".to_string()),
                    key_use: Some("sig".to_string()),
                    alg: Some("EdDSA".to_string()),
                    n: None,
                    e: None,
                    crv: Some("Ed25519".to_string()),
                    x: Some(URL_SAFE_NO_PAD.encode(ed_kp.public_key().as_ref())),
                    y: None,
                },
                Jwk {
                    kty: "RSA".to_string(),
                    kid: Some("rsa-1".to_string()),
                    key_use: Some("sig".to_string()),
                    alg: None,
                    n: Some(URL_SAFE_NO_PAD.encode(&rsa_n)),
                    e: Some(URL_SAFE_NO_PAD.encode(&rsa_e)),
                    crv: None,
                    x: None,
                    y: None,
                },
            ],
        };

        let all_algs: Vec<String> = ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHMS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let val = IdTokenValidation {
            allowed_algs: &all_algs,
            expected_issuers: &["https://idp.example.com"],
            expected_audience: "client-1",
            expected_nonce: Some("nonce-123"),
            clock_tolerance_seconds: ID_TOKEN_CLOCK_TOLERANCE_SECONDS,
            now: Some(now),
        };

        // 1. ES256 succeeds (including 59s clock tolerance!)
        let claims = json!({
            "iss": "https://idp.example.com",
            "aud": "client-1",
            "nonce": "nonce-123",
            "sub": "u-1",
            "email": "alice@example.com",
            "email_verified": true,
            "given_name": "Alice",
            "family_name": "Admin",
            "exp": now_ts - 59,
            "nbf": now_ts + 59,
            "auth_time": now_ts - 5,
        });
        let es256_tok = sign_es256_jwt(&es256_kp, "es256-1", &claims)?;
        let decoded = verify_asymmetric_id_token(&es256_tok, &jwks, &val)?;
        assert_eq!(decoded["email"], "alice@example.com");
        // No issuer or nonce expected: neither is checked.
        let open = IdTokenValidation {
            expected_issuers: &[],
            expected_nonce: None,
            ..val
        };
        assert!(verify_asymmetric_id_token(&es256_tok, &jwks, &open).is_ok());

        // 2. ES384, EdDSA, RS256, PS256 all verify!
        let valid_claims = json!({
            "iss": "https://idp.example.com",
            "aud": ["client-1", "other"],
            "azp": "client-1",
            "nonce": "nonce-123",
            "exp": now_ts + 300,
        });
        let pay_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&valid_claims)?);

        // ES384
        let h384 = URL_SAFE_NO_PAD.encode(br#"{"alg":"ES384","kid":"es384-1"}"#);
        let in384 = format!("{h384}.{pay_b64}");
        let sig384 = es384_kp.sign(&rng, in384.as_bytes())?;
        assert!(verify_asymmetric_id_token(
            &format!("{in384}.{}", URL_SAFE_NO_PAD.encode(sig384.as_ref())),
            &jwks,
            &val
        )
        .is_ok());

        // EdDSA
        let hed = URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","kid":"ed-1"}"#);
        let ined = format!("{hed}.{pay_b64}");
        let siged = ed_kp.sign(ined.as_bytes());
        assert!(verify_asymmetric_id_token(
            &format!("{ined}.{}", URL_SAFE_NO_PAD.encode(siged.as_ref())),
            &jwks,
            &val
        )
        .is_ok());

        // RS256 & PS256
        for (alg, enc) in [("RS256", &RSA_PKCS1_SHA256), ("PS256", &RSA_PSS_SHA256)] {
            let h = URL_SAFE_NO_PAD.encode(format!(r#"{{"alg":"{alg}","kid":"rsa-1"}}"#));
            let inp = format!("{h}.{pay_b64}");
            let mut sig_buf = vec![0u8; rsa_kp.public_modulus_len()];
            rsa_kp.sign(enc, &rng, inp.as_bytes(), &mut sig_buf)?;
            assert!(verify_asymmetric_id_token(
                &format!("{inp}.{}", URL_SAFE_NO_PAD.encode(&sig_buf)),
                &jwks,
                &val
            )
            .is_ok());
        }

        // 3. Explicitly rejects alg=none and alg=HS256
        let none_hdr = URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#);
        assert!(
            verify_asymmetric_id_token(&format!("{none_hdr}.{pay_b64}.sig"), &jwks, &val).is_err()
        );
        let hs_hdr = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","kid":"rsa-1"}"#);
        assert!(
            verify_asymmetric_id_token(&format!("{hs_hdr}.{pay_b64}.sig"), &jwks, &val).is_err()
        );

        // 4. End-to-end complete_oidc_code_exchange (including userinfo fallback)
        let mut responses = HashMap::new();
        responses.insert(
            "https://idp.example.com/.well-known/openid-configuration".to_string(),
            OidcHttpResponse {
                status: 200,
                body: serde_json::to_vec(&OidcDiscoveryDocument {
                    issuer: "https://idp.example.com".to_string(),
                    authorization_endpoint: "https://idp.example.com/authorize".to_string(),
                    token_endpoint: "https://idp.example.com/token".to_string(),
                    jwks_uri: "https://idp.example.com/jwks".to_string(),
                    userinfo_endpoint: Some("https://idp.example.com/userinfo".to_string()),
                    id_token_signing_alg_values_supported: Some(vec!["ES256".to_string()]),
                    token_endpoint_auth_methods_supported: None,
                    end_session_endpoint: None,
                })?,
            },
        );
        responses.insert(
            "https://idp.example.com/jwks".to_string(),
            OidcHttpResponse {
                status: 200,
                body: serde_json::to_vec(&jwks)?,
            },
        );
        responses.insert(
            "https://idp.example.com/token".to_string(),
            OidcHttpResponse {
                status: 200,
                body: serde_json::to_vec(&json!({
                    "id_token": es256_tok,
                    "access_token": "at-123"
                }))?,
            },
        );
        let fetcher = MockOidcFetcher { responses };
        let outcome = complete_oidc_code_exchange(
            &fetcher,
            "https://idp.example.com/.well-known/openid-configuration",
            "client-1",
            "secret-1",
            "https://app.example.com/cb",
            "auth-code",
            "verifier",
            "nonce-123",
            "email",
            Some(now),
        )
        .await?;
        assert_eq!(outcome.email, "alice@example.com");
        assert_eq!(outcome.name.as_deref(), Some("Alice Admin"));
        assert_eq!(
            outcome.email_verification,
            ProviderEmailVerification::Verified
        );
        assert!(OidcEmailVerificationGate::check(outcome.email_verification).is_none());

        Ok(())
    }

    #[test]
    fn email_verification_gate_google_microsoft_and_provider_gate(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // OidcEmailVerificationGate
        assert_eq!(
            OidcEmailVerification::read("email", Some(&Value::Bool(true))),
            ProviderEmailVerification::Verified
        );
        assert_eq!(
            OidcEmailVerification::read("email", Some(&Value::String("true".to_string()))),
            ProviderEmailVerification::Verified
        );
        assert_eq!(
            OidcEmailVerification::read("email", Some(&Value::from(1))),
            ProviderEmailVerification::Verified
        );
        for bad in [
            Value::Bool(false),
            Value::String("false".to_string()),
            Value::from(0),
            Value::String("maybe".to_string()),
            Value::Array(vec![]),
        ] {
            let v = OidcEmailVerification::read("email", Some(&bad));
            let refusal = OidcEmailVerificationGate::check(v).ok_or("expected refusal")?;
            assert_eq!(refusal.error, PROVIDER_EMAIL_NOT_VERIFIED_ERROR);
        }
        // Entra/ADFS omit email_verified -> NotStated (allowed)
        assert_eq!(
            OidcEmailVerification::read("email", None),
            ProviderEmailVerification::NotStated
        );
        assert!(OidcEmailVerificationGate::check(ProviderEmailVerification::NotStated).is_none());
        // Custom email claim ignores email_verified
        assert_eq!(
            OidcEmailVerification::read("upn", Some(&Value::Bool(false))),
            ProviderEmailVerification::NotStated
        );

        // GoogleSignIn
        let g_cfg = GoogleSignInConfig {
            client_id: "g-cid".to_string(),
            client_secret: "g-sec".to_string(),
            redirect_uri: "https://app.example.com/identity/google/callback".to_string(),
        };
        let p = OidcAuthParameters::generate();
        assert!(GoogleSignIn::build_authorization_url(&g_cfg, &p, true)?.contains("auth_time"));
        assert!(!GoogleSignIn::build_authorization_url(&g_cfg, &p, false)?.contains("auth_time"));

        let g_ws: Map<String, Value> = serde_json::from_value(json!({
            "iss": "https://accounts.google.com",
            "nonce": "n1",
            "sub": "sub-1",
            "email": "alice@acme.com",
            "email_verified": true,
            "hd": "acme.com",
            "name": "Alice"
        }))?;
        let gid = GoogleSignIn::read_identity(&g_ws, "n1")?;
        assert_eq!(gid.hosted_domain.as_deref(), Some("acme.com"));

        let g_gmail: Map<String, Value> = serde_json::from_value(json!({
            "iss": "accounts.google.com",
            "nonce": "n1",
            "sub": "sub-2",
            "email": "bob@gmail.com",
            "email_verified": "true"
        }))?;
        assert_eq!(
            GoogleSignIn::read_identity(&g_gmail, "n1")?.email,
            "bob@gmail.com"
        );

        // Non-Gmail without hd is rejected!
        let g_unauth: Map<String, Value> = serde_json::from_value(json!({
            "iss": "https://accounts.google.com",
            "nonce": "n1",
            "sub": "sub-3",
            "email": "victim@corp.example",
            "email_verified": true
        }))?;
        assert!(GoogleSignIn::read_identity(&g_unauth, "n1").is_err());

        // MicrosoftSignIn (anti-nOAuth!)
        let m_cfg = MicrosoftSignInConfig {
            client_id: "m-cid".to_string(),
            client_secret: "m-sec".to_string(),
            redirect_uri: "https://app.example.com/identity/microsoft/callback".to_string(),
        };
        assert!(
            MicrosoftSignIn::build_authorization_url(&m_cfg, &p, true)?.contains("prompt=login")
        );
        assert!(MicrosoftSignIn::build_authorization_url(&m_cfg, &p, false)?
            .contains("prompt=select_account"));

        let ms_consumer: Map<String, Value> = serde_json::from_value(json!({
            "tid": MICROSOFT_CONSUMER_TENANT_ID,
            "iss": format!("https://login.microsoftonline.com/{MICROSOFT_CONSUMER_TENANT_ID}/v2.0"),
            "nonce": "n2",
            "oid": "oid-1",
            "email": "user@outlook.com"
        }))?;
        assert_eq!(
            MicrosoftSignIn::read_identity(&ms_consumer, "n2")?.email,
            "user@outlook.com"
        );

        let ms_org_edov: Map<String, Value> = serde_json::from_value(json!({
            "tid": "11111111-1111-1111-1111-111111111111",
            "iss": "https://login.microsoftonline.com/11111111-1111-1111-1111-111111111111/v2.0",
            "nonce": "n2",
            "oid": "oid-2",
            "email": "alice@acme.com",
            "xms_edov": 1
        }))?;
        assert_eq!(
            MicrosoftSignIn::read_identity(&ms_org_edov, "n2")?.email,
            "alice@acme.com"
        );

        // Org tenant WITHOUT xms_edov MUST be refused (anti-nOAuth!)
        let ms_noauth: Map<String, Value> = serde_json::from_value(json!({
            "tid": "11111111-1111-1111-1111-111111111111",
            "iss": "https://login.microsoftonline.com/11111111-1111-1111-1111-111111111111/v2.0",
            "nonce": "n2",
            "oid": "oid-3",
            "email": "ceo@victim.com"
        }))?;
        assert!(MicrosoftSignIn::read_identity(&ms_noauth, "n2").is_err());

        // ProviderSignInGate
        let open_srv = ProviderSignInAccountCheck {
            is_sso_required: false,
            awaiting_first_account: false,
            disable_signup: false,
        };
        assert_eq!(
            evaluate_provider_sign_in_gate("Google", open_srv, None),
            ProviderSignInDecision::CreateAndSignIn
        );
        assert!(matches!(
            evaluate_provider_sign_in_gate(
                "Google",
                ProviderSignInAccountCheck {
                    is_sso_required: true,
                    ..open_srv
                },
                None
            ),
            ProviderSignInDecision::Refuse { .. }
        ));
        assert!(matches!(
            evaluate_provider_sign_in_gate(
                "Google",
                ProviderSignInAccountCheck {
                    awaiting_first_account: true,
                    ..open_srv
                },
                None
            ),
            ProviderSignInDecision::Refuse { .. }
        ));
        assert!(matches!(
            evaluate_provider_sign_in_gate(
                "Google",
                open_srv,
                Some(ExistingProviderUser {
                    is_blocked: false,
                    enable_two_factor_auth: true,
                    is_master_admin: false,
                    is_email_verified: true,
                })
            ),
            ProviderSignInDecision::Refuse { .. }
        ));
        assert!(matches!(
            evaluate_provider_sign_in_gate(
                "Google",
                open_srv,
                Some(ExistingProviderUser {
                    is_blocked: false,
                    enable_two_factor_auth: false,
                    is_master_admin: true,
                    is_email_verified: true,
                })
            ),
            ProviderSignInDecision::Refuse { .. }
        ));
        Ok(())
    }

    #[tokio::test]
    async fn mobile_sso_handoff_aes_gcm_seal_and_anti_csrf_intent(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = InMemoryChallengeStore::new();
        let verifier = "z".repeat(64);
        let challenge = sha256_b64url(&verifier);
        let state = "s".repeat(50);

        let req = MobileSsoHandOffRequest {
            code_challenge: challenge,
            code_challenge_method: "S256".to_string(),
            state: state.clone(),
        };
        let flow_id = MobileSsoHandOff::start_flow(&store, &req).await?;

        // Anti-CSRF intent cookie check on HTTPS
        let intent_cookie =
            MobileSsoHandOff::build_intent_cookie("prov-1", Some(&flow_id), HttpProtocol::Https);
        assert!(intent_cookie
            .to_header_value()
            .contains("Secure; SameSite=None"));
        assert_eq!(
            MobileSsoHandOff::resolve_flow_id(
                None,
                Some(&format!("mobile:{flow_id}")),
                Some(&flow_id),
                HttpProtocol::Https
            ),
            Some(flow_id.clone())
        );
        // Mismatched browser intent cookie on HTTPS blocked!
        assert_eq!(
            MobileSsoHandOff::resolve_flow_id(
                None,
                Some(&format!("mobile:{flow_id}")),
                Some("different-browser-flow"),
                HttpProtocol::Https
            ),
            Some(MOBILE_SSO_FLOW_OF_ANOTHER_BROWSER.to_string())
        );

        let taken = MobileSsoHandOff::take_flow(&store, &flow_id)
            .await?
            .ok_or("expected flow")?;
        assert_eq!(taken, req);
        assert!(MobileSsoHandOff::take_flow(&store, &flow_id)
            .await?
            .is_none());

        let sign_in = MobileSsoSignIn {
            access_token: "acc.jwt".to_string(),
            refresh_token: "ref.tok".to_string(),
            refresh_token_expires_at: "2026-07-01T00:00:00Z".to_string(),
            user_id: Uuid::new_v4().to_string(),
            email: "mobile@example.com".to_string(),
            name: "Mobile User".to_string(),
            is_master_admin: false,
            global_sso_token: Some("gsso.jwt".to_string()),
            sso_token: None,
            project_id: None,
        };
        let (code, deep_link) =
            MobileSsoHandOff::create_authorization_code(&store, &taken, &sign_in).await?;
        assert!(deep_link.starts_with("oneuptime://sso-callback?code="));
        assert!(!deep_link.contains("acc.jwt"));

        // Wrong verifier fails without burning the code
        assert!(MobileSsoHandOff::exchange_authorization_code(
            &store,
            &MobileSsoExchangeRequest {
                code: code.clone(),
                code_verifier: "x".repeat(64),
                state: state.clone(),
            }
        )
        .await
        .is_err());

        // Correct verifier unseals exact MobileSsoSignIn
        let redeemed = MobileSsoHandOff::exchange_authorization_code(
            &store,
            &MobileSsoExchangeRequest {
                code: code.clone(),
                code_verifier: verifier.clone(),
                state: state.clone(),
            },
        )
        .await?;
        assert_eq!(redeemed, sign_in);

        // Replay fails
        assert!(MobileSsoHandOff::exchange_authorization_code(
            &store,
            &MobileSsoExchangeRequest {
                code,
                code_verifier: verifier,
                state,
            }
        )
        .await
        .is_err());

        let err_url =
            MobileSsoHandOff::build_error_url("provider_email_not_verified", Some("Verify first"));
        assert!(err_url.starts_with("oneuptime://sso-callback?error=provider_email_not_verified"));
        Ok(())
    }

    #[tokio::test]
    async fn oidc_userinfo_fallback_ssrf_fetch_and_negative_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let rng = SystemRandom::new();
        let now = Utc
            .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
            .single()
            .ok_or("now")?;
        let now_ts = now.timestamp();

        let es256_pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)?;
        let es256_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, es256_pkcs8.as_ref())?;
        let jwks = JwkSet {
            keys: vec![ec_jwk("P-256", "k1", es256_kp.public_key().as_ref())],
        };

        // 1. Userinfo fallback when ID token omits `email`
        let id_tok_no_email = sign_es256_jwt(
            &es256_kp,
            "k1",
            &json!({
                "iss": "https://idp.example.com",
                "aud": "c1",
                "nonce": "n1",
                "sub": "u1",
                "exp": now_ts + 300,
            }),
        )?;
        let mut responses = HashMap::new();
        responses.insert(
            "https://idp.example.com/.well-known/openid-configuration".to_string(),
            OidcHttpResponse {
                status: 200,
                body: serde_json::to_vec(&OidcDiscoveryDocument {
                    issuer: "https://idp.example.com".to_string(),
                    authorization_endpoint: "https://idp.example.com/auth".to_string(),
                    token_endpoint: "https://idp.example.com/token".to_string(),
                    jwks_uri: "https://idp.example.com/jwks".to_string(),
                    userinfo_endpoint: Some("https://idp.example.com/userinfo".to_string()),
                    id_token_signing_alg_values_supported: Some(vec!["ES256".to_string()]),
                    token_endpoint_auth_methods_supported: None,
                    end_session_endpoint: None,
                })?,
            },
        );
        responses.insert(
            "https://idp.example.com/jwks".to_string(),
            OidcHttpResponse {
                status: 200,
                body: serde_json::to_vec(&jwks)?,
            },
        );
        responses.insert(
            "https://idp.example.com/token".to_string(),
            OidcHttpResponse {
                status: 200,
                body: serde_json::to_vec(
                    &json!({"id_token": id_tok_no_email, "access_token": "at"}),
                )?,
            },
        );
        responses.insert(
            "https://idp.example.com/userinfo".to_string(),
            OidcHttpResponse {
                status: 200,
                body: serde_json::to_vec(
                    &json!({"sub": "u1", "email": "ui@example.com", "email_verified": true, "name": "UI User"}),
                )?,
            },
        );
        let fetcher = MockOidcFetcher { responses };
        let ui_out = complete_oidc_code_exchange(
            &fetcher,
            "https://idp.example.com/.well-known/openid-configuration",
            "c1",
            "s1",
            "https://app/cb",
            "code",
            "ver",
            "n1",
            "email",
            Some(now),
        )
        .await?;
        assert_eq!(ui_out.email, "ui@example.com");
        assert_eq!(ui_out.name.as_deref(), Some("UI User"));

        // 1b. A userinfo answer about anyone else is not read, and a token
        // that does not say when it was issued is not taken.
        let no_iat = sign_es256_jwt(
            &es256_kp,
            "k1",
            &json!({
                "iss": "https://idp.example.com",
                "aud": "c1",
                "nonce": "n1",
                "sub": "u1",
                "email": "ada@example.com",
                "exp": now_ts + 300,
                "iat": null,
            }),
        )?;
        let eve = json!({"sub": "u2", "email": "eve@example.com"});
        for (id_token, userinfo, words) in [
            (
                id_tok_no_email.clone(),
                eve,
                "OIDC response did not include a usable 'email' claim",
            ),
            (no_iat, json!({}), "missing required JWT property iat"),
        ] {
            let mut responses = fetcher.responses.clone();
            let answer = |body: &Value| -> Result<OidcHttpResponse, serde_json::Error> {
                Ok(OidcHttpResponse {
                    status: 200,
                    body: serde_json::to_vec(body)?,
                })
            };
            let tokens = json!({"id_token": id_token, "access_token": "at"});
            responses.insert(
                "https://idp.example.com/token".to_string(),
                answer(&tokens)?,
            );
            responses.insert(
                "https://idp.example.com/userinfo".to_string(),
                answer(&userinfo)?,
            );
            let refused = complete_oidc_code_exchange(
                &MockOidcFetcher { responses },
                "https://idp.example.com/.well-known/openid-configuration",
                "c1",
                "s1",
                "https://app/cb",
                "code",
                "ver",
                "n1",
                "email",
                Some(now),
            )
            .await;
            assert!(
                matches!(&refused, Err(AuthError::BadData(message)) if message == words),
                "{words}"
            );
        }

        // 2. SsrfGuardedOidcHttpFetcher blocks loopback synchronously in fetch()
        let ssrf = SsrfGuardedOidcHttpFetcher::default();
        assert!(ssrf
            .fetch(Method::GET, "http://127.0.0.1:9/x", HeaderMap::new(), None)
            .await
            .is_err());
        assert!(ssrf
            .fetch(Method::GET, "not a url", HeaderMap::new(), None)
            .await
            .is_err());
        // A name is resolved before its addresses are held to the policy.
        assert!(ssrf
            .fetch(Method::GET, "http://localhost:9/x", HeaderMap::new(), None)
            .await
            .is_err());

        // 3. Negative verify_asymmetric_id_token cases
        let algs = vec!["ES256".to_string()];
        let val = IdTokenValidation {
            allowed_algs: &algs,
            expected_issuers: &["https://idp.example.com"],
            expected_audience: "c1",
            expected_nonce: Some("n1"),
            clock_tolerance_seconds: 60,
            now: Some(now),
        };
        assert!(verify_asymmetric_id_token("bad", &jwks, &val).is_err());
        assert!(verify_asymmetric_id_token("a.b.c.d", &jwks, &val).is_err());
        assert!(verify_asymmetric_id_token("!!!.e30.sig", &jwks, &val).is_err());
        let wrong_kid = sign_es256_jwt(&es256_kp, "unknown-kid", &json!({"exp": now_ts + 300}))?;
        assert!(verify_asymmetric_id_token(&wrong_kid, &jwks, &val).is_err());
        let expired = sign_es256_jwt(
            &es256_kp,
            "k1",
            &json!({"iss":"https://idp.example.com","aud":"c1","nonce":"n1","exp": now_ts - 120}),
        )?;
        assert!(verify_asymmetric_id_token(&expired, &jwks, &val).is_err());
        let future_nbf = sign_es256_jwt(
            &es256_kp,
            "k1",
            &json!({"iss":"https://idp.example.com","aud":"c1","nonce":"n1","exp": now_ts + 300,"nbf": now_ts + 120}),
        )?;
        assert!(verify_asymmetric_id_token(&future_nbf, &jwks, &val).is_err());
        let wrong_iss = sign_es256_jwt(
            &es256_kp,
            "k1",
            &json!({"iss":"https://evil.com","aud":"c1","nonce":"n1","exp": now_ts + 300}),
        )?;
        assert!(verify_asymmetric_id_token(&wrong_iss, &jwks, &val).is_err());
        let wrong_aud = sign_es256_jwt(
            &es256_kp,
            "k1",
            &json!({"iss":"https://idp.example.com","aud":["c1","c2"],"azp":"c2","nonce":"n1","exp": now_ts + 300}),
        )?;
        assert!(verify_asymmetric_id_token(&wrong_aud, &jwks, &val).is_err());
        let wrong_nonce = sign_es256_jwt(
            &es256_kp,
            "k1",
            &json!({"iss":"https://idp.example.com","aud":"c1","nonce":"wrong","exp": now_ts + 300}),
        )?;
        assert!(verify_asymmetric_id_token(&wrong_nonce, &jwks, &val).is_err());

        // 4. Negative GoogleSignIn / MicrosoftSignIn / MobileSsoHandOff unseal & email validation
        assert!(!is_valid_email("not-an-email"));
        assert!(!is_valid_email("a@b"));
        assert!(!is_valid_email("a@.com"));
        let bad_g: Map<String, Value> = serde_json::from_value(json!({"iss":"https://evil.com"}))?;
        assert!(GoogleSignIn::read_identity(&bad_g, "n").is_err());
        let bad_g2: Map<String, Value> =
            serde_json::from_value(json!({"iss":"https://accounts.google.com","nonce":"wrong"}))?;
        assert!(GoogleSignIn::read_identity(&bad_g2, "n").is_err());
        let bad_g3: Map<String, Value> = serde_json::from_value(
            json!({"iss":"https://accounts.google.com","nonce":"n","sub":"s","email":"a@gmail.com","email_verified":false}),
        )?;
        assert!(GoogleSignIn::read_identity(&bad_g3, "n").is_err());

        let bad_m1: Map<String, Value> = serde_json::from_value(json!({}))?;
        assert!(MicrosoftSignIn::read_identity(&bad_m1, "n").is_err());
        let bad_m2: Map<String, Value> =
            serde_json::from_value(json!({"tid":"t1","iss":"https://wrong"}))?;
        assert!(MicrosoftSignIn::read_identity(&bad_m2, "n").is_err());
        let bad_m3: Map<String, Value> = serde_json::from_value(
            json!({"tid":"t1","iss":"https://login.microsoftonline.com/t1/v2.0","nonce":"wrong"}),
        )?;
        assert!(MicrosoftSignIn::read_identity(&bad_m3, "n").is_err());

        // MobileSsoHandOff unseal bad / short / tampered ciphertext & HTTP resolve_flow_id
        assert!(MobileSsoHandOff::unseal("code", "!!!").is_err());
        assert!(MobileSsoHandOff::unseal("code", &URL_SAFE_NO_PAD.encode([0u8; 10])).is_err());
        assert!(MobileSsoHandOff::unseal("code", &URL_SAFE_NO_PAD.encode([0u8; 40])).is_err());
        assert_eq!(
            MobileSsoHandOff::resolve_flow_id(Some("carried"), None, None, HttpProtocol::Https),
            Some("carried".to_string())
        );
        assert_eq!(
            MobileSsoHandOff::resolve_flow_id(None, None, Some("intent-flow"), HttpProtocol::Http),
            Some("intent-flow".to_string())
        );

        // ProviderSignInGate remaining branches
        let open = ProviderSignInAccountCheck {
            is_sso_required: false,
            awaiting_first_account: false,
            disable_signup: true,
        };
        assert!(matches!(
            evaluate_provider_sign_in_gate("Microsoft", open, None),
            ProviderSignInDecision::Refuse { .. }
        ));
        assert!(matches!(
            evaluate_provider_sign_in_gate(
                "Microsoft",
                open,
                Some(ExistingProviderUser {
                    is_blocked: true,
                    enable_two_factor_auth: false,
                    is_master_admin: false,
                    is_email_verified: true,
                })
            ),
            ProviderSignInDecision::Refuse { .. }
        ));
        assert!(matches!(
            evaluate_provider_sign_in_gate(
                "Microsoft",
                open,
                Some(ExistingProviderUser {
                    is_blocked: false,
                    enable_two_factor_auth: false,
                    is_master_admin: false,
                    is_email_verified: false,
                })
            ),
            ProviderSignInDecision::Refuse { .. }
        ));
        assert_eq!(
            evaluate_provider_sign_in_gate(
                "Microsoft",
                open,
                Some(ExistingProviderUser {
                    is_blocked: false,
                    enable_two_factor_auth: false,
                    is_master_admin: false,
                    is_email_verified: true,
                })
            ),
            ProviderSignInDecision::SignInExisting
        );
        Ok(())
    }

    #[tokio::test]
    async fn oidc_exhaustive_jws_exchange_provider_and_mobile_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use aws_lc_rs::signature::{
            ECDSA_P521_SHA512_FIXED_SIGNING, RSA_PKCS1_SHA384, RSA_PKCS1_SHA512, RSA_PSS_SHA384,
            RSA_PSS_SHA512,
        };

        let key = TokenSigningKey::from_encryption_secret(Some("oidc-exhaustive-key"));
        let now = Utc
            .with_ymd_and_hms(2026, 6, 1, 0, 0, 0)
            .single()
            .ok_or("ts")?;
        let wrong_cookie_tok = JsonWebToken::sign_json_payload(&key, Map::new(), 60, Some(now))?;
        assert!(verify_oidc_state_cookie(&key, &wrong_cookie_tok, Some(now)).is_err());
        let p = OidcAuthParameters::generate();
        assert!(build_oidc_authorization_url("not a url", "c", "r", "openid", &p, false).is_err());

        // SSRF fetcher edge cases: no host, bracketed IPv6 loopback, DNS failure
        let ssrf = SsrfGuardedOidcHttpFetcher::default();
        assert!(ssrf
            .fetch(Method::GET, "mailto:a@b", HeaderMap::new(), None)
            .await
            .is_err());
        assert!(ssrf
            .fetch(Method::GET, "http://[::1]/x", HeaderMap::new(), None)
            .await
            .is_err());
        assert!(ssrf
            .fetch(
                Method::GET,
                "https://nonexistent.invalid/disc",
                HeaderMap::new(),
                None
            )
            .await
            .is_err());

        // Asymmetric JWS verification across RS384/RS512/PS384/PS512/ES512 + malformed JWKs & JWTs
        let rng = SystemRandom::new();
        let rsa_kp = RsaKeyPair::generate(KeySize::Rsa2048)?;
        let (n, e) = extract_rsa_n_e_from_pkcs1_der(rsa_kp.public_key().as_ref())?;
        let rsa_jwk = Jwk {
            kty: "RSA".to_string(),
            kid: Some("r1".to_string()),
            key_use: Some("sig".to_string()),
            alg: None,
            n: Some(URL_SAFE_NO_PAD.encode(&n)),
            e: Some(URL_SAFE_NO_PAD.encode(&e)),
            crv: None,
            x: None,
            y: None,
        };
        let p521_pk8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P521_SHA512_FIXED_SIGNING, &rng)?;
        let p521_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P521_SHA512_FIXED_SIGNING, p521_pk8.as_ref())?;
        let p521_pub = p521_kp.public_key().as_ref();
        let p521_jwk = Jwk {
            kty: "EC".to_string(),
            kid: Some("ec521".to_string()),
            key_use: Some("sig".to_string()),
            alg: Some("ES512".to_string()),
            n: None,
            e: None,
            crv: Some("P-521".to_string()),
            x: Some(URL_SAFE_NO_PAD.encode(&p521_pub[1..67])),
            y: Some(URL_SAFE_NO_PAD.encode(&p521_pub[67..133])),
        };
        let jwks = JwkSet {
            keys: vec![rsa_jwk.clone(), p521_jwk.clone()],
        };

        let sign_rsa = |alg: &str,
                        enc: &'static dyn aws_lc_rs::signature::RsaEncoding,
                        claims: &Value|
         -> Result<String, Box<dyn std::error::Error>> {
            let h = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({"alg": alg, "kid": "r1"}))?);
            let mut signed = Map::new();
            signed.insert("iat".to_string(), json!(now.timestamp()));
            signed.extend(claims.as_object().cloned().unwrap_or_default());
            let pl = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&signed)?);
            let input = format!("{h}.{pl}");
            let mut sb = vec![0u8; rsa_kp.public_modulus_len()];
            rsa_kp.sign(enc, &rng, input.as_bytes(), &mut sb)?;
            Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(&sb)))
        };

        let all_algs: Vec<String> = ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHMS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let valid_claims = json!({
            "iss": "https://idp.test",
            "aud": ["cid"],
            "sub": "u1",
            "nonce": "n1",
            "exp": now.timestamp() + 600,
        });
        for (alg, enc) in [
            (
                "RS384",
                &RSA_PKCS1_SHA384 as &'static dyn aws_lc_rs::signature::RsaEncoding,
            ),
            ("RS512", &RSA_PKCS1_SHA512),
            ("PS384", &RSA_PSS_SHA384),
            ("PS512", &RSA_PSS_SHA512),
        ] {
            let tok = sign_rsa(alg, enc, &valid_claims)?;
            let verified = verify_asymmetric_id_token(
                &tok,
                &jwks,
                &IdTokenValidation {
                    allowed_algs: &all_algs,
                    expected_issuers: &["https://idp.test"],
                    expected_audience: "cid",
                    expected_nonce: Some("n1"),
                    clock_tolerance_seconds: 60,
                    now: Some(now),
                },
            )?;
            assert_eq!(verified["sub"], "u1");
        }

        // ES512 verification
        let es512_h =
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({"alg":"ES512","kid":"ec521"}))?);
        let es512_p = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&valid_claims)?);
        let es512_in = format!("{es512_h}.{es512_p}");
        let es512_sig = p521_kp.sign(&rng, es512_in.as_bytes())?;
        let es512_tok = format!("{es512_in}.{}", URL_SAFE_NO_PAD.encode(es512_sig.as_ref()));
        assert!(verify_asymmetric_id_token(
            &es512_tok,
            &jwks,
            &IdTokenValidation {
                allowed_algs: &all_algs,
                expected_issuers: &["https://idp.test"],
                expected_audience: "cid",
                expected_nonce: Some("n1"),
                clock_tolerance_seconds: 60,
                now: Some(now),
            }
        )
        .is_ok());

        // Malformed ID token structural & claim errors
        let val_cfg = IdTokenValidation {
            allowed_algs: &all_algs,
            expected_issuers: &["https://idp.test"],
            expected_audience: "cid",
            expected_nonce: Some("n1"),
            clock_tolerance_seconds: 60,
            now: Some(now),
        };
        assert!(verify_asymmetric_id_token("", &jwks, &val_cfg).is_err());
        assert!(verify_asymmetric_id_token("a.b.", &jwks, &val_cfg).is_err());
        assert!(verify_asymmetric_id_token(
            &format!("{}.b.c", URL_SAFE_NO_PAD.encode(b"{bad")),
            &jwks,
            &val_cfg
        )
        .is_err());
        assert!(verify_asymmetric_id_token(
            &format!("{}.b.c", URL_SAFE_NO_PAD.encode(b"{}")),
            &jwks,
            &val_cfg
        )
        .is_err());
        assert!(verify_asymmetric_id_token(
            &format!(
                "{}.b.!!!",
                URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","kid":"r1"}"#)
            ),
            &jwks,
            &val_cfg
        )
        .is_err());
        assert!(verify_asymmetric_id_token(
            &format!(
                "{}.b.AAAA",
                URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","kid":"r1"}"#)
            ),
            &jwks,
            &val_cfg
        )
        .is_err());

        // Bad payload b64/JSON signed properly with RSA
        let sign_raw_payload = |pl_b64: &str| -> Result<String, Box<dyn std::error::Error>> {
            let h = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","kid":"r1"}"#);
            let inp = format!("{h}.{pl_b64}");
            let mut sb = vec![0u8; rsa_kp.public_modulus_len()];
            rsa_kp.sign(&RSA_PKCS1_SHA256, &rng, inp.as_bytes(), &mut sb)?;
            Ok(format!("{inp}.{}", URL_SAFE_NO_PAD.encode(&sb)))
        };
        assert!(verify_asymmetric_id_token(&sign_raw_payload("!!!")?, &jwks, &val_cfg).is_err());
        assert!(verify_asymmetric_id_token(
            &sign_raw_payload(&URL_SAFE_NO_PAD.encode(b"{bad"))?,
            &jwks,
            &val_cfg
        )
        .is_err());

        // Missing exp, missing iss, aud array not matching, aud non-string, missing nonce, mismatched nonce
        for bad_claims in [
            json!({"iss": "https://idp.test", "aud": "cid", "nonce": "n1"}),
            json!({"aud": "cid", "nonce": "n1", "exp": now.timestamp() + 60}),
            json!({"iss": "https://idp.test", "aud": ["other"], "nonce": "n1", "exp": now.timestamp() + 60}),
            json!({"iss": "https://idp.test", "aud": 123, "nonce": "n1", "exp": now.timestamp() + 60}),
            json!({"iss": "https://idp.test", "aud": "cid", "exp": now.timestamp() + 60}),
            json!({"iss": "https://idp.test", "aud": "cid", "nonce": "wrong", "exp": now.timestamp() + 60}),
        ] {
            let tok = sign_rsa("RS256", &RSA_PKCS1_SHA256, &bad_claims)?;
            assert!(verify_asymmetric_id_token(&tok, &jwks, &val_cfg).is_err());
        }

        // Direct verify_jws_with_jwk malformed JWK branches
        let empty_jwk = Jwk {
            kty: "RSA".into(),
            kid: None,
            key_use: None,
            alg: None,
            n: None,
            e: None,
            crv: None,
            x: None,
            y: None,
        };
        assert!(!verify_jws_with_jwk("RS256", &empty_jwk, b"m", b"s"));
        let bad_rsa_b64 = Jwk {
            n: Some("!!!".into()),
            e: Some("AQAB".into()),
            ..empty_jwk.clone()
        };
        assert!(!verify_jws_with_jwk("RS256", &bad_rsa_b64, b"m", b"s"));
        let ec_wrong_crv = Jwk {
            kty: "EC".into(),
            crv: Some("P-384".into()),
            ..empty_jwk.clone()
        };
        assert!(!verify_jws_with_jwk("ES256", &ec_wrong_crv, b"m", b"s"));
        let ec_missing_xy = Jwk {
            kty: "EC".into(),
            crv: Some("P-256".into()),
            ..empty_jwk.clone()
        };
        assert!(!verify_jws_with_jwk("ES256", &ec_missing_xy, b"m", b"s"));
        let ec_bad_b64 = Jwk {
            kty: "EC".into(),
            crv: Some("P-256".into()),
            x: Some("!!!".into()),
            y: Some("AA".into()),
            ..empty_jwk.clone()
        };
        assert!(!verify_jws_with_jwk("ES256", &ec_bad_b64, b"m", b"s"));
        let ec_bad_len = Jwk {
            kty: "EC".into(),
            crv: Some("P-256".into()),
            x: Some(URL_SAFE_NO_PAD.encode([1u8; 4])),
            y: Some(URL_SAFE_NO_PAD.encode([2u8; 4])),
            ..empty_jwk.clone()
        };
        assert!(!verify_jws_with_jwk("ES256", &ec_bad_len, b"m", b"s"));
        let okp_bad_crv = Jwk {
            kty: "OKP".into(),
            crv: Some("X25519".into()),
            ..empty_jwk.clone()
        };
        assert!(!verify_jws_with_jwk("EdDSA", &okp_bad_crv, b"m", b"s"));
        let okp_no_x = Jwk {
            kty: "OKP".into(),
            crv: Some("Ed25519".into()),
            ..empty_jwk.clone()
        };
        assert!(!verify_jws_with_jwk("EdDSA", &okp_no_x, b"m", b"s"));
        let okp_bad_x = Jwk {
            kty: "OKP".into(),
            crv: Some("Ed25519".into()),
            x: Some("!!!".into()),
            ..empty_jwk.clone()
        };
        assert!(!verify_jws_with_jwk("EdDSA", &okp_bad_x, b"m", b"s"));
        assert!(!verify_jws_with_jwk("RS256", &okp_no_x, b"m", b"s"));

        // complete_oidc_code_exchange error branches (discovery, token, JWKS, userinfo, invalid email)
        let mut resp_map = HashMap::new();
        resp_map.insert(
            "https://idp.test/disc".to_string(),
            OidcHttpResponse {
                status: 500,
                body: vec![],
            },
        );
        let f = MockOidcFetcher {
            responses: resp_map,
        };
        assert!(complete_oidc_code_exchange(
            &f,
            "https://idp.test/disc",
            "cid",
            "sec",
            "r",
            "c",
            "v",
            "n1",
            "email",
            Some(now)
        )
        .await
        .is_err());

        let run_mock = |disc: OidcHttpResponse,
                        tok: Option<OidcHttpResponse>,
                        jwks_r: Option<OidcHttpResponse>,
                        ui: Option<OidcHttpResponse>| {
            let mut m = HashMap::new();
            m.insert(
                "https://idp.test/disc/.well-known/openid-configuration".to_string(),
                disc,
            );
            if let Some(t) = tok {
                m.insert("https://idp.test/tok".to_string(), t);
            }
            if let Some(j) = jwks_r {
                m.insert("https://idp.test/jwks".to_string(), j);
            }
            if let Some(u) = ui {
                m.insert("https://idp.test/ui".to_string(), u);
            }
            MockOidcFetcher { responses: m }
        };
        let ok_disc = OidcHttpResponse {
            status: 200,
            body: serde_json::to_vec(&json!({
                "issuer": "https://idp.test",
                "authorization_endpoint": "https://idp.test/auth",
                "token_endpoint": "https://idp.test/tok",
                "jwks_uri": "https://idp.test/jwks",
                "userinfo_endpoint": "https://idp.test/ui",
                "id_token_signing_alg_values_supported": ["RS256"]
            }))?,
        };
        let ok_jwks = OidcHttpResponse {
            status: 200,
            body: serde_json::to_vec(&jwks)?,
        };
        let no_email_tok = sign_rsa("RS256", &RSA_PKCS1_SHA256, &valid_claims)?;
        let bad_email_tok = sign_rsa(
            "RS256",
            &RSA_PKCS1_SHA256,
            &json!({
                "iss":"https://idp.test","aud":"cid","sub":"s1","nonce":"n1","exp":now.timestamp()+60,"email":"not-an-email"
            }),
        )?;

        // Bad discovery JSON & HS256-only discovery
        assert!(complete_oidc_code_exchange(
            &run_mock(
                OidcHttpResponse {
                    status: 200,
                    body: b"{bad".to_vec()
                },
                None,
                None,
                None
            ),
            "https://idp.test/disc",
            "cid",
            "sec",
            "r",
            "c",
            "v",
            "n1",
            "email",
            Some(now)
        )
        .await
        .is_err());
        assert!(complete_oidc_code_exchange(&run_mock(OidcHttpResponse { status: 200, body: serde_json::to_vec(&json!({"issuer":"https://idp.test","authorization_endpoint":"a","token_endpoint":"t","jwks_uri":"j","id_token_signing_alg_values_supported":["HS256"]}))? }, None, None, None), "https://idp.test/disc", "cid", "sec", "r", "c", "v", "n1", "email", Some(now)).await.is_err());
        // Token errors: 400, bad JSON, missing id_token
        assert!(complete_oidc_code_exchange(
            &run_mock(
                ok_disc.clone(),
                Some(OidcHttpResponse {
                    status: 400,
                    body: vec![]
                }),
                None,
                None
            ),
            "https://idp.test/disc",
            "cid",
            "sec",
            "r",
            "c",
            "v",
            "n1",
            "email",
            Some(now)
        )
        .await
        .is_err());
        assert!(complete_oidc_code_exchange(
            &run_mock(
                ok_disc.clone(),
                Some(OidcHttpResponse {
                    status: 200,
                    body: b"{bad".to_vec()
                }),
                None,
                None
            ),
            "https://idp.test/disc",
            "cid",
            "sec",
            "r",
            "c",
            "v",
            "n1",
            "email",
            Some(now)
        )
        .await
        .is_err());
        assert!(complete_oidc_code_exchange(
            &run_mock(
                ok_disc.clone(),
                Some(OidcHttpResponse {
                    status: 200,
                    body: b"{}".to_vec()
                }),
                None,
                None
            ),
            "https://idp.test/disc",
            "cid",
            "sec",
            "r",
            "c",
            "v",
            "n1",
            "email",
            Some(now)
        )
        .await
        .is_err());
        // JWKS errors: 500, bad JSON
        let ok_tok_no_at = OidcHttpResponse {
            status: 200,
            body: serde_json::to_vec(&json!({"id_token": no_email_tok}))?,
        };
        assert!(complete_oidc_code_exchange(
            &run_mock(
                ok_disc.clone(),
                Some(ok_tok_no_at.clone()),
                Some(OidcHttpResponse {
                    status: 500,
                    body: vec![]
                }),
                None
            ),
            "https://idp.test/disc",
            "cid",
            "sec",
            "r",
            "c",
            "v",
            "n1",
            "email",
            Some(now)
        )
        .await
        .is_err());
        assert!(complete_oidc_code_exchange(
            &run_mock(
                ok_disc.clone(),
                Some(ok_tok_no_at.clone()),
                Some(OidcHttpResponse {
                    status: 200,
                    body: b"{bad".to_vec()
                }),
                None
            ),
            "https://idp.test/disc",
            "cid",
            "sec",
            "r",
            "c",
            "v",
            "n1",
            "email",
            Some(now)
        )
        .await
        .is_err());
        // Missing email and no access_token for userinfo
        assert!(complete_oidc_code_exchange(
            &run_mock(
                ok_disc.clone(),
                Some(ok_tok_no_at),
                Some(ok_jwks.clone()),
                None
            ),
            "https://idp.test/disc",
            "cid",
            "sec",
            "r",
            "c",
            "v",
            "n1",
            "email",
            Some(now)
        )
        .await
        .is_err());
        // Userinfo errors: bad access_token header, 500, bad JSON, missing email
        let bad_at_tok = OidcHttpResponse {
            status: 200,
            body: serde_json::to_vec(
                &json!({"id_token": no_email_tok, "access_token": "bad\nheader"}),
            )?,
        };
        assert!(complete_oidc_code_exchange(
            &run_mock(
                ok_disc.clone(),
                Some(bad_at_tok),
                Some(ok_jwks.clone()),
                None
            ),
            "https://idp.test/disc",
            "cid",
            "sec",
            "r",
            "c",
            "v",
            "n1",
            "email",
            Some(now)
        )
        .await
        .is_err());
        let ok_tok_with_at = OidcHttpResponse {
            status: 200,
            body: serde_json::to_vec(&json!({"id_token": no_email_tok, "access_token": "at1"}))?,
        };
        assert!(complete_oidc_code_exchange(
            &run_mock(
                ok_disc.clone(),
                Some(ok_tok_with_at.clone()),
                Some(ok_jwks.clone()),
                Some(OidcHttpResponse {
                    status: 500,
                    body: vec![]
                })
            ),
            "https://idp.test/disc",
            "cid",
            "sec",
            "r",
            "c",
            "v",
            "n1",
            "email",
            Some(now)
        )
        .await
        .is_err());
        assert!(complete_oidc_code_exchange(
            &run_mock(
                ok_disc.clone(),
                Some(ok_tok_with_at.clone()),
                Some(ok_jwks.clone()),
                Some(OidcHttpResponse {
                    status: 200,
                    body: b"{bad".to_vec()
                })
            ),
            "https://idp.test/disc",
            "cid",
            "sec",
            "r",
            "c",
            "v",
            "n1",
            "email",
            Some(now)
        )
        .await
        .is_err());
        // A userinfo answer about the token's subject, without an address:
        // OIDCUtil's own refusal of an answer without one.
        let no_address = complete_oidc_code_exchange(
            &run_mock(
                ok_disc.clone(),
                Some(ok_tok_with_at),
                Some(ok_jwks.clone()),
                Some(OidcHttpResponse {
                    status: 200,
                    body: br#"{"sub":"u1"}"#.to_vec(),
                }),
            ),
            "https://idp.test/disc",
            "cid",
            "sec",
            "r",
            "c",
            "v",
            "n1",
            "email",
            Some(now),
        )
        .await;
        assert!(matches!(
            no_address,
            Err(AuthError::BadData(message)) if message == "OIDC response did not include a usable 'email' claim"
        ));
        // An ID token issued to another party of the provider, or naming no subject
        for (azp, sub) in [("other", json!("s1")), ("cid", Value::Null)] {
            let mut claims = json!({
                "iss":"https://idp.test","aud":"cid","azp":azp,"sub":sub,"nonce":"n1","exp":now.timestamp()+60,"email":"ada@example.com"
            });
            if sub.is_null() {
                claims.as_object_mut().ok_or("claims")?.remove("sub");
            }
            let tok = sign_rsa("RS256", &RSA_PKCS1_SHA256, &claims)?;
            let resp = OidcHttpResponse {
                status: 200,
                body: serde_json::to_vec(&json!({"id_token": tok}))?,
            };
            let mock = run_mock(ok_disc.clone(), Some(resp), Some(ok_jwks.clone()), None);
            assert!(complete_oidc_code_exchange(
                &mock,
                "https://idp.test/disc",
                "cid",
                "sec",
                "r",
                "c",
                "v",
                "n1",
                "email",
                Some(now)
            )
            .await
            .is_err());
        }
        // Invalid email address returned by provider
        let bad_email_resp = OidcHttpResponse {
            status: 200,
            body: serde_json::to_vec(&json!({"id_token": bad_email_tok}))?,
        };
        assert!(complete_oidc_code_exchange(
            &run_mock(ok_disc, Some(bad_email_resp), Some(ok_jwks), None),
            "https://idp.test/disc",
            "cid",
            "sec",
            "r",
            "c",
            "v",
            "n1",
            "email",
            Some(now)
        )
        .await
        .is_err());

        // extract_oidc_name single given/family + custom nameClaimName branches
        let mut gm = Map::new();
        gm.insert("given_name".into(), Value::String("Ada".into()));
        assert_eq!(extract_oidc_name(&gm, None).as_deref(), Some("Ada"));
        let mut fm = Map::new();
        fm.insert("family_name".into(), Value::String("Lovelace".into()));
        assert_eq!(extract_oidc_name(&fm, None).as_deref(), Some("Lovelace"));
        assert_eq!(extract_oidc_name(&Map::new(), None), None);
        let mut custom = Map::new();
        custom.insert("full_name".into(), Value::String("Grace Hopper".into()));
        custom.insert("name".into(), Value::String("Fallback".into()));
        assert_eq!(
            extract_oidc_name(&custom, Some("full_name")).as_deref(),
            Some("Grace Hopper")
        );

        // GoogleSignIn::read_identity & MicrosoftSignIn::read_identity remaining error/value branches
        let mut gc = Map::new();
        assert!(GoogleSignIn::read_identity(&gc, "n").is_err());
        gc.insert(
            "iss".into(),
            Value::String("https://accounts.google.com".into()),
        );
        assert!(GoogleSignIn::read_identity(&gc, "n").is_err());
        gc.insert("nonce".into(), Value::String("n".into()));
        assert!(GoogleSignIn::read_identity(&gc, "n").is_err());
        gc.insert("sub".into(), Value::String("s1".into()));
        assert!(GoogleSignIn::read_identity(&gc, "n").is_err());
        gc.insert("email".into(), Value::String("ada@gmail.com".into()));
        gc.insert("email_verified".into(), Value::String("true".into()));
        gc.insert("auth_time".into(), Value::from(1_700_000_000i64));
        let g_id = GoogleSignIn::read_identity(&gc, "n")?;
        assert!(g_id.authenticated_at.is_some());
        let mut g_unverified = gc.clone();
        g_unverified.remove("email_verified");
        assert!(GoogleSignIn::read_identity(&g_unverified, "n").is_err());

        let mut mc = Map::new();
        mc.insert("tid".into(), Value::String("t-org".into()));
        mc.insert(
            "iss".into(),
            Value::String("https://login.microsoftonline.com/t-org/v2.0".into()),
        );
        assert!(MicrosoftSignIn::read_identity(&mc, "n").is_err());
        mc.insert("nonce".into(), Value::String("n".into()));
        assert!(MicrosoftSignIn::read_identity(&mc, "n").is_err());
        mc.insert("oid".into(), Value::String("o1".into()));
        assert!(MicrosoftSignIn::read_identity(&mc, "n").is_err());
        mc.insert("email".into(), Value::String("ada@org.com".into()));
        mc.insert("xms_edov".into(), Value::Bool(true));
        mc.insert("auth_time".into(), Value::from(1_700_000_000i64));
        assert!(MicrosoftSignIn::read_identity(&mc, "n")?
            .authenticated_at
            .is_some());
        mc.insert("xms_edov".into(), Value::String("true".into()));
        assert_eq!(
            MicrosoftSignIn::read_identity(&mc, "n")?.email,
            "ada@org.com"
        );

        // MobileSsoHandOff edge errors
        let http_intent = MobileSsoHandOff::build_intent_cookie("p1", None, HttpProtocol::Http);
        assert!(!http_intent.to_header_value().contains("SameSite=None"));
        assert!(
            MobileSsoHandOff::validate_request(&MobileSsoHandOffRequest {
                code_challenge: "short".into(),
                code_challenge_method: "plain".into(),
                state: "short".into(),
            })
            .is_err()
        );
        let mem = InMemoryChallengeStore::new();
        assert!(MobileSsoHandOff::take_flow(&mem, "short").await?.is_none());
        let valid_fid = generate_webauthn_challenge();
        mem.set(
            &format!("mobile-sso-flow-{}", sha256_b64url(&valid_fid)),
            "{bad".into(),
            Duration::from_secs(60),
        )
        .await?;
        assert!(MobileSsoHandOff::take_flow(&mem, &valid_fid)
            .await?
            .is_none());
        assert!(MobileSsoHandOff::exchange_authorization_code(
            &mem,
            &MobileSsoExchangeRequest {
                code: "short".into(),
                code_verifier: "v".repeat(64),
                state: "s".repeat(48),
            },
        )
        .await
        .is_err());
        assert!(
            MobileSsoHandOff::build_error_url("access_denied", Some("Denied by user"))
                .contains("errorDescription=")
        );

        // Non-UUID user_id sealed in mobile SSO code fails exchange cleanly
        let v = "v".repeat(64);
        let req = MobileSsoHandOffRequest {
            code_challenge: sha256_b64url(&v),
            code_challenge_method: "S256".into(),
            state: "s".repeat(48),
        };
        let bad_uid_signin = MobileSsoSignIn {
            access_token: "a".into(),
            refresh_token: "r".into(),
            refresh_token_expires_at: now.to_rfc3339(),
            user_id: "not-a-uuid".into(),
            email: "a@b.com".into(),
            name: "A".into(),
            is_master_admin: false,
            global_sso_token: None,
            sso_token: None,
            project_id: None,
        };
        let (bad_code, _) =
            MobileSsoHandOff::create_authorization_code(&mem, &req, &bad_uid_signin).await?;
        assert!(MobileSsoHandOff::exchange_authorization_code(
            &mem,
            &MobileSsoExchangeRequest {
                code: bad_code,
                code_verifier: v,
                state: req.state,
            },
        )
        .await
        .is_err());

        Ok(())
    }

    /// The hash an at_hash is of follows the token's algorithm, as
    /// oidc-token-hash picks it (its values for the access token "at-1").
    #[test]
    fn an_at_hash_is_of_the_hash_its_tokens_algorithm_uses() -> Result<(), AuthError> {
        let claims = |at_hash: &str| {
            let mut claims = Map::new();
            claims.insert("at_hash".to_string(), json!(at_hash));
            claims
        };
        let sha384 = "xuH6cm_HAD6l8eK5sNkZDBF4xMryPnlN";
        let sha512 = "4J8UayM9qUGnNqHaqK2rpChA_M6CMUIfl5gcZqvthBE";
        for (alg, at_hash) in [
            ("ES256", "R8PYaIQdcYEdkSc9TeGyiQ"),
            ("RS384", sha384),
            ("PS384", sha384),
            ("ES384", sha384),
            ("RS512", sha512),
            ("EdDSA", sha512),
        ] {
            check_access_token_hash(&claims(at_hash), alg, Some("at-1"))?;
        }
        assert!(check_access_token_hash(&claims(sha512), "ES384", Some("at-1")).is_err());
        assert!(check_access_token_hash(&claims(""), "ES256", Some("at-1")).is_err());
        Ok(())
    }

    fn extract_rsa_n_e_from_pkcs1_der(
        der: &[u8],
    ) -> Result<(Vec<u8>, Vec<u8>), Box<dyn std::error::Error>> {
        fn read_tlv(data: &[u8], pos: &mut usize) -> Result<(u8, Vec<u8>), String> {
            let tag = *data.get(*pos).ok_or("eof tag")?;
            *pos += 1;
            let b = *data.get(*pos).ok_or("eof len")?;
            *pos += 1;
            let len = if b < 0x80 {
                usize::from(b)
            } else {
                let nbytes = usize::from(b & 0x7f);
                let mut l = 0usize;
                for _ in 0..nbytes {
                    l = (l << 8) | usize::from(*data.get(*pos).ok_or("eof long len")?);
                    *pos += 1;
                }
                l
            };
            let end = *pos + len;
            let val = data.get(*pos..end).ok_or("eof val")?.to_vec();
            *pos = end;
            Ok((tag, val))
        }
        let mut pos = 0;
        let (tag, seq) = read_tlv(der, &mut pos)?;
        assert_eq!(tag, 0x30);
        let mut spos = 0;
        let (t1, n) = read_tlv(&seq, &mut spos)?;
        let (t2, e) = read_tlv(&seq, &mut spos)?;
        assert_eq!(t1, 0x02);
        assert_eq!(t2, 0x02);
        let strip = |v: Vec<u8>| -> Vec<u8> {
            if v.first() == Some(&0) && v.len() > 1 {
                v[1..].to_vec()
            } else {
                v
            }
        };
        Ok((strip(n), strip(e)))
    }
}
