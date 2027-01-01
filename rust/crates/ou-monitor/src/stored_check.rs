//! What is kept of a check: in the log and the status timeline of its monitor, and on the
//! incidents and alerts it opens and resolves (Node's `MonitorStoredCheck`, #9189, #10108).
//!
//! The check of a monitor that is split into thousands of series is dozens of megabytes of JSON.
//! A record about one series keeps that series, not the whole fleet once more. What is about all
//! of them keeps 256 KB, the series the evaluation acted on before the others, and says how many
//! there were.

mod json_budget;
mod of_series;
mod summary;

pub(crate) use summary::fit_summary;

use crate::criteria::SILENT_SERIES;
use crate::evaluation_summary::MonitorEvaluationSummary;
use crate::evidence_redaction::{redact_json, to_stored_check, without_screenshots};
use crate::incoming_request::to_storable_json;
use crate::packed_series::{
    fingerprint_of, has_data, size_unpacked, unpacked, with_series_unpacked, METRIC_SERIES,
};
use json_budget::{fit, size_within, Texts};
use of_series::check_of_series;
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::collections::HashSet;

/// The most that is kept of a check, in bytes of its JSON (`STORED_CHECK_MAX_SIZE_IN_BYTES`).
const MOST_KEPT: usize = 256 * 1024;

/// How much of it is read to hide its secrets: never a whole fleet.
const MOST_READ: usize = 4 * MOST_KEPT;

/// Room for the note that a check was cut.
const ROOM_FOR_THE_NOTE: usize = 64;

/// Set on a check that was cut to fit (`EVIDENCE_TRUNCATED_FIELD`).
const IS_CUT: &str = "isEvidenceTruncated";

/// How many series a check had when not all of them are kept (`LOGGED_SERIES_FIELD`).
const COUNT_OF_SERIES: &str = "loggedSeries";

/// The data points of a metric check, query by query.
const METRIC_RESULTS: &str = "metricResult";

/// The lists of a check with one entry for each series or group it was split into. A check that
/// lists the series that should have reported and did not has no others.
const SERIES_LISTS: [&str; 4] = [
    SILENT_SERIES,
    METRIC_SERIES,
    "groupBreakdown",
    "resolvedGroups",
];

/// A check that something is to keep a copy of.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CheckToKeep<'a> {
    pub(crate) check: &'a Value,
    pub(crate) monitor_type: &'a str,
    /// Where the monitor looks, as it was set: with the names of its secrets, not their values.
    pub(crate) configured_destination: Option<&'a str>,
    pub(crate) keeps_response_content: bool,
    /// What the evaluation of the check found, and what it has done so far.
    pub(crate) summary: Option<&'a MonitorEvaluationSummary>,
}

impl CheckToKeep<'_> {
    /// The copy for what is about `series`, or about the monitor as a whole and then with the
    /// series in `first` before the others (`toStoredCheck`): its secrets are hidden, and it is no
    /// longer than anybody reads.
    pub(crate) fn copy_for(&self, series: Option<&str>, first: &HashSet<&str>) -> Value {
        let own = series.and_then(|series| check_of_series(self.check, series));
        let summary = self.summary.map(|summary| match series {
            Some(series) if own.is_some() => Cow::Owned(summary.kept_with(Some(series))),
            _ => Cow::Borrowed(summary),
        });
        let mut check = own.map_or_else(|| with_fewer_series(self.check, first), Cow::Owned);
        // No copy has them, so a check is not too long because of them.
        if let Some(without) = without_screenshots(&check) {
            check = Cow::Owned(without);
        }
        let mut is_cut = false;
        if size_within(&check, MOST_READ).is_none() {
            let part = fit(check.into_owned(), MOST_READ, Texts::Whole, &mut is_cut);
            check = Cow::Owned(part.unwrap_or_default());
        }
        let mut copy = to_stored_check(
            &check,
            Some(self.monitor_type),
            self.configured_destination,
            self.keeps_response_content,
            false,
        );
        if let (Some(fields), Some(summary)) = (copy.as_object_mut(), summary) {
            let summary = redact_json(&summary.to_json_value());
            fields.insert("evaluationSummary".to_string(), summary);
        }
        let room = MOST_KEPT - ROOM_FOR_THE_NOTE;
        let mut copy = fit(copy, room, Texts::Cut, &mut is_cut).unwrap_or_default();
        if let Some(fields) = copy.as_object_mut().filter(|_| is_cut) {
            fields.insert(IS_CUT.to_string(), json!(true));
        }
        to_storable_json(&copy)
    }
}

/// The check with as many of its series as are kept of one, those in `first` before the others
/// (`boundSeries`).
pub(crate) fn with_fewer_series<'a>(check: &'a Value, first: &HashSet<&str>) -> Cow<'a, Value> {
    series_within(check, first, MOST_KEPT).map_or_else(|| with_series_unpacked(check), Cow::Owned)
}

/// Whether the series of a check alone are more than is kept of one: nobody reads the results of
/// all of them then.
pub(crate) fn has_more_than_is_kept(series: &[Value]) -> bool {
    size_of_list(series, MOST_KEPT).is_none()
}

/// How many bytes the JSON of a list has, its series unpacked, when those are at most `limit`.
fn size_of_list(list: &[Value], limit: usize) -> Option<usize> {
    let mut size = "[]".len() + list.len().saturating_sub(1);
    for entry in list {
        size += size_of_entry(entry, limit.checked_sub(size)?)?;
    }
    (size <= limit).then_some(size)
}

fn size_of_entry(entry: &Value, limit: usize) -> Option<usize> {
    match size_unpacked(entry) {
        Some(size) => (size <= limit).then_some(size),
        None => size_within(entry, limit),
    }
}

/// The check with the series that fit into `most` bytes, and how many it had. `None` when all of
/// them do. The data points of a metric check are those of its series once more, so the two have
/// half of the room each.
fn series_within(check: &Value, first: &HashSet<&str>, most: usize) -> Option<Value> {
    let fields = check.as_object()?;
    let list = |name: &str| fields.get(name).and_then(Value::as_array);
    let results = list(METRIC_SERIES).and_then(|_| list(METRIC_RESULTS));
    let lists = SERIES_LISTS.map(|name| (name, list(name)));
    let mut room = most;
    let mut of_series = lists.iter().filter_map(|(_, list)| *list).chain(results);
    let is_small = of_series.all(|list| {
        let size = size_of_list(list, room);
        room -= size.unwrap_or_default();
        size.is_some()
    });
    if is_small {
        return None;
    }

    let is_bounded = |name: &str| {
        (name == METRIC_RESULTS && results.is_some())
            || lists
                .iter()
                .any(|(bounded, list)| *bounded == name && list.is_some())
    };
    let others = fields.iter().filter(|(name, _)| !is_bounded(name));
    let mut bounded: Map<String, Value> = others
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let mut room = if results.is_some() { most / 2 } else { most };
    for (name, list) in lists {
        let Some(list) = list else {
            continue;
        };
        let (acted_on, others): (Vec<&Value>, Vec<&Value>) = list
            .iter()
            .filter(|entry| entry.is_object() || size_unpacked(entry).is_some())
            .partition(|entry| fingerprint_of(entry).is_some_and(|one| first.contains(one)));
        // The brackets of the list, less the comma its last entry goes without.
        room = room.saturating_sub(1);
        let mut kept = Vec::new();
        for entry in acted_on.into_iter().chain(others) {
            // The entry and the comma after it.
            let size = size_of_entry(entry, room).map(|size| size + 1);
            let Some(left) = size.and_then(|size| room.checked_sub(size)) else {
                break;
            };
            room = left;
            kept.push(unpacked(entry).into_owned());
        }
        if !bounded.contains_key(COUNT_OF_SERIES) {
            let is_of_metrics = [METRIC_SERIES, SILENT_SERIES].contains(&name);
            let with_data = list
                .iter()
                .filter(|entry| !is_of_metrics || has_data(entry));
            let count = json!({
                "seriesInEvaluation": list.len(),
                "seriesWithDataInEvaluation": with_data.count(),
                "seriesKept": kept.len(),
            });
            bounded.insert(COUNT_OF_SERIES.to_string(), count);
        }
        if let Some(results) = results.filter(|_| name == METRIC_SERIES) {
            let results = results_of(&kept, results);
            bounded.insert(METRIC_RESULTS.to_string(), Value::Array(results));
        }
        bounded.insert(name.to_string(), Value::Array(kept));
    }
    bounded.insert(IS_CUT.to_string(), json!(true));
    Some(Value::Object(bounded))
}

/// The result of each query and formula with the data points of these series alone.
fn results_of(series: &[Value], results: &[Value]) -> Vec<Value> {
    let result_of = |(place, result): (usize, &Value)| {
        let own = series.iter().filter_map(|series| {
            let result = series.get("aggregatedResults")?.get(place)?;
            result.get("data")?.as_array()
        });
        let points: Vec<Value> = own.flatten().cloned().collect();
        let fields = result.as_object().into_iter().flatten();
        let mut result: Map<String, Value> = fields
            .filter(|(name, _)| *name != "data")
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        result.insert("data".to_string(), Value::Array(points));
        Value::Object(result)
    };
    results.iter().enumerate().map(result_of).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evaluation_summary::{MonitorEvaluationEvent, MonitorEvaluationEventType};
    use crate::packed_series::packed;
    use chrono::{DateTime, Utc};

    /// The fingerprint of a series, as long as a real one is.
    fn series(number: usize) -> String {
        format!("{number:016}")
    }

    /// A check of `count` series with two queries. Every tenth series has no data.
    fn fleet(count: usize) -> Value {
        let points_of = |number: usize, query: usize| match number % 10 {
            9 => Vec::new(),
            _ => vec![json!({ "value": number * 10 + query })],
        };
        let entry = |number: usize| {
            json!({
                "fingerprint": series(number),
                "labels": { "host": format!("host-{number}") },
                "aggregatedResults": [
                    { "alias": "a", "data": points_of(number, 0) },
                    { "alias": "b", "data": points_of(number, 1) },
                ],
            })
        };
        let result = |query: usize, alias: &str| {
            let points: Vec<Value> = (0..count).flat_map(|one| points_of(one, query)).collect();
            json!({ "alias": alias, "data": points, "unit": "ms" })
        };
        json!({
            "monitorId": "m",
            "evaluatedAt": "2026-11-17T10:00:00.000Z",
            "metricResult": [result(0, "a"), result(1, "b")],
            "seriesBreakdown": (0..count).map(entry).collect::<Vec<Value>>(),
        })
    }

    fn fingerprints(list: &Value) -> Vec<&str> {
        let entries = list.as_array().into_iter().flatten();
        entries
            .filter_map(|one| one["fingerprint"].as_str())
            .collect()
    }

    fn keep(check: &Value) -> CheckToKeep<'_> {
        CheckToKeep {
            check,
            monitor_type: "Metrics",
            configured_destination: None,
            keeps_response_content: true,
            summary: None,
        }
    }

    #[test]
    fn a_check_is_kept_whole_when_its_series_fit() {
        let none = HashSet::new();
        for check in [
            fleet(50),
            json!({ "seriesBreakdown": [], "metricResult": [] }),
            // Not of a check that is split into series.
            json!({ "metricResult": vec!["x".repeat(100); 10_000] }),
            json!("text"),
            Value::Null,
        ] {
            assert_eq!(with_fewer_series(&check, &none).as_ref(), &check);
        }
    }

    #[test]
    fn a_large_fleet_keeps_the_series_that_were_acted_on_before_the_others() {
        let check = fleet(3000);
        let (last, silent) = (series(2998), series(1999));
        let first = HashSet::from([last.as_str(), silent.as_str()]);
        let kept = with_fewer_series(&check, &first);
        let size = kept.to_string().len();
        assert!(size <= MOST_KEPT, "{size}");
        assert!(size > MOST_KEPT / 2, "{size}");

        let list = fingerprints(&kept["seriesBreakdown"]);
        assert_eq!(
            list[..4],
            [silent, last, series(0), series(1)],
            "in their own order, and then the others in theirs"
        );
        assert_eq!(
            kept["loggedSeries"],
            json!({
                "seriesInEvaluation": 3000,
                "seriesWithDataInEvaluation": 2700,
                "seriesKept": list.len(),
            })
        );
        assert_eq!(kept["isEvidenceTruncated"], true);
        assert_eq!(kept["evaluatedAt"], check["evaluatedAt"]);
        // The points are those of these series, query by query.
        for (query, alias) in ["a", "b"].into_iter().enumerate() {
            let result = &kept["metricResult"][query];
            assert_eq!(
                (&result["alias"], &result["unit"]),
                (&json!(alias), &json!("ms"))
            );
            let points = result["data"].as_array().map_or(&[][..], Vec::as_slice);
            assert_eq!(points[0]["value"], 29_980 + query);
            assert_eq!(points[1]["value"], query);
            let silent = list.iter().filter(|one| one.ends_with('9')).count();
            assert_eq!(points.len(), list.len() - silent);
        }
    }

    /// What is kept does not show how a check carried its series: as text, and without the data
    /// points of all of them together once nobody is shown them.
    #[test]
    fn a_check_with_packed_series_leaves_the_same_copies() {
        let (own, silent) = (series(3), series(19));
        for (count, has_more) in [(50, false), (1_000, false), (3_000, true)] {
            let check = fleet(count);
            let mut carried = check.clone();
            let entries = carried["seriesBreakdown"].as_array_mut();
            for entry in entries.into_iter().flatten() {
                *entry = packed(entry.take());
            }
            let entries = carried["seriesBreakdown"].as_array();
            let has_more_than_kept = entries.map(|entries| has_more_than_is_kept(entries));
            assert_eq!(has_more_than_kept, Some(has_more), "{count}");
            if has_more {
                for query in [0, 1] {
                    carried["metricResult"][query]["data"] = json!([]);
                }
            }
            assert_ne!(carried, check);

            let first = HashSet::from([own.as_str(), silent.as_str()]);
            assert_eq!(
                with_fewer_series(&carried, &first),
                with_fewer_series(&check, &first),
                "{count}"
            );
            for about in [
                None,
                Some(own.as_str()),
                Some(silent.as_str()),
                Some("gone"),
            ] {
                let copies = [&carried, &check].map(|check| keep(check).copy_for(about, &first));
                assert_eq!(copies[0], copies[1], "{count} {about:?}");
            }
        }
    }

    #[test]
    fn a_check_of_many_groups_or_of_hosts_that_are_silent_is_as_short() {
        let group = |number: usize| json!({ "fingerprint": series(number), "labels": { "host": "h".repeat(200) } });
        let groups: Vec<Value> = (0..5000).map(group).collect();
        let last = series(4999);
        let first = HashSet::from([last.as_str()]);
        for (name, with_data) in [("groupBreakdown", 5000), (SILENT_SERIES, 0)] {
            let mut check = json!({ name: groups, "logCount": 7 });
            if name == SILENT_SERIES {
                check["seriesBreakdown"] = json!([]);
                check["metricResult"] = json!([{ "alias": "a", "data": [] }]);
            }
            let kept = with_fewer_series(&check, &first);
            // The list alone: what else the check says is not cut here.
            let size = kept[name].to_string().len();
            assert!(size <= MOST_KEPT && size > MOST_KEPT / 3, "{size}");
            assert_eq!(fingerprints(&kept[name])[0], last);
            assert_eq!(kept["loggedSeries"]["seriesInEvaluation"], 5000);
            assert_eq!(
                kept["loggedSeries"]["seriesWithDataInEvaluation"],
                with_data
            );
            assert_eq!(kept["logCount"], 7);

            // The record of one of them has that one.
            let own = keep(&check).copy_for(Some(&last), &HashSet::new());
            assert_eq!(fingerprints(&own[name]), [last.as_str()]);
            assert_eq!(own["evidenceScope"]["seriesInEvaluation"], 5000);
            assert_eq!(own.get("isEvidenceTruncated"), None);
        }
    }

    #[test]
    fn a_copy_says_of_each_run_that_had_screenshots_that_they_were_left_out() {
        for size in [10, 2 * MOST_READ] {
            let check = json!({
                "isOnline": true,
                "syntheticMonitorResponse": [
                    { "scriptError": "No button", "screenshots": { "page": "a".repeat(size) } },
                    { "logMessages": ["ok"], "screenshots": {} },
                ],
            });
            let copy = CheckToKeep {
                monitor_type: "Synthetic Monitor",
                ..keep(&check)
            };
            assert_eq!(
                copy.copy_for(None, &HashSet::new()),
                json!({
                    "isOnline": true,
                    "syntheticMonitorResponse": [
                        { "scriptError": "No button", "areScreenshotsOmitted": true },
                        { "logMessages": ["ok"], "screenshots": {} },
                    ],
                }),
                "{size}"
            );
        }
    }

    #[test]
    fn a_copy_tells_what_became_of_its_own_series_and_hides_secrets() {
        let at = DateTime::<Utc>::UNIX_EPOCH;
        let (own, other) = (series(1), series(2));
        let mut summary = MonitorEvaluationSummary::new(at);
        for (about, message) in [
            (None, "The answer was \"Bearer abcdefgh12345678\"."),
            (Some(&own), "Its own incident."),
            (Some(&other), "The incident of another series."),
        ] {
            let kind = MonitorEvaluationEventType::IncidentCreated;
            summary.push_event(MonitorEvaluationEvent {
                series_fingerprint: about.cloned(),
                ..MonitorEvaluationEvent::new(kind, "Incident created", message, at)
            });
        }
        let check = fleet(3);
        let of_check = CheckToKeep {
            summary: Some(&summary),
            ..keep(&check)
        };
        for (series, told) in [(Some(own.as_str()), 2), (None, 3)] {
            let copy = of_check.copy_for(series, &HashSet::new());
            let events = copy["evaluationSummary"]["events"].as_array();
            assert_eq!(events.map(Vec::len), Some(told));
            let text = copy.to_string();
            assert!(text.contains("The answer was "), "{text}");
            assert!(!text.contains("abcdefgh12345678"), "{text}");
        }
    }

    #[test]
    fn a_copy_is_never_past_the_limit_and_says_when_it_was_cut() {
        let none = HashSet::new();
        let small = json!({ "responseCode": 500, "responseBody": "no" });
        assert_eq!(keep(&small).copy_for(None, &none), small);

        // Past what is read of it, so that it is cut before its secrets are hidden and after.
        let secret = "Bearer abcdefgh12345678";
        let large = json!({
            "responseCode": 500,
            "responseHeaders": { "authorization": secret },
            "responseBody": "a".repeat(400 * 1024),
            "rows": vec![format!("{} {secret}", "x".repeat(500)); 4000],
        });
        let kept = keep(&large).copy_for(None, &none);
        let text = kept.to_string();
        assert!(text.len() <= MOST_KEPT, "{}", text.len());
        assert!(text.len() > MOST_KEPT / 2, "{}", text.len());
        assert!(!text.contains("abcdefgh12345678"));
        assert_eq!(kept["responseCode"], 500);
        assert_eq!(kept["isEvidenceTruncated"], true);
        assert!(kept["rows"].as_array().is_some_and(|rows| rows.len() > 100));

        // A fleet is cut to its series, and not cut again.
        let kept = keep(&fleet(3000)).copy_for(None, &none);
        assert!(kept.to_string().len() <= MOST_KEPT);
        let count = kept["seriesBreakdown"].as_array().map(Vec::len);
        assert_eq!(
            kept["loggedSeries"]["seriesKept"].as_u64(),
            count.map(|count| count as u64)
        );
    }
}
