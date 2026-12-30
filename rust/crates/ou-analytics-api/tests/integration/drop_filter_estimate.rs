//! `POST /telemetry/logs/drop-filter-estimate`, on a real ClickHouse server
//! (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): it counts
//! the logs a drop filter takes when it is saved, whatever the filter is written with (#17273).

use crate::common::{ndjson, owner_headers, send_json, telemetry_row, HeaderCallers};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn estimate(
    router: &Router,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (status, answer) = send_json(
        router,
        Method::POST,
        "/telemetry/logs/drop-filter-estimate",
        &owner_headers(),
        Some(body),
    )
    .await?;
    Ok((status, serde_json::from_str(&answer)?))
}

#[tokio::test]
async fn the_estimate_counts_what_the_filter_takes_when_it_is_saved() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    // 240 sign-ins of the last minutes, 40 of them failed. The estimate reads up to this second:
    // none of them is of this very one.
    let now = Utc::now() - Duration::seconds(5);
    let rows: Vec<Value> = (0..240)
        .map(|n| {
            telemetry_row(
                now - Duration::seconds(n),
                json!({
                    "severityText": if n < 40 { "Error" } else { "Debug" },
                    "body": format!("POST /Login of visitor {n}"),
                }),
            )
        })
        .collect();
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", ndjson(&rows).as_bytes())
        .await?;
    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse,
        Arc::new(HeaderCallers),
    )));

    for (query, matching, percent) in [
        ("body LIKE 'login'", 240, 100),
        ("severityText IN ('Error','Information')", 40, 17),
        (
            "(severityText = 'Error' OR severityText = 'Fatal') AND body LIKE 'login'",
            40,
            17,
        ),
        ("severityText = 'Error'", 40, 17),
        // With `%` the pattern is the whole line, and NOT turns a group around.
        ("body LIKE '%visitor 23_'", 10, 4),
        ("NOT (severityText = 'Error' OR body LIKE 'login')", 0, 0),
        // Operators ingest does not know: a filter saved with one takes nothing.
        ("body CONTAINS 'login'", 0, 0),
    ] {
        let (status, answer) = estimate(&router, json!({ "filterQuery": query })).await?;
        assert_eq!(status, StatusCode::OK, "{query}: {answer}");
        assert_eq!(
            answer,
            json!({
                "totalLogs": 240,
                "matchingLogs": matching,
                "estimatedReductionPercent": percent,
            }),
            "{query}"
        );
    }

    // No condition would take every log: it is refused, not estimated.
    for nothing in [
        json!({}),
        json!({ "filterQuery": "" }),
        json!({ "filterQuery": "  " }),
        json!({ "filterQuery": null }),
    ] {
        let (status, answer) = estimate(&router, nothing.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{nothing}: {answer}");
        assert_eq!(answer["message"], "filterQuery is required", "{nothing}");
    }
    Ok(())
}
