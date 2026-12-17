//! How Node's inventory writers read and wrote numbers: JavaScript's `Number(text)`,
//! `String(number)` and `JSON.stringify(number)`, so a value an agent sends is read,
//! compared and stored as Node read, compared and stored it.

use crate::pipelines::trim_js;
use chrono::{DateTime, NaiveDate, NaiveDateTime, SubsecRound, Utc};
use serde_json::Value;

/// JavaScript's `Number(text)`: the text without its surrounding white space read as
/// a decimal (`1e3`, `.5`, `-2`), `Infinity`, or an unsigned `0x` / `0o` / `0b`
/// literal; empty text is `0`, anything else `NaN`.
pub fn js_number(text: &str) -> f64 {
    let text = trim_js(text);
    if text.is_empty() {
        return 0.0;
    }
    if let Some(value) = radix_literal(text) {
        return value;
    }
    let (sign, unsigned) = match text.as_bytes().first() {
        Some(b'-') => (-1.0, &text[1..]),
        Some(b'+') => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    if unsigned == "Infinity" {
        return sign * f64::INFINITY;
    }
    if !is_decimal_literal(unsigned) {
        return f64::NAN;
    }
    unsigned
        .parse::<f64>()
        .map(|value| sign * value)
        .unwrap_or(f64::NAN)
}

// `0x1f`, `0o17`, `0b101`: `None` when the text is not one (and `Some(NaN)` when it
// starts like one but has a digit its base does not).
fn radix_literal(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'0' {
        return None;
    }
    let radix = match bytes[1] {
        b'x' | b'X' => 16,
        b'o' | b'O' => 8,
        b'b' | b'B' => 2,
        _ => return None,
    };
    let digits = &text[2..];
    if digits.is_empty() {
        return Some(f64::NAN);
    }
    let mut value = 0.0f64;
    for ch in digits.chars() {
        match ch.to_digit(radix) {
            Some(digit) => value = value * f64::from(radix) + f64::from(digit),
            None => return Some(f64::NAN),
        }
    }
    Some(value)
}

// `StrUnsignedDecimalLiteral`: digits with an optional fraction (at least one digit
// in all), then an optional exponent.
fn is_decimal_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut digits = 0;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
        digits += 1;
    }
    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return false;
    }
    if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
        index += 1;
        if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
            index += 1;
        }
        let exponent_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == exponent_start {
            return false;
        }
    }
    index == bytes.len()
}

/// JavaScript's `parseInt(text, 10)`: leading white space skipped, an optional sign,
/// then the decimal digits that follow; `None` (`NaN`) when there are none.
pub fn js_parse_int(text: &str) -> Option<f64> {
    let text = text.trim_start_matches(crate::pipelines::is_js_whitespace);
    let (sign, unsigned) = match text.as_bytes().first() {
        Some(b'-') => (-1.0, &text[1..]),
        Some(b'+') => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    let digits: &str = &unsigned[..unsigned
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(unsigned.len())];
    if digits.is_empty() {
        return None;
    }
    digits.parse::<f64>().ok().map(|value| sign * value)
}

/// JavaScript's `Number.parseFloat(text)`: leading white space skipped, then the longest
/// decimal the text starts with (`12.5 GB` is `12.5`); `None` when it starts with none, or
/// with one no number holds.
pub fn js_parse_float(text: &str) -> Option<f64> {
    let text = crate::pipelines::trim_js(text);
    let bytes = text.as_bytes();
    let digits_from = |from: usize| {
        bytes
            .get(from..)
            .unwrap_or_default()
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
    };
    let sign = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let whole = digits_from(sign);
    let mut end = sign + whole;
    let mut fraction = 0;
    if bytes.get(end) == Some(&b'.') {
        fraction = digits_from(end + 1);
        if whole + fraction > 0 {
            end += 1 + fraction;
        }
    }
    if whole + fraction == 0 {
        return None;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let signed = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exponent = digits_from(end + 1 + signed);
        if exponent > 0 {
            end += 1 + signed + exponent;
        }
    }
    text.get(..end)?
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

/// JavaScript's `String(number)`: `NaN`, `Infinity`, an integer without a fraction,
/// and the shortest digits that read back as the same number, in exponent form
/// below `1e-6` and from `1e21`.
pub fn js_number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    // Rust's `{:e}` writes the shortest digits that read back as the same number.
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let exponent: i64 = exponent.parse().unwrap_or(0);
    let k = digits.len() as i64;
    let n = exponent + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        let (whole, fraction) = digits.split_at(n as usize);
        format!("{whole}.{fraction}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let exponent_sign = if n - 1 < 0 { "-" } else { "+" };
        let (first, rest) = digits.split_at(1);
        if rest.is_empty() {
            format!("{first}e{exponent_sign}{}", (n - 1).abs())
        } else {
            format!("{first}.{rest}e{exponent_sign}{}", (n - 1).abs())
        }
    };
    format!("{sign}{body}")
}

/// `JSON.stringify(number)`: [`js_number_to_string`], and `null` for `NaN` and the
/// infinities.
pub fn js_number_to_json(value: f64) -> String {
    if value.is_finite() {
        js_number_to_string(value)
    } else {
        "null".to_string()
    }
}

/// A JavaScript number as the JSON value Node stored: a whole number as an integer
/// (`4`, not `4.0`), `null` for `NaN` and the infinities.
pub fn js_number_value(value: f64) -> Value {
    if !value.is_finite() {
        return Value::Null;
    }
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        return Value::from(value as i64);
    }
    serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

/// A `Date` as JavaScript holds one: to the millisecond.
pub fn js_date(at: DateTime<Utc>) -> DateTime<Utc> {
    at.trunc_subsecs(3)
}

/// `OneUptimeDate.fromString(text)` for the times the agents write: ISO 8601 with a
/// `T` or a space, with or without seconds, a fraction and an offset (`Z`, `+02:00`,
/// `+0000`), Docker's `2024-01-15 10:30:00 +0000 UTC`, and a date alone. A time
/// without an offset is the server's: UTC. `None` for anything else (Node's
/// invalid date).
pub fn parse_js_date(text: &str) -> Option<DateTime<Utc>> {
    let text = trim_js(text);
    if text.is_empty() {
        return None;
    }
    // Docker's `--format` times end in the zone's name after the offset.
    let text = text
        .strip_suffix(" UTC")
        .or_else(|| text.strip_suffix(" GMT"))
        .unwrap_or(text);
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Some(js_date(at.with_timezone(&Utc)));
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f%z",
        "%Y-%m-%d %H:%M:%S%.f%z",
        "%Y-%m-%d %H:%M:%S%.f %z",
        "%Y-%m-%dT%H:%M%z",
        "%Y-%m-%d %H:%M%z",
    ] {
        if let Ok(at) = DateTime::parse_from_str(text, format) {
            return Some(js_date(at.with_timezone(&Utc)));
        }
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(at) = NaiveDateTime::parse_from_str(text, format) {
            return Some(js_date(at.and_utc()));
        }
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .ok()
        .and_then(|day| day.and_hms_opt(0, 0, 0))
        .map(|at| at.and_utc())
}

/// JavaScript's default sort of strings: by their UTF-16 code units.
pub fn js_string_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_text_as_number_does() {
        assert_eq!(js_number("3"), 3.0);
        assert_eq!(js_number(" 1800000000 "), 1_800_000_000.0);
        assert_eq!(js_number(""), 0.0);
        assert_eq!(js_number("  "), 0.0);
        assert_eq!(js_number("1e3"), 1000.0);
        assert_eq!(js_number(".5"), 0.5);
        assert_eq!(js_number("5."), 5.0);
        assert_eq!(js_number("-2"), -2.0);
        assert_eq!(js_number("0x10"), 16.0);
        assert_eq!(js_number("0b101"), 5.0);
        assert_eq!(js_number("Infinity"), f64::INFINITY);
        assert!(js_number("-0x10").is_nan());
        assert!(js_number("inf").is_nan());
        assert!(js_number("NaN").is_nan());
        assert!(js_number("12abc").is_nan());
        assert!(js_number("1_000").is_nan());
        assert!(js_number("e5").is_nan());
        assert!(js_number(".").is_nan());
    }

    #[test]
    fn parses_floats_as_parse_float_does() {
        assert_eq!(js_parse_float("8192"), Some(8192.0));
        assert_eq!(js_parse_float(" 12.5 GB"), Some(12.5));
        assert_eq!(js_parse_float("-.5"), Some(-0.5));
        assert_eq!(js_parse_float("5."), Some(5.0));
        assert_eq!(js_parse_float("1e3x"), Some(1000.0));
        assert_eq!(js_parse_float("1e"), Some(1.0));
        assert_eq!(js_parse_float("2e-2"), Some(0.02));
        assert_eq!(js_parse_float(""), None);
        assert_eq!(js_parse_float("."), None);
        assert_eq!(js_parse_float("-"), None);
        assert_eq!(js_parse_float("abc"), None);
        assert_eq!(js_parse_float("Infinity"), None);
        assert_eq!(js_parse_float("1e999"), None);
    }

    #[test]
    fn parses_ints_as_parse_int_does() {
        assert_eq!(js_parse_int("3"), Some(3.0));
        assert_eq!(js_parse_int("3 services"), Some(3.0));
        assert_eq!(js_parse_int("  -4x"), Some(-4.0));
        assert_eq!(js_parse_int("abc"), None);
        assert_eq!(js_parse_int(""), None);
        assert_eq!(js_parse_int("1.9"), Some(1.0));
    }

    #[test]
    fn writes_numbers_as_string_does() {
        assert_eq!(js_number_to_string(4.0), "4");
        assert_eq!(js_number_to_string(-4.0), "-4");
        assert_eq!(js_number_to_string(1.5), "1.5");
        assert_eq!(js_number_to_string(0.1), "0.1");
        assert_eq!(js_number_to_string(0.000001), "0.000001");
        assert_eq!(js_number_to_string(0.0000001), "1e-7");
        assert_eq!(js_number_to_string(1.5e-7), "1.5e-7");
        assert_eq!(js_number_to_string(1e21), "1e+21");
        assert_eq!(js_number_to_string(1.25e22), "1.25e+22");
        assert_eq!(js_number_to_string(1e20), "100000000000000000000");
        assert_eq!(js_number_to_string(123456789.125), "123456789.125");
        assert_eq!(js_number_to_string(-0.0), "0");
        assert_eq!(js_number_to_string(f64::NAN), "NaN");
        assert_eq!(js_number_to_json(f64::NAN), "null");
        assert_eq!(js_number_to_string(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn stores_whole_numbers_as_integers() {
        assert_eq!(js_number_value(4.0).to_string(), "4");
        assert_eq!(js_number_value(1.5).to_string(), "1.5");
        assert_eq!(js_number_value(f64::NAN), Value::Null);
    }

    #[test]
    fn reads_the_times_agents_write() {
        let at = |text: &str| parse_js_date(text).map(|at| at.to_rfc3339());
        assert_eq!(
            at("2024-01-15 10:30:00 +0000 UTC").as_deref(),
            Some("2024-01-15T10:30:00+00:00")
        );
        assert_eq!(
            at("2026-09-24 23:26:39.057123 +0000 UTC").as_deref(),
            Some("2026-09-24T23:26:39.057+00:00")
        );
        assert_eq!(
            at("2024-01-15T10:30:00.123456789Z").as_deref(),
            Some("2024-01-15T10:30:00.123+00:00")
        );
        assert_eq!(
            at("2024-01-15T10:30:00+02:00").as_deref(),
            Some("2024-01-15T08:30:00+00:00")
        );
        assert_eq!(
            at("2024-01-15 10:30:00").as_deref(),
            Some("2024-01-15T10:30:00+00:00")
        );
        assert_eq!(
            at("2024-01-15T10:30").as_deref(),
            Some("2024-01-15T10:30:00+00:00")
        );
        assert_eq!(
            at("2024-01-15").as_deref(),
            Some("2024-01-15T00:00:00+00:00")
        );
        assert_eq!(at("garbage"), None);
        assert_eq!(at("2024-02-30T10:00:00Z"), None);
        assert_eq!(at(""), None);
    }

    #[test]
    fn sorts_by_utf16_units() {
        // By code point U+1F600 sorts after U+FF5E; by UTF-16 unit, before it.
        assert_eq!(
            js_string_cmp("\u{1F600}", "\u{FF5E}"),
            std::cmp::Ordering::Less
        );
        assert_eq!(js_string_cmp("a", "b"), std::cmp::Ordering::Less);
    }
}
