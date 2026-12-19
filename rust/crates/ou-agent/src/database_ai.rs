//! The executor of the Database AI agent (Node's `Executors/DatabaseExecutor.ts`). There is no
//! `db` binary: a command OneUptime AI composed from the typed diagnostic catalog -
//!
//! ```text
//! db sessions --state active --limit 20
//! db long-queries --min-seconds 30
//! db cancel-query 4242
//! ```
//!
//! is read by the policy's [`parse_database_command`] (the SAME parse that tiered it, so the
//! words are never read twice) into one catalog operation, which the engine's diagnostics module
//! ([`postgres`], [`mysql`], [`redis`]) runs as the statements or commands it owns, never text
//! the model wrote:
//!
//! - before anything connects: the operation is refused when the catalog ranks it above the
//!   tier the guard allowed (a write only ever runs as a write), when the connection settings
//!   do not read ([`settings`]), and when this engine cannot run it
//!   ([`get_database_engine_refusal`]);
//! - one connection per command, closed afterwards; a connect timeout; and the command's whole
//!   budget as a hard limit - on expiry the connection is dropped, and each statement also
//!   carries a server-side time limit that ends before the budget does. Reads run read-only (a
//!   READ ONLY transaction, a read-only session, read commands only);
//! - the two writes never touch the agent's own session: each module looks up its own
//!   connection id first and refuses it, along with sessions that are not there or are not a
//!   client's;
//! - output is an aligned table (query text last and normalized), redacted with the policy's
//!   redactor and capped. The login's password never appears in output, errors, logs or the
//!   posture.
//!
//! How a failure reads on the server: a command that never reached the database (a refusal, a
//! bad setting, a failed connect, a write stopped before its KILL) has no exit code and no
//! output - "never ran". An error answer from the server has exit code 1; a command that
//! outlived its budget is "Killed (timeout ...)": both read as "ran", so a write that may have
//! landed is never forgotten or repeated.
//!
//! MongoDB is not run yet: its commands are refused before anything connects.

pub mod drivers;
pub mod mysql;
pub mod net;
pub mod output;
pub mod postgres;
pub mod redis;
pub mod resp;
pub mod settings;
pub mod types;
pub mod value;

#[cfg(test)]
mod tests;

use crate::data_observability::{
    AI_DATABASE_CA_FILE_ENV, DATABASE_SERVER_ADDRESS_ENV, DATABASE_SERVER_PORT_ENV,
    DATABASE_SYSTEM_ENV, DATABASE_TLS_INSECURE_ENV, DATABASE_TLS_INSECURE_SKIP_VERIFY_ENV,
};
use crate::database_identity::{parse_tcp_port, resolve_database_server_endpoint};
use crate::resource_ai::{
    cap_output_bytes, redact_output, refusal_prefix, GuardedCommand,
    ResourceCommandExecutionResult, MAX_RESOURCE_OUTPUT_BYTES,
};
use drivers::{
    DatabaseConnectOptions, DatabaseDrivers, MongoConnection, NativeDrivers, RedisConnection,
    SqlConnection,
};
use net::DatabaseTlsOptions;
use ou_config::EnvSource;
use ou_resource_policy::database::{
    get_database_engine_refusal, parse_database_command, DatabaseEngine, ParsedDatabaseCommand,
    DATABASE_PROGRAM,
};
use ou_resource_policy::types::{AiResourceType, ResourceCommandTier};
use settings::{
    resolve_database_settings, DatabaseSettings, DatabaseTlsMode, DEFAULT_MONGO_AUTH_SOURCE,
    DEFAULT_POSTGRES_DATABASE,
};
use std::sync::Arc;
use std::time::{Duration, Instant};
use types::{
    tokio_sleep, DbError, DiagnosticOutcome, DiagnosticRun, DiagnosticSleep, EngineProbe,
    DATABASE_AI_AGENT_APPLICATION_NAME,
};
use value::Val;

/// How long a connection may take to open (the command's budget caps it too).
pub const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 10_000;
/// The posture probe's connect timeout and its whole budget: inside the agent's own probe
/// timeout (15 s), so the probe ends with its own reason.
pub const POSTURE_CONNECT_TIMEOUT_MS: u64 = 6_000;
pub const POSTURE_TIMEOUT_MS: u64 = 10_000;
/// Each statement's server-side limit ends this long before the command's budget.
pub const STATEMENT_TIMEOUT_HEADROOM_MS: u64 = 1_000;
pub const MIN_STATEMENT_TIMEOUT_MS: u64 = 1_000;
/// A statement never waits longer than this for a lock.
pub const MAX_LOCK_TIMEOUT_MS: u64 = 5_000;
/// A write looks at its target again after this long.
pub const WRITE_SETTLE_MS: u64 = 500;
/// The largest CA bundle read from `ONEUPTIME_AI_DATABASE_CA_FILE`.
pub const MAX_CA_FILE_BYTES: u64 = 1024 * 1024;

/// A password shorter than this is not scrubbed from messages (it would mangle them).
const MIN_SCRUBBED_SECRET_LENGTH: usize = 4;
const SCRUBBED_SECRET: &str = "[redacted]";

/// Addresses that, inside the agent's container, are the container itself.
fn is_loopback_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower == "::1" || lower == "0.0.0.0" {
        return true;
    }
    let parts: Vec<&str> = lower.split('.').collect();
    parts.len() == 4
        && parts[0] == "127"
        && parts[1..]
            .iter()
            .all(|part| (1..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()))
}

/// `describeEngineArgumentProblem`: why this engine cannot take the command's arguments,
/// beyond what the catalog checks - a Redis database is a number, and MongoDB measures one
/// database's collections at a time.
pub fn describe_engine_argument_problem(
    engine: DatabaseEngine,
    command: &ParsedDatabaseCommand,
) -> Option<String> {
    let database = types::flag_string(command, "database");
    if engine == DatabaseEngine::Redis {
        if let Some(database) = &database {
            let number = database == "0"
                || (database.len() <= 5
                    && !database.starts_with('0')
                    && database.bytes().all(|b| b.is_ascii_digit()));
            if !number {
                return Some(format!(
                    "on Redis --database is a database number (0, 1, ...), not \"{database}\""
                ));
            }
        }
    }
    if engine == DatabaseEngine::MongoDb
        && command.operation.name == "table-sizes"
        && database.is_none()
    {
        return Some(
            "on MongoDB db table-sizes needs --database NAME (db database-sizes lists the databases)"
                .to_string(),
        );
    }
    None
}

fn loopback_hint(settings: &DatabaseSettings) -> String {
    if is_loopback_host(&settings.host) {
        format!(" Inside the agent's container {} is the container itself: use host.docker.internal:{}, or run the agent with network_mode: host like the collector.", settings.host, settings.port)
    } else {
        String::new()
    }
}

/// `describeSilence`: no answer at all while connecting.
pub fn describe_silence(settings: &DatabaseSettings, connect_timeout_ms: u64) -> String {
    let tls_hint = if settings.tls == DatabaseTlsMode::Off {
        String::new()
    } else {
        format!(" The agent speaks TLS ({DATABASE_TLS_INSECURE_ENV}=false); a server that does not may never answer it — set {DATABASE_TLS_INSECURE_ENV}=true if it has no TLS.")
    };
    format!(
        "no answer from {} within {connect_timeout_ms} ms: the server is unreachable from the agent (a firewall, the network or the address in {}) or overloaded.{tls_hint}{}",
        settings.endpoint,
        settings.endpoint_source,
        loopback_hint(settings)
    )
}

/// The engine module's reading of a driver error, or `None`.
fn describe_engine_error(err: &DbError, settings: &DatabaseSettings) -> Option<String> {
    match settings.engine {
        DatabaseEngine::PostgreSql => postgres::describe_postgres_error(
            err,
            &settings.username,
            &settings.credential_source,
            settings
                .database
                .as_deref()
                .unwrap_or(DEFAULT_POSTGRES_DATABASE),
        ),
        DatabaseEngine::MySql => {
            mysql::describe_mysql_error(err, &settings.username, &settings.credential_source)
        }
        DatabaseEngine::Redis => redis::describe_redis_error(
            err,
            &settings.username,
            &settings.credential_source,
            &settings.server_name,
        ),
        DatabaseEngine::MongoDb => None,
    }
}

const TLS_VERIFY_ERROR_CODES: &[&str] = &[
    "DEPTH_ZERO_SELF_SIGNED_CERT",
    "SELF_SIGNED_CERT_IN_CHAIN",
    "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
    "UNABLE_TO_GET_ISSUER_CERT",
    "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
    "CERT_HAS_EXPIRED",
    "CERT_NOT_YET_VALID",
    "CERT_UNTRUSTED",
    "ERR_TLS_CERT_ALTNAME_INVALID",
];

/// `describeConnectionError`: settings problems and connection failures in an operator's words.
pub fn describe_connection_error(
    err: &DbError,
    settings: &DatabaseSettings,
    connect_timeout_ms: u64,
) -> String {
    let code = err.error_code();
    let code = code.as_deref();
    let message = err.message.as_str();
    let lower = message.to_lowercase();
    let loopback = loopback_hint(settings);
    if lower.contains("no pg_hba.conf entry")
        && (lower.contains("ssl off") || lower.contains("no encryption"))
    {
        return format!("the server only accepts this login over TLS ({message}). Set {DATABASE_TLS_INSECURE_ENV}=false.");
    }
    if let Some(detail) = describe_engine_error(err, settings) {
        return detail;
    }
    if code == Some("ECONNREFUSED") || message.contains("ECONNREFUSED") {
        return format!("nothing accepts connections at {} ({}). Check the address, that the server is up, and that it listens on an address the agent's container can reach.{loopback}", settings.endpoint, settings.endpoint_source);
    }
    if matches!(code, Some("ENOTFOUND" | "EAI_AGAIN"))
        || message.contains("ENOTFOUND")
        || message.contains("EAI_AGAIN")
    {
        return format!(
            "the host \"{}\" does not resolve from the agent's container. Check {}.",
            settings.host, settings.endpoint_source
        );
    }
    if matches!(code, Some("EHOSTUNREACH" | "ENETUNREACH"))
        || message.contains("EHOSTUNREACH")
        || message.contains("ENETUNREACH")
    {
        return format!(
            "there is no network route from the agent's container to {}.{loopback}",
            settings.endpoint
        );
    }
    let untrusted = [
        "self signed certificate",
        "self-signed certificate",
        "unable to verify the first certificate",
        "unable to get issuer certificate",
        "unable to get local issuer certificate",
        "certificate has expired",
        "hostname/ip does not match",
    ];
    if code.is_some_and(|code| TLS_VERIFY_ERROR_CODES.contains(&code))
        || untrusted.iter().any(|words| lower.contains(words))
    {
        return format!("the server's TLS certificate is not trusted ({message}). Set {AI_DATABASE_CA_FILE_ENV} to the CA bundle that signed it, or {DATABASE_TLS_INSECURE_SKIP_VERIFY_ENV}=true to accept it without verification.");
    }
    let mismatch = [
        "does not support ssl",
        "wrong version number",
        "packet length too long",
        "ssl3_get_record",
    ];
    if matches!(
        code,
        Some("EPROTO" | "ERR_SSL_WRONG_VERSION_NUMBER" | "HANDSHAKE_NO_SSL_SUPPORT")
    ) || mismatch.iter().any(|words| lower.contains(words))
    {
        return if settings.tls == DatabaseTlsMode::Off {
            format!("the connection failed at the protocol level ({message}); the server may require TLS. Set {DATABASE_TLS_INSECURE_ENV}=false.")
        } else {
            format!("the server does not speak TLS on this port ({message}). Set {DATABASE_TLS_INSECURE_ENV}=true, or turn TLS on in the server.")
        };
    }
    if matches!(code, Some("ETIMEDOUT" | "ESOCKETTIMEDOUT"))
        || lower.contains("timed out")
        || lower.contains("time out")
        || lower.contains("timeout")
        || lower.contains("timedout")
    {
        return describe_silence(settings, connect_timeout_ms);
    }
    if matches!(code, Some("ECONNRESET" | "EPIPE"))
        || lower.contains("econnreset")
        || lower.contains("terminated unexpectedly")
        || lower.contains("connection is closed")
        || lower.contains("socket hang up")
    {
        return format!("the connection to {} was closed ({message}). A TLS mismatch ({DATABASE_TLS_INSECURE_ENV}), a proxy in between, or the server's own connection limits can do this.", settings.endpoint);
    }
    if message.is_empty() {
        "the driver gave no reason".to_string()
    } else {
        message.to_string()
    }
}

/// A command every check allowed, with what running it needs.
#[derive(Debug, Clone)]
pub struct DatabaseCall {
    pub display_command: String,
    pub tier: ResourceCommandTier,
    pub command: ParsedDatabaseCommand,
    pub settings: DatabaseSettings,
    pub timeout_in_ms: u64,
}

/// One open connection, whatever the engine.
enum OpenConnection {
    Postgres(Box<dyn SqlConnection>),
    MySql(Box<dyn SqlConnection>),
    Redis(Box<dyn RedisConnection>),
    Mongo(Box<dyn MongoConnection>),
}

impl OpenConnection {
    async fn run(&mut self, run: &DiagnosticRun<'_>) -> Result<DiagnosticOutcome, DbError> {
        match self {
            Self::Postgres(sql) => postgres::run_postgres_diagnostic(sql.as_mut(), run).await,
            Self::MySql(sql) => mysql::run_mysql_diagnostic(sql.as_mut(), run).await,
            Self::Redis(redis) => redis::run_redis_diagnostic(redis.as_mut(), run).await,
            Self::Mongo(_) => Err(DbError::message("MongoDB is not run by this agent yet")),
        }
    }

    async fn probe(&mut self, server_name: &str) -> Result<EngineProbe, DbError> {
        match self {
            Self::Postgres(sql) => postgres::probe_postgres(sql.as_mut()).await,
            Self::MySql(sql) => mysql::probe_mysql(sql.as_mut()).await,
            Self::Redis(redis) => redis::probe_redis(redis.as_mut(), server_name).await,
            Self::Mongo(_) => Err(DbError::message("MongoDB is not run by this agent yet")),
        }
    }

    async fn close(self) {
        match self {
            Self::Postgres(sql) | Self::MySql(sql) => sql.close().await,
            Self::Redis(redis) => redis.close().await,
            Self::Mongo(mongo) => mongo.close().await,
        }
    }
}

/// What the posture says of the database: its version, whether it answered, the facts the
/// configuration and the server give.
#[derive(Debug, Clone, PartialEq)]
pub struct DatabasePostureProbe {
    pub tool_version: Option<String>,
    pub reachable: bool,
    pub reach_error: Option<String>,
    /// Scalars only.
    pub details: Vec<(String, Val)>,
}

/// The executor, with its test seams (the agent uses [`DatabaseExecutor::new`]).
pub struct DatabaseExecutor {
    drivers: Arc<dyn DatabaseDrivers>,
    sleep: DiagnosticSleep,
    settle_ms: u64,
    connect_timeout_ms: u64,
    posture_connect_timeout_ms: u64,
    posture_timeout_ms: u64,
}

impl std::fmt::Debug for DatabaseExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseExecutor")
            .field("settle_ms", &self.settle_ms)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .finish_non_exhaustive()
    }
}

impl Default for DatabaseExecutor {
    fn default() -> Self {
        Self::new()
    }
}

/// A result for a command that never reached the database: no exit code, no output.
fn never_ran(error: String) -> ResourceCommandExecutionResult {
    ResourceCommandExecutionResult {
        success: false,
        exit_code: -1,
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
        error: Some(error),
    }
}

impl DatabaseExecutor {
    /// The executor as the agent runs it: the real drivers, the real clock.
    pub fn new() -> Self {
        Self::with_drivers(Arc::new(NativeDrivers))
    }

    /// The executor with other connections (tests).
    pub fn with_drivers(drivers: Arc<dyn DatabaseDrivers>) -> Self {
        Self {
            drivers,
            sleep: tokio_sleep(),
            settle_ms: WRITE_SETTLE_MS,
            connect_timeout_ms: DEFAULT_CONNECT_TIMEOUT_MS,
            posture_connect_timeout_ms: POSTURE_CONNECT_TIMEOUT_MS,
            posture_timeout_ms: POSTURE_TIMEOUT_MS,
        }
    }

    /// The wait before a write looks at its target again, and how long it is.
    pub fn with_settle(mut self, sleep: DiagnosticSleep, settle_ms: u64) -> Self {
        self.sleep = sleep;
        self.settle_ms = settle_ms;
        self
    }

    /// The connect timeout of a command.
    pub fn with_connect_timeout_ms(mut self, ms: u64) -> Self {
        self.connect_timeout_ms = ms;
        self
    }

    /// The posture probe's connect timeout and whole budget.
    pub fn with_posture_timeouts_ms(mut self, connect_ms: u64, total_ms: u64) -> Self {
        self.posture_connect_timeout_ms = connect_ms;
        self.posture_timeout_ms = total_ms;
        self
    }

    /// Every check before anything connects (`prepare` after the guard): the catalog reading,
    /// the tier, the settings, the engine. `Err` is the refusal.
    pub fn prepare(&self, env: &EnvSource, cmd: &GuardedCommand) -> Result<DatabaseCall, String> {
        let refused = refusal_prefix(Some(AiResourceType::DatabaseServer));
        // The operation, from the same parse that tiered the command: the guard already asked
        // the policy, so a refusal here means the two disagree.
        let command = parse_database_command(&cmd.argv).map_err(|reason| {
            format!(
                "{refused}: its db catalog refuses \"{}\": {reason}.",
                cmd.display_command
            )
        })?;
        let operation_rank = command.operation.tier.rank().unwrap_or(u8::MAX);
        if cmd
            .tier
            .rank()
            .is_none_or(|guarded| operation_rank > guarded)
        {
            return Err(format!(
                "{refused}: its command policy reads \"{}\" as {}, but db {} is {} in its catalog, so it does not run. Run the agent image version that matches your OneUptime server.",
                cmd.display_command,
                cmd.tier.as_str(),
                command.operation.name,
                command.operation.tier.as_str()
            ));
        }
        let settings =
            resolve_database_settings(env).map_err(|problem| format!("{refused}: {problem}"))?;
        if let Some(reason) = get_database_engine_refusal(&command, &settings.system)
            .or_else(|| describe_engine_argument_problem(settings.engine, &command))
        {
            return Err(format!("{refused}: {reason}."));
        }
        if settings.engine == DatabaseEngine::MongoDb {
            return Err(format!(
                "{refused}: this agent does not run \"{}\" on {} yet, so nothing was run.",
                cmd.display_command,
                DatabaseEngine::MongoDb.display_name()
            ));
        }
        Ok(DatabaseCall {
            display_command: cmd.display_command.clone(),
            tier: cmd.tier,
            command,
            settings,
            timeout_in_ms: cmd.timeout_in_ms.clamp(1_000, 300_000),
        })
    }

    /// The command, run: every check first, then one connection for it.
    pub async fn execute(
        &self,
        env: &EnvSource,
        cmd: &GuardedCommand,
    ) -> ResourceCommandExecutionResult {
        match self.prepare(env, cmd) {
            Ok(call) => self.run(&call).await,
            Err(refusal) => never_ran(redact(&refusal)),
        }
    }

    /// `scrubText`: the login's password never leaves the agent, whatever a driver put in a
    /// message.
    fn scrub(text: &str, password: &str) -> String {
        let scrubbed = crate::spawn_sandbox::replace_nul_characters(text);
        if password.chars().count() >= MIN_SCRUBBED_SECRET_LENGTH {
            scrubbed.replace(password, SCRUBBED_SECRET)
        } else {
            scrubbed
        }
    }

    /// The driver options for this command: the settings, the CA bundle read now, and the
    /// database to connect to (PostgreSQL's table-sizes connects to the `--database` it
    /// measures). `Err` when the CA cannot be read.
    pub fn build_connect_options(
        settings: &DatabaseSettings,
        command: Option<&ParsedDatabaseCommand>,
        connect_timeout_ms: u64,
    ) -> Result<DatabaseConnectOptions, String> {
        let mut ca: Option<String> = None;
        if let (Some(ca_file), DatabaseTlsMode::Verify) = (&settings.ca_file, settings.tls) {
            let metadata = std::fs::metadata(ca_file).map_err(|err| {
                format!("{AI_DATABASE_CA_FILE_ENV}=\"{ca_file}\" cannot be read ({err}). Mount the CA bundle into the agent's container at that path.")
            })?;
            if !metadata.is_file() || metadata.len() > MAX_CA_FILE_BYTES {
                return Err(format!("{AI_DATABASE_CA_FILE_ENV}=\"{ca_file}\" is not a PEM file of at most {MAX_CA_FILE_BYTES} bytes."));
            }
            let bytes = std::fs::read(ca_file).map_err(|err| {
                format!("{AI_DATABASE_CA_FILE_ENV}=\"{ca_file}\" cannot be read ({err}). Mount the CA bundle into the agent's container at that path.")
            })?;
            let text = String::from_utf8_lossy(&bytes).into_owned();
            if !text.contains("-----BEGIN CERTIFICATE-----") {
                return Err(format!(
                    "{AI_DATABASE_CA_FILE_ENV}=\"{ca_file}\" holds no PEM certificate."
                ));
            }
            ca = Some(text);
        }
        let database = match settings.engine {
            DatabaseEngine::PostgreSql => command
                .filter(|command| command.operation.name == "table-sizes")
                .and_then(|command| types::flag_string(command, "database"))
                .or_else(|| settings.database.clone())
                .unwrap_or_else(|| DEFAULT_POSTGRES_DATABASE.to_string()),
            DatabaseEngine::MongoDb => settings
                .database
                .clone()
                .unwrap_or_else(|| DEFAULT_MONGO_AUTH_SOURCE.to_string()),
            _ => String::new(),
        };
        Ok(DatabaseConnectOptions {
            host: settings.host.clone(),
            port: settings.port,
            username: settings.username.clone(),
            password: settings.password.clone(),
            database,
            tls: DatabaseTlsOptions {
                mode: settings.tls,
                ca,
            },
            connect_timeout: Duration::from_millis(connect_timeout_ms.max(1)),
            application_name: DATABASE_AI_AGENT_APPLICATION_NAME.to_string(),
        })
    }

    async fn open(
        &self,
        settings: &DatabaseSettings,
        options: &DatabaseConnectOptions,
    ) -> Result<OpenConnection, DbError> {
        Ok(match settings.engine {
            DatabaseEngine::PostgreSql => {
                OpenConnection::Postgres(self.drivers.connect_postgres(options).await?)
            }
            DatabaseEngine::MySql => {
                OpenConnection::MySql(self.drivers.connect_mysql(options).await?)
            }
            DatabaseEngine::Redis => {
                OpenConnection::Redis(self.drivers.connect_redis(options).await?)
            }
            DatabaseEngine::MongoDb => {
                OpenConnection::Mongo(self.drivers.connect_mongo(options).await?)
            }
        })
    }

    /// The command, connected and run within its budget.
    pub async fn run(&self, call: &DatabaseCall) -> ResourceCommandExecutionResult {
        let settings = &call.settings;
        let started = Instant::now();
        let scrub = |text: &str| Self::scrub(text, &settings.password);
        let never = |reason: String| never_ran(redact(&scrub(&reason)));
        let connect_timeout_ms = self.connect_timeout_ms.min(call.timeout_in_ms).max(1);
        let options =
            match Self::build_connect_options(settings, Some(&call.command), connect_timeout_ms) {
                Ok(options) => options,
                Err(problem) => {
                    return never(format!(
                        "{}: {problem}",
                        refusal_prefix(Some(AiResourceType::DatabaseServer))
                    ))
                }
            };

        // Connect: a failure here certainly changed nothing.
        let opened = tokio::time::timeout(
            Duration::from_millis(connect_timeout_ms),
            self.open(settings, &options),
        )
        .await;
        let mut connection = match opened {
            Ok(Ok(connection)) => connection,
            Ok(Err(err)) => {
                return never(format!(
                    "Could not connect to the {} server at {}, so \"{}\" did not run: {}",
                    settings.server_name,
                    settings.endpoint,
                    call.display_command,
                    describe_connection_error(&err, settings, connect_timeout_ms)
                ))
            }
            Err(_) => {
                return never(format!(
                    "Could not connect to the {} server at {}, so \"{}\" did not run: {}",
                    settings.server_name,
                    settings.endpoint,
                    call.display_command,
                    describe_silence(settings, connect_timeout_ms)
                ))
            }
        };
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let Some(remaining_ms) = call.timeout_in_ms.checked_sub(elapsed).filter(|ms| *ms > 0)
        else {
            drop(connection);
            return never(format!(
                "\"{}\" did not run: connecting to {} used its whole time budget ({} ms).",
                call.display_command, settings.endpoint, call.timeout_in_ms
            ));
        };
        let statement_timeout_ms = remaining_ms
            .saturating_sub(STATEMENT_TIMEOUT_HEADROOM_MS)
            .max(MIN_STATEMENT_TIMEOUT_MS);

        // Run: from here on, the database may have been changed.
        let run = DiagnosticRun {
            command: &call.command,
            settings,
            statement_timeout_ms,
            lock_timeout_ms: MAX_LOCK_TIMEOUT_MS.min(statement_timeout_ms),
            settle_ms: self.settle_ms,
            sleep: Arc::clone(&self.sleep),
        };
        let ran =
            tokio::time::timeout(Duration::from_millis(remaining_ms), connection.run(&run)).await;
        let outcome = match ran {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(err)) => {
                connection.close().await;
                let message = redact(&scrub(&format!(
                    "{} answered \"{}\" with an error: {}",
                    settings.server_name,
                    call.display_command,
                    describe_connection_error(&err, settings, connect_timeout_ms)
                )));
                let (stderr, truncated) = cap_output_bytes(&message, MAX_RESOURCE_OUTPUT_BYTES);
                return ResourceCommandExecutionResult {
                    success: false,
                    exit_code: 1,
                    stdout: String::new(),
                    stderr,
                    truncated,
                    error: Some(message),
                };
            }
            Err(_) => {
                // The connection is dropped with the run that outlived its budget.
                drop(connection);
                return never_ran(format!(
                    "Killed (timeout {}ms): {DATABASE_PROGRAM} produced no output at all, so the {} server did not finish \"{}\" within its time budget: it may be overloaded, or the statement waited on a lock (the connection was dropped).",
                    call.timeout_in_ms, settings.server_name, call.display_command
                ));
            }
        };
        connection.close().await;
        finish(call, outcome)
    }

    /// `identityDetails`: the identity facts from the configuration (they win on the server
    /// anyway).
    pub fn identity_details(env: &EnvSource) -> Vec<(String, Val)> {
        let mut details: Vec<(String, Val)> = Vec::new();
        let system = env
            .get(DATABASE_SYSTEM_ENV)
            .unwrap_or_default()
            .trim()
            .to_string();
        let address = env
            .get(DATABASE_SERVER_ADDRESS_ENV)
            .unwrap_or_default()
            .to_string();
        let port = parse_tcp_port(env.get(DATABASE_SERVER_PORT_ENV).unwrap_or_default().trim());
        if !system.is_empty() {
            details.push((
                "databaseSystem".to_string(),
                Val::Str(system.to_lowercase()),
            ));
        }
        let mut effective_port = port;
        if !address.trim().is_empty() {
            // The port may also be written in the address ("db.example.com:5433").
            let (host, endpoint_port) = resolve_database_server_endpoint(&address, port);
            details.push(("serverAddress".to_string(), Val::Str(host)));
            effective_port = endpoint_port;
        }
        if let Some(port) = effective_port {
            details.push(("serverPort".to_string(), Val::from(u64::from(port))));
        }
        details
    }

    /// `probePosture`: connect with the posture's own short timeouts, ping, read the version.
    /// Reachable means the server answered with this login.
    pub async fn probe_posture(&self, env: &EnvSource) -> DatabasePostureProbe {
        let mut details = Self::identity_details(env);
        let unreachable = |reason: String, details: Vec<(String, Val)>| DatabasePostureProbe {
            tool_version: None,
            reachable: false,
            reach_error: Some(reason),
            details,
        };
        let settings = match resolve_database_settings(env) {
            Ok(settings) => settings,
            Err(problem) => return unreachable(problem, details),
        };
        let scrub = |text: String| Self::scrub(&text, &settings.password);
        details.push((
            "databaseEngine".to_string(),
            Val::Str(engine_wire(settings.engine).to_string()),
        ));
        details.push((
            "connectionEndpoint".to_string(),
            Val::Str(settings.endpoint.clone()),
        ));
        details.push((
            "tls".to_string(),
            Val::Str(settings.tls.as_str().to_string()),
        ));
        details.push((
            "databaseUser".to_string(),
            if settings.username.is_empty() {
                Val::Null
            } else {
                Val::Str(settings.username.clone())
            },
        ));
        details.push((
            "credentialSource".to_string(),
            Val::Str(settings.credential_source.clone()),
        ));
        details.push(("agentLogin".to_string(), Val::Bool(settings.is_agent_login)));
        if settings.engine == DatabaseEngine::MongoDb {
            return unreachable(
                "The Database AI agent does not run its diagnostics on MongoDB yet, so it does not check the server.".to_string(),
                details,
            );
        }
        let connect_timeout_ms = self
            .posture_connect_timeout_ms
            .min(self.posture_timeout_ms)
            .max(1);
        let options = match Self::build_connect_options(&settings, None, connect_timeout_ms) {
            Ok(options) => options,
            Err(problem) => return unreachable(problem, details),
        };
        let started = Instant::now();
        let opened = tokio::time::timeout(
            Duration::from_millis(connect_timeout_ms),
            self.open(&settings, &options),
        )
        .await;
        let mut connection = match opened {
            Ok(Ok(connection)) => connection,
            Ok(Err(err)) => {
                return unreachable(
                    scrub(format!(
                        "Could not connect to the {} server at {}: {}",
                        settings.server_name,
                        settings.endpoint,
                        describe_connection_error(&err, &settings, connect_timeout_ms)
                    )),
                    details,
                )
            }
            Err(_) => {
                return unreachable(
                    scrub(format!(
                        "Could not connect to the {} server at {}: {}",
                        settings.server_name,
                        settings.endpoint,
                        describe_silence(&settings, connect_timeout_ms)
                    )),
                    details,
                )
            }
        };
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let budget = self.posture_timeout_ms.saturating_sub(elapsed).max(1);
        let probed = tokio::time::timeout(
            Duration::from_millis(budget),
            connection.probe(&settings.server_name),
        )
        .await;
        let probe = match probed {
            Ok(Ok(probe)) => probe,
            Ok(Err(err)) => {
                drop(connection);
                return unreachable(
                    scrub(format!(
                        "The {} server at {} accepted the connection but did not answer: {}",
                        settings.server_name,
                        settings.endpoint,
                        describe_connection_error(&err, &settings, connect_timeout_ms)
                    )),
                    details,
                );
            }
            Err(_) => {
                drop(connection);
                return unreachable(
                    format!(
                        "The {} server at {} accepted the connection but did not answer: no answer within {} ms.",
                        settings.server_name, settings.endpoint, self.posture_timeout_ms
                    ),
                    details,
                );
            }
        };
        connection.close().await;
        for (key, value) in probe.details {
            match details.iter_mut().find(|(known, _)| *known == key) {
                Some(entry) => entry.1 = value,
                None => details.push((key, value)),
            }
        }
        DatabasePostureProbe {
            tool_version: probe.tool_version,
            reachable: true,
            reach_error: None,
            details,
        }
    }
}

/// An engine as the posture names it (`DatabaseEngine`'s values).
pub fn engine_wire(engine: DatabaseEngine) -> &'static str {
    match engine {
        DatabaseEngine::PostgreSql => "postgresql",
        DatabaseEngine::MySql => "mysql",
        DatabaseEngine::Redis => "redis",
        DatabaseEngine::MongoDb => "mongodb",
    }
}

/// Redacted with the policy's redactor, as every `db` text is.
fn redact(text: &str) -> String {
    redact_output(AiResourceType::DatabaseServer, DATABASE_PROGRAM, text)
}

/// `finish`: the job's result for what the diagnostics answered.
fn finish(call: &DatabaseCall, outcome: DiagnosticOutcome) -> ResourceCommandExecutionResult {
    let scrub = |text: &str| DatabaseExecutor::scrub(text, &call.settings.password);
    let (sections, reason) = match outcome {
        DiagnosticOutcome::NotRun(reason) => return never_ran(redact(&scrub(&reason))),
        DiagnosticOutcome::Ok(sections) => (sections, None),
        DiagnosticOutcome::Failed { sections, reason } => (sections, Some(reason)),
    };
    let rendered = redact(&scrub(&output::render_sections(&sections)));
    let (stdout, stdout_capped) = cap_output_bytes(&rendered, MAX_RESOURCE_OUTPUT_BYTES);
    match reason {
        None => ResourceCommandExecutionResult {
            success: true,
            exit_code: 0,
            stdout,
            stderr: String::new(),
            truncated: stdout_capped,
            error: None,
        },
        Some(reason) => {
            let reason = redact(&scrub(&reason));
            let (stderr, stderr_capped) = cap_output_bytes(&reason, MAX_RESOURCE_OUTPUT_BYTES);
            ResourceCommandExecutionResult {
                success: false,
                exit_code: 1,
                stdout,
                stderr,
                truncated: stdout_capped || stderr_capped,
                error: Some(reason),
            }
        }
    }
}

/// What a database command runs: one operation of Node's db catalog, as the policy read it, on
/// the engine `DATABASE_SYSTEM` names - never SQL or a database command the model wrote.
pub async fn execute_database_command(
    env: &EnvSource,
    cmd: &GuardedCommand,
) -> ResourceCommandExecutionResult {
    DatabaseExecutor::new().execute(env, cmd).await
}
