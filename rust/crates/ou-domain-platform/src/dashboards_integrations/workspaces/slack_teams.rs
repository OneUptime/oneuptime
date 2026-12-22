//! Slack and Microsoft Teams connect, settings, and channel routes.

use super::{
    db_error_response, extract_project_and_user_from_headers, json_error_response, parse_json_body,
    workspace_callers,
};
use crate::slack_connect;
use crate::slack_settings;
use crate::state::PlatformDomainState;
use crate::teams_app;
use crate::teams_connect;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

// ---------- Slack Connect / Settings / Channels ----------

pub(in super::super) async fn slack_app_manifest(
    State(state): State<Arc<PlatformDomainState>>,
) -> Response {
    slack_connect::app_manifest(&state)
}

pub(in super::super) async fn slack_install_url(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Some(refused) = workspace_callers::SLACK_INSTALL.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    slack_connect::install_url(&state, &headers, &query).await
}

pub(in super::super) async fn slack_sign_in_url(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    slack_connect::sign_in_url(&state, &headers, &query).await
}

pub(in super::super) async fn slack_auth_callback(
    State(state): State<Arc<PlatformDomainState>>,
    Path((project_id, user_id)): Path<(String, String)>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    slack_connect::install_callback(&state, &headers, (&project_id, &user_id), &query).await
}

pub(in super::super) async fn slack_user_auth_callback(
    State(state): State<Arc<PlatformDomainState>>,
    Path((project_id, user_id)): Path<(String, String)>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    slack_connect::sign_in_callback(&state, &headers, (&project_id, &user_id), &query).await
}

pub(in super::super) async fn slack_list_workspaces(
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

pub(in super::super) async fn slack_set_default_workspace(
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

pub(in super::super) async fn slack_list_channels(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    slack_settings::channels(&state, &headers).await
}

pub(in super::super) async fn slack_channel_cache(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    slack_settings::channel_cache(&state, &headers).await
}

pub(in super::super) async fn slack_replace_channel_cache(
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

pub(in super::super) async fn slack_test_channel(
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

pub(in super::super) async fn teams_app_manifest(
    State(state): State<Arc<PlatformDomainState>>,
) -> Response {
    teams_app::app_package(&state).await
}

pub(in super::super) async fn teams_connector_config() -> Response {
    teams_app::connector_config()
}

pub(in super::super) async fn teams_admin_consent_url(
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

pub(in super::super) async fn teams_admin_consent_callback(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    teams_connect::admin_consent_callback(&state, &headers, &query).await
}

pub(in super::super) async fn teams_sign_in_url(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    teams_connect::sign_in_url(&state, &headers, &query).await
}

pub(in super::super) async fn teams_user_auth_callback(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    teams_connect::user_sign_in_callback(&state, &headers, &query).await
}

pub(in super::super) async fn teams_list_teams(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    teams_connect::list_teams(&state, &headers).await
}

pub(in super::super) async fn teams_refresh_teams(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    teams_connect::list_teams(&state, &headers).await
}

pub(in super::super) async fn teams_list_channels(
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

pub(in super::super) async fn teams_list_chats(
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

pub(in super::super) async fn teams_test_channel(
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
