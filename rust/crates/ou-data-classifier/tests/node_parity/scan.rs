//! The detectors, their patterns, and what a text holds.

use crate::{expect_none_differ, fixture, is_yes, js, list, number, text, texts};
use ou_data_classifier::data_confidence::DataConfidence;
use ou_data_classifier::detector::DataTypeDetector;
use ou_data_classifier::detectors::built_in_detectors;
use ou_data_classifier::js::JsString;
use ou_data_classifier::recognized_entity::{RecognizedDataType, RecognizedEntity};
use ou_data_classifier::text_scanner::{
    find_sensitive_values_with, Scanner, ScannerOptions, TextMatch, TextScanOptions,
};
use serde_json::{json, Value};

/// A detector as the fixture holds one.
fn definition(detector: &DataTypeDetector) -> Value {
    let (source, flags) = detector.pattern();
    let (before, after) = detector.context_reach();
    let needs = detector.needs();
    let bits: String = [
        needs.percent_encoded,
        needs.digits_of_every_script,
        needs.plus_as_space,
        needs.fullwidth_forms,
        needs.fullwidth_letters,
        needs.plus_as_its_own,
        needs.takes_what_is_glued_to_an_escape,
    ]
    .iter()
    .map(|need| if *need { '1' } else { '0' })
    .collect();
    json!([
        detector.data_type_id(),
        source,
        flags,
        detector.value_group(),
        detector.keywords().join("|"),
        detector.negative_keywords().join("|"),
        detector.requires_context(),
        detector.confidence_without_context().as_str(),
        detector.specificity(),
        before,
        after,
        detector.field_value_pattern().map(|(source, _)| source),
        bits,
    ])
}

#[test]
fn every_detector_is_nodes_in_its_order() {
    let expected = fixture("detectors.json");
    assert_eq!(list(&expected).len(), built_in_detectors().len());
    for (expected, detector) in list(&expected).iter().zip(built_in_detectors()) {
        assert_eq!(&definition(detector), expected);
    }
}

#[test]
fn every_pattern_matches_where_nodes_does() {
    let expected = fixture("patterns.json");
    let mut cases = 0;
    let mut different = Vec::new();
    for (index, (rows, detector)) in list(&expected).iter().zip(built_in_detectors()).enumerate() {
        for row in list(rows) {
            cases += 1;
            let written = js(&row[0]);
            let expected: Vec<(usize, usize)> = list(&row[1])
                .iter()
                .map(|range| (number(&range[0]), number(&range[1])))
                .collect();
            let found = detector.candidates_in(written.as_js());
            if found != expected {
                different.push(format!(
                    "{index} {} in {}: {found:?}, not {expected:?}",
                    detector.data_type_id(),
                    row[0]
                ));
            }
        }
    }
    expect_none_differ("patterns", cases, &different);
}

/// A match as the fixture holds one: its type, where it is, its confidence and what it was found by,
/// and its normalized value where that is not the text itself.
pub(crate) fn row_of(written: &JsString, found: &TextMatch) -> Value {
    let confidence = match found.confidence {
        DataConfidence::High => "H",
        DataConfidence::Medium => "M",
        DataConfidence::Low => "L",
    };
    let flags: String = [
        (true, confidence),
        (found.is_test_value, "T"),
        (found.is_from_model, "A"),
        (found.is_from_field_name, "N"),
        (found.is_from_context, "C"),
    ]
    .iter()
    .filter(|(is_set, _)| *is_set)
    .map(|(_, flag)| *flag)
    .collect();
    let mut row = vec![
        json!(found.data_type_id),
        json!(found.start),
        json!(found.end),
        json!(flags),
    ];
    let raw = written.as_js().slice(found.start, found.end).to_string();
    if raw != found.normalized {
        row.push(json!(found.normalized));
    }
    Value::Array(row)
}

/// What a case asks of the scan: the detectors by their place, the types turned off, the values
/// allowed, and whether a URL's names are read.
fn scanner_of(options: &Value) -> Scanner {
    let detectors = options.get("x").map(|places| {
        list(places)
            .iter()
            .filter_map(|place| built_in_detectors().get(number(place)).cloned())
            .collect()
    });
    Scanner::new(ScannerOptions {
        detectors,
        disabled_data_type_ids: texts(&options["d"]).into_iter().collect(),
        allowed_values: texts(&options["a"]).into_iter().collect(),
        reads_query_string_names: options.get("n").map(is_yes),
        ..ScannerOptions::default()
    })
}

pub(crate) fn recognized(rows: &Value) -> Vec<RecognizedEntity> {
    list(rows)
        .iter()
        .map(|row| RecognizedEntity {
            data_type: if text(&row[0]) == "person-name" {
                RecognizedDataType::PersonName
            } else {
                RecognizedDataType::PostalAddress
            },
            start: number(&row[1]),
            end: number(&row[2]),
            score: row[3].as_f64().unwrap_or_default(),
        })
        .collect()
}

#[test]
fn a_text_holds_what_node_finds_in_it() {
    let expected = fixture("scan.json");
    let mut different = Vec::new();
    for case in list(&expected) {
        let options = &case[2];
        let scanner = if options.is_null() {
            Scanner::built_in().clone()
        } else {
            scanner_of(options)
        };
        let found = find_sensitive_values_with(
            text(&case[0]),
            &scanner,
            &TextScanOptions {
                hinted_data_type_ids: &texts(&options["h"]),
                recognized: &recognized(&options["r"]),
            },
        );
        let written = js(&case[0]);
        let rows = Value::Array(found.iter().map(|found| row_of(&written, found)).collect());
        if rows != case[1] {
            different.push(format!(
                "{} {options}\n   found {rows}\n   node  {}",
                case[0], case[1]
            ));
        }
    }
    expect_none_differ("scan", list(&expected).len(), &different);
}
