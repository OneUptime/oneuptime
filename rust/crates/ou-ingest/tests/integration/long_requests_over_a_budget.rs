//! A long request is held to its budget before it is read, so that one over a budget costs no
//! more than its refusal. Who sends it is answered as with a short request, which is read first,
//! and it counts the same: what it came to, unpacked.

use crate::ingestion_budgets::NotingGate;
use crate::otlp_service::Pipeline;
use crate::prometheus_remote_write::{message, write_types, written, Entry, VERSION_2};
use crate::shared_texts::PROTOBUF;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::DateTime;
use http_body_util::BodyExt;
use ou_ingest::auth::{MemoryIngestBuffer, TelemetryKeyPolicy, TelemetryState};
use ou_ingest::wire::hmac_sha1_hex;
use ou_ingest::{compatible, secondary};
use ou_runtime::turns::BYTES_IN_PLACE;
use ou_telemetry::auth::{
    BudgetLimits, BudgetRefusal, BudgetRefusalKind, BudgetScope, BudgetSignal, InMemoryBudgetGate,
    IngestionBudgetGate,
};
use ou_telemetry::kept_times::keep_fixed_times;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const JSON: &str = "application/json";
const TEXT: &str = "text/plain";
/// The records of a request that is long, whoever sends it.
const MANY: usize = 3_000;

/// Who sends telemetry in a format of its own, all of one signal.
struct Sender {
    router: fn(TelemetryState) -> Router,
    uri: &'static str,
    content_type: &'static str,
    signal: BudgetSignal,
    /// Where the records of its requests are stored.
    table: &'static str,
    /// A request with so many records.
    request: fn(usize) -> Vec<u8>,
    /// What it is answered when its request is dropped: none when it is told so.
    dropped: Option<(StatusCode, Value)>,
}

impl Sender {
    /// A request as long as one with so many records, that cannot be read. Text always can: there
    /// it holds nothing.
    fn unreadable(&self, records: usize) -> Vec<u8> {
        let mut request = (self.request)(records);
        if self.content_type == TEXT {
            request.fill(b'\n');
        } else {
            request.pop();
        }
        request
    }
}

/// A list with `record` in it so many times.
fn listed(open: &str, record: &str, records: usize, close: &str) -> Vec<u8> {
    let records = vec![record; records].join(",");
    [open, &records, close].concat().into_bytes()
}

fn samples(records: usize, is_v2: bool) -> Vec<u8> {
    let sample = Entry {
        labels: vec![("__name__", "cpu_load"), ("host", "web-1")],
        sample: Some((0.75, 1_766_500_000_000)),
        ..Entry::default()
    };
    written(&vec![sample; records], is_v2)
}

fn senders() -> Vec<Sender> {
    let prometheus = |content_type, request| Sender {
        router: compatible::router,
        uri: "/prometheus/api/v1/write",
        content_type,
        signal: BudgetSignal::Metrics,
        table: "MetricItemV3",
        request,
        dropped: None,
    };
    let datadog = |uri, signal, table, request, dropped| Sender {
        router: compatible::router,
        uri,
        content_type: JSON,
        signal,
        table,
        request,
        dropped: Some(dropped),
    };
    let splunk = |uri, content_type, request| Sender {
        router: compatible::router,
        uri,
        content_type,
        signal: BudgetSignal::Logs,
        table: "LogItemV3",
        request,
        dropped: Some((StatusCode::OK, json!({ "text": "Success", "code": 0 }))),
    };
    let logs = |router, uri, request| Sender {
        router,
        uri,
        content_type: JSON,
        signal: BudgetSignal::Logs,
        table: "LogItemV3",
        request,
        dropped: None,
    };
    vec![
        prometheus(PROTOBUF, |records| samples(records, false)),
        prometheus(VERSION_2, |records| samples(records, true)),
        logs(compatible::router, "/loki/api/v1/push", |records| {
            let open = r#"{"streams":[{"stream":{"app":"shop"},"values":["#;
            let line = r#"["1766500000000000000","order 4711 placed and paid"]"#;
            listed(open, line, records, "]}]}")
        }),
        datadog(
            "/datadog/api/v2/logs",
            BudgetSignal::Logs,
            "LogItemV3",
            |records| {
                listed(
                    "[",
                    r#"{"message":"order 4711 placed and paid"}"#,
                    records,
                    "]",
                )
            },
            (StatusCode::ACCEPTED, json!({})),
        ),
        datadog(
            "/datadog/api/v1/series",
            BudgetSignal::Metrics,
            "MetricItemV3",
            |records| {
                let series = r#"{"metric":"cpu.load","points":[[1766500000,0.75]]}"#;
                listed(r#"{"series":["#, series, records, "]}")
            },
            (StatusCode::ACCEPTED, json!({ "status": "ok" })),
        ),
        datadog(
            "/datadog/v0.4/traces",
            BudgetSignal::Traces,
            "SpanItemV3",
            |records| {
                let span = r#"{"name":"pay","service":"shop","trace_id":101,"span_id":202}"#;
                listed("[[", span, records, "]]")
            },
            (StatusCode::OK, json!({ "rate_by_service": {} })),
        ),
        splunk("/services/collector/event", JSON, |records| {
            listed(
                "[",
                r#"{"event":"order 4711 placed and paid"}"#,
                records,
                "]",
            )
        }),
        splunk("/services/collector/raw", TEXT, |records| {
            "order 4711 placed and paid\n".repeat(records).into_bytes()
        }),
        logs(secondary::router, "/fluentd/v1/logs", |records| {
            listed(
                "[",
                r#"{"message":"order 4711 placed and paid"}"#,
                records,
                "]",
            )
        }),
        logs(secondary::router, "/syslog/v1/logs", |records| {
            let line =
                r#""<34>1 2025-12-23T14:26:40Z web-1 shop - - - order 4711 placed and paid""#;
            listed(r#"{"messages":["#, line, records, "]}")
        }),
        logs(secondary::router, "/vercel/v1/logs", |records| {
            listed(
                "[",
                r#"{"message":"order 4711 placed and paid"}"#,
                records,
                "]",
            )
        }),
    ]
}

/// A server that holds its senders to `gate`, and what it stores.
fn server_of(gate: Arc<dyn IngestionBudgetGate>) -> (TelemetryState, Arc<MemoryIngestBuffer>) {
    keep_fixed_times();
    let (state, keys, stored, _, _) = TelemetryState::in_memory();
    keys.upsert_key(TelemetryKeyPolicy::server("k1", "p1", "a-key"));
    (state.with_budget_gate(gate), stored)
}

/// What `sender` is answered to `request`: the status, when to send it again, and the body.
async fn answer_to(
    state: &TelemetryState,
    sender: &Sender,
    request: &[u8],
) -> TestResult<(StatusCode, Option<String>, Value)> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(sender.uri)
        .header("x-oneuptime-token", "a-key")
        .header("x-vercel-signature", hmac_sha1_hex(b"a-key", request))
        .header(header::CONTENT_TYPE, sender.content_type)
        .body(Body::from(request.to_vec()))?;
    let answer = (sender.router)(state.clone()).oneshot(request).await?;
    let retry_after = answer.headers().get(header::RETRY_AFTER);
    let retry_after = retry_after.map(|at| at.to_str().map(String::from));
    let (status, retry_after) = (answer.status(), retry_after.transpose()?);
    let body = answer.into_body().collect().await?.to_bytes();
    let text = String::from_utf8_lossy(&body);
    let body = serde_json::from_str(&text).unwrap_or_else(|_| json!(text));
    Ok((status, retry_after, body))
}

fn bytes_of(request: &[u8]) -> u64 {
    request.len() as u64
}

#[tokio::test]
async fn one_over_a_budget_is_not_read_and_its_sender_is_answered_as_for_a_short_one() -> TestResult
{
    let refused = |kind, retry_after_seconds| BudgetRefusal {
        kind,
        scope: BudgetScope::ProjectSignal,
        message: "The project sends too much.".to_string(),
        resets_at: DateTime::from_timestamp(1_766_534_400, 0).unwrap_or_default(),
        retry_after_seconds,
    };
    let used_up = refused(BudgetRefusalKind::DailyBudgetExhausted, None);
    let too_fast = refused(BudgetRefusalKind::RateLimited, Some(7));
    let (message, resets_at) = ("The project sends too much.", "2025-12-24T00:00:00.000Z");
    let used_up_day = (
        StatusCode::FORBIDDEN,
        None,
        json!({ "error": "daily-budget-exhausted", "message": message, "resetsAt": resets_at }),
    );
    let over_its_rate = (
        StatusCode::TOO_MANY_REQUESTS,
        Some("7".to_string()),
        json!({
            "error": "rate-limited",
            "message": message,
            "resetsAt": resets_at,
            "retryAfterSeconds": 7,
        }),
    );
    for sender in senders() {
        let answers = match &sender.dropped {
            None => vec![
                (&used_up, used_up_day.clone()),
                (&too_fast, over_its_rate.clone()),
            ],
            // Who isn't told is held to no rate.
            Some((status, body)) => vec![(&used_up, (*status, None, body.clone()))],
        };
        for (refusal, expected) in answers {
            let gate = Arc::new(NotingGate::refusing(refusal.clone()));
            let (state, stored) = server_of(gate.clone());
            let short = (sender.request)(1);
            let (long, unreadable) = ((sender.request)(MANY), sender.unreadable(MANY));
            assert!(short.len() <= BYTES_IN_PLACE && unreadable.len() > BYTES_IN_PLACE);
            for request in [&short, &long, &unreadable] {
                let answer = answer_to(&state, &sender, request).await?;
                assert_eq!(answer, expected, "{}: {} bytes", sender.uri, request.len());
            }
            let counted = [short, long, unreadable].map(|sent| (sender.signal, bytes_of(&sent)));
            assert_eq!(gate.asked(), counted, "{}", sender.uri);

            // A mistake in a short one is answered as what it is, and counts nothing.
            let (status, ..) = answer_to(&state, &sender, &sender.unreadable(1)).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{}", sender.uri);
            assert_eq!(gate.asked().len(), counted.len(), "{}", sender.uri);
            assert!(stored.rows_for_table(sender.table).is_empty());
        }
    }
    Ok(())
}

#[tokio::test]
async fn one_within_its_budget_counts_once_and_nothing_when_it_cannot_be_read() -> TestResult {
    for sender in senders() {
        let gate = Arc::new(NotingGate::default());
        let (state, stored) = server_of(gate.clone());
        let (long, unreadable) = ((sender.request)(MANY), sender.unreadable(MANY));
        let (status, ..) = answer_to(&state, &sender, &long).await?;
        assert!(status.is_success(), "{}: {status}", sender.uri);
        let rows = stored.rows_for_table(sender.table).len();
        assert_eq!(rows, MANY, "{}", sender.uri);
        assert_eq!(gate.settled(), [], "{}", sender.uri);

        let refused = answer_to(&state, &sender, &unreadable).await?;
        assert_eq!(refused.0, StatusCode::BAD_REQUEST, "{}", sender.uri);
        let short = answer_to(&state, &sender, &sender.unreadable(1)).await?;
        assert_eq!(refused, short, "{}", sender.uri);
        let counted = [&long, &unreadable].map(|sent| (sender.signal, bytes_of(sent)));
        assert_eq!(gate.asked(), counted, "{}", sender.uri);
        let given_back = [(bytes_of(&unreadable), 0)];
        assert_eq!(gate.settled(), given_back, "{}", sender.uri);
    }
    Ok(())
}

/// The pipeline settles what a long request was counted at as it does for any other: at the rows
/// it stored.
#[tokio::test]
async fn one_that_is_stored_counts_the_rows_it_became() -> TestResult {
    let gate = Arc::new(NotingGate::default());
    let (state, _) = server_of(gate.clone());
    let mut pipeline = Pipeline::in_memory()?;
    let service = Arc::get_mut(&mut pipeline.service).ok_or("a pipeline that is in use")?;
    service.budget_gate = gate.clone();
    let state = state.with_otlp_service(Arc::clone(&pipeline.service));
    for sender in senders() {
        let long = (sender.request)(MANY);
        let (status, ..) = answer_to(&state, &sender, &long).await?;
        assert!(status.is_success(), "{}: {status}", sender.uri);
        let (asked, settled) = (gate.asked(), gate.settled());
        assert_eq!(asked.last(), Some(&(sender.signal, bytes_of(&long))));
        assert_eq!(asked.len(), settled.len(), "{}", sender.uri);
        let at_what_it_stored = settled
            .last()
            .is_some_and(|(counted, stored)| *counted == bytes_of(&long) && *stored > 0);
        assert!(at_what_it_stored, "{}: {settled:?}", sender.uri);
    }
    Ok(())
}

/// Prometheus sends the types of its metrics on their own, a long list of them by the minute. They
/// count toward no budget, and are known when its samples are stored again.
#[tokio::test]
async fn the_types_of_metrics_are_taken_whatever_became_of_the_budget() -> TestResult {
    let day = BudgetLimits {
        daily_bytes: Some(1),
        rate_bytes_per_sec: None,
    };
    let used_up = Arc::new(InMemoryBudgetGate::new());
    used_up.set_project_signal_limits("p1", BudgetSignal::Metrics, day);
    let (state, stored) = server_of(used_up);
    let prometheus = &senders()[0];
    let types = message(|request| write_types(request, vec![("cpu_load", "counter"); 2 * MANY]));
    assert!(types.len() > BYTES_IN_PLACE);
    let (status, ..) = answer_to(&state, prometheus, &types).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, ..) = answer_to(&state, prometheus, &samples(MANY, false)).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(stored.rows_for_table("MetricItemV3").is_empty());

    let state = state.with_budget_gate(Arc::new(InMemoryBudgetGate::new()));
    let (status, ..) = answer_to(&state, prometheus, &samples(1, false)).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let rows = stored.rows_for_table("MetricItemV3");
    let types: Vec<&Value> = rows.iter().map(|row| &row["metricPointType"]).collect();
    assert_eq!(types, ["Sum"]);
    Ok(())
}

/// Whose budget Splunk's events are held to is known once they are read, where one of them may be
/// a metric, however its sender writes the word.
#[tokio::test]
async fn a_metric_among_many_logs_is_stored_though_the_day_of_the_logs_is_used_up() -> TestResult {
    let day = BudgetLimits {
        daily_bytes: Some(1),
        rate_bytes_per_sec: None,
    };
    let senders = senders();
    let splunk = senders
        .iter()
        .find(|sender| sender.uri == "/services/collector/event")
        .ok_or("no Splunk")?;
    for word in ["metric", r"\u006detric", r"me\u0074ric"] {
        let used_up = Arc::new(InMemoryBudgetGate::new());
        used_up.set_project_signal_limits("p1", BudgetSignal::Logs, day);
        let (state, stored) = server_of(used_up);
        let metric =
            format!(r#",{{"event":"{word}","fields":{{"metric_name":"cpu","_value":0.75}}}}]"#);
        let mut events = (splunk.request)(MANY);
        events.pop();
        events.extend(metric.bytes());
        let answer = answer_to(&state, splunk, &events).await?;
        assert_eq!(answer.0, StatusCode::OK, "{word}: {}", answer.2);
        assert!(stored.rows_for_table("LogItemV3").is_empty(), "{word}");
        assert_eq!(stored.rows_for_table("MetricItemV3").len(), 1, "{word}");
    }
    Ok(())
}

/// Vercel tests a drain, and Datadog's Agent its connection, with a request that holds nothing.
#[tokio::test]
async fn a_test_of_the_connection_is_taken_whatever_became_of_the_budget() -> TestResult {
    let mut taken = 0;
    for sender in senders() {
        if !["/vercel/v1/logs", "/datadog/api/v2/logs"].contains(&sender.uri) {
            continue;
        }
        let gate = Arc::new(NotingGate::refusing(BudgetRefusal {
            kind: BudgetRefusalKind::DailyBudgetExhausted,
            scope: BudgetScope::ProjectTotal,
            message: String::new(),
            resets_at: DateTime::default(),
            retry_after_seconds: None,
        }));
        let (state, _) = server_of(gate.clone());
        let (status, ..) = answer_to(&state, &sender, b"[]").await?;
        assert!(status.is_success(), "{}: {status}", sender.uri);
        assert_eq!(gate.asked(), [], "{}", sender.uri);
        taken += 1;
    }
    assert_eq!(taken, 2);
    Ok(())
}
