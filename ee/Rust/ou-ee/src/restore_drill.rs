//! One restore drill (#12907), step by step, as its `BackupRun` row shows it (Node's
//! `ee/Server/Backup/RestoreDrill.ts`): the newest backup restored, the way a restore would, but
//! beside the live data rather than over it.
//!
//! 1. Check the backup: the newest that succeeded at the destination - its files and manifest
//!    are there, and this installation can restore it ([`crate::restore_preview`]).
//! 2. Restore PostgreSQL: into a scratch database beside the live one, its checksum checked, its
//!    projects, users, monitors and status pages counted against the backup's.
//! 3. Restore ClickHouse: into a scratch database beside the live one, when its disk has room
//!    for it; its tables and rows counted.
//! 4. Clean up: the scratch databases dropped.
//!
//! Nothing OneUptime uses is touched. The scratch databases are dropped whatever happens: when a
//! step fails, when a master admin cancels, and - when the worker stopped half way - by the next
//! tick ([`BackupRunner::recover_interrupted_drill`]). How long the restores took is kept in the
//! row's `runnerState`: it is about how long a restore takes in an incident. A drill that could
//! not run - OneUptime restarted while it ran, there was no backup to restore, or no scratch
//! database could be made - says so there (`couldNotRun`), so nothing says a backup did not
//! restore when none was tried.

use crate::backup_destination::{BackupDestination, BackupManifest, ManifestClickhouse};
use crate::backup_postgres::suffixed_database_name;
use crate::backup_recorder::{
    iso, RunIdentity, RunRecorder, RunStop, StepKey, StepProgress, DRILL_STEPS,
};
use crate::backup_runner::{fields, sentence, unless_cancelled, BackupRunner};
use crate::backup_store::BackupFailure;
use crate::restore_preview::{issues_text, BackupRow};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::time::Instant;
use tokio::sync::watch;
use uuid::Uuid;

/// A drill restores ClickHouse only when its disk has this much more free than the backup's
/// size (`RESTORE_DRILL_CLICKHOUSE_ROOM_FACTOR`).
const CLICKHOUSE_ROOM_FACTOR: f64 = 1.25;

/// What a drill records in `runnerState`, as it sets each thing up (`RestoreDrillState`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DrillState {
    /// The scratch database PostgreSQL is restored into.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub postgres_database: Option<String>,
    /// The scratch database ClickHouse is restored into.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clickhouse_database: Option<String>,
    /// How long the restores took, in whole seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restore_seconds: Option<u64>,
    /// Why ClickHouse was not restored, when it was in the backup and was not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clickhouse_not_restored: Option<String>,
    /// A drill that failed without trying the backup: it could not run.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub could_not_run: bool,
}

impl DrillState {
    /// A run's state, as its row holds it.
    pub fn read(value: Option<&Value>) -> Self {
        value
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default()
    }
}

/// `12.3 GB`, `450 MB`, `12 KB`: the sizes a drill's messages give (`describeSize`).
pub fn describe_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let size = bytes as f64;
    if size >= KB * KB * KB {
        format!("{:.1} GB", size / (KB * KB * KB))
    } else if size >= KB * KB {
        format!("{:.0} MB", (size / (KB * KB)).round())
    } else if size >= KB {
        format!("{:.0} KB", (size / KB).round())
    } else {
        format!("{bytes} bytes")
    }
}

/// The restored copy's counts against the backup's, which were read just before pg_dump took its
/// snapshot (`compareRestoredCounts`): what was made or deleted in between moves them a little,
/// and is said, not failed. A kind the backup counted that the copy lacks, or holds none of where
/// the backup held some, did not restore: `Err`.
pub fn compare_restored_counts(
    restored: &Map<String, Value>,
    backup: &Map<String, Value>,
) -> Result<String, String> {
    let (mut holds, mut differences, mut missing) = (Vec::new(), Vec::new(), Vec::new());
    for (key, one) in [
        ("projects", "project"),
        ("users", "user"),
        ("monitors", "monitor"),
        ("statusPages", "status page"),
    ] {
        let describe = |count: i64| format!("{count} {one}{}", if count == 1 { "" } else { "s" });
        let copy = restored.get(key).and_then(Value::as_i64);
        holds.extend(copy.map(describe));
        match (copy, backup.get(key).and_then(Value::as_i64)) {
            (None, Some(held)) => missing.push(describe(held)),
            (Some(0), Some(held)) if held > 0 => missing.push(describe(held)),
            (Some(count), Some(held)) if count != held => differences.push(describe(held)),
            _ => {}
        }
    }
    let holds = if holds.is_empty() {
        "The restored copy holds none of the records OneUptime counts.".to_string()
    } else {
        format!("The restored copy holds {}.", holds.join(", "))
    };
    if !missing.is_empty() {
        return Err(format!(
            "The PostgreSQL backup restored, but not its data: the backup held {}. {holds}",
            missing.join(", ")
        ));
    }
    if differences.is_empty() {
        Ok(holds)
    } else {
        Ok(format!(
            "{holds} The backup counted {} just before pg_dump started: what changed in between.",
            differences.join(", ")
        ))
    }
}

impl BackupRunner<'_> {
    /// Runs the drill a row stands for (`RestoreDrill.run`), and records how it went; a failure
    /// is emailed to the master admins.
    pub async fn drill(
        &self,
        identity: RunIdentity,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(), sqlx::Error> {
        let recorder = self.recorder(identity, &DRILL_STEPS);
        recorder.start().await;
        let mut state = DrillState::default();
        let drilled =
            unless_cancelled(cancel, Box::pin(self.drill_steps(&recorder, &mut state))).await;
        let Err(stop) = drilled else {
            return recorder
                .finish("succeeded", fields(json!({ "runnerState": state })))
                .await;
        };
        state.could_not_run = matches!(stop, RunStop::CouldNotRun(_));
        let cleaned = match self.clean_up_drill(&mut state).await {
            Ok(dropped) if dropped.is_empty() => {
                "Nothing OneUptime uses was changed.".to_string()
            }
            Ok(_) => {
                "Its scratch databases were dropped; nothing OneUptime uses was changed.".to_string()
            }
            Err(err) => format!(
                "Dropping its scratch databases failed too ({err}): drop {} by hand. Nothing OneUptime uses was changed.",
                state
                    .postgres_database
                    .iter()
                    .chain(&state.clickhouse_database)
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(" and ")
            ),
        };
        let is_cancelled = stop == RunStop::Cancelled;
        let (status, why) = if is_cancelled {
            ("cancelled", "The restore drill was cancelled.".to_string())
        } else {
            ("failed", sentence(&stop))
        };
        let message = format!("{why} {cleaned}");
        recorder
            .finish(
                status,
                fields(json!({ "error": message, "runnerState": state })),
            )
            .await?;
        if !is_cancelled {
            self.store
                .notify_backup_failure(BackupFailure::of(recorder.identity(), &message), self.env)
                .await;
        }
        Ok(())
    }

    async fn save_drill_state(&self, recorder: &RunRecorder, state: &DrillState) {
        recorder
            .update(fields(json!({ "runnerState": state })))
            .await;
    }

    async fn drill_steps(
        &self,
        recorder: &RunRecorder,
        state: &mut DrillState,
    ) -> Result<(), RunStop> {
        let destination = self.destination("drill").await?;
        let (backup, manifest) = recorder
            .run_step(
                StepKey::CheckBackup,
                self.newest_backup(recorder, &destination),
            )
            .await?;
        let short = recorder.identity().id.simple().to_string()[..8].to_string();
        let started = Instant::now();
        recorder
            .run_step(
                StepKey::RestorePostgres,
                self.drill_postgres(recorder, &destination, &manifest, &short, state),
            )
            .await?;
        let clickhouse = manifest
            .clickhouse
            .as_ref()
            .filter(|_| backup.includes_clickhouse);
        match clickhouse {
            None => {
                recorder
                    .skip_step(
                        StepKey::RestoreClickhouse,
                        "The backup holds no ClickHouse telemetry.",
                    )
                    .await;
            }
            Some(clickhouse) => match self.clickhouse_room_problem(clickhouse).await {
                Some(no_room) => {
                    recorder
                        .skip_step(StepKey::RestoreClickhouse, &no_room)
                        .await;
                    state.clickhouse_not_restored = Some(no_room);
                }
                None => {
                    let engine = destination
                        .storage
                        .clickhouse_engine(&destination.clickhouse_key(&manifest.name));
                    recorder
                        .run_step(
                            StepKey::RestoreClickhouse,
                            self.drill_clickhouse(recorder, &engine, clickhouse, &short, state),
                        )
                        .await?;
                }
            },
        }
        state.restore_seconds = Some(started.elapsed().as_secs());
        self.save_drill_state(recorder, state).await;
        recorder
            .run_step(StepKey::CleanUp, async {
                self.clean_up_drill(state).await?;
                let message =
                    "The scratch databases were dropped as each restore finished.".to_string();
                Ok(((), Some(message)))
            })
            .await
    }

    /// The newest backup that succeeded at this destination (`findBackupToDrill`), checked.
    async fn newest_backup(
        &self,
        recorder: &RunRecorder,
        destination: &BackupDestination,
    ) -> Result<((BackupRow, BackupManifest), Option<String>), RunStop> {
        let backup = self.backup_to_drill(destination).await?.ok_or_else(|| {
            RunStop::CouldNotRun("There is no backup at the destination to restore yet. The next drill runs on the schedule.".to_string())
        })?;
        let preview = self
            .restore_preview(&backup, destination, true, backup.includes_clickhouse)
            .await;
        let (Some(manifest), true) = (preview.manifest, preview.problems.is_empty()) else {
            return Err(RunStop::Failed(issues_text(&preview.problems)));
        };
        recorder
            .update(fields(json!({
                "restoredBackupRunId": backup.id,
                "manifest": manifest,
                "name": manifest.name,
                "location": destination.location_of(&manifest.name),
                "destinationType": destination.destination_type,
                "destinationFingerprint": destination.fingerprint(),
            })))
            .await;
        let started = iso(backup.started_at.unwrap_or(manifest.started_at));
        let message = format!("The newest backup, started {started}.");
        Ok(((backup, manifest), Some(message)))
    }

    /// The backup a drill restores: the newest that succeeded at the current destination.
    pub async fn backup_to_drill(
        &self,
        destination: &BackupDestination,
    ) -> Result<Option<BackupRow>, sqlx::Error> {
        let newest: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "BackupRun"
               WHERE kind = 'backup' AND status = 'succeeded' AND "deletedAt" IS NULL
                 AND (  "destinationFingerprint" = $1
                     OR ("destinationFingerprint" IS NULL
                         AND COALESCE("destinationType", $2) = $2))
               ORDER BY "startedAt" DESC NULLS LAST, "createdAt" DESC LIMIT 1"#,
        )
        .bind(destination.fingerprint())
        .bind(&destination.destination_type)
        .fetch_optional(self.store.pool())
        .await?;
        self.backup_row(newest).await
    }

    async fn drill_postgres(
        &self,
        recorder: &RunRecorder,
        destination: &BackupDestination,
        manifest: &BackupManifest,
        short: &str,
        state: &mut DrillState,
    ) -> Result<((), Option<String>), RunStop> {
        let info = self.postgres.server_info().await?;
        let database = suffixed_database_name(&info.database, &format!("_drill_{short}"));
        state.postgres_database = Some(database.clone());
        self.save_drill_state(recorder, state).await;
        // No scratch database, no drill: that says nothing of the backup.
        self.postgres
            .create(&database, &info.encoding)
            .await
            .map_err(|err| {
                RunStop::CouldNotRun(format!("PostgreSQL did not make the scratch database {database} to restore into: {err}. The user OneUptime connects as needs CREATEDB"))
            })?;
        self.restore_dump_into(recorder, destination, manifest, &database)
            .await
            .map_err(|stop| {
                RunStop::Failed(format!("The newest backup did not restore: {stop}"))
            })?;
        let contents = self.postgres.contents(&database).await?;
        let held = manifest
            .postgres
            .as_ref()
            .map(|postgres| postgres.counts.clone())
            .unwrap_or_default();
        let compared = compare_restored_counts(&contents.counts, &held)?;
        // Dropped at once: the drill has what it came for.
        self.postgres.drop(&database).await?;
        state.postgres_database = None;
        self.save_drill_state(recorder, state).await;
        Ok(((), Some(compared)))
    }

    async fn drill_clickhouse(
        &self,
        recorder: &RunRecorder,
        engine: &str,
        backup: &ManifestClickhouse,
        short: &str,
        state: &mut DrillState,
    ) -> Result<((), Option<String>), RunStop> {
        let step = StepKey::RestoreClickhouse;
        let database = format!("{}_drill_{short}", self.clickhouse.database());
        state.clickhouse_database = Some(database.clone());
        self.save_drill_state(recorder, state).await;
        self.clickhouse
            .drop_database(&database)
            .await
            .map_err(|err| {
                RunStop::CouldNotRun(format!("ClickHouse did not clear the scratch database {database} to restore into: {err}"))
            })?;
        let total = StepProgress {
            done_bytes: Some(0),
            total_bytes: Some(backup.size_in_bytes),
            total_files: Some(backup.file_count),
            ..StepProgress::default()
        };
        recorder.progress(step, total).await;
        let id = Uuid::new_v4().to_string();
        let restored = async {
            self.clickhouse
                .start_restore(engine, &id, &backup.database, &database, false)
                .await?;
            self.follow_clickhouse(recorder, step, &id, |status| StepProgress {
                done_bytes: Some(status.bytes_read).filter(|bytes| *bytes > 0),
                done_files: Some(status.files_read).filter(|files| *files > 0),
                ..StepProgress::default()
            })
            .await
        }
        .await;
        restored.map_err(|stop| {
            RunStop::Failed(format!(
                "The newest backup's ClickHouse telemetry did not restore: {stop}"
            ))
        })?;
        // Nothing writes into the copy: its views would only follow the live data's.
        self.clickhouse.drop_materialized_views(&database).await?;
        let tables = self.clickhouse.count_tables(&database).await?;
        let rows = self.clickhouse.count_rows(&database).await?;
        if tables == 0 {
            return Err(RunStop::Failed(
                "ClickHouse restored the backup, but no table came back.".to_string(),
            ));
        }
        self.clickhouse.drop_database(&database).await?;
        state.clickhouse_database = None;
        self.save_drill_state(recorder, state).await;
        let s = |count: u64| if count == 1 { "" } else { "s" };
        Ok((
            (),
            Some(format!(
                "The restored copy holds {tables} table{} and {rows} row{}.",
                s(tables),
                s(rows)
            )),
        ))
    }

    /// Why ClickHouse is not restored this time, or `None` when its disk has room
    /// (`findClickhouseRoomProblem`): a restore beside the live data needs about the backup's
    /// size, and a disk that fills stops ClickHouse - the drill never risks it. A free space
    /// that cannot be read is said too, not taken for room.
    async fn clickhouse_room_problem(&self, backup: &ManifestClickhouse) -> Option<String> {
        let needed = (backup.size_in_bytes as f64 * CLICKHOUSE_ROOM_FACTOR).ceil() as u64;
        match self.clickhouse.free_space_in_bytes().await {
            Ok(free) if free >= needed => None,
            Ok(free) => Some(format!(
                "Not restored: ClickHouse has {} free, and restoring this backup beside the live data needs about {}. PostgreSQL was restored and checked.",
                describe_size(free),
                describe_size(needed)
            )),
            Err(err) => Some(format!(
                "Not restored: ClickHouse's free disk space could not be read ({err}). PostgreSQL was restored and checked."
            )),
        }
    }

    /// Drops the scratch databases a drill made, as far as its state says it made them
    /// (`cleanUp`). Answers their names.
    async fn clean_up_drill(&self, state: &mut DrillState) -> Result<Vec<String>, String> {
        let mut dropped = Vec::new();
        if let Some(database) = state.postgres_database.clone() {
            self.postgres
                .drop(&database)
                .await
                .map_err(|err| err.to_string())?;
            state.postgres_database = None;
            dropped.push(database);
        }
        if let Some(database) = state.clickhouse_database.clone() {
            self.clickhouse.drop_database(&database).await?;
            state.clickhouse_database = None;
            dropped.push(database);
        }
        Ok(dropped)
    }

    /// A drill whose worker stopped (`recoverInterrupted`): its scratch databases dropped, then
    /// what happened, for its row, and its state - it could not run, and it names the scratch
    /// databases that could not be dropped, for whoever drops them by hand. It does not run
    /// again: the next one is a week later.
    pub async fn recover_interrupted_drill(
        &self,
        runner_state: Option<&Value>,
    ) -> (Result<String, String>, DrillState) {
        let mut state = DrillState::read(runner_state);
        state.could_not_run = true;
        let dropped = self.clean_up_drill(&mut state).await.map(|dropped| {
            let cleaned = if dropped.is_empty() {
                "Nothing OneUptime uses was changed.".to_string()
            } else {
                format!(
                    "Its scratch databases were dropped ({}); nothing OneUptime uses was changed.",
                    dropped.join(", ")
                )
            };
            format!("OneUptime stopped while the restore drill ran (it may have been restarted). {cleaned} The next drill runs on the schedule.")
        });
        (dropped, state)
    }
}
