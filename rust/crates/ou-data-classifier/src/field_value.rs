//! A field's value as a store gives it, and the text a scan reads of it.

use crate::js::{number_to_string, JsString};
use crate::json::JsonValue;

/// The most of one value read, in UTF-16 code units.
pub const MAX_FIELD_VALUE_LENGTH: usize = 16_384;

/// The largest whole number a JavaScript number holds exactly: past it Node's drivers hand a
/// value over as its digits.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// A value of a field: what Node calls `unknown`.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    /// Nothing: `NULL`, or a key with no value.
    Null,
    /// `true`, `false`
    Bool(bool),
    /// A number, as JavaScript holds one.
    Number(f64),
    /// A text, and any value a store writes as one: a whole number past what a JavaScript number
    /// holds exactly, a decimal.
    Text(JsString),
    /// A date and time, as JavaScript's `toISOString` writes it.
    Timestamp(String),
    /// Bytes: a digest, a document.
    Bytes(Vec<u8>),
    /// An object or an array.
    Json(JsonValue),
}

impl From<&str> for FieldValue {
    fn from(text: &str) -> Self {
        Self::Text(JsString::from(text))
    }
}

impl From<String> for FieldValue {
    fn from(text: String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<JsonValue> for FieldValue {
    fn from(value: JsonValue) -> Self {
        match value {
            JsonValue::Null => Self::Null,
            JsonValue::Bool(value) => Self::Bool(value),
            JsonValue::Number(value) => Self::Number(value),
            JsonValue::String(text) => Self::Text(text),
            JsonValue::Array(_) | JsonValue::Object(_) => Self::Json(value),
        }
    }
}

impl From<&serde_json::Value> for FieldValue {
    /// A value as a database's driver decodes it: a whole number keeps every digit, as Node's
    /// drivers hand over a bigint, and the numbers inside an object are JavaScript's.
    fn from(value: &serde_json::Value) -> Self {
        let digits = value
            .as_i64()
            .filter(|number| number.unsigned_abs() > MAX_SAFE_INTEGER)
            .map(|number| number.to_string())
            .or_else(|| {
                value
                    .as_u64()
                    .filter(|number| *number > MAX_SAFE_INTEGER)
                    .map(|number| number.to_string())
            });
        match digits {
            Some(digits) => Self::from(digits),
            None => Self::from(JsonValue::from(value)),
        }
    }
}

impl From<serde_json::Value> for FieldValue {
    fn from(value: serde_json::Value) -> Self {
        Self::from(&value)
    }
}

impl FieldValue {
    /// A value as text, at most [`MAX_FIELD_VALUE_LENGTH`] of it, or none when it holds nothing to
    /// classify (`toScannableValue`).
    pub fn to_scannable(&self) -> Option<JsString> {
        match self {
            Self::Null | Self::Bool(_) => None,
            Self::Number(number) => Some(JsString::from(number_to_string(*number))),
            Self::Text(text) => {
                let trimmed = text.as_js().trim();
                (!trimmed.is_empty())
                    .then(|| JsString::from(trimmed.slice_to(MAX_FIELD_VALUE_LENGTH)))
            }
            Self::Timestamp(text) => Some(JsString::from(text.as_str())),
            Self::Bytes(bytes) => Some(bytes_as_json(bytes)),
            Self::Json(value) => {
                let json = value.stringify();
                let json = json.as_js();
                // An empty object or array holds nothing.
                (json.len() > 2).then(|| JsString::from(json.slice_to(MAX_FIELD_VALUE_LENGTH)))
            }
        }
    }
}

/// `JSON.stringify(buffer)`, as much of it as is read: what Node's drivers hand bytes over as.
fn bytes_as_json(bytes: &[u8]) -> JsString {
    let mut json = String::from("{\"type\":\"Buffer\",\"data\":[");
    for (index, byte) in bytes.iter().enumerate() {
        if json.len() >= MAX_FIELD_VALUE_LENGTH {
            break;
        }
        if index > 0 {
            json.push(',');
        }
        json.push_str(&byte.to_string());
    }
    json.push_str("]}");
    JsString::from(
        JsString::from(json)
            .as_js()
            .slice_to(MAX_FIELD_VALUE_LENGTH),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scanned(value: serde_json::Value) -> Option<String> {
        FieldValue::from(value)
            .to_scannable()
            .map(|text| text.to_string())
    }

    #[test]
    fn a_value_is_read_as_text() {
        assert_eq!(scanned(json!(null)), None);
        assert_eq!(scanned(json!(true)), None);
        assert_eq!(scanned(json!("  ")), None);
        assert_eq!(scanned(json!("\u{feff} a b ")), Some("a b".to_string()));
        assert_eq!(scanned(json!(12.50)), Some("12.5".to_string()));
        assert_eq!(scanned(json!(-3)), Some("-3".to_string()));
        assert_eq!(scanned(json!({})), None);
        assert_eq!(scanned(json!([])), None);
        assert_eq!(scanned(json!([1])), Some("[1]".to_string()));
        assert_eq!(
            scanned(json!({"a": "é"})),
            Some("{\"a\":\"é\"}".to_string())
        );
        assert_eq!(
            scanned(json!("a".repeat(20_000))).map(|text| text.len()),
            Some(MAX_FIELD_VALUE_LENGTH)
        );
    }

    #[test]
    fn a_whole_number_keeps_every_digit_and_one_in_a_document_does_not() {
        assert_eq!(
            scanned(json!(4539148803436467123u64)),
            Some("4539148803436467123".to_string())
        );
        assert_eq!(
            scanned(json!([4539148803436467123u64])),
            Some("[4539148803436467000]".to_string())
        );
        assert_eq!(
            scanned(json!(i64::MIN)),
            Some("-9223372036854775808".to_string())
        );
    }

    #[test]
    fn bytes_and_dates_are_read_as_node_writes_them() {
        let text = |value: FieldValue| value.to_scannable().map(|text| text.to_string());
        assert_eq!(
            text(FieldValue::Bytes(vec![1, 255])),
            Some("{\"type\":\"Buffer\",\"data\":[1,255]}".to_string())
        );
        assert_eq!(
            text(FieldValue::Bytes(vec![200; 20_000])).map(|text| text.len()),
            Some(MAX_FIELD_VALUE_LENGTH)
        );
        assert_eq!(
            text(FieldValue::Timestamp(
                "1985-03-12T00:00:00.000Z".to_string()
            )),
            Some("1985-03-12T00:00:00.000Z".to_string())
        );
    }
}
