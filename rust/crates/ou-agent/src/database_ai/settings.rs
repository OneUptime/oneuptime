//! How the Database AI agent reaches its database (Node's `Executors/Database/
//! DatabaseSettings.ts`): the engine, the address, the login and TLS, read from the `.env` it
//! shares with the Database Agent's collector, with the meaning the collector gives each:
//!
//! - `DATABASE_SYSTEM`: the engine (postgresql, mysql, mariadb, redis, valkey, mongodb, ...);
//! - `DATABASE_ENDPOINT`: host:port to connect to (the collector's endpoint, never the identity
//!   `DATABASE_SERVER_ADDRESS`), or `DATABASE_ENDPOINT_HOST` / `_PORT` apart;
//! - `DATABASE_USERNAME` / `_PASSWORD`: the collector's monitoring login, every `$` doubled
//!   (the collector expands `$` once more), which the agent halves back;
//! - `DATABASE_TLS_INSECURE` (true, the default, connects without TLS) and
//!   `DATABASE_TLS_INSECURE_SKIP_VERIFY` (true accepts any certificate);
//!
//! plus the AI agent's own: `ONEUPTIME_AI_DATABASE_USERNAME` / `_PASSWORD` (a login of its own,
//! used instead of the collector's when either is set; read verbatim), `ONEUPTIME_AI_DATABASE_NAME`
//! (PostgreSQL's database, `postgres` by default; MongoDB's authentication database, `admin`) and
//! `ONEUPTIME_AI_DATABASE_CA_FILE` (a PEM CA bundle).
//!
//! Only the agent's own environment is read, and nothing here fails loudly: a missing or
//! malformed value is a problem in words an operator can act on, naming the variable to set.

use crate::data_observability::{
    raw, read_switch, resolve_endpoint, trimmed, unescape_collector_value, AI_DATABASE_CA_FILE_ENV,
    DATABASE_ENDPOINT_ENV, DATABASE_ENDPOINT_HOST_ENV, DATABASE_ENDPOINT_PORT_ENV,
    DATABASE_PASSWORD_ENV, DATABASE_SYSTEM_ENV, DATABASE_TLS_INSECURE_ENV,
    DATABASE_TLS_INSECURE_SKIP_VERIFY_ENV, DATABASE_USERNAME_ENV, WHERE_TO_SET,
};
use ou_config::EnvSource;
use ou_resource_policy::database::{parse_database_engine, DatabaseEngine, ALL_DATABASE_ENGINES};

pub const AI_DATABASE_USERNAME_ENV: &str = "ONEUPTIME_AI_DATABASE_USERNAME";
pub const AI_DATABASE_PASSWORD_ENV: &str = "ONEUPTIME_AI_DATABASE_PASSWORD";
pub const AI_DATABASE_NAME_ENV: &str = "ONEUPTIME_AI_DATABASE_NAME";

/// The database the agent connects to on PostgreSQL when `ONEUPTIME_AI_DATABASE_NAME` is empty.
pub const DEFAULT_POSTGRES_DATABASE: &str = "postgres";
/// MongoDB's authentication database when `ONEUPTIME_AI_DATABASE_NAME` is empty.
pub const DEFAULT_MONGO_AUTH_SOURCE: &str = "admin";

const MAX_DATABASE_NAME_LENGTH: usize = 128;

/// The port an engine listens on when the endpoint names none.
pub fn default_database_port(engine: DatabaseEngine) -> u16 {
    match engine {
        DatabaseEngine::PostgreSql => 5432,
        DatabaseEngine::MySql => 3306,
        DatabaseEngine::Redis => 6379,
        DatabaseEngine::MongoDb => 27017,
    }
}

/// How the agent speaks TLS: not at all (`DATABASE_TLS_INSECURE=true`, the collector's
/// default), verifying the certificate, or accepting any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseTlsMode {
    Off,
    Verify,
    NoVerify,
}

impl DatabaseTlsMode {
    /// As the posture reports it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Verify => "verify",
            Self::NoVerify => "no-verify",
        }
    }
}

/// Everything the agent needs to reach its database.
#[derive(Clone, PartialEq, Eq)]
pub struct DatabaseSettings {
    pub engine: DatabaseEngine,
    /// `DATABASE_SYSTEM` as configured, trimmed and lowercased ("mariadb", "valkey").
    pub system: String,
    /// The server as an operator names it: "PostgreSQL", "MariaDB", "Valkey".
    pub server_name: String,
    /// A host name or an IP address (IPv6 without brackets).
    pub host: String,
    pub port: u16,
    /// "host:port" for messages (IPv6 in brackets).
    pub endpoint: String,
    /// Which variable(s) the endpoint came from, for messages.
    pub endpoint_source: String,
    /// "" when there is none (Redis and MongoDB without authentication).
    pub username: String,
    /// Never logged, printed or reported; "" when there is none.
    pub password: String,
    /// Which variables the login came from.
    pub credential_source: String,
    /// The login is the AI agent's own (`ONEUPTIME_AI_DATABASE_*`).
    pub is_agent_login: bool,
    pub tls: DatabaseTlsMode,
    /// `ONEUPTIME_AI_DATABASE_CA_FILE`, read when the connection is made.
    pub ca_file: Option<String>,
    /// `ONEUPTIME_AI_DATABASE_NAME`, or `None` for the engine's default.
    pub database: Option<String>,
}

impl std::fmt::Debug for DatabaseSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseSettings")
            .field("engine", &self.engine)
            .field("system", &self.system)
            .field("endpoint", &self.endpoint)
            .field("username", &self.username)
            .field("credential_source", &self.credential_source)
            .field("tls", &self.tls)
            .field("ca_file", &self.ca_file)
            .field("database", &self.database)
            .finish_non_exhaustive()
    }
}

/// `describeDatabaseSystem`: the server as an operator names it, from `DATABASE_SYSTEM`.
pub fn describe_database_system(system: &str) -> String {
    let folded = system.trim().to_lowercase();
    let known = match folded.as_str() {
        "postgresql" | "postgres" | "pg" | "pgsql" => Some("PostgreSQL"),
        "mysql" => Some("MySQL"),
        "mariadb" => Some("MariaDB"),
        "percona" => Some("Percona Server"),
        "redis" => Some("Redis"),
        "valkey" => Some("Valkey"),
        "keydb" => Some("KeyDB"),
        "dragonfly" | "dragonflydb" => Some("Dragonfly"),
        "mongodb" | "mongo" => Some("MongoDB"),
        "microsoft.sql_server" | "sqlserver" | "mssql" => Some("Microsoft SQL Server"),
        "oracle.db" | "oracle" | "oracledb" => Some("Oracle Database"),
        "elasticsearch" => Some("Elasticsearch"),
        "opensearch" => Some("OpenSearch"),
        "memcached" => Some("Memcached"),
        _ => None,
    };
    if let Some(name) = known {
        return name.to_string();
    }
    match parse_database_engine(&folded) {
        Some(engine) => engine.display_name().to_string(),
        None => format!("\"{}\"", system.trim()),
    }
}

/// `formatDatabaseEndpoint`: "host:port", an IPv6 address in brackets.
pub fn format_database_endpoint(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// `describeUnsupportedDatabaseSystem`: why `DATABASE_SYSTEM` is not an engine the agent runs
/// its catalog on.
pub fn describe_unsupported_database_system(system: &str) -> String {
    let engines: Vec<&str> = ALL_DATABASE_ENGINES
        .iter()
        .map(|engine| engine.display_name())
        .collect();
    format!(
        "{DATABASE_SYSTEM_ENV}=\"{system}\": the Database AI agent does not support {} for AI diagnostics yet. It runs its diagnostics on {} (Valkey, KeyDB and Dragonfly as Redis). The Database Agent still collects this database's metrics; remove the AI agent's service if you do not want it running.",
        describe_database_system(system),
        engines.join(", ")
    )
}

/// Printable, no control characters, 1 to 4096 UTF-16 units.
fn is_printable(value: &str) -> bool {
    let length = value.encode_utf16().count();
    (1..=4096).contains(&length) && !value.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}')
}

/// `resolveDatabaseSettings`: everything the agent needs to reach the database, from its own
/// environment, or the first problem in words an operator can act on.
pub fn resolve_database_settings(env: &EnvSource) -> Result<DatabaseSettings, String> {
    let system = trimmed(env, DATABASE_SYSTEM_ENV).to_lowercase();
    if system.is_empty() {
        return Err(format!("{DATABASE_SYSTEM_ENV} is not set. Set it {WHERE_TO_SET} to the database engine (postgresql, mysql, mariadb, redis, valkey, mongodb, ...), the same value the collector uses."));
    }
    let Some(engine) = parse_database_engine(&system) else {
        return Err(describe_unsupported_database_system(&system));
    };
    let server_name = describe_database_system(&system);
    let (host, port) = resolve_endpoint(env, default_database_port(engine))?;
    let endpoint_source = if trimmed(env, DATABASE_ENDPOINT_ENV).is_empty() {
        format!("{DATABASE_ENDPOINT_HOST_ENV}+{DATABASE_ENDPOINT_PORT_ENV}")
    } else {
        DATABASE_ENDPOINT_ENV.to_string()
    };

    // The login: the agent's own when either of its variables is set.
    let agent_username = trimmed(env, AI_DATABASE_USERNAME_ENV);
    let agent_password = raw(env, AI_DATABASE_PASSWORD_ENV);
    let is_agent_login = !agent_username.is_empty() || !agent_password.is_empty();
    let (username, password, username_variable, password_variable) = if is_agent_login {
        (
            agent_username,
            agent_password,
            AI_DATABASE_USERNAME_ENV,
            AI_DATABASE_PASSWORD_ENV,
        )
    } else {
        (
            unescape_collector_value(&trimmed(env, DATABASE_USERNAME_ENV)),
            unescape_collector_value(&raw(env, DATABASE_PASSWORD_ENV)),
            DATABASE_USERNAME_ENV,
            DATABASE_PASSWORD_ENV,
        )
    };
    if matches!(engine, DatabaseEngine::PostgreSql | DatabaseEngine::MySql) && username.is_empty() {
        return Err(format!("{username_variable} is not set. {server_name} needs a login: set {DATABASE_USERNAME_ENV} and {DATABASE_PASSWORD_ENV} (the collector's monitoring login) or {AI_DATABASE_USERNAME_ENV} and {AI_DATABASE_PASSWORD_ENV} (a login of the AI agent's own) {WHERE_TO_SET}."));
    }
    if matches!(engine, DatabaseEngine::MongoDb | DatabaseEngine::Redis)
        && !username.is_empty()
        && password.is_empty()
    {
        let requirepass = if engine == DatabaseEngine::Redis {
            format!("; a requirepass-only server needs {password_variable} alone")
        } else {
            String::new()
        };
        return Err(format!("{username_variable} is set but {password_variable} is empty. {server_name} needs both for a user login (or neither for a server without authentication{requirepass})."));
    }

    // TLS: verify certificates by default unless DATABASE_TLS_INSECURE=true explicitly opts out.
    let insecure = read_switch(env, DATABASE_TLS_INSECURE_ENV, false)?;
    let skip_verify = read_switch(env, DATABASE_TLS_INSECURE_SKIP_VERIFY_ENV, false)?;
    let tls = if insecure {
        DatabaseTlsMode::Off
    } else if skip_verify {
        DatabaseTlsMode::NoVerify
    } else {
        DatabaseTlsMode::Verify
    };

    let ca_file = trimmed(env, AI_DATABASE_CA_FILE_ENV);
    if !ca_file.is_empty() && !is_printable(&ca_file) {
        return Err(format!("{AI_DATABASE_CA_FILE_ENV} is not a file path. Set it to the path of a PEM CA bundle mounted into the agent's container."));
    }
    let database = trimmed(env, AI_DATABASE_NAME_ENV);
    if !database.is_empty()
        && (database.encode_utf16().count() > MAX_DATABASE_NAME_LENGTH || !is_printable(&database))
    {
        return Err(format!("{AI_DATABASE_NAME_ENV} is not a database name (1-{MAX_DATABASE_NAME_LENGTH} printable characters)."));
    }

    Ok(DatabaseSettings {
        engine,
        system,
        server_name,
        endpoint: format_database_endpoint(&host, port),
        host,
        port,
        endpoint_source,
        username,
        password,
        credential_source: format!("{username_variable}/{password_variable}"),
        is_agent_login,
        tls,
        ca_file: (!ca_file.is_empty()).then_some(ca_file),
        database: (!database.is_empty()).then_some(database),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> EnvSource {
        EnvSource::from_pairs(
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string())),
        )
    }

    #[test]
    fn the_collectors_settings_are_read_as_the_collector_reads_them() -> Result<(), String> {
        let settings = resolve_database_settings(&env(&[
            ("DATABASE_SYSTEM", " MariaDB "),
            ("DATABASE_ENDPOINT", "maria.internal"),
            ("DATABASE_USERNAME", "monitor"),
            ("DATABASE_PASSWORD", "pa$$word"),
            ("DATABASE_TLS_INSECURE", "false"),
            ("DATABASE_TLS_INSECURE_SKIP_VERIFY", "1"),
        ]))?;
        assert_eq!(settings.engine, DatabaseEngine::MySql);
        assert_eq!(settings.system, "mariadb");
        assert_eq!(settings.server_name, "MariaDB");
        assert_eq!(settings.endpoint, "maria.internal:3306");
        assert_eq!(settings.endpoint_source, "DATABASE_ENDPOINT");
        assert_eq!(settings.password, "pa$word");
        assert_eq!(
            settings.credential_source,
            "DATABASE_USERNAME/DATABASE_PASSWORD"
        );
        assert!(!settings.is_agent_login);
        assert_eq!(settings.tls, DatabaseTlsMode::NoVerify);

        // The agent's own login, read verbatim; the endpoint from its two halves.
        let own = resolve_database_settings(&env(&[
            ("DATABASE_SYSTEM", "valkey"),
            ("DATABASE_ENDPOINT_HOST", "::1"),
            ("DATABASE_ENDPOINT_PORT", "6380"),
            ("DATABASE_USERNAME", "collector"),
            ("ONEUPTIME_AI_DATABASE_PASSWORD", "own$$secret"),
            ("ONEUPTIME_AI_DATABASE_NAME", "0"),
        ]))?;
        assert_eq!(own.server_name, "Valkey");
        assert_eq!(own.endpoint, "[::1]:6380");
        assert_eq!(own.host, "::1");
        assert_eq!(
            own.endpoint_source,
            "DATABASE_ENDPOINT_HOST+DATABASE_ENDPOINT_PORT"
        );
        assert_eq!(own.username, "");
        assert_eq!(own.password, "own$$secret");
        assert!(own.is_agent_login);
        assert_eq!(own.tls, DatabaseTlsMode::Verify);
        assert_eq!(own.database.as_deref(), Some("0"));
        Ok(())
    }

    #[test]
    fn a_problem_names_the_variable_to_set() {
        let problem = |pairs: &[(&str, &str)]| resolve_database_settings(&env(pairs)).err();
        assert!(problem(&[]).is_some_and(|p| p.starts_with("DATABASE_SYSTEM is not set.")));
        assert_eq!(
            problem(&[("DATABASE_SYSTEM", "mssql")]),
            Some("DATABASE_SYSTEM=\"mssql\": the Database AI agent does not support Microsoft SQL Server for AI diagnostics yet. It runs its diagnostics on PostgreSQL, MySQL/MariaDB, Redis, MongoDB (Valkey, KeyDB and Dragonfly as Redis). The Database Agent still collects this database's metrics; remove the AI agent's service if you do not want it running.".to_string())
        );
        assert!(problem(&[("DATABASE_SYSTEM", "postgresql")])
            .is_some_and(|p| p.starts_with("DATABASE_ENDPOINT is not set.")));
        assert!(problem(&[
            ("DATABASE_SYSTEM", "postgresql"),
            ("DATABASE_ENDPOINT", "postgres://user:pw@db:5432")
        ])
        .is_some_and(|p| p.contains("holds an \"@\"") && !p.contains("pw")));
        assert_eq!(
            problem(&[("DATABASE_SYSTEM", "postgresql"), ("DATABASE_ENDPOINT", "db:5432")]),
            Some("DATABASE_USERNAME is not set. PostgreSQL needs a login: set DATABASE_USERNAME and DATABASE_PASSWORD (the collector's monitoring login) or ONEUPTIME_AI_DATABASE_USERNAME and ONEUPTIME_AI_DATABASE_PASSWORD (a login of the AI agent's own) in the .env file the AI agent shares with the Database Agent (or the agent container's environment).".to_string())
        );
        assert_eq!(
            problem(&[
                ("DATABASE_SYSTEM", "redis"),
                ("DATABASE_ENDPOINT", "cache:6379"),
                ("DATABASE_USERNAME", "agent")
            ]),
            Some("DATABASE_USERNAME is set but DATABASE_PASSWORD is empty. Redis needs both for a user login (or neither for a server without authentication; a requirepass-only server needs DATABASE_PASSWORD alone).".to_string())
        );
        assert!(problem(&[
            ("DATABASE_SYSTEM", "mongodb"),
            ("DATABASE_ENDPOINT", "mongo:27017"),
            ("DATABASE_TLS_INSECURE", "maybe")
        ])
        .is_some_and(|p| p.starts_with("DATABASE_TLS_INSECURE=\"maybe\" is not true or false.")));
        assert!(problem(&[
            ("DATABASE_SYSTEM", "mongodb"),
            ("DATABASE_ENDPOINT", "mongo:27017"),
            ("ONEUPTIME_AI_DATABASE_NAME", &"d".repeat(129))
        ])
        .is_some_and(|p| p.starts_with("ONEUPTIME_AI_DATABASE_NAME is not a database name")));
    }
}
