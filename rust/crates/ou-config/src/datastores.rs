//! Where PostgreSQL and ClickHouse are, read from the settings the Node
//! release reads, with its defaults (`Server/EnvironmentConfig.ts`,
//! `Server/Utils/AnalyticsDatabase/ClusterConfig.ts`), so a `config.env`
//! written for it works unchanged.

use crate::{ConfigWarning, EnvSource, PasswordFile};
use serde::{Deserialize, Serialize};
use std::fmt;

/// The database of OneUptime's own PgBouncer whose connections each stay one session, whatever
/// mode it hands out the others in (`docker-compose.scale.yml`, the chart's `pgbouncer.yaml`).
const SESSION_DATABASE: &str = "oneuptime_session";

/// Whether OneUptime reaches PostgreSQL through PgBouncer (Node's `isPostgresBehindPgBouncer`):
/// the chart says so in `DATABASE_POOLER`, and Compose has PgBouncer as `DATABASE_HOST`.
pub fn is_postgres_behind_pgbouncer(env: &EnvSource) -> bool {
    env.get_non_empty("DATABASE_POOLER")
        .or_else(|| env.get_non_empty("DATABASE_HOST"))
        .is_some_and(|pooler| pooler.eq_ignore_ascii_case("pgbouncer"))
}

/// TLS to PostgreSQL (`DATABASE_SSL_*`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostgresTls {
    /// PEM of the CA that signs the server's certificate (`DATABASE_SSL_CA`).
    pub ca_pem: Option<String>,
    /// PEM of the client certificate (`DATABASE_SSL_CERT`).
    pub cert_pem: Option<String>,
    /// PEM of the client key (`DATABASE_SSL_KEY`).
    #[serde(skip_serializing, default)]
    pub key_pem: Option<String>,
    /// The server's certificate is checked, for `DATABASE_HOST`
    /// (`DATABASE_SSL_REJECT_UNAUTHORIZED`).
    pub verify: bool,
}

impl fmt::Debug for PostgresTls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PostgresTls")
            .field("ca_pem", &self.ca_pem.is_some())
            .field("cert_pem", &self.cert_pem.is_some())
            .field("key_pem", &self.key_pem.as_ref().map(|_| "<redacted>"))
            .field("verify", &self.verify)
            .finish()
    }
}

/// The PostgreSQL OneUptime keeps its records in.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostgresSettings {
    /// `DATABASE_HOST` (default `postgres`).
    pub host: String,
    /// `DATABASE_PORT` (default `5432`).
    pub port: u16,
    /// `DATABASE_USERNAME` (default `postgres`).
    pub username: String,
    /// `DATABASE_PASSWORD` (default `password`), or what the file `DATABASE_PASSWORD_FILE` names
    /// held when these settings were read ([`EnvSource::database_password_file`]).
    #[serde(skip_serializing, default)]
    pub password: String,
    /// `DATABASE_NAME` (default `oneuptimedb`).
    pub database: String,
    /// TLS, when `DATABASE_SSL_ENABLED`, a CA, or a certificate and key ask for it.
    pub tls: Option<PostgresTls>,
    /// `DATABASE_CONNECTION_TIMEOUT_MS`: how long to wait for a connection,
    /// in milliseconds (default `5000`).
    pub connect_timeout_ms: u64,
}

impl fmt::Debug for PostgresSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PostgresSettings")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("database", &self.database)
            .field("tls", &self.tls)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .finish()
    }
}

impl PostgresSettings {
    /// The read replica beside this primary (`DATABASE_READ_REPLICA_HOST`,
    /// which the Helm chart sets when CloudNativePG runs more than one
    /// instance, or from `externalPostgres.readReplica`), as the Node
    /// release's `replication.slaves` read it (#14692): the primary's port,
    /// user and password where the replica has none of its own
    /// (`DATABASE_READ_REPLICA_PORT`, `_USERNAME`, `_PASSWORD`), and its
    /// database, TLS and connection timeout. None without a host. A port that
    /// is none is a warning, and the primary's.
    pub fn read_replica(
        &self,
        env: &EnvSource,
        warnings: &mut Vec<ConfigWarning>,
    ) -> Option<PostgresSettings> {
        let host = env.get_non_empty("DATABASE_READ_REPLICA_HOST")?;
        Some(PostgresSettings {
            host,
            port: env.parse_port("DATABASE_READ_REPLICA_PORT", self.port, warnings),
            // Node: `DATABASE_READ_REPLICA_USERNAME?.trim() || DatabaseUsername`.
            username: env
                .get_non_empty("DATABASE_READ_REPLICA_USERNAME")
                .unwrap_or_else(|| self.username.clone()),
            // Node: `DATABASE_READ_REPLICA_PASSWORD || <the primary's>`, as set.
            password: env
                .get("DATABASE_READ_REPLICA_PASSWORD")
                .filter(|value| !value.is_empty())
                .map_or_else(|| self.password.clone(), ToString::to_string),
            ..self.clone()
        })
    }

    /// Where a connection that has to stay one session goes, when this address may hand out its
    /// connections by transaction (#17260): PostgreSQL's own address (`DATABASE_DIRECT_HOST`, or
    /// this one, at `DATABASE_DIRECT_PORT`), or the database OneUptime's own PgBouncer keeps for
    /// such connections. None where nothing says that a pooler is in between.
    pub fn for_sessions(
        &self,
        env: &EnvSource,
        warnings: &mut Vec<ConfigWarning>,
    ) -> Option<PostgresSettings> {
        let host = env.get_non_empty("DATABASE_DIRECT_HOST");
        if host.is_some() || env.get_non_empty("DATABASE_DIRECT_PORT").is_some() {
            return Some(PostgresSettings {
                host: host.unwrap_or_else(|| self.host.clone()),
                port: env.parse_port("DATABASE_DIRECT_PORT", 5432, warnings),
                ..self.clone()
            });
        }
        is_postgres_behind_pgbouncer(env).then(|| PostgresSettings {
            database: SESSION_DATABASE.to_string(),
            ..self.clone()
        })
    }
}

/// The ClickHouse OneUptime keeps telemetry in.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClickHouseSettings {
    /// `http(s)://CLICKHOUSE_HOST:CLICKHOUSE_PORT` (default `http://clickhouse:8123`);
    /// HTTPS with `CLICKHOUSE_IS_HOST_HTTPS`, `CLICKHOUSE_TLS_ENABLED`, a CA,
    /// or a certificate and key.
    pub url: String,
    /// `CLICKHOUSE_USER` (default `default`).
    pub username: String,
    /// `CLICKHOUSE_PASSWORD`, or the file `CLICKHOUSE_PASSWORD_FILE` names (default `password`).
    #[serde(skip_serializing, default)]
    pub password: String,
    /// `CLICKHOUSE_DATABASE` (default `oneuptime`).
    pub database: String,
    /// `CLICKHOUSE_CLUSTER_NAME` (default `oneuptime`).
    pub cluster: String,
    /// `CLICKHOUSE_SHARDING_KEY`: replaces every table's own sharding key.
    pub sharding_key: Option<String>,
    /// TLS with a CA of the install's own (`CLICKHOUSE_TLS_*`).
    #[serde(skip)]
    pub tls: Option<ClickHouseTls>,
}

/// TLS to ClickHouse beyond the public CAs, as the Node release sets it up
/// (`Server/Infrastructure/ClickhouseConfig.ts`).
#[derive(Clone, PartialEq, Eq)]
pub struct ClickHouseTls {
    /// PEM of the CA ClickHouse's certificate is checked against, and the
    /// only one trusted (`CLICKHOUSE_TLS_CA`).
    pub ca_pem: String,
    /// PEM of the certificate and the key presented to ClickHouse
    /// (`CLICKHOUSE_TLS_CERT`, `CLICKHOUSE_TLS_KEY`): only with the CA, as
    /// the Node release presents them.
    pub client_pem: Option<(String, String)>,
}

impl fmt::Debug for ClickHouseTls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClickHouseTls")
            .field("client_certificate", &self.client_pem.is_some())
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for ClickHouseSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClickHouseSettings")
            .field("url", &self.url)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .field("database", &self.database)
            .field("cluster", &self.cluster)
            .field("sharding_key", &self.sharding_key)
            .field("tls", &self.tls)
            .finish()
    }
}

/// The ClickHouse endpoint the server's reads go to, beside the primary
/// that takes every other statement (`CLICKHOUSE_READ_*`, the Node release's
/// `readDataSourceOptions`, #14692).
#[derive(Clone, PartialEq, Eq)]
pub struct ClickHouseReadEndpoint {
    /// `CLICKHOUSE_READ_HOST` and `CLICKHOUSE_READ_PORT` (default the
    /// primary's port), over HTTP or HTTPS as the primary is.
    pub url: String,
    /// `CLICKHOUSE_READ_USERNAME`, or `CLICKHOUSE_READ_USER` (default the
    /// primary's user).
    pub username: String,
    /// `CLICKHOUSE_READ_PASSWORD` (default the primary's).
    pub password: String,
}

impl fmt::Debug for ClickHouseReadEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClickHouseReadEndpoint")
            .field("url", &self.url)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

impl ClickHouseSettings {
    /// The cluster OneUptime's tables are on (`CLICKHOUSE_CLUSTER_NAME`): `oneuptime` when it
    /// names none.
    pub fn cluster_of(env: &EnvSource) -> String {
        env.get_non_empty("CLICKHOUSE_CLUSTER_NAME")
            .unwrap_or_else(|| "oneuptime".to_string())
    }

    /// The endpoint reads go to, when `CLICKHOUSE_READ_HOST` names one, as
    /// the Node release read it: the primary's port, user and password where
    /// the read endpoint has none of its own. A port that is none is a
    /// warning, and the primary's.
    pub fn read_endpoint(
        &self,
        env: &EnvSource,
        warnings: &mut Vec<ConfigWarning>,
    ) -> Option<ClickHouseReadEndpoint> {
        let host = env.get_non_empty("CLICKHOUSE_READ_HOST")?;
        let scheme = self.url.split("://").next().unwrap_or("http");
        // `from_env` says what is wrong with the primary's port.
        let primary_port = env.parse_port("CLICKHOUSE_PORT", 8123, &mut Vec::new());
        let port = env.parse_port("CLICKHOUSE_READ_PORT", primary_port, warnings);
        Some(ClickHouseReadEndpoint {
            url: format!("{scheme}://{host}:{port}"),
            username: env
                .get_non_empty("CLICKHOUSE_READ_USERNAME")
                .or_else(|| env.get_non_empty("CLICKHOUSE_READ_USER"))
                .unwrap_or_else(|| self.username.clone()),
            password: env
                .get("CLICKHOUSE_READ_PASSWORD")
                .filter(|value| !value.is_empty())
                .map_or_else(|| self.password.clone(), ToString::to_string),
        })
    }
}

/// Where the datastores are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatastoreConfig {
    /// PostgreSQL.
    pub postgres: PostgresSettings,
    /// ClickHouse.
    pub clickhouse: ClickHouseSettings,
    /// Settings that were not usable, and the defaults used instead.
    pub warnings: Vec<ConfigWarning>,
}

impl DatastoreConfig {
    /// Reads them from `env`, after `EnvSource::expand_secret_files`.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let text = |key: &str, default: &str| {
            env.get_non_empty(key)
                .unwrap_or_else(|| default.to_string())
        };
        // Node reads these with `|| default`: an empty value is the default.
        let password = |key: &str| {
            env.get(key)
                .filter(|value| !value.is_empty())
                .unwrap_or("password")
                .to_string()
        };

        let ca_pem = env.get_non_empty("DATABASE_SSL_CA");
        let cert_pem = env.get_non_empty("DATABASE_SSL_CERT");
        let key_pem = env.get_non_empty("DATABASE_SSL_KEY");
        let ssl_enabled = env.parse_switch("DATABASE_SSL_ENABLED", false, false, &mut warnings);
        let has_material = ca_pem.is_some() || cert_pem.is_some() || key_pem.is_some();
        // Checked unless told otherwise, when there is nothing of one's own
        // to check it with; not checked by default when there is (#12856).
        let verify = env.parse_switch(
            "DATABASE_SSL_REJECT_UNAUTHORIZED",
            !has_material,
            false,
            &mut warnings,
        );
        let tls = (ssl_enabled || ca_pem.is_some() || (cert_pem.is_some() && key_pem.is_some()))
            .then_some(PostgresTls {
                ca_pem,
                cert_pem,
                key_pem,
                verify,
            });

        let postgres = PostgresSettings {
            host: text("DATABASE_HOST", "postgres"),
            port: env.parse_port("DATABASE_PORT", 5432, &mut warnings),
            username: text("DATABASE_USERNAME", "postgres"),
            password: env
                .database_password_file()
                .map_or_else(|| password("DATABASE_PASSWORD"), PasswordFile::password),
            database: text("DATABASE_NAME", "oneuptimedb"),
            tls,
            connect_timeout_ms: env
                .parse_int(
                    "DATABASE_CONNECTION_TIMEOUT_MS",
                    5000,
                    Some(1),
                    None,
                    &mut warnings,
                )
                .unsigned_abs(),
        };

        let tls_ca = env.get_non_empty("CLICKHOUSE_TLS_CA");
        let tls_cert = env.get_non_empty("CLICKHOUSE_TLS_CERT");
        let tls_key = env.get_non_empty("CLICKHOUSE_TLS_KEY");
        let https = env.parse_switch("CLICKHOUSE_IS_HOST_HTTPS", false, false, &mut warnings)
            || env.parse_switch("CLICKHOUSE_TLS_ENABLED", false, false, &mut warnings)
            || tls_ca.is_some()
            || (tls_cert.is_some() && tls_key.is_some());
        let clickhouse = ClickHouseSettings {
            url: format!(
                "{}://{}:{}",
                if https { "https" } else { "http" },
                text("CLICKHOUSE_HOST", "clickhouse"),
                env.parse_port("CLICKHOUSE_PORT", 8123, &mut warnings)
            ),
            username: text("CLICKHOUSE_USER", "default"),
            password: password("CLICKHOUSE_PASSWORD"),
            database: env
                .get("CLICKHOUSE_DATABASE")
                .filter(|value| !value.is_empty())
                .unwrap_or("oneuptime")
                .to_string(),
            cluster: ClickHouseSettings::cluster_of(env),
            sharding_key: env.get_non_empty("CLICKHOUSE_SHARDING_KEY"),
            tls: tls_ca.map(|ca_pem| ClickHouseTls {
                ca_pem,
                client_pem: tls_cert.zip(tls_key),
            }),
        };

        Self {
            postgres,
            clickhouse,
            warnings,
        }
    }
}

/// How long a statement of the server may run when
/// `DATABASE_STATEMENT_TIMEOUT_MS` is unset: Node's 30 s.
pub const NODE_STATEMENT_TIMEOUT_MS: u64 = 30_000;

/// How long a statement of a schema migration waits for a lock when
/// `DATABASE_MIGRATION_LOCK_TIMEOUT_MS` is unset: Node's 2 s, below the 3 s
/// the server's own statements wait, so a query queued behind a migration's
/// lock is delayed and never failed.
pub const NODE_MIGRATION_LOCK_TIMEOUT_MS: u64 = 2_000;

/// How long a schema migration that ran out of its lock wait is tried again
/// when `DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS` is unset: Node's ten
/// minutes.
pub const NODE_MIGRATION_LOCK_RETRY_TIMEOUT_MS: u64 = 600_000;

/// How the statements of a schema migration wait for the locks of the tables
/// they change, as the Node release's `SchemaMigrationRunner` held them
/// (#14400, #14725): each waits at most the lock timeout, and a migration
/// that runs out rolls back and is tried again for the retry window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MigrationLockSettings {
    /// `DATABASE_MIGRATION_LOCK_TIMEOUT_MS`: the longest a statement waits
    /// for a lock; unset, Node's 2 s; 0 (none), as long as it takes.
    pub lock_timeout_ms: Option<u64>,
    /// `DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS`: how long one migration
    /// that ran out keeps being tried again; unset, Node's ten minutes; 0
    /// never. 0 without a lock timeout, as a migration then never runs out.
    pub retry_for_ms: u64,
}

impl MigrationLockSettings {
    /// The settings `env` sets, each a whole number of 0 or more, else its
    /// default with a warning, as Node's `parseIntEnvVar` read them.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Self {
        let mut read = |key: &str, default: u64| {
            let default = i64::try_from(default).unwrap_or(i64::MAX);
            let value = env.parse_int(key, default, Some(0), None, warnings);
            u64::try_from(value).unwrap_or(0)
        };
        let lock_timeout_ms = Some(read(
            "DATABASE_MIGRATION_LOCK_TIMEOUT_MS",
            NODE_MIGRATION_LOCK_TIMEOUT_MS,
        ))
        .filter(|ms| *ms > 0);
        let retry_for_ms = read(
            "DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS",
            NODE_MIGRATION_LOCK_RETRY_TIMEOUT_MS,
        );
        Self {
            lock_timeout_ms,
            retry_for_ms: lock_timeout_ms.map_or(0, |_| retry_for_ms),
        }
    }
}

/// How long a statement of the server may run before the client cancels it on
/// PostgreSQL when `DATABASE_QUERY_TIMEOUT_MS` is unset: Node's
/// `DATABASE_STATEMENT_TIMEOUT_MS + 5000` (so 35 s by default, letting
/// PostgreSQL's own `statement_timeout` win first where it applies, #15434).
pub const NODE_QUERY_TIMEOUT_SLACK_MS: u64 = 5_000;

/// Default client-side PostgreSQL query timeout when both
/// `DATABASE_STATEMENT_TIMEOUT_MS` and `DATABASE_QUERY_TIMEOUT_MS` are unset:
/// Node's 35 s (`30_000 + 5_000`).
pub const NODE_QUERY_TIMEOUT_MS: u64 = NODE_STATEMENT_TIMEOUT_MS + NODE_QUERY_TIMEOUT_SLACK_MS;

/// How long a statement of the server waits for a lock when
/// `DATABASE_LOCK_TIMEOUT_MS` is unset: Node's 3 s, the `lock_timeout` the
/// PostgreSQL of Docker Compose and of the chart sets.
pub const NODE_LOCK_TIMEOUT_MS: u64 = 3_000;

/// How long a transaction of the server may sit idle when
/// `DATABASE_IDLE_IN_TRANSACTION_TIMEOUT_MS` is unset: Node's minute, the
/// `idle_in_transaction_session_timeout` of the same PostgreSQL.
pub const NODE_IDLE_IN_TRANSACTION_TIMEOUT_MS: u64 = 60_000;

/// After how long idle PostgreSQL ends a session of the server when
/// `DATABASE_IDLE_SESSION_TIMEOUT_MS` is unset: Node's 5 minutes, above the
/// pool's own 30 s, so the pool closes a healthy idle connection first.
pub const NODE_IDLE_SESSION_TIMEOUT_MS: u64 = 300_000;

/// How long the server's pool keeps an idle connection when
/// `DATABASE_IDLE_TIMEOUT_MS` is unset: Node's 30 s.
pub const NODE_IDLE_TIMEOUT_MS: u64 = 30_000;

/// How old a connection of the server's pool may be when
/// `DATABASE_CONNECTION_MAX_LIFETIME_MS` is unset: Node's 10 minutes.
pub const NODE_CONNECTION_MAX_LIFETIME_MS: u64 = 600_000;

/// After how long idle PostgreSQL probes a connection of the server when
/// `DATABASE_KEEPALIVE_INITIAL_DELAY_MS` is unset: Node's 10 s.
pub const NODE_KEEPALIVE_INITIAL_DELAY_MS: u64 = 10_000;

/// How the server's PostgreSQL connections are held, as the Node release's
/// pool held them (`Server/Infrastructure/Postgres/DataSourceOptions.ts`,
/// #14400): the session settings each connection asks for when it opens, and
/// the pool's own timings. Unset, each is Node's (#14725): an idle
/// connection is kept 30 s, a connection is replaced at 10 minutes old,
/// PostgreSQL probes one idle 10 s, statements run without JIT, a statement
/// runs at most 30 s and waits at most 3 s for a lock, a transaction may sit
/// idle a minute - the lock and idle limits as the PostgreSQL of Docker
/// Compose and of the chart already set for every session - and PostgreSQL
/// ends a session idle 5 minutes (the queue's listeners and the sessions that
/// hold a job's advisory lock keep theirs open). They hold the server's pool,
/// never `oneuptime migrate`'s: what runs longer than 30 s by design (the
/// migrations, the startup migrations, the backups' `pg_dump`) runs on
/// connections of its own, and the few statements that need another limit
/// set their own with `SET LOCAL statement_timeout`, as Node's did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostgresSessionSettings {
    /// `DATABASE_STATEMENT_TIMEOUT_MS`: `statement_timeout`; unset, Node's
    /// 30 s; 0, none.
    pub statement_timeout_ms: u64,
    /// `DATABASE_QUERY_TIMEOUT_MS`: how long the server waits for PostgreSQL's
    /// next answer to a statement before it stops it and closes its connection
    /// (#15434, #17633); unset, `statement_timeout_ms + 5000` (35 s); 0, for ever.
    pub query_timeout_ms: u64,
    /// `DATABASE_LOCK_TIMEOUT_MS`: `lock_timeout`; unset, Node's 3 s; 0, none.
    pub lock_timeout_ms: u64,
    /// `DATABASE_IDLE_IN_TRANSACTION_TIMEOUT_MS`:
    /// `idle_in_transaction_session_timeout`; unset, Node's minute; 0, none.
    pub idle_in_transaction_session_timeout_ms: u64,
    /// `DATABASE_IDLE_SESSION_TIMEOUT_MS`: `idle_session_timeout`
    /// (PostgreSQL 14 or later); unset, Node's 5 minutes; 0, none.
    pub idle_session_timeout_ms: u64,
    /// `DATABASE_DISABLE_JIT`: `jit = off`, as unset (Node's default); false,
    /// the server's own.
    pub disable_jit: bool,
    /// `DATABASE_KEEPALIVE_INITIAL_DELAY_MS`: PostgreSQL probes a connection
    /// idle this long (`tcp_keepalives_idle`, in whole seconds, rounded up), so
    /// the backend of a client that died is closed; unset, Node's 10 s; 0, the
    /// operating system's.
    pub keepalive_initial_delay_ms: u64,
    /// `DATABASE_IDLE_TIMEOUT_MS`: how long the pool keeps a connection that
    /// is idle (0: for ever); unset, Node's 30 s. `None` leaves sqlx's own.
    pub idle_timeout_ms: Option<u64>,
    /// `DATABASE_CONNECTION_MAX_LIFETIME_MS`: how old a connection the pool
    /// hands out may be (0: any age); unset, Node's 10 minutes. `None` leaves
    /// sqlx's own.
    pub max_lifetime_ms: Option<u64>,
    /// `DATABASE_SLOW_QUERY_LOG_THRESHOLD_MS`: a statement slower than this
    /// is logged as a warning (0: none is); unset, sqlx's 1 second.
    pub slow_statement_ms: Option<u64>,
}

impl PostgresSessionSettings {
    /// The settings `env` sets, each a whole number of 0 or more (or true or
    /// false), else its default with a warning, as Node's `parseIntEnvVar` and
    /// `parseBooleanEnvVar` read them.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Self {
        let mut read = |key: &str| {
            env.get_non_empty(key)?;
            let value = env.parse_int(key, -1, Some(0), None, warnings);
            u64::try_from(value).ok()
        };
        let statement_timeout_ms =
            read("DATABASE_STATEMENT_TIMEOUT_MS").unwrap_or(NODE_STATEMENT_TIMEOUT_MS);
        let query_timeout_ms = read("DATABASE_QUERY_TIMEOUT_MS")
            .unwrap_or_else(|| statement_timeout_ms.saturating_add(NODE_QUERY_TIMEOUT_SLACK_MS));
        Self {
            statement_timeout_ms,
            query_timeout_ms,
            lock_timeout_ms: read("DATABASE_LOCK_TIMEOUT_MS").unwrap_or(NODE_LOCK_TIMEOUT_MS),
            idle_in_transaction_session_timeout_ms: read("DATABASE_IDLE_IN_TRANSACTION_TIMEOUT_MS")
                .unwrap_or(NODE_IDLE_IN_TRANSACTION_TIMEOUT_MS),
            idle_session_timeout_ms: read("DATABASE_IDLE_SESSION_TIMEOUT_MS")
                .unwrap_or(NODE_IDLE_SESSION_TIMEOUT_MS),
            keepalive_initial_delay_ms: read("DATABASE_KEEPALIVE_INITIAL_DELAY_MS")
                .unwrap_or(NODE_KEEPALIVE_INITIAL_DELAY_MS),
            idle_timeout_ms: Some(read("DATABASE_IDLE_TIMEOUT_MS").unwrap_or(NODE_IDLE_TIMEOUT_MS)),
            max_lifetime_ms: Some(
                read("DATABASE_CONNECTION_MAX_LIFETIME_MS")
                    .unwrap_or(NODE_CONNECTION_MAX_LIFETIME_MS),
            ),
            slow_statement_ms: read("DATABASE_SLOW_QUERY_LOG_THRESHOLD_MS"),
            disable_jit: env.parse_switch("DATABASE_DISABLE_JIT", true, false, warnings),
        }
    }

    /// The settings a connection asks for as it opens (libpq's `options`
    /// startup parameter, `-c name=value` each), in Node's units: none when
    /// nothing is set. Behind PgBouncer they need `options` in its
    /// `ignore_startup_parameters`, which the chart's and Docker Compose's
    /// PgBouncer have: it then accepts them and drops them, as it did
    /// Node's.
    pub fn startup_options(&self) -> Vec<(&'static str, String)> {
        let mut options = Vec::new();
        let mut milliseconds = |name: &'static str, ms: u64| {
            if ms > 0 {
                options.push((name, ms.to_string()));
            }
        };
        milliseconds("statement_timeout", self.statement_timeout_ms);
        milliseconds("lock_timeout", self.lock_timeout_ms);
        milliseconds(
            "idle_in_transaction_session_timeout",
            self.idle_in_transaction_session_timeout_ms,
        );
        milliseconds("idle_session_timeout", self.idle_session_timeout_ms);
        if self.keepalive_initial_delay_ms > 0 {
            let seconds = self.keepalive_initial_delay_ms.div_ceil(1000);
            options.push(("tcp_keepalives_idle", seconds.to_string()));
        }
        if self.disable_jit {
            options.push(("jit", "off".to_string()));
        }
        options
    }

    /// Client-side query timeout (`DATABASE_QUERY_TIMEOUT_MS`): `None` when `0`
    /// (disabled), otherwise `Some(Duration::from_millis(query_timeout_ms))`.
    pub fn query_timeout(&self) -> Option<std::time::Duration> {
        (self.query_timeout_ms > 0).then(|| std::time::Duration::from_millis(self.query_timeout_ms))
    }
}

/// How many connections a server process's PostgreSQL pool opens at most:
/// `DATABASE_MAX_OPEN_CONNECTIONS`, a whole number of 1 or more, as Node's
/// pool read it, else `default` (#14400). Docker Compose and the Helm chart
/// set it per service, lower for the ingress, and an operator lowers it to
/// keep every pool within what a pooler or a managed PostgreSQL allows. A
/// value that is not such a number is a warning, and `default`.
pub fn postgres_pool_size(env: &EnvSource, default: u32, warnings: &mut Vec<ConfigWarning>) -> u32 {
    let size = env.parse_int(
        "DATABASE_MAX_OPEN_CONNECTIONS",
        i64::from(default),
        Some(1),
        Some(i64::from(u32::MAX)),
        warnings,
    );
    u32::try_from(size).unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> EnvSource {
        EnvSource::from_pairs(pairs.iter().copied())
    }

    #[test]
    fn the_defaults_are_the_node_releases() {
        let config = DatastoreConfig::from_env(&EnvSource::new());
        assert_eq!(config.postgres.host, "postgres");
        assert_eq!(config.postgres.port, 5432);
        assert_eq!(config.postgres.username, "postgres");
        assert_eq!(config.postgres.password, "password");
        assert_eq!(config.postgres.database, "oneuptimedb");
        assert_eq!(config.postgres.tls, None);
        assert_eq!(config.postgres.connect_timeout_ms, 5000);
        assert_eq!(config.clickhouse.url, "http://clickhouse:8123");
        assert_eq!(config.clickhouse.username, "default");
        assert_eq!(config.clickhouse.password, "password");
        assert_eq!(config.clickhouse.database, "oneuptime");
        assert_eq!(config.clickhouse.cluster, "oneuptime");
        assert_eq!(config.clickhouse.sharding_key, None);
        assert!(config.warnings.is_empty());
    }

    #[test]
    fn settings_are_read_as_config_env_writes_them() {
        let config = DatastoreConfig::from_env(&env(&[
            ("DATABASE_HOST", "db.internal"),
            ("DATABASE_PORT", "6543"),
            ("DATABASE_USERNAME", "oneuptime"),
            ("DATABASE_PASSWORD", "s3cret"),
            ("DATABASE_NAME", "records"),
            ("DATABASE_CONNECTION_TIMEOUT_MS", "250"),
            ("CLICKHOUSE_HOST", "ch.internal"),
            ("CLICKHOUSE_PORT", "8443"),
            ("CLICKHOUSE_IS_HOST_HTTPS", "true"),
            ("CLICKHOUSE_USER", "writer"),
            ("CLICKHOUSE_PASSWORD", "t0ken"),
            ("CLICKHOUSE_DATABASE", "telemetry"),
            ("CLICKHOUSE_CLUSTER_NAME", "prod"),
            ("CLICKHOUSE_SHARDING_KEY", "rand()"),
        ]));
        assert_eq!(config.postgres.host, "db.internal");
        assert_eq!(config.postgres.port, 6543);
        assert_eq!(config.postgres.username, "oneuptime");
        assert_eq!(config.postgres.password, "s3cret");
        assert_eq!(config.postgres.database, "records");
        assert_eq!(config.postgres.connect_timeout_ms, 250);
        assert_eq!(config.clickhouse.url, "https://ch.internal:8443");
        assert_eq!(config.clickhouse.username, "writer");
        assert_eq!(config.clickhouse.password, "t0ken");
        assert_eq!(config.clickhouse.database, "telemetry");
        assert_eq!(config.clickhouse.cluster, "prod");
        assert_eq!(config.clickhouse.sharding_key.as_deref(), Some("rand()"));
    }

    #[test]
    fn the_read_replica_is_the_primary_but_for_what_it_has_of_its_own() {
        let replica_of = |pairs: &[(&str, &str)]| {
            let mut all = vec![
                ("DATABASE_HOST", "primary.internal"),
                ("DATABASE_PORT", "6543"),
                ("DATABASE_USERNAME", "oneuptime"),
                ("DATABASE_PASSWORD", "s3cret"),
                ("DATABASE_NAME", "records"),
                ("DATABASE_SSL_CA", "PEM"),
                ("DATABASE_CONNECTION_TIMEOUT_MS", "250"),
            ];
            all.extend_from_slice(pairs);
            let env = env(&all);
            let primary = DatastoreConfig::from_env(&env).postgres;
            let mut warnings = Vec::new();
            let replica = primary.read_replica(&env, &mut warnings);
            (primary, replica, warnings)
        };
        // No host, or a blank one: no replica, whatever else is set.
        assert_eq!(replica_of(&[("DATABASE_READ_REPLICA_PORT", "1")]).1, None);
        assert_eq!(replica_of(&[("DATABASE_READ_REPLICA_HOST", "  ")]).1, None);
        // Only a host: everything else is the primary's, its TLS and its
        // database included.
        let (primary, replica, warnings) =
            replica_of(&[("DATABASE_READ_REPLICA_HOST", " replica.internal ")]);
        assert_eq!(
            replica,
            Some(PostgresSettings {
                host: "replica.internal".to_string(),
                ..primary.clone()
            })
        );
        assert!(primary.tls.is_some());
        assert_eq!(warnings, []);
        // Empty values, as Docker Compose hands unset ones: the primary's too.
        let (primary, replica, warnings) = replica_of(&[
            ("DATABASE_READ_REPLICA_HOST", "replica.internal"),
            ("DATABASE_READ_REPLICA_PORT", ""),
            ("DATABASE_READ_REPLICA_USERNAME", ""),
            ("DATABASE_READ_REPLICA_PASSWORD", ""),
        ]);
        assert_eq!(
            replica,
            Some(PostgresSettings {
                host: "replica.internal".to_string(),
                ..primary
            })
        );
        assert_eq!(warnings, []);
        // Its own port, user and password.
        let (primary, replica, warnings) = replica_of(&[
            ("DATABASE_READ_REPLICA_HOST", "replica.internal"),
            ("DATABASE_READ_REPLICA_PORT", "7000"),
            ("DATABASE_READ_REPLICA_USERNAME", "reader"),
            ("DATABASE_READ_REPLICA_PASSWORD", "r3ad"),
        ]);
        assert_eq!(
            replica,
            Some(PostgresSettings {
                host: "replica.internal".to_string(),
                port: 7000,
                username: "reader".to_string(),
                password: "r3ad".to_string(),
                ..primary
            })
        );
        assert_eq!(warnings, []);
        // A port that is none is a warning, and the primary's.
        for port in ["seven", "0", "tcp://10.0.0.1:5432"] {
            let (_, replica, warnings) = replica_of(&[
                ("DATABASE_READ_REPLICA_HOST", "replica.internal"),
                ("DATABASE_READ_REPLICA_PORT", port),
            ]);
            assert_eq!(replica.map(|replica| replica.port), Some(6543), "{port}");
            assert_eq!(warnings.len(), 1, "{port}");
            assert_eq!(warnings[0].key, "DATABASE_READ_REPLICA_PORT");
        }
    }

    #[test]
    fn detects_pgbouncer_from_pooler_or_host() {
        for (pairs, expected) in [
            (&[][..], false),
            (&[("DATABASE_HOST", "postgres")][..], false),
            (&[("DATABASE_HOST", "pgbouncer")][..], true),
            (&[("DATABASE_POOLER", " PgBouncer ")][..], true),
            (
                &[("DATABASE_POOLER", "none"), ("DATABASE_HOST", "pgbouncer")][..],
                false,
            ),
        ] {
            assert_eq!(
                is_postgres_behind_pgbouncer(&env(pairs)),
                expected,
                "{pairs:?}"
            );
        }
    }

    #[test]
    fn a_connection_that_stays_one_session_goes_around_the_pooler() {
        let sessions_of = |pairs: &[(&str, &str)]| {
            let mut all = vec![
                ("DATABASE_PORT", "6432"),
                ("DATABASE_USERNAME", "oneuptime"),
                ("DATABASE_NAME", "records"),
                ("DATABASE_SSL_CA", "PEM"),
            ];
            all.extend_from_slice(pairs);
            let env = env(&all);
            let server = DatastoreConfig::from_env(&env).postgres;
            let mut warnings = Vec::new();
            let sessions = server.for_sessions(&env, &mut warnings);
            (server, sessions, warnings)
        };
        // No pooler that the settings name.
        for host in ["postgres", "db.example.com"] {
            assert_eq!(sessions_of(&[("DATABASE_HOST", host)]).1, None, "{host}");
        }
        let unpooled = [("DATABASE_POOLER", "none"), ("DATABASE_HOST", "pgbouncer")];
        assert_eq!(sessions_of(&unpooled).1, None);

        // PostgreSQL's own address, or only another port of the pooler's, whichever pooler it is.
        for (given, host, port) in [
            (
                &[
                    ("DATABASE_DIRECT_HOST", " db.example.com "),
                    ("DATABASE_DIRECT_PORT", "6000"),
                ][..],
                "db.example.com",
                6000,
            ),
            (
                &[
                    ("DATABASE_DIRECT_HOST", "db.example.com"),
                    ("DATABASE_DIRECT_PORT", ""),
                ][..],
                "db.example.com",
                5432,
            ),
            (&[("DATABASE_DIRECT_PORT", "5433")][..], "pgbouncer", 5433),
        ] {
            let mut pairs = vec![("DATABASE_HOST", "pgbouncer")];
            pairs.extend_from_slice(given);
            let (server, sessions, warnings) = sessions_of(&pairs);
            let expected = PostgresSettings {
                host: host.to_string(),
                port,
                ..server
            };
            assert_eq!(sessions, Some(expected), "{given:?}");
            assert_eq!(warnings, []);
        }
        let not_a_port = [("DATABASE_DIRECT_PORT", "tcp://10.0.0.1:5432")];
        assert_eq!(sessions_of(&not_a_port).2.len(), 1);

        // OneUptime's own PgBouncer keeps a database for it.
        for own in [
            &[("DATABASE_HOST", "pgbouncer")][..],
            &[
                ("DATABASE_HOST", "oneuptime-pgbouncer.default.svc"),
                ("DATABASE_POOLER", " PgBouncer "),
            ][..],
        ] {
            let (server, sessions, _) = sessions_of(own);
            let expected = PostgresSettings {
                database: "oneuptime_session".to_string(),
                ..server
            };
            assert_eq!(sessions, Some(expected), "{own:?}");
        }
    }

    #[test]
    fn clickhouse_reads_go_to_the_endpoint_clickhouse_read_host_names() {
        let endpoint_of = |pairs: &[(&str, &str)]| {
            let mut all = vec![
                ("CLICKHOUSE_HOST", "ch.internal"),
                ("CLICKHOUSE_PORT", "8443"),
                ("CLICKHOUSE_IS_HOST_HTTPS", "true"),
                ("CLICKHOUSE_USER", "writer"),
                ("CLICKHOUSE_PASSWORD", "t0ken"),
            ];
            all.extend_from_slice(pairs);
            let env = env(&all);
            let mut warnings = Vec::new();
            let endpoint = DatastoreConfig::from_env(&env)
                .clickhouse
                .read_endpoint(&env, &mut warnings);
            (
                endpoint.map(|at| (at.url, at.username, at.password)),
                warnings.len(),
            )
        };
        let at = |url: &str, user: &str, password: &str| {
            Some((url.to_string(), user.to_string(), password.to_string()))
        };
        // No host, or a blank one: none, whatever else is set.
        assert_eq!(endpoint_of(&[("CLICKHOUSE_READ_PORT", "9000")]), (None, 0));
        assert_eq!(endpoint_of(&[("CLICKHOUSE_READ_HOST", "  ")]), (None, 0));
        // Only a host: the primary's scheme, port, user and password.
        assert_eq!(
            endpoint_of(&[("CLICKHOUSE_READ_HOST", " reads.internal ")]),
            (at("https://reads.internal:8443", "writer", "t0ken"), 0)
        );
        assert_eq!(
            endpoint_of(&[
                ("CLICKHOUSE_READ_HOST", "reads.internal"),
                ("CLICKHOUSE_READ_PORT", "9443"),
                ("CLICKHOUSE_READ_USER", "older-name"),
                ("CLICKHOUSE_READ_PASSWORD", "r3ad"),
            ]),
            (at("https://reads.internal:9443", "older-name", "r3ad"), 0)
        );
        // CLICKHOUSE_READ_USERNAME wins over CLICKHOUSE_READ_USER, as in Node; a
        // port that is none warns and is the primary's.
        assert_eq!(
            endpoint_of(&[
                ("CLICKHOUSE_READ_HOST", "reads.internal"),
                ("CLICKHOUSE_READ_USER", "older-name"),
                ("CLICKHOUSE_READ_USERNAME", "reader"),
                ("CLICKHOUSE_READ_PORT", "0"),
            ]),
            (at("https://reads.internal:8443", "reader", "t0ken"), 1)
        );
        // The password is never in what is logged.
        let env = env(&[
            ("CLICKHOUSE_READ_HOST", "reads.internal"),
            ("CLICKHOUSE_READ_PASSWORD", "r3ad-secret"),
        ]);
        let endpoint = DatastoreConfig::from_env(&env)
            .clickhouse
            .read_endpoint(&env, &mut Vec::new());
        assert!(!format!("{endpoint:?}").contains("r3ad-secret"));
    }

    #[test]
    fn empty_values_fall_back_to_the_defaults() {
        let config = DatastoreConfig::from_env(&env(&[
            ("DATABASE_PASSWORD", ""),
            ("CLICKHOUSE_PASSWORD", ""),
            ("CLICKHOUSE_DATABASE", ""),
            ("DATABASE_PORT", "tcp://10.0.0.1:5432"),
            ("DATABASE_CONNECTION_TIMEOUT_MS", "0"),
        ]));
        assert_eq!(config.postgres.password, "password");
        assert_eq!(config.clickhouse.password, "password");
        assert_eq!(config.clickhouse.database, "oneuptime");
        assert_eq!(config.postgres.port, 5432);
        assert_eq!(config.postgres.connect_timeout_ms, 5000);
        assert_eq!(config.warnings.len(), 2);
    }

    #[test]
    fn postgres_tls_follows_the_node_rules() {
        // On with nothing of one's own: the certificate is checked.
        let bare = DatastoreConfig::from_env(&env(&[("DATABASE_SSL_ENABLED", "true")]));
        assert_eq!(
            bare.postgres.tls,
            Some(PostgresTls {
                ca_pem: None,
                cert_pem: None,
                key_pem: None,
                verify: true
            })
        );
        // A CA turns it on; unchecked unless asked for (#12856).
        let ca = DatastoreConfig::from_env(&env(&[("DATABASE_SSL_CA", "PEM")]));
        assert_eq!(
            ca.postgres
                .tls
                .as_ref()
                .map(|tls| (tls.ca_pem.as_deref(), tls.verify)),
            Some((Some("PEM"), false))
        );
        let checked = DatastoreConfig::from_env(&env(&[
            ("DATABASE_SSL_CA", "PEM"),
            ("DATABASE_SSL_REJECT_UNAUTHORIZED", "true"),
        ]));
        assert!(checked.postgres.tls.is_some_and(|tls| tls.verify));
        // A certificate needs its key.
        let cert_only = DatastoreConfig::from_env(&env(&[("DATABASE_SSL_CERT", "C")]));
        assert_eq!(cert_only.postgres.tls, None);
        let pair = DatastoreConfig::from_env(&env(&[
            ("DATABASE_SSL_CERT", "C"),
            ("DATABASE_SSL_KEY", "K"),
        ]));
        assert!(pair.postgres.tls.is_some());
    }

    #[test]
    fn clickhouse_speaks_https_when_tls_is_asked_for() {
        for pairs in [
            vec![("CLICKHOUSE_TLS_ENABLED", "true")],
            vec![("CLICKHOUSE_TLS_CA", "PEM")],
            vec![("CLICKHOUSE_TLS_CERT", "C"), ("CLICKHOUSE_TLS_KEY", "K")],
        ] {
            let config = DatastoreConfig::from_env(&env(&pairs));
            assert!(config.clickhouse.url.starts_with("https://"), "{pairs:?}");
        }
        let cert_only = DatastoreConfig::from_env(&env(&[("CLICKHOUSE_TLS_CERT", "C")]));
        assert!(cert_only.clickhouse.url.starts_with("http://"));
    }

    #[test]
    fn a_private_ca_and_a_client_certificate_are_read_as_node_reads_them() {
        let tls = |pairs: &[(&str, &str)]| DatastoreConfig::from_env(&env(pairs)).clickhouse.tls;
        // The public CAs, as with Node.
        assert_eq!(tls(&[("CLICKHOUSE_TLS_ENABLED", "true")]), None);
        assert_eq!(
            tls(&[("CLICKHOUSE_TLS_CA", "CA"), ("CLICKHOUSE_TLS_CERT", "C")]),
            Some(ClickHouseTls {
                ca_pem: "CA".to_string(),
                client_pem: None
            })
        );
        assert_eq!(
            tls(&[
                ("CLICKHOUSE_TLS_CA", "CA"),
                ("CLICKHOUSE_TLS_CERT", "C"),
                ("CLICKHOUSE_TLS_KEY", "K")
            ]),
            Some(ClickHouseTls {
                ca_pem: "CA".to_string(),
                client_pem: Some(("C".to_string(), "K".to_string()))
            })
        );
        // Node presents a certificate only with the CA: it speaks HTTPS, and
        // trusts the public CAs.
        let no_ca = &[("CLICKHOUSE_TLS_CERT", "C"), ("CLICKHOUSE_TLS_KEY", "K")];
        assert_eq!(tls(no_ca), None);
    }

    #[test]
    fn secrets_stay_out_of_logs_and_reports() -> Result<(), serde_json::Error> {
        let config = DatastoreConfig::from_env(&env(&[
            ("DATABASE_PASSWORD", "pg-secret"),
            ("CLICKHOUSE_PASSWORD", "ch-secret"),
            ("DATABASE_SSL_KEY", "KEY-PEM"),
            ("DATABASE_SSL_CERT", "CERT-PEM"),
            ("CLICKHOUSE_TLS_CA", "CH-CA-PEM"),
            ("CLICKHOUSE_TLS_CERT", "CH-CERT-PEM"),
            ("CLICKHOUSE_TLS_KEY", "CH-KEY-PEM"),
        ]));
        assert!(config.clickhouse.tls.is_some());
        let debug = format!("{config:?}");
        assert!(!debug.contains("pg-secret"));
        assert!(!debug.contains("ch-secret"));
        assert!(!debug.contains("KEY-PEM"));
        assert!(debug.contains("<redacted>"));
        let json = serde_json::to_string(&config)?;
        assert!(!json.contains("pg-secret"));
        assert!(!json.contains("ch-secret"));
        assert!(!json.contains("KEY-PEM"));
        // Read back, the secrets are empty rather than missing.
        let read: DatastoreConfig = serde_json::from_str(&json)?;
        assert_eq!(read.postgres.password, "");
        assert_eq!(read.postgres.tls.and_then(|tls| tls.key_pem), None);
        Ok(())
    }

    /// What an install that sets none of them gets (#14725): Node's pool
    /// timings, JIT off, keepalive probes, and statement, lock, idle
    /// transaction and idle session limits.
    fn unset_session() -> PostgresSessionSettings {
        PostgresSessionSettings {
            statement_timeout_ms: 30_000,
            query_timeout_ms: 35_000,
            lock_timeout_ms: 3_000,
            idle_in_transaction_session_timeout_ms: 60_000,
            idle_session_timeout_ms: 300_000,
            disable_jit: true,
            keepalive_initial_delay_ms: 10_000,
            idle_timeout_ms: Some(30_000),
            max_lifetime_ms: Some(600_000),
            ..PostgresSessionSettings::default()
        }
    }

    #[test]
    fn unset_session_settings_take_nodes_defaults() {
        let mut warnings = Vec::new();
        let session = PostgresSessionSettings::from_env(&EnvSource::new(), &mut warnings);
        assert_eq!(session, unset_session());
        assert_eq!(
            session.startup_options(),
            vec![
                ("statement_timeout", "30000".to_string()),
                ("lock_timeout", "3000".to_string()),
                ("idle_in_transaction_session_timeout", "60000".to_string()),
                ("idle_session_timeout", "300000".to_string()),
                ("tcp_keepalives_idle", "10".to_string()),
                ("jit", "off".to_string())
            ]
        );
        assert!(warnings.is_empty());
        // Empty, as Docker Compose hands a setting config.env leaves out: the same.
        let empty = PostgresSessionSettings::from_env(
            &env(&[
                ("DATABASE_STATEMENT_TIMEOUT_MS", ""),
                ("DATABASE_QUERY_TIMEOUT_MS", ""),
                ("DATABASE_LOCK_TIMEOUT_MS", ""),
                ("DATABASE_IDLE_IN_TRANSACTION_TIMEOUT_MS", ""),
                ("DATABASE_IDLE_SESSION_TIMEOUT_MS", ""),
                ("DATABASE_DISABLE_JIT", ""),
                ("DATABASE_KEEPALIVE_INITIAL_DELAY_MS", ""),
                ("DATABASE_IDLE_TIMEOUT_MS", ""),
                ("DATABASE_CONNECTION_MAX_LIFETIME_MS", ""),
            ]),
            &mut warnings,
        );
        assert_eq!(empty, unset_session());
        assert_eq!(
            empty.query_timeout(),
            Some(std::time::Duration::from_secs(35))
        );
        assert!(warnings.is_empty());

        // When DATABASE_STATEMENT_TIMEOUT_MS is raised, unset DATABASE_QUERY_TIMEOUT_MS
        // follows statement_timeout + 5 s (Node's `PostgresStatementTimeoutMs + 5000`).
        let raised = PostgresSessionSettings::from_env(
            &env(&[("DATABASE_STATEMENT_TIMEOUT_MS", "45000")]),
            &mut warnings,
        );
        assert_eq!(raised.query_timeout_ms, 50_000);
        assert!(warnings.is_empty());
    }

    #[test]
    fn an_install_turns_nodes_pool_defaults_off_as_node_let_it() {
        let mut warnings = Vec::new();
        let session = PostgresSessionSettings::from_env(
            &env(&[
                ("DATABASE_STATEMENT_TIMEOUT_MS", "0"),
                ("DATABASE_QUERY_TIMEOUT_MS", "0"),
                ("DATABASE_LOCK_TIMEOUT_MS", "0"),
                ("DATABASE_IDLE_IN_TRANSACTION_TIMEOUT_MS", "0"),
                ("DATABASE_IDLE_SESSION_TIMEOUT_MS", "0"),
                ("DATABASE_DISABLE_JIT", "false"),
                ("DATABASE_KEEPALIVE_INITIAL_DELAY_MS", "0"),
                ("DATABASE_IDLE_TIMEOUT_MS", "0"),
                ("DATABASE_CONNECTION_MAX_LIFETIME_MS", "0"),
            ]),
            &mut warnings,
        );
        assert!(warnings.is_empty());
        // No statement, query, lock, idle transaction or idle session limit, JIT as PostgreSQL
        // has it, the operating system's keepalive, and connections kept for
        // ever and at any age.
        assert!(session.startup_options().is_empty());
        assert_eq!(session.query_timeout(), None);
        assert_eq!(session.idle_timeout_ms, Some(0));
        assert_eq!(session.max_lifetime_ms, Some(0));
    }

    #[test]
    fn session_settings_are_asked_for_in_nodes_units() {
        let mut warnings = Vec::new();
        let session = PostgresSessionSettings::from_env(
            &env(&[
                ("DATABASE_STATEMENT_TIMEOUT_MS", "30000"),
                ("DATABASE_LOCK_TIMEOUT_MS", "3000"),
                ("DATABASE_IDLE_IN_TRANSACTION_TIMEOUT_MS", "60000"),
                ("DATABASE_IDLE_SESSION_TIMEOUT_MS", "300000"),
                ("DATABASE_DISABLE_JIT", "true"),
                ("DATABASE_KEEPALIVE_INITIAL_DELAY_MS", "9500"),
                ("DATABASE_IDLE_TIMEOUT_MS", "30000"),
                ("DATABASE_CONNECTION_MAX_LIFETIME_MS", "0"),
                ("DATABASE_SLOW_QUERY_LOG_THRESHOLD_MS", "250"),
            ]),
            &mut warnings,
        );
        assert!(warnings.is_empty());
        let options: Vec<(&str, String)> = session.startup_options();
        let expected = [
            ("statement_timeout", "30000"),
            ("lock_timeout", "3000"),
            ("idle_in_transaction_session_timeout", "60000"),
            ("idle_session_timeout", "300000"),
            ("tcp_keepalives_idle", "10"),
            ("jit", "off"),
        ];
        assert_eq!(
            options,
            expected.map(|(name, value)| (name, value.to_string()))
        );
        assert_eq!(session.idle_timeout_ms, Some(30_000));
        assert_eq!(session.max_lifetime_ms, Some(0));
        assert_eq!(session.slow_statement_ms, Some(250));
    }

    #[test]
    fn a_session_setting_that_is_no_whole_number_warns_and_takes_its_default() {
        let mut warnings = Vec::new();
        let session = PostgresSessionSettings::from_env(
            &env(&[
                ("DATABASE_STATEMENT_TIMEOUT_MS", "30s"),
                ("DATABASE_LOCK_TIMEOUT_MS", "-1"),
                ("DATABASE_IDLE_TIMEOUT_MS", "soon"),
                ("DATABASE_DISABLE_JIT", "maybe"),
                ("DATABASE_IDLE_SESSION_TIMEOUT_MS", "0"),
            ]),
            &mut warnings,
        );
        // 0 is a whole number: no idle session limit.
        assert_eq!(
            session,
            PostgresSessionSettings {
                idle_session_timeout_ms: 0,
                ..unset_session()
            }
        );
        let keys: Vec<&str> = warnings.iter().map(|w| w.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "DATABASE_STATEMENT_TIMEOUT_MS",
                "DATABASE_LOCK_TIMEOUT_MS",
                "DATABASE_IDLE_TIMEOUT_MS",
                "DATABASE_DISABLE_JIT"
            ]
        );
    }

    #[test]
    fn a_migration_waits_for_a_lock_as_long_as_nodes_did() {
        let read = |pairs: &[(&str, &str)]| {
            let mut warnings = Vec::new();
            let settings = MigrationLockSettings::from_env(&env(pairs), &mut warnings);
            (settings, warnings.len())
        };
        let nodes = MigrationLockSettings {
            lock_timeout_ms: Some(2_000),
            retry_for_ms: 600_000,
        };
        // Unset, or empty as Docker Compose hands it: Node's 2 s, retried for
        // Node's ten minutes.
        assert_eq!(read(&[]), (nodes, 0));
        let empty = [
            ("DATABASE_MIGRATION_LOCK_TIMEOUT_MS", ""),
            ("DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS", ""),
        ];
        assert_eq!(read(&empty), (nodes, 0));
        // An install's own wait and retry window.
        let own = read(&[
            ("DATABASE_MIGRATION_LOCK_TIMEOUT_MS", "1500"),
            ("DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS", "60000"),
        ]);
        let expected = MigrationLockSettings {
            lock_timeout_ms: Some(1_500),
            retry_for_ms: 60_000,
        };
        assert_eq!(own, (expected, 0));
        // 0 waits as long as it takes, and so is never tried again.
        let unbounded = MigrationLockSettings {
            lock_timeout_ms: None,
            retry_for_ms: 0,
        };
        let zero = [("DATABASE_MIGRATION_LOCK_TIMEOUT_MS", "0")];
        assert_eq!(read(&zero), (unbounded, 0));
        // Not a whole number of 0 or more: a warning, and Node's.
        assert_eq!(
            read(&[("DATABASE_MIGRATION_LOCK_TIMEOUT_MS", "2s")]),
            (nodes, 1)
        );
        let negative = [("DATABASE_MIGRATION_LOCK_RETRY_TIMEOUT_MS", "-1")];
        assert_eq!(read(&negative), (nodes, 1));
    }

    #[test]
    fn database_max_open_connections_sizes_the_pool() {
        let size = |pairs: &[(&str, &str)]| {
            let mut warnings = Vec::new();
            let size = postgres_pool_size(&env(pairs), 20, &mut warnings);
            (size, warnings.len())
        };
        let set = |value| [("DATABASE_MAX_OPEN_CONNECTIONS", value)];
        // Unset or empty: the process's own default.
        assert_eq!(size(&[]), (20, 0));
        assert_eq!(size(&set("")), (20, 0));
        // Lower, for a pooler or a managed PostgreSQL, or higher.
        assert_eq!(size(&set("5")), (5, 0));
        assert_eq!(size(&set(" 64 ")), (64, 0));
        // Not a whole number of 1 or more: a warning, and the default.
        assert_eq!(size(&set("0")), (20, 1));
        assert_eq!(size(&set("-3")), (20, 1));
        assert_eq!(size(&set("25 connections")), (20, 1));
        assert_eq!(size(&set("99999999999")), (20, 1));
        let mut warnings = Vec::new();
        assert_eq!(postgres_pool_size(&env(&set("abc")), 4, &mut warnings), 4);
        assert_eq!(warnings[0].key, "DATABASE_MAX_OPEN_CONNECTIONS");
    }
}
