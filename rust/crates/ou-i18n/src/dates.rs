//! DATES IN THE READER'S LANGUAGE (Node's `OneUptimeDate` and `DateLanguage`).
//!
//! What the server sends a person writes a date in the language they read. In English it is as
//! moment wrote it: "Dec 4, 2026, 10:15 AM". In another language its words, their order, its
//! marks and its digits are those Intl writes on a page in the language: "4. Dez. 2026, 10:15",
//! "2026年12月4日 午前10:15", "۴ دسامبر ۲۰۲۶، ۱۰:۱۵". The time is the reader's own wall clock
//! already: whoever writes one reads their time zone and their clock.
//!
//! `src/intl.json` holds them, read from Node.js's Intl (the Unicode CLDR) by
//! `Scripts/I18n/ServerIntl.js` (`npm run i18n:server-intl`), shared with [`crate::intl`] and
//! [`crate::figures`]: run it to add a language. The tests hold every shape of a date to what
//! Intl writes (`fixtures/intl_dates.json`).

use chrono::{Datelike, NaiveDateTime, Timelike};

use crate::intl::{self, Day, Patterns};
use crate::{to_reader_language, DEFAULT_LANGUAGE};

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

    /// Its pattern's name under `dates.shapes` in `intl.json`.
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

/// `at`, a time on the reader's own wall clock, in `language` ("de", "pt-BR"): as Intl writes it
/// there, and in English for a language the server does not write in.
pub fn write_date(at: NaiveDateTime, shape: DateShape, language: &str) -> String {
    let reader = to_reader_language(Some(language));
    if reader == DEFAULT_LANGUAGE {
        return write_english(at, shape);
    }
    intl::patterns(reader)
        .and_then(|patterns| write_localized(at, shape, patterns))
        .unwrap_or_else(|| write_english(at, shape))
}

/// The month `at` is in, in full, with its year, in `language`: "July 2026", "Juli 2026",
/// "2026年7月" (moment's "MMMM YYYY").
pub fn write_month(at: NaiveDateTime, language: &str) -> String {
    let reader = to_reader_language(Some(language));
    if reader == DEFAULT_LANGUAGE {
        return at.format("%B %Y").to_string();
    }
    intl::format_month(
        reader,
        Day {
            year: at.year(),
            month: at.month(),
            day: at.day(),
        },
    )
}

/// A figure the server wrote itself - a zone's offset, "GMT+08" - in the digits of `language`:
/// Persian's own, Latin ones in every other (`writeDigitsInLocale`).
pub fn write_digits(text: &str, language: &str) -> String {
    match intl::patterns(language) {
        Some(patterns) => patterns.in_digits(text),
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

fn write_localized(at: NaiveDateTime, shape: DateShape, patterns: &Patterns) -> Option<String> {
    let pattern = patterns.dates.shapes.get(shape.name())?;
    let month_index = usize::try_from(at.month0()).ok()?;
    let weekday = patterns
        .dates
        .weekdays
        .get(usize::try_from(at.weekday().num_days_from_sunday()).ok()?)?;
    let (is_afternoon, twelve) = at.hour12();
    let day_period = patterns.dates.day_periods.get(usize::from(is_afternoon))?;
    let hour = match shape.time {
        Some(Clock::TwelveHour) => twelve.to_string(),
        _ => format!("{:02}", at.hour()),
    };

    let mut written = String::new();
    let mut rest = pattern.as_str();
    while let Some((before, after)) = rest.split_once('{') {
        written.push_str(before);
        let Some((field, after)) = after.split_once('}') else {
            break;
        };
        rest = after;
        match field {
            "d" => written.push_str(&patterns.in_digits(&at.day().to_string())),
            "dd" => written.push_str(&patterns.in_digits(&format!("{:02}", at.day()))),
            "y" => written.push_str(&patterns.in_digits(&at.year().to_string())),
            "hour" => written.push_str(&patterns.in_digits(&hour)),
            "minute" => written.push_str(&patterns.in_digits(&format!("{:02}", at.minute()))),
            "weekday" => written.push_str(weekday),
            "dayPeriod" => written.push_str(day_period),
            month => {
                let list = month
                    .strip_prefix('m')
                    .and_then(|idx| idx.parse::<usize>().ok())?;
                let name = patterns.dates.months.get(list)?.get(month_index)?;
                written.push_str(name);
            }
        }
    }
    written.push_str(rest);
    Some(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SUPPORTED_LOCALES;
    use serde::Deserialize;
    use std::collections::HashMap;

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

    #[test]
    fn clock_constructor_and_localized_pattern_edge_cases() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(Clock::twelve_hour(true), Clock::TwelveHour);
        assert_eq!(Clock::twelve_hour(false), Clock::TwentyFourHour);

        let at: NaiveDateTime = "2026-12-04T05:07:00".parse()?;
        // Zero-padded `{dd}` and malformed unclosed placeholder handling.
        let mut custom: Patterns = serde_json::from_str(&serde_json::to_string(
            &serde_json::from_str::<HashMap<String, serde_json::Value>>(include_str!("intl.json"))?
                ["de"],
        )?)?;
        custom
            .dates
            .shapes
            .insert("date".to_string(), "{dd} {m0} {y}".to_string());
        assert_eq!(
            write_localized(at, DateShape::DAY, &custom),
            Some("04 Dez. 2026".to_string())
        );
        custom
            .dates
            .shapes
            .insert("date".to_string(), "{d}{unclosed".to_string());
        assert_eq!(
            write_localized(at, DateShape::DAY, &custom),
            Some("4{unclosed".to_string())
        );
        Ok(())
    }
}
