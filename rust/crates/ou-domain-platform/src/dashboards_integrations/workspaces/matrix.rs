//! Matrix workspace connect, test, and authenticated Appservice transaction routes.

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
use ou_crypto::{constant_time_eq_bytes, encrypt as encrypt_secret};
use ou_notifications::custom_channel::webhook_ssrf_policy_from_process_env;
use parking_lot::Mutex as SyncMutex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, LazyLock};
use uuid::Uuid;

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
