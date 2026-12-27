//! A map that answers its oldest key - the first in insertion order - for a bounded cache that
//! evicts its oldest entry when it is full: Node's `OldestKeyMap`, with a JavaScript `Map`'s
//! order. Writing over a key keeps its place; deleting it and writing it again puts it last.

use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;

/// An insertion-ordered map (Node's `OldestKeyMap<K, V>`).
#[derive(Debug, Clone)]
pub struct OldestKeyMap<K, V> {
    entries: HashMap<K, (u64, V)>,
    order: BTreeMap<u64, K>,
    next: u64,
}

impl<K, V> Default for OldestKeyMap<K, V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            order: BTreeMap::new(),
            next: 0,
        }
    }
}

impl<K: Eq + Hash + Clone, V> OldestKeyMap<K, V> {
    /// How many keys it holds.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether it holds `key`.
    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.entries.contains_key(key)
    }

    /// The value under `key`.
    pub fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.entries.get(key).map(|(_, value)| value)
    }

    /// The value under `key`, to change in place.
    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.entries.get_mut(key).map(|(_, value)| value)
    }

    /// Writes `value` under `key`: in the key's place when it is held, else last.
    pub fn insert(&mut self, key: K, value: V) {
        if let Some((_, held)) = self.entries.get_mut(&key) {
            *held = value;
            return;
        }
        let at = self.next;
        self.next += 1;
        self.order.insert(at, key.clone());
        self.entries.insert(key, (at, value));
    }

    /// Takes `key` out, with its value.
    pub fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        let (at, value) = self.entries.remove(key)?;
        self.order.remove(&at);
        Some(value)
    }

    /// Takes the oldest key out, with its value.
    pub fn pop_oldest(&mut self) -> Option<(K, V)> {
        let (_, key) = self.order.pop_first()?;
        let (_, value) = self.entries.remove(&key)?;
        Some((key, value))
    }

    /// The keys, oldest first.
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.order.values()
    }

    /// The entries, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.order
            .values()
            .filter_map(|key| self.entries.get(key).map(|(_, value)| (key, value)))
    }

    /// The values, in no order.
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.values().map(|(_, value)| value)
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl<K: Eq + Hash + Clone, V> OldestKeyMap<K, V> {
        /// The oldest key, the first written of those held.
        fn oldest_key(&self) -> Option<&K> {
            self.order.values().next()
        }
    }

    #[test]
    fn the_oldest_key_is_the_first_written_and_a_rewrite_keeps_its_place() {
        let mut map = OldestKeyMap::default();
        map.insert("a", 1);
        map.insert("b", 2);
        map.insert("c", 3);
        map.insert("a", 10);
        assert_eq!(map.oldest_key(), Some(&"a"));
        assert_eq!(map.get("a"), Some(&10));
        assert_eq!(map.keys().copied().collect::<Vec<_>>(), ["a", "b", "c"]);

        // Deleted and written again, it is the newest.
        assert_eq!(map.remove("a"), Some(10));
        map.insert("a", 11);
        assert_eq!(map.keys().copied().collect::<Vec<_>>(), ["b", "c", "a"]);
        assert_eq!(map.pop_oldest(), Some(("b", 2)));
        assert_eq!(map.len(), 2);
        if let Some(value) = map.get_mut("c") {
            *value = 30;
        }
        assert_eq!(map.iter().collect::<Vec<_>>(), [(&"c", &30), (&"a", &11)]);
        map.clear();
        assert!(map.is_empty());
        assert_eq!(map.oldest_key(), None);
        assert_eq!(map.pop_oldest(), None);
    }
}
