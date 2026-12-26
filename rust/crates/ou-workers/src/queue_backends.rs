//! WorkerQueueBackend trait and PostgreSQL / in-memory queue backend implementations.

use super::*;
use crate::driver::{due_run_payload, job_name_of, stalled_count, STALLED_TOO_OFTEN};
use crate::job_wakeups;
use crate::owner_dispatch::{OwnerDispatchError, OwnerJobEnqueuer};
use crate::queues::{QueueName, QueueRetention, MAX_JOBS_PER_BULK_ADD};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::json_memory;
use ou_jobs::{
    is_waiting_dedup_unique_violation, retry_backoff_for_attempt, ClaimedJob, EnqueueJob, JobError,
    JobFailure, NackOutcome, PgJobQueue, JOBS_NOTIFY_CHANNEL,
};
use ou_runtime::app_metrics::worker::QueueSizes;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::{self, error::TrySendError};

/// How long one statement of the loops that take jobs and queue the next runs may take: longer
/// than the server's pool waits for PostgreSQL (35 seconds, and 5 to stop the statement), and
/// a limit too where an installation has set that one aside. Nothing may hold those loops up
/// for ever (#17633).
pub(crate) const STATEMENT_LIMIT: Duration = Duration::from_secs(45);

/// How long the database has for what must not wait long: the renewal of a lease, how a job
/// ended and what its clock says. Then it is asked again, over another connection.
pub(crate) const QUICK_ANSWER_LIMIT: Duration = Duration::from_secs(10);

/// How much memory the data of a small job takes at most, for the queue in memory. PostgreSQL's
/// goes by what it stores.
const SMALL_JOB_BYTES: usize = 256 * 1024;

/// How soon a lease whose renewal got no answer is renewed again.
pub(crate) const RENEWED_AGAIN_AFTER: Duration = Duration::from_secs(1);

/// What `asked` answers, or [`WorkerError::Unanswered`] once it has taken `limit`.
pub(crate) async fn answered_within<T>(
    limit: Duration,
    asked: impl Future<Output = Result<T, WorkerError>>,
) -> Result<T, WorkerError> {
    match tokio::time::timeout(limit, asked).await {
        Ok(answer) => answer,
        Err(_) => Err(WorkerError::Unanswered(format!(
            "the database gave no answer within {} seconds",
            limit.as_secs()
        ))),
    }
}

// ============================================================================
// WorkerQueueBackend trait + PgQueueBackend + InMemoryQueueBackend
// ============================================================================

/// Durable background job queue abstraction backed by Postgres `ou_jobs` (or in-memory for tests).
#[async_trait]
pub trait WorkerQueueBackend: Send + Sync + fmt::Debug {
    /// Enqueues a single job; returns `Ok(None)` if deduplicated by an active `idempotency_key`.
    async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, WorkerError>;

    /// Enqueues `jobs` in as few round trips as the backend can, as BullMQ's `addBulk` added
    /// them in one: one statement on PostgreSQL. Answers how many it took; a job whose
    /// `idempotency_key` an active job of its queue holds is left out.
    async fn enqueue_all(&self, jobs: &[EnqueueJob]) -> Result<u64, WorkerError> {
        let mut taken = 0_u64;
        for job in jobs {
            if self.enqueue(job).await?.is_some() {
                taken += 1;
            }
        }
        Ok(taken)
    }

    /// Enqueues multiple jobs in batches capped at [`MAX_JOBS_PER_BULK_ADD`].
    async fn enqueue_bulk(&self, jobs: &[EnqueueJob]) -> Result<Vec<Option<i64>>, WorkerError> {
        let mut results = Vec::with_capacity(jobs.len());
        for chunk in jobs.chunks(MAX_JOBS_PER_BULK_ADD) {
            for job in chunk {
                results.push(self.enqueue(job).await?);
            }
        }
        Ok(results)
    }

    /// Atomically claims the highest-priority ready job on `queue`.
    async fn claim_next(
        &self,
        queue: QueueName,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError>;

    /// Atomically claims the highest-priority ready job on an arbitrary raw
    /// `ou_jobs.queue` partition name (e.g. `"probe-offline-report"`).
    async fn claim_raw_next(
        &self,
        _raw_queue: &str,
        _worker_id: &str,
        _lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        Ok(None)
    }

    /// [`Self::claim_raw_next`] of the jobs that carry little data: those that carry much stay in
    /// the queue. A backend that does not know how much claims any.
    async fn claim_raw_next_small(
        &self,
        raw_queue: &str,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        self.claim_raw_next(raw_queue, worker_id, lease).await
    }

    /// Acknowledges completion of a claimed job.
    async fn ack(&self, job_id: i64, worker_id: &str) -> Result<bool, WorkerError>;

    /// Fails a claimed job (schedules retry backoff or moves to dead-letter queue).
    async fn nack(
        &self,
        job_id: i64,
        worker_id: &str,
        error_msg: &str,
        base_backoff: Duration,
        max_backoff: Duration,
    ) -> Result<NackOutcome, WorkerError>;

    /// Fails a claimed job as [`Self::nack`] does, keeping what its attempt
    /// left for the failed-job view ([`JobFailure`]); a backend that keeps
    /// nothing more keeps its reason.
    async fn fail(
        &self,
        job_id: i64,
        worker_id: &str,
        failure: &JobFailure,
        base_backoff: Duration,
        max_backoff: Duration,
    ) -> Result<NackOutcome, WorkerError> {
        self.nack(
            job_id,
            worker_id,
            &failure.reason,
            base_backoff,
            max_backoff,
        )
        .await
    }

    /// Moves a claimed job back to queued state with `delay` WITHOUT consuming an attempt
    /// (used for unknown one-off jobs during rolling upgrades).
    async fn move_to_delayed(
        &self,
        job_id: i64,
        worker_id: &str,
        delay: Duration,
    ) -> Result<bool, WorkerError>;

    /// Returns waiting + delayed backlog count for `queue`, STRICTLY excluding active/running jobs.
    async fn backlog_size(&self, queue: QueueName) -> Result<u64, WorkerError>;

    /// Returns the subset of scheduled-run `idempotency_key`s in `keys` that are still
    /// waiting in `'queued'` status on `queue` (`#16585`). Used by the HA cron scheduler
    /// so unrelated jobs or delayed retries on `queue` never starve due cron schedules.
    async fn pending_due_run_keys(
        &self,
        queue: QueueName,
        keys: &[String],
    ) -> Result<HashSet<String>, WorkerError> {
        let _ = (queue, keys);
        Ok(HashSet::new())
    }

    /// How many jobs each `ou_jobs.queue` partition holds now, by the states of the Monitor
    /// OneUptime page's `queue.size`, as Node's `readQueueStats` counted a BullMQ queue's: a
    /// scheduled job's next run queued ahead of its time is `scheduled`, not `delayed`. A
    /// partition with no job in any of those states is left out.
    async fn queue_sizes(&self) -> Result<BTreeMap<String, QueueSizes>, WorkerError>;

    /// Purges failed/dead-lettered rows on startup UNLESS `queue.keeps_failed_jobs_on_startup()` is `true`
    /// (`AuditLogWrite` NEVER purges failed jobs on startup).
    async fn purge_startup_failed_jobs(&self, queue: QueueName) -> Result<u64, WorkerError>;

    /// Reclaims jobs whose worker lease expired.
    async fn reclaim_expired_leases(&self, queue: QueueName) -> Result<u64, WorkerError>;

    /// Extends the lease `worker_id` holds on claimed job `job_id` to `lease`
    /// from now, as BullMQ renews a running job's lock: `false` once the job
    /// is no longer its own.
    async fn renew_lease(
        &self,
        job_id: i64,
        worker_id: &str,
        lease: Duration,
    ) -> Result<bool, WorkerError>;

    /// The time by the queue's own clock, the one its jobs fall due by.
    async fn now(&self) -> Result<DateTime<Utc>, WorkerError>;

    /// When the next job queued on `queue` falls due, if one is queued.
    async fn next_due_at(&self, queue: QueueName) -> Result<Option<DateTime<Utc>>, WorkerError>;

    /// Queues the run of scheduled job `job_name` due at `due_at` on `queue`
    /// once, however many replicas ask: `false` when a run of it due then
    /// is, or was, queued. A run whose time has passed is due at once.
    async fn enqueue_due_run(
        &self,
        queue: QueueName,
        job_name: &str,
        due_at: DateTime<Utc>,
    ) -> Result<bool, WorkerError>;

    /// Queues the run of `job_name` that was due at `due_at`, a time gone by, once, and says to
    /// the job that it is late.
    async fn enqueue_late_run(
        &self,
        queue: QueueName,
        job_name: &str,
        due_at: DateTime<Utc>,
    ) -> Result<bool, WorkerError>;

    /// Takes back the jobs on `queue` whose worker stopped renewing their
    /// lease (BullMQ's stalled-job check): each goes back to the queue, the
    /// attempt it stalled in not counted, until it has stalled more than
    /// `max_stalled_count` times; then it fails.
    async fn reclaim_stalled(
        &self,
        queue: QueueName,
        max_stalled_count: u32,
    ) -> Result<Vec<StalledJob>, WorkerError>;

    /// Removes `queue`'s finished jobs beyond what `retention` keeps (the
    /// queue's `removeOnComplete` and `removeOnFail`): how many went.
    async fn trim_finished(
        &self,
        queue: QueueName,
        retention: &QueueRetention,
    ) -> Result<u64, WorkerError>;

    /// Takes back stalled running jobs on raw `ou_jobs.queue` partition `raw_queue`.
    async fn reclaim_raw_stalled(
        &self,
        _raw_queue: &str,
        _max_stalled_count: u32,
    ) -> Result<Vec<StalledJob>, WorkerError> {
        Ok(Vec::new())
    }

    /// Trims finished and dead-letter rows on raw `ou_jobs.queue` partition `raw_queue`.
    async fn trim_raw_finished(
        &self,
        _raw_queue: &str,
        _retention: &QueueRetention,
    ) -> Result<u64, WorkerError> {
        Ok(0)
    }

    /// Queues a job for each list of raw partition `raw_queue` that has items and no job left to
    /// work them ([`PgJobQueue::queue_lists_left`]): how many.
    async fn queue_lists_left(&self, _raw_queue: &str) -> Result<u64, WorkerError> {
        Ok(0)
    }

    /// The names of the queues jobs are queued on from now on, as they are
    /// queued; `None` where the backend cannot say.
    async fn job_wakeups(&self) -> Option<mpsc::Receiver<String>>;
}

/// The idempotency key of scheduled job `job_name`'s run due at `due_at`, as
/// BullMQ names a repeatable job's run by its due time.
pub fn due_run_key(job_name: &str, due_at: DateTime<Utc>) -> String {
    format!("repeat:{job_name}:{}", due_at.timestamp_millis())
}

/// A scheduled run queued ahead of its due time: a repeatable job's next run
/// waiting in BullMQ, which Node's backlog leaves out.
pub(crate) fn waits_for_its_due_time(
    idempotency_key: Option<&str>,
    available_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> bool {
    available_at > now && idempotency_key.is_some_and(|key| key.starts_with("repeat:"))
}

/// PostgreSQL [`WorkerQueueBackend`] built directly on `ou_jobs::PgJobQueue`.
#[derive(Debug, Clone)]
pub struct PgQueueBackend {
    pub(crate) pool: PgPool,
    pub(crate) inner: PgJobQueue,
    /// Where new jobs are heard of, if not on `pool`.
    session: Option<PgPool>,
}

impl PgQueueBackend {
    /// Wraps an existing Postgres pool and `ou_jobs::PgJobQueue`.
    pub fn new(pool: PgPool) -> Self {
        let inner = PgJobQueue::new(pool.clone());
        Self {
            pool,
            inner,
            session: None,
        }
    }

    /// Hears of new jobs on `session`, whose connections each stay one session, where the
    /// server's own pool goes through a pooler that may not keep them (#17260).
    pub fn hearing_on(mut self, session: Option<PgPool>) -> Self {
        self.session = session;
        self
    }

    /// Ensures the queue's tables exist ([`PgJobQueue::ensure_schema`]).
    pub async fn ensure_schema(&self) -> Result<(), WorkerError> {
        self.inner
            .ensure_schema()
            .await
            .map_err(|e| WorkerError::Queue(e.to_string()))
    }
}

#[async_trait]
impl WorkerQueueBackend for PgQueueBackend {
    async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, WorkerError> {
        self.inner
            .enqueue(job)
            .await
            .map_err(|e| WorkerError::Queue(e.to_string()))
    }

    async fn enqueue_all(&self, jobs: &[EnqueueJob]) -> Result<u64, WorkerError> {
        self.inner
            .enqueue_many(jobs)
            .await
            .map_err(|e| WorkerError::Queue(e.to_string()))
    }

    async fn claim_next(
        &self,
        queue: QueueName,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        self.inner
            .claim_next(queue.as_str(), worker_id, lease)
            .await
            .map_err(|e| WorkerError::Queue(e.to_string()))
    }

    async fn claim_raw_next(
        &self,
        raw_queue: &str,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        self.inner
            .claim_next(raw_queue, worker_id, lease)
            .await
            .map_err(|e| WorkerError::Queue(e.to_string()))
    }

    async fn claim_raw_next_small(
        &self,
        raw_queue: &str,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        self.inner
            .claim_next_small(raw_queue, worker_id, lease)
            .await
            .map_err(|e| WorkerError::Queue(e.to_string()))
    }

    async fn ack(&self, job_id: i64, worker_id: &str) -> Result<bool, WorkerError> {
        self.inner
            .ack(job_id, worker_id)
            .await
            .map_err(WorkerError::from)
    }

    async fn nack(
        &self,
        job_id: i64,
        worker_id: &str,
        error_msg: &str,
        base_backoff: Duration,
        max_backoff: Duration,
    ) -> Result<NackOutcome, WorkerError> {
        self.inner
            .nack(job_id, worker_id, error_msg, base_backoff, max_backoff)
            .await
            .map_err(WorkerError::from)
    }

    async fn fail(
        &self,
        job_id: i64,
        worker_id: &str,
        failure: &JobFailure,
        base_backoff: Duration,
        max_backoff: Duration,
    ) -> Result<NackOutcome, WorkerError> {
        self.inner
            .fail(job_id, worker_id, failure, base_backoff, max_backoff)
            .await
            .map_err(|error| match error {
                JobError::Sqlx(sqlx::Error::RowNotFound) => {
                    WorkerError::Queue(format!("job {job_id} is not this worker's any more"))
                }
                error => error.into(),
            })
    }

    async fn move_to_delayed(
        &self,
        job_id: i64,
        worker_id: &str,
        delay: Duration,
    ) -> Result<bool, WorkerError> {
        let delay_secs = delay.as_secs_f64().max(0.001);
        let attempt = sqlx::query(
            r#"WITH "target" AS (
                   SELECT "id",
                          ("waiting_dedup_key" IS NOT NULL AND EXISTS (
                              SELECT 1 FROM "ou_jobs" w
                              WHERE w."queue" = "ou_jobs"."queue"
                                AND w."waiting_dedup_key" = "ou_jobs"."waiting_dedup_key"
                                AND w."status" = 'queued'
                          )) AS "superseded"
                   FROM "ou_jobs"
                   WHERE "id" = $1 AND "status" = 'running' AND "locked_by" = $2
                   FOR UPDATE
               )
               UPDATE "ou_jobs" j
               SET "status" = CASE WHEN t."superseded" THEN 'completed' ELSE 'queued' END,
                   "locked_by" = NULL,
                   "lease_expires_at" = NULL,
                   "attempts" = CASE WHEN t."superseded" THEN j."attempts" ELSE GREATEST(0, j."attempts" - 1) END,
                   "available_at" = CASE WHEN t."superseded" THEN j."available_at" ELSE NOW() + make_interval(secs => $3) END,
                   "updated_at" = NOW()
               FROM "target" t
               WHERE j."id" = t."id"
               RETURNING j."queue", j."status""#,
        )
        .bind(job_id)
        .bind(worker_id)
        .bind(delay_secs)
        .fetch_optional(&self.pool)
        .await;

        let (moved, notify_queue): (bool, Option<String>) = match attempt {
            Ok(Some(row)) => {
                let status: String = row
                    .try_get("status")
                    .map_err(|e| WorkerError::Queue(e.to_string()))?;
                let queue: String = row
                    .try_get("queue")
                    .map_err(|e| WorkerError::Queue(e.to_string()))?;
                let notify = (status == "completed").then_some(queue);
                (true, notify)
            }
            Ok(None) => (false, None),
            Err(err) if is_waiting_dedup_unique_violation(&err) => {
                let retired = sqlx::query(
                    r#"UPDATE "ou_jobs"
                       SET "status" = 'completed',
                           "locked_by" = NULL,
                           "lease_expires_at" = NULL,
                           "updated_at" = NOW()
                       WHERE "id" = $1 AND "status" = 'running' AND "locked_by" = $2
                       RETURNING "queue""#,
                )
                .bind(job_id)
                .bind(worker_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| WorkerError::Queue(e.to_string()))?;
                match retired {
                    Some(row) => {
                        let queue: String = row
                            .try_get("queue")
                            .map_err(|e| WorkerError::Queue(e.to_string()))?;
                        (true, Some(queue))
                    }
                    None => (false, None),
                }
            }
            Err(err) => return Err(JobError::from(err).into()),
        };

        if let Some(queue) = notify_queue {
            let _ = sqlx::query("SELECT pg_notify($1, $2)")
                .bind(JOBS_NOTIFY_CHANNEL)
                .bind(&queue)
                .execute(&self.pool)
                .await;
        }
        Ok(moved)
    }

    async fn backlog_size(&self, queue: QueueName) -> Result<u64, WorkerError> {
        // Count waiting + delayed ('queued'), strictly excluding active ('running').
        // A scheduled run waiting for its due time is not backlog, as Node
        // leaves each repeatable job's next run out of it.
        let row = sqlx::query(
            r#"SELECT COUNT(*) AS "cnt"
               FROM "ou_jobs"
               WHERE "queue" = $1 AND "status" = 'queued'
                 AND NOT ("available_at" > NOW()
                          AND COALESCE(starts_with("idempotency_key", 'repeat:'), FALSE))"#,
        )
        .bind(queue.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(|e| WorkerError::Queue(e.to_string()))?;
        let count: i64 = row.try_get("cnt").unwrap_or(0);
        Ok(u64::try_from(count.max(0)).unwrap_or(0))
    }

    async fn pending_due_run_keys(
        &self,
        queue: QueueName,
        keys: &[String],
    ) -> Result<HashSet<String>, WorkerError> {
        if keys.is_empty() {
            return Ok(HashSet::new());
        }
        let rows: Vec<String> = sqlx::query_scalar(
            r#"SELECT "idempotency_key"
               FROM "ou_jobs"
               WHERE "queue" = $1
                 AND "status" = 'queued'
                 AND "idempotency_key" = ANY($2::text[])"#,
        )
        .bind(queue.as_str())
        .bind(keys)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| WorkerError::Queue(e.to_string()))?;
        Ok(rows.into_iter().collect())
    }

    async fn queue_sizes(&self) -> Result<BTreeMap<String, QueueSizes>, WorkerError> {
        // A scheduled run waiting for its due time is the scheduled job's next run, as BullMQ
        // kept a repeatable job's; once due it waits for a worker like any job.
        let rows = sqlx::query(
            r#"SELECT "queue",
                      COUNT(*) FILTER (WHERE "status" = 'queued' AND "available_at" <= NOW()) AS "waiting",
                      COUNT(*) FILTER (WHERE "status" = 'running') AS "active",
                      COUNT(*) FILTER (WHERE "status" = 'queued' AND "available_at" > NOW()
                                       AND NOT COALESCE(starts_with("idempotency_key", 'repeat:'), FALSE)) AS "delayed",
                      COUNT(*) FILTER (WHERE "status" = 'queued' AND "available_at" > NOW()
                                       AND COALESCE(starts_with("idempotency_key", 'repeat:'), FALSE)) AS "scheduled",
                      COUNT(*) FILTER (WHERE "status" = 'dead_letter') AS "failed"
               FROM "ou_jobs"
               WHERE "status" IN ('queued', 'running', 'dead_letter')
               GROUP BY "queue""#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| WorkerError::Queue(e.to_string()))?;
        let count = |row: &sqlx::postgres::PgRow, state: &str| -> Result<u64, WorkerError> {
            let count: i64 = row
                .try_get(state)
                .map_err(|e| WorkerError::Queue(e.to_string()))?;
            Ok(u64::try_from(count).unwrap_or(0))
        };
        let mut sizes = BTreeMap::new();
        for row in &rows {
            let queue: String = row
                .try_get("queue")
                .map_err(|e| WorkerError::Queue(e.to_string()))?;
            let of_queue = QueueSizes {
                waiting: count(row, "waiting")?,
                active: count(row, "active")?,
                delayed: count(row, "delayed")?,
                scheduled: count(row, "scheduled")?,
                failed: count(row, "failed")?,
            };
            sizes.insert(queue, of_queue);
        }
        Ok(sizes)
    }

    async fn purge_startup_failed_jobs(&self, queue: QueueName) -> Result<u64, WorkerError> {
        if queue.keeps_failed_jobs_on_startup() {
            return Ok(0);
        }
        let res = sqlx::query(
            r#"DELETE FROM "ou_jobs"
               WHERE "queue" = $1 AND "status" = 'dead_letter'"#,
        )
        .bind(queue.as_str())
        .execute(&self.pool)
        .await
        .map_err(|e| WorkerError::Queue(e.to_string()))?;
        Ok(res.rows_affected())
    }

    async fn reclaim_expired_leases(&self, queue: QueueName) -> Result<u64, WorkerError> {
        self.inner
            .reclaim_expired_leases(queue.as_str())
            .await
            .map_err(|e| WorkerError::Queue(e.to_string()))
    }

    async fn renew_lease(
        &self,
        job_id: i64,
        worker_id: &str,
        lease: Duration,
    ) -> Result<bool, WorkerError> {
        pg_queue::renew_lease(&self.pool, job_id, worker_id, lease).await
    }

    async fn now(&self) -> Result<DateTime<Utc>, WorkerError> {
        pg_queue::now(&self.pool).await
    }

    async fn next_due_at(&self, queue: QueueName) -> Result<Option<DateTime<Utc>>, WorkerError> {
        pg_queue::next_due_at(&self.pool, queue).await
    }

    async fn enqueue_due_run(
        &self,
        queue: QueueName,
        job_name: &str,
        due_at: DateTime<Utc>,
    ) -> Result<bool, WorkerError> {
        pg_queue::enqueue_due_run(&self.pool, queue, job_name, due_at, false).await
    }

    async fn enqueue_late_run(
        &self,
        queue: QueueName,
        job_name: &str,
        due_at: DateTime<Utc>,
    ) -> Result<bool, WorkerError> {
        pg_queue::enqueue_due_run(&self.pool, queue, job_name, due_at, true).await
    }

    async fn reclaim_stalled(
        &self,
        queue: QueueName,
        max_stalled_count: u32,
    ) -> Result<Vec<StalledJob>, WorkerError> {
        pg_queue::reclaim_stalled(&self.pool, queue, max_stalled_count).await
    }

    async fn trim_finished(
        &self,
        queue: QueueName,
        retention: &QueueRetention,
    ) -> Result<u64, WorkerError> {
        pg_queue::trim_finished(&self.pool, queue, retention).await
    }

    async fn reclaim_raw_stalled(
        &self,
        raw_queue: &str,
        max_stalled_count: u32,
    ) -> Result<Vec<StalledJob>, WorkerError> {
        pg_queue::reclaim_stalled_for_name(&self.pool, raw_queue, max_stalled_count).await
    }

    async fn trim_raw_finished(
        &self,
        raw_queue: &str,
        retention: &QueueRetention,
    ) -> Result<u64, WorkerError> {
        pg_queue::trim_finished_for_name(&self.pool, raw_queue, retention).await
    }

    async fn queue_lists_left(&self, raw_queue: &str) -> Result<u64, WorkerError> {
        self.inner
            .queue_lists_left(raw_queue)
            .await
            .map_err(|e| WorkerError::Queue(e.to_string()))
    }

    async fn job_wakeups(&self) -> Option<mpsc::Receiver<String>> {
        Some(job_wakeups::listen(&self.pool, self.session.as_ref()).await)
    }
}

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
    /// takes no more.
    fn claim(
        &self,
        raw_queue: &str,
        worker_id: &str,
        lease: Duration,
        most_bytes: Option<usize>,
    ) -> Option<ClaimedJob> {
        let now = Utc::now();
        let mut guard = self.jobs.lock();
        let id = guard
            .values()
            .filter(|j| {
                j.queue == raw_queue
                    && j.status == InMemoryJobStatus::Queued
                    && j.available_at <= now
                    && most_bytes.is_none_or(|most| json_memory(&j.payload) <= most)
            })
            // Highest priority first, then the longest due, then the oldest.
            .min_by_key(|j| (std::cmp::Reverse(j.priority), j.available_at, j.id))?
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

    async fn claim_raw_next(
        &self,
        raw_queue: &str,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        Ok(self.claim(raw_queue, worker_id, lease, None))
    }

    async fn claim_raw_next_small(
        &self,
        raw_queue: &str,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        Ok(self.claim(raw_queue, worker_id, lease, Some(SMALL_JOB_BYTES)))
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

    async fn reclaim_expired_leases(&self, queue: QueueName) -> Result<u64, WorkerError> {
        let now = Utc::now();
        let mut guard = self.jobs.lock();
        let mut reclaimed = 0u64;
        for row in guard.values_mut() {
            if row.queue != queue.as_str() || row.status != InMemoryJobStatus::Running {
                continue;
            }
            let expired = row.lease_expires_at.is_some_and(|exp| exp < now);
            if !expired {
                continue;
            }
            reclaimed += 1;
            row.locked_by = None;
            row.lease_expires_at = None;
            if row.attempts >= row.max_attempts {
                row.status = InMemoryJobStatus::DeadLetter;
                if row.last_error.is_none() {
                    row.last_error = Some("worker lease expired".to_string());
                }
                self.dead_letters.lock().push(row.clone());
            } else {
                row.status = InMemoryJobStatus::Queued;
                row.available_at = now;
            }
        }
        Ok(reclaimed)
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

/// Bridges [`WorkerQueueBackend`] into [`OwnerJobEnqueuer`] for `OwnerNotifications:Dispatch`.
pub struct QueueBackendOwnerEnqueuer {
    pub(crate) backend: Arc<dyn WorkerQueueBackend>,
}

impl fmt::Debug for QueueBackendOwnerEnqueuer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueueBackendOwnerEnqueuer").finish()
    }
}

impl QueueBackendOwnerEnqueuer {
    /// Creates an enqueuer delegating bulk batches to `backend`.
    pub fn new(backend: Arc<dyn WorkerQueueBackend>) -> Self {
        Self { backend }
    }
}

#[async_trait]
impl OwnerJobEnqueuer for QueueBackendOwnerEnqueuer {
    async fn enqueue_batch(&self, jobs: &[EnqueueJob]) -> Result<usize, OwnerDispatchError> {
        let ids = self
            .backend
            .enqueue_bulk(jobs)
            .await
            .map_err(|e| OwnerDispatchError::EnqueueFailed(e.to_string()))?;
        Ok(ids.into_iter().filter(Option::is_some).count())
    }
}
