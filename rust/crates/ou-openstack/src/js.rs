//! The JavaScript behaviours Node's OpenStack code leaned on beyond those of
//! `ou_kubernetes::js_builtins`: `Number.parseFloat`, `Number.parseInt` of any value, its
//! truthiness of text, and `Date.prototype.toISOString`.

use chrono::{DateTime, SecondsFormat, Utc};
use ou_kubernetes::js::to_js_string;
use ou_kubernetes::js_builtins::is_js_white_space;
use serde_json::Value;

/// `Number.parseFloat(text)`: leading white space, then the longest prefix that is a decimal
/// literal (`"1e3px"` is 1000, `".5"` is 0.5, `"-Infinity"` is -Infinity); `NaN` for text
/// with none.
pub fn parse_float(text: &str) -> f64 {
    let text = text.trim_start_matches(is_js_white_space);
    let bytes = text.as_bytes();
    let mut end = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        end = 1;
    }
    if text[end..].starts_with("Infinity") {
        return if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let digits = |from: usize| {
        bytes[from..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
    };
    let whole = digits(end);
    end += whole;
    let mut fraction = 0;
    if bytes.get(end) == Some(&b'.') {
        fraction = digits(end + 1);
        if whole > 0 || fraction > 0 {
            end += 1 + fraction;
        }
    }
    if whole == 0 && fraction == 0 {
        return f64::NAN;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let mut at = end + 1;
        if matches!(bytes.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        let exponent = digits(at);
        if exponent > 0 {
            end = at + exponent;
        }
    }
    text[..end].parse::<f64>().unwrap_or(f64::NAN)
}

/// `Number.parseInt(text, 10)`: leading white space, an optional sign, then the longest run
/// of digits; `NaN` for text with none.
pub fn parse_int(text: &str) -> f64 {
    let text = text.trim_start_matches(is_js_white_space);
    let (negative, rest) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let length = rest.bytes().take_while(u8::is_ascii_digit).count();
    if length == 0 {
        return f64::NAN;
    }
    let magnitude = rest[..length].parse::<f64>().unwrap_or(f64::NAN);
    if negative {
        -magnitude
    } else {
        magnitude
    }
}

/// `typeof value === "number" ? value : Number.parseFloat(String(value))`, finite or `None`:
/// Node's `toNumberOrNull`.
pub fn to_number_or_null(value: Option<&Value>) -> Option<f64> {
    let parsed = match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(other) => parse_float(&to_js_string(other)),
        None => f64::NAN,
    };
    parsed.is_finite().then_some(parsed)
}

/// `typeof value === "number" ? value : Number.parseInt(String(value), 10)`, finite and not
/// below 0, or `None`: Node's `toAmount`.
pub fn to_amount(value: Option<&Value>) -> Option<f64> {
    let amount = match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(other) => parse_int(&to_js_string(other)),
        None => f64::NAN,
    };
    (amount.is_finite() && amount >= 0.0).then_some(amount)
}

/// `text || null`: text that is there and not empty.
pub fn non_empty(text: Option<&str>) -> Option<&str> {
    text.filter(|text| !text.is_empty())
}

/// `date.toISOString()`.
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `new Date(time).toISOString()` of a time in milliseconds: a year past 9999 or before 0 is
/// written with its sign and six digits, as JavaScript writes it, out to the last day a Date
/// holds (+275760-09-13); `None` where JavaScript throws, for a time that is no date.
pub fn iso_of_time(time: f64) -> Option<String> {
    if !time.is_finite() || time.abs() > 8.64e15 {
        return None;
    }
    const DAY: i64 = 86_400_000;
    let time = time.trunc() as i64;
    let (year, month, day) = civil_from_days(time.div_euclid(DAY));
    let of_day = time.rem_euclid(DAY);
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        format!(
            "{}{:06}",
            if year < 0 { '-' } else { '+' },
            year.unsigned_abs()
        )
    };
    Some(format!(
        "{year}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        of_day / 3_600_000,
        of_day / 60_000 % 60,
        of_day / 1000 % 60,
        of_day % 1000
    ))
}

/// The proleptic Gregorian date of a day counted from 1970-01-01 (Hinnant's `civil_from_days`),
/// for any day a Date holds.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Whether JavaScript reads a JSON value as true.
pub fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// What Node's `new Date(time).toISOString()` wrote, out to the last days a Date holds.
    #[test]
    fn writes_a_time_as_to_iso_string_does() {
        for (time, node) in [
            (8.64e15, "+275760-09-13T00:00:00.000Z"),
            (-8.64e15, "-271821-04-20T00:00:00.000Z"),
            (-1.0, "1969-12-31T23:59:59.999Z"),
            (0.0, "1970-01-01T00:00:00.000Z"),
            (-62_167_219_200_000.0, "0000-01-01T00:00:00.000Z"),
            (-62_167_219_200_001.0, "-000001-12-31T23:59:59.999Z"),
            (253_402_300_800_000.0, "+010000-01-01T00:00:00.000Z"),
            (253_402_300_799_999.0, "9999-12-31T23:59:59.999Z"),
            (951_782_400_000.0, "2000-02-29T00:00:00.000Z"),
            (1_798_675_200_000.5, "2026-12-31T00:00:00.000Z"),
            (0.9, "1970-01-01T00:00:00.000Z"),
            (-62_198_755_200_000.0, "-000001-01-01T00:00:00.000Z"),
        ] {
            assert_eq!(iso_of_time(time).as_deref(), Some(node), "{time}");
        }
        for time in [8.64e15 + 1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(iso_of_time(time), None, "{time}");
        }
    }

    #[test]
    fn reads_floats_as_parse_float_does() {
        for (text, expected) in [
            ("12", 12.0),
            ("  12.5 GB", 12.5),
            ("1e3px", 1000.0),
            (".5", 0.5),
            ("5.", 5.0),
            ("-0.25", -0.25),
            ("+7", 7.0),
            ("1e", 1.0),
            ("1e+", 1.0),
            ("2E-1", 0.2),
            ("0x10", 0.0),
            ("Infinity", f64::INFINITY),
            ("-Infinity", f64::NEG_INFINITY),
        ] {
            assert_eq!(parse_float(text), expected, "{text}");
        }
        for text in ["", " ", ".", "-", "e5", "abc", "+.e1", "infinity"] {
            assert!(parse_float(text).is_nan(), "{text}");
        }
    }

    #[test]
    fn reads_integers_as_parse_int_does() {
        assert_eq!(parse_int(" 42abc"), 42.0);
        assert_eq!(parse_int("-3.9"), -3.0);
        assert_eq!(parse_int("+8"), 8.0);
        assert_eq!(parse_int("1e3"), 1.0);
        assert!(parse_int("").is_nan());
        assert!(parse_int("x1").is_nan());
        assert!(parse_int("-").is_nan());
    }

    #[test]
    fn reads_values_as_node_s_helpers_do() {
        assert_eq!(to_number_or_null(Some(&json!(3.5))), Some(3.5));
        assert_eq!(to_number_or_null(Some(&json!("1e3"))), Some(1000.0));
        assert_eq!(to_number_or_null(Some(&json!([4]))), Some(4.0));
        assert_eq!(to_number_or_null(Some(&json!(null))), None);
        assert_eq!(to_number_or_null(Some(&json!(true))), None);
        assert_eq!(to_number_or_null(None), None);
        assert_eq!(to_amount(Some(&json!(1.5))), Some(1.5));
        assert_eq!(to_amount(Some(&json!("1.5"))), Some(1.0));
        assert_eq!(to_amount(Some(&json!("-1"))), None);
        assert_eq!(to_amount(Some(&json!(-1))), None);
        assert_eq!(to_amount(Some(&json!(false))), None);
        assert_eq!(non_empty(Some("")), None);
        assert_eq!(non_empty(Some("a")), Some("a"));
    }

    #[test]
    fn reads_truth_as_javascript_does() {
        for value in [json!(null), json!(false), json!(0), json!(-0.0), json!("")] {
            assert!(!is_truthy(&value), "{value}");
        }
        for value in [json!(true), json!(1), json!("0"), json!([]), json!({})] {
            assert!(is_truthy(&value), "{value}");
        }
    }
}
