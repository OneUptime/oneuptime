//! How the values of Sentry's JSON are read.

use crate::otlp_bridge::kv_str;
use crate::otlp_fields::{normalize_hex_id, number_text, numeric_text_value, scalar_value};
use ou_config::js;
use ou_telemetry::otlp_codec::{AnyValue, KeyValue};
use serde_json::Value;

/// A text without the white space around it, "" for anything else.
pub(super) fn string_of(value: &Value) -> &str {
    js::trim(value.as_str().unwrap_or(""))
}

/// A text as it was written, or a number or a boolean as text, "" for anything else.
pub(super) fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number_text(number),
        Value::Null | Value::Array(_) | Value::Object(_) => String::new(),
    }
}

/// [`text_of`] without the white space around it.
pub(super) fn trimmed_text_of(value: &Value) -> String {
    js::trim(&text_of(value)).to_string()
}

/// A whole number of 0 or more, or a text of its digits.
pub(super) fn whole_number(value: &Value) -> Option<u64> {
    match scalar_value(value)? {
        AnyValue::Int(number) => u64::try_from(number).ok(),
        AnyValue::String(text) if text.bytes().all(|digit| digit.is_ascii_digit()) => {
            text.parse().ok()
        }
        _ => None,
    }
}

/// An id of `length` hexadecimal digits.
pub(super) fn hex_id(value: &Value, length: usize) -> Option<String> {
    normalize_hex_id(value.as_str()?, length)
}

/// The items of a list, none for anything else.
pub(super) fn list_of(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// The attributes of a log or a span, each with its type: `{"value": 3, "type": "integer"}`.
pub(super) fn typed_attributes(attributes: &Value) -> Vec<KeyValue> {
    let attributes = attributes.as_object().into_iter().flatten();
    attributes
        .filter_map(|(key, attribute)| {
            let (kind, value) = match attribute.get("value") {
                Some(value) => (string_of(&attribute["type"]), value),
                None => ("", attribute),
            };
            Some(KeyValue {
                key: key.clone(),
                value: typed_value(kind, value)?,
            })
        })
        .collect()
}

/// The text of one of these attributes, "" for none.
pub(super) fn typed_text(attributes: &Value, key: &str) -> String {
    let attribute = &attributes[key];
    trimmed_text_of(if attribute.is_object() {
        &attribute["value"]
    } else {
        attribute
    })
}

/// A value as the type it is said to have, else as the one it has; an object or a list as its
/// JSON.
fn typed_value(kind: &str, value: &Value) -> Option<AnyValue> {
    let typed = match (kind, value) {
        ("integer", Value::String(text)) => js::trim(text).parse().ok().map(AnyValue::Int),
        ("double", Value::String(text)) => numeric_text_value(text).map(AnyValue::Double),
        ("double", Value::Number(number)) => number.as_f64().map(AnyValue::Double),
        ("boolean", Value::String(text)) => text.parse().ok().map(AnyValue::Bool),
        ("string", Value::Bool(_) | Value::Number(_)) => Some(AnyValue::String(text_of(value))),
        (_, Value::Array(_) | Value::Object(_)) => Some(AnyValue::String(value.to_string())),
        _ => None,
    };
    typed.or_else(|| scalar_value(value))
}

/// A field, or the one older SDKs send in its place.
pub(super) fn either<'a>(event: &'a Value, name: &str, older_name: &str) -> &'a Value {
    match &event[name] {
        Value::Null => &event[older_name],
        value => value,
    }
}

/// The names and values of an object, or of a list of pairs.
pub(super) fn pairs_of(value: &Value) -> Vec<(&str, &Value)> {
    match value {
        Value::Object(fields) => {
            let fields = fields.iter();
            fields
                .map(|(name, value)| (js::trim(name), value))
                .collect()
        }
        pairs => list_of(pairs)
            .iter()
            .map(|pair| (string_of(&pair[0]), &pair[1]))
            .collect(),
    }
}

/// The tags of an event or a span, but for the empty ones.
pub(super) fn tags_of(tags: &Value) -> Vec<(&str, String)> {
    let mut tags: Vec<(&str, String)> = pairs_of(tags)
        .into_iter()
        .map(|(name, value)| (name, trimmed_text_of(value)))
        .collect();
    tags.retain(|(name, value)| !name.is_empty() && !value.is_empty());
    tags
}

/// The tags of an event or a span under their own names.
pub(super) fn tag_attributes(tags: &Value) -> impl Iterator<Item = KeyValue> + '_ {
    let tags = tags_of(tags).into_iter();
    tags.map(|(name, value)| kv_str(name, value))
}
