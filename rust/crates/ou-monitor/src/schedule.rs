//! When a monitor is next handed to a probe: its `monitoringInterval` read as
//! Node's `MonitorProbeService.resolveNextPingAt` reads it (a cron expression,
//! else a human cadence `MonitoringIntervalUtil` turns into one, else a minute
//! from now), and the schedules a probe API process has already read
//! (`MonitorProbeSchedules`), so a claim writes each claimed row's next run in
//! its own statement.

use chrono::{DateTime, Datelike, Duration as ChronoDuration, TimeZone, Timelike, Utc};
use ou_workers::cron::CronExpression;
use parking_lot::Mutex;
use std::collections::BTreeSet;

/// At most this many schedules are kept as known, and as unreadable (`MAX_KNOWN_SCHEDULES`).
pub const MAX_KNOWN_SCHEDULES: usize = 1000;

/// The labels the dashboard's schedule picker shows (`CronTab.PRESETS`), with their cron.
const PRESETS: [(&str, &str); 18] = [
    ("Every minute", "* * * * *"),
    ("Every 5 minutes", "*/5 * * * *"),
    ("Every 10 minutes", "*/10 * * * *"),
    ("Every 15 minutes", "*/15 * * * *"),
    ("Every 30 minutes", "*/30 * * * *"),
    ("Every hour", "0 * * * *"),
    ("Every 2 hours", "0 */2 * * *"),
    ("Every 3 hours", "0 */3 * * *"),
    ("Every 6 hours", "0 */6 * * *"),
    ("Every 12 hours", "0 */12 * * *"),
    ("Every day at midnight", "0 0 * * *"),
    ("Every day at 9:00 AM", "0 9 * * *"),
    ("Every Monday at 9:00 AM", "0 9 * * 1"),
    ("Every week (Sunday at midnight)", "0 0 * * 0"),
    ("Every month (1st at midnight)", "0 0 1 * *"),
    ("Every 3 months (1st at midnight)", "0 0 1 */3 *"),
    ("Every 6 months (1st at midnight)", "0 0 1 */6 *"),
    ("Every year (Jan 1st at midnight)", "0 0 1 1 *"),
];

/// The monitor form's interval dropdown (`DASHBOARD_DROPDOWN_LABELS`).
const DASHBOARD_DROPDOWN_LABELS: [(&str, &str); 12] = [
    ("every minute", "* * * * *"),
    ("every 2 minutes", "*/2 * * * *"),
    ("every 5 minutes", "*/5 * * * *"),
    ("every 10 minutes", "*/10 * * * *"),
    ("every 15 minutes", "*/15 * * * *"),
    ("every 30 minutes", "*/30 * * * *"),
    ("every hour", "0 * * * *"),
    ("every 2 hours", "0 */2 * * *"),
    ("every 3 hours", "0 */3 * * *"),
    ("every 6 hours", "0 */6 * * *"),
    ("every 12 hours", "0 */12 * * *"),
    ("every day", "0 0 * * *"),
];

/// One-word cadences (`ADVERB_LABELS`).
const ADVERB_LABELS: [(&str, &str); 8] = [
    ("minutely", "* * * * *"),
    ("hourly", "0 * * * *"),
    ("daily", "0 0 * * *"),
    ("nightly", "0 0 * * *"),
    ("weekly", "0 0 * * 0"),
    ("monthly", "0 0 1 * *"),
    ("yearly", "0 0 1 1 *"),
    ("annually", "0 0 1 1 *"),
];

/// Counts written as words (`SPELLED_NUMBERS`).
const SPELLED_NUMBERS: [(&str, u32); 18] = [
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

const MINUTE_UNITS: [&str; 5] = ["m", "min", "mins", "minute", "minutes"];
const HOUR_UNITS: [&str; 5] = ["h", "hr", "hrs", "hour", "hours"];
const DAY_UNITS: [&str; 3] = ["d", "day", "days"];
const WEEK_UNITS: [&str; 3] = ["w", "week", "weeks"];

/// `crontab`'s next run strictly after `now`, or `None` when it is not a cron
/// expression that ever runs (`CronTab.getNextExecutionTime`, in UTC as the
/// app's containers run).
///
/// Supports standard 5-field (and 6-field with seconds) cron expressions PLUS
/// Node `cron-parser` extensions: month names (`JAN`–`DEC`), weekday names
/// (`SUN`–`SAT`), `?` wildcard in day-of-month/day-of-week, and `L` (last day
/// of month in DOM, or `<dow>L` last occurrence of a weekday in a month in DOW).
pub fn next_execution(crontab: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let trimmed = crontab.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = CronExpression::parse(trimmed) {
        return parsed.next_after(now);
    }
    parse_extended_cron_next_after(trimmed, now)
}

/// Evaluates extended cron expressions containing month names (`JAN`–`DEC`),
/// weekday names (`SUN`–`SAT`), `?` wildcards, or `L` (last day of month /
/// last weekday of month, e.g. `0 0 L * *` or `0 9 * * FRIL` / `0 9 * * 5L`).
fn parse_extended_cron_next_after(expr: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let parts: Vec<&str> = expr.split_whitespace().collect();
    if parts.len() != 5 {
        return None;
    }
    let min_field = parse_num_field(parts[0], 0, 59)?;
    let hour_field = parse_num_field(parts[1], 0, 23)?;
    let dom_field = parse_dom_field(parts[2])?;
    let month_field = parse_month_field(parts[3])?;
    let dow_field = parse_dow_field(parts[4])?;

    // Fast path: if no `L` is used, translate normalized fields directly into CronExpression.
    if !dom_field.has_last && !dow_field.has_last {
        let normalized = format!(
            "{} {} {} {} {}",
            parts[0],
            parts[1],
            normalize_question_mark(parts[2]),
            replace_month_names(parts[3]),
            replace_dow_names(&normalize_question_mark(parts[4])),
        );
        if let Ok(parsed) = CronExpression::parse(&normalized) {
            return parsed.next_after(now);
        }
    }

    // Step forward minute-by-minute (skipping unmatched months/days/hours directly)
    // up to 4 years ahead (covers leap years).
    let start = Utc
        .with_ymd_and_hms(
            now.year(),
            now.month(),
            now.day(),
            now.hour(),
            now.minute(),
            0,
        )
        .single()?
        + ChronoDuration::minutes(1);
    let end = start + ChronoDuration::days(366 * 4);
    let mut cur = start;

    while cur <= end {
        let month = cur.month();
        if !month_field.contains(&month) {
            cur = next_month_start(cur)?;
            continue;
        }
        let dim = days_in_month(cur.year(), month);
        let day = cur.day();
        let dow = cur.weekday().num_days_from_sunday(); // 0=Sun..6=Sat
        let dom_matches = dom_field.matches(day, dim);
        let dow_matches = dow_field.matches(day, dim, dow);
        let day_ok = match (dom_field.is_wildcard, dow_field.is_wildcard) {
            (true, true) => true,
            (true, false) => dow_matches,
            (false, true) => dom_matches,
            (false, false) => dom_matches || dow_matches,
        };
        if !day_ok {
            cur = next_day_start(cur)?;
            continue;
        }
        let hour = cur.hour();
        if !hour_field.contains(&hour) {
            cur = next_hour_start(cur)?;
            continue;
        }
        let minute = cur.minute();
        if min_field.contains(&minute) {
            return Some(cur);
        }
        cur += ChronoDuration::minutes(1);
    }
    None
}

fn next_month_start(dt: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let (y, m) = if dt.month() == 12 {
        (dt.year() + 1, 1)
    } else {
        (dt.year(), dt.month() + 1)
    };
    Utc.with_ymd_and_hms(y, m, 1, 0, 0, 0).single()
}

fn next_day_start(dt: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let start = Utc
        .with_ymd_and_hms(dt.year(), dt.month(), dt.day(), 0, 0, 0)
        .single()?;
    Some(start + ChronoDuration::days(1))
}

fn next_hour_start(dt: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let start = Utc
        .with_ymd_and_hms(dt.year(), dt.month(), dt.day(), dt.hour(), 0, 0)
        .single()?;
    Some(start + ChronoDuration::hours(1))
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let Some(first_next) = chrono::NaiveDate::from_ymd_opt(ny, nm, 1) else {
        return 31;
    };
    first_next.pred_opt().map_or(31, |last_day| last_day.day())
}

fn normalize_question_mark(field: &str) -> String {
    if field == "?" {
        "*".to_string()
    } else {
        field.to_string()
    }
}

fn replace_month_names(field: &str) -> String {
    let mut s = field.to_ascii_uppercase();
    for (name, num) in [
        ("JAN", "1"),
        ("FEB", "2"),
        ("MAR", "3"),
        ("APR", "4"),
        ("MAY", "5"),
        ("JUN", "6"),
        ("JUL", "7"),
        ("AUG", "8"),
        ("SEP", "9"),
        ("OCT", "10"),
        ("NOV", "11"),
        ("DEC", "12"),
    ] {
        s = s.replace(name, num);
    }
    s
}

fn replace_dow_names(field: &str) -> String {
    let mut s = field.to_ascii_uppercase();
    for (name, num) in [
        ("SUN", "0"),
        ("MON", "1"),
        ("TUE", "2"),
        ("WED", "3"),
        ("THU", "4"),
        ("FRI", "5"),
        ("SAT", "6"),
    ] {
        s = s.replace(name, num);
    }
    s
}

struct DomField {
    values: BTreeSet<u32>,
    is_wildcard: bool,
    has_last: bool,
    last_offset: Option<u32>, // L -> Some(0), L-3 -> Some(3)
}

impl DomField {
    fn matches(&self, day: u32, dim: u32) -> bool {
        if self.values.contains(&day) {
            return true;
        }
        if let Some(off) = self.last_offset {
            if day == dim.saturating_sub(off).max(1) {
                return true;
            }
        }
        false
    }
}

struct DowField {
    values: BTreeSet<u32>,
    is_wildcard: bool,
    has_last: bool,
    last_weekdays: BTreeSet<u32>, // e.g. 5L -> last Friday (5) of month
}

impl DowField {
    fn matches(&self, day: u32, dim: u32, dow: u32) -> bool {
        if self.values.contains(&dow) {
            return true;
        }
        if self.last_weekdays.contains(&dow) && day + 7 > dim {
            return true;
        }
        false
    }
}

fn parse_dom_field(field: &str) -> Option<DomField> {
    if field == "*" || field == "?" {
        return Some(DomField {
            values: (1..=31).collect(),
            is_wildcard: true,
            has_last: false,
            last_offset: None,
        });
    }
    let upper = field.to_ascii_uppercase();
    let mut values = BTreeSet::new();
    let mut has_last = false;
    let mut last_offset = None;
    for part in upper.split(',') {
        if part == "L" {
            has_last = true;
            last_offset = Some(0);
        } else if let Some(rest) = part.strip_prefix("L-") {
            let off: u32 = rest.parse().ok()?;
            if off > 30 {
                return None;
            }
            has_last = true;
            last_offset = Some(off);
        } else {
            let nums = parse_num_part(part, 1, 31)?;
            values.extend(nums);
        }
    }
    Some(DomField {
        values,
        is_wildcard: false,
        has_last,
        last_offset,
    })
}

fn parse_month_field(field: &str) -> Option<BTreeSet<u32>> {
    let replaced = replace_month_names(field);
    parse_num_field(&replaced, 1, 12)
}

fn parse_dow_field(field: &str) -> Option<DowField> {
    if field == "*" || field == "?" {
        return Some(DowField {
            values: (0..=6).collect(),
            is_wildcard: true,
            has_last: false,
            last_weekdays: BTreeSet::new(),
        });
    }
    let replaced = replace_dow_names(field);
    let mut values = BTreeSet::new();
    let mut has_last = false;
    let mut last_weekdays = BTreeSet::new();
    for part in replaced.split(',') {
        if part == "L" {
            // Bare "L" in DOW means Saturday (6), per cron-parser / Quartz.
            has_last = true;
            values.insert(6);
        } else if let Some(day_str) = part.strip_suffix('L') {
            let d: u32 = day_str.parse().ok()?;
            if d > 7 {
                return None;
            }
            has_last = true;
            last_weekdays.insert(if d == 7 { 0 } else { d });
        } else {
            let nums = parse_num_part(part, 0, 7)?;
            for n in nums {
                values.insert(if n == 7 { 0 } else { n });
            }
        }
    }
    Some(DowField {
        values,
        is_wildcard: false,
        has_last,
        last_weekdays,
    })
}

fn parse_num_field(field: &str, min: u32, max: u32) -> Option<BTreeSet<u32>> {
    let mut set = BTreeSet::new();
    for part in field.split(',') {
        set.extend(parse_num_part(part, min, max)?);
    }
    (!set.is_empty()).then_some(set)
}

fn parse_num_part(part: &str, min: u32, max: u32) -> Option<BTreeSet<u32>> {
    let (range_str, step) = match part.split_once('/') {
        Some((r, s)) => {
            let step: u32 = s.parse().ok()?;
            if step == 0 {
                return None;
            }
            (r, step)
        }
        None => (part, 1),
    };
    let (start, end) = if range_str == "*" {
        (min, max)
    } else if let Some((a, b)) = range_str.split_once('-') {
        let a: u32 = a.parse().ok()?;
        let b: u32 = b.parse().ok()?;
        if a < min || b > max || a > b {
            return None;
        }
        (a, b)
    } else {
        let v: u32 = range_str.parse().ok()?;
        if v < min || v > max {
            return None;
        }
        if part.contains('/') {
            (v, max)
        } else {
            (v, v)
        }
    };
    let mut out = BTreeSet::new();
    let mut cur = start;
    while cur <= end {
        out.insert(cur);
        cur = cur.saturating_add(step);
        if step == 0 || cur > end {
            break;
        }
    }
    Some(out)
}

/// How long a monitor with this interval goes between checks, at most, in ms: the longest
/// gap between its next six runs from `now` (`CronTab.getIntervalInSeconds`, as
/// `MonitorProbeSchedules.getIntervalInMs` reads an interval). `None` for an interval no
/// run can be read from.
pub fn interval_in_ms(monitoring_interval: &str, now: DateTime<Utc>) -> Option<i64> {
    let cron = normalize_interval(monitoring_interval)
        .unwrap_or_else(|| monitoring_interval.trim().to_string());
    let mut runs = Vec::with_capacity(6);
    let mut at = now;
    for _ in 0..6 {
        at = next_execution(&cron, at)?;
        runs.push(at);
    }
    let longest = runs
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).num_milliseconds())
        .max()?;
    (longest > 0).then_some(longest)
}

/// `value` as the cron expression it stands for, or `None` when it is empty or
/// no cadence OneUptime reads (`MonitoringIntervalUtil.toCronOrNull`).
pub fn normalize_interval(value: &str) -> Option<String> {
    let collapsed = collapse_whitespace(value);
    if collapsed.is_empty() {
        return None;
    }
    if next_execution(&collapsed, Utc::now()).is_some() {
        return Some(collapsed);
    }

    let key = to_lookup_key(&collapsed);
    if let Some(cron) = label_cron(&key) {
        return Some(cron.to_string());
    }

    let loose_key = collapse_whitespace(&key.replace(['-', '_'], " "));
    if let Some(cron) = label_cron(&loose_key) {
        return Some(cron.to_string());
    }

    from_duration_grammar(&key).or_else(|| from_duration_grammar(&loose_key))
}

/// Runs of whitespace (and no-break spaces) as one space, trimmed.
fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How a cadence is looked up: one space between words, no wrapping quotes or
/// trailing full stops, lower case (`MonitoringIntervalUtil.toLookupKey`).
fn to_lookup_key(value: &str) -> String {
    let collapsed = collapse_whitespace(value);
    let unquoted = collapsed
        .trim_start_matches(['"', '\''])
        .trim_end_matches(['"', '\'']);
    unquoted.trim_end_matches('.').trim().to_lowercase()
}

fn label_cron(key: &str) -> Option<&'static str> {
    PRESETS
        .iter()
        .find(|(label, _)| to_lookup_key(label) == key)
        .map(|(_, cron)| *cron)
        .or_else(|| {
            DASHBOARD_DROPDOWN_LABELS
                .iter()
                .chain(ADVERB_LABELS.iter())
                .find(|(label, _)| *label == key)
                .map(|(_, cron)| *cron)
        })
}

fn is_lower_word(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_lowercase())
}

/// `every 5 minutes`, `2h`, `every hour`, `ten minutes` (`fromDurationGrammar`):
/// `^(every\s+)?(?:(\d+)\s*|([a-z]+)\s+)?([a-z]+)$`.
fn from_duration_grammar(key: &str) -> Option<String> {
    let (has_every_prefix, rest) = match key.strip_prefix("every") {
        Some(after) if after.starts_with(char::is_whitespace) => (true, after.trim_start()),
        _ => (false, key),
    };

    let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    let (count, unit) = if digits_len > 0 {
        let unit = rest[digits_len..].trim_start();
        let digits = &rest[..digits_len];
        // A count too long for a number is no count a cadence has.
        (Some(digits.parse::<u32>().unwrap_or(0)), unit)
    } else if let Some((word, unit)) = rest.split_once(char::is_whitespace) {
        if !is_lower_word(word) {
            return None;
        }
        let count = SPELLED_NUMBERS
            .iter()
            .find(|(spelled, _)| *spelled == word)
            .map(|(_, count)| *count)?;
        (Some(count), unit.trim_start())
    } else {
        (None, rest)
    };

    if !is_lower_word(unit) {
        return None;
    }

    let count = match count {
        Some(count) => count,
        None if has_every_prefix => 1,
        None => return None,
    };
    if count < 1 {
        return None;
    }

    if MINUTE_UNITS.contains(&unit) {
        return match count {
            1 => Some("* * * * *".to_string()),
            60 => Some("0 * * * *".to_string()),
            n if (2..=59).contains(&n) && 60 % n == 0 => Some(format!("*/{n} * * * *")),
            _ => None,
        };
    }
    if HOUR_UNITS.contains(&unit) {
        return match count {
            1 => Some("0 * * * *".to_string()),
            24 => Some("0 0 * * *".to_string()),
            n if (2..=23).contains(&n) && 24 % n == 0 => Some(format!("0 */{n} * * *")),
            _ => None,
        };
    }
    if DAY_UNITS.contains(&unit) {
        return (count == 1).then(|| "0 0 * * *".to_string());
    }
    if WEEK_UNITS.contains(&unit) {
        return (count == 1).then(|| "0 0 * * 0".to_string());
    }
    None
}

/// When a claimed monitor is next due, and whether its schedule could be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduledRun {
    /// The next time it is handed out.
    pub next_ping_at: DateTime<Utc>,
    /// `false` when its schedule could not be read and the fallback was used.
    pub readable: bool,
}

/// The next run of a monitor with this `monitoringInterval`: the interval as a
/// cron expression, else as the cadence it names, else `fallback` (a minute
/// from the claim), unreadable (`MonitorProbeService.resolveNextPingAt`).
pub fn resolve_next_ping_at(
    monitoring_interval: Option<&str>,
    now: DateTime<Utc>,
    fallback: DateTime<Utc>,
) -> ScheduledRun {
    let Some(interval) = monitoring_interval.filter(|interval| !interval.is_empty()) else {
        return ScheduledRun {
            next_ping_at: fallback,
            readable: true,
        };
    };

    if let Some(next) = next_execution(interval, now) {
        return ScheduledRun {
            next_ping_at: next,
            readable: true,
        };
    }

    if let Some(next) = normalize_interval(interval).and_then(|cron| next_execution(&cron, now)) {
        return ScheduledRun {
            next_ping_at: next,
            readable: true,
        };
    }

    ScheduledRun {
        next_ping_at: fallback,
        readable: false,
    }
}

/// The schedules this process has read (`MonitorProbeSchedules`): the readable
/// ones go into the claim's statement, so a monitor on one of them has its next
/// run written as it is claimed; the unreadable ones are not read again.
#[derive(Debug, Default)]
pub struct MonitorProbeSchedules {
    known: Mutex<BTreeSet<String>>,
    unreadable: Mutex<BTreeSet<String>>,
}

impl MonitorProbeSchedules {
    /// No schedules read yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Each known schedule with its next run (`knownSchedules`).
    pub fn known_schedules(
        &self,
        now: DateTime<Utc>,
        fallback: DateTime<Utc>,
    ) -> Vec<(String, DateTime<Utc>)> {
        let known: Vec<String> = self.known.lock().iter().cloned().collect();
        known
            .into_iter()
            .filter_map(|interval| {
                let run = self.next_run(&interval, now, fallback);
                run.readable.then_some((interval, run.next_ping_at))
            })
            .collect()
    }

    /// The next run of `monitoring_interval`, remembering whether it could be read (`nextRun`).
    pub fn next_run(
        &self,
        monitoring_interval: &str,
        now: DateTime<Utc>,
        fallback: DateTime<Utc>,
    ) -> ScheduledRun {
        let run = if self.unreadable.lock().contains(monitoring_interval) {
            ScheduledRun {
                next_ping_at: fallback,
                readable: false,
            }
        } else {
            resolve_next_ping_at(Some(monitoring_interval), now, fallback)
        };
        self.remember(monitoring_interval, run.readable);
        run
    }

    /// Whether `monitoring_interval` is one this process has read.
    pub fn is_known(&self, monitoring_interval: &str) -> bool {
        self.known.lock().contains(monitoring_interval)
    }

    fn remember(&self, monitoring_interval: &str, readable: bool) {
        if !readable {
            let mut unreadable = self.unreadable.lock();
            if unreadable.len() < MAX_KNOWN_SCHEDULES {
                unreadable.insert(monitoring_interval.to_string());
            }
            self.known.lock().remove(monitoring_interval);
            return;
        }
        let mut known = self.known.lock();
        if known.len() < MAX_KNOWN_SCHEDULES {
            known.insert(monitoring_interval.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interval_is_the_longest_gap_between_its_next_runs() {
        let now = Utc::now();
        assert_eq!(interval_in_ms("* * * * *", now), Some(60_000));
        assert_eq!(interval_in_ms("*/5 * * * *", now), Some(300_000));
        // Twice an hour, unevenly: the longer gap.
        assert_eq!(interval_in_ms("0,10 * * * *", now), Some(50 * 60_000));
        assert_eq!(interval_in_ms("not a cadence", now), None);
    }
    use chrono::TimeZone;

    fn at(h: u32, m: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, 4, h, m, s)
            .single()
            .unwrap_or_default()
    }

    #[test]
    fn reads_cadences_as_node_does() {
        let cases: [(&str, Option<&str>); 26] = [
            ("*/5 * * * *", Some("*/5 * * * *")),
            ("  */5   * * * * ", Some("*/5 * * * *")),
            ("Every 5 minutes", Some("*/5 * * * *")),
            ("\"Every day at 9:00 AM.\"", Some("0 9 * * *")),
            ("every-2-hours", Some("0 */2 * * *")),
            ("hourly", Some("0 * * * *")),
            ("every minute", Some("* * * * *")),
            ("every 1 minute", Some("* * * * *")),
            ("1 hour", Some("0 * * * *")),
            ("5m", Some("*/5 * * * *")),
            ("every 60 minutes", Some("0 * * * *")),
            ("24 hours", Some("0 0 * * *")),
            ("every ten minutes", Some("*/10 * * * *")),
            ("a day", Some("0 0 * * *")),
            ("1 week", Some("0 0 * * 0")),
            ("every 7 minutes", None),
            ("every 5 hours", None),
            ("2 days", None),
            ("2 weeks", None),
            ("minute", None),
            ("every zero minutes", None),
            ("0 minutes", None),
            ("Five Minutes Please", None),
            ("every 5 fortnights", None),
            ("   ", None),
            ("every 99999999999 minutes", None),
        ];
        for (input, expected) in cases {
            assert_eq!(normalize_interval(input).as_deref(), expected, "{input}");
        }
    }

    #[test]
    fn duration_grammar_refuses_what_its_pattern_refuses() {
        assert_eq!(from_duration_grammar("5"), None);
        assert_eq!(from_duration_grammar("5 5 minutes"), None);
        assert_eq!(from_duration_grammar("fïve minutes"), None);
        assert_eq!(from_duration_grammar("five 5"), None);
        assert_eq!(from_duration_grammar("every five"), None);
    }

    #[test]
    fn resolves_the_next_ping_as_node_does() {
        let now = at(10, 2, 30);
        let fallback = at(10, 3, 30);
        assert_eq!(
            resolve_next_ping_at(Some("*/5 * * * *"), now, fallback),
            ScheduledRun {
                next_ping_at: at(10, 5, 0),
                readable: true
            }
        );
        assert_eq!(
            resolve_next_ping_at(Some("Every hour"), now, fallback),
            ScheduledRun {
                next_ping_at: at(11, 0, 0),
                readable: true
            }
        );
        assert_eq!(
            resolve_next_ping_at(Some("whenever"), now, fallback),
            ScheduledRun {
                next_ping_at: fallback,
                readable: false
            }
        );
        assert_eq!(
            resolve_next_ping_at(None, now, fallback),
            ScheduledRun {
                next_ping_at: fallback,
                readable: true
            }
        );
        assert_eq!(
            resolve_next_ping_at(Some(""), now, fallback).next_ping_at,
            fallback
        );
    }

    #[test]
    fn remembers_the_schedules_it_read() {
        let schedules = MonitorProbeSchedules::new();
        let now = at(10, 2, 30);
        let fallback = at(10, 3, 30);
        assert!(schedules.known_schedules(now, fallback).is_empty());

        let run = schedules.next_run("*/10 * * * *", now, fallback);
        assert!(run.readable);
        assert!(schedules.is_known("*/10 * * * *"));

        let unreadable = schedules.next_run("sometimes", now, fallback);
        assert!(!unreadable.readable);
        // Read once, never again: the second answer is the fallback.
        assert_eq!(schedules.next_run("sometimes", now, fallback), unreadable);
        assert!(!schedules.is_known("sometimes"));

        assert_eq!(
            schedules.known_schedules(now, fallback),
            vec![("*/10 * * * *".to_string(), at(10, 10, 0))]
        );
    }

    #[test]
    fn keeps_at_most_the_cap() {
        let schedules = MonitorProbeSchedules::new();
        let now = at(10, 2, 30);
        let fallback = at(10, 3, 30);
        for minute in 0..60 {
            for hour in 0..17 {
                schedules.next_run(&format!("{minute} {hour} * * *"), now, fallback);
                schedules.next_run(&format!("never {minute} {hour}"), now, fallback);
            }
        }
        assert_eq!(schedules.known.lock().len(), MAX_KNOWN_SCHEDULES);
        assert_eq!(schedules.unreadable.lock().len(), MAX_KNOWN_SCHEDULES);
    }

    #[test]
    fn next_cron_fire_after_advances_across_months_and_december_year_rollover() {
        let dec = Utc
            .with_ymd_and_hms(2026, 12, 15, 10, 0, 0)
            .single()
            .unwrap_or_else(Utc::now);
        let next_jan = next_execution("0 0 L 1 *", dec);
        assert_eq!(
            next_jan,
            Utc.with_ymd_and_hms(2027, 1, 31, 0, 0, 0).single()
        );

        let feb = Utc
            .with_ymd_and_hms(2026, 2, 15, 10, 0, 0)
            .single()
            .unwrap_or_else(Utc::now);
        let next_apr = next_execution("0 0 L 4 *", feb);
        assert_eq!(
            next_apr,
            Utc.with_ymd_and_hms(2026, 4, 30, 0, 0, 0).single()
        );
    }
}
