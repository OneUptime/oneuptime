//! Live PostgreSQL + Valkey + mock provider HTTP regression tests for `#16127` (`CLOUD-P1-05`):
//! - `PgTranscriptProvider` refreshes expired OAuth access tokens (persisting the rotated refresh
//!   token via `UnifiedVideoCallTokenStore`) instead of misclassifying 401 as `PermissionMissing`.
//! - `PgTranscriptProvider` supports `AppCredentials` connections (Zoom Server-to-Server OAuth
//!   `account_credentials`, Microsoft Teams `client_credentials` with `/users/{organizerUserId}/...`).
//! - Transient provider 503 token-refresh failures propagate `DomainError::ServiceUnavailable`
//!   instead of being misclassified as `PermissionMissing`.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::ValkeyCacheBackend;
use ou_domain_incidents::state::{
    CallSummaryStatus, DomainError, IncidentVideoCallRecord, ProviderTranscriptResult,
    TranscriptProvider,
};
use ou_domain_incidents::PgTranscriptProvider;
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_notifications::video_calls::VideoCallProviderEndpoints;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const ENC_SECRET: &str = "audit-p1-16127-transcript-secret";

fn make_call_record(
    project_id: Uuid,
    incident_id: Uuid,
    call_id: Uuid,
    provider: &str,
) -> IncidentVideoCallRecord {
    IncidentVideoCallRecord {
        id: call_id.to_string(),
        project_id: project_id.to_string(),
        incident_id: incident_id.to_string(),
        provider: provider.to_string(),
        title: "Bridge".to_string(),
        transcript: None,
        transcript_source: None,
        call_summary_status: CallSummaryStatus::NotStarted,
        call_summary: None,
        call_summary_text: None,
        suggested_root_cause: None,
        root_cause_suggestion_status: None,
        root_cause_suggestion_reviewed_at: None,
        root_cause_suggestion_reviewed_by_user_id: None,
        posted_channel_names: Vec::new(),
        undeletable_channel_names: Vec::new(),
    }
}

#[tokio::test]
async fn pg_transcript_provider_refreshes_expired_oauth_and_supports_app_credentials_pg(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey_sem = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => {
            let backend = ValkeyCacheBackend::connect(&url).await?;
            Some(Semaphore::from_backend(Some(&backend)))
        }
        _ if ou_testkit::services_required() => {
            return Err("OU_TEST_VALKEY_URL is not set and OU_TEST_REQUIRE_SERVICES=1".into());
        }
        _ => None,
    };

    let seen_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let base_for_handler = base.clone();
    let paths_for_teams = Arc::clone(&seen_paths);

    let mock_app = Router::new()
        .route(
            "/zoom/oauth/token",
            post(|body: String| async move {
                let params: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
                    .into_owned()
                    .collect();
                match params.get("grant_type").map(String::as_str) {
                    Some("refresh_token") => {
                        let rt = params
                            .get("refresh_token")
                            .map(String::as_str)
                            .unwrap_or("");
                        if rt == "rt-503" {
                            return (
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(json!({ "error": "temporarily_unavailable" })),
                            );
                        }
                        if rt == "rt-expired-oauth" {
                            return (
                                StatusCode::OK,
                                Json(json!({
                                    "access_token": "zoom-fresh-oauth-token",
                                    "refresh_token": "rt-rotated-oauth",
                                    "expires_in": 3600,
                                    "scope": "cloud_recording:read:list_recording_files"
                                })),
                            );
                        }
                        (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "error": "invalid_grant" })),
                        )
                    }
                    Some("account_credentials") => (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": "zoom-s2s-app-token",
                            "expires_in": 3600,
                        })),
                    ),
                    _ => (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": "unsupported_grant_type" })),
                    ),
                }
            }),
        )
        .route(
            "/zoom/v2/meetings/{meeting_id}/recordings",
            get(move |headers: HeaderMap| {
                let download_base = base_for_handler.clone();
                async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    if auth == "Bearer zoom-fresh-oauth-token"
                        || auth == "Bearer zoom-s2s-app-token"
                    {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "recording_files": [{
                                    "recording_type": "audio_transcript",
                                    "file_type": "TRANSCRIPT",
                                    "download_url": format!("{download_base}/zoom/download/t.vtt")
                                }]
                            })),
                        )
                    } else {
                        (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "code": 124, "message": "Invalid access token." })),
                        )
                    }
                }
            }),
        )
        .route(
            "/zoom/download/t.vtt",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default();
                if auth == "Bearer zoom-fresh-oauth-token" || auth == "Bearer zoom-s2s-app-token" {
                    (
                        StatusCode::OK,
                        "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nAda: Refreshed token worked.\n",
                    )
                } else {
                    (StatusCode::UNAUTHORIZED, "unauthorized")
                }
            }),
        )
        .route(
            "/ms/tenant-1/oauth2/v2.0/token",
            post(|body: String| async move {
                let params: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
                    .into_owned()
                    .collect();
                if params.get("grant_type").map(String::as_str) == Some("client_credentials") {
                    (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": "teams-cc-app-token",
                            "expires_in": 3600,
                        })),
                    )
                } else {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": "invalid_request" })),
                    )
                }
            }),
        )
        .route(
            "/ms/v1.0/users/{uid}/onlineMeetings/{mid}/transcripts",
            get(
                |State(paths): State<Arc<Mutex<Vec<String>>>>,
                 axum::extract::Path((uid, mid)): axum::extract::Path<(String, String)>,
                 headers: HeaderMap| async move {
                    paths
                        .lock()
                        .push(format!("/users/{uid}/onlineMeetings/{mid}/transcripts"));
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default();
                    if auth == "Bearer teams-cc-app-token" {
                        (
                            StatusCode::OK,
                            Json(json!({ "value": [{ "id": "teams-tr-1" }] })),
                        )
                    } else {
                        (StatusCode::UNAUTHORIZED, Json(json!({ "error": "unauth" })))
                    }
                },
            ),
        )
        .route(
            "/ms/v1.0/users/{uid}/onlineMeetings/{mid}/transcripts/{tid}/content",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default();
                if auth == "Bearer teams-cc-app-token" {
                    (
                        StatusCode::OK,
                        "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nGrace: Teams app creds worked.\n",
                    )
                } else {
                    (StatusCode::UNAUTHORIZED, "unauth")
                }
            }),
        )
        .with_state(paths_for_teams);

    let mock_task = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    // Seed Project + Incident + IncidentState + IncidentSeverity
    let project_id = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, 'Acme', $2, 1, now(), now())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Open', 'open', '#ef4444', 1, true, 1, now(), now())"#,
    )
    .bind(state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Sev1', 'sev1', '#ef4444', 1, 1, now(), now())"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Outage', 'outage', $3, $4, 1, now(), now())"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(state_id)
    .bind(sev_id)
    .execute(&pool)
    .await?;

    let policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
        ..SsrfPolicy::default()
    };
    let endpoints = VideoCallProviderEndpoints {
        zoom_client_id: Some("zoom-cid".to_string()),
        zoom_client_secret: Some("zoom-csec".to_string()),
        zoom_token_url: format!("{base}/zoom/oauth/token"),
        zoom_api_base_url: format!("{base}/zoom/v2"),
        microsoft_sign_in_origin: format!("{base}/ms"),
        microsoft_graph_origin: format!("{base}/ms"),
        ..VideoCallProviderEndpoints::default()
    };
    let mut provider = PgTranscriptProvider::new(pool.clone(), ENC_SECRET, None)
        .with_endpoints(endpoints)
        .with_zoom_base_url(format!("{base}/zoom/v2"))
        .with_teams_base_url(format!("{base}/ms/v1.0"))
        .with_ssrf_policy(policy);
    if let Some(sem) = valkey_sem {
        provider = provider.with_locks(sem);
    }

    // 1. Expired Zoom OAuth connection -> refreshes token, persists rotated refreshToken, returns Found!
    let zoom_oauth_conn = Uuid::new_v4();
    let zoom_oauth_call = Uuid::new_v4();
    let expired_at = (Utc::now() - ChronoDuration::hours(2)).to_rfc3339();
    let enc_zoom_oauth = ou_crypto::encrypt(
        &json!({
            "accessToken": "zoom-stale-expired-token",
            "refreshToken": "rt-expired-oauth",
            "accessTokenExpiresAt": expired_at,
            "scope": "cloud_recording:read:list_recording_files"
        })
        .to_string(),
        ENC_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection"
           ("_id", "version", "projectId", "name", "provider", "authMethod",
            "connectedAccount", "connectedAccountId", "secrets", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Zoom OAuth', 'Zoom', 'OAuth', 'ada@acme.test', $3, $4, NOW(), NOW())"#,
    )
    .bind(zoom_oauth_conn)
    .bind(project_id)
    .bind(format!("zoom-tr-{}", Uuid::new_v4().simple()))
    .bind(&enc_zoom_oauth)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentVideoCall"
           ("_id", "version", "projectId", "incidentId", "provider", "videoCallConnectionId", "title", "joinUrl", "externalMeetingId")
           VALUES ($1, 1, $2, $3, 'Zoom', $4, 'Bridge', 'https://zoom.us/j/100', 'zoom-mtg-oauth')"#,
    )
    .bind(zoom_oauth_call)
    .bind(project_id)
    .bind(incident_id)
    .bind(zoom_oauth_conn)
    .execute(&pool)
    .await?;

    let oauth_res = provider
        .fetch_from_provider(
            &project_id.to_string(),
            &make_call_record(project_id, incident_id, zoom_oauth_call, "Zoom"),
        )
        .await?;
    assert_eq!(
        oauth_res,
        ProviderTranscriptResult::Found {
            text: "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nAda: Refreshed token worked.\n"
                .to_string(),
            format: "vtt".to_string(),
        }
    );
    let updated_raw: String =
        sqlx::query_scalar(r#"SELECT "secrets" FROM "VideoCallConnection" WHERE "_id" = $1"#)
            .bind(zoom_oauth_conn)
            .fetch_one(&pool)
            .await?;
    let updated_json: Value = serde_json::from_str(&ou_crypto::decrypt(&updated_raw, ENC_SECRET)?)?;
    assert_eq!(updated_json["refreshToken"], "rt-rotated-oauth");
    assert_eq!(updated_json["accessToken"], "zoom-fresh-oauth-token");

    // 2. Zoom AppCredentials (Server-to-Server OAuth, NO stored accessToken!) -> returns Found!
    let zoom_app_conn = Uuid::new_v4();
    let zoom_app_call = Uuid::new_v4();
    let enc_zoom_app = ou_crypto::encrypt(
        &json!({ "clientSecret": "s2s-secret" }).to_string(),
        ENC_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection"
           ("_id", "version", "projectId", "name", "provider", "authMethod", "config", "secrets", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Zoom S2S', 'Zoom', 'AppCredentials', $3, $4, NOW(), NOW())"#,
    )
    .bind(zoom_app_conn)
    .bind(project_id)
    .bind(json!({ "accountId": "acct-s2s", "clientId": "cid-s2s" }))
    .bind(&enc_zoom_app)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentVideoCall"
           ("_id", "version", "projectId", "incidentId", "provider", "videoCallConnectionId", "title", "joinUrl", "externalMeetingId")
           VALUES ($1, 1, $2, $3, 'Zoom', $4, 'S2S Bridge', 'https://zoom.us/j/200', 'zoom-mtg-s2s')"#,
    )
    .bind(zoom_app_call)
    .bind(project_id)
    .bind(incident_id)
    .bind(zoom_app_conn)
    .execute(&pool)
    .await?;

    let s2s_res = provider
        .fetch_from_provider(
            &project_id.to_string(),
            &make_call_record(project_id, incident_id, zoom_app_call, "Zoom"),
        )
        .await?;
    assert!(
        matches!(s2s_res, ProviderTranscriptResult::Found { .. }),
        "{s2s_res:?}"
    );

    // 3. Microsoft Teams AppCredentials (client_credentials + organizerUserId) -> calls /users/{uid}/...!
    let teams_app_conn = Uuid::new_v4();
    let teams_app_call = Uuid::new_v4();
    let enc_teams_app = ou_crypto::encrypt(
        &json!({ "clientSecret": "ms-csec" }).to_string(),
        ENC_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection"
           ("_id", "version", "projectId", "name", "provider", "authMethod", "config", "secrets", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Teams App', 'MicrosoftTeams', 'AppCredentials', $3, $4, NOW(), NOW())"#,
    )
    .bind(teams_app_conn)
    .bind(project_id)
    .bind(json!({
        "tenantId": "tenant-1",
        "clientId": "ms-cid",
        "organizerUserId": "org-user-99"
    }))
    .bind(&enc_teams_app)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentVideoCall"
           ("_id", "version", "projectId", "incidentId", "provider", "videoCallConnectionId", "title", "joinUrl", "externalMeetingId")
           VALUES ($1, 1, $2, $3, 'MicrosoftTeams', $4, 'Teams Bridge', 'https://teams.microsoft.com/l/meetup-join/1', 'teams-mtg-1')"#,
    )
    .bind(teams_app_call)
    .bind(project_id)
    .bind(incident_id)
    .bind(teams_app_conn)
    .execute(&pool)
    .await?;

    let teams_res = provider
        .fetch_from_provider(
            &project_id.to_string(),
            &make_call_record(project_id, incident_id, teams_app_call, "MicrosoftTeams"),
        )
        .await?;
    assert_eq!(
        teams_res,
        ProviderTranscriptResult::Found {
            text: "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nGrace: Teams app creds worked.\n"
                .to_string(),
            format: "vtt".to_string(),
        }
    );
    assert_eq!(
        seen_paths.lock().as_slice(),
        &["/users/org-user-99/onlineMeetings/teams-mtg-1/transcripts"]
    );

    // 4. Transient HTTP 503 during OAuth refresh returns DomainError::ServiceUnavailable (NOT PermissionMissing).
    let zoom_503_conn = Uuid::new_v4();
    let zoom_503_call = Uuid::new_v4();
    let enc_zoom_503 = ou_crypto::encrypt(
        &json!({
            "accessToken": "zoom-stale-503",
            "refreshToken": "rt-503",
            "accessTokenExpiresAt": expired_at,
        })
        .to_string(),
        ENC_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection"
           ("_id", "version", "projectId", "name", "provider", "authMethod", "secrets", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Zoom 503', 'Zoom', 'OAuth', $3, NOW(), NOW())"#,
    )
    .bind(zoom_503_conn)
    .bind(project_id)
    .bind(&enc_zoom_503)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentVideoCall"
           ("_id", "version", "projectId", "incidentId", "provider", "videoCallConnectionId", "title", "joinUrl", "externalMeetingId")
           VALUES ($1, 1, $2, $3, 'Zoom', $4, '503 Bridge', 'https://zoom.us/j/503', 'zoom-mtg-503')"#,
    )
    .bind(zoom_503_call)
    .bind(project_id)
    .bind(incident_id)
    .bind(zoom_503_conn)
    .execute(&pool)
    .await?;

    let err_503 = provider
        .fetch_from_provider(
            &project_id.to_string(),
            &make_call_record(project_id, incident_id, zoom_503_call, "Zoom"),
        )
        .await;
    assert!(
        matches!(err_503, Err(DomainError::ServiceUnavailable(_))),
        "transient 503 token refresh failure must return ServiceUnavailable, got {err_503:?}"
    );

    mock_task.abort();
    Ok(())
}
