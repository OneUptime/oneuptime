//! The metric points recorded for a trace (#17206), on a real ClickHouse server
//! (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use crate::common::{ndjson, owner_headers, send_json, telemetry_row, HeaderCallers};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A point of `trace`, whose value says when it was taken.
fn point(trace: &str, at: DateTime<Utc>, value: f64) -> Value {
    telemetry_row(
        at,
        json!({ "name": "queue.depth", "value": value, "traceId": trace, "spanId": "span-1" }),
    )
}

async fn points_of(
    router: &Router,
    asked: Value,
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let (status, answer) = send_json(
        router,
        Method::POST,
        "/telemetry/metrics/for-trace",
        &owner_headers(),
        Some(asked.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{asked}: {answer}");
    let answer: Value = serde_json::from_str(&answer)?;
    Ok(answer["items"].as_array().cloned().ok_or("no items")?)
}

fn values(points: &[Value]) -> Vec<f64> {
    points
        .iter()
        .filter_map(|point| point["value"].as_f64())
        .collect()
}

#[tokio::test]
async fn a_trace_of_days_ago_still_has_its_metric_points() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let now = Utc::now();
    let recorded = now - Duration::days(3);
    let mut rows = vec![
        point("days-ago", recorded - Duration::minutes(6), 1.0),
        point("days-ago", recorded - Duration::minutes(4), 2.0),
        point("days-ago", recorded, 3.0),
        point("days-ago", recorded + Duration::minutes(14), 4.0),
        point("days-ago", recorded + Duration::minutes(16), 5.0),
        point("too-old", now - Duration::days(8), 6.0),
        // Stamped by a clock that is ahead.
        point("just-now", now + Duration::minutes(2), 7.0),
        // A histogram's point has a sum, and no value.
        telemetry_row(
            recorded,
            json!({ "name": "latency", "traceId": "histogram", "spanId": "span-2",
                "metricPointType": "Histogram", "count": 4, "sum": 40.0 }),
        ),
    ];
    rows.extend((0..520).map(|second| {
        point(
            "chatty",
            recorded + Duration::milliseconds(second),
            second as f64,
        )
    }));
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", ndjson(&rows).as_bytes())
        .await?;
    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse,
        Arc::new(HeaderCallers),
    )));

    // The page of a trace sends its ID and a limit, and no times.
    for (trace, found) in [
        ("days-ago", &[1.0, 2.0, 3.0, 4.0, 5.0][..]),
        ("just-now", &[7.0]),
        ("histogram", &[40.0]),
        ("too-old", &[]),
    ] {
        let points = points_of(&router, json!({ "traceId": trace, "limit": 100 })).await?;
        assert_eq!(values(&points), found, "{trace}");
    }

    // With times, five minutes more on both sides.
    let asked = json!({
        "traceId": "days-ago",
        "startTime": recorded.to_rfc3339(),
        "endTime": (recorded + Duration::minutes(10)).to_rfc3339(),
    });
    assert_eq!(values(&points_of(&router, asked).await?), [2.0, 3.0, 4.0]);

    // Never more than 500.
    for limit in [json!(null), json!(500), json!(5000)] {
        let asked = json!({ "traceId": "chatty", "limit": limit });
        assert_eq!(points_of(&router, asked).await?.len(), 500, "{limit}");
    }
    let asked = json!({ "traceId": "chatty", "limit": 3 });
    let points = points_of(&router, asked).await?;
    assert_eq!(values(&points), [0.0, 1.0, 2.0]);
    assert_eq!(points[0]["spanId"], json!("span-1"));
    Ok(())
}
