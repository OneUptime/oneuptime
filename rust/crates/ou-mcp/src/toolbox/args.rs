//! A tool's arguments as Node's `ToolArgs` reads them: an agent writes them, so each is checked,
//! given its default and held to its bounds (`Common/Server/Utils/AI/Toolbox/ToolTypes.ts`).

use std::ops::Deref;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_sandbox::js::date as js_date;
use ou_sandbox::js::value::string_to_number;
use serde_json::{Map, Value};

use super::error::ToolError;
use crate::caller::js_trim;

/// A moment as JavaScript's `toISOString` writes it: `2026-01-31T14:00:00.000Z`.
pub(crate) fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A date as `new Date(text)` reads it; none for a text that is no date.
pub(crate) fn parse_date(text: &str) -> Option<DateTime<Utc>> {
    let ms = js_date::parse(text);
    (!ms.is_nan())
        .then(|| DateTime::<Utc>::from_timestamp_millis(ms as i64))
        .flatten()
}

/// The window a tool reads (`ToolArgs.getTimeRange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TimeRange {
    /// Where it starts.
    pub(crate) start: DateTime<Utc>,
    /// Where it ends.
    pub(crate) end: DateTime<Utc>,
}

impl TimeRange {
    /// How long it is, in minutes.
    pub(crate) fn minutes(&self) -> f64 {
        (self.end - self.start).num_milliseconds() as f64 / 60_000.0
    }
}

/// A tool's arguments.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Args<'a> {
    values: &'a Map<String, Value>,
    /// When the tool is called: what "now" is for it.
    now: DateTime<Utc>,
}

/// The arguments themselves, for what is asked of any tool alike.
impl Deref for Args<'_> {
    type Target = Map<String, Value>;

    fn deref(&self) -> &Self::Target {
        self.values
    }
}

impl<'a> Args<'a> {
    pub(crate) const fn new(values: &'a Map<String, Value>, now: DateTime<Utc>) -> Self {
        Self { values, now }
    }

    /// When the tool is called.
    pub(crate) const fn now(&self) -> DateTime<Utc> {
        self.now
    }

    /// All raw arguments as a JSON object map.
    pub(crate) const fn map(&self) -> &'a Map<String, Value> {
        self.values
    }

    /// The argument as it was sent.
    pub(crate) fn raw(&self, key: &str) -> Option<&'a Value> {
        self.values.get(key)
    }

    /// A string, trimmed (`getString`); none for anything else, or a blank one.
    pub(crate) fn string(&self, key: &str) -> Option<&'a str> {
        self.raw(key)
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|text| !text.is_empty())
    }

    /// The strings of a list that are not blank, as sent (`getStringArray`); none when it has
    /// none.
    pub(crate) fn strings(&self, key: &str) -> Option<Vec<String>> {
        let strings: Vec<String> = self
            .raw(key)?
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .filter(|text| !js_trim(text).is_empty())
            .map(str::to_owned)
            .collect();
        (!strings.is_empty()).then_some(strings)
    }

    /// A whole number between `min` and `max` (`getNumber`): the argument, rounded down, when it
    /// is a number or a text that writes one; else `default`.
    pub(crate) fn number(&self, key: &str, default: i64, min: i64, max: i64) -> i64 {
        let given = match self.raw(key) {
            Some(Value::Number(number)) => number.as_f64(),
            Some(Value::String(text)) if !js_trim(text).is_empty() => Some(string_to_number(text)),
            _ => None,
        }
        .filter(|number| number.is_finite());
        match given {
            // Held to the bounds first: a number too large for an i64 is the largest allowed.
            Some(number) => number.floor().clamp(min as f64, max as f64) as i64,
            None => default.clamp(min, max),
        }
    }

    /// Whether [`Self::number`] would read the argument rather than take its default.
    pub(crate) fn has_number(&self, key: &str) -> bool {
        match self.raw(key) {
            Some(Value::Number(number)) => number.as_f64().is_some_and(f64::is_finite),
            Some(Value::String(text)) => {
                !js_trim(text).is_empty() && string_to_number(text).is_finite()
            }
            _ => false,
        }
    }

    /// `true` or `false`, or the text of either (`getBoolean`).
    pub(crate) fn boolean(&self, key: &str) -> Option<bool> {
        match self.raw(key)? {
            Value::Bool(flag) => Some(*flag),
            Value::String(text) if text == "true" => Some(true),
            Value::String(text) if text == "false" => Some(false),
            _ => None,
        }
    }

    /// The window `startTime` and `endTime` name (`getTimeRange`): the last `default_hours`
    /// when they name none, and at most `max_days` before its end. A date that is none is
    /// refused, never read as the default: that would answer another question than the one
    /// asked.
    pub(crate) fn time_range(
        &self,
        default_hours: i64,
        max_days: i64,
    ) -> Result<TimeRange, ToolError> {
        self.time_range_of("startTime", "endTime", default_hours, max_days)
    }

    /// [`Self::time_range`], of the arguments `start_key` and `end_key`. A refusal names them as
    /// `startTime` and `endTime`, as Node's does whatever the tool calls them.
    pub(crate) fn time_range_of(
        &self,
        start_key: &str,
        end_key: &str,
        default_hours: i64,
        max_days: i64,
    ) -> Result<TimeRange, ToolError> {
        let read = |key: &str, name: &str, example: &str| {
            self.string(key)
                .map(|text| {
                    parse_date(text).ok_or_else(|| {
                        ToolError::bad_data(format!(
                            "{name} \"{text}\" is not a valid ISO 8601 timestamp (e.g. {example})."
                        ))
                    })
                })
                .transpose()
        };
        let end = read(end_key, "endTime", "2024-01-31T14:00:00Z")?.unwrap_or(self.now);
        let start = read(start_key, "startTime", "2024-01-31T13:00:00Z")?
            .unwrap_or(end - Duration::hours(default_hours));
        if start >= end {
            return Err(ToolError::bad_data("startTime must be before endTime."));
        }
        Ok(TimeRange {
            start: start.max(end - Duration::days(max_days)),
            end,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn now() -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp_millis(1_767_225_600_000).unwrap_or_default()
    }

    fn arguments(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn strings_are_trimmed_and_anything_else_is_none() {
        let values = arguments(json!({"a": " x ", "b": "  ", "c": 5, "d": null}));
        let args = Args::new(&values, now());
        assert_eq!(args.string("a"), Some("x"));
        for key in ["b", "c", "d", "missing"] {
            assert_eq!(args.string(key), None, "{key}");
        }
        let values = arguments(json!({"a": ["Error", " ", 5, "Fatal"], "b": [" "], "c": "Error"}));
        let args = Args::new(&values, now());
        assert_eq!(
            args.strings("a"),
            Some(vec!["Error".to_owned(), "Fatal".to_owned()])
        );
        assert_eq!(args.strings("b"), None);
        assert_eq!(args.strings("c"), None);
    }

    #[test]
    fn a_number_is_held_to_its_bounds_and_read_from_text() {
        let values = arguments(json!({
            "a": 7.9, "b": "12", "c": "twelve", "d": 1000, "e": -3, "f": "", "g": true, "h": 1e300
        }));
        let args = Args::new(&values, now());
        for (key, wanted) in [
            ("a", 7),
            ("b", 12),
            ("c", 10),
            ("d", 25),
            ("e", 1),
            ("f", 10),
            ("g", 10),
            ("h", 25),
            ("missing", 10),
        ] {
            assert_eq!(args.number(key, 10, 1, 25), wanted, "{key}");
        }
        for (key, given) in [("a", true), ("b", true), ("c", false), ("f", false)] {
            assert_eq!(args.has_number(key), given, "{key}");
        }
    }

    #[test]
    fn a_flag_is_a_boolean_or_its_text() {
        let values = arguments(json!({"a": true, "b": "false", "c": "yes", "d": 1}));
        let args = Args::new(&values, now());
        assert_eq!(args.boolean("a"), Some(true));
        assert_eq!(args.boolean("b"), Some(false));
        assert_eq!(args.boolean("c"), None);
        assert_eq!(args.boolean("d"), None);
    }

    #[test]
    fn the_window_defaults_is_held_to_its_length_and_refuses_what_is_no_date() -> TestResult {
        let range = |value: Value| {
            let values = arguments(value);
            Args::new(&values, now()).time_range(24, 30)
        };
        let last_day = range(json!({})).map_err(|e| e.message)?;
        assert_eq!(last_day.end, now());
        assert_eq!(last_day.minutes(), 1440.0);
        let named = range(json!({"startTime": "2025-12-01T00:00:00Z", "endTime": "2025-12-02"}))
            .map_err(|e| e.message)?;
        assert_eq!(iso(named.start), "2025-12-01T00:00:00.000Z");
        assert_eq!(iso(named.end), "2025-12-02T00:00:00.000Z");
        // Longer than the longest: the last 30 days before its end.
        let long = range(json!({"startTime": "2025-01-01T00:00:00Z", "endTime": "2025-12-31"}))
            .map_err(|e| e.message)?;
        assert_eq!(iso(long.start), "2025-12-01T00:00:00.000Z");
        for (value, wanted) in [
            (
                json!({"startTime": "yesterday"}),
                "startTime \"yesterday\" is not a valid ISO 8601 timestamp (e.g. 2024-01-31T13:00:00Z).",
            ),
            (
                json!({"endTime": "soon"}),
                "endTime \"soon\" is not a valid ISO 8601 timestamp (e.g. 2024-01-31T14:00:00Z).",
            ),
            (
                json!({"startTime": "2025-12-02", "endTime": "2025-12-01"}),
                "startTime must be before endTime.",
            ),
        ] {
            let refused = range(value).err().ok_or("refused")?;
            assert_eq!(refused.message, wanted);
            assert_eq!(refused.refusal, None);
        }
        Ok(())
    }
}
