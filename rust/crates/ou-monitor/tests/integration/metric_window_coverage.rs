//! Whether the data of a metric monitor covers the window its criteria is judged over, and
//! whether it is fresh: a first bad reading is no "all values over the last 15 minutes", and the
//! healthy average of a host that stopped reporting is no average. The answer in each row is the
//! one Node's `MetricMonitorCriteria` gives for the same check.

use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_monitor::criteria::{judge_step_async, AsyncJudgeContext, JudgedMonitor};
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::history::CriteriaInEffect;
use serde_json::{json, Map, Value};
use uuid::Uuid;

const CRITERIA_ID: &str = "33333333-3333-4333-8333-333333333333";

/// The series of a monitor without a group-by: the whole of it.
pub(super) const WHOLE: &str = "";

/// One check of a metric monitor whose values are all 90, against "Greater Than 50".
#[derive(Clone)]
struct Check {
    monitor_type: &'static str,
    window_minutes: i64,
    aggregation: &'static str,
    /// The data points of each series, by query: the minutes after the window's start their time
    /// buckets begin at.
    series: Vec<(&'static str, Vec<Vec<i64>>)>,
    /// When the data of each query arrived, for every series.
    arrivals: Vec<Value>,
    options: Value,
    filter: Value,
    data_complete_from_minute: Option<i64>,
    /// The series the criteria has an alert open for.
    in_effect: Vec<&'static str>,
}

impl Check {
    /// A monitor without a group-by, whose data points begin at `minutes`.
    fn of(minutes: impl IntoIterator<Item = i64>) -> Self {
        Self::of_series([(WHOLE, minutes.into_iter().collect())])
    }

    /// A monitor that groups its data, with the data points of each series.
    fn of_series(series: impl IntoIterator<Item = (&'static str, Vec<i64>)>) -> Self {
        Self {
            monitor_type: monitor_type::KUBERNETES,
            window_minutes: 15,
            aggregation: "All Values",
            series: series
                .into_iter()
                .map(|(fingerprint, minutes)| (fingerprint, vec![minutes]))
                .collect(),
            arrivals: Vec::new(),
            options: json!({}),
            filter: json!({ "filterType": "Greater Than", "value": 50 }),
            data_complete_from_minute: None,
            in_effect: Vec::new(),
        }
    }

    fn metrics(self) -> Self {
        Self {
            monitor_type: monitor_type::METRICS,
            ..self
        }
    }

    fn average(self) -> Self {
        Self {
            aggregation: "Average",
            ..self
        }
    }

    fn over_minutes(self, window_minutes: i64) -> Self {
        Self {
            window_minutes,
            ..self
        }
    }

    /// The same data points of a second query, `b`, for every series.
    fn and_query_b(mut self, minutes: impl IntoIterator<Item = i64>) -> Self {
        let minutes: Vec<i64> = minutes.into_iter().collect();
        for (_, queries) in &mut self.series {
            queries.push(minutes.clone());
        }
        self
    }

    fn with_options(self, options: Value) -> Self {
        Self { options, ..self }
    }

    fn with_filter(self, filter: Value) -> Self {
        Self { filter, ..self }
    }

    /// The data of query `a` last arrived this long before the window's end.
    fn arrived(self, minutes_ago: f64, every_minutes: Option<f64>) -> Self {
        let ms = |minutes: f64| minutes * 60_000.0;
        let arrival = json!({
            "sinceNewestArrivalMs": ms(minutes_ago),
            "lagMs": 0,
            "arrivalIntervalMs": every_minutes.map(ms),
        });
        Self {
            arrivals: vec![arrival],
            ..self
        }
    }

    fn complete_from(self, minute: i64) -> Self {
        Self {
            data_complete_from_minute: Some(minute),
            ..self
        }
    }

    fn in_effect_for(self, series: &[&'static str]) -> Self {
        Self {
            in_effect: series.to_vec(),
            ..self
        }
    }

    fn start(&self) -> DateTime<Utc> {
        window_end() - Duration::minutes(self.window_minutes)
    }

    fn response(&self) -> Value {
        let at = |minute: i64| (self.start() + Duration::minutes(minute)).to_rfc3339();
        let results = |queries: &[Vec<i64>]| -> Value {
            queries
                .iter()
                .map(|minutes| {
                    let points = minutes
                        .iter()
                        .map(|minute| json!({ "timestamp": at(*minute), "value": 90 }));
                    json!({ "data": points.collect::<Vec<_>>() })
                })
                .collect()
        };
        let is_grouped = self
            .series
            .iter()
            .any(|(fingerprint, _)| *fingerprint != WHOLE);
        let queries = self.series.iter().map(|(_, queries)| queries.len()).max();
        let query_configs: Vec<Value> = ["a", "b"]
            .iter()
            .take(queries.unwrap_or(1))
            .map(|alias| {
                let group_by = if is_grouped {
                    json!(["host.name"])
                } else {
                    json!([])
                };
                json!({
                    "metricAliasData": { "metricVariable": alias },
                    "metricQueryData": {
                        "filterData": { "metricName": alias, "aggegationType": "Avg" },
                        "groupByAttributeKeys": group_by,
                    },
                })
            })
            .collect();
        let first = self.series.first().map(|(_, queries)| results(queries));
        let mut response = json!({
            "projectId": Uuid::nil(),
            "monitorId": Uuid::nil(),
            "startAndEndDate": {
                "startValue": self.start().to_rfc3339(),
                "endValue": window_end().to_rfc3339(),
            },
            "metricViewConfig": { "queryConfigs": query_configs, "formulaConfigs": [] },
            "metricResult": first.unwrap_or_else(|| json!([])),
        });
        if let Some(minute) = self.data_complete_from_minute {
            response["dataCompleteFrom"] = json!(at(minute));
        }
        if is_grouped {
            response["seriesBreakdown"] = self
                .series
                .iter()
                .map(|(fingerprint, queries)| {
                    let mut series = json!({
                        "fingerprint": fingerprint,
                        "labels": { "host.name": fingerprint },
                        "aggregatedResults": results(queries),
                    });
                    if !self.arrivals.is_empty() {
                        series["arrivals"] = json!(self.arrivals);
                    }
                    series
                })
                .collect();
        } else if !self.arrivals.is_empty() {
            response["metricResultArrivals"] = json!(self.arrivals);
        }
        response
    }

    fn filter(&self) -> Value {
        let mut options = json!({
            "metricAlias": "a",
            "metricAggregationType": self.aggregation,
        });
        merge(&mut options, &self.options);
        let mut filter = json!({ "checkOn": "Metric Value", "metricMonitorOptions": options });
        merge(&mut filter, &self.filter);
        filter
    }

    /// The series the criteria matches, in their order.
    async fn matches(&self) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let (whole, series): (Vec<&str>, Vec<&str>) =
            self.in_effect.iter().partition(|series| **series == WHOLE);
        let in_effect = CriteriaInEffect::from_open_with_series(
            None,
            whole.iter().map(|_| CRITERIA_ID.to_string()),
            series
                .iter()
                .map(|series| (CRITERIA_ID.to_string(), (*series).to_string())),
        );
        matched_series(
            self.monitor_type,
            self.filter(),
            &self.response(),
            &in_effect,
        )
        .await
    }
}

/// The series that a criteria with one filter matches, in their order.
pub(super) async fn matched_series(
    monitor_type: &str,
    filter: Value,
    response: &Value,
    in_effect: &CriteriaInEffect,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let step = json!({
        "id": "44444444-4444-4444-8444-444444444444",
        "monitorCriteria": { "value": { "monitorCriteriaInstanceArray": [{ "value": {
            "id": CRITERIA_ID,
            "filterCondition": "All",
            "filters": [filter],
            "createAlerts": true,
            "alerts": [{ "title": "High" }],
        } }] } },
    });
    let context = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type,
            now: window_end(),
        },
        project_id: Uuid::nil(),
        monitor_id: Uuid::nil(),
        probe_id: None,
        monitoring_interval: None,
        monitor_steps: &Value::Null,
        keep_response_content: false,
        series_reader: None,
        criteria_in_effect: Some(in_effect),
        receiving_coverage: None,
    };
    let empty = Map::new();
    let step = step.as_object().unwrap_or(&empty);
    let (verdict, _) = judge_step_async(&context, step, response).await?;
    if verdict.per_series_mode {
        let series = verdict.series_matches.into_iter();
        return Ok(series.map(|series| series.fingerprint).collect());
    }
    Ok(verdict
        .first_met
        .map(|_| WHOLE.to_string())
        .into_iter()
        .collect())
}

pub(super) fn window_end() -> DateTime<Utc> {
    Utc.timestamp_opt(1_772_540_100, 0)
        .single()
        .unwrap_or_default()
}

fn merge(into: &mut Value, from: &Value) {
    for (key, value) in from.as_object().into_iter().flatten() {
        into[key] = value.clone();
    }
}

async fn assert_matches(
    rows: Vec<(&str, Check, &[&str])>,
) -> Result<(), Box<dyn std::error::Error>> {
    for (what, check, expected) in rows {
        assert_eq!(check.matches().await?, expected, "{what}");
    }
    Ok(())
}

/// A monitor without a group-by, on one of OneUptime's own collectors: what each window of data
/// says to "All Values" and to "Average".
#[tokio::test]
async fn a_window_is_judged_once_its_data_covers_it() -> Result<(), Box<dyn std::error::Error>> {
    let but = |missing: &[i64]| {
        let minutes = (0..15).filter(|minute| !missing.contains(minute));
        minutes.collect::<Vec<_>>()
    };
    let rows: Vec<(&str, Vec<i64>, bool, bool)> = vec![
        // what the window holds, its data points, "All Values", "Average"
        ("no data", vec![], false, false),
        ("a data point every minute", but(&[]), true, true),
        (
            "a collector that reads every five minutes",
            vec![1, 6, 11],
            true,
            true,
        ),
        ("a monitor created a minute ago", vec![14], false, true),
        (
            "a monitor created two minutes ago",
            vec![13, 14],
            false,
            true,
        ),
        (
            "a monitor created eight minutes ago",
            (7..15).collect(),
            false,
            true,
        ),
        ("one data point, of a slower collector", vec![5], true, true),
        (
            "one data point, in the first minute: it stopped",
            vec![0],
            false,
            false,
        ),
        (
            "the first data point one minute late",
            but(&[0]),
            true,
            true,
        ),
        (
            "the first data point two minutes late",
            but(&[0, 1]),
            false,
            true,
        ),
        ("one data point missing", but(&[7]), true, true),
        ("two missing in a row", but(&[7, 8]), false, true),
        ("the last one missing", but(&[14]), true, true),
        ("stopped two minutes ago", but(&[13, 14]), false, false),
        ("stopped ten minutes ago", (0..5).collect(), false, false),
    ];
    for (what, minutes, all_values, average) in rows {
        let check = Check::of(minutes);
        assert_eq!(
            !check.matches().await?.is_empty(),
            all_values,
            "All Values: {what}"
        );
        let average_of = check.average().matches().await?;
        assert_eq!(!average_of.is_empty(), average, "Average: {what}");
    }
    // The other aggregations speak for the values that arrived.
    for aggregation in ["Any Value", "Sum", "Maximum Value", "Minimum Value"] {
        let created_now = Check {
            aggregation,
            ..Check::of([14])
        };
        assert_eq!(created_now.matches().await?, [WHOLE], "{aggregation}");
        let stopped = Check {
            aggregation,
            ..Check::of([0, 1])
        };
        assert_eq!(stopped.matches().await?, [WHOLE], "{aggregation}");
    }
    Ok(())
}

/// A series with too few data points of its own is judged by how often the monitor's series
/// report, or the query the criteria names for it.
#[tokio::test]
async fn a_series_is_judged_by_how_often_its_monitor_reports(
) -> Result<(), Box<dyn std::error::Error>> {
    let every_minute = || (0..15).collect::<Vec<i64>>();
    let cadence = json!({ "cadenceMetricAlias": "b" });
    assert_matches(vec![
        (
            "one data point beside a host that reports every minute: it stopped",
            Check::of_series([("host-1", every_minute()), ("host-2", vec![5])]),
            &["host-1"],
        ),
        (
            "one data point each: the collector reads less often than the window is long",
            Check::of_series([("host-1", vec![4]), ("host-2", vec![6])]),
            &["host-1", "host-2"],
        ),
        (
            "a host that only just appeared",
            Check::of_series([("host-1", every_minute()), ("host-2", vec![13, 14])]),
            &["host-1"],
        ),
        (
            "its average is judged from its first data points",
            Check::of_series([("host-1", every_minute()), ("host-2", vec![13, 14])]).average(),
            &["host-1", "host-2"],
        ),
        (
            "two data points that straddle a hole, by the other host's beat",
            Check::of_series([("host-1", every_minute()), ("host-2", vec![2, 13])]),
            &["host-1"],
        ),
        (
            "two data points of a collector that reads every five minutes",
            Check::of([2, 7]).over_minutes(10),
            &[WHOLE],
        ),
        (
            "one data point, while the query named for its cadence reports every minute",
            Check::of([5])
                .and_query_b(every_minute())
                .with_options(cadence.clone()),
            &[],
        ),
        (
            "an unrelated query that reports every minute says nothing of this one",
            Check::of([5]).and_query_b(every_minute()),
            &[WHOLE],
        ),
        (
            "the query named for its cadence is as slow",
            Check::of([5]).and_query_b([5]).with_options(cadence),
            &[WHOLE],
        ),
    ])
    .await
}

/// A Metrics monitor reads any metric, and some sources deliver theirs minutes late by design:
/// a series has stopped when its data stopped before the others' did, or stopped arriving.
#[tokio::test]
async fn late_data_is_fresh_while_it_keeps_arriving() -> Result<(), Box<dyn std::error::Error>> {
    let late = || (0..8).collect::<Vec<i64>>();
    assert_matches(vec![
        (
            "a collector of OneUptime's own that is seven minutes behind",
            Check::of(late()),
            &[],
        ),
        (
            "a source that is seven minutes late",
            Check::of(late()).metrics(),
            &[WHOLE],
        ),
        (
            "its average",
            Check::of(late()).metrics().average(),
            &[WHOLE],
        ),
        (
            "every series is as late",
            Check::of_series([("host-1", late()), ("host-2", late())]).metrics(),
            &["host-1", "host-2"],
        ),
        (
            "one stopped while the other went on",
            Check::of_series([("host-1", late()), ("host-2", (0..15).collect())]).metrics(),
            &["host-2"],
        ),
        (
            "its data arrived a minute ago",
            Check::of(late()).arrived(1.0, None),
            &[WHOLE],
        ),
        (
            "nothing arrived for four minutes, though no series is newer",
            Check::of(late()).metrics().arrived(4.0, None),
            &[],
        ),
        (
            "nothing for four minutes from a source that delivers every five",
            Check::of(late()).metrics().arrived(4.0, Some(5.0)),
            &[WHOLE],
        ),
        (
            "nothing for eight minutes from a source that delivers every five",
            Check::of(late()).metrics().arrived(8.0, Some(5.0)),
            &[],
        ),
    ])
    .await
}

/// Only the first match waits for its window: a series the criteria has an alert open for is
/// judged on its values, so a short gap in its data neither resolves nor reopens the alert.
#[tokio::test]
async fn a_series_with_an_open_alert_does_not_wait_again() -> Result<(), Box<dyn std::error::Error>>
{
    let with_a_hole = || vec![0, 1, 2, 3, 4, 10, 11, 12, 13, 14];
    let hosts = || Check::of_series([("host-1", with_a_hole()), ("host-2", with_a_hole())]);
    assert_matches(vec![
        ("a hole, with nothing open", Check::of(with_a_hole()), &[]),
        (
            "a hole, with its alert open",
            Check::of(with_a_hole()).in_effect_for(&[WHOLE]),
            &[WHOLE],
        ),
        ("neither host has an alert open", hosts(), &[]),
        ("one has", hosts().in_effect_for(&["host-2"]), &["host-2"]),
        (
            "an alert for the whole monitor is of neither",
            hosts().in_effect_for(&[WHOLE]),
            &[],
        ),
        (
            "data that stopped, with its alert open",
            Check::of(0..5).average().in_effect_for(&[WHOLE]),
            &[WHOLE],
        ),
    ])
    .await
}

/// A read cut at its row limit is whole from its oldest row on, and judged from there.
#[tokio::test]
async fn a_cut_read_covers_the_window_it_holds() -> Result<(), Box<dyn std::error::Error>> {
    assert_matches(vec![
        ("the first six minutes are missing", Check::of(6..15), &[]),
        (
            "they were cut off",
            Check::of(6..15).complete_from(6),
            &[WHOLE],
        ),
        (
            "and three more are missing",
            Check::of(9..15).complete_from(6),
            &[],
        ),
    ])
    .await
}

/// What a window without data comes to, by the criteria's If No Data setting.
#[tokio::test]
async fn no_data_is_judged_by_its_setting() -> Result<(), Box<dyn std::error::Error>> {
    let no_data = |policy: Value, filter: Value| {
        Check::of([])
            .with_options(json!({ "onNoDataPolicy": policy }))
            .with_filter(filter)
    };
    let above = json!({ "filterType": "Greater Than", "value": 50 });
    let below = json!({ "filterType": "Less Than", "value": 50 });
    let without_threshold = json!({ "filterType": "Less Than", "value": null });
    let anomaly = json!({ "filterType": "Anomalously High" });
    assert_matches(vec![
        ("not set", no_data(Value::Null, below.clone()), &[]),
        ("Ignore", no_data(json!("Ignore"), below.clone()), &[]),
        (
            "Trigger",
            no_data(json!("Trigger"), above.clone()),
            &[WHOLE],
        ),
        (
            "Treat As Zero, below 50",
            no_data(json!("Treat As Zero"), below),
            &[WHOLE],
        ),
        (
            "Treat As Zero, above 50",
            no_data(json!("Treat As Zero"), above),
            &[],
        ),
        (
            "Trigger, without a threshold",
            no_data(json!("Trigger"), without_threshold),
            &[],
        ),
        (
            "Trigger, on an anomaly",
            no_data(json!("Trigger"), anomaly.clone()),
            &[WHOLE],
        ),
        (
            "Treat As Zero, on an anomaly",
            no_data(json!("Treat As Zero"), anomaly),
            &[],
        ),
        (
            "Is Empty",
            no_data(
                Value::Null,
                json!({ "filterType": "Is Empty", "value": null }),
            ),
            &[WHOLE],
        ),
        (
            "Is Not Empty",
            no_data(
                json!("Trigger"),
                json!({ "filterType": "Is Not Empty", "value": null }),
            ),
            &[],
        ),
    ])
    .await
}
