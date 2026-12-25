//! The PostgreSQL side of what the driver asks of `ou_jobs` beyond
//! `ou-jobs`' own queue: renewing a running job's lease, finding when the
//! next queued job falls due, queueing a scheduled run once per due time,
//! taking back stalled jobs, removing finished jobs past the queue's
//! retention, and hearing about new jobs as they are queued.

use crate::driver::{due_run_payload, STALLED_TOO_OFTEN};
use crate::queues::{QueueName, QueueRetention};
use crate::{due_run_key, StalledJob, WorkerError};
use chrono::{DateTime, Utc};
use ou_jobs::{is_waiting_dedup_unique_violation, PgJobQueue, JOBS_NOTIFY_CHANNEL};
use sqlx::postgres::PgListener;
use sqlx::{PgPool, Row};
use std::time::Duration;
use tokio::sync::mpsc;

/// How many queue names heard but not yet read are kept: past that a wakeup
/// is dropped, as the queue's worker looks for jobs anyway.
pub(crate) const WAKEUPS_KEPT: usize = 256;

/// How long the listener waits after an error before listening again.
const LISTEN_AGAIN_AFTER: Duration = Duration::from_secs(1);

/// How often PostgreSQL is asked whether it still answers over the listening connection. When
/// its machine is gone without closing it, nothing else would ever say so (#17633).
const LISTENER_ASKED_EVERY: Duration = Duration::from_secs(30);

/// How long PostgreSQL has for that answer, and a new connection to listen.
const LISTENER_ANSWER_WAIT: Duration = Duration::from_secs(10);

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

/// The time by the database's clock, the one queued jobs fall due by.
pub(crate) async fn now(pool: &PgPool) -> Result<DateTime<Utc>, WorkerError> {
    sqlx::query_scalar("SELECT NOW()")
        .fetch_one(pool)
        .await
        .map_err(queue_error)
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

/// Queues the run of key `$4` due at `$5` unless one is queued or running for
/// that time (the active-key index). Where that time has passed already, as
/// it can while the run is on its way here, a run of it may be over too: only
/// then every job the table keeps is looked through for one.
const ENQUEUE_DUE_RUN_SQL: &str = r#"INSERT INTO "ou_jobs" ("queue", "payload", "priority", "max_attempts", "idempotency_key", "available_at")
   SELECT $1, $2, 0, $3, $4, $5::timestamptz
   WHERE CASE WHEN $5::timestamptz > NOW() THEN TRUE
              ELSE NOT EXISTS (SELECT 1 FROM "ou_jobs" WHERE "queue" = $1 AND "idempotency_key" = $4)
         END
   ON CONFLICT DO NOTHING"#;

/// Queues the run due at `due_at` once, however many servers ask and however
/// late: `false` means that there is, or was, a run of that time. One that
/// `is_late` says so to its job.
pub(crate) async fn enqueue_due_run(
    pool: &PgPool,
    queue: QueueName,
    job_name: &str,
    due_at: DateTime<Utc>,
    is_late: bool,
) -> Result<bool, WorkerError> {
    let queued = sqlx::query(ENQUEUE_DUE_RUN_SQL)
        .bind(queue.as_str())
        .bind(due_run_payload(job_name, due_at, is_late))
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
/// stall and goes back to the queue, or retires (`completed`) if a newer
/// `queued` sibling already holds its `(queue, waiting_dedup_key)`, or past
/// `$2` stalls fails with `$3`, into its dead letter with what it kept of its
/// attempts and the worker whose lease lapsed. It reads `ou-jobs`'
/// `idx_ou_jobs_running`: the queue's running jobs alone, by when their lease
/// lapses.
const RECLAIM_STALLED_SQL: &str = r#"WITH "lapsed" AS (
       SELECT "id", "locked_by", "queue", "waiting_dedup_key",
              COALESCE(("payload"->>'stalledCounter')::int, 0) + 1 AS "stalls"
       FROM "ou_jobs"
       WHERE "queue" = $1 AND "status" = 'running' AND "lease_expires_at" < NOW()
       FOR UPDATE SKIP LOCKED
   ),
   "classified" AS (
       SELECT "id", "locked_by", "waiting_dedup_key", "stalls",
              CASE
                  WHEN "stalls" > $2 THEN 'dead_letter'
                  WHEN "waiting_dedup_key" IS NOT NULL AND (
                      EXISTS (
                          SELECT 1 FROM "ou_jobs" w
                          WHERE w."queue" = "lapsed"."queue"
                            AND w."waiting_dedup_key" = "lapsed"."waiting_dedup_key"
                            AND w."status" = 'queued'
                      )
                      OR ROW_NUMBER() OVER (
                          PARTITION BY "waiting_dedup_key", ("stalls" > $2)
                          ORDER BY "id" DESC
                      ) > 1
                  ) THEN 'completed'
                  ELSE 'queued'
              END AS "next_status"
       FROM "lapsed"
   ),
   "moved" AS (
       UPDATE "ou_jobs" j
       SET "status" = c."next_status",
           "attempts" = CASE WHEN c."next_status" = 'queued'
                             THEN GREATEST(j."attempts" - 1, 0)
                             ELSE j."attempts" END,
           "payload" = CASE WHEN jsonb_typeof(j."payload") = 'object'
                            THEN jsonb_set(j."payload", '{stalledCounter}', to_jsonb(c."stalls"))
                            ELSE j."payload" END,
           "available_at" = CASE WHEN c."next_status" = 'queued' THEN NOW() ELSE j."available_at" END,
           "last_error" = CASE WHEN c."next_status" = 'dead_letter' THEN $3 ELSE j."last_error" END,
           "locked_by" = NULL,
           "lease_expires_at" = NULL,
           "updated_at" = NOW()
       FROM "classified" c
       WHERE j."id" = c."id"
       RETURNING j."id", j."queue", j."payload", j."attempts", j."status", j."last_error",
                 j."created_at", j."processed_at", c."locked_by", j."stack_trace", j."logs",
                 c."waiting_dedup_key"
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
          "status" = 'dead_letter' AS "failed",
          ("status" = 'queued' OR "waiting_dedup_key" IS NOT NULL) AS "should_notify"
   FROM "moved"
   ORDER BY "id""#;

/// BullMQ's stalled-job check on `ou_jobs` for any queue partition name: each
/// running job whose lease lapsed counts a stall (`stalledCounter`, kept in its
/// payload) and goes back to the queue (or retires when superseded by a newer
/// `queued` sibling sharing `(queue, waiting_dedup_key)`), the attempt it
/// stalled in given back; past `max_stalled_count` stalls it fails, into
/// `ou_job_dead_letters` too.
pub(crate) async fn reclaim_stalled_for_name(
    pool: &PgPool,
    queue_name: &str,
    max_stalled_count: u32,
) -> Result<Vec<StalledJob>, WorkerError> {
    let (stalled, should_notify) = match sqlx::query(RECLAIM_STALLED_SQL)
        .bind(queue_name)
        .bind(i64::from(max_stalled_count))
        .bind(STALLED_TOO_OFTEN)
        .fetch_all(pool)
        .await
    {
        Ok(rows) => {
            let mut stalled = Vec::with_capacity(rows.len());
            let mut should_notify = false;
            for row in &rows {
                stalled.push(stalled_job(row)?);
                let notify_row: bool = row.try_get("should_notify").map_err(queue_error)?;
                should_notify |= notify_row;
            }
            (stalled, should_notify)
        }
        Err(err) if is_waiting_dedup_unique_violation(&err) => {
            reclaim_stalled_per_row(pool, queue_name, max_stalled_count).await?
        }
        Err(err) => return Err(queue_error(err)),
    };
    if should_notify {
        let _ = sqlx::query("SELECT pg_notify($1, $2)")
            .bind(JOBS_NOTIFY_CHANNEL)
            .bind(queue_name)
            .execute(pool)
            .await;
    }
    Ok(stalled)
}

/// Per-row savepoint fallback used when a concurrent `enqueue()` inserts a
/// newer `queued` sibling for a `waiting_dedup_key` between `RECLAIM_STALLED_SQL`'s
/// snapshot and its unique index check. Retires any conflicting row cleanly so
/// stalled-job recovery never deadlocks on `23505`.
async fn reclaim_stalled_per_row(
    pool: &PgPool,
    queue_name: &str,
    max_stalled_count: u32,
) -> Result<(Vec<StalledJob>, bool), WorkerError> {
    let max_stalls = i64::from(max_stalled_count);
    let mut tx = pool.begin().await.map_err(queue_error)?;
    let rows = sqlx::query(
        r#"SELECT "id", "locked_by", "waiting_dedup_key",
                  COALESCE(("payload"->>'stalledCounter')::int, 0) + 1 AS "stalls"
           FROM "ou_jobs"
           WHERE "queue" = $1 AND "status" = 'running' AND "lease_expires_at" < NOW()
           ORDER BY "id" DESC
           FOR UPDATE SKIP LOCKED"#,
    )
    .bind(queue_name)
    .fetch_all(&mut *tx)
    .await
    .map_err(queue_error)?;

    let mut stalled = Vec::with_capacity(rows.len());
    let mut should_notify = false;

    for row in rows {
        let id: i64 = row.try_get("id").map_err(queue_error)?;
        let locked_by: Option<String> = row.try_get("locked_by").map_err(queue_error)?;
        let waiting_dedup_key: Option<String> =
            row.try_get("waiting_dedup_key").map_err(queue_error)?;
        let stalls: i32 = row.try_get("stalls").map_err(queue_error)?;

        if i64::from(stalls) > max_stalls {
            let moved = sqlx::query(
                r#"WITH "moved" AS (
                       UPDATE "ou_jobs" j
                       SET "status" = 'dead_letter',
                           "payload" = CASE WHEN jsonb_typeof(j."payload") = 'object'
                                            THEN jsonb_set(j."payload", '{stalledCounter}', to_jsonb($2))
                                            ELSE j."payload" END,
                           "last_error" = $3,
                           "locked_by" = NULL,
                           "lease_expires_at" = NULL,
                           "updated_at" = NOW()
                       WHERE j."id" = $1
                       RETURNING j."id", j."queue", j."payload", j."attempts", j."last_error",
                                 j."created_at", j."processed_at", j."stack_trace", j."logs"
                   ),
                   "failed" AS (
                       INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error",
                                                          "created_at", "processed_at", "processed_by", "stack_trace", "logs")
                       SELECT "id", "queue", "payload", "attempts", "last_error",
                              "created_at", "processed_at", $4, "stack_trace", "logs"
                       FROM "moved"
                   )
                   SELECT "id", COALESCE("payload"->>'jobName', 'unknown') AS "job_name", TRUE AS "failed"
                   FROM "moved""#,
            )
            .bind(id)
            .bind(stalls)
            .bind(STALLED_TOO_OFTEN)
            .bind(locked_by)
            .fetch_one(&mut *tx)
            .await
            .map_err(queue_error)?;
            stalled.push(stalled_job(&moved)?);
            should_notify |= waiting_dedup_key.is_some();
            continue;
        }

        if waiting_dedup_key.is_none() {
            let moved = sqlx::query(
                r#"UPDATE "ou_jobs" j
                   SET "status" = 'queued',
                       "attempts" = GREATEST(j."attempts" - 1, 0),
                       "payload" = CASE WHEN jsonb_typeof(j."payload") = 'object'
                                        THEN jsonb_set(j."payload", '{stalledCounter}', to_jsonb($2))
                                        ELSE j."payload" END,
                       "available_at" = NOW(),
                       "locked_by" = NULL,
                       "lease_expires_at" = NULL,
                       "updated_at" = NOW()
                   WHERE j."id" = $1
                   RETURNING j."id", COALESCE(j."payload"->>'jobName', 'unknown') AS "job_name", FALSE AS "failed""#,
            )
            .bind(id)
            .bind(stalls)
            .fetch_one(&mut *tx)
            .await
            .map_err(queue_error)?;
            stalled.push(stalled_job(&moved)?);
            should_notify = true;
            continue;
        }

        sqlx::query("SAVEPOINT ou_workers_reclaim_stalled_row")
            .execute(&mut *tx)
            .await
            .map_err(queue_error)?;
        let requeue = sqlx::query(
            r#"UPDATE "ou_jobs" j
               SET "status" = 'queued',
                   "attempts" = GREATEST(j."attempts" - 1, 0),
                   "payload" = CASE WHEN jsonb_typeof(j."payload") = 'object'
                                    THEN jsonb_set(j."payload", '{stalledCounter}', to_jsonb($2))
                                    ELSE j."payload" END,
                   "available_at" = NOW(),
                   "locked_by" = NULL,
                   "lease_expires_at" = NULL,
                   "updated_at" = NOW()
               WHERE j."id" = $1
               RETURNING j."id", COALESCE(j."payload"->>'jobName', 'unknown') AS "job_name", FALSE AS "failed""#,
        )
        .bind(id)
        .bind(stalls)
        .fetch_one(&mut *tx)
        .await;
        match requeue {
            Ok(moved) => {
                sqlx::query("RELEASE SAVEPOINT ou_workers_reclaim_stalled_row")
                    .execute(&mut *tx)
                    .await
                    .map_err(queue_error)?;
                stalled.push(stalled_job(&moved)?);
            }
            Err(err) if is_waiting_dedup_unique_violation(&err) => {
                sqlx::query("ROLLBACK TO SAVEPOINT ou_workers_reclaim_stalled_row")
                    .execute(&mut *tx)
                    .await
                    .map_err(queue_error)?;
                sqlx::query("RELEASE SAVEPOINT ou_workers_reclaim_stalled_row")
                    .execute(&mut *tx)
                    .await
                    .map_err(queue_error)?;
                let retired = sqlx::query(
                    r#"UPDATE "ou_jobs" j
                       SET "status" = 'completed',
                           "payload" = CASE WHEN jsonb_typeof(j."payload") = 'object'
                                            THEN jsonb_set(j."payload", '{stalledCounter}', to_jsonb($2))
                                            ELSE j."payload" END,
                           "locked_by" = NULL,
                           "lease_expires_at" = NULL,
                           "updated_at" = NOW()
                       WHERE j."id" = $1
                       RETURNING j."id", COALESCE(j."payload"->>'jobName', 'unknown') AS "job_name", FALSE AS "failed""#,
                )
                .bind(id)
                .bind(stalls)
                .fetch_one(&mut *tx)
                .await
                .map_err(queue_error)?;
                stalled.push(stalled_job(&retired)?);
            }
            Err(err) => return Err(queue_error(err)),
        }
        should_notify = true;
    }

    tx.commit().await.map_err(queue_error)?;
    stalled.sort_by_key(|job| job.id);
    Ok((stalled, should_notify))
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
    let listener = listen(queue).await?;
    let (heard, wakeups) = mpsc::channel(WAKEUPS_KEPT);
    tokio::spawn(hand_on_notifications(
        queue.clone(),
        listener,
        heard,
        LISTENER_ASKED_EVERY,
    ));
    Ok(wakeups)
}

async fn listen(queue: &PgJobQueue) -> Result<PgListener, WorkerError> {
    tokio::time::timeout(LISTENER_ANSWER_WAIT, queue.listen())
        .await
        .map_err(|_| queue_error(sqlx::query_read_timeout()))?
        .map_err(queue_error)
}

async fn hand_on_notifications(
    queue: PgJobQueue,
    mut listener: PgListener,
    heard: mpsc::Sender<String>,
    asked_every: Duration,
) {
    let mut asked = tokio::time::interval(asked_every);
    asked.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let notification = tokio::select! {
            () = heard.closed() => return,
            notification = listener.recv() => notification.map(Some),
            _ = asked.tick() => still_answers(&mut listener).await.map(|()| None),
        };
        match notification {
            Ok(Some(notification)) => {
                drop(heard.try_send(notification.payload().to_string()));
            }
            Ok(None) => {}
            Err(err) => {
                listen_again_later(&err).await;
                // It logs in with the password it was made with, which may be an old one by now.
                if let Ok(anew) = listen(&queue).await {
                    listener = anew;
                }
            }
        }
    }
}

/// Whether PostgreSQL still answers over the listening connection.
async fn still_answers(listener: &mut PgListener) -> Result<(), sqlx::Error> {
    let asked = sqlx::query("SELECT 1").execute(&mut **listener);
    match tokio::time::timeout(LISTENER_ANSWER_WAIT, asked).await {
        Ok(answer) => answer.map(drop),
        Err(_) => Err(sqlx::query_read_timeout()),
    }
}

async fn listen_again_later(err: &sqlx::Error) {
    tracing::warn!("Queue workers could not hear about queued jobs, and look for them every few seconds until they can again: {err}");
    tokio::time::sleep(LISTEN_AGAIN_AFTER).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue_backends::{PgQueueBackend, WorkerQueueBackend};
    use ou_jobs::EnqueueJob;
    use ou_testkit::{SilentRelay, TestPgDatabase, TestPgRole};
    use serde_json::json;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    /// The listener has a connection of its own. Once PostgreSQL's password is rotated, it opens
    /// the next with the one the queue's pool has by then (#17484).
    #[tokio::test]
    async fn queued_jobs_are_heard_of_again_after_the_password_was_rotated(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let role = ou_testkit::or_skip!(TestPgRole::create("the-first-password").await?);
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let options: PgConnectOptions = db.url().parse()?;
        let options = options
            .username(role.name())
            .options([("idle_session_timeout", "300000")]);
        let pool = PgPoolOptions::new()
            .connect_with(options.clone().password("the-first-password"))
            .await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;
        let mut wakeups = job_wakeups(&queue).await?;

        role.rotate("the-second-password").await?;
        pool.set_connect_options(options.password("the-second-password"));
        let heard = async {
            loop {
                // The first may be queued before anybody listens again.
                let job = EnqueueJob::new("Worker", json!({}));
                let queued = queue.enqueue(&job).await;
                let next = tokio::time::timeout(Duration::from_millis(500), wakeups.recv());
                if let (Ok(_), Ok(Some(heard))) = (queued, next.await) {
                    return heard;
                }
            }
        };
        let heard = tokio::time::timeout(Duration::from_secs(30), heard).await?;
        assert_eq!(heard, "Worker");
        Ok(())
    }

    /// When PostgreSQL's machine is gone without closing the listening connection, nothing would
    /// ever be heard on it again. It is asked over it, and once it does not answer the listener
    /// opens another (#17633).
    #[tokio::test]
    async fn queued_jobs_are_heard_of_again_after_postgres_fell_silent(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let relay = SilentRelay::start(db.url()).await?;
        let queue = PgJobQueue::new(db.connect().await?);
        queue.ensure_schema().await?;
        let behind_relay = PgJobQueue::new(PgPool::connect(relay.url()).await?);
        let listener = listen(&behind_relay).await?;
        let (heard, mut wakeups) = mpsc::channel(WAKEUPS_KEPT);
        let asked_every = Duration::from_millis(200);
        tokio::spawn(hand_on_notifications(
            behind_relay,
            listener,
            heard,
            asked_every,
        ));
        let job = EnqueueJob::new("Worker", json!({}));
        queue.enqueue(&job).await?;
        assert_eq!(wakeups.recv().await.as_deref(), Some("Worker"));

        relay.fall_silent();
        let heard = async {
            loop {
                // The first are queued before anybody listens again.
                let queued = queue.enqueue(&job).await;
                let next = tokio::time::timeout(Duration::from_millis(500), wakeups.recv());
                if let (Ok(_), Ok(Some(heard))) = (queued, next.await) {
                    return heard;
                }
            }
        };
        let within = 3 * LISTENER_ANSWER_WAIT;
        assert_eq!(tokio::time::timeout(within, heard).await?, "Worker");
        Ok(())
    }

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

    /// Regression test for #16362 (`R2-T6-01`): reclaiming stalled jobs or calling
    /// `move_to_delayed` on a `waiting_dedup_key` queue (`MonitorIngest`) when a
    /// newer `queued` sibling already holds `(queue, waiting_dedup_key)` must NEVER
    /// fail with `23505 unique_violation` on `idx_ou_jobs_waiting_dedup`.
    #[tokio::test]
    async fn reclaim_stalled_and_move_to_delayed_retire_superseded_waiting_dedup_jobs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let backend = PgQueueBackend::new(pool.clone());
        backend.ensure_schema().await?;
        let queue = QueueName::MonitorIngest;

        // 1. Seed a stalled `running` job + a newer `queued` sibling sharing
        //    `(MonitorIngest, waiting_dedup_key)`, PLUS a second unrelated stalled job.
        let mut monitor_job_1 = EnqueueJob::new(
            queue.as_str(),
            json!({ "jobName": "incoming-request-pending", "seq": 1 }),
        );
        monitor_job_1.waiting_dedup_key = Some("incoming-request-pending-m1".to_string());
        let first_id = backend
            .enqueue(&monitor_job_1)
            .await?
            .ok_or("enqueue first monitor job")?;
        let claimed_1 = backend
            .claim_next(queue, "dead-worker", Duration::from_secs(30))
            .await?
            .ok_or("claim first monitor job")?;
        assert_eq!(claimed_1.id, first_id);

        let mut monitor_job_2 = EnqueueJob::new(
            queue.as_str(),
            json!({ "jobName": "incoming-request-pending", "seq": 2 }),
        );
        monitor_job_2.waiting_dedup_key = Some("incoming-request-pending-m1".to_string());
        let sibling_id = backend
            .enqueue(&monitor_job_2)
            .await?
            .ok_or("enqueue sibling monitor job")?;
        assert_ne!(sibling_id, first_id);

        let unrelated_job = EnqueueJob::new(
            queue.as_str(),
            json!({ "jobName": "probe-ingest", "seq": 99 }),
        );
        let unrelated_id = backend
            .enqueue(&unrelated_job)
            .await?
            .ok_or("enqueue unrelated job")?;
        let claimed_unrelated = backend
            .claim_next(queue, "dead-worker", Duration::from_secs(30))
            .await?
            .ok_or("claim unrelated job")?;
        assert_eq!(claimed_unrelated.id, unrelated_id);

        // Expire both running leases.
        sqlx::query(
            r#"UPDATE "ou_jobs" SET "lease_expires_at" = NOW() - INTERVAL '5 seconds'
               WHERE "id" = ANY($1)"#,
        )
        .bind(vec![first_id, unrelated_id])
        .execute(&pool)
        .await?;

        // Before reclaim, sibling is blocked behind the stalled running job.
        assert!(backend
            .claim_next(queue, "healthy-worker", Duration::from_secs(30))
            .await?
            .is_none());

        let mut listener = PgJobQueue::new(pool.clone()).listen().await?;
        let reclaimed = backend.reclaim_stalled(queue, 1).await?;
        assert_eq!(reclaimed.len(), 2);
        assert!(reclaimed.iter().all(|j| !j.failed));

        // Wakeup notification was emitted so idle workers immediately pick up the sibling.
        let notice = tokio::time::timeout(Duration::from_secs(5), listener.recv()).await??;
        assert_eq!(notice.payload(), queue.as_str());

        // Superseded stalled job was retired (`completed`); unrelated stalled job was requeued.
        let first_status: String =
            sqlx::query_scalar(r#"SELECT "status" FROM "ou_jobs" WHERE "id" = $1"#)
                .bind(first_id)
                .fetch_one(&pool)
                .await?;
        let unrelated_status: String =
            sqlx::query_scalar(r#"SELECT "status" FROM "ou_jobs" WHERE "id" = $1"#)
                .bind(unrelated_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(first_status, "completed");
        assert_eq!(unrelated_status, "queued");

        // Both the waiting sibling and the requeued unrelated job are immediately claimable.
        let mut claimed_ids = Vec::new();
        while let Some(job) = backend
            .claim_next(queue, "healthy-worker", Duration::from_secs(30))
            .await?
        {
            claimed_ids.push(job.id);
            backend.ack(job.id, "healthy-worker").await?;
        }
        assert!(claimed_ids.contains(&sibling_id), "{claimed_ids:?}");
        assert!(claimed_ids.contains(&unrelated_id), "{claimed_ids:?}");

        // 2. `move_to_delayed` (graceful shutdown hand-back) when a newer `queued`
        //    sibling shares `(queue, waiting_dedup_key)` retires the superseded job
        //    cleanly and unblocks the sibling immediately.
        let mut handback_1 = EnqueueJob::new(
            queue.as_str(),
            json!({ "jobName": "monitor-sweep-evaluation", "seq": 1 }),
        );
        handback_1.waiting_dedup_key = Some("monitor-sweep-m2".to_string());
        let hb_1_id = backend.enqueue(&handback_1).await?.ok_or("enqueue hb1")?;
        let _ = backend
            .claim_next(queue, "draining-worker", Duration::from_secs(30))
            .await?
            .ok_or("claim hb1")?;

        let mut handback_2 = EnqueueJob::new(
            queue.as_str(),
            json!({ "jobName": "monitor-sweep-evaluation", "seq": 2 }),
        );
        handback_2.waiting_dedup_key = Some("monitor-sweep-m2".to_string());
        let hb_2_id = backend.enqueue(&handback_2).await?.ok_or("enqueue hb2")?;

        let moved = backend
            .move_to_delayed(hb_1_id, "draining-worker", Duration::ZERO)
            .await?;
        assert!(moved);
        let hb_1_status: String =
            sqlx::query_scalar(r#"SELECT "status" FROM "ou_jobs" WHERE "id" = $1"#)
                .bind(hb_1_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(hb_1_status, "completed");

        let next_claimed = backend
            .claim_next(queue, "fresh-worker", Duration::from_secs(30))
            .await?
            .ok_or("sibling after move_to_delayed should be claimable")?;
        assert_eq!(next_claimed.id, hb_2_id);
        backend.ack(hb_2_id, "fresh-worker").await?;

        // 3. Direct test of `reclaim_stalled_per_row` savepoint fallback covering:
        //    exceeded stalls (dead_letter), plain job (requeued), dedup without sibling (requeued),
        //    and dedup with existing queued sibling (retired via SAVEPOINT 23505 recovery).
        let dead_id: i64 = sqlx::query_scalar(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "attempts", "max_attempts",
                                      "waiting_dedup_key", "locked_by", "lease_expires_at")
               VALUES ('PerRowStallQ', '{"jobName":"dead-job","stalledCounter":1}', 'running',
                       1, 3, 'k-dead', 'w-dead', NOW() - INTERVAL '5s')
               RETURNING "id""#,
        )
        .fetch_one(&pool)
        .await?;
        let plain_id: i64 = sqlx::query_scalar(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "attempts", "max_attempts",
                                      "locked_by", "lease_expires_at")
               VALUES ('PerRowStallQ', '{"jobName":"plain-job"}', 'running',
                       1, 3, 'w-plain', NOW() - INTERVAL '5s')
               RETURNING "id""#,
        )
        .fetch_one(&pool)
        .await?;
        let free_id: i64 = sqlx::query_scalar(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "attempts", "max_attempts",
                                      "waiting_dedup_key", "locked_by", "lease_expires_at")
               VALUES ('PerRowStallQ', '{"jobName":"free-job"}', 'running',
                       1, 3, 'k-free', 'w-free', NOW() - INTERVAL '5s')
               RETURNING "id""#,
        )
        .fetch_one(&pool)
        .await?;
        let sup_id: i64 = sqlx::query_scalar(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "attempts", "max_attempts",
                                      "waiting_dedup_key", "locked_by", "lease_expires_at")
               VALUES ('PerRowStallQ', '{"jobName":"sup-job"}', 'running',
                       1, 3, 'k-sup', 'w-sup', NOW() - INTERVAL '5s')
               RETURNING "id""#,
        )
        .fetch_one(&pool)
        .await?;
        let _sup_sibling_id: i64 = sqlx::query_scalar(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "attempts", "max_attempts",
                                      "waiting_dedup_key")
               VALUES ('PerRowStallQ', '{"jobName":"sup-job","seq":2}', 'queued', 0, 3, 'k-sup')
               RETURNING "id""#,
        )
        .fetch_one(&pool)
        .await?;

        let (per_row_stalled, should_notify) =
            reclaim_stalled_per_row(&pool, "PerRowStallQ", 1).await?;
        assert!(should_notify);
        assert_eq!(per_row_stalled.len(), 4);
        assert!(per_row_stalled.iter().any(|j| j.id == dead_id && j.failed));
        assert!(per_row_stalled.iter().any(|j| j.id == sup_id && !j.failed));

        let per_row_statuses: Vec<(i64, String)> = sqlx::query_as(
            r#"SELECT "id", "status" FROM "ou_jobs" WHERE "id" = ANY($1) ORDER BY "id""#,
        )
        .bind(vec![dead_id, plain_id, free_id, sup_id])
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            per_row_statuses,
            vec![
                (dead_id, "dead_letter".to_string()),
                (plain_id, "queued".to_string()),
                (free_id, "queued".to_string()),
                (sup_id, "completed".to_string()),
            ]
        );
        Ok(())
    }
}
