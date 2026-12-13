//! The PostgreSQL side of what the driver asks of `ou_jobs` beyond
//! `ou-jobs`' own queue: renewing a running job's lease, finding when the
//! next queued job falls due, queueing a scheduled run once per due time,
//! taking back stalled jobs, removing finished jobs past the queue's
//! retention, and hearing about new jobs as they are queued.

use crate::driver::{due_run_payload, STALLED_TOO_OFTEN};
use crate::queues::{QueueName, QueueRetention};
use crate::{due_run_key, StalledJob, WorkerError};
use chrono::{DateTime, Utc};
use ou_jobs::{PgJobQueue, JOBS_NOTIFY_CHANNEL};
use sqlx::postgres::PgListener;
use sqlx::{PgPool, Row};
use std::time::Duration;
use tokio::sync::mpsc;

/// How many queue names heard but not yet read are kept: past that a wakeup
/// is dropped, as the queue's worker looks for jobs anyway.
const WAKEUPS_KEPT: usize = 256;

/// How long the listener waits after an error before listening again.
const LISTEN_AGAIN_AFTER: Duration = Duration::from_secs(1);

fn queue_error(err: impl std::fmt::Display) -> WorkerError {
    WorkerError::Queue(err.to_string())
}

/// Seconds, as `make_interval` takes them; `None` for no limit.
fn seconds(limit: Option<u64>) -> Option<f64> {
    limit.map(|secs| Duration::from_secs(secs).as_secs_f64())
}

pub(crate) async fn renew_lease(
    pool: &PgPool,
    job_id: i64,
    worker_id: &str,
    lease: Duration,
) -> Result<bool, WorkerError> {
    let renewed = sqlx::query(
        r#"UPDATE "ou_jobs"
           SET "lease_expires_at" = NOW() + make_interval(secs => $3),
               "updated_at" = NOW()
           WHERE "id" = $1 AND "status" = 'running' AND "locked_by" = $2"#,
    )
    .bind(job_id)
    .bind(worker_id)
    .bind(lease.as_secs_f64().max(0.001))
    .execute(pool)
    .await
    .map_err(queue_error)?;
    Ok(renewed.rows_affected() == 1)
}

pub(crate) async fn next_due_at(
    pool: &PgPool,
    queue: QueueName,
) -> Result<Option<DateTime<Utc>>, WorkerError> {
    let row = sqlx::query(
        r#"SELECT MIN("available_at") AS "due"
           FROM "ou_jobs"
           WHERE "queue" = $1 AND "status" = 'queued'"#,
    )
    .bind(queue.as_str())
    .fetch_one(pool)
    .await
    .map_err(queue_error)?;
    row.try_get("due").map_err(queue_error)
}

/// Queues the run due at `due_at` unless one is queued or running for that
/// time (the active-key index), or that time has passed by the database's
/// clock: a run of it then has been taken, or is no longer to be queued.
pub(crate) async fn enqueue_due_run(
    pool: &PgPool,
    queue: QueueName,
    job_name: &str,
    due_at: DateTime<Utc>,
) -> Result<bool, WorkerError> {
    let queued = sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "priority", "max_attempts", "idempotency_key", "available_at")
           SELECT $1, $2, 0, $3, $4, $5::timestamptz
           WHERE $5::timestamptz > NOW()
           ON CONFLICT DO NOTHING"#,
    )
    .bind(queue.as_str())
    .bind(due_run_payload(job_name, due_at))
    .bind(queue.policy().retry.max_attempts.max(1))
    .bind(due_run_key(job_name, due_at))
    .bind(due_at)
    .execute(pool)
    .await
    .map_err(queue_error)?
    .rows_affected()
        == 1;
    if queued {
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(JOBS_NOTIFY_CHANNEL)
            .bind(queue.as_str())
            .execute(pool)
            .await
            .map_err(queue_error)?;
    }
    Ok(queued)
}

/// BullMQ's stalled-job check on `ou_jobs`: each running job whose lease
/// lapsed counts a stall (`stalledCounter`, kept in its payload) and goes
/// back to the queue, the attempt it stalled in given back; past
/// `max_stalled_count` stalls it fails, into `ou_job_dead_letters` too.
pub(crate) async fn reclaim_stalled(
    pool: &PgPool,
    queue: QueueName,
    max_stalled_count: u32,
) -> Result<Vec<StalledJob>, WorkerError> {
    let rows = sqlx::query(
        r#"WITH "lapsed" AS (
               SELECT "id",
                      COALESCE(("payload"->>'stalledCounter')::int, 0) + 1 AS "stalls"
               FROM "ou_jobs"
               WHERE "queue" = $1 AND "status" = 'running' AND "lease_expires_at" < NOW()
               FOR UPDATE SKIP LOCKED
           ),
           "moved" AS (
               UPDATE "ou_jobs" j
               SET "status" = CASE WHEN l."stalls" > $2 THEN 'dead_letter' ELSE 'queued' END,
                   "attempts" = CASE WHEN l."stalls" > $2 THEN j."attempts"
                                     ELSE GREATEST(j."attempts" - 1, 0) END,
                   "payload" = CASE WHEN jsonb_typeof(j."payload") = 'object'
                                    THEN jsonb_set(j."payload", '{stalledCounter}', to_jsonb(l."stalls"))
                                    ELSE j."payload" END,
                   "available_at" = CASE WHEN l."stalls" > $2 THEN j."available_at" ELSE NOW() END,
                   "last_error" = CASE WHEN l."stalls" > $2 THEN $3 ELSE j."last_error" END,
                   "locked_by" = NULL,
                   "lease_expires_at" = NULL,
                   "updated_at" = NOW()
               FROM "lapsed" l
               WHERE j."id" = l."id"
               RETURNING j."id", j."queue", j."payload", j."attempts", j."status", j."last_error"
           ),
           "failed" AS (
               INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error")
               SELECT "id", "queue", "payload", "attempts", "last_error"
               FROM "moved"
               WHERE "status" = 'dead_letter'
           )
           SELECT "id",
                  COALESCE("payload"->>'jobName', 'unknown') AS "job_name",
                  "status" = 'dead_letter' AS "failed"
           FROM "moved"
           ORDER BY "id""#,
    )
    .bind(queue.as_str())
    .bind(i64::from(max_stalled_count))
    .bind(STALLED_TOO_OFTEN)
    .fetch_all(pool)
    .await
    .map_err(queue_error)?;
    rows.iter().map(stalled_job).collect()
}

fn stalled_job(row: &sqlx::postgres::PgRow) -> Result<StalledJob, WorkerError> {
    Ok(StalledJob {
        id: row.try_get("id").map_err(queue_error)?,
        job_name: row.try_get("job_name").map_err(queue_error)?,
        failed: row.try_get("failed").map_err(queue_error)?,
    })
}

/// Removes `queue`'s completed and failed jobs past what `retention` keeps
/// of each (BullMQ's `removeOnComplete` and `removeOnFail`: the newest so
/// many, none older than so long), and its dead letters past what it keeps
/// of failed jobs.
pub(crate) async fn trim_finished(
    pool: &PgPool,
    queue: QueueName,
    retention: &QueueRetention,
) -> Result<u64, WorkerError> {
    let keep_completed = i64::try_from(retention.keep_completed_count).unwrap_or(i64::MAX);
    let keep_failed = i64::try_from(retention.keep_failed_count).unwrap_or(i64::MAX);
    let jobs = sqlx::query(
        r#"WITH "finished" AS (
               SELECT "id", "status", "updated_at",
                      ROW_NUMBER() OVER (PARTITION BY "status" ORDER BY "updated_at" DESC, "id" DESC) AS "newest"
               FROM "ou_jobs"
               WHERE "queue" = $1 AND "status" IN ('completed', 'dead_letter')
           )
           DELETE FROM "ou_jobs" j
           USING "finished" f
           WHERE j."id" = f."id"
             AND CASE WHEN f."status" = 'completed'
                      THEN f."newest" > $2 OR f."updated_at" < NOW() - make_interval(secs => $3)
                      ELSE f."newest" > $4 OR f."updated_at" < NOW() - make_interval(secs => $5)
                 END"#,
    )
    .bind(queue.as_str())
    .bind(keep_completed)
    .bind(seconds(retention.keep_completed_age_secs))
    .bind(keep_failed)
    .bind(seconds(retention.keep_failed_age_secs))
    .execute(pool)
    .await
    .map_err(queue_error)?
    .rows_affected();
    let dead_letters = sqlx::query(
        r#"WITH "failed" AS (
               SELECT "id", "failed_at",
                      ROW_NUMBER() OVER (ORDER BY "failed_at" DESC, "id" DESC) AS "newest"
               FROM "ou_job_dead_letters"
               WHERE "queue" = $1
           )
           DELETE FROM "ou_job_dead_letters" d
           USING "failed" f
           WHERE d."id" = f."id"
             AND (f."newest" > $2 OR f."failed_at" < NOW() - make_interval(secs => $3))"#,
    )
    .bind(queue.as_str())
    .bind(keep_failed)
    .bind(seconds(retention.keep_failed_age_secs))
    .execute(pool)
    .await
    .map_err(queue_error)?
    .rows_affected();
    Ok(jobs + dead_letters)
}

/// Listens for `ou_jobs_available` and hands each queue name heard to the
/// receiver, until the receiver is dropped.
pub(crate) async fn job_wakeups(queue: &PgJobQueue) -> Result<mpsc::Receiver<String>, WorkerError> {
    let listener = queue.listen().await.map_err(queue_error)?;
    let (heard, wakeups) = mpsc::channel(WAKEUPS_KEPT);
    tokio::spawn(hand_on_notifications(listener, heard));
    Ok(wakeups)
}

async fn hand_on_notifications(mut listener: PgListener, heard: mpsc::Sender<String>) {
    loop {
        let notification = tokio::select! {
            () = heard.closed() => return,
            notification = listener.recv() => notification,
        };
        match notification {
            Ok(notification) => drop(heard.try_send(notification.payload().to_string())),
            Err(err) => listen_again_later(&err).await,
        }
    }
}

async fn listen_again_later(err: &sqlx::Error) {
    tracing::warn!("Queue workers could not hear about queued jobs, and look for them every few seconds until they can again: {err}");
    tokio::time::sleep(LISTEN_AGAIN_AFTER).await;
}
