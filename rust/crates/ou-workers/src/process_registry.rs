//! [`PgProcessRegistry`]: the schedule claims of [`ProcessRegistry`] in
//! PostgreSQL, shared by every replica, as Node keeps its own in Valkey.
//!
//! A claim says which release runs a schedule, so a worker of another
//! release that takes a run of a job it has no executor for knows whether a
//! running server still schedules it (`UnknownWorkerJob`). Node keeps
//! `queue:schedule-claim:<queue>:<job>` in Valkey, set to the release for ten
//! minutes and renewed every minute. These claims are kept apart from
//! Node's, in `ou_cron_leases` (a row `schedule-claim:<queue>:<job>`, its
//! `owner_id` the release, its `lease_expires_at` when the claim lapses):
//! Node schedules its runs in Valkey and Rust in `ou_jobs`, so a claim of
//! one says nothing of the other's schedules, and a Rust claim in Node's
//! keys would keep Node from retiring a schedule nobody runs.

use crate::execution::ProcessRegistry;
use crate::queues::QueueName;
use async_trait::async_trait;
use ou_jobs::{queue_worker_lease_name, PgJobQueue, QUEUE_WORKER_HEARTBEAT_PREFIX};
use sqlx::{PgPool, Row};
use std::time::Duration;

/// The `ou_cron_leases` row prefix of a schedule claim.
pub const SCHEDULE_CLAIM_PREFIX: &str = "schedule-claim:";

/// The `ou_cron_leases` row of `worker_id`'s heartbeat on `queue` (`queue-worker:<queue>:<worker>`).
pub fn queue_worker_row(queue: QueueName, worker_id: &str) -> String {
    let _ = QUEUE_WORKER_HEARTBEAT_PREFIX;
    queue_worker_lease_name(queue.as_str(), worker_id)
}

/// [`ProcessRegistry`] on PostgreSQL's `ou_cron_leases`.
#[derive(Debug, Clone)]
pub struct PgProcessRegistry {
    pool: PgPool,
}

impl PgProcessRegistry {
    /// A registry on `pool`'s `ou_cron_leases` (made by
    /// [`crate::PgQueueBackend::ensure_schema`]).
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

/// The `ou_cron_leases` row of `job_name`'s schedule claim on `queue`.
pub fn schedule_claim_row(queue: QueueName, job_name: &str) -> String {
    format!("{SCHEDULE_CLAIM_PREFIX}{}:{job_name}", queue.as_str())
}

fn said(err: sqlx::Error) -> String {
    err.to_string()
}

#[async_trait]
impl ProcessRegistry for PgProcessRegistry {
    /// Claims the schedule for `app_version` for `ttl`, whoever claimed it
    /// before: as Node's `SET ... PX`, the last release to claim it has it.
    async fn claim_schedule(
        &self,
        queue: QueueName,
        job_name: &str,
        app_version: &str,
        ttl: Duration,
    ) -> Result<(), String> {
        sqlx::query(
            r#"INSERT INTO "ou_cron_leases" ("job_name", "owner_id", "lease_expires_at", "updated_at")
               VALUES ($1, $2, NOW() + make_interval(secs => $3), NOW())
               ON CONFLICT ("job_name") DO UPDATE
               SET "owner_id" = EXCLUDED."owner_id",
                   "lease_expires_at" = EXCLUDED."lease_expires_at",
                   "updated_at" = NOW()"#,
        )
        .bind(schedule_claim_row(queue, job_name))
        .bind(app_version)
        .bind(ttl.as_secs_f64().max(0.001))
        .execute(&self.pool)
        .await
        .map_err(said)?;
        Ok(())
    }

    async fn get_schedule_claim(
        &self,
        queue: QueueName,
        job_name: &str,
    ) -> Result<Option<String>, String> {
        let row = sqlx::query(
            r#"SELECT "owner_id" FROM "ou_cron_leases"
               WHERE "job_name" = $1 AND "lease_expires_at" > NOW()"#,
        )
        .bind(schedule_claim_row(queue, job_name))
        .fetch_optional(&self.pool)
        .await
        .map_err(said)?;
        row.map(|row| row.try_get("owner_id").map_err(said))
            .transpose()
    }

    /// Retires a schedule no running release claims: its queued runs are
    /// removed, so none of them reaches a worker. Nothing marks it retired:
    /// a server that runs the job queues its next run when that falls due.
    async fn retire_schedule(
        &self,
        queue: QueueName,
        job_name: &str,
        _retired_by_version: &str,
    ) -> Result<u64, String> {
        let removed = sqlx::query(
            r#"DELETE FROM "ou_jobs"
               WHERE "queue" = $1 AND "status" = 'queued'
                 AND "payload"->>'jobName' = $2
                 AND "payload"->'isScheduledRun' = 'true'::jsonb"#,
        )
        .bind(queue.as_str())
        .bind(job_name)
        .execute(&self.pool)
        .await
        .map_err(said)?;
        Ok(removed.rows_affected())
    }

    /// The releases that claim a schedule now, by name.
    async fn active_releases(&self) -> Result<Vec<String>, String> {
        let rows = sqlx::query(
            r#"SELECT DISTINCT "owner_id" FROM "ou_cron_leases"
               WHERE starts_with("job_name", $1) AND "lease_expires_at" > NOW()
               ORDER BY "owner_id""#,
        )
        .bind(SCHEDULE_CLAIM_PREFIX)
        .fetch_all(&self.pool)
        .await
        .map_err(said)?;
        rows.iter()
            .map(|row| row.try_get("owner_id").map_err(said))
            .collect()
    }

    async fn heartbeat_queue_workers(
        &self,
        queues: &[QueueName],
        worker_id: &str,
        app_version: &str,
        ttl: Duration,
    ) -> Result<(), String> {
        let names: Vec<&str> = queues.iter().map(|q| q.as_str()).collect();
        PgJobQueue::new(self.pool.clone())
            .heartbeat_queue_workers(&names, worker_id, Some(app_version), ttl)
            .await
            .map_err(|err| err.to_string())
    }

    async fn remove_queue_worker(
        &self,
        queues: &[QueueName],
        worker_id: &str,
    ) -> Result<u64, String> {
        let names: Vec<&str> = queues.iter().map(|q| q.as_str()).collect();
        PgJobQueue::new(self.pool.clone())
            .remove_queue_worker(&names, worker_id)
            .await
            .map_err(|err| err.to_string())
    }
}
