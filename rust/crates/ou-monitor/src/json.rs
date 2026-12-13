//! Reading the JSON Node keeps a monitor's configuration in: values wrapped as
//! `{"_type": ..., "value": ...}` (`JSONFunctions.serialize`), ids written
//! either bare or wrapped as `ObjectID`, and JavaScript's idea of truth.

use serde_json::{Map, Value};

/// Whether JavaScript reads `value` as true (`Boolean(value)`): missing,
/// `null`, `false`, `0`, `NaN` and `""` are false; everything else is true.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// The object a wrapped value holds (`{"_type": ..., "value": {...}}`).
pub fn wrapped(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value?.get("value")?.as_object()
}

/// An id as Node writes it: a bare string, or wrapped as an `ObjectID`.
pub fn object_id(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(id) => Some(id.clone()),
        Value::Object(wrapper) => wrapper.get("value")?.as_str().map(ToString::to_string),
        _ => None,
    }
}

/// `String(value).trim().toLowerCase()` of an id, or `None` when that is empty
/// (`MonitorStepRetryHints.idOf`).
pub fn id_of(value: Option<&Value>) -> Option<String> {
    let id = object_id(value)?.trim().to_lowercase();
    (!id.is_empty()).then_some(id)
}

/// An array's items, or none when `value` is not an array.
pub fn items(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// JavaScript's `parseInt(text)`: leading whitespace, an optional sign and the
/// digits that follow; `None` (NaN) when there are none.
pub fn parse_int(text: &str) -> Option<i64> {
    let trimmed = text.trim_start();
    let (negative, digits) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    let len = digits.bytes().take_while(u8::is_ascii_digit).count();
    let magnitude: i64 = digits[..len].parse().ok()?;
    Some(if negative { -magnitude } else { magnitude })
}

/// A whole number as JavaScript's `Number.isInteger` sees one.
pub fn integer(value: &Value) -> Option<i64> {
    if let Some(whole) = value.as_i64() {
        return Some(whole);
    }
    let float = value.as_f64()?;
    // Whole floats within i64 only: a status code never comes near the edge.
    (float.fract() == 0.0 && float.abs() < 9.0e15).then_some(float as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_truth_as_javascript_does() {
        assert!(!truthy(None));
        assert!(!truthy(Some(&json!(null))));
        assert!(!truthy(Some(&json!(false))));
        assert!(truthy(Some(&json!(true))));
        assert!(!truthy(Some(&json!(0))));
        assert!(truthy(Some(&json!(2.5))));
        assert!(!truthy(Some(&json!(""))));
        assert!(truthy(Some(&json!("x"))));
        assert!(truthy(Some(&json!([]))));
        assert!(truthy(Some(&json!({}))));
    }

    #[test]
    fn reads_ids_bare_or_wrapped() {
        assert_eq!(object_id(Some(&json!("abc"))).as_deref(), Some("abc"));
        assert_eq!(
            object_id(Some(&json!({"_type": "ObjectID", "value": "def"}))).as_deref(),
            Some("def")
        );
        assert_eq!(object_id(Some(&json!(5))), None);
        assert_eq!(object_id(Some(&json!({"_type": "ObjectID"}))), None);
        assert_eq!(object_id(None), None);
        assert_eq!(id_of(Some(&json!(" AbC "))).as_deref(), Some("abc"));
        assert_eq!(id_of(Some(&json!("  "))), None);
    }

    #[test]
    fn reads_wrapped_values_and_items() {
        let wrapper = json!({"_type": "X", "value": {"a": 1}});
        assert_eq!(
            wrapped(Some(&wrapper)).and_then(|m| m.get("a")),
            Some(&json!(1))
        );
        assert!(wrapped(Some(&json!({"value": 3}))).is_none());
        assert_eq!(items(Some(&json!([1, 2]))).len(), 2);
        assert!(items(Some(&json!({}))).is_empty());
        assert!(items(None).is_empty());
    }

    #[test]
    fn parses_integers_as_javascript_does() {
        assert_eq!(parse_int("404"), Some(404));
        assert_eq!(parse_int("  404abc"), Some(404));
        assert_eq!(parse_int("-12"), Some(-12));
        assert_eq!(parse_int("+7"), Some(7));
        assert_eq!(parse_int("abc"), None);
        assert_eq!(parse_int(""), None);
        assert_eq!(integer(&json!(404)), Some(404));
        assert_eq!(integer(&json!(404.0)), Some(404));
        assert_eq!(integer(&json!(404.5)), None);
        assert_eq!(integer(&json!("404")), None);
    }
}
