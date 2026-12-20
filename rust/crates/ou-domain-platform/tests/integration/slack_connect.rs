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
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::common::{member_headers, send, user_headers, TestResult};
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_config::EnvSource;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::slack_connect::{manifest_scopes, SlackConnectApp, APP_MANIFEST};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_notifications::chat_members::ChatWorkspace;
use ou_notifications::slack_home::{get_chosen_project, resolve_home_member};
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
}

impl FakeSlackState {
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
    let deadline = Instant::now() + Duration::from_secs(5);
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

/// `oauth.v2.access`: the install of the app into workspace T1, or another.
async fn oauth_access(State(slack): State<Arc<FakeSlackState>>, body: String) -> Json<Value> {
    let form = form_of(&body);
    remember(&slack.forms, "oauth.v2.access", &form);
    let team = match form.get("code").map(String::as_str) {
        Some("install-code") => json!({ "id": "T1", "name": "Acme" }),
        Some("other-workspace-code") => json!({ "id": "T2", "name": "Elsewhere" }),
        _ => return Json(json!({ "ok": false, "error": "invalid_code" })),
    };
    Json(json!({
        "ok": true,
        "access_token": "xoxb-bot-token",
        "token_type": "bot",
        "scope": "commands,chat:write",
        "bot_user_id": "UBOT",
        "app_id": "A1",
        "team": team,
        "enterprise": null,
        "authed_user": { "id": "UADMIN" },
        "is_enterprise_install": false,
    }))
}

/// `openid.connect.token`: a person of workspace T1 signed in, or of another.
async fn openid_token(State(slack): State<Arc<FakeSlackState>>, body: String) -> Json<Value> {
    let form = form_of(&body);
    remember(&slack.forms, "openid.connect.token", &form);
    let (team, user) = match form.get("code").map(String::as_str) {
        Some("member-code") => ("T1", "UMEMBER"),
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

async fn fake_slack(slack: Arc<FakeSlackState>) -> TestResult<String> {
    let app = Router::new()
        .route("/api/oauth.v2.access", post(oauth_access))
        .route("/api/openid.connect.token", post(openid_token))
        .route("/api/views.publish", post(views_publish))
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
/// talking to the fake Slack at `base`.
fn platform(pool: &PgPool, base: &str) -> Router {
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
        Arc::new(InMemoryHealthProbe::default()),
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
    common::router(Arc::new(state))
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
        (
            row.get("workspaceProjectId"),
            row.get("authToken"),
            row.get("miscData"),
        )
    }))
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
    .map(|row| (row.get("workspaceUserId"), row.get("authToken"))))
}

fn decrypted(token: &str) -> TestResult<String> {
    Ok(ou_crypto::decrypt(
        token,
        &PlatformConfig::default().encryption_secret,
    )?)
}

#[test]
fn the_manifest_served_is_the_one_the_docs_give() {
    assert_eq!(
        APP_MANIFEST, DOCS_MANIFEST,
        "rust/crates/ou-domain-platform/src/slack_app_manifest.json must be Docs/releasing/slack-app-manifest.json"
    );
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
    slack.publish_delay_ms.store(500, Ordering::SeqCst);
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
        t0.elapsed() < Duration::from_millis(350),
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
        t1.elapsed() < Duration::from_millis(350),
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
