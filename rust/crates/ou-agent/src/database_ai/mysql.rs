//! The db catalog on MySQL (5.7 and later), MariaDB (10.3 and later) and Percona Server (Node's
//! `Executors/Database/MySqlDiagnostics.ts`). Each operation is one or a few statements this file
//! owns; the catalog's typed parameters reach them as `?` placeholders (each value escaped as
//! mysql2 escaped it), never spliced into the text, and a session id is re-checked as a whole
//! number before a KILL.
//!
//! Reads run with `SET SESSION TRANSACTION READ ONLY` and a statement time limit -
//! `max_execution_time` (milliseconds) on MySQL, `max_statement_time` (seconds) on MariaDB -
//! plus short lock waits (`lock_wait_timeout`, `innodb_lock_wait_timeout`), so no read outlives
//! the job or waits long behind a lock.
//!
//! The two writes, cancel-query (`KILL QUERY`) and terminate-session (`KILL CONNECTION`), first
//! look up the agent's own connection (`CONNECTION_ID()`) and the target in the processlist,
//! and never kill the agent's own connection, one that is not there, a replication or
//! event-scheduler thread, or (for a cancel) a session with nothing running. Then they look at
//! the target once more, so the output says what the KILL did.

use super::drivers::{SqlConnection, SqlParam};
use super::output::{
    col, col_as, field, fields, format_bytes, limit_rows, normalize_query_text, note, query_col,
    query_field, records, table, titled_fields, titled_table, CellKind, OutputColumn, OutputField,
    OutputSection,
};
use super::types::{
    argument_string, argument_text, failed, failed_with, flag_integer, flag_string, not_run,
    refused_by_agent, session_id_of, DbError, DiagnosticOutcome, DiagnosticRun, EngineProbe,
};
use super::value::{js_number_text, js_round, to_number_of, Obj, Val};
use ou_resource_policy::database::{
    is_database_credential_setting_name, DATABASE_DEFAULT_ROW_LIMIT, DATABASE_MAX_ROW_LIMIT,
};

/// Threads a KILL must never reach: the server's own, not a client's.
const SYSTEM_USERS: &[&str] = &["system user", "event_scheduler"];
const SYSTEM_COMMANDS: &[&str] = &["Daemon", "Binlog Dump", "Binlog Dump GTID"];

/// The smallest lock wait MySQL takes (seconds).
const MIN_LOCK_WAIT_SECONDS: u64 = 1;

/// The server's flavour and version numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MySqlServer {
    pub version: String,
    pub version_comment: String,
    pub is_mariadb: bool,
    pub is_percona: bool,
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

const PROCESSLIST_COLUMNS: &str = "ID AS id, USER AS user_name, HOST AS host, DB AS database_name, TIME AS seconds, COMMAND AS command, STATE AS state, INFO AS query";

pub const VERSION: &str = "SELECT VERSION() AS version, @@version_comment AS version_comment";
pub const READ_ONLY_SESSION: &str = "SET SESSION TRANSACTION READ ONLY";
pub const MYSQL_STATEMENT_TIMEOUT: &str = "SET SESSION max_execution_time = ?";
pub const MARIADB_STATEMENT_TIMEOUT: &str = "SET SESSION max_statement_time = ?";
pub const LOCK_WAIT_TIMEOUT: &str = "SET SESSION lock_wait_timeout = ?";
pub const INNODB_LOCK_WAIT_TIMEOUT: &str = "SET SESSION innodb_lock_wait_timeout = ?";
pub const PING: &str = "SELECT 1 AS ok, CURRENT_USER() AS user_name";
pub const VERSION_DETAILS: &str = "SELECT @@version_compile_os AS os, @@version_compile_machine AS machine, @@read_only AS read_only";
pub const UPTIME: &str = "SHOW GLOBAL STATUS LIKE 'Uptime'";

fn sessions_sql(state: Option<&str>) -> String {
    let filter = match state {
        Some("active") => "\n  AND COMMAND <> 'Sleep'",
        Some("idle") => "\n  AND COMMAND = 'Sleep'",
        Some("idle-in-transaction") => "\n  AND COMMAND = 'Sleep'\n  AND ID IN (SELECT trx_mysql_thread_id FROM information_schema.INNODB_TRX)",
        _ => "",
    };
    let order = if state.is_some() {
        "TIME DESC, ID"
    } else {
        "(COMMAND = 'Sleep'), TIME DESC, ID"
    };
    format!(
        "SELECT {PROCESSLIST_COLUMNS}
FROM information_schema.PROCESSLIST
WHERE ID <> CONNECTION_ID() AND (? IS NULL OR USER = ?) AND (? IS NULL OR DB = ?){filter}
ORDER BY {order}
LIMIT ?"
    )
}

fn long_queries_sql() -> String {
    format!(
        "SELECT {PROCESSLIST_COLUMNS}
FROM information_schema.PROCESSLIST
WHERE ID <> CONNECTION_ID()
  AND COMMAND NOT IN ('Sleep', 'Daemon', 'Binlog Dump', 'Binlog Dump GTID')
  AND TIME >= ?
ORDER BY TIME DESC, ID
LIMIT ?"
    )
}

pub const BLOCKING_PERFORMANCE_SCHEMA: &str = "SELECT r.trx_mysql_thread_id AS waiting_id,
  TIMESTAMPDIFF(SECOND, r.trx_wait_started, NOW()) AS wait_seconds,
  rl.OBJECT_SCHEMA AS locked_schema, rl.OBJECT_NAME AS locked_table, rl.INDEX_NAME AS locked_index,
  rl.LOCK_MODE AS waiting_lock_mode,
  b.trx_mysql_thread_id AS blocking_id, bl.LOCK_MODE AS blocking_lock_mode,
  TIMESTAMPDIFF(SECOND, b.trx_started, NOW()) AS blocking_trx_seconds,
  r.trx_query AS waiting_query, b.trx_query AS blocking_query
FROM performance_schema.data_lock_waits AS w
JOIN information_schema.INNODB_TRX AS r ON r.trx_id = w.REQUESTING_ENGINE_TRANSACTION_ID
JOIN information_schema.INNODB_TRX AS b ON b.trx_id = w.BLOCKING_ENGINE_TRANSACTION_ID
JOIN performance_schema.data_locks AS rl ON rl.ENGINE_LOCK_ID = w.REQUESTING_ENGINE_LOCK_ID
JOIN performance_schema.data_locks AS bl ON bl.ENGINE_LOCK_ID = w.BLOCKING_ENGINE_LOCK_ID
ORDER BY wait_seconds DESC, waiting_id
LIMIT ?";
pub const BLOCKING_INFORMATION_SCHEMA: &str = "SELECT r.trx_mysql_thread_id AS waiting_id,
  TIMESTAMPDIFF(SECOND, r.trx_wait_started, NOW()) AS wait_seconds,
  rl.lock_table AS locked_table, rl.lock_index AS locked_index,
  rl.lock_mode AS waiting_lock_mode,
  b.trx_mysql_thread_id AS blocking_id, bl.lock_mode AS blocking_lock_mode,
  TIMESTAMPDIFF(SECOND, b.trx_started, NOW()) AS blocking_trx_seconds,
  r.trx_query AS waiting_query, b.trx_query AS blocking_query
FROM information_schema.INNODB_LOCK_WAITS AS w
JOIN information_schema.INNODB_TRX AS r ON r.trx_id = w.requesting_trx_id
JOIN information_schema.INNODB_TRX AS b ON b.trx_id = w.blocking_trx_id
JOIN information_schema.INNODB_LOCKS AS rl ON rl.lock_id = w.requested_lock_id
JOIN information_schema.INNODB_LOCKS AS bl ON bl.lock_id = w.blocking_lock_id
ORDER BY wait_seconds DESC, waiting_id
LIMIT ?";
pub const LOCKS_PERFORMANCE_SCHEMA: &str =
    "SELECT t.trx_mysql_thread_id AS session_id, l.ENGINE_TRANSACTION_ID AS trx_id,
  l.OBJECT_SCHEMA AS schema_name, l.OBJECT_NAME AS table_name, l.INDEX_NAME AS index_name,
  l.LOCK_TYPE AS lock_type, l.LOCK_MODE AS lock_mode, l.LOCK_STATUS AS lock_status,
  TIMESTAMPDIFF(SECOND, t.trx_started, NOW()) AS trx_seconds
FROM performance_schema.data_locks AS l
LEFT JOIN information_schema.INNODB_TRX AS t ON t.trx_id = l.ENGINE_TRANSACTION_ID
ORDER BY (l.LOCK_STATUS = 'GRANTED'), t.trx_started, l.ENGINE_TRANSACTION_ID
LIMIT ?";
pub const LOCKS_INFORMATION_SCHEMA: &str =
    "SELECT t.trx_mysql_thread_id AS session_id, l.lock_trx_id AS trx_id,
  l.lock_table AS table_name, l.lock_index AS index_name,
  l.lock_type AS lock_type, l.lock_mode AS lock_mode,
  CASE WHEN t.trx_state = 'LOCK WAIT' THEN 'WAITING' ELSE 'GRANTED' END AS lock_status,
  TIMESTAMPDIFF(SECOND, t.trx_started, NOW()) AS trx_seconds
FROM information_schema.INNODB_LOCKS AS l
LEFT JOIN information_schema.INNODB_TRX AS t ON t.trx_id = l.lock_trx_id
ORDER BY lock_status DESC, t.trx_started, l.lock_trx_id
LIMIT ?";
pub const REPLICA_STATUS: &str = "SHOW REPLICA STATUS";
pub const SLAVE_STATUS: &str = "SHOW SLAVE STATUS";
pub const BINARY_LOG_STATUS: &str = "SHOW BINARY LOG STATUS";
pub const MASTER_STATUS: &str = "SHOW MASTER STATUS";
pub const MYSQL_REPLICATION_IDENTITY: &str = "SELECT @@server_id AS server_id, @@read_only AS read_only, @@super_read_only AS super_read_only, @@gtid_mode AS gtid_mode";
pub const MARIADB_REPLICATION_IDENTITY: &str = "SELECT @@server_id AS server_id, @@read_only AS read_only, @@gtid_current_pos AS gtid_current_pos";

fn connected_replicas_sql() -> String {
    format!(
        "SELECT {PROCESSLIST_COLUMNS}
FROM information_schema.PROCESSLIST
WHERE COMMAND IN ('Binlog Dump', 'Binlog Dump GTID')
ORDER BY ID"
    )
}

pub const CONNECTION_STATUS: &str = "SHOW GLOBAL STATUS WHERE Variable_name IN ('Threads_connected', 'Threads_running', 'Max_used_connections', 'Aborted_connects', 'Connection_errors_max_connections')";
pub const CONNECTION_LIMITS: &str =
    "SELECT @@max_connections AS max_connections, @@max_user_connections AS max_user_connections";
pub const CONNECTION_GROUPS: &str =
    "SELECT USER AS user_name, DB AS database_name, COMMAND AS command, COUNT(*) AS connections
FROM information_schema.PROCESSLIST
GROUP BY USER, DB, COMMAND
ORDER BY connections DESC, user_name, database_name
LIMIT ?";
pub const DATABASE_SIZES: &str =
    "SELECT TABLE_SCHEMA AS database_name, SUM(DATA_LENGTH + INDEX_LENGTH) AS size_bytes,
  SUM(DATA_LENGTH) AS data_bytes, SUM(INDEX_LENGTH) AS index_bytes, COUNT(*) AS tables
FROM information_schema.TABLES
GROUP BY TABLE_SCHEMA
ORDER BY size_bytes DESC, database_name
LIMIT ?";
pub const TABLE_SIZES: &str = "SELECT TABLE_SCHEMA AS schema_name, TABLE_NAME AS table_name, ENGINE AS engine, TABLE_ROWS AS estimated_rows,
  DATA_LENGTH AS data_bytes, INDEX_LENGTH AS index_bytes, DATA_LENGTH + INDEX_LENGTH AS total_bytes, DATA_FREE AS free_bytes
FROM information_schema.TABLES
WHERE TABLE_TYPE = 'BASE TABLE'
  AND ((? IS NOT NULL AND TABLE_SCHEMA = ?) OR (? IS NULL AND TABLE_SCHEMA NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys')))
ORDER BY total_bytes DESC, schema_name, table_name
LIMIT ?";
pub const PERFORMANCE_SCHEMA_ENABLED: &str = "SELECT @@performance_schema AS enabled";
pub const TOP_STATEMENTS: &str = "SELECT SCHEMA_NAME AS schema_name, COUNT_STAR AS calls,
  ROUND(SUM_TIMER_WAIT / 1000000000, 1) AS total_ms, ROUND(AVG_TIMER_WAIT / 1000000000, 2) AS mean_ms,
  SUM_ROWS_EXAMINED AS rows_examined, SUM_ROWS_SENT AS rows_sent, SUM_NO_INDEX_USED AS no_index_used,
  DIGEST_TEXT AS query
FROM performance_schema.events_statements_summary_by_digest
WHERE DIGEST_TEXT IS NOT NULL
ORDER BY SUM_TIMER_WAIT DESC
LIMIT ?";
pub const SETTING_BY_NAME: &str = "SHOW GLOBAL VARIABLES WHERE Variable_name = ?";
pub const ALL_SETTINGS: &str = "SHOW GLOBAL VARIABLES";
pub const SLOW_LOG_SETTINGS: &str = "SELECT @@slow_query_log AS slow_query_log, @@log_output AS log_output, @@long_query_time AS long_query_time";
pub const SLOW_LOG: &str = "SELECT start_time, user_host, query_time, lock_time, rows_sent, rows_examined, db AS database_name,
  CONVERT(sql_text USING utf8mb4) AS query
FROM mysql.slow_log
ORDER BY start_time DESC
LIMIT ?";
pub const INNODB_STATUS: &str = "SHOW ENGINE INNODB STATUS";
pub const OWN_CONNECTION_ID: &str = "SELECT CONNECTION_ID() AS id";

fn session_by_id_sql() -> String {
    format!(
        "SELECT {PROCESSLIST_COLUMNS}
FROM information_schema.PROCESSLIST
WHERE ID = ?"
    )
}

pub const KILL_QUERY: &str = "KILL QUERY ?";
pub const KILL_CONNECTION: &str = "KILL CONNECTION ?";
pub const PROBE: &str =
    "SELECT VERSION() AS version, @@version_comment AS version_comment, @@read_only AS read_only";

fn session_columns() -> Vec<OutputColumn> {
    vec![
        col("id"),
        col_as("user_name", "user"),
        col("host"),
        col_as("database_name", "db"),
        col_as("seconds", "time_s"),
        col("command"),
        col("state"),
        query_col("query"),
    ]
}

fn int(value: u64) -> SqlParam {
    SqlParam::Int(i64::try_from(value).unwrap_or(i64::MAX))
}

fn text(value: Option<String>) -> SqlParam {
    SqlParam::Text(value)
}

fn first(rows: &[Obj]) -> Obj {
    rows.first().cloned().unwrap_or_default()
}

fn with_note(mut sections: Vec<OutputSection>, more: Option<OutputSection>) -> Vec<OutputSection> {
    sections.extend(more);
    sections
}

/// `parseMySqlServer`: `VERSION()` and `@@version_comment` as the flavour and its numbers.
pub fn parse_mysql_server(version: &Val, version_comment: &Val) -> MySqlServer {
    let text = version.as_str().unwrap_or_default();
    let comment = version_comment.as_str().unwrap_or_default();
    // Old MariaDB prefixes its version with 5.5.5- for replication clients.
    let bare = text.strip_prefix("5.5.5-").unwrap_or(text);
    let numbers: Vec<u64> = {
        let mut parts = Vec::new();
        let mut rest = bare;
        for index in 0..3 {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if digits.is_empty() {
                parts.clear();
                break;
            }
            rest = &rest[digits.len()..];
            parts.push(digits.parse::<u64>().unwrap_or(0));
            if index < 2 {
                match rest.strip_prefix('.') {
                    Some(after) => rest = after,
                    None => {
                        parts.clear();
                        break;
                    }
                }
            }
        }
        parts
    };
    let lower = |s: &str| s.to_ascii_lowercase();
    MySqlServer {
        version: bare.to_string(),
        version_comment: comment.to_string(),
        is_mariadb: lower(text).contains("mariadb") || lower(comment).contains("mariadb"),
        is_percona: lower(comment).contains("percona"),
        major: numbers.first().copied().unwrap_or(0),
        minor: numbers.get(1).copied().unwrap_or(0),
        patch: numbers.get(2).copied().unwrap_or(0),
    }
}

fn at_least(server: &MySqlServer, major: u64, minor: u64, patch: u64) -> bool {
    (server.major, server.minor, server.patch) >= (major, minor, patch)
}

/// `describeMySqlServer`: "MySQL 8.4.2", "MariaDB 11.4.2", "Percona Server 8.0.36-28".
pub fn describe_mysql_server(server: &MySqlServer) -> String {
    let number = server
        .version
        .split(['-', ' ', '\t', '\n'])
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(&server.version);
    if server.is_mariadb {
        return format!("MariaDB {number}");
    }
    if server.is_percona {
        let whole = server
            .version
            .split(char::is_whitespace)
            .next()
            .filter(|part| !part.is_empty())
            .unwrap_or(number);
        return format!("Percona Server {whole}");
    }
    format!("MySQL {number}")
}

/// `performance_schema.data_locks` exists from MySQL 8.0; MariaDB keeps `INNODB_LOCKS`.
fn uses_performance_schema_locks(server: &MySqlServer) -> bool {
    !server.is_mariadb && server.major >= 8
}

async fn read_server(connection: &mut dyn SqlConnection) -> Result<MySqlServer, DbError> {
    let row = first(&connection.query(VERSION, &[]).await?);
    Ok(parse_mysql_server(
        &row.at("version"),
        &row.at("version_comment"),
    ))
}

/// Session limits: a statement time limit and short lock waits (and read-only for reads).
async fn prepare_session(
    connection: &mut dyn SqlConnection,
    server: &MySqlServer,
    run: &DiagnosticRun<'_>,
    read_only: bool,
) -> Result<(), DbError> {
    if read_only {
        connection.query(READ_ONLY_SESSION, &[]).await?;
    }
    if server.is_mariadb {
        connection
            .query(
                MARIADB_STATEMENT_TIMEOUT,
                &[SqlParam::Float(
                    (run.statement_timeout_ms as f64 / 1000.0).max(0.001),
                )],
            )
            .await?;
    } else {
        connection
            .query(
                MYSQL_STATEMENT_TIMEOUT,
                &[int(run.statement_timeout_ms.max(1))],
            )
            .await?;
    }
    let lock_wait_seconds = MIN_LOCK_WAIT_SECONDS.max(run.lock_timeout_ms.div_ceil(1000));
    connection
        .query(LOCK_WAIT_TIMEOUT, &[int(lock_wait_seconds)])
        .await?;
    connection
        .query(INNODB_LOCK_WAIT_TIMEOUT, &[int(lock_wait_seconds)])
        .await?;
    Ok(())
}

/// A replica-status column that holds statement text (`Last_SQL_Error`, ...).
fn is_query_column(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("query") || lower.contains("sql")
}

/// `nonEmptyColumns`: a row's non-empty values, in order, for a vertical listing.
fn non_empty_columns(rows: &[Obj]) -> Vec<OutputColumn> {
    let mut keys: Vec<String> = Vec::new();
    for row in rows {
        for (key, value) in row.entries() {
            let empty = matches!(value, Val::Null) || value.as_str() == Some("");
            if !empty && !keys.contains(key) {
                keys.push(key.clone());
            }
        }
    }
    keys.into_iter()
        .map(|key| OutputColumn {
            kind: if is_query_column(&key) {
                CellKind::Query
            } else {
                CellKind::Text
            },
            key,
            header: None,
        })
        .collect()
}

fn fields_of(row: &Obj) -> Vec<OutputField> {
    row.entries()
        .iter()
        .map(|(name, value)| field(name, value.clone()))
        .collect()
}

/// MySQL 8 serves table statistics from a cache (a day old at most, by default).
fn cached_statistics_note(server: &MySqlServer) -> Vec<OutputSection> {
    if !server.is_mariadb && server.major >= 8 {
        vec![note("MySQL 8 caches these sizes for information_schema_stats_expiry seconds (a day by default), so a table that just grew may show its earlier size.")]
    } else {
        Vec::new()
    }
}

// ---- Reads ------------------------------------------------------------------------------------

async fn run_read(
    connection: &mut dyn SqlConnection,
    server: &MySqlServer,
    run: &DiagnosticRun<'_>,
) -> Result<DiagnosticOutcome, DbError> {
    let command = run.command;
    let limit = flag_integer(command, "limit", DATABASE_DEFAULT_ROW_LIMIT);
    let more = format!("Raise --limit (at most {DATABASE_MAX_ROW_LIMIT}).");
    Ok(match command.operation.name {
        "ping" => {
            let row = first(&connection.query(PING, &[]).await?);
            DiagnosticOutcome::Ok(vec![fields(vec![
                field(
                    "status",
                    format!("ok ({} answered SELECT 1)", describe_mysql_server(server)),
                ),
                field("user", row.at("user_name")),
            ])])
        }
        "version" => {
            let row = first(&connection.query(VERSION_DETAILS, &[]).await?);
            let uptime = first(&connection.query(UPTIME, &[]).await?);
            DiagnosticOutcome::Ok(vec![fields(vec![
                field("server", describe_mysql_server(server)),
                field("version", server.version.clone()),
                field("version_comment", server.version_comment.clone()),
                field("os", row.at("os")),
                field("machine", row.at("machine")),
                field("read_only", row.at("read_only")),
                field("uptime_seconds", uptime.at("Value")),
            ])])
        }
        "sessions" => {
            let state = flag_string(command, "state");
            let user = flag_string(command, "user");
            let database = flag_string(command, "database");
            let rows = connection
                .query(
                    &sessions_sql(state.as_deref()),
                    &[
                        text(user.clone()),
                        text(user),
                        text(database.clone()),
                        text(database),
                        int(limit + 1),
                    ],
                )
                .await?;
            let (rows, more) = limit_rows(
                rows,
                limit,
                &format!("Raise --limit (at most {DATABASE_MAX_ROW_LIMIT}) or narrow with --state, --user or --database."),
            );
            DiagnosticOutcome::Ok(with_note(
                vec![table(
                    session_columns(),
                    rows,
                    Some("No sessions match (the agent's own connection is not listed; without the PROCESS privilege only the login's own sessions are)."),
                )],
                more,
            ))
        }
        "long-queries" => {
            let min_seconds = flag_integer(command, "min-seconds", 5);
            let rows = connection
                .query(&long_queries_sql(), &[int(min_seconds), int(limit + 1)])
                .await?;
            let (rows, more_note) =
                limit_rows(rows, limit, &format!("{more} Or raise --min-seconds."));
            DiagnosticOutcome::Ok(with_note(
                vec![table(
                    session_columns(),
                    rows,
                    Some(&format!(
                        "No statement has been running for {min_seconds} seconds or more."
                    )),
                )],
                more_note,
            ))
        }
        "blocking" => {
            let sql = if uses_performance_schema_locks(server) {
                BLOCKING_PERFORMANCE_SCHEMA
            } else {
                BLOCKING_INFORMATION_SCHEMA
            };
            let rows = connection.query(sql, &[int(limit + 1)]).await?;
            let (rows, more_note) = limit_rows(rows, limit, &more);
            DiagnosticOutcome::Ok(with_note(
                vec![records(
                    "InnoDB lock waits: who waits, and who blocks",
                    vec![
                        col("waiting_id"),
                        col("wait_seconds"),
                        col("locked_schema"),
                        col("locked_table"),
                        col("locked_index"),
                        col("waiting_lock_mode"),
                        col("blocking_id"),
                        col("blocking_lock_mode"),
                        col("blocking_trx_seconds"),
                        query_col("waiting_query"),
                        query_col("blocking_query"),
                    ],
                    rows,
                    Some("No InnoDB transaction is waiting for a lock."),
                )],
                more_note,
            ))
        }
        "locks" => {
            let performance_schema = uses_performance_schema_locks(server);
            let sql = if performance_schema {
                LOCKS_PERFORMANCE_SCHEMA
            } else {
                LOCKS_INFORMATION_SCHEMA
            };
            let rows = connection.query(sql, &[int(limit + 1)]).await?;
            let (rows, more_note) = limit_rows(rows, limit, &more);
            DiagnosticOutcome::Ok(with_note(
                vec![table(
                    vec![
                        col("session_id"),
                        col("trx_id"),
                        col_as("schema_name", "schema"),
                        col_as("table_name", "table"),
                        col_as("index_name", "index"),
                        col("lock_type"),
                        col("lock_mode"),
                        col("trx_seconds"),
                        col("lock_status"),
                    ],
                    rows,
                    Some(if performance_schema {
                        "No InnoDB locks are held or awaited."
                    } else {
                        "No InnoDB lock is involved in a wait (this server lists only those)."
                    }),
                )],
                more_note,
            ))
        }
        "replication" => run_replication(connection, server).await?,
        "connections" => {
            let status = connection.query(CONNECTION_STATUS, &[]).await?;
            let limits = first(&connection.query(CONNECTION_LIMITS, &[]).await?);
            let groups = connection
                .query(CONNECTION_GROUPS, &[int(DATABASE_MAX_ROW_LIMIT + 1)])
                .await?;
            let (groups, more_note) = limit_rows(groups, DATABASE_MAX_ROW_LIMIT, "");
            let connected = status
                .iter()
                .find(|row| row.at("Variable_name").as_str() == Some("Threads_connected"))
                .and_then(|row| to_number_of(row.get("Value")));
            let max = to_number_of(limits.get("max_connections"));
            let mut shown: Vec<OutputField> = status
                .iter()
                .map(|row| field(&row.at("Variable_name").js_string(), row.at("Value")))
                .collect();
            shown.push(field("max_connections", limits.at("max_connections")));
            shown.push(field(
                "max_user_connections",
                limits.at("max_user_connections"),
            ));
            shown.push(field(
                "used_percent",
                match (connected, max) {
                    (Some(connected), Some(max)) if max != 0.0 => Val::Str(format!(
                        "{}%",
                        js_number_text(js_round(connected / max * 100.0))
                    )),
                    _ => Val::Null,
                },
            ));
            DiagnosticOutcome::Ok(with_note(
                vec![
                    fields(shown),
                    titled_table(
                        "Connections by user, database and command",
                        vec![
                            col_as("user_name", "user"),
                            col_as("database_name", "db"),
                            col("command"),
                            col("connections"),
                        ],
                        groups,
                        None,
                    ),
                ],
                more_note,
            ))
        }
        "database-sizes" => {
            let rows = connection
                .query(DATABASE_SIZES, &[int(DATABASE_MAX_ROW_LIMIT + 1)])
                .await?;
            let (rows, more_note) = limit_rows(rows, DATABASE_MAX_ROW_LIMIT, "");
            let rows = rows
                .into_iter()
                .map(|row| {
                    let size = format_bytes(&row.at("size_bytes"));
                    let data = format_bytes(&row.at("data_bytes"));
                    let indexes = format_bytes(&row.at("index_bytes"));
                    row.with("size", Val::Str(size))
                        .with("data", Val::Str(data))
                        .with("indexes", Val::Str(indexes))
                })
                .collect();
            let mut sections = with_note(
                vec![table(
                    vec![
                        col_as("database_name", "database"),
                        col("size"),
                        col("data"),
                        col("indexes"),
                        col("tables"),
                        col("size_bytes"),
                    ],
                    rows,
                    Some("No schema is visible to this login (information_schema lists only the schemas it has a privilege on)."),
                )],
                more_note,
            );
            sections.extend(cached_statistics_note(server));
            DiagnosticOutcome::Ok(sections)
        }
        "table-sizes" => {
            let database = flag_string(command, "database");
            let rows = connection
                .query(
                    TABLE_SIZES,
                    &[
                        text(database.clone()),
                        text(database.clone()),
                        text(database.clone()),
                        int(limit + 1),
                    ],
                )
                .await?;
            let (rows, more_note) = limit_rows(rows, limit, &more);
            let rows = rows
                .into_iter()
                .map(|row| {
                    let total = format_bytes(&row.at("total_bytes"));
                    let data = format_bytes(&row.at("data_bytes"));
                    let indexes = format_bytes(&row.at("index_bytes"));
                    let free = format_bytes(&row.at("free_bytes"));
                    row.with("total", Val::Str(total))
                        .with("data", Val::Str(data))
                        .with("indexes", Val::Str(indexes))
                        .with("free", Val::Str(free))
                })
                .collect();
            let title = match &database {
                Some(database) => format!("Largest tables in {database}"),
                None => "Largest tables".to_string(),
            };
            let empty = match &database {
                Some(database) => {
                    format!("No table in schema {database} is visible to this login.")
                }
                None => "No table is visible to this login.".to_string(),
            };
            let mut sections = with_note(
                vec![titled_table(
                    &title,
                    vec![
                        col_as("schema_name", "schema"),
                        col_as("table_name", "table"),
                        col("engine"),
                        col("total"),
                        col("data"),
                        col("indexes"),
                        col("free"),
                        col("estimated_rows"),
                    ],
                    rows,
                    Some(&empty),
                )],
                more_note,
            );
            sections.extend(cached_statistics_note(server));
            DiagnosticOutcome::Ok(sections)
        }
        "top-statements" => {
            let enabled = first(&connection.query(PERFORMANCE_SCHEMA_ENABLED, &[]).await?);
            if to_number_of(enabled.get("enabled")) != Some(1.0) {
                return Ok(DiagnosticOutcome::Ok(vec![note("performance_schema is off on this server, so there are no statement statistics to read. Turn it on with performance_schema=ON in the server's configuration (a restart).")]));
            }
            let rows = connection.query(TOP_STATEMENTS, &[int(limit + 1)]).await?;
            let (rows, more_note) = limit_rows(rows, limit, &more);
            DiagnosticOutcome::Ok(with_note(
                vec![titled_table(
                    "Statements by total time (performance_schema.events_statements_summary_by_digest)",
                    vec![
                        col_as("schema_name", "schema"),
                        col("calls"),
                        col("total_ms"),
                        col("mean_ms"),
                        col("rows_examined"),
                        col("rows_sent"),
                        col("no_index_used"),
                        query_col("query"),
                    ],
                    rows,
                    Some("No statement digests have been recorded yet."),
                )],
                more_note,
            ))
        }
        "settings" => run_settings(connection, argument_string(command)).await?,
        "slowlog" => run_slow_log(connection, limit).await?,
        "innodb-status" => {
            let row = first(&connection.query(INNODB_STATUS, &[]).await?);
            let status = match row.at("Status") {
                Val::Null => String::new(),
                other => other.js_string(),
            };
            DiagnosticOutcome::Ok(vec![OutputSection::Text {
                title: None,
                text: normalize_innodb_status_statements(&status),
            }])
        }
        other => failed(format!(
            "db {other} is not available on {}.",
            describe_mysql_server(server)
        )),
    })
}

/// Whether a line of the InnoDB monitor's report is the monitor's own text.
fn is_innodb_thread_line(line: &str) -> bool {
    ["MySQL thread id ", "MariaDB thread id "]
        .iter()
        .any(|prefix| {
            line.strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        })
}

fn is_innodb_monitor_line(line: &str) -> bool {
    let leading = |c: char| line.len() >= 3 && line.chars().take(3).all(|x| x == c);
    let numbered = |prefix: &str, suffix: &str| {
        line.strip_prefix(prefix).is_some_and(|rest| {
            let digits = rest.chars().take_while(char::is_ascii_digit).count();
            digits > 0 && rest[digits..].starts_with(suffix)
        })
    };
    leading('-')
        || leading('=')
        || line.starts_with("***")
        || numbered("TRANSACTION ", ",")
        || is_innodb_thread_line(line)
        || [
            "Trx read view ",
            "Trx #rec lock waits ",
            "RECORD LOCKS ",
            "TABLE LOCK ",
            "Record lock, ",
            "LOCK WAIT ",
            "mysql tables in use ",
            "Foreign key constraint fails ",
            "Trying to ",
            "DATA TUPLE: ",
            "But the parent ",
            "But in parent ",
            "END OF INNODB MONITOR OUTPUT",
        ]
        .iter()
        .any(|prefix| line.starts_with(prefix))
        || {
            let digits = line.chars().take_while(char::is_ascii_digit).count();
            digits > 0 && line[digits..].starts_with(" lock struct(s)")
        }
}

/// `normalizeInnodbStatusStatements`: SHOW ENGINE INNODB STATUS prints each transaction's
/// statement verbatim - newlines, literals and all - on the lines after its "MySQL thread id
/// ..." line, so each statement is normalized here as ONE statement: from the line after the
/// thread line up to the next line the monitor writes itself. A monitor line this list does not
/// know is normalized with the statement - over-masking is accepted, a literal left in place is
/// not.
pub fn normalize_innodb_status_statements(status: &str) -> String {
    let lines: Vec<&str> = status.split('\n').collect();
    let mut out: Vec<String> = Vec::new();
    let mut index = 0usize;
    while index < lines.len() {
        let line = lines[index];
        out.push(line.to_string());
        index += 1;
        if !is_innodb_thread_line(line) {
            continue;
        }
        let mut statement: Vec<&str> = Vec::new();
        while index < lines.len() && !is_innodb_monitor_line(lines[index]) {
            statement.push(lines[index]);
            index += 1;
        }
        if !statement.is_empty() {
            out.push(normalize_query_text(&Val::Str(statement.join("\n"))));
        }
    }
    out.join("\n")
}

async fn run_replication(
    connection: &mut dyn SqlConnection,
    server: &MySqlServer,
) -> Result<DiagnosticOutcome, DbError> {
    let identity = first(
        &connection
            .query(
                if server.is_mariadb {
                    MARIADB_REPLICATION_IDENTITY
                } else {
                    MYSQL_REPLICATION_IDENTITY
                },
                &[],
            )
            .await?,
    );
    // SHOW REPLICA STATUS arrived in MySQL 8.0.22; SHOW BINARY LOG STATUS in 8.2.
    let replica = connection
        .query(
            if !server.is_mariadb && at_least(server, 8, 0, 22) {
                REPLICA_STATUS
            } else {
                SLAVE_STATUS
            },
            &[],
        )
        .await?;
    let binlog = connection
        .query(
            if !server.is_mariadb && at_least(server, 8, 2, 0) {
                BINARY_LOG_STATUS
            } else {
                MASTER_STATUS
            },
            &[],
        )
        .await?;
    let replicas = connection.query(&connected_replicas_sql(), &[]).await?;
    let replica_columns = non_empty_columns(&replica);
    Ok(DiagnosticOutcome::Ok(vec![
        fields(fields_of(&identity)),
        records(
            "This server as a replica",
            replica_columns,
            replica,
            Some("This server is not a replica (replica status is empty)."),
        ),
        titled_fields(
            "Binary log",
            match binlog.first() {
                Some(row) => fields_of(row),
                None => vec![field("binary_log", "off (no binary log is written)")],
            },
        ),
        titled_table(
            "Replicas reading this server's binary log",
            session_columns()
                .into_iter()
                .filter(|column| column.key != "query")
                .collect(),
            replicas,
            Some("No replica is connected."),
        ),
    ]))
}

fn is_credential(name: &Val) -> bool {
    match name {
        Val::Str(name) => is_database_credential_setting_name(name),
        _ => false,
    }
}

async fn run_settings(
    connection: &mut dyn SqlConnection,
    name: Option<String>,
) -> Result<DiagnosticOutcome, DbError> {
    let rows = match &name {
        None => connection.query(ALL_SETTINGS, &[]).await?,
        Some(name) => {
            connection
                .query(SETTING_BY_NAME, &[text(Some(name.clone()))])
                .await?
        }
    };
    let total = rows.len();
    let shown: Vec<Obj> = rows
        .into_iter()
        .filter(|row| !is_credential(&row.at("Variable_name")))
        .collect();
    if let Some(name) = name {
        let Some(row) = shown.first() else {
            return Ok(failed(format!(
                "This server has no global variable named \"{name}\" (db settings with no name prints every one)."
            )));
        };
        return Ok(DiagnosticOutcome::Ok(vec![fields(vec![
            field("name", row.at("Variable_name")),
            field("value", row.at("Value")),
        ])]));
    }
    let hidden = total - shown.len();
    Ok(DiagnosticOutcome::Ok(vec![
        table(
            vec![col_as("Variable_name", "name"), col_as("Value", "value")],
            shown,
            None,
        ),
        note(format!("{hidden} credential variable(s) are not shown.")),
    ]))
}

async fn run_slow_log(
    connection: &mut dyn SqlConnection,
    limit: u64,
) -> Result<DiagnosticOutcome, DbError> {
    let row = first(&connection.query(SLOW_LOG_SETTINGS, &[]).await?);
    let log_output = match row.at("log_output") {
        Val::Null => String::new(),
        other => other.js_string(),
    };
    let header = fields(vec![
        field("slow_query_log", row.at("slow_query_log")),
        field("log_output", row.at("log_output")),
        field("long_query_time", row.at("long_query_time")),
    ]);
    if !log_output.to_ascii_lowercase().contains("table") {
        return Ok(DiagnosticOutcome::Ok(vec![
            header,
            note(format!(
                "The slow query log is written to {}, not to a table, so db slowlog cannot read it. It reads mysql.slow_log when the server's log_output setting includes TABLE.",
                if log_output.is_empty() { "a file" } else { &log_output }
            )),
        ]));
    }
    let rows = connection.query(SLOW_LOG, &[int(limit + 1)]).await?;
    let (rows, more) = limit_rows(
        rows,
        limit,
        &format!("Raise --limit (at most {DATABASE_MAX_ROW_LIMIT})."),
    );
    Ok(DiagnosticOutcome::Ok(with_note(
        vec![
            header,
            titled_table(
                "Most recent slow statements (mysql.slow_log)",
                vec![
                    col("start_time"),
                    col("user_host"),
                    col("query_time"),
                    col("lock_time"),
                    col("rows_sent"),
                    col("rows_examined"),
                    col_as("database_name", "db"),
                    query_col("query"),
                ],
                rows,
                Some("The slow query log is empty."),
            ),
        ],
        more,
    )))
}

// ---- Writes -----------------------------------------------------------------------------------

async fn run_write(
    connection: &mut dyn SqlConnection,
    run: &DiagnosticRun<'_>,
) -> Result<DiagnosticOutcome, DbError> {
    let operation = run.command.operation.name;
    let is_cancel = operation == "cancel-query";
    let Some(id) = session_id_of(run.command) else {
        return Ok(refused_by_agent(format!(
            "\"{}\" is not a MySQL connection id.",
            argument_text(run.command)
        )));
    };
    let own = to_number_of(first(&connection.query(OWN_CONNECTION_ID, &[]).await?).get("id"));
    if own == Some(id as f64) {
        return Ok(refused_by_agent(format!(
            "connection {id} is the agent's own (session:{id}); it never kills itself."
        )));
    }
    let Some(target) = connection
        .query(&session_by_id_sql(), &[int(id)])
        .await?
        .into_iter()
        .next()
    else {
        return Ok(not_run(format!(
            "There is no connection {id} in the processlist (it may have ended already, or this login lacks the PROCESS privilege to see it). Run db sessions to see the current ones; nothing was changed."
        )));
    };
    let text_of = |value: Val| match value {
        Val::Null => String::new(),
        other => other.js_string(),
    };
    let user = text_of(target.at("user_name"));
    let command = text_of(target.at("command"));
    if SYSTEM_USERS.contains(&user.as_str()) || SYSTEM_COMMANDS.contains(&command.as_str()) {
        return Ok(refused_by_agent(format!(
            "connection {id} is a server thread ({}, {command}), not a client session: db {operation} never kills replication, event-scheduler or other server threads.",
            if user.is_empty() { "no user" } else { &user }
        )));
    }
    if is_cancel && command == "Sleep" {
        return Ok(not_run(format!(
            "Connection {id} is idle (Sleep): there is no running statement to cancel, so nothing was changed. An idle transaction ends only with its connection: db terminate-session {id}."
        )));
    }
    let target_section = titled_fields(
        "The connection, before",
        vec![
            field("id", target.at("id")),
            field("user", target.at("user_name")),
            field("host", target.at("host")),
            field("db", target.at("database_name")),
            field("command", target.at("command")),
            field("time_s", target.at("seconds")),
            field("state", target.at("state")),
            query_field("query", target.at("query")),
        ],
    );
    if let Err(err) = connection
        .query(
            if is_cancel {
                KILL_QUERY
            } else {
                KILL_CONNECTION
            },
            &[int(id)],
        )
        .await
    {
        // 1094: the connection ended between the lookup and the KILL.
        if err.errno == Some(1094) || err.code.as_deref() == Some("ER_NO_SUCH_THREAD") {
            return Ok(failed_with(
                format!(
                    "Connection {id} ended before the KILL reached it; nothing else was changed."
                ),
                vec![target_section],
            ));
        }
        return Err(err);
    }
    (run.sleep)(run.settle_ms).await;
    let now = connection
        .query(&session_by_id_sql(), &[int(id)])
        .await?
        .into_iter()
        .next();
    let after = match now {
        None => format!("Connection {id} is gone."),
        Some(now) if text_of(now.at("command")) == "Killed" => {
            format!("Connection {id} is marked Killed; the server ends it at its next check.")
        }
        Some(now) => {
            let command = match now.at("command") {
                Val::Null => "unknown".to_string(),
                other => other.js_string(),
            };
            let state = now.at("state");
            format!(
                "Connection {id} is now {command}{}.",
                if state.is_truthy() {
                    format!(" ({})", state.js_string())
                } else {
                    String::new()
                }
            )
        }
    };
    Ok(DiagnosticOutcome::Ok(vec![
        note(if is_cancel {
            format!("Cancelled the running statement of connection {id} (KILL QUERY). The connection stays open.")
        } else {
            format!("Terminated connection {id} (KILL CONNECTION): its open transaction is rolled back and its client must reconnect.")
        }),
        target_section,
        note(after),
    ]))
}

/// `runMySqlDiagnostic`: the server read, the session limited (read-only for reads), then the
/// operation.
pub async fn run_mysql_diagnostic(
    connection: &mut dyn SqlConnection,
    run: &DiagnosticRun<'_>,
) -> Result<DiagnosticOutcome, DbError> {
    let server = read_server(connection).await?;
    let operation = run.command.operation.name;
    let is_write = operation == "cancel-query" || operation == "terminate-session";
    prepare_session(connection, &server, run, !is_write).await?;
    if is_write {
        run_write(connection, run).await
    } else {
        run_read(connection, &server, run).await
    }
}

/// `probeMySql`: the server's flavour, version and whether it is read-only.
pub async fn probe_mysql(connection: &mut dyn SqlConnection) -> Result<EngineProbe, DbError> {
    let row = first(&connection.query(PROBE, &[]).await?);
    let server = parse_mysql_server(&row.at("version"), &row.at("version_comment"));
    Ok(EngineProbe {
        tool_version: Some(if server.version.is_empty() {
            "MySQL".to_string()
        } else {
            describe_mysql_server(&server)
        }),
        details: vec![
            (
                "serverVersion".to_string(),
                if server.version.is_empty() {
                    Val::Null
                } else {
                    Val::Str(server.version.clone())
                },
            ),
            ("mariaDb".to_string(), Val::Bool(server.is_mariadb)),
            (
                "readOnly".to_string(),
                Val::Bool(to_number_of(row.get("read_only")) == Some(1.0)),
            ),
        ],
    })
}

/// `describeMySqlError`: errno / code -> what an operator should change.
pub fn describe_mysql_error(
    err: &DbError,
    username: &str,
    credential_source: &str,
) -> Option<String> {
    let message = &err.message;
    if let Some(errno) = err.errno {
        let described = match errno {
            1045 => Some(format!("The server refused the login \"{username}\" ({message}). Check {credential_source}, and that the user may connect from the agent's address ('user'@'%').")),
            1044 => Some(format!("The login \"{username}\" may not use that database ({message}).")),
            1227 => Some(format!("The login \"{username}\" lacks a privilege this needs ({message}). Grant PROCESS and REPLICATION CLIENT for reads (SLAVE MONITOR on MariaDB 10.5.9+), and CONNECTION_ADMIN (MySQL 8) or CONNECTION ADMIN (MariaDB) to cancel queries or end sessions.")),
            1142 | 1143 => Some(format!("The login \"{username}\" may not read that table ({message}). Grant SELECT on performance_schema.* (and on mysql.slow_log for db slowlog).")),
            1095 => Some(format!("The login \"{username}\" may not kill other users' connections ({message}). Grant it CONNECTION_ADMIN (MySQL 8), CONNECTION ADMIN (MariaDB 10.5+) or SUPER.")),
            1094 => Some(format!("That connection no longer exists ({message}).")),
            3024 | 1969 => Some(format!("The server stopped the statement: it ran longer than the command's time budget ({message}).")),
            1205 => Some(format!("The statement waited too long for a lock and was stopped ({message}).")),
            1040 => Some(format!("The server has no free connection slot ({message}): max_connections is reached, which is itself worth investigating.")),
            1129 => Some(format!("The server blocked the agent's host after too many connection errors ({message}). Run FLUSH HOSTS (or mysqladmin flush-hosts) on the server.")),
            3159 => Some(format!("The server requires TLS ({message}). Set DATABASE_TLS_INSECURE=false.")),
            1146 | 1054 | 1064 => Some(format!("This server version lacks something the diagnostic reads ({message}). The Database AI agent supports MySQL 5.7+, MariaDB 10.3+ and Percona Server.")),
            _ => None,
        };
        if described.is_some() {
            return described;
        }
    }
    if err.code.as_deref() == Some("HANDSHAKE_NO_SSL_SUPPORT") {
        return Some(format!(
            "The server does not support TLS ({message}). Set DATABASE_TLS_INSECURE=true."
        ));
    }
    None
}
