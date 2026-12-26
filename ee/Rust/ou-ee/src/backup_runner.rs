//! One backup, step by step, as its `BackupRun` row shows it (Node's
//! `ee/Server/Backup/BackupRunner.ts`):
//!
//! 1. Check the destination: the storage answers, and the backup's folder is free.
//! 2. Back up PostgreSQL: pg_dump, straight into the storage. This server needs no room for it.
//! 3. Back up ClickHouse: ClickHouse's own `BACKUP` to the storage ([`crate::backup_clickhouse`]).
//! 4. Check the backup: its files are there, at their size; pg_restore reads the dump, back from
//!    the storage.
//! 5. Delete old backups: the ones older than the retention, never the newest good one.
//!
//! then `manifest.json`, which makes it a backup a restore - or another installation - can find.
//! A run that fails or is cancelled deletes what it wrote, and what one that was cut short left
//! goes some hours later, so the destination holds whole backups.
//!
//! Restores ([`crate::restore_runner`]) and restore drills ([`crate::restore_drill`]) run on the
//! same datastores and tools.

use crate::backup_catalog::write_finished_backup;
use crate::backup_clickhouse::{ClickhouseBackupStatus, ClickhouseBackups};
use crate::backup_clickhouse::{CLICKHOUSE_BACKUP_POLL_INTERVAL, CLICKHOUSE_DDL_REQUEST_TIMEOUT};
use crate::backup_destination::{
    BackupDestination, BackupManifest, ManifestClickhouse, ManifestPostgres,
};
use crate::backup_engine::{
    format_backup_name, said, BACKUP_CLICKHOUSE_FOLDER_NAME, BACKUP_LEFT_OVER_QUIET_HOURS,
    BACKUP_MANIFEST_SCHEMA_VERSION, BACKUP_POSTGRES_FILE_NAME, BACKUP_POSTGRES_FORMAT,
};
use crate::backup_postgres::{PostgresContents, PostgresDatabases, PostgresServerInfo};
use crate::backup_recorder::{
    RunIdentity, RunRecorder, RunStop, StepKey, StepProgress, BACKUP_STEPS, PROGRESS_WRITE_INTERVAL,
};
use crate::backup_storage::StoredFile;
use crate::backup_store::{BackupFailure, UNKNOWN_OUTCOME_STATE_KEY};
use crate::pg_governance::PgGovernanceStore;
use crate::postgres_tools::{
    find_postgres_tool_sets, list_archive, pick_postgres_tool_set, PostgresDump,
    PostgresToolEnvironment, PostgresToolSet,
};
use crate::restore_preview::ONEUPTIME_VERSION;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::{DatastoreConfig, EnvSource};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::Row;
use std::fmt;
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::watch;
use uuid::Uuid;

/// The trigger of the backup a restore takes first (`BackupRunTrigger.BeforeRestore`).
pub const TRIGGER_BEFORE_RESTORE: &str = "before-restore";

/// A running backup a master admin cancelled.
pub const BACKUP_CANCELLED_MESSAGE: &str = "The backup was cancelled. Nothing it wrote was kept.";

/// Why a run failed before it started: there are no backup settings (Node's runners' words).
fn backups_not_set_up_message(kind: &str) -> &'static str {
    if kind == "restore" {
        "Backups are not set up: set the destination the backup is at in Settings > Backups."
    } else {
        "Backups are not set up. Set a destination in Settings > Backups."
    }
}

/// What runs backups, restores and restore drills: the store, the server's settings, and the
/// two datastores.
pub struct BackupRunner<'a> {
    pub(crate) store: &'a PgGovernanceStore,
    pub(crate) env: &'a EnvSource,
    pub(crate) postgres: PostgresDatabases,
    pub(crate) clickhouse: ClickhouseBackups,
    pub(crate) progress_interval: Duration,
}

impl fmt::Debug for BackupRunner<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BackupRunner").finish_non_exhaustive()
    }
}

/// An error's words as one sentence, whatever it ends with.
pub(crate) fn sentence(words: impl fmt::Display) -> String {
    format!("{}.", words.to_string().trim().trim_end_matches('.'))
}

/// What a run whose worker stopped says when what it set up could not be cleaned up.
pub(crate) fn clean_up_failed(err: String) -> String {
    format!(
        "OneUptime stopped while this ran, and cleaning up after it failed: {}",
        sentence(err)
    )
}

/// A backup whose worker stopped, as its row says.
#[derive(Debug, Clone)]
pub(crate) struct StoppedBackup {
    /// Its row.
    pub(crate) id: Uuid,
    /// The backup's name.
    pub(crate) name: Option<String>,
    /// The destination it wrote to.
    pub(crate) destination_fingerprint: Option<String>,
    /// That destination's storage.
    pub(crate) destination_type: Option<String>,
    /// What it had written when OneUptime last looked, if it has.
    pub(crate) left_over: Option<LeftOver>,
}

impl<'r> sqlx::FromRow<'r, PgRow> for StoppedBackup {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        let left_over: Option<Json<LeftOver>> = row.try_get("leftOver")?;
        Ok(Self {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            destination_fingerprint: row.try_get("destinationFingerprint")?,
            destination_type: row.try_get("destinationType")?,
            left_over: left_over.map(|left_over| left_over.0),
        })
    }
}

/// What a backup whose worker stopped had written when OneUptime looked, as its `runnerState`
/// keeps it: when nothing was added by `look_again_at`, it is deleted.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LeftOver {
    files: usize,
    bytes: u64,
    /// When to look again.
    pub(crate) look_again_at: DateTime<Utc>,
}

impl LeftOver {
    fn seen(files: &[StoredFile], now: DateTime<Utc>) -> Self {
        Self {
            files: files.len(),
            bytes: files.iter().map(|file| file.size).sum(),
            look_again_at: now + ChronoDuration::hours(BACKUP_LEFT_OVER_QUIET_HOURS),
        }
    }

    /// Whether as much was there at another look.
    fn is_as_before(&self, before: &Self) -> bool {
        (self.files, self.bytes) == (before.files, before.bytes)
    }
}

/// What became of a backup whose worker stopped.
#[derive(Debug)]
pub(crate) enum InterruptedBackup {
    /// It was finished: its row says so.
    Finished,
    /// It was not. What was done with what it had written, for its row.
    Stopped(String),
    /// That is not known yet. Nothing was deleted, and it is asked again: by the next tick, or
    /// once what is there has had the time to change. Why, for its row.
    Unknown(String, Option<LeftOver>),
}

/// The columns of a run's row from a JSON object.
pub(crate) fn fields(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// `work`, or [`RunStop::Cancelled`] as soon as a master admin asks.
pub(crate) async fn unless_cancelled<T>(
    cancel: &watch::Receiver<bool>,
    work: impl Future<Output = Result<T, RunStop>>,
) -> Result<T, RunStop> {
    let mut cancel = cancel.clone();
    tokio::select! {
        outcome = work => outcome,
        // When nobody can ask any more, the run goes on to its end.
        Ok(_) = cancel.wait_for(|requested| *requested) => Err(RunStop::Cancelled),
    }
}

/// Removes the dumps earlier versions left in `folder`, the temporary one of this server: each
/// was there, in a folder of its own, while a run used it, and one whose server stopped then is
/// there still. A day later no run uses it any more.
pub(crate) fn remove_left_over_dumps(folder: &Path) {
    let a_day = Duration::from_secs(24 * 60 * 60);
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let changed_at = entry.metadata().and_then(|found| found.modified()).ok();
        let age = changed_at.and_then(|at| at.elapsed().ok());
        if name.starts_with("oneuptime-backup-stage-") && age > Some(a_day) {
            // What cannot be removed now is tried again with the next run.
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The PostgreSQL tools of this server, and what they connect with.
pub(crate) struct PostgresTools {
    pub(crate) set: PostgresToolSet,
    pub(crate) environment: PostgresToolEnvironment,
    pub(crate) info: PostgresServerInfo,
}

/// Between two steps: whether a master admin asked to cancel the run.
pub(crate) fn stop_if_cancelled(cancel: &watch::Receiver<bool>) -> Result<(), RunStop> {
    if *cancel.borrow() {
        Err(RunStop::Cancelled)
    } else {
        Ok(())
    }
}

/// What the steps of one backup share.
#[derive(Clone, Copy)]
struct Backup<'a> {
    recorder: &'a RunRecorder,
    cancel: &'a watch::Receiver<bool>,
    destination: &'a BackupDestination,
    name: &'a str,
}

/// The dump a backup's second step wrote.
struct WrittenDump {
    size: u64,
    sha256: String,
    contents: PostgresContents,
}

impl<'a> BackupRunner<'a> {
    /// The runner over `store`'s databases, with the settings of `env`.
    pub fn new(store: &'a PgGovernanceStore, env: &'a EnvSource) -> Self {
        let datastores = DatastoreConfig::from_env(env);
        let client = store.clickhouse();
        // A distributed DDL outlasts a query.
        let patient = client.with_request_timeout(CLICKHOUSE_DDL_REQUEST_TIMEOUT);
        let client = patient.unwrap_or(client.clone());
        Self {
            store,
            env,
            postgres: PostgresDatabases::of(store.pool()),
            clickhouse: ClickhouseBackups::new(
                client,
                &datastores.clickhouse.database,
                &datastores.clickhouse.cluster,
            ),
            progress_interval: PROGRESS_WRITE_INTERVAL,
        }
    }

    /// The same, asking how a step is going every `interval` when that is sooner (tests).
    #[must_use]
    pub fn with_pace(mut self, interval: Duration) -> Self {
        self.progress_interval = interval.min(PROGRESS_WRITE_INTERVAL);
        self.clickhouse = self
            .clickhouse
            .with_poll_interval(interval.min(CLICKHOUSE_BACKUP_POLL_INTERVAL));
        self
    }

    /// The destination the settings name, with its credentials.
    pub async fn destination(&self, kind: &str) -> Result<BackupDestination, RunStop> {
        let settings =
            self.store.backup_settings().await?.ok_or_else(|| {
                RunStop::CouldNotRun(backups_not_set_up_message(kind).to_string())
            })?;
        let secrets = self.store.backup_secrets(&settings)?;
        let config = settings.config.unwrap_or_default();
        Ok(self
            .store
            .backup_destination(&settings.destination_type, config, secrets)?)
    }

    /// The tools that fit this PostgreSQL server, and an archive of `archive_major`.
    pub(crate) async fn postgres_tools(
        &self,
        archive_major: u32,
    ) -> Result<PostgresTools, RunStop> {
        let info = self.postgres.server_info().await?;
        let sets = find_postgres_tool_sets(self.env).await;
        let settings = DatastoreConfig::from_env(self.env).postgres;
        Ok(PostgresTools {
            set: pick_postgres_tool_set(&sets, info.major, archive_major)?,
            environment: PostgresToolEnvironment::new(&settings)?
                .with_password_file(self.env.database_password_file()),
            info,
        })
    }

    pub(crate) fn recorder(&self, identity: RunIdentity, steps: &[StepKey]) -> RunRecorder {
        RunRecorder::new(self.store.pool().clone(), identity, steps)
            .with_progress_interval(self.progress_interval)
    }

    /// Follows an operation ClickHouse runs, its progress written as it goes.
    pub(crate) async fn follow_clickhouse(
        &self,
        recorder: &RunRecorder,
        step: StepKey,
        id: &str,
        progress_of: fn(&ClickhouseBackupStatus) -> StepProgress,
    ) -> Result<ClickhouseBackupStatus, RunStop> {
        let mut waiting = self.clickhouse.wait(id);
        loop {
            let (status, is_done) = waiting.next().await?;
            recorder.progress(step, progress_of(&status)).await;
            if is_done {
                return Ok(status);
            }
        }
    }

    /// `work` on a dump, how many bytes of it went by, which `work` counts in `so_far`, reported
    /// as the step's progress.
    pub(crate) async fn with_progress<T>(
        &self,
        recorder: &RunRecorder,
        step: StepKey,
        so_far: &AtomicU64,
        work: impl Future<Output = Result<T, String>>,
    ) -> Result<T, RunStop> {
        let report = || async {
            let done = StepProgress {
                done_bytes: Some(so_far.load(Ordering::Relaxed)),
                ..StepProgress::default()
            };
            recorder.progress(step, done).await;
        };
        let mut work = std::pin::pin!(work);
        loop {
            // The work goes on while its progress is written.
            let report_later = async {
                tokio::time::sleep(self.progress_interval).await;
                report().await;
            };
            tokio::select! {
                outcome = &mut work => {
                    report().await;
                    return outcome.map_err(RunStop::Failed);
                }
                () = report_later => {}
            }
        }
    }

    /// Makes the backup a run stands for (`BackupRunner.run`), and records how it went:
    /// succeeded, failed (the master admins are told) or cancelled, with what it wrote deleted.
    /// A backup a restore takes first deletes nothing old. Answers why it stopped, for that
    /// restore.
    pub async fn back_up(
        &self,
        identity: RunIdentity,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Result<(), RunStop>, sqlx::Error> {
        let recorder = self.recorder(identity, &BACKUP_STEPS);
        recorder.start().await;
        let destination = match self.destination("backup").await {
            Ok(destination) => destination,
            Err(stop) => return self.backup_stopped(&recorder, stop).await,
        };
        let identity = recorder.identity();
        let name = format_backup_name(identity.started_at, identity.id);
        recorder
            .update(fields(json!({
                "name": name,
                "location": destination.location_of(&name),
                "destinationType": destination.destination_type,
                "destinationFingerprint": destination.fingerprint(),
            })))
            .await;
        // Once its folder was found free, what is in it is this backup's own.
        let mut is_folder_claimed = false;
        let backup = Backup {
            recorder: &recorder,
            cancel,
            destination: &destination,
            name: &name,
        };
        match Box::pin(self.make_backup(&backup, &mut is_folder_claimed)).await {
            Ok(manifest) => {
                recorder
                    .finish("succeeded", fields(json!({ "manifest": manifest })))
                    .await?;
                Ok(Ok(()))
            }
            Err(stop) => {
                // The destination keeps whole backups only: neither the parts of an upload that
                // was stopped, nor other files. Never those of a folder it found taken: that is
                // not its to delete.
                destination.storage.abandon_upload().await;
                if is_folder_claimed {
                    let folder = destination.folder_key(&name);
                    if let Err(err) = destination.storage.delete_prefix(&folder).await {
                        tracing::warn!("Backups: could not delete the files a failed backup wrote under {folder}: {err}");
                    }
                }
                self.backup_stopped(&recorder, stop).await
            }
        }
    }

    async fn backup_stopped(
        &self,
        recorder: &RunRecorder,
        stop: RunStop,
    ) -> Result<Result<(), RunStop>, sqlx::Error> {
        let (status, message) = match &stop {
            RunStop::Cancelled => ("cancelled", BACKUP_CANCELLED_MESSAGE.to_string()),
            other => ("failed", sentence(other)),
        };
        recorder
            .finish(status, fields(json!({ "error": message })))
            .await?;
        if stop != RunStop::Cancelled {
            self.store
                .notify_backup_failure(BackupFailure::of(recorder.identity(), &message), self.env)
                .await;
        }
        Ok(Err(stop))
    }

    async fn make_backup(
        &self,
        backup: &Backup<'_>,
        is_folder_claimed: &mut bool,
    ) -> Result<BackupManifest, RunStop> {
        let Backup {
            recorder,
            cancel,
            destination,
            name,
        } = *backup;
        let run = recorder.identity().clone();
        let folder = destination.folder_key(name);
        let tools = recorder
            .run_step(StepKey::CheckDestination, async {
                if !destination.storage.list_prefix(&folder).await?.is_empty() {
                    return Err(RunStop::Failed(format!(
                        "Something is already at {}. Nothing was overwritten.",
                        destination.location_of(name)
                    )));
                }
                *is_folder_claimed = true;
                // Fails now, with what to do, when no pg_dump fits the server.
                Ok((self.postgres_tools(0).await?, None))
            })
            .await?;

        stop_if_cancelled(cancel)?;

        let dump = if run.includes_postgres {
            let dumped = self.dump_postgres(backup, &tools);
            // pg_dump, and an upload, stop at once.
            let dumped = unless_cancelled(cancel, dumped);
            let dumped = recorder.run_step(StepKey::BackUpPostgres, dumped);
            Some(dumped.await?)
        } else {
            recorder
                .skip_step(
                    StepKey::BackUpPostgres,
                    "This backup does not hold PostgreSQL.",
                )
                .await;
            None
        };

        stop_if_cancelled(cancel)?;

        // ClickHouse writes on until it is done, whoever waits for it: a backup cancelled now is
        // deleted once it has, or files would be left there after the folder was emptied.
        let clickhouse = if run.includes_clickhouse {
            let dumped = self.dump_clickhouse(recorder, destination, name);
            let dumped = recorder.run_step(StepKey::BackUpClickhouse, dumped);
            Some(dumped.await?)
        } else {
            recorder
                .skip_step(
                    StepKey::BackUpClickhouse,
                    "ClickHouse is not in the backups (Settings > Backups).",
                )
                .await;
            None
        };
        stop_if_cancelled(cancel)?;

        let checked = verify(backup, &tools, dump.as_ref(), clickhouse.is_some());
        recorder.run_step(StepKey::VerifyBackup, checked).await?;

        let (secret, _) = self.store.encryption_secrets();
        let manifest = BackupManifest {
            schema_version: BACKUP_MANIFEST_SCHEMA_VERSION,
            backup_id: run.id.to_string(),
            name: name.to_string(),
            trigger: run.trigger.clone(),
            started_at: run.started_at,
            finished_at: Utc::now(),
            oneuptime_version: ONEUPTIME_VERSION.to_string(),
            encryption_check: Some(BackupManifest::encryption_check_of(&secret)),
            postgres: dump.map(|dump| ManifestPostgres {
                file: BACKUP_POSTGRES_FILE_NAME.to_string(),
                format: BACKUP_POSTGRES_FORMAT.to_string(),
                size_in_bytes: dump.size,
                sha256: dump.sha256,
                database: tools.info.database.clone(),
                server_version: tools.info.version.clone(),
                tool_version: tools.set.version.clone(),
                last_migration: dump.contents.last_migration,
                counts: dump.contents.counts,
            }),
            clickhouse,
        };
        // Last: a backup without its manifest is not one a restore lists.
        let bytes = serde_json::to_vec_pretty(&manifest).map_err(said)?;
        destination
            .storage
            .put_bytes(&destination.manifest_key(name), bytes, "application/json")
            .await?;

        if run.trigger == TRIGGER_BEFORE_RESTORE {
            recorder
                .skip_step(
                    StepKey::DeleteOldBackups,
                    "A backup taken before a restore deletes nothing.",
                )
                .await;
        } else {
            // The new backup is whole and kept whatever happens here: old backups that could not
            // be deleted now are deleted after the next one.
            let _ = recorder
                .run_step(StepKey::DeleteOldBackups, async {
                    let deleted = self.apply_retention(destination, run.id).await;
                    deleted.map(|message| ((), Some(message))).map_err(|err| {
                        RunStop::Failed(format!("Could not delete the backups older than the retention: {err}. This backup is kept; the old ones are deleted after the next backup."))
                    })
                })
                .await;
        }
        Ok(manifest)
    }

    async fn dump_postgres(
        &self,
        backup: &Backup<'_>,
        tools: &PostgresTools,
    ) -> Result<(WrittenDump, Option<String>), RunStop> {
        let Backup {
            recorder,
            destination,
            name,
            ..
        } = *backup;
        let step = StepKey::BackUpPostgres;
        let contents = self.postgres.contents(self.postgres.live()).await?;
        // The dump is smaller than the database, by how much is known once it is written.
        let expected = u64::try_from(tools.info.size_in_bytes).unwrap_or_default();
        let total = StepProgress {
            done_bytes: Some(0),
            total_bytes: Some(expected),
            ..StepProgress::default()
        };
        recorder.progress(step, total).await;
        let written = AtomicU64::new(0);
        let dumped = async {
            let mut dump = PostgresDump::start(&tools.set.pg_dump, &tools.environment, &written)?;
            let storage = &destination.storage;
            let parts = dump.parts(storage.part_size(expected));
            let key = destination.postgres_key(name);
            storage
                .put_stream(&key, "application/octet-stream", parts)
                .await?;
            Ok::<_, String>(dump.sha256())
        };
        let sha256 = self.with_progress(recorder, step, &written, dumped).await?;
        let size = written.into_inner();
        recorder
            .update(fields(json!({ "postgresSizeInBytes": size })))
            .await;
        Ok((
            WrittenDump {
                size,
                sha256,
                contents,
            },
            None,
        ))
    }

    async fn dump_clickhouse(
        &self,
        recorder: &RunRecorder,
        destination: &BackupDestination,
        name: &str,
    ) -> Result<(ManifestClickhouse, Option<String>), RunStop> {
        let step = StepKey::BackUpClickhouse;
        let server_version = self.clickhouse.server_version().await?;
        recorder
            .progress(
                step,
                StepProgress {
                    done_bytes: Some(0),
                    total_bytes: Some(self.clickhouse.size_in_bytes().await?),
                    ..StepProgress::default()
                },
            )
            .await;
        let engine = destination
            .storage
            .clickhouse_engine(&destination.clickhouse_key(name));
        let id = Uuid::new_v4().to_string();
        self.clickhouse.start_backup(&engine, &id, false).await?;
        self.follow_clickhouse(recorder, step, &id, |status| StepProgress {
            done_bytes: Some(status.total_size_in_bytes).filter(|bytes| *bytes > 0),
            done_files: Some(status.file_count).filter(|files| *files > 0),
            ..StepProgress::default()
        })
        .await?;
        // What is at the destination: the size the page shows and the manifest keeps.
        let folder = destination.clickhouse_key(name);
        let written = destination.storage.list(&folder).await?;
        let size_in_bytes: u64 = written.iter().map(|file| file.size).sum();
        let file_count = written.len() as u64;
        let done = StepProgress {
            done_bytes: Some(size_in_bytes),
            done_files: Some(file_count),
            ..StepProgress::default()
        };
        recorder.progress(step, done).await;
        recorder
            .update(fields(json!({ "clickhouseSizeInBytes": size_in_bytes })))
            .await;
        Ok((
            ManifestClickhouse {
                folder: BACKUP_CLICKHOUSE_FOLDER_NAME.to_string(),
                database: self.clickhouse.database().to_string(),
                server_version,
                size_in_bytes,
                file_count,
            },
            None,
        ))
    }

    /// Settles what became of a backup whose row says it is running and whose worker stopped
    /// (`cleanUpInterruptedBackup`). A backup's manifest is written last: with one at the
    /// destination it was finished, and its row says so from now on. That is also how a restore
    /// brings back the row of the very backup it restored, which was running when its data was
    /// read.
    ///
    /// Without one, what it had written is deleted, if the settings still name the destination it
    /// wrote to - but only once nothing has been added to it for hours. ClickHouse goes on
    /// writing after a restart, and on a copy of another server's database that server may be
    /// making this very backup still, whose manifest comes in the end. Nothing is deleted while
    /// the destination does not answer.
    pub(crate) async fn settle_interrupted_backup(
        &self,
        run: &StoppedBackup,
        now: DateTime<Utc>,
    ) -> Result<InterruptedBackup, sqlx::Error> {
        let stopped = "OneUptime stopped while this backup ran (it may have been restarted).";
        let unknown = |why: String| {
            let why = sentence(why);
            InterruptedBackup::Unknown(
                format!("{stopped} Whether it was finished could not be read from the destination: {why} Nothing was deleted, and OneUptime asks again every minute."),
                None,
            )
        };
        let destination = match self.destination("backup").await {
            Ok(destination) => Some(destination),
            Err(RunStop::CouldNotRun(_)) => None,
            Err(err) => return Ok(unknown(err.to_string())),
        };
        let (fingerprint, kind) = (&run.destination_fingerprint, &run.destination_type);
        let wrote_there = destination
            .filter(|destination| destination.holds(fingerprint.as_deref(), kind.as_deref()))
            .zip(run.name.as_deref());
        let Some((destination, name)) = wrote_there else {
            return Ok(InterruptedBackup::Stopped(stopped.to_string()));
        };
        let folder = destination.folder_key(name);
        let files = match destination.find_manifest(name).await {
            Ok(Some(Ok(manifest))) => {
                let pool = self.store.pool();
                write_finished_backup(pool, Some(run.id), &manifest, &destination).await?;
                return Ok(InterruptedBackup::Finished);
            }
            Ok(Some(Err(why))) => {
                return Ok(InterruptedBackup::Stopped(format!(
                    "{stopped} Its manifest is at the destination, so nothing was deleted, but this release cannot read it: {}",
                    sentence(why)
                )))
            }
            Ok(None) => destination.storage.list(&folder).await,
            Err(err) => Err(err),
        };
        let seen = match files {
            Ok(files) if files.is_empty() => {
                let what = match run.left_over {
                    Some(_) => "What it had written is no longer at the destination.",
                    None => "It had not written anything yet.",
                };
                return Ok(InterruptedBackup::Stopped(format!("{stopped} {what}")));
            }
            Ok(files) => LeftOver::seen(&files, now),
            Err(err) => return Ok(unknown(err)),
        };
        let time = seen.look_again_at.format("%Y-%m-%d %H:%M");
        let why = match &run.left_over {
            None => format!("{stopped} What it wrote is deleted once nothing has been added to it for {BACKUP_LEFT_OVER_QUIET_HOURS} hours: OneUptime looks again after {time} UTC."),
            Some(before) if !seen.is_as_before(before) => format!("{stopped} More was written since OneUptime last looked: by ClickHouse, which goes on after a restart, or by another server whose database this one's is a copy of. Nothing was deleted, and OneUptime looks again after {time} UTC."),
            Some(_) => {
                let deleted = destination.storage.delete_prefix(&folder).await;
                return Ok(InterruptedBackup::Stopped(match deleted {
                    Ok(_) => format!("{stopped} What it had written was deleted."),
                    Err(err) => clean_up_failed(err),
                }));
            }
        };
        Ok(InterruptedBackup::Unknown(why, Some(seen)))
    }

    /// Deletes the backups older than the retention (`applyRetention`): never the newest that
    /// succeeded, nor the newest taken before an upgrade, never one being made or restored, nor
    /// one whose worker stopped while it is not known whether it was finished; files first, then
    /// the row. A backup at a previous destination has no files OneUptime can reach any more:
    /// only its row goes. Says how many went.
    async fn apply_retention(
        &self,
        destination: &BackupDestination,
        just_finished: Uuid,
    ) -> Result<String, String> {
        let days = self
            .store
            .backup_settings()
            .await
            .map_err(said)?
            .map_or(1, |settings| i64::from(settings.retention_in_days.max(1)));
        let runs: Vec<KeptBackup> = sqlx::query_as(
            r#"SELECT _id, trigger, status, COALESCE("startedAt", "createdAt") AS "startedAt", name,
                      "destinationFingerprint", "destinationType",
                      EXISTS (SELECT 1 FROM "BackupRun" reader
                              WHERE reader.kind IN ('restore', 'drill')
                                AND reader.status IN ('queued', 'running')
                                AND reader."restoredBackupRunId" = backup._id) AS "isRead"
               FROM "BackupRun" backup
               WHERE kind = 'backup' AND "deletedAt" IS NULL
                 AND ("runnerState" -> $1) IS DISTINCT FROM 'true'"#,
        )
        .bind(UNKNOWN_OUTCOME_STATE_KEY)
        .fetch_all(self.store.pool())
        .await
        .map_err(said)?;
        let cutoff = Utc::now() - ChronoDuration::days(days);
        let mut deleted = 0u32;
        for run in select_expired_backups(&runs, cutoff, just_finished) {
            if let Some(name) = run.name.as_deref().filter(|_| {
                destination.holds(
                    run.destination_fingerprint.as_deref(),
                    run.destination_type.as_deref(),
                )
            }) {
                destination
                    .storage
                    .delete_prefix(&destination.folder_key(name))
                    .await?;
            }
            sqlx::query(r#"DELETE FROM "BackupRun" WHERE _id = $1"#)
                .bind(run.id)
                .execute(self.store.pool())
                .await
                .map_err(said)?;
            deleted += u32::from(run.status == "succeeded");
        }
        Ok(match deleted {
            0 => "No backup was older than the retention.".to_string(),
            count => format!(
                "Deleted {count} backup{} older than {days} day{}.",
                if count == 1 { "" } else { "s" },
                if days == 1 { "" } else { "s" }
            ),
        })
    }
}

/// The files are at the destination, at their size, and pg_restore reads the dump there.
async fn verify(
    backup: &Backup<'_>,
    tools: &PostgresTools,
    dump: Option<&WrittenDump>,
    has_clickhouse: bool,
) -> Result<((), Option<String>), RunStop> {
    let Backup {
        destination, name, ..
    } = *backup;
    if let Some(dump) = dump {
        let key = destination.postgres_key(name);
        match destination.storage.object_size(&key).await? {
            Some(size) if size == dump.size => {}
            Some(size) => {
                return Err(RunStop::Failed(format!(
                    "The PostgreSQL dump at the destination is {size} bytes; {} were written.",
                    dump.size
                )))
            }
            None => {
                return Err(RunStop::Failed(
                    "The PostgreSQL dump is not at the destination after it was written."
                        .to_string(),
                ))
            }
        }
        let stored = destination.storage.get_stream(&key).await?;
        list_archive(&tools.set.pg_restore, stored, &tools.environment).await?;
    }
    if has_clickhouse {
        let metadata = destination
            .storage
            .object_size(&destination.clickhouse_metadata_key(name))
            .await?;
        if metadata.is_none() {
            return Err(RunStop::Failed(
                "ClickHouse's own record of the backup (.backup) is not at the destination."
                    .to_string(),
            ));
        }
    }
    Ok(((), None))
}

/// A backup, as the retention sees it (`BackupRetentionCandidate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptBackup {
    /// The run that made it.
    pub id: Uuid,
    /// Why it was taken; a backup before an upgrade is kept longer (#12908).
    pub trigger: String,
    /// Whether it succeeded.
    pub status: String,
    /// When it started, or was queued when it never started.
    pub started_at: DateTime<Utc>,
    /// Its name.
    pub name: Option<String>,
    /// The destination it is at.
    pub destination_fingerprint: Option<String>,
    /// That destination's storage.
    pub destination_type: Option<String>,
    /// Whether a restore or a drill is reading it.
    pub is_read: bool,
}

impl<'r> sqlx::FromRow<'r, PgRow> for KeptBackup {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            trigger: row.try_get("trigger")?,
            status: row.try_get("status")?,
            started_at: row.try_get("startedAt")?,
            name: row.try_get("name")?,
            destination_fingerprint: row.try_get("destinationFingerprint")?,
            destination_type: row.try_get("destinationType")?,
            is_read: row.try_get("isRead")?,
        })
    }
}

/// Which backups the retention deletes, oldest first (`selectBackupsToDelete`): the finished
/// ones that started before `cutoff` - except the newest one that succeeded, kept however old
/// it is, so backups that stopped never leave the instance without one to restore; the newest
/// taken before an upgrade that succeeded, which an upgrade's rollback restores (#12908); one
/// being read; and the one just made.
pub fn select_expired_backups(
    runs: &[KeptBackup],
    cutoff: DateTime<Utc>,
    just_finished: Uuid,
) -> Vec<&KeptBackup> {
    let newest = |is_one: fn(&KeptBackup) -> bool| {
        runs.iter()
            .filter(|run| (run.status == "succeeded" || run.id == just_finished) && is_one(run))
            .max_by_key(|run| run.started_at)
            .map(|run| run.id)
    };
    let kept = [
        newest(|_| true),
        newest(|run| run.trigger == "before-upgrade"),
        Some(just_finished),
    ];
    let mut expired: Vec<&KeptBackup> = runs
        .iter()
        .filter(|run| {
            !matches!(run.status.as_str(), "queued" | "running")
                && !run.is_read
                && !kept.contains(&Some(run.id))
                && run.started_at < cutoff
        })
        .collect();
    expired.sort_by_key(|run| run.started_at);
    expired
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_ch::client::{ClickHouseClient, ClickHouseConfig};
    use std::path::PathBuf;
    use std::time::SystemTime;

    #[test]
    fn a_dump_an_earlier_version_left_on_this_server_is_removed() -> std::io::Result<()> {
        let folder = tempfile::TempDir::new()?;
        let now = SystemTime::now();
        let two_days_ago = now - Duration::from_secs(2 * 24 * 60 * 60);
        let make = |name: &str, at: SystemTime| -> std::io::Result<PathBuf> {
            let made = folder.path().join(name);
            std::fs::create_dir(&made)?;
            std::fs::write(made.join("postgres.dump"), "PGDMP")?;
            std::fs::File::open(&made)?.set_modified(at)?;
            Ok(made)
        };
        let left = make("oneuptime-backup-stage-1", two_days_ago)?;
        // One a server of an earlier version may be writing still, and one of something else.
        let in_use = make("oneuptime-backup-stage-2", now)?;
        let other = make("other-stage-3", two_days_ago)?;
        remove_left_over_dumps(folder.path());
        assert!(!left.exists());
        assert!(in_use.exists() && other.exists());
        // Without a temporary folder there is nothing to remove.
        remove_left_over_dumps(&left);
        Ok(())
    }

    #[tokio::test]
    async fn the_runner_prints_nothing_secret() -> Result<(), Box<dyn std::error::Error>> {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy_with(sqlx::postgres::PgConnectOptions::new().port(1));
        let clickhouse = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
        let store = PgGovernanceStore::new(pool, clickhouse, None);
        let env = EnvSource::from_pairs([("ENCRYPTION_SECRET", "s3cret".to_string())]);
        let runner = BackupRunner::new(&store, &env);
        assert_eq!(format!("{runner:?}"), "BackupRunner { .. }");
        Ok(())
    }
}
