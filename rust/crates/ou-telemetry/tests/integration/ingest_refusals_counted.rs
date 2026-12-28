//! Each request the OTLP key guard refuses is counted in `telemetry.ingest.rejected.count`, as
//! Node's `TelemetryIngestRefusalRecorder` and `TelemetryIngestUnknownKeyRefusals` counted it:
//! under every signal (`all`), the surface it came by and why. The counters are this process's,
//! and nextest runs each test in a process of its own.

use async_trait::async_trait;
use chrono::{Duration, Utc};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use ou_runtime::app_metrics::telemetry_ingest::REJECTED_COUNT;
use ou_telemetry::auth::{
    authorize_before_body, authorize_budget_after_body, BudgetLimits, BudgetSignal,
    InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
    KeyLookupOutcome, TelemetryIngestSurface, TelemetryIngestionKeyPolicy,
    TelemetryIngestionKeyType, HEADER_ONEUPTIME_TOKEN,
};
use ou_telemetry::key_refusals::{self, KeyRefusalBatch, KeyRefusalRecorder, KeyRefusalWriter};
use parking_lot::Mutex;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn headers(pairs: &[(&str, &str)]) -> Result<HeaderMap, Box<dyn std::error::Error>> {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.insert(
            HeaderName::from_bytes(name.as_bytes())?,
            HeaderValue::from_str(value)?,
        );
    }
    Ok(map)
}

fn key(id: &str, key_type: TelemetryIngestionKeyType) -> TelemetryIngestionKeyPolicy {
    TelemetryIngestionKeyPolicy {
        project_id: "project-1".to_string(),
        ingestion_key_id: id.to_string(),
        key_type,
        is_enabled: true,
        expires_at: None,
        allowed_origins: vec!["https://shop.example.com".to_string()],
        pinned_service_name: None,
        requests_per_minute_limit: None,
    }
}

fn rejected(surface: &str, reason: &str) -> f64 {
    REJECTED_COUNT.sum_of(&[
        ("telemetry.signal", "all"),
        ("telemetry.surface", surface),
        ("reason", reason),
    ])
}

struct Guard {
    keys: InMemoryKeyStore,
    rpm: InMemoryRpmLimiter,
    shedder: InMemoryQueueShedder,
}

impl Guard {
    /// The guard's answer to `pairs` on `surface`: whether it refused.
    async fn refuses(
        &self,
        pairs: &[(&str, &str)],
        surface: TelemetryIngestSurface,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let sent = headers(pairs)?;
        Ok(authorize_before_body(
            &sent,
            surface,
            &self.keys,
            &self.rpm,
            &self.shedder,
            Utc::now(),
        )
        .await
        .is_err())
    }
}

#[tokio::test]
async fn each_refusal_of_the_key_guard_is_counted_by_its_surface_and_reason() -> TestResult {
    let guard = Guard {
        keys: InMemoryKeyStore::new(),
        rpm: InMemoryRpmLimiter::new(),
        shedder: InMemoryQueueShedder::new(),
    };
    let logs = TelemetryIngestSurface::OtelLogs;

    // No key, and one no key has.
    assert!(guard.refuses(&[], logs).await?);
    assert!(
        guard
            .refuses(&[(HEADER_ONEUPTIME_TOKEN, "nobody")], logs)
            .await?
    );
    assert_eq!(rejected("otel-logs", "missing"), 1.0);
    assert_eq!(rejected("otel-logs", "unknown"), 1.0);

    // A project that may not send.
    guard.keys.insert_outcome(
        "unpaid",
        KeyLookupOutcome::PaymentRequired("Payment required".to_string()),
    );
    guard.keys.insert_outcome(
        "blocked",
        KeyLookupOutcome::ProjectBlocked("Blocked".to_string()),
    );
    assert!(
        guard
            .refuses(&[(HEADER_ONEUPTIME_TOKEN, "unpaid")], logs)
            .await?
    );
    assert!(
        guard
            .refuses(&[(HEADER_ONEUPTIME_TOKEN, "blocked")], logs)
            .await?
    );
    assert_eq!(rejected("otel-logs", "payment-required"), 1.0);
    assert_eq!(rejected("otel-logs", "project-blocked"), 1.0);

    // A key that could not be read refuses nobody.
    guard.keys.insert_outcome(
        "unreadable",
        KeyLookupOutcome::Unavailable("down".to_string()),
    );
    assert!(
        guard
            .refuses(&[(HEADER_ONEUPTIME_TOKEN, "unreadable")], logs)
            .await?
    );

    // A key switched off, one past its date.
    let mut off = key("k-off", TelemetryIngestionKeyType::Server);
    off.is_enabled = false;
    guard.keys.insert_policy("off", off);
    let mut expired = key("k-expired", TelemetryIngestionKeyType::Server);
    expired.expires_at = Some(Utc::now() - Duration::minutes(1));
    guard.keys.insert_policy("expired", expired);
    assert!(
        guard
            .refuses(&[(HEADER_ONEUPTIME_TOKEN, "off")], logs)
            .await?
    );
    assert!(
        guard
            .refuses(&[(HEADER_ONEUPTIME_TOKEN, "expired")], logs)
            .await?
    );
    assert_eq!(rejected("otel-logs", "key-disabled"), 1.0);
    assert_eq!(rejected("otel-logs", "key-expired"), 1.0);

    // A browser key where only a server key may write, and from a page it does not list.
    guard.keys.insert_policy(
        "browser",
        key("k-browser", TelemetryIngestionKeyType::Browser),
    );
    assert!(
        guard
            .refuses(
                &[(HEADER_ONEUPTIME_TOKEN, "browser")],
                TelemetryIngestSurface::OtelProfiles
            )
            .await?
    );
    assert!(
        guard
            .refuses(
                &[
                    (HEADER_ONEUPTIME_TOKEN, "browser"),
                    ("origin", "https://evil.example.com")
                ],
                logs
            )
            .await?
    );
    assert_eq!(
        rejected("otel-profiles", "browser-key-not-allowed-here"),
        1.0
    );
    assert_eq!(rejected("otel-logs", "origin-not-allowed"), 1.0);

    // A mobile key sent from a web page.
    guard
        .keys
        .insert_policy("mobile", key("k-mobile", TelemetryIngestionKeyType::Mobile));
    assert!(
        guard
            .refuses(
                &[
                    (HEADER_ONEUPTIME_TOKEN, "mobile"),
                    ("origin", "https://shop.example.com")
                ],
                logs
            )
            .await?
    );
    assert_eq!(rejected("otel-logs", "mobile-key-not-allowed-here"), 1.0);

    // A key pinned to one service, registering an agent.
    let mut pinned = key("k-pinned", TelemetryIngestionKeyType::Server);
    pinned.pinned_service_name = Some("checkout".to_string());
    guard.keys.insert_policy("pinned", pinned);
    assert!(
        guard
            .refuses(
                &[(HEADER_ONEUPTIME_TOKEN, "pinned")],
                TelemetryIngestSurface::KubernetesAgentRunner
            )
            .await?
    );
    assert_eq!(
        rejected("kubernetes-agent-runner", "pinned-key-not-allowed-here"),
        1.0
    );

    // A key over its requests per minute.
    let mut limited = key("k-limited", TelemetryIngestionKeyType::Server);
    limited.requests_per_minute_limit = Some(1);
    guard.keys.insert_policy("limited", limited);
    assert!(
        !guard
            .refuses(&[(HEADER_ONEUPTIME_TOKEN, "limited")], logs)
            .await?
    );
    assert!(
        guard
            .refuses(&[(HEADER_ONEUPTIME_TOKEN, "limited")], logs)
            .await?
    );
    assert_eq!(rejected("otel-logs", "key-requests-per-minute"), 1.0);

    // A key that could not be read was not counted, not even as an unknown one.
    assert_eq!(rejected("otel-logs", "unknown"), 1.0);
    assert_eq!(rejected("otel-logs", "missing"), 1.0);
    Ok(())
}

#[tokio::test]
async fn the_queue_counts_under_its_signals_surface_and_a_budget_under_the_senders() -> TestResult {
    let keys = InMemoryKeyStore::new();
    keys.insert_policy("server", key("k-server", TelemetryIngestionKeyType::Server));
    let rpm = InMemoryRpmLimiter::new();
    let sent = headers(&[(HEADER_ONEUPTIME_TOKEN, "server")])?;

    // The project has too much waiting, then the whole queue is nearly full.
    let shedder = InMemoryQueueShedder::new();
    shedder.shed_project("project-1", BudgetSignal::Logs, 5);
    let refused = authorize_before_body(
        &sent,
        TelemetryIngestSurface::Fluent,
        &keys,
        &rpm,
        &shedder,
        Utc::now(),
    )
    .await
    .err()
    .ok_or("the project's logs are shed")?;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    shedder.clear_project("project-1", BudgetSignal::Logs);
    shedder.set_global_shed(Some(5));
    let full = authorize_before_body(
        &sent,
        TelemetryIngestSurface::OtelLogs,
        &keys,
        &rpm,
        &shedder,
        Utc::now(),
    )
    .await;
    assert!(full.is_err());
    // Counted under the logs' own surface, whichever endpoint carried them.
    assert_eq!(rejected("otel-logs", "queue-backlogged"), 1.0);
    assert_eq!(rejected("otel-logs", "queue-full"), 1.0);
    assert_eq!(rejected("fluent", "queue-backlogged"), 0.0);

    // A budget's refusal is counted under the surface the batch came by.
    shedder.set_global_shed(None);
    let authorized = authorize_before_body(
        &sent,
        TelemetryIngestSurface::OtelTraces,
        &keys,
        &rpm,
        &shedder,
        Utc::now(),
    )
    .await
    .map_err(|refusal| refusal.message)?;
    let budget = InMemoryBudgetGate::new();
    budget.set_project_signal_limits(
        "project-1",
        BudgetSignal::Traces,
        BudgetLimits {
            daily_bytes: Some(10),
            rate_bytes_per_sec: None,
        },
    );
    budget.set_key_signal_limits(
        "k-server",
        BudgetSignal::Metrics,
        BudgetLimits {
            daily_bytes: None,
            rate_bytes_per_sec: Some(10),
        },
    );
    assert!(authorize_budget_after_body(
        &authorized,
        TelemetryIngestSurface::OtelTraces,
        BudgetSignal::Traces,
        50,
        &budget
    )
    .await
    .is_err());
    assert!(authorize_budget_after_body(
        &authorized,
        TelemetryIngestSurface::Grpc,
        BudgetSignal::Metrics,
        50,
        &budget
    )
    .await
    .is_err());
    assert_eq!(rejected("otel-traces", "project-daily-budget"), 1.0);
    assert_eq!(rejected("grpc", "key-ingestion-rate"), 1.0);
    Ok(())
}

/// The rows a recorder wrote.
#[derive(Default)]
struct Rows(Mutex<Vec<KeyRefusalBatch>>);

#[async_trait]
impl KeyRefusalWriter for Rows {
    async fn add_refusals(&self, batches: Vec<KeyRefusalBatch>) -> Result<(), String> {
        self.0.lock().extend(batches);
        Ok(())
    }
}

/// Each refusal of a key the guard knows is counted against it, for its row of
/// `TelemetryIngestionKeyRefusal` (`TelemetryIngestRefusalRecorder`): a billing refusal against
/// the key the lookup refused; a missing or unknown key against none.
#[tokio::test]
async fn each_refusal_of_a_known_key_is_written_against_it() -> TestResult {
    let rows = Arc::new(Rows::default());
    let recorder = KeyRefusalRecorder::new(rows.clone());
    key_refusals::install(Some(Arc::clone(&recorder)));
    let guard = Guard {
        keys: InMemoryKeyStore::new(),
        rpm: InMemoryRpmLimiter::new(),
        shedder: InMemoryQueueShedder::new(),
    };
    let logs = TelemetryIngestSurface::OtelLogs;
    let mut off = key("k-off", TelemetryIngestionKeyType::Server);
    off.is_enabled = false;
    guard.keys.insert_policy("off", off);
    guard.keys.insert_refused_key(
        "unpaid",
        KeyLookupOutcome::PaymentRequired("Payment required".to_string()),
        "project-1",
        "k-unpaid",
    );
    guard
        .keys
        .insert_policy("server", key("k-server", TelemetryIngestionKeyType::Server));
    guard
        .shedder
        .shed_project("project-1", BudgetSignal::Logs, 5);

    assert!(guard.refuses(&[], logs).await?);
    assert!(
        guard
            .refuses(&[(HEADER_ONEUPTIME_TOKEN, "nobody")], logs)
            .await?
    );
    for _ in 0..2 {
        assert!(
            guard
                .refuses(&[(HEADER_ONEUPTIME_TOKEN, "off")], logs)
                .await?
        );
    }
    assert!(
        guard
            .refuses(&[(HEADER_ONEUPTIME_TOKEN, "unpaid")], logs)
            .await?
    );
    assert!(
        guard
            .refuses(
                &[(HEADER_ONEUPTIME_TOKEN, "server")],
                TelemetryIngestSurface::Fluent
            )
            .await?
    );
    recorder.flush_all().await;
    let mut written: Vec<(String, String, &str, &str, i64)> = rows
        .0
        .lock()
        .iter()
        .map(|row| {
            (
                row.project_id.clone(),
                row.ingestion_key_id.clone(),
                row.reason.as_str(),
                row.surface,
                row.count,
            )
        })
        .collect();
    written.sort();
    let row = |key: &str, reason, surface, count| {
        (
            "project-1".to_string(),
            key.to_string(),
            reason,
            surface,
            count,
        )
    };
    assert_eq!(
        written,
        [
            row("k-off", "key-disabled", "otel-logs", 2),
            // The queue's refusal, under the logs' own surface.
            row("k-server", "queue-backlogged", "otel-logs", 1),
            row("k-unpaid", "payment-required", "otel-logs", 1),
        ]
    );
    Ok(())
}
