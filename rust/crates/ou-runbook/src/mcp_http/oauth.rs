//! OAuth2 client-credentials token caching and authentication for MCP HTTP servers, shared
//! between the server (`ou-ai`) and the Runner (`ou-runbook`).

use std::collections::HashMap;
use std::fmt;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use base64::Engine as _;
use parking_lot::Mutex;

use super::egress::McpEgress;
use super::error::{FailureKind, McpError};
use super::{field, read_text, timed_out};
use crate::js_json::{self, encode_uri_component, js_slice, JsJson};
use crate::kubectl_policy::js_trim;

/// How long before its expiry a cached token is replaced (`TOKEN_REFRESH_MARGIN_MS`).
const TOKEN_REFRESH_MARGIN: Duration = Duration::from_secs(60);
/// How long a token that names no lifetime is kept (`DEFAULT_TOKEN_LIFETIME_MS`).
const DEFAULT_TOKEN_LIFETIME: Duration = Duration::from_secs(5 * 60);
/// The longest a token is kept, in seconds (`MAX_TOKEN_LIFETIME_MS`).
const MAX_TOKEN_LIFETIME_SECS: f64 = 24.0 * 60.0 * 60.0;
/// How much of a token answer is read (`MAX_TOKEN_RESPONSE_BYTES`).
const MAX_TOKEN_RESPONSE_BYTES: usize = 64 * 1024;
/// How many tokens are held before they are all forgotten (`MAX_CACHED_TOKENS`).
const MAX_CACHED_TOKENS: usize = 500;
/// How deep a token answer is parsed.
const MAX_TOKEN_ANSWER_DEPTH: usize = 64;

/// OAuth2 client-credentials settings (`McpOAuthClientCredentials`).
#[derive(Clone, PartialEq, Eq)]
pub struct OAuthClient {
    /// The token endpoint URL.
    pub token_url: String,
    /// OAuth client ID.
    pub client_id: String,
    /// OAuth client secret.
    pub client_secret: String,
    /// Optional OAuth scope.
    pub scope: Option<String>,
    /// Optional OAuth audience.
    pub audience: Option<String>,
}

impl fmt::Debug for OAuthClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthClient")
            .field("token_url", &self.token_url)
            .field("client_id", &self.client_id)
            .field("client_secret", &"[REDACTED]")
            .field("scope", &self.scope)
            .field("audience", &self.audience)
            .finish()
    }
}

/// How a client authenticates to the token URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClientAuth {
    /// HTTP Basic, the client ID and secret URI-encoded.
    Basic,
    /// The client ID and secret in the form.
    Post,
}

/// A cached OAuth access token and its expiry instant.
#[derive(Clone)]
struct CachedToken {
    access_token: String,
    expires_at: Instant,
}

/// The cached OAuth access token is a secret and never printed in `{:?}` output.
impl fmt::Debug for CachedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedToken")
            .field("access_token_set", &!self.access_token.is_empty())
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// Process-wide cache of OAuth access tokens by server/settings key.
fn token_cache() -> &'static Mutex<HashMap<String, CachedToken>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedToken>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Process-wide cache of which client-auth method each token URL accepted last.
fn client_auth_cache() -> &'static Mutex<HashMap<String, ClientAuth>> {
    static CACHE: OnceLock<Mutex<HashMap<String, ClientAuth>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Scopes the client-auth method cache key by server/tenant `cache_key` and canonicalized
/// `origin + path` (stripping query strings/fragments) so arbitrary query variations cannot
/// inflate heap usage and tenants do not share auth-method hints.
fn client_auth_cache_key(cache_key: &str, token_url: &str) -> String {
    let normalized_url = url::Url::parse(token_url)
        .map(|mut parsed| {
            parsed.set_query(None);
            parsed.set_fragment(None);
            parsed.to_string()
        })
        .unwrap_or_else(|_| token_url.to_string());
    format!("{cache_key}|{normalized_url}")
}

/// Why a token request failed: the token URL refused the client's way of authenticating (the
/// other is tried), or anything else.
enum TokenFailure {
    ClientAuthRefused(McpError),
    Other(McpError),
}

/// Node's `McpSignIn` OAuth client-credentials token fetcher and cache handle.
#[derive(Debug, Clone)]
pub struct OAuthTokenClient {
    oauth: OAuthClient,
    cache_key: String,
}

impl OAuthTokenClient {
    /// Creates an OAuth token fetcher keyed by `cache_key`.
    pub fn new(oauth: OAuthClient, cache_key: String) -> Self {
        Self { oauth, cache_key }
    }

    /// Drops the cached access token so the next request asks the token URL again.
    pub fn forget_access_token(&self) {
        token_cache().lock().remove(&self.cache_key);
    }

    /// Node's `getAccessToken`: returns a cached token not about to expire, or requests a new one
    /// using the method this token URL accepted last (defaulting to HTTP Basic, falling back to
    /// form body POST).
    pub async fn access_token(
        &self,
        egress: &McpEgress,
        timeout: Duration,
    ) -> Result<String, McpError> {
        if self.oauth.token_url.is_empty()
            || self.oauth.client_id.is_empty()
            || self.oauth.client_secret.is_empty()
        {
            return Err(McpError::new(
                FailureKind::TokenRequestFailed,
                "OAuth client credentials need a token URL, a client ID and a client secret.",
            ));
        }
        let cached = token_cache().lock().get(&self.cache_key).cloned();
        if let Some(token) = cached.filter(|token| {
            token
                .expires_at
                .checked_sub(TOKEN_REFRESH_MARGIN)
                .is_some_and(|refresh_at| refresh_at > Instant::now())
        }) {
            return Ok(token.access_token);
        }
        let auth_key = client_auth_cache_key(&self.cache_key, &self.oauth.token_url);
        let first = client_auth_cache()
            .lock()
            .get(auth_key.as_str())
            .copied()
            .unwrap_or(ClientAuth::Basic);
        let token = match self.request_token(first, egress, timeout).await {
            Ok(token) => token,
            Err(TokenFailure::Other(error)) => return Err(error),
            Err(TokenFailure::ClientAuthRefused(_)) => {
                let second = match first {
                    ClientAuth::Basic => ClientAuth::Post,
                    ClientAuth::Post => ClientAuth::Basic,
                };
                let token = self.request_token(second, egress, timeout).await.map_err(
                    |(TokenFailure::ClientAuthRefused(error) | TokenFailure::Other(error))| error,
                )?;
                let mut auth_cache = client_auth_cache().lock();
                if auth_cache.len() >= MAX_CACHED_TOKENS {
                    auth_cache.clear();
                }
                auth_cache.insert(auth_key, second);
                token
            }
        };
        let mut cache = token_cache().lock();
        // A full cache starts again empty, as Node's does.
        if cache.len() >= MAX_CACHED_TOKENS {
            cache.clear();
        }
        cache.insert(self.cache_key.clone(), token.clone());
        Ok(token.access_token)
    }

    /// Node's `requestToken`.
    async fn request_token(
        &self,
        method: ClientAuth,
        egress: &McpEgress,
        timeout: Duration,
    ) -> Result<CachedToken, TokenFailure> {
        let oauth = &self.oauth;
        let (headers, form) = token_request(oauth, method);
        let unreached = |error: McpError| {
            let kind = match error.kind {
                FailureKind::AddressNotAllowed => FailureKind::AddressNotAllowed,
                _ => FailureKind::TokenRequestFailed,
            };
            TokenFailure::Other(McpError::new(
                kind,
                format!("The token URL could not be reached: {}", error.message),
            ))
        };
        let deadline = tokio::time::Instant::now() + timeout.max(Duration::from_millis(1));
        let sent = egress.send(
            reqwest::Method::POST,
            &oauth.token_url,
            &headers,
            Some(form),
            MAX_TOKEN_RESPONSE_BYTES,
        );
        let mut answer = match tokio::time::timeout_at(deadline, sent).await {
            Ok(answer) => answer.map_err(unreached)?,
            Err(_) => return Err(unreached(timed_out())),
        };
        let body = match tokio::time::timeout_at(deadline, answer.text()).await {
            Ok(Ok(body)) => body,
            // Only the transport's own refusal (an answer too large) is quoted; a socket that
            // failed mid-body reports the token URL as unreachable.
            Ok(Err(error)) if error.kind == FailureKind::TooLarge => return Err(unreached(error)),
            Ok(Err(_)) => {
                return Err(TokenFailure::Other(McpError::new(
                    FailureKind::TokenRequestFailed,
                    "The token URL could not be reached.",
                )))
            }
            Err(_) => {
                return Err(TokenFailure::Other(McpError::new(
                    FailureKind::TimedOut,
                    "The token URL did not answer in time.",
                )))
            }
        };
        let json = match js_json::parse(&body, MAX_TOKEN_ANSWER_DEPTH) {
            Some(object @ JsJson::Object(_)) => object,
            _ => JsJson::Object(Vec::new()),
        };
        let status = answer.status;
        if !(200..300).contains(&status) {
            let code = match field(&json, "error") {
                Some(JsJson::String(code)) => js_slice(code, 100).to_string(),
                _ => String::new(),
            };
            let named = match code.is_empty() {
                true => String::new(),
                false => format!(", {code}"),
            };
            let refused_client = matches!(status, 400 | 401)
                && [
                    "invalid_client",
                    "unauthorized_client",
                    "invalid_request",
                    "",
                ]
                .contains(&code.as_str());
            if refused_client {
                return Err(TokenFailure::ClientAuthRefused(McpError::new(
                    FailureKind::TokenRequestFailed,
                    format!(
                        "The token URL refused the client ID and secret (HTTP {status}{named})."
                    ),
                )));
            }
            return Err(TokenFailure::Other(
                McpError::new(
                    FailureKind::TokenRequestFailed,
                    format!("The token URL refused the request (HTTP {status}{named})."),
                )
                .with_status(status),
            ));
        }
        let Some(access_token) = read_text(field(&json, "access_token")) else {
            return Err(TokenFailure::Other(McpError::new(
                FailureKind::TokenRequestFailed,
                "The token URL answered without an access token.",
            )));
        };
        let expires_in = match field(&json, "expires_in") {
            Some(JsJson::Number(seconds)) => *seconds,
            Some(JsJson::String(seconds)) => js_number_of(seconds),
            _ => f64::NAN,
        };
        let lifetime = match expires_in.is_finite() && expires_in > 0.0 {
            true => Duration::from_secs_f64(expires_in.min(MAX_TOKEN_LIFETIME_SECS)),
            false => DEFAULT_TOKEN_LIFETIME,
        };
        Ok(CachedToken {
            access_token,
            expires_at: Instant::now() + lifetime,
        })
    }
}

/// The headers and form of a token request authenticated by `method`.
fn token_request(oauth: &OAuthClient, method: ClientAuth) -> (Vec<(String, String)>, String) {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.append_pair("grant_type", "client_credentials");
    for (name, value) in [("scope", &oauth.scope), ("audience", &oauth.audience)] {
        if let Some(value) = value.as_ref().filter(|value| !value.is_empty()) {
            form.append_pair(name, value);
        }
    }
    let mut headers = vec![
        (
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ),
        ("Accept".to_string(), "application/json".to_string()),
    ];
    match method {
        ClientAuth::Basic => {
            let pair = format!(
                "{}:{}",
                encode_uri_component(&oauth.client_id),
                encode_uri_component(&oauth.client_secret)
            );
            let encoded = base64::engine::general_purpose::STANDARD.encode(pair);
            headers.push(("Authorization".to_string(), format!("Basic {encoded}")));
        }
        ClientAuth::Post => {
            form.append_pair("client_id", &oauth.client_id);
            form.append_pair("client_secret", &oauth.client_secret);
        }
    }
    (headers, form.finish())
}

/// `Number(text)` of a decimal number written as text: blank is 0, and anything that is not a
/// decimal number is NaN.
fn js_number_of(text: &str) -> f64 {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    let decimal = trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'));
    match decimal {
        true => trimmed.parse().unwrap_or(f64::NAN),
        false => f64::NAN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_token_debug_redacts_access_token() {
        let token = CachedToken {
            access_token: "super-secret-oauth-access-token".to_string(),
            expires_at: Instant::now(),
        };
        let rendered = format!("{token:?}");
        assert!(
            !rendered.contains("super-secret-oauth-access-token"),
            "{rendered}"
        );
        assert!(rendered.contains("access_token_set: true"), "{rendered}");
        assert_eq!(js_number_of("  "), 0.0);
        assert_eq!(js_number_of(" 3600 "), 3600.0);
        assert!(js_number_of("abc").is_nan());
    }
}
