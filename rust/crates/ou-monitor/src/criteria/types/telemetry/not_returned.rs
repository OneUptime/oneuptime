//! The times at which the PromQL expression of a check did not return a series although the
//! series' data was there: a comparison in it did not hold then, for example. Such a series does
//! not meet "every value of the window", as such a time ends the `for:` of a Prometheus rule. A
//! time without data is none of them: the data may be late, or come seldom.

use super::*;
use crate::criteria::format_series_label_summary;
use serde::{Deserialize, Serialize};

/// The field of a series' result that tells of them, when there are any.
pub(crate) const NOT_RETURNED: &str = "notReturned";

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NotReturned {
    /// The last of them.
    pub(crate) last_at: DateTime<Utc>,
    /// How many there are in the window.
    pub(crate) times: usize,
}

/// Why the series that `response` is about does not meet "every value of the window", although
/// every value it has meets the condition: when there were such times.
pub(super) fn why_not_returned(response: &Value, slot: usize) -> Option<String> {
    let result = array_at(response, "metricResult").get(slot)?;
    let found: NotReturned = serde_json::from_value(result.get(NOT_RETURNED)?.clone()).ok()?;
    let labels = response.get("seriesLabels").and_then(Value::as_object);
    let name = labels.map(format_series_label_summary).unwrap_or_default();
    let series = if name.is_empty() {
        "anything".to_string()
    } else {
        format!("the series {name}")
    };
    let earlier = match found.times.saturating_sub(1) {
        0 => String::new(),
        1 => ", nor at one earlier time in the window".to_string(),
        earlier => format!(", nor at {earlier} earlier times in the window"),
    };
    let at = found.last_at.format("%Y-%m-%d %H:%M:%S");
    Some(format!(
        "The expression did not return {series} at {at} UTC{earlier}, although its data was there."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The times a check evaluates its expression at over three minutes.
    const TIMES: [&str; 3] = [
        "2026-12-25T10:00:07Z",
        "2026-12-25T10:01:07Z",
        "2026-12-25T10:02:07Z",
    ];

    /// The check of a series that is 5 at the last `values` of them, and was not returned at some
    /// of the others.
    fn check(labels: Value, values: usize, not_returned: Value) -> Value {
        let times = &TIMES[TIMES.len() - values..];
        let points = times
            .iter()
            .map(|time| json!({ "timestamp": time, "value": 5 }));
        let mut result = json!({ "data": points.collect::<Vec<Value>>() });
        if !not_returned.is_null() {
            result[NOT_RETURNED] = not_returned;
        }
        json!({
            "metricViewConfig": {
                "queryConfigs": [{ "metricAliasData": { "metricVariable": "promql" } }],
            },
            "metricResult": [result],
            "seriesLabels": labels,
            "startAndEndDate": {
                "startValue": "2026-12-25T09:59:07Z", "endValue": "2026-12-25T10:02:07Z",
            },
        })
    }

    /// What a condition on the window makes of it: that it is above `limit`.
    fn judged(check: &Value, window: &str, limit: u32, is_in_effect: bool) -> CheckJudgement {
        let filter = json!({
            "checkOn": "Metric Value", "filterType": "Greater Than", "value": limit,
            "metricMonitorOptions": { "metricAggregationType": window },
        });
        let filter = filter.as_object().cloned().unwrap_or_default();
        judge_metric_filter(monitor_type::METRICS, check, &filter, is_in_effect)
    }

    #[test]
    fn a_series_that_was_not_returned_although_its_data_was_there_does_not_meet_every_value() {
        for (labels, values, last_at, times, told) in [
            (
                json!({ "host": "web-1", "job": "api" }),
                2,
                TIMES[0],
                1,
                "The expression did not return the series host=web-1, job=api at 2026-12-25 \
                 10:00:07 UTC, although its data was there.",
            ),
            // Its values alone would not cover the window either.
            (
                json!({ "host": "web-1" }),
                1,
                TIMES[1],
                2,
                "The expression did not return the series host=web-1 at 2026-12-25 10:01:07 UTC, \
                 nor at one earlier time in the window, although its data was there.",
            ),
            (
                json!({}),
                1,
                TIMES[1],
                13,
                "The expression did not return anything at 2026-12-25 10:01:07 UTC, nor at 12 \
                 earlier times in the window, although its data was there.",
            ),
        ] {
            let check = check(labels, values, json!({ "lastAt": last_at, "times": times }));
            for is_in_effect in [false, true] {
                let expected = CheckJudgement::not_met(told.to_string());
                assert_eq!(judged(&check, "All Values", 1, is_in_effect), expected);
            }
            // A value that does not meet the condition is reason enough.
            let expected = CheckJudgement::not_met(String::new());
            assert_eq!(judged(&check, "All Values", 9, false), expected);
            // These ask for one value, or make one of those that are there.
            for window in ["Any Value", "Minimum Value"] {
                assert!(judged(&check, window, 1, false).is_met, "{window}");
            }
        }
    }

    #[test]
    fn a_series_whose_data_was_missing_is_judged_by_the_values_it_has() {
        for (values, is_in_effect, is_met) in [
            (3, false, true),
            // They do not cover the window, so the first match waits.
            (2, false, false),
            (2, true, true),
        ] {
            let check = check(json!({ "host": "web-1" }), values, Value::Null);
            let judged = judged(&check, "All Values", 1, is_in_effect);
            assert_eq!(judged.is_met, is_met, "{values} values, {is_in_effect}");
        }
    }
}
