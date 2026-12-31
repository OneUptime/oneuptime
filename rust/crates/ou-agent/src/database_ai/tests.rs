//! The Database AI agent's executor against the test PostgreSQL and Valkey (what each command
//! sends, what it changes, what it prints), and against scripted connections for MySQL, which CI
//! has no server of, and for the executor's own limits.

mod coverage;

use super::drivers::{
    DatabaseConnectOptions, DatabaseDrivers, MongoConnection, RedisConnection, SqlConnection,
    SqlParam,
};
use super::types::{tokio_sleep, DbError};
use super::value::{Obj, Val};
use super::*;
use crate::resource_ai::evaluate_resource_argv;
use async_trait::async_trait;
use parking_lot::Mutex;
use sqlx::Connection as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// A command as the job loop hands it over: read by the policy, with the tier it gave (or
/// another, to see the executor hold the line).
fn guarded(command: &str, tier: Option<ResourceCommandTier>) -> GuardedCommand {
    let argv: Vec<String> = command.split(' ').map(str::to_string).collect();
    let policy = evaluate_resource_argv(AiResourceType::DatabaseServer, &argv);
    GuardedCommand {
        resource_type: AiResourceType::DatabaseServer,
        program: "db".to_string(),
        args: policy.args.clone(),
        argv: std::iter::once("db".to_string())
            .chain(policy.args.iter().cloned())
            .collect(),
        tier: tier.unwrap_or(policy.tier),
        display_command: policy.display_command.clone(),
        policy,
        timeout_in_ms: 20_000,
    }
}

fn env(pairs: &[(&str, &str)]) -> EnvSource {
    EnvSource::from_pairs(
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string())),
    )
}

fn error_of(outcome: &ResourceCommandExecutionResult) -> &str {
    outcome.error.as_deref().unwrap_or_default()
}

fn fast(executor: DatabaseExecutor) -> DatabaseExecutor {
    executor.with_settle(tokio_sleep(), 200)
}

// ---- Real PostgreSQL ---------------------------------------------------------------------------

/// A login role of the test's own (pg_monitor, pg_signal_backend), dropped with it.
struct TestRole {
    name: String,
    password: String,
    admin_url: String,
}

impl TestRole {
    async fn create(admin_url: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let name = ou_testkit::unique_name("ou_dbai");
        let password = format!("pw-{}", uuid::Uuid::new_v4().simple());
        ou_testkit::execute_admin(
            admin_url,
            &format!(
                "CREATE ROLE {} LOGIN PASSWORD '{password}' IN ROLE pg_monitor, pg_signal_backend",
                ou_testkit::quote_pg_ident(&name)
            ),
        )
        .await?;
        Ok(Self {
            name,
            password,
            admin_url: admin_url.to_string(),
        })
    }
}

impl Drop for TestRole {
    fn drop(&mut self) {
        let admin_url = self.admin_url.clone();
        let name = self.name.clone();
        ou_testkit::run_detached(move || async move {
            let _ = ou_testkit::execute_admin(
                &admin_url,
                &format!(
                    "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = '{name}'"
                ),
            )
            .await;
            let _ = ou_testkit::execute_admin(
                &admin_url,
                &format!("DROP ROLE IF EXISTS {}", ou_testkit::quote_pg_ident(&name)),
            )
            .await;
        });
    }
}

struct Postgres {
    database: ou_testkit::TestPgDatabase,
    role: TestRole,
    host: String,
    port: u16,
}

impl Postgres {
    async fn start() -> Result<Option<Self>, Box<dyn std::error::Error + Send + Sync>> {
        let Some(database) = ou_testkit::TestPgDatabase::create_empty().await? else {
            return Ok(None);
        };
        let url = url::Url::parse(database.admin_url())?;
        let host = url.host_str().unwrap_or("127.0.0.1").to_string();
        let port = url.port().unwrap_or(5432);
        let role = TestRole::create(database.admin_url()).await?;
        Ok(Some(Self {
            database,
            role,
            host,
            port,
        }))
    }

    /// The agent's environment: the collector's settings, the agent's own login.
    fn env(&self) -> EnvSource {
        env(&[
            ("DATABASE_SYSTEM", "postgresql"),
            ("DATABASE_ENDPOINT", &format!("{}:{}", self.host, self.port)),
            ("DATABASE_USERNAME", "collector"),
            ("DATABASE_PASSWORD", "collector-password"),
            ("ONEUPTIME_AI_DATABASE_USERNAME", &self.role.name),
            ("ONEUPTIME_AI_DATABASE_PASSWORD", &self.role.password),
            ("ONEUPTIME_AI_DATABASE_NAME", self.database.name()),
        ])
    }

    /// Another client's session, as the test's role, named `application`.
    async fn session(
        &self,
        application: &str,
    ) -> Result<(sqlx::PgConnection, i32), Box<dyn std::error::Error + Send + Sync>> {
        let options = sqlx::postgres::PgConnectOptions::new()
            .host(&self.host)
            .port(self.port)
            .username(&self.role.name)
            .password(&self.role.password)
            .database(self.database.name())
            .application_name(application);
        let mut connection = sqlx::PgConnection::connect_with(&options).await?;
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut connection)
            .await?;
        Ok((connection, pid))
    }

    async fn state_of(
        &self,
        pid: i32,
    ) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
        let mut admin = sqlx::PgConnection::connect(self.database.admin_url()).await?;
        let state: Option<Option<String>> =
            sqlx::query_scalar("SELECT state FROM pg_stat_activity WHERE pid = $1")
                .bind(pid)
                .fetch_optional(&mut admin)
                .await?;
        let _ = admin.close().await;
        Ok(state.flatten())
    }

    async fn wait_for_state(
        &self,
        pid: i32,
        wanted: &str,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        for _ in 0..200 {
            if self.state_of(pid).await?.as_deref() == Some(wanted) {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err(format!("session {pid} never became {wanted}").into())
    }
}

#[tokio::test]
async fn postgresql_reads_run_the_catalogs_statements_and_print_what_the_server_has() -> TestResult
{
    let Some(pg) = Postgres::start().await? else {
        return Ok(());
    };
    let setup = pg.database.connect().await?;
    sqlx::raw_sql(
        "CREATE TABLE orders (id SERIAL PRIMARY KEY, card TEXT); INSERT INTO orders (card) SELECT 'x' FROM generate_series(1, 50)",
    )
    .execute(&setup)
    .await?;
    setup.close().await;
    // Another client, running a statement with a customer's card number in it.
    let (mut busy, busy_pid) = pg.session("ou-test-busy").await?;
    let sleeper = tokio::spawn(async move {
        let _ = sqlx::query("SELECT pg_sleep(20), '4111111111111111' AS card")
            .execute(&mut busy)
            .await;
    });
    pg.wait_for_state(busy_pid, "active").await?;
    let env = pg.env();
    let executor = DatabaseExecutor::new();
    let run = |command: String| {
        let executor = &executor;
        let env = &env;
        async move { executor.execute(env, &guarded(&command, None)).await }
    };

    let ping = run("db ping".to_string()).await;
    assert!(ping.success, "{ping:?}");
    assert_eq!(ping.exit_code, 0);
    assert_eq!(
        ping.stdout,
        format!(
            "status:   ok (PostgreSQL answered SELECT 1)\nuser:     {}\ndatabase: {}",
            pg.role.name,
            pg.database.name()
        )
    );

    let sessions = run(format!("db sessions --user {}", pg.role.name)).await;
    assert!(sessions.success, "{sessions:?}");
    let busy_line = sessions
        .stdout
        .lines()
        .find(|line| line.starts_with(&busy_pid.to_string()))
        .ok_or_else(|| format!("the busy session is not listed: {}", sessions.stdout))?;
    assert!(
        busy_line.contains("ou-test-busy") && busy_line.contains("active"),
        "{busy_line}"
    );
    // Its statement is printed as its shape: the card number never leaves the agent.
    assert!(
        busy_line.ends_with("SELECT pg_sleep(?), '?' AS card"),
        "{busy_line}"
    );
    assert!(
        !sessions.stdout.contains("4111111111111111"),
        "{}",
        sessions.stdout
    );
    // The agent's own session is never listed.
    assert!(
        !sessions.stdout.contains(DATABASE_AI_AGENT_APPLICATION_NAME),
        "{}",
        sessions.stdout
    );
    assert!(sessions.stdout.starts_with("PID"), "{}", sessions.stdout);

    let long = run("db long-queries --min-seconds 0".to_string()).await;
    assert!(
        long.success && long.stdout.contains("ou-test-busy"),
        "{long:?}"
    );
    let limited = run(format!("db sessions --user {} --limit 1", pg.role.name)).await;
    assert!(limited.success, "{limited:?}");

    let tables = run(format!("db table-sizes --database {}", pg.database.name())).await;
    assert!(tables.success, "{tables:?}");
    assert!(
        tables.stdout.starts_with(&format!(
            "Largest tables in database {}:\nSCHEMA",
            pg.database.name()
        )),
        "{}",
        tables.stdout
    );
    assert!(
        tables
            .stdout
            .lines()
            .any(|line| line.starts_with("public") && line.contains("orders")),
        "{}",
        tables.stdout
    );

    let setting = run("db settings work_mem".to_string()).await;
    assert!(setting.success, "{setting:?}");
    assert!(
        setting
            .stdout
            .starts_with("name:            work_mem\nsetting:"),
        "{}",
        setting.stdout
    );
    let missing = run("db settings no_such_setting".to_string()).await;
    assert!(!missing.success && missing.exit_code == 1, "{missing:?}");
    assert_eq!(
        error_of(&missing),
        "PostgreSQL has no setting named \"no_such_setting\" (SHOW ALL lists them; db settings with no name prints every one)."
    );
    let every = run("db settings".to_string()).await;
    assert!(every.success, "{every:?}");
    assert!(
        !every.stdout.contains("password_encryption"),
        "credential settings are never shown"
    );
    assert!(every
        .stdout
        .contains("credential setting(s) are not shown."));

    for command in [
        "db version",
        "db connections",
        "db database-sizes",
        "db locks",
        "db blocking",
        "db replication",
        "db top-statements",
        "db current-ops",
    ] {
        let outcome = run(command.to_string()).await;
        assert!(outcome.success, "{command}: {outcome:?}");
        assert!(!outcome.stdout.is_empty(), "{command}");
    }
    let replication = run("db replication".to_string()).await;
    assert!(
        replication
            .stdout
            .starts_with("role: primary (not in recovery)"),
        "{}",
        replication.stdout
    );

    // Nothing a read ran changed anything: the busy session still runs, the table is whole.
    assert_eq!(pg.state_of(busy_pid).await?.as_deref(), Some("active"));
    sleeper.abort();
    Ok(())
}

#[tokio::test]
async fn postgresql_session_changes_signal_only_the_client_session_they_name() -> TestResult {
    let Some(pg) = Postgres::start().await? else {
        return Ok(());
    };
    let env = pg.env();
    let executor = fast(DatabaseExecutor::new());
    let write = |command: String| {
        let executor = &executor;
        let env = &env;
        async move { executor.execute(env, &guarded(&command, None)).await }
    };

    // A running statement is cancelled; its session stays.
    let (mut busy, busy_pid) = pg.session("ou-test-busy").await?;
    let sleeper = tokio::spawn(async move {
        let result = sqlx::query("SELECT pg_sleep(20)").execute(&mut busy).await;
        (result.err().map(|err| sql_code(&err)), busy)
    });
    pg.wait_for_state(busy_pid, "active").await?;
    // As a read it never runs, whatever the job said.
    let as_read = executor
        .execute(
            &env,
            &guarded(
                &format!("db cancel-query {busy_pid}"),
                Some(ResourceCommandTier::Read),
            ),
        )
        .await;
    assert_eq!(as_read.exit_code, -1);
    assert!(
        error_of(&as_read).starts_with(&format!("Refused by the Database AI agent: its command policy reads \"db cancel-query {busy_pid}\" as Read, but db cancel-query is SafeWrite in its catalog")),
        "{as_read:?}"
    );
    assert_eq!(pg.state_of(busy_pid).await?.as_deref(), Some("active"));
    let cancelled = write(format!("db cancel-query {busy_pid}")).await;
    assert!(cancelled.success, "{cancelled:?}");
    assert!(cancelled.stdout.starts_with(&format!(
        "Cancelled the running statement of session {busy_pid} (pg_cancel_backend). The session stays connected.\n\nThe session, before:\npid:"
    )), "{}", cancelled.stdout);
    let (code, mut busy) = sleeper.await?;
    assert_eq!(
        code.as_deref(),
        Some("57014"),
        "the statement was cancelled"
    );
    let still: i32 = sqlx::query_scalar("SELECT 1").fetch_one(&mut busy).await?;
    assert_eq!(still, 1, "the session stays connected");

    // An idle session has nothing to cancel: nothing is sent.
    let idle = write(format!("db cancel-query {busy_pid}")).await;
    assert_eq!(idle.exit_code, -1, "{idle:?}");
    assert_eq!(
        error_of(&idle),
        format!("Session {busy_pid} is idle: there is no running statement to cancel, so nothing was changed.")
    );

    // Terminated, its client is disconnected.
    let terminated = write(format!("db terminate-session {busy_pid}")).await;
    assert!(terminated.success, "{terminated:?}");
    assert!(terminated.stdout.starts_with(&format!(
        "Terminated session {busy_pid} (pg_terminate_backend)"
    )));
    assert!(
        sqlx::query("SELECT 1").execute(&mut busy).await.is_err(),
        "the terminated session is gone"
    );

    // Never another connection of the agent, never a server process, never what is not there.
    let (_agent, agent_pid) = pg.session(DATABASE_AI_AGENT_APPLICATION_NAME).await?;
    let refused = write(format!("db terminate-session {agent_pid}")).await;
    assert_eq!(refused.exit_code, -1);
    assert_eq!(
        error_of(&refused),
        format!("Refused by the Database AI agent: pid {agent_pid} is another connection of the Database AI agent (oneuptime-database-ai-agent); it never signals its own sessions.")
    );
    assert_eq!(pg.state_of(agent_pid).await?.as_deref(), Some("idle"));
    let mut admin = sqlx::PgConnection::connect(pg.database.admin_url()).await?;
    let checkpointer: i32 = sqlx::query_scalar(
        "SELECT pid FROM pg_stat_activity WHERE backend_type = 'checkpointer' LIMIT 1",
    )
    .fetch_one(&mut admin)
    .await?;
    let _ = admin.close().await;
    let server_process = write(format!("db terminate-session {checkpointer}")).await;
    assert_eq!(
        error_of(&server_process),
        format!("Refused by the Database AI agent: pid {checkpointer} is a PostgreSQL checkpointer process, not a client session; db terminate-session only disconnects client sessions.")
    );
    let gone = write("db terminate-session 2147483000".to_string()).await;
    assert_eq!(
        error_of(&gone),
        "PostgreSQL has no session with pid 2147483000 (it may have ended already). Run db sessions to see the current ones; nothing was changed."
    );
    Ok(())
}

fn sql_code(err: &sqlx::Error) -> String {
    match err {
        sqlx::Error::Database(database) => {
            database.code().map(|c| c.into_owned()).unwrap_or_default()
        }
        other => other.to_string(),
    }
}

#[tokio::test]
async fn a_postgresql_failure_says_what_to_change_and_never_the_password() -> TestResult {
    let Some(pg) = Postgres::start().await? else {
        return Ok(());
    };
    let wrong = env(&[
        ("DATABASE_SYSTEM", "postgres"),
        ("DATABASE_ENDPOINT", &format!("{}:{}", pg.host, pg.port)),
        ("ONEUPTIME_AI_DATABASE_USERNAME", &pg.role.name),
        ("ONEUPTIME_AI_DATABASE_PASSWORD", "not-the-password"),
    ]);
    let outcome = DatabaseExecutor::new()
        .execute(&wrong, &guarded("db ping", None))
        .await;
    assert_eq!(
        outcome.exit_code, -1,
        "a failed connect never ran: {outcome:?}"
    );
    assert!(outcome.stdout.is_empty() && outcome.stderr.is_empty());
    let said = error_of(&outcome);
    assert!(
        said.starts_with(&format!("Could not connect to the PostgreSQL server at {}:{}, so \"db ping\" did not run: PostgreSQL refused the login \"{}\" (", pg.host, pg.port, pg.role.name)),
        "{said}"
    );
    assert!(said.ends_with("Check ONEUPTIME_AI_DATABASE_USERNAME/ONEUPTIME_AI_DATABASE_PASSWORD, and that pg_hba.conf lets this user connect from the agent's address."), "{said}");
    assert!(!said.contains("not-the-password"));

    // Nothing listens: no exit code, the address to check.
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = closed.local_addr()?.port();
    drop(closed);
    let nowhere = env(&[
        ("DATABASE_SYSTEM", "postgresql"),
        ("DATABASE_ENDPOINT", &format!("127.0.0.1:{port}")),
        ("DATABASE_USERNAME", "monitor"),
    ]);
    let refused = DatabaseExecutor::new()
        .execute(&nowhere, &guarded("db ping", None))
        .await;
    assert_eq!(
        error_of(&refused),
        format!("Could not connect to the PostgreSQL server at 127.0.0.1:{port}, so \"db ping\" did not run: nothing accepts connections at 127.0.0.1:{port} (DATABASE_ENDPOINT). Check the address, that the server is up, and that it listens on an address the agent's container can reach. Inside the agent's container 127.0.0.1 is the container itself: use host.docker.internal:{port}, or run the agent with network_mode: host like the collector.")
    );

    // The posture: the server's version when it answers, why not when it does not.
    let probe = DatabaseExecutor::new().probe_posture(&pg.env()).await;
    assert!(probe.reachable, "{probe:?}");
    assert!(
        probe
            .tool_version
            .as_deref()
            .is_some_and(|v| v.starts_with("PostgreSQL ")),
        "{probe:?}"
    );
    let detail = |name: &str| {
        probe
            .details
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, v)| v.clone())
    };
    assert_eq!(
        detail("databaseEngine"),
        Some(Val::Str("postgresql".into()))
    );
    assert_eq!(detail("agentLogin"), Some(Val::Bool(true)));
    assert_eq!(detail("inRecovery"), Some(Val::Bool(false)));
    assert_eq!(
        detail("databaseSystem"),
        Some(Val::Str("postgresql".into()))
    );
    let unreachable = DatabaseExecutor::new().probe_posture(&nowhere).await;
    assert!(!unreachable.reachable);
    assert!(unreachable
        .reach_error
        .as_deref()
        .is_some_and(|reason| reason.starts_with(&format!("Could not connect to the PostgreSQL server at 127.0.0.1:{port}: nothing accepts connections"))));
    Ok(())
}

// ---- Real Valkey ------------------------------------------------------------------------------------

fn valkey_endpoint() -> Result<Option<(String, u16)>, Box<dyn std::error::Error + Send + Sync>> {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(None);
    };
    let url = url::Url::parse(&url)?;
    Ok(Some((
        url.host_str().unwrap_or("127.0.0.1").to_string(),
        url.port().unwrap_or(6379),
    )))
}

/// Another client of the Valkey, named `name`: its connection and id.
async fn valkey_client(
    host: &str,
    port: u16,
    name: &str,
) -> Result<(tokio::net::TcpStream, u64), Box<dyn std::error::Error + Send + Sync>> {
    let mut stream = tokio::net::TcpStream::connect((host, port)).await?;
    stream
        .write_all(&super::resp::encode_command(&["CLIENT", "SETNAME", name]))
        .await?;
    stream
        .write_all(&super::resp::encode_command(&["CLIENT", "ID"]))
        .await?;
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 256];
    loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Err("Valkey closed the connection".into());
        }
        buffer.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&buffer).to_string();
        if let Some(id) = text
            .strip_prefix("+OK\r\n:")
            .and_then(|rest| rest.strip_suffix("\r\n"))
        {
            return Ok((stream, id.parse()?));
        }
    }
}

#[tokio::test]
async fn valkey_reads_and_its_one_change_reach_only_what_they_name() -> TestResult {
    let Some((host, port)) = valkey_endpoint()? else {
        return Ok(());
    };
    let env = env(&[
        ("DATABASE_SYSTEM", "valkey"),
        ("DATABASE_ENDPOINT", &format!("{host}:{port}")),
    ]);
    let executor = fast(DatabaseExecutor::new());
    let run = |command: String| {
        let executor = &executor;
        let env = &env;
        async move { executor.execute(env, &guarded(&command, None)).await }
    };
    let ping = run("db ping".to_string()).await;
    assert!(ping.success, "{ping:?}");
    assert_eq!(ping.stdout, "status: ok (Valkey answered PING with PONG)");
    for command in [
        "db version",
        "db info server",
        "db memory",
        "db keyspace",
        "db connections",
        "db replication",
        "db slowlog --limit 5",
        "db settings maxmemory-policy",
    ] {
        let outcome = run(command.to_string()).await;
        assert!(outcome.success, "{command}: {outcome:?}");
        assert!(!outcome.stdout.is_empty(), "{command}");
    }
    let every = run("db settings".to_string()).await;
    assert!(every.success, "{every:?}");
    assert!(!every.stdout.contains("requirepass") && !every.stdout.contains("masterauth"));
    assert!(every
        .stdout
        .contains("credential parameter(s) are not shown."));

    // Another client: listed, then disconnected - it alone.
    let name = format!("ou-test-victim-{}", uuid::Uuid::new_v4().simple());
    let (mut victim, victim_id) = valkey_client(&host, port, &name).await?;
    let (_agent, agent_id) = valkey_client(&host, port, DATABASE_AI_AGENT_APPLICATION_NAME).await?;
    let sessions = run("db sessions --limit 200".to_string()).await;
    assert!(sessions.stdout.contains(&name), "{}", sessions.stdout);
    let refused = run(format!("db terminate-session {agent_id}")).await;
    assert_eq!(
        error_of(&refused),
        format!("Refused by the Database AI agent: client {agent_id} is another connection of the Database AI agent (oneuptime-database-ai-agent); it never kills its own connections.")
    );
    let killed = run(format!("db terminate-session {victim_id}")).await;
    assert!(killed.success, "{killed:?}");
    assert!(killed.stdout.starts_with(&format!(
        "Disconnected client {victim_id} (CLIENT KILL ID). A client that reconnects gets a new id.\n\nThe client, before:\nid:"
    )), "{}", killed.stdout);
    assert!(
        killed
            .stdout
            .ends_with(&format!("Client {victim_id} is gone.")),
        "{}",
        killed.stdout
    );
    let mut rest = [0u8; 16];
    assert_eq!(
        victim.read(&mut rest).await?,
        0,
        "the victim's connection was closed"
    );
    let gone = run(format!("db terminate-session {victim_id}")).await;
    assert_eq!(
        error_of(&gone),
        format!("Valkey has no client with id {victim_id} (it may have disconnected already). Run db sessions to see the current ones; nothing was changed.")
    );
    // A database is a number on Redis: refused before anything connects.
    let named = run("db sessions --database app".to_string()).await;
    assert_eq!(
        error_of(&named),
        "Refused by the Database AI agent: on Redis --database is a database number (0, 1, ...), not \"app\"."
    );
    let probe = DatabaseExecutor::new().probe_posture(&env).await;
    assert!(probe.reachable, "{probe:?}");
    assert!(
        probe
            .tool_version
            .as_deref()
            .is_some_and(|v| v.starts_with("Valkey ")),
        "{probe:?}"
    );
    Ok(())
}

// ---- Scripted connections ---------------------------------------------------------------------------

type Reply = Box<dyn Fn(&str, &[SqlParam]) -> Result<Vec<Obj>, DbError> + Send + Sync>;
/// Every statement a scripted connection was sent, with its values.
type Sent = Arc<Mutex<Vec<(String, Vec<SqlParam>)>>>;

/// A connection that records each statement and answers from a script.
struct ScriptedSql {
    sent: Sent,
    reply: Arc<Reply>,
    hang: bool,
}

#[async_trait]
impl SqlConnection for ScriptedSql {
    async fn query(&mut self, sql: &str, params: &[SqlParam]) -> Result<Vec<Obj>, DbError> {
        self.sent.lock().push((sql.to_string(), params.to_vec()));
        if self.hang && !sql.starts_with("SELECT VERSION()") && !sql.starts_with("SET ") {
            std::future::pending::<()>().await;
        }
        (self.reply)(sql, params)
    }

    async fn close(self: Box<Self>) {}
}

struct ScriptedDrivers {
    sent: Sent,
    reply: Arc<Reply>,
    connect_error: Option<DbError>,
    hang: bool,
}

impl ScriptedDrivers {
    fn new(reply: Reply) -> Self {
        Self {
            sent: Arc::new(Mutex::new(Vec::new())),
            reply: Arc::new(reply),
            connect_error: None,
            hang: false,
        }
    }

    fn sql(&self) -> Result<Box<dyn SqlConnection>, DbError> {
        if let Some(err) = &self.connect_error {
            return Err(err.clone());
        }
        Ok(Box::new(ScriptedSql {
            sent: Arc::clone(&self.sent),
            reply: Arc::clone(&self.reply),
            hang: self.hang,
        }))
    }

    fn sent(&self) -> Vec<(String, Vec<SqlParam>)> {
        self.sent.lock().clone()
    }
}

#[async_trait]
impl DatabaseDrivers for ScriptedDrivers {
    async fn connect_postgres(
        &self,
        _: &DatabaseConnectOptions,
    ) -> Result<Box<dyn SqlConnection>, DbError> {
        self.sql()
    }
    async fn connect_mysql(
        &self,
        _: &DatabaseConnectOptions,
    ) -> Result<Box<dyn SqlConnection>, DbError> {
        self.sql()
    }
    async fn connect_redis(
        &self,
        _: &DatabaseConnectOptions,
    ) -> Result<Box<dyn RedisConnection>, DbError> {
        Err(DbError::message("no Redis here"))
    }
    async fn connect_mongo(
        &self,
        _: &DatabaseConnectOptions,
    ) -> Result<Box<dyn MongoConnection>, DbError> {
        Err(DbError::message("no MongoDB here"))
    }
}

fn row(pairs: &[(&str, Val)]) -> Obj {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

const MYSQL_ENV: &[(&str, &str)] = &[
    ("DATABASE_SYSTEM", "mysql"),
    ("DATABASE_ENDPOINT", "mysql.internal:3306"),
    ("DATABASE_USERNAME", "oneuptime_monitor"),
    ("DATABASE_PASSWORD", "Sup3r-Secret-Pw"),
];

/// A MySQL 8.0.36 with one busy and one idle session (the agent's own is 7).
fn mysql_server(sql: &str, params: &[SqlParam]) -> Result<Vec<Obj>, DbError> {
    let session = |id: &str, command: &str, info: Val| {
        row(&[
            ("id", Val::Str(id.into())),
            ("user_name", "app".into()),
            ("host", "10.0.0.9:51234".into()),
            ("database_name", "shop".into()),
            ("seconds", Val::Num(42.0)),
            ("command", command.into()),
            ("state", "executing".into()),
            ("query", info),
        ])
    };
    Ok(
        if sql.starts_with("SELECT VERSION() AS version, @@version_comment AS version_comment") {
            vec![row(&[
                ("version", "8.0.36".into()),
                ("version_comment", "MySQL Community Server - GPL".into()),
            ])]
        } else if sql.starts_with("SELECT CONNECTION_ID()") {
            vec![row(&[("id", Val::Str("7".into()))])]
        } else if sql.contains("WHERE ID = ?") {
            match params.first() {
                Some(SqlParam::Int(4242)) => vec![session(
                    "4242",
                    "Query",
                    "UPDATE cards SET number = '4111111111111111' WHERE id = 9".into(),
                )],
                Some(SqlParam::Int(5)) => vec![session("5", "Sleep", Val::Null)],
                Some(SqlParam::Int(1)) => vec![row(&[
                    ("id", Val::Str("1".into())),
                    ("user_name", "system user".into()),
                    ("command", "Daemon".into()),
                ])],
                _ => Vec::new(),
            }
        } else if sql.contains("FROM information_schema.PROCESSLIST") {
            vec![session(
                "4242",
                "Query",
                "SELECT * FROM cards WHERE number = '4111111111111111'".into(),
            )]
        } else if sql.starts_with("SHOW GLOBAL VARIABLES") {
            vec![
                row(&[
                    ("Variable_name", "max_connections".into()),
                    ("Value", "151".into()),
                ]),
                row(&[
                    ("Variable_name", "replication_password".into()),
                    ("Value", "hunter2".into()),
                ]),
            ]
        } else if sql.starts_with("SHOW ENGINE INNODB STATUS") {
            vec![row(&[(
            "Status",
            "------------\nTRANSACTIONS\n------------\n---TRANSACTION 1234, ACTIVE 3 sec\nMySQL thread id 4242, OS thread handle 1, query id 9 10.0.0.9 app updating\nUPDATE cards\n  SET number = '4111111111111111'\nTrx read view will not see trx with id >= 1235\n".into(),
        )])]
        } else {
            Vec::new()
        },
    )
}

#[tokio::test]
async fn mysql_reads_run_in_a_read_only_session_with_the_catalogs_own_statements() -> TestResult {
    let drivers = Arc::new(ScriptedDrivers::new(Box::new(mysql_server)));
    let executor = DatabaseExecutor::with_drivers(Arc::clone(&drivers) as Arc<dyn DatabaseDrivers>);
    let env = env(MYSQL_ENV);
    let outcome = executor
        .execute(
            &env,
            &guarded("db sessions --state active --user app --limit 10", None),
        )
        .await;
    assert!(outcome.success, "{outcome:?}");
    let sent = drivers.sent();
    let statements: Vec<&str> = sent.iter().map(|(sql, _)| sql.as_str()).collect();
    assert_eq!(statements[..6], [
        "SELECT VERSION() AS version, @@version_comment AS version_comment",
        "SET SESSION TRANSACTION READ ONLY",
        "SET SESSION max_execution_time = ?",
        "SET SESSION lock_wait_timeout = ?",
        "SET SESSION innodb_lock_wait_timeout = ?",
        "SELECT ID AS id, USER AS user_name, HOST AS host, DB AS database_name, TIME AS seconds, COMMAND AS command, STATE AS state, INFO AS query\nFROM information_schema.PROCESSLIST\nWHERE ID <> CONNECTION_ID() AND (? IS NULL OR USER = ?) AND (? IS NULL OR DB = ?)\n  AND COMMAND <> 'Sleep'\nORDER BY TIME DESC, ID\nLIMIT ?",
    ]);
    assert_eq!(sent.len(), 6, "nothing else was sent");
    // The statement's limit ends before the job's budget, the lock wait is short.
    assert!(
        matches!(sent[2].1.as_slice(), [SqlParam::Int(ms)] if (15_000..=19_000).contains(ms)),
        "{:?}",
        sent[2]
    );
    assert_eq!(sent[3].1, [SqlParam::Int(5)]);
    assert_eq!(
        sent[5].1,
        [
            SqlParam::Text(Some("app".into())),
            SqlParam::Text(Some("app".into())),
            SqlParam::Text(None),
            SqlParam::Text(None),
            SqlParam::Int(11),
        ]
    );
    assert!(super::drivers::is_preparable_mysql_statement(&sent[5].0));
    assert_eq!(
        sent[5].0.lines().nth(2),
        Some("WHERE ID <> CONNECTION_ID() AND (? IS NULL OR USER = ?) AND (? IS NULL OR DB = ?)")
    );
    assert_eq!(
        outcome.stdout,
        "ID     USER   HOST             DB     TIME_S   COMMAND   STATE       QUERY\n4242   app    10.0.0.9:51234   shop   42       Query     executing   SELECT * FROM cards WHERE number = '?'"
    );

    // InnoDB's report: each statement normalized, the card number masked.
    let status = executor
        .execute(&env, &guarded("db innodb-status", None))
        .await;
    assert!(status.success, "{status:?}");
    assert!(
        !status.stdout.contains("4111111111111111"),
        "{}",
        status.stdout
    );
    assert!(
        status
            .stdout
            .contains("MySQL thread id 4242, OS thread handle 1"),
        "{}",
        status.stdout
    );
    assert!(
        status
            .stdout
            .contains("Trx read view will not see trx with id >= 1235"),
        "{}",
        status.stdout
    );

    // Credential variables are never shown.
    let settings = executor.execute(&env, &guarded("db settings", None)).await;
    assert!(settings.success, "{settings:?}");
    assert!(
        !settings.stdout.contains("hunter2") && !settings.stdout.contains("replication_password")
    );
    assert!(
        settings
            .stdout
            .ends_with("1 credential variable(s) are not shown."),
        "{}",
        settings.stdout
    );
    Ok(())
}

#[tokio::test]
async fn mysql_kills_only_a_client_session_that_runs_something() -> TestResult {
    let drivers = Arc::new(ScriptedDrivers::new(Box::new(mysql_server)));
    let executor = fast(DatabaseExecutor::with_drivers(
        Arc::clone(&drivers) as Arc<dyn DatabaseDrivers>
    ));
    let env = env(MYSQL_ENV);
    let kills = |drivers: &ScriptedDrivers| {
        drivers
            .sent()
            .into_iter()
            .filter(|(sql, _)| sql.starts_with("KILL"))
            .filter_map(|(sql, params)| {
                super::drivers::build_unpreparable_mysql_sql(&sql, &params).ok()
            })
            .collect::<Vec<_>>()
    };
    for (command, said) in [
        ("db cancel-query 7", "Refused by the Database AI agent: connection 7 is the agent's own (session:7); it never kills itself."),
        ("db cancel-query 5", "Connection 5 is idle (Sleep): there is no running statement to cancel, so nothing was changed. An idle transaction ends only with its connection: db terminate-session 5."),
        ("db terminate-session 1", "Refused by the Database AI agent: connection 1 is a server thread (system user, Daemon), not a client session: db terminate-session never kills replication, event-scheduler or other server threads."),
        ("db terminate-session 99", "There is no connection 99 in the processlist (it may have ended already, or this login lacks the PROCESS privilege to see it). Run db sessions to see the current ones; nothing was changed."),
    ] {
        let outcome = executor.execute(&env, &guarded(command, None)).await;
        assert_eq!(outcome.exit_code, -1, "{command}: {outcome:?}");
        assert_eq!(error_of(&outcome), said, "{command}");
    }
    assert!(kills(&drivers).is_empty(), "no KILL was sent");
    // A write's session is not read-only, and is limited all the same.
    assert!(!drivers
        .sent()
        .iter()
        .any(|(sql, _)| sql == "SET SESSION TRANSACTION READ ONLY"));
    let cancelled = executor
        .execute(&env, &guarded("db cancel-query 4242", None))
        .await;
    assert!(cancelled.success, "{cancelled:?}");
    assert_eq!(kills(&drivers), ["KILL QUERY 4242"]);
    assert!(cancelled.stdout.starts_with("Cancelled the running statement of connection 4242 (KILL QUERY). The connection stays open.\n\nThe connection, before:\nid:"), "{}", cancelled.stdout);
    assert!(
        cancelled
            .stdout
            .contains("query:   UPDATE cards SET number = '?' WHERE id = ?"),
        "{}",
        cancelled.stdout
    );
    assert!(
        cancelled
            .stdout
            .ends_with("Connection 4242 is now Query (executing)."),
        "{}",
        cancelled.stdout
    );
    let terminated = executor
        .execute(&env, &guarded("db terminate-session 4242", None))
        .await;
    assert!(terminated.success, "{terminated:?}");
    assert_eq!(kills(&drivers), ["KILL QUERY 4242", "KILL CONNECTION 4242"]);
    Ok(())
}

#[tokio::test]
async fn a_mariadb_session_is_limited_in_seconds_and_its_errors_say_what_to_grant() -> TestResult {
    let mut drivers = ScriptedDrivers::new(Box::new(|sql: &str, _: &[SqlParam]| {
        if sql.starts_with("SELECT VERSION()") {
            Ok(vec![row(&[
                ("version", "5.5.5-10.11.6-MariaDB-1".into()),
                ("version_comment", "mariadb.org binary distribution".into()),
            ])])
        } else if sql.starts_with("SELECT @@slow_query_log") {
            Err(DbError {
                errno: Some(1227),
                code: Some("42000".into()),
                message: "Access denied; you need (at least one of) the PROCESS privilege(s) for this operation".into(),
                ..DbError::default()
            })
        } else {
            Ok(Vec::new())
        }
    }));
    drivers.hang = false;
    let drivers = Arc::new(drivers);
    let executor = DatabaseExecutor::with_drivers(Arc::clone(&drivers) as Arc<dyn DatabaseDrivers>);
    let mariadb = env(&[
        ("DATABASE_SYSTEM", "mariadb"),
        ("DATABASE_ENDPOINT", "maria.internal"),
        ("DATABASE_USERNAME", "monitor"),
        ("DATABASE_PASSWORD", "x"),
    ]);
    let outcome = executor
        .execute(&mariadb, &guarded("db slowlog", None))
        .await;
    assert_eq!(outcome.exit_code, 1, "{outcome:?}");
    assert_eq!(
        error_of(&outcome),
        "MariaDB answered \"db slowlog\" with an error: The login \"monitor\" lacks a privilege this needs (Access denied; you need (at least one of) the PROCESS privilege(s) for this operation). Grant PROCESS and REPLICATION CLIENT for reads (SLAVE MONITOR on MariaDB 10.5.9+), and CONNECTION_ADMIN (MySQL 8) or CONNECTION ADMIN (MariaDB) to cancel queries or end sessions."
    );
    assert_eq!(outcome.stderr, error_of(&outcome));
    let sent = drivers.sent();
    let timeout = sent
        .iter()
        .find(|(sql, _)| sql == "SET SESSION max_statement_time = ?")
        .ok_or("MariaDB's statement limit was not set")?;
    assert!(
        matches!(timeout.1.as_slice(), [SqlParam::Float(seconds)] if (15.0..=19.0).contains(seconds)),
        "{timeout:?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_executor_holds_every_command_to_its_budget_and_its_checks() -> TestResult {
    // A statement that never answers: killed at the budget, the connection dropped.
    let mut hanging = ScriptedDrivers::new(Box::new(mysql_server));
    hanging.hang = true;
    let executor = DatabaseExecutor::with_drivers(Arc::new(hanging));
    let mut command = guarded("db sessions", None);
    command.timeout_in_ms = 1_500;
    let killed = executor.execute(&env(MYSQL_ENV), &command).await;
    assert_eq!(killed.exit_code, -1);
    assert!(killed.stdout.is_empty());
    assert_eq!(
        error_of(&killed),
        "Killed (timeout 1500ms): db produced no output at all, so the MySQL server did not finish \"db sessions\" within its time budget: it may be overloaded, or the statement waited on a lock (the connection was dropped)."
    );
    // The server may have done what a change asked for before the connection was dropped.
    let mut change = guarded("db cancel-query 4711", None);
    change.timeout_in_ms = 1_500;
    let killed = executor.execute(&env(MYSQL_ENV), &change).await;
    assert_eq!(killed.exit_code, -1);
    assert_eq!(
        error_of(&killed),
        "Killed (timeout 1500ms): db produced no output at all, so the MySQL server did not finish \"db cancel-query 4711\" within its time budget: it may be overloaded, or the statement waited on a lock (the connection was dropped). It may have been carried out all the same: look with db sessions before running it again."
    );

    // A server that accepts and never answers: the connect timeout, and what it may mean.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = silent.local_addr()?.port();
    let holder = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = silent.accept().await {
            held.push(stream);
        }
    });
    let quiet = env(&[
        ("DATABASE_SYSTEM", "redis"),
        ("DATABASE_ENDPOINT", &format!("127.0.0.1:{port}")),
        ("DATABASE_TLS_INSECURE", "false"),
    ]);
    let outcome = DatabaseExecutor::new()
        .with_connect_timeout_ms(300)
        .execute(&quiet, &guarded("db ping", None))
        .await;
    assert_eq!(
        error_of(&outcome),
        format!("Could not connect to the Redis server at 127.0.0.1:{port}, so \"db ping\" did not run: no answer from 127.0.0.1:{port} within 300 ms: the server is unreachable from the agent (a firewall, the network or the address in DATABASE_ENDPOINT) or overloaded. The agent speaks TLS (DATABASE_TLS_INSECURE=false); a server that does not may never answer it — set DATABASE_TLS_INSECURE=true if it has no TLS. Inside the agent's container 127.0.0.1 is the container itself: use host.docker.internal:{port}, or run the agent with network_mode: host like the collector.")
    );
    holder.abort();

    // A driver's words never carry the password out.
    let mut leaky = ScriptedDrivers::new(Box::new(mysql_server));
    leaky.connect_error = Some(DbError::message(
        "handshake failed for Sup3r-Secret-Pw@mysql.internal",
    ));
    let outcome = DatabaseExecutor::with_drivers(Arc::new(leaky))
        .execute(&env(MYSQL_ENV), &guarded("db ping", None))
        .await;
    assert_eq!(
        error_of(&outcome),
        "Could not connect to the MySQL server at mysql.internal:3306, so \"db ping\" did not run: handshake failed for [redacted]@mysql.internal"
    );

    // Refused before anything connects: what the engine lacks, a setting that does not read, an
    // argument the engine cannot take.
    let untouched = Arc::new(ScriptedDrivers::new(Box::new(mysql_server)));
    let executor =
        DatabaseExecutor::with_drivers(Arc::clone(&untouched) as Arc<dyn DatabaseDrivers>);
    for (pairs, command, said) in [
        (MYSQL_ENV.to_vec(), "db keyspace", "Refused by the Database AI agent: db keyspace is not available on MySQL/MariaDB; on MySQL/MariaDB the operations are ping, version, sessions, long-queries, blocking, locks, replication, connections, database-sizes, table-sizes, top-statements, settings, slowlog, innodb-status, cancel-query, terminate-session."),
        (vec![("DATABASE_SYSTEM", "mysql")], "db ping", "Refused by the Database AI agent: DATABASE_ENDPOINT is not set. Set it in the .env file the AI agent shares with the Database Agent (or the agent container's environment) to the host:port the agent connects to, the collector's own endpoint (e.g. db.internal:3306, or host.docker.internal:3306 for a database on this machine)."),
        (vec![("DATABASE_SYSTEM", "mongodb"), ("DATABASE_ENDPOINT", "mongo:27017")], "db table-sizes", "Refused by the Database AI agent: on MongoDB db table-sizes needs --database NAME (db database-sizes lists the databases)."),
    ] {
        let outcome = executor.execute(&env(&pairs), &guarded(command, None)).await;
        assert_eq!(outcome.exit_code, -1, "{command}");
        assert_eq!(error_of(&outcome), said, "{command}");
    }
    let mut forced = guarded("db ping", None);
    forced.argv = ["db", "eval", "redis.call('FLUSHALL')"]
        .iter()
        .map(|w| (*w).to_string())
        .collect();
    let outcome = executor.execute(&env(MYSQL_ENV), &forced).await;
    assert!(
        error_of(&outcome)
            .starts_with("Refused by the Database AI agent: its db catalog refuses \"db ping\": "),
        "{outcome:?}"
    );
    assert!(
        untouched.sent().is_empty(),
        "nothing was sent: {:?}",
        untouched.sent()
    );
    Ok(())
}

// ---- A fake MongoDB ---------------------------------------------------------------------------------

use super::bson::{doc, Bson};
use super::scram::ScramMechanism;
use base64::Engine as _;

const MONGO_USER: &str = "agent";
const MONGO_PASSWORD: &str = "Sup3r-Secret-Pw";
const MONGO_SALT: &[u8] = b"0123456789abcdef";

/// A MongoDB replica set member that checks a SCRAM-SHA-256 login against its own keys, records
/// every command it is sent (and every byte), and answers from a script.
struct FakeMongo {
    port: u16,
    commands: Arc<Mutex<Vec<Obj>>>,
    bytes: Arc<Mutex<Vec<u8>>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for FakeMongo {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn payload_of(command: &Obj) -> String {
    let encoded = command
        .get("payload")
        .and_then(Val::as_object)
        .and_then(|binary| binary.get("$binary"))
        .and_then(Val::as_object)
        .and_then(|binary| binary.get("base64"))
        .and_then(Val::as_str)
        .unwrap_or_default()
        .to_string();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .unwrap_or_default();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn ok_reply(mut pairs: Vec<(&str, Bson)>) -> Bson {
    pairs.push(("ok", Bson::Double(1.0)));
    doc(pairs)
}

fn error_reply(code: i32, message: &str) -> Bson {
    doc(vec![
        ("ok", Bson::Double(0.0)),
        ("errmsg", Bson::Str(message.to_string())),
        ("code", Bson::Int32(code)),
    ])
}

fn cursor(batch: Vec<Bson>) -> Bson {
    ok_reply(vec![(
        "cursor",
        doc(vec![
            ("firstBatch", Bson::Arr(batch)),
            ("id", Bson::Int64(0)),
            ("ns", Bson::Str("admin.$cmd.aggregate".into())),
        ]),
    )])
}

fn operation(opid: i32, desc: &str, active: bool, connection_id: i32, app: &str) -> Bson {
    doc(vec![
        ("opid", Bson::Int32(opid)),
        ("active", Bson::Bool(active)),
        ("secs_running", Bson::Int64(42)),
        ("op", Bson::Str("query".into())),
        ("ns", Bson::Str("shop.cards".into())),
        ("desc", Bson::Str(desc.into())),
        ("client", Bson::Str("10.0.0.9:51234".into())),
        ("appName", Bson::Str(app.into())),
        ("connectionId", Bson::Int32(connection_id)),
        (
            "effectiveUsers",
            Bson::Arr(vec![doc(vec![
                ("user", Bson::Str("app".into())),
                ("db", Bson::Str("shop".into())),
            ])]),
        ),
        (
            "command",
            doc(vec![
                ("find", Bson::Str("cards".into())),
                (
                    "filter",
                    doc(vec![("number", Bson::Str("4111111111111111".into()))]),
                ),
                ("$db", Bson::Str("shop".into())),
            ]),
        ),
    ])
}

/// What the fake answers a command with.
fn mongo_answer(command: &Obj, scram: &mut Option<(String, String)>) -> Bson {
    let name = command
        .entries()
        .first()
        .map(|(key, _)| key.clone())
        .unwrap_or_default();
    let mechanism = ScramMechanism::Sha256;
    let salted = mechanism.salted_password(MONGO_PASSWORD.as_bytes(), MONGO_SALT, 4096);
    match name.as_str() {
        "hello" => ok_reply(vec![
            ("helloOk", Bson::Bool(true)),
            ("isWritablePrimary", Bson::Bool(true)),
            ("setName", Bson::Str("rs0".into())),
            ("connectionId", Bson::Int32(77)),
            ("maxWireVersion", Bson::Int32(25)),
            (
                "saslSupportedMechs",
                Bson::Arr(vec![
                    Bson::Str("SCRAM-SHA-1".into()),
                    Bson::Str("SCRAM-SHA-256".into()),
                ]),
            ),
        ]),
        "saslStart" => {
            let first = payload_of(command);
            let bare = first.strip_prefix("n,,").unwrap_or_default().to_string();
            let client_nonce = bare.split(",r=").nth(1).unwrap_or_default().to_string();
            let server_first = format!("r={client_nonce}server-nonce,s={},i=4096", b64(MONGO_SALT));
            *scram = Some((bare, server_first.clone()));
            ok_reply(vec![
                ("conversationId", Bson::Int32(1)),
                ("done", Bson::Bool(false)),
                ("payload", Bson::Binary(0, server_first.into_bytes())),
            ])
        }
        "saslContinue" => {
            let Some((bare, server_first)) = scram.clone() else {
                return error_reply(17, "no conversation");
            };
            let client_final = payload_of(command);
            let (without_proof, proof) = client_final.split_once(",p=").unwrap_or_default();
            let auth_message = format!("{bare},{server_first},{without_proof}");
            let client_key = mechanism.hmac(&salted, b"Client Key");
            let stored_key = mechanism.hash(&client_key);
            let signature = mechanism.hmac(&stored_key, auth_message.as_bytes());
            let proof = base64::engine::general_purpose::STANDARD
                .decode(proof)
                .unwrap_or_default();
            let recovered: Vec<u8> = proof.iter().zip(&signature).map(|(a, b)| a ^ b).collect();
            if mechanism.hash(&recovered) != stored_key {
                return error_reply(18, "Authentication failed.");
            }
            let server_key = mechanism.hmac(&salted, b"Server Key");
            let server_signature = mechanism.hmac(&server_key, auth_message.as_bytes());
            ok_reply(vec![
                ("conversationId", Bson::Int32(1)),
                ("done", Bson::Bool(true)),
                (
                    "payload",
                    Bson::Binary(0, format!("v={}", b64(&server_signature)).into_bytes()),
                ),
            ])
        }
        "ping" => ok_reply(vec![]),
        "buildInfo" => ok_reply(vec![
            ("version", Bson::Str("8.0.3".into())),
            (
                "gitVersion",
                Bson::Str("89d97f2744a2b9851ddfb51bdf22f687562d9b06".into()),
            ),
            ("modules", Bson::Arr(vec![])),
            ("allocator", Bson::Str("tcmalloc".into())),
            ("bits", Bson::Int32(64)),
        ]),
        "killOp" => ok_reply(vec![("info", Bson::Str("attempting to kill op".into()))]),
        "aggregate" => {
            let pipeline = command.at("pipeline");
            let stages = pipeline.as_array().unwrap_or_default();
            let matched = stages
                .iter()
                .filter_map(Val::as_object)
                .find_map(|stage| stage.get("$match").and_then(Val::as_object).cloned())
                .unwrap_or_default();
            if matches!(command.at("aggregate"), Val::Str(_)) {
                return cursor(vec![doc(vec![(
                    "storageStats",
                    doc(vec![
                        ("size", Bson::Int64(1_000_000)),
                        ("storageSize", Bson::Int64(2_097_152)),
                        ("totalIndexSize", Bson::Int64(1_048_576)),
                        ("count", Bson::Int64(1234)),
                    ]),
                )])]);
            }
            match matched.get("opid").and_then(super::value::to_number) {
                Some(4242.0) => cursor(vec![operation(4242, "conn12", true, 12, "shop-api")]),
                Some(77.0) => cursor(vec![operation(77, "conn77", true, 77, "mongosh")]),
                Some(5.0) => cursor(vec![operation(5, "TTLMonitor", true, 0, "")]),
                Some(6.0) => cursor(vec![operation(6, "conn40", false, 40, "shop-api")]),
                Some(_) => cursor(vec![]),
                None => cursor(vec![operation(4242, "conn12", true, 12, "shop-api")]),
            }
        }
        "serverStatus" => ok_reply(vec![
            ("host", Bson::Str("mongo-0".into())),
            ("version", Bson::Str("8.0.3".into())),
            (
                "connections",
                doc(vec![
                    ("current", Bson::Int32(5)),
                    ("available", Bson::Int32(838_855)),
                ]),
            ),
            (
                "mem",
                doc(vec![
                    ("resident", Bson::Int32(120)),
                    ("virtual", Bson::Int32(2_000)),
                ]),
            ),
            (
                "wiredTiger",
                doc(vec![(
                    "cache",
                    doc(vec![("maximum bytes configured", Bson::Int64(536_870_912))]),
                )]),
            ),
            ("metrics", doc(vec![("blob", Bson::Str("x".repeat(3_000)))])),
            ("$clusterTime", doc(vec![("clusterTime", Bson::Int64(1))])),
        ]),
        "replSetGetStatus" => ok_reply(vec![
            ("set", Bson::Str("rs0".into())),
            ("myState", Bson::Int32(1)),
            (
                "members",
                Bson::Arr(vec![
                    doc(vec![
                        ("name", Bson::Str("mongo-0:27017".into())),
                        ("stateStr", Bson::Str("PRIMARY".into())),
                        ("health", Bson::Double(1.0)),
                    ]),
                    doc(vec![
                        ("name", Bson::Str("mongo-1:27017".into())),
                        ("stateStr", Bson::Str("SECONDARY".into())),
                        ("health", Bson::Double(1.0)),
                    ]),
                ]),
            ),
        ]),
        "listDatabases" => ok_reply(vec![
            (
                "databases",
                Bson::Arr(vec![
                    doc(vec![
                        ("name", Bson::Str("admin".into())),
                        ("sizeOnDisk", Bson::Int64(40_960)),
                        ("empty", Bson::Bool(false)),
                    ]),
                    doc(vec![
                        ("name", Bson::Str("shop".into())),
                        ("sizeOnDisk", Bson::Int64(1_073_741_824)),
                        ("empty", Bson::Bool(false)),
                    ]),
                ]),
            ),
            ("totalSize", Bson::Int64(1_073_782_784)),
        ]),
        "listCollections" => cursor(vec![
            doc(vec![("name", Bson::Str("orders".into()))]),
            doc(vec![("name", Bson::Str("system.views".into()))]),
        ]),
        "getParameter" => {
            let all = [
                ("maxIncomingConnections", Bson::Int32(65_536)),
                ("ldapQueryPassword", Bson::Str("hunter2".into())),
                ("logLevel", Bson::Int32(0)),
            ];
            if command.at("getParameter").as_str() == Some("*") {
                return ok_reply(all.to_vec());
            }
            let asked: Vec<(&str, Bson)> = all
                .iter()
                .filter(|(parameter, _)| command.has(parameter))
                .cloned()
                .collect();
            if asked.is_empty() {
                return error_reply(72, "no option found to get");
            }
            ok_reply(asked)
        }
        _ => error_reply(59, &format!("no such command: '{name}'")),
    }
}

async fn fake_mongo() -> Result<FakeMongo, Box<dyn std::error::Error + Send + Sync>> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let commands: Arc<Mutex<Vec<Obj>>> = Arc::new(Mutex::new(Vec::new()));
    let bytes: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let (recorded, raw) = (Arc::clone(&commands), Arc::clone(&bytes));
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let (recorded, raw) = (Arc::clone(&recorded), Arc::clone(&raw));
            tokio::spawn(async move {
                let mut scram: Option<(String, String)> = None;
                loop {
                    let mut header = [0u8; 16];
                    if stream.read_exact(&mut header).await.is_err() {
                        return;
                    }
                    let length = i32::from_le_bytes([header[0], header[1], header[2], header[3]]);
                    let request_id =
                        i32::from_le_bytes([header[4], header[5], header[6], header[7]]);
                    let mut body = vec![0u8; usize::try_from(length).unwrap_or(16) - 16];
                    if stream.read_exact(&mut body).await.is_err() {
                        return;
                    }
                    raw.lock().extend_from_slice(&body);
                    let Ok(command) = super::mongo_wire::decode_op_msg_body(&body) else {
                        return;
                    };
                    recorded.lock().push(command.clone());
                    let answer = mongo_answer(&command, &mut scram);
                    let mut message = super::mongo_wire::encode_op_msg(1, &answer);
                    message[8..12].copy_from_slice(&request_id.to_le_bytes());
                    if stream.write_all(&message).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    Ok(FakeMongo {
        port,
        commands,
        bytes,
        server,
    })
}

impl FakeMongo {
    fn env(&self, password: &str) -> EnvSource {
        env(&[
            ("DATABASE_SYSTEM", "mongodb"),
            ("DATABASE_ENDPOINT", &format!("127.0.0.1:{}", self.port)),
            ("DATABASE_USERNAME", MONGO_USER),
            ("DATABASE_PASSWORD", password),
            ("DATABASE_TLS_INSECURE", "true"),
        ])
    }

    fn named(&self, name: &str) -> Vec<Obj> {
        self.commands
            .lock()
            .iter()
            .filter(|command| {
                command
                    .entries()
                    .first()
                    .is_some_and(|(key, _)| key == name)
            })
            .cloned()
            .collect()
    }
}

#[tokio::test]
async fn a_mongodb_user_logs_in_with_scram_and_never_sends_its_password() -> TestResult {
    let mongo = fake_mongo().await?;
    let executor = DatabaseExecutor::new();
    let ping = executor
        .execute(&mongo.env(MONGO_PASSWORD), &guarded("db ping", None))
        .await;
    assert!(ping.success, "{ping:?}");
    assert_eq!(ping.stdout, "status: ok (MongoDB answered ping)");
    // The handshake names the agent and asks for the user's mechanisms; the login is SCRAM-SHA-256.
    let hello = mongo.named("hello");
    let first = hello.first().ok_or("no handshake")?;
    assert_eq!(
        first
            .at("client")
            .as_object()
            .map(|client| client.object_at("application").at("name")),
        Some(Val::Str(DATABASE_AI_AGENT_APPLICATION_NAME.into()))
    );
    assert_eq!(
        first.at("saslSupportedMechs"),
        Val::Str("admin.agent".into())
    );
    assert_eq!(
        mongo
            .named("saslStart")
            .first()
            .map(|start| start.at("mechanism")),
        Some(Val::Str("SCRAM-SHA-256".into()))
    );
    // A replica set member answers on a direct connection: primaryPreferred, as the driver sent.
    let pinged = mongo.named("ping");
    let ping_command = pinged.first().ok_or("no ping")?;
    assert_eq!(ping_command.at("$db"), Val::Str("admin".into()));
    assert_eq!(
        ping_command
            .at("$readPreference")
            .as_object()
            .map(|preference| preference.at("mode")),
        Some(Val::Str("primaryPreferred".into()))
    );
    let sent = String::from_utf8_lossy(&mongo.bytes.lock()).into_owned();
    assert!(
        !sent.contains(MONGO_PASSWORD),
        "the password never crosses the wire"
    );

    // A wrong password: the server's refusal, in an operator's words; nothing ran.
    let refused = executor
        .execute(&mongo.env("not-the-password"), &guarded("db ping", None))
        .await;
    assert_eq!(refused.exit_code, -1, "{refused:?}");
    assert_eq!(
        error_of(&refused),
        format!("Could not connect to the MongoDB server at 127.0.0.1:{}, so \"db ping\" did not run: MongoDB refused the login \"agent\" (Authentication failed.). Check DATABASE_USERNAME/DATABASE_PASSWORD, and ONEUPTIME_AI_DATABASE_NAME if the user is defined in a database other than admin.", mongo.port)
    );
    assert_eq!(
        mongo.named("ping").len(),
        1,
        "nothing ran after the refused login"
    );

    let probe = executor.probe_posture(&mongo.env(MONGO_PASSWORD)).await;
    assert!(probe.reachable, "{probe:?}");
    assert_eq!(probe.tool_version.as_deref(), Some("MongoDB 8.0.3"));
    let detail = |name: &str| {
        probe
            .details
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, v)| v.clone())
    };
    assert_eq!(detail("replicaSet"), Some(Val::Str("rs0".into())));
    assert_eq!(detail("writablePrimary"), Some(Val::Bool(true)));
    assert_eq!(detail("databaseEngine"), Some(Val::Str("mongodb".into())));
    Ok(())
}

#[tokio::test]
async fn mongodb_reads_leave_the_agent_out_and_print_command_shapes() -> TestResult {
    let mongo = fake_mongo().await?;
    let env = mongo.env(MONGO_PASSWORD);
    let executor = DatabaseExecutor::new();
    let sessions = executor
        .execute(
            &env,
            &guarded(
                "db sessions --state active --user app --database shop",
                None,
            ),
        )
        .await;
    assert!(sessions.success, "{sessions:?}");
    let aggregate = mongo.named("aggregate");
    let pipeline = aggregate
        .first()
        .map(|command| command.at("pipeline"))
        .ok_or("no $currentOp")?;
    let stages = pipeline.as_array().unwrap_or_default();
    assert_eq!(
        super::value::js_json(&stages[1], None),
        r#"{"$match":{"active":true,"effectiveUsers.user":"app","$expr":{"$eq":[{"$arrayElemAt":[{"$split":[{"$ifNull":["$ns",""]},"."]},0]},{"$literal":"shop"}]},"appName":{"$ne":"oneuptime-database-ai-agent"}}}"#
    );
    assert!(
        sessions
            .stdout
            .starts_with("OPID   ACTIVE   SECS   OP      NS           CLIENT"),
        "{}",
        sessions.stdout
    );
    assert!(
        sessions
            .stdout
            .contains(r#"{"find":"cards","filter":{"number":"?"},"$db":"shop"}"#),
        "{}",
        sessions.stdout
    );
    assert!(!sessions.stdout.contains("4111111111111111"));

    for (command, expected) in [
        ("db version", "version:           8.0.3"),
        ("db connections", "current:   5"),
        ("db database-sizes", "shop       1.0 GiB"),
        ("db table-sizes --database shop", "Largest collections in shop:\nCOLLECTION   TOTAL     STORAGE   INDEXES   DATA        DOCUMENTS\norders       3.0 MiB   2.0 MiB   1.0 MiB   976.6 KiB   1234"),
        ("db info connections", "connections:\n{\n  \"current\": 5,"),
        ("db info", "Left out of the overview for size: metrics. db info SECTION prints one of them."),
        ("db replication", "mongo-1:27017   SECONDARY"),
        ("db memory", "WiredTiger cache:\nmaximum bytes configured: 536870912"),
        ("db settings maxIncomingConnections", "name:  maxIncomingConnections\nvalue: 65536"),
    ] {
        let outcome = executor.execute(&env, &guarded(command, None)).await;
        assert!(outcome.success, "{command}: {outcome:?}");
        assert!(outcome.stdout.contains(expected), "{command}: {}", outcome.stdout);
    }
    // getParameter's credential settings are never shown, nor a generic option read as one.
    let every = executor.execute(&env, &guarded("db settings", None)).await;
    assert!(
        !every.stdout.contains("ldapQueryPassword") && !every.stdout.contains("hunter2"),
        "{}",
        every.stdout
    );
    assert!(every.stdout.contains("logLevel"), "{}", every.stdout);
    let missing = executor
        .execute(&env, &guarded("db settings noSuchParameter", None))
        .await;
    assert_eq!(
        error_of(&missing),
        "MongoDB has no parameter named \"noSuchParameter\" (db settings with no name prints every one)."
    );
    assert!(
        every
            .stdout
            .ends_with("1 credential parameter(s) are not shown."),
        "{}",
        every.stdout
    );
    let option = executor
        .execute(&env, &guarded("db settings maxTimeMS", None))
        .await;
    assert_eq!(
        error_of(&option),
        "\"maxTimeMS\" is an option of every MongoDB command, not a server parameter."
    );
    // Every listing carried a server-side time limit below the job's budget.
    let limited = mongo.named("serverStatus");
    assert!(limited
        .iter()
        .all(|command| super::value::to_number(&command.at("maxTimeMS"))
            .is_some_and(|ms| ms <= 19_000.0)));
    Ok(())
}

#[tokio::test]
async fn mongodb_cancel_query_kills_only_a_running_client_operation() -> TestResult {
    let mongo = fake_mongo().await?;
    let env = mongo.env(MONGO_PASSWORD);
    let executor = fast(DatabaseExecutor::new());
    for (command, said) in [
        ("db cancel-query 77", "Refused by the Database AI agent: operation 77 belongs to the Database AI agent's own connection (session:77); it never kills its own operations."),
        ("db cancel-query 5", "Refused by the Database AI agent: operation 5 is an internal MongoDB operation (TTLMonitor), not a client's: db cancel-query only kills client operations."),
        ("db cancel-query 6", "Operation 6 is not running (its connection is idle): there is nothing to cancel, so nothing was changed."),
        ("db cancel-query 9", "MongoDB has no operation 9 (it may have finished already). Run db sessions to see the current ones; nothing was changed."),
    ] {
        let outcome = executor.execute(&env, &guarded(command, None)).await;
        assert_eq!(outcome.exit_code, -1, "{command}: {outcome:?}");
        assert_eq!(error_of(&outcome), said, "{command}");
    }
    assert!(mongo.named("killOp").is_empty(), "nothing was killed");
    let cancelled = executor
        .execute(&env, &guarded("db cancel-query 4242", None))
        .await;
    assert!(cancelled.success, "{cancelled:?}");
    let kills = mongo.named("killOp");
    assert_eq!(kills.len(), 1);
    assert_eq!(kills[0].at("op"), Val::Num(4242.0));
    assert!(
        cancelled
            .stdout
            .starts_with("Asked MongoDB to kill operation 4242 (killOp)."),
        "{}",
        cancelled.stdout
    );
    assert!(
        cancelled
            .stdout
            .contains(r#"command:      {"find":"cards","filter":{"number":"?"},"$db":"shop"}"#),
        "{}",
        cancelled.stdout
    );
    // MongoDB has no session to end in the catalog: refused before anything connects.
    let before = mongo.commands.lock().len();
    let terminate = executor
        .execute(&env, &guarded("db terminate-session 4242", None))
        .await;
    assert!(
        error_of(&terminate).starts_with(
            "Refused by the Database AI agent: db terminate-session is not available on MongoDB"
        ),
        "{terminate:?}"
    );
    assert_eq!(mongo.commands.lock().len(), before);
    Ok(())
}

/// A MongoDB server that does not skip the empty SCRAM exchange asks for one more `saslContinue`
/// with an empty payload; one that never answers `done: true` is refused.
#[tokio::test]
async fn mongodb_scram_handles_empty_exchange_and_refuses_stalled_conversation() -> TestResult {
    async fn start_scram_server(
        finish_on_empty: bool,
    ) -> Result<(u16, tokio::task::JoinHandle<()>), Box<dyn std::error::Error + Send + Sync>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let handle = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut scram: Option<(String, String)> = None;
                    let mut continues = 0usize;
                    loop {
                        let mut header = [0u8; 16];
                        if stream.read_exact(&mut header).await.is_err() {
                            return;
                        }
                        let length =
                            i32::from_le_bytes([header[0], header[1], header[2], header[3]]);
                        let request_id =
                            i32::from_le_bytes([header[4], header[5], header[6], header[7]]);
                        let mut body = vec![0u8; usize::try_from(length).unwrap_or(16) - 16];
                        if stream.read_exact(&mut body).await.is_err() {
                            return;
                        }
                        let Ok(command) = super::mongo_wire::decode_op_msg_body(&body) else {
                            return;
                        };
                        let name = command
                            .entries()
                            .first()
                            .map(|(k, _)| k.as_str())
                            .unwrap_or_default();
                        let answer = if name == "saslContinue" {
                            continues += 1;
                            if continues == 1 {
                                let mut first = mongo_answer(&command, &mut scram);
                                if let Bson::Doc(ref mut pairs) = first {
                                    for (k, v) in pairs.iter_mut() {
                                        if k == "done" {
                                            *v = Bson::Bool(false);
                                        }
                                    }
                                }
                                first
                            } else {
                                ok_reply(vec![
                                    ("conversationId", Bson::Int32(1)),
                                    ("done", Bson::Bool(finish_on_empty)),
                                    ("payload", Bson::Binary(0, Vec::new())),
                                ])
                            }
                        } else {
                            mongo_answer(&command, &mut scram)
                        };
                        let mut message = super::mongo_wire::encode_op_msg(1, &answer);
                        message[8..12].copy_from_slice(&request_id.to_le_bytes());
                        if stream.write_all(&message).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Ok((port, handle))
    }

    let (ok_port, ok_server) = start_scram_server(true).await?;
    let ok_env = env(&[
        ("DATABASE_SYSTEM", "mongodb"),
        ("DATABASE_ENDPOINT", &format!("127.0.0.1:{ok_port}")),
        ("DATABASE_USERNAME", MONGO_USER),
        ("DATABASE_PASSWORD", MONGO_PASSWORD),
        ("DATABASE_TLS_INSECURE", "true"),
    ]);
    let executor = DatabaseExecutor::new();
    let ping = executor.execute(&ok_env, &guarded("db ping", None)).await;
    ok_server.abort();
    assert!(ping.success, "{ping:?}");

    let (stall_port, stall_server) = start_scram_server(false).await?;
    let stall_env = env(&[
        ("DATABASE_SYSTEM", "mongodb"),
        ("DATABASE_ENDPOINT", &format!("127.0.0.1:{stall_port}")),
        ("DATABASE_USERNAME", MONGO_USER),
        ("DATABASE_PASSWORD", MONGO_PASSWORD),
        ("DATABASE_TLS_INSECURE", "true"),
    ]);
    let stalled = executor
        .execute(&stall_env, &guarded("db ping", None))
        .await;
    stall_server.abort();
    assert!(!stalled.success, "{stalled:?}");
    assert!(
        error_of(&stalled).contains("did not finish the SCRAM conversation"),
        "{stalled:?}"
    );
    Ok(())
}
