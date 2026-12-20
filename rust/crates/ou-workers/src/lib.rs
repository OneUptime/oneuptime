//! Background worker runtime, cron scheduler, distributed cron lease manager,
//! single-SQL owner-notification dispatcher, KEDA queue-backlog metrics router,
//! and complete 351-core + 21-enterprise job catalog (`ou-workers`).
//!
//! Built natively on PostgreSQL (`ou-jobs`) and `ou-cache` with zero BullMQ or
//! Redis queue code and zero `unsafe` blocks.

pub mod affected_resources;
pub mod backlog;
pub mod bullmq_cutover;
pub mod catalog;
pub mod consumers;
pub mod cron;
pub mod driver;
pub mod execution;
pub mod external_calendars;
pub mod job_failures;
mod job_metrics;
pub mod kubernetes_compliance;
pub mod monitor_destination;
pub mod monitor_resources;
pub mod network_settings;
pub mod node_dates;
pub mod not_ported;
pub mod owner_dispatch;
pub mod owner_words;
mod pg_queue;
/// Whether a probe is behind, read by OneUptime Health too: kept in ou-admin,
/// which the checks are in, and named here as the jobs have always named it.
pub use ou_admin::probe_behind;
pub mod process_registry;
pub mod queue_inspector;
pub mod queues;
pub mod rotation;
pub mod run_history;
pub mod scheduled_job_records;
pub mod self_heartbeat;
pub mod update_check;
pub mod user_notifications;
pub mod workspace_summary;

/// The executors of the catalog's jobs, organized by domain under
/// `src/executors/<domain>.rs`, each registering the jobs it runs in
/// [`register_executors`]. A job no file registers keeps the registry's
/// default; a job [`not_ported::NOT_PORTED_JOBS`] says is not ported is not
/// run, whatever is registered for it.
pub mod executors {
    pub mod ai_agent_status;
    pub mod ai_and_platform;
    pub mod code_fix_queue;
    pub mod credentials_at_rest;
    pub mod data_migration_markers;
    pub mod domain_sweeps;
    pub mod finding_alerts;
    pub mod health_record;
    pub(crate) mod incident_custom_fields;
    pub mod incidents;
    pub mod instance_capacity;
    pub mod instance_health_notification;
    pub mod llm_budgets;
    pub mod monitor_status_follow_up;
    pub mod monitor_status_timelines;
    pub mod monitors;
    pub mod on_call;
    pub mod owner_added;
    pub mod owner_event_words;
    pub mod owner_events;
    pub mod owner_notifications;
    pub mod platform_jobs;
    pub mod probe_major_release;
    pub mod retention;
    pub mod runner_status;
    pub mod scheduled_maintenance;
    pub mod served_certificate;
    pub mod server_alert_card;
    pub mod server_alert_destinations;
    pub mod server_alert_subjects;
    pub mod server_alert_test;
    pub mod server_sending_states;
    pub mod shown_images;
    pub mod sign_in_settings_cleared;
    pub mod status_page_subscribers;
    pub mod status_pages;
    pub mod stored_checks;
    pub mod support;
    pub mod telemetry;
    pub mod upgrade_reports;
    pub mod user_on_call_log;
    pub mod workspace_app_health;
    pub mod workspace_reaction_notes;
    pub mod workspace_summaries;
    pub mod workspace_user_groups;
}

pub use crate::backlog::{
    backlog_of, is_clickhouse_pushing_back, WorkerQueueBacklog, TELEMETRY_INSERT_BACKPRESSURE_KEY,
};
pub use crate::consumers::register_queue_consumers;
pub use crate::cron::{
    CacheServerAlertsCheckStore, OWN_CHECK_RUN_TTL, OWN_CHECK_SERVER_ALERTS_KEY,
};
pub use crate::driver::{DriverSettings, StalledJob, WorkerRunReport};
pub use crate::executors::support::{
    BrandingSource, ExecutorDeps, InstallationHealthSource, OneUptimeBranding,
    RecordOnCallPolicyStarter, TelemetryImporter,
};
pub use crate::process_registry::PgProcessRegistry;
pub use crate::run_history::{PgRunRecorder, ValkeyRunRecorder};

/// Registers `ou-workers`' executors on `registry`: one per domain of the
/// core catalog (plus dedicated per-job overrides), reading and writing
/// through `deps`. The domain crates (`ou-domain-incidents`,
/// `ou-domain-core`, `ou-telemetry-jobs`, `ou-domain-platform`) then register
/// their own per-job executors over them (`registry.register_job(...)`).
/// Registering an executor does not make a job run: one that
/// [`not_ported::NOT_PORTED_JOBS`] says is not ported is neither scheduled
/// nor run.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    executors::on_call::register(registry, deps);
    executors::incidents::register(registry, deps);
    executors::status_pages::register(registry, deps);
    executors::monitors::register(registry, deps);
    executors::telemetry::register(registry, deps);
    executors::ai_and_platform::register(registry, deps);
    executors::owner_notifications::register(registry, deps);
    executors::domain_sweeps::register(registry, deps);
    executors::scheduled_maintenance::register(registry, deps);
    executors::user_on_call_log::register(registry, deps);
}

use crate::catalog::{
    core_job_catalog, register_catalog, CatalogRegistrationSummary, DomainExecutorRegistry,
    DomainJobExecutor, InMemoryDomainExecutor, JobExecutionResult, JobKind, JobSpec, UnportedJob,
};
use crate::cron::{
    BasicCronOptions, BasicCronRegistry, FnBasicCronTask, HandlerError, JobDictionary,
    ServerAlertsCheckStore, WorkerJobContext, SERVER_ALERTS_STANDBY_JOB_NAME,
};
use crate::driver::{due_run_payload, job_name_of, stalled_count, STALLED_TOO_OFTEN};
use crate::execution::{
    execute_scheduled_job, handle_unknown_worker_job, retire_legacy_dispatched_schedule,
    BootCoordinator, BootError, BootMigrationHooks, BootStatus, CronLeaseStore, CronLockConfig,
    InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder, ProcessRegistry,
    ScheduledExecutionParams, ScheduledJobOutcome, ScheduledJobRunRecorder, StartupDedupDecision,
    StartupMigration, StartupRunDeduplicator, UnknownJobAction, SCHEDULE_CLAIM_TTL_MS,
};
use crate::owner_dispatch::{
    InMemoryOwnerProbeRunner, OwnerDispatchError, OwnerJobEnqueuer, OwnerNotificationDispatcher,
    OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
};
use crate::queues::{
    read_worker_queues, QueueName, QueuePolicy, QueueRetention, WorkerQueuesSetting, ALL_QUEUES,
    MAX_JOBS_PER_BULK_ADD,
};
use async_trait::async_trait;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::{ConfigWarning, EnvSource};
use ou_jobs::{
    retry_backoff_for_attempt, ClaimedJob, EnqueueJob, JobFailure, NackOutcome, PgJobQueue,
};
use ou_runtime::app_metrics::worker as worker_metrics;
pub use ou_runtime::app_metrics::worker::QueueSizes;
use ou_wire::{build_error_response, ErrorField, ExceptionCode};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use uuid::Uuid;

// ============================================================================
// Errors
// ============================================================================

/// Errors surfaced by [`WorkerRuntime`] and queue backends.
#[derive(Debug, Error)]
pub enum WorkerError {
    /// Queue storage operation failed.
    #[error("worker queue error: {0}")]
    Queue(String),
    /// Boot readiness or migration gate failed.
    #[error(transparent)]
    Boot(#[from] BootError),
    /// Worker attempted to pull jobs before the boot gate opened.
    #[error("worker boot gate is closed; datastores and boot migrations must complete first")]
    BootGateClosed,
    /// Invalid cron schedule encountered.
    #[error(transparent)]
    CronParse(#[from] cron::CronParseError),
    /// Owner notification dispatch error.
    #[error(transparent)]
    OwnerDispatch(#[from] OwnerDispatchError),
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

    /// How many jobs each `ou_jobs.queue` partition holds now, by the states of the Monitor
    /// OneUptime page's `queue.size`, as Node's `readQueueStats` counted a BullMQ queue's: a
    /// scheduled job's next run queued ahead of its time is `scheduled`, not `delayed`. A
    /// partition with no job in any of those states is left out.
    async fn queue_sizes(&self) -> Result<BTreeMap<String, QueueSizes>, WorkerError>;

    /// Purges failed/dead-lettered rows on startup UNLESS `queue.keeps_failed_jobs_on_startup()` is `true`
    /// (`AuditLogWrite` NEVER purges failed jobs on startup).
    async fn purge_startup_failed_jobs(&self, queue: QueueName) -> Result<u64, WorkerError>;

    /// Reclaims jobs whose worker lease expired.
    async fn reclaim_expired_leases(&self, queue: QueueName) -> Result<u64, WorkerError>;

    /// Extends the lease `worker_id` holds on claimed job `job_id` to `lease`
    /// from now, as BullMQ renews a running job's lock: `false` once the job
    /// is no longer its own.
    async fn renew_lease(
        &self,
        job_id: i64,
        worker_id: &str,
        lease: Duration,
    ) -> Result<bool, WorkerError>;

    /// When the next job queued on `queue` falls due, if one is queued.
    async fn next_due_at(&self, queue: QueueName) -> Result<Option<DateTime<Utc>>, WorkerError>;

    /// Queues the run of scheduled job `job_name` due at `due_at` on `queue`
    /// once, however many replicas ask: `false` when a run of it due then
    /// is, or was, queued.
    async fn enqueue_due_run(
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

    /// The names of the queues jobs are queued on from now on, as they are
    /// queued; `None` where the backend cannot say.
    async fn job_wakeups(&self)
        -> Result<Option<tokio::sync::mpsc::Receiver<String>>, WorkerError>;
}

/// The idempotency key of scheduled job `job_name`'s run due at `due_at`, as
/// BullMQ names a repeatable job's run by its due time.
pub fn due_run_key(job_name: &str, due_at: DateTime<Utc>) -> String {
    format!("repeat:{job_name}:{}", due_at.timestamp_millis())
}

/// A scheduled run queued ahead of its due time: a repeatable job's next run
/// waiting in BullMQ, which Node's backlog leaves out.
fn waits_for_its_due_time(
    idempotency_key: Option<&str>,
    available_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> bool {
    available_at > now && idempotency_key.is_some_and(|key| key.starts_with("repeat:"))
}

/// PostgreSQL [`WorkerQueueBackend`] built directly on `ou_jobs::PgJobQueue`.
#[derive(Debug, Clone)]
pub struct PgQueueBackend {
    pool: PgPool,
    inner: PgJobQueue,
}

impl PgQueueBackend {
    /// Wraps an existing Postgres pool and `ou_jobs::PgJobQueue`.
    pub fn new(pool: PgPool) -> Self {
        let inner = PgJobQueue::new(pool.clone());
        Self { pool, inner }
    }

    /// Ensures the `ou_jobs`, `ou_job_dead_letters`, and `ou_cron_leases` tables exist.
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

    async fn ack(&self, job_id: i64, worker_id: &str) -> Result<bool, WorkerError> {
        self.inner
            .ack(job_id, worker_id)
            .await
            .map_err(|e| WorkerError::Queue(e.to_string()))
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
            .map_err(|e| WorkerError::Queue(e.to_string()))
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
            .map_err(|e| WorkerError::Queue(e.to_string()))
    }

    async fn move_to_delayed(
        &self,
        job_id: i64,
        worker_id: &str,
        delay: Duration,
    ) -> Result<bool, WorkerError> {
        let delay_secs = delay.as_secs_f64().max(0.001);
        let res = sqlx::query(
            r#"UPDATE "ou_jobs"
               SET "status" = 'queued',
                   "locked_by" = NULL,
                   "lease_expires_at" = NULL,
                   "attempts" = GREATEST(0, "attempts" - 1),
                   "available_at" = NOW() + make_interval(secs => $3),
                   "updated_at" = NOW()
               WHERE "id" = $1 AND "status" = 'running' AND "locked_by" = $2"#,
        )
        .bind(job_id)
        .bind(worker_id)
        .bind(delay_secs)
        .execute(&self.pool)
        .await
        .map_err(|e| WorkerError::Queue(e.to_string()))?;
        Ok(res.rows_affected() == 1)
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

    async fn reclaim_expired_leases(&self, queue: QueueName) -> Result<u64, WorkerError> {
        self.inner
            .reclaim_expired_leases(queue.as_str())
            .await
            .map_err(|e| WorkerError::Queue(e.to_string()))
    }

    async fn renew_lease(
        &self,
        job_id: i64,
        worker_id: &str,
        lease: Duration,
    ) -> Result<bool, WorkerError> {
        pg_queue::renew_lease(&self.pool, job_id, worker_id, lease).await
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
        pg_queue::enqueue_due_run(&self.pool, queue, job_name, due_at).await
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

    async fn job_wakeups(
        &self,
    ) -> Result<Option<tokio::sync::mpsc::Receiver<String>>, WorkerError> {
        pg_queue::job_wakeups(&self.inner).await.map(Some)
    }
}

/// Internal job status in [`InMemoryQueueBackend`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InMemoryJobStatus {
    /// Queued (either ready immediately or delayed until `available_at`).
    Queued,
    /// Claimed and actively executing on a worker.
    Running,
    /// Successfully completed.
    Completed,
    /// Exhausted attempts and dead-lettered.
    DeadLetter,
}

/// Stored row inside [`InMemoryQueueBackend`] for inspection in unit/integration tests.
#[derive(Debug, Clone)]
pub struct InMemoryJobRow {
    /// Monotonic job ID.
    pub id: i64,
    /// Queue name.
    pub queue: String,
    /// JSON payload.
    pub payload: Value,
    /// Current lifecycle state.
    pub status: InMemoryJobStatus,
    /// Priority (higher runs first).
    pub priority: i32,
    /// Attempts made so far.
    pub attempts: i32,
    /// Maximum allowed attempts.
    pub max_attempts: i32,
    /// Optional deduplication key.
    pub idempotency_key: Option<String>,
    /// Earliest claim timestamp.
    pub available_at: DateTime<Utc>,
    /// Claiming worker ID.
    pub locked_by: Option<String>,
    /// Lease expiry timestamp.
    pub lease_expires_at: Option<DateTime<Utc>>,
    /// Last error recorded.
    pub last_error: Option<String>,
}

/// In-memory test [`WorkerQueueBackend`] mirroring Postgres `ou_jobs` semantics for unit
/// and integration tests (production workers run on [`ou_jobs::PgJobQueue`]):
/// priority ordering, active `idempotency_key` partial unique constraint, lease expiry,
/// exponential retry backoff, dead-letter queue, `move_to_delayed`, startup failed-job
/// retention (`AuditLogWrite`), and KEDA backlog accounting.
#[derive(Debug, Default)]
pub struct InMemoryQueueBackend {
    next_id: AtomicI64,
    jobs: Mutex<HashMap<i64, InMemoryJobRow>>,
    dead_letters: Mutex<Vec<InMemoryJobRow>>,
    failures: Mutex<Vec<(i64, JobFailure)>>,
    fail_backlog_reads: AtomicBool,
    fail_enqueues: AtomicBool,
}

impl InMemoryQueueBackend {
    /// Creates an empty in-memory queue backend.
    pub fn new() -> Self {
        Self {
            next_id: AtomicI64::new(1),
            jobs: Mutex::new(HashMap::new()),
            dead_letters: Mutex::new(Vec::new()),
            failures: Mutex::new(Vec::new()),
            fail_backlog_reads: AtomicBool::new(false),
            fail_enqueues: AtomicBool::new(false),
        }
    }

    /// Simulates a queue error when a job is enqueued, for tests of what a caller does when
    /// the queue refuses.
    pub fn set_fail_enqueues(&self, fail: bool) {
        self.fail_enqueues.store(fail, Ordering::SeqCst);
    }

    /// Simulates a queue error when reading a queue's backlog (`backlog_size`, for HTTP 500
    /// testing) or the queues' sizes (`queue_sizes`).
    pub fn set_fail_backlog_reads(&self, fail: bool) {
        self.fail_backlog_reads.store(fail, Ordering::SeqCst);
    }

    /// Inserts a pre-existing dead-letter job (useful for testing startup purge retention).
    pub fn seed_dead_letter(
        &self,
        queue: QueueName,
        payload: Value,
        error: impl Into<String>,
    ) -> i64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let row = InMemoryJobRow {
            id,
            queue: queue.as_str().to_string(),
            payload,
            status: InMemoryJobStatus::DeadLetter,
            priority: 0,
            attempts: 3,
            max_attempts: 3,
            idempotency_key: None,
            available_at: Utc::now(),
            locked_by: None,
            lease_expires_at: None,
            last_error: Some(error.into()),
        };
        self.jobs.lock().insert(id, row.clone());
        self.dead_letters.lock().push(row);
        id
    }

    /// Expires a running job's lease immediately (for crash-recovery tests).
    pub fn expire_lease_now(&self, job_id: i64) {
        if let Some(row) = self.jobs.lock().get_mut(&job_id) {
            row.lease_expires_at = Some(Utc::now() - ChronoDuration::seconds(5));
        }
    }

    /// Makes a queued job due now, as its time coming would (for tests of
    /// runs queued ahead of their time, which then need not wait for it).
    pub fn make_due_now(&self, job_id: i64) {
        self.jobs
            .lock()
            .entry(job_id)
            .and_modify(|row| row.available_at = Utc::now());
    }

    /// Returns a snapshot of a job by ID.
    pub fn get_job(&self, job_id: i64) -> Option<InMemoryJobRow> {
        self.jobs.lock().get(&job_id).cloned()
    }

    /// Returns all jobs currently stored on `queue`.
    pub fn jobs_in_queue(&self, queue: QueueName) -> Vec<InMemoryJobRow> {
        self.jobs
            .lock()
            .values()
            .filter(|j| j.queue == queue.as_str())
            .cloned()
            .collect()
    }

    /// Returns all dead-lettered rows across queues.
    pub fn dead_letters(&self) -> Vec<InMemoryJobRow> {
        self.dead_letters.lock().clone()
    }

    /// What each failed attempt left ([`WorkerQueueBackend::fail`]), with its
    /// job's id, in the order they failed.
    pub fn failures(&self) -> Vec<(i64, JobFailure)> {
        self.failures.lock().clone()
    }
}

#[async_trait]
impl WorkerQueueBackend for InMemoryQueueBackend {
    async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, WorkerError> {
        if self.fail_enqueues.load(Ordering::SeqCst) {
            return Err(WorkerError::Queue("simulated enqueue failure".to_string()));
        }
        let mut guard = self.jobs.lock();
        if let Some(idem) = &job.idempotency_key {
            let duplicate = guard.values().any(|existing| {
                existing.queue == job.queue
                    && existing.idempotency_key.as_deref() == Some(idem.as_str())
                    && matches!(
                        existing.status,
                        InMemoryJobStatus::Queued | InMemoryJobStatus::Running
                    )
            });
            if duplicate {
                return Ok(None);
            }
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let delay_ms = i64::try_from(job.delay.as_millis()).unwrap_or(0);
        guard.insert(
            id,
            InMemoryJobRow {
                id,
                queue: job.queue.clone(),
                payload: job.payload.clone(),
                status: InMemoryJobStatus::Queued,
                priority: job.priority,
                attempts: 0,
                max_attempts: job.max_attempts.max(1),
                idempotency_key: job.idempotency_key.clone(),
                available_at: Utc::now() + ChronoDuration::milliseconds(delay_ms),
                locked_by: None,
                lease_expires_at: None,
                last_error: None,
            },
        );
        Ok(Some(id))
    }

    async fn claim_next(
        &self,
        queue: QueueName,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        self.claim_raw_next(queue.as_str(), worker_id, lease).await
    }

    async fn claim_raw_next(
        &self,
        raw_queue: &str,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        let now = Utc::now();
        let mut guard = self.jobs.lock();
        let best_id = guard
            .values()
            .filter(|j| {
                j.queue == raw_queue
                    && j.status == InMemoryJobStatus::Queued
                    && j.available_at <= now
            })
            // Highest priority first, then the longest due, then the oldest.
            .min_by_key(|j| (std::cmp::Reverse(j.priority), j.available_at, j.id))
            .map(|j| j.id);

        let Some(id) = best_id else {
            return Ok(None);
        };

        let lease_ms = i64::try_from(lease.as_millis().max(1)).unwrap_or(60_000);
        let expires_at = now + ChronoDuration::milliseconds(lease_ms);

        let Some(row) = guard.get_mut(&id) else {
            return Ok(None);
        };
        row.status = InMemoryJobStatus::Running;
        row.locked_by = Some(worker_id.to_string());
        row.lease_expires_at = Some(expires_at);
        row.attempts += 1;

        Ok(Some(ClaimedJob {
            id: row.id,
            queue: row.queue.clone(),
            payload: row.payload.clone(),
            attempts: row.attempts,
            max_attempts: row.max_attempts,
            lease_expires_at: expires_at,
            priority: row.priority,
            idempotency_key: row.idempotency_key.clone(),
            created_at: None,
            available_at: Some(row.available_at),
            processed_at: Some(now),
        }))
    }

    async fn ack(&self, job_id: i64, worker_id: &str) -> Result<bool, WorkerError> {
        let mut guard = self.jobs.lock();
        let Some(row) = guard.get_mut(&job_id) else {
            return Ok(false);
        };
        if row.status != InMemoryJobStatus::Running || row.locked_by.as_deref() != Some(worker_id) {
            return Ok(false);
        }
        row.status = InMemoryJobStatus::Completed;
        row.locked_by = None;
        row.lease_expires_at = None;
        Ok(true)
    }

    async fn nack(
        &self,
        job_id: i64,
        worker_id: &str,
        error_msg: &str,
        base_backoff: Duration,
        max_backoff: Duration,
    ) -> Result<NackOutcome, WorkerError> {
        let mut guard = self.jobs.lock();
        let Some(row) = guard.get_mut(&job_id) else {
            return Err(WorkerError::Queue(format!("job {job_id} not found")));
        };
        if row.status != InMemoryJobStatus::Running || row.locked_by.as_deref() != Some(worker_id) {
            return Err(WorkerError::Queue(format!(
                "job {job_id} not owned by worker {worker_id}"
            )));
        }

        row.last_error = Some(error_msg.to_string());
        row.locked_by = None;
        row.lease_expires_at = None;

        if row.attempts >= row.max_attempts {
            row.status = InMemoryJobStatus::DeadLetter;
            self.dead_letters.lock().push(row.clone());
            return Ok(NackOutcome::DeadLettered);
        }

        let retry_delay = retry_backoff_for_attempt(base_backoff, max_backoff, row.attempts);
        let delay_ms = i64::try_from(retry_delay.as_millis()).unwrap_or(0);
        row.status = InMemoryJobStatus::Queued;
        row.available_at = Utc::now() + ChronoDuration::milliseconds(delay_ms);
        Ok(NackOutcome::ScheduledRetry { retry_delay })
    }

    async fn fail(
        &self,
        job_id: i64,
        worker_id: &str,
        failure: &JobFailure,
        base_backoff: Duration,
        max_backoff: Duration,
    ) -> Result<NackOutcome, WorkerError> {
        let outcome = self
            .nack(
                job_id,
                worker_id,
                &failure.reason,
                base_backoff,
                max_backoff,
            )
            .await?;
        self.failures.lock().push((job_id, failure.clone()));
        Ok(outcome)
    }

    async fn move_to_delayed(
        &self,
        job_id: i64,
        worker_id: &str,
        delay: Duration,
    ) -> Result<bool, WorkerError> {
        let mut guard = self.jobs.lock();
        let Some(row) = guard.get_mut(&job_id) else {
            return Ok(false);
        };
        if row.status != InMemoryJobStatus::Running || row.locked_by.as_deref() != Some(worker_id) {
            return Ok(false);
        }
        let delay_ms = i64::try_from(delay.as_millis().max(1)).unwrap_or(5_000);
        row.status = InMemoryJobStatus::Queued;
        row.locked_by = None;
        row.lease_expires_at = None;
        row.attempts = row.attempts.saturating_sub(1);
        row.available_at = Utc::now() + ChronoDuration::milliseconds(delay_ms);
        Ok(true)
    }

    async fn backlog_size(&self, queue: QueueName) -> Result<u64, WorkerError> {
        if self.fail_backlog_reads.load(Ordering::SeqCst) {
            return Err(WorkerError::Queue(
                "simulated backlog query failure".to_string(),
            ));
        }
        let now = Utc::now();
        let guard = self.jobs.lock();
        let count = guard
            .values()
            .filter(|j| j.queue == queue.as_str() && j.status == InMemoryJobStatus::Queued)
            .filter(|j| !waits_for_its_due_time(j.idempotency_key.as_deref(), j.available_at, now))
            .count();
        Ok(u64::try_from(count).unwrap_or(0))
    }

    async fn queue_sizes(&self) -> Result<BTreeMap<String, QueueSizes>, WorkerError> {
        if self.fail_backlog_reads.load(Ordering::SeqCst) {
            return Err(WorkerError::Queue(
                "simulated backlog query failure".to_string(),
            ));
        }
        let now = Utc::now();
        let mut sizes: BTreeMap<String, QueueSizes> = BTreeMap::new();
        for job in self.jobs.lock().values() {
            if job.status == InMemoryJobStatus::Completed {
                continue;
            }
            let scheduled =
                waits_for_its_due_time(job.idempotency_key.as_deref(), job.available_at, now);
            let size = sizes.entry(job.queue.clone()).or_default();
            match job.status {
                InMemoryJobStatus::Queued if job.available_at <= now => size.waiting += 1,
                InMemoryJobStatus::Queued if scheduled => size.scheduled += 1,
                InMemoryJobStatus::Queued => size.delayed += 1,
                InMemoryJobStatus::Running => size.active += 1,
                InMemoryJobStatus::DeadLetter => size.failed += 1,
                InMemoryJobStatus::Completed => {}
            }
        }
        Ok(sizes)
    }

    async fn purge_startup_failed_jobs(&self, queue: QueueName) -> Result<u64, WorkerError> {
        if queue.keeps_failed_jobs_on_startup() {
            return Ok(0);
        }
        let mut guard = self.jobs.lock();
        let before = guard.len();
        guard.retain(|_, row| {
            !(row.queue == queue.as_str() && row.status == InMemoryJobStatus::DeadLetter)
        });
        let removed = before.saturating_sub(guard.len());
        self.dead_letters
            .lock()
            .retain(|row| row.queue != queue.as_str());
        Ok(u64::try_from(removed).unwrap_or(0))
    }

    async fn reclaim_expired_leases(&self, queue: QueueName) -> Result<u64, WorkerError> {
        let now = Utc::now();
        let mut guard = self.jobs.lock();
        let mut reclaimed = 0u64;
        for row in guard.values_mut() {
            if row.queue != queue.as_str() || row.status != InMemoryJobStatus::Running {
                continue;
            }
            let expired = row.lease_expires_at.is_some_and(|exp| exp < now);
            if !expired {
                continue;
            }
            reclaimed += 1;
            row.locked_by = None;
            row.lease_expires_at = None;
            if row.attempts >= row.max_attempts {
                row.status = InMemoryJobStatus::DeadLetter;
                if row.last_error.is_none() {
                    row.last_error = Some("worker lease expired".to_string());
                }
                self.dead_letters.lock().push(row.clone());
            } else {
                row.status = InMemoryJobStatus::Queued;
                row.available_at = now;
            }
        }
        Ok(reclaimed)
    }

    async fn renew_lease(
        &self,
        job_id: i64,
        worker_id: &str,
        lease: Duration,
    ) -> Result<bool, WorkerError> {
        let mut guard = self.jobs.lock();
        let held = guard.get_mut(&job_id).filter(|row| {
            row.status == InMemoryJobStatus::Running && row.locked_by.as_deref() == Some(worker_id)
        });
        let lease_ms = i64::try_from(lease.as_millis()).unwrap_or(i64::MAX);
        Ok(held
            .map(|row| {
                row.lease_expires_at = Some(Utc::now() + ChronoDuration::milliseconds(lease_ms))
            })
            .is_some())
    }

    async fn next_due_at(&self, queue: QueueName) -> Result<Option<DateTime<Utc>>, WorkerError> {
        Ok(self
            .jobs
            .lock()
            .values()
            .filter(|j| j.queue == queue.as_str() && j.status == InMemoryJobStatus::Queued)
            .map(|j| j.available_at)
            .min())
    }

    async fn enqueue_due_run(
        &self,
        queue: QueueName,
        job_name: &str,
        due_at: DateTime<Utc>,
    ) -> Result<bool, WorkerError> {
        let key = due_run_key(job_name, due_at);
        let mut guard = self.jobs.lock();
        let active = |j: &InMemoryJobRow| {
            j.queue == queue.as_str()
                && j.idempotency_key.as_deref() == Some(&key)
                && matches!(
                    j.status,
                    InMemoryJobStatus::Queued | InMemoryJobStatus::Running
                )
        };
        if due_at <= Utc::now() || guard.values().any(active) {
            return Ok(false);
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        guard.insert(
            id,
            InMemoryJobRow {
                id,
                queue: queue.as_str().to_string(),
                payload: due_run_payload(job_name, due_at),
                status: InMemoryJobStatus::Queued,
                priority: 0,
                attempts: 0,
                max_attempts: queue.policy().retry.max_attempts,
                idempotency_key: Some(key),
                available_at: due_at,
                locked_by: None,
                lease_expires_at: None,
                last_error: None,
            },
        );
        Ok(true)
    }

    async fn reclaim_stalled(
        &self,
        queue: QueueName,
        max_stalled_count: u32,
    ) -> Result<Vec<StalledJob>, WorkerError> {
        let now = Utc::now();
        let mut guard = self.jobs.lock();
        let mut stalled = BTreeMap::new();
        let lapsed = guard.values_mut().filter(|row| {
            row.queue == queue.as_str()
                && row.status == InMemoryJobStatus::Running
                && row.lease_expires_at.is_some_and(|at| at < now)
        });
        for row in lapsed {
            let count = stalled_count(&row.payload).saturating_add(1);
            row.payload["stalledCounter"] = json!(count);
            row.locked_by = None;
            row.lease_expires_at = None;
            let failed = count > i64::from(max_stalled_count);
            if failed {
                row.status = InMemoryJobStatus::DeadLetter;
                row.last_error = Some(STALLED_TOO_OFTEN.to_string());
                self.dead_letters.lock().push(row.clone());
            } else {
                row.status = InMemoryJobStatus::Queued;
                row.attempts = row.attempts.saturating_sub(1).max(0);
                row.available_at = now;
            }
            let job = StalledJob {
                id: row.id,
                job_name: job_name_of(&row.payload),
                failed,
            };
            stalled.insert(row.id, job);
        }
        Ok(stalled.into_values().collect())
    }

    async fn trim_finished(
        &self,
        queue: QueueName,
        retention: &QueueRetention,
    ) -> Result<u64, WorkerError> {
        let mut guard = self.jobs.lock();
        let mut doomed = Vec::new();
        for (status, keep) in [
            (InMemoryJobStatus::Completed, retention.keep_completed_count),
            (InMemoryJobStatus::DeadLetter, retention.keep_failed_count),
        ] {
            let mut ids: Vec<i64> = guard
                .values()
                .filter(|j| j.queue == queue.as_str() && j.status == status)
                .map(|j| j.id)
                .collect();
            ids.sort_unstable_by(|a, b| b.cmp(a));
            doomed.extend(
                ids.into_iter()
                    .skip(usize::try_from(keep).unwrap_or(usize::MAX)),
            );
        }
        for id in &doomed {
            guard.remove(id);
        }
        Ok(u64::try_from(doomed.len()).unwrap_or(u64::MAX))
    }

    async fn job_wakeups(
        &self,
    ) -> Result<Option<tokio::sync::mpsc::Receiver<String>>, WorkerError> {
        Ok(None)
    }
}

/// Bridges [`WorkerQueueBackend`] into [`OwnerJobEnqueuer`] for `OwnerNotifications:Dispatch`.
pub struct QueueBackendOwnerEnqueuer {
    backend: Arc<dyn WorkerQueueBackend>,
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

// ============================================================================
// WorkerConfig
// ============================================================================

/// Validated runtime configuration for [`WorkerRuntime`].
#[derive(Clone)]
pub struct WorkerConfig {
    /// Process role (`APP_ROLE`, e.g. `"all"`, `"worker"`, `"critical-worker"`, `"api"`).
    pub app_role: String,
    /// Release version string (`APP_VERSION`, used for startup dedup and schedule claims).
    pub app_version: String,
    /// Whether running in development mode (disables startup dedup & enables faster dev schedules).
    pub is_development: bool,
    /// Whether queue workers are disabled (`DISABLE_QUEUE_WORKERS=true`, e.g. API role).
    pub disable_queue_workers: bool,
    /// Whether ClickHouse schema sync & data migrations run on boot (`RUN_DATABASE_MIGRATIONS_ON_BOOT`).
    pub run_database_migrations_on_boot: bool,
    /// Whether ClickHouse connection failure at boot is non-fatal.
    pub clickhouse_connect_non_fatal: bool,
    /// Whether deterministic FNV-1a staggering is enabled (`WORKER_CRON_STAGGER_ENABLED`, default `true`).
    pub cron_stagger_enabled: bool,
    /// Whether Enterprise Edition jobs are enabled (`ee_enabled`).
    pub ee_enabled: bool,
    /// Whether the `/worker/inspect/queue/:secret` dashboard is enabled (`ENABLE_QUEUE_DASHBOARD`).
    pub enable_queue_dashboard: bool,
    /// Secret guarding `/worker/inspect/queue/:secret` (`QUEUE_DASHBOARD_SECRET`).
    pub queue_dashboard_secret: String,
    /// Resolved `WORKER_QUEUES` + `APP_ROLE` partition.
    pub worker_queues: WorkerQueuesSetting,
    /// Resolved per-queue concurrency limits across all 13 queues.
    pub concurrencies: BTreeMap<QueueName, usize>,
    /// Unique identifier for this worker process (used for lease ownership).
    pub worker_id: String,
    /// Distributed cron lease timings (default 60s lease, 15s renew, 30s grace).
    pub cron_lock: CronLockConfig,
    /// Non-fatal parse warnings collected from environment variables.
    pub warnings: Vec<ConfigWarning>,
}

impl std::fmt::Debug for WorkerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerConfig")
            .field("app_role", &self.app_role)
            .field("app_version", &self.app_version)
            .field("is_development", &self.is_development)
            .field("disable_queue_workers", &self.disable_queue_workers)
            .field(
                "run_database_migrations_on_boot",
                &self.run_database_migrations_on_boot,
            )
            .field(
                "clickhouse_connect_non_fatal",
                &self.clickhouse_connect_non_fatal,
            )
            .field("cron_stagger_enabled", &self.cron_stagger_enabled)
            .field("ee_enabled", &self.ee_enabled)
            .field("enable_queue_dashboard", &self.enable_queue_dashboard)
            .field(
                "queue_dashboard_secret",
                &if self.queue_dashboard_secret.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field("worker_queues", &self.worker_queues)
            .field("concurrencies", &self.concurrencies)
            .field("worker_id", &self.worker_id)
            .field("cron_lock", &self.cron_lock)
            .field("warnings", &self.warnings)
            .finish()
    }
}

impl WorkerConfig {
    /// Parses [`WorkerConfig`] from `env` without ever panicking.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let app_role = env
            .get_non_empty("APP_ROLE")
            .unwrap_or_else(|| "all".to_string());
        let app_version = env
            .get_non_empty("APP_VERSION")
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
        let is_development = env
            .get_non_empty("NODE_ENV")
            .is_some_and(|v| v.eq_ignore_ascii_case("development"))
            || env.parse_bool("IS_DEVELOPMENT", false, false, &mut warnings);
        let disable_queue_workers =
            env.parse_bool("DISABLE_QUEUE_WORKERS", false, true, &mut warnings);
        let run_database_migrations_on_boot = env.parse_bool(
            "RUN_DATABASE_MIGRATIONS_ON_BOOT",
            true,
            false,
            &mut warnings,
        );
        let clickhouse_connect_non_fatal =
            env.parse_bool("CLICKHOUSE_CONNECT_NON_FATAL", false, false, &mut warnings);
        let cron_stagger_enabled =
            env.parse_bool("WORKER_CRON_STAGGER_ENABLED", true, false, &mut warnings);

        let edition = env.get_non_empty("ONEUPTIME_EDITION");
        let ee_requested = env.parse_bool("IS_ENTERPRISE_EDITION", false, false, &mut warnings);
        let ee_enabled = match edition.as_deref().map(str::to_ascii_lowercase).as_deref() {
            Some("enterprise") => true,
            Some("community") => false,
            _ => ee_requested,
        };

        let raw_worker_queues = env.get_non_empty("WORKER_QUEUES");
        let worker_queues = read_worker_queues(raw_worker_queues.as_deref(), Some(&app_role));

        let mut concurrencies = BTreeMap::new();
        for queue in ALL_QUEUES {
            let c = queue.resolve_concurrency(env, &mut warnings);
            concurrencies.insert(queue, c);
        }

        let worker_id = env
            .get_non_empty("WORKER_ID")
            .unwrap_or_else(|| format!("worker-{}", Uuid::new_v4()));

        let enable_queue_dashboard =
            env.parse_bool("ENABLE_QUEUE_DASHBOARD", false, false, &mut warnings);
        let queue_dashboard_secret = env
            .get_non_empty("QUEUE_DASHBOARD_SECRET")
            .unwrap_or_default();

        Self {
            app_role,
            app_version,
            is_development,
            disable_queue_workers,
            run_database_migrations_on_boot,
            clickhouse_connect_non_fatal,
            cron_stagger_enabled,
            ee_enabled,
            enable_queue_dashboard,
            queue_dashboard_secret,
            worker_queues,
            concurrencies,
            worker_id,
            cron_lock: CronLockConfig::default(),
            warnings,
        }
    }

    /// Returns the effective concurrency configured for `queue`.
    pub fn concurrency_for(&self, queue: QueueName) -> usize {
        self.concurrencies
            .get(&queue)
            .copied()
            .unwrap_or_else(|| queue.policy().default_concurrency)
    }
}

// ============================================================================
// WorkerRuntime & Job Processing
// ============================================================================

/// Parameters for enqueuing a named worker job via [`WorkerRuntime::enqueue_named_job`].
#[derive(Debug, Clone)]
pub struct NamedJobRequest {
    /// Target queue.
    pub queue: QueueName,
    /// Registered job name (or an unknown name during rolling upgrades).
    pub job_name: String,
    /// Arbitrary JSON job payload data.
    pub data: Value,
    /// Whether this run originated from a recurring cron schedule.
    pub is_scheduled_run: bool,
    /// Optional deduplication key (active duplicates are skipped cleanly).
    pub idempotency_key: Option<String>,
    /// Scheduling priority (higher runs first).
    pub priority: i32,
    /// Optional initial delay before the job becomes claimable.
    pub delay: Duration,
    /// Optional explicit `due_at` override (useful for testing hand-back timeouts).
    pub due_at: Option<DateTime<Utc>>,
}

impl NamedJobRequest {
    /// Creates a standard one-off job request on `queue` with default priority and zero delay.
    pub fn one_off(queue: QueueName, job_name: impl Into<String>, data: Value) -> Self {
        Self {
            queue,
            job_name: job_name.into(),
            data,
            is_scheduled_run: false,
            idempotency_key: None,
            priority: 0,
            delay: Duration::ZERO,
            due_at: None,
        }
    }

    /// Creates a scheduled-run job request on `queue`.
    pub fn scheduled(queue: QueueName, job_name: impl Into<String>) -> Self {
        Self {
            queue,
            job_name: job_name.into(),
            data: json!({}),
            is_scheduled_run: true,
            idempotency_key: None,
            priority: 0,
            delay: Duration::ZERO,
            due_at: None,
        }
    }
}

/// Summary returned by [`WorkerRuntime::init_catalog`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogInitReport {
    /// Job catalog registration counts.
    pub catalog: CatalogRegistrationSummary,
    /// `runOnStartup` jobs newly enqueued on this boot.
    pub startup_jobs_enqueued: Vec<String>,
    /// `runOnStartup` jobs skipped because another replica of this release already queued them.
    pub startup_jobs_deduplicated: Vec<String>,
    /// Failed jobs purged on startup by queue (always `0` for `AuditLogWrite`).
    pub startup_failed_purged: BTreeMap<QueueName, u64>,
}

/// Outcome of processing one claimed job via [`WorkerRuntime::process_next_job`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobProcessOutcome {
    /// Known scheduled/dispatched job ran with [`ScheduledJobOutcome`].
    Scheduled {
        /// Queue job ID.
        job_id: i64,
        /// Job name.
        job_name: String,
        /// Outcome (`Success`, `Skipped`, `TimedOut`, or `Failed`).
        outcome: ScheduledJobOutcome,
        /// Retry/DLQ outcome when `Failed` or `TimedOut`.
        nack: Option<NackOutcome>,
        /// Number of legacy schedules retired when a dispatched job arrived via old schedule.
        legacy_schedules_retired: u64,
    },
    /// Known one-off job ran.
    OneOff {
        /// Queue job ID.
        job_id: i64,
        /// Job name.
        job_name: String,
        /// `true` on success, `false` on failure.
        succeeded: bool,
        /// Retry/DLQ outcome when failed.
        nack: Option<NackOutcome>,
    },
    /// Known one-off job whose turn has not come ([`cron::HandlerError::NotItsTurn`]): back on
    /// its queue, none of its attempts used.
    WaitsItsTurn {
        /// Queue job ID.
        job_id: i64,
        /// Job name.
        job_name: String,
        /// How long until it is run again.
        wait: Duration,
    },
    /// Unknown job handled via the rolling-upgrade [`UnknownJobAction`] policy.
    Unknown {
        /// Queue job ID.
        job_id: i64,
        /// Unknown job name.
        job_name: String,
        /// Action taken.
        action: UnknownJobAction,
    },
}

/// Queues, of the owner jobs a dispatch picks, those that run here.
#[derive(Debug)]
struct OwnerJobsThatRunHere {
    queue: QueueBackendOwnerEnqueuer,
    runs_here: BTreeSet<&'static str>,
}

#[async_trait]
impl OwnerJobEnqueuer for OwnerJobsThatRunHere {
    async fn enqueue_batch(&self, jobs: &[EnqueueJob]) -> Result<usize, OwnerDispatchError> {
        let runs_here: Vec<EnqueueJob> = jobs
            .iter()
            .filter(|job| {
                job.payload
                    .get("jobName")
                    .and_then(Value::as_str)
                    .is_some_and(|name| self.runs_here.contains(name))
            })
            .cloned()
            .collect();
        self.queue.enqueue_batch(&runs_here).await
    }
}

/// Adapter that executes `OwnerNotifications:Dispatch` directly through [`OwnerNotificationDispatcher`].
#[derive(Debug)]
struct OwnerDispatchJobExecutor {
    dispatcher: Arc<OwnerNotificationDispatcher>,
    enqueuer: OwnerJobsThatRunHere,
}

#[async_trait]
impl DomainJobExecutor for OwnerDispatchJobExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let outcome = self
            .dispatcher
            .dispatch(Utc::now(), &self.enqueuer)
            .await
            .map_err(|e| HandlerError::Failed(e.to_string()))?;
        Ok(JobExecutionResult {
            records_processed: u64::try_from(outcome.dispatched_jobs.len()).unwrap_or(0),
            summary: format!(
                "dispatched {} owner notification jobs ({} newly enqueued)",
                outcome.dispatched_jobs.len(),
                outcome.newly_enqueued
            ),
        })
    }
}

/// Binding for an auxiliary raw `ou_jobs.queue` partition (such as `"probe-offline-report"`)
/// worked alongside a canonical [`QueueName`] whenever that parent queue is worked here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NamedQueueBinding {
    /// Raw `ou_jobs.queue` column value to drain.
    pub raw_queue: &'static str,
    /// Canonical queue governing gating (`WORKER_QUEUES`), lease, retry, and concurrency policy.
    pub parent_queue: QueueName,
    /// Default registered handler name used when a job payload omits `"jobName"`.
    pub default_job_name: &'static str,
}

/// Unified background worker runtime coordinating queues, cron schedules, leases,
/// rollout dedup, rolling-upgrade handoff, owner-notification dispatch, `BasicCron`,
/// boot gating, and KEDA metrics.
pub struct WorkerRuntime {
    config: WorkerConfig,
    dictionary: Arc<JobDictionary>,
    queue_backend: Arc<dyn WorkerQueueBackend>,
    lease_store: Arc<dyn CronLeaseStore>,
    cache: Arc<dyn CacheBackend>,
    process_registry: Arc<dyn ProcessRegistry>,
    run_recorder: Arc<dyn ScheduledJobRunRecorder>,
    owner_dispatcher: Arc<OwnerNotificationDispatcher>,
    basic_cron: Arc<BasicCronRegistry>,
    boot: Arc<BootCoordinator>,
    unported: Mutex<Vec<UnportedJob>>,
    partly_ported: Mutex<Vec<&'static not_ported::NotPortedJob>>,
    also_worked: Mutex<Vec<QueueName>>,
    named_queues: Mutex<Vec<NamedQueueBinding>>,
    shutdown_begun: tokio::sync::watch::Sender<bool>,
}

impl fmt::Debug for WorkerRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerRuntime")
            .field("worker_id", &self.config.worker_id)
            .field("app_role", &self.config.app_role)
            .field("ee_enabled", &self.config.ee_enabled)
            .field("boot_gate_open", &self.boot.is_gate_open())
            .finish()
    }
}

impl WorkerRuntime {
    /// Constructs a fully wired [`WorkerRuntime`] with custom production backends.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: WorkerConfig,
        queue_backend: Arc<dyn WorkerQueueBackend>,
        lease_store: Arc<dyn CronLeaseStore>,
        cache: Arc<dyn CacheBackend>,
        process_registry: Arc<dyn ProcessRegistry>,
        run_recorder: Arc<dyn ScheduledJobRunRecorder>,
        owner_dispatcher: Arc<OwnerNotificationDispatcher>,
    ) -> Self {
        Self {
            config,
            dictionary: Arc::new(JobDictionary::new()),
            queue_backend,
            lease_store,
            cache,
            process_registry,
            run_recorder,
            owner_dispatcher,
            basic_cron: Arc::new(BasicCronRegistry::new()),
            boot: Arc::new(BootCoordinator::new()),
            unported: Mutex::new(Vec::new()),
            partly_ported: Mutex::new(Vec::new()),
            also_worked: Mutex::new(Vec::new()),
            named_queues: Mutex::new(Vec::new()),
            shutdown_begun: tokio::sync::watch::Sender::new(false),
        }
    }

    /// Whether the server has begun to shut down: `true` from when the
    /// driver stops taking jobs, before it waits for the running ones, as
    /// Node's `GracefulShutdown` handlers of the Workers tier run while its
    /// workers close. A job that hands its work back on shutdown (Node's
    /// `AIInvestigationQueue:HandBackRunsInFlight`) waits for it.
    pub fn shutdown_begun(&self) -> tokio::sync::watch::Receiver<bool> {
        self.shutdown_begun.subscribe()
    }

    /// Creates a self-contained in-memory [`WorkerRuntime`] with working defaults for
    /// single-node tests and end-to-end verification.
    pub fn in_memory(config: WorkerConfig) -> Self {
        let queue_backend = Arc::new(InMemoryQueueBackend::new());
        let lease_store = Arc::new(InMemoryCronLeaseStore::new());
        let cache = Arc::new(LocalCacheBackend::new(10_000));
        let process_registry = Arc::new(InMemoryProcessRegistry::new());
        let run_recorder = Arc::new(InMemoryRunRecorder::new());
        let probe_runner = Arc::new(InMemoryOwnerProbeRunner::new());
        let owner_dispatcher =
            Arc::new(OwnerNotificationDispatcher::with_default_jobs(probe_runner));
        Self::new(
            config,
            queue_backend,
            lease_store,
            cache,
            process_registry,
            run_recorder,
            owner_dispatcher,
        )
    }

    /// Active [`WorkerConfig`].
    pub fn config(&self) -> &WorkerConfig {
        &self.config
    }

    /// Registered [`JobDictionary`] / `ScheduledJobRegistry`.
    pub fn dictionary(&self) -> &Arc<JobDictionary> {
        &self.dictionary
    }

    /// Queue backend.
    pub fn queue_backend(&self) -> &Arc<dyn WorkerQueueBackend> {
        &self.queue_backend
    }

    /// Reads how many jobs each queue holds now, by state, for the Monitor OneUptime page's
    /// `queue.size`, as Node's queue reported each of its queues (`readQueueStats`). Every
    /// queue is reported, one with no job at zero. The jobs of a partition drained for a
    /// queue ([`Self::also_work_raw_queue`]) are that queue's, as they were jobs of one BullMQ
    /// queue in Node. When the read fails no queue's size is reported until one succeeds, as
    /// Node observed nothing of a queue it could not read, rather than its last size.
    pub async fn read_queue_sizes(&self) {
        let read = match self.queue_backend.queue_sizes().await {
            Ok(read) => read,
            Err(err) => {
                tracing::debug!("Failed to read queue stats: {err}");
                worker_metrics::set_queue_sizes(BTreeMap::new());
                return;
            }
        };
        let parents: HashMap<&'static str, QueueName> = self
            .named_queues
            .lock()
            .iter()
            .map(|binding| (binding.raw_queue, binding.parent_queue))
            .collect();
        let mut sizes: BTreeMap<String, QueueSizes> = ALL_QUEUES
            .iter()
            .map(|queue| (queue.as_str().to_string(), QueueSizes::default()))
            .collect();
        for (partition, of_partition) in &read {
            let queue = ALL_QUEUES
                .into_iter()
                .find(|queue| queue.as_str() == partition.as_str())
                .or_else(|| parents.get(partition.as_str()).copied());
            if let Some(size) = queue.and_then(|queue| sizes.get_mut(queue.as_str())) {
                size.add(of_partition);
            }
        }
        worker_metrics::set_queue_sizes(sizes);
    }

    /// Distributed cron lease store.
    pub fn lease_store(&self) -> &Arc<dyn CronLeaseStore> {
        &self.lease_store
    }

    /// Process/schedule claim registry.
    pub fn process_registry(&self) -> &Arc<dyn ProcessRegistry> {
        &self.process_registry
    }

    /// Owner notifications single-SQL dispatcher.
    pub fn owner_dispatcher(&self) -> &Arc<OwnerNotificationDispatcher> {
        &self.owner_dispatcher
    }

    /// Local in-process `BasicCron` registry.
    pub fn basic_cron(&self) -> &Arc<BasicCronRegistry> {
        &self.basic_cron
    }

    /// Boot/migration gate coordinator.
    pub fn boot_coordinator(&self) -> &Arc<BootCoordinator> {
        &self.boot
    }

    /// Registers the job catalog (351 core + 21 EE when `ee_enabled`, or 19 Community
    /// placeholders) but for the jobs this server does not run, claims active schedules, deduplicates & queues `runOnStartup` jobs,
    /// and cleans up startup failed jobs (sparing `AuditLogWrite`).
    pub async fn init_catalog(
        &self,
        mut executors: DomainExecutorRegistry,
    ) -> Result<CatalogInitReport, WorkerError> {
        self.config.worker_queues.log_startup();

        // OwnerNotifications:Dispatch runs on the single-SQL dispatcher while
        // an owner job runs here, and queues only those that do.
        let owner_jobs: BTreeSet<&'static str> = core_job_catalog()
            .iter()
            .chain(
                executors
                    .extra_jobs()
                    .iter()
                    .copied()
                    .filter(|spec| self.config.ee_enabled || !spec.is_enterprise),
            )
            .filter(|spec| spec.kind == JobKind::OwnerDispatched && executors.runs(spec))
            .map(|spec| spec.name)
            .collect();
        if !owner_jobs.is_empty() {
            executors.register_job(
                OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
                Arc::new(OwnerDispatchJobExecutor {
                    dispatcher: Arc::clone(&self.owner_dispatcher),
                    enqueuer: OwnerJobsThatRunHere {
                        queue: QueueBackendOwnerEnqueuer::new(Arc::clone(&self.queue_backend)),
                        runs_here: owner_jobs,
                    },
                }),
            );
        }

        let catalog = register_catalog(
            &self.dictionary,
            Arc::new(executors),
            self.config.ee_enabled,
            self.config.is_development,
            self.config.disable_queue_workers,
            &self.config.worker_queues,
            self.config.cron_stagger_enabled,
        );
        *self.unported.lock() = catalog.unported.clone();
        *self.partly_ported.lock() = catalog.partly_ported.clone();
        if !catalog.unported.is_empty() {
            tracing::warn!("{}", catalog::unported_words(&catalog.unported));
        }
        if !catalog.partly_ported.is_empty() {
            tracing::warn!("{}", catalog::partly_ported_words(&catalog.partly_ported));
        }

        // Claim active schedules on schedule-claimed queues for rolling-upgrade safety.
        let claim_ttl = Duration::from_millis(SCHEDULE_CLAIM_TTL_MS);
        for (job_name, (queue, _schedule)) in self.dictionary.active_schedules() {
            if queue.is_schedule_claimed() {
                let _ = self
                    .process_registry
                    .claim_schedule(queue, &job_name, &self.config.app_version, claim_ttl)
                    .await;
            }
        }

        // Deduplicate & enqueue `runOnStartup` jobs across replicas of `app_version`.
        let dedup = StartupRunDeduplicator::new(
            Arc::clone(&self.cache),
            self.config.app_version.clone(),
            self.config.is_development,
        );
        let mut startup_jobs_enqueued = Vec::new();
        let mut startup_jobs_deduplicated = Vec::new();

        for (job_name, queue, raw_schedule) in &catalog.startup_candidates {
            match dedup.should_run(job_name, raw_schedule).await {
                StartupDedupDecision::Run { .. } | StartupDedupDecision::RunInDevelopment => {
                    let mut ej = EnqueueJob::new(
                        queue.as_str(),
                        json!({
                            "jobName": job_name,
                            "isScheduledRun": true,
                            "isStartupRun": true,
                        }),
                    );
                    ej.max_attempts = queue.policy().retry.max_attempts;
                    let _ = self.queue_backend.enqueue(&ej).await?;
                    startup_jobs_enqueued.push(job_name.clone());
                }
                StartupDedupDecision::SkipDuplicate { .. } => {
                    startup_jobs_deduplicated.push(job_name.clone());
                }
            }
        }

        // Startup failed-job cleanup (AuditLogWrite is NEVER purged!).
        let mut startup_failed_purged = BTreeMap::new();
        if !self.config.disable_queue_workers {
            for &queue in &self.config.worker_queues.queues {
                let purged = self.queue_backend.purge_startup_failed_jobs(queue).await?;
                startup_failed_purged.insert(queue, purged);
            }
        }

        Ok(CatalogInitReport {
            catalog,
            startup_jobs_enqueued,
            startup_jobs_deduplicated,
            startup_failed_purged,
        })
    }

    /// Opens the worker job-pulling gate after datastore readiness is confirmed,
    /// when database and startup migrations have already run externally before
    /// worker startup.
    pub fn open_boot_gate(
        &self,
        postgres_connected: bool,
        clickhouse_connected: bool,
    ) -> Result<BootStatus, WorkerError> {
        let status = self.boot.open_after_external_migrations(
            postgres_connected,
            clickhouse_connected,
            self.config.clickhouse_connect_non_fatal,
        )?;
        Ok(status)
    }

    /// Runs the boot readiness & migration gate; opens the worker job-pulling gate upon success.
    pub async fn boot(
        &self,
        postgres_connected: bool,
        clickhouse_connected: bool,
        migration_hooks: &dyn BootMigrationHooks,
        startup_migrations: &[Arc<dyn StartupMigration>],
    ) -> Result<BootStatus, WorkerError> {
        let status = self
            .boot
            .run_boot(
                postgres_connected,
                clickhouse_connected,
                self.config.clickhouse_connect_non_fatal,
                self.config.run_database_migrations_on_boot,
                migration_hooks,
                startup_migrations,
            )
            .await?;
        Ok(status)
    }

    /// Starts the local `ServerAlerts:Standby` 1-minute `BasicCron` timer outside the queue subsystem.
    ///
    /// Not while the not-ported register says the standby is not run
    /// ([`not_ported::is_not_run`]): it would run, every minute, a check that
    /// is not ported either. The start-up log names it with the other jobs
    /// that are not run.
    pub fn start_server_alerts_standby<F, Fut>(
        &self,
        check_store: Arc<dyn ServerAlertsCheckStore>,
        booted_at: DateTime<Utc>,
        run_locked_alert_check: F,
    ) -> Result<(), WorkerError>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<(), String>> + Send + 'static,
    {
        if not_ported::is_not_run(SERVER_ALERTS_STANDBY_JOB_NAME) {
            return Ok(());
        }
        let runner = Arc::new(run_locked_alert_check);
        let task = FnBasicCronTask::new(SERVER_ALERTS_STANDBY_JOB_NAME, move || {
            let store = Arc::clone(&check_store);
            let runner_c = Arc::clone(&runner);
            async move {
                let now = Utc::now();
                let uptime_ms = u64::try_from(
                    now.signed_duration_since(booted_at)
                        .num_milliseconds()
                        .max(0),
                )
                .unwrap_or(0);
                let _ = crate::cron::run_server_alerts_standby(
                    now,
                    uptime_ms,
                    store.as_ref(),
                    move || (runner_c)(),
                )
                .await;
                Ok(())
            }
        });
        self.basic_cron.schedule(
            SERVER_ALERTS_STANDBY_JOB_NAME,
            BasicCronOptions::new(crate::cron::cron_time::EVERY_MINUTE),
            task,
        )?;
        Ok(())
    }

    /// Enqueues a job by name onto `req.queue` with optional deduplication key, priority, and delay.
    pub async fn enqueue_named_job(
        &self,
        req: NamedJobRequest,
    ) -> Result<Option<i64>, WorkerError> {
        let now = Utc::now();
        let delay_ms = i64::try_from(req.delay.as_millis()).unwrap_or(0);
        let due_at = req
            .due_at
            .unwrap_or_else(|| now + ChronoDuration::milliseconds(delay_ms));
        let mut ej = EnqueueJob::new(
            req.queue.as_str(),
            json!({
                "jobName": req.job_name,
                "isScheduledRun": req.is_scheduled_run,
                "dueAt": due_at.to_rfc3339(),
                "data": req.data,
            }),
        );
        ej.priority = req.priority;
        ej.delay = req.delay;
        ej.idempotency_key = req.idempotency_key;
        ej.max_attempts = req.queue.policy().retry.max_attempts;
        self.queue_backend.enqueue(&ej).await
    }

    /// Claims and executes the next ready job on `queue` enforcing:
    /// - Boot & migration gating (refuses to pull before `boot()` succeeds)
    /// - `DISABLE_QUEUE_WORKERS` & `WORKER_QUEUES` filtering
    /// - Rolling-upgrade `UnknownWorkerJob` policy
    /// - Distributed cron lease + cooperative `JobDeadline` + post-unlock `CronRunReport`
    /// - Legacy schedule retirement for owner-dispatched jobs
    pub async fn process_next_job(
        &self,
        queue: QueueName,
    ) -> Result<Option<JobProcessOutcome>, WorkerError> {
        let Some(claimed) = self.claim_job(queue, queue.policy().lock_duration).await? else {
            return Ok(None);
        };
        self.process_claimed_job(queue, claimed).await.map(Some)
    }

    /// Claims the next job ready on `queue` for this worker, leased for
    /// `lease`: `None` when none is ready, or this process takes none of the
    /// queue's jobs (`DISABLE_QUEUE_WORKERS`, `WORKER_QUEUES`). Refuses
    /// before the boot gate opens.
    pub async fn claim_job(
        &self,
        queue: QueueName,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        if !self.boot.is_gate_open() {
            return Err(WorkerError::BootGateClosed);
        }
        if self.config.disable_queue_workers || !self.config.worker_queues.is_worked_here(queue) {
            return Ok(None);
        }
        self.queue_backend
            .claim_next(queue, &self.config.worker_id, lease)
            .await
    }

    /// Claims and executes one ready job from a raw `ou_jobs.queue` partition
    /// using `parent_queue`'s retry/lease policy and `default_job_name` when
    /// the payload omits `"jobName"`.
    pub async fn process_next_raw_job(
        &self,
        raw_queue: &str,
        parent_queue: QueueName,
        default_job_name: &str,
    ) -> Result<Option<JobProcessOutcome>, WorkerError> {
        let lease = parent_queue.policy().lock_duration;
        if !self.boot.is_gate_open() {
            return Err(WorkerError::BootGateClosed);
        }
        if self.config.disable_queue_workers
            || !self.config.worker_queues.is_worked_here(parent_queue)
        {
            return Ok(None);
        }
        let Some(claimed) = self
            .queue_backend
            .claim_raw_next(raw_queue, &self.config.worker_id, lease)
            .await?
        else {
            return Ok(None);
        };
        self.process_claimed_job_with_fallback(parent_queue, claimed, Some(default_job_name))
            .await
            .map(Some)
    }

    /// Runs a job [`Self::claim_job`] claimed on `queue`, then acks it, fails
    /// it (to retry or dead-letter, as its queue retries) or hands it back,
    /// as [`Self::process_next_job`] does.
    pub async fn process_claimed_job(
        &self,
        queue: QueueName,
        claimed: ClaimedJob,
    ) -> Result<JobProcessOutcome, WorkerError> {
        self.process_claimed_job_with_fallback(queue, claimed, None)
            .await
    }

    pub(crate) async fn process_claimed_job_with_fallback(
        &self,
        queue: QueueName,
        mut claimed: ClaimedJob,
        fallback_job_name: Option<&str>,
    ) -> Result<JobProcessOutcome, WorkerError> {
        let policy = queue.policy();
        let (base_backoff, max_backoff) = retry_backoff_of(&policy, &claimed.payload);
        let explicit_job_name = claimed
            .payload
            .get("jobName")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty());
        let (job_name, resolved_handler) = match explicit_job_name {
            Some(name) => {
                if let Some(h) = self.dictionary.get_handler(name) {
                    (name.to_string(), Some(h))
                } else if let Some(fb) = fallback_job_name {
                    match self.dictionary.get_handler(fb) {
                        Some(h) => (fb.to_string(), Some(h)),
                        None => (name.to_string(), None),
                    }
                } else if !queue.is_schedule_claimed() {
                    match self.dictionary.get_handler(queue.as_str()) {
                        Some(h) => (queue.as_str().to_string(), Some(h)),
                        None => (name.to_string(), None),
                    }
                } else {
                    (name.to_string(), None)
                }
            }
            None => {
                if let Some(fb) = fallback_job_name {
                    match self.dictionary.get_handler(fb) {
                        Some(h) => (fb.to_string(), Some(h)),
                        None => (fb.to_string(), None),
                    }
                } else if !queue.is_schedule_claimed() {
                    match self.dictionary.get_handler(queue.as_str()) {
                        Some(h) => (queue.as_str().to_string(), Some(h)),
                        None => ("unknown".to_string(), None),
                    }
                } else {
                    ("unknown".to_string(), None)
                }
            }
        };
        let is_scheduled_run = claimed
            .payload
            .get("isScheduledRun")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let due_at = claimed
            .payload
            .get("dueAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(Utc::now);
        let mut counted = job_metrics::CountedJob::start(queue, &job_name, &claimed);

        // 1. Unknown job name -> apply rolling-upgrade UnknownWorkerJob policy,
        // but a run a server of another release schedules (or may) goes back
        // to the queue for it, as a job queued once does, where Node skips it.
        let Some(handler) = resolved_handler else {
            let handed_back = is_scheduled_run
                && !matches!(
                    self.process_registry
                        .get_schedule_claim(queue, &job_name)
                        .await,
                    Ok(None)
                );
            let action = handle_unknown_worker_job(
                queue,
                &job_name,
                is_scheduled_run && !handed_back,
                due_at,
                Utc::now(),
                &self.config.app_version,
                self.process_registry.as_ref(),
            )
            .await;

            counted.ended(match &action {
                UnknownJobAction::SkippedClaimedByOtherRelease { .. }
                | UnknownJobAction::RetiredOrphanSchedule { .. }
                | UnknownJobAction::SkippedRegistryUnavailable => worker_metrics::Outcome::Success,
                UnknownJobAction::DelayedForOtherReplica { .. } => worker_metrics::Outcome::Delayed,
                UnknownJobAction::FailedUnrecoverable { .. } => worker_metrics::Outcome::Failure,
            });
            match &action {
                UnknownJobAction::SkippedClaimedByOtherRelease { .. }
                | UnknownJobAction::RetiredOrphanSchedule { .. }
                | UnknownJobAction::SkippedRegistryUnavailable => {
                    let _ = self
                        .queue_backend
                        .ack(claimed.id, &self.config.worker_id)
                        .await?;
                }
                UnknownJobAction::DelayedForOtherReplica { delay } => {
                    let _ = self
                        .queue_backend
                        .move_to_delayed(claimed.id, &self.config.worker_id, *delay)
                        .await?;
                }
                UnknownJobAction::FailedUnrecoverable { reason } => {
                    let reason = self.no_executor_words(&job_name, reason);
                    say_job_failed(queue, &job_name, claimed.id, &reason);
                    let failure = job_failures::unrun_failure(
                        queue,
                        &claimed,
                        &reason,
                        (Duration::ZERO, Duration::ZERO),
                    );
                    let _ = self
                        .queue_backend
                        .fail(
                            claimed.id,
                            &self.config.worker_id,
                            &failure,
                            Duration::ZERO,
                            Duration::ZERO,
                        )
                        .await?;
                }
            }

            return Ok(JobProcessOutcome::Unknown {
                job_id: claimed.id,
                job_name,
                action,
            });
        };

        let timeout = Duration::from_millis(self.dictionary.timeout_ms(&job_name));
        let scheduled_meta = self.dictionary.get_scheduled(&job_name);
        // The attempt's log, from the line Node's queue worker started a job
        // with, kept with what the job ran with should it fail.
        let schedule = scheduled_meta
            .as_ref()
            .filter(|_| is_scheduled_run)
            .map(|meta| meta.effective_schedule.clone());
        let run = job_failures::AttemptRun::start(&claimed, &job_name, timeout, schedule);
        let payload = std::mem::take(&mut claimed.payload);

        // 2. Scheduled or owner-dispatched job -> run under distributed cron lease + report.
        if let Some(meta) = scheduled_meta {
            let exec_res = execute_scheduled_job(
                ScheduledExecutionParams {
                    job_name: job_name.clone(),
                    queue,
                    payload,
                    attempt: claimed.attempts,
                    max_attempts: claimed.max_attempts,
                    timeout,
                    allow_overlap: meta.allow_overlap,
                    owner_id: format!("{}:job-{}", self.config.worker_id, claimed.id),
                    lock_config: self.config.cron_lock,
                },
                handler,
                Arc::clone(&self.lease_store),
                Some(Arc::clone(&self.run_recorder)),
            )
            .await;
            // As Node's queue job ended: a run that returned succeeded, whatever its record
            // says of its time limit.
            counted.ended_with(exec_res.as_ref().err().map(|failure| &failure.error));

            let legacy_schedules_retired =
                if self.dictionary.is_dispatched(&job_name) && is_scheduled_run {
                    retire_legacy_dispatched_schedule(
                        queue,
                        &job_name,
                        &self.config.app_version,
                        self.process_registry.as_ref(),
                    )
                    .await
                    .unwrap_or(0)
                } else {
                    0
                };

            return match exec_res {
                Ok(done) => {
                    let _ = self
                        .queue_backend
                        .ack(claimed.id, &self.config.worker_id)
                        .await?;
                    Ok(JobProcessOutcome::Scheduled {
                        job_id: claimed.id,
                        job_name,
                        outcome: done.outcome,
                        nack: None,
                        legacy_schedules_retired,
                    })
                }
                Err(failure) => {
                    let error = failure.error.to_string();
                    say_job_failed(queue, &job_name, claimed.id, &error);
                    let kept = job_failures::failed_attempt(
                        queue,
                        &claimed,
                        &job_name,
                        &failure.error,
                        (base_backoff, max_backoff),
                        self.config.cron_lock.grace_duration,
                        run,
                    );
                    let nack = self
                        .queue_backend
                        .fail(
                            claimed.id,
                            &self.config.worker_id,
                            &kept,
                            base_backoff,
                            max_backoff,
                        )
                        .await?;
                    Ok(JobProcessOutcome::Scheduled {
                        job_id: claimed.id,
                        job_name,
                        outcome: failure.outcome,
                        nack: Some(nack),
                        legacy_schedules_retired,
                    })
                }
            };
        }

        // 3. One-off job -> run with cooperative deadline and retry/nack policy.
        let deadline = execution::JobDeadline::with_timeout(timeout);
        let report = execution::CronRunReport::new();
        let ctx = WorkerJobContext {
            job_name: job_name.clone(),
            queue,
            payload,
            deadline,
            report: report.clone(),
            attempt: claimed.attempts,
            max_attempts: claimed.max_attempts,
        };
        let hard_cutoff = timeout.saturating_add(self.config.cron_lock.grace_duration);
        let res = match tokio::time::timeout(hard_cutoff, handler.run(ctx)).await {
            Ok(Ok(())) => match report.into_failure() {
                Some(rep_err) => Err(HandlerError::Failed(rep_err.message)),
                None => Ok(()),
            },
            Ok(Err(err)) => Err(err),
            Err(_) => Err(HandlerError::Timeout(format!("{job_name} timed out"))),
        };
        counted.ended_with(res.as_ref().err());

        match res {
            Ok(()) => {
                let _ = self
                    .queue_backend
                    .ack(claimed.id, &self.config.worker_id)
                    .await?;
                Ok(JobProcessOutcome::OneOff {
                    job_id: claimed.id,
                    job_name,
                    succeeded: true,
                    nack: None,
                })
            }
            Err(HandlerError::NotItsTurn { wait, reason }) => {
                tracing::debug!(
                    "Queue job {}/{job_name} (job {}) waits for its turn: {reason}",
                    queue.as_str(),
                    claimed.id
                );
                let _ = self
                    .queue_backend
                    .move_to_delayed(claimed.id, &self.config.worker_id, wait)
                    .await?;
                Ok(JobProcessOutcome::WaitsItsTurn {
                    job_id: claimed.id,
                    job_name,
                    wait,
                })
            }
            Err(err) => {
                let error = err.to_string();
                say_job_failed(queue, &job_name, claimed.id, &error);
                let kept = job_failures::failed_attempt(
                    queue,
                    &claimed,
                    &job_name,
                    &err,
                    (base_backoff, max_backoff),
                    self.config.cron_lock.grace_duration,
                    run,
                );
                let nack = self
                    .queue_backend
                    .fail(
                        claimed.id,
                        &self.config.worker_id,
                        &kept,
                        base_backoff,
                        max_backoff,
                    )
                    .await?;
                Ok(JobProcessOutcome::OneOff {
                    job_id: claimed.id,
                    job_name,
                    succeeded: false,
                    nack: Some(nack),
                })
            }
        }
    }

    /// The jobs of the catalog this server does not run, as
    /// [`Self::init_catalog`] found them: those it has no executor for, and
    /// those whose work is not ported ([`not_ported::Gap::NotRun`]). Never
    /// scheduled, never taken.
    pub fn unported_jobs(&self) -> Vec<UnportedJob> {
        self.unported.lock().clone()
    }

    /// The jobs of the catalog that run here and do less than Node's did
    /// ([`not_ported::Gap::Partial`]), as [`Self::init_catalog`] found them.
    pub fn partly_ported_jobs(&self) -> Vec<&'static not_ported::NotPortedJob> {
        self.partly_ported.lock().clone()
    }

    /// What a job no worker ran fails with: for a catalog job this server
    /// does not run, that first (with the issue that tracks its port, when
    /// the register names one), then `reason`.
    fn no_executor_words(&self, job_name: &str, reason: &str) -> String {
        let unported = self
            .unported
            .lock()
            .iter()
            .find(|job| job.job_name == job_name)
            .map(|job| job.issue);
        match unported {
            Some(Some(issue)) => format!(
                "{job_name} is not ported to Rust yet ({}). {reason}",
                not_ported::issue_url(issue)
            ),
            Some(None) => format!("no Rust executor for {job_name}. {reason}"),
            None => reason.to_string(),
        }
    }

    /// Computes combined waiting + delayed queue backlog across the queues worked by this process
    /// (excluding active/running jobs, and excluding the queues that insert into ClickHouse while
    /// the runtime's cache says ClickHouse pushes back: [`backlog_of`]).
    pub async fn queue_backlog_size(&self) -> Result<u64, WorkerError> {
        backlog_of(
            self.queue_backend.as_ref(),
            &self.config.worker_queues.queues,
            Some(self.cache.as_ref()),
        )
        .await
    }

    /// Builds an Axum [`Router`] exposing the KEDA queue-size endpoints backed by this runtime.
    pub fn metrics_router(self: &Arc<Self>) -> Router {
        build_metrics_router(Arc::clone(self) as Arc<dyn QueueBacklogProvider>)
    }

    /// Creates an [`InMemoryDomainExecutor`] wrapped in a [`DomainExecutorRegistry`] for convenience.
    /// Every job runs it: for tests. A server registers its executors on
    /// [`DomainExecutorRegistry::ported_only`].
    pub fn default_in_memory_executors() -> (Arc<InMemoryDomainExecutor>, DomainExecutorRegistry) {
        let exec = Arc::new(InMemoryDomainExecutor::new());
        let reg = DomainExecutorRegistry::new(Arc::clone(&exec) as Arc<dyn DomainJobExecutor>);
        (exec, reg)
    }
}

/// The backoff between a failed job's tries: its queue's, or where the queue
/// retries nothing, Node's `addJob` default for a job queued with tries of its
/// own (exponential from 5 seconds, with no ceiling).
fn retry_backoff(policy: &QueuePolicy) -> (Duration, Duration) {
    if policy.retry.max_attempts > 1 {
        (policy.retry.base_backoff, policy.retry.max_backoff)
    } else {
        (Duration::from_secs(5), Duration::MAX)
    }
}

/// The field of a job's payload that sets its own wait before its second try, doubled
/// before each try after (Node's `addJob` option `backoffDelayInMs`).
pub const JOB_BACKOFF_DELAY_FIELD: &str = "backoffDelayInMs";

/// [`retry_backoff`], or the job's own (`payload`'s [`JOB_BACKOFF_DELAY_FIELD`]) where it
/// was queued with one: exponential from it, with no ceiling, as BullMQ waits.
fn retry_backoff_of(policy: &QueuePolicy, payload: &Value) -> (Duration, Duration) {
    match payload
        .get(JOB_BACKOFF_DELAY_FIELD)
        .and_then(Value::as_u64)
        .filter(|delay| *delay > 0)
    {
        Some(delay) => (Duration::from_millis(delay), Duration::MAX),
        None => retry_backoff(policy),
    }
}

/// Says a job failed, as Node's queue worker does when BullMQ fails one.
fn say_job_failed(queue: QueueName, job_name: &str, job_id: i64, error: &str) {
    tracing::error!(
        "Queue job failed: {}/{job_name} (job {job_id})",
        queue.as_str()
    );
    tracing::error!("{error}");
}

// ============================================================================
// KEDA HTTP Metrics Router: GET /worker/metrics/queue-size & GET /metrics/queue-size
// ============================================================================

/// Provider queried by the KEDA `/metrics/queue-size` HTTP endpoints.
#[async_trait]
pub trait QueueBacklogProvider: Send + Sync + fmt::Debug {
    /// Returns combined waiting + delayed backlog (STRICTLY excluding active jobs).
    async fn backlog_size(&self) -> Result<u64, WorkerError>;
}

#[async_trait]
impl QueueBacklogProvider for WorkerRuntime {
    async fn backlog_size(&self) -> Result<u64, WorkerError> {
        self.queue_backlog_size().await
    }
}

/// JSON payload returned by `GET /worker/metrics/queue-size` and `GET /metrics/queue-size`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueSizeResponse {
    /// Combined waiting + delayed job count (excluding active/running jobs) for KEDA.
    #[serde(rename = "queueSize")]
    pub queue_size: u64,
}

async fn handle_queue_size(
    State(provider): State<Arc<dyn QueueBacklogProvider>>,
) -> impl IntoResponse {
    match provider.backlog_size().await {
        Ok(queue_size) => (
            StatusCode::OK,
            Json(json!(QueueSizeResponse { queue_size })),
        ),
        // Node passes the error to its last-resort handler, which logs it
        // and answers that the server failed without saying how: the queue's
        // error names the store behind it, and this route is open.
        Err(err) => {
            tracing::error!(error = %err, "The queue backlog could not be read for /metrics/queue-size.");
            let answer = build_error_response(
                ExceptionCode::ServerException,
                "Server Error",
                ErrorField::Error,
                None,
                None,
                None,
            );
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(Value::Object(answer.body)),
            )
        }
    }
}

/// Builds the Axum router serving KEDA queue-backlog metrics on both
/// `GET /worker/metrics/queue-size` and `GET /metrics/queue-size`.
pub fn build_metrics_router(provider: Arc<dyn QueueBacklogProvider>) -> Router {
    Router::new()
        .route("/worker/metrics/queue-size", get(handle_queue_size))
        .route("/metrics/queue-size", get(handle_queue_size))
        .with_state(provider)
}
