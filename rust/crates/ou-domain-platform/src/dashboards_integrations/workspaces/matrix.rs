//! Matrix workspace connect, test, and authenticated Appservice transaction routes
//! matching Node `MatrixAPI.ts` and `MatrixActions.ts`.

use super::super::dashboard_pg_service;
use super::mattermost::encode_path_segment;
use super::{
    db_error_response, decrypt_platform_secret, extract_project_and_user_from_headers,
    json_error_response, parse_json_body, pinned_json_call, upsert_workspace_project_token,
    workspace_callers,
};
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_crypto::{constant_time_eq_bytes, encrypt as encrypt_secret};
use ou_notifications::chat_members::{member_props, ChatMember, ChatRecordKind, ChatWorkspace};
use ou_notifications::custom_channel::webhook_ssrf_policy_from_process_env;
use ou_notifications::router::{add_chat_record_note, execute_chat_record_move};
use ou_notifications::webhook_target::MATRIX_HOMESERVER_ADDRESS;
use parking_lot::Mutex as SyncMutex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, LazyLock};
use uuid::Uuid;

const MATRIX_SEEN_TXN_CAP: usize = 5_000;
const MATRIX_MAX_NOTE_LENGTH: usize = 4_000;
const ACK_REACTION_KEYS: &[&str] = &["👀", "👍", "👍️"];
const RESOLVE_REACTION_KEYS: &[&str] = &["✅", "✔️", "✔"];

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
pub(super) fn extract_matrix_hs_token(
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Option<String> {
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

#[derive(Debug, Clone)]
struct MatrixAppserviceConfig {
    homeserver_url: String,
    access_token: String,
    appservice_hs_token: Option<String>,
    bot_user_id: String,
}

fn parse_matrix_appservice_config(
    state: &PlatformDomainState,
    raw_token: &str,
) -> MatrixAppserviceConfig {
    let dec = decrypt_platform_secret(state, raw_token);
    let parsed = serde_json::from_str::<Value>(dec.trim()).ok();
    let get = |key: &str| {
        parsed
            .as_ref()
            .and_then(|v| v.get(key).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    MatrixAppserviceConfig {
        homeserver_url: get("homeserverUrl")
            .unwrap_or_default()
            .trim_end_matches('/')
            .to_owned(),
        access_token: get("accessToken").unwrap_or_default(),
        appservice_hs_token: get("appserviceHsToken"),
        bot_user_id: get("botUserId").unwrap_or_default(),
    }
}

/// Verifies Matrix Appservice `hs_token` in constant time (`MatrixActions.verifyHsToken`).
pub(super) fn verify_matrix_hs_token(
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
        // A4-T3-18 (`MatrixActions.ts:199-206`, Matrix Appservice spec): wrong `hs_token`
        // returns `401 Unauthorized` with `M_UNKNOWN_TOKEN`, not `403 M_FORBIDDEN`.
        return Err((
            StatusCode::UNAUTHORIZED,
            "M_UNKNOWN_TOKEN",
            "Invalid Appservice hs_token.",
        ));
    }
    Ok(())
}

const MATRIX_MAX_URL_LENGTH: usize = 2_048;
const MATRIX_MAX_ACCESS_TOKEN_LENGTH: usize = 2_048;
const MATRIX_MAX_APPSERVICE_TOKEN_LENGTH: usize = 512;

fn has_whitespace_or_control_char(value: &str) -> bool {
    value.bytes().any(|b| b <= 32 || b == 127)
}

fn has_url_scheme(value: &str) -> bool {
    let Some(idx) = value.find("://") else {
        return false;
    };
    let scheme = &value[..idx];
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

pub(super) fn normalize_matrix_homeserver_url(raw: Option<&Value>) -> Result<String, &'static str> {
    let text = raw
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Please enter the address of your Matrix homeserver, for example https://matrix.internal.gov.")?;
    if text.len() > MATRIX_MAX_URL_LENGTH {
        return Err("The Matrix homeserver address is too long.");
    }
    let with_scheme = if has_url_scheme(text) {
        text.to_owned()
    } else {
        format!("https://{text}")
    };
    let parsed = reqwest::Url::parse(&with_scheme).map_err(|_| {
        "The Matrix homeserver address is not a valid web address. Please enter it as https://matrix.internal.gov."
    })?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err("The Matrix homeserver address must start with https:// or http://.");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(
            "Please enter the Matrix homeserver address without a username or password in it.",
        );
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(
            "Please enter only the base URL of your Matrix homeserver, without query parameters or fragments.",
        );
    }
    let Some(host) = parsed.host_str() else {
        return Err(
            "The Matrix homeserver address is not a valid web address. Please enter it as https://matrix.internal.gov.",
        );
    };
    let port_suffix = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    let clean_path = parsed.path().trim_end_matches('/');
    Ok(format!(
        "{}://{host}{port_suffix}{clean_path}",
        parsed.scheme()
    ))
}

pub(super) fn normalize_matrix_web_client_url(
    raw: Option<&Value>,
) -> Result<Option<String>, &'static str> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(text) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if text.len() > MATRIX_MAX_URL_LENGTH {
        return Err("The Matrix web client address is too long.");
    }
    let with_scheme = if has_url_scheme(text) {
        text.to_owned()
    } else {
        format!("https://{text}")
    };
    let parsed = reqwest::Url::parse(&with_scheme).map_err(|_| {
        "The Matrix web client address is not a valid web address. Please enter it as https://element.internal.gov."
    })?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err("The Matrix web client address must start with https:// or http://.");
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(
            "Please enter only the base URL of your Matrix web client, without credentials, query parameters, or fragments.",
        );
    }
    let Some(host) = parsed.host_str() else {
        return Err("The Matrix web client address is not a valid web address.");
    };
    let port_suffix = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    let clean_path = parsed.path().trim_end_matches('/');
    Ok(Some(format!(
        "{}://{host}{port_suffix}{clean_path}",
        parsed.scheme()
    )))
}

pub(super) fn normalize_matrix_access_token(raw: Option<&Value>) -> Result<String, &'static str> {
    let token = raw
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Please enter the access token of the Matrix bot account.")?;
    if token.len() > MATRIX_MAX_ACCESS_TOKEN_LENGTH || has_whitespace_or_control_char(token) {
        return Err(
            "The Matrix bot access token is not valid. Check that it contains no spaces or line breaks.",
        );
    }
    Ok(token.to_owned())
}

pub(super) fn normalize_matrix_appservice_hs_token(
    raw: Option<&Value>,
) -> Result<Option<String>, &'static str> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(token) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if token.len() > MATRIX_MAX_APPSERVICE_TOKEN_LENGTH || has_whitespace_or_control_char(token) {
        return Err(
            "The Matrix Appservice HS token is not valid. Check that it contains no spaces or line breaks.",
        );
    }
    Ok(Some(token.to_owned()))
}

pub(super) fn normalize_matrix_default_room_visibility(raw: Option<&Value>) -> &'static str {
    if raw.and_then(Value::as_str) == Some("public") {
        "public"
    } else {
        "private"
    }
}

fn matrix_error_response(status: StatusCode, errcode: &str, error: &str) -> Response {
    (status, Json(json!({ "errcode": errcode, "error": error }))).into_response()
}

/// Parsed Matrix Appservice command (`MatrixActions.parseCommandFromEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MatrixCommand {
    Ack,
    Resolve,
    Note(String),
    Help,
}

/// Parses `!ack`, `!acknowledge`, `!resolve`, `!note <text>`, `!help` messages and `👀`/`👍`/`✅`
/// reactions from a Matrix Appservice room event (`MatrixActions.parseCommandFromEvent`).
pub(super) fn parse_matrix_command_from_event(event: &Value) -> Option<MatrixCommand> {
    let event_type = event.get("type").and_then(Value::as_str)?;
    let content = event.get("content")?.as_object()?;
    if event_type == "m.room.message" {
        if content.get("msgtype").and_then(Value::as_str) != Some("m.text") {
            return None;
        }
        let body = content.get("body").and_then(Value::as_str)?.trim();
        if !body.starts_with('!') {
            return None;
        }
        let (verb, rest) = match body.find(char::is_whitespace) {
            Some(idx) => (&body[..idx], body[idx..].trim()),
            None => (body, ""),
        };
        return match verb.to_ascii_lowercase().as_str() {
            "!ack" | "!acknowledge" => Some(MatrixCommand::Ack),
            "!resolve" => Some(MatrixCommand::Resolve),
            "!note" => Some(MatrixCommand::Note(rest.to_owned())),
            "!help" => Some(MatrixCommand::Help),
            _ => None,
        };
    }
    if event_type == "m.reaction" {
        let key = content
            .get("m.relates_to")
            .and_then(Value::as_object)
            .and_then(|rel| rel.get("key"))
            .and_then(Value::as_str)?
            .trim();
        if ACK_REACTION_KEYS.contains(&key) {
            return Some(MatrixCommand::Ack);
        }
        if RESOLVE_REACTION_KEYS.contains(&key) {
            return Some(MatrixCommand::Resolve);
        }
    }
    None
}

async fn find_linked_matrix_record(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    room_id: &str,
) -> Option<(ChatRecordKind, Uuid)> {
    let filter = json!([{ "id": room_id }]);
    for (kind, sql) in [
        (
            ChatRecordKind::Incident,
            r#"SELECT "_id" FROM "Incident"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND COALESCE("postUpdatesToWorkspaceChannels", '[]'::jsonb) @> $2::jsonb
               ORDER BY "createdAt" DESC LIMIT 1"#,
        ),
        (
            ChatRecordKind::Alert,
            r#"SELECT "_id" FROM "Alert"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND COALESCE("postUpdatesToWorkspaceChannels", '[]'::jsonb) @> $2::jsonb
               ORDER BY "createdAt" DESC LIMIT 1"#,
        ),
        (
            ChatRecordKind::IncidentEpisode,
            r#"SELECT "_id" FROM "IncidentEpisode"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND COALESCE("postUpdatesToWorkspaceChannels", '[]'::jsonb) @> $2::jsonb
               ORDER BY "createdAt" DESC LIMIT 1"#,
        ),
        (
            ChatRecordKind::AlertEpisode,
            r#"SELECT "_id" FROM "AlertEpisode"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND COALESCE("postUpdatesToWorkspaceChannels", '[]'::jsonb) @> $2::jsonb
               ORDER BY "createdAt" DESC LIMIT 1"#,
        ),
    ] {
        let found: Option<Uuid> = sqlx::query_scalar(sql)
            .bind(project_id)
            .bind(&filter)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
        if let Some(id) = found {
            return Some((kind, id));
        }
    }
    None
}

async fn send_matrix_room_reply(
    homeserver_url: &str,
    access_token: &str,
    room_id: &str,
    body: &str,
) {
    if homeserver_url.is_empty() || access_token.is_empty() {
        return;
    }
    let policy = webhook_ssrf_policy_from_process_env();
    let txn = format!(
        "oneuptime-{}-{}",
        Utc::now().timestamp_millis(),
        Uuid::new_v4().simple()
    );
    let url = format!(
        "{homeserver_url}/_matrix/client/v3/rooms/{}/send/m.room.message/{}",
        encode_path_segment(room_id),
        encode_path_segment(&txn)
    );
    let payload = json!({
        "msgtype": "m.text",
        "body": body,
    })
    .to_string();
    let _ = pinned_json_call(
        &policy,
        MATRIX_HOMESERVER_ADDRESS,
        Method::PUT,
        &url,
        Some(access_token),
        Some("application/json"),
        Some(Bytes::from(payload)),
    )
    .await;
}

fn matrix_ack_action_id(kind: ChatRecordKind) -> Option<&'static str> {
    match kind {
        ChatRecordKind::Incident => Some("AcknowledgeIncident"),
        ChatRecordKind::Alert => Some("AcknowledgeAlert"),
        ChatRecordKind::IncidentEpisode => Some("AcknowledgeIncidentEpisode"),
        ChatRecordKind::AlertEpisode => Some("AcknowledgeAlertEpisode"),
        _ => None,
    }
}

fn matrix_resolve_action_id(kind: ChatRecordKind) -> Option<&'static str> {
    match kind {
        ChatRecordKind::Incident => Some("ResolveIncident"),
        ChatRecordKind::Alert => Some("ResolveAlert"),
        ChatRecordKind::IncidentEpisode => Some("ResolveIncidentEpisode"),
        ChatRecordKind::AlertEpisode => Some("ResolveAlertEpisode"),
        _ => None,
    }
}

async fn execute_matrix_appservice_command(
    state: &PlatformDomainState,
    pool: &sqlx::PgPool,
    cfg: &MatrixAppserviceConfig,
    project_id: Uuid,
    room_id: &str,
    sender: &str,
    command: MatrixCommand,
) {
    if matches!(command, MatrixCommand::Help) {
        send_matrix_room_reply(
            &cfg.homeserver_url,
            &cfg.access_token,
            room_id,
            "**OneUptime Matrix commands**\n- `!ack` (or react with 👀) — Acknowledge this incident or alert\n- `!resolve` (or react with ✅) — Resolve this incident or alert\n- `!note <text>` — Add an internal note to this incident or alert",
        )
        .await;
        return;
    }

    let Some((kind, record_id)) = find_linked_matrix_record(pool, project_id, room_id).await else {
        send_matrix_room_reply(
            &cfg.homeserver_url,
            &cfg.access_token,
            room_id,
            "This Matrix room is not linked to an active OneUptime incident or alert.",
        )
        .await;
        return;
    };

    let user_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1
             AND "workspaceType" = 'Matrix'
             AND "workspaceUserId" = $2
             AND "deletedAt" IS NULL
             AND "userId" IS NOT NULL
           ORDER BY "updatedAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .bind(sender)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some(user_id) = user_id else {
        send_matrix_room_reply(
            &cfg.homeserver_url,
            &cfg.access_token,
            room_id,
            &format!("{sender} is not linked to a OneUptime member in this project. Link your Matrix user ID in OneUptime under User Settings > Workspace > Matrix to act from Matrix."),
        )
        .await;
        return;
    };

    let props = match member_props(pool, state.auth_resolver.as_deref(), project_id, user_id).await
    {
        Ok(props) => props,
        Err(_) => {
            send_matrix_room_reply(
                &cfg.homeserver_url,
                &cfg.access_token,
                room_id,
                &format!(
                    "{sender} is no longer a member of this project, so no changes were made."
                ),
            )
            .await;
            return;
        }
    };
    let member = ChatMember {
        project_id,
        user_id,
        props,
    };
    let workspace = ChatWorkspace::Matrix(&cfg.homeserver_url);
    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
    let noun = kind.noun();

    let reply = match command {
        MatrixCommand::Ack => match matrix_ack_action_id(kind) {
            Some(action_id) => {
                match execute_chat_record_move(
                    pool,
                    service.as_ref(),
                    &member,
                    action_id,
                    record_id,
                )
                .await
                {
                    Ok(_) => format!("Acknowledged this {noun} on behalf of {sender}."),
                    Err(refusal) => {
                        format!("Could not update this {noun}: {}", refusal.text(workspace))
                    }
                }
            }
            None => format!("Could not update this {noun}: unsupported record type."),
        },
        MatrixCommand::Resolve => match matrix_resolve_action_id(kind) {
            Some(action_id) => {
                match execute_chat_record_move(
                    pool,
                    service.as_ref(),
                    &member,
                    action_id,
                    record_id,
                )
                .await
                {
                    Ok(_) => format!("Resolved this {noun} on behalf of {sender}."),
                    Err(refusal) => {
                        format!("Could not update this {noun}: {}", refusal.text(workspace))
                    }
                }
            }
            None => format!("Could not update this {noun}: unsupported record type."),
        },
        MatrixCommand::Note(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                "Usage: `!note <text>` — please include the note text.".to_owned()
            } else if trimmed.chars().count() > MATRIX_MAX_NOTE_LENGTH {
                format!(
                    "Could not update this {noun}: Note text is too long (maximum {MATRIX_MAX_NOTE_LENGTH} characters)."
                )
            } else {
                match add_chat_record_note(
                    pool,
                    service.as_ref(),
                    &member,
                    kind,
                    record_id,
                    false,
                    trimmed,
                )
                .await
                {
                    Ok(_) => format!("Added internal note to this {noun} on behalf of {sender}."),
                    Err(refusal) => {
                        format!("Could not update this {noun}: {}", refusal.text(workspace))
                    }
                }
            }
        }
        MatrixCommand::Help => return,
    };

    send_matrix_room_reply(&cfg.homeserver_url, &cfg.access_token, room_id, &reply).await;
}

// ---------- Matrix Connect / Test / Sign-in / Appservice ----------

pub(in super::super) async fn matrix_test_connection(
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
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
    let base = homeserver_url.trim_end_matches('/');
    let policy = webhook_ssrf_policy_from_process_env();
    let whoami_url = format!("{base}/_matrix/client/v3/account/whoami");
    let bot_user_id = match pinned_json_call(
        &policy,
        MATRIX_HOMESERVER_ADDRESS,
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
        Ok((st, val)) => {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                format!(
                    "Matrix homeserver rejected credentials (HTTP {st}): {}",
                    val.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("unauthorized")
                ),
            );
        }
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };

    let joined_url = format!("{base}/_matrix/client/v3/joined_rooms");
    let room_count = match pinned_json_call(
        &policy,
        MATRIX_HOMESERVER_ADDRESS,
        Method::GET,
        &joined_url,
        Some(access_token),
        None,
        None,
    )
    .await
    {
        Ok((st, val)) if st.is_success() => val
            .get("joined_rooms")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0),
        _ => 0,
    };

    let mut bot_display_name = String::new();
    if !bot_user_id.is_empty() {
        let profile_url = format!(
            "{base}/_matrix/client/v3/profile/{}/displayname",
            encode_path_segment(&bot_user_id)
        );
        if let Ok((st, val)) = pinned_json_call(
            &policy,
            MATRIX_HOMESERVER_ADDRESS,
            Method::GET,
            &profile_url,
            Some(access_token),
            None,
            None,
        )
        .await
        {
            if st.is_success() {
                bot_display_name = val
                    .get("displayname")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
            }
        }
    }

    Json(json!({
        "ok": true,
        "homeserverUrl": base,
        "botUserId": bot_user_id,
        "userId": bot_user_id,
        "botDisplayName": bot_display_name,
        "roomCount": room_count,
    }))
    .into_response()
}

pub(in super::super) async fn matrix_connect(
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
    let homeserver_url = match normalize_matrix_homeserver_url(
        payload
            .get("homeserverUrl")
            .or_else(|| payload.get("serverUrl")),
    ) {
        Ok(url) => url,
        Err(msg) => return json_error_response(StatusCode::BAD_REQUEST, msg),
    };
    let access_token = match normalize_matrix_access_token(payload.get("accessToken")) {
        Ok(tok) => tok,
        Err(msg) => return json_error_response(StatusCode::BAD_REQUEST, msg),
    };
    let appservice_hs_token =
        match normalize_matrix_appservice_hs_token(payload.get("appserviceHsToken")) {
            Ok(tok) => tok,
            Err(msg) => return json_error_response(StatusCode::BAD_REQUEST, msg),
        };
    let default_room_visibility =
        normalize_matrix_default_room_visibility(payload.get("defaultRoomVisibility"));
    let web_client_url = match normalize_matrix_web_client_url(payload.get("webClientUrl")) {
        Ok(url) => url,
        Err(msg) => return json_error_response(StatusCode::BAD_REQUEST, msg),
    };

    let policy = webhook_ssrf_policy_from_process_env();
    let whoami_url = format!("{homeserver_url}/_matrix/client/v3/account/whoami");
    let bot_user_id = match pinned_json_call(
        &policy,
        MATRIX_HOMESERVER_ADDRESS,
        Method::GET,
        &whoami_url,
        Some(&access_token),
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
    let mut bot_display_name = String::new();
    if !bot_user_id.is_empty() {
        let profile_url = format!(
            "{homeserver_url}/_matrix/client/v3/profile/{}/displayname",
            encode_path_segment(&bot_user_id)
        );
        if let Ok((st, val)) = pinned_json_call(
            &policy,
            MATRIX_HOMESERVER_ADDRESS,
            Method::GET,
            &profile_url,
            Some(&access_token),
            None,
            None,
        )
        .await
        {
            if st.is_success() {
                bot_display_name = val
                    .get("displayname")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_owned();
            }
        }
    }

    // A4-T3-18 (`MatrixAPI.ts:144-210`): persist all normalized fields in encrypted `authToken`
    // and non-secret metadata in `miscData`, preserving any existing `workspaceProjectId` on reconnect.
    let mut conn_map = serde_json::Map::new();
    conn_map.insert(
        "homeserverUrl".to_string(),
        Value::String(homeserver_url.clone()),
    );
    conn_map.insert(
        "accessToken".to_string(),
        Value::String(access_token.clone()),
    );
    conn_map.insert("botUserId".to_string(), Value::String(bot_user_id.clone()));
    conn_map.insert(
        "defaultRoomVisibility".to_string(),
        Value::String(default_room_visibility.to_string()),
    );
    if let Some(ref hs_token) = appservice_hs_token {
        conn_map.insert(
            "appserviceHsToken".to_string(),
            Value::String(hs_token.clone()),
        );
    }
    if let Some(ref wc_url) = web_client_url {
        conn_map.insert("webClientUrl".to_string(), Value::String(wc_url.clone()));
    }
    let appservice_configured = appservice_hs_token.is_some();
    let conn_json = Value::Object(conn_map).to_string();
    let encrypted = encrypt_secret(&conn_json, &state.config.encryption_secret);

    let mut misc_map = serde_json::Map::new();
    misc_map.insert(
        "homeserverUrl".to_string(),
        Value::String(homeserver_url.clone()),
    );
    misc_map.insert("botUserId".to_string(), Value::String(bot_user_id.clone()));
    if !bot_display_name.is_empty() {
        misc_map.insert(
            "botDisplayName".to_string(),
            Value::String(bot_display_name.clone()),
        );
    }
    misc_map.insert(
        "defaultRoomVisibility".to_string(),
        Value::String(default_room_visibility.to_string()),
    );
    if let Some(ref wc_url) = web_client_url {
        misc_map.insert("webClientUrl".to_string(), Value::String(wc_url.clone()));
    }
    misc_map.insert(
        "appserviceConfigured".to_string(),
        Value::Bool(appservice_configured),
    );
    let misc = Value::Object(misc_map);

    if let Some(pool) = state.store.pg_pool() {
        let existing_workspace_project_id: Option<String> = sqlx::query_scalar(
            r#"SELECT "workspaceProjectId"
               FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1
                 AND "workspaceType" = 'Matrix'
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .filter(|s: &String| !s.trim().is_empty());
        let workspace_project_id =
            existing_workspace_project_id.unwrap_or_else(|| homeserver_url.clone());

        if let Err(err) = upsert_workspace_project_token(
            pool,
            project_id,
            "Matrix",
            &workspace_project_id,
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
        "botDisplayName": bot_display_name,
        "defaultRoomVisibility": default_room_visibility,
        "webClientUrl": web_client_url.unwrap_or_default(),
        "appserviceConfigured": appservice_configured,
    }))
    .into_response()
}

pub(in super::super) async fn matrix_appservice_transaction(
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
    let cfg = parse_matrix_appservice_config(&state, &raw_token);
    let provided_hs_token = extract_matrix_hs_token(&headers, &query);
    if let Err((status, errcode, message)) = verify_matrix_hs_token(
        provided_hs_token.as_deref(),
        cfg.appservice_hs_token.as_deref(),
    ) {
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
    let mut executed = 0usize;
    for event in events {
        let Some(room_id) = event.get("room_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(sender) = event.get("sender").and_then(Value::as_str) else {
            continue;
        };
        if !room_id.starts_with('!') || (!cfg.bot_user_id.is_empty() && sender == cfg.bot_user_id) {
            continue;
        }
        processed += 1;
        if let Some(command) = parse_matrix_command_from_event(event) {
            executed += 1;
            execute_matrix_appservice_command(
                &state, pool, &cfg, project_id, room_id, sender, command,
            )
            .await;
        }
    }

    Json(json!({
        "processed": processed,
        "executed": executed,
        "duplicate": false,
    }))
    .into_response()
}
