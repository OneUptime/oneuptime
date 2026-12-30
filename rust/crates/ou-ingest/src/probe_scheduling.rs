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
//!   the first to arrive of those ([`KeyedLimiter`]): probes that compete end up with equal
//!   shares, however many replicas and workers each runs, and a probe alone may use every slot.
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
//! replicas. How many requests a lane runs is a share of the process's PostgreSQL pool
//! ([`ou_config::ConnectionShares`]), so a fleet of probes never takes every connection a
//! sign-in needs (#7920, #14723).

use ou_config::ConnectionShares;
pub use ou_runtime::keyed_limiter::KeyedLimits;
use ou_runtime::keyed_limiter::{KeyedLimiter, KeyedRefusal, KeyedSlot};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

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

    /// The setting that says how many of the lane's requests run at once (`LANE_SETTING`).
    const fn setting(self) -> &'static str {
        match self {
            Self::Work | Self::MonitorList | Self::NetworkDevices => {
                "PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS"
            }
            Self::MonitorTest => "PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS",
        }
    }
}

/// The limits of a work lane that runs `max_concurrent` requests at once: any one probe may hold
/// every slot, and the queue holds ten times the slots, five times for one probe
/// (`probeSchedulingLimits`).
pub fn probe_scheduling_limits(max_concurrent: usize) -> KeyedLimits {
    let max_running = max_concurrent.max(1);
    KeyedLimits {
        max_running,
        max_running_per_key: max_running,
        max_waiting: max_running.saturating_mul(10),
        max_waiting_per_key: max_running.saturating_mul(5),
        max_wait: PROBE_SCHEDULING_MAX_WAIT,
    }
}

/// The limits of the Test Monitor lane, running `max_concurrent` at once: every probe replica has
/// at most one in flight, so the queue holds a large fleet's (`monitorTestLaneLimits`).
pub fn monitor_test_lane_limits(max_concurrent: usize) -> KeyedLimits {
    let max_running = max_concurrent.max(1);
    let max_waiting = max_running.saturating_mul(50).max(200);
    KeyedLimits {
        max_running,
        max_running_per_key: max_running,
        max_waiting,
        max_waiting_per_key: max_waiting,
        max_wait: PROBE_SCHEDULING_MAX_WAIT,
    }
}

/// A slot of a lane, given back when it is dropped.
#[derive(Debug)]
pub struct SchedulingSlot {
    lane: ProbeSchedulingLane,
    _slot: KeyedSlot,
}

impl SchedulingSlot {
    /// The lane it is a slot of.
    pub fn lane(&self) -> ProbeSchedulingLane {
        self.lane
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
    lanes: [Arc<KeyedLimiter>; 4],
    busy_warnings: Mutex<[BusyWarning; 4]>,
}

impl Default for ProbeSchedulingLimiter {
    /// The lanes of a process with Node's default pool of 50 connections.
    fn default() -> Self {
        Self::new(10, 10, 2)
    }
}

impl ProbeSchedulingLimiter {
    /// The lanes of a process that shares its PostgreSQL pool as `shares` says: the work,
    /// monitor list and network device lanes each run its probes' requests, the Test Monitor
    /// lane its Test Monitor runs.
    pub fn of_shares(shares: &ConnectionShares) -> Self {
        let requests = usize::try_from(shares.probe_requests).unwrap_or(usize::MAX);
        let tests = usize::try_from(shares.probe_test_requests).unwrap_or(usize::MAX);
        Self::new(requests, requests, tests)
    }

    /// The lanes of a process that runs `work_cap` work requests, `monitor_list_cap` monitor
    /// list requests and `monitor_test_cap` Test Monitor requests at once. The network device
    /// lane runs as many as the work lane, as Node's did.
    pub fn new(work_cap: usize, monitor_list_cap: usize, monitor_test_cap: usize) -> Self {
        Self::with_limits(
            probe_scheduling_limits(work_cap),
            probe_scheduling_limits(monitor_list_cap),
            probe_scheduling_limits(work_cap),
            monitor_test_lane_limits(monitor_test_cap),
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
            // As `ProbeSchedulingLane::index` counts them.
            lanes: [work, monitor_list, network_devices, monitor_tests].map(KeyedLimiter::new),
            busy_warnings: Mutex::new([BusyWarning::default(); 4]),
        }
    }

    fn lane(&self, lane: ProbeSchedulingLane) -> &Arc<KeyedLimiter> {
        &self.lanes[lane.index()]
    }

    /// The limits of `lane`.
    pub fn limits(&self, lane: ProbeSchedulingLane) -> KeyedLimits {
        self.lane(lane).limits()
    }

    /// A slot of `lane` if one is free now, without waiting: what a test holds to fill a lane.
    #[cfg(any(test, feature = "testkit"))]
    pub fn try_acquire(&self, lane: ProbeSchedulingLane) -> Option<SchedulingSlot> {
        let slot = self.lane(lane).try_acquire("")?;
        Some(SchedulingSlot { lane, _slot: slot })
    }

    /// A slot of `lane` for the probe `probe_key`, once one is free: answered at once when
    /// one is, refused when the queue is full or the wait too long.
    pub async fn acquire(
        &self,
        lane: ProbeSchedulingLane,
        probe_key: &str,
    ) -> Result<SchedulingSlot, KeyedRefusal> {
        let slot = self.lane(lane).acquire(probe_key).await?;
        Ok(SchedulingSlot { lane, _slot: slot })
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
             waiting in the {} lane ({}={}, shared fairly among the probes asking). \
             {since_last} probe request(s) answered busy since the last report; what they \
             would have been handed stays due, and the probes ask again at their next tick. \
             /metrics/probe-scheduling says how long requests wait and how late monitors are \
             handed out.",
            self.active_count(lane),
            self.waiting_count(lane),
            lane.words(),
            lane.setting(),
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
            probe_scheduling_limits(10),
            KeyedLimits {
                max_running: 10,
                max_running_per_key: 10,
                max_waiting: 100,
                max_waiting_per_key: 50,
                max_wait: Duration::from_millis(5000),
            }
        );
        let tests = monitor_test_lane_limits(2);
        assert_eq!(
            (
                tests.max_running,
                tests.max_waiting,
                tests.max_waiting_per_key
            ),
            (2, 200, 200)
        );
        assert_eq!(monitor_test_lane_limits(8).max_waiting, 400);
        assert_eq!(probe_scheduling_limits(0).max_running, 1);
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
        assert_eq!(second.lane(), ProbeSchedulingLane::MonitorList);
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
            Some(KeyedRefusal::QueueFull)
        );
        assert_eq!(waiting.await?.err(), Some(KeyedRefusal::WaitedTooLong));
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
            Some(KeyedRefusal::QueueFull)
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
    fn each_lane_runs_its_share_of_the_pool() {
        let lanes_of = |pool_size: u32, settings: &[(&str, &str)]| {
            let env = ou_config::EnvSource::from_pairs(settings.iter().copied());
            let shares = ConnectionShares::from_env(&env, pool_size, &mut Vec::new());
            let limiter = ProbeSchedulingLimiter::of_shares(&shares);
            ProbeSchedulingLane::ALL.map(|lane| limiter.limits(lane).max_running)
        };
        // A fifth of the pool in each lane but Test Monitor's, which runs 2, or 1 on a pool of
        // fewer than 30: Node's default pool of 50 is the limiter's default.
        let default = ProbeSchedulingLimiter::default();
        let defaults = ProbeSchedulingLane::ALL.map(|lane| default.limits(lane).max_running);
        assert_eq!(lanes_of(50, &[]), defaults);
        assert_eq!(defaults, [10, 10, 10, 2]);
        assert_eq!(lanes_of(20, &[]), [4, 4, 4, 1]);
        assert_eq!(lanes_of(300, &[]), [60, 60, 60, 2]);
        assert_eq!(lanes_of(1, &[]), [1, 1, 1, 1]);
        assert_eq!(lanes_of(0, &[]), [1, 1, 1, 1]);
        // Set: as set, never more than the pool. Each lane's setting is its own, and the one
        // its busy warning names.
        let set = [
            ("PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS", "8"),
            ("PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS", "5"),
        ];
        assert_eq!(lanes_of(50, &set), [8, 8, 8, 5]);
        assert_eq!(lanes_of(4, &set), [4, 4, 4, 4]);
        for (at, lane) in ProbeSchedulingLane::ALL.into_iter().enumerate() {
            assert_eq!(lanes_of(50, &[(lane.setting(), "7")])[at], 7, "{lane:?}");
            assert!(!lane.words().is_empty());
        }
        assert_eq!(ProbeSchedulingLane::Work.words(), "work");
        assert_eq!(ProbeSchedulingLane::MonitorList.words(), "monitor list");
        assert_eq!(
            ProbeSchedulingLane::NetworkDevices.words(),
            "network device"
        );
        assert_eq!(ProbeSchedulingLane::MonitorTest.words(), "monitor test");
    }
}
