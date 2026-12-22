//! What the fields of records hold, with a project's own types, the model's findings, the scan's
//! fingerprints and the drafts it runs in shadow.

use crate::fields::{row_of as field_row_of, values_of};
use crate::scan::{recognized, row_of as match_row_of};
use crate::small::as_node_counts;
use crate::{expect_none_differ, fixture, is_yes, js, list, number, text, texts};
use ou_data_classifier::content_fields::{
    classify_collected_fields, DataStoreLocationKind, FieldsScan,
};
use ou_data_classifier::custom_data_type_detector::{
    compile_custom_data_type, custom_data_type_id, CandidateFinder, CustomDataTypeDefinition,
    CustomDataTypeValidator,
};
use ou_data_classifier::detector::DataTypeDetector;
use ou_data_classifier::field_classifier::ModelRecognitions;
use ou_data_classifier::field_collector::CollectedField;
use ou_data_classifier::field_name_hints::NameHints;
use ou_data_classifier::fingerprint::FingerprintAccumulator;
use ou_data_classifier::js::JsString;
use ou_data_classifier::recognized_entity::RecognizedEntity;
use ou_data_classifier::regexp::Regex;
use ou_data_classifier::shadow_count::{
    compile_shadow_detectors, merge_shadow_counts, read_shadow_counts, ShadowCounts, ShadowDraft,
};
use ou_data_classifier::{find_sensitive_values, Scanner, ScannerOptions};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;

/// Finds a project's own pattern with the crate's matcher, which reads JavaScript's syntax as Node's
/// linear one does; the server passes its own in.
fn finder(source: &str, flags: &str) -> Option<Arc<dyn CandidateFinder>> {
    let pattern = Regex::new(source, flags).ok()?;
    Some(Arc::new(move |text: &str| {
        // Where each UTF-16 position is among the text's bytes.
        let mut places: Vec<usize> = Vec::new();
        for (at, character) in text.char_indices() {
            places.extend(std::iter::repeat_n(at, character.len_utf16()));
        }
        places.push(text.len());
        let written = JsString::from(text);
        pattern
            .find_iter(written.as_js())
            .filter(|found| found.end > found.start)
            .map(|found| places[found.start]..places[found.end])
            .collect()
    }))
}

/// A project's own type, as a case holds one.
fn definition_of(row: &Value) -> CustomDataTypeDefinition {
    CustomDataTypeDefinition {
        data_type_id: custom_data_type_id(text(&row[0])),
        pattern: row[1].as_str().map(str::to_string),
        ignore_case: is_yes(&row[2]),
        keywords: texts(&row[3]),
        requires_keyword: is_yes(&row[4]),
        name_hints: texts(&row[5]),
        validator: CustomDataTypeValidator::read(text(&row[6])),
    }
}

#[test]
fn a_projects_own_type_is_found_as_node_finds_it() {
    let fixture = fixture("content_fields.json");
    let detectors: Vec<Option<DataTypeDetector>> = list(&fixture["types"])
        .iter()
        .map(|row| compile_custom_data_type(&definition_of(row), finder))
        .collect();
    let all = Scanner::new(ScannerOptions {
        custom_detectors: detectors.iter().flatten().cloned().collect(),
        ..ScannerOptions::default()
    });
    let mut different = Vec::new();
    for case in list(&fixture["custom"]) {
        // The place of the one type the case runs, or every detector with the project's after them.
        let scanner = match detectors.get(number(&case[1])) {
            None => all.clone(),
            Some(detector) => Scanner::new(ScannerOptions {
                detectors: Some(detector.iter().cloned().collect()),
                ..ScannerOptions::default()
            }),
        };
        let written = js(&case[0]);
        let found: Vec<Value> = find_sensitive_values(text(&case[0]), &scanner)
            .iter()
            .map(|found| match_row_of(&written, found))
            .collect();
        if json!(found) != case[2] {
            different.push(format!("{case}\n   found {}", json!(found)));
        }
    }
    expect_none_differ("custom types", list(&fixture["custom"]).len(), &different);
}

#[test]
fn the_fields_of_records_hold_what_node_finds_in_them() {
    let fixture = fixture("content_fields.json");
    let types: Vec<CustomDataTypeDefinition> =
        list(&fixture["types"]).iter().map(definition_of).collect();
    let drafts: Vec<ShadowDraft> = list(&fixture["drafts"])
        .iter()
        .map(|row| ShadowDraft {
            key: text(&row[0]).to_string(),
            definition: types.get(number(&row[1])).cloned().unwrap_or_default(),
        })
        .collect();
    let mut different = Vec::new();
    for case in list(&fixture["cases"]) {
        let options = &case[1];
        let own: Vec<&CustomDataTypeDefinition> = list(&options["c"])
            .iter()
            .filter_map(|place| types.get(number(place)))
            .collect();
        let scanner = Scanner::new(ScannerOptions {
            custom_detectors: own
                .iter()
                .filter_map(|definition| compile_custom_data_type(definition, finder))
                .collect(),
            disabled_data_type_ids: texts(&options["d"]).into_iter().collect(),
            allowed_values: texts(&options["a"]).into_iter().collect(),
            extra_hints: own
                .iter()
                .filter(|definition| !definition.name_hints.is_empty())
                .map(|definition| NameHints {
                    data_type_id: definition.data_type_id.clone(),
                    hints: definition.name_hints.clone(),
                })
                .collect(),
            ..ScannerOptions::default()
        });
        let shadow_detectors = if options.get("s").is_some() {
            let allowed = texts(&options["a"]).into_iter().collect();
            compile_shadow_detectors(&drafts, &allowed, finder)
        } else {
            Vec::new()
        };
        let recognitions: HashMap<String, Vec<RecognizedEntity>> = list(&options["r"])
            .iter()
            .map(|row| (text(&row[0]).to_string(), recognized(&row[1])))
            .collect();
        let fields: Vec<CollectedField> = list(&case[0])
            .iter()
            .map(|field| CollectedField {
                path: js(&field[0]),
                values: values_of(&field[1]),
            })
            .collect();
        let location_kind = DataStoreLocationKind::ALL
            .into_iter()
            .find(|kind| Some(kind.as_str()) == options["k"].as_str())
            .unwrap_or(DataStoreLocationKind::Field);
        let scan = FieldsScan {
            scanner: &scanner,
            location_kind,
            recognitions: options
                .get("r")
                .map(|_| &recognitions as &dyn ModelRecognitions),
            shadow_detectors: &shadow_detectors,
        };
        let mut fingerprints = FingerprintAccumulator::new("key");
        let all = classify_collected_fields(&fields, &scan, &mut fingerprints);
        assert!(all
            .locations
            .iter()
            .all(|location| location.location_kind == location_kind
                && location.sample_records.is_none()));
        let locations: Vec<Value> = all
            .locations
            .iter()
            .map(|location| {
                let found: Vec<Value> = location.classifications.iter().map(field_row_of).collect();
                json!([location.location, found])
            })
            .collect();
        // A fingerprint is told by the digest of its numbers.
        let prints: Vec<Value> = fingerprints
            .fingerprints()
            .iter()
            .map(|(data_type_id, print)| {
                let numbers: Vec<String> = print.iter().map(u16::to_string).collect();
                let digest: String = Sha256::digest(numbers.join(","))
                    .iter()
                    .take(8)
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                json!([data_type_id, digest])
            })
            .collect();
        let found = as_node_counts(json!([
            case[0],
            options,
            locations,
            all.plaintext_password_fields,
            all.sensitive_share,
            all.unplaced_fields,
            all.shadow_counts,
            prints,
        ]));
        for (part, name) in [
            (2, "locations"),
            (3, "passwords"),
            (4, "share"),
            (5, "unplaced"),
            (6, "shadow"),
            (7, "fingerprints"),
        ] {
            if found[part] != case[part] {
                different.push(format!(
                    "{name} of {} {options}\n   found {}\n   node  {}",
                    case[0], found[part], case[part]
                ));
            }
        }
    }
    expect_none_differ("content fields", list(&fixture["cases"]).len(), &different);
}

#[test]
fn a_probes_shadow_counts_are_read_and_merged_as_node_does() {
    let fixture = fixture("content_fields.json");
    let read = read_shadow_counts(&fixture["sent"], |key| key != "p2");
    assert_eq!(json!(read), fixture["read"]);
    let mut merged = ShadowCounts::new();
    for prefix in ["a / ", "a / ", ""] {
        merge_shadow_counts(&mut merged, &read, prefix);
    }
    assert_eq!(json!(merged), fixture["merged"]);
}
