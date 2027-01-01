//! Requests that are read at the same time share the memory there is for them
//! (`TELEMETRY_DECODE_MAX_INFLIGHT_BYTES`), whichever protocol they come by: one that does not fit
//! beside the others waits, and one that turns out to take more than is left is to come again.

use crate::shared_texts::{answer, sent, Sent, TestResult, JSON, PROJECT, PROTOBUF};
use crate::small_records::{requests, Records};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use ou_ingest::probe_ingest::{self, ProbeIngestState, ProbeRecord};
use ou_telemetry::decode_budget::{self, TelemetryDecodeByteBudget};
use serde_json::json;
use std::time::Duration;
use tower::ServiceExt as _;

/// A message as Pub/Sub pushes it.
fn pushed(text: &str) -> Sent {
    let push = json!({ "message": { "messageId": "1", "data": BASE64_STD.encode(text) } });
    let push = push.to_string().into_bytes();
    sent("/gcp-pubsub/v1/logs", JSON, push, "LogItemV3")
}

/// Two routes whose requests are too small to come to much.
fn small_requests() -> [Sent; 2] {
    // An agent that says only which one it is.
    let agent = [&[0x0a, 16], [7; 16].as_slice()].concat();
    [
        pushed("paid"),
        sent("/opamp/v1", PROTOBUF, agent, "LogItemV3"),
    ]
}

async fn until_one_waits(budget: &TelemetryDecodeByteBudget) {
    while budget.waiting_count() == 0 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[tokio::test]
async fn a_request_waits_until_others_leave_room_for_it() -> TestResult {
    let few = Records {
        objects: 3,
        lines: 3,
        messages: 3,
    };
    let budget = decode_budget::global();
    // Others hold all that there is, or those of its project all that one may have.
    let all_of_a_project = budget.max_bytes() / 4 * 3;
    // Every protocol that has it wrong is named.
    let mut wrong = Vec::new();
    let mut all = Vec::new();
    for others in [
        (None, budget.max_bytes()),
        (Some(PROJECT), all_of_a_project),
    ] {
        let requests = requests(&few)?.into_iter().chain(small_requests());
        all.extend(requests.map(|request| (others, request)));
    }
    for ((project, held), request) in all {
        let whose = project.map_or("others", |_| "others of its project");
        let named = format!(
            "{} as {}, beside {whose},",
            request.uri, request.content_type
        );
        let others = budget.acquire_of(project, held, None).await?;
        let answering = answer(request);
        tokio::pin!(answering);
        tokio::select! {
            answer = &mut answering => {
                wrong.push(format!("{named} does not wait: {:?}", answer?));
                continue;
            }
            () = until_one_waits(&budget) => {}
        }
        drop(others);
        let (status, answer, _) = answering.await?;
        if status.is_server_error() {
            wrong.push(format!("{named} after it waited: {status} {answer}"));
        }
        if budget.in_flight_bytes() != 0 {
            wrong.push(format!("{named} keeps {} bytes", budget.in_flight_bytes()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[tokio::test]
async fn a_request_that_takes_more_than_is_left_is_to_come_again() -> TestResult {
    // Each of them is short, and comes to a few megabytes.
    let records = Records {
        objects: 10_000,
        lines: 2_500,
        messages: 10_000,
    };
    let budget = decode_budget::configure(1024 * 1024);
    let _others = budget.acquire(1, None).await?;
    // A message is one record, and its entry may hold many values.
    let entry = pushed(&format!(r#"{{"labels":{}}}"#, records.list()));
    let mut wrong = Vec::new();
    for request in requests(&records)?.into_iter().chain([entry]) {
        let named = format!("{} as {}", request.uri, request.content_type);
        let (status, answer, rows) = answer(request).await?;
        let says_why = answer.contains("Send this one again in a few seconds.");
        if status != StatusCode::SERVICE_UNAVAILABLE || !says_why || rows != 0 {
            let answer: String = answer.chars().take(200).collect();
            wrong.push(format!("{named}: {status}, {rows} rows stored, {answer}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(budget.in_flight_bytes(), 1);
    Ok(())
}

/// What a probe collected from a vCenter, a host or a storage array is telemetry too.
#[tokio::test]
async fn what_a_probe_collected_waits_until_others_leave_room_for_it() -> TestResult {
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
    let probes = probe_ingest::router(state);
    let budget = decode_budget::global();
    let others = budget.acquire(budget.max_bytes(), None).await?;
    let collection = Request::post("/probe/host/collection")
        .header("x-oneuptime-probe-id", "p-1")
        .header("x-oneuptime-probe-key", "probe-key-1")
        .body(Body::from(r#"{"hosts":[{"name":"db-1"}]}"#))?;
    let answering = probes.oneshot(collection);
    tokio::pin!(answering);
    tokio::select! {
        answer = &mut answering => return Err(format!("it does not wait: {:?}", answer?).into()),
        () = until_one_waits(&budget) => {}
    }
    assert!(jobs.snapshot().is_empty());
    drop(others);
    assert_eq!(answering.await?.status(), StatusCode::OK);
    assert_eq!((jobs.snapshot().len(), budget.in_flight_bytes()), (1, 0));
    Ok(())
}
