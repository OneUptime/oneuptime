//! The memory that the scripts of a process share.
//!
//! A script's limit is its own, and a process runs up to some hundred scripts at the same time.
//! Each has a little memory at once, which is all that most ever need. What a script holds beyond
//! that it takes from what all of them share. When nothing is left there it waits until others
//! end, so that all together never hold more than the server has for them.

use crate::error::SandboxError;
use parking_lot::{Condvar, Mutex};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MIB: usize = 1024 * 1024;
/// What each script holds at once (`2 MiB`).
const OWN_BYTES: usize = 2 * MIB;
/// What the scripts of a process share beyond that (`512 MiB`).
const SHARED_BYTES: usize = 512 * MIB;
/// What a script takes of it at a time (`4 MiB`).
const STEP_BYTES: usize = 4 * MIB;
/// How long a script waits for memory at most. Those that have it end by their own timeouts.
const LONGEST_WAIT: Duration = Duration::from_secs(5 * 60);

static OF_THIS_PROCESS: SharedMemory = SharedMemory::new(SHARED_BYTES);

/// Memory given out to scripts step by step, and free again when they end.
#[derive(Debug)]
struct SharedMemory(Mutex<State>);

#[derive(Debug)]
struct State {
    free: usize,
    /// Whether a script holds more than what is shared. One at a time may, up to its own limit,
    /// so that there is always one that goes on to its end and gives back what it has.
    has_one_beyond: bool,
    /// What the scripts of each project have taken.
    taken: BTreeMap<String, usize>,
    waiting: Vec<Waiting>,
    /// How many scripts have asked for memory until now.
    asked: u64,
}

/// A script that waits: its number tells how early it first asked for memory.
#[derive(Debug)]
struct Waiting {
    number: u64,
    project: String,
    wake: Arc<Condvar>,
}

impl State {
    /// The script that gets memory next. The project whose scripts have taken least goes first,
    /// so that no project's keep those of all others waiting, and of its scripts the oldest, so
    /// that it is the first to end.
    fn next(&self) -> Option<&Waiting> {
        self.waiting.iter().min_by_key(|waiting| {
            let taken = self.taken.get(&waiting.project).copied();
            (taken.unwrap_or_default(), waiting.number)
        })
    }

    /// Has it see whether there is enough for it now.
    fn wake_next(&self) {
        if let Some(next) = self.next() {
            next.wake.notify_one();
        }
    }
}

impl SharedMemory {
    const fn new(free: usize) -> Self {
        Self(Mutex::new(State {
            free,
            has_one_beyond: false,
            taken: BTreeMap::new(),
            waiting: Vec::new(),
            asked: 0,
        }))
    }
}

/// What one script has of the shared memory. It is free again when this is dropped.
#[derive(Debug)]
pub(crate) struct Share {
    of: &'static SharedMemory,
    project: String,
    taken: Mutex<Taken>,
    /// How much the script may hold with what it has.
    covers: AtomicUsize,
    waits: Mutex<Waits>,
    has_waited: AtomicBool,
    longest_wait: Duration,
    wake: Arc<Condvar>,
    is_refused: AtomicBool,
    is_given_up: AtomicBool,
}

#[derive(Debug, Default)]
struct Taken {
    /// The script's number, once it has asked for memory.
    number: Option<u64>,
    bytes: usize,
    is_beyond: bool,
}

#[derive(Debug, Default)]
struct Waits {
    over: Duration,
    since: Option<Instant>,
}

impl Default for Share {
    fn default() -> Self {
        Self::new(String::new(), None)
    }
}

impl Share {
    /// The share of a script of `project`, which waits for memory no longer than what it is for
    /// has time left.
    pub(crate) fn new(project: String, time_left: Option<Duration>) -> Self {
        let longest_wait = time_left.map_or(LONGEST_WAIT, |left| left.min(LONGEST_WAIT));
        Self::of(&OF_THIS_PROCESS, project, longest_wait)
    }

    fn of(of: &'static SharedMemory, project: String, longest_wait: Duration) -> Self {
        Self {
            of,
            project,
            taken: Mutex::default(),
            covers: AtomicUsize::new(OWN_BYTES),
            waits: Mutex::default(),
            has_waited: AtomicBool::new(false),
            longest_wait,
            wake: Arc::default(),
            is_refused: AtomicBool::new(false),
            is_given_up: AtomicBool::new(false),
        }
    }

    /// Sees to it that the script has what it needs to hold `bytes`. Waits on this thread, which
    /// is the script's own, while there is none.
    pub(crate) fn hold(&self, bytes: usize) -> Result<(), SandboxError> {
        let is_refused = self.is_refused.load(Ordering::Relaxed);
        if !is_refused && (bytes <= self.covers.load(Ordering::Relaxed) || self.take_for(bytes)) {
            return Ok(());
        }
        self.is_refused.store(true, Ordering::Relaxed);
        Err(SandboxError::NoMemoryLeft {
            waited_seconds: self.waited().as_secs(),
        })
    }

    /// Takes what is missing to hold `bytes`. `false` when the script got none.
    fn take_for(&self, bytes: usize) -> bool {
        let mut taken = self.taken.lock();
        let missing = bytes.saturating_sub(OWN_BYTES.saturating_add(taken.bytes));
        let step = missing.div_ceil(STEP_BYTES).saturating_mul(STEP_BYTES);
        let mut state = self.of.0.lock();
        let number = *taken.number.get_or_insert_with(|| {
            state.asked += 1;
            state.asked
        });
        state.waiting.push(Waiting {
            number,
            project: self.project.clone(),
            wake: Arc::clone(&self.wake),
        });
        let asked_at = Instant::now();
        let is_given = loop {
            if state.next().is_some_and(|next| next.number == number) {
                if state.free >= step {
                    state.free -= step;
                    *state.taken.entry(self.project.clone()).or_default() += step;
                    taken.bytes += step;
                    self.covers
                        .store(OWN_BYTES + taken.bytes, Ordering::Relaxed);
                    break true;
                }
                if !state.has_one_beyond {
                    state.has_one_beyond = true;
                    taken.is_beyond = true;
                    self.covers.store(usize::MAX, Ordering::Relaxed);
                    break true;
                }
            }
            if self.is_given_up.load(Ordering::Relaxed) || asked_at.elapsed() >= self.longest_wait {
                break false;
            }
            self.begin_wait(asked_at);
            let until = asked_at + self.longest_wait;
            self.wake.wait_until(&mut state, until);
        };
        state.waiting.retain(|waiting| waiting.number != number);
        state.wake_next();
        drop(state);
        self.end_wait();
        is_given
    }

    fn begin_wait(&self, asked_at: Instant) {
        self.waits.lock().since = Some(asked_at);
        self.has_waited.store(true, Ordering::Relaxed);
    }

    fn end_wait(&self) {
        let mut waits = self.waits.lock();
        if let Some(since) = waits.since.take() {
            waits.over += since.elapsed();
        }
    }

    /// How long the script waited until now. Its clocks leave that out.
    pub(crate) fn waited(&self) -> Duration {
        if !self.has_waited.load(Ordering::Relaxed) {
            return Duration::ZERO;
        }
        let waits = self.waits.lock();
        waits.over + waits.since.map_or(Duration::ZERO, |since| since.elapsed())
    }

    /// How long it may wait at a time.
    pub(crate) fn longest_wait(&self) -> Duration {
        self.longest_wait
    }

    /// Nobody waits for the script any more: it gets no memory it would have to wait for, and so
    /// does not go on long after what it was for is over.
    pub(crate) fn give_up(&self) {
        self.is_given_up.store(true, Ordering::Relaxed);
        // With the lock had once, the script is either before its look at the flag, or waits.
        drop(self.of.0.lock());
        self.wake.notify_one();
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        let taken = self.taken.get_mut();
        if taken.bytes == 0 && !taken.is_beyond {
            return;
        }
        let mut state = self.of.0.lock();
        state.free += taken.bytes;
        if taken.is_beyond {
            state.has_one_beyond = false;
        }
        if let Some(of_project) = state.taken.get_mut(&self.project) {
            *of_project = of_project.saturating_sub(taken.bytes);
            if *of_project == 0 {
                state.taken.remove(&self.project);
            }
        }
        state.wake_next();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// So much to share, by scripts of the test alone.
    fn memory(mib: usize) -> &'static SharedMemory {
        Box::leak(Box::new(SharedMemory::new(mib * MIB)))
    }

    fn share(of: &'static SharedMemory, project: &str) -> Arc<Share> {
        Arc::new(Share::of(of, project.to_string(), LONGEST_WAIT))
    }

    /// Waits until so many scripts wait for memory.
    fn until_waiting(of: &SharedMemory, scripts: usize) {
        while of.0.lock().waiting.len() < scripts {
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_script_takes_what_it_holds_beyond_its_own_and_gives_it_back() -> TestResult {
        let all = memory(16);
        let free = || all.0.lock().free / MIB;
        let script = share(all, "one");
        script.hold(2 * MIB)?;
        assert_eq!(free(), 16);
        script.hold(2 * MIB + 1)?;
        assert_eq!(free(), 12);
        script.hold(6 * MIB)?;
        assert_eq!(free(), 12);
        script.hold(14 * MIB)?;
        assert_eq!(free(), 4);
        assert_eq!(script.waited(), Duration::ZERO);
        // One may go beyond what there is, and has nothing more to wait for then.
        script.hold(100 * MIB)?;
        script.hold(128 * MIB)?;
        assert_eq!(free(), 4);
        drop(script);
        let state = all.0.lock();
        assert_eq!(state.free, 16 * MIB);
        assert!(!state.has_one_beyond && state.taken.is_empty() && state.waiting.is_empty());
        Ok(())
    }

    #[test]
    fn the_project_that_has_least_goes_first_and_of_its_scripts_the_oldest() -> TestResult {
        let all = memory(8);
        let (holds_all, is_beyond) = (share(all, "one"), share(all, "one"));
        holds_all.hold(10 * MIB)?;
        is_beyond.hold(10 * MIB)?;
        // In the order they ask: two of the project that has all there is, then one of another.
        let (went_on, order) = mpsc::channel();
        let scripts: Vec<_> = [("first", "one"), ("second", "one"), ("another", "two")]
            .into_iter()
            .enumerate()
            .map(|(before, (name, project))| {
                let (script, went_on) = (share(all, project), went_on.clone());
                let waits = thread::spawn(move || {
                    let held = script.hold(10 * MIB);
                    let waited = script.waited();
                    let _ = went_on.send((name, held, waited));
                });
                until_waiting(all, before + 1);
                waits
            })
            .collect();
        // Only one goes beyond at a time, and each gives its place to the next as it ends.
        drop(is_beyond);
        for expected in ["another", "first", "second"] {
            let (name, held, waited) = order.recv_timeout(Duration::from_secs(20))?;
            assert_eq!(name, expected);
            held?;
            assert!(waited > Duration::ZERO, "{name}");
        }
        for script in scripts {
            script.join().map_err(|_| "a script's thread panicked")?;
        }
        Ok(())
    }

    #[test]
    fn a_script_nobody_waits_for_waits_for_no_memory() -> TestResult {
        let all = memory(0);
        let is_beyond = share(all, "one");
        is_beyond.hold(3 * MIB)?;
        let script = share(all, "two");
        let waits = {
            let script = Arc::clone(&script);
            thread::spawn(move || script.hold(3 * MIB))
        };
        until_waiting(all, 1);
        script.give_up();
        let held = waits.join().map_err(|_| "the script's thread panicked")?;
        assert!(matches!(held, Err(SandboxError::NoMemoryLeft { .. })));
        // What it was refused it does not get later either.
        drop(is_beyond);
        assert!(script.hold(3 * MIB).is_err());
        assert!(all.0.lock().waiting.is_empty());
        Ok(())
    }

    #[test]
    fn a_script_waits_no_longer_than_what_it_is_for_has_time() -> TestResult {
        let all = memory(0);
        let is_beyond = share(all, "one");
        is_beyond.hold(3 * MIB)?;
        let longest_wait = Duration::from_millis(50);
        let script = Share::of(all, "two".to_string(), longest_wait);
        let refused = script.hold(3 * MIB);
        assert!(matches!(refused, Err(SandboxError::NoMemoryLeft { .. })));
        assert!(script.waited() >= longest_wait);
        assert_eq!(
            SandboxError::NoMemoryLeft { waited_seconds: 300 }.to_string(),
            "The script waited 300 seconds for memory that other scripts hold, and got none. Run it again later. A script that holds no more than 2 MB does not wait."
        );
        let of_a_workflow = Share::new(String::new(), Some(Duration::from_secs(20)));
        assert_eq!(of_a_workflow.longest_wait, Duration::from_secs(20));
        assert_eq!(Share::default().longest_wait, LONGEST_WAIT);
        Ok(())
    }
}
