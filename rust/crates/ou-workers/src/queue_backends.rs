//! WorkerQueueBackend trait and PostgreSQL / in-memory queue backend implementations.

use super::*;
use crate::job_wakeups;
use crate::owner_dispatch::{OwnerDispatchError, OwnerJobEnqueuer};
use crate::queues::{QueueName, QueueRetention, MAX_JOBS_PER_BULK_ADD};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_jobs::{
    is_waiting_dedup_unique_violation, ClaimedJob, EnqueueJob, JobError, JobFailure, NackOutcome,
    PgJobQueue, JOBS_NOTIFY_CHANNEL,
};
use ou_runtime::app_metrics::worker::QueueSizes;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

#[cfg(any(test, feature = "testkit"))]
mod in_memory;
#[cfg(any(test, feature = "testkit"))]
pub use in_memory::{InMemoryJobRow, InMemoryJobStatus, InMemoryQueueBackend};

/// How long one statement of the loops that take jobs and queue the next runs may take: longer
/// than the server's pool waits for PostgreSQL (35 seconds, and 5 to stop the statement), and
/// a limit too where an installation has set that one aside. Nothing may hold those loops up
/// for ever (#17633).
pub(crate) const STATEMENT_LIMIT: Duration = Duration::from_secs(45);

/// How long the database has for what must not wait long: the renewal of a lease, how a job
/// ended and what its clock says. Then it is asked again, over another connection.
pub(crate) const QUICK_ANSWER_LIMIT: Duration = Duration::from_secs(10);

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

    /// [`Self::claim_next`], skipping projects that already have `max_per_project` running jobs
    /// on `queue`. On [`QueueName::TelemetryMonitorEvaluation`] the project that runs the fewest
    /// goes first. Defaults to [`Self::claim_next`] for backends without per-project tracking.
    async fn claim_next_capped(
        &self,
        queue: QueueName,
        worker_id: &str,
        lease: Duration,
        max_per_project: usize,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        let _ = max_per_project;
        self.claim_next(queue, worker_id, lease).await
    }

    /// [`Self::claim_raw_next_small`] with a per-project running cap.
    async fn claim_raw_next_small_capped(
        &self,
        raw_queue: &str,
        worker_id: &str,
        lease: Duration,
        max_per_project: usize,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        let _ = max_per_project;
        self.claim_raw_next_small(raw_queue, worker_id, lease).await
    }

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

    async fn claim_next_capped(
        &self,
        queue: QueueName,
        worker_id: &str,
        lease: Duration,
        max_per_project: usize,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        self.inner
            .claim_next_capped_per_project(queue.as_str(), worker_id, lease, max_per_project)
            .await
            .map_err(|e| WorkerError::Queue(e.to_string()))
    }

    async fn claim_raw_next_small_capped(
        &self,
        raw_queue: &str,
        worker_id: &str,
        lease: Duration,
        max_per_project: usize,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        self.inner
            .claim_next_small_capped_per_project(raw_queue, worker_id, lease, max_per_project)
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
