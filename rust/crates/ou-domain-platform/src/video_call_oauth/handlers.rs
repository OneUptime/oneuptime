//! OAuth authorize, callback, deauthorization webhook, and connection lifecycle handlers.

use super::provider::*;
use super::token_store::*;
use super::*;
use crate::caller::RequestHeaders;
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::not_served::ZOOM_EVENTS_NOT_SET_UP;
use crate::oauth_state::{
    consume_oauth_state, create_oauth_state, page_url, provider_error_from_query,
    redirect_response, redirect_with_error, redirect_with_notice, ConnectCallbackError,
    ConnectProviderNotice, ConnectStartPage, WorkspaceOAuthStateRecord,
};
use crate::state::{CredentialKind, PlatformDomainState};
use crate::{assert_credentials_present, PlatformError};
use axum::body::Bytes;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use ou_db_pg::table_permission::{assert_may_change_every_record, ModelPermissions};
use ou_db_pg::{find_table, DatabaseRequestType, DbError};
use ou_notifications::chat_members::{member_props, ChatRefusal};
use ou_notifications::video_calls::{hold_video_call_sign_in, video_call_sign_in_key};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

// ============================================================================
// HTTP Route Handlers (Authorize URL, Callback Redirect, Zoom Webhook Events)
// ============================================================================

/// Handles `GET /api/video-call-oauth/{provider}/authorize-url` with Node's
/// exact check ordering: `assertMayStart` BEFORE the provider set-up check,
/// then minting `WorkspaceOAuthState` with `Set-Cookie` + `{ authorizationUrl }`.
pub async fn handle_authorize_url(
    state: &PlatformDomainState,
    live: &LiveVideoCallOAuthProvider,
    headers: &RequestHeaders,
    provider_slug: &str,
    query: &HashMap<String, String>,
) -> Result<Response, PlatformError> {
    let provider = VideoCallOAuthProviderKind::from_slug(provider_slug).ok_or_else(|| {
        PlatformError::NotFound(format!(
            "Unknown video call OAuth provider: {provider_slug}"
        ))
    })?;

    // 1. `assertMayStart` checks BEFORE the provider set-up check so callers who
    //    cannot connect never learn how the server is configured.
    let start = assert_may_start(state, headers, provider, query).await?;

    // 2. Provider app set-up check.
    if live.config.credentials(provider).is_none() {
        return Err(PlatformError::BadData(provider.not_configured_message()));
    }

    // 3. For Microsoft Teams, check if project records & transcribes incident calls.
    let record_and_transcribe = if provider == VideoCallOAuthProviderKind::MicrosoftTeams {
        is_recording_incident_calls(state, &start.project_id).await
    } else {
        false
    };

    let mut payload_map = Map::new();
    if let Some(ref conn_id) = start.reconnect_connection_id {
        payload_map.insert("connectionId".to_string(), Value::String(conn_id.clone()));
    }
    if record_and_transcribe {
        payload_map.insert(
            RECORD_AND_TRANSCRIBE_PAYLOAD_KEY.to_string(),
            Value::Bool(true),
        );
    }
    let payload = (!payload_map.is_empty()).then_some(payload_map);

    let created = create_oauth_state(
        state.oauth_state_cache.as_ref(),
        &state.config,
        headers,
        provider.oauth_flow(),
        &start.project_id,
        &start.user_id,
        ConnectStartPage::ProjectSettings,
        false,
        payload,
    )
    .await
    .map_err(PlatformError::Internal)?;

    let authorization_url = live.build_authorization_url(
        &state.config,
        provider,
        &created.state,
        record_and_transcribe,
    )?;

    let mut resp_headers = HeaderMap::new();
    if let Ok(cookie_val) = HeaderValue::from_str(&created.set_cookie) {
        resp_headers.insert(header::SET_COOKIE, cookie_val);
    }

    let body = json!({
        "authorizationUrl": authorization_url,
        "authorizeUrl": authorization_url,
        "provider": provider.slug(),
        "state": created.state,
    });
    Ok((StatusCode::OK, resp_headers, Json(body)).into_response())
}

/// Handles `GET /api/video-call-oauth/{provider}/callback`: ALWAYS redirects
/// the browser (`302 Found` + `no-store`) back to the Dashboard Video Calls
/// page or `/dashboard/connect-return`.
pub async fn handle_callback(
    state: &PlatformDomainState,
    live: &LiveVideoCallOAuthProvider,
    req_headers: &HeaderMap,
    provider_slug: &str,
    query: &HashMap<String, String>,
) -> Result<Response, PlatformError> {
    let provider = VideoCallOAuthProviderKind::from_slug(provider_slug).ok_or_else(|| {
        PlatformError::NotFound(format!(
            "Unknown video call OAuth provider: {provider_slug}"
        ))
    })?;
    let connect_provider = provider.connect_provider();

    // Zoom App Marketplace-initiated sign-in: `code` present, NO `state` key, NO `error` key.
    if provider == VideoCallOAuthProviderKind::Zoom
        && !query.contains_key("state")
        && !query.contains_key("error")
        && query.get("code").is_some_and(|c| !c.trim().is_empty())
    {
        return Ok(redirect_with_notice(
            &state.config,
            connect_provider,
            ConnectProviderNotice::ZoomAdded,
        ));
    }

    // Consume single-use, browser-bound WorkspaceOAuthState for THIS provider's flow only.
    let state_token = query.get("state").map(String::as_str);
    let Some(record) = consume_oauth_state(
        state.oauth_state_cache.as_ref(),
        req_headers,
        state_token,
        &[provider.oauth_flow()],
        state.config.now(),
    )
    .await
    else {
        return Ok(redirect_with_error(
            &state.config,
            connect_provider,
            None,
            ConnectCallbackError::LinkInvalid,
        ));
    };

    let reconnect_id = record
        .payload
        .as_ref()
        .and_then(|p| p.get("connectionId"))
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok());

    // Re-check permissions as the user is NOW (`VideoCallConnectAccess.assertMayFinish`).
    if let Err(err_code) = assert_may_finish(state, &record, reconnect_id.is_some()).await {
        return Ok(redirect_with_error(
            &state.config,
            connect_provider,
            Some(&record),
            err_code,
        ));
    }

    // Provider-reported error (`?error=access_denied`, etc.).
    if let Some(provider_err) = provider_error_from_query(query) {
        return Ok(redirect_with_error(
            &state.config,
            connect_provider,
            Some(&record),
            provider_err,
        ));
    }

    if live.config.credentials(provider).is_none() {
        return Ok(redirect_with_error(
            &state.config,
            connect_provider,
            Some(&record),
            ConnectCallbackError::NotConfigured,
        ));
    }

    let Some(code) = query
        .get("code")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return Ok(redirect_with_error(
            &state.config,
            connect_provider,
            Some(&record),
            ConnectCallbackError::CouldNotFinish,
        ));
    };

    let record_and_transcribe = record
        .payload
        .as_ref()
        .and_then(|p| p.get(RECORD_AND_TRANSCRIBE_PAYLOAD_KEY))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let grant = match live
        .exchange_code(&state.config, provider, code, record_and_transcribe)
        .await
    {
        Ok(g) => g,
        Err(ExchangeFailure::NotConfigured) => {
            return Ok(redirect_with_error(
                &state.config,
                connect_provider,
                Some(&record),
                ConnectCallbackError::NotConfigured,
            ));
        }
        Err(ExchangeFailure::PermissionNotGranted) => {
            return Ok(redirect_with_error(
                &state.config,
                connect_provider,
                Some(&record),
                ConnectCallbackError::VideoCallPermissionNotGranted,
            ));
        }
        Err(ExchangeFailure::WorkAccountRequired) => {
            return Ok(redirect_with_error(
                &state.config,
                connect_provider,
                Some(&record),
                ConnectCallbackError::VideoCallWorkAccountRequired,
            ));
        }
        Err(ExchangeFailure::CouldNotFinish(reason)) => {
            tracing::warn!(provider = provider.slug(), %reason, "Video call OAuth code exchange failed");
            return Ok(redirect_with_error(
                &state.config,
                connect_provider,
                Some(&record),
                ConnectCallbackError::CouldNotFinish,
            ));
        }
    };

    let connection_id = match connect_with_sign_in(state, &record, provider, &grant, reconnect_id)
        .await
    {
        Ok(id) => id,
        Err(err) => {
            tracing::warn!(provider = provider.slug(), error = %err, "Failed persisting VideoCallConnection");
            return Ok(redirect_with_error(
                &state.config,
                connect_provider,
                Some(&record),
                ConnectCallbackError::CouldNotFinish,
            ));
        }
    };

    let location = page_url(
        &state.config,
        connect_provider,
        &record.project_id,
        record.start_page,
        &[("connected", &connection_id)],
    );
    Ok(redirect_response(&location))
}

/// Handles `POST /api/video-call-oauth/zoom/events`:
/// - refuses with `400 ZOOM_EVENTS_NOT_SET_UP` when unset;
/// - verifies `x-zm-signature` + replay window over the exact raw request bytes
///   (`422 "This event is not signed by Zoom."` on mismatch);
/// - answers `endpoint.url_validation` with `{ plainToken, encryptedToken }`;
/// - handles `app_deauthorized` by calling `removeSignIn` on PostgreSQL.
pub async fn handle_zoom_events(
    state: &PlatformDomainState,
    live: &LiveVideoCallOAuthProvider,
    req_headers: &HeaderMap,
    raw_body: Bytes,
) -> Result<Response, PlatformError> {
    let Some((client_id, secret_token)) = live.config.zoom_events_credentials() else {
        return Err(PlatformError::BadData(ZOOM_EVENTS_NOT_SET_UP.to_string()));
    };

    let timestamp = req_headers
        .get(ZOOM_TIMESTAMP_HEADER)
        .and_then(|v| v.to_str().ok());
    let signature = req_headers
        .get(ZOOM_SIGNATURE_HEADER)
        .and_then(|v| v.to_str().ok());
    let raw_str = std::str::from_utf8(&raw_body).unwrap_or("");

    if !is_signed_by_zoom(
        secret_token,
        timestamp,
        signature,
        raw_str,
        state.config.now(),
    ) {
        return Err(PlatformError::NotAuthorized(
            "This event is not signed by Zoom.".to_string(),
        ));
    }

    let body: Value = serde_json::from_slice(&raw_body).unwrap_or_else(|_| json!({}));
    let event = body.get("event").and_then(Value::as_str).unwrap_or("");

    if event == ZOOM_URL_VALIDATION_EVENT {
        let plain = body
            .get("payload")
            .and_then(|p| p.get("plainToken"))
            .and_then(Value::as_str);
        let answer = zoom_url_validation_answer(secret_token, plain).ok_or_else(|| {
            PlatformError::BadData("The validation request has no token.".to_string())
        })?;
        return Ok((StatusCode::OK, Json(answer)).into_response());
    }

    if event == ZOOM_DEAUTHORIZED_EVENT {
        if let Some(user_id) = read_zoom_deauthorization(&body, client_id) {
            let removed = remove_sign_in(
                state,
                VideoCallOAuthProviderKind::Zoom,
                &user_id,
                ZOOM_SIGN_IN_REMOVED_MESSAGE,
            )
            .await?;
            tracing::info!(
                removed_connections = removed,
                "Zoom reported OneUptime removed from a Zoom account; signed out video call connection(s)."
            );
        }
    }

    Ok((StatusCode::OK, Json(json!({}))).into_response())
}

// ============================================================================
// Authorization (`VideoCallConnectAccess`)
// ============================================================================

pub(super) struct ValidatedConnectStart {
    pub(super) project_id: String,
    pub(super) user_id: String,
    pub(super) reconnect_connection_id: Option<String>,
}

pub(super) async fn assert_may_start(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    provider: VideoCallOAuthProviderKind,
    query: &HashMap<String, String>,
) -> Result<ValidatedConnectStart, PlatformError> {
    // Missing session passes through as 401; all authorization refusals use the
    // unified `VIDEO_CALL_CONNECT_PERMISSION_MESSAGE` (422).
    let principal = assert_credentials_present(headers)?;
    let user_id = match principal.kind {
        CredentialKind::HumanSession => principal.user_id.clone().ok_or_else(|| {
            PlatformError::NotAuthorized(VIDEO_CALL_CONNECT_PERMISSION_MESSAGE.to_string())
        })?,
        _ => {
            return Err(PlatformError::NotAuthorized(
                VIDEO_CALL_CONNECT_PERMISSION_MESSAGE.to_string(),
            ));
        }
    };
    let project_id = principal
        .project_id
        .clone()
        .ok_or_else(|| PlatformError::BadData("tenantid header is required.".to_string()))?;
    if !principal.is_project_member || principal.is_read_only {
        return Err(PlatformError::NotAuthorized(
            VIDEO_CALL_CONNECT_PERMISSION_MESSAGE.to_string(),
        ));
    }

    let reconnect_uuid = parse_optional_connection_id(
        query
            .get(VIDEO_CALL_RECONNECT_QUERY_PARAM)
            .map(String::as_str),
    )?;

    let props = headers.props()?;
    let op = if reconnect_uuid.is_some() {
        DatabaseRequestType::Update
    } else {
        DatabaseRequestType::Create
    };
    if let Some(table) = find_table("VideoCallConnection") {
        let model = ModelPermissions::for_table(table);
        if assert_may_change_every_record(
            &model,
            props,
            op,
            VIDEO_CALL_CONNECT_PERMISSION_MESSAGE,
            None,
        )
        .is_err()
        {
            return Err(PlatformError::NotAuthorized(
                VIDEO_CALL_CONNECT_PERMISSION_MESSAGE.to_string(),
            ));
        }
    }

    if let Some(pool) = state.store.pg_pool() {
        let project_uuid = Uuid::parse_str(&project_id)
            .map_err(|_| PlatformError::BadData("Invalid project ID.".to_string()))?;
        let user_uuid = Uuid::parse_str(&user_id).map_err(|_| {
            PlatformError::NotAuthorized(VIDEO_CALL_CONNECT_PERMISSION_MESSAGE.to_string())
        })?;

        // Enforce live User.isBlocked and Project.isBlocked checks against PostgreSQL.
        let user_row: Option<(bool, bool)> = sqlx::query_as(
            r#"SELECT COALESCE("isBlocked", false), COALESCE("isMasterAdmin", false)
               FROM "User"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(user_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|err| PlatformError::Internal(err.to_string()))?;
        let Some((user_blocked, is_master_admin)) = user_row else {
            return Err(PlatformError::NotAuthorized(
                VIDEO_CALL_CONNECT_PERMISSION_MESSAGE.to_string(),
            ));
        };
        if user_blocked {
            return Err(PlatformError::NotAuthorized(
                VIDEO_CALL_CONNECT_PERMISSION_MESSAGE.to_string(),
            ));
        }
        let proj_blocked: Option<bool> = sqlx::query_scalar(
            r#"SELECT COALESCE("isBlocked", false)
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|err| PlatformError::Internal(err.to_string()))?;
        match proj_blocked {
            None => {
                return Err(PlatformError::NotAuthorized(
                    VIDEO_CALL_CONNECT_PERMISSION_MESSAGE.to_string(),
                ));
            }
            Some(true) if !is_master_admin && !props.is_master_admin => {
                return Err(PlatformError::NotAuthorized(
                    VIDEO_CALL_CONNECT_PERMISSION_MESSAGE.to_string(),
                ));
            }
            _ => {}
        }

        if let Some(conn_uuid) = reconnect_uuid {
            let Some(table) = find_table("VideoCallConnection") else {
                return Err(PlatformError::Internal(
                    "VideoCallConnection table metadata missing.".to_string(),
                ));
            };
            let service = state
                .hooked_service
                .clone()
                .unwrap_or_else(|| std::sync::Arc::new(dashboard_pg_service(pool, state)));
            let mut query_map = Map::new();
            query_map.insert("_id".to_string(), Value::String(conn_uuid.to_string()));
            query_map.insert("projectId".to_string(), Value::String(project_id.clone()));
            let mut select_map = Map::new();
            select_map.insert("_id".to_string(), Value::Bool(true));
            select_map.insert("projectId".to_string(), Value::Bool(true));
            select_map.insert("provider".to_string(), Value::Bool(true));
            select_map.insert("authMethod".to_string(), Value::Bool(true));
            let found = service
                .find_by(
                    table,
                    query_map,
                    Some(&select_map),
                    None,
                    0,
                    1,
                    props,
                    false,
                )
                .await
                .map_err(|err| match err {
                    DbError::NotAuthorized(_) | DbError::Forbidden(_) => {
                        PlatformError::NotAuthorized(
                            VIDEO_CALL_CONNECT_PERMISSION_MESSAGE.to_string(),
                        )
                    }
                    err @ DbError::PaymentRequired(_) => map_db_error(err),
                    other => PlatformError::Internal(other.to_string()),
                })?;
            let matches_provider = found.rows.first().is_some_and(|r| {
                r.get("provider").and_then(Value::as_str) == Some(provider.db_value())
                    && r.get("authMethod").and_then(Value::as_str) == Some("OAuth")
            });
            if !matches_provider {
                return Err(PlatformError::BadData(format!(
                    "No {} connection made by signing in has this ID in the project.",
                    provider.display_name()
                )));
            }
        }
    }

    Ok(ValidatedConnectStart {
        project_id,
        user_id,
        reconnect_connection_id: reconnect_uuid.map(|u| u.to_string()),
    })
}

pub(super) async fn assert_may_finish(
    state: &PlatformDomainState,
    record: &WorkspaceOAuthStateRecord,
    is_reconnect: bool,
) -> Result<(), ConnectCallbackError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(());
    };
    let (Ok(project_uuid), Ok(user_uuid)) = (
        Uuid::parse_str(&record.project_id),
        Uuid::parse_str(&record.user_id),
    ) else {
        return Err(ConnectCallbackError::NoPermission);
    };

    // Always verify User existence and non-blocked status first (even for master admins).
    let user_row: Option<(bool, bool)> = sqlx::query_as(
        r#"SELECT COALESCE("isBlocked", false), COALESCE("isMasterAdmin", false)
           FROM "User"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|err| {
        tracing::warn!(error = %err, "Database error verifying user during video call OAuth callback");
        ConnectCallbackError::CouldNotFinish
    })?;
    let Some((user_blocked, is_master_admin)) = user_row else {
        return Err(ConnectCallbackError::NoPermission);
    };
    if user_blocked {
        return Err(ConnectCallbackError::NoPermission);
    }
    if is_master_admin {
        let project_exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(SELECT 1 FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL)"#,
        )
        .bind(project_uuid)
        .fetch_one(pool)
        .await
        .map_err(|err| {
            tracing::warn!(error = %err, "Database error verifying project during video call OAuth callback");
            ConnectCallbackError::CouldNotFinish
        })?;
        return if project_exists {
            Ok(())
        } else {
            Err(ConnectCallbackError::NoPermission)
        };
    }

    // Load live project-member InteractionProps (checks accepted TeamMember, Project.isBlocked,
    // User.isBlocked, TeamPermissionLabel scopes, and TeamPermission block rows).
    let props = member_props(
        pool,
        state.auth_resolver.as_deref(),
        project_uuid,
        user_uuid,
    )
    .await
    .map_err(|refusal| match refusal {
        ChatRefusal::Unavailable(_) => ConnectCallbackError::CouldNotFinish,
        ChatRefusal::Said(_) | ChatRefusal::NotConnected => ConnectCallbackError::NoPermission,
    })?;

    let Some(table) = find_table("VideoCallConnection") else {
        return Err(ConnectCallbackError::CouldNotFinish);
    };
    let op = if is_reconnect {
        DatabaseRequestType::Update
    } else {
        DatabaseRequestType::Create
    };
    let model = ModelPermissions::for_table(table);
    assert_may_change_every_record(
        &model,
        &props,
        op,
        VIDEO_CALL_CONNECT_PERMISSION_MESSAGE,
        None,
    )
    .map_err(|_| ConnectCallbackError::NoPermission)
}

pub(super) fn parse_optional_connection_id(
    raw: Option<&str>,
) -> Result<Option<Uuid>, PlatformError> {
    let trimmed = raw.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return Ok(None);
    }
    Uuid::parse_str(trimmed)
        .map(Some)
        .map_err(|_| PlatformError::BadData("A valid connection ID is required.".to_string()))
}

pub(super) async fn is_recording_incident_calls(
    state: &PlatformDomainState,
    project_id: &str,
) -> bool {
    let Some(pool) = state.store.pg_pool() else {
        return false;
    };
    let Ok(project_uuid) = Uuid::parse_str(project_id) else {
        return false;
    };
    sqlx::query_scalar::<_, Option<bool>>(
        r#"SELECT "recordAndTranscribeIncidentCalls"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .unwrap_or(false)
}

// ============================================================================
// PostgreSQL Persistence (`connectWithSignIn` & `removeSignIn`)
// ============================================================================

pub(super) async fn connect_with_sign_in(
    state: &PlatformDomainState,
    record: &WorkspaceOAuthStateRecord,
    provider: VideoCallOAuthProviderKind,
    grant: &VideoCallOAuthGrant,
    reconnect_id: Option<Uuid>,
) -> Result<String, String> {
    let now = state.config.now();
    let mut secrets_map = Map::new();
    secrets_map.insert(
        "refreshToken".to_string(),
        Value::String(grant.tokens.refresh_token.clone()),
    );
    secrets_map.insert(
        "accessToken".to_string(),
        Value::String(grant.tokens.access_token.clone()),
    );
    secrets_map.insert(
        "accessTokenExpiresAt".to_string(),
        Value::String(grant.tokens.access_token_expires_at.to_rfc3339()),
    );
    secrets_map.insert(
        "tokensRefreshedAt".to_string(),
        Value::String(now.to_rfc3339()),
    );
    secrets_map.insert("signedInAt".to_string(), Value::String(now.to_rfc3339()));
    if let Some(ref scope) = grant.tokens.scope {
        secrets_map.insert("scope".to_string(), Value::String(scope.clone()));
    }
    if let Some(ref api_base) = grant.tokens.api_base_url {
        secrets_map.insert("apiBaseUrl".to_string(), Value::String(api_base.clone()));
    }
    secrets_map.insert(
        "externalUserId".to_string(),
        Value::String(grant.account.external_user_id.clone()),
    );
    if let Some(ref ext_acct) = grant.account.external_account_id {
        secrets_map.insert(
            "externalAccountId".to_string(),
            Value::String(ext_acct.clone()),
        );
    }

    let secrets_json = serde_json::to_string(&Value::Object(secrets_map))
        .map_err(|err| format!("Failed serializing OAuth secrets: {err}"))?;
    let encrypted_secrets = ou_crypto::encrypt(&secrets_json, &state.config.encryption_secret);

    let account_label: String = grant.account.label.chars().take(100).collect();
    let account_id: String = grant.account.external_user_id.chars().take(100).collect();

    let Some(pool) = state.store.pg_pool() else {
        return Ok(reconnect_id.unwrap_or_else(Uuid::new_v4).to_string());
    };

    let project_uuid = Uuid::parse_str(&record.project_id)
        .map_err(|_| "Invalid project ID in OAuth state.".to_string())?;
    let user_uuid = Uuid::parse_str(&record.user_id)
        .map_err(|_| "Invalid user ID in OAuth state.".to_string())?;

    // A refresh of the account's old sign-in may be under way: it would store its tokens over the
    // new ones.
    let sign_in_key = video_call_sign_in_key(
        provider.db_value(),
        Some(&account_id),
        reconnect_id.unwrap_or(project_uuid),
    );
    let lock = hold_video_call_sign_in(pool, &sign_in_key).await;

    let existing_id: Option<Uuid> = if let Some(target_id) = reconnect_id {
        let row = sqlx::query(
            r#"SELECT "_id", "provider", "authMethod"
               FROM "VideoCallConnection"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(target_id)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|err| err.to_string())?;
        let Some(r) = row else {
            return Err(format!(
                "The {} connection to reconnect no longer exists.",
                provider.display_name()
            ));
        };
        let db_prov: Option<String> = r.try_get("provider").ok();
        let auth_m: Option<String> = r.try_get("authMethod").ok();
        if db_prov.as_deref() != Some(provider.db_value()) || auth_m.as_deref() != Some("OAuth") {
            return Err(format!(
                "The {} connection to reconnect no longer exists.",
                provider.display_name()
            ));
        }
        Some(target_id)
    } else {
        sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "_id"
               FROM "VideoCallConnection"
               WHERE "projectId" = $1
                 AND "provider" = $2
                 AND "authMethod" = 'OAuth'
                 AND "connectedAccountId" = $3
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_uuid)
        .bind(provider.db_value())
        .bind(&account_id)
        .fetch_optional(pool)
        .await
        .map_err(|err| err.to_string())?
    };

    let saved_id = if let Some(conn_id) = existing_id {
        sqlx::query(
            r#"UPDATE "VideoCallConnection"
               SET "secrets" = $1,
                   "connectedAccount" = $2,
                   "connectedAccountId" = $3,
                   "lastError" = NULL,
                   "lastErrorAt" = NULL,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $4"#,
        )
        .bind(&encrypted_secrets)
        .bind(&account_label)
        .bind(&account_id)
        .bind(conn_id)
        .execute(pool)
        .await
        .map_err(|err| err.to_string())?;
        conn_id.to_string()
    } else {
        let conn_id = Uuid::new_v4();
        let name = find_unused_connection_name(pool, project_uuid, provider.display_name()).await?;
        sqlx::query(
            r#"INSERT INTO "VideoCallConnection" (
                   "_id", "version", "projectId", "name", "provider",
                   "config", "secrets", "authMethod",
                   "connectedAccount", "connectedAccountId",
                   "createdByUserId", "createdByActorType",
                   "createdAt", "updatedAt"
               ) VALUES (
                   $1, 1, $2, $3, $4,
                   '{}'::jsonb, $5, 'OAuth',
                   $6, $7,
                   $8, 'User',
                   NOW(), NOW()
               )"#,
        )
        .bind(conn_id)
        .bind(project_uuid)
        .bind(&name)
        .bind(provider.db_value())
        .bind(&encrypted_secrets)
        .bind(&account_label)
        .bind(&account_id)
        .bind(user_uuid)
        .execute(pool)
        .await
        .map_err(|err| err.to_string())?;
        conn_id.to_string()
    };

    // Synchronize the refreshed tokens across every other OAuth connection belonging to
    // the same provider account (Zoom refresh tokens are single-use and account-shared).
    let _ = sqlx::query(
        r#"UPDATE "VideoCallConnection"
           SET "secrets" = $1,
               "connectedAccount" = $2,
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "provider" = $3
             AND "authMethod" = 'OAuth'
             AND "connectedAccountId" = $4
             AND "deletedAt" IS NULL"#,
    )
    .bind(&encrypted_secrets)
    .bind(&account_label)
    .bind(provider.db_value())
    .bind(&account_id)
    .execute(pool)
    .await;

    if let Some(lock) = lock {
        lock.release().await;
    }
    Ok(saved_id)
}

pub(super) async fn find_unused_connection_name(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    base: &str,
) -> Result<String, String> {
    let existing: Vec<String> = sqlx::query_scalar(
        r#"SELECT "name"
           FROM "VideoCallConnection"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|err| err.to_string())?;
    let taken: HashSet<String> = existing
        .into_iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    if !taken.contains(&base.to_ascii_lowercase()) {
        return Ok(base.to_string());
    }
    for n in 2..=1000 {
        let candidate = format!("{base} {n}");
        if !taken.contains(&candidate.to_ascii_lowercase()) {
            return Ok(candidate);
        }
    }
    Ok(format!("{base} {}", Uuid::new_v4().simple()))
}

/// Removes sign-in tokens from every `VideoCallConnection` matching
/// `(provider, authMethod='OAuth', connectedAccountId=account_id)` (`removeSignIn`)
/// AND marks every `IncidentVideoCall` whose transcript was read through that sign-in
/// (`transcriptSignInRemovedAt = COALESCE("transcriptSignInRemovedAt", NOW())`) in the
/// same database transaction (`#14449` Finding 4).
pub async fn remove_sign_in(
    state: &PlatformDomainState,
    provider: VideoCallOAuthProviderKind,
    account_id: &str,
    reason: &str,
) -> Result<u64, PlatformError> {
    if account_id.trim().is_empty() {
        return Ok(0);
    }
    let Some(pool) = state.store.pg_pool() else {
        return Ok(0);
    };
    let empty_encrypted = ou_crypto::encrypt("{}", &state.config.encryption_secret);
    let mut tx = pool
        .begin()
        .await
        .map_err(|err| PlatformError::Internal(err.to_string()))?;

    let marked_calls = sqlx::query(
        r#"UPDATE "IncidentVideoCall"
           SET "transcriptSignInRemovedAt" = COALESCE("transcriptSignInRemovedAt", NOW()),
               "updatedAt" = NOW()
           WHERE "provider" = $1
             AND "transcriptSignInAccountId" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(provider.db_value())
    .bind(account_id)
    .execute(&mut *tx)
    .await
    .map_err(|err| PlatformError::Internal(err.to_string()))?;

    if marked_calls.rows_affected() > 0 {
        tracing::info!(
            provider = provider.db_value(),
            marked_calls = marked_calls.rows_affected(),
            "Marked incident call transcripts read through removed video-call sign-in for deletion"
        );
    }

    let res = sqlx::query(
        r#"UPDATE "VideoCallConnection"
           SET "secrets" = $1,
               "connectedAccount" = NULL,
               "connectedAccountId" = NULL,
               "lastError" = $2,
               "lastErrorAt" = NOW(),
               "updatedAt" = NOW(),
               "version" = "version" + 1
           WHERE "provider" = $3
             AND "authMethod" = 'OAuth'
             AND "connectedAccountId" = $4
             AND "deletedAt" IS NULL"#,
    )
    .bind(&empty_encrypted)
    .bind(reason)
    .bind(provider.db_value())
    .bind(account_id)
    .execute(&mut *tx)
    .await
    .map_err(|err| PlatformError::Internal(err.to_string()))?;

    tx.commit()
        .await
        .map_err(|err| PlatformError::Internal(err.to_string()))?;

    Ok(res.rows_affected())
}

/// Withdraws a deleted connection's OAuth sign-in at the provider if no other active
/// `VideoCallConnection` row still uses `(provider, connectedAccountId)` (`#14454` F6).
pub async fn revoke_sign_in_if_unused(
    pool: &sqlx::PgPool,
    oauth: &LiveVideoCallOAuthProvider,
    provider: VideoCallOAuthProviderKind,
    account_id: &str,
    decrypted_secrets: &Value,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    if account_id.trim().is_empty() {
        return Ok(false);
    }
    let still_used: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "VideoCallConnection"
           WHERE "provider" = $1
             AND "authMethod" = 'OAuth'
             AND "connectedAccountId" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(provider.db_value())
    .bind(account_id)
    .fetch_one(pool)
    .await
    .map_err(|err| err.to_string())?;
    if still_used > 0 {
        return Ok(false);
    }
    oauth
        .revoke_tokens(provider, decrypted_secrets, now)
        .await?;
    Ok(true)
}
