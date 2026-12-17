//! The few JavaScript behaviours the Node server's Kubernetes code leaned on, kept so
//! the rows written here say what Node's said: `parseInt`, how a number is written
//! into JSON, and how a value turns into text.

use serde_json::{Number, Value};

/// JavaScript's `parseInt(text)` (radix 10): leading whitespace, an optional sign,
/// then the longest run of digits. `None` where JavaScript gives `NaN`.
pub fn parse_int(text: &str) -> Option<i64> {
    let trimmed = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let (negative, rest) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    let digits: &str = rest
        .char_indices()
        .find(|(_, c)| !c.is_ascii_digit())
        .map_or(rest, |(index, _)| &rest[..index]);
    if digits.is_empty() {
        return None;
    }
    // A run too long for an i64 saturates; JavaScript's would lose precision instead,
    // and no Kubernetes count is that large.
    let magnitude = digits.parse::<i64>().unwrap_or(i64::MAX);
    Some(if negative { -magnitude } else { magnitude })
}

/// `parseInt(text) || 0`: the count, or 0 when the text holds none.
pub fn parse_int_or_zero(text: &str) -> i64 {
    parse_int(text).unwrap_or(0)
}

/// A number as `JSON.stringify` writes it: a whole number without a fraction.
pub fn number_value(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.007_199_254_740_992e15 {
        // Exact: within the safe-integer range a whole f64 is an exact i64.
        #[allow(clippy::cast_possible_truncation)]
        return Value::Number(Number::from(value as i64));
    }
    Number::from_f64(value).map_or(Value::Null, Value::Number)
}

/// `String(value)` of a JSON scalar, as JavaScript writes it.
pub fn to_js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => {
            if let Some(whole) = number.as_i64() {
                whole.to_string()
            } else if let Some(whole) = number.as_u64() {
                whole.to_string()
            } else {
                let float = number.as_f64().unwrap_or(0.0);
                if float.fract() == 0.0 && float.abs() < 1e21 {
                    format!("{float:.0}")
                } else {
                    float.to_string()
                }
            }
        }
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => to_js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// JavaScript's truthiness of a JSON value.
pub fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// `text.substring(0, max)` by UTF-16 units, never splitting a character.
pub fn utf16_prefix(text: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    for (index, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if units + width > max_units {
            return &text[..index];
        }
        units += width;
    }
    text
}

/// The length of `text` in UTF-16 units (JavaScript's `length`).
pub fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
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
