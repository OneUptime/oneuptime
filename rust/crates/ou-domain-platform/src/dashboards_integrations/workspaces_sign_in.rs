//! DM-only Matrix and Mattermost user account-linking flows (`R2-T3-04` / `#16351`):
//! - One-time verification links are delivered exclusively via SSRF-pinned Matrix/Mattermost DMs
//!   and NEVER returned in HTTP responses.
//! - Bot user IDs are refused.
//! - Per-user DM rate limits (5 links per 15 minutes) are enforced via `state.rate_limit_store`.
//! - Callbacks re-verify active project membership (`started_by_is_member`), workspace project ID
//!   continuity, and propagate database errors.

use super::workspaces::{
    decrypt_platform_secret, extract_project_and_user_from_headers, json_error_response,
    parse_json_body, parse_mattermost_connection, pinned_json_call, platform_origin, product_name,
    workspace_callers,
};
use super::MATTERMOST_OF_A_MEMBER;
use crate::connect_callback::{save_person_link, started_by_is_member};
use crate::oauth_state;
use crate::state::PlatformDomainState;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_notifications::custom_channel::webhook_ssrf_policy_from_process_env;
use ou_notifications::matrix_markdown::matrix_text;
use ou_notifications::webhook_target::{MATRIX_HOMESERVER_ADDRESS, MATTERMOST_SERVER_ADDRESS};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Maximum Matrix or Mattermost verification DMs sent per user per window (`MatrixAPI.ts`, `MattermostAPI.ts`).
pub(super) const SIGN_IN_LINKS_PER_WINDOW: u64 = 5;
/// Verification DM rate-limit window in seconds (15 minutes).
pub(super) const SIGN_IN_LINK_WINDOW_SECS: u64 = 15 * 60;

const MATRIX_NOT_CONNECTED_MESSAGE: &str =
    "Matrix is not connected to this project. A Project Admin connects it under Project Settings > Workspace > Matrix.";
const MATTERMOST_NOT_CONNECTED_MESSAGE: &str =
    "Mattermost is not connected to this project. A Project Admin connects it under Project Settings > Workspace > Mattermost.";

fn encode_path_segment(raw: &str) -> String {
    utf8_percent_encode(raw, NON_ALPHANUMERIC).to_string()
}

fn is_valid_matrix_user_id(raw: &str) -> bool {
    raw.len() <= 255
        && raw.starts_with('@')
        && raw.contains(':')
        && !raw.bytes().any(|b| b <= 0x20 || b == 0x7f)
}

fn extract_matrix_localpart(user_id: &str) -> String {
    user_id
        .strip_prefix('@')
        .unwrap_or(user_id)
        .split(':')
        .next()
        .unwrap_or(user_id)
        .to_string()
}

fn parse_matrix_connection(
    state: &PlatformDomainState,
    raw_token: &str,
    misc: &Value,
) -> Option<(String, String, String)> {
    let dec = decrypt_platform_secret(state, raw_token);
    let parsed = serde_json::from_str::<Value>(dec.trim()).ok();
    let access_token = parsed
        .as_ref()
        .and_then(|v| v.get("accessToken").and_then(Value::as_str))
        .map(str::to_owned)
        .unwrap_or(dec);
    let homeserver_url = parsed
        .as_ref()
        .and_then(|v| v.get("homeserverUrl").and_then(Value::as_str))
        .or_else(|| misc.get("homeserverUrl").and_then(Value::as_str))?
        .trim()
        .trim_end_matches('/')
        .to_owned();
    let bot_user_id = parsed
        .as_ref()
        .and_then(|v| v.get("botUserId").and_then(Value::as_str))
        .or_else(|| misc.get("botUserId").and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_owned();
    if access_token.is_empty() || homeserver_url.is_empty() {
        return None;
    }
    Some((homeserver_url, access_token, bot_user_id))
}

async fn enforce_sign_in_link_rate_limit(
    state: &PlatformDomainState,
    namespace: &str,
    user_id: Uuid,
    refusal_message: &str,
) -> Result<(), Response> {
    let key = format!("{namespace}:{user_id}");
    match state
        .rate_limit_store
        .increment_by(&key, 1, SIGN_IN_LINK_WINDOW_SECS)
        .await
    {
        Ok(count) if count > SIGN_IN_LINKS_PER_WINDOW => Err(json_error_response(
            StatusCode::BAD_REQUEST,
            refusal_message,
        )),
        Ok(_) => Ok(()),
        Err(err) => {
            tracing::warn!(
                error = %err,
                namespace = %namespace,
                "Could not enforce workspace sign-in link rate limit; allowing."
            );
            Ok(())
        }
    }
}

async fn send_matrix_direct_message(
    homeserver_url: &str,
    access_token: &str,
    matrix_user_id: &str,
    message: &MarkdownText,
) -> Result<(), String> {
    let policy = webhook_ssrf_policy_from_process_env();
    let create_url = format!("{homeserver_url}/_matrix/client/v3/createRoom");
    let create_body = json!({
        "is_direct": true,
        "preset": "trusted_private_chat",
        "invite": [matrix_user_id],
    })
    .to_string();
    let (create_status, create_json) = pinned_json_call(
        &policy,
        MATRIX_HOMESERVER_ADDRESS,
        Method::POST,
        &create_url,
        Some(access_token),
        Some("application/json"),
        Some(Bytes::from(create_body)),
    )
    .await?;
    if !create_status.is_success() {
        return Err(format!(
            "Matrix homeserver refused to open a direct message room (HTTP {create_status})."
        ));
    }
    let room_id = create_json
        .get("room_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| id.starts_with('!') && !id.is_empty())
        .ok_or_else(|| {
            "Matrix homeserver did not return a valid direct message room ID.".to_string()
        })?;

    let txn_id = Uuid::new_v4().simple().to_string();
    let send_url = format!(
        "{homeserver_url}/_matrix/client/v3/rooms/{}/send/m.room.message/{txn_id}",
        encode_path_segment(room_id)
    );
    let (send_status, _) = pinned_json_call(
        &policy,
        MATRIX_HOMESERVER_ADDRESS,
        Method::PUT,
        &send_url,
        Some(access_token),
        Some("application/json"),
        Some(Bytes::from(matrix_text(message).to_string())),
    )
    .await?;
    if !send_status.is_success() {
        return Err(format!(
            "Matrix homeserver refused to deliver the verification direct message (HTTP {send_status})."
        ));
    }
    Ok(())
}

/// The message with the link that links a Matrix account (`getSignInLinkMessage`): who asked, and
/// for which project, by which a person tells it from a trick.
async fn matrix_invitation(
    state: &PlatformDomainState,
    pool: &sqlx::PgPool,
    project_id: Uuid,
    user_id: Uuid,
    link: &str,
) -> MarkdownText {
    let names: Result<(Option<String>, Option<String>), sqlx::Error> = sqlx::query_as(
        r#"SELECT (SELECT COALESCE(NULLIF(BTRIM("name"), ''), "email") FROM "User" WHERE "_id" = $1),
                  (SELECT NULLIF(BTRIM("name"), '') FROM "Project" WHERE "_id" = $2)"#,
    )
    .bind(user_id)
    .bind(project_id)
    .fetch_one(pool)
    .await;
    let (person, project) = names.unwrap_or_else(|error| {
        tracing::warn!(%project_id, error = %error, "Could not read who asks to link a Matrix account.");
        (None, None)
    });
    let product = product_name(state).await;
    let connect = FeedMarkdown::link(MarkdownArg::Text("Connect your Matrix account"), link);
    FeedMarkdown::builder()
        .text(person.as_deref().unwrap_or("a team member"))
        .lit(" asked to link this Matrix account to ")
        .text(&product)
        .lit(" for project ")
        .text(project.as_deref().unwrap_or("your project"))
        .lit(".\n\n")
        .markdown(&connect)
        .lit("\n\nOpen this link in the same browser you requested it from. If you did not request this, you can safely ignore this message.")
        .build()
}

/// `POST /api/matrix/sign-in-link`: sends a one-time browser-bound verification link strictly via
/// Matrix DM to the requested Matrix user, never returning the link in the HTTP response.
pub(super) async fn matrix_sign_in_link(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    if let Some(refused) = workspace_callers::MEMBER.refuse_caller(&headers, &Value::Null) {
        return refused;
    }
    let (project_id, user_id) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let Some(pool) = state.store.pg_pool() else {
        return json_error_response(StatusCode::BAD_REQUEST, MATRIX_NOT_CONNECTED_MESSAGE);
    };
    let row: Option<(String, String, Value)> = match sqlx::query_as(
        r#"SELECT COALESCE("workspaceProjectId", ''), "authToken", COALESCE("miscData", '{}'::jsonb)
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Matrix' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(error = %err, "Failed loading Matrix project auth token.");
            return json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to load Matrix connection.",
            );
        }
    };
    let Some((workspace_project_id, homeserver_url, access_token, bot_user_id)) =
        row.and_then(|(ws_proj_id, raw_tok, misc)| {
            parse_matrix_connection(&state, &raw_tok, &misc)
                .map(|(url, tok, bot)| (ws_proj_id, url, tok, bot))
        })
    else {
        return json_error_response(StatusCode::BAD_REQUEST, MATRIX_NOT_CONNECTED_MESSAGE);
    };

    let payload = parse_json_body(&body);
    let Some(matrix_user_id) = payload
        .get("matrixUserId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_valid_matrix_user_id(s))
    else {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "A valid Matrix user ID (@user:server) is required.",
        );
    };

    if !bot_user_id.is_empty() && matrix_user_id == bot_user_id {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "That is the project's Matrix bot account. Enter your own Matrix user ID.",
        );
    }

    if let Err(resp) = enforce_sign_in_link_rate_limit(
        &state,
        "matrix-sign-in-link",
        user_id,
        "Too many Matrix verification links were sent recently. Wait a few minutes before trying again.",
    )
    .await
    {
        return resp;
    }

    let policy = webhook_ssrf_policy_from_process_env();
    let profile_url = format!(
        "{homeserver_url}/_matrix/client/v3/profile/{}/displayname",
        encode_path_segment(matrix_user_id)
    );
    let display_name = match pinned_json_call(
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
        Ok((st, val)) if st.is_success() => val
            .get("displayname")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| extract_matrix_localpart(matrix_user_id)),
        _ => extract_matrix_localpart(matrix_user_id),
    };

    let start_page =
        oauth_state::ConnectStartPage::from_query(query.get("from").map(String::as_str));
    let mut state_payload = Map::new();
    state_payload.insert("matrixUserId".to_owned(), json!(matrix_user_id));
    state_payload.insert("matrixDisplayName".to_owned(), json!(display_name));
    state_payload.insert("workspaceProjectId".to_owned(), json!(workspace_project_id));

    let created = match oauth_state::create_oauth_state(
        state.oauth_state_cache.as_ref(),
        &state.config,
        &headers,
        oauth_state::WorkspaceOAuthFlow::MatrixUserSignIn,
        &project_id.to_string(),
        &user_id.to_string(),
        start_page,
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
        encode_path_segment(&created.state)
    );
    let invitation = matrix_invitation(&state, pool, project_id, user_id, &link).await;
    if let Err(err) =
        send_matrix_direct_message(&homeserver_url, &access_token, matrix_user_id, &invitation)
            .await
    {
        return json_error_response(StatusCode::BAD_REQUEST, err);
    }

    let mut resp = Json(json!({
        "matrixUserId": matrix_user_id,
        "displayName": display_name,
    }))
    .into_response();
    if let Ok(val) = HeaderValue::from_str(&created.set_cookie) {
        resp.headers_mut().append(header::SET_COOKIE, val);
    }
    resp
}

/// `GET /api/matrix/auth/user`: consumes browser-bound Matrix OAuth state, re-verifies active
/// project membership and Matrix homeserver continuity, and persists `WorkspaceUserAuthToken`.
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

    if let Some(provider_err) = oauth_state::provider_error_from_query(&query) {
        return oauth_state::redirect_with_error(
            &state.config,
            provider,
            Some(&record),
            provider_err,
        );
    }

    let payload = record.payload.as_ref();
    let matrix_uid = payload
        .and_then(|p| p.get("matrixUserId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let matrix_display_name = payload
        .and_then(|p| p.get("matrixDisplayName"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let expected_ws_project_id = payload
        .and_then(|p| p.get("workspaceProjectId"))
        .and_then(Value::as_str)
        .unwrap_or("");

    if !is_valid_matrix_user_id(matrix_uid) {
        return oauth_state::redirect_with_error(
            &state.config,
            provider,
            Some(&record),
            oauth_state::ConnectCallbackError::CouldNotFinish,
        );
    }

    if let Some(pool) = state.store.pg_pool() {
        let Ok(proj_uuid) = Uuid::parse_str(&record.project_id) else {
            return oauth_state::redirect_with_error(
                &state.config,
                provider,
                Some(&record),
                oauth_state::ConnectCallbackError::CouldNotFinish,
            );
        };
        let Ok(user_uuid) = Uuid::parse_str(&record.user_id) else {
            return oauth_state::redirect_with_error(
                &state.config,
                provider,
                Some(&record),
                oauth_state::ConnectCallbackError::CouldNotFinish,
            );
        };

        // Re-verify active project membership (`WorkspaceOAuthCallbackAccess.assertStartedByIsMember`).
        if let Err(refusal) = started_by_is_member(&state, &record).await {
            tracing::info!(
                error_code = refusal.code.as_str(),
                reason = %refusal.reason,
                "Refused Matrix callback membership check."
            );
            return oauth_state::redirect_with_error(
                &state.config,
                provider,
                Some(&record),
                refusal.code,
            );
        }

        // Verify the project is still connected to the same Matrix homeserver (`expectedWorkspaceProjectId`).
        let connected_ws: Result<Option<String>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT COALESCE("workspaceProjectId", '')
               FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1 AND "workspaceType" = 'Matrix' AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(proj_uuid)
        .fetch_optional(pool)
        .await;

        match connected_ws {
            Ok(Some(ws_proj)) if ws_proj == expected_ws_project_id => {}
            Ok(_) => {
                return oauth_state::redirect_with_error(
                    &state.config,
                    provider,
                    Some(&record),
                    oauth_state::ConnectCallbackError::MatrixNotConnected,
                );
            }
            Err(err) => {
                tracing::warn!(error = %err, "Failed checking Matrix project connection in callback.");
                return oauth_state::redirect_with_error(
                    &state.config,
                    provider,
                    Some(&record),
                    oauth_state::ConnectCallbackError::CouldNotFinish,
                );
            }
        }

        if let Err(err) = save_person_link(
            pool,
            proj_uuid,
            user_uuid,
            "Matrix",
            matrix_uid,
            "",
            &json!({
                "userId": matrix_uid,
                "displayName": matrix_display_name,
            }),
        )
        .await
        {
            tracing::warn!(error = %err, "Failed saving Matrix WorkspaceUserAuthToken.");
            return oauth_state::redirect_with_error(
                &state.config,
                provider,
                Some(&record),
                oauth_state::ConnectCallbackError::CouldNotFinish,
            );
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

struct MattermostAccount {
    id: String,
    username: String,
    is_bot: bool,
}

async fn resolve_mattermost_account(
    pool: &sqlx::PgPool,
    server_url: &str,
    access_token: &str,
    bot_user_id: &str,
    user_id: Uuid,
    payload: &Value,
) -> Result<MattermostAccount, Response> {
    let policy = webhook_ssrf_policy_from_process_env();

    if let Some(raw_mm_id) = payload.get("mattermostUserId").filter(|v| !v.is_null()) {
        let Some(mm_id) = raw_mm_id
            .as_str()
            .map(str::trim)
            .filter(|s| oauth_state::is_valid_mattermost_id(s))
        else {
            return Err(json_error_response(
                StatusCode::BAD_REQUEST,
                "A valid 26-character Mattermost user ID is required.",
            ));
        };
        if !bot_user_id.is_empty() && mm_id == bot_user_id {
            return Err(json_error_response(
                StatusCode::BAD_REQUEST,
                "That is a bot account. Enter the username of your own Mattermost account.",
            ));
        }
        let lookup_url = format!("{server_url}/api/v4/users/{}", encode_path_segment(mm_id));
        let (st, val) = pinned_json_call(
            &policy,
            MATTERMOST_SERVER_ADDRESS,
            Method::GET,
            &lookup_url,
            Some(access_token),
            None,
            None,
        )
        .await
        .map_err(|err| json_error_response(StatusCode::BAD_REQUEST, err))?;
        if !st.is_success() {
            return Err(json_error_response(
                StatusCode::BAD_REQUEST,
                "There is no Mattermost account with that user ID on the project's Mattermost server.",
            ));
        }
        let username = val
            .get("username")
            .and_then(Value::as_str)
            .or_else(|| payload.get("username").and_then(Value::as_str))
            .unwrap_or("")
            .trim()
            .to_owned();
        let is_bot = val.get("is_bot").and_then(Value::as_bool).unwrap_or(false);
        return Ok(MattermostAccount {
            id: mm_id.to_owned(),
            username,
            is_bot,
        });
    }

    if let Some(raw_username) = payload
        .get("username")
        .and_then(Value::as_str)
        .map(str::trim)
        .map(|s| s.trim_start_matches('@'))
        .filter(|s| !s.is_empty())
    {
        let lookup_url = format!(
            "{server_url}/api/v4/users/username/{}",
            encode_path_segment(&raw_username.to_ascii_lowercase())
        );
        let (st, val) = pinned_json_call(
            &policy,
            MATTERMOST_SERVER_ADDRESS,
            Method::GET,
            &lookup_url,
            Some(access_token),
            None,
            None,
        )
        .await
        .map_err(|err| json_error_response(StatusCode::BAD_REQUEST, err))?;
        if !st.is_success() {
            return Err(json_error_response(
                StatusCode::BAD_REQUEST,
                "There is no Mattermost account with that username on the project's Mattermost server.",
            ));
        }
        let Some(id) = val
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| oauth_state::is_valid_mattermost_id(s))
        else {
            return Err(json_error_response(
                StatusCode::BAD_REQUEST,
                "Mattermost returned an invalid user ID.",
            ));
        };
        let username = val
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or(raw_username)
            .trim()
            .to_owned();
        let is_bot = val.get("is_bot").and_then(Value::as_bool).unwrap_or(false);
        return Ok(MattermostAccount {
            id: id.to_owned(),
            username,
            is_bot,
        });
    }

    // Fallback: look up by caller's OneUptime email address (`MattermostAPI.findAccountByEmail`).
    let email: Option<String> = sqlx::query_scalar(
        r#"SELECT "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| {
        tracing::warn!(error = %err, "Failed loading caller email for Mattermost link.");
        json_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to look up user email.",
        )
    })?;

    let Some(email_str) = email.filter(|e| !e.trim().is_empty()) else {
        return Err(json_error_response(
            StatusCode::BAD_REQUEST,
            "OneUptime could not find a Mattermost account with your email address. Enter your Mattermost username instead.",
        ));
    };

    let lookup_url = format!(
        "{server_url}/api/v4/users/email/{}",
        encode_path_segment(email_str.trim())
    );
    let (st, val) = pinned_json_call(
        &policy,
        MATTERMOST_SERVER_ADDRESS,
        Method::GET,
        &lookup_url,
        Some(access_token),
        None,
        None,
    )
    .await
    .map_err(|err| json_error_response(StatusCode::BAD_REQUEST, err))?;
    if !st.is_success() {
        return Err(json_error_response(
            StatusCode::BAD_REQUEST,
            "OneUptime could not find a Mattermost account with your email address. Enter your Mattermost username instead.",
        ));
    }
    let Some(id) = val
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| oauth_state::is_valid_mattermost_id(s))
    else {
        return Err(json_error_response(
            StatusCode::BAD_REQUEST,
            "Mattermost returned an invalid user ID.",
        ));
    };
    let username = val
        .get("username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let is_bot = val.get("is_bot").and_then(Value::as_bool).unwrap_or(false);
    Ok(MattermostAccount {
        id: id.to_owned(),
        username,
        is_bot,
    })
}

async fn send_mattermost_direct_message(
    server_url: &str,
    access_token: &str,
    bot_user_id: &str,
    target_user_id: &str,
    message: &str,
) -> Result<(), String> {
    let policy = webhook_ssrf_policy_from_process_env();
    let effective_bot_id = if !bot_user_id.trim().is_empty() {
        bot_user_id.trim().to_owned()
    } else {
        let (st, val) = pinned_json_call(
            &policy,
            MATTERMOST_SERVER_ADDRESS,
            Method::GET,
            &format!("{server_url}/api/v4/users/me"),
            Some(access_token),
            None,
            None,
        )
        .await?;
        if !st.is_success() {
            return Err(format!(
                "Mattermost rejected the bot access token (HTTP {st})."
            ));
        }
        val.get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Mattermost did not return the bot user ID.".to_string())?
            .to_owned()
    };

    let dm_body = json!([effective_bot_id, target_user_id]).to_string();
    let (dm_status, dm_json) = pinned_json_call(
        &policy,
        MATTERMOST_SERVER_ADDRESS,
        Method::POST,
        &format!("{server_url}/api/v4/channels/direct"),
        Some(access_token),
        Some("application/json"),
        Some(Bytes::from(dm_body)),
    )
    .await?;
    if !dm_status.is_success() {
        return Err(format!(
            "Mattermost refused to open a direct message channel (HTTP {dm_status})."
        ));
    }
    let channel_id = dm_json
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "Mattermost answered with a direct message channel OneUptime could not read."
                .to_string()
        })?;

    let post_body = json!({
        "channel_id": channel_id,
        "message": message,
    })
    .to_string();
    let (post_status, _) = pinned_json_call(
        &policy,
        MATTERMOST_SERVER_ADDRESS,
        Method::POST,
        &format!("{server_url}/api/v4/posts"),
        Some(access_token),
        Some("application/json"),
        Some(Bytes::from(post_body)),
    )
    .await?;
    if !post_status.is_success() {
        return Err(format!(
            "Mattermost refused to post the verification direct message (HTTP {post_status})."
        ));
    }
    Ok(())
}

/// `POST /api/mattermost/sign-in-link`: delivers a one-time browser-bound verification link
/// strictly via Mattermost DM, never returning the link in the HTTP response.
pub(super) async fn mattermost_sign_in_link(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let payload = parse_json_body(&body);
    if let Some(refused) = MATTERMOST_OF_A_MEMBER.refuse_caller(&headers, &payload) {
        return refused;
    }
    let Some(pool) = state.store.pg_pool() else {
        return MATTERMOST_OF_A_MEMBER.unavailable_response();
    };
    let (project_id, user_id) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };

    let row: Option<(String, String, Value)> = match sqlx::query_as(
        r#"SELECT "workspaceProjectId", "authToken", COALESCE("miscData", '{}'::jsonb)
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL
           ORDER BY COALESCE(("miscData"->>'isDefault')::boolean, false) DESC, "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(error = %err, "Failed loading Mattermost project auth token.");
            return json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to load Mattermost connection.",
            );
        }
    };
    let Some((team_id, server_url, access_token, bot_user_id)) =
        row.and_then(|(ws_team, raw_tok, misc)| {
            parse_mattermost_connection(&state, &raw_tok, &misc)
                .map(|(url, tok, _conn_team, bot)| (ws_team, url, tok, bot))
        })
    else {
        return json_error_response(StatusCode::BAD_REQUEST, MATTERMOST_NOT_CONNECTED_MESSAGE);
    };

    let account = match resolve_mattermost_account(
        pool,
        &server_url,
        &access_token,
        &bot_user_id,
        user_id,
        &payload,
    )
    .await
    {
        Ok(acc) => acc,
        Err(resp) => return resp,
    };

    if account.is_bot || (!bot_user_id.is_empty() && account.id == bot_user_id) {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "That is a bot account. Enter the username of your own Mattermost account.",
        );
    }

    if let Err(resp) = enforce_sign_in_link_rate_limit(
        &state,
        "mattermost-sign-in-link",
        user_id,
        "You have asked for several Mattermost links in the last few minutes. Use the latest one, or try again in 15 minutes.",
    )
    .await
    {
        return resp;
    }

    let start_page =
        oauth_state::ConnectStartPage::from_query(query.get("from").map(String::as_str));
    let mut state_payload = Map::new();
    state_payload.insert("mattermostUserId".to_owned(), json!(account.id));
    state_payload.insert("mattermostUsername".to_owned(), json!(account.username));
    state_payload.insert("teamId".to_owned(), json!(team_id));

    let created = match oauth_state::create_oauth_state(
        state.oauth_state_cache.as_ref(),
        &state.config,
        &headers,
        oauth_state::WorkspaceOAuthFlow::MattermostUserSignIn,
        &project_id.to_string(),
        &user_id.to_string(),
        start_page,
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
        encode_path_segment(&created.state)
    );
    let dm_body = format!(
        "Connect your Mattermost account to OneUptime: {url}\n\n\
         Open the link in the browser where you are signed in to OneUptime. It works once, for 15 minutes."
    );
    if let Err(err) = send_mattermost_direct_message(
        &server_url,
        &access_token,
        &bot_user_id,
        &account.id,
        &dm_body,
    )
    .await
    {
        return json_error_response(StatusCode::BAD_REQUEST, err);
    }

    let mut resp = Json(json!({ "username": account.username })).into_response();
    if let Ok(val) = HeaderValue::from_str(&created.set_cookie) {
        resp.headers_mut().append(header::SET_COOKIE, val);
    }
    resp
}
