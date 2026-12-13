//! A lock per record - a record's state timeline, an incident's postmortem, a grouping key -
//! kept only while somebody holds it or waits for it, so the locks of the records a server
//! has touched do not pile up for as long as it runs.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;
use std::sync::Arc;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// A key's lock, and how many hold it or wait for it.
struct KeyLock {
    lock: Arc<AsyncMutex<()>>,
    users: usize,
}

/// One lock per key: made when first asked for, dropped once nobody holds or waits for it.
pub struct RecordLocks<K> {
    locks: Mutex<HashMap<K, KeyLock>>,
}

impl<K> fmt::Debug for RecordLocks<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecordLocks")
            .field("keys", &self.locks.lock().len())
            .finish()
    }
}

impl<K> Default for RecordLocks<K> {
    fn default() -> Self {
        Self {
            locks: Mutex::new(HashMap::new()),
        }
    }
}

impl<K: Eq + Hash + Clone> RecordLocks<K> {
    /// No lock yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Waits for `key`'s lock, and holds it until the guard is dropped.
    pub async fn lock(&self, key: K) -> RecordLockGuard<'_, K> {
        let lock = {
            let mut locks = self.locks.lock();
            let entry = locks.entry(key.clone()).or_insert_with(|| KeyLock {
                lock: Arc::new(AsyncMutex::new(())),
                users: 0,
            });
            entry.users += 1;
            Arc::clone(&entry.lock)
        };
        // Made before the wait: a wait given up on lets go of the key all the same.
        let mut held = RecordLockGuard {
            locks: self,
            key,
            guard: None,
        };
        held.guard = Some(lock.lock_owned().await);
        held
    }

    /// Whether somebody holds `key`'s lock, or waits for it, now.
    pub fn is_held(&self, key: &K) -> bool {
        self.locks.lock().contains_key(key)
    }

    /// How many keys have a lock now: held, or waited for.
    pub fn len(&self) -> usize {
        self.locks.lock().len()
    }

    /// Whether no key has a lock now.
    pub fn is_empty(&self) -> bool {
        self.locks.lock().is_empty()
    }
}

/// A key's lock, held (or waited for, until [`RecordLocks::lock`] returns it). Dropping it lets
/// go of the lock, and drops the key's lock once nobody else holds or waits for it.
pub struct RecordLockGuard<'a, K: Eq + Hash + Clone> {
    locks: &'a RecordLocks<K>,
    key: K,
    guard: Option<OwnedMutexGuard<()>>,
}

impl<K: Eq + Hash + Clone> fmt::Debug for RecordLockGuard<'_, K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecordLockGuard")
            .field("is_held", &self.guard.is_some())
            .finish()
    }
}

impl<K: Eq + Hash + Clone> Drop for RecordLockGuard<'_, K> {
    fn drop(&mut self) {
        self.guard = None;
        let mut locks = self.locks.locks.lock();
        // Each holder and waiter was counted under the map's lock as it came: with none left,
        // whoever comes next finds the key gone, and makes its lock afresh.
        let users = locks.get_mut(&self.key).map_or(0, |entry| {
            entry.users -= 1;
            entry.users
        });
        if users == 0 {
            locks.remove(&self.key);
        }
    }
}
