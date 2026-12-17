//! FIGURES IN THE READER'S LANGUAGE (Node's `StatusPageReportText` and `OneUptimeDate`).
//!
//! A percentage and a duration the server worked out, as the reader's language writes them:
//! "99,95 %" and "4 Stunden, 39 Minuten" in German, "۹۹٫۹۵٪" in Persian. English is written as
//! it always was: "99.95%", "4 hours, 39 minutes". An amount keeps its unit on its line.
//!
//! `data/figure_formats.json` holds how, read from Node.js's Intl (the Unicode CLDR) by
//! `Scripts/I18n/WriteServerDateFormats.js`, as the dates are ([`crate::dates`]): run it to add a
//! language. The tests hold each to what Intl writes (`fixtures/intl_figures.json`).

use serde::Deserialize;
use std::collections::HashMap;
use std::sync::OnceLock;

use crate::dates::write_digits;
use crate::to_reader_language;

/// How one language writes a figure.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FigureFormats {
    /// A percentage, around its figure: "{figure} %".
    percent: String,
    /// What it writes before a decimal.
    decimal_mark: String,
    /// A day's, an hour's and a minute's name in full, by plural form: "{amount} Stunden".
    units: HashMap<String, HashMap<String, String>>,
    /// How a duration lists two units, and three: "{0}, {1} und {2}".
    lists: Vec<String>,
}

fn formats_of(language: &str) -> Option<&'static FigureFormats> {
    static FORMATS: OnceLock<HashMap<String, FigureFormats>> = OnceLock::new();
    FORMATS
        .get_or_init(|| {
            serde_json::from_str(include_str!("../data/figure_formats.json")).unwrap_or_default()
        })
        .get(to_reader_language(Some(language)))
}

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
    let Some(formats) =
        formats_of(language).filter(|_| is_digits(whole) && decimals.is_none_or(is_digits))
    else {
        return english.to_string();
    };
    let mut written = write_digits(whole, language);
    if let Some(decimals) = decimals {
        written.push_str(&formats.decimal_mark);
        written.push_str(&write_digits(decimals, language));
    }
    formats.percent.replace("{figure}", &written)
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
    formats_of(language)
        .and_then(|formats| list_units(&parts, formats, language))
        .unwrap_or_else(|| {
            let units = parts.iter().map(|(unit, amount)| {
                let plural = if *amount == 1 { "" } else { "s" };
                format!("{amount}\u{a0}{unit}{plural}")
            });
            units.collect::<Vec<_>>().join(", ")
        })
}

fn list_units(parts: &[(&str, u64)], formats: &FigureFormats, language: &str) -> Option<String> {
    let amounts = parts
        .iter()
        .map(|(unit, amount)| write_amount(unit, *amount, formats, language))
        .collect::<Option<Vec<String>>>()?;
    if let [only] = amounts.as_slice() {
        return Some(only.clone());
    }
    let list = formats.lists.get(amounts.len().checked_sub(2)?)?.clone();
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
fn write_amount(
    unit: &str,
    amount: u64,
    formats: &FigureFormats,
    language: &str,
) -> Option<String> {
    let names = formats.units.get(unit)?;
    let name = names.get(plural_form(to_reader_language(Some(language)), amount))?;
    let amount = write_digits(&amount.to_string(), language);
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
            let formats = formats_of(language).ok_or(*language)?;
            for (unit, written) in &texts.amounts {
                let amounts: Option<Vec<String>> = intl
                    .amounts
                    .iter()
                    .map(|amount| write_amount(unit, *amount, formats, language))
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
}
