//! What saving an SSO or OIDC provider does, asked as the Dashboard asks it - `POST` and `PUT
//! /api/dashboard-oidc`, `POST` and `PUT /api/project-sso` - of the CRUD routes over the
//! server's hooks, with who is who read by `PgAuthResolver` from rows written as Node writes
//! them (Node's `SsoSignInsEnded`, `SsoProviderTeamGrant` and provider services): a provider
//! turned off ends the sign-ins it gave, turning it on again brings none back; a dashboard's
//! provider gets its usual settings; and a project's provider hands people only to teams its
//! saver could invite them to.

use axum::body::Body;
use axum::Router;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::store::{IdentityStore, PrivateResourceKind, PrivateSsoBinding, PrivateSsoMethod};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{PgHookRegistry, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::hooks::register_model_hooks as register_domain_hooks;
use ou_model_hooks::{register_model_hooks, HookCache, ModelHookDeps};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("sso-", "provider-", "writes-", "secret");

/// One database for every scene, and the API over it: making a database waits on a checkpoint
/// of the whole test server, so the scenes share one, each in projects of its own.
struct Shared {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
}

/// A scene: a project, over the shared database.
struct World {
    pool: PgPool,
    app: Router,
    project: String,
}

/// A permission row a team gives its members: the permission, block or allow, its scope and
/// its labels.
#[derive(Clone)]
struct Row {
    permission: &'static str,
    block: bool,
    scope: &'static str,
}

fn allow(permission: &'static str) -> Row {
    Row {
        permission,
        block: false,
        scope: "All",
    }
}

async fn insert_project(pool: &PgPool, id: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, $1, $1)"#,
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn shared() -> TestResult<Option<Shared>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };

    // One shared cache, as every server shares Valkey: the hooks bump the generations of the
    // keys' permissions in it, and the resolver reads them from it.
    let cache = Arc::new(LocalCacheBackend::new(10_000));
    let hook_cache: Arc<dyn HookCache> = cache.clone();
    let auth_cache: Arc<dyn CacheBackend> = cache;
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::new()
            .with_postgres(pool.clone())
            .with_cache(hook_cache),
    )?;
    register_domain_hooks(&mut hooks)?;
    ou_auth::sso_hooks::register_sso_model_hooks(&mut hooks)?;
    let resolver = PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(SECRET.to_string()),
            previous_encryption_secret: None,
            billing_enabled: false,
            subscription_plans: Vec::new(),
            mcp_oauth_enabled: false,
            // Custom roles are the Enterprise Edition's.
            enterprise_edition: true,
        },
        SECRET.to_string(),
    )
    .with_shared_cache(auth_cache);
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        auth_resolver: Arc::new(resolver),
        service_config: PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    Ok(Some(Shared { _db: db, pool, app }))
}

async fn scene(shared: &Shared) -> TestResult<World> {
    let pool = shared.pool.clone();
    let project = Uuid::new_v4().to_string();
    insert_project(&pool, &project).await?;
    Ok(World {
        pool,
        app: shared.app.clone(),
        project,
    })
}

/// Someone signed in: a member of a team of the project of their own that gives them `rows`.
/// Their session's token.
async fn person(world: &World, rows: &[Row]) -> TestResult<String> {
    Ok(person_with_id(world, rows).await?.0)
}

/// `person`, and their user id.
async fn person_with_id(world: &World, rows: &[Row]) -> TestResult<(String, String)> {
    let user = Uuid::new_v4().to_string();
    let team = Uuid::new_v4().to_string();
    let pool = &world.pool;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked")
        VALUES ($1::uuid, 1, 'Someone', $1 || '@example.com', $1, false, false)"#,
    )
    .bind(&user)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, $1, $1)"#,
    )
    .bind(&team)
    .bind(&world.project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
        VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4::uuid, true)"#,
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&world.project)
    .bind(&team)
    .bind(&user)
    .execute(pool)
    .await?;
    for row in rows {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
            VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, $5, $6)"#,
        )
        .bind(&id)
        .bind(&world.project)
        .bind(&team)
        .bind(row.permission)
        .bind(row.block)
        .bind(row.scope)
        .execute(pool)
        .await?;
    }
    let session = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
        VALUES ($1::uuid, 1, $2::uuid, $1, now() + interval '1 day', false)"#,
    )
    .bind(&session)
    .bind(&user)
    .execute(pool)
    .await?;
    let token = sign_session_token(
        SECRET,
        &SessionTokenFields {
            user_id: user.clone(),
            email: format!("{user}@example.com"),
            name: "Someone".to_string(),
            timezone: None,
            is_master_admin: false,
            is_global_login: true,
            session_id: session,
            signed_in_at_ms: None,
            last_active_at_ms: None,
        },
        chrono::Utc::now().timestamp() - 1,
        900,
    );
    Ok((token, user))
}

/// An answer: its status and its body.
struct Answer {
    status: StatusCode,
    body: Value,
}

impl Answer {
    /// The refusal, as the CRUD routes answer it (`error`).
    fn message(&self) -> &str {
        self.body["error"]
            .as_str()
            .or_else(|| self.body["message"].as_str())
            .unwrap_or_default()
    }
}

async fn ask(
    world: &World,
    method: Method,
    uri: &str,
    credential: (&str, &str),
    body: Value,
) -> TestResult<Answer> {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .header(credential.0, credential.1);
    if credential.0 == "authorization" {
        request = request.header("tenantid", world.project.as_str());
    }
    let response = tokio::time::timeout(
        Duration::from_secs(60),
        world
            .app
            .clone()
            .oneshot(request.body(Body::from(serde_json::to_vec(&body)?))?),
    )
    .await??;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok(Answer { status, body })
}

fn signed_in(token: &str) -> (&'static str, String) {
    ("authorization", format!("Bearer {token}"))
}

/// `POST /api/<path>` of `data`, as `token`'s person.
async fn create(world: &World, token: &str, path: &str, data: Value) -> TestResult<Answer> {
    let (name, value) = signed_in(token);
    ask(
        world,
        Method::POST,
        &format!("/api/{path}"),
        (name, &value),
        json!({ "data": data }),
    )
    .await
}

fn assert_refused(answer: &Answer, status: StatusCode, message: &str) {
    assert_eq!(
        (answer.status, answer.message()),
        (status, message),
        "{}",
        answer.body
    );
}

/// A team of the scene's project giving `rows`: its id.
async fn team(world: &World, name: &str, rows: &[Row]) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "isPermissionsEditable")
        VALUES ($1::uuid, 1, $2::uuid, $3, $1, true)"#,
    )
    .bind(&id)
    .bind(&world.project)
    .bind(name)
    .execute(&world.pool)
    .await?;
    for row in rows {
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
            VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, $5, $6)"#,
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&world.project)
        .bind(&id)
        .bind(row.permission)
        .bind(row.block)
        .bind(row.scope)
        .execute(&world.pool)
        .await?;
    }
    Ok(id)
}

/// `PUT /api/<path>/<id>` of `data`, as `token`'s person.
async fn change(
    world: &World,
    token: &str,
    path: &str,
    id: &str,
    data: Value,
) -> TestResult<Answer> {
    let (name, value) = signed_in(token);
    ask(
        world,
        Method::PUT,
        &format!("/api/{path}/{id}"),
        (name, &value),
        json!({ "data": data }),
    )
    .await
}

async fn a_dashboard_providers_sign_ins_end_when_it_is_turned_off(world: &World) -> TestResult {
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let dashboard = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Dashboard" ("_id", "version", "projectId", "name", "slug", "dashboardViewConfig")
        VALUES ($1::uuid, 1, $2::uuid, 'Status', $1, '{}'::jsonb)"#,
    )
    .bind(&dashboard)
    .bind(&world.project)
    .execute(&world.pool)
    .await?;
    // Created with the fields its form asks for: the usual ones are filled in.
    let created = create(
        world,
        &owner,
        "dashboard-oidc",
        json!({
            "dashboardId": dashboard, "name": "Okta", "clientId": "client",
            "clientSecret": "secret", "issuerURL": "https://idp.example.com", "isEnabled": true,
        }),
    )
    .await?;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let provider = created.body["_id"]
        .as_str()
        .or_else(|| created.body["data"]["_id"].as_str())
        .unwrap_or_default()
        .to_string();
    let (discovery, scopes): (String, String) = sqlx::query_as(
        r#"SELECT "discoveryURL", "scopes" FROM "DashboardOIDC" WHERE "_id" = $1::uuid"#,
    )
    .bind(&provider)
    .fetch_one(&world.pool)
    .await?;
    assert!(
        !discovery.is_empty() && !scopes.is_empty(),
        "{discovery} {scopes}"
    );

    // A reader signed in with it.
    let reader = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "DashboardPrivateUser" ("_id", "version", "projectId", "dashboardId", "email")
        VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'reader@example.com')"#,
    )
    .bind(&reader)
    .bind(&world.project)
    .bind(&dashboard)
    .execute(&world.pool)
    .await?;
    let store = PgIdentityStore::new(
        world.pool.clone(),
        &AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, SECRET),
    );
    let binding = PrivateSsoBinding {
        method: PrivateSsoMethod::Oidc,
        provider_id: provider.clone(),
    };
    let before = store
        .create_private_session_with_sso(
            PrivateResourceKind::Dashboard,
            &dashboard,
            &reader,
            Some(binding.clone()),
        )
        .await?;
    assert!(store
        .find_live_private_session(PrivateResourceKind::Dashboard, &before.refresh_token)
        .await?
        .is_some());

    // Turned off and on again: the sign-in it gave before does not come back.
    for on in [false, true] {
        let changed = change(
            world,
            &owner,
            "dashboard-oidc",
            &provider,
            json!({"isEnabled": on}),
        )
        .await?;
        assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
    }
    assert!(store
        .find_live_private_session(PrivateResourceKind::Dashboard, &before.refresh_token)
        .await?
        .is_none());
    // One given after counts.
    tokio::time::sleep(Duration::from_millis(20)).await;
    let after = store
        .create_private_session_with_sso(
            PrivateResourceKind::Dashboard,
            &dashboard,
            &reader,
            Some(binding),
        )
        .await?;
    assert!(store
        .find_live_private_session(PrivateResourceKind::Dashboard, &after.refresh_token)
        .await?
        .is_some());
    Ok(())
}

async fn a_project_provider_hands_people_only_to_teams_its_saver_could_invite_them_to(
    world: &World,
) -> TestResult {
    let owners = team(world, "Owners", &[allow("ProjectOwner")]).await?;
    let admins = team(world, "Admins", &[allow("ProjectAdmin")]).await?;
    let admin = person(world, &[allow("ProjectAdmin")]).await?;
    let provider = |teams: Vec<&String>| {
        json!({
            "name": "Okta", "description": "SAML", "signatureMethod": "RSA-SHA256",
            "digestMethod": "SHA256", "signOnURL": "https://idp.example.com/sso",
            "issuerURL": "https://idp.example.com", "publicCertificate": "certificate",
            "isEnabled": false,
            "teams": teams.iter().map(|team| json!({ "_id": team })).collect::<Vec<_>>(),
        })
    };
    let refused = create(world, &admin, "project-sso", provider(vec![&owners])).await?;
    assert_refused(
        &refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        "You can't save this SSO provider while it adds people to Owners, because Owners gives more access than you have. Choose teams you could invite someone to, or ask a Project Owner to save it.",
    );
    let other = Uuid::new_v4().to_string();
    let elsewhere = create(world, &admin, "project-sso", provider(vec![&other])).await?;
    assert_refused(
        &elsewhere,
        StatusCode::BAD_REQUEST,
        "One or more of the teams you picked are not in this project.",
    );
    let saved = create(world, &admin, "project-sso", provider(vec![&admins])).await?;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    let id = saved.body["_id"]
        .as_str()
        .or_else(|| saved.body["data"]["_id"].as_str())
        .unwrap_or_default()
        .to_string();
    // Handing people to Owners later is refused too; switching it off, anyone who may edit it.
    let widened = change(
        world,
        &admin,
        "project-sso",
        &id,
        json!({"teams": [{ "_id": owners }]}),
    )
    .await?;
    assert_eq!(
        widened.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        widened.body
    );
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let by_owner = change(
        world,
        &owner,
        "project-sso",
        &id,
        json!({"teams": [{ "_id": owners }]}),
    )
    .await?;
    assert_eq!(by_owner.status, StatusCode::OK, "{}", by_owner.body);
    let off = change(
        world,
        &admin,
        "project-sso",
        &id,
        json!({"isEnabled": false}),
    )
    .await?;
    assert_eq!(off.status, StatusCode::OK, "{}", off.body);
    Ok(())
}

#[tokio::test]
async fn saving_a_provider_ends_its_sign_ins_and_hands_people_only_to_teams_its_saver_could(
) -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    a_dashboard_providers_sign_ins_end_when_it_is_turned_off(&scene(&shared).await?).await?;
    a_project_provider_hands_people_only_to_teams_its_saver_could_invite_them_to(
        &scene(&shared).await?,
    )
    .await
}
