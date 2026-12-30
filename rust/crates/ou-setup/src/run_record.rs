//! The run of the migrate job, where OneUptime Health reads how the
//! migrations go (`MigrationRun`), written as the Node release's
//! `MigrationRunRecorder` writes it for its migrate job
//! (`Server/Utils/Database/MigrationRunRecorder.ts`): one row a run, kept
//! up to date with the phase it is in and the migration it runs, a
//! heartbeat every 15 seconds while it runs (Health reads a run whose
//! heartbeat stopped as stopped), and how it ended.
//!
//! The table is made by a schema migration, so nothing is written until it
//! exists with its key: on a new database, from the first write after the
//! schema. A write that fails is logged once and never stops the migrations.

use crate::failure_log::describe_error;
use crate::{short_text_or, MAX_ERROR_MESSAGE_LENGTH, MAX_SHORT_TEXT_LENGTH};
use ou_config::js;
use sqlx::PgPool;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// How often a running run writes that it still runs
/// (`MIGRATION_RUN_HEARTBEAT_INTERVAL_MS`).
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// The longest migration name a run keeps.
const MAX_MIGRATION_NAME_LENGTH: usize = 500;

const UPSERT_RUN: &str = "INSERT INTO \"MigrationRun\" \
  (\"_id\", \"appVersion\", \"runner\", \"hostName\", \"status\", \"phase\", \"migrationName\", \"migrationIndex\", \"migrationTotal\", \"errorMessage\", \
   \"startedAt\", \"heartbeatAt\", \"migrationStartedAt\", \"finishedAt\", \"version\", \"createdAt\", \"updatedAt\") \
VALUES ($1, $2, $3, $4, $5, $6, $7::varchar, $8, $9, $10, \
  now(), now(), \
  CASE WHEN $7::varchar IS NULL THEN NULL ELSE now() END, \
  CASE WHEN $5::varchar = 'Running' THEN NULL ELSE now() END, \
  1, now(), now()) \
ON CONFLICT (\"_id\") DO UPDATE SET \
  \"status\" = EXCLUDED.\"status\", \
  \"phase\" = EXCLUDED.\"phase\", \
  \"migrationName\" = EXCLUDED.\"migrationName\", \
  \"migrationIndex\" = EXCLUDED.\"migrationIndex\", \
  \"migrationTotal\" = EXCLUDED.\"migrationTotal\", \
  \"errorMessage\" = EXCLUDED.\"errorMessage\", \
  \"heartbeatAt\" = now(), \
  \"migrationStartedAt\" = CASE \
    WHEN EXCLUDED.\"migrationName\" IS NULL THEN NULL \
    WHEN \"MigrationRun\".\"migrationName\" IS NOT DISTINCT FROM EXCLUDED.\"migrationName\" THEN \"MigrationRun\".\"migrationStartedAt\" \
    ELSE now() END, \
  \"finishedAt\" = CASE \
    WHEN EXCLUDED.\"status\" = 'Running' THEN NULL \
    ELSE COALESCE(\"MigrationRun\".\"finishedAt\", now()) END, \
  \"updatedAt\" = now()";

const PRUNE_RUNS: &str =
    "DELETE FROM \"MigrationRun\" WHERE \"startedAt\" < now() - interval '30 days'";

/// Whether the table is there, with the primary key that `ON CONFLICT` needs:
/// a new database has its tables for a while before it has their keys.
const FIND_TABLE: &str = "SELECT EXISTS (SELECT 1 FROM pg_index \
WHERE indrelid = to_regclass('\"MigrationRun\"') AND indisprimary)";

/// Where a run is (`MigrationRunPhase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunPhase {
    /// Refusing an upgrade that skips a major version.
    MajorVersionCheck,
    /// Waiting for the backup an upgrade takes before its migrations
    /// (`pre_upgrade_backup`, #12908).
    PreUpgradeBackup,
    /// The PostgreSQL schema.
    PostgresSchema,
    /// The ClickHouse tables and views.
    ClickhouseSchema,
    /// The data migrations.
    DataMigration,
    /// The startup migrations.
    StartupMigration,
}

impl RunPhase {
    /// As the column holds it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MajorVersionCheck => "MajorVersionCheck",
            Self::PreUpgradeBackup => "PreUpgradeBackup",
            Self::PostgresSchema => "PostgresSchema",
            Self::ClickhouseSchema => "ClickhouseSchema",
            Self::DataMigration => "DataMigration",
            Self::StartupMigration => "StartupMigration",
        }
    }
}

/// How a run is (`MigrationRunStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    /// Still running.
    Running,
    /// Stopped by an error.
    Failed,
    /// Through.
    Done,
}

impl RunStatus {
    /// As the column holds it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Failed => "Failed",
            Self::Done => "Done",
        }
    }
}

#[derive(Debug)]
struct RunState {
    id: Uuid,
    status: RunStatus,
    phase: Option<RunPhase>,
    migration_name: Option<String>,
    migration_index: Option<i32>,
    migration_total: Option<i32>,
    error_message: Option<String>,
}

#[derive(Debug)]
struct Shared {
    pool: Option<PgPool>,
    run: RunState,
    has_table: bool,
    table_looked_up_at: Option<Instant>,
    has_pruned: bool,
    has_warned: bool,
}

/// What every write of a run says the same.
#[derive(Debug, Clone)]
struct RunInfo {
    app_version: String,
    host_name: String,
    heartbeat_interval: Duration,
}

/// The run of one `oneuptime migrate`, written to `MigrationRun`.
#[derive(Debug)]
pub struct RunRecorder {
    shared: Arc<Mutex<Shared>>,
    info: RunInfo,
    heartbeat: std::sync::Mutex<Option<JoinHandle<()>>>,
}

impl RunRecorder {
    /// A run of the migrate job of `app_version`, on this machine, running
    /// (`beginJob`); nothing is written until it has a database.
    pub fn begin_job(app_version: &str) -> Self {
        Self::with_heartbeat(app_version, &crate::host_name(), HEARTBEAT_INTERVAL)
    }

    /// [`RunRecorder::begin_job`] on `host_name`, beating every `heartbeat_interval`.
    pub fn with_heartbeat(
        app_version: &str,
        host_name: &str,
        heartbeat_interval: Duration,
    ) -> Self {
        Self {
            shared: Arc::new(Mutex::new(Shared {
                pool: None,
                run: RunState {
                    id: Uuid::new_v4(),
                    status: RunStatus::Running,
                    phase: None,
                    migration_name: None,
                    migration_index: None,
                    migration_total: None,
                    error_message: None,
                },
                has_table: false,
                table_looked_up_at: None,
                has_pruned: false,
                has_warned: false,
            })),
            info: RunInfo {
                app_version: short_text_or(app_version, MAX_SHORT_TEXT_LENGTH, "unknown"),
                host_name: js::substring(host_name, MAX_SHORT_TEXT_LENGTH),
                heartbeat_interval,
            },
            heartbeat: std::sync::Mutex::new(None),
        }
    }

    /// The run's id.
    pub async fn id(&self) -> Uuid {
        self.shared.lock().await.run.id
    }

    /// Writes to the database of `pool` from now on (`useDataSource`).
    pub async fn use_pool(&self, pool: &PgPool) {
        let mut shared = self.shared.lock().await;
        shared.pool = Some(pool.clone());
        shared.has_table = false;
        shared.table_looked_up_at = None;
    }

    /// The run is in `phase` now, and runs no migration yet (`enterPhase`).
    pub async fn enter_phase(&self, phase: RunPhase) {
        {
            let mut shared = self.shared.lock().await;
            if shared.run.status != RunStatus::Running {
                return;
            }
            shared.run.phase = Some(phase);
            clear_migration(&mut shared.run);
        }
        self.keep_beating();
        self.write().await;
    }

    /// The run runs the migration `name`, the `index`th of `total`
    /// (`migrationStarted`).
    pub async fn migration_started(&self, name: &str, index: usize, total: usize) {
        {
            let mut shared = self.shared.lock().await;
            if shared.run.status != RunStatus::Running {
                return;
            }
            shared.run.migration_name = Some(name)
                .filter(|name| !name.is_empty())
                .map(|name| js::substring(name, MAX_MIGRATION_NAME_LENGTH));
            shared.run.migration_index = i32::try_from(index).ok();
            shared.run.migration_total = i32::try_from(total).ok();
        }
        self.write().await;
    }

    /// The run is between migrations again (`endStep` of a step of the job).
    pub async fn migrations_ended(&self) {
        {
            let mut shared = self.shared.lock().await;
            if shared.run.status != RunStatus::Running {
                return;
            }
            clear_migration(&mut shared.run);
        }
        self.write().await;
    }

    /// The run stopped with `message` (`fail`).
    pub async fn fail(&self, message: &str) {
        self.end(RunStatus::Failed, Some(message), None).await;
    }

    /// The run refused to migrate: the upgrade skips a major version
    /// (`refuseUpgrade`).
    pub async fn refuse_upgrade(&self, pool: &PgPool, message: &str) {
        self.use_pool(pool).await;
        self.end(
            RunStatus::Failed,
            Some(message),
            Some(RunPhase::MajorVersionCheck),
        )
        .await;
    }

    /// The run is through (`finishJob`).
    pub async fn finish_job(&self) {
        self.end(RunStatus::Done, None, None).await;
    }

    async fn end(&self, status: RunStatus, message: Option<&str>, phase: Option<RunPhase>) {
        {
            let mut shared = self.shared.lock().await;
            if shared.run.status != RunStatus::Running {
                return;
            }
            if phase.is_some() {
                shared.run.phase = phase;
            }
            if status == RunStatus::Done {
                clear_migration(&mut shared.run);
            }
            shared.run.status = status;
            shared.run.error_message =
                message.map(|message| describe_error(message, MAX_ERROR_MESSAGE_LENGTH));
        }
        self.stop_beating();
        self.write().await;
    }

    fn keep_beating(&self) {
        let mut heartbeat = self
            .heartbeat
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if heartbeat.is_none() {
            *heartbeat = Some(tokio::spawn(beat(self.shared.clone(), self.info.clone())));
        }
    }

    fn stop_beating(&self) {
        if let Some(beating) = self.heartbeat.lock().ok().and_then(|mut beat| beat.take()) {
            beating.abort();
        }
    }

    async fn write(&self) {
        write_run(&self.shared, &self.info).await;
    }
}

impl Drop for RunRecorder {
    fn drop(&mut self) {
        self.stop_beating();
    }
}

fn clear_migration(run: &mut RunState) {
    run.migration_name = None;
    run.migration_index = None;
    run.migration_total = None;
}

/// Writes the run every heartbeat interval, until stopped.
async fn beat(shared: Arc<Mutex<Shared>>, info: RunInfo) {
    let mut ticks = tokio::time::interval(info.heartbeat_interval);
    // The first tick is now: the write that started the beat said it.
    ticks.tick().await;
    loop {
        ticks.tick().await;
        write_run(&shared, &info).await;
    }
}

/// Writes the run as it is now, once its table exists; writes are made one
/// at a time, so the last one written is the newest.
async fn write_run(shared: &Mutex<Shared>, info: &RunInfo) {
    let mut shared = shared.lock().await;
    let Some(pool) = shared.pool.clone() else {
        return;
    };
    if let Err(err) = upsert(&mut shared, &pool, info).await {
        if !shared.has_warned {
            shared.has_warned = true;
            tracing::warn!(
                "Could not write how the migrations go to MigrationRun, so OneUptime Health cannot say it: {err}"
            );
        }
    }
}

async fn upsert(shared: &mut Shared, pool: &PgPool, info: &RunInfo) -> Result<(), sqlx::Error> {
    let is_due = shared.run.status != RunStatus::Running;
    if !look_for_table(shared, pool, is_due, info.heartbeat_interval).await? {
        return Ok(());
    }
    let run = &shared.run;
    sqlx::query(UPSERT_RUN)
        .bind(run.id)
        .bind(&info.app_version)
        .bind("MigrateJob")
        .bind(&info.host_name)
        .bind(run.status.as_str())
        .bind(run.phase.map(RunPhase::as_str))
        .bind(run.migration_name.as_deref())
        .bind(run.migration_index)
        .bind(run.migration_total)
        .bind(run.error_message.as_deref())
        .execute(pool)
        .await?;
    if !shared.has_pruned {
        shared.has_pruned = true;
        sqlx::query(PRUNE_RUNS).execute(pool).await?;
    }
    Ok(())
}

/// Whether `MigrationRun` exists: asked at most once a heartbeat while the
/// run runs, and always for its last write.
async fn look_for_table(
    shared: &mut Shared,
    pool: &PgPool,
    is_due: bool,
    interval: Duration,
) -> Result<bool, sqlx::Error> {
    if shared.has_table {
        return Ok(true);
    }
    let asked_lately = shared
        .table_looked_up_at
        .is_some_and(|at| at.elapsed() < interval);
    if !is_due && asked_lately {
        return Ok(false);
    }
    shared.table_looked_up_at = Some(Instant::now());
    shared.has_table = sqlx::query_scalar::<_, bool>(FIND_TABLE)
        .fetch_one(pool)
        .await?;
    Ok(shared.has_table)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{migrated, refuse, TestResult};
    use serde_json::Value;

    /// The run's row, as JSON; null when there is none.
    async fn row(pool: &PgPool, id: Uuid) -> Result<Value, sqlx::Error> {
        let row: Option<Value> =
            sqlx::query_scalar("SELECT row_to_json(r) FROM \"MigrationRun\" r WHERE \"_id\" = $1")
                .bind(id)
                .fetch_optional(pool)
                .await?;
        Ok(row.unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn a_run_is_written_as_it_goes_and_then_left_alone() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        // A run older than 30 days goes with the first write.
        sqlx::query(
            "INSERT INTO \"MigrationRun\" (\"_id\", \"appVersion\", \"runner\", \"hostName\", \"status\", \"startedAt\", \"heartbeatAt\", \"version\", \"createdAt\", \"updatedAt\") \
             VALUES ($1, 'old', 'MigrateJob', 'old-host', 'Done', now() - interval '31 days', now(), 1, now(), now())",
        )
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await?;

        let recorder =
            RunRecorder::with_heartbeat("18.8.0", "test-host", Duration::from_millis(40));
        let id = recorder.id().await;
        // Nothing is written before it has a database.
        recorder.enter_phase(RunPhase::PostgresSchema).await;
        assert_eq!(row(&pool, id).await?, Value::Null);

        recorder.use_pool(&pool).await;
        recorder.enter_phase(RunPhase::DataMigration).await;
        let written = row(&pool, id).await?;
        assert_eq!(written["status"], "Running");
        assert_eq!(written["phase"], "DataMigration");
        assert_eq!(written["runner"], "MigrateJob");
        assert_eq!(written["hostName"], "test-host");
        assert_eq!(written["appVersion"], "18.8.0");
        assert_eq!(written["finishedAt"], Value::Null);

        recorder
            .migration_started("UpdateGlobalConfigFromEnv", 1, 2)
            .await;
        let running = row(&pool, id).await?;
        assert_eq!(running["migrationName"], "UpdateGlobalConfigFromEnv");
        assert_eq!(running["migrationIndex"], 1);
        assert_eq!(running["migrationTotal"], 2);
        assert_ne!(running["migrationStartedAt"], Value::Null);
        // The heartbeat writes while it runs.
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_ne!(row(&pool, id).await?["heartbeatAt"], running["heartbeatAt"]);
        // A migration without a name is none.
        recorder.migration_started("", 2, 2).await;
        assert_eq!(row(&pool, id).await?["migrationName"], Value::Null);

        recorder.migration_started("Again", 2, 2).await;
        recorder.migrations_ended().await;
        let between = row(&pool, id).await?;
        assert_eq!(between["migrationName"], Value::Null);
        assert_eq!(between["migrationIndex"], Value::Null);

        recorder.finish_job().await;
        let done = row(&pool, id).await?;
        assert_eq!(done["status"], "Done");
        assert_ne!(done["finishedAt"], Value::Null);
        assert_eq!(done["errorMessage"], Value::Null);

        // A run that ended stays as it ended.
        recorder.enter_phase(RunPhase::StartupMigration).await;
        recorder.migration_started("Late", 1, 1).await;
        recorder.migrations_ended().await;
        recorder.fail("too late").await;
        assert_eq!(row(&pool, id).await?["status"], "Done");
        assert_eq!(row(&pool, id).await?["phase"], "DataMigration");

        let old: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM \"MigrationRun\" WHERE \"appVersion\" = 'old'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(old, 0);
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_run_keeps_its_error_without_credentials() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let recorder = RunRecorder::begin_job("");
        recorder.use_pool(&pool).await;
        recorder.enter_phase(RunPhase::ClickhouseSchema).await;
        recorder
            .fail("ClickHouse said password=hunter2 is wrong")
            .await;
        let failed = row(&pool, recorder.id().await).await?;
        assert_eq!(failed["status"], "Failed");
        assert_eq!(failed["phase"], "ClickhouseSchema");
        assert_eq!(failed["appVersion"], "unknown");
        assert_eq!(
            failed["errorMessage"],
            "ClickHouse said password = [REDACTED] is wrong"
        );
        assert_eq!(failed["hostName"], crate::host_name());

        // A refused upgrade is written through the pool it is given.
        let refused = RunRecorder::begin_job("20.0.0");
        refused
            .refuse_upgrade(&pool, "Refusing to skip multiple major versions")
            .await;
        let row = row(&pool, refused.id().await).await?;
        assert_eq!(row["status"], "Failed");
        assert_eq!(row["phase"], "MajorVersionCheck");
        assert_eq!(
            row["errorMessage"],
            "Refusing to skip multiple major versions"
        );
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn nothing_is_written_until_the_table_exists_and_a_failed_write_is_said_once(
    ) -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        sqlx::query("ALTER TABLE \"MigrationRun\" RENAME TO \"MigrationRunAway\"")
            .execute(&pool)
            .await?;
        let recorder = RunRecorder::with_heartbeat("18.8.0", "host", Duration::from_secs(60));
        recorder.use_pool(&pool).await;
        recorder.enter_phase(RunPhase::PostgresSchema).await;
        // Asked lately: not asked again until the run ends or a heartbeat passed.
        recorder.migration_started("First", 1, 1).await;
        sqlx::query("ALTER TABLE \"MigrationRunAway\" RENAME TO \"MigrationRun\"")
            .execute(&pool)
            .await?;
        recorder.migrations_ended().await;
        let id = recorder.id().await;
        assert_eq!(row(&pool, id).await?, Value::Null);
        // Its last write looks again.
        recorder.finish_job().await;
        assert_eq!(row(&pool, id).await?["status"], "Done");

        // A write the database refuses is logged once, and the run goes on.
        refuse(&pool, "MigrationRun", "INSERT").await?;
        let refused = RunRecorder::begin_job("18.8.0");
        refused.use_pool(&pool).await;
        refused.enter_phase(RunPhase::PostgresSchema).await;
        refused.enter_phase(RunPhase::ClickhouseSchema).await;
        refused.finish_job().await;
        assert_eq!(row(&pool, refused.id().await).await?, Value::Null);
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_table_that_has_no_key_yet_is_left_alone_and_nothing_is_warned_of() -> TestResult {
        ou_testkit::trace_everything();
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let key: String = sqlx::query_scalar(
            "SELECT conname::text FROM pg_constraint \
             WHERE conrelid = to_regclass('\"MigrationRun\"') AND contype = 'p'",
        )
        .fetch_one(&pool)
        .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE \"MigrationRun\" DROP CONSTRAINT \"{key}\""
        )))
        .execute(&pool)
        .await?;
        // As a new database is while its schema is made: the table is there, its key is not.
        // Every write looks for it again.
        let recorder = RunRecorder::with_heartbeat("18.8.0", "host", Duration::ZERO);
        recorder.use_pool(&pool).await;
        recorder.migration_started("Baseline", 1, 1).await;
        let id = recorder.id().await;
        assert_eq!(row(&pool, id).await?, Value::Null);
        assert!(!recorder.shared.lock().await.has_warned);

        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE \"MigrationRun\" ADD CONSTRAINT \"{key}\" PRIMARY KEY (\"_id\")"
        )))
        .execute(&pool)
        .await?;
        recorder.migrations_ended().await;
        assert_eq!(row(&pool, id).await?["status"], "Running");
        recorder.finish_job().await;
        assert_eq!(row(&pool, id).await?["status"], "Done");
        assert!(!recorder.shared.lock().await.has_warned);
        pool.close().await;
        Ok(())
    }

    #[test]
    fn phases_and_statuses_are_written_as_the_node_release_writes_them() {
        assert_eq!(RunPhase::MajorVersionCheck.as_str(), "MajorVersionCheck");
        assert_eq!(RunPhase::PreUpgradeBackup.as_str(), "PreUpgradeBackup");
        assert_eq!(RunPhase::PostgresSchema.as_str(), "PostgresSchema");
        assert_eq!(RunPhase::ClickhouseSchema.as_str(), "ClickhouseSchema");
        assert_eq!(RunPhase::DataMigration.as_str(), "DataMigration");
        assert_eq!(RunPhase::StartupMigration.as_str(), "StartupMigration");
        assert_eq!(RunStatus::Running.as_str(), "Running");
        assert_eq!(RunStatus::Failed.as_str(), "Failed");
        assert_eq!(RunStatus::Done.as_str(), "Done");
    }
}
