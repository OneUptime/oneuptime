//! When what happened of an exception counts for an Exceptions monitor.
//!
//! An app that crashes cannot send its crash at that moment: the report waits on the device until
//! the app is opened again or the device has a network, and carries the time of the crash. So a
//! mobile app's crash, ANR or hang counts when it arrives. Everything else counts at the time it
//! carries: what a collector held back while it could not send is no surge when it comes.

use crate::infra_scoping::{ch_in_list, ch_quote, ch_ts};
use chrono::{DateTime, Duration, Utc};
use ou_telemetry::stack_trace_parser::{mobile_app_fault_event_names, LOG_EVENT_NAME_ATTRIBUTE};
use uuid::Uuid;

/// What arrives more than a day after it happened counts in no window: a drawer of old devices
/// that is switched on pages nobody.
const LATEST_ARRIVAL_DAYS: i64 = 1;

/// What was found in a log, in SQL: it has no span's name. An exception of a span without a name
/// reads as one too, and counts as the others of spans do.
const OF_A_LOG: &str = "ifNull(spanName, '') = ''";
const OF_A_SPAN: &str = "ifNull(spanName, '') != ''";

/// A time, from its first moment up to and without its last.
pub(crate) type Window = (DateTime<Utc>, DateTime<Utc>);

/// How the rows of a part of the table count, in SQL.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CountedBy<'a> {
    /// Whether one is a mobile app's crash, ANR or hang.
    pub(crate) is_fault: &'a str,
    /// The second one counts at.
    pub(crate) second: &'a str,
}

/// What a statement selects of the rows of a part, and what it groups them by, "" for nothing.
pub(crate) type Selected = (String, &'static str);

/// Whether a row is a mobile app's crash, ANR or hang.
fn is_fault() -> String {
    let names: Vec<String> = mobile_app_fault_event_names().map(str::to_string).collect();
    let attribute = ch_quote(LOG_EVENT_NAME_ATTRIBUTE);
    format!("attributes[{attribute}] IN ({})", ch_in_list(&names))
}

/// Whether a time lies in one of the windows.
fn in_one_of(windows: &[Window], column: &str) -> String {
    let windows = windows.iter().map(|(from, until)| {
        let (from, until) = (ch_ts(*from), ch_ts(*until));
        format!("({column} >= {from} AND {column} < {until})")
    });
    format!("({})", windows.collect::<Vec<String>>().join(" OR "))
}

fn a_day_before(at: DateTime<Utc>) -> String {
    ch_ts(at - Duration::days(LATEST_ARRIVAL_DAYS))
}

/// Reads what counts in a window of the occurrences that `filters` let through. The rows of the
/// statement are those of two parts of the table, so a group can be in it twice.
pub(crate) fn of_window(
    filters: &str,
    window: Window,
    select: impl Fn(CountedBy<'_>) -> Selected,
) -> String {
    // The clock of a device can be ahead of the window its crash arrived in.
    let near = format!("time >= {}", a_day_before(window.0));
    counted(filters, &[window], &near, select)
}

/// The same of the windows of earlier weeks. Only the days they lie in are read, so what a device
/// with a clock more than a day ahead sent then is not among it.
pub(crate) fn of_weeks(
    filters: &str,
    windows: &[Window],
    select: impl Fn(CountedBy<'_>) -> Selected,
) -> String {
    let near = windows.iter().map(|(from, until)| {
        let day_after = ch_ts(*until + Duration::days(LATEST_ARRIVAL_DAYS));
        format!("(time >= {} AND time < {day_after})", a_day_before(*from))
    });
    let near = near.collect::<Vec<String>>().join(" OR ");
    counted(filters, windows, &format!("({near})"), select)
}

/// Every report of a mobile app's crash is a log, and only of what was found in a log the
/// attributes are read, which are most of what is stored of the others.
fn counted(
    filters: &str,
    windows: &[Window],
    near: &str,
    select: impl Fn(CountedBy<'_>) -> Selected,
) -> String {
    let is_fault = is_fault();
    let happened = in_one_of(windows, "time");
    let arrived = in_one_of(windows, "createdAt");
    let part = |counted: CountedBy<'_>, condition: String| {
        let (selected, grouped) = select(counted);
        format!("SELECT {selected} FROM ExceptionItemV3 WHERE {filters} AND {condition} {grouped}")
    };
    let of_spans = part(
        CountedBy {
            is_fault: "false",
            second: "toUnixTimestamp(time)",
        },
        format!("{OF_A_SPAN} AND {happened}"),
    );
    let of_logs = part(
        CountedBy {
            is_fault: &is_fault,
            second: &format!("if({is_fault}, toUnixTimestamp(createdAt), toUnixTimestamp(time))"),
        },
        format!(
            "{OF_A_LOG} AND {near} AND ({happened} OR {arrived}) \
             AND if({is_fault}, {arrived} AND NOT {}, {happened})",
            came_too_late()
        ),
    );
    format!("{of_spans} UNION ALL {of_logs}")
}

/// Whether a mobile app's crash arrived too late to count.
fn came_too_late() -> String {
    format!("(time < createdAt - toIntervalDay({LATEST_ARRIVAL_DAYS}))")
}

/// Those of some exceptions, by fingerprint, that a mobile app reported since the window began
/// though its report does not count in it: it came after the window, or too late for any.
pub(crate) fn reported_for_another_window(
    project_id: Uuid,
    fingerprints: &[String],
    (from, until): Window,
) -> String {
    format!(
        "SELECT DISTINCT fingerprint AS exception FROM ExceptionItemV3 \
         WHERE projectId = {} AND fingerprint IN ({}) AND {OF_A_LOG} \
         AND createdAt >= {} AND (createdAt >= {} OR {}) AND {}",
        ch_quote(&project_id.to_string()),
        ch_in_list(fingerprints),
        ch_ts(from),
        ch_ts(until),
        came_too_late(),
        is_fault(),
    )
}
