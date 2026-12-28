//! Distributed cron lease management (`ou_cron_leases`), cooperative job deadlines,
//! partial-error reporting (`CronRunReport`), rollout-deduplicated `runOnStartup`,
//! rolling-upgrade `UnknownWorkerJob` handling, and boot/migration gating.

use crate::cron::{run_handler, HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::queue_backends::{QUICK_ANSWER_LIMIT, RENEWED_AGAIN_AFTER};
use crate::queues::QueueName;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use ou_jobs::PgJobQueue;
use ou_model_hooks::cron::CronExpression;
use ou_runtime::app_metrics::cron as cron_metrics;
use ou_runtime::job_failures::{heard, Failures};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::{watch, Notify};

/// Default distributed cron lease duration (60 seconds).
pub const CRON_LOCK_LEASE_MS: u64 = 60_000;

/// Default cron lease renewal interval (15 seconds — 3 attempts inside one lease).
pub const CRON_LOCK_KEEP_EVERY_MS: u64 = 15_000;

/// Grace window past a job's deadline for cooperative loops to finish in-flight work (30 seconds).
pub const JOB_DEADLINE_GRACE_MS: u64 = 30_000;

/// Minimum `runOnStartup` rollout deduplication window (15 minutes).
pub const STARTUP_RUN_MIN_WINDOW_MS: u64 = 15 * 60 * 1000;

/// Maximum `runOnStartup` rollout deduplication window (24 hours).
pub const STARTUP_RUN_MAX_WINDOW_MS: u64 = 24 * 60 * 60 * 1000;

/// Maximum time an unknown one-off data job is delayed for another replica during rollout (30 minutes).
pub const UNKNOWN_JOB_HAND_BACK_FOR_MS: u64 = 30 * 60 * 1000;

/// Initial delay when handing back an unknown one-off data job (5 seconds).
pub const UNKNOWN_JOB_FIRST_DELAY_MS: u64 = 5 * 1000;

/// Maximum per-hop delay when handing back an unknown one-off data job (60 seconds).
pub const UNKNOWN_JOB_MAX_DELAY_MS: u64 = 60 * 1000;

/// How often, at most, a process warns that it handed one job back
/// (`UnknownQueueJob.WARN_EVERY_MS`, 15 minutes): a job a worker of another
/// release is to run comes back every few seconds to a minute until one
/// takes it, and each time would say the same.
pub const UNKNOWN_JOB_WARN_EVERY_MS: i64 = 15 * 60 * 1000;

/// How many jobs' warnings a process remembers (`UnknownQueueJob.MAX_WARNED_KEYS`):
/// past that, the job first warned of is forgotten.
const UNKNOWN_JOB_MAX_WARNED_KEYS: usize = 5_000;

/// Schedule claim TTL across rolling upgrades (10 minutes).
pub const SCHEDULE_CLAIM_TTL_MS: u64 = 10 * 60 * 1000;

/// Schedule claim refresh interval (60 seconds).
pub const SCHEDULE_CLAIM_REFRESH_MS: u64 = 60 * 1000;

/// Deterministic 64-bit Postgres session advisory lock ID serializing `StartupMigrations`.
pub const STARTUP_MIGRATION_ADVISORY_LOCK_ID: i64 = 8_029_466_109_966_647_298;

/// Maximum length of a single error description kept in a `CronRunReport` summary.
const REPORT_MESSAGE_MAX_LEN: usize = 500;

// ============================================================================
// Cooperative JobDeadline
// ============================================================================

/// Reason a [`JobDeadline`] ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeadlineReason {
    /// Wall-clock timeout limit elapsed.
    Timeout(String),
    /// Distributed cron lease could not be renewed (lost lease mid-run).
    LeaseLost(String),
    /// Graceful process shutdown interrupted the run.
    Shutdown(String),
}

impl fmt::Display for DeadlineReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout(msg) | Self::LeaseLost(msg) | Self::Shutdown(msg) => f.write_str(msg),
        }
    }
}

struct JobDeadlineInner {
    ends_at: Option<DateTime<Utc>>,
    reason: Mutex<Option<DeadlineReason>>,
    notify: Notify,
    children: Mutex<Vec<Weak<JobDeadlineInner>>>,
}

impl JobDeadlineInner {
    fn end(&self, reason: DeadlineReason) {
        let children: Vec<Arc<JobDeadlineInner>> = {
            let mut guard = self.reason.lock();
            if guard.is_some() {
                return;
            }
            *guard = Some(reason.clone());
            std::mem::take(&mut *self.children.lock())
                .into_iter()
                .filter_map(|child| child.upgrade())
                .collect()
        };
        self.notify.notify_waiters();
        for child in children {
            child.end(reason.clone());
        }
    }
}

/// Cooperative deadline passed to scheduled and queue job handlers (`JobDeadline.ts` parity).
///
/// Handlers check `deadline.has_passed()` between pages/records and exit cleanly so
/// partial progress is preserved and the next tick continues the backlog.
#[derive(Clone)]
pub struct JobDeadline {
    inner: Arc<JobDeadlineInner>,
}

impl fmt::Debug for JobDeadline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JobDeadline")
            .field("ends_at", &self.inner.ends_at)
            .field("has_passed", &self.has_passed())
            .finish()
    }
}

impl JobDeadline {
    /// Creates a deadline that expires at `ends_at` (or never automatically when `None`).
    pub fn new(ends_at: Option<DateTime<Utc>>) -> Self {
        Self {
            inner: Arc::new(JobDeadlineInner {
                ends_at,
                reason: Mutex::new(None),
                notify: Notify::new(),
                children: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Creates a deadline with `ends_at = Utc::now() + timeout`.
    pub fn with_timeout(timeout: Duration) -> Self {
        let millis = i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX);
        Self::new(Some(Utc::now() + ChronoDuration::milliseconds(millis)))
    }

    /// Creates a deadline with no time limit (for out-of-band / manual runs).
    pub fn none() -> Self {
        Self::new(None)
    }

    /// Creates a child deadline that ends automatically when `parent` ends, and can
    /// also be ended independently (e.g. when a cron run loses its distributed lease).
    pub fn child(parent: &Self, ends_at: Option<DateTime<Utc>>) -> Self {
        let child = Self::new(ends_at.or(parent.inner.ends_at));
        child.end_with(parent);
        child
    }

    /// Ends this deadline as soon as `other` ends, unless something ended it before.
    pub(crate) fn end_with(&self, other: &Self) {
        let ended = {
            let guard = other.inner.reason.lock();
            if guard.is_none() {
                let mut children = other.inner.children.lock();
                children.retain(|weak| weak.strong_count() > 0);
                children.push(Arc::downgrade(&self.inner));
            }
            guard.clone()
        };
        if let Some(reason) = ended {
            self.end(reason);
        }
    }

    /// Timestamp when the job's time limit expires, if bounded.
    pub fn ends_at(&self) -> Option<DateTime<Utc>> {
        self.inner.ends_at
    }

    /// Returns `true` once the deadline has been ended (timeout, lost lease, or shutdown).
    pub fn has_passed(&self) -> bool {
        self.inner.reason.lock().is_some()
    }

    #[cfg(test)]
    pub(crate) fn tracked_children_len(&self) -> usize {
        self.inner.children.lock().len()
    }

    /// Returns why the deadline ended, or `None` if still active.
    pub fn reason(&self) -> Option<DeadlineReason> {
        self.inner.reason.lock().clone()
    }

    /// Returns remaining milliseconds until `ends_at` relative to `now`, or `None` if unbounded.
    pub fn remaining_ms(&self, now: DateTime<Utc>) -> Option<u64> {
        let ends = self.inner.ends_at?;
        let diff = ends.signed_duration_since(now).num_milliseconds().max(0);
        u64::try_from(diff).ok()
    }

    /// Ends the deadline now with `reason`. The first reason always stands.
    pub fn end(&self, reason: DeadlineReason) {
        self.inner.end(reason);
    }

    /// Returns `Err(reason)` if the deadline has passed, else `Ok(())`.
    pub fn check(&self) -> Result<(), DeadlineReason> {
        if let Some(reason) = self.reason() {
            return Err(reason);
        }
        Ok(())
    }

    /// Resolves immediately if already ended, or waits until `end()` is called.
    pub async fn cancelled(&self) {
        let notified = self.inner.notify.notified();
        if self.has_passed() {
            return;
        }
        notified.await;
    }
}

// ============================================================================
// CronRunReport (aggregates per-page / per-record failures, surfaced after unlock)
// ============================================================================

#[derive(Debug, Clone)]
struct PartialCount {
    what: String,
    failed: u64,
    /// How many were done; `None` when the run told of the failures alone.
    done: Option<u64>,
    first_error: Option<String>,
}

impl PartialCount {
    /// "2 of 5 monitors failed, the first: <error>", or "2 of the monitors failed, ..." where the
    /// run did not count those that were done.
    fn describe(&self) -> String {
        let of = match self.done {
            Some(done) => self.failed.saturating_add(done).to_string(),
            None => "the".to_string(),
        };
        let failed = format!("{} of {of} {} failed", self.failed, self.what);
        match &self.first_error {
            Some(error) => format!("{failed}, the first: {}", describe_error_line(error)),
            None => failed,
        }
    }
}

/// The parts of a run that failed outright: how many, and the first one's error.
#[derive(Debug)]
struct DirectFailures {
    count: u64,
    first_error: String,
}

impl DirectFailures {
    /// "<first>", or "<n> parts of the run failed, the first: <first>".
    fn describe(&self) -> String {
        let first = describe_error_line(&self.first_error);
        if self.count == 1 {
            first
        } else {
            format!("{} parts of the run failed, the first: {first}", self.count)
        }
    }
}

#[derive(Debug, Default)]
struct CronRunReportInner {
    /// `None` until a part fails: a count of failures always has a first error.
    failures: Option<DirectFailures>,
    partials: Vec<PartialCount>,
    /// What the run did, once its executor said so ([`CronRunReport::done`]).
    done: Option<crate::catalog::JobExecutionResult>,
}

/// Aggregated error produced when a [`CronRunReport`] recorded one or more failures.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("{message}")]
pub struct CronReportError {
    /// Human-readable summary of all direct and partial failures.
    pub message: String,
}

fn describe_error_line(raw: &str) -> String {
    let first_line = raw.lines().next().unwrap_or("").trim();
    if first_line.is_empty() {
        return "an error with no message".to_string();
    }
    if first_line.chars().count() > REPORT_MESSAGE_MAX_LEN {
        let truncated: String = first_line.chars().take(REPORT_MESSAGE_MAX_LEN).collect();
        format!("{truncated}...")
    } else {
        first_line.to_string()
    }
}

/// Collects non-fatal step and per-page/per-record errors during a scheduled job run
/// (`CronRunReport.ts` parity).
///
/// The runner inspects `report.into_failure()` **after** releasing the distributed cron
/// lease so partial failures are never silently swallowed and never delay lock release.
///
/// Failures are told as messages, not error values, so a run whose only failure
/// is one `failed` call ends with that message described as Node describes a
/// non-`Error` value (its first line, at most 500 characters). Node ends such a
/// run with the very `Error` it was told, stack and all; a Rust error has no
/// stack to keep, and its first line is the message the run record shows.
#[derive(Clone, Default)]
pub struct CronRunReport {
    inner: Arc<Mutex<CronRunReportInner>>,
}

impl fmt::Debug for CronRunReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let guard = self.inner.lock();
        f.debug_struct("CronRunReport")
            .field("failures", &guard.failures.as_ref().map_or(0, |f| f.count))
            .field("partial_kinds", &guard.partials.len())
            .finish()
    }
}

impl CronRunReport {
    /// Creates an empty [`CronRunReport`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a step-level failure while allowing the run to continue with later steps.
    pub fn failed(&self, error: impl Into<String>) {
        let mut guard = self.inner.lock();
        match guard.failures.as_mut() {
            Some(failures) => failures.count += 1,
            None => {
                guard.failures = Some(DirectFailures {
                    count: 1,
                    first_error: error.into(),
                });
            }
        }
    }

    /// Records per-page/per-batch item outcomes under `what` (e.g. `"projects"`, `"monitors"`).
    /// Repeated calls for the same `what` accumulate counts and keep the first error seen.
    pub fn partial(&self, what: impl Into<String>, failed: u64, done: u64, error: Option<String>) {
        let what_str = what.into();
        let mut guard = self.inner.lock();
        if let Some(existing) = guard.partials.iter_mut().find(|p| p.what == what_str) {
            if failed > 0 && existing.first_error.is_none() {
                existing.first_error = error;
            }
            existing.failed = existing.failed.saturating_add(failed);
            existing.done = Some(existing.done.unwrap_or(0).saturating_add(done));
        } else {
            guard.partials.push(PartialCount {
                what: what_str,
                failed,
                done: Some(done),
                first_error: if failed > 0 { error } else { None },
            });
        }
    }

    /// Records what the run told of from where it failed ([`ou_runtime::job_failures`]), beside
    /// what its handler counted.
    fn told_of(&self, failures: Vec<Failures>) {
        let told = failures.into_iter().map(|failures| PartialCount {
            what: failures.what.to_string(),
            failed: failures.count,
            done: None,
            first_error: Some(failures.first_error),
        });
        self.inner.lock().partials.extend(told);
    }

    /// Keeps what the run did, as its executor says it: how many records,
    /// and its summary. The run's history records it with a success.
    pub fn done(&self, done: crate::catalog::JobExecutionResult) {
        self.inner.lock().done = Some(done);
    }

    /// What the run did, once its executor said so.
    pub fn what_was_done(&self) -> Option<crate::catalog::JobExecutionResult> {
        self.inner.lock().done.clone()
    }

    /// Returns `true` if any direct failure or non-zero partial failure was recorded.
    pub fn has_failed(&self) -> bool {
        let guard = self.inner.lock();
        guard.failures.is_some() || guard.partials.iter().any(|p| p.failed > 0)
    }

    /// Builds the final aggregated [`CronReportError`], or `None` if all work succeeded.
    pub fn into_failure(&self) -> Option<CronReportError> {
        let guard = self.inner.lock();
        let partial_lines: Vec<String> = guard
            .partials
            .iter()
            .filter(|p| p.failed > 0)
            .map(PartialCount::describe)
            .collect();

        // "<direct failures>; <each kind of item that failed>", as getFailure joins them.
        let mut parts: Vec<String> = guard
            .failures
            .iter()
            .map(DirectFailures::describe)
            .collect();
        parts.extend(partial_lines);
        if parts.is_empty() {
            return None;
        }
        Some(CronReportError {
            message: parts.join("; "),
        })
    }
}

// ============================================================================
// Distributed Non-Overlap Cron Lease Manager (ou_cron_leases)
// ============================================================================

/// Errors from a [`CronLeaseStore`].
#[derive(Debug, Error)]
pub enum CronLeaseError {
    /// Underlying database or transport error.
    #[error("cron lease store error: {0}")]
    Backend(String),
}

/// Distributed cron lease backend trait (`ou_cron_leases` in Postgres or in-memory for tests).
#[async_trait]
pub trait CronLeaseStore: Send + Sync + fmt::Debug {
    /// Attempts to acquire an exclusive lease for `job_name` owned by `owner_id`.
    /// Returns `Ok(true)` if acquired, `Ok(false)` if another owner holds an unexpired lease.
    async fn try_acquire(
        &self,
        job_name: &str,
        owner_id: &str,
        lease: Duration,
    ) -> Result<bool, CronLeaseError>;

    /// Renews an active lease held by `owner_id`.
    /// Returns `Ok(true)` if renewed, `Ok(false)` if the lease was lost or taken by another owner.
    async fn renew(
        &self,
        job_name: &str,
        owner_id: &str,
        lease: Duration,
    ) -> Result<bool, CronLeaseError>;

    /// Releases a lease only if still owned by `owner_id`.
    async fn release(&self, job_name: &str, owner_id: &str) -> Result<bool, CronLeaseError>;
}

/// PostgreSQL cron lease store backed by `ou_jobs::PgJobQueue` (`ou_cron_leases` table).
#[derive(Debug, Clone)]
pub struct PgCronLeaseStore {
    pool: PgPool,
    queue: PgJobQueue,
}

impl PgCronLeaseStore {
    /// Wraps an existing Postgres pool and `ou_jobs::PgJobQueue`.
    pub fn new(pool: PgPool) -> Self {
        let queue = PgJobQueue::new(pool.clone());
        Self { pool, queue }
    }
}

#[async_trait]
impl CronLeaseStore for PgCronLeaseStore {
    async fn try_acquire(
        &self,
        job_name: &str,
        owner_id: &str,
        lease: Duration,
    ) -> Result<bool, CronLeaseError> {
        self.queue
            .try_acquire_cron_lease(job_name, owner_id, lease)
            .await
            .map_err(|e| CronLeaseError::Backend(e.to_string()))
    }

    async fn renew(
        &self,
        job_name: &str,
        owner_id: &str,
        lease: Duration,
    ) -> Result<bool, CronLeaseError> {
        let lease_secs = lease.as_secs_f64().max(0.001);
        let res = sqlx::query(
            r#"UPDATE "ou_cron_leases"
               SET "lease_expires_at" = NOW() + make_interval(secs => $3),
                   "updated_at" = NOW()
               WHERE "job_name" = $1
                 AND "owner_id" = $2
                 AND "lease_expires_at" > NOW()"#,
        )
        .bind(job_name)
        .bind(owner_id)
        .bind(lease_secs)
        .execute(&self.pool)
        .await
        .map_err(|e| CronLeaseError::Backend(e.to_string()))?;
        Ok(res.rows_affected() == 1)
    }

    async fn release(&self, job_name: &str, owner_id: &str) -> Result<bool, CronLeaseError> {
        let res = sqlx::query(
            r#"DELETE FROM "ou_cron_leases"
               WHERE "job_name" = $1 AND "owner_id" = $2"#,
        )
        .bind(job_name)
        .bind(owner_id)
        .execute(&self.pool)
        .await
        .map_err(|e| CronLeaseError::Backend(e.to_string()))?;
        Ok(res.rows_affected() == 1)
    }
}

#[derive(Debug, Clone)]
struct InMemoryLeaseRow {
    owner_id: String,
    expires_at: Instant,
}

/// In-memory [`CronLeaseStore`] with full lease expiry, owner checks, and fault injection for tests.
#[derive(Debug, Default)]
pub struct InMemoryCronLeaseStore {
    leases: Mutex<HashMap<String, InMemoryLeaseRow>>,
    unavailable: AtomicBool,
    renewal_count: Mutex<HashMap<String, u64>>,
}

impl InMemoryCronLeaseStore {
    /// Creates an empty in-memory cron lease store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Simulates a lease store outage (acquire/renew/release return `Err`).
    pub fn set_unavailable(&self, unavailable: bool) {
        self.unavailable.store(unavailable, Ordering::SeqCst);
    }

    /// Forces `job_name`'s active lease to be stolen/removed (simulates lease loss mid-run).
    pub fn force_revoke(&self, job_name: &str) {
        self.leases.lock().remove(job_name);
    }

    /// Forces `job_name`'s active lease to be taken over by `new_owner`.
    pub fn force_steal(&self, job_name: &str, new_owner: impl Into<String>, ttl: Duration) {
        self.leases.lock().insert(
            job_name.to_string(),
            InMemoryLeaseRow {
                owner_id: new_owner.into(),
                expires_at: Instant::now() + ttl,
            },
        );
    }

    /// Returns the number of successful renewals observed for `job_name`.
    pub fn renewals_for(&self, job_name: &str) -> u64 {
        self.renewal_count
            .lock()
            .get(job_name)
            .copied()
            .unwrap_or(0)
    }

    /// Returns `true` if `job_name` currently has an unexpired lease.
    pub fn is_locked(&self, job_name: &str) -> bool {
        let guard = self.leases.lock();
        guard
            .get(job_name)
            .is_some_and(|row| Instant::now() < row.expires_at)
    }
}

#[async_trait]
impl CronLeaseStore for InMemoryCronLeaseStore {
    async fn try_acquire(
        &self,
        job_name: &str,
        owner_id: &str,
        lease: Duration,
    ) -> Result<bool, CronLeaseError> {
        if self.unavailable.load(Ordering::SeqCst) {
            return Err(CronLeaseError::Backend(
                "lease store unavailable".to_string(),
            ));
        }
        let mut guard = self.leases.lock();
        let now = Instant::now();
        if let Some(existing) = guard.get(job_name) {
            if now < existing.expires_at && existing.owner_id != owner_id {
                return Ok(false);
            }
        }
        guard.insert(
            job_name.to_string(),
            InMemoryLeaseRow {
                owner_id: owner_id.to_string(),
                expires_at: now + lease,
            },
        );
        Ok(true)
    }

    async fn renew(
        &self,
        job_name: &str,
        owner_id: &str,
        lease: Duration,
    ) -> Result<bool, CronLeaseError> {
        if self.unavailable.load(Ordering::SeqCst) {
            return Err(CronLeaseError::Backend(
                "lease store unavailable".to_string(),
            ));
        }
        let mut guard = self.leases.lock();
        let now = Instant::now();
        let Some(existing) = guard.get_mut(job_name) else {
            return Ok(false);
        };
        if existing.owner_id != owner_id || now >= existing.expires_at {
            return Ok(false);
        }
        existing.expires_at = now + lease;
        drop(guard);
        *self
            .renewal_count
            .lock()
            .entry(job_name.to_string())
            .or_insert(0) += 1;
        Ok(true)
    }

    async fn release(&self, job_name: &str, owner_id: &str) -> Result<bool, CronLeaseError> {
        if self.unavailable.load(Ordering::SeqCst) {
            return Err(CronLeaseError::Backend(
                "lease store unavailable".to_string(),
            ));
        }
        let mut guard = self.leases.lock();
        if guard
            .get(job_name)
            .is_some_and(|existing| existing.owner_id == owner_id)
        {
            guard.remove(job_name);
            return Ok(true);
        }
        Ok(false)
    }
}

/// Timing configuration for distributed cron leases (`CronLock.ts` defaults: 60s / 15s / 30s).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CronLockConfig {
    /// Lease duration on acquire and renewal (default 60s).
    pub lease_duration: Duration,
    /// Renewal period while the job is running (default 15s).
    pub renew_interval: Duration,
    /// Maximum time lease stays held after `deadline` passes (default 30s).
    pub grace_duration: Duration,
}

impl Default for CronLockConfig {
    fn default() -> Self {
        Self {
            lease_duration: Duration::from_millis(CRON_LOCK_LEASE_MS),
            renew_interval: Duration::from_millis(CRON_LOCK_KEEP_EVERY_MS),
            grace_duration: Duration::from_millis(JOB_DEADLINE_GRACE_MS),
        }
    }
}

/// A taken lease, shared by the run's [`CronLockGuard`] and the task that keeps it.
struct HeldCronLock {
    job_name: String,
    owner_id: String,
    lease_duration: Duration,
    store: Arc<dyn CronLeaseStore>,
    /// `true` once the lease is given back: the one record of it, which the
    /// keeping task watches.
    released: watch::Sender<bool>,
}

impl HeldCronLock {
    /// Gives the lease back once, whoever asks first: the run, or the grace
    /// after its deadline. Never fails: a lease that cannot be given back
    /// lapses within a lease.
    async fn give_back(&self) {
        if self.released.send_replace(true) {
            return;
        }
        let releasing = self.store.release(&self.job_name, &self.owner_id);
        if let Err(err) = soon_answered(releasing).await {
            tracing::error!(
                "{}: could not give back the run's lock ({err}); it lapses within a lease.",
                self.job_name
            );
        }
    }

    async fn renew(&self) -> Result<bool, CronLeaseError> {
        let renewing = self
            .store
            .renew(&self.job_name, &self.owner_id, self.lease_duration);
        soon_answered(renewing).await
    }

    /// Renews the lease once: how long until the next renewal, or `None` once it is gone. A
    /// lease gone while the run still holds it ends the run's deadline, as another run may hold
    /// it now; one the run gave back meanwhile just stops the keeping. A renewal that got no
    /// answer is tried again a moment later, before the lease lapses.
    async fn keep(&self, deadline: &JobDeadline, config: &CronLockConfig) -> Option<Duration> {
        match self.renew().await {
            Ok(true) => Some(config.renew_interval),
            Ok(false) => {
                if !*self.released.borrow() {
                    tracing::warn!(
                        "{}: the run's lock lapsed before it finished; stopping the run, as another may have started.",
                        self.job_name
                    );
                    deadline.end(DeadlineReason::LeaseLost(format!(
                        "{} stopped: its lock lapsed, so another run may have started.",
                        self.job_name
                    )));
                }
                None
            }
            Err(err) => {
                tracing::error!(
                    "{}: could not keep the run's lock ({err}); trying again in a moment.",
                    self.job_name
                );
                Some(config.renew_interval.min(RENEWED_AGAIN_AFTER))
            }
        }
    }
}

/// What the lease store answers, or an error once it has taken [`QUICK_ANSWER_LIMIT`].
async fn soon_answered<T>(
    asked: impl Future<Output = Result<T, CronLeaseError>>,
) -> Result<T, CronLeaseError> {
    match tokio::time::timeout(QUICK_ANSWER_LIMIT, asked).await {
        Ok(answer) => answer,
        Err(_) => Err(CronLeaseError::Backend(format!(
            "no answer within {} seconds",
            QUICK_ANSWER_LIMIT.as_secs()
        ))),
    }
}

/// Keeps `lock` while its run goes on (`CronLock.hold`): renews it every
/// `renew_interval`, and gives it back `grace_duration` after `deadline`
/// passes if the run has not by then. Stops once the lease is given back or
/// lost. Being given back comes first, then the grace, then a renewal, so
/// nothing is renewed that is no longer held.
async fn keep_cron_lock(
    lock: Arc<HeldCronLock>,
    mut released: watch::Receiver<bool>,
    deadline: JobDeadline,
    config: CronLockConfig,
) {
    let grace_over = async {
        deadline.cancelled().await;
        tokio::time::sleep(config.grace_duration).await;
    };
    tokio::pin!(grace_over);
    let mut wait = config.renew_interval;
    loop {
        tokio::select! {
            biased;
            _ = released.changed() => break,
            () = &mut grace_over => {
                lock.give_back().await;
                break;
            }
            () = tokio::time::sleep(wait) => {
                let Some(next) = lock.keep(&deadline, &config).await else {
                    break;
                };
                wait = next;
            }
        }
    }
}

/// Active distributed cron lease handle with automatic background renewal and grace-bounded release.
pub struct CronLockGuard {
    lock: Arc<HeldCronLock>,
}

impl fmt::Debug for CronLockGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CronLockGuard")
            .field("job_name", &self.lock.job_name)
            .field("owner_id", &self.lock.owner_id)
            .field("released", &*self.lock.released.borrow())
            .finish()
    }
}

impl CronLockGuard {
    /// Releases the cron lease idempotently and stops background renewal/grace tasks.
    pub async fn release(&self) {
        self.lock.give_back().await;
    }

    /// Whether the lease is still this run's, as its store says now. That renews it, so no other
    /// run has it before a whole lease is over: asked before what two runs must not both do.
    pub async fn is_still_held(&self) -> Result<bool, CronLeaseError> {
        if *self.lock.released.borrow() {
            return Ok(false);
        }
        self.lock.renew().await
    }
}

/// Result of attempting to acquire a distributed cron lease (`CronLock.take`).
#[derive(Debug)]
pub enum CronLockTakeResult {
    /// Lease acquired; caller must release via [`CronLockGuard::release`].
    Taken(CronLockGuard),
    /// Another worker holds an unexpired lease: skip cleanly without failure or retry.
    HeldByAnotherRun,
    /// Lease store unreachable on initial acquire: fail-open so alerting crons still run.
    Unavailable,
}

/// Attempts to take a distributed cron lease for `job_name`, starting periodic lease
/// renewal (calling `deadline.end(LeaseLost)` if lost) and arming grace-bounded auto-release.
pub async fn take_cron_lock(
    store: Arc<dyn CronLeaseStore>,
    job_name: &str,
    owner_id: &str,
    deadline: JobDeadline,
    config: CronLockConfig,
) -> CronLockTakeResult {
    match take_lease(store, job_name, owner_id, deadline, config).await {
        Ok(Some(guard)) => CronLockTakeResult::Taken(guard),
        Ok(None) => CronLockTakeResult::HeldByAnotherRun,
        Err(err) => {
            tracing::error!(
                "{job_name}: could not take the lock that keeps two runs of a scheduled job apart ({err}); running without it."
            );
            CronLockTakeResult::Unavailable
        }
    }
}

/// Takes the lease `name` for `owner_id` and keeps it as [`take_cron_lock`] does, for work that is
/// not a scheduled job's and that two runs must not do at once: `None` while another holds it, and
/// an error, which is no leave to go on without it, where the store does not answer.
pub async fn take_lease(
    store: Arc<dyn CronLeaseStore>,
    name: &str,
    owner_id: &str,
    deadline: JobDeadline,
    config: CronLockConfig,
) -> Result<Option<CronLockGuard>, CronLeaseError> {
    // Asked a second time, over another connection, should the first have fallen silent.
    let taking = || soon_answered(store.try_acquire(name, owner_id, config.lease_duration));
    let is_taken = match taking().await {
        Err(_) => taking().await?,
        Ok(is_taken) => is_taken,
    };
    if !is_taken {
        return Ok(None);
    }

    // Watching from before the task starts, so a release that comes first is seen.
    let (released, released_rx) = watch::channel(false);
    let lock = Arc::new(HeldCronLock {
        job_name: name.to_string(),
        owner_id: owner_id.to_string(),
        lease_duration: config.lease_duration,
        store,
        released,
    });
    tokio::spawn(keep_cron_lock(
        Arc::clone(&lock),
        released_rx,
        deadline,
        config,
    ));
    Ok(Some(CronLockGuard { lock }))
}

// ============================================================================
// Scheduled Job Execution & Outcome Classification
// ============================================================================

/// Outcome of a scheduled job invocation (`ScheduledJobOutcome` in `ScheduledJobsHealth.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScheduledJobOutcome {
    /// Completed normally (including stopping cooperatively at `deadline.has_passed()`).
    Success,
    /// Skipped cleanly because another worker held the distributed cron lease.
    Skipped,
    /// Exceeded `timeout_ms + JOB_DEADLINE_GRACE_MS` or threw `Timeout` after deadline passed.
    TimedOut,
    /// Failed with a handler error or a `CronRunReport` partial failure.
    Failed,
}

/// Immutable run record stored for OneUptime Health (`ScheduledJobRuns`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledJobRunRecord {
    /// Canonical job name.
    pub job_name: String,
    /// Outcome classification.
    pub outcome: ScheduledJobOutcome,
    /// UTC start time.
    pub started_at: DateTime<Utc>,
    /// UTC finish time.
    pub finished_at: DateTime<Utc>,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Optional error message on `Failed` or `TimedOut`.
    pub error: Option<String>,
    /// What a run that succeeded did, as its executor said: how many
    /// records, and its summary. `None` when it did not say.
    pub done: Option<crate::catalog::JobExecutionResult>,
}

/// Recorder sink for scheduled job run outcomes.
pub trait ScheduledJobRunRecorder: Send + Sync + fmt::Debug {
    /// Records one completed or skipped run.
    fn record(&self, record: ScheduledJobRunRecord);
}

/// In-memory [`ScheduledJobRunRecorder`] keeping recent history for health checks & tests.
#[derive(Debug, Default)]
pub struct InMemoryRunRecorder {
    records: Mutex<Vec<ScheduledJobRunRecord>>,
}

impl InMemoryRunRecorder {
    /// Creates an empty recorder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns all recorded runs in chronological order.
    pub fn records(&self) -> Vec<ScheduledJobRunRecord> {
        self.records.lock().clone()
    }

    /// Returns recorded runs for `job_name`.
    pub fn records_for(&self, job_name: &str) -> Vec<ScheduledJobRunRecord> {
        self.records
            .lock()
            .iter()
            .filter(|r| r.job_name == job_name)
            .cloned()
            .collect()
    }
}

impl ScheduledJobRunRecorder for InMemoryRunRecorder {
    fn record(&self, record: ScheduledJobRunRecord) {
        self.records.lock().push(record);
    }
}

/// Summary returned by [`execute_scheduled_job`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledJobExecution {
    /// Outcome recorded for this run.
    pub outcome: ScheduledJobOutcome,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Optional error message (`Some` when `Failed` or `TimedOut`).
    pub error: Option<String>,
}

/// A scheduled run whose queue job fails: how its record says it ended, and
/// the error it failed with.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{error}")]
pub struct ScheduledJobFailure {
    /// [`ScheduledJobOutcome::Failed`] or [`ScheduledJobOutcome::TimedOut`], as recorded. For a
    /// run that waits for its turn, of which there is no record,
    /// [`ScheduledJobOutcome::Skipped`].
    pub outcome: ScheduledJobOutcome,
    /// What the run failed with.
    pub error: HandlerError,
}

/// How a run that was not skipped ended, for its record
/// (`getScheduledJobOutcome` in `Cron.ts`): timed out when it failed for its
/// time limit once its deadline had passed, or finished past its time limit
/// and `grace`, whether it failed or not; failed when it failed otherwise;
/// succeeded else. A run that stopped at its deadline and returned in time
/// succeeded: a backlog worked through over several runs is not a failure.
pub fn scheduled_job_outcome(
    result: &Result<(), HandlerError>,
    deadline: &JobDeadline,
    finished_at: DateTime<Utc>,
    grace: Duration,
) -> ScheduledJobOutcome {
    let failed_for_its_time_limit =
        deadline.has_passed() && matches!(result, Err(HandlerError::Timeout(_)));
    let grace = ChronoDuration::milliseconds(i64::try_from(grace.as_millis()).unwrap_or(i64::MAX));
    let ran_past_its_time_limit = deadline
        .ends_at()
        .and_then(|ends_at| ends_at.checked_add_signed(grace))
        .is_some_and(|limit| finished_at > limit);
    if failed_for_its_time_limit || ran_past_its_time_limit {
        ScheduledJobOutcome::TimedOut
    } else if result.is_err() {
        ScheduledJobOutcome::Failed
    } else {
        ScheduledJobOutcome::Success
    }
}

/// Parameters for executing a scheduled job via [`execute_scheduled_job`].
#[derive(Debug, Clone)]
pub struct ScheduledExecutionParams {
    /// Canonical job name.
    pub job_name: String,
    /// Queue the job ran on.
    pub queue: QueueName,
    /// JSON job payload.
    pub payload: Value,
    /// Attempt number (1-indexed).
    pub attempt: i32,
    /// How many attempts the job has in all.
    pub max_attempts: i32,
    /// Job timeout duration (triggers cooperative `deadline.end(Timeout)`).
    pub timeout: Duration,
    /// Whether overlapping runs are allowed (default `false`).
    pub allow_overlap: bool,
    /// Unique worker/run owner token for `ou_cron_leases`.
    pub owner_id: String,
    /// Lease duration, renewal interval, and grace period.
    pub lock_config: CronLockConfig,
    /// For a run that was asked for ([`turn_wait`]): how long it waits before it asks again,
    /// while another run of the job is under way. A run of the schedule has none. It is left
    /// out then, as the next one does its work.
    pub waits_for_its_turn: Option<Duration>,
}

/// The shortest and the longest time that a run waits for its turn at once ([`turn_wait`]).
const TURN_WAITS: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(30));

/// How long a run that was asked for at `queued_at` waits before it asks again whether the run
/// under way is over: a quarter of the time it waits already, between a second and half a minute.
pub fn turn_wait(queued_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Duration {
    let (shortest, longest) = TURN_WAITS;
    let waited = queued_at.and_then(|at| (now - at).to_std().ok());
    (waited.unwrap_or_default() / 4).clamp(shortest, longest)
}

/// Executes a scheduled job with distributed cron lock, cooperative deadline,
/// `JOB_DEADLINE_GRACE_MS` hard cutoff, and post-unlock `CronRunReport` error propagation.
pub async fn execute_scheduled_job(
    params: ScheduledExecutionParams,
    handler: Arc<dyn WorkerJobHandler>,
    lease_store: Arc<dyn CronLeaseStore>,
    recorder: Option<Arc<dyn ScheduledJobRunRecorder>>,
) -> Result<ScheduledJobExecution, ScheduledJobFailure> {
    let started_at = Utc::now();
    let start_instant = Instant::now();

    let deadline = JobDeadline::with_timeout(params.timeout);
    let report = CronRunReport::new();

    // 1. Acquire distributed non-overlap cron lease (unless allow_overlap is true).
    let lock_guard = if params.allow_overlap {
        None
    } else {
        match take_cron_lock(
            Arc::clone(&lease_store),
            &params.job_name,
            &params.owner_id,
            deadline.clone(),
            params.lock_config,
        )
        .await
        {
            CronLockTakeResult::Taken(guard) => Some(guard),
            CronLockTakeResult::Unavailable => None,
            CronLockTakeResult::HeldByAnotherRun => {
                if let Some(wait) = params.waits_for_its_turn {
                    let reason = "another run of the job is under way".to_string();
                    return Err(ScheduledJobFailure {
                        outcome: ScheduledJobOutcome::Skipped,
                        error: HandlerError::NotItsTurn { wait, reason },
                    });
                }
                cron_metrics::record_skipped_for_held_lock(&params.job_name);
                let finished_at = Utc::now();
                let duration_ms = u64::try_from(start_instant.elapsed().as_millis()).unwrap_or(0);
                if let Some(rec) = &recorder {
                    rec.record(ScheduledJobRunRecord {
                        job_name: params.job_name,
                        outcome: ScheduledJobOutcome::Skipped,
                        started_at,
                        finished_at,
                        duration_ms,
                        error: None,
                        done: None,
                    });
                }
                return Ok(ScheduledJobExecution {
                    outcome: ScheduledJobOutcome::Skipped,
                    duration_ms,
                    error: None,
                });
            }
        }
    };

    // 2. Arm soft cooperative deadline timer at `params.timeout`.
    let (timer_cancel_tx, mut timer_cancel_rx) = watch::channel(false);
    {
        let deadline_c = deadline.clone();
        let timeout_dur = params.timeout;
        let job_name_s = params.job_name.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = tokio::time::sleep(timeout_dur) => {
                    deadline_c.end(DeadlineReason::Timeout(format!(
                        "{job_name_s} ran out of its time limit and stopped. Its next run carries on with what is left."
                    )));
                }
                _ = timer_cancel_rx.changed() => {}
            }
        });
    }

    // 3. Run handler bounded by `params.timeout + params.lock_config.grace_duration`.
    let hard_cutoff = params
        .timeout
        .saturating_add(params.lock_config.grace_duration);
    let ctx = WorkerJobContext {
        job_name: params.job_name.clone(),
        queue: params.queue,
        payload: params.payload,
        deadline: deadline.clone(),
        shutdown: JobDeadline::none(),
        report: report.clone(),
        attempt: params.attempt,
        max_attempts: params.max_attempts,
    };

    let run = async {
        let (ended, failures) = heard(run_handler(handler.as_ref(), ctx)).await;
        report.told_of(failures);
        ended
    };
    let raw_result: Result<(), HandlerError> = match tokio::time::timeout(hard_cutoff, run).await {
        Ok(inner) => inner,
        Err(_) => {
            let msg = format!("{} was still running past its time limit.", params.job_name);
            deadline.end(DeadlineReason::Timeout(msg.clone()));
            Err(HandlerError::Timeout(msg))
        }
    };

    let _ = timer_cancel_tx.send(true);

    // 4. ALWAYS release distributed cron lease BEFORE checking CronRunReport!
    if let Some(guard) = lock_guard {
        guard.release().await;
    }

    // 5. Evaluate post-unlock CronRunReport if handler returned Ok(()).
    let final_result: Result<(), HandlerError> = match raw_result {
        Ok(()) => match report.into_failure() {
            Some(rep_err) => Err(HandlerError::Failed(rep_err.message)),
            None => Ok(()),
        },
        Err(err) => Err(err),
    };

    let finished_at = Utc::now();
    let took = start_instant.elapsed();
    let duration_ms = u64::try_from(took.as_millis()).unwrap_or(0);
    let outcome = scheduled_job_outcome(
        &final_result,
        &deadline,
        finished_at,
        params.lock_config.grace_duration,
    );
    // Counted as Node's run counter counted it: an error when the run failed, as its queue
    // job does, whatever its record says of its time limit.
    cron_metrics::record_run(
        &params.job_name,
        cron_metrics::Runner::Queue,
        if final_result.is_ok() {
            cron_metrics::Outcome::Success
        } else {
            cron_metrics::Outcome::Error
        },
        took,
    );
    // Node records a run that timed out without failing as still running.
    let error_msg = match &final_result {
        Err(err) => Some(err.message().to_string()),
        Ok(()) if outcome == ScheduledJobOutcome::TimedOut => Some(format!(
            "{} was still running past its time limit.",
            params.job_name
        )),
        Ok(()) => None,
    };

    if let Some(rec) = &recorder {
        let done = match outcome {
            ScheduledJobOutcome::Success => report.what_was_done(),
            _ => None,
        };
        rec.record(ScheduledJobRunRecord {
            job_name: params.job_name,
            outcome,
            started_at,
            finished_at,
            duration_ms,
            error: error_msg.clone(),
            done,
        });
    }

    match final_result {
        Ok(()) => Ok(ScheduledJobExecution {
            outcome,
            duration_ms,
            error: error_msg,
        }),
        Err(error) => Err(ScheduledJobFailure { outcome, error }),
    }
}

// ============================================================================
// runOnStartup Rollout Deduplication
// ============================================================================

/// Computes the `runOnStartup` deduplication TTL for `schedule`:
/// `clamp(cron_period_ms, 15m, 24h)` (`startupRunWindowInMs` in `Cron.ts`).
pub fn startup_run_window_ms(schedule: &str) -> u64 {
    let period_secs = CronExpression::parse(schedule)
        .ok()
        .and_then(|expr| expr.interval_seconds());
    match period_secs {
        Some(secs) => secs
            .saturating_mul(1000)
            .clamp(STARTUP_RUN_MIN_WINDOW_MS, STARTUP_RUN_MAX_WINDOW_MS),
        None => STARTUP_RUN_MIN_WINDOW_MS,
    }
}

/// Builds the rollout deduplication cache key for `(job_name, app_version)`.
pub fn startup_run_dedup_key(job_name: &str, app_version: &str) -> String {
    format!("startup:{job_name}:{app_version}")
}

/// Outcome of checking whether a `runOnStartup` job should run on this pod boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupDedupDecision {
    /// Run immediately in development mode (never deduplicated).
    RunInDevelopment,
    /// First pod of `app_version` within the dedup window: enqueue the startup run.
    Run {
        /// Cache key written for this rollout.
        key: String,
        /// TTL applied to the dedup marker.
        ttl: Duration,
    },
    /// Another pod of `app_version` already queued this startup job within the window.
    SkipDuplicate {
        /// Existing dedup cache key.
        key: String,
    },
}

/// Coordinates `runOnStartup` rollout deduplication across replicas via `ou-cache`.
pub struct StartupRunDeduplicator {
    cache: Arc<dyn CacheBackend>,
    app_version: String,
    is_development: bool,
}

impl fmt::Debug for StartupRunDeduplicator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartupRunDeduplicator")
            .field("app_version", &self.app_version)
            .field("is_development", &self.is_development)
            .finish()
    }
}

impl StartupRunDeduplicator {
    /// Creates a new deduplicator using `cache`, `app_version`, and `is_development`.
    pub fn new(
        cache: Arc<dyn CacheBackend>,
        app_version: impl Into<String>,
        is_development: bool,
    ) -> Self {
        Self {
            cache,
            app_version: app_version.into(),
            is_development,
        }
    }

    /// Checks and claims the startup run slot for `(job_name, app_version)`.
    ///
    /// Fails open (returns `Run`) if the cache backend returns an error so startup
    /// maintenance jobs are not lost during transient cache unavailability.
    pub async fn should_run(&self, job_name: &str, schedule: &str) -> StartupDedupDecision {
        if self.is_development {
            return StartupDedupDecision::RunInDevelopment;
        }

        let key = startup_run_dedup_key(job_name, &self.app_version);
        let ttl = Duration::from_millis(startup_run_window_ms(schedule));

        match self.cache.get(&key).await {
            Ok(Some(_)) => return StartupDedupDecision::SkipDuplicate { key },
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(
                    "Startup dedup cache read failed for '{job_name}': {err}; running startup job fail-open"
                );
            }
        }

        if let Err(err) = self.cache.set(&key, self.app_version.clone(), ttl).await {
            tracing::warn!("Startup dedup cache write failed for '{job_name}': {err}; continuing");
        }

        StartupDedupDecision::Run { key, ttl }
    }
}

// ============================================================================
// Rolling-Upgrade UnknownWorkerJob Policy & ProcessRegistry
// ============================================================================

/// Active server/schedule claim registry used during rolling upgrades (`UnknownWorkerJob.ts`).
#[async_trait]
pub trait ProcessRegistry: Send + Sync + fmt::Debug {
    /// Claims `(queue, job_name)` for `app_version` with `ttl`.
    async fn claim_schedule(
        &self,
        queue: QueueName,
        job_name: &str,
        app_version: &str,
        ttl: Duration,
    ) -> Result<(), String>;

    /// Returns the `app_version` currently claiming `(queue, job_name)`, or `None` if unclaimed.
    async fn get_schedule_claim(
        &self,
        queue: QueueName,
        job_name: &str,
    ) -> Result<Option<String>, String>;

    /// Retires an unclaimed schedule and marks it retired for race recovery.
    /// Returns the number of schedules retired.
    async fn retire_schedule(
        &self,
        queue: QueueName,
        job_name: &str,
        retired_by_version: &str,
    ) -> Result<u64, String>;

    /// Returns active release versions currently running in the cluster.
    async fn active_releases(&self) -> Result<Vec<String>, String>;

    /// Records or refreshes per-queue worker heartbeats (`queue-worker:<queue>:<worker_id>`)
    /// so queue liveness knows which queues have live workers and which releases run them.
    async fn heartbeat_queue_workers(
        &self,
        _queues: &[QueueName],
        _worker_id: &str,
        _app_version: &str,
        _ttl: Duration,
    ) -> Result<(), String> {
        Ok(())
    }

    /// Removes per-queue worker heartbeats on clean shutdown so liveness immediately
    /// stops counting this worker.
    async fn remove_queue_worker(
        &self,
        _queues: &[QueueName],
        _worker_id: &str,
    ) -> Result<u64, String> {
        Ok(0)
    }
}

#[derive(Debug, Clone)]
struct ScheduleClaimEntry {
    release: String,
    expires_at: Instant,
}

/// In-memory [`ProcessRegistry`] implementing schedule claims, retirement, and active releases.
#[derive(Debug, Default)]
pub struct InMemoryProcessRegistry {
    claims: Mutex<HashMap<(QueueName, String), ScheduleClaimEntry>>,
    worker_heartbeats: Mutex<HashMap<(QueueName, String), ScheduleClaimEntry>>,
    retired: Mutex<HashMap<(QueueName, String), String>>,
    scheduled_counts: Mutex<HashMap<(QueueName, String), u64>>,
    releases: Mutex<Vec<String>>,
    fail_reads: AtomicBool,
}

impl InMemoryProcessRegistry {
    /// Creates an empty in-memory process registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an active server release version.
    pub fn register_active_release(&self, version: impl Into<String>) {
        let ver = version.into();
        let mut guard = self.releases.lock();
        if !guard.contains(&ver) {
            guard.push(ver);
        }
    }

    /// Records that `count` repeatable schedules exist for `(queue, job_name)`.
    pub fn register_existing_schedule(
        &self,
        queue: QueueName,
        job_name: impl Into<String>,
        count: u64,
    ) {
        self.scheduled_counts
            .lock()
            .insert((queue, job_name.into()), count);
    }

    /// Simulates registry read failures.
    pub fn set_fail_reads(&self, fail: bool) {
        self.fail_reads.store(fail, Ordering::SeqCst);
    }

    /// Returns whether `(queue, job_name)` has been marked retired.
    pub fn is_retired(&self, queue: QueueName, job_name: &str) -> bool {
        self.retired
            .lock()
            .contains_key(&(queue, job_name.to_string()))
    }

    /// Returns the number of currently active (non-expired) worker heartbeats for `queue`.
    pub fn active_queue_workers(&self, queue: QueueName) -> u64 {
        let now = Instant::now();
        let guard = self.worker_heartbeats.lock();
        let count = guard
            .iter()
            .filter(|((q, _), entry)| *q == queue && now < entry.expires_at)
            .count();
        u64::try_from(count).unwrap_or(0)
    }
}

#[async_trait]
impl ProcessRegistry for InMemoryProcessRegistry {
    async fn claim_schedule(
        &self,
        queue: QueueName,
        job_name: &str,
        app_version: &str,
        ttl: Duration,
    ) -> Result<(), String> {
        self.claims.lock().insert(
            (queue, job_name.to_string()),
            ScheduleClaimEntry {
                release: app_version.to_string(),
                expires_at: Instant::now() + ttl,
            },
        );
        Ok(())
    }

    async fn get_schedule_claim(
        &self,
        queue: QueueName,
        job_name: &str,
    ) -> Result<Option<String>, String> {
        if self.fail_reads.load(Ordering::SeqCst) {
            return Err("process registry unavailable".to_string());
        }
        let mut guard = self.claims.lock();
        let key = (queue, job_name.to_string());
        if let Some(entry) = guard.get(&key) {
            if Instant::now() < entry.expires_at {
                return Ok(Some(entry.release.clone()));
            }
            guard.remove(&key);
        }
        Ok(None)
    }

    async fn retire_schedule(
        &self,
        queue: QueueName,
        job_name: &str,
        retired_by_version: &str,
    ) -> Result<u64, String> {
        let key = (queue, job_name.to_string());
        let removed = self.scheduled_counts.lock().remove(&key).unwrap_or(0);
        if removed > 0 {
            self.retired
                .lock()
                .insert(key, retired_by_version.to_string());
        }
        Ok(removed)
    }

    async fn active_releases(&self) -> Result<Vec<String>, String> {
        if self.fail_reads.load(Ordering::SeqCst) {
            return Err("process registry unavailable".to_string());
        }
        Ok(self.releases.lock().clone())
    }

    async fn heartbeat_queue_workers(
        &self,
        queues: &[QueueName],
        worker_id: &str,
        app_version: &str,
        ttl: Duration,
    ) -> Result<(), String> {
        let expires_at = Instant::now() + ttl;
        let mut guard = self.worker_heartbeats.lock();
        for queue in queues {
            guard.insert(
                (*queue, worker_id.to_string()),
                ScheduleClaimEntry {
                    release: app_version.to_string(),
                    expires_at,
                },
            );
        }
        Ok(())
    }

    async fn remove_queue_worker(
        &self,
        queues: &[QueueName],
        worker_id: &str,
    ) -> Result<u64, String> {
        let mut guard = self.worker_heartbeats.lock();
        let mut removed = 0u64;
        for queue in queues {
            if guard.remove(&(*queue, worker_id.to_string())).is_some() {
                removed = removed.saturating_add(1);
            }
        }
        Ok(removed)
    }
}

/// Computes the hand-back requeue delay for an unknown one-off data job:
/// `clamp(waited_ms, 5s, 60s)` (`UnknownQueueJob.getHandBackDelayInMs`).
pub fn unknown_job_hand_back_delay(waited: Duration) -> Duration {
    let waited_ms = u64::try_from(waited.as_millis()).unwrap_or(UNKNOWN_JOB_MAX_DELAY_MS);
    Duration::from_millis(waited_ms.clamp(UNKNOWN_JOB_FIRST_DELAY_MS, UNKNOWN_JOB_MAX_DELAY_MS))
}

/// Decision made by [`handle_unknown_worker_job`] during rolling upgrades.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnknownJobAction {
    /// Scheduled run claimed by another active release: skip cleanly without failure.
    SkippedClaimedByOtherRelease {
        /// Version string of the server claiming the schedule.
        claimed_by: String,
    },
    /// Scheduled run unclaimed by any active release: retired orphan schedule.
    RetiredOrphanSchedule {
        /// Number of schedule entries removed.
        removed_count: u64,
    },
    /// Scheduled run could not be verified (registry error): skipped safely without retiring.
    SkippedRegistryUnavailable,
    /// Unknown one-off data job delayed/requeued so a newer replica can claim it.
    DelayedForOtherReplica {
        /// Delay applied before the job becomes claimable again.
        delay: Duration,
    },
    /// Unknown one-off data job exceeded the 30-minute hand-back budget and failed permanently.
    FailedUnrecoverable {
        /// Detailed diagnostic reason.
        reason: String,
    },
}

/// Evaluates the rolling-upgrade policy for a dequeued job whose name is absent from `JobDictionary`.
pub async fn handle_unknown_worker_job(
    queue: QueueName,
    job_name: &str,
    is_scheduled_run: bool,
    due_at: DateTime<Utc>,
    now: DateTime<Utc>,
    this_release: &str,
    registry: &dyn ProcessRegistry,
) -> UnknownJobAction {
    if is_scheduled_run {
        if !queue.is_schedule_claimed() {
            return UnknownJobAction::RetiredOrphanSchedule { removed_count: 0 };
        }
        // `retireUnclaimedSchedule`: read the claim, then remove what nobody
        // claims; either failing leaves the run skipped and unchecked.
        let claimed_by = match registry.get_schedule_claim(queue, job_name).await {
            Ok(claimed_by) => claimed_by,
            Err(err) => return skipped_unchecked(queue, job_name, &err),
        };
        if let Some(claimed_by) = claimed_by {
            tracing::warn!(
                "Skipped unknown scheduled job '{job_name}' on {queue} (this={this_release}, claimed_by={claimed_by})"
            );
            return UnknownJobAction::SkippedClaimedByOtherRelease { claimed_by };
        }
        let removed_count = match registry
            .retire_schedule(queue, job_name, this_release)
            .await
        {
            Ok(removed_count) => removed_count,
            Err(err) => return skipped_unchecked(queue, job_name, &err),
        };
        if removed_count > 0 {
            tracing::info!(
                "Retired {removed_count} orphaned schedule(s) for '{job_name}' on {queue} (this={this_release})"
            );
        }
        return UnknownJobAction::RetiredOrphanSchedule { removed_count };
    }

    // One-off data job: delay/requeue up to 30m so another release's replica claims it.
    let waited_ms = now.signed_duration_since(due_at).num_milliseconds().max(0);
    let waited_u64 = u64::try_from(waited_ms).unwrap_or(UNKNOWN_JOB_HAND_BACK_FOR_MS);

    let minutes = UNKNOWN_JOB_HAND_BACK_FOR_MS / 60_000;
    let release = describe_release(this_release);
    if waited_u64 >= UNKNOWN_JOB_HAND_BACK_FOR_MS {
        return UnknownJobAction::FailedUnrecoverable {
            reason: format!(
                "No worker ran a job named \"{job_name}\" within {minutes} minutes of it falling due. This worker runs {release} and has nothing to run it with, so a server running another release of OneUptime queued it. Run the same release of OneUptime on every server (app and worker)."
            ),
        };
    }

    let delay = unknown_job_hand_back_delay(Duration::from_millis(waited_u64));
    let what = format!("a job named \"{job_name}\"");
    if HAND_BACK_WARNED_AT
        .lock()
        .says(&format!("{queue}:{what}"), now)
    {
        tracing::warn!(
            "Handed {what} back to the {queue} queue for a worker that can run it. This worker runs {release} and has nothing to run it with, so a server running another release of OneUptime queued it. Run the same release of OneUptime on every server (app and worker): until then such jobs wait for a worker of that release, and fail after {minutes} minutes if none takes them."
        );
    }
    UnknownJobAction::DelayedForOtherReplica { delay }
}

/// When this process last warned of each job it handed back.
static HAND_BACK_WARNED_AT: Mutex<WarnedAt> = Mutex::new(WarnedAt {
    said: BTreeMap::new(),
    places: BTreeMap::new(),
    next_place: 0,
});

/// When a warning was last said for each key (`UnknownQueueJob.lastWarnedAt`),
/// for at most [`UNKNOWN_JOB_MAX_WARNED_KEYS`] keys, the first said forgotten
/// first.
struct WarnedAt {
    /// Each key's place among the keys, and when it was last said.
    said: BTreeMap<String, (u64, DateTime<Utc>)>,
    /// The keys, by their place: the first said first.
    places: BTreeMap<u64, String>,
    next_place: u64,
}

impl WarnedAt {
    /// Whether the warning keyed `key` is said at `now` (`UnknownQueueJob.warn`):
    /// not when it was said less than [`UNKNOWN_JOB_WARN_EVERY_MS`] before.
    /// A key said again keeps its place, as a JavaScript `Map` keeps it.
    fn says(&mut self, key: &str, now: DateTime<Utc>) -> bool {
        let every = ChronoDuration::milliseconds(UNKNOWN_JOB_WARN_EVERY_MS);
        if let Some((_, said_at)) = self.said.get_mut(key) {
            if now - *said_at < every {
                return false;
            }
            *said_at = now;
            return true;
        }
        if self.said.len() >= UNKNOWN_JOB_MAX_WARNED_KEYS {
            let first = self.places.pop_first().map(|(_, first)| first);
            self.said.remove(&first.unwrap_or_default());
        }
        self.said.insert(key.to_string(), (self.next_place, now));
        self.places.insert(self.next_place, key.to_string());
        self.next_place += 1;
        true
    }
}

/// "OneUptime 14.0.99", or what to say when the release is not known
/// (`UnknownQueueJob.describeRelease`).
fn describe_release(release: &str) -> String {
    match release.trim() {
        "" | "unknown" => "a release of OneUptime that does not say its version".to_string(),
        name => format!("OneUptime {name}"),
    }
}

/// A scheduled run skipped without knowing whether a running server still
/// schedules its job (`skipScheduledRun` when `retireUnclaimedSchedule` throws).
fn skipped_unchecked(queue: QueueName, job_name: &str, err: &str) -> UnknownJobAction {
    tracing::error!(
        "Skipped unknown scheduled job '{job_name}' on {queue}; could not check whether a running OneUptime server still schedules it: {err}"
    );
    UnknownJobAction::SkippedRegistryUnavailable
}

/// Retires an earlier release's schedule for a job now run by a dispatcher (e.g. owner notifications),
/// unless an older active server still claims that schedule.
pub async fn retire_legacy_dispatched_schedule(
    queue: QueueName,
    job_name: &str,
    this_release: &str,
    registry: &dyn ProcessRegistry,
) -> Option<u64> {
    if !queue.is_schedule_claimed() {
        return Some(0);
    }
    match registry.get_schedule_claim(queue, job_name).await {
        Ok(Some(_)) => Some(0),
        Ok(None) => registry
            .retire_schedule(queue, job_name, this_release)
            .await
            .ok(),
        Err(_) => None,
    }
}

// ============================================================================
// Boot & Migration Gating (StartupMigrations vs RUN_DATABASE_MIGRATIONS_ON_BOOT)
// ============================================================================

/// Error produced during worker boot gating.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum BootError {
    /// Required PostgreSQL datastore is not connected.
    #[error("worker boot blocked: PostgreSQL is not connected")]
    PostgresNotConnected,
    /// ClickHouse schema sync failed when `RUN_DATABASE_MIGRATIONS_ON_BOOT=true`.
    #[error("clickhouse schema sync failed: {0}")]
    ClickHouseSchemaSyncFailed(String),
}

/// One idempotent startup migration that runs on EVERY boot regardless of
/// `RUN_DATABASE_MIGRATIONS_ON_BOOT` (e.g. master admin seed, bundled global Runner,
/// global LLM provider, help/support seeds).
#[async_trait]
pub trait StartupMigration: Send + Sync + fmt::Debug {
    /// Human-readable migration name.
    fn name(&self) -> &'static str;
    /// Executes the idempotent seed/sync logic.
    async fn migrate(&self) -> Result<(), String>;
}

/// Gated schema/data migration runners (only executed when `RUN_DATABASE_MIGRATIONS_ON_BOOT=true`).
#[async_trait]
pub trait BootMigrationHooks: Send + Sync + fmt::Debug {
    /// Reconciles ClickHouse tables & materialized views (`ClickhouseSchemaSync.run()`).
    async fn run_clickhouse_schema_sync(&self) -> Result<(), String>;
    /// Runs tracked one-time Postgres/ClickHouse data migrations (`RunDatabaseMigrations()`).
    async fn run_data_migrations(&self) -> Result<(), String>;
}

/// No-op [`BootMigrationHooks`] used when no custom hooks are installed.
#[derive(Debug, Default)]
pub struct NoopBootMigrationHooks;

#[async_trait]
impl BootMigrationHooks for NoopBootMigrationHooks {
    async fn run_clickhouse_schema_sync(&self) -> Result<(), String> {
        Ok(())
    }

    async fn run_data_migrations(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Snapshot of boot and migration gate completion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootStatus {
    /// Whether Postgres connectivity check passed.
    pub postgres_ready: bool,
    /// Whether ClickHouse connectivity check passed. The jobs run without it too.
    pub clickhouse_ready: bool,
    /// Whether `ClickhouseSchemaSync` ran on this boot.
    pub clickhouse_schema_synced: bool,
    /// Whether `DataMigrations` ran on this boot.
    pub data_migrations_ran: bool,
    /// Non-fatal data migration error, if any.
    pub data_migration_error: Option<String>,
    /// Names of `StartupMigrations` that succeeded on this boot.
    pub startup_migrations_succeeded: Vec<String>,
    /// Names & errors of `StartupMigrations` that failed (non-fatal, logged & recorded).
    pub startup_migrations_failed: BTreeMap<String, String>,
    /// `true` once workers are permitted to begin pulling jobs from queues.
    pub workers_gate_open: bool,
}

/// Coordinates datastore readiness, `RUN_DATABASE_MIGRATIONS_ON_BOOT` gating, and
/// always-run `StartupMigrations` before opening the worker job-pulling gate.
#[derive(Debug, Default)]
pub struct BootCoordinator {
    gate_open: AtomicBool,
}

impl BootCoordinator {
    /// Creates a new boot coordinator with the worker job-pulling gate closed.
    pub fn new() -> Self {
        Self {
            gate_open: AtomicBool::new(false),
        }
    }

    /// Returns `true` once datastores are connected and boot migrations completed.
    pub fn is_gate_open(&self) -> bool {
        self.gate_open.load(Ordering::SeqCst)
    }

    /// Opens the worker job-pulling gate once PostgreSQL is there, where the jobs and all that
    /// checks and paging need are, for callers (such as `oneuptime` server startup) whose schema,
    /// data, and startup migrations have already been executed externally before worker start.
    pub fn open_after_external_migrations(
        &self,
        postgres_connected: bool,
        clickhouse_connected: bool,
    ) -> Result<BootStatus, BootError> {
        if !postgres_connected {
            return Err(BootError::PostgresNotConnected);
        }

        self.gate_open.store(true, Ordering::SeqCst);

        Ok(BootStatus {
            postgres_ready: postgres_connected,
            clickhouse_ready: clickhouse_connected,
            clickhouse_schema_synced: false,
            data_migrations_ran: false,
            data_migration_error: None,
            startup_migrations_succeeded: Vec::new(),
            startup_migrations_failed: BTreeMap::new(),
            workers_gate_open: true,
        })
    }

    /// Runs the complete worker boot sequence and opens the worker gate on success.
    ///
    /// Contract (`Workers/Index.ts`):
    /// - Workers NEVER pull jobs until Postgres is connected and boot migrations finish.
    ///   They do not wait for ClickHouse: checks and paging go on without it.
    /// - `ClickhouseSchemaSync` and `DataMigrations` run ONLY when
    ///   `run_database_migrations_on_boot == true`.
    /// - `StartupMigrations` ALWAYS run on every boot (idempotent, non-fatal per item).
    pub async fn run_boot(
        &self,
        postgres_connected: bool,
        clickhouse_connected: bool,
        run_database_migrations_on_boot: bool,
        migration_hooks: &dyn BootMigrationHooks,
        startup_migrations: &[Arc<dyn StartupMigration>],
    ) -> Result<BootStatus, BootError> {
        if !postgres_connected {
            return Err(BootError::PostgresNotConnected);
        }

        let mut clickhouse_schema_synced = false;
        let mut data_migrations_ran = false;
        let mut data_migration_error = None;

        if run_database_migrations_on_boot {
            if clickhouse_connected {
                migration_hooks
                    .run_clickhouse_schema_sync()
                    .await
                    .map_err(BootError::ClickHouseSchemaSyncFailed)?;
                clickhouse_schema_synced = true;
            }
            data_migrations_ran = true;
            if let Err(err) = migration_hooks.run_data_migrations().await {
                tracing::error!("Data migrations failed during boot: {err}");
                data_migration_error = Some(err);
            }
        } else {
            tracing::info!(
                "RUN_DATABASE_MIGRATIONS_ON_BOOT=false: skipping ClickhouseSchemaSync & DataMigrations (owned by migrate Job)"
            );
        }

        // StartupMigrations ALWAYS run on every boot (non-fatal per migration).
        let mut succeeded = Vec::new();
        let mut failed = BTreeMap::new();
        for migration in startup_migrations {
            match migration.migrate().await {
                Ok(()) => succeeded.push(migration.name().to_string()),
                Err(err) => {
                    tracing::error!(
                        "Startup migration '{}' failed (non-fatal; continuing boot): {err}",
                        migration.name()
                    );
                    failed.insert(migration.name().to_string(), err);
                }
            }
        }

        self.gate_open.store(true, Ordering::SeqCst);

        Ok(BootStatus {
            postgres_ready: postgres_connected,
            clickhouse_ready: clickhouse_connected,
            clickhouse_schema_synced,
            data_migrations_ran,
            data_migration_error,
            startup_migrations_succeeded: succeeded,
            startup_migrations_failed: failed,
            workers_gate_open: true,
        })
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;

    #[test]
    fn child_deadlines_do_not_leak_after_drop_and_live_children_cancel() {
        let parent = JobDeadline::none();
        for _ in 0..1_000 {
            let child = JobDeadline::child(&parent, None);
            assert!(!child.has_passed());
        }
        let live_child = JobDeadline::child(&parent, None);
        // Pruned on every insert: only the live child remains tracked (no unbounded Arc leak).
        assert_eq!(parent.tracked_children_len(), 1);

        parent.end(DeadlineReason::LeaseLost("renew failed".to_string()));
        assert!(live_child.has_passed());
        assert_eq!(
            live_child.reason(),
            Some(DeadlineReason::LeaseLost("renew failed".to_string()))
        );
        assert_eq!(parent.tracked_children_len(), 0);
    }

    #[test]
    fn a_deadline_ends_with_whichever_of_two_ends_first() {
        let (job, server) = (JobDeadline::none(), JobDeadline::none());
        let both = JobDeadline::child(&job, None);
        both.end_with(&server);
        assert!(!both.has_passed());

        let stops = DeadlineReason::Shutdown("the server stops".to_string());
        server.end(stops.clone());
        assert_eq!(both.reason(), Some(stops.clone()));
        assert!(!job.has_passed());
        job.end(DeadlineReason::Timeout("too long".to_string()));
        assert_eq!(both.reason(), Some(stops.clone()));

        // One that has ended already ends it at once.
        let late = JobDeadline::none();
        late.end_with(&server);
        assert_eq!(late.reason(), Some(stops));
    }
}
