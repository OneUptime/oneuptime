//! GitHub App installation, connect-existing, choices, and OAuth callback HTTP routes.

use super::oauth_state::*;
use super::*;
use crate::files_settings::{
    assert_may_finish_github_connect_for_ids, assert_may_start_github_connect, PLAN_UNKNOWN_MESSAGE,
};
use crate::state::CoreDomainState;
use crate::{authenticate, DomainError};
use axum::http::header::SET_COOKIE;
use axum::http::{HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_code_host::github::app::slugify_app_name;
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
    let choice_token = qp.get(GITHUB_INSTALLATION_CHOICE_QUERY_PARAM).cloned();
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
        return redirect_error(state, None, ConnectCallbackError::LinkInvalid);
    };
    let pid = record.project_id.as_str();

    // 3. Ask again whether the starter may still connect GitHub for this project.
    if let Err(err) =
        assert_may_finish_github_connect_for_ids(state, &record.project_id, &record.user_id).await
    {
        let code = match err {
            DomainError::PaymentRequired(_) => ConnectCallbackError::PlanRequired,
            DomainError::NotAuthorized(ref msg) if msg != PLAN_UNKNOWN_MESSAGE => {
                ConnectCallbackError::NoPermission
            }
            _ => ConnectCallbackError::CouldNotFinish,
        };
        return redirect_error(state, Some(pid), code);
    }

    // 4. Require GitHub App OAuth client credentials.
    let configured = state
        .github_app
        .client_id
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        && state
            .github_app
            .client_secret
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
    if !configured {
        return redirect_error(state, Some(pid), ConnectCallbackError::NotConfigured);
    }

    // 5. Provider `?error=` handling.
    if let Some(provider_err) = qp
        .get("error")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
    {
        let code = if provider_err == "access_denied" {
            ConnectCallbackError::Cancelled
        } else {
            ConnectCallbackError::CouldNotFinish
        };
        return redirect_error(state, Some(pid), code);
    }

    // 6. Dispatch by flow.
    match record.flow {
        WorkspaceOAuthFlow::GitHubAppChooseInstallation => {
            let picked_id = qp
                .get("installation_id")
                .map(String::as_str)
                .unwrap_or_default();
            let Some(picked) = record
                .offered_installations
                .iter()
                .find(|c| c.installation_id == picked_id)
            else {
                return redirect_error(state, Some(pid), ConnectCallbackError::CouldNotFinish);
            };
            if connect_installation(state, pid, &picked.installation_id)
                .await
                .is_err()
            {
                return redirect_error(state, Some(pid), ConnectCallbackError::CouldNotFinish);
            }
            let loc = format!(
                "{}?installation_id={}",
                project_code_url(state, pid),
                encode_uri_component(&picked.installation_id)
            );
            redirect_response(&loc, None)
        }
        WorkspaceOAuthFlow::GitHubAppConnectExisting => {
            let Some(oauth_code) = qp.get("code").map(|s| s.trim()).filter(|s| !s.is_empty())
            else {
                return redirect_error(state, Some(pid), ConnectCallbackError::CouldNotFinish);
            };
            let Ok(installations) = state
                .github_client
                .list_installations_for_oauth_code(oauth_code)
                .await
            else {
                return redirect_error(state, Some(pid), ConnectCallbackError::CouldNotFinish);
            };
            if installations.is_empty() {
                return redirect_error(
                    state,
                    Some(pid),
                    ConnectCallbackError::GitHubNoInstallationToConnect,
                );
            }
            if installations.len() > 1 {
                let Ok((choice_state, set_cookie)) = create_oauth_state(
                    state,
                    headers,
                    WorkspaceOAuthFlow::GitHubAppChooseInstallation,
                    &record.project_id,
                    &record.user_id,
                    installations,
                )
                .await
                else {
                    return redirect_error(state, Some(pid), ConnectCallbackError::CouldNotFinish);
                };
                let loc = format!(
                    "{}?{GITHUB_INSTALLATION_CHOICE_QUERY_PARAM}={}",
                    project_code_url(state, pid),
                    encode_uri_component(&choice_state)
                );
                return redirect_response(&loc, Some(&set_cookie));
            }
            let Some(only) = installations.first() else {
                return redirect_error(state, Some(pid), ConnectCallbackError::CouldNotFinish);
            };
            if connect_installation(state, pid, &only.installation_id)
                .await
                .is_err()
            {
                return redirect_error(state, Some(pid), ConnectCallbackError::CouldNotFinish);
            }
            let loc = format!(
                "{}?installation_id={}",
                project_code_url(state, pid),
                encode_uri_component(&only.installation_id)
            );
            redirect_response(&loc, None)
        }
        WorkspaceOAuthFlow::GitHubAppInstall => {
            let Some(installation_id) = qp
                .get("installation_id")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            else {
                return redirect_error(
                    state,
                    Some(pid),
                    ConnectCallbackError::GitHubNoInstallation,
                );
            };
            let Some(oauth_code) = qp.get("code").map(|s| s.trim()).filter(|s| !s.is_empty())
            else {
                return redirect_error(
                    state,
                    Some(pid),
                    ConnectCallbackError::GitHubNoAuthorization,
                );
            };
            match state
                .github_client
                .verify_user_controls_installation(oauth_code, installation_id)
                .await
            {
                Ok(true) => {}
                Ok(false) | Err(_) => {
                    return redirect_error(
                        state,
                        Some(pid),
                        ConnectCallbackError::GitHubNotVerified,
                    );
                }
            }
            if connect_installation(state, pid, installation_id)
                .await
                .is_err()
            {
                return redirect_error(state, Some(pid), ConnectCallbackError::CouldNotFinish);
            }
            let loc = format!(
                "{}?installation_id={}",
                project_code_url(state, pid),
                encode_uri_component(installation_id)
            );
            redirect_response(&loc, None)
        }
    }
}

// ============================================================================
// GitHub Webhook Handler (`installation`, `installation_repositories`, interactive)
// ============================================================================
