//! WorkerConfig, WorkerRuntime, retry backoff, and queue metrics router.

use super::queue_backends::*;
use super::*;
use crate::bullmq_cutover::NodeWorkers;
#[cfg(any(test, feature = "testkit"))]
use crate::catalog::InMemoryDomainExecutor;
use crate::catalog::{
    core_job_catalog, register_catalog, CatalogRegistrationSummary, DomainExecutorRegistry,
    DomainJobExecutor, JobExecutionResult, JobKind, JobSpec,
};
use crate::cron::{
    run_handler, BasicCronOptions, BasicCronRegistry, FnBasicCronTask, HandlerError, JobDictionary,
    ServerAlertsCheckStore, WorkerJobContext, WorkerJobHandler, SERVER_ALERTS_STANDBY_JOB_NAME,
};
use crate::driver::{JobsToTake, OfProjects};
use crate::execution::{
    execute_scheduled_job, handle_unknown_worker_job, retire_legacy_dispatched_schedule,
    CronLeaseStore, CronLockConfig, ProcessRegistry, ScheduledExecutionParams, ScheduledJobOutcome,
    ScheduledJobRunRecorder, StartupDedupDecision, StartupRunDeduplicator, UnknownJobAction,
    SCHEDULE_CLAIM_TTL_MS,
};
#[cfg(any(test, feature = "testkit"))]
use crate::execution::{InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder};
#[cfg(any(test, feature = "testkit"))]
use crate::owner_dispatch::InMemoryOwnerProbeRunner;
use crate::owner_dispatch::{
    OwnerDispatchError, OwnerJobEnqueuer, OwnerNotificationDispatcher,
    OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
};
use crate::queue_clock::QueueClock;
use crate::queues::{read_worker_queues, QueueName, QueuePolicy, WorkerQueuesSetting, ALL_QUEUES};
use async_trait::async_trait;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
#[cfg(any(test, feature = "testkit"))]
use ou_cache::LocalCacheBackend;
use ou_config::{ConfigWarning, EnvSource};
use ou_jobs::{retry_backoff_for_attempt, ClaimedJob, EnqueueJob, NackOutcome};
use ou_runtime::app_metrics::worker as worker_metrics;
use ou_runtime::app_metrics::worker::QueueSizes;
use ou_runtime::job_time;
use ou_runtime::own_telemetry::{in_span, note_failure, take_queueing_trace};
use ou_wire::{build_error_response, ErrorField, ExceptionCode};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::convert::Infallible;
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

/// How long until the queue is told again how a job ended, at first.
const TOLD_AGAIN_AFTER: Duration = Duration::from_secs(1);

/// The same, at most.
const TOLD_AGAIN_AFTER_AT_MOST: Duration = Duration::from_secs(15);

/// For how long it is told: longer than a database takes to fail over.
const TOLD_FOR: Duration = Duration::from_secs(10 * 60);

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
            || env.parse_switch("IS_DEVELOPMENT", false, false, &mut warnings);
        let disable_queue_workers =
            env.parse_switch("DISABLE_QUEUE_WORKERS", false, false, &mut warnings);
        let cron_stagger_enabled =
            env.parse_switch("WORKER_CRON_STAGGER_ENABLED", true, false, &mut warnings);

        let edition = env.get_non_empty("ONEUPTIME_EDITION");
        let ee_requested = env.parse_switch("IS_ENTERPRISE_EDITION", false, true, &mut warnings);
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
            env.parse_switch("ENABLE_QUEUE_DASHBOARD", false, false, &mut warnings);
        let queue_dashboard_secret = env
            .get_non_empty("QUEUE_DASHBOARD_SECRET")
            .unwrap_or_default();

        Self {
            app_role,
            app_version,
            is_development,
            disable_queue_workers,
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
#[cfg(any(test, feature = "testkit"))]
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

#[cfg(any(test, feature = "testkit"))]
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
    /// Known job whose turn has not come ([`cron::HandlerError::NotItsTurn`]), a one-off job or
    /// a run of a scheduled one that was asked for: back on its queue, none of its attempts used.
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
pub(crate) struct OwnerJobsThatRunHere {
    pub(crate) queue: QueueBackendOwnerEnqueuer,
    pub(crate) runs_here: BTreeSet<&'static str>,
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
pub(crate) struct OwnerDispatchJobExecutor {
    pub(crate) dispatcher: Arc<OwnerNotificationDispatcher>,
    pub(crate) enqueuer: OwnerJobsThatRunHere,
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
            .map_err(|e| HandlerError::caused_by(&e))?;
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
    pub(crate) config: WorkerConfig,
    pub(crate) dictionary: Arc<JobDictionary>,
    pub(crate) queue_backend: Arc<dyn WorkerQueueBackend>,
    pub(crate) queue_clock: QueueClock,
    pub(crate) lease_store: Arc<dyn CronLeaseStore>,
    pub(crate) cache: Arc<dyn CacheBackend>,
    pub(crate) process_registry: Arc<dyn ProcessRegistry>,
    pub(crate) run_recorder: Arc<dyn ScheduledJobRunRecorder>,
    pub(crate) owner_dispatcher: Arc<OwnerNotificationDispatcher>,
    pub(crate) basic_cron: Arc<BasicCronRegistry>,
    pub(crate) is_boot_gate_open: AtomicBool,
    pub(crate) also_worked: Mutex<Vec<QueueName>>,
    pub(crate) named_queues: Mutex<Vec<NamedQueueBinding>>,
    pub(crate) rounds: driver::Rounds,
    pub(crate) shutdown_begun: tokio::sync::watch::Sender<bool>,
    /// Ends with `shutdown_begun`, for the jobs that stop then.
    pub(crate) shutdown: execution::JobDeadline,
    pub(crate) node_workers: Option<NodeWorkers>,
}

impl fmt::Debug for WorkerRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerRuntime")
            .field("worker_id", &self.config.worker_id)
            .field("app_role", &self.config.app_role)
            .field("ee_enabled", &self.config.ee_enabled)
            .field("boot_gate_open", &self.is_boot_gate_open())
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
            queue_clock: QueueClock::default(),
            lease_store,
            cache,
            process_registry,
            run_recorder,
            owner_dispatcher,
            basic_cron: Arc::new(BasicCronRegistry::new()),
            is_boot_gate_open: AtomicBool::new(false),
            also_worked: Mutex::new(Vec::new()),
            named_queues: Mutex::new(Vec::new()),
            rounds: driver::Rounds::default(),
            shutdown_begun: tokio::sync::watch::Sender::new(false),
            shutdown: execution::JobDeadline::none(),
            node_workers: None,
        }
    }

    /// This runtime on a server whose own clock is `clock`, which may be wrong.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>) -> Self {
        self.queue_clock = QueueClock::beside(clock);
        self
    }

    /// Leaves the scheduled jobs to the workers of a Node release until they have stopped.
    #[must_use]
    pub fn after(mut self, node_workers: Option<NodeWorkers>) -> Self {
        self.node_workers = node_workers;
        self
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
    #[cfg(any(test, feature = "testkit"))]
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
    #[cfg(any(test, feature = "testkit"))]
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
        let reading = answered_within(STATEMENT_LIMIT, self.queue_backend.queue_sizes());
        let read = match reading.await {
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
    #[cfg(any(test, feature = "testkit"))]
    pub fn lease_store(&self) -> &Arc<dyn CronLeaseStore> {
        &self.lease_store
    }

    /// Process/schedule claim registry.
    #[cfg(any(test, feature = "testkit"))]
    pub fn process_registry(&self) -> &Arc<dyn ProcessRegistry> {
        &self.process_registry
    }

    /// Owner notifications single-SQL dispatcher.
    #[cfg(any(test, feature = "testkit"))]
    pub fn owner_dispatcher(&self) -> &Arc<OwnerNotificationDispatcher> {
        &self.owner_dispatcher
    }

    /// Local in-process `BasicCron` registry.
    #[cfg(any(test, feature = "testkit"))]
    pub fn basic_cron(&self) -> &Arc<BasicCronRegistry> {
        &self.basic_cron
    }

    /// Registers the job catalog (the core jobs, with the Enterprise ones when `ee_enabled` and
    /// placeholders for them otherwise) but for the jobs this server does not run, claims active schedules, deduplicates & queues `runOnStartup` jobs,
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
        if !catalog.without_executor.is_empty() {
            tracing::warn!(
                "{} jobs of the catalog have no executor here, so this server neither schedules nor runs them: {}. A run of one that is queued waits for a worker that can run it, and fails after 30 minutes if none takes it.",
                catalog.without_executor.len(),
                catalog.without_executor.join(", ")
            );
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

    /// Opens the gate the jobs wait behind. The server does so once its migrations are done and
    /// what the jobs need is set up. It does not wait for ClickHouse, which checks and paging go
    /// on without.
    pub fn open_boot_gate(&self) {
        self.is_boot_gate_open.store(true, Ordering::SeqCst);
    }

    /// Whether jobs may be taken from the queues.
    pub fn is_boot_gate_open(&self) -> bool {
        self.is_boot_gate_open.load(Ordering::SeqCst)
    }

    /// Starts the local `ServerAlerts:Standby` 1-minute `BasicCron` timer outside the queue subsystem.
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
    #[cfg(any(test, feature = "testkit"))]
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
    #[cfg(any(test, feature = "testkit"))]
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
    #[cfg(any(test, feature = "testkit"))]
    pub async fn claim_job(
        &self,
        queue: QueueName,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        let of = OfProjects::BelowShare(usize::MAX);
        self.claim_job_of(queue, lease, JobsToTake::Any, of).await
    }

    /// [`Self::claim_job`] of the jobs that `queue`'s worker takes now.
    pub(crate) async fn claim_job_of(
        &self,
        queue: QueueName,
        lease: Duration,
        takes: JobsToTake,
        of: OfProjects,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        if !self.is_boot_gate_open() {
            return Err(WorkerError::BootGateClosed);
        }
        if self.config.disable_queue_workers || !self.config.worker_queues.is_worked_here(queue) {
            return Ok(None);
        }
        let at_once = self.config.concurrency_for(queue).max(1);
        let max_per_project = match of {
            OfProjects::BelowShare(most) => {
                let share = queue.max_per_project_for(at_once);
                share.map(|share| share.min(most))
            }
            OfProjects::All => None,
        };
        let worker = &self.config.worker_id;
        match (takes, max_per_project) {
            (JobsToTake::Any, Some(cap)) => {
                self.queue_backend
                    .claim_next_capped(queue, worker, lease, cap)
                    .await
            }
            (JobsToTake::Small, Some(cap)) => {
                self.queue_backend
                    .claim_raw_next_small_capped(queue.as_str(), worker, lease, cap)
                    .await
            }
            (JobsToTake::Any, None) => self.queue_backend.claim_next(queue, worker, lease).await,
            (JobsToTake::Small, None) => self.claim_raw_job_of(queue.as_str(), lease, takes).await,
            (JobsToTake::None, _) => Ok(None),
        }
    }

    /// The next job of `raw_queue`, of those that its worker takes now.
    pub(crate) async fn claim_raw_job_of(
        &self,
        raw_queue: &str,
        lease: Duration,
        takes: JobsToTake,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        let (queue, worker) = (&self.queue_backend, &self.config.worker_id);
        match takes {
            JobsToTake::Any => queue.claim_raw_next(raw_queue, worker, lease).await,
            JobsToTake::Small => queue.claim_raw_next_small(raw_queue, worker, lease).await,
            JobsToTake::None => Ok(None),
        }
    }

    /// Claims and executes one ready job from a raw `ou_jobs.queue` partition
    /// using `parent_queue`'s retry/lease policy and `default_job_name` when
    /// the payload omits `"jobName"`.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn process_next_raw_job(
        &self,
        raw_queue: &str,
        parent_queue: QueueName,
        default_job_name: &str,
    ) -> Result<Option<JobProcessOutcome>, WorkerError> {
        let lease = parent_queue.policy().lock_duration;
        if !self.is_boot_gate_open() {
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
    #[cfg(any(test, feature = "testkit"))]
    pub async fn process_claimed_job(
        &self,
        queue: QueueName,
        claimed: ClaimedJob,
    ) -> Result<JobProcessOutcome, WorkerError> {
        self.process_claimed_job_with_fallback(queue, claimed, None)
            .await
    }

    fn resolve_claimed_job_handler(
        &self,
        queue: QueueName,
        payload: &Value,
        fallback_job_name: Option<&str>,
    ) -> (String, Option<Arc<dyn WorkerJobHandler>>) {
        let explicit_job_name = payload
            .get("jobName")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty());
        match explicit_job_name {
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
        }
    }

    async fn handle_unknown_claimed_job(
        &self,
        queue: QueueName,
        claimed: &ClaimedJob,
        job_name: String,
        is_scheduled_run: bool,
        due_at: DateTime<Utc>,
        mut counted: job_metrics::CountedJob,
    ) -> Result<JobProcessOutcome, WorkerError> {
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
                self.tell_done(queue, claimed.id).await?;
            }
            UnknownJobAction::DelayedForOtherReplica { delay } => {
                self.tell_end(queue, claimed.id, || {
                    self.queue_backend
                        .move_to_delayed(claimed.id, &self.config.worker_id, *delay)
                })
                .await?;
            }
            UnknownJobAction::FailedUnrecoverable { reason } => {
                say_job_failed(queue, &job_name, claimed.id, reason);
                note_failure("WorkerJobError", reason, "");
                let failure = job_failures::unrun_failure(
                    queue,
                    claimed,
                    reason,
                    (Duration::ZERO, Duration::ZERO),
                );
                self.tell_end(queue, claimed.id, || {
                    self.queue_backend.fail(
                        claimed.id,
                        &self.config.worker_id,
                        &failure,
                        Duration::ZERO,
                        Duration::ZERO,
                    )
                })
                .await?;
            }
        }

        Ok(JobProcessOutcome::Unknown {
            job_id: claimed.id,
            job_name,
            action,
        })
    }

    #[cfg(any(test, feature = "testkit"))]
    async fn process_claimed_job_with_fallback(
        &self,
        queue: QueueName,
        claimed: ClaimedJob,
        fallback_job_name: Option<&str>,
    ) -> Result<JobProcessOutcome, WorkerError> {
        self.process_claimed_job_with_deadline(queue, claimed, fallback_job_name, None)
            .await
    }

    /// Works on a claimed job, in a trace of its own.
    pub(crate) async fn process_claimed_job_with_deadline(
        &self,
        queue: QueueName,
        mut claimed: ClaimedJob,
        fallback_job_name: Option<&str>,
        lease_deadline: Option<execution::JobDeadline>,
    ) -> Result<JobProcessOutcome, WorkerError> {
        let queued_by = take_queueing_trace(&mut claimed.payload);
        let (job_name, handler) =
            self.resolve_claimed_job_handler(queue, &claimed.payload, fallback_job_name);
        let span = work_spans::of_job(queue, &job_name, &claimed, queued_by.as_deref());
        in_span(span, async {
            let done = self
                .work_on_claimed_job(queue, claimed, (job_name, handler), lease_deadline)
                .await;
            if let Err(error) = &done {
                note_failure("WorkerError", &error.to_string(), "");
            }
            done
        })
        .await
    }

    /// Puts a job whose turn has not come back on its queue for a while, none of its attempts
    /// used.
    async fn put_back(
        &self,
        queue: QueueName,
        job_id: i64,
        job_name: String,
        (wait, reason): (Duration, &str),
    ) -> Result<JobProcessOutcome, WorkerError> {
        tracing::debug!(
            "Queue job {}/{job_name} (job {job_id}) waits for its turn: {reason}",
            queue.as_str()
        );
        self.tell_end(queue, job_id, || {
            self.queue_backend
                .move_to_delayed(job_id, &self.config.worker_id, wait)
        })
        .await?;
        Ok(JobProcessOutcome::WaitsItsTurn {
            job_id,
            job_name,
            wait,
        })
    }

    /// Hands back a claimed one-off job whose payload kind/type is unknown to this release
    /// (`HandlerError::UnknownToThisRelease`), or fails it permanently once its 30-minute rolling
    /// upgrade hand-back window has elapsed (`UnknownQueueJob.handBack`, `#5546`).
    async fn finish_unknown_payload_job(
        &self,
        queue: QueueName,
        claimed: &ClaimedJob,
        job_name: String,
        what: &str,
        due_at: DateTime<Utc>,
        mut counted: job_metrics::CountedJob,
    ) -> Result<JobProcessOutcome, WorkerError> {
        let action = execution::hand_back_unknown_job(
            queue,
            what,
            due_at,
            Utc::now(),
            &self.config.app_version,
        );
        counted.ended(match &action {
            UnknownJobAction::DelayedForOtherReplica { .. } => worker_metrics::Outcome::Delayed,
            UnknownJobAction::FailedUnrecoverable { .. } => worker_metrics::Outcome::Failure,
            UnknownJobAction::SkippedClaimedByOtherRelease { .. }
            | UnknownJobAction::RetiredOrphanSchedule { .. }
            | UnknownJobAction::SkippedRegistryUnavailable => worker_metrics::Outcome::Success,
        });
        match &action {
            UnknownJobAction::DelayedForOtherReplica { delay } => {
                self.tell_end(queue, claimed.id, || {
                    self.queue_backend
                        .move_to_delayed(claimed.id, &self.config.worker_id, *delay)
                })
                .await?;
            }
            UnknownJobAction::FailedUnrecoverable { reason } => {
                say_job_failed(queue, &job_name, claimed.id, reason);
                note_failure("WorkerJobError", reason, "");
                let failure = job_failures::unrun_failure(
                    queue,
                    claimed,
                    reason,
                    (Duration::ZERO, Duration::ZERO),
                );
                self.tell_end(queue, claimed.id, || {
                    self.queue_backend.fail(
                        claimed.id,
                        &self.config.worker_id,
                        &failure,
                        Duration::ZERO,
                        Duration::ZERO,
                    )
                })
                .await?;
            }
            UnknownJobAction::SkippedClaimedByOtherRelease { .. }
            | UnknownJobAction::RetiredOrphanSchedule { .. }
            | UnknownJobAction::SkippedRegistryUnavailable => {
                self.tell_done(queue, claimed.id).await?;
            }
        }
        Ok(JobProcessOutcome::Unknown {
            job_id: claimed.id,
            job_name,
            action,
        })
    }

    async fn work_on_claimed_job(
        &self,
        queue: QueueName,
        mut claimed: ClaimedJob,
        (job_name, resolved_handler): (String, Option<Arc<dyn WorkerJobHandler>>),
        lease_deadline: Option<execution::JobDeadline>,
    ) -> Result<JobProcessOutcome, WorkerError> {
        let policy = queue.policy();
        let (base_backoff, max_backoff) = retry_backoff_of(&policy, &claimed.payload);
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
            .or(claimed.created_at)
            .unwrap_or_else(Utc::now);
        let mut counted = job_metrics::CountedJob::start(queue, &job_name, &claimed);

        // 1. Unknown job name -> apply rolling-upgrade UnknownWorkerJob policy,
        // but a run a server of another release schedules (or may) goes back
        // to the queue for it, as a job queued once does, where Node skips it.
        let Some(handler) = resolved_handler else {
            return self
                .handle_unknown_claimed_job(
                    queue,
                    &claimed,
                    job_name,
                    is_scheduled_run,
                    due_at,
                    counted,
                )
                .await;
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
            // A run of the schedule leaves out what another run is doing, and the next one does
            // it. A run that was asked for, for one record or at once, has no next one.
            let is_asked_for = !is_scheduled_run && !self.dictionary.is_dispatched(&job_name);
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
                    waits_for_its_turn: is_asked_for
                        .then(|| execution::turn_wait(claimed.created_at, Utc::now())),
                },
                handler,
                Arc::clone(&self.lease_store),
                Some(Arc::clone(&self.run_recorder)),
            )
            .await;
            if let (true, Err(HandlerError::NotItsTurn { wait, reason })) = (
                is_asked_for,
                exec_res.as_ref().map_err(|failure| &failure.error),
            ) {
                counted.ended(worker_metrics::Outcome::Delayed);
                return self
                    .put_back(queue, claimed.id, job_name, (*wait, reason))
                    .await;
            }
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
                    self.tell_done(queue, claimed.id).await?;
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
                        .tell_end(queue, claimed.id, || {
                            self.queue_backend.fail(
                                claimed.id,
                                &self.config.worker_id,
                                &kept,
                                base_backoff,
                                max_backoff,
                            )
                        })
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

        // 3. One-off job -> run with a cooperative deadline, which ends as its time is up and with
        //    its lease (a lost lease cancels in-flight work immediately), and the retry/nack
        //    policy.
        let lease = lease_deadline.unwrap_or_else(execution::JobDeadline::none);
        let timeout_ms = i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX);
        let ends_at = Utc::now() + ChronoDuration::milliseconds(timeout_ms);
        let deadline = execution::JobDeadline::child(&lease, Some(ends_at));
        let report = execution::CronRunReport::new();
        let ctx = WorkerJobContext {
            job_name: job_name.clone(),
            queue,
            payload,
            deadline: deadline.clone(),
            shutdown: self.shutdown.clone(),
            report: report.clone(),
            attempt: claimed.attempts,
            max_attempts: claimed.max_attempts,
        };
        let time_is_up = async {
            tokio::time::sleep(timeout).await;
            deadline.end(execution::DeadlineReason::Timeout(format!(
                "{job_name} ran out of its time limit and stopped."
            )));
            std::future::pending::<Infallible>().await
        };
        let hard_cutoff = timeout.saturating_add(self.config.cron_lock.grace_duration);
        let mut lost_lease = false;
        let res = tokio::select! {
            biased;
            () = lease.cancelled() => {
                lost_lease = true;
                Err(HandlerError::Failed(
                    lease
                        .reason()
                        .map_or_else(|| format!("{job_name} lost job lease"), |r| r.to_string()),
                ))
            }
            never = time_is_up => match never {},
            outcome = job_time::within(hard_cutoff, run_handler(handler.as_ref(), ctx)) => {
                match outcome {
                    Some(Ok(())) => match report.into_failure() {
                        Some(rep_err) => Err(HandlerError::Failed(rep_err.message)),
                        None => Ok(()),
                    },
                    Some(Err(err)) => Err(err),
                    None => Err(HandlerError::Timeout(format!("{job_name} timed out"))),
                }
            }
        };
        if !lost_lease {
            if let Err(HandlerError::UnknownToThisRelease { what }) = &res {
                return self
                    .finish_unknown_payload_job(queue, &claimed, job_name, what, due_at, counted)
                    .await;
            }
        }

        match &res {
            // Its queue runs it again: that is no failure.
            Err(HandlerError::NotItsTurn { .. } | HandlerError::UnknownToThisRelease { .. }) => {
                counted.ended(worker_metrics::Outcome::Delayed);
            }
            _ => counted.ended_with(res.as_ref().err()),
        }

        if lost_lease {
            // Another worker already reclaimed the lease; do not ack or fail the row we no longer own.
            tracing::warn!(
                queue = queue.as_str(),
                job_id = claimed.id,
                job_name = %job_name,
                "Non-cron job cancelled after losing lease; skipping ack/nack"
            );
            return Ok(JobProcessOutcome::OneOff {
                job_id: claimed.id,
                job_name,
                succeeded: false,
                nack: None,
            });
        }

        match res {
            Ok(()) => {
                self.tell_done(queue, claimed.id).await?;
                Ok(JobProcessOutcome::OneOff {
                    job_id: claimed.id,
                    job_name,
                    succeeded: true,
                    nack: None,
                })
            }
            Err(HandlerError::NotItsTurn { wait, reason }) => {
                self.put_back(queue, claimed.id, job_name, (wait, &reason))
                    .await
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
                    .tell_end(queue, claimed.id, || {
                        self.queue_backend.fail(
                            claimed.id,
                            &self.config.worker_id,
                            &kept,
                            base_backoff,
                            max_backoff,
                        )
                    })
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

    /// Tells the queue that job `job_id` is done ([`Self::tell_end`]).
    async fn tell_done(&self, queue: QueueName, job_id: i64) -> Result<bool, WorkerError> {
        self.tell_end(queue, job_id, || {
            self.queue_backend.ack(job_id, &self.config.worker_id)
        })
        .await
    }

    /// Tells the queue how job `job_id` ended, and tells it again while its database does not
    /// hear it: a job whose end is not recorded runs again once its lease lapses, and does a
    /// second time what it did (#17633). The driver renews its lease meanwhile.
    async fn tell_end<T, F>(
        &self,
        queue: QueueName,
        job_id: i64,
        tell: impl Fn() -> F + Send,
    ) -> Result<T, WorkerError>
    where
        F: Future<Output = Result<T, WorkerError>> + Send,
    {
        let give_up_at = Instant::now() + TOLD_FOR;
        let mut tries = 0;
        loop {
            let error = match answered_within(QUICK_ANSWER_LIMIT, tell()).await {
                Err(error @ WorkerError::Unanswered(_)) => error,
                heard => return heard,
            };
            if Instant::now() >= give_up_at {
                return Err(error);
            }
            tracing::warn!(
                "Queue {}: how job {job_id} ended is not recorded yet, and is told again: {error}",
                queue.as_str()
            );
            tries += 1;
            tokio::time::sleep(retry_backoff_for_attempt(
                TOLD_AGAIN_AFTER,
                TOLD_AGAIN_AFTER_AT_MOST,
                tries,
            ))
            .await;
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
    #[cfg(any(test, feature = "testkit"))]
    pub fn metrics_router(self: &Arc<Self>) -> Router {
        build_metrics_router(Arc::clone(self) as Arc<dyn QueueBacklogProvider>)
    }

    /// Creates an [`InMemoryDomainExecutor`] wrapped in a [`DomainExecutorRegistry`] for convenience.
    /// Every job runs it: for tests. A server registers its executors on
    /// [`DomainExecutorRegistry::ported_only`].
    #[cfg(any(test, feature = "testkit"))]
    pub fn default_in_memory_executors() -> (Arc<InMemoryDomainExecutor>, DomainExecutorRegistry) {
        let exec = Arc::new(InMemoryDomainExecutor::new());
        let reg = DomainExecutorRegistry::new(Arc::clone(&exec) as Arc<dyn DomainJobExecutor>);
        (exec, reg)
    }
}

/// The backoff between a failed job's tries: its queue's, or where the queue
/// retries nothing, Node's `addJob` default for a job queued with tries of its
/// own (exponential from 5 seconds, with no ceiling).
pub(crate) fn retry_backoff(policy: &QueuePolicy) -> (Duration, Duration) {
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
pub(crate) fn retry_backoff_of(policy: &QueuePolicy, payload: &Value) -> (Duration, Duration) {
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
pub(crate) fn say_job_failed(queue: QueueName, job_name: &str, job_id: i64, error: &str) {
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

pub(crate) async fn handle_queue_size(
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

#[cfg(test)]
mod unit_tests {
    use super::*;
    use crate::execution::JobDeadline;
    use axum::body::Body;
    use axum::http::Request;
    use ou_cache::LocalCacheBackend;
    use tower::ServiceExt;

    #[derive(Debug)]
    struct FailingBacklogProvider;

    #[async_trait]
    impl QueueBacklogProvider for FailingBacklogProvider {
        async fn backlog_size(&self) -> Result<u64, WorkerError> {
            Err(WorkerError::Queue("db unavailable".into()))
        }
    }

    #[tokio::test]
    async fn worker_config_debug_boot_gate_raw_jobs_and_metrics_error_router(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. WorkerConfig Debug redacts non-empty queue_dashboard_secret and prints empty when unset.
        let env_empty = EnvSource::new();
        let cfg_empty = WorkerConfig::from_env(&env_empty);
        assert!(format!("{cfg_empty:?}").contains("queue_dashboard_secret: \"\""));
        let mut env_sec = EnvSource::new();
        env_sec.set("QUEUE_DASHBOARD_SECRET", "super-secret-xyz");
        let cfg_sec = WorkerConfig::from_env(&env_sec);
        let dbg_sec = format!("{cfg_sec:?}");
        assert!(dbg_sec.contains("[REDACTED]"));
        assert!(!dbg_sec.contains("super-secret-xyz"));

        // 2. The gate the jobs wait behind.
        let rt_fatal = WorkerRuntime::in_memory(cfg_empty.clone());
        // Before gate opens, claim_job & process_next_raw_job refuse with BootGateClosed.
        assert!(matches!(
            rt_fatal
                .claim_job(QueueName::Worker, Duration::from_secs(10))
                .await,
            Err(WorkerError::BootGateClosed)
        ));
        assert!(matches!(
            rt_fatal
                .process_next_raw_job("raw-q", QueueName::Worker, "fallback")
                .await,
            Err(WorkerError::BootGateClosed)
        ));
        rt_fatal.open_boot_gate();
        assert!(rt_fatal
            .process_next_raw_job("raw-q", QueueName::Worker, "fallback")
            .await?
            .is_none());

        let mut cfg_nf = cfg_empty.clone();
        cfg_nf.disable_queue_workers = true;
        let rt_dis = WorkerRuntime::in_memory(cfg_nf);
        rt_dis.open_boot_gate();
        // With disable_queue_workers = true, claim_job & process_next_raw_job return Ok(None).
        assert!(rt_dis
            .claim_job(QueueName::Worker, Duration::from_secs(10))
            .await?
            .is_none());
        assert!(rt_dis
            .process_next_raw_job("raw-q", QueueName::Worker, "fallback")
            .await?
            .is_none());

        // 3. start_server_alerts_standby registers BasicCron.
        let check_store = Arc::new(crate::cron::CacheServerAlertsCheckStore::new(Arc::new(
            LocalCacheBackend::new(16),
        )));
        rt_fatal.start_server_alerts_standby(check_store, Utc::now(), || async { Ok(()) })?;

        // 4. resolve_claimed_job_handler fallback branches (explicit/missing + schedule-claimed vs non-schedule-claimed).
        let (n1, h1) =
            rt_fatal.resolve_claimed_job_handler(QueueName::Worker, &json!({}), Some("fb-job"));
        assert_eq!(n1, "fb-job");
        assert!(h1.is_none());
        let (n2, h2) = rt_fatal.resolve_claimed_job_handler(QueueName::Telemetry, &json!({}), None);
        assert_eq!(n2, "unknown");
        assert!(h2.is_none());
        let (n3, h3) = rt_fatal.resolve_claimed_job_handler(QueueName::Worker, &json!({}), None);
        assert_eq!(n3, "unknown");
        assert!(h3.is_none());
        let (n4, h4) = rt_fatal.resolve_claimed_job_handler(
            QueueName::Worker,
            &json!({"jobName": "Missing"}),
            Some("fb-job"),
        );
        assert_eq!(n4, "Missing");
        assert!(h4.is_none());

        // 5. build_metrics_router returns 500 JSON when QueueBacklogProvider fails!
        let app = build_metrics_router(Arc::new(FailingBacklogProvider));
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/metrics/queue-size")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let _ = JobDeadline::none();
        Ok(())
    }
}
