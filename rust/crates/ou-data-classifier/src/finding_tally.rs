//! What a scan found of one data type in one place, without the values (Node's `FindingTally.ts`).
//!
//! A tally is all a scan keeps: how many matches, how many of them were test values, the highest
//! confidence, at most [`MAX_MASKED_SAMPLES`] masked samples, and an estimate of how many different
//! values there were. The estimate counts 32-bit hashes of the values in a bounded set; the hashes
//! live only in the scanner's memory and are dropped with the tally.

use crate::data_confidence::DataConfidence;
use crate::js::{JsStr, JsString};
use crate::masking::{mask, mask_model_found_value};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// The most masked samples a tally keeps.
pub const MAX_MASKED_SAMPLES: usize = 3;

/// The most distinct hashes counted; past it the estimate says "at least".
pub const MAX_COUNTED_DISTINCT_VALUES: usize = 10_000;

/// FNV-1a over a text's UTF-16 code units: a fast 32-bit hash, enough to tell values apart for a
/// count.
fn fnv1a(value: JsStr<'_>) -> u32 {
    value.units().iter().fold(0x811c_9dc5, |hash: u32, unit| {
        (hash ^ u32::from(*unit)).wrapping_mul(0x0100_0193)
    })
}

/// A value found, as a tally counts it.
#[derive(Debug, Clone, Copy)]
pub struct FoundValue<'a> {
    /// The value as its detector normalized it.
    pub normalized: &'a str,
    /// How sure the match is.
    pub confidence: DataConfidence,
    /// A known test or example value: counted apart, never a finding.
    pub is_test_value: bool,
    /// The value as it is written, which its sample masks; the normalized one when empty.
    pub raw: &'a str,
    /// Found by the names-and-addresses model: masked as a name-found value.
    pub is_from_model: bool,
    /// Found only beside its word, or under its field's name for it (#11502).
    pub is_from_context: bool,
}

/// What a tally says when its place is read: the numbers and the masked samples, never a value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataTypeTallyJson {
    /// The data type.
    pub data_type_id: String,
    /// How many matches, test values aside.
    pub match_count: u64,
    /// How many known test values.
    pub test_value_count: u64,
    /// The highest confidence a match earned.
    pub confidence: DataConfidence,
    /// At most [`MAX_MASKED_SAMPLES`] different masked samples.
    pub masked_samples: Vec<String>,
    /// How many different values.
    pub distinct_values: u64,
    /// Whether `distinct_values` stopped counting at [`MAX_COUNTED_DISTINCT_VALUES`].
    pub distinct_values_capped: bool,
}

/// What was found of one data type in one place.
#[derive(Debug, Clone)]
pub struct DataTypeTally {
    data_type_id: String,
    match_count: u64,
    test_value_count: u64,
    confidence: DataConfidence,
    masked_samples: Vec<JsString>,
    model_match_count: u64,
    context_match_count: u64,
    distinct: HashSet<u32>,
    distinct_capped: bool,
}

impl DataTypeTally {
    /// A tally of a data type, with nothing found.
    pub fn new(data_type_id: &str) -> Self {
        Self {
            data_type_id: data_type_id.to_string(),
            match_count: 0,
            test_value_count: 0,
            confidence: DataConfidence::Low,
            masked_samples: Vec::new(),
            model_match_count: 0,
            context_match_count: 0,
            distinct: HashSet::new(),
            distinct_capped: false,
        }
    }

    /// The data type.
    pub fn data_type_id(&self) -> &str {
        &self.data_type_id
    }

    /// Of the matches, those the names-and-addresses model found.
    pub fn model_match_count(&self) -> u64 {
        self.model_match_count
    }

    /// Of the matches, those found only with what is around them: beside a word that names their
    /// type, or under a field's name for it (#11502).
    pub fn context_match_count(&self) -> u64 {
        self.context_match_count
    }

    /// Counts a value.
    pub fn add(&mut self, found: FoundValue<'_>) {
        let raw = if found.raw.is_empty() {
            found.normalized
        } else {
            found.raw
        };
        self.count(
            JsString::from(found.normalized).as_js(),
            JsString::from(raw).as_js(),
            &found,
        );
    }

    /// Counts a value held as code units; `found` says the rest of it.
    pub(crate) fn count(&mut self, normalized: JsStr<'_>, raw: JsStr<'_>, found: &FoundValue<'_>) {
        if found.is_test_value {
            self.test_value_count += 1;
            return;
        }
        self.match_count += 1;
        self.model_match_count += u64::from(found.is_from_model);
        self.context_match_count += u64::from(found.is_from_context);
        // The first real match sets it; later ones can only raise it.
        self.confidence = self.confidence.higher(found.confidence);
        let hash = fnv1a(normalized);
        // A value already counted changes nothing, even once the set is full.
        if !self.distinct.contains(&hash) {
            if self.distinct.len() < MAX_COUNTED_DISTINCT_VALUES {
                self.distinct.insert(hash);
            } else {
                self.distinct_capped = true;
            }
        }
        if self.masked_samples.len() < MAX_MASKED_SAMPLES {
            let masked = if found.is_from_model {
                mask_model_found_value(raw)
            } else {
                mask(&self.data_type_id, raw)
            };
            if !self.masked_samples.contains(&masked) {
                self.masked_samples.push(masked);
            }
        }
    }

    /// What the tally says (`toJSON`).
    pub fn to_json(&self) -> DataTypeTallyJson {
        DataTypeTallyJson {
            data_type_id: self.data_type_id.clone(),
            match_count: self.match_count,
            test_value_count: self.test_value_count,
            confidence: self.confidence,
            masked_samples: self
                .masked_samples
                .iter()
                .map(ToString::to_string)
                .collect(),
            distinct_values: u64::try_from(self.distinct.len()).unwrap_or(u64::MAX),
            distinct_values_capped: self.distinct_capped,
        }
    }
}

/// Tallies by data type, for one place a scan looked, in the order the types were first found.
#[derive(Debug, Clone, Default)]
pub struct FindingTally {
    tallies: Vec<DataTypeTally>,
}

impl FindingTally {
    /// No tally.
    pub fn new() -> Self {
        Self::default()
    }

    /// Counts a value of a data type.
    pub fn add(&mut self, data_type_id: &str, found: FoundValue<'_>) {
        self.of(data_type_id).add(found);
    }

    /// The tally of a data type, an empty one when nothing of it was found yet.
    pub(crate) fn of(&mut self, data_type_id: &str) -> &mut DataTypeTally {
        let at = match self
            .tallies
            .iter()
            .position(|tally| tally.data_type_id == data_type_id)
        {
            Some(at) => at,
            None => {
                self.tallies.push(DataTypeTally::new(data_type_id));
                self.tallies.len() - 1
            }
        };
        &mut self.tallies[at]
    }

    /// The tally of a data type, none when nothing of it was found.
    pub fn get(&self, data_type_id: &str) -> Option<&DataTypeTally> {
        self.tallies
            .iter()
            .find(|tally| tally.data_type_id == data_type_id)
    }

    /// Every tally.
    pub fn all(&self) -> &[DataTypeTally] {
        &self.tallies
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(value: &str, confidence: DataConfidence) -> FoundValue<'_> {
        FoundValue {
            normalized: value,
            confidence,
            is_test_value: false,
            raw: value,
            is_from_model: false,
            is_from_context: false,
        }
    }

    #[test]
    fn a_tally_keeps_numbers_and_masks_alone() {
        let mut tally = DataTypeTally::new("postal-code");
        for value in ["94107", "94107", "10001", "60607", "30301"] {
            tally.add(found(value, DataConfidence::Medium));
        }
        tally.add(FoundValue {
            is_test_value: true,
            ..found("00000", DataConfidence::High)
        });
        tally.add(FoundValue {
            is_from_context: true,
            ..found("94107", DataConfidence::Low)
        });
        assert_eq!(
            tally.to_json(),
            DataTypeTallyJson {
                data_type_id: "postal-code".to_string(),
                match_count: 6,
                test_value_count: 1,
                confidence: DataConfidence::Medium,
                masked_samples: ["***07", "***01"].map(str::to_string).to_vec(),
                distinct_values: 4,
                distinct_values_capped: false,
            }
        );
        assert_eq!(
            (tally.model_match_count(), tally.context_match_count()),
            (0, 1)
        );
    }

    #[test]
    fn distinct_values_are_counted_up_to_a_limit() {
        let mut tally = DataTypeTally::new("custom:1");
        for number in 0..=MAX_COUNTED_DISTINCT_VALUES {
            tally.add(found(&format!("value {number}"), DataConfidence::Low));
        }
        let json = tally.to_json();
        assert!(json.distinct_values_capped);
        assert_eq!(json.distinct_values, 10_000);
    }

    #[test]
    fn tallies_stay_in_the_order_their_types_were_found() {
        let mut tallies = FindingTally::new();
        tallies.add("iban", found("a", DataConfidence::Low));
        tallies.add("us-ssn", found("b", DataConfidence::High));
        tallies.add("iban", found("c", DataConfidence::High));
        let all: Vec<(String, u64)> = tallies
            .all()
            .iter()
            .map(|tally| {
                (
                    tally.data_type_id().to_string(),
                    tally.to_json().match_count,
                )
            })
            .collect();
        assert_eq!(all, [("iban".to_string(), 2), ("us-ssn".to_string(), 1)]);
        assert!(tallies.get("passport-number").is_none());
        assert_eq!(fnv1a(JsString::from("a").as_js()), 0xe40c_292c);
    }
}
