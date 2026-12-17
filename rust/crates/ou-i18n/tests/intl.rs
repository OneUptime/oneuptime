//! `ou_i18n::intl` writes what Node's `Intl` writes: the samples of
//! `node Scripts/I18n/ServerIntl.js`, in every language the server writes.

use ou_i18n::intl::{
    format_day, format_day_range, format_money, format_month, format_percent, Day,
};
use serde::Deserialize;
use std::collections::BTreeMap;

const SAMPLES: &str = include_str!("intl_samples.json");

#[derive(Deserialize)]
struct Money {
    amount: f64,
    currency: String,
    decimals: usize,
    text: String,
}

#[derive(Deserialize)]
struct Percent {
    percent: f64,
    text: String,
}

#[derive(Deserialize)]
struct Dated {
    day: String,
    text: String,
}

#[derive(Deserialize)]
struct Month {
    month: String,
    text: String,
}

#[derive(Deserialize)]
struct Range {
    start: String,
    end: String,
    text: String,
}

#[derive(Deserialize)]
struct Samples {
    money: Vec<Money>,
    percents: Vec<Percent>,
    days: Vec<Dated>,
    months: Vec<Month>,
    ranges: Vec<Range>,
}

/// "2026-11-16", or a month's first day for "2026-11".
fn day(text: &str) -> Result<Day, Box<dyn std::error::Error>> {
    let mut fields = text.split('-');
    let mut next = || fields.next().unwrap_or("1").parse::<u32>();
    Ok(Day {
        year: i32::try_from(next()?)?,
        month: next()?,
        day: next()?,
    })
}

#[test]
fn every_figure_is_written_as_intl_writes_it() -> Result<(), Box<dyn std::error::Error>> {
    let languages: BTreeMap<String, Samples> = serde_json::from_str(SAMPLES)?;
    assert_eq!(languages.len(), ou_i18n::SUPPORTED_LOCALES.len());
    for (language, samples) in &languages {
        for sample in &samples.money {
            let money = format_money(language, sample.amount, &sample.currency, sample.decimals);
            assert_eq!(money, sample.text, "{language}");
        }
        for sample in &samples.percents {
            // English alone reads as `toFixed` writes a percent: no thousands separator.
            let wanted = if language == "en" {
                sample.text.replace(',', "")
            } else {
                sample.text.clone()
            };
            assert_eq!(
                format_percent(language, sample.percent),
                wanted,
                "{language}"
            );
        }
        for sample in &samples.days {
            assert_eq!(
                format_day(language, day(&sample.day)?),
                sample.text,
                "{language}"
            );
        }
        for sample in &samples.months {
            assert_eq!(
                format_month(language, day(&sample.month)?),
                sample.text,
                "{language}"
            );
        }
        for sample in &samples.ranges {
            let range = format_day_range(language, day(&sample.start)?, day(&sample.end)?);
            assert_eq!(range, sample.text, "{language}");
        }
    }
    Ok(())
}
