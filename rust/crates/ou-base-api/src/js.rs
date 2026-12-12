//! The JavaScript conversions Node's `BaseAPI` applies to request values (`String(value)`,
//! `parseInt(text, 10)`), so a list reads the same `skip` and `limit` from a request as Node
//! does.

use serde_json::{Number, Value};

/// Whether `c` is white space to JavaScript (`trim`, `parseInt`, `Number`): Unicode
/// `White_Space` but U+0085, and U+FEFF.
pub(crate) fn is_js_whitespace(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// `String(value)` for a JSON value.
pub(crate) fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => js_number_to_string(n),
        Value::String(s) => s.clone(),
        // `Array.prototype.join`, where a `null` item is empty.
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// `Number.prototype.toString()` for a JSON number.
pub(crate) fn js_number_to_string(n: &Number) -> String {
    match n.as_f64() {
        Some(x) if !n.is_i64() && !n.is_u64() => js_float_to_string(x),
        _ => n.to_string(),
    }
}

/// `Number.prototype.toString()` for a float: the shortest digits that read back as it, as a
/// plain decimal from 1e-6 up to 1e21, and with an exponent (`1e+21`, `1.5e-7`) beyond.
fn js_float_to_string(x: f64) -> String {
    if x == 0.0 {
        // Negative zero too.
        return "0".to_string();
    }
    if (1e-6..1e21).contains(&x.abs()) {
        return format!("{x}");
    }
    let formatted = format!("{x:e}");
    match formatted.split_once('e') {
        Some((mantissa, exponent)) if !exponent.starts_with('-') => {
            format!("{mantissa}e+{exponent}")
        }
        _ => formatted,
    }
}

/// `parseInt(text, 10)`, `None` for `NaN`: white space before it, a sign, then the decimal
/// digits that follow (none is `NaN`), saturating at `i64`'s bounds.
pub(crate) fn js_parse_int(text: &str) -> Option<i64> {
    let text = text.trim_start_matches(is_js_whitespace);
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let digits = unsigned
        .find(|c: char| !c.is_ascii_digit())
        .map_or(unsigned, |end| &unsigned[..end]);
    if digits.is_empty() {
        return None;
    }
    let magnitude = digits.parse::<i64>().unwrap_or(i64::MAX);
    Some(if negative { -magnitude } else { magnitude })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn string_of_a_value_is_what_javascript_makes_of_it() {
        // What `String(JSON.parse(text))` answers in Node, for each value.
        for (value, string) in [
            (json!(null), "null"),
            (json!(true), "true"),
            (json!(false), "false"),
            (json!(12), "12"),
            (json!(-12), "-12"),
            (
                json!(18_446_744_073_709_551_615_u64),
                "18446744073709551615",
            ),
            (json!(12.5), "12.5"),
            (json!(5.0), "5"),
            (json!(-0.0), "0"),
            (json!(0.1), "0.1"),
            (json!(1e20), "100000000000000000000"),
            (json!(1e21), "1e+21"),
            (json!(-2.5e22), "-2.5e+22"),
            (json!(0.000_001), "0.000001"),
            (json!(1.5e-7), "1.5e-7"),
            (json!("text"), "text"),
            (json!([]), ""),
            (json!([5]), "5"),
            (json!([1, null, "a", [2, 3]]), "1,,a,2,3"),
            (json!({"a": 1}), "[object Object]"),
        ] {
            assert_eq!(js_string(&value), string, "{value}");
        }
    }

    #[test]
    fn parse_int_reads_what_javascript_reads() {
        // What `parseInt(text, 10)` answers in Node (`None` for NaN).
        for (text, parsed) in [
            ("12", Some(12)),
            ("  \t\n\u{a0}\u{feff}12", Some(12)),
            ("+12", Some(12)),
            ("-12", Some(-12)),
            ("-0", Some(0)),
            ("12abc", Some(12)),
            ("12.9", Some(12)),
            ("1e3", Some(1)),
            ("0x10", Some(0)),
            ("99999999999999999999", Some(i64::MAX)),
            ("-99999999999999999999", Some(-i64::MAX)),
            ("", None),
            ("abc", None),
            ("-", None),
            ("+-1", None),
            ("\u{85}12", None),
        ] {
            assert_eq!(js_parse_int(text), parsed, "{text:?}");
        }
    }
}
