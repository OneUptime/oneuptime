//! What a `Map` or a `Set` holds: entries found by a hash of their key, in the
//! order they were added, which can be gone through while they change.

use super::*;
use std::hash::{BuildHasher, RandomState};

/// The entries of a `Map` (`V` is `JsValue`) or a `Set` (`V` is `()`).
#[derive(Debug)]
pub struct EntryTable<V> {
    /// In the order they were added, deleted ones among them until
    /// [`Self::make_room`] takes them out.
    entries: Vec<Entry<V>>,
    /// Open addressing over a power of two of places. Each names an entry by
    /// its place in `entries` plus one; 0 is a free place.
    places: Vec<u32>,
    /// Entries that are not deleted.
    live: usize,
    /// The number the next entry gets.
    next_number: u64,
    hasher: RandomState,
}

#[derive(Debug)]
struct Entry<V> {
    /// How many entries were added before this one. A [`Cursor`] goes by it,
    /// as an entry's place changes when deleted ones are taken out.
    number: u64,
    /// Its key and value, `None` once it was deleted.
    content: Option<(JsValue, V)>,
}

/// How far an iterator has come in an [`EntryTable`].
#[derive(Debug, Default, Clone, Copy)]
pub struct Cursor {
    /// The number of the next entry, if that one is still there.
    number: u64,
    /// Where that entry was when the last one was given.
    place: usize,
}

impl<V> Default for EntryTable<V> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            places: Vec::new(),
            live: 0,
            next_number: 0,
            hasher: RandomState::new(),
        }
    }
}

impl<V> EntryTable<V> {
    const FIRST_CAPACITY: usize = 4;
    /// Places for each entry there is room for: with half of them free, a key
    /// is found after one or two looks.
    const PLACES_PER_ENTRY: usize = 2;

    /// Number of entries, a map's or a set's `size`.
    pub fn size(&self) -> usize {
        self.live
    }

    /// The value of `key`.
    pub fn get(&self, key: &JsValue) -> Option<&V> {
        let place = self.find(key)?;
        let (_, value) = self.entries.get(place)?.content.as_ref()?;
        Some(value)
    }

    /// Whether there is an entry for `key`.
    pub fn contains_key(&self, key: &JsValue) -> bool {
        self.find(key).is_some()
    }

    /// Sets the value of `key`, and gives the one it had. A key that is new
    /// comes last.
    pub fn insert(&mut self, key: JsValue, value: V) -> Option<V> {
        if let Some(place) = self.find(&key) {
            let (_, current) = self.entries.get_mut(place)?.content.as_mut()?;
            return Some(std::mem::replace(current, value));
        }
        if self.entries.len() == self.entries.capacity() {
            self.make_room();
        }
        let key = match key {
            // `-0`, which equals `0`, is kept as `0`.
            JsValue::Number(number) => JsValue::Number(number + 0.0),
            key => key,
        };
        let hash = self.hash(&key);
        self.entries.push(Entry {
            number: self.next_number,
            content: Some((key, value)),
        });
        self.next_number += 1;
        self.live += 1;
        self.name_place(hash, self.entries.len());
        None
    }

    /// Deletes the entry of `key`, and gives it.
    pub fn remove(&mut self, key: &JsValue) -> Option<(JsValue, V)> {
        let place = self.find(key)?;
        let removed = self.entries.get_mut(place)?.content.take();
        self.live = self.live.saturating_sub(1);
        removed
    }

    /// Deletes every entry, and gives them. An iterator goes on with what is
    /// added from now on.
    pub fn clear(&mut self) -> Vec<(JsValue, V)> {
        self.places = Vec::new();
        self.live = 0;
        std::mem::take(&mut self.entries)
            .into_iter()
            .filter_map(|entry| entry.content)
            .collect()
    }

    /// The entries as they are now.
    pub fn iter(&self) -> impl Iterator<Item = (&JsValue, &V)> {
        self.entries
            .iter()
            .filter_map(|entry| entry.content.as_ref())
            .map(|(key, value)| (key, value))
    }

    /// The next entry for `cursor`, `None` after the last one.
    pub fn next(&self, cursor: &mut Cursor) -> Option<(&JsValue, &V)> {
        let number_at = |place: usize| self.entries.get(place).map(|entry| entry.number);
        let is_where_it_was = number_at(cursor.place).is_none_or(|next| next >= cursor.number)
            && cursor
                .place
                .checked_sub(1)
                .is_none_or(|last| number_at(last).is_some_and(|last| last < cursor.number));
        if !is_where_it_was {
            cursor.place = self
                .entries
                .partition_point(|entry| entry.number < cursor.number);
        }
        while let Some(entry) = self.entries.get(cursor.place) {
            cursor.place += 1;
            cursor.number = entry.number + 1;
            if let Some((key, value)) = &entry.content {
                return Some((key, value));
            }
        }
        None
    }

    /// Bytes that adding an entry may need.
    pub fn growth(&self) -> usize {
        if self.entries.len() < self.entries.capacity() {
            return 0;
        }
        let capacity = self.next_capacity();
        let entries = capacity.saturating_mul(size_of::<Entry<V>>());
        let places = Self::places_for(capacity).saturating_mul(size_of::<u32>());
        heap::allocated(entries).saturating_add(heap::allocated(places))
    }

    /// Bytes the table holds, its keys and values not counted.
    pub fn bytes(&self) -> usize {
        let entries = self
            .entries
            .capacity()
            .saturating_mul(size_of::<Entry<V>>());
        let places = self.places.capacity().saturating_mul(size_of::<u32>());
        heap::allocated(entries).saturating_add(heap::allocated(places))
    }

    /// The capacity [`Self::make_room`] gives a full table: twice what is in
    /// use, so that taking out deleted entries pays for the next ones.
    fn next_capacity(&self) -> usize {
        self.live
            .saturating_add(1)
            .next_power_of_two()
            .saturating_mul(2)
            .max(Self::FIRST_CAPACITY)
    }

    fn places_for(capacity: usize) -> usize {
        capacity
            .saturating_mul(Self::PLACES_PER_ENTRY)
            .next_power_of_two()
    }

    /// Takes out the deleted entries, and makes room for as many as are left.
    fn make_room(&mut self) {
        let capacity = self.next_capacity();
        let mut entries = Vec::with_capacity(capacity);
        entries.extend(
            std::mem::take(&mut self.entries)
                .into_iter()
                .filter(|entry| entry.content.is_some()),
        );
        self.entries = entries;
        self.places = vec![0; Self::places_for(capacity)];
        for place in 0..self.entries.len() {
            let key = self.entries.get(place).and_then(|entry| {
                let (key, _) = entry.content.as_ref()?;
                Some(self.hash(key))
            });
            if let Some(hash) = key {
                self.name_place(hash, place + 1);
            }
        }
    }

    /// Puts an entry's place, plus one, in the first free place for `hash`.
    fn name_place(&mut self, hash: usize, place: usize) {
        let mask = self.places.len().wrapping_sub(1);
        // Memory ends a run long before four billion entries.
        let name = u32::try_from(place).unwrap_or_default();
        for step in 0..self.places.len() {
            if let Some(free @ 0) = self.places.get_mut(hash.wrapping_add(step) & mask) {
                *free = name;
                return;
            }
        }
    }

    /// Where the entry of `key` is in `entries`.
    fn find(&self, key: &JsValue) -> Option<usize> {
        if self.places.is_empty() {
            return None;
        }
        let hash = self.hash(key);
        let mask = self.places.len() - 1;
        for step in 0..self.places.len() {
            let name = *self.places.get(hash.wrapping_add(step) & mask)?;
            let place = usize::try_from(name).ok()?.checked_sub(1)?;
            let content = self.entries.get(place)?.content.as_ref();
            if content.is_some_and(|(other, _)| other.same_value_zero(key)) {
                return Some(place);
            }
        }
        None
    }

    /// The same for all values that [`JsValue::same_value_zero`] takes for one.
    fn hash(&self, key: &JsValue) -> usize {
        let hash = match key {
            JsValue::Undefined | JsValue::Null => 0,
            JsValue::Bool(flag) => u64::from(*flag) + 1,
            JsValue::Number(n) if n.is_nan() => self.hasher.hash_one(f64::NAN.to_bits()),
            // `-0` is `0`.
            JsValue::Number(n) => self.hasher.hash_one((n + 0.0).to_bits()),
            JsValue::BigInt(n) => self.hasher.hash_one(***n),
            JsValue::Symbol(symbol) => self.hasher.hash_one(symbol.id),
            JsValue::String(text) => self.hasher.hash_one(text.as_str()),
            JsValue::Bytes(bytes) => self.hasher.hash_one(bytes.as_slice()),
            object => self.hasher.hash_one(object.object_identity_addr()),
        };
        // The low bits choose a place, and those are as random as any other.
        hash as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: usize) -> JsValue {
        JsValue::string(format!("key {value}"))
    }

    fn numbers(table: &EntryTable<usize>) -> Vec<usize> {
        table.iter().map(|(_, value)| *value).collect()
    }

    #[test]
    fn entries_are_found_and_stay_in_the_order_they_were_added() {
        let mut table = EntryTable::default();
        for i in 0..1000 {
            assert_eq!(table.insert(text(i), i), None);
        }
        assert_eq!(table.size(), 1000);
        assert_eq!(table.insert(text(500), 5), Some(500));
        assert_eq!(table.get(&text(500)), Some(&5));
        assert_eq!(table.get(&text(1000)), None);
        for i in (0..1000).step_by(2) {
            assert!(table.remove(&text(i)).is_some());
            assert!(table.remove(&text(i)).is_none());
        }
        assert_eq!(numbers(&table), (1..1000).step_by(2).collect::<Vec<_>>());
        assert!(!table.contains_key(&text(500)));
        table.insert(text(500), 7);
        assert_eq!(numbers(&table).last(), Some(&7));
        assert_eq!(table.size(), 501);
    }

    #[test]
    fn keys_are_the_same_as_same_value_zero_says() {
        let mut table = EntryTable::default();
        let object = JsValue::empty_object();
        let keys = [
            JsValue::Undefined,
            JsValue::Null,
            JsValue::Bool(false),
            JsValue::Bool(true),
            JsValue::Number(0.0),
            JsValue::Number(f64::NAN),
            JsValue::string("0"),
            JsValue::bigint(0),
            JsValue::Symbol(JsSymbol::new(None)),
            JsValue::Symbol(JsSymbol::new(None)),
            object.clone(),
            JsValue::empty_object(),
            JsValue::array(Vec::new()),
        ];
        for (index, key) in keys.iter().enumerate() {
            assert_eq!(table.insert(key.clone(), index), None, "{key:?}");
        }
        for (index, key) in keys.iter().enumerate() {
            assert_eq!(table.get(key), Some(&index), "{key:?}");
        }
        assert_eq!(table.get(&JsValue::Number(-0.0)), Some(&4));
        assert_eq!(table.get(&JsValue::Number(-f64::NAN)), Some(&5));
        assert_eq!(table.get(&object), Some(&10));
        assert_eq!(table.get(&JsValue::empty_object()), None);
    }

    #[test]
    fn a_key_of_minus_zero_is_kept_as_zero() {
        let mut table = EntryTable::default();
        table.insert(JsValue::Number(-0.0), ());
        let kept = table.iter().next().map(|(key, _)| key.to_number());
        assert_eq!(kept.map(f64::is_sign_positive), Some(true));
    }

    #[test]
    fn a_cursor_sees_what_is_added_and_not_what_is_deleted_behind_its_back() {
        let mut table = EntryTable::default();
        for i in 0..10 {
            table.insert(text(i), i);
        }
        let mut cursor = Cursor::default();
        assert_eq!(table.next(&mut cursor).map(|(_, value)| *value), Some(0));
        assert_eq!(table.next(&mut cursor).map(|(_, value)| *value), Some(1));
        for i in 0..5 {
            table.remove(&text(i));
        }
        // Many more, so that the deleted ones are taken out.
        for i in 10..100 {
            table.insert(text(i), i);
        }
        let rest: Vec<usize> =
            std::iter::from_fn(|| table.next(&mut cursor).map(|(_, value)| *value)).collect();
        assert_eq!(rest, (5..100).collect::<Vec<_>>());
        table.insert(text(0), 0);
        assert_eq!(table.next(&mut cursor).map(|(_, value)| *value), Some(0));
        assert!(table.next(&mut cursor).is_none());
    }

    #[test]
    fn a_cursor_goes_on_with_what_is_added_after_all_was_deleted() {
        let mut table = EntryTable::default();
        for i in 0..10 {
            table.insert(text(i), i);
        }
        let mut cursor = Cursor::default();
        for _ in 0..3 {
            assert!(table.next(&mut cursor).is_some());
        }
        assert_eq!(table.clear().len(), 10);
        assert_eq!(table.size(), 0);
        assert!(!table.contains_key(&text(4)));
        table.insert(text(4), 40);
        assert_eq!(table.next(&mut cursor).map(|(_, value)| *value), Some(40));
    }

    #[test]
    fn a_table_that_is_added_to_and_deleted_from_does_not_grow() {
        let mut table = EntryTable::default();
        for i in 0..10_000 {
            table.insert(text(i), i);
            if i >= 10 {
                table.remove(&text(i - 10));
            }
        }
        assert_eq!(table.size(), 10);
        assert!(table.bytes() < 8 * 1024, "{}", table.bytes());
    }

    #[test]
    fn the_bytes_a_table_asks_for_are_the_bytes_it_takes() {
        let mut table = EntryTable::default();
        for i in 0..5000 {
            let growth = table.growth();
            let before = table.bytes();
            table.insert(JsValue::Number(i as f64), ());
            if growth == 0 {
                assert_eq!(table.bytes(), before);
            } else {
                assert_eq!(table.bytes(), growth);
            }
        }
    }
}
