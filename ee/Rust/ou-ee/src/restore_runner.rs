//! One restore, step by step, as its `BackupRun` row shows it (Node's
//! `ee/Server/Backup/RestoreRunner.ts`):
//!
//! 1. Check the backup: what it holds, that its files are there, that this installation can
//!    restore it ([`crate::restore_preview`]).
//! 2. Back up the current data: a backup first, unless the master admin chose not to.
//! 3. Restore PostgreSQL: into a new database beside the live one.
//! 4. Restore ClickHouse: the live telemetry set aside, the backup's restored.
//! 5. Switch over: the restored PostgreSQL takes the live one's name, and knows the backup it
//!    came from, which was still running then, as the finished one it is, and a restore that
//!    was running then as one that is over.
//! 6. Upgrade the restored data: schema migrations, ClickHouse's tables and views, the cached
//!    permissions, and whose backup settings stay (#13068).
//! 7. Clean up: the data set aside goes once a backup of it exists.
//!
//! Until ClickHouse is restored and PostgreSQL switched over, nothing OneUptime uses has
//! changed, and a failure, a cancel or a restart leaves everything as it was. When ClickHouse or
//! the switch fails, what was set aside is put back. The run's `runnerState` says what was set
//! up, so a run that stops half way (the worker restarted) is undone by the next tick
//! ([`BackupRunner::recover_interrupted_restore`]).

use crate::backup_catalog::{sync_catalog, write_finished_backup};
use crate::backup_destination::{
    describe_destination, destination_fingerprint, BackupDestination, BackupManifest,
    CREDENTIAL_CONFIG_KEYS,
};
use crate::backup_engine::said;
use crate::backup_postgres::suffixed_database_name;
use crate::backup_recorder::{
    RunIdentity, RunRecorder, RunStop, StepKey, StepProgress, RESTORE_STEPS,
};
use crate::backup_runner::{
    fields, sentence, stop_if_cancelled, unless_cancelled, BackupRunner, TRIGGER_BEFORE_RESTORE,
};
use crate::backup_store::BackupFailure;
use crate::postgres_tools::restore_archive;
use crate::restore_preview::{issues_text, major_of, unacknowledged_warnings, BackupRow};
use chrono::Utc;
use futures::future::try_join_all;
use ou_base_api::{announce_access_change, AccessChange, PERMISSION_MARK_KEYS_START};
use ou_cache::CacheBackend;
use ou_config::DatastoreConfig;
use ou_db_ch::schema::{apply_clickhouse_baseline, ClickHouseBaseline, ClusterTarget};
use ou_jobs::PgJobQueue;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::sync::atomic::AtomicU64;
use tokio::sync::watch;
use uuid::Uuid;

/// What a restore records in `runnerState`, as it sets each thing up (`RestoreRunnerState`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RestoreState {
    /// Whether a backup of the current data is taken first.
    pub take_backup_first: bool,
    /// The warnings the master admin acknowledged.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub acknowledged_warnings: Vec<String>,
    /// The database PostgreSQL is restored into.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub postgres_restore_database: Option<String>,
    /// The live database's name once it is set aside.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub postgres_set_aside_database: Option<String>,
    /// Whether the restored database is the live one.
    pub postgres_switched: bool,
    /// The live telemetry's name once it is set aside.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clickhouse_set_aside_database: Option<String>,
    /// Whether the telemetry was restored.
    pub clickhouse_restored: bool,
    /// Whose backup settings stay was settled after the switch-over (#13068).
    pub backup_settings_settled: bool,
    /// What the restore kept, as no backup of it was taken.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kept_databases: Vec<String>,
}

impl RestoreState {
    /// A run's state, as its row holds it.
    pub fn read(value: Option<&Value>) -> Self {
        value
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default()
    }
}

/// What the row of a restore says that the restored data takes for a running one: the backup was
/// the one taken before it.
const ENDED_AFTER_THE_BACKUP: &str = "The data was restored from a backup that was made before this ended, so how it ended is not known here.";

/// How many cached permission sets are deleted side by side.
const CLEARED_AT_ONCE: usize = 32;

/// Whether a key of the server's cache is one of the permission sets a restore clears
/// (`isRestoreClearedCacheKey`): a user's global set, `user-<id>` with nothing after the id, or
/// their set in a project. The queues, the sessions, the locks and the other keys that start
/// with `user-` stay.
pub fn is_restore_cleared_cache_key(key: &str) -> bool {
    key.strip_prefix("user-")
        .is_some_and(|user| Uuid::parse_str(user).is_ok())
        || key.starts_with("project-permissions-")
}

/// Deletes the permissions OneUptime keeps for every signed-in user, built from the data before
/// the restore (`clearCachesAfterRestore`): they are rebuilt from the restored data on the next
/// request. They are in Valkey, or in the server's own memory where there is none (#17587). The
/// marks they count under go first, so that one a request is writing now does not count either.
/// Says how many went. OneUptime's keys have no `namespace`; a test's do.
pub async fn clear_cached_permissions(
    cache: &dyn CacheBackend,
    namespace: &str,
) -> Result<String, String> {
    let marks = format!("{namespace}{PERMISSION_MARK_KEYS_START}");
    delete_all(cache, cache.keys_starting_with(&marks).await.map_err(said)?).await?;
    let mut cached: Vec<String> = Vec::new();
    for kind in ["user-", "project-permissions-"] {
        let start = format!("{namespace}{kind}");
        let found = cache.keys_starting_with(&start).await.map_err(said)?;
        cached.extend(found.into_iter().filter(|key| {
            key.strip_prefix(namespace)
                .is_some_and(is_restore_cleared_cache_key)
        }));
    }
    let cleared = cached.len();
    delete_all(cache, cached).await?;
    Ok(format!(
        "Cleared {cleared} cached permission{}.",
        if cleared == 1 { "" } else { "s" }
    ))
}

async fn delete_all(cache: &dyn CacheBackend, keys: Vec<String>) -> Result<(), String> {
    for keys in keys.chunks(CLEARED_AT_ONCE) {
        try_join_all(keys.iter().map(|key| cache.delete(key)))
            .await
            .map_err(said)?;
    }
    Ok(())
}

/// This installation's own backup settings, as they were just before the switch-over (#13068):
/// the row, as JSON.
type SettingRow = Map<String, Value>;

/// The columns of the backup settings a restore keeps: all but the row's own id and dates, so
/// nothing of the backup's is left beside them (`getKeptBackupSettingValues`).
const KEPT_SETTING_COLUMNS: [&str; 15] = [
    "destinationType",
    "destinationProvider",
    "config",
    "secrets",
    "isEnabled",
    "frequency",
    "timeOfDay",
    "dayOfWeek",
    "retentionInDays",
    "includesClickhouse",
    "isDrillEnabled",
    "nextBackupAt",
    "retryBackupAt",
    "nextDrillAt",
    "lastFailureNotifiedAt",
];

fn setting_type(row: &SettingRow) -> &str {
    row.get("destinationType")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn setting_config(row: &SettingRow) -> Map<String, Value> {
    fields(row.get("config").cloned().unwrap_or_default())
}

fn setting_fingerprint(row: &SettingRow) -> String {
    destination_fingerprint(setting_type(row), &setting_config(row))
}

fn describe_setting(row: &SettingRow) -> String {
    describe_destination(setting_type(row), &setting_config(row))
}

/// What the steps of one restore share.
struct Restore<'a> {
    recorder: &'a RunRecorder,
    cancel: &'a watch::Receiver<bool>,
    state: &'a mut RestoreState,
    /// The first eight digits of the run's id: what its databases are named with.
    short: String,
}

impl Restore<'_> {
    async fn save_state(&self) {
        self.recorder
            .update(fields(json!({ "runnerState": self.state })))
            .await;
    }
}

impl BackupRunner<'_> {
    /// Restores the backup a restore row names (`RestoreRunner.run`), and records how it went; a
    /// failure is emailed to the master admins.
    pub async fn restore(
        &self,
        identity: RunIdentity,
        runner_state: Option<&Value>,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(), sqlx::Error> {
        let recorder = self.recorder(identity, &RESTORE_STEPS);
        recorder.start().await;
        let mut state = RestoreState::read(runner_state);
        let mut read_from = None;
        let restored =
            Box::pin(self.restore_steps(&recorder, cancel, &mut state, &mut read_from)).await;
        let Err(stop) = restored else {
            return recorder
                .finish("succeeded", fields(json!({ "runnerState": state })))
                .await;
        };
        let mut said = vec![match &stop {
            RunStop::Cancelled => "The restore was cancelled. Nothing was changed.".to_string(),
            other => sentence(other),
        }];
        said.extend(self.undo(&mut state).await.unwrap_or_else(|err| {
            vec![format!(
                "Putting the data back failed too: {} Check the databases by hand.",
                sentence(err)
            )]
        }));
        // Stopped after the switch-over: never back up into another installation's storage.
        if state.postgres_switched && !state.backup_settings_settled {
            said.extend(
                self.turn_off_backups_to_another_destination(read_from.as_deref())
                    .await,
            );
        }
        if state.postgres_switched {
            self.list_backups_after_a_stop(read_from.as_deref()).await;
        }
        let message = said.join(" ");
        let is_cancelled = stop == RunStop::Cancelled;
        recorder
            .finish(
                if is_cancelled { "cancelled" } else { "failed" },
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

    async fn restore_steps(
        &self,
        recorder: &RunRecorder,
        cancel: &watch::Receiver<bool>,
        state: &mut RestoreState,
        read_from: &mut Option<String>,
    ) -> Result<(), RunStop> {
        let run = recorder.identity().clone();
        let mut restore = Restore {
            recorder,
            cancel,
            state,
            short: run.id.simple().to_string()[..8].to_string(),
        };
        let backup = self
            .backup_row(run.restored_backup_run_id)
            .await?
            .ok_or_else(|| {
                RunStop::Failed("The backup to restore no longer exists.".to_string())
            })?;
        let name = backup.name.clone().unwrap_or_default();
        let destination = self.destination("restore").await?;
        *read_from = Some(destination.fingerprint());

        let manifest = recorder
            .run_step(
                StepKey::CheckBackup,
                self.check_backup(&restore, &backup, &destination),
            )
            .await?;
        // Until the live data is touched, a cancel undoes nothing.
        stop_if_cancelled(cancel)?;

        if restore.state.take_backup_first {
            recorder
                .run_step(
                    StepKey::BackUpCurrentData,
                    self.back_up_current_data(&restore),
                )
                .await?;
        } else {
            recorder
                .skip_step(
                    StepKey::BackUpCurrentData,
                    "Skipped by the master admin who started the restore.",
                )
                .await;
        }
        stop_if_cancelled(cancel)?;

        if run.includes_postgres {
            recorder
                .run_step(
                    StepKey::RestorePostgres,
                    self.restore_postgres(&mut restore, &destination, &manifest),
                )
                .await?;
        } else {
            recorder
                .skip_step(StepKey::RestorePostgres, "PostgreSQL is not restored.")
                .await;
        }
        stop_if_cancelled(cancel)?;

        // From here on the live data changes: the restore finishes on its own.
        if run.includes_clickhouse {
            recorder
                .run_step(
                    StepKey::RestoreClickhouse,
                    self.restore_clickhouse(&mut restore, &destination, &manifest, &name),
                )
                .await?;
        } else {
            recorder
                .skip_step(StepKey::RestoreClickhouse, "ClickHouse is not restored.")
                .await;
        }

        let mut own_setting = None;
        if run.includes_postgres {
            own_setting = recorder
                .run_step(
                    StepKey::SwitchOver,
                    self.switch_over(&mut restore, &destination, &manifest),
                )
                .await?;
        } else {
            recorder
                .skip_step(
                    StepKey::SwitchOver,
                    "Only ClickHouse was restored: nothing to switch.",
                )
                .await;
        }

        recorder
            .run_step(
                StepKey::UpgradeRestoredData,
                self.upgrade_restored_data(&mut restore, &destination, own_setting),
            )
            .await?;
        recorder
            .run_step(StepKey::CleanUp, self.clean_up(&mut restore))
            .await
    }

    /// The backup of a run's row.
    pub(crate) async fn backup_row(
        &self,
        id: Option<Uuid>,
    ) -> Result<Option<BackupRow>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT _id, name, status, "startedAt", "destinationFingerprint", "destinationType",
                      "includesClickhouse"
               FROM "BackupRun" WHERE _id = $1 AND kind = 'backup' AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(self.store.pool())
        .await?;
        row.as_ref().map(backup_row_from_pg).transpose()
    }

    async fn check_backup(
        &self,
        restore: &Restore<'_>,
        backup: &BackupRow,
        destination: &BackupDestination,
    ) -> Result<(BackupManifest, Option<String>), RunStop> {
        let run = restore.recorder.identity();
        let preview = self
            .restore_preview(
                backup,
                destination,
                run.includes_postgres,
                run.includes_clickhouse,
            )
            .await;
        let (Some(manifest), true) = (preview.manifest, preview.problems.is_empty()) else {
            return Err(RunStop::Failed(issues_text(&preview.problems)));
        };
        // A warning that needs acknowledging, which this run was not queued with (#12874).
        let unacknowledged =
            unacknowledged_warnings(&preview.warnings, &restore.state.acknowledged_warnings);
        if !unacknowledged.is_empty() {
            return Err(RunStop::Failed(format!(
                "{} The restore was not acknowledged for it: start it again from the Backups page.",
                issues_text(&unacknowledged)
            )));
        }
        restore
            .recorder
            .update(fields(json!({
                "manifest": manifest,
                "name": manifest.name,
                "location": destination.location_of(&manifest.name),
                "destinationType": destination.destination_type,
                "destinationFingerprint": destination.fingerprint(),
            })))
            .await;
        let message = (!preview.warnings.is_empty()).then(|| issues_text(&preview.warnings));
        Ok((manifest, message))
    }

    /// A backup of its own, before anything changes: while it cannot be made, nothing is
    /// restored.
    async fn back_up_current_data(
        &self,
        restore: &Restore<'_>,
    ) -> Result<((), Option<String>), RunStop> {
        let run = restore.recorder.identity();
        let safety = RunIdentity {
            id: Uuid::new_v4(),
            kind: "backup".to_string(),
            trigger: TRIGGER_BEFORE_RESTORE.to_string(),
            restored_backup_run_id: None,
            started_at: Utc::now(),
            ..run.clone()
        };
        sqlx::query(
            r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, "includesPostgres",
                   "includesClickhouse", "createdByUserId", "startedAt", "heartbeatAt")
               VALUES ($1, 1, 'backup', $2, 'running', $3, $4, $5, $6, $6)"#,
        )
        .bind(safety.id)
        .bind(TRIGGER_BEFORE_RESTORE)
        .bind(safety.includes_postgres)
        .bind(safety.includes_clickhouse)
        .bind(safety.created_by_user_id)
        .bind(safety.started_at)
        .execute(self.store.pool())
        .await?;
        restore
            .recorder
            .update(fields(json!({ "safetyBackupRunId": safety.id })))
            .await;
        match Box::pin(self.back_up(safety, restore.cancel)).await? {
            Ok(()) => Ok(((), None)),
            Err(RunStop::Cancelled) => Err(RunStop::Cancelled),
            Err(stop) => Err(RunStop::Failed(format!(
                "The backup of the current data failed, so nothing was restored: {stop}"
            ))),
        }
    }

    /// The dump at the destination, restored into a new database `database` as it is read, and
    /// checked against the checksum it was written with: until that is done, nothing may take
    /// the database for the backup's.
    pub(crate) async fn restore_dump_into(
        &self,
        recorder: &RunRecorder,
        destination: &BackupDestination,
        manifest: &BackupManifest,
        database: &str,
    ) -> Result<(), RunStop> {
        let step = StepKey::RestorePostgres;
        let postgres = manifest.postgres.as_ref().ok_or(RunStop::Failed(
            "This backup holds no PostgreSQL.".to_string(),
        ))?;
        let tools = self
            .postgres_tools(major_of(&postgres.tool_version))
            .await?;
        let total = StepProgress {
            done_bytes: Some(0),
            total_bytes: Some(postgres.size_in_bytes),
            ..StepProgress::default()
        };
        recorder.progress(step, total).await;
        let read = AtomicU64::new(0);
        let restored = async {
            let key = destination.postgres_key(&manifest.name);
            let dump = destination.storage.get_stream(&key).await?;
            let (pg_restore, environment) = (&tools.set.pg_restore, &tools.environment);
            restore_archive(pg_restore, dump, database, environment, &read).await
        };
        let sha256 = self.with_progress(recorder, step, &read, restored).await?;
        if sha256 != postgres.sha256 {
            return Err(RunStop::Failed("The PostgreSQL dump at the destination does not match the checksum it was written with: it changed, or was damaged, after the backup.".to_string()));
        }
        Ok(())
    }

    async fn restore_postgres(
        &self,
        restore: &mut Restore<'_>,
        destination: &BackupDestination,
        manifest: &BackupManifest,
    ) -> Result<((), Option<String>), RunStop> {
        let info = self.postgres.server_info().await?;
        let database =
            suffixed_database_name(&info.database, &format!("_restore_{}", restore.short));
        restore.state.postgres_restore_database = Some(database.clone());
        restore.save_state().await;
        self.postgres.create(&database, &info.encoding).await?;
        unless_cancelled(
            restore.cancel,
            self.restore_dump_into(restore.recorder, destination, manifest, &database),
        )
        .await?;
        let contents = self.postgres.contents(&database).await?;
        let counted = describe_counts(&contents.counts);
        Ok(((), (!counted.is_empty()).then_some(counted)))
    }

    async fn restore_clickhouse(
        &self,
        restore: &mut Restore<'_>,
        destination: &BackupDestination,
        manifest: &BackupManifest,
        name: &str,
    ) -> Result<((), Option<String>), RunStop> {
        let step = StepKey::RestoreClickhouse;
        let clickhouse = manifest.clickhouse.as_ref().ok_or(RunStop::Failed(
            "This backup holds no ClickHouse.".to_string(),
        ))?;
        let live = self.clickhouse.database().to_string();
        let set_aside = format!("{live}_before_restore_{}", restore.short);
        let check = format!("{live}_restore_check_{}", restore.short);
        let engine = destination
            .storage
            .clickhouse_engine(&destination.clickhouse_key(name));

        // ClickHouse can read the backup: its tables, without their data, beside the live ones.
        let check_id = Uuid::new_v4().to_string();
        self.clickhouse.drop_database(&check).await?;
        let precheck = async {
            self.clickhouse
                .start_restore(&engine, &check_id, &clickhouse.database, &check, true)
                .await?;
            self.clickhouse.wait(&check_id).done().await
        }
        .await;
        let dropped = self.clickhouse.drop_database(&check).await;
        precheck?;
        dropped?;

        restore.state.clickhouse_set_aside_database = Some(set_aside.clone());
        restore.save_state().await;
        self.clickhouse.rename_database(&live, &set_aside).await?;
        self.clickhouse.drop_materialized_views(&set_aside).await?;
        // Something may have made the database again in the meantime (a booting worker).
        if self.clickhouse.database_exists(&live).await? {
            if self.clickhouse.count_tables(&live).await? > 0 {
                return Err(RunStop::Failed(format!(
                    "ClickHouse's {live} database was created again while the restore ran."
                )));
            }
            self.clickhouse.drop_database(&live).await?;
        }

        let total = StepProgress {
            done_bytes: Some(0),
            total_bytes: Some(clickhouse.size_in_bytes),
            total_files: Some(clickhouse.file_count),
            ..StepProgress::default()
        };
        restore.recorder.progress(step, total).await;
        let id = Uuid::new_v4().to_string();
        self.clickhouse
            .start_restore(&engine, &id, &clickhouse.database, &live, false)
            .await?;
        self.follow_clickhouse(restore.recorder, step, &id, |status| StepProgress {
            done_bytes: Some(status.bytes_read).filter(|bytes| *bytes > 0),
            done_files: Some(status.files_read).filter(|files| *files > 0),
            ..StepProgress::default()
        })
        .await?;
        restore.state.clickhouse_restored = true;
        restore.save_state().await;
        Ok(((), None))
    }

    /// Puts the restored PostgreSQL in the live one's place, and answers this installation's own
    /// backup settings, read just before: what it keeps if the backup was made at another
    /// destination (#13068).
    async fn switch_over(
        &self,
        restore: &mut Restore<'_>,
        destination: &BackupDestination,
        manifest: &BackupManifest,
    ) -> Result<(Option<SettingRow>, Option<String>), RunStop> {
        let live = self.postgres.live().to_string();
        let set_aside =
            suffixed_database_name(&live, &format!("_before_restore_{}", restore.short));
        restore.state.postgres_set_aside_database = Some(set_aside.clone());
        restore.save_state().await;
        let own = self.read_backup_setting().await?;
        let restored = restore
            .state
            .postgres_restore_database
            .clone()
            .unwrap_or_default();
        self.postgres.switch_over(&restored, &set_aside).await?;
        restore.state.postgres_switched = true;
        // The live database is the backup's now. It was read while that backup ran, and says so:
        // whatever happens from here on, it is not one to clean up after.
        let listed = write_finished_backup(self.store.pool(), None, manifest, destination).await;
        if let Err(err) = listed {
            tracing::warn!("Backups: the restored data could not be told that its backup is finished; the list of backups is refreshed at the end of the restore. {err}");
        }
        // Nor is another restore running that this data says is: it took the backup first.
        let ended = sqlx::query(
            r#"UPDATE "BackupRun"
               SET status = 'cancelled', "finishedAt" = NOW(), error = $2, steps = NULL,
                   "updatedAt" = NOW()
               WHERE kind <> 'backup' AND status IN ('queued', 'running') AND _id <> $1"#,
        )
        .bind(restore.recorder.identity().id)
        .bind(ENDED_AFTER_THE_BACKUP)
        .execute(self.store.pool())
        .await;
        if let Err(err) = ended {
            tracing::warn!("Backups: the restored data could not be told that the restore it says is running has ended. {err}");
        }
        // This run's row is written there again, and says from the start that it switched.
        restore.save_state().await;
        restore.recorder.reattach().await?;
        Ok((own, None))
    }

    async fn upgrade_restored_data(
        &self,
        restore: &mut Restore<'_>,
        destination: &BackupDestination,
        own_setting: Option<SettingRow>,
    ) -> Result<((), Option<String>), RunStop> {
        let mut notes = Vec::new();
        if restore.state.postgres_switched {
            notes.push(match self.migrate_postgres().await?.len() {
                0 => "PostgreSQL was up to date.".to_string(),
                count => format!(
                    "Applied {count} schema migration{} to PostgreSQL.",
                    if count == 1 { "" } else { "s" }
                ),
            });
            if let Some(cache) = self.store.cache() {
                notes.push(clear_cached_permissions(cache, "").await?);
                // Every server also keeps for a while who may do what, and shows live updates to
                // who could see them before.
                if let Err(error) =
                    announce_access_change(cache, AccessChange::AllAccessChanged).await
                {
                    tracing::warn!(%error, "The servers could not be told of the restored data; they ask again who may do what within a few minutes.");
                }
            }
            notes.push(self.keep_backup_settings(own_setting, destination).await);
            restore.state.backup_settings_settled = true;
            restore.save_state().await;
        }
        if restore.state.clickhouse_restored {
            let undone = self.reconcile_clickhouse().await?;
            notes.push(match undone {
                None => "ClickHouse's tables and views are up to date.".to_string(),
                Some(undone) => format!(
                    "ClickHouse's tables and views are up to date, except for this: {undone}."
                ),
            });
        }
        // The backups at the destination, as the restored data should know them.
        if let Err(err) = sync_catalog(self.store.pool(), destination).await {
            notes.push(format!(
                "The list of backups could not be refreshed: {} Use Find backups.",
                sentence(err)
            ));
        }
        Ok(((), Some(notes.join(" "))))
    }

    /// Brings the restored PostgreSQL up to this release, as `oneuptime migrate` does: the
    /// schema migrations it lacks, which this answers, and the job queue's tables, which a
    /// backup the Node.js server made does not have.
    async fn migrate_postgres(&self) -> Result<Vec<String>, String> {
        let pool = self.store.pool();
        let applied = ou_db_pg::run_release_migrations(pool).await;
        let applied = applied.map_err(said)?;
        let queue = PgJobQueue::new(pool.clone()).ensure_schema().await;
        queue.map(|()| applied).map_err(said)
    }

    /// Brings the telemetry database's tables and views up to this release: those a restored
    /// backup left out, or is too old to have. Answers what ClickHouse refused of it.
    async fn reconcile_clickhouse(&self) -> Result<Option<String>, String> {
        let clickhouse = DatastoreConfig::from_env(self.env).clickhouse;
        let target =
            ClusterTarget::new(&clickhouse.database, &clickhouse.cluster, None).map_err(said)?;
        apply_clickhouse_baseline(
            self.store.clickhouse(),
            ClickHouseBaseline::embedded().map_err(said)?,
            &target,
        )
        .await
        .map(|report| report.undone())
        .map_err(said)
    }

    async fn clean_up(&self, restore: &mut Restore<'_>) -> Result<((), Option<String>), RunStop> {
        let state = &mut *restore.state;
        let postgres = state.postgres_set_aside_database.clone();
        let clickhouse = state
            .clickhouse_set_aside_database
            .clone()
            .filter(|_| state.clickhouse_restored);
        if state.take_backup_first {
            if let Some(database) = postgres {
                self.postgres.drop(&database).await?;
            }
            if let Some(database) = clickhouse {
                self.clickhouse.drop_database(&database).await?;
            }
            return Ok(((), None));
        }
        state.kept_databases = postgres.into_iter().chain(clickhouse).collect();
        let kept = state.kept_databases.join(", ");
        restore.save_state().await;
        Ok((
            (),
            Some(format!("Kept the data from before the restore, as no backup of it was taken: {kept}. Drop it once you no longer need it.")),
        ))
    }

    /// Puts back what a restore that did not finish set up (`undo`): the database it restored
    /// PostgreSQL into goes (unless it was switched in), and the ClickHouse data set aside comes
    /// back (the restored one goes, and the views come back). Answers what it did, in sentences
    /// for the run's error. Once PostgreSQL is switched over, the restore is what is live:
    /// nothing is undone.
    async fn undo(&self, state: &mut RestoreState) -> Result<Vec<String>, String> {
        let mut done = Vec::new();
        if state.postgres_switched {
            return Ok(done);
        }
        if let Some(set_aside) = state.clickhouse_set_aside_database.clone() {
            let live = self.clickhouse.database().to_string();
            if self.clickhouse.database_exists(&set_aside).await? {
                self.clickhouse.drop_database(&live).await?;
                self.clickhouse.rename_database(&set_aside, &live).await?;
                self.reconcile_clickhouse().await?;
                done.push("ClickHouse's data from before the restore was put back.".to_string());
            }
            state.clickhouse_set_aside_database = None;
            state.clickhouse_restored = false;
        }
        if let Some(database) = state.postgres_restore_database.clone() {
            self.postgres.drop(&database).await.map_err(said)?;
            state.postgres_restore_database = None;
        }
        Ok(done)
    }

    /// A restore whose worker stopped (`recoverInterrupted`): undone as far as it can be, then
    /// what happened, for its row.
    pub async fn recover_interrupted_restore(
        &self,
        runner_state: Option<&Value>,
        read_from: Option<&str>,
    ) -> Result<String, String> {
        let mut state = RestoreState::read(runner_state);
        let undone = self.undo(&mut state).await?;
        if !state.postgres_switched {
            let mut said = vec!["OneUptime stopped while the restore ran (it may have been restarted). Nothing was changed.".to_string()];
            said.extend(undone);
            return Ok(said.join(" "));
        }
        let mut said = vec!["OneUptime stopped after the restored PostgreSQL was switched in; the rest of the restore did not run. Restart OneUptime so it brings the restored data up to this version.".to_string()];
        // Before it settled whose backup settings stay, too (#13068).
        if !state.backup_settings_settled {
            said.extend(
                self.turn_off_backups_to_another_destination(read_from)
                    .await,
            );
        }
        self.list_backups_after_a_stop(read_from).await;
        Ok(said.join(" "))
    }

    /// Lists the backups at the destination after a restore that stopped once PostgreSQL was
    /// switched over, as its end would have: the restored data knows none made since its own,
    /// such as the one taken before the restore. Not when its settings lead somewhere else.
    async fn list_backups_after_a_stop(&self, read_from: Option<&str>) {
        let Ok(destination) = self.destination("restore").await else {
            return;
        };
        if read_from != Some(destination.fingerprint().as_str()) {
            return;
        }
        if let Err(err) = sync_catalog(self.store.pool(), &destination).await {
            tracing::warn!("Backups: the list of backups could not be refreshed after a restore that stopped: {err} Use Find backups.");
        }
    }
}

/// The backup settings a restore keeps (#13068). They are in PostgreSQL, so a restore of it
/// brings back those of the installation that made the backup. When that one backs up to
/// another destination than the one this restore read the backup from - production's backup
/// restored on a staging install - its settings would have this installation back up into that
/// storage, with that installation's credentials, and delete there what its retention says.
impl BackupRunner<'_> {
    async fn read_backup_setting(&self) -> Result<Option<SettingRow>, sqlx::Error> {
        let row: Option<Value> = sqlx::query_scalar(
            r#"SELECT to_jsonb(setting) FROM "BackupSetting" setting
               WHERE "deletedAt" IS NULL ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .fetch_optional(self.store.pool())
        .await?;
        Ok(row.map(fields))
    }

    /// Writes the columns of `values` onto the restored settings, or as a new row when the
    /// backup holds none.
    async fn write_backup_setting(
        &self,
        restored: Option<&SettingRow>,
        values: Map<String, Value>,
    ) -> Result<(), sqlx::Error> {
        match restored
            .and_then(|row| row.get("_id"))
            .and_then(Value::as_str)
        {
            Some(id) => {
                sqlx::query(
                    r#"UPDATE "BackupSetting" AS setting
                       SET ("destinationType", "destinationProvider", config, secrets, "isEnabled",
                            frequency, "timeOfDay", "dayOfWeek", "retentionInDays",
                            "includesClickhouse", "isDrillEnabled", "nextBackupAt", "retryBackupAt",
                            "nextDrillAt", "lastFailureNotifiedAt", "updatedAt")
                         = (SELECT new."destinationType", new."destinationProvider", new.config,
                                   new.secrets, new."isEnabled", new.frequency, new."timeOfDay",
                                   new."dayOfWeek", new."retentionInDays", new."includesClickhouse",
                                   new."isDrillEnabled", new."nextBackupAt", new."retryBackupAt",
                                   new."nextDrillAt", new."lastFailureNotifiedAt", NOW()
                            FROM jsonb_populate_record(setting, $2) AS new)
                       WHERE _id = $1::uuid"#,
                )
                .bind(id)
                .bind(Value::Object(values))
                .execute(self.store.pool())
                .await?;
            }
            None => {
                let mut row = values;
                let now = crate::backup_recorder::iso(Utc::now());
                for (column, value) in [
                    ("_id", json!(Uuid::new_v4())),
                    ("version", json!(1)),
                    ("createdAt", json!(now)),
                    ("updatedAt", json!(now)),
                ] {
                    row.insert(column.to_string(), value);
                }
                sqlx::query(
                    r#"INSERT INTO "BackupSetting"
                       SELECT * FROM jsonb_populate_record(NULL::"BackupSetting", $1)"#,
                )
                .bind(Value::Object(row))
                .execute(self.store.pool())
                .await?;
            }
        }
        Ok(())
    }

    /// After the switch-over, once the restored data is brought up to this release
    /// (`keepBackupSettings`): this installation's own backup settings are kept, unless the
    /// restored ones back up to the destination the backup was read from; then those stay, as
    /// the backup had them, but with this installation's credentials (#13277), which just read
    /// the backup. Answers what it kept, for the step. The restore is done by now: never fails.
    async fn keep_backup_settings(
        &self,
        own: Option<SettingRow>,
        read_from: &BackupDestination,
    ) -> String {
        match self.try_keep_backup_settings(own, read_from).await {
            Ok(kept) => kept,
            Err(err) => {
                let turned_off = self
                    .turn_off_backups_to_another_destination(Some(&read_from.fingerprint()))
                    .await;
                format!(
                    "Could not keep this installation's own backup settings: {} {}",
                    sentence(err),
                    turned_off
                        .as_deref()
                        .unwrap_or("Set them up again in Settings > Backups.")
                )
            }
        }
    }

    async fn try_keep_backup_settings(
        &self,
        own: Option<SettingRow>,
        read_from: &BackupDestination,
    ) -> Result<String, String> {
        let own =
            own.ok_or("this installation's backup settings were gone before the switch-over")?;
        let restored = self.read_backup_setting().await.map_err(said)?;
        if let Some(restored) = restored
            .as_ref()
            .filter(|restored| setting_fingerprint(restored) == read_from.fingerprint())
        {
            return self.keep_own_credentials(&own, restored, read_from).await;
        }
        let values: Map<String, Value> = KEPT_SETTING_COLUMNS
            .iter()
            .map(|column| {
                let value = own.get(*column).cloned().unwrap_or_default();
                (column.to_string(), value)
            })
            .collect();
        self.write_backup_setting(restored.as_ref(), values)
            .await
            .map_err(said)?;
        let goes_on = format!(
            "its backups go on to {}, on its own schedule and retention",
            describe_setting(&own)
        );
        Ok(match restored {
            Some(restored) => format!(
                "Kept this installation's own backup settings: {goes_on}. The backup's settings, which back up to {}, were not kept.",
                describe_setting(&restored)
            ),
            None => format!("Kept this installation's own backup settings, as the backup holds none: {goes_on}."),
        })
    }

    /// A backup made at this installation's destination (`keepOwnCredentials`): the restored
    /// settings stay, with this installation's secrets and the parts of its config that sign in
    /// - one its config leaves out is taken out of the restored config too.
    async fn keep_own_credentials(
        &self,
        own: &SettingRow,
        restored: &SettingRow,
        read_from: &BackupDestination,
    ) -> Result<String, String> {
        let location = read_from.describe();
        // Only credentials of this destination: this installation's may have moved on during the
        // restore.
        if setting_fingerprint(own) != setting_fingerprint(restored) {
            return Ok(format!("Kept the backup settings restored with the backup, with the credentials it was made with: it was made at this installation's destination, {location}, which this installation's own settings no longer named at the switch-over. Check the credentials in Settings > Backups before the next backup."));
        }
        let mut config = setting_config(restored);
        for key in CREDENTIAL_CONFIG_KEYS {
            match setting_config(own).get(key) {
                Some(value) => config.insert(key.to_string(), value.clone()),
                None => config.remove(key),
            };
        }
        let secrets = own.get("secrets").cloned().unwrap_or_default();
        let values = fields(json!({ "config": config, "secrets": secrets }));
        self.write_backup_setting(Some(restored), values)
            .await
            .map_err(said)?;
        Ok(format!("Kept the backup settings restored with the backup, with this installation's credentials, which just read the backup: it was made at this installation's destination, {location}."))
    }

    /// A restore that stopped after the switch-over, before it settled whose backup settings
    /// stay (`turnOffBackupsToAnotherDestination`): when the restored ones back up to another
    /// destination than the one the backup was read from, scheduled backups are turned off, so
    /// this installation never backs up into the storage of the installation that made the
    /// backup. A sentence for the run's error, or `None` when there is nothing to say.
    async fn turn_off_backups_to_another_destination(
        &self,
        read_from: Option<&str>,
    ) -> Option<String> {
        let read_from = read_from?;
        let restored = match self.read_backup_setting().await {
            Ok(restored) => restored?,
            Err(err) => return Some(format!("The restored backup settings could not be read ({err}): check their destination in Settings > Backups before the next backup.")),
        };
        if setting_fingerprint(&restored) == read_from {
            return None;
        }
        let theirs = describe_setting(&restored);
        let turned_off = self
            .write_backup_setting(Some(&restored), fields(json!({ "isEnabled": false })))
            .await;
        Some(match turned_off {
            Ok(()) => format!("Scheduled backups are off: the restored backup settings back up to {theirs}, the destination of the installation that made the backup. Set this installation's destination in Settings > Backups, then turn them on."),
            Err(err) => format!("The restored backup settings back up to {theirs}, the destination of the installation that made the backup, and scheduled backups could not be turned off ({err}): set this installation's destination in Settings > Backups before the next backup."),
        })
    }
}

fn backup_row_from_pg(row: &sqlx::postgres::PgRow) -> Result<BackupRow, sqlx::Error> {
    Ok(BackupRow {
        id: row.try_get("_id")?,
        name: row.try_get("name")?,
        status: row.try_get("status")?,
        started_at: row.try_get("startedAt")?,
        destination_fingerprint: row.try_get("destinationFingerprint")?,
        destination_type: row.try_get("destinationType")?,
        includes_clickhouse: row.try_get("includesClickhouse")?,
    })
}

/// How many of the records people recognise a database holds, in words (`describeCounts`).
pub fn describe_counts(counts: &Map<String, Value>) -> String {
    [
        ("projects", "project"),
        ("users", "user"),
        ("monitors", "monitor"),
        ("statusPages", "status page"),
    ]
    .iter()
    .filter_map(|(key, one)| {
        let count = counts.get(*key)?.as_i64()?;
        Some(format!(
            "{count} {one}{}",
            if count == 1 { "" } else { "s" }
        ))
    })
    .collect::<Vec<_>>()
    .join(", ")
}

#[cfg(test)]
mod row_get_tests {
    use ou_testkit::or_skip;

    use super::*;

    #[tokio::test]
    async fn backup_row_reader_handles_nullable_columns_and_errors_without_panicking(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let run_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "BackupRun" (
                   "_id", "version", "kind", "trigger", "status",
                   "includesPostgres", "includesClickhouse",
                   "name", "startedAt", "destinationFingerprint", "destinationType"
               ) VALUES ($1, 1, 'backup', 'manual', 'queued', TRUE, FALSE, NULL, NULL, NULL, NULL)"#,
        )
        .bind(run_id)
        .execute(&pool)
        .await?;

        let row = sqlx::query(
            r#"SELECT _id, name, status, "startedAt", "destinationFingerprint", "destinationType",
                      "includesClickhouse"
               FROM "BackupRun" WHERE _id = $1"#,
        )
        .bind(run_id)
        .fetch_one(&pool)
        .await?;
        let parsed = backup_row_from_pg(&row)?;
        assert_eq!(parsed.id, run_id);
        assert!(parsed.name.is_none());
        assert!(parsed.started_at.is_none());
        assert!(parsed.destination_fingerprint.is_none());
        assert!(parsed.destination_type.is_none());
        assert!(!parsed.includes_clickhouse);

        let bad_row = sqlx::query(r#"SELECT 1 AS "wrong""#)
            .fetch_one(&pool)
            .await?;
        assert!(backup_row_from_pg(&bad_row).is_err());
        Ok(())
    }
}
