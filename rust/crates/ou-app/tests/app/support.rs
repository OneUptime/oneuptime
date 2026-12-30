//! What the ou-app tests share: the test datastores as Node's environment
//! names them, a built image's files in a temporary folder, and requests.

use std::error::Error;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_app::database::AppDatabase;
use ou_app::enterprise::EnterpriseModule;
use ou_app::features::{Composition, Started};
use ou_app::frontend::admin::AdminPageAccess;
use ou_app::workers;
use ou_app::{edition, AppFiles, AppServer, BootPolicy, BootStep, Datastores, ServerInputs};
use ou_auth::crypto_tokens::{JsonWebToken, TokenSigningKey, UserSessionClaims};
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::store::{IdentityStore, UserRecord};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_cache::{CacheBackend, CacheError, PubSubBackend};
use ou_config::{AppConfig, EnvSource};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{AuditEmitter, RecordingAuditEmitter};
use ou_runtime::{RuntimeState, StartupGate};
use ou_testkit::{service_url, TestPgDatabase};
use percent_encoding::percent_decode_str;
use tempfile::TempDir;
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;

pub type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

/// How long a test waits for anything the app does in the background.
pub const LIMIT: Duration = Duration::from_secs(30);

/// The stack of the thread a test that composes the whole server runs on: 16 MiB.
///
/// The composition's futures - every feature set, polled on the test's own thread under
/// `#[tokio::test]` - came close to, and in some builds past, the 2 MiB a test thread has in an
/// unoptimized build (#15124). A test on a thread of its own size depends neither on how much of
/// it the composition takes that day nor on `RUST_MIN_STACK`.
pub const COMPOSITION_STACK_BYTES: usize = 16 * 1024 * 1024;

/// Runs `test` on a runtime of its own, as `#[tokio::test]` would (one thread, every driver on),
/// on a thread with [`COMPOSITION_STACK_BYTES`] of stack. A panic in it fails the test with the
/// panic's own message.
pub fn on_a_stack_of_its_own<F, Fut>(test: F) -> TestResult
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = TestResult>,
{
    let thread = std::thread::Builder::new()
        .name("composition".to_string())
        .stack_size(COMPOSITION_STACK_BYTES)
        .spawn(move || -> TestResult {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(test())
        })?;
    match thread.join() {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// The test datastores, as Node's environment names them.
#[derive(Debug)]
pub struct Services {
    pub db: TestPgDatabase,
    pub _wal_dir: TempDir,
    pub pairs: Vec<(String, String)>,
}

fn decoded(value: &str) -> String {
    percent_decode_str(value).decode_utf8_lossy().to_string()
}

/// `DATABASE_*` for the database at `url`.
pub fn postgres_pairs(url: &str) -> TestResult<Vec<(String, String)>> {
    let url = Url::parse(url)?;
    Ok(vec![
        (
            "DATABASE_HOST".into(),
            url.host_str().unwrap_or_default().to_string(),
        ),
        (
            "DATABASE_PORT".into(),
            url.port().unwrap_or(5432).to_string(),
        ),
        ("DATABASE_USERNAME".into(), decoded(url.username())),
        (
            "DATABASE_PASSWORD".into(),
            decoded(url.password().unwrap_or_default()),
        ),
        (
            "DATABASE_NAME".into(),
            url.path().trim_start_matches('/').to_string(),
        ),
    ])
}

/// `VALKEY_*` for the Valkey at `url`.
pub fn valkey_pairs(url: &str) -> TestResult<Vec<(String, String)>> {
    let url = Url::parse(url)?;
    let mut pairs = vec![
        (
            "VALKEY_HOST".into(),
            url.host_str().unwrap_or_default().to_string(),
        ),
        ("VALKEY_PORT".into(), url.port().unwrap_or(6379).to_string()),
    ];
    if let Some(password) = url.password() {
        pairs.push(("VALKEY_PASSWORD".into(), decoded(password)));
    }
    let db = url.path().trim_start_matches('/');
    if !db.is_empty() {
        pairs.push(("VALKEY_DB".into(), db.to_string()));
    }
    Ok(pairs)
}

/// `CLICKHOUSE_*` for the ClickHouse at `url`.
pub fn clickhouse_pairs(url: &str) -> TestResult<Vec<(String, String)>> {
    let url = Url::parse(url)?;
    let mut pairs = vec![
        (
            "CLICKHOUSE_HOST".into(),
            url.host_str().unwrap_or_default().to_string(),
        ),
        (
            "CLICKHOUSE_PORT".into(),
            url.port_or_known_default().unwrap_or(8123).to_string(),
        ),
        ("CLICKHOUSE_DATABASE".into(), "default".into()),
        (
            "CLICKHOUSE_IS_HOST_HTTPS".into(),
            (url.scheme() == "https").to_string(),
        ),
    ];
    if !url.username().is_empty() {
        pairs.push(("CLICKHOUSE_USER".into(), decoded(url.username())));
    }
    if let Some(password) = url.password() {
        pairs.push(("CLICKHOUSE_PASSWORD".into(), decoded(password)));
    }
    Ok(pairs)
}

impl Services {
    /// A fresh database holding the baseline, and the Valkey and ClickHouse
    /// the tests use; `None` when they are not configured (the test skips).
    pub async fn start() -> TestResult<Option<Self>> {
        logged();
        let Some(db) = ou_db_pg::testing::fresh_database().await? else {
            return Ok(None);
        };
        let (Some(valkey), Some(clickhouse)) = (
            service_url("OU_TEST_VALKEY_URL")?,
            service_url("OU_TEST_CLICKHOUSE_URL")?,
        ) else {
            return Ok(None);
        };
        let mut pairs = postgres_pairs(db.url())?;
        pairs.extend(valkey_pairs(&valkey)?);
        pairs.extend(clickhouse_pairs(&clickhouse)?);
        pairs.push(("BLOB_STORE_BACKEND".into(), "memory".into()));
        // The worker's update check asks GitHub on startup; no test does.
        pairs.push(("DISABLE_UPDATE_CHECK".into(), "true".into()));
        // What a test sends in is read back within a second, not five.
        pairs.push(("TELEMETRY_FANIN_MAX_WAIT_MS".into(), "1000".into()));
        let _wal_dir = tempfile::tempdir()?;
        pairs.push((
            "TELEMETRY_WAL_DIR".into(),
            _wal_dir.path().display().to_string(),
        ));
        Ok(Some(Self {
            db,
            _wal_dir,
            pairs,
        }))
    }

    /// The services' environment, with `extra` over it.
    pub fn env(&self, extra: &[(&str, &str)]) -> EnvSource {
        let mut pairs = self.pairs.clone();
        for (name, value) in extra {
            pairs.retain(|(known, _)| known != name);
            pairs.push(((*name).to_string(), (*value).to_string()));
        }
        EnvSource::from_pairs(pairs)
    }
}

/// Writes `contents` at `root/relative`, making its folders.
pub fn write(root: &Path, relative: &str, contents: impl AsRef<[u8]>) -> TestResult {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, contents)?;
    Ok(())
}

/// The placeholder the rendered pages hold for the environment.
pub const PLACEHOLDER: &str = "/*__ONEUPTIME_FRONTEND_ENVIRONMENT__*/";

/// A page with the placeholder, named `name`.
pub fn page(name: &str) -> String {
    format!("<html><head><title>{name}</title><script>{PLACEHOLDER}</script></head><body></body></html>")
}

/// An image's files: every frontend's pages and a bundle, the Dashboard's
/// PWA files, the docs, the API reference and the vendor assets.
pub fn image() -> TestResult<TempDir> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    for folder in [
        "Accounts",
        "Dashboard",
        "AdminDashboard",
        "StatusPage",
        "PublicDashboard",
    ] {
        let views = format!("app/FeatureSet/{folder}/views");
        write(root, &format!("{views}/index.html"), page(folder))?;
        write(
            root,
            &format!("{views}/index.gtm.html"),
            page(&format!("{folder} gtm")),
        )?;
        let public = format!("app/FeatureSet/{folder}/public");
        write(
            root,
            &format!("{public}/dist/Index-ABCD1234.js"),
            "console.log(1);",
        )?;
    }
    let status = "app/FeatureSet/StatusPage/views";
    write(
        root,
        &format!("{status}/index.noindex.html"),
        page("StatusPage noindex"),
    )?;
    let dashboard = "app/FeatureSet/Dashboard/public";
    write(root, &format!("{dashboard}/manifest.json"), "{}")?;
    write(root, &format!("{dashboard}/sw.js"), "self;")?;
    let docs = "app/FeatureSet/Docs";
    write(
        root,
        &format!("{docs}/nav.json"),
        r#"[{"section":"Start","title":"Start","links":[{"title":"Intro","url":"/docs/introduction/getting-started","isGuide":false}]}]"#,
    )?;
    write(
        root,
        &format!("{docs}/Content/en/introduction/getting-started.md"),
        "# Getting started\n",
    )?;
    write(
        root,
        &format!("{docs}/Locales/en.json"),
        r#"{"ui":{},"navSections":{},"navGroups":{},"navLinks":{"Intro":"Getting started"}}"#,
    )?;
    write(
        root,
        &format!("{docs}/build/tailwind/tailwind.0123456789ab.css"),
        "body{}",
    )?;
    write(
        root,
        "app/FeatureSet/APIReference/Static/style.css",
        "body{}",
    )?;
    let vendor = "Common/Static/Vendor";
    write(
        root,
        &format!("{vendor}/fonts/inter/inter-latin.0123456789.woff2"),
        "font",
    )?;
    write(root, &format!("{vendor}/highlight/highlight.min.js"), "hl")?;
    write(root, "Common/Static/Brand/logo.svg", "<svg/>")?;
    write(
        root,
        "Common/build/mermaid-browser/mermaid.esm.min.mjs",
        "m",
    )?;
    write(
        root,
        "Common/build/mermaid-browser/chunks/flow-ABC.mjs",
        "c",
    )?;
    Ok(dir)
}

/// The key the tests sign sessions with.
pub fn signing_key() -> TokenSigningKey {
    TokenSigningKey::from_encryption_secret(Some(concat!("admin-page-", "test-key")))
}

/// ou-auth's PostgreSQL identity store on `pool`.
pub fn identity_store(pool: sqlx::PgPool) -> PgIdentityStore {
    let auth = AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, "secret");
    PgIdentityStore::new(pool, &auth)
}

/// A master admin of the server on `pool`, signed in with the installation's key as `env`
/// keeps it: the cookie their browser sends.
pub async fn master_admin_cookie(pool: &sqlx::PgPool, env: &EnvSource) -> TestResult<String> {
    let id = "7a3c1e2f-4a5b-4c6d-8e7f-9a0b1c2d3e4f";
    let email = "runtime-admin@example.com";
    let store = identity_store(pool.clone());
    store
        .upsert_user(UserRecord {
            id: id.into(),
            email: email.into(),
            name: "Admin".into(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: String::new(),
            password_salt: None,
            is_password_generated: false,
            is_email_verified: true,
            is_blocked: false,
            is_master_admin: true,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    let session = store.create_session(id, true, None, None).await?.id;
    let claims = UserSessionClaims {
        user_id: id.into(),
        email: email.into(),
        name: "Admin".into(),
        timezone: None,
        is_master_admin: true,
        is_global_login: true,
        session_id: session,
        signed_in_at: None,
        last_active_at: None,
    };
    let key = ou_app::keys::token_signing_key(pool, env).await?;
    let token = JsonWebToken::sign_user_login_token(&key, &claims, 900, None)?;
    Ok(format!("user-token={token}"))
}

/// `user`, a person signed in with the installation's key as `env` keeps it, who owns `project`,
/// both made here: the cookie their browser sends.
pub async fn signed_in_owner(
    pool: &sqlx::PgPool,
    env: &EnvSource,
    user: Uuid,
    project: Uuid,
) -> TestResult<String> {
    let team = Uuid::new_v4();
    let email = format!("owner-{}@example.com", user.simple());
    let store = identity_store(pool.clone());
    store
        .upsert_user(UserRecord {
            id: user.to_string(),
            email: email.clone(),
            name: "Olive Owner".into(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: String::new(),
            password_salt: None,
            is_password_generated: false,
            is_email_verified: true,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project)
    .bind(format!("acme-{}", project.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Owners', $3)"#,
    )
    .bind(team)
    .bind(project)
    .bind(format!("owners-{}", team.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES (1, $1, $2, $3, true)"#,
    )
    .bind(project)
    .bind(team)
    .bind(user)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission", "isBlockPermission") VALUES (1, $1, $2, 'ProjectOwner', false)"#,
    )
    .bind(project)
    .bind(team)
    .execute(pool)
    .await?;
    let session = store
        .create_session(&user.to_string(), true, None, None)
        .await?
        .id;
    let claims = UserSessionClaims {
        user_id: user.to_string(),
        email,
        name: "Olive Owner".into(),
        timezone: None,
        is_master_admin: false,
        is_global_login: true,
        session_id: session,
        signed_in_at: None,
        last_active_at: None,
    };
    let key = ou_app::keys::token_signing_key(pool, env).await?;
    let token = JsonWebToken::sign_user_login_token(&key, &claims, 3600, None)?;
    Ok(format!("user-token={token}"))
}

/// Who may load the Admin Dashboard's page, read on `pool` with [`signing_key`].
pub fn admin_access(pool: sqlx::PgPool) -> AdminPageAccess {
    AdminPageAccess::new(Arc::new(identity_store(pool)), signing_key())
}

/// The configuration `env` gives.
pub fn config(env: &EnvSource) -> TestResult<AppConfig> {
    Ok(AppConfig::from_env(env, None, None)?)
}

/// What the boot hands the feature sets, on the test's datastores with
/// `extra` set too, and the routes being served.
pub async fn composition(services: &Services, extra: &[(&str, &str)]) -> TestResult<Composition> {
    let env = services.env(extra);
    let datastores = Datastores::connect(&env, Duration::from_secs(5)).await?;
    let database = AppDatabase::new(&env, &datastores)?;
    let gate = StartupGate::new("OneUptime", "the routes");
    gate.open();
    Ok(Composition {
        config: config(&env)?,
        edition: edition::decide(&env, None)?,
        env,
        env_names: Vec::new(),
        files: AppFiles {
            root: std::path::PathBuf::from("/nonexistent"),
        },
        datastores,
        database,
        gate,
        started: Started::default(),
        migrations: None,
    })
}

/// The queue of a server whose jobs run when the test asks for them, and for what the test did: the
/// clock starts none. When a minute ends in the middle of a test, a server starts a hundred jobs,
/// and one of them may do what the test is about to do itself (#22124).
pub async fn queue_without_a_clock(pool: &sqlx::PgPool) -> TestResult {
    workers::ensure_queue(pool).await?;
    // The scheduler names each run it queues by its time, and takes one that is not queued for
    // one that another server has.
    sqlx::raw_sql(
        r#"CREATE FUNCTION "leave_out"() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
             RETURN NULL;
           END $$;
           CREATE TRIGGER "no_clock" BEFORE INSERT ON "ou_jobs" FOR EACH ROW
           WHEN (NEW."idempotency_key" LIKE 'repeat:%') EXECUTE FUNCTION "leave_out"();"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// A Valkey that keeps nothing and lets no one listen.
#[derive(Debug)]
pub struct Deaf;

#[async_trait]
impl CacheBackend for Deaf {
    async fn get(&self, _: &str) -> Result<Option<String>, CacheError> {
        Ok(None)
    }

    async fn set(&self, _: &str, _: String, _: Duration) -> Result<(), CacheError> {
        Ok(())
    }

    async fn delete(&self, _: &str) -> Result<(), CacheError> {
        Ok(())
    }
}

#[async_trait]
impl PubSubBackend for Deaf {
    async fn publish(&self, _: &str, _: String) -> Result<(), CacheError> {
        Ok(())
    }

    async fn subscribe(&self, _: &str) -> Result<tokio::sync::mpsc::Receiver<String>, CacheError> {
        Err(CacheError::Backend("no listening here".into()))
    }
}

/// Turns every log event on via `ou_testkit::trace_everything()` so multi-line
/// `tracing` event fields evaluate as they do in production.
pub fn logged() {
    ou_testkit::trace_everything();
}

/// An Enterprise module that keeps an audit log, as the Enterprise Edition's does: the
/// server's states are to write to it.
#[derive(Debug, Default)]
pub struct AuditLogging {
    pub audit: Arc<RecordingAuditEmitter>,
}

#[async_trait]
impl EnterpriseModule for AuditLogging {
    fn name(&self) -> &str {
        "audit-logging"
    }

    fn version(&self) -> &str {
        "0.0.1"
    }

    fn audit_log_recorder(&self, _: &Datastores) -> Option<Arc<dyn AuditEmitter>> {
        Some(Arc::clone(&self.audit) as Arc<dyn AuditEmitter>)
    }
}

/// Composes the app on `env`, with `files`, after `steps`, retried quickly.
pub async fn compose(env: &EnvSource, files: &Path, steps: Vec<BootStep>) -> TestResult<AppServer> {
    compose_with(env, files, steps, None).await
}

/// The same, with the module an Enterprise build hands it.
pub async fn compose_with(
    env: &EnvSource,
    files: &Path,
    steps: Vec<BootStep>,
    enterprise: Option<Arc<dyn EnterpriseModule>>,
) -> TestResult<AppServer> {
    logged();
    let config = config(env)?;
    // The binary opens the runtime's gate once it listens.
    let runtime = RuntimeState::new("app", "OneUptime", "1.0.0", "abc");
    runtime.gate().open();
    let server = ou_app::compose(ServerInputs {
        config: &config,
        env,
        env_names: Vec::new(),
        runtime,
        files: AppFiles {
            root: files.to_path_buf(),
        },
        boot_steps: steps,
        boot_policy: BootPolicy {
            first_retry: Duration::from_millis(10),
            longest_retry: Duration::from_millis(20),
        },
        datastore_wait: Duration::from_secs(5),
        clickhouse_tables: Default::default(),
        health_interval: Duration::from_millis(50),
        enterprise,
        migrations: None,
    })
    .await?;
    Ok(server)
}

/// An answer: its status, headers and body.
#[derive(Debug)]
pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: String,
}

impl Answer {
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
    }

    pub fn json(&self) -> TestResult<serde_json::Value> {
        Ok(serde_json::from_str(&self.body)?)
    }
}

/// Sends `request` to `router`.
pub async fn send(router: &Router, request: Request<Body>) -> TestResult<Answer> {
    let response = tokio::time::timeout(LIMIT, router.clone().oneshot(request)).await??;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = tokio::time::timeout(LIMIT, response.into_body().collect()).await??;
    Ok(Answer {
        status,
        headers,
        body: String::from_utf8_lossy(&bytes.to_bytes()).to_string(),
    })
}

/// A request without a body.
pub fn request(method: Method, uri: &str, headers: &[(&str, &str)]) -> TestResult<Request<Body>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    Ok(builder.body(Body::empty())?)
}

/// `GET uri` with `headers`.
pub async fn get(router: &Router, uri: &str, headers: &[(&str, &str)]) -> TestResult<Answer> {
    send(router, request(Method::GET, uri, headers)?).await
}

/// `POST uri` with a JSON `body` and `headers`.
pub async fn post_json(
    router: &Router,
    uri: &str,
    body: &serde_json::Value,
    headers: &[(&str, &str)],
) -> TestResult<Answer> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    send(router, builder.body(Body::from(body.to_string()))?).await
}

/// The rows `sql` reads, once there are `expected`.
pub async fn rows_once(
    clickhouse: &ClickHouseClient,
    sql: &str,
    expected: usize,
) -> TestResult<Vec<serde_json::Value>> {
    let started = std::time::Instant::now();
    loop {
        let read = clickhouse
            .execute(&format!("{sql} FORMAT JSONEachRow"))
            .await?;
        let rows = read
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<Vec<serde_json::Value>, _>>()?;
        if rows.len() >= expected {
            return Ok(rows);
        }
        if started.elapsed() > LIMIT {
            return Err(format!("{} rows of {expected}: {rows:?}", rows.len()).into());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Waits until the boot has mounted the routes.
pub async fn mounted(server: &AppServer) -> TestResult<std::sync::Arc<ou_app::FeatureMounts>> {
    server
        .routes
        .mounted_within(LIMIT)
        .await
        .ok_or_else(|| "the boot did not mount the routes in time".into())
}

/// A port on this machine nothing listens on: bound, then let go.
pub fn closed_port() -> TestResult<u16> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    Ok(listener.local_addr()?.port())
}

/// A pool whose database cannot be reached: every query fails at once.
pub fn unreachable_pool() -> TestResult<sqlx::PgPool> {
    let options = sqlx::postgres::PgConnectOptions::new()
        .host("127.0.0.1")
        .port(closed_port()?)
        .username("nobody")
        .database("nothing");
    Ok(sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(2))
        .connect_lazy_with(options))
}

/// Runs `statement` on `pool` with foreign keys not checked, as a restore
/// does: the rows a test needs, without the projects they would belong to.
pub async fn insert_unchecked(pool: &sqlx::PgPool, statement: &str) -> TestResult {
    let mut connection = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *connection)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(statement))
        .execute(&mut *connection)
        .await?;
    sqlx::query("SET session_replication_role = DEFAULT")
        .execute(&mut *connection)
        .await?;
    Ok(())
}

/// Installs a `BEFORE <operation>` trigger on `table` that fails with `errcode`
/// (e.g. `"P0001"`, `"40001"`, `"23505"`) so migration error-handling and retry
/// paths can be tested against real PostgreSQL.
pub async fn refuse_table_op(
    pool: &sqlx::PgPool,
    table: &str,
    operation: &str,
    errcode: &str,
) -> TestResult {
    let fn_name = format!(
        "ou_test_refuse_{}_{}",
        table.to_ascii_lowercase(),
        operation.to_ascii_lowercase()
    );
    let trig_name = format!("trg_{fn_name}");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE OR REPLACE FUNCTION \"{fn_name}\"() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN RAISE EXCEPTION 'refused {operation} on {table}' USING ERRCODE = '{errcode}'; END; $$"
    )))
    .execute(pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP TRIGGER IF EXISTS \"{trig_name}\" ON \"{table}\""
    )))
    .execute(pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TRIGGER \"{trig_name}\" BEFORE {operation} ON \"{table}\" \
         FOR EACH ROW EXECUTE FUNCTION \"{fn_name}\"()"
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// Removes a trigger installed by [`refuse_table_op`].
pub async fn allow_table_op(pool: &sqlx::PgPool, table: &str, operation: &str) -> TestResult {
    let fn_name = format!(
        "ou_test_refuse_{}_{}",
        table.to_ascii_lowercase(),
        operation.to_ascii_lowercase()
    );
    let trig_name = format!("trg_{fn_name}");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP TRIGGER IF EXISTS \"{trig_name}\" ON \"{table}\""
    )))
    .execute(pool)
    .await?;
    Ok(())
}
