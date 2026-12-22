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
use ou_notifications::teams::TeamsError;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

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

/// Normalizes `miscData.availableChats` (whether stored as a `Record<chatId, Chat>` object or
/// a legacy JSON array) into a map keyed by `chatId`.
fn available_chats_map(misc: Option<&Value>) -> Map<String, Value> {
    let Some(raw) = misc.and_then(|m| m.get("availableChats")) else {
        return Map::new();
    };
    let mut map = Map::new();
    match raw {
        Value::Object(obj) => {
            for (key, val) in obj {
                let Some(entry) = val.as_object() else {
                    continue;
                };
                let id = entry
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(key.as_str());
                if !id.is_empty() {
                    let mut normalized = entry.clone();
                    normalized.insert("id".to_owned(), Value::String(id.to_owned()));
                    map.insert(id.to_owned(), Value::Object(normalized));
                }
            }
        }
        Value::Array(arr) => {
            for val in arr {
                let Some(entry) = val.as_object() else {
                    continue;
                };
                let Some(id) = entry
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                map.insert(id.to_owned(), Value::Object(entry.clone()));
            }
        }
        _ => {}
    }
    map
}

/// Serializes `availableChats` to the sorted JSON array expected by
/// `MicrosoftTeamsChatsCard.tsx:139` (`MicrosoftTeamsAPI.serializeChats`).
fn serialize_teams_chats(chats: &Map<String, Value>) -> Vec<Value> {
    let mut items: Vec<(String, String, String, Value)> = chats
        .iter()
        .filter_map(|(key, val)| {
            let obj = val.as_object()?;
            let id = obj
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(key.as_str())
                .to_owned();
            if id.is_empty() {
                return None;
            }
            let name = obj
                .get("name")
                .or_else(|| obj.get("topic"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_owned();
            let chat_type = obj
                .get("chatType")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("groupChat")
                .to_owned();
            let added_at = obj
                .get("addedAt")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| Value::String(s.to_owned()))
                .unwrap_or(Value::Null);
            Some((id, name, chat_type, added_at))
        })
        .collect();
    items.sort_by(|a, b| {
        a.1.to_ascii_lowercase()
            .cmp(&b.1.to_ascii_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    items
        .into_iter()
        .map(|(id, name, chat_type, added_at)| {
            json!({
                "id": id,
                "name": name,
                "chatType": chat_type,
                "addedAt": added_at,
            })
        })
        .collect()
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
    let chats = serialize_teams_chats(&available_chats_map(misc.as_ref()));
    Json(json!({ "chats": chats })).into_response()
}

/// `POST /api/microsoft-teams/chats/refresh`: re-reads each captured `groupChat` topic from
/// Microsoft Graph, updates stored chat names across the tenant's project connections, and
/// returns permission-denied / failed chat ID arrays (Node `MicrosoftTeamsAPI.ts:1857-1906`).
pub(in super::super) async fn teams_refresh_chats(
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
        return Json(json!({
            "chats": [],
            "chatNamePermissionDeniedChatIds": [],
            "chatNamePermissionDeniedCount": 0,
            "chatNameFailedChatIds": [],
            "chatNameFailedCount": 0,
        }))
        .into_response();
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
        Err(err) => return db_error_response("Failed reading Microsoft Teams chats.", &err),
    };
    let Some((tenant_id, misc)) = row else {
        return Json(json!({
            "chats": [],
            "chatNamePermissionDeniedChatIds": [],
            "chatNamePermissionDeniedCount": 0,
            "chatNameFailedChatIds": [],
            "chatNameFailedCount": 0,
        }))
        .into_response();
    };

    let mut chats_map = available_chats_map(Some(&misc));
    let group_chat_ids: Vec<String> = chats_map
        .iter()
        .filter_map(|(id, entry)| {
            let chat_type = entry
                .get("chatType")
                .and_then(Value::as_str)
                .unwrap_or("groupChat");
            (chat_type == "groupChat").then(|| id.clone())
        })
        .collect();

    let mut permission_denied_ids: Vec<String> = Vec::new();
    let mut failed_ids: Vec<String> = Vec::new();
    let mut renamed: HashMap<String, (String, Option<String>)> = HashMap::new();

    if !tenant_id.trim().is_empty() && !group_chat_ids.is_empty() {
        let (Some(cid), Some(csec)) = (
            state.teams_connect.client_id.clone(),
            state.teams_connect.client_secret.clone(),
        ) else {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                "Microsoft Teams app credentials are not configured.",
            );
        };
        let client = state.teams_connect.client();
        let graph_token = match client.get_graph_access_token(&tenant_id, &cid, &csec).await {
            Ok(tok) => tok,
            Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err.to_string()),
        };

        for chat_id in &group_chat_ids {
            match client.get_chat_topic(&graph_token, chat_id).await {
                Ok(Some(topic)) => {
                    if let Some(Value::Object(entry)) = chats_map.get_mut(chat_id) {
                        let prev_name = entry.get("name").and_then(Value::as_str).unwrap_or("");
                        let prev_topic = entry.get("topic").and_then(Value::as_str);
                        if prev_name != topic || prev_topic != Some(topic.as_str()) {
                            entry.insert("name".to_owned(), Value::String(topic.clone()));
                            entry.insert("topic".to_owned(), Value::String(topic.clone()));
                            renamed.insert(chat_id.clone(), (topic.clone(), Some(topic)));
                        }
                    }
                }
                Ok(None) => {
                    if let Some(Value::Object(entry)) = chats_map.get_mut(chat_id) {
                        if entry.remove("topic").is_some() {
                            let name = entry
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("Group chat")
                                .to_owned();
                            renamed.insert(chat_id.clone(), (name, None));
                        }
                    }
                }
                Err(TeamsError::Api {
                    status_code: 401 | 403,
                    ..
                }) => {
                    permission_denied_ids.push(chat_id.clone());
                }
                Err(_) => {
                    failed_ids.push(chat_id.clone());
                }
            }
        }
    }

    if !renamed.is_empty() {
        let tenant_rows: Vec<(Uuid, Value)> = sqlx::query_as(
            r#"SELECT "_id", COALESCE("miscData", '{}'::jsonb)
               FROM "WorkspaceProjectAuthToken"
               WHERE "workspaceType" = 'MicrosoftTeams'
                 AND "workspaceProjectId" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(&tenant_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        for (row_id, row_misc) in tenant_rows {
            let mut misc_obj = match row_misc {
                Value::Object(m) => m,
                _ => Map::new(),
            };
            let mut row_chats = available_chats_map(Some(&Value::Object(misc_obj.clone())));
            let mut changed = false;
            for (chat_id, (new_name, new_topic)) in &renamed {
                if let Some(Value::Object(entry)) = row_chats.get_mut(chat_id) {
                    entry.insert("name".to_owned(), Value::String(new_name.clone()));
                    match new_topic {
                        Some(t) => {
                            entry.insert("topic".to_owned(), Value::String(t.clone()));
                        }
                        None => {
                            entry.remove("topic");
                        }
                    }
                    changed = true;
                }
            }
            if changed {
                misc_obj.insert("availableChats".to_owned(), Value::Object(row_chats));
                if let Err(err) = sqlx::query(
                    r#"UPDATE "WorkspaceProjectAuthToken"
                       SET "miscData" = $1, "updatedAt" = NOW()
                       WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(Value::Object(misc_obj))
                .bind(row_id)
                .execute(pool)
                .await
                {
                    tracing::warn!(%row_id, %err, "Failed persisting refreshed Microsoft Teams chat names.");
                }
            }
        }
    }

    let serialized = serialize_teams_chats(&chats_map);
    let denied_count = permission_denied_ids.len();
    let failed_count = failed_ids.len();
    Json(json!({
        "chats": serialized,
        "chatNamePermissionDeniedChatIds": permission_denied_ids,
        "chatNamePermissionDeniedCount": denied_count,
        "chatNameFailedChatIds": failed_ids,
        "chatNameFailedCount": failed_count,
    }))
    .into_response()
}

/// Collects every Microsoft Teams team ID stored in `miscData.installedTeams` (both `id` and
/// `graphTeamId` / `teamsThreadId`).
fn installed_team_ids(misc: &Value) -> HashSet<String> {
    let mut ids = HashSet::new();
    let Some(obj) = misc.get("installedTeams").and_then(Value::as_object) else {
        return ids;
    };
    for (key, val) in obj {
        if !key.trim().is_empty() {
            ids.insert(key.trim().to_owned());
        }
        if let Some(entry) = val.as_object() {
            for field in ["id", "graphTeamId", "teamsThreadId"] {
                if let Some(v) = entry
                    .get(field)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    ids.insert(v.to_owned());
                }
            }
        }
    }
    ids
}

/// `POST /api/microsoft-teams/chats/test`: sends a test card to a Microsoft Teams chat only
/// after confirming that `chatId` is captured in this project's `miscData.availableChats`
/// (preventing cross-tenant proactive sends to arbitrary conversation IDs).
pub(in super::super) async fn teams_test_chat(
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
    let Some(chat_id) = payload
        .get("chatId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error_response(StatusCode::BAD_REQUEST, "chatId is required.");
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
            return db_error_response(
                "Failed reading Microsoft Teams connection for chat test.",
                &err,
            );
        }
    };
    let (Some((tenant_id, misc)), Some(cid), Some(csec)) = (
        row,
        state.teams_connect.client_id.clone(),
        state.teams_connect.client_secret.clone(),
    ) else {
        return json_error_response(StatusCode::BAD_REQUEST, "Microsoft Teams is not connected.");
    };
    let chats = available_chats_map(Some(&misc));
    let Some(chat_entry) = chats.get(chat_id) else {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "This Microsoft Teams chat is not connected to this project. Add the OneUptime app to the chat in Microsoft Teams, then try again.",
        );
    };
    let service_url = chat_entry
        .get("serviceUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            misc.get("serviceUrl")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    let client = state.teams_connect.client();
    let bot_token = match client.get_bot_access_token(&tenant_id, &cid, &csec).await {
        Ok(t) => t,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err.to_string()),
    };
    match client
        .send_proactive_card(
            service_url,
            chat_id,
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

/// `POST /api/microsoft-teams/channels/test`: sends a test card to a Microsoft Teams channel
/// only after confirming that the team and channel belong to this project's connected tenant.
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
    let Some(channel_id) = payload
        .get("channelId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error_response(StatusCode::BAD_REQUEST, "channelId is required.");
    };
    let requested_team_id = payload
        .get("teamId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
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
    let graph_token = match client.get_graph_access_token(&tenant_id, &cid, &csec).await {
        Ok(t) => t,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err.to_string()),
    };

    // Verify team & channel belong to this project's Microsoft Teams tenant before sending.
    let mut tenant_team_ids = installed_team_ids(&misc);
    if let Ok(graph_teams) = client.list_teams(&graph_token).await {
        for (tid, _) in graph_teams {
            tenant_team_ids.insert(tid);
        }
    }
    let channel_verified = if let Some(tid) = requested_team_id {
        if !tenant_team_ids.contains(tid) {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                "This Microsoft Teams team is not connected to this project.",
            );
        }
        match client.list_team_channels(&graph_token, tid).await {
            Ok(channels) => channels.iter().any(|(id, _)| id == channel_id),
            Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err.to_string()),
        }
    } else {
        let mut found = false;
        for tid in &tenant_team_ids {
            if let Ok(channels) = client.list_team_channels(&graph_token, tid).await {
                if channels.iter().any(|(id, _)| id == channel_id) {
                    found = true;
                    break;
                }
            }
        }
        found
    };
    if !channel_verified {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "This Microsoft Teams channel was not found in the project's connected Microsoft Teams organization.",
        );
    }

    let bot_token = match client.get_bot_access_token(&tenant_id, &cid, &csec).await {
        Ok(t) => t,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err.to_string()),
    };
    let service_url = misc.get("serviceUrl").and_then(Value::as_str);
    match client
        .send_proactive_card(
            service_url,
            channel_id,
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
