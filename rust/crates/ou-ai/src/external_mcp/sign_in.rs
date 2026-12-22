//! How OneUptime signs in to a project's MCP server (Node's `McpSignIn`, adapted from the
//! Runner's port in `ou-runbook`): a bearer token, the project's own headers, or a token
//! OAuth client credentials are traded for at the token URL - held, per server and settings,
//! until a minute before it expires.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use base64::Engine as _;
use parking_lot::Mutex;

use super::egress::McpEgress;
use super::error::{FailureKind, McpError};
use super::js_json::{self, encode_uri_component, field, js_slice, JsJson};
use super::settings::{js_trim, ExternalMcpServerAuthType};
use super::sha256_hex;

/// How long before its expiry a held token is replaced (`TOKEN_REFRESH_MARGIN_MS`).
const TOKEN_REFRESH_MARGIN: Duration = Duration::from_secs(60);
/// How long a token that names no lifetime is kept (`DEFAULT_TOKEN_LIFETIME_MS`).
const DEFAULT_TOKEN_LIFETIME: Duration = Duration::from_secs(5 * 60);
/// The longest a token is kept, in seconds (`MAX_TOKEN_LIFETIME_MS`).
const MAX_TOKEN_LIFETIME_SECS: f64 = 24.0 * 60.0 * 60.0;
/// How much of a token answer is read (`MAX_TOKEN_RESPONSE_BYTES`).
const MAX_TOKEN_RESPONSE_BYTES: usize = 64 * 1024;
/// How many tokens are held before they are all forgotten (`MAX_CACHED_TOKENS`).
const MAX_CACHED_TOKENS: usize = 500;
/// How deep a token answer is read.
const MAX_TOKEN_ANSWER_DEPTH: usize = 64;

/// OAuth client credentials (`McpOAuthClientCredentials`).
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct OAuthClient {
    pub(crate) token_url: String,
    pub(crate) client_id: String,
    pub(crate) client_secret: String,
    pub(crate) scope: Option<String>,
    pub(crate) audience: Option<String>,
}

/// What a server's sign-in holds (`McpSignInSettings`).
#[derive(Clone)]
pub(crate) struct SignInSettings {
    pub(crate) auth_type: ExternalMcpServerAuthType,
    pub(crate) bearer_token: Option<String>,
    /// The headers column as stored, read with `readExternalMcpServerHeaders`.
    pub(crate) headers: Vec<(String, String)>,
    /// Only for OAuth client credentials.
    pub(crate) oauth: Option<OAuthClient>,
}

/// How a client authenticates to the token URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClientAuth {
    /// HTTP Basic, the client ID and secret URI-encoded.
    Basic,
    /// The client ID and secret in the form.
    Post,
}

/// A token held, and until when.
#[derive(Clone)]
struct CachedToken {
    access_token: String,
    expires_at: Instant,
}

/// The tokens this process holds, by server and settings (`tokenCache`).
fn token_cache() -> &'static Mutex<HashMap<String, CachedToken>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedToken>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// How each token URL took a client's credentials last time (`authMethodCache`).
fn client_auth_cache() -> &'static Mutex<HashMap<String, ClientAuth>> {
    static CACHE: OnceLock<Mutex<HashMap<String, ClientAuth>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Why a token request failed: the token URL refused the client's way of authenticating
/// (the other is tried), or anything else.
enum TokenFailure {
    ClientAuthRefused(McpError),
    Other(McpError),
}

/// Node's `McpSignIn` for one connection.
pub(crate) struct SignIn {
    settings: SignInSettings,
    cache_key: String,
    token_timeout: Duration,
    /// The access token in use, so it is redacted too.
    current_access_token: Mutex<Option<String>>,
}

impl SignIn {
    pub(crate) fn new(
        settings: SignInSettings,
        cache_key: String,
        token_timeout: Duration,
    ) -> Self {
        Self {
            settings,
            cache_key,
            token_timeout,
            current_access_token: Mutex::new(None),
        }
    }

    /// `getSecretValues`: every value a request may carry that must never be shown.
    pub(crate) fn secret_values(&self) -> Vec<String> {
        let mut values: Vec<String> = Vec::new();
        if let Some(token) = self
            .settings
            .bearer_token
            .as_ref()
            .filter(|t| !t.is_empty())
        {
            values.push(token.clone());
        }
        values.extend(self.settings.headers.iter().map(|(_, value)| value.clone()));
        if let Some(secret) = self
            .settings
            .oauth
            .as_ref()
            .map(|oauth| &oauth.client_secret)
            .filter(|secret| !secret.is_empty())
        {
            values.push(secret.clone());
        }
        if let Some(token) = self.current_access_token.lock().clone() {
            values.push(token);
        }
        values
    }

    /// Whether `getHeaders` asks a token URL (OAuth client credentials).
    pub(crate) fn asks_for_token(&self) -> bool {
        self.settings.auth_type == ExternalMcpServerAuthType::OAuthClientCredentials
    }

    /// `getHeaders`: the headers the sign-in adds to a request.
    pub(crate) async fn headers(
        &self,
        egress: &McpEgress,
    ) -> Result<Vec<(String, String)>, McpError> {
        match self.settings.auth_type {
            ExternalMcpServerAuthType::BearerToken => Ok(self
                .settings
                .bearer_token
                .as_ref()
                .filter(|token| !token.is_empty())
                .map(|token| vec![("Authorization".to_string(), format!("Bearer {token}"))])
                .unwrap_or_default()),
            ExternalMcpServerAuthType::Headers => Ok(self.settings.headers.clone()),
            ExternalMcpServerAuthType::OAuthClientCredentials => {
                let token = self.access_token(egress).await?;
                Ok(vec![(
                    "Authorization".to_string(),
                    format!("Bearer {token}"),
                )])
            }
            ExternalMcpServerAuthType::None => Ok(Vec::new()),
        }
    }

    /// `forgetAccessToken`: the server refused the held token, so the next request asks again.
    pub(crate) fn forget_access_token(&self) {
        token_cache().lock().remove(&self.cache_key);
        *self.current_access_token.lock() = None;
    }

    /// `getAccessToken`: a held token not about to expire, or a new one, asked for the way
    /// this token URL last took, else Basic first.
    async fn access_token(&self, egress: &McpEgress) -> Result<String, McpError> {
        let oauth = self
            .settings
            .oauth
            .as_ref()
            .filter(|oauth| {
                !oauth.token_url.is_empty()
                    && !oauth.client_id.is_empty()
                    && !oauth.client_secret.is_empty()
            })
            .ok_or_else(|| {
                McpError::new(
                    FailureKind::TokenRequestFailed,
                    "OAuth client credentials need a token URL, a client ID and a client secret.",
                )
            })?;
        let cached = token_cache().lock().get(&self.cache_key).cloned();
        if let Some(token) = cached.filter(|token| {
            token
                .expires_at
                .checked_sub(TOKEN_REFRESH_MARGIN)
                .is_some_and(|refresh_at| refresh_at > Instant::now())
        }) {
            *self.current_access_token.lock() = Some(token.access_token.clone());
            return Ok(token.access_token);
        }
        let first = client_auth_cache()
            .lock()
            .get(oauth.token_url.as_str())
            .copied()
            .unwrap_or(ClientAuth::Basic);
        let token = match self.request_token(oauth, first, egress).await {
            Ok(token) => token,
            Err(TokenFailure::Other(error)) => return Err(error),
            Err(TokenFailure::ClientAuthRefused(_)) => {
                let second = match first {
                    ClientAuth::Basic => ClientAuth::Post,
                    ClientAuth::Post => ClientAuth::Basic,
                };
                let token = self.request_token(oauth, second, egress).await.map_err(
                    |(TokenFailure::ClientAuthRefused(error) | TokenFailure::Other(error))| error,
                )?;
                client_auth_cache()
                    .lock()
                    .insert(oauth.token_url.clone(), second);
                token
            }
        };
        {
            let mut cache = token_cache().lock();
            // A full cache starts again empty, as Node's does.
            if cache.len() >= MAX_CACHED_TOKENS {
                cache.clear();
            }
            cache.insert(self.cache_key.clone(), token.clone());
        }
        *self.current_access_token.lock() = Some(token.access_token.clone());
        Ok(token.access_token)
    }

    /// Node's `requestToken`.
    async fn request_token(
        &self,
        oauth: &OAuthClient,
        method: ClientAuth,
        egress: &McpEgress,
    ) -> Result<CachedToken, TokenFailure> {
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
        let deadline =
            tokio::time::Instant::now() + self.token_timeout.max(Duration::from_millis(1));
        let sent = egress.send(
            reqwest::Method::POST,
            &oauth.token_url,
            &headers,
            Some(form),
            MAX_TOKEN_RESPONSE_BYTES,
        );
        let mut answer = match tokio::time::timeout_at(deadline, sent).await {
            Ok(answer) => answer.map_err(unreached)?,
            // The request's abort, described as the transport describes it.
            Err(_) => {
                return Err(unreached(McpError::new(
                    FailureKind::TimedOut,
                    "The server did not answer in time.",
                )))
            }
        };
        let body = match tokio::time::timeout_at(deadline, answer.text()).await {
            Ok(Ok(body)) => body,
            // Only the transport's own refusal (an answer too large) is said; a socket that
            // failed while the body came is not.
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
        let access_token = match field(&json, "access_token") {
            Some(JsJson::String(token)) if !js_trim(token).is_empty() => js_trim(token).to_string(),
            _ => {
                return Err(TokenFailure::Other(McpError::new(
                    FailureKind::TokenRequestFailed,
                    "The token URL answered without an access token.",
                )))
            }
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

/// `ExternalMcpServerConnection.getTokenCacheKey`: the server, and a digest of the settings a
/// token was asked for with.
pub(crate) fn token_cache_key(server_id: &str, oauth: Option<&OAuthClient>) -> String {
    let text = |value: Option<&String>| JsJson::String(value.cloned().unwrap_or_default());
    let settings = JsJson::Array(vec![
        text(oauth.map(|oauth| &oauth.token_url)),
        text(oauth.map(|oauth| &oauth.client_id)),
        text(oauth.map(|oauth| &oauth.client_secret)),
        text(oauth.and_then(|oauth| oauth.scope.as_ref())),
        text(oauth.and_then(|oauth| oauth.audience.as_ref())),
    ]);
    let digest = sha256_hex(&js_json::json_stringify(&settings));
    format!("{server_id}:{digest}")
}

#[cfg(test)]
#[path = "sign_in_tests.rs"]
mod coverage_tests;
