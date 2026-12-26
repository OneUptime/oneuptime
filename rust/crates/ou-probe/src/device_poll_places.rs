//! The places of the network device polls, as many as `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY`
//! says. A poll keeps one until its device is reported, and a device has one poll at a time, so
//! one that answers slowly takes one place and holds up no other device. A poll that takes very
//! long gives its place back and goes on without.

use ou_config::js::json_number;
use ou_runtime::app_metrics::probe;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::hash_map::{Entry, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{AcquireError, OwnedSemaphorePermit, Semaphore};

/// How long a round waits for half of the places before the next free one is enough: devices that
/// answer slowly may hold the others for minutes.
const LONGEST_WAIT_FOR_HALF: Duration = Duration::from_secs(1);

/// The places, and what the probe says of them.
#[derive(Debug)]
pub(crate) struct DevicePollPlaces {
    places: Arc<Semaphore>,
    capacity: usize,
    /// The devices polled now, by id, and whether the poll still has its place.
    polled: Mutex<HashMap<String, bool>>,
    /// The round that asks for devices now, if one does.
    round: Mutex<Option<Asking>>,
}

#[derive(Debug, Default)]
struct Asking {
    waits_for_room: bool,
    /// Since when more devices have been due than there was room for.
    behind_since: Option<Instant>,
}

impl DevicePollPlaces {
    pub(crate) fn new(capacity: usize) -> Arc<Self> {
        let capacity = capacity.max(1);
        Arc::new(Self {
            places: Arc::new(Semaphore::new(capacity)),
            capacity,
            polled: Mutex::default(),
            round: Mutex::default(),
        })
    }

    /// Has OneUptime's own metrics read the polls that run, the most that may run at once, and
    /// whether a round waits for a place (`probe.network_device.poll.slots.*`).
    pub(crate) fn observe(self: &Arc<Self>) {
        let places = Arc::clone(self);
        probe::NETWORK_DEVICE_POLL_SLOTS_IN_USE
            .observe(move || vec![(places.in_use() as f64, Vec::new())]);
        let capacity = self.capacity as f64;
        probe::NETWORK_DEVICE_POLL_SLOTS_CAPACITY.observe(move || vec![(capacity, Vec::new())]);
        let places = Arc::clone(self);
        probe::NETWORK_DEVICE_POLL_SLOTS_WAITING
            .observe(move || vec![(places.waiting() as f64, Vec::new())]);
    }

    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    /// The places that polls have now.
    pub(crate) fn in_use(&self) -> usize {
        let polled = self.polled.lock();
        polled.values().filter(|has_place| **has_place).count()
    }

    fn waiting(&self) -> usize {
        let round = self.round.lock();
        usize::from(round.as_ref().is_some_and(|round| round.waits_for_room))
    }

    /// Whether more devices are due than the probe has places for, so that they are polled late
    /// (`devicePollSaturated`).
    pub(crate) fn is_saturated(&self) -> bool {
        let all_taken = self.in_use() >= self.capacity;
        self.round.lock().as_ref().is_some_and(|round| {
            round.behind_since.is_some() || (all_taken && round.waits_for_room)
        })
    }

    /// What `GET /metrics/network-device-poll` answers (`getNetworkDevicePollConcurrencyStatus`).
    pub(crate) fn status(&self) -> Value {
        let (in_use, waiting) = (self.in_use(), self.waiting());
        let round = self.round.lock();
        let behind_since = round.as_ref().and_then(|round| round.behind_since);
        let behind_for = behind_since.map_or(0, |since| since.elapsed().as_millis());
        let used = in_use as f64 / self.capacity as f64;
        json!({
            "inUse": in_use,
            "capacity": self.capacity,
            "free": self.capacity.saturating_sub(in_use),
            "waiting": waiting,
            "utilization": json_number((used * 10_000.0).round() / 10_000.0),
            "isFetching": round.is_some(),
            "saturatedForMs": u64::try_from(behind_for).unwrap_or(u64::MAX),
        })
    }

    /// Begins a round of asking for devices, which ends when it is dropped.
    pub(crate) fn begin_round(&self) -> Round<'_> {
        *self.round.lock() = Some(Asking::default());
        Round(self)
    }

    /// Takes in a poll of the device `id` at `place`, which it keeps until the poll is dropped.
    /// `None` while the last poll of the device still runs: OneUptime hands a device out when its
    /// next poll is due, whether or not the last one has ended.
    pub(crate) fn begin_poll(
        self: &Arc<Self>,
        id: &str,
        place: OwnedSemaphorePermit,
    ) -> Option<RunningPoll> {
        match self.polled.lock().entry(id.to_string()) {
            Entry::Occupied(_) => return None,
            Entry::Vacant(not_polled) => not_polled.insert(true),
        };
        Some(RunningPoll {
            places: Arc::clone(self),
            id: id.to_string(),
            place: Some(place),
        })
    }
}

/// A round of asking for the devices that are due.
#[derive(Debug)]
pub(crate) struct Round<'a>(&'a DevicePollPlaces);

impl Round<'_> {
    /// Room for the next devices: every free place, once half of all are free, so that one
    /// question brings many. Fewer are enough when that takes too long, at least one.
    pub(crate) async fn room(&self) -> Result<OwnedSemaphorePermit, AcquireError> {
        let half = self.places(self.0.capacity.div_ceil(2));
        let mut room = match tokio::time::timeout(LONGEST_WAIT_FOR_HALF, half).await {
            Ok(half) => half?,
            Err(_) => self.places(1).await?,
        };
        let others = permits(self.0.places.available_permits());
        if let Ok(others) = Arc::clone(&self.0.places).try_acquire_many_owned(others) {
            room.merge(others);
        }
        Ok(room)
    }

    /// The next `count` places that come free.
    pub(crate) async fn places(&self, count: usize) -> Result<OwnedSemaphorePermit, AcquireError> {
        self.wait_for_room(true);
        let places = Arc::clone(&self.0.places).acquire_many_owned(permits(count));
        let places = places.await;
        self.wait_for_room(false);
        places
    }

    fn wait_for_room(&self, waits: bool) {
        if let Some(round) = self.0.round.lock().as_mut() {
            round.waits_for_room = waits;
        }
    }

    /// OneUptime handed out as many devices as there was room for: more may be due.
    pub(crate) fn more_are_due(&self) {
        if let Some(round) = self.0.round.lock().as_mut() {
            round.behind_since.get_or_insert_with(Instant::now);
        }
    }
}

impl Drop for Round<'_> {
    fn drop(&mut self) {
        *self.0.round.lock() = None;
    }
}

fn permits(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// A poll that runs: once it is dropped, its device may be polled again, and its place is free.
#[derive(Debug)]
pub(crate) struct RunningPoll {
    places: Arc<DevicePollPlaces>,
    id: String,
    /// `None` once it was given back.
    place: Option<OwnedSemaphorePermit>,
}

impl RunningPoll {
    /// Gives the place to another device. The poll goes on without one, and until it ends its own
    /// device gets no second poll.
    pub(crate) fn give_back_place(&mut self) {
        if let Some(has_place) = self.places.polled.lock().get_mut(&self.id) {
            *has_place = false;
        }
        drop(self.place.take());
    }
}

impl Drop for RunningPoll {
    fn drop(&mut self) {
        self.places.polled.lock().remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What `room` comes to within `wait`.
    async fn within<T>(wait: Duration, room: impl Future<Output = T>) -> Option<T> {
        tokio::time::timeout(wait, room).await.ok()
    }

    #[tokio::test(start_paused = true)]
    async fn room_is_half_of_the_places_or_after_a_while_what_is_free() -> TestResult {
        let places = DevicePollPlaces::new(5);
        let round = places.begin_round();
        let moment = Duration::from_millis(900);
        // With no poll, all of them.
        let mut held = round.room().await?;
        assert_eq!(held.num_permits(), 5);

        // Two of five are not enough at once, three are.
        let two = held.split(2);
        drop(two);
        assert!(within(moment, round.room()).await.is_none());
        drop(held.split(1));
        let room = within(moment, round.room()).await.ok_or("no room")??;
        assert_eq!(room.num_permits(), 3);

        // The other two are held for long: what comes free is used.
        drop(room);
        let mut held = round.room().await?;
        drop(held.split(1));
        let room = within(2 * moment, round.room()).await.ok_or("no room")??;
        assert_eq!(room.num_permits(), 1);

        // With no place free the round waits for the next one.
        assert_eq!(places.waiting(), 0);
        let (room, ()) = tokio::join!(round.room(), async {
            tokio::time::sleep(Duration::from_secs(300)).await;
            assert_eq!(places.waiting(), 1);
            drop(held.split(1));
        });
        assert_eq!(room?.num_permits(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_device_has_one_poll_at_a_time() -> TestResult {
        let places = DevicePollPlaces::new(2);
        let round = places.begin_round();
        let poll = places.begin_poll("device-1", round.places(1).await?);
        assert!(poll.is_some());
        let second = places.begin_poll("device-1", round.places(1).await?);
        assert!(second.is_none());
        assert_eq!(places.in_use(), 1);
        assert_eq!(places.places.available_permits(), 1);
        drop(poll);
        assert_eq!(places.places.available_permits(), 2);
        let next = places.begin_poll("device-1", round.places(1).await?);
        assert!(next.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn a_poll_without_its_place_is_still_the_only_one_of_its_device() -> TestResult {
        let places = DevicePollPlaces::new(1);
        let round = places.begin_round();
        let poll = places.begin_poll("device-1", round.places(1).await?);
        let mut poll = poll.ok_or("no poll")?;
        assert_eq!(places.in_use(), 1);
        poll.give_back_place();
        assert_eq!(places.in_use(), 0);
        assert_eq!(places.places.available_permits(), 1);

        let second = places.begin_poll("device-1", round.places(1).await?);
        assert!(second.is_none());
        let other = places.begin_poll("device-2", round.places(1).await?);
        assert!(other.is_some());
        assert_eq!(places.in_use(), 1);
        drop(other);
        drop(poll);
        let next = places.begin_poll("device-1", round.places(1).await?);
        assert!(next.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn the_probe_is_behind_while_more_devices_are_due_than_it_has_places_for() -> TestResult {
        let places = DevicePollPlaces::new(1);
        let round = places.begin_round();
        assert!(!places.is_saturated());
        let poll = places.begin_poll("device-1", round.places(1).await?);
        assert!(!places.is_saturated());
        // All places are taken, and the round waits for one.
        assert!(within(Duration::ZERO, round.room()).await.is_none());
        assert!(places.is_saturated());
        round.wait_for_room(false);
        // OneUptime handed out as many as it was asked for.
        round.more_are_due();
        drop(poll);
        assert!(places.is_saturated());
        drop(round);
        assert!(!places.is_saturated());
        Ok(())
    }
}
