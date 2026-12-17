//! DATES IN THE READER'S LANGUAGE (Node's `OneUptimeDate` and `DateLanguage`).
//!
//! What the server sends a person writes a date in the language they read. In English it is as
//! moment wrote it: "Dec 4, 2026, 10:15 AM". In another language its words, their order, its
//! marks and its digits are those Intl writes on a page in the language: "4. Dez. 2026, 10:15",
//! "2026年12月4日 午前10:15", "۴ دسامبر ۲۰۲۶، ۱۰:۱۵". The time is the reader's own wall clock
//! already: whoever writes one reads their time zone and their clock.
//!
//! `data/date_formats.json` holds them, read from Node.js's Intl (the Unicode CLDR) by
//! `Scripts/I18n/WriteServerDateFormats.js`: run it to add a language. The tests hold every
//! shape of a date to what Intl writes (`fixtures/intl_dates.json`).

use chrono::{Datelike, NaiveDateTime, Timelike};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::OnceLock;

use crate::to_reader_language;

/// The clock a time of day is written on (`ClockFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clock {
    /// "5:14 AM".
    TwelveHour,
    /// "05:14".
    TwentyFourHour,
}

impl Clock {
    /// The 12-hour clock, or the 24-hour one.
    pub const fn twelve_hour(is_twelve_hour: bool) -> Self {
        if is_twelve_hour {
            Self::TwelveHour
        } else {
            Self::TwentyFourHour
        }
    }
}

/// What a date says (`DateTextShape`): the month and the day, and which of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateShape {
    /// The day of the week, by its short name.
    pub weekday: bool,
    /// The year.
    pub year: bool,
    /// The time of day, on this clock.
    pub time: Option<Clock>,
}

impl DateShape {
    /// The day alone: "Dec 4, 2026".
    pub const DAY: Self = Self {
        weekday: false,
        year: true,
        time: None,
    };

    /// The day and the time: "Dec 4, 2026, 10:15 AM".
    pub const fn day_and_time(clock: Clock) -> Self {
        Self {
            time: Some(clock),
            ..Self::DAY
        }
    }

    /// Its pattern's name in `date_formats.json`.
    fn name(self) -> &'static str {
        match (self.weekday, self.year, self.time) {
            (false, true, None) => "date",
            (false, false, None) => "date-withoutYear",
            (true, true, None) => "weekday-date",
            (true, false, None) => "weekday-date-withoutYear",
            (false, true, Some(Clock::TwentyFourHour)) => "date-time24",
            (false, false, Some(Clock::TwentyFourHour)) => "date-withoutYear-time24",
            (true, true, Some(Clock::TwentyFourHour)) => "weekday-date-time24",
            (true, false, Some(Clock::TwentyFourHour)) => "weekday-date-withoutYear-time24",
            (false, true, Some(Clock::TwelveHour)) => "date-time12",
            (false, false, Some(Clock::TwelveHour)) => "date-withoutYear-time12",
            (true, true, Some(Clock::TwelveHour)) => "weekday-date-time12",
            (true, false, Some(Clock::TwelveHour)) => "weekday-date-withoutYear-time12",
        }
    }
}

/// How one language writes a date.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DateFormats {
    /// Its ten digits, 0 to 9.
    digits: String,
    /// January to December, as a date writes them.
    months: Vec<String>,
    /// Sunday to Saturday.
    weekdays: Vec<String>,
    /// The halves of a day on a 12-hour clock.
    day_periods: Vec<String>,
    /// Each shape's pattern: "{day}. {month} {year}, {hour}:{minute}".
    patterns: HashMap<String, String>,
    /// January to December in full, as they stand by a year.
    long_months: Vec<String>,
    /// A month in full and its year: "{month} {year}".
    month_and_year: String,
}

fn date_formats() -> &'static HashMap<String, DateFormats> {
    static FORMATS: OnceLock<HashMap<String, DateFormats>> = OnceLock::new();
    FORMATS.get_or_init(|| {
        serde_json::from_str(include_str!("../data/date_formats.json")).unwrap_or_default()
    })
}

/// `at`, a time on the reader's own wall clock, in `language` ("de", "pt-BR"): as Intl writes it
/// there, and in English for a language the server does not write in.
pub fn write_date(at: NaiveDateTime, shape: DateShape, language: &str) -> String {
    date_formats()
        .get(to_reader_language(Some(language)))
        .and_then(|formats| write_localized(at, shape, formats))
        .unwrap_or_else(|| write_english(at, shape))
}

/// The month `at` is in, in full, with its year, in `language`: "July 2026", "Juli 2026",
/// "2026年7月" (moment's "MMMM YYYY").
pub fn write_month(at: NaiveDateTime, language: &str) -> String {
    date_formats()
        .get(to_reader_language(Some(language)))
        .and_then(|formats| {
            let month = formats
                .long_months
                .get(usize::try_from(at.month0()).ok()?)?;
            let year = in_digits(&at.year().to_string(), &formats.digits);
            let pattern = formats.month_and_year.replace("{year}", &year);
            Some(pattern.replace("{month}", month))
        })
        .unwrap_or_else(|| at.format("%B %Y").to_string())
}

/// A figure the server wrote itself - a zone's offset, "GMT+08" - in the digits of `language`:
/// Persian's own, Latin ones in every other (`writeDigitsInLocale`).
pub fn write_digits(text: &str, language: &str) -> String {
    match date_formats().get(to_reader_language(Some(language))) {
        Some(formats) => in_digits(text, &formats.digits),
        None => text.to_string(),
    }
}

/// As moment writes it: "Fri, Dec 4, 2026, 10:15 AM".
fn write_english(at: NaiveDateTime, shape: DateShape) -> String {
    let mut format = String::new();
    if shape.weekday {
        format.push_str("%a, ");
    }
    format.push_str("%b %-d");
    if shape.year {
        format.push_str(", %Y");
    }
    match shape.time {
        Some(Clock::TwelveHour) => format.push_str(", %-I:%M %p"),
        Some(Clock::TwentyFourHour) => format.push_str(", %H:%M"),
        None => {}
    }
    at.format(&format).to_string()
}

fn write_localized(at: NaiveDateTime, shape: DateShape, formats: &DateFormats) -> Option<String> {
    let pattern = formats.patterns.get(shape.name())?;
    let month = formats.months.get(usize::try_from(at.month0()).ok()?)?;
    let weekday = at.weekday().num_days_from_sunday();
    let weekday = formats.weekdays.get(usize::try_from(weekday).ok()?)?;
    let (is_afternoon, twelve) = at.hour12();
    let day_period = formats.day_periods.get(usize::from(is_afternoon))?;
    let hour = match shape.time {
        Some(Clock::TwelveHour) => twelve.to_string(),
        _ => format!("{:02}", at.hour()),
    };
    let digits = |text: String| in_digits(&text, &formats.digits);
    Some(
        pattern
            .replace("{day}", &digits(at.day().to_string()))
            .replace("{year}", &digits(at.year().to_string()))
            .replace("{hour}", &digits(hour))
            .replace("{minute}", &digits(format!("{:02}", at.minute())))
            .replace("{month}", month)
            .replace("{weekday}", weekday)
            .replace("{dayPeriod}", day_period),
    )
}

/// `text` with each Latin digit written as one of `digits`.
fn in_digits(text: &str, digits: &str) -> String {
    text.chars()
        .map(|character| {
            character
                .to_digit(10)
                .and_then(|digit| digits.chars().nth(usize::try_from(digit).ok()?))
                .unwrap_or(character)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SUPPORTED_LOCALES;

    /// What Intl writes: each language's text of each date, by the shape's name, and of the
    /// month each is in.
    #[derive(Deserialize)]
    struct IntlDates {
        dates: Vec<NaiveDateTime>,
        texts: HashMap<String, HashMap<String, Vec<String>>>,
        months: HashMap<String, Vec<String>>,
    }

    fn every_shape() -> Vec<DateShape> {
        let clocks = [None, Some(Clock::TwelveHour), Some(Clock::TwentyFourHour)];
        let mut shapes = Vec::new();
        for time in clocks {
            for weekday in [false, true] {
                for year in [false, true] {
                    shapes.push(DateShape {
                        weekday,
                        year,
                        time,
                    });
                }
            }
        }
        shapes
    }

    #[test]
    fn every_language_s_dates_are_those_intl_writes() -> Result<(), serde_json::Error> {
        let intl: IntlDates = serde_json::from_str(include_str!("../fixtures/intl_dates.json"))?;
        let shapes = every_shape();
        for language in SUPPORTED_LOCALES.iter().filter(|code| **code != "en") {
            let texts = &intl.texts[*language];
            assert_eq!(texts.len(), shapes.len(), "{language}");
            for shape in &shapes {
                let written: Vec<String> = intl
                    .dates
                    .iter()
                    .map(|at| write_date(*at, *shape, language))
                    .collect();
                assert_eq!(written, texts[shape.name()], "{language} {}", shape.name());
            }
            let months: Vec<String> = intl
                .dates
                .iter()
                .map(|at| write_month(*at, language))
                .collect();
            assert_eq!(months, intl.months[*language], "{language} months");
        }
        Ok(())
    }

    #[test]
    fn english_is_moment_s_and_a_language_not_written_in_reads_it() -> Result<(), chrono::ParseError>
    {
        let at: NaiveDateTime = "2026-12-04T05:07:00".parse()?;
        let twelve = DateShape::day_and_time(Clock::TwelveHour);
        assert_eq!(write_date(at, twelve, "en"), "Dec 4, 2026, 5:07 AM");
        assert_eq!(write_date(at, twelve, "en-GB"), "Dec 4, 2026, 5:07 AM");
        assert_eq!(write_date(at, twelve, "tlh"), "Dec 4, 2026, 5:07 AM");
        assert_eq!(
            write_date(at, twelve, "pt-BR"),
            write_date(at, twelve, "pt")
        );
        assert_eq!(write_date(at, DateShape::DAY, "en"), "Dec 4, 2026");
        assert_eq!(write_month(at, "en"), "December 2026");
        let weekday = DateShape {
            weekday: true,
            year: false,
            time: Some(Clock::TwentyFourHour),
        };
        assert_eq!(write_date(at, weekday, "en"), "Fri, Dec 4, 05:07");
        Ok(())
    }

    #[test]
    fn a_figure_is_in_the_digits_the_language_writes() {
        assert_eq!(write_digits("GMT+0330", "fa"), "GMT+۰۳۳۰");
        for language in ["ar", "de", "hi", "en", "tlh"] {
            assert_eq!(write_digits("GMT+0330", language), "GMT+0330");
        }
    }
}
