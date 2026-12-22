//! What an object holds: its text read by each reader - CSV and TSV, JSON whole or cut short, JSON
//! lines, key-value files, YAML, markup - its free text classified, and whole objects of every
//! format, compressed or not, from their bytes.

use crate::fields::row_of;
use crate::small::as_node_counts;
use crate::{expect_none_differ, fixture, is_yes, js, list, number, text};
use ou_data_classifier::content_classifier::{
    classify_content, classify_free_text, gunzip_bounded, ContentScan, FreeTextClassification,
};
use ou_data_classifier::content_fields::holds_sensitive_value;
use ou_data_classifier::field_value::FieldValue;
use ou_data_classifier::fingerprint::FingerprintAccumulator;
use ou_data_classifier::js::{number_to_string, JsString};
use ou_data_classifier::markup::replace_html_markup;
use ou_data_classifier::text_readers::{
    markup_to_text, read_delimited, read_json, read_json_lines, read_key_value, read_yaml,
    walk_json_prefix, StructuredRead,
};
use ou_data_classifier::Scanner;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn content() -> Value {
    fixture("content.json")
}

/// A case's input: a text, or the recipe a long one is made by - a start, then a unit as many
/// times as it says.
fn input_of(value: &Value) -> String {
    match value.as_array().map(Vec::as_slice) {
        Some([kind, start, unit, times]) if text(kind) == "repeat" => {
            format!("{}{}", text(start), text(unit).repeat(number(times)))
        }
        _ => text(value).to_string(),
    }
}

/// A value as the fixture holds it: as JSON writes it.
fn value_of(value: &FieldValue) -> Value {
    match value {
        FieldValue::Null => Value::Null,
        FieldValue::Bool(value) => json!(value),
        FieldValue::Number(number) => as_node_counts(json!(number)),
        FieldValue::Text(text) => json!(text.to_string()),
        other => json!(format!("{other:?}")),
    }
}

/// A value as one text: "s" and a text, or a number, true, false or null as JSON writes it.
fn canonical_value(value: &FieldValue) -> String {
    match value {
        FieldValue::Null => "null".to_string(),
        FieldValue::Bool(value) => value.to_string(),
        FieldValue::Number(number) => number_to_string(*number),
        FieldValue::Text(text) => format!("s{text}"),
        other => format!("{other:?}"),
    }
}

/// What a reader read, as the fixture holds it: its fields - or, for many of them, the digest of
/// them all and how many there are - its records, its leftover text and whether it read at all.
fn read_of(read: &StructuredRead) -> Value {
    let fields = read.collector.fields();
    let whole: Vec<Value> = fields
        .iter()
        .map(|field| {
            let values: Vec<Value> = field.values.iter().map(value_of).collect();
            json!([field.path.to_string(), values])
        })
        .collect();
    let kept = if json!(whole).to_string().len() > 1500 {
        let canonical: Vec<String> = fields
            .iter()
            .map(|field| {
                let values: Vec<String> = field.values.iter().map(canonical_value).collect();
                format!("{}\u{1}{}", field.path, values.join("\u{2}"))
            })
            .collect();
        let digest: String = Sha256::digest(canonical.join("\u{3}"))
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        json!({ "sha": digest, "fields": fields.len() })
    } else {
        json!(whole)
    };
    json!([
        kept,
        read.records,
        read.leftover_text.to_string(),
        u8::from(read.is_structured)
    ])
}

/// A scan's fingerprints, each told by the digest of its numbers.
fn prints_of(fingerprints: &FingerprintAccumulator) -> Value {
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
    json!(prints)
}

fn bytes_of(hex: &str) -> Vec<u8> {
    (0..hex.len() / 2)
        .filter_map(|at| u8::from_str_radix(hex.get(at * 2..at * 2 + 2)?, 16).ok())
        .collect()
}

#[test]
fn each_reader_reads_a_text_as_node_reads_it() {
    let fixture = content();
    let is_sensitive = |value: ou_data_classifier::js::JsStr<'_>| {
        holds_sensitive_value(&value.to_string(), Scanner::built_in())
    };
    let mut different = Vec::new();
    for case in list(&fixture["readers"]) {
        let input = JsString::from(input_of(&case[1]));
        let input = input.as_js();
        let is_truncated = is_yes(&case[2]);
        let read = match text(&case[0]) {
            "delimited" => {
                let delimiter = text(&case[3]).encode_utf16().next().unwrap_or(0x2c);
                read_delimited(input, delimiter, is_truncated, is_sensitive)
            }
            "json" => read_json(input, is_truncated, is_yes(&case[3])),
            "jsonLines" => read_json_lines(input, is_truncated),
            "keyValue" => read_key_value(input, is_truncated),
            "yaml" => read_yaml(input, is_truncated),
            _ => StructuredRead::default(),
        };
        let found = read_of(&read);
        if found != case[4] {
            different.push(format!(
                "{} {} {}\n   found {found}\n   node  {}",
                case[0], case[1], case[2], case[4]
            ));
        }
    }
    expect_none_differ("readers", list(&fixture["readers"]).len(), &different);
}

#[test]
fn json_cut_short_is_walked_as_node_walks_it() {
    let fixture = content();
    let mut different = Vec::new();
    for case in list(&fixture["walks"]) {
        let mut seen = Vec::new();
        let walked = walk_json_prefix(
            js(&case[0]).as_js(),
            |path, value| seen.push(json!([path.to_string(), value_of(&value)])),
            3,
        );
        let found = json!([case[0], seen, walked.records, u8::from(walked.reached_end)]);
        if found != *case {
            different.push(format!("found {found}\nnode  {case}"));
        }
    }
    expect_none_differ("walks", list(&fixture["walks"]).len(), &different);
}

#[test]
fn markup_is_read_as_node_reads_it() {
    let fixture = content();
    let mut different = Vec::new();
    for case in list(&fixture["markups"]) {
        let markup = js(&case[0]);
        let markup = markup.as_js();
        let found = json!([
            case[0],
            markup_to_text(markup, false).to_string(),
            markup_to_text(markup, true).to_string(),
            replace_html_markup(markup, &|_| JsString::new(), true).to_string(),
            replace_html_markup(
                markup,
                &|written| JsString::from(format!("[{}]", written.len())),
                false
            )
            .to_string(),
        ]);
        if found != *case {
            different.push(format!("found {found}\nnode  {case}"));
        }
    }
    expect_none_differ("markup", list(&fixture["markups"]).len(), &different);
}

#[test]
fn free_text_is_classified_as_node_classifies_it() {
    let fixture = content();
    let scan = ContentScan::new(Scanner::built_in());
    let mut different = Vec::new();
    for case in list(&fixture["free"]) {
        let mut fingerprints = FingerprintAccumulator::new("key");
        let FreeTextClassification {
            classifications,
            lines,
            lines_with_sensitive,
        } = classify_free_text(text(&case[0]), &scan, &mut fingerprints);
        let rows: Vec<Value> = classifications.iter().map(row_of).collect();
        let found = json!([
            case[0],
            rows,
            lines,
            lines_with_sensitive,
            prints_of(&fingerprints)
        ]);
        if found != *case {
            different.push(format!("found {found}\nnode  {case}"));
        }
    }
    expect_none_differ("free text", list(&fixture["free"]).len(), &different);
}

#[test]
fn an_object_holds_what_node_finds_in_it() {
    let fixture = content();
    let scan = ContentScan::new(Scanner::built_in());
    let mut different = Vec::new();
    for case in list(&fixture["objects"]) {
        let bytes = match case[1].as_str() {
            Some(written) => written.as_bytes().to_vec(),
            None => bytes_of(text(&case[2])),
        };
        let mut fingerprints = FingerprintAccumulator::new("key");
        let found = classify_content(
            text(&case[0]),
            &bytes,
            is_yes(&case[3]),
            &scan,
            &mut fingerprints,
        );
        let locations: Vec<Value> = found
            .locations
            .iter()
            .map(|location| {
                let rows: Vec<Value> = location.classifications.iter().map(row_of).collect();
                json!([location.location, location.location_kind.as_str(), rows])
            })
            .collect();
        let row = as_node_counts(json!([
            case[0],
            case[1],
            case[2],
            case[3],
            found.format.as_str(),
            locations,
            found.record_count,
            found.records_with_sensitive,
            found.plaintext_password_fields,
            found.warnings,
            found.unplaced_fields,
            found.shadow_counts,
            prints_of(&fingerprints),
        ]));
        if row != *case {
            different.push(format!(
                "{} {}\n   found {}\n   node  {}",
                case[0],
                case[3],
                json!(row.as_array().map(|row| row.get(4..)).unwrap_or_default()),
                json!(case.as_array().map(|row| row.get(4..)).unwrap_or_default())
            ));
        }
    }
    expect_none_differ("objects", list(&fixture["objects"]).len(), &different);
}

#[test]
fn gzip_is_inflated_within_its_bound_as_node_inflates_it() {
    let fixture = content();
    let mut cases = 0;
    let mut different = Vec::new();
    for case in list(&fixture["inflations"]) {
        let bytes = bytes_of(text(&case[0]));
        for bound in list(&case[1]) {
            cases += 1;
            let found = match gunzip_bounded(&bytes, number(&bound[0])) {
                Some((data, is_partial)) => {
                    let digest: String = Sha256::digest(&data)
                        .iter()
                        .take(8)
                        .map(|byte| format!("{byte:02x}"))
                        .collect();
                    json!([bound[0], data.len(), digest, u8::from(is_partial)])
                }
                None => json!([bound[0], -1, "", 0]),
            };
            if found != *bound {
                different.push(format!("found {found}\nnode  {bound}"));
            }
        }
    }
    expect_none_differ("inflations", cases, &different);
}
