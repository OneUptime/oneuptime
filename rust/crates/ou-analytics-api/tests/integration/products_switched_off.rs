//! While a product is switched off on the server, nobody creates, changes or deletes what it keeps
//! in ClickHouse, and exceptions are not merged. Reading goes on.

use crate::common::{
    ndjson, owner_headers, send_json, server_admin_headers, smallest_row, HeaderCallers,
    MockClickHouse, TEST_TENANT_ID,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::server_products::{
    product_off_message, products_of_record_table, OffProduct, ProductKey, ServerProductOffReason,
    ServerProducts,
};
use ou_db_pg::{InMemoryPgExecutor, PgService, PgServiceConfig};
use ou_schema_ir::ch_tables;
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// ClickHouse with one row of everything.
async fn clickhouse() -> Result<MockClickHouse, Box<dyn std::error::Error>> {
    MockClickHouse::start(|request| {
        let row = if request.contains("SELECT 1 as existsFlag") {
            json!({ "existsFlag": 1 })
        } else if request.contains("SELECT count()") {
            json!({ "__count": "1" })
        } else if request.contains("GROUP BY") {
            json!({ "value": 1, "time": "2026-05-01 10:00:00", "__total_groups": 1 })
        } else {
            json!({ "_id": "row-1", "projectId": TEST_TENANT_ID })
        };
        (200, ndjson(&[row]))
    })
    .await
}

/// The routes of a server on which `SERVER_PRODUCTS` is `products`, and whose telemetry ingestion
/// may be stopped.
fn server(
    clickhouse: &MockClickHouse,
    products: &str,
    is_ingestion_stopped: bool,
) -> Result<Router, Box<dyn std::error::Error>> {
    // Nobody saved another choice.
    let saved = PgService::new(
        Arc::new(InMemoryPgExecutor::new()),
        PgServiceConfig::default(),
    );
    let products = ServerProducts::new(Arc::new(saved), products, is_ingestion_stopped);
    let client = ClickHouseClient::new(ClickHouseConfig::new(clickhouse.url.clone()))?;
    let state = AnalyticsApiState::new(client, Arc::new(HeaderCallers))
        .with_server_products(Some(products));
    Ok(analytics_router(Arc::new(state)))
}

/// What a request that changes something of `product` is answered while that is off.
fn refusal(product: ProductKey, reason: ServerProductOffReason) -> Value {
    json!({ "error": product_off_message(OffProduct { product, reason }) })
}

#[tokio::test]
async fn a_record_of_a_product_that_is_off_is_not_created_changed_or_deleted() -> TestResult {
    let clickhouse = clickhouse().await?;
    let everything_on = server(&clickhouse, "everything", false)?;
    let only_incidents = server(&clickhouse, "incidents", false)?;
    // A server admin is refused like anybody: they switch the product on first.
    let admin = server_admin_headers();
    let mut of_no_product = Vec::new();
    for table in ch_tables() {
        let Some(path) = table.crud_api_path else {
            continue;
        };
        let product = products_of_record_table(table.table_name).first();
        if product.is_none() {
            of_no_product.push(path);
        }
        let row = format!("{path}/row-1");
        let created = json!({ "data": smallest_row(path, json!({})) });
        let changed = json!({ "data": { "projectId": TEST_TENANT_ID } });
        for (method, uri, body) in [
            (Method::POST, path, Some(created)),
            (Method::PUT, row.as_str(), Some(changed)),
            (Method::DELETE, row.as_str(), None),
        ] {
            let asked = format!("{method} {uri}");
            let (on, answer) =
                send_json(&everything_on, method.clone(), uri, &admin, body.clone()).await?;
            assert_ne!(on, StatusCode::FORBIDDEN, "{asked}: {answer}");
            let before = clickhouse.request_count();
            let (off, answer) = send_json(&only_incidents, method, uri, &admin, body).await?;
            let Some(product) = product else {
                assert_eq!(off, on, "{asked}: {answer}");
                continue;
            };
            assert_eq!(off, StatusCode::FORBIDDEN, "{asked}: {answer}");
            let answer: Value = serde_json::from_str(&answer)?;
            assert_eq!(
                answer,
                refusal(*product, ServerProductOffReason::SwitchedOff),
                "{asked}"
            );
            assert_eq!(clickhouse.request_count(), before, "{asked}");
        }
    }
    of_no_product.sort_unstable();
    assert_eq!(of_no_product, ["/audit-log", "/change-events"]);

    // With the product on, a row is written as before; the server's own work goes on without it.
    let created = json!({ "data": smallest_row("/logs", json!({ "body": "kept" })) });
    let the_server = [("tenantid", TEST_TENANT_ID), ("x-ou-is-root", "true")];
    for (router, headers) in [
        (&everything_on, owner_headers().as_slice()),
        (&only_incidents, the_server.as_slice()),
    ] {
        let created = Some(created.clone());
        let (status, answer) = send_json(router, Method::POST, "/logs", headers, created).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let written = clickhouse.last_request().ok_or("a row")?;
        assert!(written.contains("INSERT+INTO+LogItemV3"), "{written}");
    }
    Ok(())
}

#[tokio::test]
async fn telemetry_is_refused_in_words_of_its_own_while_its_ingestion_is_stopped() -> TestResult {
    let clickhouse = clickhouse().await?;
    let router = server(&clickhouse, "", true)?;
    let admin = server_admin_headers();
    for (path, product) in [
        ("/logs", ProductKey::Logs),
        ("/metrics", ProductKey::Metrics),
        ("/span", ProductKey::Traces),
        ("/profile", ProductKey::Profiles),
        ("/exceptions", ProductKey::Exceptions),
    ] {
        let row = Some(json!({ "data": smallest_row(path, json!({})) }));
        let (status, answer) = send_json(&router, Method::POST, path, &admin, row).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {answer}");
        assert!(
            answer.contains("telemetry ingestion is stopped on this server"),
            "{answer}"
        );
        let answer: Value = serde_json::from_str(&answer)?;
        let reason = ServerProductOffReason::TelemetryIngestionStopped;
        assert_eq!(answer, refusal(product, reason), "{path}");
    }
    // What a monitor's checks say is not sent by anybody's collector.
    let row = Some(json!({ "data": smallest_row("/monitor-log", json!({})) }));
    let (status, answer) = send_json(&router, Method::POST, "/monitor-log", &admin, row).await?;
    assert_ne!(status, StatusCode::FORBIDDEN, "{answer}");
    Ok(())
}

#[tokio::test]
async fn exceptions_are_not_merged_or_taken_apart_while_exceptions_is_off() -> TestResult {
    let clickhouse = clickhouse().await?;
    let everything_on = server(&clickhouse, "everything", false)?;
    let only_logs = server(&clickhouse, "logs", false)?;
    let id = "44444444-4444-4000-8000-000000000001";
    let other = "44444444-4444-4000-8000-000000000002";
    for route in ["merge", "unmerge", "merge-split"] {
        let uri = format!("/telemetry-exception/{route}/{id}");
        let body = json!({ "mergedTelemetryExceptionIds": [other] });
        let ask = async |router: &Router| {
            let body = Some(body.clone());
            send_json(router, Method::POST, &uri, &server_admin_headers(), body).await
        };
        let (status, answer) = ask(&only_logs).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {answer}");
        let answer: Value = serde_json::from_str(&answer)?;
        assert_eq!(
            answer,
            refusal(ProductKey::Exceptions, ServerProductOffReason::SwitchedOff),
            "{uri}"
        );
        // It gets as far as PostgreSQL, which these routes are without.
        let (status, answer) = ask(&everything_on).await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{uri}: {answer}");
    }
    Ok(())
}

#[tokio::test]
async fn what_a_product_that_is_off_has_kept_is_read_as_before() -> TestResult {
    let clickhouse = clickhouse().await?;
    let everything_on = server(&clickhouse, "everything", false)?;
    let only_incidents = server(&clickhouse, "incidents", false)?;
    let aggregate = json!({ "aggregateBy": {
        "query": {},
        "startTimestamp": "2026-05-01T10:00:00Z",
        "endTimestamp": "2026-05-01T11:00:00Z",
        "aggregationType": "Count",
        "aggregateColumnName": "severityNumber",
        "aggregationTimestampColumnName": "time",
    } });
    for (uri, body) in [
        (
            "/logs/get-list",
            json!({ "query": {}, "select": { "_id": true } }),
        ),
        ("/logs/count", json!({ "query": {} })),
        ("/logs/aggregate", aggregate),
        ("/logs/row-1/get-item", json!({ "select": { "_id": true } })),
    ] {
        let mut answers = Vec::new();
        for router in [&everything_on, &only_incidents] {
            let body = Some(body.clone());
            let (status, answer) =
                send_json(router, Method::POST, uri, &owner_headers(), body).await?;
            assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
            answers.push(answer);
        }
        assert_eq!(answers[0], answers[1], "{uri}");
    }
    Ok(())
}
