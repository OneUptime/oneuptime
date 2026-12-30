//! Figures as Node writes them: JavaScript's rounding, its `String(number)`,
//! and a FOCUS decimal (`toCloudCostFocusDecimal`).

use std::cmp::Ordering;

/// JavaScript's `Math.round`: to the nearest whole number, a half up.
pub fn js_round(value: f64) -> f64 {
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

/// A cost rounded as the accounts' summaries round it: to the hundredth of
/// a cent, 0 for what is no number (`roundCost`). A rounded -0 is 0, as
/// JSON writes it.
pub fn round_cost(amount: f64) -> f64 {
    if !amount.is_finite() {
        return 0.0;
    }
    js_round(amount * 10_000.0) / 10_000.0 + 0.0
}

/// The sum of `amounts`, from 0 as JavaScript's `reduce` adds them: Rust's
/// own `sum` of nothing is -0, which JSON would write as `-0.0`.
pub fn sum_of(amounts: impl Iterator<Item = f64>) -> f64 {
    amounts.fold(0.0, |total, amount| total + amount)
}

/// A number as JavaScript's `String(number)` writes it: the shortest text
/// that reads back as it, with an exponent below a millionth and from
/// 10^21 on, and "0" for both zeros.
pub fn js_number_text(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let magnitude = value.abs();
    if (1e-6..1e21).contains(&magnitude) {
        return format!("{value}");
    }
    let text = format!("{value:e}");
    match text.split_once('e') {
        Some((digits, exponent)) if !exponent.starts_with('-') => format!("{digits}e+{exponent}"),
        _ => text,
    }
}

/// A decimal as FOCUS writes one (`toCloudCostFocusDecimal`): plain digits
/// and one point, a minus for a negative, no exponent - the shortest text
/// that reads back as the figure where it has ten places or fewer, else to
/// ten places with the zeros after the last digit left off.
pub fn focus_decimal(value: f64) -> String {
    if !value.is_finite() || value.abs() < 0.000_000_000_05 {
        return "0".to_string();
    }
    let magnitude = value.abs();
    if (1e-6..1e21).contains(&magnitude) {
        let shortest = format!("{value}");
        let places = shortest
            .split_once('.')
            .map_or(0, |(_, places)| places.len());
        if places <= 10 {
            return shortest;
        }
    }
    if magnitude >= 1e21 {
        // Past what a double holds whole: the integer, without an exponent.
        return format!("{:.0}", js_round(value));
    }
    let fixed = to_fixed_10(value);
    let trimmed = trim_fixed_zeros(&fixed);
    if trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed
    }
}

/// `number.toFixed(10)`: the figure to ten places, worked out from the
/// double's exact value, a half rounded away from zero, as JavaScript's.
/// For figures under 10^21 and at least 5 * 10^-11 in size.
fn to_fixed_10(value: f64) -> String {
    const SCALE: u128 = 10_000_000_000;
    let bits = value.abs().to_bits();
    let biased = i32::try_from((bits >> 52) & 0x7ff).unwrap_or(0);
    let fraction = u128::from(bits & ((1_u64 << 52) - 1));
    let (mantissa, exponent) = if biased == 0 {
        (fraction, -1074)
    } else {
        (fraction | (1_u128 << 52), biased - 1075)
    };
    let scaled = mantissa.saturating_mul(SCALE);
    let units = if exponent >= 0 {
        scaled << u32::try_from(exponent).unwrap_or(0).min(60)
    } else {
        let shift = u32::try_from(-exponent).unwrap_or(127).min(127);
        let whole = scaled >> shift;
        let rest = scaled - (whole << shift);
        let half = 1_u128 << (shift - 1);
        if rest >= half {
            whole + 1
        } else {
            whole
        }
    };
    let sign = if value < 0.0 { "-" } else { "" };
    format!("{sign}{}.{:010}", units / SCALE, units % SCALE)
}

/// `text.replace(/\.?0+$/, "")`: the zeros after the last digit, and a
/// point left with none after it.
fn trim_fixed_zeros(text: &str) -> String {
    let without_zeros = text.trim_end_matches('0');
    if without_zeros.len() == text.len() {
        return text.to_string();
    }
    without_zeros
        .strip_suffix('.')
        .unwrap_or(without_zeros)
        .to_string()
}

/// Two texts in the order JavaScript's `localeCompare` puts them in, near
/// enough for a tie-break: letters before their case, lower case first.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| b.cmp(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn figures_are_written_as_javascript_writes_them() {
        assert_eq!(js_number_text(12.5), "12.5");
        assert_eq!(js_number_text(5.0), "5");
        assert_eq!(js_number_text(-0.0), "0");
        assert_eq!(js_number_text(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(js_number_text(1e-7), "1e-7");
        assert_eq!(js_number_text(1e21), "1e+21");
        assert_eq!(js_round(-2.5), -2.0);
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(round_cost(15_556.499_999_999_998), 15_556.5);
        assert_eq!(round_cost(f64::NAN), 0.0);
        assert!(round_cost(-0.000_01).is_sign_positive());
        assert!(sum_of(std::iter::empty()).is_sign_positive());
    }

    #[test]
    fn a_focus_decimal_has_no_exponent_and_ten_places_at_most() {
        assert_eq!(focus_decimal(123_456_789.12), "123456789.12");
        assert_eq!(focus_decimal(-60.5), "-60.5");
        assert_eq!(focus_decimal(0.0), "0");
        assert_eq!(focus_decimal(0.000_000_000_04), "0");
        assert_eq!(focus_decimal(1e-7), "0.0000001");
        assert_eq!(focus_decimal(0.123_456_789_012_345), "0.123456789");
        // A half at the eleventh place is rounded up, as toFixed rounds it.
        assert_eq!(focus_decimal(0.000_488_281_25), "0.0004882813");
        assert_eq!(focus_decimal(-0.000_488_281_25), "-0.0004882813");
        assert_eq!(focus_decimal(4_768.371_582_031_25), "4768.3715820313");
        assert_eq!(focus_decimal(1e21), "1000000000000000000000");
        assert_eq!(focus_decimal(100.000_000_000_01), "100");
    }

    #[test]
    fn ties_are_broken_by_letters_before_case() {
        assert_eq!(locale_compare("apple", "Banana"), Ordering::Less);
        assert_eq!(locale_compare("a", "A"), Ordering::Less);
        assert_eq!(locale_compare("same", "same"), Ordering::Equal);
    }
}
