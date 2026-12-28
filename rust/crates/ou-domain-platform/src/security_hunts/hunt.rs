//! What a hunt is and how its schedule reads (Node's `Types/SecurityEvent/SecurityHunt`): its
//! schedules and time ranges, its limits and the words a save is refused with, its chips as
//! kept, and the windows of events its scheduled runs read.
//!
//! A run counts the events that ARRIVED since the run before it, whenever they happened
//! (#10488): an event that reached OneUptime late is counted by the first run after it arrived,
//! once, as a scheduled detection rule judges it. A run's window is when its events arrived:
//! after where the run before stopped (`searchedUpToAt`; when the schedule was set, for the
//! first) and up to [`SECURITY_HUNT_RUN_DELAY_IN_SECONDS`] behind the clock, both ends whole
//! seconds, as an event's arrival is kept.

use chrono::{DateTime, Duration, Utc};
use ou_model_hooks::js;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How often a hunt runs on its own (`SecurityHuntSchedule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityHuntSchedule {
    /// Opened by hand only.
    NotScheduled,
    /// Every hour.
    EveryHour,
    /// Every six hours.
    EverySixHours,
    /// Every day.
    EveryDay,
    /// Every week.
    EveryWeek,
}

impl SecurityHuntSchedule {
    /// Every schedule, in the order the form offers them (`SECURITY_HUNT_SCHEDULES`).
    pub const ALL: [Self; 5] = [
        Self::NotScheduled,
        Self::EveryHour,
        Self::EverySixHours,
        Self::EveryDay,
        Self::EveryWeek,
    ];

    /// The schedule as it is stored.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotScheduled => "Not Scheduled",
            Self::EveryHour => "Every Hour",
            Self::EverySixHours => "Every 6 Hours",
            Self::EveryDay => "Every Day",
            Self::EveryWeek => "Every Week",
        }
    }

    /// The schedule `value` names (`isSecurityHuntSchedule`), exactly as stored.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|schedule| schedule.as_str() == value)
    }

    /// How many minutes apart its runs are; `None` when it does not run on its own.
    pub const fn interval_in_minutes(self) -> Option<i64> {
        match self {
            Self::NotScheduled => None,
            Self::EveryHour => Some(60),
            Self::EverySixHours => Some(6 * 60),
            Self::EveryDay => Some(24 * 60),
            Self::EveryWeek => Some(7 * 24 * 60),
        }
    }
}

/// How many minutes apart the runs of the schedule `value` names are; `None` when it names
/// none, or one that does not run on its own (`getSecurityHuntIntervalInMinutes`).
pub fn interval_in_minutes(value: Option<&str>) -> Option<i64> {
    value
        .and_then(SecurityHuntSchedule::parse)
        .and_then(SecurityHuntSchedule::interval_in_minutes)
}

/// Whether the schedule `value` names runs on its own (`isScheduledSecurityHunt`).
pub fn is_scheduled(value: Option<&str>) -> bool {
    interval_in_minutes(value).is_some()
}

/// How far back a hunt searches when it is opened, and how long each window is in minutes:
/// every window of the Events page's time picker that moves with the clock
/// (`TIME_RANGE_LENGTH_IN_MINUTES`).
pub const SECURITY_HUNT_TIME_RANGES: [(&str, i64); 12] = [
    ("Past 5 Mins", 5),
    ("Past 15 Mins", 15),
    ("Past 30 Mins", 30),
    ("Past 1 Hour", 60),
    ("Past 2 Hours", 2 * 60),
    ("Past 3 Hours", 3 * 60),
    ("Past 1 Day", 24 * 60),
    ("Past 2 Days", 2 * 24 * 60),
    ("Past 1 Week", 7 * 24 * 60),
    ("Past 2 Weeks", 14 * 24 * 60),
    ("Past 1 Month", 30 * 24 * 60),
    ("Past 3 Months", 90 * 24 * 60),
];

/// What a hunt searches over when nothing says (`DEFAULT_SECURITY_HUNT_TIME_RANGE`).
pub const DEFAULT_SECURITY_HUNT_TIME_RANGE: &str = "Past 1 Week";

/// Whether `value` is a time range a hunt searches over (`isSecurityHuntTimeRange`).
pub fn is_time_range(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|range| SECURITY_HUNT_TIME_RANGES.iter().any(|(r, _)| *r == range))
}

/// The longest name, in UTF-16 units as Node measures it.
pub const SECURITY_HUNT_NAME_MAX_LENGTH: usize = 100;
/// The longest description.
pub const SECURITY_HUNT_DESCRIPTION_MAX_LENGTH: usize = 2000;
/// The longest search.
pub const SECURITY_HUNT_SEARCH_MAX_LENGTH: usize = 2000;
/// The most chip values a hunt keeps, across its keys.
pub const SECURITY_HUNT_FILTER_VALUES_MAX: usize = 50;
/// The longest chip value.
pub const SECURITY_HUNT_FILTER_VALUE_MAX_LENGTH: usize = 500;
/// The most people and teams a hunt tells.
pub const SECURITY_HUNT_RECIPIENTS_MAX: usize = 50;
/// The most hunts one project keeps.
pub const SECURITY_HUNTS_PER_PROJECT_MAX: u64 = 200;

/// What is wrong with a hunt, in the words the form and the API both say
/// (`SECURITY_HUNT_MESSAGES`).
pub mod messages {
    /// No name.
    pub const ENTER_NAME: &str = "Enter a name for the hunt.";
    /// A name too long.
    pub const NAME_TOO_LONG: &str = "A hunt's name is at most 100 characters.";
    /// A description too long.
    pub const DESCRIPTION_TOO_LONG: &str = "A hunt's description is at most 2,000 characters.";
    /// No search, and no chips.
    pub const ENTER_SEARCH: &str =
        "Enter what the hunt searches for, so it does not find every event.";
    /// A search too long.
    pub const SEARCH_TOO_LONG: &str = "A hunt's search is at most 2,000 characters.";
    /// A chip the Events sidebar cannot make.
    pub const UNKNOWN_FILTER: &str = "One of the hunt's filters is not one Events offers.";
    /// Too many chip values.
    pub const TOO_MANY_FILTER_VALUES: &str = "A hunt keeps at most 50 filter values.";
    /// A chip value too long.
    pub const FILTER_VALUE_TOO_LONG: &str = "A filter value is at most 500 characters.";
    /// A schedule that is none of the schedules.
    pub const UNKNOWN_SCHEDULE: &str = "Choose how often the hunt runs.";
    /// A time range that is none of a hunt's.
    pub const UNKNOWN_TIME_RANGE: &str = "Choose how far back the hunt searches.";
    /// A scheduled hunt that tells nobody.
    pub const CHOOSE_RECIPIENTS: &str =
        "Choose who to tell when the hunt finds something: a person or a team.";
    /// Too many people and teams.
    pub const TOO_MANY_RECIPIENTS: &str = "A hunt tells at most 50 people and teams.";
    /// A project with all the hunts it keeps.
    pub const TOO_MANY_HUNTS: &str =
        "A project keeps at most 200 hunts. Delete one you no longer use, then save this one.";
    /// A schedule set by an API key.
    pub const SCHEDULE_NEEDS_PERSON: &str =
        "Only a person can set a hunt's schedule: its runs read what that person can read.";
    /// An update that would restart the schedule of more than one hunt.
    pub const ONE_HUNT_AT_A_TIME: &str = "Change the search or the schedule of one hunt at a time.";
    /// A starter the Hunt Library does not have.
    pub const UNKNOWN_LIBRARY_HUNT: &str = "This hunt is not one the Hunt Library offers.";
}

/// The field a problem of a hunt is about (`SecurityHuntField`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityHuntField {
    /// `name`.
    Name,
    /// `description`.
    Description,
    /// `searchQuery`.
    SearchQuery,
}

/// What is wrong with one field of a hunt (`SecurityHuntProblem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecurityHuntProblem {
    /// The field.
    pub field: SecurityHuntField,
    /// What is wrong, in the shared words.
    pub message: &'static str,
}

/// A hunt's chips, as Events draws them: each facet key (a column, or `attributes.<key>` for a
/// source attribute; `!` before it when the values are left out) and the values it names, in
/// the order its keys were written (`SecurityHuntFilters`).
pub type SecurityHuntFilters = Vec<(String, Vec<String>)>;

/// What is wrong with a hunt's name, description and search: none, or each problem with its
/// field (`getSecurityHuntProblems`). The search is the text, and the chips stand in for it.
pub fn get_security_hunt_problems(
    name: Option<&str>,
    description: Option<&str>,
    search_query: Option<&str>,
    filters: &SecurityHuntFilters,
) -> Vec<SecurityHuntProblem> {
    let mut problems = Vec::new();
    let name = js::trim(name.unwrap_or_default());
    if name.is_empty() {
        problems.push(SecurityHuntProblem {
            field: SecurityHuntField::Name,
            message: messages::ENTER_NAME,
        });
    } else if js::length(name) > SECURITY_HUNT_NAME_MAX_LENGTH {
        problems.push(SecurityHuntProblem {
            field: SecurityHuntField::Name,
            message: messages::NAME_TOO_LONG,
        });
    }
    if js::length(description.unwrap_or_default()) > SECURITY_HUNT_DESCRIPTION_MAX_LENGTH {
        problems.push(SecurityHuntProblem {
            field: SecurityHuntField::Description,
            message: messages::DESCRIPTION_TOO_LONG,
        });
    }
    let search = js::trim(search_query.unwrap_or_default());
    if js::length(search) > SECURITY_HUNT_SEARCH_MAX_LENGTH {
        problems.push(SecurityHuntProblem {
            field: SecurityHuntField::SearchQuery,
            message: messages::SEARCH_TOO_LONG,
        });
    } else if search.is_empty() && count_filter_values(filters) == 0 {
        problems.push(SecurityHuntProblem {
            field: SecurityHuntField::SearchQuery,
            message: messages::ENTER_SEARCH,
        });
    }
    problems
}

/// A hunt's chips as kept (`readSecurityHuntFilters`): each key's text values, the empty and
/// the repeated left out, and a key with none dropped. Anything that is not an object of lists
/// reads as no chips.
pub fn read_filters(value: Option<&Value>) -> SecurityHuntFilters {
    let Some(Value::Object(object)) = value else {
        return Vec::new();
    };
    let mut filters: SecurityHuntFilters = Vec::new();
    for (key, values) in object {
        let Value::Array(values) = values else {
            continue;
        };
        if key.is_empty() {
            continue;
        }
        let mut kept: Vec<String> = Vec::new();
        for item in values {
            if let Value::String(text) = item {
                if !text.is_empty() && !kept.contains(text) {
                    kept.push(text.clone());
                }
            }
        }
        if !kept.is_empty() {
            filters.push((key.clone(), kept));
        }
    }
    filters
}

/// The chips as the column keeps them: `{ "<key>": ["<value>", ...] }`.
pub fn filters_to_value(filters: &SecurityHuntFilters) -> Value {
    Value::Object(
        filters
            .iter()
            .map(|(key, values)| (key.clone(), Value::from(values.clone())))
            .collect(),
    )
}

/// How many values a hunt's chips name, in all (`countSecurityHuntFilterValues`).
pub fn count_filter_values(filters: &SecurityHuntFilters) -> usize {
    filters.iter().map(|(_, values)| values.len()).sum()
}

/// Whether two sets of chips are the same filters: the same keys, each with the same values, in
/// whatever order they were clicked (`areSecurityHuntFiltersEqual`).
pub fn are_filters_equal(a: &SecurityHuntFilters, b: &SecurityHuntFilters) -> bool {
    let sorted = |filters: &SecurityHuntFilters| {
        let mut entries: Vec<(String, Vec<String>)> = filters
            .iter()
            .map(|(key, values)| {
                let mut values = values.clone();
                values.sort();
                (key.clone(), values)
            })
            .collect();
        entries.sort();
        entries
    };
    sorted(a) == sorted(b)
}

// ---------------------------------------------------------------------------------------------
// The schedule's runs
// ---------------------------------------------------------------------------------------------

/// How far behind the clock a run reads, as detection rules read
/// (`SECURITY_HUNT_RUN_DELAY_IN_SECONDS`, `DETECTION_EVALUATION_DELAY_IN_SECONDS`): every event
/// stamped by then is in the table.
pub const SECURITY_HUNT_RUN_DELAY_IN_SECONDS: i64 = 120;

/// How much more than one interval a run reads after a while it could not run
/// (`SECURITY_HUNT_MAX_CATCH_UP_IN_MINUTES`).
pub const SECURITY_HUNT_MAX_CATCH_UP_IN_MINUTES: i64 = 24 * 60;

/// How soon a run that failed is tried again at most (`SECURITY_HUNT_RETRY_AFTER_FAILURE_IN_MINUTES`).
pub const SECURITY_HUNT_RETRY_AFTER_FAILURE_IN_MINUTES: i64 = 60;

/// How long before it arrived an event may have happened and still be read by a run
/// (`DETECTION_LATE_EVENT_WINDOW_IN_MINUTES`).
pub const SECURITY_EVENT_LATE_WINDOW_IN_MINUTES: i64 = 24 * 60;

/// How far ahead of when it arrived an event's own time may be (`SECURITY_EVENT_MAX_FUTURE_SKEW_IN_MINUTES`).
pub const SECURITY_EVENT_MAX_FUTURE_SKEW_IN_MINUTES: i64 = 60;

/// When a run's events arrived: after `start_time`, up to and including `end_time`
/// (`SecurityHuntRunWindow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityHuntRunWindow {
    /// Exclusive: what arrived by then, the run before counted.
    pub start_time: DateTime<Utc>,
    /// Inclusive.
    pub end_time: DateTime<Utc>,
}

/// A whole second, as `createdAt` keeps it (`floorToSecond`).
pub fn floor_to_second(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp(at.timestamp(), 0).unwrap_or(at)
}

/// Where a schedule set (or a search changed) at `now` starts reading: from now on, as far
/// behind the clock as a run reads (`getSecurityHuntSearchStart`).
pub fn search_start(now: DateTime<Utc>) -> DateTime<Utc> {
    now - Duration::seconds(SECURITY_HUNT_RUN_DELAY_IN_SECONDS)
}

/// The events a run made at `now` counts: those that arrived after where the last one stopped
/// (`searched_up_to`), up to [`SECURITY_HUNT_RUN_DELAY_IN_SECONDS`] before now, on whole
/// seconds (`getSecurityHuntRunWindow`). `None` when the hunt does not run on its own, or there
/// is nothing new to read.
pub fn run_window(
    schedule: Option<&str>,
    searched_up_to: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<SecurityHuntRunWindow> {
    let interval = interval_in_minutes(schedule)?;
    let end_time = floor_to_second(search_start(now));
    let earliest = end_time - Duration::minutes(interval + SECURITY_HUNT_MAX_CATCH_UP_IN_MINUTES);
    // What arrived after where the run before stopped: its last second is the run before's.
    let mut start_time = searched_up_to
        .map(floor_to_second)
        .unwrap_or_else(|| end_time - Duration::minutes(interval));
    if start_time < earliest {
        start_time = earliest;
    }
    if start_time >= end_time {
        return None;
    }
    Some(SecurityHuntRunWindow {
        start_time,
        end_time,
    })
}

/// What arrived in a run's window, as a read of what arrived names it: after the first, up to
/// and including the second (`getSecurityHuntRunArrival`).
pub fn run_arrival(window: &SecurityHuntRunWindow) -> (DateTime<Utc>, DateTime<Utc>) {
    (
        floor_to_second(window.start_time),
        floor_to_second(window.end_time),
    )
}

/// When the events of an arrival range may have happened: up to a day before the first of them
/// arrived, and as far ahead of the last as a source's clock may run
/// (`getArrivalEventTimeBounds`).
pub fn arrival_event_time_bounds(
    arrived_after: DateTime<Utc>,
    arrived_until: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    (
        arrived_after - Duration::minutes(SECURITY_EVENT_LATE_WINDOW_IN_MINUTES),
        arrived_until + Duration::minutes(SECURITY_EVENT_MAX_FUTURE_SKEW_IN_MINUTES + 1),
    )
}

/// When the events a run counted can have happened (`getSecurityHuntRunEventTimeRange`): the
/// time range the Events page opens a run on, with the run's arrivals as a filter.
pub fn run_event_time_range(window: &SecurityHuntRunWindow) -> SecurityHuntRunWindow {
    let (after, until) = run_arrival(window);
    let (start_time, end_time) = arrival_event_time_bounds(after, until);
    SecurityHuntRunWindow {
        start_time,
        end_time,
    }
}

/// When a schedule is next due after a run made at `now` (`getNextSecurityHuntRunAt`): one
/// interval after the time it was due, so a daily hunt keeps its hour, or one interval from now
/// when it ran later than that.
pub fn next_run_at(
    schedule: Option<&str>,
    due_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let interval = Duration::minutes(interval_in_minutes(schedule)?);
    if let Some(next) = due_at.map(|due| due + interval) {
        if next > now {
            return Some(next);
        }
    }
    Some(now + interval)
}

/// When a run that failed at `now` is tried again (`getSecurityHuntRetryAt`): at its next
/// interval, or within the hour when its interval is longer.
pub fn retry_at(schedule: Option<&str>, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let interval = interval_in_minutes(schedule)?;
    Some(now + Duration::minutes(interval.min(SECURITY_HUNT_RETRY_AFTER_FAILURE_IN_MINUTES)))
}

/// Why a run could not be made, in the words the hunt's list says under its name
/// (`SECURITY_HUNT_RUN_ERRORS`).
pub mod run_errors {
    /// The person it runs as can read no security events in the project.
    pub const SCHEDULER_CANNOT_READ: &str = "The person it runs as can no longer read security events in this project. Edit the hunt and save it to run it as you.";
    /// The read took longer than the explorers' time limit.
    pub const TIMED_OUT: &str = "Its search took too long and was stopped. Narrow it with a field, such as user: or host:, rather than words alone.";
    /// The read failed some other way.
    pub const SEARCH_FAILED: &str = "Its search could not be run. Open the hunt to check it.";
    /// A watchlist its search reads is gone.
    pub const WATCHLIST_MISSING: &str =
        "Its search reads a watchlist this project no longer has. Open the hunt to fix its search.";
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    const NOW: &str = "2026-10-29T12:00:00.500Z";

    #[test]
    fn a_schedule_runs_on_its_own_every_interval_and_anything_else_never() {
        assert_eq!(interval_in_minutes(Some("Every Hour")), Some(60));
        assert_eq!(interval_in_minutes(Some("Every 6 Hours")), Some(360));
        assert_eq!(interval_in_minutes(Some("Every Day")), Some(1440));
        assert_eq!(interval_in_minutes(Some("Every Week")), Some(10_080));
        for other in [
            Some("Not Scheduled"),
            Some("Daily"),
            Some("every hour"),
            None,
        ] {
            assert_eq!(interval_in_minutes(other), None, "{other:?}");
            assert!(!is_scheduled(other));
        }
    }

    #[test]
    fn a_run_reads_what_arrived_since_the_last_one_up_to_two_minutes_ago_on_whole_seconds() {
        let now = at(NOW);
        let window = run_window(
            Some("Every Hour"),
            Some(at("2026-10-29T10:58:30.900Z")),
            now,
        );
        assert_eq!(
            window,
            Some(SecurityHuntRunWindow {
                start_time: at("2026-10-29T10:58:30Z"),
                end_time: at("2026-10-29T11:58:00Z"),
            })
        );
        // The first run of a schedule set with nothing searched yet reads one interval.
        assert_eq!(
            run_window(Some("Every 6 Hours"), None, now).map(|w| w.start_time),
            Some(at("2026-10-29T05:58:00Z"))
        );
        // After an outage, at most a day more than one interval.
        assert_eq!(
            run_window(Some("Every Hour"), Some(at("2026-10-20T00:00:00Z")), now)
                .map(|w| w.start_time),
            Some(at("2026-10-28T10:58:00Z"))
        );
        // Nothing new to read yet, or no schedule: no run.
        assert_eq!(
            run_window(Some("Every Hour"), Some(at("2026-10-29T11:58:00Z")), now),
            None
        );
        assert_eq!(run_window(Some("Not Scheduled"), None, now), None);
    }

    #[test]
    fn a_run_counts_events_that_happened_up_to_a_day_before_they_arrived() {
        let window = SecurityHuntRunWindow {
            start_time: at("2026-10-29T10:58:00Z"),
            end_time: at("2026-10-29T11:58:00Z"),
        };
        assert_eq!(
            run_event_time_range(&window),
            SecurityHuntRunWindow {
                start_time: at("2026-10-28T10:58:00Z"),
                end_time: at("2026-10-29T12:59:00Z"),
            }
        );
    }

    #[test]
    fn the_next_run_keeps_its_hour_and_a_failed_one_is_tried_within_the_hour() {
        let now = at("2026-10-29T12:00:00Z");
        let due = at("2026-10-29T11:59:00Z");
        assert_eq!(
            next_run_at(Some("Every Day"), Some(due), now),
            Some(at("2026-10-30T11:59:00Z"))
        );
        // Long overdue: one interval from now.
        assert_eq!(
            next_run_at(Some("Every Hour"), Some(at("2026-10-29T09:00:00Z")), now),
            Some(at("2026-10-29T13:00:00Z"))
        );
        assert_eq!(next_run_at(Some("Not Scheduled"), Some(due), now), None);
        assert_eq!(
            retry_at(Some("Every Week"), now),
            Some(at("2026-10-29T13:00:00Z"))
        );
        assert_eq!(
            retry_at(Some("Every Hour"), now),
            Some(at("2026-10-29T13:00:00Z"))
        );
        assert_eq!(retry_at(None, now), None);
    }

    #[test]
    fn chips_are_kept_without_the_empty_the_repeated_or_what_is_no_list_of_text() {
        let kept = read_filters(Some(&json!({
            "severityName": ["High", "High", "", 3, "Critical"],
            "!statusName": [],
            "": ["x"],
            "vendorName": "Okta",
        })));
        assert_eq!(
            kept,
            vec![(
                "severityName".to_string(),
                vec!["High".to_string(), "Critical".to_string()]
            )]
        );
        assert!(read_filters(Some(&json!(["severityName"]))).is_empty());
        assert!(read_filters(None).is_empty());
        assert_eq!(count_filter_values(&kept), 2);
        assert!(are_filters_equal(
            &read_filters(Some(&json!({"a": ["1", "2"], "b": ["3"]}))),
            &read_filters(Some(&json!({"b": ["3"], "a": ["2", "1"]})))
        ));
        assert!(!are_filters_equal(
            &read_filters(Some(&json!({"a": ["1"]}))),
            &read_filters(Some(&json!({"!a": ["1"]})))
        ));
    }

    #[test]
    fn a_hunt_needs_a_name_and_a_search_or_chips_each_within_its_limits() {
        let none: SecurityHuntFilters = Vec::new();
        let chips = read_filters(Some(&json!({"severityName": ["High"]})));
        assert_eq!(
            get_security_hunt_problems(Some("  "), None, None, &none),
            vec![
                SecurityHuntProblem {
                    field: SecurityHuntField::Name,
                    message: messages::ENTER_NAME
                },
                SecurityHuntProblem {
                    field: SecurityHuntField::SearchQuery,
                    message: messages::ENTER_SEARCH
                },
            ]
        );
        assert!(get_security_hunt_problems(Some("Chips"), None, Some(" "), &chips).is_empty());
        let long_name = "n".repeat(101);
        let long_search = "s".repeat(2001);
        assert_eq!(
            get_security_hunt_problems(
                Some(&long_name),
                Some(&"d".repeat(2001)),
                Some(&long_search),
                &chips
            )
            .iter()
            .map(|problem| problem.message)
            .collect::<Vec<_>>(),
            vec![
                messages::NAME_TOO_LONG,
                messages::DESCRIPTION_TOO_LONG,
                messages::SEARCH_TOO_LONG
            ]
        );
        // Measured as Node measures text: an emoji is two units.
        assert!(
            get_security_hunt_problems(Some(&"😀".repeat(50)), None, Some("x"), &none).is_empty()
        );
        assert_eq!(
            get_security_hunt_problems(Some(&"😀".repeat(51)), None, Some("x"), &none).len(),
            1
        );
    }

    #[test]
    fn a_time_range_is_one_the_events_picker_moves_with_the_clock() {
        assert!(is_time_range(&json!("Past 1 Week")));
        assert!(is_time_range(&json!("Past 5 Mins")));
        assert!(!is_time_range(&json!("Custom")));
        assert!(!is_time_range(&json!("Last 24 Hours")));
        assert!(!is_time_range(&json!(7)));
    }
}
