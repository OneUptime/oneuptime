//! GitHub App installation, connect-existing, choices, and OAuth callback HTTP routes.

use super::oauth_state::*;
use super::*;
use crate::files_settings::{
    assert_may_finish_github_connect_for_ids, assert_may_start_github_connect,
    GITHUB_CONNECT_LINK_INVALID_MESSAGE, PLAN_UNKNOWN_MESSAGE,
};
use crate::state::CoreDomainState;
use crate::{authenticate, DomainError};
use axum::http::header::SET_COOKIE;
use axum::http::{HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_code_host::github::app::slugify_app_name;
use ou_notifications::voice_sms::provider_error_text;
use serde_json::{json, Value};
use std::collections::HashMap;

/// `GET /api/github/install-url` (#13945).
pub async fn handle_install_url(
    state: &CoreDomainState,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
) -> Result<Response, DomainError> {
    let props = authenticate(state, headers, HashMap::new(), qp, None).await?;
    let (project_id, user_id) = assert_may_start_github_connect(state, &props)?;

    let app_name = state
        .github_app
        .app_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            DomainError::BadData(
                "GitHub App is not configured. Please set GITHUB_APP_NAME.".to_string(),
            )
        })?;

    // The App's install page is named by its slug: as GitHub says it, else the configured
    // name's.
    let said_by_github = match state.code_webhooks.as_ref() {
        Some(code) => code.github_app_slug().await,
        None => None,
    };
    let slug = said_by_github
        .or_else(|| slugify_app_name(app_name))
        .unwrap_or_else(|| app_name.to_string());
    let (oauth_state, set_cookie) = create_oauth_state(
        state,
        headers,
        WorkspaceOAuthFlow::GitHubAppInstall,
        &project_id,
        &user_id,
        Vec::new(),
    )
    .await?;

    let callback_url = format!("{}/api/github/auth/callback", base_origin(state));
    let install_url = format!(
        "https://github.com/apps/{}/installations/new?state={}&redirect_uri={}",
        encode_uri_component(&slug),
        encode_uri_component(&oauth_state),
        encode_uri_component(&callback_url)
    );

    let mut resp = Json(json!({ "installUrl": install_url })).into_response();
    if let Ok(val) = HeaderValue::from_str(&set_cookie) {
        resp.headers_mut().append(SET_COOKIE, val);
    }
    Ok(resp)
}

/// `GET /api/github/connect-existing-url` (#13945).
pub async fn handle_connect_existing_url(
    state: &CoreDomainState,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
) -> Result<Response, DomainError> {
    let props = authenticate(state, headers, HashMap::new(), qp, None).await?;
    let (project_id, user_id) = assert_may_start_github_connect(state, &props)?;

    let client_id = state
        .github_app
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let client_secret = state
        .github_app
        .client_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (Some(client_id), Some(_)) = (client_id, client_secret) else {
        return Err(DomainError::BadData(
            "GitHub App is not configured. Please set GITHUB_APP_CLIENT_ID and GITHUB_APP_CLIENT_SECRET."
                .to_string(),
        ));
    };

    let (oauth_state, set_cookie) = create_oauth_state(
        state,
        headers,
        WorkspaceOAuthFlow::GitHubAppConnectExisting,
        &project_id,
        &user_id,
        Vec::new(),
    )
    .await?;

    let callback_url = format!("{}/api/github/auth/callback", base_origin(state));
    let authorize_url = format!(
        "https://github.com/login/oauth/authorize?client_id={}&state={}&redirect_uri={}",
        encode_uri_component(client_id),
        encode_uri_component(&oauth_state),
        encode_uri_component(&callback_url)
    );

    let mut resp = Json(json!({ "authorizeUrl": authorize_url })).into_response();
    if let Ok(val) = HeaderValue::from_str(&set_cookie) {
        resp.headers_mut().append(SET_COOKIE, val);
    }
    Ok(resp)
}

/// `GET /api/github/installation-choices?choice=<token>` (#13945).
pub async fn handle_installation_choices(
    state: &CoreDomainState,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
) -> Result<Json<Value>, DomainError> {
    let choice_token = qp.get(INSTALLATION_CHOICES_TOKEN_PARAM).cloned();
    let props = authenticate(state, headers, HashMap::new(), qp, None).await?;
    let (project_id, user_id) = assert_may_start_github_connect(state, &props)?;

    let Some(record) = peek_oauth_state(
        state,
        headers,
        choice_token.as_deref(),
        &[WorkspaceOAuthFlow::GitHubAppChooseInstallation],
    )
    .await
    else {
        return Err(DomainError::BadData(
            "This choice of GitHub installations has expired. Please connect again.".to_string(),
        ));
    };

    if !record.project_id.eq_ignore_ascii_case(&project_id)
        || !record.user_id.eq_ignore_ascii_case(&user_id)
    {
        return Err(DomainError::BadData(
            "This choice of GitHub installations has expired. Please connect again.".to_string(),
        ));
    }

    Ok(Json(json!({
        "installations": record.offered_installations,
    })))
}

/// Connects an installation to `project_id` and imports every repository it can reach.
///
/// The repositories are read from GitHub first: when GitHub cannot list them, nothing is
/// bound and the callback says it could not finish - never that it worked with no
/// repository (#14464). Node logged the failure and answered that it worked.
async fn connect_installation(
    state: &CoreDomainState,
    project_id: &str,
    installation_id: &str,
) -> Result<(), DomainError> {
    let repos = state
        .github_client
        .list_installation_repositories(installation_id)
        .await
        .map_err(|err| {
            tracing::error!(
                %project_id,
                %installation_id,
                error = %err,
                "GitHub connect: could not list the installation's repositories"
            );
            err
        })?;
    state
        .store
        .bind_project_github_installation(project_id, installation_id)
        .await?;
    state
        .store
        .import_github_repositories_for_project(project_id, installation_id, &repos)
        .await
        .map_err(|err| {
            tracing::error!(
                %project_id,
                %installation_id,
                error = %err,
                "GitHub connect: could not import the installation's repositories"
            );
            err
        })?;
    tracing::info!(
        %project_id,
        %installation_id,
        repositories = repos.len(),
        "GitHub connect: imported the installation's repositories"
    );
    Ok(())
}

/// Why GitHub was not connected: the page is told the code, the server's log the reason too.
struct Refusal {
    code: ConnectCallbackError,
    reason: String,
}

impl Refusal {
    fn new(code: ConnectCallbackError, reason: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
        }
    }

    /// A failure with no code of its own.
    fn could_not_finish(reason: impl Into<String>) -> Self {
        Self::new(ConnectCallbackError::CouldNotFinish, reason)
    }
}

impl From<DomainError> for Refusal {
    fn from(error: DomainError) -> Self {
        Self::could_not_finish(error.to_string())
    }
}

/// The page the connection was started from, or the one for a link of which nothing is known,
/// told why it was refused; the reason goes to the log only.
fn answer_refusal(
    state: &CoreDomainState,
    project_id: Option<&str>,
    refusal: &Refusal,
) -> Response {
    tracing::info!(
        error_code = refusal.code.as_str(),
        provider = "github",
        "Connect callback refused: {}",
        refusal.reason
    );
    redirect_error(state, project_id, refusal.code)
}

/// Code Repositories, where the installation was connected.
fn connected_page(state: &CoreDomainState, project_id: &str, installation_id: &str) -> Response {
    let location = format!(
        "{}?installation_id={}",
        project_code_url(state, project_id),
        encode_uri_component(installation_id)
    );
    redirect_response(&location, None)
}

/// What GitHub sent back as `name`, unless it is empty.
fn sent_back<'a>(qp: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    qp.get(name).map(|s| s.trim()).filter(|s| !s.is_empty())
}

/// `GET /api/github/auth/callback` — ALWAYS answers with a 302 redirect matching
/// Node's `ConnectCallback.route` + `GitHubAPI` (#13945).
pub async fn handle_auth_callback(
    state: &CoreDomainState,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
) -> Response {
    // 1. Provider-initiated redirects (no state of ours).
    let setup_action = qp.get("setup_action").map(String::as_str);
    let raw_state = qp.get("state").map(String::as_str);
    if setup_action == Some("update") && raw_state.unwrap_or_default().is_empty() {
        return redirect_response(&connect_return_url(state), None);
    }
    if setup_action == Some("install") && !qp.contains_key("state") {
        let loc = format!("{}&notice=github-installed", connect_return_url(state));
        return redirect_response(&loc, None);
    }

    // 2. Spend state atomically & verify browser binding cookie.
    let Some(record) = consume_oauth_state(
        state,
        headers,
        raw_state,
        &[
            WorkspaceOAuthFlow::GitHubAppInstall,
            WorkspaceOAuthFlow::GitHubAppConnectExisting,
            WorkspaceOAuthFlow::GitHubAppChooseInstallation,
        ],
    )
    .await
    else {
        let refusal = Refusal::new(
            ConnectCallbackError::LinkInvalid,
            GITHUB_CONNECT_LINK_INVALID_MESSAGE,
        );
        return answer_refusal(state, None, &refusal);
    };

    // 3. Ask again whether the starter may still connect GitHub for this project.
    let finished = match started_by_may_connect(state, &record).await {
        Ok(()) => finish_connection(state, headers, &qp, &record).await,
        Err(refusal) => Err(refusal),
    };
    finished.unwrap_or_else(|refusal| answer_refusal(state, Some(&record.project_id), &refusal))
}

async fn started_by_may_connect(
    state: &CoreDomainState,
    record: &WorkspaceOAuthStateRecord,
) -> Result<(), Refusal> {
    assert_may_finish_github_connect_for_ids(state, &record.project_id, &record.user_id)
        .await
        .map_err(|err| {
            let code = match &err {
                DomainError::PaymentRequired(_) => ConnectCallbackError::PlanRequired,
                DomainError::NotAuthorized(msg) if msg != PLAN_UNKNOWN_MESSAGE => {
                    ConnectCallbackError::NoPermission
                }
                _ => ConnectCallbackError::CouldNotFinish,
            };
            Refusal::new(code, err.to_string())
        })
}

async fn finish_connection(
    state: &CoreDomainState,
    headers: &HeaderMap,
    qp: &HashMap<String, String>,
    record: &WorkspaceOAuthStateRecord,
) -> Result<Response, Refusal> {
    let pid = record.project_id.as_str();

    // 4. Require GitHub App OAuth client credentials.
    let app = &state.github_app;
    let is_configured = [&app.client_id, &app.client_secret]
        .into_iter()
        .all(|setting| setting.as_deref().is_some_and(|s| !s.trim().is_empty()));
    if !is_configured {
        return Err(Refusal::new(
            ConnectCallbackError::NotConfigured,
            "GITHUB_APP_CLIENT_ID or GITHUB_APP_CLIENT_SECRET is not set, so no installation can be verified.",
        ));
    }

    // 5. Provider `?error=` handling.
    if let Some(error) = sent_back(qp, "error") {
        let code = if error == "access_denied" {
            ConnectCallbackError::Cancelled
        } else {
            ConnectCallbackError::CouldNotFinish
        };
        let spent = ["state", "code"].map(|name| sent_back(qp, name).unwrap_or_default());
        let said = provider_error_text(Some(error), sent_back(qp, "error_description"), &spent);
        return Err(Refusal::new(
            code,
            format!(
                "The provider answered with an error: {}",
                said.unwrap_or_default()
            ),
        ));
    }

    // 6. Dispatch by flow.
    match record.flow {
        WorkspaceOAuthFlow::GitHubAppChooseInstallation => {
            let picked_id = qp
                .get("installation_id")
                .map(String::as_str)
                .unwrap_or_default();
            let picked = record
                .offered_installations
                .iter()
                .find(|offered| offered.installation_id == picked_id)
                .ok_or_else(|| {
                    Refusal::could_not_finish(
                        "The installation that was picked is not one the sign-in found.",
                    )
                })?;
            connect_installation(state, pid, &picked.installation_id).await?;
            Ok(connected_page(state, pid, &picked.installation_id))
        }
        WorkspaceOAuthFlow::GitHubAppConnectExisting => {
            let oauth_code = sent_back(qp, "code").ok_or_else(|| {
                Refusal::could_not_finish("GitHub sent no authorization code back from signing in.")
            })?;
            let installations = state
                .github_client
                .list_installations_for_oauth_code(oauth_code)
                .await?;
            let Some(first) = installations.first() else {
                return Err(Refusal::new(
                    ConnectCallbackError::GitHubNoInstallationToConnect,
                    "The GitHub account signed in administers no installation of the app.",
                ));
            };
            if installations.len() == 1 {
                connect_installation(state, pid, &first.installation_id).await?;
                return Ok(connected_page(state, pid, &first.installation_id));
            }
            let (choice_state, set_cookie) = create_oauth_state(
                state,
                headers,
                WorkspaceOAuthFlow::GitHubAppChooseInstallation,
                &record.project_id,
                &record.user_id,
                installations,
            )
            .await?;
            let loc = format!(
                "{}?{GITHUB_INSTALLATION_CHOICE_QUERY_PARAM}={}",
                project_code_url(state, pid),
                encode_uri_component(&choice_state)
            );
            Ok(redirect_response(&loc, Some(&set_cookie)))
        }
        WorkspaceOAuthFlow::GitHubAppInstall => {
            let installation_id = sent_back(qp, "installation_id").ok_or_else(|| {
                let reason = if sent_back(qp, "setup_action") == Some("request") {
                    "GitHub sent no installation back: an owner of the organization has to approve it first."
                } else {
                    "GitHub sent no installation back."
                };
                Refusal::new(ConnectCallbackError::GitHubNoInstallation, reason)
            })?;
            let oauth_code = sent_back(qp, "code").ok_or_else(|| {
                Refusal::new(
                    ConnectCallbackError::GitHubNoAuthorization,
                    "GitHub sent no authorization code back: \"Request user authorization (OAuth) during installation\" must be on in the GitHub App's settings.",
                )
            })?;
            let not_verified =
                |reason: String| Refusal::new(ConnectCallbackError::GitHubNotVerified, reason);
            let controls_it = state
                .github_client
                .verify_user_controls_installation(oauth_code, installation_id)
                .await
                .map_err(|err| not_verified(err.to_string()))?;
            if !controls_it {
                return Err(not_verified(
                    "The GitHub account that came back does not control the installation."
                        .to_owned(),
                ));
            }
            connect_installation(state, pid, installation_id).await?;
            Ok(connected_page(state, pid, installation_id))
        }
    }
}

// ============================================================================
// GitHub Webhook Handler (`installation`, `installation_repositories`, interactive)
// ============================================================================
