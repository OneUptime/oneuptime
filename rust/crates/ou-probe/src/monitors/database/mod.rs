//! The Database monitor (`DatabaseMonitor.ts`, and the Database arm of `Monitor.ts`).
//!
//! It follows one rule: a database that answers is online. Only the probe query, one
//! trivial statement, can take the monitor offline. Every catalog query after it runs on
//! its own, and one that fails makes its group unavailable, with why and the grant that
//! fixes it, instead of an outage: a monitoring login without a grant reports fewer
//! metrics, never a database that is down.

mod catalog;
mod history;

pub(crate) use history::CounterHistory;

use crate::monitors::database::catalog::{
    health_queries, metric, probe_query, HealthQuery, MetricGroup,
};
use crate::monitors::database::history::{counter_key, ratio_counters, Counters};
use crate::monitors::online_check::OnlineCheck;
use crate::monitors::sql::mssql::{self, MsSqlSession};
use crate::monitors::sql::mysql::{self, MySqlSession};
use crate::monitors::sql::postgres::{self, PgSession};
use crate::monitors::sql::{
    is_js_space, is_timeout_message, js_string_to_number, js_template_string, DbError, JsRow,
    SqlConnectionConfig, SqlDatabaseType,
};
use crate::monitors::step_limits::{can_retry, RETRY_PAUSE};
use crate::unreadable;
use crate::wire::{
    DatabaseMetricGroupStatus, DatabaseMetricGroupUnavailableReason as Reason,
    DatabaseMonitorResponse, ProbeAttempt,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

/// A check's statement timeout when its step sets none
/// (`DEFAULT_DATABASE_STATEMENT_TIMEOUT_IN_MS`).
const DEFAULT_STATEMENT_TIMEOUT_MS: f64 = 10_000.0;

/// The name the PostgreSQL session gives itself (`application_name`).
const APPLICATION_NAME: &str = "OneUptimeProbe-DatabaseMonitor";

/// Why a PostgreSQL group reading other sessions' rows is skipped for a role that cannot.
const NO_STATS_ACCESS: &str = "The monitoring role cannot read other sessions' statistics. \
    PostgreSQL does not report this as an error - it silently returns only this connection's \
    own rows - so these metrics are skipped rather than recorded as wrong values.";

/// SQL Server error numbers that mean the login lacks a grant: 229, 230, 262, 297, 300 and
/// 916 (a DMV read without VIEW SERVER STATE raises 300 then 297).
const SQL_SERVER_PERMISSION_ERRORS: [i64; 6] = [229, 230, 262, 297, 300, 916];
/// SQL Server error numbers that mean the engine does not have it: an unrecognized option
/// (195), an invalid column (207) or object (208), or a reference Azure SQL Database does
/// not support (40515).
const SQL_SERVER_NOT_SUPPORTED_ERRORS: [i64; 4] = [195, 207, 208, 40515];
/// MySQL's errors that mean a missing grant, by number (mysql2 named them
/// `ER_DBACCESS_DENIED_ERROR`, `ER_TABLEACCESS_DENIED_ERROR`,
/// `ER_COLUMNACCESS_DENIED_ERROR`, `ER_SPECIFIC_ACCESS_DENIED_ERROR` and
/// `ER_PROCACCESS_DENIED_ERROR`).
const MYSQL_PERMISSION_ERRORS: [i64; 5] = [1044, 1142, 1143, 1227, 1370];
/// MySQL's errors that mean the server does not have it (`ER_NO_SUCH_TABLE`,
/// `ER_BAD_FIELD_ERROR`, `ER_UNKNOWN_TABLE`, and `ER_PARSE_ERROR`: servers before 8.0.22
/// spell SHOW REPLICA STATUS as SHOW SLAVE STATUS).
const MYSQL_NOT_SUPPORTED_ERRORS: [i64; 4] = [1146, 1054, 1109, 1064];
/// `ER_QUERY_TIMEOUT`: maximum statement execution time exceeded.
const MYSQL_QUERY_TIMEOUT: i64 = 3024;
/// PostgreSQL's SQLSTATE for a statement its `statement_timeout` cancelled.
const POSTGRES_QUERY_CANCELED: &str = "57014";
/// PostgreSQL's SQLSTATE for a missing grant.
const POSTGRES_INSUFFICIENT_PRIVILEGE: &str = "42501";
/// PostgreSQL's SQLSTATEs for what the server does not have: an undefined table, column,
/// function or object, or a syntax error.
const POSTGRES_NOT_SUPPORTED: [&str; 5] = ["42P01", "42703", "42883", "42704", "42601"];

/// What failed queries' messages say when the text is all there is to go by.
const PERMISSION_PHRASES: [&str; 8] = [
    "permission denied",
    "access denied",
    "must be superuser",
    "insufficient privilege",
    "permission was denied",
    "does not have permission",
    "command denied",
    "is not allowed to",
];
const NOT_SUPPORTED_PHRASES: [&str; 7] = [
    "does not exist",
    "doesn't exist",
    "unknown column",
    "unknown table",
    "invalid object name",
    "invalid column name",
    "syntax error",
];

/// `SqlServerEngineEdition`: the editions told apart, and their names.
const AZURE_SQL_DATABASE: f64 = 5.0;
const SQL_SERVER_PLATFORMS: [(f64, &str); 3] = [
    (AZURE_SQL_DATABASE, "Azure SQL Database"),
    (8.0, "Azure SQL Managed Instance"),
    (9.0, "Azure SQL Edge"),
];

/// A Database step's `databaseMonitor`, as `MonitorStepDatabaseMonitorUtil.fromJSON` read
/// it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DatabaseMonitorConfig {
    pub(crate) connection: SqlConnectionConfig,
    /// `sanitizeMetricGroups`: the groups the step names, in their order, or all of them
    /// when it names none.
    pub(crate) enabled_metric_groups: Vec<MetricGroup>,
}

impl DatabaseMonitorConfig {
    /// Reads a step's `databaseMonitor`.
    pub(crate) fn from_json(config: &Value) -> Self {
        let named = match config.get("enabledMetricGroups") {
            Some(Value::Array(groups)) => MetricGroup::ALL
                .into_iter()
                .filter(|group| {
                    groups
                        .iter()
                        .any(|name| name.as_str() == Some(group.name()))
                })
                .collect(),
            _ => Vec::new(),
        };
        Self {
            connection: SqlConnectionConfig::from_json(config, DEFAULT_STATEMENT_TIMEOUT_MS),
            enabled_metric_groups: if named.is_empty() {
                MetricGroup::ALL.to_vec()
            } else {
                named
            },
        }
    }
}

/// Runs the check (`DatabaseMonitor.execute`): `retries` more attempts a second apart after
/// one that could not reach the database, and when the last fails too, nothing reported
/// (`None`) if `online_check` says the probe itself is offline. `history` keeps each
/// monitor's counters for the next check's ratios.
pub(crate) async fn execute_database_monitor(
    config: &DatabaseMonitorConfig,
    retries: u32,
    online_check: &OnlineCheck,
    history: &CounterHistory,
    monitor_id: &str,
) -> Option<DatabaseMonitorResponse> {
    let connection = &config.connection;
    let engine = match connection.runnable_engine() {
        Ok(engine) => engine,
        Err(reason) => return Some(offline_response(reason, 0.0)),
    };
    let mut attempts = Vec::new();
    loop {
        let attempted_at = Utc::now();
        let started = Instant::now();
        let mut session = None;
        let outcome = collect(config, engine, history, monitor_id, started, &mut session).await;
        let failed_after_ms = elapsed_ms(started);
        if let Some(session) = session {
            unreadable::part(session.close()).await;
        }
        let error = match outcome {
            Ok(collection) => {
                attempts.push(ProbeAttempt {
                    attempt_number: attempts.len() as u32 + 1,
                    attempted_at,
                    response_received_at: collection.response_received_at,
                    response_time_in_ms: Some(collection.response_time_in_ms),
                    response_code: None,
                    is_online: true,
                    failure_cause: None,
                });
                return Some(collection.into_response(attempts));
            }
            Err(error) => connection.sanitize(&error),
        };
        let message = format!(
            "Database monitor error: {monitor_id} {}:{} - {error}",
            connection.host,
            connection.port_text()
        );
        tracing::debug!("{message}");
        attempts.push(ProbeAttempt {
            attempt_number: attempts.len() as u32 + 1,
            attempted_at,
            response_received_at: Utc::now(),
            response_time_in_ms: Some(failed_after_ms),
            response_code: None,
            is_online: false,
            failure_cause: Some(error.clone()),
        });
        if can_retry(attempts.len() as u32, retries) {
            tokio::time::sleep(RETRY_PAUSE).await;
            continue;
        }
        // A probe that cannot reach anything reports nothing, rather than every database
        // it monitors as down.
        if !online_check.can_probe_website_monitors().await {
            let message = format!(
                "DatabaseMonitor - Probe is not online. Cannot reach {monitor_id} {} - ERROR: \
                 {error}",
                connection.host
            );
            tracing::error!("{message}");
            return None;
        }
        let mut response = offline_response(error.clone(), failed_after_ms);
        response.is_timeout = Some(is_timeout_message(&error));
        response.total_attempts = Some(attempts.len() as u32);
        response.probe_attempts = Some(attempts);
        return Some(response);
    }
}

/// What an attempt that reached the database collected.
#[derive(Debug)]
struct Collection {
    /// The time to connect and run the probe query.
    response_time_in_ms: f64,
    response_received_at: DateTime<Utc>,
    metrics: BTreeMap<String, f64>,
    collected_groups: Vec<String>,
    unavailable_groups: Vec<DatabaseMetricGroupStatus>,
    engine_version: Option<String>,
    engine_platform: Option<String>,
}

impl Collection {
    fn into_response(self, attempts: Vec<ProbeAttempt>) -> DatabaseMonitorResponse {
        DatabaseMonitorResponse {
            is_online: true,
            response_time_in_ms: self.response_time_in_ms,
            failure_cause: String::new(),
            metrics: self.metrics,
            collected_groups: self.collected_groups,
            unavailable_groups: self.unavailable_groups,
            engine_version: self.engine_version,
            engine_platform: self.engine_platform,
            connection_error: None,
            is_timeout: None,
            total_attempts: Some(attempts.len() as u32),
            probe_attempts: Some(attempts),
        }
    }
}

/// What the probe query said of the server, which decides the queries that run.
#[derive(Debug, Clone, Copy)]
struct ServerFacts {
    /// PostgreSQL's `server_version_num`.
    server_version_num: Option<f64>,
    /// PostgreSQL: whether the server is a standby.
    is_in_recovery: bool,
    /// SQL Server's `SERVERPROPERTY('EngineEdition')`.
    engine_edition: Option<f64>,
}

/// Runs `sql` in `session`, opened when none can run it, and reads its rows. A session whose
/// driver failed on an answer is gone: what it read next would answer another query. A server
/// that `refused` to open one is not asked again.
async fn run_query(
    connection: &SqlConnectionConfig,
    engine: SqlDatabaseType,
    session: &mut Option<HealthSession>,
    refused: &mut Option<DbError>,
    sql: &str,
) -> Result<Vec<JsRow>, DbError> {
    let query = async {
        if let Some(error) = refused {
            return Err(error.clone());
        }
        let usable = match session.take() {
            Some(open) => open.ready().await,
            None => None,
        };
        let mut open = match usable {
            Some(open) => open,
            None => HealthSession::open(connection, engine)
                .await
                .inspect_err(|error| *refused = Some(error.clone()))?,
        };
        let rows = open.run_query(sql).await;
        *session = Some(open);
        rows
    };
    unreadable::attempt("The database server", query).await
}

/// One attempt (`execute`'s `try`): opens the session into `session`, for the caller to
/// close, runs the probe query and then the enabled groups' queries.
async fn collect(
    config: &DatabaseMonitorConfig,
    engine: SqlDatabaseType,
    history: &CounterHistory,
    monitor_id: &str,
    started: Instant,
    session: &mut Option<HealthSession>,
) -> Result<Collection, DbError> {
    let connection = &config.connection;
    let mut refused = None;
    let probe = probe_query(engine);
    let probe_rows = run_query(connection, engine, session, &mut refused, probe).await?;
    let response_time_in_ms = elapsed_ms(started);
    let response_received_at = Utc::now();
    let probe_row = probe_rows.into_iter().next().unwrap_or_default();
    let is_sql_server = engine == SqlDatabaseType::MicrosoftSqlServer;
    let server = ServerFacts {
        server_version_num: read_number(&probe_row, "server_version_num"),
        is_in_recovery: read_boolean(&probe_row, "is_in_recovery"),
        engine_edition: read_number(&probe_row, "engine_edition").filter(|_| is_sql_server),
    };
    // Only PostgreSQL silently shows a role without pg_monitor its own session alone.
    let has_stats_access =
        engine != SqlDatabaseType::PostgreSql || read_boolean(&probe_row, "has_stats_access");
    let mut collection = Collection {
        response_time_in_ms,
        response_received_at,
        metrics: BTreeMap::new(),
        collected_groups: Vec::new(),
        unavailable_groups: Vec::new(),
        engine_version: read_string(&probe_row, "engine_version"),
        engine_platform: is_sql_server.then(|| platform_name(server.engine_edition).to_string()),
    };
    let mut raw_columns = HashMap::new();
    for query in health_queries(engine) {
        if !config.enabled_metric_groups.contains(&query.group) {
            continue;
        }
        if query.requires_postgres_stats_access && !has_stats_access {
            record_unavailable(
                &mut collection.unavailable_groups,
                query.group,
                NO_STATS_ACCESS.to_string(),
                query.remediation,
                Reason::MissingPermission,
            );
            continue;
        }
        if !should_run_query(query, server) {
            continue;
        }
        match run_query(connection, engine, session, &mut refused, query.sql).await {
            Ok(rows) => {
                // No rows is an answer too: SHOW REPLICA STATUS on a server that is no
                // replica. The group is collected and contributes nothing.
                let row = rows.into_iter().next().unwrap_or_default();
                apply_column_mappings(&row, query, &mut collection.metrics);
                collect_raw_columns(&row, &mut raw_columns);
                let group = query.group.name().to_string();
                if !collection.collected_groups.contains(&group) {
                    collection.collected_groups.push(group);
                }
            }
            Err(error) => {
                let message = connection.sanitize(&DbError::new(describe_query_error(&error)));
                let log = format!(
                    "Database monitor {monitor_id}: query {} failed - {message}",
                    query.id
                );
                tracing::debug!("{log}");
                let reason = classify_query_error(engine, &error, &message);
                record_unavailable(
                    &mut collection.unavailable_groups,
                    query.group,
                    message,
                    resolve_remediation(query, server.engine_edition),
                    reason,
                );
            }
        }
    }
    let previous = swap_ratio_counters(history, monitor_id, connection, &raw_columns);
    apply_derived_metrics(
        engine,
        &raw_columns,
        previous.as_ref(),
        &mut collection.metrics,
    );
    // A group may be collected and unavailable both; the count is what alerts.
    collection.metrics.insert(
        metric::DATABASE_METRIC_GROUPS_FAILED.to_string(),
        collection.unavailable_groups.len() as f64,
    );
    Ok(collection)
}

const READ_ONLY_TRANSACTION: &str = "START TRANSACTION READ ONLY";

/// How long a connection has to start another transaction. One that is still at a statement whose
/// time is over would keep the other groups waiting.
const RESTART_TIME: Duration = Duration::from_secs(2);

/// One connection, open for the whole check (`DatabaseHealthSession`).
enum HealthSession {
    Postgres {
        session: PgSession,
        /// Whether a statement failed: PostgreSQL takes no other in the same transaction.
        has_failed: bool,
    },
    /// MySQL's, and how long it waits for a statement: its timeout and two seconds more, as
    /// node-postgres waits for PostgreSQL's. mysql2 waited as long as the server took, so a
    /// server that never answered held the check until the probe's deadline.
    MySql(MySqlSession, Duration),
    /// Boxed: tiberius's client is large.
    MsSql(Box<MsSqlSession>),
}

impl HealthSession {
    /// Opens a session as `openSession` did: PostgreSQL's in a read-only transaction,
    /// MySQL's read-only and with the statement timeout where the server takes them.
    async fn open(config: &SqlConnectionConfig, engine: SqlDatabaseType) -> Result<Self, DbError> {
        match engine {
            SqlDatabaseType::PostgreSql => {
                let mut session = postgres::connect(config, APPLICATION_NAME, false).await?;
                match session.execute(READ_ONLY_TRANSACTION).await {
                    Ok(()) => Ok(Self::Postgres {
                        session,
                        has_failed: false,
                    }),
                    Err(error) => {
                        session.close().await;
                        Err(error)
                    }
                }
            }
            SqlDatabaseType::MySql => {
                let mut session = mysql::connect(config).await?;
                let time_limit = config.hard_statement_timeout();
                let set_up = async {
                    session
                        .execute("SET SESSION TRANSACTION READ ONLY", time_limit)
                        .await?;
                    session
                        .execute(
                            &format!(
                                "SET SESSION MAX_EXECUTION_TIME = {}",
                                config.statement_timeout_whole_ms()
                            ),
                            time_limit,
                        )
                        .await
                };
                // Best effort: MariaDB names the timeout otherwise, and every query is a
                // SELECT regardless.
                if let Err(error) = set_up.await {
                    let message = format!(
                        "Database monitor MySQL session setup failed: {}",
                        error.message
                    );
                    tracing::debug!("{message}");
                }
                Ok(Self::MySql(session, time_limit))
            }
            SqlDatabaseType::MicrosoftSqlServer => {
                Ok(Self::MsSql(Box::new(mssql::connect(config).await?)))
            }
        }
    }

    /// The session, able to run a statement: when the last one failed, in another read-only
    /// transaction. Nothing when the connection does not take one.
    async fn ready(self) -> Option<Self> {
        let Self::Postgres {
            mut session,
            has_failed: true,
        } = self
        else {
            return Some(self);
        };
        let restart = async {
            session.execute("ROLLBACK").await?;
            session.execute(READ_ONLY_TRANSACTION).await
        };
        let restarted = tokio::time::timeout(RESTART_TIME, restart).await;
        let why = match restarted {
            Ok(Ok(())) => {
                return Some(Self::Postgres {
                    session,
                    has_failed: false,
                });
            }
            Ok(Err(error)) => error.message,
            Err(_) => "no answer in time".to_string(),
        };
        tracing::debug!("Database monitor has to connect again after a failed query: {why}");
        session.close().await;
        None
    }

    /// Runs a statement and reads its rows (the first result set's, on SQL Server).
    async fn run_query(&mut self, sql: &str) -> Result<Vec<JsRow>, DbError> {
        match self {
            Self::Postgres {
                session,
                has_failed,
            } => {
                let rows = session.fetch(sql).await;
                *has_failed = rows.is_err();
                rows
            }
            Self::MySql(session, time_limit) => session.fetch(sql, usize::MAX, *time_limit).await,
            Self::MsSql(session) => session.fetch(sql).await,
        }
    }

    /// Ends the session, PostgreSQL's transaction rolled back first.
    async fn close(self) {
        match self {
            Self::Postgres { mut session, .. } => {
                if let Err(error) = session.execute("ROLLBACK").await {
                    let message = format!("Database monitor rollback failed: {}", error.message);
                    tracing::debug!("{message}");
                }
                session.close().await;
            }
            Self::MySql(session, _) => session.close().await,
            Self::MsSql(session) => session.close().await,
        }
    }
}

/// `buildOfflineResponse`.
fn offline_response(failure_cause: String, response_time_in_ms: f64) -> DatabaseMonitorResponse {
    DatabaseMonitorResponse {
        is_online: false,
        response_time_in_ms,
        connection_error: Some(failure_cause.clone()),
        failure_cause,
        metrics: BTreeMap::new(),
        collected_groups: Vec::new(),
        unavailable_groups: Vec::new(),
        engine_version: None,
        engine_platform: None,
        is_timeout: None,
        probe_attempts: None,
        total_attempts: None,
    }
}

/// Milliseconds since `started`, rounded up (`elapsedMs`).
fn elapsed_ms(started: Instant) -> f64 {
    (started.elapsed().as_secs_f64() * 1000.0).ceil()
}

/// `describeQueryError`: what SQL Server said before the driver's message, then the message,
/// each trimmed and once, or "SQL error" when there is none. The permission a DMV read lacks
/// is only ever named before the last message, "The user does not have permission to perform
/// this action."
fn describe_query_error(error: &DbError) -> String {
    let mut messages: Vec<&str> = Vec::new();
    for said in error.preceding.iter().chain([error]) {
        let message = said.message.trim_matches(is_js_space);
        if !message.is_empty() && !messages.contains(&message) {
            messages.push(message);
        }
    }
    if messages.is_empty() {
        "SQL error".to_string()
    } else {
        messages.join(" ")
    }
}

/// `classifyQueryError`: a timeout by its words, then the driver's error code, then the
/// message's other words.
fn classify_query_error(engine: SqlDatabaseType, error: &DbError, message: &str) -> Reason {
    if is_timeout_message(message) {
        return Reason::Timeout;
    }
    classify_by_error_code(engine, error).unwrap_or_else(|| classify_query_failure(message))
}

/// `classifyByErrorCode`: what the engines promise, where the message is only what they
/// happen to say.
fn classify_by_error_code(engine: SqlDatabaseType, error: &DbError) -> Option<Reason> {
    match engine {
        SqlDatabaseType::MicrosoftSqlServer => {
            if error.code.as_deref() == Some("ETIMEOUT") {
                return Some(Reason::Timeout);
            }
            // Every number SQL Server gave counts: the one that says "permission" comes
            // before the last for a DMV read (300 or 262, then 297).
            let numbers: Vec<i64> = error
                .preceding
                .iter()
                .chain([error])
                .filter_map(|said| said.number)
                .collect();
            if numbers
                .iter()
                .any(|number| SQL_SERVER_PERMISSION_ERRORS.contains(number))
            {
                Some(Reason::MissingPermission)
            } else {
                numbers
                    .iter()
                    .any(|number| SQL_SERVER_NOT_SUPPORTED_ERRORS.contains(number))
                    .then_some(Reason::NotSupportedByEngine)
            }
        }
        SqlDatabaseType::MySql => {
            let number = error.number?;
            if number == MYSQL_QUERY_TIMEOUT {
                Some(Reason::Timeout)
            } else if MYSQL_PERMISSION_ERRORS.contains(&number) {
                Some(Reason::MissingPermission)
            } else {
                MYSQL_NOT_SUPPORTED_ERRORS
                    .contains(&number)
                    .then_some(Reason::NotSupportedByEngine)
            }
        }
        SqlDatabaseType::PostgreSql => {
            let code = error.code.as_deref()?;
            if code == POSTGRES_QUERY_CANCELED {
                Some(Reason::Timeout)
            } else if code == POSTGRES_INSUFFICIENT_PRIVILEGE {
                Some(Reason::MissingPermission)
            } else {
                POSTGRES_NOT_SUPPORTED
                    .contains(&code)
                    .then_some(Reason::NotSupportedByEngine)
            }
        }
    }
}

/// `classifyQueryFailure`, for an error without a code the probe knows: a missing grant or
/// something the engine does not have, by the message's words, else an error.
fn classify_query_failure(message: &str) -> Reason {
    let lower = message.to_lowercase();
    if PERMISSION_PHRASES
        .iter()
        .any(|phrase| lower.contains(phrase))
    {
        Reason::MissingPermission
    } else if NOT_SUPPORTED_PHRASES
        .iter()
        .any(|phrase| lower.contains(phrase))
    {
        Reason::NotSupportedByEngine
    } else {
        Reason::Error
    }
}

/// `recordUnavailableGroup`: one entry per group, the first failure's, with the grant only
/// when a grant is what is missing.
fn record_unavailable(
    unavailable_groups: &mut Vec<DatabaseMetricGroupStatus>,
    group: MetricGroup,
    message: String,
    remediation: Option<&str>,
    reason: Reason,
) {
    if unavailable_groups
        .iter()
        .any(|status| status.group == group.name())
    {
        return;
    }
    unavailable_groups.push(DatabaseMetricGroupStatus {
        group: group.name().to_string(),
        reason,
        message,
        remediation: remediation
            .filter(|_| reason == Reason::MissingPermission)
            .map(ToString::to_string),
    });
}

/// `resolveRemediation`: on an Azure SQL Database, where VIEW SERVER STATE does not exist,
/// the grant that does.
fn resolve_remediation(query: &HealthQuery, engine_edition: Option<f64>) -> Option<&'static str> {
    match query.remediation_on_azure_sql_database {
        Some(azure) if engine_edition == Some(AZURE_SQL_DATABASE) => Some(azure),
        _ => query.remediation,
    }
}

/// `SqlServerPlatformUtil.getPlatformName`.
fn platform_name(engine_edition: Option<f64>) -> &'static str {
    SQL_SERVER_PLATFORMS
        .into_iter()
        .find(|(edition, _)| engine_edition == Some(*edition))
        .map_or("SQL Server", |(_, name)| name)
}

/// `shouldRunQuery`: the query's gates against what the probe query said. An unknown
/// server version runs the query: a gate avoids a known incompatibility, and a failure
/// tells the operator more than collecting nothing.
fn should_run_query(query: &HealthQuery, server: ServerFacts) -> bool {
    if query
        .run_only_when_in_recovery
        .is_some_and(|wanted| wanted != server.is_in_recovery)
    {
        return false;
    }
    if server
        .engine_edition
        .is_some_and(|edition| query.skip_on_sql_server_engine_editions.contains(&edition))
    {
        return false;
    }
    let Some(version) = server.server_version_num else {
        return true;
    };
    !(query
        .min_server_version_num
        .is_some_and(|min| version < min)
        || query
            .max_server_version_num
            .is_some_and(|max| version > max))
}

/// `applyColumnMappings`: each mapped column that holds a number, as its metric. Absent
/// stays absent: no replica is not a replica without lag.
fn apply_column_mappings(row: &JsRow, query: &HealthQuery, metrics: &mut BTreeMap<String, f64>) {
    for mapping in query.column_mappings {
        if let Some(value) = read_number(row, mapping.column) {
            let value = mapping
                .multiplier
                .filter(|multiplier| *multiplier != 0.0)
                .map_or(value, |multiplier| value * multiplier);
            metrics.insert(mapping.metric.to_string(), value);
        }
    }
}

/// `collectRawColumns`: every column holding a number, by its name in lower case.
fn collect_raw_columns(row: &JsRow, raw_columns: &mut HashMap<String, f64>) {
    for column in row.keys() {
        if let Some(value) = read_number(row, column) {
            raw_columns.insert(column.to_lowercase(), value);
        }
    }
}

/// `swapRatioCounters`: keeps this check's ratio counters for the next check of the monitor
/// and database, and hands back the previous check's. Nothing is kept without a monitor, or
/// when this check read none of them (the previous reading then stays, and the next check
/// divides over both intervals).
fn swap_ratio_counters(
    history: &CounterHistory,
    monitor_id: &str,
    connection: &SqlConnectionConfig,
    raw_columns: &HashMap<String, f64>,
) -> Option<Counters> {
    let counters = ratio_counters(raw_columns);
    if monitor_id.is_empty() || counters.is_empty() {
        return None;
    }
    history.swap(counter_key(monitor_id, connection), counters)
}

/// `counterDelta`: how far a counter moved since the previous reading; nothing when either
/// reading lacks it or it went backwards (a restart, or a statistics reset).
fn counter_delta(
    column: &str,
    raw_columns: &HashMap<String, f64>,
    previous: Option<&Counters>,
) -> Option<f64> {
    let delta = raw_columns.get(column)? - previous?.get(column)?;
    (delta.is_finite() && delta >= 0.0).then_some(delta)
}

/// `applyDerivedMetrics`: the ratios the engines do not report. PostgreSQL's and MySQL's
/// cache hit ratios and PostgreSQL's rollback ratio divide what their counters moved since
/// the previous check; nothing to divide is no value, never NaN.
fn apply_derived_metrics(
    engine: SqlDatabaseType,
    raw_columns: &HashMap<String, f64>,
    previous: Option<&Counters>,
    metrics: &mut BTreeMap<String, f64>,
) {
    let delta = |column: &str| counter_delta(column, raw_columns, previous);
    let raw = |column: &str| raw_columns.get(column).copied();
    let used = metrics
        .get(metric::DATABASE_CONNECTIONS_TOTAL)
        .zip(metrics.get(metric::DATABASE_CONNECTIONS_MAX))
        .filter(|(_, max)| **max > 0.0)
        .map(|(total, max)| total / max * 100.0);
    let mut derived = vec![(metric::DATABASE_CONNECTIONS_USED_PERCENT, used)];
    match engine {
        SqlDatabaseType::PostgreSql => derived.extend([
            (
                metric::DATABASE_CACHE_HIT_PERCENT,
                delta("blks_hit")
                    .zip(delta("blks_read"))
                    .filter(|(hit, read)| hit + read > 0.0)
                    .map(|(hit, read)| hit / (hit + read) * 100.0),
            ),
            // A counter, as the engine keeps it: since the server started.
            (
                metric::DATABASE_TRANSACTIONS_TOTAL,
                raw("xact_commit")
                    .zip(raw("xact_rollback"))
                    .map(|(commit, rollback)| commit + rollback)
                    .filter(|total| *total > 0.0),
            ),
            (
                metric::DATABASE_ROLLBACK_PERCENT,
                delta("xact_commit")
                    .zip(delta("xact_rollback"))
                    .filter(|(commit, rollback)| commit + rollback > 0.0)
                    .map(|(commit, rollback)| rollback / (commit + rollback) * 100.0),
            ),
        ]),
        // The buffer pool reads the pool could not serve; held to 0-100 all the same.
        SqlDatabaseType::MySql => derived.push((
            metric::DATABASE_CACHE_HIT_PERCENT,
            delta("bp_read_requests")
                .zip(delta("bp_disk_reads"))
                .filter(|(requests, _)| *requests > 0.0)
                .map(|(requests, disk_reads)| {
                    ((1.0 - disk_reads / requests) * 100.0).clamp(0.0, 100.0)
                }),
        )),
        // SQL Server's own ratio over its recent page reads, meaningful divided by its base.
        SqlDatabaseType::MicrosoftSqlServer => derived.push((
            metric::DATABASE_CACHE_HIT_PERCENT,
            raw("buffer_cache_hit_ratio_raw")
                .zip(raw("buffer_cache_hit_ratio_base"))
                .filter(|(_, base)| *base > 0.0)
                .map(|(ratio, base)| ratio / base * 100.0),
        )),
    }
    for (name, value) in derived {
        if let Some(value) = value {
            metrics.insert(name.to_string(), value);
        }
    }
}

/// `readColumn`: the cell of `column`, else of the first column named so in another case
/// (PostgreSQL folds names to lower case, MySQL's information_schema answers in upper case,
/// and SHOW REPLICA STATUS in mixed case).
fn read_column<'a>(row: &'a JsRow, column: &str) -> Option<&'a Value> {
    row.get(column).or_else(|| {
        let wanted = column.to_lowercase();
        let name = row
            .keys()
            .into_iter()
            .find(|name| name.to_lowercase() == wanted)?;
        row.get(name)
    })
}

/// `readNumber`: a number, a string holding one (PostgreSQL's bigint and numeric, MySQL's
/// status values), or a boolean as 1 or 0.
fn read_number(row: &JsRow, column: &str) -> Option<f64> {
    match read_column(row, column)? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => {
            let text = text.trim_matches(is_js_space);
            let number = js_string_to_number(text);
            (!text.is_empty() && !number.is_nan()).then_some(number)
        }
        Value::Bool(flag) => Some(f64::from(u8::from(*flag))),
        _ => None,
    }
}

/// `readString`: the cell as JavaScript's `String` writes it.
fn read_string(row: &JsRow, column: &str) -> Option<String> {
    read_column(row, column)
        .filter(|value| !value.is_null())
        .map(|value| js_template_string(Some(value)))
}

/// `readBoolean`: `true`, a string saying so (`t`, `true`, `1`), or the number 1.
fn read_boolean(row: &JsRow, column: &str) -> bool {
    match read_column(row, column) {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => matches!(
            text.trim_matches(is_js_space).to_lowercase().as_str(),
            "t" | "true" | "1"
        ),
        Some(Value::Number(number)) => number.as_f64() == Some(1.0),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::database::catalog::metric::*;
    use crate::monitors::sql::fakes::{self, script, Answer, FakeColumn, Script};
    use crate::test_support::capture_logs;
    use serde_json::json;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// How long a test waits for a check.
    const BOUND: Duration = Duration::from_secs(20);

    /// PostgreSQL type OIDs.
    const BOOL: u32 = 16;
    const INT8: u32 = 20;
    const INT4: u32 = 23;
    const TEXT: u32 = 25;
    const FLOAT8: u32 = 701;

    /// A MySQL text column, and SQL Server's INT and NVARCHAR TYPE_INFOs.
    const VAR_STRING: u8 = 0xfd;
    const UTF8: u16 = 0x21;
    const INT: [u8; 2] = [0x26, 4];
    const NVARCHAR: [u8; 8] = [0xe7, 200, 0, 0x09, 0x04, 0xd0, 0x00, 0x34];

    /// A step for `engine` at `addr`, with the fields of `extra` too.
    fn step(engine: &str, addr: SocketAddr, extra: Value) -> DatabaseMonitorConfig {
        let mut step = json!({
            "databaseType": engine,
            "host": addr.ip().to_string(),
            "port": addr.port(),
            "databaseName": "app",
            "username": "monitor",
            "password": concat!("hun", "ter2"),
            "statementTimeoutInMs": 1000,
            "connectionTimeoutInMs": 1000,
        });
        for (key, value) in extra.as_object().into_iter().flatten() {
            step[key] = value.clone();
        }
        DatabaseMonitorConfig::from_json(&step)
    }

    /// A probe that is online (self-hosted: it reports every failed check).
    fn online() -> OnlineCheck {
        OnlineCheck::new(false, true, ou_http_kit::SsrfPolicy::default())
    }

    /// Runs a check of monitor `mon-1` that tries once, on an online probe.
    async fn check(
        config: &DatabaseMonitorConfig,
        history: &CounterHistory,
    ) -> Result<DatabaseMonitorResponse, Box<dyn std::error::Error>> {
        let online = online();
        let checked = execute_database_monitor(config, 0, &online, history, "mon-1");
        Ok(bounded(checked)
            .await?
            .ok_or("the check reported nothing")?)
    }

    /// Waits for `future` for as long as a test waits.
    async fn bounded<T>(
        future: impl std::future::Future<Output = T>,
    ) -> Result<T, tokio::time::error::Elapsed> {
        tokio::time::timeout(BOUND, future).await
    }

    fn one_row(columns: Vec<FakeColumn>, cells: Vec<Option<Vec<u8>>>) -> Answer {
        Answer::Rows(columns, vec![cells])
    }

    fn error(code: &str, message: &str) -> Answer {
        Answer::Error(code.to_string(), message.to_string())
    }

    fn pg(columns: &[(&str, u32)]) -> Vec<FakeColumn> {
        columns
            .iter()
            .map(|(name, oid)| FakeColumn::pg(name, *oid))
            .collect()
    }

    fn int8(n: i64) -> Option<Vec<u8>> {
        Some(n.to_be_bytes().to_vec())
    }

    fn float8(n: f64) -> Option<Vec<u8>> {
        Some(n.to_be_bytes().to_vec())
    }

    fn text(text: &str) -> Option<Vec<u8>> {
        Some(text.as_bytes().to_vec())
    }

    /// The probe query's answer: the server's version number, whether it is a standby, and
    /// whether the role sees other sessions.
    fn pg_probe(version: Option<i32>, in_recovery: bool, stats_access: bool) -> Answer {
        one_row(
            pg(&[
                ("server_version_num", INT4),
                ("is_in_recovery", BOOL),
                ("engine_version", TEXT),
                ("has_stats_access", BOOL),
            ]),
            vec![
                version.map(|version| version.to_be_bytes().to_vec()),
                Some(vec![u8::from(in_recovery)]),
                text("PostgreSQL 15.18"),
                Some(vec![u8::from(stats_access)]),
            ],
        )
    }

    fn mysql(columns: &[&str], cells: &[&str]) -> Answer {
        Answer::Rows(
            columns
                .iter()
                .map(|name| FakeColumn::mysql(name, VAR_STRING, 0, UTF8))
                .collect(),
            vec![cells.iter().map(|cell| text(cell)).collect()],
        )
    }

    fn tds_int(value: i32) -> Option<Vec<u8>> {
        let mut cell = vec![4];
        cell.extend_from_slice(&value.to_le_bytes());
        Some(cell)
    }

    fn tds_text(text: &str) -> Option<Vec<u8>> {
        let units = text
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let mut cell = (units.len() as u16).to_le_bytes().to_vec();
        cell.extend(units);
        Some(cell)
    }

    fn tds_ints(columns: &[(&str, i32)]) -> Answer {
        one_row(
            columns
                .iter()
                .map(|(name, _)| FakeColumn::tds(name, &INT))
                .collect(),
            columns.iter().map(|(_, value)| tds_int(*value)).collect(),
        )
    }

    /// The probe query's answer on SQL Server.
    fn tds_probe(version: &str, edition: i32) -> Answer {
        one_row(
            vec![
                FakeColumn::tds("engine_version", &NVARCHAR),
                FakeColumn::tds("engine_edition", &INT),
            ],
            vec![tds_text(version), tds_int(edition)],
        )
    }

    fn metrics(pairs: &[(&str, f64)]) -> BTreeMap<String, f64> {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), *value))
            .collect()
    }

    fn unavailable(
        group: &str,
        reason: Reason,
        message: &str,
        remediation: Option<&str>,
    ) -> DatabaseMetricGroupStatus {
        DatabaseMetricGroupStatus {
            group: group.to_string(),
            reason,
            message: message.to_string(),
            remediation: remediation.map(ToString::to_string),
        }
    }

    fn sent(statements: &[String], part: &str) -> bool {
        statements.iter().any(|statement| statement.contains(part))
    }

    #[test]
    fn a_step_reads_as_the_ts_probe_reads_it() {
        let default = DatabaseMonitorConfig::from_json(&json!({ "databaseType": "MySQL" }));
        assert_eq!(default.enabled_metric_groups, MetricGroup::ALL);
        assert_eq!(default.connection.statement_timeout_ms, 10_000.0);
        assert_eq!(default.connection.connection_timeout_ms, 10_000.0);
        // `fromJSON`'s `port || 5432`, whatever the engine.
        assert_eq!(default.connection.port, Ok(5432));
        assert_eq!(
            DatabaseMonitorConfig::from_json(&json!({}))
                .connection
                .database_type,
            "PostgreSQL"
        );
        for (groups, enabled) in [
            (
                json!(["Locks", "Bogus", "Connections", "Locks"]),
                vec![MetricGroup::Connections, MetricGroup::Locks],
            ),
            (json!(["Maintenance"]), vec![MetricGroup::Maintenance]),
            (json!([]), MetricGroup::ALL.to_vec()),
            (json!(["Bogus", 7]), MetricGroup::ALL.to_vec()),
            (json!("Connections"), MetricGroup::ALL.to_vec()),
        ] {
            let config =
                DatabaseMonitorConfig::from_json(&json!({ "enabledMetricGroups": groups }));
            assert_eq!(config.enabled_metric_groups, enabled, "{groups}");
        }
    }

    /// A PostgreSQL 15 primary whose counters grow by the same amounts between checks.
    fn postgres_primary() -> Script {
        let checks = AtomicUsize::new(0);
        Arc::new(move |statement: &str| {
            if statement.contains("has_stats_access") {
                checks.fetch_add(1, Ordering::SeqCst);
                return pg_probe(Some(150_018), false, true);
            }
            let n = checks.load(Ordering::SeqCst) as i64;
            if statement.contains("connections_total") {
                one_row(
                    pg(&[
                        ("connections_total", INT8),
                        ("connections_active", INT8),
                        ("connections_idle_in_transaction", INT8),
                        ("connections_max", INT8),
                        ("uptime_seconds", FLOAT8),
                    ]),
                    vec![int8(25), int8(3), int8(1), int8(100), float8(3600.5)],
                )
            } else if statement.contains("blk_read_time") {
                one_row(
                    pg(&[
                        ("xact_commit", INT8),
                        ("xact_rollback", INT8),
                        ("blks_read", INT8),
                        ("blks_hit", INT8),
                        ("blk_read_time", FLOAT8),
                        ("blk_write_time", FLOAT8),
                    ]),
                    vec![
                        int8(95 * n),
                        int8(5 * n),
                        int8(100 * n),
                        int8(900 * n),
                        float8(1.5),
                        None,
                    ],
                )
            } else if statement.contains("locks_waiting") {
                error("42501", "permission denied for function pg_blocking_pids")
            } else if statement.contains("replica_count") {
                one_row(
                    pg(&[
                        ("replica_count", INT8),
                        ("replication_lag_bytes", FLOAT8),
                        ("replication_lag_seconds", FLOAT8),
                    ]),
                    vec![int8(1), float8(2048.0), float8(0.5)],
                )
            } else if statement.contains("inactive_slots") {
                error("42P01", "relation \"pg_replication_slots\" does not exist")
            } else if statement.contains("dead_tuples") {
                error("57014", "canceling statement due to statement timeout")
            } else {
                Answer::Done
            }
        })
    }

    #[tokio::test]
    async fn a_postgresql_primary_reports_what_it_answers_and_what_it_does_not() -> TestResult {
        let server = fakes::postgres(postgres_primary()).await?;
        let config = step("PostgreSQL", server.addr, json!({}));
        let history = CounterHistory::default();
        let res = check(&config, &history).await?;
        assert!(res.is_online);
        assert_eq!(res.failure_cause, "");
        assert_eq!(res.connection_error, None);
        assert_eq!(res.is_timeout, None);
        assert_eq!(res.engine_version.as_deref(), Some("PostgreSQL 15.18"));
        assert_eq!(res.engine_platform, None);
        assert_eq!(
            res.metrics,
            metrics(&[
                (DATABASE_CONNECTIONS_TOTAL, 25.0),
                (DATABASE_CONNECTIONS_ACTIVE, 3.0),
                (DATABASE_CONNECTIONS_IDLE_IN_TRANSACTION, 1.0),
                (DATABASE_CONNECTIONS_MAX, 100.0),
                (DATABASE_UPTIME_SECONDS, 3600.5),
                (DATABASE_CONNECTIONS_USED_PERCENT, 25.0),
                (DATABASE_DISK_READS_TOTAL, 100.0),
                (DATABASE_IO_READ_TIME_MS, 1.5),
                (DATABASE_TRANSACTIONS_TOTAL, 100.0),
                (DATABASE_REPLICA_COUNT, 1.0),
                (DATABASE_REPLICATION_LAG_BYTES, 2048.0),
                (DATABASE_REPLICATION_LAG_SECONDS, 0.5),
                (DATABASE_METRIC_GROUPS_FAILED, 3.0),
            ])
        );
        // A group can be collected and unavailable both (Replication, Maintenance).
        assert_eq!(
            res.collected_groups,
            [
                "Connections",
                "Activity",
                "Throughput",
                "Storage",
                "Replication",
                "Maintenance"
            ]
        );
        assert_eq!(
            res.unavailable_groups,
            [
                unavailable(
                    "Locks",
                    Reason::MissingPermission,
                    "permission denied for function pg_blocking_pids",
                    Some("GRANT pg_monitor TO <monitoring_user>;"),
                ),
                unavailable(
                    "Replication",
                    Reason::NotSupportedByEngine,
                    "relation \"pg_replication_slots\" does not exist",
                    None,
                ),
                unavailable(
                    "Maintenance",
                    Reason::Timeout,
                    "canceling statement due to statement timeout",
                    None,
                ),
            ]
        );
        assert_eq!(res.total_attempts, Some(1));
        let attempts = res.probe_attempts.clone().unwrap_or_default();
        assert_eq!(attempts.len(), 1);
        assert!(attempts[0].is_online);
        assert_eq!(
            attempts[0].response_time_in_ms,
            Some(res.response_time_in_ms)
        );
        let statements = server.statements();
        assert!(statements[0].contains("application_name=OneUptimeProbe-DatabaseMonitor"));
        assert!(statements[0].contains("statement_timeout=1000"));
        assert!(!statements[0].contains("default_transaction_read_only"));
        assert_eq!(statements[1], "START TRANSACTION READ ONLY");
        assert!(statements[2].contains("has_stats_access"));
        assert_eq!(statements.last().map(String::as_str), Some("ROLLBACK"));
        // A primary on 15: no standby query, and the checkpoints where 15 keeps them.
        assert!(!sent(&statements, "pg_last_xact_replay_timestamp"));
        assert!(!sent(&statements, "pg_stat_checkpointer"));
        assert!(sent(&statements, "pg_stat_bgwriter"));
        // The second check divides what the counters moved since the first.
        let res = check(&config, &history).await?;
        assert_eq!(
            res.metrics.get(DATABASE_CACHE_HIT_PERCENT),
            Some(&(900.0 / 1000.0 * 100.0))
        );
        assert_eq!(
            res.metrics.get(DATABASE_ROLLBACK_PERCENT),
            Some(&(5.0 / 100.0 * 100.0))
        );
        assert_eq!(res.metrics.get(DATABASE_TRANSACTIONS_TOTAL), Some(&200.0));
        // Without a monitor to keep them for, a check's counters are not kept.
        let anonymous = CounterHistory::default();
        for _ in 0..2 {
            let res = bounded(execute_database_monitor(
                &config,
                0,
                &online(),
                &anonymous,
                "",
            ))
            .await?
            .ok_or("the check reported nothing")?;
            assert_eq!(res.metrics.get(DATABASE_CACHE_HIT_PERCENT), None);
        }
        assert_eq!(anonymous.len(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_postgresql_standby_runs_what_its_role_and_version_allow() -> TestResult {
        let server = fakes::postgres(script(vec![
            ("has_stats_access", pg_probe(None, true, false)),
            (
                "pg_last_xact_replay_timestamp",
                one_row(
                    pg(&[
                        ("is_in_recovery", INT8),
                        ("replication_lag_seconds", FLOAT8),
                    ]),
                    vec![int8(1), float8(2.5)],
                ),
            ),
            (
                "pg_stat_checkpointer",
                error("42P01", "relation \"pg_stat_checkpointer\" does not exist"),
            ),
        ]))
        .await?;
        let config = step(
            "PostgreSQL",
            server.addr,
            json!({ "enabledMetricGroups": ["Replication", "Connections", "Maintenance"] }),
        );
        let res = check(&config, &CounterHistory::default()).await?;
        assert!(res.is_online);
        assert_eq!(
            res.unavailable_groups,
            [
                unavailable(
                    "Connections",
                    Reason::MissingPermission,
                    NO_STATS_ACCESS,
                    Some(
                        "GRANT pg_monitor TO <monitoring_user>; -- without it pg_stat_activity \
                         shows only this session and connection counts read as 1"
                    ),
                ),
                unavailable(
                    "Maintenance",
                    Reason::NotSupportedByEngine,
                    "relation \"pg_stat_checkpointer\" does not exist",
                    None,
                ),
            ]
        );
        assert_eq!(res.collected_groups, ["Replication", "Maintenance"]);
        assert_eq!(
            res.metrics,
            metrics(&[
                (DATABASE_IS_IN_RECOVERY, 1.0),
                (DATABASE_REPLICATION_LAG_SECONDS, 2.5),
                (DATABASE_METRIC_GROUPS_FAILED, 2.0),
            ])
        );
        let statements = server.statements();
        // What the role cannot see is never asked, nor are the groups the step leaves out.
        assert!(!sent(&statements, "connections_total"));
        assert!(!sent(&statements, "blk_read_time"));
        // A standby: no primary's query. An unknown version: both checkpoint queries.
        assert!(!sent(&statements, "replica_count"));
        assert!(sent(&statements, "inactive_slots"));
        assert!(sent(&statements, "pg_stat_bgwriter"));
        Ok(())
    }

    /// What the check says of an answer that the database's driver fails on.
    const NOT_READ: &str = "The database server sent an answer that the probe could not read.";

    fn started(statements: &[String]) -> usize {
        let is_start = |said: &&String| *said == READ_ONLY_TRANSACTION;
        statements.iter().filter(is_start).count()
    }

    #[tokio::test]
    async fn a_postgresql_statement_that_fails_costs_its_own_group_alone() -> TestResult {
        let cancelled = "canceling statement due to statement timeout";
        let gone = error("08006", "the connection is gone");
        // On the same connection, or on another when that one takes no second transaction.
        for (second_start, connections) in [(Answer::Done, 1), (gone, 2)] {
            let rules = script(vec![
                ("has_stats_access", pg_probe(Some(150_018), false, true)),
                ("blk_read_time", error("57014", cancelled)),
            ]);
            let starts = AtomicUsize::new(0);
            let answers = move |statement: &str| {
                let is_start = statement == READ_ONLY_TRANSACTION;
                if is_start && starts.fetch_add(1, Ordering::SeqCst) == 1 {
                    second_start.clone()
                } else {
                    rules(statement)
                }
            };
            let server = fakes::postgres(Arc::new(answers)).await?;
            let config = step("PostgreSQL", server.addr, json!({}));
            let res = check(&config, &CounterHistory::default()).await?;
            assert!(res.is_online);
            assert_eq!(
                res.collected_groups,
                [
                    "Connections",
                    "Activity",
                    "Storage",
                    "Locks",
                    "Replication",
                    "Maintenance"
                ]
            );
            assert_eq!(
                res.unavailable_groups,
                [unavailable("Throughput", Reason::Timeout, cancelled, None)]
            );
            assert_eq!(res.metrics.get(DATABASE_METRIC_GROUPS_FAILED), Some(&1.0));
            let statements = server.statements();
            let connected = |said: &&String| said.starts_with("<connect>");
            assert_eq!(statements.iter().filter(connected).count(), connections);
            // Each query ran in a read-only transaction.
            let mut is_read_only = false;
            for said in statements.iter().filter(|said| !connected(said)) {
                match said.as_str() {
                    READ_ONLY_TRANSACTION => is_read_only = true,
                    "ROLLBACK" => is_read_only = false,
                    query => assert!(is_read_only, "{query}"),
                }
            }
            assert!(!is_read_only, "the last transaction was left open");
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_answer_that_cannot_be_read_is_missing_from_its_group_alone() -> TestResult {
        let unreadable = Answer::Unreadable(FakeColumn::pg("locks_waiting", INT8));
        let groups = json!({
            "enabledMetricGroups": ["Storage", "Locks", "Replication", "Maintenance"]
        });
        let server = fakes::postgres(script(vec![
            ("has_stats_access", pg_probe(Some(150_018), false, true)),
            ("locks_waiting", unreadable.clone()),
            ("replica_count", unreadable.clone()),
        ]))
        .await?;
        let config = step("PostgreSQL", server.addr, groups);
        let res = check(&config, &CounterHistory::default()).await?;
        assert!(res.is_online);
        assert_eq!(res.failure_cause, "");
        assert_eq!(
            res.collected_groups,
            ["Storage", "Replication", "Maintenance"]
        );
        assert_eq!(
            res.unavailable_groups,
            ["Locks", "Replication"].map(|group| unavailable(group, Reason::Error, NOT_READ, None))
        );
        assert_eq!(res.metrics.get(DATABASE_METRIC_GROUPS_FAILED), Some(&2.0));
        // What comes next on such a connection could answer any query: the others have a new one.
        let statements = server.statements();
        assert_eq!(started(&statements), 3);
        let unread = statements
            .iter()
            .position(|said| said.contains("locks_waiting"))
            .ok_or("not asked")?;
        assert!(statements[unread + 1].contains("application_name="));
        assert_eq!(statements.last().map(String::as_str), Some("ROLLBACK"));

        // A server that takes no second connection is asked for one once.
        let sessions = AtomicUsize::new(0);
        let of_one_session = Arc::new(move |statement: &str| {
            if statement.contains("has_stats_access") {
                pg_probe(Some(150_018), false, true)
            } else if statement.contains("locks_waiting") {
                unreadable.clone()
            } else if statement.starts_with("START TRANSACTION")
                && sessions.fetch_add(1, Ordering::SeqCst) > 0
            {
                error("53300", "sorry, too many clients already")
            } else {
                Answer::Done
            }
        });
        let server = fakes::postgres(of_one_session).await?;
        let groups = json!({ "enabledMetricGroups": ["Storage", "Locks", "Maintenance"] });
        let config = step("PostgreSQL", server.addr, groups);
        let res = check(&config, &CounterHistory::default()).await?;
        assert!(res.is_online);
        assert_eq!(res.collected_groups, ["Storage"]);
        let too_many = "sorry, too many clients already";
        assert_eq!(
            res.unavailable_groups,
            [
                unavailable("Locks", Reason::Error, NOT_READ, None),
                unavailable("Maintenance", Reason::Error, too_many, None),
            ]
        );
        assert_eq!(started(&server.statements()), 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_database_whose_first_answer_cannot_be_read_is_offline() -> TestResult {
        let unreadable = Answer::Unreadable(FakeColumn::pg("server_version_num", INT4));
        let server = fakes::postgres(script(vec![("has_stats_access", unreadable)])).await?;
        let config = step("PostgreSQL", server.addr, json!({}));
        let res = check(&config, &CounterHistory::default()).await?;
        assert!(!res.is_online);
        assert_eq!(res.failure_cause, NOT_READ);
        assert_eq!(res.connection_error.as_deref(), Some(NOT_READ));
        assert_eq!(res.is_timeout, Some(false));
        assert_eq!(res.total_attempts, Some(1));
        // Nothing more is asked on that connection.
        assert!(!sent(&server.statements(), "ROLLBACK"));
        Ok(())
    }

    #[tokio::test]
    async fn a_postgresql_session_that_cannot_start_or_probe_is_offline() -> TestResult {
        let refused = fakes::postgres(script(vec![(
            "START TRANSACTION",
            error("25006", "cannot start a transaction for monitor"),
        )]))
        .await?;
        let res = check(
            &step("PostgreSQL", refused.addr, json!({})),
            &CounterHistory::default(),
        )
        .await?;
        assert!(!res.is_online);
        assert_eq!(res.failure_cause, "cannot start a transaction for ***");
        assert_eq!(
            res.connection_error.as_deref(),
            Some(res.failure_cause.as_str())
        );
        assert_eq!(res.is_timeout, Some(false));
        assert_eq!(res.metrics, BTreeMap::new());
        // The session never started, so there is nothing to roll back.
        assert_eq!(refused.statements().len(), 2);
        let failing = fakes::postgres(script(vec![
            (
                "has_stats_access",
                error("42883", "function pg_has_role(name) does not exist"),
            ),
            ("ROLLBACK", error("08006", "connection gone")),
        ]))
        .await?;
        let (logs, _guard) = capture_logs();
        let res = check(
            &step("PostgreSQL", failing.addr, json!({})),
            &CounterHistory::default(),
        )
        .await?;
        assert!(!res.is_online);
        assert_eq!(
            res.failure_cause,
            "function pg_has_role(name) does not exist"
        );
        assert_eq!(
            failing.statements().last().map(String::as_str),
            Some("ROLLBACK")
        );
        assert_eq!(
            logs.count("Database monitor rollback failed: connection gone"),
            1
        );
        Ok(())
    }

    /// A MySQL 8 server whose buffer pool counters grow by the same amounts between checks.
    fn mysql_server(setup: Answer) -> Script {
        let checks = AtomicUsize::new(0);
        Arc::new(move |statement: &str| {
            let n = checks.load(Ordering::SeqCst);
            if statement.contains("SET SESSION TRANSACTION READ ONLY") {
                setup.clone()
            } else if statement.contains("VERSION()") {
                checks.fetch_add(1, Ordering::SeqCst);
                mysql(&["engine_version"], &["8.0.36"])
            } else if statement.contains("Threads_connected") {
                mysql(
                    &[
                        "connections_total",
                        "connections_active",
                        "aborted_connects",
                        "uptime_seconds",
                    ],
                    &["10", "2", "1", "500"],
                )
            } else if statement.contains("'max_connections'") {
                mysql(&["connections_max"], &["200"])
            } else if statement.contains("Innodb_buffer_pool_read_requests") {
                let (requests, disk_reads) = (n * 1000, n * 10);
                mysql(
                    &[
                        "queries_total",
                        "slow_queries_total",
                        "bp_read_requests",
                        "bp_disk_reads",
                        "disk_reads_total",
                        "disk_writes_total",
                    ],
                    &[
                        "700",
                        "4",
                        &requests.to_string(),
                        &disk_reads.to_string(),
                        "30",
                        "40",
                    ],
                )
            } else if statement.contains("Innodb_row_lock_current_waits") {
                error(
                    "1142",
                    "SELECT command denied to user 'monitor'@'localhost' for table 'global_status'",
                )
            } else if statement.contains("data_lock_waits") {
                error(
                    "1146",
                    "Table 'performance_schema.data_lock_waits' doesn't exist",
                )
            } else if statement.contains("INNODB_TRX") {
                error(
                    "3024",
                    "Query execution was interrupted, maximum statement execution time exceeded",
                )
            } else if statement.contains("SHOW REPLICA STATUS") {
                Answer::Rows(
                    vec![FakeColumn::mysql(
                        "Seconds_Behind_Source",
                        VAR_STRING,
                        0,
                        UTF8,
                    )],
                    Vec::new(),
                )
            } else if statement.contains("information_schema.TABLES") {
                mysql(
                    &["database_size_bytes", "temp_disk_tables_total"],
                    &["4096", "3"],
                )
            } else {
                Answer::Done
            }
        })
    }

    #[tokio::test]
    async fn a_mysql_server_reports_what_it_answers_and_what_it_does_not() -> TestResult {
        let server = fakes::mysql(mysql_server(Answer::Done)).await?;
        let config = step("MySQL", server.addr, json!({}));
        let history = CounterHistory::default();
        let res = check(&config, &history).await?;
        assert!(res.is_online);
        assert_eq!(res.engine_version.as_deref(), Some("8.0.36"));
        assert_eq!(res.engine_platform, None);
        assert_eq!(
            res.metrics,
            metrics(&[
                (DATABASE_CONNECTIONS_TOTAL, 10.0),
                (DATABASE_CONNECTIONS_ACTIVE, 2.0),
                (DATABASE_CONNECTIONS_ABORTED_TOTAL, 1.0),
                (DATABASE_UPTIME_SECONDS, 500.0),
                (DATABASE_CONNECTIONS_MAX, 200.0),
                (DATABASE_CONNECTIONS_USED_PERCENT, 5.0),
                (DATABASE_QUERIES_TOTAL, 700.0),
                (DATABASE_SLOW_QUERIES_TOTAL, 4.0),
                (DATABASE_DISK_READS_TOTAL, 30.0),
                (DATABASE_DISK_WRITES_TOTAL, 40.0),
                (DATABASE_SIZE_BYTES, 4096.0),
                (DATABASE_TEMP_DISK_TABLES_TOTAL, 3.0),
                (DATABASE_METRIC_GROUPS_FAILED, 2.0),
            ])
        );
        // No replica: SHOW REPLICA STATUS answered no rows, which is no failure.
        assert_eq!(
            res.collected_groups,
            ["Connections", "Throughput", "Replication", "Storage"]
        );
        // One entry per group: the first of Locks' two failures.
        assert_eq!(
            res.unavailable_groups,
            [
                unavailable(
                    "Locks",
                    Reason::MissingPermission,
                    "SELECT command denied to user '***'@'localhost' for table 'global_status'",
                    None,
                ),
                unavailable(
                    "Activity",
                    Reason::Timeout,
                    "Query execution was interrupted, maximum statement execution time exceeded",
                    None,
                ),
            ]
        );
        assert_eq!(
            server.statements()[..4],
            [
                "<connect> user=monitor",
                "SET SESSION TRANSACTION READ ONLY",
                "SET SESSION MAX_EXECUTION_TIME = 1000",
                "SELECT VERSION() AS engine_version",
            ]
        );
        let res = check(&config, &history).await?;
        assert_eq!(
            res.metrics.get(DATABASE_CACHE_HIT_PERCENT),
            Some(&((1.0 - 10.0 / 1000.0) * 100.0))
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_mysql_server_that_refuses_the_session_settings_is_checked_all_the_same() -> TestResult
    {
        let server = fakes::mysql(mysql_server(error(
            "1227",
            "Access denied; you need (at least one of) the SUPER privilege(s)",
        )))
        .await?;
        let (logs, _guard) = capture_logs();
        let res = check(
            &step("MySQL", server.addr, json!({})),
            &CounterHistory::default(),
        )
        .await?;
        assert!(res.is_online);
        assert_eq!(
            logs.count(
                "Database monitor MySQL session setup failed: Access denied; you need (at least \
                 one of) the SUPER privilege(s)"
            ),
            1
        );
        assert!(!sent(&server.statements(), "MAX_EXECUTION_TIME"));
        Ok(())
    }

    #[tokio::test]
    async fn a_mysql_server_that_never_answers_a_query_is_given_up_on() -> TestResult {
        let server = fakes::mysql(script(vec![("VERSION()", Answer::Hang)])).await?;
        let started = Instant::now();
        let res = check(
            &step("MySQL", server.addr, json!({})),
            &CounterHistory::default(),
        )
        .await?;
        // The statement's second, and two more.
        let waited = started.elapsed();
        assert!(
            (Duration::from_secs(3)..Duration::from_secs(10)).contains(&waited),
            "{waited:?}"
        );
        assert!(!res.is_online);
        assert_eq!(res.failure_cause, "SQL query timed out.");
        assert_eq!(res.is_timeout, Some(true));
        Ok(())
    }

    /// A SQL Server of `edition` whose sessions and I/O views the login cannot read.
    fn sql_server(edition: i32) -> Script {
        script(vec![
            ("SERVERPROPERTY", tds_probe("12.0.2000.8", edition)),
            (
                "sqlserver_start_time",
                error(
                    "262,297",
                    "VIEW DATABASE STATE permission denied in database 'master'.\n\
                     The user does not have permission to perform this action.",
                ),
            ),
            (
                "Page life expectancy",
                tds_ints(&[
                    ("page_life_expectancy", 300),
                    ("queries_total", 1000),
                    ("buffer_cache_hit_ratio_raw", 99),
                    ("buffer_cache_hit_ratio_base", 100),
                    ("transactions_total", 50),
                    ("memory_grants_pending", 0),
                ]),
            ),
            (
                "dm_io_virtual_file_stats",
                error("208", "Invalid object name 'sys.dm_io_virtual_file_stats'."),
            ),
            (
                "dm_hadr_database_replica_states",
                tds_ints(&[
                    ("replica_count", 2),
                    ("log_send_queue_kb", 3),
                    ("redo_queue_kb", 0),
                ]),
            ),
        ])
    }

    #[tokio::test]
    async fn an_azure_sql_database_reports_its_platform_and_the_grants_it_takes() -> TestResult {
        let server = fakes::sql_server(sql_server(5)).await?;
        let res = check(
            &step("Microsoft SQL Server", server.addr, json!({})),
            &CounterHistory::default(),
        )
        .await?;
        assert!(res.is_online);
        assert_eq!(res.engine_version.as_deref(), Some("12.0.2000.8"));
        assert_eq!(res.engine_platform.as_deref(), Some("Azure SQL Database"));
        assert_eq!(
            res.metrics,
            metrics(&[
                (DATABASE_PAGE_LIFE_EXPECTANCY_SECONDS, 300.0),
                (DATABASE_QUERIES_TOTAL, 1000.0),
                (DATABASE_TRANSACTIONS_TOTAL, 50.0),
                (DATABASE_MEMORY_GRANTS_PENDING, 0.0),
                (DATABASE_CACHE_HIT_PERCENT, 99.0 / 100.0 * 100.0),
                (DATABASE_METRIC_GROUPS_FAILED, 2.0),
            ])
        );
        assert_eq!(
            res.collected_groups,
            ["Activity", "Throughput", "Locks", "Storage"]
        );
        assert_eq!(
            res.unavailable_groups,
            [
                unavailable(
                    "Connections",
                    Reason::MissingPermission,
                    "VIEW DATABASE STATE permission denied in database 'master'. The user does \
                     not have permission to perform this action.",
                    Some(
                        "-- In the monitored database:\nGRANT VIEW DATABASE STATE TO \
                         [<monitoring_user>];\n-- Basic, S0, S1, elastic pools, or if that is not \
                         enough: in master, for the login:\nALTER SERVER ROLE \
                         ##MS_ServerStateReader## ADD MEMBER [<monitoring_login>];"
                    ),
                ),
                unavailable(
                    "Throughput",
                    Reason::NotSupportedByEngine,
                    "Invalid object name 'sys.dm_io_virtual_file_stats'.",
                    None,
                ),
            ]
        );
        // Azure SQL Database has no availability groups to ask about.
        assert!(!sent(
            &server.statements(),
            "dm_hadr_database_replica_states"
        ));
        Ok(())
    }

    #[tokio::test]
    async fn a_sql_server_reports_its_replication_queues_in_bytes() -> TestResult {
        let server = fakes::sql_server(sql_server(3)).await?;
        let res = check(
            &step(
                "Microsoft SQL Server",
                server.addr,
                json!({ "enabledMetricGroups": ["Replication"] }),
            ),
            &CounterHistory::default(),
        )
        .await?;
        assert_eq!(res.engine_platform.as_deref(), Some("SQL Server"));
        assert_eq!(
            res.metrics,
            metrics(&[
                (DATABASE_REPLICA_COUNT, 2.0),
                (DATABASE_REPLICATION_LAG_BYTES, 3.0 * 1024.0),
                (DATABASE_METRIC_GROUPS_FAILED, 0.0),
            ])
        );
        assert_eq!(res.collected_groups, ["Replication"]);
        Ok(())
    }

    #[tokio::test]
    async fn steps_the_ts_probe_would_not_run_never_connect() -> TestResult {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        for (config, cause) in [
            (
                step("Oracle", closed, json!({})),
                "Database type \"Oracle\" is not supported yet. Supported: PostgreSQL, MySQL, \
                 Microsoft SQL Server.",
            ),
            (
                step(
                    "MySQL",
                    closed,
                    json!({ "useWindowsIntegratedAuthentication": true }),
                ),
                "Windows Integrated Authentication is only supported for Microsoft SQL Server.",
            ),
        ] {
            let res = check(&config, &CounterHistory::default()).await?;
            assert_eq!(res, offline_response(cause.to_string(), 0.0));
            assert_eq!(res.connection_error.as_deref(), Some(cause));
            assert_eq!(res.probe_attempts, None);
        }
        // SQL Server with Windows authentication is tried, and fails in a build that cannot.
        #[cfg(not(ou_mssql_integrated_auth))]
        {
            let config = step(
                "Microsoft SQL Server",
                closed,
                json!({ "useWindowsIntegratedAuthentication": true }),
            );
            let res = check(&config, &CounterHistory::default()).await?;
            let cause = config
                .connection
                .sanitize(&DbError::new(mssql::WINDOWS_AUTHENTICATION_UNAVAILABLE));
            assert_eq!(res.failure_cause, cause);
            assert_eq!(res.total_attempts, Some(1));
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_database_that_cannot_be_reached_is_tried_again_a_second_later() -> TestResult {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let config = step("PostgreSQL", closed, json!({}));
        let (logs, _guard) = capture_logs();
        let started = Instant::now();
        let res = bounded(execute_database_monitor(
            &config,
            1,
            &online(),
            &CounterHistory::default(),
            "mon-1",
        ))
        .await?
        .ok_or("the check reported nothing")?;
        assert!(started.elapsed() >= RETRY_PAUSE);
        let cause = format!("connect ECONNREFUSED ***:{}", closed.port());
        assert!(!res.is_online);
        assert_eq!(res.failure_cause, cause);
        assert_eq!(res.connection_error.as_deref(), Some(cause.as_str()));
        assert_eq!(res.is_timeout, Some(false));
        assert_eq!(res.collected_groups, Vec::<String>::new());
        assert_eq!(res.total_attempts, Some(2));
        let attempts = res.probe_attempts.unwrap_or_default();
        assert_eq!(
            attempts
                .iter()
                .map(|attempt| (
                    attempt.attempt_number,
                    attempt.is_online,
                    attempt.failure_cause.as_deref()
                ))
                .collect::<Vec<_>>(),
            [
                (1, false, Some(cause.as_str())),
                (2, false, Some(cause.as_str()))
            ]
        );
        assert_eq!(
            logs.count(&format!(
                "Database monitor error: mon-1 127.0.0.1:{} - {cause}",
                closed.port()
            )),
            2
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_probe_that_is_offline_reports_nothing() -> TestResult {
        // Neither the database nor the one reference site can be reached.
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let (logs, _guard) = capture_logs();
        let res = bounded(execute_database_monitor(
            &step("PostgreSQL", closed, json!({})),
            0,
            &OnlineCheck::asking(vec![format!("http://{closed}/")]),
            &CounterHistory::default(),
            "mon-9",
        ))
        .await?;
        assert_eq!(res, None);
        assert_eq!(
            logs.count(&format!(
                "DatabaseMonitor - Probe is not online. Cannot reach mon-9 127.0.0.1 - ERROR: \
                 connect ECONNREFUSED ***:{}",
                closed.port()
            )),
            1
        );
        Ok(())
    }

    #[test]
    fn failures_are_told_apart_by_their_codes_then_their_words() {
        use SqlDatabaseType::{MicrosoftSqlServer as SqlServer, MySql, PostgreSql};
        let coded = |code: &str| DbError {
            code: Some(code.to_string()),
            ..DbError::default()
        };
        let numbered = |number: i64| DbError {
            number: Some(number),
            ..DbError::default()
        };
        let none = DbError::default();
        for (engine, error, message, reason) in [
            (PostgreSql, &none, "Query read timeout", Reason::Timeout),
            (
                SqlServer,
                &coded("ETIMEOUT"),
                "request failed",
                Reason::Timeout,
            ),
            (
                SqlServer,
                &numbered(297),
                "The user does not have permission to perform this action.",
                Reason::MissingPermission,
            ),
            (
                SqlServer,
                &numbered(300),
                "denied",
                Reason::MissingPermission,
            ),
            (
                SqlServer,
                &numbered(207),
                "Invalid column name 'x'.",
                Reason::NotSupportedByEngine,
            ),
            // Msg 102 is a bug in a query, not something the engine lacks.
            (
                SqlServer,
                &numbered(102),
                "Incorrect syntax near 'x'.",
                Reason::Error,
            ),
            (
                SqlServer,
                &none,
                "permission was denied",
                Reason::MissingPermission,
            ),
            (MySql, &numbered(3024), "interrupted", Reason::Timeout),
            (
                MySql,
                &numbered(1227),
                "Access denied",
                Reason::MissingPermission,
            ),
            (
                MySql,
                &numbered(1064),
                "You have an error",
                Reason::NotSupportedByEngine,
            ),
            (
                MySql,
                &numbered(1045),
                "Access denied for user",
                Reason::MissingPermission,
            ),
            (
                MySql,
                &none,
                "Unknown column 'x' in 'field list'",
                Reason::NotSupportedByEngine,
            ),
            (PostgreSql, &coded("57014"), "cancelled", Reason::Timeout),
            (
                PostgreSql,
                &coded("42501"),
                "nope",
                Reason::MissingPermission,
            ),
            (
                PostgreSql,
                &coded("42883"),
                "nope",
                Reason::NotSupportedByEngine,
            ),
            (
                PostgreSql,
                &coded("53300"),
                "too many connections",
                Reason::Error,
            ),
            (
                PostgreSql,
                &none,
                "must be superuser",
                Reason::MissingPermission,
            ),
            (
                PostgreSql,
                &none,
                "Table 'x' doesn't exist",
                Reason::NotSupportedByEngine,
            ),
            (
                PostgreSql,
                &none,
                "syntax error at or near",
                Reason::NotSupportedByEngine,
            ),
        ] {
            assert_eq!(
                classify_query_error(engine, error, message),
                reason,
                "{engine:?} {error:?} {message}"
            );
        }
        // What SQL Server said before comes first, each message once.
        let chain = DbError {
            message: "The user does not have permission to perform this action.".to_string(),
            number: Some(297),
            preceding: vec![
                DbError::new(" VIEW SERVER STATE permission was denied. "),
                DbError::new(""),
                DbError::new("VIEW SERVER STATE permission was denied."),
            ],
            ..DbError::default()
        };
        assert_eq!(
            describe_query_error(&chain),
            "VIEW SERVER STATE permission was denied. The user does not have permission to \
             perform this action."
        );
        // A number before the last tells the failure apart too.
        let unsupported = DbError {
            number: Some(50_000),
            preceding: vec![DbError {
                number: Some(208),
                ..DbError::default()
            }],
            ..DbError::default()
        };
        assert_eq!(
            classify_by_error_code(SqlDatabaseType::MicrosoftSqlServer, &unsupported),
            Some(Reason::NotSupportedByEngine)
        );
        let denied_first = DbError {
            preceding: vec![DbError {
                number: Some(262),
                ..DbError::default()
            }],
            ..unsupported
        };
        assert_eq!(
            classify_by_error_code(SqlDatabaseType::MicrosoftSqlServer, &denied_first),
            Some(Reason::MissingPermission)
        );
        assert_eq!(describe_query_error(&DbError::new(" boom \n")), "boom");
        assert_eq!(
            describe_query_error(&DbError::new(" \u{feff}")),
            "SQL error"
        );
    }

    #[test]
    fn queries_run_where_their_gates_allow() {
        let gated = HealthQuery {
            min_server_version_num: Some(120_000.0),
            max_server_version_num: Some(169_999.0),
            ..catalog::QUERY
        };
        let facts = |version: Option<f64>| ServerFacts {
            server_version_num: version,
            is_in_recovery: false,
            engine_edition: None,
        };
        for (version, runs) in [
            (None, true),
            (Some(110_000.0), false),
            (Some(120_000.0), true),
            (Some(169_999.0), true),
            (Some(170_000.0), false),
        ] {
            assert_eq!(
                should_run_query(&gated, facts(version)),
                runs,
                "{version:?}"
            );
        }
        let standby_only = HealthQuery {
            run_only_when_in_recovery: Some(true),
            ..catalog::QUERY
        };
        assert!(!should_run_query(&standby_only, facts(None)));
        let standby = ServerFacts {
            is_in_recovery: true,
            ..facts(None)
        };
        assert!(should_run_query(&standby_only, standby));
        let not_on_azure = HealthQuery {
            skip_on_sql_server_engine_editions: &[5.0],
            ..catalog::QUERY
        };
        for (edition, runs) in [(Some(5.0), false), (Some(8.0), true), (None, true)] {
            let server = ServerFacts {
                engine_edition: edition,
                ..facts(None)
            };
            assert_eq!(should_run_query(&not_on_azure, server), runs, "{edition:?}");
        }
    }

    #[test]
    fn sql_server_platforms_are_named_and_given_their_grants() {
        for (edition, name) in [
            (Some(5.0), "Azure SQL Database"),
            (Some(8.0), "Azure SQL Managed Instance"),
            (Some(9.0), "Azure SQL Edge"),
            (Some(2.0), "SQL Server"),
            (None, "SQL Server"),
        ] {
            assert_eq!(platform_name(edition), name);
        }
        let sessions = &health_queries(SqlDatabaseType::MicrosoftSqlServer)[0];
        assert_eq!(
            resolve_remediation(sessions, Some(2.0)),
            Some("GRANT VIEW SERVER STATE TO [<monitoring_login>]; -- run in master")
        );
        assert_eq!(
            resolve_remediation(sessions, Some(5.0)),
            sessions.remediation_on_azure_sql_database
        );
        let pg_connections = &health_queries(SqlDatabaseType::PostgreSql)[0];
        assert_eq!(
            resolve_remediation(pg_connections, Some(5.0)),
            pg_connections.remediation
        );
    }

    #[test]
    fn columns_read_as_the_ts_probe_read_them() {
        let mut row = JsRow::default();
        for (name, value) in [
            ("number", json!(42)),
            ("text", json!(" 7.5 ")),
            ("empty", json!(" ")),
            ("word", json!("many")),
            ("infinite", json!("Infinity")),
            ("yes", json!(true)),
            ("no", json!(false)),
            ("nothing", Value::Null),
            ("object", json!({ "a": 1 })),
            ("Seconds_Behind_Source", json!("3")),
            ("flag", json!("T")),
            ("one", json!(1)),
            ("two", json!(2)),
        ] {
            row.insert(name, value);
        }
        for (column, number) in [
            ("number", Some(42.0)),
            ("text", Some(7.5)),
            ("empty", None),
            ("word", None),
            ("infinite", Some(f64::INFINITY)),
            ("yes", Some(1.0)),
            ("no", Some(0.0)),
            ("nothing", None),
            ("object", None),
            ("missing", None),
            ("seconds_behind_source", Some(3.0)),
        ] {
            assert_eq!(read_number(&row, column), number, "{column}");
        }
        assert_eq!(read_string(&row, "number").as_deref(), Some("42"));
        assert_eq!(read_string(&row, "yes").as_deref(), Some("true"));
        assert_eq!(read_string(&row, "nothing"), None);
        assert_eq!(read_string(&row, "missing"), None);
        for (column, flag) in [
            ("yes", true),
            ("no", false),
            ("flag", true),
            ("text", false),
            ("one", true),
            ("two", false),
            ("missing", false),
        ] {
            assert_eq!(read_boolean(&row, column), flag, "{column}");
        }
        // The column named exactly wins over one named so in another case.
        row.insert("Number", json!(7));
        assert_eq!(read_number(&row, "Number"), Some(7.0));
        assert_eq!(read_number(&row, "NUMBER"), Some(42.0));
    }

    #[test]
    fn ratios_divide_what_the_counters_moved() {
        let raw = |pairs: &[(&str, f64)]| {
            pairs
                .iter()
                .map(|(name, value)| (name.to_string(), *value))
                .collect::<HashMap<_, _>>()
        };
        let derived = |engine: SqlDatabaseType,
                       now: &[(&str, f64)],
                       before: Option<&[(&'static str, f64)]>,
                       mut metrics: BTreeMap<String, f64>| {
            let previous = before.map(|pairs| pairs.iter().copied().collect::<Counters>());
            apply_derived_metrics(engine, &raw(now), previous.as_ref(), &mut metrics);
            metrics
        };
        // Connections in use, of a known maximum only.
        let used = derived(
            SqlDatabaseType::MySql,
            &[],
            None,
            metrics(&[
                (DATABASE_CONNECTIONS_TOTAL, 5.0),
                (DATABASE_CONNECTIONS_MAX, 0.0),
            ]),
        );
        assert_eq!(used.get(DATABASE_CONNECTIONS_USED_PERCENT), None);
        // PostgreSQL: a counter that went backwards, an idle interval, no transactions.
        let pg = derived(
            SqlDatabaseType::PostgreSql,
            &[
                ("blks_hit", 10.0),
                ("blks_read", 5.0),
                ("xact_commit", 0.0),
                ("xact_rollback", 0.0),
            ],
            Some(&[
                ("blks_hit", 20.0),
                ("blks_read", 5.0),
                ("xact_commit", 0.0),
                ("xact_rollback", 0.0),
            ]),
            BTreeMap::new(),
        );
        assert_eq!(pg, BTreeMap::new());
        // MySQL: no requests, then more disk reads than requests (held to 0).
        let idle = derived(
            SqlDatabaseType::MySql,
            &[("bp_read_requests", 10.0), ("bp_disk_reads", 0.0)],
            Some(&[("bp_read_requests", 10.0), ("bp_disk_reads", 0.0)]),
            BTreeMap::new(),
        );
        assert_eq!(idle, BTreeMap::new());
        let quirk = derived(
            SqlDatabaseType::MySql,
            &[("bp_read_requests", 20.0), ("bp_disk_reads", 30.0)],
            Some(&[("bp_read_requests", 10.0), ("bp_disk_reads", 0.0)]),
            BTreeMap::new(),
        );
        assert_eq!(quirk.get(DATABASE_CACHE_HIT_PERCENT), Some(&0.0));
        // SQL Server: a ratio without its base is no ratio.
        let unbased = derived(
            SqlDatabaseType::MicrosoftSqlServer,
            &[
                ("buffer_cache_hit_ratio_raw", 5.0),
                ("buffer_cache_hit_ratio_base", 0.0),
            ],
            None,
            BTreeMap::new(),
        );
        assert_eq!(unbased, BTreeMap::new());
    }
}
