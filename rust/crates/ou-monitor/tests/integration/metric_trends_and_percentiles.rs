//! How far ahead a forecast looks and which percentile of its window a metric criteria reads. The
//! answers are those of Node's `MetricMonitorCriteria` to the same checks.

use crate::metric_window_coverage::{matched_series, window_end, WHOLE};
use chrono::Duration;
use ou_monitor::history::CriteriaInEffect;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Deserialize)]
struct Answers {
    /// The values of a series, one for each point of its window; `None` where none arrived.
    data: BTreeMap<String, Vec<Option<f64>>>,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    case: String,
    monitor_type: String,
    every_minutes: i32,
    /// The data of each series.
    series: BTreeMap<String, String>,
    filter: Value,
    /// The series that Node's criteria is met for.
    met: Vec<String>,
}

impl Case {
    fn response(&self, data: &BTreeMap<String, Vec<Option<f64>>>) -> Value {
        let every = Duration::minutes(i64::from(self.every_minutes));
        let values_of = |name: &String| data.get(name).map(Vec::as_slice).unwrap_or_default();
        let points = self.series.values().map(|name| values_of(name).len());
        let start = window_end() - every * points.max().unwrap_or(0) as i32;
        let results = |name: &String| {
            let mut at = start;
            let mut points = Vec::new();
            for value in values_of(name) {
                if let Some(value) = value {
                    points.push(json!({ "timestamp": at.to_rfc3339(), "value": value }));
                }
                at += every;
            }
            json!([{ "data": points }])
        };
        let is_grouped = !self.series.contains_key(WHOLE);
        let group_by: &[&str] = if is_grouped { &["host.name"] } else { &[] };
        let mut response = json!({
            "projectId": Uuid::nil(),
            "monitorId": Uuid::nil(),
            "startAndEndDate": {
                "startValue": start.to_rfc3339(),
                "endValue": window_end().to_rfc3339(),
            },
            "metricViewConfig": {
                "queryConfigs": [{
                    "metricAliasData": { "metricVariable": "a" },
                    "metricQueryData": {
                        "filterData": { "metricName": "disk.used", "aggegationType": "Avg" },
                        "groupByAttributeKeys": group_by,
                    },
                }],
                "formulaConfigs": [],
            },
            "metricResult": self.series.values().next().map(results),
        });
        if is_grouped {
            let series = self.series.iter().map(|(fingerprint, name)| {
                json!({
                    "fingerprint": fingerprint,
                    "labels": { "host.name": fingerprint },
                    "aggregatedResults": results(name),
                })
            });
            response["seriesBreakdown"] = series.collect();
        }
        response
    }
}

/// Seven days ahead unless the criteria says otherwise with a number of hours, and the 95th
/// percentile unless it names one between 0 and 100: a page a week early is what the criteria was
/// made for, and one a day early is not.
#[tokio::test]
async fn forecasts_and_percentiles_are_judged_as_node_judges_them(
) -> Result<(), Box<dyn std::error::Error>> {
    let answers: Answers =
        serde_json::from_str(include_str!("../fixtures/node_trends_and_percentiles.json"))?;
    let nothing_open = CriteriaInEffect::default();
    for case in &answers.cases {
        let response = case.response(&answers.data);
        let filter = case.filter.clone();
        let met = matched_series(&case.monitor_type, filter, &response, &nothing_open).await?;
        assert_eq!(met, case.met, "{}", case.case);
    }
    assert!(answers.cases.len() > 50, "{}", answers.cases.len());
    Ok(())
}
