//! The few JavaScript behaviours the Node server's Kubernetes code leaned on, kept so
//! the rows written here say what Node's said: `parseInt`, how a number is written
//! into JSON, and how a value turns into text.

use serde_json::Value;

/// JavaScript's `parseInt(text)` (radix 10) (`ou_config::js::parse_int_i64`).
pub fn parse_int(text: &str) -> Option<i64> {
    ou_config::js::parse_int_i64(text)
}

/// `parseInt(text) || 0`: the count, or 0 when the text holds none.
pub fn parse_int_or_zero(text: &str) -> i64 {
    parse_int(text).unwrap_or(0)
}

/// A number as `JSON.stringify` writes it (`ou_config::js::json_number`).
pub fn number_value(value: f64) -> Value {
    ou_config::js::json_number(value)
}

/// `String(value)` of a JSON scalar (`ou_config::js::value_to_string`).
pub fn to_js_string(value: &Value) -> String {
    ou_config::js::value_to_string(value)
}

/// JavaScript's truthiness of a JSON value (`ou_config::js::truthy`).
pub fn is_truthy(value: Option<&Value>) -> bool {
    value.is_some_and(ou_config::js::truthy)
}

/// `text.substring(0, max)` by UTF-16 units (`ou_config::js::utf16_prefix`).
pub fn utf16_prefix(text: &str, max_units: usize) -> &str {
    ou_config::js::utf16_prefix(text, max_units)
}

/// The length of `text` in UTF-16 units (`ou_config::js::utf16_len`).
pub fn utf16_len(text: &str) -> usize {
    ou_config::js::utf16_len(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_int_reads_like_javascript() {
        assert_eq!(parse_int("12"), Some(12));
        assert_eq!(parse_int("  7abc"), Some(7));
        assert_eq!(parse_int("3.9"), Some(3));
        assert_eq!(parse_int("-4"), Some(-4));
        assert_eq!(parse_int("+5"), Some(5));
        assert_eq!(parse_int(""), None);
        assert_eq!(parse_int("abc"), None);
        assert_eq!(parse_int("-"), None);
        assert_eq!(parse_int_or_zero("x"), 0);
    }

    #[test]
    fn numbers_are_written_as_json_stringify_writes_them() {
        assert_eq!(number_value(1000.0), json!(1000));
        assert_eq!(number_value(-3.0), json!(-3));
        assert_eq!(number_value(1.5), json!(1.5));
        assert_eq!(number_value(f64::NAN), Value::Null);
    }

    #[test]
    fn values_turn_into_text_as_string_does() {
        assert_eq!(to_js_string(&json!(12)), "12");
        assert_eq!(to_js_string(&json!(true)), "true");
        assert_eq!(to_js_string(&json!("x")), "x");
        assert_eq!(to_js_string(&json!(2.5)), "2.5");
        assert_eq!(to_js_string(&json!(3.0)), "3");
        assert_eq!(to_js_string(&Value::Null), "null");
        assert!(is_truthy(Some(&json!({}))));
        assert!(!is_truthy(Some(&json!(""))));
        assert!(!is_truthy(Some(&json!(0))));
        assert_eq!(utf16_prefix("ab😀c", 3), "ab");
        assert_eq!(utf16_len("a😀"), 3);
    }
}
