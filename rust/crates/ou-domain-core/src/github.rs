//! GitHub App OAuth flow with browser-bound `httpOnly` cookie state (`#13945`),
//! `LiveGitHubClient`, installation/repository lifecycle webhooks (`#14164`), and the code
//! hosts' webhook routes (`#14164`, `#13889`): their signatures, the fence that reads each
//! delivery once, and GitHub's deployments and releases. What Code does with the rest is
//! [`CodeWebhookHandler`]'s.

use crate::files_settings::{
    assert_may_finish_github_connect_for_ids, assert_may_start_github_connect, PLAN_UNKNOWN_MESSAGE,
};
use crate::state::{
    CoreDomainState, GitHubAppConfig, GitHubClient, GitHubConnectStateRecord,
    GitHubInstallationRepository, GitHubUserInstallation,
};
use crate::{authenticate, DomainError};
use async_trait::async_trait;
use aws_lc_rs::rand as aws_rand;
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::Bytes;
use axum::http::header::{COOKIE, LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD};
use base64::Engine;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use ou_auth::HttpProtocol;
use ou_code_host::github::app::slugify_app_name;
use ou_code_host::github::command::{parse_github_command, GitHubCommand, GitHubCommandSurface};
use ou_crypto::{decrypt_with_rotation, timing_safe_equal};
use ou_db_ch::{
    build_deployment_status_change_entry, build_release_change_entry,
    parse_github_deployment_status, parse_github_release, write_change_event_to_clickhouse,
    GitHubChangeRepository, DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::collections::HashMap;
use std::time::Duration;
use url::Url;
use uuid::Uuid;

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

/// Query parameter carrying the choice token on Code Repositories.
pub const GITHUB_INSTALLATION_CHOICE_QUERY_PARAM: &str = "choice";

/// Delivery dedupe cache prefix (6 hours, Node's `GitHubWebhookHandler`).
pub const DELIVERY_DEDUPE_PREFIX: &str = "github-webhook-delivery-";
const CODE_HOST_DELIVERY_DEDUPE_PREFIX: &str = "code-host-webhook-delivery-";
const DEPLOYMENT_STATUS_DEDUPE_PREFIX: &str = "github-deployment-status-event-";
const RELEASE_DEDUPE_PREFIX: &str = "github-release-event-";
const DELIVERY_DEDUPE_TTL_SECS: u64 = 6 * 60 * 60;

/// What people type after the "@" to address OneUptime on GitLab, Forgejo and Gitea
/// (`DEFAULT_CODE_HOST_MENTION_HANDLE`).
const DEFAULT_CODE_HOST_MENTION_HANDLE: &str = "oneuptime";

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

/// Generates a 32-byte cryptographically random base64url (43-char) token.
pub fn generate_oauth_token() -> String {
    let mut bytes = [0u8; 32];
    let _ = aws_rand::fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Validates a 43-character base64url token (`^[A-Za-z0-9_-]{43}$`).
pub fn is_well_formed_token(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// SHA-256 hex digest of a token (state or browser-binding cookie).
pub fn sha256_hex(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

/// Extracts a named cookie value from request `Cookie` headers.
pub fn get_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    for header_val in headers.get_all(COOKIE) {
        let Ok(raw) = header_val.to_str() else {
            continue;
        };
        for part in raw.split(';') {
            let Some((k, v)) = part.trim().split_once('=') else {
                continue;
            };
            if k.trim() == name {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// Builds the `Set-Cookie` header value for `oneuptime-workspace-oauth-binding`.
fn build_binding_set_cookie(token: &str, protocol: HttpProtocol) -> String {
    let secure = if protocol == HttpProtocol::Https {
        "; Secure"
    } else {
        ""
    };
    format!(
        "{BROWSER_BINDING_COOKIE_NAME}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={WORKSPACE_OAUTH_STATE_TTL_SECS}{secure}"
    )
}

/// RFC 3986 unreserved characters (`-`, `_`, `.`, `~`) remain unescaped, matching JS `encodeURIComponent`
/// for base64url tokens, GitHub app slugs, and repository owner/name path segments.
const URI_COMPONENT_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn encode_uri_component(s: &str) -> String {
    utf8_percent_encode(s, URI_COMPONENT_ENCODE_SET).to_string()
}

fn base_origin(state: &CoreDomainState) -> String {
    let scheme = match state.config.http_protocol {
        HttpProtocol::Https => "https",
        HttpProtocol::Http => "http",
    };
    let host = state.config.host.trim().trim_end_matches('/');
    let host = if host.is_empty() { "localhost" } else { host };
    format!("{scheme}://{host}")
}

fn connect_return_url(state: &CoreDomainState) -> String {
    format!(
        "{}/dashboard/connect-return?provider=github",
        base_origin(state)
    )
}

fn project_code_url(state: &CoreDomainState, project_id: &str) -> String {
    format!("{}/dashboard/{project_id}/code", base_origin(state))
}

fn redirect_response(location: &str, set_cookie: Option<&str>) -> Response {
    let mut resp = (StatusCode::FOUND, "").into_response();
    if let Ok(val) = HeaderValue::from_str(location) {
        resp.headers_mut().insert(LOCATION, val);
    }
    if let Some(cookie) = set_cookie {
        if let Ok(val) = HeaderValue::from_str(cookie) {
            resp.headers_mut().append(SET_COOKIE, val);
        }
    }
    resp
}

fn redirect_error(
    state: &CoreDomainState,
    project_id: Option<&str>,
    code: ConnectCallbackError,
) -> Response {
    let location = match project_id {
        Some(pid) => format!(
            "{}?error={}",
            project_code_url(state, pid),
            encode_uri_component(code.as_str())
        ),
        None => format!(
            "{}&error={}",
            connect_return_url(state),
            encode_uri_component(code.as_str())
        ),
    };
    redirect_response(&location, None)
}

// ============================================================================
// WorkspaceOAuthState Storage (Valkey / CacheBackend)
// ============================================================================

async fn create_oauth_state(
    state: &CoreDomainState,
    headers: &HeaderMap,
    flow: WorkspaceOAuthFlow,
    project_id: &str,
    user_id: &str,
    offered_installations: Vec<GitHubUserInstallation>,
) -> Result<(String, String), DomainError> {
    let existing_binding =
        get_cookie(headers, BROWSER_BINDING_COOKIE_NAME).filter(|v| is_well_formed_token(v));
    let browser_binding = existing_binding.unwrap_or_else(generate_oauth_token);
    let set_cookie = build_binding_set_cookie(&browser_binding, state.config.http_protocol);

    let oauth_state = generate_oauth_token();
    let state_hash = sha256_hex(&oauth_state);
    let expires_at_ms = state
        .now_ms()
        .saturating_add(i64::try_from(WORKSPACE_OAUTH_STATE_TTL_SECS).unwrap_or(900) * 1000);

    let record = WorkspaceOAuthStateRecord {
        flow,
        project_id: project_id.to_string(),
        user_id: user_id.to_string(),
        browser_binding_hash: sha256_hex(&browser_binding),
        expires_at_ms,
        offered_installations,
    };

    let serialized = serde_json::to_string(&record)
        .map_err(|err| DomainError::Internal(format!("serializing oauth state: {err}")))?;
    let key = format!("{WORKSPACE_OAUTH_STATE_PREFIX}{state_hash}");
    let ttl = Duration::from_secs(WORKSPACE_OAUTH_STATE_TTL_SECS);

    if let Some(cache) = state.cache.as_ref() {
        cache
            .set(&key, serialized, ttl)
            .await
            .map_err(|err| DomainError::Internal(format!("saving oauth state: {err}")))?;
    } else {
        state
            .store
            .save_github_connect_state(
                &state_hash,
                GitHubConnectStateRecord {
                    project_id: project_id.to_string(),
                    user_id: user_id.to_string(),
                    expires_at_ms,
                },
            )
            .await?;
    }

    Ok((oauth_state, set_cookie))
}

async fn consume_oauth_state(
    state: &CoreDomainState,
    headers: &HeaderMap,
    raw_state: Option<&str>,
    allowed_flows: &[WorkspaceOAuthFlow],
) -> Option<WorkspaceOAuthStateRecord> {
    let raw_state = raw_state?;
    if !is_well_formed_token(raw_state) {
        return None;
    }
    let key = format!("{WORKSPACE_OAUTH_STATE_PREFIX}{}", sha256_hex(raw_state));

    let raw_record = if let Some(atomic) = state.atomic_cache.as_ref() {
        atomic.take(&key).await.ok().flatten()
    } else if let Some(cache) = state.cache.as_ref() {
        let val = cache.get(&key).await.ok().flatten();
        if val.is_some() {
            let _ = cache.delete(&key).await;
        }
        val
    } else {
        None
    };

    validate_oauth_state_record(state, headers, raw_record.as_deref(), allowed_flows)
}

async fn peek_oauth_state(
    state: &CoreDomainState,
    headers: &HeaderMap,
    raw_state: Option<&str>,
    allowed_flows: &[WorkspaceOAuthFlow],
) -> Option<WorkspaceOAuthStateRecord> {
    let raw_state = raw_state?;
    if !is_well_formed_token(raw_state) {
        return None;
    }
    let key = format!("{WORKSPACE_OAUTH_STATE_PREFIX}{}", sha256_hex(raw_state));
    let raw_record = match state.cache.as_ref() {
        Some(cache) => cache.get(&key).await.ok().flatten(),
        None => None,
    };
    validate_oauth_state_record(state, headers, raw_record.as_deref(), allowed_flows)
}

fn validate_oauth_state_record(
    state: &CoreDomainState,
    headers: &HeaderMap,
    raw_record: Option<&str>,
    allowed_flows: &[WorkspaceOAuthFlow],
) -> Option<WorkspaceOAuthStateRecord> {
    let record: WorkspaceOAuthStateRecord = serde_json::from_str(raw_record?).ok()?;
    if !allowed_flows.contains(&record.flow) {
        return None;
    }
    if record.expires_at_ms <= state.now_ms() {
        return None;
    }
    let cookie_val = get_cookie(headers, BROWSER_BINDING_COOKIE_NAME)?;
    if !is_well_formed_token(&cookie_val) {
        return None;
    }
    let cookie_hash = sha256_hex(&cookie_val);
    if !timing_safe_equal(&cookie_hash, &record.browser_binding_hash) {
        return None;
    }
    if record.project_id.trim().is_empty() || record.user_id.trim().is_empty() {
        return None;
    }
    Some(record)
}

// ============================================================================
// HTTP Route Handlers (OAuth Start, Installation Choices, Callback)
// ============================================================================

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
        encode_uri_component(slug),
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

/// Outcome of the interactive GitHub webhook handler (Node's `GitHubWebhookHandlingResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubWebhookHandlingResult {
    /// Whether this delivery started a run, replied, or updated a tracked PR/event.
    pub handled: bool,
    /// Machine-readable outcome code matching Node's `GitHubWebhookHandler`.
    pub outcome: String,
    /// Created `AIRun` UUID, if one was queued.
    pub ai_run_id: Option<String>,
}

impl GitHubWebhookHandlingResult {
    /// Nothing was done with the delivery, for `outcome`.
    pub fn not_handled(outcome: impl Into<String>) -> Self {
        Self {
            handled: false,
            outcome: outcome.into(),
            ai_run_id: None,
        }
    }

    /// Something was done with the delivery: `outcome`, and the run it started.
    pub fn handled(outcome: impl Into<String>, ai_run_id: Option<String>) -> Self {
        Self {
            handled: true,
            outcome: outcome.into(),
            ai_run_id,
        }
    }
}

fn is_interactive_event(event: &str) -> bool {
    matches!(
        event,
        "issue_comment"
            | "issues"
            | "pull_request"
            | "pull_request_review"
            | "pull_request_review_comment"
            | "check_suite"
            | "check_run"
            | "workflow_run"
            | "deployment_status"
            | "release"
    )
}

fn extract_installation_id(payload: &Value) -> Option<String> {
    let raw = match payload.get("installation").and_then(|i| i.get("id")) {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => return None,
    };
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn extract_repo(payload: &Value) -> Option<(String, String)> {
    let repo = payload.get("repository")?;
    if let Some(full_name) = repo.get("full_name").and_then(Value::as_str) {
        if let Some((org, name)) = full_name.split_once('/') {
            if !org.is_empty() && !name.is_empty() {
                return Some((org.to_string(), name.to_string()));
            }
        }
    }
    let org = repo
        .get("owner")
        .and_then(|o| o.get("login"))
        .and_then(Value::as_str)?;
    let name = repo.get("name").and_then(Value::as_str)?;
    (!org.is_empty() && !name.is_empty()).then(|| (org.to_string(), name.to_string()))
}

fn extract_repos_from_payload_array(arr: &[Value]) -> Vec<GitHubInstallationRepository> {
    let mut out = Vec::new();
    for item in arr {
        let Some(full_name) = item.get("full_name").and_then(Value::as_str) else {
            continue;
        };
        let Some((org, name)) = full_name.split_once('/') else {
            continue;
        };
        if org.is_empty() || name.is_empty() {
            continue;
        }
        let default_branch = item
            .get("default_branch")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("main")
            .to_string();
        let html_url = item
            .get("html_url")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("https://github.com/{org}/{name}"));
        out.push(GitHubInstallationRepository {
            organization_name: org.to_string(),
            repository_name: name.to_string(),
            full_name: full_name.to_string(),
            default_branch,
            html_url,
        });
    }
    out
}

async fn import_installation_repos_for_linked_projects(
    state: &CoreDomainState,
    installation_id: &str,
    payload_repos: &[GitHubInstallationRepository],
) {
    let Ok(project_ids) = state
        .store
        .list_project_ids_for_github_installation(installation_id)
        .await
    else {
        return;
    };
    if project_ids.is_empty() {
        return;
    }
    let repos = if !payload_repos.is_empty() {
        payload_repos.to_vec()
    } else {
        match state
            .github_client
            .list_installation_repositories(installation_id)
            .await
        {
            Ok(repos) => repos,
            Err(err) => {
                // Logged, not read as "no repository": the next installation event, or
                // connecting again, imports them.
                tracing::error!(
                    %installation_id,
                    error = %err,
                    "GitHub webhook: could not list the installation's repositories"
                );
                return;
            }
        }
    };
    if repos.is_empty() {
        return;
    }
    for project_id in project_ids {
        if let Err(err) = state
            .store
            .import_github_repositories_for_project(&project_id, installation_id, &repos)
            .await
        {
            tracing::error!(
                %project_id,
                %installation_id,
                error = %err,
                "GitHub webhook: could not import the installation's repositories"
            );
        }
    }
}

async fn claim_dedupe_key(state: &CoreDomainState, prefix: &str, id: &str) -> bool {
    let Some(atomic) = state.atomic_cache.as_ref() else {
        return true;
    };
    let key = format!("{prefix}{id}");
    atomic
        .set_if_absent(
            &key,
            "1".to_string(),
            Duration::from_secs(DELIVERY_DEDUPE_TTL_SECS),
        )
        .await
        .unwrap_or(true)
}

async fn release_dedupe_key(state: &CoreDomainState, prefix: &str, id: &str) {
    if let Some(cache) = state.cache.as_ref() {
        let _ = cache.delete(&format!("{prefix}{id}")).await;
    }
}

/// What Code does with one of GitHub's events once its signature verified and it was not read
/// before (Node's `GitHubWebhookHandler`): a comment that mentions the App, an issue handed
/// to it, a pull request that changed, or its CI. The server wires `ou_ai::code_webhooks`.
#[async_trait]
pub trait CodeWebhookHandler: Send + Sync {
    /// The GitHub App's slug, as GitHub says it: what people type after the "@", and what its
    /// install page is named by. None when no App is configured.
    async fn github_app_slug(&self) -> Option<String>;

    /// What `event` comes to. An error says the delivery was not dealt with: its fence is
    /// released, so GitHub's redelivery of it is read again.
    async fn handle_github_event(
        &self,
        event: &str,
        delivery_id: Option<&str>,
        payload: &Value,
    ) -> Result<GitHubWebhookHandlingResult, DomainError>;
}

/// Interactive decision tree matching Node's `GitHubWebhookHandler.handleEvent`: a deployment
/// or a release is recorded as a change here, and every other interactive event is Code's
/// ([`CodeWebhookHandler`]). Never throws: internal failures release the delivery fence and
/// return `{ handled: false, outcome: "error" }`.
pub async fn handle_interactive_webhook_event(
    state: &CoreDomainState,
    event: &str,
    delivery_id: Option<&str>,
    payload: &Value,
) -> GitHubWebhookHandlingResult {
    if !is_interactive_event(event) {
        return GitHubWebhookHandlingResult::not_handled("event-not-interactive");
    }

    if let Some(did) = delivery_id.filter(|d| !d.trim().is_empty()) {
        if !claim_dedupe_key(state, DELIVERY_DEDUPE_PREFIX, did).await {
            return GitHubWebhookHandlingResult::not_handled("duplicate-delivery");
        }
    }

    let result = match (event, state.code_webhooks.as_ref()) {
        ("deployment_status", _) => {
            handle_deployment_status_event(state, delivery_id, payload).await
        }
        ("release", _) => handle_release_event(state, delivery_id, payload).await,
        (_, Some(code)) => code.handle_github_event(event, delivery_id, payload).await,
        (_, None) => Ok(GitHubWebhookHandlingResult::not_handled("code-not-served")),
    };

    match result {
        Ok(res) => res,
        Err(error) => {
            tracing::error!(
                "Failed to handle GitHub webhook event \"{event}\" ({}): {error}",
                delivery_id.unwrap_or("no delivery id")
            );
            if let Some(did) = delivery_id.filter(|d| !d.trim().is_empty()) {
                release_dedupe_key(state, DELIVERY_DEDUPE_PREFIX, did).await;
            }
            GitHubWebhookHandlingResult::not_handled("error")
        }
    }
}

async fn handle_deployment_status_event(
    state: &CoreDomainState,
    delivery_id: Option<&str>,
    payload: &Value,
) -> Result<GitHubWebhookHandlingResult, DomainError> {
    let Some(parsed_event) = parse_github_deployment_status(payload) else {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "deployment-status-not-actionable",
        ));
    };
    let (Some((org, repo)), Some(installation_id)) =
        (extract_repo(payload), extract_installation_id(payload))
    else {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "unresolvable-context",
        ));
    };
    let Some(code_repo) = state
        .store
        .find_connected_github_repository(&installation_id, &org, &repo)
        .await?
    else {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "repository-not-connected",
        ));
    };
    let dedupe_id = parsed_event
        .deployment_status_id
        .map(|id| format!("{}:{id}", code_repo.project_id))
        .or_else(|| delivery_id.map(|d| format!("{}:{d}", code_repo.project_id)));
    if let Some(ref ds_id) = dedupe_id {
        if !claim_dedupe_key(state, DEPLOYMENT_STATUS_DEDUPE_PREFIX, ds_id).await {
            return Ok(GitHubWebhookHandlingResult::not_handled(
                "duplicate-deployment-status",
            ));
        }
    }
    let gh_repo = GitHubChangeRepository {
        organization_name: org,
        repository_name: repo,
    };
    let entry =
        build_deployment_status_change_entry(&gh_repo, &parsed_event, delivery_id, Utc::now());
    if let Some(ch) = state.clickhouse.as_ref() {
        if let Err(err) = write_change_event_to_clickhouse(
            ch,
            &code_repo.project_id,
            &entry,
            None,
            DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
            None,
        )
        .await
        {
            if let Some(ref ds_id) = dedupe_id {
                release_dedupe_key(state, DEPLOYMENT_STATUS_DEDUPE_PREFIX, ds_id).await;
            }
            return Err(DomainError::Internal(format!(
                "Failed to write GitHub deployment_status change event to ClickHouse: {err}"
            )));
        }
    }
    Ok(GitHubWebhookHandlingResult::handled(
        "deployment-status-recorded",
        None,
    ))
}

async fn handle_release_event(
    state: &CoreDomainState,
    delivery_id: Option<&str>,
    payload: &Value,
) -> Result<GitHubWebhookHandlingResult, DomainError> {
    let Some(parsed_release) = parse_github_release(payload) else {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "release-not-actionable",
        ));
    };
    let (Some((org, repo)), Some(installation_id)) =
        (extract_repo(payload), extract_installation_id(payload))
    else {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "unresolvable-context",
        ));
    };
    let Some(code_repo) = state
        .store
        .find_connected_github_repository(&installation_id, &org, &repo)
        .await?
    else {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "repository-not-connected",
        ));
    };
    let dedupe_id = parsed_release
        .release_id
        .map(|id| format!("{}:{id}", code_repo.project_id))
        .or_else(|| delivery_id.map(|d| format!("{}:{d}", code_repo.project_id)));
    if let Some(ref rel_id) = dedupe_id {
        if !claim_dedupe_key(state, RELEASE_DEDUPE_PREFIX, rel_id).await {
            return Ok(GitHubWebhookHandlingResult::not_handled(
                "duplicate-release",
            ));
        }
    }
    let gh_repo = GitHubChangeRepository {
        organization_name: org,
        repository_name: repo,
    };
    let entry = build_release_change_entry(&gh_repo, &parsed_release, delivery_id, Utc::now());
    if let Some(ch) = state.clickhouse.as_ref() {
        if let Err(err) = write_change_event_to_clickhouse(
            ch,
            &code_repo.project_id,
            &entry,
            None,
            DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
            None,
        )
        .await
        {
            if let Some(ref rel_id) = dedupe_id {
                release_dedupe_key(state, RELEASE_DEDUPE_PREFIX, rel_id).await;
            }
            return Err(DomainError::Internal(format!(
                "Failed to write GitHub release change event to ClickHouse: {err}"
            )));
        }
    }
    Ok(GitHubWebhookHandlingResult::handled(
        "release-recorded",
        None,
    ))
}

/// `POST /api/github/webhook` (#14164, #13889).
pub async fn handle_github_webhook(
    state: &CoreDomainState,
    headers: &HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let signature = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("Missing webhook signature".to_string()))?;

    let secret = state
        .config
        .github_webhook_secret
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Invalid webhook signature".to_string()))?;

    if !ou_http_kit::verify_sha256_signature(secret, &body, signature) {
        return Err(DomainError::BadData(
            "Invalid webhook signature".to_string(),
        ));
    }

    let event_name = headers
        .get("x-github-event")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown");
    let delivery_id = headers
        .get("x-github-delivery")
        .and_then(|v| v.to_str().ok());

    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| DomainError::BadData("Invalid GitHub webhook JSON payload.".to_string()))?;

    // Record the verified delivery (handles `installation.deleted` in PgCoreStore too).
    state
        .store
        .record_github_webhook(event_name, payload.clone())
        .await?;

    // Installation lifecycle: created -> import repos; deleted -> already cleared in record_github_webhook.
    if event_name == "installation" {
        let action = payload
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if action == "created" {
            if let Some(installation_id) = extract_installation_id(&payload) {
                let payload_repos = payload
                    .get("repositories")
                    .and_then(Value::as_array)
                    .map(|arr| extract_repos_from_payload_array(arr))
                    .unwrap_or_default();
                import_installation_repos_for_linked_projects(
                    state,
                    &installation_id,
                    &payload_repos,
                )
                .await;
            }
        }
    }

    // Installation repositories lifecycle: added -> import; removed -> remove.
    if event_name == "installation_repositories" {
        if let Some(installation_id) = extract_installation_id(&payload) {
            if let Some(added) = payload
                .get("repositories_added")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
            {
                let repos = extract_repos_from_payload_array(added);
                import_installation_repos_for_linked_projects(state, &installation_id, &repos)
                    .await;
            }
            if let Some(removed) = payload
                .get("repositories_removed")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
            {
                let full_names: Vec<String> = removed
                    .iter()
                    .filter_map(|r| r.get("full_name").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect();
                let _ = state
                    .store
                    .remove_github_repositories_for_installation(&installation_id, &full_names)
                    .await;
            }
        }
    }

    // Interactive surface (never throws).
    let interactive =
        handle_interactive_webhook_event(state, event_name, delivery_id, &payload).await;

    Ok(Json(json!({
        "success": true,
        "message": "Webhook received",
        "handled": interactive.handled,
        "outcome": interactive.outcome,
    })))
}

// ============================================================================
// GitLab, Forgejo & Gitea Webhooks (`CodeHostWebhookAPI`, #14455 Finding 5)
// ============================================================================

/// Non-GitHub code hosts delivering webhooks to `/api/{gitlab,forgejo,gitea}/webhook[/:id]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeHostWebhookProvider {
    /// GitLab (`X-Gitlab-Token` timing-safe secret token verification).
    GitLab,
    /// Forgejo (`X-Forgejo-Signature` / `X-Gitea-Signature` / `X-Hub-Signature-256` HMAC-SHA256).
    Forgejo,
    /// Gitea (same HMAC-SHA256 signature verification as Forgejo).
    Gitea,
}

impl CodeHostWebhookProvider {
    /// Display label used in responses and logs.
    pub const fn label(self) -> &'static str {
        match self {
            Self::GitLab => "GitLab",
            Self::Forgejo => "Forgejo",
            Self::Gitea => "Gitea",
        }
    }

    /// Lowercase slug for cache keys and webhook recording.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::GitLab => "gitlab",
            Self::Forgejo => "forgejo",
            Self::Gitea => "gitea",
        }
    }
}

/// Timing-safe verification of GitLab's `X-Gitlab-Token` header against the
/// repository's stored secret token (compares SHA-256 digests so secret length
/// is never leaked; fails closed when either is empty).
pub fn verify_gitlab_webhook_token(received: Option<&str>, secret: Option<&str>) -> bool {
    let (Some(token), Some(expected)) = (received, secret) else {
        return false;
    };
    if token.is_empty() || expected.trim().is_empty() {
        return false;
    }
    let received_digest = sha256_hex(token);
    let expected_digest = sha256_hex(expected);
    timing_safe_equal(&received_digest, &expected_digest)
}

/// Computes lowercase hex HMAC-SHA256 over exact raw webhook bytes.
pub fn compute_code_host_hmac_sha256(raw_body: &[u8], secret: &str) -> Option<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(raw_body);
    Some(hex::encode(mac.finalize().into_bytes()))
}

/// Timing-safe verification of Forgejo/Gitea HMAC-SHA256 webhook signatures
/// across `X-Forgejo-Signature`, `X-Gitea-Signature`, and `X-Hub-Signature-256`.
/// Fails closed if `raw_body` is empty, `secret` is empty, or no signature verifies.
pub fn verify_forgejo_webhook_signature(
    headers: &HeaderMap,
    raw_body: &[u8],
    secret: Option<&str>,
) -> bool {
    let Some(secret) = secret.filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    if raw_body.is_empty() {
        return false;
    }
    let Some(expected_hex) = compute_code_host_hmac_sha256(raw_body, secret) else {
        return false;
    };
    let check_candidate = |raw_sig: &str, require_prefix: bool| -> bool {
        let trimmed = raw_sig.trim();
        let hex_part = if let Some(rest) = trimmed
            .strip_prefix("sha256=")
            .or_else(|| trimmed.strip_prefix("SHA256="))
        {
            rest
        } else if require_prefix {
            return false;
        } else {
            trimmed
        };
        if hex_part.len() != 64 || !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        timing_safe_equal(&hex_part.to_ascii_lowercase(), &expected_hex)
    };

    for (header_name, require_prefix) in [
        ("x-forgejo-signature", false),
        ("x-gitea-signature", false),
        ("x-hub-signature-256", true),
    ] {
        if let Some(sig) = headers
            .get(header_name)
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.trim().is_empty())
        {
            if check_candidate(sig, require_prefix) {
                return true;
            }
        }
    }
    false
}

#[derive(Debug, Clone)]
struct CodeHostPayloadRepoRef {
    external_id: Option<String>,
    org_name: Option<String>,
    repo_name: Option<String>,
    web_url: Option<String>,
}

#[derive(Debug, Clone)]
struct CandidateCodeRepositoryRow {
    id: Uuid,
    organization_name: String,
    repository_name: String,
    repository_url: Option<String>,
    gitlab_project_id: Option<String>,
    secret_token: String,
    commands_enabled: bool,
}

fn extract_code_host_repo_ref(
    provider: CodeHostWebhookProvider,
    payload: &Value,
) -> Option<CodeHostPayloadRepoRef> {
    match provider {
        CodeHostWebhookProvider::GitLab => {
            let proj = payload.get("project").and_then(Value::as_object)?;
            let external_id = proj.get("id").and_then(|v| {
                v.as_i64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().map(str::to_string))
            });
            let path_with_ns = proj
                .get("path_with_namespace")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let (org_name, repo_name) = match path_with_ns.and_then(|p| p.rsplit_once('/')) {
                Some((org, repo)) => (Some(org.to_string()), Some(repo.to_string())),
                None => (
                    proj.get("namespace")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    proj.get("name").and_then(Value::as_str).map(str::to_string),
                ),
            };
            let web_url = proj
                .get("web_url")
                .or_else(|| proj.get("http_url"))
                .or_else(|| payload.get("repository").and_then(|r| r.get("homepage")))
                .and_then(Value::as_str)
                .map(str::to_string);
            Some(CodeHostPayloadRepoRef {
                external_id,
                org_name,
                repo_name,
                web_url,
            })
        }
        CodeHostWebhookProvider::Forgejo | CodeHostWebhookProvider::Gitea => {
            let repo = payload.get("repository").and_then(Value::as_object)?;
            let external_id = repo.get("id").and_then(|v| {
                v.as_i64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().map(str::to_string))
            });
            let full_name = repo
                .get("full_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let (org_name, repo_name) = match full_name.and_then(|p| p.rsplit_once('/')) {
                Some((org, name)) => (Some(org.to_string()), Some(name.to_string())),
                None => (
                    repo.get("owner")
                        .and_then(|o| o.get("login").or_else(|| o.get("username")))
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    repo.get("name").and_then(Value::as_str).map(str::to_string),
                ),
            };
            let web_url = repo
                .get("html_url")
                .or_else(|| repo.get("clone_url"))
                .and_then(Value::as_str)
                .map(str::to_string);
            Some(CodeHostPayloadRepoRef {
                external_id,
                org_name,
                repo_name,
                web_url,
            })
        }
    }
}

fn url_origin(raw: Option<&str>) -> Option<String> {
    let parsed = Url::parse(raw?.trim()).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let scheme = parsed.scheme().to_ascii_lowercase();
    match parsed.port() {
        Some(p) => Some(format!("{scheme}://{host}:{p}")),
        None => Some(format!("{scheme}://{host}")),
    }
}

fn code_repo_matches_payload(
    provider: CodeHostWebhookProvider,
    candidate: &CandidateCodeRepositoryRow,
    payload_repo: &CodeHostPayloadRepoRef,
) -> bool {
    if let (Some(p_orig), Some(s_orig)) = (
        url_origin(payload_repo.web_url.as_deref()),
        url_origin(candidate.repository_url.as_deref()),
    ) {
        if p_orig != s_orig {
            return false;
        }
    }
    if provider == CodeHostWebhookProvider::GitLab {
        if let (Some(stored_gid), Some(payload_gid)) = (
            candidate
                .gitlab_project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            payload_repo
                .external_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        ) {
            return stored_gid == payload_gid;
        }
    }
    match (
        payload_repo.org_name.as_deref(),
        payload_repo.repo_name.as_deref(),
    ) {
        (Some(p_org), Some(p_repo)) => {
            candidate
                .organization_name
                .trim()
                .eq_ignore_ascii_case(p_org.trim())
                && candidate
                    .repository_name
                    .trim()
                    .eq_ignore_ascii_case(p_repo.trim())
        }
        _ => true,
    }
}

fn decrypt_repo_secret(state: &CoreDomainState, raw: &str) -> String {
    let trimmed = raw.trim();
    decrypt_with_rotation(
        trimmed,
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
    )
    .unwrap_or_else(|_| trimmed.to_string())
}

fn is_code_host_bot_user(login: &str, user_obj: Option<&Value>) -> bool {
    if let Some(u) = user_obj {
        if u.get("bot").and_then(Value::as_bool) == Some(true)
            || u.get("is_bot").and_then(Value::as_bool) == Some(true)
            || u.get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.eq_ignore_ascii_case("bot"))
        {
            return true;
        }
    }
    let lower = login.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    matches!(
        lower.as_str(),
        "ghost" | "support-bot" | "alert-bot" | "gitlab-bot"
    ) || lower.ends_with("[bot]")
        || lower.ends_with("-bot")
}

/// `POST /api/{gitlab,forgejo,gitea}/webhook[/{codeRepositoryId}]` (`#14455` Finding 5).
///
/// Authenticates each incoming webhook against the connected `"CodeRepository"`'s
/// encrypted `secretToken` (`X-Gitlab-Token` for GitLab; HMAC-SHA256 over exact raw
/// body bytes for Forgejo/Gitea), fails closed when unconfigured or invalid, deduplicates
/// deliveries in Valkey/cache, updates tracked pull/merge request states, and parses
/// `@oneuptime` commands.
pub async fn handle_code_host_webhook(
    state: &CoreDomainState,
    provider: CodeHostWebhookProvider,
    code_repository_id: Option<&str>,
    headers: &HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    if provider == CodeHostWebhookProvider::GitLab {
        let has_token = headers
            .get("x-gitlab-token")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| !s.is_empty());
        if !has_token {
            return Err(DomainError::BadData("Missing webhook token.".to_string()));
        }
    } else {
        let has_sig = [
            "x-forgejo-signature",
            "x-gitea-signature",
            "x-hub-signature-256",
        ]
        .iter()
        .any(|h| {
            headers
                .get(*h)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|s| !s.trim().is_empty())
        });
        if !has_sig {
            return Err(DomainError::BadData(
                "Missing webhook signature.".to_string(),
            ));
        }
        if body.is_empty() {
            return Err(DomainError::BadData(
                "Could not verify webhook signature.".to_string(),
            ));
        }
    }

    let payload: Value = serde_json::from_slice(&body).map_err(|_| {
        DomainError::BadData(format!(
            "Invalid {} webhook JSON payload.",
            provider.label()
        ))
    })?;

    let payload_repo = extract_code_host_repo_ref(provider, &payload);
    let Some(pool) = state.store.pg_pool() else {
        return Err(DomainError::BadData(
            if provider == CodeHostWebhookProvider::GitLab {
                "Invalid webhook token.".to_string()
            } else {
                "Invalid webhook signature.".to_string()
            },
        ));
    };

    let host_values: &[&str] = match provider {
        CodeHostWebhookProvider::GitLab => &["GitLab"],
        CodeHostWebhookProvider::Forgejo | CodeHostWebhookProvider::Gitea => &["Forgejo", "Gitea"],
    };

    let rows = if let Some(raw_repo_id) = code_repository_id {
        let repo_uuid = Uuid::parse_str(raw_repo_id.trim())
            .map_err(|_| DomainError::BadData("Invalid codeRepositoryId.".to_string()))?;
        sqlx::query(
            r#"SELECT "_id", "projectId", "organizationName", "repositoryName",
                      "repositoryUrl", "gitLabProjectId", "secretToken",
                      COALESCE("isGitHubCommandsEnabled", true) AS "commandsEnabled"
               FROM "CodeRepository"
               WHERE "_id" = $1
                 AND "repositoryHostedAt" = ANY($2)
                 AND "deletedAt" IS NULL
                 AND "secretToken" IS NOT NULL
                 AND "secretToken" <> ''"#,
        )
        .bind(repo_uuid)
        .bind(host_values)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?
    } else {
        sqlx::query(
            r#"SELECT "_id", "projectId", "organizationName", "repositoryName",
                      "repositoryUrl", "gitLabProjectId", "secretToken",
                      COALESCE("isGitHubCommandsEnabled", true) AS "commandsEnabled"
               FROM "CodeRepository"
               WHERE "repositoryHostedAt" = ANY($1)
                 AND "deletedAt" IS NULL
                 AND "secretToken" IS NOT NULL
                 AND "secretToken" <> ''
               LIMIT 250"#,
        )
        .bind(host_values)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?
    };

    let mut matched: Option<CandidateCodeRepositoryRow> = None;
    for row in rows {
        let candidate = CandidateCodeRepositoryRow {
            id: row
                .try_get("_id")
                .map_err(|e| DomainError::Internal(e.to_string()))?,
            organization_name: row.try_get("organizationName").unwrap_or_default(),
            repository_name: row.try_get("repositoryName").unwrap_or_default(),
            repository_url: row.try_get("repositoryUrl").ok().flatten(),
            gitlab_project_id: row.try_get("gitLabProjectId").ok().flatten(),
            secret_token: row
                .try_get::<Option<String>, _>("secretToken")
                .ok()
                .flatten()
                .unwrap_or_default(),
            commands_enabled: row.try_get("commandsEnabled").unwrap_or(true),
        };
        if let Some(ref p_repo) = payload_repo {
            if !code_repo_matches_payload(provider, &candidate, p_repo) {
                continue;
            }
        }
        let secret = decrypt_repo_secret(state, &candidate.secret_token);
        let verified = match provider {
            CodeHostWebhookProvider::GitLab => {
                let tok = headers.get("x-gitlab-token").and_then(|v| v.to_str().ok());
                verify_gitlab_webhook_token(tok, Some(&secret))
            }
            CodeHostWebhookProvider::Forgejo | CodeHostWebhookProvider::Gitea => {
                verify_forgejo_webhook_signature(headers, &body, Some(&secret))
            }
        };
        if verified {
            matched = Some(candidate);
            break;
        }
    }

    let Some(repo) = matched else {
        return Err(DomainError::BadData(
            if provider == CodeHostWebhookProvider::GitLab {
                "Invalid webhook token.".to_string()
            } else {
                "Invalid webhook signature.".to_string()
            },
        ));
    };

    let event_name = match provider {
        CodeHostWebhookProvider::GitLab => headers
            .get("x-gitlab-event")
            .and_then(|v| v.to_str().ok())
            .or_else(|| payload.get("object_kind").and_then(Value::as_str))
            .unwrap_or("unknown"),
        CodeHostWebhookProvider::Forgejo | CodeHostWebhookProvider::Gitea => headers
            .get("x-forgejo-event")
            .or_else(|| headers.get("x-gitea-event"))
            .or_else(|| headers.get("x-github-event"))
            .and_then(|v| v.to_str().ok())
            .unwrap_or("unknown"),
    };
    let delivery_id = match provider {
        CodeHostWebhookProvider::GitLab => headers
            .get("x-gitlab-event-uuid")
            .and_then(|v| v.to_str().ok()),
        CodeHostWebhookProvider::Forgejo | CodeHostWebhookProvider::Gitea => headers
            .get("x-forgejo-delivery")
            .or_else(|| headers.get("x-gitea-delivery"))
            .or_else(|| headers.get("x-github-delivery"))
            .and_then(|v| v.to_str().ok()),
    };

    if let Some(did) = delivery_id.filter(|s| !s.trim().is_empty()) {
        let dedupe_key = format!("{}:{}:{did}", provider.slug(), repo.id);
        if !claim_dedupe_key(state, CODE_HOST_DELIVERY_DEDUPE_PREFIX, &dedupe_key).await {
            return Ok(Json(json!({
                "success": true,
                "message": "Webhook received",
                "provider": provider.label(),
                "codeRepositoryId": repo.id.to_string(),
                "handled": false,
                "outcome": "duplicate-delivery",
            })));
        }
    }

    let _ = state
        .store
        .record_github_webhook(
            &format!("{}:{event_name}", provider.slug()),
            payload.clone(),
        )
        .await;

    let (handled, outcome) =
        process_verified_code_host_event(pool, provider, &repo, event_name, &payload).await;

    Ok(Json(json!({
        "success": true,
        "message": "Webhook received",
        "provider": provider.label(),
        "codeRepositoryId": repo.id.to_string(),
        "handled": handled,
        "outcome": outcome,
    })))
}

async fn process_verified_code_host_event(
    pool: &sqlx::PgPool,
    provider: CodeHostWebhookProvider,
    repo: &CandidateCodeRepositoryRow,
    event_name: &str,
    payload: &Value,
) -> (bool, String) {
    match provider {
        CodeHostWebhookProvider::GitLab => {
            let kind = payload
                .get("object_kind")
                .and_then(Value::as_str)
                .unwrap_or(event_name);
            match kind {
                "merge_request" => {
                    let attrs = payload.get("object_attributes");
                    let mr_iid = attrs.and_then(|a| a.get("iid")).and_then(Value::as_i64);
                    let action = attrs
                        .and_then(|a| a.get("action"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let state_str = match action {
                        "merge" => Some("merged"),
                        "close" => Some("closed"),
                        "open" | "reopen" | "update" => Some("open"),
                        _ => None,
                    };
                    if let (Some(iid), Some(pr_state)) = (mr_iid, state_str) {
                        return tracked_pr_state_written(
                            update_tracked_pr_state(pool, repo.id, iid, pr_state).await,
                            repo,
                            format!("merge-request-{action}"),
                        );
                    }
                    (false, "merge-request-ignored".to_string())
                }
                "note" => {
                    let user = payload.get("user");
                    let login = user
                        .and_then(|u| u.get("username").or_else(|| u.get("name")))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if is_code_host_bot_user(login, user) {
                        return (false, "bot-comment-ignored".to_string());
                    }
                    if !repo.commands_enabled {
                        return (false, "commands-disabled".to_string());
                    }
                    let note_body = payload
                        .get("object_attributes")
                        .and_then(|a| a.get("note"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let surface = if payload.get("merge_request").is_some() {
                        GitHubCommandSurface::PullRequest
                    } else {
                        GitHubCommandSurface::Issue
                    };
                    if let Some(cmd) =
                        parse_github_command(note_body, DEFAULT_CODE_HOST_MENTION_HANDLE, surface)
                    {
                        return command_not_acted_on(provider, repo, &cmd);
                    }
                    (false, "note-no-command".to_string())
                }
                "pipeline" => {
                    let status = payload
                        .get("object_attributes")
                        .and_then(|a| a.get("status"))
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    // Node records the pipeline's result on the fix's pull request
                    // (`CodeHostWebhookHandler`); this server does not yet (#14464), and
                    // says so rather than that it handled it.
                    (false, format!("pipeline-{status}-not-recorded"))
                }
                _ => (false, format!("event-{kind}-ignored")),
            }
        }
        CodeHostWebhookProvider::Forgejo | CodeHostWebhookProvider::Gitea => match event_name {
            "pull_request" => {
                let action = payload.get("action").and_then(Value::as_str).unwrap_or("");
                let pr_num = payload
                    .get("number")
                    .or_else(|| payload.get("pull_request").and_then(|p| p.get("number")))
                    .and_then(Value::as_i64);
                let merged = payload
                    .get("pull_request")
                    .and_then(|p| p.get("merged"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let pr_state = match action {
                    "closed" if merged => Some("merged"),
                    "closed" => Some("closed"),
                    "opened" | "reopened" | "synchronized" | "synchronize" => Some("open"),
                    _ => None,
                };
                if let (Some(num), Some(st)) = (pr_num, pr_state) {
                    return tracked_pr_state_written(
                        update_tracked_pr_state(pool, repo.id, num, st).await,
                        repo,
                        format!("pull-request-{action}"),
                    );
                }
                (false, "pull-request-ignored".to_string())
            }
            "issue_comment" | "pull_request_comment" => {
                let sender = payload
                    .get("comment")
                    .and_then(|c| c.get("user"))
                    .or_else(|| payload.get("sender"));
                let login = sender
                    .and_then(|u| u.get("login").or_else(|| u.get("username")))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if is_code_host_bot_user(login, sender) {
                    return (false, "bot-comment-ignored".to_string());
                }
                if !repo.commands_enabled {
                    return (false, "commands-disabled".to_string());
                }
                let comment_body = payload
                    .get("comment")
                    .and_then(|c| c.get("body"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let is_pr = payload.get("is_pull").and_then(Value::as_bool) == Some(true)
                    || payload
                        .get("issue")
                        .and_then(|i| i.get("pull_request"))
                        .is_some_and(|v| !v.is_null());
                let surface = if is_pr {
                    GitHubCommandSurface::PullRequest
                } else {
                    GitHubCommandSurface::Issue
                };
                if let Some(cmd) =
                    parse_github_command(comment_body, DEFAULT_CODE_HOST_MENTION_HANDLE, surface)
                {
                    return command_not_acted_on(provider, repo, &cmd);
                }
                (false, "comment-no-command".to_string())
            }
            other => (false, format!("event-{other}-ignored")),
        },
    }
}

/// A command asked of OneUptime in a GitLab, Forgejo or Gitea comment: Node starts the work
/// and answers in the conversation (`CodeHostWebhookHandler`); this server does not act on
/// one yet (#14464), so it never says it handled it - it says so, and logs it for whoever
/// runs it.
fn command_not_acted_on(
    provider: CodeHostWebhookProvider,
    repo: &CandidateCodeRepositoryRow,
    command: &GitHubCommand,
) -> (bool, String) {
    tracing::warn!(
        code_repository_id = %repo.id,
        "A {} comment asked OneUptime to {:?}; this server does not act on commands in {} comments yet (#14464), so nothing was started.",
        provider.label(),
        command.command_type,
        provider.label(),
    );
    (false, "command-not-acted-on".to_string())
}

/// A pull (or merge) request's new state, handled only once it is written on a fix pull
/// request OneUptime tracks (as Node's `recordFixPullRequestEvent`); one it does not track
/// is not handled.
fn tracked_pr_state_written(
    written: Result<u64, sqlx::Error>,
    repo: &CandidateCodeRepositoryRow,
    outcome: String,
) -> (bool, String) {
    match written {
        Ok(0) => (false, "pull-request-not-tracked".to_string()),
        Ok(_) => (true, outcome),
        Err(error) => {
            tracing::error!(
                code_repository_id = %repo.id,
                "Could not record a pull request's state from its webhook: {error}"
            );
            (false, "error".to_string())
        }
    }
}

async fn update_tracked_pr_state(
    pool: &sqlx::PgPool,
    code_repository_id: Uuid,
    pr_number: i64,
    pr_state: &str,
) -> Result<u64, sqlx::Error> {
    let res = sqlx::query(
        r#"UPDATE "AIAgentTaskPullRequest"
           SET "pullRequestState" = $1,
               "updatedAt" = NOW()
           WHERE "codeRepositoryId" = $2
             AND "pullRequestNumber" = $3
             AND "deletedAt" IS NULL"#,
    )
    .bind(pr_state)
    .bind(code_repository_id)
    .bind(pr_number as i32)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

// ============================================================================
// LiveGitHubClient (RS256 App JWT via aws-lc-rs + GitHub REST API)
// ============================================================================

/// The REST API version every request asks for, as Node's `GitHubUtil` does.
const GITHUB_API_VERSION: &str = "2022-11-28";

/// The most items GitHub answers on one page of a list; a shorter page is the last.
const GITHUB_PAGE_SIZE: usize = 100;

/// The most pages read of one list (100,000 items): a server that keeps answering full
/// pages is refused rather than read forever, and never cut short without a word.
const GITHUB_MAX_PAGES: usize = 1000;

/// What a person reads when GitHub will not list their installations (Node's words).
pub const GITHUB_INSTALLATIONS_UNREADABLE_MESSAGE: &str = "Could not read your GitHub App installations from GitHub. Please restart the installation from OneUptime.";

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

/// Production `GitHubClient` talking to GitHub OAuth & REST APIs.
#[derive(Clone)]
pub struct LiveGitHubClient {
    config: GitHubAppConfig,
    http: Result<reqwest::Client, String>,
    api_base: String,
    oauth_base: String,
}

impl std::fmt::Debug for LiveGitHubClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveGitHubClient")
            .field("config", &self.config)
            .field("api_base", &self.api_base)
            .finish()
    }
}

impl LiveGitHubClient {
    /// Creates a `LiveGitHubClient` targeting `https://api.github.com` and `https://github.com`.
    pub fn new(config: GitHubAppConfig) -> Self {
        let http = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .timeout(Duration::from_secs(15))
            .user_agent("OneUptime-GitHub-App")
            .build()
            .map_err(|e| format!("GitHub HTTP client initialization failed: {e}"));
        Self {
            config,
            http,
            api_base: "https://api.github.com".to_string(),
            oauth_base: "https://github.com".to_string(),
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
        self.api_base = api_base.into().trim_end_matches('/').to_string();
        self.oauth_base = oauth_base.into().trim_end_matches('/').to_string();
        self
    }

    fn http_client(&self) -> Result<&reqwest::Client, DomainError> {
        self.http
            .as_ref()
            .map_err(|e| DomainError::Internal(e.clone()))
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
    ) -> Result<Vec<Value>, DomainError> {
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
                    DomainError::BadData(format!("{refusal} GitHub could not be reached: {e}"))
                })?;
            let status = resp.status();
            if !status.is_success() {
                let text = resp.text().await.unwrap_or_default();
                return Err(DomainError::BadData(format!(
                    "{refusal} GitHub answered HTTP {} on page {page}: {}",
                    status.as_u16(),
                    truncate_for_error(&text)
                )));
            }
            let body: Value = resp.json().await.map_err(|e| {
                DomainError::BadData(format!("{refusal} GitHub's answer was not JSON: {e}"))
            })?;
            let Some(page_items) = body.get(field).and_then(Value::as_array) else {
                return Err(DomainError::BadData(format!(
                    "{refusal} GitHub's answer on page {page} has no \"{field}\" list."
                )));
            };
            let count = page_items.len();
            items.extend(page_items.iter().cloned());
            if count < GITHUB_PAGE_SIZE {
                return Ok(items);
            }
        }
        Err(DomainError::BadData(format!(
            "{refusal} GitHub kept answering full pages past page {GITHUB_MAX_PAGES}."
        )))
    }

    /// Parses PEM or base64-encoded PEM into DER bytes and builds an `RsaKeyPair`.
    fn parse_rsa_key(raw: &str) -> Result<RsaKeyPair, DomainError> {
        let trimmed = raw.trim();
        let pem = if trimmed.contains("-----BEGIN") {
            trimmed.replace("\\n", "\n")
        } else {
            let decoded = BASE64_STD.decode(trimmed).map_err(|_| {
                DomainError::Internal("Invalid base64 GITHUB_APP_PRIVATE_KEY.".into())
            })?;
            String::from_utf8(decoded)
                .map_err(|_| DomainError::Internal("Non-UTF8 GITHUB_APP_PRIVATE_KEY.".into()))?
        };
        let b64: String = pem
            .lines()
            .filter(|l| !l.trim_start().starts_with("-----"))
            .map(str::trim)
            .collect();
        let der = BASE64_STD.decode(b64).map_err(|_| {
            DomainError::Internal("Invalid PEM body in GITHUB_APP_PRIVATE_KEY.".into())
        })?;
        if pem.contains("BEGIN RSA PRIVATE KEY") {
            RsaKeyPair::from_der(&der)
                .map_err(|_| DomainError::Internal("Invalid PKCS#1 RSA key.".into()))
        } else {
            RsaKeyPair::from_pkcs8(&der)
                .or_else(|_| RsaKeyPair::from_der(&der))
                .map_err(|_| DomainError::Internal("Invalid PKCS#8 RSA key.".into()))
        }
    }

    /// Signs a short-lived RS256 GitHub App JWT (`iat = now - 60s`, `exp = now + 540s`).
    pub fn mint_app_jwt(&self) -> Result<String, DomainError> {
        let app_id = self
            .config
            .app_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| DomainError::BadData("GITHUB_APP_ID is not configured.".to_string()))?;
        let key_raw = self
            .config
            .private_key
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                DomainError::BadData("GITHUB_APP_PRIVATE_KEY is not configured.".to_string())
            })?;
        let key_pair = Self::parse_rsa_key(key_raw)?;
        let now = Utc::now().timestamp();
        let header_b64 = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
        let payload_json = json!({
            "iat": now - 60,
            "exp": now + 540,
            "iss": app_id,
        })
        .to_string();
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload_json.as_bytes());
        let signing_input = format!("{header_b64}.{payload_b64}");

        let rng = aws_rand::SystemRandom::new();
        let mut sig = vec![0u8; key_pair.public_modulus_len()];
        key_pair
            .sign(&RSA_PKCS1_SHA256, &rng, signing_input.as_bytes(), &mut sig)
            .map_err(|_| DomainError::Internal("Failed to sign GitHub App JWT.".to_string()))?;
        let sig_b64 = URL_SAFE_NO_PAD.encode(&sig);
        Ok(format!("{signing_input}.{sig_b64}"))
    }

    async fn mint_installation_token(&self, installation_id: &str) -> Result<String, DomainError> {
        let jwt = self.mint_app_jwt()?;
        let url = format!(
            "{}/app/installations/{}/access_tokens",
            self.api_base,
            encode_uri_component(installation_id)
        );
        let resp = self
            .http_client()?
            .post(&url)
            .bearer_auth(&jwt)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", GITHUB_API_VERSION)
            .send()
            .await
            .map_err(|e| DomainError::Internal(format!("GitHub token request failed: {e}")))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(DomainError::BadData(format!(
                "GitHub refused a token for installation {installation_id} (HTTP {}): {}",
                status.as_u16(),
                truncate_for_error(&text)
            )));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| DomainError::Internal(format!("GitHub token decode failed: {e}")))?;
        body.get("token")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                DomainError::Internal("GitHub did not return an installation token.".into())
            })
    }

    async fn exchange_oauth_code(&self, code: &str) -> Result<String, DomainError> {
        let client_id = self
            .config
            .client_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| DomainError::BadData("GITHUB_APP_CLIENT_ID is not set.".into()))?;
        let client_secret = self
            .config
            .client_secret
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| DomainError::BadData("GITHUB_APP_CLIENT_SECRET is not set.".into()))?;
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
            .map_err(|e| DomainError::Internal(format!("GitHub OAuth exchange failed: {e}")))?;
        let body: Value = resp
            .json()
            .await
            .map_err(|e| DomainError::Internal(format!("GitHub OAuth decode failed: {e}")))?;
        body.get("access_token")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| DomainError::BadData("GitHub OAuth returned no access token.".into()))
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
        let access_token = self.exchange_oauth_code(oauth_code).await?;
        let items = self
            .list_every_page(
                "/user/installations",
                "installations",
                &access_token,
                GITHUB_INSTALLATIONS_UNREADABLE_MESSAGE,
            )
            .await
            .map_err(|err| {
                tracing::warn!(error = %err, "GitHub: could not list the user's installations");
                DomainError::BadData(GITHUB_INSTALLATIONS_UNREADABLE_MESSAGE.to_string())
            })?;
        let mut out = Vec::new();
        for inst in &items {
            let id = match inst.get("id") {
                Some(Value::Number(n)) => n.to_string(),
                Some(Value::String(s)) => s.clone(),
                _ => continue,
            };
            let account = inst.get("account");
            let account_login = account
                .and_then(|a| a.get("login"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let account_type = account
                .and_then(|a| a.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("Organization")
                .to_string();
            out.push(GitHubUserInstallation {
                installation_id: id,
                account_login,
                account_type,
            });
        }
        Ok(out)
    }

    async fn verify_user_controls_installation(
        &self,
        oauth_code: &str,
        installation_id: &str,
    ) -> Result<bool, DomainError> {
        let list = self.list_installations_for_oauth_code(oauth_code).await?;
        Ok(list
            .iter()
            .any(|inst| inst.installation_id == installation_id))
    }

    async fn list_installation_repositories(
        &self,
        installation_id: &str,
    ) -> Result<Vec<GitHubInstallationRepository>, DomainError> {
        let token = self.mint_installation_token(installation_id).await?;
        let items = self
            .list_every_page(
                "/installation/repositories",
                "repositories",
                &token,
                &format!(
                    "Could not read the repositories of GitHub App installation {installation_id}."
                ),
            )
            .await?;
        Ok(extract_repos_from_payload_array(&items))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_oauth_token_is_well_formed() {
        let tok = generate_oauth_token();
        assert!(is_well_formed_token(&tok));
        assert!(!is_well_formed_token("short"));
    }

    #[test]
    fn gitlab_and_forgejo_webhook_signatures_fail_closed() {
        // GitLab token verification fails closed on empty/missing/wrong tokens.
        assert!(!verify_gitlab_webhook_token(None, Some("secret")));
        assert!(!verify_gitlab_webhook_token(Some("secret"), None));
        assert!(!verify_gitlab_webhook_token(Some(""), Some("secret")));
        assert!(!verify_gitlab_webhook_token(Some("secret"), Some("   ")));
        assert!(!verify_gitlab_webhook_token(Some("wrong"), Some("secret")));
        assert!(verify_gitlab_webhook_token(Some("s3cr3t"), Some("s3cr3t")));

        // Forgejo / Gitea HMAC-SHA256 verification.
        let body = br#"{"action":"opened","number":42}"#;
        let secret = "forgejo-webhook-secret";
        let hex_sig = compute_code_host_hmac_sha256(body, secret).unwrap_or_default();
        assert_eq!(hex_sig.len(), 64);

        let mut hdrs = HeaderMap::new();
        assert!(!verify_forgejo_webhook_signature(&hdrs, body, Some(secret)));
        if let Ok(val) = HeaderValue::from_str(&hex_sig) {
            hdrs.insert("x-forgejo-signature", val);
        }
        assert!(verify_forgejo_webhook_signature(&hdrs, body, Some(secret)));
        assert!(!verify_forgejo_webhook_signature(
            &hdrs,
            body,
            Some("other")
        ));
        assert!(!verify_forgejo_webhook_signature(&hdrs, b"", Some(secret)));

        // X-Hub-Signature-256 requires `sha256=` prefix.
        let mut hub_hdrs = HeaderMap::new();
        if let Ok(val) = HeaderValue::from_str(&hex_sig) {
            hub_hdrs.insert("x-hub-signature-256", val);
        }
        assert!(!verify_forgejo_webhook_signature(
            &hub_hdrs,
            body,
            Some(secret)
        ));
        if let Ok(val) = HeaderValue::from_str(&format!("sha256={hex_sig}")) {
            hub_hdrs.insert("x-hub-signature-256", val);
        }
        assert!(verify_forgejo_webhook_signature(
            &hub_hdrs,
            body,
            Some(secret)
        ));
    }
}

/// `LiveGitHubClient` against a GitHub of the test's own, on a local port: what it asks
/// (method, path, query, headers) and what it makes of the answers.
#[cfg(test)]
mod live_client_tests {
    use super::*;
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use axum::extract::{Path, Query, State};
    use axum::routing::{get, post};
    use axum::Router;
    use parking_lot::Mutex;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// One request the mock GitHub was sent.
    #[derive(Debug, Clone)]
    struct Seen {
        route: String,
        query: String,
        authorization: String,
        api_version: String,
    }

    /// A GitHub with `repositories` repositories and `installations` installations, which
    /// answers `failure.1` on page `failure.0` of either list, and refuses tokens for the
    /// installation `"gone"`.
    #[derive(Clone)]
    struct MockGitHub {
        seen: Arc<Mutex<Vec<Seen>>>,
        repositories: usize,
        installations: usize,
        failure: Option<(usize, u16)>,
    }

    fn header(headers: &HeaderMap, name: &str) -> String {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string()
    }

    impl MockGitHub {
        fn new(repositories: usize, installations: usize, failure: Option<(usize, u16)>) -> Self {
            Self {
                seen: Arc::new(Mutex::new(Vec::new())),
                repositories,
                installations,
                failure,
            }
        }

        fn record(&self, route: String, query: &HashMap<String, String>, headers: &HeaderMap) {
            let mut pairs: Vec<String> = Vec::new();
            for key in ["per_page", "page"] {
                if let Some(value) = query.get(key) {
                    pairs.push(format!("{key}={value}"));
                }
            }
            self.seen.lock().push(Seen {
                route,
                query: pairs.join("&"),
                authorization: header(headers, "authorization"),
                api_version: header(headers, "x-github-api-version"),
            });
        }

        fn seen(&self) -> Vec<Seen> {
            self.seen.lock().clone()
        }

        /// The page `query` asks for of `total` items made by `item`, or the failure.
        fn page(
            &self,
            query: &HashMap<String, String>,
            total: usize,
            field: &str,
            item: impl Fn(usize) -> Value,
        ) -> Response {
            let page: usize = query.get("page").and_then(|p| p.parse().ok()).unwrap_or(1);
            let per_page: usize = query
                .get("per_page")
                .and_then(|p| p.parse().ok())
                .unwrap_or(30);
            if let Some((failing_page, status)) = self.failure {
                if failing_page == page {
                    let status =
                        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                    return (status, Json(json!({ "message": "Server Error" }))).into_response();
                }
            }
            let start = (page.saturating_sub(1)) * per_page;
            let end = (start + per_page).min(total);
            let items: Vec<Value> = (start..end).map(|n| item(n + 1)).collect();
            Json(json!({ "total_count": total, field: items })).into_response()
        }

        async fn serve(&self) -> Result<String, Box<dyn std::error::Error>> {
            async fn token(
                State(mock): State<MockGitHub>,
                Path(installation_id): Path<String>,
                Query(query): Query<HashMap<String, String>>,
                headers: HeaderMap,
            ) -> Response {
                mock.record(
                    format!("POST /app/installations/{installation_id}/access_tokens"),
                    &query,
                    &headers,
                );
                if installation_id == "gone" {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "message": "Not Found" })),
                    )
                        .into_response();
                }
                Json(json!({ "token": format!("installation-token-{installation_id}") }))
                    .into_response()
            }
            async fn repositories(
                State(mock): State<MockGitHub>,
                Query(query): Query<HashMap<String, String>>,
                headers: HeaderMap,
            ) -> Response {
                mock.record(
                    "GET /installation/repositories".to_string(),
                    &query,
                    &headers,
                );
                mock.page(&query, mock.repositories, "repositories", |n| {
                    json!({
                        "id": n,
                        "full_name": format!("acme/repo-{n}"),
                        "default_branch": "trunk",
                        "html_url": format!("https://github.com/acme/repo-{n}"),
                    })
                })
            }
            async fn oauth_token(
                State(mock): State<MockGitHub>,
                Query(query): Query<HashMap<String, String>>,
                headers: HeaderMap,
            ) -> Response {
                mock.record(
                    "POST /login/oauth/access_token".to_string(),
                    &query,
                    &headers,
                );
                Json(json!({ "access_token": "user-token" })).into_response()
            }
            async fn installations(
                State(mock): State<MockGitHub>,
                Query(query): Query<HashMap<String, String>>,
                headers: HeaderMap,
            ) -> Response {
                mock.record("GET /user/installations".to_string(), &query, &headers);
                mock.page(&query, mock.installations, "installations", |n| {
                    json!({
                        "id": 5000 + n,
                        "account": { "login": format!("org-{n}"), "type": "Organization" },
                    })
                })
            }

            let router = Router::new()
                .route(
                    "/app/installations/{installation_id}/access_tokens",
                    post(token),
                )
                .route("/installation/repositories", get(repositories))
                .route("/login/oauth/access_token", post(oauth_token))
                .route("/user/installations", get(installations))
                .with_state(self.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let address = listener.local_addr()?;
            tokio::spawn(async move {
                let _ = axum::serve(listener, router).await;
            });
            Ok(format!("http://{address}"))
        }
    }

    /// A client of a GitHub App with a freshly made RSA key, asking the mock at `base`.
    fn client_of(base: &str) -> Result<LiveGitHubClient, Box<dyn std::error::Error>> {
        let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
            .map_err(|_| "could not make an RSA key")?;
        let der: Pkcs8V1Der<'static> = key.as_der().map_err(|_| "could not encode the key")?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            BASE64_STD.encode(der.as_ref())
        );
        Ok(LiveGitHubClient::new(GitHubAppConfig {
            app_id: Some("10001".to_string()),
            app_name: Some("OneUptime".to_string()),
            client_id: Some("client-id".to_string()),
            client_secret: Some("client-secret".to_string()),
            private_key: Some(pem),
        })
        .with_api_base(base, base))
    }

    #[tokio::test]
    async fn every_page_of_an_installations_repositories_is_read_until_a_short_page() -> TestResult
    {
        let mock = MockGitHub::new(250, 0, None);
        let base = mock.serve().await?;
        let client = client_of(&base)?;

        let repos = client.list_installation_repositories("4242").await?;

        assert_eq!(repos.len(), 250);
        assert_eq!(repos[0].full_name, "acme/repo-1");
        assert_eq!(repos[249].full_name, "acme/repo-250");
        assert_eq!(repos[249].default_branch, "trunk");
        let seen = mock.seen();
        assert_eq!(seen[0].route, "POST /app/installations/4242/access_tokens");
        // The token is asked for with the App's JWT: header.payload.signature.
        assert_eq!(
            seen[0]
                .authorization
                .trim_start_matches("Bearer ")
                .matches('.')
                .count(),
            2
        );
        let pages: Vec<&Seen> = seen
            .iter()
            .filter(|s| s.route == "GET /installation/repositories")
            .collect();
        let queries: Vec<&str> = pages.iter().map(|s| s.query.as_str()).collect();
        assert_eq!(
            queries,
            vec![
                "per_page=100&page=1",
                "per_page=100&page=2",
                "per_page=100&page=3"
            ]
        );
        for page in pages {
            assert_eq!(page.authorization, "Bearer installation-token-4242");
            assert_eq!(page.api_version, GITHUB_API_VERSION);
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_full_last_page_is_followed_by_one_more_ask() -> TestResult {
        let mock = MockGitHub::new(100, 0, None);
        let base = mock.serve().await?;
        let repos = client_of(&base)?
            .list_installation_repositories("4242")
            .await?;
        assert_eq!(repos.len(), 100);
        let asks = mock
            .seen()
            .iter()
            .filter(|s| s.route == "GET /installation/repositories")
            .count();
        assert_eq!(asks, 2, "page 2 comes back empty and ends the list");
        Ok(())
    }

    #[tokio::test]
    async fn an_error_on_any_page_fails_the_list_instead_of_answering_part_of_it() -> TestResult {
        for status in [401_u16, 403, 502] {
            let mock = MockGitHub::new(250, 0, Some((2, status)));
            let base = mock.serve().await?;
            let result = client_of(&base)?
                .list_installation_repositories("4242")
                .await;
            let Err(DomainError::BadData(message)) = result else {
                return Err(format!("HTTP {status} on page 2 must fail, got {result:?}").into());
            };
            assert!(
                message.contains(&format!("HTTP {status} on page 2")),
                "{message}"
            );
            assert!(message.contains("installation 4242"), "{message}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_refused_installation_token_fails_the_list() -> TestResult {
        let mock = MockGitHub::new(5, 0, None);
        let base = mock.serve().await?;
        let result = client_of(&base)?
            .list_installation_repositories("gone")
            .await;
        let Err(DomainError::BadData(message)) = result else {
            return Err(format!("a refused token must fail, got {result:?}").into());
        };
        assert!(message.contains("HTTP 404"), "{message}");
        assert!(
            !mock
                .seen()
                .iter()
                .any(|s| s.route == "GET /installation/repositories"),
            "no list is asked for without a token"
        );
        Ok(())
    }

    #[tokio::test]
    async fn every_page_of_a_persons_installations_is_read_and_an_error_says_so() -> TestResult {
        let mock = MockGitHub::new(0, 120, None);
        let base = mock.serve().await?;
        let installations = client_of(&base)?
            .list_installations_for_oauth_code("oauth-code")
            .await?;
        assert_eq!(installations.len(), 120);
        assert_eq!(installations[119].installation_id, "5120");
        assert_eq!(installations[119].account_login, "org-120");
        let seen = mock.seen();
        let pages: Vec<&Seen> = seen
            .iter()
            .filter(|s| s.route == "GET /user/installations")
            .collect();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[1].query, "per_page=100&page=2");
        assert_eq!(pages[1].authorization, "Bearer user-token");
        assert_eq!(pages[1].api_version, GITHUB_API_VERSION);

        let failing = MockGitHub::new(0, 120, Some((2, 500)));
        let base = failing.serve().await?;
        let result = client_of(&base)?
            .list_installations_for_oauth_code("oauth-code")
            .await;
        assert!(
            matches!(
                &result,
                Err(DomainError::BadData(message)) if message == GITHUB_INSTALLATIONS_UNREADABLE_MESSAGE
            ),
            "{result:?}"
        );
        // Whether a person administers an installation is never answered from a part.
        let verified = client_of(&base)?
            .verify_user_controls_installation("oauth-code", "5001")
            .await;
        assert!(verified.is_err(), "{verified:?}");
        Ok(())
    }
}
