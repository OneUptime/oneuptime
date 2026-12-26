//! The synthetic lane: how many synthetic (browser) monitor checks this probe takes in at
//! once, as the TS probe's `MonitorCheckSlots.ts` and `FetchList.ts` held them (#11745,
//! #12027, #12299).
//!
//! Synthetic checks run in a lane of their own, so slow browser scripts never hold up the
//! probe's Website, API, Ping and Port checks: at most `PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY`
//! run at once, and at most `PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE` wait for a slot behind
//! them, first come first served. A synthetic check that finds no free slot and no place in
//! that queue is skipped and counted (`waiter_queue_full`): the server has moved it on to
//! its next check, so it goes unchecked for this interval, and the probe's memory stays
//! bounded however many it is handed.
//!
//! No more checks run than the browser runner makes runs at once ([`SyntheticLane::set_capacity`]):
//! one that has a slot and waits for the runner all the same loses the time it has.
//!
//! ROOM IN THE LANE (#12299). The lane holds as many synthetic checks as it has slots and
//! places in its queue. Before it asks for monitors, the probe holds room in the lane for
//! the synthetic monitors it may be handed ([`SyntheticLane::hold_room`]) and sends it as
//! `syntheticLimit`: a server that holds its claim to it hands out no more, and fills the
//! rest of the batch with other monitors. Each synthetic check keeps its place until it
//! ends, and the room the answer did not use goes back. Claims made at once each hold their
//! own room, so together they never take more than the lane has.
//!
//! A server that does not hold its claim to that room - one from before #12299, whose
//! answers carry no `x-oneuptime-synthetic-limit-applied` - hands out synthetic monitors
//! whatever room the probe sent. Against one, the probe asks for nothing while the lane is
//! full (`claim_backpressure`), as it always did: every synthetic monitor it were handed
//! would be skipped.

use ou_runtime::app_metrics::probe;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// The least time between two warnings that the synthetic lane is full
/// (`MONITOR_WAIT_WARNING_EVERY_MS`, 10 minutes).
pub const SYNTHETIC_LANE_WARNING_EVERY: Duration = Duration::from_secs(10 * 60);

/// How many checks may wait for each that runs at once, unless it is set how many may wait.
const WAITING_FOR_EACH_SLOT: usize = 4;

/// Why a synthetic monitor check, or a claim of monitors, was turned away
/// (`probe.synthetic.rejected.count`'s `reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntheticRejection {
    /// A synthetic monitor handed out found no free slot and no place in the queue: it is
    /// skipped for this interval.
    WaiterQueueFull,
    /// The lane was full and the server does not hold its claim to the room sent: the
    /// probe asked for no monitors.
    ClaimBackpressure,
}

impl SyntheticRejection {
    /// The `reason` it is counted with.
    pub const fn reason(self) -> &'static str {
        match self {
            Self::WaiterQueueFull => "waiter_queue_full",
            Self::ClaimBackpressure => "claim_backpressure",
        }
    }
}

#[derive(Debug)]
struct SlotsState {
    /// The slots: the most checks that run at once.
    capacity: usize,
    /// The checks holding a slot now.
    in_use: usize,
    /// The checks waiting for a slot, first come first.
    waiters: VecDeque<oneshot::Sender<SlotPermit>>,
}

impl SlotsState {
    fn free(&self) -> usize {
        self.capacity.saturating_sub(self.in_use)
    }

    /// The checks still waiting for a slot.
    fn waiting(&self) -> usize {
        self.waiters
            .iter()
            .filter(|waiter| !waiter.is_closed())
            .count()
    }
}

/// Slots, and a bounded queue of checks waiting for one (`MonitorCheckSlots`).
#[derive(Debug)]
struct CheckSlots {
    /// The most that wait, when it is set; else [`WAITING_FOR_EACH_SLOT`].
    max_waiters: Option<usize>,
    state: Mutex<SlotsState>,
}

impl CheckSlots {
    /// The most that wait behind `capacity` slots.
    fn max_waiters(&self, capacity: usize) -> usize {
        self.max_waiters
            .unwrap_or_else(|| capacity.saturating_mul(WAITING_FOR_EACH_SLOT))
    }

    /// From now on `capacity` checks run at once, at least one. New slots go to the checks that
    /// wait. Where there are fewer, those that run end first.
    fn set_capacity(self: &Arc<Self>, capacity: usize) {
        self.state.lock().capacity = capacity.max(1);
        self.serve_waiting();
    }

    /// Takes a slot for one check: at once when one is free and nobody waits for one,
    /// a place in the queue when one is left, or nothing when the queue is full
    /// (`tryReserve(1, 1)`).
    fn try_reserve(self: &Arc<Self>) -> Option<Reservation> {
        let mut state = self.state.lock();
        // A check that stopped waiting (its task ended) leaves the queue.
        state.waiters.retain(|waiter| !waiter.is_closed());
        if state.waiters.is_empty() && state.free() > 0 {
            state.in_use += 1;
            return Some(Reservation::Ready(SlotPermit {
                slots: Some(Arc::clone(self)),
            }));
        }
        if state.waiters.len() >= self.max_waiters(state.capacity) {
            return None;
        }
        let (sender, receiver) = oneshot::channel();
        state.waiters.push_back(sender);
        Some(Reservation::Waiting(receiver))
    }

    /// Gives a slot back.
    fn release_one(self: &Arc<Self>) {
        self.take_back_one();
        self.serve_waiting();
    }

    fn take_back_one(&self) {
        let mut state = self.state.lock();
        state.in_use = state.in_use.saturating_sub(1);
    }

    /// Gives the free slots to the checks still waiting for one, first come first. A check that
    /// comes meanwhile stands behind them.
    fn serve_waiting(self: &Arc<Self>) {
        loop {
            let next = {
                let mut state = self.state.lock();
                if state.free() == 0 {
                    return;
                }
                let Some(next) = state.waiters.pop_front() else {
                    return;
                };
                state.in_use += 1;
                next
            };
            let slots = Some(Arc::clone(self));
            if let Err(mut unclaimed) = next.send(SlotPermit { slots }) {
                // It stopped waiting: the slot goes to the one after it.
                unclaimed.slots = None;
                self.take_back_one();
            }
        }
    }

    fn capacity(&self) -> usize {
        self.state.lock().capacity
    }

    fn in_use(&self) -> usize {
        self.state.lock().in_use
    }

    fn waiting(&self) -> usize {
        self.state.lock().waiting()
    }

    /// Room for more checks where `held` have their place already.
    fn room_beside(&self, held: usize) -> usize {
        let state = self.state.lock();
        let max_waiters = self.max_waiters(state.capacity);
        let places_left = state.free() + max_waiters.saturating_sub(state.waiting());
        let size = state.capacity.saturating_add(max_waiters);
        size.saturating_sub(held).min(places_left)
    }

    /// Whether a check handed out now would find a slot or a place in the queue
    /// (`hasReserveCapacity(1)`).
    fn has_reserve_capacity(&self) -> bool {
        let state = self.state.lock();
        let waiting = state.waiting();
        (waiting == 0 && state.free() > 0) || waiting < self.max_waiters(state.capacity)
    }
}

/// A slot of the synthetic lane, given back when it is dropped.
#[derive(Debug)]
pub struct SlotPermit {
    slots: Option<Arc<CheckSlots>>,
}

impl Drop for SlotPermit {
    fn drop(&mut self) {
        if let Some(slots) = self.slots.take() {
            slots.release_one();
        }
    }
}

/// A synthetic check's slot: taken, or a place in the queue until one comes free.
#[derive(Debug)]
pub enum Reservation {
    /// A slot was free.
    Ready(SlotPermit),
    /// The check waits in the queue for one.
    Waiting(oneshot::Receiver<SlotPermit>),
}

impl Reservation {
    /// The slot, once the check has one. Dropped while it waits, the check leaves the
    /// queue.
    pub async fn slot(self) -> Option<SlotPermit> {
        match self {
            Self::Ready(permit) => Some(permit),
            Self::Waiting(receiver) => receiver.await.ok(),
        }
    }

    /// Whether the check found a slot at once.
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }
}

/// The probe's synthetic lane (`SplitMonitorCheckSlots`' synthetic half): its slots and
/// queue, the room held in it, and the checks and claims it turned away.
#[derive(Debug)]
pub struct SyntheticLane {
    slots: Arc<CheckSlots>,
    /// The slots it was made with: as many as the probe is set to.
    slots_set: usize,
    /// The synthetic checks the lane has taken in: room held for a claim still out, and
    /// checks waiting for a slot or running.
    held: Mutex<usize>,
    /// Synthetic checks skipped, and claims not made, for want of room (#12027).
    rejected: AtomicU64,
    last_warned_at: Mutex<Option<Instant>>,
}

impl SyntheticLane {
    /// A lane of `capacity` slots (at least one) and a queue of `max_waiters` behind them, or of
    /// four for each slot.
    pub fn new(capacity: usize, max_waiters: Option<usize>) -> Arc<Self> {
        let capacity = capacity.max(1);
        Arc::new(Self {
            slots: Arc::new(CheckSlots {
                max_waiters,
                state: Mutex::new(SlotsState {
                    capacity,
                    in_use: 0,
                    waiters: VecDeque::new(),
                }),
            }),
            slots_set: capacity,
            held: Mutex::new(0),
            rejected: AtomicU64::new(0),
            last_warned_at: Mutex::new(None),
        })
    }

    /// The most synthetic checks that run at once.
    pub fn capacity(&self) -> usize {
        self.slots.capacity()
    }

    /// Lets `capacity` checks run at once from now on, at least one: as many as the browser runner
    /// makes runs at once. Checks that run now go on.
    pub fn set_capacity(&self, capacity: usize) {
        self.slots.set_capacity(capacity);
    }

    /// The most that wait for a slot.
    pub fn max_waiters(&self) -> usize {
        self.slots.max_waiters(self.capacity())
    }

    /// The synthetic checks running now.
    pub fn running(&self) -> usize {
        self.slots.in_use()
    }

    /// The synthetic checks waiting now for a slot.
    pub fn waiting(&self) -> usize {
        self.slots.waiting()
    }

    /// Synthetic checks skipped, and claims not made, for want of room.
    pub fn rejected_count(&self) -> u64 {
        self.rejected.load(Ordering::Relaxed)
    }

    /// The room the lane has taken in: held for claims still out, and checks waiting or
    /// running.
    pub fn held(&self) -> usize {
        *self.held.lock()
    }

    /// Room for more synthetic checks: what the lane holds - its slots and its queue - less
    /// what it has taken in, and never more than its free slots and free places in its
    /// queue (`getSyntheticRoom`).
    pub fn room(&self) -> usize {
        self.slots.room_beside(self.held())
    }

    /// Holds up to `want` of the lane's room for a claim, given back when the hold is
    /// dropped (`holdSyntheticRoom`).
    pub fn hold_room(self: &Arc<Self>, want: usize) -> RoomHold {
        let mut held = self.held.lock();
        let count = want.min(self.slots.room_beside(*held));
        *held += count;
        RoomHold {
            lane: Arc::clone(self),
            count,
        }
    }

    /// Takes a place in the lane, room or not: a server that does not hold its claim to
    /// the room sent handed out a synthetic monitor past it (`takeSyntheticRoom(1)`).
    pub fn take_place(self: &Arc<Self>) -> SyntheticPlace {
        *self.held.lock() += 1;
        SyntheticPlace {
            lane: Arc::clone(self),
        }
    }

    fn release_room(&self, count: usize) {
        let mut held = self.held.lock();
        *held = held.saturating_sub(count);
    }

    /// The lane itself is full: no free slot and no place in its queue, so a synthetic
    /// check handed out now would be skipped (`isSyntheticSaturated`). Room held for a
    /// claim still out is not counted.
    pub fn is_saturated(&self) -> bool {
        !self.slots.has_reserve_capacity()
    }

    /// A slot for a synthetic check that has its place, or a place in the queue, or
    /// nothing when the queue is full.
    pub fn try_reserve(&self) -> Option<Reservation> {
        self.slots.try_reserve()
    }

    /// Counts a synthetic check skipped, or a claim not made, for want of room, and says
    /// so at warn at most every ten minutes (`noteSyntheticBackpressure`).
    pub fn note_rejected(&self, rejection: SyntheticRejection) {
        self.rejected.fetch_add(1, Ordering::Relaxed);
        probe::SYNTHETIC_REJECTED_COUNT.add(1.0, &[("reason", rejection.reason())]);
        if self.is_time_to_warn() {
            tracing::warn!(
                "Synthetic monitor queue is full ({}/{} running, {}/{} waiting); applying \
                 backpressure ({}) so probe memory stays bounded. {}",
                self.running(),
                self.capacity(),
                self.waiting(),
                self.max_waiters(),
                rejection.reason(),
                self.advice(),
            );
        }
    }

    /// The lane is full, and the server holds its claim to the room the probe sends:
    /// nothing is skipped, but the synthetic monitors due wait at the server, so they are
    /// checked late (`warnSyntheticLaneFull`).
    pub fn warn_lane_full(&self) {
        if self.is_time_to_warn() {
            tracing::warn!(
                "Synthetic monitor queue is full ({}/{} running, {}/{} waiting): synthetic \
                 monitors due for this probe wait at the server until it has room, so they \
                 are checked later than their interval. This probe's other monitors are still \
                 checked. {}",
                self.running(),
                self.capacity(),
                self.waiting(),
                self.max_waiters(),
                self.advice(),
            );
        }
    }

    /// What a full lane asks of the person running the probe
    /// (`SyntheticMemoryBudgetFitter.laneFullAdvice`).
    fn advice(&self) -> String {
        match self.capacity() {
            slots if slots >= self.slots_set => "Scale probe replicas or raise \
                 PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY / PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE."
                .to_string(),
            slots => format!(
                "The browser runner has memory for {slots} run{} at a time: give it more memory, or \
                 scale probe replicas.",
                if slots == 1 { "" } else { "s" }
            ),
        }
    }

    fn is_time_to_warn(&self) -> bool {
        let mut last = self.last_warned_at.lock();
        let now = Instant::now();
        if last.is_some_and(|at| now.saturating_duration_since(at) < SYNTHETIC_LANE_WARNING_EVERY) {
            return false;
        }
        *last = Some(now);
        true
    }

    /// Reads the synthetic checks running now, and those waiting for a slot, as
    /// OneUptime's own metrics (`probe.synthetic.slots.*`).
    pub fn observe_slots(self: &Arc<Self>) {
        let running = Arc::downgrade(self);
        probe::SYNTHETIC_SLOTS_RUNNING.observe(move || {
            running
                .upgrade()
                .map(|lane| vec![(lane.running() as f64, Vec::new())])
                .unwrap_or_default()
        });
        let waiting = Arc::downgrade(self);
        probe::SYNTHETIC_SLOTS_WAITING.observe(move || {
            waiting
                .upgrade()
                .map(|lane| vec![(lane.waiting() as f64, Vec::new())])
                .unwrap_or_default()
        });
    }
}

/// Room held in the synthetic lane for one claim's synthetic monitors; what no monitor
/// took goes back when it is dropped.
#[derive(Debug)]
pub struct RoomHold {
    lane: Arc<SyntheticLane>,
    count: usize,
}

impl RoomHold {
    /// The room held: what the claim sends as `syntheticLimit`.
    pub const fn count(&self) -> usize {
        self.count
    }

    /// A place for one synthetic monitor the answer handed out: one held for the claim,
    /// or, past those, one taken room or not.
    pub fn take_place(&mut self) -> SyntheticPlace {
        if self.count > 0 {
            self.count -= 1;
            return SyntheticPlace {
                lane: Arc::clone(&self.lane),
            };
        }
        self.lane.take_place()
    }
}

impl Drop for RoomHold {
    fn drop(&mut self) {
        self.lane.release_room(self.count);
    }
}

/// One synthetic check's place in the lane, kept while it waits for its slot and runs,
/// and given back when it is dropped.
#[derive(Debug)]
pub struct SyntheticPlace {
    lane: Arc<SyntheticLane>,
}

impl Drop for SyntheticPlace {
    fn drop(&mut self) {
        self.lane.release_room(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn slot_of(reservation: Reservation) -> Result<SlotPermit, &'static str> {
        tokio::time::timeout(Duration::from_secs(5), reservation.slot())
            .await
            .ok()
            .flatten()
            .ok_or("no slot came free")
    }

    #[tokio::test]
    async fn a_lane_runs_its_slots_queues_behind_them_and_turns_the_rest_away() -> TestResult {
        let lane = SyntheticLane::new(2, Some(3));
        let mut reservations = VecDeque::new();
        for _ in 0..5 {
            reservations.push_back(lane.try_reserve().ok_or("a slot or a place")?);
        }
        assert_eq!(
            reservations.iter().filter(|r| r.is_ready()).count(),
            2,
            "two slots, taken at once"
        );
        assert_eq!((lane.running(), lane.waiting()), (2, 3));
        assert!(lane.is_saturated());
        // No free slot and no place in the queue: turned away.
        assert!(lane.try_reserve().is_none());

        // The first to wait takes the first slot that comes free.
        let first = slot_of(reservations.pop_front().ok_or("first")?).await?;
        let second = reservations.pop_front().ok_or("second")?;
        let third = reservations.pop_front().ok_or("third")?;
        drop(first);
        let third = slot_of(third).await?;
        assert_eq!((lane.running(), lane.waiting()), (2, 2));
        assert!(!lane.is_saturated());

        // A check that stops waiting leaves the queue, and the next takes the slot.
        drop(reservations.pop_front().ok_or("fourth")?);
        assert_eq!(lane.waiting(), 1);
        drop(second);
        let fifth = slot_of(reservations.pop_front().ok_or("fifth")?).await?;
        assert_eq!((lane.running(), lane.waiting()), (2, 0));
        drop((third, fifth));
        assert_eq!(lane.running(), 0);
        Ok(())
    }

    /// The browser runner is started again with less memory, or with more.
    #[tokio::test]
    async fn a_lane_that_grows_serves_those_that_wait_and_one_that_shrinks_starts_no_more_than_fit(
    ) -> TestResult {
        let lane = SyntheticLane::new(4, None);
        assert_eq!(
            (lane.capacity(), lane.max_waiters(), lane.room()),
            (4, 16, 20)
        );
        lane.set_capacity(1);
        assert_eq!(
            (lane.capacity(), lane.max_waiters(), lane.room()),
            (1, 4, 5)
        );

        let mut checks = Vec::new();
        for _ in 0..5 {
            checks.push(lane.try_reserve().ok_or("a slot or a place")?);
        }
        assert_eq!((lane.running(), lane.waiting()), (1, 4));
        assert!(lane.is_saturated());

        // Two more slots, for the two that waited the longest.
        lane.set_capacity(3);
        let mut checks = checks.into_iter();
        let mut running = VecDeque::new();
        for check in checks.by_ref().take(3) {
            running.push_back(slot_of(check).await?);
        }
        assert_eq!((lane.running(), lane.waiting(), lane.room()), (3, 2, 10));

        // Back to one: the three that run go on, and the next starts when they have ended.
        lane.set_capacity(1);
        assert_eq!((lane.running(), lane.room()), (3, 2));
        for still_running in [2, 1] {
            running.pop_front();
            assert_eq!((lane.running(), lane.waiting()), (still_running, 2));
        }
        running.pop_front();
        assert_eq!((lane.running(), lane.waiting()), (1, 1));
        let _fourth = slot_of(checks.next().ok_or("the fourth")?).await?;
        Ok(())
    }

    #[test]
    fn a_full_lane_says_what_helps() {
        let (logs, _guard) = crate::test_support::capture_logs();
        let of_the_runner = SyntheticLane::new(4, None);
        of_the_runner.set_capacity(2);
        of_the_runner.warn_lane_full();
        let said = "The browser runner has memory for 2 runs at a time: give it more memory, or \
                    scale probe replicas.";
        assert_eq!(logs.count(said), 1, "{logs:?}");
        SyntheticLane::new(4, None).note_rejected(SyntheticRejection::WaiterQueueFull);
        let said = "Scale probe replicas or raise PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY";
        assert_eq!(logs.count(said), 1, "{logs:?}");
    }

    #[test]
    fn room_is_the_slots_and_queue_less_what_the_lane_took_in() {
        let lane = SyntheticLane::new(2, Some(3));
        assert_eq!(lane.room(), 5);
        let mut hold = lane.hold_room(10);
        assert_eq!(hold.count(), 5, "never more than the lane holds");
        assert_eq!(lane.room(), 0);
        // A second claim at once gets none of it.
        assert_eq!(lane.hold_room(4).count(), 0);

        let place = hold.take_place();
        assert_eq!((hold.count(), lane.held()), (4, 5));
        drop(hold);
        assert_eq!(lane.held(), 1, "what no monitor took goes back");
        assert_eq!(lane.room(), 4);

        // Past the room held, a place is taken all the same.
        let mut empty = lane.hold_room(0);
        let past = empty.take_place();
        assert_eq!(lane.held(), 2);
        drop((place, past, empty));
        assert_eq!((lane.held(), lane.room()), (0, 5));
    }

    #[test]
    fn room_never_exceeds_the_free_slots_and_places() {
        let lane = SyntheticLane::new(1, Some(1));
        // A check that took a slot without holding room still leaves less room.
        let running = lane.try_reserve();
        assert!(running.as_ref().is_some_and(Reservation::is_ready));
        assert_eq!(lane.room(), 1);
        let queued = lane.try_reserve();
        assert!(queued.as_ref().is_some_and(|r| !r.is_ready()));
        assert_eq!(lane.room(), 0);
        assert!(lane.is_saturated());
        drop(queued);
        assert!(!lane.is_saturated());
        drop(running);
    }

    #[test]
    fn rejections_are_counted_by_reason() {
        let lane = SyntheticLane::new(1, Some(1));
        let queue_full = [("reason", "waiter_queue_full")];
        let backpressure = [("reason", "claim_backpressure")];
        let (queue_full_before, backpressure_before) = (
            probe::SYNTHETIC_REJECTED_COUNT.sum_of(&queue_full),
            probe::SYNTHETIC_REJECTED_COUNT.sum_of(&backpressure),
        );
        lane.note_rejected(SyntheticRejection::WaiterQueueFull);
        lane.note_rejected(SyntheticRejection::WaiterQueueFull);
        lane.note_rejected(SyntheticRejection::ClaimBackpressure);
        assert_eq!(lane.rejected_count(), 3);
        assert_eq!(
            probe::SYNTHETIC_REJECTED_COUNT.sum_of(&queue_full) - queue_full_before,
            2.0
        );
        assert_eq!(
            probe::SYNTHETIC_REJECTED_COUNT.sum_of(&backpressure) - backpressure_before,
            1.0
        );
    }

    #[test]
    fn the_lane_reads_as_its_slots_gauges() {
        let lane = SyntheticLane::new(1, Some(2));
        lane.observe_slots();
        let running = lane.try_reserve();
        let waiting = lane.try_reserve();
        assert_eq!(
            probe::SYNTHETIC_SLOTS_RUNNING.read_now(),
            vec![(1.0, Vec::new())]
        );
        assert_eq!(
            probe::SYNTHETIC_SLOTS_WAITING.read_now(),
            vec![(1.0, Vec::new())]
        );
        drop((running, waiting));
    }
}
