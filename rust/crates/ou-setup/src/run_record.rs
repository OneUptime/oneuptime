//! The run of the migrate job, where OneUptime Health reads how the
//! migrations go (`MigrationRun`), written as the Node release's
//! `MigrationRunRecorder` writes it for its migrate job
//! (`Server/Utils/Database/MigrationRunRecorder.ts`): one row a run, kept
//! up to date with the phase it is in and the migration it runs, a
//! heartbeat every 15 seconds while it runs (Health reads a run whose
//! heartbeat stopped as stopped), and how it ended.
//!
//! The table is made by a schema migration, so nothing is written until it
//! exists: on a new database, from the first write after the schema. A
//! write that fails is logged once and never stops the migrations.

use crate::failure_log::describe_error;
use crate::{short_text_or, MAX_ERROR_MESSAGE_LENGTH, MAX_SHORT_TEXT_LENGTH};
use ou_config::js;
use sqlx::PgPool;
use std::sync::Arc;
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

const FIND_TABLE: &str = "SELECT to_regclass('\"MigrationRun\"') IS NOT NULL";

/// Where a run is (`MigrationRunPhase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunPhase {
    /// Refusing an upgrade that skips a major version.
    MajorVersionCheck,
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
        if let Ok(mut heartbeat) = self.heartbeat.lock() {
            if heartbeat.is_none() {
                *heartbeat = Some(tokio::spawn(beat(self.shared.clone(), self.info.clone())));
            }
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

    #[test]
    fn phases_and_statuses_are_written_as_the_node_release_writes_them() {
        assert_eq!(RunPhase::MajorVersionCheck.as_str(), "MajorVersionCheck");
        assert_eq!(RunPhase::PostgresSchema.as_str(), "PostgresSchema");
        assert_eq!(RunPhase::ClickhouseSchema.as_str(), "ClickhouseSchema");
        assert_eq!(RunPhase::DataMigration.as_str(), "DataMigration");
        assert_eq!(RunPhase::StartupMigration.as_str(), "StartupMigration");
        assert_eq!(RunStatus::Running.as_str(), "Running");
        assert_eq!(RunStatus::Failed.as_str(), "Failed");
        assert_eq!(RunStatus::Done.as_str(), "Done");
    }
}
