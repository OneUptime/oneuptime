//! Native PostgreSQL durable job queue (`ou-jobs`) using `FOR UPDATE SKIP LOCKED`,
//! `LISTEN`/`NOTIFY` wakeups, lease expiry crash recovery, exponential retry backoff,
//! dead-letter queue, and distributed cron leases — with zero BullMQ or Redis code.
//!
//! A job that fails keeps what BullMQ kept of a failed job ([`JobFailure`]):
//! beside its last error, each failed attempt's error with the errors that
//! caused it (`stack_trace`, where BullMQ kept each attempt's stack trace),
//! the lines its attempts wrote to its log (`logs`), when it was queued and
//! when its last attempt started, the worker that ran it, and the options it
//! ran with; a job that runs out of attempts takes them into
//! `ou_job_dead_letters` ([`PgJobQueue::latest_dead_letters`]).
//!
//! What must be worked in the order it came waits in a list with a job of its own
//! ([`PgJobQueue::push_to_lists`]).

mod lists;

pub use lists::{list_job, list_of_job, FirstInList, ListItem, ListItems};

pub mod lock;

mod queue_parts;

pub use queue_parts::{queue_of, QUEUE_OF_SQL};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_runtime::app_metrics::worker::{count_enqueue, Enqueued};
use ou_runtime::own_telemetry::with_queueing_trace;
use ou_wire::{read_stored_json, storable_json, storable_text};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::postgres::{PgListener, PgRow};
use sqlx::{Acquire as _, PgConnection, PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;
use thiserror::Error;

mod runbook;

pub use runbook::{runbook_execution_job, RUNBOOK_EXECUTION_JOB_NAME, RUNBOOK_QUEUE_NAME};

/// PostgreSQL NOTIFY channel used to wake idle queue workers immediately on enqueue.
pub const JOBS_NOTIFY_CHANNEL: &str = "ou_jobs_available";

/// Name of the partial unique index enforcing at most one `queued` row per
/// `(queue, waiting_dedup_key)`.
pub const WAITING_DEDUP_INDEX_NAME: &str = "idx_ou_jobs_waiting_dedup";

/// Returns `true` when `err` is PostgreSQL unique-constraint violation `23505`
/// on [`WAITING_DEDUP_INDEX_NAME`].
pub fn is_waiting_dedup_unique_violation(err: &sqlx::Error) -> bool {
    let sqlx::Error::Database(db_err) = err else {
        return false;
    };
    db_err.code().as_deref() == Some("23505")
        && db_err.constraint() == Some(WAITING_DEDUP_INDEX_NAME)
}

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

/// How many failed attempts' errors a job keeps: the latest so many.
pub const MAX_KEPT_FAILED_ATTEMPTS: usize = 10;

/// How many characters of one failed attempt's error and causes are kept.
pub const MAX_KEPT_FAILED_ATTEMPT_LENGTH: usize = 4000;

/// How many lines of its log a job keeps: the latest so many, as many as
/// the failed-job view reads (Node's `MAX_JOB_LOG_LINES`).
pub const MAX_KEPT_LOG_LINES: usize = 200;

/// The worker id column's width (`locked_by`, `processed_by`: `VARCHAR(128)`).
const MAX_WORKER_ID_LEN: usize = 128;

/// How much the payload of a small job takes at most as PostgreSQL stores it, which is packed
/// (`32 KiB`, [`PgJobQueue::claim_next_small`]).
const SMALL_JOB_STORED_BYTES: i32 = 32 * 1024;

/// How many jobs that cannot be read one claim gives up at most, each with a statement of its
/// own: a claim answers in time, and the next goes on from there.
const MOST_GIVEN_UP_BY_A_CLAIM: usize = 20;

/// Gives up job `$1`, which worker `$2` holds, for error `$3`. Its payload goes to the dead
/// letters without leaving PostgreSQL.
const GIVE_UP_SQL: &str = r#"WITH "given_up" AS (
       UPDATE "ou_jobs"
       SET "status" = 'dead_letter', "locked_by" = NULL, "lease_expires_at" = NULL,
           "last_error" = $3, "updated_at" = NOW()
       WHERE "id" = $1 AND "status" = 'running' AND "locked_by" = $2
       RETURNING "id", "queue", "payload", "attempts", "last_error", "created_at", "processed_at",
                 "stack_trace", "logs"
   )
   INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts",
                                      "last_error", "created_at", "processed_at", "processed_by",
                                      "stack_trace", "logs")
   SELECT "id", "queue", "payload", "attempts", "last_error", "created_at", "processed_at", $2,
          "stack_trace", "logs"
   FROM "given_up""#;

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
    /// A claimed job whose payload is no JSON this server reads. It failed for good, as any job
    /// that no worker can run.
    #[error("job {job_id}'s payload cannot be read: {source}")]
    Payload {
        /// The job's id in `ou_jobs`.
        job_id: i64,
        /// Why it cannot be read.
        source: serde_json::Error,
    },
}

impl JobError {
    /// Whether it is an error that passes ([`may_pass`]).
    pub fn may_pass(&self) -> bool {
        matches!(self, Self::Sqlx(error) if may_pass(error))
    }
}

/// Whether PostgreSQL was not reached, did not answer, or could not take the statement just
/// then: the same one may go through a moment later.
pub fn may_pass(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Io(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::PoolTimedOut
        | sqlx::Error::WorkerCrashed => true,
        sqlx::Error::Database(refusal) => refusal.code().is_some_and(|code| {
            // No connection, a server that stops or has just started, too little memory or
            // disk or too many connections, a statement stopped for its time, a lock not had
            // in time, a deadlock, and a standby that is becoming the primary.
            ["08", "57P", "53"]
                .iter()
                .any(|class| code.starts_with(class))
                || matches!(&*code, "57014" | "55P03" | "40001" | "40P01" | "25006")
        }),
        _ => false,
    }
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
    /// Optional deduplication key; duplicate active (`queued` or `running`) keys are ignored cleanly.
    pub idempotency_key: Option<String>,
    /// Optional BullMQ-style `keepLastIfActive` deduplication key: at most one `queued` job
    /// exists per `(queue, waiting_dedup_key)` (newer enqueues overwrite its payload and pull
    /// `available_at` forward), while a second job may wait behind a currently `running` job
    /// and is held until that running job finishes.
    #[serde(default)]
    pub waiting_dedup_key: Option<String>,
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
            waiting_dedup_key: None,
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
    /// Its priority (higher numbers run first).
    #[serde(default)]
    pub priority: i32,
    /// The key that keeps a second active copy of it out, when it was queued
    /// with one.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// When it was queued, where the queue says.
    #[serde(default)]
    pub created_at: Option<DateTime<Utc>>,
    /// When it fell due for this attempt, where the queue says.
    #[serde(default)]
    pub available_at: Option<DateTime<Utc>>,
    /// When this attempt started (it was claimed), where the queue says.
    #[serde(default)]
    pub processed_at: Option<DateTime<Utc>>,
}

/// What a failed attempt leaves on its job, beside the error it failed with:
/// what BullMQ kept of a failed job for the failed-job view. Its texts are
/// kept as given, so whoever fails a job takes the secrets out of them first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct JobFailure {
    /// What the attempt failed with: the job's `last_error` (Node's `failedReason`).
    pub reason: String,
    /// The attempt's error with the errors that caused it, as one text, kept
    /// with the earlier attempts' (BullMQ's `stacktrace`, one per failed attempt).
    pub stack: Option<String>,
    /// The lines the attempt wrote to the job's log, kept after the earlier
    /// attempts' (BullMQ's job log).
    pub logs: Vec<String>,
    /// The options the job ran with (BullMQ's `opts`), kept when it runs out
    /// of attempts.
    pub options: Option<Value>,
}

impl JobFailure {
    /// A failure that keeps nothing but `reason`.
    pub fn reason(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            ..Self::default()
        }
    }
}

/// A job that ran out of attempts, as `ou_job_dead_letters` keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeadLetter {
    /// The dead letter's own id.
    pub id: i64,
    /// The id the job had in `ou_jobs`.
    pub original_job_id: i64,
    /// Its queue.
    pub queue: String,
    /// Its payload.
    pub payload: Value,
    /// How many attempts it made.
    pub attempts: i32,
    /// What its last attempt failed with.
    pub last_error: Option<String>,
    /// When it ran out of attempts.
    pub failed_at: DateTime<Utc>,
    /// When it was queued; `None` where the queue did not keep it.
    pub created_at: Option<DateTime<Utc>>,
    /// When its last attempt started; `None` where the queue did not keep it.
    pub processed_at: Option<DateTime<Utc>>,
    /// The worker that ran its last attempt; `None` where the queue did not keep it.
    pub processed_by: Option<String>,
    /// Each failed attempt's error with its causes, the earliest first.
    pub stack_trace: Vec<String>,
    /// The lines its attempts wrote to its log, the earliest first.
    pub logs: Vec<String>,
    /// The options it ran with; `None` where they were not kept.
    pub options: Option<Value>,
}

/// The texts of a JSON array of texts, in order; nothing for anything else.
fn texts_of(value: Option<Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| match item {
                Value::String(text) => Some(text),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// `kept` with `added` after it, the latest `max` of them, as the JSON array
/// a job keeps; `None` for none.
fn kept_after(kept: Option<Value>, added: &[String], max: usize) -> Option<Value> {
    let mut all = texts_of(kept);
    all.extend(added.iter().cloned());
    let skip = all.len().saturating_sub(max);
    let latest: Vec<Value> = all.into_iter().skip(skip).map(Value::String).collect();
    (!latest.is_empty()).then_some(Value::Array(latest))
}

/// `text`'s first `max` characters.
fn clipped(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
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

/// The job a claim took.
fn claimed_job(row: &PgRow) -> Result<ClaimedJob, JobError> {
    let id = row.try_get("id")?;
    Ok(ClaimedJob {
        id,
        queue: row.try_get("queue")?,
        payload: read_stored_json(row.try_get("payload")?)
            .map_err(|source| JobError::Payload { job_id: id, source })?,
        attempts: row.try_get("attempts")?,
        max_attempts: row.try_get("max_attempts")?,
        lease_expires_at: row.try_get("lease_expires_at")?,
        priority: row.try_get("priority")?,
        idempotency_key: row.try_get("idempotency_key")?,
        created_at: row.try_get("created_at")?,
        available_at: row.try_get("available_at")?,
        processed_at: row.try_get("processed_at")?,
    })
}

/// Claims the next ready job on queue `$1` for worker `$2`, leased for `$3`
/// seconds: the highest priority first, then the longest due, then the
/// first queued. It reads `idx_ou_jobs_ready` in that order, and notes when
/// the attempt started (`processed_at`, BullMQ's `processedOn`). A payload of more
/// than `$4` bytes, as it is stored, stays in the queue; its size is known without reading it.
const CLAIM_NEXT_SQL: &str = r#"WITH next_job AS (
       SELECT "id"
       FROM "ou_jobs"
       WHERE "queue" = $1
         AND "status" = 'queued'
         AND "available_at" <= NOW()
         AND ($4::int4 IS NULL OR pg_column_size("payload") <= $4)
         AND (
             "waiting_dedup_key" IS NULL
             OR NOT EXISTS (
                 SELECT 1 FROM "ou_jobs" r
                 WHERE r."queue" = "ou_jobs"."queue"
                   AND r."waiting_dedup_key" = "ou_jobs"."waiting_dedup_key"
                   AND r."status" = 'running'
             )
         )
       ORDER BY "priority" DESC, "available_at" ASC, "id" ASC
       FOR UPDATE SKIP LOCKED
       LIMIT 1
   )
   UPDATE "ou_jobs" j
   SET "status" = 'running',
       "locked_by" = $2,
       "lease_expires_at" = NOW() + make_interval(secs => $3),
       "attempts" = j."attempts" + 1,
       "processed_at" = NOW(),
       "updated_at" = NOW()
   FROM next_job
   WHERE j."id" = next_job."id"
   RETURNING j."id", j."queue", j."payload"::text AS "payload", j."attempts", j."max_attempts",
             j."lease_expires_at", j."priority", j."idempotency_key", j."created_at", j."available_at", j."processed_at""#;

const CLAIM_NEXT_CAPPED_PER_PROJECT_SQL: &str = r#"WITH running_at_cap AS (
       SELECT lower("payload" #>> '{data,projectId}') AS "project_id"
       FROM "ou_jobs"
       WHERE "queue" = $1
         AND "status" = 'running'
         AND "payload" #>> '{data,projectId}' IS NOT NULL
       GROUP BY 1
       HAVING COUNT(*) >= $5
   ),
   next_job AS (
       SELECT "id"
       FROM "ou_jobs"
       WHERE "queue" = $1
         AND "status" = 'queued'
         AND "available_at" <= NOW()
         AND ($4::int4 IS NULL OR pg_column_size("payload") <= $4)
         AND (
             "waiting_dedup_key" IS NULL
             OR NOT EXISTS (
                 SELECT 1 FROM "ou_jobs" r
                 WHERE r."queue" = "ou_jobs"."queue"
                   AND r."waiting_dedup_key" = "ou_jobs"."waiting_dedup_key"
                   AND r."status" = 'running'
             )
         )
         AND (
             "payload" #>> '{data,projectId}' IS NULL
             OR lower("payload" #>> '{data,projectId}') NOT IN (SELECT "project_id" FROM running_at_cap)
         )
       ORDER BY "priority" DESC, "available_at" ASC, "id" ASC
       FOR UPDATE SKIP LOCKED
       LIMIT 1
   )
   UPDATE "ou_jobs" j
   SET "status" = 'running',
       "locked_by" = $2,
       "lease_expires_at" = NOW() + make_interval(secs => $3),
       "attempts" = j."attempts" + 1,
       "processed_at" = NOW(),
       "updated_at" = NOW()
   FROM next_job
   WHERE j."id" = next_job."id"
   RETURNING j."id", j."queue", j."payload"::text AS "payload", j."attempts", j."max_attempts",
             j."lease_expires_at", j."priority", j."idempotency_key", j."created_at", j."available_at", j."processed_at""#;

/// [`CLAIM_NEXT_CAPPED_PER_PROJECT_SQL`] for the checks of [`TELEMETRY_MONITOR_QUEUE_NAME`], which
/// takes the one of the project that runs the fewest first. That order has no index, and to sort
/// all that waits for each claim takes longer the more waits.
///
/// Where many projects wait most run none, and the first check of such a one is among the next
/// few. Only when it is not, it goes from project to project in `idx_ou_jobs_telemetry_projects`,
/// where the first check of each is one step away, however many it has. It begins anywhere and
/// goes round until it has been at all of them, or at 127: where more wait, some of these run none.
/// Checks without a project count as those of one. None has a `waiting_dedup_key`.
const CLAIM_NEXT_OF_FEWEST_RUNNING_SQL: &str = r#"WITH RECURSIVE running AS (
       SELECT COALESCE(lower("payload" #>> '{data,projectId}'), '') AS "project", COUNT(*) AS "jobs"
       FROM "ou_jobs"
       WHERE "queue" = 'TelemetryMonitorEvaluation' AND "status" = 'running'
       GROUP BY 1
   ),
   first_of_idle AS (
       SELECT DISTINCT ON ("project") "id", "project", "priority", "available_at"
       FROM (
           SELECT "id", "priority", "available_at",
                  COALESCE(lower("payload" #>> '{data,projectId}'), '') AS "project"
           FROM "ou_jobs"
           WHERE "queue" = 'TelemetryMonitorEvaluation'
             AND "status" = 'queued'
             AND "available_at" <= NOW()
             AND ($3::int4 IS NULL OR pg_column_size("payload") <= $3)
           ORDER BY "priority" DESC, "available_at" ASC, "id" ASC
           LIMIT 512
       ) next_few
       WHERE "project" NOT IN (SELECT "project" FROM running)
       ORDER BY "project", "priority" DESC, "available_at", "id"
   ),
   waiting AS (
       SELECT gen_random_uuid()::text AS "project"
       WHERE NOT EXISTS (SELECT 1 FROM first_of_idle)
       -- Without ALL it ends where it has been before.
       UNION
       SELECT COALESCE(
                  (SELECT COALESCE(lower("payload" #>> '{data,projectId}'), '')
                   FROM "ou_jobs"
                   WHERE ("queue" || ':' || "status") = 'TelemetryMonitorEvaluation:queued'
                     AND COALESCE(lower("payload" #>> '{data,projectId}'), '') > waiting."project"
                   ORDER BY 1
                   LIMIT 1),
                  (SELECT COALESCE(lower("payload" #>> '{data,projectId}'), '')
                   FROM "ou_jobs"
                   WHERE ("queue" || ':' || "status") = 'TelemetryMonitorEvaluation:queued'
                   ORDER BY 1
                   LIMIT 1))
       FROM waiting
   ),
   first_of_each AS (
       SELECT "id", 0 AS "jobs", "priority", "available_at"
       FROM first_of_idle
       WHERE $4 > 0
       UNION ALL
       SELECT job."id", COALESCE(running."jobs", 0), job."priority", job."available_at"
       FROM (SELECT "project" FROM waiting LIMIT 128) waiting
       LEFT JOIN running USING ("project")
       CROSS JOIN LATERAL (
           SELECT "id", "priority", "available_at"
           FROM "ou_jobs"
           WHERE ("queue" || ':' || "status") = 'TelemetryMonitorEvaluation:queued'
             AND COALESCE(lower("payload" #>> '{data,projectId}'), '') = waiting."project"
             AND "available_at" <= NOW()
             AND ($3::int4 IS NULL OR pg_column_size("payload") <= $3)
           ORDER BY "priority" DESC, "available_at" ASC, "id" ASC
           LIMIT 1
       ) job
       WHERE COALESCE(running."jobs", 0) < $4
       ORDER BY "jobs", "priority" DESC, "available_at", "id"
       -- More than workers that claim at the same moment.
       LIMIT 32
   ),
   next_job AS (
       SELECT j."id"
       FROM "ou_jobs" j
       JOIN first_of_each ON first_of_each."id" = j."id"
       -- Another worker may have claimed it since.
       WHERE (j."queue" || ':' || j."status") = 'TelemetryMonitorEvaluation:queued'
       ORDER BY first_of_each."jobs", j."priority" DESC, j."available_at", j."id"
       FOR UPDATE OF j SKIP LOCKED
       LIMIT 1
   )
   UPDATE "ou_jobs" j
   SET "status" = 'running',
       "locked_by" = $1,
       "lease_expires_at" = NOW() + make_interval(secs => $2),
       "attempts" = j."attempts" + 1,
       "processed_at" = NOW(),
       "updated_at" = NOW()
   FROM next_job
   WHERE j."id" = next_job."id"
   RETURNING j."id", j."queue", j."payload"::text AS "payload", j."attempts", j."max_attempts",
             j."lease_expires_at", j."priority", j."idempotency_key", j."created_at", j."available_at", j."processed_at""#;

/// Queue name whose running jobs are bounded per project, so finishing one wakes waiting peers.
const RECORD_FOLLOW_UP_QUEUE_NAME: &str = "RecordCreatedFollowUp";
/// Queue name whose capped claims take the job of the project that runs the fewest.
const TELEMETRY_MONITOR_QUEUE_NAME: &str = "TelemetryMonitorEvaluation";

/// The columns a job keeps of its failed attempts, beside those [`JOB_TABLES`]
/// creates `ou_jobs` with: added to a table an
/// earlier release created, nullable and without a default, so adding one
/// rewrites nothing and the earlier release goes on writing rows without it.
const JOB_FAILURE_COLUMNS: &[(&str, &str, &str)] = &[
    ("ou_jobs", "processed_at", "TIMESTAMPTZ"),
    ("ou_jobs", "stack_trace", "JSONB"),
    ("ou_jobs", "logs", "JSONB"),
    ("ou_jobs", "waiting_dedup_key", "VARCHAR(200)"),
    ("ou_job_dead_letters", "created_at", "TIMESTAMPTZ"),
    ("ou_job_dead_letters", "processed_at", "TIMESTAMPTZ"),
    ("ou_job_dead_letters", "processed_by", "VARCHAR(128)"),
    ("ou_job_dead_letters", "stack_trace", "JSONB"),
    ("ou_job_dead_letters", "logs", "JSONB"),
    ("ou_job_dead_letters", "options", "JSONB"),
];

/// The job queue's tables, in the order they are made: the name of each, with the statement that
/// makes it.
const JOB_TABLES: &[(&str, &str)] = &[
    (
        "ou_jobs",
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
    ),
    (
        "ou_job_dead_letters",
        r#"CREATE TABLE IF NOT EXISTS "ou_job_dead_letters" (
        "id" BIGSERIAL PRIMARY KEY NOT NULL,
        "original_job_id" BIGINT NOT NULL,
        "queue" VARCHAR(100) NOT NULL,
        "payload" JSONB NOT NULL,
        "attempts" INT4 NOT NULL,
        "last_error" TEXT NULL,
        "failed_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
    )"#,
    ),
    (
        "ou_cron_leases",
        r#"CREATE TABLE IF NOT EXISTS "ou_cron_leases" (
        "job_name" VARCHAR(200) PRIMARY KEY NOT NULL,
        "owner_id" VARCHAR(128) NOT NULL,
        "lease_expires_at" TIMESTAMPTZ NOT NULL,
        "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
    )"#,
    ),
    (
        "ou_scheduled_job_runs",
        r#"CREATE TABLE IF NOT EXISTS "ou_scheduled_job_runs" (
        "job_name" VARCHAR(200) PRIMARY KEY NOT NULL,
        "attempted_at" TIMESTAMPTZ NOT NULL,
        "outcome" VARCHAR(32) NOT NULL,
        "started_at" TIMESTAMPTZ NULL,
        "finished_at" TIMESTAMPTZ NULL,
        "duration_ms" BIGINT NULL,
        "succeeded_at" TIMESTAMPTZ NULL,
        "failed_at" TIMESTAMPTZ NULL,
        "error" TEXT NULL,
        "failures_in_a_row" BIGINT NOT NULL DEFAULT 0,
        "skips_in_a_row" BIGINT NOT NULL DEFAULT 0,
        "records_processed" BIGINT NULL,
        "summary" TEXT NULL,
        "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
    )"#,
    ),
    lists::TABLE,
];

/// The indexes of those tables, made after the columns of `ou_jobs` ([`JOB_FAILURE_COLUMNS`]), one
/// of which two of them read.
const JOB_INDEXES: &[(&str, &str)] = &[
    // One active job of an idempotency key in each queue.
    (
        "idx_ou_jobs_active_idem",
        r#"CREATE UNIQUE INDEX IF NOT EXISTS idx_ou_jobs_active_idem
        ON "ou_jobs" ("queue", "idempotency_key")
        WHERE "idempotency_key" IS NOT NULL AND "status" IN ('queued', 'running')"#,
    ),
    // A claim reads its queue's queued jobs in the order it takes them, and the stalled-job
    // check its queue's running jobs by when their lease lapses: each from an index of those
    // jobs alone, however many finished ones the table keeps.
    (
        "idx_ou_jobs_ready",
        r#"CREATE INDEX IF NOT EXISTS idx_ou_jobs_ready
        ON "ou_jobs" ("queue", "priority" DESC, "available_at", "id")
        WHERE "status" = 'queued'"#,
    ),
    (
        "idx_ou_jobs_running",
        r#"CREATE INDEX IF NOT EXISTS idx_ou_jobs_running
        ON "ou_jobs" ("queue", "lease_expires_at")
        WHERE "status" = 'running'"#,
    ),
    (
        "idx_ou_jobs_waiting_dedup",
        r#"CREATE UNIQUE INDEX IF NOT EXISTS idx_ou_jobs_waiting_dedup
        ON "ou_jobs" ("queue", "waiting_dedup_key")
        WHERE "waiting_dedup_key" IS NOT NULL AND "status" = 'queued'"#,
    ),
    (
        "idx_ou_jobs_running_dedup",
        r#"CREATE INDEX IF NOT EXISTS idx_ou_jobs_running_dedup
        ON "ou_jobs" ("queue", "waiting_dedup_key")
        WHERE "waiting_dedup_key" IS NOT NULL AND "status" = 'running'"#,
    ),
    // The last follow-up job of a project's records, after which its next one takes its turn
    // (`ou_db_pg::job_with_record`).
    (
        "idx_ou_jobs_follow_up_turns",
        r#"CREATE INDEX IF NOT EXISTS idx_ou_jobs_follow_up_turns
        ON "ou_jobs" (lower("payload" #>> '{data,projectId}'), "id" DESC)
        WHERE "queue" = 'RecordCreatedFollowUp' AND "status" IN ('queued', 'running')"#,
    ),
    // The checks of telemetry monitors that wait, of one project after the other
    // ([`CLAIM_NEXT_OF_FEWEST_RUNNING_SQL`]). No other index has its condition: PostgreSQL would
    // read all that wait from one and sort them, while it does not know yet how many these are.
    (
        "idx_ou_jobs_telemetry_projects",
        r#"CREATE INDEX IF NOT EXISTS idx_ou_jobs_telemetry_projects
        ON "ou_jobs" (COALESCE(lower("payload" #>> '{data,projectId}'), ''), "priority" DESC, "available_at", "id")
        WHERE ("queue" || ':' || "status") = 'TelemetryMonitorEvaluation:queued'"#,
    ),
    lists::INDEX,
];

/// The statement that adds `column`, one of [`JOB_FAILURE_COLUMNS`], to its table.
fn add_column_sql((table, column, kind): &(&str, &str, &str)) -> String {
    format!(r#"ALTER TABLE "{table}" ADD COLUMN IF NOT EXISTS "{column}" {kind} NULL"#)
}

/// What makes the job queue's tables in a database that has none of them, as
/// [`PgJobQueue::ensure_schema`] leaves it: for a database that is copied for many tests.
#[cfg(any(test, feature = "testkit"))]
pub fn schema_sql() -> String {
    let made = |relations: &[(&str, &str)]| {
        relations
            .iter()
            .map(|(_, statement)| (*statement).to_string())
            .collect::<Vec<_>>()
    };
    let mut statements = made(JOB_TABLES);
    statements.extend(JOB_FAILURE_COLUMNS.iter().map(add_column_sql));
    statements.extend(made(JOB_INDEXES));
    statements.join(";\n") + ";\n"
}

/// The newest `$2` dead letters of queue `$1` and its parts, with what each kept.
fn latest_dead_letters_sql() -> String {
    format!(
        r#"SELECT "id", "original_job_id", "queue", "payload"::text AS "payload",
              "attempts", "last_error", "failed_at", "created_at", "processed_at", "processed_by",
              "stack_trace", "logs", "options"
       FROM "ou_job_dead_letters"
       WHERE $1 IN ("queue", {QUEUE_OF_SQL})
       ORDER BY "failed_at" DESC, "id" DESC
       LIMIT $2"#
    )
}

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

    /// Makes what the job queue lacks in this database: its tables ([`JOB_TABLES`]), the columns
    /// a failed job keeps in tables an earlier release created ([`JOB_FAILURE_COLUMNS`]), and the
    /// tables' indexes ([`JOB_INDEXES`]).
    ///
    /// For what brings a database up to this release: a migration, a server's start, a restore.
    /// A running server never calls it. What is there is not asked for again: `CREATE INDEX IF
    /// NOT EXISTS` locks the table though the index is there, which ends an autovacuum of it and
    /// holds up every job meanwhile (#17011).
    pub async fn ensure_schema(&self) -> Result<(), JobError> {
        self.make_missing(JOB_TABLES).await?;
        self.add_job_failure_columns().await?;
        self.make_missing(JOB_INDEXES).await
    }

    /// Runs the statement of each of `relations` this database has none of that name.
    async fn make_missing(&self, relations: &[(&str, &str)]) -> Result<(), JobError> {
        let names: Vec<&str> = relations.iter().map(|(name, _)| *name).collect();
        let there: Vec<String> = sqlx::query_scalar(
            r#"SELECT c."relname"::text
               FROM "pg_catalog"."pg_class" c
               JOIN "pg_catalog"."pg_namespace" n ON n."oid" = c."relnamespace"
               WHERE n."nspname" = current_schema() AND c."relname" = ANY($1)"#,
        )
        .bind(names)
        .fetch_all(&self.pool)
        .await?;
        for (_, statement) in relations
            .iter()
            .filter(|(name, _)| !there.iter().any(|found| found == name))
        {
            sqlx::query(sqlx::AssertSqlSafe(*statement))
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// Adds each of [`JOB_FAILURE_COLUMNS`] its table lacks. Only a column that is missing is
    /// added: `ALTER TABLE` waits for every transaction on the table and holds up the ones after
    /// it, and other servers may be working the queue.
    async fn add_job_failure_columns(&self) -> Result<(), JobError> {
        let present: Vec<(String, String)> = sqlx::query_as(
            r#"SELECT "table_name"::text, "column_name"::text
               FROM "information_schema"."columns"
               WHERE "table_schema" = current_schema()
                 AND "table_name" IN ('ou_jobs', 'ou_job_dead_letters')"#,
        )
        .fetch_all(&self.pool)
        .await?;
        for column in JOB_FAILURE_COLUMNS {
            if present
                .iter()
                .any(|(table, name)| table == column.0 && name == column.1)
            {
                continue;
            }
            sqlx::query(sqlx::AssertSqlSafe(add_column_sql(column)))
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    /// Inserts a durable job and broadcasts `NOTIFY ou_jobs_available` for immediate wakeup.
    /// Returns `None` if an active job with the same `(queue, idempotency_key)` already exists,
    /// or `Some(id)` when inserted (or when updating an already-waiting `waiting_dedup_key` job).
    /// Counted in `queue.enqueue.count` by how it went.
    ///
    /// What PostgreSQL stores in no column, a null character, is replaced in the job's texts
    /// ([`storable_json`]), here and in [`Self::enqueue_many`], so that no caller has to. While
    /// traces are sent, the job's data also says which one queued it ([`with_queueing_trace`]).
    pub async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, JobError> {
        let delay_secs = job.delay.as_secs_f64();
        let payload = with_queueing_trace(storable_json(&job.payload));
        let idempotency_key = job.idempotency_key.as_deref().map(storable_text);
        let waiting_dedup_key = job.waiting_dedup_key.as_deref().map(storable_text);
        let inserted = if job.waiting_dedup_key.is_some() && job.idempotency_key.is_none() {
            sqlx::query(
                r#"INSERT INTO "ou_jobs" ("queue", "payload", "priority", "max_attempts", "idempotency_key", "waiting_dedup_key", "available_at")
                   VALUES ($1, $2, $3, $4, $5, $6, NOW() + make_interval(secs => $7))
                   ON CONFLICT ("queue", "waiting_dedup_key")
                   WHERE "waiting_dedup_key" IS NOT NULL AND "status" = 'queued'
                   DO UPDATE SET
                       "payload" = EXCLUDED."payload",
                       "priority" = GREATEST("ou_jobs"."priority", EXCLUDED."priority"),
                       "available_at" = LEAST("ou_jobs"."available_at", EXCLUDED."available_at"),
                       "updated_at" = NOW()
                   RETURNING "id", (xmax = 0) AS "was_inserted""#,
            )
            .bind(&job.queue)
            .bind(&*payload)
            .bind(job.priority)
            .bind(job.max_attempts.max(1))
            .bind(&idempotency_key)
            .bind(&waiting_dedup_key)
            .bind(delay_secs)
            .fetch_optional(&self.pool)
            .await
            .and_then(|row| {
                row.map(|row| Ok((row.try_get("id")?, row.try_get("was_inserted")?)))
                    .transpose()
            })
        } else {
            sqlx::query(
                r#"INSERT INTO "ou_jobs" ("queue", "payload", "priority", "max_attempts", "idempotency_key", "waiting_dedup_key", "available_at")
                   VALUES ($1, $2, $3, $4, $5, $6, NOW() + make_interval(secs => $7))
                   ON CONFLICT DO NOTHING
                   RETURNING "id""#,
            )
            .bind(&job.queue)
            .bind(&*payload)
            .bind(job.priority)
            .bind(job.max_attempts.max(1))
            .bind(&idempotency_key)
            .bind(&waiting_dedup_key)
            .bind(delay_secs)
            .fetch_optional(&self.pool)
            .await
            .and_then(|row| row.map(|row| Ok((row.try_get("id")?, true))).transpose())
        };
        let outcome = match &inserted {
            Ok(Some((_, true))) => Enqueued::Enqueued,
            Ok(Some((_, false))) | Ok(None) => Enqueued::Deduplicated,
            Err(_) => Enqueued::Error,
        };
        count_enqueue(&job.queue, outcome);
        let row = inserted?;

        let id = row.map(|(id, _)| id);
        if id.is_some() {
            let told = sqlx::query("SELECT pg_notify($1, $2)")
                .bind(JOBS_NOTIFY_CHANNEL)
                .bind(&job.queue)
                .execute(&self.pool)
                .await;
            // It is queued all the same: who is told that it is not would do its work once more.
            if let Err(error) = told {
                tracing::warn!(
                    queue = %job.queue,
                    %error,
                    "no worker was told of a queued job: one takes it when it next looks"
                );
            }
        }
        Ok(id)
    }

    /// [`Self::enqueue`] in the transaction that `conn` is in: once what that writes is there, so
    /// is its job, and never without it.
    pub async fn enqueue_on(conn: &mut PgConnection, job: &EnqueueJob) -> Result<(), JobError> {
        let waits_once = job.waiting_dedup_key.is_some() && job.idempotency_key.is_none();
        let rows = if waits_once {
            insert_waiting_dedup_batch(&mut *conn, std::slice::from_ref(job)).await
        } else {
            insert_regular_batch(&mut *conn, &[job]).await
        };
        let outcome = match &rows {
            Ok(rows) if rows.iter().any(|(_, is_new)| *is_new) => Enqueued::Enqueued,
            Ok(_) => Enqueued::Deduplicated,
            Err(_) => Enqueued::Error,
        };
        count_enqueue(&job.queue, outcome);
        wake_queues(conn, rows?).await?;
        Ok(())
    }

    /// Inserts `jobs` in bulk, as BullMQ's `addBulk` added them in one round trip, and
    /// wakes the workers of each queue that took one (`NOTIFY ou_jobs_available`). A job whose
    /// `idempotency_key` an active job of its queue already holds is left out, as [`Self::enqueue`]
    /// leaves it; a job with `waiting_dedup_key` (and no `idempotency_key`) deduplicates against
    /// waiting jobs only, keeping the latest payload together with the highest `priority` and
    /// earliest `delay`, even when mixed with non-deduped jobs in the same batch. Answers how
    /// many new rows were inserted; each input job is counted in `queue.enqueue.count` by how it
    /// went.
    ///
    /// All of them are queued or, when PostgreSQL cannot be reached, none is, so a batch that is
    /// sent again repeats no job. One that PostgreSQL refuses for what it holds is logged and
    /// left out, and the others are queued.
    pub async fn enqueue_many(&self, jobs: &[EnqueueJob]) -> Result<u64, JobError> {
        if jobs.is_empty() {
            return Ok(0);
        }

        let mut waiting_dedup_refs: Vec<&EnqueueJob> = Vec::new();
        let mut regular_refs: Vec<&EnqueueJob> = Vec::new();
        for job in jobs {
            if job.waiting_dedup_key.is_some() && job.idempotency_key.is_none() {
                waiting_dedup_refs.push(job);
            } else {
                regular_refs.push(job);
            }
        }

        let waiting_dedup = collapse_waiting_dedup_jobs(&waiting_dedup_refs);
        let batch = match self.insert_together(&waiting_dedup, &regular_refs).await {
            // One job that is refused refuses the statement, and every other job with it.
            Err(error) if is_refused_for_its_content(&error) => {
                self.insert_each(&waiting_dedup, &regular_refs).await
            }
            batch => batch,
        };
        let BulkInsert { inserted, refused } = match batch {
            Ok(batch) => batch,
            Err(error) => {
                for job in jobs {
                    count_enqueue(&job.queue, Enqueued::Error);
                }
                return Err(error.into());
            }
        };

        // How many each queue took and refused, and so how many of its jobs were left out.
        let count_of = |queues: &[String]| {
            let mut counts: BTreeMap<String, u64> = BTreeMap::new();
            for queue in queues {
                *counts.entry(queue.clone()).or_default() += 1;
            }
            counts
        };
        let (taken, refused) = (count_of(&inserted), count_of(&refused));
        let mut sent: BTreeMap<&str, u64> = BTreeMap::new();
        for job in jobs {
            *sent.entry(job.queue.as_str()).or_default() += 1;
        }
        for (queue, count) in sent {
            let took = taken.get(queue).copied().unwrap_or(0).min(count);
            let failed = refused.get(queue).copied().unwrap_or(0).min(count - took);
            for _ in 0..took {
                count_enqueue(queue, Enqueued::Enqueued);
            }
            for _ in 0..failed {
                count_enqueue(queue, Enqueued::Error);
            }
            for _ in took + failed..count {
                count_enqueue(queue, Enqueued::Deduplicated);
            }
        }
        Ok(u64::try_from(inserted.len()).unwrap_or(u64::MAX))
    }

    /// Inserts the jobs in one transaction, those of each kind in one statement.
    async fn insert_together(
        &self,
        waiting: &[EnqueueJob],
        regular: &[&EnqueueJob],
    ) -> Result<BulkInsert, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let mut rows = Vec::new();
        if !waiting.is_empty() {
            rows.extend(insert_waiting_dedup_batch(&mut tx, waiting).await?);
        }
        if !regular.is_empty() {
            rows.extend(insert_regular_batch(&mut tx, regular).await?);
        }
        let inserted = wake_queues(&mut tx, rows).await?;
        tx.commit().await?;
        Ok(BulkInsert {
            inserted,
            refused: Vec::new(),
        })
    }

    /// Inserts the jobs in one transaction, each in a statement of its own, without those that
    /// PostgreSQL refuses for what they hold.
    async fn insert_each(
        &self,
        waiting: &[EnqueueJob],
        regular: &[&EnqueueJob],
    ) -> Result<BulkInsert, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let mut rows = Vec::new();
        let mut refused = Vec::new();
        let waiting = waiting.iter().map(|job| (job, true));
        let regular = regular.iter().map(|job| (*job, false));
        for (job, waits_once) in waiting.chain(regular) {
            let mut savepoint = tx.begin().await?;
            let inserted = if waits_once {
                insert_waiting_dedup_batch(&mut savepoint, std::slice::from_ref(job)).await
            } else {
                insert_regular_batch(&mut savepoint, &[job]).await
            };
            match inserted {
                Ok(inserted) => {
                    savepoint.commit().await?;
                    rows.extend(inserted);
                }
                Err(error) if is_refused_for_its_content(&error) => {
                    savepoint.rollback().await?;
                    tracing::error!(
                        queue = %job.queue,
                        %error,
                        "PostgreSQL does not take a job for what it holds: it is not queued."
                    );
                    refused.push(job.queue.clone());
                }
                Err(error) => return Err(error),
            }
        }
        let inserted = wake_queues(&mut tx, rows).await?;
        tx.commit().await?;
        Ok(BulkInsert { inserted, refused })
    }

    /// Atomically claims the highest-priority ready job on `queue` using `FOR UPDATE SKIP LOCKED`.
    pub async fn claim_next(
        &self,
        queue: &str,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, JobError> {
        self.claim(queue, worker_id, lease, None, None).await
    }

    /// [`Self::claim_next`] of the jobs whose payload takes no more than
    /// [`SMALL_JOB_STORED_BYTES`] as it is stored. The larger ones stay in the queue.
    pub async fn claim_next_small(
        &self,
        queue: &str,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, JobError> {
        self.claim(queue, worker_id, lease, Some(SMALL_JOB_STORED_BYTES), None)
            .await
    }

    /// [`Self::claim_next`], skipping queued jobs whose `payload.data.projectId` already has at
    /// least `max_per_project` running jobs on `queue` across all workers, so one project's slow
    /// downstream server cannot monopolize the queue. Of the checks of telemetry monitors it takes
    /// one of the project that runs the fewest.
    pub async fn claim_next_capped_per_project(
        &self,
        queue: &str,
        worker_id: &str,
        lease: Duration,
        max_per_project: usize,
    ) -> Result<Option<ClaimedJob>, JobError> {
        self.claim(
            queue,
            worker_id,
            lease,
            None,
            Some(i64::try_from(max_per_project.max(1)).unwrap_or(i64::MAX)),
        )
        .await
    }

    /// [`Self::claim_next_small`] with the per-project running cap of
    /// [`Self::claim_next_capped_per_project`].
    pub async fn claim_next_small_capped_per_project(
        &self,
        queue: &str,
        worker_id: &str,
        lease: Duration,
        max_per_project: usize,
    ) -> Result<Option<ClaimedJob>, JobError> {
        self.claim(
            queue,
            worker_id,
            lease,
            Some(SMALL_JOB_STORED_BYTES),
            Some(i64::try_from(max_per_project.max(1)).unwrap_or(i64::MAX)),
        )
        .await
    }

    /// The next job that can be read. One that cannot is given up on the way: nobody could run
    /// it, and every other would wait behind it. After [`MOST_GIVEN_UP_BY_A_CLAIM`] of them this
    /// answers with the last one's error, and the next claim goes on from there.
    async fn claim(
        &self,
        queue: &str,
        worker_id: &str,
        lease: Duration,
        most_stored_bytes: Option<i32>,
        max_per_project: Option<i64>,
    ) -> Result<Option<ClaimedJob>, JobError> {
        let lease_secs = lease.as_secs_f64().max(0.001);
        let mut given_up = 0;
        loop {
            let row = match max_per_project {
                Some(cap) if queue == TELEMETRY_MONITOR_QUEUE_NAME => {
                    sqlx::query(CLAIM_NEXT_OF_FEWEST_RUNNING_SQL)
                        .bind(worker_id)
                        .bind(lease_secs)
                        .bind(most_stored_bytes)
                        .bind(cap)
                        .fetch_optional(&self.pool)
                        .await?
                }
                Some(cap) => {
                    sqlx::query(CLAIM_NEXT_CAPPED_PER_PROJECT_SQL)
                        .bind(queue)
                        .bind(worker_id)
                        .bind(lease_secs)
                        .bind(most_stored_bytes)
                        .bind(cap)
                        .fetch_optional(&self.pool)
                        .await?
                }
                None => {
                    sqlx::query(CLAIM_NEXT_SQL)
                        .bind(queue)
                        .bind(worker_id)
                        .bind(lease_secs)
                        .bind(most_stored_bytes)
                        .fetch_optional(&self.pool)
                        .await?
                }
            };
            let Some(row) = row else {
                return Ok(None);
            };
            match claimed_job(&row) {
                Err(error @ JobError::Payload { .. }) => {
                    self.give_up(row.try_get("id")?, worker_id, &error.to_string())
                        .await?;
                    tracing::error!("A job of queue {queue} failed for good: {error}");
                    given_up += 1;
                    if given_up == MOST_GIVEN_UP_BY_A_CLAIM {
                        return Err(error);
                    }
                }
                claimed => return claimed.map(Some),
            }
        }
    }

    /// Gives up a job that nobody can run, however many attempts it has left ([`GIVE_UP_SQL`]).
    /// Nothing, if `worker_id` does not hold it any more.
    async fn give_up(&self, job_id: i64, worker_id: &str, error: &str) -> Result<(), JobError> {
        sqlx::query(GIVE_UP_SQL)
            .bind(job_id)
            .bind(worker_id)
            .bind(error)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Marks a claimed job completed and releases its lease. When the completed job carried a
    /// `waiting_dedup_key`, broadcasts `NOTIFY ou_jobs_available` so any follow-up job held
    /// behind it wakes up immediately.
    pub async fn ack(&self, job_id: i64, worker_id: &str) -> Result<bool, JobError> {
        let row = sqlx::query(
            r#"UPDATE "ou_jobs"
               SET "status" = 'completed',
                   "locked_by" = NULL,
                   "lease_expires_at" = NULL,
                   "updated_at" = NOW()
               WHERE "id" = $1 AND "status" = 'running' AND "locked_by" = $2
               RETURNING "queue", "waiting_dedup_key""#,
        )
        .bind(job_id)
        .bind(worker_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(false);
        };
        let waiting_dedup_key: Option<String> = row.try_get("waiting_dedup_key")?;
        let queue: String = row.try_get("queue")?;
        if waiting_dedup_key.is_some() || queue == RECORD_FOLLOW_UP_QUEUE_NAME {
            sqlx::query("SELECT pg_notify($1, $2)")
                .bind(JOBS_NOTIFY_CHANNEL)
                .bind(&queue)
                .execute(&self.pool)
                .await?;
        }
        Ok(true)
    }

    /// Fails a claimed job: schedules an exponential backoff retry or moves it to
    /// `ou_job_dead_letters` once `attempts >= max_attempts`, keeping nothing
    /// but `error_msg` ([`Self::fail`]).
    pub async fn nack(
        &self,
        job_id: i64,
        worker_id: &str,
        error_msg: &str,
        base_backoff: Duration,
        max_backoff: Duration,
    ) -> Result<NackOutcome, JobError> {
        self.fail(
            job_id,
            worker_id,
            &JobFailure::reason(error_msg),
            base_backoff,
            max_backoff,
        )
        .await
    }

    /// Fails a claimed job with what its attempt left ([`JobFailure`]): the
    /// attempt's error and log lines are kept after the earlier attempts'
    /// ([`MAX_KEPT_FAILED_ATTEMPTS`], [`MAX_KEPT_LOG_LINES`]), and the job is
    /// queued again after an exponential backoff, or, once `attempts >=
    /// max_attempts`, moved to `ou_job_dead_letters` with all it kept, the
    /// worker that ran it and the options it ran with.
    pub async fn fail(
        &self,
        job_id: i64,
        worker_id: &str,
        failure: &JobFailure,
        base_backoff: Duration,
        max_backoff: Duration,
    ) -> Result<NackOutcome, JobError> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            r#"SELECT "queue", "attempts", "max_attempts", "created_at",
                      "processed_at", "stack_trace", "logs", "waiting_dedup_key"
               FROM "ou_jobs"
               WHERE "id" = $1 AND "status" = 'running' AND "locked_by" = $2
               FOR UPDATE"#,
        )
        .bind(job_id)
        .bind(worker_id)
        .fetch_one(&mut *tx)
        .await?;

        let queue: String = row.try_get("queue")?;
        let attempts: i32 = row.try_get("attempts")?;
        let max_attempts: i32 = row.try_get("max_attempts")?;
        let waiting_dedup_key: Option<String> = row.try_get("waiting_dedup_key")?;
        let stack: Vec<String> = failure
            .stack
            .iter()
            .map(|stack| clipped(stack, MAX_KEPT_FAILED_ATTEMPT_LENGTH))
            .collect();
        let stack_trace = kept_after(
            row.try_get("stack_trace")?,
            &stack,
            MAX_KEPT_FAILED_ATTEMPTS,
        );
        let logs = kept_after(row.try_get("logs")?, &failure.logs, MAX_KEPT_LOG_LINES);

        if attempts >= max_attempts {
            let created_at: Option<DateTime<Utc>> = row.try_get("created_at")?;
            let processed_at: Option<DateTime<Utc>> = row.try_get("processed_at")?;
            sqlx::query(
                r#"INSERT INTO "ou_job_dead_letters"
                       ("original_job_id", "queue", "payload", "attempts", "last_error", "created_at",
                        "processed_at", "processed_by", "stack_trace", "logs", "options")
                   SELECT "id", "queue", "payload", $2, $3, $4, $5, $6, $7, $8, $9
                   FROM "ou_jobs"
                   WHERE "id" = $1"#,
            )
            .bind(job_id)
            .bind(attempts)
            .bind(&failure.reason)
            .bind(created_at)
            .bind(processed_at)
            .bind(clipped(worker_id, MAX_WORKER_ID_LEN))
            .bind(&stack_trace)
            .bind(&logs)
            .bind(&failure.options)
            .execute(&mut *tx)
            .await?;

            sqlx::query(
                r#"UPDATE "ou_jobs"
                   SET "status" = 'dead_letter',
                       "locked_by" = NULL,
                       "lease_expires_at" = NULL,
                       "last_error" = $2,
                       "stack_trace" = $3,
                       "logs" = $4,
                       "updated_at" = NOW()
                   WHERE "id" = $1"#,
            )
            .bind(job_id)
            .bind(&failure.reason)
            .bind(&stack_trace)
            .bind(&logs)
            .execute(&mut *tx)
            .await?;

            tx.commit().await?;
            if waiting_dedup_key.is_some() || queue == RECORD_FOLLOW_UP_QUEUE_NAME {
                sqlx::query("SELECT pg_notify($1, $2)")
                    .bind(JOBS_NOTIFY_CHANNEL)
                    .bind(&queue)
                    .execute(&self.pool)
                    .await?;
            }
            return Ok(NackOutcome::DeadLettered);
        }

        let retry_delay = retry_backoff_for_attempt(base_backoff, max_backoff, attempts);
        let mut superseded = match &waiting_dedup_key {
            Some(key) => {
                sqlx::query_scalar(
                    r#"SELECT EXISTS(
                           SELECT 1 FROM "ou_jobs"
                           WHERE "queue" = $1 AND "waiting_dedup_key" = $2 AND "status" = 'queued'
                       )"#,
                )
                .bind(&queue)
                .bind(key)
                .fetch_one(&mut *tx)
                .await?
            }
            None => false,
        };
        if !superseded {
            sqlx::query("SAVEPOINT ou_jobs_fail_requeue")
                .execute(&mut *tx)
                .await?;
            let requeued = sqlx::query(
                r#"UPDATE "ou_jobs"
                   SET "status" = 'queued',
                       "locked_by" = NULL,
                       "lease_expires_at" = NULL,
                       "last_error" = $2,
                       "stack_trace" = $4,
                       "logs" = $5,
                       "available_at" = NOW() + make_interval(secs => $3),
                       "updated_at" = NOW()
                   WHERE "id" = $1"#,
            )
            .bind(job_id)
            .bind(&failure.reason)
            .bind(retry_delay.as_secs_f64())
            .bind(&stack_trace)
            .bind(&logs)
            .execute(&mut *tx)
            .await;
            match requeued {
                Ok(_) => {}
                // A newer job with its key was queued since the look above: that one runs.
                Err(err) if is_waiting_dedup_unique_violation(&err) => {
                    sqlx::query("ROLLBACK TO SAVEPOINT ou_jobs_fail_requeue")
                        .execute(&mut *tx)
                        .await?;
                    superseded = true;
                }
                Err(err) => return Err(err.into()),
            }
        }
        if superseded {
            sqlx::query(
                r#"UPDATE "ou_jobs"
                   SET "status" = 'completed',
                       "locked_by" = NULL,
                       "lease_expires_at" = NULL,
                       "last_error" = $2,
                       "stack_trace" = $3,
                       "logs" = $4,
                       "updated_at" = NOW()
                   WHERE "id" = $1"#,
            )
            .bind(job_id)
            .bind(&failure.reason)
            .bind(&stack_trace)
            .bind(&logs)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        if superseded || queue == RECORD_FOLLOW_UP_QUEUE_NAME {
            sqlx::query("SELECT pg_notify($1, $2)")
                .bind(JOBS_NOTIFY_CHANNEL)
                .bind(&queue)
                .execute(&self.pool)
                .await?;
        }
        Ok(NackOutcome::ScheduledRetry { retry_delay })
    }

    /// The newest `limit` jobs of `queue` and its parts that ran out of
    /// attempts, newest first, with what each kept of its attempts.
    pub async fn latest_dead_letters(
        &self,
        queue: &str,
        limit: i64,
    ) -> Result<Vec<DeadLetter>, JobError> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(latest_dead_letters_sql()))
            .bind(queue)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|row| -> Result<DeadLetter, JobError> {
                Ok(DeadLetter {
                    id: row.try_get("id")?,
                    original_job_id: row.try_get("original_job_id")?,
                    queue: row.try_get("queue")?,
                    // One that cannot be read hides neither its job nor the others.
                    payload: read_stored_json(row.try_get("payload")?).unwrap_or(Value::Null),
                    attempts: row.try_get("attempts")?,
                    last_error: row.try_get("last_error")?,
                    failed_at: row.try_get("failed_at")?,
                    created_at: row.try_get("created_at")?,
                    processed_at: row.try_get("processed_at")?,
                    processed_by: row.try_get("processed_by")?,
                    stack_trace: texts_of(row.try_get("stack_trace")?),
                    logs: texts_of(row.try_get("logs")?),
                    options: row.try_get("options")?,
                })
            })
            .collect()
    }

    /// Queues the failed jobs `dead_letters` once more, and answers with the ids they have now.
    /// Each keeps its priority and the count of its attempts, and has one more: one that fails
    /// again is a failed job again. One that is no longer kept is left out.
    pub async fn retry_dead_letters(&self, dead_letters: &[i64]) -> Result<Vec<i64>, JobError> {
        if dead_letters.is_empty() {
            return Ok(Vec::new());
        }
        let mut tx = self.pool.begin().await?;
        let queued: Vec<(i64, String)> = sqlx::query_as(
            r#"WITH "taken" AS (
                   DELETE FROM "ou_job_dead_letters" WHERE "id" = ANY($1)
                   RETURNING "queue", "payload", "attempts", "options"
               )
               INSERT INTO "ou_jobs" ("queue", "payload", "priority", "attempts", "max_attempts")
               SELECT "queue", "payload", COALESCE(("options"->>'priority')::int, 0), "attempts",
                      "attempts" + 1
               FROM "taken"
               RETURNING "id", "queue""#,
        )
        .bind(dead_letters)
        .fetch_all(&mut *tx)
        .await?;
        let queues: BTreeSet<&str> = queued.iter().map(|(_, queue)| queue.as_str()).collect();
        for queue in queues {
            sqlx::query("SELECT pg_notify($1, $2)")
                .bind(JOBS_NOTIFY_CHANNEL)
                .bind(queue)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(queued.into_iter().map(|(id, _)| id).collect())
    }

    /// Acquires or renews a distributed cron leader lease for `job_name` in `ou_cron_leases`.
    pub async fn try_acquire_cron_lease(
        &self,
        job_name: &str,
        owner_id: &str,
        lease: Duration,
    ) -> Result<bool, JobError> {
        Ok(take_lease(&self.pool, job_name, owner_id, lease).await?)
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

        // 2. Overdue scheduled runs strictly past `now - overdue_after`, measuring lateness
        //    from the later of `available_at` and when OneUptime resumed after a stop (#21815).
        let overdue_delta = ChronoDuration::from_std(overdue_after)
            .unwrap_or_else(|_| ChronoDuration::seconds(5 * 60));
        let overdue_cutoff = now - overdue_delta;
        let resumed_at = latest_receiving_resumed_at(&self.pool, now).await;
        let overdue_rows = sqlx::query(
            r#"SELECT "queue", COUNT(*) AS "overdue"
               FROM "ou_jobs"
               WHERE "queue" = ANY($1::text[])
                 AND "status" = 'queued'
                 AND GREATEST("available_at", COALESCE($3, "available_at")) < $2
                 AND (
                     "payload"->'isScheduledRun' = 'true'::jsonb
                     OR starts_with(COALESCE("idempotency_key", ''), 'repeat:')
                 )
               GROUP BY "queue""#,
        )
        .bind(&queue_list)
        .bind(overdue_cutoff)
        .bind(resumed_at)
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

/// Silence in `"InstanceReceivingPeriod"` longer than this (matching `RECEIVING_GAP_THRESHOLD_MS`)
/// means OneUptime was off before this check.
const RECEIVING_GAP_THRESHOLD_SECS: i64 = 90;

/// When OneUptime began receiving again after its last stop (`"InstanceReceivingPeriod"`), if
/// recorded. Returns `None` when the table does not exist or has no rows. When the latest
/// period is active (`lastReceivingAt` within 90 seconds of `now`), returns its `startedAt`.
/// When the latest period ended more than 90 seconds ago (a check running right after startup
/// before the first receiving heartbeat lands), returns `Some(now)` so jobs that fell due while
/// the server was stopped are counted from startup rather than from while the server was off
/// (`#21815`).
pub async fn latest_receiving_resumed_at(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let row: Option<(DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "startedAt", "lastReceivingAt"
           FROM "InstanceReceivingPeriod"
           WHERE "deletedAt" IS NULL
           ORDER BY "lastReceivingAt" DESC
           LIMIT 1"#,
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let (started_at, last_receiving_at) = row?;
    if now.signed_duration_since(last_receiving_at)
        > ChronoDuration::seconds(RECEIVING_GAP_THRESHOLD_SECS)
    {
        Some(now)
    } else {
        Some(started_at)
    }
}

/// Collapses duplicate `(queue, waiting_dedup_key)` jobs within a single batch so
/// a bulk `ON CONFLICT ... DO UPDATE` never attempts to update the same row twice.
/// Keeps the latest payload while retaining the highest `priority`, highest
/// `max_attempts`, and earliest `delay` (matching the SQL `DO UPDATE` clause).
fn collapse_waiting_dedup_jobs<'a>(jobs: &[&'a EnqueueJob]) -> Vec<EnqueueJob> {
    let mut index_by_key: HashMap<(&'a str, &'a str), usize> = HashMap::new();
    let mut collapsed: Vec<EnqueueJob> = Vec::with_capacity(jobs.len());
    for job in jobs {
        let Some(key) = job.waiting_dedup_key.as_deref() else {
            collapsed.push((*job).clone());
            continue;
        };
        if let Some(&pos) = index_by_key.get(&(job.queue.as_str(), key)) {
            let existing = &mut collapsed[pos];
            existing.payload = job.payload.clone();
            existing.priority = existing.priority.max(job.priority);
            existing.delay = existing.delay.min(job.delay);
            existing.max_attempts = existing.max_attempts.max(job.max_attempts);
        } else {
            let pos = collapsed.len();
            index_by_key.insert((job.queue.as_str(), key), pos);
            collapsed.push((*job).clone());
        }
    }
    collapsed
}

/// What became of the jobs inserted together, by their queues' names.
struct BulkInsert {
    /// Those that are new rows.
    inserted: Vec<String>,
    /// Those PostgreSQL refused for what they hold.
    refused: Vec<String>,
}

/// Whether PostgreSQL refused a statement for a value in it, as it would at every attempt: one
/// its column does not take (class 22), or one too large or nested too deep (class 54).
fn is_refused_for_its_content(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|error| error.code())
        .is_some_and(|code| code.starts_with("22") || code.starts_with("54"))
}

/// Wakes the workers of each queue that took a job, new or in the place of a waiting one:
/// the queue of every new row.
async fn wake_queues(
    conn: &mut PgConnection,
    rows: Vec<(String, bool)>,
) -> Result<Vec<String>, sqlx::Error> {
    let queues: BTreeSet<&String> = rows.iter().map(|(queue, _)| queue).collect();
    for queue in queues {
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(JOBS_NOTIFY_CHANNEL)
            .bind(queue)
            .execute(&mut *conn)
            .await?;
    }
    Ok(rows
        .into_iter()
        .filter_map(|(queue, is_new)| is_new.then_some(queue))
        .collect())
}

struct BulkJobColumns {
    queues: Vec<String>,
    payloads: Vec<Value>,
    priorities: Vec<i32>,
    max_attempts: Vec<i32>,
    keys: Vec<Option<String>>,
    waiting_keys: Vec<Option<String>>,
    delays: Vec<f64>,
}

fn build_bulk_columns<'a, I>(jobs: I) -> BulkJobColumns
where
    I: IntoIterator<Item = &'a EnqueueJob>,
{
    let mut cols = BulkJobColumns {
        queues: Vec::new(),
        payloads: Vec::new(),
        priorities: Vec::new(),
        max_attempts: Vec::new(),
        keys: Vec::new(),
        waiting_keys: Vec::new(),
        delays: Vec::new(),
    };
    for job in jobs {
        cols.queues.push(job.queue.clone());
        let payload = with_queueing_trace(storable_json(&job.payload));
        cols.payloads.push(payload.into_owned());
        cols.priorities.push(job.priority);
        cols.max_attempts.push(job.max_attempts.max(1));
        let storable =
            |key: &Option<String>| key.as_deref().map(|key| storable_text(key).into_owned());
        cols.keys.push(storable(&job.idempotency_key));
        cols.waiting_keys.push(storable(&job.waiting_dedup_key));
        cols.delays.push(job.delay.as_secs_f64());
    }
    cols
}

async fn insert_waiting_dedup_batch(
    conn: &mut PgConnection,
    jobs: &[EnqueueJob],
) -> Result<Vec<(String, bool)>, sqlx::Error> {
    let cols = build_bulk_columns(jobs.iter());
    sqlx::query_as::<_, (String, bool)>(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "priority", "max_attempts", "idempotency_key", "waiting_dedup_key", "available_at")
           SELECT "queue", "payload", "priority", "max_attempts", "idempotency_key", "waiting_dedup_key",
                  NOW() + make_interval(secs => "delay")
           FROM unnest($1::text[], $2::jsonb[], $3::int4[], $4::int4[], $5::text[], $6::text[], $7::float8[])
             WITH ORDINALITY AS "job"("queue", "payload", "priority", "max_attempts", "idempotency_key", "waiting_dedup_key", "delay", "at")
           ORDER BY "at"
           ON CONFLICT ("queue", "waiting_dedup_key")
           WHERE "waiting_dedup_key" IS NOT NULL AND "status" = 'queued'
           DO UPDATE SET
               "payload" = EXCLUDED."payload",
               "priority" = GREATEST("ou_jobs"."priority", EXCLUDED."priority"),
               "max_attempts" = GREATEST("ou_jobs"."max_attempts", EXCLUDED."max_attempts"),
               "available_at" = LEAST("ou_jobs"."available_at", EXCLUDED."available_at"),
               "updated_at" = NOW()
           RETURNING "queue", (xmax = 0) AS "was_inserted""#,
    )
    .bind(&cols.queues)
    .bind(&cols.payloads)
    .bind(&cols.priorities)
    .bind(&cols.max_attempts)
    .bind(&cols.keys)
    .bind(&cols.waiting_keys)
    .bind(&cols.delays)
    .fetch_all(conn)
    .await
}

async fn insert_regular_batch(
    conn: &mut PgConnection,
    jobs: &[&EnqueueJob],
) -> Result<Vec<(String, bool)>, sqlx::Error> {
    let cols = build_bulk_columns(jobs.iter().copied());
    sqlx::query_as::<_, (String, bool)>(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "priority", "max_attempts", "idempotency_key", "waiting_dedup_key", "available_at")
           SELECT "queue", "payload", "priority", "max_attempts", "idempotency_key", "waiting_dedup_key",
                  NOW() + make_interval(secs => "delay")
           FROM unnest($1::text[], $2::jsonb[], $3::int4[], $4::int4[], $5::text[], $6::text[], $7::float8[])
             WITH ORDINALITY AS "job"("queue", "payload", "priority", "max_attempts", "idempotency_key", "waiting_dedup_key", "delay", "at")
           ORDER BY "at"
           ON CONFLICT DO NOTHING
           RETURNING "queue", TRUE"#,
    )
    .bind(&cols.queues)
    .bind(&cols.payloads)
    .bind(&cols.priorities)
    .bind(&cols.max_attempts)
    .bind(&cols.keys)
    .bind(&cols.waiting_keys)
    .bind(&cols.delays)
    .fetch_all(conn)
    .await
}

/// Takes the lease `name` of `ou_cron_leases` for `owner`, or renews it, unless another has it.
async fn take_lease(
    pool: &PgPool,
    name: &str,
    owner: &str,
    lease: Duration,
) -> Result<bool, sqlx::Error> {
    let taken = sqlx::query(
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
    .bind(name)
    .bind(owner)
    .bind(lease.as_secs_f64().max(0.001))
    .fetch_optional(pool)
    .await?;
    Ok(taken.is_some())
}

/// The pool a listener takes its connection from: one of its own, of one connection. It is
/// lent for as long as the listener lives, and sqlx gives it back only once PostgreSQL has
/// answered: with a PostgreSQL that is gone, a place of `pool` would never be free again.
///
/// Where the connections ask for an `idle_session_timeout` (`DATABASE_IDLE_SESSION_TIMEOUT_MS`),
/// this one asks for none: it is idle the whole time, and PostgreSQL would end it.
fn listener_pool(pool: &PgPool) -> PgPool {
    let mut options = (*pool.connect_options()).clone();
    let ends_idle_sessions = options
        .get_options()
        .is_some_and(|options| options.contains("idle_session_timeout"));
    if ends_idle_sessions {
        options = options.options([("idle_session_timeout", "0")]);
    }
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(pool.options().get_acquire_timeout())
        .connect_lazy_with(options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::{Path, PathBuf};

    /// Each file of production code in both workspaces, by its path in the repository, without
    /// its tests.
    fn production_code() -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
        fn sources(folder: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
            for entry in std::fs::read_dir(folder)? {
                let path = entry?.path();
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                if path.is_dir() {
                    if name != "tests" && name != "target" {
                        sources(&path, found)?;
                    }
                } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
                    found.push(path);
                }
            }
            Ok(())
        }

        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut files = Vec::new();
        for workspace in ["ee/Rust", "rust/bins", "rust/crates"] {
            sources(&repository.join(workspace), &mut files)?;
        }
        let mut code = Vec::new();
        for file in files {
            let source = std::fs::read_to_string(&file)?;
            let without_tests = source
                .split("#[cfg(test)]\nmod ")
                .next()
                .unwrap_or_default();
            let path = file.strip_prefix(&repository)?.to_string_lossy();
            code.push((path.replace('\\', "/"), without_tests.to_string()));
        }
        code.sort();
        Ok(code)
    }

    /// Tables that lack nothing are left alone (#17011): `CREATE INDEX IF NOT EXISTS` locks its
    /// table though the index is there, which ended every autovacuum of the queue's and held up
    /// all jobs meanwhile. What an earlier release's tables lack is made.
    #[tokio::test]
    async fn only_what_the_queues_tables_lack_is_made() -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;
        for statement in [
            r#"DROP TABLE "ou_scheduled_job_runs""#,
            r#"DROP INDEX "idx_ou_jobs_running_dedup""#,
            r#"ALTER TABLE "ou_job_dead_letters" DROP COLUMN "options""#,
        ] {
            sqlx::query(statement).execute(&pool).await?;
        }
        queue.ensure_schema().await?;
        let made: Vec<String> = sqlx::query_scalar(
            r#"SELECT "relname"::text FROM pg_catalog.pg_class
               WHERE "relname" IN ('ou_scheduled_job_runs', 'idx_ou_jobs_running_dedup')
               UNION ALL
               SELECT "column_name"::text FROM information_schema.columns
               WHERE "table_name" = 'ou_job_dead_letters' AND "column_name" = 'options'"#,
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(made.len(), 3, "{made:?}");

        // From here on, any statement that would change a table is an error.
        for statement in [
            "CREATE FUNCTION refuse() RETURNS event_trigger LANGUAGE plpgsql
             AS $$ BEGIN RAISE EXCEPTION 'a schema change: %', tg_tag; END $$",
            "CREATE EVENT TRIGGER refuse ON ddl_command_start EXECUTE FUNCTION refuse()",
        ] {
            sqlx::query(statement).execute(&pool).await?;
        }
        queue.ensure_schema().await?;
        Ok(())
    }

    /// The queue's tables are made by a server's start, a migration and a restore alone: jobs that
    /// asked for them each time they ran held up every other job (#17011).
    #[test]
    fn nothing_but_a_start_a_migration_and_a_restore_makes_the_queues_tables(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let callers: Vec<String> = production_code()?
            .into_iter()
            .filter(|(_, code)| code.contains(".ensure_schema()"))
            .map(|(path, _)| path)
            .collect();
        assert_eq!(
            callers,
            [
                "ee/Rust/ou-ee/src/restore_runner.rs",
                "rust/bins/oneuptime/src/migrate.rs",
                "rust/crates/ou-app/src/workers.rs",
                // The database of the tests about a security case.
                "rust/crates/ou-domain-platform/src/testing/security_case_ai_project.rs",
                // What `ou-app` calls as the server starts.
                "rust/crates/ou-workers/src/queue_backends.rs",
            ]
        );
        Ok(())
    }

    /// Behind a pooler that hands out its connections by transaction, a lock of a session is
    /// taken in one and given back in another, and stays held (#17260). Only the migrations, which
    /// need a session, and the tests' own databases take one; everything else holds a
    /// [`lock::SharedLock`] or a transaction's lock.
    #[test]
    fn only_the_migrations_take_a_lock_of_a_session() -> Result<(), Box<dyn std::error::Error>> {
        let takers: Vec<String> = production_code()?
            .into_iter()
            .filter(|(_, code)| {
                ["pg_advisory_lock(", "pg_try_advisory_lock("]
                    .iter()
                    .any(|function| code.contains(function))
            })
            .map(|(path, _)| path)
            .collect();
        assert_eq!(
            takers,
            [
                "rust/crates/ou-db-pg/src/migration_lock.rs",
                "rust/crates/ou-db-pg/src/testing.rs",
            ]
        );
        let waiters: Vec<String> = production_code()?
            .into_iter()
            .filter(|(_, code)| code.contains("acquire_advisory_lock("))
            .map(|(path, _)| path)
            .collect();
        assert_eq!(
            waiters,
            [
                "rust/crates/ou-db-pg/src/migration_lock.rs",
                "rust/crates/ou-db-pg/src/release.rs",
                "rust/crates/ou-db-pg/src/schema_migrations.rs",
                "rust/crates/ou-setup/src/data_migrations.rs",
                "rust/crates/ou-setup/src/startup.rs",
            ]
        );
        Ok(())
    }

    /// Each job added is counted in `queue.enqueue.count` by how it went, as Node's queue
    /// counted it: added, or deduplicated when a job of its key is already waiting. The
    /// counters are this process's, and nextest runs each test in a process of its own.
    #[tokio::test]
    async fn each_job_queued_is_counted_added_or_deduplicated(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use ou_runtime::app_metrics::worker::ENQUEUE_COUNT;
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let queue = PgJobQueue::new(db.connect().await?);
        queue.ensure_schema().await?;
        let job = EnqueueJob {
            idempotency_key: Some("count-me-once".to_string()),
            ..EnqueueJob::new("Metrics:Queued", json!({ "jobName": "Count" }))
        };
        assert!(queue.enqueue(&job).await?.is_some());
        assert!(queue.enqueue(&job).await?.is_none());
        assert!(queue
            .enqueue(&EnqueueJob::new("Metrics:Queued", json!({})))
            .await?
            .is_some());
        let counted = |outcome: &str| {
            ENQUEUE_COUNT.sum_of(&[
                ("messaging.system", "bullmq"),
                ("messaging.destination.name", "Metrics:Queued"),
                ("outcome", outcome),
            ])
        };
        assert_eq!(counted("enqueued"), 2.0);
        assert_eq!(counted("deduplicated"), 1.0);
        // One that cannot be added is an error.
        sqlx::query(r#"DROP TABLE "ou_jobs""#)
            .execute(&queue.pool)
            .await?;
        assert!(queue.enqueue(&job).await.is_err());
        assert_eq!(counted("error"), 1.0);
        Ok(())
    }

    /// So that the job's own trace can go back to that of the request that queued it.
    #[tokio::test]
    async fn a_job_says_which_trace_queued_it() -> Result<(), Box<dyn std::error::Error>> {
        use ou_runtime::own_telemetry::{own_telemetry_collector, take_queueing_trace};
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let queue = PgJobQueue::new(db.connect().await?);
        queue.ensure_schema().await?;
        let collector = own_telemetry_collector();
        collector.configure(false, true, false, 1.0);
        let tee = collector.tee_subscriber(tracing::Dispatch::none());
        let _traces = tracing::subscriber::set_default(tee);

        let job = EnqueueJob::new("Traced", json!({ "jobName": "Alone" }));
        let queued = async {
            queue.enqueue(&job).await?;
            queue.enqueue_many(std::slice::from_ref(&job)).await?;
            let items = vec![json!({ "id": 1 })];
            let list = "one".to_string();
            queue
                .push_to_lists("Traced", &[ListItems { list, items }], 1)
                .await
        };
        let request = tracing::info_span!(parent: None, "request");
        tracing::Instrument::instrument(queued, request).await?;
        queue.enqueue(&job).await?;
        let request = collector.drain_spans(100);
        let request = request.last().ok_or("the request made no span")?;
        let queued_by = format!("00-{}-{}-01", request.trace_id, request.span_id);

        let lease = Duration::from_secs(30);
        for expected in [Some(&queued_by), Some(&queued_by), Some(&queued_by), None] {
            let claimed = queue.claim_next("Traced", "worker-a", lease).await?;
            let mut payload = claimed.ok_or("no job")?.payload;
            assert_eq!(take_queueing_trace(&mut payload).as_ref(), expected);
            assert_eq!(payload.get("_oneuptimeTraceContext"), None);
        }
        Ok(())
    }

    /// What a job carries is packed where it is stored: a long text of one letter is small.
    #[tokio::test]
    async fn a_claim_of_small_jobs_leaves_the_large_ones() -> Result<(), Box<dyn std::error::Error>>
    {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let queue = PgJobQueue::new(db.connect().await?);
        queue.ensure_schema().await?;
        let numbers = |many: u64| (0..many).map(|n| n * 7_919 % 1_000_003).collect::<Vec<_>>();
        for (name, data) in [
            ("large", json!(numbers(50_000))),
            ("small", json!(numbers(100))),
            ("packed", json!("a".repeat(500_000))),
        ] {
            let job = EnqueueJob::new("Workflow", json!({ "name": name, "data": data }));
            queue.enqueue(&job).await?;
        }
        let lease = Duration::from_secs(30);
        for expected in ["small", "packed"] {
            let claimed = queue
                .claim_next_small("Workflow", "worker-a", lease)
                .await?
                .ok_or(expected)?;
            assert_eq!(claimed.payload["name"], expected);
        }
        let none = queue
            .claim_next_small("Workflow", "worker-a", lease)
            .await?;
        assert_eq!(none, None);
        let large = queue.claim_next("Workflow", "worker-a", lease).await?;
        assert_eq!(large.ok_or("the large one")?.payload["name"], "large");
        Ok(())
    }

    /// A request's body may nest nearly as deep as serde_json reads, and the job that holds it
    /// deeper: such a job is claimed, tried again, given up on and listed as any other, and the
    /// job after it is claimed (#16911).
    #[tokio::test]
    async fn a_job_nested_deeper_than_serde_json_reads_is_worked_as_any_other(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let queue = PgJobQueue::new(db.connect().await?);
        queue.ensure_schema().await?;
        let lease = Duration::from_secs(30);
        for levels in [127, 128, 200] {
            let body = (0..levels).fold(json!("the end"), |inner, _| json!({ "a": inner }));
            let deep = EnqueueJob {
                max_attempts: 2,
                ..EnqueueJob::new("Workflow", json!({ "data": { "request-body": body } }))
            };
            let id = queue.enqueue(&deep).await?.ok_or("queued")?;
            let after = EnqueueJob::new("Workflow", json!({ "next": levels }));
            queue.enqueue(&after).await?;

            let claim = || queue.claim_next("Workflow", "worker-a", lease);
            let claimed = claim().await?.ok_or("the deep one")?;
            assert_eq!((claimed.id, &claimed.payload), (id, &deep.payload));
            let next = claim().await?.ok_or("the one after it")?;
            assert_eq!(next.payload, after.payload);

            let failure = JobFailure {
                reason: "job failed".to_string(),
                ..JobFailure::default()
            };
            let soon = Duration::from_millis(1);
            queue.fail(id, "worker-a", &failure, soon, soon).await?;
            tokio::time::sleep(Duration::from_millis(20)).await;
            let again = claim().await?.ok_or("its second try")?;
            assert_eq!((again.id, again.attempts), (id, 2));
            queue.fail(id, "worker-a", &failure, soon, soon).await?;
            let dead = queue.latest_dead_letters("Workflow", 1).await?;
            assert_eq!(dead[0].original_job_id, id);
            assert_eq!(dead[0].payload, deep.payload);
        }
        Ok(())
    }

    /// What a sender wrote is claimed as it was queued, whatever its keys: serde_json keeps one
    /// for itself, under which it reads a text as a document of its own and refuses all else. That
    /// one only loses its `$`.
    #[tokio::test]
    async fn a_job_is_claimed_as_it_was_queued_whatever_its_keys(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let queue = PgJobQueue::new(db.connect().await?);
        queue.ensure_schema().await?;
        let lease = Duration::from_secs(30);
        for under_it in [json!(1), json!("[1, 2]"), json!("no document"), json!({})] {
            // PostgreSQL puts the shorter key first.
            let longer = "a key of more than thirty characters";
            let sent = json!({ "data": { longer: 1, ou_wire::SERDE_JSON_KEY: under_it } });
            queue
                .enqueue(&EnqueueJob::new("Workflow", sent.clone()))
                .await?;
            let claimed = queue.claim_next("Workflow", "worker-a", lease).await?;
            let claimed = claimed.ok_or("the job")?.payload;
            assert_eq!(claimed, *ou_wire::storable_json(&sent));
        }
        Ok(())
    }

    /// A job that nobody can read is a failed job at once, and the claim goes on to the next. Of
    /// many such jobs a claim gives up some and says so: the next one goes on from there.
    #[tokio::test]
    async fn a_job_that_cannot_be_read_holds_up_no_other() -> Result<(), Box<dyn std::error::Error>>
    {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;
        let lease = Duration::from_secs(30);
        // A number beyond what a float holds: PostgreSQL stores it, and no reader takes it.
        let unreadable = |many: i32| {
            sqlx::query(
                r#"INSERT INTO "ou_jobs" ("queue", "payload")
                   SELECT 'Workflow', jsonb_build_object('at', n, 'number', 1e400)
                   FROM generate_series(1, $1) n"#,
            )
            .bind(many)
            .execute(&pool)
        };
        let good = EnqueueJob::new("Workflow", json!({ "good": true }));

        unreadable(2).await?;
        queue.enqueue(&good).await?;
        let claimed = queue.claim_next("Workflow", "worker-a", lease).await?;
        assert_eq!(claimed.ok_or("the good one")?.payload, good.payload);
        let dead = queue.latest_dead_letters("Workflow", 10).await?;
        assert_eq!(dead.len(), 2);
        for dead in dead {
            assert_eq!((dead.attempts, dead.payload), (1, Value::Null));
            assert_eq!(dead.processed_by.as_deref(), Some("worker-a"));
            let error = dead.last_error.unwrap_or_default();
            assert!(error.contains("cannot be read"), "{error}");
        }
        // Its payload is kept as it was, and nobody holds it any more.
        let kept: Vec<(String, Option<String>, bool)> = sqlx::query_as(
            r#"SELECT j."status", j."locked_by", j."payload" = d."payload"
               FROM "ou_jobs" j JOIN "ou_job_dead_letters" d ON d."original_job_id" = j."id""#,
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(kept, vec![("dead_letter".to_string(), None, true); 2]);

        unreadable(i32::try_from(MOST_GIVEN_UP_BY_A_CLAIM)? + 1).await?;
        queue.enqueue(&good).await?;
        let claim = || queue.claim_next_small("Workflow", "worker-a", lease);
        let given_up = claim().await;
        assert!(
            matches!(given_up, Err(JobError::Payload { .. })),
            "{given_up:?}"
        );
        assert!(claim()
            .await?
            .is_some_and(|job| job.payload == good.payload));
        assert!(claim().await?.is_none());
        Ok(())
    }

    /// Jobs added together are added in one statement, as BullMQ's `addBulk` added them in one
    /// round trip: each queue's workers are woken, a job whose key an active job holds - or one
    /// of the same batch - is left out, and each is counted by how it went.
    #[tokio::test]
    async fn jobs_added_together_are_added_in_one_statement(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use ou_runtime::app_metrics::worker::ENQUEUE_COUNT;
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;
        let keyed = |queue: &str, key: &str| EnqueueJob {
            idempotency_key: Some(key.to_string()),
            ..EnqueueJob::new(queue, json!({ "jobName": key }))
        };
        assert!(queue
            .enqueue(&keyed("Bulk:Worker", "held"))
            .await?
            .is_some());
        let mut listener = queue.listen().await?;
        let taken = queue
            .enqueue_many(&[
                keyed("Bulk:Worker", "first"),
                keyed("Bulk:Worker", "held"),
                keyed("Bulk:Worker", "second"),
                keyed("Bulk:Worker", "second"),
                EnqueueJob {
                    delay: Duration::from_secs(60),
                    ..EnqueueJob::new("Bulk:Other", json!({ "jobName": "later" }))
                },
            ])
            .await?;
        assert_eq!(taken, 3);
        let names: Vec<String> =
            sqlx::query_scalar(r#"SELECT "payload"->>'jobName' FROM "ou_jobs" ORDER BY "id""#)
                .fetch_all(&pool)
                .await?;
        assert_eq!(names, ["held", "first", "second", "later"]);
        // The delayed one waits its minute.
        let waits: bool = sqlx::query_scalar(
            r#"SELECT "available_at" > NOW() + INTERVAL '50 seconds' FROM "ou_jobs" WHERE "queue" = 'Bulk:Other'"#,
        )
        .fetch_one(&pool)
        .await?;
        assert!(waits);
        // Each queue that took one is woken.
        let mut woken = std::collections::BTreeSet::new();
        for _ in 0..2 {
            let notice = tokio::time::timeout(Duration::from_secs(5), listener.recv()).await??;
            woken.insert(notice.payload().to_string());
        }
        assert_eq!(
            woken.into_iter().collect::<Vec<_>>(),
            ["Bulk:Other", "Bulk:Worker"]
        );
        let counted = |queue: &str, outcome: &str| {
            ENQUEUE_COUNT.sum_of(&[
                ("messaging.system", "bullmq"),
                ("messaging.destination.name", queue),
                ("outcome", outcome),
            ])
        };
        assert_eq!(counted("Bulk:Worker", "enqueued"), 3.0);
        assert_eq!(counted("Bulk:Worker", "deduplicated"), 2.0);
        assert_eq!(counted("Bulk:Other", "enqueued"), 1.0);
        assert_eq!(queue.enqueue_many(&[]).await?, 0);
        Ok(())
    }

    /// #17019: PostgreSQL takes no null character, and refused every job of a batch for one in one
    /// of them. It is replaced, wherever it stands, and a job refused for anything else it holds
    /// is left out alone.
    #[tokio::test]
    async fn a_batch_is_queued_whatever_one_of_its_jobs_holds(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use ou_runtime::app_metrics::worker::ENQUEUE_COUNT;
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;
        let keyed = |queue: &str, key: String, payload: Value| EnqueueJob {
            idempotency_key: Some(key),
            ..EnqueueJob::new(queue, payload)
        };
        let waiting = |key: &str, payload: Value| EnqueueJob {
            waiting_dedup_key: Some(key.to_string()),
            ..EnqueueJob::new("Held:Batch", payload)
        };

        // A job of its own.
        let sent = json!({ "body\0": ["one\0two"] });
        let stored = json!({ "body\u{FFFD}": ["one\u{FFFD}two"] });
        for (job, again) in [
            (keyed("Held:One", "a\0b".to_string(), sent.clone()), None),
            (
                EnqueueJob {
                    queue: "Held:One".to_string(),
                    ..waiting("c\0d", sent.clone())
                },
                Some(()),
            ),
        ] {
            assert!(queue.enqueue(&job).await?.is_some());
            assert_eq!(queue.enqueue(&job).await?.map(|_| ()), again);
        }
        let payloads: Vec<Value> =
            sqlx::query_scalar(r#"SELECT "payload" FROM "ou_jobs" WHERE "queue" = 'Held:One'"#)
                .fetch_all(&pool)
                .await?;
        assert_eq!(payloads, [stored.clone(), stored.clone()]);

        // One of several, beside one whose key is longer than its column.
        let inserted = queue
            .enqueue_many(&[
                keyed("Held:Batch", "a\0b".to_string(), sent.clone()),
                keyed("Held:Batch", "x".repeat(201), json!("refused")),
                keyed("Held:Batch", "last".to_string(), json!("last")),
                waiting("c\0d", sent.clone()),
                waiting(&"y".repeat(201), json!("refused")),
            ])
            .await?;
        assert_eq!(inserted, 3);
        let mut payloads: Vec<Value> =
            sqlx::query_scalar(r#"SELECT "payload" FROM "ou_jobs" WHERE "queue" = 'Held:Batch'"#)
                .fetch_all(&pool)
                .await?;
        payloads.sort_by_key(|payload| payload.is_object());
        assert_eq!(payloads, [json!("last"), stored.clone(), stored]);
        let counted = |outcome: &str| {
            ENQUEUE_COUNT.sum_of(&[
                ("messaging.system", "bullmq"),
                ("messaging.destination.name", "Held:Batch"),
                ("outcome", outcome),
            ])
        };
        assert_eq!(counted("enqueued"), 3.0);
        assert_eq!(counted("error"), 2.0);
        assert_eq!(counted("deduplicated"), 0.0);
        Ok(())
    }

    /// #17019: a batch PostgreSQL could not take in full leaves nothing behind, so that it can be
    /// sent again.
    #[tokio::test]
    async fn a_batch_that_fails_queues_none_of_its_jobs() -> Result<(), Box<dyn std::error::Error>>
    {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;
        sqlx::raw_sql(
            r#"CREATE FUNCTION "no_room"() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN
                 IF NEW."payload"->>'check' = 'second' THEN
                   RAISE EXCEPTION 'no space left on device' USING ERRCODE = '53100';
                 END IF;
                 RETURN NEW;
               END $$;
               CREATE TRIGGER "no_room" BEFORE INSERT ON "ou_jobs"
               FOR EACH ROW EXECUTE FUNCTION "no_room"();"#,
        )
        .execute(&pool)
        .await?;
        let batch: Vec<EnqueueJob> = ["first", "second", "third"]
            .into_iter()
            .map(|check| EnqueueJob::new("Failed:Batch", json!({ "check": check })))
            .collect();
        let queued =
            || sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM "ou_jobs""#).fetch_one(&pool);
        assert!(queue.enqueue_many(&batch).await.is_err());
        assert_eq!(queued().await?, 0);
        sqlx::raw_sql(r#"DROP TRIGGER "no_room" ON "ou_jobs""#)
            .execute(&pool)
            .await?;
        assert_eq!(queue.enqueue_many(&batch).await?, 3);
        assert_eq!(queued().await?, 3);
        Ok(())
    }

    /// #18824
    #[tokio::test]
    async fn a_job_queued_with_what_it_goes_with_is_there_with_it_or_not_at_all(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;
        let mut job = EnqueueJob::new("Together", json!({ "of": "a record" }));
        job.max_attempts = 10;
        job.idempotency_key = Some("record-1".to_string());
        let claim = || queue.claim_next("Together", "w", Duration::from_secs(30));

        let mut tx = pool.begin().await?;
        PgJobQueue::enqueue_on(&mut tx, &job).await?;
        assert!(claim().await?.is_none(), "the record is not there yet");
        tx.rollback().await?;
        assert!(claim().await?.is_none(), "there is no record");

        let mut tx = pool.begin().await?;
        // Twice is once, as for any job of a name.
        PgJobQueue::enqueue_on(&mut tx, &job).await?;
        PgJobQueue::enqueue_on(&mut tx, &job).await?;
        tx.commit().await?;
        let claimed = claim().await?.ok_or("the job came with its record")?;
        assert_eq!(
            (claimed.payload, claimed.max_attempts),
            (job.payload.clone(), 10)
        );
        assert!(claim().await?.is_none());

        // The latest of those that wait once.
        job.waiting_dedup_key = job.idempotency_key.take();
        let mut tx = pool.begin().await?;
        PgJobQueue::enqueue_on(&mut tx, &job).await?;
        job.payload = json!({ "of": "its change" });
        PgJobQueue::enqueue_on(&mut tx, &job).await?;
        tx.commit().await?;
        let claimed = claim().await?.ok_or("the job of the change")?;
        assert_eq!(claimed.payload, job.payload);
        assert!(claim().await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn a_listener_is_not_ended_by_the_pools_idle_session_timeout(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let options: sqlx::postgres::PgConnectOptions = db.url().parse()?;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.options([("idle_session_timeout", "300")]))
            .await?;
        let mut listener = PgJobQueue::new(pool.clone()).listen().await?;
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *listener)
            .await?;
        tokio::time::sleep(std::time::Duration::from_millis(900)).await;
        // The same session, idle three times as long as the pool's connections may be.
        let after: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *listener)
            .await?;
        assert_eq!(after, pid);
        let own: String = sqlx::query_scalar("SHOW idle_session_timeout")
            .fetch_one(&mut *listener)
            .await?;
        assert_eq!(own, "0");
        // The pool's only place is free: the listener's connection is not one of them.
        let pools: String = sqlx::query_scalar("SHOW idle_session_timeout")
            .fetch_one(&pool)
            .await?;
        assert_eq!(pools, "300ms");
        // Where the pool's connections set no idle timeout, neither does the listener's.
        assert!(listener_pool(&db.connect().await?)
            .connect_options()
            .get_options()
            .is_none_or(|options| !options.contains("idle_session_timeout")));
        Ok(())
    }

    /// A claim reads its queue's queued jobs from `idx_ou_jobs_ready` in the order it takes them:
    /// never the whole table, however many finished jobs it keeps.
    #[tokio::test]
    async fn a_claim_reads_the_index_of_what_is_ready() -> Result<(), Box<dyn std::error::Error>> {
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

        for most_stored_bytes in [None, Some(SMALL_JOB_STORED_BYTES)] {
            let claim: Vec<String> =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {CLAIM_NEXT_SQL}")))
                    .bind("q")
                    .bind("worker")
                    .bind(30.0_f64)
                    .bind(most_stored_bytes)
                    .fetch_all(&pool)
                    .await?;
            let claim = claim.join("\n");
            // An index scan, not a bitmap one: the jobs come in the order taken.
            let in_order = "Index Scan using idx_ou_jobs_ready";
            assert!(claim.contains(in_order), "{claim}");
            assert!(!claim.contains("Seq Scan"), "{claim}");
            assert!(!claim.contains("Sort"), "{claim}");
        }

        Ok(())
    }

    /// `claim_next_capped_per_project` skips projects at their running cap so one project's
    /// backlog cannot starve other projects on `RecordCreatedFollowUp`, while reading the ready
    /// and running indexes without a sequential scan or sort.
    #[tokio::test]
    async fn claim_next_capped_per_project_enforces_cap_and_reads_indexes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;

        for fill in [
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "attempts")
               SELECT 'RecordCreatedFollowUp', '{}', 'completed', 1 FROM generate_series(1, 5000)"#,
            r#"ANALYZE "ou_jobs""#,
        ] {
            sqlx::query(sqlx::AssertSqlSafe(fill))
                .execute(&pool)
                .await?;
        }
        let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "EXPLAIN {CLAIM_NEXT_CAPPED_PER_PROJECT_SQL}"
        )))
        .bind(RECORD_FOLLOW_UP_QUEUE_NAME)
        .bind("worker-1")
        .bind(30.0_f64)
        .bind(None::<i32>)
        .bind(2_i64)
        .fetch_all(&pool)
        .await?;
        let plan = plan.join("\n");
        assert!(plan.contains("idx_ou_jobs_ready"), "{plan}");
        assert!(!plan.contains("Seq Scan"), "{plan}");
        assert!(!plan.contains("Sort"), "{plan}");

        // Project A queues 5 jobs ahead of Project B's 2 jobs.
        for i in 0..5 {
            queue
                .enqueue(&EnqueueJob::new(
                    RECORD_FOLLOW_UP_QUEUE_NAME,
                    serde_json::json!({
                        "jobName": "RecordStateChangeFollowUp",
                        "data": { "projectId": "proj-a", "seq": i }
                    }),
                ))
                .await?;
        }
        for i in 0..2 {
            queue
                .enqueue(&EnqueueJob::new(
                    RECORD_FOLLOW_UP_QUEUE_NAME,
                    serde_json::json!({
                        "jobName": "RecordStateChangeFollowUp",
                        "data": { "projectId": "proj-b", "seq": i }
                    }),
                ))
                .await?;
        }

        let lease = Duration::from_secs(60);
        let pid_of = |job: &ClaimedJob| {
            job.payload
                .pointer("/data/projectId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };

        // First two claims take Project A up to its cap of 2.
        let a1 = queue
            .claim_next_capped_per_project(RECORD_FOLLOW_UP_QUEUE_NAME, "w1", lease, 2)
            .await?
            .ok_or("a1")?;
        let a2 = queue
            .claim_next_capped_per_project(RECORD_FOLLOW_UP_QUEUE_NAME, "w1", lease, 2)
            .await?
            .ok_or("a2")?;
        assert_eq!(pid_of(&a1), "proj-a");
        assert_eq!(pid_of(&a2), "proj-a");

        // Next two claims skip Project A's 3 remaining jobs and serve Project B immediately.
        let b1 = queue
            .claim_next_capped_per_project(RECORD_FOLLOW_UP_QUEUE_NAME, "w1", lease, 2)
            .await?
            .ok_or("b1")?;
        let b2 = queue
            .claim_next_capped_per_project(RECORD_FOLLOW_UP_QUEUE_NAME, "w1", lease, 2)
            .await?
            .ok_or("b2")?;
        assert_eq!(pid_of(&b1), "proj-b");
        assert_eq!(pid_of(&b2), "proj-b");

        // While Project A still holds 2 running jobs, no further job of Project A is claimed.
        assert!(queue
            .claim_next_capped_per_project(RECORD_FOLLOW_UP_QUEUE_NAME, "w1", lease, 2)
            .await?
            .is_none());

        // Once one of Project A's jobs finishes, its next waiting job is claimable immediately.
        assert!(queue.ack(a1.id, "w1").await?);
        let a3 = queue
            .claim_next_capped_per_project(RECORD_FOLLOW_UP_QUEUE_NAME, "w1", lease, 2)
            .await?
            .ok_or("a3")?;
        assert_eq!(pid_of(&a3), "proj-a");

        Ok(())
    }

    /// Several projects of one person leave the others their turn: the project that runs the
    /// fewest checks goes first, and only among those that run as many the check that was due
    /// first.
    #[tokio::test]
    async fn a_check_of_the_project_that_runs_the_fewest_is_claimed_first(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;
        for fill in [
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "attempts")
               SELECT 'TelemetryMonitorEvaluation', '{}', 'completed', 1 FROM generate_series(1, 5000)"#,
            r#"ANALYZE "ou_jobs""#,
        ] {
            sqlx::query(sqlx::AssertSqlSafe(fill))
                .execute(&pool)
                .await?;
        }
        let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "EXPLAIN {CLAIM_NEXT_OF_FEWEST_RUNNING_SQL}"
        )))
        .bind("worker-1")
        .bind(30.0_f64)
        .bind(None::<i32>)
        .bind(2_i64)
        .fetch_all(&pool)
        .await?;
        let plan = plan.join("\n");
        // The next few, and not all that wait.
        assert_eq!(plan.matches("idx_ou_jobs_ready").count(), 1, "{plan}");
        for index in ["idx_ou_jobs_telemetry_projects", "idx_ou_jobs_running"] {
            assert!(plan.contains(index), "{plan}");
        }
        assert!(!plan.contains("Seq Scan"), "{plan}");

        let job = |project: &str, number: usize, carries: u64| {
            let carried: Vec<u64> = (0..carries).map(|n| n * 7_919 % 1_000_003).collect();
            let data = json!({ "projectId": project, "number": number, "carried": carried });
            EnqueueJob::new(TELEMETRY_MONITOR_QUEUE_NAME, json!({ "data": data }))
        };
        for number in 1..=4 {
            queue.enqueue(&job("one", number, 0)).await?;
        }
        queue.enqueue(&job("Other", 1, 0)).await?;
        queue.enqueue(&job("other", 2, 0)).await?;
        // Of an earlier release, whose checks named no project.
        let unnamed = EnqueueJob::new(TELEMETRY_MONITOR_QUEUE_NAME, json!({ "data": {} }));
        queue.enqueue(&unnamed).await?;
        let mut later = job("third", 1, 0);
        later.delay = Duration::from_secs(600);
        queue.enqueue(&later).await?;
        queue.enqueue(&job("third", 2, 50_000)).await?;

        let lease = Duration::from_secs(60);
        let told = |claimed: Option<&ClaimedJob>| {
            claimed.map(|job| {
                let data = &job.payload["data"];
                let project = data["projectId"].as_str().unwrap_or("none");
                (project.to_lowercase(), data["number"].as_u64())
            })
        };
        let mut order = Vec::new();
        let mut first = None;
        for _ in 0..7 {
            let claimed = queue
                .claim_next_small_capped_per_project(TELEMETRY_MONITOR_QUEUE_NAME, "w1", lease, 2)
                .await?;
            order.push(told(claimed.as_ref()));
            first = first.or(claimed);
        }
        let of = |project: &str, number: u64| Some((project.to_string(), Some(number)));
        assert_eq!(
            order,
            [
                of("one", 1),
                of("other", 1),
                Some(("none".to_string(), None)),
                of("one", 2),
                of("other", 2),
                // Two of `one` wait, which runs as many as it may, and one that is large.
                None,
                None,
            ]
        );
        let any_size = queue
            .claim_next_capped_per_project(TELEMETRY_MONITOR_QUEUE_NAME, "w1", lease, 2)
            .await?;
        assert_eq!(told(any_size.as_ref()), of("third", 2));
        assert!(queue.ack(first.ok_or("one")?.id, "w1").await?);
        let next = queue
            .claim_next_capped_per_project(TELEMETRY_MONITOR_QUEUE_NAME, "w1", lease, 2)
            .await?;
        assert_eq!(told(next.as_ref()), of("one", 3));

        // However many of a project that runs some are due before it.
        sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "available_at")
               SELECT 'TelemetryMonitorEvaluation', '{"data": {"projectId": "one"}}',
                      NOW() - INTERVAL '1 hour'
               FROM generate_series(1, 600)"#,
        )
        .execute(&pool)
        .await?;
        queue.enqueue(&job("fourth", 1, 0)).await?;
        let next = queue
            .claim_next_capped_per_project(TELEMETRY_MONITOR_QUEUE_NAME, "w1", lease, 3)
            .await?;
        assert_eq!(told(next.as_ref()), of("fourth", 1));
        // Of more than it looks at it takes any that runs none.
        sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload")
               SELECT 'TelemetryMonitorEvaluation',
                      jsonb_build_object('data', jsonb_build_object('projectId', gen_random_uuid()))
               FROM generate_series(1, 300)"#,
        )
        .execute(&pool)
        .await?;
        for _ in 0..3 {
            let next = queue
                .claim_next_capped_per_project(TELEMETRY_MONITOR_QUEUE_NAME, "w1", lease, 3)
                .await?;
            let (project, _) = told(next.as_ref()).ok_or("none was claimed")?;
            assert_ne!(project, "one");
        }
        Ok(())
    }

    #[test]
    fn a_job_keeps_the_latest_of_what_its_attempts_left() {
        assert_eq!(texts_of(None), Vec::<String>::new());
        assert_eq!(texts_of(Some(json!("one"))), Vec::<String>::new());
        assert_eq!(
            texts_of(Some(json!(["a", 1, null, "b"]))),
            vec!["a".to_string(), "b".to_string()]
        );
        assert_eq!(kept_after(None, &[], 3), None);
        assert_eq!(
            kept_after(Some(json!(["a", "b"])), &["c".to_string()], 3),
            Some(json!(["a", "b", "c"]))
        );
        assert_eq!(
            kept_after(
                Some(json!(["a", "b", "c"])),
                &["d".to_string(), "e".to_string()],
                3
            ),
            Some(json!(["c", "d", "e"]))
        );
        assert_eq!(clipped("héllo", 2), "hé");
        let failure = JobFailure::reason("boom");
        assert_eq!(failure.reason, "boom");
        assert_eq!(failure.stack, None);
        assert!(failure.logs.is_empty());
        assert_eq!(failure.options, None);
    }

    /// A job that fails keeps each attempt's error and causes, and its log
    /// lines, across its attempts; when it runs out of them its dead letter
    /// keeps them with when it was queued and last started, the worker that
    /// ran it and the options it ran with. A table an earlier release
    /// created gets the columns, and what it kept reads as kept nothing.
    #[tokio::test]
    async fn a_failed_job_keeps_what_its_attempts_left_into_its_dead_letter(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        // The tables as the release before this one created them, with a
        // dead letter it wrote.
        for statement in [
            r#"CREATE TABLE "ou_jobs" (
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
            r#"CREATE TABLE "ou_job_dead_letters" (
                "id" BIGSERIAL PRIMARY KEY NOT NULL,
                "original_job_id" BIGINT NOT NULL,
                "queue" VARCHAR(100) NOT NULL,
                "payload" JSONB NOT NULL,
                "attempts" INT4 NOT NULL,
                "last_error" TEXT NULL,
                "failed_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
            )"#,
            r#"INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error", "failed_at")
               VALUES (7, 'q', '{"jobName":"Old"}', 1, 'old failure', NOW() - INTERVAL '1 hour')"#,
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&pool)
                .await?;
        }
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;
        // Ensured again: nothing is missing, nothing is added.
        queue.ensure_schema().await?;
        let added: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "information_schema"."columns"
               WHERE "table_schema" = current_schema()
                 AND ("table_name", "column_name") IN (
                     ('ou_jobs', 'processed_at'), ('ou_jobs', 'stack_trace'), ('ou_jobs', 'logs'),
                     ('ou_job_dead_letters', 'created_at'), ('ou_job_dead_letters', 'processed_at'),
                     ('ou_job_dead_letters', 'processed_by'), ('ou_job_dead_letters', 'stack_trace'),
                     ('ou_job_dead_letters', 'logs'), ('ou_job_dead_letters', 'options'))"#,
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(added, 9);
        let old = queue.latest_dead_letters("q", 25).await?;
        assert_eq!(old.len(), 1);
        assert_eq!(old[0].original_job_id, 7);
        assert_eq!(old[0].last_error.as_deref(), Some("old failure"));
        assert_eq!(old[0].created_at, None);
        assert_eq!(old[0].processed_at, None);
        assert_eq!(old[0].processed_by, None);
        assert!(old[0].stack_trace.is_empty() && old[0].logs.is_empty());
        assert_eq!(old[0].options, None);

        let mut job = EnqueueJob::new("q", json!({"jobName": "Flaky"}));
        job.max_attempts = 2;
        job.priority = 3;
        job.idempotency_key = Some("flaky-1".to_string());
        let id = queue.enqueue(&job).await?.ok_or("queued")?;
        let first = queue
            .claim_next("q", "worker-a", Duration::from_secs(30))
            .await?
            .ok_or("first claim")?;
        assert_eq!(first.id, id);
        assert_eq!(first.priority, 3);
        assert_eq!(first.idempotency_key.as_deref(), Some("flaky-1"));
        let queued_at = first.created_at.ok_or("created_at")?;
        let due_at = first.available_at.ok_or("available_at")?;
        let started_at = first.processed_at.ok_or("processed_at")?;
        assert!(queued_at <= due_at && due_at <= started_at);
        let retried = queue
            .fail(
                id,
                "worker-a",
                &JobFailure {
                    reason: "job failed: first".to_string(),
                    stack: Some("job failed: first\nCaused by: refused".to_string()),
                    logs: vec!["[+0ms] Started".to_string(), "[+5ms] first".to_string()],
                    options: Some(json!({"attempts": 2})),
                },
                Duration::from_millis(1),
                Duration::from_millis(1),
            )
            .await?;
        assert!(matches!(retried, NackOutcome::ScheduledRetry { .. }));
        // Retried, it keeps what the attempt left, and no dead letter yet.
        let (kept_stack, kept_logs): (Option<Value>, Option<Value>) =
            sqlx::query_as(r#"SELECT "stack_trace", "logs" FROM "ou_jobs" WHERE "id" = $1"#)
                .bind(id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            kept_stack,
            Some(json!(["job failed: first\nCaused by: refused"]))
        );
        assert_eq!(kept_logs, Some(json!(["[+0ms] Started", "[+5ms] first"])));
        assert_eq!(queue.latest_dead_letters("q", 25).await?.len(), 1);

        tokio::time::sleep(Duration::from_millis(20)).await;
        let second = queue
            .claim_next("q", "worker-b", Duration::from_secs(30))
            .await?
            .ok_or("second claim")?;
        assert_eq!(second.attempts, 2);
        let restarted_at = second.processed_at.ok_or("processed_at again")?;
        assert!(restarted_at >= started_at);
        let long = "x".repeat(MAX_KEPT_FAILED_ATTEMPT_LENGTH + 10);
        let dead = queue
            .fail(
                id,
                "worker-b",
                &JobFailure {
                    reason: "job failed: second".to_string(),
                    stack: Some(long),
                    logs: vec!["[+0ms] Started again".to_string()],
                    options: Some(json!({"attempts": 2, "timeout": 1000})),
                },
                Duration::from_millis(1),
                Duration::from_millis(1),
            )
            .await?;
        assert_eq!(dead, NackOutcome::DeadLettered);

        let letters = queue.latest_dead_letters("q", 25).await?;
        assert_eq!(letters.len(), 2);
        let letter = &letters[0];
        assert_eq!(letter.original_job_id, id);
        assert_eq!(letter.queue, "q");
        assert_eq!(letter.payload, json!({"jobName": "Flaky"}));
        assert_eq!(letter.attempts, 2);
        assert_eq!(letter.last_error.as_deref(), Some("job failed: second"));
        assert_eq!(letter.created_at, Some(queued_at));
        assert_eq!(letter.processed_at, Some(restarted_at));
        assert_eq!(letter.processed_by.as_deref(), Some("worker-b"));
        assert_eq!(letter.stack_trace.len(), 2);
        assert_eq!(
            letter.stack_trace[0],
            "job failed: first\nCaused by: refused"
        );
        assert_eq!(
            letter.stack_trace[1].chars().count(),
            MAX_KEPT_FAILED_ATTEMPT_LENGTH
        );
        assert_eq!(
            letter.logs,
            vec!["[+0ms] Started", "[+5ms] first", "[+0ms] Started again"]
        );
        assert_eq!(
            letter.options,
            Some(json!({"attempts": 2, "timeout": 1000}))
        );
        assert_eq!(queue.latest_dead_letters("q", 1).await?.len(), 1);
        assert!(queue.latest_dead_letters("other", 25).await?.is_empty());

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
    async fn live_postgres_skip_locked_retries_dlq_and_cron(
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

        // 4. Distributed cron lease exclusivity & takeover after expiry. The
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

    /// Regression for #21815: scheduled jobs that fell due while OneUptime was stopped are not
    /// counted as overdue right after startup, while a genuine backlog lasting past `overdue_after`
    /// during continuous uptime still triggers.
    #[tokio::test]
    async fn queue_liveness_counts_scheduled_job_lateness_from_resume_after_stop(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;
        sqlx::query(
            r#"CREATE TABLE "InstanceReceivingPeriod" (
                   "startedAt" TIMESTAMPTZ NOT NULL,
                   "lastReceivingAt" TIMESTAMPTZ NOT NULL,
                   "deletedAt" TIMESTAMPTZ NULL
               )"#,
        )
        .execute(&pool)
        .await?;

        let now = Utc::now();
        sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at")
               VALUES ('Worker', '{"jobName":"SelfHeartbeat:Send","isScheduledRun":true}'::jsonb, 'queued', 'repeat:SelfHeartbeat:Send:1', $1)"#,
        )
        .bind(now - ChronoDuration::hours(2))
        .execute(&pool)
        .await?;

        // 1. Server resumed 10 seconds ago after a 2-hour stop -> NOT overdue yet.
        sqlx::query(
            r#"INSERT INTO "InstanceReceivingPeriod" ("startedAt", "lastReceivingAt")
               VALUES ($1, $2), ($3, $4)"#,
        )
        .bind(now - ChronoDuration::hours(5))
        .bind(now - ChronoDuration::hours(2))
        .bind(now - ChronoDuration::seconds(10))
        .bind(now - ChronoDuration::seconds(1))
        .execute(&pool)
        .await?;
        let snap = queue
            .queue_liveness(&["Worker"], now, OVERDUE_SCHEDULED_JOB_AFTER)
            .await?;
        assert_eq!(snap[0].overdue, Some(0));

        // 2. Server has been running continuously for 20 minutes while the job sat unworked ->
        // overdue IS reported!
        sqlx::query(r#"DELETE FROM "InstanceReceivingPeriod""#)
            .execute(&pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "InstanceReceivingPeriod" ("startedAt", "lastReceivingAt")
               VALUES ($1, $2)"#,
        )
        .bind(now - ChronoDuration::minutes(20))
        .bind(now - ChronoDuration::seconds(5))
        .execute(&pool)
        .await?;
        let snap = queue
            .queue_liveness(&["Worker"], now, OVERDUE_SCHEDULED_JOB_AFTER)
            .await?;
        assert_eq!(snap[0].overdue, Some(1));
        Ok(())
    }

    #[tokio::test]
    async fn waiting_dedup_key_implements_keep_last_if_active_and_serializes_execution(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool);
        queue.ensure_schema().await?;

        let make = |seq: u64, delay: Duration| {
            let mut job = EnqueueJob::new("MonitorIngest", json!({ "seq": seq }));
            job.waiting_dedup_key = Some("incoming-request-pending-abc".to_string());
            job.delay = delay;
            job
        };

        // 1. Two queued jobs with the same waiting_dedup_key coalesce into one row with the
        //    latest payload and earliest available_at.
        let id1 = queue
            .enqueue(&make(1, Duration::from_secs(60)))
            .await?
            .ok_or("inserted first")?;
        let id2 = queue
            .enqueue(&make(2, Duration::ZERO))
            .await?
            .ok_or("updated waiting")?;
        assert_eq!(id1, id2);

        // 2. Worker A claims the job -> status = 'running', payload has seq = 2.
        let claimed1 = queue
            .claim_next("MonitorIngest", "worker-a", Duration::from_secs(30))
            .await?
            .ok_or("claimed1")?;
        assert_eq!(claimed1.id, id1);
        assert_eq!(claimed1.payload["seq"], 2);

        // 3. While Worker A is running, a new request enqueues (seq = 3), then another (seq = 4).
        //    A single waiting follow-up row is created and updated to seq = 4.
        let id3 = queue
            .enqueue(&make(3, Duration::ZERO))
            .await?
            .ok_or("queued while running")?;
        assert_ne!(id3, id1);
        let id4 = queue
            .enqueue(&make(4, Duration::ZERO))
            .await?
            .ok_or("updated waiting while running")?;
        assert_eq!(id4, id3);

        // 4. Worker B cannot claim the follow-up job while Worker A is still running the same key!
        let blocked = queue
            .claim_next("MonitorIngest", "worker-b", Duration::from_secs(30))
            .await?;
        assert!(blocked.is_none());

        // 5. Once Worker A acks, Worker B immediately claims the follow-up job (seq = 4).
        let mut listener = queue.listen().await?;
        assert!(queue.ack(claimed1.id, "worker-a").await?);
        let notice = tokio::time::timeout(Duration::from_secs(5), listener.recv()).await??;
        assert_eq!(notice.payload(), "MonitorIngest");

        let claimed2 = queue
            .claim_next("MonitorIngest", "worker-b", Duration::from_secs(30))
            .await?
            .ok_or("claimed2")?;
        assert_eq!(claimed2.id, id3);
        assert_eq!(claimed2.payload["seq"], 4);

        // 6. If Worker B fails while ANOTHER waiting job (seq = 5) was queued behind it, fail()
        //    retires Worker B's attempt cleanly without unique-constraint collision, and seq = 5 runs.
        let id5 = queue
            .enqueue(&make(5, Duration::ZERO))
            .await?
            .ok_or("queued behind worker-b")?;
        let outcome = queue
            .nack(
                claimed2.id,
                "worker-b",
                "transient error",
                Duration::from_secs(1),
                Duration::from_secs(10),
            )
            .await?;
        assert!(matches!(outcome, NackOutcome::ScheduledRetry { .. }));
        let claimed3 = queue
            .claim_next("MonitorIngest", "worker-c", Duration::from_secs(30))
            .await?
            .ok_or("claimed3")?;
        assert_eq!(claimed3.id, id5);
        assert_eq!(claimed3.payload["seq"], 5);
        assert!(queue.ack(claimed3.id, "worker-c").await?);

        // 7. enqueue_many with waiting_dedup_key collapses intra-batch duplicates keeping last payload.
        let bulk_taken = queue
            .enqueue_many(&[make(10, Duration::ZERO), make(11, Duration::ZERO), {
                let mut other = EnqueueJob::new("MonitorIngest", json!({ "seq": 99 }));
                other.waiting_dedup_key = Some("incoming-request-pending-xyz".to_string());
                other
            }])
            .await?;
        assert_eq!(bulk_taken, 2);
        let b1 = queue
            .claim_next("MonitorIngest", "worker-d", Duration::from_secs(30))
            .await?
            .ok_or("b1")?;
        let b2 = queue
            .claim_next("MonitorIngest", "worker-d", Duration::from_secs(30))
            .await?
            .ok_or("b2")?;
        let seqs: Vec<i64> = vec![
            b1.payload["seq"].as_i64().unwrap_or_default(),
            b2.payload["seq"].as_i64().unwrap_or_default(),
        ];
        assert_eq!(seqs, vec![11, 99]);

        Ok(())
    }

    #[tokio::test]
    async fn enqueue_many_mixed_batch_updates_waiting_dedup_and_preserves_priority_and_delay(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool);
        queue.ensure_schema().await?;

        // Seed an existing waiting deduped job with a long delay and low priority.
        let mut seeded = EnqueueJob::new("MixedQueue", json!({ "version": 1 }));
        seeded.waiting_dedup_key = Some("dedup-existing".to_string());
        seeded.priority = 1;
        seeded.delay = Duration::from_secs(600);
        let seeded_id = queue.enqueue(&seeded).await?.ok_or("seeded")?;

        // Send a mixed batch containing:
        // - an update to the existing waiting_dedup_key (bringing delay down to 0 and priority up)
        // - two intra-batch duplicates on a new waiting_dedup_key where the first has higher
        //   priority and zero delay, and the second has the newer payload with lower priority and
        //   a 600s delay
        // - a regular (non-deduped) job
        let mut update_existing = EnqueueJob::new("MixedQueue", json!({ "version": 2 }));
        update_existing.waiting_dedup_key = Some("dedup-existing".to_string());
        update_existing.priority = 5;
        update_existing.delay = Duration::ZERO;

        let mut dup_first = EnqueueJob::new("MixedQueue", json!({ "version": 10 }));
        dup_first.waiting_dedup_key = Some("dedup-intra".to_string());
        dup_first.priority = 20;
        dup_first.delay = Duration::ZERO;

        let mut dup_second = EnqueueJob::new("MixedQueue", json!({ "version": 11 }));
        dup_second.waiting_dedup_key = Some("dedup-intra".to_string());
        dup_second.priority = 2;
        dup_second.delay = Duration::from_secs(600);

        let regular = EnqueueJob::new("MixedQueue", json!({ "kind": "regular" }));

        let mut listener = queue.listen().await?;
        let inserted = queue
            .enqueue_many(&[update_existing, dup_first, dup_second, regular])
            .await?;
        // Two brand-new rows (dedup-intra + regular); dedup-existing updated in place.
        assert_eq!(inserted, 2);

        let notice = tokio::time::timeout(Duration::from_secs(5), listener.recv()).await??;
        assert_eq!(notice.payload(), "MixedQueue");

        // Highest priority (20) and earliest delay (0s) won for dedup-intra, with latest payload (11).
        let first_claimed = queue
            .claim_next("MixedQueue", "worker-1", Duration::from_secs(30))
            .await?
            .ok_or("first claimed")?;
        assert_eq!(first_claimed.priority, 20);
        assert_eq!(first_claimed.payload["version"], 11);

        // Next highest priority (5) is the updated existing row (not dropped by DO NOTHING!).
        let second_claimed = queue
            .claim_next("MixedQueue", "worker-1", Duration::from_secs(30))
            .await?
            .ok_or("second claimed")?;
        assert_eq!(second_claimed.id, seeded_id);
        assert_eq!(second_claimed.priority, 5);
        assert_eq!(second_claimed.payload["version"], 2);

        // Finally the regular job (priority 0).
        let third_claimed = queue
            .claim_next("MixedQueue", "worker-1", Duration::from_secs(30))
            .await?
            .ok_or("third claimed")?;
        assert_eq!(third_claimed.payload["kind"], "regular");
        Ok(())
    }

    #[test]
    fn worker_release_unknown_lease_truncation_and_collapse_without_key() {
        assert_eq!(normalize_worker_release(Some("unknown")), None);
        assert_eq!(normalize_worker_release(Some("UNKNOWN")), None);

        let long_worker = "w".repeat(MAX_LEASE_NAME_LEN + 50);
        let lease = queue_worker_lease_name("LongQueue", &long_worker);
        assert_eq!(lease.len(), MAX_LEASE_NAME_LEN);
        assert!(lease.starts_with("queue-worker:LongQueue:"));

        let plain = EnqueueJob::new("Q", json!({ "n": 1 }));
        let mut keyed = EnqueueJob::new("Q", json!({ "n": 2 }));
        keyed.waiting_dedup_key = Some("k".to_string());
        let collapsed = collapse_waiting_dedup_jobs(&[&plain, &keyed]);
        assert_eq!(collapsed.len(), 2);
        assert_eq!(collapsed[0].payload["n"], 1);
        assert_eq!(collapsed[1].payload["n"], 2);
    }

    #[tokio::test]
    async fn empty_queue_lists_overdue_overflow_batch_error_and_waiting_dedup_dead_letter_notify(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;

        // 1. Empty queue slices are safe no-ops.
        queue
            .heartbeat_queue_workers(&[], "w1", Some("1.0.0"), Duration::from_secs(30))
            .await?;
        assert_eq!(queue.remove_queue_worker(&[], "w1").await?, 0);
        assert!(queue
            .queue_liveness(&[], Utc::now(), Duration::from_secs(60))
            .await?
            .is_empty());

        // 2. Duration::MAX falls back to the 5-minute overdue cutoff rather than failing.
        let liveness = queue
            .queue_liveness(&["EmptyQ"], Utc::now(), Duration::MAX)
            .await?;
        assert_eq!(liveness.len(), 1);
        assert_eq!(liveness[0].overdue, Some(0));

        // 3. Dead-lettering a waiting_dedup_key job emits pg_notify so a waiting sibling can wake.
        let mut listener = queue.listen().await?;
        let mut dlq_job = EnqueueJob::new("DlqDedupNotify", json!({ "seq": 1 }));
        dlq_job.waiting_dedup_key = Some("dlq-k".to_string());
        dlq_job.max_attempts = 1;
        let id = queue.enqueue(&dlq_job).await?.ok_or("enqueue dlq job")?;
        let _ = tokio::time::timeout(Duration::from_secs(5), listener.recv()).await??;
        let claimed = queue
            .claim_next("DlqDedupNotify", "worker-dlq", Duration::from_secs(30))
            .await?
            .ok_or("claim dlq job")?;
        assert_eq!(claimed.id, id);
        let outcome = queue
            .nack(
                id,
                "worker-dlq",
                "permanent failure",
                Duration::from_secs(1),
                Duration::from_secs(10),
            )
            .await?;
        assert_eq!(outcome, NackOutcome::DeadLettered);
        let notice = tokio::time::timeout(Duration::from_secs(5), listener.recv()).await??;
        assert_eq!(notice.payload(), "DlqDedupNotify");

        // 4. enqueue_many records an error metric and returns Err when the pool is closed.
        drop(listener);
        pool.close().await;
        let err = queue
            .enqueue_many(&[EnqueueJob::new("ClosedPoolQ", json!({}))])
            .await;
        assert!(err.is_err());
        Ok(())
    }

    /// A newer job with the key of one that failed does the work of both, also when it is queued
    /// while the other is put back.
    #[tokio::test]
    async fn a_failed_job_is_over_when_a_newer_one_with_its_key_waits(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;
        let claim = || queue.claim_next("Posts", "worker", Duration::from_secs(30));
        let failure = JobFailure::reason("no answer");
        for was_there in [true, false] {
            let job = |text: &str| {
                let mut job = EnqueueJob::new("Posts", json!(text));
                job.waiting_dedup_key = Some(format!("post {was_there}"));
                job
            };
            let older = queue.enqueue(&job("first")).await?.ok_or("not queued")?;
            claim().await?.ok_or("nothing to run")?;
            let mut newer = pool.begin().await?;
            PgJobQueue::enqueue_on(&mut newer, &job("second")).await?;
            let fail = queue.fail(older, "worker", &failure, Duration::ZERO, Duration::ZERO);
            let outcome = if was_there {
                newer.commit().await?;
                fail.await?
            } else {
                let (outcome, committed) = tokio::join!(fail, async {
                    ou_testkit::until_a_statement_waits(&pool).await?;
                    newer.commit().await?;
                    Ok::<_, Box<dyn std::error::Error>>(())
                });
                committed?;
                outcome?
            };
            assert!(
                matches!(outcome, NackOutcome::ScheduledRetry { .. }),
                "{outcome:?}"
            );
            let kept: String = sqlx::query_scalar(
                r#"SELECT CONCAT("status", ': ', "last_error") FROM "ou_jobs" WHERE "id" = $1"#,
            )
            .bind(older)
            .fetch_one(&pool)
            .await?;
            assert_eq!(kept, "completed: no answer");
            let next = claim().await?.ok_or("nothing to run")?;
            assert_eq!(next.payload, "second");
            assert!(queue.ack(next.id, "worker").await?);
            assert!(claim().await?.is_none());
        }
        Ok(())
    }
}
