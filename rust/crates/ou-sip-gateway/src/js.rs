//! Numbers and values as JavaScript reads them, for what the Node.js gateway
//! read with `Number()`, `parseInt()`, `Math.round()`, `||` and `??`: its
//! settings, the JSON its control API is sent, and the numbers in SIP and SDP.

use serde_json::Value;

/// `Number(text)`: JavaScript's white space trimmed; empty is `0`; a decimal
/// literal (with an optional sign, fraction and exponent), `Infinity`, or a
/// `0x`, `0o` or `0b` integer; anything else is `NaN`.
pub fn number_from_str(text: &str) -> f64 {
    let trimmed = ou_config::js::trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    if let Some(value) = non_decimal_integer(trimmed) {
        return value;
    }
    let (sign, unsigned) = match trimmed.as_bytes().first() {
        Some(b'+') => (1.0, &trimmed[1..]),
        Some(b'-') => (-1.0, &trimmed[1..]),
        _ => (1.0, trimmed),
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

/// `0x1F`, `0o17`, `0b101`: `None` when `text` does not start like one, `NaN`
/// when it starts like one and is not.
fn non_decimal_integer(text: &str) -> Option<f64> {
    let mut chars = text.chars();
    if chars.next() != Some('0') {
        return None;
    }
    let radix = match chars.next() {
        Some('x' | 'X') => 16,
        Some('o' | 'O') => 8,
        Some('b' | 'B') => 2,
        _ => return None,
    };
    let digits = chars.as_str();
    if digits.is_empty() {
        return Some(f64::NAN);
    }
    let mut value = 0.0_f64;
    for ch in digits.chars() {
        let Some(digit) = ch.to_digit(radix) else {
            return Some(f64::NAN);
        };
        value = value * f64::from(radix) + f64::from(digit);
    }
    Some(value)
}

/// `1`, `1.`, `.5`, `1.5e-3`: digits with an optional fraction and exponent,
/// at least one digit before the exponent.
fn is_decimal_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut mantissa_digits = 0;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
        mantissa_digits += 1;
    }
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
            mantissa_digits += 1;
        }
    }
    if mantissa_digits == 0 {
        return false;
    }
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+' | b'-')) {
            index += 1;
        }
        let start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == start {
            return false;
        }
    }
    index == bytes.len()
}

/// `parseInt(text, 10)`: leading white space skipped, an optional sign, then
/// as many decimal digits as there are; `NaN` when there are none.
pub fn parse_int(text: &str) -> f64 {
    let rest = text.trim_start_matches(ou_config::js::is_whitespace);
    let (sign, rest) = match rest.as_bytes().first() {
        Some(b'+') => (1.0, &rest[1..]),
        Some(b'-') => (-1.0, &rest[1..]),
        _ => (1.0, rest),
    };
    let digits: &str = &rest[..rest
        .bytes()
        .position(|byte| !byte.is_ascii_digit())
        .unwrap_or(rest.len())];
    if digits.is_empty() {
        return f64::NAN;
    }
    digits
        .parse::<f64>()
        .map(|value| sign * value)
        .unwrap_or(f64::NAN)
}

/// `text.trim()`, owned.
pub fn trim_string(text: &str) -> String {
    ou_config::js::trim(text).to_string()
}

/// `Math.max(a, b)`: `NaN` when either is.
pub fn max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.max(b)
    }
}

/// `Math.min(a, b)`: `NaN` when either is.
pub fn min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

/// How many times `for (let i = 0; i < count; i++)` runs.
pub fn loop_count(count: f64) -> u64 {
    if count.is_nan() || count <= 0.0 {
        0
    } else if count >= u64::MAX as f64 {
        u64::MAX
    } else {
        // Positive and in range.
        count.ceil() as u64
    }
}

/// Whole seconds between two instants, as `Math.round(ms / 1000)` gives them.
pub fn rounded_seconds(elapsed: std::time::Duration) -> u64 {
    // Date.now() counts whole milliseconds.
    let seconds = round(elapsed.as_millis() as f64 / 1000.0);
    if seconds <= 0.0 {
        0
    } else {
        // Non-negative and far below u64's range.
        seconds as u64
    }
}

/// `Number.isInteger(value)`.
pub fn is_integer(value: f64) -> bool {
    value.is_finite() && value.trunc() == value
}

/// `Math.round(value)`: halves round up, towards positive infinity.
pub fn round(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// What an `Int16Array` keeps of `value` (ECMAScript's `ToInt16`): `NaN` and
/// the infinities are `0`; anything else is truncated and wrapped to 16 bits.
pub fn to_int16(value: f64) -> i16 {
    if !value.is_finite() {
        return 0;
    }
    let wrapped = value.trunc().rem_euclid(65_536.0);
    // In 0..65536, so exact as an i32.
    let unsigned = wrapped as i32;
    let signed = if unsigned >= 32_768 {
        unsigned - 65_536
    } else {
        unsigned
    };
    i16::try_from(signed).unwrap_or_default()
}

/// What `value | 0` is (ECMAScript's `ToInt32`).
pub fn to_int32(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let wrapped = value.trunc().rem_euclid(4_294_967_296.0);
    // In 0..2^32, so exact as an i64.
    let unsigned = wrapped as i64;
    let signed = if unsigned >= 2_147_483_648 {
        unsigned - 4_294_967_296
    } else {
        unsigned
    };
    i32::try_from(signed).unwrap_or_default()
}

/// `String(value)` for a number, as JavaScript writes it: shortest digits that
/// read back as the number, in fixed notation from 1e-7 up to 1e21.
pub fn number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    if is_integer(value) && value.abs() < 1e21 {
        return format!("{value:.0}");
    }
    let sign = if value < 0.0 { "-" } else { "" };
    // Rust's `{:e}` writes the shortest digits that read back, as JavaScript's
    // Number::toString picks them: `d.ddde-n`.
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let exponent: i32 = exponent.parse().unwrap_or_default();
    let digit_count = i32::try_from(digits.len()).unwrap_or(i32::MAX);
    // value = 0.digits * 10^point
    let point = exponent + 1;
    let body = if (digit_count..=21).contains(&point) {
        let zeros = usize::try_from(point - digit_count).unwrap_or_default();
        format!("{digits}{}", "0".repeat(zeros))
    } else if (1..=21).contains(&point) {
        let split = usize::try_from(point).unwrap_or_default();
        format!("{}.{}", &digits[..split], &digits[split..])
    } else if (-5..=0).contains(&point) {
        let zeros = usize::try_from(-point).unwrap_or_default();
        format!("0.{}{digits}", "0".repeat(zeros))
    } else {
        let exponent_sign = if point - 1 < 0 { "-" } else { "+" };
        let magnitude = (point - 1).abs();
        if digits.len() == 1 {
            format!("{digits}e{exponent_sign}{magnitude}")
        } else {
            format!(
                "{}.{}e{exponent_sign}{magnitude}",
                &digits[..1],
                &digits[1..]
            )
        }
    };
    format!("{sign}{body}")
}

/// Whether `value` is truthy, as `if (value)` reads a JSON value.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `String(value)` for a JSON value.
pub fn string_of(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number_to_string(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => string_of(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// `Number(value)` for a JSON value (ECMAScript's `ToNumber`).
pub fn number_of(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => number_from_str(text),
        Value::Array(_) => number_from_str(&string_of(value)),
        Value::Object(_) => f64::NAN,
    }
}

/// A text field of a JSON body read with `??`: a string as it is, a number as
/// JavaScript writes it, anything else (`null` among them) as absent.
pub fn text_of(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number_to_string(number.as_f64().unwrap_or(f64::NAN))),
        _ => None,
    }
}

/// A text field of a JSON body read with `||`: as [`text_of`], and absent when
/// it is empty too.
pub fn truthy_text_of(value: Option<&Value>) -> Option<String> {
    let value = value.filter(|value| truthy(value))?;
    text_of(Some(value))
}

/// A number field of a JSON body read with `??`: absent when missing or
/// `null`, else `Number(value)`.
pub fn number_field(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Null => None,
        other => Some(number_of(other)),
    }
}

/// The delay a Node.js timer set to `value` milliseconds waits: values below
/// 1 or above 2^31 - 1 (and `NaN`) wait 1 ms.
pub fn timer_delay_ms(value: f64) -> u64 {
    if (1.0..=2_147_483_647.0).contains(&value) {
        // In range, so exact as a u64.
        value.trunc() as u64
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn number_from_str_reads_as_javascript_number() {
        assert_eq!(number_from_str(""), 0.0);
        assert_eq!(number_from_str("  12 "), 12.0);
        assert_eq!(number_from_str("0x10"), 16.0);
        assert_eq!(number_from_str("0b101"), 5.0);
        assert_eq!(number_from_str("0o17"), 15.0);
        assert_eq!(number_from_str("1e3"), 1000.0);
        assert_eq!(number_from_str("-2.5"), -2.5);
        assert_eq!(number_from_str(".5"), 0.5);
        assert_eq!(number_from_str("5."), 5.0);
        assert_eq!(number_from_str("+Infinity"), f64::INFINITY);
        assert!(number_from_str("12abc").is_nan());
        assert!(number_from_str("inf").is_nan());
        assert!(number_from_str("NaN").is_nan());
        assert!(number_from_str("-0x10").is_nan());
        assert!(number_from_str("1e").is_nan());
        assert!(number_from_str(".").is_nan());
    }

    #[test]
    fn parse_int_reads_leading_digits() {
        assert_eq!(parse_int("120abc"), 120.0);
        assert_eq!(parse_int("  -5"), -5.0);
        assert_eq!(parse_int("1.5"), 1.0);
        assert_eq!(parse_int("0x10"), 0.0);
        assert!(parse_int("").is_nan());
        assert!(parse_int("abc").is_nan());
    }

    #[test]
    fn round_and_int16_match_javascript() {
        assert_eq!(round(2.5), 3.0);
        assert_eq!(round(-2.5), -2.0);
        assert_eq!(round(0.499_999_999_999_999_94), 0.0);
        assert!(round(f64::NAN).is_nan());
        assert_eq!(to_int16(32_768.0), -32_768);
        assert_eq!(to_int16(-32_769.0), 32_767);
        assert_eq!(to_int16(f64::NAN), 0);
        assert_eq!(to_int16(1.9), 1);
        assert_eq!(to_int16(-1.9), -1);
        assert_eq!(to_int32(4_294_967_297.0), 1);
        assert_eq!(to_int32(-1.0), -1);
    }

    #[test]
    fn numbers_are_written_as_javascript_writes_them() {
        assert_eq!(number_to_string(5.0), "5");
        assert_eq!(number_to_string(-5.0), "-5");
        assert_eq!(number_to_string(1.5), "1.5");
        assert_eq!(number_to_string(0.1), "0.1");
        assert_eq!(number_to_string(1e21), "1e+21");
        assert_eq!(number_to_string(1e20), "100000000000000000000");
        assert_eq!(number_to_string(1.5e-7), "1.5e-7");
        assert_eq!(number_to_string(0.000_001), "0.000001");
        assert_eq!(number_to_string(123.456), "123.456");
        assert_eq!(number_to_string(f64::NAN), "NaN");
    }

    #[test]
    fn json_values_read_as_javascript_reads_them() {
        assert!(!truthy(&json!(0)));
        assert!(!truthy(&json!("")));
        assert!(truthy(&json!([])));
        assert_eq!(string_of(&json!(["say", null, 1])), "say,,1");
        assert_eq!(string_of(&json!({"a": 1})), "[object Object]");
        assert_eq!(number_of(&json!("500")), 500.0);
        assert_eq!(number_of(&json!(true)), 1.0);
        assert_eq!(text_of(Some(&json!(1001))), Some("1001".to_string()));
        assert_eq!(text_of(Some(&json!(false))), None);
        assert_eq!(truthy_text_of(Some(&json!(""))), None);
        assert_eq!(number_field(Some(&json!(null))), None);
        assert_eq!(timer_delay_ms(0.0), 1);
        assert_eq!(timer_delay_ms(f64::NAN), 1);
        assert_eq!(timer_delay_ms(500.7), 500);
        assert_eq!(timer_delay_ms(3_000_000_000.0), 1);
    }
}
