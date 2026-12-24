//! Shedding, inflight gate, deduplication ledger, JobEnqueuer, and ClickHouse IngestBuffer.

use super::*;
use crate::aws_firehose_metrics::StreamedSeriesMemory;
use crate::dsym::{DsymStore, DsymStoreBackend, DsymUploadWorker, PgDsymStore};
use crate::secondary_stores::{
    DedupClaimOutcome, DedupNamespace, DedupStore, PgSecondaryFeedStore, SecondaryFeedStore,
    ValkeyDedupStore,
};
use crate::telemetry_writer::{
    WriterSheds, DEFAULT_WRITER_CONCURRENT_INSERTS, DEFAULT_WRITER_MAX_INFLIGHT_BYTES,
    DEFAULT_WRITER_MAX_INFLIGHT_REQUESTS,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_ch::{ClickHouseError, IngestBuffer, WalRecord};
use ou_jobs::{list_job, EnqueueJob, JobError, ListItems, PgJobQueue};
use ou_monitor::snmp_trap_queue::SNMP_TRAP_LISTS_QUEUE;
use ou_telemetry::auth::{BudgetSignal, IngestionBudgetGate, QueueShedder};
use ou_telemetry::cloud_stream_readings::{CloudStreamReadingsStore, ValkeyStreamReadingsStore};
use ou_telemetry::ingest_refusals::{
    count_key_refusal, queue_refusal_surface, TelemetryIngestRefusalReason,
};
use ou_telemetry::key_refusals::RefusedKey;
use ou_telemetry::otlp_http::OtlpIngestService;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::Semaphore;

// ============================================================================
// 2. Shedding, Inflight Gate & Deduplication Ledger
// ============================================================================

/// Telemetry signal category for load shedding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IngestSignal {
    /// Logs signal.
    Logs,
    /// Metrics signal.
    Metrics,
    /// Traces signal.
    Traces,
    /// Profiles signal.
    Profiles,
    /// Security events signal.
    SecurityEvents,
}

impl IngestSignal {
    /// What Node's refusals call the signal (`getTelemetryIngestionBudgetSignalWords`).
    pub fn words(self) -> &'static str {
        match self {
            Self::Logs => "logs",
            Self::Metrics => "metrics",
            Self::Traces => "traces",
            Self::Profiles => "profiles",
            Self::SecurityEvents => "security events",
        }
    }

    /// Converts to `ou_telemetry`'s [`BudgetSignal`] for live [`QueueShedder`] checks.
    pub fn to_budget_signal(self) -> BudgetSignal {
        match self {
            Self::Logs => BudgetSignal::Logs,
            Self::Metrics => BudgetSignal::Metrics,
            Self::Traces => BudgetSignal::Traces,
            Self::Profiles => BudgetSignal::Profiles,
            Self::SecurityEvents => BudgetSignal::SecurityEvents,
        }
    }
}

/// A request the telemetry queue refuses while it is shedding a signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShedRefusal {
    /// The signal shed.
    pub signal: IngestSignal,
    /// How long the sender is told to wait.
    pub retry_after_seconds: u64,
    /// What the sender is told.
    pub message: String,
    /// Why, in Node's words: `queue-full` or `queue-backlogged`.
    pub reason: TelemetryIngestRefusalReason,
}

impl ShedRefusal {
    /// Counts the refusal of `key`, the key that sent it, under the surface of the signal it
    /// refused (`QUEUE_REFUSAL_SURFACE_FOR_SIGNAL`), whatever endpoint carried it.
    pub fn count(&self, key: RefusedKey<'_>) {
        count_key_refusal(
            Some(key),
            queue_refusal_surface(self.signal.to_budget_signal()),
            self.reason,
        );
    }
}

/// Controls per-signal load shedding and telemetry-writer inflight admission.
pub struct SheddingController {
    shed_signals: RwLock<HashMap<IngestSignal, u64>>,
    queue_shedder: RwLock<Option<Arc<dyn QueueShedder>>>,
    ingestion_disabled: AtomicBool,
    writer_max_inflight_requests: AtomicUsize,
    writer_max_inflight_bytes: AtomicU64,
    writer_inflight_requests: AtomicUsize,
    writer_inflight_bytes: AtomicU64,
    writer_forwarding_enabled: AtomicBool,
}

impl std::fmt::Debug for SheddingController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SheddingController")
            .field("shed_signals", &self.shed_signals)
            .field("has_queue_shedder", &self.queue_shedder.read().is_some())
            .field("ingestion_disabled", &self.ingestion_disabled)
            .field(
                "writer_max_inflight_requests",
                &self.writer_max_inflight_requests,
            )
            .field("writer_max_inflight_bytes", &self.writer_max_inflight_bytes)
            .field("writer_inflight_requests", &self.writer_inflight_requests)
            .field("writer_inflight_bytes", &self.writer_inflight_bytes)
            .field("writer_forwarding_enabled", &self.writer_forwarding_enabled)
            .finish()
    }
}

impl Default for SheddingController {
    fn default() -> Self {
        Self::new()
    }
}

impl SheddingController {
    /// Creates a `SheddingController` with generous defaults (no shedding active).
    pub fn new() -> Self {
        Self {
            shed_signals: RwLock::new(HashMap::new()),
            queue_shedder: RwLock::new(None),
            ingestion_disabled: AtomicBool::new(false),
            writer_max_inflight_requests: AtomicUsize::new(DEFAULT_WRITER_MAX_INFLIGHT_REQUESTS),
            writer_max_inflight_bytes: AtomicU64::new(DEFAULT_WRITER_MAX_INFLIGHT_BYTES),
            writer_inflight_requests: AtomicUsize::new(0),
            writer_inflight_bytes: AtomicU64::new(0),
            writer_forwarding_enabled: AtomicBool::new(false),
        }
    }

    /// Attaches a live [`QueueShedder`] (such as `ValkeyQueueShedder`) to drive
    /// per-project and Valkey-memory load shedding across all compatible & secondary routes.
    pub fn set_queue_shedder(&self, shedder: Option<Arc<dyn QueueShedder>>) {
        *self.queue_shedder.write() = shedder;
    }

    /// Builder variant of [`Self::set_queue_shedder`].
    pub fn with_queue_shedder(self, shedder: Arc<dyn QueueShedder>) -> Self {
        self.set_queue_shedder(Some(shedder));
        self
    }

    /// Sets global `DISABLE_TELEMETRY_INGESTION` flag.
    pub fn set_ingestion_disabled(&self, disabled: bool) {
        self.ingestion_disabled.store(disabled, Ordering::SeqCst);
    }

    /// Returns whether telemetry ingestion is globally disabled.
    pub fn is_ingestion_disabled(&self) -> bool {
        self.ingestion_disabled.load(Ordering::SeqCst)
    }

    /// Enables or clears load shedding for `signal` with a `Retry-After` duration.
    pub fn set_shed(&self, signal: IngestSignal, retry_after_secs: Option<u64>) {
        let mut guard = self.shed_signals.write();
        match retry_after_secs {
            Some(secs) => {
                guard.insert(signal, secs.max(1));
            }
            None => {
                guard.remove(&signal);
            }
        }
    }

    /// Returns `Some(retry_after_secs)` if `signal` is currently shedding load via manual override.
    pub fn shed_retry_after(&self, signal: IngestSignal) -> Option<u64> {
        self.shed_signals.read().get(&signal).copied()
    }

    /// Checks both manual per-signal shedding and the live [`QueueShedder`] for
    /// `(project_id, signal)`, returning `Some((retry_after_seconds, message))` when shed.
    pub fn check_shed_for(&self, project_id: &str, signal: IngestSignal) -> Option<(u64, String)> {
        self.check_shed_refusal(project_id, signal)
            .map(|shed| (shed.retry_after_seconds, shed.message))
    }

    /// [`Self::check_shed_for`], with the reason the queue refuses for: the manual override
    /// says the queue is nearly full, the live shedder which of its limits refused.
    pub fn check_shed_refusal(
        &self,
        project_id: &str,
        signal: IngestSignal,
    ) -> Option<ShedRefusal> {
        if let Some(retry) = self.shed_retry_after(signal) {
            let secs = retry.max(1);
            return Some(ShedRefusal {
                signal,
                retry_after_seconds: secs,
                message: shed_message(signal, secs),
                reason: TelemetryIngestRefusalReason::QueueFull,
            });
        }
        let shedder = self.queue_shedder.read().clone()?;
        let refusal = shedder.check_shed(project_id, signal.to_budget_signal())?;
        Some(ShedRefusal {
            signal,
            retry_after_seconds: refusal.retry_after_seconds.unwrap_or(30).max(1),
            reason: TelemetryIngestRefusalReason::of_budget(&refusal),
            message: refusal.message,
        })
    }

    /// Configures telemetry-writer inflight caps.
    pub fn set_writer_limits(&self, max_requests: usize, max_bytes: u64) {
        self.writer_max_inflight_requests
            .store(max_requests, Ordering::SeqCst);
        self.writer_max_inflight_bytes
            .store(max_bytes, Ordering::SeqCst);
    }

    /// Configures whether this pod forwards inserts (refusing `/telemetry-writer/insert`).
    pub fn set_writer_forwarding_enabled(&self, enabled: bool) {
        self.writer_forwarding_enabled
            .store(enabled, Ordering::SeqCst);
    }

    /// Returns true if writer forwarding is enabled on this pod.
    pub fn is_writer_forwarding_enabled(&self) -> bool {
        self.writer_forwarding_enabled.load(Ordering::SeqCst)
    }

    /// The posts the telemetry writer holds now (`InflightGate.inflight`).
    pub fn writer_inflight_requests(&self) -> usize {
        self.writer_inflight_requests.load(Ordering::SeqCst)
    }

    /// The bytes it holds now, as estimated when each was let in (`inflightBytes`).
    pub fn writer_inflight_bytes(&self) -> u64 {
        self.writer_inflight_bytes.load(Ordering::SeqCst)
    }

    /// Attempts to acquire a telemetry-writer inflight slot for `estimated_bytes`
    /// (`InflightGate.tryAcquire`): a post larger than the byte cap is let in when it is
    /// the only one, as it would never be otherwise.
    pub fn try_acquire_writer(&self, estimated_bytes: u64) -> Option<WriterAdmissionGuard<'_>> {
        let max_req = self.writer_max_inflight_requests.load(Ordering::SeqCst);
        let max_bytes = self.writer_max_inflight_bytes.load(Ordering::SeqCst);
        let cur_req = self.writer_inflight_requests.fetch_add(1, Ordering::SeqCst);
        let cur_bytes = self
            .writer_inflight_bytes
            .fetch_add(estimated_bytes, Ordering::SeqCst);
        let is_past_bytes = cur_bytes > 0 && cur_bytes.saturating_add(estimated_bytes) > max_bytes;
        if cur_req >= max_req || is_past_bytes {
            self.writer_inflight_requests.fetch_sub(1, Ordering::SeqCst);
            self.writer_inflight_bytes
                .fetch_sub(estimated_bytes, Ordering::SeqCst);
            return None;
        }
        Some(WriterAdmissionGuard {
            controller: self,
            estimated_bytes,
        })
    }
}

/// RAII release guard for an acquired telemetry-writer inflight slot.
#[derive(Debug)]
pub struct WriterAdmissionGuard<'a> {
    controller: &'a SheddingController,
    estimated_bytes: u64,
}

impl Drop for WriterAdmissionGuard<'_> {
    fn drop(&mut self) {
        self.controller
            .writer_inflight_requests
            .fetch_sub(1, Ordering::SeqCst);
        self.controller
            .writer_inflight_bytes
            .fetch_sub(self.estimated_bytes, Ordering::SeqCst);
    }
}

/// Bounded in-memory deduplication ledger with TTL expiry.
#[derive(Debug)]
pub struct DeduplicationLedger {
    entries: Mutex<HashMap<String, Instant>>,
    ttl: Duration,
    max_entries: usize,
}

impl DeduplicationLedger {
    /// Creates a deduplication ledger with given TTL and entry ceiling.
    pub fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            ttl,
            max_entries: max_entries.max(16),
        }
    }

    /// Atomically claims `key`. Returns `true` if newly claimed, `false` if duplicate.
    pub fn claim(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut guard = self.entries.lock();
        if guard.len() >= self.max_entries {
            guard.retain(|_, exp| *exp > now);
            if guard.len() >= self.max_entries {
                guard.clear();
            }
        }
        if let Some(exp) = guard.get(key) {
            if *exp > now {
                return false;
            }
        }
        guard.insert(key.to_string(), now + self.ttl);
        true
    }

    /// Releases a claimed key (e.g. if downstream enqueue failed).
    pub fn release(&self, key: &str) {
        self.entries.lock().remove(key);
    }
}

// ============================================================================
// 3. Pluggable JobEnqueuer Trait (ou-jobs Postgres adapter + In-Memory Store)
// ============================================================================

/// Error returned when enqueuing an ingest job fails.
#[derive(Debug, Error)]
pub enum JobEnqueueError {
    /// Queue backend unavailable.
    #[error("job queue unavailable: {0}")]
    Unavailable(String),
}

impl From<JobError> for JobEnqueueError {
    fn from(err: JobError) -> Self {
        Self::Unavailable(err.to_string())
    }
}

/// Every `ou-jobs` queue the ingest routes put jobs on: the work Node queues
/// on its MonitorIngest queue, whose backlog the ingest's
/// `/metrics/queue-size` answers. The Worker, Workflow and other queues are
/// another tier's, counted by its own endpoint, as Node counts them.
pub const INGEST_JOB_QUEUES: [&str; 23] = [
    "MonitorIngest",
    "probe-offline-report",
    SNMP_TRAP_LISTS_QUEUE,
    "probe-monitor-test",
    "probe-network-device-poll",
    "probe-network-device-poll-batch",
    "probe-network-device-diagnostic",
    "probe-discovery-scan",
    "probe-packet-capture-capability",
    "probe-packet-capture",
    "probe-openstack-checks",
    "probe-data-security",
    "probe-data-observability",
    "probe-host-collection",
    "probe-host-test",
    "probe-vmware-collection",
    "probe-vmware-test",
    "probe-xcp-ng-collection",
    "probe-xcp-ng-test",
    "probe-storage-array-collection",
    "probe-storage-array-test",
    "probe-openstack-collection",
    "probe-openstack-test",
];

/// Pluggable job enqueuer for probe, server-monitor, incoming-request, and async ingest jobs.
#[async_trait]
pub trait JobEnqueuer: Send + Sync + std::fmt::Debug {
    /// Enqueues a durable background job, returning `Ok(Some(id))` on insert
    /// or `Ok(None)` if deduplicated by `idempotency_key`.
    async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, JobEnqueueError>;
    /// Enqueues the jobs of one request together: all of them or, when the queue cannot be
    /// reached, none, so that a request that is sent again repeats no job.
    async fn enqueue_many(&self, jobs: &[EnqueueJob]) -> Result<(), JobEnqueueError>;
    /// Puts items at the end of their lists of `queue`, where each list is worked in the order
    /// its items came ([`PgJobQueue::push_to_lists`]): which lists lost their oldest items,
    /// because they hold `most`, and how many.
    async fn push_to_lists(
        &self,
        queue: &str,
        lists: &[ListItems],
        most: u32,
    ) -> Result<Vec<(String, u64)>, JobEnqueueError>;
    /// The jobs on [`INGEST_JOB_QUEUES`] still waiting for a worker, as
    /// Node's `Queue.getQueueBacklogSize` counts them for the autoscaler:
    /// waiting and delayed (a retry waiting out its backoff), never one a
    /// worker holds, which is capacity being served rather than demand.
    async fn backlog_size(&self) -> Result<u64, JobEnqueueError>;
}

/// Direct `ou-jobs` PostgreSQL adapter implementing `JobEnqueuer`.
#[derive(Debug, Clone)]
pub struct PgJobEnqueuer {
    pool: PgPool,
    queue: PgJobQueue,
}

impl PgJobEnqueuer {
    /// Enqueues on, and counts the backlog of, the `ou_jobs` table `pool` holds.
    pub fn new(pool: PgPool) -> Self {
        Self {
            queue: PgJobQueue::new(pool.clone()),
            pool,
        }
    }
}

#[async_trait]
impl JobEnqueuer for PgJobEnqueuer {
    async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, JobEnqueueError> {
        self.queue.enqueue(job).await.map_err(not_queued)
    }

    async fn enqueue_many(&self, jobs: &[EnqueueJob]) -> Result<(), JobEnqueueError> {
        self.queue.enqueue_many(jobs).await.map_err(not_queued)?;
        Ok(())
    }

    async fn push_to_lists(
        &self,
        queue: &str,
        lists: &[ListItems],
        most: u32,
    ) -> Result<Vec<(String, u64)>, JobEnqueueError> {
        let pushed = self.queue.push_to_lists(queue, lists, most).await;
        pushed.map_err(not_queued)
    }

    async fn backlog_size(&self) -> Result<u64, JobEnqueueError> {
        // `queued` is waiting or delayed; `running` is a worker's. `ou_jobs`
        // keeps no scheduler placeholders, which Node takes off its count.
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "ou_jobs"
               WHERE "status" = 'queued' AND "queue" = ANY($1)"#,
        )
        .bind(&INGEST_JOB_QUEUES[..])
        .fetch_one(&self.pool)
        .await
        .map_err(JobError::from)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }
}

/// Logs why a job could not be queued: who sent it is told only to send it again.
fn not_queued(error: JobError) -> JobEnqueueError {
    tracing::error!(%error, "What was sent to OneUptime could not be queued: its sender is told to send it again.");
    error.into()
}

/// Thread-safe in-memory `JobEnqueuer` for unit/integration tests and single-node fallback.
#[derive(Debug, Default)]
pub struct MemoryJobEnqueuer {
    jobs: Mutex<Vec<EnqueueJob>>,
    lists: Mutex<Vec<(String, ListItems)>>,
    active_idem_keys: Mutex<HashSet<(String, String)>>,
    next_id: AtomicU64,
    fail_enqueue: AtomicBool,
}

impl MemoryJobEnqueuer {
    /// Creates an empty in-memory job queue.
    pub fn new() -> Self {
        Self {
            jobs: Mutex::new(Vec::new()),
            lists: Mutex::new(Vec::new()),
            active_idem_keys: Mutex::new(HashSet::new()),
            next_id: AtomicU64::new(1),
            fail_enqueue: AtomicBool::new(false),
        }
    }

    /// Forces subsequent `enqueue` calls to return `JobEnqueueError::Unavailable`.
    pub fn set_fail_enqueue(&self, fail: bool) {
        self.fail_enqueue.store(fail, Ordering::SeqCst);
    }

    /// Returns a snapshot of all enqueued jobs in FIFO order.
    pub fn snapshot(&self) -> Vec<EnqueueJob> {
        self.jobs.lock().clone()
    }

    /// The lists of `queue`, in the order they were begun.
    pub fn lists_of(&self, queue: &str) -> Vec<ListItems> {
        let lists = self.lists.lock();
        let of_queue = lists.iter().filter(|(of, _)| of == queue);
        of_queue.map(|(_, list)| list.clone()).collect()
    }

    /// Clears stored jobs, lists and active idempotency keys.
    pub fn clear(&self) {
        self.jobs.lock().clear();
        self.lists.lock().clear();
        self.active_idem_keys.lock().clear();
    }
}

#[async_trait]
impl JobEnqueuer for MemoryJobEnqueuer {
    async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, JobEnqueueError> {
        if self.fail_enqueue.load(Ordering::SeqCst) {
            return Err(JobEnqueueError::Unavailable(
                "simulated queue outage".to_string(),
            ));
        }
        if let Some(ref idem) = job.idempotency_key {
            let mut keys = self.active_idem_keys.lock();
            if !keys.insert((job.queue.clone(), idem.clone())) {
                return Ok(None);
            }
        }
        if let Some(ref wkey) = job.waiting_dedup_key {
            let mut jobs = self.jobs.lock();
            if let Some(existing) = jobs.iter_mut().find(|j| {
                j.queue == job.queue && j.waiting_dedup_key.as_deref() == Some(wkey.as_str())
            }) {
                existing.payload = job.payload.clone();
                existing.priority = existing.priority.max(job.priority);
                existing.delay = existing.delay.min(job.delay);
                return Ok(Some(0));
            }
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) as i64;
        self.jobs.lock().push(job.clone());
        Ok(Some(id))
    }

    async fn enqueue_many(&self, jobs: &[EnqueueJob]) -> Result<(), JobEnqueueError> {
        for job in jobs {
            self.enqueue(job).await?;
        }
        Ok(())
    }

    async fn push_to_lists(
        &self,
        queue: &str,
        lists: &[ListItems],
        most: u32,
    ) -> Result<Vec<(String, u64)>, JobEnqueueError> {
        let mut lost = Vec::new();
        for pushed in lists {
            self.enqueue(&list_job(queue, &pushed.list, Duration::ZERO))
                .await?;
            let mut held = self.lists.lock();
            let is_it = |(of, list): &(String, ListItems)| of == queue && list.list == pushed.list;
            let at = held.iter().position(is_it).unwrap_or_else(|| {
                let list = ListItems {
                    list: pushed.list.clone(),
                    items: Vec::new(),
                };
                held.push((queue.to_string(), list));
                held.len() - 1
            });
            let items = &mut held[at].1.items;
            items.extend(pushed.items.iter().cloned());
            let too_many = items.len().saturating_sub(most as usize);
            if too_many > 0 {
                items.drain(..too_many);
                lost.push((pushed.list.clone(), too_many as u64));
            }
        }
        Ok(lost)
    }

    /// Every job held waits, as none is ever claimed: those on the ingest
    /// queues are the backlog, as `PgJobEnqueuer` counts it.
    async fn backlog_size(&self) -> Result<u64, JobEnqueueError> {
        let jobs = self.jobs.lock();
        let waiting = jobs
            .iter()
            .filter(|job| INGEST_JOB_QUEUES.contains(&job.queue.as_str()));
        Ok(waiting.count() as u64)
    }
}

// ============================================================================
// 4. In-Memory ClickHouse IngestBuffer (for tests & lightweight setups)
// ============================================================================

/// Thread-safe in-memory implementation of `ou_db_ch::IngestBuffer`.
#[derive(Debug, Default)]
pub struct MemoryIngestBuffer {
    records: Mutex<Vec<WalRecord>>,
    total_bytes: AtomicU64,
    backpressure_status: Mutex<Option<u16>>,
}

impl MemoryIngestBuffer {
    /// Creates an empty `MemoryIngestBuffer`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Forces `append` to return `ClickHouseError::Backpressure` with `status`.
    pub fn set_backpressure(&self, status: Option<u16>) {
        *self.backpressure_status.lock() = status;
    }

    /// Returns all records appended to `table`, parsed as JSON rows.
    pub fn rows_for_table(&self, table: &str) -> Vec<serde_json::Value> {
        let guard = self.records.lock();
        let mut out = Vec::new();
        for rec in guard.iter().filter(|r| r.table == table) {
            if let Ok(text) = std::str::from_utf8(&rec.payload) {
                for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(line) {
                        out.push(val);
                    }
                }
            }
        }
        out
    }

    /// Clears all buffered records.
    pub fn clear(&self) {
        self.records.lock().clear();
        self.total_bytes.store(0, Ordering::SeqCst);
    }
}

#[async_trait]
impl IngestBuffer for MemoryIngestBuffer {
    async fn append(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        if let Some(status_code) = *self.backpressure_status.lock() {
            return Err(ClickHouseError::Backpressure {
                status_code,
                used_bytes: self.total_bytes.load(Ordering::SeqCst),
                incoming_bytes: record.payload.len() as u64,
                max_bytes: 0,
            });
        }
        let len = record.payload.len() as u64;
        self.records.lock().push(record.clone());
        self.total_bytes.fetch_add(len, Ordering::SeqCst);
        Ok(())
    }

    async fn read_pending(&self) -> Result<Vec<WalRecord>, ClickHouseError> {
        Ok(self.records.lock().clone())
    }

    fn buffered_bytes(&self) -> u64 {
        self.total_bytes.load(Ordering::SeqCst)
    }
}

/// Shared runtime state injected across `ou-ingest` telemetry routers.
#[derive(Clone)]
pub struct TelemetryState {
    /// Telemetry key & cloud stream store.
    pub key_store: Arc<dyn TelemetryKeyStore>,
    /// ClickHouse ingest buffer (`LocalDiskWal` or `MemoryIngestBuffer`).
    pub ingest_buffer: Arc<dyn IngestBuffer>,
    /// Durable job queue (`PgJobEnqueuer` or `MemoryJobEnqueuer`).
    pub job_enqueuer: Arc<dyn JobEnqueuer>,
    /// Shedding & telemetry-writer inflight controller.
    pub shedding: Arc<SheddingController>,
    /// GCP OIDC JWT verifier hook.
    pub gcp_oidc: Arc<dyn GcpOidcVerifier>,
    /// AWS Firehose `X-Amz-Firehose-Request-Id` deduplication ledger.
    pub firehose_dedup: Arc<DeduplicationLedger>,
    /// GCP Pub/Sub `messageId` deduplication ledger.
    pub pubsub_dedup: Arc<DeduplicationLedger>,
    /// Optional OpenLineage / dbt / Android session store for inspection.
    pub side_effects: Arc<Mutex<Vec<SideEffectRecord>>>,
    /// The dSYMs each project uploaded, by binary UUID (in-memory fallback / tests).
    pub dsyms: Arc<DsymStore>,
    /// Optional production dSYM backend (e.g. [`PgDsymStore`]); overrides `dsyms` when set.
    pub dsym_store: Option<Arc<dyn DsymStoreBackend>>,
    /// Serialized off-loop worker bounding concurrent dSYM uploads (429 + Retry-After).
    pub dsym_worker: Arc<DsymUploadWorker>,
    /// Optional distributed deduplication store (e.g. [`ValkeyDedupStore`]); overrides in-memory ledgers when set.
    pub distributed_dedup: Option<Arc<dyn DedupStore>>,
    /// Optional production specialized-feed store (e.g. [`PgSecondaryFeedStore`]); overrides `side_effects` when set.
    pub feed_store: Option<Arc<dyn SecondaryFeedStore>>,
    /// Optional Vercel Marketplace integration client secret (`VERCEL_MARKETPLACE_CLIENT_SECRET`).
    pub vercel_marketplace_client_secret: Option<String>,
    /// Optional unified OTLP ingest service (`ou-telemetry`): when wired in production,
    /// compatible & secondary protocols run through the full OTLP pipeline (service resolution,
    /// retention, special log parsers, span repairs, drop filters, fail-closed scrub rules,
    /// pipelines, exception extraction, entity correlation, and WAL).
    pub otlp_service: Option<Arc<OtlpIngestService>>,
    /// Optional project/key telemetry ingestion budget gate (daily/rate byte limits).
    pub budget_gate: Option<Arc<dyn IngestionBudgetGate>>,
    /// Optional PostgreSQL pool (populated by `TelemetryState::postgres`) for resolving
    /// clusters/services on non-OTLP tables (`KubernetesCostAllocationV1`, `ChangeEventV1`, etc.).
    pub pg_pool: Option<PgPool>,
    /// The most files one multipart dSYM upload may carry
    /// (`SOURCE_MAP_MAX_FILES_PER_REQUEST`, default and most 50).
    pub upload_max_files_per_request: usize,
    /// The posts the telemetry writers refused as they were full, for KEDA.
    pub writer_sheds: WriterSheds,
    /// The turns of the posts a telemetry writer inserts at once
    /// (`TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS`, default 4).
    pub writer_insert_turns: Arc<Semaphore>,
    /// What a request that names one of the project's connections hands its alerts to: the
    /// app's security connections (`PushedConnectionAlerts`). `None` keeps them as the project's
    /// events.
    pub pushed_alerts: Option<Arc<dyn crate::pushed_alerts::PushedConnectionAlerts>>,
    /// The project's threat intelligence, which marks the security events that name one of its
    /// indicators. `None` marks none.
    pub threat_stamps: Option<Arc<dyn crate::secondary::ThreatStamps>>,
    /// Per-process memory of each connection's resources' fewest streamed AWS dimensions
    /// (`StreamedSeriesMemory`, 1h TTL, 20,000 entries).
    pub aws_stream_series_memory: Arc<Mutex<StreamedSeriesMemory>>,
    /// Optional Valkey/in-memory store for AWS metric stream reading minutes
    /// (`CloudStreamReadings`).
    pub stream_readings: Option<Arc<dyn CloudStreamReadingsStore>>,
}

impl std::fmt::Debug for TelemetryState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryState")
            .field("buffered_bytes", &self.ingest_buffer.buffered_bytes())
            .field("shedding", &self.shedding)
            .finish()
    }
}

/// Recorded side-effect event from specialized feeds (OpenLineage, dbt, Fivetran, Airbyte, Android).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SideEffectRecord {
    /// Feed name (e.g. `"openlineage"`, `"dbt"`, `"fivetran"`, `"airbyte"`, `"android-log-sessions"`).
    pub kind: String,
    /// Project ID.
    pub project_id: String,
    /// Timestamp recorded.
    pub recorded_at: DateTime<Utc>,
    /// Structured summary payload.
    pub payload: serde_json::Value,
}

impl TelemetryState {
    /// Constructs a `TelemetryState` backed by in-memory stores for tests or local dev.
    pub fn in_memory() -> (
        Self,
        Arc<InMemoryTelemetryKeyStore>,
        Arc<MemoryIngestBuffer>,
        Arc<MemoryJobEnqueuer>,
        Arc<BasicJwtOidcVerifier>,
    ) {
        let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
        let buffer = Arc::new(MemoryIngestBuffer::new());
        let enqueuer = Arc::new(MemoryJobEnqueuer::new());
        let oidc = Arc::new(BasicJwtOidcVerifier::new());
        let state = Self {
            key_store: key_store.clone(),
            ingest_buffer: buffer.clone(),
            job_enqueuer: enqueuer.clone(),
            shedding: Arc::new(SheddingController::new()),
            gcp_oidc: oidc.clone(),
            firehose_dedup: Arc::new(DeduplicationLedger::new(Duration::from_secs(3600), 10_000)),
            pubsub_dedup: Arc::new(DeduplicationLedger::new(Duration::from_secs(3600), 10_000)),
            side_effects: Arc::new(Mutex::new(Vec::new())),
            dsyms: Arc::new(DsymStore::new()),
            dsym_store: None,
            dsym_worker: Arc::new(DsymUploadWorker::new()),
            distributed_dedup: None,
            feed_store: None,
            vercel_marketplace_client_secret: None,
            otlp_service: None,
            budget_gate: None,
            pg_pool: None,
            upload_max_files_per_request: crate::source_maps::DEFAULT_MAX_FILES_PER_REQUEST,
            writer_sheds: WriterSheds::default(),
            writer_insert_turns: Arc::new(Semaphore::new(DEFAULT_WRITER_CONCURRENT_INSERTS)),
            pushed_alerts: None,
            threat_stamps: None,
            aws_stream_series_memory: Arc::new(Mutex::new(StreamedSeriesMemory::new())),
            stream_readings: None,
        };
        (state, key_store, buffer, enqueuer, oidc)
    }

    /// Constructs a `TelemetryState` backed by PostgreSQL (`PgJobEnqueuer`,
    /// `PgDsymStore`, `PgSecondaryFeedStore`) and optional Valkey
    /// (`ValkeyDedupStore`, `ValkeyStreamReadingsStore`), falling back to local
    /// in-memory dedup/stream ledgers when Valkey is unconfigured.
    pub fn postgres(
        key_store: Arc<dyn TelemetryKeyStore>,
        ingest_buffer: Arc<dyn IngestBuffer>,
        pool: PgPool,
        valkey: Option<fred::prelude::Client>,
        gcp_oidc: Arc<dyn GcpOidcVerifier>,
        shedding: Arc<SheddingController>,
    ) -> Self {
        let distributed_dedup: Option<Arc<dyn DedupStore>> = valkey
            .as_ref()
            .map(|c| Arc::new(ValkeyDedupStore::new(c.clone())) as Arc<dyn DedupStore>);
        let stream_readings: Option<Arc<dyn CloudStreamReadingsStore>> = valkey.as_ref().map(|c| {
            Arc::new(ValkeyStreamReadingsStore::new(c.clone())) as Arc<dyn CloudStreamReadingsStore>
        });
        let dsym_store: Arc<dyn DsymStoreBackend> = Arc::new(PgDsymStore::new(pool.clone()));
        let feed_store: Arc<dyn SecondaryFeedStore> =
            Arc::new(PgSecondaryFeedStore::new(pool.clone()));
        let job_enqueuer: Arc<dyn JobEnqueuer> = Arc::new(PgJobEnqueuer::new(pool.clone()));
        Self {
            key_store,
            ingest_buffer,
            job_enqueuer,
            shedding,
            gcp_oidc,
            firehose_dedup: Arc::new(DeduplicationLedger::new(Duration::from_secs(3600), 10_000)),
            pubsub_dedup: Arc::new(DeduplicationLedger::new(Duration::from_secs(3600), 10_000)),
            side_effects: Arc::new(Mutex::new(Vec::new())),
            dsyms: Arc::new(DsymStore::new()),
            dsym_store: Some(dsym_store),
            dsym_worker: Arc::new(DsymUploadWorker::new()),
            distributed_dedup,
            feed_store: Some(feed_store),
            vercel_marketplace_client_secret: None,
            otlp_service: None,
            budget_gate: None,
            pg_pool: Some(pool),
            upload_max_files_per_request: crate::source_maps::DEFAULT_MAX_FILES_PER_REQUEST,
            writer_sheds: WriterSheds::default(),
            writer_insert_turns: Arc::new(Semaphore::new(DEFAULT_WRITER_CONCURRENT_INSERTS)),
            pushed_alerts: None,
            threat_stamps: None,
            aws_stream_series_memory: Arc::new(Mutex::new(StreamedSeriesMemory::new())),
            stream_readings,
        }
    }

    /// Attaches a [`CloudStreamReadingsStore`] (used by tests to inspect or inject AWS streamed
    /// readings).
    pub fn with_stream_readings(mut self, store: Arc<dyn CloudStreamReadingsStore>) -> Self {
        self.stream_readings = Some(store);
        self
    }

    /// Hands each data pipeline the PostgreSQL specialized-feed store records for the first
    /// time to `first_seen` - the project's data pipeline owner rules, in production.
    pub fn with_data_pipeline_first_seen(
        mut self,
        first_seen: Arc<dyn crate::secondary_stores::DataPipelineFirstSeen>,
    ) -> Self {
        if let Some(pool) = self.pg_pool.clone() {
            self.feed_store = Some(Arc::new(
                PgSecondaryFeedStore::new(pool).with_data_pipeline_first_seen(first_seen),
            ));
        }
        self
    }

    /// Hands the alerts of a request that names one of the project's connections to
    /// `pushed_alerts`: the app's security connections, in production.
    pub fn with_pushed_connection_alerts(
        mut self,
        pushed_alerts: Arc<dyn crate::pushed_alerts::PushedConnectionAlerts>,
    ) -> Self {
        self.pushed_alerts = Some(pushed_alerts);
        self
    }

    /// Marks the security events that name an indicator of the project's with `threat_stamps`:
    /// the app's threat intelligence, in production.
    pub fn with_threat_stamps(
        mut self,
        threat_stamps: Arc<dyn crate::secondary::ThreatStamps>,
    ) -> Self {
        self.threat_stamps = Some(threat_stamps);
        self
    }

    /// Wires the production [`OtlpIngestService`] so every compatible and secondary
    /// protocol executes project drop filters, fail-closed scrub rules, pipelines,
    /// service resolution, retention config, exception extraction, and WAL durability.
    pub fn with_otlp_service(mut self, service: Arc<OtlpIngestService>) -> Self {
        self.otlp_service = Some(service);
        self
    }

    /// Wires an [`IngestionBudgetGate`] to enforce per-project and per-key byte budgets
    /// on compatible and secondary ingest surfaces.
    pub fn with_budget_gate(mut self, gate: Arc<dyn IngestionBudgetGate>) -> Self {
        self.budget_gate = Some(gate);
        self
    }

    /// Configures `VERCEL_MARKETPLACE_CLIENT_SECRET` used to verify Vercel Marketplace log drain signatures.
    pub fn with_vercel_marketplace_client_secret(mut self, secret: Option<String>) -> Self {
        self.vercel_marketplace_client_secret = secret
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self
    }

    /// Holds a multipart dSYM upload to `max_files` files
    /// (`SOURCE_MAP_MAX_FILES_PER_REQUEST`).
    pub fn with_upload_max_files_per_request(mut self, max_files: usize) -> Self {
        self.upload_max_files_per_request = max_files.max(1);
        self
    }

    /// Counts the posts this telemetry writer refuses in `sheds`, the whole tier's.
    pub fn with_writer_sheds(mut self, sheds: WriterSheds) -> Self {
        self.writer_sheds = sheds;
        self
    }

    /// Has this telemetry writer insert at most `inserts` posts at once
    /// (`TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS`).
    pub fn with_writer_concurrent_inserts(mut self, inserts: usize) -> Self {
        self.writer_insert_turns = Arc::new(Semaphore::new(inserts.max(1)));
        self
    }

    /// Claims a deduplication key using `distributed_dedup` (Valkey) when configured,
    /// falling back to the per-feed in-memory [`DeduplicationLedger`] otherwise.
    pub async fn claim_dedup(&self, namespace: DedupNamespace, key: &str) -> DedupClaimOutcome {
        if let Some(ref store) = self.distributed_dedup {
            return store.claim(namespace, key, namespace.default_ttl()).await;
        }
        let ledger = match namespace {
            DedupNamespace::Firehose => &self.firehose_dedup,
            DedupNamespace::PubSub => &self.pubsub_dedup,
        };
        if ledger.claim(key) {
            DedupClaimOutcome::Claimed
        } else {
            DedupClaimOutcome::Duplicate
        }
    }

    /// Releases a claimed deduplication key in `distributed_dedup` (Valkey) or the
    /// in-memory fallback ledger.
    pub async fn release_dedup(&self, namespace: DedupNamespace, key: &str) {
        if let Some(ref store) = self.distributed_dedup {
            store.release(namespace, key).await;
            return;
        }
        let ledger = match namespace {
            DedupNamespace::Firehose => &self.firehose_dedup,
            DedupNamespace::PubSub => &self.pubsub_dedup,
        };
        ledger.release(key);
    }

    /// Records a specialized-feed side effect (in-memory fallback / tests).
    pub fn record_side_effect(
        &self,
        kind: impl Into<String>,
        project_id: impl Into<String>,
        payload: serde_json::Value,
    ) {
        self.side_effects.lock().push(SideEffectRecord {
            kind: kind.into(),
            project_id: project_id.into(),
            recorded_at: Utc::now(),
            payload,
        });
    }
}
