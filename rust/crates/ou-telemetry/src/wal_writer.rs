//! Bounded Local-Disk WAL Batching ClickHouse Writer (`wal_writer.rs`).
//!
//! Built directly on `ou_db_ch::{IngestBuffer, LocalDiskWal, ClickHouseClient}`
//! — zero external message broker required. Accumulates NDJSON (`JSONEachRow`)
//! batches per ClickHouse table bounded by `max_batch_rows`, `max_batch_bytes`,
//! `flush_interval`, and `max_in_memory_bytes`, fsyncing committed batches to
//! `LocalDiskWal` before asynchronously draining and compacting them into
//! ClickHouse.

use crate::decode_budget::{
    DecodeByteLease, TelemetryDecodeByteBudget, DEFAULT_DECODE_BUDGET_TIMEOUT,
};
use crate::past_days::{OpenedPastDays, PastDays, Together, TooManyPastDays};
use crate::valkey_gates::{is_retryable_clickhouse_insert_error, TelemetryInsertBackpressure};
use chrono::{DateTime, Utc};
use ou_config::EnvSource;
use ou_db_ch::{
    active_wal_inserts, collection_name, ClickHouseClient, ClickHouseError, IngestBuffer,
    LocalDiskWal, WalConfig, WalFlushOutcome, WalFlushReport, WalRecord, WalRows, WalTableHold,
};
use ou_runtime::app_metrics::telemetry_ingest;
use ou_runtime::faults::{caught, essential};
use parking_lot::{Mutex, RwLock};
#[cfg(any(test, feature = "testkit"))]
use serde::Serialize;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use thiserror::Error;
use tokio::sync::Notify;

/// Default maximum rows buffered per table before flushing to WAL (`TELEMETRY_FANIN_MAX_BATCH_ROWS`).
pub const DEFAULT_BATCH_MAX_ROWS: usize = 100_000;
/// Default maximum bytes buffered per table before flushing to WAL (`TELEMETRY_FANIN_MAX_BATCH_BYTES` = 32 MiB).
pub const DEFAULT_BATCH_MAX_BYTES: usize = 32 * 1024 * 1024;
/// Default periodic flush interval from memory to WAL and WAL to ClickHouse
/// (`TELEMETRY_FANIN_MAX_WAIT_MS`).
pub const DEFAULT_BATCH_FLUSH_INTERVAL: Duration = Duration::from_secs(5);
/// Default total in-memory staging cap across all tables (`TELEMETRY_FANIN_MAX_PENDING_BYTES` = 128 MiB).
pub const DEFAULT_MAX_IN_MEMORY_BYTES: usize = 128 * 1024 * 1024;
/// Default base retry backoff delay when ClickHouse WAL drain fails transiently.
pub const DEFAULT_DRAIN_RETRY_BASE_DELAY: Duration = Duration::from_millis(250);
/// Default maximum retry backoff delay when ClickHouse WAL drain fails transiently.
pub const DEFAULT_DRAIN_RETRY_MAX_DELAY: Duration = Duration::from_millis(10_000);
/// From which failed write in a row on ClickHouse counts as pushing back, as in Node's
/// `TelemetryFanInWriter`: one that the next try gets past, for a connection that was closed or
/// an answer that came too late, says nothing of it.
const FAILED_DRAINS_OF_BACKPRESSURE: u32 = 2;

/// Configuration for `WalBatchWriter`.
#[derive(Debug, Clone)]
pub struct WalBatcherConfig {
    /// Underlying local-disk WAL configuration.
    pub wal: WalConfig,
    /// Flush a table's in-memory batch to WAL once it reaches this many rows.
    pub max_batch_rows: usize,
    /// Flush a table's in-memory batch to WAL once it reaches this many bytes.
    pub max_batch_bytes: usize,
    /// Periodic flush interval from memory to WAL (and WAL to ClickHouse).
    pub flush_interval: Duration,
    /// Hard ceiling on total buffered in-memory bytes across all tables, and on the rows that
    /// requests have beside them until the log takes them.
    pub max_in_memory_bytes: usize,
    /// HTTP status code surfaced on memory or WAL backpressure (`429` or `503`).
    pub backpressure_status: u16,
    /// When `true` (the default), OTLP requests committed through
    /// [`WalBatchWriter::commit_request_batches`] /
    /// [`WalBatchWriter::commit_request_batches_for_project`] are persisted (and
    /// fsynced when `wal.fsync_on_write` is enabled) to `LocalDiskWal` BEFORE
    /// returning `Ok`, so no OTLP request is answered `200 OK` while its rows
    /// live only in volatile memory.
    pub durable_commit_on_accept: bool,
    /// Initial exponential backoff delay after a transient ClickHouse drain failure.
    pub retry_base_delay: Duration,
    /// Maximum exponential backoff delay between ClickHouse drain retries.
    pub retry_max_delay: Duration,
}

impl WalBatcherConfig {
    /// Creates a `WalBatcherConfig` with production-safe bounded defaults.
    pub fn new(wal: WalConfig) -> Self {
        let bp = wal.backpressure_status;
        Self {
            wal,
            max_batch_rows: DEFAULT_BATCH_MAX_ROWS,
            max_batch_bytes: DEFAULT_BATCH_MAX_BYTES,
            flush_interval: DEFAULT_BATCH_FLUSH_INTERVAL,
            max_in_memory_bytes: DEFAULT_MAX_IN_MEMORY_BYTES,
            backpressure_status: bp,
            durable_commit_on_accept: true,
            retry_base_delay: DEFAULT_DRAIN_RETRY_BASE_DELAY,
            retry_max_delay: DEFAULT_DRAIN_RETRY_MAX_DELAY,
        }
    }

    /// Reads WAL disk and memory batcher bounds from `env` using registered
    /// `TELEMETRY_FANIN_*` settings via `EnvSource`.
    pub fn from_env(dir: impl Into<PathBuf>, env: &EnvSource) -> Self {
        let wal = WalConfig::from_env_with_dir(dir, env);
        let bp = wal.backpressure_status;
        let mut warnings = Vec::new();

        let max_batch_rows = usize::try_from(env.parse_int(
            "TELEMETRY_FANIN_MAX_BATCH_ROWS",
            i64::try_from(DEFAULT_BATCH_MAX_ROWS).unwrap_or(i64::MAX),
            Some(1),
            None,
            &mut warnings,
        ))
        .unwrap_or(DEFAULT_BATCH_MAX_ROWS);

        let max_batch_bytes = usize::try_from(env.parse_int(
            "TELEMETRY_FANIN_MAX_BATCH_BYTES",
            i64::try_from(DEFAULT_BATCH_MAX_BYTES).unwrap_or(i64::MAX),
            Some(1),
            None,
            &mut warnings,
        ))
        .unwrap_or(DEFAULT_BATCH_MAX_BYTES);

        let max_in_memory_bytes = usize::try_from(env.parse_int(
            "TELEMETRY_FANIN_MAX_PENDING_BYTES",
            i64::try_from(DEFAULT_MAX_IN_MEMORY_BYTES).unwrap_or(i64::MAX),
            Some(1),
            None,
            &mut warnings,
        ))
        .unwrap_or(DEFAULT_MAX_IN_MEMORY_BYTES);

        let flush_wait_ms = u64::try_from(env.parse_int(
            "TELEMETRY_FANIN_MAX_WAIT_MS",
            i64::try_from(DEFAULT_BATCH_FLUSH_INTERVAL.as_millis()).unwrap_or(5_000),
            Some(1),
            None,
            &mut warnings,
        ))
        .unwrap_or(5_000);

        let retry_base_ms = u64::try_from(env.parse_int(
            "TELEMETRY_FANIN_RETRY_BASE_DELAY_MS",
            i64::try_from(DEFAULT_DRAIN_RETRY_BASE_DELAY.as_millis()).unwrap_or(250),
            Some(1),
            None,
            &mut warnings,
        ))
        .unwrap_or(250);

        let retry_max_ms = u64::try_from(env.parse_int(
            "TELEMETRY_FANIN_RETRY_MAX_DELAY_MS",
            i64::try_from(DEFAULT_DRAIN_RETRY_MAX_DELAY.as_millis()).unwrap_or(10_000),
            Some(1),
            None,
            &mut warnings,
        ))
        .unwrap_or(10_000);

        for warning in &warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }

        let retry_base_delay = Duration::from_millis(retry_base_ms);
        let retry_max_delay = Duration::from_millis(retry_max_ms).max(retry_base_delay);

        Self {
            wal,
            max_batch_rows,
            max_batch_bytes,
            flush_interval: Duration::from_millis(flush_wait_ms),
            max_in_memory_bytes,
            backpressure_status: bp,
            durable_commit_on_accept: true,
            retry_base_delay,
            retry_max_delay,
        }
    }
}

/// Errors returned by `WalBatchWriter`.
#[derive(Debug, Error)]
pub enum WalWriterError {
    /// Memory buffer or local-disk WAL reached its cap -> caller MUST return HTTP `429` or `503`.
    #[error("telemetry ingest backpressure (HTTP {status_code}): {message}")]
    Backpressure {
        /// Suggested HTTP status code (`429` or `503`).
        status_code: u16,
        /// Explanation.
        message: String,
    },
    /// The rows are of more days long past than their project may send for now.
    #[error(transparent)]
    TooManyPastDays(#[from] TooManyPastDays),
    /// Row JSON serialization failure.
    #[error("row serialization error: {0}")]
    Serialize(#[from] serde_json::Error),
    /// ClickHouse or WAL I/O error.
    #[error("storage error: {0}")]
    Storage(ClickHouseError),
}

impl From<ClickHouseError> for WalWriterError {
    fn from(err: ClickHouseError) -> Self {
        match err {
            ClickHouseError::Backpressure {
                status_code,
                used_bytes,
                incoming_bytes,
                max_bytes,
            } => Self::Backpressure {
                status_code,
                message: format!(
                    "local-disk WAL full: {used_bytes} + {incoming_bytes} > {max_bytes}"
                ),
            },
            other => Self::Storage(other),
        }
    }
}

#[derive(Debug)]
struct TableBatch {
    rows: usize,
    ndjson: Vec<u8>,
    created_at: Instant,
}

impl TableBatch {
    fn new() -> Self {
        Self {
            rows: 0,
            ndjson: Vec::new(),
            created_at: Instant::now(),
        }
    }
}

#[derive(Debug)]
struct BatcherState {
    tables: HashMap<String, TableBatch>,
    in_memory_bytes: usize,
}

/// Snapshot of current batcher and WAL metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalBatcherStats {
    /// Bytes currently staged in memory across all tables.
    pub in_memory_bytes: usize,
    /// Rows currently staged in memory across all tables.
    pub in_memory_rows: usize,
    /// Bytes durably persisted on disk inside `LocalDiskWal`, which holds the rows compressed.
    pub wal_disk_bytes: u64,
    /// Configured disk capacity ceiling of `LocalDiskWal`.
    pub wal_max_bytes: u64,
    /// Configured in-memory staging ceiling across all tables.
    pub max_in_memory_bytes: usize,
    /// Cumulative number of permanently rejected records moved to the dead-letter log.
    pub dead_letter_records: u64,
    /// Current streak of consecutive retryable ClickHouse drain failures.
    pub consecutive_drain_failures: u32,
    /// Cumulative number of WAL records flushed to ClickHouse during this process's lifetime.
    pub flushed_records_total: u64,
    /// Cumulative number of ClickHouse WAL drain failures during this process's lifetime.
    pub drain_failures_total: u64,
    /// Cumulative number of backpressure rejections during this process's lifetime.
    pub backpressure_rejections_total: u64,
}

/// Point-in-time WAL buffer utilization and per-project pending byte attribution,
/// consumed by [`crate::valkey_gates::ValkeyQueueShedder`] to shed noisy projects
/// first and enforce early backpressure before the disk WAL overflows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalPressureSnapshot {
    /// Bytes durably buffered on disk inside `LocalDiskWal`.
    pub wal_disk_bytes: u64,
    /// Configured maximum total bytes on disk inside `LocalDiskWal`.
    pub wal_max_bytes: u64,
    /// Bytes currently staged in volatile memory across all tables.
    pub in_memory_bytes: usize,
    /// Configured maximum total bytes staged in volatile memory.
    pub max_in_memory_bytes: usize,
    /// Approximate pending buffered bytes attributed per lowercased `project_id`.
    pub project_pending_bytes: HashMap<String, u64>,
}

/// Memory-bounded, per-table NDJSON batching writer backed by `LocalDiskWal`
/// and `ClickHouseClient`.
pub struct WalBatchWriter {
    /// The room for the rows of the requests that are being stored.
    room: TelemetryDecodeByteBudget,
    /// The days long past that each project has opened lately.
    past_days: OpenedPastDays,
    config: WalBatcherConfig,
    wal: Arc<LocalDiskWal>,
    state: Mutex<BatcherState>,
    project_pending_bytes: Mutex<HashMap<String, u64>>,
    committed_tables_since_drain: Mutex<HashSet<String>>,
    flush_notify: Arc<Notify>,
    backpressure: Option<Arc<TelemetryInsertBackpressure>>,
    consecutive_drain_failures: AtomicU32,
    flushed_records_total: AtomicU64,
    drain_failures_total: AtomicU64,
    backpressure_rejections_total: AtomicU64,
    loss_sink: RwLock<Option<Arc<dyn IngestLossSink>>>,
    flush_observers: RwLock<Vec<Arc<dyn WalFlushObserver>>>,
    handoff: RwLock<Option<Arc<dyn WalHandoff>>>,
    handoff_id: String,
}

/// Observes NDJSON chunks acknowledged by ClickHouse during a WAL drain: to emit analytics
/// realtime events such as `ExceptionItemV3` creates without coupling `ou-telemetry` to
/// `ou-realtime`, and to know which call stacks of profiles ClickHouse has.
pub trait WalFlushObserver: Send + Sync {
    /// Called right after ClickHouse accepts `ndjson_chunk` for `table`.
    fn on_flushed(&self, table: &str, ndjson_chunk: &[u8]);
}

/// Where a writer hands what its log still holds as its process stops and ClickHouse did not
/// take it (#14872): another replica, which keeps it in its own log. On Kubernetes the app's
/// pods are a Deployment's, whose disk goes with the pod; Node kept these rows in Valkey, where
/// another replica finished the work.
#[async_trait::async_trait]
pub trait WalHandoff: Send + Sync {
    /// Hands `record` to another replica, naming the writer it comes from (`from`, its
    /// [`WalBatchWriter::handoff_id`]), so a replica refuses rows it would hand itself, and how
    /// long ago it was received (`waited`): `Ok` once that replica holds it on its disk.
    async fn hand_off(
        &self,
        record: &WalRecord,
        from: &str,
        waited: Duration,
    ) -> Result<(), ClickHouseError>;
}

/// Where telemetry the write-ahead log took, and then could not hand on, is recorded as lost
/// (Node's `TelemetryIngestLoss`): the time from its receipt counts as time OneUptime was not
/// receiving, so checks that rest on silence do not hold it against any resource.
pub trait IngestLossSink: Send + Sync {
    /// `batches` batches received from `received_at` on were lost: ClickHouse refused their
    /// rows for good (`storage-refused`).
    fn record_storage_refused(&self, received_at: DateTime<Utc>, batches: usize);
}

/// How long ago `time` was: not at all, when the clock was set back since.
fn time_since(time: SystemTime) -> Duration {
    time.elapsed().unwrap_or_default()
}

impl std::fmt::Debug for WalBatchWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let stats = self.stats();
        f.debug_struct("WalBatchWriter")
            .field("wal", &self.wal)
            .field("in_memory_bytes", &stats.in_memory_bytes)
            .field("in_memory_rows", &stats.in_memory_rows)
            .field("wal_disk_bytes", &stats.wal_disk_bytes)
            .field("wal_max_bytes", &stats.wal_max_bytes)
            .field("dead_letter_records", &stats.dead_letter_records)
            .field("has_backpressure_recorder", &self.backpressure.is_some())
            .finish()
    }
}

fn restore_batch(state: &mut BatcherState, table: String, batch: TableBatch) {
    if batch.ndjson.is_empty() && batch.rows == 0 {
        return;
    }
    let restored_len = batch.ndjson.len();
    match state.tables.entry(table) {
        Entry::Vacant(slot) => {
            slot.insert(batch);
        }
        Entry::Occupied(mut slot) => {
            let existing = slot.get_mut();
            let mut combined = batch.ndjson;
            combined.extend_from_slice(&existing.ndjson);
            existing.ndjson = combined;
            existing.rows = existing.rows.saturating_add(batch.rows);
            if batch.created_at < existing.created_at {
                existing.created_at = batch.created_at;
            }
        }
    }
    state.in_memory_bytes = state.in_memory_bytes.saturating_add(restored_len);
}

fn compute_retry_backoff(base: Duration, max: Duration, failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(16);
    let factor = 1u32.checked_shl(shift).unwrap_or(u32::MAX);
    base.saturating_mul(factor).min(max)
}

#[cfg(any(test, feature = "testkit"))]
struct PendingSingleCommit {
    record: WalRecord,
    prev_len: usize,
    prev_rows: usize,
    prev_created_at: Instant,
}

struct StagedPrefix {
    table: String,
    ndjson: Vec<u8>,
    rows: usize,
    created_at: Instant,
}

struct PlannedBatchCommit {
    records: Vec<WalRecord>,
    prefixes: Vec<StagedPrefix>,
}

impl WalBatchWriter {
    /// Opens or recovers the underlying `LocalDiskWal` and creates a `WalBatchWriter`.
    pub fn open(config: WalBatcherConfig) -> Result<Self, WalWriterError> {
        let wal = LocalDiskWal::open(config.wal.clone())?;
        Ok(Self::with_wal(config, wal))
    }

    /// Creates a `WalBatchWriter` over a log that is open.
    pub fn with_wal(config: WalBatcherConfig, wal: LocalDiskWal) -> Self {
        Self {
            room: TelemetryDecodeByteBudget::new(config.max_in_memory_bytes),
            past_days: OpenedPastDays::default(),
            config,
            wal: Arc::new(wal),
            state: Mutex::new(BatcherState {
                tables: HashMap::new(),
                in_memory_bytes: 0,
            }),
            project_pending_bytes: Mutex::new(HashMap::new()),
            committed_tables_since_drain: Mutex::new(HashSet::new()),
            flush_notify: Arc::new(Notify::new()),
            backpressure: None,
            consecutive_drain_failures: AtomicU32::new(0),
            flushed_records_total: AtomicU64::new(0),
            drain_failures_total: AtomicU64::new(0),
            backpressure_rejections_total: AtomicU64::new(0),
            loss_sink: RwLock::new(None),
            flush_observers: RwLock::default(),
            handoff: RwLock::new(None),
            handoff_id: uuid::Uuid::new_v4().to_string(),
        }
    }

    /// This writer, as a handoff names its sender: a replica refuses rows its own writer
    /// would hand it as it stops, for they would stay on the disk that goes. A new one each
    /// time a writer opens.
    pub fn handoff_id(&self) -> &str {
        &self.handoff_id
    }

    /// Attaches a Valkey [`TelemetryInsertBackpressure`] recorder so repeated ClickHouse
    /// insert failures and WAL backpressure set [`crate::TELEMETRY_INSERT_BACKPRESSURE_KEY`].
    pub fn with_backpressure(mut self, recorder: Arc<TelemetryInsertBackpressure>) -> Self {
        self.backpressure = Some(recorder);
        self
    }

    /// There is no room for rows: they are refused, and ClickHouse is marked as pushing back.
    async fn record_backpressure(&self) {
        self.backpressure_rejections_total
            .fetch_add(1, Ordering::Relaxed);
        self.mark_backpressure().await;
    }

    /// Marks ClickHouse as pushing back, for OneUptime Health, the dashboards and the admins.
    async fn mark_backpressure(&self) {
        if let Some(bp) = &self.backpressure {
            bp.record().await;
        }
    }

    /// Returns a reference to the underlying `LocalDiskWal`.
    pub fn wal(&self) -> &LocalDiskWal {
        &self.wal
    }

    /// The bytes of the rows that are in memory only: staged, or waiting for the log's next write.
    fn in_memory_bytes(&self) -> usize {
        let waiting = usize::try_from(self.wal.waiting_bytes()).unwrap_or(usize::MAX);
        self.state.lock().in_memory_bytes.saturating_add(waiting)
    }

    /// The most bytes of a table's rows that are written at once.
    pub(crate) fn max_batch_bytes(&self) -> usize {
        self.config.max_batch_bytes
    }

    /// The most bytes the log takes on the disk: it holds at least as many bytes of rows.
    pub(crate) fn max_disk_bytes(&self) -> usize {
        usize::try_from(self.wal.max_total_bytes()).unwrap_or(usize::MAX)
    }

    /// Waits until there is room in memory for `bytes` of the rows of a request of `project_id`,
    /// beside those of the other requests. One that takes more than the requests of a project may
    /// has as much as they may. One with a very large record waits only for what is free beside a
    /// project that has all it may, as whoever comes after it waits behind it, and has the rest
    /// beyond the limit.
    pub(crate) async fn room_for_rows(
        &self,
        project_id: &str,
        bytes: usize,
    ) -> Result<DecodeByteLease, WalWriterError> {
        let bytes = bytes.min(self.room.part());
        let first = bytes.min(self.room.beside_a_part());
        let timeout = Some(DEFAULT_DECODE_BUDGET_TIMEOUT);
        let refusal = match self.room.acquire_of(Some(project_id), first, timeout).await {
            Ok(mut room) => {
                // It does not count for more where all would come to twice the limit.
                let _ = room.grow(bytes);
                return Ok(room);
            }
            Err(refusal) => refusal,
        };
        // ClickHouse is not marked as pushing back: it may be the project's own requests, or a few
        // large ones, that take the room while their rows are made.
        self.backpressure_rejections_total
            .fetch_add(1, Ordering::Relaxed);
        Err(WalWriterError::Backpressure {
            status_code: self.config.backpressure_status,
            message: refusal.to_string(),
        })
    }

    /// Lets a request of `project_id` in whose first part has rows of the past `days`, sent with a
    /// key that anyone can read or not. Its project may have to wait.
    pub(crate) fn open_past_days(
        &self,
        project_id: &str,
        is_public: bool,
        days: &PastDays,
    ) -> Result<(), WalWriterError> {
        let segment = Together::Segment(self.wal.active_segment());
        Ok(self.past_days.open(project_id, is_public, days, segment)?)
    }

    /// Counts the past `days` of a part that is stored. Its rows may have come into a later segment
    /// of the log than that which the request was let in for.
    pub(crate) fn count_past_days(&self, project_id: &str, is_public: bool, days: &PastDays) {
        let segment = Together::Segment(self.wal.active_segment());
        self.past_days.count(project_id, is_public, days, segment);
    }

    /// Refuses a request while there is no room for it: for its first `part` in memory, for the
    /// `whole` on the disk.
    async fn check_room(&self, part: usize, whole: usize) -> Result<(), WalWriterError> {
        // A request counts for at most half of the room: one that needs more would be refused
        // however often it is sent.
        let has_room = |held: usize, sent: usize, limit: usize| {
            held.saturating_add(sent.min(limit / 2)) <= limit
        };
        let in_memory = self.in_memory_bytes();
        let max_in_memory = self.config.max_in_memory_bytes;
        let on_disk = usize::try_from(self.wal.buffered_bytes()).unwrap_or(usize::MAX);
        let max_on_disk = self.max_disk_bytes();
        let message = if !has_room(in_memory, part, max_in_memory) {
            format!("in-memory telemetry batch buffer full: {in_memory} + {part} > {max_in_memory}")
        } else if !has_room(on_disk, whole, max_on_disk) {
            format!("telemetry WAL full: {on_disk} + {whole} > {max_on_disk}")
        } else {
            return Ok(());
        };
        self.record_backpressure().await;
        Err(WalWriterError::Backpressure {
            status_code: self.config.backpressure_status,
            message,
        })
    }

    /// Returns a point-in-time snapshot of buffered memory and WAL disk usage.
    pub fn stats(&self) -> WalBatcherStats {
        let in_memory_bytes = self.in_memory_bytes();
        let in_memory_rows = self.state.lock().tables.values().map(|b| b.rows).sum();
        WalBatcherStats {
            in_memory_bytes,
            in_memory_rows,
            wal_disk_bytes: self.wal.buffered_bytes(),
            wal_max_bytes: self.wal.max_total_bytes(),
            max_in_memory_bytes: self.config.max_in_memory_bytes,
            dead_letter_records: self.wal.dead_letter_count(),
            consecutive_drain_failures: self.consecutive_drain_failures.load(Ordering::Relaxed),
            flushed_records_total: self.flushed_records_total.load(Ordering::Relaxed),
            drain_failures_total: self.drain_failures_total.load(Ordering::Relaxed),
            backpressure_rejections_total: self
                .backpressure_rejections_total
                .load(Ordering::Relaxed),
        }
    }

    /// Records the telemetry ClickHouse refuses for good as lost in `sink` from now on.
    pub fn set_loss_sink(&self, sink: Arc<dyn IngestLossSink>) {
        *self.loss_sink.write() = Some(sink);
    }

    /// Notifies `observer`, too, whenever a WAL NDJSON chunk is accepted by ClickHouse.
    pub fn add_flush_observer(&self, observer: Arc<dyn WalFlushObserver>) {
        self.flush_observers.write().push(observer);
    }

    /// Hands what the log still holds to `handoff` as the process stops, when ClickHouse did
    /// not take it (#14872).
    pub fn set_handoff(&self, handoff: Arc<dyn WalHandoff>) {
        *self.handoff.write() = Some(handoff);
    }

    /// Hands every record of the log to the replica [`Self::set_handoff`] names, in order, each
    /// taken out of the log once that replica holds it; stops at the first it does not take,
    /// which stays in the log with those after it. The number handed over; `0` with no handoff.
    pub async fn hand_off_wal(&self) -> Result<usize, WalWriterError> {
        let Some(handoff) = self.handoff.read().clone() else {
            return Ok(0);
        };
        let mut handed = 0usize;
        for segment in self.wal.sealed_segments().await? {
            let begun = self.wal.segment_begun_at(segment).await;
            let mut left = self.wal.read_sealed_segment(segment).await?.into_iter();
            while let Some(record) = left.next() {
                let waited = begun.map(time_since).unwrap_or_default();
                let taken = handoff.hand_off(&record, &self.handoff_id, waited).await;
                if let Err(error) = taken {
                    let kept = std::iter::once(record).chain(left).collect();
                    self.wal.rewrite_sealed_segment(segment, kept).await?;
                    self.reconcile_project_pending_bytes();
                    return Err(error.into());
                }
                handed += 1;
            }
            self.wal.compact_sealed_segment(segment).await?;
        }
        self.reconcile_project_pending_bytes();
        Ok(handed)
    }

    /// Takes the rows of `table` that another replica hands over, received `waited` ago, into
    /// this writer's log.
    pub async fn take_handed_off(
        &self,
        table: &str,
        ndjson: Vec<u8>,
        rows: usize,
        waited: Duration,
    ) -> Result<(), WalWriterError> {
        self.commit_request_batches(vec![(table.to_string(), ndjson, rows)])
            .await?;
        let Some(received) = SystemTime::now().checked_sub(waited) else {
            return Ok(());
        };
        // The log has the rows, so the other replica is not to send them again.
        if let Err(error) = self.wal.received_since(received).await {
            tracing::warn!(%error, "rows that another replica handed over count as received just now");
        }
        Ok(())
    }

    /// How long the oldest rows wait that this writer took and ClickHouse has not: those in
    /// memory and those of the log.
    pub async fn oldest_waits(&self) -> Result<Option<Duration>, WalWriterError> {
        let in_memory = {
            let state = self.state.lock();
            let with_rows = state.tables.values().filter(|batch| batch.rows > 0);
            with_rows.map(|batch| batch.created_at.elapsed()).max()
        };
        let on_disk = self.wal.holds_since().await?.map(time_since);
        Ok(in_memory.max(on_disk))
    }

    /// Reads the gauges of the Monitor OneUptime page's telemetry ingestion table, as Node's
    /// fan-in writer reported them (`registerFanInGauges`): the rows still in memory by table
    /// (`oneuptime.telemetry.fanin.buffered_rows`); the bytes not yet in ClickHouse, in memory
    /// and in the write-ahead log on disk (`pending_bytes`); and the batches being written to
    /// ClickHouse now (`active_inserts`). A writer that is gone reads nothing.
    pub fn observe_own_metrics(self: &Arc<Self>) {
        let writer = Arc::downgrade(self);
        telemetry_ingest::FANIN_BUFFERED_ROWS.observe(move || {
            let Some(writer) = writer.upgrade() else {
                return Vec::new();
            };
            let state = writer.state.lock();
            let mut rows: Vec<(f64, Vec<(String, String)>)> = state
                .tables
                .iter()
                .filter(|(_, batch)| batch.rows > 0)
                .map(|(table, batch)| {
                    (
                        batch.rows as f64,
                        vec![(
                            "db.collection.name".to_string(),
                            collection_name(table).to_string(),
                        )],
                    )
                })
                .collect();
            rows.sort_by(|a, b| a.1.cmp(&b.1));
            rows
        });
        let writer = Arc::downgrade(self);
        telemetry_ingest::FANIN_PENDING_BYTES.observe(move || {
            writer.upgrade().map_or_else(Vec::new, |writer| {
                let stats = writer.stats();
                let pending = (stats.in_memory_bytes as u64).saturating_add(stats.wal_disk_bytes);
                vec![(pending as f64, Vec::new())]
            })
        });
        telemetry_ingest::FANIN_ACTIVE_INSERTS
            .observe(|| vec![(active_wal_inserts() as f64, Vec::new())]);
    }

    /// Renders Prometheus text exposition metrics for WAL buffer usage, capacity,
    /// dead-letter count, flush throughput, and backpressure (`#14434`).
    pub fn render_prometheus_metrics(&self) -> String {
        let s = self.stats();
        let ratio = if s.wal_max_bytes > 0 {
            (s.wal_disk_bytes as f64) / (s.wal_max_bytes as f64)
        } else {
            0.0
        };
        format!(
            "# HELP oneuptime_telemetry_wal_disk_bytes Bytes currently buffered in the local-disk telemetry WAL.\n\
             # TYPE oneuptime_telemetry_wal_disk_bytes gauge\n\
             oneuptime_telemetry_wal_disk_bytes {}\n\
             # HELP oneuptime_telemetry_wal_max_bytes Configured byte capacity of the local-disk telemetry WAL.\n\
             # TYPE oneuptime_telemetry_wal_max_bytes gauge\n\
             oneuptime_telemetry_wal_max_bytes {}\n\
             # HELP oneuptime_telemetry_wal_utilization_ratio Ratio of buffered disk bytes to WAL capacity.\n\
             # TYPE oneuptime_telemetry_wal_utilization_ratio gauge\n\
             oneuptime_telemetry_wal_utilization_ratio {:.6}\n\
             # HELP oneuptime_telemetry_wal_in_memory_bytes Bytes staged in volatile memory awaiting WAL commit.\n\
             # TYPE oneuptime_telemetry_wal_in_memory_bytes gauge\n\
             oneuptime_telemetry_wal_in_memory_bytes {}\n\
             # HELP oneuptime_telemetry_wal_in_memory_rows Rows staged in volatile memory awaiting WAL commit.\n\
             # TYPE oneuptime_telemetry_wal_in_memory_rows gauge\n\
             oneuptime_telemetry_wal_in_memory_rows {}\n\
             # HELP oneuptime_telemetry_wal_dead_letter_records_total Permanently rejected ClickHouse records moved to dead-letter.\n\
             # TYPE oneuptime_telemetry_wal_dead_letter_records_total counter\n\
             oneuptime_telemetry_wal_dead_letter_records_total {}\n\
             # HELP oneuptime_telemetry_wal_flushed_records_total WAL records successfully flushed to ClickHouse.\n\
             # TYPE oneuptime_telemetry_wal_flushed_records_total counter\n\
             oneuptime_telemetry_wal_flushed_records_total {}\n\
             # HELP oneuptime_telemetry_wal_drain_failures_total Failed ClickHouse WAL drain attempts.\n\
             # TYPE oneuptime_telemetry_wal_drain_failures_total counter\n\
             oneuptime_telemetry_wal_drain_failures_total {}\n\
             # HELP oneuptime_telemetry_wal_consecutive_drain_failures Current consecutive ClickHouse drain failure streak.\n\
             # TYPE oneuptime_telemetry_wal_consecutive_drain_failures gauge\n\
             oneuptime_telemetry_wal_consecutive_drain_failures {}\n\
             # HELP oneuptime_telemetry_wal_backpressure_rejections_total Telemetry requests rejected due to WAL or memory backpressure.\n\
             # TYPE oneuptime_telemetry_wal_backpressure_rejections_total counter\n\
             oneuptime_telemetry_wal_backpressure_rejections_total {}\n",
            s.wal_disk_bytes,
            s.wal_max_bytes,
            ratio,
            s.in_memory_bytes,
            s.in_memory_rows,
            s.dead_letter_records,
            s.flushed_records_total,
            s.drain_failures_total,
            s.consecutive_drain_failures,
            s.backpressure_rejections_total,
        )
    }

    /// Returns a snapshot of WAL disk/memory utilization and per-project pending bytes
    /// for fair backpressure shedding.
    pub fn pressure_snapshot(&self) -> WalPressureSnapshot {
        let in_memory_bytes = self.in_memory_bytes();
        let project_pending_bytes = self.project_pending_bytes.lock().clone();
        WalPressureSnapshot {
            wal_disk_bytes: self.wal.buffered_bytes(),
            wal_max_bytes: self.wal.max_total_bytes(),
            in_memory_bytes,
            max_in_memory_bytes: self.config.max_in_memory_bytes,
            project_pending_bytes,
        }
    }

    fn record_project_bytes(&self, project_id: &str, bytes: u64) {
        let normalized = project_id.trim().to_ascii_lowercase();
        if normalized.is_empty() || bytes == 0 {
            return;
        }
        let mut guard = self.project_pending_bytes.lock();
        let entry = guard.entry(normalized).or_insert(0);
        *entry = entry.saturating_add(bytes);
    }

    fn reconcile_project_pending_bytes(&self) {
        let wal_bytes = self.wal.buffered_bytes();
        let mem_bytes = self.in_memory_bytes() as u64;
        let total_pending = wal_bytes.saturating_add(mem_bytes);
        let mut guard = self.project_pending_bytes.lock();
        if total_pending == 0 {
            guard.clear();
            return;
        }
        let tracked: u64 = guard
            .values()
            .copied()
            .fold(0u64, |acc, v| acc.saturating_add(v));
        if tracked == 0 || tracked <= total_pending {
            return;
        }
        guard.retain(|_, bytes| {
            let scaled = u64::try_from(
                (u128::from(*bytes) * u128::from(total_pending)) / u128::from(tracked),
            )
            .unwrap_or(0);
            *bytes = scaled;
            scaled > 0
        });
    }

    /// Enqueues a slice of serializable rows for `table` atomically against
    /// memory bounds, flushing to WAL whenever thresholds trigger.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn enqueue_rows<T: Serialize>(
        &self,
        table: &str,
        rows: &[T],
    ) -> Result<usize, WalWriterError> {
        if rows.is_empty() {
            return Ok(0);
        }
        let mut buf = Vec::with_capacity(rows.len() * 128);
        for row in rows {
            serde_json::to_writer(&mut buf, row)?;
            buf.push(b'\n');
        }
        self.enqueue_raw_lines(table, &buf, rows.len()).await
    }

    /// Atomically commits all table batches from a single OTLP request (all-or-nothing).
    ///
    /// When `config.durable_commit_on_accept` is `true` (the default), every table batch
    /// is persisted (and fsynced when `wal.fsync_on_write` is enabled) directly to
    /// `LocalDiskWal` before returning `Ok`, guaranteeing no accepted request is lost
    /// in volatile memory after answering `200 OK`.
    pub async fn commit_request_batches(
        &self,
        table_batches: Vec<(String, Vec<u8>, usize)>,
    ) -> Result<usize, WalWriterError> {
        self.commit_request_batches_for_project("", table_batches)
            .await
    }

    /// Atomically commits all table batches from a single OTLP request for `project_id`
    /// (all-or-nothing), attributing pending buffered bytes to `project_id` so noisy
    /// senders can be shed first under backpressure.
    pub async fn commit_request_batches_for_project(
        &self,
        project_id: &str,
        table_batches: Vec<(String, Vec<u8>, usize)>,
    ) -> Result<usize, WalWriterError> {
        self.commit_request_part(project_id, table_batches, Some(0))
            .await
    }

    /// Commits a part of a request, as [`Self::commit_request_batches_for_project`] does. The
    /// first one says what the `whole` request comes to, and is refused while there is no room for
    /// that. One after it is refused only when the disk does not take it, as its sender sends all
    /// of the request again, and what is stored of it is stored twice.
    pub(crate) async fn commit_request_part(
        &self,
        project_id: &str,
        table_batches: Vec<(String, Vec<u8>, usize)>,
        whole: Option<usize>,
    ) -> Result<usize, WalWriterError> {
        let non_empty: Vec<(String, Vec<u8>, usize)> = table_batches
            .into_iter()
            .filter(|(_, ndjson, rows)| !ndjson.is_empty() && *rows > 0)
            .collect();
        if non_empty.is_empty() {
            return Ok(0);
        }

        let total_incoming_bytes: usize = non_empty
            .iter()
            .map(|(_, ndjson, _)| ndjson.len())
            .fold(0usize, |acc, n| acc.saturating_add(n));

        if self.config.durable_commit_on_accept {
            if let Some(whole) = whole {
                self.check_room(total_incoming_bytes, whole).await?;
            }

            let records: Vec<WalRecord> = non_empty
                .into_iter()
                .map(|(table, payload, _)| WalRecord { table, payload })
                .collect();
            let count = records.len();
            let committed_tables: Vec<String> =
                records.iter().map(|record| record.table.clone()).collect();
            let written = match self.wal.append_batch(&records).await {
                Ok(written) => written,
                Err(err) => {
                    let converted: WalWriterError = err.into();
                    if matches!(converted, WalWriterError::Backpressure { .. }) {
                        self.record_backpressure().await;
                    }
                    return Err(converted);
                }
            };
            self.record_project_bytes(project_id, written);
            self.committed_tables_since_drain
                .lock()
                .extend(committed_tables);
            self.flush_notify.notify_one();
            return Ok(count);
        }

        // Non-durable batching mode: enforce atomic all-or-nothing acceptance across
        // all tables in the request. If any table hits a flush threshold, persist the
        // entire request (+ pre-existing staged prefixes of those tables) atomically via
        // `append_batch`, restoring only pre-existing prefixes on failure.
        let planned: Result<Option<PlannedBatchCommit>, WalWriterError> = {
            let mut guard = self.state.lock();
            if guard.in_memory_bytes.saturating_add(total_incoming_bytes)
                > self.config.max_in_memory_bytes
            {
                Err(WalWriterError::Backpressure {
                    status_code: self.config.backpressure_status,
                    message: format!(
                        "in-memory telemetry batch buffer full: {} + {} > {}",
                        guard.in_memory_bytes,
                        total_incoming_bytes,
                        self.config.max_in_memory_bytes
                    ),
                })
            } else {
                let any_triggers_flush = non_empty.iter().any(|(table, ndjson, rows)| {
                    let (existing_rows, existing_bytes) = guard
                        .tables
                        .get(table)
                        .map_or((0, 0), |b| (b.rows, b.ndjson.len()));
                    existing_rows.saturating_add(*rows) >= self.config.max_batch_rows
                        || existing_bytes.saturating_add(ndjson.len())
                            >= self.config.max_batch_bytes
                });

                if any_triggers_flush {
                    let mut records = Vec::with_capacity(non_empty.len());
                    let mut prefixes = Vec::new();
                    for (table, incoming_ndjson, _) in non_empty {
                        if let Some(prev) = guard.tables.remove(&table) {
                            guard.in_memory_bytes =
                                guard.in_memory_bytes.saturating_sub(prev.ndjson.len());
                            let mut combined = prev.ndjson.clone();
                            combined.extend_from_slice(&incoming_ndjson);
                            prefixes.push(StagedPrefix {
                                table: table.clone(),
                                ndjson: prev.ndjson,
                                rows: prev.rows,
                                created_at: prev.created_at,
                            });
                            records.push(WalRecord {
                                table,
                                payload: combined,
                            });
                        } else {
                            records.push(WalRecord {
                                table,
                                payload: incoming_ndjson,
                            });
                        }
                    }
                    Ok(Some(PlannedBatchCommit { records, prefixes }))
                } else {
                    let state = &mut *guard;
                    state.in_memory_bytes =
                        state.in_memory_bytes.saturating_add(total_incoming_bytes);
                    for (table, ndjson, rows) in non_empty {
                        let entry = state.tables.entry(table).or_insert_with(TableBatch::new);
                        entry.ndjson.extend_from_slice(&ndjson);
                        entry.rows = entry.rows.saturating_add(rows);
                    }
                    Ok(None)
                }
            }
        };

        let planned = match planned {
            Ok(plan) => plan,
            Err(err) => {
                if matches!(err, WalWriterError::Backpressure { .. }) {
                    self.record_backpressure().await;
                }
                return Err(err);
            }
        };

        if let Some(PlannedBatchCommit { records, prefixes }) = planned {
            let count = records.len();
            if let Err(err) = self.wal.append_batch(&records).await {
                if !prefixes.is_empty() {
                    let mut guard = self.state.lock();
                    for prefix in prefixes {
                        restore_batch(
                            &mut guard,
                            prefix.table,
                            TableBatch {
                                rows: prefix.rows,
                                ndjson: prefix.ndjson,
                                created_at: prefix.created_at,
                            },
                        );
                    }
                }
                let converted: WalWriterError = err.into();
                if matches!(converted, WalWriterError::Backpressure { .. }) {
                    self.record_backpressure().await;
                }
                return Err(converted);
            }
            self.record_project_bytes(project_id, total_incoming_bytes as u64);
            self.flush_notify.notify_one();
            return Ok(count);
        }

        self.record_project_bytes(project_id, total_incoming_bytes as u64);
        Ok(0)
    }

    /// Enqueues pre-formatted NDJSON bytes (`row_count` newline-terminated JSON rows).
    #[cfg(any(test, feature = "testkit"))]
    pub async fn enqueue_raw_lines(
        &self,
        table: &str,
        ndjson_lines: &[u8],
        row_count: usize,
    ) -> Result<usize, WalWriterError> {
        if ndjson_lines.is_empty() || row_count == 0 {
            return Ok(0);
        }

        let ready_to_commit: Result<Option<PendingSingleCommit>, WalWriterError> = {
            let mut guard = self.state.lock();
            if guard.in_memory_bytes.saturating_add(ndjson_lines.len())
                > self.config.max_in_memory_bytes
            {
                Err(WalWriterError::Backpressure {
                    status_code: self.config.backpressure_status,
                    message: format!(
                        "in-memory telemetry batch buffer full: {} + {} > {}",
                        guard.in_memory_bytes,
                        ndjson_lines.len(),
                        self.config.max_in_memory_bytes
                    ),
                })
            } else {
                let state = &mut *guard;
                state.in_memory_bytes = state.in_memory_bytes.saturating_add(ndjson_lines.len());
                let mut entry = match state.tables.entry(table.to_string()) {
                    Entry::Occupied(entry) => entry,
                    Entry::Vacant(entry) => entry.insert_entry(TableBatch::new()),
                };
                let batch = entry.get_mut();
                let prev_len = batch.ndjson.len();
                let prev_rows = batch.rows;
                let prev_created_at = batch.created_at;
                batch.ndjson.extend_from_slice(ndjson_lines);
                batch.rows = batch.rows.saturating_add(row_count);
                let should_flush = batch.rows >= self.config.max_batch_rows
                    || batch.ndjson.len() >= self.config.max_batch_bytes;

                if should_flush {
                    let b = entry.remove();
                    state.in_memory_bytes = state.in_memory_bytes.saturating_sub(b.ndjson.len());
                    Ok(Some(PendingSingleCommit {
                        record: WalRecord {
                            table: table.to_string(),
                            payload: b.ndjson,
                        },
                        prev_len,
                        prev_rows,
                        prev_created_at,
                    }))
                } else {
                    Ok(None)
                }
            }
        };

        let ready_to_commit = match ready_to_commit {
            Ok(rec) => rec,
            Err(err) => {
                if matches!(err, WalWriterError::Backpressure { .. }) {
                    self.record_backpressure().await;
                }
                return Err(err);
            }
        };

        if let Some(pending) = ready_to_commit {
            if let Err(err) = self.wal.append(&pending.record).await {
                // Restore ONLY the previously accepted prefix (with its exact `prev_rows`
                // and `prev_len`), never keeping the rejected incoming rows when returning
                // an error to the caller so retries do not duplicate data or skew row counts.
                if pending.prev_len > 0 || pending.prev_rows > 0 {
                    let mut guard = self.state.lock();
                    restore_batch(
                        &mut guard,
                        pending.record.table,
                        TableBatch {
                            rows: pending.prev_rows,
                            ndjson: pending.record.payload[..pending.prev_len].to_vec(),
                            created_at: pending.prev_created_at,
                        },
                    );
                }
                let converted: WalWriterError = err.into();
                if matches!(converted, WalWriterError::Backpressure { .. }) {
                    self.record_backpressure().await;
                }
                return Err(converted);
            }
            self.flush_notify.notify_one();
            return Ok(1);
        }

        Ok(0)
    }

    /// Flushes all tables whose batch age exceeds `flush_interval` to `LocalDiskWal`.
    pub async fn flush_expired_to_wal(&self) -> Result<usize, WalWriterError> {
        let now = Instant::now();
        let interval = self.config.flush_interval;
        let to_flush: Vec<(String, TableBatch)> = {
            let mut guard = self.state.lock();
            let state = &mut *guard;
            let out: Vec<(String, TableBatch)> = state
                .tables
                .extract_if(|_, b| {
                    !b.ndjson.is_empty() && now.duration_since(b.created_at) >= interval
                })
                .collect();
            for (_, batch) in &out {
                state.in_memory_bytes = state.in_memory_bytes.saturating_sub(batch.ndjson.len());
            }
            out
        };

        self.commit_batches(to_flush).await
    }

    /// Force-flushes every staged in-memory table batch to the fsynced `LocalDiskWal`.
    pub async fn flush_all_to_wal(&self) -> Result<usize, WalWriterError> {
        let to_flush: Vec<(String, TableBatch)> = {
            let mut guard = self.state.lock();
            guard.in_memory_bytes = 0;
            guard
                .tables
                .drain()
                .filter(|(_, b)| !b.ndjson.is_empty())
                .collect()
        };

        self.commit_batches(to_flush).await
    }

    async fn commit_batches(
        &self,
        batches: Vec<(String, TableBatch)>,
    ) -> Result<usize, WalWriterError> {
        let mut committed = 0usize;
        let mut committed_tables = Vec::new();
        let mut failed: Option<(String, TableBatch, ClickHouseError)> = None;
        let mut iter = batches.into_iter();

        for (table, batch) in iter.by_ref() {
            let rows = batch.rows;
            let created_at = batch.created_at;
            let rec = WalRecord {
                table,
                payload: batch.ndjson,
            };
            if let Err(err) = self.wal.append(&rec).await {
                failed = Some((
                    rec.table,
                    TableBatch {
                        rows,
                        ndjson: rec.payload,
                        created_at,
                    },
                    err,
                ));
                break;
            }
            committed_tables.push(rec.table);
            committed += 1;
        }

        if let Some((failed_table, failed_batch, err)) = failed {
            // Restore the failed batch AND EVERY remaining unsent batch back into
            // memory so zero accepted telemetry is dropped when the WAL is full.
            {
                let mut guard = self.state.lock();
                restore_batch(&mut guard, failed_table, failed_batch);
                for (rem_table, rem_batch) in iter {
                    restore_batch(&mut guard, rem_table, rem_batch);
                }
            }
            if committed > 0 {
                self.committed_tables_since_drain
                    .lock()
                    .extend(committed_tables);
                self.flush_notify.notify_one();
            }
            let converted: WalWriterError = err.into();
            if matches!(converted, WalWriterError::Backpressure { .. }) {
                self.record_backpressure().await;
            }
            return Err(converted);
        }

        if committed > 0 {
            self.committed_tables_since_drain
                .lock()
                .extend(committed_tables);
            self.flush_notify.notify_one();
        }
        Ok(committed)
    }

    /// Drains all committed `LocalDiskWal` segments into ClickHouse and compacts
    /// acknowledged segments. Permanent 4xx poison records are dead-lettered and
    /// logged so the WAL keeps draining; transient failures on one table leave
    /// its segments safely on disk while healthy tables continue draining (#21747).
    pub async fn drain_wal_to_clickhouse(
        &self,
        client: &ClickHouseClient,
    ) -> Result<usize, WalWriterError> {
        let mut no_holds = HashMap::new();
        let outcome = self
            .drain_wal_with_holds(client, &mut no_holds, Duration::ZERO, Duration::ZERO)
            .await?;
        if let Some(err) = outcome.first_held_error {
            return Err(err.into());
        }
        Ok(outcome.report.flushed_records)
    }

    async fn drain_wal_with_holds(
        &self,
        client: &ClickHouseClient,
        holds: &mut HashMap<WalRows, WalTableHold>,
        base_backoff: Duration,
        max_backoff: Duration,
    ) -> Result<WalFlushOutcome, WalWriterError> {
        let observers = self.flush_observers.read().clone();
        let outcome = match observers.as_slice() {
            [] => {
                client
                    .flush_wal_with_holds(&self.wal, holds, base_backoff, max_backoff, &|_, _| {})
                    .await
            }
            observers => {
                client
                    .flush_wal_with_holds(
                        &self.wal,
                        holds,
                        base_backoff,
                        max_backoff,
                        &|table, chunk| {
                            for observer in observers {
                                observer.on_flushed(table, chunk);
                            }
                        },
                    )
                    .await
            }
        };
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(err) => {
                self.drain_failures_total.fetch_add(1, Ordering::Relaxed);
                self.reconcile_project_pending_bytes();
                let retryable = is_retryable_clickhouse_insert_error(&err);
                tracing::error!(
                    error = %err,
                    retryable,
                    wal_disk_bytes = self.wal.buffered_bytes(),
                    "WAL drain to ClickHouse failed; remaining segments preserved on disk for retry"
                );
                if retryable {
                    let count = self
                        .consecutive_drain_failures
                        .fetch_add(1, Ordering::SeqCst)
                        .saturating_add(1);
                    if count >= FAILED_DRAINS_OF_BACKPRESSURE {
                        self.mark_backpressure().await;
                    }
                }
                return Err(err.into());
            }
        };

        let report = outcome.report;
        if report.flushed_records > 0 {
            self.flushed_records_total.fetch_add(
                u64::try_from(report.flushed_records).unwrap_or(0),
                Ordering::Relaxed,
            );
        }
        if report.dead_lettered_records > 0 {
            tracing::warn!(
                flushed_records = report.flushed_records,
                dead_lettered_records = report.dead_lettered_records,
                storage_refused_records = report.storage_refused_records,
                row_data_rejected_records = report.row_data_rejected_records,
                dead_letter_path = %self.wal.dead_letter_path().display(),
                "WAL drain dead-lettered permanently rejected ClickHouse records while continuing delivery"
            );
            self.record_lost(&report);
        }
        self.reconcile_project_pending_bytes();

        if let Some(err) = &outcome.first_held_error {
            self.drain_failures_total.fetch_add(1, Ordering::Relaxed);
            let retryable = is_retryable_clickhouse_insert_error(err);
            tracing::error!(
                error = %err,
                retryable,
                held_tables = ?outcome.held_tables,
                flushed_records = report.flushed_records,
                wal_disk_bytes = self.wal.buffered_bytes(),
                "WAL drain held failing ClickHouse tables for retry while draining healthy tables"
            );
            if report.flushed_records == 0 && retryable {
                let count = self
                    .consecutive_drain_failures
                    .fetch_add(1, Ordering::SeqCst)
                    .saturating_add(1);
                if count >= FAILED_DRAINS_OF_BACKPRESSURE {
                    self.mark_backpressure().await;
                }
            } else if report.flushed_records > 0 {
                self.consecutive_drain_failures.store(0, Ordering::Relaxed);
            }
        } else {
            self.consecutive_drain_failures.store(0, Ordering::Relaxed);
        }

        Ok(outcome)
    }

    fn should_drain_with_holds(&self, holds: &HashMap<WalRows, WalTableHold>) -> bool {
        if holds.is_empty() {
            return true;
        }
        let now = Instant::now();
        if holds.values().any(|hold| now >= hold.retry_after) {
            return true;
        }
        let committed = self.committed_tables_since_drain.lock();
        committed
            .iter()
            .any(|table| !holds.contains_key(&WalRows::of_now(table)))
    }

    /// Records dead-lettered telemetry metrics and reports storage-level refusals to the
    /// instance ingest-loss ledger. Row-data rejections (malformed or out-of-range values
    /// supplied by a sender) are counted under `row_data_rejected` and never mark the
    /// whole installation as not receiving telemetry.
    fn record_lost(&self, report: &WalFlushReport) {
        if report.row_data_rejected_records > 0 {
            telemetry_ingest::REJECTED_COUNT.add(
                report.row_data_rejected_records as f64,
                &[
                    ("telemetry.signal", "unknown"),
                    ("telemetry.surface", "fan-in"),
                    ("reason", "row_data_rejected"),
                ],
            );
        }
        if report.storage_refused_records > 0 {
            let batches = report.storage_refused_records;
            telemetry_ingest::REJECTED_COUNT.add(
                batches as f64,
                &[
                    ("telemetry.signal", "unknown"),
                    ("telemetry.surface", "fan-in"),
                    ("reason", "storage_refused"),
                ],
            );
            let received_at = report
                .storage_refused_since
                .or(report.dead_lettered_since)
                .map_or_else(Utc::now, DateTime::<Utc>::from);
            if let Some(sink) = self.loss_sink.read().clone() {
                sink.record_storage_refused(received_at, batches);
            }
        }
    }

    /// Convenience helper: flushes memory -> WAL and drains WAL -> ClickHouse.
    pub async fn flush_and_drain(
        &self,
        client: &ClickHouseClient,
    ) -> Result<usize, WalWriterError> {
        self.flush_all_to_wal().await?;
        self.drain_wal_to_clickhouse(client).await
    }

    /// [`Self::drain_wal_with_holds`], in which a panic is an error to try again after:
    /// what it stopped on stays in the log, and what comes after it is still taken in.
    async fn try_drain_with_holds(
        &self,
        client: &ClickHouseClient,
        holds: &mut HashMap<WalRows, WalTableHold>,
        base_backoff: Duration,
        max_backoff: Duration,
    ) -> Result<bool, String> {
        self.committed_tables_since_drain.lock().clear();
        self.past_days.begin_write();
        match caught(self.drain_wal_with_holds(client, holds, base_backoff, max_backoff)).await {
            Ok(Ok(outcome)) => Ok(outcome.first_held_error.is_none()),
            Ok(Err(err)) => Err(err.to_string()),
            Err(panicked) => Err(panicked.to_string()),
        }
    }

    /// Spawns a background flush task that periodically commits aged batches to WAL
    /// and drains WAL records to ClickHouse (with per-table exponential backoff on
    /// transient errors so healthy tables keep draining, #21747) until `shutdown` fires.
    pub fn spawn_background_flusher(
        self: &Arc<Self>,
        client: ClickHouseClient,
        mut shutdown: tokio::sync::watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        self.observe_own_metrics();
        let writer = Arc::clone(self);
        let notify = Arc::clone(&self.flush_notify);
        let interval_dur = self.config.flush_interval.max(Duration::from_millis(10));
        let base_backoff = self.config.retry_base_delay.max(Duration::from_millis(10));
        let max_backoff = self.config.retry_max_delay.max(base_backoff);
        tokio::spawn(essential("The writer of telemetry", async move {
            let mut ticker = tokio::time::interval(interval_dur);
            let mut table_holds: HashMap<WalRows, WalTableHold> = HashMap::new();
            let mut drain_failures: u32 = 0;
            let mut next_global_retry_at: Option<Instant> = None;

            loop {
                // Should the ticker come first, it writes these rows with the others.
                let rows_to_write = async {
                    notify.notified().await;
                    if let Some(next_write) = writer.past_days.next_write() {
                        tokio::time::sleep_until(next_write).await;
                    }
                };
                tokio::select! {
                    _ = ticker.tick() => {
                        if let Err(err) = writer.flush_expired_to_wal().await {
                            let stats = writer.stats();
                            tracing::warn!(
                                error = %err,
                                in_memory_bytes = stats.in_memory_bytes,
                                in_memory_rows = stats.in_memory_rows,
                                wal_disk_bytes = stats.wal_disk_bytes,
                                "Background WAL flusher failed to commit expired in-memory batches; batches retained in memory for retry"
                            );
                        }
                        if next_global_retry_at.is_none_or(|at| Instant::now() >= at)
                            && writer.should_drain_with_holds(&table_holds)
                        {
                            match writer
                                .try_drain_with_holds(&client, &mut table_holds, base_backoff, max_backoff)
                                .await
                            {
                                Ok(_) => {
                                    drain_failures = 0;
                                    next_global_retry_at = None;
                                }
                                Err(err) => {
                                    drain_failures = drain_failures.saturating_add(1);
                                    let backoff = compute_retry_backoff(
                                        base_backoff,
                                        max_backoff,
                                        drain_failures,
                                    );
                                    next_global_retry_at = Some(Instant::now() + backoff);
                                    tracing::error!(
                                        error = %err,
                                        consecutive_failures = drain_failures,
                                        retry_backoff_ms = backoff.as_millis() as u64,
                                        "Background ClickHouse WAL drain failed; backing off before retry"
                                    );
                                }
                            }
                        }
                    }
                    () = rows_to_write => {
                        if next_global_retry_at.is_none_or(|at| Instant::now() >= at)
                            && writer.should_drain_with_holds(&table_holds)
                        {
                            match writer
                                .try_drain_with_holds(&client, &mut table_holds, base_backoff, max_backoff)
                                .await
                            {
                                Ok(_) => {
                                    drain_failures = 0;
                                    next_global_retry_at = None;
                                }
                                Err(err) => {
                                    drain_failures = drain_failures.saturating_add(1);
                                    let backoff = compute_retry_backoff(
                                        base_backoff,
                                        max_backoff,
                                        drain_failures,
                                    );
                                    next_global_retry_at = Some(Instant::now() + backoff);
                                    tracing::error!(
                                        error = %err,
                                        consecutive_failures = drain_failures,
                                        retry_backoff_ms = backoff.as_millis() as u64,
                                        "Notified ClickHouse WAL drain failed; backing off before retry"
                                    );
                                }
                            }
                        }
                    }
                    _ = shutdown.changed() => {
                        if *shutdown.borrow() {
                            if let Err(err) = writer.flush_all_to_wal().await {
                                tracing::error!(
                                    error = %err,
                                    "Shutdown WAL flush failed to commit remaining in-memory batches"
                                );
                            }
                            let mut shutdown_holds = HashMap::new();
                            let drain_ok = match writer
                                .try_drain_with_holds(
                                    &client,
                                    &mut shutdown_holds,
                                    Duration::ZERO,
                                    Duration::ZERO,
                                )
                                .await
                            {
                                Ok(all_flushed) => all_flushed,
                                Err(err) => {
                                    tracing::error!(
                                        error = %err,
                                        wal_disk_bytes = writer.wal().buffered_bytes(),
                                        "Shutdown ClickHouse WAL drain failed; un-drained segments remain on disk for next boot"
                                    );
                                    false
                                }
                            };
                            if !drain_ok {
                                // What ClickHouse did not take goes to another replica, whose
                                // log keeps it, where this process's disk may go with it.
                                match writer.hand_off_wal().await {
                                    Ok(0) => {}
                                    Ok(records) => tracing::info!(
                                        records,
                                        "Shutdown handed the telemetry WAL ClickHouse did not take to another replica, which writes it to ClickHouse"
                                    ),
                                    Err(err) => tracing::error!(
                                        error = %err,
                                        wal_disk_bytes = writer.wal().buffered_bytes(),
                                        "Shutdown could not hand the telemetry WAL to another replica; what is left stays on this disk"
                                    ),
                                }
                            }
                            break;
                        }
                    }
                }
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_db_ch::ClickHouseConfig;
    use std::sync::atomic::AtomicBool;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test(start_paused = true)]
    async fn the_rows_of_a_request_wait_for_those_of_others(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let mut config = WalBatcherConfig::new(WalConfig::new(dir.path().to_path_buf()));
        config.max_in_memory_bytes = 1_000;
        let cache = Arc::new(LocalCacheBackend::new(8));
        let pressure = Arc::new(TelemetryInsertBackpressure::new(cache));
        let writer = WalBatchWriter::open(config)?.with_backpressure(Arc::clone(&pressure));
        // What one project may have, and what another needs for a very large record.
        let of_a_shop = writer.room_for_rows("shop", 5_000).await?;
        assert_eq!(of_a_shop.bytes(), 750);
        let of_a_bank = writer.room_for_rows("bank", 600).await?;
        assert_eq!(of_a_bank.bytes(), 600);
        for project in ["shop", "bank"] {
            let Err(WalWriterError::Backpressure {
                status_code,
                message,
            }) = writer.room_for_rows(project, 1).await
            else {
                return Err(format!("there was room for {project}").into());
            };
            assert_eq!(status_code, 503);
            assert!(message.contains("again in a few seconds"), "{message}");
        }
        assert_eq!(writer.stats().backpressure_rejections_total, 2);
        // ClickHouse has nothing to do with it.
        assert!(!pressure.is_active().await);
        drop(of_a_shop);
        assert_eq!(writer.room_for_rows("shop", 750).await?.bytes(), 750);
        drop(of_a_bank);
        Ok(())
    }

    #[tokio::test]
    async fn non_durable_batching_backpressure_and_background_flusher_lifecycle(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let mut cfg = WalBatcherConfig::new(WalConfig::new(dir.path().to_path_buf()));
        cfg.durable_commit_on_accept = false;
        cfg.max_batch_rows = 3;
        cfg.max_batch_bytes = 512;
        cfg.max_in_memory_bytes = 200;
        cfg.flush_interval = Duration::from_millis(25);
        cfg.retry_base_delay = Duration::from_millis(10);
        cfg.retry_max_delay = Duration::from_millis(40);

        let writer = Arc::new(WalBatchWriter::open(cfg)?);

        // 1. Buffer 1 row below threshold -> staged in memory (returns 0 committed).
        let r1 = writer
            .commit_request_batches_for_project(
                "proj-1",
                vec![("LogItemV3".to_string(), b"{\"id\":1}\n".to_vec(), 1)],
            )
            .await?;
        assert_eq!(r1, 0);
        assert!(writer.stats().in_memory_bytes > 0);

        // 2. Oversized batch exceeds max_in_memory_bytes -> Backpressure error.
        let bp = writer
            .commit_request_batches_for_project(
                "proj-1",
                vec![("LogItemV3".to_string(), vec![b'x'; 250], 1)],
            )
            .await;
        assert!(matches!(bp, Err(WalWriterError::Backpressure { .. })));

        // 3. Second batch pushes LogItemV3 to max_batch_rows (3) + adds a second table ->
        //    triggers PlannedBatchCommit combining prefix + incoming atomically.
        let r2 = writer
            .commit_request_batches_for_project(
                "proj-1",
                vec![
                    (
                        "LogItemV3".to_string(),
                        b"{\"id\":2}\n{\"id\":3}\n".to_vec(),
                        2,
                    ),
                    ("SpanItemV3".to_string(), b"{\"s\":1}\n".to_vec(), 1),
                ],
            )
            .await?;
        assert_eq!(r2, 2);
        assert_eq!(writer.stats().in_memory_bytes, 0);
        assert!(writer.wal().buffered_bytes() > 0);

        // 4. enqueue_raw_lines: empty is no-op, oversized hits backpressure.
        assert_eq!(writer.enqueue_raw_lines("LogItemV3", b"", 0).await?, 0);
        assert!(matches!(
            writer
                .enqueue_raw_lines("LogItemV3", &vec![b'a'; 250], 1)
                .await,
            Err(WalWriterError::Backpressure { .. })
        ));

        // 5. Background flusher drains against unreachable ClickHouse (exercises tick + notify
        //    retry backoff + graceful shutdown flush & drain error path).
        let dead_ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:9"))?;
        let (tx, rx) = tokio::sync::watch::channel(false);
        let handle = Arc::clone(&writer).spawn_background_flusher(dead_ch, rx);
        let _ = writer
            .commit_request_batches_for_project(
                "proj-1",
                vec![("LogItemV3".to_string(), b"{\"id\":4}\n".to_vec(), 1)],
            )
            .await?;
        tokio::time::sleep(Duration::from_millis(90)).await;
        let _ = tx.send(true);
        handle.await?;
        assert!(writer.wal().buffered_bytes() > 0);
        Ok(())
    }

    /// What fails a write once may be over a moment later: only the second failure in a row says
    /// that ClickHouse pushes back. No request is refused for either: the rows wait on the disk
    /// (#19305).
    #[tokio::test]
    async fn clickhouse_pushes_back_from_the_second_failed_write_in_a_row_on(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (dir, cache) = (tempfile::tempdir()?, Arc::new(LocalCacheBackend::new(8)));
        let pressure = Arc::new(TelemetryInsertBackpressure::new(cache));
        let writer = WalBatchWriter::open(WalBatcherConfig::new(WalConfig::new(dir.path())))?
            .with_backpressure(Arc::clone(&pressure));
        writer
            .enqueue_rows("LogItemV3", &[serde_json::json!({ "body": "a line" })])
            .await?;
        writer.flush_all_to_wal().await?;
        let away = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:9"))?;
        for is_marked in [false, true] {
            assert!(writer.drain_wal_to_clickhouse(&away).await.is_err());
            assert_eq!(pressure.is_active().await, is_marked);
        }
        let stats = writer.stats();
        let counted = (
            stats.drain_failures_total,
            stats.backpressure_rejections_total,
        );
        assert_eq!(counted, (2, 0));

        // restore_batch merges into an Occupied slot, preserving the earlier created_at and prepending bytes.
        let mut state = BatcherState {
            tables: HashMap::new(),
            in_memory_bytes: 0,
        };
        let older = Instant::now();
        let newer = older + Duration::from_secs(5);
        restore_batch(
            &mut state,
            "LogItemV3".to_string(),
            TableBatch {
                rows: 1,
                ndjson: b"{\"second\":2}\n".to_vec(),
                created_at: newer,
            },
        );
        restore_batch(
            &mut state,
            "LogItemV3".to_string(),
            TableBatch {
                rows: 2,
                ndjson: b"{\"first\":1}\n".to_vec(),
                created_at: older,
            },
        );
        restore_batch(
            &mut state,
            "LogItemV3".to_string(),
            TableBatch {
                rows: 0,
                ndjson: Vec::new(),
                created_at: older,
            },
        );
        let merged = state
            .tables
            .get("LogItemV3")
            .ok_or("missing restored batch")?;
        assert_eq!(merged.rows, 3);
        assert_eq!(merged.ndjson, b"{\"first\":1}\n{\"second\":2}\n");
        assert_eq!(merged.created_at, older);
        assert_eq!(state.in_memory_bytes, merged.ndjson.len());
        Ok(())
    }

    /// `#21747`: while ClickHouse refuses one table (`LogItemV3` Code 252) and that table is in
    /// backoff, the background flusher still drains healthy tables (`SpanItemV3`) immediately on
    /// notification and later drains `LogItemV3` once it heals.
    #[tokio::test]
    async fn background_flusher_drains_healthy_tables_while_one_table_is_held(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let refuse_logs = Arc::new(AtomicBool::new(true));
        let flushed_spans = Arc::new(AtomicU64::new(0));
        let flushed_logs = Arc::new(AtomicU64::new(0));

        let refuse_srv = Arc::clone(&refuse_logs);
        let spans_srv = Arc::clone(&flushed_spans);
        let logs_srv = Arc::clone(&flushed_logs);
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let refuse_c = Arc::clone(&refuse_srv);
                let spans_c = Arc::clone(&spans_srv);
                let logs_c = Arc::clone(&logs_srv);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 32 * 1024];
                    let Ok(n) = sock.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let (status, body) = if req.contains("LogItemV3") {
                        if refuse_c.load(Ordering::SeqCst) {
                            (
                                "500 Internal Server Error",
                                "Code: 252. DB::Exception: Too many parts. (TOO_MANY_PARTS)",
                            )
                        } else {
                            logs_c.fetch_add(1, Ordering::SeqCst);
                            ("200 OK", "")
                        }
                    } else {
                        if req.contains("SpanItemV3") {
                            spans_c.fetch_add(1, Ordering::SeqCst);
                        }
                        ("200 OK", "")
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let dir = tempfile::tempdir()?;
        let mut cfg = WalBatcherConfig::new(WalConfig::new(dir.path().to_path_buf()));
        cfg.flush_interval = Duration::from_millis(25);
        cfg.retry_base_delay = Duration::from_millis(120);
        cfg.retry_max_delay = Duration::from_millis(250);

        let writer = Arc::new(WalBatchWriter::open(cfg)?);
        let ch = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;
        let (tx, rx) = tokio::sync::watch::channel(false);
        let handle = Arc::clone(&writer).spawn_background_flusher(ch, rx);

        // First commit LogItemV3 (which hits 252 and enters per-table backoff).
        writer
            .commit_request_batches_for_project(
                "proj-a",
                vec![("LogItemV3".to_string(), b"{\"log\":1}\n".to_vec(), 1)],
            )
            .await?;
        tokio::time::sleep(Duration::from_millis(40)).await;

        // Now commit SpanItemV3 while LogItemV3 is held: SpanItemV3 must flush immediately.
        writer
            .commit_request_batches_for_project(
                "proj-b",
                vec![("SpanItemV3".to_string(), b"{\"span\":1}\n".to_vec(), 1)],
            )
            .await?;
        let mut span_delivered = false;
        for _ in 0..40 {
            if flushed_spans.load(Ordering::SeqCst) >= 1 {
                span_delivered = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(
            span_delivered,
            "SpanItemV3 must drain while LogItemV3 is returning 252"
        );
        assert_eq!(flushed_logs.load(Ordering::SeqCst), 0);

        // Heal LogItemV3 and confirm it drains once its per-table backoff elapses.
        refuse_logs.store(false, Ordering::SeqCst);
        let mut log_delivered = false;
        for _ in 0..60 {
            if flushed_logs.load(Ordering::SeqCst) >= 1 {
                log_delivered = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(log_delivered, "LogItemV3 must drain after ClickHouse heals");

        let _ = tx.send(true);
        handle.await?;
        server.abort();
        Ok(())
    }
}
