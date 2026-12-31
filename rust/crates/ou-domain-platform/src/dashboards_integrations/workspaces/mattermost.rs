//! Mattermost workspace connect, teams, channels, account suggestion, and HMAC-verified
//! interactive / dialog routes matching Node `MattermostAPI.ts` and `MattermostActions.ts`.

mod record_forms;

use super::super::{
    dashboard_pg_service, MATTERMOST_CONNECTING, MATTERMOST_DEFAULT_TEAM, MATTERMOST_OF_A_MEMBER,
};
use super::{
    db_error_response, decrypt_platform_secret, extract_project_and_user_from_headers,
    json_error_response, parse_json_body, pinned_json_call, platform_origin, product_name,
    server_address, typed_address, MATTERMOST_DIALOG, MATTERMOST_PRESS,
};
use crate::state::PlatformDomainState;
use crate::workspace_connecting::{Connecting, NewConnection, NotKept, StoredConnection};
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_crypto::encrypt as encrypt_secret;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::PgService;
use ou_notifications::chat_members::{
    assert_table_is_on, member_for_record, member_in_project, project_of_record, ChatMember,
    ChatRecordKind, ChatRefusal, ChatWorkspace, TRY_AGAIN_MESSAGE,
};
use ou_notifications::chat_record_moves::{RecordMove, RecordMoves};
use ou_notifications::custom_channel::webhook_ssrf_policy_from_process_env;
use ou_notifications::installation_brand;
use ou_notifications::mattermost_record_forms::MattermostForm;
use ou_notifications::mattermost_text::message_text;
use ou_notifications::public_note_approval::{
    is_public_note_approval_action, press_in_chat, read_public_note_approval_value,
    validate_reject_reason, PublicNotePress, PublicNotePressed, APPROVE_PUBLIC_NOTE,
    PUBLIC_NOTE_REJECT_REASON_FIELD, PUBLIC_NOTE_REJECT_REASON_MAX_LENGTH,
    SUBMIT_REJECT_PUBLIC_NOTE, UNVERIFIED_PUBLIC_NOTE_APPROVAL_MESSAGE,
};
use ou_notifications::router::connect_prompt_in_mattermost;
use ou_notifications::webhook_target::MATTERMOST_SERVER_ADDRESS;
use ou_notifications::workflow_approval::{
    decide_in_chat, is_workflow_approval_action, WorkflowApprovalAnswer, WorkflowApprovalChatPress,
};
use ou_notifications::workspace_bot_posts::{
    encode_mattermost_dialog_state, verify_mattermost_action_press, verify_mattermost_dialog_state,
    MattermostPressedAction,
};
use ou_notifications::workspace_message_time;
use ou_notifications::workspace_refusal::describe_mattermost_refusal;
use ou_notifications::PressedAt;
use ou_runtime::requests::answer_unexplained;
use ou_wire::ErrorField;
use parking_lot::Mutex as SyncMutex;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, LazyLock};
use uuid::Uuid;

const MATTERMOST_SEEN_DIALOG_JTI_CAP: usize = 5_000;

static MATTERMOST_SEEN_DIALOG_JTIS: LazyLock<SyncMutex<(HashSet<String>, VecDeque<String>)>> =
    LazyLock::new(|| SyncMutex::new((HashSet::new(), VecDeque::new())));

fn consume_mattermost_dialog_jti(jti: &str) -> bool {
    let mut guard = MATTERMOST_SEEN_DIALOG_JTIS.lock();
    let (set, order) = &mut *guard;
    if set.contains(jti) {
        return false;
    }
    if order.len() >= MATTERMOST_SEEN_DIALOG_JTI_CAP {
        if let Some(oldest) = order.pop_front() {
            set.remove(&oldest);
        }
    }
    let owned = jti.to_owned();
    set.insert(owned.clone());
    order.push_back(owned);
    true
}

/// Lets a form be sent once more: nothing came of it but words about what is wrong.
fn give_back_mattermost_dialog_jti(jti: &str) {
    let mut guard = MATTERMOST_SEEN_DIALOG_JTIS.lock();
    let (set, order) = &mut *guard;
    if set.remove(jti) {
        order.retain(|seen| seen != jti);
    }
}

const MATTERMOST_NOT_CONNECTED_MESSAGE: &str =
    "Mattermost is not connected to this project. A Project Admin connects it under Project Settings → Workspace → Mattermost.";
const MATTERMOST_UNSUPPORTED_PRESS_MESSAGE: &str =
    "This button cannot be used in Mattermost. Open the record in OneUptime instead.";
const MATTERMOST_TEAMS_STALE_MINS: i64 = 5;
const MATTERMOST_MAX_URL_LENGTH: usize = 2_048;
const MATTERMOST_MAX_ACCESS_TOKEN_LENGTH: usize = 256;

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

/// A Mattermost server's address as somebody typed it ("chat.example.com",
/// "https://example.com/mattermost/"), as OneUptime calls it, or what is wrong with it.
pub(super) fn normalize_mattermost_server_url(raw: Option<&Value>) -> Result<String, &'static str> {
    let text = raw
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Please enter the address of your Mattermost server, for example https://chat.example.com.")?;
    if text.len() > MATTERMOST_MAX_URL_LENGTH {
        return Err("The Mattermost server address is too long.");
    }
    let not_an_address = "The Mattermost server address is not a valid web address. Please enter it as https://chat.example.com.";
    let parsed = typed_address(text).ok_or(not_an_address)?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err("The Mattermost server address must start with https:// or http://.");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(
            "Please enter the Mattermost server address without a user name or password in it.",
        );
    }
    server_address(&parsed).ok_or(not_an_address)
}

/// The bot's access token as somebody typed it, or what is wrong with it: never the token itself.
fn normalize_mattermost_access_token(raw: Option<&Value>) -> Result<String, &'static str> {
    let token = raw
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Please enter the access token of the Mattermost bot account.")?;
    let is_token = token.len() <= MATTERMOST_MAX_ACCESS_TOKEN_LENGTH
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    if !is_token {
        return Err(
            "The Mattermost access token is not valid. Copy the token Mattermost showed when you created it for the bot account.",
        );
    }
    Ok(token.to_owned())
}

/// The server's address and the bot's token as somebody typed them, or what is wrong with them:
/// neither is used before it can be right.
fn entered_connection(payload: &Value) -> Result<(String, String), &'static str> {
    Ok((
        normalize_mattermost_server_url(payload.get("serverUrl"))?,
        normalize_mattermost_access_token(payload.get("accessToken"))?,
    ))
}

/// What a request that came back without an answer of Mattermost's is told as, in the guide's words.
fn not_reached(why: &str) -> String {
    format!("OneUptime could not reach the Mattermost server: {why}")
}

/// What a request that the server refused is told as.
fn refused_with(status: StatusCode, answer: &Value) -> String {
    let text = |key: &str| answer.get(key).and_then(Value::as_str).unwrap_or_default();
    describe_mattermost_refusal(Some(status.as_u16()), text("id"), text("message"))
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
        Ok((st, val)) if st.is_success() => {
            let bot = MattermostBotInfo::from_api_value(&val);
            if bot.id.is_empty() {
                return Err(not_reached("the answer names no Mattermost account."));
            }
            Ok(bot)
        }
        Ok((StatusCode::UNAUTHORIZED, _)) => Err(
            "Mattermost did not accept the access token. Check that you copied the bot account's token, and that it has not been revoked."
                .to_owned(),
        ),
        Ok((st, _)) => Err(not_reached(&format!("it answered {st}."))),
        Err(err) => Err(not_reached(&err)),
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
        Ok((st, val)) => Err(refused_with(st, &val)),
        Err(err) => Err(not_reached(&err)),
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
    let (server_url, access_token) = match entered_connection(&payload) {
        Ok(entered) => entered,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };
    let bot = match fetch_mattermost_bot(&server_url, &access_token).await {
        Ok(b) => b,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };
    let teams = match fetch_mattermost_teams(&server_url, &access_token).await {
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

/// What the connection to the server at `server_url`, where the bot is in `teams`, is kept under:
/// what the project's connection to that server is kept under already, whichever team is chosen now,
/// else the team that was `chosen`. A server is known by its address or, when that has changed, by
/// the team the connection is kept under.
fn connection_kept_under(
    state: &PlatformDomainState,
    stored: Option<&StoredConnection>,
    server_url: &str,
    teams: &[MattermostTeamInfo],
    chosen: &str,
) -> String {
    let Some((stored, team_id)) = stored.and_then(|it| Some((it, it.kept_under()?))) else {
        return chosen.to_owned();
    };
    let connected_to = parse_mattermost_connection(state, &stored.auth_token, &stored.misc_data)
        .and_then(|(address, ..)| normalize_mattermost_server_url(Some(&json!(address))).ok());
    let is_same_server = teams.iter().any(|team| team.id == team_id)
        || connected_to
            .is_some_and(|address| without_scheme(&address) == without_scheme(server_url));
    let kept_under = if is_same_server { team_id } else { chosen };
    kept_under.to_owned()
}

fn without_scheme(address: &str) -> &str {
    address.split_once("://").map_or(address, |(_, rest)| rest)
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
    let (server_url, access_token) = match entered_connection(&payload) {
        Ok(entered) => entered,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };
    let bot = match fetch_mattermost_bot(&server_url, &access_token).await {
        Ok(b) => b,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };
    let teams = match fetch_mattermost_teams(&server_url, &access_token).await {
        Ok(t) => t,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };
    let requested_team_id = payload.get("teamId").and_then(Value::as_str);
    let chosen = match choose_mattermost_team(&teams, requested_team_id, &bot.username) {
        Ok(team) => team,
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };

    let conn_json = json!({
        "serverUrl": server_url,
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
        "serverUrl": server_url,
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
    let connecting = match Connecting::begin(pool, project_id, WorkspaceType::Mattermost).await {
        Ok(connecting) => connecting,
        Err(err) => return answer_unexplained(err.to_string(), ErrorField::Message),
    };
    let kept_under =
        connection_kept_under(&state, connecting.stored(), &server_url, &teams, &chosen.id);
    let new = NewConnection {
        workspace_project_id: &kept_under,
        replaces: None,
        encrypted_token: &encrypted,
        expires_at: None,
        misc_data: &misc,
    };
    match connecting.keep(&new).await {
        Ok(()) => {}
        Err(err @ NotKept::AnotherWorkspace(_)) => {
            return json_error_response(StatusCode::BAD_REQUEST, err.to_string());
        }
        Err(err) => return answer_unexplained(err.to_string(), ErrorField::Message),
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
                    let teams_read_at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
                    let write: Result<Option<Value>, sqlx::Error> = async {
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
                        let Some(fresh_misc) = locked else {
                            return Ok(None);
                        };
                        let prev_active = read_stored_teams_array(&fresh_misc, "teams");
                        let prev_removed = read_stored_teams_array(&fresh_misc, "removedTeams");
                        let removed = merge_removed_teams(&prev_active, &prev_removed, &live_teams);
                        let mut misc_obj = fresh_misc.as_object().cloned().unwrap_or_default();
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
                            Value::String(teams_read_at.clone()),
                        );
                        let updated = Value::Object(misc_obj);
                        sqlx::query(
                            r#"UPDATE "WorkspaceProjectAuthToken"
                               SET "miscData" = $1, "updatedAt" = NOW()
                               WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
                        )
                        .bind(&updated)
                        .bind(row_id)
                        .execute(&mut *tx)
                        .await?;
                        tx.commit().await?;
                        Ok(Some(updated))
                    }
                    .await;
                    match write {
                        Ok(Some(updated)) => misc = updated,
                        Ok(None) => {}
                        Err(err) => {
                            tracing::warn!(%row_id, %err, "Failed persisting refreshed Mattermost teams.");
                        }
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
/// An error is what they are told instead, first of all that the record's product is off.
async fn press_public_note(
    state: &PlatformDomainState,
    pool: &PgPool,
    payload: &Value,
    pressed: &MattermostPressedAction,
    press: PublicNotePress<'_>,
) -> Result<(Uuid, PublicNotePressed), String> {
    let value = read_public_note_approval_value(&pressed.value, &state.config.token_signing_key)
        .ok_or_else(|| installation_brand().text(UNVERIFIED_PUBLIC_NOTE_APPROVAL_MESSAGE))?;
    let workspace = ChatWorkspace::Mattermost(&pressed.team_id);
    let products = state.server_products.read().clone();
    let member = async {
        assert_table_is_on(products.as_ref(), value.kind.record_kind().table()).await?;
        let (auth, person) = (state.auth_resolver.as_deref(), mattermost_user_of(payload));
        member_in_project(pool, auth, workspace, value.project_id, person).await
    };
    let member = match member.await {
        Ok(member) => member,
        Err(refusal) => {
            return Err(refused_in(state, pool, pressed, Some(value.project_id), &refusal).await);
        }
    };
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

/// What whoever pressed a button is told when it did nothing: why, or how they connect their
/// account first in the project it is about.
async fn refused_in(
    state: &PlatformDomainState,
    pool: &PgPool,
    pressed: &MattermostPressedAction,
    project_id: Option<Uuid>,
    refusal: &ChatRefusal,
) -> String {
    let (ChatRefusal::NotConnected, Some(project_id)) = (refusal, project_id) else {
        return refusal.text(ChatWorkspace::Mattermost(&pressed.team_id));
    };
    let (base_url, product_name) = (platform_origin(state), product_name(state).await);
    let place = (pressed.team_id.as_str(), project_id);
    connect_prompt_in_mattermost(pool, &base_url, &product_name, place, &pressed.action_id).await
}

/// The same of a button of a record's message.
async fn refused(
    state: &PlatformDomainState,
    pool: &PgPool,
    pressed: &MattermostPressedAction,
    kind: ChatRecordKind,
    refusal: &ChatRefusal,
) -> String {
    let project_id = match refusal {
        ChatRefusal::NotConnected => project_of_record(pool, kind, record_of(pressed)).await,
        _ => Ok(None),
    };
    let project_id = project_id.unwrap_or_else(|error| {
        tracing::warn!(%error, "Could not read the project of a record for a press in Mattermost.");
        None
    });
    refused_in(state, pool, pressed, project_id, refusal).await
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
    let dialog = json!({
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
    });
    let sends = MattermostPressedAction {
        action_id: SUBMIT_REJECT_PUBLIC_NOTE.to_owned(),
        ..pressed
    };
    match open_dialog(state, pool, payload, project_id, &sends, dialog).await {
        Ok(()) => Json(json!({})).into_response(),
        Err(refused) => answered(&refused),
    }
}

/// Approve or Dismiss pressed on the message of a workflow's request: decides it at once, and says
/// so only to whoever pressed.
async fn workflow_request_pressed(
    state: &PlatformDomainState,
    pool: &PgPool,
    payload: &Value,
    pressed: &MattermostPressedAction,
) -> Response {
    let press = WorkflowApprovalChatPress {
        workspace: ChatWorkspace::Mattermost(&pressed.team_id),
        chat_user_id: mattermost_user_of(payload),
        channel_id: payload.get("channel_id").and_then(Value::as_str),
        value: &pressed.value,
    };
    let answer = decide_in_chat(
        pool,
        state.auth_resolver.as_deref(),
        &state.config.token_signing_key,
        state.workflow_approvals.as_deref(),
        press,
    );
    let text = match answer.await {
        WorkflowApprovalAnswer::Said(answer) => message_text(answer.as_str(), &[]),
        WorkflowApprovalAnswer::Connect { project_id } => {
            let refusal = ChatRefusal::NotConnected;
            refused_in(state, pool, pressed, Some(project_id), &refusal).await
        }
    };
    Json(json!({ "ephemeral_text": text })).into_response()
}

/// Opens `dialog` for whoever pressed a button. `sends` is what it is sent back as, signed. An
/// error is what they are told instead.
async fn open_dialog(
    state: &PlatformDomainState,
    pool: &PgPool,
    payload: &Value,
    project_id: Uuid,
    sends: &MattermostPressedAction,
    mut dialog: Value,
) -> Result<(), String> {
    let trigger_id = payload
        .get("trigger_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|trigger_id| !trigger_id.is_empty())
        .ok_or("Mattermost did not include a trigger ID to open the form.")?;
    let (server_url, access_token) = mattermost_connection_of(state, pool, project_id).await?;
    let opening_user = mattermost_user_of(payload);
    if opening_user.is_empty() {
        return Err("Mattermost did not include a user ID to open the form.".to_owned());
    }
    let signed =
        encode_mattermost_dialog_state(&state.config.token_signing_key, sends, opening_user);
    dialog["state"] = json!(signed.map_err(|error| {
        tracing::error!(
            error,
            "Could not sign what a form in Mattermost is sent back as."
        );
        TRY_AGAIN_MESSAGE
    })?);
    let asked = json!({
        "trigger_id": trigger_id,
        "url": format!("{}/api/mattermost/dialog", platform_origin(state)),
        "dialog": dialog,
    });
    let (status, _) = pinned_json_call(
        &webhook_ssrf_policy_from_process_env(),
        MATTERMOST_SERVER_ADDRESS,
        Method::POST,
        &format!("{server_url}/api/v4/actions/dialogs/open"),
        Some(&access_token),
        Some("application/json"),
        Some(Bytes::from(asked.to_string())),
    )
    .await?;
    if status.is_success() {
        Ok(())
    } else {
        Err(format!(
            "Could not open the form in Mattermost (HTTP {status})."
        ))
    }
}

/// The reason a public note is rejected for, sent. The form stays open while the reason is not
/// one to send; it says nothing as it closes, so what came of it is a post only they see.
async fn public_note_rejected(
    state: &PlatformDomainState,
    pool: &PgPool,
    payload: &Value,
    pressed: &MattermostPressedAction,
) -> Value {
    let given = payload
        .get("submission")
        .and_then(|submission| submission.get(PUBLIC_NOTE_REJECT_REASON_FIELD))
        .and_then(Value::as_str);
    let reason = match validate_reject_reason(given) {
        Ok(reason) => reason,
        Err(refused) => {
            return json!({ "errors": { PUBLIC_NOTE_REJECT_REASON_FIELD: refused } });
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
            json!({})
        }
        Ok((_, PublicNotePressed::AskForReason)) => json!({}),
        Err(refused) => json!({ "error": refused }),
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

/// Whoever pressed a button or sent a form about a record, as a member of its project.
async fn member_of_press(
    state: &PlatformDomainState,
    pool: &PgPool,
    payload: &Value,
    pressed: &MattermostPressedAction,
    kind: ChatRecordKind,
    action: &str,
) -> Result<ChatMember, ChatRefusal> {
    let products = state.server_products.read().clone();
    member_for_record(
        pool,
        state.auth_resolver.as_deref(),
        products.as_ref(),
        ChatWorkspace::Mattermost(&pressed.team_id),
        mattermost_user_of(payload),
        (kind, record_of(pressed)),
        action,
    )
    .await
}

/// The record a button or a form is about. What is no id names no record.
fn record_of(pressed: &MattermostPressedAction) -> Uuid {
    Uuid::try_parse(pressed.value.trim()).unwrap_or_default()
}

/// What records are written with: the server's own service, with every table's hooks.
fn service_of(state: &PlatformDomainState, pool: &PgPool) -> Arc<PgService> {
    let hooked = state.hooked_service.clone();
    hooked.unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)))
}

/// `/mattermost/interactive`: a button or an entry of a menu pressed under a message. Its signed
/// `context` says what it asks for, which is done as the OneUptime member that the Mattermost
/// account is connected to in the project of the record (`MattermostActions.handlePress`).
pub(in super::super) async fn mattermost_interactive(
    State(state): State<Arc<PlatformDomainState>>,
    _headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let payload = parse_json_body(&body);
    let channel_id = payload.get("channel_id").and_then(Value::as_str);
    let Some(press) = verify_mattermost_action_press(
        &state.config.token_signing_key,
        payload.get("context"),
        payload.get("team_id").and_then(Value::as_str),
        channel_id,
    ) else {
        return MATTERMOST_PRESS.unavailable_response();
    };
    let Some(pool) = state.store.pg_pool() else {
        return MATTERMOST_PRESS.unavailable_response();
    };
    if is_public_note_approval_action(&press.action_id) {
        return public_note_pressed(&state, pool, &payload, press).await;
    }
    if is_workflow_approval_action(&press.action_id) {
        return workflow_request_pressed(&state, pool, &payload, &press).await;
    }
    if let Some(form) = MattermostForm::opened_by(&press.action_id) {
        return record_forms::opened(&state, pool, &payload, press, form).await;
    }
    let answered = |text: &str| Json(json!({ "ephemeral_text": text })).into_response();
    let Some(mv) = RecordMove::of_action(&press.action_id) else {
        return answered(MATTERMOST_UNSUPPORTED_PRESS_MESSAGE);
    };
    let workspace = ChatWorkspace::Mattermost(&press.team_id);
    let moved = async {
        let action = mv.action();
        let member = member_of_press(&state, pool, &payload, &press, mv.kind(), &action).await?;
        let base_url = platform_origin(&state);
        let moves = RecordMoves {
            pool,
            service: &service_of(&state, pool),
            answers: &state.on_call_answers,
            base_url: Some(&base_url),
        };
        let pressed_at = PressedAt {
            workspace: workspace.kind(),
            channel_id,
        };
        moves
            .run(&member, &mv, record_of(&press), Some(pressed_at))
            .await
    };
    match moved.await {
        Ok(moved) => answered(&message_text(&moved.answer.markdown, &[])),
        Err(refusal) => answered(&refused(&state, pool, &press, mv.kind(), &refusal).await),
    }
}

/// `/mattermost/dialog`: a form that was sent, or closed. Its signed `state` says what it asks for
/// (`MattermostActions.handleDialogSubmission`).
pub(in super::super) async fn mattermost_dialog(
    State(state): State<Arc<PlatformDomainState>>,
    _headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let payload = parse_json_body(&body);
    if payload.get("cancelled") == Some(&Value::Bool(true)) {
        return Json(json!({})).into_response();
    }
    let text = |key: &str| payload.get(key).and_then(Value::as_str);
    let Some(verified) = verify_mattermost_dialog_state(
        &state.config.token_signing_key,
        text("state"),
        text("team_id"),
        text("channel_id"),
        text("user_id"),
    ) else {
        return MATTERMOST_DIALOG.unavailable_response();
    };
    if !consume_mattermost_dialog_jti(&verified.jti) {
        return MATTERMOST_DIALOG.unavailable_response();
    }
    let press = verified.action;
    let Some(pool) = state.store.pg_pool() else {
        return MATTERMOST_DIALOG.unavailable_response();
    };
    let answer = if press.action_id == SUBMIT_REJECT_PUBLIC_NOTE {
        public_note_rejected(&state, pool, &payload, &press).await
    } else if let Some(form) = MattermostForm::sent_as(&press.action_id) {
        record_forms::sent(&state, pool, &payload, &press, form).await
    } else {
        json!({ "error": MATTERMOST_UNSUPPORTED_PRESS_MESSAGE })
    };
    // Mattermost keeps the form open with what is wrong, in a field or elsewhere, to send it again.
    if answer.get("errors").or(answer.get("error")).is_some() {
        give_back_mattermost_dialog_jti(&verified.jti);
    }
    Json(answer).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mattermost_cache_staleness_refusal_and_empty_teams_fallback_work() {
        let now = Utc::now();
        assert!(is_teams_cache_stale(&json!({}), now));
        assert!(is_teams_cache_stale(
            &json!({ "teamsReadAt": "not-a-date" }),
            now
        ));
        let stale = (now - ChronoDuration::minutes(MATTERMOST_TEAMS_STALE_MINS))
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        assert!(is_teams_cache_stale(&json!({ "teamsReadAt": stale }), now));
        let fresh = (now - ChronoDuration::minutes(1)).to_rfc3339_opts(SecondsFormat::Millis, true);
        assert!(!is_teams_cache_stale(&json!({ "teamsReadAt": fresh }), now));

        let refused = refused_with(
            StatusCode::FORBIDDEN,
            &json!({ "id": "api.context.permissions.app_error", "message": "Forbidden" }),
        );
        assert!(!refused.is_empty());

        // When `teams` array is empty, falls back to synthesizing the default team from misc fields.
        let payload = describe_mattermost_teams_payload(
            "team-fallback",
            &json!({
                "teamName": "ops",
                "teamDisplayName": "Ops Fallback",
                "serverUrl": "https://chat.example.com",
                "botUsername": "oneuptime"
            }),
            None,
        );
        assert_eq!(payload["defaultTeamId"], json!("team-fallback"));
        assert_eq!(payload["isBotInDefaultTeam"], json!(true));
        assert_eq!(payload["areTeamsListed"], json!(false));
        assert_eq!(payload["teams"][0]["id"], json!("team-fallback"));
        assert_eq!(payload["teams"][0]["displayName"], json!("Ops Fallback"));
    }
}
