//! How much of one kind of work a process does at a time, and how much of it for one key: a
//! probe, a project (Node's `KeyedConcurrencyLimiter.ts`).
//!
//! Work that finds no slot free waits in a queue, holding nothing else: no database connection. A
//! slot given back goes to the waiting key that holds the fewest now, the first to arrive of
//! those. So keys that compete for the slots end up with equal shares, and a key at its limit
//! holds up none behind it. The queue is bounded, for the process and for each key: who finds it
//! full, or waited too long, is refused, and who goes away while waiting leaves it and never
//! starts.
//!
//! Per process: the bound for a fleet is this times its replicas.

use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;

/// How much runs at once, and how much waits (Node's `KeyedConcurrencyLimits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyedLimits {
    /// Slots held at once in this process.
    pub max_running: usize,
    /// Of those, at most this many for one key.
    pub max_running_per_key: usize,
    /// How many wait for a slot in this process; one more is refused.
    pub max_waiting: usize,
    /// Of those, at most this many for one key, so it cannot fill the queue.
    pub max_waiting_per_key: usize,
    /// The longest a wait for a slot lasts before it is refused.
    pub max_wait: Duration,
}

/// Why no slot was given (Node's `KeyedConcurrencyRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyedRefusal {
    /// The queue - the process's, or the key's - was full on arrival.
    QueueFull,
    /// The whole wait limit passed before a slot came free.
    WaitedTooLong,
}

impl KeyedRefusal {
    /// Whether the queue was full.
    pub const fn is_queue_full(self) -> bool {
        matches!(self, Self::QueueFull)
    }
}

impl fmt::Display for KeyedRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::QueueFull => "queue-full",
            Self::WaitedTooLong => "waited-too-long",
        })
    }
}

impl std::error::Error for KeyedRefusal {}

#[derive(Debug)]
struct Waiter {
    id: u64,
    key: Arc<str>,
    sender: oneshot::Sender<KeyedSlot>,
}

/// The slots and the queue. Between calls no waiter could start: every slot is taken, or its key
/// holds all it may.
#[derive(Debug, Default)]
struct State {
    running: usize,
    running_by_key: HashMap<Arc<str>, usize>,
    /// Arrival order.
    waiting: VecDeque<Waiter>,
    waiting_by_key: HashMap<Arc<str>, usize>,
    next_id: u64,
}

impl State {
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

/// The slots of one kind of work, shared fairly among the keys that ask for them.
#[derive(Debug)]
pub struct KeyedLimiter {
    limits: KeyedLimits,
    state: Mutex<State>,
}

impl KeyedLimiter {
    /// Every slot of `limits` free.
    pub fn new(limits: KeyedLimits) -> Arc<Self> {
        Arc::new(Self {
            limits,
            state: Mutex::new(State::default()),
        })
    }

    /// The limits it keeps to.
    pub fn limits(&self) -> KeyedLimits {
        self.limits
    }

    /// The slots held now.
    pub fn running(&self) -> usize {
        self.state.lock().running
    }

    /// The keys that hold as many slots as they may: none of them starts anything more for now.
    pub fn full_keys(&self) -> Vec<String> {
        let state = self.state.lock();
        let of_keys = state.running_by_key.iter();
        of_keys
            .filter(|(_, running)| **running >= self.limits.max_running_per_key)
            .map(|(key, _)| key.to_string())
            .collect()
    }

    /// How many wait for a slot now.
    pub fn waiting(&self) -> usize {
        self.state.lock().waiting.len()
    }

    /// A slot for `key` if one is free now, without waiting.
    pub fn try_acquire(self: &Arc<Self>, key: &str) -> Option<KeyedSlot> {
        let key: Arc<str> = Arc::from(key);
        let mut state = self.state.lock();
        if !self.can_start(&state, &key) {
            return None;
        }
        state.take(&key);
        Some(self.slot(key))
    }

    /// A slot for `key`: at once when one is free, else once one comes free, within the wait
    /// limit. Refused when the queue is full or the wait too long; dropped while it waits, it
    /// leaves the queue.
    pub async fn acquire(self: &Arc<Self>, key: &str) -> Result<KeyedSlot, KeyedRefusal> {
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
                return Err(KeyedRefusal::QueueFull);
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
        let mut place = PlaceInQueue {
            limiter: Arc::clone(self),
            id,
            receiver: Some(receiver),
        };
        place.wait(self.limits.max_wait).await
    }

    fn can_start(&self, state: &State, key: &str) -> bool {
        state.running < self.limits.max_running
            && state.running_of(key) < self.limits.max_running_per_key
    }

    fn slot(self: &Arc<Self>, key: Arc<str>) -> KeyedSlot {
        KeyedSlot {
            limiter: Some(Arc::clone(self)),
            key,
        }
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

    /// One slot at a time, to the waiter whose key holds the fewest now - the first to arrive of
    /// those - while a waiter may start (`startWaitersOfFewestRunningKeys`). The queue is
    /// bounded, so this stays a short walk.
    fn pick_waiters(&self, state: &mut State) -> Vec<Waiter> {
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
                unclaimed.limiter = None;
                self.release(&waiter.key);
            }
        }
    }
}

/// A place in the queue. Dropped - whoever waits went away - it leaves the queue, and a slot
/// handed to it meanwhile goes back.
struct PlaceInQueue {
    limiter: Arc<KeyedLimiter>,
    id: u64,
    receiver: Option<oneshot::Receiver<KeyedSlot>>,
}

impl PlaceInQueue {
    async fn wait(&mut self, max_wait: Duration) -> Result<KeyedSlot, KeyedRefusal> {
        let Some(receiver) = self.receiver.as_mut() else {
            return Err(KeyedRefusal::WaitedTooLong);
        };
        let waited = tokio::time::timeout(max_wait, receiver).await;
        match waited {
            Ok(Ok(slot)) => {
                self.receiver = None;
                Ok(slot)
            }
            Ok(Err(_)) => {
                self.receiver = None;
                Err(KeyedRefusal::WaitedTooLong)
            }
            Err(_) => {
                if self.limiter.leave(self.id) {
                    self.receiver = None;
                    return Err(KeyedRefusal::WaitedTooLong);
                }
                // Handed a slot as its wait ran out: it takes it.
                match self.receiver.take().map(|mut receiver| receiver.try_recv()) {
                    Some(Ok(slot)) => Ok(slot),
                    _ => Err(KeyedRefusal::WaitedTooLong),
                }
            }
        }
    }
}

impl Drop for PlaceInQueue {
    fn drop(&mut self) {
        if let Some(receiver) = self.receiver.take() {
            self.limiter.leave(self.id);
            // Outside the limiter's lock: a slot handed over meanwhile goes back as it drops.
            drop(receiver);
        }
    }
}

/// A slot of a [`KeyedLimiter`], given back when it is dropped.
#[derive(Debug)]
pub struct KeyedSlot {
    limiter: Option<Arc<KeyedLimiter>>,
    key: Arc<str>,
}

impl Drop for KeyedSlot {
    fn drop(&mut self) {
        if let Some(limiter) = self.limiter.take() {
            limiter.release(&self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::task::JoinHandle;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn limiter(running: usize, running_per_key: usize, waiting: usize) -> Arc<KeyedLimiter> {
        KeyedLimiter::new(KeyedLimits {
            max_running: running,
            max_running_per_key: running_per_key,
            max_waiting: waiting,
            max_waiting_per_key: waiting,
            max_wait: Duration::from_secs(5),
        })
    }

    /// Asks for a slot for `key` in a task of its own, which has asked once this returns.
    async fn ask(
        limiter: &Arc<KeyedLimiter>,
        key: &'static str,
    ) -> JoinHandle<Result<KeyedSlot, KeyedRefusal>> {
        let limiter = Arc::clone(limiter);
        let asked = tokio::spawn(async move { limiter.acquire(key).await });
        settle().await;
        asked
    }

    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn a_key_at_its_limit_holds_up_none_behind_it() -> TestResult {
        let limiter = limiter(3, 1, 10);
        let first = limiter.acquire("project-a").await?;
        // Another slot is free, and yet the project waits: it holds all it may.
        assert!(limiter.try_acquire("project-a").is_none());
        let second = ask(&limiter, "project-a").await;
        assert_eq!((limiter.running(), limiter.waiting()), (1, 1));
        let other = tokio::time::timeout(Duration::from_secs(5), limiter.acquire("project-b"));
        let other = other.await??;
        assert_eq!((limiter.running(), limiter.waiting()), (2, 1));

        // The other's slot is of no use to it; its own is.
        drop(other);
        settle().await;
        assert_eq!((limiter.running(), limiter.waiting()), (1, 1));
        drop(first);
        drop(second.await??);
        assert_eq!((limiter.running(), limiter.waiting()), (0, 0));
        Ok(())
    }

    #[test]
    fn a_key_is_full_while_it_holds_all_it_may() {
        let limiter = limiter(5, 2, 0);
        let first = limiter.try_acquire("project-a");
        let _second = limiter.try_acquire("project-a");
        let _other = limiter.try_acquire("project-b");
        assert_eq!(limiter.full_keys(), ["project-a"]);
        drop(first);
        assert_eq!(limiter.full_keys(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn who_goes_away_leaves_the_queue_and_makes_room_in_it() -> TestResult {
        let limiter = limiter(1, 1, 1);
        let running = limiter.acquire("project-a").await?;
        let gone = ask(&limiter, "project-b").await;
        let refused = limiter.acquire("project-c").await;
        assert_eq!(refused.err(), Some(KeyedRefusal::QueueFull));

        gone.abort();
        assert!(gone.await.is_err());
        assert_eq!(limiter.waiting(), 0);
        let next = ask(&limiter, "project-c").await;
        drop(running);
        drop(next.await??);
        assert_eq!((limiter.running(), limiter.waiting()), (0, 0));
        Ok(())
    }
}
