//! The rolling time of a step: how far back each check of a metric monitor looks
//! (`MonitorStepRollingTime`, `RollingTimeUtil`).
//!
//! A rolling time no reader knows judges a window of the default's length, whatever its writer
//! meant. So a length written another way ("15 minutes", "PT15M") is read as the rolling time
//! exactly as long, and one no rolling time is as long as is refused.

use super::values::{describe_written, is_absent, listed};
use crate::js;
use serde_json::{Map, Value};

/// Every rolling time, with how many minutes long it is. A day is 24 hours.
const ROLLING_TIMES: [(&str, f64); 20] = [
    ("Past 1 Minute", 1.0),
    ("Past 5 Minutes", 5.0),
    ("Past 10 Minutes", 10.0),
    ("Past 15 Minutes", 15.0),
    ("Past 30 Minutes", 30.0),
    ("Past 1 Hour", 60.0),
    ("Past 2 Hours", 120.0),
    ("Past 3 Hours", 180.0),
    ("Past 6 Hours", 360.0),
    ("Past 12 Hours", 720.0),
    ("Past 1 Day", 1440.0),
    ("Past 2 Days", 2880.0),
    ("Past 3 Days", 4320.0),
    ("Past 7 Days", 10080.0),
    ("Past 14 Days", 20160.0),
    ("Past 30 Days", 43200.0),
    ("Past 60 Days", 86400.0),
    ("Past 90 Days", 129_600.0),
    ("Past 180 Days", 259_200.0),
    ("Past 365 Days", 525_600.0),
];

/// Where each monitor type that has a rolling time keeps its step's settings.
pub(super) const SETTINGS_BY_TYPE: [(&str, &str); 13] = [
    ("Metrics", "metricMonitor"),
    ("Kubernetes", "kubernetesMonitor"),
    ("Docker", "dockerMonitor"),
    ("Host", "hostMonitor"),
    ("Podman", "podmanMonitor"),
    ("Docker Swarm", "dockerSwarmMonitor"),
    ("Proxmox", "proxmoxMonitor"),
    ("OpenStack", "openstackMonitor"),
    ("VMware", "vmwareMonitor"),
    ("XCP-ng", "xcpNgMonitor"),
    ("Ceph", "cephMonitor"),
    ("Storage Array", "storageArrayMonitor"),
    ("IoT Device", "iotMonitor"),
];

const ROLLING_TIME: &str = "rollingTime";
/// The longest text read as a length of time, in UTF-16 units.
const MAX_LENGTH_TEXT_LENGTH: usize = 64;
/// The code's own name for "Past 1 Day", which says an hour: which of the two its writer meant
/// is not for OneUptime to guess.
const NAME_THAT_SAYS_ANOTHER_LENGTH: &str = "past1hours";
/// The longest a number is written, before and after its point.
const MAX_DIGITS: usize = 9;

const SECOND: f64 = 1.0;
const MINUTE: f64 = 60.0;
const HOUR: f64 = 60.0 * MINUTE;
const DAY: f64 = 24.0 * HOUR;
const WEEK: f64 = 7.0 * DAY;

/// How many seconds a unit is, by each name it is written by.
fn seconds_in(unit: &str) -> Option<f64> {
    match unit {
        "s" | "sec" | "secs" | "second" | "seconds" => Some(SECOND),
        "m" | "min" | "mins" | "minute" | "minutes" => Some(MINUTE),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some(HOUR),
        "d" | "day" | "days" => Some(DAY),
        "w" | "wk" | "wks" | "week" | "weeks" => Some(WEEK),
        _ => None,
    }
}

/// How many bytes of digits a text starts with.
fn leading_digits(text: &str) -> usize {
    text.bytes().take_while(u8::is_ascii_digit).count()
}

/// The seconds of the parts of an ISO 8601 duration, each a number and its unit's letter, in
/// the units' order; nothing when the text holds anything else.
fn seconds_in_parts(text: &str, units: &[(char, f64)]) -> Option<f64> {
    let mut rest = text;
    let mut seconds = 0.0;
    for (letter, unit) in units {
        let (digits, after) = rest.split_at(leading_digits(rest));
        if !(1..=MAX_DIGITS).contains(&digits.len()) {
            continue;
        }
        if let Some(after) = after.strip_prefix(*letter) {
            seconds += digits.parse::<f64>().ok()? * unit;
            rest = after;
        }
    }
    rest.is_empty().then_some(seconds)
}

/// An ISO 8601 duration in seconds: "pt15m", "p1d". Years and months have no fixed length, and
/// are none.
fn iso_8601_duration(text: &str) -> Option<f64> {
    let rest = text.strip_prefix('p')?;
    let (date, time) = match rest.split_once('t') {
        // A "T" says a time follows.
        Some((_, "")) => return None,
        Some((date, time)) => (date, time),
        None if rest.is_empty() => return None,
        None => (rest, ""),
    };
    let days = seconds_in_parts(date, &[('w', WEEK), ('d', DAY)])?;
    let hours = seconds_in_parts(time, &[('h', HOUR), ('m', MINUTE), ('s', SECOND)])?;
    Some(days + hours)
}

/// A text without the space it may start with.
fn after_space(text: &str) -> &str {
    text.strip_prefix(' ').unwrap_or(text)
}

/// A length written in words or short units, in seconds: "15 minutes", "past 15 minutes",
/// "last 15m", "past hour".
fn length_in_words(text: &str) -> Option<f64> {
    let after_look_back = ["past", "last", "previous"]
        .iter()
        .find_map(|word| text.strip_prefix(word));
    let rest = after_space(after_look_back.unwrap_or(text));
    let count_end = rest
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(rest.len());
    let (count, unit) = rest.split_at(count_end);
    let unit = after_space(unit);
    let seconds = seconds_in(unit)?;
    if count.is_empty() {
        // "past hour" is an hour; "hour" alone, or "past h", is not written as a length.
        let is_one = matches!(unit, "minute" | "hour" | "day" | "week");
        return (after_look_back.is_some() && is_one).then_some(seconds);
    }
    let is_number =
        |part: &str| (1..=MAX_DIGITS).contains(&part.len()) && leading_digits(part) == part.len();
    let (whole, fraction) = count
        .split_once('.')
        .map_or((count, None), |(whole, fraction)| (whole, Some(fraction)));
    (is_number(whole) && fraction.is_none_or(is_number))
        .then(|| js::string_to_number(count) * seconds)
}

/// The rolling time a text means, or none (`RollingTimeUtil.fromValue`): one of them in any
/// case and spacing, or a length exactly as long as one.
fn rolling_time_of(written: &str) -> Option<&'static str> {
    let named = ROLLING_TIMES.iter().find(|(name, _)| *name == written);
    if let Some((name, _)) = named {
        return Some(name);
    }
    let trimmed = js::trim(written);
    if trimmed.is_empty() || js::length(trimmed) > MAX_LENGTH_TEXT_LENGTH {
        return None;
    }
    let lower = trimmed.to_lowercase();
    let text = lower
        .split(|c: char| js::is_space(c) || matches!(c, '_' | '-'))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if text == NAME_THAT_SAYS_ANOTHER_LENGTH {
        return None;
    }
    let seconds = iso_8601_duration(&text).or_else(|| length_in_words(&text))?;
    let milliseconds = js::round(seconds * 1000.0);
    ROLLING_TIMES
        .iter()
        .find(|(_, minutes)| *minutes * 60_000.0 == milliseconds)
        .map(|(name, _)| *name)
}

/// The rolling times of a step's settings, each written another way read as the one it means
/// (`readSettings`).
pub(super) fn read_step(step: &mut Map<String, Value>) {
    for (_, settings) in SETTINGS_BY_TYPE {
        let Some(Value::Object(settings)) = step.get_mut(settings) else {
            continue;
        };
        let meant = settings
            .get(ROLLING_TIME)
            .and_then(Value::as_str)
            .and_then(rolling_time_of);
        if let Some(name) = meant {
            settings.insert(ROLLING_TIME.to_string(), Value::String(name.to_string()));
        }
    }
}

/// Why the rolling time of a step of this monitor type means none, or nothing when it means
/// one or is not written (`getUnreadableError`). Only the type's own settings are read: they
/// are the ones its checks use.
pub(super) fn step_problem(
    monitor_type: Option<&str>,
    step: &Map<String, Value>,
) -> Option<String> {
    let (_, settings) = SETTINGS_BY_TYPE
        .iter()
        .find(|(name, _)| Some(*name) == monitor_type)?;
    let written = step
        .get(*settings)?
        .get(ROLLING_TIME)
        .filter(|written| !is_absent(written))?;
    if written.as_str().and_then(rolling_time_of).is_some() {
        return None;
    }
    let names = ROLLING_TIMES.map(|(name, _)| name);
    Some(format!(
        "{settings}.{ROLLING_TIME} {} is not a rolling time. Use one of {} - or a length exactly as long as one of them, such as \"15 minutes\", \"1h\" or \"PT15M\".",
        describe_written(written),
        listed(&names)
    ))
}
