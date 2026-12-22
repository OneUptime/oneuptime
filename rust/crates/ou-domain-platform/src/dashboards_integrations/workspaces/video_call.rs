//! VideoCallConnectionAPI (`/test` and `/zoom-transcript-reconnect`) handlers
//! matching Node `VideoCallConnectionAPI.ts` and `ZoomTranscriptReconnect.ts`.

use super::{
    db_error_response, decrypt_platform_secret, extract_project_and_user_from_headers,
    json_error_response, parse_json_body, VIDEO_CALL_CONNECTION_TEST, ZOOM_TRANSCRIPT_RECONNECT,
};
use crate::state::PlatformDomainState;
use crate::video_call_oauth;
use crate::RequestHeaders;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use ou_config::EnvSource;
use ou_notifications::video_calls::{
    create_meeting_for_ephemeral_settings, create_meeting_for_saved_connection,
    EphemeralVideoCallConnection, UnifiedVideoCallTokenStore, VideoCallMeetingRequest,
    VideoCallProviderEndpoints,
};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

fn test_meeting_request() -> VideoCallMeetingRequest {
    VideoCallMeetingRequest {
        title: "OneUptime test call".to_owned(),
        description: Some(
            "A test meeting OneUptime created to check a video call connection. It is safe to delete."
                .to_owned(),
        ),
        record_and_transcribe: false,
    }
}

fn provider_endpoints_from_oauth(
    live_oauth: &video_call_oauth::LiveVideoCallOAuthProvider,
) -> VideoCallProviderEndpoints {
    let mut endpoints = VideoCallProviderEndpoints::from_env();
    let cfg = &live_oauth.config;
    endpoints.zoom_client_id = cfg.zoom.as_ref().map(|c| c.client_id.clone());
    endpoints.zoom_client_secret = cfg.zoom.as_ref().map(|c| c.client_secret.clone());
    endpoints.zoom_token_url = cfg.zoom_token_url.clone();
    endpoints.zoom_api_base_url = cfg.zoom_api_base_url.clone();
    endpoints.google_client_id = cfg.google_meet.as_ref().map(|c| c.client_id.clone());
    endpoints.google_client_secret = cfg.google_meet.as_ref().map(|c| c.client_secret.clone());
    endpoints.google_token_url = cfg.google_token_url.clone();
    endpoints.microsoft_client_id = cfg.microsoft_teams.as_ref().map(|c| c.client_id.clone());
    endpoints.microsoft_client_secret = cfg
        .microsoft_teams
        .as_ref()
        .map(|c| c.client_secret.clone());
    endpoints.microsoft_tenant_id = cfg
        .microsoft_teams
        .as_ref()
        .and_then(|c| c.tenant_id.clone());
    endpoints.microsoft_sign_in_origin = cfg.microsoft_sign_in_origin.clone();
    endpoints.microsoft_graph_origin = cfg.microsoft_graph_origin.clone();
    endpoints
}

fn parse_json_object_field(val: Option<&Value>, label: &str) -> Result<Map<String, Value>, String> {
    match val {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(map)) => Ok(map.clone()),
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(Map::new());
            }
            serde_json::from_str::<Value>(trimmed)
                .ok()
                .and_then(|v| v.as_object().cloned())
                .ok_or_else(|| format!("{label} must be a JSON object."))
        }
        Some(_) => Err(format!("{label} must be a JSON object.")),
    }
}

/// Merges provided secret edits over stored secrets by Node's rule
/// (`VideoCallConnectionSettingsUtil.mergeSecrets`):
/// - non-empty string replaces the stored secret
/// - empty string `""` keeps the stored secret
/// - `null` removes the stored secret
fn merge_video_call_secrets(
    stored: &Map<String, Value>,
    provided: &Map<String, Value>,
) -> Map<String, Value> {
    let mut merged = stored.clone();
    for (key, value) in provided {
        match value {
            Value::Null => {
                merged.remove(key);
            }
            Value::String(s) if s.trim().is_empty() => {}
            other => {
                merged.insert(key.clone(), other.clone());
            }
        }
    }
    merged
}

fn normalize_video_call_provider(raw: &str) -> Option<&'static str> {
    match raw.trim() {
        "Zoom" => Some("Zoom"),
        "GoogleMeet" => Some("GoogleMeet"),
        "MicrosoftTeams" => Some("MicrosoftTeams"),
        "CustomLink" => Some("CustomLink"),
        _ => None,
    }
}

fn provider_display_name(provider: &str) -> &str {
    match provider {
        "Zoom" => "Zoom",
        "GoogleMeet" => "Google Meet",
        "MicrosoftTeams" => "Microsoft Teams",
        "CustomLink" => "Meeting link",
        other => other,
    }
}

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

    let env = EnvSource::from_process_env().unwrap_or_default();
    let live_oauth = state
        .oauth_provider
        .as_video_call_oauth()
        .cloned()
        .unwrap_or_else(|| video_call_oauth::LiveVideoCallOAuthProvider::from_env(&env));
    let endpoints = provider_endpoints_from_oauth(&live_oauth);
    let token_store = UnifiedVideoCallTokenStore::new(
        endpoints.clone(),
        state.config.encryption_secret.clone(),
        state.config.previous_encryption_secret.clone(),
    )
    .with_ssrf_policy(live_oauth.config.ssrf_policy.clone())
    .with_microsoft_cloud_error(live_oauth.config.microsoft_cloud_error.clone());
    let request = test_meeting_request();

    let raw_connection_id = payload
        .get("connectionId")
        .or_else(|| payload.get("videoCallConnectionId"))
        .or_else(|| payload.get("_id"))
        .filter(|v| !v.is_null());

    let meeting_result = if let Some(id_val) = raw_connection_id {
        let Some(conn_id) = id_val.as_str().and_then(|s| Uuid::parse_str(s.trim()).ok()) else {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                "A valid connection ID is required.",
            );
        };
        let row = match sqlx::query(
            r#"SELECT "provider", "authMethod", "name", "connectedAccount", "config", "secrets"
               FROM "VideoCallConnection"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(conn_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        {
            Ok(Some(row)) => row,
            Ok(None) => {
                return json_error_response(
                    StatusCode::NOT_FOUND,
                    "Video call connection not found.",
                );
            }
            Err(err) => {
                tracing::warn!(error = %err, "Failed checking VideoCallConnection ownership.");
                return json_error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to verify video call connection.",
                );
            }
        };

        let has_config_overlay = payload.get("config").is_some();
        let has_secrets_overlay = payload.get("secrets").is_some();
        if !has_config_overlay && !has_secrets_overlay {
            create_meeting_for_saved_connection(
                pool,
                &endpoints,
                &token_store,
                conn_id,
                Some(project_id),
                &request,
            )
            .await
        } else {
            let provider = row
                .try_get::<Option<String>, _>("provider")
                .ok()
                .flatten()
                .map(|s| s.trim().to_owned())
                .unwrap_or_default();
            let auth_method = row
                .try_get::<Option<String>, _>("authMethod")
                .ok()
                .flatten()
                .unwrap_or_else(|| "AppCredentials".to_owned());
            let is_oauth = auth_method.eq_ignore_ascii_case("OAuth");
            if is_oauth && has_secrets_overlay {
                return json_error_response(
                    StatusCode::BAD_REQUEST,
                    "A connection made by signing in is tested with its own sign-in. Send only its configuration.",
                );
            }
            let stored_config_val: Option<Value> = row.try_get("config").ok().flatten();
            let stored_config =
                match parse_json_object_field(stored_config_val.as_ref(), "Configuration") {
                    Ok(m) => m,
                    Err(e) => return json_error_response(StatusCode::BAD_REQUEST, e),
                };
            let config = if has_config_overlay {
                match parse_json_object_field(payload.get("config"), "Configuration") {
                    Ok(m) => m,
                    Err(e) => return json_error_response(StatusCode::BAD_REQUEST, e),
                }
            } else {
                stored_config
            };
            let secrets = if is_oauth {
                Map::new()
            } else {
                let stored_raw: Option<String> = row.try_get("secrets").ok().flatten();
                let stored_secrets = token_store.decrypt_secrets_json(stored_raw.as_deref());
                let provided_secrets =
                    match parse_json_object_field(payload.get("secrets"), "Credentials") {
                        Ok(m) => m,
                        Err(e) => return json_error_response(StatusCode::BAD_REQUEST, e),
                    };
                merge_video_call_secrets(&stored_secrets, &provided_secrets)
            };
            let ephemeral = EphemeralVideoCallConnection {
                provider,
                name: row.try_get::<Option<String>, _>("name").ok().flatten(),
                is_oauth,
                connected_account: row
                    .try_get::<Option<String>, _>("connectedAccount")
                    .ok()
                    .flatten(),
                config,
                secrets,
            };
            let oauth_ref = is_oauth.then_some((pool, conn_id, Some(project_id)));
            create_meeting_for_ephemeral_settings(
                &endpoints,
                &token_store,
                &ephemeral,
                oauth_ref,
                &request,
            )
            .await
        }
    } else {
        // Unsaved create form test: `{ provider, config, secrets }`
        let Some(provider) = payload
            .get("provider")
            .and_then(Value::as_str)
            .and_then(normalize_video_call_provider)
        else {
            return json_error_response(
                StatusCode::BAD_REQUEST,
                "A valid video call provider or connectionId is required.",
            );
        };
        let config = match parse_json_object_field(payload.get("config"), "Configuration") {
            Ok(m) => m,
            Err(e) => return json_error_response(StatusCode::BAD_REQUEST, e),
        };
        let secrets = match parse_json_object_field(payload.get("secrets"), "Credentials") {
            Ok(m) => m,
            Err(e) => return json_error_response(StatusCode::BAD_REQUEST, e),
        };
        let ephemeral = EphemeralVideoCallConnection {
            provider: provider.to_owned(),
            name: None,
            is_oauth: false,
            connected_account: None,
            config,
            secrets,
        };
        create_meeting_for_ephemeral_settings(&endpoints, &token_store, &ephemeral, None, &request)
            .await
    };

    match meeting_result {
        Ok(meeting) => Json(json!({
            "ok": true,
            "provider": meeting.provider,
            "joinUrl": meeting.join_url,
            "message": format!("{} connection is working.", provider_display_name(&meeting.provider)),
        }))
        .into_response(),
        Err(err) => json_error_response(StatusCode::BAD_REQUEST, err),
    }
}

#[derive(Debug, Clone)]
struct ZoomSignInGrant {
    granted_scope: String,
    signed_in_at: Option<DateTime<Utc>>,
}

fn grants_zoom_transcripts(scope: &str) -> bool {
    scope
        .split_whitespace()
        .any(|token| token.starts_with("cloud_recording:read"))
}

fn read_zoom_grant(
    state: &PlatformDomainState,
    secrets_raw: Option<&str>,
) -> Option<ZoomSignInGrant> {
    let raw = secrets_raw?.trim();
    if raw.is_empty() {
        return None;
    }
    let plain = decrypt_platform_secret(state, raw);
    let parsed = serde_json::from_str::<Value>(&plain).ok()?;
    let granted_scope = parsed
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let signed_in_at = parsed
        .get("signedInAt")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));
    Some(ZoomSignInGrant {
        granted_scope,
        signed_in_at,
    })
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

    // Match Node `ZoomTranscriptReconnect.getConnectionsToReconnect`: return nothing while this
    // server does not have its own Zoom OAuth app configured.
    let env = EnvSource::from_process_env().unwrap_or_default();
    let live_oauth = state
        .oauth_provider
        .as_video_call_oauth()
        .cloned()
        .unwrap_or_else(|| video_call_oauth::LiveVideoCallOAuthProvider::from_env(&env));
    if live_oauth.config.zoom.is_none() {
        return Json(json!({ "connections": [] })).into_response();
    }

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

    let mut missing: Vec<(Uuid, String, Option<String>, ZoomSignInGrant)> = Vec::new();
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let secrets_raw: Option<String> = row.try_get("secrets").ok().flatten();
        let Some(grant) = read_zoom_grant(&state, secrets_raw.as_deref()) else {
            continue;
        };
        if !grant.granted_scope.is_empty() && !grants_zoom_transcripts(&grant.granted_scope) {
            let name: String = row.try_get("name").unwrap_or_default();
            let account: Option<String> = row.try_get("connectedAccount").ok().flatten();
            missing.push((id, name, account, grant));
        }
    }

    if missing.is_empty() {
        return Json(json!({ "connections": [] })).into_response();
    }

    // Check whether ANY Zoom OAuth sign-in on this server has been granted a transcript scope,
    // and track the newest `signedInAt` among them (`ZoomTranscriptReconnect.getAppGrant`).
    let server_secrets: Vec<Option<String>> = match sqlx::query_scalar(
        r#"SELECT "secrets"
           FROM "VideoCallConnection"
           WHERE "provider" = 'Zoom'
             AND "authMethod" = 'OAuth'
             AND "deletedAt" IS NULL"#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            return db_error_response(
                "Failed reading server Zoom grants for transcript reconnect check.",
                &err,
            );
        }
    };

    let mut app_is_granted = false;
    let mut app_newest_signed_in_at: Option<DateTime<Utc>> = None;
    for raw in server_secrets {
        let Some(grant) = read_zoom_grant(&state, raw.as_deref()) else {
            continue;
        };
        if !grants_zoom_transcripts(&grant.granted_scope) {
            continue;
        }
        app_is_granted = true;
        if let Some(at) = grant.signed_in_at {
            if app_newest_signed_in_at.is_none_or(|prev| at > prev) {
                app_newest_signed_in_at = Some(at);
            }
        }
    }

    if !app_is_granted {
        return Json(json!({ "connections": [] })).into_response();
    }

    let mut needs_reconnect: Vec<Value> = Vec::new();
    for (id, name, account, grant) in missing {
        let should_reconnect = match grant.signed_in_at {
            None => true,
            Some(conn_at) => app_newest_signed_in_at.is_some_and(|app_at| app_at > conn_at),
        };
        if should_reconnect {
            needs_reconnect.push(json!({
                "_id": id.to_string(),
                "name": name,
                "connectedAccount": account,
            }));
        }
    }
    Json(json!({ "connections": needs_reconnect })).into_response()
}
