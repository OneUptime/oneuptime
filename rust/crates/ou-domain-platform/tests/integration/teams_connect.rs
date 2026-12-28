//! Connect Microsoft Teams works with the settings an installation sets
//! (`MICROSOFT_TEAMS_APP_CLIENT_ID`, `MICROSOFT_TEAMS_APP_CLIENT_SECRET`), as
//! Node's `MicrosoftTeamsAPI` connected it, against a fake Microsoft sign-in
//! and Graph and a real PostgreSQL: admin consent comes back from the consent
//! screen, the admin signs in to the tenant it named, and only once the
//! sign-in's ID token proves that tenant is the project bound to it, with its
//! teams and organization; a sign-in whose token names another tenant binds
//! nothing. A person then signs in to the project's organization, and their
//! account and teams are kept. While `MICROSOFT_TEAMS_CLOUD` names no cloud,
//! nobody is sent to Microsoft and nothing is asked of it: what the page asks
//! for is answered with the setting to put right.
use crate::common;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::common::{member_headers, refused_connection, send, user_headers, TestResult};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_domain_platform::oauth_state::{
    create_connect_request, WorkspaceConnectRequestData, WorkspaceConnectRequestTeamsPlace,
    WorkspacePendingAction, WorkspacePendingActionKind,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryOAuthProvider, PlatformConfig, PlatformDomainState,
    PlatformStore,
};
use ou_domain_platform::teams_connect::{TeamsConnectApp, TEAMS_CONNECT_REQUEST_GONE_MESSAGE};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tokio::net::TcpListener;
use uuid::Uuid;

const APP_ID: &str = "0e5480fd-a9c5-4ad3-9c0b-9f6045318daf";
const APP_SECRET: &str = "teams-app-secret";
const TENANT: &str = "6f1c3a8e-2b4d-4c9a-8e7f-1a2b3c4d5e6f";
const OTHER_TENANT: &str = "11111111-2222-3333-4444-555555555555";
/// The organization the server's app is registered in.
const APP_TENANT: &str = "99999999-2222-3333-4444-555555555555";

/// What the fake Microsoft was told and says.
#[derive(Default)]
struct Microsoft {
    /// The nonce of the last admin consent sign-in started.
    nonce: String,
    /// The tenant the next ID token names, when not the consenting one.
    id_token_tenant: Option<String>,
    /// The forms posted to the token endpoint.
    token_forms: Vec<(String, HashMap<String, String>)>,
    /// Optional second page of teams served at `/graph/v1.0/teams-page-2` via `@odata.nextLink`.
    extra_teams_page: Vec<Value>,
    /// Override for `/graph/v1.0/me` user id (defaults to `"teams-user-ana"`).
    me_user_id: Option<String>,
    /// What the bot said: the token, the conversation and the activity.
    said: Vec<(String, String, Value)>,
    /// Whether the app's client secret has expired.
    is_secret_expired: bool,
}

type Shared = Arc<Mutex<Microsoft>>;

fn unsigned_jwt(claims: &Value) -> String {
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
    format!("{header}.{payload}.signature")
}

async fn token(
    State(microsoft): State<Shared>,
    Path(tenant): Path<String>,
    body: String,
) -> (StatusCode, Json<Value>) {
    let form: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    let mut microsoft = microsoft
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    microsoft.token_forms.push((tenant.clone(), form.clone()));
    if microsoft.is_secret_expired {
        let code = form.get("code").map(String::as_str).unwrap_or_default();
        let refused = json!({
            "error": "invalid_client",
            "error_description": format!(
                "AADSTS7000222: The provided client secret keys are expired.\r\nSent: {APP_SECRET} {code}"
            ),
            "error_codes": [7000222],
        });
        return (StatusCode::UNAUTHORIZED, Json(refused));
    }
    let answer = match (
        form.get("grant_type").map(String::as_str),
        form.get("code").map(String::as_str),
    ) {
        (Some("client_credentials"), _) => {
            Json(json!({ "access_token": format!("app-token-{tenant}"), "expires_in": 3600 }))
        }
        (Some("authorization_code"), Some("consent-code")) => {
            let tid = microsoft
                .id_token_tenant
                .clone()
                .unwrap_or_else(|| tenant.clone());
            Json(json!({
                "access_token": "admin-token",
                "id_token": unsigned_jwt(&json!({
                    "tid": tid,
                    "aud": APP_ID,
                    "iss": format!("https://login.microsoftonline.com/{tid}/v2.0"),
                    "nonce": microsoft.nonce,
                    "exp": chrono::Utc::now().timestamp() + 3600,
                })),
            }))
        }
        (Some("authorization_code"), Some("user-code")) => {
            Json(json!({ "access_token": "user-token" }))
        }
        _ => Json(json!({ "error": "invalid_grant" })),
    };
    (StatusCode::OK, answer)
}

async fn said(
    State(microsoft): State<Shared>,
    Path(conversation): Path<String>,
    headers: HeaderMap,
    Json(activity): Json<Value>,
) -> Json<Value> {
    let token = headers.get("authorization").and_then(|v| v.to_str().ok());
    let token = token.unwrap_or_default().to_owned();
    let mut microsoft = microsoft
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    microsoft.said.push((token, conversation, activity));
    Json(json!({ "id": "said-1" }))
}

async fn fake_microsoft(microsoft: Shared) -> TestResult<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let next_link = format!("{base}/graph/v1.0/teams-page-2");
    let app = Router::new()
        .route("/login/{tenant}/oauth2/v2.0/token", post(token))
        .route(
            "/bot/v3/conversations/{conversation}/activities",
            post(said),
        )
        .route(
            "/graph/v1.0/organization",
            get(|| async {
                Json(json!({ "value": [{
                    "id": TENANT,
                    "displayName": "Contoso\u{0007} Ltd",
                    "verifiedDomains": [
                        { "name": "contoso.onmicrosoft.com", "isInitial": true },
                        { "name": "Contoso.com", "isDefault": true },
                    ],
                }]}))
            }),
        )
        .route(
            "/graph/v1.0/teams",
            get({
                let next_link = next_link.clone();
                move |State(ms): State<Shared>| {
                    let next_link = next_link.clone();
                    async move {
                        let has_more = !ms
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .extra_teams_page
                            .is_empty();
                        if has_more {
                            Json(json!({
                                "value": [
                                    { "id": "team-sre", "displayName": "SRE" },
                                    { "id": "team-unnamed" },
                                ],
                                "@odata.nextLink": next_link,
                            }))
                        } else {
                            Json(json!({ "value": [
                                { "id": "team-sre", "displayName": "SRE" },
                                { "id": "team-unnamed" },
                            ]}))
                        }
                    }
                }
            }),
        )
        .route(
            "/graph/v1.0/teams-page-2",
            get(|State(ms): State<Shared>| async move {
                let items = ms
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .extra_teams_page
                    .clone();
                Json(json!({ "value": items }))
            }),
        )
        .route(
            "/graph/v1.0/me",
            get(|State(ms): State<Shared>| async move {
                let id = ms
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .me_user_id
                    .clone()
                    .unwrap_or_else(|| "teams-user-ana".to_owned());
                Json(json!({
                    "id": id,
                    "displayName": "Ana",
                    "userPrincipalName": "ana@contoso.com",
                }))
            }),
        )
        .route(
            "/graph/v1.0/users/{email}/joinedTeams",
            get(|| async {
                Json(json!({ "value": [
                    { "id": "team-sre", "displayName": "SRE" },
                    { "id": "team-ops", "displayName": "Ops" },
                ]}))
            }),
        )
        .with_state(microsoft);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(base)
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

/// A platform on `pool` with the Teams app the documented settings set up,
/// talking to the fake Microsoft at `base`, returning both shared state and router.
fn platform_with_state(pool: &PgPool, base: &str) -> (Arc<PlatformDomainState>, Router) {
    platform_in_cloud(pool, base, "")
}

/// [`platform_with_state`], whose app is in the cloud that `cloud`, its
/// `MICROSOFT_TEAMS_CLOUD`, names.
fn platform_in_cloud(pool: &PgPool, base: &str, cloud: &str) -> (Arc<PlatformDomainState>, Router) {
    let env = EnvSource::from_pairs([
        ("MICROSOFT_TEAMS_APP_CLIENT_ID", APP_ID),
        ("MICROSOFT_TEAMS_APP_CLIENT_SECRET", APP_SECRET),
        ("MICROSOFT_TEAMS_APP_TENANT_ID", APP_TENANT),
        ("MICROSOFT_TEAMS_CLOUD", cloud),
    ]);
    let config = PlatformConfig::default();
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let mut state = PlatformDomainState::with_components(
        config,
        store as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    );
    state.teams_connect = TeamsConnectApp {
        sign_in_origin: format!("{base}/login"),
        graph_origin: format!("{base}/graph"),
        ssrf_policy: SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        },
        ..TeamsConnectApp::from_env(&env)
    };
    let state = Arc::new(state);
    let router = common::router(Arc::clone(&state));
    (state, router)
}

/// A platform on `pool` with the Teams app the documented settings set up,
/// talking to the fake Microsoft at `base`.
fn platform(pool: &PgPool, base: &str) -> Router {
    platform_with_state(pool, base).1
}

/// Admin consent, leg 1: what the consent screen sends back is answered with
/// the sign-in to the tenant it named, and that sign-in's state.
async fn consent(
    router: &Router,
    admin: &[(&str, &str)],
    microsoft: &Shared,
) -> TestResult<(String, String)> {
    let started = send(
        router,
        Method::GET,
        "/api/microsoft-teams/admin-consent",
        admin,
        None,
    )
    .await?;
    assert_eq!(started.status, StatusCode::OK, "{}", started.text()?);
    let cookie = binding_cookie(started.header("set-cookie"))?;
    let consent_url = started.json()?["authorizationUrl"]
        .as_str()
        .ok_or("no authorizationUrl")?
        .to_owned();
    let state = query_param(&consent_url, "state").ok_or("no state")?;

    let back = send(
        router,
        Method::GET,
        &format!(
            "/api/microsoft-teams/admin-consent/callback?admin_consent=True&tenant={TENANT}&state={state}"
        ),
        &[("cookie", cookie.as_str())],
        None,
    )
    .await?;
    assert!(back.status.is_redirection(), "{}", back.status);
    let sign_in = back.header("location").ok_or("no sign-in")?.to_owned();
    let nonce = query_param(&sign_in, "nonce").ok_or("no nonce")?;
    microsoft
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .nonce = nonce;
    Ok((sign_in, cookie))
}

#[tokio::test]
async fn connect_microsoft_teams_proves_the_tenant_and_keeps_the_teams() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let microsoft: Shared = Arc::default();
    let base = fake_microsoft(Arc::clone(&microsoft)).await?;
    let router = platform(&pool, &base);
    let (project, admin, member) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    seed(&pool, project, admin, "ProjectAdmin").await?;
    seed(&pool, project, member, "ProjectMember").await?;
    let (project_id, admin_id, member_id) =
        (project.to_string(), admin.to_string(), member.to_string());
    let admin_headers = user_headers(&admin_id, &project_id);

    // The consent screen asks for the app's Graph permissions, of any organization.
    let started = send(
        &router,
        Method::GET,
        "/api/microsoft-teams/admin-consent",
        &admin_headers,
        None,
    )
    .await?;
    assert_eq!(started.status, StatusCode::OK, "{}", started.text()?);
    let consent_url = started.json()?["authorizationUrl"]
        .as_str()
        .ok_or("no authorizationUrl")?
        .to_owned();
    assert!(
        consent_url.starts_with(&format!("{base}/login/organizations/v2.0/adminconsent?")),
        "{consent_url}"
    );
    assert_eq!(
        query_param(&consent_url, "client_id").as_deref(),
        Some(APP_ID)
    );
    assert_eq!(
        query_param(&consent_url, "scope").as_deref(),
        Some("https://graph.microsoft.com/.default")
    );
    assert_eq!(
        query_param(&consent_url, "redirect_uri").as_deref(),
        Some("https://oneuptime.com/api/microsoft-teams/admin-consent/callback")
    );

    // A sign-in whose ID token names another tenant than the one that consented binds nothing.
    let (sign_in, cookie) = consent(&router, &admin_headers, &microsoft).await?;
    assert!(
        sign_in.starts_with(&format!("{base}/login/{TENANT}/oauth2/v2.0/authorize?")),
        "{sign_in}"
    );
    assert_eq!(
        query_param(&sign_in, "scope").as_deref(),
        Some("openid profile https://graph.microsoft.com/User.Read")
    );
    microsoft
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .id_token_tenant = Some(OTHER_TENANT.to_owned());
    let forged = send(
        &router,
        Method::GET,
        &format!(
            "/api/microsoft-teams/admin-consent/callback?code=consent-code&state={}",
            query_param(&sign_in, "state").ok_or("no state")?
        ),
        &[("cookie", cookie.as_str())],
        None,
    )
    .await?;
    let refused_at = forged.header("location").ok_or("no redirect")?.to_owned();
    assert!(
        refused_at.contains("error=teams-other-tenant"),
        "{refused_at}"
    );
    let connections: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "WorkspaceProjectAuthToken" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(connections, 0);

    // A link that names a creator must be ignored when reading availableTeams during admin consent;
    // the callback falls back to Microsoft Graph's tenant teams instead.
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken" (
               "_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken",
               "miscData", "createdByUserId", "createdAt", "updatedAt", "version"
           ) VALUES (
               $1, $2, $3, 'MicrosoftTeams', 'aad-admin-typed', '',
               '{"availableTeams":{"team-ignored":{"id":"team-ignored","name":"Ignored"}}}'::jsonb,
               $3, NOW(), NOW(), 1
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(admin)
    .execute(&pool)
    .await?;

    // The sign-in proves the tenant: the project is connected to it.
    microsoft
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .id_token_tenant = None;
    let (sign_in, cookie) = consent(&router, &admin_headers, &microsoft).await?;
    let done = send(
        &router,
        Method::GET,
        &format!(
            "/api/microsoft-teams/admin-consent/callback?code=consent-code&state={}",
            query_param(&sign_in, "state").ok_or("no state")?
        ),
        &[("cookie", cookie.as_str())],
        None,
    )
    .await?;
    let landed = done.header("location").ok_or("no redirect")?.to_owned();
    assert!(landed.contains("adminConsent=success"), "{landed}");
    assert!(landed.contains(&format!("tenantId={TENANT}")), "{landed}");
    let row = sqlx::query(
        r#"SELECT "workspaceProjectId", "authToken", "authTokenExpiresAt", "miscData"
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams'"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("workspaceProjectId")?, TENANT);
    // The app token is kept encrypted, never in the misc data every Viewer reads.
    let kept_token: String = row.try_get("authToken")?;
    assert!(!kept_token.is_empty() && !kept_token.contains("app-token"));
    assert!(row
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("authTokenExpiresAt")?
        .is_some());
    let misc: Value = row.try_get("miscData")?;
    assert_eq!(misc["tenantId"], TENANT);
    assert_eq!(misc["adminConsentGranted"], true);
    assert_eq!(misc["adminConsentGrantedBy"], admin_id);
    assert_eq!(misc["botId"], APP_ID);
    assert_eq!(misc["organizationName"], "Contoso  Ltd");
    assert_eq!(misc["organizationDomain"], "contoso.com");
    assert_eq!(
        misc["availableTeams"],
        json!({
            "team-sre": { "id": "team-sre", "name": "SRE" },
            "team-unnamed": { "id": "team-unnamed", "name": "Unnamed Team" },
        })
    );
    assert!(!misc.to_string().contains("app-token"));
    // The tokens were asked of the tenant the sign-in proved, with the app's own credentials.
    {
        let microsoft = microsoft
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let app_token = microsoft
            .token_forms
            .iter()
            .rev()
            .find(|(_, form)| {
                form.get("grant_type").map(String::as_str) == Some("client_credentials")
            })
            .ok_or("no app token request")?;
        assert_eq!(app_token.0, TENANT);
        assert_eq!(
            app_token.1.get("client_id").map(String::as_str),
            Some(APP_ID)
        );
        assert_eq!(
            app_token.1.get("client_secret").map(String::as_str),
            Some(APP_SECRET)
        );
    }

    // A member signs in to the project's organization; their account and teams are kept.
    let member_headers = member_headers(&member_id, &project_id, "ProjectMember");
    let sign_in = send(
        &router,
        Method::GET,
        "/api/microsoft-teams/sign-in-url",
        &member_headers,
        None,
    )
    .await?;
    assert_eq!(sign_in.status, StatusCode::OK, "{}", sign_in.text()?);
    let cookie = binding_cookie(sign_in.header("set-cookie"))?;
    let sign_in_url = sign_in.json()?["authorizationUrl"]
        .as_str()
        .ok_or("no authorizationUrl")?
        .to_owned();
    assert!(
        sign_in_url.starts_with(&format!("{base}/login/{TENANT}/oauth2/v2.0/authorize?")),
        "{sign_in_url}"
    );
    assert_eq!(
        query_param(&sign_in_url, "scope").as_deref(),
        Some(
            "https://graph.microsoft.com/User.Read https://graph.microsoft.com/Team.ReadBasic.All https://graph.microsoft.com/Channel.ReadBasic.All https://graph.microsoft.com/ChannelMessage.Send"
        )
    );
    let back = send(
        &router,
        Method::GET,
        &format!(
            "/api/microsoft-teams/auth?code=user-code&state={}",
            query_param(&sign_in_url, "state").ok_or("no state")?
        ),
        &[("cookie", cookie.as_str())],
        None,
    )
    .await?;
    let landed = back.header("location").ok_or("no redirect")?.to_owned();
    assert!(!landed.contains("error="), "{landed}");
    assert!(!landed.contains("needAdminConsent"), "{landed}");
    let account = sqlx::query(
        r#"SELECT "workspaceUserId", "miscData" FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "userId" = $2 AND "workspaceType" = 'MicrosoftTeams'"#,
    )
    .bind(project)
    .bind(member)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        account.try_get::<String, _>("workspaceUserId")?,
        "teams-user-ana"
    );
    let account_misc: Value = account.try_get("miscData")?;
    assert_eq!(account_misc["email"], "ana@contoso.com");
    assert_eq!(account_misc["displayName"], "Ana");

    // The teams the Dashboard's channel picker reads: a list, refreshed from the member's teams.
    let teams = send(
        &router,
        Method::GET,
        "/api/microsoft-teams/teams",
        &member_headers,
        None,
    )
    .await?;
    assert_eq!(teams.status, StatusCode::OK, "{}", teams.text()?);
    let mut listed: Vec<Value> = teams.json()?["teams"]
        .as_array()
        .ok_or("teams is no list")?
        .clone();
    listed.sort_by_key(|team| team["id"].as_str().unwrap_or_default().to_owned());
    assert_eq!(
        listed,
        vec![
            json!({ "id": "team-ops", "name": "Ops" }),
            json!({ "id": "team-sre", "name": "SRE" }),
        ]
    );
    Ok(())
}

/// A connection that Microsoft refuses leaves one line in the server's log, with Microsoft's own
/// code and sentence, which no page shows (#18630).
#[tokio::test]
async fn a_refused_microsoft_teams_connection_says_why_in_the_log() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let microsoft: Shared = Arc::default();
    let base = fake_microsoft(Arc::clone(&microsoft)).await?;
    let router = platform(&pool, &base);
    let (project, admin) = (Uuid::new_v4(), Uuid::new_v4());
    seed(&pool, project, admin, "ProjectAdmin").await?;
    let (project_id, admin_id) = (project.to_string(), admin.to_string());
    let headers = user_headers(&admin_id, &project_id);
    let log = ou_testkit::CapturedLog::default();
    let _listening = log.listen();
    let line = |code: &str, why: &str| {
        format!(
            "INFO Connect callback refused: {why} error_code={code:?} provider=\"microsoft-teams\""
        )
    };
    let set_expired = |is_expired: bool| {
        microsoft
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_secret_expired = is_expired;
    };

    // What Microsoft answers to the exchange, and an address that was used already.
    let (sign_in, cookie) = consent(&router, &headers, &microsoft).await?;
    let state = query_param(&sign_in, "state").ok_or("no state")?;
    let uri =
        format!("/api/microsoft-teams/admin-consent/callback?code=consent-code&state={state}");
    set_expired(true);
    let refused = refused_connection(&router, &log, (&uri, &cookie), "could-not-finish").await?;
    assert_eq!(
        refused,
        line(
            "could-not-finish",
            "Microsoft answered the admin consent sign-in code exchange with HTTP 401 Unauthorized. It said: invalid_client (AADSTS7000222: The provided client secret keys are expired. Sent: [redacted] [redacted])"
        )
    );
    let again = refused_connection(&router, &log, (&uri, &cookie), "link-invalid").await?;
    assert_eq!(
        again,
        line(
            "link-invalid",
            "The connection state is unknown, expired, already used, issued for another flow, or brought back by another browser."
        )
    );

    // Connected at last: what Microsoft sends back with a person who signs in.
    set_expired(false);
    let (sign_in, cookie) = consent(&router, &headers, &microsoft).await?;
    let state = query_param(&sign_in, "state").ok_or("no state")?;
    let uri =
        format!("/api/microsoft-teams/admin-consent/callback?code=consent-code&state={state}");
    let connected = send(
        &router,
        Method::GET,
        &uri,
        &[("cookie", cookie.as_str())],
        None,
    )
    .await?;
    let landed = connected.header("location").ok_or("no redirect")?;
    assert!(!landed.contains("error="), "{landed}");
    let sign_in = send(
        &router,
        Method::GET,
        "/api/microsoft-teams/sign-in-url",
        &headers,
        None,
    )
    .await?;
    let cookie = binding_cookie(sign_in.header("set-cookie"))?;
    let sign_in = sign_in.json()?;
    let sign_in_url = sign_in["authorizationUrl"]
        .as_str()
        .ok_or("no authorizationUrl")?;
    let state = query_param(sign_in_url, "state").ok_or("no state")?;
    let uri = format!(
        "/api/microsoft-teams/auth?error=invalid_request&error_description=AADSTS50194%3A%20Not%20a%20multi-tenant%20application.&state={state}"
    );
    let refused = refused_connection(&router, &log, (&uri, &cookie), "could-not-finish").await?;
    assert_eq!(
        refused,
        line(
            "could-not-finish",
            "The provider answered with an error: invalid_request (AADSTS50194: Not a multi-tenant application.)"
        )
    );

    // The list of teams is read for a page: what Microsoft said is in the log alone.
    set_expired(true);
    let teams = send(
        &router,
        Method::GET,
        "/api/microsoft-teams/teams",
        &headers,
        None,
    )
    .await?;
    assert_eq!(teams.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        teams.json()?["message"],
        "Microsoft answered the Graph app token request with HTTP 401 Unauthorized."
    );
    let lines = log.lines();
    assert!(
        lines
            .iter()
            .any(|line| line.contains("teams were not read") && line.contains("AADSTS7000222")),
        "{lines:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_cloud_that_is_not_one_is_what_the_page_answers_with() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let microsoft: Shared = Arc::default();
    let base = fake_microsoft(Arc::clone(&microsoft)).await?;
    let (_, router) = platform_in_cloud(&pool, &base, " gcc_hihg ");
    let (project, admin) = (Uuid::new_v4(), Uuid::new_v4());
    seed(&pool, project, admin, "ProjectAdmin").await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "version", "projectId", "authToken",
               "workspaceType", "workspaceProjectId", "miscData")
           VALUES ($1, 1, $2, 'token', 'MicrosoftTeams', $3, '{}')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(TENANT)
    .execute(&pool)
    .await?;
    let (project_id, admin_id) = (project.to_string(), admin.to_string());
    let headers = user_headers(&admin_id, &project_id);

    let why = "MICROSOFT_TEAMS_CLOUD is \"gcc_hihg\", which names no Microsoft cloud. \
               Set it to gcc, gcc-high or dod, or leave it unset for the commercial cloud.";
    for asked_for in [
        "admin-consent",
        "sign-in-url",
        "teams",
        "channels?teamId=team-sre",
    ] {
        let path = format!("/api/microsoft-teams/{asked_for}");
        let answer = send(&router, Method::GET, &path, &headers, None).await?;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{asked_for}");
        assert_eq!(answer.json()?, json!({ "message": why }), "{asked_for}");
    }
    let microsoft = microsoft
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert!(
        microsoft.token_forms.is_empty(),
        "{:?}",
        microsoft.token_forms
    );
    Ok(())
}

#[tokio::test]
async fn teams_admin_consent_paginates_all_teams_and_connect_request_flow_works() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let microsoft: Shared = Arc::default();
    microsoft
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .extra_teams_page = vec![json!({ "id": "team-page2", "displayName": "Page 2 Team" })];
    let base = fake_microsoft(Arc::clone(&microsoft)).await?;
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
    let admin_hdrs = user_headers(&admin_id, &project_id);
    let member_hdrs = member_headers(&member_id, &project_id, "ProjectMember");

    // Part A: Admin consent follows @odata.nextLink and stores teams from every page.
    let (sign_in, cookie) = consent(&router, &admin_hdrs, &microsoft).await?;
    let done = send(
        &router,
        Method::GET,
        &format!(
            "/api/microsoft-teams/admin-consent/callback?code=consent-code&state={}",
            query_param(&sign_in, "state").ok_or("no state")?
        ),
        &[("cookie", cookie.as_str())],
        None,
    )
    .await?;
    let landed = done.header("location").ok_or("no redirect")?.to_owned();
    assert!(landed.contains("adminConsent=success"), "{landed}");
    let misc: Value = sqlx::query_scalar(
        r#"SELECT "miscData" FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams' AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        misc["availableTeams"],
        json!({
            "team-sre": { "id": "team-sre", "name": "SRE" },
            "team-unnamed": { "id": "team-unnamed", "name": "Unnamed Team" },
            "team-page2": { "id": "team-page2", "name": "Page 2 Team" },
        })
    );

    // Part B: Seed Incident states, severity, and open Incident for Teams ?connect= flow.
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
           VALUES ($1, 1, $2, 'Queue backup', $3, $4, $5, NOW(), NOW())"#,
    )
    .bind(incident_id)
    .bind(project)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(created_state_id)
    .bind(severity_id)
    .execute(&pool)
    .await?;

    // Expired and wrong-project ?connect= tokens return 400 TEAMS_CONNECT_REQUEST_GONE_MESSAGE.
    let expired_token = create_connect_request(
        state.workspace_cache.as_ref(),
        Utc::now() - ChronoDuration::minutes(31),
        WorkspaceConnectRequestData {
            workspace_type: "MicrosoftTeams".to_owned(),
            project_id: project_id.clone(),
            workspace_user_id: "TEAMS-USER-ANA".to_owned(),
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
        &format!("/api/microsoft-teams/sign-in-url?connect={expired_token}"),
        &member_hdrs,
        None,
    )
    .await?;
    assert_eq!(expired_res.status, StatusCode::BAD_REQUEST);
    assert!(expired_res
        .text()?
        .contains(TEAMS_CONNECT_REQUEST_GONE_MESSAGE));

    let other_proj_token = create_connect_request(
        state.workspace_cache.as_ref(),
        Utc::now(),
        WorkspaceConnectRequestData {
            workspace_type: "MicrosoftTeams".to_owned(),
            project_id: other_project.to_string(),
            workspace_user_id: "TEAMS-USER-ANA".to_owned(),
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
        &format!("/api/microsoft-teams/sign-in-url?connect={other_proj_token}"),
        &member_hdrs,
        None,
    )
    .await?;
    assert_eq!(other_proj_res.status, StatusCode::BAD_REQUEST);
    assert!(other_proj_res
        .text()?
        .contains(TEAMS_CONNECT_REQUEST_GONE_MESSAGE));

    // Valid Teams ?connect= request with uppercase Entra ID to verify case-insensitive match.
    let connect_token = create_connect_request(
        state.workspace_cache.as_ref(),
        Utc::now(),
        WorkspaceConnectRequestData {
            workspace_type: "MicrosoftTeams".to_owned(),
            project_id: project_id.clone(),
            workspace_user_id: "TEAMS-USER-ANA".to_owned(),
            purpose: "acknowledge this incident".to_owned(),
            pending_action: Some(WorkspacePendingAction {
                kind: WorkspacePendingActionKind::Acknowledge,
                event_type: "Incident".to_owned(),
                event_id: incident_id.to_string(),
                message: None,
                public_note_approval: None,
            }),
            again: None,
            slack: None,
            teams: Some(WorkspaceConnectRequestTeamsPlace {
                service_url: format!("{base}/bot"),
                conversation_id: "19:room@thread.tacv2".to_owned(),
                conversation_type: Some("channel".to_owned()),
                tenant_id: Some(TENANT.to_owned()),
                user_teams_id: Some("29:ana".to_owned()),
                user_name: Some("Ana".to_owned()),
            }),
        },
    )
    .await
    .map_err(|e| format!("create valid Teams connect request: {e}"))?;

    // Wrong Microsoft Entra account is refused BEFORE saving any WorkspaceUserAuthToken.
    microsoft
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .me_user_id = Some("different-entra-id".to_owned());
    let wrong_start = send(
        &router,
        Method::GET,
        &format!("/api/microsoft-teams/sign-in-url?connect={connect_token}"),
        &member_hdrs,
        None,
    )
    .await?;
    assert_eq!(
        wrong_start.status,
        StatusCode::OK,
        "{}",
        wrong_start.text()?
    );
    let wrong_cookie = binding_cookie(wrong_start.header("set-cookie"))?;
    let wrong_url = wrong_start.json()?["authorizationUrl"]
        .as_str()
        .ok_or("no authorizationUrl")?
        .to_owned();
    let wrong_cb = send(
        &router,
        Method::GET,
        &format!(
            "/api/microsoft-teams/auth?code=user-code&state={}",
            query_param(&wrong_url, "state").ok_or("no state")?
        ),
        &[("cookie", wrong_cookie.as_str())],
        None,
    )
    .await?;
    let wrong_landed = wrong_cb.header("location").ok_or("no redirect")?.to_owned();
    assert!(
        wrong_landed.contains("error=teams-other-account"),
        "wrong Entra account must redirect with error=teams-other-account: {wrong_landed}"
    );
    let saved_after_wrong: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "userId" = $2 AND "workspaceType" = 'MicrosoftTeams'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .bind(member)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        saved_after_wrong, 0,
        "wrong Entra account must not save any WorkspaceUserAuthToken"
    );

    // Matching Entra account (case-insensitive) links, spends token, acknowledges incident, and sets pressed=done.
    microsoft
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .me_user_id = Some("teams-user-ana".to_owned());
    let good_start = send(
        &router,
        Method::GET,
        &format!("/api/microsoft-teams/sign-in-url?connect={connect_token}"),
        &member_hdrs,
        None,
    )
    .await?;
    assert_eq!(good_start.status, StatusCode::OK, "{}", good_start.text()?);
    let good_cookie = binding_cookie(good_start.header("set-cookie"))?;
    let good_url = good_start.json()?["authorizationUrl"]
        .as_str()
        .ok_or("no authorizationUrl")?
        .to_owned();
    let good_cb = send(
        &router,
        Method::GET,
        &format!(
            "/api/microsoft-teams/auth?code=user-code&state={}",
            query_param(&good_url, "state").ok_or("no state")?
        ),
        &[("cookie", good_cookie.as_str())],
        None,
    )
    .await?;
    let good_landed = good_cb.header("location").ok_or("no redirect")?.to_owned();
    assert_eq!(
        query_param(&good_landed, "pressed").as_deref(),
        Some("done"),
        "expected pressed=done in Teams redirect: {good_landed}"
    );
    let linked_user: String = sqlx::query_scalar(
        r#"SELECT "workspaceUserId" FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "userId" = $2 AND "workspaceType" = 'MicrosoftTeams'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .bind(member)
    .fetch_one(&pool)
    .await?;
    assert_eq!(linked_user, "teams-user-ana");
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
    // They are told so where they pressed.
    let said = std::mem::take(&mut microsoft.lock().unwrap_or_else(|p| p.into_inner()).said);
    let [(bot_token, conversation, activity)] = said.as_slice() else {
        return Err(format!("the bot answers once: {said:?}").into());
    };
    assert_eq!(bot_token, &format!("Bearer app-token-{APP_TENANT}"));
    assert_eq!(conversation, "19:room@thread.tacv2");
    assert_eq!(
        activity["summary"],
        "Your Microsoft Teams account is connected to OneUptime. You acknowledged Incident"
    );
    let card = &activity["attachments"][0]["content"];
    let text = card["body"][0]["text"].as_str().unwrap_or_default();
    let expected = "<at>Ana</at> ✅ **Your Microsoft Teams account is connected to OneUptime.** You acknowledged **[Incident](";
    assert!(text.starts_with(expected), "{text}");
    assert!(text.contains(&incident_id.to_string()), "{text}");

    // Replaying the spent connect token fails with 400 TEAMS_CONNECT_REQUEST_GONE_MESSAGE.
    let replay = send(
        &router,
        Method::GET,
        &format!("/api/microsoft-teams/sign-in-url?connect={connect_token}"),
        &member_hdrs,
        None,
    )
    .await?;
    assert_eq!(replay.status, StatusCode::BAD_REQUEST);
    assert!(replay.text()?.contains(TEAMS_CONNECT_REQUEST_GONE_MESSAGE));
    Ok(())
}
