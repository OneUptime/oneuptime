//! What a process remembers for a while, as Node's `InMemoryTTLCache` keeps
//! it: each entry until its own time is up, and at most so many, the one
//! written longest ago forgotten first when a new one would be one too many.
//!
//! The time is a [`CacheClock`]'s, so a test can move it on instead of
//! waiting for a minute to pass.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What the caches tell the time by.
pub trait CacheClock: Send + Sync + fmt::Debug {
    /// The time now.
    fn now(&self) -> Instant;
}

/// The monotonic clock: the one every cache goes by outside tests.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl CacheClock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// A clock that moves only when told to: for tests of how long something is
/// remembered.
#[derive(Debug)]
pub struct ManualClock {
    start: Instant,
    elapsed_ms: AtomicU64,
}

impl ManualClock {
    /// A clock standing at the time it is made.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            start: Instant::now(),
            elapsed_ms: AtomicU64::new(0),
        })
    }

    /// Moves the clock on by `by`.
    pub fn advance(&self, by: Duration) {
        let ms = u64::try_from(by.as_millis()).unwrap_or(u64::MAX);
        self.elapsed_ms.fetch_add(ms, Ordering::SeqCst);
    }
}

impl CacheClock for ManualClock {
    fn now(&self) -> Instant {
        self.start + Duration::from_millis(self.elapsed_ms.load(Ordering::SeqCst))
    }
}

#[derive(Debug, Clone)]
struct Entry<V> {
    value: V,
    expires_at: Instant,
    written: u64,
}

/// Entries kept until their time is up, at most `max_entries` of them.
#[derive(Debug, Clone)]
pub struct TtlCache<V> {
    entries: HashMap<String, Entry<V>>,
    // The keys in the order they were last written, oldest first.
    written_order: BTreeMap<u64, String>,
    writes: u64,
    max_entries: usize,
}

impl<V: Clone> TtlCache<V> {
    /// An empty cache of at most `max_entries` entries (at least one).
    pub fn new(max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            written_order: BTreeMap::new(),
            writes: 0,
            max_entries: max_entries.max(1),
        }
    }

    /// The value kept under `key`, unless its time was up by `now`.
    pub fn get(&mut self, key: &str, now: Instant) -> Option<V> {
        self.get_mut(key, now).cloned()
    }

    /// The value kept under `key`, to change in place (its time is kept),
    /// unless its time was up by `now`.
    pub fn get_mut(&mut self, key: &str, now: Instant) -> Option<&mut V> {
        let expires_at = self.entries.get(key)?.expires_at;
        if now > expires_at {
            self.delete(key);
            return None;
        }
        self.entries.get_mut(key).map(|entry| &mut entry.value)
    }

    /// Keeps `value` under `key` until `ttl` from `now`, forgetting the entry
    /// written longest ago when the cache is full.
    pub fn set(&mut self, key: &str, value: V, ttl: Duration, now: Instant) {
        if let Some(old) = self.entries.remove(key) {
            self.written_order.remove(&old.written);
        } else if self.entries.len() >= self.max_entries {
            // The order holds every key the entries do, so a full cache has an oldest.
            let oldest = self.written_order.pop_first().unwrap_or_default().1;
            self.entries.remove(&oldest);
        }
        self.writes += 1;
        self.written_order.insert(self.writes, key.to_string());
        self.entries.insert(
            key.to_string(),
            Entry {
                value,
                expires_at: now + ttl,
                written: self.writes,
            },
        );
    }

    /// Forgets `key`.
    pub fn delete(&mut self, key: &str) {
        if let Some(old) = self.entries.remove(key) {
            self.written_order.remove(&old.written);
        }
    }

    /// Forgets every key that starts with `prefix`.
    pub fn delete_prefix(&mut self, prefix: &str) {
        let entries = &mut self.entries;
        self.written_order.retain(|_, key| {
            let is_kept = !key.starts_with(prefix);
            if !is_kept {
                entries.remove(key);
            }
            is_kept
        });
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.written_order.clear();
    }

    /// How many entries are kept, whether or not their time is up.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing is kept.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
