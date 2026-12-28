//! Matrix workspace connect, test, and authenticated Appservice transaction routes
//! matching Node `MatrixAPI.ts` and `MatrixActions.ts`.

use super::super::dashboard_pg_service;
use super::super::workspaces_sign_in::is_valid_matrix_user_id;
use super::mattermost::encode_path_segment;
use super::{
    db_error_response, decrypt_platform_secret, extract_project_and_user_from_headers,
    json_error_response, parse_json_body, pinned_json_call, platform_origin, server_address,
    typed_address, workspace_callers,
};
use crate::state::PlatformDomainState;
use crate::workspace_connecting::{Connecting, NewConnection, NotKept, StoredConnection};
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_crypto::{constant_time_eq_bytes, encrypt as encrypt_secret};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_markdown::{FeedMarkdown, MarkdownText};
use ou_notifications::chat_members::{
    assert_table_is_on, member_props, ChatMember, ChatRecordKind, ChatRefusal, ChatWorkspace,
};
use ou_notifications::chat_record_moves::{RecordMove, RecordMoves};
use ou_notifications::connect_requests::WorkspacePendingActionKind;
use ou_notifications::custom_channel::webhook_ssrf_policy_from_process_env;
use ou_notifications::matrix_markdown::matrix_text;
use ou_notifications::router::add_private_note;
use ou_notifications::webhook_target::MATRIX_HOMESERVER_ADDRESS;
use ou_notifications::workspace_message_time;
use ou_runtime::requests::answer_unexplained;
use ou_wire::ErrorField;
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

pub(super) fn normalize_matrix_homeserver_url(raw: Option<&Value>) -> Result<String, &'static str> {
    let text = raw
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Please enter the address of your Matrix homeserver, for example https://matrix.internal.gov.")?;
    if text.len() > MATRIX_MAX_URL_LENGTH {
        return Err("The Matrix homeserver address is too long.");
    }
    let not_an_address = "The Matrix homeserver address is not a valid web address. Please enter it as https://matrix.internal.gov.";
    let parsed = typed_address(text).ok_or(not_an_address)?;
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
    server_address(&parsed).ok_or(not_an_address)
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
    let parsed = typed_address(text).ok_or(
        "The Matrix web client address is not a valid web address. Please enter it as https://element.internal.gov.",
    )?;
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
    let address = server_address(&parsed)
        .ok_or("The Matrix web client address is not a valid web address.")?;
    Ok(Some(address))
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

/// The homeserver's address and the bot's token as somebody typed them, or what is wrong with them:
/// neither is used before it can be right.
fn entered_connection(payload: &Value) -> Result<(String, String), &'static str> {
    let address = payload
        .get("homeserverUrl")
        .or_else(|| payload.get("serverUrl"));
    Ok((
        normalize_matrix_homeserver_url(address)?,
        normalize_matrix_access_token(payload.get("accessToken"))?,
    ))
}

/// The bot whose access token was entered, by what the homeserver answers: a server that names
/// none is not connected (`MatrixUtil.whoAmI`).
fn bot_of(answer: &Value) -> Result<String, &'static str> {
    let bot = answer.get("user_id").and_then(Value::as_str);
    bot.map(str::trim)
        .filter(|bot| is_valid_matrix_user_id(bot))
        .map(str::to_owned)
        .ok_or("The server at this address did not say which Matrix account the access token belongs to. Check that it is the address of your Matrix homeserver.")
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

/// Answers in a room, with the formatting a client shows it in.
async fn send_matrix_room_reply(
    cfg: &MatrixAppserviceConfig,
    project_id: Uuid,
    room_id: &str,
    answer: &MarkdownText,
) {
    if cfg.homeserver_url.is_empty() || cfg.access_token.is_empty() {
        return;
    }
    let policy = webhook_ssrf_policy_from_process_env();
    let txn = format!(
        "oneuptime-{}-{}",
        Utc::now().timestamp_millis(),
        Uuid::new_v4().simple()
    );
    let url = format!(
        "{}/_matrix/client/v3/rooms/{}/send/m.room.message/{}",
        cfg.homeserver_url,
        encode_path_segment(room_id),
        encode_path_segment(&txn)
    );
    let refused = match pinned_json_call(
        &policy,
        MATRIX_HOMESERVER_ADDRESS,
        Method::PUT,
        &url,
        Some(&cfg.access_token),
        Some("application/json"),
        Some(Bytes::from(matrix_text(answer).to_string())),
    )
    .await
    {
        Ok((status, _)) if status.is_success() => return,
        Ok((status, _)) => format!("HTTP {status}"),
        Err(error) => error,
    };
    tracing::warn!(%project_id, reason = %refused, "Could not send the answer to a Matrix command.");
}

/// "Acknowledged this incident on behalf of @ada:matrix.example.com."
fn done_for(did: &str, noun: &str, sender: &str) -> MarkdownText {
    FeedMarkdown::builder()
        .lit(did)
        .text(noun)
        .lit(" on behalf of ")
        .text(sender)
        .lit(".")
        .build()
}

/// Moves the record of the room on as `button` does in the other chats, and says `done` - or who
/// was first, and when.
async fn move_from_matrix(
    moves: &RecordMoves<'_>,
    member: &ChatMember,
    (kind, record_id): (ChatRecordKind, Uuid),
    button: WorkspacePendingActionKind,
    done: MarkdownText,
) -> Result<MarkdownText, ChatRefusal> {
    let mv = RecordMove::new(kind, button)
        .ok_or_else(|| ChatRefusal::Said("unsupported record type.".to_owned()))?;
    let moved = moves.run(member, &mv, record_id, None).await?;
    if moved.is_done {
        return Ok(done);
    }
    let first = workspace_message_time::to_plain_text(&moved.answer.markdown);
    Ok(FeedMarkdown::as_markdown(&first))
}

/// What `!help` is answered with.
const MATRIX_COMMANDS: &str = "**OneUptime Matrix commands**\n- `!ack` (or react with 👀) — Acknowledge this incident or alert\n- `!resolve` (or react with ✅) — Resolve this incident or alert\n- `!note <text>` — Add an internal note to this incident or alert";

/// Does what a command given in a room asks for, as the member the sender's Matrix account is
/// linked to, and says what it is answered with (`MatrixActions.executeCommand`).
async fn execute_matrix_appservice_command(
    state: &PlatformDomainState,
    pool: &sqlx::PgPool,
    cfg: &MatrixAppserviceConfig,
    project_id: Uuid,
    room_id: &str,
    sender: &str,
    command: MatrixCommand,
) -> MarkdownText {
    if matches!(command, MatrixCommand::Help) {
        return FeedMarkdown::as_markdown(MATRIX_COMMANDS);
    }

    let Some((kind, record_id)) = find_linked_matrix_record(pool, project_id, room_id).await else {
        return FeedMarkdown::as_markdown(
            "This Matrix room is not linked to an active OneUptime incident or alert.",
        );
    };
    let workspace = ChatWorkspace::Matrix(&cfg.homeserver_url);
    let products = state.server_products.read().clone();
    if let Err(off) = assert_table_is_on(products.as_ref(), kind.table()).await {
        return FeedMarkdown::builder().text(&off.text(workspace)).build();
    }

    let user_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1
             AND "workspaceType" = 'Matrix'
             AND "workspaceUserId" = $2
             AND "createdByUserId" IS NULL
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
        return FeedMarkdown::builder()
            .text(sender)
            .lit(" is not linked to a OneUptime member in this project. Link your Matrix user ID in OneUptime under User Settings > Workspace > Matrix to act from Matrix.")
            .build();
    };

    let Ok(props) = member_props(pool, state.auth_resolver.as_deref(), project_id, user_id).await
    else {
        return FeedMarkdown::builder()
            .text(sender)
            .lit(" is no longer a member of this project, so no changes were made.")
            .build();
    };
    let member = ChatMember {
        project_id,
        user_id,
        props,
    };
    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
    let base_url = platform_origin(state);
    let moves = RecordMoves {
        pool,
        service: &service,
        answers: &state.on_call_answers,
        base_url: Some(&base_url),
    };
    let (record, noun) = ((kind, record_id), kind.noun());
    let done = match command {
        MatrixCommand::Ack => {
            let done = done_for("Acknowledged this ", noun, sender);
            let button = WorkspacePendingActionKind::Acknowledge;
            move_from_matrix(&moves, &member, record, button, done).await
        }
        MatrixCommand::Resolve => {
            let done = done_for("Resolved this ", noun, sender);
            let button = WorkspacePendingActionKind::Resolve;
            move_from_matrix(&moves, &member, record, button, done).await
        }
        MatrixCommand::Note(text) => {
            let note = text.trim();
            if note.is_empty() {
                return FeedMarkdown::as_markdown(
                    "Usage: `!note <text>` — please include the note text.",
                );
            }
            if note.chars().count() > MATRIX_MAX_NOTE_LENGTH {
                Err(ChatRefusal::Said(format!(
                    "Note text is too long (maximum {MATRIX_MAX_NOTE_LENGTH} characters)."
                )))
            } else {
                add_private_note(pool, &service, &member, kind, record_id, note)
                    .await
                    .map(|()| done_for("Added internal note to this ", noun, sender))
            }
        }
        MatrixCommand::Help => return FeedMarkdown::as_markdown(MATRIX_COMMANDS),
    };
    done.unwrap_or_else(|refusal| {
        FeedMarkdown::builder()
            .lit("Could not update this ")
            .text(noun)
            .lit(": ")
            .text(&refusal.text(workspace))
            .build()
    })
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
    let (base, access_token) = match entered_connection(&payload) {
        Ok(entered) => entered,
        Err(msg) => return json_error_response(StatusCode::BAD_REQUEST, msg),
    };
    let policy = webhook_ssrf_policy_from_process_env();
    let whoami_url = format!("{base}/_matrix/client/v3/account/whoami");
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
        Ok((st, val)) if st.is_success() => match bot_of(&val) {
            Ok(bot) => bot,
            Err(msg) => return json_error_response(StatusCode::BAD_REQUEST, msg),
        },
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
        Some(&access_token),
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
    let profile_url = format!(
        "{base}/_matrix/client/v3/profile/{}/displayname",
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
                .unwrap_or("")
                .to_owned();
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

/// Keeps the project's one connection to Matrix, under what it is kept under now: links that members
/// were sent, and what was posted, name it by that.
async fn keep_matrix_connection(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    homeserver_url: &str,
    encrypted_token: &str,
    misc_data: &Value,
) -> Result<(), NotKept> {
    let connecting = Connecting::begin(pool, project_id, WorkspaceType::Matrix).await?;
    let kept_under = connecting
        .stored()
        .and_then(StoredConnection::kept_under)
        .unwrap_or(homeserver_url)
        .to_owned();
    let new = NewConnection {
        workspace_project_id: &kept_under,
        replaces: None,
        encrypted_token,
        expires_at: None,
        misc_data,
    };
    connecting.keep(&new).await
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
    let (homeserver_url, access_token) = match entered_connection(&payload) {
        Ok(entered) => entered,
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
        Ok((st, val)) if st.is_success() => match bot_of(&val) {
            Ok(bot) => bot,
            Err(msg) => return json_error_response(StatusCode::BAD_REQUEST, msg),
        },
        Ok((st, _)) => {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                format!("Matrix homeserver returned HTTP {st}"),
            );
        }
        Err(err) => return json_error_response(StatusCode::BAD_REQUEST, err),
    };
    let mut bot_display_name = String::new();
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
        if let Err(err) =
            keep_matrix_connection(pool, project_id, &homeserver_url, &encrypted, &misc).await
        {
            return answer_unexplained(err.to_string(), ErrorField::Message);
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
            let answer = execute_matrix_appservice_command(
                &state, pool, &cfg, project_id, room_id, sender, command,
            )
            .await;
            send_matrix_room_reply(&cfg, project_id, room_id, &answer).await;
        }
    }

    Json(json!({
        "processed": processed,
        "executed": executed,
        "duplicate": false,
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn execute_matrix_appservice_command_ignores_links_with_a_creator(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        let typed_user = Uuid::new_v4();
        let signed_user = Uuid::new_v4();
        let state_id = Uuid::new_v4();
        let severity_id = Uuid::new_v4();
        let incident_id = Uuid::new_v4();
        let room_id = "!ops:matrix.test";

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Matrix', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project)
        .bind(format!("mx-{}", project.simple()))
        .execute(&pool)
        .await?;
        for (uid, tag) in [(typed_user, "typed"), (signed_user, "signed")] {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
            )
            .bind(uid)
            .bind(format!("{tag}@example.com"))
            .bind(tag)
            .bind(format!("{tag}-{}", uid.simple()))
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "IncidentState"
                 ("_id", "version", "projectId", "name", "slug", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "color")
               VALUES ($1, 1, $2, 'Investigating', $3, 1, true, false, false, '#ff0000')"#,
        )
        .bind(state_id)
        .bind(project)
        .bind(format!("inv-{}", state_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity"
                 ("_id", "version", "projectId", "name", "slug", "order", "color")
               VALUES ($1, 1, $2, 'Critical', $3, 1, '#ff0000')"#,
        )
        .bind(severity_id)
        .bind(project)
        .bind(format!("sev-{}", severity_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Incident"
                 ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "postUpdatesToWorkspaceChannels")
               VALUES ($1, 1, $2, 'Matrix Alert', $3, $4, $5, $6)"#,
        )
        .bind(incident_id)
        .bind(project)
        .bind(format!("inc-{}", incident_id.simple()))
        .bind(state_id)
        .bind(severity_id)
        .bind(json!([{ "id": room_id, "name": "ops", "workspaceType": "Matrix" }]))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken" (
                   "_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken",
                   "miscData", "createdByUserId", "createdAt", "updatedAt", "version"
               ) VALUES
                   ($1, $2, $3, 'Matrix', '@typed:matrix.test', '', '{}'::jsonb, $3, NOW(), NOW(), 1),
                   ($4, $2, $5, 'Matrix', '@signed:matrix.test', '', '{}'::jsonb, NULL, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(typed_user)
        .bind(Uuid::new_v4())
        .bind(signed_user)
        .execute(&pool)
        .await?;

        let state = PlatformDomainState::in_memory();
        let cfg = MatrixAppserviceConfig {
            homeserver_url: "https://matrix.test".to_owned(),
            access_token: String::new(),
            appservice_hs_token: None,
            bot_user_id: "@bot:matrix.test".to_owned(),
        };

        let typed_reply = execute_matrix_appservice_command(
            &state,
            &pool,
            &cfg,
            project,
            room_id,
            "@typed:matrix.test",
            MatrixCommand::Ack,
        )
        .await;
        assert!(
            typed_reply
                .as_str()
                .contains("is not linked to a OneUptime member in this project"),
            "unexpected reply for creator-set link: {}",
            typed_reply.as_str()
        );

        let signed_reply = execute_matrix_appservice_command(
            &state,
            &pool,
            &cfg,
            project,
            room_id,
            "@signed:matrix.test",
            MatrixCommand::Ack,
        )
        .await;
        assert!(
            signed_reply
                .as_str()
                .contains("is no longer a member of this project"),
            "expected NULL-creator link to resolve to user lookup, got: {}",
            signed_reply.as_str()
        );
        Ok(())
    }
}
