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
use ou_notifications::workspace_bot_posts::{
    sign_mattermost_action_context, MattermostAction, MattermostSignedActions,
};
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
    let mattermost_dialogs: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let mattermost_dialogs_hook = Arc::clone(&mattermost_dialogs);
    let single_mm_team: Arc<Mutex<bool>> = Arc::new(Mutex::new(false));
    let single_mm_team_hook = Arc::clone(&single_mm_team);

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
            "/_matrix/client/v3/joined_rooms",
            get(|| async {
                Json(json!({
                    "joined_rooms": ["!ops:matrix.test", "!war:matrix.test"]
                }))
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
                    (
                        StatusCode::OK,
                        Json(json!({
                            "id": "mm-bot-1",
                            "username": "oneuptime-bot",
                            "first_name": "OneUptime",
                            "last_name": "Bot",
                            "is_bot": true
                        })),
                    )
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
            get(move || {
                let single = Arc::clone(&single_mm_team_hook);
                async move {
                    if *single.lock() {
                        Json(json!([
                            { "id": "mmteam00000000000000000001", "name": "ops", "display_name": "Ops Team" }
                        ]))
                    } else {
                        Json(json!([
                            { "id": "mmteam00000000000000000001", "name": "ops", "display_name": "Ops Team" },
                            { "id": "mmteam00000000000000000002", "name": "eng", "display_name": "Engineering" }
                        ]))
                    }
                }
            }),
        )
        .route(
            "/api/v4/teams/{team_id}/channels",
            get(|Path(tid): Path<String>| async move {
                if tid == "mmteam00000000000000000002" {
                    Json(json!([
                        { "id": "mm-ch-eng", "name": "eng-alerts", "display_name": "Eng Alerts", "type": "O" }
                    ]))
                } else {
                    Json(json!([
                        { "id": "mm-ch-1", "name": "alerts", "display_name": "Alerts", "type": "O" }
                    ]))
                }
            }),
        )
        .route(
            "/api/v4/users/me/teams/{team_id}/channels",
            get(|Path(tid): Path<String>| async move {
                if tid == "mmteam00000000000000000001" {
                    Json(json!([
                        { "id": "mm-ch-priv", "name": "war-room", "display_name": "War Room", "type": "P" }
                    ]))
                } else {
                    Json(json!([]))
                }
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
            "/api/v4/actions/dialogs/open",
            post(move |Json(body): Json<Value>| {
                let sink = Arc::clone(&mattermost_dialogs_hook);
                async move {
                    sink.lock().push(body);
                    Json(json!({ "status": "OK" }))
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
            "/v1.0/groups",
            get(|| async {
                Json(json!({ "value": [{ "id": "t1", "displayName": "Ops Team" }] }))
            }),
        )
        .route(
            "/v1.0/teams/{team_id}/channels",
            get(|Path(tid): Path<String>| async move {
                if tid == "t1" {
                    Json(json!({ "value": [{ "id": "19:chan1", "displayName": "General" }] }))
                } else {
                    Json(json!({ "value": [] }))
                }
            }),
        )
        .route(
            "/v1.0/chats/{chat_id}",
            get(|Path(cid): Path<String>| async move {
                match cid.as_str() {
                    "chat-1" => (
                        StatusCode::OK,
                        Json(json!({ "id": "chat-1", "topic": "Refreshed War Room", "chatType": "group" })),
                    ),
                    "chat-denied" => (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "error": { "code": "Forbidden", "message": "Missing ChatSettings.Read.Chat" } })),
                    ),
                    _ => (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "error": { "code": "InternalServerError", "message": "boom" } })),
                    ),
                }
            }),
        )
        .route(
            "/v3/conversations/{conv_id}/activities",
            post(|| async { Json(json!({ "id": "act-99" })) }),
        )
        .route(
            "/oauth/token",
            post(|headers: HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth.starts_with("Basic ") {
                    (
                        StatusCode::OK,
                        Json(json!({ "access_token": "zoom-ok-s2s", "expires_in": 3600 })),
                    )
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": "invalid_client" })),
                    )
                }
            }),
        )
        .route(
            "/v2/users/{host}/meetings",
            post(|headers: HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth.contains("zoom-ok") {
                    (
                        StatusCode::CREATED,
                        Json(json!({
                            "id": 987654321,
                            "join_url": "https://zoom.us/j/987654321"
                        })),
                    )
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
        zoom_token_url: format!("{mock_base}/oauth/token"),
        zoom_api_base_url: format!("{mock_base}/v2"),
        microsoft_graph_origin: mock_base.clone(),
        ssrf_policy: loopback_policy.clone(),
        ..VideoCallOAuthConfig::default()
    });

    let base_pg = PlatformDomainState::in_memory();
    let pg_store = crate::pg_store::PgPlatformStore::new(pool.clone(), &base_pg.config);
    let auth_resolver: Arc<dyn AuthResolver> = Arc::clone(&resolver) as Arc<dyn AuthResolver>;
    let pg_state = Arc::new(PlatformDomainState {
        store: Arc::new(pg_store),
        teams_connect: teams_app,
        oauth_provider: Arc::new(video_oauth),
        auth_resolver: Some(Arc::clone(&auth_resolver)),
        ..base_pg
    });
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

    // Seed Teams token with object-keyed `availableChats` (matching Node `MicrosoftTeamsMiscData`)
    // plus permission-denied and failed group chats -> verify array serialization, Graph refresh,
    // and strict chat/channel ownership checks (#16568).
    let teams_misc = json!({
        "serviceUrl": mock_base,
        "installedTeams": {
            "t1": { "id": "t1", "graphTeamId": "t1", "name": "Ops Team" }
        },
        "availableChats": {
            "chat-1": { "id": "chat-1", "name": "Old Name", "chatType": "groupChat", "addedAt": "2026-01-01T00:00:00Z" },
            "chat-denied": { "id": "chat-denied", "name": "Beta Denied", "chatType": "groupChat", "addedAt": "2026-01-01T00:00:00Z" },
            "chat-err": { "id": "chat-err", "name": "Gamma Err", "chatType": "groupChat", "addedAt": "2026-01-01T00:00:00Z" }
        }
    });
    let _tid = upsert_workspace_project_token(
        &pool,
        project_id,
        "MicrosoftTeams",
        "tenant-1",
        "tok",
        &teams_misc,
    )
    .await?;
    // Update same token (covers existing UPDATE branch of upsert_workspace_project_token!)
    let _tid2 = upsert_workspace_project_token(
        &pool,
        project_id,
        "MicrosoftTeams",
        "tenant-1",
        "tok2",
        &teams_misc,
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
    assert_eq!(st, StatusCode::OK, "{j}");
    assert!(
        j["chats"].is_array(),
        "GET /microsoft-teams/chats must return an array, got: {j}"
    );
    assert_eq!(j["chats"].as_array().map(Vec::len), Some(3));
    // POST /microsoft-teams/chats/refresh refreshes Graph topics & reports denied/failed chats.
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/microsoft-teams/chats/refresh",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["chatNamePermissionDeniedCount"], json!(1));
    assert_eq!(j["chatNamePermissionDeniedChatIds"], json!(["chat-denied"]));
    assert_eq!(j["chatNameFailedCount"], json!(1));
    assert_eq!(j["chatNameFailedChatIds"], json!(["chat-err"]));
    assert!(j["chats"].as_array().is_some_and(|arr| arr
        .iter()
        .any(|c| c["id"] == "chat-1" && c["name"] == "Refreshed War Room")));
    // POST /microsoft-teams/chats/test accepts captured chat and rejects foreign chat.
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/microsoft-teams/chats/test",
        &owner_hdrs,
        Some(json!({"chatId": "chat-1"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["activityId"], json!("act-99"));
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/microsoft-teams/chats/test",
        &owner_hdrs,
        Some(json!({"chatId": "19:foreign-tenant-chat@thread.v2"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // POST /microsoft-teams/channels/test accepts owned channel and rejects foreign team/channel.
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/microsoft-teams/channels/test",
        &owner_hdrs,
        Some(json!({"teamId": "t1", "channelId": "19:chan1"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["activityId"], json!("act-99"));
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/microsoft-teams/channels/test",
        &owner_hdrs,
        Some(json!({"teamId": "t-foreign", "channelId": "19:chan1"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/microsoft-teams/channels/test",
        &owner_hdrs,
        Some(json!({"teamId": "t1", "channelId": "19:foreign-chan"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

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
    assert_eq!(j["botUserId"], json!("@bot:matrix.test"));
    assert_eq!(j["roomCount"], json!(2));
    assert_eq!(j["botDisplayName"], json!("Alice Matrix"));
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

    // Seed Incident states + Incident linked to Matrix room `!ops:matrix.test` for Appservice & Mattermost interactive tests (#16570).
    let inc_state_created = Uuid::new_v4();
    let inc_state_ack = Uuid::new_v4();
    let inc_state_resolved = Uuid::new_v4();
    let inc_severity = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission")
           VALUES ($1, 1, $2, $3, 'ProjectOwner')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .execute(&pool)
    .await?;
    for (sid, name, order, created, ack, resolved) in [
        (inc_state_created, "Investigating", 1, true, false, false),
        (inc_state_ack, "Acknowledged", 2, false, true, false),
        (inc_state_resolved, "Resolved", 3, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState"
                 ("_id", "version", "projectId", "name", "slug", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "color")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, '#ff0000')"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("{name}-{}", sid.simple()))
        .bind(order)
        .bind(created)
        .bind(ack)
        .bind(resolved)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'Critical', $3, 1, '#ff0000')"#,
    )
    .bind(inc_severity)
    .bind(project_id)
    .bind(format!("crit-{}", inc_severity.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident"
             ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "postUpdatesToWorkspaceChannels")
           VALUES ($1, 1, $2, 'API Latency Spike', $3, $4, $5, $6)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(inc_state_created)
    .bind(inc_severity)
    .bind(json!([{ "id": "!ops:matrix.test", "name": "ops", "workspaceType": "Matrix" }]))
    .execute(&pool)
    .await?;

    // Matrix Appservice executes real `!ack`, `!note`, `✅` reaction, and `!help` commands (#16570).
    let (st, _, j) = call_route(
        &app,
        Method::PUT,
        &format!("/api/matrix/appservice/{project_id}/transactions/t-cmds"),
        &[("authorization", "Bearer hs-secret-token-123")],
        Some(json!({
            "events": [
                {
                    "room_id": "!ops:matrix.test",
                    "sender": "@alice:matrix.test",
                    "type": "m.room.message",
                    "content": { "msgtype": "m.text", "body": "!ack" }
                },
                {
                    "room_id": "!ops:matrix.test",
                    "sender": "@alice:matrix.test",
                    "type": "m.room.message",
                    "content": { "msgtype": "m.text", "body": "!note Investigating DB lock" }
                },
                {
                    "room_id": "!ops:matrix.test",
                    "sender": "@alice:matrix.test",
                    "type": "m.reaction",
                    "content": { "m.relates_to": { "key": "✅" } }
                },
                {
                    "room_id": "!ops:matrix.test",
                    "sender": "@alice:matrix.test",
                    "type": "m.room.message",
                    "content": { "msgtype": "m.text", "body": "!help" }
                }
            ]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(
        j,
        json!({"processed": 4, "executed": 4, "duplicate": false})
    );
    let timeline_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentStateTimeline" WHERE "incidentId" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        timeline_count, 2,
        "Matrix !ack and ✅ should create 2 IncidentStateTimeline rows"
    );
    let note_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentInternalNote" WHERE "incidentId" = $1 AND "note" = 'Investigating DB lock'"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        note_count, 1,
        "Matrix !note should create an IncidentInternalNote row"
    );

    // 4. Mattermost routes: list_teams, connect (single-team omit teamId + multi-team), connected_teams, set_default_team, list_channels (?teamId=), test_channel, account_suggestion, sign_in_link, HMAC interactive & dialog (#16569, #16570)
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
    assert_eq!(j["bot"]["username"], json!("oneuptime-bot"));
    assert_eq!(j["bot"]["isBot"], json!(true));
    assert_eq!(j["teams"].as_array().map(Vec::len), Some(2));
    assert_eq!(j["teams"][0]["displayName"], json!("Ops Team"));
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
    // Multi-team server without teamId -> 400; single-team server without teamId -> auto-selects!
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/connect",
        &owner_hdrs,
        Some(json!({"serverUrl": mock_base, "accessToken": "good-mm"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    *single_mm_team.lock() = true;
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/connect",
        &owner_hdrs,
        Some(json!({"serverUrl": mock_base, "accessToken": "good-mm"})),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "single-team connect omitting teamId must succeed: {j}"
    );
    assert_eq!(j["teamId"], json!("mmteam00000000000000000001"));
    assert_eq!(j["teamDisplayName"], json!("Ops Team"));
    assert_eq!(j["botUsername"], json!("oneuptime-bot"));
    *single_mm_team.lock() = false;
    // Reconnect on 2-team server with explicit teamId -> all connected routes succeed!
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/connect",
        &owner_hdrs,
        Some(json!({"serverUrl": mock_base, "accessToken": "good-mm", "teamId": "mmteam00000000000000000001"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    let (st, _, j) = call_route(
        &app,
        Method::GET,
        "/api/mattermost/connected-teams?refresh=true",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["defaultTeamId"], json!("mmteam00000000000000000001"));
    assert_eq!(j["isBotInDefaultTeam"], json!(true));
    assert_eq!(j["areTeamsListed"], json!(true));
    assert_eq!(j["botUsername"], json!("oneuptime-bot"));
    assert_eq!(j["teams"][0]["id"], json!("mmteam00000000000000000001"));
    assert_eq!(j["teams"][0]["displayName"], json!("Ops Team"));
    assert_eq!(j["teams"][0]["isDefault"], json!(true));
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
        Some(json!({"teamId": "mmteam00000000000000000002"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["defaultTeamId"], json!("mmteam00000000000000000002"));
    assert_eq!(j["teams"][0]["id"], json!("mmteam00000000000000000002"));
    assert_eq!(j["teams"][0]["isDefault"], json!(true));
    // Restore default back to team 1 and verify ?teamId= on GET /mattermost/channels.
    let (st, _, _) = call_route(
        &app,
        Method::PUT,
        "/api/mattermost/default-team",
        &owner_hdrs,
        Some(json!({"teamId": "mmteam00000000000000000001"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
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
    assert_eq!(j["channels"][0]["isPrivate"], json!(false));
    assert_eq!(j["channels"][1]["id"], json!("mm-ch-priv"));
    assert_eq!(j["channels"][1]["isPrivate"], json!(true));
    let (st, _, j) = call_route(
        &app,
        Method::GET,
        "/api/mattermost/channels?teamId=mmteam00000000000000000002",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["channels"][0]["id"], json!("mm-ch-eng"));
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
    assert_eq!(j["username"], json!("alice"));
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
    // Link Mattermost user `abcdefghijklmnopqrstuvwxyz` to Alice in PostgreSQL for interactive/dialog tests.
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken"
             ("_id", "version", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData")
           VALUES ($1, 1, $2, $3, 'Mattermost', 'abcdefghijklmnopqrstuvwxyz', '', '{}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    // Unsigned interactive press -> refused with unverified message.
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/interactive",
        &[],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(j["ephemeral_text"], json!(MATTERMOST_UNVERIFIED_PRESS));
    // Signed interactive press -> executes real Incident state transition!
    let signed_ack_ctx = sign_mattermost_action_context(
        &pg_state.config.token_signing_key,
        &MattermostSignedActions {
            team_id: "mmteam00000000000000000001".to_owned(),
            channel_id: None,
            actions: vec![MattermostAction {
                action_id: "AcknowledgeIncident".to_owned(),
                value: incident_id.to_string(),
            }],
        },
    )?;
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/interactive",
        &[],
        Some(json!({
            "team_id": "mmteam00000000000000000001",
            "user_id": "abcdefghijklmnopqrstuvwxyz",
            "context": signed_ack_ctx
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(
        j["ephemeral_text"],
        json!("Incident marked as Acknowledged.")
    );
    // Signed AddIncidentNote press -> opens Mattermost dialog, then submitting dialog saves real note!
    let signed_note_ctx = sign_mattermost_action_context(
        &pg_state.config.token_signing_key,
        &MattermostSignedActions {
            team_id: "mmteam00000000000000000001".to_owned(),
            channel_id: None,
            actions: vec![MattermostAction {
                action_id: "AddIncidentNote".to_owned(),
                value: incident_id.to_string(),
            }],
        },
    )?;
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/interactive",
        &[],
        Some(json!({
            "team_id": "mmteam00000000000000000001",
            "user_id": "abcdefghijklmnopqrstuvwxyz",
            "trigger_id": "trig-123",
            "context": signed_note_ctx
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    let opened_dialog = mattermost_dialogs
        .lock()
        .last()
        .cloned()
        .ok_or("expected Mattermost dialog open request")?;
    let dialog_state = opened_dialog["dialog"]["state"]
        .as_str()
        .ok_or("dialog state")?
        .to_owned();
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
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/dialog",
        &[],
        Some(json!({"cancelled": false})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(j["error"], json!(MATTERMOST_UNVERIFIED_PRESS));
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/dialog",
        &[],
        Some(json!({
            "team_id": "mmteam00000000000000000001",
            "user_id": "abcdefghijklmnopqrstuvwxyz",
            "state": dialog_state,
            "submission": { "noteType": "private", "note": "Mitigated via failover" }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j, json!({}));
    let mm_note_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentInternalNote" WHERE "incidentId" = $1 AND "note" = 'Mitigated via failover'"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        mm_note_count, 1,
        "Mattermost dialog submit should persist IncidentInternalNote"
    );

    // 5. VideoCallConnectionAPI: /test (unsaved CustomLink, unsaved Zoom S2S, saved Zoom OAuth + joinUrl, overlays) & /zoom-transcript-reconnect (#16567)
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
        Some(json!({"connectionId": Uuid::new_v4().to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Unsaved CustomLink create-form test returns joinUrl without saving!
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/video-call-connection/test",
        &owner_hdrs,
        Some(json!({
            "provider": "CustomLink",
            "config": { "joinUrl": "https://meet.acme.test/bridge" },
            "secrets": {}
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["provider"], json!("CustomLink"));
    assert_eq!(j["joinUrl"], json!("https://meet.acme.test/bridge"));

    // Unsaved Zoom Server-to-Server OAuth test creates a real test meeting and returns joinUrl!
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/video-call-connection/test",
        &owner_hdrs,
        Some(json!({
            "provider": "Zoom",
            "config": { "hostEmail": "host@acme.test" },
            "secrets": {
                "accountId": "acct-1",
                "clientId": "cid-1",
                "clientSecret": "csec-1"
            }
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["provider"], json!("Zoom"));
    assert_eq!(j["joinUrl"], json!("https://zoom.us/j/987654321"));

    let future_exp = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    let older_sign_in = (chrono::Utc::now() - chrono::Duration::days(10)).to_rfc3339();
    let newer_sign_in = (chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339();
    let ok_zoom_id = Uuid::new_v4();
    let bad_zoom_id = Uuid::new_v4();
    let ok_secrets = encrypt_secret(
        &json!({
            "accessToken": "zoom-ok-tok",
            "refreshToken": "r1",
            "accessTokenExpiresAt": future_exp,
            "signedInAt": older_sign_in,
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
            "signedInAt": newer_sign_in,
            "scope": "meeting:write cloud_recording:read:list_user_recordings"
        })
        .to_string(),
        &pg_state.config.encryption_secret,
    );
    // Insert ok_zoom_id first (only Zoom connection on server -> server does NOT yet grant transcript scopes!)
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection"
             ("_id", "version", "projectId", "name", "provider", "authMethod", "connectedAccount", "secrets")
           VALUES ($1, 1, $2, 'Zoom Missing Scope', 'Zoom', 'OAuth', 'ops@acme.test', $3)"#,
    )
    .bind(ok_zoom_id)
    .bind(project_id)
    .bind(&ok_secrets)
    .execute(&pool)
    .await?;
    let (st, _, j) = call_route(
        &app,
        Method::GET,
        "/api/video-call-connection/zoom-transcript-reconnect",
        &owner_hdrs,
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(
        j["connections"],
        json!([]),
        "must not ask to reconnect before any server Zoom sign-in has transcript scope"
    );

    // Insert a newer Zoom OAuth connection with transcript scope -> now server capability is proven!
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection"
             ("_id", "version", "projectId", "name", "provider", "authMethod", "connectedAccount", "secrets")
           VALUES ($1, 1, $2, 'Zoom Has Scope', 'Zoom', 'OAuth', 'ops@acme.test', $3)"#,
    )
    .bind(bad_zoom_id)
    .bind(project_id)
    .bind(&bad_secrets)
    .execute(&pool)
    .await?;

    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/video-call-connection/test",
        &owner_hdrs,
        Some(json!({"connectionId": ok_zoom_id.to_string()})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert_eq!(j["ok"], json!(true));
    assert_eq!(j["joinUrl"], json!("https://zoom.us/j/987654321"));
    // OAuth connection with secrets overlay is refused with 400.
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/video-call-connection/test",
        &owner_hdrs,
        Some(json!({"connectionId": ok_zoom_id.to_string(), "secrets": {"clientSecret": "x"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/video-call-connection/test",
        &owner_hdrs,
        Some(json!({"connectionId": bad_zoom_id.to_string()})),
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
    assert_eq!(conns[0]["_id"], json!(ok_zoom_id.to_string()));
    assert!(
        conns[0].get("connectionId").is_none(),
        "zoom-transcript-reconnect must emit _id matching VideoCallApi.ts"
    );
    Ok(())
}
