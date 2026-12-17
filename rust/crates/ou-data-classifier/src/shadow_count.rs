//! A data type run in shadow: counted, never found (Node's `ShadowCount.ts`, #10371).
//!
//! Before OneUptime AI offers a data type it drafted from the fields scans could not place, the
//! draft runs in the next scans of the stores that keep them: each scan runs it, on its own, over
//! every field it reads, and counts how many values it would find - in each field where it finds
//! any, and in all of them - and makes no finding, names no value and keeps none. The proposal is
//! then shown from those counts alone: "Matches 98% of the values in these 11 fields, and 0.1% of
//! values elsewhere in the same stores".
//!
//! A draft runs alone, never among the scan's own detectors: there it could take a value from a
//! built-in type, or lose one to it, and change what the scan finds. So each field is classified
//! once more for each draft, with that draft as the only detector and its field names as its only
//! hints - exactly what it would find, were it added.
//!
//! Counts travel with the scan's result as its unplaced fields do: by the location as each scanner
//! names it, prefixed where a scanner names a part of a store - and a probe's are read again,
//! bounded, before they are kept ([`read_shadow_counts`]).

use crate::custom_data_type_detector::{
    compile_custom_data_type, CandidateFinder, CustomDataTypeDefinition,
};
use crate::field_classifier::{classify_field, MAX_FIELD_VALUES};
use crate::field_name_hints::NameHints;
use crate::field_value::FieldValue;
use crate::js::JsString;
use crate::text_scanner::{Scanner, ScannerOptions};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

/// What a draft's detector is called while it runs: never a finding's type.
pub const SHADOW_DATA_TYPE_ID_PREFIX: &str = "shadow:";

/// The most drafts one scan runs in shadow.
pub const MAX_SHADOW_DETECTORS: usize = 20;

/// The most fields, by location, one draft's counts name.
pub const MAX_SHADOW_FIELDS_PER_DRAFT: usize = 300;

/// The longest location a count names, in UTF-16 code units (`DataStoreFinding.location`).
pub const MAX_SHADOW_LOCATION_LENGTH: usize = 500;

/// The most one count may say: a scan reads far fewer values.
const MAX_SHADOW_COUNT: f64 = 1_000_000_000.0;

/// The longest key of a draft.
const MAX_SHADOW_KEY_LENGTH: usize = 100;

/// A drafted data type, as a scan is handed it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShadowDraft {
    /// What the scan's result counts it under.
    pub key: String,
    /// How it is found. Its id is not read: a draft is counted under its key, never as a type.
    pub definition: CustomDataTypeDefinition,
}

/// A draft ready to run ([`compile_shadow_detectors`]).
#[derive(Debug, Clone)]
pub struct ShadowDetector {
    key: String,
    data_type_id: String,
    /// The draft alone, its field names its only hints.
    scanner: Scanner,
}

impl ShadowDetector {
    /// What the draft is counted under.
    pub fn key(&self) -> &str {
        &self.key
    }
}

/// One field's values and how many of them a draft would find.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowFieldCount {
    /// Values the scan read in the field, as the classifier reads them.
    pub values: u64,
    /// How many of them the draft would find.
    pub matched: u64,
}

/// What one draft would find in what a scan read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShadowDraftCount {
    /// Every field the scan read.
    pub fields: u64,
    /// Every value.
    pub values: u64,
    /// How many of them the draft would find.
    pub matched: u64,
    /// The fields it would find a value in, by location: the first
    /// [`MAX_SHADOW_FIELDS_PER_DRAFT`].
    pub matched_fields: BTreeMap<String, ShadowFieldCount>,
}

impl ShadowDraftCount {
    fn add_field(&mut self, location: String, count: ShadowFieldCount) {
        if let Some(known) = self.matched_fields.get_mut(&location) {
            known.values += count.values;
            known.matched += count.matched;
        } else if JsString::from(location.as_str()).as_js().len() <= MAX_SHADOW_LOCATION_LENGTH
            && self.matched_fields.len() < MAX_SHADOW_FIELDS_PER_DRAFT
        {
            self.matched_fields.insert(location, count);
        }
    }
}

/// What the drafts run in shadow would find, by draft key.
pub type ShadowCounts = BTreeMap<String, ShadowDraftCount>;

/// A telemetry store, as a scan of a project's telemetry finds its drafts: by its kind and its
/// owner - a service or a RUM application - since one scan reads every one of them
/// (`getShadowStoreKey`).
pub fn shadow_store_key(kind: &str, owner_id: &str) -> String {
    format!("{kind}|{}", owner_id.to_lowercase())
}

/// Whether a key is one a draft is counted under.
pub fn is_shadow_key(key: &str) -> bool {
    (1..=MAX_SHADOW_KEY_LENGTH).contains(&key.len())
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b":_-".contains(&byte))
}

/// The drafts a scan runs in shadow, compiled as a saved type would be: a draft whose pattern
/// cannot run is left out, and counts nothing.
///
/// `allowed_values` are the project's own ([`ScannerOptions::allowed_values`]), and `compile` is
/// what [`compile_custom_data_type`] takes.
pub fn compile_shadow_detectors(
    drafts: &[ShadowDraft],
    allowed_values: &HashSet<String>,
    compile: impl Fn(&str, &str) -> Option<Arc<dyn CandidateFinder>>,
) -> Vec<ShadowDetector> {
    let mut detectors: Vec<ShadowDetector> = Vec::new();
    for draft in drafts {
        if detectors.len() >= MAX_SHADOW_DETECTORS
            || !is_shadow_key(&draft.key)
            || detectors.iter().any(|known| known.key == draft.key)
        {
            continue;
        }
        let data_type_id = format!("{SHADOW_DATA_TYPE_ID_PREFIX}{}", draft.key);
        let definition = CustomDataTypeDefinition {
            data_type_id: data_type_id.clone(),
            ..draft.definition.clone()
        };
        let Some(detector) = compile_custom_data_type(&definition, &compile) else {
            continue;
        };
        let hints: Vec<String> = definition
            .name_hints
            .iter()
            .map(|hint| {
                let hint = JsString::from(hint.as_str());
                hint.as_js().trim().to_lower_case().to_string()
            })
            .filter(|hint| !hint.is_empty())
            .collect();
        let extra_hints = if hints.is_empty() {
            Vec::new()
        } else {
            vec![NameHints {
                data_type_id: data_type_id.clone(),
                hints,
            }]
        };
        detectors.push(ShadowDetector {
            key: draft.key.clone(),
            data_type_id,
            scanner: Scanner::new(ScannerOptions {
                detectors: Some(vec![detector]),
                allowed_values: allowed_values.clone(),
                extra_hints,
                ..ScannerOptions::default()
            }),
        });
    }
    detectors
}

/// One field the scan read, counted for every draft: how many of its values each would find. A
/// value found only as a test value is not found.
pub fn count_shadow_field(
    counts: &mut ShadowCounts,
    detectors: &[ShadowDetector],
    location: &str,
    values: &[FieldValue],
) {
    if detectors.is_empty() {
        return;
    }
    // How many of the field's values the classifier reads.
    let read = values
        .iter()
        .filter(|value| value.to_scannable().is_some())
        .take(MAX_FIELD_VALUES)
        .count();
    if read == 0 {
        return;
    }
    for detector in detectors {
        let matched = classify_field(location, values, &detector.scanner)
            .into_iter()
            .find(|found| found.found.data_type_id == detector.data_type_id)
            .map_or(0, |found| found.values_with_match.min(read));
        let count = ShadowFieldCount {
            values: read as u64,
            matched: matched as u64,
        };
        let draft = counts.entry(detector.key.clone()).or_default();
        draft.fields += 1;
        draft.values += count.values;
        draft.matched += count.matched;
        if count.matched > 0 {
            draft.add_field(location.to_string(), count);
        }
    }
}

/// A part's counts into the whole's: a bucket's object pattern, an account's container, each named
/// by the prefix its locations take.
pub fn merge_shadow_counts(into: &mut ShadowCounts, part: &ShadowCounts, prefix: &str) {
    for (key, counted) in part {
        let draft = into.entry(key.clone()).or_default();
        draft.fields += counted.fields;
        draft.values += counted.values;
        draft.matched += counted.matched;
        for (location, count) in &counted.matched_fields {
            draft.add_field(format!("{prefix}{location}"), *count);
        }
    }
}

/// A number of a probe's counts: a whole one, rounded down, when it is one a scan could make.
fn read_count(entry: &Map<String, Value>, name: &str) -> Option<u64> {
    entry
        .get(name)
        .and_then(Value::as_f64)
        .filter(|count| (0.0..=MAX_SHADOW_COUNT).contains(count))
        .map(|count| count.floor() as u64)
}

/// Counts as a probe sends them, read again: only the drafts it was handed, each number a count, a
/// field never said to hold more matches than values, at most [`MAX_SHADOW_FIELDS_PER_DRAFT`]
/// fields a draft.
pub fn read_shadow_counts(value: &Value, is_expected_key: impl Fn(&str) -> bool) -> ShadowCounts {
    let mut counts = ShadowCounts::new();
    for (key, entry) in value.as_object().into_iter().flatten() {
        if counts.len() >= MAX_SHADOW_DETECTORS || !is_shadow_key(key) || !is_expected_key(key) {
            continue;
        }
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let (Some(fields), Some(values), Some(matched)) = (
            read_count(entry, "fields"),
            read_count(entry, "values"),
            read_count(entry, "matched"),
        ) else {
            continue;
        };
        let mut draft = ShadowDraftCount {
            fields,
            values,
            matched: matched.min(values),
            matched_fields: BTreeMap::new(),
        };
        let named = entry.get("matchedFields").and_then(Value::as_object);
        for (location, field) in named.into_iter().flatten() {
            let Some(field) = field.as_object().filter(|_| !location.is_empty()) else {
                continue;
            };
            let (Some(values), Some(matched)) =
                (read_count(field, "values"), read_count(field, "matched"))
            else {
                continue;
            };
            if matched > 0 {
                draft.add_field(
                    location.clone(),
                    ShadowFieldCount {
                        values,
                        matched: matched.min(values),
                    },
                );
            }
        }
        counts.insert(key.clone(), draft);
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Finds "PL-" and the digits after it.
    fn finder(pattern: &str, _: &str) -> Option<Arc<dyn CandidateFinder>> {
        (pattern != "(").then(|| {
            Arc::new(|text: &str| {
                text.match_indices("PL-")
                    .map(|(at, _)| {
                        let digits = text[at + 3..]
                            .find(|digit: char| !digit.is_ascii_digit())
                            .unwrap_or(text.len() - at - 3);
                        at..at + 3 + digits
                    })
                    .collect()
            }) as Arc<dyn CandidateFinder>
        })
    }

    fn draft(key: &str) -> ShadowDraft {
        ShadowDraft {
            key: key.to_string(),
            definition: CustomDataTypeDefinition {
                pattern: Some("PL-[0-9]+".to_string()),
                name_hints: vec![" Policy No ".to_string()],
                ..CustomDataTypeDefinition::default()
            },
        }
    }

    fn texts(values: &[&str]) -> Vec<FieldValue> {
        values
            .iter()
            .map(|value| FieldValue::from(*value))
            .collect()
    }

    #[test]
    fn a_draft_counts_what_it_would_find_and_finds_nothing() {
        let detectors = compile_shadow_detectors(
            &[draft("a"), draft("a"), draft("not a key")],
            &HashSet::from(["pl-9".to_string()]),
            finder,
        );
        assert_eq!(
            detectors
                .iter()
                .map(ShadowDetector::key)
                .collect::<Vec<_>>(),
            ["a"]
        );
        let mut counts = ShadowCounts::new();
        for (location, values) in [
            ("policy_no", texts(&["PL-1", "PL-2", "PL-9", ""])),
            ("note", texts(&["see PL-3", "nothing"])),
            ("email", texts(&["kim@acme.example"])),
            ("empty", texts(&[" "])),
        ] {
            count_shadow_field(&mut counts, &detectors, location, &values);
        }
        assert_eq!(
            json!(counts),
            json!({"a": {
                "fields": 3, "values": 6, "matched": 3,
                "matchedFields": {
                    "policy_no": {"values": 3, "matched": 2},
                    "note": {"values": 2, "matched": 1},
                },
            }})
        );
        let mut whole = ShadowCounts::new();
        merge_shadow_counts(&mut whole, &counts, "crm / ");
        merge_shadow_counts(&mut whole, &counts, "crm / ");
        assert_eq!(whole.get("a").map(|draft| draft.matched), Some(6));
        assert_eq!(
            whole
                .get("a")
                .and_then(|draft| draft.matched_fields.get("crm / note")),
            Some(&ShadowFieldCount {
                values: 4,
                matched: 2
            })
        );
    }

    #[test]
    fn a_probes_counts_are_read_again() {
        let sent = json!({
            "a": {"fields": 2, "values": 10.7, "matched": 12, "matchedFields": {
                "x": {"values": 4, "matched": 9}, "y": {"values": 4, "matched": 0}, "": {"values": 1, "matched": 1},
                "z": {"values": -1, "matched": 1}, "w": 3,
            }},
            "b": {"fields": 1, "values": 1, "matched": 1},
            "c": {"fields": "1", "values": 1, "matched": 1},
            "no key": {"fields": 1, "values": 1, "matched": 1},
        });
        assert_eq!(
            json!(read_shadow_counts(&sent, |key| key != "b")),
            json!({"a": {"fields": 2, "values": 10, "matched": 10, "matchedFields": {"x": {"values": 4, "matched": 4}}}})
        );
        assert!(read_shadow_counts(&json!([1]), |_| true).is_empty());
        assert_eq!(shadow_store_key("Logs", "AbC"), "Logs|abc");
    }
}
