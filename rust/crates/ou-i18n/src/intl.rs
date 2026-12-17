//! Money, percents, days and months as each language writes them: what Node's `Intl` writes
//! in the server's languages, from the patterns `node Scripts/I18n/ServerIntl.js` takes from
//! it (`intl.json`). Arabic is written in Latin digits and every date on the Gregorian
//! calendar, as the Dashboard writes them (`packages/Common/Types/DateLanguage.ts`).
//!
//! A language the server does not write reads as English ([`to_reader_language`]).

use crate::{to_reader_language, DEFAULT_LANGUAGE};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::OnceLock;

const PATTERNS_JSON: &str = include_str!("intl.json");

/// How a language groups and separates a number's digits.
#[derive(Debug, Deserialize)]
struct NumberPattern {
    /// What is between its groups of digits.
    group: String,
    /// What is before its decimals.
    decimal: String,
    /// The digits of each group but the last, which has three: two in Hindi.
    secondary: usize,
    /// The digits the first group needs: Spanish writes "1234", and "12.345".
    minimum: usize,
}

/// What is written around an amount: before and after it, and the same when it is negative.
type Affixes = [String; 4];

#[derive(Debug, Deserialize)]
struct MoneyPattern {
    number: NumberPattern,
    /// Around an amount of a currency written as its code, "¤".
    plain: Affixes,
    /// Around an amount of a currency with a symbol of its own in the language.
    own: HashMap<String, Affixes>,
}

#[derive(Debug, Deserialize)]
struct PercentPattern {
    number: NumberPattern,
    affixes: [String; 2],
}

/// Patterns of days: `{d}`, `{dd}` (two digits), `{m0}` (the month's name in list 0) and `{y}`
/// of the first day, and the same in capitals of a range's last.
#[derive(Debug, Deserialize)]
struct DatePatterns {
    day: String,
    month: String,
    /// A range within a month, within a year, and from one year to another.
    ranges: [String; 3],
    months: Vec<[String; 12]>,
}

#[derive(Debug, Deserialize)]
struct Patterns {
    /// Its digits, from 0 to 9.
    digits: String,
    money: MoneyPattern,
    percent: PercentPattern,
    dates: DatePatterns,
}

static PATTERNS: OnceLock<HashMap<String, Patterns>> = OnceLock::new();

/// A language's patterns; `None` only where `intl.json` lacks them, which a test fails on.
fn patterns(language: &str) -> Option<&'static Patterns> {
    let all = PATTERNS.get_or_init(|| serde_json::from_str(PATTERNS_JSON).unwrap_or_default());
    all.get(to_reader_language(Some(language)))
        .or_else(|| all.get(DEFAULT_LANGUAGE))
}

/// A day of the Gregorian calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Day {
    /// Its year.
    pub year: i32,
    /// Its month, 1 to 12.
    pub month: u32,
    /// Its day of the month.
    pub day: u32,
}

impl Patterns {
    /// `text` with its digits written as the language writes them.
    fn in_digits(&self, text: &str) -> String {
        text.chars()
            .map(|c| {
                c.to_digit(10)
                    .and_then(|digit| self.digits.chars().nth(digit as usize))
                    .unwrap_or(c)
            })
            .collect()
    }

    /// `amount`, not negative, with `decimals` decimals and its thousands grouped.
    fn number(&self, amount: f64, decimals: usize, pattern: &NumberPattern) -> String {
        let (whole, fraction) = to_decimals(amount, decimals);
        let mut written = String::new();
        let grouped = whole.len() >= 3 + pattern.minimum;
        for (index, digit) in whole.chars().enumerate() {
            let left = whole.len() - index;
            let starts_a_group =
                left == 3 || (left > 3 && (left - 3).is_multiple_of(pattern.secondary.max(1)));
            if grouped && index > 0 && starts_a_group {
                written.push_str(&pattern.group);
            }
            written.push(digit);
        }
        if decimals > 0 {
            written.push_str(&pattern.decimal);
            written.push_str(&fraction);
        }
        self.in_digits(&written)
    }

    /// A pattern of days with `start`'s fields, and `end`'s for those in capitals.
    fn dated(&self, pattern: &str, start: Day, end: Day) -> String {
        let mut written = String::new();
        let mut rest = pattern;
        while let Some((before, after)) = rest.split_once('{') {
            written.push_str(before);
            let Some((field, after)) = after.split_once('}') else {
                break;
            };
            rest = after;
            let is_end = field.starts_with(|c: char| c.is_ascii_uppercase());
            let day = if is_end { end } else { start };
            match field.to_ascii_lowercase().as_str() {
                "d" => written.push_str(&self.in_digits(&day.day.to_string())),
                "dd" => written.push_str(&self.in_digits(&format!("{:02}", day.day))),
                "y" => written.push_str(&self.in_digits(&day.year.to_string())),
                month => {
                    let list = month.strip_prefix('m').and_then(|list| list.parse().ok());
                    let name = list
                        .and_then(|list: usize| self.dates.months.get(list))
                        .and_then(|names| names.get(day.month.saturating_sub(1) as usize));
                    written.push_str(name.map_or("", String::as_str));
                }
            }
        }
        written.push_str(rest);
        written
    }
}

/// A finite `amount`, not negative, to `decimals` decimals as `Intl` rounds it: from its
/// shortest decimal, a half away from zero. Its whole part and its decimals.
fn to_decimals(amount: f64, decimals: usize) -> (String, String) {
    let shortest = format!("{amount}");
    let (whole, fraction) = shortest.split_once('.').unwrap_or((&shortest, ""));
    let mut digits: Vec<u8> = whole
        .bytes()
        .chain((0..decimals).map(|place| fraction.as_bytes().get(place).copied().unwrap_or(b'0')))
        .collect();
    if fraction
        .as_bytes()
        .get(decimals)
        .is_some_and(|digit| *digit >= b'5')
    {
        let mut carries = true;
        for digit in digits.iter_mut().rev() {
            if *digit != b'9' {
                *digit += 1;
                carries = false;
                break;
            }
            *digit = b'0';
        }
        if carries {
            digits.insert(0, b'1');
        }
    }
    let text: String = digits.into_iter().map(char::from).collect();
    let (whole, fraction) = text.split_at(text.len() - decimals);
    (whole.to_string(), fraction.to_string())
}

/// An amount of money as `language` writes it, with `decimals` decimals: "$4,120",
/// "4.120 €", "‎۴٬۱۲۰ €". `currency` is a three-letter code; an amount that is no number is 0.
pub fn format_money(language: &str, amount: f64, currency: &str, decimals: usize) -> String {
    let amount = if amount.is_finite() { amount } else { 0.0 };
    let Some(patterns) = patterns(language) else {
        return format!("{currency} {amount:.decimals$}");
    };
    let money = &patterns.money;
    let number = patterns.number(amount.abs(), decimals, &money.number);
    let affixes = money.own.get(currency).unwrap_or(&money.plain);
    let [before, after, before_negative, after_negative] = affixes;
    let (before, after) = if amount.is_sign_negative() {
        (before_negative, after_negative)
    } else {
        (before, after)
    };
    format!(
        "{}{number}{}",
        before.replace('¤', currency),
        after.replace('¤', currency)
    )
}

/// A percent, 12.4 for 12.4%, as `language` writes it: whole, and its size alone - "12%",
/// "12 %", "۱۲٪". English reads as `toFixed` writes it, with no thousands separator.
pub fn format_percent(language: &str, percent: f64) -> String {
    let size = percent.abs();
    let Some(patterns) = patterns(language).filter(|_| size.is_finite()) else {
        return format!("{size}%");
    };
    if to_reader_language(Some(language)) == DEFAULT_LANGUAGE {
        return format!("{}%", to_decimals(size, 0).0);
    }
    let [before, after] = &patterns.percent.affixes;
    let number = patterns.number(size, 0, &patterns.percent.number);
    format!("{before}{number}{after}")
}

/// A day as `language` writes it, its month short: "Nov 16, 2026", "16. Nov. 2026".
pub fn format_day(language: &str, day: Day) -> String {
    patterns(language).map_or_else(String::new, |patterns| {
        patterns.dated(&patterns.dates.day, day, day)
    })
}

/// Two days as one range, what they share said once: "Nov 16 – 22, 2026",
/// "16.–22. Nov. 2026", "2026/11/16～2026/11/22". A day alone for a range of one.
pub fn format_day_range(language: &str, start: Day, end: Day) -> String {
    if start == end {
        return format_day(language, start);
    }
    let of = if start.year != end.year {
        2
    } else {
        usize::from(start.month != end.month)
    };
    patterns(language).map_or_else(String::new, |patterns| {
        patterns.dated(&patterns.dates.ranges[of], start, end)
    })
}

/// The month a day is in as `language` writes it: "November 2026", "2026年11月".
pub fn format_month(language: &str, day: Day) -> String {
    patterns(language).map_or_else(String::new, |patterns| {
        patterns.dated(&patterns.dates.month, day, day)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SUPPORTED_LOCALES;

    #[test]
    fn every_language_has_its_patterns() {
        for language in SUPPORTED_LOCALES {
            let patterns = patterns(language);
            assert!(patterns.is_some(), "{language}");
            let digits = patterns.map_or(0, |patterns| patterns.digits.chars().count());
            assert_eq!(digits, 10, "{language}");
        }
    }

    #[test]
    fn an_amount_is_rounded_from_its_shortest_decimal_a_half_away_from_zero() {
        let rounded = |amount: f64, decimals: usize| to_decimals(amount, decimals);
        assert_eq!(rounded(1.005, 2), ("1".to_string(), "01".to_string()));
        assert_eq!(rounded(999.995, 2), ("1000".to_string(), "00".to_string()));
        assert_eq!(rounded(0.5, 0), ("1".to_string(), String::new()));
        assert_eq!(rounded(12.0, 2), ("12".to_string(), "00".to_string()));
    }

    #[test]
    fn english_percents_have_no_thousands_separator() {
        assert_eq!(format_percent("en", 1234.4), "1234%");
        assert_eq!(format_percent("de", -1234.5), "1.235\u{a0}%");
        // A language the server does not write reads as English.
        assert_eq!(format_percent("xx", 12.5), "13%");
        assert_eq!(format_money("xx", 4120.0, "USD", 0), "$4,120");
    }
}
