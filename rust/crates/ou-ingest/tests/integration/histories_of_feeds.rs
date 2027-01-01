//! The feeds beside OTLP. What they take goes to ClickHouse at once, not through the log, so each
//! request makes a part of each day that its rows are of. A project that sends a history through
//! one of them waits between its requests, and nobody else does.

use crate::otlp_service::Pipeline;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use chrono::{TimeDelta, Utc};
use http_body_util::BodyExt;
use ou_ingest::auth::{TelemetryKeyPolicy, TelemetryState};
use ou_ingest::secondary;
use serde_json::{json, Value};
use std::ops::Range;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Sends `feed` what happened on each of the `days`, which are so many days ago: the change, the
/// security event and the cost of an hour, of which it reads its own.
async fn send(app: &axum::Router, feed: &str, key: &str, days: Range<i64>) -> TestResult<Response> {
    let now = Utc::now();
    let of_days = |of_day: fn(String, String) -> Value| -> Vec<Value> {
        let times = days.clone().map(|day| now - TimeDelta::days(day));
        times
            .map(|time| of_day(time.to_rfc3339(), (time + TimeDelta::hours(1)).to_rfc3339()))
            .collect()
    };
    let body = json!({
        "events": of_days(|time, _| json!({ "title": "Release", "time": time })),
        "clusterName": "prod",
        "allocations": of_days(|begins, ends| {
            json!({ "windowStart": begins, "windowEnd": ends, "namespace": "shop", "totalCost": 1.5 })
        }),
    });
    let request = Request::post(feed)
        .header("x-oneuptime-token", key)
        .body(Body::from(body.to_string()))?;
    Ok(app.clone().oneshot(request).await?)
}

#[tokio::test]
async fn a_project_that_sends_a_history_through_a_feed_waits_and_nobody_else_does() -> TestResult {
    for (feed, table, days) in [
        // It takes a hundred changes of a request.
        ("/change-events/v1/ingest", "ChangeEventV1", 10..110),
        ("/security-events/v1/ingest", "SecurityEventItemV1", 10..360),
        (
            "/kubernetes-cost/ingest",
            "KubernetesCostAllocationV1",
            10..360,
        ),
    ] {
        let (state, keys, stored, _, _) = TelemetryState::in_memory();
        for key in ["shop", "bank"] {
            let project = Uuid::new_v4().to_string();
            keys.upsert_key(TelemetryKeyPolicy::server(key, project, key));
        }
        let pipeline = Pipeline::in_memory()?;
        let app = secondary::router(state.with_otlp_service(Arc::clone(&pipeline.service)));

        let mut taken = 0;
        let refused = loop {
            let answer = send(&app, feed, "shop", days.clone()).await?;
            if answer.status() != StatusCode::OK {
                break answer;
            }
            taken += 1;
            assert!(taken < 30, "{feed}: it never has to wait");
        };
        assert!(taken >= 3, "{feed}: {taken} requests");
        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS, "{feed}");
        let seconds = refused.headers().get(header::RETRY_AFTER);
        let seconds: u64 = seconds.ok_or("it does not say when")?.to_str()?.parse()?;
        let body = refused.into_body().collect().await?.to_bytes();
        let body = String::from_utf8_lossy(&body);
        let when = format!("Send this request again in {seconds} seconds.");
        assert!(body.contains(&when), "{feed}: {body}");
        // Nothing of what is refused is stored.
        let rows = taken * days.clone().count();
        assert_eq!(stored.rows_for_table(table).len(), rows, "{feed}");

        for (key, days) in [("shop", 0..2), ("bank", 10..12)] {
            let answer = send(&app, feed, key, days).await?;
            assert_eq!(answer.status(), StatusCode::OK, "{feed}: {key}");
        }
        assert_eq!(stored.rows_for_table(table).len(), rows + 4, "{feed}");
    }
    Ok(())
}
