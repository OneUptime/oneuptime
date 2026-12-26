//! How Node's inventory writers read and wrote numbers: JavaScript's `Number(text)`,
//! `String(number)` and `JSON.stringify(number)`, so a value an agent sends is read,
//! compared and stored as Node read, compared and stored it.

use chrono::{DateTime, NaiveDate, NaiveDateTime, SubsecRound, Utc};
use serde_json::Value;

/// JavaScript's `Number(text)` (`ou_config::js::number`).
pub fn js_number(text: &str) -> f64 {
    ou_config::js::number(text)
}

/// JavaScript's `parseInt(text, 10)`: `None` (`NaN`) when there are no leading digits.
pub fn js_parse_int(text: &str) -> Option<f64> {
    let parsed = ou_config::js::parse_int(text, Some(10));
    (!parsed.is_nan()).then_some(parsed)
}

/// JavaScript's `Number.parseFloat(text)`: finite result or `None`.
pub fn js_parse_float(text: &str) -> Option<f64> {
    let parsed = ou_config::js::parse_float(text);
    parsed.is_finite().then_some(parsed)
}

/// JavaScript's `String(number)` (`ou_config::js::number_to_string`).
pub fn js_number_to_string(value: f64) -> String {
    ou_config::js::number_to_string(value)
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

/// A JavaScript number as the JSON value Node stored (`ou_config::js::json_number`).
pub fn js_number_value(value: f64) -> Value {
    ou_config::js::json_number(value)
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
    let text = ou_config::js::trim(text);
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
    // `%z` reads an offset in digits.
    let zulu = text.strip_suffix('Z').map(|at| format!("{at}+0000"));
    let text = zulu.as_deref().unwrap_or(text);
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
