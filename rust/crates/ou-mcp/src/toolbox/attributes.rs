//! The attribute arguments the telemetry tools share (`MetricAttributeQuery.ts`): an equality
//! filter on the attributes of what they read, and the attributes a metric is read one series per
//! value of - the caller's, or the ones a host's metric is reported once for
//! (`AttributeSplitMetrics.ts`). An agent writes them, so each key and value is checked for its
//! shape and its length.

use chrono::{DateTime, Duration, Utc};
use ou_sandbox::js::utf16::{utf16_len, utf16_slice};
use serde_json::{Map, Value};

use super::args::{Args, TimeRange};
use super::error::ToolError;
use crate::caller::js_trim;

/// The most attribute filters one read takes, and the most keys it groups by.
const MAX_ATTRIBUTE_FILTERS: usize = 10;
const MAX_GROUP_BY_KEYS: usize = 3;
const MAX_ATTRIBUTE_KEY_LENGTH: usize = 256;
const MAX_ATTRIBUTE_VALUE_LENGTH: usize = 1024;
/// The most buckets a trend is read in, so that each series fits a line.
const MAX_TREND_BUCKETS: i64 = 49;

/// How long a bucket is (`AggregationInterval`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Interval {
    /// The whole window, as one.
    Total,
    Minute,
    FiveMinutes,
    FifteenMinutes,
    ThirtyMinutes,
    Hour,
    Day,
    Week,
    Month,
    Year,
}

impl Interval {
    /// As the aggregate API names it.
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Total => "Total",
            Self::Minute => "Minute",
            Self::FiveMinutes => "FiveMinutes",
            Self::FifteenMinutes => "FifteenMinutes",
            Self::ThirtyMinutes => "ThirtyMinutes",
            Self::Hour => "Hour",
            Self::Day => "Day",
            Self::Week => "Week",
            Self::Month => "Month",
            Self::Year => "Year",
        }
    }

    /// How long one is, in minutes; none of the whole window.
    const fn minutes(self) -> i64 {
        const DAY: i64 = 24 * 60;
        match self {
            Self::Total => 0,
            Self::Minute => 1,
            Self::FiveMinutes => 5,
            Self::FifteenMinutes => 15,
            Self::ThirtyMinutes => 30,
            Self::Hour => 60,
            Self::Day => DAY,
            Self::Week => 7 * DAY,
            Self::Month => 30 * DAY,
            Self::Year => 365 * DAY,
        }
    }

    /// Its width in words: `5-minute`.
    pub(super) const fn words(self) -> &'static str {
        match self {
            Self::Total => "whole-window",
            Self::Minute => "1-minute",
            Self::FiveMinutes => "5-minute",
            Self::FifteenMinutes => "15-minute",
            Self::ThirtyMinutes => "30-minute",
            Self::Hour => "1-hour",
            Self::Day => "1-day",
            Self::Week => "1-week",
            Self::Month => "1-month",
            Self::Year => "1-year",
        }
    }

    /// The buckets the aggregate API cuts a window in when a request names none
    /// (`getAggregationIntervalForWindow`).
    pub(super) fn for_window(window: TimeRange) -> Self {
        let hours = window.minutes() / 60.0;
        match hours {
            h if h <= 3.0 => Self::Minute,
            h if h <= 12.0 => Self::FiveMinutes,
            h if h <= 24.0 => Self::FifteenMinutes,
            h if h <= 24.0 * 3.0 => Self::ThirtyMinutes,
            h if h <= 24.0 * 7.0 => Self::Hour,
            h if h <= 24.0 * 7.0 * 6.0 => Self::Day,
            h if h <= 24.0 * 30.0 * 6.0 => Self::Week,
            h if h <= 24.0 * 365.0 * 6.0 => Self::Month,
            _ => Self::Year,
        }
    }

    /// The shortest buckets that keep a window's trend to [`MAX_TREND_BUCKETS`] of them
    /// (`chooseTrendInterval`).
    pub(super) fn for_trend(window: TimeRange) -> Self {
        [
            Self::Minute,
            Self::FiveMinutes,
            Self::FifteenMinutes,
            Self::ThirtyMinutes,
            Self::Hour,
        ]
        .into_iter()
        .find(|interval| interval.buckets_in(window) <= MAX_TREND_BUCKETS)
        .unwrap_or(Self::Day)
    }

    /// How long one is.
    pub(super) fn length(self) -> Duration {
        Duration::minutes(self.minutes())
    }

    /// How many buckets a window touches, its partial first and last ones included
    /// (`countBuckets`).
    pub(super) fn buckets_in(self, window: TimeRange) -> i64 {
        match self {
            Self::Total => 1,
            _ => (window.minutes() / self.minutes() as f64).ceil() as i64 + 1,
        }
    }

    /// Where each bucket of a window starts, up to a day long: they count from midnight UTC. None
    /// of the whole window, nor of the longer ones, which a calendar cuts.
    pub(super) fn starts_in(self, window: TimeRange) -> Vec<DateTime<Utc>> {
        if matches!(self, Self::Total | Self::Week | Self::Month | Self::Year) {
            return Vec::new();
        }
        let length = self.minutes() * 60;
        let first = window.start.timestamp().div_euclid(length) * length;
        std::iter::successors(Some(first), |at| Some(at + length))
            .take_while(|at| *at <= window.end.timestamp())
            .filter_map(|at| DateTime::from_timestamp(at, 0))
            .collect()
    }

    /// The time zone a chart draws its buckets in when they are whole days, weeks or longer
    /// (`getCalendarBucketTimezone`): the one they were cut in.
    pub(super) fn calendar_time_zone(self) -> Option<&'static str> {
        self.calendar_note().map(|_| "UTC")
    }

    /// What an agent is told of buckets of whole days, weeks or longer (`describeBucketCalendar`):
    /// where each starts. Nobody's time zone is asked for over MCP, so they are UTC's.
    pub(super) fn calendar_note(self) -> Option<String> {
        let (unit, start) = match self {
            Self::Day => ("day", "midnight"),
            Self::Week => ("week", "midnight on Monday"),
            Self::Month => ("month", "midnight on the 1st"),
            Self::Year => ("year", "midnight on 1 January"),
            _ => return None,
        };
        Some(format!(
            "Each {} bucket is a UTC {unit}, from {start} UTC.",
            self.words()
        ))
    }
}

/// The `attributes` filter (`readAttributeFilter`): its keys, trimmed, each with its value's text;
/// none when the caller named none.
pub(super) fn attribute_filter(args: &Args<'_>) -> Result<Option<Map<String, Value>>, ToolError> {
    let given = match args.raw("attributes") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Object(given)) => given,
        Some(_) => {
            return Err(ToolError::bad_data(
                "attributes must be an object of attribute keys and values, e.g. {\"state\": \"idle\"}.",
            ))
        }
    };
    let mut filter = Map::new();
    for (raw_key, raw_value) in given {
        let key = js_trim(raw_key);
        if key.is_empty() {
            continue;
        }
        if utf16_len(key) > MAX_ATTRIBUTE_KEY_LENGTH {
            return Err(ToolError::bad_data(format!(
                "Attribute key \"{}\u{2026}\" is longer than {MAX_ATTRIBUTE_KEY_LENGTH} characters.",
                utf16_slice(key, 0, 40)
            )));
        }
        let text = match raw_value {
            Value::String(text) => text.clone(),
            Value::Bool(flag) => flag.to_string(),
            Value::Number(number) => {
                ou_sandbox::js::value::number_to_js_string(number.as_f64().unwrap_or(f64::NAN))
            }
            _ => {
                return Err(ToolError::bad_data(format!(
                    "The value of attribute \"{key}\" must be a string, a number or a boolean."
                )))
            }
        };
        if utf16_len(&text) > MAX_ATTRIBUTE_VALUE_LENGTH {
            return Err(ToolError::bad_data(format!(
                "The value of attribute \"{key}\" is longer than {MAX_ATTRIBUTE_VALUE_LENGTH} characters."
            )));
        }
        filter.insert(key.to_owned(), Value::String(text));
    }
    if filter.len() > MAX_ATTRIBUTE_FILTERS {
        return Err(ToolError::bad_data(format!(
            "At most {MAX_ATTRIBUTE_FILTERS} attribute filters are supported; {} were given.",
            filter.len()
        )));
    }
    Ok((!filter.is_empty()).then_some(filter))
}

/// The attribute keys `groupBy` names, each once (`readGroupBy`): a list, or one key as a text.
pub(super) fn group_by(args: &Args<'_>) -> Result<Vec<String>, ToolError> {
    let given: Vec<&Value> = match args.raw("groupBy") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::String(text)) if text.is_empty() => return Ok(Vec::new()),
        Some(Value::Array(keys)) => keys.iter().collect(),
        Some(one) => vec![one],
    };
    let mut keys: Vec<String> = Vec::new();
    for raw_key in given {
        let Some(key) = raw_key.as_str().map(js_trim) else {
            return Err(ToolError::bad_data(
                "groupBy must be a list of attribute keys, e.g. [\"state\"].",
            ));
        };
        if key.is_empty() || keys.iter().any(|known| known == key) {
            continue;
        }
        if utf16_len(key) > MAX_ATTRIBUTE_KEY_LENGTH {
            return Err(ToolError::bad_data(format!(
                "groupBy key \"{}\u{2026}\" is longer than {MAX_ATTRIBUTE_KEY_LENGTH} characters.",
                utf16_slice(key, 0, 40)
            )));
        }
        keys.push(key.to_owned());
    }
    if keys.len() > MAX_GROUP_BY_KEYS {
        return Err(ToolError::bad_data(format!(
            "groupBy takes at most {MAX_GROUP_BY_KEYS} attribute keys; {} were given.",
            keys.len()
        )));
    }
    Ok(keys)
}

/// The names an attribute goes by, in the conventions of either age.
type Names = &'static [&'static str];

const CPU_STATE: Names = &["state", "cpu.mode"];
const MEMORY_STATE: Names = &["state", "system.memory.state"];
const MOUNT: Names = &["mountpoint", "system.filesystem.mountpoint"];
const FILESYSTEM_STATE: Names = &["state", "system.filesystem.state"];
const PAGING_STATE: Names = &["state", "system.paging.state"];
const PROCESS_STATUS: Names = &["status", "system.process.status"];
const NETWORK_DIRECTION: Names = &["direction", "network.io.direction"];
const DISK_DIRECTION: Names = &["direction", "disk.io.direction"];

/// A host's metric that is reported once for each value of an attribute, or of two, and what one
/// of its series is (`ATTRIBUTE_SPLIT_METRICS`): its name, the attributes and the meaning.
type SplitMetric = (&'static str, &'static [Names], &'static str);

static SPLIT_METRICS: [SplitMetric; 16] = [
    ("system.cpu.utilization", &[CPU_STATE], "One series per CPU state (user, system, idle, wait, ...). The states of a CPU add up to 1, so one average across them is always about 1 divided by the number of states, whatever the load. Busy CPU is user + system; idle near 0 means the CPUs are saturated."),
    ("system.cpu.time", &[CPU_STATE], "CPU seconds spent in each state (user, system, idle, wait, ...), counted up since boot: compare how fast each state grows. Busy CPU is user + system."),
    ("system.memory.utilization", &[MEMORY_STATE], "One series per memory state (used, free, cached, buffered, ...). The states add up to 1, so one average across them is always about 1 divided by the number of states. used is the memory in use."),
    ("system.memory.usage", &[MEMORY_STATE], "Bytes in each memory state (used, free, cached, buffered, ...); the states add up to the host's memory. used is the memory in use."),
    ("system.filesystem.utilization", &[MOUNT], "One series per mounted filesystem: the fullest one is the one that runs out. An average across them hides a full disk. Some system mounts (devfs, read-only snap images) always read full."),
    ("system.filesystem.usage", &[MOUNT, FILESYSTEM_STATE], "Bytes per mounted filesystem and state (used, free, reserved): used and free of one mount add up to its size."),
    ("system.filesystem.inodes.usage", &[MOUNT, FILESYSTEM_STATE], "Inodes per mounted filesystem and state (used, free): a mount out of inodes cannot create files even with bytes free."),
    ("system.paging.utilization", &[PAGING_STATE], "One series per swap state (used, free, cached); the states add up to 1. used is the swap in use."),
    ("system.paging.usage", &[PAGING_STATE], "Bytes of swap in each state (used, free, cached)."),
    ("system.processes.count", &[PROCESS_STATUS], "Processes per status (running, sleeping, blocked, ...); the statuses add up to every process. Many running or blocked processes mean contention."),
    ("system.network.io", &[NETWORK_DIRECTION], "Bytes received and transmitted, one series per direction, counted up since boot: compare how fast each grows."),
    ("system.network.packets", &[NETWORK_DIRECTION], "Packets received and transmitted, one series per direction, counted up since boot."),
    ("system.network.errors", &[NETWORK_DIRECTION], "Network errors on receive and on transmit, one series per direction, counted up since boot."),
    ("system.network.dropped", &[NETWORK_DIRECTION], "Packets dropped on receive and on transmit, one series per direction, counted up since boot."),
    ("system.disk.io", &[DISK_DIRECTION], "Bytes read and written, one series per direction, counted up since boot."),
    ("system.disk.operations", &[DISK_DIRECTION], "Read and write operations, one series per direction, counted up since boot."),
];

/// How a metric is read (`planMetricRead`): one series per value of these attributes, or one
/// number, and what an agent is told of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ReadPlan {
    pub(super) group_by: Vec<String>,
    pub(super) note: String,
}

/// The read of `metric`: grouped as the caller asked, or by what it is reported once for when the
/// caller said nothing of it, since one average across those is meaningless. Of a metric that is
/// reported for two attributes, one that a filter settles leaves the other: the bytes of one
/// filesystem are still its used ones and its free ones.
pub(super) fn plan_read(
    metric: &str,
    filter: Option<&Map<String, Value>>,
    group_by: Vec<String>,
) -> ReadPlan {
    let Some((name, split_by, meaning)) = SPLIT_METRICS.iter().find(|(name, ..)| *name == metric)
    else {
        return ReadPlan {
            group_by,
            note: String::new(),
        };
    };
    let is_settled = |key: &&str| {
        group_by.iter().any(|named| named == key)
            || filter.is_some_and(|filter| filter.contains_key(*key))
    };
    let left: Vec<Names> = split_by
        .iter()
        .copied()
        .filter(|names| !names.iter().any(is_settled))
        .collect();
    if left.is_empty() {
        return ReadPlan {
            group_by,
            note: (*meaning).to_owned(),
        };
    }
    let keys: Vec<&str> = left.iter().map(|names| names[0]).collect();
    let (each, quoted) = (keys.join(" and "), keys.join("\" and \""));
    if group_by.is_empty() {
        return ReadPlan {
            group_by: left.concat().into_iter().map(str::to_owned).collect(),
            note: format!(
                "{name} is reported once per {each}, so it was read one series per {each}: {meaning}"
            ),
        };
    }
    ReadPlan {
        group_by,
        note: format!("Warning: {name} is reported once per {each}, and this read did not split it, so each series averages every {each} - add \"{quoted}\" to groupBy, or filter attributes on one {each}. {meaning}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn filter(value: Value) -> Result<Option<Value>, String> {
        let values = value.as_object().cloned().unwrap_or_default();
        attribute_filter(&Args::new(&values, Utc::now()))
            .map(|filter| filter.map(Value::Object))
            .map_err(|error| error.message)
    }

    #[test]
    fn an_attribute_filter_is_text_by_key() {
        assert_eq!(
            filter(json!({"attributes": {
                " http.status_code ": 500, "cart": "a1", "retry": true, "": "x"
            }})),
            Ok(Some(
                json!({"http.status_code": "500", "cart": "a1", "retry": "true"})
            ))
        );
        for nothing in [
            json!({}),
            json!({"attributes": null}),
            json!({"attributes": {}}),
            json!({"attributes": {" ": "x"}}),
        ] {
            assert_eq!(filter(nothing.clone()), Ok(None), "{nothing}");
        }
    }

    #[test]
    fn a_window_is_cut_in_buckets_a_line_holds() {
        let of = |minutes: i64| {
            let end = Utc::now();
            TimeRange {
                start: end - Duration::minutes(minutes),
                end,
            }
        };
        for (minutes, for_window, for_trend) in [
            (30, Interval::Minute, Interval::Minute),
            (180, Interval::Minute, Interval::FiveMinutes),
            (24 * 60, Interval::FifteenMinutes, Interval::ThirtyMinutes),
            (7 * 24 * 60, Interval::Hour, Interval::Day),
            (30 * 24 * 60, Interval::Day, Interval::Day),
        ] {
            assert_eq!(Interval::for_window(of(minutes)), for_window, "{minutes}");
            assert_eq!(Interval::for_trend(of(minutes)), for_trend, "{minutes}");
        }
        assert_eq!(Interval::Minute.buckets_in(of(30)), 31);
        // Whatever window a metric is read over, one read holds all of its buckets.
        for hours in 1..=30 * 24 {
            let window = of(hours * 60);
            assert!(
                Interval::for_window(window).buckets_in(window) <= 200,
                "{hours}"
            );
        }
        assert_eq!(
            Interval::Day.calendar_note().as_deref(),
            Some("Each 1-day bucket is a UTC day, from midnight UTC.")
        );
        assert_eq!(Interval::Hour.calendar_note(), None);
    }

    #[test]
    fn the_buckets_of_a_window_start_on_the_clock() {
        let at = |seconds: i64| DateTime::from_timestamp(seconds, 0).unwrap_or_default();
        // From 00:03 to 01:00 of the first day there is.
        let window = TimeRange {
            start: at(180),
            end: at(3600),
        };
        assert_eq!(
            Interval::ThirtyMinutes.starts_in(window),
            [at(0), at(1800), at(3600)]
        );
        assert_eq!(Interval::Day.starts_in(window), [at(0)]);
        assert_eq!(Interval::Minute.starts_in(window).len(), 58);
        for uneven in [
            Interval::Total,
            Interval::Week,
            Interval::Month,
            Interval::Year,
        ] {
            assert!(uneven.starts_in(window).is_empty(), "{uneven:?}");
        }
    }

    #[test]
    fn a_hosts_metric_is_split_unless_the_caller_said_how() {
        let plan = |keys: &[&str], filter: Value| {
            plan_read(
                "system.cpu.utilization",
                filter.as_object(),
                keys.iter().map(|key| (*key).to_owned()).collect(),
            )
        };
        let split = plan(&[], Value::Null);
        assert_eq!(split.group_by, ["state", "cpu.mode"]);
        assert!(split
            .note
            .starts_with("system.cpu.utilization is reported once per state, so it was read"));
        let filtered = plan(&[], json!({"state": "idle"}));
        assert!(filtered.group_by.is_empty());
        assert!(filtered.note.starts_with("One series per CPU state"));
        let by_host = plan(&["resource.host.name"], Value::Null);
        assert_eq!(by_host.group_by, ["resource.host.name"]);
        assert!(by_host.note.starts_with("Warning: "));
        assert_eq!(
            plan_read("http.server.duration", None, Vec::new()),
            ReadPlan::default()
        );
    }

    /// Used and free bytes averaged make every disk half full, whichever one is asked about.
    #[test]
    fn a_filesystems_bytes_are_never_its_used_and_free_ones_in_one() {
        let plan = |keys: &[&str], filter: Value| {
            plan_read(
                "system.filesystem.usage",
                filter.as_object(),
                keys.iter().map(|key| (*key).to_owned()).collect(),
            )
        };
        let states = ["state", "system.filesystem.state"];
        let whole = plan(&[], Value::Null);
        assert_eq!(whole.group_by[2..], states);
        assert!(whole.note.starts_with(
            "system.filesystem.usage is reported once per mountpoint and state, so it was read one series per mountpoint and state: Bytes"
        ));
        let one_mount = plan(&[], json!({"mountpoint": "/"}));
        assert_eq!(one_mount.group_by, states);
        assert!(one_mount.note.starts_with(
            "system.filesystem.usage is reported once per state, so it was read one series per state: Bytes"
        ));
        let by_mount = plan(&["mountpoint"], Value::Null);
        assert_eq!(by_mount.group_by, ["mountpoint"]);
        assert!(by_mount.note.starts_with(
            "Warning: system.filesystem.usage is reported once per state, and this read did not split it, so each series averages every state - add \"state\" to groupBy, or filter attributes on one state. Bytes"
        ));
        let used = plan(&["mountpoint"], json!({"system.filesystem.state": "used"}));
        assert!(used.note.starts_with("Bytes per mounted filesystem"));
    }

    #[test]
    fn every_metric_reported_once_for_an_attribute_is_read_split() {
        assert_eq!(SPLIT_METRICS.len(), 16);
        for (metric, split_by, meaning) in &SPLIT_METRICS {
            let whole = plan_read(metric, None, Vec::new());
            assert_eq!(whole.group_by, split_by.concat(), "{metric}");
            assert!(whole.note.ends_with(meaning), "{metric}: {}", whole.note);
            let by_host = plan_read(metric, None, vec!["resource.host.name".to_owned()]);
            assert_eq!(by_host.group_by, ["resource.host.name"], "{metric}");
            let warning = format!("Warning: {metric} is reported once per {}", split_by[0][0]);
            assert!(by_host.note.starts_with(&warning), "{}", by_host.note);
        }
    }

    #[test]
    fn group_by_is_a_few_keys_each_once() {
        let keys = |value: Value| {
            let values = value.as_object().cloned().unwrap_or_default();
            group_by(&Args::new(&values, Utc::now())).map_err(|error| error.message)
        };
        let owned = |keys: &[&str]| Ok(keys.iter().map(|key| (*key).to_owned()).collect());
        assert_eq!(keys(json!({})), owned(&[]));
        assert_eq!(keys(json!({"groupBy": ""})), owned(&[]));
        assert_eq!(keys(json!({"groupBy": "state"})), owned(&["state"]));
        assert_eq!(
            keys(json!({"groupBy": ["state", " state ", "", "cpu"]})),
            owned(&["state", "cpu"])
        );
        for (group_by, wanted) in [
            (
                json!([5]),
                "groupBy must be a list of attribute keys, e.g. [\"state\"].",
            ),
            (
                json!(["a", "b", "c", "d"]),
                "groupBy takes at most 3 attribute keys; 4 were given.",
            ),
        ] {
            assert_eq!(keys(json!({ "groupBy": group_by })), Err(wanted.to_owned()));
        }
    }

    #[test]
    fn a_filter_of_another_shape_is_refused_with_what_to_send() {
        let many: Map<String, Value> = (0..11).map(|n| (format!("k{n}"), json!("v"))).collect();
        for (attributes, wanted) in [
            (
                json!("state=idle"),
                "attributes must be an object of attribute keys and values, e.g. {\"state\": \"idle\"}.".to_owned(),
            ),
            (
                json!({"state": ["idle"]}),
                "The value of attribute \"state\" must be a string, a number or a boolean.".to_owned(),
            ),
            (
                json!({"k".repeat(257): "v"}),
                format!("Attribute key \"{}\u{2026}\" is longer than 256 characters.", "k".repeat(40)),
            ),
            (
                json!({"state": "v".repeat(1025)}),
                "The value of attribute \"state\" is longer than 1024 characters.".to_owned(),
            ),
            (
                Value::Object(many),
                "At most 10 attribute filters are supported; 11 were given.".to_owned(),
            ),
        ] {
            assert_eq!(filter(json!({ "attributes": attributes })), Err(wanted));
        }
    }
}
