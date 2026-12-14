//! Values as Node's checks read and write them, where JavaScript's way differs
//! from Rust's: the white space `trim` drops, `slice` by UTF-16 units, numbers
//! read from decimal columns and written back, numbers in JSON, and times
//! read to the millisecond, as node-postgres reads them.

use chrono::{DateTime, Utc};
use ou_sandbox::js::value::{number_to_js_string, string_to_number};
use serde_json::Value;
use std::borrow::Cow;

/// Whether JavaScript's `trim` drops `c`: TAB, VT, FF, SP, U+00A0, U+FEFF,
/// the Unicode space separators, LF, CR, U+2028 and U+2029. Unlike Rust's
/// `trim`, it drops U+FEFF and keeps U+0085.
pub fn is_js_white_space(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// `text.trim()`, as JavaScript trims it.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_white_space)
}

/// `text.slice(0, max_units)` (or `substring`): the first `max_units` UTF-16
/// units of `text`. A character cut in half leaves its high surrogate alone
/// in JavaScript, which goes on as U+FFFD wherever the text is written as
/// UTF-8, as it is here.
pub fn clamp_utf16(text: &str, max_units: usize) -> Cow<'_, str> {
    let mut units = 0;
    for (index, c) in text.char_indices() {
        let before = units;
        units += c.len_utf16();
        if units > max_units {
            return if before < max_units {
                Cow::Owned(format!("{}\u{FFFD}", &text[..index]))
            } else {
                Cow::Borrowed(&text[..index])
            };
        }
    }
    Cow::Borrowed(text)
}

/// A `numeric` column's value as Node's decimal columns read it
/// (`readDecimalColumnValue`): `Number` of its trimmed text, none for a blank
/// or anything not finite (`NaN`, `Infinity`).
pub fn decimal_column_value(text: &str) -> Option<f64> {
    let text = js_trim(text);
    // What JavaScript keeps that Rust's `trim` drops (U+0085) makes the text
    // no number to JavaScript.
    if text.is_empty() || text.trim() != text {
        return None;
    }
    Some(string_to_number(text)).filter(|value| value.is_finite())
}

/// The text a number is written to a `numeric` column as, by Node's decimal
/// columns: none (`NULL`) when it is not finite, else `String(value)`.
pub fn decimal_column_text(value: f64) -> Option<String> {
    value.is_finite().then(|| number_to_js_string(value))
}

/// A number in JSON as `JSON.stringify` writes it: `null` when it is not
/// finite, and without a fraction when it has none (a large one may carry
/// its exponent as `1e300` rather than `1e+300`, the same number to any
/// reader).
pub fn json_number(value: f64) -> Value {
    if !value.is_finite() {
        Value::Null
    } else if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// A time to the millisecond, as Node holds one: node-postgres reads a
/// `timestamptz` to the millisecond, and `new Date()` is one.
pub fn to_ms(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp_millis(at.timestamp_millis()).unwrap_or(at)
}

/// [`to_ms`] of a time that may be missing.
pub fn opt_to_ms(at: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    at.map(to_ms)
}

/// `Date.parse(text)`, in milliseconds; none where JavaScript says NaN.
pub fn date_parse(text: &str) -> Option<i64> {
    let time = ou_sandbox::js::date::parse(text);
    time.is_finite().then_some(time as i64)
}

/// `String(value)` of a JSON value, as JavaScript writes it.
pub fn js_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        // JSON.parse reads every number as a double.
        Value::Number(number) => number_to_js_string(number.as_f64().unwrap_or(f64::NAN)),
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

/// Whether JavaScript takes `value` as false: `null`, `false`, `0` and `""`.
pub fn is_falsy(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(flag) => !flag,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => text.is_empty(),
        Value::Array(_) | Value::Object(_) => false,
    }
}
