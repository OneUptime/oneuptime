use crate::oauth_state;
use crate::state::PlatformDomainState;
use crate::unserved::{Check, Permissions, Unserved};
use crate::video_call_oauth;
use crate::{assert_authenticated_project_principal, PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::PlanType;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// VideoCall OAuth Handlers (Zoom / Google Meet / MS Teams)
// ============================================================================

pub(super) async fn mattermost_auth_user(
    State(state): State<Arc<PlatformDomainState>>,
    headers: axum::http::HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    oauth_state::handle_mattermost_auth_user(&state, &headers, &query).await
}

pub(super) fn validate_video_provider(provider: &str) -> Result<&str, PlatformError> {
    match provider {
        "zoom" | "google-meet" | "microsoft-teams" => Ok(provider),
        _ => Err(PlatformError::NotFound(format!(
            "Unsupported video call provider: {provider}"
        ))),
    }
}

pub(super) async fn video_call_oauth_authorize_url(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(provider): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, PlatformError> {
    if let Some(live) = state.oauth_provider.as_video_call_oauth() {
        return video_call_oauth::handle_authorize_url(&state, live, &headers, &provider, &query)
            .await;
    }
    let (_principal, _project_id) = assert_authenticated_project_principal(&headers)?;
    let valid_provider = validate_video_provider(&provider)?;
    let state_token = Uuid::new_v4().simple().to_string();
    let url = state
        .oauth_provider
        .authorize_url(valid_provider, &state_token)
        .await
        .map_err(PlatformError::BadData)?;
    Ok(Json(json!({
        "provider": valid_provider,
        "state": state_token,
        "authorizeUrl": url,
        "authorizationUrl": url,
    }))
    .into_response())
}

pub(super) async fn video_call_oauth_callback(
    State(state): State<Arc<PlatformDomainState>>,
    req_headers: HeaderMap,
    Path(provider): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, PlatformError> {
    if let Some(live) = state.oauth_provider.as_video_call_oauth() {
        return video_call_oauth::handle_callback(&state, live, &req_headers, &provider, &query)
            .await;
    }
    let valid_provider = validate_video_provider(&provider)?;
    let code = query.get("code").map(String::as_str).unwrap_or("");
    let state_token = query.get("state").map(String::as_str);
    let result = state
        .oauth_provider
        .handle_callback(valid_provider, code, state_token)
        .await
        .map_err(PlatformError::BadData)?;
    Ok(Json(result).into_response())
}

pub(super) async fn video_call_zoom_events(
    State(state): State<Arc<PlatformDomainState>>,
    req_headers: HeaderMap,
    raw_body: Bytes,
) -> Result<Response, PlatformError> {
    if let Some(live) = state.oauth_provider.as_video_call_oauth() {
        return video_call_oauth::handle_zoom_events(&state, live, &req_headers, raw_body).await;
    }
    let payload: Value = serde_json::from_slice(&raw_body)
        .map_err(|err| PlatformError::BadData(format!("Invalid JSON payload: {err}")))?;
    let result = state
        .oauth_provider
        .handle_webhook_event("zoom", &payload)
        .await
        .map_err(PlatformError::BadData)?;
    Ok(Json(result).into_response())
}

// ============================================================================
// Routes Not Served Yet: Node's Refusals of the Caller, Then This Server's
// ============================================================================

/// The words `DashboardAPI` refuses a converter without the role with.
pub(super) const CONVERT_QUERY_REFUSED: &str =
    "Converting a query with OneUptime AI takes a role that can create dashboards.";

/// `DashboardAPI`'s `/import/convert-query-with-ai`: what Node asks of the
/// caller first, and what a server without OneUptime AI answers.
pub(super) static CONVERT_QUERY_WITH_AI: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::Dashboards),
        Check::Member,
        Check::CanCreate("Dashboard", CONVERT_QUERY_REFUSED),
    ],
    "Converting a query with OneUptime AI is not served by this OneUptime server yet.",
);

/// `DashboardAPI`'s `/import/convert-query-with-ai`: one query of a dashboard
/// being imported from Grafana or Datadog that no rule converted, converted by
/// OneUptime AI when the person asks (`ImportQueryConversion`), for them to
/// read and use. Nothing is created here. Node's checks of the caller come
/// first: signed in, Dashboards on, a member of the project, and a role that
/// can create dashboards.
pub(super) async fn convert_query_with_ai(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let params = HashMap::new();
    if let Some(refused) = CONVERT_QUERY_WITH_AI
        .refuse_caller_with_state(&state, &headers, &params, &body)
        .await
    {
        return refused;
    }
    let Some(converter) = state.import_query_converter.clone() else {
        return CONVERT_QUERY_WITH_AI
            .answer_with_state(&state, &headers, &params, &body)
            .await;
    };
    let props = match headers.props() {
        Ok(props) => props,
        Err(refused) => return refused.into_response(),
    };
    let project_id = props.tenant_id.clone().unwrap_or_default();
    match converter
        .convert_query(&project_id, props.user_id.as_deref(), &body)
        .await
    {
        Ok(answer) => Json(answer).into_response(),
        Err(error) => PlatformError::Thrown {
            code: error.exception_code(),
            message: error.to_string(),
        }
        .into_response(),
    }
}

/// What the Mattermost routes are refused with here.
pub const MATTERMOST_NOT_SERVED: &str = "Mattermost is not served by this OneUptime server yet.";

/// `WorkspaceOAuthState.MANAGE_CONNECTION_PERMISSIONS`.
pub(crate) const MANAGE_CONNECTION_PERMISSIONS: &[&str] =
    &["ProjectOwner", "ProjectAdmin", "ProjectMember"];

/// `MattermostAPI`'s `CONNECT_PERMISSION_MESSAGE`.
pub(super) const MATTERMOST_CONNECT_REFUSED: &str = "You do not have permission to connect this project to Mattermost. Ask a Project Admin to connect it.";

/// `MattermostAPI`'s `DEFAULT_TEAM_PERMISSION_MESSAGE`.
pub(super) const MATTERMOST_DEFAULT_TEAM_REFUSED: &str = "You do not have permission to change this project's Mattermost settings. Ask a Project Admin to change the default team.";

/// `TestSendAccess`'s `TEST_NOTIFICATION_PERMISSION_MESSAGE`.
pub(super) const TEST_NOTIFICATION_REFUSED: &str =
    "You do not have permission to send test notifications in this project.";

/// `/mattermost/teams` and `/mattermost/connect`.
pub(super) static MATTERMOST_CONNECTING: Unserved = Unserved::sent(
    &[
        Check::Member,
        Check::Permitted(
            Permissions::Listed(MANAGE_CONNECTION_PERMISSIONS),
            MATTERMOST_CONNECT_REFUSED,
        ),
    ],
    MATTERMOST_NOT_SERVED,
);

/// `/mattermost/default-team`.
pub(super) static MATTERMOST_DEFAULT_TEAM: Unserved = Unserved::sent(
    &[
        Check::Member,
        Check::Permitted(
            Permissions::Listed(MANAGE_CONNECTION_PERMISSIONS),
            MATTERMOST_DEFAULT_TEAM_REFUSED,
        ),
    ],
    MATTERMOST_NOT_SERVED,
);

/// The routes any member of the project may call, which then read the
/// project's connection: `/connected-teams`, `/channels`,
/// `/account-suggestion` and `/sign-in-link`.
pub(super) static MATTERMOST_OF_A_MEMBER: Unserved =
    Unserved::sent(&[Check::Member], MATTERMOST_NOT_SERVED);

/// What a test send asks of its caller (`TestSendAccess.assertMaySendTest`
/// of a `WorkspaceNotificationRule`): a member, a writable credential, the
/// rule's Growth plan and its create permission.
pub(super) const TEST_SEND_CHECKS: &[Check] = &[
    Check::Member,
    Check::CanWrite,
    Check::OnPlan(PlanType::Growth),
    Check::CanCreate("WorkspaceNotificationRule", TEST_NOTIFICATION_REFUSED),
];

/// `/mattermost/channels/test`.
pub(super) static MATTERMOST_TEST_SEND: Unserved =
    Unserved::sent(TEST_SEND_CHECKS, MATTERMOST_NOT_SERVED);

/// What `PUT /slack/channel-cache` refuses a caller who may not manage the
/// connection with.
pub(super) const SLACK_CHANNEL_CACHE_REFUSED: &str =
    "You do not have permission to edit this project's Slack channels.";

/// What `PUT /slack/default-workspace` refuses a caller who may not manage
/// the connection with.
pub(super) const SLACK_DEFAULT_WORKSPACE_REFUSED: &str =
    "You do not have permission to change this project's Slack settings.";

/// `MicrosoftTeamsAPI.CONNECT_PERMISSION_MESSAGE`.
pub(super) const TEAMS_CONNECT_REFUSED: &str =
    "You do not have permission to connect this project to Microsoft Teams.";

/// `MatrixAPI`'s `CONNECT_PERMISSION_MESSAGE`.
pub(super) const MATRIX_CONNECT_REFUSED: &str =
    "You do not have permission to connect this project to Matrix. Ask a Project Admin to connect it.";
