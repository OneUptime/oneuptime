//! A record as a product sends it, and what is read back of its event.

use chrono::{DateTime, SecondsFormat, Utc};
use ou_security::event_normalizer::{normalize, SecurityEventFormat};
use ou_security::log_parsers::json::{parse, JsObject, JsValue};
use ou_security::normalized_event::NormalizedEvent;
use serde_json::Value;

/// `record` as the server reads it off a response.
pub fn read(record: &Value) -> JsObject {
    parse(&record.to_string())
        .as_ref()
        .and_then(JsValue::as_object)
        .cloned()
        .unwrap_or_default()
}

/// What the ingest reads of an event sent to it, in the format its sender names or in its own.
pub fn ingested(event: &Value, format: Option<SecurityEventFormat>) -> NormalizedEvent {
    normalize(&read(event), format).unwrap_or_default()
}

/// `record` with `changes` over its members; a `null` change is kept, as JSON keeps one.
pub fn with(mut record: Value, changes: Value) -> Value {
    if let (Some(record), Some(changes)) = (record.as_object_mut(), changes.as_object()) {
        for (key, value) in changes {
            record.insert(key.clone(), value.clone());
        }
    }
    record
}

pub fn without(mut record: Value, keys: &[&str]) -> Value {
    if let Some(record) = record.as_object_mut() {
        for key in keys {
            record.remove(*key);
        }
    }
    record
}

pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn attribute<'a>(event: &'a NormalizedEvent, key: &str) -> Option<&'a str> {
    event.attributes.get(key).and_then(Value::as_str)
}

pub fn text_of<'a>(record: &'a Value, key: &str) -> &'a str {
    record.get(key).and_then(Value::as_str).unwrap_or("")
}
