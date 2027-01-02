//! The workflow models' hooks, run by the PostgreSQL service where Node's services run them: a
//! workflow variable is checked and tidied as `WorkflowVariableService` checks it, the variables
//! of a workflow that runs with more than the default permissions are changed by its holders
//! alone, who become its giver, as such a workflow itself is changed, deleted and its trigger
//! keys read, and the live schedules that name a variable move.

use std::future::Future;
use std::io;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, Utc};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InMemoryPgExecutor,
    InteractionProps, ModelHooks, OnCreate, OnUpdate, PermissionScope, PgDriverErrorInfo,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission, UserType,
};
use ou_schema_ir::PgTableDescriptor;
use ou_testkit::TestPgDatabase;
use ou_workflow::hooks::{
    register_model_hooks, ClusterKeySource, WorkflowHookDeps, WorkflowServiceNotice,
    WorkflowVariableHooks,
};
use ou_workflow::principal::RunAsKind;
use ou_workflow::run_as::{self, RunAsAction, RunAsGiver};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tracing::instrument::WithSubscriber;
use uuid::Uuid;

mod deleted_roles;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("workflow-hooks", "-encryption");
const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OWNER: &str = "44444444-4444-4444-8444-444444444444";
const ADMIN: &str = "55555555-5555-4555-8555-555555555555";
const KEY: &str = "66666666-6666-4666-8666-666666666666";

/// The cluster key the notices present, made at run time.
fn cluster_key() -> String {
    ["workflow", "hooks", "notice", "key"].join("-")
}

/// A notice the workflow service heard: the workflow it named, and the key it presented.
type Notice = (String, Option<String>);

/// The notices the workflow service heard.
#[derive(Clone, Default)]
struct Notices {
    heard: Arc<Mutex<Vec<Notice>>>,
    answer: Arc<AtomicU16>,
}

impl Notices {
    fn take(&self) -> Vec<Notice> {
        std::mem::take(&mut *self.heard.lock())
    }
}

async fn hear(
    State(notices): State<Notices>,
    Path(workflow_id): Path<String>,
    headers: HeaderMap,
) -> StatusCode {
    let key = headers
        .get(ou_http_kit::CLUSTER_KEY_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    notices.heard.lock().push((workflow_id, key));
    StatusCode::from_u16(notices.answer.load(Ordering::SeqCst)).unwrap_or(StatusCode::OK)
}

/// A workflow service that hears notices, at the address answered.
async fn workflow_service(notices: &Notices) -> Fallible<String> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = axum::Router::new()
        .route("/workflow/update/{workflow_id}", axum::routing::post(hear))
        .with_state(notices.clone());
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok(format!("http://{address}"))
}

/// A key source that answers `key`.
fn key_source(key: Result<String, String>) -> ClusterKeySource {
    Arc::new(move || {
        let key = key.clone();
        Box::pin(async move { key })
    })
}

/// What a future logged, beside what it answered.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl io::Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Logs {
    type Writer = Logs;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

async fn logged<F: Future>(future: F) -> (F::Output, String) {
    let logs = Logs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .finish();
    let output = future.with_subscriber(subscriber).await;
    let text = String::from_utf8_lossy(&logs.0.lock()).to_string();
    (output, text)
}

struct Harness {
    _database: TestPgDatabase,
    pool: PgPool,
    service: PgService,
    notices: Notices,
}

/// A service on a database with the project and its people, running the workflow models'
/// hooks with notices to `notice`.
fn service_on(pool: &PgPool, notice: WorkflowServiceNotice) -> Fallible<PgService> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &WorkflowHookDeps::new(pool.clone(), notice))?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

async fn start() -> Fallible<Option<Harness>> {
    let Some((database, pool)) = fresh_pool().await? else {
        return Ok(None);
    };
    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'Acme', 'acme')"#)
        .bind(PROJECT)
        .execute(&pool)
        .await?;
    for (id, email) in [(OWNER, "ada@example.com"), (ADMIN, "bo@example.com")] {
        sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1::uuid, 1, $2, $2)"#)
            .bind(id)
            .bind(email)
            .execute(&pool)
            .await?;
    }
    let key = json!({
        "projectId": PROJECT, "name": "Deploys", "slug": "deploys",
        "apiKey": Uuid::new_v4().to_string(), "expiresAt": "2999-01-01T00:00:00Z"
    });
    seed(&pool, "ApiKey", key, json!({ "_id": KEY })).await?;
    let notices = Notices::default();
    let notice = WorkflowServiceNotice::new(
        workflow_service(&notices).await?,
        key_source(Ok(cluster_key())),
    );
    let service = service_on(&pool, notice)?;
    Ok(Some(Harness {
        _database: database,
        pool,
        service,
        notices,
    }))
}

fn table(name: &str) -> Fallible<&'static PgTableDescriptor> {
    Ok(find_table(name).ok_or(format!("no table {name}"))?)
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// `user`, signed in to the project, holding `permissions`.
fn person(user: &str, permissions: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(user, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn owner() -> InteractionProps {
    person(OWNER, vec![UserPermission::allow("ProjectOwner")])
}

fn admin() -> InteractionProps {
    person(ADMIN, vec![UserPermission::allow("ProjectAdmin")])
}

/// Inserts `columns` into `table_name` as Node's services wrote them, over `defaults`, and
/// answers its id.
async fn seed(
    pool: &PgPool,
    table_name: &str,
    defaults: Value,
    columns: Value,
) -> Fallible<String> {
    let mut record = defaults;
    record["_id"] = json!(Uuid::new_v4().to_string());
    record["version"] = json!(1);
    for (column, value) in columns.as_object().cloned().unwrap_or_default() {
        record[column] = value;
    }
    let id = record["_id"].as_str().unwrap_or_default().to_string();
    let names: Vec<String> = record
        .as_object()
        .map(|record| {
            record
                .keys()
                .map(|column| format!("\"{column}\""))
                .collect()
        })
        .unwrap_or_default();
    let names = names.join(", ");
    let sql = format!("INSERT INTO \"{table_name}\" ({names}) SELECT {names} FROM jsonb_populate_record(NULL::\"{table_name}\", $1)");
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(&record)
        .execute(pool)
        .await?;
    Ok(id)
}

async fn seed_workflow(pool: &PgPool, columns: Value) -> Fallible<String> {
    let defaults = json!({
        "projectId": PROJECT, "name": "Workflow", "slug": Uuid::new_v4().to_string(),
        "isEnabled": true, "isArchived": false, "updatedAt": "2024-01-02T03:04:05Z"
    });
    seed(pool, "Workflow", defaults, columns).await
}

async fn seed_variable(pool: &PgPool, columns: Value) -> Fallible<String> {
    let defaults = json!({ "projectId": PROJECT, "name": "var", "content": "value" });
    seed(pool, "WorkflowVariable", defaults, columns).await
}

/// A variable's columns, as the service reads them.
async fn variable(harness: &Harness, id: &str) -> Fallible<PgRow> {
    let found = harness
        .service
        .find_one_by_id(
            table("WorkflowVariable")?,
            Uuid::parse_str(id)?,
            None,
            &InteractionProps::root(),
        )
        .await?;
    Ok(found.ok_or("no such variable")?)
}

/// Who a workflow's giver is, and when it was given, as stored.
type Given = (
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
);

async fn giver_of(pool: &PgPool, workflow: &str) -> Fallible<Given> {
    Ok(sqlx::query_as(
        r#"SELECT "runAsGivenByUserId"::text, "runAsGivenByApiKeyId"::text, "runAsGivenAt", "updatedAt" FROM "Workflow" WHERE "_id" = $1::uuid"#,
    )
    .bind(workflow)
    .fetch_one(pool)
    .await?)
}

async fn create(
    harness: &Harness,
    data: Value,
    props: &InteractionProps,
) -> Result<String, DbError> {
    let created = harness
        .service
        .create(
            find_table("WorkflowVariable").ok_or(DbError::Database("no table".into()))?,
            row(data),
            props,
            Vec::new(),
        )
        .await?;
    Ok(created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string())
}

async fn update(
    harness: &Harness,
    query: Value,
    data: Value,
    props: &InteractionProps,
) -> Result<u64, DbError> {
    let table = find_table("WorkflowVariable").ok_or(DbError::Database("no table".into()))?;
    harness
        .service
        .update_by(table, UpdateBy::new(row(query), row(data), props.clone()))
        .await
}

fn refused(result: Result<impl std::fmt::Debug, DbError>) -> Fallible<String> {
    match result {
        Err(DbError::BadData(message)) => Ok(message),
        other => Err(format!("expected a refusal, got {other:?}").into()),
    }
}

fn not_authorized(result: Result<impl std::fmt::Debug, DbError>) -> Fallible<String> {
    match result {
        Err(DbError::NotAuthorized(message)) => Ok(message),
        other => Err(format!("expected NotAuthorized, got {other:?}").into()),
    }
}

// ============================================================================
// A new variable
// ============================================================================

#[tokio::test]
async fn a_static_variable_keeps_its_value_and_no_oauth_settings() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let root = InteractionProps::root();
    let id = create(
        &harness,
        json!({ "projectId": PROJECT, "name": "region", "content": "eu", "variableType": "  ",
                "oauthTokenUrl": "https://idp.example.com/token", "oauthClientId": "app" }),
        &root,
    )
    .await?;
    let stored = variable(&harness, &id).await?;
    assert_eq!(stored.get("variableType"), Some(&json!("Static")));
    let untyped =
        json!({ "projectId": PROJECT, "name": "zone", "content": "a", "variableType": null });
    let untyped = create(&harness, untyped, &root).await?;
    let untyped = variable(&harness, &untyped).await?;
    assert_eq!(untyped.get("variableType"), Some(&json!("Static")));
    assert_eq!(stored.get("content"), Some(&json!("eu")));
    assert_eq!(
        stored.get("oauthTokenUrl").unwrap_or(&Value::Null),
        &Value::Null
    );
    assert_eq!(
        stored.get("oauthClientId").unwrap_or(&Value::Null),
        &Value::Null
    );

    let message = refused(
        create(
            &harness,
            json!({ "projectId": PROJECT, "name": "a", "content": "" }),
            &root,
        )
        .await,
    )?;
    assert_eq!(message, "content is required");
    let message = refused(
        create(
            &harness,
            json!({ "projectId": PROJECT, "name": "a", "content": "x", "variableType": "Dynamic" }),
            &root,
        )
        .await,
    )?;
    assert_eq!(message, "Variable type must be one of: Static, OAuth 2.0.");
    let numbered = json!({ "projectId": PROJECT, "name": "a", "content": "x", "variableType": 5 });
    let message = refused(create(&harness, numbered, &root).await)?;
    assert_eq!(message, "Variable type must be one of: Static, OAuth 2.0.");
    Ok(())
}

/// An OAuth 2.0 variable of the Client Credentials grant, with `columns` over its settings.
fn oauth(columns: Value) -> Value {
    let secret = ["client", "secret", "value"].join("-");
    let mut data = json!({
        "projectId": PROJECT, "name": "idp", "variableType": "OAuth 2.0",
        "oauthGrantType": "Client Credentials", "oauthTokenUrl": "https://idp.example.com/token",
        "oauthClientId": "app", "oauthClientSecret": secret
    });
    for (column, value) in columns.as_object().cloned().unwrap_or_default() {
        data[column] = value;
    }
    data
}

#[tokio::test]
async fn an_oauth_variable_is_tidied_and_kept_secret() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let root = InteractionProps::root();
    let id = create(
        &harness,
        oauth(json!({
            "oauthTokenUrl": { "_type": "URL", "value": " https://idp.example.com/token " },
            "oauthClientId": "  app  ", "oauthScope": "   ", "oauthRefreshToken": "unused",
            "oauthAdditionalParameters": { " audience ": "api", "n": 5, "flag": true, "gone": null },
            "content": "set by hand", "isSecret": false
        })),
        &root,
    )
    .await?;
    let stored = variable(&harness, &id).await?;
    assert_eq!(
        stored.get("oauthTokenUrl"),
        Some(&json!("https://idp.example.com/token"))
    );
    assert_eq!(stored.get("oauthClientId"), Some(&json!("app")));
    assert_eq!(
        stored.get("oauthScope").unwrap_or(&Value::Null),
        &Value::Null
    );
    assert_eq!(
        stored.get("oauthRefreshToken").unwrap_or(&Value::Null),
        &Value::Null
    );
    assert_eq!(
        stored.get("oauthAdditionalParameters"),
        Some(&json!({ "audience": "api", "n": "5", "flag": "true" }))
    );
    assert_eq!(
        stored.get("oauthClientAuthenticationMethod"),
        Some(&json!("HTTP Basic Header"))
    );
    assert_eq!(stored.get("isSecret"), Some(&json!(true)));
    assert_eq!(stored.get("content"), Some(&json!("")));
    assert_eq!(
        stored.get("oauthClientSecret"),
        Some(&json!(["client", "secret", "value"].join("-")))
    );
    let at_rest: Option<String> = sqlx::query_scalar(
        r#"SELECT "oauthClientSecret" FROM "WorkflowVariable" WHERE "_id" = $1::uuid"#,
    )
    .bind(&id)
    .fetch_one(&harness.pool)
    .await?;
    assert_ne!(at_rest, Some(["client", "secret", "value"].join("-")));

    // The Refresh Token grant keeps its refresh token, and a blank client secret is no secret.
    let id = create(
        &harness,
        oauth(json!({
            "name": "refreshing", "oauthGrantType": "Refresh Token", "oauthRefreshToken": "rt",
            "oauthClientSecret": "  ", "oauthScope": " read write ", "oauthAdditionalParameters": {},
            "oauthClientAuthenticationMethod": "Request Body"
        })),
        &root,
    )
    .await?;
    let stored = variable(&harness, &id).await?;
    assert_eq!(stored.get("oauthRefreshToken"), Some(&json!("rt")));
    assert_eq!(
        stored.get("oauthClientSecret").unwrap_or(&Value::Null),
        &Value::Null
    );
    assert_eq!(stored.get("oauthScope"), Some(&json!("read write")));
    assert_eq!(
        stored
            .get("oauthAdditionalParameters")
            .unwrap_or(&Value::Null),
        &Value::Null
    );
    assert_eq!(
        stored.get("oauthClientAuthenticationMethod"),
        Some(&json!("Request Body"))
    );
    Ok(())
}

#[tokio::test]
async fn an_oauth_variable_refuses_what_node_refuses() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let root = InteractionProps::root();
    let cases = [
        (json!({ "oauthGrantType": "Implicit" }), "OAuth grant type must be one of: Client Credentials, Refresh Token."),
        (json!({ "oauthTokenUrl": null }), "Token URL is required for an OAuth 2.0 variable."),
        (json!({ "oauthTokenUrl": 5 }), "Token URL is required for an OAuth 2.0 variable."),
        (json!({ "oauthTokenUrl": "   " }), "Token URL is required for an OAuth 2.0 variable."),
        (json!({ "oauthTokenUrl": "idp token" }), "\"idp token\" is not a valid token URL."),
        (json!({ "oauthTokenUrl": {} }), "\"[object Object]\" is not a valid token URL."),
        (json!({ "oauthTokenUrl": "ftp://idp.example.com/token" }), "The token URL must start with https:// (or http:// for an identity provider on your own network)."),
        (json!({ "oauthClientId": null }), "Client ID is required for an OAuth 2.0 variable."),
        (json!({ "oauthClientId": 5 }), "Client ID is required for an OAuth 2.0 variable."),
        (json!({ "oauthClientId": " " }), "Client ID is required for an OAuth 2.0 variable."),
        (json!({ "oauthClientSecret": 5 }), "Client secret must be text."),
        (json!({ "oauthRefreshToken": {} }), "Refresh token must be text."),
        (json!({ "oauthScope": true }), "Scope must be text."),
        (json!({ "oauthClientSecret": "" }), "Client secret is required for the Client Credentials grant."),
        (json!({ "oauthGrantType": "Refresh Token", "oauthRefreshToken": " " }), "Refresh token is required for the Refresh Token grant."),
        (json!({ "oauthAdditionalParameters": ["a"] }), "Additional parameters must be a set of names and values."),
        (json!({ "oauthAdditionalParameters": { " ": "x" } }), "Every additional parameter needs a name."),
        (json!({ "oauthAdditionalParameters": { " Scope ": "x" } }), "\"Scope\" cannot be set as an additional parameter - OneUptime sets it from the variable's other settings."),
        (json!({ "oauthAdditionalParameters": { "audience": ["a"] } }), "The additional parameter \"audience\" must be text, a number or true/false."),
        (json!({ "oauthClientAuthenticationMethod": "Digest" }), "Client authentication must be HTTP Basic Header or Request Body."),
    ];
    for (columns, expected) in cases {
        let message = refused(create(&harness, oauth(columns.clone()), &root).await)?;
        assert_eq!(message, expected, "{columns}");
    }
    // An address a list of one makes is the address, as Node's String() reads a list.
    let id = create(
        &harness,
        oauth(json!({ "name": "listed", "oauthTokenUrl": ["http://idp.local/token"] })),
        &root,
    )
    .await?;
    assert_eq!(
        variable(&harness, &id).await?.get("oauthTokenUrl"),
        Some(&json!("http://idp.local/token"))
    );
    Ok(())
}

// ============================================================================
// An update
// ============================================================================

struct Variables {
    plain: String,
    secret: String,
    credentials: String,
    refreshing: String,
}

async fn seed_variables(harness: &Harness) -> Fallible<Variables> {
    let root = InteractionProps::root();
    let plain = seed_variable(
        &harness.pool,
        json!({ "name": "plain", "description": "p" }),
    )
    .await?;
    let secret =
        seed_variable(&harness.pool, json!({ "name": "hidden", "isSecret": true })).await?;
    let credentials = create(
        harness,
        oauth(json!({ "name": "credentials", "oauthScope": "read" })),
        &root,
    )
    .await?;
    let refreshing = create(
        harness,
        oauth(json!({ "name": "refreshing", "oauthGrantType": "Refresh Token", "oauthRefreshToken": "rt",
                       "oauthAdditionalParameters": { "audience": "api", "n": 5 } })),
        &root,
    )
    .await?;
    Ok(Variables {
        plain,
        secret,
        credentials,
        refreshing,
    })
}

fn by_id(id: &str) -> Value {
    json!({ "_id": id })
}

#[tokio::test]
async fn an_update_is_checked_as_node_checks_it() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let root = InteractionProps::root();
    let v = seed_variables(&harness).await?;

    let message = refused(update(&harness, by_id(&v.plain), json!({ "name": 5 }), &root).await)?;
    assert_eq!(message, "Workflow variable name must be text.");

    // A secret stays secret; marking one secret, or a plain one plain, is no un-marking.
    let message = refused(
        update(
            &harness,
            by_id(&v.secret),
            json!({ "isSecret": "no" }),
            &root,
        )
        .await,
    )?;
    assert_eq!(message, "\"hidden\" is marked secret, and a secret variable cannot be un-marked. Its value is redacted from workflow run logs, and clearing the flag would publish that value to the logs of every later run. Delete the variable and create it again if it should no longer be secret.");
    assert_eq!(
        update(
            &harness,
            by_id(&v.secret),
            json!({ "isSecret": " Yes " }),
            &root
        )
        .await?,
        1
    );
    assert_eq!(
        update(&harness, by_id(&v.secret), json!({ "isSecret": 1 }), &root).await?,
        1
    );
    assert_eq!(
        update(
            &harness,
            by_id(&v.secret),
            json!({ "isSecret": true }),
            &root
        )
        .await?,
        1
    );
    assert_eq!(
        update(
            &harness,
            by_id(&v.plain),
            json!({ "isSecret": false }),
            &root
        )
        .await?,
        1
    );
    let message =
        refused(update(&harness, by_id(&v.secret), json!({ "isSecret": [] }), &root).await)?;
    assert_eq!(message, "isSecret must be true or false.");

    // An OAuth 2.0 variable's value is its token.
    let message = refused(
        update(
            &harness,
            by_id(&v.credentials),
            json!({ "content": "x" }),
            &root,
        )
        .await,
    )?;
    assert_eq!(message, "\"credentials\" is an OAuth 2.0 variable. Its value is the access token OneUptime fetches from your identity provider, so it cannot be set by hand. Change its OAuth settings or credentials instead.");
    assert_eq!(
        update(
            &harness,
            by_id(&v.credentials),
            json!({ "content": " ", "description": "d" }),
            &root
        )
        .await?,
        1
    );
    assert_eq!(
        variable(&harness, &v.credentials).await?.get("content"),
        Some(&json!(""))
    );

    // OAuth settings are an OAuth 2.0 variable's alone.
    let both = json!({ "_id": { "_type": "Includes", "value": [v.plain, v.credentials] } });
    let message =
        refused(update(&harness, both.clone(), json!({ "oauthScope": "x" }), &root).await)?;
    assert_eq!(message, "OAuth settings can only be changed on OAuth 2.0 variables, and this update also matches Static variables. Update them separately.");
    assert_eq!(
        update(&harness, both, json!({ "content": "" }), &root).await?,
        2
    );
    // A value nobody can read is not wiped by a blank one.
    assert_eq!(
        variable(&harness, &v.plain).await?.get("content"),
        Some(&json!("value"))
    );
    assert_eq!(
        update(
            &harness,
            by_id(&v.plain),
            json!({ "oauthTokenUrl": "https://x.example.com", "content": "v" }),
            &root
        )
        .await?,
        1
    );
    let plain = variable(&harness, &v.plain).await?;
    assert_eq!(
        plain.get("oauthTokenUrl").unwrap_or(&Value::Null),
        &Value::Null
    );
    assert_eq!(plain.get("content"), Some(&json!("v")));

    let cases = [
        (&v.credentials, json!({ "oauthTokenUrl": "nope" }), "\"nope\" is not a valid token URL."),
        (&v.credentials, json!({ "oauthClientId": " " }), "Client ID is required for an OAuth 2.0 variable."),
        (&v.credentials, json!({ "oauthScope": 5 }), "Scope must be text."),
        (&v.credentials, json!({ "oauthAdditionalParameters": "a=b" }), "Additional parameters must be a set of names and values."),
        (&v.credentials, json!({ "oauthClientAuthenticationMethod": "Digest" }), "Client authentication must be HTTP Basic Header or Request Body."),
        (&v.credentials, json!({ "oauthClientSecret": " " }), "The client secret of \"credentials\" cannot be removed: the Client Credentials grant needs one."),
        (&v.credentials, json!({ "oauthRefreshToken": "rt" }), "\"credentials\" uses the Client Credentials grant, which does not use a refresh token."),
        (&v.refreshing, json!({ "oauthRefreshToken": "" }), "The refresh token of \"refreshing\" cannot be removed: the Refresh Token grant needs one. Paste a new one to replace it."),
    ];
    for (id, data, expected) in cases {
        let message = refused(update(&harness, by_id(id), data.clone(), &root).await)?;
        assert_eq!(message, expected, "{data}");
    }

    // Each setting tidied as on a new variable.
    let data = json!({
        "oauthTokenUrl": " https://idp.example.com/v2 ", "oauthClientId": " app2 ", "oauthScope": " ",
        "oauthAdditionalParameters": { " audience ": "web" }, "oauthClientAuthenticationMethod": "",
        "oauthClientSecret": "", "oauthRefreshToken": "rt2"
    });
    assert_eq!(
        update(&harness, by_id(&v.refreshing), data, &root).await?,
        1
    );
    let stored = variable(&harness, &v.refreshing).await?;
    assert_eq!(
        stored.get("oauthTokenUrl"),
        Some(&json!("https://idp.example.com/v2"))
    );
    assert_eq!(stored.get("oauthClientId"), Some(&json!("app2")));
    assert_eq!(
        stored.get("oauthScope").unwrap_or(&Value::Null),
        &Value::Null
    );
    assert_eq!(
        stored.get("oauthAdditionalParameters"),
        Some(&json!({ "audience": "web" }))
    );
    assert_eq!(
        stored.get("oauthClientAuthenticationMethod"),
        Some(&json!("HTTP Basic Header"))
    );
    assert_eq!(
        stored.get("oauthClientSecret").unwrap_or(&Value::Null),
        &Value::Null
    );
    assert_eq!(stored.get("oauthRefreshToken"), Some(&json!("rt2")));
    // A blank refresh token on a grant that uses none, and blank parameters, change nothing.
    let data = json!({ "oauthRefreshToken": " ", "oauthAdditionalParameters": {} });
    assert_eq!(
        update(&harness, by_id(&v.credentials), data, &root).await?,
        1
    );
    assert_eq!(
        variable(&harness, &v.credentials)
            .await?
            .get("oauthAdditionalParameters")
            .unwrap_or(&Value::Null),
        &Value::Null
    );
    Ok(())
}

async fn token_state(pool: &PgPool, id: &str) -> Fallible<Option<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "oauthLastRefreshError" FROM "WorkflowVariable" WHERE "_id" = $1::uuid"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

async fn fetch_token(pool: &PgPool, id: &str) -> TestResult {
    sqlx::query(r#"UPDATE "WorkflowVariable" SET "oauthLastRefreshError" = 'denied', "oauthLastRefreshErrorAt" = now() WHERE "_id" = $1::uuid"#)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn new_oauth_settings_forget_the_fetched_token() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let root = InteractionProps::root();
    let v = seed_variables(&harness).await?;
    fetch_token(&harness.pool, &v.refreshing).await?;
    // The same settings, written another way, are no new settings.
    let same = json!({ "oauthScope": null, "oauthAdditionalParameters": { "n": "5", " audience": "api" },
                       "oauthTokenUrl": "https://idp.example.com/token " });
    assert_eq!(
        update(&harness, by_id(&v.refreshing), same, &root).await?,
        1
    );
    assert_eq!(
        token_state(&harness.pool, &v.refreshing).await?,
        Some("denied".to_string())
    );
    // New ones are.
    assert_eq!(
        update(
            &harness,
            by_id(&v.refreshing),
            json!({ "oauthScope": "admin" }),
            &root
        )
        .await?,
        1
    );
    assert_eq!(token_state(&harness.pool, &v.refreshing).await?, None);
    let stored = variable(&harness, &v.refreshing).await?;
    assert_eq!(
        stored
            .get("oauthLastRefreshErrorAt")
            .unwrap_or(&Value::Null),
        &Value::Null
    );
    Ok(())
}

#[tokio::test]
async fn a_rename_never_takes_another_variables_name() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let root = InteractionProps::root();
    let workflow = seed_workflow(&harness.pool, json!({})).await?;
    let other = seed_workflow(&harness.pool, json!({})).await?;
    let alpha = seed_variable(
        &harness.pool,
        json!({ "name": "alpha", "workflowId": workflow }),
    )
    .await?;
    let beta = seed_variable(
        &harness.pool,
        json!({ "name": "beta", "workflowId": workflow }),
    )
    .await?;
    seed_variable(
        &harness.pool,
        json!({ "name": "delta", "workflowId": other }),
    )
    .await?;
    let gamma = seed_variable(&harness.pool, json!({ "name": "gamma" })).await?;
    seed_variable(&harness.pool, json!({ "name": "epsilon" })).await?;
    seed_variable(
        &harness.pool,
        json!({ "name": "zeta", "deletedAt": "2024-01-01T00:00:00Z" }),
    )
    .await?;

    match update(&harness, by_id(&alpha), json!({ "name": " BETA " }), &root).await {
        Err(DbError::NameTaken {
            message,
            key_columns,
            constraint,
            ..
        }) => {
            assert_eq!(message, "A workflow variable named \" BETA \" already exists on this workflow. Variable names must be unique within a workflow.");
            assert!(key_columns.is_empty() && constraint.is_none());
        }
        other => return Err(format!("expected the name taken, got {other:?}").into()),
    }
    match update(&harness, by_id(&gamma), json!({ "name": "Epsilon" }), &root).await {
        Err(DbError::NameTaken { message, .. }) => assert_eq!(message, "A global variable named \"Epsilon\" already exists in this project. Global variable names must be unique."),
        other => return Err(format!("expected the name taken, got {other:?}").into()),
    }
    // Its own name in another case, another workflow's name, a deleted variable's name.
    assert_eq!(
        update(&harness, by_id(&alpha), json!({ "name": "ALPHA" }), &root).await?,
        1
    );
    assert_eq!(
        update(&harness, by_id(&alpha), json!({ "name": "delta" }), &root).await?,
        1
    );
    assert_eq!(
        update(&harness, by_id(&gamma), json!({ "name": "zeta" }), &root).await?,
        1
    );
    let message = refused(
        update(
            &harness,
            json!({ "workflowId": workflow }),
            json!({ "name": "same" }),
            &root,
        )
        .await,
    )?;
    assert_eq!(
        message,
        "Cannot rename 2 workflow variables to \"same\" at once. Variable names must be unique."
    );

    // Nor does a new variable, among its workflow's or the project's globals: the refusal names
    // the variable that has the name.
    let (on, by) = (&harness, &root);
    let taken = move |data: Value| async move {
        match create(on, data, by).await {
            Err(DbError::NameTaken {
                message, taken_by, ..
            }) => Ok((message, taken_by.and_then(|holder| holder.id))),
            other => Err(format!("expected the name taken, got {other:?}")),
        }
    };
    let words = "Workflow Variable with the same name already exists.".to_string();
    assert_eq!(
        taken(json!({ "projectId": PROJECT, "name": " Beta ", "content": "v", "workflow": { "_id": workflow } })).await?,
        (words.clone(), Some(beta))
    );
    assert_eq!(
        taken(json!({ "projectId": PROJECT, "name": "ZETA", "content": "v" })).await?,
        (words, Some(gamma))
    );
    create(
        &harness,
        json!({ "projectId": PROJECT, "name": "beta", "content": "v" }),
        &root,
    )
    .await?;
    create(
        &harness,
        json!({ "projectId": PROJECT, "name": "gamma", "content": "v", "workflowId": other }),
        &root,
    )
    .await?;
    Ok(())
}

// ============================================================================
// The givers of a workflow that runs with more than the default permissions
// ============================================================================

async fn seed_role(pool: &PgPool, name: &str, rows: &[(&str, &str, &[&str])]) -> Fallible<String> {
    let defaults = json!({ "projectId": PROJECT, "slug": Uuid::new_v4().to_string() });
    let role = seed(pool, "CustomRole", defaults, json!({ "name": name })).await?;
    for (permission, scope, labels) in rows {
        let defaults = json!({ "projectId": PROJECT, "customRoleId": role });
        let id = seed(
            pool,
            "CustomRolePermission",
            defaults,
            json!({ "permission": permission, "scope": scope }),
        )
        .await?;
        for label in *labels {
            sqlx::query(r#"INSERT INTO "CustomRolePermissionLabel" ("customRolePermissionId", "labelId") VALUES ($1::uuid, $2::uuid)"#)
                .bind(&id)
                .bind(label)
                .execute(pool)
                .await?;
        }
    }
    Ok(role)
}

async fn seed_label(pool: &PgPool) -> Fallible<String> {
    let name = Uuid::new_v4().to_string();
    seed(
        pool,
        "Label",
        json!({ "projectId": PROJECT, "color": "#fff", "slug": name }),
        json!({ "name": name }),
    )
    .await
}

fn labelled(permission: &str, labels: &[&str]) -> UserPermission {
    UserPermission::allow(permission)
        .with_labels(labels.iter().copied())
        .with_scope(PermissionScope::Labels)
}

#[tokio::test]
async fn a_raised_workflows_variables_are_changed_by_its_holders_alone() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let plain = seed_workflow(&harness.pool, json!({})).await?;
    let owned = seed_workflow(&harness.pool, json!({ "runAs": "ProjectOwner" })).await?;
    let unreadable = seed_workflow(&harness.pool, json!({ "runAs": "Root" })).await?;
    let variable_of = |workflow: &str, name: &str| json!({ "projectId": PROJECT, "name": name, "content": "v", "workflowId": workflow });

    // The default holds nobody back, and names no giver; nor does a global variable.
    create(&harness, variable_of(&plain, "a"), &admin()).await?;
    assert_eq!(giver_of(&harness.pool, &plain).await?.0, None);
    let global = json!({ "projectId": PROJECT, "name": "global", "content": "v" });
    create(&harness, global, &admin()).await?;

    let refusal = "This variable belongs to a workflow that runs as Project Owner, so only Project Owners can change it.";
    assert_eq!(
        not_authorized(create(&harness, variable_of(&owned, "a"), &admin()).await)?,
        refusal
    );
    assert_eq!(
        not_authorized(create(&harness, variable_of(&unreadable, "a"), &admin()).await)?,
        refusal
    );
    let label = seed_label(&harness.pool).await?;
    let block = UserPermission::block("ProjectOwner").with_labels([label.as_str()]);
    let blocked = person(OWNER, vec![UserPermission::allow("ProjectOwner"), block]);
    assert_eq!(
        not_authorized(create(&harness, variable_of(&owned, "a"), &blocked).await)?,
        format!("{refusal} A block on Project Owner takes it away from you.")
    );
    let mut steps = owner();
    steps.user_type = UserType::Workflow;
    assert_eq!(
        not_authorized(create(&harness, variable_of(&owned, "a"), &steps).await)?,
        format!("{refusal} {}", run_as::GIVER_ONLY_MESSAGE)
    );

    // A Project Owner may, and becomes the workflow's giver, the workflow otherwise as it was.
    let before = giver_of(&harness.pool, &owned).await?;
    let id = create(&harness, variable_of(&owned, "a"), &owner()).await?;
    let (user, key, at, updated_at) = giver_of(&harness.pool, &owned).await?;
    assert_eq!((user.as_deref(), key), (Some(OWNER), None));
    assert!(at.is_some_and(|at| (Utc::now() - at).num_seconds() < 60));
    assert_eq!(updated_at, before.3);

    // So may a project API key with Project Owner.
    let mut api_key = InteractionProps::for_api_key(PROJECT, KEY, Some("Deploys"));
    api_key.current_plan = Some(PlanType::Enterprise);
    api_key.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    assert_eq!(
        update(&harness, by_id(&id), json!({ "content": "w" }), &api_key).await?,
        1
    );
    let (user, key, ..) = giver_of(&harness.pool, &owned).await?;
    assert_eq!((user, key.as_deref()), (None, Some(KEY)));

    // An update and a delete are held to the holders too; OneUptime's are not, and name no giver.
    assert_eq!(
        not_authorized(update(&harness, by_id(&id), json!({ "content": "x" }), &admin()).await)?,
        refusal
    );
    assert_eq!(
        update(&harness, by_id(&id), json!({ "content": "x" }), &owner()).await?,
        1
    );
    let root = InteractionProps::root();
    create(&harness, variable_of(&owned, "a2"), &root).await?;
    let of_owned = json!({ "workflowId": owned });
    assert_eq!(
        update(&harness, of_owned, json!({ "content": "z" }), &owner()).await?,
        2
    );
    assert_eq!(
        giver_of(&harness.pool, &owned).await?.0.as_deref(),
        Some(OWNER)
    );
    sqlx::query(r#"UPDATE "Workflow" SET "runAsGivenByUserId" = NULL WHERE "_id" = $1::uuid"#)
        .bind(&owned)
        .execute(&harness.pool)
        .await?;
    assert_eq!(
        update(
            &harness,
            by_id(&id),
            json!({ "content": "y" }),
            &InteractionProps::root()
        )
        .await?,
        1
    );
    assert_eq!(giver_of(&harness.pool, &owned).await?.0, None);
    let table = table("WorkflowVariable")?;
    let delete = |props: InteractionProps| DeleteBy::new(row(by_id(&id)), props);
    let deleted = harness.service.delete_by(table, delete(admin())).await;
    assert_eq!(not_authorized(deleted)?, refusal);
    assert_eq!(harness.service.delete_by(table, delete(owner())).await?, 1);
    assert_eq!(
        giver_of(&harness.pool, &owned).await?.0.as_deref(),
        Some(OWNER)
    );
    let id = create(
        &harness,
        variable_of(&owned, "b"),
        &InteractionProps::root(),
    )
    .await?;
    assert_eq!(
        harness
            .service
            .delete_by(
                table,
                DeleteBy::new(row(by_id(&id)), InteractionProps::root())
            )
            .await?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn a_custom_roles_workflow_is_changed_by_who_holds_every_permission_of_it() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let (one, two) = (
        seed_label(&harness.pool).await?,
        seed_label(&harness.pool).await?,
    );
    let role = seed_role(
        &harness.pool,
        "Responders",
        &[
            ("ReadWorkflow", "All", &[]),
            ("EditWorkflow", "Labels", &[&one]),
            ("DeleteWorkflow", "Owned", &[]),
            ("", "All", &[]),
        ],
    )
    .await?;
    let workflow = seed_workflow(
        &harness.pool,
        json!({ "runAs": "CustomRole", "runAsCustomRoleId": role }),
    )
    .await?;
    let variable_of = |name: &str| json!({ "projectId": PROJECT, "name": name, "content": "v", "workflowId": workflow });
    let holder = |rows: Vec<UserPermission>| {
        let mut rows = rows;
        rows.push(UserPermission::allow("CreateWorkflowVariable"));
        rows.push(UserPermission::allow("Viewer"));
        person(ADMIN, rows)
    };

    // Every permission of the role, at the same or a broader scope.
    let mut wider = holder(vec![
        UserPermission::allow("ReadWorkflow"),
        labelled("EditWorkflow", &[&one, &two]),
    ]);
    wider.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![PROJECT.to_string()],
        global_permissions: vec!["Public".to_string(), "User".to_string()],
    });
    create(&harness, variable_of("a"), &wider).await?;
    assert_eq!(
        giver_of(&harness.pool, &workflow).await?.0.as_deref(),
        Some(ADMIN)
    );

    let refusal = "This variable belongs to a workflow that runs as the custom role \"Responders\", so only people who have every permission in \"Responders\" can change it.";
    let narrower = holder(vec![
        UserPermission::allow("ReadWorkflow"),
        labelled("EditWorkflow", &[&two]),
    ]);
    assert_eq!(
        not_authorized(create(&harness, variable_of("b"), &narrower).await)?,
        refusal
    );
    let owned = holder(vec![
        UserPermission::allow("ReadWorkflow"),
        UserPermission::allow("EditWorkflow").with_scope(PermissionScope::Owned),
    ]);
    assert_eq!(
        not_authorized(create(&harness, variable_of("b"), &owned).await)?,
        refusal
    );
    let refused_for_a_block = format!("{refusal} A block on Edit Workflow takes it away from you.");
    let blocked = holder(vec![
        UserPermission::allow("ReadWorkflow"),
        UserPermission::allow("EditWorkflow"),
        UserPermission::block("EditWorkflow").with_labels([one.as_str()]),
    ]);
    assert_eq!(
        not_authorized(create(&harness, variable_of("b"), &blocked).await)?,
        refused_for_a_block
    );
    let everywhere = holder(vec![
        UserPermission::allow("ReadWorkflow"),
        UserPermission::allow("EditWorkflow"),
        UserPermission::block("EditWorkflow"),
    ]);
    assert_eq!(
        not_authorized(create(&harness, variable_of("b"), &everywhere).await)?,
        refused_for_a_block
    );
    let elsewhere = holder(vec![
        UserPermission::allow("ReadWorkflow"),
        labelled("EditWorkflow", &[&one]),
        UserPermission::block("EditWorkflow")
            .with_labels([two.as_str()])
            .with_scope(PermissionScope::Labels),
    ]);
    create(&harness, variable_of("c"), &elsewhere).await?;

    // A role that is gone holds nobody back; the workflow still names its giver.
    sqlx::query(r#"UPDATE "CustomRole" SET "deletedAt" = now() WHERE "_id" = $1::uuid"#)
        .bind(&role)
        .execute(&harness.pool)
        .await?;
    sqlx::query(r#"UPDATE "Workflow" SET "runAsGivenByUserId" = NULL WHERE "_id" = $1::uuid"#)
        .bind(&workflow)
        .execute(&harness.pool)
        .await?;
    create(&harness, variable_of("d"), &holder(Vec::new())).await?;
    assert_eq!(
        giver_of(&harness.pool, &workflow).await?.0.as_deref(),
        Some(ADMIN)
    );
    let roleless = seed_workflow(&harness.pool, json!({ "runAs": "CustomRole" })).await?;
    create(
        &harness,
        json!({ "projectId": PROJECT, "name": "e", "content": "v", "workflowId": roleless }),
        &admin(),
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_caller_cannot_name_the_workflows_its_update_raised() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let plain = seed_workflow(&harness.pool, json!({})).await?;
    let id = seed_variable(&harness.pool, json!({ "workflowId": plain })).await?;
    let table = table("WorkflowVariable")?;
    let mut update_by = UpdateBy::new(row(by_id(&id)), row(json!({ "content": "w" })), admin());
    update_by.misc_data_props.insert(
        "workflowVariable.raisedWorkflowIds".to_string(),
        json!([plain]),
    );
    assert_eq!(harness.service.update_by(table, update_by).await?, 1);
    assert_eq!(giver_of(&harness.pool, &plain).await?.0, None);
    Ok(())
}

#[tokio::test]
async fn a_giver_that_cannot_be_recorded_is_logged_and_the_change_kept() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let owned = seed_workflow(&harness.pool, json!({ "runAs": "ProjectOwner" })).await?;
    sqlx::raw_sql(
        r#"CREATE FUNCTION refuse_givers() RETURNS trigger LANGUAGE plpgsql AS $body$ BEGIN RAISE EXCEPTION 'givers are refused here'; END $body$;
           CREATE TRIGGER refuse_givers BEFORE UPDATE OF "runAsGivenAt" ON "Workflow" FOR EACH ROW EXECUTE FUNCTION refuse_givers();"#,
    )
    .execute(&harness.pool)
    .await?;
    let data = json!({ "projectId": PROJECT, "name": "a", "content": "v", "workflowId": owned });
    let (created, logs) = logged(create(&harness, data, &owner())).await;
    created?;
    assert!(logs.contains("Could not record who gave workflows their permissions after a change to their variables: "), "{logs}");
    assert!(logs.contains("givers are refused here"), "{logs}");
    Ok(())
}

#[tokio::test]
async fn the_authority_reads_and_words_run_as_as_node_does() -> TestResult {
    assert_eq!(run_as::read_run_as(None), Some(RunAsKind::Default));
    assert_eq!(
        run_as::read_run_as(Some(&json!(""))),
        Some(RunAsKind::Default)
    );
    assert_eq!(run_as::read_run_as(Some(&json!(5))), None);
    assert_eq!(
        run_as::describe(RunAsKind::CustomRole, None),
        "a custom role"
    );
    assert_eq!(
        run_as::describe(RunAsKind::Default, None),
        "the default permissions"
    );
    assert_eq!(
        run_as::act_refusal(RunAsAction::Change, RunAsKind::CustomRole, Some("")),
        "This workflow runs as a custom role, so only people who have every permission in its custom role can change it. You can still turn it off."
    );
    assert_eq!(
        run_as::act_refusal(RunAsAction::Run, RunAsKind::ProjectOwner, None),
        "This workflow runs as Project Owner, so only Project Owners can run it by hand."
    );
    // A person by their id, an API key by its, and neither OneUptime nor the master API key.
    let person = InteractionProps::for_user(OWNER, Some(PROJECT));
    assert_eq!(
        RunAsGiver::of(&person),
        Some(RunAsGiver::Person(OWNER.to_string()))
    );
    assert_eq!(
        RunAsGiver::of(&person).map(|giver| giver.given_by().0.map(str::to_string)),
        Some(Some(OWNER.to_string()))
    );
    let mut master_key = InteractionProps::for_api_key(PROJECT, KEY, None::<String>);
    master_key.is_master_admin = true;
    assert_eq!(RunAsGiver::of(&master_key), None);
    let mut blank = InteractionProps::for_user("", Some(PROJECT));
    blank.api_key_name = Some(String::new());
    assert_eq!(RunAsGiver::of(&blank), None);
    // OneUptime acts on any workflow.
    let service = PgService::new(
        Arc::new(InMemoryPgExecutor::new()),
        PgServiceConfig::default(),
    );
    let root = InteractionProps::root();
    run_as::assert_may_act(
        &service,
        Some(&json!("ProjectOwner")),
        None,
        PROJECT,
        &root,
        RunAsAction::Change,
    )
    .await?;
    // And anyone on a workflow that runs with the default permissions.
    let action = RunAsAction::Run;
    run_as::assert_may_act(&service, None, None, PROJECT, &person, action).await?;
    Ok(())
}

// ============================================================================
// The schedules that name a variable
// ============================================================================

#[tokio::test]
async fn the_live_schedules_that_name_a_variable_move() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let root = InteractionProps::root();
    let schedule = |schedule: &str| json!({ "triggerId": "schedule", "triggerArguments": { "schedule": schedule } });
    let local = seed_workflow(&harness.pool, schedule("{{local.variables.cron}} * * *")).await?;
    let global = seed_workflow(&harness.pool, schedule("{{ global.variables.cron }}")).await?;
    let mut off = schedule("{{global.variables.cron}}");
    off["isEnabled"] = json!(false);
    seed_workflow(&harness.pool, off).await?;
    let mut archived = schedule("{{global.variables.cron}}");
    archived["isArchived"] = json!(true);
    seed_workflow(&harness.pool, archived).await?;
    seed_workflow(&harness.pool, json!({ "triggerId": "webhook", "triggerArguments": { "schedule": "{{global.variables.cron}}" } })).await?;
    seed_workflow(
        &harness.pool,
        schedule("{{global.variables.other}} {{global.variables.cron"),
    )
    .await?;
    seed_workflow(
        &harness.pool,
        json!({ "triggerId": "schedule", "triggerArguments": { "schedule": 5 } }),
    )
    .await?;
    let gone = seed_workflow(&harness.pool, schedule("{{local.variables.cron}}")).await?;

    let key = Some(cluster_key());
    create(
        &harness,
        json!({ "projectId": PROJECT, "name": "cron", "content": "0", "workflowId": local }),
        &root,
    )
    .await?;
    assert_eq!(harness.notices.take(), vec![(local.clone(), key.clone())]);
    let id = create(
        &harness,
        json!({ "projectId": PROJECT, "name": "cron", "content": "0" }),
        &root,
    )
    .await?;
    assert_eq!(harness.notices.take(), vec![(global.clone(), key.clone())]);
    let of_gone = create(
        &harness,
        json!({ "projectId": PROJECT, "name": "cron", "content": "0", "workflowId": gone }),
        &root,
    )
    .await?;
    assert_eq!(harness.notices.take(), vec![(gone.clone(), key.clone())]);
    sqlx::query(r#"UPDATE "Workflow" SET "deletedAt" = now() WHERE "_id" = $1::uuid"#)
        .bind(&gone)
        .execute(&harness.pool)
        .await?;
    let data = json!({ "content": "1" });
    assert_eq!(update(&harness, by_id(&of_gone), data, &root).await?, 1);
    assert_eq!(harness.notices.take(), Vec::new());

    // A change to what a schedule reads moves it; any other change does not.
    assert_eq!(
        update(&harness, by_id(&id), json!({ "description": "d" }), &root).await?,
        1
    );
    assert_eq!(harness.notices.take(), Vec::new());
    assert_eq!(
        update(&harness, by_id(&id), json!({ "content": "5" }), &root).await?,
        1
    );
    assert_eq!(harness.notices.take(), vec![(global.clone(), key.clone())]);

    // A notice the workflow service refuses is no failure, and nothing is logged, as in Node.
    harness.notices.answer.store(401, Ordering::SeqCst);
    let (updated, logs) = logged(update(
        &harness,
        by_id(&id),
        json!({ "name": "cron" }),
        &root,
    ))
    .await;
    assert_eq!(updated?, 1);
    assert_eq!(harness.notices.take(), vec![(global, key.clone())]);
    assert!(!logs.contains("Could not"), "{logs}");

    // A variable no schedule can name moves none.
    let unnamed = seed_variable(&harness.pool, json!({ "name": "" })).await?;
    assert_eq!(
        update(&harness, by_id(&unnamed), json!({ "content": "6" }), &root).await?,
        1
    );
    assert_eq!(harness.notices.take(), Vec::new());

    // A workflow whose schedule names two variables one write saves moves once.
    let both = schedule("{{global.variables.left}} {{global.variables.right}}");
    let pair = seed_workflow(&harness.pool, both).await?;
    let mut saved = Vec::new();
    for name in ["left", "right"] {
        let data = json!({ "projectId": PROJECT, "name": name, "content": "0" });
        saved.push(create(&harness, data, &root).await?);
        assert_eq!(harness.notices.take(), vec![(pair.clone(), key.clone())]);
    }
    let query = json!({ "_id": { "_type": "Includes", "value": saved } });
    assert_eq!(
        update(&harness, query, json!({ "content": "2" }), &root).await?,
        2
    );
    assert_eq!(harness.notices.take(), vec![(pair, key)]);
    Ok(())
}

/// The workflow service hears of a workflow that is saved while a schedule starts it, however it
/// is saved, and of no other.
#[tokio::test]
async fn a_saved_workflow_with_a_live_schedule_has_it_checked() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let workflows = table("Workflow")?;
    let root = InteractionProps::root();
    let schedule = json!({ "triggerId": "schedule", "triggerArguments": { "schedule": "0 9 * * *" }, "isEnabled": true });
    let change = |query: Value, data: Value| {
        let change = UpdateBy::new(row(query), row(data), root.clone());
        harness.service.update_by(workflows, change)
    };
    let heard = || -> Vec<String> {
        let mut heard: Vec<String> = harness
            .notices
            .take()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        heard.sort_unstable();
        heard
    };

    let mut data = schedule.clone();
    data["projectId"] = json!(PROJECT);
    data["name"] = json!("Nightly");
    let created = harness
        .service
        .create(workflows, row(data), &root, Vec::new())
        .await?;
    let nightly = created.record["_id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert_eq!(heard(), [nightly.as_str()]);

    let by_hand = seed_workflow(&harness.pool, json!({ "triggerId": "manual" })).await?;
    change(by_id(&by_hand), json!({ "name": "By hand" })).await?;
    assert_eq!(heard(), Vec::<String>::new());
    change(by_id(&by_hand), schedule).await?;
    assert_eq!(heard(), [by_hand.as_str()]);

    // Several in one write: each that is live.
    let off = seed_workflow(
        &harness.pool,
        json!({ "triggerId": "schedule", "isEnabled": false }),
    )
    .await?;
    let all = json!({ "_id": { "_type": "Includes", "value": [nightly, by_hand, off] } });
    assert_eq!(change(all.clone(), json!({ "description": "d" })).await?, 3);
    let mut live = vec![nightly.clone(), by_hand.clone()];
    live.sort_unstable();
    assert_eq!(heard(), live);
    change(all, json!({ "isArchived": true })).await?;
    assert_eq!(heard(), Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_notice_that_cannot_be_sent_is_logged_and_the_change_kept() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let workflow = seed_workflow(&harness.pool, json!({ "triggerId": "schedule", "triggerArguments": { "schedule": "{{local.variables.cron}}" } })).await?;
    let closed = ou_runtime::testing::address_of_its_own()?;
    let unreachable = service_on(
        &harness.pool,
        WorkflowServiceNotice::new(format!("http://{closed}"), key_source(Ok(cluster_key()))),
    )?;
    let data =
        json!({ "projectId": PROJECT, "name": "cron", "content": "0", "workflowId": workflow });
    let table = table("WorkflowVariable")?;
    let (created, logs) =
        logged(unreachable.create(table, row(data), &InteractionProps::root(), Vec::new())).await;
    let id = created?
        .record
        .get("_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let expected = format!("Could not move the schedule of workflow {workflow} to its variable's new value; the schedule reconciler moves it within the hour: Request failed to http://{closed}/workflow/update/{workflow}. ");
    assert!(logs.contains(&expected), "{logs}");

    // A key that cannot be read sends nothing.
    let keyless = WorkflowServiceNotice::new(
        format!("http://{closed}"),
        key_source(Err("no signing key".to_string())),
    );
    assert!(format!("{keyless:?}").starts_with("WorkflowServiceNotice { app: \"http://"));
    let keyless = service_on(&harness.pool, keyless)?;
    let change = UpdateBy::new(
        row(by_id(&id)),
        row(json!({ "content": "1" })),
        InteractionProps::root(),
    );
    let (updated, logs) = logged(keyless.update_by(table, change)).await;
    assert_eq!(updated?, 1);
    let expected = format!("Could not move the schedule of workflow {workflow} to its variable's new value; the schedule reconciler moves it within the hour: Request failed to http://{closed}/workflow/update/{workflow}. no signing key");
    assert!(logs.contains(&expected), "{logs}");

    // Nor does it keep a workflow from being saved.
    let change = UpdateBy::new(
        row(by_id(&workflow)),
        row(json!({ "name": "Renamed" })),
        InteractionProps::root(),
    );
    let (updated, logs) =
        logged(keyless.update_by(find_table("Workflow").ok_or("Workflow")?, change)).await;
    assert_eq!(updated?, 1);
    let expected = format!("Could not check the schedule of workflow {workflow}, just saved: Request failed to http://{closed}/workflow/update/{workflow}. no signing key");
    assert!(logs.contains(&expected), "{logs}");
    Ok(())
}

// ============================================================================
// What fails around the write: logged, the write kept
// ============================================================================

/// The hooks on a database in memory, whose next read or write fails when told to.
fn in_memory() -> Fallible<(Arc<InMemoryPgExecutor>, PgService, WorkflowVariableHooks)> {
    let executor = Arc::new(InMemoryPgExecutor::new());
    let service = PgService::new(executor.clone(), PgServiceConfig::default());
    // A database nothing answers at.
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(5))
        .connect_lazy("postgres://127.0.0.1:1/unused")?;
    let notice = WorkflowServiceNotice::new("http://127.0.0.1:9", key_source(Ok(cluster_key())));
    let deps = WorkflowHookDeps::new(pool, notice);
    assert!(format!("{deps:?}").contains("WorkflowServiceNotice"));
    let hooks = WorkflowVariableHooks::new(deps);
    assert!(format!("{hooks:?}").starts_with("WorkflowVariableHooks"));
    Ok((executor, service, hooks))
}

fn failure() -> PgDriverErrorInfo {
    PgDriverErrorInfo {
        code: Some("57014".to_string()),
        message: "canceling statement due to statement timeout".to_string(),
        detail: None,
        table: None,
        constraint: None,
    }
}

#[tokio::test]
async fn what_fails_after_a_variable_is_written_is_logged() -> TestResult {
    let (executor, service, hooks) = in_memory()?;
    let ctx = HookContext {
        service: &service,
        table: table("WorkflowVariable")?,
    };
    let id = Uuid::new_v4();
    let root = InteractionProps::root();

    // The variables just saved cannot be read again.
    executor.inject_next_driver_error(failure());
    let mut on_create = OnCreate::new(CreateBy::new(row(json!({})), root.clone()));
    let (created, logs) =
        logged(hooks.on_create_success(ctx, &mut on_create, row(json!({ "_id": id.to_string() }))))
            .await;
    created?;
    assert!(logs.contains("Could not move the schedules that name the workflow variables just saved; the schedule reconciler moves them within the hour: "), "{logs}");

    // A schedule cannot be looked for.
    executor.seed_row("WorkflowVariable", row(json!({ "_id": id.to_string(), "name": "cron", "workflowId": "nope", "projectId": PROJECT })));
    let (created, logs) =
        logged(hooks.on_create_success(ctx, &mut on_create, row(json!({ "_id": id.to_string() }))))
            .await;
    created?;
    assert!(logs.contains("Could not find the schedules that name the workflow variables just saved; the schedule reconciler moves them within the hour: nope is not an id"), "{logs}");

    // A fetched token cannot be forgotten.
    executor.inject_next_driver_error(failure());
    let update_by = UpdateBy::by_id(id, Map::new(), root);
    let mut on_update =
        OnUpdate::with_carry_forward(update_by, CarryForward::new(vec![id.to_string()]));
    let (updated, logs) = logged(hooks.on_update_success(ctx, &mut on_update, &[id])).await;
    updated?;
    assert!(logs.contains(&format!("Could not clear the cached OAuth token of workflow variable {id} after its settings changed: ")), "{logs}");

    // The names cannot be compared: the create is refused, and nothing is written.
    let asked_before = executor.recorded_sql().len();
    executor.inject_next_driver_error(failure());
    let named = row(json!({ "projectId": PROJECT, "name": "a", "content": "b" }));
    let created = service
        .create(ctx.table, named, &InteractionProps::root(), Vec::new())
        .await;
    assert!(created.is_err(), "{created:?}");
    let asked = executor.recorded_sql().split_off(asked_before);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].sql.starts_with("SELECT"), "{asked:?}");
    Ok(())
}

/// A run of a workflow that runs as Project Owner acts with that right only while whoever gave
/// it still holds it (`WorkflowRunAsAuthority.resolveForRun`): given by a Project Admin, who is
/// no Project Owner, the run is stopped before it acts, saying why; given by a Project Owner, it
/// acts as one.
#[tokio::test]
async fn a_run_acts_as_project_owner_only_while_its_giver_holds_it() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    for (user, permission) in [(OWNER, "ProjectOwner"), (ADMIN, "ProjectAdmin")] {
        let team = seed(
            &harness.pool,
            "Team",
            json!({ "projectId": PROJECT, "slug": Uuid::new_v4().to_string() }),
            json!({ "name": permission }),
        )
        .await?;
        let member = json!({ "projectId": PROJECT, "teamId": team, "userId": user, "hasAcceptedInvitation": true });
        seed(&harness.pool, "TeamMember", member, json!({})).await?;
        let held = json!({ "projectId": PROJECT, "teamId": team, "permission": permission, "isBlockPermission": false });
        seed(&harness.pool, "TeamPermission", held, json!({})).await?;
    }
    let run_as = json!("ProjectOwner");
    let given = run_as::resolve_for_run(
        &harness.pool,
        &harness.service,
        PROJECT,
        Some(&run_as),
        None,
        Some(OWNER),
        None,
    )
    .await?;
    assert_eq!(given.run_as, RunAsKind::ProjectOwner);
    assert_eq!(given.given_by_user_id.as_deref(), Some(OWNER));

    let refused = run_as::resolve_for_run(
        &harness.pool,
        &harness.service,
        PROJECT,
        Some(&run_as),
        None,
        Some(ADMIN),
        None,
    )
    .await;
    match refused {
        Err(ou_workflow::WorkflowError::NotAuthorized(words)) => assert!(
            words.contains("This workflow runs as") && words.contains("who no longer holds"),
            "{words}"
        ),
        other => return Err(format!("a run given by a Project Admin went on: {other:?}").into()),
    }
    Ok(())
}

/// The rows of a team or a key: each a permission, whether it blocks it, and its labels.
type Rows<'a> = &'a [(&'a str, bool, &'a [&'a str])];

/// A person of a team of their own that gives them `rows`: their user id.
async fn seed_person(pool: &PgPool, rows: Rows<'_>) -> Fallible<String> {
    let slug = Uuid::new_v4().to_string();
    let user = json!({ "email": format!("{slug}@example.com"), "slug": slug });
    let user = seed(pool, "User", user, json!({})).await?;
    let team = json!({ "projectId": PROJECT, "name": "Support", "slug": slug });
    let team = seed(pool, "Team", team, json!({})).await?;
    let member = json!({ "projectId": PROJECT, "teamId": team, "userId": user, "hasAcceptedInvitation": true });
    seed(pool, "TeamMember", member, json!({})).await?;
    for (permission, is_block, labels) in rows {
        let scope = if labels.is_empty() { "All" } else { "Labels" };
        let row = json!({ "projectId": PROJECT, "teamId": team, "permission": permission, "isBlockPermission": is_block, "scope": scope });
        let id = seed(pool, "TeamPermission", row, json!({})).await?;
        for label in *labels {
            sqlx::query(r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1::uuid, $2::uuid)"#)
                .bind(&id)
                .bind(label)
                .execute(pool)
                .await?;
        }
    }
    Ok(user)
}

/// An API key of the project that holds `rows`: its id.
async fn seed_key(pool: &PgPool, rows: Rows<'_>) -> Fallible<String> {
    let key = json!({
        "projectId": PROJECT, "name": "Exports", "slug": Uuid::new_v4().to_string(),
        "apiKey": Uuid::new_v4().to_string(), "expiresAt": "2999-01-01T00:00:00Z"
    });
    let key = seed(pool, "ApiKey", key, json!({})).await?;
    for (permission, is_block, labels) in rows {
        let row = json!({ "projectId": PROJECT, "apiKeyId": key, "permission": permission, "isBlockPermission": is_block });
        let id = seed(pool, "ApiKeyPermission", row, json!({})).await?;
        for label in *labels {
            sqlx::query(r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId") VALUES ($1::uuid, $2::uuid)"#)
                .bind(&id)
                .bind(label)
                .execute(pool)
                .await?;
        }
    }
    Ok(key)
}

/// A workflow that was set to run as more than the default goes on, as what it runs as is weighed
/// by the blocks of whoever set it that name one of its permissions, and no other: nobody's
/// workflow stops because blocks are weighed by all they take once somebody sets one.
#[tokio::test]
async fn a_workflow_goes_on_for_a_block_that_takes_a_part_of_what_it_runs_as() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let pool = &harness.pool;
    let label = seed_label(pool).await?;
    let role = seed_role(pool, "Incident Bot", &[("IncidentMember", "All", &[])]).await?;
    let run = |run_as: &'static str, person: Option<String>, key: Option<String>| {
        let (harness, role) = (&harness, &role);
        async move {
            run_as::resolve_for_run(
                &harness.pool,
                &harness.service,
                PROJECT,
                Some(&json!(run_as)),
                Some(role.as_str()),
                person.as_deref(),
                key.as_deref(),
            )
            .await
        }
    };
    let of_a_label: &[&str] = &[&label];
    for (run_as, allowed, blocked, labels, goes_on) in [
        // A block on something that Incident Member includes, for a label or everywhere.
        (
            "CustomRole",
            "IncidentMember",
            "ReadProjectIncident",
            of_a_label,
            true,
        ),
        (
            "CustomRole",
            "IncidentMember",
            "ReadProjectIncident",
            &[],
            true,
        ),
        (
            "CustomRole",
            "ProjectOwner",
            "ReadProjectIncident",
            &[],
            true,
        ),
        (
            "ProjectOwner",
            "ProjectOwner",
            "ReadProjectIncident",
            &[],
            true,
        ),
        // A block on the very permission stops it, as it always did.
        (
            "CustomRole",
            "IncidentMember",
            "IncidentMember",
            of_a_label,
            false,
        ),
        ("ProjectOwner", "ProjectOwner", "ProjectOwner", &[], false),
    ] {
        let rows: Rows<'_> = &[(allowed, false, &[]), (blocked, true, labels)];
        let person = seed_person(pool, rows).await?;
        let key = seed_key(pool, rows).await?;
        for (who, person, key) in [("person", Some(person), None), ("key", None, Some(key))] {
            let went = run(run_as, person, key).await;
            let case = format!("{run_as} by a {who} with {allowed}, blocked from {blocked}");
            match went {
                Ok(grant) => {
                    assert!(goes_on, "{case}: it went on");
                    assert_eq!(
                        Some(grant.run_as),
                        run_as::read_run_as(Some(&json!(run_as)))
                    );
                }
                Err(ou_workflow::WorkflowError::NotAuthorized(words)) => {
                    assert!(!goes_on, "{case}: {words}");
                    assert!(words.contains("no longer holds"), "{case}: {words}");
                }
                Err(other) => return Err(format!("{case}: {other}").into()),
            }
        }
    }
    Ok(())
}

/// From now on nobody has a workflow run as what a block takes a part of from them, and nobody
/// with such a block changes one that does, as they would be the one it runs with the permissions
/// of. The refusal names the block. They run it by hand and decide what it asks, as before.
#[tokio::test]
async fn nobody_sets_a_workflow_to_run_as_what_a_block_takes_a_part_of() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let service = &harness.service;
    let role = seed_role(
        &harness.pool,
        "Incident Bot",
        &[("IncidentMember", "All", &[])],
    )
    .await?;
    let as_role = (Some(json!("CustomRole")), Some(role.as_str()));
    let as_owner = (Some(json!("ProjectOwner")), None);
    let blocked = || {
        UserPermission::block("ReadProjectIncident")
            .with_team(Uuid::new_v4().to_string(), Some("Support"))
    };
    let member = person(
        ADMIN,
        vec![UserPermission::allow("IncidentMember"), blocked()],
    );
    // A person who owns the project takes the block off; a key of it can't.
    let owner = person(
        OWNER,
        vec![UserPermission::allow("ProjectOwner"), blocked()],
    );
    let mut key = InteractionProps::for_api_key(PROJECT, KEY, Some("Deploys"));
    key.user_tenant_access_permission = owner.user_tenant_access_permission.clone();

    let takes = |title: &str| {
        format!(
            " The \"Support\" team's block on Read Incident takes part of {title} away from you."
        )
    };
    let role_refused = format!(
        "{}{}",
        run_as::role_refused_message("Incident Bot", "IncidentMember"),
        takes("Incident Member")
    );
    for (who, props, (setting, role), refusal) in [
        ("member", &member, &as_role, Some(role_refused.clone())),
        ("key", &key, &as_role, Some(role_refused)),
        (
            "key",
            &key,
            &as_owner,
            Some(format!(
                "{}{}",
                run_as::OWNER_REFUSED_MESSAGE,
                takes("Project Owner")
            )),
        ),
        ("owner", &owner, &as_role, None),
        ("owner", &owner, &as_owner, None),
    ] {
        let given = run_as::assert_may_give(service, setting.as_ref(), *role, PROJECT, props).await;
        match refusal {
            Some(refusal) => assert_eq!(not_authorized(given)?, refusal, "{who}"),
            None => assert!(given.is_ok(), "{who}: {given:?}"),
        }
        for action in [
            RunAsAction::Change,
            RunAsAction::ChangeVariable,
            RunAsAction::Run,
            RunAsAction::Decide,
        ] {
            let case = format!("{who}, {setting:?}, {action:?}");
            let acted =
                run_as::assert_may_act(service, setting.as_ref(), *role, PROJECT, props, action)
                    .await;
            let sets_it = matches!(action, RunAsAction::Change | RunAsAction::ChangeVariable);
            if who == "owner" || !sets_it {
                assert!(acted.is_ok(), "{case}: {acted:?}");
                continue;
            }
            let (run_as, name, title) = match role {
                Some(_) => (
                    RunAsKind::CustomRole,
                    Some("Incident Bot"),
                    "Incident Member",
                ),
                None => (RunAsKind::ProjectOwner, None, "Project Owner"),
            };
            let refusal = run_as::act_refusal(action, run_as, name);
            assert_eq!(
                not_authorized(acted)?,
                format!("{refusal}{}", takes(title)),
                "{case}"
            );
        }
    }
    Ok(())
}

// ============================================================================
// A workflow that runs as more than the default
// ============================================================================

/// What a change of a workflow that runs as Project Owner says to someone who is no Project
/// Owner (`getWorkflowRunAsChangeRefusedMessage`).
const CHANGE_REFUSED: &str =
    "This workflow runs as Project Owner, so only Project Owners can change it. You can still turn it off.";

async fn change_workflow(
    harness: &Harness,
    query: Value,
    data: Value,
    props: &InteractionProps,
) -> Result<u64, DbError> {
    let table = find_table("Workflow").ok_or(DbError::Database("no table".into()))?;
    harness
        .service
        .update_by(table, UpdateBy::new(row(query), row(data), props.clone()))
        .await
}

/// A workflow's name, steps, whether it is on and whether it is deleted, as stored.
async fn stored_workflow(
    pool: &PgPool,
    id: &str,
) -> Fallible<(String, Option<String>, bool, bool)> {
    Ok(sqlx::query_as(
        r#"SELECT "name", "graph"::text, "isEnabled", "deletedAt" IS NOT NULL FROM "Workflow" WHERE "_id" = $1::uuid"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

/// A workflow's trigger keys, as `props` reads them: its webhook key and its incoming email
/// address key, when the read hands them out, and whether the read found the workflow.
async fn trigger_keys(
    harness: &Harness,
    id: &str,
    props: &InteractionProps,
) -> Fallible<(Option<String>, Option<String>, bool)> {
    let select = row(
        json!({ "_id": true, "name": true, "webhookSecretKey": true, "incomingEmailSecretKey": true }),
    );
    let found = harness
        .service
        .find_one_by_id(
            table("Workflow")?,
            Uuid::parse_str(id)?,
            Some(&select),
            props,
        )
        .await?;
    let key = |found: &PgRow, column: &str| found.get(column).and_then(ou_db_pg::relation_id::read);
    Ok(match found {
        Some(found) => (
            key(&found, "webhookSecretKey"),
            key(&found, "incomingEmailSecretKey"),
            found.get("name").is_some(),
        ),
        None => (None, None, false),
    })
}

/// A workflow's webhook key's lookup hash, as stored.
async fn webhook_key_hash(pool: &PgPool, id: &str) -> Fallible<Option<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "webhookSecretKeyHash" FROM "Workflow" WHERE "_id" = $1::uuid"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

/// A workflow that runs as Project Owner is changed and deleted only by someone who holds
/// Project Owner (`holdRunAsToItsHolders`, `onBeforeDelete`): its steps act with that right. A
/// Project Admin may not change its steps, its name or what it runs as, turn it on or delete it,
/// and nothing of it changes; they may turn it off. A Project Owner who saves its steps gives it
/// their permissions. A workflow that runs as the default asks nothing more of its editors.
#[tokio::test]
async fn a_raised_workflow_is_changed_and_deleted_only_by_who_holds_what_it_runs_as() -> TestResult
{
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let empty = json!({ "nodes": [], "edges": [] });
    let steps = json!({ "nodes": [{ "id": "send-everything" }], "edges": [] });
    let owned = seed_workflow(
        &harness.pool,
        json!({ "runAs": "ProjectOwner", "graph": empty, "runAsGivenByApiKeyId": KEY }),
    )
    .await?;
    let before = stored_workflow(&harness.pool, &owned).await?;
    for data in [
        json!({ "graph": steps }),
        json!({ "name": "Renamed" }),
        json!({ "runAs": "Default" }),
        json!({ "isEnabled": true }),
        json!({ "isEnabled": false, "name": "Renamed" }),
    ] {
        let refusal =
            not_authorized(change_workflow(&harness, by_id(&owned), data, &admin()).await)?;
        assert_eq!(refusal, CHANGE_REFUSED);
    }
    let deleted = harness
        .service
        .delete_one_by_id(
            table("Workflow")?,
            Uuid::parse_str(&owned)?,
            false,
            &admin(),
        )
        .await;
    assert_eq!(not_authorized(deleted)?, CHANGE_REFUSED);
    assert_eq!(stored_workflow(&harness.pool, &owned).await?, before);
    let given = giver_of(&harness.pool, &owned).await?;
    assert_eq!((given.0, given.1.as_deref()), (None, Some(KEY)));

    // Turning it off stops what it does: anyone who may edit it may.
    let off = json!({ "isEnabled": false });
    assert_eq!(
        change_workflow(&harness, by_id(&owned), off, &admin()).await?,
        1
    );
    assert!(!stored_workflow(&harness.pool, &owned).await?.2);

    // A Project Owner changes its steps, and gives it their permissions from now on.
    let saved = json!({ "graph": steps });
    assert_eq!(
        change_workflow(&harness, by_id(&owned), saved, &owner()).await?,
        1
    );
    let stored: Value = serde_json::from_str(
        &stored_workflow(&harness.pool, &owned)
            .await?
            .1
            .unwrap_or_default(),
    )?;
    assert_eq!(stored, steps);
    let given = giver_of(&harness.pool, &owned).await?;
    assert_eq!((given.0.as_deref(), given.1), (Some(OWNER), None));
    assert!(given.2.is_some());

    // A workflow that runs as the default is changed and deleted by its editors.
    let plain = seed_workflow(&harness.pool, json!({ "graph": empty })).await?;
    let changed = json!({ "graph": steps, "name": "Mine" });
    assert_eq!(
        change_workflow(&harness, by_id(&plain), changed, &admin()).await?,
        1
    );
    assert_eq!(stored_workflow(&harness.pool, &plain).await?.0, "Mine");
    let deleted = harness
        .service
        .delete_one_by_id(
            table("Workflow")?,
            Uuid::parse_str(&plain)?,
            false,
            &admin(),
        )
        .await?;
    assert_eq!(deleted, 1);
    let left: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Workflow" WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&plain)
    .fetch_one(&harness.pool)
    .await?;
    assert_eq!(left, 0);

    // OneUptime's own writes are its business.
    let renamed = json!({ "name": "Kept by OneUptime" });
    let root = InteractionProps::root();
    assert_eq!(
        change_workflow(&harness, by_id(&owned), renamed, &root).await?,
        1
    );
    Ok(())
}

/// A workflow raised to Project Owner gets new trigger keys in the write that raises it -
/// whoever saw its webhook URL or incoming email address while it ran as the default may not
/// hold what it runs as now - and choosing the same again keeps them (`giveNewTriggerKeys`). Its
/// keys are read only by those who may change it (`hideTriggerKeysOfRaisedWorkflows`), and what
/// workflows run as is chosen one workflow at a time.
#[tokio::test]
async fn a_raised_workflows_trigger_keys_are_new_and_read_by_its_holders_alone() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let root = InteractionProps::root();
    let id = seed_workflow(&harness.pool, json!({})).await?;
    let first_address = Uuid::new_v4().to_string();
    let keys =
        json!({ "webhookSecretKey": "first-webhook-key", "incomingEmailSecretKey": first_address });
    change_workflow(&harness, by_id(&id), keys, &root).await?;
    let first = (
        Some("first-webhook-key".to_string()),
        Some(first_address.clone()),
        true,
    );
    // While it runs as the default, its editors read its keys.
    assert_eq!(trigger_keys(&harness, &id, &admin()).await?, first);
    let first_hash = webhook_key_hash(&harness.pool, &id).await?;

    let raise = json!({ "runAs": "ProjectOwner" });
    assert_eq!(
        change_workflow(&harness, by_id(&id), raise.clone(), &owner()).await?,
        1
    );
    let (webhook, address, found) = trigger_keys(&harness, &id, &owner()).await?;
    assert!(found);
    let webhook = webhook.ok_or("the owner read no webhook key")?;
    let address = address.ok_or("the owner read no address key")?;
    assert_ne!(webhook, "first-webhook-key");
    assert_ne!(address, first_address);
    Uuid::parse_str(&webhook)?;
    Uuid::parse_str(&address)?;
    let hash = webhook_key_hash(&harness.pool, &id).await?;
    assert!(
        hash.is_some() && hash != first_hash,
        "{hash:?} {first_hash:?}"
    );

    // A Project Admin, who may not change it now, reads it without its keys.
    assert_eq!(
        trigger_keys(&harness, &id, &admin()).await?,
        (None, None, true)
    );

    // Choosing the same again changes nothing it does, and keeps its keys.
    assert_eq!(
        change_workflow(&harness, by_id(&id), raise, &owner()).await?,
        1
    );
    let kept = trigger_keys(&harness, &id, &owner()).await?;
    assert_eq!(kept, (Some(webhook), Some(address), true));

    // What workflows run as is chosen one at a time.
    seed_workflow(&harness.pool, json!({})).await?;
    let all = json!({ "projectId": PROJECT });
    let lowered = json!({ "runAs": "Default" });
    let refusal = refused(change_workflow(&harness, all, lowered, &owner()).await)?;
    assert_eq!(refusal, "Choose what one workflow runs as at a time.");
    Ok(())
}

/// Creating or raising a workflow requires `assertMayGive`, forbids global variables on raised
/// workflows, clears giver columns when lowered back to `Default`, and gives the clear
/// `"Only resources they own"` refusal when a workflow running as an Owned-only custom role
/// tries to attach that role to a team (`#14380`).
#[tokio::test]
async fn run_as_give_authority_global_variables_and_owned_scope_refusal() -> TestResult {
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let root = InteractionProps::root();
    let wf_table = table("Workflow")?;

    // 1. A Project Admin cannot create a workflow running as Project Owner.
    let create_owner_as_admin = harness
        .service
        .create(
            wf_table,
            row(json!({
                "projectId": PROJECT,
                "name": "Owner WF",
                "slug": format!("owner-wf-{}", Uuid::new_v4().simple()),
                "runAs": "ProjectOwner",
            })),
            &admin(),
            Vec::new(),
        )
        .await;
    assert_eq!(
        not_authorized(create_owner_as_admin)?,
        run_as::OWNER_REFUSED_MESSAGE
    );

    // 2. A Project Admin also cannot raise an existing Default workflow to Project Owner.
    let plain = seed_workflow(
        &harness.pool,
        json!({ "graph": { "nodes": [], "edges": [] } }),
    )
    .await?;
    assert_eq!(
        not_authorized(
            change_workflow(
                &harness,
                by_id(&plain),
                json!({ "runAs": "ProjectOwner" }),
                &admin()
            )
            .await
        )?,
        run_as::OWNER_REFUSED_MESSAGE
    );

    // 3. A Project Owner can create a ProjectOwner workflow (without global variables) and is
    //    recorded as its giver; referencing `{{global.variables.api_key}}` is refused.
    let graph_with_global = json!({
        "nodes": [{ "id": "n1", "data": { "arguments": { "token": "{{global.variables.api_key}}" } } }],
        "edges": []
    });
    let global_refusal = refused(
        harness
            .service
            .create(
                wf_table,
                row(json!({
                    "projectId": PROJECT,
                    "name": "Global WF",
                    "slug": format!("global-wf-{}", Uuid::new_v4().simple()),
                    "runAs": "ProjectOwner",
                    "graph": graph_with_global,
                })),
                &owner(),
                Vec::new(),
            )
            .await,
    )?;
    assert!(
        global_refusal.contains("{{global.variables.api_key}}"),
        "{global_refusal}"
    );

    let created = harness
        .service
        .create(
            wf_table,
            row(json!({
                "projectId": PROJECT,
                "name": "Owned By Owner",
                "slug": format!("owned-by-owner-{}", Uuid::new_v4().simple()),
                "runAs": "ProjectOwner",
            })),
            &owner(),
            Vec::new(),
        )
        .await?;
    let created_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("created workflow id")?
        .to_string();
    let given = giver_of(&harness.pool, &created_id).await?;
    assert_eq!((given.0.as_deref(), given.1), (Some(OWNER), None));
    assert!(given.2.is_some());

    // 4. Lowering back to Default clears the giver columns.
    assert_eq!(
        change_workflow(
            &harness,
            by_id(&created_id),
            json!({ "runAs": "Default" }),
            &owner(),
        )
        .await?,
        1
    );
    let cleared = giver_of(&harness.pool, &created_id).await?;
    assert_eq!((cleared.0, cleared.1, cleared.2), (None, None, None));

    // 5. Role A whose permissions are all scoped to `Owned` ("Only resources they own"):
    //    `read_role` drops Owned rows (workflows own nothing), and when a workflow running as
    //    Role A tries to attach Role A to a team, `assert_can_give_role_to_team` explains why.
    let role_id = seed(
        &harness.pool,
        "CustomRole",
        json!({ "projectId": PROJECT, "name": "Role A", "slug": format!("role-a-{}", Uuid::new_v4().simple()) }),
        json!({}),
    )
    .await?;
    seed(
        &harness.pool,
        "CustomRolePermission",
        json!({
            "projectId": PROJECT,
            "customRoleId": role_id,
            "permission": "IncidentMember",
            "scope": "Owned",
        }),
        json!({}),
    )
    .await?;
    let loaded_role = run_as::read_role(&harness.service, &role_id, PROJECT)
        .await?
        .ok_or("Role A exists")?;
    assert!(
        loaded_role.rows.is_empty(),
        "Owned-scoped permissions must not be granted to a workflow: {:?}",
        loaded_role.rows
    );
    // Nor is one limited to labels that are all deleted: without them, it would be for the whole
    // project.
    let of_deleted_labels = seed(
        &harness.pool,
        "CustomRole",
        json!({ "projectId": PROJECT, "name": "Role B", "slug": format!("role-b-{}", Uuid::new_v4().simple()) }),
        json!({}),
    )
    .await?;
    seed(
        &harness.pool,
        "CustomRolePermission",
        json!({
            "projectId": PROJECT,
            "customRoleId": of_deleted_labels,
            "permission": "MonitorMember",
            "scope": "Labels",
        }),
        json!({}),
    )
    .await?;
    let role_b = run_as::read_role(&harness.service, &of_deleted_labels, PROJECT)
        .await?
        .ok_or("Role B exists")?;
    assert!(role_b.rows.is_empty(), "{:?}", role_b.rows);

    let mut wf_props = InteractionProps {
        user_type: UserType::Workflow,
        tenant_id: Some(PROJECT.to_string()),
        ..InteractionProps::default()
    };
    wf_props.user_tenant_access_permission.insert(
        PROJECT.to_lowercase(),
        UserTenantAccessPermission {
            permissions: loaded_role.rows,
            ..UserTenantAccessPermission::default()
        },
    );
    let role_err = not_authorized(
        ou_db_pg::grant_ceiling::assert_can_give_role_to_team(
            &harness.service,
            &role_id,
            PROJECT,
            &wf_props,
        )
        .await,
    )?;
    assert!(
        role_err.contains("Only resources they own")
            && role_err.contains("Role A")
            && role_err.contains("Project Owner"),
        "expected clear Owned-scope explanation for workflow (#14380), got: {role_err}"
    );
    let _ = root;
    Ok(())
}

/// Live PostgreSQL end-to-end checks holding Default Run As authoring, trigger key visibility,
/// and global/default workflow variable writes to unblocked project-wide holders.
#[tokio::test]
async fn default_run_as_and_global_variables_require_unblocked_project_wide_holders() -> TestResult
{
    let Some(harness) = start().await? else {
        return Ok(());
    };
    let root = InteractionProps::root();
    let wf_table = table("Workflow")?;
    let var_table = table("WorkflowVariable")?;
    let label_a = seed_label(&harness.pool).await?;

    let scoped_author = person(
        ADMIN,
        vec![
            UserPermission::allow("ReadWorkflow"),
            labelled("WorkflowAdmin", &[&label_a]),
            labelled("CreateWorkflowVariable", &[&label_a]),
            labelled("EditWorkflowVariable", &[&label_a]),
            labelled("DeleteWorkflowVariable", &[&label_a]),
        ],
    );
    let owned_author = person(
        ADMIN,
        vec![
            UserPermission::allow("ReadWorkflow"),
            UserPermission::allow("WorkflowAdmin").with_scope(PermissionScope::Owned),
            UserPermission::allow("CreateWorkflowVariable").with_scope(PermissionScope::Owned),
            UserPermission::allow("EditWorkflowVariable").with_scope(PermissionScope::Owned),
            UserPermission::allow("DeleteWorkflowVariable").with_scope(PermissionScope::Owned),
        ],
    );
    let blocked_author = person(
        ADMIN,
        vec![
            UserPermission::allow("ReadWorkflow"),
            UserPermission::allow("WorkflowAdmin"),
            UserPermission::block("DeleteMonitor"),
        ],
    );
    let mixed_var_author = person(
        ADMIN,
        vec![
            UserPermission::allow("ReadWorkflow"),
            UserPermission::allow("ReadWorkflowVariable"),
            UserPermission::allow("CreateWorkflowVariable"),
            labelled("EditWorkflowVariable", &[&label_a]),
            labelled("DeleteWorkflowVariable", &[&label_a]),
        ],
    );

    // 1. Scoped, owned, and blocked authors cannot create a Default workflow (explicit or omitted).
    for (who, props) in [
        ("scoped", &scoped_author),
        ("owned", &owned_author),
        ("blocked", &blocked_author),
    ] {
        for run_as in [None, Some(json!("Default"))] {
            let mut payload = json!({
                "projectId": PROJECT,
                "name": format!("Default {who} {}", Uuid::new_v4().simple()),
                "slug": format!("default-{who}-{}", Uuid::new_v4().simple()),
                "labels": [{ "_id": label_a }],
            });
            if let Some(value) = run_as {
                payload["runAs"] = value;
            }
            let err = not_authorized(
                harness
                    .service
                    .create(wf_table, row(payload), props, Vec::new())
                    .await,
            )?;
            assert_eq!(err, run_as::DEFAULT_GIVE_REFUSED_MESSAGE, "{who}");
        }
    }

    // 2. A label-scoped author can still create a CustomRole workflow held at their own label,
    //    and cannot switch it to Default afterwards.
    let role_a = seed_role(
        &harness.pool,
        "Team A Bot",
        &[("WorkflowAdmin", "Labels", &[&label_a])],
    )
    .await?;
    let custom_wf = harness
        .service
        .create(
            wf_table,
            row(json!({
                "projectId": PROJECT,
                "name": "Scoped CustomRole WF",
                "slug": format!("scoped-cr-{}", Uuid::new_v4().simple()),
                "labels": [{ "_id": label_a }],
                "runAs": "CustomRole",
                "runAsCustomRoleId": role_a,
            })),
            &scoped_author,
            Vec::new(),
        )
        .await?;
    let custom_wf_id = custom_wf
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("custom workflow id")?
        .to_string();
    let lower_err = not_authorized(
        change_workflow(
            &harness,
            by_id(&custom_wf_id),
            json!({ "runAs": "Default" }),
            &scoped_author,
        )
        .await,
    )?;
    assert_eq!(lower_err, run_as::DEFAULT_GIVE_REFUSED_MESSAGE);

    // 3. Seed an existing Default workflow on label_a owned by ADMIN, with trigger keys.
    let default_wf = seed_workflow(&harness.pool, json!({ "runAs": "Default" })).await?;
    sqlx::query(
        r#"INSERT INTO "WorkflowLabel" ("workflowId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
    )
    .bind(&default_wf)
    .bind(&label_a)
    .execute(&harness.pool)
    .await?;
    seed(
        &harness.pool,
        "WorkflowOwnerUser",
        json!({ "projectId": PROJECT, "workflowId": default_wf, "userId": ADMIN }),
        json!({}),
    )
    .await?;
    let email_key = Uuid::new_v4().to_string();
    change_workflow(
        &harness,
        by_id(&default_wf),
        json!({
            "webhookSecretKey": "default-webhook-secret",
            "incomingEmailSecretKey": email_key,
        }),
        &root,
    )
    .await?;

    // Trigger keys on Default workflows are hidden from scoped, owned, and blocked readers, and
    // shown to unblocked project-wide editors.
    let wf_admin = person(ADMIN, vec![UserPermission::allow("WorkflowAdmin")]);
    assert_eq!(
        trigger_keys(&harness, &default_wf, &wf_admin).await?,
        (
            Some("default-webhook-secret".to_string()),
            Some(email_key.clone()),
            true
        )
    );
    for (who, props) in [
        ("scoped", &scoped_author),
        ("owned", &owned_author),
        ("blocked", &blocked_author),
        (
            "project member with labelled edit",
            &person(
                ADMIN,
                vec![
                    UserPermission::allow("ProjectMember"),
                    labelled("EditWorkflow", &[&label_a]),
                ],
            ),
        ),
    ] {
        assert_eq!(
            trigger_keys(&harness, &default_wf, props).await?,
            (None, None, true),
            "{who} must not read trigger keys of a Default workflow"
        );
    }

    // Scoped, owned, and blocked authors cannot modify the Default workflow, but can still turn
    // it off.
    for (who, props) in [
        ("scoped", &scoped_author),
        ("owned", &owned_author),
        ("blocked", &blocked_author),
    ] {
        let edit_err = not_authorized(
            change_workflow(
                &harness,
                by_id(&default_wf),
                json!({ "name": format!("Tampered by {who}") }),
                props,
            )
            .await,
        )?;
        assert_eq!(edit_err, run_as::DEFAULT_CHANGE_REFUSED_MESSAGE, "{who}");
    }
    assert_eq!(
        change_workflow(
            &harness,
            by_id(&default_wf),
            json!({ "isEnabled": false }),
            &scoped_author,
        )
        .await?,
        1
    );
    assert!(!stored_workflow(&harness.pool, &default_wf).await?.2);

    // 4. Global WorkflowVariables and Default-workflow local WorkflowVariables reject scoped,
    //    owned, blocked, and mixed-permission callers across create, update, and delete.
    let global_var_id = seed_variable(&harness.pool, json!({ "name": "global_secret" })).await?;
    let local_var_id = seed_variable(
        &harness.pool,
        json!({ "name": "local_secret", "workflowId": default_wf }),
    )
    .await?;

    for (who, props) in [("scoped", &scoped_author), ("blocked", &blocked_author)] {
        let err = not_authorized(
            create(
                &harness,
                json!({ "projectId": PROJECT, "name": format!("g_{who}"), "content": "v" }),
                props,
            )
            .await,
        )?;
        assert_eq!(err, ou_workflow::hooks::GLOBAL_VARIABLE_REFUSED_MESSAGE);
    }
    // Owned-scoped variable creation on a global variable (no workflow) is already refused by
    // @OwnedThrough before the hook runs.
    let owned_global_err = not_authorized(
        create(
            &harness,
            json!({ "projectId": PROJECT, "name": "g_owned", "content": "v" }),
            &owned_author,
        )
        .await,
    )?;
    assert!(
        owned_global_err.contains("only for the Workflows you or your teams own"),
        "{owned_global_err}"
    );

    for (who, props) in [
        ("scoped", &scoped_author),
        ("owned", &owned_author),
        ("blocked", &blocked_author),
    ] {
        let err = not_authorized(
            create(
                &harness,
                json!({
                    "projectId": PROJECT,
                    "name": format!("l_{who}"),
                    "content": "v",
                    "workflowId": default_wf,
                }),
                props,
            )
            .await,
        )?;
        assert_eq!(err, run_as::DEFAULT_CHANGE_REFUSED_MESSAGE);
    }

    // Scoped (variable-only, whose EditWorkflowVariable is narrowed to label_a without a Workflow
    // update grant) and blocked callers hit the global-variable hook on update and delete; a
    // WorkflowAdmin narrowed to label_a matches zero global rows on update via parent scope and
    // hits the hook on delete; owned scope already matches zero global rows via @OwnedThrough.
    let scoped_var_only = person(
        ADMIN,
        vec![
            UserPermission::allow("ReadWorkflow"),
            UserPermission::allow("ReadWorkflowVariable"),
            labelled("EditWorkflowVariable", &[&label_a]),
            labelled("DeleteWorkflowVariable", &[&label_a]),
        ],
    );
    for (who, props) in [
        ("scoped variable-only", &scoped_var_only),
        ("blocked", &blocked_author),
    ] {
        let err = not_authorized(
            update(
                &harness,
                by_id(&global_var_id),
                json!({ "content": "x" }),
                props,
            )
            .await,
        )
        .map_err(|e| format!("global update ({who}): {e}"))?;
        assert_eq!(
            err,
            ou_workflow::hooks::GLOBAL_VARIABLE_REFUSED_MESSAGE,
            "global update ({who})"
        );
    }
    for (who, props) in [
        ("scoped", &scoped_author),
        ("scoped variable-only", &scoped_var_only),
        ("blocked", &blocked_author),
    ] {
        let err = not_authorized(
            harness
                .service
                .delete_by(
                    var_table,
                    DeleteBy::new(row(by_id(&global_var_id)), props.clone()),
                )
                .await,
        )
        .map_err(|e| format!("global delete ({who}): {e}"))?;
        assert_eq!(
            err,
            ou_workflow::hooks::GLOBAL_VARIABLE_REFUSED_MESSAGE,
            "global delete ({who})"
        );
    }
    for props in [&scoped_author, &owned_author] {
        assert_eq!(
            update(
                &harness,
                by_id(&global_var_id),
                json!({ "content": "x" }),
                props,
            )
            .await?,
            0
        );
    }

    // Scoped, owned, blocked, and mixed callers cannot update or delete local variables of a
    // Default workflow (even one the owned caller owns).
    for (who, props) in [
        ("scoped", &scoped_author),
        ("owned", &owned_author),
        ("blocked", &blocked_author),
        ("mixed", &mixed_var_author),
    ] {
        let err = not_authorized(
            update(
                &harness,
                by_id(&local_var_id),
                json!({ "content": "x" }),
                props,
            )
            .await,
        )
        .map_err(|e| format!("local update ({who}): {e}"))?;
        assert_eq!(
            err,
            run_as::DEFAULT_CHANGE_REFUSED_MESSAGE,
            "local update ({who})"
        );

        let err = not_authorized(
            harness
                .service
                .delete_by(
                    var_table,
                    DeleteBy::new(row(by_id(&local_var_id)), props.clone()),
                )
                .await,
        )
        .map_err(|e| format!("local delete ({who}): {e}"))?;
        assert_eq!(
            err,
            run_as::DEFAULT_CHANGE_REFUSED_MESSAGE,
            "local delete ({who})"
        );
    }

    // Unblocked project-wide variable holders still create, update, and delete both global and
    // Default-workflow local variables (leaving Default workflow giver columns empty).
    let var_creator = person(
        ADMIN,
        vec![
            UserPermission::allow("ReadWorkflow"),
            UserPermission::allow("CreateWorkflowVariable"),
        ],
    );
    let var_editor = person(
        ADMIN,
        vec![
            UserPermission::allow("ReadWorkflow"),
            UserPermission::allow("ReadWorkflowVariable"),
            UserPermission::allow("EditWorkflowVariable"),
        ],
    );
    let var_deleter = person(
        ADMIN,
        vec![
            UserPermission::allow("ReadWorkflow"),
            UserPermission::allow("ReadWorkflowVariable"),
            UserPermission::allow("DeleteWorkflowVariable"),
        ],
    );
    let created_global = create(
        &harness,
        json!({ "projectId": PROJECT, "name": "ok_global", "content": "v1" }),
        &var_creator,
    )
    .await?;
    assert_eq!(
        update(
            &harness,
            by_id(&created_global),
            json!({ "content": "v2" }),
            &var_editor,
        )
        .await?,
        1
    );
    assert_eq!(
        harness
            .service
            .delete_by(
                var_table,
                DeleteBy::new(row(by_id(&created_global)), var_deleter.clone()),
            )
            .await?,
        1
    );

    let created_local = create(
        &harness,
        json!({
            "projectId": PROJECT,
            "name": "ok_local",
            "content": "v1",
            "workflowId": default_wf,
        }),
        &var_creator,
    )
    .await?;
    assert_eq!(giver_of(&harness.pool, &default_wf).await?.0, None);
    assert_eq!(
        update(
            &harness,
            by_id(&created_local),
            json!({ "content": "v2" }),
            &var_editor,
        )
        .await?,
        1
    );
    assert_eq!(
        harness
            .service
            .delete_by(
                var_table,
                DeleteBy::new(row(by_id(&created_local)), var_deleter),
            )
            .await?,
        1
    );

    // 5. Deleting a Default workflow remains governed by Workflow's own delete RBAC.
    assert_eq!(
        harness
            .service
            .delete_one_by_id(
                wf_table,
                Uuid::parse_str(&default_wf)?,
                false,
                &scoped_author
            )
            .await?,
        1
    );
    Ok(())
}
