//! OAuth2 client-credentials token caching and authentication for MCP HTTP servers.

use super::*;

/// How a client authenticates to the token URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClientAuth {
    /// HTTP Basic, the client ID and secret URI-encoded.
    Basic,
    /// The client ID and secret in the form.
    Post,
}

/// A token the Runner holds, and until when.
#[derive(Clone)]
struct CachedToken {
    access_token: String,
    expires_at: Instant,
}

/// The cached OAuth access token is a secret and never printed in `{:?}` output.
impl std::fmt::Debug for CachedToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedToken")
            .field("access_token_set", &!self.access_token.is_empty())
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// The tokens the Runner holds, by server and client, and how each token
/// URL took a client's credentials; kept for as long as the Runner runs,
/// as Node keeps them.
fn token_cache() -> &'static Mutex<HashMap<String, CachedToken>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedToken>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn client_auth_cache() -> &'static Mutex<HashMap<String, ClientAuth>> {
    static CACHE: OnceLock<Mutex<HashMap<String, ClientAuth>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Why a token request failed: the token URL refused the client's way of
/// authenticating (the other is tried), or anything else.
enum TokenFailure {
    ClientAuthRefused(McpError),
    Other(McpError),
}

/// Node's `McpSignIn` for OAuth client credentials.
pub(super) struct SignIn<'a> {
    pub(super) oauth: &'a OAuthClient,
    pub(super) cache_key: String,
}

impl SignIn<'_> {
    /// Node's `getAccessToken`: a held token not about to expire, or a new
    /// one, asked for the way this token URL last took, else Basic first.
    pub(super) async fn access_token(
        &self,
        egress: &Egress<'_>,
        timeout: Duration,
    ) -> Result<String, McpError> {
        let cached = token_cache().lock().get(&self.cache_key).cloned();
        if let Some(token) =
            cached.filter(|token| token.expires_at > Instant::now() + TOKEN_REFRESH_MARGIN)
        {
            return Ok(token.access_token);
        }
        let known = client_auth_cache()
            .lock()
            .get(self.oauth.token_url.as_str())
            .copied();
        let first = known.unwrap_or(ClientAuth::Basic);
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
                client_auth_cache()
                    .lock()
                    .insert(self.oauth.token_url.to_string(), second);
                token
            }
        };
        let mut cache = token_cache().lock();
        // A full cache starts again empty, as Node's does.
        let full = cache.len() >= MAX_CACHED_TOKENS;
        cache.retain(|_, _| !full);
        cache.insert(self.cache_key.clone(), token.clone());
        Ok(token.access_token)
    }

    /// Node's `requestToken`.
    async fn request_token(
        &self,
        method: ClientAuth,
        egress: &Egress<'_>,
        timeout: Duration,
    ) -> Result<CachedToken, TokenFailure> {
        let oauth = self.oauth;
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
        let deadline = tokio::time::Instant::now() + timeout;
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
            Ok(body) => body.map_err(unreached)?,
            Err(_) => {
                return Err(TokenFailure::Other(McpError::new(
                    FailureKind::TimedOut,
                    "The token URL did not answer in time.",
                )))
            }
        };
        let json = js_json::parse(&body, mcp_proxy::MAX_ANSWER_DEPTH).unwrap_or(JsJson::Null);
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
        if let Some(value) = value {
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

/// `Number(text)` of a decimal number written as text: blank is 0, and
/// anything that is not a decimal number is NaN.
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
    }
}
