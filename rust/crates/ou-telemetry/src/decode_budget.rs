//! Per-pod decompressed-byte budget semaphore for OTLP telemetry decoding
//! (Node's `TelemetryDecodeByteBudget.ts`, `#11739`, `#12284`, `#14693`).
//!
//! Each incoming OTLP/HTTP or OTLP/gRPC payload can inflate up to
//! `MAX_DECOMPRESSED_OTLP_BODY_BYTES` (64 MiB), and decoded protobuf trees occupy
//! roughly `3x` their wire protobuf length in memory. Without a process-wide
//! byte ceiling, a burst of concurrent large exports can hold gigabytes of
//! decompressed buffers and decoded object trees simultaneously and OOM-kill
//! the pod.
//!
//! [`TelemetryDecodeByteBudget`] enforces `TELEMETRY_DECODE_MAX_INFLIGHT_BYTES`
//! (default 256 MiB) as a FIFO byte-weighted async semaphore:
//! - Before decompression, each request reserves what it is unpacked to at most.
//! - Immediately after decompression, the lease is adjusted via
//!   [`DecodeByteLease::adjust`] to what the body and its records take, which
//!   wakes queued waiters when small payloads release their unused headroom.
//! - When nothing is currently in flight, a single payload larger than
//!   `max_bytes` is still admitted so one oversized payload never deadlocks the
//!   server.
//! - Dropping a [`DecodeByteLease`] (or cancelling/timing out an `acquire`)
//!   always releases accounted bytes and drains FIFO waiters cleanly.

use crate::decompress::MAX_DECOMPRESSED_OTLP_BODY_BYTES;
use ou_config::{ConfigWarning, EnvSource};
use ou_runtime::app_metrics::telemetry_ingest;
use parking_lot::{Mutex, RwLock};
use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// Environment variable configuring the per-pod in-flight telemetry decode byte ceiling.
pub const TELEMETRY_DECODE_MAX_INFLIGHT_BYTES_ENV: &str = "TELEMETRY_DECODE_MAX_INFLIGHT_BYTES";

/// Default per-pod ceiling for in-flight decoded telemetry bytes (`256 MiB`).
pub const DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES: usize = 256 * 1024 * 1024;

/// Decoded in-memory multiplier per uncompressed protobuf byte (`#12284`).
pub const PROTOBUF_DECODED_BYTES_PER_BODY_BYTE: usize = 3;

/// Default estimate reserved for compressed bodies whose inflated size is unknown.
pub const DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES: usize = MAX_DECOMPRESSED_OTLP_BODY_BYTES;

/// Default wait timeout when acquiring decode budget on an HTTP/gRPC ingest request.
pub const DEFAULT_DECODE_BUDGET_TIMEOUT: Duration = Duration::from_secs(30);

/// Reads `TELEMETRY_DECODE_MAX_INFLIGHT_BYTES` via [`EnvSource::parse_int`],
/// defaulting to [`DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES`] (256 MiB).
pub fn telemetry_decode_max_inflight_bytes(
    env: &EnvSource,
    warnings: &mut Vec<ConfigWarning>,
) -> usize {
    let default = i64::try_from(DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES).unwrap_or(i64::MAX);
    let parsed = env.parse_int(
        TELEMETRY_DECODE_MAX_INFLIGHT_BYTES_ENV,
        default,
        Some(1),
        None,
        warnings,
    );
    usize::try_from(parsed).unwrap_or(DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES)
}

/// Estimates the initial decode-budget reservation before decompression.
///
/// Uncompressed requests reserve their exact body size (multiplied by
/// [`PROTOBUF_DECODED_BYTES_PER_BODY_BYTE`] for protobuf); compressed requests
/// reserve a conservative estimate capped at `max_decompressed_bytes`, which is
/// shrunk immediately after decompression via [`DecodeByteLease::adjust`].
pub fn estimate_initial_decode_bytes(
    wire_len: usize,
    is_compressed: bool,
    is_protobuf: bool,
    max_decompressed_bytes: usize,
) -> usize {
    let cap = max_decompressed_bytes.max(1);
    let multiplier = if is_protobuf {
        PROTOBUF_DECODED_BYTES_PER_BODY_BYTE
    } else {
        1
    };
    if is_compressed {
        // Compressed payloads inflate noticeably (often 4-8x); reserve at least
        // 4x the wire size * format multiplier, capped at the decompressed ceiling.
        wire_len
            .saturating_mul(4)
            .saturating_mul(multiplier)
            .max(wire_len)
            .min(cap)
    } else {
        wire_len.saturating_mul(multiplier).min(cap)
    }
}

/// Returned when [`TelemetryDecodeByteBudget::acquire`] times out waiting for
/// decode headroom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryDecodeBudgetTimeoutError {
    /// Bytes requested.
    pub requested_bytes: usize,
    /// Timeout that elapsed.
    pub timeout: Duration,
}

impl fmt::Display for TelemetryDecodeBudgetTimeoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Timed out after {}ms waiting for {} bytes of telemetry decode budget.",
            self.timeout.as_millis(),
            self.requested_bytes
        )
    }
}

impl std::error::Error for TelemetryDecodeBudgetTimeoutError {}

struct Waiter {
    id: u64,
    bytes: usize,
    tx: oneshot::Sender<usize>,
}

struct BudgetState {
    in_flight: usize,
    next_waiter_id: u64,
    waiters: VecDeque<Waiter>,
}

struct BudgetInner {
    max_bytes: usize,
    record_metrics: bool,
    state: Mutex<BudgetState>,
}

impl BudgetInner {
    fn can_admit(&self, in_flight: usize, bytes: usize) -> bool {
        if in_flight == 0 {
            return true;
        }
        in_flight.saturating_add(bytes) <= self.max_bytes
    }

    fn drain_waiters_locked(&self, state: &mut BudgetState) {
        while let Some(front) = state.waiters.front() {
            if !self.can_admit(state.in_flight, front.bytes) {
                break;
            }
            let Some(waiter) = state.waiters.pop_front() else {
                break;
            };
            // Only account bytes if the receiver is still waiting; a cancelled
            // or timed-out waiter drops its Receiver and `send` returns Err.
            if waiter.tx.send(waiter.bytes).is_ok() {
                state.in_flight = state.in_flight.saturating_add(waiter.bytes);
            }
        }
    }

    /// Takes a waiter out of the queue. `false` where its turn has come already.
    fn remove_waiter(&self, waiter_id: u64) -> bool {
        let mut state = self.state.lock();
        let Some(pos) = state.waiters.iter().position(|w| w.id == waiter_id) else {
            return false;
        };
        state.waiters.remove(pos);
        // Removing a large head waiter can unblock smaller waiters queued behind it.
        self.drain_waiters_locked(&mut state);
        true
    }

    fn release_bytes(&self, bytes: usize) {
        let mut state = self.state.lock();
        state.in_flight = state.in_flight.saturating_sub(bytes);
        self.drain_waiters_locked(&mut state);
    }
}

/// Process-wide or isolated FIFO byte-weighted async semaphore for telemetry decoding.
#[derive(Clone)]
pub struct TelemetryDecodeByteBudget {
    inner: Arc<BudgetInner>,
}

impl fmt::Debug for TelemetryDecodeByteBudget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.inner.state.lock();
        f.debug_struct("TelemetryDecodeByteBudget")
            .field("max_bytes", &self.inner.max_bytes)
            .field("in_flight_bytes", &state.in_flight)
            .field("waiting_count", &state.waiters.len())
            .finish()
    }
}

impl TelemetryDecodeByteBudget {
    /// Creates an isolated decode byte budget capped at `max_bytes` (clamped to
    /// [`DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES`] when `0`).
    pub fn new(max_bytes: usize) -> Self {
        Self::with_metrics(max_bytes, false)
    }

    /// Creates a decode byte budget that optionally publishes `AppMetrics` gauges/histograms.
    pub fn with_metrics(max_bytes: usize, record_metrics: bool) -> Self {
        let limit = if max_bytes == 0 {
            DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES
        } else {
            max_bytes
        };
        Self {
            inner: Arc::new(BudgetInner {
                max_bytes: limit,
                record_metrics,
                state: Mutex::new(BudgetState {
                    in_flight: 0,
                    next_waiter_id: 1,
                    waiters: VecDeque::new(),
                }),
            }),
        }
    }

    /// Configured maximum in-flight decoded byte ceiling.
    pub fn max_bytes(&self) -> usize {
        self.inner.max_bytes
    }

    /// Currently reserved in-flight bytes.
    pub fn in_flight_bytes(&self) -> usize {
        self.inner.state.lock().in_flight
    }

    /// Number of callers currently waiting in the FIFO queue.
    pub fn waiting_count(&self) -> usize {
        self.inner.state.lock().waiters.len()
    }

    /// Acquires `requested_bytes` of decode budget, waiting in FIFO order if
    /// needed until headroom is available or `timeout` elapses.
    pub async fn acquire(
        &self,
        requested_bytes: usize,
        timeout: Option<Duration>,
    ) -> Result<DecodeByteLease, TelemetryDecodeBudgetTimeoutError> {
        let (waiter_id, mut rx) = {
            let mut state = self.inner.state.lock();
            if state.waiters.is_empty() && self.inner.can_admit(state.in_flight, requested_bytes) {
                state.in_flight = state.in_flight.saturating_add(requested_bytes);
                return Ok(DecodeByteLease {
                    inner: Arc::clone(&self.inner),
                    held_bytes: requested_bytes,
                    released: false,
                });
            }
            let id = state.next_waiter_id;
            state.next_waiter_id = state.next_waiter_id.wrapping_add(1);
            let (tx, rx) = oneshot::channel();
            state.waiters.push_back(Waiter {
                id,
                bytes: requested_bytes,
                tx,
            });
            (id, rx)
        };

        let wait_started = Instant::now();
        let mut guard = WaiterCancelGuard {
            inner: Arc::clone(&self.inner),
            waiter_id,
            bytes: requested_bytes,
            armed: true,
        };

        let wait_result = match timeout.filter(|d| !d.is_zero()) {
            Some(limit) => match tokio::time::timeout(limit, &mut rx).await {
                Ok(Ok(granted)) => Ok(granted),
                Ok(Err(_closed)) => Err(TelemetryDecodeBudgetTimeoutError {
                    requested_bytes,
                    timeout: limit,
                }),
                Err(_elapsed) => {
                    guard.disarm();
                    self.inner.remove_waiter(waiter_id);
                    // Handle the narrow race where `drain_waiters_locked` sent a
                    // grant just as the timeout fired so we never leak bytes.
                    if let Ok(granted) = rx.try_recv() {
                        self.inner.release_bytes(granted);
                    }
                    Err(TelemetryDecodeBudgetTimeoutError {
                        requested_bytes,
                        timeout: limit,
                    })
                }
            },
            None => rx
                .await
                .map_err(|_closed| TelemetryDecodeBudgetTimeoutError {
                    requested_bytes,
                    timeout: Duration::ZERO,
                }),
        };

        guard.disarm();
        if self.inner.record_metrics {
            telemetry_ingest::DECODE_BUDGET_WAIT_DURATION
                .record(wait_started.elapsed().as_secs_f64() * 1000.0, &[]);
        }

        let granted_bytes = wait_result?;
        Ok(DecodeByteLease {
            inner: Arc::clone(&self.inner),
            held_bytes: granted_bytes,
            released: false,
        })
    }
}

/// Ensures that cancelling an in-progress `acquire()` future removes the waiter
/// from the FIFO queue and unblocks smaller waiters queued behind it, or gives back the bytes it
/// was granted if its turn came just before.
struct WaiterCancelGuard {
    inner: Arc<BudgetInner>,
    waiter_id: u64,
    bytes: usize,
    armed: bool,
}

impl WaiterCancelGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for WaiterCancelGuard {
    fn drop(&mut self) {
        if self.armed && !self.inner.remove_waiter(self.waiter_id) {
            self.inner.release_bytes(self.bytes);
        }
    }
}

/// RAII lease representing bytes currently held in a [`TelemetryDecodeByteBudget`].
pub struct DecodeByteLease {
    inner: Arc<BudgetInner>,
    held_bytes: usize,
    released: bool,
}

impl fmt::Debug for DecodeByteLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DecodeByteLease")
            .field("held_bytes", &self.held_bytes)
            .field("released", &self.released)
            .finish()
    }
}

impl DecodeByteLease {
    /// Bytes currently held by this lease.
    pub fn bytes(&self) -> usize {
        self.held_bytes
    }

    /// Adjusts this lease's accounted size up or down once actual decompressed
    /// bytes are known, waking queued waiters immediately if the lease shrinks.
    /// `false`, with nothing changed, where the budget has no room for a larger one.
    #[must_use]
    pub fn adjust(&mut self, new_bytes: usize) -> bool {
        let mut state = self.inner.state.lock();
        let others = state.in_flight.saturating_sub(self.held_bytes);
        if new_bytes > self.held_bytes && !self.inner.can_admit(others, new_bytes) {
            return false;
        }
        state.in_flight = others.saturating_add(new_bytes);
        self.held_bytes = new_bytes;
        self.inner.drain_waiters_locked(&mut state);
        true
    }

    /// Explicitly releases the lease's bytes back to the budget.
    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let held = self.held_bytes;
        self.held_bytes = 0;
        self.inner.release_bytes(held);
    }
}

impl Drop for DecodeByteLease {
    fn drop(&mut self) {
        self.release_inner();
    }
}

static GLOBAL_BUDGET: RwLock<Option<Arc<TelemetryDecodeByteBudget>>> = RwLock::new(None);

fn observe_global_budget_gauges(budget: &Arc<TelemetryDecodeByteBudget>) {
    let weak_inflight: Weak<BudgetInner> = Arc::downgrade(&budget.inner);
    telemetry_ingest::DECODE_BUDGET_INFLIGHT_BYTES.observe(move || {
        weak_inflight
            .upgrade()
            .map(|inner| vec![(inner.state.lock().in_flight as f64, Vec::new())])
            .unwrap_or_default()
    });
    let weak_waiting: Weak<BudgetInner> = Arc::downgrade(&budget.inner);
    telemetry_ingest::DECODE_BUDGET_WAITING.observe(move || {
        weak_waiting
            .upgrade()
            .map(|inner| vec![(inner.state.lock().waiters.len() as f64, Vec::new())])
            .unwrap_or_default()
    });
}

/// Configures the process-wide telemetry decode byte budget from
/// `TELEMETRY_DECODE_MAX_INFLIGHT_BYTES` (default 256 MiB).
pub fn configure(max_inflight_bytes: usize) -> Arc<TelemetryDecodeByteBudget> {
    let budget = Arc::new(TelemetryDecodeByteBudget::with_metrics(
        max_inflight_bytes,
        true,
    ));
    observe_global_budget_gauges(&budget);
    *GLOBAL_BUDGET.write() = Some(Arc::clone(&budget));
    budget
}

/// Returns the process-wide telemetry decode byte budget, lazily initializing
/// it with [`DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES`] if unconfigured.
pub fn global() -> Arc<TelemetryDecodeByteBudget> {
    if let Some(existing) = GLOBAL_BUDGET.read().as_ref() {
        return Arc::clone(existing);
    }
    let mut slot = GLOBAL_BUDGET.write();
    if let Some(existing) = slot.as_ref() {
        return Arc::clone(existing);
    }
    let budget = Arc::new(TelemetryDecodeByteBudget::with_metrics(
        DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES,
        true,
    ));
    observe_global_budget_gauges(&budget);
    *slot = Some(Arc::clone(&budget));
    budget
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_parsing_reads_default_override_and_rejects_invalid() {
        let mut warnings = Vec::new();
        let empty = EnvSource::new();
        assert_eq!(
            telemetry_decode_max_inflight_bytes(&empty, &mut warnings),
            DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES
        );
        assert!(warnings.is_empty());

        let mut custom = EnvSource::new();
        custom.set("TELEMETRY_DECODE_MAX_INFLIGHT_BYTES", "536870912");
        assert_eq!(
            telemetry_decode_max_inflight_bytes(&custom, &mut warnings),
            536_870_912
        );
        assert!(warnings.is_empty());

        let mut bad = EnvSource::new();
        bad.set("TELEMETRY_DECODE_MAX_INFLIGHT_BYTES", "0");
        assert_eq!(
            telemetry_decode_max_inflight_bytes(&bad, &mut warnings),
            DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES
        );
        assert_eq!(warnings.len(), 1);
    }

    #[tokio::test]
    async fn fifo_admission_shrink_wakes_waiters_and_release_drains(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let budget = TelemetryDecodeByteBudget::new(100);
        let mut lease1 = budget.acquire(80, None).await?;
        assert_eq!(budget.in_flight_bytes(), 80);

        // Next waiter wants 50 bytes -> must wait because 80 + 50 > 100.
        let b2 = budget.clone();
        let waiter2 =
            tokio::spawn(async move { b2.acquire(50, Some(Duration::from_secs(2))).await });
        tokio::task::yield_now().await;
        assert_eq!(budget.waiting_count(), 1);

        // A smaller waiter (10 bytes) queued behind waiter2 must wait for FIFO ordering.
        let b3 = budget.clone();
        let waiter3 =
            tokio::spawn(async move { b3.acquire(10, Some(Duration::from_secs(2))).await });
        tokio::task::yield_now().await;
        assert_eq!(budget.waiting_count(), 2);

        // Shrinking lease1 from 80 -> 30 frees 50 bytes: wakes waiter2 (50) AND waiter3 (10) -> 30+50+10=90 <= 100!
        assert!(lease1.adjust(30));
        let lease2 = waiter2.await??;
        let lease3 = waiter3.await??;
        assert_eq!(lease1.bytes(), 30);
        assert_eq!(lease2.bytes(), 50);
        assert_eq!(lease3.bytes(), 10);
        assert_eq!(budget.in_flight_bytes(), 90);
        assert_eq!(budget.waiting_count(), 0);

        drop(lease1);
        drop(lease2);
        drop(lease3);
        assert_eq!(budget.in_flight_bytes(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn timeout_removes_head_waiter_unblocks_smaller_waiter_and_leaks_zero_bytes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let budget = TelemetryDecodeByteBudget::new(100);
        let lease1 = budget.acquire(60, None).await?;

        // Head waiter wants 80 bytes with short timeout -> cannot fit (60 + 80 > 100).
        let b2 = budget.clone();
        let head =
            tokio::spawn(async move { b2.acquire(80, Some(Duration::from_millis(40))).await });
        tokio::task::yield_now().await;

        // Second waiter wants 30 bytes (60 + 30 <= 100), blocked behind head until head times out.
        let b3 = budget.clone();
        let behind =
            tokio::spawn(async move { b3.acquire(30, Some(Duration::from_secs(2))).await });
        tokio::task::yield_now().await;
        assert_eq!(budget.waiting_count(), 2);

        let head_res = head.await?;
        assert!(head_res.is_err(), "large head waiter must time out");

        // Once head timed out and was removed, `behind` is immediately admitted!
        let lease_behind = behind.await??;
        assert_eq!(budget.in_flight_bytes(), 90);
        assert_eq!(budget.waiting_count(), 0);

        drop(lease_behind);
        drop(lease1);
        assert_eq!(budget.in_flight_bytes(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_request_that_leaves_as_its_turn_comes_keeps_nothing(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let budget = TelemetryDecodeByteBudget::new(100);
        for timeout in [None, Some(DEFAULT_DECODE_BUDGET_TIMEOUT)] {
            let others = budget.acquire(100, None).await?;
            let mut waiting = Box::pin(budget.acquire(60, timeout));
            let answered = tokio::time::timeout(Duration::from_millis(1), &mut waiting).await;
            assert!(answered.is_err());
            // Its turn comes, and it is gone before it hears of that.
            drop(others);
            assert_eq!(budget.in_flight_bytes(), 60);
            drop(waiting);
            assert_eq!(budget.in_flight_bytes(), 0);
        }
        Ok(())
    }

    #[tokio::test]
    async fn oversized_single_payload_makes_forward_progress_when_idle(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let budget = TelemetryDecodeByteBudget::new(100);
        let lease = budget.acquire(250, Some(Duration::from_millis(50))).await?;
        assert_eq!(lease.bytes(), 250);
        assert_eq!(budget.in_flight_bytes(), 250);
        drop(lease);
        assert_eq!(budget.in_flight_bytes(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn estimators_adjust_up_explicit_release_cancel_guard_and_global_budget(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(estimate_initial_decode_bytes(100, false, false, 1000), 100);
        assert_eq!(estimate_initial_decode_bytes(100, false, true, 1000), 300);
        assert_eq!(estimate_initial_decode_bytes(100, true, false, 1000), 400);
        assert_eq!(estimate_initial_decode_bytes(100, true, true, 1000), 1000);

        let err = TelemetryDecodeBudgetTimeoutError {
            requested_bytes: 512,
            timeout: Duration::from_millis(25),
        };
        assert!(err.to_string().contains("512 bytes"));

        let default_budget = TelemetryDecodeByteBudget::new(0);
        assert_eq!(
            default_budget.max_bytes(),
            DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES
        );

        let budget = TelemetryDecodeByteBudget::with_metrics(100, true);
        let mut lease = budget.acquire(60, None).await?;
        assert!(format!("{budget:?}").contains("TelemetryDecodeByteBudget"));
        assert!(format!("{lease:?}").contains("DecodeByteLease"));

        // Grow lease from 60 -> 80, then wait with no timeout + cancelled head waiter.
        assert!(lease.adjust(80));
        assert_eq!(budget.in_flight_bytes(), 80);

        // A lease beside another grows no further than the budget, and keeps what it had.
        let mut other = budget.acquire(10, None).await?;
        assert!(!other.adjust(30));
        assert_eq!((other.bytes(), budget.in_flight_bytes()), (10, 90));
        assert!(other.adjust(20));
        assert_eq!(budget.in_flight_bytes(), 100);
        drop(other);

        let b_cancel = budget.clone();
        let cancel_handle = tokio::spawn(async move { b_cancel.acquire(50, None).await });
        tokio::task::yield_now().await;

        let b_small = budget.clone();
        let small_handle = tokio::spawn(async move { b_small.acquire(20, None).await });
        tokio::task::yield_now().await;
        assert_eq!(budget.waiting_count(), 2);

        // Aborting head waiter triggers WaiterCancelGuard::drop and wakes `small_handle`!
        cancel_handle.abort();
        let _ = cancel_handle.await;
        let small_lease = tokio::time::timeout(Duration::from_secs(2), small_handle).await???;
        assert_eq!(budget.in_flight_bytes(), 100);
        small_lease.release();
        lease.release();
        assert_eq!(budget.in_flight_bytes(), 0);

        let g1 = configure(4096);
        assert_eq!(g1.max_bytes(), 4096);
        let g2 = global();
        assert_eq!(g2.max_bytes(), 4096);
        Ok(())
    }
}
