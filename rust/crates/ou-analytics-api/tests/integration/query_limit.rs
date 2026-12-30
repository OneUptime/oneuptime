//! What counts as one of the Prometheus- and Loki-compatible queries a project may send in a
//! minute, and what as one of its requests (#17232).

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::Router;
use futures::future::try_join_all;
use ou_analytics_api::analytics_router;
use ou_analytics_api::compatible_query_limit::CompatibleQueryRateLimit;
use ou_security::{InMemoryRateLimitStore, ManualClock};

use crate::common::{owner_headers, send_json, url_encoded, MockClickHouse};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The routes that keep their answers, each with a query that a number is added to.
fn kept_routes() -> [String; 4] {
    let (prometheus, loki) = ("/prometheus/api/v1", "/loki/loki/api/v1");
    let day = "start=1699920000&end=1700000000&step=600";
    let count = url_encoded(r#"count_over_time({service_name="web"}[5m]) + "#);
    let up = url_encoded("up + ");
    [
        format!("{prometheus}/query?time=1700000000&query={up}"),
        format!("{prometheus}/query_range?{day}&query={up}"),
        format!("{loki}/query?time=1700000000&query={count}"),
        format!("{loki}/query_range?{day}&query={count}"),
    ]
}

/// A server where a project may send `limit` queries a minute, and its ClickHouse, which holds
/// nothing.
async fn limited_to(limit: u64) -> Result<(MockClickHouse, Router), Box<dyn std::error::Error>> {
    let clickhouse = MockClickHouse::start(|_| (200, String::new())).await?;
    let clock = Arc::new(ManualClock::new(1_700_000_000_000));
    let store = Arc::new(InMemoryRateLimitStore::with_clock(clock));
    let limit = Arc::new(CompatibleQueryRateLimit::new(store, limit));
    let state = (*clickhouse.state()?).clone();
    let router = analytics_router(Arc::new(state.with_compatible_query_limit(limit)));
    Ok((clickhouse, router))
}

async fn status_of(router: &Router, path: &str) -> Result<StatusCode, Box<dyn std::error::Error>> {
    let (status, _) = send_json(router, Method::GET, path, &owner_headers(), None).await?;
    Ok(status)
}

#[tokio::test]
async fn an_answer_that_was_kept_is_a_request_and_no_query() -> TestResult {
    for route in kept_routes() {
        let (_clickhouse, router) = limited_to(2).await?;
        let ask = |number: u32| {
            let path = format!("{route}{number}");
            let router = &router;
            async move { status_of(router, &path).await }
        };
        for _ in 0..10 {
            assert_eq!(ask(1).await?, StatusCode::OK, "{route}");
        }
        assert_eq!(ask(2).await?, StatusCode::OK, "{route}");
        assert_eq!(ask(3).await?, StatusCode::TOO_MANY_REQUESTS, "{route}");
        // What was kept is still answered.
        assert_eq!(ask(1).await?, StatusCode::OK, "{route}");
    }
    Ok(())
}

#[tokio::test]
async fn equal_queries_at_one_time_are_worked_out_once() -> TestResult {
    for route in kept_routes() {
        let (clickhouse, router) = limited_to(3).await?;
        let paths: Vec<String> = (1..=4).map(|number| format!("{route}{number}")).collect();
        // The first query reads which metrics there are, too.
        assert_eq!(status_of(&router, &paths[0]).await?, StatusCode::OK);
        let before = clickhouse.request_count();
        assert_eq!(status_of(&router, &paths[1]).await?, StatusCode::OK);
        let reads_of_one = clickhouse.request_count() - before;
        assert!(reads_of_one > 0, "{route}");

        let before = clickhouse.request_count();
        let at_once = (0..10).map(|_| status_of(&router, &paths[2]));
        let statuses = try_join_all(at_once).await?;
        assert_eq!(statuses, [StatusCode::OK; 10], "{route}");
        assert_eq!(clickhouse.request_count() - before, reads_of_one, "{route}");

        // They were the third query.
        let next = status_of(&router, &paths[3]).await?;
        assert_eq!(next, StatusCode::TOO_MANY_REQUESTS, "{route}");
    }
    Ok(())
}

#[tokio::test]
async fn lists_and_log_queries_count_as_a_query_each_time() -> TestResult {
    let logs = url_encoded(r#"{service_name="web"}"#);
    for path in [
        "/prometheus/api/v1/labels",
        "/prometheus/api/v1/label/job/values",
        "/prometheus/api/v1/series?match%5B%5D=up",
        "/prometheus/api/v1/metadata",
        "/loki/loki/api/v1/labels",
        "/loki/loki/api/v1/label/service_name/values",
        &format!("/loki/loki/api/v1/series?match%5B%5D={logs}"),
        &format!("/loki/loki/api/v1/query?query={logs}"),
        &format!("/loki/loki/api/v1/query_range?query={logs}"),
    ] {
        let (_clickhouse, router) = limited_to(2).await?;
        for status in [
            StatusCode::OK,
            StatusCode::OK,
            StatusCode::TOO_MANY_REQUESTS,
        ] {
            assert_eq!(status_of(&router, path).await?, status, "{path}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_project_sends_ten_requests_for_each_query_at_most() -> TestResult {
    for route in kept_routes() {
        let (clickhouse, router) = limited_to(1).await?;
        let path = format!("{route}1");
        for _ in 0..10 {
            assert_eq!(status_of(&router, &path).await?, StatusCode::OK, "{route}");
        }
        let asked = clickhouse.request_count();
        for _ in 0..2 {
            let status = status_of(&router, &path).await?;
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{route}");
        }
        assert_eq!(clickhouse.request_count(), asked, "{route}");
    }
    Ok(())
}
