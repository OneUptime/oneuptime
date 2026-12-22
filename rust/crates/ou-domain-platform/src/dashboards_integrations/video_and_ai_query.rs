use crate::caller_guard::{CallerGuard, Check, Permissions, AI_UNAVAILABLE};
use crate::oauth_state;
use crate::state::PlatformDomainState;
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
// Route Caller Guards: Dashboard Import AI & Workspace Integrations
// ============================================================================

/// The words `DashboardAPI` refuses a converter without the role with.
pub(super) const CONVERT_QUERY_REFUSED: &str =
    "Converting a query with OneUptime AI takes a role that can create dashboards.";

/// `DashboardAPI`'s `/import/convert-query-with-ai`: what Node asks of the
/// caller first, and what a server without OneUptime AI answers.
pub(super) static CONVERT_QUERY_WITH_AI: CallerGuard = CallerGuard::thrown_with_message(
    &[
        Check::SignedIn,
        Check::ProductOn(ProductKey::Dashboards),
        Check::Member,
        Check::CanCreate("Dashboard", CONVERT_QUERY_REFUSED),
    ],
    AI_UNAVAILABLE,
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
        return CONVERT_QUERY_WITH_AI.unavailable_response();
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
pub(super) static MATTERMOST_CONNECTING: CallerGuard = CallerGuard::sent(&[
    Check::Member,
    Check::Permitted(
        Permissions::Listed(MANAGE_CONNECTION_PERMISSIONS),
        MATTERMOST_CONNECT_REFUSED,
    ),
]);

/// `/mattermost/default-team`.
pub(super) static MATTERMOST_DEFAULT_TEAM: CallerGuard = CallerGuard::sent(&[
    Check::Member,
    Check::Permitted(
        Permissions::Listed(MANAGE_CONNECTION_PERMISSIONS),
        MATTERMOST_DEFAULT_TEAM_REFUSED,
    ),
]);

/// The routes any member of the project may call, which then read the
/// project's connection: `/connected-teams`, `/channels`,
/// `/account-suggestion` and `/sign-in-link`.
pub(super) static MATTERMOST_OF_A_MEMBER: CallerGuard = CallerGuard::sent(&[Check::Member]);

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
pub(super) static MATTERMOST_TEST_SEND: CallerGuard = CallerGuard::sent(TEST_SEND_CHECKS);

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{CallerPrincipal, CredentialKind, ImportQueryConverter};
    use async_trait::async_trait;
    use axum::http::StatusCode;
    use ou_db_pg::{DbError, InteractionProps, UserType};
    use serde_json::json;
    use std::collections::HashSet;

    #[derive(Debug)]
    struct MockQueryConverter {
        fail: bool,
    }

    #[async_trait]
    impl ImportQueryConverter for MockQueryConverter {
        async fn convert_query(
            &self,
            project_id: &str,
            _user_id: Option<&str>,
            body: &Value,
        ) -> Result<Value, DbError> {
            if self.fail {
                return Err(DbError::BadData("Cannot convert query.".to_string()));
            }
            Ok(json!({
                "projectId": project_id,
                "promQL": "up",
                "input": body,
            }))
        }
    }

    fn member_headers_with_dashboard_create(project_id: Uuid, user_id: Uuid) -> RequestHeaders {
        let mut props = InteractionProps {
            user_id: Some(user_id.to_string()),
            tenant_id: Some(project_id.to_string()),
            user_type: UserType::User,
            is_master_admin: true,
            ..Default::default()
        };
        props.user_tenant_access_permission.insert(
            project_id.to_string().to_ascii_lowercase(),
            ou_db_pg::UserTenantAccessPermission {
                permissions: vec![ou_db_pg::UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        let principal = CallerPrincipal {
            kind: CredentialKind::HumanSession,
            user_id: Some(user_id.to_string()),
            user_name: None,
            project_id: Some(project_id.to_string()),
            permissions: HashSet::new(),
            project_wide_permissions: HashSet::new(),
            blocked_permissions: HashSet::new(),
            label_blocked_permissions: HashSet::new(),
            is_project_member: true,
            is_master_admin: true,
            is_read_only: false,
        };
        let mut hdrs = HeaderMap::new();
        if let Ok(v) = axum::http::HeaderValue::from_str(&project_id.to_string()) {
            hdrs.insert("tenantid", v);
        }
        RequestHeaders::for_test(hdrs, Some(principal), props)
    }

    #[test]
    fn validate_video_provider_accepts_known_and_rejects_unknown() {
        assert_eq!(validate_video_provider("zoom").ok(), Some("zoom"));
        assert_eq!(
            validate_video_provider("google-meet").ok(),
            Some("google-meet")
        );
        assert_eq!(
            validate_video_provider("microsoft-teams").ok(),
            Some("microsoft-teams")
        );
        assert!(validate_video_provider("webex").is_err());
    }

    #[tokio::test]
    async fn non_live_video_call_oauth_routes_and_ai_query_converter_work() {
        let state = Arc::new(PlatformDomainState::in_memory());
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let mk_headers = || member_headers_with_dashboard_create(project_id, user_id);

        // 1. authorize_url (non-live in-memory provider)
        let auth_res = video_call_oauth_authorize_url(
            State(Arc::clone(&state)),
            mk_headers(),
            Path("zoom".to_string()),
            Query(HashMap::new()),
        )
        .await;
        assert!(auth_res.is_ok(), "authorize_url failed: {auth_res:?}");
        if let Ok(resp) = auth_res {
            assert_eq!(resp.status(), StatusCode::OK);
        }
        let bad_provider = video_call_oauth_authorize_url(
            State(Arc::clone(&state)),
            mk_headers(),
            Path("unknown".to_string()),
            Query(HashMap::new()),
        )
        .await;
        assert!(bad_provider.is_err());

        // 2. oauth_callback (non-live in-memory provider)
        let mut cb_query = HashMap::new();
        cb_query.insert("code".to_string(), "abc123".to_string());
        cb_query.insert("state".to_string(), "st-1".to_string());
        let cb_res = video_call_oauth_callback(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Path("google-meet".to_string()),
            Query(cb_query),
        )
        .await;
        assert!(cb_res.is_ok(), "callback failed: {cb_res:?}");
        if let Ok(resp) = cb_res {
            assert_eq!(resp.status(), StatusCode::OK);
        }

        // 3. zoom_events (invalid JSON vs valid JSON)
        let bad_ev = video_call_zoom_events(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Bytes::from_static(b"{not-json"),
        )
        .await;
        assert!(bad_ev.is_err());

        let ok_ev = video_call_zoom_events(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Bytes::from_static(
                br#"{"event":"endpoint.url_validation","payload":{"plainToken":"tok"}}"#,
            ),
        )
        .await;
        assert!(ok_ev.is_ok(), "zoom_events failed: {ok_ev:?}");

        // 4. convert_query_with_ai: unsigned refused -> 401; no converter -> 503; ok converter -> 200; err converter -> 400
        let req_body = Bytes::from_static(br#"{"language":"datadog","query":"avg:cpu{*}"}"#);
        let unsigned_resp = convert_query_with_ai(
            State(Arc::clone(&state)),
            RequestHeaders::anonymous(HeaderMap::new()),
            req_body.clone(),
        )
        .await;
        assert_eq!(unsigned_resp.status(), StatusCode::UNAUTHORIZED);

        let unavail_resp =
            convert_query_with_ai(State(Arc::clone(&state)), mk_headers(), req_body.clone()).await;
        assert_eq!(unavail_resp.status(), StatusCode::BAD_REQUEST);

        let state_ok = Arc::new(
            PlatformDomainState::in_memory()
                .with_import_query_converter(Arc::new(MockQueryConverter { fail: false })),
        );
        let ok_resp = convert_query_with_ai(State(state_ok), mk_headers(), req_body.clone()).await;
        assert_eq!(ok_resp.status(), StatusCode::OK);

        let state_err = Arc::new(
            PlatformDomainState::in_memory()
                .with_import_query_converter(Arc::new(MockQueryConverter { fail: true })),
        );
        let err_resp = convert_query_with_ai(State(state_err), mk_headers(), req_body).await;
        assert_eq!(err_resp.status(), StatusCode::BAD_REQUEST);
    }
}
