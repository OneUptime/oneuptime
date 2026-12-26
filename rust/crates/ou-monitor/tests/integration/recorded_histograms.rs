//! A recording rule writes a metric of its own out of another one, every minute. Of a histogram, an
//! exponential histogram and a summary it records what a metrics monitor reads of the same metric:
//! how long requests took and how many there were, not how long all of them took together.

use crate::anomalies::Project;
use chrono::{DateTime, Duration as ChronoDuration, DurationRound, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_monitor::infra_scoping::{build_distribution_metric_sql, ch_quote, ch_ts};
use ou_workers::catalog::{find_job_spec, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::telemetry::TelemetryExecutor;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

const AGGREGATIONS: [&str; 10] = [
    "Sum", "Avg", "Count", "Min", "Max", "P50", "P75", "P90", "P95", "P99",
];
const HISTOGRAM: &str = "http.server.request.duration";
const EXPONENTIAL: &str = "db.client.operation.duration";
const SUMMARY: &str = "rpc.latency";
/// Prometheus sends a histogram as a counter for each of its buckets.
const BUCKETS: &str = "http_request_duration_seconds_bucket";

/// The number of a minute, of all pods or of the one it names.
type Figure = (i64, String, f64);

/// What two pods sent of each metric in one minute. In the next one the second of them only said
/// that its histogram had ended.
fn sent(project: &Project, minute: DateTime<Utc>) -> Vec<Value> {
    let service = Uuid::new_v4();
    let row = |metric: &str, pod: &str, seconds: i64, fields: Value| {
        let at = minute + ChronoDuration::seconds(seconds);
        let mut row = project.row(service, "time", at, fields);
        row["name"] = json!(metric);
        row["timeUnixNano"] = json!(at.timestamp_nanos_opt());
        if row["value"].is_null() {
            // As it is stored: the value of such a data point is the sum of its measurements.
            row["value"] = row["sum"].clone();
        }
        if row["attributes"].is_null() {
            row["attributes"] = json!({ "pod": pod });
        }
        row
    };
    let mut rows = vec![
        row(
            HISTOGRAM,
            "pod-b",
            72,
            json!({ "metricPointType": "Histogram" }),
        ),
        row(
            EXPONENTIAL,
            "pod-a",
            5,
            json!({
                "metricPointType": "ExponentialHistogram", "count": 100, "sum": 160.0,
                "min": 1.1, "max": 3.9, "scale": 0, "zeroCount": 0,
                "positiveOffset": 0, "positiveBucketCounts": [90, 10],
            }),
        ),
        row(
            EXPONENTIAL,
            "pod-b",
            12,
            json!({
                "metricPointType": "ExponentialHistogram", "count": 300, "sum": 900.0,
                "min": 1.5, "max": 7.5, "scale": 0, "zeroCount": 0,
                "positiveOffset": 1, "positiveBucketCounts": [200, 100],
            }),
        ),
        row(
            SUMMARY,
            "pod-a",
            5,
            json!({
                "metricPointType": "Summary", "count": 10, "sum": 15.0,
                "summaryQuantiles": [0.5, 0.99], "summaryValues": [1.0, 4.0],
            }),
        ),
        row(
            SUMMARY,
            "pod-b",
            12,
            json!({
                "metricPointType": "Summary", "count": 30, "sum": 105.0,
                "summaryQuantiles": [0.5, 0.99], "summaryValues": [3.0, 9.0],
            }),
        ),
    ];
    for (pod, seconds, requests, sum, min, max) in [
        ("pod-a", 5, [70_i64, 20, 6, 3, 1], 20.0, 0.01, 2.5),
        ("pod-b", 12, [10, 10, 60, 17, 3], 90.0, 0.05, 4.0),
    ] {
        let histogram = json!({
            "metricPointType": "Histogram", "count": requests.iter().sum::<i64>(), "sum": sum,
            "min": min, "max": max,
            "explicitBounds": [0.1, 0.5, 1.0, 2.0], "bucketCounts": requests,
        });
        rows.push(row(HISTOGRAM, pod, seconds, histogram));
        let mut so_far = 0;
        for (bound, requests) in ["0.1", "0.5", "1", "2", "+Inf"].into_iter().zip(requests) {
            so_far += requests;
            let bucket = json!({
                "metricPointType": "Sum", "value": so_far,
                "attributes": { "pod": pod, "le": bound },
            });
            rows.push(row(BUCKETS, pod, seconds, bucket));
        }
    }
    rows
}

/// The name of the metric that the rule of an aggregation writes, for all pods or for each.
fn output_of(metric: &str, aggregation: &str, group_by: &[String]) -> String {
    let grouped = if group_by.is_empty() { "" } else { ".by.pod" };
    format!("{metric}.{aggregation}{grouped}").to_lowercase()
}

/// A rule that has computed all minutes before `from`.
async fn add_rule(
    project: &Project,
    metric: &str,
    aggregation: &str,
    group_by: &[String],
    from: DateTime<Utc>,
) -> TestResult {
    let mut definition = json!({
        "expression": "A",
        "sources": [{ "alias": "A", "metricName": metric, "aggregationType": aggregation }],
    });
    if let Some(attribute) = group_by.first() {
        definition["groupByAttribute"] = json!(attribute);
    }
    sqlx::query(
        r#"INSERT INTO "MetricRecordingRule"
           (version, "projectId", name, "outputMetricName", definition, "computedUntil")
           VALUES (1, $1, $2, $2, $3, $4)"#,
    )
    .bind(project.seeded.project_id)
    .bind(output_of(metric, aggregation, group_by))
    .bind(definition)
    .bind(from)
    .execute(&project.pool)
    .await?;
    Ok(())
}

/// The job that computes the rules of metrics, as a worker runs it every minute.
async fn compute_rules(project: &Project) -> TestResult {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(project.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let cache = Arc::new(LocalCacheBackend::new(100));
    let deps = ExecutorDeps::new(project.pool.clone(), Arc::new(service), cache)
        .with_clickhouse(project.clickhouse.clone());
    let job = "Metrics:ComputeRecordingRules";
    let spec = find_job_spec(job, false).ok_or("the catalog has the job")?;
    let run = WorkerJobContext::new(job, spec.queue, json!({}), JobDeadline::none());
    TelemetryExecutor::new(deps).execute(spec, &run).await?;
    Ok(())
}

/// What a statement answers as `minute`, `pod` and `figure`.
async fn figures(project: &Project, statement: &str) -> Result<Vec<Figure>, TestError> {
    let rows: Vec<Value> = project.clickhouse.query_json_rows(statement).await?;
    let mut figures = Vec::new();
    for row in rows {
        let minute: i64 = row["minute"].as_str().ok_or("a minute")?.parse()?;
        let pod = row["pod"].as_str().ok_or("a pod")?.to_owned();
        let figure = row["figure"].as_f64().ok_or("a number")?;
        figures.push((minute, pod, rounded(figure)));
    }
    Ok(figures)
}

/// Without the last digits, which depend on the order in which numbers are added.
fn rounded(figure: f64) -> f64 {
    (figure * 1e9).round() / 1e9
}

/// What the rule of an aggregation recorded.
async fn recorded(
    project: &Project,
    output: &str,
    first: DateTime<Utc>,
) -> Result<Vec<Figure>, TestError> {
    let statement = format!(
        "SELECT toString(intDiv(toUnixTimestamp(time) - {}, 60)) AS minute, \
         attributes['pod'] AS pod, toFloat64(value) AS figure FROM MetricItemV3 \
         WHERE projectId = {} AND name = {} ORDER BY time, pod",
        first.timestamp(),
        ch_quote(&project.seeded.project_id.to_string()),
        ch_quote(output),
    );
    figures(project, &statement).await
}

/// What a metrics monitor reads of the metric in the minute that begins at `first`.
async fn read_by_a_monitor(
    project: &Project,
    metric: &str,
    aggregation: &str,
    group_by: &[String],
    first: DateTime<Utc>,
) -> Result<Vec<Figure>, TestError> {
    let rows = [
        format!(
            "projectId = {}",
            ch_quote(&project.seeded.project_id.to_string())
        ),
        format!("name = {}", ch_quote(metric)),
        format!("time >= {}", ch_ts(first)),
        format!("time < {}", ch_ts(first + ChronoDuration::minutes(1))),
    ];
    let read = build_distribution_metric_sql(
        metric,
        &rows,
        Some(aggregation),
        group_by,
        Some(60),
        project.now,
    );
    let pod = if group_by.is_empty() { "''" } else { "g_0" };
    let statement = format!(
        "SELECT toString(intDiv(bucketMs - {}, 60000)) AS minute, {pod} AS pod, \
         toFloat64(aggVal) AS figure FROM ({read}) ORDER BY bucketMs, pod",
        first.timestamp_millis(),
    );
    figures(project, &statement).await
}

#[tokio::test]
async fn a_rule_records_of_a_histogram_what_a_monitor_reads() -> TestResult {
    let Some(project) = Project::with_tables(&["MetricItemV3"]).await? else {
        return Ok(());
    };
    let first =
        project.now.duration_trunc(ChronoDuration::minutes(1))? - ChronoDuration::minutes(5);
    project
        .insert("MetricItemV3", &sent(&project, first))
        .await?;
    let groupings = [Vec::new(), vec!["pod".to_owned()]];
    for metric in [HISTOGRAM, EXPONENTIAL, SUMMARY, BUCKETS] {
        for aggregation in AGGREGATIONS {
            for group_by in &groupings {
                add_rule(&project, metric, aggregation, group_by, first).await?;
            }
        }
    }
    compute_rules(&project).await?;

    for metric in [HISTOGRAM, EXPONENTIAL, SUMMARY, BUCKETS] {
        for aggregation in AGGREGATIONS {
            for group_by in &groupings {
                let output = output_of(metric, aggregation, group_by);
                let mut written = recorded(&project, &output, first).await?;
                written.retain(|(minute, _, _)| *minute == 0);
                let read =
                    read_by_a_monitor(&project, metric, aggregation, group_by, first).await?;
                assert_eq!(read.len(), 1 + group_by.len(), "{output}");
                assert_eq!(written, read, "{output}");
            }
        }
    }
    // The figures themselves. Each bucket of the exponential histogram ends at twice its start, so
    // the second and the third begin at 2 and 4.
    let (second, third) = (rounded(8_f64.sqrt()), rounded(32_f64.sqrt()));
    for (metric, figures) in [
        (HISTOGRAM, [110.0, 0.55, 200.0, 0.01, 4.0, 0.3, 1.5]),
        (EXPONENTIAL, [1060.0, 2.65, 400.0, 1.1, 7.5, second, third]),
        (SUMMARY, [120.0, 3.0, 40.0, 1.5, 3.5, 1.0, 9.0]),
        // All but a percentile is that of the counters.
        (BUCKETS, [762.0, 76.2, 10.0, 10.0, 100.0, 0.3, 1.5]),
    ] {
        for (aggregation, figure) in ["Sum", "Avg", "Count", "Min", "Max", "P50", "P95"]
            .into_iter()
            .zip(figures)
        {
            let output = output_of(metric, aggregation, &[]);
            let written = recorded(&project, &output, first).await?;
            assert_eq!(
                written.first(),
                Some(&(0, String::new(), figure)),
                "{output}"
            );
        }
    }
    // A minute in which a histogram only ended has no measurement, and so no average of any.
    for aggregation in AGGREGATIONS {
        let output = output_of(HISTOGRAM, aggregation, &groupings[1]);
        let mut written = recorded(&project, &output, first).await?;
        written.retain(|(minute, _, _)| *minute == 1);
        let expected = match aggregation {
            "Count" => vec![(1, "pod-b".to_owned(), 0.0)],
            _ => Vec::new(),
        };
        assert_eq!(written, expected, "{output}");
    }
    Ok(())
}
