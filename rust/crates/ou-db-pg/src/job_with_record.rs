//! A job that is queued with a record, or with a change of one, in the transaction that writes it:
//! once the record is there, so is its job, whatever happens to the server next.

use ou_runtime::app_metrics::worker::{count_enqueue, Enqueued};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use std::time::Duration;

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
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at")
               VALUES ($1, $2, 'queued', $3, NOW() + make_interval(secs => $4))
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
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "waiting_dedup_key", "available_at")
               VALUES ($1, $2, 'queued', $3, NOW() + make_interval(secs => $4))"#,
            conn,
        )
        .await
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

    /// Runs `insert`, which is given the queue, the payload, the job's name and how long it waits.
    async fn insert(
        &self,
        insert: &'static str,
        conn: &mut PgConnection,
    ) -> Result<(), sqlx::Error> {
        let queued = sqlx::query(insert)
            .bind(self.queue)
            .bind(&self.payload)
            .bind(&self.idempotency_key)
            .bind(self.held_for.as_secs_f64())
            .execute(conn)
            .await;
        count_enqueue(
            self.queue,
            Enqueued::of_insert(&queued.as_ref().map(|done| done.rows_affected())),
        );
        queued.map(|_| ())
    }

    /// Lets the job run now, if it still waits.
    pub async fn let_go(&self, pool: &PgPool) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "ou_jobs"
               SET "available_at" = LEAST("available_at", NOW()), "updated_at" = NOW()
               WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" = 'queued'"#,
        )
        .bind(self.queue)
        .bind(&self.idempotency_key)
        .execute(pool)
        .await
        .map(|_| ())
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
