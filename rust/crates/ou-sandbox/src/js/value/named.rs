//! Names of properties and variables, and what an object, a scope or an array holds under them.

use crate::js::heap::{self, allocated};
use std::fmt;
use std::hash::{DefaultHasher, Hasher as _};
use std::mem::{align_of, size_of};
use std::ops::Deref;
use std::sync::Arc;

/// So many names are looked through: that takes no longer than to find one by its hash.
const LOOKED_THROUGH: usize = 16;

/// Removed names stay until they are most of so many.
const MOVED_UP_FROM: usize = 32;

/// The name of a property or a variable. All that have the same short name share its text, which
/// counts for the script as long as one of them is there.
#[derive(Clone)]
pub struct Name(Arc<str>);

impl Name {
    /// The name `text`.
    pub fn new(text: &str) -> Self {
        if text.len() <= LastNames::LONGEST {
            if let Some(name) = heap::last_name(text) {
                return name;
            }
        }
        Self::made(text)
    }

    fn made(text: &str) -> Self {
        heap::charge(Self::bytes(text));
        Self(Arc::from(text))
    }

    /// Bytes that the block of memory of a name takes.
    fn bytes(text: &str) -> usize {
        let block = 2 * size_of::<usize>() + text.len();
        allocated(block.next_multiple_of(align_of::<usize>()))
    }
}

impl Drop for Name {
    fn drop(&mut self) {
        // A script's values are on one thread, so nobody else takes the last one meanwhile.
        if Arc::strong_count(&self.0) == 1 {
            heap::release(Self::bytes(&self.0));
        }
    }
}

impl Deref for Name {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

/// The short names a script used last, each in the place its text gives: the objects a script has
/// many of have the same names.
#[derive(Debug, Default)]
pub struct LastNames(Vec<Option<Name>>);

impl LastNames {
    /// Bytes of the longest names that are kept here.
    const LONGEST: usize = 64;
    const PLACES: usize = 1024;

    /// The name `text`, which is one that is in use if it was used of late.
    pub fn name(&mut self, text: &str) -> Name {
        if self.0.is_empty() {
            self.0.resize(Self::PLACES, None);
        }
        let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        let place = &mut self.0[(hash ^ (hash >> 32)) as usize % Self::PLACES];
        match place {
            Some(name) if **name == *text => name.clone(),
            _ => place.insert(Name::made(text)).clone(),
        }
    }
}

/// Names, and what is held under each, in the order they were added. Most objects and scopes of a
/// script have a few, and take little more than those.
#[derive(Debug, Clone)]
pub struct Named<V> {
    /// A removed one is `None` until the ones after it move up.
    entries: Vec<Option<(Name, V)>>,
    /// Open addressing over a power of two of places, once there is room for more entries than
    /// are looked through. Each names an entry by its place in `entries` plus one; 0 is a free
    /// place, as at least half of them are.
    places: Box<[u32]>,
    removed: usize,
}

impl<V> Default for Named<V> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            places: Box::default(),
            removed: 0,
        }
    }
}

impl<V> Named<V> {
    /// How many names there are.
    pub fn len(&self) -> usize {
        self.entries.len() - self.removed
    }

    /// Whether there is none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether something is held under `name`.
    pub fn contains(&self, name: &str) -> bool {
        self.place_of(name).is_some()
    }

    /// What is held under `name`.
    pub fn get(&self, name: &str) -> Option<&V> {
        let (_, value) = self.entries.get(self.place_of(name)?)?.as_ref()?;
        Some(value)
    }

    /// What is held under `name`, to change it.
    pub fn get_mut(&mut self, name: &str) -> Option<&mut V> {
        let place = self.place_of(name)?;
        let (_, value) = self.entries.get_mut(place)?.as_mut()?;
        Some(value)
    }

    /// Holds `value` under `name`, which comes last if it is new. Gives what was held there.
    pub fn insert(&mut self, name: &str, value: V) -> Option<V> {
        if let Some(held) = self.get_mut(name) {
            return Some(std::mem::replace(held, value));
        }
        self.add(Name::new(name), value);
        None
    }

    /// Holds `value` under `name`, under which nothing is held yet.
    pub fn add(&mut self, name: Name, value: V) {
        if self.entries.len() == self.entries.capacity() {
            self.make_room(self.len().max(1));
        }
        self.entries.push(Some((name, value)));
        self.take_place(self.entries.len() - 1);
    }

    /// Removes `name`, and gives what was held there.
    pub fn remove(&mut self, name: &str) -> Option<V> {
        let place = self.place_of(name)?;
        let (_, value) = self.entries.get_mut(place)?.take()?;
        self.removed += 1;
        if self.entries.len() > MOVED_UP_FROM && self.removed > self.len() {
            self.make_room(0);
        }
        Some(value)
    }

    /// Takes out what was added last. This is for names that are let go: any that are looked for
    /// after it are looked through.
    pub fn pop(&mut self) -> Option<V> {
        self.places = Box::default();
        while let Some(entry) = self.entries.pop() {
            match entry {
                Some((_, value)) => return Some(value),
                None => self.removed -= 1,
            }
        }
        None
    }

    /// The names and what is held under each.
    pub fn iter(&self) -> impl Iterator<Item = (&Name, &V)> {
        let entries = self.entries.iter().flatten();
        entries.map(|(name, value)| (name, value))
    }

    /// The names.
    pub fn names(&self) -> impl Iterator<Item = &Name> {
        self.iter().map(|(name, _)| name)
    }

    /// What is held under the names.
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, value)| value)
    }

    /// What was held under the names.
    pub fn into_values(self) -> impl Iterator<Item = V> {
        self.entries.into_iter().flatten().map(|(_, value)| value)
    }

    /// Bytes it takes, beside its own size, its names, and what its values take elsewhere.
    pub fn bytes(&self) -> usize {
        let entries = self.entries.capacity() * size_of::<Option<(Name, V)>>();
        allocated(entries).saturating_add(allocated(size_of_val(&*self.places)))
    }

    /// Makes room for `more` names, and no more than that.
    pub fn make_room(&mut self, more: usize) {
        if self.removed > 0 {
            self.entries.retain(Option::is_some);
            self.removed = 0;
        }
        self.entries.reserve_exact(more);
        self.name_places();
    }

    /// Gives back the room that no name takes.
    pub fn fit(&mut self) {
        if self.entries.len() < self.entries.capacity() {
            self.entries.shrink_to_fit();
            self.name_places();
        }
    }

    /// Where in `entries` the one of `name` is.
    fn place_of(&self, name: &str) -> Option<usize> {
        let is_at = |place: usize| {
            let entry = self.entries.get(place).and_then(Option::as_ref);
            entry.is_some_and(|(known, _)| **known == *name)
        };
        if self.places.is_empty() {
            return (0..self.entries.len()).find(|place| is_at(*place));
        }
        let mut at = self.first_look(name);
        loop {
            let place = (self.places[at] as usize).checked_sub(1)?;
            if is_at(place) {
                return Some(place);
            }
            at = self.next_look(at);
        }
    }

    /// Where among the places a name is looked for first.
    fn first_look(&self, name: &str) -> usize {
        let mut hasher = DefaultHasher::new();
        hasher.write(name.as_bytes());
        hasher.finish() as usize & (self.places.len() - 1)
    }

    fn next_look(&self, at: usize) -> usize {
        (at + 1) & (self.places.len() - 1)
    }

    /// Notes among the places where in `entries` the one at `place` is.
    fn take_place(&mut self, place: usize) {
        if self.places.is_empty() {
            return;
        }
        let Some(Some((name, _))) = self.entries.get(place) else {
            return;
        };
        let mut at = self.first_look(name);
        while self.places[at] != 0 {
            at = self.next_look(at);
        }
        self.places[at] = place as u32 + 1;
    }

    /// Notes again where every entry is, for the room there is.
    fn name_places(&mut self) {
        let capacity = self.entries.capacity();
        self.places = if capacity > LOOKED_THROUGH {
            vec![0; (2 * capacity).next_power_of_two()].into_boxed_slice()
        } else {
            Box::default()
        };
        for place in 0..self.entries.len() {
            self.take_place(place);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryTracker;
    use std::collections::BTreeMap;

    /// Beside a map that keeps its names in their own order, and a list of them in the order they
    /// were added.
    #[test]
    fn names_are_found_after_any_number_of_them_came_and_went() {
        let mut named = Named::default();
        let (mut known, mut added) = (BTreeMap::new(), Vec::new());
        let mut next = 1_usize;
        for step in 0..20_000 {
            next = next.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            // Few names at first, then hundreds, then few again.
            let most = [6, 700, 40][step * 3 / 20_000];
            let name = format!("name {}", (next >> 33) % most);
            if (next >> 20) % 5 < 3 {
                if named.insert(&name, step).is_none() {
                    added.push(name.clone());
                }
                known.insert(name, step);
            } else {
                assert_eq!(named.remove(&name), known.remove(&name));
                added.retain(|kept| *kept != name);
            }
            assert_eq!(named.len(), known.len());
            if step % 97 == 0 {
                named.fit();
                assert!(named.names().map(|name| &**name).eq(&added));
                let all = named.iter().map(|(name, value)| (name.to_string(), *value));
                assert_eq!(all.collect::<BTreeMap<_, _>>(), known);
                assert!(known.keys().all(|name| named.contains(name)));
                assert_eq!(named.get("name"), None);
            }
        }
        while let Some(value) = named.pop() {
            let name = added.pop().unwrap_or_default();
            assert_eq!(known.remove(&name), Some(value));
            assert_eq!(named.len(), known.len());
            assert!(known.keys().all(|name| named.contains(name)));
        }
        assert!(known.is_empty());
    }

    #[test]
    fn a_few_names_take_little_more_than_they_do() {
        let mut named = Named::default();
        assert_eq!(named.bytes(), 0);
        let entry = size_of::<Option<(Name, u64)>>();
        for (count, room) in [(1, 1), (2, 2), (3, 4), (5, 8), (9, 16), (16, 16)] {
            while named.len() < count {
                named.insert(&named.len().to_string(), 0_u64);
            }
            assert_eq!(named.bytes(), allocated(room * entry));
        }
        named.insert("one more", 0);
        assert!(!named.places.is_empty());
        for name in 0..12 {
            named.remove(&name.to_string());
        }
        named.make_room(0);
        named.fit();
        assert_eq!(named.bytes(), allocated(5 * entry));
    }

    #[test]
    fn a_name_counts_once_for_all_that_have_it() {
        let tracker = Arc::new(MemoryTracker::new(usize::MAX));
        let _scope = heap::track_on_this_thread(Arc::clone(&tracker));
        let long = "n".repeat(1_000);
        for (text, last) in [("a name", 1), (long.as_str(), 0)] {
            let before = tracker.current_bytes();
            let first = Name::new(text);
            let bytes = Name::bytes(text);
            assert_eq!(tracker.current_bytes() - before, bytes);
            let second = first.clone();
            assert_eq!(tracker.current_bytes() - before, bytes);
            // A short name is shared by those who only know its text, too.
            let third = Name::new(text);
            assert_eq!(tracker.current_bytes() - before, (2 - last) * bytes);
            drop((first, second, third));
            assert_eq!(tracker.current_bytes() - before, last * bytes);
        }
    }
}
