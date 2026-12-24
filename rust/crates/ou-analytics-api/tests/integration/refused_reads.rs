//! What a search ends in when it is over a limit of ClickHouse's, or when ClickHouse is away:
//! words that say what to do about it, and no error in the server's log.

use std::io;
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::common::{
    owner_headers, send_json_with_headers, url_encoded, MockClickHouse, TIMED_OUT,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What was logged on this thread, as lines.
#[derive(Clone, Default)]
struct Logged(Arc<Mutex<Vec<u8>>>);

impl io::Write for Logged {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        self.0.lock().extend_from_slice(line);
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A search of each kind: a chart, a list, and what Grafana asks for metrics and for logs.
fn searches() -> [(Method, String, Option<Value>); 4] {
    let range = json!({
        "startTime": "2026-05-01T10:00:00.000Z",
        "endTime": "2026-05-01T11:00:00.000Z",
    });
    let grafana = |api: &str, query: &str| {
        let query = url_encoded(query);
        format!("{api}/query_range?query={query}&start=1777629600&end=1777633200&step=60")
    };
    [
        (
            Method::POST,
            "/telemetry/logs/histogram".to_string(),
            Some(range),
        ),
        (
            Method::POST,
            "/logs/get-list".to_string(),
            Some(json!({ "query": {}, "select": { "_id": true }, "limit": 10 })),
        ),
        (
            Method::GET,
            grafana("/prometheus/api/v1", "jobs_done_total"),
            None,
        ),
        (
            Method::GET,
            grafana("/loki/loki/api/v1", r#"count_over_time({app="web"}[5m])"#),
            None,
        ),
    ]
}

#[tokio::test]
async fn a_search_that_is_too_large_says_so_and_is_no_error_of_the_server() -> TestResult {
    let logged = Logged::default();
    let writer = logged.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    for (answer, sentence) in [
        (
            "Code: 158. DB::Exception: Limit for rows (controlled by 'max_rows_to_read' setting) exceeded, max rows: 500.00 million, current rows: 1.20 billion. (TOO_MANY_ROWS) (version 26.7.38.18 (official build))",
            "This query would read more ",
        ),
        (
            "Code: 307. DB::Exception: Limit for rows or bytes to read exceeded, max bytes: 10.00 GiB, current bytes: 12.00 GiB. (TOO_MANY_BYTES) (version 26.7.38.18 (official build))",
            "This query would read more ",
        ),
        (
            "Code: 396. DB::Exception: Limit for result exceeded, max rows: 100.00 thousand, current rows: 131.07 thousand. (TOO_MANY_ROWS_OR_BYTES) (version 26.7.38.18 (official build))",
            "",
        ),
    ] {
        mock.set_responder(move |_| (500, answer.to_string()));
        for (method, uri, body) in searches() {
            let (status, _, said) =
                send_json_with_headers(&router, method, &uri, &owner_headers(), body).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {said}");
            assert!(said.contains(sentence), "{uri}: {said}");
            assert!(said.contains("shorter time range"), "{uri}: {said}");
            assert!(!said.contains("DB::Exception"), "{uri}: {said}");
        }
    }

    // The limit is named where the search sets it.
    mock.set_responder(|_| {
        (
            500,
            "Code: 158. DB::Exception: Limit for rows. (TOO_MANY_ROWS)".to_string(),
        )
    });
    let [(method, _, body), ..] = searches();
    let uri = "/telemetry/traces/histogram";
    let (_, _, said) = send_json_with_headers(&router, method, uri, &owner_headers(), body).await?;
    assert_eq!(
        serde_json::from_str::<Value>(&said)?,
        json!({ "error": "This query would read more than 500 million rows, more than one query may read. Try a shorter time range or more specific filters." })
    );

    let logged = String::from_utf8_lossy(&logged.0.lock()).into_owned();
    assert!(!logged.contains("ERROR"), "{logged}");
    Ok(())
}

#[tokio::test]
async fn a_search_that_takes_too_long_names_the_seconds_and_no_database() -> TestResult {
    let mock = MockClickHouse::start(|_| (408, TIMED_OUT.to_string())).await?;
    let router = mock.router()?;
    let [histogram, list, ..] = searches();
    for (method, uri, body) in [histogram, list] {
        let (status, _, said) =
            send_json_with_headers(&router, method, &uri, &owner_headers(), body).await?;
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{uri}: {said}");
        assert_eq!(
            serde_json::from_str::<Value>(&said)?,
            json!({ "error": "This query took longer than 45 seconds and was stopped before it finished. Try a shorter time range or more specific filters." }),
            "{uri}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_clickhouse_that_is_away_is_told_with_when_to_try_again() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    // It stops listening.
    drop(mock);
    tokio::task::yield_now().await;

    for (method, uri, body) in searches() {
        let (status, headers, said) =
            send_json_with_headers(&router, method, &uri, &owner_headers(), body).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {said}");
        assert_eq!(
            headers
                .get("retry-after")
                .and_then(|after| after.to_str().ok()),
            Some("10"),
            "{uri}"
        );
        assert_eq!(
            serde_json::from_str::<Value>(&said)?,
            json!({ "error": "Telemetry storage is not answering right now. Try again in a few seconds." }),
            "{uri}"
        );
    }
    Ok(())
}
