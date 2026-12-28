//! JavaScript's `Number(value)` for a capture's limits as the server's JSON holds them, which
//! Node's probe read with it (`holdJobToLimits`). Text is read as `ou_config::js::number`
//! reads it.

use serde_json::Value;

/// `Number(value)` for a field of a JSON object: missing is NaN, `null` is 0, a boolean is 1
/// or 0, and a string is read as JavaScript reads it. An array or an object, which no server
/// sends a limit as, is NaN.
pub(crate) fn number_from_json(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => ou_config::js::number(text),
        Some(Value::Array(_) | Value::Object(_)) => f64::NAN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_values_read_as_javascript_s_number_reads_them() {
        assert!(number_from_json(None).is_nan());
        assert_eq!(number_from_json(Some(&json!(null))), 0.0);
        assert_eq!(number_from_json(Some(&json!(true))), 1.0);
        assert_eq!(number_from_json(Some(&json!(60))), 60.0);
        assert_eq!(number_from_json(Some(&json!(" 60 "))), 60.0);
        assert_eq!(number_from_json(Some(&json!("0x10"))), 16.0);
        assert!(number_from_json(Some(&json!("sixty"))).is_nan());
        assert!(number_from_json(Some(&json!([1]))).is_nan());
        assert!(number_from_json(Some(&json!({}))).is_nan());
    }
}
