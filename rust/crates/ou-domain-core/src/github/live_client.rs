//! `LiveGitHubClient` backed by `ou_code_host::github::oauth::GitHubOAuthClient`.

use super::github_webhooks::extract_repos_from_payload_array;
use crate::state::{
    GitHubAppConfig, GitHubClient, GitHubInstallationRepository, GitHubUserInstallation,
};
use crate::DomainError;
use async_trait::async_trait;
use ou_code_host::github::oauth::{GitHubOAuthClient, GitHubOAuthConfig, GitHubOAuthError};
use serde_json::Value;

/// Translates [`GitHubOAuthError`] from `ou-code-host` into [`DomainError`].
fn github_oauth_error(error: GitHubOAuthError) -> DomainError {
    match error {
        GitHubOAuthError::Internal(message) => DomainError::Internal(message),
        GitHubOAuthError::BadData(message) => DomainError::BadData(message),
    }
}

/// Production `GitHubClient` delegating all GitHub App & OAuth HTTP calls to
/// [`ou_code_host::github::oauth::GitHubOAuthClient`].
#[derive(Debug, Clone)]
pub struct LiveGitHubClient {
    inner: GitHubOAuthClient,
}

impl LiveGitHubClient {
    /// Creates a `LiveGitHubClient` targeting `https://api.github.com` and `https://github.com`.
    pub fn new(config: GitHubAppConfig) -> Self {
        Self {
            inner: GitHubOAuthClient::new(GitHubOAuthConfig {
                app_id: config.app_id,
                client_id: config.client_id,
                client_secret: config.client_secret,
                private_key: config.private_key,
            }),
        }
    }

    /// The same client, asking another GitHub: `api_base` for the REST API and `oauth_base`
    /// for the OAuth token exchange (a test's server, or a GitHub Enterprise Server).
    #[must_use]
    pub fn with_api_base(
        mut self,
        api_base: impl Into<String>,
        oauth_base: impl Into<String>,
    ) -> Self {
        self.inner = self.inner.with_api_base(api_base, oauth_base);
        self
    }

    /// Signs a short-lived RS256 GitHub App JWT (`iat = now - 60s`, `exp = now + 540s`)
    /// through [`ou_code_host::github::app::GitHubApp`].
    pub fn mint_app_jwt(&self) -> Result<String, DomainError> {
        self.inner.mint_app_jwt().map_err(github_oauth_error)
    }
}

#[async_trait]
impl GitHubClient for LiveGitHubClient {
    async fn list_installation_choices(&self, _user_id: &str) -> Result<Vec<Value>, DomainError> {
        Ok(Vec::new())
    }

    async fn list_installations_for_oauth_code(
        &self,
        oauth_code: &str,
    ) -> Result<Vec<GitHubUserInstallation>, DomainError> {
        let installations = self
            .inner
            .list_installations_for_oauth_code(oauth_code)
            .await
            .map_err(github_oauth_error)?;
        Ok(installations
            .into_iter()
            .map(|inst| GitHubUserInstallation {
                installation_id: inst.installation_id,
                account_login: inst.account_login,
                account_type: inst.account_type,
            })
            .collect())
    }

    async fn verify_user_controls_installation(
        &self,
        oauth_code: &str,
        installation_id: &str,
    ) -> Result<bool, DomainError> {
        self.inner
            .verify_user_controls_installation(oauth_code, installation_id)
            .await
            .map_err(github_oauth_error)
    }

    async fn list_installation_repositories(
        &self,
        installation_id: &str,
    ) -> Result<Vec<GitHubInstallationRepository>, DomainError> {
        let items = self
            .inner
            .list_installation_repositories_raw(installation_id)
            .await
            .map_err(github_oauth_error)?;
        Ok(extract_repos_from_payload_array(&items))
    }
}
