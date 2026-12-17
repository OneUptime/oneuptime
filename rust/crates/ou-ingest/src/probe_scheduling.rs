//! THE PROBES' SCHEDULING REQUESTS (Node's `ProbeSchedulingLimiter.ts`,
//! `KeyedConcurrencyLimiter.ts`, `ProbeSchedulingLane.ts`, `ProbeSchedulingReconnect.ts` and
//! the App's `ProbeScheduling` middleware, at 9d77202ce4e; issues #7920, #10819, #11121).
//!
//! Every worker of every probe replica asks the `app` servers for work on a timer: the
//! monitors due (`/monitor/list`), the monitor tests people asked for
//! (`/monitor-test/list`), the network devices due (`/probe/network-device/list`), and the
//! rest of its work - discovery scans, diagnostics, captures, collections, checks. Each holds
//! a database connection while it runs, so they run in lanes ([`ProbeSchedulingLane`]), each
//! with slots and a queue of its own, and the rest wait in their lane without one:
//!
//! - A released slot goes to the waiting probe that holds the fewest slots of the lane now,
//!   the first to arrive of those: probes that compete end up with equal shares, however
//!   many replicas and workers each runs, and a probe alone may use every slot.
//! - The queue is bounded, per process and per probe. A request that finds it full is
//!   answered busy at once (`queue-full`), and so is one that waited longer than
//!   [`PROBE_SCHEDULING_MAX_WAIT`] (`waited-too-long`): what it would have been handed stays
//!   due for its next request. A request whose probe hangs up while it waits gives its place
//!   up and never runs.
//! - While a lane has requests waiting, the answer to a request it ran asks the probe's
//!   connection to reconnect (`Connection: close`), at most one answer of a lane every
//!   [`PROBE_SCHEDULING_RECONNECT_EVERY`]: probes and nginx keep their connections open,
//!   and kube-proxy sends a connection, not a request, to a pod, so without it the probes'
//!   requests kept going to the pods that were there when they connected, and the `app` pods
//!   added for them got almost none ([`ProbeSchedulingReconnect`]).
//!
//! Per process, as the pool it protects is: the bound for a fleet is this times the `app`
//! replicas.

use ou_config::{ConfigWarning, EnvSource};
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// The share of the PostgreSQL pool the work, monitor list and network device lanes may each
/// hold by default (`PROBE_SCHEDULING_SHARE_OF_POOL`).
const PROBE_SCHEDULING_SHARE_OF_POOL: f64 = 0.2;
/// The share of it the Test Monitor lane holds by default, and the most it holds by default
/// (`MONITOR_TEST_SHARE_OF_POOL`, `DEFAULT_PROBE_SCHEDULING_MONITOR_TEST_REQUESTS`).
const MONITOR_TEST_SHARE_OF_POOL: f64 = 0.05;
const DEFAULT_MONITOR_TEST_REQUESTS: usize = 2;

/// How many probe requests a process runs at once, lane by lane (`computeConnectionShares` of
/// Node's `ConnectionShares.ts`): `PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` for the work,
/// monitor list and network device lanes, `PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS`
/// for Test Monitor, each a share of the PostgreSQL pool unless it is set, and never more than
/// the pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeSchedulingShares {
    pub requests: usize,
    pub monitor_tests: usize,
}

impl ProbeSchedulingShares {
    /// The shares of a pool of `pool_size` connections, as `env` sets them.
    pub fn from_env(env: &EnvSource, pool_size: u32, warnings: &mut Vec<ConfigWarning>) -> Self {
        let pool = usize::try_from(pool_size.max(1)).unwrap_or(1);
        let share = |of_pool: f64| ((pool as f64 * of_pool).round() as usize).max(1);
        let mut read = |key: &str, default: usize| -> usize {
            let fallback = i64::try_from(default).unwrap_or(1);
            let value = env.parse_int(key, fallback, Some(1), None, warnings);
            usize::try_from(value).unwrap_or(default).clamp(1, pool)
        };
        Self {
            requests: read(
                "PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS",
                share(PROBE_SCHEDULING_SHARE_OF_POOL),
            ),
            monitor_tests: read(
                "PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS",
                share(MONITOR_TEST_SHARE_OF_POOL).min(DEFAULT_MONITOR_TEST_REQUESTS),
            ),
        }
    }
}

/// The longest a scheduling request waits for a slot before it is answered busy
/// (`PROBE_SCHEDULING_MAX_WAIT_MS`).
pub const PROBE_SCHEDULING_MAX_WAIT: Duration = Duration::from_millis(5000);

/// The least time between two answers of a lane that ask the probe's connection to
/// reconnect (`PROBE_SCHEDULING_RECONNECT_EVERY_MS`).
pub const PROBE_SCHEDULING_RECONNECT_EVERY: Duration = Duration::from_millis(100);

/// The busy warning in the server log, at most once in this long per lane
/// (`PROBE_SCHEDULING_BUSY_WARNING_EVERY_MS`).
pub const PROBE_SCHEDULING_BUSY_WARNING_EVERY: Duration = Duration::from_secs(60);

/// What a probe that retries when busy is answered with, with a 429
/// (`PROBE_SCHEDULING_BUSY_MESSAGE`).
pub const PROBE_SCHEDULING_BUSY_MESSAGE: &str =
    "This OneUptime server is busy handing out work to probes. The probe asks again at its next tick.";

/// The Retry-After of that 429 (`PROBE_SCHEDULING_BUSY_RETRY_AFTER_SECONDS`).
pub const PROBE_SCHEDULING_BUSY_RETRY_AFTER_SECS: u64 = 10;

/// A lane of the probes' scheduling requests: each has slots and a queue of its own, so one
/// never waits behind another (`ProbeSchedulingLane`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProbeSchedulingLane {
    /// The rest of the work the probes ask for on their own timers - discovery scans,
    /// diagnostics, captures, collections, checks, Data Security and Data Observability.
    Work,
    /// Monitor check dispatch (`POST /monitor/list`), in a lane of its own so the other
    /// work never starves it (#11745).
    MonitorList,
    /// Network device poll dispatch (`POST /probe/network-device/list`), in a lane of its
    /// own so the other work never starves it (#12027).
    NetworkDevices,
    /// Test Monitor runs (`POST /monitor-test/list`): someone waits on the Dashboard for
    /// each.
    MonitorTest,
}

impl ProbeSchedulingLane {
    /// Every lane (`PROBE_SCHEDULING_LANES`).
    pub const ALL: [Self; 4] = [
        Self::Work,
        Self::MonitorList,
        Self::NetworkDevices,
        Self::MonitorTest,
    ];

    /// The lane as OneUptime's own metrics and `/metrics/probe-scheduling` name it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Work => "work",
            Self::MonitorList => "monitor-list",
            Self::NetworkDevices => "network-devices",
            Self::MonitorTest => "monitor-tests",
        }
    }

    /// The lane as the busy warning says it (`LANE_NAME`).
    const fn words(self) -> &'static str {
        match self {
            Self::Work => "work",
            Self::MonitorList => "monitor list",
            Self::NetworkDevices => "network device",
            Self::MonitorTest => "monitor test",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Work => 0,
            Self::MonitorList => 1,
            Self::NetworkDevices => 2,
            Self::MonitorTest => 3,
        }
    }
}

/// How much of a lane runs at once, and how much waits (`KeyedConcurrencyLimits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyedLimits {
    /// Requests holding a slot at once in this process.
    pub max_running: usize,
    /// Of those, at most this many for one probe.
    pub max_running_per_key: usize,
    /// Requests waiting for a slot in this process; one more is refused.
    pub max_waiting: usize,
    /// Of those, at most this many for one probe, so it cannot fill the queue.
    pub max_waiting_per_key: usize,
    /// The longest a request waits for a slot before it is refused.
    pub max_wait: Duration,
}

impl KeyedLimits {
    /// A work lane that runs `max_concurrent` requests at once: any one probe may hold every
    /// slot, and the queue holds ten times the slots, five times for one probe
    /// (`probeSchedulingLimits`).
    pub fn probe_scheduling(max_concurrent: usize) -> Self {
        let max_running = max_concurrent.max(1);
        Self {
            max_running,
            max_running_per_key: max_running,
            max_waiting: max_running.saturating_mul(10),
            max_waiting_per_key: max_running.saturating_mul(5),
            max_wait: PROBE_SCHEDULING_MAX_WAIT,
        }
    }

    /// The Test Monitor lane, running `max_concurrent` at once: every probe replica has at
    /// most one in flight, so the queue holds a large fleet's (`monitorTestLaneLimits`).
    pub fn monitor_tests(max_concurrent: usize) -> Self {
        let max_running = max_concurrent.max(1);
        let max_waiting = max_running.saturating_mul(50).max(200);
        Self {
            max_running,
            max_running_per_key: max_running,
            max_waiting,
            max_waiting_per_key: max_waiting,
            max_wait: PROBE_SCHEDULING_MAX_WAIT,
        }
    }
}

/// Why a request was answered busy (`KeyedConcurrencyRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulingRefusal {
    /// The queue - the process's, or its probe's - was full when it arrived.
    QueueFull,
    /// It waited its whole wait limit for a slot.
    WaitedTooLong,
}

impl SchedulingRefusal {
    /// The `reason` it is counted with.
    pub const fn reason(self) -> &'static str {
        match self {
            Self::QueueFull => "queue-full",
            Self::WaitedTooLong => "waited-too-long",
        }
    }

    /// Whether the queue was full.
    pub const fn is_queue_full(self) -> bool {
        matches!(self, Self::QueueFull)
    }
}

impl std::fmt::Display for SchedulingRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(PROBE_SCHEDULING_BUSY_MESSAGE)?;
        write!(f, " ({})", self.reason())
    }
}

impl std::error::Error for SchedulingRefusal {}

#[derive(Debug)]
struct Waiter {
    id: u64,
    key: Arc<str>,
    sender: oneshot::Sender<SchedulingSlot>,
}

/// One lane's slots and queue. Between calls no waiter could start: the lane is full, or
/// its probe is.
#[derive(Debug, Default)]
struct LaneState {
    running: usize,
    running_by_key: HashMap<Arc<str>, usize>,
    /// Arrival order.
    waiting: VecDeque<Waiter>,
    waiting_by_key: HashMap<Arc<str>, usize>,
    next_id: u64,
}

impl LaneState {
    fn running_of(&self, key: &str) -> usize {
        self.running_by_key.get(key).copied().unwrap_or(0)
    }

    fn waiting_of(&self, key: &str) -> usize {
        self.waiting_by_key.get(key).copied().unwrap_or(0)
    }

    fn take(&mut self, key: &Arc<str>) {
        self.running += 1;
        *self.running_by_key.entry(Arc::clone(key)).or_insert(0) += 1;
    }

    fn give_back(&mut self, key: &str) {
        self.running = self.running.saturating_sub(1);
        if let Some(count) = self.running_by_key.get_mut(key) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.running_by_key.remove(key);
            }
        }
    }

    fn stop_waiting(&mut self, key: &str) {
        if let Some(count) = self.waiting_by_key.get_mut(key) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.waiting_by_key.remove(key);
            }
        }
    }
}

/// A lane's slots, shared fairly among the probes asking (`KeyedConcurrencyLimiter`, in
/// its fewest-running order).
#[derive(Debug)]
struct KeyedLane {
    lane: ProbeSchedulingLane,
    limits: KeyedLimits,
    state: Mutex<LaneState>,
}

impl KeyedLane {
    fn new(lane: ProbeSchedulingLane, limits: KeyedLimits) -> Arc<Self> {
        Arc::new(Self {
            lane,
            limits,
            state: Mutex::new(LaneState::default()),
        })
    }

    fn can_start(&self, state: &LaneState, key: &str) -> bool {
        state.running < self.limits.max_running
            && state.running_of(key) < self.limits.max_running_per_key
    }

    fn slot(self: &Arc<Self>, key: Arc<str>) -> SchedulingSlot {
        SchedulingSlot {
            lane: Some(Arc::clone(self)),
            key,
        }
    }

    /// A slot for `key` if one may start now, without waiting.
    fn try_start(self: &Arc<Self>, key: &str) -> Option<SchedulingSlot> {
        let key: Arc<str> = Arc::from(key);
        let mut state = self.state.lock();
        if !self.can_start(&state, &key) {
            return None;
        }
        state.take(&key);
        Some(self.slot(key))
    }

    /// A slot for `key`: at once when one may start, else once one comes free, within the
    /// lane's wait limit. Refused when the queue is full or the wait too long; dropped while
    /// it waits, the request leaves the queue.
    async fn acquire(self: &Arc<Self>, key: &str) -> Result<SchedulingSlot, SchedulingRefusal> {
        let key: Arc<str> = Arc::from(key);
        let (id, receiver) = {
            let mut state = self.state.lock();
            if self.can_start(&state, &key) {
                state.take(&key);
                return Ok(self.slot(key));
            }
            if state.waiting.len() >= self.limits.max_waiting
                || state.waiting_of(&key) >= self.limits.max_waiting_per_key
            {
                return Err(SchedulingRefusal::QueueFull);
            }
            let (sender, receiver) = oneshot::channel();
            let id = state.next_id;
            state.next_id = state.next_id.wrapping_add(1);
            *state.waiting_by_key.entry(Arc::clone(&key)).or_insert(0) += 1;
            state.waiting.push_back(Waiter {
                id,
                key: Arc::clone(&key),
                sender,
            });
            (id, receiver)
        };
        let mut waiting = WaitingRequest {
            lane: Arc::clone(self),
            id,
            receiver: Some(receiver),
        };
        waiting.wait(self.limits.max_wait).await
    }

    /// Takes the waiter `id` out of the queue, if it is still in it.
    fn leave(&self, id: u64) -> bool {
        let mut state = self.state.lock();
        let Some(at) = state.waiting.iter().position(|waiter| waiter.id == id) else {
            return false;
        };
        if let Some(waiter) = state.waiting.remove(at) {
            state.stop_waiting(&waiter.key);
        }
        true
    }

    /// Gives `key`'s slot back, and hands free slots to the waiters.
    fn release(self: &Arc<Self>, key: &str) {
        let started = {
            let mut state = self.state.lock();
            state.give_back(key);
            self.pick_waiters(&mut state)
        };
        self.hand_over(started);
    }

    /// One slot at a time, to the waiter whose probe holds the fewest now - the first to
    /// arrive of those - while a waiter may start (`startWaitersOfFewestRunningKeys`). The
    /// queue is bounded, so this stays a short walk.
    fn pick_waiters(&self, state: &mut LaneState) -> Vec<Waiter> {
        let mut started = Vec::new();
        loop {
            let mut chosen: Option<(usize, usize)> = None;
            for (at, waiter) in state.waiting.iter().enumerate() {
                let running = state.running_of(&waiter.key);
                if self.can_start(state, &waiter.key)
                    && chosen.is_none_or(|(_, fewest)| running < fewest)
                {
                    chosen = Some((at, running));
                }
            }
            let Some(waiter) = chosen.and_then(|(at, _)| state.waiting.remove(at)) else {
                return started;
            };
            state.stop_waiting(&waiter.key);
            state.take(&waiter.key);
            started.push(waiter);
        }
    }

    fn hand_over(self: &Arc<Self>, started: Vec<Waiter>) {
        for waiter in started {
            if let Err(mut unclaimed) = waiter.sender.send(self.slot(Arc::clone(&waiter.key))) {
                // It gave up just as its turn came: the slot goes to the next one.
                unclaimed.lane = None;
                self.release(&waiter.key);
            }
        }
    }

    fn running(&self) -> usize {
        self.state.lock().running
    }

    fn waiting(&self) -> usize {
        self.state.lock().waiting.len()
    }
}

/// A request waiting in a lane's queue. Dropped - its probe hung up - it leaves the queue,
/// and a slot handed to it meanwhile goes back.
struct WaitingRequest {
    lane: Arc<KeyedLane>,
    id: u64,
    receiver: Option<oneshot::Receiver<SchedulingSlot>>,
}

impl WaitingRequest {
    async fn wait(&mut self, max_wait: Duration) -> Result<SchedulingSlot, SchedulingRefusal> {
        let Some(receiver) = self.receiver.as_mut() else {
            return Err(SchedulingRefusal::WaitedTooLong);
        };
        let waited = tokio::time::timeout(max_wait, receiver).await;
        match waited {
            Ok(Ok(slot)) => {
                self.receiver = None;
                Ok(slot)
            }
            Ok(Err(_)) => {
                self.receiver = None;
                Err(SchedulingRefusal::WaitedTooLong)
            }
            Err(_) => {
                if self.lane.leave(self.id) {
                    self.receiver = None;
                    return Err(SchedulingRefusal::WaitedTooLong);
                }
                // Handed a slot as its wait ran out: it takes it.
                match self.receiver.take().map(|mut receiver| receiver.try_recv()) {
                    Some(Ok(slot)) => Ok(slot),
                    _ => Err(SchedulingRefusal::WaitedTooLong),
                }
            }
        }
    }
}

impl Drop for WaitingRequest {
    fn drop(&mut self) {
        if let Some(receiver) = self.receiver.take() {
            self.lane.leave(self.id);
            // Outside the lane's lock: a slot handed over meanwhile goes back as it drops.
            drop(receiver);
        }
    }
}

/// A slot of a lane, given back when it is dropped.
#[derive(Debug)]
pub struct SchedulingSlot {
    lane: Option<Arc<KeyedLane>>,
    key: Arc<str>,
}

impl SchedulingSlot {
    /// The lane it is a slot of.
    pub fn lane(&self) -> Option<ProbeSchedulingLane> {
        self.lane.as_ref().map(|lane| lane.lane)
    }
}

impl Drop for SchedulingSlot {
    fn drop(&mut self) {
        if let Some(lane) = self.lane.take() {
            lane.release(&self.key);
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct BusyWarning {
    busy_since_last_warning: u64,
    last_warned_at: Option<Instant>,
}

/// The process's probe scheduling limit: its lanes (`ProbeSchedulingLimiter`).
#[derive(Debug)]
pub struct ProbeSchedulingLimiter {
    lanes: [Arc<KeyedLane>; 4],
    busy_warnings: Mutex<[BusyWarning; 4]>,
}

impl Default for ProbeSchedulingLimiter {
    fn default() -> Self {
        Self::new(32, 32, 16)
    }
}

impl ProbeSchedulingLimiter {
    /// The lanes of a process with these shares.
    pub fn of_shares(shares: ProbeSchedulingShares) -> Self {
        Self::new(shares.requests, shares.requests, shares.monitor_tests)
    }

    /// The lanes of a process that runs `work_cap` work requests, `monitor_list_cap` monitor
    /// list requests and `monitor_test_cap` Test Monitor requests at once. The network device
    /// lane runs as many as the work lane, as Node's did.
    pub fn new(work_cap: usize, monitor_list_cap: usize, monitor_test_cap: usize) -> Self {
        Self::with_limits(
            KeyedLimits::probe_scheduling(work_cap),
            KeyedLimits::probe_scheduling(monitor_list_cap),
            KeyedLimits::probe_scheduling(work_cap),
            KeyedLimits::monitor_tests(monitor_test_cap),
        )
    }

    /// The lanes with the limits given, lane by lane.
    pub fn with_limits(
        work: KeyedLimits,
        monitor_list: KeyedLimits,
        network_devices: KeyedLimits,
        monitor_tests: KeyedLimits,
    ) -> Self {
        Self {
            lanes: [
                KeyedLane::new(ProbeSchedulingLane::Work, work),
                KeyedLane::new(ProbeSchedulingLane::MonitorList, monitor_list),
                KeyedLane::new(ProbeSchedulingLane::NetworkDevices, network_devices),
                KeyedLane::new(ProbeSchedulingLane::MonitorTest, monitor_tests),
            ],
            busy_warnings: Mutex::new([BusyWarning::default(); 4]),
        }
    }

    fn lane(&self, lane: ProbeSchedulingLane) -> &Arc<KeyedLane> {
        &self.lanes[lane.index()]
    }

    /// The limits of `lane`.
    pub fn limits(&self, lane: ProbeSchedulingLane) -> KeyedLimits {
        self.lane(lane).limits
    }

    /// A slot of `lane` if one is free now, without waiting: what a test holds to fill a lane.
    pub fn try_acquire(&self, lane: ProbeSchedulingLane) -> Option<SchedulingSlot> {
        self.lane(lane).try_start("")
    }

    /// A slot of `lane` for the probe `probe_key`, once one is free: answered at once when
    /// one is, refused when the queue is full or the wait too long.
    pub async fn acquire(
        &self,
        lane: ProbeSchedulingLane,
        probe_key: &str,
    ) -> Result<SchedulingSlot, SchedulingRefusal> {
        self.lane(lane).acquire(probe_key).await
    }

    /// The requests of `lane` running now.
    pub fn active_count(&self, lane: ProbeSchedulingLane) -> usize {
        self.lane(lane).running()
    }

    /// The requests of `lane` waiting now for a slot: its queue's depth.
    pub fn waiting_count(&self, lane: ProbeSchedulingLane) -> usize {
        self.lane(lane).waiting()
    }

    /// Says in the server log that probe requests are being answered busy in `lane`, at most
    /// once a minute per lane, with how many since it last said so (`noteBusy`).
    pub fn note_busy(&self, lane: ProbeSchedulingLane) {
        let since_last = {
            let mut warnings = self.busy_warnings.lock();
            let warning = &mut warnings[lane.index()];
            warning.busy_since_last_warning += 1;
            let now = Instant::now();
            if warning.last_warned_at.is_some_and(|at| {
                now.saturating_duration_since(at) < PROBE_SCHEDULING_BUSY_WARNING_EVERY
            }) {
                return;
            }
            warning.last_warned_at = Some(now);
            std::mem::take(&mut warning.busy_since_last_warning)
        };
        tracing::warn!(
            "Probe scheduling is at its limit in this process: {} requests running and {} \
             waiting in the {} lane ({} at once, shared fairly among the probes asking). \
             {since_last} probe request(s) answered busy since the last report; what they \
             would have been handed stays due, and the probes ask again at their next tick. \
             /metrics/probe-scheduling says how long requests wait and how late monitors are \
             handed out.",
            self.active_count(lane),
            self.waiting_count(lane),
            lane.words(),
            self.limits(lane).max_running,
        );
    }
}

/// When the answer to a request of a lane asks the probe's connection to reconnect
/// (`ProbeSchedulingReconnect`): requests are waiting for one of the lane's slots in this
/// process, and no answer of the lane asked in the last [`PROBE_SCHEDULING_RECONNECT_EVERY`].
/// A pod sheds a few connections a second while it is backed up, enough to spread them over
/// the pods within seconds, and never a connection per request.
#[derive(Debug)]
pub struct ProbeSchedulingReconnect {
    every: Duration,
    last_asked: Mutex<HashMap<ProbeSchedulingLane, Instant>>,
}

impl Default for ProbeSchedulingReconnect {
    fn default() -> Self {
        Self::new(PROBE_SCHEDULING_RECONNECT_EVERY)
    }
}

impl ProbeSchedulingReconnect {
    /// At most one ask a lane every `every`.
    pub fn new(every: Duration) -> Self {
        Self {
            every,
            last_asked: Mutex::new(HashMap::new()),
        }
    }

    /// Whether the answer to a request of `lane`, with `waiting` requests in its queue,
    /// asks its client to reconnect. A yes counts as the lane's ask.
    pub fn should_ask_to_reconnect(&self, lane: ProbeSchedulingLane, waiting: usize) -> bool {
        if waiting == 0 {
            return false;
        }
        let now = Instant::now();
        let mut last_asked = self.last_asked.lock();
        if last_asked
            .get(&lane)
            .is_some_and(|at| now.saturating_duration_since(*at) < self.every)
        {
            return false;
        }
        last_asked.insert(lane, now);
        true
    }
}

tokio::task_local! {
    /// The slot of the request being answered, kept until its answer is decided
    /// ([`hold_until_answered`]).
    static ANSWERING: Mutex<Option<SchedulingSlot>>;
}

/// Keeps `slot` until the answer of the request being served is decided, where
/// [`while_answering`] serves it, so the answer says what waits behind it as it goes, as
/// Node's `beforeAnswerHeaders` did. Elsewhere it is handed back, to be held as long as the
/// caller holds it.
pub fn hold_until_answered(slot: SchedulingSlot) -> Option<SchedulingSlot> {
    let mut slot = Some(slot);
    let replaced =
        ANSWERING.try_with(|answering| std::mem::replace(&mut *answering.lock(), slot.take()));
    // A slot kept before it (each request takes one) goes back, outside the cell's lock.
    drop(replaced);
    slot
}

/// Serves `answer`, and hands back with its outcome the slot the request held, if it was
/// given one ([`hold_until_answered`]).
pub async fn while_answering<T>(
    answer: impl std::future::Future<Output = T>,
) -> (T, Option<SchedulingSlot>) {
    ANSWERING
        .scope(Mutex::new(None), async move {
            let answered = answer.await;
            let slot = ANSWERING
                .try_with(|answering| answering.lock().take())
                .ok()
                .flatten();
            (answered, slot)
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn limits(running: usize, waiting: usize, max_wait: Duration) -> KeyedLimits {
        KeyedLimits {
            max_running: running,
            max_running_per_key: running,
            max_waiting: waiting,
            max_waiting_per_key: waiting,
            max_wait,
        }
    }

    fn limiter(lane: KeyedLimits) -> Arc<ProbeSchedulingLimiter> {
        Arc::new(ProbeSchedulingLimiter::with_limits(lane, lane, lane, lane))
    }

    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    #[test]
    fn the_lanes_and_limits_are_node_s() {
        assert_eq!(
            ProbeSchedulingLane::ALL.map(ProbeSchedulingLane::name),
            ["work", "monitor-list", "network-devices", "monitor-tests"]
        );
        assert_eq!(
            KeyedLimits::probe_scheduling(10),
            KeyedLimits {
                max_running: 10,
                max_running_per_key: 10,
                max_waiting: 100,
                max_waiting_per_key: 50,
                max_wait: Duration::from_millis(5000),
            }
        );
        let tests = KeyedLimits::monitor_tests(2);
        assert_eq!(
            (
                tests.max_running,
                tests.max_waiting,
                tests.max_waiting_per_key
            ),
            (2, 200, 200)
        );
        assert_eq!(KeyedLimits::monitor_tests(8).max_waiting, 400);
        assert_eq!(KeyedLimits::probe_scheduling(0).max_running, 1);
        // The network device lane runs as many as the work lane.
        let default = ProbeSchedulingLimiter::default();
        assert_eq!(
            default.limits(ProbeSchedulingLane::NetworkDevices),
            default.limits(ProbeSchedulingLane::Work)
        );
    }

    #[tokio::test]
    async fn a_request_waits_for_the_slot_a_finished_one_gives_back() -> TestResult {
        let limits = limiter(limits(1, 5, Duration::from_secs(5)));
        let first = limits
            .acquire(ProbeSchedulingLane::MonitorList, "probe-a")
            .await?;
        let waiting = {
            let limits = Arc::clone(&limits);
            tokio::spawn(async move {
                limits
                    .acquire(ProbeSchedulingLane::MonitorList, "probe-b")
                    .await
            })
        };
        settle().await;
        assert_eq!(limits.waiting_count(ProbeSchedulingLane::MonitorList), 1);
        // Lanes wait apart: the work lane still has its slot.
        assert!(limits.try_acquire(ProbeSchedulingLane::Work).is_some());
        drop(first);
        let second = waiting.await??;
        assert_eq!(second.lane(), Some(ProbeSchedulingLane::MonitorList));
        assert_eq!(
            (
                limits.active_count(ProbeSchedulingLane::MonitorList),
                limits.waiting_count(ProbeSchedulingLane::MonitorList)
            ),
            (1, 0)
        );
        drop(second);
        assert_eq!(limits.active_count(ProbeSchedulingLane::MonitorList), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_full_queue_and_a_wait_too_long_are_refused() -> TestResult {
        let limits = limiter(limits(1, 1, Duration::from_millis(50)));
        let running = limits.acquire(ProbeSchedulingLane::Work, "probe-a").await?;
        let waiting = {
            let limits = Arc::clone(&limits);
            tokio::spawn(async move { limits.acquire(ProbeSchedulingLane::Work, "probe-b").await })
        };
        settle().await;
        assert_eq!(
            limits
                .acquire(ProbeSchedulingLane::Work, "probe-c")
                .await
                .err(),
            Some(SchedulingRefusal::QueueFull)
        );
        assert_eq!(waiting.await?.err(), Some(SchedulingRefusal::WaitedTooLong));
        assert_eq!(limits.waiting_count(ProbeSchedulingLane::Work), 0);
        drop(running);
        Ok(())
    }

    #[tokio::test]
    async fn one_probe_cannot_fill_the_queue() -> TestResult {
        let lane = KeyedLimits {
            max_running: 1,
            max_running_per_key: 1,
            max_waiting: 10,
            max_waiting_per_key: 1,
            max_wait: Duration::from_secs(5),
        };
        let limits = limiter(lane);
        let running = limits.acquire(ProbeSchedulingLane::Work, "probe-a").await?;
        let waiting = {
            let limits = Arc::clone(&limits);
            tokio::spawn(async move { limits.acquire(ProbeSchedulingLane::Work, "probe-a").await })
        };
        settle().await;
        assert_eq!(
            limits
                .acquire(ProbeSchedulingLane::Work, "probe-a")
                .await
                .err(),
            Some(SchedulingRefusal::QueueFull)
        );
        drop(running);
        drop(waiting.await??);
        Ok(())
    }

    #[tokio::test]
    async fn a_released_slot_goes_to_the_probe_that_holds_the_fewest() -> TestResult {
        let limits = limiter(limits(2, 10, Duration::from_secs(5)));
        let a1 = limits.acquire(ProbeSchedulingLane::Work, "probe-a").await?;
        let b1 = limits.acquire(ProbeSchedulingLane::Work, "probe-b").await?;
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut tasks = Vec::new();
        // probe-a asks first, twice; probe-c after it.
        for key in ["probe-a", "probe-a", "probe-c"] {
            let limits = Arc::clone(&limits);
            let order = Arc::clone(&order);
            tasks.push(tokio::spawn(async move {
                let slot = limits.acquire(ProbeSchedulingLane::Work, key).await;
                order.lock().push(key);
                slot
            }));
            settle().await;
        }
        assert_eq!(limits.waiting_count(ProbeSchedulingLane::Work), 3);
        // probe-a still holds one: probe-c, which holds none, goes first.
        drop(b1);
        settle().await;
        assert_eq!(*order.lock(), ["probe-c"]);
        drop(a1);
        settle().await;
        assert_eq!(*order.lock(), ["probe-c", "probe-a"]);
        for task in tasks {
            drop(task.await?);
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_request_dropped_while_it_waits_gives_its_place_up() -> TestResult {
        let limits = limiter(limits(1, 5, Duration::from_secs(5)));
        let running = limits.acquire(ProbeSchedulingLane::Work, "probe-a").await?;
        let gone = {
            let limits = Arc::clone(&limits);
            tokio::spawn(async move { limits.acquire(ProbeSchedulingLane::Work, "probe-b").await })
        };
        settle().await;
        assert_eq!(limits.waiting_count(ProbeSchedulingLane::Work), 1);
        gone.abort();
        let _ = gone.await;
        assert_eq!(limits.waiting_count(ProbeSchedulingLane::Work), 0);
        let next = {
            let limits = Arc::clone(&limits);
            tokio::spawn(async move { limits.acquire(ProbeSchedulingLane::Work, "probe-c").await })
        };
        settle().await;
        drop(running);
        drop(next.await??);
        assert_eq!(limits.active_count(ProbeSchedulingLane::Work), 0);
        Ok(())
    }

    #[test]
    fn a_backed_up_lane_asks_once_an_interval_to_reconnect() {
        let reconnect = ProbeSchedulingReconnect::new(Duration::from_secs(60));
        assert!(!reconnect.should_ask_to_reconnect(ProbeSchedulingLane::Work, 0));
        assert!(reconnect.should_ask_to_reconnect(ProbeSchedulingLane::Work, 2));
        assert!(!reconnect.should_ask_to_reconnect(ProbeSchedulingLane::Work, 2));
        // Each lane asks on its own.
        assert!(reconnect.should_ask_to_reconnect(ProbeSchedulingLane::MonitorTest, 1));
        let every_time = ProbeSchedulingReconnect::new(Duration::ZERO);
        assert!(every_time.should_ask_to_reconnect(ProbeSchedulingLane::Work, 1));
        assert!(every_time.should_ask_to_reconnect(ProbeSchedulingLane::Work, 1));
    }

    #[tokio::test]
    async fn a_slot_is_kept_until_the_answer_is_decided() -> TestResult {
        let limits = limiter(limits(1, 1, Duration::from_secs(5)));
        let ((), kept) = while_answering(async {
            let slot = limits.acquire(ProbeSchedulingLane::Work, "probe-a").await;
            assert!(slot.is_ok());
            let left = slot.ok().and_then(hold_until_answered);
            assert!(left.is_none(), "the answer keeps it");
        })
        .await;
        assert_eq!(limits.active_count(ProbeSchedulingLane::Work), 1);
        drop(kept);
        assert_eq!(limits.active_count(ProbeSchedulingLane::Work), 0);
        // Outside an answer, the caller keeps it.
        let slot = limits.acquire(ProbeSchedulingLane::Work, "probe-a").await?;
        let held = hold_until_answered(slot);
        assert!(held.is_some());
        Ok(())
    }

    #[test]
    fn the_lanes_are_a_share_of_the_pool_unless_set_and_never_more_than_it() {
        let shares = |pairs: &[(&str, &str)], pool: u32| {
            let mut warnings = Vec::new();
            let env = EnvSource::from_pairs(pairs.iter().copied());
            (
                ProbeSchedulingShares::from_env(&env, pool, &mut warnings),
                warnings.len(),
            )
        };
        let of = |requests, monitor_tests| ProbeSchedulingShares {
            requests,
            monitor_tests,
        };
        // A fifth of the pool, and 2 Test Monitor requests (1 on a pool of fewer than 30).
        assert_eq!(shares(&[], 20), (of(4, 1), 0));
        assert_eq!(shares(&[], 50), (of(10, 2), 0));
        assert_eq!(shares(&[], 300), (of(60, 2), 0));
        assert_eq!(shares(&[], 1), (of(1, 1), 0));
        assert_eq!(shares(&[], 0), (of(1, 1), 0));
        // Set: as set, but never more than the pool.
        let set = [
            ("PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS", "8"),
            ("PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS", "5"),
        ];
        assert_eq!(shares(&set, 50), (of(8, 5), 0));
        assert_eq!(shares(&set, 4), (of(4, 4), 0));
        // Not a whole number from 1: the default, with a warning.
        let wrong = [
            ("PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS", "0"),
            (
                "PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS",
                "many",
            ),
        ];
        assert_eq!(shares(&wrong, 50), (of(10, 2), 2));

        let limiter = ProbeSchedulingLimiter::of_shares(of(6, 3));
        assert_eq!(limiter.limits(ProbeSchedulingLane::Work).max_running, 6);
        assert_eq!(
            limiter.limits(ProbeSchedulingLane::MonitorList).max_running,
            6
        );
        assert_eq!(
            limiter
                .limits(ProbeSchedulingLane::NetworkDevices)
                .max_running,
            6
        );
        assert_eq!(
            limiter.limits(ProbeSchedulingLane::MonitorTest).max_running,
            3
        );
    }
}
