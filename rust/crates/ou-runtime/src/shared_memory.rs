//! What many things that go on at the same time hold in memory together.
//!
//! Each of them has a limit of its own, and a server has many at once. Each holds a little, which
//! is all that most ever need. What one holds beyond that it takes from what all of its kind
//! share. When nothing is left there it waits until others give back what they have.
//!
//! Where they are of several owners, as the checks of all projects are, one owner could have all
//! of it for as long as it likes. So those of an owner have no more together than they leave free
//! for the others.

use crate::job_places::WaitsOutside as _;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::fmt;
use std::pin::pin;
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};
use tokio::time::{timeout, Instant};

const MIB: usize = 1024 * 1024;
/// What is taken of the shared memory at a time (`4 MiB`).
const STEP_BYTES: usize = 4 * MIB;

/// The memory that all of a kind share, for a `static`.
#[derive(Debug)]
pub struct SharedMemory {
    own_bytes: usize,
    step_bytes: usize,
    shared_steps: usize,
    steps: Semaphore,
    /// One at a time may hold more than is shared, up to its own limit, so that there is always
    /// one that goes on to its end and gives back what it has.
    beyond: Semaphore,
    /// How many of the steps those of each owner have together.
    of_owners: Mutex<BTreeMap<u128, usize>>,
    /// Told when something is given back.
    given_back: Notify,
}

impl SharedMemory {
    /// `own_mb` for each at once, and `shared_mb` for all together beyond that.
    pub const fn of_megabytes(own_mb: usize, shared_mb: usize) -> Self {
        Self::in_steps_of(STEP_BYTES, own_mb * MIB, shared_mb)
    }

    /// For a kind of which there are very many, each with little: `own_bytes` for each at once, and
    /// `shared_mb` for all together beyond that, of which they take `step_bytes` at a time.
    pub const fn in_steps_of(step_bytes: usize, own_bytes: usize, shared_mb: usize) -> Self {
        let shared_steps = shared_mb * MIB / step_bytes;
        Self {
            own_bytes,
            step_bytes,
            shared_steps,
            steps: Semaphore::const_new(shared_steps),
            beyond: Semaphore::const_new(1),
            of_owners: Mutex::new(BTreeMap::new()),
            given_back: Notify::const_new(),
        }
    }

    pub const fn share(&'static self) -> MemoryShare {
        MemoryShare {
            of: self,
            owner: None,
            steps: 0,
            is_beyond: false,
        }
    }

    /// The share of one of several that `owner` has. Together they take no more of what is shared
    /// than they leave free: half of it while nobody else has any, and less the more others have.
    /// One that needs more takes the place of the one that may hold more than there is, and leaves
    /// its part of what is shared to the others then.
    pub const fn share_of(&'static self, owner: u128) -> MemoryShare {
        MemoryShare {
            of: self,
            owner: Some(owner),
            steps: 0,
            is_beyond: false,
        }
    }

    /// What to take of it to hold `bytes`.
    const fn steps_for(&self, bytes: usize) -> usize {
        bytes
            .saturating_sub(self.own_bytes)
            .div_ceil(self.step_bytes)
    }

    /// Waits until `missing` are free of the `needed` steps, or the place of the one that may hold
    /// more than there is. Who asked first gets them first.
    async fn next(&self, needed: usize, missing: usize) -> Result<Given, AllHeld> {
        let is_shared = needed <= self.shared_steps;
        let missing = u32::try_from(missing).unwrap_or(u32::MAX);
        let (permit, given) = tokio::select! {
            biased;
            permit = self.steps.acquire_many(missing), if is_shared => (permit, Given::Steps),
            permit = self.beyond.acquire() => (permit, Given::PlaceBeyond),
        };
        // `MemoryShare` gives them back.
        permit.map_err(|_| AllHeld)?.forget();
        Ok(given)
    }

    /// Waits for the same where those of one owner leave something to the others.
    async fn next_of(&self, owner: u128, missing: usize) -> Given {
        loop {
            let mut given_back = pin!(self.given_back.notified());
            // From here on it hears of what is given back while it looks.
            given_back.as_mut().enable();
            if let Some(given) = self.take(Some(owner), missing) {
                return given;
            }
            given_back.await;
        }
    }

    /// What there is now of `missing` steps, or of the place beyond.
    fn take(&self, owner: Option<u128>, missing: usize) -> Option<Given> {
        if self.take_steps(owner, missing) {
            return Some(Given::Steps);
        }
        // `MemoryShare` gives it back.
        self.beyond.try_acquire().ok()?.forget();
        Some(Given::PlaceBeyond)
    }

    fn take_steps(&self, owner: Option<u128>, missing: usize) -> bool {
        let mut of_owners = self.of_owners.lock();
        let held = owner.and_then(|owner| of_owners.get(&owner));
        let held = held.copied().unwrap_or_default() + missing;
        let left = self.steps.available_permits().checked_sub(missing);
        if left.is_none_or(|left| owner.is_some() && held > left) {
            return false;
        }
        let steps = u32::try_from(missing).unwrap_or(u32::MAX);
        let Ok(free) = self.steps.try_acquire_many(steps) else {
            return false;
        };
        // `MemoryShare` gives them back.
        free.forget();
        if let Some(owner) = owner {
            of_owners.insert(owner, held);
        }
        true
    }

    fn give_back_steps(&self, owner: Option<u128>, steps: usize) {
        if let Some(owner) = owner {
            let mut of_owners = self.of_owners.lock();
            let held = of_owners.remove(&owner).unwrap_or_default();
            let held = held.saturating_sub(steps);
            if held > 0 {
                of_owners.insert(owner, held);
            }
        }
        self.steps.add_permits(steps);
        self.given_back.notify_waiters();
    }
}

/// Others held all of it for as long as it was waited for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllHeld;

impl fmt::Display for AllHeld {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("others hold all the memory there is")
    }
}

impl std::error::Error for AllHeld {}

/// What one has of [`SharedMemory`]. It is free again when this is dropped.
#[derive(Debug)]
pub struct MemoryShare {
    of: &'static SharedMemory,
    owner: Option<u128>,
    steps: usize,
    is_beyond: bool,
}

/// What came first for one that waits.
enum Given {
    Steps,
    PlaceBeyond,
}

impl MemoryShare {
    /// Sees to it that there is memory for `bytes` in all: gives back what is more than that, and
    /// waits for what is missing, up to `longest`. A job gives up its place while it waits.
    /// Answers how long that took.
    ///
    /// # Errors
    /// When there was none in that time.
    pub async fn hold(&mut self, bytes: usize, longest: Duration) -> Result<Duration, AllHeld> {
        self.give_back_to(bytes);
        let needed = self.of.steps_for(bytes);
        if needed <= self.steps || self.is_beyond {
            return Ok(Duration::ZERO);
        }
        let (of, missing) = (self.of, needed - self.steps);
        let asked_at = Instant::now();
        let waits = async {
            let given = match self.owner {
                Some(owner) => of.next_of(owner, missing).await,
                None => of.next(needed, missing).await?,
            };
            // At once: a job waits for its place again after this, and may end there.
            self.keep(given, missing);
            Ok(())
        };
        let waited = timeout(longest, waits).outside().await;
        waited.map_err(|_| AllHeld)??;
        Ok(asked_at.elapsed())
    }

    fn keep(&mut self, given: Given, missing: usize) {
        match given {
            Given::Steps => self.steps += missing,
            Given::PlaceBeyond => {
                self.is_beyond = true;
                if self.owner.is_some() {
                    self.of
                        .give_back_steps(self.owner, std::mem::take(&mut self.steps));
                }
            }
        }
    }

    /// Sees to it that there is memory for `bytes` in all, if it is there now, and gives nothing
    /// back.
    ///
    /// # Errors
    /// When others hold what is missing.
    pub fn hold_at_least(&mut self, bytes: usize) -> Result<(), AllHeld> {
        let missing = self.of.steps_for(bytes).saturating_sub(self.steps);
        if missing == 0 || self.is_beyond {
            return Ok(());
        }
        let given = self.of.take(self.owner, missing).ok_or(AllHeld)?;
        self.keep(given, missing);
        Ok(())
    }

    /// Whether it holds anything beyond what each has at once.
    pub const fn has_more_than_its_own(&self) -> bool {
        self.steps > 0 || self.is_beyond
    }

    /// Gives back what is more than `bytes` need in all.
    pub fn give_back_to(&mut self, bytes: usize) {
        let needed = self.of.steps_for(bytes);
        if needed > self.steps {
            return;
        }
        if std::mem::take(&mut self.is_beyond) {
            self.of.beyond.add_permits(1);
        }
        self.of.give_back_steps(self.owner, self.steps - needed);
        self.steps = needed;
    }
}

impl Drop for MemoryShare {
    fn drop(&mut self) {
        self.give_back_to(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job_places::JobPlaces;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const LONGEST: Duration = Duration::from_secs(300);

    /// `8 MiB` for each, and so much for all of the test's own together.
    fn memory(shared_mb: usize) -> &'static SharedMemory {
        Box::leak(Box::new(SharedMemory::of_megabytes(8, shared_mb)))
    }

    fn free(of: &SharedMemory) -> (usize, usize) {
        let free_mb = of.steps.available_permits() * STEP_BYTES / MIB;
        (free_mb, of.beyond.available_permits())
    }

    #[tokio::test(start_paused = true)]
    async fn one_takes_what_it_holds_beyond_its_own_and_gives_it_back() -> TestResult {
        let all = memory(16);
        let mut one = all.share();
        for (holds_mb, left) in [(8, (16, 1)), (9, (12, 1)), (20, (4, 1)), (12, (12, 1))] {
            assert_eq!(one.hold(holds_mb * MIB, LONGEST).await?, Duration::ZERO);
            assert_eq!(free(all), left, "{holds_mb}");
        }
        // One may go beyond what there is, and has nothing more to wait for then.
        one.hold(100 * MIB, LONGEST).await?;
        one.hold(1_000 * MIB, LONGEST).await?;
        assert_eq!(free(all), (12, 0));
        one.hold(12 * MIB, LONGEST).await?;
        assert_eq!(free(all), (12, 1));
        one.hold(100 * MIB, LONGEST).await?;
        drop(one);
        assert_eq!(free(all), (16, 1));
        Ok(())
    }

    #[test]
    fn many_that_hold_little_take_small_steps() {
        const KIB: usize = 1024;
        let all: &SharedMemory =
            Box::leak(Box::new(SharedMemory::in_steps_of(4 * KIB, 16 * KIB, 1)));
        let free = || {
            (
                all.steps.available_permits(),
                all.beyond.available_permits(),
            )
        };
        let mut one = all.share();
        for (holds, left) in [(16 * KIB, 256), (16 * KIB + 1, 255), (30 * KIB, 252)] {
            assert_eq!(one.hold_at_least(holds), Ok(()));
            assert_eq!(free(), (left, 1), "{holds}");
        }
        one.give_back_to(17 * KIB);
        assert_eq!(free(), (255, 1));
        // What is left would do for 255 more like it.
        let others: Vec<MemoryShare> = (0..255)
            .map(|_| {
                let mut other = all.share();
                assert_eq!(other.hold_at_least(20 * KIB), Ok(()));
                other
            })
            .collect();
        assert_eq!(free(), (0, 1));
        drop(others);
        assert_eq!(free(), (255, 1));
    }

    #[test]
    fn one_that_finds_nothing_left_is_told_so_at_once() {
        let all = memory(16);
        let (mut one, mut beyond, mut other) = (all.share(), all.share(), all.share());
        assert_eq!(one.hold_at_least(8 * MIB), Ok(()));
        assert!(!one.has_more_than_its_own());
        assert_eq!(one.hold_at_least(20 * MIB), Ok(()));
        assert_eq!(one.hold_at_least(9 * MIB), Ok(()));
        assert_eq!((free(all), one.has_more_than_its_own()), ((4, 1), true));
        assert_eq!(beyond.hold_at_least(100 * MIB), Ok(()));
        assert_eq!(beyond.hold_at_least(200 * MIB), Ok(()));
        assert_eq!((free(all), beyond.has_more_than_its_own()), ((4, 0), true));

        assert_eq!(other.hold_at_least(13 * MIB), Err(AllHeld));
        assert_eq!(other.hold_at_least(12 * MIB), Ok(()));
        one.give_back_to(0);
        assert_eq!(other.hold_at_least(24 * MIB), Ok(()));
        assert_eq!(free(all), (0, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn what_does_not_fit_waits_until_others_give_back_what_they_have() -> TestResult {
        let all = memory(16);
        let (mut holds_all, mut is_beyond) = (all.share(), all.share());
        holds_all.hold(24 * MIB, LONGEST).await?;
        is_beyond.hold(24 * MIB, LONGEST).await?;
        let went_on = Arc::new(Mutex::new(Vec::new()));
        let mut waiting = Vec::new();
        for name in ["first", "second"] {
            let went_on = Arc::clone(&went_on);
            waiting.push(tokio::spawn(async move {
                let mut one = all.share();
                let waited = one.hold(16 * MIB, LONGEST).await;
                went_on.lock().await.push(name);
                waited
            }));
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        // What fits into its own memory does not wait.
        assert_eq!(all.share().hold(8 * MIB, LONGEST).await?, Duration::ZERO);
        assert!(went_on.lock().await.is_empty());
        drop(holds_all);
        for one in waiting {
            assert!(one.await?? > Duration::ZERO);
        }
        assert_eq!(*went_on.lock().await, ["first", "second"]);
        drop(is_beyond);
        assert_eq!(free(all), (16, 1));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn one_that_needs_more_than_is_shared_does_not_hold_up_others() -> TestResult {
        let all = memory(16);
        let (mut is_beyond, mut waits) = (all.share(), all.share());
        is_beyond.hold(100 * MIB, LONGEST).await?;
        let small = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            all.share().hold(24 * MIB, LONGEST).await
        };
        let (large, small) = tokio::join!(waits.hold(100 * MIB, LONGEST), small);
        assert_eq!((large, small), (Err(AllHeld), Ok(Duration::ZERO)));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn memory_is_waited_for_as_long_as_is_said() -> TestResult {
        let all = memory(0);
        let mut is_beyond = all.share();
        is_beyond.hold(9 * MIB, LONGEST).await?;
        let (mut one, asked_at) = (all.share(), Instant::now());
        assert_eq!(one.hold(9 * MIB, LONGEST).await, Err(AllHeld));
        assert_eq!(asked_at.elapsed(), LONGEST);
        // It may ask again.
        drop(is_beyond);
        assert_eq!(one.hold(9 * MIB, LONGEST).await, Ok(Duration::ZERO));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn those_of_one_owner_leave_memory_to_the_others() -> TestResult {
        let all = memory(32);
        let [mut first, mut second, mut third] = [(); 3].map(|()| all.share_of(1));
        first.hold(20 * MIB, LONGEST).await?;
        assert_eq!(free(all), (20, 1));
        // They would have 20 MB together, and the others 12: one goes beyond, and the next waits.
        second.hold(16 * MIB, LONGEST).await?;
        assert_eq!(free(all), (20, 0));
        assert_eq!(third.hold(16 * MIB, LONGEST).await, Err(AllHeld));
        assert_eq!(third.hold_at_least(16 * MIB), Err(AllHeld));
        // What the owner has left of its part, and what is its own, it gets.
        assert_eq!(third.hold(12 * MIB, LONGEST).await?, Duration::ZERO);

        let (mut of_another, mut of_a_third) = (all.share_of(2), all.share_of(3));
        assert_eq!(of_another.hold(16 * MIB, LONGEST).await?, Duration::ZERO);
        assert_eq!(of_a_third.hold(12 * MIB, LONGEST).await?, Duration::ZERO);
        assert_eq!(free(all), (4, 0));
        drop((first, second, third, of_another, of_a_third));
        assert_eq!(free(all), (32, 1));
        assert!(all.of_owners.lock().is_empty());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn one_of_an_owner_that_goes_beyond_gives_back_what_it_had() -> TestResult {
        let all = memory(32);
        let mut one = all.share_of(1);
        one.hold(20 * MIB, LONGEST).await?;
        one.hold(1_000 * MIB, LONGEST).await?;
        assert_eq!(free(all), (32, 0));
        // So another of the same owner has as much as if it were alone.
        let mut other = all.share_of(1);
        other.hold(24 * MIB, LONGEST).await?;
        assert_eq!(free(all), (16, 0));
        drop(one);
        assert_eq!(free(all), (16, 1));
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn one_of_an_owner_waits_until_another_gives_something_back() -> TestResult {
        let all = memory(32);
        let [mut first, mut beyond, mut waits] = [(); 3].map(|()| all.share_of(1));
        first.hold(24 * MIB, LONGEST).await?;
        beyond.hold(24 * MIB, LONGEST).await?;
        let gives_back = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            // Not enough yet.
            first.give_back_to(20 * MIB);
            tokio::time::sleep(Duration::from_secs(1)).await;
            first.give_back_to(8 * MIB);
        };
        let (waited, ()) = tokio::join!(waits.hold(24 * MIB, LONGEST), gives_back);
        assert_eq!(waited, Ok(Duration::from_secs(2)));
        assert_eq!(free(all), (16, 0));
        Ok(())
    }

    /// A job that was given its memory waits for its place as a job after that, and its time may
    /// be over by then.
    #[tokio::test(start_paused = true)]
    async fn one_that_ends_before_it_goes_on_gives_back_what_it_was_given() -> TestResult {
        let second = Duration::from_secs(1);
        let all = memory(32);
        for (owner, gets_place_beyond) in [
            (None, false),
            (None, true),
            (Some(1), false),
            (Some(1), true),
        ] {
            let (mut steps, mut beyond) = (all.share(), all.share());
            steps.hold(40 * MIB, LONGEST).await?;
            beyond.hold(1_000 * MIB, LONGEST).await?;
            assert_eq!(free(all), (0, 0));

            let places = Arc::new(JobPlaces::new(1, &[]));
            let job = async {
                let mut waits = owner.map_or_else(|| all.share(), |owner| all.share_of(owner));
                waits.hold(12 * MIB, LONGEST).await
            };
            let mut job = Box::pin(places.take("Monitors").await.hold_while(job));
            assert!(timeout(second, &mut job).await.is_err());
            let _another_job = places.take("Monitors").await;
            let (given_back, still_held) = if gets_place_beyond {
                (beyond, steps)
            } else {
                (steps, beyond)
            };
            drop(given_back);
            assert!(timeout(second, &mut job).await.is_err());
            drop((job, still_held));
            assert_eq!(free(all), (32, 1), "{owner:?}, {gets_place_beyond}");
            assert!(all.of_owners.lock().is_empty());
        }
        Ok(())
    }
}
