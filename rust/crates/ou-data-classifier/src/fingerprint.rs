//! Copies of one store's data in another, found without keeping the data (Node's
//! `Server/Utils/DataSecurity/Fingerprint.ts`).
//!
//! A customer table copied into an analytics bucket, an export left in a shared drive: the copy
//! holds the same values as the original. To see that without keeping either side's values, every
//! scan sketches the values it found of each data type as a b-bit MinHash: 128 slots, each the
//! smallest of one hash function over the set's values, of which only the low 16 bits are kept. Two
//! sketches agree on a slot about as often as the two sets overlap, so comparing sketches estimates
//! how much of one set is in the other.
//!
//! The values are hashed with HMAC-SHA256 under a key of the project's own, so a sketch says nothing
//! to anyone without the key - a known value cannot be tested against it - and two projects'
//! sketches can never be compared. 16 bits of a minimum is all that leaves the scan: no value, and
//! no hash of one, can be read back.

use crate::data_confidence::DataConfidence;
use crate::js::{JsStr, JsString};
use crate::text_scanner::TextMatch;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::LazyLock;

/// How many slots a fingerprint has.
pub const FINGERPRINT_SLOTS: usize = 128;

/// The most data types one accumulator sketches.
pub const MAX_FINGERPRINTED_DATA_TYPES: usize = 100;

/// The most characters of one value hashed: a value is never a document.
const MAX_FINGERPRINTED_VALUE_LENGTH: usize = 4_096;

/// The chance two different values' minima agree on 16 bits anyway: 2^-16.
#[cfg(any(test, feature = "testkit"))]
const CHANCE_AGREEMENT: f64 = 1.0 / 65_536.0;

/// Each slot's smallest hash so far.
type Sketch = [u32; FINGERPRINT_SLOTS];

const EMPTY_SKETCH: Sketch = [u32::MAX; FINGERPRINT_SLOTS];

/// The first two little-endian words of a digest.
fn words_of(digest: &[u8]) -> (u32, u32) {
    let word = |at: usize| {
        digest
            .get(at..at + 4)
            .and_then(|bytes| bytes.try_into().ok())
            .map_or(0, u32::from_le_bytes)
    };
    (word(0), word(4))
}

/// Two seeds per slot, derived from the slot's number, so every scanner of every release sketches
/// with the same 128 hash functions and their sketches compare.
static SLOT_SEEDS: LazyLock<[(u32, u32); FINGERPRINT_SLOTS]> = LazyLock::new(|| {
    std::array::from_fn(|slot| {
        words_of(&Sha256::digest(format!(
            "oneuptime-data-security-fingerprint-slot-{slot}"
        )))
    })
});

/// MurmurHash3's finalizer: a bijection of 32-bit words that mixes every bit.
fn mix32(value: u32) -> u32 {
    let mut mixed = value;
    mixed ^= mixed >> 16;
    mixed = mixed.wrapping_mul(0x85eb_ca6b);
    mixed ^= mixed >> 13;
    mixed = mixed.wrapping_mul(0xc2b2_ae35);
    mixed ^ (mixed >> 16)
}

fn keyed_digest(key: &str, text: &str) -> Vec<u8> {
    // HMAC takes a key of any length.
    Hmac::<Sha256>::new_from_slice(key.as_bytes())
        .map(|mut mac| {
            mac.update(text.as_bytes());
            mac.finalize().into_bytes().to_vec()
        })
        .unwrap_or_default()
}

/// A project's fingerprint key, from a secret only the server holds: the same for every scan of the
/// project, different for every project.
pub fn derive_fingerprint_key(secret: &str, scope: &str) -> String {
    keyed_digest(
        secret,
        &format!("oneuptime-data-security-fingerprint:{scope}"),
    )
    .iter()
    .map(|byte| format!("{byte:02x}"))
    .collect()
}

/// The form a value is sketched in, so the same value read from a CSV and from a database column
/// agrees: the detector's normalized form, trimmed and lower-cased.
fn normalize_fingerprint_value(value: JsStr<'_>) -> String {
    value
        .slice_to(MAX_FINGERPRINTED_VALUE_LENGTH)
        .trim()
        .to_lower_case()
        .to_string()
}

/// Lowers each slot's minimum with one value.
fn add_to_sketch(sketch: &mut Sketch, key: &str, value: JsStr<'_>) {
    let (low, high) = words_of(&keyed_digest(key, &normalize_fingerprint_value(value)));
    for (minimum, (first, second)) in sketch.iter_mut().zip(SLOT_SEEDS.iter()) {
        let hash = mix32((low ^ first).wrapping_add((high ^ second).wrapping_mul(0x9e37_79b1)));
        *minimum = (*minimum).min(hash);
    }
}

/// The kept bits of a sketch: what a fingerprint is.
fn to_fingerprint(sketch: &Sketch) -> Vec<u16> {
    sketch
        .iter()
        .map(|minimum| (minimum & 0xffff) as u16)
        .collect()
}

/// The fingerprint of a set of values: 128 numbers of 16 bits, or nothing for no values - or no key:
/// a fingerprint without the project's key could be compared with anyone's.
#[cfg(any(test, feature = "testkit"))]
pub fn build_fingerprint<'a>(values: impl IntoIterator<Item = &'a str>, key: &str) -> Vec<u16> {
    if key.is_empty() {
        return Vec::new();
    }
    let mut sketch = EMPTY_SKETCH;
    let mut is_empty = true;
    for value in values {
        let value = JsString::from(value);
        if !value.as_js().trim().is_empty() {
            add_to_sketch(&mut sketch, key, value.as_js());
            is_empty = false;
        }
    }
    if is_empty {
        Vec::new()
    } else {
        to_fingerprint(&sketch)
    }
}

/// How much two sets overlap, from their fingerprints: 0 for nothing in common, 1 for the same set.
/// The share of agreeing slots, less the share that agree by chance on 16 bits (b-bit MinHash, Li
/// and König 2010), so two unrelated sets read 0.
#[cfg(any(test, feature = "testkit"))]
pub fn estimate_overlap(a: &[u16], b: &[u16]) -> f64 {
    if a.len() != FINGERPRINT_SLOTS || b.len() != FINGERPRINT_SLOTS {
        return 0.0;
    }
    let agreeing = a.iter().zip(b).filter(|(a, b)| a == b).count();
    let share = agreeing as f64 / FINGERPRINT_SLOTS as f64;
    ((share - CHANCE_AGREEMENT) / (1.0 - CHANCE_AGREEMENT)).clamp(0.0, 1.0)
}

/// The fingerprints of one scan, built as it finds values: one sketch per data type, fed only
/// High-confidence matches that are not test values - a Low match is as likely to be something else,
/// and would make two unrelated stores look alike. Only the sketches are kept; each value is hashed
/// into them and dropped.
#[derive(Clone, Default)]
pub struct FingerprintAccumulator {
    key: String,
    sketches: BTreeMap<String, Sketch>,
}

impl fmt::Debug for FingerprintAccumulator {
    /// How many types it sketches, and nothing of the project's key.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FingerprintAccumulator")
            .field("data_types", &self.sketches.len())
            .finish_non_exhaustive()
    }
}

impl FingerprintAccumulator {
    /// An accumulator under a project's key; one with no key sketches nothing.
    pub fn new(key: &str) -> Self {
        Self {
            key: key.to_string(),
            sketches: BTreeMap::new(),
        }
    }

    /// Sketches a value of a data type; only a High one counts.
    pub fn add(&mut self, data_type_id: &str, value: &str, confidence: DataConfidence) {
        let value = JsString::from(value);
        if self.key.is_empty()
            || confidence != DataConfidence::High
            || value.as_js().trim().is_empty()
        {
            return;
        }
        if !self.sketches.contains_key(data_type_id)
            && self.sketches.len() >= MAX_FINGERPRINTED_DATA_TYPES
        {
            return;
        }
        let sketch = self
            .sketches
            .entry(data_type_id.to_string())
            .or_insert(EMPTY_SKETCH);
        add_to_sketch(sketch, &self.key, value.as_js());
    }

    /// Sketches a scanner's match: kept when it is High and not a test value.
    pub fn add_match(&mut self, found: &TextMatch) {
        if !found.is_test_value {
            self.add(&found.data_type_id, &found.normalized, found.confidence);
        }
    }

    /// Each data type's fingerprint.
    pub fn fingerprints(&self) -> BTreeMap<String, Vec<u16>> {
        self.sketches
            .iter()
            .map(|(data_type_id, sketch)| (data_type_id.clone(), to_fingerprint(sketch)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl FingerprintAccumulator {
        /// How many data types were sketched.
        fn data_type_count(&self) -> usize {
            self.sketches.len()
        }
    }

    #[test]
    fn two_sketches_agree_as_often_as_their_sets_overlap() {
        let set = |from: usize, to: usize| {
            let values: Vec<String> = (from..to).map(|n| format!("person{n}@acme.io")).collect();
            build_fingerprint(values.iter().map(String::as_str), "key")
        };
        let (all, half, other) = (set(0, 400), set(200, 600), set(1_000, 1_400));
        assert_eq!(all.len(), FINGERPRINT_SLOTS);
        assert_eq!(estimate_overlap(&all, &all), 1.0);
        let overlap = estimate_overlap(&all, &half);
        assert!((0.2..0.5).contains(&overlap), "{overlap}");
        assert!(estimate_overlap(&all, &other) < 0.05);
        assert_eq!(estimate_overlap(&all, &[]), 0.0);
    }

    #[test]
    fn a_sketch_is_of_high_values_under_a_key() {
        assert!(build_fingerprint(["a"], "").is_empty());
        assert!(build_fingerprint([" ", ""], "key").is_empty());
        assert_eq!(
            build_fingerprint([" ANN@acme.io "], "key"),
            build_fingerprint(["ann@acme.io"], "key")
        );
        assert_ne!(
            build_fingerprint(["ann@acme.io"], "key"),
            build_fingerprint(["ann@acme.io"], "other")
        );
        let mut accumulator = FingerprintAccumulator::new("key");
        accumulator.add("iban", "x", DataConfidence::Medium);
        assert_eq!(accumulator.data_type_count(), 0);
        accumulator.add("iban", "x", DataConfidence::High);
        assert_eq!(
            accumulator.fingerprints().get("iban"),
            Some(&build_fingerprint(["x"], "key"))
        );
        for number in 0..200 {
            accumulator.add(&format!("type-{number}"), "x", DataConfidence::High);
        }
        assert_eq!(accumulator.data_type_count(), MAX_FINGERPRINTED_DATA_TYPES);
        assert!(!format!("{accumulator:?}").contains("key"));
    }
}
