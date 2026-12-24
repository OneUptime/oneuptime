//! Logs Insights' error patterns, on a real ClickHouse.

use std::sync::Arc;
use std::time::{Duration as Elapsed, Instant};

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, SecondsFormat, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Value};

use crate::common::{ndjson, owner_headers, send_json, telemetry_row, HeaderCallers};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn router_of(clickhouse: ClickHouseClient) -> Router {
    analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse,
        Arc::new(HeaderCallers),
    )))
}

/// The answer of a Logs Insights route about the last hour. One about a few hundred lines comes
/// at once, however long the lines are; the limit leaves room for a busy machine.
async fn insights(
    router: &Router,
    route: &str,
    mut asked: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let now = Utc::now();
    let time = |at: chrono::DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
    asked["startTime"] = json!(time(now - Duration::hours(1)));
    asked["endTime"] = json!(time(now + Duration::minutes(1)));
    let started = Instant::now();
    let uri = format!("/telemetry/logs/{route}");
    let (status, body) =
        send_json(router, Method::POST, &uri, &owner_headers(), Some(asked)).await?;
    let took = started.elapsed();
    let shown: String = body.chars().take(500).collect();
    assert_eq!(status, StatusCode::OK, "{route}: {shown}");
    assert!(took < Elapsed::from_secs(10), "{route} took {took:?}");
    Ok(serde_json::from_str(&body)?)
}

#[tokio::test]
async fn a_long_line_costs_logs_insights_no_more_than_a_short_one() -> TestResult {
    let (_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let dump = format!("dump {} failed", "a1f0".repeat(100_000));
    let at = Utc::now() - Duration::minutes(10);
    let line = |body: &str| {
        let of = json!({
            "body": body,
            "severityText": "Error",
            "severityNumber": 17,
            "primaryEntityType": "OpenTelemetry",
        });
        telemetry_row(at, of)
    };
    let mut rows: Vec<Value> = (0..300)
        .map(|n| line(&format!("payment {n} failed")))
        .collect();
    rows.push(line(&dump));
    clickhouse
        .insert_json_each_row_bytes("LogItemV3Local", ndjson(&rows).as_bytes())
        .await?;
    let router = router_of(clickhouse);

    let top = insights(&router, "error-patterns", json!({})).await?;
    let found: Vec<(&Value, &Value)> = top["patterns"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| (&row["pattern"], &row["count"]))
        .collect();
    assert_eq!(
        found,
        [
            (&json!("payment <num> failed"), &json!(300)),
            (&json!("dump <hex>"), &json!(1)),
        ]
    );
    for (pattern, count, beside) in [
        ("payment <num> failed", 300, "dump <hex>"),
        ("dump <hex>", 1, "payment <num> failed"),
    ] {
        let detail = insights(
            &router,
            "error-pattern-correlation",
            json!({ "pattern": pattern }),
        )
        .await?;
        assert_eq!(detail["failedReads"], json!([]), "{pattern}");
        assert_eq!(detail["resources"][0]["count"], json!(count), "{pattern}");
        assert_eq!(
            detail["coOccurringPatterns"][0]["pattern"],
            json!(beside),
            "{pattern}"
        );
    }
    Ok(())
}
