//! What a probe collected is queued with its readings as the text that was sent, which takes a
//! few times its length and no more.

use crate::shared_texts::TestResult;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use flate2::write::GzEncoder;
use flate2::Compression;
use ou_ingest::auth::MemoryJobEnqueuer;
use ou_ingest::probe_ingest::{self, ProbeIngestState, ProbeRecord};
use ou_telemetry::decode_budget;
use serde_json::{json, Value};
use std::io::Write as _;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;

/// The probes' routes, and the jobs they queue.
fn probes() -> (Router, Arc<MemoryJobEnqueuer>) {
    let (state, jobs, _buffer) = ProbeIngestState::in_memory();
    state.register_probe(ProbeRecord {
        id: "p-1".to_string(),
        key: "probe-key-1".to_string(),
        project_id: Some("proj-1".to_string()),
        name: "Probe".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    (probe_ingest::router(state), jobs)
}

/// Sends the report of a collection: how it is answered.
async fn report(
    probes: &Router,
    kind: &str,
    encoding: &str,
    body: impl Into<Body>,
) -> Result<StatusCode, Box<dyn std::error::Error>> {
    let request = Request::post(format!("/probe/{kind}/collection"))
        .header("x-oneuptime-probe-id", "p-1")
        .header("x-oneuptime-probe-key", "probe-key-1")
        .header("content-type", "application/json")
        .header("content-encoding", encoding)
        .body(body.into())?;
    Ok(probes.clone().oneshot(request).await?.status())
}

#[tokio::test]
async fn what_a_probe_read_is_queued_as_the_text_that_was_sent() -> TestResult {
    let (probes, jobs) = probes();
    // Spaces, a number as it was written, and half of an emoji that was cut.
    let metrics = r#"[ {"resource": {}, "scopeMetrics": [{"metrics": [{"name": "a", "gauge": {"dataPoints": [{"asDouble": 1.10}]}}]}]} ]"#;
    let logs = r#"[{"scopeLogs":[{"logRecords":[{"body":{"stringValue":"db \ud83d"}}]}]}]"#;
    let text = format!(
        r#"{{"hostId":"h-1","resourceMetrics":{metrics},"summary":{{"cpuCores":8,"note":"up \ud83d"}},"resourceLogs" : {logs}}}"#
    );
    let mut packed = GzEncoder::new(Vec::new(), Compression::default());
    packed.write_all(text.as_bytes())?;
    let packed = packed.finish()?;
    // A byte that is no UTF-8, in a reading and beside it.
    let mut broken = br#"{"note":"a"#.to_vec();
    broken.extend(b"\xff\",\"resourceMetrics\":[\"b\xff\"]}");
    let whole = json!({
        "hostId": "h-1", "resourceMetrics": metrics, "resourceLogs": logs,
        "summary": { "cpuCores": 8, "note": "up \u{fffd}" },
    });
    let cases: [(&str, Vec<u8>, Value); 6] = [
        ("identity", text.into_bytes(), whole.clone()),
        ("gzip", packed, whole),
        (
            "identity",
            broken,
            json!({ "note": "a\u{fffd}", "resourceMetrics": "[\"b\u{fffd}\"]" }),
        ),
        // What is no list holds no readings.
        (
            "identity",
            br#"{"status":"Failed","resourceMetrics":null,"resourceLogs":{"a":1}}"#.to_vec(),
            json!({ "status": "Failed", "resourceMetrics": null, "resourceLogs": null }),
        ),
        // The last of two lists counts, and a text is none.
        (
            "identity",
            br#"{"resourceMetrics":[1],"resourceMetrics":[2],"resourceLogs":[1],"resourceLogs":"[2]"}"#
                .to_vec(),
            json!({ "resourceMetrics": "[2]", "resourceLogs": null }),
        ),
        ("identity", b"{}".to_vec(), json!({})),
    ];
    for kind in ["host", "vmware", "storage-array", "openstack", "xcp-ng"] {
        for (encoding, body, queued) in &cases {
            jobs.clear();
            let answer = report(&probes, kind, encoding, body.clone()).await?;
            assert_eq!(answer, StatusCode::OK, "{kind}: {queued}");
            let queue = format!("probe-{kind}-collection");
            let expected = json!({ "probeId": "p-1", "kind": kind, "collection": queued });
            let stored = jobs.snapshot();
            let queued: Vec<_> = stored
                .iter()
                .map(|job| (&job.queue, &job.payload))
                .collect();
            assert_eq!(queued, [(&queue, &expected)]);
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_report_that_cannot_be_read_is_not_queued() -> TestResult {
    let (probes, jobs) = probes();
    let many = "0,".repeat(1_000_001);
    let cases = [
        ("".to_string(), StatusCode::BAD_REQUEST),
        ("[]".to_string(), StatusCode::BAD_REQUEST),
        (
            r#"{"resourceMetrics":[{]}"#.to_string(),
            StatusCode::BAD_REQUEST,
        ),
        (
            r#"{"resourceMetrics":[]"#.to_string(),
            StatusCode::BAD_REQUEST,
        ),
        // The rest of a report is held to what other requests are.
        (
            format!(r#"{{"summary":[{many}0]}}"#),
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
    ];
    for (body, expected) in cases {
        let said: String = body.chars().take(40).collect();
        let answer = report(&probes, "vmware", "identity", body).await?;
        assert_eq!(answer, expected, "{said}");
    }
    assert!(jobs.snapshot().is_empty());
    Ok(())
}

/// A large vCenter comes to millions of values.
#[tokio::test]
async fn a_report_needs_room_for_a_few_times_its_length() -> TestResult {
    let (probes, jobs) = probes();
    let point = r#"{"asDouble":1.5,"timeUnixNano":"1798160000000000000"}"#;
    let points = vec![point; 20_000].join(",");
    let body = format!(
        r#"{{"status":"Succeeded","resourceMetrics":[{{"scopeMetrics":[{{"metrics":[{{"name":"a","gauge":{{"dataPoints":[{points}]}}}}]}}]}}]}}"#
    );
    let budget = decode_budget::global();
    // Other requests leave no more than that.
    let left = 5 * body.len();
    let _others = budget.acquire(budget.max_bytes() - left, None).await?;
    let answer = report(&probes, "vmware", "identity", body);
    let answer = tokio::time::timeout(Duration::from_secs(20), answer).await;
    assert_eq!(
        answer.map_err(|_| "it waits for more room")??,
        StatusCode::OK
    );
    assert_eq!(jobs.snapshot().len(), 1);
    assert_eq!(budget.in_flight_bytes(), budget.max_bytes() - left);
    Ok(())
}
