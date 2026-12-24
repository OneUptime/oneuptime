//! JavaScript conversions the workflow steps share with Node.
//!
//! Node's steps read their settings with JavaScript: `Number(x)`,
//! `String(x)`, `parseFloat(x)`, `JSON.stringify(x)`, `trim()`. What those
//! conversions make of a value decides which branch a step takes, so the Rust
//! steps convert the JSON values they are handed the same way.
//!
//! One difference is left on purpose: `serde_json` keeps an object's keys in
//! sorted order (the workspace does not enable `preserve_order`), so
//! [`json_stringify`] writes them sorted where `JSON.stringify` keeps the
//! order they arrived in.

use ou_config::{TextRoom, TextTooLong};
use serde_json::Value;

/// ECMAScript WhiteSpace or LineTerminator: what `trim()` removes and `\s`
/// matches. Rust's `char::is_whitespace` adds U+0085 and leaves out U+FEFF.
pub(crate) fn is_js_whitespace(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// `String.prototype.trim`.
pub(crate) fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// `Number(text)`: ECMAScript StringToNumber.
pub(crate) fn string_to_number(text: &str) -> f64 {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    match non_decimal_integer(trimmed) {
        Some(value) => value,
        None => decimal_literal(trimmed).unwrap_or(f64::NAN),
    }
}

/// `0x1F`, `0o17` and `0b101`: unsigned, no separators.
fn non_decimal_integer(text: &str) -> Option<f64> {
    let radix = match text.get(..2) {
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => return None,
    };
    let digits = &text[2..];
    if digits.is_empty() {
        return None;
    }
    let mut value: u128 = 0;
    let mut overflowed = false;
    let mut approximate: f64 = 0.0;
    for c in digits.chars() {
        let digit = c.to_digit(radix)?;
        approximate = approximate * f64::from(radix) + f64::from(digit);
        match value
            .checked_mul(u128::from(radix))
            .and_then(|v| v.checked_add(u128::from(digit)))
        {
            Some(next) => value = next,
            None => overflowed = true,
        }
    }
    // Exact (one rounding) while the digits fit in 128 bits.
    Some(if overflowed {
        approximate
    } else {
        value as f64
    })
}

/// `[+-] (Infinity | digits [. digits] [e [+-] digits] | . digits [e ...])`.
fn decimal_literal(text: &str) -> Option<f64> {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    if unsigned == "Infinity" {
        return Some(if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    if !is_unsigned_decimal(unsigned) {
        return None;
    }
    text.parse::<f64>().ok()
}

fn all_digits(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit())
}

fn is_unsigned_decimal(text: &str) -> bool {
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if !all_digits(whole) || !all_digits(fraction) || (whole.is_empty() && fraction.is_empty()) {
        return false;
    }
    match exponent {
        None => true,
        Some(exponent) => {
            let digits = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
            !digits.is_empty() && all_digits(digits)
        }
    }
}

/// `parseFloat(text)`: the longest leading decimal literal, or NaN.
pub(crate) fn parse_float(text: &str) -> f64 {
    let text = text.trim_start_matches(is_js_whitespace);
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let sign_len = text.len() - unsigned.len();
    if unsigned.starts_with("Infinity") {
        return if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let bytes = unsigned.as_bytes();
    let count_digits = |from: usize| {
        bytes[from..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let whole = count_digits(0);
    let mut end = whole;
    if bytes.get(end) == Some(&b'.') {
        let fraction = count_digits(end + 1);
        if whole + fraction > 0 {
            end += 1 + fraction;
        }
    }
    if end == 0 || unsigned[..end] == *"." {
        return f64::NAN;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let signed = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let digits = count_digits(end + 1 + signed);
        if digits > 0 {
            end += 1 + signed + digits;
        }
    }
    text[..sign_len + end].parse::<f64>().unwrap_or(f64::NAN)
}

/// `String(number)`: ECMAScript Number::toString in base 10.
pub(crate) fn number_to_string(number: f64) -> String {
    if number.is_nan() {
        return "NaN".to_string();
    }
    if number == 0.0 {
        return "0".to_string();
    }
    if number.is_infinite() {
        return if number > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_string();
    }
    if number < 0.0 {
        return format!("-{}", number_to_string(-number));
    }
    // Rust writes the shortest digits that read back as the same number,
    // as JavaScript does; only where the decimal point goes differs.
    let scientific = format!("{number:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i64;
    let n = exponent.parse::<i64>().unwrap_or(0) + 1;
    if k <= n && n <= 21 {
        return format!("{digits}{}", "0".repeat((n - k) as usize));
    }
    if 0 < n && n <= 21 {
        let (int, frac) = digits.split_at(n as usize);
        return format!("{int}.{frac}");
    }
    if -6 < n && n <= 0 {
        return format!("0.{}{digits}", "0".repeat((-n) as usize));
    }
    let sign = if n - 1 < 0 { '-' } else { '+' };
    let (first, rest) = digits.split_at(1);
    let dot = if rest.is_empty() { "" } else { "." };
    format!("{first}{dot}{rest}e{sign}{}", (n - 1).abs())
}

fn json_number(number: &serde_json::Number) -> f64 {
    number.as_f64().unwrap_or(f64::NAN)
}

/// `String(value)` for a JSON value: an array is its items joined with `,`
/// (null as nothing), an object `[object Object]`.
pub(crate) fn value_to_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => number_to_string(json_number(n)),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => value_to_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// `Number(value)` for a JSON value.
pub(crate) fn value_to_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => json_number(n),
        other => string_to_number(&value_to_string(other)),
    }
}

/// Whether a JSON value is truthy in JavaScript.
pub(crate) fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => {
            let n = json_number(n);
            n != 0.0 && !n.is_nan()
        }
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `value?.toString()`: JavaScript's `toString()`; None for null or nothing.
pub(crate) fn to_string_unless_null(value: Option<&Value>) -> Option<String> {
    value.filter(|value| !value.is_null()).map(value_to_string)
}

/// `value ? value.toString() : ""`.
pub(crate) fn truthy_to_string(value: Option<&Value>) -> String {
    value
        .filter(|value| is_truthy(value))
        .map(value_to_string)
        .unwrap_or_default()
}

/// `toText` and `formatValueAsText` of Node's steps: nothing as "", text as
/// itself, numbers and true or false as JavaScript writes them, anything
/// else as JSON.
pub(crate) fn to_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(value @ (Value::Bool(_) | Value::Number(_))) => value_to_string(value),
        Some(value) => json_stringify(value),
    }
}

/// The [`to_text`] of each item, `delimiter` between them.
///
/// # Errors
/// When there is no `room` for all of it.
pub(crate) fn join_texts(
    items: &[Value],
    delimiter: &str,
    room: &TextRoom,
) -> Result<String, TextTooLong> {
    let mut joined = String::new();
    for (index, item) in items.iter().enumerate() {
        let text = to_text(Some(item));
        let between = if index > 0 { delimiter } else { "" };
        room.take(between.len() + text.len())?;
        joined.push_str(between);
        joined.push_str(&text);
    }
    Ok(joined)
}

/// `unescapeDelimiter` of Node's steps: `\n`, `\r` and `\t` written out
/// become the characters.
pub(crate) fn unescape_delimiter(raw: &str) -> String {
    raw.replace("\\n", "\n")
        .replace("\\r", "\r")
        .replace("\\t", "\t")
}

/// `JSON.stringify(value)`, numbers written as JavaScript writes them
/// (`5`, not `5.0`; `1e+21`). Keys are in `serde_json`'s order (see the
/// module documentation).
pub(crate) fn json_stringify(value: &Value) -> String {
    let mut out = String::new();
    write_json(value, &mut out);
    out
}

fn write_json(value: &Value, out: &mut String) {
    match value {
        Value::Number(n) => out.push_str(&number_to_string(json_number(n))),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                write_json(item, out);
            }
            out.push('}');
        }
        // Null, booleans and strings are written as serde_json writes them,
        // which escapes text exactly as JSON.stringify does.
        other => out.push_str(&other.to_string()),
    }
}

/// UTF-16 code units: what JavaScript's `length` counts.
pub(crate) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The start of `text`, at most `units` UTF-16 units of it, ending on a
/// whole character (JavaScript's `slice(0, units)` keeps half of an emoji
/// cut in two; Rust text cannot hold half a character).
pub(crate) fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut used = 0;
    for (index, c) in text.char_indices() {
        used += c.len_utf16();
        if used > units {
            return &text[..index];
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn whitespace_is_javascripts() {
        assert!(is_js_whitespace('\u{FEFF}'));
        assert!(is_js_whitespace('\u{2028}'));
        assert!(is_js_whitespace('\u{A0}'));
        assert!(is_js_whitespace('\t'));
        assert!(!is_js_whitespace('\u{85}'));
        assert!(!is_js_whitespace('x'));
        assert_eq!(js_trim("\u{FEFF} a b \n"), "a b");
    }

    #[test]
    fn strings_become_numbers_as_number_reads_them() {
        let cases: &[(&str, f64)] = &[
            ("", 0.0),
            ("   ", 0.0),
            (" 12 ", 12.0),
            ("1e3", 1000.0),
            ("1E-2", 0.01),
            ("+5", 5.0),
            ("-2.5", -2.5),
            (".5", 0.5),
            ("5.", 5.0),
            ("0x10", 16.0),
            ("0X1f", 31.0),
            ("0o17", 15.0),
            ("0b101", 5.0),
            ("Infinity", f64::INFINITY),
            ("+Infinity", f64::INFINITY),
            ("-Infinity", f64::NEG_INFINITY),
            ("00012", 12.0),
        ];
        for (text, expected) in cases {
            assert_eq!(string_to_number(text), *expected, "{text:?}");
        }
        for text in [
            "abc", "0x", "0xg", "-0x10", "1e", "e5", ".", "1.2.3", "inf", "NaN", "1_000", "+-1",
            "1e+", "12abc",
        ] {
            assert!(string_to_number(text).is_nan(), "{text:?}");
        }
        assert!(string_to_number("-0").is_sign_negative());
        // Past 128 bits the digits are added up as floating point.
        let huge = format!("0x{}", "f".repeat(40));
        assert!((string_to_number(&huge) - 16f64.powi(40)).abs() / 16f64.powi(40) < 1e-12);
    }

    #[test]
    fn parse_float_reads_the_longest_number_in_front() {
        let cases: &[(&str, f64)] = &[
            ("5min", 5.0),
            ("  7.5 hours", 7.5),
            ("1e3x", 1000.0),
            ("1e", 1.0),
            ("1e+", 1.0),
            ("2E-1", 0.2),
            ("-.5", -0.5),
            ("5.", 5.0),
            ("1.5.3", 1.5),
            ("0x10", 0.0),
            ("Infinityx", f64::INFINITY),
            ("-Infinity", f64::NEG_INFINITY),
        ];
        for (text, expected) in cases {
            assert_eq!(parse_float(text), *expected, "{text:?}");
        }
        for text in ["", "abc", ".", "-", ".e1", "+.", "e5"] {
            assert!(parse_float(text).is_nan(), "{text:?}");
        }
    }

    #[test]
    fn numbers_are_written_as_javascript_writes_them() {
        let cases: &[(f64, &str)] = &[
            (0.0, "0"),
            (-0.0, "0"),
            (5.0, "5"),
            (-5.5, "-5.5"),
            (123.456, "123.456"),
            (1e21, "1e+21"),
            (1.5e21, "1.5e+21"),
            (1e20, "100000000000000000000"),
            (0.000001, "0.000001"),
            (1e-7, "1e-7"),
            (1.25e-7, "1.25e-7"),
            (12_345_678_901_234_567_890.0, "12345678901234567000"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ];
        for (number, expected) in cases {
            assert_eq!(number_to_string(*number), *expected, "{number:?}");
        }
    }

    #[test]
    fn json_values_convert_as_string_and_number_convert_them() {
        assert_eq!(value_to_string(&json!(null)), "null");
        assert_eq!(value_to_string(&json!(true)), "true");
        assert_eq!(value_to_string(&json!(5.0)), "5");
        assert_eq!(value_to_string(&json!("x")), "x");
        assert_eq!(value_to_string(&json!([1, null, "a", [2, 3]])), "1,,a,2,3");
        assert_eq!(value_to_string(&json!({ "a": 1 })), "[object Object]");

        assert_eq!(value_to_number(&json!(null)), 0.0);
        assert_eq!(value_to_number(&json!(true)), 1.0);
        assert_eq!(value_to_number(&json!(false)), 0.0);
        assert_eq!(value_to_number(&json!(2.5)), 2.5);
        assert_eq!(value_to_number(&json!(" 7 ")), 7.0);
        assert_eq!(value_to_number(&json!([])), 0.0);
        assert_eq!(value_to_number(&json!([9])), 9.0);
        assert!(value_to_number(&json!({})).is_nan());

        for falsy in [json!(null), json!(false), json!(0), json!(-0.0), json!("")] {
            assert!(!is_truthy(&falsy), "{falsy}");
        }
        for truthy in [json!(true), json!(1), json!("0"), json!([]), json!({})] {
            assert!(is_truthy(&truthy), "{truthy}");
        }
    }

    #[test]
    fn step_arguments_read_as_text_as_node_reads_them() {
        assert_eq!(to_string_unless_null(None), None);
        assert_eq!(to_string_unless_null(Some(&json!(null))), None);
        assert_eq!(
            to_string_unless_null(Some(&json!(0))),
            Some("0".to_string())
        );
        assert_eq!(truthy_to_string(Some(&json!(0))), "");
        assert_eq!(truthy_to_string(Some(&json!(7))), "7");
        assert_eq!(to_text(None), "");
        assert_eq!(to_text(Some(&json!(null))), "");
        assert_eq!(to_text(Some(&json!("a"))), "a");
        assert_eq!(to_text(Some(&json!(2.0))), "2");
        assert_eq!(to_text(Some(&json!(false))), "false");
        assert_eq!(
            to_text(Some(&json!([1, { "a": null }]))),
            "[1,{\"a\":null}]"
        );
        assert_eq!(unescape_delimiter("\\t|\\n|\\r|\\x"), "\t|\n|\r|\\x");
    }

    #[test]
    fn json_is_written_as_json_stringify_writes_it() {
        assert_eq!(
            json_stringify(&json!({ "b": [1.0, 2.5, null, true], "a": "q\"\n" })),
            r#"{"a":"q\"\n","b":[1,2.5,null,true]}"#
        );
        assert_eq!(json_stringify(&json!([])), "[]");
        assert_eq!(utf16_len("a\u{1F600}"), 3);
    }
}
