//! What Node's hooks get from JavaScript when they read a value a request sent: `Number()`,
//! `String()`, `trim()`, a string's length and `slice()` in UTF-16 units, `Math.round()`,
//! and which values are falsy. The hooks read requests' JSON the way Node's do with these.

use serde_json::{Number, Value};

/// JavaScript's white space and line terminators, as `String.prototype.trim` and `\s` read
/// them.
pub fn is_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{d}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

/// `text.trim()`.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// `text.length`: UTF-16 code units.
pub fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(0, max)`: the longest start of `text` of at most `max` UTF-16 units.
pub fn slice(text: &str, max: usize) -> &str {
    let mut units = 0;
    for (at, c) in text.char_indices() {
        units += c.len_utf16();
        if units > max {
            return &text[..at];
        }
    }
    text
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
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Bool(flag)) => !flag,
        Some(Value::Number(n)) => n.as_f64().is_none_or(|n| n == 0.0 || n.is_nan()),
        Some(Value::String(text)) => text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => false,
    }
}

/// `String(value)` of a value a request sent.
pub fn to_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(n) => number_text(n),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                item => to_string(item),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

fn number_text(n: &Number) -> String {
    match n.as_f64() {
        Some(f) if f.fract() == 0.0 && f.abs() < 1e21 => format!("{f:.0}"),
        _ => n.to_string(),
    }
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

/// `Number(text)`: a decimal, `Infinity`, or a `0x` / `0o` / `0b` integer, around white
/// space; `0` for nothing; `NaN` otherwise.
pub fn string_to_number(text: &str) -> f64 {
    let text = trim(text);
    if text.is_empty() {
        return 0.0;
    }
    let (sign, unsigned) = match text.as_bytes().first() {
        Some(b'-') => (-1.0, &text[1..]),
        Some(b'+') => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    if unsigned == "Infinity" {
        return sign * f64::INFINITY;
    }
    let radix = match text.get(..2) {
        Some("0x" | "0X") => Some(16),
        Some("0o" | "0O") => Some(8),
        Some("0b" | "0B") => Some(2),
        _ => None,
    };
    if let Some(radix) = radix {
        let digits = &text[2..];
        if digits.is_empty() {
            return f64::NAN;
        }
        return digits
            .chars()
            .try_fold(0.0, |total: f64, c| {
                c.to_digit(radix)
                    .map(|d| total * f64::from(radix) + f64::from(d))
            })
            .unwrap_or(f64::NAN);
    }
    if is_decimal(unsigned) {
        unsigned.parse::<f64>().map_or(f64::NAN, |n| sign * n)
    } else {
        f64::NAN
    }
}

/// `digits [. digits] [e [sign] digits]` or `. digits [...]`, with at least one digit.
fn is_decimal(text: &str) -> bool {
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok =
        digits(whole) && digits(fraction) && !(whole.is_empty() && fraction.is_empty());
    let exponent_ok = exponent.is_none_or(|exponent| {
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        !exponent.is_empty() && digits(exponent)
    });
    mantissa_ok && exponent_ok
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

/// A number as a JSON value, as `JSON.stringify` writes it: whole numbers without a
/// fraction.
pub fn number_value(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        // Exact: a whole f64 below 2^53 is a whole i64.
        Value::from(value as i64)
    } else {
        Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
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
