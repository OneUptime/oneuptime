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

mod screenshots;
#[cfg(test)]
mod tests;
mod trimming;

pub use screenshots::*;
pub use trimming::*;

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use sqlx::postgres::{PgArguments, PgRow};
use sqlx::query::Query;
use sqlx::{PgPool, Postgres, Row};
use std::collections::HashSet;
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
pub(super) struct SeriesSource {
    /// The table holding `seriesFingerprint`: the row's own, or the one joined.
    pub(super) record_table: &'static str,
    /// The row's column naming that record; none when it is the row itself.
    pub(super) record_id_column: Option<&'static str>,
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
    pub(super) const fn series_source(self) -> Option<SeriesSource> {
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
pub(super) const CURSOR_TTL: StdDuration = StdDuration::from_secs(30 * 24 * 60 * 60);

/// Where a Synthetic monitor's runs are kept in a check, and what a run whose screenshots
/// were left out says.
pub(super) const SYNTHETIC_RUNS_FIELD: &str = "syntheticMonitorResponse";
pub(super) const SCREENSHOTS_FIELD: &str = "screenshots";
pub(super) const SCREENSHOTS_OMITTED_FIELD: &str = "areScreenshotsOmitted";
/// Deep enough for any check kept, shallow enough to bound the walk.
pub(super) const SCREENSHOTS_MAX_DEPTH: usize = 12;

/// Where a log keeps a Synthetic run's screenshots, for Postgres to look: a non-empty object
/// under "screenshots", in a run of a "syntheticMonitorResponse" at any depth. Lax, so a list
/// of runs and a lone run both match - wider than [`leave_out_screenshots`], never narrower -
/// and a Custom Code script's own "screenshots" key does not.
pub const SCREENSHOTS_JSON_PATH: &str = r#"lax $.**.syntheticMonitorResponse[*] ? (@.type() == "object").screenshots ? (@.type() == "object" && exists (@.*))"#;

/// The screenshot walk's names (`StoredLogScreenshots`).
pub(super) const SCREENSHOTS_CURSOR_NAMESPACE: &str = "clear-stored-log-screenshots";
pub(super) const SCREENSHOTS_DONE_MARKER_PREFIX: &str = "ClearStoredLogScreenshots:";
/// The stored size from which a row's log is read: a log under 4 KB can hold no more than a
/// few kilobytes of screenshots, and is left as it is.
pub(super) const SCREENSHOTS_CANDIDATE_MIN_STORED_BYTES: i64 = 4 * 1024;

/// The oversized walk's names (`OversizedStoredChecks`).
pub(super) const OVERSIZED_CURSOR_NAMESPACE: &str = "trim-oversized-stored-checks";
pub(super) const OVERSIZED_DONE_MARKER_PREFIX: &str = "TrimOversizedStoredChecks:";
/// The most a stored check may take (`STORED_CHECK_MAX_SIZE_IN_BYTES`): a check stored at
/// this size or more is past it.
pub const STORED_CHECK_MAX_SIZE_IN_BYTES: i64 = 256 * 1024;
/// A trimmed check still past the limit keeps its top-level fields of this size or less.
pub(super) const OVERSIZED_SMALL_FIELD_MAX_BYTES: i64 = 16 * 1024;
/// What a record about the whole monitor has as its series (`WholeMonitorFingerprint`).
pub(super) const WHOLE_MONITOR_FINGERPRINT: &str = "__all__";
/// Says how the row was trimmed, beside `isEvidenceTruncated`.
pub const TRIMMED_BY_CLEANUP_FIELD: &str = "evidenceTrimmedByCleanup";
pub(super) const TRIMMED_BY_CLEANUP_NOTE: &str = "This check was stored before stored checks were limited in size, and was trimmed afterwards: it kept the series this record is about, if any, and the evaluation's other fields, not every series of the evaluation.";

/// The aged walk's names (`AgedStoredChecks`).
pub(super) const AGED_CURSOR_NAMESPACE: &str = "trim-aged-stored-checks";
/// The stored size from which a check is trimmed for its age.
pub(super) const AGED_CANDIDATE_MIN_STORED_BYTES: i64 = 8 * 1024;
/// The most a trimmed check's JSON may take, markers included, less what the markers take.
pub(super) const AGED_KEPT_FIELDS_MAX_BYTES: i64 = 16 * 1024 - 1024;
/// Says why a check was trimmed, beside `isEvidenceTruncated`.
pub const TRIMMED_FOR_AGE_FIELD: &str = "evidenceTrimmedForAge";
pub(super) const TRIMMED_FOR_AGE_NOTE: &str = "This check was kept in full for keptInFullForDays days and then trimmed to its summary: its evaluation summary and its smaller fields. removedFields lists the fields that went.";
/// The id below every other: a cursor at the cutoff, before any row of it.
pub(super) const ZERO_UUID: Uuid = Uuid::nil();
/// How long OneUptime Cloud keeps a check in full, whatever `GlobalConfig` says.
pub(super) const CLOUD_FULL_CHECK_RETENTION_IN_DAYS: i64 = 90;
/// The shortest length a server may keep checks in full for (the first of the choices).
pub(super) const FULL_CHECK_RETENTION_SHORTEST_IN_DAYS: i64 = 30;
/// The length that keeps every check in full: stored as empty.
pub(super) const KEEP_EVERY_CHECK_IN_FULL: i64 = 0;

// ---------------------------------------------------------------------------------------------
// Statements
// ---------------------------------------------------------------------------------------------

/// A statement's parameter, as Node passes it.
#[derive(Debug, Clone)]
pub(super) enum Param {
    Text(String),
    Int(i64),
    Uuid(Uuid),
    Uuids(Vec<Uuid>),
}

/// Collects a statement's parameters, numbering them as Postgres does.
#[derive(Debug, Default)]
pub(super) struct Params(Vec<Param>);

impl Params {
    pub(super) fn add(&mut self, param: Param) -> String {
        self.0.push(param);
        format!("${}", self.0.len())
    }
}

/// One statement: its SQL, made from fixed table and column names only, and its parameters.
#[derive(Debug)]
pub(super) struct Statement {
    pub(super) sql: String,
    pub(super) params: Vec<Param>,
}

impl Statement {
    pub(super) fn query(&self) -> Query<'static, Postgres, PgArguments> {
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

pub(super) fn to_positive_count(value: i64) -> i64 {
    value.max(1)
}

/// Runs a statement that reads a bounded number of rows, on the pool.
pub(super) async fn run_query(
    pool: &PgPool,
    statement: &Statement,
) -> Result<Vec<PgRow>, sqlx::Error> {
    statement.query().fetch_all(pool).await
}

/// Runs one statement in a transaction of its own, with a statement timeout and a lock timeout
/// set on that transaction alone; committed straight away (Node's `runInOwnTransaction`).
pub(super) async fn run_in_own_transaction(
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

pub(super) fn read_id(row: &PgRow, column: &str) -> Option<Uuid> {
    row.try_get::<Option<String>, _>(column)
        .ok()
        .flatten()
        .and_then(|id| Uuid::parse_str(&id).ok())
}

pub(super) fn read_stored_bytes(row: &PgRow) -> Option<i64> {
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

pub(super) fn plural<'a>(count: u64, one: &'a str, many: &'a str) -> &'a str {
    if count == 1 {
        one
    } else {
        many
    }
}

/// When a run must stop starting work: its own budget spent, or its deadline passed (its time
/// limit, or its lock lost).
#[derive(Debug)]
pub(super) struct RunClock<'a> {
    pub(super) started: Instant,
    pub(super) budget: StdDuration,
    pub(super) deadline: &'a JobDeadline,
}

impl<'a> RunClock<'a> {
    pub(super) fn start(budget: StdDuration, deadline: &'a JobDeadline) -> Self {
        Self {
            started: Instant::now(),
            budget,
            deadline,
        }
    }

    pub(super) fn is_out_of_time(&self) -> bool {
        self.started.elapsed() >= self.budget || self.deadline.has_passed()
    }
}

// ---------------------------------------------------------------------------------------------
// Where a walk got to, and which tables are done
// ---------------------------------------------------------------------------------------------

/// The key Node's `GlobalCache` keeps `table`'s cursor of `namespace` under.
pub(super) fn cursor_key(namespace: &str, table: StoredLogTable) -> String {
    format!("{namespace}-{}", table.name())
}

/// What the cache keeps of where a table's walk got to; none when it cannot be read.
pub(super) async fn read_cursor_text(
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
pub(super) async fn save_cursor_text(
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
pub(super) async fn forget_cursor(
    deps: &ExecutorDeps,
    walk: &str,
    namespace: &str,
    table: StoredLogTable,
) {
    if let Err(error) = deps.cache.delete(&cursor_key(namespace, table)).await {
        tracing::debug!(
            error = %error,
            "{walk}: where the finished walk of {table} got to could not be removed from the cache."
        );
    }
}

/// The tables whose walk is done: one read of their `DataMigrations` rows.
pub(super) async fn read_done_tables(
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
pub(super) async fn mark_table_done(
    pool: &PgPool,
    prefix: &str,
    table: StoredLogTable,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "DataMigrations"
               ("_id", "createdAt", "updatedAt", "version", "name", "executed", "executedAt",
               "createdByActorType")
           SELECT $1, NOW(), NOW(), 1, $2::text, TRUE, NOW(), 'System'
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
pub(super) fn page_end_by_id(
    table: StoredLogTable,
    after: Option<Uuid>,
    page_size: i64,
) -> Statement {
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
pub(super) fn page_candidates_by_id(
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
pub(super) struct Candidate {
    pub(super) id: Uuid,
    pub(super) stored_bytes: i64,
}

pub(super) fn read_candidates(rows: &[PgRow]) -> Vec<Candidate> {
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
pub(super) async fn read_page_by_id(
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
