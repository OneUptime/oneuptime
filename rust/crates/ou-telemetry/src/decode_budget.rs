//! Per-pod byte budget for the telemetry requests that are read at the same time
//! (Node's `TelemetryDecodeByteBudget.ts`, `#11739`, `#12284`, `#14693`).
//!
//! A request takes many times what it was sent as: its unpacked body, the records decoded from it
//! and their rows. Without a process-wide byte ceiling, a burst of concurrent large requests can
//! hold gigabytes simultaneously and OOM-kill the pod.
//!
//! [`TelemetryDecodeByteBudget`] enforces `TELEMETRY_DECODE_MAX_INFLIGHT_BYTES`
//! (default 256 MiB) as a FIFO byte-weighted async semaphore:
//! - A request waits until there is room for what its body and its records take.
//! - What a packed body comes to is known only once it is unpacked. That is done in one of a few
//!   places ([`TelemetryDecodeByteBudget::place_to_unpack`]), which a request keeps until there is
//!   room for it: the others wait as they were sent.
//! - One project holds three quarters of it at most, unless a single request does. Its further
//!   requests wait for its own, and those of other projects do not wait behind them.
//! - When nothing is currently in flight, a single payload larger than
//!   `max_bytes` is still admitted so one oversized payload never deadlocks the
//!   server.
//! - Dropping a [`DecodeByteLease`] (or cancelling/timing out an `acquire`)
//!   always releases accounted bytes and drains FIFO waiters cleanly.

use ou_config::{ConfigWarning, EnvSource};
use ou_runtime::app_metrics::telemetry_ingest;
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::oneshot;

/// Environment variable configuring the per-pod in-flight telemetry decode byte ceiling.
pub const TELEMETRY_DECODE_MAX_INFLIGHT_BYTES_ENV: &str = "TELEMETRY_DECODE_MAX_INFLIGHT_BYTES";

/// Default per-pod ceiling for in-flight decoded telemetry bytes (`256 MiB`).
pub const DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES: usize = 256 * 1024 * 1024;

/// How many bodies at most are unpacked before there is room for them.
const PLACES_TO_UNPACK: usize = 4;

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

/// Returned when [`TelemetryDecodeByteBudget::acquire`] times out waiting for
/// decode headroom.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("OneUptime is reading as many requests as it has memory for. Send this one again in a few seconds.")]
pub struct TelemetryDecodeBudgetTimeoutError;

/// Whose a request is, as far as that is known.
type Project = Option<Arc<str>>;

struct Waiter {
    id: u64,
    bytes: usize,
    tx: oneshot::Sender<usize>,
}

/// What the requests of a project hold, and those of them that wait, the first to come first.
#[derive(Default)]
struct OfProject {
    held: usize,
    waiters: VecDeque<Waiter>,
}

#[derive(Default)]
struct BudgetState {
    in_flight: usize,
    /// `in_flight` as it counts for those who wait: what one project holds beyond its part is not
    /// at the expense of the others.
    counted: usize,
    next_waiter_id: u64,
    projects: HashMap<Project, OfProject>,
}

impl BudgetState {
    fn held_by(&self, project: &Project) -> usize {
        self.projects.get(project).map_or(0, |of_it| of_it.held)
    }

    fn waiting(&self) -> usize {
        let projects = self.projects.values();
        projects.map(|of_it| of_it.waiters.len()).sum()
    }
}

struct BudgetInner {
    max_bytes: usize,
    record_metrics: bool,
    state: Mutex<BudgetState>,
}

impl BudgetInner {
    fn new(max_bytes: usize, record_metrics: bool) -> Arc<Self> {
        Arc::new(Self {
            max_bytes,
            record_metrics,
            state: Mutex::default(),
        })
    }

    /// The most that several requests of one project hold. The rest is for other projects.
    fn part(&self) -> usize {
        self.max_bytes - self.max_bytes / 4
    }

    /// Makes what a lease of `project` holds `now` where it held `before`.
    fn change(&self, state: &mut BudgetState, project: &Project, before: usize, now: usize) {
        let of_it = state.projects.entry(project.clone()).or_default();
        let held = of_it.held;
        let held_now = held.saturating_sub(before).saturating_add(now);
        of_it.held = held_now;
        if held_now == 0 && of_it.waiters.is_empty() {
            state.projects.remove(project);
        }
        let most = if project.is_some() {
            self.part()
        } else {
            usize::MAX
        };
        let counted = state.counted.saturating_sub(held.min(most));
        state.counted = counted.saturating_add(held_now.min(most));
        state.in_flight = state
            .in_flight
            .saturating_sub(held)
            .saturating_add(held_now);
    }

    /// Whether `project` may have `bytes` more, however much room there is.
    fn is_in_its_part(&self, state: &BudgetState, project: &Project, bytes: usize) -> bool {
        let held = state.held_by(project);
        project.is_none() || held == 0 || held.saturating_add(bytes) <= self.part()
    }

    fn can_admit(&self, state: &BudgetState, bytes: usize) -> bool {
        state.in_flight == 0 || state.counted.saturating_add(bytes) <= self.max_bytes
    }

    /// Gives the waiters their turns, the first to come first, but for those whose projects have
    /// their part already.
    fn drain_waiters_locked(&self, state: &mut BudgetState) {
        loop {
            let projects = state.projects.iter();
            let first = projects
                .filter_map(|(project, of_it)| Some((project, of_it.waiters.front()?)))
                .filter(|(project, waiter)| self.is_in_its_part(state, project, waiter.bytes))
                .min_by_key(|(_, waiter)| waiter.id)
                .filter(|(_, waiter)| self.can_admit(state, waiter.bytes));
            let Some(project) = first.map(|(project, _)| project.clone()) else {
                return;
            };
            let of_it = state.projects.get_mut(&project);
            let Some(waiter) = of_it.and_then(|of_it| of_it.waiters.pop_front()) else {
                return;
            };
            // Only account bytes if the receiver is still waiting; a cancelled
            // or timed-out waiter drops its Receiver and `send` returns Err.
            let is_waiting = waiter.tx.send(waiter.bytes).is_ok();
            let granted = if is_waiting { waiter.bytes } else { 0 };
            self.change(state, &project, 0, granted);
        }
    }

    /// Takes a waiter out of the queue. `false` where its turn has come already.
    fn remove_waiter(&self, project: &Project, waiter_id: u64) -> bool {
        let mut state = self.state.lock();
        let of_it = state.projects.get_mut(project);
        let removed = of_it.and_then(|of_it| {
            let place = of_it.waiters.binary_search_by_key(&waiter_id, |w| w.id);
            of_it.waiters.remove(place.ok()?)
        });
        if removed.is_none() {
            return false;
        }
        self.change(&mut state, project, 0, 0);
        // Removing a large head waiter can unblock smaller waiters queued behind it.
        self.drain_waiters_locked(&mut state);
        true
    }

    fn release_bytes(&self, project: &Project, bytes: usize) {
        let mut state = self.state.lock();
        self.change(&mut state, project, bytes, 0);
        self.drain_waiters_locked(&mut state);
    }

    fn lease(self: &Arc<Self>, project: Project, held_bytes: usize) -> DecodeByteLease {
        DecodeByteLease {
            inner: Arc::clone(self),
            project,
            held_bytes,
            released: false,
        }
    }
}

/// Process-wide or isolated FIFO byte-weighted async semaphore for telemetry decoding.
#[derive(Clone)]
pub struct TelemetryDecodeByteBudget {
    inner: Arc<BudgetInner>,
    /// The places to unpack a body in, each counted as one.
    places: Arc<BudgetInner>,
}

impl fmt::Debug for TelemetryDecodeByteBudget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelemetryDecodeByteBudget")
            .field("max_bytes", &self.inner.max_bytes)
            .field("in_flight_bytes", &self.in_flight_bytes())
            .field("waiting_count", &self.waiting_count())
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
            inner: BudgetInner::new(limit, record_metrics),
            places: BudgetInner::new(PLACES_TO_UNPACK, record_metrics),
        }
    }

    /// Configured maximum in-flight decoded byte ceiling.
    #[cfg(any(test, feature = "testkit"))]
    pub fn max_bytes(&self) -> usize {
        self.inner.max_bytes
    }

    /// The most that several requests of one project hold.
    pub(crate) fn part(&self) -> usize {
        self.inner.part()
    }

    /// What is free beside a project that holds its part.
    pub(crate) fn beside_a_part(&self) -> usize {
        self.inner.max_bytes - self.inner.part()
    }

    /// Currently reserved in-flight bytes.
    pub fn in_flight_bytes(&self) -> usize {
        self.inner.state.lock().in_flight
    }

    /// Number of callers currently waiting, for a place or for bytes.
    pub fn waiting_count(&self) -> usize {
        let waiting = |queue: &BudgetInner| queue.state.lock().waiting();
        waiting(&self.places) + waiting(&self.inner)
    }

    /// A place to unpack a body in, to see what it comes to. It is kept until there is room for
    /// that. A request that has room already must not wait for one: those that have the places
    /// wait for its room.
    pub(crate) async fn place_to_unpack(
        &self,
        project_id: Option<&str>,
    ) -> Result<DecodeByteLease, TelemetryDecodeBudgetTimeoutError> {
        let timeout = Some(DEFAULT_DECODE_BUDGET_TIMEOUT);
        let project = project_id.map(Arc::from);
        self.places.acquire(project, 1, timeout).await
    }

    /// A lease of nothing, to grow.
    pub(crate) fn empty_lease(&self, project_id: Option<&str>) -> DecodeByteLease {
        self.inner.lease(project_id.map(Arc::from), 0)
    }

    /// Acquires `requested_bytes` of decode budget, waiting in FIFO order if
    /// needed until headroom is available or `timeout` elapses.
    pub async fn acquire(
        &self,
        requested_bytes: usize,
        timeout: Option<Duration>,
    ) -> Result<DecodeByteLease, TelemetryDecodeBudgetTimeoutError> {
        self.acquire_of(None, requested_bytes, timeout).await
    }

    /// As [`Self::acquire`], for a request of `project_id`: where the others of its project hold
    /// as much as one may, it waits for one of them.
    pub async fn acquire_of(
        &self,
        project_id: Option<&str>,
        requested_bytes: usize,
        timeout: Option<Duration>,
    ) -> Result<DecodeByteLease, TelemetryDecodeBudgetTimeoutError> {
        let project = project_id.map(Arc::from);
        self.inner.acquire(project, requested_bytes, timeout).await
    }
}

impl BudgetInner {
    /// [`TelemetryDecodeByteBudget::acquire_of`].
    async fn acquire(
        self: &Arc<Self>,
        project: Project,
        requested_bytes: usize,
        timeout: Option<Duration>,
    ) -> Result<DecodeByteLease, TelemetryDecodeBudgetTimeoutError> {
        let (waiter_id, mut rx) = {
            let mut state = self.state.lock();
            let id = state.next_waiter_id;
            state.next_waiter_id = state.next_waiter_id.wrapping_add(1);
            let (tx, rx) = oneshot::channel();
            let of_it = state.projects.entry(project.clone()).or_default();
            of_it.waiters.push_back(Waiter {
                id,
                bytes: requested_bytes,
                tx,
            });
            self.drain_waiters_locked(&mut state);
            (id, rx)
        };
        if let Ok(granted) = rx.try_recv() {
            return Ok(self.lease(project, granted));
        }

        let wait_started = Instant::now();
        let mut guard = WaiterCancelGuard {
            inner: Arc::clone(self),
            project: project.clone(),
            waiter_id,
            bytes: requested_bytes,
            armed: true,
        };

        let wait_result = match timeout.filter(|d| !d.is_zero()) {
            Some(limit) => match tokio::time::timeout(limit, &mut rx).await {
                Ok(Ok(granted)) => Ok(granted),
                Ok(Err(_closed)) => Err(TelemetryDecodeBudgetTimeoutError),
                Err(_elapsed) => {
                    guard.disarm();
                    self.remove_waiter(&project, waiter_id);
                    // Handle the narrow race where `drain_waiters_locked` sent a
                    // grant just as the timeout fired so we never leak bytes.
                    if let Ok(granted) = rx.try_recv() {
                        self.release_bytes(&project, granted);
                    }
                    Err(TelemetryDecodeBudgetTimeoutError)
                }
            },
            None => rx
                .await
                .map_err(|_closed| TelemetryDecodeBudgetTimeoutError),
        };

        guard.disarm();
        if self.record_metrics {
            telemetry_ingest::DECODE_BUDGET_WAIT_DURATION
                .record(wait_started.elapsed().as_secs_f64() * 1000.0, &[]);
        }

        let granted_bytes = wait_result?;
        Ok(self.lease(project, granted_bytes))
    }
}

/// Ensures that cancelling an in-progress `acquire()` future removes the waiter
/// from the FIFO queue and unblocks smaller waiters queued behind it, or gives back the bytes it
/// was granted if its turn came just before.
struct WaiterCancelGuard {
    inner: Arc<BudgetInner>,
    project: Project,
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
        if self.armed && !self.inner.remove_waiter(&self.project, self.waiter_id) {
            self.inner.release_bytes(&self.project, self.bytes);
        }
    }
}

/// RAII lease representing bytes currently held in a [`TelemetryDecodeByteBudget`].
pub struct DecodeByteLease {
    inner: Arc<BudgetInner>,
    project: Project,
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

    /// Makes this lease one of `bytes`, for a request that is read already and turns out to take
    /// more than it waited for. All leases may come to twice the budget that way, and those of
    /// one project to twice its part: held to the budget itself, none could grow while others
    /// wait, as those take all that is given back. `false`, with nothing changed, where there is
    /// no room.
    #[must_use]
    pub(crate) fn grow(&mut self, bytes: usize) -> bool {
        let mut state = self.inner.state.lock();
        let has_room = |held: usize, most: usize| {
            let others = held.saturating_sub(self.held_bytes);
            others == 0 || others.saturating_add(bytes) <= most.saturating_mul(2)
        };
        let of_project = self.project.is_some().then(|| state.held_by(&self.project));
        if !has_room(state.in_flight, self.inner.max_bytes)
            || !has_room(of_project.unwrap_or_default(), self.inner.part())
        {
            return false;
        }
        let project = &self.project;
        self.inner
            .change(&mut state, project, self.held_bytes, bytes);
        self.held_bytes = bytes;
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
        self.inner.release_bytes(&self.project, held);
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
    let weak_waiting = Arc::downgrade(budget);
    telemetry_ingest::DECODE_BUDGET_WAITING.observe(move || {
        weak_waiting
            .upgrade()
            .map(|budget| vec![(budget.waiting_count() as f64, Vec::new())])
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
    async fn fifo_admission_release_wakes_waiters_and_drains(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let budget = TelemetryDecodeByteBudget::new(100);
        let lease1 = budget.acquire(30, None).await?;
        let first_to_end = budget.acquire(50, None).await?;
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

        // The first to end frees 50 bytes: wakes waiter2 (50) AND waiter3 (10) -> 30+50+10=90 <= 100!
        drop(first_to_end);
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
    async fn a_project_leaves_a_part_to_the_others() -> Result<(), Box<dyn std::error::Error>> {
        let budget = TelemetryDecodeByteBudget::new(100);
        let minute = Some(Duration::from_secs(60));
        let of_shop = |bytes| budget.acquire_of(Some("shop"), bytes, minute);
        let of_bank = |bytes| budget.acquire_of(Some("bank"), bytes, minute);
        let soon = Duration::from_millis(1);

        let first = of_shop(40).await?;
        let second = of_shop(35).await?;
        let mut third = Box::pin(of_shop(30));
        let mut fourth = Box::pin(of_shop(1));
        for waiting in [&mut third, &mut fourth] {
            let answered = tokio::time::timeout(soon, waiting).await;
            assert!(answered.is_err());
        }
        // Another project does not wait behind these.
        let other = of_bank(25).await?;
        assert_eq!((budget.in_flight_bytes(), budget.waiting_count()), (100, 2));

        // They wait for one of their own, and have their turns as they came.
        drop(other);
        assert_eq!((budget.in_flight_bytes(), budget.waiting_count()), (75, 2));
        drop(second);
        let (third, fourth) = (third.await?, fourth.await?);
        assert_eq!((third.bytes(), fourth.bytes()), (30, 1));
        assert_eq!(budget.in_flight_bytes(), 71);
        drop((first, third, fourth));

        // One request may take it all, as before.
        assert_eq!(of_shop(100).await?.bytes(), 100);
        assert_eq!(budget.in_flight_bytes(), 0);
        assert!(budget.inner.state.lock().projects.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn what_a_project_grows_to_is_not_at_the_expense_of_the_others(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let budget = TelemetryDecodeByteBudget::new(100);
        let soon = Some(Duration::from_millis(1));
        let of_shop = |bytes| budget.acquire_of(Some("shop"), bytes, soon);
        let of_bank = |bytes| budget.acquire_of(Some("bank"), bytes, soon);

        let (mut large, small) = (of_shop(40).await?, of_shop(30).await?);
        // Both together come to twice the project's part at most.
        assert!(!large.grow(121) && large.grow(120));
        assert_eq!(budget.in_flight_bytes(), 150);
        assert!(of_shop(1).await.is_err());
        let other = of_bank(25).await?;
        assert!(of_bank(1).await.is_err());

        drop(large);
        assert!(of_bank(45).await.is_ok());
        drop((small, other));
        assert_eq!(budget.in_flight_bytes(), 0);
        assert_eq!(budget.inner.state.lock().counted, 0);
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
    async fn growth_explicit_release_cancel_guard_and_global_budget(
    ) -> Result<(), Box<dyn std::error::Error>> {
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
        assert!(lease.grow(80));
        assert_eq!(budget.in_flight_bytes(), 80);

        // A lease beside another grows no further than twice the budget, and keeps what it had.
        let mut other = budget.acquire(10, None).await?;
        assert!(!other.grow(130));
        assert_eq!((other.bytes(), budget.in_flight_bytes()), (10, 90));
        assert!(other.grow(120));
        assert_eq!(budget.in_flight_bytes(), 200);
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
