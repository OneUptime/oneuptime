//! GitHub App OAuth flow, `LiveGitHubClient`, GitHub webhooks, and code-host webhooks,
//! split into `oauth_state`, `oauth_routes`, `github_webhooks`, `installation_repositories`,
//! `code_host_webhooks`, and `live_client`.

mod code_host_webhooks;
mod github_webhooks;
pub(crate) mod installation_repositories;
mod live_client;
mod oauth_routes;
mod oauth_state;
#[cfg(test)]
mod tests;

pub use code_host_webhooks::{
    compute_code_host_hmac_sha256, handle_code_host_webhook, verify_forgejo_webhook_signature,
    verify_gitlab_webhook_token, CodeHostWebhookProvider,
};
pub use github_webhooks::{
    handle_github_webhook, handle_interactive_webhook_event, CodeWebhookHandler,
    GitHubWebhookHandlingResult, VerifiedCodeHostDelivery,
};
pub use live_client::LiveGitHubClient;
pub use oauth_routes::{
    handle_auth_callback, handle_connect_existing_url, handle_install_url,
    handle_installation_choices,
};
pub use oauth_state::{generate_oauth_token, get_cookie, is_well_formed_token, sha256_hex};
pub use ou_code_host::github::oauth::GITHUB_INSTALLATIONS_UNREADABLE_MESSAGE;

use crate::state::GitHubUserInstallation;
use serde::{Deserialize, Serialize};

// ============================================================================
// Constants (matching Node's WorkspaceOAuthState, ConnectCallback, GitHubAPI)
// ============================================================================

/// HttpOnly cookie binding a browser to the OAuth states it started (Node's
/// `WorkspaceOAuthState.BROWSER_BINDING_COOKIE_NAME`).
pub const BROWSER_BINDING_COOKIE_NAME: &str = "oneuptime-workspace-oauth-binding";

/// Cache key prefix matching Node's `GlobalCache("workspace-oauth-state", hash)`.
pub const WORKSPACE_OAUTH_STATE_PREFIX: &str = "workspace-oauth-state-";

/// State & cookie lifetime in seconds (15 minutes).
pub const WORKSPACE_OAUTH_STATE_TTL_SECS: u64 = 15 * 60;

/// The parameter with which the callback sends the browser back to Code Repositories when there
/// is more than one installation to choose from: the page reads its choice's token there
/// (`GitHubInstallationChoice.ts`).
pub const GITHUB_INSTALLATION_CHOICE_QUERY_PARAM: &str = "github_installations";
/// The parameter with which the page asks `/installation-choices` for that choice.
const INSTALLATION_CHOICES_TOKEN_PARAM: &str = "choice";

/// Delivery dedupe cache prefix (6 hours, Node's `GitHubWebhookHandler`).
pub const DELIVERY_DEDUPE_PREFIX: &str = "github-webhook-delivery-";
const CODE_HOST_DELIVERY_DEDUPE_PREFIX: &str = "code-host-webhook-delivery-";
const DEPLOYMENT_STATUS_DEDUPE_PREFIX: &str = "github-deployment-status-event-";
const RELEASE_DEDUPE_PREFIX: &str = "github-release-event-";
const DELIVERY_DEDUPE_TTL_SECS: u64 = 6 * 60 * 60;

/// Redirect error codes matching Node's `ConnectCallbackError`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectCallbackError {
    /// Unknown, expired, already used, wrong flow, or wrong browser.
    LinkInvalid,
    /// Starter lost permission, membership, or was blocked.
    NoPermission,
    /// Project plan does not include code repositories (Growth+).
    PlanRequired,
    /// User cancelled or denied at GitHub (`?error=access_denied`).
    Cancelled,
    /// Server is missing `GITHUB_APP_CLIENT_ID` / `GITHUB_APP_CLIENT_SECRET`.
    NotConfigured,
    /// Any other provider/exchange/storage failure.
    CouldNotFinish,
    /// GitHub returned no `installation_id`.
    GitHubNoInstallation,
    /// GitHub returned no OAuth `code`.
    GitHubNoAuthorization,
    /// OAuth user could not be verified to control the installation.
    GitHubNotVerified,
    /// OAuth user administers zero installations of the app.
    GitHubNoInstallationToConnect,
}

impl ConnectCallbackError {
    /// Exact `?error=` code string matching Node's `ConnectCallbackError`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LinkInvalid => "link-invalid",
            Self::NoPermission => "no-permission",
            Self::PlanRequired => "plan-required",
            Self::Cancelled => "cancelled",
            Self::NotConfigured => "not-configured",
            Self::CouldNotFinish => "could-not-finish",
            Self::GitHubNoInstallation => "github-no-installation",
            Self::GitHubNoAuthorization => "github-no-authorization",
            Self::GitHubNotVerified => "github-not-verified",
            Self::GitHubNoInstallationToConnect => "github-no-installation-to-connect",
        }
    }
}

/// GitHub OAuth flow identifiers matching Node's `WorkspaceOAuthFlow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceOAuthFlow {
    /// Installing the GitHub App (`GET /github/install-url`).
    GitHubAppInstall,
    /// Connecting an existing installation (`GET /github/connect-existing-url`).
    GitHubAppConnectExisting,
    /// Choosing one of several installations (`?choice=` -> callback).
    GitHubAppChooseInstallation,
}

/// Stored OAuth state payload persisted in Valkey/cache under `workspace-oauth-state-{hash}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceOAuthStateRecord {
    /// Which flow minted this state.
    pub flow: WorkspaceOAuthFlow,
    /// Project UUID.
    pub project_id: String,
    /// User UUID who started the flow.
    pub user_id: String,
    /// SHA-256 hex digest of the browser-binding cookie value.
    pub browser_binding_hash: String,
    /// Expiry timestamp in Unix milliseconds.
    pub expires_at_ms: i64,
    /// Installations offered in a `GitHubAppChooseInstallation` flow.
    #[serde(default)]
    pub offered_installations: Vec<GitHubUserInstallation>,
}

// ============================================================================
// Token, Cookie & URL Helpers
// ============================================================================
