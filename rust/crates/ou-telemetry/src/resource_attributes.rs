//! What a record's metrics say of its labels and custom fields, so that a chart can be split and
//! filtered by them (Node's `MetricResourceAttributeUtil`). Monitors, incidents, alerts,
//! scheduled maintenance, their measurements and SLOs all take it from here: a dashboard shows
//! them side by side, and a point that is written again has to say the same as before.

use ou_config::js::{number_to_string, trim, utf16_prefix};
use ou_config::js_json::{stringify, JsObject, JsValue};
use ou_kubernetes::pod_security::jsonb_key_order;
use serde_json::Value;
use std::collections::BTreeMap;

/// The longest value of an attribute, in UTF-16 code units (`MAX_ATTRIBUTE_VALUE_LENGTH`).
const MAX_VALUE_LENGTH: usize = 512;

/// How deep a list in a list is still written out as its values (`MAX_VALUE_DEPTH`).
const MAX_DEPTH: u8 = 2;

/// The attributes of a record with the labels named `labels` and the custom fields
/// `custom_fields`.
///
/// The label "product:Checkout" is `oneuptime.label.product` with the value "Checkout", and one
/// without a value has the value "true"; the values of several of one key are listed together.
/// The custom field "Cost Center" is `oneuptime.customField.cost_center`; of several of one key
/// the first that says something has it. A name that makes no key gives no attribute.
pub fn resource_attributes<S: AsRef<str>>(
    labels: &[S],
    custom_fields: Option<&Value>,
) -> BTreeMap<String, String> {
    let mut by_key: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for label in labels {
        let name = trim(label.as_ref());
        let (key, value) = name.split_once(':').unwrap_or((name, ""));
        let Some(key) = key_segment(key) else {
            continue;
        };
        let values = by_key.entry(key).or_default();
        let value = trim(value);
        if !value.is_empty() {
            values.push(utf16_prefix(value, MAX_VALUE_LENGTH));
        }
    }
    let mut attributes: BTreeMap<String, String> = by_key
        .into_iter()
        .map(|(key, mut values)| {
            // As JavaScript sorts texts.
            values.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            values.dedup();
            let value = if values.is_empty() {
                "true".to_string()
            } else {
                cut(&values.join(", "))
            };
            (format!("oneuptime.label.{key}"), value)
        })
        .collect();

    // By name: serde_json's maps are sorted.
    let fields = custom_fields.and_then(Value::as_object);
    for (name, value) in fields.into_iter().flatten() {
        if let (Some(key), Some(value)) = (key_segment(name), text_of(value, 0)) {
            attributes
                .entry(format!("oneuptime.customField.{key}"))
                .or_insert(value);
        }
    }
    attributes
}

/// `name` as a part of an attribute's key (`getAttributeKeySegment`): in lower case, each run of
/// ASCII characters that are neither letters nor digits one "_", none at its ends. `None` when
/// nothing is left.
fn key_segment(name: &str) -> Option<String> {
    let mut key = String::new();
    for c in trim(name).to_lowercase().chars() {
        if !c.is_ascii() || c.is_ascii_alphanumeric() {
            key.push(c);
        } else if !key.ends_with('_') {
            key.push('_');
        }
    }
    let key = key.trim_matches('_');
    (!key.is_empty()).then(|| key.to_string())
}

/// A custom field's value as an attribute's (`toAttributeValue`): `None` when it says nothing.
fn text_of(value: &Value, depth: u8) -> Option<String> {
    let text = match value {
        Value::Null => return None,
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number_to_string(number.as_f64().filter(|n| n.is_finite())?),
        Value::String(text) => trim(text).to_string(),
        // What was chosen, in the order it was chosen in.
        Value::Array(items) if depth < MAX_DEPTH => {
            let parts: Vec<String> = items
                .iter()
                .filter_map(|item| text_of(item, depth + 1))
                .collect();
            parts.join(", ")
        }
        Value::Array(items) if items.is_empty() => return None,
        Value::Object(fields) if fields.is_empty() => return None,
        Value::Array(_) | Value::Object(_) => stringify(&as_stored(value)),
    };
    (!text.is_empty()).then(|| cut(&text))
}

/// What a `jsonb` column gave, with the keys of its objects in the order the column keeps them,
/// which Node read them in and serde_json's maps do not keep.
fn as_stored(value: &Value) -> JsValue {
    match value {
        Value::Array(items) => JsValue::Array(items.iter().map(as_stored).collect()),
        Value::Object(fields) => {
            let mut fields: Vec<(&String, &Value)> = fields.iter().collect();
            fields.sort_by(|(a, _), (b, _)| jsonb_key_order(a, b));
            let mut object = JsObject::new();
            for (name, value) in fields {
                object.insert(name.clone(), as_stored(value));
            }
            JsValue::Object(object)
        }
        value => value.into(),
    }
}

fn cut(text: &str) -> String {
    utf16_prefix(text, MAX_VALUE_LENGTH).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Node's own function gave the answers.
    #[test]
    fn labels_and_custom_fields_are_the_attributes_node_gave_them() -> Result<(), String> {
        let cases = include_str!("../tests/fixtures/node_resource_attributes.json");
        let cases: Vec<Value> = serde_json::from_str(cases).map_err(|error| error.to_string())?;
        assert!(cases.len() >= 60, "{} cases", cases.len());
        for case in &cases {
            let labels: Vec<&str> = case["labels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            // As text, so that a number keeps the way it was written.
            let fields: Option<Value> = case["customFields"]
                .as_str()
                .map(serde_json::from_str)
                .transpose()
                .map_err(|error| error.to_string())?;
            let attributes = resource_attributes(&labels, fields.as_ref());
            assert_eq!(serde_json::json!(attributes), case["attributes"], "{case}");
        }
        Ok(())
    }

    #[test]
    fn a_value_is_not_cut_through_a_character() {
        let label = format!("k:{}\u{1f600}", "v".repeat(MAX_VALUE_LENGTH - 1));
        let attributes = resource_attributes(&[label], None);
        let value = attributes.get("oneuptime.label.k").map(String::as_str);
        assert_eq!(value, Some("v".repeat(MAX_VALUE_LENGTH - 1).as_str()));
    }
}
