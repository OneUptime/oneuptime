//! Mattermost workspace connect, teams, channels, account suggestion, and HMAC-verified
//! interactive / dialog routes matching Node `MattermostAPI.ts` and `MattermostActions.ts`.

use super::super::{
    dashboard_pg_service, MATTERMOST_CONNECTING, MATTERMOST_DEFAULT_TEAM, MATTERMOST_OF_A_MEMBER,
    MATTERMOST_TEST_SEND,
};
use super::{
    db_error_response, decrypt_platform_secret, extract_project_and_user_from_headers,
    json_error_response, parse_json_body, pinned_json_call, platform_origin,
    upsert_workspace_project_token, MATTERMOST_DIALOG, MATTERMOST_PRESS,
};
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_crypto::encrypt as encrypt_secret;
use ou_notifications::chat_members::{
    member_for_record, member_in_project, ChatRecordKind, ChatWorkspace, TRY_AGAIN_MESSAGE,
};
use ou_notifications::custom_channel::webhook_ssrf_policy_from_process_env;
use ou_notifications::public_note_approval::{
    is_public_note_approval_action, press_in_chat, read_public_note_approval_value,
    validate_reject_reason, PublicNotePress, PublicNotePressed, APPROVE_PUBLIC_NOTE,
    PUBLIC_NOTE_REJECT_REASON_FIELD, PUBLIC_NOTE_REJECT_REASON_MAX_LENGTH,
    SUBMIT_REJECT_PUBLIC_NOTE, UNVERIFIED_PUBLIC_NOTE_APPROVAL_MESSAGE,
};
use ou_notifications::router::{
    add_chat_record_note, assert_may_add_chat_record_note, execute_chat_record_move,
    is_chat_record_move_action,
};
use ou_notifications::webhook_target::MATTERMOST_SERVER_ADDRESS;
use ou_notifications::workspace_bot_posts::{
    encode_mattermost_dialog_state, verify_mattermost_action_press, verify_mattermost_dialog_state,
    MattermostPressedAction,
};
use ou_notifications::workspace_message_time;
use ou_notifications::{log_button_press, PressedAt};
use ou_runtime::requests::answer_unexplained;
use ou_wire::ErrorField;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

const MATTERMOST_NOT_CONNECTED_MESSAGE: &str =
    "Mattermost is not connected to this project. A Project Admin connects it under Project Settings → Workspace → Mattermost.";
const MATTERMOST_UNSUPPORTED_PRESS_MESSAGE: &str =
    "This button cannot be used in Mattermost. Open the record in OneUptime instead.";
const MATTERMOST_TEAMS_STALE_MINS: i64 = 5;
const MATTERMOST_MAX_NOTE_LENGTH: usize = 3_000;

/// Percent-encodes a single URL path segment so untrusted values (e.g., Mattermost `team_id`
/// or user email addresses containing `/`, `?`, `#`, `%`, `@`, `+`) cannot alter URL path
/// structure or inject query parameters (`R2-T3-13` / `#16394`).
pub(super) fn encode_path_segment(segment: &str) -> String {
    utf8_percent_encode(segment, NON_ALPHANUMERIC).to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MattermostTeamInfo {
    id: String,
    name: String,
    display_name: String,
}

impl MattermostTeamInfo {
    fn from_api_value(val: &Value) -> Option<Self> {
        let id = val
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_owned();
        let name = val
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_owned();
        let display_name = val
            .get("display_name")
            .or_else(|| val.get("displayName"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&name)
            .to_owned();
        Some(Self {
            id,
            name,
            display_name,
        })
    }

    fn to_stored_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "displayName": self.display_name,
        })
    }
}

#[derive(Debug, Clone)]
struct MattermostBotInfo {
    id: String,
    username: String,
    display_name: String,
    is_bot: bool,
}

impl MattermostBotInfo {
    fn from_api_value(val: &Value) -> Self {
        let id = val
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let username = val
            .get("username")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let full_name = format!(
            "{} {}",
            val.get("first_name").and_then(Value::as_str).unwrap_or(""),
            val.get("last_name").and_then(Value::as_str).unwrap_or("")
        );
        let full_name = full_name.trim();
        let display_name = if !full_name.is_empty() {
            full_name.to_owned()
        } else {
            val.get("nickname")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&username)
                .to_owned()
        };
        let is_bot = val.get("is_bot").and_then(Value::as_bool).unwrap_or(false);
        Self {
            id,
            username,
            display_name,
            is_bot,
        }
    }
}

async fn fetch_mattermost_bot(base: &str, access_token: &str) -> Result<MattermostBotInfo, String> {
    let policy = webhook_ssrf_policy_from_process_env();
    match pinned_json_call(
        &policy,
        MATTERMOST_SERVER_ADDRESS,
        Method::GET,
        &format!("{base}/api/v4/users/me"),
        Some(access_token),
        None,
        None,
    )
    .await
    {
        Ok((st, val)) if st.is_success() => Ok(MattermostBotInfo::from_api_value(&val)),
        Ok((StatusCode::UNAUTHORIZED, _)) => Err(
            "Mattermost did not accept the access token. Check that you copied the bot account's token, and that it has not been revoked."
                .to_owned(),
        ),
        Ok((st, _)) => Err(format!("Mattermost rejected access token (HTTP {st}).")),
        Err(err) => Err(err),
    }
}

async fn fetch_mattermost_teams(
    base: &str,
    access_token: &str,
) -> Result<Vec<MattermostTeamInfo>, String> {
    let policy = webhook_ssrf_policy_from_process_env();
    match pinned_json_call(
        &policy,
        MATTERMOST_SERVER_ADDRESS,
        Method::GET,
        &format!("{base}/api/v4/users/me/teams"),
        Some(access_token),
        None,
        None,
    )
    .await
    {
        Ok((st, val)) if st.is_success() => {
            let teams = val
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(MattermostTeamInfo::from_api_value)
                        .collect()
                })
                .unwrap_or_default();
            Ok(teams)
        }
        Ok((StatusCode::UNAUTHORIZED, _)) => Err(
            "Mattermost no longer accepts the bot's access token. Disconnect Mattermost and connect it again with a new token."
                .to_owned(),
        ),
        Ok((st, _)) => Err(format!("Mattermost teams API returned HTTP {st}")),
        Err(err) => Err(err),
    }
}

/// Node's `MattermostAPI.chooseTeam`: auto-selects the sole team when `teamId` is omitted on a
/// single-team server, and validates membership when `teamId` is provided.
fn choose_mattermost_team(
    teams: &[MattermostTeamInfo],
    requested_team_id: Option<&str>,
    bot_username: &str,
) -> Result<MattermostTeamInfo, String> {
    if teams.is_empty() {
        return Err(format!(
            "The bot account @{bot_username} is not a member of any team. Add it to the team OneUptime should post in, in Mattermost, then connect again."
        ));
    }
    let clean_req = requested_team_id.map(str::trim).filter(|s| !s.is_empty());
    let Some(req_id) = clean_req else {
        if let [only] = teams {
            return Ok(only.clone());
        }
        return Err(
            "The bot account is a member of more than one team. Choose the team OneUptime should post in by default."
                .to_owned(),
        );
    };
    teams
        .iter()
        .find(|t| t.id == req_id)
        .cloned()
        .ok_or_else(|| {
            format!(
                "The bot account @{bot_username} is not a member of that team. Add it to the team in Mattermost, then connect again."
            )
        })
}

fn read_stored_teams_array(misc: &Value, key: &str) -> Vec<MattermostTeamInfo> {
    misc.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(MattermostTeamInfo::from_api_value)
                .collect()
        })
        .unwrap_or_default()
}

fn merge_removed_teams(
    prev_active: &[MattermostTeamInfo],
    prev_removed: &[MattermostTeamInfo],
    live_teams: &[MattermostTeamInfo],
) -> Vec<MattermostTeamInfo> {
    let live_ids: HashSet<&str> = live_teams.iter().map(|t| t.id.as_str()).collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut removed: Vec<MattermostTeamInfo> = Vec::new();
    for team in prev_active.iter().chain(prev_removed.iter()) {
        if !live_ids.contains(team.id.as_str()) && seen.insert(team.id.clone()) {
            removed.push(team.clone());
        }
    }
    removed
}

fn describe_mattermost_teams_payload(
    workspace_project_id: &str,
    misc: &Value,
    default_team_id_override: Option<&str>,
) -> Value {
    let default_team_id = default_team_id_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            misc.get("teamId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(workspace_project_id);

    let mut teams = read_stored_teams_array(misc, "teams");
    if teams.is_empty() && !default_team_id.is_empty() {
        let name = misc
            .get("teamName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_team_id)
            .to_owned();
        let display_name = misc
            .get("teamDisplayName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&name)
            .to_owned();
        teams.push(MattermostTeamInfo {
            id: default_team_id.to_owned(),
            name,
            display_name,
        });
    }

    teams.sort_by(|a, b| {
        let a_default = a.id == default_team_id;
        let b_default = b.id == default_team_id;
        b_default
            .cmp(&a_default)
            .then_with(|| {
                a.display_name
                    .to_ascii_lowercase()
                    .cmp(&b.display_name.to_ascii_lowercase())
            })
            .then_with(|| a.id.cmp(&b.id))
    });

    let is_bot_in_default_team = teams.iter().any(|t| t.id == default_team_id);
    let removed_teams = read_stored_teams_array(misc, "removedTeams");
    let are_teams_listed = misc
        .get("teamsReadAt")
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let bot_username = misc
        .get("botUsername")
        .and_then(Value::as_str)
        .unwrap_or("");
    let server_url = misc.get("serverUrl").and_then(Value::as_str);

    let team_json: Vec<Value> = teams
        .iter()
        .map(|t| {
            json!({
                "id": t.id,
                "teamId": t.id,
                "name": t.name,
                "displayName": t.display_name,
                "teamName": t.display_name,
                "serverUrl": server_url,
                "isDefault": t.id == default_team_id,
            })
        })
        .collect();
    let removed_json: Vec<Value> = removed_teams
        .iter()
        .map(MattermostTeamInfo::to_stored_json)
        .collect();

    json!({
        "teams": team_json,
        "defaultTeamId": default_team_id,
        "isBotInDefaultTeam": is_bot_in_default_team,
        "botUsername": bot_username,
        "removedTeams": removed_json,
        "areTeamsListed": are_teams_listed,
    })
}

fn is_teams_cache_stale(misc: &Value, now: DateTime<Utc>) -> bool {
    let Some(read_at) = misc
        .get("teamsReadAt")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
    else {
        return true;
    };
    now - read_at >= ChronoDuration::minutes(MATTERMOST_TEAMS_STALE_MINS)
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
    let bot = match fetch_mattermost_bot(base, access_token).await {
        Ok(b) => b,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };
    let teams = match fetch_mattermost_teams(base, access_token).await {
        Ok(t) => t,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };
    let teams_json: Vec<Value> = teams
        .iter()
        .map(MattermostTeamInfo::to_stored_json)
        .collect();
    Json(json!({
        "bot": {
            "username": bot.username,
            "displayName": bot.display_name,
            "isBot": bot.is_bot,
        },
        "botUserId": bot.id,
        "teams": teams_json,
    }))
    .into_response()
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
    let base = server_url.trim_end_matches('/');
    let bot = match fetch_mattermost_bot(base, access_token).await {
        Ok(b) => b,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };
    let teams = match fetch_mattermost_teams(base, access_token).await {
        Ok(t) => t,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };
    let requested_team_id = payload.get("teamId").and_then(Value::as_str);
    let chosen = match choose_mattermost_team(&teams, requested_team_id, &bot.username) {
        Ok(team) => team,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };

    // Keep the existing `workspaceProjectId` on reconnect if the bot is still in it (`getTeamToStoreUnder`).
    let existing_workspace_project_id: Option<String> = sqlx::query_scalar(
        r#"SELECT "workspaceProjectId" FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL
           ORDER BY "updatedAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let workspace_project_id = existing_workspace_project_id
        .filter(|stored| teams.iter().any(|t| t.id == *stored))
        .unwrap_or_else(|| chosen.id.clone());

    let conn_json = json!({
        "serverUrl": base,
        "accessToken": access_token,
        "teamId": chosen.id,
        "botUserId": bot.id,
    })
    .to_string();
    let encrypted = encrypt_secret(&conn_json, &state.config.encryption_secret);
    let now_iso = state
        .config
        .now()
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    let misc = json!({
        "serverUrl": base,
        "teamId": chosen.id,
        "teamName": chosen.name,
        "teamDisplayName": chosen.display_name,
        "botUserId": bot.id,
        "botUsername": bot.username,
        "teams": teams.iter().map(MattermostTeamInfo::to_stored_json).collect::<Vec<_>>(),
        "removedTeams": [],
        "teamsReadAt": now_iso,
        "isDefault": true,
    });
    if let Err(err) = upsert_workspace_project_token(
        pool,
        project_id,
        "Mattermost",
        &workspace_project_id,
        &encrypted,
        &misc,
    )
    .await
    {
        return answer_unexplained(err, ErrorField::Message);
    }
    Json(json!({
        "connected": true,
        "teamId": chosen.id,
        "teamName": chosen.name,
        "teamDisplayName": chosen.display_name,
        "botUserId": bot.id,
        "botUsername": bot.username,
    }))
    .into_response()
}

pub(in super::super) async fn mattermost_connected_teams(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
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
    let row: Option<(Uuid, String, String, Value)> = match sqlx::query_as(
        r#"SELECT "_id", "workspaceProjectId", "authToken", COALESCE("miscData", '{}'::jsonb)
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL
           ORDER BY COALESCE(("miscData"->>'isDefault')::boolean, false) DESC, "updatedAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(row) => row,
        Err(err) => return db_error_response("Failed listing Mattermost connected teams.", &err),
    };
    let Some((row_id, workspace_project_id, raw_token, mut misc)) = row else {
        return json_error_response(StatusCode::BAD_REQUEST, MATTERMOST_NOT_CONNECTED_MESSAGE);
    };

    let force_refresh = query.get("refresh").map(String::as_str) == Some("true");
    let now = state.config.now();
    if force_refresh || is_teams_cache_stale(&misc, now) {
        if let Some((server_url, access_token, _, _)) =
            parse_mattermost_connection(&state, &raw_token, &misc)
        {
            match fetch_mattermost_teams(&server_url, &access_token).await {
                Ok(live_teams) => {
                    let prev_active = read_stored_teams_array(&misc, "teams");
                    let prev_removed = read_stored_teams_array(&misc, "removedTeams");
                    let removed = merge_removed_teams(&prev_active, &prev_removed, &live_teams);
                    let mut misc_obj = misc.as_object().cloned().unwrap_or_default();
                    misc_obj.insert(
                        "teams".to_owned(),
                        Value::Array(
                            live_teams
                                .iter()
                                .map(MattermostTeamInfo::to_stored_json)
                                .collect(),
                        ),
                    );
                    misc_obj.insert(
                        "removedTeams".to_owned(),
                        Value::Array(
                            removed
                                .iter()
                                .map(MattermostTeamInfo::to_stored_json)
                                .collect(),
                        ),
                    );
                    misc_obj.insert(
                        "teamsReadAt".to_owned(),
                        Value::String(now.to_rfc3339_opts(SecondsFormat::Millis, true)),
                    );
                    misc = Value::Object(misc_obj);
                    if let Err(err) = sqlx::query(
                        r#"UPDATE "WorkspaceProjectAuthToken"
                           SET "miscData" = $1, "updatedAt" = NOW()
                           WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
                    )
                    .bind(&misc)
                    .bind(row_id)
                    .execute(pool)
                    .await
                    {
                        tracing::warn!(%row_id, %err, "Failed persisting refreshed Mattermost teams.");
                    }
                }
                Err(err) if force_refresh => {
                    return json_error_response(StatusCode::BAD_REQUEST, err);
                }
                Err(err) => {
                    tracing::debug!(%row_id, %err, "Could not refresh stale Mattermost teams; serving cached teams.");
                }
            }
        } else if force_refresh {
            return json_error_response(StatusCode::BAD_REQUEST, MATTERMOST_NOT_CONNECTED_MESSAGE);
        }
    }

    let payload = describe_mattermost_teams_payload(&workspace_project_id, &misc, None);
    Json(payload).into_response()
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
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error_response(StatusCode::BAD_REQUEST, "Choose a Mattermost team.");
    };
    let row: Option<(Uuid, String, String, Value)> = match sqlx::query_as(
        r#"SELECT "_id", "workspaceProjectId", "authToken", COALESCE("miscData", '{}'::jsonb)
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL
           ORDER BY COALESCE(("miscData"->>'isDefault')::boolean, false) DESC, "updatedAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(row) => row,
        Err(err) => return db_error_response("Failed reading Mattermost connection.", &err),
    };
    let Some((row_id, workspace_project_id, raw_token, misc)) = row else {
        return json_error_response(StatusCode::BAD_REQUEST, MATTERMOST_NOT_CONNECTED_MESSAGE);
    };
    let Some((server_url, access_token, _, bot_user_id)) =
        parse_mattermost_connection(&state, &raw_token, &misc)
    else {
        return json_error_response(StatusCode::BAD_REQUEST, MATTERMOST_NOT_CONNECTED_MESSAGE);
    };

    let live_teams = match fetch_mattermost_teams(&server_url, &access_token).await {
        Ok(teams) => teams,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };
    let Some(chosen) = live_teams.iter().find(|t| t.id == team_id).cloned() else {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "OneUptime's bot is not a member of this Mattermost team. Add the bot to the team in Mattermost, then click Refresh.",
        );
    };

    let prev_active = read_stored_teams_array(&misc, "teams");
    let prev_removed = read_stored_teams_array(&misc, "removedTeams");
    let removed = merge_removed_teams(&prev_active, &prev_removed, &live_teams);
    let now_iso = state
        .config
        .now()
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    let mut misc_obj = misc.as_object().cloned().unwrap_or_default();
    misc_obj.insert("teamId".to_owned(), Value::String(chosen.id.clone()));
    misc_obj.insert("teamName".to_owned(), Value::String(chosen.name.clone()));
    misc_obj.insert(
        "teamDisplayName".to_owned(),
        Value::String(chosen.display_name.clone()),
    );
    misc_obj.insert(
        "teams".to_owned(),
        Value::Array(
            live_teams
                .iter()
                .map(MattermostTeamInfo::to_stored_json)
                .collect(),
        ),
    );
    misc_obj.insert(
        "removedTeams".to_owned(),
        Value::Array(
            removed
                .iter()
                .map(MattermostTeamInfo::to_stored_json)
                .collect(),
        ),
    );
    misc_obj.insert("teamsReadAt".to_owned(), Value::String(now_iso));
    misc_obj.insert("isDefault".to_owned(), Value::Bool(true));
    let updated_misc = Value::Object(misc_obj);

    let updated_conn_json = json!({
        "serverUrl": server_url,
        "accessToken": access_token,
        "teamId": chosen.id,
        "botUserId": bot_user_id,
    })
    .to_string();
    let updated_encrypted = encrypt_secret(&updated_conn_json, &state.config.encryption_secret);

    if let Err(err) = sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "authToken" = $1,
               "miscData" = $2,
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "_id" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(&updated_encrypted)
    .bind(&updated_misc)
    .bind(row_id)
    .execute(pool)
    .await
    {
        return db_error_response("Failed updating Mattermost default team.", &err);
    }

    let mut desc =
        describe_mattermost_teams_payload(&workspace_project_id, &updated_misc, Some(&chosen.id));
    if let Some(obj) = desc.as_object_mut() {
        obj.insert("success".to_owned(), Value::Bool(true));
        obj.insert("teamId".to_owned(), Value::String(chosen.id));
    }
    Json(desc).into_response()
}

pub(in super::super) async fn mattermost_list_channels(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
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
    let Some((server_url, access_token, default_team_id, _)) =
        row.and_then(|(tok, misc)| parse_mattermost_connection(&state, &tok, &misc))
    else {
        return json_error_response(StatusCode::BAD_REQUEST, MATTERMOST_NOT_CONNECTED_MESSAGE);
    };
    let effective_team_id = query
        .get("teamId")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&default_team_id);
    let policy = webhook_ssrf_policy_from_process_env();
    let encoded_team_id = encode_path_segment(effective_team_id);
    let public_url = format!("{server_url}/api/v4/teams/{encoded_team_id}/channels?per_page=200");
    let public_channels = match pinned_json_call(
        &policy,
        MATTERMOST_SERVER_ADDRESS,
        Method::GET,
        &public_url,
        Some(&access_token),
        None,
        None,
    )
    .await
    {
        Ok((st, val)) if st.is_success() => val.as_array().cloned().unwrap_or_default(),
        Ok((st, _)) => {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                format!("Mattermost channels API returned HTTP {st}"),
            );
        }
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };

    // Best-effort include private channels the bot belongs to in that team.
    let my_url = format!("{server_url}/api/v4/users/me/teams/{encoded_team_id}/channels");
    let my_channels = match pinned_json_call(
        &policy,
        MATTERMOST_SERVER_ADDRESS,
        Method::GET,
        &my_url,
        Some(&access_token),
        None,
        None,
    )
    .await
    {
        Ok((st, val)) if st.is_success() => val.as_array().cloned().unwrap_or_default(),
        _ => Vec::new(),
    };

    let mut seen: HashSet<String> = HashSet::new();
    let mut channels: Vec<(String, String, String, bool)> = Vec::new();
    for ch in public_channels.into_iter().chain(my_channels) {
        let ch_type = ch.get("type").and_then(Value::as_str).unwrap_or("O");
        if !matches!(ch_type, "O" | "P") {
            continue;
        }
        let Some(id) = ch
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let name = ch
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_owned();
        let display_name = ch
            .get("display_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&name)
            .to_owned();
        channels.push((id.to_owned(), name, display_name, ch_type == "P"));
    }
    channels.sort_by(|a, b| {
        a.2.to_ascii_lowercase()
            .cmp(&b.2.to_ascii_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    let list: Vec<Value> = channels
        .into_iter()
        .map(|(id, name, display_name, is_private)| {
            json!({
                "id": id,
                "name": name,
                "displayName": display_name,
                "isPrivate": is_private,
            })
        })
        .collect();
    Json(json!({ "channels": list })).into_response()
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
        return json_error_response(StatusCode::BAD_REQUEST, MATTERMOST_NOT_CONNECTED_MESSAGE);
    };
    let policy = webhook_ssrf_policy_from_process_env();
    let post_body = json!({
        "channel_id": channel_id,
        "message": "This is a test notification from OneUptime.",
    })
    .to_string();
    match pinned_json_call(
        &policy,
        MATTERMOST_SERVER_ADDRESS,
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
    let Some((server_url, access_token, _, _)) =
        row.and_then(|(tok, misc)| parse_mattermost_connection(&state, &tok, &misc))
    else {
        return json_error_response(StatusCode::BAD_REQUEST, MATTERMOST_NOT_CONNECTED_MESSAGE);
    };

    let mut username: Option<String> = None;
    if let Some(email_str) = email.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) {
        let policy = webhook_ssrf_policy_from_process_env();
        let encoded_email = encode_path_segment(&email_str);
        let url = format!("{server_url}/api/v4/users/email/{encoded_email}");
        if let Ok((st, val)) = pinned_json_call(
            &policy,
            MATTERMOST_SERVER_ADDRESS,
            Method::GET,
            &url,
            Some(&access_token),
            None,
            None,
        )
        .await
        {
            let is_bot = val.get("is_bot").and_then(Value::as_bool).unwrap_or(false);
            if st.is_success() && !is_bot {
                username = val
                    .get("username")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
            }
        }
    }
    Json(json!({ "username": username })).into_response()
}

fn mattermost_action_record_kind(action_id: &str) -> Option<(ChatRecordKind, &'static str)> {
    Some(match action_id {
        "AcknowledgeIncident" => (ChatRecordKind::Incident, "acknowledge this incident"),
        "ResolveIncident" => (ChatRecordKind::Incident, "resolve this incident"),
        "AcknowledgeAlert" => (ChatRecordKind::Alert, "acknowledge this alert"),
        "ResolveAlert" => (ChatRecordKind::Alert, "resolve this alert"),
        "AcknowledgeIncidentEpisode" => (
            ChatRecordKind::IncidentEpisode,
            "acknowledge this incident episode",
        ),
        "ResolveIncidentEpisode" => (
            ChatRecordKind::IncidentEpisode,
            "resolve this incident episode",
        ),
        "AcknowledgeAlertEpisode" => (
            ChatRecordKind::AlertEpisode,
            "acknowledge this alert episode",
        ),
        "ResolveAlertEpisode" => (ChatRecordKind::AlertEpisode, "resolve this alert episode"),
        "MarkAsOngoing" | "MarkScheduledMaintenanceAsOngoing" => (
            ChatRecordKind::ScheduledMaintenance,
            "mark this scheduled maintenance event as ongoing",
        ),
        "MarkAsComplete" | "MarkScheduledMaintenanceAsComplete" => (
            ChatRecordKind::ScheduledMaintenance,
            "mark this scheduled maintenance event as complete",
        ),
        "AddIncidentNote" | "ViewAddIncidentNote" | "SubmitIncidentNote" => {
            (ChatRecordKind::Incident, "add a note to this incident")
        }
        "AddAlertNote" | "ViewAddAlertNote" | "SubmitAlertNote" => {
            (ChatRecordKind::Alert, "add a private note to this alert")
        }
        _ => return None,
    })
}

fn mattermost_note_open_submit_action(action_id: &str) -> Option<(ChatRecordKind, &'static str)> {
    match action_id {
        "AddIncidentNote" | "ViewAddIncidentNote" => {
            Some((ChatRecordKind::Incident, "SubmitIncidentNote"))
        }
        "AddAlertNote" | "ViewAddAlertNote" => Some((ChatRecordKind::Alert, "SubmitAlertNote")),
        _ => None,
    }
}

/// Who sent a press or a form: their Mattermost user ID.
fn mattermost_user_of(payload: &Value) -> &str {
    payload
        .get("user_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
}

/// The Mattermost server the project is connected to, and OneUptime's token there; an error is
/// what whoever pressed is told instead.
async fn mattermost_connection_of(
    state: &PlatformDomainState,
    pool: &PgPool,
    project_id: Uuid,
) -> Result<(String, String), &'static str> {
    let row: Option<(String, Value)> = sqlx::query_as(
        r#"SELECT "authToken", COALESCE("miscData", '{}'::jsonb)
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL
           ORDER BY "updatedAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| {
        tracing::warn!(%error, "Could not read a project's Mattermost connection for a press.");
        TRY_AGAIN_MESSAGE
    })?;
    row.and_then(|(token, misc)| parse_mattermost_connection(state, &token, &misc))
        .map(|(server_url, access_token, _, _)| (server_url, access_token))
        .ok_or(MATTERMOST_NOT_CONNECTED_MESSAGE)
}

/// Hands a press on a public note's message to what decides public notes, as the member the
/// Mattermost account is connected to in the note's project: that project, and what it came to.
/// An error is what they are told instead.
async fn press_public_note(
    state: &PlatformDomainState,
    pool: &PgPool,
    payload: &Value,
    pressed: &MattermostPressedAction,
    press: PublicNotePress<'_>,
) -> Result<(Uuid, PublicNotePressed), String> {
    let value = read_public_note_approval_value(&pressed.value, &state.config.token_signing_key)
        .ok_or(UNVERIFIED_PUBLIC_NOTE_APPROVAL_MESSAGE)?;
    let workspace = ChatWorkspace::Mattermost(&pressed.team_id);
    let member = member_in_project(
        pool,
        state.auth_resolver.as_deref(),
        workspace,
        value.project_id,
        mattermost_user_of(payload),
    )
    .await
    .map_err(|refusal| refusal.text(workspace))?;
    let presses = state
        .public_note_approvals
        .as_deref()
        .ok_or(TRY_AGAIN_MESSAGE)?;
    let pressed_at = PressedAt {
        workspace: workspace.kind(),
        channel_id: payload.get("channel_id").and_then(Value::as_str),
    };
    press_in_chat(pool, presses, &member, &value, press, pressed_at)
        .await
        .map(|came_to| (value.project_id, came_to))
        .map_err(|refusal| refusal.text(workspace))
}

/// Approve or Reject pressed on a public note's message: Approve decides at once and Reject
/// opens the form that asks why, both answered only to whoever pressed.
async fn public_note_pressed(
    state: &PlatformDomainState,
    pool: &PgPool,
    payload: &Value,
    pressed: MattermostPressedAction,
) -> Response {
    let answered = |text: &str| Json(json!({ "ephemeral_text": text })).into_response();
    let press = if pressed.action_id == APPROVE_PUBLIC_NOTE {
        PublicNotePress::Approve
    } else {
        PublicNotePress::StartReject
    };
    let project_id = match press_public_note(state, pool, payload, &pressed, press).await {
        Ok((project_id, PublicNotePressed::AskForReason)) => project_id,
        Ok((_, PublicNotePressed::Decided(answer) | PublicNotePressed::Answer(answer))) => {
            return answered(&workspace_message_time::to_plain_text(answer.as_str()));
        }
        Err(refused) => return answered(&refused),
    };
    let Some(trigger_id) = payload
        .get("trigger_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return answered("Mattermost did not include a trigger ID to open the rejection form.");
    };
    let (server_url, access_token) = match mattermost_connection_of(state, pool, project_id).await {
        Ok(connection) => connection,
        Err(refused) => return answered(refused),
    };
    let Ok(dialog_state) = encode_mattermost_dialog_state(
        &state.config.token_signing_key,
        &MattermostPressedAction {
            action_id: SUBMIT_REJECT_PUBLIC_NOTE.to_owned(),
            ..pressed
        },
    ) else {
        return MATTERMOST_PRESS.unavailable_response();
    };
    let open_body = json!({
        "trigger_id": trigger_id,
        "url": format!("{}/api/mattermost/dialog", platform_origin(state)),
        "dialog": {
            "callback_id": SUBMIT_REJECT_PUBLIC_NOTE,
            "title": "Reject Public Note",
            "elements": [{
                "display_name": "Reason for rejection",
                "name": PUBLIC_NOTE_REJECT_REASON_FIELD,
                "type": "textarea",
                "max_length": PUBLIC_NOTE_REJECT_REASON_MAX_LENGTH,
                "placeholder": "Explain what needs to change before this note can be published."
            }],
            "submit_label": "Reject Note",
            "notify_on_cancel": false,
            "state": dialog_state,
        }
    });
    match pinned_json_call(
        &webhook_ssrf_policy_from_process_env(),
        MATTERMOST_SERVER_ADDRESS,
        Method::POST,
        &format!("{server_url}/api/v4/actions/dialogs/open"),
        Some(&access_token),
        Some("application/json"),
        Some(Bytes::from(open_body.to_string())),
    )
    .await
    {
        Ok((status, _)) if status.is_success() => Json(json!({})).into_response(),
        Ok((status, _)) => answered(&format!(
            "Could not open rejection form in Mattermost (HTTP {status})."
        )),
        Err(refused) => answered(&refused),
    }
}

/// The reason a public note is rejected for, sent. The form stays open while the reason is not
/// one to send; it says nothing as it closes, so what came of it is a post only they see.
async fn public_note_rejected(
    state: &PlatformDomainState,
    pool: &PgPool,
    payload: &Value,
    pressed: &MattermostPressedAction,
) -> Response {
    let given = payload
        .get("submission")
        .and_then(|submission| submission.get(PUBLIC_NOTE_REJECT_REASON_FIELD))
        .and_then(Value::as_str);
    let reason = match validate_reject_reason(given) {
        Ok(reason) => reason,
        Err(refused) => {
            return Json(json!({ "errors": { PUBLIC_NOTE_REJECT_REASON_FIELD: refused } }))
                .into_response();
        }
    };
    let press = PublicNotePress::Reject { reason: &reason };
    match press_public_note(state, pool, payload, pressed, press).await {
        Ok((
            project_id,
            PublicNotePressed::Decided(answer) | PublicNotePressed::Answer(answer),
        )) => {
            let text = workspace_message_time::to_plain_text(answer.as_str());
            if let Err(error) = tell_in_mattermost(state, pool, project_id, payload, &text).await {
                tracing::warn!(
                    error,
                    "Could not tell in Mattermost what a public note's rejection came to."
                );
            }
            Json(json!({})).into_response()
        }
        Ok((_, PublicNotePressed::AskForReason)) => Json(json!({})).into_response(),
        Err(refused) => Json(json!({ "error": refused })).into_response(),
    }
}

/// Posts `text` where the form was opened, for whoever sent it alone.
async fn tell_in_mattermost(
    state: &PlatformDomainState,
    pool: &PgPool,
    project_id: Uuid,
    payload: &Value,
    text: &str,
) -> Result<(), String> {
    let channel_id = payload
        .get("channel_id")
        .and_then(Value::as_str)
        .ok_or("the form names no channel")?;
    let (server_url, access_token) = mattermost_connection_of(state, pool, project_id).await?;
    let post = json!({
        "user_id": mattermost_user_of(payload),
        "post": { "channel_id": channel_id, "message": text }
    });
    let (status, _) = pinned_json_call(
        &webhook_ssrf_policy_from_process_env(),
        MATTERMOST_SERVER_ADDRESS,
        Method::POST,
        &format!("{server_url}/api/v4/posts/ephemeral"),
        Some(&access_token),
        Some("application/json"),
        Some(Bytes::from(post.to_string())),
    )
    .await?;
    if status.is_success() {
        Ok(())
    } else {
        Err(format!("HTTP {status}"))
    }
}

/// `/mattermost/interactive`: verifies HMAC-signed `context`, resolves the acting OneUptime
/// member via `WorkspaceUserAuthToken` in a project connected to the verified Mattermost team,
/// executes the record state transition or opens an interactive Add Note dialog via `PgService`
/// with full caller RBAC (`MattermostActions.handlePress`).
pub(in super::super) async fn mattermost_interactive(
    State(state): State<Arc<PlatformDomainState>>,
    _headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let payload = parse_json_body(&body);
    let team_id = payload.get("team_id").and_then(Value::as_str);
    let channel_id = payload.get("channel_id").and_then(Value::as_str);
    let Some(press) = verify_mattermost_action_press(
        &state.config.token_signing_key,
        payload.get("context"),
        team_id,
        channel_id,
    ) else {
        return MATTERMOST_PRESS.unavailable_response();
    };
    let Some(pool) = state.store.pg_pool() else {
        return MATTERMOST_PRESS.unavailable_response();
    };
    let mm_user_id = payload
        .get("user_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let workspace = ChatWorkspace::Mattermost(&press.team_id);
    let pressed_at = PressedAt {
        workspace: workspace.kind(),
        channel_id,
    };

    if is_public_note_approval_action(&press.action_id) {
        return public_note_pressed(&state, pool, &payload, press).await;
    }

    let Some((kind, action_label)) = mattermost_action_record_kind(&press.action_id) else {
        return Json(json!({ "ephemeral_text": MATTERMOST_UNSUPPORTED_PRESS_MESSAGE }))
            .into_response();
    };
    let Ok(record_id) = Uuid::try_parse(press.value.trim()) else {
        return Json(json!({ "ephemeral_text": "Invalid record ID." })).into_response();
    };
    let member = match member_for_record(
        pool,
        state.auth_resolver.as_deref(),
        workspace,
        mm_user_id,
        kind,
        record_id,
        action_label,
    )
    .await
    {
        Ok(member) => member,
        Err(refusal) => {
            return Json(json!({ "ephemeral_text": refusal.text(workspace) })).into_response();
        }
    };
    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));

    if is_chat_record_move_action(&press.action_id) {
        let moved = execute_chat_record_move(
            pool,
            service.as_ref(),
            &state.on_call_answers,
            &member,
            &press.action_id,
            record_id,
            Some(pressed_at),
        )
        .await;
        let answer = moved.unwrap_or_else(|refusal| refusal.text(workspace));
        return Json(json!({ "ephemeral_text": answer })).into_response();
    }

    if let Some((note_kind, submit_action)) = mattermost_note_open_submit_action(&press.action_id) {
        if let Err(refusal) = assert_may_add_chat_record_note(
            pool,
            service.as_ref(),
            &member,
            note_kind,
            record_id,
            false,
        )
        .await
        {
            return Json(json!({ "ephemeral_text": refusal.text(workspace) })).into_response();
        }
        let Some(trigger_id) = payload
            .get("trigger_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Json(json!({
                "ephemeral_text": "Mattermost did not include a trigger ID to open the note form."
            }))
            .into_response();
        };
        let connection = mattermost_connection_of(&state, pool, member.project_id).await;
        let (server_url, access_token) = match connection {
            Ok(connection) => connection,
            Err(refused) => return Json(json!({ "ephemeral_text": refused })).into_response(),
        };
        let Ok(dialog_state) = encode_mattermost_dialog_state(
            &state.config.token_signing_key,
            &MattermostPressedAction {
                team_id: press.team_id,
                channel_id: press.channel_id,
                action_id: submit_action.to_owned(),
                value: record_id.to_string(),
            },
        ) else {
            return MATTERMOST_PRESS.unavailable_response();
        };
        let mut elements = Vec::new();
        if note_kind == ChatRecordKind::Incident {
            elements.push(json!({
                "display_name": "Note Type",
                "name": "noteType",
                "type": "select",
                "default": "private",
                "options": [
                    { "text": "Private (Internal)", "value": "private" },
                    { "text": "Public (Status Page)", "value": "public" }
                ]
            }));
        }
        elements.push(json!({
            "display_name": "Note",
            "name": "note",
            "type": "textarea",
            "max_length": MATTERMOST_MAX_NOTE_LENGTH,
            "placeholder": "Please type in plain text or markdown."
        }));
        let dialog_url = format!("{}/api/mattermost/dialog", platform_origin(&state));
        let open_body = json!({
            "trigger_id": trigger_id,
            "url": dialog_url,
            "dialog": {
                "callback_id": submit_action,
                "title": if note_kind == ChatRecordKind::Alert { "Add Alert Note" } else { "Add Incident Note" },
                "elements": elements,
                "submit_label": "Save Note",
                "notify_on_cancel": false,
                "state": dialog_state,
            }
        })
        .to_string();
        return match pinned_json_call(
            &webhook_ssrf_policy_from_process_env(),
            MATTERMOST_SERVER_ADDRESS,
            Method::POST,
            &format!("{server_url}/api/v4/actions/dialogs/open"),
            Some(&access_token),
            Some("application/json"),
            Some(Bytes::from(open_body)),
        )
        .await
        {
            Ok((st, _)) if st.is_success() => Json(json!({})).into_response(),
            Ok((st, _)) => Json(json!({
                "ephemeral_text": format!("Could not open note form in Mattermost (HTTP {st}).")
            }))
            .into_response(),
            Err(err) => Json(json!({ "ephemeral_text": err })).into_response(),
        };
    }

    Json(json!({ "ephemeral_text": MATTERMOST_UNSUPPORTED_PRESS_MESSAGE })).into_response()
}

/// `/mattermost/dialog`: verifies HMAC-signed dialog `state`, validates submission fields, and
/// persists the note as the acting OneUptime member via `PgService` (`MattermostActions.handleDialogSubmission`).
pub(in super::super) async fn mattermost_dialog(
    State(state): State<Arc<PlatformDomainState>>,
    _headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let payload = parse_json_body(&body);
    if payload.get("cancelled") == Some(&Value::Bool(true)) {
        return Json(json!({})).into_response();
    }
    let state_str = payload.get("state").and_then(Value::as_str);
    let team_id = payload.get("team_id").and_then(Value::as_str);
    let channel_id = payload.get("channel_id").and_then(Value::as_str);
    let Some(press) = verify_mattermost_dialog_state(
        &state.config.token_signing_key,
        state_str,
        team_id,
        channel_id,
    ) else {
        return MATTERMOST_DIALOG.unavailable_response();
    };
    let Some(pool) = state.store.pg_pool() else {
        return MATTERMOST_DIALOG.unavailable_response();
    };
    let workspace = ChatWorkspace::Mattermost(&press.team_id);
    let pressed_at = PressedAt {
        workspace: workspace.kind(),
        channel_id,
    };
    if press.action_id == SUBMIT_REJECT_PUBLIC_NOTE {
        return public_note_rejected(&state, pool, &payload, &press).await;
    }
    let (kind, action_label) = match press.action_id.as_str() {
        "SubmitIncidentNote" => (ChatRecordKind::Incident, "add a note to this incident"),
        "SubmitAlertNote" => (ChatRecordKind::Alert, "add a private note to this alert"),
        _ => {
            return Json(json!({ "error": MATTERMOST_UNSUPPORTED_PRESS_MESSAGE })).into_response();
        }
    };
    let Ok(record_id) = Uuid::try_parse(press.value.trim()) else {
        return Json(json!({ "error": "Invalid record ID." })).into_response();
    };
    let submission = payload.get("submission").and_then(Value::as_object);
    let note = submission
        .and_then(|s| s.get("note"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if note.is_empty() {
        return Json(json!({ "errors": { "note": "Type the note first." } })).into_response();
    }
    if note.chars().count() > MATTERMOST_MAX_NOTE_LENGTH {
        return Json(json!({
            "errors": { "note": format!("Note is too long (maximum {MATTERMOST_MAX_NOTE_LENGTH} characters).") }
        }))
        .into_response();
    }
    let is_public = kind == ChatRecordKind::Incident
        && submission
            .and_then(|s| s.get("noteType"))
            .and_then(Value::as_str)
            .is_some_and(|v| v.eq_ignore_ascii_case("public"));
    let mm_user_id = payload
        .get("user_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let member = match member_for_record(
        pool,
        state.auth_resolver.as_deref(),
        workspace,
        mm_user_id,
        kind,
        record_id,
        action_label,
    )
    .await
    {
        Ok(member) => member,
        Err(refusal) => {
            return Json(json!({ "error": refusal.text(workspace) })).into_response();
        }
    };
    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &state)));
    match add_chat_record_note(
        pool,
        service.as_ref(),
        &member,
        kind,
        record_id,
        is_public,
        note,
    )
    .await
    {
        Ok(_) => {
            let button = if kind == ChatRecordKind::Alert {
                "add_alert_note"
            } else {
                "add_incident_note"
            };
            log_button_press(pool, &member, pressed_at, button, Some((kind, record_id))).await;
            Json(json!({})).into_response()
        }
        Err(refusal) => Json(json!({ "error": refusal.text(workspace) })).into_response(),
    }
}
