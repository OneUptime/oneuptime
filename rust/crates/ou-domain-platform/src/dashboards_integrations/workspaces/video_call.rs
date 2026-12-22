//! VideoCallConnectionAPI (`/test` and `/zoom-transcript-reconnect`) handlers.

use super::{
    db_error_response, decrypt_platform_secret, extract_project_and_user_from_headers,
    json_error_response, parse_json_body, pinned_json_call, VIDEO_CALL_CONNECTION_TEST,
    ZOOM_TRANSCRIPT_RECONNECT,
};
use crate::state::PlatformDomainState;
use crate::video_call_oauth;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_config::EnvSource;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

// ---------- VideoCallConnectionAPI (/test & /zoom-transcript-reconnect) ----------

pub(in super::super) async fn video_call_connection_test(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let payload = parse_json_body(&body);
    if let Some(refused) = VIDEO_CALL_CONNECTION_TEST.refuse_caller(&headers, &payload) {
        return refused;
    }
    let Some(pool) = state.store.pg_pool() else {
        return VIDEO_CALL_CONNECTION_TEST.unavailable_response();
    };
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let Some(conn_id) = payload
        .get("videoCallConnectionId")
        .or_else(|| payload.get("connectionId"))
        .or_else(|| payload.get("_id"))
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
    else {
        return json_error_response(
            StatusCode::BAD_REQUEST,
            "videoCallConnectionId is required.",
        );
    };
    let owns_connection: Option<Uuid> = match sqlx::query_scalar(
        r#"SELECT "_id" FROM "VideoCallConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(row) => row,
        Err(err) => {
            tracing::warn!(error = %err, "Failed checking VideoCallConnection ownership.");
            return json_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to verify video call connection.",
            );
        }
    };
    if owns_connection.is_none() {
        return json_error_response(StatusCode::NOT_FOUND, "Video call connection not found.");
    }
    let env = EnvSource::from_process_env().unwrap_or_default();
    let live_oauth = state
        .oauth_provider
        .as_video_call_oauth()
        .cloned()
        .unwrap_or_else(|| video_call_oauth::LiveVideoCallOAuthProvider::from_env(&env));
    let store = video_call_oauth::VideoCallOAuthTokenStore::new(
        live_oauth.clone(),
        state.config.encryption_secret.clone(),
        state.config.previous_encryption_secret.clone(),
    );
    let resolved = match store
        .get_access_token(pool, conn_id, Some(project_id), state.config.now())
        .await
    {
        Ok(tok) => tok,
        Err(err) => {
            if let Err(db_err) = sqlx::query(
                r#"UPDATE "VideoCallConnection"
                   SET "lastError" = $3, "lastErrorAt" = NOW(), "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(conn_id)
            .bind(project_id)
            .bind(&err)
            .execute(pool)
            .await
            {
                tracing::warn!(
                    error = %db_err,
                    connection_id = %conn_id,
                    "Failed recording VideoCallConnection test error."
                );
            }
            return json_error_response(StatusCode::BAD_REQUEST, err);
        }
    };
    let probe_url = match resolved.provider {
        video_call_oauth::VideoCallOAuthProviderKind::Zoom => {
            let base = resolved
                .api_base_url
                .as_deref()
                .unwrap_or(&live_oauth.config.zoom_api_base_url)
                .trim_end_matches('/');
            format!("{base}/users/me")
        }
        video_call_oauth::VideoCallOAuthProviderKind::GoogleMeet => {
            "https://openidconnect.googleapis.com/v1/userinfo".to_owned()
        }
        video_call_oauth::VideoCallOAuthProviderKind::MicrosoftTeams => {
            format!(
                "{}/v1.0/organization",
                live_oauth
                    .config
                    .microsoft_graph_origin
                    .trim_end_matches('/')
            )
        }
    };
    match pinned_json_call(
        &live_oauth.config.ssrf_policy,
        Method::GET,
        &probe_url,
        Some(&resolved.access_token),
        None,
        None,
    )
    .await
    {
        Ok((st, _)) if st.is_success() => {
            if let Err(db_err) = sqlx::query(
                r#"UPDATE "VideoCallConnection"
                   SET "lastError" = NULL, "lastErrorAt" = NULL, "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(conn_id)
            .bind(project_id)
            .execute(pool)
            .await
            {
                tracing::warn!(
                    error = %db_err,
                    connection_id = %conn_id,
                    "Failed clearing VideoCallConnection test error."
                );
            }
            Json(json!({
                "ok": true,
                "provider": resolved.provider.db_value(),
                "message": format!("{} connection is working.", resolved.provider.display_name()),
            }))
            .into_response()
        }
        Ok((st, _)) => json_error_response(
            StatusCode::BAD_REQUEST,
            format!(
                "{} connection test returned HTTP {st}.",
                resolved.provider.display_name()
            ),
        ),
        Err(err) => json_error_response(StatusCode::BAD_REQUEST, err),
    }
}

pub(in super::super) async fn video_call_zoom_transcript_reconnect(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    let empty = json!({});
    if let Some(refused) = ZOOM_TRANSCRIPT_RECONNECT.refuse_caller(&headers, &empty) {
        return refused;
    }
    let Some(pool) = state.store.pg_pool() else {
        return ZOOM_TRANSCRIPT_RECONNECT.unavailable_response();
    };
    let (project_id, _) = match extract_project_and_user_from_headers(&headers) {
        Ok(ids) => ids,
        Err(resp) => return resp,
    };
    let rows = match sqlx::query(
        r#"SELECT "_id", "name", "connectedAccount", "secrets"
           FROM "VideoCallConnection"
           WHERE "projectId" = $1
             AND "provider" = 'Zoom'
             AND "authMethod" = 'OAuth'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            return db_error_response(
                "Failed reading Zoom connections for transcript reconnect check.",
                &err,
            );
        }
    };

    let mut needs_reconnect: Vec<Value> = Vec::new();
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let name: String = row.try_get("name").unwrap_or_default();
        let account: Option<String> = row.try_get("connectedAccount").ok().flatten();
        let secrets_raw: Option<String> = row.try_get("secrets").ok().flatten();
        let scope_str = secrets_raw
            .as_deref()
            .map(|s| decrypt_platform_secret(&state, s))
            .and_then(|plain| serde_json::from_str::<Value>(&plain).ok())
            .and_then(|v| v.get("scope").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default();
        let has_recording_scope = scope_str
            .split_whitespace()
            .any(|s| s.starts_with("cloud_recording:read"));
        if !has_recording_scope {
            needs_reconnect.push(json!({
                "connectionId": id.to_string(),
                "name": name,
                "connectedAccount": account,
            }));
        }
    }
    Json(json!({ "connections": needs_reconnect })).into_response()
}
