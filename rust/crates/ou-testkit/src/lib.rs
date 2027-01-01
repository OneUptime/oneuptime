//! Real-service fixtures for the workspace's integration tests (`ou-testkit`).
//!
//! A test that needs PostgreSQL, ClickHouse or Valkey finds it through
//! `OU_TEST_PG_URL` (a server's admin database, e.g.
//! `postgres://postgres:postgres@127.0.0.1:5432/postgres`),
//! `OU_TEST_CLICKHOUSE_URL` (e.g. `http://default:password@127.0.0.1:8123`) and
//! `OU_TEST_VALKEY_URL` (e.g. `redis://127.0.0.1:6379`). Without its variable the
//! test is skipped, and says so on stderr, unless `OU_TEST_REQUIRE_SERVICES=1`:
//! CI sets it, so a service that is missing there fails the run instead of
//! quietly passing it.
//!
//! MySQL and MariaDB are found through `OU_TEST_MYSQL_URLS` (with the feature `mysql`): the URLs
//! of any number of servers, e.g. `mysql://root:password@127.0.0.1:3306`.
//!
//! Every database a fixture creates has a name of its own and is dropped when
//! the fixture is, so suites run side by side against one server.

mod cancelled_orders;
mod captured_log;
mod dashboard_routes;
mod deliveries;
mod differences;
mod exported_series;
#[cfg(unix)]
mod failing_listener;
mod failure_sentences;
mod fresh_mysql;
mod late_server;
mod login_role;
mod mail_server;
#[cfg(feature = "mysql")]
mod mysql_database;
mod silent_relay;
mod tls_database;
pub mod tool_schemas;
mod transaction_pooler;
mod warnings;

pub use cancelled_orders::CancelledOrders;
pub use captured_log::CapturedLog;
pub use dashboard_routes::DashboardRoutes;
pub use deliveries::Deliveries;
pub use differences::schema_differences;
pub use exported_series::ExportedSeries;
#[cfg(unix)]
pub use failing_listener::FailingListener;
pub use failure_sentences::FailureSentences;
pub use fresh_mysql::{FreshMySql, MySqlLogin};
pub use late_server::LateServer;
pub use login_role::TestPgRole;
pub use mail_server::TestMailServer;
#[cfg(feature = "mysql")]
pub use mysql_database::{TestMySqlDatabase, MYSQL_URLS_VAR};
pub use silent_relay::SilentRelay;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgConnection, PgPool};
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use thiserror::Error;
pub use tls_database::{DatabaseProtocol, TlsDatabase};
pub use transaction_pooler::{PreparedStatements, TransactionPooler};
use url::Url;
use uuid::Uuid;
pub use warnings::ScanWarnings;

/// Where tests find PostgreSQL: a URL of the server's admin database.
pub const PG_URL_VAR: &str = "OU_TEST_PG_URL";
/// Where tests find ClickHouse: its HTTP URL, credentials in the user info.
pub const CLICKHOUSE_URL_VAR: &str = "OU_TEST_CLICKHOUSE_URL";
/// Where tests find Valkey.
pub const VALKEY_URL_VAR: &str = "OU_TEST_VALKEY_URL";
/// `1` (or `true`) makes a missing service fail a test instead of skipping it.
pub const REQUIRE_SERVICES_VAR: &str = "OU_TEST_REQUIRE_SERVICES";

/// Why a fixture could not be set up.
#[derive(Debug, Error)]
pub enum TestkitError {
    /// The service's variable is unset while `OU_TEST_REQUIRE_SERVICES` asks for it.
    #[error("{var} is not set, and {REQUIRE_SERVICES_VAR} asks for every service")]
    MissingService {
        /// The variable that was not set.
        var: &'static str,
    },
    /// A service URL could not be read.
    #[error("{var} is not a usable URL: {reason}")]
    InvalidUrl {
        /// The variable holding the URL.
        var: &'static str,
        /// What is wrong with it.
        reason: String,
    },
    /// PostgreSQL refused a statement or a connection.
    #[error("postgres: {0}")]
    Postgres(#[from] sqlx::Error),
    /// MySQL or MariaDB refused a statement or a connection.
    #[cfg(feature = "mysql")]
    #[error("mysql: {0}")]
    MySql(sqlx::Error),
    /// ClickHouse refused a statement or could not be reached.
    #[error("clickhouse: {0}")]
    ClickHouse(String),
    /// [`until_a_statement_waits`] waited in vain.
    #[error("no statement waits for another transaction")]
    NothingWaits,
}

/// Whether a missing service fails a test (`OU_TEST_REQUIRE_SERVICES`).
pub fn services_required() -> bool {
    requirement_from(std::env::var(REQUIRE_SERVICES_VAR).ok().as_deref())
}

fn requirement_from(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes")
    )
}

/// The fixture in `option`, or the end of the test, passing, when its service
/// is not configured (with `OU_TEST_REQUIRE_SERVICES=1` a missing service has
/// already failed the test by then). For tests returning a `Result`:
///
/// ```ignore
/// let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
/// ```
#[macro_export]
macro_rules! or_skip {
    ($option:expr) => {
        match $option {
            ::std::option::Option::Some(fixture) => fixture,
            ::std::option::Option::None => return ::std::result::Result::Ok(()),
        }
    };
}

/// Turns every log line on for the rest of the test process, written to
/// stderr (which the test harness captures), so what a line's fields compute
/// runs as it does in production. `tracing` hands its events to `log` while
/// no `tracing` subscriber is set (its `log` feature is on in this
/// workspace), and only that path is what coverage counts a multi-line
/// event's fields by. Later calls change nothing. The compiler that makes the
/// script engine is left out: it writes every function many times over, which
/// takes minutes.
pub fn trace_everything() {
    let _ = log::set_logger(&STDERR_LOGGER);
    log::set_max_level(log::LevelFilter::Trace);
}

static STDERR_LOGGER: StderrLogger = StderrLogger;

struct StderrLogger;

/// How the modules of the script engine's compiler begin.
const COMPILER: [&str; 3] = ["cranelift", "regalloc2", "wasmtime"];

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        !COMPILER
            .iter()
            .any(|name| metadata.target().starts_with(name))
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("{} {}: {}", record.level(), record.target(), record.args());
        }
    }

    fn flush(&self) {}
}

/// The URL in `var`: `Ok(None)` when the test should skip, an error when it
/// should fail because CI asked for every service.
pub fn service_url(var: &'static str) -> Result<Option<String>, TestkitError> {
    resolve_service_url(var, std::env::var(var).ok(), services_required())
}

fn resolve_service_url(
    var: &'static str,
    value: Option<String>,
    required: bool,
) -> Result<Option<String>, TestkitError> {
    match value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        Some(url) => Ok(Some(url)),
        None if required => Err(TestkitError::MissingService { var }),
        None => {
            eprintln!("skipped: {var} is not set, so this test has no server to run against");
            Ok(None)
        }
    }
}

/// A name no other fixture uses, for databases and key prefixes.
pub fn unique_name(prefix: &str) -> String {
    format!("{prefix}_{}", Uuid::new_v4().simple())
}

/// Quotes a PostgreSQL identifier.
pub fn quote_pg_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn with_database(admin_url: &str, database: &str) -> Result<String, TestkitError> {
    let mut url = Url::parse(admin_url).map_err(|e| TestkitError::InvalidUrl {
        var: PG_URL_VAR,
        reason: e.to_string(),
    })?;
    url.set_path(&format!("/{database}"));
    Ok(url.to_string())
}

fn create_database_statement(name: &str, template: Option<&str>) -> String {
    match template {
        Some(template) => format!(
            "CREATE DATABASE {} TEMPLATE {} STRATEGY WAL_LOG",
            quote_pg_ident(name),
            quote_pg_ident(template)
        ),
        None => format!("CREATE DATABASE {}", quote_pg_ident(name)),
    }
}

/// A PostgreSQL database of a test's own, dropped with the fixture.
#[derive(Debug)]
pub struct TestPgDatabase {
    name: String,
    url: String,
    admin_url: String,
}

impl TestPgDatabase {
    /// Creates an empty database on `OU_TEST_PG_URL`'s server; `None` to skip.
    pub async fn create_empty() -> Result<Option<Self>, TestkitError> {
        Self::create_if(service_url(PG_URL_VAR)?, None).await
    }

    /// Creates a database copied from `template`; `None` to skip.
    pub async fn create_from_template(template: &str) -> Result<Option<Self>, TestkitError> {
        Self::create_if(service_url(PG_URL_VAR)?, Some(template)).await
    }

    /// Creates a database on the server `admin_url` names, if it names one.
    pub async fn create_if(
        admin_url: Option<String>,
        template: Option<&str>,
    ) -> Result<Option<Self>, TestkitError> {
        match admin_url {
            Some(admin_url) => Self::create_on(&admin_url, template).await.map(Some),
            None => Ok(None),
        }
    }

    /// Creates a database on the server `admin_url` names, empty or copied from
    /// `template`.
    pub async fn create_on(admin_url: &str, template: Option<&str>) -> Result<Self, TestkitError> {
        let name = unique_name("ou_test");
        let statement = create_database_statement(&name, template);
        let url = with_database(admin_url, &name)?;
        execute_admin_with_retry(admin_url, &statement).await?;
        Ok(Self {
            name,
            url,
            admin_url: admin_url.to_string(),
        })
    }

    /// The database's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// A connection URL of the database.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The URL of the server's admin database the fixture was made through.
    pub fn admin_url(&self) -> &str {
        &self.admin_url
    }

    /// A small pool of connections to the database, with `jit` off as on the server's own: a
    /// read with many conditions takes far longer to compile than to run.
    pub async fn connect(&self) -> Result<PgPool, TestkitError> {
        let options: PgConnectOptions = self.url.parse()?;
        Ok(PgPoolOptions::new()
            .max_connections(8)
            // Under parallel CI runs, concurrent 75 MB template clones can trigger
            // ~60 s PostgreSQL checkpoint stalls; give pool acquisition enough
            // headroom to wait them out instead of failing with `PoolTimedOut`.
            .acquire_timeout(Duration::from_secs(90))
            .connect_with(options.options([("jit", "off")]))
            .await?)
    }
}

impl Drop for TestPgDatabase {
    fn drop(&mut self) {
        let admin_url = self.admin_url.clone();
        let statement = format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            quote_pg_ident(&self.name)
        );
        run_detached(move || async move {
            let _ = execute_admin(&admin_url, &statement).await;
        });
    }
}

/// Runs one statement on the admin database over a connection of its own.
pub async fn execute_admin(admin_url: &str, statement: &str) -> Result<(), TestkitError> {
    let mut conn = PgConnection::connect(admin_url).await?;
    // Test admin DDL (CREATE/DROP DATABASE with quoted identifiers) from testkit.
    sqlx::raw_sql(sqlx::AssertSqlSafe(statement))
        .execute(&mut conn)
        .await?;
    conn.close().await?;
    Ok(())
}

/// Returns once a statement on the test's database waits for what another transaction holds, a row
/// that it has changed say: for the tests of two changes at the same moment.
pub async fn until_a_statement_waits(pool: &PgPool) -> Result<(), TestkitError> {
    until_statements_wait(pool, 1).await
}

/// Returns once `count` statements on the test's database wait for what others hold.
pub async fn until_statements_wait(pool: &PgPool, count: i64) -> Result<(), TestkitError> {
    for _ in 0..600 {
        let waiting: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM pg_stat_activity
               WHERE "datname" = current_database() AND "wait_event_type" = 'Lock'"#,
        )
        .fetch_one(pool)
        .await?;
        if waiting >= count {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(TestkitError::NothingWaits)
}

/// `CREATE DATABASE ... TEMPLATE` fails while another session copies the same
/// template; such a statement is tried again for up to a minute.
async fn execute_admin_with_retry(admin_url: &str, statement: &str) -> Result<(), TestkitError> {
    let mut attempt: u32 = 0;
    loop {
        match execute_admin(admin_url, statement).await {
            Err(TestkitError::Postgres(err))
                if attempt < 120 && is_template_busy(&err.to_string()) =>
            {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            other => return other,
        }
    }
}

fn is_template_busy(message: &str) -> bool {
    message.contains("is being accessed by other users")
}

/// Runs the future `make` returns to completion on a runtime of its own, on a
/// thread of its own, and waits for it: a fixture's `Drop` cannot await, and
/// may run inside or outside a Tokio runtime. The future is made on that
/// thread, so it need not be `Send`.
pub fn run_detached<M, F>(make: M)
where
    M: FnOnce() -> F + Send + 'static,
    F: std::future::Future<Output = ()>,
{
    let handle = std::thread::spawn(move || {
        let _ = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map(|runtime| runtime.block_on(make()));
    });
    let _ = handle.join();
}

/// The stack of a server's thread: what Rust gives the threads Tokio answers requests and runs
/// blocking work on. A test's own thread has more (`.cargo/config.toml`).
pub const SERVER_STACK_BYTES: usize = 2 * 1024 * 1024;

/// Runs `work` on a thread with the stack of a server's, and hands back what it answers; a panic in
/// it goes on in the caller.
///
/// For input that nests without end: followed a step of the stack for every level, it overflows
/// here as it would in the server. That ends the whole process, the test's own too, so such a test
/// fails by the signal that ended it.
pub fn on_a_server_thread<W, T>(work: W) -> std::io::Result<T>
where
    W: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let thread = std::thread::Builder::new()
        .stack_size(SERVER_STACK_BYTES)
        .spawn(work)?;
    match thread.join() {
        Ok(answer) => Ok(answer),
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// [`on_a_server_thread`] for the future `make` returns, polled there from its start to its end, as
/// a request's is.
pub fn block_on_a_server_thread<M, F, T>(make: M) -> std::io::Result<T>
where
    M: FnOnce() -> F + Send + 'static,
    F: std::future::Future<Output = T>,
    T: Send + 'static,
{
    on_a_server_thread(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        Ok(runtime.block_on(make()))
    })?
}

/// Many more different ids than a request names.
pub fn very_many_ids() -> Vec<String> {
    (0..300_000)
        .map(|n| format!("00000000-0000-4000-8000-{n:012x}"))
        .collect()
}

/// The ID `id` in every way PostgreSQL takes it: as it is stored, in capitals, without its hyphens,
/// in braces, as a URN, and with spaces around it.
pub fn spellings_of_an_id(id: &str) -> [String; 6] {
    [
        id.to_string(),
        id.to_uppercase(),
        id.replace('-', ""),
        format!("{{{id}}}"),
        format!("urn:uuid:{id}"),
        format!(" {id} "),
    ]
}

/// The most memory this process held at any time until now, in kB: for input of a few bytes that
/// asks for far more than it is. It counts the other tests of the process too, so `cargo nextest`,
/// which gives each test a process, tells it exactly.
///
/// The system adds up what each processor counts only roughly, so its number can be a little
/// smaller than one it gave before. This one never is.
#[cfg(target_os = "linux")]
pub fn most_memory_kb() -> std::io::Result<u64> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let most = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
    let most = most
        .and_then(|most| most.trim().strip_suffix(" kB")?.parse().ok())
        .ok_or_else(|| std::io::Error::other("/proc/self/status has no VmHWM"))?;
    Ok(MOST.fetch_max(most, Ordering::Relaxed).max(most))
}

/// Lets [`most_memory_kb`] begin again with what the process holds now: after work that is done
/// once and takes much, such as making the engine of the scripts ready.
#[cfg(target_os = "linux")]
pub fn forget_most_memory() -> std::io::Result<()> {
    std::fs::write("/proc/self/clear_refs", "5")?;
    MOST.store(0, Ordering::Relaxed);
    Ok(())
}

#[cfg(target_os = "linux")]
static MOST: AtomicU64 = AtomicU64::new(0);

/// A ClickHouse server's address and credentials, read from `OU_TEST_CLICKHOUSE_URL`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickHouseServer {
    /// Base HTTP URL without credentials (e.g. `http://127.0.0.1:8123`).
    pub base_url: String,
    /// User name (`default` when the URL names none).
    pub username: String,
    /// Password (empty when the URL holds none).
    pub password: String,
}

impl ClickHouseServer {
    /// Reads the server from `OU_TEST_CLICKHOUSE_URL`; `None` to skip.
    pub fn from_env() -> Result<Option<Self>, TestkitError> {
        service_url(CLICKHOUSE_URL_VAR)?
            .as_deref()
            .map(Self::parse)
            .transpose()
    }

    /// Reads a server from a URL such as `http://user:password@host:8123`.
    pub fn parse(raw: &str) -> Result<Self, TestkitError> {
        let invalid = |reason: String| TestkitError::InvalidUrl {
            var: CLICKHOUSE_URL_VAR,
            reason,
        };
        let mut url = Url::parse(raw).map_err(|e| invalid(e.to_string()))?;
        let username = match url.username() {
            "" => "default".to_string(),
            name => decode(name),
        };
        let password = url.password().map(decode).unwrap_or_default();
        // Both fail for the same URLs: those without a host.
        url.set_username("")
            .and_then(|()| url.set_password(None))
            .map_err(|()| invalid("the URL cannot hold credentials".to_string()))?;
        Ok(Self {
            base_url: url.as_str().trim_end_matches('/').to_string(),
            username,
            password,
        })
    }

    /// Runs one statement, returning ClickHouse's answer.
    pub async fn execute(&self, statement: &str) -> Result<String, TestkitError> {
        let request = reqwest::Client::new()
            .post(format!("{}/", self.base_url))
            .timeout(Duration::from_secs(120))
            .header("X-ClickHouse-User", &self.username)
            .header("X-ClickHouse-Key", &self.password)
            .body(statement.to_string());
        let response = request.send().await.map_err(clickhouse_error)?;
        let status = response.status();
        let body = response.text().await.map_err(clickhouse_error)?;
        if status.is_success() {
            Ok(body)
        } else {
            Err(TestkitError::ClickHouse(format!("{status}: {body}")))
        }
    }
}

fn clickhouse_error(err: reqwest::Error) -> TestkitError {
    TestkitError::ClickHouse(err.to_string())
}

fn decode(component: &str) -> String {
    url::form_urlencoded::parse(format!("v={component}").as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

/// A ClickHouse database of a test's own, dropped with the fixture. It is not
/// created: what a test applies (such as the baseline) creates it.
#[derive(Debug)]
pub struct TestClickHouseDatabase {
    server: ClickHouseServer,
    database: String,
}

impl TestClickHouseDatabase {
    /// A database name on `OU_TEST_CLICKHOUSE_URL`'s server; `None` to skip.
    pub fn reserve() -> Result<Option<Self>, TestkitError> {
        Ok(ClickHouseServer::from_env()?.map(Self::reserve_on))
    }

    /// A database name of a test's own on `server`.
    pub fn reserve_on(server: ClickHouseServer) -> Self {
        Self {
            server,
            database: unique_name("ou_test"),
        }
    }

    /// The server the database lives on.
    pub fn server(&self) -> &ClickHouseServer {
        &self.server
    }

    /// The database's name.
    pub fn database(&self) -> &str {
        &self.database
    }
}

impl Drop for TestClickHouseDatabase {
    fn drop(&mut self) {
        let server = self.server.clone();
        let statement = format!("DROP DATABASE IF EXISTS `{}` SYNC", self.database);
        run_detached(move || async move {
            let _ = server.execute(&statement).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requirement_reads_one_true_and_yes() {
        assert!(requirement_from(Some("1")));
        assert!(requirement_from(Some(" TRUE ")));
        assert!(requirement_from(Some("yes")));
        assert!(!requirement_from(Some("0")));
        assert!(!requirement_from(Some("")));
        assert!(!requirement_from(None));
    }

    #[test]
    fn a_missing_service_skips_unless_required() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(resolve_service_url(PG_URL_VAR, None, false)?, None);
        assert_eq!(
            resolve_service_url(PG_URL_VAR, Some("   ".to_string()), false)?,
            None
        );
        assert!(matches!(
            resolve_service_url(PG_URL_VAR, None, true),
            Err(TestkitError::MissingService { var: PG_URL_VAR })
        ));
        assert_eq!(
            resolve_service_url(PG_URL_VAR, Some(" postgres://x/y ".to_string()), true)?,
            Some("postgres://x/y".to_string())
        );
        Ok(())
    }

    #[test]
    fn names_are_unique_and_identifiers_quoted() {
        let a = unique_name("ou_test");
        let b = unique_name("ou_test");
        assert_ne!(a, b);
        assert!(a.starts_with("ou_test_"));
        assert_eq!(quote_pg_ident("we\"ird"), "\"we\"\"ird\"");
    }

    #[test]
    fn the_database_is_swapped_into_the_admin_url() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            with_database("postgres://u:p@127.0.0.1:5432/postgres", "ou_test_x")?,
            "postgres://u:p@127.0.0.1:5432/ou_test_x"
        );
        assert!(matches!(
            with_database("not a url", "x"),
            Err(TestkitError::InvalidUrl { .. })
        ));
        Ok(())
    }

    #[test]
    fn clickhouse_urls_carry_their_credentials() -> Result<(), Box<dyn std::error::Error>> {
        let server = ClickHouseServer::parse("http://writer:s%40cret@127.0.0.1:8123/")?;
        assert_eq!(server.base_url, "http://127.0.0.1:8123");
        assert_eq!(server.username, "writer");
        assert_eq!(server.password, "s@cret");

        let anonymous = ClickHouseServer::parse("http://127.0.0.1:8123")?;
        assert_eq!(anonymous.username, "default");
        assert_eq!(anonymous.password, "");

        assert!(matches!(
            ClickHouseServer::parse("::"),
            Err(TestkitError::InvalidUrl { .. })
        ));
        assert!(matches!(
            ClickHouseServer::parse("mailto:someone@example.com"),
            Err(TestkitError::InvalidUrl { .. })
        ));
        Ok(())
    }

    #[test]
    fn template_contention_is_recognised() {
        assert!(is_template_busy(
            "source database \"tpl\" is being accessed by other users"
        ));
        assert!(!is_template_busy("permission denied"));
    }

    #[test]
    fn detached_work_finishes_before_returning() {
        let (tx, rx) = std::sync::mpsc::channel();
        run_detached(move || async move {
            let _ = tx.send(7);
        });
        assert_eq!(rx.try_recv().ok(), Some(7));
    }

    #[tokio::test]
    async fn without_a_server_there_is_nothing_to_create() -> Result<(), TestkitError> {
        assert!(TestPgDatabase::create_if(None, None).await?.is_none());
        assert!(TestPgDatabase::create_if(None, Some("tpl"))
            .await?
            .is_none());
        Ok(())
    }

    #[test]
    fn everything_can_be_traced() {
        trace_everything();
        trace_everything();
        assert!(log::log_enabled!(log::Level::Trace));
        assert!(!log::log_enabled!(target: "cranelift_codegen::isa", log::Level::Trace));
        tracing::trace!(answer = 42, "traced through log");
        log::logger().flush();
    }

    #[test]
    fn a_missing_fixture_ends_the_test() {
        fn skipped(fixture: Option<u8>, seen: &mut Vec<u8>) -> Result<(), String> {
            let value = or_skip!(fixture);
            seen.push(value);
            Ok(())
        }
        let mut seen = Vec::new();
        assert_eq!(skipped(None, &mut seen), Ok(()));
        assert_eq!(skipped(Some(3), &mut seen), Ok(()));
        assert_eq!(seen, [3]);
    }

    #[tokio::test]
    async fn postgres_databases_are_created_and_dropped() -> Result<(), Box<dyn std::error::Error>>
    {
        let db = or_skip!(TestPgDatabase::create_empty().await?);
        let name = db.name().to_string();
        let admin_url = db.admin_url().to_string();
        assert!(db.url().ends_with(&format!("/{name}")));
        let pool = db.connect().await?;
        let one: i32 = sqlx::query_scalar("SELECT 1").fetch_one(&pool).await?;
        assert_eq!(one, 1);
        let jit: String = sqlx::query_scalar("SHOW jit").fetch_one(&pool).await?;
        assert_eq!(jit, "off");
        pool.close().await;

        // A copy of it, as fixtures make from a template.
        let copy = or_skip!(TestPgDatabase::create_from_template(&name).await?);
        let copy_name = copy.name().to_string();
        drop(copy);

        // While a session is connected to the template, a copy waits for it
        // to leave: longer than PostgreSQL itself waits (5 s), so it is tried again.
        let session = PgConnection::connect(db.url()).await?;
        let leave = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(6_000)).await;
            session.close().await
        });
        let waited = TestPgDatabase::create_on(&admin_url, Some(&name)).await?;
        leave.await??;
        drop(waited);
        drop(db);

        let mut admin = PgConnection::connect(&admin_url).await?;
        let left: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_database WHERE datname = $1 OR datname = $2",
        )
        .bind(&name)
        .bind(&copy_name)
        .fetch_one(&mut admin)
        .await?;
        assert_eq!(left, 0);
        admin.close().await?;

        // A statement the server refuses is reported, not retried.
        assert!(matches!(
            execute_admin(&admin_url, "CREATE DATABASE \"\"").await,
            Err(TestkitError::Postgres(_))
        ));
        Ok(())
    }

    #[test]
    fn template_clone_statement_uses_wal_log_strategy() {
        assert_eq!(
            create_database_statement("ou_test_1", Some("ou_tpl_abc")),
            r#"CREATE DATABASE "ou_test_1" TEMPLATE "ou_tpl_abc" STRATEGY WAL_LOG"#
        );
        assert_eq!(
            create_database_statement("ou_test_1", None),
            r#"CREATE DATABASE "ou_test_1""#
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn template_clones_with_wal_log_support_concurrent_clones(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let template = or_skip!(TestPgDatabase::create_empty().await?);
        let admin_url = template.admin_url().to_string();
        let template_name = template.name().to_string();

        let seed_pool = template.connect().await?;
        sqlx::query("CREATE TABLE cloned_check (id integer PRIMARY KEY)")
            .execute(&seed_pool)
            .await?;
        sqlx::query("INSERT INTO cloned_check (id) VALUES (42)")
            .execute(&seed_pool)
            .await?;
        seed_pool.close().await;

        let mut tasks = Vec::new();
        for _ in 0..4 {
            let admin = admin_url.clone();
            let tpl = template_name.clone();
            tasks.push(tokio::spawn(async move {
                let db = TestPgDatabase::create_on(&admin, Some(&tpl)).await?;
                let pool = db.connect().await?;
                let val: i32 = sqlx::query_scalar("SELECT id FROM cloned_check")
                    .fetch_one(&pool)
                    .await?;
                pool.close().await;
                // Return `db` instead of running synchronous `Drop` (`DROP DATABASE`)
                // inside an async task while sibling clone tasks are still connecting.
                Ok::<(i32, TestPgDatabase), TestkitError>((val, db))
            }));
        }
        let mut clones = Vec::with_capacity(tasks.len());
        for task in tasks {
            let (val, db) = task.await??;
            assert_eq!(val, 42);
            clones.push(db);
        }
        drop(clones);
        drop(template);
        Ok(())
    }

    fn find_unconsolidated_test_binaries(
        rust_root: &std::path::Path,
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        // Individual top-level `tests/*.rs` binaries pinned by external CI workflows or scripts.
        let pinned_standalone = [
            ("ou-ingest", "host_collector_install_sends_data.rs"),
            ("ou-tz", "british_columbia.rs"),
        ];

        let mut violations = Vec::new();
        for dir_name in ["crates", "bins"] {
            let group_dir = rust_root.join(dir_name);
            let Ok(entries) = std::fs::read_dir(&group_dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let crate_name = entry.file_name().to_string_lossy().to_string();
                let tests_dir = entry.path().join("tests");
                if !tests_dir.is_dir() {
                    continue;
                }
                let has_consolidated = tests_dir.join("integration").join("main.rs").is_file();
                let mut stray: Vec<String> = Vec::new();
                for item in std::fs::read_dir(&tests_dir)?.flatten() {
                    let path = item.path();
                    if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("rs") {
                        let fname = item.file_name().to_string_lossy().to_string();
                        if pinned_standalone.contains(&(crate_name.as_str(), fname.as_str())) {
                            continue;
                        }
                        stray.push(fname);
                    }
                }
                stray.sort();
                if has_consolidated && !stray.is_empty() {
                    violations.push(format!(
                        "{crate_name} already consolidates tests in tests/integration/main.rs; \
                         move {} into tests/integration/ and declare `mod ...;` in tests/integration/main.rs",
                        stray.join(", ")
                    ));
                } else if !has_consolidated && stray.len() > 3 {
                    violations.push(format!(
                        "{crate_name} has {} top-level tests/*.rs binaries ({}); \
                         consolidate them under tests/integration/main.rs (#15509)",
                        stray.len(),
                        stray.join(", ")
                    ));
                }
            }
        }
        violations.sort();
        Ok(violations)
    }

    /// Holds consolidated crates to one integration test binary (`tests/integration/main.rs`)
    /// so Rust Test's instrumented coverage job does not run out of disk building hundreds of
    /// separately linked test binaries (#15509).
    #[test]
    fn integration_test_binaries_are_consolidated() -> Result<(), Box<dyn std::error::Error>> {
        let rust_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .ok_or("ou-testkit lives under rust/crates/")?;

        let violations = find_unconsolidated_test_binaries(rust_root)?;
        assert!(
            violations.is_empty(),
            "Unconsolidated Rust integration test binaries found (#15509):\n{}",
            violations.join("\n")
        );

        // Verify both violation branches on a synthetic workspace tree.
        let tmp =
            std::env::temp_dir().join(format!("ou_testkit_guard_{}", Uuid::new_v4().simple()));
        let consolidated_tests = tmp.join("crates").join("demo-a").join("tests");
        std::fs::create_dir_all(consolidated_tests.join("integration"))?;
        std::fs::write(consolidated_tests.join("integration").join("main.rs"), "")?;
        std::fs::write(consolidated_tests.join("stray.rs"), "")?;

        let unconsolidated_tests = tmp.join("crates").join("demo-b").join("tests");
        std::fs::create_dir_all(&unconsolidated_tests)?;
        for name in ["a.rs", "b.rs", "c.rs", "d.rs"] {
            std::fs::write(unconsolidated_tests.join(name), "")?;
        }
        let synth = find_unconsolidated_test_binaries(&tmp)?;
        let _ = std::fs::remove_dir_all(&tmp);
        assert_eq!(synth.len(), 2, "{synth:?}");
        assert!(synth[0].contains("demo-a") && synth[0].contains("stray.rs"));
        assert!(synth[1].contains("demo-b") && synth[1].contains("4 top-level"));
        Ok(())
    }

    #[test]
    fn work_on_a_servers_thread_answers_and_its_panic_goes_on() -> std::io::Result<()> {
        let test_thread = std::thread::current().id();
        assert_ne!(
            on_a_server_thread(|| std::thread::current().id())?,
            test_thread
        );
        assert_eq!(block_on_a_server_thread(|| async { 7 })?, 7);

        let panicked = std::panic::catch_unwind(|| {
            on_a_server_thread(|| assert_eq!(1, 2, "what the work says")).is_ok()
        });
        assert!(panicked.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn clickhouse_databases_are_dropped() -> Result<(), Box<dyn std::error::Error>> {
        let db = or_skip!(TestClickHouseDatabase::reserve()?);
        let server = db.server().clone();
        let name = db.database().to_string();
        server.execute(&format!("CREATE DATABASE `{name}`")).await?;
        drop(db);
        let left = server
            .execute(&format!(
                "SELECT count() FROM system.databases WHERE name = '{name}'"
            ))
            .await?;
        assert_eq!(left.trim(), "0");

        let refused = server
            .execute("SELECT * FROM no_such_database.nothing")
            .await;
        assert!(matches!(refused, Err(TestkitError::ClickHouse(_))));

        let unreachable = ClickHouseServer::parse("http://127.0.0.1:1")?;
        assert!(matches!(
            unreachable.execute("SELECT 1").await,
            Err(TestkitError::ClickHouse(_))
        ));
        Ok(())
    }
}
