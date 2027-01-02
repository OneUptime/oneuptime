//! JSON as other programs write it, on the routes that take telemetry (#17019): half of an emoji,
//! which is what a text cut in the middle of one ends with, and a number past any double. To
//! JavaScript both are JSON.

use crate::otlp_service::Pipeline;
use axum::body::Body;
use axum::http::{Method, Request};
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_ingest::auth::{TelemetryKeyPolicy, TelemetryState};
use ou_ingest::{compatible, secondary};
use ou_telemetry::kept_times::keep_fixed_times;
use serde_json::json;
use tower::ServiceExt;

const PROJECT: &str = "17019000-1111-4111-8111-111111111111";

#[tokio::test]
async fn a_text_cut_in_an_emoji_and_a_number_past_any_double_are_taken(
) -> Result<(), Box<dyn std::error::Error>> {
    keep_fixed_times();
    let (mut state, store, stored, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("key", PROJECT, "a-key"));
    let pipeline = Pipeline::in_memory()?;
    state.otlp_service = Some(pipeline.service);
    let now = Utc::now();
    let (seconds, nanoseconds) = (
        now.timestamp().to_string(),
        now.timestamp_nanos_opt().unwrap_or_default().to_string(),
    );
    let secondary = secondary::router(state.clone());
    // What is stored through the pipeline's own log is not read here.
    state.otlp_service = None;
    let log_shippers = secondary::router(state.clone());
    let compatible = compatible::router(state);
    let logs = "LogItemV3";
    let metrics = "MetricItemV3";
    for (app, path, table, body) in [
        (
            &compatible,
            "/loki/api/v1/push",
            logs,
            r#"{"streams":[{"stream":{"app":"web"},"values":[["NANOSECONDS","CUT"]]}]}"#,
        ),
        (
            &compatible,
            "/services/collector/event",
            logs,
            r#"{"event":"first"} {"event":"CUT","fields":{"past":1e400}}"#,
        ),
        (
            &compatible,
            "/datadog/api/v2/logs",
            logs,
            r#"[{"message":"CUT"}]"#,
        ),
        (
            &compatible,
            "/datadog/api/v2/series",
            metrics,
            r#"{"series":[{"metric":"m","tags":["note:CUT"],"points":[{"timestamp":SECONDS,"value":1},{"timestamp":SECONDS,"value":1e400}]}]}"#,
        ),
        (
            &compatible,
            "/datadog/api/v1/check_run",
            metrics,
            r#"[{"check":"app.ok","host_name":"CUT","status":0,"timestamp":SECONDS}]"#,
        ),
        (
            &compatible,
            "/datadog/v0.4/traces",
            "SpanItemV3",
            r#"[[{"trace_id":1,"span_id":2,"name":"web.request","resource":"CUT","service":"web","start":NANOSECONDS,"duration":5}]]"#,
        ),
        (
            &compatible,
            "/sentry/api/1/store/",
            "ExceptionItemV3",
            r#"{"exception":{"values":[{"type":"Error","value":"CUT"}]},"extra":{"past":-1e400}}"#,
        ),
        (
            &log_shippers,
            "/fluentd/v1/logs",
            logs,
            r#"[{"log":"CUT","past":1e400}]"#,
        ),
        (
            &log_shippers,
            "/syslog/v1/logs",
            logs,
            r#"["<38>1 2026-12-19T08:00:00Z web-1 app - - - CUT"]"#,
        ),
        (
            &secondary,
            "/change-events/v1/ingest",
            "ChangeEventV1",
            r#"{"title":"CUT","service":"api","past":1e400}"#,
        ),
        (
            &secondary,
            "/security-events/v1/ingest",
            "SecurityEventItemV1",
            r#"{"message":"CUT","past":1e400}"#,
        ),
        (
            &secondary,
            "/kubernetes-cost/ingest",
            "KubernetesCostAllocationV1",
            r#"{"clusterName":"prod","allocations":[{"windowStart":"2026-12-19T08:00:00Z","windowEnd":"2026-12-19T09:00:00Z","namespace":"CUT","totalCost":12.5,"past":1e400}]}"#,
        ),
    ] {
        let body = body
            .replace("NANOSECONDS", &nanoseconds)
            .replace("SECONDS", &seconds)
            .replace("CUT", r"a text cut in \ud83d");
        let request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header("x-oneuptime-token", "a-key")
            .header("content-type", "application/json")
            .body(Body::from(body))?;
        let response = app.clone().oneshot(request).await?;
        let status = response.status();
        let answer = response.into_body().collect().await?.to_bytes();
        assert!(status.is_success(), "{path}: {status} {answer:?}");
        let rows = stored.rows_for_table(table);
        assert!(
            rows.iter()
                .any(|row| row.to_string().contains("a text cut in \u{fffd}")),
            "{path}: {rows:?}"
        );
        stored.clear();
    }
    Ok(())
}

/// serde_json reads the text under this key as JSON of its own, whose values nobody counted: a
/// short body of them could use up the server's memory.
#[tokio::test]
async fn json_that_hides_its_values_from_the_count_is_refused(
) -> Result<(), Box<dyn std::error::Error>> {
    const KEY: &str = "$serde_json::private::RawValue";
    let (state, store, stored, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("key", PROJECT, "a-key"));
    let app = compatible::router(state.clone()).merge(secondary::router(state));
    let exception = r#"{"exception":{"values":[{"type":"Error","value":"No stock"}]}}"#;
    for (path, table, body) in [
        ("/sentry/api/1/store/", "ExceptionItemV3", exception),
        (
            "/datadog/api/v2/logs",
            "LogItemV3",
            r#"[{"message":"No stock"}]"#,
        ),
        (
            "/change-events/v1/ingest",
            "ChangeEventV1",
            r#"{"title":"No stock","service":"api"}"#,
        ),
    ] {
        for (body, is_taken) in [
            (body.to_string(), true),
            (json!({ KEY: body }).to_string(), false),
        ] {
            let request = Request::post(path)
                .header("x-oneuptime-token", "a-key")
                .header("content-type", "application/json")
                .body(Body::from(body))?;
            let response = app.clone().oneshot(request).await?;
            let status = response.status();
            let answer = response.into_body().collect().await?.to_bytes();
            assert_eq!(status.is_success(), is_taken, "{path}: {status} {answer:?}");
            assert_eq!(status.is_client_error(), !is_taken, "{path}: {status}");
            let rows = stored.rows_for_table(table);
            assert_eq!(rows.is_empty(), !is_taken, "{path}: {rows:?}");
            stored.clear();
        }
    }
    Ok(())
}
