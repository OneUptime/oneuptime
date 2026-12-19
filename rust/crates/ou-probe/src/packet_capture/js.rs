//! JavaScript's `Number(value)`, for the values Node's probe read with it: a setting's text,
//! and a capture's limits as the server's JSON holds them.

use serde_json::Value;

/// `Number(text)`: the number `text` is written as, or NaN. Leading and trailing white space
/// is ignored, and blank text is 0, as in JavaScript; so are `0x`, `0o` and `0b` integers.
pub(crate) fn number_from_text(text: &str) -> f64 {
    let trimmed = ou_config::js::trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = trimmed.strip_prefix(prefix) {
            return u64::from_str_radix(digits, radix).map_or(f64::NAN, |n| n as f64);
        }
    }
    // JavaScript spells infinity one way only; Rust's parser also takes "inf" and "nan".
    let unsigned = trimmed.trim_start_matches(['+', '-']);
    if unsigned.eq_ignore_ascii_case("inf")
        || unsigned.eq_ignore_ascii_case("nan")
        || (unsigned.eq_ignore_ascii_case("infinity") && unsigned != "Infinity")
    {
        return f64::NAN;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

/// `Number(value)` for a field of a JSON object: missing is NaN, `null` is 0, a boolean is 1
/// or 0, and a string is read as [`number_from_text`] reads it. An array or an object, which
/// no server sends a limit as, is NaN.
pub(crate) fn number_from_json(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => number_from_text(text),
        Some(Value::Array(_) | Value::Object(_)) => f64::NAN,
    }
}

/// A whole number as JavaScript writes it in a template string (`${value}`).
pub(crate) fn whole_number_text(value: f64) -> String {
    if value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_reads_as_javascript_s_number_reads_it() {
        assert_eq!(number_from_text(" 5 "), 5.0);
        assert_eq!(number_from_text("600"), 600.0);
        assert_eq!(number_from_text("-5"), -5.0);
        assert_eq!(number_from_text("1e3"), 1000.0);
        assert_eq!(number_from_text("2.5"), 2.5);
        assert_eq!(number_from_text("0x10"), 16.0);
        assert_eq!(number_from_text(""), 0.0);
        assert!(number_from_text("Infinity").is_infinite());
        assert!(number_from_text("ten minutes").is_nan());
        assert!(number_from_text("inf").is_nan());
        assert!(number_from_text("nan").is_nan());
        assert!(number_from_text("infinity").is_nan());
    }

    #[test]
    fn json_values_read_as_javascript_s_number_reads_them() {
        assert!(number_from_json(None).is_nan());
        assert_eq!(number_from_json(Some(&json!(null))), 0.0);
        assert_eq!(number_from_json(Some(&json!(true))), 1.0);
        assert_eq!(number_from_json(Some(&json!(60))), 60.0);
        assert_eq!(number_from_json(Some(&json!("60"))), 60.0);
        assert!(number_from_json(Some(&json!([1]))).is_nan());
        assert!(number_from_json(Some(&json!({}))).is_nan());
        assert_eq!(whole_number_text(7200.0), "7200");
        assert_eq!(whole_number_text(-5.0), "-5");
    }
}
