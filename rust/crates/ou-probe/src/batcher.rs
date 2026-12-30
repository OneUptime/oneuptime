//! Client-side monitor response batcher matching `packages/Probe/Utils/Monitors/ProbeResponseBatcher.ts`.
//!
//! Coalesces completed `ProbeMonitorResponse` items into `POST /probe/response/ingest-batch`
//! requests with:
//! - Count (`PROBE_INGEST_BATCH_SIZE`) and byte (`10 MiB`) limits per batch
//! - Periodic flush interval (`PROBE_INGEST_FLUSH_INTERVAL_MS`) + explicit graceful `flush()`
//! - Bounded queue (`PROBE_INGEST_MAX_QUEUE_SIZE`, and 256 MB) shedding excess items to cap RSS
//! - Retry with `Retry-After` + exponential backoff on `408`, `429`, `503`, `5xx`, and transport errors
//! - What OneUptime does not take after that waits in the queue until it does (`waiting`)
//! - Automatic single-item split to `/probe/response/ingest` on `400` or `413` when `batch.len() > 1`
//! - Rolling-upgrade fallback to `/probe/response/ingest` for 5 minutes on `404` or `405`

use crate::client::{ProbeApiClient, ProbeClientError};
use crate::config::ProbeConfig;
use crate::wire::ProbeMonitorResponse;
use futures::stream::{self, StreamExt};
use http::StatusCode;
use ou_runtime::app_metrics::{probe, Metric};
use ou_runtime::faults::essential;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::{oneshot, Notify, Semaphore};

mod waiting;

/// Maximum estimated JSON bytes per batch (`10 MiB`, matching `DEFAULT_MAX_BATCH_BYTES`).
pub const DEFAULT_MAX_BATCH_BYTES: usize = 10 * 1024 * 1024;
/// The most bytes of results that wait at the same time (`256 MiB`).
pub(crate) const MAX_QUEUED_BYTES: usize = 256 * 1024 * 1024;
/// Default maximum retries per batch/item (`3`).
pub const DEFAULT_MAX_RETRIES: u32 = 3;
/// Default base exponential retry delay (`250ms`).
pub const DEFAULT_BASE_RETRY_DELAY: Duration = Duration::from_millis(250);
/// Default maximum retry backoff delay (`10s`).
pub const DEFAULT_MAX_RETRY_DELAY: Duration = Duration::from_secs(10);
/// Default rolling-upgrade fallback TTL when `/ingest-batch` returns 404/405 (`5m`).
pub const DEFAULT_BATCH_FALLBACK_TTL: Duration = Duration::from_secs(5 * 60);
/// Default concurrency when falling back to single-item delivery (`10`).
pub const DEFAULT_FALLBACK_CONCURRENCY: usize = 10;
/// Default maximum concurrent batch flushes (`4`).
pub const DEFAULT_MAX_CONCURRENT_FLUSHES: usize = 4;

const BATCH_UNSUPPORTED_WARNING: &str =
    "ingest-batch unsupported by control plane; falling back to /probe/response/ingest";
const BATCH_SPLIT_WARNING: &str =
    "batch rejected with 400/413; splitting and delivering items individually";

/// Configuration knobs for `ProbeResponseBatcher`.
#[derive(Debug, Clone)]
pub struct BatcherConfig {
    /// Maximum items per batch (`1..=200`).
    pub batch_size: usize,
    /// Periodic flush delay (`0` flushes immediately).
    pub flush_interval: Duration,
    /// Hard queue ceiling (`1..=50_000`).
    pub max_queue_size: usize,
    /// Hard ceiling of the serialized bytes in the queue. One result may wait whatever its size.
    pub max_queued_bytes: usize,
    /// Hard serialized byte ceiling per batch.
    pub max_batch_bytes: usize,
    /// Maximum retries after initial attempt.
    pub max_retries: u32,
    /// Initial retry backoff delay.
    pub base_retry_delay: Duration,
    /// Maximum retry delay (including `Retry-After`).
    pub max_retry_delay: Duration,
    /// Duration to bypass `/ingest-batch` after receiving 404/405.
    pub batch_fallback_ttl: Duration,
    /// Parallelism for single-item `/ingest` fallback.
    pub fallback_concurrency: usize,
    /// Maximum simultaneous in-flight batch POSTs.
    pub max_concurrent_flushes: usize,
}

impl BatcherConfig {
    /// Builds a `BatcherConfig` from `ProbeConfig`.
    pub fn from_probe_config(cfg: &ProbeConfig) -> Self {
        Self {
            batch_size: cfg.ingest_batch_size.clamp(1, 200),
            flush_interval: Duration::from_millis(cfg.ingest_flush_interval_ms),
            max_queue_size: cfg.ingest_max_queue_size.max(1),
            max_queued_bytes: MAX_QUEUED_BYTES,
            max_batch_bytes: DEFAULT_MAX_BATCH_BYTES,
            max_retries: DEFAULT_MAX_RETRIES,
            base_retry_delay: DEFAULT_BASE_RETRY_DELAY,
            max_retry_delay: DEFAULT_MAX_RETRY_DELAY,
            batch_fallback_ttl: DEFAULT_BATCH_FALLBACK_TTL,
            fallback_concurrency: DEFAULT_FALLBACK_CONCURRENCY,
            max_concurrent_flushes: DEFAULT_MAX_CONCURRENT_FLUSHES,
        }
    }
}

/// Errors returned to callers awaiting `ProbeResponseBatcher::enqueue`.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum BatcherError {
    /// Queue was full; item was rejected to keep memory bounded.
    #[error("reporting check of {what} step {step_id} failed: probe ingest buffer is full ({pending} pending responses, {pending_mb} MB)")]
    QueueFull {
        /// Human-readable monitor description.
        what: String,
        /// Monitor step ID.
        step_id: String,
        /// How many responses wait.
        pending: usize,
        /// Their size.
        pending_mb: usize,
    },
    /// Batch or single-item delivery failed after exhausting retries.
    #[error("reporting check of {what} step {step_id} to OneUptime failed: {reason}")]
    DeliveryFailed {
        /// Human-readable monitor description.
        what: String,
        /// Monitor step ID.
        step_id: String,
        /// Scrubbed error reason (never carries `probeKey`).
        reason: String,
    },
}

/// The metrics a batcher of results records as it sends them
/// (`ProbeResponseBatcher.recordBatchDelivery` and `recordDropped`).
#[derive(Debug)]
pub(crate) struct BatchMetrics {
    count: &'static Metric,
    duration: &'static Metric,
    size: &'static Metric,
    bytes: &'static Metric,
    dropped: &'static Metric,
    queue_size: &'static Metric,
    queue_bytes: &'static Metric,
}

/// The metrics of the batches of monitor check results.
pub(crate) static MONITOR_BATCHES: BatchMetrics = BatchMetrics {
    count: &probe::INGEST_BATCH_COUNT,
    duration: &probe::INGEST_BATCH_DURATION,
    size: &probe::INGEST_BATCH_SIZE,
    bytes: &probe::INGEST_BATCH_BYTES,
    dropped: &probe::INGEST_DROPPED_COUNT,
    queue_size: &probe::INGEST_QUEUE_SIZE,
    queue_bytes: &probe::INGEST_QUEUE_BYTES,
};

/// The metrics of the batches of network device poll results.
pub(crate) static NETWORK_DEVICE_BATCHES: BatchMetrics = BatchMetrics {
    count: &probe::NETWORK_DEVICE_INGEST_BATCH_COUNT,
    duration: &probe::NETWORK_DEVICE_INGEST_BATCH_DURATION,
    size: &probe::NETWORK_DEVICE_INGEST_BATCH_SIZE,
    bytes: &probe::NETWORK_DEVICE_INGEST_BATCH_BYTES,
    dropped: &probe::NETWORK_DEVICE_INGEST_DROPPED_COUNT,
    queue_size: &probe::NETWORK_DEVICE_INGEST_QUEUE_SIZE,
    queue_bytes: &probe::NETWORK_DEVICE_INGEST_QUEUE_BYTES,
};

impl BatchMetrics {
    /// A batch sent, as `outcome` says: `success`, `fallback` (sent one result at a time)
    /// or `error`.
    pub(crate) fn delivered(
        &'static self,
        outcome: &str,
        results: usize,
        bytes: usize,
        took: Duration,
    ) {
        let attributes = [("outcome", outcome)];
        self.count.add(1.0, &attributes);
        self.duration
            .record(took.as_secs_f64() * 1000.0, &attributes);
        self.size.record(results as f64, &attributes);
        if bytes > 0 {
            self.bytes.add(bytes as f64, &attributes);
        }
    }

    /// Results refused (`queue_full`) or never delivered (`delivery_failed`).
    pub(crate) fn dropped(&'static self, results: usize, reason: &str) {
        if results > 0 {
            self.dropped.add(results as f64, &[("reason", reason)]);
        }
    }

    /// Reads the results waiting now, and their bytes, with `read` each time the metrics
    /// are sent.
    pub(crate) fn observe_queue(
        &'static self,
        read: impl Fn() -> Option<(usize, usize)> + Send + Sync + Clone + 'static,
    ) {
        let read_size = read.clone();
        self.queue_size.observe(move || {
            read_size()
                .map(|(size, _)| vec![(size as f64, Vec::new())])
                .unwrap_or_default()
        });
        self.queue_bytes.observe(move || {
            read()
                .map(|(_, bytes)| vec![(bytes as f64, Vec::new())])
                .unwrap_or_default()
        });
    }
}

struct QueuedItem {
    response: ProbeMonitorResponse,
    what: String,
    estimated_bytes: usize,
    /// Tells the check what became of its result. None once the result waits for OneUptime: its
    /// check does not wait with it.
    tx: Option<oneshot::Sender<Result<(), BatcherError>>>,
    /// Which one it is of all that were handed in.
    number: u64,
    /// Until when it may wait for OneUptime.
    waits_until: Instant,
    /// How often OneUptime failed on it while it took other things, and when it failed last.
    failures: u32,
    failed_at: Option<Instant>,
}

#[derive(Default)]
struct QueueState {
    items: VecDeque<QueuedItem>,
    queued_bytes: usize,
    batch_unsupported_until: Option<Instant>,
    in_flight: usize,
    /// How many results were handed in.
    handed_in: u64,
    /// The number of the newest result of each step, of those handed in since nothing waited.
    newest: HashMap<waiting::Step, u64>,
    /// While OneUptime takes no results.
    outage: Option<waiting::Outage>,
    /// The probe stops: what OneUptime does not take now is lost.
    is_stopping: bool,
    lost_at_the_end: usize,
}

impl QueueState {
    /// Takes the next batch off the queue: at least one item, then more while the
    /// batch stays within the item and byte caps.
    fn next_batch(&mut self, config: &BatcherConfig) -> Vec<QueuedItem> {
        // A zero batch size would never take anything and strand every caller.
        let max_items = config.batch_size.max(1);
        let mut batch: Vec<QueuedItem> = Vec::new();
        let mut batch_bytes = 0usize;
        while batch.len() < max_items {
            let fits = |front: &mut QueuedItem| {
                batch.is_empty()
                    || batch_bytes.saturating_add(front.estimated_bytes) <= config.max_batch_bytes
            };
            let Some(item) = self.items.pop_front_if(fits) else {
                break;
            };
            batch_bytes = batch_bytes.saturating_add(item.estimated_bytes);
            self.queued_bytes = self.queued_bytes.saturating_sub(item.estimated_bytes);
            batch.push(item);
        }
        if !batch.is_empty() {
            self.in_flight = self.in_flight.saturating_add(1);
        }
        batch
    }
}

/// Thread-safe, memory-bounded response batcher for `ProbeMonitorResponse`.
#[derive(Clone)]
pub struct ProbeResponseBatcher {
    client: ProbeApiClient,
    config: BatcherConfig,
    state: Arc<Mutex<QueueState>>,
    flush_sem: Arc<Semaphore>,
    drain_done: Arc<Notify>,
    dropped_count: Arc<AtomicU64>,
    batches_delivered: Arc<AtomicU64>,
    fallback_deliveries: Arc<AtomicU64>,
}

impl std::fmt::Debug for ProbeResponseBatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeResponseBatcher")
            .field("config", &self.config)
            .field("pending", &self.pending_count())
            .field("dropped_count", &self.dropped_count())
            .finish()
    }
}

impl ProbeResponseBatcher {
    /// Creates a new `ProbeResponseBatcher` backed by `client`.
    pub fn new(client: ProbeApiClient, config: BatcherConfig) -> Self {
        let max_flushes = config.max_concurrent_flushes.max(1);
        let state = Arc::new(Mutex::new(QueueState::default()));
        let queue = Arc::downgrade(&state);
        MONITOR_BATCHES.observe_queue(move || {
            queue.upgrade().map(|state| {
                let state = state.lock();
                (state.items.len(), state.queued_bytes)
            })
        });
        Self {
            client,
            config,
            state,
            flush_sem: Arc::new(Semaphore::new(max_flushes)),
            drain_done: Arc::new(Notify::new()),
            dropped_count: Arc::new(AtomicU64::new(0)),
            batches_delivered: Arc::new(AtomicU64::new(0)),
            fallback_deliveries: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Number of responses currently queued awaiting dispatch.
    pub fn pending_count(&self) -> usize {
        self.state.lock().items.len()
    }

    /// Cumulative number of dropped responses (queue full + delivery failure).
    pub fn dropped_count(&self) -> u64 {
        self.dropped_count.load(Ordering::Relaxed)
    }

    /// Returns `true` if `/probe/response/ingest-batch` is currently bypassed due to 404/405.
    pub fn is_batch_fallback_active(&self) -> bool {
        let guard = self.state.lock();
        guard
            .batch_unsupported_until
            .is_some_and(|until| Instant::now() < until)
    }

    /// Enqueues a single `ProbeMonitorResponse` and resolves when its batch settles.
    pub async fn enqueue(
        &self,
        response: ProbeMonitorResponse,
        what: impl Into<String>,
    ) -> Result<(), BatcherError> {
        self.enqueue_until_due_again(response, what, None).await
    }

    /// The same for a monitor that is due again after `due_again_in`. That long its result waits
    /// at most while OneUptime cannot take it. The check does not wait for that: it gets its
    /// `Ok` as soon as its result waits.
    pub(crate) async fn enqueue_until_due_again(
        &self,
        response: ProbeMonitorResponse,
        what: impl Into<String>,
        due_again_in: Option<Duration>,
    ) -> Result<(), BatcherError> {
        let what_str = what.into();
        let step_id = response.monitor_step_id.as_str().to_string();
        let estimated_bytes = serde_json::to_vec(&response)
            .map(|v| v.len())
            .unwrap_or(512);

        let (tx, rx) = oneshot::channel();
        let trigger_now;
        let spawn_timer;

        {
            let mut guard = self.state.lock();
            if guard.is_unreachable() && response.is_online == Some(false) {
                // Probe cannot reach OneUptime at the transport layer: drop failed checks
                // measured during the probe's own network outage so private targets are not
                // falsely flipped offline when connectivity returns (#21663).
                self.dropped_count.fetch_add(1, Ordering::Relaxed);
                MONITOR_BATCHES.dropped(1, "probe_offline");
                return Ok(());
            }
            let pending = guard.items.len();
            if !guard.has_room_for(estimated_bytes, &self.config) {
                self.dropped_count.fetch_add(1, Ordering::Relaxed);
                MONITOR_BATCHES.dropped(1, "queue_full");
                return Err(BatcherError::QueueFull {
                    what: what_str,
                    step_id,
                    pending,
                    pending_mb: guard.queued_bytes / (1024 * 1024),
                });
            }
            let was_empty = guard.items.is_empty();
            let is_away = guard.is_away();
            guard.handed_in += 1;
            let number = guard.handed_in;
            guard.newest.insert(waiting::step_of(&response), number);
            guard.push(QueuedItem {
                response,
                what: what_str,
                estimated_bytes,
                tx: (!is_away).then_some(tx),
                number,
                waits_until: waiting::waits_until(due_again_in),
                failures: 0,
                failed_at: None,
            });
            if is_away {
                return Ok(());
            }
            trigger_now = self.config.flush_interval.is_zero()
                || guard.items.len() >= self.config.batch_size
                || guard.queued_bytes >= self.config.max_batch_bytes;
            spawn_timer = !trigger_now && was_empty;
        }

        if trigger_now {
            self.spawn_drain();
        } else if spawn_timer {
            let this = self.clone();
            let interval = self.config.flush_interval;
            tokio::spawn(async move {
                tokio::time::sleep(interval).await;
                this.spawn_drain();
            });
        }

        match rx.await {
            Ok(res) => res,
            Err(_) => Err(BatcherError::DeliveryFailed {
                what: "monitor".to_string(),
                step_id,
                reason: "batcher channel closed".to_string(),
            }),
        }
    }

    /// Forces every queued item to be flushed and waits until all in-flight batches finish: the
    /// probe stops, so what OneUptime does not take now is lost.
    pub async fn flush(&self) {
        self.state.lock().is_stopping = true;
        loop {
            // Created before the state is read, so a drain that finishes in between
            // still wakes it (`notify_waiters` reaches every created `Notified`).
            let notified = self.drain_done.notified();
            let has_items = {
                let mut guard = self.state.lock();
                if guard.items.is_empty() && guard.in_flight == 0 {
                    guard.is_stopping = false;
                    let lost = std::mem::take(&mut guard.lost_at_the_end);
                    drop(guard);
                    waiting::say_lost_at_the_end(lost);
                    return;
                }
                !guard.items.is_empty()
            };
            if has_items {
                self.spawn_drain();
            }
            notified.await;
        }
    }

    /// The batch that goes next. None goes while OneUptime takes no results.
    fn slice_next_batch(&self) -> Vec<QueuedItem> {
        let mut guard = self.state.lock();
        if guard.is_away() {
            return Vec::new();
        }
        guard.next_batch(&self.config)
    }

    fn spawn_drain(&self) {
        while let Ok(permit) = self.flush_sem.clone().try_acquire_owned() {
            let batch = self.slice_next_batch();
            if batch.is_empty() {
                drop(permit);
                break;
            }
            let this = self.clone();
            tokio::spawn(essential("The report of the checks", async move {
                this.deliver_batch(batch).await;
                drop(permit);
                this.batch_ended();
            }));
        }
    }

    /// After a batch the next ones go, or whoever waits for the last one is told.
    fn batch_ended(&self) {
        let should_continue = {
            let mut guard = self.state.lock();
            guard.in_flight = guard.in_flight.saturating_sub(1);
            let remaining = !guard.items.is_empty();
            if !remaining && guard.in_flight == 0 {
                guard.newest.clear();
            }
            remaining
        };
        if should_continue {
            self.spawn_drain();
        } else {
            self.drain_done.notify_waiters();
        }
    }

    /// How often what was not taken is sent again at once. Not while OneUptime takes no results:
    /// it is asked again in a while then.
    fn retries(&self) -> u32 {
        if self.state.lock().outage.is_some() {
            0
        } else {
            self.config.max_retries
        }
    }

    async fn deliver_batch(&self, batch: Vec<QueuedItem>) {
        let started = Instant::now();
        let results = batch.len();
        let bytes: usize = batch.iter().map(|item| item.estimated_bytes).sum();
        let delivered =
            |outcome: &str| MONITOR_BATCHES.delivered(outcome, results, bytes, started.elapsed());
        if self.is_batch_fallback_active() || batch.iter().any(QueuedItem::is_on_its_last_try) {
            self.deliver_items_individually(batch).await;
            self.fallback_deliveries.fetch_add(1, Ordering::Relaxed);
            delivered("fallback");
            return;
        }

        let responses: Vec<ProbeMonitorResponse> =
            batch.iter().map(|i| i.response.clone()).collect();

        let retries = self.retries();
        for attempt in 0..=retries {
            match self.client.ingest_response_batch(&responses).await {
                Ok(()) => {
                    self.batches_delivered.fetch_add(1, Ordering::Relaxed);
                    delivered("success");
                    self.note_taken();
                    for mut item in batch {
                        item.settle(Ok(()));
                    }
                    return;
                }
                Err(ProbeClientError::HttpStatus { status, .. })
                    if status == StatusCode::NOT_FOUND
                        || status == StatusCode::METHOD_NOT_ALLOWED =>
                {
                    {
                        let mut guard = self.state.lock();
                        guard.batch_unsupported_until =
                            Some(Instant::now() + self.config.batch_fallback_ttl);
                    }
                    tracing::warn!(%status, "{BATCH_UNSUPPORTED_WARNING}");
                    self.deliver_items_individually(batch).await;
                    self.fallback_deliveries.fetch_add(1, Ordering::Relaxed);
                    delivered("fallback");
                    return;
                }
                Err(ProbeClientError::HttpStatus { status, .. })
                    if (status == StatusCode::BAD_REQUEST
                        || status == StatusCode::PAYLOAD_TOO_LARGE)
                        && batch.len() > 1 =>
                {
                    tracing::warn!(%status, batch_len = batch.len(), "{BATCH_SPLIT_WARNING}");
                    self.deliver_items_individually(batch).await;
                    self.fallback_deliveries.fetch_add(1, Ordering::Relaxed);
                    delivered("fallback");
                    return;
                }
                Err(err) if is_retryable_client_error(&err) && attempt < retries => {
                    let delay = compute_retry_delay(&self.config, attempt, retry_after_of(&err));
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                }
                Err(err) => {
                    delivered("error");
                    self.not_taken(batch, &err);
                    return;
                }
            }
        }
    }

    async fn deliver_items_individually(&self, batch: Vec<QueuedItem>) {
        let concurrency = self.config.fallback_concurrency.max(1);
        stream::iter(batch)
            .for_each_concurrent(concurrency, |item| async move {
                self.deliver_single_item(item).await;
            })
            .await;
    }

    async fn deliver_single_item(&self, mut item: QueuedItem) {
        let retries = self.retries();
        for attempt in 0..=retries {
            match self.client.ingest_single_response(&item.response).await {
                Ok(()) => {
                    self.note_taken();
                    item.settle(Ok(()));
                    return;
                }
                Err(err) if is_retryable_client_error(&err) && attempt < retries => {
                    let delay = compute_retry_delay(&self.config, attempt, retry_after_of(&err));
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                }
                Err(err) => {
                    self.not_taken(vec![item], &err);
                    return;
                }
            }
        }
    }

    /// Sends the `result` of a monitor's test, for which somebody waits, and sends it again when
    /// OneUptime does not take it. No later result makes up for a lost one, as with a check: so it
    /// is sent once more than that of a check, after longer waits, in which OneUptime may restart.
    pub(crate) async fn send_test_result(
        &self,
        test_id: &str,
        result: &ProbeMonitorResponse,
    ) -> Result<(), ProbeClientError> {
        let mut attempt = 0;
        loop {
            let sent = self.client.ingest_monitor_test_response(test_id, result);
            match sent.await {
                Err(err)
                    if is_retryable_client_error(&err) && attempt <= self.config.max_retries =>
                {
                    let retry_after = retry_after_of(&err);
                    let delay = compute_retry_delay(&self.config, attempt + 2, retry_after);
                    tokio::time::sleep(delay).await;
                    attempt += 1;
                }
                ended => return ended,
            }
        }
    }
}

/// Returns `true` for transient errors that merit retry (`408`, `429`, `503`, `5xx`, transport).
pub fn is_retryable_client_error(err: &ProbeClientError) -> bool {
    match err {
        ProbeClientError::Transport(_) | ProbeClientError::NotDelivered(_) => true,
        ProbeClientError::HttpStatus { status, .. } => {
            *status == StatusCode::REQUEST_TIMEOUT
                || *status == StatusCode::TOO_MANY_REQUESTS
                || *status == StatusCode::SERVICE_UNAVAILABLE
                || status.is_server_error()
        }
        ProbeClientError::Config(_) | ProbeClientError::Json(_) | ProbeClientError::Panicked(_) => {
            false
        }
    }
}

fn retry_after_of(err: &ProbeClientError) -> Option<Duration> {
    match err {
        ProbeClientError::HttpStatus { retry_after, .. } => *retry_after,
        _ => None,
    }
}

fn compute_retry_delay(
    cfg: &BatcherConfig,
    attempt: u32,
    retry_after: Option<Duration>,
) -> Duration {
    if let Some(ra) = retry_after {
        return ra.min(cfg.max_retry_delay);
    }
    let factor = 1u32.checked_shl(attempt.min(16)).unwrap_or(u32::MAX);
    cfg.base_retry_delay
        .saturating_mul(factor)
        .min(cfg.max_retry_delay)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{capture_logs, joined, probe_client, serve};
    use axum::http::HeaderMap;
    use axum::{
        extract::State,
        http::{header, HeaderValue},
        response::IntoResponse,
        routing::post,
        Json, Router,
    };
    use ou_config::EnvSource;
    use serde_json::{json, Value};
    use std::sync::atomic::AtomicUsize;

    impl ProbeResponseBatcher {
        /// Cumulative number of successful batch deliveries.
        fn batches_delivered(&self) -> u64 {
            self.batches_delivered.load(Ordering::Relaxed)
        }

        /// Cumulative number of fallback single-item batch deliveries.
        fn fallback_deliveries(&self) -> u64 {
            self.fallback_deliveries.load(Ordering::Relaxed)
        }
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A control plane whose ingest endpoints answer with scripted statuses (then 200).
    #[derive(Clone)]
    struct ScriptedIngest {
        batch_statuses: Arc<Mutex<VecDeque<StatusCode>>>,
        single_statuses: Arc<Mutex<VecDeque<StatusCode>>>,
        /// Number of responses in each batch request received.
        batch_sizes: Arc<Mutex<Vec<usize>>>,
        single_calls: Arc<AtomicUsize>,
        /// Every batch request waits for a permit here before it is answered.
        gate: Arc<Semaphore>,
    }

    impl ScriptedIngest {
        fn new(batch: &[StatusCode], single: &[StatusCode]) -> Self {
            Self {
                batch_statuses: Arc::new(Mutex::new(batch.iter().copied().collect())),
                single_statuses: Arc::new(Mutex::new(single.iter().copied().collect())),
                batch_sizes: Arc::default(),
                single_calls: Arc::default(),
                gate: Arc::new(Semaphore::new(Semaphore::MAX_PERMITS)),
            }
        }

        fn closed_gate(self) -> Self {
            Self {
                gate: Arc::new(Semaphore::new(0)),
                ..self
            }
        }

        async fn start(&self) -> Result<ProbeApiClient, Box<dyn std::error::Error>> {
            let app = Router::new()
                .route(
                    "/probe-ingest/probe/response/ingest-batch",
                    post(scripted_batch),
                )
                .route("/probe-ingest/probe/response/ingest", post(scripted_single))
                .route(
                    "/probe-ingest/probe/response/monitor-test-ingest/{test_id}",
                    post(scripted_single),
                )
                .with_state(self.clone());
            probe_client(&format!("http://{}", serve(app).await?))
        }
    }

    /// The status, with `Retry-After: 0` on a 429 so that retry is immediate.
    fn scripted_reply(status: StatusCode) -> (StatusCode, HeaderMap) {
        let mut headers = HeaderMap::new();
        headers.extend(
            (status == StatusCode::TOO_MANY_REQUESTS)
                .then_some((header::RETRY_AFTER, HeaderValue::from_static("0"))),
        );
        (status, headers)
    }

    async fn scripted_batch(
        State(st): State<ScriptedIngest>,
        Json(body): Json<Value>,
    ) -> (StatusCode, HeaderMap) {
        let size = body["probeMonitorResponses"].as_array().map_or(0, Vec::len);
        st.batch_sizes.lock().push(size);
        let _permit = st.gate.acquire().await;
        scripted_reply(
            st.batch_statuses
                .lock()
                .pop_front()
                .unwrap_or(StatusCode::OK),
        )
    }

    async fn scripted_single(State(st): State<ScriptedIngest>) -> (StatusCode, HeaderMap) {
        st.single_calls.fetch_add(1, Ordering::SeqCst);
        scripted_reply(
            st.single_statuses
                .lock()
                .pop_front()
                .unwrap_or(StatusCode::OK),
        )
    }

    pub(super) fn quick_config() -> BatcherConfig {
        BatcherConfig {
            batch_size: 10,
            flush_interval: Duration::ZERO,
            max_queue_size: 100,
            max_queued_bytes: MAX_QUEUED_BYTES,
            max_batch_bytes: DEFAULT_MAX_BATCH_BYTES,
            max_retries: DEFAULT_MAX_RETRIES,
            base_retry_delay: Duration::from_millis(1),
            max_retry_delay: Duration::from_millis(50),
            batch_fallback_ttl: DEFAULT_BATCH_FALLBACK_TTL,
            fallback_concurrency: DEFAULT_FALLBACK_CONCURRENCY,
            max_concurrent_flushes: DEFAULT_MAX_CONCURRENT_FLUSHES,
        }
    }

    pub(super) fn response(step_id: &str) -> ProbeMonitorResponse {
        ProbeMonitorResponse::new("p1", "m1", step_id, "probe-test")
    }

    /// Issue #18142: a test whose result was lost read "The test did not finish in time".
    #[tokio::test]
    async fn the_result_of_a_test_is_sent_again_when_it_was_not_taken() -> TestResult {
        let busy = StatusCode::SERVICE_UNAVAILABLE;
        for (answers, times_sent, is_taken) in [
            (vec![busy, StatusCode::TOO_MANY_REQUESTS], 3, true),
            (vec![busy; 5], 5, false),
            // Nobody waits for it any more.
            (vec![StatusCode::NOT_FOUND], 1, false),
        ] {
            let ingest = ScriptedIngest::new(&[], &answers);
            let batcher = ProbeResponseBatcher::new(ingest.start().await?, quick_config());
            let sent = batcher.send_test_result("test-1", &response("s1")).await;
            assert_eq!(sent.is_ok(), is_taken, "{answers:?}: {sent:?}");
            let times = ingest.single_calls.load(Ordering::SeqCst);
            assert_eq!(times, times_sent, "{answers:?}");
        }
        Ok(())
    }

    #[derive(Clone, Default)]
    struct BatchServerState {
        batch_mode: Arc<Mutex<&'static str>>,
        batch_calls: Arc<AtomicUsize>,
        single_calls: Arc<AtomicUsize>,
        fail_first_n: Arc<AtomicUsize>,
    }

    async fn spawn_batch_server(
        st: BatchServerState,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/probe-ingest/probe/response/ingest-batch",
                post(|State(st): State<BatchServerState>| async move {
                    st.batch_calls.fetch_add(1, Ordering::SeqCst);
                    let remaining = st.fail_first_n.load(Ordering::SeqCst);
                    if remaining > 0 {
                        st.fail_first_n.fetch_sub(1, Ordering::SeqCst);
                        let mut resp = (
                            StatusCode::TOO_MANY_REQUESTS,
                            Json(json!({ "error": "slow down" })),
                        )
                            .into_response();
                        resp.headers_mut()
                            .insert(header::RETRY_AFTER, HeaderValue::from_static("0"));
                        return resp;
                    }
                    match *st.batch_mode.lock() {
                        "404" => StatusCode::NOT_FOUND.into_response(),
                        "413" => StatusCode::PAYLOAD_TOO_LARGE.into_response(),
                        "500" => (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({ "error": "boom" })),
                        )
                            .into_response(),
                        _ => Json(json!({ "ok": true })).into_response(),
                    }
                }),
            )
            .route(
                "/probe-ingest/probe/response/ingest",
                post(
                    |State(st): State<BatchServerState>, Json(body): Json<Value>| async move {
                        st.single_calls.fetch_add(1, Ordering::SeqCst);
                        if body
                            .pointer("/probeMonitorResponse/monitorId/value")
                            .and_then(Value::as_str)
                            == Some("poison")
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({ "error": "malformed monitor" })),
                            )
                                .into_response();
                        }
                        Json(json!({ "ok": true })).into_response()
                    },
                ),
            )
            .with_state(st);

        Ok(format!("http://{}", serve(app).await?))
    }

    fn make_client(
        base_url: &str,
    ) -> Result<(ProbeConfig, ProbeApiClient), Box<dyn std::error::Error>> {
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", base_url),
            ("PROBE_ID", "probe-1"),
            ("PROBE_KEY", "a-strong-random-key-for-batcher"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = ProbeApiClient::new(&cfg)?;
        Ok((cfg, client))
    }

    #[tokio::test]
    async fn batches_retries_splits_on_413_and_falls_back_on_404(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let st = BatchServerState {
            batch_mode: Arc::new(Mutex::new("ok")),
            ..Default::default()
        };
        let base_url = spawn_batch_server(st.clone()).await?;
        let (probe_cfg, client) = make_client(&base_url)?;

        // 1. Retry on 429 honoring Retry-After, then succeed in a single batch
        st.fail_first_n.store(1, Ordering::SeqCst);
        let mut cfg = BatcherConfig::from_probe_config(&probe_cfg);
        cfg.batch_size = 2;
        cfg.flush_interval = Duration::from_millis(20);
        cfg.base_retry_delay = Duration::from_millis(5);
        let batcher = ProbeResponseBatcher::new(client.clone(), cfg.clone());
        let _ = format!("{batcher:?}");

        let b1 = batcher.clone();
        let b2 = batcher.clone();
        let r1 = ProbeMonitorResponse::new("p1", "m1", "s1", "probe-1");
        let r2 = ProbeMonitorResponse::new("p1", "m2", "s2", "probe-1");
        let (res1, res2) = tokio::join!(b1.enqueue(r1, "mon 1"), b2.enqueue(r2, "mon 2"));
        res1?;
        res2?;
        batcher.flush().await;
        assert_eq!(batcher.batches_delivered(), 1);
        assert_eq!(st.batch_calls.load(Ordering::SeqCst), 2);
        // OneUptime's own metrics of the batch: one sent, of two results.
        let success = [("outcome", "success")];
        assert_eq!(probe::INGEST_BATCH_COUNT.sum_of(&success), 1.0);
        assert_eq!(probe::INGEST_BATCH_SIZE.count_of(&success), 1);
        assert_eq!(probe::INGEST_BATCH_SIZE.sum_of(&success), 2.0);
        assert_eq!(probe::INGEST_BATCH_DURATION.count_of(&success), 1);
        assert!(probe::INGEST_BATCH_BYTES.sum_of(&success) > 0.0);

        // 2. Split on 400/413 isolating one malformed item while delivering good item
        *st.batch_mode.lock() = "413";
        let b_split = ProbeResponseBatcher::new(client.clone(), cfg.clone());
        let good = ProbeMonitorResponse::new("p1", "m-good", "s1", "probe-1");
        let poison = ProbeMonitorResponse::new("p1", "poison", "s2", "probe-1");
        let (g_res, p_res) = tokio::join!(
            b_split.enqueue(good, "good"),
            b_split.enqueue(poison, "poison")
        );
        assert!(g_res.is_ok());
        assert!(matches!(p_res, Err(BatcherError::DeliveryFailed { .. })));
        assert_eq!(b_split.fallback_deliveries(), 1);
        assert_eq!(b_split.dropped_count(), 1);
        let fallback = [("outcome", "fallback")];
        let delivery_failed = [("reason", "delivery_failed")];
        assert_eq!(probe::INGEST_BATCH_COUNT.sum_of(&fallback), 1.0);
        assert_eq!(probe::INGEST_DROPPED_COUNT.sum_of(&delivery_failed), 1.0);

        // 3. 404 activates rolling-upgrade fallback to /probe/response/ingest
        *st.batch_mode.lock() = "404";
        let mut fb_cfg = cfg.clone();
        fb_cfg.batch_size = 1;
        fb_cfg.flush_interval = Duration::ZERO;
        let b_fb = ProbeResponseBatcher::new(client.clone(), fb_cfg);
        b_fb.enqueue(ProbeMonitorResponse::new("p1", "m3", "s3", "probe-1"), "m3")
            .await?;
        assert!(b_fb.is_batch_fallback_active());
        // Second call uses active fallback directly without calling ingest-batch again
        let before_batch_calls = st.batch_calls.load(Ordering::SeqCst);
        b_fb.enqueue(ProbeMonitorResponse::new("p1", "m4", "s4", "probe-1"), "m4")
            .await?;
        assert_eq!(st.batch_calls.load(Ordering::SeqCst), before_batch_calls);
        assert_eq!(probe::INGEST_BATCH_COUNT.sum_of(&fallback), 3.0);

        // 4. After the last retry on a 500 the result waits. It is lost when the probe stops
        // while OneUptime still fails.
        *st.batch_mode.lock() = "500";
        let mut fail_cfg = cfg.clone();
        fail_cfg.batch_size = 1;
        fail_cfg.max_retries = 1;
        fail_cfg.flush_interval = Duration::ZERO;
        let b_fail = ProbeResponseBatcher::new(client.clone(), fail_cfg);
        b_fail
            .enqueue(ProbeMonitorResponse::new("p1", "m5", "s5", "probe-1"), "m5")
            .await?;
        assert_eq!((b_fail.pending_count(), b_fail.dropped_count()), (1, 0));
        b_fail.flush().await;
        assert_eq!((b_fail.pending_count(), b_fail.dropped_count()), (0, 1));
        assert_eq!(
            probe::INGEST_BATCH_COUNT.sum_of(&[("outcome", "error")]),
            2.0
        );
        assert_eq!(probe::INGEST_DROPPED_COUNT.sum_of(&delivery_failed), 2.0);

        // 5. Queue full rejects immediately
        let mut full_cfg = cfg;
        full_cfg.max_queue_size = 1;
        full_cfg.batch_size = 10;
        full_cfg.flush_interval = Duration::from_secs(60);
        let b_full = ProbeResponseBatcher::new(client, full_cfg);
        let hold = {
            let b_clone = b_full.clone();
            tokio::spawn(async move {
                let _ = b_clone
                    .enqueue(ProbeMonitorResponse::new("p1", "m6", "s6", "probe-1"), "m6")
                    .await;
            })
        };
        tokio::time::sleep(Duration::from_millis(15)).await;
        let qf = b_full
            .enqueue(ProbeMonitorResponse::new("p1", "m7", "s7", "probe-1"), "m7")
            .await;
        assert!(matches!(qf, Err(BatcherError::QueueFull { .. })));
        assert_eq!(b_full.dropped_count(), 1);
        assert_eq!(
            probe::INGEST_DROPPED_COUNT.sum_of(&[("reason", "queue_full")]),
            1.0
        );
        // The result still waiting is read as the queue now, the newest batcher's.
        assert_eq!(probe::INGEST_QUEUE_SIZE.read_now(), vec![(1.0, Vec::new())]);
        assert!(probe::INGEST_QUEUE_BYTES
            .read_now()
            .first()
            .is_some_and(|(bytes, _)| *bytes > 0.0));
        *st.batch_mode.lock() = "ok";
        b_full.flush().await;
        let _ = hold.await;

        assert!(!is_retryable_client_error(&ProbeClientError::Json(
            "bad".to_string()
        )));
        assert!(is_retryable_client_error(&ProbeClientError::Transport(
            "reset".to_string()
        )));

        // 6. Byte-capped batching + single in-flight continuation + individual fallback error
        *st.batch_mode.lock() = "ok";
        let mut byte_cfg = BatcherConfig::from_probe_config(&probe_cfg);
        byte_cfg.batch_size = 10;
        byte_cfg.max_batch_bytes = 200; // forces 1 item per batch slice
        byte_cfg.max_concurrent_flushes = 1;
        byte_cfg.flush_interval = Duration::from_millis(10);
        byte_cfg.base_retry_delay = Duration::ZERO;
        let b_byte = ProbeResponseBatcher::new(ProbeApiClient::new(&probe_cfg)?, byte_cfg);
        let (r1, r2) = tokio::join!(
            b_byte.enqueue(
                ProbeMonitorResponse::new("p1", "mb1", "s1", "probe-1"),
                "mb1"
            ),
            b_byte.enqueue(
                ProbeMonitorResponse::new("p1", "mb2", "s2", "probe-1"),
                "mb2"
            ),
        );
        r1?;
        r2?;
        b_byte.flush().await;
        Ok(())
    }

    #[tokio::test]
    async fn results_wait_up_to_a_size_in_all() -> TestResult {
        let ingest = ScriptedIngest::new(&[], &[]);
        let config = BatcherConfig {
            flush_interval: Duration::from_secs(60),
            max_queued_bytes: 10_000,
            ..quick_config()
        };
        let batcher = ProbeResponseBatcher::new(ingest.start().await?, config);
        let with_answer_of = |bytes: usize| {
            let mut response = response("s1");
            response.response_body = Some(Value::String("x".repeat(bytes)));
            batcher.enqueue(response, "check")
        };
        // One waits whatever its size, and nothing does beside it.
        let (large, small, ()) =
            tokio::join!(with_answer_of(20_000), with_answer_of(10), batcher.flush());
        assert_eq!(large, Ok(()));
        let refused = small.err().ok_or("it was sent")?;
        assert!(matches!(
            refused,
            BatcherError::QueueFull { pending: 1, .. }
        ));
        // Two that fit wait together, and what was sent does not count any more.
        let (first, second, third, ()) = tokio::join!(
            with_answer_of(4_000),
            with_answer_of(4_000),
            with_answer_of(4_000),
            batcher.flush()
        );
        assert_eq!((first, second), (Ok(()), Ok(())));
        assert!(third.is_err());
        assert_eq!(batcher.dropped_count(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn items_arriving_while_a_flush_timer_is_pending_share_its_batch() -> TestResult {
        let ingest = ScriptedIngest::new(&[], &[]);
        let config = BatcherConfig {
            flush_interval: Duration::from_millis(20),
            ..quick_config()
        };
        let batcher = ProbeResponseBatcher::new(ingest.start().await?, config);
        let (first, second) = tokio::join!(
            batcher.enqueue(response("s1"), "first"),
            batcher.enqueue(response("s2"), "second")
        );
        first?;
        second?;
        assert_eq!(*ingest.batch_sizes.lock(), vec![2]);
        assert_eq!(batcher.batches_delivered(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn batches_hold_at_most_batch_size_items() -> TestResult {
        let ingest = ScriptedIngest::new(&[], &[]);
        let config = BatcherConfig {
            batch_size: 2,
            flush_interval: Duration::from_secs(3600),
            max_concurrent_flushes: 1,
            ..quick_config()
        };
        let batcher = ProbeResponseBatcher::new(ingest.start().await?, config);
        let flusher = batcher.clone();
        let (a, b, c, ()) = tokio::join!(
            batcher.enqueue(response("s1"), "a"),
            batcher.enqueue(response("s2"), "b"),
            batcher.enqueue(response("s3"), "c"),
            async move { flusher.flush().await }
        );
        a?;
        b?;
        c?;
        assert_eq!(*ingest.batch_sizes.lock(), vec![2, 1]);
        Ok(())
    }

    #[tokio::test]
    async fn a_zero_batch_size_still_delivers_one_item_at_a_time() -> TestResult {
        // Regression: a batch size of 0 sliced empty batches forever and stranded callers.
        let ingest = ScriptedIngest::new(&[], &[]);
        let config = BatcherConfig {
            batch_size: 0,
            ..quick_config()
        };
        let batcher = ProbeResponseBatcher::new(ingest.start().await?, config);
        let delivered = tokio::time::timeout(
            Duration::from_secs(10),
            batcher.enqueue(response("s1"), "check"),
        )
        .await?;
        delivered?;
        assert_eq!(*ingest.batch_sizes.lock(), vec![1]);
        Ok(())
    }

    #[tokio::test]
    async fn flush_waits_for_a_batch_already_in_flight() -> TestResult {
        let ingest = ScriptedIngest::new(&[], &[]).closed_gate();
        let batcher = ProbeResponseBatcher::new(ingest.start().await?, quick_config());
        let caller = tokio::spawn({
            let batcher = batcher.clone();
            async move { batcher.enqueue(response("s1"), "check").await }
        });
        while ingest.batch_sizes.lock().is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(batcher.pending_count(), 0);
        let flush = tokio::spawn({
            let batcher = batcher.clone();
            async move { batcher.flush().await }
        });
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert!(!flush.is_finished());
        ingest.gate.add_permits(1);
        joined(flush).await?;
        joined(caller).await??;
        assert_eq!(batcher.batches_delivered(), 1);
        Ok(())
    }

    #[test]
    fn a_delivery_abandoned_by_its_runtime_reports_a_closed_channel() -> TestResult {
        // Accepts connections into its backlog but never answers them.
        let silent = std::net::TcpListener::bind("127.0.0.1:0")?;
        let client = probe_client(&format!("http://{}", silent.local_addr()?))?;
        let config = BatcherConfig {
            flush_interval: Duration::from_secs(3600),
            ..quick_config()
        };
        let batcher = ProbeResponseBatcher::new(client, config);
        let caller_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let caller = caller_rt.spawn({
            let batcher = batcher.clone();
            async move { batcher.enqueue(response("s1"), "check").await }
        });
        while batcher.pending_count() == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        let flusher_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        flusher_rt.spawn({
            let batcher = batcher.clone();
            async move { batcher.flush().await }
        });
        while batcher.pending_count() > 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        // The batch now belongs to a delivery task on `flusher_rt`; shutting it down drops it.
        flusher_rt.shutdown_background();
        assert_eq!(
            caller_rt.block_on(caller)?,
            Err(BatcherError::DeliveryFailed {
                what: "monitor".to_string(),
                step_id: "s1".to_string(),
                reason: "batcher channel closed".to_string(),
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_rejected_batch_is_split_logged_and_delivered_item_by_item() -> TestResult {
        let ingest = ScriptedIngest::new(&[StatusCode::BAD_REQUEST], &[]);
        let config = BatcherConfig {
            flush_interval: Duration::from_millis(20),
            ..quick_config()
        };
        let batcher = ProbeResponseBatcher::new(ingest.start().await?, config);
        let (logs, _guard) = capture_logs();
        let (first, second) = tokio::join!(
            batcher.enqueue(response("s1"), "first"),
            batcher.enqueue(response("s2"), "second")
        );
        first?;
        second?;
        assert_eq!(*ingest.batch_sizes.lock(), vec![2]);
        assert_eq!(ingest.single_calls.load(Ordering::SeqCst), 2);
        assert_eq!(batcher.fallback_deliveries(), 1);
        assert_eq!(logs.count(BATCH_SPLIT_WARNING), 1);
        assert_eq!(logs.count("batch_len=2"), 1);
        Ok(())
    }

    #[tokio::test]
    async fn single_item_delivery_retries_transient_failures() -> TestResult {
        let ingest = ScriptedIngest::new(
            &[StatusCode::NOT_FOUND],
            &[
                StatusCode::TOO_MANY_REQUESTS,
                StatusCode::SERVICE_UNAVAILABLE,
            ],
        );
        let batcher = ProbeResponseBatcher::new(ingest.start().await?, quick_config());
        let (logs, _guard) = capture_logs();
        batcher.enqueue(response("s1"), "check").await?;
        assert_eq!(ingest.single_calls.load(Ordering::SeqCst), 3);
        assert!(batcher.is_batch_fallback_active());
        assert_eq!(logs.count(BATCH_UNSUPPORTED_WARNING), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_result_waits_when_oneuptime_cannot_be_reached() -> TestResult {
        let config = BatcherConfig {
            max_retries: 1,
            ..quick_config()
        };
        let batcher = ProbeResponseBatcher::new(probe_client("http://127.0.0.1:1")?, config);
        let (logs, _guard) = capture_logs();
        batcher.enqueue(response("s1"), "the check").await?;
        assert_eq!(batcher.dropped_count(), 0);
        let why =
            "OneUptime does not take the results of checks now: control-plane transport error";
        assert_eq!(logs.count(why), 1);
        batcher.flush().await;
        assert_eq!(batcher.dropped_count(), 1);
        Ok(())
    }
}
