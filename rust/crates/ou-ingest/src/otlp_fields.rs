//! What the endpoints that take another tool's telemetry share when they write it as
//! OpenTelemetry (Node's `OtlpJson`).

use ou_config::js;
use ou_telemetry::otlp_codec::{log_severity_number_from_text, AnyValue, KeyValue};
use serde_json::{Map, Value};

/// The severity number of a level's word: as every log ingest reads one, and for the few words
/// only these tools write (Datadog's `ok` and `success`, Sentry's `log`). 0, which is stored as
/// `Unspecified`, for any other word.
pub(crate) fn severity_from_word(word: &str) -> i32 {
    let number = log_severity_number_from_text(word);
    if number > 0 {
        return number;
    }
    match js::trim(word).to_ascii_lowercase().as_str() {
        "log" | "ok" | "success" => 9,
        _ => 0,
    }
}

/// A field's value as an attribute's: text, a number or a boolean, and nothing for the rest. A
/// whole number keeps all its digits, however it was written (`1.0` is 1, as in JavaScript).
pub(crate) fn scalar_value(value: &Value) -> Option<AnyValue> {
    match value {
        Value::String(text) => Some(AnyValue::String(text.clone())),
        Value::Bool(flag) => Some(AnyValue::Bool(*flag)),
        Value::Number(number) => match (number.as_i64(), number.as_f64()) {
            (Some(whole), _) => Some(AnyValue::Int(whole)),
            (None, _) if number.is_u64() => Some(AnyValue::String(number.to_string())),
            (None, Some(float)) if js::is_safe_integer(float) => Some(AnyValue::Int(float as i64)),
            (None, float) => float.map(AnyValue::Double),
        },
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// Adds a record's fields to `attributes`, each named after `prefix` and a dot: an object's
/// fields under its own name, a list as its JSON, nothing for a null. An object nested as deep
/// as `max_depth` is kept as its JSON, and the fields `skip` names are left out.
pub(crate) fn push_fields(
    attributes: &mut Vec<KeyValue>,
    fields: &Map<String, Value>,
    prefix: &str,
    skip: &[&str],
    max_depth: usize,
) {
    for (name, value) in fields {
        if skip.contains(&name.as_str()) {
            continue;
        }
        let key = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        match value {
            Value::Object(nested) if max_depth > 1 => {
                push_fields(attributes, nested, &key, &[], max_depth - 1);
            }
            Value::Array(_) | Value::Object(_) => attributes.push(KeyValue {
                key,
                value: AnyValue::String(value.to_string()),
            }),
            _ => attributes.extend(scalar_value(value).map(|value| KeyValue { key, value })),
        }
    }
}
