//! Cron expressions: what their fields name, and when they are due, in UTC.

use crate::js;
use chrono::{DateTime, Datelike, Duration, Months, NaiveDate, NaiveTime, Timelike, Utc};
use std::collections::BTreeSet;
use thiserror::Error;

/// The names a cron expression may use for months, from January.
const MONTH_NAMES: &[&str] = &[
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
/// The names a cron expression may use for days of the week, from Sunday.
const DAY_NAMES: &[&str] = &["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// How many letters the names of months and weekdays have for cron-parser, which Node's jobs and
/// monitors ran by: `MONDAY` is no weekday there.
pub(crate) const SHORT_NAMES: usize = 3;

/// How many years ahead a time is looked for: a leap year is among them.
const YEARS_AHEAD: i32 = 4;

/// Why a cron expression cannot be read, in the words the Dashboard has for it (`CronTab.parse`).
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CronParseError {
    /// There is no expression.
    #[error("Schedule is required.")]
    Empty,
    /// Expression did not have 5 or 6 whitespace-separated fields.
    #[error("A cron expression must have 5 or 6 fields (got {found}). Example: \"0 */18 * * *\".")]
    InvalidFieldCount {
        /// Number of whitespace-delimited fields encountered.
        found: usize,
    },
    /// A field that cannot be read, and what is wrong with it.
    #[error("{0}")]
    InvalidField(String),
}

/// A cron expression of five fields (`min hour dom month dow`), or of six with the seconds first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronExpression {
    seconds: BTreeSet<u32>,
    pub(crate) minutes: BTreeSet<u32>,
    pub(crate) hours: BTreeSet<u32>,
    days_of_month: BTreeSet<u32>,
    /// Days of a month by how many come after them: 0 is its last one.
    days_from_the_end: BTreeSet<u32>,
    pub(crate) months: BTreeSet<u32>,
    /// Weekdays, counted from Sunday.
    weekdays: BTreeSet<u32>,
    /// Weekdays with which one of a month it is, `None` for its last.
    weekdays_of_the_month: BTreeSet<(u32, Option<u32>)>,
    is_any_weekday: bool,
}

impl CronExpression {
    /// Reads an expression as Node's jobs and monitors read it, with cron-parser. Months and
    /// weekdays may go by their names of three letters, in any case (`JAN`, `mon-FRI`). It may
    /// also be `@hourly` or one of its like, and its days may be `?` for any of them, `L` for the
    /// last one of a month, `L-2` for the second before that, `FRIL` or `5L` for the last Friday
    /// and `FRI#2` or `5#2` for the second.
    pub fn parse(expression: &str) -> Result<Self, CronParseError> {
        Self::of(expression, SHORT_NAMES)
    }

    /// Reads an expression as people write it in the Dashboard (`CronTab.parse`): longer names
    /// are read too, by their first three letters.
    pub fn parse_as_shown(expression: &str) -> Result<Self, CronParseError> {
        Self::of(expression, usize::MAX)
    }

    /// Reads an expression whose months and weekdays have names of `letters` letters at most.
    fn of(expression: &str, letters: usize) -> Result<Self, CronParseError> {
        let expression = named_schedule(expression.trim());
        let fields: Vec<&str> = expression.split_whitespace().collect();
        let [second, minute, hour, days, month, weekdays] = match *fields.as_slice() {
            [minute, hour, days, month, weekday] => ["0", minute, hour, days, month, weekday],
            [second, minute, hour, days, month, weekday] => {
                [second, minute, hour, days, month, weekday]
            }
            [] => return Err(CronParseError::Empty),
            _ => {
                let found = fields.len();
                return Err(CronParseError::InvalidFieldCount { found });
            }
        };
        let seconds = read(second, 0, 59, "second", None)?;
        let minutes = read(minute, 0, 59, "minute", None)?;
        let hours = read(hour, 0, 23, "hour", None)?;
        let (days_of_month, days_from_the_end) = read_parts(days, day_from_the_end, read_days)?;
        let months = read_months(month, letters)?;
        let (numbers, weekdays_of_the_month) = read_parts(
            weekdays,
            |part| weekday_of_the_month(part, letters),
            |part| match part {
                // The last day of a week.
                "L" | "l" => Ok(BTreeSet::from([6])),
                _ => read_weekdays(part, letters),
            },
        )?;
        Ok(Self {
            seconds,
            minutes,
            hours,
            days_of_month,
            days_from_the_end,
            months,
            is_any_weekday: is_any_weekday(weekdays, &numbers),
            weekdays: numbers.into_iter().map(|day| day % 7).collect(),
            weekdays_of_the_month,
        })
    }

    /// Whether its field for the days of a month names `date`, and whether its weekdays do.
    pub(crate) fn names_day(&self, date: NaiveDate) -> (bool, bool) {
        let (day, days) = (date.day(), u32::from(date.num_days_in_month()));
        let weekday = date.weekday().num_days_from_sunday();
        let of_the_month = |which| self.weekdays_of_the_month.contains(&(weekday, which));
        (
            self.days_of_month.contains(&day) || self.days_from_the_end.contains(&(days - day)),
            self.weekdays.contains(&weekday)
                || of_the_month(Some((day - 1) / 7 + 1))
                || (day + 7 > days && of_the_month(None)),
        )
    }

    /// Whether it runs on `date`, of a month that it runs in. Where both fields name some days
    /// only, a day that either names will do.
    fn runs_on(&self, date: NaiveDate) -> bool {
        let (is_named, is_weekday_named) = self.names_day(date);
        // Every day of a leap February, as cron-parser counts them.
        let days = match date.month() {
            2 => 29,
            _ => u32::from(date.num_days_in_month()),
        };
        let is_any_day = u32::try_from(self.days_of_month.len()).is_ok_and(|named| named >= days);
        if is_any_day || self.is_any_weekday {
            is_named && is_weekday_named
        } else {
            is_named || is_weekday_named
        }
    }

    /// The first of its times on a day, from `earliest` on.
    fn time_from(&self, earliest: NaiveTime) -> Option<NaiveTime> {
        self.hours.range(earliest.hour()..).find_map(|&hour| {
            let is_first = hour == earliest.hour();
            let from = if is_first { earliest.minute() } else { 0 };
            self.minutes.range(from..).find_map(|&minute| {
                let is_first = is_first && minute == earliest.minute();
                let from = if is_first { earliest.second() } else { 0 };
                let second = self.seconds.range(from..).next()?;
                NaiveTime::from_hms_opt(hour, minute, *second)
            })
        })
    }

    /// The next time it is due after `after`, or `None` where there is none in the years ahead.
    pub fn next_after(&self, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let start = after
            .with_nanosecond(0)?
            .checked_add_signed(Duration::seconds(1))?;
        let mut date = start.date_naive();
        let end = NaiveDate::from_ymd_opt(date.year() + YEARS_AHEAD, 12, 31)?;
        let mut earliest = start.time();
        while date <= end {
            if !self.months.contains(&date.month()) {
                date = date.with_day(1)?.checked_add_months(Months::new(1))?;
            } else {
                if self.runs_on(date) {
                    if let Some(time) = self.time_from(earliest) {
                        return Some(date.and_time(time).and_utc());
                    }
                }
                date = date.succ_opt()?;
            }
            earliest = NaiveTime::MIN;
        }
        None
    }

    /// The gaps between its next `count` times after `after`, or `None` where it has fewer.
    pub(crate) fn gaps(&self, after: DateTime<Utc>, count: usize) -> Option<Vec<Duration>> {
        let times = std::iter::successors(self.next_after(after), |time| self.next_after(*time));
        let times: Vec<_> = times.take(count).collect();
        let gaps = times.windows(2).map(|pair| pair[1] - pair[0]);
        (times.len() == count).then(|| gaps.collect())
    }

    /// The longest gap between its next six times after `after`
    /// (`CronTab.getIntervalInSeconds`), or `None` where it has fewer.
    pub fn longest_gap(&self, after: DateTime<Utc>) -> Option<Duration> {
        self.gaps(after, 6)?.into_iter().max()
    }

    /// How many seconds lie between two of its times.
    pub fn interval_seconds(&self) -> Option<u64> {
        let from = NaiveDate::from_ymd_opt(2026, 1, 1)?;
        let first = self.next_after(from.and_time(NaiveTime::MIN).and_utc())?;
        let second = self.next_after(first)?;
        u64::try_from((second - first).num_seconds()).ok()
    }
}

/// The fields that `@hourly` and its like stand for. Any other expression stays as it is.
fn named_schedule(expression: &str) -> &str {
    match expression.to_ascii_lowercase().as_str() {
        "@yearly" | "@annually" => "0 0 1 1 *",
        "@monthly" => "0 0 1 * *",
        "@weekly" => "0 0 * * 0",
        "@daily" | "@midnight" => "0 0 * * *",
        "@hourly" => "0 * * * *",
        _ => expression,
    }
}

pub(crate) fn read(
    field: &str,
    min: u32,
    max: u32,
    field_name: &str,
    names: Option<&[&str]>,
) -> Result<BTreeSet<u32>, CronParseError> {
    parse_cron_field(field, min, max, field_name, names).map_err(CronParseError::InvalidField)
}

pub(crate) fn read_days(field: &str) -> Result<BTreeSet<u32>, CronParseError> {
    read(field, 1, 31, "day of month", None)
}

/// The months a field names, by names of `letters` letters at most.
pub(crate) fn read_months(field: &str, letters: usize) -> Result<BTreeSet<u32>, CronParseError> {
    refuse_longer_names(field, letters)?;
    read(field, 1, 12, "month", Some(MONTH_NAMES))
}

/// The weekdays a field names, by names of `letters` letters at most, with Sunday as 0, as 7, or
/// as both.
pub(crate) fn read_weekdays(field: &str, letters: usize) -> Result<BTreeSet<u32>, CronParseError> {
    refuse_longer_names(field, letters)?;
    read(field, 0, 7, "day of week", Some(DAY_NAMES))
}

/// Whether a field names every weekday, with Sunday as 7 or as both 0 and 7. `0-6` is not that:
/// next to a day of the month it has the schedule run every day, as on Node.
fn is_any_weekday(field: &str, named: &BTreeSet<u32>) -> bool {
    named.len() == 8 || (named.len() == 7 && !named.contains(&0) && !field.contains(','))
}

fn refuse_longer_names(field: &str, letters: usize) -> Result<(), CronParseError> {
    let mut words = field.split(|c: char| !c.is_alphabetic());
    match words.find(|word| word.chars().count() > letters) {
        Some(word) => Err(CronParseError::InvalidField(format!(
            "\"{word}\" is not a recognized value."
        ))),
        None => Ok(()),
    }
}

/// The values that the parts of a field name, where `?` is any, and what `special` makes of the
/// parts it knows.
fn read_parts<T: Ord>(
    field: &str,
    special: impl Fn(&str) -> Option<T>,
    read: impl Fn(&str) -> Result<BTreeSet<u32>, CronParseError>,
) -> Result<(BTreeSet<u32>, BTreeSet<T>), CronParseError> {
    let field = if field == "?" { "*" } else { field };
    let (mut values, mut known) = (BTreeSet::new(), BTreeSet::new());
    for part in field.split(',') {
        match special(part) {
            Some(value) => {
                known.insert(value);
            }
            None => values.extend(read(part)?),
        }
    }
    Ok((values, known))
}

/// `L`, the last day of a month, and `L-2`, by how many days come after it.
fn day_from_the_end(part: &str) -> Option<u32> {
    match part.strip_prefix(['L', 'l'])? {
        "" => Some(0),
        before => before
            .strip_prefix('-')?
            .parse::<u32>()
            .ok()
            .filter(|days| *days <= 30),
    }
}

/// `FRIL`, the last Friday of a month, and `FRI#2`, its second: the weekday, and which one it is.
fn weekday_of_the_month(part: &str, letters: usize) -> Option<(u32, Option<u32>)> {
    let (weekday, which) = match part.split_once('#') {
        Some((weekday, which)) => (weekday, Some(which.parse::<u32>().ok()?)),
        None => (part.strip_suffix(['L', 'l'])?, None),
    };
    if which.is_some_and(|which| !(1..=5).contains(&which)) {
        return None;
    }
    refuse_longer_names(weekday, letters).ok()?;
    let weekday = parse_cron_value(weekday, 0, 7, "day of week", Some(DAY_NAMES)).ok()?;
    Some((weekday % 7, which))
}

fn is_digits_only(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn parse_cron_value(
    raw: &str,
    min: u32,
    max: u32,
    field_name: &str,
    names: Option<&[&str]>,
) -> Result<u32, String> {
    let token = js::trim(raw).to_ascii_lowercase();
    let value = if is_digits_only(&token) {
        token.parse::<u32>().map_err(|_| {
            format!("Invalid {field_name} field: \"{raw}\" is out of range ({min}-{max}).")
        })?
    } else if let Some(names) = names {
        // `FRI#9` is no Friday.
        let is_a_word = token.chars().all(char::is_alphabetic);
        let prefix: String = token.chars().take(3).collect();
        let idx = names
            .iter()
            .position(|&name| is_a_word && name == prefix)
            .ok_or_else(|| {
                format!("Invalid {field_name} field: \"{raw}\" is not a recognized value.")
            })?;
        u32::try_from(idx)
            .ok()
            .and_then(|i| i.checked_add(min))
            .ok_or_else(|| {
                format!("Invalid {field_name} field: \"{raw}\" is not a recognized value.")
            })?
    } else {
        return Err(format!(
            "Invalid {field_name} field: \"{raw}\" is not a number."
        ));
    };

    if value < min || value > max {
        return Err(format!(
            "Invalid {field_name} field: \"{value}\" is out of range ({min}-{max})."
        ));
    }

    Ok(value)
}

/// The values between `min` and `max` a cron field names, or why it cannot be read, naming it
/// `field_name` (`CronTab.parseField`). `names` are the words it may use for its values, from
/// `min` up, known by their first three letters.
fn parse_cron_field(
    field: &str,
    min: u32,
    max: u32,
    field_name: &str,
    names: Option<&[&str]>,
) -> Result<BTreeSet<u32>, String> {
    let mut values = BTreeSet::new();

    for raw_term in field.split(',') {
        let term = js::trim(raw_term);
        if term.is_empty() {
            return Err(format!(
                "Invalid {field_name} field: empty value in \"{field}\"."
            ));
        }

        let parts: Vec<&str> = term.split('/').collect();
        if parts.len() > 2 {
            return Err(format!(
                "Invalid {field_name} field: \"{term}\" has too many \"/\" separators."
            ));
        }
        let range_part = parts[0];
        let step_part = parts.get(1).copied();

        let step = match step_part {
            None => 1u32,
            Some(raw_step) => {
                if !is_digits_only(raw_step) {
                    return Err(format!(
                        "Invalid {field_name} field: step \"{raw_step}\" must be a positive number."
                    ));
                }
                // Digits alone, so one that is no `u32` is past every field's end.
                let parsed = raw_step.parse::<u32>().unwrap_or(u32::MAX);
                if parsed == 0 {
                    return Err(format!(
                        "Invalid {field_name} field: step must be greater than 0."
                    ));
                }
                parsed
            }
        };

        let (range_start, range_end) = if range_part == "*" {
            (min, max)
        } else if range_part.contains('-') {
            let bounds: Vec<&str> = range_part.split('-').collect();
            if bounds.len() != 2 {
                return Err(format!(
                    "Invalid {field_name} field: malformed range \"{range_part}\"."
                ));
            }
            let start = parse_cron_value(bounds[0], min, max, field_name, names)?;
            let end = parse_cron_value(bounds[1], min, max, field_name, names)?;
            if start > end {
                return Err(format!(
                    "Invalid {field_name} field: range start ({start}) is greater than range end ({end})."
                ));
            }
            (start, end)
        } else {
            let start = parse_cron_value(range_part, min, max, field_name, names)?;
            let end = if step_part.is_some() { max } else { start };
            (start, end)
        };

        let mut v = range_start;
        while v <= range_end {
            values.insert(v);
            match v.checked_add(step) {
                Some(next) => v = next,
                None => break,
            }
        }
    }

    if values.is_empty() {
        return Err(format!("Invalid {field_name} field: \"{field}\"."));
    }

    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Node's words for the schedules that it did not read, and when its jobs ran the others:
    /// recorded from `CronTab.ts`, and from cron-parser 4.9.0, by which BullMQ ran them.
    #[test]
    fn schedules_are_read_and_run_as_on_node() -> TestResult {
        let recorded = include_str!("../tests/fixtures/cron_readings.json");
        let recorded: Value = serde_json::from_str(recorded)?;
        let time = |time: &Value| time.as_str().unwrap_or_default().parse::<DateTime<Utc>>();
        for case in recorded["schedules"].as_array().ok_or("no schedules")? {
            let schedule = case["schedule"].as_str().ok_or("no schedule")?;
            let shown = CronExpression::parse_as_shown(schedule);
            let words = shown.as_ref().err().map(ToString::to_string);
            assert_eq!(words.as_deref(), case["error"].as_str(), "{schedule}");
            let read = CronExpression::parse(schedule).ok();
            assert_eq!(read, shown.ok(), "{schedule}");
            let mut after = time(&recorded["from"])?;
            for run in case["runs"].as_array().into_iter().flatten() {
                let run = time(run)?;
                let next = read.as_ref().and_then(|cron| cron.next_after(after));
                assert_eq!(next, Some(run), "{schedule} after {after}");
                after = run;
            }
        }
        Ok(())
    }

    /// A longer name is one for the Dashboard, which goes by its first three letters, and none
    /// for cron-parser, which read the interval of a monitor.
    #[test]
    fn longer_names_are_read_where_the_dashboard_reads_them() {
        for (long, short) in [
            ("0 9 * january MONDAY-Friday", "0 9 * JAN MON-FRI"),
            ("0 9 * * FRIDAY#2", "0 9 * * FRI#2"),
        ] {
            let shown = CronExpression::parse_as_shown(long);
            assert_eq!(shown, CronExpression::parse(short), "{long}");
            assert!(shown.is_ok(), "{short}");
        }
        for (schedule, name) in [
            ("0 9 * JANUARY *", "JANUARY"),
            ("0 9 * * MONDAY", "MONDAY"),
            ("0 9 * * MONDAY#2", "MONDAY"),
        ] {
            let why = CronExpression::parse(schedule).map_err(|why| why.to_string());
            let expected = format!("\"{name}\" is not a recognized value.");
            assert_eq!(why, Err(expected), "{schedule}");
        }
    }

    #[test]
    fn a_field_that_names_nothing_is_refused_by_both() {
        for schedule in [
            "0 0 L-31 * *",
            "0 0 LW * *",
            "0 0 15W * *",
            "0 0 ,L * *",
            "0 0 * L *",
            "0 0 * ? *",
            "L * * * *",
            "0 9 * * 8L",
            "0 9 * * FRI#0",
            "0 9 * * FRI#6",
            "0 9 * * FRI#",
            "0 9 * * FRI#2#3",
            "0 9 * * #2",
            "0 9 * * MON-FRI#2",
            "0 9 * * FRI5",
            "@every",
            "@hourly 5",
        ] {
            assert!(CronExpression::parse(schedule).is_err(), "{schedule}");
            let shown = CronExpression::parse_as_shown(schedule);
            assert!(shown.is_err(), "{schedule}");
        }
    }

    #[test]
    fn the_next_time_is_the_first_one_after() -> TestResult {
        for (schedule, after, next) in [
            // Later in the same second is not the next one.
            (
                "* * * * * *",
                "2026-06-15T10:00:00.500Z",
                "2026-06-15T10:00:01Z",
            ),
            (
                "0 * * * * *",
                "2026-06-15T10:59:30Z",
                "2026-06-15T11:00:00Z",
            ),
            (
                "5/20 23 * * *",
                "2026-06-10T23:50:30Z",
                "2026-06-11T23:05:00Z",
            ),
            // A step larger than its field goes no further than its start.
            (
                "*/4294967295 * * * *",
                "2026-06-15T10:00:30Z",
                "2026-06-15T11:00:00Z",
            ),
            // Months without a 31st, and years without a 29 February.
            ("0 0 31 * *", "2026-04-01T00:00:00Z", "2026-05-31T00:00:00Z"),
            ("0 0 29 2 *", "2026-03-01T00:00:00Z", "2028-02-29T00:00:00Z"),
            // What cron-parser does not read.
            ("@annually", "2026-06-15T10:00:00Z", "2027-01-01T00:00:00Z"),
            ("@Midnight", "2026-06-15T10:00:00Z", "2026-06-16T00:00:00Z"),
            (
                "0 0 L-2 2 *",
                "2026-01-01T00:00:00Z",
                "2026-02-26T00:00:00Z",
            ),
            ("0 9 * * L", "2026-06-15T10:00:00Z", "2026-06-20T09:00:00Z"),
            (
                "0 9 1 * FRI#2,MON",
                "2026-06-09T10:00:00Z",
                "2026-06-12T09:00:00Z",
            ),
        ] {
            let cron = CronExpression::parse(schedule)?;
            assert_eq!(
                cron.next_after(after.parse()?),
                Some(next.parse()?),
                "{schedule}"
            );
        }
        for schedule in ["0 0 30 2 *", "0 0 L-30 2 *", "0 0 * 2 MON#5"] {
            let cron = CronExpression::parse(schedule)?;
            assert_eq!(
                cron.next_after("2025-01-01T00:00:00Z".parse()?),
                None,
                "{schedule}"
            );
        }
        let every_minute = CronExpression::parse("* * * * *")?;
        assert_eq!(every_minute.next_after(DateTime::<Utc>::MAX_UTC), None);
        Ok(())
    }
}
