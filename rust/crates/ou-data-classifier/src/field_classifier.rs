//! What one field holds: a column, a JSON key, a log attribute (Node's `FieldClassifier.ts`).
//!
//! A field is judged as a whole, from two kinds of evidence. Its name hints at a type
//! (`field_name_hints`); its sampled values prove one. The share of values that pass a type's
//! detector decides how sure the finding is:
//!
//! - 60% or more: High - the field holds that type.
//! - 25% or more: High when the name agrees, Medium otherwise.
//! - Fewer: Medium when the name agrees, Low otherwise - a few emails in a column of something
//!   else.
//!
//! A field of long free text (notes, messages, descriptions) is not expected to be one type, so its
//! findings keep the confidence each match earned on its own, and are marked as free text.
//!
//! A type found only from names - a person's name, religion - is reported when the name matches and
//! the field has values; its values are checked only for plausibility, which lifts it to High.
//!
//! The values of a free-text field, and of a field whose name says a person wrote free text in it
//! however short its values are, are also what the names-and-addresses model reads: its findings,
//! handed in by the caller, are matches like any other.

use crate::data_confidence::DataConfidence;
use crate::data_type_catalog::built_in_data_type;
use crate::detector::DataTypeDetector;
use crate::field_name_hints::hinted_data_type_ids;
use crate::field_value::FieldValue;
use crate::finding_tally::{DataTypeTallyJson, FindingTally, FoundValue};
use crate::free_text_field_names::is_free_text_field_name;
use crate::js::{JsStr, JsString};
use crate::masking::mask;
use crate::recognized_entity::RecognizedEntity;
use crate::regexp::Regex;
use crate::text_scanner::{find_in, Scanner, TextScanOptions};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::LazyLock;

/// The most values of one field read.
pub const MAX_FIELD_VALUES: usize = 1_000;

/// A field whose values average more than this many characters is free text.
pub const FREE_TEXT_AVERAGE_LENGTH: f64 = 80.0;

/// The most different values of one field the names-and-addresses model reads in a scan, so every
/// free-text field of a store gets its share of the scan's model time.
pub const MODEL_MAX_VALUES_PER_FIELD: usize = 100;

/// The most characters of one field's values the model reads in a scan.
pub const MODEL_MAX_CHARACTERS_PER_FIELD: usize = 32_768;

/// The most samples a field found from its name alone shows.
const MAX_NAME_FOUND_SAMPLES: usize = 3;

/// Plausible values of a name-found type, checked whole.
static NAME_VALUE_SHAPES: LazyLock<[(&str, Regex); 4]> = LazyLock::new(|| {
    [
        (
            "person-name",
            Regex::built_in(r"^[\p{L}][\p{L}' .-]{0,63}$", "u"),
        ),
        (
            "username",
            Regex::built_in("^[A-Za-z0-9._@-]{2,64}$", ""),
        ),
        (
            "gender",
            Regex::built_in(
                "^(?:m|f|x|u|male|female|man|woman|non-binary|nonbinary|other|unknown|prefer not to say)$",
                "i",
            ),
        ),
        (
            "nationality",
            Regex::built_in(r"^[\p{L}][\p{L} .-]{1,47}$", "u"),
        ),
    ]
});

/// What a field holds of one data type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldClassification {
    /// What was found: how much, how sure, and what it looks like, masked.
    #[serde(flatten)]
    pub found: DataTypeTallyJson,
    /// The share of the field's non-empty values that held this type.
    pub match_ratio: f64,
    /// How many non-empty values were read.
    pub value_count: usize,
    /// How many of them held this type.
    pub values_with_match: usize,
    /// The field's values are free text.
    pub is_free_text: bool,
    /// The field's name pointed at this type.
    pub name_hinted: bool,
    /// Found from the name alone.
    pub found_by_name: bool,
    /// Some of its matches were found by the names-and-addresses model, not by a pattern.
    #[serde(default, skip_serializing_if = "is_false")]
    pub found_by_model: bool,
    /// Some of its matches were found only with what is around them (#11502): beside a word that
    /// names their type, or as a whole value of the shape its type takes under a field's name for
    /// it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub found_by_context: bool,
    /// Where the first values that held this type are among the values the field was classified
    /// from, empty ones counted, when asked for ([`FieldOptions::max_matched_value_indexes`]). A
    /// test value is never one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_value_indexes: Option<Vec<usize>>,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// What the names-and-addresses model found in the texts it read, by text: a text it did not read
/// has no entry.
pub trait ModelRecognitions {
    /// What it found in a text, none for one it did not read.
    fn recognized_in(&self, text: &str) -> Option<&[RecognizedEntity]>;
}

impl ModelRecognitions for HashMap<String, Vec<RecognizedEntity>> {
    fn recognized_in(&self, text: &str) -> Option<&[RecognizedEntity]> {
        self.get(text).map(Vec::as_slice)
    }
}

/// What is asked of one field's classification beside the scan's own options.
#[derive(Clone, Copy, Default)]
pub struct FieldOptions<'a> {
    /// How many of the values that held each type to name in
    /// [`FieldClassification::matched_value_indexes`]; none are named for 0.
    pub max_matched_value_indexes: usize,
    /// What the names-and-addresses model found in the values it read. Looked up only for a field
    /// the model reads.
    pub recognitions: Option<&'a dyn ModelRecognitions>,
    /// The model reads this field's values even when they are short: a log body, an exception
    /// message, a prompt - free text whatever its length.
    pub read_with_model: bool,
}

impl fmt::Debug for FieldOptions<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FieldOptions")
            .field("max_matched_value_indexes", &self.max_matched_value_indexes)
            .field("has_recognitions", &self.recognitions.is_some())
            .field("read_with_model", &self.read_with_model)
            .finish()
    }
}

/// The field's values that hold anything, as text, and where each sits among the raw ones.
fn read_scannable_values(raw_values: &[FieldValue]) -> Vec<(usize, JsString)> {
    raw_values
        .iter()
        .enumerate()
        .filter_map(|(index, value)| Some((index, value.to_scannable()?)))
        .take(MAX_FIELD_VALUES)
        .collect()
}

/// Whether values are free text: on average longer than a field of one thing.
fn is_free_text(values: &[(usize, JsString)]) -> bool {
    let total: usize = values.iter().map(|(_, value)| value.as_js().len()).sum();
    !values.is_empty() && total as f64 / values.len() as f64 > FREE_TEXT_AVERAGE_LENGTH
}

/// Whether the names-and-addresses model reads a field of these values: one marked for it, one of
/// free text, or one named for free text whatever its values' length.
fn is_read_by_model(values: &[(usize, JsString)], read_with_model: bool, field_path: &str) -> bool {
    read_with_model || is_free_text(values) || is_free_text_field_name(field_path)
}

/// Of a field's values the model reads, the ones it reads: different, in order, capped.
fn choose_values_for_model(values: &[(usize, JsString)]) -> Vec<JsStr<'_>> {
    let mut chosen: Vec<JsStr<'_>> = Vec::new();
    let mut seen: HashSet<JsStr<'_>> = HashSet::new();
    let mut characters = 0;
    for (_, value) in values {
        let value = value.as_js();
        if seen.contains(&value) {
            continue;
        }
        if chosen.len() >= MODEL_MAX_VALUES_PER_FIELD
            || (!chosen.is_empty() && characters + value.len() > MODEL_MAX_CHARACTERS_PER_FIELD)
        {
            break;
        }
        seen.insert(value);
        chosen.push(value);
        characters += value.len();
    }
    chosen
}

/// The values of a field the names-and-addresses model reads, when it reads the field at all
/// (`getValuesForModel`): its different values, in order, within [`MODEL_MAX_VALUES_PER_FIELD`] and
/// [`MODEL_MAX_CHARACTERS_PER_FIELD`]. What it finds in them is handed back as
/// [`FieldOptions::recognitions`].
pub fn values_for_model(
    field_path: &str,
    raw_values: &[FieldValue],
    read_with_model: bool,
) -> Vec<String> {
    let values = read_scannable_values(raw_values);
    if !is_read_by_model(&values, read_with_model, field_path) {
        return Vec::new();
    }
    choose_values_for_model(&values)
        .into_iter()
        .map(|value| value.to_string())
        .collect()
}

fn confidence_for_ratio(ratio: f64, name_hinted: bool) -> DataConfidence {
    match (ratio, name_hinted) {
        (ratio, _) if ratio >= 0.6 => DataConfidence::High,
        (ratio, true) if ratio >= 0.25 => DataConfidence::High,
        (ratio, false) if ratio >= 0.25 => DataConfidence::Medium,
        (_, true) => DataConfidence::Medium,
        (_, false) => DataConfidence::Low,
    }
}

/// The types values held, how many values each, and where the first of those are.
struct MatchedValues {
    by_type: HashMap<String, (usize, Vec<usize>)>,
    max_indexes: usize,
}

impl MatchedValues {
    fn note(&mut self, data_type_id: &str, raw_index: usize) {
        let (count, indexes) = self.by_type.entry(data_type_id.to_string()).or_default();
        *count += 1;
        if indexes.len() < self.max_indexes {
            indexes.push(raw_index);
        }
    }

    fn count(&self, data_type_id: &str) -> usize {
        self.by_type
            .get(data_type_id)
            .map_or(0, |(count, _)| *count)
    }

    /// The indexes asked for, none when none were.
    fn indexes(&mut self, data_type_id: &str) -> Option<Vec<usize>> {
        (self.max_indexes > 0).then(|| {
            self.by_type
                .get_mut(data_type_id)
                .map(|(_, indexes)| std::mem::take(indexes))
                .unwrap_or_default()
        })
    }
}

/// What a field holds (`classifyField`): one finding a data type, the values' first.
pub fn classify_field(
    field_path: &str,
    raw_values: &[FieldValue],
    scanner: &Scanner,
) -> Vec<FieldClassification> {
    classify_field_with(field_path, raw_values, scanner, &FieldOptions::default())
}

/// What a field holds, with what else is asked of it.
pub fn classify_field_with(
    field_path: &str,
    raw_values: &[FieldValue],
    scanner: &Scanner,
    options: &FieldOptions<'_>,
) -> Vec<FieldClassification> {
    let values = read_scannable_values(raw_values);
    if values.is_empty() {
        return Vec::new();
    }
    // What the model found in this field's values, when it reads the field, and the values it
    // reads: no others are looked up.
    let recognitions = options
        .recognitions
        .filter(|_| is_read_by_model(&values, options.read_with_model, field_path));
    let values_for_model: HashSet<JsStr<'_>> = recognitions
        .map(|_| choose_values_for_model(&values).into_iter().collect())
        .unwrap_or_default();
    // By type, the highest confidence a match earned alone: one the model found, or one a URL's
    // query parameter named for it.
    let mut earned_alone: HashMap<String, DataConfidence> = HashMap::new();
    let mut matched = MatchedValues {
        by_type: HashMap::new(),
        max_indexes: options.max_matched_value_indexes,
    };
    let path = JsString::from(field_path);
    let mut hinted = hinted_data_type_ids(path.as_js(), scanner.extra_hints());
    hinted.retain(|id| !scanner.is_disabled(id));
    let is_free_text = is_free_text(&values);
    // Detectors of hinted types that can judge a whole value by its shape, of those the scan runs.
    let shape_detectors: Vec<&DataTypeDetector> = hinted
        .iter()
        .flat_map(|id| {
            scanner.detectors().filter(move |detector| {
                detector.data_type_id() == id && detector.field_value_pattern().is_some()
            })
        })
        .collect();
    let mut tallies = FindingTally::new();

    for (raw_index, value) in &values {
        let value = value.as_js();
        let recognized = recognitions
            .filter(|_| values_for_model.contains(&value))
            .and_then(|recognitions| recognitions.recognized_in(&value.to_string()))
            .unwrap_or_default();
        let matches = find_in(
            value,
            scanner,
            &TextScanOptions {
                hinted_data_type_ids: &hinted,
                recognized,
            },
        );
        // Types with a real match in the value, which its ratio counts, and types the value was
        // counted for at all, test values too: once is enough.
        let mut types_in_value: Vec<&str> = Vec::new();
        let mut types_counted: Vec<&str> = Vec::new();
        for found in &matches {
            let id = found.data_type_id.as_str();
            tallies.of(id).count(
                JsString::from(found.normalized.as_str()).as_js(),
                value.slice(found.start, found.end),
                &FoundValue {
                    normalized: &found.normalized,
                    confidence: found.confidence,
                    is_test_value: found.is_test_value,
                    raw: "",
                    is_from_model: found.is_from_model,
                    is_from_context: found.is_from_context,
                },
            );
            types_counted.push(id);
            if found.is_test_value {
                continue;
            }
            if found.is_from_model || found.is_from_field_name {
                earned_alone
                    .entry(id.to_string())
                    .and_modify(|known| *known = known.higher(found.confidence))
                    .or_insert(found.confidence);
            }
            if !types_in_value.contains(&id) {
                types_in_value.push(id);
            }
        }
        for detector in shape_detectors.iter().filter(|_| !is_free_text) {
            let id = detector.data_type_id();
            if types_counted.contains(&id) {
                continue;
            }
            let Some(normalized) = detector.field_shape(value) else {
                continue;
            };
            let is_test_value = detector.is_test_value(normalized.as_js());
            tallies.of(id).count(
                normalized.as_js(),
                value,
                &FoundValue {
                    normalized: "",
                    confidence: DataConfidence::Medium,
                    is_test_value,
                    raw: "",
                    is_from_model: false,
                    // Of its type by the field's name alone, and its shape.
                    is_from_context: true,
                },
            );
            types_counted.push(id);
            if !is_test_value {
                types_in_value.push(id);
            }
        }
        for id in types_in_value {
            matched.note(id, *raw_index);
        }
    }

    let mut results: Vec<FieldClassification> = Vec::new();
    for tally in tallies.all() {
        let id = tally.data_type_id();
        let mut found = tally.to_json();
        let values_with_match = matched.count(id);
        let match_ratio = values_with_match as f64 / values.len() as f64;
        let name_hinted = hinted.iter().any(|hint| hint == id);
        if !is_free_text && found.match_count > 0 {
            found.confidence = confidence_for_ratio(match_ratio, name_hinted);
        }
        // A name or an address the model found in a log body keeps what it earned on its own, as in
        // free text: one in five hundred short log lines is still a person's name. So does one a
        // URL's query parameter names.
        if let Some(earned) = earned_alone.get(id) {
            found.confidence = found.confidence.higher(*earned);
        }
        results.push(FieldClassification {
            match_ratio,
            value_count: values.len(),
            values_with_match,
            is_free_text,
            name_hinted,
            found_by_name: false,
            found_by_model: tally.model_match_count() > 0,
            found_by_context: tally.context_match_count() > 0,
            matched_value_indexes: matched.indexes(id),
            found,
        });
    }
    for id in &hinted {
        if tallies.get(id).is_none() {
            results.extend(classify_by_name(id, &values, is_free_text, &mut matched));
        }
    }
    results
}

/// A type found from names alone, for a field named for it.
fn classify_by_name(
    data_type_id: &str,
    values: &[(usize, JsString)],
    is_free_text: bool,
    matched: &mut MatchedValues,
) -> Option<FieldClassification> {
    built_in_data_type(data_type_id).filter(|info| info.is_found_by_name)?;
    let shape = NAME_VALUE_SHAPES
        .iter()
        .find(|(id, _)| *id == data_type_id)
        .map(|(_, shape)| shape);
    let mut samples: Vec<JsString> = Vec::new();
    for (raw_index, value) in values {
        if shape.is_some_and(|shape| !shape.is_match(value.as_js())) {
            continue;
        }
        matched.note(data_type_id, *raw_index);
        if samples.len() < MAX_NAME_FOUND_SAMPLES {
            let masked = mask(data_type_id, value.as_js());
            if !samples.contains(&masked) {
                samples.push(masked);
            }
        }
    }
    let plausible = matched.count(data_type_id);
    if plausible == 0 {
        return None;
    }
    let match_ratio = plausible as f64 / values.len() as f64;
    let distinct: HashSet<JsStr<'_>> = values.iter().map(|(_, value)| value.as_js()).collect();
    Some(FieldClassification {
        found: DataTypeTallyJson {
            data_type_id: data_type_id.to_string(),
            match_count: u64::try_from(plausible).unwrap_or(u64::MAX),
            test_value_count: 0,
            confidence: if shape.is_some() && match_ratio >= 0.6 {
                DataConfidence::High
            } else {
                DataConfidence::Medium
            },
            masked_samples: samples.iter().map(ToString::to_string).collect(),
            distinct_values: u64::try_from(distinct.len()).unwrap_or(u64::MAX),
            distinct_values_capped: false,
        },
        match_ratio,
        value_count: values.len(),
        values_with_match: plausible,
        is_free_text,
        name_hinted: true,
        found_by_name: true,
        found_by_model: false,
        found_by_context: false,
        matched_value_indexes: matched.indexes(data_type_id),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recognized_entity::RecognizedDataType;
    use crate::text_scanner::ScannerOptions;

    fn values(texts: &[&str]) -> Vec<FieldValue> {
        texts.iter().map(|text| FieldValue::from(*text)).collect()
    }

    fn summary(found: &[FieldClassification]) -> Vec<(&str, DataConfidence, usize)> {
        found
            .iter()
            .map(|found| {
                (
                    found.found.data_type_id.as_str(),
                    found.found.confidence,
                    found.values_with_match,
                )
            })
            .collect()
    }

    #[test]
    fn a_fields_values_prove_its_type_and_its_name_agrees() {
        let scanner = Scanner::built_in();
        let emails = values(&["ann@acme.io", "bob@acme.io", "n/a", "cy@acme.io"]);
        let found = classify_field("owner", &emails, scanner);
        assert_eq!(
            summary(&found),
            [("email-address", DataConfidence::High, 3)]
        );
        assert!(!found[0].name_hinted && found[0].matched_value_indexes.is_none());
        let few = values(&["ann@acme.io", "x", "y", "z", "w"]);
        assert_eq!(
            summary(&classify_field("owner", &few, scanner)),
            [("email-address", DataConfidence::Low, 1)]
        );
        assert_eq!(
            summary(&classify_field("email", &few, scanner)),
            [("email-address", DataConfidence::Medium, 1)]
        );
        assert!(classify_field("email", &[FieldValue::Null], scanner).is_empty());
    }

    #[test]
    fn a_value_under_its_types_name_counts_by_its_shape() {
        let found = classify_field_with(
            "payment.cvv",
            &values(&["123", "", "4567", "n/a"]),
            Scanner::built_in(),
            &FieldOptions {
                max_matched_value_indexes: 5,
                ..FieldOptions::default()
            },
        );
        assert_eq!(
            summary(&found),
            [("card-verification-code", DataConfidence::High, 2)]
        );
        assert!(found[0].found_by_context);
        assert_eq!(found[0].matched_value_indexes, Some(vec![0, 2]));
    }

    #[test]
    fn a_type_no_value_tells_is_found_by_the_fields_name() {
        let found = classify_field(
            "customer.first_name",
            &values(&["Ada", "Grace", "Ada", "12"]),
            Scanner::built_in(),
        );
        assert_eq!(summary(&found), [("person-name", DataConfidence::High, 3)]);
        assert!(found[0].found_by_name);
        assert_eq!(found[0].found.masked_samples, ["A****", "G****"]);
        assert_eq!(found[0].found.distinct_values, 3);
        let disabled = Scanner::new(ScannerOptions {
            disabled_data_type_ids: HashSet::from(["person-name".to_string()]),
            ..ScannerOptions::default()
        });
        assert!(classify_field("first_name", &values(&["Ada"]), &disabled).is_empty());
    }

    #[test]
    fn what_the_model_found_is_judged_as_any_match() {
        let text = "Called Jonas Becker about the late invoice";
        let recognitions: HashMap<String, Vec<RecognizedEntity>> = HashMap::from([(
            text.to_string(),
            vec![RecognizedEntity {
                data_type: RecognizedDataType::PersonName,
                start: 7,
                end: 19,
                score: 0.9,
            }],
        )]);
        let with = |path: &str| {
            classify_field_with(
                path,
                &values(&[text, "nothing", "more"]),
                Scanner::built_in(),
                &FieldOptions {
                    recognitions: Some(&recognitions),
                    ..FieldOptions::default()
                },
            )
        };
        let found = with("ticket.note");
        assert_eq!(
            summary(&found),
            [("person-name", DataConfidence::Medium, 1)]
        );
        assert!(found[0].found_by_model);
        assert_eq!(found[0].found.masked_samples, ["J****"]);
        // A field the model does not read.
        assert!(with("ticket.title").is_empty());
        assert_eq!(
            values_for_model("note", &values(&["a", "a", "b"]), false),
            ["a", "b"]
        );
        assert!(values_for_model("title", &values(&["a"]), false).is_empty());
        let opts = FieldOptions::default();
        assert!(format!("{opts:?}").contains("FieldOptions"));
        let serialized = serde_json::to_string(&found[0]);
        assert!(serialized.is_ok());
        assert!(serialized.is_ok_and(|s| !s.contains("foundByContext")));
    }
}
