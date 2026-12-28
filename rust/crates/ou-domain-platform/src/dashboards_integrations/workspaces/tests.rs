use super::matrix::{extract_matrix_hs_token, verify_matrix_hs_token};
use super::mattermost::{encode_path_segment, normalize_mattermost_server_url};
use super::*;
use crate::teams_connect::TeamsConnectApp;
use crate::video_call_oauth::{self, LiveVideoCallOAuthProvider, VideoCallOAuthConfig};
use crate::workspace_connecting::{keep_connection, NewConnection};
use crate::{build_api_router, PlatformAuth};
use axum::body::Body;
use axum::extract::Path;
use axum::http::Request;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::routing::{get, post, put};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_crypto::{encrypt as encrypt_secret, encrypt_with_salt};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::{PlanType, UserPermission, UserTenantAccessPermission};
use ou_http_kit::ssrf::AllowlistEntry;
use ou_markdown::{FeedMarkdown, MarkdownText};
use ou_notifications::chat_members::{ChatMember, ChatRefusal};
use ou_notifications::public_note_approval::{
    encode_public_note_approval_value, public_note_text_digest, PublicNoteApprovalPresses,
    PublicNoteApprovalValue, PublicNoteKind, PublicNotePress, PublicNotePressed,
    APPROVE_PUBLIC_NOTE, UNVERIFIED_PUBLIC_NOTE_APPROVAL_MESSAGE, VIEW_REJECT_PUBLIC_NOTE,
};
use ou_notifications::teams::fake_microsoft::{FakeMicrosoft, BOT_SIGN_IN};
use ou_notifications::webhook_target::MATTERMOST_SERVER_ADDRESS;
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

/// `#18628`: an address is taken as people type it, and what is wrong with one is said.
#[test]
fn a_mattermost_servers_address_is_taken_as_people_type_it() {
    let address = |typed: &str| normalize_mattermost_server_url(Some(&json!(typed)));
    for (typed, called) in [
        ("chat.example.com", "https://chat.example.com"),
        (" https://chat.example.com/ ", "https://chat.example.com"),
        ("Chat.Example.com:8065", "https://chat.example.com:8065"),
        ("http://chat.example.com:80", "http://chat.example.com"),
        (
            "example.com/mattermost//?from=mail#top",
            "https://example.com/mattermost",
        ),
    ] {
        assert_eq!(address(typed).as_deref(), Ok(called), "{typed}");
    }
    let not_an_address = "The Mattermost server address is not a valid web address. Please enter it as https://chat.example.com.";
    let too_long = format!("https://chat.example.com/{}", "a".repeat(2_048));
    for (typed, said) in [
        ("chat example com", not_an_address),
        ("https://", not_an_address),
        (
            "ftp://chat.example.com",
            "The Mattermost server address must start with https:// or http://.",
        ),
        (
            "https://ada:secret@chat.example.com",
            "Please enter the Mattermost server address without a user name or password in it.",
        ),
        (
            too_long.as_str(),
            "The Mattermost server address is too long.",
        ),
    ] {
        assert_eq!(address(typed), Err(said), "{typed}");
    }
    let missing =
        "Please enter the address of your Mattermost server, for example https://chat.example.com.";
    for nothing in [None, Some(&json!("  ")), Some(&json!(7))] {
        assert_eq!(normalize_mattermost_server_url(nothing), Err(missing));
    }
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
    // Key rotation and undecryptable ciphertext regression (#21465): ciphertext encrypted with
    // `previous_encryption_secret` decrypts cleanly, while undecryptable `enc:v1:...` ciphertext
    // returns empty instead of passing raw ciphertext outbound as a bearer token.
    st.config.previous_encryption_secret = Some("prev-platform-secret".into());
    let enc_prev = encrypt_with_salt("rotated-tok", "prev-platform-secret", b"plat-k-1");
    assert_eq!(decrypt_platform_secret(&st, &enc_prev), "rotated-tok");
    // Deterministic salt so lenient wrong-key AES unpadding cannot randomly yield valid UTF-8.
    let enc_wrong = encrypt_with_salt("unreachable-tok", "other-unrelated-secret", b"plat-k-2");
    assert_eq!(decrypt_platform_secret(&st, &enc_wrong), "");
    assert_eq!(
        parse_mattermost_connection(
            &st,
            &enc_wrong,
            &json!({"serverUrl": "https://mm2.test/", "teamId": "t2", "botUserId": "b2"})
        ),
        None
    );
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
            StatusCode::UNAUTHORIZED,
            "M_UNKNOWN_TOKEN",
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
                        { "id": "mmchannel00000000000000001", "name": "alerts", "display_name": "Alerts", "type": "O" }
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
            "/api/v4/channels/{channel_id}",
            get(|Path(id): Path<String>| async move {
                Json(json!({ "id": id, "name": "alerts", "type": "O" }))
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
                    Json(json!({ "id": "mmpost00000000000000000001" }))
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
                    "chat-unnamed" => (
                        StatusCode::OK,
                        Json(json!({ "id": "chat-unnamed", "topic": null, "chatType": "group" })),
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
    let microsoft = FakeMicrosoft::start().await?;
    let teams_app = TeamsConnectApp {
        credentials: FakeMicrosoft::app(),
        sign_in_origin: microsoft.address().to_owned(),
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
    let app = build_api_router(
        Arc::clone(&pg_state),
        PlatformAuth::new(Arc::clone(&auth_resolver)),
    );
    let no_pg_app = build_api_router(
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
        "botId": "bot-1",
        "serviceUrl": microsoft.address(),
        "installedTeams": {
            "t1": { "id": "t1", "graphTeamId": "t1", "name": "Ops Team", "serviceUrl": microsoft.address() }
        },
        "availableChats": {
            "chat-1": {
                "id": "chat-1", "name": "Old Name", "chatType": "groupChat",
                "addedAt": "2026-01-01T00:00:00Z", "serviceUrl": microsoft.address()
            },
            "chat-unnamed": {
                "id": "chat-unnamed", "name": "Ops", "topic": "Ops", "chatType": "groupChat",
                "addedAt": "2026-01-01T00:00:00Z", "memberCount": 7,
                "memberNames": ["Ann Lopez", "Ben Kim", "Carla Diaz"]
            },
            "chat-denied": { "id": "chat-denied", "name": "Beta Denied", "chatType": "groupChat", "addedAt": "2026-01-01T00:00:00Z" },
            "chat-err": { "id": "chat-err", "name": "Gamma Err", "chatType": "groupChat", "addedAt": "2026-01-01T00:00:00Z" }
        }
    });
    // Connected, and connected again.
    for encrypted_token in ["tok", "tok2"] {
        let connection = NewConnection {
            workspace_project_id: "tenant-1",
            replaces: None,
            encrypted_token,
            expires_at: None,
            misc_data: &teams_misc,
        };
        keep_connection(
            &pool,
            project_id,
            WorkspaceType::MicrosoftTeams,
            &connection,
        )
        .await?;
    }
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
    assert_eq!(j["chats"].as_array().map(Vec::len), Some(4));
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
    // A chat whose name was taken away in Teams is called by the people in it again.
    assert!(
        j["chats"]
            .as_array()
            .is_some_and(|chats| chats.iter().any(|chat| {
                chat["id"] == "chat-unnamed"
                    && chat["name"] == "Ann Lopez, Ben Kim, Carla Diaz + 4 more"
            })),
        "{j}"
    );
    // POST /microsoft-teams/chats/test accepts captured chat and rejects foreign chat.
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/microsoft-teams/chats/test",
        &owner_hdrs,
        Some(json!({"chatId": "chat-1"})),
    )
    .await?;
    assert_eq!((st, j), (StatusCode::OK, json!({})));
    assert_eq!(microsoft.posted_in("chat-1").len(), 1);
    // The bot signs in where the server's app is, not where the project is.
    let signed_in = microsoft.sign_ins();
    assert_eq!(signed_in.last().map(String::as_str), Some(BOT_SIGN_IN));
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
    assert_eq!((st, j), (StatusCode::OK, json!({})));
    assert_eq!(microsoft.posted_in("19:chan1").len(), 1);
    let signed_in = microsoft.sign_ins();
    assert_eq!(signed_in.last().map(String::as_str), Some(BOT_SIGN_IN));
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
        .and_then(|tail| tail.split(')').next())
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
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{j}");
    assert_eq!(j["errcode"], json!("M_UNKNOWN_TOKEN"));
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
        Some(json!({"channelId": "mmchannel00000000000000001"})),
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
    assert_eq!(j["channels"][0]["id"], json!("mmchannel00000000000000001"));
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
        Some(json!({"channelId": "mmchannel00000000000000001"})),
    )
    .await?;
    assert_eq!((st, j), (StatusCode::OK, json!({})));
    let tested = mattermost_posts.lock().last().cloned().unwrap_or_default();
    assert_eq!(
        tested["channel_id"],
        json!("mmchannel00000000000000001"),
        "{tested}"
    );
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
    // Sign-in link by @username exercises username lookup; empty payload exercises caller email
    // lookup; clearing stored botUserId exercises the `/api/v4/users/me` fallback when opening
    // the DM channel (total 4 calls stay within `SIGN_IN_LINKS_PER_WINDOW = 5`).
    let posts_before = mattermost_posts.lock().len();
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/sign-in-link",
        &owner_hdrs,
        Some(json!({"username": "@alice"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert!(j.get("signInUrl").is_none(), "{j}");
    assert_eq!(j["username"], json!("alice"));
    assert_eq!(mattermost_posts.lock().len(), posts_before + 1);

    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/sign-in-link",
        &owner_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert!(j.get("signInUrl").is_none(), "{j}");
    assert_eq!(j["username"], json!("alice"));
    assert_eq!(mattermost_posts.lock().len(), posts_before + 2);

    let no_bot_id_token = encrypt_secret(
        &json!({
            "serverUrl": mock_base,
            "accessToken": "good-mm",
            "teamId": "mmteam00000000000000000001",
        })
        .to_string(),
        &pg_state.config.encryption_secret,
    );
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "authToken" = $1, "miscData" = "miscData" - 'botUserId'
           WHERE "projectId" = $2 AND "workspaceType" = 'Mattermost' AND "deletedAt" IS NULL"#,
    )
    .bind(&no_bot_id_token)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/sign-in-link",
        &owner_hdrs,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{j}");
    assert!(j.get("signInUrl").is_none(), "{j}");
    assert_eq!(j["username"], json!("alice"));
    assert_eq!(mattermost_posts.lock().len(), posts_before + 3);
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
    let press = json!({
        "team_id": "mmteam00000000000000000001",
        "user_id": "abcdefghijklmnopqrstuvwxyz",
        "context": signed_ack_ctx
    });
    // Pressed again, it says who was first and when.
    for (state, starts, ends) in [
        (inc_state_created, "✅ You acknowledged **[Incident", ")**."),
        (inc_state_ack, "✅ **[Incident", " UTC."),
    ] {
        // What the server's hooks do with a record that moved on.
        sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $1 WHERE "_id" = $2"#)
            .bind(state)
            .bind(incident_id)
            .execute(&pool)
            .await?;
        let (st, _, j) = call_route(
            &app,
            Method::POST,
            "/api/mattermost/interactive",
            &[],
            Some(press.clone()),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{j}");
        let told = j["ephemeral_text"].as_str().unwrap_or_default();
        assert!(told.starts_with(starts) && told.ends_with(ends), "{told}");
        assert_eq!(
            told.contains(" was already acknowledged by **"),
            ends == " UTC.",
            "{told}"
        );
    }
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
            "config": {
                "accountId": "acct-1",
                "clientId": "cid-1",
                "hostEmail": "host@acme.test"
            },
            "secrets": { "clientSecret": "csec-1" }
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

/// Stands in for what decides public notes: it keeps who pressed what, about which note.
#[derive(Debug, Default)]
struct RecordedNotePresses(Mutex<Vec<(Uuid, PublicNoteApprovalValue, String)>>);

#[async_trait::async_trait]
impl PublicNoteApprovalPresses for RecordedNotePresses {
    async fn press(
        &self,
        member: &ChatMember,
        value: &PublicNoteApprovalValue,
        press: PublicNotePress<'_>,
    ) -> Result<PublicNotePressed, ChatRefusal> {
        let answer = match press {
            PublicNotePress::StartReject => PublicNotePressed::AskForReason,
            PublicNotePress::Approve => {
                PublicNotePressed::Decided(FeedMarkdown::as_markdown("You **approved** it."))
            }
            PublicNotePress::Reject { .. } => {
                PublicNotePressed::Decided(FeedMarkdown::as_markdown("You **rejected** it."))
            }
        };
        let pressed = (member.user_id, value.clone(), format!("{press:?}"));
        self.0.lock().push(pressed);
        Ok(answer)
    }

    async fn is_approval_required(&self, _project_id: Uuid, _kind: PublicNoteKind) -> bool {
        false
    }

    async fn waits_for(&self, _kind: PublicNoteKind, _note_id: Uuid) -> Option<MarkdownText> {
        None
    }
}

/// A press in Notification Logs: what it says, the chat, its channel, who pressed and on what.
type LoggedPress = (String, String, Option<String>, Option<Uuid>, Option<Uuid>);

#[tokio::test]
async fn a4_t3_17_mattermost_and_a4_t3_18_matrix_full_parity_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // Mock server handling BOTH Matrix homeserver (whoami + profile displayname) AND Mattermost
    // (dialog open + a post only one person sees).
    let dialog_calls: Arc<parking_lot::Mutex<Vec<Value>>> =
        Arc::new(parking_lot::Mutex::new(Vec::new()));
    let dialog_calls_ref = Arc::clone(&dialog_calls);
    let told: Arc<Mutex<Vec<Value>>> = Arc::default();
    let told_ref = Arc::clone(&told);
    let mock = Router::new()
        .route(
            "/_matrix/client/v3/account/whoami",
            get(|| async { Json(json!({ "user_id": "@ou-bot:matrix.test" })) }),
        )
        .route(
            "/_matrix/client/v3/profile/{user_id}/displayname",
            get(|| async { Json(json!({ "displayname": "OneUptime Bot" })) }),
        )
        .route(
            "/api/v4/actions/dialogs/open",
            post(move |body: Bytes| {
                let dialog_calls_ref = Arc::clone(&dialog_calls_ref);
                async move {
                    if let Ok(v) = serde_json::from_slice::<Value>(&body) {
                        dialog_calls_ref.lock().push(v);
                    }
                    Json(json!({ "status": "OK" }))
                }
            }),
        )
        .route(
            "/api/v4/posts/ephemeral",
            post(move |Json(sent): Json<Value>| {
                told_ref.lock().push(sent);
                async { Json(json!({ "id": "post" })) }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mock_base = format!("http://{}", listener.local_addr()?);
    let _srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock).await;
    });
    let _allow_priv = EnvVarGuard::set("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true");
    let _allow_list = EnvVarGuard::set("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1");

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'A4 Workspaces', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("a4ws-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Approver', $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(format!("approver-{}@example.test", user_id.simple()))
    .bind(format!("u-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Owners', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("t-{}", team_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'ProjectOwner', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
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
    let owner_refs = [
        ("authorization", auth_val.as_str()),
        ("tenantid", proj_str.as_str()),
    ];
    let auth_resolver: Arc<dyn AuthResolver> = resolver;

    let cfg = crate::state::PlatformConfig {
        encryption_secret: "a4-matrix-mm-enc-secret-0123456789".to_string(),
        token_signing_key: "a4-matrix-mm-signing-key-0123456789".to_string(),
        ..crate::state::PlatformConfig::default()
    };
    let store = Arc::new(crate::pg_store::PgPlatformStore::new(pool.clone(), &cfg));
    let mut state_val = PlatformDomainState::in_memory();
    state_val.config = cfg;
    state_val.store = store;
    state_val.auth_resolver = Some(Arc::clone(&auth_resolver));
    let note_presses = Arc::new(RecordedNotePresses::default());
    let state = Arc::new(state_val.with_public_note_approvals(Arc::clone(&note_presses) as _));
    let app = crate::build_api_router(Arc::clone(&state), crate::PlatformAuth::new(auth_resolver));

    // --- A4-T3-18: Matrix connect normalizes URL, persists all fields, preserves workspaceProjectId ---
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/matrix/connect",
        &owner_refs,
        Some(json!({
            "homeserverUrl": format!("{mock_base}///"),
            "accessToken": "syt_matrix_bot_tok",
            "appserviceHsToken": "hs-secret-a4",
            "defaultRoomVisibility": "public",
            "webClientUrl": "element.internal.example///"
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "matrix connect: {j}");
    assert_eq!(j["homeserverUrl"], json!(mock_base));
    assert_eq!(j["botUserId"], json!("@ou-bot:matrix.test"));
    assert_eq!(j["botDisplayName"], json!("OneUptime Bot"));
    assert_eq!(j["defaultRoomVisibility"], json!("public"));
    assert_eq!(j["webClientUrl"], json!("https://element.internal.example"));
    assert_eq!(j["appserviceConfigured"], json!(true));

    let (stored_wpid, stored_auth, stored_misc): (String, String, Value) = sqlx::query_as(
        r#"SELECT "workspaceProjectId", "authToken", "miscData"
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Matrix' AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored_wpid, mock_base);
    assert_eq!(stored_misc["botDisplayName"], json!("OneUptime Bot"));
    assert_eq!(stored_misc["defaultRoomVisibility"], json!("public"));
    assert_eq!(
        stored_misc["webClientUrl"],
        json!("https://element.internal.example")
    );
    let decrypted_auth = super::decrypt_platform_secret(&state, &stored_auth);
    let auth_json: Value = serde_json::from_str(&decrypted_auth)?;
    assert_eq!(auth_json["defaultRoomVisibility"], json!("public"));
    assert_eq!(
        auth_json["webClientUrl"],
        json!("https://element.internal.example")
    );
    assert_eq!(auth_json["appserviceHsToken"], json!("hs-secret-a4"));

    // Preserve existing workspaceProjectId across reconnect even if homeserverUrl path changes.
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "workspaceProjectId" = 'preserved-matrix-wpid'
           WHERE "projectId" = $1 AND "workspaceType" = 'Matrix'"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let (st, _, _) = call_route(
        &app,
        Method::POST,
        "/api/matrix/connect",
        &owner_refs,
        Some(json!({
            "homeserverUrl": mock_base,
            "accessToken": "syt_matrix_bot_tok_2",
            "appserviceHsToken": "hs-secret-a4"
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let wpid_after: String = sqlx::query_scalar(
        r#"SELECT "workspaceProjectId"
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Matrix' AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(wpid_after, "preserved-matrix-wpid");

    // --- A4-T3-17 (Mattermost): legacy MarkScheduledMaintenanceAsOngoing & ApprovePublicNote ---
    let mm_team = "mmteam00000000000000000002";
    let mm_user = "mmuser00000000000000000002";
    let mm_channel = "mmchan00000000000000000002";
    let mm_enc = ou_crypto::encrypt(
        &json!({ "serverUrl": mock_base, "accessToken": "mm-bot-tok" }).to_string(),
        &state.config.encryption_secret,
    );
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" (
               "_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Mattermost', $3, $4, $5, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(mm_team)
    .bind(mm_enc)
    .bind(json!({ "serverUrl": mock_base, "teamId": mm_team }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken" (
               "_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, 'Mattermost', $4, 'mm-u-tok', '{}'::jsonb, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(mm_user)
    .execute(&pool)
    .await?;

    let sm_sched = Uuid::new_v4();
    let sm_ongoing = Uuid::new_v4();
    let sm_ended = Uuid::new_v4();
    let sm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" (
               "_id", "projectId", "name", "slug", "color", "order",
               "isScheduledState", "isOngoingState", "isEndedState",
               "createdAt", "updatedAt", "version"
           ) VALUES
               ($1, $4, 'Scheduled', $5, '#3b82f6', 1, TRUE, FALSE, FALSE, NOW(), NOW(), 1),
               ($2, $4, 'Ongoing', $6, '#f59e0b', 2, FALSE, TRUE, FALSE, NOW(), NOW(), 1),
               ($3, $4, 'Ended', $7, '#10b981', 3, FALSE, FALSE, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(sm_sched)
    .bind(sm_ongoing)
    .bind(sm_ended)
    .bind(project_id)
    .bind(format!("sch-{}", sm_sched.simple()))
    .bind(format!("ong-{}", sm_ongoing.simple()))
    .bind(format!("end-{}", sm_ended.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" (
               "_id", "projectId", "title", "slug", "startsAt", "endsAt",
               "currentScheduledMaintenanceStateId", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'MM Maintenance', $3, NOW(), NOW() + INTERVAL '1 hour', $4, NOW(), NOW(), 1)"#,
    )
    .bind(sm_id)
    .bind(project_id)
    .bind(format!("mm-sm-{}", sm_id.simple()))
    .bind(sm_sched)
    .execute(&pool)
    .await?;

    let signed_maint_ctx = sign_mattermost_action_context(
        &state.config.token_signing_key,
        &MattermostSignedActions {
            team_id: mm_team.to_owned(),
            channel_id: Some(mm_channel.to_owned()),
            actions: vec![MattermostAction {
                action_id: "MarkScheduledMaintenanceAsOngoing".to_owned(),
                value: sm_id.to_string(),
            }],
        },
    )
    .into_iter()
    .next()
    .ok_or("signed maint ctx")?;
    let (st, _, j) = call_route(
        &app,
        Method::POST,
        "/api/mattermost/interactive",
        &[],
        Some(json!({
            "team_id": mm_team,
            "channel_id": mm_channel,
            "user_id": mm_user,
            "context": signed_maint_ctx
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "mm maint: {j}");
    let answered = j["ephemeral_text"].as_str().unwrap_or_default();
    assert!(
        answered.starts_with("✅ You marked **[Scheduled Maintenance")
            && answered.ends_with(" as ongoing."),
        "{answered}"
    );
    let sm_tl_state: Uuid = sqlx::query_scalar(
        r#"SELECT "scheduledMaintenanceStateId"
           FROM "ScheduledMaintenanceStateTimeline"
           WHERE "scheduledMaintenanceId" = $1
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(sm_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(sm_tl_state, sm_ongoing);

    // A press on a public note's Approve or Reject goes to what decides public notes, with what
    // the button asked about, as the member the Mattermost account is connected to.
    let key = &state.config.token_signing_key;
    let asked = PublicNoteApprovalValue {
        kind: PublicNoteKind::ScheduledMaintenance,
        project_id,
        record_id: sm_id,
        note_id: Uuid::new_v4(),
        submitted_at: "2026-12-23T02:00:00.000Z".to_owned(),
        step_id: Uuid::new_v4().to_string(),
        is_final: true,
        is_edit: false,
        text_digest: public_note_text_digest("We are investigating checkout errors."),
    };
    let signed = encode_public_note_approval_value(&asked, key);
    let press = async |action_id: &str, value: &str| -> TestResult<Value> {
        let context = sign_mattermost_action_context(
            key,
            &MattermostSignedActions {
                team_id: mm_team.to_owned(),
                channel_id: Some(mm_channel.to_owned()),
                actions: vec![MattermostAction {
                    action_id: action_id.to_owned(),
                    value: value.to_owned(),
                }],
            },
        )
        .into_iter()
        .next()
        .ok_or("no signed action")?;
        let body = json!({
            "team_id": mm_team,
            "channel_id": mm_channel,
            "user_id": mm_user,
            "trigger_id": "trig-mm-1",
            "context": context
        });
        let path = "/api/mattermost/interactive";
        let (status, _, answer) = call_route(&app, Method::POST, path, &[], Some(body)).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer)
    };
    let answer = press(APPROVE_PUBLIC_NOTE, &signed).await?;
    assert_eq!(answer["ephemeral_text"], "You **approved** it.");

    // Reject asks why in a form, and says what came of it where the button was pressed. Without
    // a reason the form stays open.
    let answer = press(VIEW_REJECT_PUBLIC_NOTE, &signed).await?;
    assert_eq!(answer, json!({}));
    let form = dialog_calls.lock().pop().ok_or("no form was opened")?;
    let give_reason = async |reason: &str| -> TestResult<Value> {
        let body = json!({
            "team_id": mm_team,
            "channel_id": mm_channel,
            "user_id": mm_user,
            "state": form["dialog"]["state"],
            "submission": { "reason": reason }
        });
        let path = "/api/mattermost/dialog";
        let (status, _, answer) = call_route(&app, Method::POST, path, &[], Some(body)).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer)
    };
    let answer = give_reason("  ").await?;
    let refused = answer["errors"]["reason"].as_str().unwrap_or_default();
    assert!(
        refused.starts_with("Say why the public note is rejected"),
        "{answer}"
    );
    assert_eq!(give_reason(" Name no vendor. ").await?, json!({}));
    let post = json!({ "channel_id": mm_channel, "message": "You **rejected** it." });
    assert_eq!(*told.lock(), [json!({ "user_id": mm_user, "post": post })]);

    // A button somebody changed decides nothing.
    let answer = press(APPROVE_PUBLIC_NOTE, &format!("{signed}x")).await?;
    assert_eq!(
        answer["ephemeral_text"],
        UNVERIFIED_PUBLIC_NOTE_APPROVAL_MESSAGE
    );
    let pressed = [
        "Approve",
        "StartReject",
        r#"Reject { reason: "Name no vendor." }"#,
    ]
    .map(|press| (user_id, asked.clone(), press.to_owned()));
    assert_eq!(*note_presses.0.lock(), pressed);

    // Each press that did something is in Notification Logs (#17478).
    let logged: Vec<LoggedPress> = sqlx::query_as(
        r#"SELECT "message", "workspaceType", "channelId", "userId", "scheduledMaintenanceId"
           FROM "WorkspaceNotificationLog" WHERE "actionType" = 'ButtonPressed'
           ORDER BY "createdAt""#,
    )
    .fetch_all(&pool)
    .await?;
    let did = [
        "mark_scheduled_maintenance_as_ongoing",
        "approve_public_note",
        "reject_public_note",
    ]
    .map(|button| {
        (
            format!("User pressed button: {button}"),
            "Mattermost".to_owned(),
            Some(mm_channel.to_owned()),
            Some(user_id),
            Some(sm_id),
        )
    });
    assert_eq!(logged, did);
    Ok(())
}

/// `#17279`: a workspace is connected by whoever may change the project's settings, who reads
/// here why its server was not reached.
#[tokio::test]
async fn a_workspaces_server_is_told_of_as_much_as_the_install_allows() {
    let refusal = |opaque_errors: bool, server: &'static str| async move {
        let policy = SsrfPolicy {
            opaque_errors,
            ..SsrfPolicy::default()
        };
        let url = format!("{server}/api/v4/users/me");
        let called = MATTERMOST_SERVER_ADDRESS;
        pinned_json_call(&policy, called, Method::GET, &url, None, None, None)
            .await
            .err()
    };
    let missing = "https://chat.example.invalid";
    assert_eq!(
        refusal(true, missing).await.as_deref(),
        Some("Mattermost server address could not be reached.")
    );
    assert_eq!(
        refusal(false, missing).await.as_deref(),
        Some("Mattermost server address hostname could not be resolved via DNS.")
    );
    assert_eq!(
        refusal(true, "https://127.0.0.1:8065").await.as_deref(),
        Some("Mattermost server address points to a private, loopback, or link-local address and is not allowed.")
    );
}
