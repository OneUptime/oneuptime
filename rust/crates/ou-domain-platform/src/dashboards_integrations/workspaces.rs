use super::*;
use crate::caller_guard::{CallerGuard, Check, Envelope, Permissions, TableRead};
use crate::live_data_source::resolve_and_validate_url;
use crate::slack_connect;
use crate::slack_settings;
use crate::state::PlatformDomainState;
use crate::teams_app;
use crate::teams_connect;
use crate::video_call_oauth;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_config::EnvSource;
use ou_crypto::{constant_time_eq_bytes, decrypt_with_rotation, encrypt as encrypt_secret};
use ou_http_kit::client::{send_pinned_request_direct, RetryConfig};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_notifications::custom_channel::webhook_ssrf_policy_from_process_env;
use parking_lot::Mutex as SyncMutex;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, LazyLock};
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
    pub(crate) static MEMBER: CallerGuard = CallerGuard::sent(&[Check::Member]);

    /// A member who may manage the project's workspace connections
    /// (`WorkspaceOAuthState.MANAGE_CONNECTION_PERMISSIONS`), refused in
    /// the words of the route.
    macro_rules! managing {
        ($refusal:expr) => {
            CallerGuard::sent(&[
                Check::Member,
                Check::Permitted(Permissions::Listed(MANAGE_CONNECTION_PERMISSIONS), $refusal),
            ])
        };
    }

    /// `GET /slack/install-url`.
    pub(super) static SLACK_INSTALL: CallerGuard =
        managing!(slack_connect::SLACK_CONNECT_PERMISSION_MESSAGE);

    /// `PUT /slack/channel-cache`.
    pub(super) static SLACK_CHANNEL_CACHE: CallerGuard = managing!(SLACK_CHANNEL_CACHE_REFUSED);

    /// `PUT /slack/default-workspace`.
    pub(super) static SLACK_DEFAULT_WORKSPACE: CallerGuard =
        managing!(SLACK_DEFAULT_WORKSPACE_REFUSED);

    /// `GET /microsoft-teams/admin-consent`.
    pub(super) static TEAMS_ADMIN_CONSENT: CallerGuard = managing!(TEAMS_CONNECT_REFUSED);

    /// `POST /matrix/test` and `POST /matrix/connect`.
    pub(super) static MATRIX_CONNECTING: CallerGuard = managing!(MATRIX_CONNECT_REFUSED);

    /// `POST /slack/channels/test`, `/microsoft-teams/channels/test` and
    /// `/microsoft-teams/chats/test`.
    pub(super) static TEST_SEND: CallerGuard = CallerGuard::sent(TEST_SEND_CHECKS);
}

/// What a press of a Mattermost button, or a form it opened, is answered with when its context
/// is not one OneUptime signed (`MattermostActions.UNVERIFIED_PRESS_MESSAGE`).
pub const MATTERMOST_UNVERIFIED_PRESS: &str =
    "This button could not be verified, so nothing was done. Open the record in OneUptime instead.";

/// `/mattermost/interactive`: a press of a button in Mattermost.
pub(super) static MATTERMOST_PRESS: CallerGuard = CallerGuard {
    checks: &[],
    unavailable: MATTERMOST_UNVERIFIED_PRESS,
    envelope: Envelope::MattermostPress,
};

/// `/mattermost/dialog`: a dialog submitted in Mattermost.
pub(super) static MATTERMOST_DIALOG: CallerGuard = CallerGuard {
    checks: &[],
    unavailable: MATTERMOST_UNVERIFIED_PRESS,
    envelope: Envelope::MattermostDialog,
};

/// `VideoCallConnectionAPI`'s `/test`: whoever may create or update a
/// connection (`assertCanTest`).
pub(super) static VIDEO_CALL_CONNECTION_TEST: CallerGuard = CallerGuard::thrown(&[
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
]);

/// `VideoCallConnectionAPI`'s `/zoom-transcript-reconnect`: whoever may
/// read a connection's settings (`getSetupReadPermissions`).
pub(super) static ZOOM_TRANSCRIPT_RECONNECT: CallerGuard = CallerGuard::thrown(&[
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
]);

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

fn db_error_response(context: &str, err: &sqlx::Error) -> Response {
    tracing::error!(error = %err, "{context}");
    json_error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Internal database error.",
    )
}

/// Percent-encodes a single URL path segment so untrusted values (e.g., Mattermost `team_id`
/// or user email addresses containing `/`, `?`, `#`, `%`, `@`, `+`) cannot alter URL path
/// structure or inject query parameters (`R2-T3-13` / `#16394`).
fn encode_path_segment(segment: &str) -> String {
    utf8_percent_encode(segment, NON_ALPHANUMERIC).to_string()
}

const MATRIX_SEEN_TXN_CAP: usize = 5_000;

static MATRIX_SEEN_TRANSACTIONS: LazyLock<SyncMutex<(HashSet<String>, VecDeque<String>)>> =
    LazyLock::new(|| SyncMutex::new((HashSet::new(), VecDeque::new())));

fn record_matrix_txn_if_new(dedup_key: &str) -> bool {
    let mut guard = MATRIX_SEEN_TRANSACTIONS.lock();
    let (set, order) = &mut *guard;
    if set.contains(dedup_key) {
        return false;
    }
    if order.len() >= MATRIX_SEEN_TXN_CAP {
        if let Some(oldest) = order.pop_front() {
            set.remove(&oldest);
        }
    }
    let owned = dedup_key.to_string();
    set.insert(owned.clone());
    order.push_back(owned);
    true
}

/// Extracts Matrix Appservice `hs_token` from `Authorization: Bearer <token>` or `?access_token=`.
fn extract_matrix_hs_token(headers: &HeaderMap, query: &HashMap<String, String>) -> Option<String> {
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if auth.len() >= 7 && auth[..7].eq_ignore_ascii_case("bearer ") {
            let token = auth[7..].trim();
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }
    query
        .get("access_token")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn parse_matrix_appservice_config(
    state: &PlatformDomainState,
    raw_token: &str,
) -> (Option<String>, String) {
    let dec = decrypt_platform_secret(state, raw_token);
    let parsed = serde_json::from_str::<Value>(dec.trim()).ok();
    let hs_token = parsed
        .as_ref()
        .and_then(|v| v.get("appserviceHsToken").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let bot_user_id = parsed
        .as_ref()
        .and_then(|v| v.get("botUserId").and_then(Value::as_str))
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    (hs_token, bot_user_id)
}

/// Verifies Matrix Appservice `hs_token` in constant time (`MatrixActions.verifyHsToken`).
fn verify_matrix_hs_token(
    provided: Option<&str>,
    expected: Option<&str>,
) -> Result<(), (StatusCode, &'static str, &'static str)> {
    let Some(expected) = expected.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err((
            StatusCode::FORBIDDEN,
            "M_FORBIDDEN",
            "Matrix Appservice commands are not enabled for this project.",
        ));
    };
    let Some(provided) = provided.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err((
            StatusCode::UNAUTHORIZED,
            "M_MISSING_TOKEN",
            "Missing Appservice hs_token.",
        ));
    };
    if !constant_time_eq_bytes(provided.as_bytes(), expected.as_bytes()) {
        return Err((
            StatusCode::FORBIDDEN,
            "M_FORBIDDEN",
            "Invalid Appservice hs_token.",
        ));
    }
    Ok(())
}

fn matrix_error_response(status: StatusCode, errcode: &str, error: &str) -> Response {
    (status, Json(json!({ "errcode": errcode, "error": error }))).into_response()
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
    if let Some(refused) = workspace_callers::TEST_SEND
        .refuse_caller_with_state(&state, &headers, &HashMap::new(), &Value::Null)
        .await
    {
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
    let tenant_id: Option<String> = match sqlx::query_scalar(
        r#"SELECT "workspaceProjectId" FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(val) => val,
        Err(err) => {
            return db_error_response("Failed reading Microsoft Teams tenant connection.", &err);
        }
    };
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
    let misc: Option<Value> = match sqlx::query_scalar(
        r#"SELECT "miscData" FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(val) => val,
        Err(err) => return db_error_response("Failed reading Microsoft Teams chats.", &err),
    };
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
    if let Some(refused) = workspace_callers::TEST_SEND
        .refuse_caller_with_state(&state, &headers, &HashMap::new(), &Value::Null)
        .await
    {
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
    let row: Option<(String, Value)> = match sqlx::query_as(
        r#"SELECT "workspaceProjectId", COALESCE("miscData", '{}'::jsonb)
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(val) => val,
        Err(err) => {
            return db_error_response("Failed reading Microsoft Teams connection for test.", &err);
        }
    };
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
    let mut conn_obj = json!({
        "homeserverUrl": homeserver_url,
        "accessToken": access_token,
        "botUserId": bot_user_id,
    });
    let appservice_hs_token = payload
        .get("appserviceHsToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let appservice_configured = appservice_hs_token.is_some();
    if let Some(hs_token) = appservice_hs_token {
        if let Some(map) = conn_obj.as_object_mut() {
            map.insert(
                "appserviceHsToken".to_string(),
                Value::String(hs_token.to_string()),
            );
        }
    }
    let conn_json = conn_obj.to_string();
    let encrypted = encrypt_secret(&conn_json, &state.config.encryption_secret);
    let misc = json!({
        "homeserverUrl": homeserver_url,
        "botUserId": bot_user_id,
        "appserviceConfigured": appservice_configured,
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
        "appserviceConfigured": appservice_configured,
    }))
    .into_response()
}

pub(super) async fn matrix_appservice_transaction(
    State(state): State<Arc<PlatformDomainState>>,
    Path((raw_project_id, txn_id)): Path<(String, String)>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let raw_project_id = raw_project_id.trim();
    let txn_id = txn_id.trim();
    if raw_project_id.is_empty() || txn_id.is_empty() {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "Project ID and transaction ID are required.",
        );
    }
    let Ok(project_id) = Uuid::parse_str(raw_project_id) else {
        return json_error_response(StatusCode::BAD_REQUEST, "Invalid project ID.");
    };
    let Some(pool) = state.store.pg_pool() else {
        return matrix_error_response(
            StatusCode::FORBIDDEN,
            "M_FORBIDDEN",
            "Matrix is not connected to this project.",
        );
    };
    let raw_token: Option<String> = match sqlx::query_scalar(
        r#"SELECT "authToken"
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Matrix' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(row) => row,
        Err(err) => {
            return db_error_response(
                "Failed reading Matrix connection for appservice transaction.",
                &err,
            );
        }
    };
    let Some(raw_token) = raw_token.filter(|s| !s.trim().is_empty()) else {
        return matrix_error_response(
            StatusCode::FORBIDDEN,
            "M_FORBIDDEN",
            "Matrix is not connected to this project.",
        );
    };
    let (expected_hs_token, bot_user_id) = parse_matrix_appservice_config(&state, &raw_token);
    let provided_hs_token = extract_matrix_hs_token(&headers, &query);
    if let Err((status, errcode, message)) =
        verify_matrix_hs_token(provided_hs_token.as_deref(), expected_hs_token.as_deref())
    {
        return matrix_error_response(status, errcode, message);
    }

    let dedup_key = format!("{project_id}:{txn_id}");
    if !record_matrix_txn_if_new(&dedup_key) {
        return Json(json!({
            "processed": 0,
            "executed": 0,
            "duplicate": true,
        }))
        .into_response();
    }

    let payload = parse_json_body(&body);
    let events = payload
        .get("events")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut processed = 0usize;
    for event in events {
        let Some(room_id) = event.get("room_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(sender) = event.get("sender").and_then(Value::as_str) else {
            continue;
        };
        if !room_id.starts_with('!') || (!bot_user_id.is_empty() && sender == bot_user_id) {
            continue;
        }
        processed += 1;
    }

    Json(json!({
        "processed": processed,
        "executed": 0,
        "duplicate": false,
    }))
    .into_response()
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
        return MATTERMOST_CONNECTING.unavailable_response();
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
        return MATTERMOST_CONNECTING.unavailable_response();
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
        return MATTERMOST_OF_A_MEMBER.unavailable_response();
    };
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let rows = match sqlx::query(
        r#"SELECT "_id", "workspaceProjectId", COALESCE("miscData", '{}'::jsonb) AS "miscData"
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => return db_error_response("Failed listing Mattermost connected teams.", &err),
    };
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
        return MATTERMOST_DEFAULT_TEAM.unavailable_response();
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
    if let Err(err) = sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = COALESCE("miscData", '{}'::jsonb) || jsonb_build_object('isDefault', ("workspaceProjectId" = $2)),
               "updatedAt" = NOW()
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(team_id)
    .execute(pool)
    .await
    {
        return db_error_response("Failed updating Mattermost default team.", &err);
    }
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
        return MATTERMOST_OF_A_MEMBER.unavailable_response();
    };
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let row: Option<(String, Value)> = match sqlx::query_as(
        r#"SELECT "authToken", COALESCE("miscData", '{}'::jsonb)
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL
           ORDER BY COALESCE(("miscData"->>'isDefault')::boolean, false) DESC, "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(val) => val,
        Err(err) => {
            return db_error_response("Failed reading Mattermost connection for channels.", &err);
        }
    };
    let Some((server_url, access_token, team_id, _)) =
        row.and_then(|(tok, misc)| parse_mattermost_connection(&state, &tok, &misc))
    else {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "Mattermost is not connected for this project.",
        );
    };
    let policy = webhook_ssrf_policy_from_process_env();
    let encoded_team_id = encode_path_segment(&team_id);
    let url = format!("{server_url}/api/v4/teams/{encoded_team_id}/channels?per_page=200");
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
    if let Some(refused) = MATTERMOST_TEST_SEND
        .refuse_caller_with_state(&state, &headers, &HashMap::new(), &payload)
        .await
    {
        return refused;
    }
    let Some(pool) = state.store.pg_pool() else {
        return MATTERMOST_TEST_SEND.unavailable_response();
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
    let row: Option<(String, Value)> = match sqlx::query_as(
        r#"SELECT "authToken", COALESCE("miscData", '{}'::jsonb)
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL
           ORDER BY COALESCE(("miscData"->>'isDefault')::boolean, false) DESC, "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(val) => val,
        Err(err) => {
            return db_error_response("Failed reading Mattermost connection for test post.", &err);
        }
    };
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
        return MATTERMOST_OF_A_MEMBER.unavailable_response();
    };
    let (project_id, user_id) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let email: Option<String> = match sqlx::query_scalar(
        r#"SELECT "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    {
        Ok(val) => val,
        Err(err) => {
            return db_error_response("Failed reading user email for Mattermost suggestion.", &err);
        }
    };
    let row: Option<(String, Value)> = match sqlx::query_as(
        r#"SELECT "authToken", COALESCE("miscData", '{}'::jsonb)
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(val) => val,
        Err(err) => {
            return db_error_response("Failed reading Mattermost connection for suggestion.", &err);
        }
    };
    if let (Some(email_str), Some((server_url, access_token, _, _))) = (
        email,
        row.and_then(|(tok, misc)| parse_mattermost_connection(&state, &tok, &misc)),
    ) {
        let policy = webhook_ssrf_policy_from_process_env();
        let encoded_email = encode_path_segment(&email_str);
        let url = format!("{server_url}/api/v4/users/email/{encoded_email}");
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

/// `/mattermost/interactive`: a press of a button on a OneUptime message in Mattermost.
///
/// Mattermost signs nothing it POSTs here, so Node acted only on a press whose context
/// OneUptime had signed when it posted the message (`MattermostActionContext`), as the member
/// the presser's Mattermost account is connected to. This server posts no Mattermost message
/// with buttons and signs no context, so no press can be verified: each is answered as Node
/// answers one it cannot verify, and nothing is done.
pub(super) async fn mattermost_interactive(
    State(_state): State<Arc<PlatformDomainState>>,
    _headers: RequestHeaders,
    _body: Bytes,
) -> Response {
    MATTERMOST_PRESS.unavailable_response()
}

/// `/mattermost/dialog`: a form a press opened, submitted in Mattermost. Like a press, it
/// carries nothing this server signed, so nothing is done; a cancelled form is answered with
/// nothing, as Node answers it.
pub(super) async fn mattermost_dialog(
    State(_state): State<Arc<PlatformDomainState>>,
    _headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let payload = parse_json_body(&body);
    if payload.get("cancelled") == Some(&Value::Bool(true)) {
        return Json(json!({})).into_response();
    }
    MATTERMOST_DIALOG.unavailable_response()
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
        return VIDEO_CALL_CONNECTION_TEST.unavailable_response();
    };
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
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
    let owns_connection: Option<Uuid> = match sqlx::query_scalar(
        r#"SELECT "_id" FROM "VideoCallConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(row) => row,
        Err(err) => {
            tracing::warn!(error = %err, "Failed checking VideoCallConnection ownership.");
            return json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to verify video call connection.",
            );
        }
    };
    if owns_connection.is_none() {
        return json_error_response(StatusCode::NOT_FOUND, "Video call connection not found.");
    }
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
        .get_access_token(pool, conn_id, Some(project_id), state.config.now())
        .await
    {
        Ok(tok) => tok,
        Err(err) => {
            if let Err(db_err) = sqlx::query(
                r#"UPDATE "VideoCallConnection"
                   SET "lastError" = $3, "lastErrorAt" = NOW(), "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(conn_id)
            .bind(project_id)
            .bind(&err)
            .execute(pool)
            .await
            {
                tracing::warn!(
                    error = %db_err,
                    connection_id = %conn_id,
                    "Failed recording VideoCallConnection test error."
                );
            }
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
            if let Err(db_err) = sqlx::query(
                r#"UPDATE "VideoCallConnection"
                   SET "lastError" = NULL, "lastErrorAt" = NULL, "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(conn_id)
            .bind(project_id)
            .execute(pool)
            .await
            {
                tracing::warn!(
                    error = %db_err,
                    connection_id = %conn_id,
                    "Failed clearing VideoCallConnection test error."
                );
            }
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
        return ZOOM_TRANSCRIPT_RECONNECT.unavailable_response();
    };
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let rows = match sqlx::query(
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
    {
        Ok(rows) => rows,
        Err(err) => {
            return db_error_response(
                "Failed reading Zoom connections for transcript reconnect check.",
                &err,
            );
        }
    };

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teams_connect::TeamsConnectApp;
    use crate::video_call_oauth::{LiveVideoCallOAuthProvider, VideoCallOAuthConfig};
    use crate::{build_router, PlatformAuth};
    use axum::body::Body;
    use axum::http::Request;
    use axum::routing::{get, post, put};
    use axum::Router;
    use http_body_util::BodyExt as _;
    use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
    use ou_db_pg::{PlanType, UserPermission, UserTenantAccessPermission};
    use ou_http_kit::ssrf::AllowlistEntry;
    use parking_lot::Mutex;
    use tower::ServiceExt as _;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    struct EnvVarGuard {
        key: &'static str,
        prev: Option<String>,
    }

    impl EnvVarGuard {
        fn set(key: &'static str, value: &str) -> Self {
            let prev = std::env::var(key).ok();
            std::env::set_var(key, value);
            Self { key, prev }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            if let Some(ref prev) = self.prev {
                std::env::set_var(self.key, prev);
            } else {
                std::env::remove_var(self.key);
            }
        }
    }

    async fn call_route(
        app: &Router,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> TestResult<(StatusCode, HeaderMap, Value)> {
        let mut builder = Request::builder().method(method).uri(uri);
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        let body_bytes = match body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let resp = app.clone().oneshot(builder.body(body_bytes)?).await?;
        let status = resp.status();
        let resp_headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await?.to_bytes();
        let json_val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((status, resp_headers, json_val))
    }

    #[test]
    fn origin_decrypt_parse_and_mattermost_connection_helpers_work() {
        let mut st = PlatformDomainState::in_memory();
        st.config.http_protocol = "http://".into();
        st.config.host = "example.test/".into();
        assert_eq!(platform_origin(&st), "http://example.test");
        st.config.http_protocol = String::new();
        st.config.host = String::new();
        assert_eq!(platform_origin(&st), "https://localhost");

        let enc = encrypt_secret("my-tok", &st.config.encryption_secret);
        assert_eq!(decrypt_platform_secret(&st, &enc), "my-tok");
        assert_eq!(decrypt_platform_secret(&st, "plain-tok"), "plain-tok");
        assert_eq!(parse_json_body(&Bytes::from_static(b"not-json")), json!({}));

        // Mattermost connection parsing: JSON secret, raw token + miscData, and empty fallback
        let mm_json = encrypt_secret(
            &json!({
                "accessToken": "mm-tok",
                "serverUrl": "https://mm.test/",
                "teamId": "team-1",
                "botUserId": "bot-1"
            })
            .to_string(),
            &st.config.encryption_secret,
        );
        assert_eq!(
            parse_mattermost_connection(&st, &mm_json, &json!({})),
            Some((
                "https://mm.test".into(),
                "mm-tok".into(),
                "team-1".into(),
                "bot-1".into()
            ))
        );
        assert_eq!(
            parse_mattermost_connection(
                &st,
                "raw-tok",
                &json!({"serverUrl": "https://mm2.test/", "teamId": "t2", "botUserId": "b2"})
            ),
            Some((
                "https://mm2.test".into(),
                "raw-tok".into(),
                "t2".into(),
                "b2".into()
            ))
        );
        assert_eq!(parse_mattermost_connection(&st, "", &json!({})), None);

        // Path segment encoding and Matrix Appservice hs_token helpers (#16394 / R2-T3-13).
        assert_eq!(
            encode_path_segment("team/../../admin?x=1#frag"),
            "team%2F%2E%2E%2F%2E%2E%2Fadmin%3Fx%3D1%23frag"
        );
        assert_eq!(
            encode_path_segment("alice+ops@acme.test"),
            "alice%2Bops%40acme%2Etest"
        );

        let mut hdrs = HeaderMap::new();
        hdrs.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("bearer my-hs-token"),
        );
        assert_eq!(
            extract_matrix_hs_token(&hdrs, &HashMap::new()).as_deref(),
            Some("my-hs-token")
        );
        let q = HashMap::from([("access_token".to_string(), "query-hs-token".to_string())]);
        assert_eq!(
            extract_matrix_hs_token(&HeaderMap::new(), &q).as_deref(),
            Some("query-hs-token")
        );
        assert_eq!(
            verify_matrix_hs_token(Some("tok"), None),
            Err((
                StatusCode::FORBIDDEN,
                "M_FORBIDDEN",
                "Matrix Appservice commands are not enabled for this project.",
            ))
        );
        assert_eq!(
            verify_matrix_hs_token(None, Some("tok")),
            Err((
                StatusCode::UNAUTHORIZED,
                "M_MISSING_TOKEN",
                "Missing Appservice hs_token.",
            ))
        );
        assert_eq!(
            verify_matrix_hs_token(Some("wrong"), Some("tok")),
            Err((
                StatusCode::FORBIDDEN,
                "M_FORBIDDEN",
                "Invalid Appservice hs_token.",
            ))
        );
        assert_eq!(verify_matrix_hs_token(Some("tok"), Some("tok")), Ok(()));
    }

    #[tokio::test]
    async fn live_pg_workspace_routes_cover_slack_teams_matrix_mattermost_and_video_calls(
    ) -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let _allow_priv = EnvVarGuard::set("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true");
        let _allow_list = EnvVarGuard::set("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1");

        let matrix_dms: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let matrix_dms_hook = Arc::clone(&matrix_dms);
        let mattermost_posts: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let mattermost_posts_hook = Arc::clone(&mattermost_posts);

        // Mock upstream HTTP server emulating Matrix, Mattermost, Microsoft Teams Graph/Bot, and Zoom APIs.
        let mock_app = Router::new()
            .route(
                "/_matrix/client/v3/account/whoami",
                get(|headers: HeaderMap| async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth.contains("good-matrix") {
                        (
                            StatusCode::OK,
                            Json(json!({ "user_id": "@bot:matrix.test" })),
                        )
                    } else {
                        (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "bad token" })),
                        )
                    }
                }),
            )
            .route(
                "/_matrix/client/v3/profile/{user_id}/displayname",
                get(|| async { Json(json!({ "displayname": "Alice Matrix" })) }),
            )
            .route(
                "/_matrix/client/v3/createRoom",
                post(|| async { Json(json!({ "room_id": "!dm-room:matrix.test" })) }),
            )
            .route(
                "/_matrix/client/v3/rooms/{room_id}/send/m.room.message/{txn_id}",
                put(move |Json(body): Json<Value>| {
                    let sink = Arc::clone(&matrix_dms_hook);
                    async move {
                        if let Some(msg) = body.get("body").and_then(Value::as_str) {
                            sink.lock().push(msg.to_owned());
                        }
                        Json(json!({ "event_id": "$evt-1" }))
                    }
                }),
            )
            .route(
                "/api/v4/users/me",
                get(|headers: HeaderMap| async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth.contains("good-mm") {
                        (StatusCode::OK, Json(json!({ "id": "mm-bot-1" })))
                    } else {
                        (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "message": "denied" })),
                        )
                    }
                }),
            )
            .route(
                "/api/v4/users/me/teams",
                get(|| async {
                    Json(json!([
                        { "id": "mm-team-1", "display_name": "Ops Team" },
                        { "id": "mm-team-2", "name": "eng" }
                    ]))
                }),
            )
            .route(
                "/api/v4/teams/{team_id}/channels",
                get(|| async {
                    Json(json!([
                        { "id": "mm-ch-1", "display_name": "Alerts" }
                    ]))
                }),
            )
            .route(
                "/api/v4/channels/direct",
                post(|| async { Json(json!({ "id": "mm-dm-chan-1" })) }),
            )
            .route(
                "/api/v4/posts",
                post(move |Json(body): Json<Value>| {
                    let sink = Arc::clone(&mattermost_posts_hook);
                    async move {
                        sink.lock().push(body);
                        Json(json!({ "id": "post-123" }))
                    }
                }),
            )
            .route(
                "/api/v4/users/{user_id}",
                get(|Path(uid): Path<String>| async move {
                    Json(json!({
                        "id": uid,
                        "username": "alice",
                        "is_bot": false
                    }))
                }),
            )
            .route(
                "/api/v4/users/username/{username}",
                get(|Path(uname): Path<String>| async move {
                    Json(json!({
                        "id": "abcdefghijklmnopqrstuvwxyz",
                        "username": uname,
                        "is_bot": false
                    }))
                }),
            )
            .route(
                "/api/v4/users/email/{email}",
                get(|| async {
                    Json(json!({
                        "id": "abcdefghijklmnopqrstuvwxyz",
                        "username": "alice",
                        "email": "alice@acme.test",
                        "is_bot": false
                    }))
                }),
            )
            .route(
                "/{tenant}/oauth2/v2.0/token",
                post(|| async {
                    Json(json!({ "access_token": "ms-token-1", "expires_in": 3600 }))
                }),
            )
            .route(
                "/v1.0/teams/{team_id}/channels",
                get(|| async {
                    Json(json!({ "value": [{ "id": "19:chan1", "displayName": "General" }] }))
                }),
            )
            .route(
                "/v3/conversations/{conv_id}/activities",
                post(|| async { Json(json!({ "id": "act-99" })) }),
            )
            .route(
                "/v2/users/me",
                get(|headers: HeaderMap| async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth.contains("zoom-ok") {
                        (StatusCode::OK, Json(json!({ "id": "z1" })))
                    } else {
                        (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "message": "expired" })),
                        )
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mock_addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });
        let mock_base = format!("http://{mock_addr}");

        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let team_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Ws Routes Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("wsr-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified")
               VALUES ($1, 1, 'alice@acme.test', $2, TRUE)"#,
        )
        .bind(user_id)
        .bind(format!("alice-{}", user_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Owners', $3)"#,
        )
        .bind(team_id)
        .bind(project_id)
        .bind(format!("owners-{}", team_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(user_id)
        .execute(&pool)
        .await?;

        let resolver = Arc::new(InMemoryAuthResolver::default());
        resolver.add_project(ProjectAuthState {
            project_id: project_id.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.set_user_tenant_permissions(
            user_id.to_string(),
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let bearer_tok = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user_id.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let auth_val = format!("Bearer {bearer_tok}");
        let proj_str = project_id.to_string();
        let owner_hdrs = [
            ("authorization", auth_val.as_str()),
            ("tenantid", proj_str.as_str()),
        ];

        let loopback_policy = SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".into())],
            ..SsrfPolicy::default()
        };
        let teams_app = TeamsConnectApp {
            client_id: Some("teams-cid".into()),
            client_secret: Some("teams-csec".into()),
            sign_in_origin: mock_base.clone(),
            graph_origin: mock_base.clone(),
            ssrf_policy: loopback_policy.clone(),
            ..TeamsConnectApp::default()
        };
        let video_oauth = LiveVideoCallOAuthProvider::new(VideoCallOAuthConfig {
            zoom: Some(video_call_oauth::VideoCallAppCredentials {
                client_id: "zoom-cid".into(),
                client_secret: "zoom-csec".into(),
                tenant_id: None,
            }),
            zoom_api_base_url: format!("{mock_base}/v2"),
            microsoft_graph_origin: mock_base.clone(),
            ssrf_policy: loopback_policy.clone(),
            ..VideoCallOAuthConfig::default()
        });

        let base_pg = PlatformDomainState::in_memory();
        let pg_store = crate::pg_store::PgPlatformStore::new(pool.clone(), &base_pg.config);
        let pg_state = Arc::new(PlatformDomainState {
            store: Arc::new(pg_store),
            teams_connect: teams_app,
            oauth_provider: Arc::new(video_oauth),
            ..base_pg
        });
        let auth_resolver: Arc<dyn AuthResolver> = Arc::clone(&resolver) as Arc<dyn AuthResolver>;
        let app = build_router(
            Arc::clone(&pg_state),
            PlatformAuth::new(Arc::clone(&auth_resolver)),
        );
        let no_pg_app = build_router(
            Arc::new(PlatformDomainState::in_memory()),
            PlatformAuth::new(auth_resolver),
        );

        // 1. Slack routes: manifest, install/sign-in/channels/workspaces/default/cache/test (guard & handler pass-through)
        let (st, _, _) =
            call_route(&app, Method::GET, "/api/slack/app-manifest", &[], None).await?;
        assert_eq!(st, StatusCode::OK);
        let (st, _, _) = call_route(&app, Method::GET, "/api/slack/install-url", &[], None).await?;
        assert!(st.is_client_error());
        let (st, _, _) = call_route(&app, Method::GET, "/api/slack/sign-in-url", &[], None).await?;
        assert!(st.is_client_error());
        let (st, _, _) = call_route(
            &app,
            Method::GET,
            "/api/slack/workspaces?refresh=true",
            &owner_hdrs,
            None,
        )
        .await?;
        assert!(st.is_success() || st.is_client_error());
        let (st, _, _) = call_route(
            &app,
            Method::PUT,
            "/api/slack/default-workspace",
            &owner_hdrs,
            Some(json!({})),
        )
        .await?;
        assert!(st.is_client_error());
        let (st, _, _) =
            call_route(&app, Method::GET, "/api/slack/channels", &owner_hdrs, None).await?;
        assert!(st.is_success() || st.is_client_error());
        let (st, _, _) = call_route(
            &app,
            Method::GET,
            "/api/slack/get-all-channels",
            &owner_hdrs,
            None,
        )
        .await?;
        assert!(st.is_success() || st.is_client_error());
        let (st, _, _) = call_route(
            &app,
            Method::PUT,
            "/api/slack/channel-cache",
            &owner_hdrs,
            Some(json!({"channels": []})),
        )
        .await?;
        assert!(st.is_success() || st.is_client_error());
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/slack/channels/test",
            &owner_hdrs,
            Some(json!({})),
        )
        .await?;
        assert!(st.is_client_error());

        // 2. Microsoft Teams routes: connector-config, list_channels (missing teamId, not connected, connected!), chats, test_channel
        let (st, _, _) = call_route(
            &app,
            Method::GET,
            "/api/microsoft-teams/connector-config",
            &[],
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        let (st, _, _) = call_route(
            &app,
            Method::GET,
            "/api/microsoft-teams/channels",
            &owner_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, j) = call_route(
            &no_pg_app,
            Method::GET,
            "/api/microsoft-teams/channels?teamId=t1",
            &owner_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(j["channels"], json!([]));
        let (st, _, _) = call_route(
            &app,
            Method::GET,
            "/api/microsoft-teams/channels?teamId=t1",
            &owner_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, j) = call_route(
            &no_pg_app,
            Method::GET,
            "/api/microsoft-teams/chats",
            &owner_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(j["chats"], json!([]));
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/microsoft-teams/channels/test",
            &owner_hdrs,
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = call_route(
            &no_pg_app,
            Method::POST,
            "/api/microsoft-teams/channels/test",
            &owner_hdrs,
            Some(json!({"channelId": "c1"})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Seed Teams token -> list channels, list chats, send proactive test card succeed!
        let _tid = upsert_workspace_project_token(
            &pool,
            project_id,
            "MicrosoftTeams",
            "tenant-1",
            "tok",
            &json!({ "serviceUrl": mock_base, "availableChats": [{ "id": "chat-1" }] }),
        )
        .await?;
        // Update same token (covers existing UPDATE branch of upsert_workspace_project_token!)
        let _tid2 = upsert_workspace_project_token(
            &pool,
            project_id,
            "MicrosoftTeams",
            "tenant-1",
            "tok2",
            &json!({ "serviceUrl": mock_base, "availableChats": [{ "id": "chat-1" }] }),
        )
        .await?;
        let (st, _, j) = call_route(
            &app,
            Method::GET,
            "/api/microsoft-teams/channels?teamId=t1",
            &owner_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        assert_eq!(j["channels"][0]["id"], json!("19:chan1"));
        let (st, _, j) = call_route(
            &app,
            Method::GET,
            "/api/microsoft-teams/chats",
            &owner_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(j["chats"][0]["id"], json!("chat-1"));
        let (st, _, j) = call_route(
            &app,
            Method::POST,
            "/api/microsoft-teams/channels/test",
            &owner_hdrs,
            Some(json!({"channelId": "19:chan1"})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        assert_eq!(j["activityId"], json!("act-99"));

        // 3. Matrix routes: test (missing fields, 401, 200), connect (missing fields, 401, 200), sign-in-link, auth/user, appservice
        for bad in [json!({}), json!({"homeserverUrl": mock_base})] {
            let (st, _, _) = call_route(
                &app,
                Method::POST,
                "/api/matrix/test",
                &owner_hdrs,
                Some(bad.clone()),
            )
            .await?;
            assert_eq!(st, StatusCode::BAD_REQUEST);
            let (st, _, _) = call_route(
                &app,
                Method::POST,
                "/api/matrix/connect",
                &owner_hdrs,
                Some(bad),
            )
            .await?;
            assert_eq!(st, StatusCode::BAD_REQUEST);
        }
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/matrix/test",
            &owner_hdrs,
            Some(json!({"homeserverUrl": mock_base, "accessToken": "bad"})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, j) = call_route(
            &app,
            Method::POST,
            "/api/matrix/test",
            &owner_hdrs,
            Some(json!({"homeserverUrl": mock_base, "accessToken": "good-matrix"})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        assert_eq!(j["userId"], json!("@bot:matrix.test"));
        let (st, _, j) = call_route(
            &app,
            Method::POST,
            "/api/matrix/connect",
            &owner_hdrs,
            Some(json!({"homeserverUrl": mock_base, "accessToken": "good-matrix"})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        assert_eq!(j["connected"], json!(true));
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/matrix/sign-in-link",
            &owner_hdrs,
            Some(json!({"matrixUserId": "invalid"})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, rh, j) = call_route(
            &app,
            Method::POST,
            "/api/matrix/sign-in-link",
            &owner_hdrs,
            Some(json!({"matrixUserId": "@alice:matrix.test"})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        assert!(
            j.get("signInUrl").is_none(),
            "Matrix sign-in link must never be returned in HTTP response: {j}"
        );
        assert_eq!(j["matrixUserId"], json!("@alice:matrix.test"));
        assert_eq!(j["displayName"], json!("Alice Matrix"));
        let dm_text = matrix_dms
            .lock()
            .last()
            .cloned()
            .ok_or("expected Matrix DM containing verification link")?;
        let state_param = dm_text
            .split("/api/matrix/auth/user?state=")
            .nth(1)
            .and_then(|tail| tail.split_whitespace().next())
            .map(str::to_owned)
            .ok_or("state param in Matrix DM")?;
        let cookie_hdr = rh
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(';').next())
            .unwrap_or("")
            .to_string();
        // Invalid state -> redirect with error; valid state + cookie -> saves person link and redirects!
        let (st, _, _) = call_route(
            &app,
            Method::GET,
            "/api/matrix/auth/user?state=nope",
            &[],
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::FOUND);
        let (st, cb_hdrs, _) = call_route(
            &app,
            Method::GET,
            &format!("/api/matrix/auth/user?state={state_param}"),
            &[("cookie", cookie_hdr.as_str())],
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::FOUND);
        let loc = cb_hdrs
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(!loc.contains("error="), "unexpected error redirect: {loc}");
        // Appservice transaction fails closed with 403 M_FORBIDDEN when appserviceHsToken is unset.
        let (st, _, j) = call_route(
            &app,
            Method::PUT,
            &format!("/api/matrix/appservice/{project_id}/transactions/t-no-hs"),
            &[],
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::FORBIDDEN, "{j}");
        assert_eq!(j["errcode"], json!("M_FORBIDDEN"));

        // Reconnect Matrix with appserviceHsToken -> enforces constant-time hs_token auth & txn dedup.
        let (st, _, j) = call_route(
            &app,
            Method::POST,
            "/api/matrix/connect",
            &owner_hdrs,
            Some(json!({
                "homeserverUrl": mock_base,
                "accessToken": "good-matrix",
                "appserviceHsToken": "hs-secret-token-123"
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        let (st, _, j) = call_route(
            &app,
            Method::PUT,
            &format!("/api/matrix/appservice/{project_id}/transactions/t1"),
            &[],
            Some(json!({"events": []})),
        )
        .await?;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{j}");
        assert_eq!(j["errcode"], json!("M_MISSING_TOKEN"));
        let (st, _, j) = call_route(
            &app,
            Method::PUT,
            &format!("/api/matrix/appservice/{project_id}/transactions/t1"),
            &[("authorization", "Bearer wrong-hs-token")],
            Some(json!({"events": []})),
        )
        .await?;
        assert_eq!(st, StatusCode::FORBIDDEN, "{j}");
        assert_eq!(j["errcode"], json!("M_FORBIDDEN"));
        let (st, _, j) = call_route(
            &app,
            Method::PUT,
            &format!("/api/matrix/appservice/{project_id}/transactions/t1"),
            &[("authorization", "Bearer hs-secret-token-123")],
            Some(json!({
                "events": [
                    { "room_id": "!ops:matrix.test", "sender": "@alice:matrix.test", "type": "m.room.message" },
                    { "room_id": "!ops:matrix.test", "sender": "@bot:matrix.test", "type": "m.room.message" }
                ]
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        assert_eq!(
            j,
            json!({"processed": 1, "executed": 0, "duplicate": false})
        );
        // Replay of the same txnId with ?access_token= reports duplicate: true.
        let (st, _, j) = call_route(
            &app,
            Method::PUT,
            &format!("/api/matrix/appservice/{project_id}/transactions/t1?access_token=hs-secret-token-123"),
            &[],
            Some(json!({"events": []})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        assert_eq!(j, json!({"processed": 0, "executed": 0, "duplicate": true}));

        // 4. Mattermost routes: list_teams, connect, connected_teams, set_default_team, list_channels, test_channel, account_suggestion, sign_in_link, interactive, dialog
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/mattermost/teams",
            &owner_hdrs,
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/mattermost/teams",
            &owner_hdrs,
            Some(json!({"serverUrl": mock_base, "accessToken": "bad"})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, j) = call_route(
            &app,
            Method::POST,
            "/api/mattermost/teams",
            &owner_hdrs,
            Some(json!({"serverUrl": mock_base, "accessToken": "good-mm"})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        assert_eq!(j["teams"].as_array().map(Vec::len), Some(2));
        // Before connect -> list_channels / test_channel / sign_in_link return 400
        let (st, _, _) = call_route(
            &app,
            Method::GET,
            "/api/mattermost/channels",
            &owner_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/mattermost/channels/test",
            &owner_hdrs,
            Some(json!({"channelId": "mm-ch-1"})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/mattermost/sign-in-link",
            &owner_hdrs,
            Some(json!({"mattermostUserId": "abcdefghijklmnopqrstuvwxyz"})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        // Connect Mattermost -> all connected routes succeed!
        let (st, _, j) = call_route(
            &app,
            Method::POST,
            "/api/mattermost/connect",
            &owner_hdrs,
            Some(json!({"serverUrl": mock_base, "accessToken": "good-mm", "teamId": "mm-team-1", "teamName": "Ops Team"})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        let (st, _, j) = call_route(
            &app,
            Method::GET,
            "/api/mattermost/connected-teams",
            &owner_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(j["teams"][0]["teamId"], json!("mm-team-1"));
        let (st, _, _) = call_route(
            &app,
            Method::PUT,
            "/api/mattermost/default-team",
            &owner_hdrs,
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, j) = call_route(
            &app,
            Method::PUT,
            "/api/mattermost/default-team",
            &owner_hdrs,
            Some(json!({"teamId": "mm-team-1"})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(j["success"], json!(true));
        let (st, _, j) = call_route(
            &app,
            Method::GET,
            "/api/mattermost/channels",
            &owner_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        assert_eq!(j["channels"][0]["id"], json!("mm-ch-1"));
        let (st, _, j) = call_route(
            &app,
            Method::POST,
            "/api/mattermost/channels/test",
            &owner_hdrs,
            Some(json!({"channelId": "mm-ch-1"})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        assert_eq!(j["postId"], json!("post-123"));
        let (st, _, j) = call_route(
            &app,
            Method::GET,
            "/api/mattermost/account-suggestion",
            &owner_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        assert_eq!(j["suggestion"]["username"], json!("alice"));
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/mattermost/sign-in-link",
            &owner_hdrs,
            Some(json!({"mattermostUserId": "short"})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, j) = call_route(
            &app,
            Method::POST,
            "/api/mattermost/sign-in-link",
            &owner_hdrs,
            Some(json!({"mattermostUserId": "abcdefghijklmnopqrstuvwxyz", "username": "alice"})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        assert!(
            j.get("signInUrl").is_none(),
            "Mattermost sign-in link must never be returned in HTTP response: {j}"
        );
        assert_eq!(j["username"], json!("alice"));
        let mm_dm = mattermost_posts
            .lock()
            .last()
            .cloned()
            .ok_or("expected Mattermost DM post")?;
        assert_eq!(mm_dm["channel_id"], json!("mm-dm-chan-1"));
        assert!(mm_dm["message"]
            .as_str()
            .is_some_and(|s| s.contains("/api/mattermost/auth/user?state=")));
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/mattermost/interactive",
            &[],
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        let (st, _, j) = call_route(
            &app,
            Method::POST,
            "/api/mattermost/dialog",
            &[],
            Some(json!({"cancelled": true})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(j, json!({}));
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/mattermost/dialog",
            &[],
            Some(json!({"cancelled": false})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        // 5. VideoCallConnectionAPI: /test (missing id, missing row, Zoom ok & 401) & /zoom-transcript-reconnect
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/video-call-connection/test",
            &owner_hdrs,
            Some(json!({})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/video-call-connection/test",
            &owner_hdrs,
            Some(json!({"videoCallConnectionId": Uuid::new_v4().to_string()})),
        )
        .await?;
        assert_eq!(st, StatusCode::NOT_FOUND);

        let future_exp = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
        let ok_zoom_id = Uuid::new_v4();
        let bad_zoom_id = Uuid::new_v4();
        let ok_secrets = encrypt_secret(
            &json!({
                "accessToken": "zoom-ok-tok",
                "refreshToken": "r1",
                "accessTokenExpiresAt": future_exp,
                "scope": "meeting:write"
            })
            .to_string(),
            &pg_state.config.encryption_secret,
        );
        let bad_secrets = encrypt_secret(
            &json!({
                "accessToken": "zoom-bad-tok",
                "refreshToken": "r2",
                "accessTokenExpiresAt": future_exp,
                "scope": "meeting:write cloud_recording:read:list_user_recordings"
            })
            .to_string(),
            &pg_state.config.encryption_secret,
        );
        for (cid, name, sec) in [
            (ok_zoom_id, "Zoom Missing Scope", ok_secrets),
            (bad_zoom_id, "Zoom Has Scope", bad_secrets),
        ] {
            sqlx::query(
                r#"INSERT INTO "VideoCallConnection"
                     ("_id", "version", "projectId", "name", "provider", "authMethod", "connectedAccount", "secrets")
                   VALUES ($1, 1, $2, $3, 'Zoom', 'OAuth', 'ops@acme.test', $4)"#,
            )
            .bind(cid)
            .bind(project_id)
            .bind(name)
            .bind(sec)
            .execute(&pool)
            .await?;
        }
        let (st, _, j) = call_route(
            &app,
            Method::POST,
            "/api/video-call-connection/test",
            &owner_hdrs,
            Some(json!({"videoCallConnectionId": ok_zoom_id.to_string()})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        assert_eq!(j["ok"], json!(true));
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/video-call-connection/test",
            &owner_hdrs,
            Some(json!({"videoCallConnectionId": bad_zoom_id.to_string()})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let (st, _, j) = call_route(
            &app,
            Method::GET,
            "/api/video-call-connection/zoom-transcript-reconnect",
            &owner_hdrs,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        let conns = j["connections"].as_array().ok_or("connections")?;
        assert_eq!(conns.len(), 1);
        assert_eq!(conns[0]["connectionId"], json!(ok_zoom_id.to_string()));
        Ok(())
    }
}
