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

use ou_config::js_json;
use ou_data_classifier::js::JsString;
use serde_json::Value;
use std::path::PathBuf;

/// A fixture's JSON, its marks taken out.
fn fixture(name: &str) -> Value {
    let folder = std::env::var_os("OU_DATA_CLASSIFIER_FIXTURES").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"),
        PathBuf::from,
    );
    let text = std::fs::read_to_string(folder.join(name)).unwrap_or_default();
    let fixture: Value = js_json::from_str(&text.replace('¦', "")).unwrap_or_default();
    assert!(!fixture.is_null(), "{name} is read");
    fixture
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
