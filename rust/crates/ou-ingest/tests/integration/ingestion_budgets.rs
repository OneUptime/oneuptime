//! What a sender over an ingestion budget is told, surface by surface, as
//! Node told it: one that sends a single signal is refused, for good when the
//! day is used up and until a retry for a rate; of one that may send several,
//! only the signal over its budget is dropped. And what each batch counts.

use crate::otlp_service::Pipeline;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_ingest::auth::{TelemetryKeyPolicy, TelemetryState};
use ou_ingest::probe_syslog_budgets::HeldBatch;
use ou_ingest::{compatible, secondary};
use ou_telemetry::auth::{
    BudgetCharge, BudgetLimits, BudgetRefusal, BudgetSignal, ChargedScope, InMemoryBudgetGate,
    IngestionBudgetGate,
};
use ou_telemetry::billable::estimate_row_bytes;
use ou_telemetry::kept_times::keep_fixed_times;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn post(
    app: &axum::Router,
    uri: &str,
    body: impl Into<Body>,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("x-oneuptime-token", "a-key")
                .header("content-type", "application/json")
                .body(body.into())?,
        )
        .await?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, headers, body))
}

fn loki_push() -> String {
    json!({ "streams": [{
        "stream": { "app": "shop" },
        "values": [["1700000000000000000", "order placed"]],
    }] })
    .to_string()
}

#[tokio::test]
async fn a_surface_of_one_signal_is_refused_for_good_once_the_day_is_used_up() -> TestResult {
    keep_fixed_times();
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "p1", "a-key"));
    let gate = Arc::new(InMemoryBudgetGate::new());
    let app = compatible::router(state.with_budget_gate(Arc::clone(&gate) as _));

    let limit = |daily_bytes, rate_bytes_per_sec| BudgetLimits {
        daily_bytes,
        rate_bytes_per_sec,
    };
    // The day is used up: 403, which no client sends again, and no time to.
    gate.set_project_signal_limits("p1", BudgetSignal::Logs, limit(Some(1), None));
    let (status, headers, body) = post(&app, "/loki/api/v1/push", loki_push()).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(headers.get(header::RETRY_AFTER).is_none());
    assert_eq!(body["error"], "daily-budget-exhausted");
    assert!(body["message"].as_str().is_some_and(|m| !m.is_empty()));
    let resets_at = body["resetsAt"].as_str().ok_or("when it resets")?;
    assert!(resets_at.ends_with(":00.000Z"), "{resets_at}");
    assert!(body.get("retryAfterSeconds").is_none());

    // Faster than its rate: 429, and when to send it again.
    gate.set_project_signal_limits("p1", BudgetSignal::Logs, limit(None, Some(1)));
    let (status, headers, body) = post(&app, "/loki/api/v1/push", loki_push()).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["error"], "rate-limited");
    assert_eq!(
        headers.get(header::RETRY_AFTER).map(|v| v.as_bytes()),
        Some(body["retryAfterSeconds"].to_string().as_bytes())
    );
    assert!(buffer.rows_for_table("LogItemV3").is_empty());

    // Prometheus, whose own answers are in plain text, says it the same way.
    gate.set_project_signal_limits("p1", BudgetSignal::Metrics, limit(Some(1), None));
    let mut series = ou_ingest::wire::ProtoWriter::new();
    let mut label = ou_ingest::wire::ProtoWriter::new();
    label.write_string_field(1, "__name__");
    label.write_string_field(2, "up");
    series.write_bytes_field(1, &label.into_bytes());
    let mut sample = ou_ingest::wire::ProtoWriter::new();
    sample.write_f64_field(1, 1.0);
    sample.write_varint_field(2, 1_700_000_000_000);
    series.write_bytes_field(2, &sample.into_bytes());
    let mut write = ou_ingest::wire::ProtoWriter::new();
    write.write_bytes_field(1, &series.into_bytes());
    let (status, _, body) = post(&app, "/prometheus/api/v1/write", write.into_bytes()).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"], "daily-budget-exhausted");
    Ok(())
}

#[tokio::test]
async fn of_several_signals_only_the_one_over_its_budget_is_dropped() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "p1", "a-key"));
    let gate = Arc::new(InMemoryBudgetGate::new());
    gate.set_project_signal_limits(
        "p1",
        BudgetSignal::Logs,
        BudgetLimits {
            daily_bytes: Some(1),
            rate_bytes_per_sec: None,
        },
    );
    let app = compatible::router(state.with_budget_gate(gate));
    // A HEC batch of a log and a metric event, and the logs are used up.
    let (status, _, body) = post(
        &app,
        "/services/collector/event",
        concat!(
            r#"{"event":"order placed"}"#,
            r#"{"event":"metric","fields":{"metric_name":"cpu.load","_value":0.75}}"#
        ),
    )
    .await?;
    assert_eq!((status, &body["code"]), (StatusCode::OK, &json!(0)));
    assert!(buffer.rows_for_table("LogItemV3").is_empty());
    assert_eq!(buffer.rows_for_table("MetricItemV3").len(), 1);

    // Datadog's agent is not made to send the same logs again all day.
    let logs = r#"[{"message":"order placed"}]"#;
    let (status, _, _) = post(&app, "/datadog/api/v2/logs", logs).await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(buffer.rows_for_table("LogItemV3").is_empty());
    Ok(())
}

/// A gate that notes what it was asked, and counts it unless it is one that refuses.
#[derive(Debug, Default)]
pub(crate) struct NotingGate {
    refusal: Option<BudgetRefusal>,
    asked: Mutex<Vec<(BudgetSignal, u64)>>,
    /// What each batch counted as it arrived, and what it was settled to.
    settled: Mutex<Vec<(u64, u64)>>,
}

impl NotingGate {
    pub(crate) fn refusing(refusal: BudgetRefusal) -> Self {
        Self {
            refusal: Some(refusal),
            ..Self::default()
        }
    }

    pub(crate) fn asked(&self) -> Vec<(BudgetSignal, u64)> {
        self.asked.lock().clone()
    }

    pub(crate) fn settled(&self) -> Vec<(u64, u64)> {
        self.settled.lock().clone()
    }
}

#[async_trait]
impl IngestionBudgetGate for NotingGate {
    async fn admit(
        &self,
        project_id: &str,
        _ingestion_key_id: &str,
        signal: BudgetSignal,
        bytes: u64,
    ) -> Result<Option<BudgetCharge>, BudgetRefusal> {
        self.asked.lock().push((signal, bytes));
        if let Some(refusal) = &self.refusal {
            return Err(refusal.clone());
        }
        Ok(Some(BudgetCharge {
            day_id: "20261214T0000Z".to_string(),
            counted_bytes: bytes,
            scopes: vec![ChargedScope {
                scope: "project",
                scope_id: project_id.to_string(),
                signal_slug: signal.slug().to_string(),
                warning_bytes: None,
            }],
        }))
    }

    async fn settle_charge(&self, charge: &BudgetCharge, stored_bytes: u64) {
        self.settled
            .lock()
            .push((charge.counted_bytes, stored_bytes));
    }
}

#[tokio::test]
async fn security_events_count_against_their_own_budget_at_the_rows_they_store() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    let project = "4f7a1c9e-3b5d-4e6f-8a9b-0c1d2e3f4a5b";
    store.upsert_key(TelemetryKeyPolicy::server("k1", project, "a-key"));
    let gate = Arc::new(NotingGate::default());
    let pipeline = Pipeline::in_memory()?;
    let app = secondary::router(
        state
            .with_budget_gate(Arc::clone(&gate) as _)
            .with_otlp_service(Arc::clone(&pipeline.service)),
    );
    let events = json!([
        { "message": "login failed", "severity": "High", "user": { "name": "ada" } },
        { "message": "login succeeded", "severity": "Low", "user": { "name": "ada" } },
    ])
    .to_string();
    let arrived = u64::try_from(events.len())?;
    let (status, _, body) = post(&app, "/security-events/v1/ingest", events).await?;
    assert_eq!((status, &body["ingested"]), (StatusCode::OK, &json!(2)));

    let rows = buffer.rows_for_table("SecurityEventItemV1");
    let stored: u64 = rows.iter().map(estimate_row_bytes).sum();
    assert!(stored > 0);
    assert_eq!(gate.asked(), [(BudgetSignal::SecurityEvents, arrived)]);
    assert_eq!(gate.settled(), [(arrived, stored)]);
    Ok(())
}

#[tokio::test]
async fn a_probes_syslog_is_dropped_for_the_projects_over_their_budget_alone() -> TestResult {
    // Each log of the batch: its project, the service it is filed under, what it counts as it
    // arrived (the line the device sent), and its row.
    let line = |project: &str, service: &str, body: &str| {
        (
            project.to_string(),
            service.to_string(),
            body.len() as u64,
            json!({
                "projectId": project,
                "primaryEntityId": service,
                "primaryEntityType": "OpenTelemetry",
                "attributes": { "oneuptime.service.name": service },
                "body": body,
            }),
        )
    };
    let batch = vec![
        line("p1", "switch-1", "link down"),
        line("p2", "router-9", "bgp neighbor lost"),
        line("p1", "switch-2", "link up"),
    ];
    let shares = || {
        batch
            .iter()
            .map(|(project, _, bytes, _)| (project.clone(), *bytes))
            .collect::<Vec<_>>()
    };
    // The logs a hold admits, and their rows recorded as stored.
    let admit_all = |held: &mut HeldBatch<'_>| -> Vec<String> {
        let mut admitted = Vec::new();
        for (project, service, _, row) in &batch {
            if let Some(metered) = held.admit(project, service, "OpenTelemetry", service) {
                held.record_row(project, metered, row);
                admitted.push(project.clone());
            }
        }
        admitted
    };
    let gate = InMemoryBudgetGate::new();
    // Over its day, and far over its rate: only the day drops it.
    gate.set_project_signal_limits(
        "p2",
        BudgetSignal::Logs,
        BudgetLimits {
            daily_bytes: Some(1),
            rate_bytes_per_sec: None,
        },
    );
    let mut held = HeldBatch::of(&gate, shares()).await;
    assert!(held.is_admitted("p1") && !held.is_admitted("p2"));
    assert_eq!(admit_all(&mut held), ["p1", "p1"]);

    // Each project's share is counted as it arrived, then at what it stored.
    let noting = NotingGate::default();
    let mut held = HeldBatch::of(&noting, shares()).await;
    assert_eq!(admit_all(&mut held), ["p1", "p2", "p1"]);
    held.settle(true).await;
    let stored = |rows: &[&Value]| -> u64 { rows.iter().map(|row| estimate_row_bytes(*row)).sum() };
    let arrived = |of: &[usize]| -> u64 { of.iter().map(|at| batch[*at].2).sum() };
    let (p1, p2) = ([&batch[0].3, &batch[2].3], [&batch[1].3]);
    assert_eq!(
        noting.settled(),
        [
            (arrived(&[0, 2]), stored(&p1)),
            (arrived(&[1]), stored(&p2)),
        ]
    );

    // A batch that could not be stored counts nothing: the probe sends it again.
    let noting = NotingGate::default();
    let mut held = HeldBatch::of(&noting, shares()).await;
    admit_all(&mut held);
    held.settle(false).await;
    assert_eq!(
        noting.settled(),
        [(arrived(&[0, 2]), 0), (arrived(&[1]), 0)]
    );
    Ok(())
}
