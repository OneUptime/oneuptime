//! What a statement calls its results, on a real ClickHouse server (`OU_TEST_CLICKHOUSE_URL`;
//! skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`). ClickHouse reads a name in `WHERE`
//! as the result's when a column has it too: a count named `count` could not count the metrics,
//! and a chart that named its buckets `time` held its window to the buckets' starts.

use crate::common::{ndjson, owner_headers, send_json, telemetry_row, HeaderCallers};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OPENED: &str = "2026-05-14T10:00:00Z";

fn router(clickhouse: &ClickHouseClient) -> Router {
    analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse.clone(),
        Arc::new(HeaderCallers),
    )))
}

/// A row of telemetry, `minute` minutes after `OPENED`, with `more` of its columns.
fn row(minute: i64, more: Value) -> Result<Value, chrono::ParseError> {
    let at = OPENED.parse::<DateTime<Utc>>()? + Duration::minutes(minute);
    Ok(telemetry_row(at, more))
}

async fn ask(
    router: &Router,
    path: &str,
    body: Option<Value>,
) -> Result<Value, Box<dyn std::error::Error>> {
    let asked = format!("{path} {body:?}");
    let (status, answer) = send_json(router, Method::POST, path, &owner_headers(), body).await?;
    assert_eq!(status, StatusCode::OK, "{asked}: {answer}");
    Ok(serde_json::from_str(&answer)?)
}

/// The metric table has a `count` column, and each of its reads leaves out the rows that hold
/// neither a value nor a count: a series' end, not a reading.
#[tokio::test]
async fn metrics_are_counted_with_and_without_a_filter() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let rows = [
        row(0, json!({ "name": "cpu", "value": 1.0 }))?,
        row(1, json!({ "name": "cpu", "value": 0.0 }))?,
        row(2, json!({ "name": "cpu" }))?,
        row(
            3,
            json!({ "name": "cpu", "value": 1.0, "retentionDate": "2020-01-01 00:00:00" }),
        )?,
        row(
            4,
            json!({ "name": "cpu", "value": 1.0, "projectId": "44444444-4444-4444-4444-444444444444" }),
        )?,
        row(0, json!({ "name": "memory", "value": 5.0 }))?,
        row(
            0,
            json!({ "name": "latency", "metricPointType": "Histogram", "count": 4, "sum": 40.0 }),
        )?,
    ];
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", ndjson(&rows).as_bytes())
        .await?;

    let router = router(&clickhouse);
    for (body, count) in [
        (None, 4),
        (Some(json!({})), 4),
        (Some(json!({ "query": {} })), 4),
        (Some(json!({ "query": {}, "exact": true })), 4),
        (Some(json!({ "query": { "name": "cpu" } })), 2),
        (
            Some(json!({ "query": { "name": "cpu" }, "exact": true })),
            2,
        ),
        (Some(json!({ "query": { "name": "disk" } })), 0),
        (
            Some(json!({ "query": { "count": { "_type": "GreaterThan", "value": 3 } } })),
            1,
        ),
        (Some(json!({ "query": {}, "groupBy": { "name": true } })), 3),
    ] {
        assert_eq!(
            ask(&router, "/metrics/count", body.clone()).await?,
            json!({ "count": count }),
            "{body:?}"
        );
    }
    Ok(())
}

/// A window that opens and closes within a bucket holds the bucket's rows from its start on, and
/// none after its end.
#[tokio::test]
async fn a_chart_counts_the_rows_of_its_window() -> TestResult {
    let (_db, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3", "ExceptionItemV3"]).await?);
    let mut logs = Vec::new();
    let mut exceptions = Vec::new();
    // One a minute, from 10:00 to 10:19.
    for minute in 0..20 {
        logs.push(row(
            minute,
            json!({ "severityText": "Error", "severityNumber": 17, "body": "disk is full" }),
        )?);
        exceptions.push(row(
            minute,
            json!({ "exceptionType": "DiskError", "message": "disk is full", "fingerprint": "f" }),
        )?);
    }
    for (table, rows) in [("LogItemV3", &logs), ("ExceptionItemV3", &exceptions)] {
        clickhouse
            .insert_json_each_row_bytes(table, ndjson(rows).as_bytes())
            .await?;
    }

    let router = router(&clickhouse);
    for (path, buckets) in [
        ("/telemetry/logs/histogram", "buckets"),
        ("/telemetry/logs/analytics", "data"),
        ("/telemetry/logs/error-pattern-correlation", "timeline"),
        ("/telemetry/exceptions/histogram", "buckets"),
    ] {
        let answer = ask(
            &router,
            path,
            Some(json!({
                "startTime": "2026-05-14T10:03:00Z",
                "endTime": "2026-05-14T10:16:00Z",
                "bucketSizeInMinutes": 5,
                "chartType": "timeseries",
                "pattern": "disk is full",
            })),
        )
        .await?;
        let counted: Vec<(&str, u64)> = answer[buckets]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|bucket| {
                Some((
                    bucket["time"].as_str()?.get(11..16)?,
                    bucket["count"].as_f64()? as u64,
                ))
            })
            .collect();
        assert_eq!(
            counted,
            [("10:00", 2), ("10:05", 5), ("10:10", 5), ("10:15", 2)],
            "{path}: {answer}"
        );
    }
    Ok(())
}
