//! The db catalog and command policy (Node's `DatabaseDiagnosticCatalog.ts` and
//! `DatabaseCommandPolicy.ts`): the CLOSED set of diagnostic operations OneUptime AI may run
//! against a database server through the Database AI agent, the grammar that reads a `db` argv
//! into exactly one of them, and their tiers.
//!
//! `db` is not a real CLI and never runs text the model wrote. A command is
//!
//! ```text
//! db <operation> [argument] [--flag value | --flag=value]...
//! ```
//!
//! read strictly: the operation is `argv[1]`, spelled exactly; flags are long only and each takes
//! a value, never one that starts with "-"; a flag the operation does not take, given twice, or
//! with a value outside its type or bounds, and a missing or extra argument are all refused; "--"
//! ends the flags. The parse yields a canonical argv (operation, argument, then flags in catalog
//! order as `--flag value`), which re-parses to itself: what the agent receives, what a human
//! approves and what the executor runs are one thing.
//!
//! Every operation is Read except `cancel-query` (SafeWrite: one session's running statement) and
//! `terminate-session` (RiskyWrite: one session disconnected, its open transaction rolled back).
//! A write's target is `session:<id>`. Nothing else changes the database.

use self::DatabaseEngine::{MongoDb, MySql, PostgreSql, Redis};
use crate::cloud_catalog::quote_cloud_word as quote_word;
use crate::core::{denied_result, render_resource_display_command, ResourceCommandPolicyResult};
use crate::policy::ResourceToolPolicy;
use crate::types::ResourceCommandTier;

/// The program every database command starts with.
pub const DATABASE_PROGRAM: &str = "db";

/// The engine families the Database AI agent can talk to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseEngine {
    PostgreSql,
    MySql,
    Redis,
    MongoDb,
}

pub const ALL_DATABASE_ENGINES: &[DatabaseEngine] = &[
    DatabaseEngine::PostgreSql,
    DatabaseEngine::MySql,
    DatabaseEngine::Redis,
    DatabaseEngine::MongoDb,
];

impl DatabaseEngine {
    /// How the guides and refusals name it (`DATABASE_ENGINE_DISPLAY_NAMES`).
    pub fn display_name(self) -> &'static str {
        match self {
            DatabaseEngine::PostgreSql => "PostgreSQL",
            DatabaseEngine::MySql => "MySQL/MariaDB",
            DatabaseEngine::Redis => "Redis",
            DatabaseEngine::MongoDb => "MongoDB",
        }
    }
}

/// The engine family a `DATABASE_SYSTEM` value (or posture detail) names, or `None` for anything
/// else: the catalog has no operations for SQL Server, Oracle, Elasticsearch or memcached
/// (`parseDatabaseEngine`).
pub fn parse_database_engine(value: &str) -> Option<DatabaseEngine> {
    Some(match crate::core::js_trim(value).to_lowercase().as_str() {
        "postgresql" | "postgres" | "pg" | "pgsql" => DatabaseEngine::PostgreSql,
        "mysql" | "mariadb" | "percona" => DatabaseEngine::MySql,
        "redis" | "valkey" | "keydb" | "dragonfly" | "dragonflydb" => DatabaseEngine::Redis,
        "mongodb" | "mongo" => DatabaseEngine::MongoDb,
        _ => return None,
    })
}

/// How a parameter's value is read (`DatabaseParamKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseParamKind {
    /// A whole number within `[minimum, maximum]`, written without leading zeros.
    Integer,
    /// A user, database or schema name.
    Identifier,
    /// One of a fixed set of words, compared exactly.
    Choice,
    /// A server setting's name, never a credential setting.
    SettingName,
    /// A session, connection, client or operation id: a positive whole number.
    SessionId,
}

/// One flag or argument of an operation (`DatabaseParamSpec`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DatabaseParamSpec {
    pub name: &'static str,
    pub kind: DatabaseParamKind,
    /// How the guide writes the value ("N", "NAME", "SECTION", "ID").
    pub value_label: &'static str,
    pub description: &'static str,
    pub minimum: Option<u64>,
    pub maximum: Option<u64>,
    /// What the executor uses when the flag is not given (Integer only).
    pub default_value: Option<u64>,
    /// Choice only: every value accepted on some engine.
    pub choices: &'static [&'static str],
    /// Choice only: the values each engine accepts, when they differ by engine.
    pub choices_by_engine: &'static [(DatabaseEngine, &'static [&'static str])],
    /// The engines it applies to; `None` means every engine the operation supports.
    pub engines: Option<&'static [DatabaseEngine]>,
    /// For an argument: whether the operation needs it.
    pub required: bool,
}

/// One operation of the catalog (`DatabaseOperationSpec`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DatabaseOperationSpec {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub tier: ResourceCommandTier,
    /// One line: what it shows or does.
    pub summary: &'static str,
    pub engines: &'static [DatabaseEngine],
    /// What the agent runs on each engine it supports.
    pub implementation: &'static [(DatabaseEngine, &'static str)],
    pub argument: Option<DatabaseParamSpec>,
    pub flags: &'static [DatabaseParamSpec],
}

pub const DATABASE_MAX_ROW_LIMIT: u64 = 200;
pub const DATABASE_DEFAULT_ROW_LIMIT: u64 = 50;
pub const DATABASE_MAX_MIN_SECONDS: u64 = 86_400;
pub const DATABASE_MAX_IDENTIFIER_LENGTH: usize = 128;
pub const DATABASE_MAX_SETTING_NAME_LENGTH: usize = 64;
/// Fifteen digits: every id fits a JavaScript number exactly.
pub const DATABASE_MAX_SESSION_ID_DIGITS: usize = 15;

const ALL: &[DatabaseEngine] = ALL_DATABASE_ENGINES;
const SQL_AND_MONGO: &[DatabaseEngine] = &[PostgreSql, MySql, MongoDb];

const fn param(
    name: &'static str,
    kind: DatabaseParamKind,
    value_label: &'static str,
    description: &'static str,
) -> DatabaseParamSpec {
    DatabaseParamSpec {
        name,
        kind,
        value_label,
        description,
        minimum: None,
        maximum: None,
        default_value: None,
        choices: &[],
        choices_by_engine: &[],
        engines: None,
        required: false,
    }
}

const LIMIT_DEFAULT: DatabaseParamSpec = DatabaseParamSpec {
    minimum: Some(1),
    maximum: Some(DATABASE_MAX_ROW_LIMIT),
    default_value: Some(DATABASE_DEFAULT_ROW_LIMIT),
    ..param(
        "limit",
        DatabaseParamKind::Integer,
        "N",
        "at most N rows (1-200, default 50)",
    )
};

const LIMIT_20: DatabaseParamSpec = DatabaseParamSpec {
    minimum: Some(1),
    maximum: Some(DATABASE_MAX_ROW_LIMIT),
    default_value: Some(20),
    ..param(
        "limit",
        DatabaseParamKind::Integer,
        "N",
        "at most N rows (1-200, default 20)",
    )
};

const SESSION_STATES: &[&str] = &["active", "idle", "idle-in-transaction"];

/// Redis INFO sections worth reading while investigating (`REDIS_INFO_SECTIONS`).
pub const REDIS_INFO_SECTIONS: &[&str] = &[
    "server",
    "clients",
    "memory",
    "persistence",
    "stats",
    "replication",
    "cpu",
    "commandstats",
    "latencystats",
    "errorstats",
    "cluster",
    "keyspace",
    "modules",
];

/// MongoDB serverStatus top-level sections, exactly as serverStatus names them.
pub const MONGODB_SERVER_STATUS_SECTIONS: &[&str] = &[
    "asserts",
    "connections",
    "extra_info",
    "flowControl",
    "globalLock",
    "locks",
    "logicalSessionRecordCache",
    "mem",
    "metrics",
    "network",
    "opLatencies",
    "opcounters",
    "opcountersRepl",
    "repl",
    "storageEngine",
    "tcmalloc",
    "transactions",
    "wiredTiger",
];

/// Both lists, each word once (`uniqueWords`): Redis' sections, then MongoDB's that Redis lacks.
const INFO_SECTIONS: &[&str] = &[
    "server",
    "clients",
    "memory",
    "persistence",
    "stats",
    "replication",
    "cpu",
    "commandstats",
    "latencystats",
    "errorstats",
    "cluster",
    "keyspace",
    "modules",
    "asserts",
    "connections",
    "extra_info",
    "flowControl",
    "globalLock",
    "locks",
    "logicalSessionRecordCache",
    "mem",
    "metrics",
    "network",
    "opLatencies",
    "opcounters",
    "opcountersRepl",
    "repl",
    "storageEngine",
    "tcmalloc",
    "transactions",
    "wiredTiger",
];

const SESSION_ID_ARGUMENT: DatabaseParamSpec = DatabaseParamSpec {
    required: true,
    ..param(
        "id",
        DatabaseParamKind::SessionId,
        "ID",
        "the numeric id `db sessions` prints: the PostgreSQL pid, the MySQL processlist id, the Redis client id or the MongoDB opid",
    )
};

const READ: ResourceCommandTier = ResourceCommandTier::Read;

/// The whole catalog, in the guides' order (`DATABASE_DIAGNOSTIC_OPERATIONS`).
pub const DATABASE_DIAGNOSTIC_OPERATIONS: &[DatabaseOperationSpec] = &[
    DatabaseOperationSpec {
        name: "ping",
        aliases: &[],
        tier: READ,
        summary: "checks that the server answers",
        engines: ALL,
        implementation: &[(PostgreSql, "SELECT 1"), (MySql, "SELECT 1"), (Redis, "PING"), (MongoDb, "{ ping: 1 } on admin")],
        argument: None,
        flags: &[],
    },
    DatabaseOperationSpec {
        name: "version",
        aliases: &[],
        tier: READ,
        summary: "shows the server's version and build",
        engines: ALL,
        implementation: &[
            (PostgreSql, "SELECT version(), current_setting('server_version')"),
            (MySql, "SELECT VERSION(), @@version_comment"),
            (Redis, "INFO server (redis_version, redis_mode, os, uptime_in_seconds)"),
            (MongoDb, "buildInfo (version, gitVersion, modules)"),
        ],
        argument: None,
        flags: &[],
    },
    DatabaseOperationSpec {
        name: "sessions",
        aliases: &["current-ops"],
        tier: READ,
        summary: "lists the sessions (connections, clients or operations) and what each one is running",
        engines: ALL,
        implementation: &[
            (PostgreSql, "pg_stat_activity (pid, usename, datname, application_name, client_addr, state, wait_event_type, wait_event, backend_start, xact_start, query_start, query), without the agent's own backend"),
            (MySql, "information_schema.PROCESSLIST (ID, USER, HOST, DB, COMMAND, TIME, STATE, INFO), without the agent's own connection"),
            (Redis, "CLIENT LIST (id, addr, name, age, idle, db, cmd, user)"),
            (MongoDb, "$currentOp with allUsers (opid, active, secs_running, ns, op, command, client, appName, effectiveUsers); idle connections only for --state idle"),
        ],
        argument: None,
        flags: &[
            LIMIT_DEFAULT,
            DatabaseParamSpec {
                choices: SESSION_STATES,
                engines: Some(SQL_AND_MONGO),
                ..param("state", DatabaseParamKind::Choice, "active|idle|idle-in-transaction", "only sessions in this state")
            },
            param("user", DatabaseParamKind::Identifier, "NAME", "only this user's sessions"),
            param("database", DatabaseParamKind::Identifier, "NAME", "only sessions on this database (a Redis database number)"),
        ],
    },
    DatabaseOperationSpec {
        name: "long-queries",
        aliases: &[],
        tier: READ,
        summary: "lists the statements that have been running for at least --min-seconds, longest first",
        engines: SQL_AND_MONGO,
        implementation: &[
            (PostgreSql, "pg_stat_activity where state <> 'idle' and now() - query_start >= min-seconds"),
            (MySql, "information_schema.PROCESSLIST where COMMAND <> 'Sleep' and TIME >= min-seconds"),
            (MongoDb, "$currentOp with active: true and secs_running >= min-seconds"),
        ],
        argument: None,
        flags: &[
            DatabaseParamSpec {
                minimum: Some(0),
                maximum: Some(DATABASE_MAX_MIN_SECONDS),
                default_value: Some(5),
                ..param("min-seconds", DatabaseParamKind::Integer, "N", "running at least N seconds (0-86400, default 5)")
            },
            LIMIT_DEFAULT,
        ],
    },
    DatabaseOperationSpec {
        name: "blocking",
        aliases: &[],
        tier: READ,
        summary: "shows which sessions are blocked and which session blocks them",
        engines: SQL_AND_MONGO,
        implementation: &[
            (PostgreSql, "pg_stat_activity joined with pg_blocking_pids(pid)"),
            (MySql, "sys.innodb_lock_waits (performance_schema.data_lock_waits; information_schema.INNODB_LOCK_WAITS on MariaDB)"),
            (MongoDb, "$currentOp with waitingForLock: true, with each operation's locks"),
        ],
        argument: None,
        flags: &[LIMIT_DEFAULT],
    },
    DatabaseOperationSpec {
        name: "locks",
        aliases: &[],
        tier: READ,
        summary: "lists the locks held and awaited, with their sessions",
        engines: SQL_AND_MONGO,
        implementation: &[
            (PostgreSql, "pg_locks joined with pg_stat_activity (locktype, relation, mode, granted, pid)"),
            (MySql, "performance_schema.data_locks (information_schema.INNODB_LOCKS on MariaDB)"),
            (MongoDb, "$currentOp with each operation's locks"),
        ],
        argument: None,
        flags: &[LIMIT_DEFAULT],
    },
    DatabaseOperationSpec {
        name: "replication",
        aliases: &[],
        tier: READ,
        summary: "shows the replication role, replicas and lag",
        engines: ALL,
        implementation: &[
            (PostgreSql, "pg_is_in_recovery(), pg_stat_replication and pg_replication_slots on a primary, pg_stat_wal_receiver and replay lag on a standby"),
            (MySql, "SHOW REPLICA STATUS (SHOW SLAVE STATUS before MySQL 8.0.22 and on MariaDB) and SHOW BINARY LOG STATUS / SHOW MASTER STATUS"),
            (Redis, "INFO replication"),
            (MongoDb, "replSetGetStatus (members, state, optime lag); says so when the server is not in a replica set"),
        ],
        argument: None,
        flags: &[],
    },
    DatabaseOperationSpec {
        name: "connections",
        aliases: &[],
        tier: READ,
        summary: "counts connections by state, user and database against the connection limit",
        engines: ALL,
        implementation: &[
            (PostgreSql, "pg_stat_activity grouped by state, usename, datname, with max_connections"),
            (MySql, "information_schema.PROCESSLIST grouped by USER, DB, COMMAND, with Threads_connected and max_connections"),
            (Redis, "INFO clients and CLIENT LIST grouped by user and db, with maxclients"),
            (MongoDb, "serverStatus.connections, and $currentOp grouped by client application"),
        ],
        argument: None,
        flags: &[],
    },
    DatabaseOperationSpec {
        name: "database-sizes",
        aliases: &[],
        tier: READ,
        summary: "lists each database's size on disk, largest first",
        engines: SQL_AND_MONGO,
        implementation: &[
            (PostgreSql, "pg_database_size() of every database"),
            (MySql, "information_schema.TABLES summed per TABLE_SCHEMA"),
            (MongoDb, "listDatabases (sizeOnDisk)"),
        ],
        argument: None,
        flags: &[],
    },
    DatabaseOperationSpec {
        name: "table-sizes",
        aliases: &[],
        tier: READ,
        summary: "lists the largest tables (collections on MongoDB) with their index sizes and row counts",
        engines: SQL_AND_MONGO,
        implementation: &[
            (PostgreSql, "pg_total_relation_size, pg_relation_size and pg_indexes_size per table of the connected database (--database must name it)"),
            (MySql, "information_schema.TABLES (DATA_LENGTH, INDEX_LENGTH, TABLE_ROWS)"),
            (MongoDb, "$collStats storageStats (size, storageSize, totalIndexSize, count) per collection of --database"),
        ],
        argument: None,
        flags: &[
            param("database", DatabaseParamKind::Identifier, "NAME", "the database (schema on MySQL) to look in"),
            LIMIT_DEFAULT,
        ],
    },
    DatabaseOperationSpec {
        name: "top-statements",
        aliases: &[],
        tier: READ,
        summary: "lists the statements that took the most total time, with calls and mean time; their text is normalized, without values",
        engines: &[PostgreSql, MySql],
        implementation: &[
            (PostgreSql, "pg_stat_statements ordered by total_exec_time (says so when the extension is not installed)"),
            (MySql, "performance_schema.events_statements_summary_by_digest ordered by SUM_TIMER_WAIT"),
        ],
        argument: None,
        flags: &[LIMIT_20],
    },
    DatabaseOperationSpec {
        name: "settings",
        aliases: &[],
        tier: READ,
        summary: "shows one server setting, or every setting when no name is given (credential settings are never shown)",
        engines: ALL,
        implementation: &[
            (PostgreSql, "pg_settings (name, setting, unit, source, pending_restart)"),
            (MySql, "SHOW GLOBAL VARIABLES"),
            (Redis, "CONFIG GET NAME (every parameter when no name is given)"),
            (MongoDb, "getParameter NAME (allParameters when no name is given)"),
        ],
        argument: Some(param(
            "name",
            DatabaseParamKind::SettingName,
            "NAME",
            "the setting's exact name (work_mem, max_connections, maxmemory-policy, ...)",
        )),
        flags: &[],
    },
    DatabaseOperationSpec {
        name: "slowlog",
        aliases: &[],
        tier: READ,
        summary: "shows the most recent slow commands the server logged",
        engines: &[Redis, MySql],
        implementation: &[
            (Redis, "SLOWLOG GET N"),
            (MySql, "mysql.slow_log (only when log_output includes TABLE; says so otherwise)"),
        ],
        argument: None,
        flags: &[LIMIT_20],
    },
    DatabaseOperationSpec {
        name: "info",
        aliases: &[],
        tier: READ,
        summary: "shows the server's INFO / serverStatus report, or one section of it",
        engines: &[Redis, MongoDb],
        implementation: &[
            (Redis, "INFO [SECTION]"),
            (MongoDb, "serverStatus, or one top-level section of it"),
        ],
        argument: Some(DatabaseParamSpec {
            choices: INFO_SECTIONS,
            choices_by_engine: &[(Redis, REDIS_INFO_SECTIONS), (MongoDb, MONGODB_SERVER_STATUS_SECTIONS)],
            ..param("section", DatabaseParamKind::Choice, "SECTION", "one section of the report")
        }),
        flags: &[],
    },
    DatabaseOperationSpec {
        name: "innodb-status",
        aliases: &[],
        tier: READ,
        summary: "shows InnoDB's status report: latest deadlock, transactions, buffer pool, I/O",
        engines: &[MySql],
        implementation: &[(MySql, "SHOW ENGINE INNODB STATUS")],
        argument: None,
        flags: &[],
    },
    DatabaseOperationSpec {
        name: "memory",
        aliases: &[],
        tier: READ,
        summary: "shows memory use, limits and fragmentation or cache pressure",
        engines: &[Redis, MongoDb],
        implementation: &[
            (Redis, "INFO memory and MEMORY STATS"),
            (MongoDb, "serverStatus mem and wiredTiger.cache"),
        ],
        argument: None,
        flags: &[],
    },
    DatabaseOperationSpec {
        name: "keyspace",
        aliases: &[],
        tier: READ,
        summary: "shows the key count, expiring keys and average TTL of each database",
        engines: &[Redis],
        implementation: &[(Redis, "INFO keyspace and DBSIZE")],
        argument: None,
        flags: &[],
    },
    DatabaseOperationSpec {
        name: "cancel-query",
        aliases: &[],
        tier: ResourceCommandTier::SafeWrite,
        summary: "cancels the statement one session is running; the session stays connected and its client can retry",
        engines: SQL_AND_MONGO,
        implementation: &[
            (PostgreSql, "SELECT pg_cancel_backend(ID)"),
            (MySql, "KILL QUERY ID"),
            (MongoDb, "killOp { op: ID }"),
        ],
        argument: Some(SESSION_ID_ARGUMENT),
        flags: &[],
    },
    DatabaseOperationSpec {
        name: "terminate-session",
        aliases: &[],
        tier: ResourceCommandTier::RiskyWrite,
        summary: "disconnects one session, rolling back its open transaction; its client must reconnect",
        engines: &[PostgreSql, MySql, Redis],
        implementation: &[
            (PostgreSql, "SELECT pg_terminate_backend(ID)"),
            (MySql, "KILL CONNECTION ID"),
            (Redis, "CLIENT KILL ID ID"),
        ],
        argument: Some(SESSION_ID_ARGUMENT),
        flags: &[],
    },
];

/// The operation a word names exactly (canonical name or alias) (`getDatabaseOperation`).
pub fn get_database_operation(word: &str) -> Option<&'static DatabaseOperationSpec> {
    if word.is_empty() {
        return None;
    }
    DATABASE_DIAGNOSTIC_OPERATIONS
        .iter()
        .find(|operation| operation.name == word || operation.aliases.contains(&word))
}

/// Setting names that hold (or name) a credential (`isDatabaseCredentialSettingName`):
/// `/pass|pwd|secret|token|credential|masterauth|primaryauth|auth$|private[-_.]?key|api[-_.]?key|keyfile|key[-_.]?file/i`.
pub fn is_database_credential_setting_name(name: &str) -> bool {
    let folded = name.to_ascii_lowercase();
    let contains_any = |words: &[&str]| words.iter().any(|word| folded.contains(word));
    if contains_any(&[
        "pass",
        "pwd",
        "secret",
        "token",
        "credential",
        "masterauth",
        "primaryauth",
        "keyfile",
    ]) || folded.ends_with("auth")
    {
        return true;
    }
    // private[-_.]?key, api[-_.]?key, key[-_.]?file
    let with_separator = |first: &str, second: &str| {
        ["", "-", "_", "."]
            .iter()
            .any(|separator| folded.contains(&format!("{first}{separator}{second}")))
    };
    with_separator("private", "key")
        || with_separator("api", "key")
        || with_separator("key", "file")
}

/// A parameter's value, as the executor receives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseParamValue {
    Number(u64),
    Word(String),
}

impl DatabaseParamValue {
    fn shown(&self) -> String {
        match self {
            DatabaseParamValue::Number(number) => number.to_string(),
            DatabaseParamValue::Word(word) => word.clone(),
        }
    }
}

/// One `db` command, read (`ParsedDatabaseCommand`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDatabaseCommand {
    pub operation: &'static DatabaseOperationSpec,
    /// The argument's value (a number for a session id), or `None`.
    pub argument: Option<DatabaseParamValue>,
    /// Each given flag's value, by flag name, in the order given.
    pub flags: Vec<(&'static str, DatabaseParamValue)>,
    /// The canonical argv WITHOUT the program: operation, argument, flags in catalog order.
    pub canonical_args: Vec<String>,
}

impl ParsedDatabaseCommand {
    /// A flag's value, when given.
    pub fn flag(&self, name: &str) -> Option<&DatabaseParamValue> {
        self.flags
            .iter()
            .find(|(flag, _)| *flag == name)
            .map(|(_, value)| value)
    }
}

/// `^(?:0|[1-9][0-9]{0,8})$`.
fn is_integer_word(value: &str) -> bool {
    value == "0"
        || ((1..=9).contains(&value.len())
            && value.bytes().all(|byte| byte.is_ascii_digit())
            && !value.starts_with('0'))
}

/// `^[A-Za-z0-9_.$][A-Za-z0-9_.$-]{0,127}$`.
fn is_identifier(value: &str) -> bool {
    let first_ok = value
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'$'));
    first_ok
        && value.len() <= DATABASE_MAX_IDENTIFIER_LENGTH
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'$' | b'-'))
}

/// `^[A-Za-z0-9_][A-Za-z0-9_.-]{0,63}$`.
fn is_setting_name(value: &str) -> bool {
    let first_ok = value
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    first_ok
        && value.len() <= DATABASE_MAX_SETTING_NAME_LENGTH
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

/// `^[1-9][0-9]{0,14}$`.
fn is_session_id(value: &str) -> bool {
    (1..=DATABASE_MAX_SESSION_ID_DIGITS).contains(&value.len())
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && !value.starts_with('0')
}

/// `^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$`.
fn is_flag_name(value: &str) -> bool {
    value.starts_with(|c: char| c.is_ascii_lowercase())
        && value.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

fn join_words(words: &[String], conjunction: &str) -> String {
    match words {
        [] => String::new(),
        [only] => only.clone(),
        [head @ .., last] => format!("{} {conjunction} {last}", head.join(", ")),
    }
}

fn choices_for(
    param: &DatabaseParamSpec,
    engine: Option<DatabaseEngine>,
) -> &'static [&'static str] {
    if let Some(engine) = engine {
        if let Some((_, choices)) = param
            .choices_by_engine
            .iter()
            .find(|(known, _)| *known == engine)
        {
            return choices;
        }
    }
    param.choices
}

fn describe_value_label(param: &DatabaseParamSpec, engine: Option<DatabaseEngine>) -> String {
    if param.kind != DatabaseParamKind::Choice {
        return param.value_label.to_string();
    }
    let choices = choices_for(param, engine);
    // A long list reads better in the parameter's description.
    if choices.len() <= 4 {
        choices.join("|")
    } else {
        param.value_label.to_string()
    }
}

/// "db sessions [--limit N] [--state active|idle|...] ..." for one operation
/// (`describeDatabaseOperationUsage`).
pub fn describe_database_operation_usage(
    operation: &DatabaseOperationSpec,
    engine: Option<DatabaseEngine>,
) -> String {
    let mut words: Vec<String> = vec![DATABASE_PROGRAM.to_string(), operation.name.to_string()];
    if let Some(argument) = &operation.argument {
        let label = describe_value_label(argument, engine);
        words.push(if argument.required {
            label
        } else {
            format!("[{label}]")
        });
    }
    for flag in operation.flags {
        if let (Some(engine), Some(engines)) = (engine, flag.engines) {
            if !engines.contains(&engine) {
                continue;
            }
        }
        words.push(format!(
            "[--{} {}]",
            flag.name,
            describe_value_label(flag, engine)
        ));
    }
    words.join(" ")
}

/// "db sessions takes --limit, --state, --user and --database" / "takes no flags".
fn describe_flags(operation: &DatabaseOperationSpec) -> String {
    if operation.flags.is_empty() {
        return format!("db {} takes no flags", operation.name);
    }
    let flags: Vec<String> = operation
        .flags
        .iter()
        .map(|flag| format!("--{}", flag.name))
        .collect();
    format!("db {} takes {}", operation.name, join_words(&flags, "and"))
}

fn operation_list() -> String {
    let mut reads: Vec<String> = Vec::new();
    let mut writes: Vec<String> = Vec::new();
    for operation in DATABASE_DIAGNOSTIC_OPERATIONS {
        let names = std::iter::once(operation.name)
            .chain(operation.aliases.iter().copied())
            .collect::<Vec<_>>()
            .join(", ");
        if operation.tier == ResourceCommandTier::Read {
            reads.push(names);
        } else {
            writes.push(names);
        }
    }
    format!(
        "the db operations are {} (read-only) and {} (changes)",
        reads.join(", "),
        join_words(&writes, "and")
    )
}

/// Words a model reaches for that would run text it wrote (`FREE_TEXT_OPERATIONS`).
const FREE_TEXT_OPERATIONS: &[&str] = &[
    "sql",
    "query",
    "queries",
    "exec",
    "execute",
    "eval",
    "evalsha",
    "script",
    "run",
    "shell",
    "raw",
    "command",
    "cmd",
    "statement",
    "select",
    "explain",
    "call",
    "function",
    "psql",
    "mysql",
    "mongosh",
    "mongo",
    "redis-cli",
    "cli",
    "console",
    "aggregate",
    "find",
];

/// Words for changes the catalog does not have (`CHANGE_OPERATIONS`).
const CHANGE_OPERATIONS: &[&str] = &[
    "config",
    "config-set",
    "set",
    "set-setting",
    "alter",
    "alter-system",
    "reload",
    "flushall",
    "flushdb",
    "flush",
    "shutdown",
    "restart",
    "drop",
    "truncate",
    "delete",
    "del",
    "unlink",
    "insert",
    "update",
    "create",
    "grant",
    "revoke",
    "vacuum",
    "analyze",
    "reindex",
    "optimize",
    "repair",
    "save",
    "bgsave",
    "bgrewriteaof",
    "replicaof",
    "slaveof",
    "failover",
    "stepdown",
    "migrate",
    "expire",
    "debug",
    "acl",
    "client",
    "module",
    "compact",
    "kill-all",
];

/// Words for the two changes the catalog does have, spelled another way.
const SESSION_CHANGE_SPELLINGS: &[&str] = &[
    "kill",
    "killop",
    "kill-op",
    "kill-query",
    "cancel",
    "cancel-backend",
    "pg-cancel-backend",
    "terminate",
    "terminate-backend",
    "pg-terminate-backend",
    "kill-session",
    "kill-connection",
    "disconnect",
    "client-kill",
];

/// Flags a real database CLI takes to pick the server, the login or TLS (`CONNECTION_FLAGS`).
const CONNECTION_FLAGS: &[&str] = &[
    "host",
    "hostname",
    "port",
    "socket",
    "password",
    "pass",
    "pwd",
    "username",
    "login",
    "login-path",
    "uri",
    "url",
    "dsn",
    "conn",
    "connection",
    "connection-string",
    "auth",
    "authentication-database",
    "auth-source",
    "tls",
    "ssl",
    "ssl-mode",
    "sslmode",
    "cert",
    "key",
    "ca",
    "config",
    "config-file",
    "defaults-file",
    "defaults-extra-file",
    "init-command",
    "server",
    "cluster",
    "role",
];

/// Why the word is not an operation, and what to write instead (`describeUnknownOperation`).
fn describe_unknown_operation(word: &str) -> String {
    let folded = word.to_lowercase().replace('_', "-");
    if let Some(exact) = get_database_operation(&folded) {
        return format!(
            "{} is not a db operation; operations are lowercase words joined by dashes, so write \"db {}\"",
            quote_word(word),
            exact.name
        );
    }
    if SESSION_CHANGE_SPELLINGS.contains(&folded.as_str()) {
        return format!(
            "{} is not a db operation: to stop one session's running statement write \"db cancel-query ID\", to disconnect it write \"db terminate-session ID\" (ID is the number db sessions prints)",
            quote_word(word)
        );
    }
    if FREE_TEXT_OPERATIONS.contains(&folded.as_str()) {
        return format!(
            "{} is not a db operation: db never runs SQL, database commands or scripts the model writes, only operations from its fixed catalog; {}",
            quote_word(word),
            operation_list()
        );
    }
    if CHANGE_OPERATIONS.contains(&folded.as_str()) {
        return format!(
            "{} is not a db operation: the only changes db makes are cancel-query and terminate-session (one session at a time); settings, data, schema, replication and the server itself are never changed; {}",
            quote_word(word),
            operation_list()
        );
    }
    format!(
        "{} is not a db operation; {}",
        quote_word(word),
        operation_list()
    )
}

/// Why a value is not what the parameter takes; `None` when it is (`describeValueProblem`).
fn describe_value_problem(
    param: &DatabaseParamSpec,
    value: &str,
    shown_name: &str,
) -> Option<String> {
    match param.kind {
        DatabaseParamKind::Integer => {
            let minimum = param.minimum.unwrap_or(0);
            let maximum = param.maximum.unwrap_or(DATABASE_MAX_ROW_LIMIT);
            if is_integer_word(value) {
                if let Ok(parsed) = value.parse::<u64>() {
                    if parsed >= minimum && parsed <= maximum {
                        return None;
                    }
                }
            }
            Some(format!(
                "{shown_name} must be a whole number from {minimum} to {maximum}, written without leading zeros (got {})",
                quote_word(value)
            ))
        }
        DatabaseParamKind::Identifier => (!is_identifier(value)).then(|| {
            format!(
                "{shown_name} must be a name of 1-{DATABASE_MAX_IDENTIFIER_LENGTH} letters, digits and _ . $ - that does not start with \"-\" (got {})",
                quote_word(value)
            )
        }),
        DatabaseParamKind::Choice => {
            if param.choices.contains(&value) {
                return None;
            }
            let lower = value.to_lowercase();
            Some(match param.choices.iter().find(|choice| choice.to_lowercase() == lower) {
                Some(folded) => format!(
                    "{shown_name} is case-sensitive: write {} (got {})",
                    quote_word(folded),
                    quote_word(value)
                ),
                None => format!(
                    "{shown_name} must be one of {} (got {})",
                    param.choices.join(", "),
                    quote_word(value)
                ),
            })
        }
        DatabaseParamKind::SettingName => {
            if !is_setting_name(value) {
                return Some(format!(
                    "{shown_name} must be one setting's exact name: 1-{DATABASE_MAX_SETTING_NAME_LENGTH} letters, digits and _ . - (no wildcards; got {})",
                    quote_word(value)
                ));
            }
            is_database_credential_setting_name(value).then(|| {
                format!(
                    "{} is a credential setting, and db never reads credentials",
                    quote_word(value)
                )
            })
        }
        DatabaseParamKind::SessionId => {
            if is_session_id(value) {
                return None;
            }
            Some(match value.strip_prefix("session:") {
                Some(bare) => format!(
                    "{shown_name} is the bare number: write {}, not {}",
                    quote_word(bare),
                    quote_word(value)
                ),
                None => format!(
                    "{shown_name} must be the numeric session id db sessions prints: a positive whole number of at most {DATABASE_MAX_SESSION_ID_DIGITS} digits, without leading zeros (got {})",
                    quote_word(value)
                ),
            })
        }
    }
}

fn to_param_value(param: &DatabaseParamSpec, value: &str) -> DatabaseParamValue {
    match param.kind {
        DatabaseParamKind::Integer | DatabaseParamKind::SessionId => {
            DatabaseParamValue::Number(value.parse().unwrap_or(0))
        }
        _ => DatabaseParamValue::Word(value.to_string()),
    }
}

/// Read one `db` argv (`argv[0]` is the program) into one catalog operation, or say why it is
/// not one (`parseDatabaseCommand`).
pub fn parse_database_command(words: &[String]) -> Result<ParsedDatabaseCommand, String> {
    let Some(program) = words.first() else {
        return Err("empty command".to_string());
    };
    if program != DATABASE_PROGRAM {
        return Err(format!(
            "a database command starts with \"{DATABASE_PROGRAM}\" (got {})",
            quote_word(program)
        ));
    }
    let operation_word = words.get(1).map_or("", String::as_str);
    if operation_word.is_empty() {
        return Err(format!(
            "name an operation: \"db <operation> [argument] [--flag value]\"; {}",
            operation_list()
        ));
    }
    if operation_word.starts_with('-') {
        return Err(format!(
            "the operation comes right after \"db\", before any flag (got {}); {}",
            quote_word(operation_word),
            operation_list()
        ));
    }
    let Some(operation) = get_database_operation(operation_word) else {
        return Err(describe_unknown_operation(operation_word));
    };
    let usage = format!(
        "usage: {}",
        describe_database_operation_usage(operation, None)
    );
    let mut flags: Vec<(&'static str, DatabaseParamValue)> = Vec::new();
    let mut argument: Option<DatabaseParamValue> = None;
    let mut argument_word: Option<String> = None;
    let mut after_double_dash = false;
    let mut index = 2;
    while index < words.len() {
        let word = words.get(index).map_or("", String::as_str);
        index += 1;
        if !after_double_dash && word == "--" {
            after_double_dash = true;
            continue;
        }
        if !after_double_dash && word.starts_with('-') && word != "-" {
            if !word.starts_with("--") {
                return Err(format!(
                    "db takes long flags only, written like \"--limit 20\" or \"--limit=20\"; {} is not one ({}; {usage})",
                    quote_word(word),
                    describe_flags(operation)
                ));
            }
            let equals = word.find('=');
            let raw_name = match equals {
                Some(at) => word.get(2..at).unwrap_or_default(),
                None => word.get(2..).unwrap_or_default(),
            };
            if !is_flag_name(raw_name) {
                let lower = raw_name.to_lowercase().replace('_', "-");
                return Err(
                    match operation.flags.iter().find(|flag| flag.name == lower) {
                        Some(known) => format!(
                            "flags are lowercase words joined by dashes: write --{}, not {}",
                            known.name,
                            quote_word(&format!("--{raw_name}"))
                        ),
                        None => format!(
                            "{} is not a flag db knows ({}; {usage})",
                            quote_word(word),
                            describe_flags(operation)
                        ),
                    },
                );
            }
            let Some(flag) = operation
                .flags
                .iter()
                .find(|candidate| candidate.name == raw_name)
            else {
                if CONNECTION_FLAGS.contains(&raw_name) {
                    return Err(format!(
                        "--{raw_name} is not available: the Database AI agent connects to its own database with its own configuration, so a command cannot choose the server, the login or TLS ({})",
                        describe_flags(operation)
                    ));
                }
                return Err(format!(
                    "{}, not --{raw_name} ({usage})",
                    describe_flags(operation)
                ));
            };
            if flags.iter().any(|(given, _)| *given == flag.name) {
                return Err(format!(
                    "--{} is given more than once; give each flag once ({usage})",
                    flag.name
                ));
            }
            let value = match equals {
                Some(at) => word.get(at + 1..).unwrap_or_default().to_string(),
                None => {
                    let next = words.get(index);
                    // Never take a flag-looking word as a value: it would skip that flag's check.
                    match next {
                        Some(next) if !next.starts_with('-') => {
                            index += 1;
                            next.clone()
                        }
                        _ => {
                            return Err(format!(
                                "--{} needs a value{} ({usage})",
                                flag.name,
                                next.map_or_else(String::new, |next| format!(
                                    ", but the next word is {}",
                                    quote_word(next)
                                ))
                            ))
                        }
                    }
                }
            };
            if value.is_empty() {
                return Err(format!("--{} needs a value ({usage})", flag.name));
            }
            if let Some(problem) = describe_value_problem(flag, &value, &format!("--{}", flag.name))
            {
                return Err(problem);
            }
            flags.push((flag.name, to_param_value(flag, &value)));
            continue;
        }
        // A positional word: the operation's one argument.
        let Some(argument_spec) = &operation.argument else {
            return Err(format!(
                "db {} takes no argument (got {}; {usage})",
                operation.name,
                quote_word(word)
            ));
        };
        if let Some(first) = &argument_word {
            return Err(format!(
                "db {} takes one {}, but got {} and {} ({usage})",
                operation.name,
                argument_spec.value_label,
                quote_word(first),
                quote_word(word)
            ));
        }
        if let Some(problem) =
            describe_value_problem(argument_spec, word, argument_spec.value_label)
        {
            return Err(format!("{problem} ({usage})"));
        }
        argument_word = Some(word.to_string());
        argument = Some(to_param_value(argument_spec, word));
    }
    if let Some(argument_spec) = &operation.argument {
        if argument_spec.required && argument_word.is_none() {
            return Err(format!(
                "db {} needs {}: {} ({usage})",
                operation.name, argument_spec.value_label, argument_spec.description
            ));
        }
    }
    let mut canonical_args: Vec<String> = vec![operation.name.to_string()];
    if let Some(word) = &argument_word {
        canonical_args.push(word.clone());
    }
    for flag in operation.flags {
        if let Some((_, value)) = flags.iter().find(|(given, _)| *given == flag.name) {
            canonical_args.push(format!("--{}", flag.name));
            canonical_args.push(value.shown());
        }
    }
    Ok(ParsedDatabaseCommand {
        operation,
        argument,
        flags,
        canonical_args,
    })
}

/// The operations one engine supports, in catalog order (`getDatabaseOperationsForEngine`).
pub fn get_database_operations_for_engine(
    engine: DatabaseEngine,
) -> Vec<&'static DatabaseOperationSpec> {
    DATABASE_DIAGNOSTIC_OPERATIONS
        .iter()
        .filter(|operation| operation.engines.contains(&engine))
        .collect()
}

/// Why this engine cannot run the parsed command, or `None` when it can: an unknown engine, an
/// operation the engine lacks, a flag that does not apply to it, a choice it does not have
/// (`getDatabaseEngineRefusal`). The executor asks this before it runs anything.
pub fn get_database_engine_refusal(
    command: &ParsedDatabaseCommand,
    engine_value: &str,
) -> Option<String> {
    let Some(engine) = parse_database_engine(engine_value) else {
        let known: Vec<String> = ALL_DATABASE_ENGINES
            .iter()
            .map(|engine| engine.display_name().to_string())
            .collect();
        return Some(format!(
            "the Database AI agent does not know the engine {}: it runs its catalog on {}",
            quote_word(engine_value),
            join_words(&known, "and")
        ));
    };
    let name = engine.display_name();
    let operation = command.operation;
    if !operation.engines.contains(&engine) {
        let names: Vec<&str> = get_database_operations_for_engine(engine)
            .iter()
            .map(|candidate| candidate.name)
            .collect();
        return Some(format!(
            "db {} is not available on {name}; on {name} the operations are {}",
            operation.name,
            names.join(", ")
        ));
    }
    for flag in operation.flags {
        if command.flag(flag.name).is_some()
            && flag
                .engines
                .is_some_and(|engines| !engines.contains(&engine))
        {
            return Some(format!(
                "--{} is not available for db {} on {name}",
                flag.name, operation.name
            ));
        }
    }
    if let (Some(argument_spec), Some(argument)) = (&operation.argument, &command.argument) {
        if argument_spec.kind == DatabaseParamKind::Choice {
            let choices = choices_for(argument_spec, Some(engine));
            let shown = argument.shown();
            if !choices.contains(&shown.as_str()) {
                return Some(format!(
                    "{} is not a {} on {name}; {name} has {}",
                    quote_word(&shown),
                    argument_spec.value_label,
                    choices.join(", ")
                ));
            }
        }
    }
    None
}

fn engine_tag(engines: &[DatabaseEngine], engine: Option<DatabaseEngine>) -> String {
    if engine.is_some() || engines.len() == ALL_DATABASE_ENGINES.len() {
        return String::new();
    }
    format!(
        " ({})",
        engines
            .iter()
            .map(|candidate| candidate.display_name())
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Notes on the flags and choices that apply to only some engines, or have a long list.
fn param_notes(operation: &DatabaseOperationSpec, engine: Option<DatabaseEngine>) -> String {
    let mut notes: Vec<String> = Vec::new();
    for flag in operation.flags {
        if let (None, Some(engines)) = (engine, flag.engines) {
            notes.push(format!(
                "--{} on {} only",
                flag.name,
                engines
                    .iter()
                    .map(|candidate| candidate.display_name())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    if let Some(argument_spec) = &operation.argument {
        if argument_spec.kind == DatabaseParamKind::Choice
            && choices_for(argument_spec, engine).len() > 4
        {
            if engine.is_some() {
                notes.push(format!(
                    "{}: {}",
                    argument_spec.value_label,
                    choices_for(argument_spec, engine).join(", ")
                ));
            } else if !argument_spec.choices_by_engine.is_empty() {
                for candidate in ALL_DATABASE_ENGINES {
                    if let Some((_, choices)) = argument_spec
                        .choices_by_engine
                        .iter()
                        .find(|(known, _)| known == candidate)
                    {
                        notes.push(format!(
                            "{} {}: {}",
                            candidate.display_name(),
                            argument_spec.value_label,
                            choices.join(", ")
                        ));
                    }
                }
            }
        }
    }
    if notes.is_empty() {
        String::new()
    } else {
        format!("; {}", notes.join("; "))
    }
}

fn operation_bullet(operation: &DatabaseOperationSpec, engine: Option<DatabaseEngine>) -> String {
    let aliases = if operation.aliases.is_empty() {
        String::new()
    } else {
        format!(
            " (also `{}`)",
            operation
                .aliases
                .iter()
                .map(|alias| format!("db {alias}"))
                .collect::<Vec<_>>()
                .join("`, `")
        )
    };
    format!(
        "- `{}`{aliases}: {}{}{}.",
        describe_database_operation_usage(operation, engine),
        operation.summary,
        engine_tag(operation.engines, engine),
        param_notes(operation, engine)
    )
}

fn guide_operations(
    engine: Option<DatabaseEngine>,
    is_read: bool,
) -> Vec<&'static DatabaseOperationSpec> {
    DATABASE_DIAGNOSTIC_OPERATIONS
        .iter()
        .filter(|operation| {
            (operation.tier == ResourceCommandTier::Read) == is_read
                && engine.is_none_or(|engine| operation.engines.contains(&engine))
        })
        .collect()
}

/// The read cheat-sheet: with an engine, only what it supports; otherwise every operation,
/// tagged with the engines it runs on (`getDatabaseReadCommandGuide`).
pub fn get_database_read_command_guide(engine_value: Option<&str>) -> String {
    let engine = engine_value.and_then(parse_database_engine);
    let place = engine.map_or_else(String::new, |engine| {
        format!(" on this {} server", engine.display_name())
    });
    let mut lines = vec![format!(
        "- `db` runs one operation from a fixed diagnostic catalog{place} — never SQL, database commands or scripts you write: `db <operation> [argument] [--flag value]`, long flags only (`--limit 20` or `--limit=20`), each flag once."
    )];
    lines.extend(
        guide_operations(engine, true)
            .into_iter()
            .map(|operation| operation_bullet(operation, engine)),
    );
    lines.push("- Query text in results is normalized: string and number literals show as ? (credentials are never shown).".to_string());
    lines.join("\n")
}

/// The write cheat-sheet: the two changes, their tiers and targets, and what never changes
/// (`getDatabaseWriteCommandGuide`).
pub fn get_database_write_command_guide(engine_value: Option<&str>) -> String {
    let engine = engine_value.and_then(parse_database_engine);
    let mut lines: Vec<String> = guide_operations(engine, false)
        .into_iter()
        .map(|operation| {
            let tier = if operation.tier == ResourceCommandTier::SafeWrite {
                "safe: may run without approval in Automatic mode"
            } else {
                "risky: needs approval unless allowlisted or approvals are bypassed"
            };
            format!(
                "- `{}` ({tier}): {}{}.",
                describe_database_operation_usage(operation, engine),
                operation.summary,
                engine_tag(operation.engines, engine)
            )
        })
        .collect();
    if lines.is_empty() {
        lines.push(format!(
            "- No changes: db makes no change on {}.",
            engine.map_or("this engine", DatabaseEngine::display_name)
        ));
    } else {
        lines.push(format!(
            "- ID is the number `db sessions` prints ({}); the change's target is `session:ID`, one session per command.",
            SESSION_ID_ARGUMENT
                .description
                .strip_prefix("the numeric id `db sessions` prints: ")
                .unwrap_or(SESSION_ID_ARGUMENT.description)
        ));
    }
    lines.push("- Nothing else changes the database: no SQL, no setting changes (ALTER SYSTEM, SET GLOBAL, CONFIG SET), no FLUSHALL/FLUSHDB, no SHUTDOWN, no schema, data, user or replication changes.".to_string());
    lines.join("\n")
}

// ---- The policy -------------------------------------------------------------------------------

/// The target a session write names, as write-scope globs see it (`databaseSessionTarget`).
pub fn database_session_target(id: &str) -> String {
    format!("session:{id}")
}

fn describe_tier(operation: &DatabaseOperationSpec, command: &ParsedDatabaseCommand) -> String {
    let id = command
        .argument
        .as_ref()
        .map(DatabaseParamValue::shown)
        .unwrap_or_default();
    match operation.tier {
        ResourceCommandTier::Read => format!(
            "db {} is a read-only diagnostic: it {}",
            operation.name, operation.summary
        ),
        ResourceCommandTier::SafeWrite => format!(
            "db {} changes one session only ({}): it {}",
            operation.name,
            database_session_target(&id),
            operation.summary
        ),
        _ => format!(
            "db {} changes one session only ({}), and the change cannot be undone: it {}",
            operation.name,
            database_session_target(&id),
            operation.summary
        ),
    }
}

/// The verdict on one argv (`evaluateDatabaseArgv`).
pub fn evaluate_database_argv(argv: &[String]) -> ResourceCommandPolicyResult {
    let command = match parse_database_command(argv) {
        Ok(command) => command,
        Err(reason) => return denied_result(argv, reason),
    };
    let operation = command.operation;
    let tier = operation.tier;
    let is_write = tier != ResourceCommandTier::Read;
    // A write always names its one session; fail closed if it somehow did not.
    if is_write && command.argument.is_none() {
        return denied_result(
            argv,
            format!("db {} must name the one session it changes", operation.name),
        );
    }
    let display: Vec<String> = std::iter::once(DATABASE_PROGRAM.to_string())
        .chain(command.canonical_args.iter().cloned())
        .collect();
    ResourceCommandPolicyResult {
        tier,
        reason: describe_tier(operation, &command),
        program: DATABASE_PROGRAM.to_string(),
        args: command.canonical_args.clone(),
        verb: operation.name.to_string(),
        display_command: render_resource_display_command(&display),
        targets: if is_write {
            vec![database_session_target(
                &command
                    .argument
                    .as_ref()
                    .map(DatabaseParamValue::shown)
                    .unwrap_or_default(),
            )]
        } else {
            Vec::new()
        },
        requires_human: false,
    }
}

/// The db policy (`DatabaseCommandPolicy`).
#[derive(Debug)]
pub struct DatabaseCommandPolicy;

pub static DATABASE_COMMAND_POLICY: DatabaseCommandPolicy = DatabaseCommandPolicy;

impl ResourceToolPolicy for DatabaseCommandPolicy {
    fn name(&self) -> &'static str {
        "db"
    }

    fn programs(&self) -> &'static [&'static str] {
        &[DATABASE_PROGRAM]
    }

    fn read_command_guide(&self) -> String {
        get_database_read_command_guide(None)
    }

    fn write_command_guide(&self) -> String {
        get_database_write_command_guide(None)
    }

    fn evaluate_argv(&self, argv: &[String]) -> ResourceCommandPolicyResult {
        evaluate_database_argv(argv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn database_guides_and_engine_refusals_cover_every_engine_and_branch() -> Result<(), String> {
        for engine in [
            None,
            Some("postgresql"),
            Some("mysql"),
            Some("mongodb"),
            Some("redis"),
        ] {
            let read_guide = get_database_read_command_guide(engine);
            let write_guide = get_database_write_command_guide(engine);
            assert!(!read_guide.is_empty());
            assert!(!write_guide.is_empty());
        }
        assert!(get_database_write_command_guide(Some("redis")).contains("terminate-session"));
        for engine in ALL_DATABASE_ENGINES {
            assert!(!get_database_operations_for_engine(*engine).is_empty());
        }

        // Unknown engine refused.
        let sessions = parse_database_command(&argv(&["db", "sessions"]))?;
        assert!(get_database_engine_refusal(&sessions, "sqlite").is_some());
        assert_eq!(get_database_engine_refusal(&sessions, "postgresql"), None);

        // Operation unsupported on Redis (e.g. locks).
        let locks = parse_database_command(&argv(&["db", "locks"]))?;
        assert!(get_database_engine_refusal(&locks, "redis")
            .is_some_and(|r| r.contains("is not available on Redis")));
        assert_eq!(get_database_engine_refusal(&locks, "postgresql"), None);

        // Engine-specific flag refused on another engine (--state is SQL & MongoDB only, not Redis).
        let pg_sessions = parse_database_command(&argv(&["db", "sessions", "--state", "active"]))?;
        assert!(get_database_engine_refusal(&pg_sessions, "redis")
            .is_some_and(|r| r.contains("--state is not available")));
        assert_eq!(
            get_database_engine_refusal(&pg_sessions, "postgresql"),
            None
        );

        // Choice argument unsupported on engine (memory is a Redis info section, not MongoDB).
        let info_redis = parse_database_command(&argv(&["db", "info", "memory"]))?;
        assert!(get_database_engine_refusal(&info_redis, "mongodb")
            .is_some_and(|r| r.contains("is not a")));
        assert_eq!(get_database_engine_refusal(&info_redis, "redis"), None);

        // Write commands return canonical targets and tiers.
        let cancel = evaluate_database_argv(&argv(&["db", "cancel-query", "12345"]));
        assert_eq!(cancel.tier, ResourceCommandTier::SafeWrite);
        assert_eq!(cancel.targets, vec!["session:12345"]);
        let term = evaluate_database_argv(&argv(&["db", "terminate-session", "12345"]));
        assert_eq!(term.tier, ResourceCommandTier::RiskyWrite);
        assert_eq!(term.targets, vec!["session:12345"]);

        // Param spec builder helper constructs expected default fields.
        let p = param("user", DatabaseParamKind::Identifier, "NAME", "user name");
        assert_eq!(p.name, "user");
        assert!(!p.required);
        assert_eq!(p.minimum, None);

        assert!(parse_database_command(&[]).is_err());
        assert!(parse_database_command(&argv(&["psql", "sessions"])).is_err());
        assert_eq!(
            evaluate_database_argv(&argv(&["psql", "sessions"])).tier,
            ResourceCommandTier::Denied
        );
        Ok(())
    }
}
