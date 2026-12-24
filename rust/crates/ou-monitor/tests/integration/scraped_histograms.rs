//! Prometheus sends a histogram as a counter for each of its buckets. A monitor reads a percentile
//! of one as the time its requests took, as a chart of the same metric does, and never as how many
//! requests there were.

use crate::anomalies::{averages_of, unusual, Project};
use chrono::{DateTime, Duration as ChronoDuration, Timelike, Utc};
use ou_db_ch::{
    AggregateRequest, AggregationInterval, AggregationType, MetricRollupRouter, MetricRoutingHints,
};
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// The bounds of the buckets in seconds. What took longer than the last is in one more.
const BOUNDS: [&str; 5] = ["0.1", "0.5", "1", "2", "+Inf"];

/// What one scrape read of a pod: how many requests it had answered in the time of each bucket.
struct Scrape<'a> {
    pod: &'a str,
    at: DateTime<Utc>,
    requests: [i64; 5],
}

impl Scrape<'_> {
    fn row(&self, project: &Project, service: Uuid, fields: Value) -> Value {
        let mut row = project.row(service, "time", self.at, fields);
        row["timeUnixNano"] = json!(self.at.timestamp_nanos_opt());
        row
    }

    /// As Prometheus sends it: a counter for each bucket, of all requests up to its bound. They
    /// come in no order, in requests of their own, so some are kept a little longer.
    fn as_buckets(&self, project: &Project, service: Uuid, metric: &str) -> Vec<Value> {
        let mut so_far = 0;
        let mut rows = Vec::new();
        for (number, (bound, requests)) in (0..).zip(BOUNDS.into_iter().zip(self.requests)) {
            so_far += requests;
            let attributes = match number % 2 {
                0 => json!({ "le": bound, "pod": self.pod }),
                _ => json!({ "pod": self.pod, "le": bound }),
            };
            let bucket = json!({
                "name": metric, "metricPointType": "Sum", "value": so_far, "attributes": attributes,
            });
            let mut row = self.row(project, service, bucket);
            let kept_until = self.at + ChronoDuration::days(30) + ChronoDuration::seconds(number);
            row["retentionDate"] = json!(kept_until.format("%Y-%m-%d %H:%M:%S").to_string());
            rows.insert(rows.len() / 2, row);
        }
        rows
    }

    /// As OpenTelemetry sends it, in one.
    fn as_one(&self, project: &Project, service: Uuid, metric: &str) -> Value {
        let histogram = json!({
            "name": metric,
            "metricPointType": "Histogram",
            "attributes": { "pod": self.pod },
            "count": self.requests.iter().sum::<i64>(),
            "sum": 40.0,
            "value": 40.0,
            "explicitBounds": [0.1, 0.5, 1.0, 2.0],
            "bucketCounts": self.requests,
        });
        self.row(project, service, histogram)
    }
}

/// A step that reads the percentile of a metric over the five minutes before a check.
fn percentile_of(
    service: Uuid,
    metric: &str,
    percentile: &str,
    group_by: &[&str],
) -> (&'static str, Value) {
    let (key, mut config) = averages_of(service, metric, group_by);
    config["metricViewConfig"]["queryConfigs"][0]["metricQueryData"]["filterData"]
        ["aggegationType"] = json!(percentile);
    (key, config)
}

/// The figures a chart of the metric shows for the last five minutes: the pod, when it draws a
/// line for each, and the value.
async fn on_the_chart(
    project: &Project,
    metric: &str,
    percentile: AggregationType,
    group_by: &[&str],
) -> Result<Vec<(String, f64)>, TestError> {
    let start = project.now - ChronoDuration::minutes(5);
    let moment = |at: DateTime<Utc>| json!({ "_type": "DateTime", "value": at.to_rfc3339() });
    let query = json!({
        "projectId": project.seeded.project_id.to_string(),
        "name": metric,
        "time": {
            "_type": "InBetween", "startValue": moment(start), "endValue": moment(project.now),
        },
    });
    let request = AggregateRequest {
        query: query.as_object().cloned().unwrap_or_default(),
        start_timestamp: start,
        end_timestamp: project.now,
        aggregation_type: percentile,
        aggregate_column_name: "value".to_owned(),
        aggregation_timestamp_column_name: "time".to_owned(),
        aggregation_interval: Some(AggregationInterval::Total),
        timezone: None,
        group_by: Vec::new(),
        group_by_attribute_keys: group_by.iter().map(ToString::to_string).collect(),
        include_sample_attributes: false,
        top_k: None,
        sort: Vec::new(),
        limit: 100,
        skip: 0,
    };
    let plan = MetricRollupRouter::new(project.clickhouse.database())
        .route_aggregate(&request, &MetricRoutingHints::default())?;
    let rows: Vec<Value> = project
        .clickhouse
        .query_statement_json_values(&plan.compiled.statement, &plan.compiled.settings)
        .await?;
    let mut figures: Vec<(String, f64)> = rows
        .iter()
        .map(|row| {
            let pod = row["attributes"]["pod"].as_str().unwrap_or_default();
            (pod.to_owned(), row["value"].as_f64().unwrap_or(f64::NAN))
        })
        .collect();
    figures.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(figures)
}

/// Two pods, one of them slow, whose requests are told by Prometheus and by OpenTelemetry, and one
/// that had none yet. A monitor, and the chart its form shows, read the same of both: for all of
/// them and for each pod that had any.
#[tokio::test]
async fn a_percentile_is_the_time_requests_took_as_on_the_chart() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let minute = project.now - ChronoDuration::minutes(2);
    let minute = minute.with_second(0).ok_or("a minute begins")?;
    let scrapes = [
        ("pod-a", 5, [70, 20, 6, 3, 1]),
        ("pod-b", 12, [10, 10, 60, 17, 3]),
        ("pod-c", 19, [0, 0, 0, 0, 0]),
    ]
    .map(|(pod, seconds, requests)| Scrape {
        pod,
        at: minute + ChronoDuration::seconds(seconds),
        requests,
    });
    let metrics = [
        "http_request_duration_seconds_bucket",
        "http.server.request.duration",
        // Sent whole, though its name is that of a bucket.
        "requests_by_time_bucket",
    ];
    let mut rows = Vec::new();
    for scrape in &scrapes {
        rows.extend(scrape.as_buckets(&project, service, metrics[0]));
        rows.push(scrape.as_one(&project, service, metrics[1]));
        rows.push(scrape.as_one(&project, service, metrics[2]));
    }
    project.insert("MetricItemV3", &rows).await?;

    for (percentile, on_chart, of_all, of_pods) in [
        ("P50", AggregationType::P50, 0.3, [0.05, 0.75]),
        ("P95", AggregationType::P95, 1.5, [0.75, 1.5]),
        ("P99", AggregationType::P99, 3.0, [1.5, 3.0]),
    ] {
        for metric in metrics {
            let case = format!("{percentile} of {metric}");
            let pods = ["pod-a", "pod-b"].map(str::to_owned);
            assert_eq!(
                on_the_chart(&project, metric, on_chart, &[]).await?,
                [(String::new(), of_all)],
                "{case}"
            );
            assert_eq!(
                on_the_chart(&project, metric, on_chart, &["pod"]).await?,
                pods.into_iter().zip(of_pods).collect::<Vec<_>>(),
                "{case} by pod"
            );
            let is = |value: f64| {
                json!({
                    "checkOn": "Metric Value",
                    "filterType": "Equal To",
                    "value": value,
                    "metricMonitorOptions": { "metricAlias": "a" }
                })
            };
            let step = percentile_of(service, metric, percentile, &[]);
            let opened = project
                .incidents_of(monitor_type::METRICS, step, is(of_all))
                .await?;
            assert_eq!(opened, 1, "{case} is {of_all}");
            for (pod, value) in ["pod-a", "pod-b"].into_iter().zip(of_pods) {
                let step = percentile_of(service, metric, percentile, &["pod"]);
                let monitor = project
                    .monitor(monitor_type::METRICS, step, is(value))
                    .await?;
                let judged = project.judge(monitor, project.now).await?;
                let opened: Vec<Value> = sqlx::query_scalar(
                    r#"SELECT "seriesLabels" FROM "Incident" WHERE "_id" = ANY($1)"#,
                )
                .bind(&judged.incidents_opened)
                .fetch_all(&project.pool)
                .await?;
                assert_eq!(
                    opened,
                    [json!({ "pod": pod })],
                    "{case} of {pod} is {value}"
                );
            }
        }
    }
    Ok(())
}

/// "Unusual for this hour" compares the time requests take with the time they took in the weeks
/// before. How many there were since the service started is another matter: it only grows.
#[tokio::test]
async fn an_unusual_percentile_is_told_by_the_time_of_the_weeks_before() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let reading = project.now - ChronoDuration::seconds(90);
    let hour = reading
        - ChronoDuration::minutes(i64::from(reading.minute()))
        - ChronoDuration::seconds(i64::from(reading.second()));
    // Of a hundred requests, by the time they took: P95 is 0.3, 0.75 and 3 seconds.
    let (fast, usual, slow) = ([90, 8, 2, 0, 0], [90, 4, 6, 0, 0], [50, 0, 0, 0, 50]);
    let mut rows = Vec::new();
    let mut scrape = |metric: &str, at: DateTime<Utc>, hundreds: i64, requests: [i64; 5]| {
        let scrape = Scrape {
            pod: "pod-a",
            at,
            requests: requests.map(|requests| requests * hundreds),
        };
        rows.extend(scrape.as_buckets(&project, service, metric));
    };
    let metrics = ["steady_seconds_bucket", "slower_seconds_bucket"];
    for metric in metrics {
        for (weeks, number) in [2, 1]
            .into_iter()
            .flat_map(|weeks| (0..12).map(move |number| (weeks, number)))
        {
            let at = hour - ChronoDuration::weeks(weeks) + ChronoDuration::minutes(5 * number);
            let requests = if number % 2 == 0 { fast } else { usual };
            scrape(metric, at, 1_000 * (3 - weeks) + number, requests);
        }
    }
    scrape(metrics[0], reading, 50_000, usual);
    scrape(metrics[1], reading, 50_000, slow);
    project.insert("MetricItemV3", &rows).await?;

    for group_by in [&[][..], &["pod"][..]] {
        for (metric, filter_type, incidents) in [
            (metrics[0], "Anomalous", 0),
            (metrics[1], "Anomalously High", 1),
            (metrics[1], "Anomalously Low", 0),
        ] {
            let step = percentile_of(service, metric, "P95", group_by);
            let condition = unusual("Metric Value", filter_type);
            let opened = project
                .incidents_of(monitor_type::METRICS, step, condition)
                .await?;
            assert_eq!(opened, incidents, "{metric} by {group_by:?}: {filter_type}");
        }
    }
    Ok(())
}
