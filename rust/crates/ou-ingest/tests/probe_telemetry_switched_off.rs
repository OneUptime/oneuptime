//! With telemetry ingestion switched off (`DISABLE_TELEMETRY_INGESTION`), the flows and the
//! syslog a probe forwards are answered `200 {}` and dropped, before their batch is read or their
//! probe asked for, and counted as refused (`telemetry.ingest.rejected.count{reason="disabled"}`),
//! as Node's `TelemetryIngestionDisabled.middleware` did on both routes (#15347). The counters
//! are this process's, and nextest runs each test in a process of its own.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_ingest::probe_ingest::{self, ProbeIngestState, ProbeRecord};
use ou_runtime::app_metrics::telemetry_ingest::REJECTED_COUNT;
use ou_telemetry::auth::TelemetryIngestionSwitch;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn post(
    app: &axum::Router,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))?,
        )
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&bytes)?))
}

fn switched_off() -> f64 {
    REJECTED_COUNT.sum_of(&[
        ("telemetry.signal", "all"),
        ("telemetry.surface", "http"),
        ("reason", "disabled"),
    ])
}

#[tokio::test]
async fn a_probes_flows_and_syslog_are_dropped_while_ingestion_is_switched_off() -> TestResult {
    let (state, _jobs, buffer) = ProbeIngestState::in_memory();
    state.register_probe(ProbeRecord {
        id: "probe-1".to_string(),
        key: "probe-secret-888".to_string(),
        project_id: Some("proj-1".to_string()),
        name: "US-East".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    let switch = Arc::new(TelemetryIngestionSwitch::new(true));
    let app = probe_ingest::router(state.with_ingestion_switch(switch.clone()));
    let flows = json!({
        "probeId": "probe-1",
        "probeKey": "probe-secret-888",
        "flowRecords": [{"srcIp": "10.0.0.1", "bytes": 1024}]
    });
    let syslog = json!({
        "probeId": "probe-1",
        "probeKey": "probe-secret-888",
        "syslogMessages": ["<134>1 2026-03-01T00:00:00Z sw1 bgp - - - neighbor up"]
    });

    // Switched off: answered, dropped and counted, whatever the batch or the probe.
    assert_eq!(
        post(&app, "/probe/network-flow", flows.clone()).await?,
        (StatusCode::OK, json!({}))
    );
    assert_eq!(
        post(&app, "/probe/syslog", syslog.clone()).await?,
        (StatusCode::OK, json!({}))
    );
    assert_eq!(
        post(
            &app,
            "/probe-ingest/probe/syslog",
            json!({"probeKey": "wrong"})
        )
        .await?,
        (StatusCode::OK, json!({}))
    );
    assert!(buffer.rows_for_table("NetworkFlowV1").is_empty());
    assert!(buffer.rows_for_table("LogItemV3").is_empty());
    assert_eq!(switched_off(), 3.0);

    // Switched on again: taken in as before. The syslog reaches its route, no longer answered
    // and dropped: an ingest with no database to file it under its devices' services refuses
    // it as not stored, for the probe to send again (`probe_syslog_filed_and_read`).
    switch.set_disabled(false);
    assert_eq!(
        post(&app, "/probe/network-flow", flows).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        post(&app, "/probe/syslog", syslog).await?.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(buffer.rows_for_table("NetworkFlowV1").len(), 1);
    assert!(buffer.rows_for_table("LogItemV3").is_empty());
    assert_eq!(switched_off(), 3.0);
    Ok(())
}
