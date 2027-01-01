//! A queue in memory, for tests that have no PostgreSQL.

use super::*;
use crate::driver::{due_run_payload, STALLED_TOO_OFTEN};
use chrono::Duration as ChronoDuration;
use ou_config::json_memory;
use ou_jobs::retry_backoff_for_attempt;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use tokio::sync::mpsc::error::TrySendError;

/// How much memory the data of a small job takes at most. PostgreSQL's queue goes by
/// what it stores.
const SMALL_JOB_BYTES: usize = 256 * 1024;

/// Internal job status in [`InMemoryQueueBackend`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InMemoryJobStatus {
    /// Queued (either ready immediately or delayed until `available_at`).
    Queued,
    /// Claimed and actively executing on a worker.
    Running,
    /// Successfully completed.
    Completed,
    /// Exhausted attempts and dead-lettered.
    DeadLetter,
}

/// Stored row inside [`InMemoryQueueBackend`] for inspection in unit/integration tests.
#[derive(Debug, Clone)]
pub struct InMemoryJobRow {
    /// Monotonic job ID.
    pub id: i64,
    /// Queue name.
    pub queue: String,
    /// JSON payload.
    pub payload: Value,
    /// Current lifecycle state.
    pub status: InMemoryJobStatus,
    /// Priority (higher runs first).
    pub priority: i32,
    /// Attempts made so far.
    pub attempts: i32,
    /// Maximum allowed attempts.
    pub max_attempts: i32,
    /// Optional deduplication key.
    pub idempotency_key: Option<String>,
    /// Earliest claim timestamp.
    pub available_at: DateTime<Utc>,
    /// Claiming worker ID.
    pub locked_by: Option<String>,
    /// Lease expiry timestamp.
    pub lease_expires_at: Option<DateTime<Utc>>,
    /// Last error recorded.
    pub last_error: Option<String>,
}

/// In-memory test [`WorkerQueueBackend`] mirroring Postgres `ou_jobs` semantics for unit
/// and integration tests (production workers run on [`ou_jobs::PgJobQueue`]):
/// priority ordering, active `idempotency_key` partial unique constraint, lease expiry,
/// exponential retry backoff, dead-letter queue, `move_to_delayed`, startup failed-job
/// retention (`AuditLogWrite`), and KEDA backlog accounting.
#[derive(Debug, Default)]
pub struct InMemoryQueueBackend {
    pub(crate) next_id: AtomicI64,
    pub(crate) jobs: Mutex<HashMap<i64, InMemoryJobRow>>,
    pub(crate) dead_letters: Mutex<Vec<InMemoryJobRow>>,
    pub(crate) failures: Mutex<Vec<(i64, JobFailure)>>,
    pub(crate) fail_backlog_reads: AtomicBool,
    pub(crate) fail_enqueues: AtomicBool,
    /// Those who asked to hear of queued jobs ([`WorkerQueueBackend::job_wakeups`]).
    pub(crate) told: Mutex<Vec<mpsc::Sender<String>>>,
}

impl InMemoryQueueBackend {
    /// Creates an empty in-memory queue backend.
    pub fn new() -> Self {
        Self {
            next_id: AtomicI64::new(1),
            jobs: Mutex::new(HashMap::new()),
            dead_letters: Mutex::new(Vec::new()),
            failures: Mutex::new(Vec::new()),
            fail_backlog_reads: AtomicBool::new(false),
            fail_enqueues: AtomicBool::new(false),
            told: Mutex::new(Vec::new()),
        }
    }

    /// Keeps the run due at `due_at`, as the queue in PostgreSQL does.
    fn queue_due_run(
        &self,
        queue: QueueName,
        job_name: &str,
        due_at: DateTime<Utc>,
        is_late: bool,
    ) -> bool {
        let key = due_run_key(job_name, due_at);
        let has_passed = due_at <= Utc::now();
        let mut guard = self.jobs.lock();
        let is_known = |j: &InMemoryJobRow| {
            let is_active = matches!(
                j.status,
                InMemoryJobStatus::Queued | InMemoryJobStatus::Running
            );
            j.queue == queue.as_str()
                && j.idempotency_key.as_deref() == Some(&key)
                && (is_active || has_passed)
        };
        if guard.values().any(is_known) {
            return false;
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        guard.insert(
            id,
            InMemoryJobRow {
                id,
                queue: queue.as_str().to_string(),
                payload: due_run_payload(job_name, due_at, is_late),
                status: InMemoryJobStatus::Queued,
                priority: 0,
                attempts: 0,
                max_attempts: queue.policy().retry.max_attempts,
                idempotency_key: Some(key),
                available_at: due_at,
                locked_by: None,
                lease_expires_at: None,
                last_error: None,
            },
        );
        true
    }

    /// The next job of `raw_queue`, claimed; where `most_bytes` is given, of those whose data
    /// takes no more; where `max_per_project` is given, skipping any project that already holds
    /// that many running jobs on `raw_queue`. Of the checks of telemetry monitors it is then one of
    /// the project that runs the fewest.
    fn claim(
        &self,
        raw_queue: &str,
        worker_id: &str,
        lease: Duration,
        most_bytes: Option<usize>,
        max_per_project: Option<usize>,
    ) -> Option<ClaimedJob> {
        let now = Utc::now();
        let mut guard = self.jobs.lock();
        let running_by_project: HashMap<String, usize> = if max_per_project.is_some() {
            let mut counts: HashMap<String, usize> = HashMap::new();
            for row in guard
                .values()
                .filter(|j| j.queue == raw_queue && j.status == InMemoryJobStatus::Running)
            {
                if let Some(pid) = row
                    .payload
                    .pointer("/data/projectId")
                    .and_then(Value::as_str)
                {
                    *counts.entry(pid.to_ascii_lowercase()).or_insert(0) += 1;
                }
            }
            counts
        } else {
            HashMap::new()
        };
        let running_of = |job: &InMemoryJobRow| {
            let project = job.payload.pointer("/data/projectId");
            let project = project.and_then(Value::as_str).map(str::to_ascii_lowercase);
            let running = project.and_then(|project| running_by_project.get(&project));
            running.copied().unwrap_or(0)
        };
        let fewest_first = raw_queue == QueueName::TelemetryMonitorEvaluation.as_str();
        let id = guard
            .values()
            .filter(|j| {
                j.queue == raw_queue
                    && j.status == InMemoryJobStatus::Queued
                    && j.available_at <= now
                    && most_bytes.is_none_or(|most| json_memory(&j.payload) <= most)
                    && max_per_project.is_none_or(|cap| running_of(j) < cap)
            })
            // Highest priority first, then the longest due, then the oldest.
            .min_by_key(|j| {
                let running = if fewest_first { running_of(j) } else { 0 };
                let order = (std::cmp::Reverse(j.priority), j.available_at, j.id);
                (running, order)
            })?
            .id;

        let lease_ms = i64::try_from(lease.as_millis().max(1)).unwrap_or(60_000);
        let expires_at = now + ChronoDuration::milliseconds(lease_ms);

        let row = guard.get_mut(&id)?;
        row.status = InMemoryJobStatus::Running;
        row.locked_by = Some(worker_id.to_string());
        row.lease_expires_at = Some(expires_at);
        row.attempts += 1;

        Some(ClaimedJob {
            id: row.id,
            queue: row.queue.clone(),
            payload: row.payload.clone(),
            attempts: row.attempts,
            max_attempts: row.max_attempts,
            lease_expires_at: expires_at,
            priority: row.priority,
            idempotency_key: row.idempotency_key.clone(),
            created_at: None,
            available_at: Some(row.available_at),
            processed_at: Some(now),
        })
    }

    /// Simulates a queue error when a job is enqueued, for tests of what a caller does when
    /// the queue refuses.
    pub fn set_fail_enqueues(&self, fail: bool) {
        self.fail_enqueues.store(fail, Ordering::SeqCst);
    }

    /// Simulates a queue error when reading a queue's backlog (`backlog_size`, for HTTP 500
    /// testing) or the queues' sizes (`queue_sizes`).
    pub fn set_fail_backlog_reads(&self, fail: bool) {
        self.fail_backlog_reads.store(fail, Ordering::SeqCst);
    }

    /// Inserts a pre-existing dead-letter job (useful for testing startup purge retention).
    pub fn seed_dead_letter(
        &self,
        queue: QueueName,
        payload: Value,
        error: impl Into<String>,
    ) -> i64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let row = InMemoryJobRow {
            id,
            queue: queue.as_str().to_string(),
            payload,
            status: InMemoryJobStatus::DeadLetter,
            priority: 0,
            attempts: 3,
            max_attempts: 3,
            idempotency_key: None,
            available_at: Utc::now(),
            locked_by: None,
            lease_expires_at: None,
            last_error: Some(error.into()),
        };
        self.jobs.lock().insert(id, row.clone());
        self.dead_letters.lock().push(row);
        id
    }

    /// Expires a running job's lease immediately (for crash-recovery tests).
    pub fn expire_lease_now(&self, job_id: i64) {
        if let Some(row) = self.jobs.lock().get_mut(&job_id) {
            row.lease_expires_at = Some(Utc::now() - ChronoDuration::seconds(5));
        }
    }

    /// Makes a queued job due now, as its time coming would (for tests of
    /// runs queued ahead of their time, which then need not wait for it).
    pub fn make_due_now(&self, job_id: i64) {
        self.jobs
            .lock()
            .entry(job_id)
            .and_modify(|row| row.available_at = Utc::now());
    }

    /// Returns a snapshot of a job by ID.
    pub fn get_job(&self, job_id: i64) -> Option<InMemoryJobRow> {
        self.jobs.lock().get(&job_id).cloned()
    }

    /// Returns all jobs currently stored on `queue`.
    pub fn jobs_in_queue(&self, queue: QueueName) -> Vec<InMemoryJobRow> {
        self.jobs
            .lock()
            .values()
            .filter(|j| j.queue == queue.as_str())
            .cloned()
            .collect()
    }

    /// Returns all dead-lettered rows across queues.
    pub fn dead_letters(&self) -> Vec<InMemoryJobRow> {
        self.dead_letters.lock().clone()
    }

    /// What each failed attempt left ([`WorkerQueueBackend::fail`]), with its
    /// job's id, in the order they failed.
    pub fn failures(&self) -> Vec<(i64, JobFailure)> {
        self.failures.lock().clone()
    }
}

#[async_trait]
impl WorkerQueueBackend for InMemoryQueueBackend {
    async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, WorkerError> {
        if self.fail_enqueues.load(Ordering::SeqCst) {
            return Err(WorkerError::Queue("simulated enqueue failure".to_string()));
        }
        let mut guard = self.jobs.lock();
        if let Some(idem) = &job.idempotency_key {
            let duplicate = guard.values().any(|existing| {
                existing.queue == job.queue
                    && existing.idempotency_key.as_deref() == Some(idem.as_str())
                    && matches!(
                        existing.status,
                        InMemoryJobStatus::Queued | InMemoryJobStatus::Running
                    )
            });
            if duplicate {
                return Ok(None);
            }
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let delay_ms = i64::try_from(job.delay.as_millis()).unwrap_or(0);
        guard.insert(
            id,
            InMemoryJobRow {
                id,
                queue: job.queue.clone(),
                payload: job.payload.clone(),
                status: InMemoryJobStatus::Queued,
                priority: job.priority,
                attempts: 0,
                max_attempts: job.max_attempts.max(1),
                idempotency_key: job.idempotency_key.clone(),
                available_at: Utc::now() + ChronoDuration::milliseconds(delay_ms),
                locked_by: None,
                lease_expires_at: None,
                last_error: None,
            },
        );
        drop(guard);
        self.told.lock().retain(|heard| {
            !matches!(
                heard.try_send(job.queue.clone()),
                Err(TrySendError::Closed(_))
            )
        });
        Ok(Some(id))
    }

    async fn claim_next(
        &self,
        queue: QueueName,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        self.claim_raw_next(queue.as_str(), worker_id, lease).await
    }

    async fn claim_next_capped(
        &self,
        queue: QueueName,
        worker_id: &str,
        lease: Duration,
        max_per_project: usize,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        Ok(self.claim(
            queue.as_str(),
            worker_id,
            lease,
            None,
            Some(max_per_project.max(1)),
        ))
    }

    async fn claim_raw_next(
        &self,
        raw_queue: &str,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        Ok(self.claim(raw_queue, worker_id, lease, None, None))
    }

    async fn claim_raw_next_small(
        &self,
        raw_queue: &str,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        Ok(self.claim(raw_queue, worker_id, lease, Some(SMALL_JOB_BYTES), None))
    }

    async fn claim_raw_next_small_capped(
        &self,
        raw_queue: &str,
        worker_id: &str,
        lease: Duration,
        max_per_project: usize,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        Ok(self.claim(
            raw_queue,
            worker_id,
            lease,
            Some(SMALL_JOB_BYTES),
            Some(max_per_project.max(1)),
        ))
    }

    async fn ack(&self, job_id: i64, worker_id: &str) -> Result<bool, WorkerError> {
        let mut guard = self.jobs.lock();
        let Some(row) = guard.get_mut(&job_id) else {
            return Ok(false);
        };
        if row.status != InMemoryJobStatus::Running || row.locked_by.as_deref() != Some(worker_id) {
            return Ok(false);
        }
        row.status = InMemoryJobStatus::Completed;
        row.locked_by = None;
        row.lease_expires_at = None;
        Ok(true)
    }

    async fn nack(
        &self,
        job_id: i64,
        worker_id: &str,
        error_msg: &str,
        base_backoff: Duration,
        max_backoff: Duration,
    ) -> Result<NackOutcome, WorkerError> {
        let mut guard = self.jobs.lock();
        let Some(row) = guard.get_mut(&job_id) else {
            return Err(WorkerError::Queue(format!("job {job_id} not found")));
        };
        if row.status != InMemoryJobStatus::Running || row.locked_by.as_deref() != Some(worker_id) {
            return Err(WorkerError::Queue(format!(
                "job {job_id} not owned by worker {worker_id}"
            )));
        }

        row.last_error = Some(error_msg.to_string());
        row.locked_by = None;
        row.lease_expires_at = None;

        if row.attempts >= row.max_attempts {
            row.status = InMemoryJobStatus::DeadLetter;
            self.dead_letters.lock().push(row.clone());
            return Ok(NackOutcome::DeadLettered);
        }

        let retry_delay = retry_backoff_for_attempt(base_backoff, max_backoff, row.attempts);
        let delay_ms = i64::try_from(retry_delay.as_millis()).unwrap_or(0);
        row.status = InMemoryJobStatus::Queued;
        row.available_at = Utc::now() + ChronoDuration::milliseconds(delay_ms);
        Ok(NackOutcome::ScheduledRetry { retry_delay })
    }

    async fn fail(
        &self,
        job_id: i64,
        worker_id: &str,
        failure: &JobFailure,
        base_backoff: Duration,
        max_backoff: Duration,
    ) -> Result<NackOutcome, WorkerError> {
        let outcome = self
            .nack(
                job_id,
                worker_id,
                &failure.reason,
                base_backoff,
                max_backoff,
            )
            .await?;
        self.failures.lock().push((job_id, failure.clone()));
        Ok(outcome)
    }

    async fn move_to_delayed(
        &self,
        job_id: i64,
        worker_id: &str,
        delay: Duration,
    ) -> Result<bool, WorkerError> {
        let mut guard = self.jobs.lock();
        let Some(row) = guard.get_mut(&job_id) else {
            return Ok(false);
        };
        if row.status != InMemoryJobStatus::Running || row.locked_by.as_deref() != Some(worker_id) {
            return Ok(false);
        }
        let delay_ms = i64::try_from(delay.as_millis().max(1)).unwrap_or(5_000);
        row.status = InMemoryJobStatus::Queued;
        row.locked_by = None;
        row.lease_expires_at = None;
        row.attempts = row.attempts.saturating_sub(1);
        row.available_at = Utc::now() + ChronoDuration::milliseconds(delay_ms);
        Ok(true)
    }

    async fn backlog_size(&self, queue: QueueName) -> Result<u64, WorkerError> {
        if self.fail_backlog_reads.load(Ordering::SeqCst) {
            return Err(WorkerError::Queue(
                "simulated backlog query failure".to_string(),
            ));
        }
        let now = Utc::now();
        let guard = self.jobs.lock();
        let count = guard
            .values()
            .filter(|j| j.queue == queue.as_str() && j.status == InMemoryJobStatus::Queued)
            .filter(|j| !waits_for_its_due_time(j.idempotency_key.as_deref(), j.available_at, now))
            .count();
        Ok(u64::try_from(count).unwrap_or(0))
    }

    async fn pending_due_run_keys(
        &self,
        queue: QueueName,
        keys: &[String],
    ) -> Result<HashSet<String>, WorkerError> {
        if keys.is_empty() {
            return Ok(HashSet::new());
        }
        if self.fail_backlog_reads.load(Ordering::SeqCst) {
            return Err(WorkerError::Queue(
                "simulated pending due run query failure".to_string(),
            ));
        }
        let wanted: HashSet<&str> = keys.iter().map(String::as_str).collect();
        let guard = self.jobs.lock();
        let pending = guard
            .values()
            .filter(|j| j.queue == queue.as_str() && j.status == InMemoryJobStatus::Queued)
            .filter_map(|j| j.idempotency_key.as_deref())
            .filter(|k| wanted.contains(*k))
            .map(ToString::to_string)
            .collect();
        Ok(pending)
    }

    async fn queue_sizes(&self) -> Result<BTreeMap<String, QueueSizes>, WorkerError> {
        if self.fail_backlog_reads.load(Ordering::SeqCst) {
            return Err(WorkerError::Queue(
                "simulated backlog query failure".to_string(),
            ));
        }
        let now = Utc::now();
        let mut sizes: BTreeMap<String, QueueSizes> = BTreeMap::new();
        for job in self.jobs.lock().values() {
            if job.status == InMemoryJobStatus::Completed {
                continue;
            }
            let scheduled =
                waits_for_its_due_time(job.idempotency_key.as_deref(), job.available_at, now);
            let size = sizes.entry(job.queue.clone()).or_default();
            match job.status {
                InMemoryJobStatus::Queued if job.available_at <= now => size.waiting += 1,
                InMemoryJobStatus::Queued if scheduled => size.scheduled += 1,
                InMemoryJobStatus::Queued => size.delayed += 1,
                InMemoryJobStatus::Running => size.active += 1,
                InMemoryJobStatus::DeadLetter => size.failed += 1,
                InMemoryJobStatus::Completed => {}
            }
        }
        Ok(sizes)
    }

    async fn purge_startup_failed_jobs(&self, queue: QueueName) -> Result<u64, WorkerError> {
        if queue.keeps_failed_jobs_on_startup() {
            return Ok(0);
        }
        let mut guard = self.jobs.lock();
        let before = guard.len();
        guard.retain(|_, row| {
            !(row.queue == queue.as_str() && row.status == InMemoryJobStatus::DeadLetter)
        });
        let removed = before.saturating_sub(guard.len());
        self.dead_letters
            .lock()
            .retain(|row| row.queue != queue.as_str());
        Ok(u64::try_from(removed).unwrap_or(0))
    }

    async fn renew_lease(
        &self,
        job_id: i64,
        worker_id: &str,
        lease: Duration,
    ) -> Result<bool, WorkerError> {
        let mut guard = self.jobs.lock();
        let held = guard.get_mut(&job_id).filter(|row| {
            row.status == InMemoryJobStatus::Running && row.locked_by.as_deref() == Some(worker_id)
        });
        let lease_ms = i64::try_from(lease.as_millis()).unwrap_or(i64::MAX);
        Ok(held
            .map(|row| {
                row.lease_expires_at = Some(Utc::now() + ChronoDuration::milliseconds(lease_ms))
            })
            .is_some())
    }

    async fn now(&self) -> Result<DateTime<Utc>, WorkerError> {
        Ok(Utc::now())
    }

    async fn next_due_at(&self, queue: QueueName) -> Result<Option<DateTime<Utc>>, WorkerError> {
        Ok(self
            .jobs
            .lock()
            .values()
            .filter(|j| j.queue == queue.as_str() && j.status == InMemoryJobStatus::Queued)
            .map(|j| j.available_at)
            .min())
    }

    async fn enqueue_due_run(
        &self,
        queue: QueueName,
        job_name: &str,
        due_at: DateTime<Utc>,
    ) -> Result<bool, WorkerError> {
        Ok(self.queue_due_run(queue, job_name, due_at, false))
    }

    async fn enqueue_late_run(
        &self,
        queue: QueueName,
        job_name: &str,
        due_at: DateTime<Utc>,
    ) -> Result<bool, WorkerError> {
        Ok(self.queue_due_run(queue, job_name, due_at, true))
    }

    async fn reclaim_stalled(
        &self,
        queue: QueueName,
        max_stalled_count: u32,
    ) -> Result<Vec<StalledJob>, WorkerError> {
        self.reclaim_raw_stalled(queue.as_str(), max_stalled_count)
            .await
    }

    async fn trim_finished(
        &self,
        queue: QueueName,
        retention: &QueueRetention,
    ) -> Result<u64, WorkerError> {
        self.trim_raw_finished(queue.as_str(), retention).await
    }

    async fn reclaim_raw_stalled(
        &self,
        raw_queue: &str,
        max_stalled_count: u32,
    ) -> Result<Vec<StalledJob>, WorkerError> {
        let now = Utc::now();
        let mut guard = self.jobs.lock();
        let mut stalled = BTreeMap::new();
        let lapsed = guard.values_mut().filter(|row| {
            row.queue == raw_queue
                && row.status == InMemoryJobStatus::Running
                && row.lease_expires_at.is_some_and(|at| at < now)
        });
        for row in lapsed {
            let count = stalled_count(&row.payload).saturating_add(1);
            row.payload["stalledCounter"] = json!(count);
            row.locked_by = None;
            row.lease_expires_at = None;
            let failed = count > i64::from(max_stalled_count);
            if failed {
                row.status = InMemoryJobStatus::DeadLetter;
                row.last_error = Some(STALLED_TOO_OFTEN.to_string());
                self.dead_letters.lock().push(row.clone());
            } else {
                row.status = InMemoryJobStatus::Queued;
                row.attempts = row.attempts.saturating_sub(1).max(0);
                row.available_at = now;
            }
            let job = StalledJob {
                id: row.id,
                job_name: job_name_of(&row.payload),
                failed,
            };
            stalled.insert(row.id, job);
        }
        Ok(stalled.into_values().collect())
    }

    async fn trim_raw_finished(
        &self,
        raw_queue: &str,
        retention: &QueueRetention,
    ) -> Result<u64, WorkerError> {
        let mut guard = self.jobs.lock();
        let mut doomed = Vec::new();
        for (status, keep) in [
            (InMemoryJobStatus::Completed, retention.keep_completed_count),
            (InMemoryJobStatus::DeadLetter, retention.keep_failed_count),
        ] {
            let mut ids: Vec<i64> = guard
                .values()
                .filter(|j| j.queue == raw_queue && j.status == status)
                .map(|j| j.id)
                .collect();
            ids.sort_unstable_by(|a, b| b.cmp(a));
            doomed.extend(
                ids.into_iter()
                    .skip(usize::try_from(keep).unwrap_or(usize::MAX)),
            );
        }
        for id in &doomed {
            guard.remove(id);
        }
        Ok(u64::try_from(doomed.len()).unwrap_or(u64::MAX))
    }

    async fn job_wakeups(&self) -> Option<mpsc::Receiver<String>> {
        let (heard, wakeups) = mpsc::channel(job_wakeups::WAKEUPS_KEPT);
        self.told.lock().push(heard);
        Some(wakeups)
    }
}

/// The name of the job `payload` runs.
fn job_name_of(payload: &Value) -> String {
    payload
        .get("jobName")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or("unknown")
        .to_string()
}

/// How often the job `payload` runs stalled.
fn stalled_count(payload: &Value) -> i64 {
    payload
        .get("stalledCounter")
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

/// A scheduled run queued ahead of its due time: a repeatable job's next run
/// waiting in BullMQ, which Node's backlog leaves out.
fn waits_for_its_due_time(
    idempotency_key: Option<&str>,
    available_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> bool {
    available_at > now && idempotency_key.is_some_and(|key| key.starts_with("repeat:"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn record_created_follow_up_caps_running_jobs_per_project(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            QueueName::RecordCreatedFollowUp.max_per_project_for(20),
            Some(5)
        );
        assert_eq!(
            QueueName::RecordCreatedFollowUp.max_per_project_for(1),
            Some(1)
        );
        assert_eq!(QueueName::Worker.max_per_project_for(20), None);

        let backend = InMemoryQueueBackend::new();
        for seq in 0..4 {
            backend
                .enqueue(&EnqueueJob::new(
                    QueueName::RecordCreatedFollowUp.as_str(),
                    json!({
                        "jobName": "RecordStateChangeFollowUp",
                        "data": { "projectId": "proj-a", "seq": seq }
                    }),
                ))
                .await?;
        }
        backend
            .enqueue(&EnqueueJob::new(
                QueueName::RecordCreatedFollowUp.as_str(),
                json!({
                    "jobName": "RecordStateChangeFollowUp",
                    "data": { "projectId": "proj-b", "seq": 0 }
                }),
            ))
            .await?;

        let lease = Duration::from_secs(30);
        let pid = |job: &ClaimedJob| {
            job.payload
                .pointer("/data/projectId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };

        let a1 = backend
            .claim_next_capped(QueueName::RecordCreatedFollowUp, "w1", lease, 2)
            .await?
            .ok_or("a1")?;
        let a2 = backend
            .claim_next_capped(QueueName::RecordCreatedFollowUp, "w1", lease, 2)
            .await?
            .ok_or("a2")?;
        assert_eq!(pid(&a1), "proj-a");
        assert_eq!(pid(&a2), "proj-a");

        // Project A is at its cap of 2: the next claim skips Project A and runs Project B.
        let b1 = backend
            .claim_next_capped(QueueName::RecordCreatedFollowUp, "w1", lease, 2)
            .await?
            .ok_or("b1")?;
        assert_eq!(pid(&b1), "proj-b");

        // No other project has queued work; Project A waits until one of its slots finishes.
        assert!(backend
            .claim_next_capped(QueueName::RecordCreatedFollowUp, "w1", lease, 2)
            .await?
            .is_none());

        assert!(backend.ack(a1.id, "w1").await?);
        let a3 = backend
            .claim_next_capped(QueueName::RecordCreatedFollowUp, "w1", lease, 2)
            .await?
            .ok_or("a3")?;
        assert_eq!(pid(&a3), "proj-a");
        Ok(())
    }
}
