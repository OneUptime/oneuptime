//! A job that is queued with a record, or with a change of one, in the transaction that writes it:
//! once the record is there, so is its job, whatever happens to the server next.

use ou_runtime::app_metrics::worker::{count_enqueue, Enqueued};
use ou_runtime::own_telemetry::with_queueing_trace;
use serde_json::Value;
use sqlx::{PgConnection, PgExecutor, PgPool};
use std::borrow::Cow;
use std::time::Duration;

mod turns;

pub use turns::next_turn;

/// Where the payload of a job that gathers says its name ([`JobWithRecord::gather_on`]).
const GATHERS_AS: &str = "gathersAs";

/// Where a payload says that its job stands behind the others of its queue: one of which thousands
/// can come at once, and none of what the queue runs by the clock is to wait for them.
pub const BEHIND_THE_OTHERS: &str = "isBehindTheOthers";

/// The turn of a job that stands behind the others, whose is 0.
const TURN_BEHIND_THE_OTHERS: i32 = -10;

/// The job a create queues with its record ([`crate::hooks::OnCreate::job`]), or an update with
/// each row it writes ([`crate::hooks::UpdateBy::jobs`]).
#[derive(Debug, Clone, PartialEq)]
pub struct JobWithRecord {
    /// The queue it waits in.
    pub queue: &'static str,
    /// What names it in its queue: while one of that name waits or runs, no second is queued.
    pub idempotency_key: String,
    /// What the job is told.
    pub payload: Value,
    /// How long it waits before it runs by itself.
    pub held_for: Duration,
}

impl JobWithRecord {
    /// Queues the job on `conn`, in the transaction that one is in. A database without the
    /// queue's table, which only a unit test has, is left as it is.
    pub async fn queue_on(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        if !self.has_queue(conn).await? {
            return Ok(());
        }
        self.insert(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at", "priority")
               VALUES ($1, $2, 'queued', $3, NOW() + make_interval(secs => $4), $5)
               ON CONFLICT DO NOTHING"#,
            conn,
        )
        .await
    }

    /// [`Self::queue_on`] for a job that is tried again until it is done, however often that is:
    /// its queue gives up another after a few tries.
    pub async fn queue_until_done_on(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        if !self.has_queue(conn).await? {
            return Ok(());
        }
        self.insert(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at",
                                      "max_attempts")
               VALUES ($1, $2, 'queued', $3, NOW() + make_interval(secs => $4), 2147483647)
               ON CONFLICT DO NOTHING"#,
            conn,
        )
        .await
    }

    /// [`Self::queue_on`] for news of which only the latest counts: the job of that name that
    /// still waits, or waits for another try, is taken off the queue, and one that runs comes to
    /// its end before this one begins.
    pub async fn queue_latest_on(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        if !self.has_queue(conn).await? {
            return Ok(());
        }
        sqlx::query(
            r#"DELETE FROM "ou_jobs"
               WHERE "queue" = $1 AND "waiting_dedup_key" = $2 AND "status" = 'queued'"#,
        )
        .bind(self.queue)
        .bind(&self.idempotency_key)
        .execute(&mut *conn)
        .await?;
        self.insert(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "waiting_dedup_key", "available_at", "priority")
               VALUES ($1, $2, 'queued', $3, NOW() + make_interval(secs => $4), $5)"#,
            conn,
        )
        .await
    }

    /// [`Self::queue_on`] for a job that gathers: while one of its name waits, what this one has in
    /// `list`, a path in its payload, is added to that one, which runs when it would have. As it
    /// runs it takes all it gathered ([`take_gathered`]), and what comes later waits in a job of
    /// its own. One whose list holds `most` gets no more: the next is begun.
    pub async fn gather_on(
        &self,
        conn: &mut PgConnection,
        list: &[&str],
        most: i32,
    ) -> Result<(), sqlx::Error> {
        if !self.has_queue(conn).await? {
            return Ok(());
        }
        let is_new = self.gather(conn, list, most).await;
        self.count_queued(&is_new);
        is_new.map(|_| ())
    }

    /// Counts the job as queued if it `is_new`, and not one that was there.
    fn count_queued(&self, is_new: &Result<bool, sqlx::Error>) {
        let outcome = match is_new {
            Ok(true) => Enqueued::Enqueued,
            Ok(false) => Enqueued::Deduplicated,
            Err(_) => Enqueued::Error,
        };
        count_enqueue(self.queue, outcome);
    }

    /// [`Self::queue_on`] for a job that is told more as time goes on: where one of its name waits
    /// or runs, `part`, a path in its payload, becomes what it is in this one's. One that runs is
    /// handed that when it is tried another time.
    pub async fn queue_or_tell_on(
        &self,
        conn: &mut PgConnection,
        part: &[&str],
    ) -> Result<(), sqlx::Error> {
        if !self.has_queue(conn).await? {
            return Ok(());
        }
        let is_new = sqlx::query_scalar(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at")
               VALUES ($1, $2, 'queued', $3, NOW() + make_interval(secs => $4))
               ON CONFLICT ("queue", "idempotency_key")
               WHERE "idempotency_key" IS NOT NULL AND "status" IN ('queued', 'running')
               DO UPDATE SET
                   "payload" = jsonb_set("ou_jobs"."payload", $5, EXCLUDED."payload" #> $5),
                   "updated_at" = NOW()
               RETURNING (xmax = 0)"#,
        )
        .bind(self.queue)
        .bind(&*with_queueing_trace(Cow::Borrowed(&self.payload)))
        .bind(&self.idempotency_key)
        .bind(self.held_for.as_secs_f64())
        .bind(part)
        .fetch_one(conn)
        .await;
        self.count_queued(&is_new);
        is_new.map(|_: bool| ())
    }

    /// Whether the job is a new one, and not one that waited.
    async fn gather(
        &self,
        conn: &mut PgConnection,
        list: &[&str],
        most: i32,
    ) -> Result<bool, sqlx::Error> {
        let turn = turns::next_turn(conn, self.queue, &self.payload).await?;
        loop {
            // One that runs and still goes by the name has not taken what it gathered yet.
            let is_new: Option<bool> = sqlx::query_scalar(
                r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at", "priority")
                   VALUES ($1, $2::jsonb || jsonb_build_object($7::text, $3::text), 'queued', $3,
                           NOW() + make_interval(secs => $4), $8)
                   ON CONFLICT ("queue", "idempotency_key")
                   WHERE "idempotency_key" IS NOT NULL AND "status" IN ('queued', 'running')
                   DO UPDATE SET
                       "payload" = jsonb_set("ou_jobs"."payload", $5,
                           ("ou_jobs"."payload" #> $5) || (EXCLUDED."payload" #> $5)),
                       "updated_at" = NOW()
                   WHERE "ou_jobs"."status" = 'running'
                      OR jsonb_array_length("ou_jobs"."payload" #> $5) < $6
                   RETURNING (xmax = 0)"#,
            )
            .bind(self.queue)
            .bind(&*with_queueing_trace(Cow::Borrowed(&self.payload)))
            .bind(&self.idempotency_key)
            .bind(self.held_for.as_secs_f64())
            .bind(list)
            .bind(most)
            .bind(GATHERS_AS)
            .bind(turn)
            .fetch_optional(&mut *conn)
            .await?;
            if let Some(is_new) = is_new {
                return Ok(is_new);
            }
            // The one that waits is full.
            stop_gathering(&mut *conn, self.queue, &self.idempotency_key, "queued").await?;
        }
    }

    async fn has_queue(&self, conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
        let has_queue: bool = sqlx::query_scalar(r#"SELECT to_regclass('ou_jobs') IS NOT NULL"#)
            .fetch_one(conn)
            .await?;
        if !has_queue {
            tracing::warn!(
                queue = self.queue,
                "there is no table of jobs, so a new record has none"
            );
        }
        Ok(has_queue)
    }

    async fn turn(&self, conn: &mut PgConnection) -> Result<i32, sqlx::Error> {
        if self.payload.get(BEHIND_THE_OTHERS) == Some(&Value::Bool(true)) {
            return Ok(TURN_BEHIND_THE_OTHERS);
        }
        turns::next_turn(conn, self.queue, &self.payload).await
    }

    /// Runs `insert`, which is given the queue, the payload, the job's name, how long it waits and
    /// its turn.
    async fn insert(
        &self,
        insert: &'static str,
        conn: &mut PgConnection,
    ) -> Result<(), sqlx::Error> {
        let queued = match self.turn(conn).await {
            Ok(turn) => {
                sqlx::query(insert)
                    .bind(self.queue)
                    .bind(&*with_queueing_trace(Cow::Borrowed(&self.payload)))
                    .bind(&self.idempotency_key)
                    .bind(self.held_for.as_secs_f64())
                    .bind(turn)
                    .execute(conn)
                    .await
            }
            Err(error) => Err(error),
        };
        count_enqueue(
            self.queue,
            Enqueued::of_insert(&queued.as_ref().map(|done| done.rows_affected())),
        );
        queued.map(|_| ())
    }

    /// Lets the job run now, if it still waits.
    pub async fn let_go(&self, pool: &PgPool) -> Result<(), sqlx::Error> {
        let_go(
            pool,
            self.queue,
            std::slice::from_ref(&self.idempotency_key),
        )
        .await
    }

    /// [`Self::let_go`], for a job that is told only now what it is to do, and is tried `most`
    /// times at most. Whether it still waited: one that did not has run as it was queued.
    pub async fn let_go_with(
        &self,
        pool: &PgPool,
        payload: &Value,
        most: i32,
    ) -> Result<bool, sqlx::Error> {
        let told = sqlx::query(
            r#"UPDATE "ou_jobs"
               SET "payload" = $3, "max_attempts" = $4,
                   "available_at" = LEAST("available_at", NOW()), "updated_at" = NOW()
               WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" = 'queued'"#,
        )
        .bind(self.queue)
        .bind(&self.idempotency_key)
        .bind(&*with_queueing_trace(Cow::Borrowed(payload)))
        .bind(most)
        .execute(pool)
        .await?;
        Ok(told.rows_affected() > 0)
    }

    /// Takes the job off its queue, if it still waits: what it is for is done.
    pub async fn take_back(&self, pool: &PgPool) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"DELETE FROM "ou_jobs"
               WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" = 'queued'"#,
        )
        .bind(self.queue)
        .bind(&self.idempotency_key)
        .execute(pool)
        .await
        .map(|_| ())
    }
}

/// Lets the jobs called `names` run now, those of them that still wait in `queue`.
pub async fn let_go(pool: &PgPool, queue: &str, names: &[String]) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "ou_jobs"
           SET "available_at" = LEAST("available_at", NOW()), "updated_at" = NOW()
           WHERE "queue" = $1 AND "status" = 'queued'
             AND ("idempotency_key" = ANY($2) OR "waiting_dedup_key" = ANY($2))"#,
    )
    .bind(queue)
    .bind(names)
    .execute(pool)
    .await
    .map(|_| ())
}

/// What a job of `queue` that runs with `payload` is to do: all that it gathered until now, for one
/// that gathers ([`JobWithRecord::gather_on`]). It gathers no more from here on, and has the same
/// again when it is tried another time. None when another run of it took that.
pub async fn take_gathered(
    pool: &PgPool,
    queue: &str,
    payload: &Value,
) -> Result<Option<Value>, sqlx::Error> {
    match payload.get(GATHERS_AS).and_then(Value::as_str) {
        Some(name) => stop_gathering(pool, queue, name, "running").await,
        None => Ok(Some(payload.clone())),
    }
}

/// Has the job called `name` that is in `status` gather no more: it goes by a name of its own from
/// here on. Answers its payload; none without such a job.
async fn stop_gathering(
    executor: impl PgExecutor<'_>,
    queue: &str,
    name: &str,
    status: &str,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(
        r#"UPDATE "ou_jobs"
           SET "idempotency_key" = "idempotency_key" || ':' || "id",
               "payload" = "payload" - $4::text, "updated_at" = NOW()
           WHERE "queue" = $1 AND "idempotency_key" = $2
             AND "status" IN ('queued', 'running') AND "status" = $3
           RETURNING "payload""#,
    )
    .bind(queue)
    .bind(name)
    .bind(status)
    .bind(GATHERS_AS)
    .fetch_optional(executor)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_jobs::PgJobQueue;
    use ou_runtime::own_telemetry::own_telemetry_collector;
    use ou_testkit::TestPgDatabase;
    use serde_json::json;
    use tracing::Instrument;

    /// So that the job's own trace can go back to that of the request which wrote the record.
    #[tokio::test]
    async fn a_job_says_which_trace_its_record_was_written_in(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let collector = own_telemetry_collector();
        collector.configure(false, true, false, 1.0);
        let tee = collector.tee_subscriber(tracing::Dispatch::none());
        let _traces = tracing::subscriber::set_default(tee);

        let job = JobWithRecord {
            queue: "Traced",
            idempotency_key: "a record".to_string(),
            payload: json!({ "jobName": "Alone" }),
            held_for: Duration::ZERO,
        };
        let mut conn = pool.acquire().await?;
        let queued = async {
            job.queue_on(&mut conn).await?;
            job.queue_latest_on(&mut conn).await
        };
        queued.instrument(tracing::info_span!("request")).await?;
        let request = collector.drain_spans(100);
        let request = request.last().ok_or("the request made no span")?;
        let queued_by = format!("00-{}-{}-01", request.trace_id, request.span_id);
        let said: Vec<Option<String>> = sqlx::query_scalar(
            r#"SELECT "payload" #>> '{_oneuptimeTraceContext,traceparent}' FROM "ou_jobs""#,
        )
        .fetch_all(&mut *conn)
        .await?;
        assert_eq!(said, [Some(queued_by.clone()), Some(queued_by)]);
        Ok(())
    }
}
