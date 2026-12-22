//! Live PostgreSQL + fake provider HTTP integration tests for video call creation
//! (`#15695`: Zoom `hostEmail`, Google Meet RS256 service account impersonation, Microsoft Teams
//! `lobbyBypass`, incident naming & private-title hiding, `lastError` / `lastErrorAt` recording;
//! `#14888`: Microsoft Teams recorded calendar event `POST /events` -> `GET /onlineMeetings`
//! lookup retry -> `PATCH /onlineMeetings/{id}`, calendar-refusal fallback to unrecorded
//! `/onlineMeetings` with `Stopped` + `PermissionMissing`/`NotSupported`, and orphan event
//! `DELETE` cleanup).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{
    KeyPair as _, RsaKeyPair, UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256,
};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::ValkeyCacheBackend;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_model_hooks::DashboardUrl;
use ou_notifications::video_calls::{
    UnifiedVideoCallTokenStore, VideoCallCreateHooks, VideoCallProviderEndpoints,
    VideoCallTokenError, INCIDENT_VIDEO_CALL_TABLE, VIDEO_CALL_TOKEN_WRITE_ATTEMPTS,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug, Clone)]
struct CapturedRequest {
    method: String,
    path_and_query: String,
    auth: Option<String>,
    body_text: String,
    body_json: Option<Value>,
}

#[derive(Default)]
struct FakeProviderState {
    requests: Vec<CapturedRequest>,
    zoom_meeting_status: u16,
    zoom_meeting_body: Value,
    teams_event_status: u16,
    teams_event_body: Value,
    teams_lookup_empty_count: usize,
    teams_patch_status: u16,
    teams_patch_body: Value,
}

type SharedFake = Arc<Mutex<FakeProviderState>>;

async fn fake_provider(
    State(state): State<SharedFake>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let body_text = String::from_utf8_lossy(&body).into_owned();
    let body_json = serde_json::from_str::<Value>(&body_text).ok();
    let path_and_query = uri
        .path_and_query()
        .map(|pq| pq.as_str().to_owned())
        .unwrap_or_else(|| uri.path().to_owned());
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    let mut st = state.lock();
    st.requests.push(CapturedRequest {
        method: method.as_str().to_owned(),
        path_and_query: path_and_query.clone(),
        auth,
        body_text,
        body_json,
    });

    let path = uri.path();
    match (method.as_str(), path) {
        ("POST", "/zoom/oauth/token") => (
            StatusCode::OK,
            Json(json!({ "access_token": "zoom-s2s-token", "expires_in": 3600 })),
        ),
        ("POST", p) if p.starts_with("/zoom/v2/users/") && p.ends_with("/meetings") => {
            let status = StatusCode::from_u16(st.zoom_meeting_status).unwrap_or(StatusCode::OK);
            (status, Json(st.zoom_meeting_body.clone()))
        }
        ("POST", "/google/token") => (
            StatusCode::OK,
            Json(json!({ "access_token": "google-sa-token", "expires_in": 3600 })),
        ),
        ("POST", "/google/v2/spaces") => (
            StatusCode::OK,
            Json(json!({
                "name": "spaces/sa-room-1",
                "meetingUri": "https://meet.google.com/abc-defg-hij",
            })),
        ),
        ("POST", p) if p.ends_with("/oauth2/v2.0/token") => (
            StatusCode::OK,
            Json(json!({ "access_token": "entra-cc-token", "expires_in": 3600 })),
        ),
        ("POST", p) if p.ends_with("/events") => {
            let status = StatusCode::from_u16(st.teams_event_status).unwrap_or(StatusCode::CREATED);
            (status, Json(st.teams_event_body.clone()))
        }
        ("DELETE", p) if p.contains("/events/") => (StatusCode::NO_CONTENT, Json(json!({}))),
        ("GET", p) if p.ends_with("/onlineMeetings") => {
            if st.teams_lookup_empty_count > 0 {
                st.teams_lookup_empty_count -= 1;
                (StatusCode::OK, Json(json!({ "value": [] })))
            } else {
                (
                    StatusCode::OK,
                    Json(json!({ "value": [{ "id": "teams-meeting-cal-1" }] })),
                )
            }
        }
        ("PATCH", p) if p.contains("/onlineMeetings/") => {
            let status = StatusCode::from_u16(st.teams_patch_status).unwrap_or(StatusCode::OK);
            (status, Json(st.teams_patch_body.clone()))
        }
        ("POST", p) if p.ends_with("/onlineMeetings") => (
            StatusCode::CREATED,
            Json(json!({
                "id": "teams-online-1",
                "joinWebUrl": "https://teams.microsoft.com/l/meetup-join/online-1",
            })),
        ),
        _ => (StatusCode::NOT_FOUND, Json(json!({ "error": "unhandled" }))),
    }
}

fn pem_encode(label: &str, der: &[u8]) -> String {
    let b64 = BASE64_STANDARD.encode(der);
    let mut pem = format!("-----BEGIN {label}-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        if let Ok(line) = std::str::from_utf8(chunk) {
            pem.push_str(line);
            pem.push('\n');
        }
    }
    pem.push_str(&format!("-----END {label}-----\n"));
    pem
}

fn obj(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

struct TestWorld {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    fake: SharedFake,
    project_id: Uuid,
    incident_id: Uuid,
    private_incident_id: Uuid,
}

impl TestWorld {
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let fake = Arc::new(Mutex::new(FakeProviderState {
            requests: Vec::new(),
            zoom_meeting_status: 201,
            zoom_meeting_body: json!({ "id": 991122, "join_url": "https://zoom.us/j/991122" }),
            teams_event_status: 201,
            teams_event_body: json!({
                "id": "cal-event-1",
                "onlineMeeting": {
                    "joinUrl": "https://teams.microsoft.com/l/meetup-join/cal-1",
                },
            }),
            teams_lookup_empty_count: 0,
            teams_patch_status: 200,
            teams_patch_body: json!({ "id": "teams-meeting-cal-1" }),
        }));

        let app = Router::new()
            .fallback(fake_provider)
            .with_state(Arc::clone(&fake));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let endpoints = VideoCallProviderEndpoints {
            zoom_token_url: format!("{origin}/zoom/oauth/token"),
            zoom_api_base_url: format!("{origin}/zoom/v2"),
            google_token_url: format!("{origin}/google/token"),
            google_meet_api_base_url: format!("{origin}/google/v2"),
            microsoft_sign_in_origin: origin.clone(),
            microsoft_graph_origin: origin,
            microsoft_teams_lookup_delay: Duration::from_millis(1),
            dashboard_url: DashboardUrl::new(true, "ou.test"),
            ..VideoCallProviderEndpoints::default()
        };

        let mut hooks = PgHookRegistry::new();
        hooks.register(
            INCIDENT_VIDEO_CALL_TABLE,
            Arc::new(VideoCallCreateHooks::with_endpoints(endpoints, true)),
        )?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                encryption_secret: "video-calls-pg-test-secret".to_owned(),
                ..PgServiceConfig::default()
            },
        ));

        let project_id = Uuid::new_v4();
        let state_id = Uuid::new_v4();
        let severity_id = Uuid::new_v4();
        let incident_id = Uuid::new_v4();
        let private_incident_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "recordAndTranscribeIncidentCalls", "version")
               VALUES ($1, 'Acme', $2, FALSE, 1)"#,
        )
        .bind(project_id)
        .bind(project_id.simple().to_string())
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "version")
               VALUES ($1, $2, 'Investigating', $3, '#ef4444', 1, 1)"#,
        )
        .bind(state_id)
        .bind(project_id)
        .bind(state_id.simple().to_string())
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version")
               VALUES ($1, $2, 'Critical', $3, '#ef4444', 1, 1)"#,
        )
        .bind(severity_id)
        .bind(project_id)
        .bind(severity_id.simple().to_string())
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "incidentNumber",
                   "incidentNumberWithPrefix", "isPrivate", "incidentSeverityId",
                   "currentIncidentStateId", "version")
               VALUES ($1, $2, 'Checkout is down', 'inc-42', 42, 'INC-42', FALSE, $3, $4, 1)"#,
        )
        .bind(incident_id)
        .bind(project_id)
        .bind(severity_id)
        .bind(state_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "incidentNumber",
                   "incidentNumberWithPrefix", "isPrivate", "incidentSeverityId",
                   "currentIncidentStateId", "version")
               VALUES ($1, $2, 'Top secret breach', 'inc-43', 43, 'INC-43', TRUE, $3, $4, 1)"#,
        )
        .bind(private_incident_id)
        .bind(project_id)
        .bind(severity_id)
        .bind(state_id)
        .execute(&pool)
        .await?;

        Ok(Some(Self {
            _db: db,
            pool,
            service,
            fake,
            project_id,
            incident_id,
            private_incident_id,
        }))
    }

    async fn create_connection(&self, data: Value) -> TestResult<Uuid> {
        let table = find_table("VideoCallConnection").ok_or("missing VideoCallConnection")?;
        let created = self
            .service
            .create(table, obj(data), &InteractionProps::root(), Vec::new())
            .await?;
        let id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing _id")?;
        Ok(Uuid::parse_str(id)?)
    }

    async fn start_call(
        &self,
        incident_id: Uuid,
        connection_id: Uuid,
    ) -> Result<Map<String, Value>, String> {
        let table = find_table(INCIDENT_VIDEO_CALL_TABLE)
            .ok_or_else(|| "missing IncidentVideoCall".to_owned())?;
        let created = self
            .service
            .create(
                table,
                obj(json!({
                    "projectId": self.project_id,
                    "incidentId": incident_id,
                    "videoCallConnectionId": connection_id,
                })),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await
            .map_err(|e| e.to_string())?;
        Ok(created.record)
    }

    async fn set_recording(&self, enabled: bool) -> TestResult {
        sqlx::query(
            r#"UPDATE "Project" SET "recordAndTranscribeIncidentCalls" = $2 WHERE "_id" = $1"#,
        )
        .bind(self.project_id)
        .bind(enabled)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    fn take_requests(&self) -> Vec<CapturedRequest> {
        std::mem::take(&mut self.fake.lock().requests)
    }
}

#[tokio::test]
async fn zoom_google_meet_and_teams_app_credentials_match_node_and_record_errors() -> TestResult {
    let Some(world) = TestWorld::new().await? else {
        return Ok(());
    };

    // 1. Zoom AppCredentials: uses `hostEmail`, schedules type=2, sets topic/agenda, keeps title,
    //    and hides private incident titles.
    let zoom_conn = world
        .create_connection(json!({
            "projectId": world.project_id,
            "name": "Ops Zoom",
            "provider": "Zoom",
            "authMethod": "AppCredentials",
            "config": {
                "accountId": "acct-1",
                "clientId": "cid-1",
                "hostEmail": "incidents@acme.test",
            },
            "secrets": json!({ "clientSecret": "sec-1" }).to_string(),
        }))
        .await?;

    let call = world
        .start_call(world.incident_id, zoom_conn)
        .await
        .map_err(|e| format!("zoom call failed: {e}"))?;
    assert_eq!(
        call.get("title").and_then(Value::as_str),
        Some("INC-42: Checkout is down")
    );
    assert_eq!(
        call.get("joinUrl").and_then(Value::as_str),
        Some("https://zoom.us/j/991122")
    );
    assert_eq!(
        call.get("externalMeetingId").and_then(Value::as_str),
        Some("991122")
    );

    let reqs = world.take_requests();
    assert_eq!(reqs.len(), 2, "{reqs:?}");
    assert_eq!(reqs[0].path_and_query, "/zoom/oauth/token");
    assert!(
        reqs[0]
            .auth
            .as_deref()
            .is_some_and(|a| a.starts_with("Basic ")),
        "{:?}",
        reqs[0].auth
    );
    assert!(
        reqs[0].body_text.contains("grant_type=account_credentials")
            && reqs[0].body_text.contains("account_id=acct-1"),
        "{}",
        reqs[0].body_text
    );
    assert_eq!(
        reqs[1].path_and_query,
        "/zoom/v2/users/incidents%40acme.test/meetings"
    );
    let zoom_body = reqs[1].body_json.as_ref().ok_or("missing zoom body")?;
    assert_eq!(zoom_body["topic"], "INC-42: Checkout is down");
    assert_eq!(zoom_body["type"], 2);
    assert_eq!(zoom_body["duration"], 60);
    assert_eq!(zoom_body["timezone"], "UTC");
    assert_eq!(zoom_body["settings"]["join_before_host"], true);
    assert_eq!(zoom_body["settings"]["jbh_time"], 0);
    assert_eq!(zoom_body["settings"]["waiting_room"], false);
    assert_eq!(
        zoom_body["agenda"],
        format!(
            "Video call for incident INC-42, started by OneUptime. Incident details: https://ou.test/dashboard/{}/incidents/{}",
            world.project_id, world.incident_id
        )
    );

    // Private incident: title is omitted from Zoom topic and stored call title.
    let private_call = world
        .start_call(world.private_incident_id, zoom_conn)
        .await
        .map_err(|e| format!("private zoom call failed: {e}"))?;
    assert_eq!(
        private_call.get("title").and_then(Value::as_str),
        Some("Incident INC-43")
    );
    let reqs = world.take_requests();
    let priv_body = reqs[1].body_json.as_ref().ok_or("missing zoom body")?;
    assert_eq!(priv_body["topic"], "Incident INC-43");

    // Zoom refusal writes `lastError` / `lastErrorAt` on the connection, then success clears it.
    {
        let mut st = world.fake.lock();
        st.zoom_meeting_status = 404;
        st.zoom_meeting_body = json!({ "code": 1001, "message": "User does not exist" });
    }
    let err = world
        .start_call(world.incident_id, zoom_conn)
        .await
        .err()
        .ok_or("expected zoom failure")?;
    assert!(
        err.contains("Zoom has no user incidents@acme.test"),
        "{err}"
    );
    let row = sqlx::query(
        r#"SELECT "lastError", "lastErrorAt" IS NOT NULL AS "hasErrorAt"
           FROM "VideoCallConnection" WHERE "_id" = $1"#,
    )
    .bind(zoom_conn)
    .fetch_one(&world.pool)
    .await?;
    let last_error: Option<String> = row.try_get("lastError")?;
    let has_error_at: bool = row.try_get("hasErrorAt")?;
    assert!(
        last_error
            .as_deref()
            .is_some_and(|e| e.contains("Zoom has no user incidents@acme.test")),
        "{last_error:?}"
    );
    assert!(has_error_at);
    world.take_requests();

    {
        let mut st = world.fake.lock();
        st.zoom_meeting_status = 201;
        st.zoom_meeting_body = json!({ "id": 991123, "join_url": "https://zoom.us/j/991123" });
    }
    world
        .start_call(world.incident_id, zoom_conn)
        .await
        .map_err(|e| format!("zoom recovery failed: {e}"))?;
    let row = sqlx::query(
        r#"SELECT "lastError", "lastErrorAt" IS NOT NULL AS "hasErrorAt",
                  "lastCallStartedAt" IS NOT NULL AS "hasStartedAt"
           FROM "VideoCallConnection" WHERE "_id" = $1"#,
    )
    .bind(zoom_conn)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(row.try_get::<Option<String>, _>("lastError")?, None);
    assert!(!row.try_get::<bool, _>("hasErrorAt")?);
    assert!(row.try_get::<bool, _>("hasStartedAt")?);
    world.take_requests();

    // 2. Google Meet AppCredentials: RS256 service account JWT impersonating `impersonatedUserEmail`.
    world.set_recording(true).await?;
    let rsa_priv = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let pkcs8_der = rsa_priv.as_der()?;
    let key_pair = RsaKeyPair::from_pkcs8(pkcs8_der.as_ref())?;
    let private_pem = pem_encode("PRIVATE KEY", pkcs8_der.as_ref());
    let sa_json = json!({
        "type": "service_account",
        "client_email": "meet-bot@acme-prod.iam.gserviceaccount.com",
        "client_id": "112233445566778899",
        "private_key": private_pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string();

    let meet_conn = world
        .create_connection(json!({
            "projectId": world.project_id,
            "name": "Ops Meet",
            "provider": "GoogleMeet",
            "authMethod": "AppCredentials",
            "config": {
                "impersonatedUserEmail": "incidents@acme.test",
                "accessType": "OPEN",
            },
            "secrets": json!({ "serviceAccountJson": sa_json }).to_string(),
        }))
        .await?;

    let meet_call = world
        .start_call(world.incident_id, meet_conn)
        .await
        .map_err(|e| format!("google meet call failed: {e}"))?;
    assert_eq!(
        meet_call.get("joinUrl").and_then(Value::as_str),
        Some("https://meet.google.com/abc-defg-hij")
    );
    assert_eq!(
        meet_call.get("title").and_then(Value::as_str),
        Some("INC-42: Checkout is down")
    );
    assert_eq!(
        meet_call
            .get("transcriptFetchStatus")
            .and_then(Value::as_str),
        Some("Waiting")
    );

    let reqs = world.take_requests();
    assert_eq!(reqs.len(), 2, "{reqs:?}");
    assert_eq!(reqs[0].path_and_query, "/google/token");
    let form: std::collections::HashMap<String, String> =
        url::form_urlencoded::parse(reqs[0].body_text.as_bytes())
            .into_owned()
            .collect();
    assert_eq!(
        form.get("grant_type").map(String::as_str),
        Some("urn:ietf:params:oauth:grant-type:jwt-bearer")
    );
    let assertion = form.get("assertion").ok_or("missing jwt assertion")?;
    let parts: Vec<&str> = assertion.split('.').collect();
    assert_eq!(parts.len(), 3, "malformed JWT: {assertion}");
    let header_json: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0])?)?;
    assert_eq!(header_json["alg"], "RS256");
    let claims_json: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1])?)?;
    assert_eq!(
        claims_json["iss"],
        "meet-bot@acme-prod.iam.gserviceaccount.com"
    );
    assert_eq!(claims_json["sub"], "incidents@acme.test");
    assert_eq!(
        claims_json["scope"],
        "https://www.googleapis.com/auth/meetings.space.created"
    );
    assert_eq!(claims_json["aud"], "https://oauth2.googleapis.com/token");
    let sig_bytes = URL_SAFE_NO_PAD.decode(parts[2])?;
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, key_pair.public_key().as_ref())
        .verify(signing_input.as_bytes(), &sig_bytes)
        .map_err(|_| "RS256 JWT signature failed verification")?;

    let space_body = reqs[1].body_json.as_ref().ok_or("missing space body")?;
    assert_eq!(space_body["config"]["accessType"], "OPEN");
    assert_eq!(space_body["config"]["entryPointAccess"], "ALL");
    assert_eq!(
        space_body["config"]["artifactConfig"]["transcriptionConfig"]
            ["autoTranscriptionGeneration"],
        "ON"
    );

    // 3. Microsoft Teams AppCredentials (unrecorded): sends `lobbyBypassSettings` & organizer path.
    world.set_recording(false).await?;
    let teams_conn = world
        .create_connection(json!({
            "projectId": world.project_id,
            "name": "Ops Teams",
            "provider": "MicrosoftTeams",
            "authMethod": "AppCredentials",
            "config": {
                "tenantId": "11111111-1111-1111-1111-111111111111",
                "clientId": "22222222-2222-2222-2222-222222222222",
                "organizerUserId": "33333333-3333-3333-3333-333333333333",
                "lobbyBypass": "everyone",
            },
            "secrets": json!({ "clientSecret": "teams-sec" }).to_string(),
        }))
        .await?;

    let teams_call = world
        .start_call(world.incident_id, teams_conn)
        .await
        .map_err(|e| format!("teams call failed: {e}"))?;
    assert_eq!(
        teams_call.get("joinUrl").and_then(Value::as_str),
        Some("https://teams.microsoft.com/l/meetup-join/online-1")
    );
    assert_eq!(
        teams_call.get("title").and_then(Value::as_str),
        Some("INC-42: Checkout is down")
    );
    let reqs = world.take_requests();
    assert_eq!(reqs.len(), 2, "{reqs:?}");
    assert_eq!(
        reqs[0].path_and_query,
        "/11111111-1111-1111-1111-111111111111/oauth2/v2.0/token"
    );
    assert_eq!(
        reqs[1].path_and_query,
        "/v1.0/users/33333333-3333-3333-3333-333333333333/onlineMeetings"
    );
    let teams_body = reqs[1].body_json.as_ref().ok_or("missing teams body")?;
    assert_eq!(teams_body["subject"], "INC-42: Checkout is down");
    assert_eq!(teams_body["allowedPresenters"], "everyone");
    assert_eq!(teams_body["lobbyBypassSettings"]["scope"], "everyone");
    assert_eq!(
        teams_body["lobbyBypassSettings"]["isDialInBypassEnabled"],
        true
    );
    assert_eq!(
        teams_body["joinMeetingIdSettings"]["isPasscodeRequired"],
        false
    );
    Ok(())
}

#[tokio::test]
async fn recorded_teams_call_uses_calendar_and_falls_back_when_calendar_refuses() -> TestResult {
    let Some(world) = TestWorld::new().await? else {
        return Ok(());
    };
    world.set_recording(true).await?;

    let oauth_secrets = json!({
        "accessToken": "teams-oauth-token",
        "refreshToken": "teams-refresh",
        "accessTokenExpiresAt": (Utc::now() + ChronoDuration::hours(1)).to_rfc3339(),
    });
    let teams_conn = world
        .create_connection(json!({
            "projectId": world.project_id,
            "name": "Teams Sign-In",
            "provider": "MicrosoftTeams",
            "authMethod": "OAuth",
            "connectedAccount": "incidents@acme.test",
            "connectedAccountId": "ms-user-1",
            "config": { "lobbyBypass": "everyone" },
            "secrets": oauth_secrets.to_string(),
        }))
        .await?;

    // Case A: calendar event created, meeting found on 2nd retry, PATCH turns on recording & transcription.
    world.fake.lock().teams_lookup_empty_count = 1;
    let recorded_call = world
        .start_call(world.incident_id, teams_conn)
        .await
        .map_err(|e| format!("recorded teams call failed: {e}"))?;
    assert_eq!(
        recorded_call.get("joinUrl").and_then(Value::as_str),
        Some("https://teams.microsoft.com/l/meetup-join/cal-1")
    );
    assert_eq!(
        recorded_call
            .get("externalMeetingId")
            .and_then(Value::as_str),
        Some("teams-meeting-cal-1")
    );
    assert_eq!(
        recorded_call
            .get("externalCalendarEventId")
            .and_then(Value::as_str),
        Some("cal-event-1")
    );
    assert_eq!(
        recorded_call
            .get("transcriptFetchStatus")
            .and_then(Value::as_str),
        Some("Waiting")
    );
    assert!(recorded_call
        .get("transcriptFetchNextAttemptAt")
        .is_some_and(|v| !v.is_null()));

    let reqs = world.take_requests();
    assert_eq!(reqs.len(), 4, "{reqs:?}");
    assert_eq!(
        (reqs[0].method.as_str(), reqs[0].path_and_query.as_str()),
        ("POST", "/v1.0/me/events")
    );
    let ev_body = reqs[0].body_json.as_ref().ok_or("missing event body")?;
    assert_eq!(ev_body["isOnlineMeeting"], true);
    assert_eq!(ev_body["onlineMeetingProvider"], "teamsForBusiness");
    assert_eq!(ev_body["subject"], "INC-42: Checkout is down");
    assert!(ev_body["body"]["content"]
        .as_str()
        .is_some_and(|c| c.contains("Video call for incident INC-42")));
    assert_eq!(reqs[1].method, "GET");
    assert!(reqs[1]
        .path_and_query
        .starts_with("/v1.0/me/onlineMeetings?$filter="));
    assert_eq!(reqs[2].method, "GET");
    assert_eq!(
        (reqs[3].method.as_str(), reqs[3].path_and_query.as_str()),
        ("PATCH", "/v1.0/me/onlineMeetings/teams-meeting-cal-1")
    );
    let patch_body = reqs[3].body_json.as_ref().ok_or("missing patch body")?;
    assert_eq!(patch_body["allowRecording"], true);
    assert_eq!(patch_body["allowTranscription"], true);
    assert_eq!(patch_body["recordAutomatically"], true);
    assert_eq!(patch_body["lobbyBypassSettings"]["scope"], "everyone");

    // Case B: calendar refuses with 403 -> call starts via /onlineMeetings, Marked Stopped / PermissionMissing.
    {
        let mut st = world.fake.lock();
        st.teams_event_status = 403;
        st.teams_event_body = json!({ "error": { "code": "ErrorAccessDenied", "message": "Missing Calendars.ReadWrite" } });
    }
    let fallback_call = world
        .start_call(world.incident_id, teams_conn)
        .await
        .map_err(|e| format!("fallback teams call failed: {e}"))?;
    assert_eq!(
        fallback_call.get("joinUrl").and_then(Value::as_str),
        Some("https://teams.microsoft.com/l/meetup-join/online-1")
    );
    assert!(fallback_call
        .get("externalCalendarEventId")
        .is_none_or(Value::is_null));
    assert_eq!(
        fallback_call
            .get("transcriptFetchStatus")
            .and_then(Value::as_str),
        Some("Stopped")
    );
    assert_eq!(
        fallback_call
            .get("transcriptFetchReason")
            .and_then(Value::as_str),
        Some("PermissionMissing")
    );
    assert!(fallback_call
        .get("transcriptFetchCheckedAt")
        .is_some_and(|v| !v.is_null()));
    assert!(fallback_call
        .get("transcriptFetchNextAttemptAt")
        .is_none_or(Value::is_null));
    let reqs = world.take_requests();
    assert_eq!(reqs.len(), 2, "{reqs:?}");
    assert_eq!(
        (reqs[0].method.as_str(), reqs[0].path_and_query.as_str()),
        ("POST", "/v1.0/me/events")
    );
    assert_eq!(
        (reqs[1].method.as_str(), reqs[1].path_and_query.as_str()),
        ("POST", "/v1.0/me/onlineMeetings")
    );

    // Case C: PATCH fails with 500 -> orphan calendar event is DELETEd, fallback /onlineMeetings
    // succeeds with Stopped / NotSupported.
    {
        let mut st = world.fake.lock();
        st.teams_event_status = 201;
        st.teams_event_body = json!({
            "id": "cal-event-orphan",
            "onlineMeeting": {
                "joinUrl": "https://teams.microsoft.com/l/meetup-join/cal-orphan",
            },
        });
        st.teams_lookup_empty_count = 0;
        st.teams_patch_status = 500;
        st.teams_patch_body = json!({ "error": { "message": "Internal error" } });
    }
    let patch_fallback = world
        .start_call(world.incident_id, teams_conn)
        .await
        .map_err(|e| format!("patch fallback call failed: {e}"))?;
    assert_eq!(
        patch_fallback.get("joinUrl").and_then(Value::as_str),
        Some("https://teams.microsoft.com/l/meetup-join/online-1")
    );
    assert_eq!(
        patch_fallback
            .get("transcriptFetchStatus")
            .and_then(Value::as_str),
        Some("Stopped")
    );
    assert_eq!(
        patch_fallback
            .get("transcriptFetchReason")
            .and_then(Value::as_str),
        Some("NotSupported")
    );
    let reqs = world.take_requests();
    let methods_paths: Vec<(&str, &str)> = reqs
        .iter()
        .map(|r| (r.method.as_str(), r.path_and_query.as_str()))
        .collect();
    assert_eq!(methods_paths[0], ("POST", "/v1.0/me/events"));
    assert_eq!(methods_paths[1].0, "GET");
    assert_eq!(
        methods_paths[2],
        ("PATCH", "/v1.0/me/onlineMeetings/teams-meeting-cal-1")
    );
    assert_eq!(
        methods_paths[3],
        ("DELETE", "/v1.0/me/events/cal-event-orphan")
    );
    assert_eq!(methods_paths[4], ("POST", "/v1.0/me/onlineMeetings"));
    Ok(())
}

#[derive(Default)]
struct SingleUseZoomState {
    spent_tokens: HashSet<String>,
    refresh_calls: usize,
    duplicate_spends: usize,
    generation: usize,
}

async fn start_single_use_zoom_oauth_server(
    delay: Duration,
) -> TestResult<(
    String,
    Arc<Mutex<SingleUseZoomState>>,
    tokio::task::JoinHandle<()>,
)> {
    let state = Arc::new(Mutex::new(SingleUseZoomState::default()));
    let app = Router::new()
        .route(
            "/zoom/oauth/token",
            axum::routing::post(
                move |State(st): State<Arc<Mutex<SingleUseZoomState>>>, body: String| async move {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    let params: HashMap<String, String> =
                        url::form_urlencoded::parse(body.as_bytes())
                            .into_owned()
                            .collect();
                    let rt = params.get("refresh_token").cloned().unwrap_or_default();
                    let mut guard = st.lock();
                    guard.refresh_calls += 1;
                    if guard.spent_tokens.contains(&rt) {
                        guard.duplicate_spends += 1;
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({
                                "error": "invalid_grant",
                                "reason": "Refresh token already used"
                            })),
                        );
                    }
                    guard.spent_tokens.insert(rt);
                    guard.generation += 1;
                    let gen = guard.generation;
                    (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": format!("zoom-access-gen-{gen}"),
                            "refresh_token": format!("zoom-refresh-gen-{gen}"),
                            "expires_in": 3600,
                            "scope": "meeting:write:meeting cloud_recording:read:list_recording_files"
                        })),
                    )
                },
            ),
        )
        .with_state(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((origin, state, handle))
}

async fn connect_test_valkey_semaphore() -> TestResult<Option<Semaphore>> {
    let url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(u) if !u.trim().is_empty() => u,
        _ => {
            if ou_testkit::services_required() {
                return Err("OU_TEST_VALKEY_URL is not set and OU_TEST_REQUIRE_SERVICES=1".into());
            }
            return Ok(None);
        }
    };
    let backend = ValkeyCacheBackend::connect(&url).await?;
    Ok(Some(Semaphore::from_backend(Some(&backend))))
}

#[tokio::test]
async fn unified_token_store_valkey_lock_prevents_concurrent_zoom_single_use_refresh_race(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let Some(valkey_sem) = connect_test_valkey_semaphore().await? else {
        return Ok(());
    };
    let (origin, zoom_state, server_task) =
        start_single_use_zoom_oauth_server(Duration::from_millis(120)).await?;

    let enc_secret = "video-calls-16127-valkey-secret";
    let now = Utc::now();
    let stale_refreshed_at = (now - ChronoDuration::days(10)).to_rfc3339();
    let expired_at = (now - ChronoDuration::hours(2)).to_rfc3339();
    let acct_id = format!("zoom-race-{}", Uuid::new_v4().simple());

    let proj1 = Uuid::new_v4();
    let proj2 = Uuid::new_v4();
    let conn1 = Uuid::new_v4();
    let conn2 = Uuid::new_v4();

    for (pid, cid, label) in [(proj1, conn1, "Zoom Proj 1"), (proj2, conn2, "Zoom Proj 2")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, $2, $3, 1)"#,
        )
        .bind(pid)
        .bind(label)
        .bind(pid.simple().to_string())
        .execute(&pool)
        .await?;

        let enc_secrets = ou_crypto::encrypt(
            &json!({
                "accessToken": "zoom-expired-tok",
                "refreshToken": "zoom-refresh-initial",
                "accessTokenExpiresAt": expired_at,
                "tokensRefreshedAt": stale_refreshed_at,
                "scope": "meeting:write:meeting"
            })
            .to_string(),
            enc_secret,
        );
        sqlx::query(
            r#"INSERT INTO "VideoCallConnection"
               ("_id", "version", "projectId", "name", "provider", "authMethod",
                "connectedAccount", "connectedAccountId", "secrets", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Zoom', 'OAuth', 'host@acme.test', $4, $5, NOW(), NOW())"#,
        )
        .bind(cid)
        .bind(pid)
        .bind(label)
        .bind(&acct_id)
        .bind(&enc_secrets)
        .execute(&pool)
        .await?;
    }

    let endpoints = VideoCallProviderEndpoints {
        zoom_client_id: Some("zoom-cid".to_owned()),
        zoom_client_secret: Some("zoom-csec".to_owned()),
        zoom_token_url: format!("{origin}/zoom/oauth/token"),
        zoom_api_base_url: format!("{origin}/zoom/v2"),
        ..VideoCallProviderEndpoints::default()
    };

    // Two distinct store instances (simulating two replicas sharing ONLY Valkey + Postgres).
    let store_a = UnifiedVideoCallTokenStore::new(endpoints.clone(), enc_secret, None)
        .with_locks(valkey_sem.clone());
    let store_b =
        UnifiedVideoCallTokenStore::new(endpoints, enc_secret, None).with_locks(valkey_sem);

    // Race 2 concurrent get_access_token calls + 1 keep_sign_ins_alive call on the same Zoom account.
    let (res1, res2, res_keep) = tokio::join!(
        store_a.get_access_token(&pool, conn1, Some(proj1), now),
        store_b.get_access_token(&pool, conn2, Some(proj2), now),
        store_b.keep_sign_ins_alive(&pool, 7, now),
    );

    let tok1 = res1?;
    let tok2 = res2?;
    let kept = res_keep?;
    assert_eq!(tok1.access_token, "zoom-access-gen-1");
    assert_eq!(tok2.access_token, "zoom-access-gen-1");
    assert!(
        kept <= 1,
        "keep_sign_ins_alive must count at most 1 refresh (0 if get_access_token won lock first), got {kept}"
    );

    {
        let st = zoom_state.lock();
        assert_eq!(
            st.refresh_calls, 1,
            "Valkey lock + re-read under lock must serialize all 3 callers into exactly 1 Zoom refresh"
        );
        assert_eq!(
            st.duplicate_spends, 0,
            "single-use Zoom refresh token must never be spent twice"
        );
    }

    // Both connections sharing connectedAccountId must hold the rotated refresh token.
    for cid in [conn1, conn2] {
        let raw: String =
            sqlx::query_scalar(r#"SELECT "secrets" FROM "VideoCallConnection" WHERE "_id" = $1"#)
                .bind(cid)
                .fetch_one(&pool)
                .await?;
        let dec = store_a.decrypt_secrets_json(Some(&raw));
        assert_eq!(
            dec.get("refreshToken").and_then(Value::as_str),
            Some("zoom-refresh-gen-1")
        );
        assert_eq!(
            dec.get("accessToken").and_then(Value::as_str),
            Some("zoom-access-gen-1")
        );
    }

    server_task.abort();
    Ok(())
}

#[tokio::test]
async fn unified_token_store_retries_transient_db_write_and_propagates_permanent_failure(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (origin, zoom_state, server_task) =
        start_single_use_zoom_oauth_server(Duration::ZERO).await?;

    let enc_secret = "video-calls-16127-retry-secret";
    let now = Utc::now();
    let expired_at = (now - ChronoDuration::hours(2)).to_rfc3339();
    let stale_refreshed_at = (now - ChronoDuration::days(10)).to_rfc3339();

    let proj_id = Uuid::new_v4();
    let conn_id = Uuid::new_v4();
    let acct_id = format!("zoom-retry-{}", Uuid::new_v4().simple());

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Retry', $2, 1)"#,
    )
    .bind(proj_id)
    .bind(proj_id.simple().to_string())
    .execute(&pool)
    .await?;

    let initial_secrets = ou_crypto::encrypt(
        &json!({
            "accessToken": "zoom-expired-1",
            "refreshToken": "zoom-rt-1",
            "accessTokenExpiresAt": expired_at,
            "tokensRefreshedAt": stale_refreshed_at,
        })
        .to_string(),
        enc_secret,
    );
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection"
           ("_id", "version", "projectId", "name", "provider", "authMethod",
            "connectedAccount", "connectedAccountId", "secrets", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Zoom Retry', 'Zoom', 'OAuth', 'retry@acme.test', $3, $4, NOW(), NOW())"#,
    )
    .bind(conn_id)
    .bind(proj_id)
    .bind(&acct_id)
    .bind(&initial_secrets)
    .execute(&pool)
    .await?;

    // Install a Postgres BEFORE UPDATE trigger using a sequence (which survives statement
    // rollback!) so secrets-writing updates fail while nextval <= fail_up_to.
    sqlx::raw_sql(
        r#"CREATE SEQUENCE test_vc_update_seq START 1;
           CREATE TABLE test_vc_fail_until (fail_up_to BIGINT NOT NULL);
           INSERT INTO test_vc_fail_until VALUES (1);
           CREATE OR REPLACE FUNCTION test_vc_fail_secrets_update() RETURNS trigger AS $$
           DECLARE
               n BIGINT;
               limit_val BIGINT;
           BEGIN
               IF NEW."secrets" IS DISTINCT FROM OLD."secrets" THEN
                   n := nextval('test_vc_update_seq');
                   SELECT fail_up_to INTO limit_val FROM test_vc_fail_until LIMIT 1;
                   IF n <= limit_val THEN
                       RAISE EXCEPTION 'simulated transient PG write failure #%', n;
                   END IF;
               END IF;
               RETURN NEW;
           END;
           $$ LANGUAGE plpgsql;
           CREATE TRIGGER trg_test_vc_fail_secrets
               BEFORE UPDATE ON "VideoCallConnection"
               FOR EACH ROW EXECUTE FUNCTION test_vc_fail_secrets_update();"#,
    )
    .execute(&pool)
    .await?;

    let endpoints = VideoCallProviderEndpoints {
        zoom_client_id: Some("zoom-cid".to_owned()),
        zoom_client_secret: Some("zoom-csec".to_owned()),
        zoom_token_url: format!("{origin}/zoom/oauth/token"),
        zoom_api_base_url: format!("{origin}/zoom/v2"),
        ..VideoCallProviderEndpoints::default()
    };
    let store = UnifiedVideoCallTokenStore::new(endpoints, enc_secret, None)
        .with_write_retry_base_delay(Duration::from_millis(5));

    // Case 1: Attempt 1 fails, Attempt 2 succeeds -> rotated Zoom refresh token IS persisted!
    let tok = store
        .get_access_token(&pool, conn_id, Some(proj_id), now)
        .await?;
    assert_eq!(tok.access_token, "zoom-access-gen-1");
    let seq_val: i64 = sqlx::query_scalar("SELECT last_value FROM test_vc_update_seq")
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        seq_val, 2,
        "must retry once after attempt 1 fails and succeed on attempt 2"
    );
    let persisted_raw: String =
        sqlx::query_scalar(r#"SELECT "secrets" FROM "VideoCallConnection" WHERE "_id" = $1"#)
            .bind(conn_id)
            .fetch_one(&pool)
            .await?;
    let persisted = store.decrypt_secrets_json(Some(&persisted_raw));
    assert_eq!(
        persisted.get("refreshToken").and_then(Value::as_str),
        Some("zoom-refresh-gen-1")
    );

    // Case 2: All 3 attempts fail -> get_access_token MUST propagate Database error (never swallow!).
    let expired_gen_2 = ou_crypto::encrypt(
        &json!({
            "accessToken": "zoom-access-gen-1",
            "refreshToken": "zoom-refresh-gen-1",
            "accessTokenExpiresAt": expired_at,
            "tokensRefreshedAt": stale_refreshed_at,
        })
        .to_string(),
        enc_secret,
    );
    sqlx::query(r#"UPDATE test_vc_fail_until SET fail_up_to = 0"#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "VideoCallConnection" SET "secrets" = $2 WHERE "_id" = $1"#)
        .bind(conn_id)
        .bind(&expired_gen_2)
        .execute(&pool)
        .await?;
    let base_seq: i64 = sqlx::query_scalar("SELECT last_value FROM test_vc_update_seq")
        .fetch_one(&pool)
        .await?;
    sqlx::query("UPDATE test_vc_fail_until SET fail_up_to = $1")
        .bind(base_seq + 100)
        .execute(&pool)
        .await?;

    let Err(err) = store
        .get_access_token(&pool, conn_id, Some(proj_id), now)
        .await
    else {
        return Err("permanent DB write failure must propagate, not be swallowed".into());
    };
    assert!(
        matches!(err, VideoCallTokenError::Database(_)),
        "expected Database error, got {err:?}"
    );
    let after_perm_seq: i64 = sqlx::query_scalar("SELECT last_value FROM test_vc_update_seq")
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        after_perm_seq - base_seq,
        i64::try_from(VIDEO_CALL_TOKEN_WRITE_ATTEMPTS).unwrap_or(3),
        "must try exactly 3 persistence attempts before returning Err"
    );

    // Case 3: keep_sign_ins_alive on permanent DB write failure MUST NOT increment refreshed_count
    // and MUST record lastError on the connection.
    let fresh_rt_3 = ou_crypto::encrypt(
        &json!({
            "accessToken": "zoom-access-gen-2",
            "refreshToken": "zoom-refresh-gen-2",
            "accessTokenExpiresAt": expired_at,
            "tokensRefreshedAt": stale_refreshed_at,
        })
        .to_string(),
        enc_secret,
    );
    sqlx::query("UPDATE test_vc_fail_until SET fail_up_to = 0")
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "VideoCallConnection" SET "secrets" = $2, "lastError" = NULL WHERE "_id" = $1"#,
    )
    .bind(conn_id)
    .bind(&fresh_rt_3)
    .execute(&pool)
    .await?;
    let keep_base_seq: i64 = sqlx::query_scalar("SELECT last_value FROM test_vc_update_seq")
        .fetch_one(&pool)
        .await?;
    sqlx::query("UPDATE test_vc_fail_until SET fail_up_to = $1")
        .bind(keep_base_seq + 100)
        .execute(&pool)
        .await?;

    let refreshed_count = store.keep_sign_ins_alive(&pool, 7, now).await?;
    assert_eq!(
        refreshed_count, 0,
        "keep_sign_ins_alive must NOT count a refresh whose DB write failed"
    );
    let recorded_err: Option<String> =
        sqlx::query_scalar(r#"SELECT "lastError" FROM "VideoCallConnection" WHERE "_id" = $1"#)
            .bind(conn_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        recorded_err
            .as_deref()
            .is_some_and(|e| e.contains("after 3 attempts")),
        "expected lastError to record persistence failure, got {recorded_err:?}"
    );
    assert_eq!(zoom_state.lock().duplicate_spends, 0);
    server_task.abort();
    Ok(())
}
