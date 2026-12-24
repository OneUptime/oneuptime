//! What the runs of workflows hold in memory together.
//!
//! A run may keep 512 MB of what its steps returned, and a hundred run at once. What one holds
//! beyond a little it takes from what all runs share ([`SharedMemory`]), and waits while others
//! have that. The wait is not counted as time of the run.

use crate::types::WorkflowError;
use ou_config::TextRoom;
use ou_runtime::shared_memory::{MemoryShare, SharedMemory};
use std::time::Duration;
use tokio::sync::Mutex;

const MIB: usize = 1024 * 1024;
/// What each run holds at once, and what all of this process share beyond that.
pub(crate) static OF_ALL_RUNS: SharedMemory = SharedMemory::of_megabytes(8, 512);
/// The rooms in which values are made, each when they did not fit into the one before, in MB.
const ROOMS_MB: [usize; 2] = [1, 32];
/// How long a run waits for memory in all, in milliseconds. Its job has that much more time.
pub(crate) const LONGEST_WAIT_MS: u64 = 5 * 60 * 1000;
/// How often a step has the values that are made for it: as they were made, as the log shows them
/// and as its component takes them.
const COPIES: usize = 3;

/// What one run has of the memory that all share.
#[derive(Debug)]
pub struct RunMemory(Mutex<Held>);

#[derive(Debug)]
struct Held {
    share: MemoryShare,
    /// What the steps until now returned and logged.
    kept: usize,
    /// What was made for the step that runs.
    made: usize,
    may_wait: Duration,
    waited: Duration,
}

impl Held {
    /// What the run needs with `more` for its step. The settings of a step are filled in from a
    /// copy of what is kept.
    fn with(&self, more: usize) -> usize {
        let for_step = self.made.saturating_add(more).saturating_mul(COPIES);
        self.kept.saturating_mul(2).saturating_add(for_step)
    }

    async fn hold(&mut self, more: usize) -> Result<(), WorkflowError> {
        let held = self.share.hold(self.with(more), self.may_wait).await;
        let waited = held.map_err(|_| {
            WorkflowError::BadData(
                "This run waited 5 minutes for memory that other runs of workflows hold. Run it again later. A run whose steps return no more than 2 MB does not wait.".to_string(),
            )
        })?;
        self.may_wait = self.may_wait.saturating_sub(waited);
        self.waited += waited;
        Ok(())
    }
}

impl Default for RunMemory {
    fn default() -> Self {
        Self::of(&OF_ALL_RUNS)
    }
}

impl RunMemory {
    /// What one run has of `all`.
    pub fn of(all: &'static SharedMemory) -> Self {
        Self(Mutex::new(Held {
            share: all.share(),
            kept: 0,
            made: 0,
            may_wait: Duration::from_millis(LONGEST_WAIT_MS),
            waited: Duration::ZERO,
        }))
    }

    /// What `make` makes, in as much room as that takes, up to `most_mb`. It is made again in
    /// more room when it did not fit, so `make` may do nothing else.
    ///
    /// # Errors
    /// When the run waited too long for the room.
    pub async fn make<T>(
        &self,
        most_mb: usize,
        make: impl Fn(&TextRoom) -> T,
    ) -> Result<T, WorkflowError> {
        let mut held = self.0.lock().await;
        let mut smaller = ROOMS_MB.into_iter().filter(|room| *room < most_mb);
        loop {
            let smaller_mb = smaller.next();
            let room_mb = smaller_mb.unwrap_or(most_mb);
            held.hold(room_mb.saturating_mul(MIB)).await?;
            let room = TextRoom::of_megabytes(room_mb);
            let made = make(&room);
            if smaller_mb.is_none() || room.check().is_ok() {
                held.made += room.taken();
                let needed = held.with(0);
                held.share.give_back_to(needed);
                return Ok(made);
            }
        }
    }

    /// The step has ended: from now on the run keeps `bytes` of what its steps returned and
    /// logged, and nothing else.
    ///
    /// # Errors
    /// As [`Self::make`]'s.
    pub(crate) async fn keep(&self, bytes: usize) -> Result<(), WorkflowError> {
        let mut held = self.0.lock().await;
        (held.kept, held.made) = (bytes, 0);
        held.hold(0).await
    }

    /// How long the run waited since this was last asked.
    pub(crate) fn take_waited(&mut self) -> Duration {
        std::mem::take(&mut self.0.get_mut().waited)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use tokio::time::Instant;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What a test's own runs share.
    fn memory(shared_mb: usize) -> &'static SharedMemory {
        Box::leak(Box::new(SharedMemory::of_megabytes(8, shared_mb)))
    }

    #[tokio::test]
    async fn values_are_made_in_more_room_until_they_fit() -> TestResult {
        let run = RunMemory::of(memory(1024));
        let tries = RefCell::new(0);
        for (size_mb, most_mb, tried, has_fitted) in [
            (1, 256, 1, true),
            (2, 256, 2, true),
            (100, 256, 3, true),
            (300, 256, 3, false),
            (2, 1, 1, false),
        ] {
            tries.replace(0);
            let make = |room: &TextRoom| {
                tries.replace_with(|tries| *tries + 1);
                room.take(size_mb * MIB).is_ok()
            };
            assert_eq!(run.make(most_mb, make).await?, has_fitted, "{size_mb}");
            assert_eq!(*tries.borrow(), tried, "{size_mb}");
        }
        assert_eq!(run.0.lock().await.made, 103 * MIB);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_run_waits_for_what_other_runs_hold_and_is_told_how_long() -> TestResult {
        let all = memory(16);
        let (one, other) = (RunMemory::of(all), RunMemory::of(all));
        // Both the place of the one that may hold more than there is, and all that is shared.
        one.keep(100 * MIB).await?;
        other.keep(12 * MIB).await?;
        let mut run = RunMemory::of(all);
        run.keep(2 * MIB).await?;
        run.make(1, |room| room.take(1)).await??;
        assert_eq!(run.take_waited(), Duration::ZERO);

        let (second, asked_at) = (Duration::from_secs(1), Instant::now());
        let gives_back = async {
            tokio::time::sleep(second).await;
            other.keep(0).await
        };
        let (kept, given_back) = tokio::join!(run.keep(5 * MIB), gives_back);
        kept.and(given_back)?;
        assert_eq!(run.take_waited(), second);
        assert_eq!(run.take_waited(), Duration::ZERO);

        let refused = run.keep(100 * MIB).await.map_err(|error| error.to_string());
        let why = "This run waited 5 minutes for memory that other runs of workflows hold. Run it again later. A run whose steps return no more than 2 MB does not wait.";
        assert_eq!(refused, Err(why.to_string()));
        // It is five minutes for all of its waits together.
        assert_eq!(asked_at.elapsed(), Duration::from_millis(LONGEST_WAIT_MS));
        Ok(())
    }
}
