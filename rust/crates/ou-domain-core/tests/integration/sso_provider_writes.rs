//! What saving an SSO or OIDC provider does, asked as the Dashboard asks it - `POST` and `PUT
//! /api/dashboard-oidc`, `POST` and `PUT /api/project-sso` - of the CRUD routes over the
//! server's hooks, with who is who read by `PgAuthResolver` from rows written as Node writes
//! them (Node's `SsoSignInsEnded`, `SsoProviderTeamGrant` and provider services): a provider
//! turned off ends the sign-ins it gave, turning it on again brings none back; a dashboard's
//! provider gets its usual settings; a project's provider hands people only to teams its saver
//! could invite them to; and every server hears at once of a provider turned off, turned on or
//! deleted, so a sign-in with it stops counting then and not when what the server keeps runs out.

use axum::body::Body;
use axum::Router;
use http::{HeaderMap, HeaderValue, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_auth::crypto_tokens::{JsonWebToken, SsoSignInClaims, TokenSigningKey};
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::store::{IdentityStore, PrivateResourceKind, PrivateSsoBinding, PrivateSsoMethod};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{
    AuthResolver, BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings, SsoCheckStatus,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    find_table, AccessChangeRelay, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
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
    /// The app's own writes, through the same hooks.
    service: PgService,
    /// Who is who, as the app's servers keep it and forget it.
    resolver: Arc<PgAuthResolver>,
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
    let access_changes = AccessChangeRelay::new();
    ou_auth::sso_provider_writes::register_sign_in_rule_announcements(&mut hooks, &access_changes)?;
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
    let resolver = Arc::new(resolver);
    access_changes.relay_to(resolver.clone());
    let service_config = PgServiceConfig {
        encryption_secret: SECRET.to_string(),
        hooks,
        ..PgServiceConfig::default()
    };
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        service_config.clone(),
    );
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        auth_resolver: resolver.clone(),
        service_config,
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    Ok(Some(Shared {
        _db: db,
        pool,
        app,
        service,
        resolver,
    }))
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
    change_with(world, token, path, id, json!({ "data": data })).await
}

/// `PUT /api/<path>/<id>` of `body`, as `token`'s person: lists changed by their entries stand
/// beside its `data`.
async fn change_with(
    world: &World,
    token: &str,
    path: &str,
    id: &str,
    body: Value,
) -> TestResult<Answer> {
    let (name, value) = signed_in(token);
    let uri = format!("/api/{path}/{id}");
    ask(world, Method::PUT, &uri, (name, &value), body).await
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

/// The names of the teams the provider `id` adds people to, by `teams`: their join table and its
/// column for the provider.
async fn teams_of(
    world: &World,
    (table, provider): (&str, &str),
    id: &str,
) -> TestResult<Vec<String>> {
    let sql = format!(
        r#"SELECT t."name" FROM "{table}" j JOIN "Team" t ON t."_id" = j."teamId" WHERE j."{provider}" = $1::uuid ORDER BY t."name""#
    );
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(&world.pool)
        .await?)
}

/// A team put on a provider by its entry (`addToList`) is weighed as the whole list it leaves is
/// (#17647): somebody who is no Project Owner puts Owners on it neither way, and puts on it, and
/// takes off, a team they could invite someone to.
async fn a_team_put_on_a_provider_by_its_entry_is_weighed_like_the_whole_list(
    world: &World,
) -> TestResult {
    let owners = team(world, "Owners", &[allow("ProjectOwner")]).await?;
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let saml = json!({
        "signatureMethod": "RSA-SHA256", "digestMethod": "SHA256",
        "signOnURL": "https://idp.example.com/sso", "publicCertificate": "certificate",
    });
    let oidc = json!({
        "discoveryURL": "https://idp.example.com/.well-known/openid-configuration",
        "clientId": "client", "clientSecret": "secret", "scopes": "openid email",
        "emailClaimName": "email", "nameClaimName": "name",
    });
    let kinds = [
        (
            "project-sso",
            "SSO",
            "EditProjectSSO",
            saml,
            ("ProjectSsoTeam", "projectSsoId"),
        ),
        (
            "project-oidc",
            "OIDC",
            "EditProjectOIDC",
            oidc,
            ("ProjectOidcTeam", "projectOidcId"),
        ),
    ];
    for (path, kind, edits_providers, made_of, joined) in kinds {
        for held in ["ProjectAdmin", "ProjectMember"] {
            let caller = person(world, &[allow(held), allow(edits_providers)]).await?;
            let name = |which: &str| format!("{which} of {kind} and {held}");
            let first = team(world, &name("First"), &[allow(held)]).await?;
            let second = team(world, &name("Second"), &[allow(held)]).await?;
            let mut provider = json!({
                "name": name("Provider"), "description": kind, "isEnabled": false,
                "issuerURL": "https://idp.example.com", "teams": [{ "_id": first }],
            });
            for (field, value) in made_of.as_object().into_iter().flatten() {
                provider[field] = value.clone();
            }
            let created = create(world, &owner, path, provider).await?;
            assert_eq!(created.status, StatusCode::OK, "{}", created.body);
            let id = created.body["_id"]
                .as_str()
                .or_else(|| created.body["data"]["_id"].as_str())
                .unwrap_or_default();
            let changed = |token: &str, body: Value| {
                let token = token.to_string();
                async move { change_with(world, &token, path, id, body).await }
            };

            let refusal = format!("You can't save this {kind} provider while it adds people to Owners, because Owners gives more access than you have. Choose teams you could invite someone to, or ask a Project Owner to save it.");
            for adds_owners in [
                json!({ "data": { "teams": [{ "_id": first }, { "_id": owners }] } }),
                json!({ "addToList": { "teams": [owners] } }),
                json!({ "addToList": { "teams": [owners] }, "removeFromList": { "teams": [first] } }),
            ] {
                let refused = changed(&caller, adds_owners).await?;
                assert_refused(&refused, StatusCode::UNPROCESSABLE_ENTITY, &refusal);
                assert_eq!(teams_of(world, joined, id).await?, [name("First")]);
            }

            let added = changed(&caller, json!({ "addToList": { "teams": [second] } })).await?;
            assert_eq!(added.status, StatusCode::OK, "{}", added.body);
            let both = [name("First"), name("Second")];
            assert_eq!(teams_of(world, joined, id).await?, both);
            let taken_off =
                changed(&caller, json!({ "removeFromList": { "teams": [first] } })).await?;
            assert_eq!(taken_off.status, StatusCode::OK, "{}", taken_off.body);
            assert_eq!(teams_of(world, joined, id).await?, [name("Second")]);

            // A Project Owner puts any team on it.
            let by_owner = changed(&owner, json!({ "addToList": { "teams": [owners] } })).await?;
            assert_eq!(by_owner.status, StatusCode::OK, "{}", by_owner.body);
            let with_owners = ["Owners".to_string(), name("Second")];
            assert_eq!(teams_of(world, joined, id).await?, with_owners);
        }
    }
    Ok(())
}

/// The cookies of a sign-in `provider` (of kind `kind`) gives `user` now: to `project`, or - the
/// server's own provider - to every project.
fn signed_in_with(
    user: &str,
    project: Option<&str>,
    (provider, kind): (&str, &str),
) -> TestResult<HeaderMap> {
    let token = JsonWebToken::sign_sso_token(
        &TokenSigningKey::from_encryption_secret(Some(SECRET)),
        &SsoSignInClaims {
            user_id: user.to_string(),
            project_id: project.map(str::to_string),
            name: "Someone".to_string(),
            email: format!("{user}@example.com"),
            is_master_admin: false,
            is_general_login: false,
            sso_provider_id: Some(provider.to_string()),
            sso_provider_type: Some(kind.to_string()),
        },
        None,
        None,
    )?;
    let cookie = project.map_or_else(
        || format!("global-sso-token={token}"),
        |project| format!("sso-{project}={token}"),
    );
    let mut headers = HeaderMap::new();
    headers.insert(http::header::COOKIE, HeaderValue::from_str(&cookie)?);
    Ok(headers)
}

async fn a_provider_turned_off_or_deleted_is_heard_of_at_once(shared: &Shared) -> TestResult {
    let world = scene(shared).await?;
    let owner = person(&world, &[allow("ProjectOwner")]).await?;
    let (_, user) = person_with_id(&world, &[allow("ProjectMember")]).await?;
    let created = create(
        &world,
        &owner,
        "project-sso",
        json!({
            "name": "Okta", "description": "SAML", "signatureMethod": "RSA-SHA256",
            "digestMethod": "SHA256", "signOnURL": "https://idp.example.com/sso",
            "issuerURL": "https://idp.example.com", "publicCertificate": "certificate",
            "isEnabled": true,
        }),
    )
    .await?;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let provider = created.body["_id"]
        .as_str()
        .or_else(|| created.body["data"]["_id"].as_str())
        .unwrap_or_default()
        .to_string();
    let standing = |headers: HeaderMap| {
        let (resolver, user, project) =
            (shared.resolver.clone(), user.clone(), world.project.clone());
        async move { resolver.check_project_sso(&user, &project, &headers).await }
    };

    // The server has just read the provider, and keeps it: the change is told, not waited for.
    let before = signed_in_with(&user, Some(&world.project), (&provider, "ProjectSSO"))?;
    assert_eq!(standing(before.clone()).await?, SsoCheckStatus::Satisfied);
    for on in [false, true] {
        let changed = change(
            &world,
            &owner,
            "project-sso",
            &provider,
            json!({"isEnabled": on}),
        )
        .await?;
        assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
        // Off, it vouches for nobody; on again, not for a sign-in from before it was off.
        assert_eq!(standing(before.clone()).await?, SsoCheckStatus::Awaited);
    }
    // A sign-in's time is in whole seconds.
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    let after = signed_in_with(&user, Some(&world.project), (&provider, "ProjectSSO"))?;
    assert_eq!(standing(after.clone()).await?, SsoCheckStatus::Satisfied);
    let (name, value) = signed_in(&owner);
    let deleted = ask(
        &world,
        Method::DELETE,
        &format!("/api/project-sso/{provider}"),
        (name, &value),
        json!({}),
    )
    .await?;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
    assert_eq!(standing(after).await?, SsoCheckStatus::Awaited);

    // One of the server's own providers, which signs people in to every project.
    let global = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "GlobalSSO" ("_id", "version", "name", "description", "signatureMethod", "digestMethod", "signOnURL", "issuerURL", "publicCertificate", "isEnabled")
        VALUES ($1, 1, 'Company', 'The company provider', 'RSA-SHA256', 'SHA256', 'https://idp.example.com/sso', 'https://idp.example.com', 'certificate', true)"#,
    )
    .bind(global)
    .execute(&world.pool)
    .await?;
    let everywhere = signed_in_with(&user, None, (&global.to_string(), "GlobalSSO"))?;
    assert_eq!(
        standing(everywhere.clone()).await?,
        SsoCheckStatus::Satisfied
    );
    let table = find_table("GlobalSSO").ok_or("no table GlobalSSO")?;
    let off = json!({"isEnabled": false});
    shared
        .service
        .update_one_by_id(
            table,
            global,
            off.as_object().cloned().unwrap_or_default(),
            None,
            &InteractionProps::root(),
        )
        .await?;
    assert_eq!(standing(everywhere).await?, SsoCheckStatus::Awaited);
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
    .await?;
    a_team_put_on_a_provider_by_its_entry_is_weighed_like_the_whole_list(&scene(&shared).await?)
        .await?;
    a_provider_turned_off_or_deleted_is_heard_of_at_once(&shared).await
}
