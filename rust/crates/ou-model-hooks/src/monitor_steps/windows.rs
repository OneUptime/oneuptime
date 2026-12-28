//! The windows a criteria's filters look back over, and the hours it is judged in: which of
//! them no check could read (`MonitorCriteriaInstance.getWindowValidationError`,
//! `getActiveHoursError`).

use super::values::{
    COUNT, EQUAL_TO, NOT_EQUAL_TO, PERCENTAGE, PERCENTILE, PREVIOUS_CHECK, STATUS_CHANGES,
};
use crate::js;
use crate::weekly_windows::{hours_problem, HoursProblem};
use serde_json::{Map, Value};

/// The longest window checks are counted over, in minutes: a week.
const MAX_COUNTED_WINDOW_IN_MINUTES: f64 = 10080.0;

/// The comparisons a count of checks, or a change from one check to the next, can be held to.
const NUMBER_COMPARISONS: [&str; 6] = [
    "Greater Than",
    "Greater Than Or Equal To",
    "Less Than",
    "Less Than Or Equal To",
    EQUAL_TO,
    NOT_EQUAL_TO,
];
/// The same, as a refusal lists them.
const NUMBER_COMPARISONS_LISTED: &str =
    "Greater Than, Greater Than Or Equal To, Less Than, Less Than Or Equal To, Equal To or Not Equal To";

/// A DNS answer is the same as the one before it or not: it is compared with no number.
const DNS_ANSWER: &str = "DNS Record Value";

/// The checks each monitor keeps a number of, which the next check's is compared with. The
/// others are yes or no, or keep nothing to compare with (`comparesValueWithPreviousCheck`).
const CHECKS_THAT_KEEP_A_NUMBER: [&str; 28] = [
    "Response Status Code",
    "Response Time (in ms)",
    "Packet Loss (in %)",
    "Jitter (in ms)",
    "Port DNS Lookup Time (in ms)",
    "Port TCP Connect Time (in ms)",
    "Disk Usage (in %)",
    "CPU Usage (in %)",
    "Memory Usage (in %)",
    "Load Average (1 minute)",
    "Load Average (5 minute)",
    "Load Average (15 minute)",
    "Swap Usage (in %)",
    "CPU IO Wait (in %)",
    "SNMP Response Time (in ms)",
    "ICMP Response Time (in ms)",
    "ICMP Packet Loss (in %)",
    "DNS Response Time (in ms)",
    "External Status Page Response Time (in ms)",
    "NTP Stratum",
    "NTP Clock Offset (in ms)",
    "NTP Response Time (in ms)",
    "NTP Root Dispersion (in ms)",
    "Database Metric",
    "Connected Probes",
    "Disconnected Probes",
    "Probes Behind",
    "Expires In Days",
];

/// The checks of these are pushed to OneUptime, and none is compared with the one before it.
const PUSHED_MONITOR_TYPES: [&str; 2] = ["Incoming Request", "Incoming Email"];

/// A value as JavaScript writes it into a sentence.
fn written(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".to_string(), js::to_string)
}

/// The minutes of a filter's window, or 0 when it has none (`getEvaluateOverTimeMinutes`).
fn window_minutes(window: &Map<String, Value>) -> f64 {
    window
        .get("timeValueInMinutes")
        .map(js::to_number)
        .filter(|minutes| minutes.is_finite() && *minutes > 0.0)
        .unwrap_or(0.0)
}

fn is_number_comparison(filter_type: Option<&Value>) -> bool {
    filter_type
        .and_then(Value::as_str)
        .is_some_and(|filter_type| NUMBER_COMPARISONS.contains(&filter_type))
}

/// The number at `key` that a count or a change is compared with: a number, or one written as
/// text. `None` when nothing is written, which reads as 0; NaN when it is no number.
fn compared_number(window: &Map<String, Value>, key: &str) -> Option<f64> {
    let number = match window.get(key).filter(|value| !value.is_null())? {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) if !js::trim(text).is_empty() => js::string_to_number(text),
        _ => f64::NAN,
    };
    Some(number)
}

/// Why no check could read the window of a filter, in the words a refusal says it in, or
/// nothing when one can. `place` names the criteria the filter is of.
fn window_problem(
    filter: &Map<String, Value>,
    place: &str,
    monitor_type: Option<&str>,
) -> Option<String> {
    if js::is_falsy(filter.get("evaluateOverTime")) {
        return None;
    }
    let window = filter.get("evaluateOverTimeOptions")?.as_object()?;
    let kind = window.get("evaluateOverTimeType").and_then(Value::as_str)?;
    let check_on = written(filter.get("checkOn"));
    match kind {
        PERCENTILE => {
            let percentile = window.get("percentile").filter(|value| !value.is_null())?;
            let is_one = percentile
                .as_f64()
                .is_some_and(|percentile| percentile > 0.0 && percentile < 100.0);
            (!is_one).then(|| {
                format!("The percentile of {place} on filter type {check_on} must be a number above 0 and below 100.")
            })
        }
        PREVIOUS_CHECK => previous_check_problem(filter, window, place, monitor_type),
        COUNT | PERCENTAGE | STATUS_CHANGES => {
            let name = format!("{kind} of {place} on filter type {check_on}");
            counted_window_problem(window, kind, &name)
        }
        _ => None,
    }
}

/// The same for a window whose checks are counted.
fn counted_window_problem(window: &Map<String, Value>, kind: &str, name: &str) -> Option<String> {
    let minutes = window_minutes(window);
    if minutes <= 0.0 {
        return Some(format!(
            "{name} needs a window: how many minutes of checks to count."
        ));
    }
    if minutes > MAX_COUNTED_WINDOW_IN_MINUTES {
        return Some(format!(
            "{name} counts at most {MAX_COUNTED_WINDOW_IN_MINUTES}\u{a0}minutes (7\u{a0}days) of checks."
        ));
    }
    let comparison = window
        .get("countFilterType")
        .filter(|comparison| !js::is_falsy(Some(comparison)));
    if comparison.is_some() && !is_number_comparison(comparison) {
        return Some(format!(
            "{name} is compared with {NUMBER_COMPARISONS_LISTED}, not {}.",
            written(comparison)
        ));
    }
    let count = compared_number(window, "countValue")?;
    if !count.is_finite() || count < 0.0 {
        return Some(format!("{name} needs a number to compare with, 0 or more."));
    }
    (kind == PERCENTAGE && count > 100.0)
        .then(|| format!("{name} is a share of the checks, from 0 to 100."))
}

/// The same for a window that says how long ago the check before may be.
fn previous_check_problem(
    filter: &Map<String, Value>,
    window: &Map<String, Value>,
    place: &str,
    monitor_type: Option<&str>,
) -> Option<String> {
    let check_on = filter.get("checkOn").and_then(Value::as_str);
    let filter_type = filter.get("filterType");
    let name = format!(
        "{PREVIOUS_CHECK} of {place} on filter type {}",
        written(filter.get("checkOn"))
    );
    let minutes = window_minutes(window);
    if minutes <= 0.0 {
        return Some(format!(
            "{name} needs a window: how many minutes ago the previous check may be."
        ));
    }
    if minutes > MAX_COUNTED_WINDOW_IN_MINUTES {
        return Some(format!(
            "{name} looks back at most {MAX_COUNTED_WINDOW_IN_MINUTES}\u{a0}minutes (7\u{a0}days) for the previous check."
        ));
    }
    if check_on == Some(DNS_ANSWER) {
        let is_compared = filter_type
            .and_then(Value::as_str)
            .is_some_and(|filter_type| [NOT_EQUAL_TO, EQUAL_TO].contains(&filter_type));
        return (!is_compared).then(|| {
            format!(
                "{name} compares the whole DNS answer with the previous check's, with {NOT_EQUAL_TO} or {EQUAL_TO}, not {}.",
                written(filter_type)
            )
        });
    }
    let keeps_a_number = check_on.is_some_and(|check| CHECKS_THAT_KEEP_A_NUMBER.contains(&check))
        && monitor_type.is_none_or(|kind| !PUSHED_MONITOR_TYPES.contains(&kind));
    if !keeps_a_number {
        return None;
    }
    if !is_number_comparison(filter_type) {
        return Some(format!(
            "{name} compares a number with the previous check's, with {NUMBER_COMPARISONS_LISTED}, not {}.",
            written(filter_type)
        ));
    }
    let change = compared_number(window, "changeValue")?;
    (!change.is_finite() || change < 0.0).then(|| {
        format!("{name} needs a change of 0 or more: how far above or below the previous check this one must be.")
    })
}

/// The first window of a criteria's filters, or of its recovery condition's, that no check
/// could read (`MonitorStepsValuesUtil.getWindowError`).
pub(super) fn windows_problem(
    criteria: &Map<String, Value>,
    name: &str,
    monitor_type: Option<&str>,
) -> Option<String> {
    let lists = [
        ("filters", format!("criteria \"{name}\"")),
        (
            "recoveryFilters",
            format!("the recovery condition of criteria \"{name}\""),
        ),
    ];
    lists.iter().find_map(|(filters, place)| {
        let filters = criteria.get(*filters)?.as_array()?;
        filters
            .iter()
            .filter_map(Value::as_object)
            .find_map(|filter| window_problem(filter, place, monitor_type))
    })
}

/// Why a criteria's active hours never open, which would leave it judged on no check at all
/// (`getActiveHoursError`). A criteria without any is judged on every check.
pub(super) fn active_hours_problem(criteria: &Map<String, Value>, name: &str) -> Option<String> {
    let hours = criteria
        .get("activeHours")
        .filter(|hours| !js::is_falsy(Some(hours)))?;
    let timezone = criteria.get("activeHoursTimezone").and_then(Value::as_str);
    let problem = match hours_problem(Some(hours), timezone)? {
        HoursProblem::NotSet => "pick the days and the times the criteria is judged in.",
        HoursProblem::NoTimezone => "choose the time zone the hours are in.",
        HoursProblem::EmptyDailyWindow | HoursProblem::EmptyWeeklyWindow => {
            "the hours must end at a different time than they start."
        }
        HoursProblem::NoWeeklyWindows => "pick at least one day.",
    };
    Some(format!("Active hours of criteria \"{name}\": {problem}"))
}
