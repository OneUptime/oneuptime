//! What a team may be given, and who may hand it on, asked as the Dashboard asks it -
//! `POST /api/team-permission`, `POST`, `PUT` and `DELETE /api/team-member`, `POST
//! /api/team-custom-role`, `POST /api/custom-role-permission` - of the CRUD routes over the
//! server's hooks, with who is who read by `PgAuthResolver` from rows written as Node writes
//! them. The cases are Node's (`TeamPermissionService`, `TeamMemberService`,
//! `TeamCustomRoleService` and `CustomRolePermissionService` tests): someone hands a team -
//! or a person, by adding them to one - only what they hold themselves; an invitation is
//! accepted by the person invited alone; and a membership is left only through its delete.

use super::leaving_a_project_cleanup_pg::put;
use axum::body::Body;
use axum::Router;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{PgHookRegistry, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::hooks::register_model_hooks as register_domain_hooks;
use ou_model_hooks::{register_model_hooks, HookCache, ModelHookDeps};
use ou_testkit::{spellings_of_an_id, until_statements_wait, TestPgDatabase};
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("team-", "grant-", "ceiling-", "secret");

/// One database for every scene, and the API over it: making a database waits on a checkpoint
/// of the whole test server, so the scenes share one, each in projects of its own.
struct Shared {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
}

/// A scene: a project and two labels of it, over the shared database.
struct World {
    pool: PgPool,
    app: Router,
    project: String,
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

async fn insert_project(pool: &PgPool, id: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, $1, $1)"#,
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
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
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::new()
            .with_postgres(pool.clone())
            .with_cache(hook_cache),
    )?;
    register_domain_hooks(&mut hooks)?;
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
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    Ok(Some(Shared { _db: db, pool, app }))
}

async fn scene(shared: &Shared) -> TestResult<World> {
    let pool = shared.pool.clone();
    let project = Uuid::new_v4().to_string();
    insert_project(&pool, &project).await?;
    let l1 = insert_label(&pool, &project).await?;
    let l2 = insert_label(&pool, &project).await?;
    Ok(World {
        pool,
        app: shared.app.clone(),
        project,
        l1,
        l2,
    })
}

/// Someone signed in: a member of a team of the project of their own, called Support, that gives
/// them `rows`. Their session's token.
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
    create_as(world, (name, &value), path, data).await
}

/// `POST /api/<path>` of `data`, with `credential`.
async fn create_as(
    world: &World,
    credential: (&str, &str),
    path: &str,
    data: Value,
) -> TestResult<Answer> {
    let path = format!("/api/{path}");
    ask(
        world,
        Method::POST,
        &path,
        credential,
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

/// A team of the scene's project giving `rows`, its permissions editable or not: its id.
async fn team(world: &World, name: &str, editable: bool, rows: &[Row]) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "isPermissionsEditable")
        VALUES ($1::uuid, 1, $2::uuid, $3, $1, $4)"#,
    )
    .bind(&id)
    .bind(&world.project)
    .bind(name)
    .bind(editable)
    .execute(&world.pool)
    .await?;
    for row in rows {
        let row_id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
            VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, $5, $6)"#,
        )
        .bind(&row_id)
        .bind(&world.project)
        .bind(&id)
        .bind(row.permission)
        .bind(row.block)
        .bind(row.scope)
        .execute(&world.pool)
        .await?;
        for label in &row.labels {
            sqlx::query(
                r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
            )
            .bind(&row_id)
            .bind(label)
            .execute(&world.pool)
            .await?;
        }
    }
    Ok(id)
}

/// Somebody with an account who is in no team of the scene's project: their user id.
async fn somebody_outside(world: &World) -> TestResult<String> {
    let (_, user) = person_with_id(world, &[]).await?;
    sqlx::query(r#"DELETE FROM "TeamMember" WHERE "userId" = $1::uuid"#)
        .bind(&user)
        .execute(&world.pool)
        .await?;
    Ok(user)
}

/// `user` in `team`, accepted: the membership's id.
async fn join(world: &World, user: &str, team: &str) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
        VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4::uuid, true)"#,
    )
    .bind(&id)
    .bind(&world.project)
    .bind(team)
    .bind(user)
    .execute(&world.pool)
    .await?;
    Ok(id)
}

/// `user` invited to `team`, not accepted yet: the membership's id.
async fn invite(world: &World, user: &str, team: &str) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
        VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4::uuid, false)"#,
    )
    .bind(&id)
    .bind(&world.project)
    .bind(team)
    .bind(user)
    .execute(&world.pool)
    .await?;
    Ok(id)
}

/// Whether the membership `id` is accepted, as the database holds it.
async fn is_accepted(world: &World, id: &str) -> TestResult<bool> {
    Ok(sqlx::query_scalar(
        r#"SELECT "hasAcceptedInvitation" FROM "TeamMember" WHERE "_id" = $1::uuid"#,
    )
    .bind(id)
    .fetch_one(&world.pool)
    .await?)
}

/// `PUT /api/team-member/<id>` of `data`, as `token`'s person: the Dashboard's change of a
/// membership.
async fn change_membership(
    world: &World,
    token: &str,
    id: &str,
    data: Value,
) -> TestResult<Answer> {
    let (name, value) = signed_in(token);
    ask(
        world,
        Method::PUT,
        &format!("/api/team-member/{id}"),
        (name, &value),
        json!({ "data": data }),
    )
    .await
}

/// `PUT /api/team-member/<id>` of `data` across the person's projects, as the Dashboard's list
/// of invitations accepts one (`is-multi-tenant-query`, no project named).
async fn change_membership_across_projects(
    world: &World,
    token: &str,
    id: &str,
    data: Value,
) -> TestResult<Answer> {
    let request = Request::builder()
        .method(Method::PUT)
        .uri(format!("/api/team-member/{id}"))
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .header("is-multi-tenant-query", "true")
        .body(Body::from(serde_json::to_vec(&json!({ "data": data }))?))?;
    let response =
        tokio::time::timeout(Duration::from_secs(60), world.app.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok(Answer { status, body })
}

/// A custom role of the scene's project holding `rows`: its id.
async fn role(world: &World, name: &str, rows: &[Row]) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "CustomRole" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, $3, $1)"#,
    )
    .bind(&id)
    .bind(&world.project)
    .bind(name)
    .execute(&world.pool)
    .await?;
    for row in rows {
        let row_id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "CustomRolePermission" ("_id", "version", "projectId", "customRoleId", "permission", "scope")
            VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, $5)"#,
        )
        .bind(&row_id)
        .bind(&world.project)
        .bind(&id)
        .bind(row.permission)
        .bind(row.scope)
        .execute(&world.pool)
        .await?;
        for label in &row.labels {
            sqlx::query(
                r#"INSERT INTO "CustomRolePermissionLabel" ("customRolePermissionId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
            )
            .bind(&row_id)
            .bind(label)
            .execute(&world.pool)
            .await?;
        }
    }
    Ok(id)
}

/// An API key of the scene's project: its id.
async fn api_key(world: &World) -> TestResult<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "expiresAt", "apiKey", "isEnabled")
        VALUES ($1::uuid, 1, $2::uuid, 'Exports', $1, now() + interval '1 year', $1, true)"#,
    )
    .bind(&id)
    .bind(&world.project)
    .execute(&world.pool)
    .await?;
    Ok(id)
}

/// [`api_key`], holding `rows`: the value it is used with.
async fn usable_key(world: &World, rows: &[Row]) -> TestResult<String> {
    let id = api_key(world).await?;
    let value = Uuid::new_v4().to_string();
    sqlx::query(
        r#"UPDATE "ApiKey" SET "apiKey" = encode(sha256(convert_to($2 || $3, 'UTF8')), 'hex') WHERE "_id" = $1::uuid"#,
    )
    .bind(&id)
    .bind(SECRET)
    .bind(&value)
    .execute(&world.pool)
    .await?;
    for row in rows {
        sqlx::query(
            r#"INSERT INTO "ApiKeyPermission" ("_id", "version", "projectId", "apiKeyId", "permission", "isBlockPermission")
            VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, $3, $4)"#,
        )
        .bind(&world.project)
        .bind(&id)
        .bind(row.permission)
        .bind(row.block)
        .execute(&world.pool)
        .await?;
    }
    Ok(value)
}

fn grant_refused(title: &str) -> String {
    format!(
        "You cannot grant {title} because your own access does not include that permission at an equal or broader scope."
    )
}

async fn a_team_is_given_only_what_its_giver_holds(world: &World) -> TestResult {
    let (l1, l2) = (&world.l1, &world.l2);
    let target = team(world, "Responders", true, &[]).await?;
    let owners = team(world, "Owners", false, &[allow("ProjectOwner")]).await?;
    let admin = person(world, &[allow("ProjectAdmin")]).await?;
    let give = |token: &str, data: Value| {
        let token = token.to_string();
        async move { create(world, &token, "team-permission", data).await }
    };

    // A Project Admin hands on the Project Admin it holds, never Project Owner.
    let refused = give(
        &admin,
        json!({"teamId": target, "permission": "ProjectOwner"}),
    )
    .await?;
    assert_refused(
        &refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        &grant_refused("Project Owner"),
    );
    let refused = give(
        &admin,
        json!({"teamId": target, "permission": "DeleteProject"}),
    )
    .await?;
    assert_refused(
        &refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        &grant_refused("Delete Project"),
    );
    let given = give(
        &admin,
        json!({"teamId": target, "permission": "ProjectAdmin"}),
    )
    .await?;
    assert_eq!(given.status, StatusCode::OK, "{}", given.body);

    // A grant limited to labels is handed on for those labels only.
    let editor = person(
        world,
        &[
            allow("EditProjectTeamPermissions"),
            on_labels("MonitorViewer", &[l1]),
        ],
    )
    .await?;
    for wider in [
        json!({"teamId": target, "permission": "MonitorViewer", "scope": "All"}),
        json!({"teamId": target, "permission": "MonitorViewer", "scope": "Labels", "labels": labels(&[l1, l2])}),
    ] {
        let refused = give(&editor, wider).await?;
        assert_refused(
            &refused,
            StatusCode::UNPROCESSABLE_ENTITY,
            &grant_refused("Monitor Viewer"),
        );
    }
    let within = give(
        &editor,
        json!({"teamId": target, "permission": "MonitorViewer", "scope": "Labels", "labels": labels(&[l1])}),
    )
    .await?;
    assert_eq!(within.status, StatusCode::OK, "{}", within.body);

    // What no picker offers, or a team whose permissions can't change, a Project Owner may not
    // give either; and a permission is given once.
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let support = give(
        &owner,
        json!({"teamId": target, "permission": "CustomerSupport"}),
    )
    .await?;
    assert_refused(
        &support,
        StatusCode::BAD_REQUEST,
        "Customer Support can't be given to a team. Pick one of the permissions Add Permission lists on the team's page.",
    );
    let locked = give(&owner, json!({"teamId": owners, "permission": "ReadAlert"})).await?;
    assert_refused(
        &locked,
        StatusCode::BAD_REQUEST,
        "You cannot create new permissions for this team because this team is not editable",
    );
    let again = give(
        &owner,
        json!({"teamId": target, "permission": "ProjectAdmin"}),
    )
    .await?;
    assert_refused(
        &again,
        StatusCode::BAD_REQUEST,
        "This permission is already assigned to this team.",
    );
    let deletes = give(
        &owner,
        json!({"teamId": target, "permission": "DeleteProject"}),
    )
    .await?;
    assert_eq!(deletes.status, StatusCode::OK, "{}", deletes.body);
    Ok(())
}

/// A row whose scope is sent as nothing, or left out, holds every record, and one sent in a typed
/// value what that says: somebody whose own access is limited to a label gives neither, whatever
/// labels the row has.
async fn a_permissions_scope_is_weighed_as_the_row_will_hold_it(world: &World) -> TestResult {
    let on_l1 = labels(&[&world.l1]);
    let target = team(world, "Responders", true, &[]).await?;
    let limited_row = on_labels("ProjectAdmin", &[&world.l1]);
    let limited = team(world, "One Label", true, std::slice::from_ref(&limited_row)).await?;
    let viewers_row = on_labels("MonitorViewer", &[&world.l1]);
    let editor = person(
        world,
        &[
            allow("ProjectMember"),
            allow("EditProjectTeamPermissions"),
            limited_row,
            viewers_row,
        ],
    )
    .await?;
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let held = |team: &str| {
        sqlx::query_as::<_, (String, String)>(
            r#"SELECT "permission", "scope" FROM "TeamPermission" WHERE "teamId" = $1::uuid
               ORDER BY "permission""#,
        )
        .bind(team.to_string())
        .fetch_all(&world.pool)
    };
    let give = |permission: &str, scope: Option<Value>| {
        let mut row = json!({ "teamId": target, "permission": permission, "labels": on_l1 });
        if let Some(scope) = scope {
            row["scope"] = scope;
        }
        create(world, &editor, "team-permission", row)
    };
    let typed = |scope: &str| json!({ "_type": "Name", "value": scope });

    for (permission, title, scope) in [
        ("ProjectAdmin", "Project Admin", None),
        ("ProjectAdmin", "Project Admin", Some(Value::Null)),
        ("ProjectAdmin", "Project Admin", Some(json!(""))),
        ("ProjectAdmin", "Project Admin", Some(typed("All"))),
        ("ProjectAdmin", "Project Admin", Some(typed("Owned"))),
        ("MonitorViewer", "Monitor Viewer", Some(typed("Owned"))),
    ] {
        let refused = give(permission, scope.clone()).await?;
        assert_eq!(
            (refused.status, refused.message()),
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                grant_refused(title).as_str()
            ),
            "{permission} {scope:?}: {}",
            refused.body
        );
    }
    assert!(held(&target).await?.is_empty());

    // What they hold they give: the labels limit a Monitor Viewer whatever the scope.
    for (permission, scope) in [
        ("MonitorViewer", None),
        ("ProjectAdmin", Some(typed("Labels"))),
    ] {
        let given = give(permission, scope).await?;
        assert_eq!(given.status, StatusCode::OK, "{permission}: {}", given.body);
    }
    let row = |permission: &str, scope: &str| (permission.to_string(), scope.to_string());
    assert_eq!(
        held(&target).await?,
        [row("MonitorViewer", "All"), row("ProjectAdmin", "Labels")]
    );

    // A row they could give is not made into one they could not.
    let id: String =
        sqlx::query_scalar(r#"SELECT "_id"::text FROM "TeamPermission" WHERE "teamId" = $1::uuid"#)
            .bind(&limited)
            .fetch_one(&world.pool)
            .await?;
    let uri = format!("/api/team-permission/{id}");
    let change = |token: &str, scope: &Value| {
        let (name, value) = signed_in(token);
        let (uri, body) = (uri.clone(), json!({ "data": { "scope": scope } }));
        async move { ask(world, Method::PUT, &uri, (name, &value), body).await }
    };
    for scope in [Value::Null, json!(""), typed("All"), typed("Owned")] {
        let refused = change(&editor, &scope).await?;
        assert_eq!(
            (refused.status, refused.message()),
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                grant_refused("Project Admin").as_str()
            ),
            "{scope}: {}",
            refused.body
        );
        assert_eq!(held(&limited).await?, [row("ProjectAdmin", "Labels")]);
    }
    let widened = change(&owner, &Value::Null).await?;
    assert_eq!(widened.status, StatusCode::OK, "{}", widened.body);
    assert_eq!(held(&limited).await?, [row("ProjectAdmin", "All")]);
    Ok(())
}

async fn someone_joins_a_team_only_through_who_could_grant_its_rows(world: &World) -> TestResult {
    let owners = team(world, "Owners", false, &[allow("ProjectOwner")]).await?;
    let members = team(world, "Members", false, &[allow("ProjectMember")]).await?;
    let billing = team(world, "Billing", true, &[allow("BillingAdmin")]).await?;
    let responders = team(world, "Responders", true, &[allow("ProjectAdmin")]).await?;
    let admin = person(world, &[allow("ProjectAdmin")]).await?;
    let blocked_admin = person(
        world,
        &[allow("ProjectAdmin"), block("ReadProjectIncident")],
    )
    .await?;
    let (_, newcomer) = person_with_id(world, &[]).await?;
    let (_, second_newcomer) = person_with_id(world, &[]).await?;
    let invite = |token: &str, team: &str, user: &str| {
        let (token, team, user) = (token.to_string(), team.to_string(), user.to_string());
        async move {
            create(
                world,
                &token,
                "team-member",
                json!({"teamId": team, "userId": user}),
            )
            .await
        }
    };
    // A Project Admin may not bring anyone into Owners or Billing: neither is covered by Project Admin.
    let refused = invite(&admin, &owners, &newcomer).await?;
    assert_refused(
        &refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        &grant_refused("Project Owner"),
    );
    let refused_billing = invite(&admin, &billing, &newcomer).await?;
    assert_refused(
        &refused_billing,
        StatusCode::UNPROCESSABLE_ENTITY,
        &grant_refused("Billing Admin"),
    );
    // Any block row holds a Project Admin back to exact-permission delegation, so they cannot
    // invite to Members.
    let refused_blocked = invite(&blocked_admin, &members, &second_newcomer).await?;
    assert_refused(
        &refused_blocked,
        StatusCode::UNPROCESSABLE_ENTITY,
        &format!(
            "{} The \"Support\" team's block on Read Incident takes part of Project Member away from you.",
            grant_refused("Project Member")
        ),
    );
    let in_owners: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember" WHERE "teamId" = $1::uuid AND "userId" = $2::uuid"#,
    )
    .bind(&owners)
    .bind(&newcomer)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(in_owners, 0);
    // An unblocked Project Admin can invite to Members (Project Member is covered by Project Admin)
    // as well as Responders; a Project Owner can invite into any team.
    let joined_members = invite(&admin, &members, &newcomer).await?;
    assert_eq!(
        joined_members.status,
        StatusCode::OK,
        "{}",
        joined_members.body
    );
    let joined = invite(&admin, &responders, &newcomer).await?;
    assert_eq!(joined.status, StatusCode::OK, "{}", joined.body);
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let joined = invite(&owner, &owners, &newcomer).await?;
    assert_eq!(joined.status, StatusCode::OK, "{}", joined.body);
    Ok(())
}

async fn taking_someone_out_of_a_team_lifts_its_blocks_only_for_who_could_grant_them(
    world: &World,
) -> TestResult {
    let readers = team(world, "Readers", true, &[allow("ReadProjectIncident")]).await?;
    let quiet = team(world, "Quiet", true, &[block("ReadProjectIncident")]).await?;
    let no_delete = team(world, "NoDelete", true, &[block("DeleteProject")]).await?;
    let (_, member) = person_with_id(world, &[]).await?;
    join(world, &member, &readers).await?;
    let blocked = join(world, &member, &quiet).await?;
    let blocked_delete = join(world, &member, &no_delete).await?;
    let blocked_admin = person(
        world,
        &[allow("ProjectAdmin"), block("ReadProjectIncident")],
    )
    .await?;
    let admin = person(world, &[allow("ProjectAdmin")]).await?;
    let removal = format!("/api/team-member/{blocked}");
    // A blocked Project Admin cannot lift a block on ReadProjectIncident.
    let (name, value) = signed_in(&blocked_admin);
    let refused = ask(world, Method::DELETE, &removal, (name, &value), json!({})).await?;
    assert_refused(
        &refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        "You cannot remove this member from the Quiet team: it blocks Read Incident for them, and your own access does not include that permission at an equal or broader scope, so you cannot lift that block. The \"Support\" team's block on Read Incident takes it away from you.",
    );
    // An unblocked Project Admin covers ReadProjectIncident, so they can lift Quiet's block,
    // but still cannot lift a block on DeleteProject (not covered by Project Admin).
    let (name, value) = signed_in(&admin);
    let removed_quiet = ask(world, Method::DELETE, &removal, (name, &value), json!({})).await?;
    assert_eq!(
        removed_quiet.status,
        StatusCode::OK,
        "{}",
        removed_quiet.body
    );
    let delete_removal = format!("/api/team-member/{blocked_delete}");
    let refused_delete = ask(
        world,
        Method::DELETE,
        &delete_removal,
        (name, &value),
        json!({}),
    )
    .await?;
    assert_refused(
        &refused_delete,
        StatusCode::UNPROCESSABLE_ENTITY,
        "You cannot remove this member from the NoDelete team: it blocks Delete Project for them, and your own access does not include that permission at an equal or broader scope, so you cannot lift that block.",
    );
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let (name, value) = signed_in(&owner);
    let removed = ask(
        world,
        Method::DELETE,
        &delete_removal,
        (name, &value),
        json!({}),
    )
    .await?;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.body);
    Ok(())
}

/// Whoever is taken off a team while an invitation to another one waits for them joins that one
/// without the first one's block, and whoever is taken off their last team comes back without it
/// where the project's single sign-on, or its SCIM, puts them on another: neither is done by
/// somebody who could not lift the block. Otherwise the last team, and the only invitation, ends as
/// before.
async fn whoever_can_still_join_is_rid_of_a_block_only_by_who_could_lift_it(
    world: &World,
) -> TestResult {
    let readers = team(world, "Readers", true, &[allow("ReadProjectIncident")]).await?;
    let quiet = team(world, "Quiet", true, &[block("ReadProjectIncident")]).await?;
    let admin = person(world, &[allow("ProjectAdmin")]).await?;
    let blocked_admin = person(
        world,
        &[allow("ProjectAdmin"), block("ReadProjectIncident")],
    )
    .await?;
    let remove = |token: &str, membership: &str| {
        let (name, value) = signed_in(token);
        let uri = format!("/api/team-member/{membership}");
        async move { ask(world, Method::DELETE, &uri, (name, &value), json!({})).await }
    };
    let refused = |answer: &Answer| {
        assert_refused(
            answer,
            StatusCode::UNPROCESSABLE_ENTITY,
            "You cannot remove this member from the Quiet team: it blocks Read Incident for them, and your own access does not include that permission at an equal or broader scope, so you cannot lift that block. The \"Support\" team's block on Read Incident takes it away from you.",
        );
    };

    // Two invitations wait: the one to the team that blocks something, and another.
    let invited = somebody_outside(world).await?;
    let to_readers = invite(world, &invited, &readers).await?;
    let to_quiet = invite(world, &invited, &quiet).await?;
    refused(&remove(&blocked_admin, &to_quiet).await?);
    for invitation in [&to_readers, &to_quiet] {
        let taken_back = remove(&blocked_admin, invitation).await?;
        assert_eq!(taken_back.status, StatusCode::OK, "{}", taken_back.body);
    }

    // The team somebody is in, and an invitation to another.
    let member = somebody_outside(world).await?;
    let in_quiet = join(world, &member, &quiet).await?;
    invite(world, &member, &readers).await?;
    refused(&remove(&blocked_admin, &in_quiet).await?);
    let removed = remove(&admin, &in_quiet).await?;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.body);

    // The last team, before and after single sign-on, or SCIM, puts people on another.
    let mut conn = world.pool.acquire().await?;
    for (provider, teams, names) in [
        ("ProjectSSO", "ProjectSsoTeam", "projectSsoId"),
        ("ProjectSCIM", "ProjectScimTeam", "projectScimId"),
    ] {
        let member = somebody_outside(world).await?;
        let in_quiet = join(world, &member, &quiet).await?;
        let removed = remove(&blocked_admin, &in_quiet).await?;
        assert_eq!(removed.status, StatusCode::OK, "{}", removed.body);
        let given = json!({ "projectId": world.project, "isEnabled": true });
        let id = put(&mut conn, provider, given).await;
        let id = id.map_err(|err| err.to_string())?;
        let puts_on =
            format!(r#"INSERT INTO "{teams}" ("{names}", "teamId") VALUES ($1, $2::uuid)"#);
        sqlx::query(AssertSqlSafe(puts_on))
            .bind(id)
            .bind(&readers)
            .execute(&mut *conn)
            .await?;
        let in_quiet = join(world, &member, &quiet).await?;
        refused(&remove(&blocked_admin, &in_quiet).await?);
        let removed = remove(&admin, &in_quiet).await?;
        assert_eq!(removed.status, StatusCode::OK, "{}", removed.body);
        let off = format!(r#"DELETE FROM "{teams}" WHERE "{names}" = $1"#);
        sqlx::query(AssertSqlSafe(off))
            .bind(id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

async fn a_custom_role_goes_to_a_team_only_from_who_could_give_it_each_permission(
    world: &World,
) -> TestResult {
    let target = team(world, "Responders", true, &[]).await?;
    let owners = team(world, "Owners", false, &[allow("ProjectOwner")]).await?;
    let deleters = role(world, "Deleters", &[allow("DeleteProject")]).await?;
    let admin = person(world, &[allow("ProjectAdmin")]).await?;
    let refused = create(
        world,
        &admin,
        "team-custom-role",
        json!({"teamId": target, "customRoleId": deleters}),
    )
    .await?;
    assert_refused(
        &refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        "You can't give Deleters: it has Delete Project, and your own access doesn't include that permission at the same or a broader scope.",
    );
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let locked = create(
        world,
        &owner,
        "team-custom-role",
        json!({"teamId": owners, "customRoleId": deleters}),
    )
    .await?;
    assert_refused(
        &locked,
        StatusCode::BAD_REQUEST,
        "This team's permissions can't be changed, so it can't be given a custom role. Create a team of your own and give the role to it.",
    );
    let given = create(
        world,
        &owner,
        "team-custom-role",
        json!({"teamId": target, "customRoleId": deleters}),
    )
    .await?;
    assert_eq!(given.status, StatusCode::OK, "{}", given.body);
    let copies: Vec<String> = sqlx::query_scalar(
        r#"SELECT "permission" FROM "TeamPermission" WHERE "teamId" = $1::uuid AND "customRoleId" = $2::uuid"#,
    )
    .bind(&target)
    .bind(&deleters)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(copies, ["DeleteProject"]);
    let again = create(
        world,
        &owner,
        "team-custom-role",
        json!({"teamId": target, "customRoleId": deleters}),
    )
    .await?;
    assert_refused(
        &again,
        StatusCode::BAD_REQUEST,
        "This team already has this role.",
    );
    assert_eq!(again.body["refusalCode"], "value_taken", "{}", again.body);
    Ok(())
}

async fn a_permission_goes_into_a_role_only_from_who_could_give_it_to_a_team(
    world: &World,
) -> TestResult {
    let reporters = role(world, "Reporters", &[]).await?;
    let admin = person(world, &[allow("ProjectAdmin")]).await?;
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let add = |token: &str, data: Value| {
        let token = token.to_string();
        async move { create(world, &token, "custom-role-permission", data).await }
    };
    let refused = add(
        &admin,
        json!({"customRoleId": reporters, "permission": "DeleteProject", "scope": "All"}),
    )
    .await?;
    assert_refused(
        &refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        &grant_refused("Delete Project"),
    );
    let owner_role = add(
        &owner,
        json!({"customRoleId": reporters, "permission": "ProjectOwner", "scope": "All"}),
    )
    .await?;
    assert_refused(
        &owner_role,
        StatusCode::BAD_REQUEST,
        "Project Owner can't be part of a custom role. Add people to the Owners team to make them Project Owners.",
    );
    let unscoped_labels = add(
        &owner,
        json!({"customRoleId": reporters, "permission": "IncidentMember", "scope": "All", "labels": labels(&[&world.l1])}),
    )
    .await?;
    assert_refused(
        &unscoped_labels,
        StatusCode::BAD_REQUEST,
        "Labels limit a permission only with the scope Labels. Pick the scope Labels, or leave the labels out.",
    );
    let added = add(
        &owner,
        json!({"customRoleId": reporters, "permission": "IncidentMember", "scope": "All"}),
    )
    .await?;
    assert_eq!(added.status, StatusCode::OK, "{}", added.body);
    let again = add(
        &owner,
        json!({"customRoleId": reporters, "permission": "IncidentMember", "scope": "All"}),
    )
    .await?;
    assert_refused(
        &again,
        StatusCode::BAD_REQUEST,
        "Reporters already has Incident Member.",
    );
    Ok(())
}

/// A permission limited to labels is given on no wider by changing its labels by their entries
/// (`addToList`, `removeFromList`) than by sending them whole (#17647): a team's permission, an API
/// key's and a custom role's. The editor holds Monitor Viewer for the records of two labels.
async fn a_permissions_labels_changed_by_their_entries_are_weighed_like_the_whole_list(
    world: &World,
) -> TestResult {
    let (l1, l2) = (&world.l1, &world.l2);
    let unheld = insert_label(&world.pool, &world.project).await?;
    let target = team(world, "Responders", true, &[]).await?;
    let watchers = role(world, "Watchers", &[]).await?;
    let key = api_key(world).await?;
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let editor = person(
        world,
        &[
            allow("ProjectMember"),
            allow("EditProjectTeamPermissions"),
            allow("ReadProjectApiKey"),
            allow("EditProjectApiKeyPermissions"),
            on_labels("MonitorViewer", &[l1, l2]),
        ],
    )
    .await?;
    let beyond_team = grant_refused("Monitor Viewer");
    let beyond_key = "You cannot grant an API key permission beyond your own authority";
    let no_label = "Pick at least one label for the scope Labels, or pick All.";
    for (path, holder, column, no_label_left, unheld_label) in [
        (
            "team-permission",
            json!({ "teamId": target }),
            "TeamPermissionLabel.teamPermissionId",
            (StatusCode::UNPROCESSABLE_ENTITY, beyond_team.as_str()),
            beyond_team.as_str(),
        ),
        (
            "api-key-permission",
            json!({ "apiKeyId": key }),
            "ApiKeyPermissionLabel.apiKeyPermissionId",
            (StatusCode::UNPROCESSABLE_ENTITY, beyond_key),
            beyond_key,
        ),
        (
            "custom-role-permission",
            json!({ "customRoleId": watchers }),
            "CustomRolePermissionLabel.customRolePermissionId",
            (StatusCode::BAD_REQUEST, no_label),
            beyond_team.as_str(),
        ),
    ] {
        let mut permission = holder;
        permission["permission"] = json!("MonitorViewer");
        permission["labels"] = labels(&[l1]);
        if path != "api-key-permission" {
            permission["scope"] = json!("Labels");
        }
        let given = create(world, &editor, path, permission).await?;
        assert_eq!(given.status, StatusCode::OK, "{path}: {}", given.body);
        let id = given.body["_id"]
            .as_str()
            .or_else(|| given.body["data"]["_id"].as_str())
            .unwrap_or_default();
        let changed = |token: &str, body: Value| {
            let (name, value) = signed_in(token);
            let uri = format!("/api/{path}/{id}");
            async move { ask(world, Method::PUT, &uri, (name, &value), body).await }
        };
        let held = || labels_held(world, column, id);

        // Without a label it reaches every monitor of the project; with one the editor does not
        // hold, its monitors too.
        for (body, (status, message)) in [
            (json!({ "data": { "labels": [] } }), no_label_left),
            (
                json!({ "removeFromList": { "labels": [l1] } }),
                no_label_left,
            ),
            (
                json!({ "data": { "labels": [l1, unheld] } }),
                (StatusCode::UNPROCESSABLE_ENTITY, unheld_label),
            ),
            (
                json!({ "addToList": { "labels": [unheld] } }),
                (StatusCode::UNPROCESSABLE_ENTITY, unheld_label),
            ),
        ] {
            let refused = changed(&editor, body.clone()).await?;
            assert_eq!(
                (refused.status, refused.message()),
                (status, message),
                "{path} {body}: {}",
                refused.body
            );
            assert_eq!(held().await?, sorted(&[l1]), "{path} {body}");
        }

        // The labels they hold they add and take off.
        let added = changed(&editor, json!({ "addToList": { "labels": [l2] } })).await?;
        assert_eq!(added.status, StatusCode::OK, "{path}: {}", added.body);
        assert_eq!(held().await?, sorted(&[l1, l2]), "{path}");
        let taken_off = changed(&editor, json!({ "removeFromList": { "labels": [l1] } })).await?;
        assert_eq!(
            taken_off.status,
            StatusCode::OK,
            "{path}: {}",
            taken_off.body
        );
        assert_eq!(held().await?, sorted(&[l2]), "{path}");

        // A Project Owner adds any label.
        let by_owner = changed(&owner, json!({ "addToList": { "labels": [unheld] } })).await?;
        assert_eq!(by_owner.status, StatusCode::OK, "{path}: {}", by_owner.body);
        assert_eq!(held().await?, sorted(&[l2, &unheld]), "{path}");
    }
    Ok(())
}

fn sorted(ids: &[&String]) -> Vec<String> {
    let mut ids: Vec<String> = ids.iter().map(|id| (*id).clone()).collect();
    ids.sort_unstable();
    ids
}

/// The labels the permission row `id` holds: `<join table>.<its column for the row>`.
async fn labels_held(world: &World, column: &str, id: &str) -> TestResult<Vec<String>> {
    let (table, row) = column.split_once('.').ok_or("no join table")?;
    let sql = format!(r#"SELECT "labelId"::text FROM "{table}" WHERE "{row}" = $1::uuid"#);
    let mut ids: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(&world.pool)
        .await?;
    ids.sort_unstable();
    Ok(ids)
}

const ONLY_THE_INVITEE_ACCEPTS: &str =
    "Only the person invited can accept an invitation to a team.";
const LEFT_THROUGH_ITS_DELETE: &str =
    "An accepted team membership must be removed through the leave flow.";

/// Someone who may change memberships - and `CurrentUser` on the column, which every signed-in
/// person holds - may still not accept somebody else's invitation, however the write spells it:
/// the invitee accepts it themselves.
async fn an_invitation_is_accepted_only_by_the_person_invited(world: &World) -> TestResult {
    let responders = team(world, "Responders", true, &[allow("ReadProjectIncident")]).await?;
    // Someone who may change the project's memberships.
    let admin = person(world, &[allow("EditProjectTeam"), allow("ReadProjectTeam")]).await?;
    let (invitee_token, invitee) = person_with_id(world, &[]).await?;
    let (other_token, _) = person_with_id(world, &[]).await?;
    let invitation = invite(world, &invitee, &responders).await?;
    for (token, data) in [
        (&admin, json!({"hasAcceptedInvitation": true})),
        (&admin, json!({"hasAcceptedInvitation": "true"})),
        (&admin, json!({"hasAcceptedInvitation": 1})),
        (
            &admin,
            json!({"invitationAcceptedAt": "2026-12-18T00:00:00.000Z"}),
        ),
    ] {
        let refused = change_membership(world, token, &invitation, data.clone()).await?;
        assert_refused(
            &refused,
            StatusCode::UNPROCESSABLE_ENTITY,
            ONLY_THE_INVITEE_ACCEPTS,
        );
        assert!(!is_accepted(world, &invitation).await?, "{data}");
    }
    // Somebody holding nothing but `CurrentUser` writes only their own memberships.
    change_membership(
        world,
        &other_token,
        &invitation,
        json!({"hasAcceptedInvitation": true}),
    )
    .await?;
    assert!(!is_accepted(world, &invitation).await?);
    // The invitee accepts it from their list of invitations.
    let accepted = change_membership_across_projects(
        world,
        &invitee_token,
        &invitation,
        json!({
            "hasAcceptedInvitation": true,
            "invitationAcceptedAt": {"_type": "DateTime", "value": "2026-12-18T00:00:00.000Z"},
        }),
    )
    .await?;
    assert_eq!(accepted.status, StatusCode::OK, "{}", accepted.body);
    assert!(is_accepted(world, &invitation).await?);
    Ok(())
}

/// Marking a membership not accepted would take somebody out of a team without its delete -
/// past the rule that the Owners team keeps a member, and the clean-up of what it gave - so no
/// write of the flag to `false` goes through, the person's own included. The delete keeps the
/// rule.
async fn a_membership_is_left_only_through_its_delete(world: &World) -> TestResult {
    let owners = team(world, "Owners", false, &[allow("ProjectOwner")]).await?;
    sqlx::query(r#"UPDATE "Team" SET "shouldHaveAtLeastOneMember" = true WHERE "_id" = $1::uuid"#)
        .bind(&owners)
        .execute(&world.pool)
        .await?;
    let (owner_token, owner) = person_with_id(world, &[]).await?;
    let membership = join(world, &owner, &owners).await?;
    let admin = person(
        world,
        &[allow("InviteProjectTeamMembers"), allow("ReadProjectTeam")],
    )
    .await?;
    for (token, data) in [
        (&admin, json!({"hasAcceptedInvitation": false})),
        (&admin, json!({"hasAcceptedInvitation": "no"})),
        (&admin, json!({"hasAcceptedInvitation": 0})),
        (&owner_token, json!({"hasAcceptedInvitation": false})),
    ] {
        let refused = change_membership(world, token, &membership, data.clone()).await?;
        assert_refused(
            &refused,
            StatusCode::UNPROCESSABLE_ENTITY,
            LEFT_THROUGH_ITS_DELETE,
        );
        assert!(is_accepted(world, &membership).await?, "{data}");
    }
    let remover = person(world, &[allow("ProjectAdmin")]).await?;
    let (name, value) = signed_in(&remover);
    let removal = format!("/api/team-member/{membership}");
    let kept = ask(world, Method::DELETE, &removal, (name, &value), json!({})).await?;
    assert_refused(
        &kept,
        StatusCode::BAD_REQUEST,
        "This team should have at least 1 member who has accepted the invitation.",
    );
    assert!(is_accepted(world, &membership).await?);
    Ok(())
}

#[tokio::test]
async fn a_team_and_its_members_are_handed_only_what_the_giver_holds_as_the_dashboard_asks_it(
) -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    a_team_is_given_only_what_its_giver_holds(&scene(&shared).await?).await?;
    a_permissions_scope_is_weighed_as_the_row_will_hold_it(&scene(&shared).await?).await?;
    someone_joins_a_team_only_through_who_could_grant_its_rows(&scene(&shared).await?).await?;
    taking_someone_out_of_a_team_lifts_its_blocks_only_for_who_could_grant_them(
        &scene(&shared).await?,
    )
    .await?;
    whoever_can_still_join_is_rid_of_a_block_only_by_who_could_lift_it(&scene(&shared).await?)
        .await?;
    a_custom_role_goes_to_a_team_only_from_who_could_give_it_each_permission(
        &scene(&shared).await?,
    )
    .await?;
    a_permission_goes_into_a_role_only_from_who_could_give_it_to_a_team(&scene(&shared).await?)
        .await?;
    a_permissions_labels_changed_by_their_entries_are_weighed_like_the_whole_list(
        &scene(&shared).await?,
    )
    .await?;
    an_invitation_is_accepted_only_by_the_person_invited(&scene(&shared).await?).await?;
    a_membership_is_left_only_through_its_delete(&scene(&shared).await?).await
}

/// A block is on the people of a team and follows nobody into another account. So somebody hands a
/// second account nothing that holds what a block takes from them: not by an invitation, and not by
/// a permission or a custom role for a team. What no block of theirs touches, they still hand on.
async fn what_a_block_takes_from_somebody_goes_to_no_second_account(world: &World) -> TestResult {
    let members = team(world, "Members", false, &[allow("ProjectMember")]).await?;
    let watchers = team(world, "Watchers", true, &[allow("MonitorViewer")]).await?;
    let everyone = role(world, "Everyone", &[allow("ProjectMember")]).await?;
    let (_, second) = person_with_id(world, &[]).await?;
    let holds = [
        allow("ProjectMember"),
        allow("MonitorViewer"),
        allow("InviteProjectTeamMembers"),
        allow("EditProjectTeamPermissions"),
    ];
    // No table says who completes the steps of a runbook: a list in the code of the server does.
    for (blocked, title) in [
        ("DeleteProjectMonitor", "Delete Monitor"),
        ("EditRunbookExecution", "Edit Runbook Execution"),
    ] {
        let giver = person(world, &[holds.as_slice(), &[block(blocked)]].concat()).await?;
        let by_the_block = format!(
            "The \"Support\" team's block on {title} takes part of Project Member away from you."
        );
        let not_theirs = format!("{} {by_the_block}", grant_refused("Project Member"));
        let role_not_theirs = format!("You can't give Everyone: it has Project Member, and your own access doesn't include that permission at the same or a broader scope. {by_the_block}");
        for (path, data, refusal) in [
            (
                "team-member",
                json!({"teamId": members, "userId": second}),
                &not_theirs,
            ),
            (
                "team-permission",
                json!({"teamId": watchers, "permission": "ProjectMember"}),
                &not_theirs,
            ),
            (
                "team-custom-role",
                json!({"teamId": watchers, "customRoleId": everyone}),
                &role_not_theirs,
            ),
        ] {
            let refused = create(world, &giver, path, data).await?;
            assert_refused(&refused, StatusCode::UNPROCESSABLE_ENTITY, refusal);
        }
        let (_, another) = person_with_id(world, &[]).await?;
        let invitation = json!({"teamId": watchers, "userId": another});
        let invited = create(world, &giver, "team-member", invitation).await?;
        assert_eq!(invited.status, StatusCode::OK, "{}", invited.body);
    }
    let unblocked = person(world, &holds).await?;
    let invitation = json!({"teamId": members, "userId": second});
    let invited = create(world, &unblocked, "team-member", invitation).await?;
    assert_eq!(invited.status, StatusCode::OK, "{}", invited.body);
    Ok(())
}

/// A Project Owner takes any block off themselves, so none holds back what they give a team. An
/// API key takes off none of its own: it gives nobody what one takes from it, not a team and not
/// somebody it invites.
async fn an_owners_key_gives_nobody_what_a_block_takes_from_it(world: &World) -> TestResult {
    let members = team(world, "Members", false, &[allow("ProjectMember")]).await?;
    let holds = [allow("ProjectOwner"), block("ReadProjectIncident")];
    let blocked = usable_key(world, &holds).await?;
    let unblocked = usable_key(world, &holds[..1]).await?;
    let owner = person(world, &holds).await?;
    let (name, bearer) = signed_in(&owner);
    let refusal = format!(
        "{} A block on Read Incident takes part of Project Member away from you.",
        grant_refused("Project Member")
    );
    for (who, credential, permission, may_give) in [
        ("blocked key", ("apikey", &blocked), "ProjectMember", false),
        ("blocked key", ("apikey", &blocked), "MonitorViewer", true),
        ("key", ("apikey", &unblocked), "ProjectMember", true),
        ("blocked person", (name, &bearer), "ProjectMember", true),
    ] {
        let joined = if permission == "ProjectMember" {
            members.clone()
        } else {
            team(world, "Watchers", false, &[allow(permission)]).await?
        };
        let target = team(world, "Responders", true, &[]).await?;
        let (_, second) = person_with_id(world, &[]).await?;
        for (path, data) in [
            (
                "team-permission",
                json!({"teamId": target, "permission": permission}),
            ),
            ("team-member", json!({"teamId": joined, "userId": second})),
        ] {
            let credential = (credential.0, credential.1.as_str());
            let given = create_as(world, credential, path, data).await?;
            if may_give {
                assert_eq!(given.status, StatusCode::OK, "{who}: {}", given.body);
            } else {
                assert_refused(&given, StatusCode::UNPROCESSABLE_ENTITY, &refusal);
            }
        }
    }
    Ok(())
}

/// A Project Admin hands on all that Project Admin includes, and with a block only what they were
/// given by name. Nothing in their own access says so: the refusal names the block.
async fn a_project_admin_is_told_which_block_is_in_the_way(world: &World) -> TestResult {
    let target = team(world, "Responders", true, &[]).await?;
    for (blocked, permission, title, why) in [
        (
            "DeleteProject",
            "MonitorMember",
            "Monitor Member",
            " The \"Support\" team's block on Delete Project keeps you from handing on all that Project Admin includes: with a block, you can only hand on permissions that you were given by name.",
        ),
        (
            "ReadProjectIncident",
            "ProjectMember",
            "Project Member",
            " The \"Support\" team's block on Read Incident takes part of Project Member away from you.",
        ),
        // It is no block that keeps an admin from this one.
        ("ReadProjectIncident", "ProjectOwner", "Project Owner", ""),
    ] {
        let admin = person(world, &[allow("ProjectAdmin"), block(blocked)]).await?;
        let data = json!({"teamId": target, "permission": permission});
        let refused = create(world, &admin, "team-permission", data).await?;
        assert_refused(
            &refused,
            StatusCode::UNPROCESSABLE_ENTITY,
            &format!("{}{why}", grant_refused(title)),
        );
    }
    let given = [
        allow("ProjectAdmin"),
        allow("MonitorMember"),
        block("DeleteProject"),
    ];
    let admin = person(world, &given).await?;
    let data = json!({"teamId": target, "permission": "MonitorMember"});
    let by_name = create(world, &admin, "team-permission", data).await?;
    assert_eq!(by_name.status, StatusCode::OK, "{}", by_name.body);
    Ok(())
}

/// A label that is blocked for somebody is the same one however its ID is written.
async fn a_blocked_label_is_known_however_its_id_is_written(world: &World) -> TestResult {
    let target = team(world, "Responders", true, &[]).await?;
    let of_l2 = Row {
        block: true,
        ..on_labels("ReadAlert", &[&world.l2])
    };
    let editor = person(
        world,
        &[
            allow("EditProjectTeamPermissions"),
            allow("ReadAlert"),
            of_l2,
        ],
    )
    .await?;
    for spelled in spellings_of_an_id(&world.l2) {
        for label in [json!(spelled), json!({ "_id": spelled })] {
            let data = json!({"teamId": target, "permission": "ReadAlert", "scope": "Labels", "labels": [label]});
            let refused = create(world, &editor, "team-permission", data).await?;
            assert_refused(
                &refused,
                StatusCode::UNPROCESSABLE_ENTITY,
                &format!(
                    "{} The \"Support\" team's block on Read Alert takes it away from you.",
                    grant_refused("Read Alert")
                ),
            );
        }
    }
    Ok(())
}

/// What a change of a row is told that was changed since its author's rights were weighed.
const CHANGED_MEANWHILE: &str =
    "This permission was changed in the meantime. Load it again and try once more.";

/// Each of two changes may be fine by itself, and both together more than their author holds: of
/// two at the same moment, the second is weighed again with what the first one left. The editor
/// holds Monitor Viewer for the whole project, and Monitor Admin for the records of one label.
async fn two_changes_at_once_give_no_more_than_either(world: &World) -> TestResult {
    let (l1, pool) = (&world.l1, &world.pool);
    let target = team(world, "Responders", true, &[]).await?;
    let watchers = role(world, "Watchers", &[]).await?;
    let key = api_key(world).await?;
    let deleted = insert_label(pool, &world.project).await?;
    sqlx::query(r#"UPDATE "Label" SET "deletedAt" = now() WHERE "_id" = $1::uuid"#)
        .bind(&deleted)
        .execute(pool)
        .await?;
    let editor = person(
        world,
        &[
            allow("ProjectMember"),
            allow("EditProjectTeamPermissions"),
            allow("ReadProjectApiKey"),
            allow("EditProjectApiKeyPermissions"),
            allow("MonitorViewer"),
            on_labels("MonitorAdmin", &[l1]),
        ],
    )
    .await?;
    for (path, table, holder, column) in [
        (
            "team-permission",
            "TeamPermission",
            json!({ "teamId": target, "scope": "Labels" }),
            "TeamPermissionLabel.teamPermissionId",
        ),
        (
            "api-key-permission",
            "ApiKeyPermission",
            json!({ "apiKeyId": key }),
            "ApiKeyPermissionLabel.apiKeyPermissionId",
        ),
        (
            "custom-role-permission",
            "CustomRolePermission",
            json!({ "customRoleId": watchers, "scope": "Labels" }),
            "CustomRolePermissionLabel.customRolePermissionId",
        ),
    ] {
        let has_scopes = holder.get("scope").is_some();
        let mut permission = holder;
        permission["permission"] = json!("MonitorViewer");
        permission["labels"] = labels(&[l1]);
        let given = create(world, &editor, path, permission).await?;
        assert_eq!(given.status, StatusCode::OK, "{path}: {}", given.body);
        let id = given.body["_id"]
            .as_str()
            .or_else(|| given.body["data"]["_id"].as_str())
            .unwrap_or_default();
        // A label that was deleted by a server of before does not count as a change of it.
        let (links, row) = column.split_once('.').ok_or("no join table")?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{links}" ("{row}", "labelId") VALUES ($1::uuid, $2::uuid)"#
        )))
        .bind(id)
        .bind(&deleted)
        .execute(pool)
        .await?;

        let mut held = pool.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT 1 FROM "{table}" WHERE "_id" = $1::uuid FOR UPDATE"#
        )))
        .bind(id)
        .execute(&mut *held)
        .await?;
        let uri = format!("/api/{path}/{id}");
        let (name, value) = signed_in(&editor);
        let change = |data: Value| {
            let credential = (name, value.as_str());
            ask(
                world,
                Method::PUT,
                &uri,
                credential,
                json!({ "data": data }),
            )
        };
        let mut everywhere = json!({ "labels": [] });
        if has_scopes {
            everywhere["scope"] = json!("All");
        }
        let (stronger, wider, both_waited) = tokio::join!(
            change(json!({ "permission": "MonitorAdmin" })),
            change(everywhere),
            async {
                until_statements_wait(pool, 2).await?;
                held.rollback().await?;
                TestResult::<()>::Ok(())
            }
        );
        both_waited?;
        let answers = [stronger?, wider?];
        let refused: Vec<(StatusCode, &str)> = answers
            .iter()
            .filter(|answer| answer.status != StatusCode::OK)
            .map(|answer| (answer.status, answer.message()))
            .collect();
        assert_eq!(
            refused,
            [(StatusCode::BAD_REQUEST, CHANGED_MEANWHILE)],
            "{path}"
        );
        let stored: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "permission" FROM "{table}" WHERE "_id" = $1::uuid"#
        )))
        .bind(id)
        .fetch_one(pool)
        .await?;
        let limits = labels_held(world, column, id).await?;
        assert!(
            (stored == "MonitorAdmin") != limits.is_empty(),
            "{path}: {stored} for {limits:?}"
        );
    }
    Ok(())
}

/// Taking a block off is giving what it blocks. Somebody who may take off the block they see does
/// not take off the one that an owner makes of it at that moment.
async fn a_block_that_is_changed_while_somebody_deletes_it_stays(world: &World) -> TestResult {
    let pool = &world.pool;
    let target = team(world, "Contractors", true, &[]).await?;
    let key = api_key(world).await?;
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let editor = person(
        world,
        &[
            allow("ProjectMember"),
            allow("EditProjectTeamPermissions"),
            allow("ReadProjectApiKey"),
            allow("EditProjectApiKeyPermissions"),
            allow("MonitorViewer"),
        ],
    )
    .await?;
    for (path, table, holder) in [
        (
            "team-permission",
            "TeamPermission",
            json!({ "teamId": target }),
        ),
        (
            "api-key-permission",
            "ApiKeyPermission",
            json!({ "apiKeyId": key }),
        ),
    ] {
        let mut blocks = holder;
        blocks["permission"] = json!("MonitorViewer");
        blocks["isBlockPermission"] = json!(true);
        let made = create(world, &owner, path, blocks).await?;
        assert_eq!(made.status, StatusCode::OK, "{path}: {}", made.body);
        let id = made.body["_id"]
            .as_str()
            .or_else(|| made.body["data"]["_id"].as_str())
            .unwrap_or_default();

        let mut change = pool.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET "permission" = 'DeleteProject' WHERE "_id" = $1::uuid"#
        )))
        .bind(id)
        .execute(&mut *change)
        .await?;
        let uri = format!("/api/{path}/{id}");
        let (name, value) = signed_in(&editor);
        let (deleted, changed) = tokio::join!(
            ask(world, Method::DELETE, &uri, (name, &value), json!({})),
            async {
                until_statements_wait(pool, 1).await?;
                change.commit().await?;
                TestResult::<()>::Ok(())
            }
        );
        changed?;
        assert_refused(&deleted?, StatusCode::BAD_REQUEST, CHANGED_MEANWHILE);
        let blocks: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "permission" FROM "{table}" WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#
        )))
        .bind(id)
        .fetch_all(pool)
        .await?;
        assert_eq!(blocks, ["DeleteProject"], "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn nobody_hands_a_second_account_what_a_block_takes_from_them() -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    what_a_block_takes_from_somebody_goes_to_no_second_account(&scene(&shared).await?).await
}

#[tokio::test]
async fn an_api_key_hands_nobody_what_a_block_takes_from_it() -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    an_owners_key_gives_nobody_what_a_block_takes_from_it(&scene(&shared).await?).await
}

#[tokio::test]
async fn a_project_admin_with_a_block_is_told_of_it() -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    a_project_admin_is_told_which_block_is_in_the_way(&scene(&shared).await?).await
}

#[tokio::test]
async fn nobody_hands_a_team_a_blocked_label_however_its_id_is_written() -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    a_blocked_label_is_known_however_its_id_is_written(&scene(&shared).await?).await
}

#[tokio::test]
async fn nobody_hands_on_more_by_two_changes_at_once() -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    two_changes_at_once_give_no_more_than_either(&scene(&shared).await?).await
}

#[tokio::test]
async fn nobody_hands_on_more_by_two_changes_when_one_deletes_a_block() -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    a_block_that_is_changed_while_somebody_deletes_it_stays(&scene(&shared).await?).await
}

async fn deleting_a_team_lifts_its_blocks_only_for_who_could_grant_them(
    world: &World,
) -> TestResult {
    let (l1, l2) = (&world.l1, &world.l2);
    let team_exists = |team_id: &str| {
        let team_id = team_id.to_string();
        let pool = world.pool.clone();
        async move {
            let count: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "Team" WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
            )
            .bind(&team_id)
            .fetch_one(&pool)
            .await?;
            Ok::<bool, Box<dyn std::error::Error>>(count == 1)
        }
    };
    let member_count = |team_id: &str| {
        let team_id = team_id.to_string();
        let pool = world.pool.clone();
        async move {
            let count: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "TeamMember" WHERE "teamId" = $1::uuid AND "deletedAt" IS NULL"#,
            )
            .bind(&team_id)
            .fetch_one(&pool)
            .await?;
            Ok::<i64, Box<dyn std::error::Error>>(count)
        }
    };
    let delete_team = |token: &str, team_id: &str| {
        let (name, value) = signed_in(token);
        let uri = format!("/api/team/{team_id}");
        async move { ask(world, Method::DELETE, &uri, (name, &value), json!({})).await }
    };

    // 1. A blocked Project Admin cannot delete a custom team that blocks ReadProjectIncident,
    // and an unblocked Project Admin cannot delete a custom team blocking a permission not
    // covered by Project Admin (DeleteProject).
    let readers = team(world, "Readers", true, &[allow("ReadProjectIncident")]).await?;
    let quiet = team(world, "Quiet", true, &[block("ReadProjectIncident")]).await?;
    let no_delete_project = team(world, "NoDeleteProject", true, &[block("DeleteProject")]).await?;
    let (_, member) = person_with_id(world, &[]).await?;
    join(world, &member, &readers).await?;
    join(world, &member, &quiet).await?;
    join(world, &member, &no_delete_project).await?;
    let blocked_admin = person(
        world,
        &[allow("ProjectAdmin"), block("ReadProjectIncident")],
    )
    .await?;
    let admin = person(world, &[allow("ProjectAdmin")]).await?;

    let refused = delete_team(&blocked_admin, &quiet).await?;
    assert_refused(
        &refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        "You cannot delete the Quiet team: it blocks Read Incident for its members, and your own access does not include that permission at an equal or broader scope, so you cannot lift that block. The \"Support\" team's block on Read Incident takes it away from you.",
    );
    assert!(team_exists(&quiet).await?);
    assert_eq!(member_count(&quiet).await?, 1);

    let refused_uncovered = delete_team(&admin, &no_delete_project).await?;
    assert_refused(
        &refused_uncovered,
        StatusCode::UNPROCESSABLE_ENTITY,
        "You cannot delete the NoDeleteProject team: it blocks Delete Project for its members, and your own access does not include that permission at an equal or broader scope, so you cannot lift that block.",
    );
    assert!(team_exists(&no_delete_project).await?);
    assert_eq!(member_count(&no_delete_project).await?, 1);

    // 2. A Project Admin (who also holds DeleteProjectMonitor) cannot delete a custom blocking
    // team they belong to in order to lift their own block.
    let no_delete = team(world, "NoDelete", true, &[block("DeleteProjectMonitor")]).await?;
    let (blocked_admin_token, blocked_admin_id) = person_with_id(
        world,
        &[allow("ProjectAdmin"), allow("DeleteProjectMonitor")],
    )
    .await?;
    join(world, &blocked_admin_id, &no_delete).await?;

    let self_refused = delete_team(&blocked_admin_token, &no_delete).await?;
    assert_refused(
        &self_refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        "You cannot delete the NoDelete team: it blocks Delete Monitor for its members, and your own access does not include that permission at an equal or broader scope, so you cannot lift that block. The \"NoDelete\" team's block on Delete Monitor takes it away from you.",
    );
    assert!(team_exists(&no_delete).await?);
    assert_eq!(member_count(&no_delete).await?, 1);

    // 3. A DeleteProjectTeam holder limited to label l1 cannot delete teams blocking l2 or All.
    let block_l2 = team(
        world,
        "BlockL2",
        true,
        &[Row {
            block: true,
            ..on_labels("MonitorViewer", &[l2])
        }],
    )
    .await?;
    let block_all = team(world, "BlockAll", true, &[block("MonitorViewer")]).await?;
    let limited_deleter = person(
        world,
        &[
            allow("DeleteProjectTeam"),
            allow("ReadProjectTeam"),
            on_labels("MonitorViewer", &[l1]),
        ],
    )
    .await?;
    for (tid, expected_team) in [(&block_l2, "BlockL2"), (&block_all, "BlockAll")] {
        let refused = delete_team(&limited_deleter, tid).await?;
        assert_refused(
            &refused,
            StatusCode::UNPROCESSABLE_ENTITY,
            &format!(
                "You cannot delete the {expected_team} team: it blocks Monitor Viewer for its members, and your own access does not include that permission at an equal or broader scope, so you cannot lift that block."
            ),
        );
        assert!(team_exists(tid).await?);
    }

    // 4. Even when a team blocks ProjectOwner, neither the blocked ProjectOwner nor a ProjectAdmin
    // can delete it (and POST /api/team/{id}/delete-item is refused by the same guard).
    let clipped_owner_team = team(world, "ClippedOwner", true, &[block("ProjectOwner")]).await?;
    let (clipped_owner_token, clipped_owner_id) =
        person_with_id(world, &[allow("ProjectOwner"), allow("DeleteProjectTeam")]).await?;
    join(world, &clipped_owner_id, &clipped_owner_team).await?;
    let owner_refused = delete_team(&clipped_owner_token, &clipped_owner_team).await?;
    assert_eq!(
        owner_refused.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        owner_refused.body
    );
    let admin_vs_clipped = delete_team(&admin, &clipped_owner_team).await?;
    assert_refused(
        &admin_vs_clipped,
        StatusCode::UNPROCESSABLE_ENTITY,
        "You cannot delete the ClippedOwner team: it blocks Project Owner for its members, and your own access does not include that permission at an equal or broader scope, so you cannot lift that block.",
    );
    let (blocked_hdr, blocked_val) = signed_in(&blocked_admin);
    let blocked_delete_item_refused = ask(
        world,
        Method::POST,
        &format!("/api/team/{quiet}/delete-item"),
        (blocked_hdr, &blocked_val),
        json!({}),
    )
    .await?;
    assert_refused(
        &blocked_delete_item_refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        "You cannot delete the Quiet team: it blocks Read Incident for its members, and your own access does not include that permission at an equal or broader scope, so you cannot lift that block. The \"Support\" team's block on Read Incident takes it away from you.",
    );
    let (admin_hdr, admin_val) = signed_in(&admin);
    let delete_item_refused = ask(
        world,
        Method::POST,
        &format!("/api/team/{no_delete_project}/delete-item"),
        (admin_hdr, &admin_val),
        json!({}),
    )
    .await?;
    assert_refused(
        &delete_item_refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        "You cannot delete the NoDeleteProject team: it blocks Delete Project for its members, and your own access does not include that permission at an equal or broader scope, so you cannot lift that block.",
    );
    assert!(team_exists(&clipped_owner_team).await?);
    assert_eq!(member_count(&clipped_owner_team).await?, 1);
    assert!(team_exists(&quiet).await?);
    assert_eq!(member_count(&quiet).await?, 1);
    assert!(team_exists(&no_delete_project).await?);
    assert_eq!(member_count(&no_delete_project).await?, 1);

    // 5. A DeleteProjectTeam holder who DOES hold unblocked MonitorViewer (All) can delete a
    // custom team that only blocks MonitorViewer on l1, and an unblocked Project Admin covers
    // ReadProjectIncident so they can delete Quiet.
    let block_l1 = team(
        world,
        "BlockL1",
        true,
        &[Row {
            block: true,
            ..on_labels("MonitorViewer", &[l1])
        }],
    )
    .await?;
    let broad_deleter = person(
        world,
        &[
            allow("DeleteProjectTeam"),
            allow("ReadProjectTeam"),
            allow("MonitorViewer"),
        ],
    )
    .await?;
    let allowed = delete_team(&broad_deleter, &block_l1).await?;
    assert_eq!(allowed.status, StatusCode::OK, "{}", allowed.body);
    assert!(!team_exists(&block_l1).await?);

    let admin_removed_quiet = delete_team(&admin, &quiet).await?;
    assert_eq!(
        admin_removed_quiet.status,
        StatusCode::OK,
        "{}",
        admin_removed_quiet.body
    );
    assert!(!team_exists(&quiet).await?);
    assert_eq!(member_count(&quiet).await?, 0);

    // 6. An unblocked Project Owner can delete any custom blocking team.
    let owner = person(world, &[allow("ProjectOwner")]).await?;
    let removed = delete_team(&owner, &no_delete_project).await?;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.body);
    assert!(!team_exists(&no_delete_project).await?);
    assert_eq!(member_count(&no_delete_project).await?, 0);
    Ok(())
}

/// A team's row whose scope is nothing holds every record, as one of the scope All does: nobody
/// whose own access is limited to its labels adds somebody to that team.
#[tokio::test]
async fn nobody_is_added_to_a_team_whose_row_without_a_scope_holds_more_than_they_do() -> TestResult
{
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    let world = &scene(&shared).await?;
    let limited_row = on_labels("ProjectAdmin", &[&world.l1]);
    let limited = team(world, "One Label", true, std::slice::from_ref(&limited_row)).await?;
    let unscoped_row = Row {
        scope: "",
        ..limited_row.clone()
    };
    let unscoped = team(world, "No Scope", true, &[unscoped_row]).await?;
    let inviter = person(world, &[allow("InviteProjectTeamMembers"), limited_row]).await?;
    let (_, newcomer) = person_with_id(world, &[]).await?;
    let add_to = |team: &str| {
        let member = json!({ "teamId": team, "userId": newcomer });
        create(world, &inviter, "team-member", member)
    };
    let refused = add_to(&unscoped).await?;
    assert_refused(
        &refused,
        StatusCode::UNPROCESSABLE_ENTITY,
        &grant_refused("Project Admin"),
    );
    let added = add_to(&limited).await?;
    assert_eq!(added.status, StatusCode::OK, "{}", added.body);
    Ok(())
}

#[tokio::test]
async fn deleting_a_team_lifts_its_blocks_only_for_who_could_grant_them_over_api() -> TestResult {
    let Some(shared) = shared().await? else {
        return Ok(());
    };
    deleting_a_team_lifts_its_blocks_only_for_who_could_grant_them(&scene(&shared).await?).await
}
