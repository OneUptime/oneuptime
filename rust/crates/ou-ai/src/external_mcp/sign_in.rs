//! How OneUptime signs in to a project's MCP server (Node's `McpSignIn`): a bearer token, the
//! project's own headers, or an OAuth client-credentials token acquired and cached via the
//! shared [`ou_runbook::mcp_http::OAuthTokenClient`].

use std::time::Duration;

use async_trait::async_trait;
pub(crate) use ou_runbook::mcp_http::OAuthClient;
use ou_runbook::mcp_http::{McpEgress as SharedMcpEgress, McpSignIn, OAuthTokenClient};
use parking_lot::Mutex;

#[cfg(test)]
use super::egress::McpEgress;
use super::error::{FailureKind, McpError};
use super::js_json::{self, JsJson};
use super::settings::ExternalMcpServerAuthType;
use super::sha256_hex;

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

/// Node's `McpSignIn` for one server connection.
pub(crate) struct SignIn {
    settings: SignInSettings,
    oauth_client: Option<OAuthTokenClient>,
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
        let oauth_client = settings
            .oauth
            .clone()
            .map(|oauth| OAuthTokenClient::new(oauth, cache_key));
        Self {
            settings,
            oauth_client,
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

    /// `forgetAccessToken`: the server refused the held token, so the next request asks again.
    pub(crate) fn forget_access_token(&self) {
        if let Some(oauth) = &self.oauth_client {
            oauth.forget_access_token();
        }
        *self.current_access_token.lock() = None;
    }

    /// `getHeaders` against the shared [`SharedMcpEgress`].
    async fn headers_with_shared(
        &self,
        egress: &SharedMcpEgress,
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
                let Some(oauth) = &self.oauth_client else {
                    return Err(McpError::new(
                        FailureKind::TokenRequestFailed,
                        "OAuth client credentials need a token URL, a client ID and a client secret.",
                    ));
                };
                let token = oauth.access_token(egress, self.token_timeout).await?;
                *self.current_access_token.lock() = Some(token.clone());
                Ok(vec![(
                    "Authorization".to_string(),
                    format!("Bearer {token}"),
                )])
            }
            ExternalMcpServerAuthType::None => Ok(Vec::new()),
        }
    }

    /// `getHeaders`: the headers the sign-in adds to a request (used in unit tests).
    #[cfg(test)]
    pub(crate) async fn headers(
        &self,
        egress: &McpEgress,
    ) -> Result<Vec<(String, String)>, McpError> {
        self.headers_with_shared(&egress.to_shared()).await
    }
}

#[async_trait]
impl McpSignIn for SignIn {
    fn asks_for_token(&self) -> bool {
        Self::asks_for_token(self)
    }

    async fn headers(&self, egress: &SharedMcpEgress) -> Result<Vec<(String, String)>, McpError> {
        self.headers_with_shared(egress).await
    }

    fn secret_values(&self) -> Vec<String> {
        Self::secret_values(self)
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
