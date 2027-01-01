//! What a project's API key may be given, and by whom, asked as the Dashboard asks it -
//! `POST /api/api-key-permission`, `PUT` and `DELETE /api/api-key-permission/:id`,
//! `POST /api/api-key-custom-role` - of the CRUD routes over the hooks this crate registers,
//! with who is who read by `PgAuthResolver` from rows written as Node writes them. The cases
//! are Node's (`ApiKeyPermissionSecurity`, `ApiKeyPermissionService`,
//! `ApiKeyPermissionRoleCopies` and `ApiKeyCustomRoleService` tests): someone hands a key only
//! what they hold themselves, and the key holds what it was given at once. Whoever hands a key
//! something here reads the project's keys too: a write names a key only for someone who may read
//! them, as it names any setting that holds credentials (Node's `RelationListPermission`).

use axum::body::Body;
use axum::Router;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{PermissionRefreshRelay, PgHookRegistry, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::{register_model_hooks, HookCache, ModelHookDeps};
use ou_testkit::{spellings_of_an_id, until_a_statement_waits, TestPgDatabase};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

mod labels_deleted;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("api-key-", "grant-", "ceiling-", "secret");
const BEYOND: &str = "You cannot grant an API key permission beyond your own authority";

/// Why a permission that somebody holds and is blocked from is not theirs to give a key.
fn blocked_from(permission: &str) -> String {
    format!("{BEYOND}. The \"Support\" team's block on {permission} takes it away from you.")
}

/// One database for every scene, and the API over it: making a database waits on a checkpoint
/// of the whole test server, so the scenes share one, each in projects of its own.
struct Shared {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
}

/// A scene: two projects, a key of each, two labels of the first, over the shared database.
struct World {
    pool: PgPool,
    app: Router,
    project: String,
    other_project: String,
    /// A key of `project`, and the secret it signs in with.
    key: String,
    key_secret: String,
    /// A key of `other_project`.
    other_key: String,
    l1: String,
    l2: String,
}

/// A permission row a team gives its members: the permission, block or allow, its scope and
/// its labels.
#[derive(Clone)]
struct Row {
    permission: &'static str,
    block: bool,
    scope: &'static str,
    labels: Vec<String>,
}

fn allow(permission: &'static str) -> Row {
    Row {
        permission,
        block: false,
        scope: "All",
        labels: Vec::new(),
    }
}

fn block(permission: &'static str) -> Row {
    Row {
        block: true,
        ..allow(permission)
    }
}

fn on_labels(permission: &'static str, labels: &[&String]) -> Row {
    Row {
        scope: "Labels",
        labels: labels.iter().map(|label| (*label).clone()).collect(),
        ..allow(permission)
    }
}

fn owned(permission: &'static str) -> Row {
    Row {
        scope: "Owned",
        ..allow(permission)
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

/// A key of `project`, as Node stores one: its hash under the server's secret.
async fn insert_key(pool: &PgPool, project: &str, secret: &str) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "expiresAt", "apiKey", "isEnabled")
        VALUES ($1::uuid, 1, $2::uuid, 'Deploys', $1, now() + interval '1 year',
            encode(sha256(convert_to($3 || $4, 'UTF8')), 'hex'), true)"#,
    )
    .bind(&id)
    .bind(project)
    .bind(SECRET)
    .bind(secret)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_label(pool: &PgPool, project: &str) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
        VALUES ($1::uuid, 1, $2::uuid, $1, $1, '#000000')"#,
    )
    .bind(&id)
    .bind(project)
    .execute(pool)
    .await?;
    Ok(id)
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
    // As the app fills it: the hooks build people's kept permissions again through the server's
    // resolver.
    let permissions = PermissionRefreshRelay::new();
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::new()
            .with_postgres(pool.clone())
            .with_cache(hook_cache)
            .with_permissions(permissions.clone()),
    )?;
    let resolver = Arc::new(
        PgAuthResolver::with_signing_key(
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
        .with_shared_cache(auth_cache),
    );
    permissions.relay_to(resolver.clone());
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        auth_resolver: resolver,
        service_config: PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    Ok(Some(Shared { _db: db, pool, app }))
}

async fn scene(shared: &Shared) -> TestResult<World> {
    let pool = shared.pool.clone();
    let project = Uuid::new_v4().to_string();
    let other_project = Uuid::new_v4().to_string();
    insert_project(&pool, &project).await?;
    insert_project(&pool, &other_project).await?;
    let key_secret = Uuid::new_v4().to_string();
    let key = insert_key(&pool, &project, &key_secret).await?;
    let other_key = insert_key(&pool, &other_project, &Uuid::new_v4().to_string()).await?;
    let l1 = insert_label(&pool, &project).await?;
    let l2 = insert_label(&pool, &project).await?;
    Ok(World {
        pool,
        app: shared.app.clone(),
        project,
        other_project,
        key,
        key_secret,
        other_key,
        l1,
        l2,
    })
}

/// Someone signed in: a member of a team of the project of their own, called Support, that gives
/// them `rows`. Their session's token.
async fn person(world: &World, rows: &[Row]) -> TestResult<String> {
    Ok(person_in_team(world, rows).await?.0)
}

/// [`person`], and the team of theirs that gives them `rows`.
async fn person_in_team(world: &World, rows: &[Row]) -> TestResult<(String, String)> {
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
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, 'Support', $1)"#,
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
        for label in &row.labels {
            sqlx::query(
                r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
            )
            .bind(&id)
            .bind(label)
            .execute(pool)
            .await?;
        }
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
    Ok((token, team))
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

    /// The record a create answered.
    fn id(&self) -> String {
        self.body["_id"]
            .as_str()
            .or_else(|| self.body["data"]["_id"].as_str())
            .unwrap_or_default()
            .to_string()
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

/// `POST /api/api-key-permission`: `token`'s person gives the key `data`.
async fn give(world: &World, token: &str, data: Value) -> TestResult<Answer> {
    let (name, value) = signed_in(token);
    ask(
        world,
        Method::POST,
        "/api/api-key-permission",
        (name, &value),
        json!({ "data": data }),
    )
    .await
}

fn labels(ids: &[&String]) -> Value {
    Value::Array(ids.iter().map(|id| json!({ "_id": id })).collect())
}

fn assert_refused(answer: &Answer, status: StatusCode, message: &str) {
    assert_eq!(
        (answer.status, answer.message()),
        (status, message),
        "{}",
        answer.body
    );
}

async fn someone_gives_a_key_only_what_they_hold_themselves(world: &World) -> TestResult {
    let key = world.key.clone();

    // A Project Admin delegates the Project Admin they hold - not Project Owner, nor a
    // permission Project Admin does not imply.
    let admin = person(world, &[allow("ProjectAdmin")]).await?;
    let owner_grant = give(
        world,
        &admin,
        json!({"permission": "ProjectOwner", "apiKeyId": key}),
    )
    .await?;
    assert_refused(&owner_grant, StatusCode::UNPROCESSABLE_ENTITY, BEYOND);
    let delete_project = give(
        world,
        &admin,
        json!({"permission": "DeleteProject", "apiKeyId": key}),
    )
    .await?;
    assert_refused(&delete_project, StatusCode::UNPROCESSABLE_ENTITY, BEYOND);
    let admin_grant = give(
        world,
        &admin,
        json!({"permission": "ProjectAdmin", "apiKeyId": key}),
    )
    .await?;
    assert_eq!(admin_grant.status, StatusCode::OK, "{}", admin_grant.body);

    // A granular editor gives what it holds, and nothing it lacks.
    let editor = person(
        world,
        &[
            allow("EditProjectApiKeyPermissions"),
            allow("ReadProjectApiKey"),
            allow("ReadProjectIncident"),
        ],
    )
    .await?;
    let lacks = give(
        world,
        &editor,
        json!({"permission": "ReadAlert", "apiKeyId": key}),
    )
    .await?;
    assert_refused(&lacks, StatusCode::UNPROCESSABLE_ENTITY, BEYOND);
    let holds = give(
        world,
        &editor,
        json!({"permission": "ReadProjectIncident", "apiKeyId": key}),
    )
    .await?;
    assert_eq!(holds.status, StatusCode::OK, "{}", holds.body);

    // A blocked permission is no authority to hand it on.
    let blocked = person(
        world,
        &[
            allow("EditProjectApiKeyPermissions"),
            allow("ReadProjectApiKey"),
            allow("ReadAlert"),
            block("ReadAlert"),
        ],
    )
    .await?;
    let refused = give(
        world,
        &blocked,
        json!({"permission": "ReadAlert", "apiKeyId": key}),
    )
    .await?;
    assert_refused(
        &refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        &blocked_from("Read Alert"),
    );

    // A Project Owner gives anything, Project Owner too.
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let given = give(
        world,
        &owner,
        json!({"permission": "ProjectOwner", "apiKeyId": key}),
    )
    .await?;
    assert_eq!(given.status, StatusCode::OK, "{}", given.body);
    Ok(())
}

async fn a_grant_limited_to_labels_or_to_what_is_owned_is_handed_on_no_wider(
    world: &World,
) -> TestResult {
    let (key, l1, l2) = (world.key.clone(), &world.l1, &world.l2);
    let editor = person(
        world,
        &[
            allow("EditProjectApiKeyPermissions"),
            allow("ReadProjectApiKey"),
            on_labels("MonitorViewer", &[l1]),
        ],
    )
    .await?;
    // Not to the whole project, nor to a label the editor lacks.
    for wider in [labels(&[]), labels(&[l1, l2]), labels(&[l2])] {
        let refused = give(
            world,
            &editor,
            json!({"permission": "MonitorViewer", "apiKeyId": key, "labels": wider}),
        )
        .await?;
        assert_refused(&refused, StatusCode::UNPROCESSABLE_ENTITY, BEYOND);
    }
    let within = give(
        world,
        &editor,
        json!({"permission": "MonitorViewer", "apiKeyId": key, "labels": labels(&[l1])}),
    )
    .await?;
    assert_eq!(within.status, StatusCode::OK, "{}", within.body);

    // A block of one label leaves the others to give, but never the whole project.
    let partly_blocked = person(
        world,
        &[
            allow("EditProjectApiKeyPermissions"),
            allow("ReadProjectApiKey"),
            allow("ReadProjectIncident"),
            Row {
                labels: vec![l2.clone()],
                ..block("ReadProjectIncident")
            },
        ],
    )
    .await?;
    for blocked in [labels(&[]), labels(&[l2])] {
        let refused = give(
            world,
            &partly_blocked,
            json!({"permission": "ReadProjectIncident", "apiKeyId": key, "labels": blocked}),
        )
        .await?;
        assert_refused(
            &refused,
            StatusCode::UNPROCESSABLE_ENTITY,
            &blocked_from("Read Incident"),
        );
    }
    let other_label = give(
        world,
        &partly_blocked,
        json!({"permission": "ReadProjectIncident", "apiKeyId": key, "labels": labels(&[l1])}),
    )
    .await?;
    assert_eq!(other_label.status, StatusCode::OK, "{}", other_label.body);

    // What its holder owns is never a key's: a key owns nothing.
    let owner_of_some = person(
        world,
        &[
            allow("EditProjectApiKeyPermissions"),
            allow("ReadProjectApiKey"),
            owned("ReadAlert"),
        ],
    )
    .await?;
    let refused = give(
        world,
        &owner_of_some,
        json!({"permission": "ReadAlert", "apiKeyId": key}),
    )
    .await?;
    assert_refused(&refused, StatusCode::UNPROCESSABLE_ENTITY, BEYOND);
    Ok(())
}

async fn a_key_holds_only_what_the_picker_offers_once_and_only_its_projects(
    world: &World,
) -> TestResult {
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let key = world.key.clone();

    // What no picker offers, a Project Owner may not give either.
    let support = give(
        world,
        &owner,
        json!({"permission": "CustomerSupport", "apiKeyId": key}),
    )
    .await?;
    assert_refused(
        &support,
        StatusCode::BAD_REQUEST,
        "Customer Support can't be given to an API key. Pick one of the permissions Add Permission lists on the API key's page.",
    );
    let nothing = give(
        world,
        &owner,
        json!({"permission": "NoSuchPermission", "apiKeyId": key}),
    )
    .await?;
    assert_refused(
        &nothing,
        StatusCode::BAD_REQUEST,
        "OneUptime has no permission called NoSuchPermission. Pick one of the permissions Add Permission lists on the API key's page.",
    );

    // Another project's key is no key of this project's.
    let other = give(
        world,
        &owner,
        json!({"permission": "ReadProjectIncident", "apiKeyId": world.other_key}),
    )
    .await?;
    assert_eq!(other.status, StatusCode::BAD_REQUEST, "{}", other.body);
    let none: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ApiKeyPermission" WHERE "apiKeyId" = $1::uuid"#,
    )
    .bind(&world.other_key)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(none, 0);

    // A permission is given once; the same as a block is the same permission again.
    let first = give(
        world,
        &owner,
        json!({"permission": "ReadProjectIncident", "apiKeyId": key}),
    )
    .await?;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let again = give(
        world,
        &owner,
        json!({"permission": "ReadProjectIncident", "apiKeyId": key}),
    )
    .await?;
    assert_refused(
        &again,
        StatusCode::BAD_REQUEST,
        "This permission is already assigned to this API Key",
    );
    assert_eq!(again.body["refusalCode"], "value_taken", "{}", again.body);
    assert_eq!(again.body["field"], "permission", "{}", again.body);
    let as_block = give(
        world,
        &owner,
        json!({"permission": "ReadProjectIncident", "apiKeyId": key, "isBlockPermission": true}),
    )
    .await?;
    assert_refused(
        &as_block,
        StatusCode::BAD_REQUEST,
        "API Key Permission with the same permission already exists.",
    );
    // The project written is the request's, whatever the body says.
    let elsewhere = give(
        world,
        &owner,
        json!({"permission": "ReadAlert", "apiKeyId": key, "projectId": world.other_project}),
    )
    .await?;
    assert_eq!(elsewhere.status, StatusCode::OK, "{}", elsewhere.body);
    for grant in [&first, &elsewhere] {
        let written: String = sqlx::query_scalar(
            r#"SELECT "projectId"::text FROM "ApiKeyPermission" WHERE "_id" = $1::uuid"#,
        )
        .bind(grant.id())
        .fetch_one(&world.pool)
        .await?;
        assert_eq!(written, world.project);
    }
    Ok(())
}

async fn a_change_or_a_delete_that_widens_what_a_key_holds_is_held_to_the_ceiling(
    world: &World,
) -> TestResult {
    let key = world.key.clone();
    let l1 = &world.l1;
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let admin = person(world, &[allow("ProjectAdmin")]).await?;
    let (owner_name, owner_value) = signed_in(&owner);
    let (admin_name, admin_value) = signed_in(&admin);

    let granted = give(
        world,
        &owner,
        json!({"permission": "ProjectAdmin", "apiKeyId": key}),
    )
    .await?;
    assert_eq!(granted.status, StatusCode::OK, "{}", granted.body);
    let grant = format!("/api/api-key-permission/{}", granted.id());
    // A Project Admin may not make a grant Project Owner.
    let to_owner = ask(
        world,
        Method::PUT,
        &grant,
        (admin_name, &admin_value),
        json!({"data": {"permission": "ProjectOwner"}}),
    )
    .await?;
    assert_refused(&to_owner, StatusCode::UNPROCESSABLE_ENTITY, BEYOND);
    let still: String =
        sqlx::query_scalar(r#"SELECT "permission" FROM "ApiKeyPermission" WHERE "_id" = $1::uuid"#)
            .bind(granted.id())
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(still, "ProjectAdmin");
    // A permission row's kind is a boolean, its permission text.
    let not_text = ask(
        world,
        Method::PUT,
        &grant,
        (owner_name, &owner_value),
        json!({"data": {"permission": 3}}),
    )
    .await?;
    assert_ne!(not_text.status, StatusCode::OK, "{}", not_text.body);

    // Taking a block off is giving what it blocked: someone who lacks that may not.
    let blocked = give(
        world,
        &owner,
        json!({"permission": "ProjectOwner", "apiKeyId": key, "isBlockPermission": true, "labels": labels(&[l1])}),
    )
    .await?;
    assert_eq!(blocked.status, StatusCode::OK, "{}", blocked.body);
    let block_row = format!("/api/api-key-permission/{}", blocked.id());
    let lifted = ask(
        world,
        Method::DELETE,
        &block_row,
        (admin_name, &admin_value),
        json!({}),
    )
    .await?;
    assert_refused(&lifted, StatusCode::UNPROCESSABLE_ENTITY, BEYOND);
    let kept: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ApiKeyPermission" WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(blocked.id())
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(kept, 1);
    // Revoking an allow takes nothing more.
    let revoked = ask(
        world,
        Method::DELETE,
        &grant,
        (admin_name, &admin_value),
        json!({}),
    )
    .await?;
    assert_eq!(revoked.status, StatusCode::OK, "{}", revoked.body);
    let lifted = ask(
        world,
        Method::DELETE,
        &block_row,
        (owner_name, &owner_value),
        json!({}),
    )
    .await?;
    assert_eq!(lifted.status, StatusCode::OK, "{}", lifted.body);
    Ok(())
}

async fn a_custom_roles_copy_on_a_key_is_changed_only_through_the_role(
    world: &World,
) -> TestResult {
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let (name, value) = signed_in(&owner);
    // The copy CustomRoleSync wrote of the role Responders' Incident Member.
    let role = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "CustomRole" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, 'Responders', $1)"#,
    )
    .bind(&role)
    .bind(&world.project)
    .execute(&world.pool)
    .await?;
    let given = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "ApiKeyCustomRole" ("_id", "version", "projectId", "apiKeyId", "customRoleId") VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4::uuid)"#,
    )
    .bind(&given)
    .bind(&world.project)
    .bind(&world.key)
    .bind(&role)
    .execute(&world.pool)
    .await?;
    let copy = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermission" ("_id", "version", "apiKeyId", "projectId", "permission", "isBlockPermission", "customRoleId", "apiKeyCustomRoleId")
        VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'IncidentMember', false, $4::uuid, $5::uuid)"#,
    )
    .bind(&copy)
    .bind(&world.key)
    .bind(&world.project)
    .bind(&role)
    .bind(&given)
    .execute(&world.pool)
    .await?;
    let refusal = "Incident Member comes with the custom role Responders. Change the role, or take the role away from the API key.";
    let changed = ask(
        world,
        Method::PUT,
        &format!("/api/api-key-permission/{copy}"),
        (name, &value),
        json!({"data": {"permission": "IncidentAdmin"}}),
    )
    .await?;
    assert_refused(&changed, StatusCode::BAD_REQUEST, refusal);
    let deleted = ask(
        world,
        Method::DELETE,
        &format!("/api/api-key-permission/{copy}"),
        (name, &value),
        json!({}),
    )
    .await?;
    assert_refused(&deleted, StatusCode::BAD_REQUEST, refusal);
    Ok(())
}

async fn a_custom_role_goes_to_a_key_only_from_someone_who_could_give_it_each_permission(
    world: &World,
) -> TestResult {
    let l1 = &world.l1;
    // The role Reporters: incidents of the label, alerts it owns (which a key never holds), and the
    // monitors of labels that are all deleted (which are none, for whoever has the role).
    let role = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "CustomRole" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, 'Reporters', $1)"#,
    )
    .bind(&role)
    .bind(&world.project)
    .execute(&world.pool)
    .await?;
    for (permission, scope, label) in [
        ("ReadProjectIncident", "Labels", Some(l1)),
        ("ReadAlert", "Owned", None),
        ("ReadProjectMonitor", "Labels", None),
    ] {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "CustomRolePermission" ("_id", "version", "projectId", "customRoleId", "permission", "scope")
            VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, $5)"#,
        )
        .bind(&id)
        .bind(&world.project)
        .bind(&role)
        .bind(permission)
        .bind(scope)
        .execute(&world.pool)
        .await?;
        if let Some(label) = label {
            sqlx::query(
                r#"INSERT INTO "CustomRolePermissionLabel" ("customRolePermissionId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
            )
            .bind(&id)
            .bind(label)
            .execute(&world.pool)
            .await?;
        }
    }
    let give_role = |token: String| {
        let role = role.clone();
        async move {
            let (name, value) = signed_in(&token);
            ask(
                world,
                Method::POST,
                "/api/api-key-custom-role",
                (name, &value),
                json!({"data": {"apiKeyId": world.key, "customRoleId": role}}),
            )
            .await
        }
    };

    // Someone who may change what a key can do, but not see the project's roles, gives none.
    let unseeing = person(
        world,
        &[
            allow("EditProjectApiKeyPermissions"),
            allow("ReadProjectApiKey"),
        ],
    )
    .await?;
    let refused = give_role(unseeing).await?;
    assert_refused(
        &refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        "You can't give a custom role you can't see. Ask someone who can read the project's custom roles, such as a Project Admin.",
    );
    // Someone who sees the roles but lacks a permission the key would get is told which.
    let lacking = person(
        world,
        &[
            allow("EditProjectApiKeyPermissions"),
            allow("ReadProjectApiKey"),
            allow("ReadProjectTeam"),
        ],
    )
    .await?;
    let refused = give_role(lacking).await?;
    assert_refused(
        &refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        "You can't give Reporters: it has Read Incident, and your own access doesn't include that permission at the same or a broader scope.",
    );
    // Someone who holds every permission the key would get gives it: the owned one is not
    // weighed, as the key gets nothing of it.
    let holder = person(
        world,
        &[
            allow("EditProjectApiKeyPermissions"),
            allow("ReadProjectApiKey"),
            allow("ReadProjectTeam"),
            on_labels("ReadProjectIncident", &[l1]),
        ],
    )
    .await?;
    let given = give_role(holder.clone()).await?;
    assert_eq!(given.status, StatusCode::OK, "{}", given.body);
    let copies: Vec<String> = sqlx::query_scalar(
        r#"SELECT "permission" FROM "ApiKeyPermission" WHERE "apiKeyId" = $1::uuid AND "customRoleId" = $2::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&world.key)
    .bind(&role)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(copies, ["ReadProjectIncident"]);
    // The same role is given to a key once.
    let again = give_role(holder).await?;
    assert_refused(
        &again,
        StatusCode::BAD_REQUEST,
        "This API key already has this role.",
    );
    assert_eq!(again.body["refusalCode"], "value_taken", "{}", again.body);
    Ok(())
}

async fn a_key_holds_a_permission_once_given_and_loses_it_once_taken(world: &World) -> TestResult {
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let as_key = ("apikey", world.key_secret.as_str());
    let read_incidents = json!({"query": {}, "select": {"_id": true}, "skip": 0, "limit": 10});
    // Before: the key reads no incidents.
    let before = ask(
        world,
        Method::POST,
        "/api/incident/get-list",
        as_key,
        read_incidents.clone(),
    )
    .await?;
    assert_ne!(before.status, StatusCode::OK, "{}", before.body);

    let given = give(
        world,
        &owner,
        json!({"permission": "ReadProjectIncident", "apiKeyId": world.key}),
    )
    .await?;
    assert_eq!(given.status, StatusCode::OK, "{}", given.body);
    // Every server reads the project's generation of key permissions at most once a second:
    // past it, the key holds what it was just given, though its rows read before were kept.
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    let after = ask(
        world,
        Method::POST,
        "/api/incident/get-list",
        as_key,
        read_incidents.clone(),
    )
    .await?;
    assert_eq!(after.status, StatusCode::OK, "{}", after.body);

    let (name, value) = signed_in(&owner);
    let taken = ask(
        world,
        Method::DELETE,
        &format!("/api/api-key-permission/{}", given.id()),
        (name, &value),
        json!({}),
    )
    .await?;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    let gone = ask(
        world,
        Method::POST,
        "/api/incident/get-list",
        as_key,
        read_incidents,
    )
    .await?;
    assert_ne!(gone.status, StatusCode::OK, "{}", gone.body);
    Ok(())
}

/// What a custom role gave a key goes with it (Node's `CustomRoleSync`): a permission taken out
/// of the role is taken from the key, and so is everything once the role is taken from the key,
/// at the key's next request past the second its server keeps the key's permissions.
async fn a_custom_role_taken_away_takes_what_it_gave_with_it(world: &World) -> TestResult {
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let (name, value) = signed_in(&owner);
    let as_key = ("apikey", world.key_secret.as_str());
    let read = json!({"query": {}, "select": {"_id": true}, "skip": 0, "limit": 10});
    let role = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "CustomRole" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, 'Readers', $1)"#,
    )
    .bind(&role)
    .bind(&world.project)
    .execute(&world.pool)
    .await?;
    let mut role_permissions = Vec::new();
    for permission in ["ReadProjectIncident", "ReadAlert"] {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "CustomRolePermission" ("_id", "version", "projectId", "customRoleId", "permission", "scope")
            VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, 'All')"#,
        )
        .bind(&id)
        .bind(&world.project)
        .bind(&role)
        .bind(permission)
        .execute(&world.pool)
        .await?;
        role_permissions.push(id);
    }
    let (key, role_id) = (&world.key, &role);
    let copies = || async move {
        let mut copies: Vec<String> = sqlx::query_scalar(
            r#"SELECT "permission" FROM "ApiKeyPermission" WHERE "apiKeyId" = $1::uuid AND "customRoleId" = $2::uuid AND "deletedAt" IS NULL"#,
        )
        .bind(key)
        .bind(role_id)
        .fetch_all(&world.pool)
        .await?;
        copies.sort();
        TestResult::<Vec<String>>::Ok(copies)
    };
    let key_reads = |table: &'static str| {
        let read = read.clone();
        async move {
            let path = format!("/api/{table}/get-list");
            let answer = ask(world, Method::POST, &path, as_key, read).await?;
            TestResult::<bool>::Ok(answer.status == StatusCode::OK)
        }
    };
    assert!(!key_reads("incident").await?);

    let given = ask(
        world,
        Method::POST,
        "/api/api-key-custom-role",
        (name, &value),
        json!({"data": {"apiKeyId": world.key, "customRoleId": role}}),
    )
    .await?;
    assert_eq!(given.status, StatusCode::OK, "{}", given.body);
    assert_eq!(copies().await?, ["ReadAlert", "ReadProjectIncident"]);
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert!(key_reads("incident").await?);
    assert!(key_reads("alert").await?);

    // A permission taken out of the role is taken from the key.
    let taken = ask(
        world,
        Method::DELETE,
        &format!("/api/custom-role-permission/{}", role_permissions[0]),
        (name, &value),
        json!({}),
    )
    .await?;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
    assert_eq!(copies().await?, ["ReadAlert"]);
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert!(!key_reads("incident").await?);
    assert!(key_reads("alert").await?);

    // The role taken from the key takes the rest.
    let removed = ask(
        world,
        Method::DELETE,
        &format!("/api/api-key-custom-role/{}", given.id()),
        (name, &value),
        json!({}),
    )
    .await?;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.body);
    assert_eq!(copies().await?, Vec::<String>::new());
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert!(!key_reads("alert").await?);

    // A role deleted takes what it gave with it: its copies go with it, and the key with them.
    let given = ask(
        world,
        Method::POST,
        "/api/api-key-custom-role",
        (name, &value),
        json!({"data": {"apiKeyId": world.key, "customRoleId": role}}),
    )
    .await?;
    assert_eq!(given.status, StatusCode::OK, "{}", given.body);
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert!(key_reads("alert").await?);
    let deleted = ask(
        world,
        Method::DELETE,
        &format!("/api/custom-role/{role}"),
        (name, &value),
        json!({}),
    )
    .await?;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
    assert_eq!(copies().await?, Vec::<String>::new());
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert!(!key_reads("alert").await?);
    Ok(())
}

/// The same for a team: a permission taken out of a role its team has is taken from each member
/// at their next request, as Node built their permissions again (`CustomRoleSync`).
async fn a_custom_roles_permission_taken_out_is_taken_from_its_teams_members(
    world: &World,
) -> TestResult {
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let (name, value) = signed_in(&owner);
    let (reader, team) = person_in_team(world, &[]).await?;
    let read = json!({"query": {}, "select": {"_id": true}, "skip": 0, "limit": 10});
    let reads_incidents = || {
        let read = read.clone();
        let (header, token) = signed_in(&reader);
        async move {
            let answer = ask(
                world,
                Method::POST,
                "/api/incident/get-list",
                (header, &token),
                read,
            )
            .await?;
            TestResult::<bool>::Ok(answer.status == StatusCode::OK)
        }
    };
    assert!(!reads_incidents().await?);
    let role = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "CustomRole" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, 'Responders', $1)"#,
    )
    .bind(&role)
    .bind(&world.project)
    .execute(&world.pool)
    .await?;
    let permission = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "CustomRolePermission" ("_id", "version", "projectId", "customRoleId", "permission", "scope")
        VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'ReadProjectIncident', 'All')"#,
    )
    .bind(&permission)
    .bind(&world.project)
    .bind(&role)
    .execute(&world.pool)
    .await?;
    let given = ask(
        world,
        Method::POST,
        "/api/team-custom-role",
        (name, &value),
        json!({"data": {"teamId": team, "customRoleId": role}}),
    )
    .await?;
    assert_eq!(given.status, StatusCode::OK, "{}", given.body);
    assert!(reads_incidents().await?);

    let taken = ask(
        world,
        Method::DELETE,
        &format!("/api/custom-role-permission/{permission}"),
        (name, &value),
        json!({}),
    )
    .await?;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
    let copies: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamPermission" WHERE "teamId" = $1::uuid AND "customRoleId" = $2::uuid"#,
    )
    .bind(&team)
    .bind(&role)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(copies, 0);
    assert!(!reads_incidents().await?);
    Ok(())
}

/// Deleting a label leaves what people and keys may do as it was: a permission limited to it
/// alone goes with it - a role's, with its copies - and one that keeps another label keeps
/// that limit. One for what its holder owns is not limited by its labels, and stays.
async fn a_permission_goes_with_the_last_of_its_labels(world: &World) -> TestResult {
    let (l1, l2, pool) = (&world.l1, &world.l2, &world.pool);
    let reader = person(
        world,
        &[
            on_labels("ReadProjectIncident", &[l1]),
            on_labels("ReadAlert", &[l1, l2]),
            Row {
                labels: vec![l1.clone()],
                ..owned("ReadHost")
            },
        ],
    )
    .await?;
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    for (permission, limited_to) in [
        ("ReadProjectIncident", labels(&[l1])),
        ("ReadAlert", labels(&[l1, l2])),
    ] {
        let given = give(
            world,
            &owner,
            json!({"permission": permission, "apiKeyId": world.key, "labels": limited_to}),
        )
        .await?;
        assert_eq!(given.status, StatusCode::OK, "{}", given.body);
    }
    let role = Uuid::new_v4();
    let (role_permission, of_the_owned) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "CustomRole" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{role}', 1, '{project}', 'Reporters', '{role}');
           INSERT INTO "CustomRolePermission" ("_id", "version", "projectId", "customRoleId", "permission", "scope")
           VALUES ('{role_permission}', 1, '{project}', '{role}', 'ReadProjectMonitor', 'Labels'),
                  ('{of_the_owned}', 1, '{project}', '{role}', 'ReadHost', 'Owned');
           INSERT INTO "CustomRolePermissionLabel" ("customRolePermissionId", "labelId")
           VALUES ('{role_permission}', '{l1}'), ('{of_the_owned}', '{l1}');"#,
        project = world.project,
    )))
    .execute(pool)
    .await?;
    let (name, value) = signed_in(&owner);
    let given = ask(
        world,
        Method::POST,
        "/api/api-key-custom-role",
        (name, &value),
        json!({"data": {"apiKeyId": world.key, "customRoleId": role}}),
    )
    .await?;
    assert_eq!(given.status, StatusCode::OK, "{}", given.body);
    // What each table still grants, and by how many labels it is limited.
    let held = |table: &'static str, join: &'static str, column: &'static str| {
        let sql = format!(
            r#"SELECT p."permission", (SELECT COUNT(*) FROM "{join}" l WHERE l."{column}" = p."_id")
               FROM "{table}" p WHERE p."projectId" = $1::uuid AND p."deletedAt" IS NULL
                 AND p."permission" LIKE 'Read%' ORDER BY 1"#
        );
        let (pool, project) = (pool.clone(), world.project.clone());
        async move {
            sqlx::query_as::<_, (String, i64)>(sqlx::AssertSqlSafe(sql))
                .bind(project)
                .fetch_all(&pool)
                .await
        }
    };
    let row = |permission: &str, labels: i64| (permission.to_string(), labels);
    let of_keys = (
        "ApiKeyPermission",
        "ApiKeyPermissionLabel",
        "apiKeyPermissionId",
    );
    let of_teams = ("TeamPermission", "TeamPermissionLabel", "teamPermissionId");
    assert_eq!(
        held(of_keys.0, of_keys.1, of_keys.2).await?,
        [
            row("ReadAlert", 2),
            row("ReadProjectIncident", 1),
            row("ReadProjectMonitor", 1),
        ]
    );

    let deleted = ask(
        world,
        Method::DELETE,
        &format!("/api/label/{l1}"),
        (name, &value),
        json!({}),
    )
    .await?;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
    for ((table, join, column), stay) in [
        (of_keys, vec!["ReadAlert"]),
        (of_teams, vec!["ReadAlert", "ReadHost"]),
    ] {
        let left = held(table, join, column).await?;
        let permissions: Vec<&str> = left.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(permissions, stay, "{table}");
    }
    let of_the_role: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "CustomRolePermission" WHERE "customRoleId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(role)
    .fetch_all(pool)
    .await?;
    assert_eq!(of_the_role, [of_the_owned]);

    // The person and the key read alerts with the label left, and incidents no more.
    let read = json!({"query": {}, "select": {"_id": true}, "skip": 0, "limit": 10});
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    let (name, value) = signed_in(&reader);
    for credential in [
        (name, value.as_str()),
        ("apikey", world.key_secret.as_str()),
    ] {
        let alerts = ask(
            world,
            Method::POST,
            "/api/alert/get-list",
            credential,
            read.clone(),
        )
        .await?;
        assert_eq!(alerts.status, StatusCode::OK, "{}", alerts.body);
        let incidents = ask(
            world,
            Method::POST,
            "/api/incident/get-list",
            credential,
            read.clone(),
        )
        .await?;
        assert_ne!(incidents.status, StatusCode::OK, "{}", incidents.body);
    }
    Ok(())
}

/// A permission saved at the very moment its label is deleted goes with the label too: left
/// without it, it would reach the whole project.
async fn a_permission_saved_while_its_label_is_deleted_goes_with_it(world: &World) -> TestResult {
    let (l1, pool) = (&world.l1, &world.pool);
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let (reader, team) = person_in_team(world, &[]).await?;
    let (of_team, of_key) = (Uuid::new_v4(), Uuid::new_v4());
    let (role, of_role) = (Uuid::new_v4(), Uuid::new_v4());
    let (name, owner) = signed_in(&owner);
    let (_, reader) = signed_in(&reader);
    let as_key = ("apikey", world.key_secret.as_str());
    let reads_incidents = |credential: (&'static str, String)| async move {
        let read = json!({"query": {}, "select": {"_id": true}, "skip": 0, "limit": 10});
        let (name, value) = credential;
        let asked = ask(
            world,
            Method::POST,
            "/api/incident/get-list",
            (name, &value),
            read,
        );
        TestResult::<StatusCode>::Ok(asked.await?.status)
    };
    let (as_reader, with_key) = ((name, reader), (as_key.0, as_key.1.to_string()));

    let mut saving = pool.begin().await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
           VALUES ('{of_team}', 1, '{project}', '{team}', 'ReadProjectIncident', false, 'Labels');
           INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ('{of_team}', '{l1}');
           INSERT INTO "ApiKeyPermission" ("_id", "version", "projectId", "apiKeyId", "permission", "isBlockPermission")
           VALUES ('{of_key}', 1, '{project}', '{key}', 'ReadProjectIncident', false);
           INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId") VALUES ('{of_key}', '{l1}');
           INSERT INTO "CustomRole" ("_id", "version", "projectId", "name", "slug", "permissionCount")
           VALUES ('{role}', 1, '{project}', 'Reporters', '{role}', 1);
           INSERT INTO "CustomRolePermission" ("_id", "version", "projectId", "customRoleId", "permission", "scope")
           VALUES ('{of_role}', 1, '{project}', '{role}', 'ReadProjectIncident', 'Labels');
           INSERT INTO "CustomRolePermissionLabel" ("customRolePermissionId", "labelId") VALUES ('{of_role}', '{l1}');"#,
        project = world.project,
        key = world.key,
    )))
    .execute(&mut *saving)
    .await?;
    // Something else names the label as well, and is through only after the permissions are in.
    let mut naming = pool.begin().await?;
    sqlx::query(r#"SELECT 1 FROM "Label" WHERE "_id" = $1::uuid FOR KEY SHARE"#)
        .bind(l1)
        .execute(&mut *naming)
        .await?;

    let label = format!("/api/label/{l1}");
    let deleting = ask(world, Method::DELETE, &label, (name, &owner), json!({}));
    let meanwhile = async {
        until_a_statement_waits(pool).await?;
        saving.commit().await?;
        // What the member and the key may do is read, and kept, while the label is still there.
        tokio::time::sleep(Duration::from_millis(1_200)).await;
        let read = (
            reads_incidents(as_reader.clone()).await?,
            reads_incidents(with_key.clone()).await?,
        );
        naming.rollback().await?;
        TestResult::<(StatusCode, StatusCode)>::Ok(read)
    };
    let (deleted, read) = tokio::join!(deleting, meanwhile);
    let deleted = deleted?;
    assert_eq!(deleted.status, StatusCode::OK, "{}", deleted.body);
    assert_eq!(read?, (StatusCode::OK, StatusCode::OK));

    for table in ["TeamPermission", "ApiKeyPermission", "CustomRolePermission"] {
        let left: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "{table}"
               WHERE "projectId" = $1::uuid AND "permission" = 'ReadProjectIncident' AND "deletedAt" IS NULL"#
        )))
        .bind(&world.project)
        .fetch_one(pool)
        .await?;
        assert_eq!(left, 0, "{table}");
    }
    let of_the_role: i32 =
        sqlx::query_scalar(r#"SELECT "permissionCount" FROM "CustomRole" WHERE "_id" = $1"#)
            .bind(role)
            .fetch_one(pool)
            .await?;
    assert_eq!(of_the_role, 0);
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    for credential in [as_reader, with_key] {
        let who = credential.0;
        assert_ne!(reads_incidents(credential).await?, StatusCode::OK, "{who}");
    }
    Ok(())
}

/// Why a permission that somebody holds is not theirs to give a key: what a block of theirs, on
/// another one, takes out of it.
fn beyond_a_block(permission: &str, blocked: &str) -> String {
    format!("{BEYOND}. The \"Support\" team's block on {blocked} takes part of {permission} away from you.")
}

/// What a Project Owner is told besides, who can take any block off.
const OWNER_LIFTS_IT: &str = " You are a Project Owner, so you can take that block off first.";

/// A key is in no team, so no block of its giver's follows it. What a block takes away from
/// somebody is then not theirs to give a key inside something else either: Project Member, for
/// somebody who may not read incidents. What no block of theirs touches stays theirs to give.
async fn what_a_block_takes_from_somebody_goes_to_no_key_inside_a_role(
    world: &World,
) -> TestResult {
    let (key, l1, l2) = (&world.key, &world.l1, &world.l2);
    let editor = [
        allow("EditProjectApiKeyPermissions"),
        allow("ReadProjectApiKey"),
        allow("ReadProjectTeam"),
        allow("ProjectMember"),
        allow("IncidentMember"),
        allow("MonitorViewer"),
    ];
    let refused = |answer: Answer, permission: &str, blocked: &str| {
        let message = beyond_a_block(permission, blocked);
        assert_refused(&answer, StatusCode::UNPROCESSABLE_ENTITY, &message);
    };
    let of = |permission: &str, on: &[&String]| json!({"permission": permission, "apiKeyId": key, "labels": labels(on)});

    let member = [editor.as_slice(), &[block("ReadProjectIncident")]].concat();
    let member = person(world, &member).await?;
    let role = give(world, &member, of("ProjectMember", &[])).await?;
    refused(role, "Project Member", "Read Incident");
    let on_a_label = give(world, &member, of("IncidentMember", &[l1])).await?;
    refused(on_a_label, "Incident Member", "Read Incident");
    let others = give(world, &member, of("MonitorViewer", &[])).await?;
    assert_eq!(others.status, StatusCode::OK, "{}", others.body);

    // What no table says counts too: who completes the steps of a runbook, and who has a visitor's
    // session recorded.
    for (permission, title, blocked, blocked_title) in [
        (
            "ProjectMember",
            "Project Member",
            "EditRunbookExecution",
            "Edit Runbook Execution",
        ),
        (
            "TelemetryAdmin",
            "Telemetry Admin",
            "EditRumApplication",
            "Edit RUM Application",
        ),
    ] {
        let rows = [
            editor.as_slice(),
            &[allow("TelemetryAdmin"), block(blocked)],
        ]
        .concat();
        let lead = person(world, &rows).await?;
        let role = give(world, &lead, of(permission, &[])).await?;
        refused(role, title, blocked_title);
    }

    // Nor does an owner or an admin whom something is blocked for give it, whatever they hold. An
    // owner can take the block off, and is told so.
    for (holds, permission, title) in [
        ("ProjectOwner", "ProjectOwner", "Project Owner"),
        ("ProjectOwner", "ProjectAdmin", "Project Admin"),
        ("ProjectOwner", "Viewer", "Viewer"),
        (
            "ProjectOwner",
            "ReadAllOperationalResources",
            "Read All Operational Resources",
        ),
        ("ProjectAdmin", "ProjectAdmin", "Project Admin"),
    ] {
        let blocked = person(world, &[allow(holds), block("ReadProjectIncident")]).await?;
        let role = give(world, &blocked, of(permission, &[])).await?;
        let more = if holds == "ProjectOwner" {
            OWNER_LIFTS_IT
        } else {
            ""
        };
        let message = format!("{}{more}", beyond_a_block(title, "Read Incident"));
        assert_refused(&role, StatusCode::UNPROCESSABLE_ENTITY, &message);
    }
    let owner = person(
        world,
        &[allow("ProjectOwner"), block("ReadProjectIncident")],
    )
    .await?;
    let others = give(world, &owner, of("ReadProjectMonitor", &[])).await?;
    assert_eq!(others.status, StatusCode::OK, "{}", others.body);

    // A block of one label leaves what is limited to others.
    let of_l1 = Row {
        labels: vec![l1.clone()],
        ..block("ReadProjectIncident")
    };
    let partly = [editor.as_slice(), &[of_l1]].concat();
    let partly = person(world, &partly).await?;
    for reached in [[].as_slice(), &[l1], &[l1, l2]] {
        let role = give(world, &partly, of("IncidentMember", reached)).await?;
        refused(role, "Incident Member", "Read Incident");
    }
    let others = give(world, &partly, of("IncidentMember", &[l2])).await?;
    assert_eq!(others.status, StatusCode::OK, "{}", others.body);

    // A custom role gives a key no more.
    let custom = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "CustomRole" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{custom}', 1, '{project}', 'Everyone', '{custom}');
           INSERT INTO "CustomRolePermission" ("_id", "version", "projectId", "customRoleId", "permission", "scope")
           VALUES (gen_random_uuid(), 1, '{project}', '{custom}', 'ProjectMember', 'All');"#,
        project = world.project,
    )))
    .execute(&world.pool)
    .await?;
    let (name, value) = signed_in(&member);
    let given = ask(
        world,
        Method::POST,
        "/api/api-key-custom-role",
        (name, &value),
        json!({"data": {"apiKeyId": key, "customRoleId": custom}}),
    )
    .await?;
    assert_refused(
        &given,
        StatusCode::UNPROCESSABLE_ENTITY,
        "You can't give Everyone: it has Project Member, and your own access doesn't include that permission at the same or a broader scope. The \"Support\" team's block on Read Incident takes part of Project Member away from you.",
    );
    Ok(())
}

/// Nobody with a block builds a workflow that runs with the default permissions, as it acts as
/// Project Admin. So they give no key what builds one: with the key, they would. What no workflow
/// does, a block on it keeps nobody from giving.
async fn what_builds_workflows_goes_to_no_key_from_somebody_with_a_block(
    world: &World,
) -> TestResult {
    let editor = [
        allow("EditProjectApiKeyPermissions"),
        allow("ReadProjectApiKey"),
        allow("ReadWorkflow"),
        allow("EditWorkflowVariable"),
        allow("WorkflowAdmin"),
    ];
    let of = |permission: &str| json!({"permission": permission, "apiKeyId": world.key});
    let blocked = [editor.as_slice(), &[block("ReadProjectIncident")]].concat();
    let blocked = person(world, &blocked).await?;
    for (permission, title) in [
        ("WorkflowAdmin", "Workflow Admin"),
        ("EditWorkflowVariable", "Edit Workflow Variables"),
    ] {
        let refused = give(world, &blocked, of(permission)).await?;
        let message = format!("{BEYOND}. The \"Support\" team's block on Read Incident keeps you from building or changing a workflow that acts as Project Admin, which {title} allows.");
        assert_refused(&refused, StatusCode::UNPROCESSABLE_ENTITY, &message);
    }
    let reads = give(world, &blocked, of("ReadWorkflow")).await?;
    assert_eq!(reads.status, StatusCode::OK, "{}", reads.body);

    let elsewhere = [editor.as_slice(), &[block("DeleteProject")]].concat();
    let elsewhere = person(world, &elsewhere).await?;
    let builds = give(world, &elsewhere, of("WorkflowAdmin")).await?;
    assert_eq!(builds.status, StatusCode::OK, "{}", builds.body);
    Ok(())
}

/// What is put into a custom role goes to every API key that has it. So nobody puts into it what a
/// block takes from them: a Project Owner neither, who gives a team anything.
async fn a_role_that_a_key_has_gets_nothing_a_block_takes_from_its_giver(
    world: &World,
) -> TestResult {
    let owner = person(
        world,
        &[allow("ProjectOwner"), block("ReadProjectIncident")],
    )
    .await?;
    let (name, bearer) = signed_in(&owner);
    let credential = (name, bearer.as_str());
    let mut roles = Vec::new();
    for role in ["Exports", "Reports"] {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "CustomRole" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, $3, $1)"#,
        )
        .bind(&id)
        .bind(&world.project)
        .bind(role)
        .execute(&world.pool)
        .await?;
        roles.push(id);
    }
    let (of_the_key, of_none) = (&roles[0], &roles[1]);
    let path = "/api/api-key-custom-role";
    let gives = json!({"data": {"apiKeyId": world.key, "customRoleId": of_the_key}});
    let given = ask(world, Method::POST, path, credential, gives).await?;
    assert_eq!(given.status, StatusCode::OK, "{}", given.body);

    let refusal = format!(
        "An API key has this role, and would get Incident Member with it. {}{OWNER_LIFTS_IT}",
        beyond_a_block("Incident Member", "Read Incident")
    );
    let put = |role: &String, permission: &str, scope: &str| json!({"data": {"customRoleId": role, "permission": permission, "scope": scope}});
    let path = "/api/custom-role-permission";
    let whole = put(of_the_key, "IncidentMember", "All");
    let refused = ask(world, Method::POST, path, credential, whole).await?;
    assert_refused(&refused, StatusCode::UNPROCESSABLE_ENTITY, &refusal);
    // A key owns nothing, so it gets nothing of what is limited to that.
    let owned = put(of_the_key, "IncidentMember", "Owned");
    let owned = ask(world, Method::POST, path, credential, owned).await?;
    assert_eq!(owned.status, StatusCode::OK, "{}", owned.body);
    let row = owned.body["_id"]["value"]
        .as_str()
        .or_else(|| owned.body["_id"].as_str())
        .ok_or("the role's permission has no id")?;
    for data in [
        json!({"scope": "All"}),
        json!({"scope": "Labels", "labels": labels(&[&world.l1])}),
    ] {
        let wider = ask(
            world,
            Method::PUT,
            &format!("{path}/{row}"),
            credential,
            json!({ "data": data }),
        )
        .await?;
        assert_refused(&wider, StatusCode::UNPROCESSABLE_ENTITY, &refusal);
    }
    // What no block takes a part of, and what goes into a role that no key has, is theirs to give.
    for (role, permission) in [(of_the_key, "MonitorViewer"), (of_none, "IncidentMember")] {
        let given = put(role, permission, "All");
        let given = ask(world, Method::POST, path, credential, given).await?;
        assert_eq!(given.status, StatusCode::OK, "{}", given.body);
    }
    let held: Vec<String> = sqlx::query_scalar(
        r#"SELECT "permission" FROM "ApiKeyPermission" WHERE "apiKeyId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&world.key)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(held, ["MonitorViewer"]);
    Ok(())
}

/// A label that is blocked for somebody is the same one however its ID is written.
async fn a_blocked_label_is_known_however_its_id_is_written(world: &World) -> TestResult {
    let (key, l1, l2) = (&world.key, &world.l1, &world.l2);
    let editor = person(
        world,
        &[
            allow("EditProjectApiKeyPermissions"),
            allow("ReadProjectApiKey"),
            allow("ReadProjectIncident"),
            Row {
                labels: vec![l2.clone()],
                ..block("ReadProjectIncident")
            },
        ],
    )
    .await?;
    let on = |label: Value| json!({"permission": "ReadProjectIncident", "apiKeyId": key, "labels": [label]});
    for spelled in spellings_of_an_id(l2) {
        for label in [json!(spelled), json!({ "_id": spelled })] {
            let refused = give(world, &editor, on(label)).await?;
            assert_refused(
                &refused,
                StatusCode::UNPROCESSABLE_ENTITY,
                &blocked_from("Read Incident"),
            );
        }
    }
    let [_, capitals, ..] = spellings_of_an_id(l1);
    let given = give(world, &editor, on(json!({ "_id": capitals }))).await?;
    assert_eq!(given.status, StatusCode::OK, "{}", given.body);
    Ok(())
}

#[tokio::test]
async fn a_label_takes_the_permissions_saved_at_that_moment_with_it() -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    a_permission_saved_while_its_label_is_deleted_goes_with_it(&scene(&shared).await?).await
}

#[tokio::test]
async fn an_api_key_is_given_nothing_that_a_block_takes_from_its_giver() -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    what_a_block_takes_from_somebody_goes_to_no_key_inside_a_role(&scene(&shared).await?).await
}

#[tokio::test]
async fn an_api_key_is_given_nothing_that_builds_workflows_by_somebody_with_a_block() -> TestResult
{
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    what_builds_workflows_goes_to_no_key_from_somebody_with_a_block(&scene(&shared).await?).await
}

#[tokio::test]
async fn an_api_key_gets_nothing_by_its_role_that_a_block_takes_from_who_changes_it() -> TestResult
{
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    a_role_that_a_key_has_gets_nothing_a_block_takes_from_its_giver(&scene(&shared).await?).await
}

#[tokio::test]
async fn an_api_key_is_given_no_blocked_label_however_its_id_is_written() -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    a_blocked_label_is_known_however_its_id_is_written(&scene(&shared).await?).await
}

#[tokio::test]
async fn an_api_key_is_given_only_what_its_giver_holds_as_the_dashboard_asks_it() -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    someone_gives_a_key_only_what_they_hold_themselves(&scene(&shared).await?).await?;
    a_grant_limited_to_labels_or_to_what_is_owned_is_handed_on_no_wider(&scene(&shared).await?)
        .await?;
    a_key_holds_only_what_the_picker_offers_once_and_only_its_projects(&scene(&shared).await?)
        .await?;
    a_change_or_a_delete_that_widens_what_a_key_holds_is_held_to_the_ceiling(
        &scene(&shared).await?,
    )
    .await?;
    a_custom_roles_copy_on_a_key_is_changed_only_through_the_role(&scene(&shared).await?).await?;
    a_custom_role_goes_to_a_key_only_from_someone_who_could_give_it_each_permission(
        &scene(&shared).await?,
    )
    .await?;
    a_key_holds_a_permission_once_given_and_loses_it_once_taken(&scene(&shared).await?).await?;
    a_custom_role_taken_away_takes_what_it_gave_with_it(&scene(&shared).await?).await?;
    a_custom_roles_permission_taken_out_is_taken_from_its_teams_members(&scene(&shared).await?)
        .await?;
    a_permission_goes_with_the_last_of_its_labels(&scene(&shared).await?).await
}
