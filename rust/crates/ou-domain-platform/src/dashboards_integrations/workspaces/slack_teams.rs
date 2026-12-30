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
use crate::workspace_routes::bot_posts;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_notifications::teams::chats::group_chat_name;
use ou_notifications::teams::TeamsError;
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_connection::ProjectAuth;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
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
    let posts = bot_posts(&state, pool);
    let auth = match connection_of(&posts, project_id).await {
        Ok(Some(auth)) => auth,
        Ok(None) => return not_connected(),
        Err(refused) => return refused,
    };
    match posts.teams_channels(project_id, &auth, team_id).await {
        Ok(channels) => {
            let list: Vec<Value> = channels
                .into_iter()
                .map(|(id, name)| json!({ "id": id, "name": name }))
                .collect();
            Json(json!({ "channels": list })).into_response()
        }
        Err(why) => json_error_response(StatusCode::BAD_REQUEST, why),
    }
}

/// The project's connection to Microsoft Teams; none without one.
async fn connection_of(
    posts: &WorkspaceBotPosts,
    project_id: Uuid,
) -> Result<Option<ProjectAuth>, Response> {
    let auth = posts.project_auth(project_id, WorkspaceType::MicrosoftTeams);
    auth.await.map_err(|error| {
        db_error_response(
            "Failed reading the project's connection to Microsoft Teams.",
            &error,
        )
    })
}

fn not_connected() -> Response {
    json_error_response(StatusCode::BAD_REQUEST, "Microsoft Teams is not connected.")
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
    let auth = match connection_of(&bot_posts(&state, pool), project_id).await {
        Ok(auth) => auth,
        Err(refused) => return refused,
    };
    let misc = auth.as_ref().map(|auth| &auth.misc_data);
    let chats = serialize_teams_chats(&available_chats_map(misc));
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
    let posts = bot_posts(&state, pool);
    let auth = match connection_of(&posts, project_id).await {
        Ok(auth) => auth,
        Err(refused) => return refused,
    };
    let Some(auth) = auth else {
        return Json(json!({
            "chats": [],
            "chatNamePermissionDeniedChatIds": [],
            "chatNamePermissionDeniedCount": 0,
            "chatNameFailedChatIds": [],
            "chatNameFailedCount": 0,
        }))
        .into_response();
    };

    let mut chats_map = available_chats_map(Some(&auth.misc_data));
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

    if !group_chat_ids.is_empty() {
        let token = match posts.graph_token(project_id, &auth).await {
            Ok(token) => token,
            Err(why) => return json_error_response(StatusCode::BAD_REQUEST, why),
        };

        for chat_id in &group_chat_ids {
            match posts.teams_client().get_chat_topic(&token, chat_id).await {
                Ok(topic) => {
                    let Some(Value::Object(entry)) = chats_map.get_mut(chat_id) else {
                        continue;
                    };
                    let name = group_chat_name(entry, topic.as_deref());
                    let stored = |key: &str| entry.get(key).and_then(Value::as_str);
                    if stored("name") == Some(name.as_str()) && stored("topic") == topic.as_deref()
                    {
                        continue;
                    }
                    entry.insert("name".to_owned(), Value::String(name.clone()));
                    match &topic {
                        Some(topic) => entry.insert("topic".to_owned(), json!(topic)),
                        None => entry.remove("topic"),
                    };
                    renamed.insert(chat_id.clone(), (name, topic));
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
        let tenant_row_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id"
               FROM "WorkspaceProjectAuthToken"
               WHERE "workspaceType" = 'MicrosoftTeams'
                 AND "workspaceProjectId" = $1
                 AND "deletedAt" IS NULL
               ORDER BY "_id" ASC"#,
        )
        .bind(&auth.workspace_project_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        for row_id in tenant_row_ids {
            let write: Result<(), sqlx::Error> = async {
                let mut tx = pool.begin().await?;
                let locked: Option<Value> = sqlx::query_scalar(
                    r#"SELECT COALESCE("miscData", '{}'::jsonb)
                       FROM "WorkspaceProjectAuthToken"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL
                       FOR UPDATE"#,
                )
                .bind(row_id)
                .fetch_optional(&mut *tx)
                .await?;
                let Some(row_misc) = locked else {
                    return Ok(());
                };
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
                    sqlx::query(
                        r#"UPDATE "WorkspaceProjectAuthToken"
                           SET "miscData" = $1, "updatedAt" = NOW()
                           WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
                    )
                    .bind(Value::Object(misc_obj))
                    .bind(row_id)
                    .execute(&mut *tx)
                    .await?;
                    tx.commit().await?;
                }
                Ok(())
            }
            .await;
            if let Err(err) = write {
                tracing::warn!(%row_id, %err, "Failed persisting refreshed Microsoft Teams chat names.");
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
