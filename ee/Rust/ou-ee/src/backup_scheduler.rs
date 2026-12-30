//! What runs backups (Node's `ee/Server/Backup/BackupScheduler.ts`, #14512): a tick every
//! minute (`Backup:RunBackups`) that, while it holds the instance's one backup lock,
//!
//!   1. fails the runs whose worker stopped (no heartbeat for three minutes), but for a backup
//!      that was finished by then, and runs a scheduled backup a restart cut short again ten
//!      minutes later, once;
//!   2. queues the scheduled backup once it is due (and moves the next one on), behind a run
//!      that is going on, which it then follows;
//!   3. queues the weekly restore drill once it is due and nothing else is queued or running;
//!   4. starts the oldest queued run - a backup, a restore or a drill - and keeps the lock
//!      until it is done.
//!
//! One run at a time, on the whole instance: the lock is in Valkey (`mutex:backups-runner`),
//! held and refreshed by the worker running it, and the heartbeat in PostgreSQL says whether
//! that worker is still alive. A run goes on in the worker after the tick's job has returned,
//! so a backup of any length never meets the job's time limit.
//!
//! New backups need a license that includes backups, and so do restore drills; a restore
//! never does.

use crate::backup_store::ClaimedBackupRun;
use crate::pg_governance::PgGovernanceStore;
use chrono::{DateTime, Utc};
use ou_cache::redis_semaphore::{HeldLock, LockRequest, Semaphore};
use ou_config::EnvSource;
use parking_lot::Mutex;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// The backup lock's namespace and key: `mutex:backups-runner`, Node's.
pub const BACKUP_LOCK_NAMESPACE: &str = "backups";
/// The backup lock's key.
pub const BACKUP_LOCK_KEY: &str = "runner";
/// How long the lock lasts each time it is taken or refreshed.
pub const BACKUP_LOCK_TIMEOUT: Duration = Duration::from_secs(60);
/// How often the worker running a run refreshes the lock.
pub const BACKUP_LOCK_REFRESH_INTERVAL: Duration = Duration::from_secs(20);
/// How often a run says its worker is alive (`heartbeatAt`), and asks whether a master admin
/// cancelled it (Node's `HEARTBEAT_INTERVAL_IN_MS`).
pub const BACKUP_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// What one tick did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackupTick {
    /// Why it did nothing, when it did nothing: a run is going on in this worker, or another
    /// worker holds the backup lock.
    pub skipped: Option<&'static str>,
    /// Runs whose worker stopped, failed.
    pub recovered: u64,
    /// Backups that said they were running, and were finished.
    pub finished: u64,
    /// The scheduled backup it queued.
    pub queued_backup: Option<Uuid>,
    /// The restore drill it queued.
    pub queued_drill: Option<Uuid>,
    /// Queued runs it refused before they started: cancelled, or a backup or a drill the
    /// license does not allow.
    pub refused: u64,
    /// The run it started.
    pub started: Option<Uuid>,
}

impl BackupTick {
    /// How many things it did, for the job's record count.
    pub fn count(&self) -> u64 {
        self.recovered
            + self.finished
            + u64::from(self.queued_backup.is_some())
            + u64::from(self.queued_drill.is_some())
            + self.refused
            + u64::from(self.started.is_some())
    }

    /// What it did, in a sentence for the job's run.
    pub fn summary(&self) -> String {
        if let Some(why) = self.skipped {
            return format!("nothing to do: {why}");
        }
        let mut parts = Vec::new();
        if self.recovered > 0 {
            parts.push(format!(
                "failed {} run(s) whose worker stopped",
                self.recovered
            ));
        }
        if self.finished > 0 {
            parts.push(format!(
                "kept {} finished backup(s) that said they were running",
                self.finished
            ));
        }
        if self.queued_backup.is_some() {
            parts.push("queued the scheduled backup".to_string());
        }
        if self.queued_drill.is_some() {
            parts.push("queued the weekly restore drill".to_string());
        }
        if self.refused > 0 {
            parts.push(format!(
                "refused {} queued run(s) before they started",
                self.refused
            ));
        }
        if let Some(run) = self.started {
            parts.push(format!("started run {run}, which goes on in this worker"));
        }
        if parts.is_empty() {
            "nothing was due".to_string()
        } else {
            parts.join("; ")
        }
    }
}

struct CurrentRun {
    run_id: Uuid,
    done: JoinHandle<()>,
}

/// The scheduler of a worker process: the job's ticks share it, so a run this worker is
/// running is never started twice.
pub struct BackupScheduler {
    store: Arc<PgGovernanceStore>,
    semaphore: Arc<Semaphore>,
    current: Mutex<Option<CurrentRun>>,
    heartbeat_interval: Duration,
}

impl fmt::Debug for BackupScheduler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BackupScheduler")
            .field("current_run_id", &self.current_run_id())
            .finish_non_exhaustive()
    }
}

impl BackupScheduler {
    /// The scheduler of the runs in `store`, taking the backup lock from `semaphore`.
    pub fn new(store: Arc<PgGovernanceStore>, semaphore: Arc<Semaphore>) -> Self {
        Self {
            store,
            semaphore,
            current: Mutex::new(None),
            heartbeat_interval: BACKUP_HEARTBEAT_INTERVAL,
        }
    }

    /// The same scheduler, beating its heart every `interval` (tests).
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_heartbeat_interval(mut self, interval: Duration) -> Self {
        self.heartbeat_interval = interval;
        self
    }

    /// The run this worker is running, if any.
    pub fn current_run_id(&self) -> Option<Uuid> {
        self.current
            .lock()
            .as_ref()
            .filter(|run| !run.done.is_finished())
            .map(|run| run.run_id)
    }

    /// Waits for the run this worker is running, if any (tests, shutdown).
    #[cfg(any(test, feature = "testkit"))]
    pub async fn wait_for_current_run(&self) {
        let done = self.current.lock().take().map(|run| run.done);
        if let Some(done) = done {
            let _ = done.await;
        }
    }

    /// One tick. Returns once a run has started: the run goes on in this worker, holding the
    /// backup lock, however long it takes. Fails when the backup lock could not be asked for
    /// (Valkey not reached): no stale run was failed, nothing was queued or started.
    pub async fn tick(
        &self,
        env: &EnvSource,
        is_backups_active: bool,
        now: DateTime<Utc>,
    ) -> Result<BackupTick, String> {
        if self.current_run_id().is_some() {
            return Ok(BackupTick {
                skipped: Some("a run is going on in this worker"),
                ..BackupTick::default()
            });
        }
        let lock = match self
            .semaphore
            .lock(LockRequest {
                namespace: BACKUP_LOCK_NAMESPACE.to_string(),
                key: BACKUP_LOCK_KEY.to_string(),
                lock_timeout: Some(BACKUP_LOCK_TIMEOUT),
                acquire_attempts_limit: Some(1),
                refresh_interval: Some(BACKUP_LOCK_REFRESH_INTERVAL),
                ..LockRequest::default()
            })
            .await
        {
            Ok(lock) => lock,
            Err(err) if err.is_timeout() => {
                return Ok(BackupTick {
                    skipped: Some("another worker holds the backup lock and runs the tick"),
                    ..BackupTick::default()
                });
            }
            Err(err) => {
                return Err(format!(
                    "Backup:RunBackups could not take the backup lock: {err}. No stale run was failed and no backup was queued or started."
                ));
            }
        };

        let outcome = self.tick_locked(is_backups_active, now).await;
        match outcome {
            Ok((tick, Some(run))) => {
                self.start(run, lock, env.clone());
                Ok(tick)
            }
            Ok((tick, None)) => {
                let _ = self.semaphore.release(&lock).await;
                Ok(tick)
            }
            Err(err) => {
                let _ = self.semaphore.release(&lock).await;
                Err(format!("Backup:RunBackups: the tick failed: {err}"))
            }
        }
    }

    async fn tick_locked(
        &self,
        is_backups_active: bool,
        now: DateTime<Utc>,
    ) -> Result<(BackupTick, Option<ClaimedBackupRun>), sqlx::Error> {
        let (recovered, finished) = self
            .store
            .recover_stale_backup_runs(self.current_run_id(), is_backups_active, now)
            .await?;
        let mut tick = BackupTick {
            recovered,
            finished,
            ..BackupTick::default()
        };
        tick.queued_backup = self
            .store
            .queue_scheduled_backup(is_backups_active, now)
            .await?;
        tick.queued_drill = self
            .store
            .queue_scheduled_drill(is_backups_active, now)
            .await?;
        let (claimed, refused) = self
            .store
            .claim_next_backup_run(is_backups_active, now)
            .await?;
        tick.refused = refused;
        tick.started = claimed.as_ref().map(|run| run.identity.id);
        Ok((tick, claimed))
    }

    /// Runs `run` in this worker, holding `lock` until it is done: its heartbeat every few
    /// seconds, a master admin's cancel honoured within one.
    fn start(&self, run: ClaimedBackupRun, lock: HeldLock, env: EnvSource) {
        let store = Arc::clone(&self.store);
        let semaphore = Arc::clone(&self.semaphore);
        let interval = self.heartbeat_interval;
        let run_id = run.identity.id;
        let done = tokio::spawn(async move {
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let heartbeat_store = Arc::clone(&store);
            let heartbeat = tokio::spawn(async move {
                let mut ticker = tokio::time::interval(interval);
                ticker.tick().await;
                loop {
                    ticker.tick().await;
                    // A heartbeat that cannot be written is written with the next one.
                    if matches!(
                        heartbeat_store.keep_backup_run_alive(run_id).await,
                        Ok(true)
                    ) {
                        let _ = cancel_tx.send(true);
                    }
                }
            });
            let run = store.execute_backup_run(run, &env, interval, &cancel_rx);
            report_stopped_run(run_id, run.await);
            heartbeat.abort();
            let _ = semaphore.release(&lock).await;
        });
        *self.current.lock() = Some(CurrentRun { run_id, done });
    }
}

/// Says why a run stopped before its row could record how it ended: its row could not be
/// written. The next tick fails it once its heartbeat is three minutes old.
fn report_stopped_run(run_id: Uuid, outcome: Result<(), sqlx::Error>) {
    if let Err(err) = outcome {
        tracing::error!("Backups: run {run_id} stopped: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_whose_row_cannot_be_written_is_reported_and_left_to_the_next_tick() {
        report_stopped_run(Uuid::nil(), Err(sqlx::Error::RowNotFound));
        report_stopped_run(Uuid::nil(), Ok(()));
    }
}
