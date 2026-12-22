//! Time, as the routes read it, and the answers they keep a while.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use ou_security::SystemClock;

/// Milliseconds since the Unix epoch (`Date.now()`), from a clock a test may
/// set (`ou_security::ManualClock`).
pub type Clock = Arc<dyn ou_security::Clock>;

/// The system's clock.
pub fn system_clock() -> Clock {
    Arc::new(SystemClock)
}

#[derive(Debug)]
struct Entry<T> {
    value: T,
    expires_at: u64,
    age: u64,
}

/// Values kept a while, by name, as `InMemoryTTLCache` keeps them: one is
/// read until its time is over (a millisecond past it), and a new name over
/// the limit pushes out the name written longest ago.
#[derive(Debug)]
pub struct TtlCache<T> {
    max_entries: usize,
    next_age: u64,
    by_name: HashMap<String, Entry<T>>,
    by_age: BTreeMap<u64, String>,
}

impl<T: Clone> TtlCache<T> {
    /// A cache of at most `max_entries` names.
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            next_age: 0,
            by_name: HashMap::new(),
            by_age: BTreeMap::new(),
        }
    }

    /// The value kept for `name` at `now`, if it is still kept.
    pub fn get(&mut self, name: &str, now: u64) -> Option<T> {
        let entry = self.by_name.get(name)?;
        if now <= entry.expires_at {
            return Some(entry.value.clone());
        }
        self.remove(name);
        None
    }

    /// Keeps `value` for `name` for `ttl_ms` from `now`: the names whose
    /// time is over go first, and then, at the limit, the one written longest
    /// ago.
    pub fn set(&mut self, name: &str, value: T, ttl_ms: u64, now: u64) {
        self.sweep(now);
        let full = !self.remove(name) && self.by_name.len() >= self.max_entries;
        if let Some((_, oldest)) = full.then(|| self.by_age.pop_first()).flatten() {
            self.by_name.remove(&oldest);
        }
        let age = self.next_age;
        self.next_age += 1;
        self.by_age.insert(age, name.to_string());
        self.by_name.insert(
            name.to_string(),
            Entry {
                value,
                expires_at: now.saturating_add(ttl_ms),
                age,
            },
        );
    }

    /// How many names are kept.
    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    /// Whether no name is kept.
    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    /// Forgets the names written first whose time is over. Every name is kept
    /// as long, so they are the ones written first.
    fn sweep(&mut self, now: u64) {
        let expired: Vec<String> = self
            .by_age
            .values()
            .take_while(|name| {
                self.by_name
                    .get(*name)
                    .is_some_and(|entry| now > entry.expires_at)
            })
            .cloned()
            .collect();
        for name in expired {
            self.remove(&name);
        }
    }

    fn remove(&mut self, name: &str) -> bool {
        match self.by_name.remove(name) {
            Some(entry) => {
                self.by_age.remove(&entry.age);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_value_until_a_millisecond_past_its_time() {
        let mut cache = TtlCache::new(2);
        cache.set("a", true, 60_000, 1_000);
        assert_eq!(cache.get("a", 61_000), Some(true));
        assert_eq!(cache.get("a", 61_001), None);
        assert!(cache.is_empty());
    }

    #[test]
    fn a_write_forgets_the_names_whose_time_is_over() {
        let mut cache = TtlCache::new(2);
        cache.set("a", 1, 10, 0);
        cache.set("b", 2, 100, 5);
        cache.set("c", 3, 10, 50);
        assert_eq!(cache.get("b", 50), Some(2));
        assert_eq!(cache.get("c", 50), Some(3));
    }

    #[test]
    fn a_new_name_over_the_limit_pushes_out_the_oldest() {
        let mut cache = TtlCache::new(2);
        cache.set("a", 1, 10, 0);
        cache.set("b", 2, 10, 0);
        // Written again: the newest.
        cache.set("a", 3, 10, 0);
        cache.set("c", 4, 10, 0);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get("b", 0), None);
        assert_eq!(cache.get("a", 0), Some(3));
        assert_eq!(cache.get("c", 0), Some(4));
        assert!(system_clock().now_ms() > 1_700_000_000_000);
    }
}
