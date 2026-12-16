//! The figures a cloud budget's alerts and notices are written in, as Node writes them:
//! amounts as `Intl.NumberFormat("en-US", { style: "currency", maximumFractionDigits: 2 })`
//! formats them, days as `Intl.DateTimeFormat("en-US", { timeZone: "UTC" })` does, and the
//! order `String.prototype.localeCompare` puts names in.

use chrono::{Datelike, NaiveDate};
use std::cmp::Ordering;

/// What each month is called, January first.
const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The symbols `en-US` writes a currency with, where it writes one; any other currency is
/// written by its code.
const CURRENCY_SYMBOLS: [(&str, &str); 21] = [
    ("USD", "$"),
    ("EUR", "€"),
    ("GBP", "£"),
    ("JPY", "¥"),
    ("INR", "₹"),
    ("CAD", "CA$"),
    ("AUD", "A$"),
    ("NZD", "NZ$"),
    ("HKD", "HK$"),
    ("MXN", "MX$"),
    ("BRL", "R$"),
    ("CNY", "CN¥"),
    ("KRW", "₩"),
    ("ILS", "₪"),
    ("VND", "₫"),
    ("TWD", "NT$"),
    ("XAF", "FCFA"),
    ("XCD", "EC$"),
    ("XOF", "F\u{a0}CFA"),
    ("XPF", "CFPF"),
    ("PHP", "₱"),
];

/// The currencies counted in whole units (CLDR's `digits="0"`): written without cents unless
/// an amount has them.
const WHOLE_UNIT_CURRENCIES: [&str; 31] = [
    "AFN", "ALL", "BIF", "BYR", "CLP", "DJF", "GNF", "IQD", "IRR", "ISK", "JPY", "KMF", "KPW",
    "KRW", "LAK", "LBP", "MGA", "MMK", "MRO", "PYG", "RSD", "RWF", "SLL", "SOS", "SYP", "UGX",
    "UYI", "VND", "VUV", "XAF", "XOF",
];

/// `Math.round(value * 100) / 100`: an amount to the cent, halves up.
pub fn round_cents(amount: f64) -> f64 {
    ou_model_hooks::js::round(amount * 100.0) / 100.0
}

/// `roundCost`: a cost to the hundredth of a cent; 0 for a figure that is not one.
pub fn round_cost(amount: f64) -> f64 {
    if !amount.is_finite() {
        return 0.0;
    }
    ou_model_hooks::js::round(amount * 10_000.0) / 10_000.0
}

/// `value.toFixed(digits)` of a finite value: its exact decimal, rounded to `digits`, an exact
/// half away from zero.
pub fn to_fixed(value: f64, digits: usize) -> String {
    let places = i32::try_from(digits).unwrap_or(2);
    let scale = 10f64.powi(places);
    // The decimal of a double is a tie only when the double is an odd number of halves of the
    // last digit kept: then Rust's formatting breaks it to even and JS away from zero.
    let halves = value.abs() * 2f64.powi(places + 1);
    let is_tie = halves.fract() == 0.0 && halves % 2.0 == 1.0;
    let text = if is_tie {
        let whole = (value.abs() * scale).floor() + 1.0;
        format!("{:.*}", digits, whole / scale)
    } else {
        format!("{:.*}", digits, value.abs())
    };
    if value < 0.0 {
        format!("-{text}")
    } else {
        text
    }
}

/// Puts a thousands separator in the whole part of a decimal written as `to_fixed` writes it.
fn group_thousands(decimal: &str) -> String {
    let (whole, fraction) = match decimal.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (decimal, None),
    };
    let digits: Vec<char> = whole.chars().collect();
    let mut grouped = String::with_capacity(decimal.len() + digits.len() / 3);
    for (index, digit) in digits.iter().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(*digit);
    }
    match fraction {
        Some(fraction) => format!("{grouped}.{fraction}"),
        None => grouped,
    }
}

/// An amount's digits as `en-US` writes them with at most two decimals and at least
/// `min_digits`: "1,234.5" with none required, "1,234.50" with two.
fn amount_digits(amount: f64, min_digits: usize) -> String {
    let fixed = to_fixed(amount.abs(), 2);
    let mut kept = fixed.as_str();
    if let Some((whole, fraction)) = fixed.split_once('.') {
        let trimmed = fraction.trim_end_matches('0');
        let keep = trimmed.len().max(min_digits);
        kept = if keep == 0 {
            whole
        } else {
            &fixed[..whole.len() + 1 + keep]
        };
    }
    group_thousands(kept)
}

/// `formatCloudBudgetAmount`: an amount in its currency, as alerts write it - "$1,234.50",
/// "€80.00", "CHF 12.00" - or "NOT A CODE 10.00" where the currency is not a code.
pub fn format_amount(amount: f64, currency: &str) -> String {
    let wanted = if currency.is_empty() { "USD" } else { currency };
    let is_code = wanted.len() == 3 && wanted.chars().all(|c| c.is_ascii_alphabetic());
    if !is_code {
        return if amount.is_finite() {
            format!("{currency} {}", to_fixed(amount, 2))
        } else {
            format!("{currency} {}", non_finite(amount))
        };
    }
    let code = wanted.to_ascii_uppercase();
    let symbol = CURRENCY_SYMBOLS
        .iter()
        .find(|(known, _)| *known == code)
        .map(|(_, symbol)| (*symbol).to_string());
    let min_digits = if WHOLE_UNIT_CURRENCIES.contains(&code.as_str()) {
        0
    } else {
        2
    };
    let number = if amount.is_finite() {
        amount_digits(amount, min_digits)
    } else {
        non_finite(amount.abs()).to_string()
    };
    let sign = if amount.is_sign_negative() && !amount.is_nan() {
        "-"
    } else {
        ""
    };
    match symbol {
        // A symbol that ends in a letter is kept apart from the digits by a no-break space.
        Some(symbol) if symbol.ends_with(char::is_alphabetic) => {
            format!("{sign}{symbol}\u{a0}{number}")
        }
        Some(symbol) => format!("{sign}{symbol}{number}"),
        None => format!("{sign}{code}\u{a0}{number}"),
    }
}

fn non_finite(amount: f64) -> &'static str {
    if amount.is_nan() {
        "NaN"
    } else if amount > 0.0 {
        "∞"
    } else {
        "-∞"
    }
}

/// A day as costs keep it: "2026-11-02".
pub fn to_day(date: NaiveDate) -> String {
    date.format("%Y-%m-%d").to_string()
}

/// A "2026-11-02" day, when it is one.
pub fn from_day(day: &str) -> Option<NaiveDate> {
    let bytes = day.as_bytes();
    let shaped = bytes.len() == 10
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        });
    if !shaped {
        return None;
    }
    NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()
}

/// A month as budgets keep it: "2026-11".
pub fn to_month(date: NaiveDate) -> String {
    date.format("%Y-%m").to_string()
}

/// What a month is called: "November".
pub fn month_name(date: NaiveDate) -> &'static str {
    let index = usize::try_from(date.month0()).unwrap_or(0);
    MONTH_NAMES.get(index).copied().unwrap_or("January")
}

/// `formatCloudBudgetAlertDay`: "Nov 19" short, "November 19, 2026" long; the text as it is
/// when it is not a day.
pub fn format_alert_day(day: &str, long: bool) -> String {
    let Some(date) = from_day(day) else {
        return day.to_string();
    };
    let name = month_name(date);
    if long {
        format!("{name} {}, {}", date.day(), date.year())
    } else {
        format!("{} {}", &name[..3], date.day())
    }
}

/// The ASCII spaces, punctuation and symbols, in the order ICU's root collation sorts them: all
/// of them before the digits, which come before the letters.
const ASCII_VARIABLE_ORDER: &[u8] = b"\t\n\x0b\x0c\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// `a.localeCompare(b)` as ICU's root collation orders ASCII text: spaces, punctuation and
/// symbols in its order, then digits, then letters, case aside; where that ties, a lower case
/// letter before an upper case one, from the left. Characters beyond ASCII come after the ASCII
/// ones of their kind, by code point.
pub fn locale_order(a: &str, b: &str) -> Ordering {
    fn primary(c: char) -> (u8, u32) {
        let variable = u8::try_from(c)
            .ok()
            .and_then(|byte| ASCII_VARIABLE_ORDER.iter().position(|&o| o == byte));
        match variable {
            Some(rank) => (0, u32::try_from(rank).unwrap_or(u32::MAX)),
            None if c.is_alphabetic() => (3, c.to_lowercase().next().unwrap_or(c) as u32),
            None if c.is_numeric() => (2, c as u32),
            None => (1, c as u32),
        }
    }
    let case = |text: &str| text.chars().map(char::is_uppercase).collect::<Vec<_>>();
    a.chars()
        .map(primary)
        .cmp(b.chars().map(primary))
        .then_with(|| case(a).cmp(&case(b)))
}

/// "1 day", "2 days".
pub fn plural(count: i64, noun: &str) -> String {
    if count == 1 {
        format!("{count} {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_read_as_node_formats_them() {
        assert_eq!(format_amount(1234.5, "USD"), "$1,234.50");
        assert_eq!(format_amount(812.5, "USD"), "$812.50");
        assert_eq!(format_amount(1_000.0, "USD"), "$1,000.00");
        assert_eq!(format_amount(1_100.0, "EUR"), "€1,100.00");
        assert_eq!(format_amount(80.0, "EUR"), "€80.00");
        assert_eq!(format_amount(10.0, "NOT A CODE"), "NOT A CODE 10.00");
        assert_eq!(format_amount(12.0, "CHF"), "CHF\u{a0}12.00");
        assert_eq!(format_amount(1234.5, "JPY"), "¥1,234.5");
        assert_eq!(format_amount(1234.0, "JPY"), "¥1,234");
        assert_eq!(format_amount(-3.5, "USD"), "-$3.50");
        assert_eq!(format_amount(0.125, "USD"), "$0.13");
        assert_eq!(format_amount(1_234_567.891, "GBP"), "£1,234,567.89");
        assert_eq!(format_amount(5.0, "CAD"), "CA$5.00");
        assert_eq!(format_amount(5.0, "usd"), "$5.00");
        assert_eq!(format_amount(5.0, ""), "$5.00");
    }

    #[test]
    fn to_fixed_breaks_an_exact_half_away_from_zero() {
        assert_eq!(to_fixed(1.005, 2), "1.00");
        assert_eq!(to_fixed(0.125, 2), "0.13");
        assert_eq!(to_fixed(2.5, 0), "3");
        assert_eq!(to_fixed(-0.125, 2), "-0.13");
        assert_eq!(to_fixed(3.0, 1), "3.0");
        assert_eq!(to_fixed(-0.001, 2), "-0.00");
        assert_eq!(to_fixed(-0.0, 2), "0.00");
    }

    #[test]
    fn days_read_as_node_writes_them() {
        assert_eq!(format_alert_day("2026-11-19", false), "Nov 19");
        assert_eq!(format_alert_day("2026-11-19", true), "November 19, 2026");
        assert_eq!(format_alert_day("2026-12-01", false), "Dec 1");
        assert_eq!(format_alert_day("2026-11-30", true), "November 30, 2026");
        assert_eq!(format_alert_day("not a day", false), "not a day");
        assert_eq!(from_day("2026-02-30"), None);
        assert_eq!(from_day("2026-2-03"), None);
    }

    #[test]
    fn names_sort_as_locale_compare_sorts_them() {
        assert_eq!(locale_order("Amazon EC2", "AWS Lambda"), Ordering::Less);
        assert_eq!(locale_order("b", "B"), Ordering::Less);
        assert_eq!(locale_order("Amazon S3", "Amazon S3"), Ordering::Equal);
    }

    #[test]
    fn rounding_halves_up() {
        assert!((round_cents(1.234) - 1.23).abs() < 1e-12);
        // As Node's `Math.round(amount * 100) / 100`: 2.675 * 100 is 267.5 as a double, and
        // 1.005 * 100 is just under 100.5.
        assert!((round_cents(2.675) - 2.68).abs() < 1e-12);
        assert!((round_cents(1.005) - 1.0).abs() < 1e-12);
        assert!((round_cents(-2.5) + 2.5).abs() < 1e-12);
        assert!((round_cost(1.23456) - 1.2346).abs() < 1e-12);
        assert!(round_cost(f64::NAN).abs() < f64::EPSILON);
        assert_eq!(plural(1, "day"), "1 day");
        assert_eq!(plural(10, "day"), "10 days");
    }
}
