//! Values of a ClickHouse row as the scan reads them (`TelemetryScanRows.ts`): a 64-bit number
//! may come as text, and a column without a value as null.

use crate::security_arrivals::read_ch_date;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

fn text_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// A column's text, empty without a value.
pub fn text(row: &Value, key: &str) -> String {
    row.get(key).map(text_of).unwrap_or_default()
}

fn number_of(value: &Value) -> f64 {
    let number = match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        Value::Bool(flag) => Some(f64::from(u8::from(*flag))),
        _ => None,
    };
    number.filter(|number| number.is_finite()).unwrap_or(0.0)
}

/// A column's number, 0 without one.
pub fn number(row: &Value, key: &str) -> f64 {
    row.get(key).map(number_of).unwrap_or(0.0)
}

/// A column's whole number, 0 without one.
pub fn whole(row: &Value, key: &str) -> i64 {
    number(row, key) as i64
}

/// Whether a column says yes.
pub fn flag(row: &Value, key: &str) -> bool {
    matches!(text(row, key).as_str(), "true" | "1")
}

/// A column's date.
pub fn date(row: &Value, key: &str) -> Option<DateTime<Utc>> {
    read_ch_date(row.get(key))
}

/// A list column's texts, without the empty ones.
pub fn texts(row: &Value, key: &str) -> Vec<String> {
    row.get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(text_of)
        .filter(|text| !text.is_empty())
        .collect()
}

/// A list column's numbers above 0.
pub fn wholes(row: &Value, key: &str) -> Vec<i64> {
    row.get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|value| number_of(value) as i64)
        .filter(|number| *number > 0)
        .collect()
}

/// A map column.
pub fn map(row: &Value, key: &str) -> Map<String, Value> {
    row.get(key)
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, value)| (key.clone(), Value::String(text_of(value))))
                .collect()
        })
        .unwrap_or_default()
}
