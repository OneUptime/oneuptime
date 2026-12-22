use super::super::*;
use super::matrix::{extract_matrix_hs_token, verify_matrix_hs_token};
use super::mattermost::encode_path_segment;
use super::*;
use crate::teams_connect::TeamsConnectApp;
use crate::video_call_oauth::{self, LiveVideoCallOAuthProvider, VideoCallOAuthConfig};
use crate::{build_router, PlatformAuth};
use axum::body::Body;
use axum::http::Request;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::routing::{get, post, put};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_crypto::encrypt as encrypt_secret;
use ou_db_pg::{PlanType, UserPermission, UserTenantAccessPermission};
use ou_http_kit::ssrf::AllowlistEntry;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct EnvVarGuard {
    key: &'static str,
    prev: Option<String>,
}

impl EnvVarGuard {
    fn set(key: &'static str, value: &str) -> Self {
        let prev = std::env::var(key).ok();
        std::env::set_var(key, value);
        Self { key, prev }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        if let Some(ref prev) = self.prev {
            std::env::set_var(self.key, prev);
        } else {
            std::env::remove_var(self.key);
        }
    }
}

async fn call_route(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> TestResult<(StatusCode, HeaderMap, Value)> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let body_bytes = match body {
        Some(v) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(builder.body(body_bytes)?).await?;
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let json_val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, resp_headers, json_val))
}

#[test]
fn origin_decrypt_parse_and_mattermost_connection_helpers_work() {
    let mut st = PlatformDomainState::in_memory();
    st.config.http_protocol = "http://".into();
    st.config.host = "example.test/".into();
    assert_eq!(platform_origin(&st), "http://example.test");
    st.config.http_protocol = String::new();
    st.config.host = String::new();
    assert_eq!(platform_origin(&st), "https://localhost");

    let enc = encrypt_secret("my-tok", &st.config.encryption_secret);
    assert_eq!(decrypt_platform_secret(&st, &enc), "my-tok");
    assert_eq!(decrypt_platform_secret(&st, "plain-tok"), "plain-tok");
    assert_eq!(parse_json_body(&Bytes::from_static(b"not-json")), json!({}));

    // Mattermost connection parsing: JSON secret, raw token + miscData, and empty fallback
    let mm_json = encrypt_secret(
        &json!({
            "accessToken": "mm-tok",
            "serverUrl": "https://mm.test/",
            "teamId": "team-1",
            "botUserId": "bot-1"
        })
        .to_string(),
        &st.config.encryption_secret,
    );
    assert_eq!(
        parse_mattermost_connection(&st, &mm_json, &json!({})),
        Some((
            "https://mm.test".into(),
            "mm-tok".into(),
            "team-1".into(),
            "bot-1".into()
        ))
    );
    assert_eq!(
        parse_mattermost_connection(
            &st,
            "raw-tok",
            &json!({"serverUrl": "https://mm2.test/", "teamId": "t2", "botUserId": "b2"})
        ),
        Some((
            "https://mm2.test".into(),
            "raw-tok".into(),
            "t2".into(),
            "b2".into()
        ))
    );
    assert_eq!(parse_mattermost_connection(&st, "", &json!({})), None);

    // Path segment encoding and Matrix Appservice hs_token helpers (#16394 / R2-T3-13).
    assert_eq!(
        encode_path_segment("team/../../admin?x=1#frag"),
        "team%2F%2E%2E%2F%2E%2E%2Fadmin%3Fx%3D1%23frag"
    );
    assert_eq!(
        encode_path_segment("alice+ops@acme.test"),
        "alice%2Bops%40acme%2Etest"
    );

    let mut hdrs = HeaderMap::new();
    hdrs.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("bearer my-hs-token"),
    );
    assert_eq!(
        extract_matrix_hs_token(&hdrs, &HashMap::new()).as_deref(),
        Some("my-hs-token")
    );
    let q = HashMap::from([("access_token".to_string(), "query-hs-token".to_string())]);
    assert_eq!(
        extract_matrix_hs_token(&HeaderMap::new(), &q).as_deref(),
        Some("query-hs-token")
    );
    assert_eq!(
        verify_matrix_hs_token(Some("tok"), None),
        Err((
            StatusCode::FORBIDDEN,
            "M_FORBIDDEN",
            "Matrix Appservice commands are not enabled for this project.",
        ))
    );
    assert_eq!(
        verify_matrix_hs_token(None, Some("tok")),
        Err((
            StatusCode::UNAUTHORIZED,
            "M_MISSING_TOKEN",
            "Missing Appservice hs_token.",
        ))
    );
    assert_eq!(
        verify_matrix_hs_token(Some("wrong"), Some("tok")),
        Err((
            StatusCode::FORBIDDEN,
            "M_FORBIDDEN",
            "Invalid Appservice hs_token.",
        ))
    );
    assert_eq!(verify_matrix_hs_token(Some("tok"), Some("tok")), Ok(()));
}

#[tokio::test]
async fn live_pg_workspace_routes_cover_slack_teams_matrix_mattermost_and_video_calls() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let _allow_priv = EnvVarGuard::set("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true");
    let _allow_list = EnvVarGuard::set("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1");

    let matrix_dms: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let matrix_dms_hook = Arc::clone(&matrix_dms);
    let mattermost_posts: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let mattermost_posts_hook = Arc::clone(&mattermost_posts);

    // Mock upstream HTTP server emulating Matrix, Mattermost, Microsoft Teams Graph/Bot, and Zoom APIs.
    let mock_app = Router::new()
        .route(
            "/_matrix/client/v3/account/whoami",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth.contains("good-matrix") {
                    (
                        StatusCode::OK,
                        Json(json!({ "user_id": "@bot:matrix.test" })),
                    )
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": "bad token" })),
                    )
                }
            }),
        )
        .route(
            "/_matrix/client/v3/profile/{user_id}/displayname",
            get(|| async { Json(json!({ "displayname": "Alice Matrix" })) }),
        )
        .route(
            "/_matrix/client/v3/createRoom",
            post(|| async { Json(json!({ "room_id": "!dm-room:matrix.test" })) }),
        )
        .route(
            "/_matrix/client/v3/rooms/{room_id}/send/m.room.message/{txn_id}",
            put(move |Json(body): Json<Value>| {
                let sink = Arc::clone(&matrix_dms_hook);
                async move {
                    if let Some(msg) = body.get("body").and_then(Value::as_str) {
                        sink.lock().push(msg.to_owned());
                    }
                    Json(json!({ "event_id": "$evt-1" }))
                }
            }),
        )
        .route(
            "/api/v4/users/me",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth.contains("good-mm") {
                    (StatusCode::OK, Json(json!({ "id": "mm-bot-1" })))
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "message": "denied" })),
                    )
                }
            }),
        )
        .route(
            "/api/v4/users/me/teams",
            get(|| async {
                Json(json!([
                    { "id": "mm-team-1", "display_name": "Ops Team" },
                    { "id": "mm-team-2", "name": "eng" }
                ]))
            }),
        )
        .route(
            "/api/v4/teams/{team_id}/channels",
            get(|| async {
                Json(json!([
                    { "id": "mm-ch-1", "display_name": "Alerts" }
                ]))
            }),
        )
        .route(
            "/api/v4/channels/direct",
            post(|| async { Json(json!({ "id": "mm-dm-chan-1" })) }),
        )
        .route(
            "/api/v4/posts",
            post(move |Json(body): Json<Value>| {
                let sink = Arc::clone(&mattermost_posts_hook);
                async move {
                    sink.lock().push(body);
                    Json(json!({ "id": "post-123" }))
                }
            }),
        )
        .route(
            "/api/v4/users/{user_id}",
            get(|Path(uid): Path<String>| async move {
                Json(json!({
                    "id": uid,
                    "username": "alice",
                    "is_bot": false
                }))
            }),
        )
        .route(
            "/api/v4/users/username/{username}",
            get(|Path(uname): Path<String>| async move {
                Json(json!({
                    "id": "abcdefghijklmnopqrstuvwxyz",
                    "username": uname,
                    "is_bot": false
                }))
            }),
        )
        .route(
            "/api/v4/users/email/{email}",
            get(|| async {
                Json(json!({
                    "id": "abcdefghijklmnopqrstuvwxyz",
                    "username": "alice",
                    "email": "alice@acme.test",
                    "is_bot": false
                }))
            }),
        )
        .route(
            "/{tenant}/oauth2/v2.0/token",
            post(|| async { Json(json!({ "access_token": "ms-token-1", "expires_in": 3600 })) }),
        )
        .route(
            "/v1.0/teams/{team_id}/channels",
            get(|| async {
                Json(json!({ "value": [{ "id": "19:chan1", "displayName": "General" }] }))
            }),
        )
        .route(
            "/v3/conversations/{conv_id}/activities",
            post(|| async { Json(json!({ "id": "act-99" })) }),
        )
        .route(
            "/v2/users/me",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth.contains("zoom-ok") {
                    (StatusCode::OK, Json(json!({ "id": "z1" })))
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "message": "expired" })),
                    )
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mock_addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });
    let mock_base = format!("http://{mock_addr}");

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Ws Routes Co', $2)"#,
    )
    .bind(project_id)
    .bind(format!("wsr-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified")
           VALUES ($1, 1, 'alice@acme.test', $2, TRUE)"#,
    )
    .bind(user_id)
    .bind(format!("alice-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Owners', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("owners-{}", team_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::default());
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let bearer_tok = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let auth_val = format!("Bearer {bearer_tok}");
    let proj_str = project_id.to_string();
    let owner_hdrs = [
        ("authorization", auth_val.as_str()),
        ("tenantid", proj_str.as_str()),
    ];

    let loopback_policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".into())],
        ..SsrfPolicy::default()
    };
    let teams_app = TeamsConnectApp {
        client_id: Some("teams-cid".into()),
        client_secret: Some("teams-csec".into()),
        sign_in_origin: mock_base.clone(),
        graph_origin: mock_base.clone(),
        ssrf_policy: loopback_policy.clone(),
        ..TeamsConnectApp::default()
    };
    let video_oauth = LiveVideoCallOAuthProvider::new(VideoCallOAuthConfig {
        zoom: Some(video_call_oauth::VideoCallAppCredentials {
            client_id: "zoom-cid".into(),
            client_secret: "zoom-csec".into(),
            tenant_id: None,
        }),
        zoom_api_base_url: format!("{mock_base}/v2"),
        microsoft_graph_origin: mock_base.clone(),
        ssrf_policy: loopback_policy.clone(),
        ..VideoCallOAuthConfig::default()
    });

    let base_pg = PlatformDomainState::in_memory();
    let pg_store = crate::pg_store::PgPlatformStore::new(pool.clone(), &base_pg.config);
    let pg_state = Arc::new(PlatformDomainState {
        store: Arc::new(pg_store),
        teams_connect: teams_app,
        oauth_provider: Arc::new(video_oauth),
        ..base_pg
    });
    let auth_resolver: Arc<dyn AuthResolver> = Arc::clone(&resolver) as Arc<dyn AuthResolver>;
    let app = build_router(
        Arc::clone(&pg_state),
        PlatformAuth::new(Arc::clone(&auth_resolver)),
    );
    let no_pg_app = build_router(
        Arc::new(PlatformDomainState::in_memory()),
        PlatformAuth::new(auth_resolver),
    );

    // 1. Slack routes: manifest, install/sign-in/channels/workspaces/default/cache/test (guard & handler pass-through)
    let (st, _, _) = call_route(&app, Method::GET, "/api/slack/app-manifest", &[], None).await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = call_route(&app, Method::GET, "/api/slack/install-url", &[], None).await?;
    assert!(st.is_client_error());
    let (st, _, _) = call_route(&app, Method::GET, "/api/slack/sign-in-url", &[], None).await?;
    assert!(st.is_client_error());
    let (st, _, _) = call_route(
        &app,
        Method::GET,
        "/api/slack/workspaces?refresh=true",
        &owner_hdrs,
        None,
    )
    .await?;
    assert!(st.is_success() || st.is_client_error());
    let (st, _, _) = call_route(
        &app,
        Method::PUT,
        "/api/slack/default-workspace",
        &owner_hdrs,
        Some(json!({})),
    )
    .await?;
    assert!(st.is_client_error());
    let (st, _, _) =
        call_route(&app, Method::GET, "/api/slack/channels", &owner_hdrs, None).await?;
    assert!(st.is_success() || st.is_client_error());
    let (st, _, _) = call_route(
        &app,
        Method::GET,
        "/api/slack/get-all-channels",
        &owner_hdrs,
        None,
    )
    .await?;
    assert!(st.is_success() || st.is_client_error());
    let (st, _, _) = call_route(
        &app,
        Method::PUT,
        "/api/slack/channel-cache",
        &owner_hdrs,
        Some(json!({"channels": []})),
    )
    .await?;
    assert!(st.is_success() || st.is_client_error());
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/slack/channels/test",
        &owner_hdrs,
        Some(json!({})),
    )
    .await?;
    assert!(st.is_client_error());

    // 2. Microsoft Teams routes: connector-config, list_channels (missing teamId, not connected, connected!), chats, test_channel
    let (st, _, _) = call_route(
        &app,
        Method::GET,
        "/api/microsoft-teams/connector-config",
        &[],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = call_route(
        &app,
        Method::GET,
        "/api/microsoft-teams/channels",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, j) = call_route(
        &no_pg_app,
        Method::GET,
        "/api/microsoft-teams/channels?teamId=t1",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(j["channels"], json!([]));
    let (st, _, _) = call_route(
        &app,
        Method::GET,
        "/api/microsoft-teams/channels?teamId=t1",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, j) = call_route(
        &no_pg_app,
        Method::GET,
        "/api/microsoft-teams/chats",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(j["chats"], json!([]));
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/microsoft-teams/channels/test",
        &owner_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = call_route(
        &no_pg_app,
        Method::POST,
        "/api/microsoft-teams/channels/test",
        &owner_hdrs,
        Some(json!({"channelId": "c1"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Seed Teams token -> list channels, list chats, send proactive test card succeed!
    let _tid = upsert_workspace_project_token(
        &pool,
        project_id,
        "MicrosoftTeams",
        "tenant-1",
        "tok",
        &json!({ "serviceUrl": mock_base, "availableChats": [{ "id": "chat-1" }] }),
    )
    .await?;
    // Update same token (covers existing UPDATE branch of upsert_workspace_project_token!)
    let _tid2 = upsert_workspace_project_token(
        &pool,
        project_id,
        "MicrosoftTeams",
        "tenant-1",
        "tok2",
        &json!({ "serviceUrl": mock_base, "availableChats": [{ "id": "chat-1" }] }),
    )
    .await?;
    let (st, _, j) = call_route(
        &app,
        Method::GET,
        "/api/microsoft-teams/channels?teamId=t1",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["channels"][0]["id"], json!("19:chan1"));
    let (st, _, j) = call_route(
        &app,
        Method::GET,
        "/api/microsoft-teams/chats",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(j["chats"][0]["id"], json!("chat-1"));
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/microsoft-teams/channels/test",
        &owner_hdrs,
        Some(json!({"channelId": "19:chan1"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["activityId"], json!("act-99"));

    // 3. Matrix routes: test (missing fields, 401, 200), connect (missing fields, 401, 200), sign-in-link, auth/user, appservice
    for bad in [json!({}), json!({"homeserverUrl": mock_base})] {
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/matrix/test",
            &owner_hdrs,
            Some(bad.clone()),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _, _) = call_route(
            &app,
            Method::POST,
            "/api/matrix/connect",
            &owner_hdrs,
            Some(bad),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/matrix/test",
        &owner_hdrs,
        Some(json!({"homeserverUrl": mock_base, "accessToken": "bad"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/matrix/test",
        &owner_hdrs,
        Some(json!({"homeserverUrl": mock_base, "accessToken": "good-matrix"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["userId"], json!("@bot:matrix.test"));
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/matrix/connect",
        &owner_hdrs,
        Some(json!({"homeserverUrl": mock_base, "accessToken": "good-matrix"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["connected"], json!(true));
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/matrix/sign-in-link",
        &owner_hdrs,
        Some(json!({"matrixUserId": "invalid"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, rh, j) = call_route(
        &app,
        Method::POST,
        "/api/matrix/sign-in-link",
        &owner_hdrs,
        Some(json!({"matrixUserId": "@alice:matrix.test"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert!(
        j.get("signInUrl").is_none(),
        "Matrix sign-in link must never be returned in HTTP response: {j}"
    );
    assert_eq!(j["matrixUserId"], json!("@alice:matrix.test"));
    assert_eq!(j["displayName"], json!("Alice Matrix"));
    let dm_text = matrix_dms
        .lock()
        .last()
        .cloned()
        .ok_or("expected Matrix DM containing verification link")?;
    let state_param = dm_text
        .split("/api/matrix/auth/user?state=")
        .nth(1)
        .and_then(|tail| tail.split_whitespace().next())
        .map(str::to_owned)
        .ok_or("state param in Matrix DM")?;
    let cookie_hdr = rh
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .unwrap_or("")
        .to_string();
    // Invalid state -> redirect with error; valid state + cookie -> saves person link and redirects!
    let (st, _, _) = call_route(
        &app,
        Method::GET,
        "/api/matrix/auth/user?state=nope",
        &[],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::FOUND);
    let (st, cb_hdrs, _) = call_route(
        &app,
        Method::GET,
        &format!("/api/matrix/auth/user?state={state_param}"),
        &[("cookie", cookie_hdr.as_str())],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::FOUND);
    let loc = cb_hdrs
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(!loc.contains("error="), "unexpected error redirect: {loc}");
    // Appservice transaction fails closed with 403 M_FORBIDDEN when appserviceHsToken is unset.
    let (st, _, j) = call_route(
        &app,
        Method::PUT,
        &format!("/api/matrix/appservice/{project_id}/transactions/t-no-hs"),
        &[],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN, "{j}");
    assert_eq!(j["errcode"], json!("M_FORBIDDEN"));

    // Reconnect Matrix with appserviceHsToken -> enforces constant-time hs_token auth & txn dedup.
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/matrix/connect",
        &owner_hdrs,
        Some(json!({
            "homeserverUrl": mock_base,
            "accessToken": "good-matrix",
            "appserviceHsToken": "hs-secret-token-123"
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    let (st, _, j) = call_route(
        &app,
        Method::PUT,
        &format!("/api/matrix/appservice/{project_id}/transactions/t1"),
        &[],
        Some(json!({"events": []})),
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{j}");
    assert_eq!(j["errcode"], json!("M_MISSING_TOKEN"));
    let (st, _, j) = call_route(
        &app,
        Method::PUT,
        &format!("/api/matrix/appservice/{project_id}/transactions/t1"),
        &[("authorization", "Bearer wrong-hs-token")],
        Some(json!({"events": []})),
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN, "{j}");
    assert_eq!(j["errcode"], json!("M_FORBIDDEN"));
    let (st, _, j) = call_route(
        &app,
        Method::PUT,
        &format!("/api/matrix/appservice/{project_id}/transactions/t1"),
        &[("authorization", "Bearer hs-secret-token-123")],
        Some(json!({
            "events": [
                { "room_id": "!ops:matrix.test", "sender": "@alice:matrix.test", "type": "m.room.message" },
                { "room_id": "!ops:matrix.test", "sender": "@bot:matrix.test", "type": "m.room.message" }
            ]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(
        j,
        json!({"processed": 1, "executed": 0, "duplicate": false})
    );
    // Replay of the same txnId with ?access_token= reports duplicate: true.
    let (st, _, j) = call_route(
        &app,
        Method::PUT,
        &format!(
            "/api/matrix/appservice/{project_id}/transactions/t1?access_token=hs-secret-token-123"
        ),
        &[],
        Some(json!({"events": []})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j, json!({"processed": 0, "executed": 0, "duplicate": true}));

    // 4. Mattermost routes: list_teams, connect, connected_teams, set_default_team, list_channels, test_channel, account_suggestion, sign_in_link, interactive, dialog
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/teams",
        &owner_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/teams",
        &owner_hdrs,
        Some(json!({"serverUrl": mock_base, "accessToken": "bad"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/teams",
        &owner_hdrs,
        Some(json!({"serverUrl": mock_base, "accessToken": "good-mm"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["teams"].as_array().map(Vec::len), Some(2));
    // Before connect -> list_channels / test_channel / sign_in_link return 400
    let (st, _, _) = call_route(
        &app,
        Method::GET,
        "/api/mattermost/channels",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/channels/test",
        &owner_hdrs,
        Some(json!({"channelId": "mm-ch-1"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/sign-in-link",
        &owner_hdrs,
        Some(json!({"mattermostUserId": "abcdefghijklmnopqrstuvwxyz"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Connect Mattermost -> all connected routes succeed!
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/connect",
        &owner_hdrs,
        Some(json!({"serverUrl": mock_base, "accessToken": "good-mm", "teamId": "mm-team-1", "teamName": "Ops Team"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    let (st, _, j) = call_route(
        &app,
        Method::GET,
        "/api/mattermost/connected-teams",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(j["teams"][0]["teamId"], json!("mm-team-1"));
    let (st, _, _) = call_route(
        &app,
        Method::PUT,
        "/api/mattermost/default-team",
        &owner_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, j) = call_route(
        &app,
        Method::PUT,
        "/api/mattermost/default-team",
        &owner_hdrs,
        Some(json!({"teamId": "mm-team-1"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(j["success"], json!(true));
    let (st, _, j) = call_route(
        &app,
        Method::GET,
        "/api/mattermost/channels",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["channels"][0]["id"], json!("mm-ch-1"));
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/channels/test",
        &owner_hdrs,
        Some(json!({"channelId": "mm-ch-1"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["postId"], json!("post-123"));
    let (st, _, j) = call_route(
        &app,
        Method::GET,
        "/api/mattermost/account-suggestion",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["suggestion"]["username"], json!("alice"));
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/sign-in-link",
        &owner_hdrs,
        Some(json!({"mattermostUserId": "short"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/sign-in-link",
        &owner_hdrs,
        Some(json!({"mattermostUserId": "abcdefghijklmnopqrstuvwxyz", "username": "alice"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert!(
        j.get("signInUrl").is_none(),
        "Mattermost sign-in link must never be returned in HTTP response: {j}"
    );
    assert_eq!(j["username"], json!("alice"));
    let mm_dm = mattermost_posts
        .lock()
        .last()
        .cloned()
        .ok_or("expected Mattermost DM post")?;
    assert_eq!(mm_dm["channel_id"], json!("mm-dm-chan-1"));
    assert!(mm_dm["message"]
        .as_str()
        .is_some_and(|s| s.contains("/api/mattermost/auth/user?state=")));
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/interactive",
        &[],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/dialog",
        &[],
        Some(json!({"cancelled": true})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(j, json!({}));
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/dialog",
        &[],
        Some(json!({"cancelled": false})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 5. VideoCallConnectionAPI: /test (missing id, missing row, Zoom ok & 401) & /zoom-transcript-reconnect
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/video-call-connection/test",
        &owner_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/video-call-connection/test",
        &owner_hdrs,
        Some(json!({"videoCallConnectionId": Uuid::new_v4().to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let future_exp = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    let ok_zoom_id = Uuid::new_v4();
    let bad_zoom_id = Uuid::new_v4();
    let ok_secrets = encrypt_secret(
        &json!({
            "accessToken": "zoom-ok-tok",
            "refreshToken": "r1",
            "accessTokenExpiresAt": future_exp,
            "scope": "meeting:write"
        })
        .to_string(),
        &pg_state.config.encryption_secret,
    );
    let bad_secrets = encrypt_secret(
        &json!({
            "accessToken": "zoom-bad-tok",
            "refreshToken": "r2",
            "accessTokenExpiresAt": future_exp,
            "scope": "meeting:write cloud_recording:read:list_user_recordings"
        })
        .to_string(),
        &pg_state.config.encryption_secret,
    );
    for (cid, name, sec) in [
        (ok_zoom_id, "Zoom Missing Scope", ok_secrets),
        (bad_zoom_id, "Zoom Has Scope", bad_secrets),
    ] {
        sqlx::query(
            r#"INSERT INTO "VideoCallConnection"
                 ("_id", "version", "projectId", "name", "provider", "authMethod", "connectedAccount", "secrets")
               VALUES ($1, 1, $2, $3, 'Zoom', 'OAuth', 'ops@acme.test', $4)"#,
        )
        .bind(cid)
        .bind(project_id)
        .bind(name)
        .bind(sec)
        .execute(&pool)
        .await?;
    }
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/video-call-connection/test",
        &owner_hdrs,
        Some(json!({"videoCallConnectionId": ok_zoom_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["ok"], json!(true));
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/video-call-connection/test",
        &owner_hdrs,
        Some(json!({"videoCallConnectionId": bad_zoom_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _, j) = call_route(
        &app,
        Method::GET,
        "/api/video-call-connection/zoom-transcript-reconnect",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    let conns = j["connections"].as_array().ok_or("connections")?;
    assert_eq!(conns.len(), 1);
    assert_eq!(conns[0]["connectionId"], json!(ok_zoom_id.to_string()));
    Ok(())
}
