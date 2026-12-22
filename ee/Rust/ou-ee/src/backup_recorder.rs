//! A backup, a restore or a restore drill as it goes (Node's
//! `ee/Server/Backup/BackupRunRecorder.ts`): its steps, their progress and its outcome, kept in
//! memory and written to its `BackupRun` row as they change, so the Backups page shows every
//! step while it runs. Progress is written at most every few seconds; a step's start and end,
//! and the run's end, at once.
//!
//! A restore switches PostgreSQL to the backup's data, where this run's row does not exist (the
//! backup was taken before it): [`RunRecorder::reattach`] writes the row again, with everything
//! it holds, before the run carries on. A write that fails (the moment of the switch) is made
//! up for by the next one.

use chrono::{DateTime, SecondsFormat, Utc};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::fmt;
use std::future::Future;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How often a running step's progress is written.
pub const PROGRESS_WRITE_INTERVAL: Duration = Duration::from_secs(3);

/// A step of a run (`BackupStepKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKey {
    /// A backup: the storage answers, and the backup's folder is free.
    CheckDestination,
    /// A backup: pg_dump, into the storage.
    BackUpPostgres,
    /// A backup: ClickHouse's own backup, to the storage.
    BackUpClickhouse,
    /// A backup: its files are there, and pg_restore reads the dump.
    VerifyBackup,
    /// A backup: the ones older than the retention.
    DeleteOldBackups,
    /// A restore or a drill: what the backup holds, and that it can be restored here.
    CheckBackup,
    /// A restore: a backup first.
    BackUpCurrentData,
    /// A restore or a drill: into a database beside the live one.
    RestorePostgres,
    /// A restore or a drill: the telemetry.
    RestoreClickhouse,
    /// A restore: the restored PostgreSQL takes the live one's name.
    SwitchOver,
    /// A restore: migrations, tables, caches and whose backup settings stay.
    UpgradeRestoredData,
    /// A restore or a drill: what was set aside, or made to restore into.
    CleanUp,
}

impl StepKey {
    /// As stored.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CheckDestination => "check-destination",
            Self::BackUpPostgres => "back-up-postgres",
            Self::BackUpClickhouse => "back-up-clickhouse",
            Self::VerifyBackup => "verify-backup",
            Self::DeleteOldBackups => "delete-old-backups",
            Self::CheckBackup => "check-backup",
            Self::BackUpCurrentData => "back-up-current-data",
            Self::RestorePostgres => "restore-postgres",
            Self::RestoreClickhouse => "restore-clickhouse",
            Self::SwitchOver => "switch-over",
            Self::UpgradeRestoredData => "upgrade-restored-data",
            Self::CleanUp => "clean-up",
        }
    }
}

/// A backup's steps, in the order they run.
pub const BACKUP_STEPS: [StepKey; 5] = [
    StepKey::CheckDestination,
    StepKey::BackUpPostgres,
    StepKey::BackUpClickhouse,
    StepKey::VerifyBackup,
    StepKey::DeleteOldBackups,
];

/// A restore's steps.
pub const RESTORE_STEPS: [StepKey; 7] = [
    StepKey::CheckBackup,
    StepKey::BackUpCurrentData,
    StepKey::RestorePostgres,
    StepKey::RestoreClickhouse,
    StepKey::SwitchOver,
    StepKey::UpgradeRestoredData,
    StepKey::CleanUp,
];

/// A restore drill's steps: a restore's, into scratch databases, with nothing switched in.
pub const DRILL_STEPS: [StepKey; 4] = [
    StepKey::CheckBackup,
    StepKey::RestorePostgres,
    StepKey::RestoreClickhouse,
    StepKey::CleanUp,
];

/// The steps of a restore during and after which the live data changes: it finishes on its own.
pub const RESTORE_STEPS_PAST_THE_LIVE_DATA: [StepKey; 4] = [
    StepKey::RestoreClickhouse,
    StepKey::SwitchOver,
    StepKey::UpgradeRestoredData,
    StepKey::CleanUp,
];

const STEP_PENDING: &str = "pending";
const STEP_RUNNING: &str = "running";
const STEP_SUCCEEDED: &str = "succeeded";
const STEP_FAILED: &str = "failed";
const STEP_SKIPPED: &str = "skipped";

/// Why a run stopped before its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunStop {
    /// A master admin cancelled it.
    Cancelled,
    /// A restore drill that could not try the backup: it proves nothing either way (#12907).
    CouldNotRun(String),
    /// What went wrong.
    Failed(String),
}

impl fmt::Display for RunStop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Cancelled by a master admin."),
            Self::CouldNotRun(message) | Self::Failed(message) => f.write_str(message),
        }
    }
}

impl From<String> for RunStop {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<sqlx::Error> for RunStop {
    fn from(err: sqlx::Error) -> Self {
        Self::Failed(err.to_string())
    }
}

/// How much of a step is done (`BackupStepProgress`): what is `None` stays as it was.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepProgress {
    /// Bytes written or read so far.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_bytes: Option<u64>,
    /// The total, when it is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    /// ClickHouse counts what it copies in files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_files: Option<u64>,
    /// How many there are.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_files: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Step {
    key: &'static str,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    finished_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    progress: Option<StepProgress>,
}

/// What a run's row is made of when a restore's switch took it away (`BackupRunIdentity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunIdentity {
    /// The run.
    pub id: Uuid,
    /// `backup`, `restore` or `drill`.
    pub kind: String,
    /// What queued it.
    pub trigger: String,
    /// Whether it backs up, or restores, PostgreSQL.
    pub includes_postgres: bool,
    /// Whether it backs up, or restores, ClickHouse.
    pub includes_clickhouse: bool,
    /// The master admin who started it.
    pub created_by_user_id: Option<Uuid>,
    /// The backup a restore restores.
    pub restored_backup_run_id: Option<Uuid>,
    /// When it started.
    pub started_at: DateTime<Utc>,
}

struct Recorded {
    steps: Vec<Step>,
    /// The row's other columns, as written so far.
    fields: Map<String, Value>,
    progress_written_at: Option<Instant>,
}

/// Writes one run's row as it goes.
pub struct RunRecorder {
    pool: PgPool,
    identity: RunIdentity,
    recorded: Mutex<Recorded>,
    progress_interval: Duration,
}

impl fmt::Debug for RunRecorder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunRecorder")
            .field("run", &self.identity.id)
            .finish_non_exhaustive()
    }
}

/// The row's columns a run writes, each from the JSON it is given and, when that says nothing
/// of it, left as it is.
const WRITE_RUN: &str = r#"UPDATE "BackupRun" AS run
    SET (status, name, location, "destinationType", "destinationFingerprint", "finishedAt",
         "postgresSizeInBytes", "clickhouseSizeInBytes", manifest, "runnerState", error, steps,
         "safetyBackupRunId", "restoredBackupRunId", "heartbeatAt", "updatedAt")
      = (SELECT new.status, new.name, new.location, new."destinationType",
                new."destinationFingerprint", new."finishedAt", new."postgresSizeInBytes",
                new."clickhouseSizeInBytes", new.manifest, new."runnerState", new.error,
                new.steps, new."safetyBackupRunId", new."restoredBackupRunId", NOW(), NOW()
         FROM jsonb_populate_record(run, $2) AS new)
    WHERE _id = $1"#;

/// A date as JavaScript's `toISOString` writes it.
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

impl RunRecorder {
    /// The recorder of the run `identity`, which takes `steps`.
    pub fn new(pool: PgPool, identity: RunIdentity, steps: &[StepKey]) -> Self {
        Self {
            pool,
            identity,
            recorded: Mutex::new(Recorded {
                steps: steps
                    .iter()
                    .map(|key| Step {
                        key: key.as_str(),
                        status: STEP_PENDING,
                        started_at: None,
                        finished_at: None,
                        message: None,
                        progress: None,
                    })
                    .collect(),
                fields: Map::new(),
                progress_written_at: None,
            }),
            progress_interval: PROGRESS_WRITE_INTERVAL,
        }
    }

    /// The same, writing progress every `interval` (tests).
    #[must_use]
    pub fn with_progress_interval(mut self, interval: Duration) -> Self {
        self.progress_interval = interval;
        self
    }

    /// The run it records.
    pub fn identity(&self) -> &RunIdentity {
        &self.identity
    }

    fn change(&self, key: StepKey, change: impl FnOnce(&mut Step)) {
        let mut recorded = self.recorded.lock();
        if let Some(step) = recorded
            .steps
            .iter_mut()
            .find(|step| step.key == key.as_str())
        {
            change(step);
        }
    }

    async fn try_write(&self, fields: Map<String, Value>) -> Result<(), sqlx::Error> {
        let row = {
            let mut recorded = self.recorded.lock();
            recorded.fields.extend(fields.clone());
            let mut row = fields;
            row.insert("steps".to_string(), json!(recorded.steps));
            Value::Object(row)
        };
        sqlx::query(WRITE_RUN)
            .bind(self.identity.id)
            .bind(row)
            .execute(&self.pool)
            .await
            .map(|_| ())
    }

    /// Writes columns of the run's row, with its steps. A run goes on when its row cannot be
    /// written for a moment: what it missed is written with the next update.
    pub async fn update(&self, fields: Map<String, Value>) {
        if let Err(err) = self.try_write(fields).await {
            tracing::warn!(
                "Backups: could not record the progress of run {}; it is written with the next update. {err}",
                self.identity.id
            );
        }
    }

    /// Writes the steps as they stand: the run has started.
    pub async fn start(&self) {
        self.update(Map::new()).await;
    }

    async fn start_step(&self, key: StepKey) {
        let now = iso(Utc::now());
        self.change(key, |step| {
            step.status = STEP_RUNNING;
            step.started_at = Some(now);
        });
        self.update(Map::new()).await;
    }

    /// How much of the running step is done, written at most every few seconds.
    pub async fn progress(&self, key: StepKey, progress: StepProgress) {
        self.change(key, |step| {
            let so_far = step.progress.unwrap_or_default();
            step.progress = Some(StepProgress {
                done_bytes: progress.done_bytes.or(so_far.done_bytes),
                total_bytes: progress.total_bytes.or(so_far.total_bytes),
                done_files: progress.done_files.or(so_far.done_files),
                total_files: progress.total_files.or(so_far.total_files),
            });
        });
        let is_due = {
            let mut recorded = self.recorded.lock();
            let is_due = recorded
                .progress_written_at
                .is_none_or(|at| at.elapsed() >= self.progress_interval);
            if is_due {
                recorded.progress_written_at = Some(Instant::now());
            }
            is_due
        };
        if is_due {
            self.update(Map::new()).await;
        }
    }

    async fn finish_step(&self, key: StepKey, status: &'static str, message: Option<String>) {
        let now = iso(Utc::now());
        self.change(key, |step| {
            step.status = status;
            step.finished_at = Some(now);
            step.message = message;
        });
        self.update(Map::new()).await;
    }

    /// A step that is not taken, and why.
    pub async fn skip_step(&self, key: StepKey, message: &str) {
        self.finish_step(key, STEP_SKIPPED, Some(message.to_string()))
            .await;
    }

    /// Runs one step: started, then succeeded with the sentence `work` answers, or failed with
    /// its error.
    pub async fn run_step<T>(
        &self,
        key: StepKey,
        work: impl Future<Output = Result<(T, Option<String>), RunStop>>,
    ) -> Result<T, RunStop> {
        self.start_step(key).await;
        match work.await {
            Ok((value, message)) => {
                self.finish_step(key, STEP_SUCCEEDED, message).await;
                Ok(value)
            }
            Err(stop) => {
                self.finish_step(key, STEP_FAILED, Some(stop.to_string()))
                    .await;
                Err(stop)
            }
        }
    }

    /// The run's end: the step it stopped on failed, the ones it did not come to are skipped, so
    /// none reads as waiting. Fails when its row cannot be written: the next tick fails it once
    /// its heartbeat is three minutes old.
    pub async fn finish(
        &self,
        status: &str,
        mut fields: Map<String, Value>,
    ) -> Result<(), sqlx::Error> {
        let now = iso(Utc::now());
        for step in &mut self.recorded.lock().steps {
            match step.status {
                STEP_PENDING => step.status = STEP_SKIPPED,
                STEP_RUNNING => {
                    step.status = STEP_FAILED;
                    step.finished_at = Some(now.clone());
                }
                _ => {}
            }
        }
        fields.insert("status".to_string(), json!(status));
        fields.insert("finishedAt".to_string(), json!(now));
        if !fields.contains_key("error") {
            fields.insert("error".to_string(), Value::Null);
        }
        self.try_write(fields).await
    }

    /// Writes the run's row again where it does not exist (`reattach`): after a restore
    /// switched PostgreSQL to the backup's data. The master admin who started it keeps it only
    /// if the restored data knows them.
    pub async fn reattach(&self) -> Result<(), sqlx::Error> {
        let knows_user: bool =
            sqlx::query_scalar(r#"SELECT EXISTS (SELECT 1 FROM "User" WHERE _id = $1)"#)
                .bind(self.identity.created_by_user_id)
                .fetch_one(&self.pool)
                .await?;
        let row = {
            let recorded = self.recorded.lock();
            let mut row = recorded.fields.clone();
            let identity = &self.identity;
            let created_by = identity.created_by_user_id.filter(|_| knows_user);
            let now = iso(Utc::now());
            for (column, value) in [
                ("_id", json!(identity.id)),
                ("createdAt", json!(iso(identity.started_at))),
                ("updatedAt", json!(now)),
                ("heartbeatAt", json!(now)),
                ("version", json!(1)),
                ("kind", json!(identity.kind)),
                ("trigger", json!(identity.trigger)),
                ("status", json!("running")),
                ("includesPostgres", json!(identity.includes_postgres)),
                ("includesClickhouse", json!(identity.includes_clickhouse)),
                ("createdByUserId", json!(created_by)),
                ("startedAt", json!(iso(identity.started_at))),
                (
                    "restoredBackupRunId",
                    json!(identity.restored_backup_run_id),
                ),
                ("steps", json!(recorded.steps)),
            ] {
                row.insert(column.to_string(), value);
            }
            Value::Object(row)
        };
        sqlx::query(
            r#"INSERT INTO "BackupRun"
               SELECT * FROM jsonb_populate_record(NULL::"BackupRun", $1)
               ON CONFLICT (_id) DO NOTHING"#,
        )
        .bind(row)
        .execute(&self.pool)
        .await
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_run_whose_row_cannot_be_written_goes_on_and_says_which_run_it_is() {
        let identity = RunIdentity {
            id: Uuid::nil(),
            kind: "backup".to_string(),
            trigger: "manual".to_string(),
            includes_postgres: true,
            includes_clickhouse: false,
            created_by_user_id: None,
            restored_backup_run_id: None,
            started_at: Utc::now(),
        };
        // A database nothing answers at.
        let options = sqlx::postgres::PgConnectOptions::new()
            .host("127.0.0.1")
            .port(1);
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(200))
            .connect_lazy_with(options);
        let recorder = RunRecorder::new(pool, identity, &BACKUP_STEPS[..1]);
        // A step this run has, and one it does not, which changes nothing; no write reaches the
        // row.
        let halfway = StepProgress {
            done_bytes: Some(1),
            ..StepProgress::default()
        };
        recorder.progress(StepKey::CheckDestination, halfway).await;
        recorder
            .progress(StepKey::VerifyBackup, StepProgress::default())
            .await;
        recorder.update(Map::new()).await;
        assert_eq!(recorder.identity().kind, "backup");
        assert!(format!("{recorder:?}").contains(&Uuid::nil().to_string()));
        assert_eq!(
            RunStop::from(sqlx::Error::RowNotFound),
            RunStop::Failed(sqlx::Error::RowNotFound.to_string())
        );
    }
}
