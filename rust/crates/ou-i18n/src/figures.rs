//! FIGURES IN THE READER'S LANGUAGE (Node's `StatusPageReportText` and `OneUptimeDate`).
//!
//! A percentage and a duration the server worked out, as the reader's language writes them:
//! "99,95 %" and "4 Stunden, 39 Minuten" in German, "۹۹٫۹۵٪" in Persian. English is written as
//! it always was: "99.95%", "4 hours, 39 minutes". An amount keeps its unit on its line.
//!
//! `src/intl.json` holds how, read from Node.js's Intl (the Unicode CLDR) by
//! `Scripts/I18n/ServerIntl.js` (`npm run i18n:server-intl`), shared with [`crate::intl`] and
//! [`crate::dates`]: run it to add a language. The tests hold each to what Intl writes
//! (`fixtures/intl_figures.json`).

use crate::intl::{self, Patterns};
use crate::{to_reader_language, DEFAULT_LANGUAGE};

/// A percentage written in English, "99.95%", as `language` writes it (`writePercent`): with the
/// English text's own digits, so it is never rounded another way. A text that is no such
/// percentage, a dash for none, stays as it is.
pub fn write_percent(english: &str, language: &str) -> String {
    let is_digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let figure = english.strip_suffix('%').unwrap_or_default();
    let (whole, decimals) = match figure.split_once('.') {
        Some((whole, decimals)) => (whole, Some(decimals)),
        None => (figure, None),
    };
    let reader = to_reader_language(Some(language));
    if reader == DEFAULT_LANGUAGE || !is_digits(whole) || !decimals.is_none_or(is_digits) {
        return english.to_string();
    }
    let Some(patterns) = intl::patterns(reader) else {
        return english.to_string();
    };
    let mut written = patterns.in_digits(whole);
    if let Some(decimals) = decimals {
        written.push_str(&patterns.percent.number.decimal);
        written.push_str(&patterns.in_digits(decimals));
    }
    let [before, after] = &patterns.percent.affixes;
    format!("{before}{written}{after}")
}

/// A share rounded down to `decimals` places, with trailing decimal zeros dropped, in
/// `language` (matching Node's `InstanceCapacityUtil.formatPercent`): `"69.9%"`, `"70%"`,
/// `"69,9\u{a0}%"`, `"۶۹٫۹٪"`.
pub fn format_percent_floored(percent: f64, decimals: usize, language: &str) -> String {
    if !percent.is_finite() {
        return write_percent("0%", language);
    }
    let clamped = percent.max(0.0);
    let decimals = decimals.min(6);
    let factor = 10_f64.powi(decimals as i32);
    let floored = (clamped * factor).floor() / factor;
    let mut figure = format!("{floored:.decimals$}");
    if decimals > 0 {
        while figure.ends_with('0') {
            figure.pop();
        }
        if figure.ends_with('.') {
            figure.pop();
        }
    }
    write_percent(&format!("{figure}%"), language)
}

/// A count formatted with `language`'s thousands grouping and digits (matching Node's
/// `translator.formatNumber` / `Intl.NumberFormat`): `"1,234"`, `"1.234"`, `"۱٬۲۳۴"`.
pub fn format_number(value: f64, language: &str) -> String {
    let rounded = if value.is_finite() {
        value.round()
    } else {
        0.0
    };
    let reader = to_reader_language(Some(language));
    let Some(patterns) = intl::patterns(reader) else {
        return format!("{rounded:.0}");
    };
    let written = patterns.number(rounded.abs(), 0, &patterns.percent.number);
    if rounded < 0.0 {
        format!("-{written}")
    } else {
        written
    }
}

/// A byte count formatted as OneUptime Health writes it (`InstallationHealthUtil.formatBytes` +
/// `writeFigureInLanguage`): `"512\u{a0}MB"`, `"3.2\u{a0}GB"`, `"3,2\u{a0}GB"`, `"۳٫۲\u{a0}GB"`.
pub fn format_bytes_in_language(bytes: f64, language: &str) -> String {
    const GIGABYTE: f64 = 1_000_000_000.0;
    const MEGABYTE: f64 = 1_000_000.0;
    let reader = to_reader_language(Some(language));
    let (num, decimals, unit) = if !bytes.is_finite() || bytes < 0.0 {
        (0.0, 0, "MB")
    } else if bytes < GIGABYTE {
        ((bytes / MEGABYTE).round(), 0, "MB")
    } else {
        let gb = bytes / GIGABYTE;
        if gb >= 10.0 {
            (gb.round(), 0, "GB")
        } else {
            let one_dec = (gb * 10.0).round() / 10.0;
            let has_frac = (one_dec - one_dec.trunc()).abs() > 1e-9;
            (one_dec, usize::from(has_frac), "GB")
        }
    };
    let formatted_num = if reader == DEFAULT_LANGUAGE {
        format!("{num:.decimals$}")
    } else {
        intl::patterns(reader).map_or_else(
            || format!("{num:.decimals$}"),
            |patterns| {
                // `formatReaderFigure` uses `useGrouping: false` on short byte figures unless
                // large; use `patterns.number` so digits & decimal mark match `Intl.NumberFormat`.
                patterns.number(num, decimals, &patterns.percent.number)
            },
        )
    };
    format!("{formatted_num}\u{a0}{unit}")
}

/// A single duration unit (`"day"`, `"hour"`, `"minute"`) with its CLDR plural form and digits
/// in `language` (e.g. `"6\u{a0}days"`, `"6\u{a0}Tage"`, `"۶\u{a0}روز"`).
pub fn write_unit(unit: &str, amount: u64, language: &str) -> String {
    let reader = to_reader_language(Some(language));
    if let Some(written) =
        intl::patterns(reader).and_then(|patterns| write_amount(unit, amount, patterns, reader))
    {
        return written;
    }
    let plural = if amount == 1 { "" } else { "s" };
    format!("{amount}\u{a0}{unit}{plural}")
}

/// So many minutes as days, hours and minutes in `language`
/// (`convertMinutesToDaysHoursAndMinutes`): "2 days, 3 hours, 4 minutes". The minutes are always
/// said, the days and hours when there are any.
pub fn write_duration(minutes: u64, language: &str) -> String {
    let mut parts: Vec<(&str, u64)> = vec![
        ("day", minutes / (24 * 60)),
        ("hour", minutes % (24 * 60) / 60),
    ];
    parts.retain(|(_, amount)| *amount > 0);
    parts.push(("minute", minutes % 60));
    let reader = to_reader_language(Some(language));
    if reader != DEFAULT_LANGUAGE {
        if let Some(written) =
            intl::patterns(reader).and_then(|patterns| list_units(&parts, patterns, reader))
        {
            return written;
        }
    }
    let units = parts.iter().map(|(unit, amount)| {
        let plural = if *amount == 1 { "" } else { "s" };
        format!("{amount}\u{a0}{unit}{plural}")
    });
    units.collect::<Vec<_>>().join(", ")
}

fn list_units(parts: &[(&str, u64)], patterns: &Patterns, language: &str) -> Option<String> {
    let amounts = parts
        .iter()
        .map(|(unit, amount)| write_amount(unit, *amount, patterns, language))
        .collect::<Option<Vec<String>>>()?;
    if let [only] = amounts.as_slice() {
        return Some(only.clone());
    }
    let list = patterns
        .durations
        .lists
        .get(amounts.len().checked_sub(2)?)?
        .clone();
    Some(
        amounts
            .iter()
            .enumerate()
            .fold(list, |list, (place, amount)| {
                list.replace(&format!("{{{place}}}"), amount)
            }),
    )
}

/// "4 Stunden": an amount of a unit, its name in the plural form the amount takes.
fn write_amount(unit: &str, amount: u64, patterns: &Patterns, language: &str) -> Option<String> {
    let names = patterns.durations.units.get(unit)?;
    let name = names.get(plural_form(to_reader_language(Some(language)), amount))?;
    let amount = patterns.in_digits(&amount.to_string());
    Some(name.replace("{amount}", &amount))
}

/// The plural form a whole number takes in `language` (the CLDR's rules, as `Intl.PluralRules`
/// answers them).
fn plural_form(language: &str, amount: u64) -> &'static str {
    let (last, last_two) = (amount % 10, amount % 100);
    match language {
        "ja" | "ko" | "zh-CN" | "zh-TW" => "other",
        "ar" => match amount {
            0 => "zero",
            1 => "one",
            2 => "two",
            _ if (3..=10).contains(&last_two) => "few",
            _ if last_two >= 11 => "many",
            _ => "other",
        },
        "ru" => match last {
            1 if last_two != 11 => "one",
            2..=4 if !(12..=14).contains(&last_two) => "few",
            _ => "many",
        },
        "fa" | "fr" | "hi" | "pt" if amount == 0 => "one",
        _ if amount == 1 => "one",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SUPPORTED_LOCALES;
    use serde::Deserialize;
    use std::collections::HashMap;

    /// What Intl writes of each percentage, amount and number of minutes, by language.
    #[derive(Deserialize)]
    struct IntlFigures {
        percents: Vec<String>,
        amounts: Vec<u64>,
        minutes: Vec<u64>,
        texts: HashMap<String, IntlTexts>,
    }

    #[derive(Deserialize)]
    struct IntlTexts {
        percents: Vec<String>,
        amounts: HashMap<String, Vec<String>>,
        durations: Vec<String>,
    }

    #[test]
    fn every_language_s_figures_are_those_intl_writes() -> Result<(), Box<dyn std::error::Error>> {
        let intl: IntlFigures =
            serde_json::from_str(include_str!("../fixtures/intl_figures.json"))?;
        for language in SUPPORTED_LOCALES.iter().filter(|code| **code != "en") {
            let texts = &intl.texts[*language];
            let percents: Vec<String> = intl
                .percents
                .iter()
                .map(|english| write_percent(english, language))
                .collect();
            assert_eq!(percents, texts.percents, "{language}");
            let patterns = intl::patterns(language).ok_or(*language)?;
            for (unit, written) in &texts.amounts {
                let amounts: Option<Vec<String>> = intl
                    .amounts
                    .iter()
                    .map(|amount| write_amount(unit, *amount, patterns, language))
                    .collect();
                assert_eq!(amounts.as_ref(), Some(written), "{language} {unit}");
            }
            let durations: Vec<String> = intl
                .minutes
                .iter()
                .map(|minutes| write_duration(*minutes, language))
                .collect();
            assert_eq!(durations, texts.durations, "{language}");
        }
        Ok(())
    }

    #[test]
    fn english_is_as_it_was_and_what_is_no_percentage_stays() {
        assert_eq!(write_percent("99.95%", "en"), "99.95%");
        assert_eq!(write_percent("99.95%", "tlh"), "99.95%");
        for text in ["\u{2014}", "", "%", "99.%", "-1%", "1,5%"] {
            assert_eq!(write_percent(text, "de"), text);
        }
        for (minutes, said) in [
            (0, "0\u{a0}minutes"),
            (1, "1\u{a0}minute"),
            (90, "1\u{a0}hour, 30\u{a0}minutes"),
            (2 * 1440 + 121, "2\u{a0}days, 2\u{a0}hours, 1\u{a0}minute"),
            (1440, "1\u{a0}day, 0\u{a0}minutes"),
        ] {
            assert_eq!(write_duration(minutes, "en"), said);
        }
    }

    #[test]
    fn capacity_figure_helpers_localize_across_languages() {
        // Floored percents never round 69.96% up to 70%
        assert_eq!(format_percent_floored(69.96, 1, "en"), "69.9%");
        assert_eq!(format_percent_floored(70.0, 1, "en"), "70%");
        assert_eq!(format_percent_floored(69.96, 1, "de"), "69,9\u{a0}%");
        assert_eq!(format_percent_floored(70.0, 0, "de"), "70\u{a0}%");
        assert_eq!(format_percent_floored(72.4, 1, "fa"), "۷۲٫۴٪");

        // Grouped counts
        assert_eq!(format_number(1234.0, "en"), "1,234");
        assert_eq!(format_number(1234.0, "de"), "1.234");
        assert_eq!(format_number(1234.0, "fa"), "۱٬۲۳۴");
        assert_eq!(format_number(12.0, "en"), "12");

        // Bytes
        assert_eq!(format_bytes_in_language(512_000_000.0, "en"), "512\u{a0}MB");
        assert_eq!(
            format_bytes_in_language(3_200_000_000.0, "en"),
            "3.2\u{a0}GB"
        );
        assert_eq!(
            format_bytes_in_language(3_200_000_000.0, "de"),
            "3,2\u{a0}GB"
        );
        assert_eq!(
            format_bytes_in_language(3_200_000_000.0, "fa"),
            "۳٫۲\u{a0}GB"
        );
        assert_eq!(
            format_bytes_in_language(25_000_000_000.0, "en"),
            "25\u{a0}GB"
        );

        // Units
        assert_eq!(write_unit("day", 1, "en"), "1\u{a0}day");
        assert_eq!(write_unit("day", 6, "en"), "6\u{a0}days");
        assert_eq!(write_unit("day", 1, "de"), "1\u{a0}Tag");
        assert_eq!(write_unit("day", 6, "de"), "6\u{a0}Tage");
        assert_eq!(write_unit("day", 6, "fa"), "۶\u{a0}روز");

        // Non-finite values still localize into the reader's digits/percent affixes.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(format_percent_floored(bad, 1, "en"), "0%");
            assert_eq!(format_percent_floored(bad, 1, "de"), "0\u{a0}%");
            assert_eq!(format_percent_floored(bad, 1, "fa"), "۰٪");
            assert_eq!(format_number(bad, "en"), "0");
            assert_eq!(format_number(bad, "de"), "0");
            assert_eq!(format_number(bad, "fa"), "۰");
            assert_eq!(format_bytes_in_language(bad, "en"), "0\u{a0}MB");
            assert_eq!(format_bytes_in_language(bad, "de"), "0\u{a0}MB");
        }

        // Negative numbers, negative bytes, and unknown unit English fallback.
        assert_eq!(format_number(-1234.0, "en"), "-1,234");
        assert_eq!(format_number(-1234.0, "de"), "-1.234");
        assert_eq!(format_bytes_in_language(-42.0, "en"), "0\u{a0}MB");
        assert_eq!(write_unit("widget", 1, "de"), "1\u{a0}widget");
        assert_eq!(write_unit("widget", 3, "de"), "3\u{a0}widgets");
    }
}
