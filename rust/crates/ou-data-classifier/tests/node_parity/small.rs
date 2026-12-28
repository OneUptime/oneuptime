//! The functions the scan is made of, each on its own: names, masks, tallies, paths, shapes,
//! checksums, password hashes, fingerprints and the expressions a database search narrows by.

use crate::{expect_none_differ, fixture, is_yes, js, list, number, text, texts};
use ou_data_classifier::data_confidence::DataConfidence;
use ou_data_classifier::detector_prefilter::{
    data_type_prefilter, to_re2_prefilter, MAX_PREFILTER_RE2_SIZE,
};
use ou_data_classifier::detectors::built_in_detectors;
use ou_data_classifier::field_collector::{CollectedField, FieldCollector, FieldCollectorLimits};
use ou_data_classifier::field_name_hints::{
    field_name_words, hinted_data_type_ids, split_field_name,
};
use ou_data_classifier::field_value::FieldValue;
use ou_data_classifier::finding_tally::{DataTypeTally, FoundValue};
use ou_data_classifier::fingerprint::{
    build_fingerprint, derive_fingerprint_key, estimate_overlap,
};
use ou_data_classifier::free_text_field_names::is_free_text_field_name;
use ou_data_classifier::js::JsStr;
use ou_data_classifier::json::JsonValue;
use ou_data_classifier::masking::mask_value;
use ou_data_classifier::password_hashes::{
    find_plaintext_password_fields, is_password_field_name, password_value_kind,
};
use ou_data_classifier::path_pattern::{is_gzip_name, object_extension, to_path_pattern};
use ou_data_classifier::unplaced_fields::{
    describe_unplaced_field, is_bookkeeping_field, is_value_shape, value_shape,
};
use ou_data_classifier::validators;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn small() -> Value {
    fixture("small.json")
}

/// Checks each row against what `answer` makes of it, the whole row when they differ.
fn each_is(area: &str, rows: &Value, answer: impl Fn(&Value) -> Value) {
    let mut different = Vec::new();
    for row in list(rows) {
        let found = answer(row);
        if found != *row {
            different.push(format!("found {found}\nnode  {row}"));
        }
    }
    expect_none_differ(area, list(rows).len(), &different);
}

fn yes(value: bool) -> u8 {
    u8::from(value)
}

#[test]
fn a_fields_name_is_read_as_node_reads_it() {
    each_is("names", &small()["names"], |row| {
        let name = js(&row[0]);
        let own = split_field_name(name.as_js()).join(" ");
        let words = field_name_words(name.as_js()).join(" ");
        json!([
            row[0],
            own,
            if words == own { json!(0) } else { json!(words) },
            hinted_data_type_ids(name.as_js(), &[]).join(" "),
            yes(is_free_text_field_name(text(&row[0]))),
        ])
    });
}

#[test]
fn a_value_is_masked_as_node_masks_it() {
    let small = small();
    let (types, values) = (texts(&small["maskTypes"]), texts(&small["maskValues"]));
    each_is("masks", &small["masks"], |row| {
        let data_type_id = types.get(number(&row[0])).cloned().unwrap_or_default();
        let value = values.get(number(&row[1])).cloned().unwrap_or_default();
        json!([row[0], row[1], mask_value(&data_type_id, &value)])
    });
    let mut tally = Vec::new();
    for (value, masked) in values.iter().zip(list(&small["modelMasks"])) {
        let mut found = DataTypeTally::new("person-name");
        found.add(FoundValue {
            normalized: value,
            confidence: DataConfidence::Low,
            is_test_value: false,
            raw: value,
            is_from_model: true,
            is_from_context: false,
        });
        let samples = found.to_json().masked_samples;
        if samples.first().map(String::as_str) != masked.as_str() {
            tally.push(format!("{value}: {samples:?}, not {masked}"));
        }
    }
    expect_none_differ("model masks", values.len(), &tally);
}

#[test]
fn a_path_and_a_shape_are_nodes() {
    let small = small();
    each_is("paths", &small["paths"], |row| {
        let path = text(&row[0]);
        json!([
            path,
            to_path_pattern(path),
            object_extension(path),
            yes(is_gzip_name(path))
        ])
    });
    each_is("shapes", &small["shapes"], |row| {
        let value = text(&row[0]);
        json!([value, value_shape(value), yes(is_value_shape(value))])
    });
    each_is("bookkeeping", &small["bookkeeping"], |row| {
        json!([row[0], yes(is_bookkeeping_field(text(&row[0])))])
    });
    let neighbours = texts(&small["neighbours"]);
    let neighbours: Vec<&str> = neighbours.iter().map(String::as_str).collect();
    each_is("unplaced fields", &small["unplaced"], |row| {
        let values: Vec<FieldValue> = list(&row[1]).iter().map(FieldValue::from).collect();
        let described = describe_unplaced_field(text(&row[0]), &values, &neighbours, "Column");
        json!([row[0], row[1], as_node_counts(json!(described))])
    });
}

/// Numbers as JavaScript writes them: a whole one has no ".0".
pub(crate) fn as_node_counts(value: Value) -> Value {
    match value {
        Value::Number(number) => match number.as_f64() {
            Some(float) if float.fract() == 0.0 && number.is_f64() => json!(float as i64),
            _ => Value::Number(number),
        },
        Value::Array(items) => Value::Array(items.into_iter().map(as_node_counts).collect()),
        Value::Object(entries) => Value::Object(
            entries
                .into_iter()
                .map(|(key, value)| (key, as_node_counts(value)))
                .collect(),
        ),
        value => value,
    }
}

#[test]
fn records_are_collected_as_node_collects_them() {
    each_is("collected", &small()["collected"], |row| {
        let limit = |name: &str, default: usize| row[1].get(name).map_or(default, number);
        let defaults = FieldCollectorLimits::default();
        let mut collector = FieldCollector::new(FieldCollectorLimits {
            max_fields: limit("maxFields", defaults.max_fields),
            max_values_per_field: limit("maxValuesPerField", defaults.max_values_per_field),
            max_depth: limit("maxDepth", defaults.max_depth),
            max_value_length: limit("maxValueLength", defaults.max_value_length),
        });
        for record in list(&row[0]) {
            collector.add_record(&JsonValue::from(record), "");
        }
        let fields: Vec<Value> = collector
            .fields()
            .iter()
            .map(|field| {
                let values: Vec<Value> = field
                    .values
                    .iter()
                    .map(|value| match value {
                        FieldValue::Null => Value::Null,
                        FieldValue::Bool(value) => json!(value),
                        FieldValue::Number(value) => as_node_counts(json!(value)),
                        value => json!(value.to_scannable().map(|text| text.to_string())),
                    })
                    .collect();
                json!([field.path.to_string(), values])
            })
            .collect();
        json!([row[0], row[1], collector.records(), fields])
    });
}

/// A checksum of the validators: whether a value passes it.
type Checksum = fn(JsStr<'_>) -> bool;

#[test]
fn a_checksum_holds_where_nodes_does() {
    let small = small();
    let checks: [(&str, Checksum); 7] = [
        ("luhn", validators::luhn),
        ("verhoeff", validators::verhoeff),
        ("iban_mod97", validators::iban_mod97),
        ("iso7064_mod11_mod10", validators::iso7064_mod11_mod10),
        ("ean13", validators::ean13),
        ("bech32", validators::bech32),
        ("base58_check", validators::base58_check),
    ];
    for (name, check) in checks {
        each_is(name, &small["checks"][name], |row| {
            json!([row[0], yes(check(js(&row[0]).as_js()))])
        });
    }
    for row in list(&small["entropy"]) {
        let bits = validators::shannon_entropy(js(&row[0]).as_js());
        let expected = row[1].as_f64().unwrap_or(f64::NAN);
        assert!((bits - expected).abs() < 1e-12, "{row}: {bits}");
    }
    each_is("dates", &small["dates"], |row| {
        let part = |index: usize| row[index].as_i64().unwrap_or(0);
        json!([
            row[0],
            row[1],
            row[2],
            yes(validators::is_real_date(part(0), part(1), part(2)))
        ])
    });
}

#[test]
fn each_detectors_check_takes_what_nodes_takes() {
    each_is("validated", &small()["validated"], |row| {
        let raw = js(&row[1]);
        let Some(detector) = built_in_detectors().get(number(&row[0])) else {
            return Value::Null;
        };
        let normalized = detector.normalize(raw.as_js());
        json!([
            row[0],
            row[1],
            if normalized == raw {
                json!(0)
            } else {
                json!(normalized.to_string())
            },
            yes(detector.validates(normalized.as_js(), raw.as_js())),
            yes(detector.is_test_value(normalized.as_js())),
        ])
    });
}

#[test]
fn a_password_is_told_from_a_hash_as_node_tells_it() {
    let small = small();
    each_is("passwords", &small["passwords"], |row| {
        let kind = password_value_kind(&FieldValue::from(&row[0]));
        json!([row[0], format!("{kind:?}").to_lowercase()])
    });
    each_is("password names", &small["passwordNames"], |row| {
        json!([row[0], yes(is_password_field_name(text(&row[0])))])
    });
    each_is("plaintext fields", &small["plaintext"], |row| {
        let fields: Vec<CollectedField> = list(&row[0])
            .iter()
            .map(|field| CollectedField {
                path: js(&field[0]),
                values: list(&field[1]).iter().map(FieldValue::from).collect(),
            })
            .collect();
        let found: Vec<String> = find_plaintext_password_fields(&fields)
            .iter()
            .map(ToString::to_string)
            .collect();
        json!([row[0], found])
    });
}

#[test]
fn a_fingerprint_is_nodes() {
    let small = small();
    let people = |from: usize| -> Vec<String> {
        (from..from + 200)
            .map(|number| format!("person{number}@acme.io"))
            .collect()
    };
    let sets: Vec<Vec<String>> = list(&small["fingerprints"])
        .iter()
        .map(|row| match row[0].as_str() {
            Some("people 0") => people(0),
            Some(_) => people(60),
            None => texts(&row[0]),
        })
        .collect();
    let prints: Vec<Vec<u16>> = sets
        .iter()
        .map(|set| build_fingerprint(set.iter().map(String::as_str), "a project's key"))
        .collect();
    for (print, row) in prints.iter().zip(list(&small["fingerprints"])) {
        assert_eq!(json!(print), row[1]);
    }
    assert_eq!(
        derive_fingerprint_key("a server's secret", "project 1"),
        text(&small["fingerprintKey"])
    );
    each_is("overlaps", &small["overlaps"], |row| {
        let print = |index: usize| prints.get(number(&row[index])).cloned().unwrap_or_default();
        let overlap = estimate_overlap(&print(0), &print(1));
        json!([row[0], row[1], as_node_counts(json!(overlap))])
    });
}

#[test]
fn a_tally_says_what_nodes_says() {
    each_is("tallies", &small()["tallies"], |row| {
        let mut tally = DataTypeTally::new(text(&row[0]));
        for added in list(&row[1]) {
            let value = text(&added[0]);
            tally.add(FoundValue {
                normalized: value,
                confidence: serde_json::from_value(added[1].clone()).unwrap_or(DataConfidence::Low),
                is_test_value: is_yes(&added[2]),
                raw: value,
                is_from_model: false,
                is_from_context: false,
            });
        }
        json!([row[0], row[1], tally.to_json()])
    });
}

#[test]
fn a_database_search_narrows_by_nodes_expressions() {
    let expected = fixture("prefilter.json");
    let of_type = |id: &str| data_type_prefilter(id, &[], MAX_PREFILTER_RE2_SIZE);
    each_is("types", &expected["types"], |row| {
        let expression = of_type(text(&row[0]));
        // An expression is told by its length and its digest, or given whole.
        let told = match (&row[1], &expression) {
            (Value::Array(_), Some(expression)) => {
                let digest: String = Sha256::digest(expression.as_bytes())
                    .iter()
                    .take(8)
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                json!([expression.len(), digest])
            }
            _ => json!(expression),
        };
        json!([row[0], told])
    });
    each_is("whole expressions", &expected["whole"], |row| {
        json!([row[0], of_type(text(&row[0]))])
    });
    each_is("patterns", &expected["patterns"], |row| {
        let (source, flags) = (text(&row[0]), text(&row[1]));
        json!([
            source,
            flags,
            to_re2_prefilter(source, flags, false, MAX_PREFILTER_RE2_SIZE),
            to_re2_prefilter(source, flags, true, MAX_PREFILTER_RE2_SIZE),
            to_re2_prefilter(source, flags, false, 60),
        ])
    });
}
