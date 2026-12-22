//! The crate's answers against Node's.
//!
//! `tests/fixtures` was written by running Node's own code at `9d77202ce4e`, the last commit with
//! the Node server: each file holds inputs - drawn from every detector's own pattern, taken from
//! Node's tests, or written to sit where two rules meet - and what Node answered. A test here gives
//! the crate the same input and expects the same answer.
//!
//! Where a secret scanner would take an input for a live credential, the fixture has a `¦` inside
//! it, which [`fixture`] takes out; such values are made up and spell that they are. Set
//! `OU_DATA_CLASSIFIER_FIXTURES` to a folder to read a larger set of the same files from it.

mod content;
mod content_fields;
mod fields;
mod readings;
mod scan;
mod small;
mod words;

use ou_data_classifier::js::JsString;
use ou_data_classifier::json::JsonValue;
use serde_json::{Number, Value};
use std::path::PathBuf;

/// A fixture's JSON, its marks taken out.
///
/// Read as `JSON.parse` reads it, since serde_json's own reading of a number of seventeen digits
/// can land one unit in the last place away from the one Node wrote (it is exact only with its
/// `float_roundtrip` feature, which the workspace does not turn on).
fn fixture(name: &str) -> Value {
    let folder = std::env::var_os("OU_DATA_CLASSIFIER_FIXTURES").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"),
        PathBuf::from,
    );
    let text = std::fs::read_to_string(folder.join(name)).unwrap_or_default();
    let read = JsonValue::parse(JsString::from(text.replace('¦', "").as_str()).as_js());
    let fixture = read.as_ref().map_or(Value::Null, as_serde);
    assert!(!fixture.is_null(), "{name} is read");
    fixture
}

/// A value read as JavaScript reads it, as serde_json holds it: a whole number below 2^53 as an
/// integer, as serde_json reads one, and every other number as the double Node wrote.
fn as_serde(value: &JsonValue) -> Value {
    const LARGEST_EXACT: f64 = 9_007_199_254_740_992.0;
    match value {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(value) => Value::Bool(*value),
        JsonValue::Number(number) if number.fract() == 0.0 && number.abs() < LARGEST_EXACT => {
            // Exact: a whole number this small converts without loss.
            Value::from(*number as i64)
        }
        JsonValue::Number(number) => Number::from_f64(*number).map_or(Value::Null, Value::Number),
        JsonValue::String(text) => Value::String(text.to_string()),
        JsonValue::Array(items) => Value::Array(items.iter().map(as_serde).collect()),
        JsonValue::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, value)| (key.to_string(), as_serde(value)))
                .collect(),
        ),
    }
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn texts(value: &Value) -> Vec<String> {
    list(value)
        .iter()
        .map(|item| text(item).to_string())
        .collect()
}

fn number(value: &Value) -> usize {
    value
        .as_u64()
        .and_then(|number| usize::try_from(number).ok())
        .unwrap_or(usize::MAX)
}

fn is_yes(value: &Value) -> bool {
    value.as_bool().unwrap_or(number(value) == 1)
}

fn js(value: &Value) -> JsString {
    JsString::from(text(value))
}

/// Says the first few answers that differ, and fails when any does.
fn expect_none_differ(area: &str, cases: usize, different: &[String]) {
    assert!(cases > 0, "{area}: there are cases");
    assert!(
        different.is_empty(),
        "{area}: {} of {cases} differ:\n{}",
        different.len(),
        different
            .iter()
            .take(25)
            .cloned()
            .collect::<Vec<String>>()
            .join("\n")
    );
}
