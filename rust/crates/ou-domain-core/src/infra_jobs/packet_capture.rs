//! The two clocks of a packet capture, run as jobs because no probe is there to run them
//! (Node's `Jobs/PacketCapture/SweepPacketCaptures.ts`, with `PacketCaptureService`'s
//! `failStaleCaptures` and `deleteExpiredCaptures`):
//!
//! - every minute, captures nobody will finish are failed, with the reason
//!   ([`fail_stale_captures`]). One its probe did not pick up within five minutes
//!   (disconnected, or captures turned off), one its probe stopped naming (restarted, lost its
//!   connection), and one past its duration and upload grace. Otherwise a capture would sit
//!   Pending or Running for ever, holding one of its probe's two capture slots.
//! - every hour, captures older than the retention period are deleted with their files
//!   ([`delete_expired_captures`]). A capture holds the traffic itself, so it is kept for the
//!   investigation, not for ever.
//!
//! Both write as Node's raw SQL does: past the records' hooks, which nothing here needs (the
//! audit log leaves the columns the stale sweep writes out, and the retention sweep is
//! OneUptime's own bookkeeping).

use super::brand_text;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use std::sync::Arc;

/// Node's name of the stale capture sweep.
pub const FAIL_STALE_CAPTURES: &str = "PacketCapture:FailStaleCaptures";

/// Node's name of the retention sweep.
pub const DELETE_EXPIRED_CAPTURES: &str = "PacketCapture:DeleteExpiredCaptures";

/// How long a capture is kept, finished or not (`PACKET_CAPTURE_RETENTION_IN_DAYS`).
pub const PACKET_CAPTURE_RETENTION_IN_DAYS: i64 = 7;

/// How long a capture waits for its probe to pick it up
/// (`PACKET_CAPTURE_PICKUP_TIMEOUT_IN_MINUTES`).
pub const PACKET_CAPTURE_PICKUP_TIMEOUT_IN_MINUTES: i64 = 5;

/// How long past its duration a running capture has to upload what it captured
/// (`PACKET_CAPTURE_UPLOAD_GRACE_IN_MINUTES`).
pub const PACKET_CAPTURE_UPLOAD_GRACE_IN_MINUTES: i64 = 10;

/// How long a running capture may go without its probe naming it
/// (`PACKET_CAPTURE_HEARTBEAT_TIMEOUT_IN_MINUTES`).
pub const PACKET_CAPTURE_HEARTBEAT_TIMEOUT_IN_MINUTES: i64 = 2;

/// How many expired captures the retention sweep deletes per statement
/// (`RETENTION_BATCH_SIZE`).
pub const RETENTION_BATCH_SIZE: i64 = 200;

/// Why a capture its probe did not pick up was failed (`PICKUP_TIMEOUT_MESSAGE`).
pub const PICKUP_TIMEOUT_MESSAGE: &str = "The probe did not pick up this capture within 5 minutes. Check that the probe is connected and that packet capture is still turned on.";

/// Why a capture its probe stopped naming was failed (`HEARTBEAT_TIMEOUT_MESSAGE`). It names
/// the product, so Node writes it in the installation's own name
/// (`ProductBrandingText.brandText`).
pub const HEARTBEAT_TIMEOUT_MESSAGE: &str = "The probe stopped reporting on this capture. It may have restarted or lost its connection to OneUptime.";

/// Why a capture past its duration and upload grace was failed (`UPLOAD_TIMEOUT_MESSAGE`).
pub const UPLOAD_TIMEOUT_MESSAGE: &str = "The probe did not upload this capture in time.";

/// The statuses the sweeps read and write (`PacketCaptureStatus`).
mod status {
    pub(super) const PENDING: &str = "Pending";
    pub(super) const RUNNING: &str = "Running";
    pub(super) const FAILED: &str = "Failed";
}

/// A capture still Pending, created before `$4`.
const FAIL_NOT_PICKED_UP: &str = r#"
        UPDATE "PacketCapture"
        SET "status" = $1, "statusMessage" = $2,
            "completedAt" = now(), "updatedAt" = now()
        WHERE "status" = $3
          AND "createdAt" < $4
          AND "deletedAt" IS NULL
        RETURNING "_id"
      "#;

/// A capture still Running whose duration ended before `$4`.
const FAIL_PAST_DEADLINE: &str = r#"
        UPDATE "PacketCapture"
        SET "status" = $1, "statusMessage" = $2,
            "completedAt" = now(), "updatedAt" = now()
        WHERE "status" = $3
          AND "startedAt" + ("maxDurationInSeconds" * INTERVAL '1 second') < $4
          AND "deletedAt" IS NULL
        RETURNING "_id"
      "#;

/// A capture still Running that nothing wrote since `$4`.
const FAIL_NOT_HEARD_FROM: &str = r#"
        UPDATE "PacketCapture"
        SET "status" = $1, "statusMessage" = $2,
            "completedAt" = now(), "updatedAt" = now()
        WHERE "status" = $3
          AND "updatedAt" < $4
          AND "deletedAt" IS NULL
        RETURNING "_id"
      "#;

/// One batch of the retention sweep: the oldest `$2` captures created before `$1`, and their
/// files, in one self-committing statement, so a capture and its file go together or not at
/// all (OneUptime issue #8929). A capture's foreign key to its file (ON DELETE SET NULL) is
/// checked at the end of the statement, when the captures it would set are gone; a file
/// something else still holds refuses its delete, and the whole batch with it.
const DELETE_EXPIRED_BATCH: &str = r#"
          WITH "expired" AS (
            DELETE FROM "PacketCapture"
            WHERE "_id" IN (
              SELECT "_id" FROM "PacketCapture"
              WHERE "createdAt" < $1
              ORDER BY "createdAt" ASC
              LIMIT $2
            )
            RETURNING "_id", "fileId"
          ), "files" AS (
            DELETE FROM "File"
            WHERE "_id" IN (
              SELECT "fileId" FROM "expired" WHERE "fileId" IS NOT NULL
            )
          )
          SELECT "_id" FROM "expired"
        "#;

/// Fails, with the reason, the captures nobody will finish, as of `now`
/// (`PacketCaptureService.failStaleCaptures`): Pending past the pickup timeout, Running past
/// their duration and the upload grace, and Running with nothing written past the heartbeat
/// timeout. The last are failed with `heartbeat_reason`: [`HEARTBEAT_TIMEOUT_MESSAGE`] in the
/// installation's own name. Returns how many it failed.
pub async fn fail_stale_captures(
    pool: &PgPool,
    heartbeat_reason: &str,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let pickup_deadline = now - Duration::minutes(PACKET_CAPTURE_PICKUP_TIMEOUT_IN_MINUTES);
    let heartbeat_deadline = now - Duration::minutes(PACKET_CAPTURE_HEARTBEAT_TIMEOUT_IN_MINUTES);
    let upload_deadline = now - Duration::minutes(PACKET_CAPTURE_UPLOAD_GRACE_IN_MINUTES);

    let not_picked_up = fail(
        pool,
        FAIL_NOT_PICKED_UP,
        PICKUP_TIMEOUT_MESSAGE,
        status::PENDING,
        pickup_deadline,
    )
    .await?;
    let past_deadline = fail(
        pool,
        FAIL_PAST_DEADLINE,
        UPLOAD_TIMEOUT_MESSAGE,
        status::RUNNING,
        upload_deadline,
    )
    .await?;
    let not_heard_from = fail(
        pool,
        FAIL_NOT_HEARD_FROM,
        heartbeat_reason,
        status::RUNNING,
        heartbeat_deadline,
    )
    .await?;

    Ok(not_picked_up + past_deadline + not_heard_from)
}

/// Runs one of the stale sweep's statements: the captures in `from` that `sql` picks against
/// `before` become Failed with `reason`. Returns how many.
async fn fail(
    pool: &PgPool,
    sql: &str,
    reason: &str,
    from: &str,
    before: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(status::FAILED)
        .bind(reason)
        .bind(from)
        .bind(before)
        .fetch_all(pool)
        .await?;
    Ok(count(rows.len()))
}

/// Deletes captures (finished or not, deleted or not) and their files once they are older
/// than the retention period, as of `now`, a batch at a time
/// (`PacketCaptureService.deleteExpiredCaptures`). Returns how many captures it deleted.
pub async fn delete_expired_captures(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let cutoff = now - Duration::days(PACKET_CAPTURE_RETENTION_IN_DAYS);
    let mut deleted = 0;
    loop {
        let batch = sqlx::query(DELETE_EXPIRED_BATCH)
            .bind(cutoff)
            .bind(RETENTION_BATCH_SIZE)
            .fetch_all(pool)
            .await?;
        let deleted_in_batch = count(batch.len());
        deleted += deleted_in_batch;
        if deleted_in_batch < RETENTION_BATCH_SIZE.unsigned_abs() {
            return Ok(deleted);
        }
    }
}

/// `rows`, as a count.
fn count(rows: usize) -> u64 {
    u64::try_from(rows).unwrap_or(u64::MAX)
}

/// Puts the packet capture jobs on the worker's executors, reading and writing through
/// `deps`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        FAIL_STALE_CAPTURES,
        Arc::new(FailStaleCaptures { deps: deps.clone() }),
    );
    registry.register_job(
        DELETE_EXPIRED_CAPTURES,
        Arc::new(DeleteExpiredCaptures { deps: deps.clone() }),
    );
}

/// Runs `PacketCapture:FailStaleCaptures` ([`fail_stale_captures`]), the heartbeat reason in the
/// installation's own name (`deps.branding`), as Node's `ProductBrandingText.brandText` writes
/// it.
#[derive(Debug)]
struct FailStaleCaptures {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for FailStaleCaptures {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let reason = brand_text(HEARTBEAT_TIMEOUT_MESSAGE, self.deps.branding.as_ref()).await;
        let swept = fail_stale_captures(&self.deps.pool, &reason, Utc::now()).await;
        let stale = swept.map_err(|err| {
            tracing::error!("PacketCapture: the stale capture sweep failed.");
            failed(err)
        })?;
        let summary = format!("PacketCapture: failed {stale} stale capture(s).");
        if stale > 0 {
            tracing::info!("{summary}");
        }
        Ok(JobExecutionResult {
            records_processed: stale,
            summary,
        })
    }
}

/// Runs `PacketCapture:DeleteExpiredCaptures` ([`delete_expired_captures`]).
#[derive(Debug)]
struct DeleteExpiredCaptures {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for DeleteExpiredCaptures {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let swept = delete_expired_captures(&self.deps.pool, Utc::now()).await;
        let deleted = swept.map_err(|err| {
            tracing::error!("PacketCapture: the retention sweep failed.");
            failed(err)
        })?;
        let summary =
            format!("PacketCapture: deleted {deleted} expired capture(s) and their files.");
        if deleted > 0 {
            tracing::info!("{summary}");
        }
        Ok(JobExecutionResult {
            records_processed: deleted,
            summary,
        })
    }
}
