//! OneUptime Health > Migrations (`GET /api/admin/health/migrations`) and
//! the support bundle's `migrations`, as the Node release answers them
//! (`getMigrationStatus`, `packages/App/API/AdminHealth.ts`):
//!
//! - `postgres`: the schema migrations this release ships (the TypeORM
//!   migrations of its baseline, `ou_db_pg::Baseline`) against the rows of
//!   `migrations`: which are pending, which a newer release applied, and the
//!   failed attempts recorded in `MigrationFailure`;
//! - `dataMigrations`: the data migrations it ships against the executed
//!   rows of `DataMigrations`, the next one pending, the newer release that
//!   migrated the database, and their failed attempts;
//! - `upgrade`: an upgrade to a newer release that has not finished, from
//!   the latest runs of the migrations (`MigrationRun`), else from the
//!   failures a newer release's migrations recorded (`UpgradeHealth`);
//! - `run`: the latest run of the migrations, of any release;
//! - `clickhouseSchema`: what the latest ClickHouse schema sync could not do
//!   (`ClickhouseSchemaSync`);
//! - `startupMigrations`: the startup migrations that failed.
//!
//! The Admin Dashboard's Migrations page (`MigrationStatus.tsx`) reads it:
//! a runner whose state could not be read is `connected: false`, which the
//! page shows as unreachable, so a runner is only that when its table could
//! not be read. What a newer release's or this release's runner wrote is
//! read as it was written: each runner scrubbed its errors before it wrote
//! them (`failure_log`, `MigrationFailureLog`).

use std::collections::BTreeSet;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_log_redaction::scrub_secrets_from_message;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};

use crate::health_findings::{
    migrated_by_ahead, migration_timestamp, newest_migration_timestamp, schema_migrations_ahead,
};
use crate::version_util;
use crate::AdminState;

/// The most failed attempts read for one runner (`MAX_MIGRATION_FAILURES`).
pub const MAX_MIGRATION_FAILURES: i64 = 25;

/// The latest runs read: enough to find a newer release's latest run behind
/// a few of this one's (`LATEST_MIGRATION_RUNS_READ`).
pub const LATEST_MIGRATION_RUNS_READ: i64 = 20;

/// A run still marked running whose heartbeat is older than this has
/// stopped (`MIGRATION_RUN_STOPPED_AFTER_MS`).
pub const MIGRATION_RUN_STOPPED_AFTER_MS: i64 = 2 * 60 * 1000;

/// How long a newer release's failed or stopped migration says its upgrade
/// stopped (`UPGRADE_FAILURE_SHOWN_FOR_MS`).
pub const UPGRADE_FAILURE_SHOWN_FOR_MS: i64 = 48 * 60 * 60 * 1000;

/// What an upgrade says of a failure whose runner recorded no error
/// (`UPGRADE_NO_ERROR_RECORDED`).
pub const UPGRADE_NO_ERROR_RECORDED: &str = "no error was recorded";

/// The failures of the TypeORM schema migrations (`MigrationFailureType`).
pub const POSTGRES_SCHEMA_FAILURES: &str = "PostgresSchema";
/// The failures of the data migrations.
pub const DATA_MIGRATION_FAILURES: &str = "DataMigration";
/// The failures of the startup migrations.
pub const STARTUP_MIGRATION_FAILURES: &str = "StartupMigration";

/// The runners a run may name (`MigrationRunRunner`).
const RUN_RUNNERS: &[&str] = &["MigrateJob", "AppBoot"];
/// The states a run may be in (`MigrationRunStatus`).
const RUN_STATUSES: &[&str] = &["Running", "Failed", "Done"];
/// The steps a run may be on (`MigrationRunPhase`).
const RUN_PHASES: &[&str] = &[
    "MajorVersionCheck",
    "PreUpgradeBackup",
    "PostgresSchema",
    "ClickhouseSchema",
    "DataMigration",
    "StartupMigration",
];
/// The states a ClickHouse schema sync may end in (`ClickhouseSchemaSyncStatus`).
const SYNC_STATUSES: &[&str] = &["Done", "Failed"];
/// What a sync could not do (`ClickhouseSchemaIssueKind`).
const SYNC_ISSUE_KINDS: &[&str] = &[
    "ColumnType",
    "ColumnNotAdded",
    "ViewLeftOut",
    "ViewLeftAsItIs",
    "ViewFailed",
];

const LATEST_MIGRATION_RUNS_QUERY: &str = r#"SELECT "appVersion", "runner", "hostName", "status", "phase",
       "migrationName", "migrationIndex", "migrationTotal", "errorMessage",
       "startedAt", "heartbeatAt", "migrationStartedAt", "finishedAt",
       now() AS "readAt"
  FROM "MigrationRun"
 ORDER BY "startedAt" DESC
 LIMIT $1"#;

const LATEST_CLICKHOUSE_SCHEMA_SYNC_QUERY: &str = r#"SELECT "appVersion", "hostName", "status", "errorMessage", "issues", "syncedAt"
  FROM "ClickhouseSchemaSync"
 ORDER BY "syncedAt" DESC
 LIMIT 1"#;

const MIGRATION_FAILURES_QUERY: &str = r#"SELECT "migrationName", "errorMessage", "errorStack", "attemptedAt", "hostName", "appVersion"
  FROM "MigrationFailure"
 WHERE "migrationType" = $1 AND "deletedAt" IS NULL
 ORDER BY "attemptedAt" DESC
 LIMIT $2"#;

/// A time as the Node release answers one: ISO-8601, in milliseconds, UTC.
pub(crate) fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `at` cut to the millisecond, as a JavaScript `Date` holds it.
fn to_millis(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(at.timestamp_millis()).unwrap_or(at)
}

/// A text trimmed, or `None` when nothing is left (`textOf`).
fn text_of(value: Option<String>) -> Option<String> {
    value
        .map(|text| ou_config::js::trim(&text).to_string())
        .filter(|text| !text.is_empty())
}

/// `value` when it is one of `values` (`oneOf`).
fn one_of(value: Option<String>, values: &[&str]) -> Option<String> {
    value.filter(|value| values.contains(&value.as_str()))
}

/// Why a read failed, without the credentials a connection string can carry.
fn reason_of(err: &sqlx::Error) -> String {
    scrub_secrets_from_message(&err.to_string())
}

// ---------------------------------------------------------------------------
// The failed attempts (`getMigrationFailures`, `withWhetherApplied`)
// ---------------------------------------------------------------------------

/// A failed attempt a runner recorded in `MigrationFailure`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationFailure {
    /// The migration that failed.
    pub migration_name: String,
    /// Its error, as recorded.
    pub error_message: String,
    /// Its stack, when recorded.
    pub error_stack: Option<String>,
    /// When it was tried.
    pub attempted_at: Option<DateTime<Utc>>,
    /// The host that tried it.
    pub host_name: Option<String>,
    /// The release that tried it.
    pub app_version: Option<String>,
}

impl MigrationFailure {
    /// As the page reads one, with whether the database has applied the
    /// migration since when `applied` is given (`withWhetherApplied`).
    fn to_json(&self, applied: Option<&BTreeSet<String>>) -> Value {
        let mut row = json!({
            "migrationName": self.migration_name,
            "errorMessage": self.error_message,
            "errorStack": self.error_stack,
            "attemptedAt": self.attempted_at.map(iso),
            "hostName": self.host_name,
            "appVersion": self.app_version,
        });
        if let (Some(applied), Some(object)) = (applied, row.as_object_mut()) {
            object.insert(
                "isApplied".to_string(),
                Value::Bool(applied.contains(&self.migration_name)),
            );
        }
        row
    }
}

/// The latest failed attempts of the runner `migration_type`, newest first;
/// none when they cannot be read, as before `MigrationFailure` exists.
pub async fn read_migration_failures(pool: &PgPool, migration_type: &str) -> Vec<MigrationFailure> {
    let rows = sqlx::query(MIGRATION_FAILURES_QUERY)
        .bind(migration_type)
        .bind(MAX_MIGRATION_FAILURES)
        .fetch_all(pool)
        .await;
    let Ok(rows) = rows else {
        tracing::debug!(
            "OneUptime Health: MigrationFailure could not be read (its migration may be pending); reporting no failures"
        );
        return Vec::new();
    };
    rows.iter()
        .map(|row| {
            let text = |column: &str| {
                row.try_get::<Option<String>, _>(column)
                    .ok()
                    .flatten()
                    .filter(|text| !text.is_empty())
            };
            // Scrubbed again as it is read, though masked as it was written:
            // a row an older release recorded was not (#13393).
            MigrationFailure {
                migration_name: text("migrationName").unwrap_or_default(),
                error_message: text("errorMessage")
                    .map(|message| scrub_secrets_from_message(&message))
                    .unwrap_or_default(),
                error_stack: text("errorStack").map(|stack| scrub_secrets_from_message(&stack)),
                attempted_at: row
                    .try_get::<Option<DateTime<Utc>>, _>("attemptedAt")
                    .ok()
                    .flatten(),
                host_name: text("hostName"),
                app_version: text("appVersion"),
            }
        })
        .collect()
}

fn failures_json(failures: &[MigrationFailure], applied: Option<&BTreeSet<String>>) -> Vec<Value> {
    failures
        .iter()
        .map(|failure| failure.to_json(applied))
        .collect()
}

fn last_failed_at(failures: &[MigrationFailure]) -> Value {
    failures
        .first()
        .and_then(|failure| failure.attempted_at)
        .map_or(Value::Null, |at| Value::String(iso(at)))
}

// ---------------------------------------------------------------------------
// The schema migrations (`getPostgresMigrationStatus`)
// ---------------------------------------------------------------------------

/// What was read of the database for one runner.
#[derive(Debug)]
pub enum Read<T> {
    /// No database to read.
    NoDatabase,
    /// The read failed: why.
    Failed(String),
    /// What it read.
    Rows(T),
}

/// The applied schema migrations, as `migrations` holds them, oldest first.
pub type AppliedSchemaMigrations = Vec<(String, Option<i64>)>;

/// The schema migrations' status, from the migrations this release ships
/// (`defined`, in order), the rows of `migrations` (oldest first) and the
/// runner's failed attempts.
pub fn postgres_status(
    defined: &[String],
    applied: Read<AppliedSchemaMigrations>,
    failures: &[MigrationFailure],
) -> Value {
    // The newest it ships, by the time its name ends with; the last of equals.
    let mut latest_defined: Option<(&str, i64)> = None;
    for name in defined {
        let timestamp = migration_timestamp(name, None).unwrap_or(0);
        if latest_defined.is_none_or(|(_, latest)| timestamp >= latest) {
            latest_defined = Some((name.as_str(), timestamp));
        }
    }
    let mut status = json!({
        "connected": false,
        "isUpToDate": false,
        "totalDefined": defined.len(),
        "totalApplied": 0,
        "totalPending": 0,
        "latestDefinedMigration": latest_defined.map(|(name, _)| json!({
            "name": name,
            "timestamp": migration_timestamp(name, None),
        })),
        "latestAppliedMigration": Value::Null,
        "pendingMigrations": [],
        "migrationsAhead": [],
        "recentFailures": [],
        "lastFailedAt": Value::Null,
    });
    let Some(object) = status.as_object_mut() else {
        return status;
    };
    let rows = match applied {
        Read::NoDatabase => return status,
        Read::Failed(reason) => {
            object.insert("error".to_string(), Value::String(reason));
            return status;
        }
        Read::Rows(rows) => rows,
    };
    let applied_names: BTreeSet<String> = rows.iter().map(|(name, _)| name.clone()).collect();
    let pending: Vec<&String> = defined
        .iter()
        .filter(|name| !applied_names.contains(name.as_str()))
        .collect();
    let known: BTreeSet<String> = defined.iter().cloned().collect();
    object.insert("connected".to_string(), Value::Bool(true));
    object.insert("totalApplied".to_string(), json!(rows.len()));
    object.insert("totalPending".to_string(), json!(pending.len()));
    object.insert("isUpToDate".to_string(), Value::Bool(pending.is_empty()));
    object.insert("pendingMigrations".to_string(), json!(pending));
    object.insert(
        "migrationsAhead".to_string(),
        json!(schema_migrations_ahead(&known, &rows)),
    );
    if let Some((name, timestamp)) = rows.last() {
        object.insert(
            "latestAppliedMigration".to_string(),
            json!({ "name": name, "timestamp": timestamp }),
        );
    }
    object.insert(
        "recentFailures".to_string(),
        Value::Array(failures_json(failures, Some(&applied_names))),
    );
    object.insert("lastFailedAt".to_string(), last_failed_at(failures));
    status
}

async fn read_applied_schema_migrations(pool: &PgPool) -> Read<AppliedSchemaMigrations> {
    match sqlx::query_as::<_, (String, Option<i64>)>(
        r#"SELECT "name", "timestamp"::bigint FROM "migrations" ORDER BY "timestamp" ASC, "id" ASC"#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => Read::Rows(rows),
        Err(err) => {
            tracing::error!(error = %err, "OneUptime Health: the PostgreSQL migration status could not be read");
            Read::Failed(reason_of(&err))
        }
    }
}

// ---------------------------------------------------------------------------
// The data migrations (`getDataMigrationStatus`, `readAppliedDataMigrations`)
// ---------------------------------------------------------------------------

/// The executed rows of `DataMigrations`: name, and when it ran.
pub type ExecutedDataMigrations = Vec<(String, Option<DateTime<Utc>>)>;

/// The data migrations' status, from the ones this release ships
/// (`defined`, in the order they run), the executed rows of
/// `DataMigrations`, the runner's failed attempts, and the schema
/// migrations this release ships (`schema_defined`), whose newest says
/// which release that migrated the database is ahead of this one.
pub fn data_migrations_status(
    defined: &[String],
    executed: Read<ExecutedDataMigrations>,
    failures: &[MigrationFailure],
    schema_defined: &[String],
) -> Value {
    let mut status = json!({
        "connected": false,
        "isUpToDate": false,
        "totalDefined": defined.len(),
        "totalApplied": 0,
        "totalPending": 0,
        "latestDefinedMigration": defined.last().map(|name| json!({ "name": name })),
        "lastExecutedMigration": Value::Null,
        "nextPendingMigration": Value::Null,
        "pendingMigrations": [],
        "migratedBy": Value::Null,
        "recentFailures": [],
        "lastFailedAt": Value::Null,
    });
    let Some(object) = status.as_object_mut() else {
        return status;
    };
    let rows = match executed {
        Read::NoDatabase => return status,
        Read::Failed(reason) => {
            object.insert("error".to_string(), Value::String(reason));
            return status;
        }
        Read::Rows(rows) => rows,
    };
    // Only the migrations this release ships count: a renamed one, or a
    // job's done marker, is no migration of it.
    let known: BTreeSet<&str> = defined.iter().map(String::as_str).collect();
    let applied: Vec<&(String, Option<DateTime<Utc>>)> = rows
        .iter()
        .filter(|(name, _)| known.contains(name.as_str()))
        .collect();
    let applied_names: BTreeSet<&str> = applied.iter().map(|(name, _)| name.as_str()).collect();
    let pending: Vec<&String> = defined
        .iter()
        .filter(|name| !applied_names.contains(name.as_str()))
        .collect();
    // The latest run: the last of those run at the latest millisecond.
    let mut last_executed: Option<(&str, DateTime<Utc>)> = None;
    for (name, executed_at) in &applied {
        if let Some(at) = executed_at.map(to_millis) {
            if last_executed.is_none_or(|(_, latest)| at >= latest) {
                last_executed = Some((name.as_str(), at));
            }
        }
    }
    object.insert("connected".to_string(), Value::Bool(true));
    object.insert("totalApplied".to_string(), json!(applied_names.len()));
    object.insert("totalPending".to_string(), json!(pending.len()));
    object.insert("isUpToDate".to_string(), Value::Bool(pending.is_empty()));
    object.insert(
        "nextPendingMigration".to_string(),
        pending.first().map_or(Value::Null, |name| json!(name)),
    );
    object.insert("pendingMigrations".to_string(), json!(pending));
    if let Some((name, at)) = last_executed {
        object.insert(
            "lastExecutedMigration".to_string(),
            json!({ "name": name, "executedAt": iso(at) }),
        );
    }
    // Any executed row: a newer release's own data migrations too.
    let executed_names: BTreeSet<String> = rows.iter().map(|(name, _)| name.clone()).collect();
    object.insert(
        "recentFailures".to_string(),
        Value::Array(failures_json(failures, Some(&executed_names))),
    );
    object.insert("lastFailedAt".to_string(), last_failed_at(failures));
    let migrated_by = newest_migration_timestamp(schema_defined.iter().map(String::as_str))
        .and_then(|newest| {
            migrated_by_ahead(rows.iter().map(|(name, at)| (name.as_str(), *at)), newest)
        });
    object.insert(
        "migratedBy".to_string(),
        migrated_by.map_or(
            Value::Null,
            |(version, at)| json!({ "version": version, "at": iso(at) }),
        ),
    );
    status
}

async fn read_executed_data_migrations(pool: &PgPool) -> Read<ExecutedDataMigrations> {
    match sqlx::query_as::<_, (String, Option<DateTime<Utc>>)>(
        r#"SELECT "name", "executedAt" FROM "DataMigrations" WHERE "executed" = true"#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => Read::Rows(rows),
        Err(err) => {
            tracing::error!(error = %err, "OneUptime Health: the data migration status could not be read");
            Read::Failed(reason_of(&err))
        }
    }
}

// ---------------------------------------------------------------------------
// The runs of the migrations (`MigrationRunReader`, `MigrationRunUtil`)
// ---------------------------------------------------------------------------

/// A run of the migrations as `MigrationRun` holds it, read strictly
/// (`MigrationRunSnapshot`): its times are the database's, in milliseconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationRunSnapshot {
    /// The release whose migrations it applies.
    pub app_version: String,
    /// `MigrateJob` or `AppBoot`.
    pub runner: String,
    /// Where it runs.
    pub host_name: Option<String>,
    /// `Running`, `Failed` or `Done`.
    pub status: String,
    /// The step it is on.
    pub phase: Option<String>,
    /// The migration it is on, or failed at.
    pub migration_name: Option<String>,
    /// Its place among the step's migrations, from 1.
    pub migration_index: Option<i64>,
    /// How many the step applies.
    pub migration_total: Option<i64>,
    /// Why it failed.
    pub error_message: Option<String>,
    /// When it started.
    pub started_at: DateTime<Utc>,
    /// When it last said it goes on.
    pub heartbeat_at: DateTime<Utc>,
    /// When the migration it is on started.
    pub migration_started_at: Option<DateTime<Utc>>,
    /// When it ended.
    pub finished_at: Option<DateTime<Utc>>,
    /// When it was read, by the database's clock.
    pub read_at: DateTime<Utc>,
}

/// What a row of `MigrationRun` holds, before it is read strictly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationRunRow {
    /// `appVersion`.
    pub app_version: Option<String>,
    /// `runner`.
    pub runner: Option<String>,
    /// `hostName`.
    pub host_name: Option<String>,
    /// `status`.
    pub status: Option<String>,
    /// `phase`.
    pub phase: Option<String>,
    /// `migrationName`.
    pub migration_name: Option<String>,
    /// `migrationIndex`.
    pub migration_index: Option<i64>,
    /// `migrationTotal`.
    pub migration_total: Option<i64>,
    /// `errorMessage`.
    pub error_message: Option<String>,
    /// `startedAt`.
    pub started_at: Option<DateTime<Utc>>,
    /// `heartbeatAt`.
    pub heartbeat_at: Option<DateTime<Utc>>,
    /// `migrationStartedAt`.
    pub migration_started_at: Option<DateTime<Utc>>,
    /// `finishedAt`.
    pub finished_at: Option<DateTime<Utc>>,
    /// `readAt`: the database's `now()`.
    pub read_at: Option<DateTime<Utc>>,
}

impl MigrationRunSnapshot {
    /// A run as its row holds it, or `None` without its release, runner,
    /// status or times (`MigrationRunUtil.read`).
    pub fn read(row: MigrationRunRow) -> Option<Self> {
        let count = |value: Option<i64>| value.filter(|count| *count >= 0);
        Some(Self {
            app_version: text_of(row.app_version)?,
            runner: one_of(row.runner, RUN_RUNNERS)?,
            host_name: text_of(row.host_name),
            status: one_of(row.status, RUN_STATUSES)?,
            phase: one_of(row.phase, RUN_PHASES),
            migration_name: text_of(row.migration_name),
            migration_index: count(row.migration_index),
            migration_total: count(row.migration_total),
            error_message: text_of(row.error_message)
                .map(|message| scrub_secrets_from_message(&message)),
            started_at: row.started_at.map(to_millis)?,
            heartbeat_at: row.heartbeat_at.map(to_millis)?,
            migration_started_at: row.migration_started_at.map(to_millis),
            finished_at: row.finished_at.map(to_millis),
            read_at: row.read_at.map(to_millis)?,
        })
    }

    /// As the page reads it (`MigrationRunSnapshot`).
    pub fn to_json(&self) -> Value {
        json!({
            "appVersion": self.app_version,
            "runner": self.runner,
            "hostName": self.host_name,
            "status": self.status,
            "phase": self.phase,
            "migrationName": self.migration_name,
            "migrationIndex": self.migration_index,
            "migrationTotal": self.migration_total,
            "errorMessage": self.error_message,
            "startedAt": iso(self.started_at),
            "heartbeatAt": iso(self.heartbeat_at),
            "migrationStartedAt": self.migration_started_at.map(iso),
            "finishedAt": self.finished_at.map(iso),
            "readAt": iso(self.read_at),
        })
    }

    /// How long before it was read the run last said it goes on (`getSilentForMs`).
    pub fn silent_for_ms(&self) -> i64 {
        (self.read_at - self.heartbeat_at).num_milliseconds().max(0)
    }

    /// Still marked running, but silent for longer than
    /// [`MIGRATION_RUN_STOPPED_AFTER_MS`] (`isStopped`).
    pub fn is_stopped(&self) -> bool {
        self.status == "Running" && self.silent_for_ms() > MIGRATION_RUN_STOPPED_AFTER_MS
    }

    /// How long what it is on has run: the migration it is on, else the run;
    /// once it has ended, until it ended (`getRunningForMs`).
    pub fn running_for_ms(&self) -> i64 {
        let end = if self.status == "Running" {
            if self.is_stopped() {
                self.heartbeat_at
            } else {
                self.read_at
            }
        } else {
            self.finished_at.unwrap_or(self.heartbeat_at)
        };
        let start = match (&self.migration_name, self.migration_started_at) {
            (Some(_), Some(at)) => at,
            _ => self.started_at,
        };
        (end - start).num_milliseconds().max(0)
    }
}

/// The latest runs, newest first, those that do not read left out; `None`
/// when they cannot be read, as before `MigrationRun` exists.
pub async fn read_latest_migration_runs(pool: &PgPool) -> Option<Vec<MigrationRunSnapshot>> {
    let rows = sqlx::query(LATEST_MIGRATION_RUNS_QUERY)
        .bind(LATEST_MIGRATION_RUNS_READ)
        .fetch_all(pool)
        .await
        .ok()?;
    Some(
        rows.iter()
            .filter_map(|row| {
                let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
                let time = |column: &str| {
                    row.try_get::<Option<DateTime<Utc>>, _>(column)
                        .ok()
                        .flatten()
                };
                let count = |column: &str| {
                    row.try_get::<Option<i32>, _>(column)
                        .ok()
                        .flatten()
                        .map(i64::from)
                };
                MigrationRunSnapshot::read(MigrationRunRow {
                    app_version: text("appVersion"),
                    runner: text("runner"),
                    host_name: text("hostName"),
                    status: text("status"),
                    phase: text("phase"),
                    migration_name: text("migrationName"),
                    migration_index: count("migrationIndex"),
                    migration_total: count("migrationTotal"),
                    error_message: text("errorMessage"),
                    started_at: time("startedAt"),
                    heartbeat_at: time("heartbeatAt"),
                    migration_started_at: time("migrationStartedAt"),
                    finished_at: time("finishedAt"),
                    read_at: time("readAt"),
                })
            })
            .collect(),
    )
}

// ---------------------------------------------------------------------------
// An upgrade that has not finished (`UpgradeHealthUtil.fromRuns`)
// ---------------------------------------------------------------------------

/// A failed attempt, as an upgrade reads it (`UpgradeMigrationFailure`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeFailure {
    /// The migration.
    pub migration_name: String,
    /// Its error.
    pub error_message: String,
    /// When it was tried.
    pub attempted_at: Option<DateTime<Utc>>,
    /// The release that tried it.
    pub app_version: Option<String>,
    /// Whether the database has applied the migration since.
    pub is_applied: bool,
}

impl UpgradeFailure {
    /// `failure`, the database having applied its migration or not; `None`
    /// without a migration's name (`readFailures`).
    pub fn of(failure: &MigrationFailure, is_applied: bool) -> Option<Self> {
        let name = ou_config::js::trim(&failure.migration_name);
        (!name.is_empty()).then(|| Self {
            migration_name: name.to_string(),
            error_message: failure.error_message.clone(),
            attempted_at: failure.attempted_at.map(to_millis),
            app_version: failure.app_version.clone(),
            is_applied,
        })
    }
}

/// The release an upgrade goes to, as the page names it.
fn target_version(version: &str) -> String {
    version_util::canonicalize(version).unwrap_or_else(|| version.to_string())
}

/// An upgrade to a newer release than `current` that has not finished: the
/// latest run of a newer release says how it goes; without one, the
/// failures its migrations recorded say whether it stopped. `None` when
/// there is none (`UpgradeHealthUtil.fromRuns`).
pub fn upgrade_from_runs(
    current: &str,
    runs: &[MigrationRunSnapshot],
    failures: &[UpgradeFailure],
    now: DateTime<Utc>,
) -> Option<Value> {
    match runs
        .iter()
        .find(|run| version_util::is_newer(&run.app_version, current))
    {
        Some(run) => upgrade_from_run(run),
        None => upgrade_from_failures(current, failures, now),
    }
}

/// A newer release's run as an upgrade: being applied while its heartbeat
/// goes on, stopped once silent, failed with its error; none once done, or
/// once it stopped or failed two days before it was read (`fromRun`).
fn upgrade_from_run(run: &MigrationRunSnapshot) -> Option<Value> {
    let mut upgrade = Map::new();
    upgrade.insert(
        "targetVersion".to_string(),
        json!(target_version(&run.app_version)),
    );
    upgrade.insert("state".to_string(), json!("running"));
    upgrade.insert(
        "migrationName".to_string(),
        json!(run.migration_name.clone().unwrap_or_default()),
    );
    upgrade.insert(
        "reason".to_string(),
        json!(run
            .error_message
            .clone()
            .unwrap_or_else(|| UPGRADE_NO_ERROR_RECORDED.to_string())),
    );
    upgrade.insert("failedAt".to_string(), Value::Null);
    upgrade.insert("migrationIndex".to_string(), json!(run.migration_index));
    upgrade.insert("migrationTotal".to_string(), json!(run.migration_total));
    match run.status.as_str() {
        "Done" => None,
        "Running" if !run.is_stopped() => {
            upgrade.insert("runningForMs".to_string(), json!(run.running_for_ms()));
            Some(Value::Object(upgrade))
        }
        "Running" => {
            let silent_for = run.silent_for_ms();
            (silent_for <= UPGRADE_FAILURE_SHOWN_FOR_MS).then(|| {
                upgrade.insert("state".to_string(), json!("stopped"));
                upgrade.insert("silentForMs".to_string(), json!(silent_for));
                Value::Object(upgrade)
            })
        }
        _ => {
            let failed_at = run.finished_at.unwrap_or(run.heartbeat_at);
            if (run.read_at - failed_at).num_milliseconds() > UPGRADE_FAILURE_SHOWN_FOR_MS {
                return None;
            }
            upgrade.insert("state".to_string(), json!("failed"));
            upgrade.insert("failedAt".to_string(), json!(iso(failed_at)));
            // Refused for skipping a major version, before it migrated anything.
            if run.phase.as_deref() == Some("MajorVersionCheck") {
                upgrade.insert("isMajorVersionSkip".to_string(), Value::Bool(true));
            }
            Some(Value::Object(upgrade))
        }
    }
}

/// The upgrade that stopped, from the failures: the latest, in the last two
/// days, of a migration the database has not applied, that a release newer
/// than `current` ran (`fromFailures`).
fn upgrade_from_failures(
    current: &str,
    failures: &[UpgradeFailure],
    now: DateTime<Utc>,
) -> Option<Value> {
    let mut latest: Option<(&UpgradeFailure, DateTime<Utc>)> = None;
    for failure in failures {
        let Some(at) = failure.attempted_at else {
            continue;
        };
        let is_newer = failure
            .app_version
            .as_deref()
            .is_some_and(|version| version_util::is_newer(version, current));
        if failure.is_applied
            || !is_newer
            || (now - at).num_milliseconds() > UPGRADE_FAILURE_SHOWN_FOR_MS
            || latest.is_some_and(|(_, latest_at)| at <= latest_at)
        {
            continue;
        }
        latest = Some((failure, at));
    }
    let (failure, at) = latest?;
    let reason = ou_config::js::trim(&failure.error_message);
    Some(json!({
        "targetVersion": target_version(failure.app_version.as_deref().unwrap_or_default()),
        "state": "failed",
        "migrationName": failure.migration_name,
        "reason": if reason.is_empty() { UPGRADE_NO_ERROR_RECORDED } else { reason },
        "failedAt": iso(at),
    }))
}

// ---------------------------------------------------------------------------
// The ClickHouse schema sync (`ClickhouseSchemaSyncLog.readLatest`)
// ---------------------------------------------------------------------------

/// What one sync could not do, read strictly: `None` without its kind or
/// table (`ClickhouseSchemaSyncUtil.readIssue`).
fn read_sync_issue(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    let text = |key: &str| text_of(object.get(key).and_then(Value::as_str).map(str::to_string));
    let kind = one_of(
        object
            .get("kind")
            .and_then(Value::as_str)
            .map(str::to_string),
        SYNC_ISSUE_KINDS,
    )?;
    let table = text("table")?;
    Some(json!({
        "kind": kind,
        "table": table,
        "column": text("column"),
        "view": text("view"),
        "telemetry": text("telemetry"),
        "expectedType": text("expectedType"),
        "actualType": text("actualType"),
        "isAggregate": object.get("isAggregate") == Some(&Value::Bool(true)),
        "reason": text("reason").map(|reason| scrub_secrets_from_message(&reason)),
    }))
}

/// The latest sync as the page reads it, or `None` without its release,
/// status or time (`ClickhouseSchemaSyncUtil.read`).
pub fn read_clickhouse_schema_sync(
    app_version: Option<String>,
    host_name: Option<String>,
    status: Option<String>,
    error_message: Option<String>,
    issues: Option<Value>,
    synced_at: Option<DateTime<Utc>>,
) -> Option<Value> {
    let app_version = text_of(app_version)?;
    let status = one_of(status, SYNC_STATUSES)?;
    let synced_at = synced_at.map(to_millis)?;
    let issues: Vec<Value> = issues
        .as_ref()
        .and_then(Value::as_array)
        .map(|issues| issues.iter().filter_map(read_sync_issue).collect())
        .unwrap_or_default();
    Some(json!({
        "appVersion": app_version,
        "hostName": text_of(host_name),
        "status": status,
        "errorMessage": text_of(error_message).map(|message| scrub_secrets_from_message(&message)),
        "issues": issues,
        "syncedAt": iso(synced_at),
    }))
}

async fn read_latest_clickhouse_schema_sync(pool: &PgPool) -> Option<Value> {
    let row = sqlx::query(LATEST_CLICKHOUSE_SCHEMA_SYNC_QUERY)
        .fetch_optional(pool)
        .await
        .ok()??;
    let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
    read_clickhouse_schema_sync(
        text("appVersion"),
        text("hostName"),
        text("status"),
        text("errorMessage"),
        row.try_get::<Option<Value>, _>("issues").ok().flatten(),
        row.try_get::<Option<DateTime<Utc>>, _>("syncedAt")
            .ok()
            .flatten(),
    )
}

// ---------------------------------------------------------------------------
// The answer (`getMigrationStatus`)
// ---------------------------------------------------------------------------

/// `names` without the ones seen before (`distinctNames`): a name is one
/// migration, however often it is listed.
fn distinct(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    names
        .into_iter()
        .filter(|name| seen.insert(name.clone()))
        .collect()
}

/// The migrations this release ships: its baseline's TypeORM migrations, by
/// their time (`SchemaMigrationList.getNames`), and its data migrations, in
/// the order they run; none when the baseline cannot be read.
pub fn shipped_migrations() -> (Vec<String>, Vec<String>) {
    read_shipped_migrations().unwrap_or_else(|err| {
        tracing::error!(error = %err, "OneUptime Health: the migrations this release ships could not be read");
        (Vec::new(), Vec::new())
    })
}

/// [`shipped_migrations`], or why its baseline could not be read.
pub fn read_shipped_migrations() -> Result<(Vec<String>, Vec<String>), String> {
    let baseline = ou_db_pg::Baseline::embedded().map_err(|err| err.to_string())?;
    let mut schema: Vec<&ou_db_pg::TypeOrmMigration> =
        baseline.typeorm_migrations().iter().collect();
    // A stable sort, as TypeORM's: equal times keep their order.
    schema.sort_by_key(|migration| migration.timestamp);
    Ok((
        distinct(schema.into_iter().map(|migration| migration.name.clone())),
        distinct(baseline.data_migrations().iter().cloned()),
    ))
}

/// What the database holds of the migrations, for [`migration_status`].
#[derive(Debug)]
pub struct MigrationRecords {
    /// The rows of `migrations`, oldest first.
    pub schema: Read<AppliedSchemaMigrations>,
    /// The executed rows of `DataMigrations`.
    pub data: Read<ExecutedDataMigrations>,
    /// The schema migrations' failed attempts, newest first.
    pub schema_failures: Vec<MigrationFailure>,
    /// The data migrations' failed attempts, newest first.
    pub data_failures: Vec<MigrationFailure>,
    /// The startup migrations' failed attempts, newest first.
    pub startup_failures: Vec<MigrationFailure>,
    /// The latest runs, newest first; `None` when they cannot be read.
    pub runs: Option<Vec<MigrationRunSnapshot>>,
    /// The latest ClickHouse schema sync, as the page reads it.
    pub clickhouse_schema: Option<Value>,
}

impl MigrationRecords {
    /// Nothing read: there is no database.
    pub fn without_database() -> Self {
        Self {
            schema: Read::NoDatabase,
            data: Read::NoDatabase,
            schema_failures: Vec::new(),
            data_failures: Vec::new(),
            startup_failures: Vec::new(),
            runs: None,
            clickhouse_schema: None,
        }
    }

    /// What the database `pool` holds.
    pub async fn read(pool: &PgPool) -> Self {
        let (
            schema,
            data,
            schema_failures,
            data_failures,
            startup_failures,
            runs,
            clickhouse_schema,
        ) = tokio::join!(
            read_applied_schema_migrations(pool),
            read_executed_data_migrations(pool),
            read_migration_failures(pool, POSTGRES_SCHEMA_FAILURES),
            read_migration_failures(pool, DATA_MIGRATION_FAILURES),
            read_migration_failures(pool, STARTUP_MIGRATION_FAILURES),
            read_latest_migration_runs(pool),
            read_latest_clickhouse_schema_sync(pool),
        );
        Self {
            schema,
            data,
            schema_failures,
            data_failures,
            startup_failures,
            runs,
            clickhouse_schema,
        }
    }
}

/// The answer for a server running `current_version`, shipping the schema
/// migrations `schema_defined` and the data migrations `data_defined`, at
/// `now`.
pub fn migration_status(
    current_version: &str,
    schema_defined: &[String],
    data_defined: &[String],
    records: MigrationRecords,
    now: DateTime<Utc>,
) -> Value {
    let schema_applied: BTreeSet<String> = match &records.schema {
        Read::Rows(rows) => rows.iter().map(|(name, _)| name.clone()).collect(),
        _ => BTreeSet::new(),
    };
    let data_executed: BTreeSet<String> = match &records.data {
        Read::Rows(rows) => rows.iter().map(|(name, _)| name.clone()).collect(),
        _ => BTreeSet::new(),
    };
    // A runner that could not be read reports no failures, as Node's does.
    let schema_read = matches!(records.schema, Read::Rows(_));
    let data_read = matches!(records.data, Read::Rows(_));
    let upgrade_failures: Vec<UpgradeFailure> = records
        .schema_failures
        .iter()
        .filter(|_| schema_read)
        .filter_map(|failure| {
            UpgradeFailure::of(failure, schema_applied.contains(&failure.migration_name))
        })
        .chain(
            records
                .data_failures
                .iter()
                .filter(|_| data_read)
                .filter_map(|failure| {
                    UpgradeFailure::of(failure, data_executed.contains(&failure.migration_name))
                }),
        )
        .collect();
    let runs = records.runs.unwrap_or_default();
    let upgrade = upgrade_from_runs(current_version, &runs, &upgrade_failures, now);
    let run = runs.first().map(MigrationRunSnapshot::to_json);
    json!({
        "postgres": postgres_status(schema_defined, records.schema, &records.schema_failures),
        "dataMigrations": data_migrations_status(
            data_defined,
            records.data,
            &records.data_failures,
            schema_defined,
        ),
        "upgrade": upgrade,
        "run": run,
        "clickhouseSchema": records.clickhouse_schema,
        "startupMigrations": {
            "recentFailures": failures_json(&records.startup_failures, None),
        },
    })
}

/// The answer of `GET /api/admin/health/migrations` for `state`.
pub async fn collect_migration_status(state: &AdminState) -> Value {
    let (schema_defined, data_defined) = shipped_migrations();
    let records = match state.postgres_pool() {
        Some(pool) => MigrationRecords::read(pool).await,
        None => MigrationRecords::without_database(),
    };
    migration_status(
        state.app_version(),
        &schema_defined,
        &data_defined,
        records,
        Utc::now(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        DateTime::parse_from_rfc3339(text).map(|at| at.with_timezone(&Utc))
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    fn failure(
        name: &str,
        version: &str,
        attempted_at: &str,
    ) -> Result<MigrationFailure, chrono::ParseError> {
        Ok(MigrationFailure {
            migration_name: name.to_string(),
            error_message: format!("{name} failed: relation \"Thing\" does not exist"),
            error_stack: Some(format!("Error: {name} failed\n    at run (migrate.rs)")),
            attempted_at: Some(at(attempted_at)?),
            host_name: Some("oneuptime-migrate-7c9d".to_string()),
            app_version: Some(version.to_string()),
        })
    }

    fn run(
        status: &str,
        heartbeat_at: &str,
        read_at: &str,
    ) -> Result<MigrationRunSnapshot, chrono::ParseError> {
        Ok(MigrationRunSnapshot {
            app_version: "19.0.0".to_string(),
            runner: "MigrateJob".to_string(),
            host_name: Some("oneuptime-migrate-7c9d".to_string()),
            status: status.to_string(),
            phase: Some("PostgresSchema".to_string()),
            migration_name: Some("AddB1800000000000".to_string()),
            migration_index: Some(2),
            migration_total: Some(3),
            error_message: (status == "Failed")
                .then(|| "relation \"Thing\" does not exist".to_string()),
            started_at: at("2026-12-16T09:00:00.000Z")?,
            heartbeat_at: at(heartbeat_at)?,
            migration_started_at: Some(at("2026-12-16T09:10:00.000Z")?),
            finished_at: (status != "Running").then_some(at(heartbeat_at)?),
            read_at: at(read_at)?,
        })
    }

    /// Records of every kind the page shows: a newer release's upgrade that
    /// failed, migrations pending and ahead, failed attempts of each runner,
    /// and a ClickHouse schema sync that could not change a column.
    fn upgraded_records() -> Result<MigrationRecords, Box<dyn std::error::Error>> {
        let issues = json!([
            {
                "kind": "ColumnType",
                "table": "LogItemV2",
                "column": "body",
                "expectedType": "String",
                "actualType": "LowCardinality(String)",
                "isAggregate": false
            },
            { "kind": "NotAKind", "table": "LogItemV2" }
        ]);
        Ok(MigrationRecords {
            schema: Read::Rows(vec![
                ("AddA1700000000000".to_string(), Some(1_700_000_000_000)),
                ("AddC1900000000000".to_string(), Some(1_900_000_000_000)),
            ]),
            data: Read::Rows(vec![
                (
                    "MigrateA".to_string(),
                    Some(at("2026-12-01T10:00:00.000Z")?),
                ),
                (
                    "MigratedBy:1900000000000:19.0.0".to_string(),
                    Some(at("2026-12-16T09:05:00.000Z")?),
                ),
            ]),
            schema_failures: vec![failure(
                "AddB1800000000000",
                "19.0.0",
                "2026-12-16T09:20:00.000Z",
            )?],
            data_failures: vec![failure("MigrateB", "19.0.0", "2026-12-16T09:15:00.000Z")?],
            startup_failures: vec![failure(
                "BackfillProbeRegion",
                "18.8.0",
                "2026-12-16T08:00:00.000Z",
            )?],
            runs: Some(vec![run(
                "Failed",
                "2026-12-16T09:20:00.000Z",
                "2026-12-16T09:30:00.000Z",
            )?]),
            clickhouse_schema: read_clickhouse_schema_sync(
                Some("19.0.0".to_string()),
                Some("oneuptime-migrate-7c9d".to_string()),
                Some("Failed".to_string()),
                Some("ALTER TABLE LogItemV2 failed".to_string()),
                Some(issues),
                Some(at("2026-12-16T09:12:00.000Z")?),
            ),
        })
    }

    /// `rust/crates/ou-admin/tests/fixtures/migrations_answer.json` is an
    /// answer of every block the Migrations page shows, which
    /// `packages/Common/Tests/Types/InstallationHealth/RustMigrationsAnswer.test.ts`
    /// reads with the page's own parsers: a change to the answer's shape
    /// fails here until the file is written again
    /// (`UPDATE_MIGRATIONS_ANSWER_FIXTURE=1 cargo nextest run -p ou-admin --lib`),
    /// and there if the page would not read it.
    #[test]
    fn the_answer_is_held_to_what_the_migrations_page_reads() -> TestResult {
        let answer = migration_status(
            "18.8.0",
            &names(&["AddA1700000000000", "AddB1800000000000"]),
            &names(&["MigrateA", "MigrateB"]),
            upgraded_records()?,
            at("2026-12-16T09:30:00.000Z")?,
        );
        let text = format!("{}\n", serde_json::to_string_pretty(&answer)?);
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/migrations_answer.json"
        );
        if std::env::var("UPDATE_MIGRATIONS_ANSWER_FIXTURE").as_deref() == Ok("1") {
            std::fs::write(path, &text)?;
        }
        assert_eq!(std::fs::read_to_string(path)?, text);
        Ok(())
    }

    #[test]
    fn the_schema_migrations_say_what_is_pending_ahead_and_failed() -> TestResult {
        let answer = migration_status(
            "18.8.0",
            &names(&["AddA1700000000000", "AddB1800000000000"]),
            &names(&["MigrateA", "MigrateB"]),
            upgraded_records()?,
            at("2026-12-16T09:30:00.000Z")?,
        );
        let postgres = &answer["postgres"];
        assert_eq!(postgres["connected"], true);
        assert_eq!(postgres["isUpToDate"], false);
        assert_eq!(postgres["totalDefined"], 2);
        assert_eq!(postgres["totalApplied"], 2);
        assert_eq!(postgres["totalPending"], 1);
        assert_eq!(postgres["pendingMigrations"], json!(["AddB1800000000000"]));
        assert_eq!(postgres["migrationsAhead"], json!(["AddC1900000000000"]));
        assert_eq!(
            postgres["latestDefinedMigration"],
            json!({ "name": "AddB1800000000000", "timestamp": 1_800_000_000_000_i64 })
        );
        assert_eq!(
            postgres["latestAppliedMigration"],
            json!({ "name": "AddC1900000000000", "timestamp": 1_900_000_000_000_i64 })
        );
        assert_eq!(postgres["recentFailures"][0]["isApplied"], false);
        assert_eq!(postgres["lastFailedAt"], "2026-12-16T09:20:00.000Z");
        assert!(postgres.get("error").is_none());

        let data = &answer["dataMigrations"];
        assert_eq!(data["connected"], true);
        assert_eq!(data["totalApplied"], 1);
        assert_eq!(data["nextPendingMigration"], "MigrateB");
        assert_eq!(
            data["lastExecutedMigration"],
            json!({ "name": "MigrateA", "executedAt": "2026-12-01T10:00:00.000Z" })
        );
        assert_eq!(
            data["migratedBy"],
            json!({ "version": "19.0.0", "at": "2026-12-16T09:05:00.000Z" })
        );
        assert_eq!(
            data["latestDefinedMigration"],
            json!({ "name": "MigrateB" })
        );

        // The run of 19.0.0 failed ten minutes before it was read.
        assert_eq!(answer["upgrade"]["state"], "failed");
        assert_eq!(answer["upgrade"]["targetVersion"], "19.0.0");
        assert_eq!(answer["upgrade"]["failedAt"], "2026-12-16T09:20:00.000Z");
        assert_eq!(answer["run"]["status"], "Failed");
        assert_eq!(
            answer["clickhouseSchema"]["issues"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );
        assert!(answer["startupMigrations"]["recentFailures"][0]
            .get("isApplied")
            .is_none());
        Ok(())
    }

    #[test]
    fn a_healthy_database_is_up_to_date_with_nothing_to_show() -> TestResult {
        let records = MigrationRecords {
            schema: Read::Rows(vec![
                ("AddA1700000000000".to_string(), Some(1_700_000_000_000)),
                ("AddB1800000000000".to_string(), Some(1_800_000_000_000)),
            ]),
            data: Read::Rows(vec![
                ("MigrateA".to_string(), Some(at("2026-12-01T10:00:00Z")?)),
                ("MigrateB".to_string(), Some(at("2026-12-01T10:00:00Z")?)),
                // A job's done marker is no migration of this release.
                (
                    "ClearStoredLogScreenshots:Log".to_string(),
                    Some(at("2026-12-02T10:00:00Z")?),
                ),
            ]),
            schema_failures: Vec::new(),
            data_failures: Vec::new(),
            startup_failures: Vec::new(),
            runs: Some(Vec::new()),
            clickhouse_schema: None,
        };
        let answer = migration_status(
            "18.8.0",
            &names(&["AddA1700000000000", "AddB1800000000000"]),
            &names(&["MigrateA", "MigrateB"]),
            records,
            at("2026-12-16T09:30:00Z")?,
        );
        for runner in ["postgres", "dataMigrations"] {
            assert_eq!(answer[runner]["connected"], true, "{runner}");
            assert_eq!(answer[runner]["isUpToDate"], true, "{runner}");
            assert_eq!(answer[runner]["totalPending"], 0, "{runner}");
            assert_eq!(answer[runner]["totalApplied"], 2, "{runner}");
            assert_eq!(answer[runner]["recentFailures"], json!([]), "{runner}");
            assert_eq!(answer[runner]["lastFailedAt"], Value::Null, "{runner}");
        }
        assert_eq!(answer["postgres"]["migrationsAhead"], json!([]));
        assert_eq!(answer["dataMigrations"]["migratedBy"], Value::Null);
        assert_eq!(
            answer["dataMigrations"]["nextPendingMigration"],
            Value::Null
        );
        // Of two run at one millisecond, the last listed.
        assert_eq!(
            answer["dataMigrations"]["lastExecutedMigration"]["name"],
            "MigrateB"
        );
        for block in ["upgrade", "run", "clickhouseSchema"] {
            assert_eq!(answer[block], Value::Null, "{block}");
        }
        assert_eq!(answer["startupMigrations"], json!({ "recentFailures": [] }));
        Ok(())
    }

    #[test]
    fn a_runner_that_cannot_be_read_says_why_and_reports_no_failures() -> TestResult {
        let mut records = upgraded_records()?;
        records.schema = Read::Failed("permission denied for table migrations".to_string());
        records.data = Read::NoDatabase;
        records.runs = None;
        let answer = migration_status(
            "18.8.0",
            &names(&["AddA1700000000000"]),
            &names(&["MigrateA"]),
            records,
            at("2026-12-16T09:30:00Z")?,
        );
        assert_eq!(answer["postgres"]["connected"], false);
        assert_eq!(
            answer["postgres"]["error"],
            "permission denied for table migrations"
        );
        assert_eq!(answer["postgres"]["recentFailures"], json!([]));
        assert_eq!(answer["postgres"]["totalDefined"], 1);
        assert_eq!(answer["dataMigrations"]["connected"], false);
        assert!(answer["dataMigrations"].get("error").is_none());
        // Without runs, and without the failures of runners it could not read.
        assert_eq!(answer["upgrade"], Value::Null);
        assert_eq!(answer["run"], Value::Null);
        Ok(())
    }

    #[test]
    fn a_newer_release_run_says_how_its_upgrade_goes() -> TestResult {
        let read_at = "2026-12-16T09:30:00.000Z";
        let going_on = run("Running", "2026-12-16T09:29:30.000Z", read_at)?;
        let upgrade = upgrade_from_run(&going_on).ok_or("an upgrade going on")?;
        assert_eq!(upgrade["state"], "running");
        assert_eq!(upgrade["migrationName"], "AddB1800000000000");
        assert_eq!(upgrade["reason"], UPGRADE_NO_ERROR_RECORDED);
        // Since its migration started, until it was read.
        assert_eq!(upgrade["runningForMs"], 20 * 60 * 1000);
        assert_eq!(upgrade["migrationIndex"], 2);

        let silent = run("Running", "2026-12-16T09:20:00.000Z", read_at)?;
        let upgrade = upgrade_from_run(&silent).ok_or("a stopped upgrade")?;
        assert_eq!(upgrade["state"], "stopped");
        assert_eq!(upgrade["silentForMs"], 10 * 60 * 1000);
        assert!(upgrade.get("runningForMs").is_none());

        let long_silent = run("Running", "2026-12-13T09:20:00.000Z", read_at)?;
        assert_eq!(upgrade_from_run(&long_silent), None);

        assert_eq!(
            upgrade_from_run(&run("Done", "2026-12-16T09:20:00.000Z", read_at)?),
            None
        );

        let mut refused = run("Failed", "2026-12-16T09:00:00.000Z", read_at)?;
        refused.phase = Some("MajorVersionCheck".to_string());
        let upgrade = upgrade_from_run(&refused).ok_or("a refused upgrade")?;
        assert_eq!(upgrade["state"], "failed");
        assert_eq!(upgrade["isMajorVersionSkip"], true);
        assert_eq!(upgrade["reason"], "relation \"Thing\" does not exist");

        let long_failed = run("Failed", "2026-12-14T09:00:00.000Z", read_at)?;
        assert_eq!(upgrade_from_run(&long_failed), None);

        // A run of this release, or an older one, is no upgrade: the failures say.
        let mut own = run("Failed", "2026-12-16T09:00:00.000Z", read_at)?;
        own.app_version = "18.8.0".to_string();
        assert_eq!(upgrade_from_runs("18.8.0", &[own], &[], at(read_at)?), None);
        Ok(())
    }

    #[test]
    fn without_a_run_the_latest_failure_of_a_newer_release_is_the_upgrade() -> TestResult {
        let now = at("2026-12-16T09:30:00.000Z")?;
        let of = |name: &str,
                  version: &str,
                  when: &str,
                  is_applied: bool|
         -> Result<UpgradeFailure, Box<dyn std::error::Error>> {
            UpgradeFailure::of(&failure(name, version, when)?, is_applied)
                .ok_or_else(|| "a failure".into())
        };
        let failures = vec![
            of("Older", "19.0.0", "2026-12-16T08:00:00.000Z", false)?,
            of("Latest", "v19.0.0", "2026-12-16T09:00:00.000Z", false)?,
            of("Applied", "19.0.0", "2026-12-16T09:10:00.000Z", true)?,
            of("OwnRelease", "18.8.0", "2026-12-16T09:20:00.000Z", false)?,
            of("NoVersion", "unknown", "2026-12-16T09:25:00.000Z", false)?,
            of("LongAgo", "19.0.0", "2026-12-13T09:00:00.000Z", false)?,
        ];
        let upgrade = upgrade_from_runs("18.8.0", &[], &failures, now).ok_or("an upgrade")?;
        assert_eq!(
            upgrade,
            json!({
                "targetVersion": "19.0.0",
                "state": "failed",
                "migrationName": "Latest",
                "reason": "Latest failed: relation \"Thing\" does not exist",
                "failedAt": "2026-12-16T09:00:00.000Z",
            })
        );
        let mut silent = failure("Silent", "19.0.0", "2026-12-16T09:00:00.000Z")?;
        silent.error_message = "  ".to_string();
        let upgrade = upgrade_from_failures(
            "18.8.0",
            &[UpgradeFailure::of(&silent, false).ok_or("a failure")?],
            now,
        )
        .ok_or("an upgrade")?;
        assert_eq!(upgrade["reason"], UPGRADE_NO_ERROR_RECORDED);
        assert_eq!(upgrade_from_failures("19.0.0", &failures, now), None);
        Ok(())
    }

    #[test]
    fn a_run_and_a_sync_are_read_as_strictly_as_the_page_reads_them() -> TestResult {
        let row = MigrationRunRow {
            app_version: Some(" 19.0.0 ".to_string()),
            runner: Some("AppBoot".to_string()),
            host_name: Some("  ".to_string()),
            status: Some("Running".to_string()),
            phase: Some("NotAPhase".to_string()),
            migration_index: Some(-1),
            started_at: Some(at("2026-12-16T09:00:00.123456Z")?),
            heartbeat_at: Some(at("2026-12-16T09:01:00Z")?),
            read_at: Some(at("2026-12-16T09:02:00Z")?),
            ..MigrationRunRow::default()
        };
        let snapshot = MigrationRunSnapshot::read(row.clone()).ok_or("a run")?;
        assert_eq!(snapshot.app_version, "19.0.0");
        assert_eq!(snapshot.host_name, None);
        assert_eq!(snapshot.phase, None);
        assert_eq!(snapshot.migration_index, None);
        assert_eq!(snapshot.to_json()["startedAt"], "2026-12-16T09:00:00.123Z");
        for unread in [
            MigrationRunRow {
                app_version: None,
                ..row.clone()
            },
            MigrationRunRow {
                runner: Some("Cron".to_string()),
                ..row.clone()
            },
            MigrationRunRow {
                status: Some("Paused".to_string()),
                ..row.clone()
            },
            MigrationRunRow {
                heartbeat_at: None,
                ..row.clone()
            },
            MigrationRunRow {
                read_at: None,
                ..row.clone()
            },
        ] {
            assert_eq!(MigrationRunSnapshot::read(unread), None);
        }

        let synced_at = Some(at("2026-12-16T09:00:00Z")?);
        let sync = read_clickhouse_schema_sync(
            Some("19.0.0".to_string()),
            None,
            Some("Done".to_string()),
            None,
            None,
            synced_at,
        )
        .ok_or("a sync")?;
        assert_eq!(sync["issues"], json!([]));
        assert_eq!(sync["syncedAt"], "2026-12-16T09:00:00.000Z");
        assert_eq!(
            read_clickhouse_schema_sync(
                Some("19.0.0".to_string()),
                None,
                Some("Running".to_string()),
                None,
                None,
                synced_at
            ),
            None
        );
        assert_eq!(
            read_clickhouse_schema_sync(
                None,
                None,
                Some("Done".to_string()),
                None,
                None,
                synced_at
            ),
            None
        );
        Ok(())
    }

    #[test]
    fn this_release_ships_its_baseline_migrations_in_the_order_they_run() {
        let (schema, data) = shipped_migrations();
        assert!(!schema.is_empty());
        assert!(!data.is_empty());
        let times: Vec<i64> = schema
            .iter()
            .map(|name| migration_timestamp(name, None).unwrap_or(0))
            .collect();
        assert!(times.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(
            schema.iter().collect::<BTreeSet<_>>().len(),
            schema.len(),
            "each schema migration once"
        );
        assert!(data.iter().any(|name| name == "UpdateGlobalConfigFromEnv"));
    }

    #[test]
    fn stored_migration_run_and_clickhouse_sync_errors_are_scrubbed_on_read() -> TestResult {
        let row = MigrationRunRow {
            app_version: Some("19.0.0".to_string()),
            runner: Some("MigrateJob".to_string()),
            status: Some("Failed".to_string()),
            error_message: Some(
                "connect failed for postgres://migrator:pg-secret-99@db.internal:5432/oneuptime"
                    .to_string(),
            ),
            started_at: Some(at("2026-12-16T09:00:00Z")?),
            heartbeat_at: Some(at("2026-12-16T09:01:00Z")?),
            finished_at: Some(at("2026-12-16T09:01:00Z")?),
            read_at: Some(at("2026-12-16T09:02:00Z")?),
            ..MigrationRunRow::default()
        };
        let snapshot = MigrationRunSnapshot::read(row).ok_or("a run")?;
        let error_message = snapshot.error_message.as_deref().unwrap_or_default();
        assert!(!error_message.contains("pg-secret-99"), "{error_message}");
        let upgrade = upgrade_from_run(&snapshot).ok_or("an upgrade")?;
        let reason = upgrade["reason"].as_str().unwrap_or_default();
        assert!(!reason.contains("pg-secret-99"), "{reason}");

        let sync = read_clickhouse_schema_sync(
            Some("19.0.0".to_string()),
            Some("app-1".to_string()),
            Some("Failed".to_string()),
            Some("http://default:ch-secret-42@clickhouse.internal:8123 failed".to_string()),
            Some(json!([
                {
                    "kind": "ViewFailed",
                    "table": "LogItemV2",
                    "reason": "Authorization: Bearer ch-bearer-secret-77"
                }
            ])),
            Some(at("2026-12-16T09:00:00Z")?),
        )
        .ok_or("a sync")?;
        let sync_err = sync["errorMessage"].as_str().unwrap_or_default();
        assert!(!sync_err.contains("ch-secret-42"), "{sync_err}");
        let issue_reason = sync["issues"][0]["reason"].as_str().unwrap_or_default();
        assert!(
            !issue_reason.contains("ch-bearer-secret-77"),
            "{issue_reason}"
        );
        Ok(())
    }
}
