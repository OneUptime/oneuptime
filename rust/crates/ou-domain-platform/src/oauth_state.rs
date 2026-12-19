//! `WorkspaceOAuthState` and `ConnectCallback` browser redirect helpers
//! shared by Mattermost (`/api/mattermost/auth/user`, #14172) and Video Call
//! OAuth (`Zoom`, `Google Meet`, `Microsoft Teams`, #14134), matching Node's
//! `WorkspaceOAuthState.ts` and `ConnectCallback.ts`.

use crate::request_transport::is_https_request;
use crate::state::{PlatformConfig, PlatformDomainState};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_base_api::extract_cookie_value;
use ou_cache::AtomicCacheBackend;
use ou_crypto::timing_safe_equal;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use std::time::Duration;
use url::Url;
use uuid::Uuid;

/// Browser-binding HttpOnly cookie name (`WorkspaceOAuthState.BROWSER_BINDING_COOKIE_NAME`).
pub const BROWSER_BINDING_COOKIE_NAME: &str = "oneuptime-workspace-oauth-binding";

/// Cache key prefix matching Node's `GlobalCache("workspace-oauth-state", hash)`.
pub const WORKSPACE_OAUTH_STATE_PREFIX: &str = "workspace-oauth-state-";

/// State and cookie lifetime in seconds (15 minutes).
pub const WORKSPACE_OAUTH_STATE_TTL_SECS: u64 = 15 * 60;

/// Dashboard fallback connect-return path (`CONNECT_RETURN_PATH`).
pub const CONNECT_RETURN_PATH: &str = "/connect-return";

/// Query parameter carrying the error code (`CONNECT_ERROR_QUERY_PARAM`).
pub const CONNECT_ERROR_QUERY_PARAM: &str = "error";

/// Query parameter carrying the provider (`CONNECT_PROVIDER_QUERY_PARAM`).
pub const CONNECT_PROVIDER_QUERY_PARAM: &str = "provider";

/// Query parameter carrying a provider notice (`CONNECT_NOTICE_QUERY_PARAM`).
pub const CONNECT_NOTICE_QUERY_PARAM: &str = "notice";

/// Query parameter carrying a connected video-call connection ID (`CONNECT_CONNECTED_QUERY_PARAM`).
pub const CONNECT_CONNECTED_QUERY_PARAM: &str = "connected";

/// Query parameter carrying the originating page (`CONNECT_START_PAGE_QUERY_PARAM`).
pub const CONNECT_START_PAGE_QUERY_PARAM: &str = "from";

/// Redirect-based connect flows matching Node's `WorkspaceOAuthFlow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceOAuthFlow {
    /// Connecting a project's Slack workspace (`GET /slack/install-url`).
    SlackInstall,
    /// Connecting a user's Slack account (`GET /slack/sign-in-url`).
    SlackUserSignIn,
    /// Connecting a project's Microsoft Teams tenant (`GET /microsoft-teams/admin-consent`).
    MicrosoftTeamsAdminConsent,
    /// The admin's sign-in after the consent screen, pinned to the tenant it named, whose ID
    /// token proves the tenant (`MicrosoftTeamsAdminConsentSignIn`).
    MicrosoftTeamsAdminConsentSignIn,
    /// Connecting a user's Microsoft Teams account (`GET /microsoft-teams/sign-in-url`).
    MicrosoftTeamsUserSignIn,
    /// Connecting a user's Matrix account (`GET /matrix/auth/user`).
    MatrixUserSignIn,
    /// Connecting a user's Mattermost account (`GET /mattermost/auth/user`).
    MattermostUserSignIn,
    /// One-click Connect of Zoom (`VideoCallOAuthAPI`).
    VideoCallZoomConnect,
    /// One-click Connect of Google Meet (`VideoCallOAuthAPI`).
    VideoCallGoogleMeetConnect,
    /// One-click Connect of Microsoft Teams Meetings (`VideoCallOAuthAPI`).
    VideoCallMicrosoftTeamsConnect,
}

/// Provider names matching Node's `ConnectProvider`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectProvider {
    /// `"slack"`
    Slack,
    /// `"microsoft-teams"`
    MicrosoftTeams,
    /// `"matrix"`
    Matrix,
    /// `"mattermost"`
    Mattermost,
    /// `"zoom"`
    Zoom,
    /// `"google-meet"`
    GoogleMeet,
    /// `"microsoft-teams-meetings"`
    MicrosoftTeamsMeetings,
}

impl ConnectProvider {
    /// Exact query-string value matching Node's `ConnectProvider`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Slack => "slack",
            Self::MicrosoftTeams => "microsoft-teams",
            Self::Matrix => "matrix",
            Self::Mattermost => "mattermost",
            Self::Zoom => "zoom",
            Self::GoogleMeet => "google-meet",
            Self::MicrosoftTeamsMeetings => "microsoft-teams-meetings",
        }
    }

    /// Whether this provider shares `/settings/video-calls` and carries `?provider=`.
    pub const fn is_video_call(self) -> bool {
        matches!(
            self,
            Self::Zoom | Self::GoogleMeet | Self::MicrosoftTeamsMeetings
        )
    }
}

/// Page a connect flow started from (`ConnectStartPage`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectStartPage {
    /// Project Settings (`"project-settings"`).
    #[default]
    #[serde(rename = "project-settings")]
    ProjectSettings,
    /// User Settings (`"user-settings"`).
    #[serde(rename = "user-settings")]
    UserSettings,
    /// Member Onboarding (`"member-onboarding"`).
    #[serde(rename = "member-onboarding")]
    MemberOnboarding,
}

impl ConnectStartPage {
    /// Parses `?from=` matching `ConnectCallbackUtil.readStartPage`.
    pub fn from_query(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("user-settings") => Self::UserSettings,
            Some("member-onboarding") => Self::MemberOnboarding,
            _ => Self::ProjectSettings,
        }
    }
}

/// Error codes returned on callback redirects (`ConnectCallbackError`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectCallbackError {
    /// Unknown, expired, already used, wrong flow, or wrong browser.
    LinkInvalid,
    /// Starter lost permission to connect.
    NoPermission,
    /// Starter is no longer a member of the project.
    NotAMember,
    /// Project plan does not include the feature.
    PlanRequired,
    /// User cancelled at provider (`?error=access_denied`).
    Cancelled,
    /// Server is missing provider app credentials.
    NotConfigured,
    /// Any other failure.
    CouldNotFinish,
    /// Project is no longer connected to the Mattermost team.
    MattermostNotConnected,
    /// Video call sign-in came back without meeting creation permission.
    VideoCallPermissionNotGranted,
    /// Microsoft Teams Meetings requires a work/school account.
    VideoCallWorkAccountRequired,
    /// Slack sign-in: the Slack account belongs to another workspace than the project's.
    SlackOtherWorkspace,
    /// Slack sign-in: the project is not connected to a Slack workspace yet.
    SlackNotInstalled,
    /// The Microsoft Teams sign-in was made in another organization than the project's, or
    /// than the one that consented.
    TeamsOtherTenant,
    /// The Microsoft 365 organization that consented has no teams.
    TeamsNoTeams,
}

impl ConnectCallbackError {
    /// Exact `?error=` code string matching Node's `ConnectCallbackError`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LinkInvalid => "link-invalid",
            Self::NoPermission => "no-permission",
            Self::NotAMember => "not-a-member",
            Self::PlanRequired => "plan-required",
            Self::Cancelled => "cancelled",
            Self::NotConfigured => "not-configured",
            Self::CouldNotFinish => "could-not-finish",
            Self::MattermostNotConnected => "mattermost-not-connected",
            Self::VideoCallPermissionNotGranted => "video-call-permission-not-granted",
            Self::VideoCallWorkAccountRequired => "video-call-work-account-required",
            Self::SlackOtherWorkspace => "slack-other-workspace",
            Self::SlackNotInstalled => "slack-not-installed",
            Self::TeamsOtherTenant => "teams-other-tenant",
            Self::TeamsNoTeams => "teams-no-teams",
        }
    }
}

/// Provider-originated notice (`ConnectProviderNotice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectProviderNotice {
    /// Zoom added from Zoom App Marketplace without a OneUptime state.
    ZoomAdded,
}

impl ConnectProviderNotice {
    /// Exact `?notice=` code string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZoomAdded => "zoom-added",
        }
    }
}

/// Server-side stored OAuth state record (`WorkspaceOAuthStateRecord`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceOAuthStateRecord {
    /// Flow that minted this state.
    pub flow: WorkspaceOAuthFlow,
    /// Project UUID.
    pub project_id: String,
    /// User UUID who started the flow.
    pub user_id: String,
    /// Page the flow started from.
    #[serde(default)]
    pub start_page: ConnectStartPage,
    /// SHA-256 hex digest of the browser-binding cookie value.
    pub browser_binding_hash: String,
    /// Expiry timestamp (Node writes ISO-8601 `expiresAt`).
    #[serde(default)]
    pub expires_at: Option<String>,
    /// Optional expiry timestamp in milliseconds (compatibility with `ou-domain-core`).
    #[serde(default)]
    pub expires_at_ms: Option<i64>,
    /// Optional Microsoft Entra tenant ID.
    #[serde(default)]
    pub tenant_id: Option<String>,
    /// Optional OIDC nonce.
    #[serde(default)]
    pub oidc_nonce: Option<String>,
    /// Flow-specific server-side payload (e.g. `mattermostUserId`, `connectionId`).
    #[serde(default)]
    pub payload: Option<Map<String, Value>>,
}

/// Newly minted state + Set-Cookie header value for browser binding.
#[derive(Debug, Clone)]
pub struct CreatedOAuthState {
    /// 43-char opaque base64url state token.
    pub state: String,
    /// Optional 43-char OIDC nonce.
    pub oidc_nonce: Option<String>,
    /// `Set-Cookie` header value binding the starting browser.
    pub set_cookie: String,
}

/// Generates a 32-byte cryptographically random base64url (43-char) token.
pub fn generate_oauth_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Checks `/^[A-Za-z0-9_-]{43}$/` matching `WorkspaceOAuthState.isWellFormedToken`.
pub fn is_well_formed_token(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// SHA-256 lowercase hex digest of a token.
pub fn sha256_hex(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

/// Cache key matching Node's `GlobalCache("workspace-oauth-state", sha256(state))`.
pub fn cache_key_for_state(state_token: &str) -> String {
    format!("{WORKSPACE_OAUTH_STATE_PREFIX}{}", sha256_hex(state_token))
}

/// Mints a new single-use, browser-bound `WorkspaceOAuthState` record in `cache`.
#[allow(clippy::too_many_arguments)]
pub async fn create_oauth_state(
    cache: &dyn AtomicCacheBackend,
    config: &PlatformConfig,
    req_headers: &HeaderMap,
    flow: WorkspaceOAuthFlow,
    project_id: &str,
    user_id: &str,
    start_page: ConnectStartPage,
    include_oidc_nonce: bool,
    payload: Option<Map<String, Value>>,
) -> Result<CreatedOAuthState, String> {
    mint_oauth_state(
        cache,
        config,
        req_headers,
        flow,
        project_id,
        user_id,
        start_page,
        include_oidc_nonce,
        payload,
        None,
    )
    .await
}

/// [`create_oauth_state`] of a flow pinned to the Microsoft Entra tenant `tenant_id`
/// (`WorkspaceOAuthState.create`'s `tenantId`): its callback exchanges the code there.
#[allow(clippy::too_many_arguments)]
pub async fn create_oauth_state_for_tenant(
    cache: &dyn AtomicCacheBackend,
    config: &PlatformConfig,
    req_headers: &HeaderMap,
    flow: WorkspaceOAuthFlow,
    project_id: &str,
    user_id: &str,
    start_page: ConnectStartPage,
    include_oidc_nonce: bool,
    tenant_id: Option<String>,
) -> Result<CreatedOAuthState, String> {
    mint_oauth_state(
        cache,
        config,
        req_headers,
        flow,
        project_id,
        user_id,
        start_page,
        include_oidc_nonce,
        None,
        tenant_id,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn mint_oauth_state(
    cache: &dyn AtomicCacheBackend,
    config: &PlatformConfig,
    req_headers: &HeaderMap,
    flow: WorkspaceOAuthFlow,
    project_id: &str,
    user_id: &str,
    start_page: ConnectStartPage,
    include_oidc_nonce: bool,
    payload: Option<Map<String, Value>>,
    tenant_id: Option<String>,
) -> Result<CreatedOAuthState, String> {
    let existing_binding = extract_cookie_value(req_headers, BROWSER_BINDING_COOKIE_NAME);
    let browser_binding = existing_binding
        .filter(|tok| is_well_formed_token(tok))
        .unwrap_or_else(generate_oauth_token);

    let secure = if is_https_request(req_headers, config) {
        "; Secure"
    } else {
        ""
    };
    let set_cookie = format!(
        "{BROWSER_BINDING_COOKIE_NAME}={browser_binding}; Max-Age={WORKSPACE_OAUTH_STATE_TTL_SECS}; Path=/; HttpOnly; SameSite=Lax{secure}"
    );

    let state = generate_oauth_token();
    let oidc_nonce = include_oidc_nonce.then(generate_oauth_token);
    let expires_at =
        config.now() + chrono::Duration::seconds(WORKSPACE_OAUTH_STATE_TTL_SECS as i64);

    let record = WorkspaceOAuthStateRecord {
        flow,
        project_id: project_id.to_string(),
        user_id: user_id.to_string(),
        start_page,
        browser_binding_hash: sha256_hex(&browser_binding),
        expires_at: Some(expires_at.to_rfc3339()),
        expires_at_ms: Some(expires_at.timestamp_millis()),
        tenant_id,
        oidc_nonce: oidc_nonce.clone(),
        payload,
    };

    let json = serde_json::to_string(&record)
        .map_err(|err| format!("Failed to serialize OAuth state: {err}"))?;
    let stored = cache
        .set_if_absent(
            &cache_key_for_state(&state),
            json,
            Duration::from_secs(WORKSPACE_OAUTH_STATE_TTL_SECS),
        )
        .await
        .map_err(|err| format!("Failed to persist OAuth state: {err}"))?;
    if !stored {
        return Err("Failed to persist unique OAuth state".to_string());
    }

    Ok(CreatedOAuthState {
        state,
        oidc_nonce,
        set_cookie,
    })
}

/// Atomically consumes a `WorkspaceOAuthState` record (single-use `take`), verifying:
/// - well-formed 43-char state token & browser-binding cookie,
/// - flow matches `allowed_flows`,
/// - record is not expired,
/// - browser-binding cookie hash matches in constant time.
pub async fn consume_oauth_state(
    cache: &dyn AtomicCacheBackend,
    req_headers: &HeaderMap,
    state_token: Option<&str>,
    allowed_flows: &[WorkspaceOAuthFlow],
    now: DateTime<Utc>,
) -> Option<WorkspaceOAuthStateRecord> {
    let state_token = state_token
        .map(str::trim)
        .filter(|t| is_well_formed_token(t))?;
    let key = cache_key_for_state(state_token);

    // Atomic single-use read + delete (`GETDEL`), even if validation below fails
    // so a stolen or mis-targeted token cannot be probed repeatedly.
    let raw = cache.take(&key).await.ok()??;
    let record: WorkspaceOAuthStateRecord = serde_json::from_str(&raw).ok()?;

    if !allowed_flows.contains(&record.flow) {
        return None;
    }

    let cookie_binding = extract_cookie_value(req_headers, BROWSER_BINDING_COOKIE_NAME)?;
    if !is_well_formed_token(&cookie_binding) {
        return None;
    }
    if !timing_safe_equal(&sha256_hex(&cookie_binding), &record.browser_binding_hash) {
        return None;
    }

    // Check expiry (supporting ISO-8601 `expiresAt` or millisecond `expiresAtMs`).
    if let Some(ref iso) = record.expires_at {
        let exp = DateTime::parse_from_rfc3339(iso).ok()?.with_timezone(&Utc);
        if now >= exp {
            return None;
        }
    } else if let Some(exp_ms) = record.expires_at_ms {
        if now.timestamp_millis() >= exp_ms {
            return None;
        }
    }

    Some(record)
}

/// Evaluates provider `?error=` query parameter (`ConnectCallback.refusalOfProviderError`).
pub fn provider_error_from_query(query: &HashMap<String, String>) -> Option<ConnectCallbackError> {
    let error = query.get("error").map(String::as_str).map(str::trim)?;
    if error.is_empty() {
        return None;
    }
    if error == "access_denied" {
        Some(ConnectCallbackError::Cancelled)
    } else {
        Some(ConnectCallbackError::CouldNotFinish)
    }
}

/// Base Dashboard URL (`{http_protocol}://{host}/dashboard`).
pub fn dashboard_client_url(config: &PlatformConfig) -> String {
    let scheme = config.http_protocol.trim().trim_end_matches("://");
    let scheme = if scheme.is_empty() { "https" } else { scheme };
    let host = config.host.trim().trim_end_matches('/');
    let host = if host.is_empty() { "localhost" } else { host };
    format!("{scheme}://{host}/dashboard")
}

/// Path under `/dashboard/{projectId}` for `provider` and `start_page`
/// (`ConnectCallbackUtil.getPagePath`): a Slack or Microsoft Teams sign-in
/// started from the guided member onboarding goes back to it.
pub fn page_path(provider: ConnectProvider, start_page: ConnectStartPage) -> &'static str {
    match provider {
        ConnectProvider::Slack | ConnectProvider::MicrosoftTeams
            if start_page == ConnectStartPage::MemberOnboarding =>
        {
            "/user-settings/onboarding"
        }
        ConnectProvider::Slack => match start_page {
            ConnectStartPage::UserSettings => "/user-settings/slack-integration",
            ConnectStartPage::ProjectSettings | ConnectStartPage::MemberOnboarding => {
                "/settings/slack-integration"
            }
        },
        ConnectProvider::MicrosoftTeams => match start_page {
            ConnectStartPage::UserSettings => "/user-settings/microsoft-teams-integration",
            ConnectStartPage::ProjectSettings | ConnectStartPage::MemberOnboarding => {
                "/settings/microsoft-teams-integration"
            }
        },
        ConnectProvider::Matrix => match start_page {
            ConnectStartPage::UserSettings => "/user-settings/matrix-integration",
            ConnectStartPage::ProjectSettings | ConnectStartPage::MemberOnboarding => {
                "/settings/matrix-integration"
            }
        },
        ConnectProvider::Mattermost => match start_page {
            ConnectStartPage::UserSettings => "/user-settings/mattermost-integration",
            ConnectStartPage::ProjectSettings | ConnectStartPage::MemberOnboarding => {
                "/settings/mattermost-integration"
            }
        },
        ConnectProvider::Zoom
        | ConnectProvider::GoogleMeet
        | ConnectProvider::MicrosoftTeamsMeetings => "/settings/video-calls",
    }
}

/// Full Dashboard page URL for a trusted state record (`ConnectCallback.getPageUrl`).
pub fn page_url(
    config: &PlatformConfig,
    provider: ConnectProvider,
    project_id: &str,
    start_page: ConnectStartPage,
    extra_params: &[(&str, &str)],
) -> String {
    let base = format!(
        "{}/{}{}",
        dashboard_client_url(config),
        project_id,
        page_path(provider, start_page)
    );
    let mut url = match Url::parse(&base) {
        Ok(u) => u,
        Err(_) => return base,
    };
    if provider.is_video_call() || !extra_params.is_empty() {
        let mut pairs = url.query_pairs_mut();
        if provider.is_video_call() {
            pairs.append_pair(CONNECT_PROVIDER_QUERY_PARAM, provider.as_str());
        }
        for (k, v) in extra_params {
            pairs.append_pair(k, v);
        }
    }
    url.to_string()
}

/// Fallback Dashboard `/dashboard/connect-return?provider=...` URL when no state
/// can be trusted (`ConnectCallback.getConnectReturnUrl`).
pub fn connect_return_url(
    config: &PlatformConfig,
    provider: ConnectProvider,
    extra_params: &[(&str, &str)],
) -> String {
    let base = format!("{}{}", dashboard_client_url(config), CONNECT_RETURN_PATH);
    let mut url = match Url::parse(&base) {
        Ok(u) => u,
        Err(_) => return base,
    };
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair(CONNECT_PROVIDER_QUERY_PARAM, provider.as_str());
        for (k, v) in extra_params {
            pairs.append_pair(k, v);
        }
    }
    url.to_string()
}

/// Builds a `302 Found` browser redirect with `no-store` cache headers.
pub fn redirect_response(location: &str) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
    if let Ok(val) = HeaderValue::from_str(location) {
        headers.insert(header::LOCATION, val);
    }
    (StatusCode::FOUND, headers, ()).into_response()
}

/// Redirects to either the originating Dashboard page (when `record` is trusted)
/// or `/dashboard/connect-return` with `?error=<code>`.
pub fn redirect_with_error(
    config: &PlatformConfig,
    provider: ConnectProvider,
    record: Option<&WorkspaceOAuthStateRecord>,
    error: ConnectCallbackError,
) -> Response {
    let location = match record {
        Some(rec) => page_url(
            config,
            provider,
            &rec.project_id,
            rec.start_page,
            &[(CONNECT_ERROR_QUERY_PARAM, error.as_str())],
        ),
        None => connect_return_url(
            config,
            provider,
            &[(CONNECT_ERROR_QUERY_PARAM, error.as_str())],
        ),
    };
    redirect_response(&location)
}

/// Redirects to `/dashboard/connect-return?provider=...&notice=<code>`.
pub fn redirect_with_notice(
    config: &PlatformConfig,
    provider: ConnectProvider,
    notice: ConnectProviderNotice,
) -> Response {
    let location = connect_return_url(
        config,
        provider,
        &[(CONNECT_NOTICE_QUERY_PARAM, notice.as_str())],
    );
    redirect_response(&location)
}

/// Checks whether a Mattermost ID is a valid 26-character lowercase alphanumeric ID
/// (`MattermostConnection.isMattermostId`).
pub fn is_valid_mattermost_id(value: &str) -> bool {
    value.len() == 26
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// `GET /api/mattermost/auth/user` (#14172): consumes `WorkspaceOAuthState`
/// (`MattermostUserSignIn`), re-checks project membership, validates the
/// project's Mattermost team connection, persists `WorkspaceUserAuthToken` when
/// backed by PostgreSQL, and redirects the browser back to the Dashboard with
/// status or `?error=` rather than returning JSON.
pub async fn handle_mattermost_auth_user(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Response {
    let provider = ConnectProvider::Mattermost;
    let state_param = query.get("state").map(String::as_str);

    let Some(record) = consume_oauth_state(
        state.oauth_state_cache.as_ref(),
        headers,
        state_param,
        &[WorkspaceOAuthFlow::MattermostUserSignIn],
        state.config.now(),
    )
    .await
    else {
        return redirect_with_error(
            &state.config,
            provider,
            None,
            ConnectCallbackError::LinkInvalid,
        );
    };

    if let Some(provider_err) = provider_error_from_query(query) {
        return redirect_with_error(&state.config, provider, Some(&record), provider_err);
    }

    let payload = record.payload.as_ref();
    let mattermost_user_id = payload
        .and_then(|p| p.get("mattermostUserId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let mattermost_username = payload
        .and_then(|p| p.get("mattermostUsername"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let team_id = payload
        .and_then(|p| p.get("teamId"))
        .and_then(Value::as_str)
        .unwrap_or("");

    if let Some(pool) = state.store.pg_pool() {
        let Ok(project_uuid) = Uuid::parse_str(&record.project_id) else {
            return redirect_with_error(
                &state.config,
                provider,
                Some(&record),
                ConnectCallbackError::CouldNotFinish,
            );
        };
        let Ok(user_uuid) = Uuid::parse_str(&record.user_id) else {
            return redirect_with_error(
                &state.config,
                provider,
                Some(&record),
                ConnectCallbackError::CouldNotFinish,
            );
        };

        // Re-check that the person who started signing in is still an accepted project member.
        let is_member: Result<bool, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "TeamMember"
                   WHERE "projectId" = $1
                     AND "userId" = $2
                     AND "hasAcceptedInvitation" = true
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_uuid)
        .bind(user_uuid)
        .fetch_one(pool)
        .await;
        match is_member {
            Ok(true) => {}
            Ok(false) => {
                return redirect_with_error(
                    &state.config,
                    provider,
                    Some(&record),
                    ConnectCallbackError::NotAMember,
                );
            }
            Err(err) => {
                tracing::warn!(error = %err, "Failed checking membership during Mattermost callback");
                return redirect_with_error(
                    &state.config,
                    provider,
                    Some(&record),
                    ConnectCallbackError::CouldNotFinish,
                );
            }
        }

        if !is_valid_mattermost_id(mattermost_user_id) {
            return redirect_with_error(
                &state.config,
                provider,
                Some(&record),
                ConnectCallbackError::CouldNotFinish,
            );
        }

        // Verify the project is still connected to the same Mattermost team.
        let connected_team: Result<Option<String>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT "workspaceProjectId"
               FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1
                 AND "workspaceType" = 'Mattermost'
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(project_uuid)
        .fetch_optional(pool)
        .await;

        match connected_team {
            Ok(Some(ws_team)) if ws_team == team_id => {}
            Ok(_) => {
                return redirect_with_error(
                    &state.config,
                    provider,
                    Some(&record),
                    ConnectCallbackError::MattermostNotConnected,
                );
            }
            Err(err) => {
                tracing::warn!(error = %err, "Failed checking Mattermost project token");
                return redirect_with_error(
                    &state.config,
                    provider,
                    Some(&record),
                    ConnectCallbackError::CouldNotFinish,
                );
            }
        }

        // Persist or refresh the user's Mattermost binding (`WorkspaceUserAuthToken`).
        let misc_data = serde_json::json!({
            "userId": mattermost_user_id,
            "username": mattermost_username,
        });
        let existing_id: Result<Option<Uuid>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "WorkspaceUserAuthToken"
               WHERE "projectId" = $1
                 AND "userId" = $2
                 AND "workspaceType" = 'Mattermost'
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_uuid)
        .bind(user_uuid)
        .fetch_optional(pool)
        .await;

        let write_res = match existing_id {
            Ok(Some(id)) => {
                sqlx::query(
                    r#"UPDATE "WorkspaceUserAuthToken"
                       SET "workspaceUserId" = $2,
                           "miscData" = $3,
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .bind(mattermost_user_id)
                .bind(&misc_data)
                .execute(pool)
                .await
            }
            Ok(None) => {
                sqlx::query(
                    r#"INSERT INTO "WorkspaceUserAuthToken" (
                           "_id", "projectId", "userId", "workspaceType",
                           "workspaceUserId", "authToken", "miscData",
                           "version", "createdByActorType", "createdAt", "updatedAt"
                       ) VALUES (
                           $1, $2, $3, 'Mattermost', $4, '', $5,
                           1, 'System', NOW(), NOW()
                       )"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_uuid)
                .bind(user_uuid)
                .bind(mattermost_user_id)
                .bind(&misc_data)
                .execute(pool)
                .await
            }
            Err(err) => Err(err),
        };

        if let Err(err) = write_res {
            tracing::warn!(error = %err, "Failed saving Mattermost WorkspaceUserAuthToken");
            return redirect_with_error(
                &state.config,
                provider,
                Some(&record),
                ConnectCallbackError::CouldNotFinish,
            );
        }

        let dest = page_url(
            &state.config,
            provider,
            &record.project_id,
            record.start_page,
            &[],
        );
        return redirect_response(&dest);
    }

    // Without a PostgreSQL store, validate the payload shape and redirect cleanly.
    if !is_valid_mattermost_id(mattermost_user_id) {
        return redirect_with_error(
            &state.config,
            provider,
            Some(&record),
            ConnectCallbackError::CouldNotFinish,
        );
    }
    if team_id.is_empty() {
        return redirect_with_error(
            &state.config,
            provider,
            Some(&record),
            ConnectCallbackError::MattermostNotConnected,
        );
    }
    let dest = page_url(
        &state.config,
        provider,
        &record.project_id,
        record.start_page,
        &[],
    );
    redirect_response(&dest)
}
