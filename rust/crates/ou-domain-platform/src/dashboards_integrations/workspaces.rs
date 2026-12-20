use super::*;
use crate::live_data_source::resolve_and_validate_url;
use crate::oauth_state;
use crate::slack_connect;
use crate::slack_settings;
use crate::state::PlatformDomainState;
use crate::teams_app;
use crate::teams_connect;
use crate::unserved::{Check, Envelope, Permissions, TableRead, Unserved};
use crate::video_call_oauth;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_config::EnvSource;
use ou_crypto::{decrypt_with_rotation, encrypt as encrypt_secret};
use ou_http_kit::client::{send_pinned_request_direct, RetryConfig};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_notifications::custom_channel::webhook_ssrf_policy_from_process_env;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// What the Slack, Microsoft Teams and Matrix routes ask of their caller
/// before their work, as Node's routes asked it (each answers what it
/// refuses itself, `Response.sendErrorResponse`). Their refusals are the
/// only answers these give: a caller who passes goes on to the route.
pub(super) mod workspace_callers {
    use super::*;

    /// `CommonAPI.assertAuthenticatedProjectMember`: a person of the
    /// project. Signing in with Slack or Microsoft Teams, and the reads of
    /// the project's workspaces, teams, channels and chats.
    pub(super) static MEMBER: Unserved = Unserved::sent(&[Check::Member], "");

    /// A member who may manage the project's workspace connections
    /// (`WorkspaceOAuthState.MANAGE_CONNECTION_PERMISSIONS`), refused in
    /// the words of the route.
    macro_rules! managing {
        ($refusal:expr) => {
            Unserved::sent(
                &[
                    Check::Member,
                    Check::Permitted(Permissions::Listed(MANAGE_CONNECTION_PERMISSIONS), $refusal),
                ],
                "",
            )
        };
    }

    /// `GET /slack/install-url`.
    pub(super) static SLACK_INSTALL: Unserved =
        managing!(slack_connect::SLACK_CONNECT_PERMISSION_MESSAGE);

    /// `PUT /slack/channel-cache`.
    pub(super) static SLACK_CHANNEL_CACHE: Unserved = managing!(SLACK_CHANNEL_CACHE_REFUSED);

    /// `PUT /slack/default-workspace`.
    pub(super) static SLACK_DEFAULT_WORKSPACE: Unserved =
        managing!(SLACK_DEFAULT_WORKSPACE_REFUSED);

    /// `GET /microsoft-teams/admin-consent`.
    pub(super) static TEAMS_ADMIN_CONSENT: Unserved = managing!(TEAMS_CONNECT_REFUSED);

    /// `POST /matrix/test` and `POST /matrix/connect`.
    pub(super) static MATRIX_CONNECTING: Unserved = managing!(MATRIX_CONNECT_REFUSED);

    /// `POST /slack/channels/test`, `/microsoft-teams/channels/test` and
    /// `/microsoft-teams/chats/test`.
    pub(super) static TEST_SEND: Unserved = Unserved::sent(TEST_SEND_CHECKS, "");
}

/// What a press of a Mattermost button, or a form it opened, is answered with when its context
/// is not one OneUptime signed (`MattermostActions.UNVERIFIED_PRESS_MESSAGE`).
pub const MATTERMOST_UNVERIFIED_PRESS: &str =
    "This button could not be verified, so nothing was done. Open the record in OneUptime instead.";

/// `/mattermost/interactive`: a press of a button in Mattermost.
pub(super) static MATTERMOST_PRESS: Unserved = Unserved {
    checks: &[],
    refusal: MATTERMOST_UNVERIFIED_PRESS,
    envelope: Envelope::MattermostPress,
};

/// `/mattermost/dialog`: a dialog submitted in Mattermost.
pub(super) static MATTERMOST_DIALOG: Unserved = Unserved {
    checks: &[],
    refusal: MATTERMOST_UNVERIFIED_PRESS,
    envelope: Envelope::MattermostDialog,
};

/// `VideoCallConnectionAPI`'s `/test`: whoever may create or update a
/// connection (`assertCanTest`).
pub(super) static VIDEO_CALL_CONNECTION_TEST: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::Member,
        Check::Permitted(
            Permissions::Listed(&[
                "ProjectOwner",
                "ProjectAdmin",
                "SettingsAdmin",
                "CreateVideoCallConnection",
                "EditVideoCallConnection",
            ]),
            "Project Owners, Project Admins and Settings Admins can test video call connections.",
        ),
    ],
    "Testing a video call connection is not served by this OneUptime server yet.",
);

/// `VideoCallConnectionAPI`'s `/zoom-transcript-reconnect`: whoever may
/// read a connection's settings (`getSetupReadPermissions`).
pub(super) static ZOOM_TRANSCRIPT_RECONNECT: Unserved = Unserved::thrown(
    &[
        Check::SignedIn,
        Check::Member,
        Check::Permitted(
            Permissions::Listed(&[
                "ProjectOwner",
                "ProjectAdmin",
                "SettingsAdmin",
                "SettingsMember",
                "SettingsViewer",
                "ReadVideoCallConnection",
            ]),
            "Only people who can read the project's settings can see which video call connections to reconnect.",
        ),
    ],
    "Finding the Zoom connections to reconnect is not served by this OneUptime server yet.",
);

/// Who may read inventory items and their relationships, as both models
/// declare it.
pub(super) const INVENTORY_READERS: &[(&str, &str)] = &[
    ("ProjectOwner", "Project Owner"),
    ("ProjectAdmin", "Project Admin"),
    ("ProjectMember", "Project Member"),
    ("Viewer", "Viewer"),
    ("TelemetryAdmin", "Telemetry Admin"),
    ("TelemetryMember", "Telemetry Member"),
    ("TelemetryViewer", "Telemetry Viewer"),
    ("ReadTelemetryService", "Read Inventory Item"),
    ("InventoryAdmin", "Inventory Admin"),
    ("InventoryViewer", "Inventory Viewer"),
];

/// `authorizeTopologyRead`'s read of the project's inventory items.
pub static INVENTORY_ITEM_READ: TableRead = TableRead {
    table: "InventoryItem",
    columns: &[],
    singular_name: "Inventory Item",
    records: "inventory items",
    permissions: INVENTORY_READERS,
};

/// `authorizeTopologyRead`'s read of the relationships between them.
pub static INVENTORY_ITEM_RELATIONSHIP_READ: TableRead = TableRead {
    table: "InventoryItemRelationship",
    columns: &[],
    singular_name: "Inventory Item Relationship",
    records: "inventory item relationships",
    permissions: INVENTORY_READERS,
};

// ============================================================================
// Workspace Connect & Settings Handlers: Slack, Microsoft Teams, Matrix,
// Mattermost, and VideoCallConnection (#14449 F1/F3/F5, #14450 F2)
// ============================================================================

pub(super) const WORKSPACE_HTTP_TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) fn platform_origin(state: &PlatformDomainState) -> String {
    let scheme = state.config.http_protocol.trim().trim_end_matches("://");
    let scheme = if scheme.is_empty() { "https" } else { scheme };
    let host = state.config.host.trim().trim_end_matches('/');
    let host = if host.is_empty() { "localhost" } else { host };
    format!("{scheme}://{host}")
}

pub(crate) fn decrypt_platform_secret(state: &PlatformDomainState, raw: &str) -> String {
    decrypt_with_rotation(
        raw.trim(),
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
    )
    .unwrap_or_else(|_| raw.trim().to_owned())
}

pub(crate) async fn pinned_json_call(
    policy: &SsrfPolicy,
    method: Method,
    url: &str,
    bearer_token: Option<&str>,
    content_type: Option<&str>,
    body: Option<Bytes>,
) -> Result<(StatusCode, Value), String> {
    let (_parsed, ips) = resolve_and_validate_url(url, policy).await?;
    let mut headers = HeaderMap::new();
    headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    if let Some(ct) = content_type {
        if let Ok(v) = HeaderValue::from_str(ct) {
            headers.insert(header::CONTENT_TYPE, v);
        }
    }
    if let Some(tok) = bearer_token {
        if let Ok(v) = HeaderValue::from_str(&format!("Bearer {tok}")) {
            headers.insert(header::AUTHORIZATION, v);
        }
    }
    let retry = RetryConfig {
        max_attempts: 1,
        ..RetryConfig::default()
    };
    let resp = tokio::time::timeout(
        WORKSPACE_HTTP_TIMEOUT,
        send_pinned_request_direct(policy, &retry, method, url, ips, headers, body),
    )
    .await
    .map_err(|_| "Workspace provider request timed out.".to_owned())?
    .map_err(|e| e.to_string())?;
    let json_val = serde_json::from_slice::<Value>(&resp.body).unwrap_or_else(|_| json!({}));
    Ok((resp.status, json_val))
}

pub(super) fn parse_json_body(body: &Bytes) -> Value {
    serde_json::from_slice(body).unwrap_or_else(|_| json!({}))
}

pub(crate) fn json_error_response(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "message": message.into() }))).into_response()
}

pub(super) fn extract_project_and_user_from_headers(
    headers: &RequestHeaders,
) -> Result<(Uuid, Uuid), Response> {
    let props = headers.props().map_err(|e| e.into_response())?;
    let project_id = props
        .tenant_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
        .ok_or_else(|| json_error_response(StatusCode::BAD_REQUEST, "Project ID is required."))?;
    let user_id = props
        .user_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
        .ok_or_else(|| {
            json_error_response(
                StatusCode::UNAUTHORIZED,
                "Authentication required. Please sign in to access this resource.",
            )
        })?;
    Ok((project_id, user_id))
}

pub(super) async fn upsert_workspace_project_token(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    workspace_type: &str,
    workspace_project_id: &str,
    encrypted_token: &str,
    misc_data: &Value,
) -> Result<Uuid, String> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1
             AND "workspaceType" = $2
             AND "workspaceProjectId" = $3
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(workspace_type)
    .bind(workspace_project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;

    if let Some(id) = existing {
        sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken"
               SET "authToken" = $2,
                   "miscData" = $3,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(encrypted_token)
        .bind(misc_data)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(id)
    } else {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken" (
                   "_id", "createdAt", "updatedAt", "version",
                   "projectId", "workspaceType", "workspaceProjectId",
                   "authToken", "miscData", "createdByActorType"
               ) VALUES (
                   $1, NOW(), NOW(), 1,
                   $2, $3, $4,
                   $5, $6, 'System'
               )"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(workspace_type)
        .bind(workspace_project_id)
        .bind(encrypted_token)
        .bind(misc_data)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(id)
    }
}

// ---------- Slack Connect / Settings / Channels ----------

pub(super) async fn slack_app_manifest(State(state): State<Arc<PlatformDomainState>>) -> Response {
    slack_connect::app_manifest(&state)
}

pub(super) async fn slack_install_url(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Some(refused) = workspace_callers::SLACK_INSTALL.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    slack_connect::install_url(&state, &headers, &query).await
}

pub(super) async fn slack_sign_in_url(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    slack_connect::sign_in_url(&state, &headers, &query).await
}

pub(super) async fn slack_auth_callback(
    State(state): State<Arc<PlatformDomainState>>,
    Path((project_id, user_id)): Path<(String, String)>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    slack_connect::install_callback(&state, &headers, (&project_id, &user_id), &query).await
}

pub(super) async fn slack_user_auth_callback(
    State(state): State<Arc<PlatformDomainState>>,
    Path((project_id, user_id)): Path<(String, String)>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    slack_connect::sign_in_callback(&state, &headers, (&project_id, &user_id), &query).await
}

pub(super) async fn slack_list_workspaces(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    let refresh = query.get("refresh").map(String::as_str) == Some("true");
    slack_settings::workspaces(&state, &headers, refresh).await
}

pub(super) async fn slack_set_default_workspace(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    if let Some(refused) =
        workspace_callers::SLACK_DEFAULT_WORKSPACE.refuse_caller(&headers, &Value::Null)
    {
        return refused;
    }
    slack_settings::set_default_workspace(&state, &headers, &parse_json_body(&body)).await
}

pub(super) async fn slack_list_channels(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    slack_settings::channels(&state, &headers).await
}

pub(super) async fn slack_channel_cache(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    slack_settings::channel_cache(&state, &headers).await
}

pub(super) async fn slack_replace_channel_cache(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    if let Some(refused) =
        workspace_callers::SLACK_CHANNEL_CACHE.refuse_caller(&headers, &Value::Null)
    {
        return refused;
    }
    slack_settings::replace_channel_cache(&state, &headers, &parse_json_body(&body)).await
}

pub(super) async fn slack_test_channel(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    if let Some(refused) = workspace_callers::TEST_SEND.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    slack_settings::send_test(&state, &headers, &parse_json_body(&body)).await
}

// ---------- Microsoft Teams Connect / Settings / Channels ----------

pub(super) async fn teams_app_manifest(State(state): State<Arc<PlatformDomainState>>) -> Response {
    teams_app::app_package(&state).await
}

pub(super) async fn teams_connector_config() -> Response {
    teams_app::connector_config()
}

pub(super) async fn teams_admin_consent_url(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Some(refused) =
        workspace_callers::TEAMS_ADMIN_CONSENT.refuse_caller(&headers, &Value::Null)
    {
        return refused;
    }
    teams_connect::admin_consent_url(&state, &headers, &query).await
}

pub(super) async fn teams_admin_consent_callback(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    teams_connect::admin_consent_callback(&state, &headers, &query).await
}

pub(super) async fn teams_sign_in_url(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    teams_connect::sign_in_url(&state, &headers, &query).await
}

pub(super) async fn teams_user_auth_callback(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    teams_connect::user_sign_in_callback(&state, &headers, &query).await
}

pub(super) async fn teams_list_teams(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    teams_connect::list_teams(&state, &headers).await
}

pub(super) async fn teams_refresh_teams(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    teams_connect::list_teams(&state, &headers).await
}

pub(super) async fn teams_list_channels(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let Some(team_id) = query.get("teamId").filter(|s| !s.trim().is_empty()) else {
        return json_error_response(StatusCode::BAD_REQUEST, "teamId is required.");
    };
    let Some(pool) = state.store.pg_pool() else {
        return Json(json!({ "channels": [] })).into_response();
    };
    let tenant_id: Option<String> = sqlx::query_scalar(
        r#"SELECT "workspaceProjectId" FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let (Some(tid), Some(cid), Some(csec)) = (
        tenant_id,
        state.teams_connect.client_id.clone(),
        state.teams_connect.client_secret.clone(),
    ) else {
        return json_error_response(StatusCode::BAD_REQUEST, "Microsoft Teams is not connected.");
    };
    let client = state.teams_connect.client();
    let token = match client.get_graph_access_token(&tid, &cid, &csec).await {
        Ok(t) => t,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err.to_string()),
    };
    match client.list_team_channels(&token, team_id).await {
        Ok(channels) => {
            let list: Vec<Value> = channels
                .into_iter()
                .map(|(id, name)| json!({ "id": id, "name": name }))
                .collect();
            Json(json!({ "channels": list })).into_response()
        }
        Err(err) => json_error_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

pub(super) async fn teams_list_chats(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let Some(pool) = state.store.pg_pool() else {
        return Json(json!({ "chats": [] })).into_response();
    };
    let misc: Option<Value> = sqlx::query_scalar(
        r#"SELECT "miscData" FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let chats = misc
        .and_then(|m| m.get("availableChats").cloned())
        .unwrap_or_else(|| json!([]));
    Json(json!({ "chats": chats })).into_response()
}

pub(super) async fn teams_test_channel(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    if let Some(refused) = workspace_callers::TEST_SEND.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let payload = parse_json_body(&body);
    let Some(conversation_id) = payload
        .get("channelId")
        .or_else(|| payload.get("chatId"))
        .or_else(|| payload.get("conversationId"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return json_error_response(StatusCode::BAD_REQUEST, "channelId is required.");
    };
    let Some(pool) = state.store.pg_pool() else {
        return json_error_response(StatusCode::BAD_REQUEST, "Microsoft Teams is not connected.");
    };
    let row: Option<(String, Value)> = sqlx::query_as(
        r#"SELECT "workspaceProjectId", COALESCE("miscData", '{}'::jsonb)
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let (Some((tenant_id, misc)), Some(cid), Some(csec)) = (
        row,
        state.teams_connect.client_id.clone(),
        state.teams_connect.client_secret.clone(),
    ) else {
        return json_error_response(StatusCode::BAD_REQUEST, "Microsoft Teams is not connected.");
    };
    let client = state.teams_connect.client();
    let bot_token = match client.get_bot_access_token(&tenant_id, &cid, &csec).await {
        Ok(t) => t,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err.to_string()),
    };
    let service_url = misc.get("serviceUrl").and_then(Value::as_str);
    match client
        .send_proactive_card(
            service_url,
            conversation_id,
            &bot_token,
            "OneUptime Test Notification",
            "This is a test notification from OneUptime.",
            &[],
        )
        .await
    {
        Ok(res) => {
            Json(json!({ "ok": true, "sent": true, "activityId": res.activity_id })).into_response()
        }
        Err(err) => json_error_response(StatusCode::BAD_REQUEST, err.to_string()),
    }
}

// ---------- Matrix Connect / Test / Sign-in / Appservice ----------

pub(super) async fn matrix_test_connection(headers: RequestHeaders, body: Bytes) -> Response {
    if let Some(refused) =
        workspace_callers::MATRIX_CONNECTING.refuse_caller(&headers, &Value::Null)
    {
        return refused;
    }
    if let Err(resp) = extract_project_and_user_from_headers(&headers) {
        return resp;
    }
    let payload = parse_json_body(&body);
    let Some(homeserver_url) = payload
        .get("homeserverUrl")
        .or_else(|| payload.get("serverUrl"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error_response(StatusCode::BAD_REQUEST, "homeserverUrl is required.");
    };
    let Some(access_token) = payload
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error_response(StatusCode::BAD_REQUEST, "accessToken is required.");
    };
    let policy = webhook_ssrf_policy_from_process_env();
    let url = format!(
        "{}/_matrix/client/v3/account/whoami",
        homeserver_url.trim_end_matches('/')
    );
    match pinned_json_call(&policy, Method::GET, &url, Some(access_token), None, None).await {
        Ok((st, val)) if st.is_success() => {
            let user_id = val.get("user_id").and_then(Value::as_str).unwrap_or("");
            Json(json!({ "ok": true, "userId": user_id })).into_response()
        }
        Ok((st, val)) => json_error_response(
            StatusCode::BAD_REQUEST,
            format!(
                "Matrix homeserver rejected credentials (HTTP {st}): {}",
                val.get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("unauthorized")
            ),
        ),
        Err(err) => json_error_response(StatusCode::BAD_REQUEST, err),
    }
}

pub(super) async fn matrix_connect(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    if let Some(refused) =
        workspace_callers::MATRIX_CONNECTING.refuse_caller(&headers, &Value::Null)
    {
        return refused;
    }
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let payload = parse_json_body(&body);
    let Some(homeserver_url) = payload
        .get("homeserverUrl")
        .or_else(|| payload.get("serverUrl"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error_response(StatusCode::BAD_REQUEST, "homeserverUrl is required.");
    };
    let Some(access_token) = payload
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error_response(StatusCode::BAD_REQUEST, "accessToken is required.");
    };
    let policy = webhook_ssrf_policy_from_process_env();
    let whoami_url = format!(
        "{}/_matrix/client/v3/account/whoami",
        homeserver_url.trim_end_matches('/')
    );
    let bot_user_id = match pinned_json_call(
        &policy,
        Method::GET,
        &whoami_url,
        Some(access_token),
        None,
        None,
    )
    .await
    {
        Ok((st, val)) if st.is_success() => val
            .get("user_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        Ok((st, _)) => {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                format!("Matrix homeserver returned HTTP {st}"),
            );
        }
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };
    let conn_json = json!({
        "homeserverUrl": homeserver_url,
        "accessToken": access_token,
        "botUserId": bot_user_id,
    })
    .to_string();
    let encrypted = encrypt_secret(&conn_json, &state.config.encryption_secret);
    let misc = json!({
        "homeserverUrl": homeserver_url,
        "botUserId": bot_user_id,
    });
    if let Some(pool) = state.store.pg_pool() {
        if let Err(err) = upsert_workspace_project_token(
            pool,
            project_id,
            "Matrix",
            homeserver_url,
            &encrypted,
            &misc,
        )
        .await
        {
            return json_error_response(StatusCode::INTERNAL_SERVER_ERROR, err);
        }
    }
    Json(json!({
        "connected": true,
        "homeserverUrl": homeserver_url,
        "botUserId": bot_user_id,
    }))
    .into_response()
}

pub(super) async fn matrix_sign_in_link(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    let (project_id, user_id) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let payload = parse_json_body(&body);
    let Some(matrix_user_id) = payload
        .get("matrixUserId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.starts_with('@') && s.contains(':'))
    else {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "A valid Matrix user ID (@user:server) is required.",
        );
    };
    let mut state_payload = Map::new();
    state_payload.insert("matrixUserId".to_owned(), json!(matrix_user_id));
    let created = match oauth_state::create_oauth_state(
        state.oauth_state_cache.as_ref(),
        &state.config,
        &headers,
        oauth_state::WorkspaceOAuthFlow::MatrixUserSignIn,
        &project_id.to_string(),
        &user_id.to_string(),
        oauth_state::ConnectStartPage::UserSettings,
        false,
        Some(state_payload),
    )
    .await
    {
        Ok(c) => c,
        Err(err) => return json_error_response(StatusCode::INTERNAL_SERVER_ERROR, err),
    };
    let link = format!(
        "{}/api/matrix/auth/user?state={}",
        platform_origin(&state),
        created.state
    );
    let mut resp = Json(json!({ "signInUrl": link })).into_response();
    if let Ok(val) = HeaderValue::from_str(&created.set_cookie) {
        resp.headers_mut().append(header::SET_COOKIE, val);
    }
    resp
}

pub(super) async fn matrix_auth_user(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let provider = oauth_state::ConnectProvider::Matrix;
    let Some(record) = oauth_state::consume_oauth_state(
        state.oauth_state_cache.as_ref(),
        &headers,
        query.get("state").map(String::as_str),
        &[oauth_state::WorkspaceOAuthFlow::MatrixUserSignIn],
        state.config.now(),
    )
    .await
    else {
        return oauth_state::redirect_with_error(
            &state.config,
            provider,
            None,
            oauth_state::ConnectCallbackError::LinkInvalid,
        );
    };
    let matrix_uid = record
        .payload
        .as_ref()
        .and_then(|p| p.get("matrixUserId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if matrix_uid.is_empty() {
        return oauth_state::redirect_with_error(
            &state.config,
            provider,
            Some(&record),
            oauth_state::ConnectCallbackError::CouldNotFinish,
        );
    }
    if let Some(pool) = state.store.pg_pool() {
        if let (Ok(proj_uuid), Ok(user_uuid)) = (
            Uuid::parse_str(&record.project_id),
            Uuid::parse_str(&record.user_id),
        ) {
            let _ = crate::connect_callback::save_person_link(
                pool,
                proj_uuid,
                user_uuid,
                "Matrix",
                matrix_uid,
                "",
                &json!({ "userId": matrix_uid }),
            )
            .await;
        }
    }
    let dest = oauth_state::page_url(
        &state.config,
        provider,
        &record.project_id,
        record.start_page,
        &[],
    );
    oauth_state::redirect_response(&dest)
}

pub(super) async fn matrix_appservice_transaction(
    Path((_project_id, _txn_id)): Path<(String, String)>,
) -> Response {
    Json(json!({})).into_response()
}

// ---------- Mattermost Connect / Settings / Channels / Interactive ----------

pub(super) fn parse_mattermost_connection(
    state: &PlatformDomainState,
    raw_token: &str,
    misc: &Value,
) -> Option<(String, String, String, String)> {
    let dec = decrypt_platform_secret(state, raw_token);
    let parsed = serde_json::from_str::<Value>(dec.trim()).ok();
    let access_token = parsed
        .as_ref()
        .and_then(|v| v.get("accessToken").and_then(Value::as_str))
        .map(str::to_owned)
        .unwrap_or(dec);
    let server_url = parsed
        .as_ref()
        .and_then(|v| v.get("serverUrl").and_then(Value::as_str))
        .or_else(|| misc.get("serverUrl").and_then(Value::as_str))?
        .trim()
        .trim_end_matches('/')
        .to_owned();
    let team_id = parsed
        .as_ref()
        .and_then(|v| v.get("teamId").and_then(Value::as_str))
        .or_else(|| misc.get("teamId").and_then(Value::as_str))
        .unwrap_or("")
        .to_owned();
    let bot_user_id = parsed
        .as_ref()
        .and_then(|v| v.get("botUserId").and_then(Value::as_str))
        .or_else(|| misc.get("botUserId").and_then(Value::as_str))
        .unwrap_or("")
        .to_owned();
    if access_token.is_empty() || server_url.is_empty() {
        return None;
    }
    Some((server_url, access_token, team_id, bot_user_id))
}

pub(super) async fn mattermost_list_teams(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let payload = parse_json_body(&body);
    if let Some(refused) = MATTERMOST_CONNECTING.refuse_caller(&headers, &payload) {
        return refused;
    }
    if state.store.pg_pool().is_none() {
        return MATTERMOST_CONNECTING
            .answer_with_state(&state, &headers, &HashMap::new(), &payload)
            .await;
    }
    let Some(server_url) = payload
        .get("serverUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error_response(StatusCode::BAD_REQUEST, "serverUrl is required.");
    };
    let Some(access_token) = payload
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error_response(StatusCode::BAD_REQUEST, "accessToken is required.");
    };
    let base = server_url.trim_end_matches('/');
    let policy = webhook_ssrf_policy_from_process_env();
    let me_res = pinned_json_call(
        &policy,
        Method::GET,
        &format!("{base}/api/v4/users/me"),
        Some(access_token),
        None,
        None,
    )
    .await;
    let bot_user_id = match me_res {
        Ok((st, val)) if st.is_success() => val
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        Ok((st, _)) => {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                format!("Mattermost rejected access token (HTTP {st})."),
            );
        }
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };
    match pinned_json_call(
        &policy,
        Method::GET,
        &format!("{base}/api/v4/users/me/teams"),
        Some(access_token),
        None,
        None,
    )
    .await
    {
        Ok((st, val)) if st.is_success() => {
            let teams: Vec<Value> = val
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|t| {
                            Some(json!({
                                "id": t.get("id")?.as_str()?,
                                "name": t.get("display_name").or_else(|| t.get("name"))?.as_str()?,
                            }))
                        })
                        .collect()
                })
                .unwrap_or_default();
            Json(json!({ "botUserId": bot_user_id, "teams": teams })).into_response()
        }
        Ok((st, _)) => json_error_response(
            StatusCode::BAD_REQUEST,
            format!("Mattermost teams API returned HTTP {st}"),
        ),
        Err(err) => json_error_response(StatusCode::BAD_REQUEST, err),
    }
}

pub(super) async fn mattermost_connect(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let payload = parse_json_body(&body);
    if let Some(refused) = MATTERMOST_CONNECTING.refuse_caller(&headers, &payload) {
        return refused;
    }
    let Some(pool) = state.store.pg_pool() else {
        return MATTERMOST_CONNECTING
            .answer_with_state(&state, &headers, &HashMap::new(), &payload)
            .await;
    };
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let Some(server_url) = payload
        .get("serverUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error_response(StatusCode::BAD_REQUEST, "serverUrl is required.");
    };
    let Some(access_token) = payload
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error_response(StatusCode::BAD_REQUEST, "accessToken is required.");
    };
    let Some(team_id) = payload
        .get("teamId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error_response(StatusCode::BAD_REQUEST, "teamId is required.");
    };
    let base = server_url.trim_end_matches('/');
    let policy = webhook_ssrf_policy_from_process_env();
    let bot_user_id = match pinned_json_call(
        &policy,
        Method::GET,
        &format!("{base}/api/v4/users/me"),
        Some(access_token),
        None,
        None,
    )
    .await
    {
        Ok((st, val)) if st.is_success() => val
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        Ok((st, _)) => {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                format!("Mattermost rejected access token (HTTP {st})."),
            );
        }
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };
    let team_name = payload
        .get("teamName")
        .and_then(Value::as_str)
        .unwrap_or(team_id);
    let conn_json = json!({
        "serverUrl": base,
        "accessToken": access_token,
        "teamId": team_id,
        "botUserId": bot_user_id,
    })
    .to_string();
    let encrypted = encrypt_secret(&conn_json, &state.config.encryption_secret);
    let misc = json!({
        "serverUrl": base,
        "teamId": team_id,
        "teamName": team_name,
        "botUserId": bot_user_id,
        "isDefault": true,
    });
    if let Err(err) =
        upsert_workspace_project_token(pool, project_id, "Mattermost", team_id, &encrypted, &misc)
            .await
    {
        return json_error_response(StatusCode::INTERNAL_SERVER_ERROR, err);
    }
    Json(json!({
        "connected": true,
        "teamId": team_id,
        "teamName": team_name,
        "botUserId": bot_user_id,
    }))
    .into_response()
}

pub(super) async fn mattermost_connected_teams(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    let empty = json!({});
    if let Some(refused) = MATTERMOST_OF_A_MEMBER.refuse_caller(&headers, &empty) {
        return refused;
    }
    let Some(pool) = state.store.pg_pool() else {
        return MATTERMOST_OF_A_MEMBER
            .answer_with_state(&state, &headers, &HashMap::new(), &empty)
            .await;
    };
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let rows = sqlx::query(
        r#"SELECT "_id", "workspaceProjectId", COALESCE("miscData", '{}'::jsonb) AS "miscData"
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let teams: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let id: Uuid = row.try_get("_id").unwrap_or_default();
            let team_id: String = row.try_get("workspaceProjectId").unwrap_or_default();
            let misc: Value = row.try_get("miscData").unwrap_or_else(|_| json!({}));
            json!({
                "id": id.to_string(),
                "teamId": team_id,
                "teamName": misc.get("teamName").and_then(Value::as_str).unwrap_or(&team_id),
                "serverUrl": misc.get("serverUrl").and_then(Value::as_str),
                "isDefault": misc.get("isDefault").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect();
    Json(json!({ "teams": teams })).into_response()
}

pub(super) async fn mattermost_set_default_team(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let payload = parse_json_body(&body);
    if let Some(refused) = MATTERMOST_DEFAULT_TEAM.refuse_caller(&headers, &payload) {
        return refused;
    }
    let Some(pool) = state.store.pg_pool() else {
        return MATTERMOST_DEFAULT_TEAM
            .answer_with_state(&state, &headers, &HashMap::new(), &payload)
            .await;
    };
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let Some(team_id) = payload
        .get("teamId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return json_error_response(StatusCode::BAD_REQUEST, "teamId is required.");
    };
    let _ = sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = COALESCE("miscData", '{}'::jsonb) || jsonb_build_object('isDefault', ("workspaceProjectId" = $2)),
               "updatedAt" = NOW()
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(team_id)
    .execute(pool)
    .await;
    Json(json!({ "success": true, "teamId": team_id })).into_response()
}

pub(super) async fn mattermost_list_channels(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    let empty = json!({});
    if let Some(refused) = MATTERMOST_OF_A_MEMBER.refuse_caller(&headers, &empty) {
        return refused;
    }
    let Some(pool) = state.store.pg_pool() else {
        return MATTERMOST_OF_A_MEMBER
            .answer_with_state(&state, &headers, &HashMap::new(), &empty)
            .await;
    };
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let row: Option<(String, Value)> = sqlx::query_as(
        r#"SELECT "authToken", COALESCE("miscData", '{}'::jsonb)
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL
           ORDER BY COALESCE(("miscData"->>'isDefault')::boolean, false) DESC, "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let Some((server_url, access_token, team_id, _)) =
        row.and_then(|(tok, misc)| parse_mattermost_connection(&state, &tok, &misc))
    else {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "Mattermost is not connected for this project.",
        );
    };
    let policy = webhook_ssrf_policy_from_process_env();
    let url = format!("{server_url}/api/v4/teams/{team_id}/channels?per_page=200");
    match pinned_json_call(&policy, Method::GET, &url, Some(&access_token), None, None).await {
        Ok((st, val)) if st.is_success() => {
            let channels: Vec<Value> = val
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|c| {
                            Some(json!({
                                "id": c.get("id")?.as_str()?,
                                "name": c.get("display_name").or_else(|| c.get("name"))?.as_str()?,
                            }))
                        })
                        .collect()
                })
                .unwrap_or_default();
            Json(json!({ "channels": channels })).into_response()
        }
        Ok((st, _)) => json_error_response(
            StatusCode::BAD_REQUEST,
            format!("Mattermost channels API returned HTTP {st}"),
        ),
        Err(err) => json_error_response(StatusCode::BAD_REQUEST, err),
    }
}

pub(super) async fn mattermost_test_channel(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let payload = parse_json_body(&body);
    if let Some(refused) = MATTERMOST_TEST_SEND.refuse_caller(&headers, &payload) {
        return refused;
    }
    let Some(pool) = state.store.pg_pool() else {
        return MATTERMOST_TEST_SEND
            .answer_with_state(&state, &headers, &HashMap::new(), &payload)
            .await;
    };
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let Some(channel_id) = payload
        .get("channelId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return json_error_response(StatusCode::BAD_REQUEST, "channelId is required.");
    };
    let row: Option<(String, Value)> = sqlx::query_as(
        r#"SELECT "authToken", COALESCE("miscData", '{}'::jsonb)
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL
           ORDER BY COALESCE(("miscData"->>'isDefault')::boolean, false) DESC, "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let Some((server_url, access_token, _, _)) =
        row.and_then(|(tok, misc)| parse_mattermost_connection(&state, &tok, &misc))
    else {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "Mattermost is not connected for this project.",
        );
    };
    let policy = webhook_ssrf_policy_from_process_env();
    let post_body = json!({
        "channel_id": channel_id,
        "message": "This is a test notification from OneUptime.",
    })
    .to_string();
    match pinned_json_call(
        &policy,
        Method::POST,
        &format!("{server_url}/api/v4/posts"),
        Some(&access_token),
        Some("application/json"),
        Some(Bytes::from(post_body)),
    )
    .await
    {
        Ok((st, val)) if st.is_success() => {
            Json(json!({ "ok": true, "sent": true, "postId": val.get("id") })).into_response()
        }
        Ok((st, _)) => json_error_response(
            StatusCode::BAD_REQUEST,
            format!("Mattermost post API returned HTTP {st}"),
        ),
        Err(err) => json_error_response(StatusCode::BAD_REQUEST, err),
    }
}

pub(super) async fn mattermost_account_suggestion(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    let empty = json!({});
    if let Some(refused) = MATTERMOST_OF_A_MEMBER.refuse_caller(&headers, &empty) {
        return refused;
    }
    let Some(pool) = state.store.pg_pool() else {
        return MATTERMOST_OF_A_MEMBER
            .answer_with_state(&state, &headers, &HashMap::new(), &empty)
            .await;
    };
    let (project_id, user_id) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let email: Option<String> = sqlx::query_scalar(
        r#"SELECT "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let row: Option<(String, Value)> = sqlx::query_as(
        r#"SELECT "authToken", COALESCE("miscData", '{}'::jsonb)
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    if let (Some(email_str), Some((server_url, access_token, _, _))) = (
        email,
        row.and_then(|(tok, misc)| parse_mattermost_connection(&state, &tok, &misc)),
    ) {
        let policy = webhook_ssrf_policy_from_process_env();
        let url = format!("{server_url}/api/v4/users/email/{email_str}");
        if let Ok((st, val)) =
            pinned_json_call(&policy, Method::GET, &url, Some(&access_token), None, None).await
        {
            if st.is_success() {
                return Json(json!({
                    "suggestion": {
                        "mattermostUserId": val.get("id"),
                        "username": val.get("username"),
                        "email": val.get("email"),
                    }
                }))
                .into_response();
            }
        }
    }
    Json(json!({ "suggestion": Value::Null })).into_response()
}

pub(super) async fn mattermost_sign_in_link(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let payload = parse_json_body(&body);
    if let Some(refused) = MATTERMOST_OF_A_MEMBER.refuse_caller(&headers, &payload) {
        return refused;
    }
    let Some(pool) = state.store.pg_pool() else {
        return MATTERMOST_OF_A_MEMBER
            .answer_with_state(&state, &headers, &HashMap::new(), &payload)
            .await;
    };
    let (project_id, user_id) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let Some(mm_user_id) = payload
        .get("mattermostUserId")
        .and_then(Value::as_str)
        .filter(|s| oauth_state::is_valid_mattermost_id(s))
    else {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "A valid 26-character Mattermost user ID is required.",
        );
    };
    let team_id: Option<String> = sqlx::query_scalar(
        r#"SELECT "workspaceProjectId" FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let Some(team_id) = team_id else {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "Mattermost is not connected for this project.",
        );
    };
    let mut state_payload = Map::new();
    state_payload.insert("mattermostUserId".to_owned(), json!(mm_user_id));
    state_payload.insert(
        "mattermostUsername".to_owned(),
        json!(payload
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or("")),
    );
    state_payload.insert("teamId".to_owned(), json!(team_id));
    let created = match oauth_state::create_oauth_state(
        state.oauth_state_cache.as_ref(),
        &state.config,
        &headers,
        oauth_state::WorkspaceOAuthFlow::MattermostUserSignIn,
        &project_id.to_string(),
        &user_id.to_string(),
        oauth_state::ConnectStartPage::UserSettings,
        false,
        Some(state_payload),
    )
    .await
    {
        Ok(c) => c,
        Err(err) => return json_error_response(StatusCode::INTERNAL_SERVER_ERROR, err),
    };
    let url = format!(
        "{}/api/mattermost/auth/user?state={}",
        platform_origin(&state),
        created.state
    );
    let mut resp = Json(json!({ "signInUrl": url })).into_response();
    if let Ok(val) = HeaderValue::from_str(&created.set_cookie) {
        resp.headers_mut().append(header::SET_COOKIE, val);
    }
    resp
}

/// `/mattermost/interactive`: a press of a button on a OneUptime message in Mattermost.
///
/// Mattermost signs nothing it POSTs here, so Node acted only on a press whose context
/// OneUptime had signed when it posted the message (`MattermostActionContext`), as the member
/// the presser's Mattermost account is connected to. This server posts no Mattermost message
/// with buttons and signs no context, so no press can be verified: each is answered as Node
/// answers one it cannot verify, and nothing is done.
pub(super) async fn mattermost_interactive(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let payload = parse_json_body(&body);
    MATTERMOST_PRESS
        .answer_with_state(&state, &headers, &HashMap::new(), &payload)
        .await
}

/// `/mattermost/dialog`: a form a press opened, submitted in Mattermost. Like a press, it
/// carries nothing this server signed, so nothing is done; a cancelled form is answered with
/// nothing, as Node answers it.
pub(super) async fn mattermost_dialog(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let payload = parse_json_body(&body);
    if payload.get("cancelled") == Some(&Value::Bool(true)) {
        return Json(json!({})).into_response();
    }
    MATTERMOST_DIALOG
        .answer_with_state(&state, &headers, &HashMap::new(), &payload)
        .await
}

// ---------- VideoCallConnectionAPI (/test & /zoom-transcript-reconnect) ----------

pub(super) async fn video_call_connection_test(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let payload = parse_json_body(&body);
    if let Some(refused) = VIDEO_CALL_CONNECTION_TEST.refuse_caller(&headers, &payload) {
        return refused;
    }
    let Some(pool) = state.store.pg_pool() else {
        return VIDEO_CALL_CONNECTION_TEST
            .answer_with_state(&state, &headers, &HashMap::new(), &payload)
            .await;
    };
    let Some(conn_id) = payload
        .get("videoCallConnectionId")
        .or_else(|| payload.get("connectionId"))
        .or_else(|| payload.get("_id"))
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
    else {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "videoCallConnectionId is required.",
        );
    };
    let env = EnvSource::from_process_env().unwrap_or_default();
    let live_oauth = state
        .oauth_provider
        .as_video_call_oauth()
        .cloned()
        .unwrap_or_else(|| video_call_oauth::LiveVideoCallOAuthProvider::from_env(&env));
    let store = video_call_oauth::VideoCallOAuthTokenStore::new(
        live_oauth.clone(),
        state.config.encryption_secret.clone(),
        state.config.previous_encryption_secret.clone(),
    );
    let resolved = match store
        .get_access_token(pool, conn_id, state.config.now())
        .await
    {
        Ok(tok) => tok,
        Err(err) => {
            let _ = sqlx::query(
                r#"UPDATE "VideoCallConnection"
                   SET "lastError" = $2, "lastErrorAt" = NOW(), "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(conn_id)
            .bind(&err)
            .execute(pool)
            .await;
            return json_error_response(StatusCode::BAD_REQUEST, err);
        }
    };
    let probe_url = match resolved.provider {
        video_call_oauth::VideoCallOAuthProviderKind::Zoom => {
            let base = resolved
                .api_base_url
                .as_deref()
                .unwrap_or(&live_oauth.config.zoom_api_base_url)
                .trim_end_matches('/');
            format!("{base}/users/me")
        }
        video_call_oauth::VideoCallOAuthProviderKind::GoogleMeet => {
            "https://openidconnect.googleapis.com/v1/userinfo".to_owned()
        }
        video_call_oauth::VideoCallOAuthProviderKind::MicrosoftTeams => {
            format!(
                "{}/v1.0/organization",
                live_oauth
                    .config
                    .microsoft_graph_origin
                    .trim_end_matches('/')
            )
        }
    };
    match pinned_json_call(
        &live_oauth.config.ssrf_policy,
        Method::GET,
        &probe_url,
        Some(&resolved.access_token),
        None,
        None,
    )
    .await
    {
        Ok((st, _)) if st.is_success() => {
            let _ = sqlx::query(
                r#"UPDATE "VideoCallConnection"
                   SET "lastError" = NULL, "lastErrorAt" = NULL, "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(conn_id)
            .execute(pool)
            .await;
            Json(json!({
                "ok": true,
                "provider": resolved.provider.db_value(),
                "message": format!("{} connection is working.", resolved.provider.display_name()),
            }))
            .into_response()
        }
        Ok((st, _)) => json_error_response(
            StatusCode::BAD_REQUEST,
            format!(
                "{} connection test returned HTTP {st}.",
                resolved.provider.display_name()
            ),
        ),
        Err(err) => json_error_response(StatusCode::BAD_REQUEST, err),
    }
}

pub(super) async fn video_call_zoom_transcript_reconnect(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    let empty = json!({});
    if let Some(refused) = ZOOM_TRANSCRIPT_RECONNECT.refuse_caller(&headers, &empty) {
        return refused;
    }
    let Some(pool) = state.store.pg_pool() else {
        return ZOOM_TRANSCRIPT_RECONNECT
            .answer_with_state(&state, &headers, &HashMap::new(), &empty)
            .await;
    };
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "connectedAccount", "secrets"
           FROM "VideoCallConnection"
           WHERE "projectId" = $1
             AND "provider" = 'Zoom'
             AND "authMethod" = 'OAuth'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut needs_reconnect: Vec<Value> = Vec::new();
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let name: String = row.try_get("name").unwrap_or_default();
        let account: Option<String> = row.try_get("connectedAccount").ok().flatten();
        let secrets_raw: Option<String> = row.try_get("secrets").ok().flatten();
        let scope_str = secrets_raw
            .as_deref()
            .map(|s| decrypt_platform_secret(&state, s))
            .and_then(|plain| serde_json::from_str::<Value>(&plain).ok())
            .and_then(|v| v.get("scope").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default();
        let has_recording_scope = scope_str
            .split_whitespace()
            .any(|s| s.starts_with("cloud_recording:read"));
        if !has_recording_scope {
            needs_reconnect.push(json!({
                "connectionId": id.to_string(),
                "name": name,
                "connectedAccount": account,
            }));
        }
    }
    Json(json!({ "connections": needs_reconnect })).into_response()
}
