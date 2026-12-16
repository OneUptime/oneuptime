//! GitHub App OAuth flow with browser-bound `httpOnly` cookie state (`#13945`),
//! `LiveGitHubClient`, installation/repository lifecycle webhooks (`#14164`),
//! pure `GitHubCommandParser`, and interactive `GitHubWebhookHandler` (`#14164`, `#13889`).

use crate::files_settings::{
    assert_may_finish_github_connect_for_ids, assert_may_start_github_connect, PLAN_UNKNOWN_MESSAGE,
};
use crate::state::{
    CoreDomainState, GitHubAppConfig, GitHubClient, GitHubConnectStateRecord,
    GitHubInstallationRepository, GitHubPullRequestTrackUpdate, GitHubUserInstallation,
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
use ou_auth::HttpProtocol;
use ou_crypto::timing_safe_equal;
use ou_db_ch::{
    build_deployment_status_change_entry, build_release_change_entry,
    parse_github_deployment_status, parse_github_release, write_change_event_to_clickhouse,
    GitHubChangeRepository, DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::time::Duration;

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
const DEPLOYMENT_STATUS_DEDUPE_PREFIX: &str = "github-deployment-status-event-";
const RELEASE_DEDUPE_PREFIX: &str = "github-release-event-";
const DELIVERY_DEDUPE_TTL_SECS: u64 = 6 * 60 * 60;

/// Default issue label triggering the agent when `CodeRepository.gitHubTriggerLabel` is unset.
pub const DEFAULT_GITHUB_TRIGGER_LABEL: &str = "oneuptime";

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

/// Slugifies a GitHub App display name the way GitHub builds `/apps/<slug>`.
pub fn slugify_github_app_name(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_string()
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

    let slug = slugify_github_app_name(app_name);
    let slug = if slug.is_empty() { app_name } else { &slug };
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

/// Connects an installation to `project_id` and best-effort imports its repositories.
async fn connect_installation(
    state: &CoreDomainState,
    project_id: &str,
    installation_id: &str,
) -> Result<(), DomainError> {
    state
        .store
        .bind_project_github_installation(project_id, installation_id)
        .await?;
    if let Ok(repos) = state
        .github_client
        .list_installation_repositories(installation_id)
        .await
    {
        let _ = state
            .store
            .import_github_repositories_for_project(project_id, installation_id, &repos)
            .await;
    }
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
// Pure GitHubCommandParser (ported from GitHubCommandParser.ts)
// ============================================================================

/// Surface on which a GitHub mention appeared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitHubCommandSurface {
    /// GitHub Issue.
    Issue,
    /// GitHub Pull Request.
    PullRequest,
}

/// Command verb parsed from a GitHub mention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitHubCommandType {
    /// Implement a feature / fix an issue.
    Implement,
    /// Revise an existing pull request.
    Revise,
    /// Review a pull request.
    Review,
    /// Explain code / PR / issue.
    Explain,
    /// Show help / usage message.
    Help,
}

impl GitHubCommandType {
    /// Wire/database label string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Implement => "Implement",
            Self::Revise => "Revise",
            Self::Review => "Review",
            Self::Explain => "Explain",
            Self::Help => "Help",
        }
    }
}

/// Parsed command directed at the OneUptime GitHub App.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedGitHubCommand {
    /// Command type.
    pub command_type: GitHubCommandType,
    /// Free-text instruction following the mention (and verb, if any).
    pub instruction: String,
}

/// Removes fenced code blocks, markdown blockquotes, and blanks inline code
/// spans while keeping `original` and `searchable` index-aligned.
fn strip_non_command_regions(body: &str) -> (String, String) {
    let mut orig_lines: Vec<String> = Vec::new();
    let mut search_lines: Vec<String> = Vec::new();
    let mut open_fence: Option<(char, usize)> = None;

    for line in body.split('\n') {
        let trimmed_start = line.trim_start_matches([' ', '\t']);
        let fence = if trimmed_start.starts_with("```") {
            let count = trimmed_start.chars().take_while(|c| *c == '`').count();
            Some(('`', count))
        } else if trimmed_start.starts_with("~~~") {
            let count = trimmed_start.chars().take_while(|c| *c == '~').count();
            Some(('~', count))
        } else {
            None
        };

        if let Some((f_char, f_len)) = open_fence {
            if let Some((c, len)) = fence {
                if c == f_char && len >= f_len {
                    open_fence = None;
                }
            }
            continue;
        }
        if let Some(f) = fence {
            open_fence = Some(f);
            continue;
        }
        if trimmed_start.starts_with('>') {
            continue;
        }

        let blanked = blank_inline_code(line);
        orig_lines.push(line.to_string());
        search_lines.push(blanked);
    }

    (orig_lines.join("\n"), search_lines.join("\n"))
}

/// Replaces inline `` `...` `` spans with spaces of equal UTF-8 byte length.
fn blank_inline_code(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            let mut ticks = 0usize;
            while i < bytes.len() && bytes[i] == b'`' {
                ticks += 1;
                i += 1;
            }
            // Find matching closing run of exact length `ticks`.
            let mut j = i;
            let mut closed_end = None;
            while j < bytes.len() {
                if bytes[j] == b'`' {
                    let run_start = j;
                    let mut run = 0usize;
                    while j < bytes.len() && bytes[j] == b'`' {
                        run += 1;
                        j += 1;
                    }
                    if run == ticks {
                        closed_end = Some(j);
                        break;
                    }
                    if run_start == j {
                        j += 1;
                    }
                } else {
                    j += 1;
                }
            }
            if let Some(end) = closed_end {
                for b in &mut out[start..end] {
                    *b = b' ';
                }
                i = end;
            }
        } else {
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_mention_boundary(b: u8) -> bool {
    !(b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Parses a GitHub comment for a whole-word `@<app_slug>` mention.
pub fn parse_github_command(
    body: &str,
    app_slug: &str,
    surface: GitHubCommandSurface,
) -> Option<ParsedGitHubCommand> {
    let slug = app_slug.trim().to_ascii_lowercase();
    if slug.is_empty() || body.trim().is_empty() {
        return None;
    }

    let (original, searchable) = strip_non_command_regions(body);
    let search_lower = searchable.to_ascii_lowercase();
    let needle = format!("@{slug}");

    let mut offset = 0usize;
    let mut found_end = None;
    while let Some(pos) = search_lower[offset..].find(&needle) {
        let abs = offset + pos;
        let end = abs + needle.len();
        let before_ok = abs == 0 || is_mention_boundary(search_lower.as_bytes()[abs - 1]);
        let after_ok =
            end == search_lower.len() || is_mention_boundary(search_lower.as_bytes()[end]);
        if before_ok && after_ok {
            found_end = Some(end);
            break;
        }
        offset = abs + 1;
    }

    let after_mention = original.get(found_end?..)?;
    let trimmed = after_mention
        .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ':' | ',' | '-'))
        .trim();

    if !trimmed.chars().any(char::is_alphanumeric) {
        return Some(ParsedGitHubCommand {
            command_type: GitHubCommandType::Help,
            instruction: String::new(),
        });
    }

    let lower = trimmed.to_ascii_lowercase();
    let verbs: &[(&str, GitHubCommandType)] = &[
        ("help", GitHubCommandType::Help),
        ("review", GitHubCommandType::Review),
        ("explain", GitHubCommandType::Explain),
        ("revise", GitHubCommandType::Revise),
        ("update", GitHubCommandType::Revise),
        ("fix", GitHubCommandType::Implement),
        ("implement", GitHubCommandType::Implement),
    ];

    for (verb, cmd) in verbs {
        if let Some(rest_lower) = lower.strip_prefix(verb) {
            let boundary = rest_lower
                .chars()
                .next()
                .is_none_or(|c| c.is_whitespace() || matches!(c, ':' | ',' | '.' | '!' | '?'));
            if boundary {
                let rest = trimmed
                    .get(verb.len()..)
                    .unwrap_or_default()
                    .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ':' | ','))
                    .trim()
                    .to_string();
                return Some(ParsedGitHubCommand {
                    command_type: *cmd,
                    instruction: rest,
                });
            }
        }
    }

    let default_cmd = match surface {
        GitHubCommandSurface::PullRequest => GitHubCommandType::Revise,
        GitHubCommandSurface::Issue => GitHubCommandType::Implement,
    };
    Some(ParsedGitHubCommand {
        command_type: default_cmd,
        instruction: trimmed.to_string(),
    })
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
    fn not_handled(outcome: impl Into<String>) -> Self {
        Self {
            handled: false,
            outcome: outcome.into(),
            ai_run_id: None,
        }
    }

    fn handled(outcome: impl Into<String>, ai_run_id: Option<String>) -> Self {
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
        state
            .github_client
            .list_installation_repositories(installation_id)
            .await
            .unwrap_or_default()
    };
    if repos.is_empty() {
        return;
    }
    for project_id in project_ids {
        let _ = state
            .store
            .import_github_repositories_for_project(&project_id, installation_id, &repos)
            .await;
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

fn sender_is_bot(payload: &Value) -> bool {
    let Some(sender) = payload.get("sender") else {
        return false;
    };
    let is_bot_type = sender
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| t.eq_ignore_ascii_case("Bot"));
    let is_bot_login = sender
        .get("login")
        .and_then(Value::as_str)
        .is_some_and(|l| l.to_ascii_lowercase().ends_with("[bot]"));
    is_bot_type || is_bot_login
}

fn app_slug_for(state: &CoreDomainState) -> Option<String> {
    state
        .github_app
        .app_name
        .as_deref()
        .map(slugify_github_app_name)
        .filter(|s| !s.is_empty())
}

/// Interactive decision tree matching Node's `GitHubWebhookHandler.handleEvent`.
/// Never throws: internal failures release the delivery fence and return `{ handled: false, outcome: "error" }`.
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

    let result = match event {
        "issue_comment" | "pull_request_review_comment" | "pull_request_review" => {
            handle_mention_event(state, payload).await
        }
        "issues" => handle_issues_event(state, payload).await,
        "pull_request" => handle_pull_request_event(state, payload).await,
        "check_suite" => handle_check_suite_event(state, payload).await,
        "check_run" => Ok(GitHubWebhookHandlingResult::not_handled(
            "check-run-not-actionable",
        )),
        "workflow_run" => Ok(GitHubWebhookHandlingResult::not_handled(
            "workflow-run-not-actionable",
        )),
        "deployment_status" => handle_deployment_status_event(state, delivery_id, payload).await,
        "release" => handle_release_event(state, delivery_id, payload).await,
        _ => Ok(GitHubWebhookHandlingResult::not_handled(
            "event-not-interactive",
        )),
    };

    match result {
        Ok(res) => res,
        Err(_) => {
            if let Some(did) = delivery_id.filter(|d| !d.trim().is_empty()) {
                release_dedupe_key(state, DELIVERY_DEDUPE_PREFIX, did).await;
            }
            GitHubWebhookHandlingResult::not_handled("error")
        }
    }
}

async fn handle_mention_event(
    state: &CoreDomainState,
    payload: &Value,
) -> Result<GitHubWebhookHandlingResult, DomainError> {
    let action = payload
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !matches!(action, "created" | "edited" | "submitted") {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "action-not-actionable",
        ));
    }
    let container = payload.get("comment").or_else(|| payload.get("review"));
    let Some(body) = container
        .and_then(|c| c.get("body"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return Ok(GitHubWebhookHandlingResult::not_handled("no-comment-body"));
    };

    let issue = payload.get("issue");
    let pr = payload.get("pull_request");
    let is_pr = pr.is_some() || issue.and_then(|i| i.get("pull_request")).is_some();
    let surface = if is_pr {
        GitHubCommandSurface::PullRequest
    } else {
        GitHubCommandSurface::Issue
    };
    let Some(conv_num) = issue
        .or(pr)
        .and_then(|obj| obj.get("number"))
        .and_then(Value::as_u64)
    else {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "no-conversation-number",
        ));
    };

    let Some(app_slug) = app_slug_for(state) else {
        return Ok(GitHubWebhookHandlingResult::not_handled("no-app-slug"));
    };
    let Some(cmd) = parse_github_command(body, &app_slug, surface) else {
        return Ok(GitHubWebhookHandlingResult::not_handled("no-mention"));
    };

    if action == "edited" {
        let before = payload
            .get("changes")
            .and_then(|c| c.get("body"))
            .and_then(|b| b.get("from"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        if parse_github_command(before, &app_slug, surface).is_some() {
            return Ok(GitHubWebhookHandlingResult::not_handled(
                "already-mentioned-before-edit",
            ));
        }
    }

    if sender_is_bot(payload) {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "unresolvable-context",
        ));
    }

    let (Some((org, repo)), Some(installation_id), Some(sender_login)) = (
        extract_repo(payload),
        extract_installation_id(payload),
        payload
            .get("sender")
            .and_then(|s| s.get("login"))
            .and_then(Value::as_str),
    ) else {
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
            "unresolvable-context",
        ));
    };

    let can_write = state
        .github_client
        .check_collaborator_write_permission(&installation_id, &org, &repo, sender_login)
        .await
        .unwrap_or(false);
    if !can_write {
        if let Some(comment_id) = container.and_then(|c| c.get("id")).and_then(Value::as_u64) {
            let _ = state
                .github_client
                .add_comment_reaction(&installation_id, &org, &repo, comment_id, "confused")
                .await;
        }
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "unresolvable-context",
        ));
    }

    if !code_repo.is_github_commands_enabled {
        let _ = state
            .github_client
            .create_issue_comment(
                &installation_id,
                &org,
                &repo,
                conv_num,
                "GitHub commands are switched off for this repository in OneUptime.",
            )
            .await;
        return Ok(GitHubWebhookHandlingResult::handled(
            "commands-disabled",
            None,
        ));
    }

    if cmd.command_type == GitHubCommandType::Help {
        let _ = state
            .github_client
            .create_issue_comment(
                &installation_id,
                &org,
                &repo,
                conv_num,
                &format!("Mention `@{app_slug}` with `fix`, `implement`, `revise`, `review`, or `explain`."),
            )
            .await;
        return Ok(GitHubWebhookHandlingResult::handled("help-replied", None));
    }

    let surface_name = match surface {
        GitHubCommandSurface::Issue => "Issue",
        GitHubCommandSurface::PullRequest => "PullRequest",
    };
    let run_id = state
        .store
        .enqueue_github_ai_run(
            &code_repo.project_id,
            &code_repo.id,
            cmd.command_type.as_str(),
            surface_name,
            conv_num,
            &cmd.instruction,
        )
        .await?;
    Ok(GitHubWebhookHandlingResult::handled(
        "run-started",
        Some(run_id),
    ))
}

async fn handle_issues_event(
    state: &CoreDomainState,
    payload: &Value,
) -> Result<GitHubWebhookHandlingResult, DomainError> {
    let action = payload
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(issue) = payload.get("issue") else {
        return Ok(GitHubWebhookHandlingResult::not_handled("no-issue-number"));
    };
    let Some(issue_num) = issue.get("number").and_then(Value::as_u64) else {
        return Ok(GitHubWebhookHandlingResult::not_handled("no-issue-number"));
    };
    if issue.get("pull_request").is_some() {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "issue-is-pull-request",
        ));
    }
    if action != "assigned" && action != "labeled" {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "action-not-actionable",
        ));
    }
    if action == "assigned" {
        let assignee = payload
            .get("assignee")
            .and_then(|a| a.get("login"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Some(app_slug) = app_slug_for(state) else {
            return Ok(GitHubWebhookHandlingResult::not_handled(
                "assignee-is-not-this-app",
            ));
        };
        if !assignee.eq_ignore_ascii_case(&format!("{app_slug}[bot]")) {
            return Ok(GitHubWebhookHandlingResult::not_handled(
                "assignee-is-not-this-app",
            ));
        }
    }
    if sender_is_bot(payload) {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "unresolvable-context",
        ));
    }
    let (Some((org, repo)), Some(installation_id), Some(sender_login)) = (
        extract_repo(payload),
        extract_installation_id(payload),
        payload
            .get("sender")
            .and_then(|s| s.get("login"))
            .and_then(Value::as_str),
    ) else {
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
            "unresolvable-context",
        ));
    };
    let can_write = state
        .github_client
        .check_collaborator_write_permission(&installation_id, &org, &repo, sender_login)
        .await
        .unwrap_or(false);
    if !can_write {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "unresolvable-context",
        ));
    }

    if action == "labeled" {
        let trigger_label = code_repo
            .git_hub_trigger_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_GITHUB_TRIGGER_LABEL);
        let added_label = payload
            .get("label")
            .and_then(|l| l.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if !added_label.eq_ignore_ascii_case(trigger_label) {
            return Ok(GitHubWebhookHandlingResult::not_handled(
                "label-is-not-the-trigger-label",
            ));
        }
    }

    if !code_repo.is_github_commands_enabled {
        let _ = state
            .github_client
            .create_issue_comment(
                &installation_id,
                &org,
                &repo,
                issue_num,
                "GitHub commands are switched off for this repository in OneUptime.",
            )
            .await;
        return Ok(GitHubWebhookHandlingResult::handled(
            "commands-disabled",
            None,
        ));
    }

    let run_id = state
        .store
        .enqueue_github_ai_run(
            &code_repo.project_id,
            &code_repo.id,
            GitHubCommandType::Implement.as_str(),
            "Issue",
            issue_num,
            "",
        )
        .await?;
    Ok(GitHubWebhookHandlingResult::handled(
        "run-started",
        Some(run_id),
    ))
}

async fn handle_pull_request_event(
    state: &CoreDomainState,
    payload: &Value,
) -> Result<GitHubWebhookHandlingResult, DomainError> {
    let action = payload
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let pr = payload.get("pull_request");
    let pr_number = pr.and_then(|p| p.get("number")).and_then(Value::as_u64);

    if action == "review_requested" {
        let Some(pr_num) = pr_number else {
            return Ok(GitHubWebhookHandlingResult::not_handled(
                "no-pull-request-number",
            ));
        };
        let requested = payload
            .get("requested_reviewer")
            .and_then(|r| r.get("login"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Some(app_slug) = app_slug_for(state) else {
            return Ok(GitHubWebhookHandlingResult::not_handled(
                "reviewer-is-not-this-app",
            ));
        };
        if !requested.eq_ignore_ascii_case(&format!("{app_slug}[bot]")) {
            return Ok(GitHubWebhookHandlingResult::not_handled(
                "reviewer-is-not-this-app",
            ));
        }
        let (Some((org, repo)), Some(installation_id), Some(sender_login)) = (
            extract_repo(payload),
            extract_installation_id(payload),
            payload
                .get("sender")
                .and_then(|s| s.get("login"))
                .and_then(Value::as_str),
        ) else {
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
                "unresolvable-context",
            ));
        };
        let can_write = state
            .github_client
            .check_collaborator_write_permission(&installation_id, &org, &repo, sender_login)
            .await
            .unwrap_or(false);
        if !can_write {
            return Ok(GitHubWebhookHandlingResult::not_handled(
                "unresolvable-context",
            ));
        }
        if !code_repo.is_github_commands_enabled {
            let _ = state
                .github_client
                .create_issue_comment(
                    &installation_id,
                    &org,
                    &repo,
                    pr_num,
                    "GitHub commands are switched off for this repository in OneUptime.",
                )
                .await;
            return Ok(GitHubWebhookHandlingResult::handled(
                "commands-disabled",
                None,
            ));
        }
        let run_id = state
            .store
            .enqueue_github_ai_run(
                &code_repo.project_id,
                &code_repo.id,
                GitHubCommandType::Review.as_str(),
                "PullRequest",
                pr_num,
                "",
            )
            .await?;
        return Ok(GitHubWebhookHandlingResult::handled(
            "run-started",
            Some(run_id),
        ));
    }

    if action != "closed" && action != "synchronize" {
        return Ok(GitHubWebhookHandlingResult::not_handled("not-tracked"));
    }

    let (Some((org, repo)), Some(installation_id), Some(pr_num)) = (
        extract_repo(payload),
        extract_installation_id(payload),
        pr_number,
    ) else {
        return Ok(GitHubWebhookHandlingResult::not_handled("not-tracked"));
    };
    let pr_num_i32 = i32::try_from(pr_num).unwrap_or(0);

    let update = if action == "synchronize" {
        GitHubPullRequestTrackUpdate {
            state: "Synchronize".to_string(),
            merge_commit_sha: None,
            merged_at: None,
        }
    } else {
        let merged = pr
            .and_then(|p| p.get("merged"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let merge_commit_sha = pr
            .and_then(|p| p.get("merge_commit_sha"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let merged_at = pr
            .and_then(|p| p.get("merged_at"))
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        GitHubPullRequestTrackUpdate {
            state: if merged { "Merged" } else { "Closed" }.to_string(),
            merge_commit_sha,
            merged_at,
        }
    };

    let updated = state
        .store
        .update_open_fix_pull_requests(&installation_id, &org, &repo, pr_num_i32, update)
        .await?;
    if updated == 0 {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "no-fix-pull-request",
        ));
    }
    let outcome = if action == "synchronize" {
        "fix-pull-request-due-for-read"
    } else {
        "fix-pull-request-closed"
    };
    Ok(GitHubWebhookHandlingResult::handled(outcome, None))
}

async fn handle_check_suite_event(
    state: &CoreDomainState,
    payload: &Value,
) -> Result<GitHubWebhookHandlingResult, DomainError> {
    let action = payload
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if action != "completed" {
        return Ok(GitHubWebhookHandlingResult::not_handled("not-tracked"));
    }
    let (Some((org, repo)), Some(installation_id)) =
        (extract_repo(payload), extract_installation_id(payload))
    else {
        return Ok(GitHubWebhookHandlingResult::not_handled("not-tracked"));
    };
    let prs = payload
        .get("check_suite")
        .and_then(|cs| cs.get("pull_requests"))
        .and_then(Value::as_array);
    let mut total_updated = 0u64;
    if let Some(prs) = prs {
        for pr in prs {
            if let Some(num) = pr.get("number").and_then(Value::as_u64) {
                let n = i32::try_from(num).unwrap_or(0);
                total_updated += state
                    .store
                    .update_open_fix_pull_requests(
                        &installation_id,
                        &org,
                        &repo,
                        n,
                        GitHubPullRequestTrackUpdate {
                            state: "Synchronize".to_string(),
                            merge_commit_sha: None,
                            merged_at: None,
                        },
                    )
                    .await?;
            }
        }
    }
    if total_updated == 0 {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "no-fix-pull-request",
        ));
    }
    Ok(GitHubWebhookHandlingResult::handled(
        "fix-pull-request-due-for-read",
        None,
    ))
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
// LiveGitHubClient (RS256 App JWT via aws-lc-rs + GitHub REST API)
// ============================================================================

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

    fn http_client(&self) -> Result<&reqwest::Client, DomainError> {
        self.http
            .as_ref()
            .map_err(|e| DomainError::Internal(e.clone()))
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
            .send()
            .await
            .map_err(|e| DomainError::Internal(format!("GitHub token request failed: {e}")))?;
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
        let url = format!("{}/user/installations?per_page=100", self.api_base);
        let resp = self
            .http_client()?
            .get(&url)
            .bearer_auth(&access_token)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| {
                DomainError::Internal(format!("GitHub installations lookup failed: {e}"))
            })?;
        let body: Value = resp.json().await.map_err(|e| {
            DomainError::Internal(format!("GitHub installations decode failed: {e}"))
        })?;
        let Some(items) = body.get("installations").and_then(Value::as_array) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for inst in items {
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
        let url = format!("{}/installation/repositories?per_page=100", self.api_base);
        let resp = self
            .http_client()?
            .get(&url)
            .bearer_auth(&token)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| DomainError::Internal(format!("GitHub repo list failed: {e}")))?;
        let body: Value = resp
            .json()
            .await
            .map_err(|e| DomainError::Internal(format!("GitHub repo list decode failed: {e}")))?;
        let repos = body
            .get("repositories")
            .and_then(Value::as_array)
            .map(|arr| extract_repos_from_payload_array(arr))
            .unwrap_or_default();
        Ok(repos)
    }

    async fn check_collaborator_write_permission(
        &self,
        installation_id: &str,
        owner: &str,
        repo: &str,
        username: &str,
    ) -> Result<bool, DomainError> {
        let token = self.mint_installation_token(installation_id).await?;
        let url = format!(
            "{}/repos/{}/{}/collaborators/{}/permission",
            self.api_base,
            encode_uri_component(owner),
            encode_uri_component(repo),
            encode_uri_component(username)
        );
        let resp = self
            .http_client()?
            .get(&url)
            .bearer_auth(&token)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| DomainError::Internal(format!("GitHub permission lookup failed: {e}")))?;
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        let perm = body
            .get("permission")
            .and_then(Value::as_str)
            .unwrap_or_default();
        Ok(matches!(perm, "admin" | "maintain" | "write"))
    }

    async fn create_issue_comment(
        &self,
        installation_id: &str,
        owner: &str,
        repo: &str,
        issue_number: u64,
        body: &str,
    ) -> Result<(), DomainError> {
        let token = self.mint_installation_token(installation_id).await?;
        let url = format!(
            "{}/repos/{}/{}/issues/{issue_number}/comments",
            self.api_base,
            encode_uri_component(owner),
            encode_uri_component(repo),
        );
        let resp = self
            .http_client()?
            .post(&url)
            .bearer_auth(&token)
            .header("Accept", "application/vnd.github+json")
            .json(&json!({ "body": body }))
            .send()
            .await
            .map_err(|err| {
                DomainError::Internal(format!("GitHub comment request failed: {err}"))
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(DomainError::Internal(format!(
                "GitHub create_issue_comment failed with HTTP {status}: {text}"
            )));
        }
        Ok(())
    }

    async fn add_comment_reaction(
        &self,
        installation_id: &str,
        owner: &str,
        repo: &str,
        comment_id: u64,
        reaction: &str,
    ) -> Result<(), DomainError> {
        let token = self.mint_installation_token(installation_id).await?;
        let url = format!(
            "{}/repos/{}/{}/issues/comments/{comment_id}/reactions",
            self.api_base,
            encode_uri_component(owner),
            encode_uri_component(repo),
        );
        let resp = self
            .http_client()?
            .post(&url)
            .bearer_auth(&token)
            .header("Accept", "application/vnd.github+json")
            .json(&json!({ "content": reaction }))
            .send()
            .await
            .map_err(|err| {
                DomainError::Internal(format!("GitHub reaction request failed: {err}"))
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(DomainError::Internal(format!(
                "GitHub add_comment_reaction failed with HTTP {status}: {text}"
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_parser_ignores_quotes_fenced_blocks_and_inline_code_and_parses_verbs() {
        // Ignored inside blockquote, fenced code block (including nested), inline code, and partial words.
        assert_eq!(
            parse_github_command(
                "> @oneuptime fix this",
                "oneuptime",
                GitHubCommandSurface::Issue
            ),
            None
        );
        assert_eq!(
            parse_github_command(
                "````md\n```\n@oneuptime fix this\n```\n@oneuptime still inside\n````",
                "oneuptime",
                GitHubCommandSurface::Issue
            ),
            None
        );
        assert_eq!(
            parse_github_command(
                "Use `@oneuptime fix` to trigger it",
                "oneuptime",
                GitHubCommandSurface::Issue
            ),
            None
        );
        assert_eq!(
            parse_github_command(
                "Ask @oneuptime-staging or support@oneuptime.com",
                "oneuptime",
                GitHubCommandSurface::Issue
            ),
            None
        );

        // Explicit verb + preserved inline code in instruction!
        assert_eq!(
            parse_github_command(
                "@oneuptime revise this to use `Vec<u8>` instead",
                "oneuptime",
                GitHubCommandSurface::PullRequest
            ),
            Some(ParsedGitHubCommand {
                command_type: GitHubCommandType::Revise,
                instruction: "this to use `Vec<u8>` instead".to_string(),
            })
        );

        // Surface defaults for free-form mention.
        assert_eq!(
            parse_github_command(
                "@OneUptime the retry loop leaks handles",
                "oneuptime",
                GitHubCommandSurface::PullRequest
            ),
            Some(ParsedGitHubCommand {
                command_type: GitHubCommandType::Revise,
                instruction: "the retry loop leaks handles".to_string(),
            })
        );
        assert_eq!(
            parse_github_command(
                "@oneuptime add retries to the queue",
                "oneuptime",
                GitHubCommandSurface::Issue
            ),
            Some(ParsedGitHubCommand {
                command_type: GitHubCommandType::Implement,
                instruction: "add retries to the queue".to_string(),
            })
        );

        // Empty mention -> Help.
        assert_eq!(
            parse_github_command("@oneuptime", "oneuptime", GitHubCommandSurface::Issue),
            Some(ParsedGitHubCommand {
                command_type: GitHubCommandType::Help,
                instruction: String::new(),
            })
        );
    }

    #[test]
    fn oauth_token_generation_and_slugify_match_node() {
        let tok = generate_oauth_token();
        assert!(is_well_formed_token(&tok));
        assert!(!is_well_formed_token("short"));
        assert_eq!(slugify_github_app_name("OneUptime Test"), "oneuptime-test");
        assert_eq!(
            slugify_github_app_name("  OneUptime--Prod! "),
            "oneuptime-prod"
        );
    }
}
