//! What Node's hooks get from JavaScript when they read a value a request sent: `Number()`,
//! `String()`, `trim()`, a string's length and `slice()` in UTF-16 units, `Math.round()`,
//! and which values are falsy. The hooks read requests' JSON the way Node's do with these.

use serde_json::Value;

/// JavaScript's white space and line terminators (`ou_config::js::is_whitespace`).
pub fn is_space(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// `text.trim()` (`ou_config::js::trim`).
pub fn trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// `text.length`: UTF-16 code units (`ou_config::js::utf16_len`).
pub fn length(text: &str) -> usize {
    ou_config::js::utf16_len(text)
}

/// `text.slice(0, max)`: the longest start of `text` of at most `max` UTF-16 units.
pub fn slice(text: &str, max: usize) -> &str {
    ou_config::js::utf16_prefix(text, max)
}

/// As much of a refused value as its message repeats (`refusedValue`): 80 UTF-16 units, then
/// `…`.
pub fn refused_value(text: &str) -> String {
    let kept = slice(text, 80);
    let cut = if kept.len() < text.len() { "…" } else { "" };
    format!("{kept}{cut}")
}

/// Whether JavaScript reads `value` as false: absent, `null`, `false`, `0`, `""`.
pub fn is_falsy(value: Option<&Value>) -> bool {
    value.is_none_or(|v| !ou_config::js::truthy(v))
}

/// `String(value)` of a value a request sent (`ou_config::js::value_to_string`).
pub fn to_string(value: &Value) -> String {
    ou_config::js::value_to_string(value)
}

/// `Number(value)` of a value a request sent.
pub fn to_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => string_to_number(text),
        Value::Array(_) => string_to_number(&to_string(value)),
        Value::Object(_) => f64::NAN,
    }
}

/// `Number(text)` (`ou_config::js::number`).
pub fn string_to_number(text: &str) -> f64 {
    ou_config::js::number(text)
}

/// `Math.round(value)`: to the nearest whole number, halves up.
pub fn round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// A number as a JSON value (`ou_config::js::json_number`).
pub fn number_value(value: f64) -> Value {
    ou_config::js::json_number(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_read_as_javascript_reads_them() {
        assert_eq!(string_to_number(" 42 "), 42.0);
        assert_eq!(string_to_number("4.5e1"), 45.0);
        assert_eq!(string_to_number("-.5"), -0.5);
        assert_eq!(string_to_number("+1."), 1.0);
        assert_eq!(string_to_number(""), 0.0);
        assert_eq!(string_to_number("\u{feff}7\u{a0}"), 7.0);
        assert_eq!(string_to_number("0x1F"), 31.0);
        assert_eq!(string_to_number("0o17"), 15.0);
        assert_eq!(string_to_number("0b101"), 5.0);
        assert!(string_to_number("0x").is_nan());
        assert!(string_to_number("0xZ").is_nan());
        assert_eq!(string_to_number("-Infinity"), f64::NEG_INFINITY);
        for not_a_number in ["inf", "NaN", "1e", "1e+", ".", "1,5", "12px", "e5", "1.2.3"] {
            assert!(string_to_number(not_a_number).is_nan(), "{not_a_number}");
        }
        assert_eq!(string_to_number("1E-2"), 0.01);
        assert_eq!(to_number(&json!(true)), 1.0);
        assert_eq!(to_number(&json!(null)), 0.0);
        assert_eq!(to_number(&json!(12.5)), 12.5);
        assert_eq!(to_number(&json!(["7"])), 7.0);
        assert_eq!(to_number(&json!([])), 0.0);
        assert!(to_number(&json!([1, 2])).is_nan());
        assert!(to_number(&json!({})).is_nan());
    }

    #[test]
    fn strings_falsiness_and_rounding_are_javascript_s() {
        assert_eq!(to_string(&json!(5)), "5");
        assert_eq!(to_string(&json!(2.5)), "2.5");
        assert_eq!(to_string(&json!(true)), "true");
        assert_eq!(to_string(&json!(null)), "null");
        assert_eq!(to_string(&json!(["a", null, 3])), "a,,3");
        assert_eq!(to_string(&json!({"a": 1})), "[object Object]");
        assert_eq!(trim("\u{3000} x \n"), "x");
        assert_eq!(length("a😀"), 3);
        assert_eq!(slice("ab😀c", 3), "ab");
        assert_eq!(slice("abc", 5), "abc");
        for falsy in [
            None,
            Some(json!(null)),
            Some(json!(false)),
            Some(json!(0)),
            Some(json!("")),
        ] {
            assert!(is_falsy(falsy.as_ref()));
        }
        for truthy in [json!(true), json!(1), json!("0"), json!([]), json!({})] {
            assert!(!is_falsy(Some(&truthy)));
        }
        assert_eq!(round(2.5), 3.0);
        assert_eq!(round(-2.5), -2.0);
        assert_eq!(round(0.499_999_999_999_999_94), 0.0);
        assert_eq!(number_value(250.0), json!(250));
        assert_eq!(number_value(2.5), json!(2.5));
        assert_eq!(number_value(f64::NAN), Value::Null);
    }
}
