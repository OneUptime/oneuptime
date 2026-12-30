//! Connect Slack and Sign in with Slack work from the Dashboard, as Node's
//! `SlackAPI` connected them, against a fake Slack and a real PostgreSQL: the
//! start routes answer the `authorizationUrl` the Dashboard reads, the
//! install asks for the scopes of the app's manifest and connects the project
//! to the workspace Slack names, and "sign in with Slack" is OpenID Connect,
//! linking the account the ID token names. A member who may not connect the
//! project is refused when the install starts and again when Slack sends the
//! browser back; an account of another workspace is refused, as is a sign-in
//! to a project not connected yet, and another workspace never replaces the
//! project's.
use crate::common;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::common::{member_headers, refused_connection, send, user_headers, TestResult};
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_domain_platform::oauth_state::{
    create_connect_request, WorkspaceConnectRequestData, WorkspaceConnectRequestSlackPlace,
    WorkspacePendingAction, WorkspacePendingActionKind,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::slack_connect::{
    manifest_scopes, SlackConnectApp, APP_MANIFEST, CONNECT_REQUEST_GONE_MESSAGE,
};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryOAuthProvider, PlatformConfig, PlatformDomainState,
    PlatformStore,
};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_notifications::chat_members::ChatWorkspace;
use ou_notifications::chat_project::{get_chosen_project, resolve_home_member};
use ou_notifications::connect_requests::WorkspacePendingMessage;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tokio::net::TcpListener;
use uuid::Uuid;

const CLIENT_ID: &str = "1234567890.0987654321";
const CLIENT_SECRET: &str = "slack-client-secret";
const SERVER: &str = "https://oneuptime.com";
const DOCS_MANIFEST: &str = include_str!("../../../../../Docs/releasing/slack-app-manifest.json");

/// The forms the fake Slack's token endpoints were sent, by method.
type Forms = Arc<Mutex<Vec<(String, HashMap<String, String>)>>>;

/// A `views.publish` request recorded by the fake Slack: `(authorization, json_body)`.
#[derive(Debug, Clone)]
struct RecordedPublish {
    authorization: Option<String>,
    body: Value,
}

#[derive(Default)]
struct FakeSlackState {
    forms: Forms,
    publishes: Mutex<Vec<RecordedPublish>>,
    publish_delay_ms: AtomicU64,
    fail_publish: AtomicBool,
    /// Workspaces returned by `auth.teams.list` (served across 2 pages when len > 1).
    org_teams: Mutex<Vec<(String, String)>>,
    /// `auth.test` responses by Bearer token -> (team_id, enterprise_id).
    auth_test_by_token: Mutex<HashMap<String, (String, String)>>,
    /// Ephemeral replies posted to `chat.postEphemeral`.
    ephemeral_posts: Mutex<Vec<Value>>,
    /// The one message its channels have, for `conversations.history`.
    message: Mutex<Value>,
    /// What was posted with `chat.postMessage`.
    posts: Mutex<Vec<Value>>,
}

impl FakeSlackState {
    fn ephemeral_posts(&self) -> Vec<Value> {
        self.ephemeral_posts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
    fn publishes(&self) -> Vec<RecordedPublish> {
        self.publishes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn clear_publishes(&self) {
        self.publishes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }
}

async fn wait_for_publishes(
    slack: &FakeSlackState,
    expected: usize,
) -> TestResult<Vec<RecordedPublish>> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let seen = slack.publishes();
        if seen.len() >= expected {
            return Ok(seen);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for {expected} views.publish call(s); saw {}",
                seen.len()
            )
            .into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn view_project_id(publish: &RecordedPublish) -> Option<String> {
    let raw = publish
        .body
        .pointer("/view/private_metadata")
        .and_then(Value::as_str)?;
    serde_json::from_str::<Value>(raw)
        .ok()?
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn switcher_option_ids(publish: &RecordedPublish) -> Vec<String> {
    publish
        .body
        .pointer("/view/blocks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|block| block.get("accessory"))
        .filter(|acc| acc.get("action_id").and_then(Value::as_str) == Some("SwitchHomeProject"))
        .filter_map(|acc| acc.get("options").and_then(Value::as_array))
        .flatten()
        .filter_map(|opt| opt.get("value").and_then(Value::as_str))
        .map(str::to_owned)
        .collect()
}

fn has_home_buttons(publish: &RecordedPublish) -> bool {
    publish
        .body
        .pointer("/view/blocks")
        .and_then(Value::as_array)
        .is_some_and(|blocks| {
            blocks
                .iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("actions"))
        })
}

fn unsigned_jwt(claims: &Value) -> String {
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
    format!("{header}.{payload}.signature")
}

fn form_of(body: &str) -> HashMap<String, String> {
    url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect()
}

fn remember(forms: &Forms, method: &str, form: &HashMap<String, String>) {
    forms
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push((method.to_owned(), form.clone()));
}

/// `oauth.v2.access`: the install of the app into workspace T1, another workspace, or a whole
/// Slack Enterprise organization.
async fn oauth_access(State(slack): State<Arc<FakeSlackState>>, body: String) -> Json<Value> {
    let form = form_of(&body);
    remember(&slack.forms, "oauth.v2.access", &form);
    match form.get("code").map(String::as_str) {
        Some("install-code") => Json(json!({
            "ok": true,
            "access_token": "xoxb-bot-token",
            "token_type": "bot",
            "scope": "commands,chat:write",
            "bot_user_id": "UBOT",
            "app_id": "A1",
            "team": { "id": "T1", "name": "Acme" },
            "enterprise": null,
            "authed_user": { "id": "UADMIN" },
            "is_enterprise_install": false,
        })),
        Some("other-workspace-code") => Json(json!({
            "ok": true,
            "access_token": "xoxb-bot-token",
            "token_type": "bot",
            "scope": "commands,chat:write",
            "bot_user_id": "UBOT",
            "app_id": "A1",
            "team": { "id": "T2", "name": "Elsewhere" },
            "enterprise": null,
            "authed_user": { "id": "UADMIN" },
            "is_enterprise_install": false,
        })),
        Some("org-install-code") => Json(json!({
            "ok": true,
            "access_token": "xoxb-org-token",
            "token_type": "bot",
            "scope": "commands,chat:write",
            "bot_user_id": "UORGBOT",
            "app_id": "A1",
            "team": null,
            "enterprise": { "id": "E0GRID", "name": "Acme Enterprise" },
            "authed_user": { "id": "UADMIN" },
            "is_enterprise_install": true,
        })),
        _ => Json(json!({ "ok": false, "error": "invalid_code" })),
    }
}

/// `openid.connect.token`: a person of workspace T1 signed in, or of another.
async fn openid_token(State(slack): State<Arc<FakeSlackState>>, body: String) -> Json<Value> {
    let form = form_of(&body);
    remember(&slack.forms, "openid.connect.token", &form);
    let (team, user) = match form.get("code").map(String::as_str) {
        Some("member-code") => ("T1", "UMEMBER"),
        Some("other-member-code") => ("T1", "UOTHER"),
        Some("new-org-ws-code") => ("TNEW", "UNEWWS"),
        Some("stranger-code") => ("T9", "USTRANGER"),
        _ => return Json(json!({ "ok": false, "error": "invalid_code" })),
    };
    Json(json!({
        "ok": true,
        "access_token": format!("xoxp-{user}"),
        "token_type": "Bearer",
        "id_token": unsigned_jwt(&json!({
            "iss": "https://slack.com",
            "sub": user,
            "https://slack.com/team_id": team,
            "https://slack.com/user_id": user,
            "email": "member@acme.test",
        })),
    }))
}

/// `auth.teams.list`: paginated list of workspaces for an Enterprise Grid org token.
async fn auth_teams_list(State(slack): State<Arc<FakeSlackState>>, body: String) -> Json<Value> {
    let form = form_of(&body);
    remember(&slack.forms, "auth.teams.list", &form);
    let teams = slack
        .org_teams
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    if teams.len() > 1 {
        if form.get("cursor").map(String::as_str) == Some("page-2") {
            let rest: Vec<Value> = teams[1..]
                .iter()
                .map(|(id, name)| json!({ "id": id, "name": name }))
                .collect();
            return Json(json!({
                "ok": true,
                "teams": rest,
                "response_metadata": { "next_cursor": "" }
            }));
        }
        return Json(json!({
            "ok": true,
            "teams": [{ "id": teams[0].0, "name": teams[0].1 }],
            "response_metadata": { "next_cursor": "page-2" }
        }));
    }
    let all: Vec<Value> = teams
        .iter()
        .map(|(id, name)| json!({ "id": id, "name": name }))
        .collect();
    Json(json!({ "ok": true, "teams": all }))
}

/// `auth.test`: returns `(team_id, enterprise_id)` for a stored token when moving workspace -> org.
async fn auth_test(
    State(slack): State<Arc<FakeSlackState>>,
    headers: HeaderMap,
    body: String,
) -> Json<Value> {
    let form = form_of(&body);
    remember(&slack.forms, "auth.test", &form);
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    let entry = slack
        .auth_test_by_token
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(token)
        .cloned();
    match entry {
        Some((team_id, enterprise_id)) => Json(json!({
            "ok": true,
            "team_id": team_id,
            "enterprise_id": enterprise_id
        })),
        None => Json(json!({ "ok": false, "error": "invalid_auth" })),
    }
}

/// `views.publish`: records the published App Home tab and optionally delays/fails.
async fn views_publish(
    State(slack): State<Arc<FakeSlackState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let delay = slack.publish_delay_ms.load(Ordering::SeqCst);
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }
    let authorization = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    slack
        .publishes
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(RecordedPublish {
            authorization,
            body,
        });
    if slack.fail_publish.load(Ordering::SeqCst) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": "invalid_blocks" })),
        );
    }
    (StatusCode::OK, Json(json!({ "ok": true })))
}

async fn chat_post_ephemeral(
    State(slack): State<Arc<FakeSlackState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    slack
        .ephemeral_posts
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(body);
    Json(json!({ "ok": true }))
}

/// The message, when it is the one that is asked for.
async fn conversations_history(
    State(slack): State<Arc<FakeSlackState>>,
    body: String,
) -> Json<Value> {
    let asked_for = form_of(&body);
    let message = slack.message.lock().map(|message| message.clone());
    let message = message.unwrap_or_default();
    let is_it = asked_for.get("latest").map(String::as_str) == message["ts"].as_str();
    let messages = if is_it { vec![message] } else { Vec::new() };
    Json(json!({ "ok": true, "messages": messages }))
}

async fn chat_post_message(
    State(slack): State<Arc<FakeSlackState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    if let Ok(mut posts) = slack.posts.lock() {
        posts.push(body);
    }
    Json(json!({ "ok": true, "ts": "1700000501.000001" }))
}

async fn fake_slack(slack: Arc<FakeSlackState>) -> TestResult<String> {
    let app = Router::new()
        .route("/api/oauth.v2.access", post(oauth_access))
        .route("/api/openid.connect.token", post(openid_token))
        .route("/api/auth.teams.list", post(auth_teams_list))
        .route("/api/auth.test", post(auth_test))
        .route("/api/views.publish", post(views_publish))
        .route("/api/chat.postEphemeral", post(chat_post_ephemeral))
        .route("/api/chat.postMessage", post(chat_post_message))
        .route("/api/conversations.history", post(conversations_history))
        .route(
            "/api/conversations.replies",
            post(|| async { Json(json!({ "ok": false, "error": "thread_not_found" })) }),
        )
        .with_state(slack);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(base)
}

async fn seed_named(
    pool: &PgPool,
    project: Uuid,
    project_name: &str,
    user: Uuid,
    permission: &str,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, NOW(), NOW()) ON CONFLICT DO NOTHING"#,
    )
    .bind(project)
    .bind(project_name)
    .bind(format!("acme-{}", project.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, true, NOW(), NOW()) ON CONFLICT DO NOTHING"#,
    )
    .bind(user)
    .bind(format!("{}@acme.test", user.simple()))
    .bind(format!("u-{}", user.simple()))
    .execute(pool)
    .await?;
    let team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(team)
    .bind(project)
    .bind(format!("team-{}", team.simple()))
    .bind(format!("team-{}", team.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, true, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(user)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission",
               "isBlockPermission", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, false, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(permission)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed(pool: &PgPool, project: Uuid, user: Uuid, permission: &str) -> TestResult {
    seed_named(pool, project, "Acme", user, permission).await
}

/// A platform on `pool` with the Slack app the documented settings set up,
/// talking to the fake Slack at `base`, returning both shared state and router.
fn platform_with_state(pool: &PgPool, base: &str) -> (Arc<PlatformDomainState>, Router) {
    let env = EnvSource::from_pairs([
        ("SLACK_APP_CLIENT_ID", CLIENT_ID),
        ("SLACK_APP_CLIENT_SECRET", CLIENT_SECRET),
    ]);
    let config = PlatformConfig::default();
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let mut state = PlatformDomainState::with_components(
        config,
        store as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    );
    state.slack_connect = SlackConnectApp {
        api_origin: format!("{base}/api"),
        ssrf_policy: SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        },
        ..SlackConnectApp::from_env(&env)
    };
    let state = Arc::new(state);
    let router = common::router(Arc::clone(&state));
    (state, router)
}

/// A platform on `pool` with the Slack app the documented settings set up,
/// talking to the fake Slack at `base`.
fn platform(pool: &PgPool, base: &str) -> Router {
    platform_with_state(pool, base).1
}

fn query_param(url: &str, name: &str) -> Option<String> {
    url::Url::parse(url)
        .ok()?
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

fn binding_cookie(set_cookie: Option<&str>) -> TestResult<String> {
    Ok(set_cookie
        .ok_or("no Set-Cookie")?
        .split(';')
        .next()
        .unwrap_or_default()
        .to_owned())
}

/// Starts a flow at `route` as `headers`: Slack's address, and the browser's
/// binding cookie.
async fn start(
    router: &Router,
    route: &str,
    headers: &[(&str, &str)],
) -> TestResult<(String, String)> {
    let started = send(router, Method::GET, route, headers, None).await?;
    assert_eq!(started.status, StatusCode::OK, "{}", started.text()?);
    let url = started.json()?["authorizationUrl"]
        .as_str()
        .ok_or("no authorizationUrl")?
        .to_owned();
    Ok((url, binding_cookie(started.header("set-cookie"))?))
}

/// Slack sends the browser back to `callback` with `code`: where it lands.
async fn come_back(
    router: &Router,
    callback: &str,
    code: &str,
    authorization_url: &str,
    cookie: &str,
) -> TestResult<String> {
    let state = query_param(authorization_url, "state").ok_or("no state")?;
    let back = send(
        router,
        Method::GET,
        &format!("{callback}?code={code}&state={state}"),
        &[("cookie", cookie)],
        None,
    )
    .await?;
    assert_eq!(back.status, StatusCode::FOUND, "{}", back.text()?);
    Ok(back.header("location").ok_or("no redirect")?.to_owned())
}

async fn connection(pool: &PgPool, project: Uuid) -> TestResult<Option<(String, String, Value)>> {
    Ok(sqlx::query(
        r#"SELECT "workspaceProjectId", "authToken", "miscData" FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack' AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_optional(pool)
    .await?
    .map(|row| {
        Ok::<_, sqlx::Error>((
            row.try_get("workspaceProjectId")?,
            row.try_get("authToken")?,
            row.try_get("miscData")?,
        ))
    })
    .transpose()?)
}

async fn account(pool: &PgPool, project: Uuid, user: Uuid) -> TestResult<Option<(String, String)>> {
    Ok(sqlx::query(
        r#"SELECT "workspaceUserId", "authToken" FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "userId" = $2 AND "workspaceType" = 'Slack'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .bind(user)
    .fetch_optional(pool)
    .await?
    .map(|row| Ok::<_, sqlx::Error>((row.try_get("workspaceUserId")?, row.try_get("authToken")?)))
    .transpose()?)
}

fn decrypted(token: &str) -> TestResult<String> {
    Ok(
        ou_crypto::decrypt_strict(token, &PlatformConfig::default().encryption_secret)
            .ok_or("not encrypted with this secret")?,
    )
}

#[test]
fn the_manifest_served_is_the_one_the_docs_give() {
    assert_eq!(
        APP_MANIFEST, DOCS_MANIFEST,
        "rust/crates/ou-domain-platform/src/slack_app_manifest.json must be Docs/releasing/slack-app-manifest.json"
    );
}

#[test]
fn the_manifest_excludes_unused_group_dm_scopes() -> TestResult {
    let manifest: Value = serde_json::from_str(APP_MANIFEST)?;
    let bot_scopes: Vec<&str> = manifest
        .pointer("/oauth_config/scopes/bot")
        .and_then(Value::as_array)
        .ok_or("missing bot scopes")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let user_scopes: Vec<&str> = manifest
        .pointer("/oauth_config/scopes/user")
        .and_then(Value::as_array)
        .ok_or("missing user scopes")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let bot_events: Vec<&str> = manifest
        .pointer("/settings/event_subscriptions/bot_events")
        .and_then(Value::as_array)
        .ok_or("missing bot events")?
        .iter()
        .filter_map(Value::as_str)
        .collect();

    assert!(
        user_scopes.is_empty(),
        "manifest must request no user scopes"
    );
    for unused in ["mpim:read", "mpim:history", "mpim:write", "im:write"] {
        assert!(
            !bot_scopes.contains(&unused),
            "unused scope {unused} must not be requested"
        );
    }
    assert!(
        !bot_events.contains(&"message.mpim"),
        "unused event message.mpim must not be subscribed"
    );
    Ok(())
}

#[tokio::test]
async fn connect_slack_and_sign_in_with_slack_from_the_dashboard() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let slack = Arc::new(FakeSlackState::default());
    let forms = Arc::clone(&slack.forms);
    let base = fake_slack(Arc::clone(&slack)).await?;
    let router = platform(&pool, &base);
    let (project, admin, member) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    seed(&pool, project, admin, "ProjectAdmin").await?;
    seed(&pool, project, member, "ProjectMember").await?;
    let (project_id, admin_id, member_id) =
        (project.to_string(), admin.to_string(), member.to_string());
    let admin_headers = user_headers(&admin_id, &project_id);
    let member_headers = member_headers(&member_id, &project_id, "ProjectMember");
    let settings_page = format!("{SERVER}/dashboard/{project_id}/settings/slack-integration");
    let install_callback = format!("/api/slack/auth/{project_id}/{admin_id}");
    let sign_in_callback = format!("/api/slack/auth/{project_id}/{member_id}/user");

    // The manifest an admin pastes into Slack: the docs', with this server's address.
    let manifest = send(&router, Method::GET, "/api/slack/app-manifest", &[], None).await?;
    assert_eq!(manifest.status, StatusCode::OK, "{}", manifest.text()?);
    let expected: Value = serde_json::from_str(&DOCS_MANIFEST.replace("{{SERVER_URL}}", SERVER))?;
    assert_eq!(manifest.json()?, expected);
    assert_eq!(
        manifest.json()?["oauth_config"]["redirect_urls"],
        json!([format!("{SERVER}/api/slack/auth")])
    );

    // Signing in before the project is connected links nothing.
    let (url, cookie) = start(
        &router,
        "/api/slack/sign-in-url?from=user-settings",
        &member_headers,
    )
    .await?;
    let landed = come_back(&router, &sign_in_callback, "member-code", &url, &cookie).await?;
    assert_eq!(
        landed,
        format!(
            "{SERVER}/dashboard/{project_id}/user-settings/slack-integration?error=slack-not-installed"
        )
    );
    assert_eq!(account(&pool, project, member).await?, None);

    // A member without a role may not connect the project.
    let roleless_id = Uuid::new_v4().to_string();
    let refused = send(
        &router,
        Method::GET,
        "/api/slack/install-url",
        &common::member_headers(&roleless_id, &project_id, ""),
        None,
    )
    .await?;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        refused.json()?["message"],
        "You do not have permission to connect this project to Slack."
    );

    // The install asks Slack for the manifest's scopes, and comes back to this project and admin.
    let (url, cookie) = start(
        &router,
        "/api/slack/install-url?from=project-settings",
        &admin_headers,
    )
    .await?;
    assert!(
        url.starts_with("https://slack.com/oauth/v2/authorize?scope="),
        "{url}"
    );
    let bot_scopes = manifest_scopes("bot").join(",");
    assert!(bot_scopes.contains("channels:history"), "{bot_scopes}");
    assert_eq!(query_param(&url, "scope"), Some(bot_scopes));
    assert_eq!(query_param(&url, "user_scope"), None);
    assert_eq!(query_param(&url, "client_id").as_deref(), Some(CLIENT_ID));
    assert_eq!(
        query_param(&url, "redirect_uri"),
        Some(format!("{SERVER}{install_callback}"))
    );
    // A path that does not name whom the state was issued for is refused, and spends it.
    let landed = come_back(
        &router,
        &format!("/api/slack/auth/{project_id}/{member_id}"),
        "install-code",
        &url,
        &cookie,
    )
    .await?;
    assert_eq!(
        landed,
        format!("{SERVER}/dashboard/connect-return?provider=slack&error=link-invalid")
    );
    assert_eq!(connection(&pool, project).await?, None);
    let landed = come_back(&router, &install_callback, "install-code", &url, &cookie).await?;
    assert!(landed.ends_with("error=link-invalid"), "{landed}");

    // Installed: the project is connected to the workspace Slack named.
    let (url, cookie) = start(
        &router,
        "/api/slack/install-url?from=project-settings",
        &admin_headers,
    )
    .await?;
    let landed = come_back(&router, &install_callback, "install-code", &url, &cookie).await?;
    assert_eq!(landed, settings_page);
    let (workspace, token, misc) = connection(&pool, project)
        .await?
        .ok_or("the project is not connected")?;
    assert_eq!(workspace, "T1");
    assert_eq!(decrypted(&token)?, "xoxb-bot-token");
    assert_eq!(
        misc,
        json!({ "teamId": "T1", "teamName": "Acme", "botUserId": "UBOT" })
    );
    // Who installed it is linked to the Slack account Slack named, with no token of theirs.
    assert_eq!(
        account(&pool, project, admin).await?,
        Some(("UADMIN".to_owned(), String::new()))
    );
    // Installing immediately publishes the installer's Slack Home tab (#15851).
    let install_publishes = wait_for_publishes(&slack, 1).await?;
    assert_eq!(install_publishes.len(), 1);
    assert_eq!(
        install_publishes[0].authorization.as_deref(),
        Some("Bearer xoxb-bot-token")
    );
    assert_eq!(install_publishes[0].body["user_id"], json!("UADMIN"));
    assert_eq!(install_publishes[0].body["view"]["type"], json!("home"));
    assert_eq!(
        view_project_id(&install_publishes[0]).as_deref(),
        Some(project_id.as_str())
    );
    assert!(has_home_buttons(&install_publishes[0]));
    slack.clear_publishes();
    {
        let forms = forms
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (method, form) = forms
            .iter()
            .rev()
            .find(|(method, _)| method == "oauth.v2.access")
            .ok_or("no token request")?;
        assert_eq!(method, "oauth.v2.access");
        assert_eq!(form.get("client_id").map(String::as_str), Some(CLIENT_ID));
        assert_eq!(
            form.get("client_secret").map(String::as_str),
            Some(CLIENT_SECRET)
        );
        assert_eq!(form.get("code").map(String::as_str), Some("install-code"));
        assert_eq!(
            form.get("redirect_uri"),
            Some(&format!("{SERVER}{install_callback}"))
        );
    }

    // Another workspace never replaces the project's.
    let (url, cookie) = start(
        &router,
        "/api/slack/install-url?from=project-settings",
        &admin_headers,
    )
    .await?;
    let landed = come_back(
        &router,
        &install_callback,
        "other-workspace-code",
        &url,
        &cookie,
    )
    .await?;
    assert_eq!(landed, format!("{settings_page}?error=could-not-finish"));
    assert_eq!(
        connection(&pool, project)
            .await?
            .map(|(workspace, _, _)| workspace),
        Some("T1".to_owned())
    );

    // Whoever started an install is asked again when Slack sends the browser back.
    let (url, cookie) = start(
        &router,
        "/api/slack/install-url?from=project-settings",
        &member_headers,
    )
    .await?;
    sqlx::query(
        r#"DELETE FROM "TeamPermission" WHERE "projectId" = $1 AND "permission" = 'ProjectMember'"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let landed = come_back(
        &router,
        &format!("/api/slack/auth/{project_id}/{member_id}"),
        "other-workspace-code",
        &url,
        &cookie,
    )
    .await?;
    assert_eq!(landed, format!("{settings_page}?error=no-permission"));
    assert_eq!(
        connection(&pool, project)
            .await?
            .map(|(workspace, _, _)| workspace),
        Some("T1".to_owned())
    );

    // A member signs in with Slack: OpenID Connect, and their account is linked.
    let (url, cookie) = start(
        &router,
        "/api/slack/sign-in-url?from=user-settings",
        &member_headers,
    )
    .await?;
    assert!(
        url.starts_with(
            "https://slack.com/openid/connect/authorize?response_type=code&scope=openid%20profile%20email&"
        ),
        "{url}"
    );
    assert_eq!(query_param(&url, "client_id").as_deref(), Some(CLIENT_ID));
    assert_eq!(
        query_param(&url, "redirect_uri"),
        Some(format!("{SERVER}{sign_in_callback}"))
    );
    let landed = come_back(&router, &sign_in_callback, "member-code", &url, &cookie).await?;
    assert_eq!(
        landed,
        format!("{SERVER}/dashboard/{project_id}/user-settings/slack-integration")
    );
    let (slack_user, token) = account(&pool, project, member)
        .await?
        .ok_or("the member's account is not linked")?;
    assert_eq!(slack_user, "UMEMBER");
    assert_eq!(decrypted(&token)?, "xoxp-UMEMBER");
    // Signing in with Slack also publishes the member's Home tab (#15851).
    let sign_in_publishes = wait_for_publishes(&slack, 1).await?;
    assert_eq!(sign_in_publishes.len(), 1);
    assert_eq!(
        sign_in_publishes[0].authorization.as_deref(),
        Some("Bearer xoxb-bot-token")
    );
    assert_eq!(sign_in_publishes[0].body["user_id"], json!("UMEMBER"));
    assert_eq!(sign_in_publishes[0].body["view"]["type"], json!("home"));
    assert_eq!(
        view_project_id(&sign_in_publishes[0]).as_deref(),
        Some(project_id.as_str())
    );

    // An account of another workspace than the project's is refused, and changes nothing.
    let (url, cookie) = start(
        &router,
        "/api/slack/sign-in-url?from=member-onboarding",
        &member_headers,
    )
    .await?;
    let landed = come_back(&router, &sign_in_callback, "stranger-code", &url, &cookie).await?;
    assert_eq!(
        landed,
        format!(
            "{SERVER}/dashboard/{project_id}/user-settings/onboarding?error=slack-other-workspace"
        )
    );
    assert_eq!(
        account(&pool, project, member)
            .await?
            .map(|(slack_user, _)| slack_user),
        Some("UMEMBER".to_owned())
    );

    // A Connect button in Slack this server keeps no press of is answered as one that expired.
    let pressed = send(
        &router,
        Method::GET,
        "/api/slack/sign-in-url?from=user-settings&connect=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        &member_headers,
        None,
    )
    .await?;
    assert_eq!(pressed.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        pressed.json()?["message"],
        "This Connect button has expired or was already used. Press the button in Slack again."
    );
    Ok(())
}

/// A connection that Slack refuses leaves one line in the server's log, with Slack's own words
/// (#18630).
#[tokio::test]
async fn a_refused_slack_connection_says_why_in_the_log() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let base = fake_slack(Arc::new(FakeSlackState::default())).await?;
    let router = platform(&pool, &base);
    let (project, admin) = (Uuid::new_v4(), Uuid::new_v4());
    seed(&pool, project, admin, "ProjectAdmin").await?;
    let (project_id, admin_id) = (project.to_string(), admin.to_string());
    let headers = user_headers(&admin_id, &project_id);
    let log = ou_testkit::CapturedLog::default();
    let _listening = log.listen();
    for (sent_back, code, why) in [
        (
            "code=refused-code",
            "could-not-finish",
            "Slack refused the token request: invalid_code.",
        ),
        (
            "error=access_denied",
            "cancelled",
            "The provider answered with an error: access_denied",
        ),
        (
            "error=invalid_scope&error_description=Invalid%20permissions%20requested",
            "could-not-finish",
            "The provider answered with an error: invalid_scope (Invalid permissions requested)",
        ),
    ] {
        let (url, cookie) = start(&router, "/api/slack/install-url", &headers).await?;
        let state = query_param(&url, "state").ok_or("no state")?;
        let uri = format!("/api/slack/auth/{project_id}/{admin_id}?{sent_back}&state={state}");
        // The address works once.
        let used = "The connection state is unknown, expired, already used, issued for another flow, or brought back by another browser.";
        for (code, why) in [(code, why), ("link-invalid", used)] {
            let refused = refused_connection(&router, &log, (&uri, &cookie), code).await?;
            assert_eq!(
                refused,
                format!(
                    "INFO Connect callback refused: {why} error_code={code:?} provider=\"slack\""
                )
            );
        }
    }
    Ok(())
}

/// Issue #15851: both `install_callback` and `sign_in_callback` draw the linked Slack account's
/// Home tab via `views.publish`, and for a person connected in several projects of the same
/// workspace, the project they connected in is remembered in `WorkspaceHomeChoice` so later Home
/// openings open on it too (while a single-project connection writes no choice row).
#[tokio::test]
async fn slack_home_fills_in_after_connect_and_remembers_project_in_several() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let slack = Arc::new(FakeSlackState::default());
    let base = fake_slack(Arc::clone(&slack)).await?;
    let router = platform(&pool, &base);

    let (project_a, project_b) = (Uuid::new_v4(), Uuid::new_v4());
    let (admin, member) = (Uuid::new_v4(), Uuid::new_v4());
    seed_named(&pool, project_a, "Acme Production", admin, "ProjectAdmin").await?;
    seed_named(&pool, project_a, "Acme Production", member, "ProjectMember").await?;
    seed_named(&pool, project_b, "Acme Staging", admin, "ProjectAdmin").await?;
    seed_named(&pool, project_b, "Acme Staging", member, "ProjectMember").await?;

    let (pa_str, pb_str) = (project_a.to_string(), project_b.to_string());
    let (admin_str, member_str) = (admin.to_string(), member.to_string());

    // 1. Install in Project A (only 1 project in T1): publishes Home for UADMIN, remembers nothing.
    let (url, cookie) = start(
        &router,
        "/api/slack/install-url?from=project-settings",
        &user_headers(&admin_str, &pa_str),
    )
    .await?;
    come_back(
        &router,
        &format!("/api/slack/auth/{pa_str}/{admin_str}"),
        "install-code",
        &url,
        &cookie,
    )
    .await?;
    let publishes = wait_for_publishes(&slack, 1).await?;
    assert_eq!(publishes[0].body["user_id"], json!("UADMIN"));
    assert_eq!(
        view_project_id(&publishes[0]).as_deref(),
        Some(pa_str.as_str())
    );
    assert!(has_home_buttons(&publishes[0]));
    assert!(switcher_option_ids(&publishes[0]).is_empty());
    assert_eq!(
        get_chosen_project(&pool, "Slack", "UADMIN", &[project_a, project_b]).await,
        None
    );
    slack.clear_publishes();

    // 2. Sign in with Slack in Project A (only 1 project): publishes Home for UMEMBER, remembers nothing.
    let (url, cookie) = start(
        &router,
        "/api/slack/sign-in-url?from=user-settings",
        &member_headers(&member_str, &pa_str, "ProjectMember"),
    )
    .await?;
    come_back(
        &router,
        &format!("/api/slack/auth/{pa_str}/{member_str}/user"),
        "member-code",
        &url,
        &cookie,
    )
    .await?;
    let publishes = wait_for_publishes(&slack, 1).await?;
    assert_eq!(publishes[0].body["user_id"], json!("UMEMBER"));
    assert_eq!(
        view_project_id(&publishes[0]).as_deref(),
        Some(pa_str.as_str())
    );
    assert!(has_home_buttons(&publishes[0]));
    assert!(switcher_option_ids(&publishes[0]).is_empty());
    assert_eq!(
        get_chosen_project(&pool, "Slack", "UMEMBER", &[project_a, project_b]).await,
        None
    );
    slack.clear_publishes();

    // 3. Install Project B into the same workspace T1: UADMIN is now in 2 projects!
    //    Home shows Project B with Switch project menu offering Project A, and Project B is remembered.
    let (url, cookie) = start(
        &router,
        "/api/slack/install-url?from=project-settings",
        &user_headers(&admin_str, &pb_str),
    )
    .await?;
    come_back(
        &router,
        &format!("/api/slack/auth/{pb_str}/{admin_str}"),
        "install-code",
        &url,
        &cookie,
    )
    .await?;
    let publishes = wait_for_publishes(&slack, 1).await?;
    assert_eq!(publishes[0].body["user_id"], json!("UADMIN"));
    assert_eq!(
        view_project_id(&publishes[0]).as_deref(),
        Some(pb_str.as_str())
    );
    assert!(has_home_buttons(&publishes[0]));
    assert_eq!(switcher_option_ids(&publishes[0]), vec![pa_str.clone()]);
    assert_eq!(
        get_chosen_project(&pool, "Slack", "UADMIN", &[project_a, project_b]).await,
        Some(project_b)
    );
    // Later `app_home_opened` (no explicit chosen_project_id) opens on Project B.
    let reopened = resolve_home_member(&pool, None, ChatWorkspace::Slack("T1"), "UADMIN", None)
        .await
        .map_err(|r| format!("unexpected refusal: {r:?}"))?;
    assert_eq!(reopened.member.project_id, project_b);
    assert!(reopened.is_in_several_projects);
    slack.clear_publishes();

    // 4. Sign in UMEMBER to Project B: UMEMBER is now in 2 projects!
    //    Home shows Project B with Switch project menu offering Project A, and Project B is remembered.
    let (url, cookie) = start(
        &router,
        "/api/slack/sign-in-url?from=user-settings",
        &member_headers(&member_str, &pb_str, "ProjectMember"),
    )
    .await?;
    come_back(
        &router,
        &format!("/api/slack/auth/{pb_str}/{member_str}/user"),
        "member-code",
        &url,
        &cookie,
    )
    .await?;
    let publishes = wait_for_publishes(&slack, 1).await?;
    assert_eq!(publishes[0].body["user_id"], json!("UMEMBER"));
    assert_eq!(
        view_project_id(&publishes[0]).as_deref(),
        Some(pb_str.as_str())
    );
    assert!(has_home_buttons(&publishes[0]));
    assert_eq!(switcher_option_ids(&publishes[0]), vec![pa_str.clone()]);
    assert_eq!(
        get_chosen_project(&pool, "Slack", "UMEMBER", &[project_a, project_b]).await,
        Some(project_b)
    );
    let reopened = resolve_home_member(&pool, None, ChatWorkspace::Slack("T1"), "UMEMBER", None)
        .await
        .map_err(|r| format!("unexpected refusal: {r:?}"))?;
    assert_eq!(reopened.member.project_id, project_b);
    slack.clear_publishes();

    // 5. Re-signing in UMEMBER to Project A updates the remembered choice cleanly (upsert).
    tokio::time::sleep(Duration::from_millis(15)).await;
    let (url, cookie) = start(
        &router,
        "/api/slack/sign-in-url?from=user-settings",
        &member_headers(&member_str, &pa_str, "ProjectMember"),
    )
    .await?;
    come_back(
        &router,
        &format!("/api/slack/auth/{pa_str}/{member_str}/user"),
        "member-code",
        &url,
        &cookie,
    )
    .await?;
    let publishes = wait_for_publishes(&slack, 1).await?;
    assert_eq!(
        view_project_id(&publishes[0]).as_deref(),
        Some(pa_str.as_str())
    );
    assert_eq!(switcher_option_ids(&publishes[0]), vec![pb_str.clone()]);
    let reopened = resolve_home_member(&pool, None, ChatWorkspace::Slack("T1"), "UMEMBER", None)
        .await
        .map_err(|r| format!("unexpected refusal: {r:?}"))?;
    assert_eq!(reopened.member.project_id, project_a);
    Ok(())
}

/// Issue #15851: refreshing the Home tab runs detached from the OAuth redirect and never holds up
/// the browser or fails the connection when Slack is slow or rejects `views.publish`.
#[tokio::test]
async fn slack_home_refresh_is_detached_and_never_fails_or_delays_connect() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let slack = Arc::new(FakeSlackState::default());
    slack.publish_delay_ms.store(4_000, Ordering::SeqCst);
    slack.fail_publish.store(true, Ordering::SeqCst);
    let base = fake_slack(Arc::clone(&slack)).await?;
    let router = platform(&pool, &base);

    let (project, admin, member) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    seed(&pool, project, admin, "ProjectAdmin").await?;
    seed(&pool, project, member, "ProjectMember").await?;
    let (pid, admin_id, member_id) = (project.to_string(), admin.to_string(), member.to_string());

    let (url, cookie) = start(
        &router,
        "/api/slack/install-url?from=project-settings",
        &user_headers(&admin_id, &pid),
    )
    .await?;
    let t0 = Instant::now();
    let landed = come_back(
        &router,
        &format!("/api/slack/auth/{pid}/{admin_id}"),
        "install-code",
        &url,
        &cookie,
    )
    .await?;
    assert!(
        t0.elapsed() < Duration::from_secs(3),
        "install redirect waited on views.publish ({:?})",
        t0.elapsed()
    );
    assert_eq!(
        landed,
        format!("{SERVER}/dashboard/{pid}/settings/slack-integration")
    );
    assert!(connection(&pool, project).await?.is_some());

    let (url, cookie) = start(
        &router,
        "/api/slack/sign-in-url?from=user-settings",
        &member_headers(&member_id, &pid, "ProjectMember"),
    )
    .await?;
    let t1 = Instant::now();
    let landed = come_back(
        &router,
        &format!("/api/slack/auth/{pid}/{member_id}/user"),
        "member-code",
        &url,
        &cookie,
    )
    .await?;
    assert!(
        t1.elapsed() < Duration::from_secs(3),
        "sign-in redirect waited on views.publish ({:?})",
        t1.elapsed()
    );
    assert_eq!(
        landed,
        format!("{SERVER}/dashboard/{pid}/user-settings/slack-integration")
    );
    assert!(account(&pool, project, member).await?.is_some());

    // Both detached `views.publish` calls still reach Slack despite failing.
    let publishes = wait_for_publishes(&slack, 2).await?;
    assert!(publishes
        .iter()
        .any(|p| p.body["user_id"] == json!("UADMIN")));
    assert!(publishes
        .iter()
        .any(|p| p.body["user_id"] == json!("UMEMBER")));
    Ok(())
}

/// Issue #14738: Slack Enterprise Grid OAuth install (`is_enterprise_install`, paginated
/// `auth.teams.list`, `defaultWorkspaceId`), reinstall preserving default/`channelCache`/
/// `removedWorkspaces`, single-workspace -> org upgrade via `auth.test` (stamping `teamId`),
/// unrelated workspace refusal, and sign-in one-time workspace refresh.
#[tokio::test]
async fn slack_enterprise_grid_install_upgrade_reinstall_and_signin_refresh() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let slack = Arc::new(FakeSlackState::default());
    *slack.org_teams.lock().unwrap_or_else(|p| p.into_inner()) = vec![
        ("TWEST".to_owned(), "West".to_owned()),
        ("TEAST".to_owned(), "East".to_owned()),
    ];
    slack
        .auth_test_by_token
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(
            "xoxb-legacy-ws".to_owned(),
            ("TLEGACY".to_owned(), "E0GRID".to_owned()),
        );
    slack
        .auth_test_by_token
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(
            "xoxb-other-org".to_owned(),
            ("TOTHER".to_owned(), "E9OTHER".to_owned()),
        );
    let base = fake_slack(Arc::clone(&slack)).await?;
    let router = platform(&pool, &base);

    // 1. Fresh Enterprise Grid install: paginated auth.teams.list -> default is alphabetically first ("East" / TEAST).
    let (project, admin, member) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    seed(&pool, project, admin, "ProjectAdmin").await?;
    seed(&pool, project, member, "ProjectMember").await?;
    let (pid, admin_id, member_id) = (project.to_string(), admin.to_string(), member.to_string());

    let (url, cookie) = start(
        &router,
        "/api/slack/install-url?from=project-settings",
        &user_headers(&admin_id, &pid),
    )
    .await?;
    let landed = come_back(
        &router,
        &format!("/api/slack/auth/{pid}/{admin_id}"),
        "org-install-code",
        &url,
        &cookie,
    )
    .await?;
    assert_eq!(
        landed,
        format!("{SERVER}/dashboard/{pid}/settings/slack-integration")
    );
    let (ws_id, _, misc) = connection(&pool, project)
        .await?
        .ok_or("org connection missing")?;
    assert_eq!(ws_id, "E0GRID");
    assert_eq!(misc["isEnterpriseInstall"], json!(true));
    assert_eq!(misc["enterpriseId"], json!("E0GRID"));
    assert_eq!(misc["enterpriseName"], json!("Acme Enterprise"));
    assert_eq!(misc["defaultWorkspaceId"], json!("TEAST"));
    assert_eq!(
        misc["workspaces"],
        json!([
            { "id": "TWEST", "name": "West" },
            { "id": "TEAST", "name": "East" }
        ])
    );
    assert!(misc["workspacesReadAt"].as_str().is_some());

    // 2. Re-install same org after changing default to TWEST, adding channelCache, and removing TEAST:
    //    default stays TWEST, channelCache preserved, TEAST remembered in removedWorkspaces.
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = "miscData" || jsonb_build_object(
               'defaultWorkspaceId', 'TWEST',
               'channelCache', jsonb_build_object('ops', jsonb_build_object('id', 'C1', 'name', 'ops', 'teamId', 'TWEST'))
           )
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack'"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    *slack.org_teams.lock().unwrap_or_else(|p| p.into_inner()) =
        vec![("TWEST".to_owned(), "West".to_owned())];
    let (url, cookie) = start(
        &router,
        "/api/slack/install-url?from=project-settings",
        &user_headers(&admin_id, &pid),
    )
    .await?;
    let landed = come_back(
        &router,
        &format!("/api/slack/auth/{pid}/{admin_id}"),
        "org-install-code",
        &url,
        &cookie,
    )
    .await?;
    assert_eq!(
        landed,
        format!("{SERVER}/dashboard/{pid}/settings/slack-integration")
    );
    let (_, _, misc) = connection(&pool, project)
        .await?
        .ok_or("org connection missing after reinstall")?;
    assert_eq!(misc["defaultWorkspaceId"], json!("TWEST"));
    assert_eq!(misc["channelCache"]["ops"]["id"], json!("C1"));
    assert_eq!(
        misc["removedWorkspaces"],
        json!([{ "id": "TEAST", "name": "East" }])
    );

    // 3. Sign-in with Slack from newly-added workspace TNEW (not in stored workspaces yet, ID token
    //    has no enterprise_id): refreshes auth.teams.list once, finds TNEW, and succeeds!
    *slack.org_teams.lock().unwrap_or_else(|p| p.into_inner()) = vec![
        ("TWEST".to_owned(), "West".to_owned()),
        ("TNEW".to_owned(), "New Workspace".to_owned()),
    ];
    let (url, cookie) = start(
        &router,
        "/api/slack/sign-in-url?from=user-settings",
        &member_headers(&member_id, &pid, "ProjectMember"),
    )
    .await?;
    let landed = come_back(
        &router,
        &format!("/api/slack/auth/{pid}/{member_id}/user"),
        "new-org-ws-code",
        &url,
        &cookie,
    )
    .await?;
    assert_eq!(
        landed,
        format!("{SERVER}/dashboard/{pid}/user-settings/slack-integration")
    );
    assert_eq!(
        account(&pool, project, member).await?.map(|(id, _)| id),
        Some("UNEWWS".to_owned())
    );

    // Stranger from T9 (not in refreshed list) is still refused with SlackOtherWorkspace.
    let (url, cookie) = start(
        &router,
        "/api/slack/sign-in-url?from=user-settings",
        &member_headers(&member_id, &pid, "ProjectMember"),
    )
    .await?;
    let landed = come_back(
        &router,
        &format!("/api/slack/auth/{pid}/{member_id}/user"),
        "stranger-code",
        &url,
        &cookie,
    )
    .await?;
    assert!(
        landed.contains("error=slack-other-workspace"),
        "stranger must be refused: {landed}"
    );

    // 4. Upgrade single workspace TLEGACY (no enterpriseId in miscData) -> E0GRID via auth.test!
    let (project_legacy, admin_legacy) = (Uuid::new_v4(), Uuid::new_v4());
    seed(&pool, project_legacy, admin_legacy, "ProjectAdmin").await?;
    let encrypted_legacy = ou_crypto::encrypt(
        "xoxb-legacy-ws",
        &PlatformConfig::default().encryption_secret,
    );
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "workspaceType",
               "workspaceProjectId", "authToken", "miscData"
           ) VALUES ($1, NOW(), NOW(), 1, $2, 'Slack', 'TLEGACY', $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_legacy)
    .bind(encrypted_legacy)
    .bind(json!({
        "teamId": "TLEGACY",
        "teamName": "Legacy Workspace",
        "botUserId": "UOLD",
        "channelCache": {
            "alerts": { "id": "CALERTS", "name": "alerts" }
        }
    }))
    .execute(&pool)
    .await?;
    let (pid_leg, admin_leg_id) = (project_legacy.to_string(), admin_legacy.to_string());
    let (url, cookie) = start(
        &router,
        "/api/slack/install-url?from=project-settings",
        &user_headers(&admin_leg_id, &pid_leg),
    )
    .await?;
    let landed = come_back(
        &router,
        &format!("/api/slack/auth/{pid_leg}/{admin_leg_id}"),
        "org-install-code",
        &url,
        &cookie,
    )
    .await?;
    assert_eq!(
        landed,
        format!("{SERVER}/dashboard/{pid_leg}/settings/slack-integration")
    );
    let (ws_id, _, misc) = connection(&pool, project_legacy)
        .await?
        .ok_or("upgraded connection missing")?;
    assert_eq!(ws_id, "E0GRID");
    assert_eq!(misc["defaultWorkspaceId"], json!("TLEGACY"));
    assert_eq!(misc["channelCache"]["alerts"]["teamId"], json!("TLEGACY"));

    // 5. Refuse upgrading an unrelated workspace TOTHER (auth.test says E9OTHER != E0GRID).
    let (project_other, admin_other) = (Uuid::new_v4(), Uuid::new_v4());
    seed(&pool, project_other, admin_other, "ProjectAdmin").await?;
    let encrypted_other = ou_crypto::encrypt(
        "xoxb-other-org",
        &PlatformConfig::default().encryption_secret,
    );
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "workspaceType",
               "workspaceProjectId", "authToken", "miscData"
           ) VALUES ($1, NOW(), NOW(), 1, $2, 'Slack', 'TOTHER', $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_other)
    .bind(encrypted_other)
    .bind(json!({ "teamId": "TOTHER", "teamName": "Other" }))
    .execute(&pool)
    .await?;
    let (pid_other, admin_other_id) = (project_other.to_string(), admin_other.to_string());
    let (url, cookie) = start(
        &router,
        "/api/slack/install-url?from=project-settings",
        &user_headers(&admin_other_id, &pid_other),
    )
    .await?;
    let landed = come_back(
        &router,
        &format!("/api/slack/auth/{pid_other}/{admin_other_id}"),
        "org-install-code",
        &url,
        &cookie,
    )
    .await?;
    assert!(
        landed.contains("error=could-not-finish"),
        "unrelated workspace must be refused: {landed}"
    );
    let (still_ws, _, _) = connection(&pool, project_other)
        .await?
        .ok_or("unrelated connection missing")?;
    assert_eq!(still_ws, "TOTHER");
    Ok(())
}

/// A message that somebody pinned in Slack before their account was connected is saved as a note
/// as soon as it is, by them: they are told so where they pinned it, and the thread is told too.
/// One that was saved meanwhile, or is gone, is not, and they are told that.
#[tokio::test]
async fn a_message_pinned_before_connecting_is_saved_once_connected() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let slack = Arc::new(FakeSlackState::default());
    if let Ok(mut message) = slack.message.lock() {
        *message = json!({ "ts": "1700000500.000001", "bot_id": "B0CI", "username": "CI",
            "text": "Deploy *rolled back*" });
    }
    let base = fake_slack(Arc::clone(&slack)).await?;
    let (state, router) = platform_with_state(&pool, &base);
    let [project, admin, member, incident_state, severity, incident] =
        [(); 6].map(|()| Uuid::new_v4());
    seed(&pool, project, admin, "ProjectAdmin").await?;
    seed(&pool, project, member, "ProjectMember").await?;
    for row in [
        format!(
            r#""IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order",
                "isCreatedState") VALUES ('{incident_state}', 1, '{project}', 'Created', 'created',
                '#ef4444', 1, TRUE)"#
        ),
        format!(
            r#""IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('{severity}', 1, '{project}', 'Critical', 'critical', '#dc2626', 1)"#
        ),
        format!(
            r#""Incident" ("_id", "version", "projectId", "title", "slug", "incidentNumber",
                "incidentNumberWithPrefix", "currentIncidentStateId", "incidentSeverityId")
               VALUES ('{incident}', 1, '{project}', 'Checkout is down', 'checkout', 7, 'INC-7',
                '{incident_state}', '{severity}')"#
        ),
    ] {
        let row = format!("INSERT INTO {row}");
        sqlx::query(sqlx::AssertSqlSafe(row)).execute(&pool).await?;
    }
    let (project_id, admin_id, member_id) =
        (project.to_string(), admin.to_string(), member.to_string());
    let install = "/api/slack/install-url?from=project-settings";
    let headers = user_headers(&admin_id, &project_id);
    let (url, cookie) = start(&router, install, &headers).await?;
    let installed = format!("/api/slack/auth/{project_id}/{admin_id}");
    come_back(&router, &installed, "install-code", &url, &cookie).await?;

    for (ts, pressed, told) in [
        (
            "1700000500.000001",
            "done",
            "You saved the message as a private note on Incident INC-7",
        ),
        (
            "1700000500.000001",
            "answered",
            "This message is already saved as a note on Incident INC-7",
        ),
        (
            "1700000400.000001",
            "answered",
            "The message is no longer there, so nothing was saved.",
        ),
    ] {
        let asked = WorkspaceConnectRequestData {
            workspace_type: "Slack".to_owned(),
            project_id: project_id.clone(),
            workspace_user_id: "UMEMBER".to_owned(),
            purpose: "save the message you pinned as a private note on this incident".to_owned(),
            pending_action: Some(WorkspacePendingAction {
                kind: WorkspacePendingActionKind::SavePrivateNote,
                event_type: "Incident".to_owned(),
                event_id: incident.to_string(),
                message: Some(WorkspacePendingMessage {
                    channel_id: "C0INC7".to_owned(),
                    message_id: ts.to_owned(),
                    team_id: None,
                }),
                public_note_approval: None,
            }),
            again: None,
            slack: Some(WorkspaceConnectRequestSlackPlace {
                team_id: Some("T1".to_owned()),
                channel_id: Some("C0INC7".to_owned()),
                thread_ts: None,
                response_url: None,
                direct_message_channel_id: None,
            }),
            teams: None,
        };
        let token = create_connect_request(state.workspace_cache.as_ref(), Utc::now(), asked)
            .await
            .map_err(|error| format!("no request to connect: {error}"))?;
        let sign_in = format!("/api/slack/sign-in-url?connect={token}");
        let headers = member_headers(&member_id, &project_id, "ProjectMember");
        let (url, cookie) = start(&router, &sign_in, &headers).await?;
        let signed_in = format!("/api/slack/auth/{project_id}/{member_id}/user");
        let landed = come_back(&router, &signed_in, "member-code", &url, &cookie).await?;
        assert_eq!(
            query_param(&landed, "pressed").as_deref(),
            Some(pressed),
            "{landed}"
        );
        let answers = slack.ephemeral_posts();
        let answer = answers.last().ok_or("no answer")?;
        assert_eq!(
            (&answer["channel"], &answer["user"]),
            (&json!("C0INC7"), &json!("UMEMBER"))
        );
        let text = answer["text"].as_str().unwrap_or_default();
        assert_eq!(
            text.strip_prefix("Your Slack account is connected to OneUptime. "),
            Some(told)
        );
    }

    let notes: Vec<(String, Option<Uuid>, Option<String>, Value)> = sqlx::query_as(
        r#"SELECT "note", "createdByUserId", "postedFromSlackMessageId", "savedFromChatMessage"
           FROM "IncidentInternalNote" WHERE "incidentId" = $1"#,
    )
    .bind(incident)
    .fetch_all(&pool)
    .await?;
    let from = json!({
        "workspaceType": "Slack", "authorName": "CI", "postedAt": "2023-11-14T22:21:40.000Z",
    });
    assert_eq!(
        notes,
        [(
            "Deploy **rolled back**".to_owned(),
            Some(member),
            Some("C0INC7:1700000500.000001".to_owned()),
            from
        )]
    );
    let posts = slack.posts.lock().map(|posts| posts.clone());
    let posts = posts.map_err(|_| "no posts")?;
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0]["thread_ts"], "1700000500.000001");
    let link = format!("/dashboard/{project}/incidents/{incident}|Incident INC-7>.");
    let text = posts[0]["text"].as_str().unwrap_or_default();
    assert!(
        text.starts_with("✅ Saved as a *private note* on <"),
        "{text}"
    );
    assert!(text.ends_with(&link), "{text}");
    Ok(())
}

#[tokio::test]
async fn slack_connect_request_completes_pending_acknowledge_and_enforces_single_use_and_account_match(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let slack = Arc::new(FakeSlackState::default());
    let base = fake_slack(Arc::clone(&slack)).await?;
    let (state, router) = platform_with_state(&pool, &base);
    let (project, other_project, admin, member) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    seed(&pool, project, admin, "ProjectAdmin").await?;
    seed(&pool, project, member, "ProjectMember").await?;
    let (project_id, admin_id, member_id) =
        (project.to_string(), admin.to_string(), member.to_string());
    let admin_headers = user_headers(&admin_id, &project_id);
    let member_hdrs = member_headers(&member_id, &project_id, "ProjectMember");

    // Connect the project to Slack workspace T1 first.
    let (install_url, install_cookie) = start(
        &router,
        "/api/slack/install-url?from=project-settings",
        &admin_headers,
    )
    .await?;
    let installed = come_back(
        &router,
        &format!("/api/slack/auth/{project_id}/{admin_id}"),
        "install-code",
        &install_url,
        &install_cookie,
    )
    .await?;
    assert!(!installed.contains("error="), "{installed}");

    // Seed Incident states (Created order 1, Acknowledged order 2), severity, and open Incident.
    let created_state_id = Uuid::new_v4();
    let ack_state_id = Uuid::new_v4();
    let severity_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color",
               "order", "isCreatedState", "isAcknowledgedState", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Created', $3, '#ef4444', 1, true, false, NOW(), NOW()),
                  ($4, 1, $2, 'Acknowledged', $5, '#f59e0b', 2, false, true, NOW(), NOW())"#,
    )
    .bind(created_state_id)
    .bind(project)
    .bind(format!("is-created-{}", created_state_id.simple()))
    .bind(ack_state_id)
    .bind(format!("is-ack-{}", ack_state_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color",
               "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Critical', $3, '#dc2626', 1, NOW(), NOW())"#,
    )
    .bind(severity_id)
    .bind(project)
    .bind(format!("isev-{}", severity_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'API latency spike', $3, $4, $5, NOW(), NOW())"#,
    )
    .bind(incident_id)
    .bind(project)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(created_state_id)
    .bind(severity_id)
    .execute(&pool)
    .await?;

    // 1. Expired and wrong-project ?connect= tokens are rejected with 400 CONNECT_REQUEST_GONE_MESSAGE.
    let expired_token = create_connect_request(
        state.workspace_cache.as_ref(),
        Utc::now() - ChronoDuration::minutes(31),
        WorkspaceConnectRequestData {
            workspace_type: "Slack".to_owned(),
            project_id: project_id.clone(),
            workspace_user_id: "UMEMBER".to_owned(),
            purpose: "acknowledge this incident".to_owned(),
            pending_action: None,
            again: None,
            slack: None,
            teams: None,
        },
    )
    .await
    .map_err(|e| format!("create expired request: {e}"))?;
    let expired_res = send(
        &router,
        Method::GET,
        &format!("/api/slack/sign-in-url?connect={expired_token}"),
        &member_hdrs,
        None,
    )
    .await?;
    assert_eq!(expired_res.status, StatusCode::BAD_REQUEST);
    assert!(
        expired_res.text()?.contains(CONNECT_REQUEST_GONE_MESSAGE),
        "expired connect token should return CONNECT_REQUEST_GONE_MESSAGE"
    );

    let other_project_token = create_connect_request(
        state.workspace_cache.as_ref(),
        Utc::now(),
        WorkspaceConnectRequestData {
            workspace_type: "Slack".to_owned(),
            project_id: other_project.to_string(),
            workspace_user_id: "UMEMBER".to_owned(),
            purpose: "acknowledge this incident".to_owned(),
            pending_action: None,
            again: None,
            slack: None,
            teams: None,
        },
    )
    .await
    .map_err(|e| format!("create other-project request: {e}"))?;
    let other_proj_res = send(
        &router,
        Method::GET,
        &format!("/api/slack/sign-in-url?connect={other_project_token}"),
        &member_hdrs,
        None,
    )
    .await?;
    assert_eq!(other_proj_res.status, StatusCode::BAD_REQUEST);
    assert!(other_proj_res
        .text()?
        .contains(CONNECT_REQUEST_GONE_MESSAGE));

    // 2. Valid ?connect= request with pending Acknowledge action.
    let connect_token = create_connect_request(
        state.workspace_cache.as_ref(),
        Utc::now(),
        WorkspaceConnectRequestData {
            workspace_type: "Slack".to_owned(),
            project_id: project_id.clone(),
            workspace_user_id: "UMEMBER".to_owned(),
            purpose: "acknowledge this incident".to_owned(),
            pending_action: Some(WorkspacePendingAction {
                kind: WorkspacePendingActionKind::Acknowledge,
                event_type: "Incident".to_owned(),
                event_id: incident_id.to_string(),
                message: None,
                public_note_approval: None,
            }),
            again: None,
            slack: Some(WorkspaceConnectRequestSlackPlace {
                team_id: Some("T1".to_owned()),
                channel_id: Some("C12345".to_owned()),
                thread_ts: None,
                response_url: None,
                direct_message_channel_id: None,
            }),
            teams: None,
        },
    )
    .await
    .map_err(|e| format!("create valid request: {e}"))?;

    // 3. Signing in with a different Slack user (UOTHER != UMEMBER) is refused BEFORE saving
    //    any account link and leaves the connect token unspent.
    let sign_in_callback = format!("/api/slack/auth/{project_id}/{member_id}/user");
    let (wrong_user_url, wrong_user_cookie) = start(
        &router,
        &format!("/api/slack/sign-in-url?connect={connect_token}"),
        &member_hdrs,
    )
    .await?;
    let wrong_user_landed = come_back(
        &router,
        &sign_in_callback,
        "other-member-code",
        &wrong_user_url,
        &wrong_user_cookie,
    )
    .await?;
    assert!(
        wrong_user_landed.contains("error=slack-other-account"),
        "wrong Slack user must redirect with error=slack-other-account, got: {wrong_user_landed}"
    );
    assert!(
        account(&pool, project, member).await?.is_none(),
        "wrong Slack user must not save any WorkspaceUserAuthToken"
    );

    // 4. Signing in with the matching Slack user (UMEMBER) links the account, spends the token,
    //    executes the pending Acknowledge action, posts an ephemeral reply, and redirects with pressed=done.
    let (good_url, good_cookie) = start(
        &router,
        &format!("/api/slack/sign-in-url?connect={connect_token}"),
        &member_hdrs,
    )
    .await?;
    let good_landed = come_back(
        &router,
        &sign_in_callback,
        "member-code",
        &good_url,
        &good_cookie,
    )
    .await?;
    assert_eq!(
        query_param(&good_landed, "pressed").as_deref(),
        Some("done"),
        "expected pressed=done in redirect: {good_landed}"
    );
    assert_eq!(
        query_param(&good_landed, "slackChannel").as_deref(),
        Some("C12345")
    );
    assert_eq!(
        query_param(&good_landed, "slackTeam").as_deref(),
        Some("T1")
    );
    let (linked_user, _) = account(&pool, project, member)
        .await?
        .ok_or("member Slack account link missing")?;
    assert_eq!(linked_user, "UMEMBER");

    let timeline_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentStateTimeline"
           WHERE "projectId" = $1 AND "incidentId" = $2 AND "incidentStateId" = $3
             AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .bind(incident_id)
    .bind(ack_state_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        timeline_count, 1,
        "pending Acknowledge action must insert an IncidentStateTimeline row"
    );

    let ephemerals = slack.ephemeral_posts();
    assert_eq!(
        ephemerals.len(),
        1,
        "expected 1 ephemeral confirmation post"
    );
    assert_eq!(ephemerals[0]["channel"], "C12345");
    assert_eq!(ephemerals[0]["user"], "UMEMBER");
    assert_eq!(
        ephemerals[0]["text"],
        "Your Slack account is connected to OneUptime. You acknowledged Incident"
    );
    let blocks = ephemerals[0]["blocks"].to_string();
    assert!(
        blocks.contains(&incident_id.to_string()),
        "the answer links to the incident: {blocks}"
    );

    // 5. Replaying the already-spent connect token fails with 400 CONNECT_REQUEST_GONE_MESSAGE.
    let replay = send(
        &router,
        Method::GET,
        &format!("/api/slack/sign-in-url?connect={connect_token}"),
        &member_hdrs,
        None,
    )
    .await?;
    assert_eq!(replay.status, StatusCode::BAD_REQUEST);
    assert!(replay.text()?.contains(CONNECT_REQUEST_GONE_MESSAGE));
    Ok(())
}

/// Every Slack Web API method called from server sources has its required bot OAuth scope(s)
/// declared in `slack_app_manifest.json` (Node's `SlackAppManifestGuard.test.ts`).
#[test]
fn every_slack_api_method_in_sources_has_a_bot_scope_in_the_manifest() -> TestResult {
    let crates_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("crates dir")?;
    let sources = [
        "ou-notifications/src/slack/client.rs",
        "ou-notifications/src/workspace_user_groups/slack.rs",
        "ou-notifications/src/workspace_ask_to_connect.rs",
        "ou-domain-platform/src/slack_connect.rs",
    ];
    let prefixes = [
        "auth.",
        "chat.",
        "conversations.",
        "files.",
        "reactions.",
        "team.",
        "usergroups.",
        "users.",
        "views.",
        "bots.",
        "oauth.",
    ];
    let mut methods = BTreeSet::new();
    for rel in sources {
        let content = fs::read_to_string(crates_root.join(rel))?;
        let prod = content
            .split("\n#[cfg(test)]\nmod ")
            .next()
            .unwrap_or(&content);
        for line in prod.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            for prefix in prefixes {
                let mut pos = 0;
                while let Some(idx) = trimmed[pos..].find(prefix) {
                    let start = pos + idx;
                    let before = trimmed[..start].chars().next_back();
                    if matches!(before, Some('"' | '/')) {
                        let rest = &trimmed[start..];
                        let end = rest
                            .find(|ch: char| {
                                !(ch.is_ascii_alphanumeric() || ch == '.' || ch == '_')
                            })
                            .unwrap_or(rest.len());
                        if rest.as_bytes().get(end) == Some(&b'"') {
                            methods.insert(rest[..end].to_owned());
                        }
                    }
                    pos = start + prefix.len();
                }
            }
        }
    }
    assert!(
        methods.len() >= 20,
        "expected >= 20 Slack Web API methods, found {}",
        methods.len()
    );
    let scopes: BTreeSet<String> = manifest_scopes("bot").into_iter().collect();
    let mut problems = Vec::new();
    for method in &methods {
        let required: &[&str] = match method.as_str() {
            "auth.test" | "auth.teams.list" | "oauth.v2.access" | "views.open"
            | "views.publish" | "views.update" => &[],
            "chat.postMessage" | "chat.postEphemeral" | "chat.update" | "chat.delete" => {
                &["chat:write"]
            }
            "conversations.create" | "conversations.archive" | "conversations.setTopic" => {
                &["channels:manage", "groups:write"]
            }
            "conversations.invite" => {
                &["channels:manage", "channels:write.invites", "groups:write"]
            }
            "conversations.join" => &["channels:join"],
            "conversations.info" | "conversations.list" | "conversations.members" => {
                &["channels:read", "groups:read", "im:read"]
            }
            "conversations.history" | "conversations.replies" => {
                &["channels:history", "groups:history", "im:history"]
            }
            "files.getUploadURLExternal" | "files.completeUploadExternal" => &["files:write"],
            "usergroups.list" | "usergroups.users.list" => &["usergroups:read"],
            "usergroups.create"
            | "usergroups.enable"
            | "usergroups.disable"
            | "usergroups.users.update" => &["usergroups:write"],
            "users.info" | "users.list" => &["users:read"],
            "users.lookupByEmail" => &["users:read.email"],
            unknown => {
                problems.push(format!("unmapped Slack API method: {unknown}"));
                continue;
            }
        };
        for scope in required {
            if !scopes.contains(*scope) {
                problems.push(format!("{method} requires bot scope {scope}"));
            }
        }
    }
    assert_eq!(problems, Vec::<String>::new());
    Ok(())
}
