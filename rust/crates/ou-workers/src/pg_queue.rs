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

/// When queue `$1`'s first queued job falls due. It reads `ou-jobs`'
/// `idx_ou_jobs_ready`: the queue's queued jobs alone.
const NEXT_DUE_AT_SQL: &str = r#"SELECT MIN("available_at") AS "due"
   FROM "ou_jobs"
   WHERE "queue" = $1 AND "status" = 'queued'"#;

pub(crate) async fn next_due_at(
    pool: &PgPool,
    queue: QueueName,
) -> Result<Option<DateTime<Utc>>, WorkerError> {
    let row = sqlx::query(NEXT_DUE_AT_SQL)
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

/// Takes back queue `$1`'s running jobs whose lease lapsed: each counts a
/// stall and goes back to the queue, or past `$2` stalls fails with `$3`,
/// into its dead letter with what it kept of its attempts and the worker
/// whose lease lapsed. It reads `ou-jobs`' `idx_ou_jobs_running`: the
/// queue's running jobs alone, by when their lease lapses.
const RECLAIM_STALLED_SQL: &str = r#"WITH "lapsed" AS (
       SELECT "id", "locked_by",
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
       RETURNING j."id", j."queue", j."payload", j."attempts", j."status", j."last_error",
                 j."created_at", j."processed_at", l."locked_by", j."stack_trace", j."logs"
   ),
   "failed" AS (
       INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error",
                                          "created_at", "processed_at", "processed_by", "stack_trace", "logs")
       SELECT "id", "queue", "payload", "attempts", "last_error",
              "created_at", "processed_at", "locked_by", "stack_trace", "logs"
       FROM "moved"
       WHERE "status" = 'dead_letter'
   )
   SELECT "id",
          COALESCE("payload"->>'jobName', 'unknown') AS "job_name",
          "status" = 'dead_letter' AS "failed"
   FROM "moved"
   ORDER BY "id""#;

/// BullMQ's stalled-job check on `ou_jobs` for any queue partition name: each
/// running job whose lease lapsed counts a stall (`stalledCounter`, kept in its
/// payload) and goes back to the queue, the attempt it stalled in given back;
/// past `max_stalled_count` stalls it fails, into `ou_job_dead_letters` too.
pub(crate) async fn reclaim_stalled_for_name(
    pool: &PgPool,
    queue_name: &str,
    max_stalled_count: u32,
) -> Result<Vec<StalledJob>, WorkerError> {
    let rows = sqlx::query(RECLAIM_STALLED_SQL)
        .bind(queue_name)
        .bind(i64::from(max_stalled_count))
        .bind(STALLED_TOO_OFTEN)
        .fetch_all(pool)
        .await
        .map_err(queue_error)?;
    let stalled: Vec<StalledJob> = rows.iter().map(stalled_job).collect::<Result<_, _>>()?;
    if stalled.iter().any(|job| !job.failed) {
        let _ = sqlx::query("SELECT pg_notify($1, $2)")
            .bind(ou_jobs::JOBS_NOTIFY_CHANNEL)
            .bind(queue_name)
            .execute(pool)
            .await;
    }
    Ok(stalled)
}

/// BullMQ's stalled-job check on `ou_jobs` for a typed [`QueueName`].
pub(crate) async fn reclaim_stalled(
    pool: &PgPool,
    queue: QueueName,
    max_stalled_count: u32,
) -> Result<Vec<StalledJob>, WorkerError> {
    reclaim_stalled_for_name(pool, queue.as_str(), max_stalled_count).await
}

fn stalled_job(row: &sqlx::postgres::PgRow) -> Result<StalledJob, WorkerError> {
    Ok(StalledJob {
        id: row.try_get("id").map_err(queue_error)?,
        job_name: row.try_get("job_name").map_err(queue_error)?,
        failed: row.try_get("failed").map_err(queue_error)?,
    })
}

/// Removes `queue_name`'s completed and failed jobs past what `retention` keeps
/// of each (BullMQ's `removeOnComplete` and `removeOnFail`: the newest so
/// many, none older than so long), and its dead letters past what it keeps
/// of failed jobs.
pub(crate) async fn trim_finished_for_name(
    pool: &PgPool,
    queue_name: &str,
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
    .bind(queue_name)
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
    .bind(queue_name)
    .bind(keep_failed)
    .bind(seconds(retention.keep_failed_age_secs))
    .execute(pool)
    .await
    .map_err(queue_error)?
    .rows_affected();
    Ok(jobs + dead_letters)
}

/// Removes typed `queue`'s completed and failed jobs past `retention`.
pub(crate) async fn trim_finished(
    pool: &PgPool,
    queue: QueueName,
    retention: &QueueRetention,
) -> Result<u64, WorkerError> {
    trim_finished_for_name(pool, queue.as_str(), retention).await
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The stalled-job check reads its queue's running jobs from
    /// `idx_ou_jobs_running`, and the next due time its queue's queued jobs
    /// from `idx_ou_jobs_ready`: never the whole table, however many
    /// finished jobs it keeps.
    #[tokio::test]
    async fn the_stalled_check_and_the_next_due_time_read_their_own_indexes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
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

        let stalled: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "EXPLAIN {RECLAIM_STALLED_SQL}"
        )))
        .bind("q")
        .bind(1_i64)
        .bind(STALLED_TOO_OFTEN)
        .fetch_all(&pool)
        .await?;
        let stalled = stalled.join("\n");
        assert!(stalled.contains("idx_ou_jobs_running"), "{stalled}");
        assert!(!stalled.contains("Seq Scan on ou_jobs"), "{stalled}");

        let due: Vec<String> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {NEXT_DUE_AT_SQL}")))
                .bind("q")
                .fetch_all(&pool)
                .await?;
        let due = due.join("\n");
        assert!(due.contains("idx_ou_jobs_ready"), "{due}");
        assert!(!due.contains("Seq Scan"), "{due}");
        Ok(())
    }
}
