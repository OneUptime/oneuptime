//! Comprehensive integration and live-PostgreSQL tests for #14134
//! (`VideoCallOAuthAPI`: Zoom, Google Meet, Microsoft Teams, and Zoom webhook events).
use crate::common;
use crate::common::{
    api_key_headers, member_headers, outsider_headers, send, send_json, user_headers, TestResult,
};
use axum::body::Body;
use axum::extract::Query;
use axum::http::{header, Method, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::ValkeyCacheBackend;
use ou_config::EnvSource;
use ou_domain_platform::oauth_state::{
    cache_key_for_state, consume_oauth_state, create_oauth_state, ConnectStartPage,
    WorkspaceOAuthFlow, BROWSER_BINDING_COOKIE_NAME,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryOAuthProvider, InMemoryPlatformStore, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::video_call_oauth::{
    hmac_sha256_hex, sign_zoom_event, LiveVideoCallOAuthProvider, VideoCallAppCredentials,
    VideoCallOAuthConfig, VideoCallOAuthTokenStore, GOOGLE_MEET_SCOPE,
    MICROSOFT_CONSUMER_TENANT_ID, MICROSOFT_TEAMS_MEETING_PERMISSION,
    VIDEO_CALL_CONNECT_PERMISSION_MESSAGE, ZOOM_EVENTS_NOT_SET_UP, ZOOM_SIGNATURE_HEADER,
    ZOOM_SIGN_IN_REMOVED_MESSAGE, ZOOM_TIMESTAMP_HEADER,
};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

fn make_unsigned_jwt(claims: &Value) -> String {
    let hdr = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
    format!("{hdr}.{payload}.sig")
}

fn extract_binding_cookie(set_cookie: &str) -> String {
    let pair = set_cookie.split(';').next().unwrap_or("");
    pair.to_string()
}

fn parse_query_param(url_str: &str, key: &str) -> Option<String> {
    let u = url::Url::parse(url_str).ok()?;
    u.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

async fn start_mock_oauth_server() -> TestResult<(String, tokio::task::JoinHandle<()>)> {
    let app = Router::new()
        .route(
            "/zoom/oauth/token",
            post(|body: String| async move {
                let params: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
                    .into_owned()
                    .collect();
                let code = params.get("code").map(String::as_str).unwrap_or("");
                if code == "bad-scope" {
                    return Json(json!({
                        "access_token": "zoom-acc-1",
                        "refresh_token": "zoom-ref-1",
                        "expires_in": 3600,
                        "scope": "user:read:user"
                    }));
                }
                if code == "reconnect-code" {
                    return Json(json!({
                        "access_token": "zoom-acc-2",
                        "refresh_token": "zoom-ref-2",
                        "expires_in": 3600,
                        "scope": "meeting:write:meeting user:read:user"
                    }));
                }
                Json(json!({
                    "access_token": "zoom-acc-1",
                    "refresh_token": "zoom-ref-1",
                    "expires_in": 3600,
                    "scope": "meeting:write:meeting user:read:user"
                }))
            }),
        )
        .route(
            "/zoom/v2/users/me",
            get(|| async {
                Json(json!({
                    "id": "zoom-user-42",
                    "email": "host@acme.test",
                    "account_id": "zoom-acct-99"
                }))
            }),
        )
        .route(
            "/google/token",
            post(|body: String| async move {
                let params: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
                    .into_owned()
                    .collect();
                let code = params.get("code").map(String::as_str).unwrap_or("");
                let scope = if code == "no-meet-scope" {
                    "openid email".to_string()
                } else {
                    format!("openid email {GOOGLE_MEET_SCOPE}")
                };
                let id_token = make_unsigned_jwt(&json!({
                    "aud": "meet-client",
                    "sub": "google-sub-77",
                    "email": "meet-host@acme.test",
                    "hd": "acme.test"
                }));
                Json(json!({
                    "access_token": "g-acc-1",
                    "refresh_token": "g-ref-1",
                    "expires_in": 3600,
                    "scope": scope,
                    "id_token": id_token
                }))
            }),
        )
        .route(
            "/ms/organizations/oauth2/v2.0/token",
            post(|body: String| async move {
                let params: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
                    .into_owned()
                    .collect();
                let code = params.get("code").map(String::as_str).unwrap_or("");
                let (tid, scope) = match code {
                    "personal-acct" => (
                        MICROSOFT_CONSUMER_TENANT_ID.to_string(),
                        format!("openid {MICROSOFT_TEAMS_MEETING_PERMISSION}"),
                    ),
                    "no-teams-perm" => (
                        "11111111-2222-3333-4444-555555555555".to_string(),
                        "openid profile email".to_string(),
                    ),
                    _ => (
                        "11111111-2222-3333-4444-555555555555".to_string(),
                        format!(
                            "openid offline_access https://graph.microsoft.com/{MICROSOFT_TEAMS_MEETING_PERMISSION}"
                        ),
                    ),
                };
                let id_token = make_unsigned_jwt(&json!({
                    "aud": "teams-client",
                    "tid": tid,
                    "oid": "ms-oid-88",
                    "preferred_username": "teams-host@acme.test"
                }));
                Json(json!({
                    "access_token": "ms-acc-1",
                    "refresh_token": "ms-ref-1",
                    "expires_in": 3600,
                    "scope": scope,
                    "id_token": id_token
                }))
            }),
        )
        .route(
            "/echo",
            get(|Query(q): Query<HashMap<String, String>>| async move { Json(json!(q)) }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let _ = Body::empty();
    let _ = header::CONTENT_TYPE;
    Ok((format!("http://{addr}"), handle))
}

#[tokio::test]
async fn assert_may_start_runs_before_provider_setup_check() -> TestResult {
    // Server with NO video call apps configured at all.
    let unset = EnvSource::from_pairs([("ZOOM_APP_CLIENT_ID", "")]);
    let state = Arc::new(PlatformDomainState::for_server(
        PlatformConfig::default(),
        Arc::new(InMemoryPlatformStore::new()),
        Arc::new(ou_security::InMemoryRateLimitStore::new()),
        Arc::new(ou_cache::LocalCacheBackend::new(1024)),
        ou_db_pg::ModelEventEmitters::recording(),
        &unset,
    ));
    let router = common::router(state);
    let project_id = Uuid::new_v4().to_string();

    // 1. Unauthenticated caller -> 401 (never reveals app setup state).
    let unauth = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/zoom/authorize-url",
        &[],
        None,
    )
    .await?;
    assert_eq!(unauth.status, StatusCode::UNAUTHORIZED);

    // 2. API key (non-human) -> 422 unified message (BEFORE setup check).
    let api_hdrs = api_key_headers(&project_id);
    let api_resp = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/zoom/authorize-url",
        &api_hdrs,
        None,
    )
    .await?;
    assert_eq!(api_resp.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        api_resp.json()?["message"],
        VIDEO_CALL_CONNECT_PERMISSION_MESSAGE
    );

    // 3. Non-member -> 422 unified message (BEFORE setup check).
    let outsider = outsider_headers("vc-outsider", &project_id);
    let out_resp = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/google-meet/authorize-url",
        &outsider,
        None,
    )
    .await?;
    assert_eq!(out_resp.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        out_resp.json()?["message"],
        VIDEO_CALL_CONNECT_PERMISSION_MESSAGE
    );

    // 4. Member without CreateVideoCallConnection -> 422 unified message (BEFORE setup check).
    let viewer = member_headers("vc-viewer", &project_id, "ReadProjectMonitor");
    let viewer_resp = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/microsoft-teams/authorize-url",
        &viewer,
        None,
    )
    .await?;
    assert_eq!(viewer_resp.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        viewer_resp.json()?["message"],
        VIDEO_CALL_CONNECT_PERMISSION_MESSAGE
    );

    // 5. Invalid connectionId -> 400 (BEFORE setup check).
    let owner = user_headers("vc-owner", &project_id);
    let bad_conn = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/zoom/authorize-url?connectionId=not-a-uuid",
        &owner,
        None,
    )
    .await?;
    assert_eq!(bad_conn.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        bad_conn.json()?["message"],
        "A valid connection ID is required."
    );

    // 6. Authorized owner -> NOW reaches setup check (400 not set up).
    let not_set_up = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/zoom/authorize-url",
        &owner,
        None,
    )
    .await?;
    assert_eq!(not_set_up.status, StatusCode::BAD_REQUEST);
    assert!(not_set_up.json()?["message"]
        .as_str()
        .unwrap_or_default()
        .contains("is not set up on this OneUptime server"));

    // 7. Zoom events when unset -> 400 ZOOM_EVENTS_NOT_SET_UP.
    let ev = send_json(
        &router,
        Method::POST,
        "/api/video-call-oauth/zoom/events",
        &[],
        &json!({"event": "endpoint.url_validation"}),
    )
    .await?;
    assert_eq!(ev.status, StatusCode::BAD_REQUEST);
    assert_eq!(ev.json()?["message"], ZOOM_EVENTS_NOT_SET_UP);

    Ok(())
}

#[tokio::test]
async fn video_call_oauth_full_roundtrips_and_zoom_webhooks_on_live_postgres() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (mock_base, mock_task) = start_mock_oauth_server().await?;

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let project_id_str = project_id.to_string();
    let user_id_str = user_id.to_string();

    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug",
               "recordAndTranscribeIncidentCalls", "createdAt", "updatedAt"
           ) VALUES ($1, 1, 'Acme', $2, true, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" (
               "_id", "version", "email", "slug", "isEmailVerified", "createdAt", "updatedAt"
           ) VALUES ($1, 1, 'vc@acme.test', $2, true, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(format!("u-{}", user_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Admins', $3, NOW(), NOW())"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("admins-{}", team_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TeamMember" (
               "_id", "version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, true, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let team_perm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (
               "_id", "version", "projectId", "teamId", "permission",
               "isBlockPermission", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'ProjectOwner', false, NOW(), NOW())"#,
    )
    .bind(team_perm_id)
    .bind(project_id)
    .bind(team_id)
    .execute(&pool)
    .await?;

    let oauth_cfg = VideoCallOAuthConfig {
        zoom: Some(VideoCallAppCredentials {
            client_id: "zoom-client".to_string(),
            client_secret: "zoom-secret".to_string(),
            tenant_id: None,
        }),
        zoom_events_client_id: Some("zoom-client".to_string()),
        zoom_webhook_secret_token: Some("zoom-wh-secret".to_string()),
        google_meet: Some(VideoCallAppCredentials {
            client_id: "meet-client".to_string(),
            client_secret: "meet-secret".to_string(),
            tenant_id: None,
        }),
        microsoft_teams: Some(VideoCallAppCredentials {
            client_id: "teams-client".to_string(),
            client_secret: "teams-secret".to_string(),
            tenant_id: None,
        }),
        zoom_token_url: format!("{mock_base}/zoom/oauth/token"),
        zoom_api_base_url: format!("{mock_base}/zoom/v2"),
        google_token_url: format!("{mock_base}/google/token"),
        microsoft_sign_in_origin: format!("{mock_base}/ms"),
        ssrf_policy: SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        },
        ..VideoCallOAuthConfig::default()
    };

    let config = PlatformConfig::default();
    let enc_secret = config.encryption_secret.clone();
    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        pg_store as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(LiveVideoCallOAuthProvider::new(oauth_cfg)),
    ));
    let router = common::router(state);
    let owner = user_headers(&user_id_str, &project_id_str);

    // ---- 1. Zoom Marketplace redirect (code without state/error) ----
    let mkt = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/zoom/callback?code=marketplace-code",
        &[],
        None,
    )
    .await?;
    assert_eq!(mkt.status, StatusCode::FOUND);
    assert_eq!(
        mkt.header("location"),
        Some("https://oneuptime.com/dashboard/connect-return?provider=zoom&notice=zoom-added")
    );

    // ---- 2. Zoom authorize-url -> bad-scope refusal -> valid connect -> reconnect ----
    let z_start = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/zoom/authorize-url",
        &owner,
        None,
    )
    .await?;
    assert_eq!(z_start.status, StatusCode::OK);
    let z_cookie = extract_binding_cookie(z_start.header("set-cookie").ok_or("missing cookie")?);
    assert!(z_cookie.starts_with(BROWSER_BINDING_COOKIE_NAME));
    let z_body = z_start.json()?;
    let z_state = parse_query_param(
        z_body["authorizationUrl"].as_str().ok_or("missing url")?,
        "state",
    )
    .ok_or("missing state")?;

    // Cross-provider attempt (Zoom state on Google Meet callback) fails with link-invalid & burns state!
    let cross = send(
        &router,
        Method::GET,
        &format!("/api/video-call-oauth/google-meet/callback?code=ok&state={z_state}"),
        &[("cookie", z_cookie.as_str())],
        None,
    )
    .await?;
    assert_eq!(cross.status, StatusCode::FOUND);
    assert_eq!(
        cross.header("location"),
        Some("https://oneuptime.com/dashboard/connect-return?provider=google-meet&error=link-invalid")
    );

    // Mint fresh Zoom state -> bad-scope -> video-call-permission-not-granted.
    let z_start2 = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/zoom/authorize-url",
        &owner,
        None,
    )
    .await?;
    let z_cookie2 = extract_binding_cookie(z_start2.header("set-cookie").ok_or("cookie")?);
    let z_state2 = z_start2.json()?["state"]
        .as_str()
        .ok_or("state")?
        .to_string();
    let bad_scope = send(
        &router,
        Method::GET,
        &format!("/api/video-call-oauth/zoom/callback?code=bad-scope&state={z_state2}"),
        &[("cookie", z_cookie2.as_str())],
        None,
    )
    .await?;
    assert_eq!(bad_scope.status, StatusCode::FOUND);
    assert_eq!(
        bad_scope.header("location"),
        Some(
            format!(
                "https://oneuptime.com/dashboard/{project_id}/settings/video-calls?provider=zoom&error=video-call-permission-not-granted"
            )
            .as_str()
        )
    );

    // Happy-path Zoom connect persists encrypted VideoCallConnection in PG.
    let z_start3 = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/zoom/authorize-url",
        &owner,
        None,
    )
    .await?;
    let z_cookie3 = extract_binding_cookie(z_start3.header("set-cookie").ok_or("cookie")?);
    let z_state3 = z_start3.json()?["state"]
        .as_str()
        .ok_or("state")?
        .to_string();
    let z_ok = send(
        &router,
        Method::GET,
        &format!("/api/video-call-oauth/zoom/callback?code=good-code&state={z_state3}"),
        &[("cookie", z_cookie3.as_str())],
        None,
    )
    .await?;
    assert_eq!(z_ok.status, StatusCode::FOUND);
    let z_loc = z_ok.header("location").ok_or("missing location")?;
    let zoom_conn_id = parse_query_param(z_loc, "connected").ok_or("missing connected param")?;
    assert!(z_loc.contains(&format!(
        "/dashboard/{project_id}/settings/video-calls?provider=zoom&connected={zoom_conn_id}"
    )));

    let row = sqlx::query(
        r#"SELECT "provider", "authMethod", "connectedAccount", "connectedAccountId", "secrets"
           FROM "VideoCallConnection"
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&zoom_conn_id)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("provider")?, "Zoom");
    assert_eq!(row.try_get::<String, _>("authMethod")?, "OAuth");
    assert_eq!(
        row.try_get::<Option<String>, _>("connectedAccount")?,
        Some("host@acme.test".to_string())
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("connectedAccountId")?,
        Some("zoom-user-42".to_string())
    );
    let enc_str: String = row.try_get("secrets")?;
    assert!(
        !enc_str.contains("zoom-ref-1"),
        "secrets must be encrypted at rest"
    );
    let dec =
        ou_crypto::decrypt_strict(&enc_str, &enc_secret).ok_or("not encrypted with this secret")?;
    let dec_json: Value = serde_json::from_str(&dec)?;
    assert_eq!(dec_json["refreshToken"], "zoom-ref-1");
    assert_eq!(dec_json["externalUserId"], "zoom-user-42");

    // Reconnect same Zoom connection updates tokens in place.
    let z_re = send(
        &router,
        Method::GET,
        &format!("/api/video-call-oauth/zoom/authorize-url?connectionId={zoom_conn_id}"),
        &owner,
        None,
    )
    .await?;
    assert_eq!(z_re.status, StatusCode::OK);
    let z_re_cookie = extract_binding_cookie(z_re.header("set-cookie").ok_or("cookie")?);
    let z_re_state = z_re.json()?["state"].as_str().ok_or("state")?.to_string();
    let z_re_cb = send(
        &router,
        Method::GET,
        &format!("/api/video-call-oauth/zoom/callback?code=reconnect-code&state={z_re_state}"),
        &[("cookie", z_re_cookie.as_str())],
        None,
    )
    .await?;
    assert_eq!(z_re_cb.status, StatusCode::FOUND);
    assert_eq!(
        parse_query_param(z_re_cb.header("location").ok_or("loc")?, "connected"),
        Some(zoom_conn_id.clone())
    );
    let enc_str2: String =
        sqlx::query_scalar(r#"SELECT "secrets" FROM "VideoCallConnection" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&zoom_conn_id)?)
            .fetch_one(&pool)
            .await?;
    let dec2: Value = serde_json::from_str(
        &ou_crypto::decrypt_strict(&enc_str2, &enc_secret)
            .ok_or("not encrypted with this secret")?,
    )?;
    assert_eq!(dec2["refreshToken"], "zoom-ref-2");

    // ---- 3. Google Meet connect + missing scope refusal ----
    let g_start = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/google-meet/authorize-url",
        &owner,
        None,
    )
    .await?;
    assert_eq!(g_start.status, StatusCode::OK);
    let g_cookie = extract_binding_cookie(g_start.header("set-cookie").ok_or("cookie")?);
    let g_state = g_start.json()?["state"]
        .as_str()
        .ok_or("state")?
        .to_string();
    let g_ok = send(
        &router,
        Method::GET,
        &format!("/api/video-call-oauth/google-meet/callback?code=ok&state={g_state}"),
        &[("cookie", g_cookie.as_str())],
        None,
    )
    .await?;
    assert_eq!(g_ok.status, StatusCode::FOUND);
    let g_conn_id =
        parse_query_param(g_ok.header("location").ok_or("loc")?, "connected").ok_or("conn")?;
    let g_prov: String =
        sqlx::query_scalar(r#"SELECT "provider" FROM "VideoCallConnection" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&g_conn_id)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(g_prov, "GoogleMeet");

    // ---- 4. Microsoft Teams: consumer tenant rejected + work account succeeds (with recording scopes) ----
    let ms_start1 = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/microsoft-teams/authorize-url",
        &owner,
        None,
    )
    .await?;
    assert_eq!(ms_start1.status, StatusCode::OK);
    let ms_body1 = ms_start1.json()?;
    // Because Project.recordAndTranscribeIncidentCalls = true, authorize URL includes Calendars.ReadWrite!
    assert!(ms_body1["authorizationUrl"]
        .as_str()
        .unwrap_or_default()
        .contains("Calendars.ReadWrite"));
    let ms_cookie1 = extract_binding_cookie(ms_start1.header("set-cookie").ok_or("cookie")?);
    let ms_state1 = ms_body1["state"].as_str().ok_or("state")?.to_string();
    let ms_personal = send(
        &router,
        Method::GET,
        &format!(
            "/api/video-call-oauth/microsoft-teams/callback?code=personal-acct&state={ms_state1}"
        ),
        &[("cookie", ms_cookie1.as_str())],
        None,
    )
    .await?;
    assert_eq!(ms_personal.status, StatusCode::FOUND);
    assert_eq!(
        ms_personal.header("location"),
        Some(
            format!(
                "https://oneuptime.com/dashboard/{project_id}/settings/video-calls?provider=microsoft-teams-meetings&error=video-call-work-account-required"
            )
            .as_str()
        )
    );

    let ms_start2 = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/microsoft-teams/authorize-url",
        &owner,
        None,
    )
    .await?;
    let ms_cookie2 = extract_binding_cookie(ms_start2.header("set-cookie").ok_or("cookie")?);
    let ms_state2 = ms_start2.json()?["state"]
        .as_str()
        .ok_or("state")?
        .to_string();
    let ms_ok = send(
        &router,
        Method::GET,
        &format!("/api/video-call-oauth/microsoft-teams/callback?code=work-acct&state={ms_state2}"),
        &[("cookie", ms_cookie2.as_str())],
        None,
    )
    .await?;
    assert_eq!(ms_ok.status, StatusCode::FOUND);
    let ms_conn_id =
        parse_query_param(ms_ok.header("location").ok_or("loc")?, "connected").ok_or("conn")?;
    let ms_acct: Option<String> = sqlx::query_scalar(
        r#"SELECT "connectedAccount" FROM "VideoCallConnection" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&ms_conn_id)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ms_acct.as_deref(), Some("teams-host@acme.test"));

    // ---- 5. Zoom webhooks: bad signature -> url_validation -> app_deauthorized (removeSignIn) ----
    let now_ts = Utc::now().timestamp().to_string();
    let val_raw = r#"{"event":"endpoint.url_validation","payload":{"plainToken":"zoom_tok_123"}}"#;
    let bad_sig = send(
        &router,
        Method::POST,
        "/api/video-call-oauth/zoom/events",
        &[
            ("content-type", "application/json"),
            (ZOOM_TIMESTAMP_HEADER, now_ts.as_str()),
            (ZOOM_SIGNATURE_HEADER, "v0=deadbeef"),
        ],
        Some(val_raw.as_bytes().to_vec()),
    )
    .await?;
    assert_eq!(bad_sig.status, StatusCode::UNPROCESSABLE_ENTITY);

    let val_sig = sign_zoom_event("zoom-wh-secret", &now_ts, val_raw);
    let val_ok = send(
        &router,
        Method::POST,
        "/api/video-call-oauth/zoom/events",
        &[
            ("content-type", "application/json"),
            (ZOOM_TIMESTAMP_HEADER, now_ts.as_str()),
            (ZOOM_SIGNATURE_HEADER, val_sig.as_str()),
        ],
        Some(val_raw.as_bytes().to_vec()),
    )
    .await?;
    assert_eq!(val_ok.status, StatusCode::OK);
    let val_json = val_ok.json()?;
    assert_eq!(val_json["plainToken"], "zoom_tok_123");
    assert_eq!(
        val_json["encryptedToken"],
        hmac_sha256_hex("zoom-wh-secret", "zoom_tok_123")
    );

    // Signed app_deauthorized removes sign-in tokens and sets ZOOM_SIGN_IN_REMOVED_MESSAGE!
    let deauth_raw = r#"{"event":"app_deauthorized","payload":{"client_id":"zoom-client","user_id":"zoom-user-42","account_id":"zoom-acct-99"}}"#;
    let deauth_sig = sign_zoom_event("zoom-wh-secret", &now_ts, deauth_raw);
    let deauth_ok = send(
        &router,
        Method::POST,
        "/api/video-call-oauth/zoom/events",
        &[
            ("content-type", "application/json"),
            (ZOOM_TIMESTAMP_HEADER, now_ts.as_str()),
            (ZOOM_SIGNATURE_HEADER, deauth_sig.as_str()),
        ],
        Some(deauth_raw.as_bytes().to_vec()),
    )
    .await?;
    assert_eq!(deauth_ok.status, StatusCode::OK);

    let after_deauth = sqlx::query(
        r#"SELECT "connectedAccount", "connectedAccountId", "lastError", "secrets"
           FROM "VideoCallConnection"
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&zoom_conn_id)?)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        after_deauth.try_get::<Option<String>, _>("connectedAccount")?,
        None
    );
    assert_eq!(
        after_deauth.try_get::<Option<String>, _>("connectedAccountId")?,
        None
    );
    assert_eq!(
        after_deauth
            .try_get::<Option<String>, _>("lastError")?
            .as_deref(),
        Some(ZOOM_SIGN_IN_REMOVED_MESSAGE)
    );
    let cleared_enc: String = after_deauth.try_get("secrets")?;
    assert_eq!(
        ou_crypto::decrypt_strict(&cleared_enc, &enc_secret)
            .ok_or("not encrypted with this secret")?,
        "{}"
    );

    // ---- 6. assertMayFinish refuses when user lost permission after starting ----
    let z_perm_start = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/zoom/authorize-url",
        &owner,
        None,
    )
    .await?;
    let z_perm_cookie = extract_binding_cookie(z_perm_start.header("set-cookie").ok_or("cookie")?);
    let z_perm_state = z_perm_start.json()?["state"]
        .as_str()
        .ok_or("state")?
        .to_string();
    // Revoke user's team permission in PG before callback arrives.
    sqlx::query(r#"DELETE FROM "TeamPermission" WHERE "_id" = $1"#)
        .bind(team_perm_id)
        .execute(&pool)
        .await?;
    let revoked_cb = send(
        &router,
        Method::GET,
        &format!("/api/video-call-oauth/zoom/callback?code=good-code&state={z_perm_state}"),
        &[("cookie", z_perm_cookie.as_str())],
        None,
    )
    .await?;
    assert_eq!(revoked_cb.status, StatusCode::FOUND);
    assert_eq!(
        revoked_cb.header("location"),
        Some(
            format!(
                "https://oneuptime.com/dashboard/{project_id}/settings/video-calls?provider=zoom&error=no-permission"
            )
            .as_str()
        )
    );

    mock_task.abort();
    Ok(())
}

#[tokio::test]
async fn video_call_oauth_blocks_blocked_accounts_projects_label_scoped_members_and_missing_state_expiry(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (base_url, mock_task) = start_mock_oauth_server().await?;

    let oauth_cfg = VideoCallOAuthConfig {
        zoom: Some(VideoCallAppCredentials {
            client_id: "zoom-client".to_string(),
            client_secret: "zoom-secret".to_string(),
            tenant_id: None,
        }),
        zoom_token_url: format!("{base_url}/zoom/oauth/token"),
        zoom_api_base_url: format!("{base_url}/zoom/v2"),
        ssrf_policy: SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        },
        ..VideoCallOAuthConfig::default()
    };

    let config = PlatformConfig::default();
    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(LiveVideoCallOAuthProvider::new(oauth_cfg)),
    ));
    let router = common::router(Arc::clone(&state));

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();
    let perm_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified", "createdAt", "updatedAt")
           VALUES ($1, 1, 'vc@acme.test', $2, true, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(format!("vc-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Ops', $3, NOW(), NOW())"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("ops-{}", team_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, true, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'prod', 'prod', '#000000', NOW(), NOW())"#,
    )
    .bind(label_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'CreateVideoCallConnection', false, NOW(), NOW())"#,
    )
    .bind(perm_id)
    .bind(project_id)
    .bind(team_id)
    .execute(&pool)
    .await?;

    let user_id_str = user_id.to_string();
    let project_id_str = project_id.to_string();
    let owner = user_headers(&user_id_str, &project_id_str);

    // Helper: mint state while user is permitted, then run callback after mutating PG state.
    let mint_zoom_state = || {
        let router = router.clone();
        let owner = owner.clone();
        async move {
            let start = send(
                &router,
                Method::GET,
                "/api/video-call-oauth/zoom/authorize-url",
                &owner,
                None,
            )
            .await?;
            assert_eq!(start.status, StatusCode::OK, "{}", start.text()?);
            let cookie = extract_binding_cookie(start.header("set-cookie").ok_or("cookie")?);
            let st = start.json()?["state"].as_str().ok_or("state")?.to_string();
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((st, cookie))
        }
    };

    // 1. Label-scoped grant on TeamPermissionLabel must NOT authorize project-wide VideoCallConnection.
    let (st_label, ck_label) = mint_zoom_state().await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(perm_id)
    .bind(label_id)
    .execute(&pool)
    .await?;
    let cb_label = send(
        &router,
        Method::GET,
        &format!("/api/video-call-oauth/zoom/callback?code=good-code&state={st_label}"),
        &[("cookie", ck_label.as_str())],
        None,
    )
    .await?;
    assert_eq!(cb_label.status, StatusCode::FOUND);
    assert!(
        cb_label
            .header("location")
            .unwrap_or("")
            .contains("error=no-permission"),
        "label-scoped permission must be refused: {:?}",
        cb_label.header("location")
    );
    sqlx::query(r#"DELETE FROM "TeamPermissionLabel" WHERE "teamPermissionId" = $1"#)
        .bind(perm_id)
        .execute(&pool)
        .await?;

    // 2. Unlabelled block permission cancels CreateVideoCallConnection.
    let (st_blk_perm, ck_blk_perm) = mint_zoom_state().await?;
    let blk_perm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'CreateVideoCallConnection', true, NOW(), NOW())"#,
    )
    .bind(blk_perm_id)
    .bind(project_id)
    .bind(team_id)
    .execute(&pool)
    .await?;
    let cb_blk_perm = send(
        &router,
        Method::GET,
        &format!("/api/video-call-oauth/zoom/callback?code=good-code&state={st_blk_perm}"),
        &[("cookie", ck_blk_perm.as_str())],
        None,
    )
    .await?;
    assert!(
        cb_blk_perm
            .header("location")
            .unwrap_or("")
            .contains("error=no-permission"),
        "block permission must be refused: {:?}",
        cb_blk_perm.header("location")
    );
    sqlx::query(r#"DELETE FROM "TeamPermission" WHERE "_id" = $1"#)
        .bind(blk_perm_id)
        .execute(&pool)
        .await?;

    // 3. Blocked user (even with isMasterAdmin = true) is refused on both authorize-url and callback.
    let (st_user_blk, ck_user_blk) = mint_zoom_state().await?;
    sqlx::query(r#"UPDATE "User" SET "isBlocked" = true, "isMasterAdmin" = true WHERE "_id" = $1"#)
        .bind(user_id)
        .execute(&pool)
        .await?;
    let start_user_blk = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/zoom/authorize-url",
        &owner,
        None,
    )
    .await?;
    assert_eq!(start_user_blk.status, StatusCode::UNPROCESSABLE_ENTITY);
    let cb_user_blk = send(
        &router,
        Method::GET,
        &format!("/api/video-call-oauth/zoom/callback?code=good-code&state={st_user_blk}"),
        &[("cookie", ck_user_blk.as_str())],
        None,
    )
    .await?;
    assert!(
        cb_user_blk
            .header("location")
            .unwrap_or("")
            .contains("error=no-permission"),
        "blocked user must be refused: {:?}",
        cb_user_blk.header("location")
    );
    sqlx::query(
        r#"UPDATE "User" SET "isBlocked" = false, "isMasterAdmin" = false WHERE "_id" = $1"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;

    // 4. Blocked project is refused on both authorize-url and callback.
    let (st_proj_blk, ck_proj_blk) = mint_zoom_state().await?;
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let start_proj_blk = send(
        &router,
        Method::GET,
        "/api/video-call-oauth/zoom/authorize-url",
        &owner,
        None,
    )
    .await?;
    assert_eq!(start_proj_blk.status, StatusCode::UNPROCESSABLE_ENTITY);
    let cb_proj_blk = send(
        &router,
        Method::GET,
        &format!("/api/video-call-oauth/zoom/callback?code=good-code&state={st_proj_blk}"),
        &[("cookie", ck_proj_blk.as_str())],
        None,
    )
    .await?;
    assert!(
        cb_proj_blk
            .header("location")
            .unwrap_or("")
            .contains("error=no-permission"),
        "blocked project must be refused: {:?}",
        cb_proj_blk.header("location")
    );

    // 5. OAuth state missing both expiresAt and expiresAtMs (or malformed expiresAt) MUST fail CLOSED.
    let binding = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
    let binding_hash = ou_crypto::sha256_hex(binding.as_bytes());
    let mut cookie_headers = axum::http::HeaderMap::new();
    cookie_headers.insert(
        header::COOKIE,
        axum::http::HeaderValue::from_str(&format!("{BROWSER_BINDING_COOKIE_NAME}={binding}"))?,
    );
    for (tok, tampered) in [
        (
            "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC",
            json!({
                "flow": "VideoCallZoomConnect",
                "projectId": project_id.to_string(),
                "userId": user_id.to_string(),
                "startPage": "project-settings",
                "browserBindingHash": binding_hash,
            }),
        ),
        (
            "DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDD",
            json!({
                "flow": "VideoCallZoomConnect",
                "projectId": project_id.to_string(),
                "userId": user_id.to_string(),
                "startPage": "project-settings",
                "browserBindingHash": binding_hash,
                "expiresAt": "not-a-timestamp",
            }),
        ),
    ] {
        state
            .oauth_state_cache
            .set_if_absent(
                &cache_key_for_state(tok),
                tampered.to_string(),
                std::time::Duration::from_secs(60),
            )
            .await?;
        let consumed = consume_oauth_state(
            state.oauth_state_cache.as_ref(),
            &cookie_headers,
            Some(tok),
            &[WorkspaceOAuthFlow::VideoCallZoomConnect],
            Utc::now(),
        )
        .await;
        assert!(
            consumed.is_none(),
            "tampered OAuth state without valid expiry must fail closed for {tok}"
        );
    }

    mock_task.abort();
    Ok(())
}

#[tokio::test]
async fn mattermost_callback_rejects_blocked_user_and_project_and_preserves_api_created_tokens(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let config = PlatformConfig::default();
    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    ));
    let router = common::router(Arc::clone(&state));

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let mm_team_id = "1234567890abcdefghij123456";
    let mm_user_id_1 = "abcdefghij1234567890abcdef";
    let mm_user_id_2 = "fedcba0987654321jihgfedcba";

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified", "createdAt", "updatedAt")
           VALUES ($1, 1, 'mm@acme.test', $2, true, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(format!("mm-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Ops', $3, NOW(), NOW())"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("ops-{}", team_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, true, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" (
               "_id", "projectId", "workspaceType", "workspaceProjectId",
               "authToken", "miscData", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Mattermost', $3, 'bot-tok', '{}'::jsonb, 1, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(mm_team_id)
    .execute(&pool)
    .await?;

    let mint_mm = |mm_uid: &str| {
        let state = Arc::clone(&state);
        let mm_uid = mm_uid.to_string();
        async move {
            let mut payload = serde_json::Map::new();
            payload.insert("mattermostUserId".to_string(), json!(mm_uid));
            payload.insert("mattermostUsername".to_string(), json!("jdoe"));
            payload.insert("teamId".to_string(), json!(mm_team_id));
            let created = create_oauth_state(
                state.oauth_state_cache.as_ref(),
                &state.config,
                &axum::http::HeaderMap::new(),
                WorkspaceOAuthFlow::MattermostUserSignIn,
                &project_id.to_string(),
                &user_id.to_string(),
                ConnectStartPage::UserSettings,
                false,
                Some(payload),
            )
            .await
            .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
            let ck = extract_binding_cookie(&created.set_cookie);
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((created.state, ck))
        }
    };

    // 1. Blocked user must be refused with ?error=not-a-member.
    sqlx::query(r#"UPDATE "User" SET "isBlocked" = true WHERE "_id" = $1"#)
        .bind(user_id)
        .execute(&pool)
        .await?;
    let (st_u, ck_u) = mint_mm(mm_user_id_1).await?;
    let resp_u = send(
        &router,
        Method::GET,
        &format!("/api/mattermost/auth/user?state={st_u}"),
        &[("cookie", ck_u.as_str())],
        None,
    )
    .await?;
    assert!(
        resp_u
            .header("location")
            .unwrap_or("")
            .contains("error=not-a-member"),
        "blocked user must be refused: {:?}",
        resp_u.header("location")
    );
    sqlx::query(r#"UPDATE "User" SET "isBlocked" = false WHERE "_id" = $1"#)
        .bind(user_id)
        .execute(&pool)
        .await?;

    // 2. Blocked project must be refused with ?error=not-a-member.
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let (st_p, ck_p) = mint_mm(mm_user_id_1).await?;
    let resp_p = send(
        &router,
        Method::GET,
        &format!("/api/mattermost/auth/user?state={st_p}"),
        &[("cookie", ck_p.as_str())],
        None,
    )
    .await?;
    assert!(
        resp_p
            .header("location")
            .unwrap_or("")
            .contains("error=not-a-member"),
        "blocked project must be refused: {:?}",
        resp_p.header("location")
    );
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = false WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    // 3. Existing API-created WorkspaceUserAuthToken (`createdByUserId IS NOT NULL`) must NEVER
    //    be overwritten by the sign-in callback; sign-in creates & updates its own `createdByUserId IS NULL` row.
    let api_row_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken" (
               "_id", "projectId", "userId", "createdByUserId", "workspaceType",
               "workspaceUserId", "authToken", "miscData", "version", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $3, 'Mattermost', 'api-created-id', 'api-tok', '{}'::jsonb, 1, NOW(), NOW())"#,
    )
    .bind(api_row_id)
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let (st_1, ck_1) = mint_mm(mm_user_id_1).await?;
    let ok_1 = send(
        &router,
        Method::GET,
        &format!("/api/mattermost/auth/user?state={st_1}"),
        &[("cookie", ck_1.as_str())],
        None,
    )
    .await?;
    assert_eq!(
        ok_1.header("location"),
        Some(
            format!(
                "https://oneuptime.com/dashboard/{project_id}/user-settings/mattermost-integration"
            )
            .as_str()
        )
    );
    // API-created row remained completely untouched!
    let api_ws_uid: String = sqlx::query_scalar(
        r#"SELECT "workspaceUserId" FROM "WorkspaceUserAuthToken" WHERE "_id" = $1"#,
    )
    .bind(api_row_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(api_ws_uid, "api-created-id");

    // Second sign-in updates the `createdByUserId IS NULL` row in-place rather than duplicating.
    let (st_2, ck_2) = mint_mm(mm_user_id_2).await?;
    let ok_2 = send(
        &router,
        Method::GET,
        &format!("/api/mattermost/auth/user?state={st_2}"),
        &[("cookie", ck_2.as_str())],
        None,
    )
    .await?;
    assert!(!ok_2.header("location").unwrap_or("").contains("error="));

    let sign_in_rows: Vec<String> = sqlx::query_scalar(
        r#"SELECT "workspaceUserId" FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "userId" = $2 AND "workspaceType" = 'Mattermost'
             AND "createdByUserId" IS NULL AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(sign_in_rows, vec![mm_user_id_2.to_string()]);

    Ok(())
}

#[tokio::test]
async fn video_call_oauth_token_store_serializes_zoom_refresh_with_valkey_and_preserves_http_status_errors(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey_url = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(u) if !u.trim().is_empty() => u,
        _ => {
            if ou_testkit::services_required() {
                return Err("OU_TEST_VALKEY_URL is not set and OU_TEST_REQUIRE_SERVICES=1".into());
            }
            return Ok(());
        }
    };
    let valkey = ValkeyCacheBackend::connect(&valkey_url).await?;
    let valkey_sem = Semaphore::from_backend(Some(&valkey));

    let refresh_state = Arc::new(parking_lot::Mutex::new((
        HashSet::<String>::new(),
        0usize,
        0usize,
    )));
    let st_clone = Arc::clone(&refresh_state);
    let mock_app = Router::new().route(
        "/zoom/oauth/token",
        post(move |body: String| {
            let st_clone = Arc::clone(&st_clone);
            async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let params: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
                    .into_owned()
                    .collect();
                let rt = params.get("refresh_token").cloned().unwrap_or_default();
                if rt == "revoked-rt" {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": "invalid_grant", "reason": "Token revoked" })),
                    );
                }
                let mut guard = st_clone.lock();
                guard.1 += 1;
                if guard.0.contains(&rt) {
                    guard.2 += 1;
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": "invalid_grant", "reason": "Reused token" })),
                    );
                }
                guard.0.insert(rt);
                (
                    StatusCode::OK,
                    Json(json!({
                        "access_token": "zoom-rotated-at",
                        "refresh_token": "zoom-rotated-rt",
                        "expires_in": 3600,
                    })),
                )
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mock_base = format!("http://{}", listener.local_addr()?);
    let mock_task = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let enc_secret = "platform-16127-secret";
    let project_id = Uuid::new_v4();
    let conn_id = Uuid::new_v4();
    let revoked_conn_id = Uuid::new_v4();
    let acct_id = format!("zoom-plat-{}", Uuid::new_v4().simple());
    let now = Utc::now();
    let expired_at = (now - ChronoDuration::hours(2)).to_rfc3339();
    let stale_at = (now - ChronoDuration::days(10)).to_rfc3339();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let initial_enc = ou_crypto::encrypt(
        &json!({
            "accessToken": "zoom-old-at",
            "refreshToken": "zoom-single-use-rt",
            "accessTokenExpiresAt": expired_at,
            "tokensRefreshedAt": stale_at,
        })
        .to_string(),
        enc_secret,
    );
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection"
           ("_id", "version", "projectId", "name", "provider", "authMethod",
            "connectedAccount", "connectedAccountId", "secrets", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Zoom Plat', 'Zoom', 'OAuth', 'plat@acme.test', $3, $4, NOW(), NOW())"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .bind(&acct_id)
    .bind(&initial_enc)
    .execute(&pool)
    .await?;

    let revoked_enc = ou_crypto::encrypt(
        &json!({
            "accessToken": "zoom-revoked-at",
            "refreshToken": "revoked-rt",
            "accessTokenExpiresAt": expired_at,
            "tokensRefreshedAt": now.to_rfc3339(),
        })
        .to_string(),
        enc_secret,
    );
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection"
           ("_id", "version", "projectId", "name", "provider", "authMethod",
            "connectedAccount", "connectedAccountId", "secrets", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Zoom Revoked', 'Zoom', 'OAuth', 'rev@acme.test', $3, $4, NOW(), NOW())"#,
    )
    .bind(revoked_conn_id)
    .bind(project_id)
    .bind(format!("zoom-rev-{}", Uuid::new_v4().simple()))
    .bind(&revoked_enc)
    .execute(&pool)
    .await?;

    let oauth_cfg = VideoCallOAuthConfig {
        zoom: Some(VideoCallAppCredentials {
            client_id: "zoom-cid".to_string(),
            client_secret: "zoom-csec".to_string(),
            tenant_id: None,
        }),
        zoom_token_url: format!("{mock_base}/zoom/oauth/token"),
        zoom_api_base_url: format!("{mock_base}/zoom/v2"),
        ssrf_policy: SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        },
        ..VideoCallOAuthConfig::default()
    };

    let store_a = VideoCallOAuthTokenStore::new(
        LiveVideoCallOAuthProvider::new(oauth_cfg.clone()),
        enc_secret,
        None,
    )
    .with_locks(valkey_sem.clone())
    .with_write_retry_base_delay(Duration::from_millis(5));
    let store_b =
        VideoCallOAuthTokenStore::new(LiveVideoCallOAuthProvider::new(oauth_cfg), enc_secret, None)
            .with_locks(valkey_sem)
            .with_write_retry_base_delay(Duration::from_millis(5));

    // Race get_access_token against keep_sign_ins_alive across two store instances.
    let (tok_res, keep_res) = tokio::join!(
        store_a.get_access_token(&pool, conn_id, Some(project_id), now),
        store_b.keep_sign_ins_alive(&pool, 7, now),
    );
    let tok = tok_res?;
    let _kept = keep_res?;
    assert_eq!(tok.access_token, "zoom-rotated-at");
    {
        let guard = refresh_state.lock();
        assert_eq!(guard.1, 1, "expected exactly 1 Zoom token refresh");
        assert_eq!(
            guard.2, 0,
            "expected zero duplicate Zoom refresh-token spends"
        );
    }

    // Revoked OAuth refresh returns `"OAuth provider returned HTTP 400"` for call_transcripts parity.
    let Err(refused_err) = store_a
        .get_access_token(&pool, revoked_conn_id, Some(project_id), now)
        .await
    else {
        return Err("expected revoked Zoom refresh token to fail".into());
    };
    assert!(
        refused_err.ends_with("returned HTTP 400"),
        "expected call_transcripts-compatible HTTP 400 error suffix, got: {refused_err}"
    );

    mock_task.abort();
    Ok(())
}
