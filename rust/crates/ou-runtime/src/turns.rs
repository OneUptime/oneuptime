//! Long work on a thread that it shares with others.
//!
//! A task has its thread until it waits for something, and what reads a large request waits for
//! nothing meanwhile. So such work divides itself: the pages, the health checks and the renewal of
//! a job's lease that wait for the same thread have their turn between two of its parts
//! ([`Turns`]). What has no parts, as the unpacking of a body, is done out of their way
//! ([`out_of_the_way`]).

use parking_lot::Mutex;
use std::num::NonZero;
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::sync::Semaphore;

/// How long work goes on before others have their turn.
const TURN: Duration = Duration::from_millis(10);

/// What is no longer than this is gone over in place: it takes a part of a millisecond, and to
/// have another thread go on with the rest takes some of that.
pub const BYTES_IN_PLACE: usize = 64 * 1024;

/// How much is done out of the way at once: as much as there are processors for. More would be
/// done no sooner, and would hold its memory for longer. Two at least, so that a short piece does
/// not wait for a long one.
static OUT_OF_THE_WAY: LazyLock<Semaphore> = LazyLock::new(|| {
    let processors = std::thread::available_parallelism().map_or(1, NonZero::get);
    Semaphore::new(processors.max(2))
});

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

/// Does `work`, which goes over `bytes` bytes and has no parts to divide it by, without holding up
/// what else waits for this thread: in place where it is over soon, else [`set_apart`], as soon as
/// one of the processors is free of such work.
pub async fn out_of_the_way<T>(bytes: usize, work: impl FnOnce() -> T) -> T {
    in_a_turn(&OUT_OF_THE_WAY, bytes, work).await
}

/// [`out_of_the_way`], in one of `turns`.
async fn in_a_turn<T>(turns: &Semaphore, bytes: usize, work: impl FnOnce() -> T) -> T {
    if bytes <= BYTES_IN_PLACE {
        return work();
    }
    // They are never closed.
    let _turn = turns.acquire().await;
    set_apart(work)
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

/// The time that several pieces of work share: that of the threads which do them.
#[derive(Debug)]
pub struct SharedTime {
    longest: Mutex<Duration>,
    /// How long they have worked. One that took more than there was takes it from what is added.
    worked: Mutex<Duration>,
}

impl SharedTime {
    /// So much for all of them together.
    pub fn of(longest: Duration) -> Self {
        Self {
            longest: Mutex::new(longest),
            worked: Mutex::new(Duration::ZERO),
        }
    }

    /// How much of it is left.
    pub fn left(&self) -> Duration {
        let longest = *self.longest.lock();
        longest.saturating_sub(*self.worked.lock())
    }

    /// Adds to it, also for the piece that is done now, whose time is `now`.
    pub fn add(&self, more: Duration, now: &mut WorkTime) {
        {
            let mut longest = self.longest.lock();
            *longest = longest.saturating_add(more);
        }
        now.longest = self.left();
    }

    /// Whether its pieces took longer than a turn, with the one that is done now, whose time is
    /// `now`.
    pub fn is_long(&self, now: &WorkTime) -> bool {
        self.worked.lock().saturating_add(now.since.elapsed()) >= TURN
    }

    /// Does one piece, which is told how long it may take. What its thread worked on it is gone
    /// for the others.
    pub fn work<T>(&self, piece: impl FnOnce(WorkTime) -> T) -> T {
        let time = WorkTime::up_to(self.left());
        let before = worked_by_this_thread();
        let done = piece(time);
        let on_it = worked_by_this_thread().saturating_sub(before);
        let mut worked = self.worked.lock();
        *worked = worked.saturating_add(on_it);
        done
    }
}

/// How long this thread has worked: its own time, not what the machine did besides.
#[cfg(unix)]
pub(crate) fn worked_by_this_thread() -> Duration {
    let worked = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    Duration::new(
        u64::try_from(worked.tv_sec).unwrap_or_default(),
        u32::try_from(worked.tv_nsec).unwrap_or_default(),
    )
}

/// Where a thread's own time is not to be had, what has passed stands for it.
#[cfg(not(unix))]
pub(crate) fn worked_by_this_thread() -> Duration {
    static BEGINNING: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
    BEGINNING.elapsed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{others_go_on, OtherWork};
    use std::future::Future;
    use std::pin::pin;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc, Barrier};
    use std::task::{Context, Poll, Waker};
    use tracing::instrument::{Instrument as _, WithSubscriber as _};
    use tracing::{info_span, Metadata, Span};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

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
    async fn others_go_on_while_work_is_set_apart() -> TestResult {
        // The runtime's only thread does it.
        let work = tokio::spawn(async { set_apart(others_go_on) });
        assert!(work.await?);
        Ok(())
    }

    #[tokio::test]
    async fn a_runtime_of_one_thread_does_the_work_itself() {
        assert_eq!(set_apart(|| 1), 1);
    }

    /// What goes over so much is not done in place.
    const MUCH: usize = BYTES_IN_PLACE + 1;

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn others_go_on_while_much_is_gone_over() -> TestResult {
        let work = tokio::spawn(out_of_the_way(MUCH, others_go_on));
        assert!(work.await?);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_little_is_gone_over_in_place_and_others_wait_for_it() -> TestResult {
        let others = OtherWork::begin();
        let goes_on = tokio::spawn(async move {
            let work = || std::thread::sleep(Duration::from_millis(5));
            let little = others.goes_on_during(|| out_of_the_way(BYTES_IN_PLACE, work));
            (
                little.await,
                others.goes_on_during(|| out_of_the_way(MUCH, work)).await,
            )
        });
        assert_eq!(goes_on.await?, (false, true));
        Ok(())
    }

    #[test]
    fn a_little_waits_for_no_turn() {
        let none = Semaphore::new(0);
        let begun = |bytes| {
            let work = pin!(in_a_turn(&none, bytes, || 1));
            work.poll(&mut Context::from_waker(Waker::noop()))
        };
        assert_eq!(begun(0), Poll::Ready(1));
        assert_eq!(begun(BYTES_IN_PLACE), Poll::Ready(1));
        assert_eq!(begun(MUCH), Poll::Pending);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn no_more_is_gone_over_at_once_than_there_are_turns() -> TestResult {
        assert!(OUT_OF_THE_WAY.available_permits() >= 2);
        let turns = Arc::new(Semaphore::new(2));
        let doing = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        // Each waits for another: two are done at once at least.
        let two = Arc::new(Barrier::new(2));
        let pieces: Vec<_> = (0..20)
            .map(|_| {
                let (turns, two) = (Arc::clone(&turns), Arc::clone(&two));
                let (doing, most) = (Arc::clone(&doing), Arc::clone(&most));
                tokio::spawn(async move {
                    let work = || {
                        most.fetch_max(doing.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                        two.wait();
                        std::thread::sleep(Duration::from_millis(2));
                        doing.fetch_sub(1, Ordering::SeqCst);
                    };
                    in_a_turn(&turns, MUCH, work).await;
                })
            })
            .collect();
        for piece in pieces {
            piece.await?;
        }
        assert_eq!(most.load(Ordering::SeqCst), 2);
        assert_eq!(turns.available_permits(), 2);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_piece_that_nobody_waits_for_any_more_holds_what_it_reads_to_its_end() -> TestResult {
        let held = Arc::new("a request");
        let holds = Arc::clone(&held);
        let (begun, is_begun) = tokio::sync::oneshot::channel();
        let (go_on, goes_on) = mpsc::channel();
        let piece = tokio::spawn(async move {
            let work = move || {
                let is_waited_for = begun.send(()).is_ok();
                is_waited_for && goes_on.recv_timeout(Duration::from_secs(60)).is_ok()
            };
            (out_of_the_way(MUCH, work).await, holds.len())
        });
        is_begun.await?;
        piece.abort();
        assert_eq!(Arc::strong_count(&held), 2);
        go_on.send(())?;
        assert!(piece.await.map_or(true, |(done, _)| done));
        assert_eq!(Arc::strong_count(&held), 1);
        Ok(())
    }

    #[test]
    fn a_runtime_that_ends_has_the_answer_of_a_piece_it_began() -> TestResult {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()?;
        let (begun, is_begun) = mpsc::channel();
        let (answers, answer) = mpsc::channel();
        runtime.spawn(async move {
            let work = || {
                let is_waited_for = begun.send(()).is_ok();
                std::thread::sleep(Duration::from_millis(50));
                is_waited_for
            };
            answers.send(out_of_the_way(MUCH, work).await)
        });
        is_begun.recv()?;
        runtime.shutdown_timeout(Duration::from_secs(60));
        assert!(answer.try_recv()?);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_piece_is_done_in_the_span_of_its_task() -> TestResult {
        let name = || Span::current().metadata().map(Metadata::name);
        let task = async move {
            let request = info_span!("a request");
            out_of_the_way(MUCH, name).instrument(request).await
        };
        let named = tokio::spawn(task.with_subscriber(tracing_subscriber::registry()));
        assert_eq!(named.await?, Some("a request"));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_piece_that_panics_gives_its_turn_back() -> TestResult {
        let turns = Arc::new(Semaphore::new(1));
        for _ in 0..2 {
            let turns = Arc::clone(&turns);
            let work = || -> u8 { std::panic::resume_unwind(Box::new("no such letter")) };
            let piece = tokio::spawn(async move { in_a_turn(&turns, MUCH, work).await });
            assert!(piece.await.is_err_and(|error| error.is_panic()));
        }
        assert_eq!(in_a_turn(&turns, MUCH, || 1).await, 1);
        Ok(())
    }

    #[test]
    fn pieces_of_work_share_their_time() {
        let time = SharedTime::of(3 * TURN);
        assert!(!time.work(|mut time| time.is_over()));
        time.work(|mut now| {
            while !now.is_over() {
                std::hint::spin_loop();
            }
            assert!(time.is_long(&now));
        });
        assert!(time.work(|now| time.is_long(&now)));
        // The next piece has none left, and what is added makes up for what was taken too much.
        assert!(time.work(|mut time| time.is_over()));
        let is_over_with = |more| {
            time.work(|mut now| {
                time.add(more, &mut now);
                now.is_over()
            })
        };
        assert!(is_over_with(Duration::from_nanos(1)));
        assert!(!is_over_with(Duration::from_secs(60)));
        assert!(time.left() > Duration::from_secs(1));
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
