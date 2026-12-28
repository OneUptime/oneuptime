//! A metric is stored under its name in lower case, and found by the name that its program writes
//! (#18469).

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::Router;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use serde_json::{json, Value};

use crate::common::{owner_headers, send_json, HeaderCallers, TEST_SERVICE_ID, TEST_TENANT_ID};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WRITTEN: &str = "MyShop.Orders.Failed";

async fn answer(
    router: &Router,
    path: &str,
    asked: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let (status, answer) =
        send_json(router, Method::POST, path, &owner_headers(), Some(asked)).await?;
    assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    Ok(serde_json::from_str(&answer)?)
}

#[tokio::test]
async fn a_metric_is_found_by_the_name_its_program_writes() -> TestResult {
    let tables = ["MetricItemV3", "MetricItemAggMV1m", "MetricItemAggMV1m_mv"];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    clickhouse
        .execute(&format!(
            "INSERT INTO MetricItemV3 (_id, createdAt, projectId, primaryEntityId, \
             retentionDate, time, timeUnixNano, attributes, name, metricPointType, value, \
             traceId) SELECT toString(number), now(), '{TEST_TENANT_ID}', '{TEST_SERVICE_ID}', \
             toDateTime('2099-01-01 00:00:00'), now64(9) - toIntervalMinute(5) AS at, \
             toUnixTimestamp64Nano(at), map('shop', 'north'), \
             if(number < 3, 'myshop.orders.failed', 'myshop.orders.placed'), 'Gauge', number, \
             '0123456789abcdef0123456789abcdef' FROM numbers(10)"
        ))
        .await?;
    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse,
        Arc::new(HeaderCallers),
    )));
    let now = chrono::Utc::now();
    let start = (now - chrono::Duration::hours(1)).to_rfc3339();
    let end = now.to_rfc3339();

    for name in [
        json!(WRITTEN),
        json!({ "_type": "EqualTo", "value": WRITTEN }),
        json!({ "_type": "Includes", "value": [WRITTEN, "Another.One"] }),
    ] {
        // From the rows, and from what is added up of them.
        for aggregation in ["P99", "Max"] {
            let asked = json!({ "aggregateBy": {
                "aggregationType": aggregation,
                "aggregateColumnName": "value",
                "aggregationTimestampColumnName": "time",
                "aggregationInterval": "Total",
                "startTimestamp": start,
                "endTimestamp": end,
                "query": {
                    "name": name,
                    "time": { "_type": "InBetween", "startValue": start, "endValue": end },
                },
                "limit": 10,
            }});
            let answer = answer(&router, "/metrics/aggregate", asked).await?;
            let highest = answer["data"][0]["value"].as_f64();
            assert_eq!(highest, Some(2.0), "{name}: {answer}");
        }
        let asked = json!({ "query": { "name": name }, "select": { "name": true } });
        let listed = answer(&router, "/metrics/get-list?limit=10", asked).await?;
        let found = listed["data"].as_array().map(Vec::len);
        assert_eq!(found, Some(3), "{name}: {listed}");
        let counted = answer(
            &router,
            "/metrics/count",
            json!({ "query": { "name": name } }),
        );
        assert_eq!(counted.await?, json!({ "count": 3 }), "{name}");
    }

    let window = |more: Value| {
        let mut asked = json!({ "startTime": start, "endTime": end });
        if let (Some(asked), Some(more)) = (asked.as_object_mut(), more.as_object()) {
            asked.extend(more.clone());
        }
        asked
    };
    let attributes = answer(
        &router,
        "/telemetry/metrics/get-attributes",
        window(json!({ "metricName": WRITTEN })),
    )
    .await?;
    assert_eq!(attributes["attributes"], json!(["shop"]));
    // The answer has the name that was asked for.
    let exemplars = answer(
        &router,
        "/telemetry/metrics/has-exemplars",
        window(json!({ "metricNames": [WRITTEN, "Another.One"] })),
    )
    .await?;
    assert_eq!(
        exemplars["hasExemplars"],
        json!({ WRITTEN: true, "Another.One": false })
    );
    Ok(())
}
