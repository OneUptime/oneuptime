//! A list or an aggregate that sorts by several columns is sorted by the one its request names
//! first, and by the others in the order it names them.

use crate::common::{inlined_statement, owner_headers, send_raw, MockClickHouse};
use axum::http::{Method, StatusCode};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The `ORDER BY` of the statement that `path` sends to ClickHouse for the request `body`.
async fn order_of(path: &str, body: &str) -> Result<String, Box<dyn std::error::Error>> {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let mut headers = owner_headers().to_vec();
    headers.push(("content-type", "application/json"));
    let (status, answer) = send_raw(&mock.router()?, Method::POST, path, &headers, body).await?;
    assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    let asked = mock.last_request().ok_or("nothing was read")?;
    let statement = inlined_statement(&asked);
    let (_, order) = statement.rsplit_once(" ORDER BY ").ok_or("no order")?;
    Ok(order.replace('`', ""))
}

#[tokio::test]
async fn a_list_is_sorted_by_the_column_named_first() -> TestResult {
    let order = order_of(
        "/logs/get-list",
        r#"{ "query": {}, "sort": { "time": "DESC", "severityText": "ASC", "body": "ASC" } }"#,
    )
    .await?;
    assert!(
        order.starts_with("time DESC, severityText ASC, body ASC"),
        "{order}"
    );
    Ok(())
}

#[tokio::test]
async fn an_aggregate_is_sorted_by_the_column_named_first() -> TestResult {
    let order = order_of(
        "/cloud-cost/aggregate",
        r#"{ "aggregateBy": {
            "query": {},
            "aggregationType": "Sum",
            "aggregateColumnName": "costInUsd",
            "aggregationTimestampColumnName": "day",
            "startTimestamp": "2026-05-01T00:00:00Z",
            "endTimestamp": "2026-06-01T00:00:00Z",
            "groupBy": { "service": true },
            "sort": { "service": "ASC", "costInUsd": "DESC" }
        } }"#,
    )
    .await?;
    assert!(order.starts_with("service ASC, costInUsd DESC"), "{order}");
    Ok(())
}

/// The occurrences a new Exceptions monitor would match.
#[tokio::test]
async fn a_monitors_preview_is_sorted_by_the_column_named_first() -> TestResult {
    let order = order_of(
        "/telemetry/exceptions/monitor-preview/list",
        r#"{ "exceptionMonitor": {}, "sort": { "time": "DESC", "exceptionType": "ASC" } }"#,
    )
    .await?;
    assert!(order.starts_with("time DESC, exceptionType ASC"), "{order}");
    Ok(())
}
