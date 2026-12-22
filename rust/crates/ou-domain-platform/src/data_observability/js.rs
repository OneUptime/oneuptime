//! Values as Node's checks read and write them, where JavaScript's way differs
//! from Rust's: the white space `trim` drops, `slice` by UTF-16 units, numbers
//! read from decimal columns and written back, numbers in JSON, and times
//! read to the millisecond, as node-postgres reads them.

use chrono::{DateTime, Utc};
use serde_json::Value;
use std::borrow::Cow;

/// Whether JavaScript's `trim` drops `c` (`ou_config::js::is_whitespace`).
pub fn is_js_white_space(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// `text.trim()`, as JavaScript trims it (`ou_config::js::trim`).
pub fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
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
    if text.is_empty() {
        return None;
    }
    Some(ou_config::js::number(text)).filter(|value| value.is_finite())
}

/// The text a number is written to a `numeric` column as, by Node's decimal
/// columns: none (`NULL`) when it is not finite, else `String(value)`.
pub fn decimal_column_text(value: f64) -> Option<String> {
    value
        .is_finite()
        .then(|| ou_config::js::number_to_string(value))
}

/// A number in JSON as `JSON.stringify` writes it (`ou_config::js::json_number`).
pub fn json_number(value: f64) -> Value {
    ou_config::js::json_number(value)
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

/// `String(value)` of a JSON value (`ou_config::js::value_to_string`).
pub fn js_string(value: &Value) -> String {
    ou_config::js::value_to_string(value)
}

/// Whether JavaScript takes `value` as false: `null`, `false`, `0` and `""`.
pub fn is_falsy(value: &Value) -> bool {
    !ou_config::js::truthy(value)
}
