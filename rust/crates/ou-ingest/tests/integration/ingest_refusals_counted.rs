//! Each request the ingest routes refuse is counted in `telemetry.ingest.rejected.count`, as
//! Node's `TelemetryIngestRefusalRecorder`, `TelemetryIngestUnknownKeyRefusals` and
//! `TelemetryIngestionDisabled` counted it: under every signal (`all`), the surface it came by
//! and why; a refusal by the telemetry queue under the surface of the signal it refused. A
//! refusal of a key it knows is counted against the key, for its row of
//! `TelemetryIngestionKeyRefusal`. The counters and the recorder are this process's, and nextest
//! runs each test in a process of its own.

use async_trait::async_trait;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use ou_ingest::auth::{
    authenticate_telemetry_token, check_project_signal_shed_429, ingestion_disabled_ok_response,
    InMemoryTelemetryKeyStore, IngestSignal, KeyType, SheddingController, TelemetryIngestSurface,
    TelemetryKeyPolicy,
};
use ou_ingest::otlp_bridge::{count_batch, OverBudget};
use ou_runtime::app_metrics::telemetry_ingest::REJECTED_COUNT;
use ou_telemetry::auth::{BudgetLimits, BudgetSignal, InMemoryBudgetGate, InMemoryQueueShedder};
use ou_telemetry::key_refusals::{self, KeyRefusalBatch, KeyRefusalRecorder, KeyRefusalWriter};
use parking_lot::Mutex;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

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

/// A recorder for the process, writing to the rows it gives.
fn recorder() -> (Arc<KeyRefusalRecorder>, Arc<Rows>) {
    let rows = Arc::new(Rows::default());
    let recorder = KeyRefusalRecorder::new(rows.clone());
    key_refusals::install(Some(Arc::clone(&recorder)));
    (recorder, rows)
}

/// The written rows, as (key, reason, surface, count), sorted.
fn written(rows: &Rows) -> Vec<(String, &'static str, &'static str, i64)> {
    let mut written: Vec<_> = rows
        .0
        .lock()
        .iter()
        .map(|row| {
            (
                row.ingestion_key_id.clone(),
                row.reason.as_str(),
                row.surface,
                row.count,
            )
        })
        .collect();
    written.sort();
    written
}

fn rejected(surface: &str, reason: &str) -> f64 {
    REJECTED_COUNT.sum_of(&[
        ("telemetry.signal", "all"),
        ("telemetry.surface", surface),
        ("reason", reason),
    ])
}

#[tokio::test]
async fn each_refusal_of_the_key_guard_is_counted_by_its_surface_and_reason() -> TestResult {
    let (recorder, rows) = recorder();
    let store = InMemoryTelemetryKeyStore::new();
    let fluent = TelemetryIngestSurface::Fluent;
    let none = HeaderMap::new();
    let refuses = |token: &'static str, surface: TelemetryIngestSurface, headers: HeaderMap| {
        let store = &store;
        async move {
            authenticate_telemetry_token(store, &headers, Some(token), surface)
                .await
                .err()
                .map(|refusal| refusal.status)
        }
    };

    assert_eq!(
        refuses("", fluent, none.clone()).await,
        Some(StatusCode::UNAUTHORIZED)
    );
    assert_eq!(
        refuses("nobody", fluent, none.clone()).await,
        Some(StatusCode::UNAUTHORIZED)
    );
    assert_eq!(rejected("fluent", "missing"), 1.0);
    assert_eq!(rejected("fluent", "unknown"), 1.0);

    let mut off = TelemetryKeyPolicy::server("k-off", "p-1", "off");
    off.enabled = false;
    store.upsert_key(off);
    let mut expired = TelemetryKeyPolicy::server("k-expired", "p-1", "expired");
    expired.expired = true;
    store.upsert_key(expired);
    assert!(refuses("off", fluent, none.clone()).await.is_some());
    assert!(refuses("expired", fluent, none.clone()).await.is_some());
    assert_eq!(rejected("fluent", "key-disabled"), 1.0);
    assert_eq!(rejected("fluent", "key-expired"), 1.0);

    // A browser key where only a server key may write, and from a page it does not list.
    let mut browser = TelemetryKeyPolicy::browser("k-browser", "p-1", "browser");
    browser.allowed_origins = vec!["https://shop.example.com".to_string()];
    store.upsert_key(browser);
    assert!(refuses("browser", fluent, none.clone()).await.is_some());
    let mut from_elsewhere = HeaderMap::new();
    from_elsewhere.insert(
        "origin",
        HeaderValue::from_static("https://evil.example.com"),
    );
    assert!(refuses(
        "browser",
        TelemetryIngestSurface::SessionReplay,
        from_elsewhere.clone()
    )
    .await
    .is_some());
    assert_eq!(rejected("fluent", "browser-key-not-allowed-here"), 1.0);
    assert_eq!(rejected("session-replay", "origin-not-allowed"), 1.0);

    // A browser key that is pinned to one application, with another's recording.
    let mut pinned = TelemetryKeyPolicy::browser("k-pinned", "p-1", "pinned");
    pinned.allowed_origins = vec!["https://shop.example.com".to_string()];
    pinned.pinned_service_name = Some("shop".to_string());
    store.upsert_key(pinned);
    let mut of_another_app = HeaderMap::new();
    of_another_app.insert(
        "origin",
        HeaderValue::from_static("https://shop.example.com"),
    );
    of_another_app.insert(
        "x-oneuptime-app-identifier",
        HeaderValue::from_static("checkout"),
    );
    assert!(refuses(
        "pinned",
        TelemetryIngestSurface::SessionReplay,
        of_another_app
    )
    .await
    .is_some());
    assert_eq!(rejected("session-replay", "key-pinned-to-another-app"), 1.0);

    // A mobile key on a surface it may not write to.
    let mobile = TelemetryKeyPolicy {
        key_type: KeyType::Mobile,
        ..TelemetryKeyPolicy::server("k-mobile", "p-1", "mobile")
    };
    store.upsert_key(mobile);
    assert!(refuses("mobile", fluent, none.clone()).await.is_some());
    assert_eq!(rejected("fluent", "mobile-key-not-allowed-here"), 1.0);

    // A project that may not send.
    store.upsert_key(TelemetryKeyPolicy::server(
        "k-blocked",
        "p-blocked",
        "blocked",
    ));
    store.block_project("p-blocked");
    store.upsert_key(TelemetryKeyPolicy::server("k-unpaid", "p-unpaid", "unpaid"));
    store.refuse_payment("p-unpaid");
    assert_eq!(
        refuses("blocked", fluent, none.clone()).await,
        Some(StatusCode::FORBIDDEN)
    );
    assert_eq!(
        refuses("unpaid", fluent, none.clone()).await,
        Some(StatusCode::PAYMENT_REQUIRED)
    );
    assert_eq!(rejected("fluent", "project-blocked"), 1.0);
    assert_eq!(rejected("fluent", "payment-required"), 1.0);

    // A key over its requests per minute: the request it may send is taken.
    let mut limited = TelemetryKeyPolicy::server("k-limited", "p-1", "limited");
    limited.requests_per_minute_limit = Some(1);
    store.upsert_key(limited);
    assert!(refuses("limited", fluent, none.clone()).await.is_none());
    assert_eq!(
        refuses("limited", fluent, none).await,
        Some(StatusCode::TOO_MANY_REQUESTS)
    );
    assert_eq!(rejected("fluent", "key-requests-per-minute"), 1.0);

    // Each refusal of a key it knows is its key's, for its page: a missing or unknown key is
    // no key's.
    recorder.flush_all().await;
    assert_eq!(
        written(&rows),
        [
            ("k-blocked".to_string(), "project-blocked", "fluent", 1),
            (
                "k-browser".to_string(),
                "browser-key-not-allowed-here",
                "fluent",
                1
            ),
            (
                "k-browser".to_string(),
                "origin-not-allowed",
                "session-replay",
                1
            ),
            ("k-expired".to_string(), "key-expired", "fluent", 1),
            (
                "k-limited".to_string(),
                "key-requests-per-minute",
                "fluent",
                1
            ),
            (
                "k-mobile".to_string(),
                "mobile-key-not-allowed-here",
                "fluent",
                1
            ),
            ("k-off".to_string(), "key-disabled", "fluent", 1),
            (
                "k-pinned".to_string(),
                "key-pinned-to-another-app",
                "session-replay",
                1
            ),
            ("k-unpaid".to_string(), "payment-required", "fluent", 1),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn the_queue_counts_under_its_signals_surface_and_a_budget_under_the_routes() -> TestResult {
    let (recorder, rows) = recorder();
    let key = TelemetryKeyPolicy::server("k-1", "p-1", "secret-1");
    let other = TelemetryKeyPolicy::server("k-2", "p-2", "secret-2");

    // The queue nearly full for every project's logs, then one project's traces backlogged.
    let shedding = SheddingController::new();
    shedding.set_shed(IngestSignal::Logs, Some(5));
    assert!(check_project_signal_shed_429(&shedding, &key, IngestSignal::Logs).is_err());
    assert_eq!(rejected("otel-logs", "queue-full"), 1.0);
    shedding.set_shed(IngestSignal::Logs, None);
    let shedder = Arc::new(InMemoryQueueShedder::new());
    shedder.shed_project("p-1", BudgetSignal::Traces, 5);
    let shedding = shedding.with_queue_shedder(shedder);
    assert!(check_project_signal_shed_429(&shedding, &key, IngestSignal::Traces).is_err());
    assert!(check_project_signal_shed_429(&shedding, &other, IngestSignal::Traces).is_ok());
    assert_eq!(rejected("otel-traces", "queue-backlogged"), 1.0);

    // A budget's refusal, under the route the batch came by; a batch dropped is no refusal.
    let gate = InMemoryBudgetGate::new();
    gate.set_project_signal_limits(
        "p-1",
        BudgetSignal::Logs,
        BudgetLimits {
            daily_bytes: Some(10),
            rate_bytes_per_sec: None,
        },
    );
    let refused = count_batch(
        Some(&gate),
        "p-1",
        "k-1",
        BudgetSignal::Logs,
        50,
        OverBudget::Refused(TelemetryIngestSurface::Loki),
    )
    .await;
    assert!(refused.is_err());
    let dropped = count_batch(
        Some(&gate),
        "p-1",
        "k-1",
        BudgetSignal::Logs,
        50,
        OverBudget::Dropped,
    )
    .await;
    assert!(matches!(dropped, Ok(None)));
    assert_eq!(rejected("loki", "project-daily-budget"), 1.0);
    recorder.flush_all().await;
    assert_eq!(
        written(&rows),
        [
            ("k-1".to_string(), "project-daily-budget", "loki", 1),
            ("k-1".to_string(), "queue-backlogged", "otel-traces", 1),
            ("k-1".to_string(), "queue-full", "otel-logs", 1),
        ]
    );

    // Answered while ingestion is switched off: every signal, over HTTP.
    let answer = ingestion_disabled_ok_response();
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(rejected("http", "disabled"), 1.0);
    Ok(())
}
