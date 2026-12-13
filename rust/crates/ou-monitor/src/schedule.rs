//! When a monitor is next handed to a probe: its `monitoringInterval` read as
//! Node's `MonitorProbeService.resolveNextPingAt` reads it (a cron expression,
//! else a human cadence `MonitoringIntervalUtil` turns into one, else a minute
//! from now), and the schedules a probe API process has already read
//! (`MonitorProbeSchedules`), so a claim writes each claimed row's next run in
//! its own statement.

use chrono::{DateTime, Utc};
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
pub fn next_execution(crontab: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    CronExpression::parse(crontab).ok()?.next_after(now)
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
}
