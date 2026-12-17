//! Native PostgreSQL durable job queue (`ou-jobs`) using `FOR UPDATE SKIP LOCKED`,
//! `LISTEN`/`NOTIFY` wakeups, lease expiry crash recovery, exponential retry backoff,
//! dead-letter queue, and distributed cron leases — with zero BullMQ or Redis code.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::postgres::PgListener;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::time::Duration;
use thiserror::Error;

/// PostgreSQL NOTIFY channel used to wake idle queue workers immediately on enqueue.
pub const JOBS_NOTIFY_CHANNEL: &str = "ou_jobs_available";

/// Row prefix in `ou_cron_leases` for per-queue worker liveness heartbeats
/// (`queue-worker:<queue>:<worker_id>`).
pub const QUEUE_WORKER_HEARTBEAT_PREFIX: &str = "queue-worker:";

/// Default overdue window for scheduled jobs waiting in `ou_jobs` (5 minutes,
/// matching Node's `OVERDUE_SCHEDULED_JOB_AFTER_MS`).
pub const OVERDUE_SCHEDULED_JOB_AFTER: Duration = Duration::from_secs(5 * 60);

/// Maximum character length of a normalized worker release label.
const MAX_RELEASE_LEN: usize = 64;

/// Maximum `job_name` column width in `ou_cron_leases` (`VARCHAR(200)`).
const MAX_LEASE_NAME_LEN: usize = 200;

/// Active worker count grouped by release version (`QueueWorkerRelease`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueWorkerRelease {
    /// Normalized release version, or `None` when the worker reported `"unknown"` or empty.
    pub release: Option<String>,
    /// Number of active workers running this release on the queue.
    pub workers: u64,
}

/// Queue liveness snapshot for a single logical queue (`QueueLiveness.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueLivenessSnapshot {
    /// Logical queue name (e.g. `"WorkerCritical"`).
    pub queue: String,
    /// Number of active worker processes taking jobs from this queue (`None` when unreadable).
    pub workers: Option<u64>,
    /// Breakdown of active workers by release, ordered by descending worker count.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub releases: Vec<QueueWorkerRelease>,
    /// Number of scheduled runs queued more than `overdue_after` past `available_at`.
    pub overdue: Option<u64>,
}

/// Normalizes a worker release version string as Node's `getQueueWorkerName` does:
/// trims whitespace, replaces characters outside `[A-Za-z0-9._+-]` with `-`,
/// truncates to 64 characters, and maps empty or `"unknown"` (case-insensitive) to `None`.
pub fn normalize_worker_release(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("unknown") {
        return None;
    }
    let normalized: String = trimmed
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '+' | '-') {
                ch
            } else {
                '-'
            }
        })
        .take(MAX_RELEASE_LEN)
        .collect();
    if normalized.is_empty() || normalized.eq_ignore_ascii_case("unknown") {
        None
    } else {
        Some(normalized)
    }
}

/// Formats the `ou_cron_leases.job_name` key for a queue worker heartbeat
/// (`queue-worker:<queue>:<worker_id>`), clamped to `VARCHAR(200)`.
pub fn queue_worker_lease_name(queue: &str, worker_id: &str) -> String {
    let full = format!("{QUEUE_WORKER_HEARTBEAT_PREFIX}{queue}:{worker_id}");
    if full.len() <= MAX_LEASE_NAME_LEN {
        full
    } else {
        full.chars().take(MAX_LEASE_NAME_LEN).collect()
    }
}

/// Job queue errors.
#[derive(Debug, Error)]
pub enum JobError {
    /// Underlying PostgreSQL failure.
    #[error("job queue database error: {0}")]
    Sqlx(#[from] sqlx::Error),
}

/// Parameters for enqueuing a durable background job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnqueueJob {
    /// Target logical queue name (e.g. `"notifications"`, `"alerts"`).
    pub queue: String,
    /// Arbitrary JSON job payload.
    pub payload: Value,
    /// Scheduling priority (higher numbers run first; default `0`).
    pub priority: i32,
    /// Maximum attempts before moving to `ou_job_dead_letters` (default `5`).
    pub max_attempts: i32,
    /// Optional initial delay before the job becomes claimable.
    pub delay: Duration,
    /// Optional deduplication key; duplicate active keys are ignored cleanly.
    pub idempotency_key: Option<String>,
}

impl EnqueueJob {
    /// Constructs a new job with default priority (`0`), `max_attempts = 5`, no delay.
    pub fn new(queue: impl Into<String>, payload: Value) -> Self {
        Self {
            queue: queue.into(),
            payload,
            priority: 0,
            max_attempts: 5,
            delay: Duration::ZERO,
            idempotency_key: None,
        }
    }
}

/// A job claimed exclusively by a worker via `FOR UPDATE SKIP LOCKED`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimedJob {
    /// Monotonic job ID.
    pub id: i64,
    /// Queue name.
    pub queue: String,
    /// Job JSON payload.
    pub payload: Value,
    /// Attempt number (1-indexed after claim).
    pub attempts: i32,
    /// Maximum allowed attempts.
    pub max_attempts: i32,
    /// Lease expiration timestamp.
    pub lease_expires_at: DateTime<Utc>,
}

/// Outcome of `nack` when a job execution fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NackOutcome {
    /// Re-scheduled for retry after `retry_delay`.
    ScheduledRetry {
        /// Backoff duration applied before next attempt.
        retry_delay: Duration,
    },
    /// Exhausted `max_attempts` and moved to `ou_job_dead_letters`.
    DeadLettered,
}

/// Computes bounded exponential retry backoff (`base * 2^(attempt - 1)` capped at `max_backoff`).
pub fn retry_backoff_for_attempt(base: Duration, max_backoff: Duration, attempts: i32) -> Duration {
    let shift = u32::try_from(attempts.saturating_sub(1).max(0))
        .unwrap_or(0)
        .min(16);
    base.saturating_mul(1u32 << shift).min(max_backoff)
}

/// Claims the next ready job on queue `$1` for worker `$2`, leased for `$3`
/// seconds: the highest priority first, then the longest due, then the
/// first queued. It reads `idx_ou_jobs_ready` in that order.
const CLAIM_NEXT_SQL: &str = r#"WITH next_job AS (
       SELECT "id"
       FROM "ou_jobs"
       WHERE "queue" = $1
         AND "status" = 'queued'
         AND "available_at" <= NOW()
       ORDER BY "priority" DESC, "available_at" ASC, "id" ASC
       FOR UPDATE SKIP LOCKED
       LIMIT 1
   )
   UPDATE "ou_jobs" j
   SET "status" = 'running',
       "locked_by" = $2,
       "lease_expires_at" = NOW() + make_interval(secs => $3),
       "attempts" = j."attempts" + 1,
       "updated_at" = NOW()
   FROM next_job
   WHERE j."id" = next_job."id"
   RETURNING j."id", j."queue", j."payload", j."attempts", j."max_attempts", j."lease_expires_at""#;

/// Dead-letters queue `$1`'s running jobs whose lease lapsed with no
/// attempt left. It reads `idx_ou_jobs_running`.
const RECLAIM_EXHAUSTED_SQL: &str = r#"WITH expired AS (
       UPDATE "ou_jobs"
       SET "status" = 'dead_letter',
           "locked_by" = NULL,
           "lease_expires_at" = NULL,
           "last_error" = COALESCE("last_error", 'worker lease expired'),
           "updated_at" = NOW()
       WHERE "queue" = $1
         AND "status" = 'running'
         AND "lease_expires_at" < NOW()
         AND "attempts" >= "max_attempts"
       RETURNING "id", "queue", "payload", "attempts", "last_error"
   )
   INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error")
   SELECT "id", "queue", "payload", "attempts", "last_error" FROM expired"#;

/// Queues again queue `$1`'s running jobs whose lease lapsed with attempts
/// left. It reads `idx_ou_jobs_running`.
const RECLAIM_REQUEUE_SQL: &str = r#"UPDATE "ou_jobs"
   SET "status" = 'queued',
       "locked_by" = NULL,
       "lease_expires_at" = NULL,
       "available_at" = NOW(),
       "updated_at" = NOW()
   WHERE "queue" = $1
     AND "status" = 'running'
     AND "lease_expires_at" < NOW()
     AND "attempts" < "max_attempts""#;

/// Native PostgreSQL durable job queue client.
#[derive(Debug, Clone)]
pub struct PgJobQueue {
    pool: PgPool,
}

impl PgJobQueue {
    /// Wraps an existing `PgPool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Ensures the `ou_jobs`, `ou_job_dead_letters`, and `ou_cron_leases` tables and
    /// `ou_jobs`' indexes exist (idempotent): its active idempotency keys, its
    /// queued jobs in the order claims take them (`idx_ou_jobs_ready`), and its
    /// running jobs by when their lease lapses (`idx_ou_jobs_running`).
    pub async fn ensure_schema(&self) -> Result<(), JobError> {
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS "ou_jobs" (
                "id" BIGSERIAL PRIMARY KEY NOT NULL,
                "queue" VARCHAR(100) NOT NULL,
                "payload" JSONB NOT NULL,
                "status" VARCHAR(32) NOT NULL DEFAULT 'queued',
                "priority" INT4 NOT NULL DEFAULT 0,
                "attempts" INT4 NOT NULL DEFAULT 0,
                "max_attempts" INT4 NOT NULL DEFAULT 5,
                "idempotency_key" VARCHAR(200) NULL,
                "available_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                "locked_by" VARCHAR(128) NULL,
                "lease_expires_at" TIMESTAMPTZ NULL,
                "last_error" TEXT NULL,
                "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
            )"#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"CREATE UNIQUE INDEX IF NOT EXISTS idx_ou_jobs_active_idem
               ON "ou_jobs" ("queue", "idempotency_key")
               WHERE "idempotency_key" IS NOT NULL AND "status" IN ('queued', 'running')"#,
        )
        .execute(&self.pool)
        .await?;

        // A claim reads its queue's queued jobs in the order it takes them,
        // and the stalled-job check its queue's running jobs by when their
        // lease lapses: each from an index of those jobs alone, however many
        // finished ones the table keeps.
        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS idx_ou_jobs_ready
               ON "ou_jobs" ("queue", "priority" DESC, "available_at", "id")
               WHERE "status" = 'queued'"#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"CREATE INDEX IF NOT EXISTS idx_ou_jobs_running
               ON "ou_jobs" ("queue", "lease_expires_at")
               WHERE "status" = 'running'"#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS "ou_job_dead_letters" (
                "id" BIGSERIAL PRIMARY KEY NOT NULL,
                "original_job_id" BIGINT NOT NULL,
                "queue" VARCHAR(100) NOT NULL,
                "payload" JSONB NOT NULL,
                "attempts" INT4 NOT NULL,
                "last_error" TEXT NULL,
                "failed_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
            )"#,
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS "ou_cron_leases" (
                "job_name" VARCHAR(200) PRIMARY KEY NOT NULL,
                "owner_id" VARCHAR(128) NOT NULL,
                "lease_expires_at" TIMESTAMPTZ NOT NULL,
                "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
            )"#,
        )
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// Inserts a durable job and broadcasts `NOTIFY ou_jobs_available` for immediate wakeup.
    /// Returns `None` if an active job with the same `(queue, idempotency_key)` already exists.
    pub async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, JobError> {
        let delay_secs = job.delay.as_secs_f64();
        let row = sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "priority", "max_attempts", "idempotency_key", "available_at")
               VALUES ($1, $2, $3, $4, $5, NOW() + make_interval(secs => $6))
               ON CONFLICT DO NOTHING
               RETURNING "id""#,
        )
        .bind(&job.queue)
        .bind(&job.payload)
        .bind(job.priority)
        .bind(job.max_attempts.max(1))
        .bind(&job.idempotency_key)
        .bind(delay_secs)
        .fetch_optional(&self.pool)
        .await?;

        let id = row.map(|r| r.get::<i64, _>("id"));
        if id.is_some() {
            sqlx::query("SELECT pg_notify($1, $2)")
                .bind(JOBS_NOTIFY_CHANNEL)
                .bind(&job.queue)
                .execute(&self.pool)
                .await?;
        }
        Ok(id)
    }

    /// Atomically claims the highest-priority ready job on `queue` using `FOR UPDATE SKIP LOCKED`.
    pub async fn claim_next(
        &self,
        queue: &str,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, JobError> {
        let lease_secs = lease.as_secs_f64().max(0.001);
        let row = sqlx::query(CLAIM_NEXT_SQL)
            .bind(queue)
            .bind(worker_id)
            .bind(lease_secs)
            .fetch_optional(&self.pool)
            .await?;

        Ok(row.map(|r| ClaimedJob {
            id: r.get("id"),
            queue: r.get("queue"),
            payload: r.get("payload"),
            attempts: r.get("attempts"),
            max_attempts: r.get("max_attempts"),
            lease_expires_at: r.get("lease_expires_at"),
        }))
    }

    /// Marks a claimed job completed and releases its lease.
    pub async fn ack(&self, job_id: i64, worker_id: &str) -> Result<bool, JobError> {
        let res = sqlx::query(
            r#"UPDATE "ou_jobs"
               SET "status" = 'completed',
                   "locked_by" = NULL,
                   "lease_expires_at" = NULL,
                   "updated_at" = NOW()
               WHERE "id" = $1 AND "status" = 'running' AND "locked_by" = $2"#,
        )
        .bind(job_id)
        .bind(worker_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Fails a claimed job: schedules an exponential backoff retry or moves it to
    /// `ou_job_dead_letters` once `attempts >= max_attempts`.
    pub async fn nack(
        &self,
        job_id: i64,
        worker_id: &str,
        error_msg: &str,
        base_backoff: Duration,
        max_backoff: Duration,
    ) -> Result<NackOutcome, JobError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"SELECT "queue", "payload", "attempts", "max_attempts"
               FROM "ou_jobs"
               WHERE "id" = $1 AND "status" = 'running' AND "locked_by" = $2
               FOR UPDATE"#,
        )
        .bind(job_id)
        .bind(worker_id)
        .fetch_one(&mut *tx)
        .await?;

        let queue: String = row.get("queue");
        let payload: Value = row.get("payload");
        let attempts: i32 = row.get("attempts");
        let max_attempts: i32 = row.get("max_attempts");

        if attempts >= max_attempts {
            sqlx::query(
                r#"INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error")
                   VALUES ($1, $2, $3, $4, $5)"#,
            )
            .bind(job_id)
            .bind(&queue)
            .bind(&payload)
            .bind(attempts)
            .bind(error_msg)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                r#"UPDATE "ou_jobs"
                   SET "status" = 'dead_letter',
                       "locked_by" = NULL,
                       "lease_expires_at" = NULL,
                       "last_error" = $2,
                       "updated_at" = NOW()
                   WHERE "id" = $1"#,
            )
            .bind(job_id)
            .bind(error_msg)
            .execute(&mut *tx)
            .await?;

            tx.commit().await?;
            return Ok(NackOutcome::DeadLettered);
        }

        let retry_delay = retry_backoff_for_attempt(base_backoff, max_backoff, attempts);
        sqlx::query(
            r#"UPDATE "ou_jobs"
               SET "status" = 'queued',
                   "locked_by" = NULL,
                   "lease_expires_at" = NULL,
                   "last_error" = $2,
                   "available_at" = NOW() + make_interval(secs => $3),
                   "updated_at" = NOW()
               WHERE "id" = $1"#,
        )
        .bind(job_id)
        .bind(error_msg)
        .bind(retry_delay.as_secs_f64())
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(NackOutcome::ScheduledRetry { retry_delay })
    }

    /// Reclaims jobs whose worker crashed and let `lease_expires_at` elapse:
    /// re-queues jobs with remaining attempts and dead-letters exhausted ones.
    pub async fn reclaim_expired_leases(&self, queue: &str) -> Result<u64, JobError> {
        let mut tx = self.pool.begin().await?;
        let dead = sqlx::query(RECLAIM_EXHAUSTED_SQL)
            .bind(queue)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let requeued = sqlx::query(RECLAIM_REQUEUE_SQL)
            .bind(queue)
            .execute(&mut *tx)
            .await?
            .rows_affected();

        tx.commit().await?;
        Ok(dead + requeued)
    }

    /// Acquires or renews a distributed cron leader lease for `job_name` in `ou_cron_leases`.
    pub async fn try_acquire_cron_lease(
        &self,
        job_name: &str,
        owner_id: &str,
        lease: Duration,
    ) -> Result<bool, JobError> {
        let lease_secs = lease.as_secs_f64().max(0.001);
        let row = sqlx::query(
            r#"INSERT INTO "ou_cron_leases" ("job_name", "owner_id", "lease_expires_at", "updated_at")
               VALUES ($1, $2, NOW() + make_interval(secs => $3), NOW())
               ON CONFLICT ("job_name") DO UPDATE
               SET "owner_id" = EXCLUDED."owner_id",
                   "lease_expires_at" = EXCLUDED."lease_expires_at",
                   "updated_at" = NOW()
               WHERE "ou_cron_leases"."lease_expires_at" <= NOW()
                  OR "ou_cron_leases"."owner_id" = EXCLUDED."owner_id"
               RETURNING "owner_id""#,
        )
        .bind(job_name)
        .bind(owner_id)
        .bind(lease_secs)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.is_some())
    }

    /// Opens a PostgreSQL `LISTEN` subscription on `ou_jobs_available`.
    pub async fn listen(&self) -> Result<PgListener, JobError> {
        let mut listener = PgListener::connect_with(&listener_pool(&self.pool)).await?;
        listener.listen(JOBS_NOTIFY_CHANNEL).await?;
        Ok(listener)
    }

    /// Records or refreshes per-queue worker heartbeats (`queue-worker:<queue>:<worker_id>`)
    /// in `ou_cron_leases` with `owner_id` set to the worker's normalized release (or `"unknown"`).
    pub async fn heartbeat_queue_workers(
        &self,
        queues: &[&str],
        worker_id: &str,
        app_version: Option<&str>,
        ttl: Duration,
    ) -> Result<(), JobError> {
        if queues.is_empty() {
            return Ok(());
        }
        let ttl_secs = ttl.as_secs_f64().max(0.001);
        let owner_release =
            normalize_worker_release(app_version).unwrap_or_else(|| "unknown".to_string());
        let lease_names: Vec<String> = queues
            .iter()
            .map(|q| queue_worker_lease_name(q, worker_id))
            .collect();
        sqlx::query(
            r#"INSERT INTO "ou_cron_leases" ("job_name", "owner_id", "lease_expires_at", "updated_at")
               SELECT name, $2, NOW() + make_interval(secs => $3), NOW()
               FROM UNNEST($1::text[]) AS name
               ON CONFLICT ("job_name") DO UPDATE
               SET "owner_id" = EXCLUDED."owner_id",
                   "lease_expires_at" = EXCLUDED."lease_expires_at",
                   "updated_at" = NOW()"#,
        )
        .bind(&lease_names)
        .bind(&owner_release)
        .bind(ttl_secs)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Removes per-queue worker heartbeats for `worker_id` on clean shutdown so
    /// queue liveness immediately reflects the stopped worker without waiting for TTL expiry.
    pub async fn remove_queue_worker(
        &self,
        queues: &[&str],
        worker_id: &str,
    ) -> Result<u64, JobError> {
        if queues.is_empty() {
            return Ok(0);
        }
        let lease_names: Vec<String> = queues
            .iter()
            .map(|q| queue_worker_lease_name(q, worker_id))
            .collect();
        let res = sqlx::query(r#"DELETE FROM "ou_cron_leases" WHERE "job_name" = ANY($1::text[])"#)
            .bind(&lease_names)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    /// Evaluates per-queue worker liveness across `ou_cron_leases` (`queue-worker:<queue>:<worker>`)
    /// and overdue scheduled jobs in `ou_jobs` (`status = 'queued'` with `available_at < now - overdue_after`).
    pub async fn queue_liveness(
        &self,
        queues: &[&str],
        now: DateTime<Utc>,
        overdue_after: Duration,
    ) -> Result<Vec<QueueLivenessSnapshot>, JobError> {
        if queues.is_empty() {
            return Ok(Vec::new());
        }
        let queue_list: Vec<String> = queues.iter().map(|q| (*q).to_string()).collect();

        // 1. Active worker heartbeats grouped by (queue, owner_id).
        let worker_rows = sqlx::query(
            r#"SELECT split_part("job_name", ':', 2) AS "queue",
                      "owner_id",
                      COUNT(*) AS "workers"
               FROM "ou_cron_leases"
               WHERE starts_with("job_name", $1)
                 AND "lease_expires_at" > $2
                 AND split_part("job_name", ':', 2) = ANY($3::text[])
               GROUP BY split_part("job_name", ':', 2), "owner_id""#,
        )
        .bind(QUEUE_WORKER_HEARTBEAT_PREFIX)
        .bind(now)
        .bind(&queue_list)
        .fetch_all(&self.pool)
        .await?;

        let mut releases_by_queue: HashMap<String, HashMap<Option<String>, u64>> = HashMap::new();
        for row in worker_rows {
            let queue: String = row.try_get("queue")?;
            let owner_id: String = row.try_get("owner_id")?;
            let count_i64: i64 = row.try_get("workers")?;
            let count = u64::try_from(count_i64.max(0)).unwrap_or(0);
            let release = normalize_worker_release(Some(&owner_id));
            let entry = releases_by_queue
                .entry(queue)
                .or_default()
                .entry(release)
                .or_insert(0);
            *entry = entry.saturating_add(count);
        }

        // 2. Overdue scheduled runs strictly past `now - overdue_after`.
        let overdue_delta = ChronoDuration::from_std(overdue_after)
            .unwrap_or_else(|_| ChronoDuration::seconds(5 * 60));
        let overdue_cutoff = now - overdue_delta;
        let overdue_rows = sqlx::query(
            r#"SELECT "queue", COUNT(*) AS "overdue"
               FROM "ou_jobs"
               WHERE "queue" = ANY($1::text[])
                 AND "status" = 'queued'
                 AND "available_at" < $2
                 AND (
                     "payload"->'isScheduledRun' = 'true'::jsonb
                     OR starts_with(COALESCE("idempotency_key", ''), 'repeat:')
                 )
               GROUP BY "queue""#,
        )
        .bind(&queue_list)
        .bind(overdue_cutoff)
        .fetch_all(&self.pool)
        .await?;

        let mut overdue_by_queue: HashMap<String, u64> = HashMap::new();
        for row in overdue_rows {
            let queue: String = row.try_get("queue")?;
            let count_i64: i64 = row.try_get("overdue")?;
            let count = u64::try_from(count_i64.max(0)).unwrap_or(0);
            overdue_by_queue.insert(queue, count);
        }

        let mut snapshots = Vec::with_capacity(queue_list.len());
        for queue in queue_list {
            let mut releases: Vec<QueueWorkerRelease> = releases_by_queue
                .remove(&queue)
                .unwrap_or_default()
                .into_iter()
                .map(|(release, workers)| QueueWorkerRelease { release, workers })
                .collect();
            releases.sort_by(|a, b| {
                b.workers
                    .cmp(&a.workers)
                    .then_with(|| a.release.cmp(&b.release))
            });
            let total_workers: u64 = releases
                .iter()
                .fold(0u64, |acc, r| acc.saturating_add(r.workers));
            let overdue = overdue_by_queue.get(&queue).copied().unwrap_or(0);
            snapshots.push(QueueLivenessSnapshot {
                queue,
                workers: Some(total_workers),
                releases,
                overdue: Some(overdue),
            });
        }

        Ok(snapshots)
    }
}

/// The pool a listener takes its connection from: `pool`, or, where its
/// connections ask for an `idle_session_timeout` (`DATABASE_IDLE_SESSION_TIMEOUT_MS`),
/// a pool of one connection of its own that asks for none: a connection
/// waiting for notifications is idle the whole time, and PostgreSQL would
/// end it.
fn listener_pool(pool: &PgPool) -> PgPool {
    let options = pool.connect_options();
    let ends_idle_sessions = options
        .get_options()
        .is_some_and(|options| options.contains("idle_session_timeout"));
    if !ends_idle_sessions {
        return pool.clone();
    }
    let options = (*options).clone().options([("idle_session_timeout", "0")]);
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_lazy_with(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_listener_is_not_ended_by_the_pools_idle_session_timeout(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let options: sqlx::postgres::PgConnectOptions = db.url().parse()?;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect_with(options.options([("idle_session_timeout", "300")]))
            .await?;
        let mut listener = PgJobQueue::new(pool.clone()).listen().await?;
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut listener)
            .await?;
        tokio::time::sleep(std::time::Duration::from_millis(900)).await;
        // The same session, idle three times as long as the pool's connections may be.
        let after: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut listener)
            .await?;
        assert_eq!(after, pid);
        let own: String = sqlx::query_scalar("SHOW idle_session_timeout")
            .fetch_one(&mut listener)
            .await?;
        assert_eq!(own, "0");
        let pools: String = sqlx::query_scalar("SHOW idle_session_timeout")
            .fetch_one(&pool)
            .await?;
        assert_eq!(pools, "300ms");
        // A pool that asks for none hands its own connection to the listener.
        assert!(listener_pool(&db.connect().await?)
            .connect_options()
            .get_options()
            .is_none());
        Ok(())
    }
    use serde_json::json;

    /// A claim reads its queue's queued jobs from `idx_ou_jobs_ready` in the
    /// order it takes them, and the lease check its queue's running jobs from
    /// `idx_ou_jobs_running`: never the whole table, however many finished
    /// jobs it keeps.
    #[tokio::test]
    async fn claims_and_the_lease_check_read_their_own_indexes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        // A busy installation's table: finished jobs by the thousand, the
        // other queues' work, and a little of this queue's.
        for fill in [
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "attempts")
               SELECT 'q', '{}', 'completed', 1 FROM generate_series(1, 20000)"#,
            r#"INSERT INTO "ou_jobs" ("queue", "payload")
               SELECT 'other', '{}' FROM generate_series(1, 2000)"#,
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "attempts", "locked_by", "lease_expires_at")
               SELECT CASE WHEN n <= 2 THEN 'q' ELSE 'other' END, '{}', 'running', 1, 'w',
                      NOW() + INTERVAL '1 minute'
               FROM generate_series(1, 500) AS n"#,
            r#"INSERT INTO "ou_jobs" ("queue", "payload") SELECT 'q', '{}' FROM generate_series(1, 3)"#,
            r#"ANALYZE "ou_jobs""#,
        ] {
            sqlx::query(sqlx::AssertSqlSafe(fill))
                .execute(&pool)
                .await?;
        }

        let claim: Vec<String> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {CLAIM_NEXT_SQL}")))
                .bind("q")
                .bind("worker")
                .bind(30.0_f64)
                .fetch_all(&pool)
                .await?;
        let claim = claim.join("\n");
        // An index scan, not a bitmap one: the jobs come in the order taken.
        let in_order = "Index Scan using idx_ou_jobs_ready";
        assert!(claim.contains(in_order), "{claim}");
        assert!(!claim.contains("Seq Scan"), "{claim}");
        assert!(!claim.contains("Sort"), "{claim}");

        for reclaim in [RECLAIM_EXHAUSTED_SQL, RECLAIM_REQUEUE_SQL] {
            let plan: Vec<String> =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {reclaim}")))
                    .bind("q")
                    .fetch_all(&pool)
                    .await?;
            let plan = plan.join("\n");
            assert!(plan.contains("idx_ou_jobs_running"), "{plan}");
            assert!(!plan.contains("Seq Scan"), "{plan}");
        }
        Ok(())
    }

    #[test]
    fn backoff_calculation_and_enqueue_defaults() {
        let job = EnqueueJob::new("alerts", json!({"id": 1}));
        assert_eq!(job.queue, "alerts");
        assert_eq!(job.max_attempts, 5);
        assert_eq!(job.priority, 0);

        let base = Duration::from_secs(2);
        let cap = Duration::from_secs(30);
        assert_eq!(
            retry_backoff_for_attempt(base, cap, 1),
            Duration::from_secs(2)
        );
        assert_eq!(
            retry_backoff_for_attempt(base, cap, 2),
            Duration::from_secs(4)
        );
        assert_eq!(
            retry_backoff_for_attempt(base, cap, 3),
            Duration::from_secs(8)
        );
        assert_eq!(
            retry_backoff_for_attempt(base, cap, 10),
            Duration::from_secs(30)
        );
    }

    #[tokio::test]
    async fn live_postgres_skip_locked_lease_recovery_retries_dlq_and_cron(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Its own database, so the ou_jobs tables it creates never land in the
        // server's shared admin database or collide with another test's.
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;

        let qname = format!(
            "q-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        );

        // 1. LISTEN/NOTIFY wakeup + idempotency key deduplication
        let mut listener = queue.listen().await?;
        let mut j1 = EnqueueJob::new(&qname, json!({"task": "first"}));
        j1.priority = 10;
        j1.idempotency_key = Some("idem-1".to_string());
        let id1 = queue.enqueue(&j1).await?.ok_or("expected job 1 id")?;
        // Duplicate idempotency key returns None
        assert_eq!(queue.enqueue(&j1).await?, None);

        let notif = tokio::time::timeout(Duration::from_secs(60), listener.recv()).await??;
        assert_eq!(notif.payload(), qname);

        let j2 = EnqueueJob::new(&qname, json!({"task": "second"}));
        let id2 = queue.enqueue(&j2).await?.ok_or("expected job 2 id")?;

        // 2. Concurrent FOR UPDATE SKIP LOCKED claiming gets distinct jobs in priority order
        let (c1, c2) = tokio::join!(
            queue.claim_next(&qname, "worker-a", Duration::from_secs(30)),
            queue.claim_next(&qname, "worker-b", Duration::from_secs(30)),
        );
        let c1 = c1?.ok_or("c1")?;
        let c2 = c2?.ok_or("c2")?;
        assert_ne!(c1.id, c2.id);
        assert!(c1.id == id1 || c2.id == id1);
        assert!(c1.id == id2 || c2.id == id2);
        // No 3rd job left
        assert!(queue
            .claim_next(&qname, "worker-c", Duration::from_secs(30))
            .await?
            .is_none());

        // Ack job 1 using whichever worker claimed id1
        let workers = [(c1.id, "worker-a"), (c2.id, "worker-b")];
        let w1 = workers
            .iter()
            .find(|(id, _)| *id == id1)
            .map_or("worker-a", |(_, w)| *w);
        assert!(queue.ack(id1, w1).await?);
        assert!(!queue.ack(id1, w1).await?);

        // 3. Retry backoff & dead-letter exhaustion
        let mut j3 = EnqueueJob::new(&qname, json!({"task": "flaky"}));
        j3.max_attempts = 2;
        let id3 = queue.enqueue(&j3).await?.ok_or("id3")?;
        let claimed3 = queue
            .claim_next(&qname, "worker-retry", Duration::from_secs(5))
            .await?
            .ok_or("claimed3")?;
        assert_eq!(claimed3.id, id3);
        let nack1 = queue
            .nack(
                id3,
                "worker-retry",
                "transient error",
                Duration::from_millis(5),
                Duration::from_secs(1),
            )
            .await?;
        assert!(matches!(nack1, NackOutcome::ScheduledRetry { .. }));

        tokio::time::sleep(Duration::from_millis(25)).await;
        let claimed3_again = queue
            .claim_next(&qname, "worker-retry", Duration::from_secs(5))
            .await?
            .ok_or("claimed3_again")?;
        assert_eq!(claimed3_again.attempts, 2);
        let nack2 = queue
            .nack(
                id3,
                "worker-retry",
                "permanent failure",
                Duration::from_millis(5),
                Duration::from_secs(1),
            )
            .await?;
        assert_eq!(nack2, NackOutcome::DeadLettered);

        // 4. Crash-recovery lease expiry on job 2
        sqlx::query(r#"UPDATE "ou_jobs" SET "lease_expires_at" = NOW() - INTERVAL '10 seconds' WHERE "id" = $1"#)
            .bind(id2)
            .execute(&pool)
            .await?;
        let reclaimed = queue.reclaim_expired_leases(&qname).await?;
        assert_eq!(reclaimed, 1);
        let reclaimed_job = queue
            .claim_next(&qname, "worker-recovered", Duration::from_secs(10))
            .await?
            .ok_or("reclaimed job")?;
        assert_eq!(reclaimed_job.id, id2);
        assert!(queue.ack(id2, "worker-recovered").await?);

        // 5. Distributed cron lease exclusivity & takeover after expiry. The
        // first lease outlasts the test, however loaded the machine; its
        // owner then renews it for a moment, which lapses while the test
        // waits.
        let cron_name = format!("cron-{qname}");
        assert!(
            queue
                .try_acquire_cron_lease(&cron_name, "node-1", Duration::from_secs(600))
                .await?
        );
        assert!(
            !queue
                .try_acquire_cron_lease(&cron_name, "node-2", Duration::from_secs(5))
                .await?
        );
        // Same owner can renew
        assert!(
            queue
                .try_acquire_cron_lease(&cron_name, "node-1", Duration::from_millis(20))
                .await?
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
        // Another node takes over after lease expires
        assert!(
            queue
                .try_acquire_cron_lease(&cron_name, "node-2", Duration::from_secs(5))
                .await?
        );

        Ok(())
    }

    #[test]
    fn normalize_worker_release_matches_node_rules() {
        assert_eq!(normalize_worker_release(None), None);
        assert_eq!(normalize_worker_release(Some("")), None);
        assert_eq!(normalize_worker_release(Some("   ")), None);
        assert_eq!(normalize_worker_release(Some("unknown")), None);
        assert_eq!(normalize_worker_release(Some("UNKNOWN")), None);
        assert_eq!(
            normalize_worker_release(Some(" 18.7.0+build/1 ")),
            Some("18.7.0+build-1".to_string())
        );
        let long = "v".repeat(80);
        assert_eq!(
            normalize_worker_release(Some(&long)).map(|s| s.len()),
            Some(64)
        );
    }

    #[tokio::test]
    async fn live_postgres_queue_liveness_tracks_workers_releases_and_overdue_runs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;

        let queues = ["WorkerCritical", "WorkerNotifications", "Worker"];
        let now = Utc::now();

        // Initially zero workers and zero overdue jobs.
        let empty = queue
            .queue_liveness(&queues, now, OVERDUE_SCHEDULED_JOB_AFTER)
            .await?;
        assert_eq!(empty.len(), 3);
        for snap in &empty {
            assert_eq!(snap.workers, Some(0));
            assert!(snap.releases.is_empty());
            assert_eq!(snap.overdue, Some(0));
        }

        // Register 2 workers on WorkerCritical (releases 18.7.0 and 18.8.0) and 1 on Worker.
        queue
            .heartbeat_queue_workers(
                &["WorkerCritical", "Worker"],
                "worker-1",
                Some("18.7.0"),
                Duration::from_secs(90),
            )
            .await?;
        queue
            .heartbeat_queue_workers(
                &["WorkerCritical"],
                "worker-2",
                Some("18.8.0"),
                Duration::from_secs(90),
            )
            .await?;
        queue
            .heartbeat_queue_workers(
                &["WorkerCritical"],
                "worker-3",
                Some("18.7.0"),
                Duration::from_secs(90),
            )
            .await?;

        // Insert 1 overdue scheduled job (6 min old), 1 recent scheduled job (2 min old),
        // and 1 non-scheduled overdue job (should not count as scheduled overdue).
        sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at")
               VALUES
                 ('WorkerCritical', '{"jobName":"SelfHeartbeat:Send","isScheduledRun":true}'::jsonb, 'queued', 'repeat:SelfHeartbeat:Send:1', $1),
                 ('WorkerCritical', '{"jobName":"SelfHeartbeat:Send","isScheduledRun":true}'::jsonb, 'queued', 'repeat:SelfHeartbeat:Send:2', $2),
                 ('WorkerCritical', '{"jobName":"AdHoc:Run"}'::jsonb, 'queued', NULL, $1)"#,
        )
        .bind(now - ChronoDuration::minutes(6))
        .bind(now - ChronoDuration::minutes(2))
        .execute(&pool)
        .await?;

        let snap = queue
            .queue_liveness(&queues, now, OVERDUE_SCHEDULED_JOB_AFTER)
            .await?;
        let critical = snap
            .iter()
            .find(|s| s.queue == "WorkerCritical")
            .ok_or("missing WorkerCritical")?;
        assert_eq!(critical.workers, Some(3));
        assert_eq!(critical.overdue, Some(1));
        assert_eq!(
            critical.releases,
            vec![
                QueueWorkerRelease {
                    release: Some("18.7.0".to_string()),
                    workers: 2,
                },
                QueueWorkerRelease {
                    release: Some("18.8.0".to_string()),
                    workers: 1,
                },
            ]
        );

        let notifications = snap
            .iter()
            .find(|s| s.queue == "WorkerNotifications")
            .ok_or("missing WorkerNotifications")?;
        assert_eq!(notifications.workers, Some(0));
        assert_eq!(notifications.overdue, Some(0));

        // Clean shutdown removes worker-1 immediately.
        let removed = queue
            .remove_queue_worker(&["WorkerCritical", "Worker"], "worker-1")
            .await?;
        assert_eq!(removed, 2);

        let after_stop = queue
            .queue_liveness(&queues, now, OVERDUE_SCHEDULED_JOB_AFTER)
            .await?;
        let critical_after = after_stop
            .iter()
            .find(|s| s.queue == "WorkerCritical")
            .ok_or("missing WorkerCritical")?;
        assert_eq!(critical_after.workers, Some(2));
        let worker_after = after_stop
            .iter()
            .find(|s| s.queue == "Worker")
            .ok_or("missing Worker")?;
        assert_eq!(worker_after.workers, Some(0));

        Ok(())
    }
}
