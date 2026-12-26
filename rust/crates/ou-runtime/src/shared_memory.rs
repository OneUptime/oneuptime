//! What many things that go on at the same time hold in memory together.
//!
//! Each of them has a limit of its own, and a server has many at once. Each holds a little, which
//! is all that most ever need. What one holds beyond that it takes from what all of its kind
//! share. When nothing is left there it waits until others give back what they have.

use crate::job_places::WaitsOutside as _;
use std::fmt;
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::time::{timeout, Instant};

const MIB: usize = 1024 * 1024;
/// What is taken of the shared memory at a time (`4 MiB`).
const STEP_BYTES: usize = 4 * MIB;

/// The memory that all of a kind share, for a `static`.
#[derive(Debug)]
pub struct SharedMemory {
    own_bytes: usize,
    shared_steps: usize,
    steps: Semaphore,
    /// One at a time may hold more than is shared, up to its own limit, so that there is always
    /// one that goes on to its end and gives back what it has.
    beyond: Semaphore,
}

impl SharedMemory {
    /// `own_mb` for each at once, and `shared_mb` for all together beyond that.
    pub const fn of_megabytes(own_mb: usize, shared_mb: usize) -> Self {
        let shared_steps = shared_mb * MIB / STEP_BYTES;
        Self {
            own_bytes: own_mb * MIB,
            shared_steps,
            steps: Semaphore::const_new(shared_steps),
            beyond: Semaphore::const_new(1),
        }
    }

    pub const fn share(&'static self) -> MemoryShare {
        MemoryShare {
            of: self,
            steps: 0,
            is_beyond: false,
        }
    }

    /// What to take of it to hold `bytes`.
    const fn steps_for(&self, bytes: usize) -> usize {
        bytes.saturating_sub(self.own_bytes).div_ceil(STEP_BYTES)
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
        let given = timeout(longest, of.next(needed, missing)).outside().await;
        match given.map_err(|_| AllHeld)?? {
            Given::Steps => self.steps += missing,
            Given::PlaceBeyond => self.is_beyond = true,
        }
        Ok(asked_at.elapsed())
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
        let steps = u32::try_from(missing).unwrap_or(u32::MAX);
        if let Ok(free) = self.of.steps.try_acquire_many(steps) {
            free.forget();
            self.steps += missing;
            return Ok(());
        }
        let place = self.of.beyond.try_acquire().map_err(|_| AllHeld)?;
        place.forget();
        self.is_beyond = true;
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
        self.of.steps.add_permits(self.steps - needed);
        self.steps = needed;
        if std::mem::take(&mut self.is_beyond) {
            self.of.beyond.add_permits(1);
        }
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
}
