//! Prometheus sends a histogram as a counter for each of its buckets. A monitor reads a percentile
//! of one as the time its requests took, as a chart of the same metric does, and never as how many
//! requests there were. These counters, and the histograms of OpenTelemetry's SDKs, go on from the
//! start of a service: a monitor judges what was measured in its time.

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

/// How many seconds the requests of each bucket took.
const TOOK: [f64; 5] = [0.05, 0.3, 0.75, 1.5, 3.0];

/// What one scrape read of a pod: how many requests it had answered in the time of each bucket.
#[derive(Clone, Copy)]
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

    /// The same requests as the counters of a pod tell them that had answered 900 slow ones before:
    /// what a minute before says and what this scrape does.
    fn since_the_one_before(self) -> [Self; 2] {
        let before = Self {
            at: self.at - ChronoDuration::minutes(1),
            requests: [0, 0, 0, 0, 900],
            ..self
        };
        let mut now = self;
        now.requests[4] += 900;
        [before, now]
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
        let took = self.requests.into_iter().zip(TOOK);
        let sum: f64 = took.map(|(requests, took)| requests as f64 * took).sum();
        let histogram = json!({
            "name": metric,
            "metricPointType": "Histogram",
            "attributes": { "pod": self.pod },
            "count": self.requests.iter().sum::<i64>(),
            "sum": sum,
            "value": sum,
            "explicitBounds": [0.1, 0.5, 1.0, 2.0],
            "bucketCounts": self.requests,
        });
        self.row(project, service, histogram)
    }

    /// The same, with all requests since the service was started a month ago.
    fn as_total(&self, project: &Project, service: Uuid, metric: &str) -> Value {
        let mut row = self.as_one(project, service, metric);
        let started = project.now - ChronoDuration::weeks(4);
        row["aggregationTemporality"] = json!("Cumulative");
        row["startTimeUnixNano"] = json!(started.timestamp_nanos_opt());
        row["startTime"] = json!(started.format("%Y-%m-%d %H:%M:%S%.9f").to_string());
        row
    }
}

/// A condition on the figure a monitor reads.
fn is(value: f64) -> Value {
    json!({
        "checkOn": "Metric Value",
        "filterType": "Equal To",
        "value": value,
        "metricMonitorOptions": { "metricAlias": "a" }
    })
}

/// A step that reads a figure of a metric over the five minutes before a check.
fn figure_of(
    service: Uuid,
    metric: &str,
    aggregation: &str,
    group_by: &[&str],
) -> (&'static str, Value) {
    let (key, mut config) = averages_of(service, metric, group_by);
    config["metricViewConfig"]["queryConfigs"][0]["metricQueryData"]["filterData"]
        ["aggegationType"] = json!(aggregation);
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
        "http.client.request.duration",
    ];
    let mut rows = Vec::new();
    for scrape in &scrapes {
        for counters in scrape.since_the_one_before() {
            rows.extend(counters.as_buckets(&project, service, metrics[0]));
            rows.push(counters.as_total(&project, service, metrics[3]));
        }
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
            let step = figure_of(service, metric, percentile, &[]);
            let opened = project
                .incidents_of(monitor_type::METRICS, step, is(of_all))
                .await?;
            assert_eq!(opened, 1, "{case} is {of_all}");
            for (pod, value) in ["pod-a", "pod-b"].into_iter().zip(of_pods) {
                let step = figure_of(service, metric, percentile, &["pod"]);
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
    let metrics = [
        ["steady_seconds_bucket", "slower_seconds_bucket"],
        ["steady.duration", "slower.duration"],
    ];
    for (service_is, latest) in [usual, slow].into_iter().enumerate() {
        // A scrape before each hour, and one before the reading, say what the pod had by then.
        let weeks_before = [2, 1].into_iter().flat_map(|weeks| {
            (-1..12).map(move |number| {
                let at = hour - ChronoDuration::weeks(weeks) + ChronoDuration::minutes(5 * number);
                (at, if number % 2 == 0 { fast } else { usual })
            })
        });
        let now = [
            (reading - ChronoDuration::minutes(1), slow),
            (reading, latest),
        ];
        let mut scrape = Scrape {
            pod: "pod-a",
            at: hour,
            requests: [50_000, 0, 0, 0, 50_000],
        };
        for (at, answered) in weeks_before.chain(now) {
            scrape.at = at;
            for (requests, more) in scrape.requests.iter_mut().zip(answered) {
                *requests += more;
            }
            let [buckets, whole] = metrics.map(|metrics| metrics[service_is]);
            rows.extend(scrape.as_buckets(&project, service, buckets));
            rows.push(scrape.as_total(&project, service, whole));
        }
    }
    project.insert("MetricItemV3", &rows).await?;

    // A percentile of a histogram that is sent whole is compared with no weeks before.
    for ([steady, slower], aggregation) in metrics.into_iter().zip(["P95", "Avg"]) {
        for group_by in [&[][..], &["pod"][..]] {
            for (metric, filter_type, incidents) in [
                (steady, "Anomalous", 0),
                (slower, "Anomalously High", 1),
                (slower, "Anomalously Low", 0),
            ] {
                let step = figure_of(service, metric, aggregation, group_by);
                let condition = unusual("Metric Value", filter_type);
                let opened = project
                    .incidents_of(monitor_type::METRICS, step, condition)
                    .await?;
                let case = format!("{aggregation} of {metric} by {group_by:?}: {filter_type}");
                assert_eq!(opened, incidents, "{case}");
            }
        }
    }
    Ok(())
}

/// A service has answered a million requests at once since it was started a month ago. In the last
/// five minutes there were a hundred, and they took 3 seconds: that is what a monitor reads.
#[tokio::test]
async fn a_monitor_judges_the_requests_of_its_time() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let metric = "http.server.request.duration";
    let rows = [(6, [1_000_000, 0, 0, 0, 0]), (1, [1_000_000, 0, 0, 0, 100])].map(
        |(minutes_ago, requests)| {
            let scrape = Scrape {
                pod: "pod-a",
                at: project.now - ChronoDuration::minutes(minutes_ago),
                requests,
            };
            scrape.as_total(&project, service, metric)
        },
    );
    project.insert("MetricItemV3", &rows).await?;

    for (aggregation, value) in [
        ("Avg", 3.0),
        ("P50", 3.0),
        ("P95", 3.0),
        ("Count", 100.0),
        ("Sum", 300.0),
    ] {
        let step = figure_of(service, metric, aggregation, &[]);
        let opened = project
            .incidents_of(monitor_type::METRICS, step, is(value))
            .await?;
        assert_eq!(opened, 1, "{aggregation} is {value}");
    }
    Ok(())
}

/// A pod that nobody asked says that it answered 0 requests, and of no time that they took. So it
/// has none for a monitor either, and the shortest time of the service is that of the other pod.
#[tokio::test]
async fn a_pod_without_requests_has_no_response_time() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let metric = "http.server.request.duration";
    let rows = [("pod-a", [0, 0, 100, 0, 0]), ("pod-b", [0; 5])].map(|(pod, requests)| {
        let at = project.now - ChronoDuration::minutes(1);
        Scrape { pod, at, requests }.as_one(&project, service, metric)
    });
    project.insert("MetricItemV3", &rows).await?;

    for aggregation in ["Avg", "Min", "Max", "P95"] {
        for (group_by, value, times) in [
            (&[][..], 0.75, 1),
            (&["pod"][..], 0.75, 1),
            (&["pod"][..], 0.0, 0),
        ] {
            let step = figure_of(service, metric, aggregation, group_by);
            let opened = project
                .incidents_of(monitor_type::METRICS, step, is(value))
                .await?;
            assert_eq!(opened, times, "{aggregation} by {group_by:?} is {value}");
        }
    }
    Ok(())
}

/// A page measures a web vital once, and says it again with every export for as long as its tab is
/// open. In the average of five minutes a slow page counts as often as a fast one.
#[tokio::test]
async fn a_web_vital_counts_once_however_long_its_tab_stays_open() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let metric = "web_vital.lcp";
    let ago = |seconds: i64| project.now - ChronoDuration::seconds(seconds);
    let sent = |opened: i64, at: i64, measured: &[f64]| {
        let (opened, at) = (ago(opened), ago(at));
        let sum: f64 = measured.iter().sum();
        let mut row = project.row(
            service,
            "time",
            at,
            json!({
                "name": metric,
                "metricPointType": "Histogram",
                "aggregationTemporality": "Cumulative",
                "attributes": { "app.route": "/pay" },
                "count": measured.len(),
                "sum": sum,
                "value": sum,
            }),
        );
        row["timeUnixNano"] = json!(at.timestamp_nanos_opt());
        row["startTimeUnixNano"] = json!(opened.timestamp_nanos_opt());
        row["startTime"] = json!(opened.format("%Y-%m-%d %H:%M:%S%.9f").to_string());
        row
    };
    // Every half minute: one opened yesterday, one opened within the five minutes, and one in
    // which three pages were loaded one after the other.
    let yesterday = (0..20).map(|export| sent(86_400, 20 + 30 * export, &[9_000.0]));
    let slow = (0..7).map(|export| sent(270, 20 + 30 * export, &[4_000.0]));
    let fast = [
        sent(120, 80, &[1_000.0]),
        sent(120, 50, &[1_000.0; 2]),
        sent(120, 20, &[1_000.0; 3]),
    ];
    let rows: Vec<Value> = yesterday.chain(slow).chain(fast).collect();
    project.insert("MetricItemV3", &rows).await?;

    for (aggregation, value) in [("Avg", 1_750.0), ("Count", 4.0)] {
        let (key, mut config) = figure_of(service, metric, aggregation, &[]);
        // One value of all five minutes, not one a minute.
        config["aggregatesWholeWindow"] = json!(true);
        let step = (key, config);
        let opened = project
            .incidents_of(monitor_type::METRICS, step, is(value))
            .await?;
        assert_eq!(opened, 1, "{aggregation} is {value}");
    }
    Ok(())
}
