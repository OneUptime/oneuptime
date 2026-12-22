//! Mattermost workspace connect, teams, channels, account suggestion, and interactive routes.

use super::super::{
    MATTERMOST_CONNECTING, MATTERMOST_DEFAULT_TEAM, MATTERMOST_OF_A_MEMBER, MATTERMOST_TEST_SEND,
};
use super::{
    db_error_response, decrypt_platform_secret, extract_project_and_user_from_headers,
    json_error_response, parse_json_body, pinned_json_call, upsert_workspace_project_token,
    MATTERMOST_DIALOG, MATTERMOST_PRESS,
};
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_crypto::encrypt as encrypt_secret;
use ou_notifications::custom_channel::webhook_ssrf_policy_from_process_env;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Percent-encodes a single URL path segment so untrusted values (e.g., Mattermost `team_id`
/// or user email addresses containing `/`, `?`, `#`, `%`, `@`, `+`) cannot alter URL path
/// structure or inject query parameters (`R2-T3-13` / `#16394`).
pub(super) fn encode_path_segment(segment: &str) -> String {
    utf8_percent_encode(segment, NON_ALPHANUMERIC).to_string()
}

// ---------- Mattermost Connect / Settings / Channels / Interactive ----------

pub(in super::super) fn parse_mattermost_connection(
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

pub(in super::super) async fn mattermost_list_teams(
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

pub(in super::super) async fn mattermost_connect(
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

pub(in super::super) async fn mattermost_connected_teams(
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

pub(in super::super) async fn mattermost_set_default_team(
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

pub(in super::super) async fn mattermost_list_channels(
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

pub(in super::super) async fn mattermost_test_channel(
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

pub(in super::super) async fn mattermost_account_suggestion(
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
pub(in super::super) async fn mattermost_interactive(
    State(_state): State<Arc<PlatformDomainState>>,
    _headers: RequestHeaders,
    _body: Bytes,
) -> Response {
    MATTERMOST_PRESS.unavailable_response()
}

/// `/mattermost/dialog`: a form a press opened, submitted in Mattermost. Like a press, it
/// carries nothing this server signed, so nothing is done; a cancelled form is answered with
/// nothing, as Node answers it.
pub(in super::super) async fn mattermost_dialog(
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
