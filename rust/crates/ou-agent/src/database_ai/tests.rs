//! The Database AI agent's executor against the test PostgreSQL and Valkey (what each command
//! sends, what it changes, what it prints), and against scripted connections for MySQL, which CI
//! has no server of, and for the executor's own limits.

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
    assert_eq!(
        super::drivers::format_mysql_statement(&sent[5].0, &sent[5].1).lines().nth(2),
        Some("WHERE ID <> CONNECTION_ID() AND ('app' IS NULL OR USER = 'app') AND (NULL IS NULL OR DB = NULL)")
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
            .map(|(sql, params)| super::drivers::format_mysql_statement(&sql, &params))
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

    // Refused before anything connects: what the engine lacks, a setting that does not read,
    // MongoDB (not run yet).
    let untouched = Arc::new(ScriptedDrivers::new(Box::new(mysql_server)));
    let executor =
        DatabaseExecutor::with_drivers(Arc::clone(&untouched) as Arc<dyn DatabaseDrivers>);
    for (pairs, command, said) in [
        (MYSQL_ENV.to_vec(), "db keyspace", "Refused by the Database AI agent: db keyspace is not available on MySQL/MariaDB; on MySQL/MariaDB the operations are ping, version, sessions, long-queries, blocking, locks, replication, connections, database-sizes, table-sizes, top-statements, settings, slowlog, innodb-status, cancel-query, terminate-session."),
        (vec![("DATABASE_SYSTEM", "mysql")], "db ping", "Refused by the Database AI agent: DATABASE_ENDPOINT is not set. Set it in the .env file the AI agent shares with the Database Agent (or the agent container's environment) to the host:port the agent connects to, the collector's own endpoint (e.g. db.internal:3306, or host.docker.internal:3306 for a database on this machine)."),
        (vec![("DATABASE_SYSTEM", "mongodb"), ("DATABASE_ENDPOINT", "mongo:27017")], "db ping", "Refused by the Database AI agent: this agent does not run \"db ping\" on MongoDB yet, so nothing was run."),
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
