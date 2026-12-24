//! What a read of telemetry that ran out of time answers (#17227).

use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};

use crate::common::{owner_headers, send_json, HeaderCallers, MockClickHouse, TIMED_OUT};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A ClickHouse that takes a request and never answers it, and a client that waits a moment.
async fn silent_clickhouse() -> Result<ClickHouseClient, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mut config = ClickHouseConfig::new(format!("http://{}", listener.local_addr()?));
    config.request_timeout = Duration::from_millis(300);
    tokio::spawn(async move {
        let mut open: Vec<TcpStream> = Vec::new();
        while let Ok((connection, _)) = listener.accept().await {
            open.push(connection);
        }
    });
    Ok(ClickHouseClient::new(config)?)
}

/// Whether ClickHouse stopped the read or the client gave up on it: what to do is said, with a
/// reference to the log, and nothing about where ClickHouse runs or what it was asked.
#[tokio::test]
async fn a_read_that_ran_out_of_time_says_what_to_do_and_nothing_of_the_server() -> TestResult {
    let silent = AnalyticsApiState::new(silent_clickhouse().await?, Arc::new(HeaderCallers));
    let stopped = MockClickHouse::start(|_| (500, TIMED_OUT.to_string())).await?;
    let request_id = ("x-request-id", "0badcafe-0000-4000-8000-000000000001");
    let headers = [owner_headers().as_slice(), &[request_id]].concat();
    for (whose, router) in [
        ("ClickHouse's own", stopped.router()?),
        ("the client's", analytics_router(Arc::new(silent))),
    ] {
        let asked = json!({
            "startTime": "2026-05-01T10:00:00Z",
            "endTime": "2026-05-01T11:00:00Z",
        });
        let route = "/telemetry/logs/histogram";
        let (status, body) = send_json(&router, Method::POST, route, &headers, Some(asked)).await?;
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{whose}: {body}");
        assert_eq!(
            serde_json::from_str::<Value>(&body)?,
            json!({
                "error": "This query took too long and was stopped before it finished. Try a shorter time range or more specific filters.",
                "reference": "0badcafe",
            }),
            "{whose}"
        );

        // The Prometheus API answers in its own form.
        let route = "/prometheus/api/v1/query?query=up";
        let (status, body) = send_json(&router, Method::GET, route, &headers, None).await?;
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{whose}: {body}");
        let answer: Value = serde_json::from_str(&body)?;
        assert_eq!(answer["errorType"], json!("timeout"), "{whose}: {body}");
        assert_eq!(
            answer["error"],
            json!(
                "Reading the metrics took too long. Shorten the time range or add label matchers."
            ),
            "{whose}"
        );
    }
    Ok(())
}
