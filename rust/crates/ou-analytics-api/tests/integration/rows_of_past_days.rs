//! Rows of days long past that are created through the API one by one, as a history copied from
//! elsewhere is.

use crate::common::{server_admin_headers, smallest_row, MockClickHouse, TEST_TENANT_ID};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_telemetry::past_days::open_past_days;
use serde_json::{json, Value};
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn create_log(router: &Router, more: Value) -> TestResult<Response> {
    let mut request = Request::post("/logs").header("content-type", "application/json");
    for (name, value) in server_admin_headers() {
        request = request.header(name, value);
    }
    let body = json!({ "data": smallest_row("/logs", more) });
    let request = request.body(Body::from(body.to_string()))?;
    Ok(router.clone().oneshot(request).await?)
}

/// ClickHouse makes a part of its own of each row that is created. So who creates those of very
/// many days long past waits between them, and what is created of now is stored meanwhile.
#[tokio::test]
async fn a_row_of_a_day_long_past_waits_while_its_project_sends_a_history() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let ago = |days| (Utc::now() - Duration::days(days)).to_rfc3339();
    let tables = [
        "LogItemV3",
        "SpanItemV3",
        "MetricItemV3",
        "ProfileItemV3",
        "ExceptionItemV3",
    ];
    let history = tables.map(|table| (10..390).map(move |day| (table, ago(day))));
    open_past_days(TEST_TENANT_ID, history.into_iter().flatten())?;

    let refused = create_log(&router, json!({ "time": ago(20) })).await?;
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    let seconds = refused.headers().get(header::RETRY_AFTER);
    let seconds: u64 = seconds.ok_or("it does not say when")?.to_str()?.parse()?;
    let body = refused.into_body().collect().await?.to_bytes();
    let body = String::from_utf8_lossy(&body);
    let when = format!("Send this request again in {seconds} seconds.");
    assert!(body.contains(&when), "{body}");
    assert_eq!(mock.request_count(), 0);

    let stored = create_log(&router, json!({})).await?;
    assert_eq!(stored.status(), StatusCode::OK);
    Ok(())
}
