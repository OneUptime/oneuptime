//! How often a monitor is checked (`MonitorCheckScheduleUtil.getCadenceSeconds`): the time
//! between the next two runs of its monitoring interval, read as the dashboard reads it
//! (`MonitoringIntervalUtil.toCronOrNull`) and run as `CronTab` runs a cron expression, in
//! UTC.

use crate::monitors::sql::is_js_space;
use chrono::{DateTime, Datelike, Duration as TimeDelta, NaiveDate, Timelike, Utc};
use std::time::Duration;

/// The schedules of `CronTab.PRESETS`, by their labels as `toLookupKey` writes them.
const PRESET_LABELS: [(&str, &str); 18] = [
    ("every minute", "* * * * *"),
    ("every 5 minutes", "*/5 * * * *"),
    ("every 10 minutes", "*/10 * * * *"),
    ("every 15 minutes", "*/15 * * * *"),
    ("every 30 minutes", "*/30 * * * *"),
    ("every hour", "0 * * * *"),
    ("every 2 hours", "0 */2 * * *"),
    ("every 3 hours", "0 */3 * * *"),
    ("every 6 hours", "0 */6 * * *"),
    ("every 12 hours", "0 */12 * * *"),
    ("every day at midnight", "0 0 * * *"),
    ("every day at 9:00 am", "0 9 * * *"),
    ("every monday at 9:00 am", "0 9 * * 1"),
    ("every week (sunday at midnight)", "0 0 * * 0"),
    ("every month (1st at midnight)", "0 0 1 * *"),
    ("every 3 months (1st at midnight)", "0 0 1 */3 *"),
    ("every 6 months (1st at midnight)", "0 0 1 */6 *"),
    ("every year (jan 1st at midnight)", "0 0 1 1 *"),
];

/// The dashboard's interval dropdown labels that are not presets (`DASHBOARD_DROPDOWN_LABELS`),
/// and the adverbs (`ADVERB_LABELS`).
const OTHER_LABELS: [(&str, &str); 10] = [
    ("every 2 minutes", "*/2 * * * *"),
    ("every day", "0 0 * * *"),
    ("minutely", "* * * * *"),
    ("hourly", "0 * * * *"),
    ("daily", "0 0 * * *"),
    ("nightly", "0 0 * * *"),
    ("weekly", "0 0 * * 0"),
    ("monthly", "0 0 1 * *"),
    ("yearly", "0 0 1 1 *"),
    ("annually", "0 0 1 1 *"),
];

/// Numbers the duration grammar reads spelled out (`SPELLED_NUMBERS`).
const SPELLED_NUMBERS: [(&str, u64); 18] = [
    ("a", 1),
    ("an", 1),
    ("one", 1),
    ("two", 2),
    ("three", 3),
    ("four", 4),
    ("five", 5),
    ("six", 6),
    ("seven", 7),
    ("eight", 8),
    ("nine", 9),
    ("ten", 10),
    ("eleven", 11),
    ("twelve", 12),
    ("fifteen", 15),
    ("twenty", 20),
    ("thirty", 30),
    ("sixty", 60),
];

/// Month and day names as `CronTab` reads them: by their first three letters.
const MONTH_NAMES: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const DAY_NAMES: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// How far `CronTab.computeNext` searches (`MAX_SEARCH_ITERATIONS`).
const MAX_SEARCH_ITERATIONS: u32 = 1_000_000;

/// The time between the next two runs of `monitoring_interval` after `from`; `None` for an
/// interval that is not a schedule, or one that does not run twice within the search (a
/// 30th of February). The TS probe also gives up at once on a day no month it names has, even
/// one a day of the week it names makes run: that is not copied.
pub(crate) fn cadence(monitoring_interval: &str, from: DateTime<Utc>) -> Option<Duration> {
    let [first, second] = next_two_runs(monitoring_interval, from)?;
    (second - first)
        .to_std()
        .ok()
        .filter(|cadence| !cadence.is_zero())
}

/// After how long a monitor that is checked at `from` is due again: at its next run, and not
/// before the time between two of its runs is over.
pub(crate) fn due_again_in(monitoring_interval: &str, from: DateTime<Utc>) -> Option<Duration> {
    let [first, second] = next_two_runs(monitoring_interval, from)?;
    (first - from).max(second - first).to_std().ok()
}

fn next_two_runs(monitoring_interval: &str, from: DateTime<Utc>) -> Option<[DateTime<Utc>; 2]> {
    let parsed = Cron::parse(&to_cron(monitoring_interval)?)?;
    let first = parsed.next_after(from)?;
    Some([first, parsed.next_after(first)?])
}

/// The cron expression `value` stands for (`MonitoringIntervalUtil.toCronOrNull`): a cron
/// expression itself, a label of the dashboard's, or a duration such as "every 5 minutes".
fn to_cron(value: &str) -> Option<String> {
    let collapsed = collapse_spaces(value);
    if collapsed.is_empty() {
        return None;
    }
    if is_valid_cron(&collapsed) {
        return Some(collapsed);
    }
    let key = lookup_key(&collapsed);
    let loose_key = collapse_spaces(&key.replace(['-', '_'], " "));
    label(&key)
        .or_else(|| label(&loose_key))
        .or_else(|| from_duration_grammar(&key))
        .or_else(|| from_duration_grammar(&loose_key))
}

/// `value` with each run of spaces one space, trimmed.
fn collapse_spaces(value: &str) -> String {
    value
        .split(is_js_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `toLookupKey`: no quotes around it, no dots after it, lower case.
fn lookup_key(collapsed: &str) -> String {
    let unquoted = collapsed
        .trim_start_matches(['"', '\''])
        .trim_end_matches(['"', '\'']);
    unquoted.trim_end_matches('.').trim().to_lowercase()
}

/// The schedule a label names.
fn label(key: &str) -> Option<String> {
    PRESET_LABELS
        .iter()
        .chain(OTHER_LABELS.iter())
        .find(|(label, _)| *label == key)
        .map(|(_, cron)| (*cron).to_string())
}

/// `fromDurationGrammar`: `^(every\s+)?(?:(\d+)\s*|([a-z]+)\s+)?([a-z]+)$`, the count one, a
/// number of minutes or hours that divides an hour or a day evenly, one day or one week.
fn from_duration_grammar(key: &str) -> Option<String> {
    let is_letters = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_lowercase());
    // A key that starts "every " and does not read as a duration after it reads as none: the
    // other way to match, "every" as the count, is no number.
    let (has_every, rest) = match key.strip_prefix("every ") {
        Some(rest) => (true, rest.trim_start_matches(' ')),
        None => (false, key),
    };
    let (count, unit) = if rest.starts_with(|c: char| c.is_ascii_digit()) {
        let digits_end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let (digits, unit) = rest.split_at(digits_end);
        (
            Some(digits.parse::<u64>().unwrap_or(u64::MAX)),
            unit.trim_start_matches(' '),
        )
    } else {
        match rest.split_once(' ') {
            Some((word, unit)) => {
                if !is_letters(word) {
                    return None;
                }
                let spelled = SPELLED_NUMBERS
                    .iter()
                    .find(|(name, _)| *name == word)
                    .map(|(_, count)| *count)?;
                (Some(spelled), unit.trim_start_matches(' '))
            }
            None => (None, rest),
        }
    };
    if !is_letters(unit) {
        return None;
    }
    let count = match count {
        Some(count) => count,
        None if has_every => 1,
        None => return None,
    };
    match unit {
        "m" | "min" | "mins" | "minute" | "minutes" => match count {
            1 => Some("* * * * *".to_string()),
            60 => Some("0 * * * *".to_string()),
            2..=59 if 60 % count == 0 => Some(format!("*/{count} * * * *")),
            _ => None,
        },
        "h" | "hr" | "hrs" | "hour" | "hours" => match count {
            1 => Some("0 * * * *".to_string()),
            24 => Some("0 0 * * *".to_string()),
            2..=23 if 24 % count == 0 => Some(format!("0 */{count} * * *")),
            _ => None,
        },
        "d" | "day" | "days" if count == 1 => Some("0 0 * * *".to_string()),
        "w" | "week" | "weeks" if count == 1 => Some("0 0 * * 0".to_string()),
        _ => None,
    }
}

/// `CronTab.isValid`: five or six fields that parse, and no workflow variable.
fn is_valid_cron(expression: &str) -> bool {
    !(expression.contains("{{") && expression.contains("}}")) && Cron::parse(expression).is_some()
}

/// The values a cron field allows, sorted, and whether it was a bare `*`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    values: Vec<u32>,
    is_wildcard: bool,
}

impl Field {
    /// `CronTab.parseField`: comma-separated terms, each `*`, `a`, `a-b`, with an optional
    /// `/step` (`a/step` running from `a` to the field's end), and month or day names.
    fn parse(field: &str, min: u32, max: u32, names: Option<&[&str]>) -> Option<Self> {
        let mut values = Vec::new();
        for term in field.split(',') {
            let term = term.trim_matches(is_js_space);
            if term.is_empty() {
                return None;
            }
            let mut parts = term.split('/');
            let range = parts.next()?;
            let step = match parts.next() {
                Some(step) if !step.is_empty() && step.bytes().all(|b| b.is_ascii_digit()) => {
                    step.parse::<u64>().unwrap_or(u64::MAX)
                }
                Some(_) => return None,
                None => 1,
            };
            if parts.next().is_some() || step == 0 {
                return None;
            }
            let has_step = term.contains('/');
            let (start, end) = if range == "*" {
                (min, max)
            } else if let Some((start, end)) = range.split_once('-') {
                if end.contains('-') {
                    return None;
                }
                let (start, end) = (value(start, min, max, names)?, value(end, min, max, names)?);
                if start > end {
                    return None;
                }
                (start, end)
            } else {
                let start = value(range, min, max, names)?;
                (start, if has_step { max } else { start })
            };
            let mut at = u64::from(start);
            while at <= u64::from(end) {
                values.push(u32::try_from(at).ok()?);
                at = at.saturating_add(step);
            }
        }
        values.sort_unstable();
        values.dedup();
        Some(Self {
            values,
            is_wildcard: field == "*",
        })
        .filter(|field| !field.values.is_empty())
    }

    fn allows(&self, value: u32) -> bool {
        self.values.contains(&value)
    }

    /// The first allowed value from `current` on (`nextAllowed`).
    fn next_from(&self, current: u32) -> Option<u32> {
        self.values.iter().copied().find(|value| *value >= current)
    }
}

/// `CronTab.parseValue`: a number in `min..=max`, or a name by its first three letters.
fn value(raw: &str, min: u32, max: u32, names: Option<&[&str]>) -> Option<u32> {
    let token = raw.trim_matches(is_js_space).to_lowercase();
    let value = if !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit()) {
        token.parse::<u32>().unwrap_or(u32::MAX)
    } else {
        let prefix: String = token.chars().take(3).collect();
        let index = names?.iter().position(|name| *name == prefix)?;
        u32::try_from(index).ok()? + min
    };
    (min..=max).contains(&value).then_some(value)
}

/// A parsed cron expression (`ParsedCron`).
#[derive(Debug)]
struct Cron {
    second: Field,
    minute: Field,
    hour: Field,
    day_of_month: Field,
    month: Field,
    day_of_week: Field,
}

impl Cron {
    /// `CronTab.parse`: five fields, or six with seconds first.
    fn parse(expression: &str) -> Option<Self> {
        let fields: Vec<&str> = expression
            .split(is_js_space)
            .filter(|f| !f.is_empty())
            .collect();
        let (second, rest) = match fields.as_slice() {
            [minute, hour, dom, month, dow] => ("0", [*minute, *hour, *dom, *month, *dow]),
            [second, minute, hour, dom, month, dow] => {
                (*second, [*minute, *hour, *dom, *month, *dow])
            }
            _ => return None,
        };
        let [minute, hour, day_of_month, month, day_of_week] = rest;
        let mut day_of_week = Field::parse(day_of_week, 0, 7, Some(&DAY_NAMES))?;
        // Both 0 and 7 are Sunday.
        for value in &mut day_of_week.values {
            if *value == 7 {
                *value = 0;
            }
        }
        day_of_week.values.sort_unstable();
        day_of_week.values.dedup();
        Some(Self {
            second: Field::parse(second, 0, 59, None)?,
            minute: Field::parse(minute, 0, 59, None)?,
            hour: Field::parse(hour, 0, 23, None)?,
            day_of_month: Field::parse(day_of_month, 1, 31, None)?,
            month: Field::parse(month, 1, 12, Some(&MONTH_NAMES))?,
            day_of_week,
        })
    }

    /// `CronTab.computeNext`: the first run from the whole second after `from` on.
    fn next_after(&self, from: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let mut cursor = from.with_nanosecond(0)? + TimeDelta::seconds(1);
        for _ in 0..MAX_SEARCH_ITERATIONS {
            if !self.month.allows(cursor.month()) {
                cursor = self.first_of_next_allowed_month(cursor)?;
            } else if !self.day_matches(cursor) {
                cursor = start_of_next_day(cursor)?;
            } else if !self.hour.allows(cursor.hour()) {
                cursor = match self.hour.next_from(cursor.hour()) {
                    Some(hour) => cursor.date_naive().and_hms_opt(hour, 0, 0)?.and_utc(),
                    None => start_of_next_day(cursor)?,
                };
            } else if !self.minute.allows(cursor.minute()) {
                cursor = match self.minute.next_from(cursor.minute()) {
                    Some(minute) => cursor.with_minute(minute)?.with_second(0)?,
                    None => cursor.with_minute(0)?.with_second(0)? + TimeDelta::hours(1),
                };
            } else if !self.second.allows(cursor.second()) {
                cursor = match self.second.next_from(cursor.second()) {
                    Some(second) => cursor.with_second(second)?,
                    None => cursor.with_second(0)? + TimeDelta::minutes(1),
                };
            } else {
                return Some(cursor);
            }
        }
        None
    }

    /// `dayMatches`: either day field when both are restricted, else the restricted one.
    fn day_matches(&self, cursor: DateTime<Utc>) -> bool {
        let day_of_month = self.day_of_month.allows(cursor.day());
        let day_of_week = self
            .day_of_week
            .allows(cursor.weekday().num_days_from_sunday());
        match (self.day_of_month.is_wildcard, self.day_of_week.is_wildcard) {
            (false, false) => day_of_month || day_of_week,
            (false, true) => day_of_month,
            (true, false) => day_of_week,
            (true, true) => true,
        }
    }

    /// `advanceToNextMonth`: midnight on the first of the next month the schedule allows.
    fn first_of_next_allowed_month(&self, cursor: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let (mut year, mut month) = (cursor.year(), cursor.month());
        loop {
            month += 1;
            if month > 12 {
                month = 1;
                year += 1;
            }
            if self.month.allows(month) {
                break;
            }
        }
        Some(
            NaiveDate::from_ymd_opt(year, month, 1)?
                .and_hms_opt(0, 0, 0)?
                .and_utc(),
        )
    }
}

/// Midnight after `cursor`'s day.
fn start_of_next_day(cursor: DateTime<Utc>) -> Option<DateTime<Utc>> {
    Some(
        cursor
            .date_naive()
            .succ_opt()?
            .and_hms_opt(0, 0, 0)?
            .and_utc(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
        Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
    }

    #[test]
    fn intervals_are_read_as_the_dashboard_reads_them() {
        for (interval, cron) in [
            ("*/5 * * * *", Some("*/5 * * * *")),
            ("  */5   *\u{a0}* * *  ", Some("*/5 * * * *")),
            ("0 */30 * * * *", Some("0 */30 * * * *")),
            ("Every 5 minutes", Some("*/5 * * * *")),
            ("\"Every Day at 9:00 AM.\"", Some("0 9 * * *")),
            ("every-6-hours", Some("0 */6 * * *")),
            ("every_2_minutes", Some("*/2 * * * *")),
            ("Every week (Sunday at midnight)", Some("0 0 * * 0")),
            ("nightly", Some("0 0 * * *")),
            ("annually", Some("0 0 1 1 *")),
            ("every minute", Some("* * * * *")),
            ("every hour", Some("0 * * * *")),
            ("every day", Some("0 0 * * *")),
            ("every week", Some("0 0 * * 0")),
            ("every 20 minutes", Some("*/20 * * * *")),
            ("every twenty minutes", Some("*/20 * * * *")),
            ("15m", Some("*/15 * * * *")),
            ("1m", Some("* * * * *")),
            ("60 mins", Some("0 * * * *")),
            ("an hour", Some("0 * * * *")),
            ("every 8 hrs", Some("0 */8 * * *")),
            ("24h", Some("0 0 * * *")),
            ("1 day", Some("0 0 * * *")),
            ("one week", Some("0 0 * * 0")),
            ("every 7 minutes", None),
            ("every 5 hours", None),
            ("2 days", None),
            ("2 weeks", None),
            ("every 0 minutes", None),
            ("every 99999999999999999999 minutes", None),
            ("minutes", None),
            ("every every minute", None),
            ("every 5 lightyears", None),
            ("five", None),
            ("every 5m!", None),
            ("every! minute", None),
            ("{{interval}} * * * *", None),
            ("", None),
            ("   ", None),
        ] {
            assert_eq!(to_cron(interval).as_deref(), cron, "{interval:?}");
        }
    }

    #[test]
    fn cron_fields_parse_as_cron_tab_parses_them() {
        let parse = |field: &str| Field::parse(field, 1, 12, Some(&MONTH_NAMES)).map(|f| f.values);
        assert_eq!(parse("*/4"), Some(vec![1, 5, 9]));
        assert_eq!(parse("3/4"), Some(vec![3, 7, 11]));
        assert_eq!(parse("jan-mar,Dec"), Some(vec![1, 2, 3, 12]));
        assert_eq!(parse("February"), Some(vec![2]));
        assert_eq!(parse("2-6/2, 2"), Some(vec![2, 4, 6]));
        for invalid in [
            "", "1,", "0", "13", "1-2-3", "3-1", "*/0", "*/x", "*/", "1/2/3", "-1", "ja", "x",
        ] {
            assert_eq!(parse(invalid), None, "{invalid:?}");
        }
        let days = Cron::parse("0 0 * * 7,sun,mon-tue").map(|cron| cron.day_of_week.values);
        assert_eq!(days, Some(vec![0, 1, 2]));
        assert!(Cron::parse("* * * *").is_none());
        assert!(Cron::parse("* * * * * * *").is_none());
        assert!(Cron::parse("60 * * * * *").is_none());
    }

    #[test]
    fn the_cadence_is_the_time_between_the_next_two_runs() -> TestResult {
        let from = at("2026-01-15T10:07:30.500Z")?;
        for (interval, seconds) in [
            ("* * * * *", Some(60)),
            ("*/5 * * * *", Some(300)),
            ("Every 2 hours", Some(7_200)),
            ("*/20 * * * * *", Some(20)),
            ("0 9 * * 1", Some(604_800)),
            // The 1st of February, then of March.
            ("0 0 1 * *", Some(28 * 86_400)),
            // The 31st of January, then of March: February has none.
            ("0 0 31 * *", Some(59 * 86_400)),
            // The 1st, or any Monday: Mondays the 19th and 26th of January.
            ("0 0 1 * mon", Some(7 * 86_400)),
            // At 10:30 and at 11:00.
            ("0,30 10-11 * * *", Some(1_800)),
            // A minute with no allowed second left rolls on to the next.
            ("10 * * * * *", Some(60)),
            // No February has a 30th: the search gives up.
            ("0 0 30 2 *", None),
            // A 30th of February, or any Monday of it: its Mondays.
            ("0 0 30 2 mon", Some(7 * 86_400)),
            ("not a schedule", None),
        ] {
            assert_eq!(
                cadence(interval, from).map(|c| c.as_secs()),
                seconds,
                "{interval:?}"
            );
        }
        // The 29th of February comes every leap year.
        assert_eq!(
            cadence("0 0 29 2 *", from).map(|c| c.as_secs() / 86_400),
            Some(4 * 365 + 1)
        );
        Ok(())
    }

    #[test]
    fn a_monitor_is_due_again_at_its_next_run_and_not_within_its_interval() -> TestResult {
        let from = at("2026-01-15T10:07:30Z")?;
        for (interval, seconds) in [
            // The next run is in two and a half minutes, but only five after the last one.
            ("*/5 * * * *", Some(300)),
            ("Every day", Some(86_400)),
            // The next run is on Monday at 9:00, the one after it five minutes later.
            ("*/5 9 * * 1", Some(3 * 86_400 + 22 * 3_600 + 52 * 60 + 30)),
            ("not a schedule", None),
        ] {
            assert_eq!(
                due_again_in(interval, from).map(|wait| wait.as_secs()),
                seconds,
                "{interval:?}"
            );
        }
        Ok(())
    }
}
