//! Lists and objects without repeats. The time it takes is in line with their length, however
//! long a list comes in from outside.

use std::collections::HashMap;
use std::hash::Hash;

/// The entries of an object with each key once: where it was written first, with what was written
/// last, as a JavaScript object keeps them.
pub fn each_key_once<K: Eq + Hash, V>(entries: Vec<(K, V)>) -> Vec<(K, V)> {
    let mut places = HashMap::with_capacity(entries.len());
    let places: Vec<usize> = entries
        .iter()
        .map(|(key, _)| {
            let next = places.len();
            *places.entry(key).or_insert(next)
        })
        .collect();
    let mut kept: Vec<(K, V)> = Vec::with_capacity(entries.len());
    for ((key, value), place) in entries.into_iter().zip(places) {
        match kept.get_mut(place) {
            Some(entry) => entry.1 = value,
            None => kept.push((key, value)),
        }
    }
    kept
}

/// Each of `values` once, in the order they were first met.
pub fn each_once<T: Eq + Hash>(values: impl IntoIterator<Item = T>) -> Vec<T> {
    let entries = values.into_iter().map(|value| (value, ())).collect();
    let kept = each_key_once(entries).into_iter();
    kept.map(|(value, ())| value).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_written_twice_keeps_its_first_place_and_its_last_value() {
        let once = each_key_once(vec![("b", 1), ("a", 2), ("b", 3), ("c", 4), ("a", 5)]);
        assert_eq!(once, [("b", 3), ("a", 5), ("c", 4)]);
        assert_eq!(each_key_once(Vec::<(String, u8)>::new()), []);
    }

    #[test]
    fn a_value_met_again_keeps_its_first_place() {
        assert_eq!(each_once(["b", "a", "b", "c", "a"]), ["b", "a", "c"]);
        // Compared one by one, these would take longer than a test may.
        assert_eq!(each_once((0..500_000).chain(0..500_000)).len(), 500_000);
    }
}
