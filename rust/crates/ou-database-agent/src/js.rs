//! JavaScript's reading of values, where the contract was written in it: string lengths in
//! UTF-16 code units, `String.prototype.trim`, `Number(value)`.

use serde_json::Value;

/// Whether `c` is white space to JavaScript's `trim` (WhiteSpace and LineTerminator).
pub fn is_js_white_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}'
            | '\u{a}'
            | '\u{b}'
            | '\u{c}'
            | '\u{d}'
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
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_white_space)
}

/// `text.length`: UTF-16 code units.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(0, max)`, never splitting a character that takes two code units.
pub fn utf16_prefix(text: &str, max: usize) -> &str {
    let mut units = 0usize;
    for (index, c) in text.char_indices() {
        units += c.len_utf16();
        if units > max {
            return &text[..index];
        }
    }
    text
}

/// `Number(value)` of a JSON value: `NaN` for what is not a number.
pub fn js_number(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => js_string_to_number(text),
        Some(Value::Bool(true)) => 1.0,
        Some(Value::Bool(false)) | Some(Value::Null) => 0.0,
        _ => f64::NAN,
    }
}

/// `Number(text)`: the trimmed text as a decimal, `0` for none.
pub fn js_string_to_number(text: &str) -> f64 {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    match trimmed {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    let lower = trimmed.to_ascii_lowercase();
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = lower.strip_prefix(prefix) {
            return u64::from_str_radix(digits, radix).map_or(f64::NAN, |n| n as f64);
        }
    }
    // Rust reads "inf", "nan" and "1e" differently from JavaScript: only digits, a sign,
    // a point and an exponent are a number.
    let is_decimal = trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'));
    if !is_decimal {
        return f64::NAN;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

/// `/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i`.
pub fn is_js_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_read_as_javascript_reads_them() {
        assert_eq!(js_trim("\u{feff} a \n"), "a");
        assert_eq!(utf16_len("a\u{1f600}"), 3);
        assert_eq!(utf16_prefix("ab\u{1f600}c", 3), "ab");
        assert_eq!(js_number(Some(&json!("12"))), 12.0);
        assert_eq!(js_number(Some(&json!(""))), 0.0);
        assert!(js_number(Some(&json!("inf"))).is_nan());
        assert!(js_number(None).is_nan());
        assert!(js_number(Some(&json!([1]))).is_nan());
        assert!(is_js_uuid("0B6B4FD3-4d3f-4f2e-9f43-6a1e2f3b4c5d"));
        assert!(!is_js_uuid("0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5"));
    }
}
