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

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{Method, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use common::{member_headers, send, user_headers, TestResult};
use ou_config::EnvSource;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::slack_connect::{manifest_scopes, SlackConnectApp, APP_MANIFEST};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tokio::net::TcpListener;
use uuid::Uuid;

const CLIENT_ID: &str = "1234567890.0987654321";
const CLIENT_SECRET: &str = "slack-client-secret";
const SERVER: &str = "https://oneuptime.com";
const DOCS_MANIFEST: &str = include_str!("../../../../Docs/releasing/slack-app-manifest.json");

/// The forms the fake Slack's token endpoints were sent, by method.
type Forms = Arc<Mutex<Vec<(String, HashMap<String, String>)>>>;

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
async fn oauth_access(State(forms): State<Forms>, body: String) -> Json<Value> {
    let form = form_of(&body);
    remember(&forms, "oauth.v2.access", &form);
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
async fn openid_token(State(forms): State<Forms>, body: String) -> Json<Value> {
    let form = form_of(&body);
    remember(&forms, "openid.connect.token", &form);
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

async fn fake_slack(forms: Forms) -> TestResult<String> {
    let app = Router::new()
        .route("/api/oauth.v2.access", post(oauth_access))
        .route("/api/openid.connect.token", post(openid_token))
        .with_state(forms);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(base)
}

async fn seed(pool: &PgPool, project: Uuid, user: Uuid, permission: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, NOW(), NOW()) ON CONFLICT DO NOTHING"#,
    )
    .bind(project)
    .bind(format!("acme-{}", project.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, true, NOW(), NOW())"#,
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
    let forms: Forms = Arc::default();
    let base = fake_slack(Arc::clone(&forms)).await?;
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
