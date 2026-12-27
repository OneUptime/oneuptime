//! GitHub App OAuth code exchange, installation administration checks, and paginated
//! installation repository listing (Node's `GitHubUtil`).
//!
//! All GitHub REST & OAuth HTTP calls live here alongside [`super::app::GitHubApp`] so
//! `ou-code-host` is the single GitHub network client across the workspace.

use std::fmt;
use std::time::Duration;

use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{json, Value};

use super::app::{
    read_bounded_response_text, same_server_redirects, BoundedReadError, GitHubApp, GitHubAppError,
    GITHUB_API_BASE, GITHUB_API_VERSION, GITHUB_MAX_RESPONSE_BYTES,
};

/// GitHub's web/OAuth base URL.
pub const GITHUB_OAUTH_BASE: &str = "https://github.com";

/// The most items GitHub answers on one page of a list; a shorter page is the last.
const GITHUB_PAGE_SIZE: usize = 100;

/// The most pages read of one list (100,000 items): a server that keeps answering full
/// pages is refused rather than read forever, and never cut short without a word.
const GITHUB_MAX_PAGES: usize = 1000;

/// What a person reads when GitHub will not list their installations (Node's words).
pub const GITHUB_INSTALLATIONS_UNREADABLE_MESSAGE: &str = "Could not read your GitHub App installations from GitHub. Please restart the installation from OneUptime.";

/// Node's refusal while GitHub does not say who the person is.
const GITHUB_ACCOUNT_UNREADABLE_MESSAGE: &str =
    "Could not read your GitHub account from GitHub. Please restart the installation from OneUptime.";

/// Node's refusal while GitHub does not say what the person may do in an installation's
/// repositories.
const GITHUB_ACCESS_UNREADABLE_MESSAGE: &str = "Could not read your access to the installation's repositories from GitHub. Please restart the installation from OneUptime.";

/// Node's refusal while GitHub does not say which repositories an installation has.
const GITHUB_REPOSITORIES_UNREADABLE_MESSAGE: &str = "Could not read the installation's repositories from GitHub. Please restart the installation from OneUptime.";

/// RFC 3986 unreserved characters (`-`, `_`, `.`, `~`) remain unescaped, matching JS
/// `encodeURIComponent` for path segments.
const URI_COMPONENT_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn encode_uri_component(s: &str) -> String {
    utf8_percent_encode(s, URI_COMPONENT_ENCODE_SET).to_string()
}

/// At most the first 300 characters of what GitHub answered, for an error message.
fn truncate_for_error(text: &str) -> String {
    const MAX_CHARS: usize = 300;
    let trimmed = text.trim();
    if trimmed.chars().count() <= MAX_CHARS {
        return trimmed.to_string();
    }
    let cut: String = trimmed.chars().take(MAX_CHARS).collect();
    format!("{cut}...")
}

/// Configuration for [`GitHubOAuthClient`]. Secrets are redacted in [`fmt::Debug`].
#[derive(Clone, Default)]
pub struct GitHubOAuthConfig {
    /// `GITHUB_APP_ID`.
    pub app_id: Option<String>,
    /// `GITHUB_APP_CLIENT_ID`.
    pub client_id: Option<String>,
    /// `GITHUB_APP_CLIENT_SECRET`.
    pub client_secret: Option<String>,
    /// `GITHUB_APP_PRIVATE_KEY` (PEM or base64-encoded PEM).
    pub private_key: Option<String>,
}

impl fmt::Debug for GitHubOAuthConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubOAuthConfig")
            .field("app_id", &self.app_id)
            .field("client_id", &self.client_id)
            .field("has_client_secret", &self.client_secret.is_some())
            .field("has_private_key", &self.private_key.is_some())
            .finish()
    }
}

/// An installation of the OneUptime GitHub App administered by a signed-in GitHub user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubOAuthInstallation {
    /// GitHub installation ID.
    pub installation_id: String,
    /// Account login (organization or user).
    pub account_login: String,
    /// Account type (`"User"` or `"Organization"`).
    pub account_type: String,
}

/// Errors raised by [`GitHubOAuthClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitHubOAuthError {
    /// Client initialization, key parsing, or transport/decode failure on OAuth token exchange.
    Internal(String),
    /// Missing configuration, GitHub refusal, or unreadable GitHub response.
    BadData(String),
}

impl fmt::Display for GitHubOAuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Internal(message) | Self::BadData(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for GitHubOAuthError {}

fn map_app_error(error: GitHubAppError) -> GitHubOAuthError {
    match error {
        GitHubAppError::Key(_) => GitHubOAuthError::Internal(error.to_string()),
        GitHubAppError::InstallationNotFound
        | GitHubAppError::FilesMoved { .. }
        | GitHubAppError::Failed(_) => GitHubOAuthError::BadData(error.to_string()),
    }
}

/// An installation GitHub lists to a person, with the account it is on.
struct ListedInstallation {
    installation: GitHubOAuthInstallation,
    account_id: Option<i64>,
}

/// GitHub App OAuth & installation administration client backed by `ou-code-host`.
#[derive(Clone)]
pub struct GitHubOAuthClient {
    config: GitHubOAuthConfig,
    http: Result<reqwest::Client, String>,
    app: Option<GitHubApp>,
    api_base: String,
    oauth_base: String,
}

impl fmt::Debug for GitHubOAuthClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubOAuthClient")
            .field("config", &self.config)
            .field("api_base", &self.api_base)
            .field("oauth_base", &self.oauth_base)
            .finish()
    }
}

impl GitHubOAuthClient {
    /// Creates a [`GitHubOAuthClient`] targeting `https://api.github.com` and
    /// `https://github.com`.
    pub fn new(config: GitHubOAuthConfig) -> Self {
        let http = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .timeout(Duration::from_secs(15))
            .user_agent("OneUptime-GitHub-App")
            .redirect(same_server_redirects())
            .build()
            .map_err(|e| format!("GitHub HTTP client initialization failed: {e}"));
        let app = GitHubApp::from_settings(config.app_id.as_deref(), config.private_key.as_deref());
        Self {
            config,
            http,
            app,
            api_base: GITHUB_API_BASE.to_string(),
            oauth_base: GITHUB_OAUTH_BASE.to_string(),
        }
    }

    /// Targets another GitHub REST API and OAuth base URL (a test server or GitHub Enterprise
    /// Server).
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_api_base(
        mut self,
        api_base: impl Into<String>,
        oauth_base: impl Into<String>,
    ) -> Self {
        self.api_base = api_base.into().trim_end_matches('/').to_string();
        self.oauth_base = oauth_base.into().trim_end_matches('/').to_string();
        self.app = self.app.map(|app| app.with_api_base(self.api_base.clone()));
        self
    }

    fn http_client(&self) -> Result<&reqwest::Client, GitHubOAuthError> {
        self.http
            .as_ref()
            .map_err(|e| GitHubOAuthError::Internal(e.clone()))
    }

    fn github_app(&self) -> Result<&GitHubApp, GitHubOAuthError> {
        if let Some(app) = &self.app {
            return Ok(app);
        }
        if self
            .config
            .app_id
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            return Err(GitHubOAuthError::BadData(
                "GITHUB_APP_ID is not configured.".to_string(),
            ));
        }
        Err(GitHubOAuthError::BadData(
            "GITHUB_APP_PRIVATE_KEY is not configured.".to_string(),
        ))
    }

    /// Signs a short-lived RS256 GitHub App JWT through [`GitHubApp`].
    #[cfg(any(test, feature = "testing"))]
    pub fn mint_app_jwt(&self) -> Result<String, GitHubOAuthError> {
        self.github_app()?.app_jwt().map_err(map_app_error)
    }

    async fn mint_installation_token_for(
        &self,
        installation_id: &str,
        permissions: Option<&[(&str, &str)]>,
    ) -> Result<String, GitHubOAuthError> {
        self.github_app()?
            .installation_access_token(installation_id, permissions)
            .await
            .map(|minted| minted.token)
            .map_err(map_app_error)
    }

    /// Every item of the list `field` GitHub answers at `path` (a path with no query),
    /// read page by page - `?per_page=100&page=N` until a page holds fewer than 100, as
    /// Node's `GitHubUtil` does. Any answer that is not 2xx, or holds no such list, fails
    /// the whole read with `refusal` and what GitHub said: a partial list is never
    /// answered as the whole one.
    async fn list_every_page(
        &self,
        path: &str,
        field: &str,
        bearer_token: &str,
        refusal: &str,
    ) -> Result<Vec<Value>, GitHubOAuthError> {
        let mut items: Vec<Value> = Vec::new();
        for page in 1..=GITHUB_MAX_PAGES {
            let url = format!(
                "{}{path}?per_page={GITHUB_PAGE_SIZE}&page={page}",
                self.api_base
            );
            let resp = self
                .http_client()?
                .get(&url)
                .bearer_auth(bearer_token)
                .header("Accept", "application/vnd.github+json")
                .header("X-GitHub-Api-Version", GITHUB_API_VERSION)
                .send()
                .await
                .map_err(|e| {
                    GitHubOAuthError::BadData(format!("{refusal} GitHub could not be reached: {e}"))
                })?;
            let status = resp.status();
            let text = read_bounded_response_text(resp, GITHUB_MAX_RESPONSE_BYTES)
                .await
                .map_err(|err| match err {
                    BoundedReadError::TooLarge => GitHubOAuthError::BadData(format!(
                        "{refusal} GitHub answered with more than OneUptime reads at once on page {page}."
                    )),
                    BoundedReadError::Transport(e) => GitHubOAuthError::BadData(format!(
                        "{refusal} GitHub's answer on page {page} could not be read: {e}"
                    )),
                })?;
            if !status.is_success() {
                return Err(GitHubOAuthError::BadData(format!(
                    "{refusal} GitHub answered HTTP {} on page {page}: {}",
                    status.as_u16(),
                    truncate_for_error(&text)
                )));
            }
            let body: Value = serde_json::from_str(&text).map_err(|e| {
                GitHubOAuthError::BadData(format!("{refusal} GitHub's answer was not JSON: {e}"))
            })?;
            let Some(page_items) = body.get(field).and_then(Value::as_array) else {
                return Err(GitHubOAuthError::BadData(format!(
                    "{refusal} GitHub's answer on page {page} has no \"{field}\" list."
                )));
            };
            let count = page_items.len();
            items.extend(page_items.iter().cloned());
            if count < GITHUB_PAGE_SIZE {
                return Ok(items);
            }
        }
        Err(GitHubOAuthError::BadData(format!(
            "{refusal} GitHub kept answering full pages past page {GITHUB_MAX_PAGES}."
        )))
    }

    async fn exchange_oauth_code(&self, code: &str) -> Result<String, GitHubOAuthError> {
        let client_id = self
            .config
            .client_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| GitHubOAuthError::BadData("GITHUB_APP_CLIENT_ID is not set.".into()))?;
        let client_secret = self
            .config
            .client_secret
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                GitHubOAuthError::BadData("GITHUB_APP_CLIENT_SECRET is not set.".into())
            })?;
        let url = format!("{}/login/oauth/access_token", self.oauth_base);
        let resp = self
            .http_client()?
            .post(&url)
            .header("Accept", "application/json")
            .json(&json!({
                "client_id": client_id,
                "client_secret": client_secret,
                "code": code,
            }))
            .send()
            .await
            .map_err(|e| {
                GitHubOAuthError::Internal(format!("GitHub OAuth exchange failed: {e}"))
            })?;
        let status = resp.status();
        let text = read_bounded_response_text(resp, GITHUB_MAX_RESPONSE_BYTES)
            .await
            .map_err(|err| match err {
                BoundedReadError::TooLarge => GitHubOAuthError::BadData(
                    "GitHub OAuth answered with more than OneUptime reads at once.".into(),
                ),
                BoundedReadError::Transport(e) => {
                    GitHubOAuthError::Internal(format!("GitHub OAuth response read failed: {e}"))
                }
            })?;
        let redact = |raw: &str| {
            let mut cleaned = raw.to_string();
            for secret in [client_secret, code] {
                if !secret.is_empty() {
                    cleaned = cleaned.replace(secret, "[REDACTED]");
                }
            }
            truncate_for_error(&cleaned)
        };
        let parsed: Option<Value> = serde_json::from_str(&text).ok();
        let oauth_error_detail = |val: Option<&Value>| -> Option<String> {
            let obj = val?;
            let desc = obj
                .get("error_description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let err = obj
                .get("error")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match (err, desc) {
                (Some(e), Some(d)) => Some(redact(&format!("{e}: {d}"))),
                (None, Some(d)) => Some(redact(d)),
                (Some(e), None) => Some(redact(e)),
                (None, None) => None,
            }
        };
        if !status.is_success() {
            let suffix = oauth_error_detail(parsed.as_ref())
                .map_or_else(String::new, |detail| format!(": {detail}"));
            return Err(GitHubOAuthError::BadData(format!(
                "GitHub OAuth exchange failed with HTTP {}{suffix}",
                status.as_u16()
            )));
        }
        let body = parsed.ok_or_else(|| {
            GitHubOAuthError::Internal("GitHub OAuth decode failed: response was not JSON.".into())
        })?;
        body.get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .ok_or_else(|| {
                if let Some(detail) = oauth_error_detail(Some(&body)) {
                    GitHubOAuthError::BadData(format!(
                        "GitHub OAuth returned no access token ({detail})."
                    ))
                } else {
                    GitHubOAuthError::BadData("GitHub OAuth returned no access token.".into())
                }
            })
    }

    /// What GitHub answers at `path_and_query`, or `refusal`.
    async fn read_json(
        &self,
        path_and_query: &str,
        bearer_token: &str,
        refusal: &str,
    ) -> Result<Value, GitHubOAuthError> {
        let refused = |why: String| {
            tracing::warn!("GitHub: {refusal} {why}");
            GitHubOAuthError::BadData(refusal.to_string())
        };
        let resp = self
            .http_client()?
            .get(format!("{}{path_and_query}", self.api_base))
            .bearer_auth(bearer_token)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", GITHUB_API_VERSION)
            .send()
            .await
            .map_err(|e| refused(format!("It could not be reached: {e}")))?;
        let status = resp.status();
        let text = read_bounded_response_text(resp, GITHUB_MAX_RESPONSE_BYTES)
            .await
            .map_err(|err| match err {
                BoundedReadError::TooLarge => {
                    refused("It answered with more than OneUptime reads at once.".to_string())
                }
                BoundedReadError::Transport(e) => {
                    refused(format!("Its answer could not be read: {e}"))
                }
            })?;
        if !status.is_success() {
            return Err(refused(format!(
                "It answered HTTP {}: {}",
                status.as_u16(),
                truncate_for_error(&text)
            )));
        }
        serde_json::from_str(&text).map_err(|e| refused(format!("Its answer was not JSON: {e}")))
    }

    /// The installations of the app GitHub lists to the person behind `user_token`
    /// (`listInstallationsForUserAccessToken`), whether or not they administer them.
    async fn installations_listed_to(
        &self,
        user_token: &str,
    ) -> Result<Vec<ListedInstallation>, GitHubOAuthError> {
        let items = self
            .list_every_page(
                "/user/installations",
                "installations",
                user_token,
                GITHUB_INSTALLATIONS_UNREADABLE_MESSAGE,
            )
            .await
            .map_err(|err| {
                tracing::warn!(error = %err, "GitHub: could not list the user's installations");
                GitHubOAuthError::BadData(GITHUB_INSTALLATIONS_UNREADABLE_MESSAGE.to_string())
            })?;
        Ok(items
            .iter()
            .filter_map(|item| {
                let installation_id = match item.get("id")? {
                    Value::Number(id) => id.to_string(),
                    Value::String(id) if !id.is_empty() => id.clone(),
                    _ => return None,
                };
                let account = item.get("account");
                let text = |key: &str| {
                    account
                        .and_then(|account| account.get(key))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string()
                };
                Some(ListedInstallation {
                    installation: GitHubOAuthInstallation {
                        installation_id,
                        account_login: text("login"),
                        account_type: text("type"),
                    },
                    account_id: account
                        .and_then(|account| account.get("id"))
                        .and_then(Value::as_i64),
                })
            })
            .collect())
    }

    /// The GitHub account behind `user_token` (`getUserForAccessToken`).
    async fn account_id_of(&self, user_token: &str) -> Result<i64, GitHubOAuthError> {
        self.read_json("/user", user_token, GITHUB_ACCOUNT_UNREADABLE_MESSAGE)
            .await?
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| GitHubOAuthError::BadData(GITHUB_ACCOUNT_UNREADABLE_MESSAGE.to_string()))
    }

    /// How many repositories an installation can access, as the app itself sees it
    /// (`countRepositoriesForInstallation`).
    async fn repositories_in_installation(
        &self,
        installation_id: &str,
    ) -> Result<u64, GitHubOAuthError> {
        let app_token = self
            .mint_installation_token_for(installation_id, Some(&[("metadata", "read")]))
            .await?;
        self.read_json(
            "/installation/repositories?per_page=1",
            &app_token,
            GITHUB_REPOSITORIES_UNREADABLE_MESSAGE,
        )
        .await?
        .get("total_count")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            GitHubOAuthError::BadData(GITHUB_REPOSITORIES_UNREADABLE_MESSAGE.to_string())
        })
    }

    /// Who may connect an installation of the app to a project (Node's
    /// `GitHubUtil.userAdministersInstallation`): the owner of a personal account, or on an
    /// organization somebody with admin on every repository the installation can access.
    async fn administers(
        &self,
        user_token: &str,
        account_id: i64,
        listed: &ListedInstallation,
    ) -> Result<bool, GitHubOAuthError> {
        match listed.installation.account_type.as_str() {
            "User" => return Ok(listed.account_id == Some(account_id)),
            "Organization" => {}
            _ => return Ok(false),
        }
        let installation_id = listed.installation.installation_id.as_str();
        let in_installation = self.repositories_in_installation(installation_id).await?;
        if in_installation == 0 {
            return Ok(false);
        }
        let mut administered: u64 = 0;
        for page in 1..=GITHUB_MAX_PAGES {
            let answer = self
                .read_json(
                    &format!(
                        "/user/installations/{}/repositories?per_page={GITHUB_PAGE_SIZE}&page={page}",
                        encode_uri_component(installation_id)
                    ),
                    user_token,
                    GITHUB_ACCESS_UNREADABLE_MESSAGE,
                )
                .await?;
            let Some(repositories) = answer.get("repositories").and_then(Value::as_array) else {
                return Err(GitHubOAuthError::BadData(
                    GITHUB_ACCESS_UNREADABLE_MESSAGE.to_string(),
                ));
            };
            for repository in repositories {
                if repository.pointer("/permissions/admin") != Some(&Value::Bool(true)) {
                    return Ok(false);
                }
                administered += 1;
            }
            if repositories.len() < GITHUB_PAGE_SIZE || administered >= in_installation {
                break;
            }
        }
        // GitHub lists only the repositories the person can see, so a shorter list means
        // repositories in the installation they cannot even read.
        Ok(administered == in_installation)
    }

    /// Exchanges `oauth_code` and lists every GitHub App installation administered by the
    /// signed-in GitHub user.
    pub async fn list_installations_for_oauth_code(
        &self,
        oauth_code: &str,
    ) -> Result<Vec<GitHubOAuthInstallation>, GitHubOAuthError> {
        let user_token = self.exchange_oauth_code(oauth_code).await?;
        let account_id = self.account_id_of(&user_token).await?;
        let mut administered = Vec::new();
        for listed in self.installations_listed_to(&user_token).await? {
            if self.administers(&user_token, account_id, &listed).await? {
                administered.push(listed.installation);
            }
        }
        Ok(administered)
    }

    /// Exchanges `oauth_code` and returns whether the signed-in GitHub user administers
    /// `installation_id`.
    pub async fn verify_user_controls_installation(
        &self,
        oauth_code: &str,
        installation_id: &str,
    ) -> Result<bool, GitHubOAuthError> {
        let user_token = self.exchange_oauth_code(oauth_code).await?;
        let listed = self
            .installations_listed_to(&user_token)
            .await?
            .into_iter()
            .find(|listed| listed.installation.installation_id == installation_id);
        let Some(listed) = listed else {
            return Ok(false);
        };
        let account_id = self.account_id_of(&user_token).await?;
        self.administers(&user_token, account_id, &listed).await
    }

    /// Mints an installation access token and reads every page of
    /// `GET /installation/repositories` as raw GitHub JSON objects.
    pub async fn list_installation_repositories_raw(
        &self,
        installation_id: &str,
    ) -> Result<Vec<Value>, GitHubOAuthError> {
        let token = self
            .mint_installation_token_for(installation_id, None)
            .await?;
        self.list_every_page(
            "/installation/repositories",
            "repositories",
            &token,
            &format!(
                "Could not read the repositories of GitHub App installation {installation_id}."
            ),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use axum::extract::{Path, Query, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use base64::engine::general_purpose::STANDARD as BASE64_STD;
    use base64::Engine as _;

    use super::*;

    #[test]
    fn debug_redacts_oauth_secrets_and_missing_config_refuses_cleanly() {
        let client = GitHubOAuthClient::new(GitHubOAuthConfig {
            app_id: None,
            client_id: Some("cid".to_string()),
            client_secret: Some("super-secret-oauth".to_string()),
            private_key: Some("-----BEGIN PRIVATE KEY-----".to_string()),
        });
        let debug = format!("{client:?}");
        assert!(!debug.contains("super-secret-oauth"));
        assert!(!debug.contains("BEGIN PRIVATE KEY"));
        assert!(matches!(
            client.mint_app_jwt(),
            Err(GitHubOAuthError::BadData(msg)) if msg == "GITHUB_APP_ID is not configured."
        ));

        let missing_key = GitHubOAuthClient::new(GitHubOAuthConfig {
            app_id: Some("12345".to_string()),
            client_id: None,
            client_secret: None,
            private_key: None,
        });
        assert!(matches!(
            missing_key.mint_app_jwt(),
            Err(GitHubOAuthError::BadData(msg)) if msg == "GITHUB_APP_PRIVATE_KEY is not configured."
        ));
    }

    #[test]
    fn truncate_for_error_bounds_long_bodies_without_splitting_utf8() {
        assert_eq!(truncate_for_error("  short  "), "short");
        let long = "é".repeat(350);
        let cut = truncate_for_error(&long);
        assert_eq!(cut.chars().count(), 303);
        assert!(cut.ends_with("..."));
    }

    #[tokio::test]
    async fn oauth_client_exchanges_code_paginates_and_enforces_admin_access(
    ) -> Result<(), Box<dyn std::error::Error>> {
        #[derive(Clone)]
        struct FakeGitHub {
            seen: Arc<Mutex<Vec<String>>>,
        }

        async fn oauth_token(State(s): State<FakeGitHub>) -> Response {
            if let Ok(mut guard) = s.seen.lock() {
                guard.push("POST /login/oauth/access_token".to_string());
            }
            Json(json!({ "access_token": "oauth-tok" })).into_response()
        }

        async fn user(State(s): State<FakeGitHub>, headers: HeaderMap) -> Response {
            let ver = headers
                .get("x-github-api-version")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string();
            if let Ok(mut guard) = s.seen.lock() {
                guard.push(format!("GET /user ver={ver}"));
            }
            Json(json!({ "id": 77, "login": "owner-user" })).into_response()
        }

        async fn user_installations(
            State(s): State<FakeGitHub>,
            Query(q): Query<HashMap<String, String>>,
        ) -> Response {
            let page = q.get("page").cloned().unwrap_or_default();
            if let Ok(mut guard) = s.seen.lock() {
                guard.push(format!("GET /user/installations page={page}"));
            }
            Json(json!({
                "installations": [
                    { "id": 1001, "account": { "id": 77, "login": "owner-user", "type": "User" } },
                    { "id": 1002, "account": { "id": 88, "login": "other-user", "type": "User" } },
                    { "id": 1003, "account": { "id": 99, "login": "acme-org", "type": "Organization" } }
                ]
            }))
            .into_response()
        }

        async fn access_token(State(s): State<FakeGitHub>, Path(id): Path<String>) -> Response {
            if let Ok(mut guard) = s.seen.lock() {
                guard.push(format!("POST /app/installations/{id}/access_tokens"));
            }
            if id == "missing" {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "message": "Not Found" })),
                )
                    .into_response();
            }
            Json(json!({ "token": format!("inst-tok-{id}") })).into_response()
        }

        async fn inst_repos(Query(q): Query<HashMap<String, String>>) -> Response {
            if q.get("per_page").map(String::as_str) == Some("1") {
                return Json(json!({ "total_count": 2, "repositories": [] })).into_response();
            }
            Json(json!({
                "total_count": 2,
                "repositories": [
                    { "id": 1, "full_name": "acme-org/a" },
                    { "id": 2, "full_name": "acme-org/b" }
                ]
            }))
            .into_response()
        }

        async fn user_inst_repos(Path(id): Path<String>) -> Response {
            if id == "1003" {
                Json(json!({
                    "repositories": [
                        { "id": 1, "permissions": { "admin": true } },
                        { "id": 2, "permissions": { "admin": true } }
                    ]
                }))
                .into_response()
            } else {
                Json(json!({ "repositories": [] })).into_response()
            }
        }

        let fake = FakeGitHub {
            seen: Arc::new(Mutex::new(Vec::new())),
        };
        let router = Router::new()
            .route("/login/oauth/access_token", post(oauth_token))
            .route("/user", get(user))
            .route("/user/installations", get(user_installations))
            .route("/app/installations/{id}/access_tokens", post(access_token))
            .route("/installation/repositories", get(inst_repos))
            .route(
                "/user/installations/{id}/repositories",
                get(user_inst_repos),
            )
            .with_state(fake.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        let base = format!("http://{addr}");

        let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
            .map_err(|_| "rsa key generation failed")?;
        let der: Pkcs8V1Der<'static> = key.as_der().map_err(|_| "rsa der encoding failed")?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            BASE64_STD.encode(der.as_ref())
        );

        let client = GitHubOAuthClient::new(GitHubOAuthConfig {
            app_id: Some("9001".to_string()),
            client_id: Some("cid".to_string()),
            client_secret: Some("csec".to_string()),
            private_key: Some(pem),
        })
        .with_api_base(&base, &base);

        // Personal account 77 + org 1003 (admin on all 2 repos) are returned; personal account 88 is excluded.
        let installs = client.list_installations_for_oauth_code("code-1").await?;
        let ids: Vec<&str> = installs
            .iter()
            .map(|i| i.installation_id.as_str())
            .collect();
        assert_eq!(ids, vec!["1001", "1003"]);

        assert!(
            client
                .verify_user_controls_installation("code-2", "1003")
                .await?
        );
        assert!(
            !client
                .verify_user_controls_installation("code-3", "1002")
                .await?
        );

        let repos = client.list_installation_repositories_raw("1003").await?;
        assert_eq!(repos.len(), 2);

        // 404 installation token propagates GitHubAppError::InstallationNotFound wording.
        let missing = client.list_installation_repositories_raw("missing").await;
        assert!(matches!(
            missing,
            Err(GitHubOAuthError::BadData(msg)) if msg == super::super::app::INSTALLATION_NOT_FOUND_MESSAGE
        ));

        let seen = fake.seen.lock().map(|g| g.clone()).unwrap_or_default();
        assert!(seen
            .iter()
            .any(|s| s == &format!("GET /user ver={GITHUB_API_VERSION}")));
        Ok(())
    }

    #[tokio::test]
    async fn oauth_client_blocks_cross_host_redirects_surfaces_errors_and_caps_response_size(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let evil_hits = Arc::new(AtomicUsize::new(0));
        let evil_hits_clone = Arc::clone(&evil_hits);
        let evil_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let evil_addr = evil_listener.local_addr()?;
        let evil_router = Router::new().fallback(move || {
            let hits = Arc::clone(&evil_hits_clone);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                Json(json!({ "access_token": "stolen" }))
            }
        });
        tokio::spawn(async move {
            let _ = axum::serve(evil_listener, evil_router).await;
        });

        let evil_target = format!("http://{evil_addr}/steal");
        let primary_router = Router::new()
            .route(
                "/login/oauth/access_token",
                post(move |Json(body): Json<Value>| {
                    let evil_target = evil_target.clone();
                    async move {
                        let code = body.get("code").and_then(Value::as_str).unwrap_or("");
                        match code {
                            "redirect-code" => (
                                StatusCode::FOUND,
                                [(axum::http::header::LOCATION, evil_target)],
                                "",
                            )
                                .into_response(),
                            "http-400" => (
                                StatusCode::BAD_REQUEST,
                                Json(json!({
                                    "error": "invalid_grant",
                                    "error_description": "Code expired for csec-top-secret"
                                })),
                            )
                                .into_response(),
                            "ok-error" => Json(json!({
                                "error": "bad_verification_code",
                                "error_description": "The code passed is incorrect or expired."
                            }))
                            .into_response(),
                            "page-502" => (
                                StatusCode::BAD_GATEWAY,
                                "<html>page-502 of csec-top-secret</html>",
                            )
                                .into_response(),
                            "huge-body" => {
                                let huge = "x".repeat(GITHUB_MAX_RESPONSE_BYTES + 128);
                                (StatusCode::OK, huge).into_response()
                            }
                            _ => Json(json!({ "access_token": "tok" })).into_response(),
                        }
                    }
                }),
            )
            .route(
                "/app",
                get(|| async {
                    let huge = "a".repeat(GITHUB_MAX_RESPONSE_BYTES + 128);
                    (StatusCode::OK, huge)
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, primary_router).await;
        });
        let base = format!("http://{addr}");

        let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
            .map_err(|_| "rsa key generation failed")?;
        let der: Pkcs8V1Der<'static> = key.as_der().map_err(|_| "rsa der encoding failed")?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            BASE64_STD.encode(der.as_ref())
        );

        let client = GitHubOAuthClient::new(GitHubOAuthConfig {
            app_id: Some("9001".to_string()),
            client_id: Some("cid".to_string()),
            client_secret: Some("csec-top-secret".to_string()),
            private_key: Some(pem.clone()),
        })
        .with_api_base(&base, &base);

        // 1. Cross-host redirect is stopped without ever contacting the evil host.
        let redir_err = client
            .list_installations_for_oauth_code("redirect-code")
            .await
            .err()
            .ok_or("expected cross-host redirect to fail")?;
        assert!(
            matches!(redir_err, GitHubOAuthError::BadData(ref msg) if msg.contains("HTTP 302")),
            "unexpected redirect err: {redir_err:?}"
        );
        assert_eq!(evil_hits.load(Ordering::SeqCst), 0);

        // 2. Non-2xx OAuth exchange surfaces error_description while redacting client_secret.
        let err_400 = client
            .list_installations_for_oauth_code("http-400")
            .await
            .err()
            .ok_or("expected HTTP 400 to fail")?;
        match err_400 {
            GitHubOAuthError::BadData(msg) => {
                assert!(msg.contains("HTTP 400"), "{msg}");
                assert!(msg.contains("invalid_grant"), "{msg}");
                assert!(!msg.contains("csec-top-secret"), "secret leaked: {msg}");
                assert!(msg.contains("[REDACTED]"), "{msg}");
            }
            other => return Err(format!("expected BadData, got {other:?}").into()),
        }

        // What answers with a page instead of GitHub's error is not repeated.
        let err_502 = client
            .list_installations_for_oauth_code("page-502")
            .await
            .err()
            .ok_or("expected HTTP 502 to fail")?;
        assert_eq!(
            err_502.to_string(),
            "GitHub OAuth exchange failed with HTTP 502"
        );

        // 3. HTTP 200 OAuth error payload surfaces GitHub's error_description.
        let err_200 = client
            .list_installations_for_oauth_code("ok-error")
            .await
            .err()
            .ok_or("expected 200 error payload to fail")?;
        assert!(
            matches!(err_200, GitHubOAuthError::BadData(ref msg) if msg.contains("bad_verification_code") && msg.contains("incorrect or expired")),
            "unexpected 200 error: {err_200:?}"
        );

        // 4. Oversized response (>4 MiB) is rejected in GitHubOAuthClient and GitHubApp.
        let err_huge = client
            .list_installations_for_oauth_code("huge-body")
            .await
            .err()
            .ok_or("expected huge OAuth response to fail")?;
        assert!(
            matches!(err_huge, GitHubOAuthError::BadData(ref msg) if msg.contains("more than OneUptime reads at once")),
            "unexpected huge OAuth err: {err_huge:?}"
        );

        let app = GitHubApp::new("9001", pem).with_api_base(&base);
        let app_huge = app
            .read_slug()
            .await
            .err()
            .ok_or("expected huge GitHubApp response to fail")?;
        assert!(
            matches!(app_huge, GitHubAppError::Failed(ref msg) if msg.contains("more than OneUptime reads at once")),
            "unexpected huge App err: {app_huge:?}"
        );
        Ok(())
    }
}
