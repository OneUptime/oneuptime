//! What fields hold.

use crate::{expect_none_differ, fixture, is_yes, list, number, scan::recognized, text, texts};
use ou_data_classifier::data_confidence::DataConfidence;
use ou_data_classifier::detectors::built_in_detectors;
use ou_data_classifier::field_classifier::{
    classify_field_with, values_for_model, FieldClassification, FieldOptions,
};
use ou_data_classifier::field_name_hints::NameHints;
use ou_data_classifier::recognized_entity::RecognizedEntity;
use ou_data_classifier::{FieldValue, Scanner, ScannerOptions};
use serde_json::{json, Value};
use std::collections::HashMap;

/// A finding as the fixture holds one: its type, its matches, its test values, its confidence and
/// what it was found by, its samples, its distinct values, the values that held it and where.
pub(crate) fn row_of(found: &FieldClassification) -> Value {
    let confidence = match found.found.confidence {
        DataConfidence::High => "H",
        DataConfidence::Medium => "M",
        DataConfidence::Low => "L",
    };
    let flags: String = [
        (true, confidence),
        (found.is_free_text, "F"),
        (found.name_hinted, "H"),
        (found.found_by_name, "N"),
        (found.found_by_model, "A"),
        (found.found_by_context, "C"),
        (found.found.distinct_values_capped, "+"),
    ]
    .iter()
    .filter(|(is_set, _)| *is_set)
    .map(|(_, flag)| *flag)
    .collect();
    let mut row = vec![
        json!(found.found.data_type_id),
        json!(found.found.match_count),
        json!(found.found.test_value_count),
        json!(flags),
        json!(found.found.masked_samples),
        json!(found.found.distinct_values),
        json!(found.values_with_match),
    ];
    row.extend(
        found
            .matched_value_indexes
            .as_ref()
            .map(|indexes| json!(indexes)),
    );
    Value::Array(row)
}

/// Values as Node parsed them from JSON.
pub(crate) fn values_of(values: &Value) -> Vec<FieldValue> {
    list(values).iter().map(FieldValue::from).collect()
}

#[test]
fn a_field_holds_what_node_finds_in_it() {
    let expected = fixture("fields.json");
    let mut different = Vec::new();
    for case in list(&expected) {
        let options = &case[4];
        let scanner = Scanner::new(ScannerOptions {
            detectors: options.get("x").map(|places| {
                list(places)
                    .iter()
                    .filter_map(|place| built_in_detectors().get(number(place)).cloned())
                    .collect()
            }),
            disabled_data_type_ids: texts(&options["d"]).into_iter().collect(),
            allowed_values: texts(&options["a"]).into_iter().collect(),
            extra_hints: list(&options["e"])
                .iter()
                .map(|extra| NameHints {
                    data_type_id: text(&extra[0]).to_string(),
                    hints: texts(&extra[1]),
                })
                .collect(),
            ..ScannerOptions::default()
        });
        let recognitions: HashMap<String, Vec<RecognizedEntity>> = list(&options["r"])
            .iter()
            .map(|row| (text(&row[0]).to_string(), recognized(&row[1])))
            .collect();
        let found = classify_field_with(
            text(&case[0]),
            &values_of(&case[1]),
            &scanner,
            &FieldOptions {
                max_matched_value_indexes: options.get("i").map_or(0, number),
                recognitions: options.get("r").map(|_| &recognitions as _),
                read_with_model: options.get("w").is_some_and(is_yes),
            },
        );
        let rows = Value::Array(found.iter().map(row_of).collect());
        let value_count = found.first().map_or(0, |found| found.value_count);
        let has_ratios = found.iter().all(|found| {
            found.match_ratio == found.values_with_match as f64 / found.value_count as f64
        });
        if rows != case[3] || value_count != number(&case[2]) || !has_ratios {
            different.push(format!(
                "{} {} {options}\n   found {rows}\n   node  {}",
                case[0], case[1], case[3]
            ));
        }
    }
    expect_none_differ("fields", list(&expected).len(), &different);
}

/// The values a case names by how many there are: too many to write out.
fn long_values(name: &str) -> Vec<FieldValue> {
    let sentence = "The customer wrote to say that the parcel was late again and that nobody answered the telephone all week. ";
    match name {
        "title3" => vec![
            FieldValue::from(sentence),
            FieldValue::from(format!("{sentence}x")),
            FieldValue::from(sentence),
        ],
        "log130" => (0..130)
            .map(|line| FieldValue::from(format!("line {line}")))
            .collect(),
        "log3" => ["x", "y", "z"]
            .map(|letter| FieldValue::from(letter.repeat(16_000)))
            .to_vec(),
        _ => Vec::new(),
    }
}

#[test]
fn a_field_hands_the_model_the_values_node_does() {
    for case in list(&fixture("model_values.json")) {
        let values = match &case[1] {
            Value::String(name) => long_values(name),
            values => values_of(values),
        };
        let chosen = values_for_model(text(&case[0]), &values, is_yes(&case[2]));
        let characters: usize = chosen
            .iter()
            .map(|value| value.encode_utf16().count())
            .sum();
        assert_eq!(
            (chosen.len(), characters),
            (number(&case[3]), number(&case[4])),
            "{}",
            case[0]
        );
    }
}
