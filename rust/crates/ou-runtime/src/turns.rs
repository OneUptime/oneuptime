//! Long work on a thread that it shares with others.
//!
//! A task has its thread until it waits for something, and what reads a large request waits for
//! nothing meanwhile. So such work divides itself: the pages, the health checks and the renewal of
//! a job's lease that wait for the same thread have their turn between two of its parts.

use std::time::{Duration, Instant};
use tokio::runtime::{Handle, RuntimeFlavor};

/// How long work goes on before others have their turn.
const TURN: Duration = Duration::from_millis(10);

/// The turns of work that has many parts.
#[derive(Debug, Clone, Copy)]
pub struct Turns {
    since: Instant,
}

impl Turns {
    /// Of work that begins now.
    pub fn start() -> Self {
        Self {
            since: Instant::now(),
        }
    }

    /// Between two parts of the work: lets others have their turn, once this one was long enough.
    pub async fn next(&mut self) {
        if self.since.elapsed() >= TURN {
            tokio::task::yield_now().await;
            self.since = Instant::now();
        }
    }
}

/// Does `work` that has no parts to divide it by: what else waits for this thread goes on with
/// another one meanwhile.
pub fn set_apart<T>(work: impl FnOnce() -> T) -> T {
    let has_other_threads = Handle::try_current()
        .is_ok_and(|runtime| runtime.runtime_flavor() == RuntimeFlavor::MultiThread);
    if has_other_threads {
        tokio::task::block_in_place(work)
    } else {
        work()
    }
}

/// A limit to how long a thread works on one thing: its own time, not what the machine does
/// besides.
#[derive(Debug, Clone, Copy)]
pub struct WorkTime {
    since: Instant,
    /// What the thread had worked when it was asked first.
    worked_before: Option<Duration>,
    longest: Duration,
}

impl WorkTime {
    /// Of work that this thread begins now.
    pub fn up_to(longest: Duration) -> Self {
        Self {
            since: Instant::now(),
            worked_before: None,
            longest,
        }
    }

    /// Whether this thread, which began the work, has worked that long.
    pub fn is_over(&mut self) -> bool {
        let passed = self.since.elapsed();
        // Nearly all work is done within a turn: for that, its thread is not asked.
        if passed < self.longest.min(TURN) {
            return false;
        }
        let before = *self.worked_before.get_or_insert_with(worked_by_this_thread);
        passed >= self.longest && worked_by_this_thread().saturating_sub(before) >= self.longest
    }
}

#[cfg(unix)]
fn worked_by_this_thread() -> Duration {
    let worked = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Duration::new(
        u64::try_from(worked.tv_sec).unwrap_or_default(),
        u32::try_from(worked.tv_nsec).unwrap_or_default(),
    )
}

/// Where a thread's own time is not to be had, what has passed stands for it.
#[cfg(not(unix))]
fn worked_by_this_thread() -> Duration {
    static BEGINNING: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
    BEGINNING.elapsed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[tokio::test]
    async fn others_have_their_turn_between_the_parts_of_long_work() {
        let had_a_turn = Arc::new(AtomicBool::new(false));
        let other = Arc::clone(&had_a_turn);
        tokio::spawn(async move { other.store(true, Ordering::Relaxed) });

        // Nothing is waited for between the parts of short work.
        let mut turns = Turns::start();
        turns.since += TURN;
        turns.next().await;
        assert!(!had_a_turn.load(Ordering::Relaxed));

        turns.since = Instant::now();
        while !had_a_turn.load(Ordering::Relaxed) {
            assert!(turns.since.elapsed() < 100 * TURN, "no other had its turn");
            turns.next().await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn others_go_on_while_work_is_set_apart() -> Result<(), Box<dyn std::error::Error>> {
        let (done, is_done) = std::sync::mpsc::channel();
        let work = tokio::spawn(async move {
            // The runtime's only thread does it, and waits for what another task does.
            tokio::spawn(async move { done.send(true) });
            set_apart(|| is_done.recv_timeout(Duration::from_secs(60)))
        });
        assert_eq!(work.await?, Ok(true));
        Ok(())
    }

    #[tokio::test]
    async fn a_runtime_of_one_thread_does_the_work_itself() {
        assert_eq!(set_apart(|| 1), 1);
    }

    #[test]
    fn only_a_threads_own_work_is_its_time() {
        assert!(WorkTime::up_to(Duration::ZERO).is_over());
        let mut time = WorkTime::up_to(Duration::from_millis(20));
        let mut worked = 0_u64;
        while !time.is_over() {
            worked = std::hint::black_box(worked.wrapping_add(1));
        }
        assert!(time.since.elapsed() >= Duration::from_millis(20));
        let mut asleep = WorkTime::up_to(Duration::from_millis(20));
        std::thread::sleep(Duration::from_millis(40));
        assert!(!asleep.is_over());
    }
}
