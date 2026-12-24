//! What the record of one series keeps of a check that was split into many (Node's
//! `MonitorStoredCheck.scopeToSeries`, #9189): its own series, not the whole fleet once more on
//! every record.

use super::*;

/// The lists of a check with one entry for each series or group it was split into.
const SERIES_LISTS: [&str; 3] = ["seriesBreakdown", "groupBreakdown", "resolvedGroups"];

/// The list of a metric check: each entry has the series' own data points.
const METRIC_SERIES: &str = "seriesBreakdown";

/// The check as the record of `series` keeps it: of each list the entry of that series, of the
/// data points its own, and which series of how many it is. `None` for a check that is not split
/// into series, which every record keeps whole.
pub(super) fn check_of_series(check: &Value, series: &str) -> Option<Value> {
    let check = check.as_object()?;
    let list = |name: &str| check.get(name).and_then(Value::as_array);
    let in_evaluation = SERIES_LISTS.iter().find_map(|name| list(name))?.len();
    let entry_of = |name: &str| {
        let mut entries = list(name).into_iter().flatten();
        entries.find(|entry| entry.get("fingerprint").and_then(Value::as_str) == Some(series))
    };
    let is_metric = list(METRIC_SERIES).is_some();
    // A series that no longer reports has no entry: nothing of the others is kept for it.
    let own = |field: &str| {
        let own = entry_of(METRIC_SERIES).and_then(|entry| entry.get(field));
        own.filter(|own| own.is_array()).cloned()
    };
    let mut kept = Map::new();
    for (key, value) in check {
        let value = match key.as_str() {
            name if SERIES_LISTS.contains(&name) && value.is_array() => {
                Some(Value::Array(entry_of(name).into_iter().cloned().collect()))
            }
            "metricResult" if is_metric && value.is_array() => {
                Some(own("aggregatedResults").unwrap_or_else(|| json!([])))
            }
            "metricResultArrivals" if is_metric => own("arrivals"),
            _ => Some(value.clone()),
        };
        kept.extend(value.map(|value| (key.clone(), value)));
    }
    kept.insert(
        "evidenceScope".to_string(),
        json!({ "seriesFingerprint": series, "seriesInEvaluation": in_evaluation }),
    );
    Some(Value::Object(kept))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_record_of_a_series_keeps_that_series_of_the_check() {
        let check = json!({
            "monitorId": "m",
            "metricResult": [{ "alias": "a", "data": [{ "value": 1 }, { "value": 2 }] }],
            "metricResultArrivals": [{ "count": 2 }],
            "seriesBreakdown": [
                {
                    "fingerprint": "fp-1",
                    "labels": { "host": "one" },
                    "aggregatedResults": [{ "alias": "a", "data": [{ "value": 1 }] }],
                    "arrivals": [{ "count": 1 }],
                },
                {
                    "fingerprint": "fp-2",
                    "labels": { "host": "two" },
                    "aggregatedResults": [{ "alias": "a", "data": [{ "value": 2 }] }],
                },
            ],
        });
        assert_eq!(
            check_of_series(&check, "fp-1"),
            Some(json!({
                "monitorId": "m",
                "metricResult": [{ "alias": "a", "data": [{ "value": 1 }] }],
                "metricResultArrivals": [{ "count": 1 }],
                "seriesBreakdown": [check["seriesBreakdown"][0]],
                "evidenceScope": { "seriesFingerprint": "fp-1", "seriesInEvaluation": 2 },
            }))
        );
        // Its own arrivals are not known: the ones of all series are not its.
        assert_eq!(
            check_of_series(&check, "fp-2"),
            Some(json!({
                "monitorId": "m",
                "metricResult": [{ "alias": "a", "data": [{ "value": 2 }] }],
                "seriesBreakdown": [check["seriesBreakdown"][1]],
                "evidenceScope": { "seriesFingerprint": "fp-2", "seriesInEvaluation": 2 },
            }))
        );
        assert_eq!(
            check_of_series(&check, "stopped reporting"),
            Some(json!({
                "monitorId": "m",
                "metricResult": [],
                "seriesBreakdown": [],
                "evidenceScope": {
                    "seriesFingerprint": "stopped reporting",
                    "seriesInEvaluation": 2,
                },
            }))
        );
    }

    #[test]
    fn the_record_of_a_group_keeps_that_group_of_the_check() {
        let check = json!({
            "logCount": 30,
            "metricResult": "not a metric check's",
            "groupBreakdown": [
                { "fingerprint": "fp-1", "count": 10 },
                { "fingerprint": "fp-2", "count": 20 },
            ],
            "resolvedGroups": [{ "fingerprint": "fp-3" }],
        });
        assert_eq!(
            check_of_series(&check, "fp-2"),
            Some(json!({
                "logCount": 30,
                "metricResult": "not a metric check's",
                "groupBreakdown": [{ "fingerprint": "fp-2", "count": 20 }],
                "resolvedGroups": [],
                "evidenceScope": { "seriesFingerprint": "fp-2", "seriesInEvaluation": 2 },
            }))
        );
    }

    #[test]
    fn a_check_that_is_not_split_into_series_is_kept_whole() {
        for check in [
            json!({ "responseCode": 500, "metricResult": [{ "data": [] }] }),
            json!({ "seriesBreakdown": null }),
            json!("text"),
            Value::Null,
        ] {
            assert_eq!(check_of_series(&check, "fp-1"), None, "{check}");
        }
    }
}
