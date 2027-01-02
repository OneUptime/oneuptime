//! OIDC discovery, SSRF-guarded HTTP fetcher, strict asymmetric JWS/JWKS
//! verification (`aws-lc-rs`), and authorization code exchange.

use super::{
    OidcEmailVerification, ProviderEmailVerification, ALLOWED_ASYMMETRIC_ID_TOKEN_ALGORITHMS,
    ID_TOKEN_CLOCK_TOLERANCE_SECONDS, OIDC_RESPONSE_REFUSAL,
};
use crate::passkeys::encode_rsa_pkcs1_public_key_der;
use crate::AuthError;
use async_trait::async_trait;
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
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256, Sha384, Sha512};
use std::net::IpAddr;
use subtle::ConstantTimeEq;
use url::Url;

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
    /// Whether the provider includes the `iss` authorization response parameter (RFC 9207).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization_response_iss_parameter_supported: Option<bool>,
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

/// The algorithms `discovery`'s provider may sign its ID tokens with, or why nobody can sign in
/// through it: those it names are none that OneUptime takes.
pub(crate) fn usable_id_token_algorithms(
    discovery: &OidcDiscoveryDocument,
) -> Result<Vec<String>, AuthError> {
    let advertised = discovery.id_token_signing_alg_values_supported.as_deref();
    let allowed = resolve_allowed_id_token_algorithms(advertised);
    if allowed.is_empty() {
        return Err(AuthError::BadData(
            "OIDC provider does not advertise any supported asymmetric ID token signing algorithm."
                .to_string(),
        ));
    }
    Ok(allowed)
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
#[derive(Debug, Clone, Default)]
pub struct SsrfGuardedOidcHttpFetcher {
    /// SSRF validation policy (loopback/link-local/IMDS always blocked; private allowed only if configured).
    pub policy: SsrfPolicy,
    /// Retry / timeout / max response size config.
    pub retry: RetryConfig,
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
            policy: SsrfPolicy::egress(blocks_private),
            retry: RetryConfig::default(),
        }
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

/// The most keys of a provider that one ID token is checked against. Each of them costs a reading
/// of the whole token. A provider signs with a key or two at a time, and its tokens name theirs
/// once it lists more (OpenID Connect Core §10.1).
const MAX_ID_TOKEN_CANDIDATE_KEYS: usize = 16;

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

    // Its `crit` lists what a reader has to understand of the header to take the token at all
    // (RFC 7515 §4.1.11), and nothing that may stand there is understood here.
    if header.contains_key("crit") {
        return Err(AuthError::BadData(
            "The ID token's header names a critical extension that OneUptime does not know."
                .to_string(),
        ));
    }

    let kid = header.get("kid").and_then(Value::as_str);
    let signature_bytes = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|_| AuthError::BadData("Invalid ID token signature encoding.".to_string()))?;
    let signing_input = format!("{header_b64}.{payload_b64}");

    let mut candidates = jwks
        .keys
        .iter()
        .filter(|k| {
            // A key that names its algorithm is for that one alone (RFC 7517 §4.4).
            k.key_use.as_deref().is_none_or(|u| u == "sig")
                && k.alg.as_deref().is_none_or(|own| own == alg)
                && kid.is_none_or(|wanted| k.kid.as_deref() == Some(wanted))
                && is_kind_of_key_for(alg, k)
        })
        .peekable();

    if candidates.peek().is_none() {
        return Err(AuthError::BadData(
            "No matching public signing key found in JWKS.".to_string(),
        ));
    }

    let is_verified = candidates
        .by_ref()
        .take(MAX_ID_TOKEN_CANDIDATE_KEYS)
        .any(|jwk| verify_jws_with_jwk(alg, jwk, signing_input.as_bytes(), &signature_bytes));
    if !is_verified {
        let refusal = if candidates.peek().is_some() {
            format!(
                "The ID token was signed with none of the first {MAX_ID_TOKEN_CANDIDATE_KEYS} keys \
                 of the provider that it may be signed with. A provider that lists more has to name \
                 the one it signed with in the token's \"kid\", and give each key a \"kid\" of its \
                 own."
            )
        } else {
            "ID token cryptographic signature verification failed.".to_string()
        };
        return Err(AuthError::BadData(refusal));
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
pub(super) fn check_access_token_hash(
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

/// Whether `jwk` is of the kind, and on the curve, that `alg` signs with: no other key of a
/// provider can have signed a token that says `alg`.
fn is_kind_of_key_for(alg: &str, jwk: &Jwk) -> bool {
    let curve = jwk.crv.as_deref();
    match alg {
        "ES256" => jwk.kty == "EC" && curve == Some("P-256"),
        "ES384" => jwk.kty == "EC" && curve == Some("P-384"),
        "ES512" => jwk.kty == "EC" && curve == Some("P-521"),
        "EdDSA" => jwk.kty == "OKP" && curve == Some("Ed25519"),
        _ => jwk.kty == "RSA",
    }
}

pub(super) fn verify_jws_with_jwk(alg: &str, jwk: &Jwk, message: &[u8], signature: &[u8]) -> bool {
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

/// What a provider answers when it is asked for its discovery document, at its `discoveryURL` as
/// openid-client's `Issuer.discover` asks (SSRF-guarded by `fetcher`). An error says why it could
/// not be asked, for the log: it may name addresses of the server's own network.
pub(crate) async fn fetch_oidc_discovery(
    fetcher: &dyn OidcHttpFetcher,
    discovery_url: &str,
) -> Result<OidcHttpResponse, AuthError> {
    let resolved_url = normalize_oidc_discovery_url(discovery_url);
    fetcher
        .fetch(Method::GET, &resolved_url, HeaderMap::new(), None)
        .await
}

/// The discovery document a provider answered with.
pub(crate) fn read_oidc_discovery(
    answer: &OidcHttpResponse,
) -> Result<OidcDiscoveryDocument, AuthError> {
    if !(200..300).contains(&answer.status) {
        return Err(AuthError::BadData(format!(
            "OIDC discovery failed with HTTP {}.",
            answer.status
        )));
    }
    serde_json::from_slice(&answer.body)
        .map_err(|_| AuthError::BadData("Invalid OIDC discovery JSON document.".to_string()))
}

/// Executes OIDC discovery, code exchange, strict asymmetric ID token verification, and userinfo lookup.
#[cfg(any(test, feature = "testing"))]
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
        None,
        now,
    )
    .await
}

/// Validates the RFC 9207 authorization-response `iss` query parameter against the discovered
/// issuer before exchanging the authorization code.
fn check_authorization_response_iss(
    discovery: &OidcDiscoveryDocument,
    returned_iss: Option<&str>,
) -> Result<(), AuthError> {
    match returned_iss {
        Some(iss) => {
            if iss == discovery.issuer {
                return Ok(());
            }
            if let Some((prefix, suffix)) = discovery.issuer.split_once("{tenantid}") {
                if let Some(rest) = iss.strip_prefix(prefix) {
                    if let Some(tenant) = rest.strip_suffix(suffix) {
                        if !tenant.is_empty() && !tenant.contains('/') {
                            return Ok(());
                        }
                    }
                }
            }
            Err(AuthError::BadData(format!(
                "OIDC authorization response issuer mismatch. Expected {} but got {iss}",
                discovery.issuer
            )))
        }
        None if discovery.authorization_response_iss_parameter_supported == Some(true) => {
            Err(AuthError::BadData(
                "OIDC authorization response missing required iss parameter.".to_string(),
            ))
        }
        None => Ok(()),
    }
}

/// Like [`complete_oidc_code_exchange`], also honoring a provider-configured `name_claim_name`
/// before falling back to `name` or `given_name` + `family_name` (`#14488` Finding 16) and
/// verifying the RFC 9207 `iss` authorization-response parameter when present or advertised.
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
    returned_iss: Option<&str>,
    now: Option<DateTime<Utc>>,
) -> Result<OidcCallbackOutcome, AuthError> {
    // 1. Discovery (SSRF-guarded) & RFC 9207 `iss` check before token exchange
    let discovery = read_oidc_discovery(&fetch_oidc_discovery(fetcher, discovery_url).await?)?;
    check_authorization_response_iss(&discovery, returned_iss)?;

    let allowed_algs = usable_id_token_algorithms(&discovery)?;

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
    if let Some(iss) = returned_iss {
        let token_iss = claims
            .get("iss")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if iss != token_iss {
            return Err(AuthError::BadData(format!(
                "OIDC authorization response issuer mismatch. Expected {token_iss} but got {iss}"
            )));
        }
    }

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

pub(super) fn extract_oidc_name(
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

/// Whether `raw` (JavaScript whitespace around it aside) is one email address,
/// as Node's `Email.isValid` reads one (`ou_config::js::is_valid_email`).
pub fn is_valid_email(raw: &str) -> bool {
    ou_config::js::is_valid_email(raw)
}
