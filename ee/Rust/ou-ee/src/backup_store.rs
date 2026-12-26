//! The backups' settings and runs in PostgreSQL, as the scheduler
//! ([`crate::backup_scheduler`]) moves them: what is due is queued, the oldest queued run is
//! started, one whose worker stopped is cleaned up after, and the master admins are told of a
//! failure (Node's `BackupScheduler.ts` and `BackupNotifications.ts`).

use crate::audit_export::decrypt_json_secrets;
use crate::backup_destination::BackupDestination;
use crate::backup_engine::{
    compute_next_backup_at, compute_next_drill_at, BACKUP_LICENSE_REQUIRED_MESSAGE,
    BACKUP_RETRY_DELAY_SECS, BACKUP_STALE_RUN_SECS,
};
use crate::backup_recorder::RunIdentity;
use crate::backup_runner::{
    clean_up_failed, fields, remove_left_over_dumps, BackupRunner, InterruptedBackup, LeftOver,
    StoppedBackup,
};
use crate::backup_storage::BackupStorage;
use crate::instance_health::{HealthCheck, HealthNotification, HealthNotifier};
use crate::pg_governance::PgGovernanceStore;
use crate::restore_preview::BackupRow;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_http_kit::{ProxyConfig, SsrfPolicy};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::Row;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::spawn_blocking;
use uuid::Uuid;

/// A queued run a master admin cancelled before it started.
pub const BACKUP_CANCELLED_BEFORE_START_MESSAGE: &str =
    "Cancelled by a master admin before it started.";

/// Marks, in a scheduled backup's `runnerState`, the retry of one a restart cut short.
pub const SCHEDULED_RETRY_STATE_KEY: &str = "isScheduledRetry";

/// Marks, in the `runnerState` of a failed backup, that its worker stopped and it is not known
/// whether it was finished, or is being written still: it is asked again until it is.
pub(crate) const UNKNOWN_OUTCOME_STATE_KEY: &str = "isOutcomeUnknown";

/// What such a backup had written, and when to look again ([`LeftOver`]). Without it every tick
/// asks: the destination did not answer.
const LEFT_OVER_STATE_KEY: &str = "leftOver";

/// How long the master admins are told nothing more of backups that keep failing
/// (`BACKUP_FAILURE_NOTIFICATION_INTERVAL_IN_HOURS`): an hourly schedule against a broken bucket
/// is one email, not twelve.
pub const BACKUP_FAILURE_NOTIFICATION_INTERVAL_HOURS: i64 = 12;

/// The backup settings: one row for the instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSettings {
    /// The row.
    pub id: Uuid,
    /// The storage the backups go to.
    pub destination_type: String,
    /// Where in it, and who signs in.
    pub config: Option<Map<String, Value>>,
    /// Its credentials, encrypted.
    pub secrets: Option<String>,
    /// Whether the schedule runs.
    pub is_enabled: bool,
    /// How often.
    pub frequency: String,
    /// `HH:MM`, UTC.
    pub time_of_day: String,
    /// 0 is Sunday.
    pub day_of_week: i32,
    /// How long a backup is kept.
    pub retention_in_days: i32,
    /// Whether ClickHouse is backed up too.
    pub includes_clickhouse: bool,
    /// When the next scheduled backup is due.
    pub next_backup_at: Option<DateTime<Utc>>,
    /// When one a restart cut short runs again.
    pub retry_backup_at: Option<DateTime<Utc>>,
    /// Whether the newest backup is restored every week, to try it.
    pub is_drill_enabled: bool,
    /// When the next drill is due.
    pub next_drill_at: Option<DateTime<Utc>>,
    /// When the master admins were last told of a failed backup.
    pub last_failure_notified_at: Option<DateTime<Utc>>,
}

impl<'r> sqlx::FromRow<'r, PgRow> for BackupSettings {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        let config: Option<Value> = row.try_get("config")?;
        Ok(Self {
            id: row.try_get("_id")?,
            destination_type: row.try_get("destinationType")?,
            config: config.and_then(|config| config.as_object().cloned()),
            secrets: row.try_get("secrets")?,
            is_enabled: row.try_get("isEnabled")?,
            frequency: row.try_get("frequency")?,
            time_of_day: row.try_get("timeOfDay")?,
            day_of_week: row.try_get("dayOfWeek")?,
            retention_in_days: row.try_get("retentionInDays")?,
            includes_clickhouse: row.try_get("includesClickhouse")?,
            next_backup_at: row.try_get("nextBackupAt")?,
            retry_backup_at: row.try_get("retryBackupAt")?,
            is_drill_enabled: row.try_get("isDrillEnabled")?,
            next_drill_at: row.try_get("nextDrillAt")?,
            last_failure_notified_at: row.try_get("lastFailureNotifiedAt")?,
        })
    }
}

/// A queued run the backup scheduler started (`claim_next_backup_run`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedBackupRun {
    /// The run.
    pub identity: RunIdentity,
    /// What it was queued with.
    pub runner_state: Option<Value>,
}

/// A run whose worker stopped.
#[derive(Debug)]
struct StaleRun {
    id: Uuid,
    kind: String,
    trigger: String,
    name: Option<String>,
    started_at: Option<DateTime<Utc>>,
    location: Option<String>,
    destination_type: Option<String>,
    destination_fingerprint: Option<String>,
    runner_state: Option<Value>,
    steps: Option<Value>,
}

impl<'r> sqlx::FromRow<'r, PgRow> for StaleRun {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            kind: row.try_get("kind")?,
            trigger: row.try_get("trigger")?,
            name: row.try_get("name")?,
            started_at: row.try_get("startedAt")?,
            location: row.try_get("location")?,
            destination_type: row.try_get("destinationType")?,
            destination_fingerprint: row.try_get("destinationFingerprint")?,
            runner_state: row.try_get("runnerState")?,
            steps: row.try_get("steps")?,
        })
    }
}

/// A failed run, as the master admins are told of it.
#[derive(Debug, Clone, Copy)]
pub struct BackupFailure<'a> {
    /// `backup`, `restore` or `drill`.
    pub kind: &'a str,
    /// What queued it.
    pub trigger: &'a str,
    /// Why it failed.
    pub error: &'a str,
    /// Where it wrote to, or read from.
    pub location: Option<&'a str>,
    /// When it started.
    pub started_at: Option<DateTime<Utc>>,
}

impl<'a> BackupFailure<'a> {
    /// The failure of the run `identity`, which says where itself.
    pub fn of(identity: &'a RunIdentity, error: &'a str) -> Self {
        Self {
            kind: &identity.kind,
            trigger: &identity.trigger,
            error,
            location: None,
            started_at: None,
        }
    }

    /// The email, for an instance called `product` (`BackupNotifications.notifyFailure`).
    fn email(&self, product: &str) -> HealthCheck {
        let (subject, badge, what, remediation) = match (self.kind, self.trigger) {
            ("restore", _) => (
                format!("A restore of your {product} instance failed"),
                "Restore failed",
                "A restore started from the Admin Dashboard",
                "Open Backups in the Admin Dashboard to see the step it stopped on. What the restore had set up was put back, unless the step says otherwise.",
            ),
            ("drill", _) => (
                format!("A restore drill of your {product} backups failed"),
                "Restore drill failed",
                "The weekly restore drill: the newest backup, restored into a scratch database",
                "Open Backups in the Admin Dashboard to see the step it stopped on. The drill restores beside the live data: nothing OneUptime uses was changed, and its scratch databases were dropped, unless the step says otherwise.",
            ),
            (_, trigger) => (
                format!("A backup of your {product} instance failed"),
                "Backup failed",
                match trigger {
                    "scheduled" => "The scheduled backup",
                    "before-restore" => "The backup taken before a restore",
                    "before-upgrade" => "The backup taken before an upgrade, so the upgrade's migrations did not run",
                    _ => "A backup started from the Admin Dashboard",
                },
                "Open Backups in the Admin Dashboard to see the step it stopped on and fix what it names. The backups that succeeded before it are kept.",
            ),
        };
        let started = self
            .started_at
            .map(|at| at.format("%b %-d, %Y, %H:%M UTC").to_string());
        let details = [
            ("What: ", Some(what.to_string())),
            ("Started: ", started),
            ("Where: ", self.location.map(str::to_string)),
            ("Why: ", Some(self.error.to_string())),
        ];
        HealthCheck {
            is_breaching: true,
            is_critical: true,
            subject,
            badge_text: badge.to_string(),
            details: details
                .into_iter()
                .filter_map(|(title, text)| Some((title.to_string(), text?)))
                .collect(),
            remediation: remediation.to_string(),
            breach_message: self.error.to_string(),
            resolved_message: String::new(),
            observed_percent: None,
            threshold_percent: None,
            metadata: Value::Null,
        }
    }
}

/// The steps of a run that stopped: the one it was on failed, the ones after it never ran.
fn stopped_steps(mut steps: Value) -> Value {
    for step in steps.as_array_mut().into_iter().flatten() {
        if step["status"] == json!("running") {
            step["status"] = json!("failed");
        } else if step["status"] == json!("pending") {
            step["status"] = json!("skipped");
        }
    }
    steps
}

/// What the `runnerState` of a backup says that is asked about again.
fn unknown_outcome(left_over: Option<LeftOver>) -> Map<String, Value> {
    let mut state = fields(json!({ UNKNOWN_OUTCOME_STATE_KEY: true }));
    if let Some(left_over) = left_over {
        state.insert(LEFT_OVER_STATE_KEY.to_string(), json!(left_over));
    }
    state
}

impl PgGovernanceStore {
    /// The backup settings, if there are any: the newest row (Node's `getSetting`).
    pub async fn backup_settings(&self) -> Result<Option<BackupSettings>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT _id, "destinationType", config, secrets, "isEnabled", frequency, "timeOfDay",
                      "dayOfWeek", "retentionInDays", "includesClickhouse", "nextBackupAt",
                      "retryBackupAt", "isDrillEnabled", "nextDrillAt", "lastFailureNotifiedAt"
               FROM "BackupSetting"
               WHERE "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .fetch_optional(self.pool())
        .await
    }

    async fn write_backup_settings(&self, id: Uuid, columns: Value) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "BackupSetting" AS setting
               SET ("nextBackupAt", "retryBackupAt", "nextDrillAt", "lastFailureNotifiedAt")
                 = (SELECT new."nextBackupAt", new."retryBackupAt", new."nextDrillAt",
                           new."lastFailureNotifiedAt"
                    FROM jsonb_populate_record(setting, $2) AS new)
               WHERE _id = $1"#,
        )
        .bind(id)
        .bind(columns)
        .execute(self.pool())
        .await
        .map(|_| ())
    }

    /// The storage of a destination's settings, with its credentials.
    pub(crate) fn backup_destination(
        &self,
        destination_type: &str,
        config: Map<String, Value>,
        secrets: Map<String, Value>,
    ) -> Result<BackupDestination, String> {
        let storage = BackupStorage::new(
            destination_type,
            &config,
            &secrets,
            SsrfPolicy {
                allowlist: self.webhook_ssrf_policy().allowlist,
                // Set up by a master admin, who runs the network it points into.
                ..SsrfPolicy::egress(false)
            },
            ProxyConfig::from_map(&std::env::vars().collect()),
        )?;
        Ok(BackupDestination {
            destination_type: destination_type.to_string(),
            config,
            secrets,
            storage,
        })
    }

    /// The destination's credentials, decrypted.
    pub(crate) fn backup_secrets(
        &self,
        settings: &BackupSettings,
    ) -> Result<Map<String, Value>, String> {
        let (secret, previous) = self.encryption_secrets();
        decrypt_json_secrets(settings.secrets.as_deref(), &secret, previous.as_deref())
    }

    /// Runs that say they are running and whose worker stopped saying it is alive - no
    /// heartbeat for three minutes - but `current`, the one this worker runs: failed, with what
    /// a restore had set up undone as far as it can be, and a scheduled backup a restart cut
    /// short run again ten minutes later, once (Node's `recoverStaleRuns`). What a backup had
    /// written is deleted hours later, once nobody writes it any more. One that was finished is
    /// no failure: it is kept, and its row says so. Returns how many failed, and how many were
    /// such finished backups.
    pub async fn recover_stale_backup_runs(
        &self,
        current: Option<Uuid>,
        is_backups_active: bool,
        now: DateTime<Utc>,
    ) -> Result<(u64, u64), sqlx::Error> {
        let env = self.backup_env();
        let runner = BackupRunner::new(self, &env);
        let mut finished = self.ask_again_about_backups(&runner, now).await?;
        let stale: Vec<StaleRun> = sqlx::query_as(
            r#"SELECT _id, kind, trigger, name, "startedAt", location, "destinationType",
                      "destinationFingerprint", "runnerState", steps
               FROM "BackupRun"
               WHERE status = 'running' AND "deletedAt" IS NULL AND _id IS DISTINCT FROM $1
                 AND COALESCE("heartbeatAt", "startedAt", '-infinity') < $2"#,
        )
        .bind(current)
        .bind(now - ChronoDuration::seconds(BACKUP_STALE_RUN_SECS))
        .fetch_all(self.pool())
        .await?;
        let mut recovered = 0;
        for run in stale {
            let state = run.runner_state.as_ref();
            let mut runner_state = state.cloned();
            let mut message = match run.kind.as_str() {
                "restore" => {
                    let read_from = run.destination_fingerprint.as_deref();
                    let undone = Box::pin(runner.recover_interrupted_restore(state, read_from));
                    undone.await.unwrap_or_else(clean_up_failed)
                }
                "drill" => {
                    let (cleaned, state) = Box::pin(runner.recover_interrupted_drill(state)).await;
                    runner_state = Some(json!(state));
                    cleaned.unwrap_or_else(clean_up_failed)
                }
                _ => {
                    let backup = StoppedBackup {
                        id: run.id,
                        name: run.name,
                        destination_fingerprint: run.destination_fingerprint,
                        destination_type: run.destination_type,
                        left_over: None,
                    };
                    match runner.settle_interrupted_backup(&backup, now).await? {
                        InterruptedBackup::Finished => {
                            finished += 1;
                            continue;
                        }
                        InterruptedBackup::Stopped(message) => message,
                        InterruptedBackup::Unknown(message, left_over) => {
                            let mut marked = fields(json!(state));
                            marked.extend(unknown_outcome(left_over));
                            runner_state = Some(Value::Object(marked));
                            message
                        }
                    }
                }
            };
            if run.kind == "backup" {
                let retry = self
                    .retry_interrupted_backup(&run.trigger, state, is_backups_active, now)
                    .await?;
                message = format!("{message} {retry}");
            }
            let failed = sqlx::query(
                r#"UPDATE "BackupRun"
                   SET status = 'failed', "finishedAt" = $2, error = $3, steps = $4,
                       "runnerState" = $5, "updatedAt" = NOW()
                   WHERE _id = $1 AND status = 'running'"#,
            )
            .bind(run.id)
            .bind(now)
            .bind(&message)
            .bind(run.steps.map(stopped_steps))
            .bind(runner_state)
            .execute(self.pool())
            .await?;
            if failed.rows_affected() > 0 {
                let failure = BackupFailure {
                    kind: &run.kind,
                    trigger: &run.trigger,
                    error: &message,
                    location: run.location.as_deref(),
                    started_at: run.started_at,
                };
                self.notify_backup_failure(failure, &env).await;
                recovered += 1;
            }
        }
        if finished > 0 {
            // As after any backup that succeeded: the next failure is told at once.
            self.clear_backup_failure().await?;
        }
        Ok((recovered, finished))
    }

    /// Asks again about the backups whose worker stopped and that may have been finished since,
    /// or may be written still. They are failed already, and the master admins were told.
    /// Returns how many were finished after all.
    async fn ask_again_about_backups(
        &self,
        runner: &BackupRunner<'_>,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        let asked: Vec<StoppedBackup> = sqlx::query_as(
            r#"SELECT _id, name, "destinationFingerprint", "destinationType",
                      "runnerState" -> $2 AS "leftOver" FROM "BackupRun"
               WHERE status = 'failed' AND "deletedAt" IS NULL AND ("runnerState" -> $1) = 'true'"#,
        )
        .bind(UNKNOWN_OUTCOME_STATE_KEY)
        .bind(LEFT_OVER_STATE_KEY)
        .fetch_all(self.pool())
        .await?;
        let mut finished = 0;
        for run in asked {
            let look_again_at = run.left_over.as_ref().map(|left| left.look_again_at);
            if look_again_at.is_some_and(|at| at > now) {
                continue;
            }
            let (message, state) = match runner.settle_interrupted_backup(&run, now).await? {
                InterruptedBackup::Finished => {
                    finished += 1;
                    continue;
                }
                InterruptedBackup::Stopped(message) => (message, Map::new()),
                // The destination does not answer: the next tick asks.
                InterruptedBackup::Unknown(_, None) => continue,
                InterruptedBackup::Unknown(message, left_over) => {
                    (message, unknown_outcome(left_over))
                }
            };
            sqlx::query(
                r#"UPDATE "BackupRun"
                   SET error = $2, "runnerState" = "runnerState" - $3 - $4 || $5,
                       "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(run.id)
            .bind(message)
            .bind(UNKNOWN_OUTCOME_STATE_KEY)
            .bind(LEFT_OVER_STATE_KEY)
            .bind(Value::Object(state))
            .execute(self.pool())
            .await?;
        }
        Ok(finished)
    }

    /// A scheduled backup a restart cut short runs again, once, about ten minutes later (Node's
    /// `retryInterruptedBackup`, #12911): a retry cut short again, one while backups are off or
    /// the license does not include them, or one the schedule comes before, waits for the
    /// schedule. Says when the next backup runs, for the run's error.
    async fn retry_interrupted_backup(
        &self,
        trigger: &str,
        runner_state: Option<&Value>,
        is_backups_active: bool,
        now: DateTime<Utc>,
    ) -> Result<String, sqlx::Error> {
        let is_retry = runner_state.is_some_and(|state| state[SCHEDULED_RETRY_STATE_KEY] == true);
        let retry_at = now + ChronoDuration::seconds(BACKUP_RETRY_DELAY_SECS);
        let settings = self.backup_settings().await?.filter(|settings| {
            trigger == "scheduled"
                && !is_retry
                && is_backups_active
                && settings.is_enabled
                && settings.next_backup_at.is_none_or(|next| next > retry_at)
        });
        let Some(settings) = settings else {
            return Ok("The next backup runs on the schedule.".to_string());
        };
        self.write_backup_settings(settings.id, json!({ "retryBackupAt": retry_at }))
            .await?;
        Ok(format!(
            "It runs again at {} UTC.",
            retry_at.format("%H:%M")
        ))
    }

    /// The scheduled backup, once it is due: queued, and the next one moved on (Node's
    /// `queueScheduledBackup`). It is due at the schedule's time, or at the retry of one a
    /// restart cut short; a run going on does not skip it - it waits behind it - and a backup
    /// already waiting to start stands for it. The schedule moves on in the statement that queues
    /// the run: until that is done, the backup is still due. Nothing happens while backups are
    /// off, or while the license does not include them. Returns the run it queued.
    pub async fn queue_scheduled_backup(
        &self,
        is_backups_active: bool,
        now: DateTime<Utc>,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        let Some(settings) = self.backup_settings().await? else {
            return Ok(None);
        };
        if !settings.is_enabled {
            // A retry waiting while backups are off is dropped: turning them on starts the
            // schedule from then.
            if settings.retry_backup_at.is_some() {
                self.write_backup_settings(settings.id, json!({ "retryBackupAt": null }))
                    .await?;
            }
            return Ok(None);
        }
        if !is_backups_active {
            return Ok(None);
        }
        let next = compute_next_backup_at(
            Some(&settings.frequency),
            Some(&settings.time_of_day),
            Some(settings.day_of_week),
            now,
        );
        let Some(due_at) = settings.next_backup_at else {
            self.write_backup_settings(settings.id, json!({ "nextBackupAt": next }))
                .await?;
            return Ok(None);
        };
        let is_schedule_due = due_at <= now;
        let is_retry_due = settings.retry_backup_at.is_some_and(|at| at <= now);
        if !is_schedule_due && !is_retry_due {
            return Ok(None);
        }
        // The schedule moves on, and a retry waiting is done with: this backup is it.
        let next = if is_schedule_due { next } else { due_at };
        let run_id = Uuid::new_v4();
        let queued = sqlx::query(
            r#"WITH moved AS (
                   UPDATE "BackupSetting" SET "nextBackupAt" = $5, "retryBackupAt" = NULL
                   WHERE _id = $4
               )
               INSERT INTO "BackupRun"
               (_id, version, kind, trigger, status, "includesPostgres", "includesClickhouse", "runnerState",
                   "createdByActorType")
               SELECT $1, 1, 'backup', 'scheduled', 'queued', true, $2, $3, 'System'
               WHERE NOT EXISTS (SELECT 1 FROM "BackupRun"
                                 WHERE kind = 'backup' AND status = 'queued' AND "deletedAt" IS NULL)"#,
        )
        .bind(run_id)
        .bind(settings.includes_clickhouse)
        // A retry runs once: cut short again, it waits for the schedule.
        .bind((!is_schedule_due).then(|| json!({ SCHEDULED_RETRY_STATE_KEY: true })))
        .bind(settings.id)
        .bind(next)
        .execute(self.pool())
        .await?;
        if queued.rows_affected() == 0 {
            let message = "Backups: the scheduled backup is due while another backup waits to start; that backup stands for it.";
            tracing::info!("{message}");
            return Ok(None);
        }
        Ok(Some(run_id))
    }

    /// The weekly restore drill, once it is due: queued, and the next one moved a week on in the
    /// same statement (Node's `queueScheduledDrill`). It waits while any run is queued or running,
    /// so it follows the backup made at the same time; nothing happens while drills or backups are
    /// off, or while the license does not include backups, and the next drill's time is forgotten
    /// then. A week with no backup at the destination to restore is skipped. Returns the run it
    /// queued.
    pub async fn queue_scheduled_drill(
        &self,
        is_backups_active: bool,
        now: DateTime<Utc>,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        let Some(settings) = self.backup_settings().await? else {
            return Ok(None);
        };
        if !settings.is_drill_enabled || !settings.is_enabled || !is_backups_active {
            if settings.next_drill_at.is_some() {
                self.write_backup_settings(settings.id, json!({ "nextDrillAt": null }))
                    .await?;
            }
            return Ok(None);
        }
        let next =
            compute_next_drill_at(Some(&settings.time_of_day), Some(settings.day_of_week), now);
        let is_due = settings.next_drill_at.is_some_and(|due_at| due_at <= now);
        if settings.next_drill_at.is_some() && !is_due {
            return Ok(None);
        }
        if is_due && self.is_backup_run_active().await? {
            return Ok(None);
        }
        let backup = match is_due {
            true => self.backup_to_drill_now(&settings).await?,
            false => None,
        };
        let Some(backup) = backup else {
            self.write_backup_settings(settings.id, json!({ "nextDrillAt": next }))
                .await?;
            return Ok(None);
        };
        let run_id = Uuid::new_v4();
        sqlx::query(
            r#"WITH moved AS (UPDATE "BackupSetting" SET "nextDrillAt" = $4 WHERE _id = $3)
               INSERT INTO "BackupRun"
               (_id, version, kind, trigger, status, "includesPostgres", "includesClickhouse",
                   "createdByActorType")
               VALUES ($1, 1, 'drill', 'scheduled', 'queued', true, $2, 'System')"#,
        )
        .bind(run_id)
        .bind(backup.includes_clickhouse)
        .bind(settings.id)
        .bind(next)
        .execute(self.pool())
        .await?;
        Ok(Some(run_id))
    }

    /// The backup that the drill which is due restores. `None`, and the log says why, when there
    /// is none, or when the settings do not lead to the destination. A database that does not
    /// answer is an error: the drill is still due then.
    async fn backup_to_drill_now(
        &self,
        settings: &BackupSettings,
    ) -> Result<Option<BackupRow>, sqlx::Error> {
        let config = settings.config.clone().unwrap_or_default();
        let destination = self.backup_secrets(settings).and_then(|secrets| {
            self.backup_destination(&settings.destination_type, config, secrets)
        });
        let destination = match destination {
            Ok(destination) => destination,
            Err(err) => {
                tracing::warn!("Backups: the weekly restore drill is due, and the destination cannot be reached: {err} The next drill is in a week.");
                return Ok(None);
            }
        };
        let env = self.backup_env();
        let runner = BackupRunner::new(self, &env);
        let backup = runner.backup_to_drill(&destination).await?;
        if backup.is_none() {
            let message = "Backups: the weekly restore drill is due, and there is no backup at the destination to restore yet; the next drill is in a week.";
            tracing::info!("{message}");
        }
        Ok(backup)
    }

    /// Whether any run is queued or running.
    pub async fn is_backup_run_active(&self) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "BackupRun"
                              WHERE status IN ('queued', 'running') AND "deletedAt" IS NULL)"#,
        )
        .fetch_one(self.pool())
        .await
    }

    /// The oldest queued run, unless one is running, marked running (Node's `claimNextRun` and
    /// the run's start). Queued runs a master admin cancelled are cancelled first, and queued
    /// backups and restore drills the license no longer allows are failed, saying so; how many
    /// were refused is the second answer. A restore never needs the license.
    pub async fn claim_next_backup_run(
        &self,
        is_backups_active: bool,
        now: DateTime<Utc>,
    ) -> Result<(Option<ClaimedBackupRun>, u64), sqlx::Error> {
        let is_running: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "BackupRun"
                              WHERE status = 'running' AND "deletedAt" IS NULL)"#,
        )
        .fetch_one(self.pool())
        .await?;
        if is_running {
            return Ok((None, 0));
        }
        let refused = sqlx::query(
            r#"UPDATE "BackupRun"
               SET status = CASE WHEN "cancelRequestedAt" IS NULL THEN 'failed' ELSE 'cancelled' END,
                   error = CASE WHEN "cancelRequestedAt" IS NULL THEN $2 ELSE $3 END,
                   "finishedAt" = $1, "updatedAt" = NOW()
               WHERE status = 'queued' AND "deletedAt" IS NULL
                 AND ("cancelRequestedAt" IS NOT NULL OR (NOT $4 AND kind <> 'restore'))"#,
        )
        .bind(now)
        .bind(BACKUP_LICENSE_REQUIRED_MESSAGE)
        .bind(BACKUP_CANCELLED_BEFORE_START_MESSAGE)
        .bind(is_backups_active)
        .execute(self.pool())
        .await?;
        type Claimed = (
            Uuid,
            String,
            String,
            bool,
            bool,
            Option<Uuid>,
            Option<Uuid>,
            Option<Value>,
        );
        let claimed: Option<Claimed> = sqlx::query_as(
            r#"UPDATE "BackupRun"
               SET status = 'running', "startedAt" = $1, "heartbeatAt" = $1, "updatedAt" = NOW()
               WHERE status = 'queued' AND _id = (
                   SELECT _id FROM "BackupRun"
                   WHERE status = 'queued' AND "deletedAt" IS NULL
                   ORDER BY "createdAt" ASC, _id ASC
                   LIMIT 1
               )
               RETURNING _id, kind, trigger, "includesPostgres", "includesClickhouse",
                         "createdByUserId", "restoredBackupRunId", "runnerState""#,
        )
        .bind(now)
        .fetch_optional(self.pool())
        .await?;
        let claimed = claimed.map(|run| ClaimedBackupRun {
            identity: RunIdentity {
                id: run.0,
                kind: run.1,
                trigger: run.2,
                includes_postgres: run.3,
                includes_clickhouse: run.4,
                created_by_user_id: run.5,
                restored_backup_run_id: run.6,
                started_at: now,
            },
            runner_state: run.7,
        });
        Ok((claimed, refused.rows_affected()))
    }

    /// Says the worker running `run_id` is alive (`heartbeatAt`), and answers whether a master
    /// admin asked to cancel it (Node's `BackupRunRecorder` heartbeat and `isCancelRequested`).
    pub async fn keep_backup_run_alive(&self, run_id: Uuid) -> Result<bool, sqlx::Error> {
        let cancel_requested: Option<bool> = sqlx::query_scalar(
            r#"UPDATE "BackupRun" SET "heartbeatAt" = NOW()
               WHERE _id = $1 AND status = 'running'
               RETURNING "cancelRequestedAt" IS NOT NULL"#,
        )
        .bind(run_id)
        .fetch_optional(self.pool())
        .await?;
        Ok(cancel_requested.unwrap_or(false))
    }

    /// Makes the backup, restore or restore drill a claimed run stands for, and records how it
    /// ended. Asks ClickHouse how it is doing, and writes a step's progress, every `pace` when
    /// that is sooner than usual. Fails only when its row cannot be written.
    pub async fn execute_backup_run(
        &self,
        claimed: ClaimedBackupRun,
        env: &EnvSource,
        pace: Duration,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(), sqlx::Error> {
        // Removing a large file takes its time.
        let cleaned = spawn_blocking(|| remove_left_over_dumps(&std::env::temp_dir()));
        let _ = cleaned.await;
        let runner = BackupRunner::new(self, env).with_pace(pace);
        let ClaimedBackupRun {
            identity,
            runner_state,
        } = claimed;
        match identity.kind.as_str() {
            "restore" => Box::pin(runner.restore(identity, runner_state.as_ref(), cancel)).await,
            "drill" => Box::pin(runner.drill(identity, cancel)).await,
            _ => match Box::pin(runner.back_up(identity, cancel)).await? {
                // The next failure is told at once.
                Ok(()) => self.clear_backup_failure().await,
                Err(_) => Ok(()),
            },
        }
    }

    /// Emails each master admin that a backup, a restore or a drill failed (Node's
    /// `BackupNotifications.notifyFailure`). Backups that keep failing are told of every twelve
    /// hours at most; a restore and a drill each time.
    pub async fn notify_backup_failure(&self, failure: BackupFailure<'_>, env: &EnvSource) {
        let now = Utc::now();
        let settings = self.backup_settings().await.ok().flatten();
        let told_lately = settings
            .as_ref()
            .and_then(|settings| settings.last_failure_notified_at)
            .filter(|_| failure.kind == "backup")
            .is_some_and(|at| {
                now - at < ChronoDuration::hours(BACKUP_FAILURE_NOTIFICATION_INTERVAL_HOURS)
            });
        if told_lately {
            tracing::debug!("Backups: a backup failed again; the master admins were told less than 12 hours ago.");
            return;
        }
        let mailer = self.mailer();
        let notification = HealthNotification {
            event_type: "BackupFailed",
            template: "BackupFailed.hbs",
            health_route: "/settings/backups",
            button_text: "Open Backups",
            is_enabled: true,
            check: None,
            told_elsewhere_by: None,
        };
        let product_name = self.product_name().await;
        let (_, told, _) = HealthNotifier::new(self.pool(), mailer.as_deref(), env)
            .tell_master_admins(&notification, &failure.email(&product_name))
            .await;
        if let Some(settings) = settings.filter(|_| told > 0 && failure.kind == "backup") {
            let at = json!({ "lastFailureNotifiedAt": now });
            if let Err(err) = self.write_backup_settings(settings.id, at).await {
                tracing::warn!("Backups: could not note that the master admins were told of the failure: {err}");
            }
        }
    }

    async fn clear_backup_failure(&self) -> Result<(), sqlx::Error> {
        match self.backup_settings().await? {
            Some(settings) if settings.last_failure_notified_at.is_some() => {
                let never = json!({ "lastFailureNotifiedAt": null });
                self.write_backup_settings(settings.id, never).await
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_failure_says_what_failed_and_what_to_do() {
        let failure = |kind, trigger| BackupFailure {
            kind,
            trigger,
            error: "The bucket b does not exist (HTTP 404, NoSuchBucket).",
            location: Some("s3://b/oneuptime/backups/20261217T020000Z-0a1b2c3d/"),
            started_at: DateTime::from_timestamp(1_797_472_800, 0),
        };
        for (kind, trigger, subject, badge, what) in [
            (
                "backup",
                "scheduled",
                "A backup of your Acme instance failed",
                "Backup failed",
                "The scheduled backup",
            ),
            (
                "backup",
                "manual",
                "A backup of your Acme instance failed",
                "Backup failed",
                "A backup started from the Admin Dashboard",
            ),
            (
                "backup",
                "before-restore",
                "A backup of your Acme instance failed",
                "Backup failed",
                "The backup taken before a restore",
            ),
            (
                "backup",
                "before-upgrade",
                "A backup of your Acme instance failed",
                "Backup failed",
                "The backup taken before an upgrade, so the upgrade's migrations did not run",
            ),
            (
                "restore",
                "manual",
                "A restore of your Acme instance failed",
                "Restore failed",
                "A restore started from the Admin Dashboard",
            ),
            (
                "drill",
                "scheduled",
                "A restore drill of your Acme backups failed",
                "Restore drill failed",
                "The weekly restore drill: the newest backup, restored into a scratch database",
            ),
        ] {
            let email = failure(kind, trigger).email("Acme");
            assert_eq!(email.subject, subject);
            assert_eq!(email.badge_text, badge);
            assert!(email.is_critical);
            let details: Vec<(&str, &str)> = email
                .details
                .iter()
                .map(|(title, text)| (title.as_str(), text.as_str()))
                .collect();
            assert_eq!(
                details,
                vec![
                    ("What: ", what),
                    ("Started: ", "Dec 17, 2026, 02:00 UTC"),
                    (
                        "Where: ",
                        "s3://b/oneuptime/backups/20261217T020000Z-0a1b2c3d/"
                    ),
                    (
                        "Why: ",
                        "The bucket b does not exist (HTTP 404, NoSuchBucket)."
                    ),
                ]
            );
            assert!(email
                .remediation
                .starts_with("Open Backups in the Admin Dashboard to see the step it stopped on"));
        }
    }
}
