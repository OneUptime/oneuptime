//! The walks that trim what incidents, alerts and monitor status changes keep of the check
//! behind them, as Node's `Common/Server/Utils/Retention` walks them:
//!
//! - `Monitor:ClearStoredLogScreenshots` (`StoredLogScreenshots`, #6903, #6942): the Synthetic
//!   monitor screenshots kept before state changes stopped keeping them.
//! - `Monitor:TrimOversizedStoredChecks` (`OversizedStoredChecks`, #9189, #9232): the whole
//!   evaluation of a grouped Metrics monitor kept before stored checks were bounded.
//! - `Monitor:TrimAgedStoredChecks` (`AgedStoredChecks`, #12203): a check kept in full past
//!   the server's length, trimmed to its summary.
//!
//! The checks are kept in `IncidentStateTimeline.stateChangeLog`,
//! `AlertStateTimeline.stateChangeLog`, `Alert.createdStateLog`, `Incident.createdStateLog`
//! and `MonitorStatusTimeline.statusChangeLog`.
//!
//! As in Node, only that column of that row is written: not `updatedAt`, not `version`, and no
//! hook, workflow or notification runs. Deleted rows are trimmed too: they take the space all
//! the same. Every statement reads or writes a bounded number of rows, each write in a
//! transaction of its own with a statement timeout and a lock timeout. Where each table's walk
//! got to is kept in the cache under Node's keys; a walk that reaches a table's end records it
//! as a `DataMigrations` row, as Node does, and the table is not walked again.

use crate::catalog::JobExecutionResult;
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use serde_json::{json, Value};
use sqlx::postgres::{PgArguments, PgRow};
use sqlx::query::Query;
use sqlx::{PgPool, Postgres, Row};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

/// A table whose rows keep the check of a state change, as Postgres names it (Node's
/// `StoredLogTable`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StoredLogTable {
    /// `IncidentStateTimeline.stateChangeLog`.
    IncidentStateTimeline,
    /// `AlertStateTimeline.stateChangeLog`.
    AlertStateTimeline,
    /// `Alert.createdStateLog`.
    Alert,
    /// `Incident.createdStateLog`.
    Incident,
    /// `MonitorStatusTimeline.statusChangeLog`.
    MonitorStatusTimeline,
}

/// Where a row finds the series it is about (Node's `SERIES_FINGERPRINT_SOURCES`).
#[derive(Debug, Clone, Copy)]
struct SeriesSource {
    /// The table holding `seriesFingerprint`: the row's own, or the one joined.
    record_table: &'static str,
    /// The row's column naming that record; none when it is the row itself.
    record_id_column: Option<&'static str>,
}

impl StoredLogTable {
    /// The table's name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::IncidentStateTimeline => "IncidentStateTimeline",
            Self::AlertStateTimeline => "AlertStateTimeline",
            Self::Alert => "Alert",
            Self::Incident => "Incident",
            Self::MonitorStatusTimeline => "MonitorStatusTimeline",
        }
    }

    /// The column the table keeps the check in (Node's `STORED_LOG_COLUMNS`).
    pub const fn column(self) -> &'static str {
        match self {
            Self::IncidentStateTimeline | Self::AlertStateTimeline => "stateChangeLog",
            Self::Alert | Self::Incident => "createdStateLog",
            Self::MonitorStatusTimeline => "statusChangeLog",
        }
    }

    /// The column the aged walk goes by (Node's `AGED_CHECK_TIME_COLUMNS`): when the state or
    /// the status began, when the incident was declared, when the alert was created.
    pub const fn age_column(self) -> &'static str {
        match self {
            Self::IncidentStateTimeline
            | Self::AlertStateTimeline
            | Self::MonitorStatusTimeline => "startsAt",
            Self::Alert => "createdAt",
            Self::Incident => "declaredAt",
        }
    }

    /// Where the row finds its series: the record's own `seriesFingerprint`, or its alert's or
    /// its incident's. A monitor status change is about the whole monitor.
    const fn series_source(self) -> Option<SeriesSource> {
        match self {
            Self::AlertStateTimeline => Some(SeriesSource {
                record_table: "Alert",
                record_id_column: Some("alertId"),
            }),
            Self::Alert => Some(SeriesSource {
                record_table: "Alert",
                record_id_column: None,
            }),
            Self::IncidentStateTimeline => Some(SeriesSource {
                record_table: "Incident",
                record_id_column: Some("incidentId"),
            }),
            Self::Incident => Some(SeriesSource {
                record_table: "Incident",
                record_id_column: None,
            }),
            Self::MonitorStatusTimeline => None,
        }
    }
}

impl fmt::Display for StoredLogTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The order the screenshot and aged walks go through the tables: the biggest first, as the
/// installation of #6903 measured them (Node's `STORED_LOG_TABLES`).
pub const STORED_LOG_TABLES: [StoredLogTable; 5] = [
    StoredLogTable::IncidentStateTimeline,
    StoredLogTable::AlertStateTimeline,
    StoredLogTable::Alert,
    StoredLogTable::Incident,
    StoredLogTable::MonitorStatusTimeline,
];

/// The order the oversized walk goes through the tables: the biggest first, as #9189
/// measured them (Node's `OVERSIZED_CHECK_TABLES`).
pub const OVERSIZED_CHECK_TABLES: [StoredLogTable; 5] = [
    StoredLogTable::AlertStateTimeline,
    StoredLogTable::Alert,
    StoredLogTable::IncidentStateTimeline,
    StoredLogTable::Incident,
    StoredLogTable::MonitorStatusTimeline,
];

/// How much a run may read and write: Node's limits by default, smaller ones in tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredCheckLimits {
    /// What a run may spend starting work (`CLEAR_TIME_BUDGET_MS`, `TRIM_TIME_BUDGET_MS`).
    pub time_budget: StdDuration,
    /// Rows one page of a walk covers, at most.
    pub scan_page_size: i64,
    /// Logs the screenshot walk reads at a time, at most.
    pub read_batch_size: usize,
    /// And at most this much of them, as stored; a bigger one is read alone.
    pub read_batch_max_stored_bytes: i64,
    /// The most a log with screenshots may be stored at to be read into this process;
    /// Postgres clears a bigger one's screenshots itself.
    pub read_max_stored_bytes: i64,
    /// How long one statement may take in Postgres, on its transaction alone.
    pub statement_timeout_ms: u64,
    /// How long one statement may wait for a row's lock, on its transaction alone.
    pub lock_timeout_ms: u64,
}

impl Default for StoredCheckLimits {
    fn default() -> Self {
        Self {
            time_budget: StdDuration::from_secs(10 * 60),
            scan_page_size: 1000,
            read_batch_size: 10,
            read_batch_max_stored_bytes: 32 * 1024 * 1024,
            read_max_stored_bytes: 32 * 1024 * 1024,
            statement_timeout_ms: 30 * 1000,
            lock_timeout_ms: 3 * 1000,
        }
    }
}

/// Postgres errors that say a statement went past what the database allows it: its statement
/// timeout (`query_canceled`), or the memory the backend has (`out_of_memory`,
/// `program_limit_exceeded`).
pub const DATABASE_LIMIT_ERROR_CODES: [&str; 3] = ["57014", "53200", "54000"];

/// How long the cache keeps where a walk got to (`CURSOR_EXPIRES_IN_DAYS`).
const CURSOR_TTL: StdDuration = StdDuration::from_secs(30 * 24 * 60 * 60);

/// Where a Synthetic monitor's runs are kept in a check, and what a run whose screenshots
/// were left out says.
const SYNTHETIC_RUNS_FIELD: &str = "syntheticMonitorResponse";
const SCREENSHOTS_FIELD: &str = "screenshots";
const SCREENSHOTS_OMITTED_FIELD: &str = "areScreenshotsOmitted";
/// Deep enough for any check kept, shallow enough to bound the walk.
const SCREENSHOTS_MAX_DEPTH: usize = 12;

/// Where a log keeps a Synthetic run's screenshots, for Postgres to look: a non-empty object
/// under "screenshots", in a run of a "syntheticMonitorResponse" at any depth. Lax, so a list
/// of runs and a lone run both match - wider than [`leave_out_screenshots`], never narrower -
/// and a Custom Code script's own "screenshots" key does not.
pub const SCREENSHOTS_JSON_PATH: &str = r#"lax $.**.syntheticMonitorResponse[*] ? (@.type() == "object").screenshots ? (@.type() == "object" && exists (@.*))"#;

/// The screenshot walk's names (`StoredLogScreenshots`).
const SCREENSHOTS_CURSOR_NAMESPACE: &str = "clear-stored-log-screenshots";
const SCREENSHOTS_DONE_MARKER_PREFIX: &str = "ClearStoredLogScreenshots:";
/// The stored size from which a row's log is read: a log under 4 KB can hold no more than a
/// few kilobytes of screenshots, and is left as it is.
const SCREENSHOTS_CANDIDATE_MIN_STORED_BYTES: i64 = 4 * 1024;

/// The oversized walk's names (`OversizedStoredChecks`).
const OVERSIZED_CURSOR_NAMESPACE: &str = "trim-oversized-stored-checks";
const OVERSIZED_DONE_MARKER_PREFIX: &str = "TrimOversizedStoredChecks:";
/// The most a stored check may take (`STORED_CHECK_MAX_SIZE_IN_BYTES`): a check stored at
/// this size or more is past it.
pub const STORED_CHECK_MAX_SIZE_IN_BYTES: i64 = 256 * 1024;
/// A trimmed check still past the limit keeps its top-level fields of this size or less.
const OVERSIZED_SMALL_FIELD_MAX_BYTES: i64 = 16 * 1024;
/// What a record about the whole monitor has as its series (`WholeMonitorFingerprint`).
const WHOLE_MONITOR_FINGERPRINT: &str = "__all__";
/// Says how the row was trimmed, beside `isEvidenceTruncated`.
pub const TRIMMED_BY_CLEANUP_FIELD: &str = "evidenceTrimmedByCleanup";
const TRIMMED_BY_CLEANUP_NOTE: &str = "This check was stored before stored checks were limited in size, and was trimmed afterwards: it kept the series this record is about, if any, and the evaluation's other fields, not every series of the evaluation.";

/// The aged walk's names (`AgedStoredChecks`).
const AGED_CURSOR_NAMESPACE: &str = "trim-aged-stored-checks";
/// The stored size from which a check is trimmed for its age.
const AGED_CANDIDATE_MIN_STORED_BYTES: i64 = 8 * 1024;
/// The most a trimmed check's JSON may take, markers included, less what the markers take.
const AGED_KEPT_FIELDS_MAX_BYTES: i64 = 16 * 1024 - 1024;
/// Says why a check was trimmed, beside `isEvidenceTruncated`.
pub const TRIMMED_FOR_AGE_FIELD: &str = "evidenceTrimmedForAge";
const TRIMMED_FOR_AGE_NOTE: &str = "This check was kept in full for keptInFullForDays days and then trimmed to its summary: its evaluation summary and its smaller fields. removedFields lists the fields that went.";
/// The id below every other: a cursor at the cutoff, before any row of it.
const ZERO_UUID: Uuid = Uuid::nil();
/// How long OneUptime Cloud keeps a check in full, whatever `GlobalConfig` says.
const CLOUD_FULL_CHECK_RETENTION_IN_DAYS: i64 = 90;
/// The shortest length a server may keep checks in full for (the first of the choices).
const FULL_CHECK_RETENTION_SHORTEST_IN_DAYS: i64 = 30;
/// The length that keeps every check in full: stored as empty.
const KEEP_EVERY_CHECK_IN_FULL: i64 = 0;

// ---------------------------------------------------------------------------------------------
// Statements
// ---------------------------------------------------------------------------------------------

/// A statement's parameter, as Node passes it.
#[derive(Debug, Clone)]
enum Param {
    Text(String),
    Int(i64),
    Uuid(Uuid),
    Uuids(Vec<Uuid>),
}

/// Collects a statement's parameters, numbering them as Postgres does.
#[derive(Debug, Default)]
struct Params(Vec<Param>);

impl Params {
    fn add(&mut self, param: Param) -> String {
        self.0.push(param);
        format!("${}", self.0.len())
    }
}

/// One statement: its SQL, made from fixed table and column names only, and its parameters.
#[derive(Debug)]
struct Statement {
    sql: String,
    params: Vec<Param>,
}

impl Statement {
    fn query(&self) -> Query<'static, Postgres, PgArguments> {
        let mut query = sqlx::query(sqlx::AssertSqlSafe(self.sql.clone()));
        for param in &self.params {
            query = match param {
                Param::Text(value) => query.bind(value.clone()),
                Param::Int(value) => query.bind(*value),
                Param::Uuid(value) => query.bind(*value),
                Param::Uuids(values) => query.bind(values.clone()),
            };
        }
        query
    }
}

fn to_positive_count(value: i64) -> i64 {
    value.max(1)
}

/// Runs a statement that reads a bounded number of rows, on the pool.
async fn run_query(pool: &PgPool, statement: &Statement) -> Result<Vec<PgRow>, sqlx::Error> {
    statement.query().fetch_all(pool).await
}

/// Runs one statement in a transaction of its own, with a statement timeout and a lock timeout
/// set on that transaction alone; committed straight away (Node's `runInOwnTransaction`).
async fn run_in_own_transaction(
    pool: &PgPool,
    statement: &Statement,
    limits: &StoredCheckLimits,
) -> Result<Vec<PgRow>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SET LOCAL statement_timeout = {}",
        limits.statement_timeout_ms.max(1)
    )))
    .execute(&mut *tx)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SET LOCAL lock_timeout = {}",
        limits.lock_timeout_ms.max(1)
    )))
    .execute(&mut *tx)
    .await?;
    let rows = statement.query().fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(rows)
}

/// Was this error Postgres saying a statement went past what it allows?
pub fn is_over_database_limits(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|db| db.code())
        .is_some_and(|code| DATABASE_LIMIT_ERROR_CODES.contains(&code.as_ref()))
}

fn read_id(row: &PgRow, column: &str) -> Option<Uuid> {
    row.try_get::<Option<String>, _>(column)
        .ok()
        .flatten()
        .and_then(|id| Uuid::parse_str(&id).ok())
}

fn read_stored_bytes(row: &PgRow) -> Option<i64> {
    row.try_get::<Option<i32>, _>("storedBytes")
        .ok()
        .flatten()
        .map(i64::from)
}

/// A size as a person reads it in a log line - 512 KB, 3.4 MB, 2.1 GB - the figure kept with
/// its unit (Node's `formatStoredBytes`).
pub fn format_stored_bytes(bytes: i64) -> String {
    let kilobytes = bytes as f64 / 1024.0;
    if kilobytes < 1024.0 {
        return format!("{}\u{a0}KB", kilobytes.round());
    }
    let megabytes = kilobytes / 1024.0;
    if megabytes < 1024.0 {
        return format!("{megabytes:.1}\u{a0}MB");
    }
    format!("{:.1}\u{a0}GB", megabytes / 1024.0)
}

fn plural<'a>(count: u64, one: &'a str, many: &'a str) -> &'a str {
    if count == 1 {
        one
    } else {
        many
    }
}

/// When a run must stop starting work: its own budget spent, or its deadline passed (its time
/// limit, or its lock lost).
#[derive(Debug)]
struct RunClock<'a> {
    started: Instant,
    budget: StdDuration,
    deadline: &'a JobDeadline,
}

impl<'a> RunClock<'a> {
    fn start(budget: StdDuration, deadline: &'a JobDeadline) -> Self {
        Self {
            started: Instant::now(),
            budget,
            deadline,
        }
    }

    fn is_out_of_time(&self) -> bool {
        self.started.elapsed() >= self.budget || self.deadline.has_passed()
    }
}

// ---------------------------------------------------------------------------------------------
// Where a walk got to, and which tables are done
// ---------------------------------------------------------------------------------------------

/// The key Node's `GlobalCache` keeps `table`'s cursor of `namespace` under.
fn cursor_key(namespace: &str, table: StoredLogTable) -> String {
    format!("{namespace}-{}", table.name())
}

/// What the cache keeps of where a table's walk got to; none when it cannot be read.
async fn read_cursor_text(
    deps: &ExecutorDeps,
    walk: &str,
    namespace: &str,
    table: StoredLogTable,
    start: &str,
) -> Option<String> {
    match deps.cache.get(&cursor_key(namespace, table)).await {
        Ok(text) => text,
        Err(error) => {
            tracing::debug!(
                error = %error,
                "{walk}: where the walk of {table} got to could not be read from the cache; it starts at {start}."
            );
            None
        }
    }
}

/// Keeps where a table's walk got to, as far as the cache allows.
async fn save_cursor_text(
    deps: &ExecutorDeps,
    walk: &str,
    namespace: &str,
    table: StoredLogTable,
    text: String,
    start: &str,
) {
    if let Err(error) = deps
        .cache
        .set(&cursor_key(namespace, table), text, CURSOR_TTL)
        .await
    {
        tracing::debug!(
            error = %error,
            "{walk}: where the walk of {table} got to could not be kept in the cache; the next walk starts at {start}."
        );
    }
}

/// Forgets where a finished walk got to, so a walk asked for again (its `DataMigrations` row
/// deleted) starts at the beginning.
async fn forget_cursor(deps: &ExecutorDeps, walk: &str, namespace: &str, table: StoredLogTable) {
    if let Err(error) = deps.cache.delete(&cursor_key(namespace, table)).await {
        tracing::debug!(
            error = %error,
            "{walk}: where the finished walk of {table} got to could not be removed from the cache."
        );
    }
}

/// The tables whose walk is done: one read of their `DataMigrations` rows.
async fn read_done_tables(
    pool: &PgPool,
    prefix: &str,
    tables: &[StoredLogTable],
) -> Result<HashSet<StoredLogTable>, sqlx::Error> {
    let names: Vec<String> = tables
        .iter()
        .map(|table| format!("{prefix}{}", table.name()))
        .collect();
    let done: Vec<String> = sqlx::query_scalar(
        r#"SELECT DISTINCT m."name" AS "name"
           FROM "DataMigrations" m
           WHERE m."name" = ANY($1::text[])
             AND m."executed" = true
             AND m."deletedAt" IS NULL"#,
    )
    .bind(&names)
    .fetch_all(pool)
    .await?;
    let done: HashSet<String> = done.into_iter().collect();
    Ok(tables
        .iter()
        .copied()
        .filter(|table| done.contains(&format!("{prefix}{}", table.name())))
        .collect())
}

/// Records a table's walk as done, as the data migration runner records a migration: a
/// `DataMigrations` row, by name.
async fn mark_table_done(
    pool: &PgPool,
    prefix: &str,
    table: StoredLogTable,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "DataMigrations"
               ("_id", "createdAt", "updatedAt", "version", "name", "executed", "executedAt")
           SELECT $1, NOW(), NOW(), 1, $2, TRUE, NOW()
           WHERE NOT EXISTS (
               SELECT 1 FROM "DataMigrations"
               WHERE "name" = $2 AND "executed" = TRUE AND "deletedAt" IS NULL
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(format!("{prefix}{}", table.name()))
    .execute(pool)
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Walking a table by "_id" (the screenshot and the oversized walks)
// ---------------------------------------------------------------------------------------------

/// Where a page that starts after `after` ends: its `page_size`-th row by "_id", or no row
/// when fewer are left - the page then runs to the table's end. Read from the primary key
/// alone.
fn page_end_by_id(table: StoredLogTable, after: Option<Uuid>, page_size: i64) -> Statement {
    let mut params = Params::default();
    let filter = after
        .map(|after| {
            format!(
                "\nWHERE t.\"_id\" > {}::uuid",
                params.add(Param::Uuid(after))
            )
        })
        .unwrap_or_default();
    let offset = params.add(Param::Int(to_positive_count(page_size) - 1));
    Statement {
        sql: format!(
            "SELECT t.\"_id\"::text AS \"id\"\nFROM \"{}\" t{filter}\nORDER BY t.\"_id\" ASC\nOFFSET {offset}\nLIMIT 1",
            table.name()
        ),
        params: params.0,
    }
}

/// The rows of one page - after `after`, up to and with `through` - whose log is stored at
/// `min_stored_bytes` or more, in "_id" order, with the size each is stored at.
/// `pg_column_size` reads that size from the row, not the log.
fn page_candidates_by_id(
    table: StoredLogTable,
    after: Option<Uuid>,
    through: Option<Uuid>,
    min_stored_bytes: i64,
) -> Statement {
    let column = table.column();
    let mut params = Params::default();
    let mut filters = Vec::new();
    if let Some(after) = after {
        filters.push(format!(
            "t.\"_id\" > {}::uuid",
            params.add(Param::Uuid(after))
        ));
    }
    if let Some(through) = through {
        filters.push(format!(
            "t.\"_id\" <= {}::uuid",
            params.add(Param::Uuid(through))
        ));
    }
    filters.push(format!("t.\"{column}\" IS NOT NULL"));
    filters.push(format!(
        "pg_column_size(t.\"{column}\") >= {}",
        params.add(Param::Int(to_positive_count(min_stored_bytes)))
    ));
    Statement {
        sql: format!(
            "SELECT t.\"_id\"::text AS \"id\", pg_column_size(t.\"{column}\") AS \"storedBytes\"\nFROM \"{}\" t\nWHERE {}\nORDER BY t.\"_id\" ASC",
            table.name(),
            filters.join("\n  AND ")
        ),
        params: params.0,
    }
}

/// A row whose check is stored at the walk's threshold or more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Candidate {
    id: Uuid,
    stored_bytes: i64,
}

fn read_candidates(rows: &[PgRow]) -> Vec<Candidate> {
    rows.iter()
        .filter_map(|row| {
            read_id(row, "id").map(|id| Candidate {
                id,
                stored_bytes: read_stored_bytes(row).unwrap_or(0),
            })
        })
        .collect()
}

/// One page of an "_id" walk: where it ends (none: at the table's end), and its candidates.
async fn read_page_by_id(
    pool: &PgPool,
    table: StoredLogTable,
    after: Option<Uuid>,
    page_size: i64,
    min_stored_bytes: i64,
) -> Result<(Option<Uuid>, Vec<Candidate>), HandlerError> {
    let end_rows = run_query(pool, &page_end_by_id(table, after, page_size))
        .await
        .map_err(failed)?;
    let page_end = end_rows.first().and_then(|row| read_id(row, "id"));
    if !end_rows.is_empty() && page_end.is_none() {
        return Err(HandlerError::Failed(format!(
            "The end of a page of {table} could not be read."
        )));
    }
    let candidates = read_candidates(
        &run_query(
            pool,
            &page_candidates_by_id(table, after, page_end, min_stored_bytes),
        )
        .await
        .map_err(failed)?,
    );
    Ok((page_end, candidates))
}

// ---------------------------------------------------------------------------------------------
// Monitor:ClearStoredLogScreenshots
// ---------------------------------------------------------------------------------------------

/// Whether a Synthetic run's screenshots hold anything: a name with an image.
fn run_has_screenshots(run: &Value) -> bool {
    run.get(SCREENSHOTS_FIELD)
        .and_then(Value::as_object)
        .is_some_and(|screenshots| !screenshots.is_empty())
}

/// Whether a log carries a Synthetic monitor's screenshots anywhere (Node's
/// `StateChangeLogScreenshots.hasAny`).
fn has_screenshots(value: &Value, depth: usize) -> bool {
    if depth > SCREENSHOTS_MAX_DEPTH {
        return false;
    }
    match value {
        Value::Array(items) => items.iter().any(|item| has_screenshots(item, depth + 1)),
        Value::Object(object) => object.iter().any(|(key, child)| {
            let runs = child.as_array().filter(|_| key == SYNTHETIC_RUNS_FIELD);
            runs.is_some_and(|runs| runs.iter().any(run_has_screenshots))
                || has_screenshots(child, depth + 1)
        }),
        _ => false,
    }
}

fn copy_without_screenshots(value: &Value, depth: usize) -> Value {
    if depth > SCREENSHOTS_MAX_DEPTH {
        return value.clone();
    }
    match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| copy_without_screenshots(item, depth + 1))
                .collect(),
        ),
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(key, child)| {
                    let copy = match child {
                        Value::Array(runs) if key == SYNTHETIC_RUNS_FIELD => Value::Array(
                            runs.iter()
                                .map(|run| run_without_screenshots(run, depth + 2))
                                .collect(),
                        ),
                        _ => copy_without_screenshots(child, depth + 1),
                    };
                    (key.clone(), copy)
                })
                .collect(),
        ),
        _ => value.clone(),
    }
}

/// One Synthetic run, its screenshots left out when it had some.
fn run_without_screenshots(run: &Value, depth: usize) -> Value {
    let mut copy = copy_without_screenshots(run, depth);
    if let (true, Value::Object(fields)) = (run_has_screenshots(run), &mut copy) {
        fields.remove(SCREENSHOTS_FIELD);
        fields.insert(SCREENSHOTS_OMITTED_FIELD.to_string(), json!(true));
    }
    copy
}

/// The log as a state change keeps it (Node's `StateChangeLogScreenshots.leaveOut`): a copy
/// without a Synthetic monitor's screenshots, each run that had some saying so, or none when
/// the log has none to leave out.
pub fn leave_out_screenshots(log: &Value) -> Option<Value> {
    (log.is_object() && has_screenshots(log, 0)).then(|| copy_without_screenshots(log, 0))
}

/// What one read batch did with each of its rows.
#[derive(Debug, Clone, Copy, Default)]
struct ScreenshotOutcome {
    /// Its log was read into this process: it holds screenshots, by Postgres.
    is_read: bool,
    /// It holds screenshots, or may, but is too big to read: logged and left as it is.
    is_too_big_to_read: bool,
    /// Its screenshots were cleared.
    is_cleared: bool,
    /// Reading or writing it failed: logged, and tried again next run.
    is_failed: bool,
}

/// What the screenshot walk did in a run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredLogScreenshotsSummary {
    /// Tables whose walk the run worked on, the failed ones among them.
    pub tables: u64,
    /// Logs read into this process: those that hold screenshots.
    pub rows_read: u64,
    /// Logs too big to read: logged and left as they are.
    pub rows_too_big_to_read: u64,
    /// Logs whose screenshots were cleared.
    pub rows_cleared: u64,
    /// What those logs took as stored, before.
    pub stored_bytes_cleared: i64,
    /// Rows that failed: logged, and tried again next run.
    pub failed_rows: u64,
    /// Tables whose walk failed this run: logged, and tried again next run.
    pub failed_tables: u64,
    /// Tables whose walk reached its end this run: never walked again.
    pub finished_tables: Vec<StoredLogTable>,
    /// The time budget ran out before every table was done.
    pub is_cut_short: bool,
    /// Every table was done before the run: it read nothing else.
    pub is_every_table_done: bool,
}

#[derive(Debug, Default)]
struct ScreenshotTableResult {
    rows_read: u64,
    rows_too_big_to_read: u64,
    rows_cleared: u64,
    stored_bytes_cleared: i64,
    failed_rows: u64,
    is_finished: bool,
    is_cut_short: bool,
}

const SCREENSHOTS_WALK: &str = "Stored log screenshots";

/// The rows of `ids` whose log holds a Synthetic run's screenshots, as Postgres finds them:
/// each with the size it is stored at and, when that is `max_stored_bytes` or less, the log as
/// text. Every other log stays in Postgres.
fn read_logs_statement(table: StoredLogTable, ids: Vec<Uuid>, max_stored_bytes: i64) -> Statement {
    let column = table.column();
    Statement {
        sql: format!(
            "SELECT t.\"_id\"::text AS \"id\", pg_column_size(t.\"{column}\") AS \"storedBytes\",
  CASE WHEN pg_column_size(t.\"{column}\") <= $3 THEN t.\"{column}\"::text END AS \"log\"
FROM \"{table}\" t
WHERE t.\"_id\" = ANY($1::uuid[])
  AND t.\"{column}\" IS NOT NULL
  AND jsonb_path_exists(t.\"{column}\", $2::jsonpath, '{{}}'::jsonb, true)",
            table = table.name()
        ),
        params: vec![
            Param::Uuids(ids),
            Param::Text(SCREENSHOTS_JSON_PATH.to_string()),
            Param::Int(to_positive_count(max_stored_bytes)),
        ],
    }
}

/// One row's log, without its screenshots: that column alone, by the row's id, and only if it
/// is still stored at the size it was read at.
fn clear_log_statement(
    table: StoredLogTable,
    id: Uuid,
    log: &Value,
    read_stored_bytes: i64,
) -> Statement {
    let column = table.column();
    Statement {
        sql: format!(
            "UPDATE \"{table}\" t
SET \"{column}\" = $2::jsonb
WHERE t.\"_id\" = $1::uuid
  AND pg_column_size(t.\"{column}\") = $3
RETURNING t.\"_id\"::text AS \"id\"",
            table = table.name()
        ),
        params: vec![
            Param::Uuid(id),
            Param::Text(log.to_string()),
            Param::Int(read_stored_bytes),
        ],
    }
}

/// One row's log, stored too big to read here, without the screenshots of its top-level runs
/// (where a check keeps them), cleared by Postgres by the same rule; written only when such a
/// run is there, and only while the log is stored at the size it was read at.
fn clear_log_in_database_statement(
    table: StoredLogTable,
    id: Uuid,
    read_stored_bytes: i64,
) -> Statement {
    const TEMPLATE: &str = r#"UPDATE "__TABLE__" t
SET "__COLUMN__" = jsonb_set(t."__COLUMN__", '{syntheticMonitorResponse}', (
  SELECT jsonb_agg(
    CASE WHEN __HAS_SCREENSHOTS__
      THEN (r."run" - 'screenshots') || '{"areScreenshotsOmitted": true}'::jsonb
      ELSE r."run"
    END ORDER BY r."n")
  FROM jsonb_array_elements(__RUNS__) WITH ORDINALITY AS r("run", "n")
))
WHERE t."_id" = $1::uuid
  AND pg_column_size(t."__COLUMN__") = $2
  AND jsonb_typeof(__RUNS__) = 'array'
  AND EXISTS (
    SELECT 1 FROM jsonb_array_elements(__RUNS__) AS r("run")
    WHERE __HAS_SCREENSHOTS__
  )
RETURNING t."_id"::text AS "id", pg_column_size(t."__COLUMN__") AS "storedBytes""#;
    let column = table.column();
    Statement {
        sql: TEMPLATE
            .replace(
                "__HAS_SCREENSHOTS__",
                r#"jsonb_typeof(r."run"->'screenshots') = 'object' AND r."run"->'screenshots' <> '{}'::jsonb"#,
            )
            .replace("__RUNS__", &format!("t.\"{column}\"->'syntheticMonitorResponse'"))
            .replace("__TABLE__", table.name())
            .replace("__COLUMN__", column),
        params: vec![Param::Uuid(id), Param::Int(read_stored_bytes)],
    }
}

/// A page's rows split into read batches, in order: at most `max_rows` each, and at most
/// `max_stored_bytes` of them - a row bigger than that alone.
fn to_read_batches(
    candidates: &[Candidate],
    max_rows: usize,
    max_stored_bytes: i64,
) -> Vec<Vec<Candidate>> {
    let max_rows = max_rows.max(1);
    let mut batches = Vec::new();
    let mut batch: Vec<Candidate> = Vec::new();
    let mut batch_bytes: i64 = 0;
    for candidate in candidates {
        if !batch.is_empty()
            && (batch.len() >= max_rows
                || batch_bytes.saturating_add(candidate.stored_bytes) > max_stored_bytes)
        {
            batches.push(std::mem::take(&mut batch));
            batch_bytes = 0;
        }
        batch.push(*candidate);
        batch_bytes = batch_bytes.saturating_add(candidate.stored_bytes);
    }
    if !batch.is_empty() {
        batches.push(batch);
    }
    batches
}

/// The screenshot walk of every table not done yet, in turn, as far as the time budget - and
/// the job's deadline - go (Node's `StoredLogScreenshots.run`). One table's failure is logged
/// and the rest go on: it is tried again next run.
pub async fn run_stored_log_screenshots(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    limits: &StoredCheckLimits,
) -> Result<StoredLogScreenshotsSummary, HandlerError> {
    let clock = RunClock::start(limits.time_budget, deadline);
    let mut summary = StoredLogScreenshotsSummary::default();
    let done = read_done_tables(
        &deps.pool,
        SCREENSHOTS_DONE_MARKER_PREFIX,
        &STORED_LOG_TABLES,
    )
    .await
    .map_err(failed)?;
    let tables_left: Vec<StoredLogTable> = STORED_LOG_TABLES
        .into_iter()
        .filter(|table| !done.contains(table))
        .collect();
    if tables_left.is_empty() {
        summary.is_every_table_done = true;
        return Ok(summary);
    }
    for table in tables_left {
        if clock.is_out_of_time() {
            summary.is_cut_short = true;
            return Ok(summary);
        }
        summary.tables += 1;
        match clear_table(deps, table, limits, &clock).await {
            Ok(result) => {
                summary.rows_read += result.rows_read;
                summary.rows_too_big_to_read += result.rows_too_big_to_read;
                summary.rows_cleared += result.rows_cleared;
                summary.stored_bytes_cleared += result.stored_bytes_cleared;
                summary.failed_rows += result.failed_rows;
                if result.is_finished {
                    summary.finished_tables.push(table);
                }
                if result.is_cut_short {
                    summary.is_cut_short = true;
                    return Ok(summary);
                }
            }
            Err(error) => {
                summary.failed_tables += 1;
                tracing::error!(
                    error = %error,
                    "{SCREENSHOTS_WALK}: clearing the screenshots kept in {table}.{} failed. It is tried again next run, from where its walk got to.",
                    table.column()
                );
            }
        }
    }
    Ok(summary)
}

/// One table's walk, from where it got to, a page at a time, until it reaches the table's end
/// (then the table is marked done), or the time budget runs out, or a row fails: then where
/// it got to is kept, and the next run starts there.
async fn clear_table(
    deps: &ExecutorDeps,
    table: StoredLogTable,
    limits: &StoredCheckLimits,
    clock: &RunClock<'_>,
) -> Result<ScreenshotTableResult, HandlerError> {
    let mut result = ScreenshotTableResult::default();
    let mut cursor = read_cursor_text(
        deps,
        SCREENSHOTS_WALK,
        SCREENSHOTS_CURSOR_NAMESPACE,
        table,
        "the beginning",
    )
    .await
    .and_then(|text| Uuid::parse_str(&text).ok());

    loop {
        if clock.is_out_of_time() {
            result.is_cut_short = true;
            return Ok(result);
        }
        let (page_end, candidates) = read_page_by_id(
            &deps.pool,
            table,
            cursor,
            limits.scan_page_size,
            SCREENSHOTS_CANDIDATE_MIN_STORED_BYTES,
        )
        .await?;

        // The last row every row up to which is done: the walk keeps it when it stops inside
        // the page.
        let mut done_through = cursor;
        let mut has_failed = false;
        let mut is_cut_short = false;
        for batch in to_read_batches(
            &candidates,
            limits.read_batch_size,
            limits.read_batch_max_stored_bytes,
        ) {
            if clock.is_out_of_time() {
                is_cut_short = true;
                break;
            }
            for (candidate, outcome) in clear_batch(&deps.pool, table, &batch, limits).await {
                if outcome.is_read {
                    result.rows_read += 1;
                }
                if outcome.is_too_big_to_read {
                    result.rows_too_big_to_read += 1;
                }
                if outcome.is_cleared {
                    result.rows_cleared += 1;
                    result.stored_bytes_cleared += candidate.stored_bytes;
                }
                if outcome.is_failed {
                    result.failed_rows += 1;
                    has_failed = true;
                } else if !has_failed {
                    done_through = Some(candidate.id);
                }
            }
        }

        if has_failed || is_cut_short {
            if let Some(done_through) = done_through.filter(|id| Some(*id) != cursor) {
                save_cursor_text(
                    deps,
                    SCREENSHOTS_WALK,
                    SCREENSHOTS_CURSOR_NAMESPACE,
                    table,
                    done_through.to_string(),
                    "the beginning",
                )
                .await;
            }
            result.is_cut_short = is_cut_short;
            return Ok(result);
        }

        let Some(page_end) = page_end else {
            mark_table_done(&deps.pool, SCREENSHOTS_DONE_MARKER_PREFIX, table)
                .await
                .map_err(failed)?;
            forget_cursor(deps, SCREENSHOTS_WALK, SCREENSHOTS_CURSOR_NAMESPACE, table).await;
            result.is_finished = true;
            return Ok(result);
        };
        cursor = Some(page_end);
        save_cursor_text(
            deps,
            SCREENSHOTS_WALK,
            SCREENSHOTS_CURSOR_NAMESPACE,
            table,
            page_end.to_string(),
            "the beginning",
        )
        .await;
    }
}

/// One read batch: Postgres looks in each row's log for screenshots, and only a log that holds
/// some is read here, judged by [`leave_out_screenshots`] and, when it changes, written back
/// without them. A read that goes past what Postgres allows one statement is asked again a
/// row at a time, and a row that still does is left as it is; a read that fails otherwise
/// fails the batch's rows, logged once.
async fn clear_batch(
    pool: &PgPool,
    table: StoredLogTable,
    candidates: &[Candidate],
    limits: &StoredCheckLimits,
) -> Vec<(Candidate, ScreenshotOutcome)> {
    match read_logs(pool, table, candidates, limits).await {
        Ok(found) => clear_found(pool, table, candidates, found, limits).await,
        Err(error) if is_over_database_limits(&error) && candidates.len() > 1 => {
            // Each row alone, so one row past the limits does not hold up the rest.
            let mut outcomes = Vec::with_capacity(candidates.len());
            for candidate in candidates {
                let alone = std::slice::from_ref(candidate);
                match read_logs(pool, table, alone, limits).await {
                    Ok(found) => {
                        outcomes.extend(clear_found(pool, table, alone, found, limits).await)
                    }
                    Err(error) => outcomes.extend(read_failed(table, alone, &error)),
                }
            }
            outcomes
        }
        Err(error) => read_failed(table, candidates, &error),
    }
}

/// What a read that failed leaves of its rows: too big to look through, when Postgres could
/// not within its limits; failed, to be tried again next run, otherwise.
fn read_failed(
    table: StoredLogTable,
    candidates: &[Candidate],
    error: &sqlx::Error,
) -> Vec<(Candidate, ScreenshotOutcome)> {
    let ids = candidates
        .iter()
        .map(|candidate| candidate.id.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let column = table.column();
    let outcome = if is_over_database_limits(error) {
        tracing::warn!(
            "{SCREENSHOTS_WALK}: {table}.{column} of row {ids} could not be looked through within the database's limits, so it is left as it is."
        );
        ScreenshotOutcome {
            is_too_big_to_read: true,
            ..ScreenshotOutcome::default()
        }
    } else {
        tracing::error!(
            error = %error,
            "{SCREENSHOTS_WALK}: reading {table}.{column} of rows {ids} failed. They are tried again next run."
        );
        ScreenshotOutcome {
            is_failed: true,
            ..ScreenshotOutcome::default()
        }
    };
    candidates
        .iter()
        .map(|candidate| (*candidate, outcome))
        .collect()
}

/// A row of the read: the size its log is stored at, and the log as text when it was small
/// enough to read.
type FoundLog = (Option<i64>, Option<String>);

async fn read_logs(
    pool: &PgPool,
    table: StoredLogTable,
    candidates: &[Candidate],
    limits: &StoredCheckLimits,
) -> Result<HashMap<Uuid, FoundLog>, sqlx::Error> {
    let statement = read_logs_statement(
        table,
        candidates.iter().map(|candidate| candidate.id).collect(),
        limits.read_max_stored_bytes,
    );
    let rows = run_in_own_transaction(pool, &statement, limits).await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let id = read_id(row, "id")?;
            let log = row.try_get::<Option<String>, _>("log").ok().flatten();
            Some((id, (read_stored_bytes(row), log)))
        })
        .collect())
}

async fn clear_found(
    pool: &PgPool,
    table: StoredLogTable,
    candidates: &[Candidate],
    mut found: HashMap<Uuid, FoundLog>,
    limits: &StoredCheckLimits,
) -> Vec<(Candidate, ScreenshotOutcome)> {
    let column = table.column();
    let mut outcomes = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        // No screenshots, by Postgres - or deleted, or emptied, since the page was read:
        // nothing to clear, and nothing read.
        let Some((stored_bytes, text)) = found.remove(&candidate.id) else {
            outcomes.push((*candidate, ScreenshotOutcome::default()));
            continue;
        };
        // Screenshots, but stored too big to read here: Postgres clears them.
        let (Some(text), Some(stored_bytes)) = (text, stored_bytes) else {
            let read_stored_bytes = stored_bytes.unwrap_or(candidate.stored_bytes);
            outcomes.push((
                *candidate,
                clear_in_database(pool, table, candidate, read_stored_bytes, limits).await,
            ));
            continue;
        };
        let written = match serde_json::from_str::<Value>(&text) {
            Ok(log) => match leave_out_screenshots(&log) {
                // A log with no screenshots by the rule is left untouched.
                None => Ok(false),
                Some(without) => run_in_own_transaction(
                    pool,
                    &clear_log_statement(table, candidate.id, &without, stored_bytes),
                    limits,
                )
                .await
                .map(|rows| !rows.is_empty())
                .map_err(|error| error.to_string()),
            },
            Err(error) => Err(error.to_string()),
        };
        outcomes.push((
            *candidate,
            match written {
                // Not written: the log was rewritten since it was read, by someone else.
                Ok(is_cleared) => ScreenshotOutcome {
                    is_read: true,
                    is_cleared,
                    ..ScreenshotOutcome::default()
                },
                Err(error) => {
                    tracing::error!(
                        error = %error,
                        "{SCREENSHOTS_WALK}: clearing {table}.{column} of row {} failed. It is tried again next run.",
                        candidate.id
                    );
                    ScreenshotOutcome {
                        is_read: true,
                        is_failed: true,
                        ..ScreenshotOutcome::default()
                    }
                }
            },
        ));
        // One log's work at a time: let the rest of the process run.
        tokio::task::yield_now().await;
    }
    outcomes
}

/// One row whose log holds screenshots but is stored too big to read here: the screenshots of
/// its top-level runs cleared by Postgres. A log that keeps them elsewhere, or that Postgres
/// cannot rewrite within its limits, is logged and left as it is; any other failure is tried
/// again next run.
async fn clear_in_database(
    pool: &PgPool,
    table: StoredLogTable,
    candidate: &Candidate,
    read_stored_bytes: i64,
    limits: &StoredCheckLimits,
) -> ScreenshotOutcome {
    let column = table.column();
    let left_as_it_is = ScreenshotOutcome {
        is_too_big_to_read: true,
        ..ScreenshotOutcome::default()
    };
    match run_in_own_transaction(
        pool,
        &clear_log_in_database_statement(table, candidate.id, read_stored_bytes),
        limits,
    )
    .await
    {
        Ok(rows) if !rows.is_empty() => ScreenshotOutcome {
            is_cleared: true,
            ..ScreenshotOutcome::default()
        },
        Ok(_) => {
            tracing::warn!(
                "{SCREENSHOTS_WALK}: {table}.{column} of row {} holds screenshots but is stored at {}, too big to read, and keeps them where they cannot be cleared in the database (or changed since), so it is left as it is.",
                candidate.id,
                format_stored_bytes(read_stored_bytes)
            );
            left_as_it_is
        }
        Err(error) if is_over_database_limits(&error) => {
            tracing::warn!(
                "{SCREENSHOTS_WALK}: {table}.{column} of row {} holds screenshots but is stored at {}, too big to clear within the database's limits, so it is left as it is.",
                candidate.id,
                format_stored_bytes(read_stored_bytes)
            );
            left_as_it_is
        }
        Err(error) => {
            tracing::error!(
                error = %error,
                "{SCREENSHOTS_WALK}: clearing {table}.{column} of row {} in the database failed. It is tried again next run.",
                candidate.id
            );
            ScreenshotOutcome {
                is_failed: true,
                ..ScreenshotOutcome::default()
            }
        }
    }
}

/// `Monitor:ClearStoredLogScreenshots`: the screenshot walk, its failed tables and rows
/// reported so the run ends failed once the rest was worked on (#13052).
pub async fn clear_stored_log_screenshots(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
    limits: &StoredCheckLimits,
) -> Result<JobExecutionResult, HandlerError> {
    let summary = match run_stored_log_screenshots(deps, &ctx.deadline, limits).await {
        Ok(summary) => summary,
        Err(error) => {
            tracing::error!(
                error = %error,
                "{SCREENSHOTS_WALK}: clearing the screenshots kept in stored logs failed. It is tried again next run."
            );
            return Err(error);
        }
    };
    ctx.report.partial(
        "tables",
        summary.failed_tables,
        summary.tables.saturating_sub(summary.failed_tables),
        None,
    );
    ctx.report.partial(
        "stored logs",
        summary.failed_rows,
        summary.rows_cleared + summary.rows_too_big_to_read,
        None,
    );
    let said = describe_screenshots(&summary);
    if let Some(said) = &said {
        tracing::info!("{said}");
    }
    Ok(JobExecutionResult {
        records_processed: summary.rows_cleared,
        summary: said.unwrap_or_else(|| {
            if summary.is_every_table_done {
                format!("{SCREENSHOTS_WALK}: every table is done.")
            } else {
                format!("{SCREENSHOTS_WALK}: nothing to clear.")
            }
        }),
    })
}

fn joined(tables: &[StoredLogTable]) -> String {
    tables
        .iter()
        .map(|table| table.name())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The line Node logs for a screenshot run, or none when it did nothing to tell.
fn describe_screenshots(summary: &StoredLogScreenshotsSummary) -> Option<String> {
    if summary.rows_cleared == 0
        && summary.rows_too_big_to_read == 0
        && summary.finished_tables.is_empty()
        && summary.failed_rows == 0
        && summary.failed_tables == 0
    {
        return None;
    }
    let cleared = summary.rows_cleared;
    let mut parts = vec![format!(
        "cleared the Synthetic monitor screenshots kept in {cleared} stored {} ({} as stored)",
        plural(cleared, "log", "logs"),
        format_stored_bytes(summary.stored_bytes_cleared)
    )];
    let too_big = summary.rows_too_big_to_read;
    if too_big > 0 {
        parts.push(format!(
            "{too_big} {} too big to read and {} left as {}",
            plural(too_big, "log was", "logs were"),
            plural(too_big, "is", "are"),
            plural(too_big, "it is", "they are")
        ));
    }
    push_common_parts(
        &mut parts,
        &summary.finished_tables,
        summary.failed_rows,
        summary.failed_tables,
        summary.is_cut_short,
    );
    Some(format!("{SCREENSHOTS_WALK}: {}.", parts.join("; ")))
}

fn push_common_parts(
    parts: &mut Vec<String>,
    finished_tables: &[StoredLogTable],
    failed_rows: u64,
    failed_tables: u64,
    is_cut_short: bool,
) {
    if !finished_tables.is_empty() {
        parts.push(format!(
            "{} {} done and not read again",
            joined(finished_tables),
            if finished_tables.len() == 1 {
                "is"
            } else {
                "are"
            }
        ));
    }
    if failed_rows > 0 {
        parts.push(format!(
            "{failed_rows} {} failed and {} tried again next run",
            plural(failed_rows, "row", "rows"),
            plural(failed_rows, "is", "are")
        ));
    }
    if failed_tables > 0 {
        parts.push(format!(
            "{failed_tables} {} failed and {} tried again next run",
            plural(failed_tables, "table", "tables"),
            plural(failed_tables, "is", "are")
        ));
    }
    if is_cut_short {
        parts.push("the rest wait for the next run".to_string());
    }
}

// ---------------------------------------------------------------------------------------------
// Trimming one row (the oversized and the aged walks)
// ---------------------------------------------------------------------------------------------

/// How one row's trim went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrimOutcome {
    /// Trimmed in SQL.
    Trimmed,
    /// Too big to trim in SQL: replaced by the markers alone.
    ReplacedByMarkers,
    /// Trimmed, deleted or emptied since the page was read: nothing written.
    Skipped,
    /// Logged, and tried again next run.
    Failed,
}

/// One row: trimmed by `trim`, or, when Postgres cannot trim it within its limits, replaced by
/// the markers alone (`markers`). Never fails: a failure is logged and reported.
async fn trim_row(
    pool: &PgPool,
    walk: &str,
    table: StoredLogTable,
    id: Uuid,
    trim: &Statement,
    markers: &Statement,
    limits: &StoredCheckLimits,
) -> (TrimOutcome, i64) {
    let column = table.column();
    let written = |rows: Vec<PgRow>, outcome: TrimOutcome| match rows.first() {
        None => (TrimOutcome::Skipped, 0),
        Some(row) => (outcome, read_stored_bytes(row).unwrap_or(0)),
    };
    match run_in_own_transaction(pool, trim, limits).await {
        Ok(rows) => return written(rows, TrimOutcome::Trimmed),
        Err(error) if !is_over_database_limits(&error) => {
            tracing::error!(
                error = %error,
                "{walk}: trimming {table}.{column} of row {id} failed. It is tried again next run."
            );
            return (TrimOutcome::Failed, 0);
        }
        Err(_) => {
            tracing::warn!(
                "{walk}: {table}.{column} of row {id} could not be trimmed within the database's limits, so it is replaced by a note that it was trimmed."
            );
        }
    }
    match run_in_own_transaction(pool, markers, limits).await {
        Ok(rows) => written(rows, TrimOutcome::ReplacedByMarkers),
        Err(error) => {
            tracing::error!(
                error = %error,
                "{walk}: replacing {table}.{column} of row {id} failed. It is tried again next run."
            );
            (TrimOutcome::Failed, 0)
        }
    }
}

/// What a trim walk did in a run (the oversized and the aged walks).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrimmedChecksSummary {
    /// Tables whose walk the run worked on, the failed ones among them.
    pub tables: u64,
    /// Rows trimmed in SQL.
    pub rows_trimmed: u64,
    /// Rows too big to trim in SQL, replaced by the markers alone.
    pub rows_replaced_by_markers: u64,
    /// What the rows trimmed or replaced took as stored, before.
    pub stored_bytes_before: i64,
    /// And after.
    pub stored_bytes_after: i64,
    /// Rows that failed: logged, and tried again next run.
    pub failed_rows: u64,
    /// Tables whose walk failed this run: logged, and tried again next run.
    pub failed_tables: u64,
    /// Tables whose walk reached its end this run (the oversized walk): never walked again.
    pub finished_tables: Vec<StoredLogTable>,
    /// The time budget ran out before every table was done.
    pub is_cut_short: bool,
    /// Every table was done before the run (the oversized walk): it read nothing else.
    pub is_every_table_done: bool,
    /// How long checks are kept in full (the aged walk): 0 for Forever.
    pub kept_in_full_for_days: i64,
    /// The length could not be read (the aged walk): nothing was trimmed this run.
    pub is_length_unread: bool,
}

#[derive(Debug, Default)]
struct TrimTableResult {
    rows_trimmed: u64,
    rows_replaced_by_markers: u64,
    stored_bytes_before: i64,
    stored_bytes_after: i64,
    failed_rows: u64,
    is_finished: bool,
    is_cut_short: bool,
}

impl TrimTableResult {
    fn count(&mut self, outcome: TrimOutcome, stored_bytes_before: i64, stored_bytes_after: i64) {
        match outcome {
            TrimOutcome::Trimmed => self.rows_trimmed += 1,
            TrimOutcome::ReplacedByMarkers => self.rows_replaced_by_markers += 1,
            TrimOutcome::Skipped | TrimOutcome::Failed => return,
        }
        self.stored_bytes_before += stored_bytes_before;
        self.stored_bytes_after += stored_bytes_after;
    }
}

impl TrimmedChecksSummary {
    fn add(&mut self, result: &TrimTableResult) {
        self.rows_trimmed += result.rows_trimmed;
        self.rows_replaced_by_markers += result.rows_replaced_by_markers;
        self.stored_bytes_before += result.stored_bytes_before;
        self.stored_bytes_after += result.stored_bytes_after;
        self.failed_rows += result.failed_rows;
    }

    fn rows_written(&self) -> u64 {
        self.rows_trimmed + self.rows_replaced_by_markers
    }
}

// ---------------------------------------------------------------------------------------------
// Monitor:TrimOversizedStoredChecks
// ---------------------------------------------------------------------------------------------

const OVERSIZED_WALK: &str = "Oversized stored checks";

/// One row's check, trimmed in SQL to what a row written today keeps, as near as SQL can make
/// it (Node's `OversizedStoredChecks.buildTrimStatement`): every top-level field but the series
/// lists and the points; for a record about one series, that series' entry of each list, its
/// points, its arrivals and `evidenceScope`; the markers. A result still past the limit keeps
/// only its small top-level fields, and one still past it the markers alone.
fn oversized_trim_statement(table: StoredLogTable, id: Uuid) -> Statement {
    const TEMPLATE: &str = r#"WITH "target" AS (
  SELECT t."_id" AS "id", t."__COLUMN__" AS "log",
    __FINGERPRINT__ AS "fingerprint"
  FROM "__TABLE__" t__JOIN__
  WHERE t."_id" = $1::uuid
    AND pg_column_size(t."__COLUMN__") >= $2
    AND jsonb_typeof(t."__COLUMN__") = 'object'
),
"lists" AS (
  SELECT g."id", l."name", l."position",
    jsonb_array_length(g."log" -> l."name") AS "length",
    CASE WHEN g."fingerprint" IS NULL THEN NULL
      ELSE jsonb_path_query_first(g."log" -> l."name", '$[*] ? (@."fingerprint" == $fingerprint)', jsonb_build_object('fingerprint', g."fingerprint")) END AS "entry"
  FROM "target" g
  CROSS JOIN LATERAL unnest(__SERIES_LISTS__) WITH ORDINALITY AS l("name", "position")
  WHERE jsonb_typeof(g."log" -> l."name") = 'array'
),
"scoped" AS (
  SELECT g."id",
    g."log" - __BIG_FIELDS__ AS "rest",
    (SELECT COALESCE(jsonb_agg(k ORDER BY k), '[]'::jsonb) FROM jsonb_object_keys(g."log") k WHERE k = ANY(__BIG_FIELDS__)) AS "trimmedFields",
    (SELECT COALESCE(jsonb_agg(k ORDER BY k), '[]'::jsonb) FROM jsonb_object_keys(g."log") k) AS "allFields",
    CASE WHEN g."fingerprint" IS NULL OR NOT EXISTS (SELECT 1 FROM "lists" x WHERE x."id" = g."id") THEN '{}'::jsonb
    ELSE (
      SELECT jsonb_object_agg(x."name", CASE WHEN x."entry" IS NULL THEN '[]'::jsonb ELSE jsonb_build_array(x."entry") END) FROM "lists" x WHERE x."id" = g."id"
    ) || COALESCE((
      SELECT jsonb_strip_nulls(jsonb_build_object(
        'metricResult', CASE WHEN jsonb_typeof(g."log" -> 'metricResult') IS DISTINCT FROM 'array' THEN NULL
          WHEN jsonb_typeof(x."entry" -> 'aggregatedResults') = 'array' THEN x."entry" -> 'aggregatedResults'
          ELSE '[]'::jsonb END,
        'metricResultArrivals', CASE WHEN NOT (g."log" ? 'metricResultArrivals') THEN NULL
          WHEN jsonb_typeof(x."entry" -> 'arrivals') = 'array' THEN x."entry" -> 'arrivals'
          ELSE NULL END
      )) FROM "lists" x WHERE x."id" = g."id" AND x."name" = 'seriesBreakdown'
    ), '{}'::jsonb) || jsonb_build_object('evidenceScope', jsonb_build_object(
      'seriesFingerprint', g."fingerprint",
      'seriesInEvaluation', (SELECT x."length" FROM "lists" x WHERE x."id" = g."id" ORDER BY x."position" LIMIT 1)
    ))
    END AS "series"
  FROM "target" g
),
"trimmed" AS (
  SELECT s."id",
    s."rest" || s."series" || __MARKERS_TRIMMED__ AS "withSeries",
    s."rest",
    s."allFields"
  FROM "scoped" s
),
"result" AS (
  SELECT m."id",
    CASE WHEN octet_length(m."withSeries"::text) <= $3 THEN m."withSeries"
    ELSE (
      SELECT CASE WHEN octet_length(f."log"::text) <= $3 THEN f."log"
        ELSE __MARKERS_ALL__ END
      FROM (
        SELECT k."small" || __MARKERS_LEFT_OUT__ AS "log"
        FROM (
          SELECT COALESCE(jsonb_object_agg(e."key", e."value"), '{}'::jsonb) AS "small"
          FROM jsonb_each(m."rest") e
          WHERE octet_length(e."value"::text) <= $4
        ) k
      ) f
    ) END AS "log"
  FROM "trimmed" m
)
UPDATE "__TABLE__" t
SET "__COLUMN__" = r."log"
FROM "result" r
WHERE t."_id" = r."id"
  AND pg_column_size(t."__COLUMN__") >= $2
RETURNING t."_id"::text AS "id", pg_column_size(t."__COLUMN__") AS "storedBytes""#;

    let mut params = vec![
        Param::Uuid(id),
        Param::Int(STORED_CHECK_MAX_SIZE_IN_BYTES),
        Param::Int(STORED_CHECK_MAX_SIZE_IN_BYTES),
        Param::Int(OVERSIZED_SMALL_FIELD_MAX_BYTES),
        Param::Text(TRIMMED_BY_CLEANUP_NOTE.to_string()),
    ];
    let (fingerprint, join) = match table.series_source() {
        Some(source) => {
            params.push(Param::Text(WHOLE_MONITOR_FINGERPRINT.to_string()));
            let (fingerprint, join) = match source.record_id_column {
                Some(id_column) => (
                    r#"r."seriesFingerprint""#.to_string(),
                    format!(
                        "\n  LEFT JOIN \"{}\" r ON r.\"_id\" = t.\"{id_column}\"",
                        source.record_table
                    ),
                ),
                None => (r#"t."seriesFingerprint""#.to_string(), String::new()),
            };
            (
                format!(
                    "CASE WHEN {fingerprint} = '' OR {fingerprint} = $6::text THEN NULL ELSE {fingerprint} END"
                ),
                join,
            )
        }
        // A record about the whole monitor (or no record) is about no series.
        None => ("NULL::text".to_string(), String::new()),
    };
    let markers = |trimmed_fields: &str| {
        format!(
            "jsonb_build_object('isEvidenceTruncated', true, '{TRIMMED_BY_CLEANUP_FIELD}', jsonb_build_object('note', $5::text, 'trimmedFields', {trimmed_fields}))"
        )
    };
    let series_lists = "ARRAY['seriesBreakdown', 'groupBreakdown', 'resolvedGroups']::text[]";
    let big_fields = "ARRAY['seriesBreakdown', 'groupBreakdown', 'resolvedGroups', 'metricResult', 'metricResultArrivals']::text[]";
    Statement {
        sql: TEMPLATE
            .replace("__FINGERPRINT__", &fingerprint)
            .replace("__JOIN__", &join)
            .replace("__SERIES_LISTS__", series_lists)
            .replace("__BIG_FIELDS__", big_fields)
            .replace("__MARKERS_TRIMMED__", &markers(r#"s."trimmedFields""#))
            .replace("__MARKERS_ALL__", &markers(r#"m."allFields""#))
            .replace(
                "__MARKERS_LEFT_OUT__",
                &markers(
                    r#"(SELECT COALESCE(jsonb_agg(a ORDER BY a), '[]'::jsonb) FROM jsonb_array_elements_text(m."allFields") a WHERE NOT (k."small" ? a))"#,
                ),
            )
            .replace("__TABLE__", table.name())
            .replace("__COLUMN__", table.column()),
        params,
    }
}

/// One row's check replaced by the oversized walk's markers alone, while it is still stored at
/// the limit or more: for a check too big to trim in SQL. Reads none of it.
fn oversized_markers_only_statement(table: StoredLogTable, id: Uuid) -> Statement {
    let column = table.column();
    Statement {
        sql: format!(
            "UPDATE \"{table}\" t
SET \"{column}\" = jsonb_build_object('isEvidenceTruncated', true, '{TRIMMED_BY_CLEANUP_FIELD}', jsonb_build_object('note', $3::text, 'trimmedFields', '\"all\"'::jsonb))
WHERE t.\"_id\" = $1::uuid
  AND pg_column_size(t.\"{column}\") >= $2
RETURNING t.\"_id\"::text AS \"id\", pg_column_size(t.\"{column}\") AS \"storedBytes\"",
            table = table.name()
        ),
        params: vec![
            Param::Uuid(id),
            Param::Int(STORED_CHECK_MAX_SIZE_IN_BYTES),
            Param::Text(TRIMMED_BY_CLEANUP_NOTE.to_string()),
        ],
    }
}

/// The oversized walk of every table not done yet, in turn, as far as the time budget - and
/// the job's deadline - go (Node's `OversizedStoredChecks.run`).
pub async fn run_oversized_stored_checks(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    limits: &StoredCheckLimits,
) -> Result<TrimmedChecksSummary, HandlerError> {
    let clock = RunClock::start(limits.time_budget, deadline);
    let mut summary = TrimmedChecksSummary::default();
    let done = read_done_tables(
        &deps.pool,
        OVERSIZED_DONE_MARKER_PREFIX,
        &OVERSIZED_CHECK_TABLES,
    )
    .await
    .map_err(failed)?;
    let tables_left: Vec<StoredLogTable> = OVERSIZED_CHECK_TABLES
        .into_iter()
        .filter(|table| !done.contains(table))
        .collect();
    if tables_left.is_empty() {
        summary.is_every_table_done = true;
        return Ok(summary);
    }
    for table in tables_left {
        if clock.is_out_of_time() {
            summary.is_cut_short = true;
            return Ok(summary);
        }
        summary.tables += 1;
        match trim_oversized_table(deps, table, limits, &clock).await {
            Ok(result) => {
                summary.add(&result);
                if result.is_finished {
                    summary.finished_tables.push(table);
                }
                if result.is_cut_short {
                    summary.is_cut_short = true;
                    return Ok(summary);
                }
            }
            Err(error) => {
                summary.failed_tables += 1;
                tracing::error!(
                    error = %error,
                    "{OVERSIZED_WALK}: trimming the checks kept in {table}.{} failed. It is tried again next run, from where its walk got to.",
                    table.column()
                );
            }
        }
    }
    Ok(summary)
}

async fn trim_oversized_table(
    deps: &ExecutorDeps,
    table: StoredLogTable,
    limits: &StoredCheckLimits,
    clock: &RunClock<'_>,
) -> Result<TrimTableResult, HandlerError> {
    let mut result = TrimTableResult::default();
    let mut cursor = read_cursor_text(
        deps,
        OVERSIZED_WALK,
        OVERSIZED_CURSOR_NAMESPACE,
        table,
        "the beginning",
    )
    .await
    .and_then(|text| Uuid::parse_str(&text).ok());

    loop {
        if clock.is_out_of_time() {
            result.is_cut_short = true;
            return Ok(result);
        }
        let (page_end, candidates) = read_page_by_id(
            &deps.pool,
            table,
            cursor,
            limits.scan_page_size,
            STORED_CHECK_MAX_SIZE_IN_BYTES,
        )
        .await?;

        let mut done_through = cursor;
        let mut has_failed = false;
        let mut is_cut_short = false;
        for candidate in &candidates {
            if clock.is_out_of_time() {
                is_cut_short = true;
                break;
            }
            let (outcome, stored_bytes_after) = trim_row(
                &deps.pool,
                OVERSIZED_WALK,
                table,
                candidate.id,
                &oversized_trim_statement(table, candidate.id),
                &oversized_markers_only_statement(table, candidate.id),
                limits,
            )
            .await;
            result.count(outcome, candidate.stored_bytes, stored_bytes_after);
            if outcome == TrimOutcome::Failed {
                result.failed_rows += 1;
                has_failed = true;
                break;
            }
            done_through = Some(candidate.id);
            // One row's work at a time: let the rest of the process run.
            tokio::task::yield_now().await;
        }

        if has_failed || is_cut_short {
            if let Some(done_through) = done_through.filter(|id| Some(*id) != cursor) {
                save_cursor_text(
                    deps,
                    OVERSIZED_WALK,
                    OVERSIZED_CURSOR_NAMESPACE,
                    table,
                    done_through.to_string(),
                    "the beginning",
                )
                .await;
            }
            result.is_cut_short = is_cut_short;
            return Ok(result);
        }

        let Some(page_end) = page_end else {
            mark_table_done(&deps.pool, OVERSIZED_DONE_MARKER_PREFIX, table)
                .await
                .map_err(failed)?;
            forget_cursor(deps, OVERSIZED_WALK, OVERSIZED_CURSOR_NAMESPACE, table).await;
            result.is_finished = true;
            return Ok(result);
        };
        cursor = Some(page_end);
        save_cursor_text(
            deps,
            OVERSIZED_WALK,
            OVERSIZED_CURSOR_NAMESPACE,
            table,
            page_end.to_string(),
            "the beginning",
        )
        .await;
    }
}

/// `Monitor:TrimOversizedStoredChecks`: the oversized walk, its failed tables and rows
/// reported so the run ends failed once the rest was worked on (#13052).
pub async fn trim_oversized_stored_checks(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
    limits: &StoredCheckLimits,
) -> Result<JobExecutionResult, HandlerError> {
    let summary = match run_oversized_stored_checks(deps, &ctx.deadline, limits).await {
        Ok(summary) => summary,
        Err(error) => {
            tracing::error!(
                error = %error,
                "{OVERSIZED_WALK}: trimming the oversized checks kept before they were bounded failed. It is tried again next run."
            );
            return Err(error);
        }
    };
    ctx.report.partial(
        "tables",
        summary.failed_tables,
        summary.tables.saturating_sub(summary.failed_tables),
        None,
    );
    ctx.report.partial(
        "stored checks",
        summary.failed_rows,
        summary.rows_written(),
        None,
    );
    let said = describe_trimmed(&summary, OVERSIZED_WALK, |written| {
        format!(
            "trimmed {written} oversized stored {}",
            plural(written, "check", "checks")
        )
    });
    if let Some(said) = &said {
        tracing::info!("{said}");
    }
    Ok(JobExecutionResult {
        records_processed: summary.rows_written(),
        summary: said.unwrap_or_else(|| {
            if summary.is_every_table_done {
                format!("{OVERSIZED_WALK}: every table is done.")
            } else {
                format!("{OVERSIZED_WALK}: nothing to trim.")
            }
        }),
    })
}

/// The line Node logs for a trim run, or none when it did nothing to tell.
fn describe_trimmed(
    summary: &TrimmedChecksSummary,
    walk: &str,
    what: impl Fn(u64) -> String,
) -> Option<String> {
    let written = summary.rows_written();
    if written == 0
        && summary.finished_tables.is_empty()
        && summary.failed_rows == 0
        && summary.failed_tables == 0
    {
        return None;
    }
    let mut parts = vec![format!(
        "{} ({} as stored before, {} after)",
        what(written),
        format_stored_bytes(summary.stored_bytes_before),
        format_stored_bytes(summary.stored_bytes_after)
    )];
    let markers = summary.rows_replaced_by_markers;
    if markers > 0 {
        parts.push(format!(
            "{markers} of them could not be trimmed within the database's limits and {} only a note that {} trimmed",
            plural(markers, "keeps", "keep"),
            plural(markers, "it was", "they were")
        ));
    }
    push_common_parts(
        &mut parts,
        &summary.finished_tables,
        summary.failed_rows,
        summary.failed_tables,
        summary.is_cut_short,
    );
    Some(format!("{walk}: {}.", parts.join("; ")))
}

// ---------------------------------------------------------------------------------------------
// Monitor:TrimAgedStoredChecks
// ---------------------------------------------------------------------------------------------

const AGED_WALK: &str = "Aged stored checks";

/// Where a table's aged walk got to: the age and id of the last row it is done with. The age
/// is kept as text, to the microsecond, as Postgres keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AgedCursor {
    at: String,
    id: Uuid,
}

impl AgedCursor {
    fn to_text(&self) -> String {
        json!({ "at": self.at, "id": self.id.to_string() }).to_string()
    }

    /// A cursor as the cache kept it, or none when it is none.
    fn read(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        let at = value
            .get("at")
            .and_then(Value::as_str)
            .filter(|at| is_cursor_time(at))?;
        let id = value
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())?;
        Some(Self {
            at: at.to_string(),
            id,
        })
    }

    fn moment(&self) -> Option<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(&self.at)
            .ok()
            .map(|at| at.with_timezone(&Utc))
    }

    /// Is this cursor past `other`, in the walk's order? Ages compare to the microsecond, then
    /// the ids.
    fn is_after(&self, other: Option<&Self>) -> bool {
        let Some(other) = other else {
            return true;
        };
        match (self.moment(), other.moment()) {
            (Some(a), Some(b)) if a != b => a > b,
            _ => self.id > other.id,
        }
    }
}

/// An ISO 8601 time, to the microsecond at most, in UTC: what a cursor's age may be
/// (`^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{1,6})?Z$`).
fn is_cursor_time(text: &str) -> bool {
    let bytes = text.as_bytes();
    let shape = b"0000-00-00T00:00:00";
    if bytes.len() < shape.len() + 1 || bytes.last() != Some(&b'Z') {
        return false;
    }
    let fits = shape.iter().zip(bytes).all(|(want, got)| match want {
        b'0' => got.is_ascii_digit(),
        other => got == other,
    });
    let rest = &bytes[shape.len()..bytes.len() - 1];
    fits && match rest.split_first() {
        None => true,
        Some((b'.', digits)) => {
            (1..=6).contains(&digits.len()) && digits.iter().all(u8::is_ascii_digit)
        }
        Some(_) => false,
    }
}

/// A row's age as a cursor keeps it: UTC, to the microsecond.
fn time_text(column: &str) -> String {
    format!(r#"to_char(t."{column}" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')"#)
}

/// The rows a page may take: older than the cutoff, and after the cursor.
fn age_walk_conditions(
    params: &mut Params,
    time_column: &str,
    before: &str,
    after: Option<&AgedCursor>,
) -> Vec<String> {
    let mut conditions = vec![format!(
        "t.\"{time_column}\" < {}::timestamptz",
        params.add(Param::Text(before.to_string()))
    )];
    if let Some(after) = after {
        let at = params.add(Param::Text(after.at.clone()));
        let id = params.add(Param::Uuid(after.id));
        conditions.push(format!("t.\"{time_column}\" >= {at}::timestamptz"));
        conditions.push(format!(
            "(t.\"{time_column}\", t.\"_id\") > ({at}::timestamptz, {id}::uuid)"
        ));
    }
    conditions
}

fn aged_page_end_statement(
    table: StoredLogTable,
    before: &str,
    after: Option<&AgedCursor>,
    page_size: i64,
) -> Statement {
    let time_column = table.age_column();
    let mut params = Params::default();
    let conditions = age_walk_conditions(&mut params, time_column, before, after);
    let offset = params.add(Param::Int(to_positive_count(page_size) - 1));
    Statement {
        sql: format!(
            "SELECT {} AS \"at\", t.\"_id\"::text AS \"id\"\nFROM \"{}\" t\nWHERE {}\nORDER BY t.\"{time_column}\" ASC, t.\"_id\" ASC\nOFFSET {offset} LIMIT 1",
            time_text(time_column),
            table.name(),
            conditions.join("\n  AND ")
        ),
        params: params.0,
    }
}

fn aged_page_candidates_statement(
    table: StoredLogTable,
    before: &str,
    after: Option<&AgedCursor>,
    through: Option<&AgedCursor>,
) -> Statement {
    let time_column = table.age_column();
    let column = table.column();
    let mut params = Params::default();
    let mut conditions = age_walk_conditions(&mut params, time_column, before, after);
    if let Some(through) = through {
        let at = params.add(Param::Text(through.at.clone()));
        let id = params.add(Param::Uuid(through.id));
        conditions.push(format!("t.\"{time_column}\" <= {at}::timestamptz"));
        conditions.push(format!(
            "(t.\"{time_column}\", t.\"_id\") <= ({at}::timestamptz, {id}::uuid)"
        ));
    }
    conditions.push(format!(
        "pg_column_size(t.\"{column}\") >= {}",
        params.add(Param::Int(AGED_CANDIDATE_MIN_STORED_BYTES))
    ));
    Statement {
        sql: format!(
            "SELECT t.\"_id\"::text AS \"id\", {} AS \"at\",\n  pg_column_size(t.\"{column}\") AS \"storedBytes\"\nFROM \"{}\" t\nWHERE {}\nORDER BY t.\"{time_column}\" ASC, t.\"_id\" ASC",
            time_text(time_column),
            table.name(),
            conditions.join("\n  AND ")
        ),
        params: params.0,
    }
}

/// The markers a check trimmed for its age carries: `isEvidenceTruncated`, and why, after how
/// many days, and what went.
fn aged_markers(note: &str, days: &str, removed_fields: &str) -> String {
    format!(
        "jsonb_build_object('isEvidenceTruncated', true, '{TRIMMED_FOR_AGE_FIELD}', jsonb_build_object('note', {note}::text, 'keptInFullForDays', {days}::integer, 'removedFields', {removed_fields}))"
    )
}

/// One row's check, trimmed to its summary in SQL (Node's `AgedStoredChecks.buildTrimStatement`):
/// its evaluation summary when it fits, then its other top-level fields, the smallest first,
/// while the whole fits; the markers. Skips a check trimmed for its age before.
fn aged_trim_statement(table: StoredLogTable, id: Uuid, kept_in_full_for_days: i64) -> Statement {
    const TEMPLATE: &str = r#"WITH "target" AS (
  SELECT t."_id" AS "id", t."__COLUMN__" AS "log"
  FROM "__TABLE__" t
  WHERE t."_id" = $1::uuid
    AND pg_column_size(t."__COLUMN__") >= $2
    AND jsonb_typeof(t."__COLUMN__") = 'object'
    AND NOT (t."__COLUMN__" ? '__TRIMMED_FOR_AGE__')
),
"fields" AS (
  SELECT e."key", e."value",
    octet_length(e."key") + octet_length(e."value"::text) + 6 AS "bytes"
  FROM "target" g
  CROSS JOIN LATERAL jsonb_each(g."log") e
),
"summary" AS (
  SELECT COALESCE(max(f."bytes") FILTER (WHERE f."key" = 'evaluationSummary' AND f."bytes" <= $3), 0) AS "bytes"
  FROM "fields" f
),
"others" AS (
  SELECT f."key", f."value",
    sum(f."bytes") OVER (ORDER BY f."bytes", f."key" ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS "running"
  FROM "fields" f
  WHERE f."key" <> 'evaluationSummary'
),
"kept" AS (
  SELECT f."key", f."value"
  FROM "fields" f, "summary" s
  WHERE f."key" = 'evaluationSummary' AND s."bytes" > 0
  UNION ALL
  SELECT o."key", o."value"
  FROM "others" o, "summary" s
  WHERE o."running" + s."bytes" <= $3
),
"result" AS (
  SELECT g."id",
    COALESCE((SELECT jsonb_object_agg(k."key", k."value") FROM "kept" k), '{}'::jsonb)
      || __MARKERS__ AS "log"
  FROM "target" g
)
UPDATE "__TABLE__" t
SET "__COLUMN__" = r."log"
FROM "result" r
WHERE t."_id" = r."id"
  AND pg_column_size(t."__COLUMN__") >= $2
RETURNING t."_id"::text AS "id", pg_column_size(t."__COLUMN__") AS "storedBytes""#;
    Statement {
        sql: TEMPLATE
            .replace(
                "__MARKERS__",
                &aged_markers(
                    "$4",
                    "$5",
                    r#"COALESCE((SELECT jsonb_agg(f."key" ORDER BY f."key") FROM "fields" f WHERE NOT EXISTS (SELECT 1 FROM "kept" k WHERE k."key" = f."key")), '[]'::jsonb)"#,
                ),
            )
            .replace("__TRIMMED_FOR_AGE__", TRIMMED_FOR_AGE_FIELD)
            .replace("__TABLE__", table.name())
            .replace("__COLUMN__", table.column()),
        params: vec![
            Param::Uuid(id),
            Param::Int(AGED_CANDIDATE_MIN_STORED_BYTES),
            Param::Int(AGED_KEPT_FIELDS_MAX_BYTES),
            Param::Text(TRIMMED_FOR_AGE_NOTE.to_string()),
            Param::Int(to_positive_count(kept_in_full_for_days)),
        ],
    }
}

/// One row's check replaced by the aged walk's markers alone, while it is still stored at the
/// threshold or more: for a check too big to trim in SQL. Reads none of it.
fn aged_markers_only_statement(
    table: StoredLogTable,
    id: Uuid,
    kept_in_full_for_days: i64,
) -> Statement {
    let column = table.column();
    Statement {
        sql: format!(
            "UPDATE \"{table}\" t\nSET \"{column}\" = {}\nWHERE t.\"_id\" = $1::uuid\n  AND pg_column_size(t.\"{column}\") >= $2\nRETURNING t.\"_id\"::text AS \"id\", pg_column_size(t.\"{column}\") AS \"storedBytes\"",
            aged_markers("$3", "$4", "'\"all\"'::jsonb"),
            table = table.name()
        ),
        params: vec![
            Param::Uuid(id),
            Param::Int(AGED_CANDIDATE_MIN_STORED_BYTES),
            Param::Text(TRIMMED_FOR_AGE_NOTE.to_string()),
            Param::Int(to_positive_count(kept_in_full_for_days)),
        ],
    }
}

/// How long this server keeps a check in full: OneUptime Cloud's own length where billing is
/// on, else the master admin's pick (`GlobalConfig.fullCheckRetentionInDays`) - 0, keeping
/// every check, for Forever, for empty, and where there are no settings yet.
async fn read_kept_in_full_for_days(deps: &ExecutorDeps) -> Result<i64, sqlx::Error> {
    if deps.billing_enabled {
        return Ok(CLOUD_FULL_CHECK_RETENTION_IN_DAYS);
    }
    let length: Option<Option<i32>> = sqlx::query_scalar(
        r#"SELECT "fullCheckRetentionInDays" FROM "GlobalConfig"
           WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .fetch_optional(&deps.pool)
    .await?;
    Ok(match length.flatten().map(i64::from) {
        Some(days) if days > 0 => days.max(FULL_CHECK_RETENTION_SHORTEST_IN_DAYS),
        _ => KEEP_EVERY_CHECK_IN_FULL,
    })
}

/// The aged walk of every table, in turn, as far as the time budget - and the job's deadline -
/// go (Node's `AgedStoredChecks.run`). One table's failure is logged and the rest go on.
pub async fn run_aged_stored_checks(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    limits: &StoredCheckLimits,
) -> TrimmedChecksSummary {
    let clock = RunClock::start(limits.time_budget, deadline);
    let mut summary = TrimmedChecksSummary::default();
    match read_kept_in_full_for_days(deps).await {
        Ok(days) => summary.kept_in_full_for_days = days,
        Err(error) => {
            summary.is_length_unread = true;
            tracing::error!(
                error = %error,
                "{AGED_WALK}: how long checks are kept in full could not be read, so no check is trimmed this run."
            );
            return summary;
        }
    }
    if summary.kept_in_full_for_days == KEEP_EVERY_CHECK_IN_FULL {
        return summary;
    }
    // A length of time, N x 24 hours, to the millisecond, as Node's cutoff is.
    let before = (Utc::now() - ChronoDuration::days(summary.kept_in_full_for_days))
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    for table in STORED_LOG_TABLES {
        if clock.is_out_of_time() {
            summary.is_cut_short = true;
            return summary;
        }
        summary.tables += 1;
        match trim_aged_table(
            deps,
            table,
            &before,
            summary.kept_in_full_for_days,
            limits,
            &clock,
        )
        .await
        {
            Ok(result) => {
                summary.add(&result);
                if result.is_cut_short {
                    summary.is_cut_short = true;
                    return summary;
                }
            }
            Err(error) => {
                summary.failed_tables += 1;
                tracing::error!(
                    error = %error,
                    "{AGED_WALK}: trimming the checks kept in {table}.{} failed. It is tried again next run, from where its walk got to.",
                    table.column()
                );
            }
        }
    }
    summary
}

/// One table's aged walk, from where it got to, a page at a time, until it reaches the cutoff
/// (which it keeps, for the next run to start at), or the time budget runs out, or a row
/// fails: then where it got to is kept, and the next run starts there.
async fn trim_aged_table(
    deps: &ExecutorDeps,
    table: StoredLogTable,
    before: &str,
    kept_in_full_for_days: i64,
    limits: &StoredCheckLimits,
    clock: &RunClock<'_>,
) -> Result<TrimTableResult, HandlerError> {
    let mut result = TrimTableResult::default();
    let cutoff = AgedCursor {
        at: before.to_string(),
        id: ZERO_UUID,
    };
    let mut cursor = read_cursor_text(
        deps,
        AGED_WALK,
        AGED_CURSOR_NAMESPACE,
        table,
        "the oldest row",
    )
    .await
    .and_then(|text| AgedCursor::read(&text));

    // A length made longer: the walk is past the cutoff, and waits there.
    if cursor.is_some() && !cutoff.is_after(cursor.as_ref()) {
        result.is_finished = true;
        return Ok(result);
    }

    loop {
        if clock.is_out_of_time() {
            result.is_cut_short = true;
            return Ok(result);
        }
        let end_rows = run_query(
            &deps.pool,
            &aged_page_end_statement(table, before, cursor.as_ref(), limits.scan_page_size),
        )
        .await
        .map_err(failed)?;
        let page_end = end_rows.first().and_then(read_aged_row);
        if !end_rows.is_empty() && page_end.is_none() {
            return Err(HandlerError::Failed(format!(
                "The end of a page of {table} could not be read."
            )));
        }
        let candidate_rows = run_query(
            &deps.pool,
            &aged_page_candidates_statement(table, before, cursor.as_ref(), page_end.as_ref()),
        )
        .await
        .map_err(failed)?;

        let mut done_through = cursor.clone();
        let mut has_failed = false;
        let mut is_cut_short = false;
        for row in &candidate_rows {
            let Some(candidate) = read_aged_row(row) else {
                continue;
            };
            if clock.is_out_of_time() {
                is_cut_short = true;
                break;
            }
            let stored_bytes = read_stored_bytes(row).unwrap_or(0);
            let (outcome, stored_bytes_after) = trim_row(
                &deps.pool,
                AGED_WALK,
                table,
                candidate.id,
                &aged_trim_statement(table, candidate.id, kept_in_full_for_days),
                &aged_markers_only_statement(table, candidate.id, kept_in_full_for_days),
                limits,
            )
            .await;
            if outcome == TrimOutcome::Failed {
                result.failed_rows += 1;
                has_failed = true;
                break;
            }
            result.count(outcome, stored_bytes, stored_bytes_after);
            done_through = Some(candidate);
            // One row's work at a time: let the rest of the process run.
            tokio::task::yield_now().await;
        }

        if has_failed || is_cut_short {
            if let Some(done_through) = done_through.filter(|done| Some(done) != cursor.as_ref()) {
                save_cursor_text(
                    deps,
                    AGED_WALK,
                    AGED_CURSOR_NAMESPACE,
                    table,
                    done_through.to_text(),
                    "the oldest row",
                )
                .await;
            }
            result.is_cut_short = is_cut_short;
            return Ok(result);
        }

        let Some(page_end) = page_end else {
            // Every row before the cutoff is done: the next run starts there.
            save_cursor_text(
                deps,
                AGED_WALK,
                AGED_CURSOR_NAMESPACE,
                table,
                cutoff.to_text(),
                "the oldest row",
            )
            .await;
            result.is_finished = true;
            return Ok(result);
        };
        save_cursor_text(
            deps,
            AGED_WALK,
            AGED_CURSOR_NAMESPACE,
            table,
            page_end.to_text(),
            "the oldest row",
        )
        .await;
        cursor = Some(page_end);
    }
}

/// A row of an aged page: its age and id, or none when either cannot be read.
fn read_aged_row(row: &PgRow) -> Option<AgedCursor> {
    let at = row
        .try_get::<Option<String>, _>("at")
        .ok()
        .flatten()
        .filter(|at| is_cursor_time(at))?;
    Some(AgedCursor {
        at,
        id: read_id(row, "id")?,
    })
}

/// `Monitor:TrimAgedStoredChecks`: the aged walk. As in Node, a row or a table that failed is
/// logged and tried again next run; the run itself does not fail for it.
pub async fn trim_aged_stored_checks(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
    limits: &StoredCheckLimits,
) -> Result<JobExecutionResult, HandlerError> {
    let summary = run_aged_stored_checks(deps, &ctx.deadline, limits).await;
    let days = summary.kept_in_full_for_days;
    let said = describe_trimmed(&summary, AGED_WALK, |written| {
        format!(
            "trimmed {written} stored {} older than {days} days to their summary",
            plural(written, "check", "checks")
        )
    });
    if let Some(said) = &said {
        tracing::info!("{said}");
    }
    Ok(JobExecutionResult {
        records_processed: summary.rows_written(),
        summary: said.unwrap_or_else(|| {
            if summary.is_length_unread {
                format!("{AGED_WALK}: how long checks are kept in full could not be read.")
            } else if days == KEEP_EVERY_CHECK_IN_FULL {
                format!("{AGED_WALK}: every check is kept in full.")
            } else {
                format!("{AGED_WALK}: nothing to trim.")
            }
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshots_leave_a_synthetic_run_saying_so_and_keep_everything_else() {
        let log = json!({
            "syntheticMonitorResponse": [
                {"logMessages": ["ok"], "screenshots": {"chrome": "aGVsbG8="}},
                {"logMessages": ["no images"], "screenshots": {}},
            ],
            "customCodeMonitorResponse": {"screenshots": {"mine": "x"}},
        });
        let Some(without) = leave_out_screenshots(&log) else {
            unreachable!("the log has screenshots");
        };
        assert_eq!(
            without,
            json!({
                "syntheticMonitorResponse": [
                    {"logMessages": ["ok"], "areScreenshotsOmitted": true},
                    {"logMessages": ["no images"], "screenshots": {}},
                ],
                "customCodeMonitorResponse": {"screenshots": {"mine": "x"}},
            })
        );
        // A Custom Code script's own screenshots, and no screenshots at all, stay.
        assert_eq!(
            leave_out_screenshots(
                &json!({"customCodeMonitorResponse": {"screenshots": {"a": "b"}}})
            ),
            None
        );
        assert_eq!(leave_out_screenshots(&json!([1, 2])), None);
    }

    #[test]
    fn a_read_batch_takes_ten_rows_and_32_mb_at_most_a_bigger_row_alone() {
        let row = |stored_bytes| Candidate {
            id: Uuid::new_v4(),
            stored_bytes,
        };
        let rows: Vec<Candidate> = [5, 5, 30, 1, 1].into_iter().map(row).collect();
        let sizes = |batches: Vec<Vec<Candidate>>| {
            batches
                .into_iter()
                .map(|batch| {
                    batch
                        .into_iter()
                        .map(|c| c.stored_bytes)
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            sizes(to_read_batches(&rows, 10, 20)),
            vec![vec![5, 5], vec![30], vec![1, 1]]
        );
        assert_eq!(
            sizes(to_read_batches(&rows, 2, 1000)),
            vec![vec![5, 5], vec![30, 1], vec![1]]
        );
    }

    #[test]
    fn a_cursor_time_is_utc_to_the_microsecond_at_most() {
        for good in [
            "2026-12-16T09:30:00Z",
            "2026-12-16T09:30:00.5Z",
            "2026-12-16T09:30:00.123456Z",
        ] {
            assert!(is_cursor_time(good), "{good}");
        }
        for bad in [
            "",
            "2026-12-16T09:30:00",
            "2026-12-16T09:30:00.1234567Z",
            "2026-12-16 09:30:00Z",
            "2026-12-16T09:30:00.Z",
            "2026-12-16T09:30:00+00:00",
        ] {
            assert!(!is_cursor_time(bad), "{bad}");
        }
    }

    #[test]
    fn cursors_order_by_age_to_the_microsecond_then_by_id() {
        let at = |at: &str, id: Uuid| AgedCursor {
            at: at.to_string(),
            id,
        };
        let low = Uuid::from_u128(1);
        let high = Uuid::from_u128(2);
        let a = at("2026-12-16T09:30:00.000002Z", low);
        let b = at("2026-12-16T09:30:00.000001Z", high);
        assert!(a.is_after(Some(&b)));
        assert!(!b.is_after(Some(&a)));
        assert!(at("2026-12-16T09:30:00.5Z", high)
            .is_after(Some(&at("2026-12-16T09:30:00.500000Z", low))));
        assert!(a.is_after(None));
        let read = AgedCursor::read(&a.to_text());
        assert_eq!(read, Some(a));
        assert_eq!(AgedCursor::read(r#"{"at":"yesterday","id":"x"}"#), None);
    }

    #[test]
    fn sizes_read_with_their_unit() {
        assert_eq!(format_stored_bytes(512 * 1024), "512\u{a0}KB");
        assert_eq!(format_stored_bytes(3_565_158), "3.4\u{a0}MB");
        assert_eq!(format_stored_bytes(2_254_857_830), "2.1\u{a0}GB");
    }
}
