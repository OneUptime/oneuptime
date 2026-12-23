//! End-to-end verification tests for Wave 4 Turn 2 (`shedding-cloud-streams-vercel-cluster-billing`):
//! - #14001: Live `QueueShedder` / `ValkeyQueueShedder` wired across compatible & secondary routes,
//!   and standardized `200 {}` `DISABLE_TELEMETRY_INGESTION` fast-path (including source maps).
//! - #14125: Blocked (403) and unpaid PAYG (402) admission across Firehose, GCP Pub/Sub, and Azure Event Hubs.
//! - #14126: Full `CloudStreamAuthenticator` on Firehose & Pub/Sub (`CloudStreamKeyedConnections`,
//!   key-before-token, JWKS 503 outage, reseller plan, per-connection RPM, `ensureService`,
//!   `CloudStreamActivity` without touching `updatedAt`, uniform `{ error }` + `Cache-Control`).
//! - #14127: Vercel log drain multi-secret (`VERCEL_MARKETPLACE_CLIENT_SECRET`, webhook secret,
//!   token headers) over both raw wire bytes (gzip) and decompressed JSON bytes.
//! - #14128: `/telemetry-writer/insert` guarded by `ClusterKeyAuthorization` (URL rejection,
//!   shipped-secret refusal, header precedence, wrong-key 429 rate limiting).
//! - #14129: Validated `X-Request-Id` error references on unexplained 500s across compatible,
//!   secondary, source maps, probe ingest, and monitor ingest.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use base64::engine::general_purpose::{STANDARD as BASE64_STD, URL_SAFE_NO_PAD as BASE64_URL};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use flate2::write::GzEncoder;
use flate2::Compression;
use http_body_util::BodyExt;
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_db_ch::IngestBuffer;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_ingest::auth::{
    CloudStreamConnection, CloudStreamRefusalReason, GcpOidcVerifier, InMemoryTelemetryKeyStore,
    IngestionKeyError, IoTDeviceCredential, MemoryIngestBuffer, OidcClaims, OidcVerifyError,
    TelemetryKeyPolicy, TelemetryKeyStore, TelemetryState,
};
use ou_ingest::compatible;
use ou_ingest::monitor_ingest::{
    self, IncomingMonitorAtEdge, LookupError, MonitorIngestState, MonitorKeyLookup,
};
use ou_ingest::pg_key_store::PgTelemetryKeyStore;
use ou_ingest::probe_ingest::{self, ProbeIngestState};
use ou_ingest::secondary_decoders::JFR_UNSUPPORTED_MESSAGE;
use ou_ingest::secondary::{
    self, AzureEventHubsIngestError, AzureEventHubsProcessor, PUBSUB_OIDC_UNAVAILABLE_MESSAGE,
    PUBSUB_WRONG_KEY_MESSAGE, STREAM_NOT_ALLOWED_MESSAGE, WRONG_STREAM_TOKEN_MESSAGE,
};
use ou_ingest::source_maps::{self, SourceMapState};
use ou_ingest::wire::{hmac_sha1_hex, sha256_hex, UNEXPLAINED_SERVER_ERROR_MESSAGE};
use ou_jobs::PgJobQueue;
use ou_monitor::incoming_secrets::SecretDecision;
use ou_monitor::incoming_signature::{MatchedSignature, SigningSecret};
use ou_monitor::probe_store::PgProbeStore;
use ou_monitor::server_process_watch::WatchedProcesses;
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, WrongClusterKeyLimit,
};
use ou_telemetry::auth::{
    BudgetSignal, InMemoryQueueShedder, QueueShedder, RpmDecision, RpmRateLimiter,
};
use ou_telemetry::ingestion_keys::{
    KeySecrets, PayAsYouGo, PgIngestionKeys, ProjectAdmission,
    PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE,
};
use ou_telemetry::ttl_cache::ManualClock;
use ou_telemetry::valkey_gates::{QueueShedderSettings, ValkeyQueueShedder};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn send(
    app: &axum::Router,
    req: Request<Body>,
) -> Result<(StatusCode, HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok((status, headers, bytes))
}

fn make_unsigned_jwt(aud: &str, email: &str) -> String {
    let h = BASE64_URL.encode(br#"{"alg":"RS256","kid":"k1","typ":"JWT"}"#);
    let p = BASE64_URL.encode(
        json!({
            "aud": aud,
            "email": email,
            "email_verified": true,
            "iss": "https://accounts.google.com"
        })
        .to_string()
        .as_bytes(),
    );
    format!("{h}.{p}.sig")
}

fn gzip_bytes(input: &[u8]) -> Result<Vec<u8>, std::io::Error> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(input)?;
    enc.finish()
}

// ============================================================================
// #14001: Live QueueShedder & Standardized 200 {} Disabled Fast-Path
// ============================================================================

#[tokio::test]
async fn issue_14001_live_queue_shedder_drives_compatible_and_secondary_routes_and_disabled_is_200_ok(
) -> TestResult {
    let (state, store, _, _, oidc) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server(
        "k-shed",
        "proj-shed",
        "key-shed",
    ));
    store.upsert_key(TelemetryKeyPolicy::server("k-ok", "proj-ok", "key-ok"));
    store.upsert_cloud_stream(CloudStreamConnection::aws(
        "conn-shed-aws",
        "proj-shed",
        "fh-shed-key",
    ));
    store.upsert_cloud_stream(CloudStreamConnection::gcp(
        "conn-shed-gcp",
        "proj-shed",
        "ps-shed-key",
        "push@proj.iam.gserviceaccount.com",
    ));
    let gcp_tok = make_unsigned_jwt("ps-shed-key", "push@proj.iam.gserviceaccount.com");
    oidc.register_token(
        gcp_tok.clone(),
        OidcClaims {
            audience: "ps-shed-key".to_string(),
            email: "push@proj.iam.gserviceaccount.com".to_string(),
        },
    );

    let queue_shedder = Arc::new(InMemoryQueueShedder::new());
    queue_shedder.shed_project("proj-shed", BudgetSignal::Logs, 25);
    queue_shedder.shed_project("proj-shed", BudgetSignal::Metrics, 25);
    state
        .shedding
        .set_queue_shedder(Some(Arc::clone(&queue_shedder) as Arc<dyn QueueShedder>));

    let compat_app = compatible::router(state.clone());
    let sec_app = secondary::router(state.clone());

    // Shed project gets 503 on Prometheus & Splunk HEC (which retry 503), and 429 on
    // Loki / Datadog / Fluentd / Syslog / Vercel / Firehose / PubSub
    for (uri, body) in [
        ("/prometheus/api/v1/write", ""),
        ("/services/collector", r#"{"event":"hi"}"#),
    ] {
        let (st, hdrs, _) = send(
            &compat_app,
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("x-oneuptime-token", "key-shed")
                .body(Body::from(body))?,
        )
        .await?;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "shed on {uri}");
        assert_eq!(
            hdrs.get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()),
            Some("25"),
            "Retry-After on {uri}"
        );
    }

    for (app, uri, body) in [
        (&compat_app, "/loki/api/v1/push", r#"{"streams":[]}"#),
        (&compat_app, "/datadog/api/v2/logs", "[]"),
        (&sec_app, "/fluentd/v1/logs", "[]"),
        (&sec_app, "/syslog/v1/logs", "<14>hello"),
        (&sec_app, "/vercel/v1/logs", "[]"),
    ] {
        let (st, hdrs, b) = send(
            app,
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("x-oneuptime-token", "key-shed")
                .body(Body::from(body))?,
        )
        .await?;
        assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "shed on {uri}");
        assert_eq!(
            hdrs.get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()),
            Some("25"),
            "Retry-After on {uri}"
        );
        let parsed: Value = serde_json::from_slice(&b)?;
        assert_eq!(parsed["error"], "queue-full", "body on {uri}");
    }

    // Firehose & Pub/Sub also shed for proj-shed
    let (st, hdrs, _) = send(
        &sec_app,
        Request::builder()
            .method(Method::POST)
            .uri("/aws-firehose/v1/logs")
            .header("x-amz-firehose-access-key", "fh-shed-key")
            .header("x-amz-firehose-request-id", "req-shed-1")
            .body(Body::from(r#"{"requestId":"req-shed-1","records":[]}"#))?,
    )
    .await?;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        hdrs.get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()),
        Some("25")
    );

    let (st, hdrs, b) = send(
        &sec_app,
        Request::builder()
            .method(Method::POST)
            .uri("/gcp-pubsub/v1/logs")
            .header("authorization", format!("Bearer {gcp_tok}"))
            .body(Body::from(
                json!({"message": {"messageId": "m-1", "data": BASE64_STD.encode("{}")}})
                    .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        hdrs.get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()),
        Some("25")
    );
    assert_eq!(
        hdrs.get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store, no-transform")
    );
    assert!(serde_json::from_slice::<Value>(&b)?["error"].is_string());

    // Unshed project ("proj-ok") passes cleanly on both compatible and secondary routes!
    let (st, _, _) = send(
        &compat_app,
        Request::builder()
            .method(Method::POST)
            .uri("/loki/api/v1/push")
            .header("x-oneuptime-token", "key-ok")
            .body(Body::from(r#"{"streams":[]}"#))?,
    )
    .await?;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, _, _) = send(
        &sec_app,
        Request::builder()
            .method(Method::POST)
            .uri("/fluentd/v1/logs")
            .header("x-oneuptime-token", "key-ok")
            .body(Body::from("[]"))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // Source maps ingestion-disabled fast-path returns 200 {} without auth
    let sm_state = SourceMapState::new(store, BlobStore::from_config(&BlobBackendConfig::Memory)?)
        .with_ingestion_disabled(true);
    let sm_app = source_maps::router(sm_state);
    let (st, _, b) = send(
        &sm_app,
        Request::builder()
            .method(Method::POST)
            .uri("/source-maps/v1/upload")
            .body(Body::from("{}"))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&b)?, json!({}));

    Ok(())
}

#[tokio::test]
async fn issue_14001_valkey_queue_shedder_reads_live_postgres_ou_jobs_and_sheds_routes(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let proj_shed = Uuid::new_v4().to_string();
    let proj_ok = Uuid::new_v4().to_string();
    for i in 0..3 {
        let idem = format!("loki-{proj_shed}-{i}");
        sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "idempotency_key", "payload", "status") VALUES ('Telemetry', $1, $2, 'queued')"#,
        )
        .bind(&idem)
        .bind(json!({"projectId": proj_shed, "signal": "loki"}))
        .execute(&pool)
        .await?;
    }

    let shedder = Arc::new(ValkeyQueueShedder::new(
        Some(pool.clone()),
        None,
        QueueShedderSettings {
            project_queue_limit: 2,
            valkey_memory_limit_percent: 0,
            retry_after_seconds: 17,
            ..QueueShedderSettings::default()
        },
    ));
    shedder.refresh().await;

    let (state, store, _, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k-1", &proj_shed, "secret-shed"));
    store.upsert_key(TelemetryKeyPolicy::server("k-2", &proj_ok, "secret-ok"));
    state
        .shedding
        .set_queue_shedder(Some(Arc::clone(&shedder) as Arc<dyn QueueShedder>));

    let compat_app = compatible::router(state.clone());
    let sec_app = secondary::router(state);

    // proj_shed is shed on Loki & Fluentd because ou_jobs backlog (3) >= limit (2)
    let (st, hdrs, _) = send(
        &compat_app,
        Request::builder()
            .method(Method::POST)
            .uri("/loki/api/v1/push")
            .header("x-oneuptime-token", "secret-shed")
            .body(Body::from(r#"{"streams":[]}"#))?,
    )
    .await?;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        hdrs.get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()),
        Some("17")
    );

    let (st, _, _) = send(
        &sec_app,
        Request::builder()
            .method(Method::POST)
            .uri("/fluentd/v1/logs")
            .header("x-oneuptime-token", "secret-shed")
            .body(Body::from("[]"))?,
    )
    .await?;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);

    // proj_ok is unaffected
    let (st, _, _) = send(
        &compat_app,
        Request::builder()
            .method(Method::POST)
            .uri("/loki/api/v1/push")
            .header("x-oneuptime-token", "secret-ok")
            .body(Body::from(r#"{"streams":[]}"#))?,
    )
    .await?;
    assert_eq!(st, StatusCode::NO_CONTENT);

    Ok(())
}

// ============================================================================
// #14125: Cloud Streams & Azure Event Hubs Billing / Block Admission
// ============================================================================

#[tokio::test]
async fn issue_14125_cloud_streams_and_azure_event_hubs_enforce_blocked_and_payg_admission(
) -> TestResult {
    let (state, store, _, _, oidc) = TelemetryState::in_memory();
    store.upsert_cloud_stream(CloudStreamConnection::aws(
        "c-aws",
        "proj-adm",
        "aws-adm-key",
    ));
    store.upsert_cloud_stream(CloudStreamConnection::gcp(
        "c-gcp",
        "proj-adm",
        "gcp-adm-key",
        "push@adm.iam.gserviceaccount.com",
    ));
    let tok = make_unsigned_jwt("gcp-adm-key", "push@adm.iam.gserviceaccount.com");
    oidc.register_token(
        tok.clone(),
        OidcClaims {
            audience: "gcp-adm-key".to_string(),
            email: "push@adm.iam.gserviceaccount.com".to_string(),
        },
    );
    let app = secondary::router(state.clone());

    let az_buf = Arc::new(MemoryIngestBuffer::new());
    let az = AzureEventHubsProcessor::new(az_buf.clone());
    let az_batch = serde_json::to_vec(&json!({
        "records": [
            {"category": "AppLogs", "level": "Error", "operationName": "GET /", "time": "2026-06-01T00:00:00Z"},
            {"metricName": "CpuPct", "average": 42.5, "time": "2026-06-01T00:00:00Z"}
        ]
    }))?;
    let az_events: [&[u8]; 1] = [az_batch.as_slice()];

    // 1. Blocked project -> 403 on Firehose & Pub/Sub, ProjectBlocked on Azure Event Hubs
    store.block_project("proj-adm");
    let (st, _, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/aws-firehose/v1/logs")
            .header("x-amz-firehose-access-key", "aws-adm-key")
            .header("x-amz-firehose-request-id", "fh-blk")
            .body(Body::from(r#"{"requestId":"fh-blk","records":[]}"#))?,
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(serde_json::from_slice::<Value>(&b)?["errorMessage"].is_string());

    let (st, hdrs, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/gcp-pubsub/v1/logs")
            .header("authorization", format!("Bearer {tok}"))
            .body(Body::from(
                json!({"message": {"messageId": "m-blk", "data": BASE64_STD.encode("{}")}})
                    .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(
        hdrs.get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store, no-transform")
    );
    assert!(serde_json::from_slice::<Value>(&b)?["error"].is_string());

    let az_res = az
        .process_records_admitted(store.as_ref(), "proj-adm", &az_events)
        .await;
    assert!(matches!(
        az_res,
        Err(AzureEventHubsIngestError::Admission(
            IngestionKeyError::ProjectBlocked(_)
        ))
    ));
    assert_eq!(az_buf.buffered_bytes(), 0);

    // 2. Unpaid PAYG project -> 402 on Firehose & Pub/Sub, PaymentRequired on Azure Event Hubs
    let (state2, store2, _, _, oidc2) = TelemetryState::in_memory();
    store2.upsert_cloud_stream(CloudStreamConnection::aws(
        "c-aws-2",
        "proj-payg",
        "aws-payg-key",
    ));
    store2.upsert_cloud_stream(CloudStreamConnection::gcp(
        "c-gcp-2",
        "proj-payg",
        "gcp-payg-key",
        "push@payg.iam.gserviceaccount.com",
    ));
    store2.refuse_payment("proj-payg");
    let tok2 = make_unsigned_jwt("gcp-payg-key", "push@payg.iam.gserviceaccount.com");
    oidc2.register_token(
        tok2.clone(),
        OidcClaims {
            audience: "gcp-payg-key".to_string(),
            email: "push@payg.iam.gserviceaccount.com".to_string(),
        },
    );
    let app2 = secondary::router(state2);

    let (st, _, _) = send(
        &app2,
        Request::builder()
            .method(Method::POST)
            .uri("/aws-firehose/v1/metrics")
            .header("x-amz-firehose-access-key", "aws-payg-key")
            .header("x-amz-firehose-request-id", "fh-payg")
            .body(Body::from(r#"{"requestId":"fh-payg","records":[]}"#))?,
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);

    let (st, _, b) = send(
        &app2,
        Request::builder()
            .method(Method::POST)
            .uri("/gcp-pubsub/v1/logs")
            .header("authorization", format!("Bearer {tok2}"))
            .body(Body::from(
                json!({"message": {"messageId": "m-payg", "data": BASE64_STD.encode("{}")}})
                    .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(
        serde_json::from_slice::<Value>(&b)?["error"],
        PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE
    );

    let az_res2 = az
        .process_records_admitted(store2.as_ref(), "proj-payg", &az_events)
        .await;
    assert!(matches!(
        az_res2,
        Err(AzureEventHubsIngestError::Admission(
            IngestionKeyError::PaymentRequired(_)
        ))
    ));
    assert_eq!(az_buf.buffered_bytes(), 0);

    // 3. Disallowed reseller telemetry plan -> PlanNotAllowed on Azure Event Hubs
    let store_plan = InMemoryTelemetryKeyStore::new();
    store_plan.disallow_telemetry_plan("proj-no-plan");
    let az_res3 = az
        .process_records_admitted(&store_plan, "proj-no-plan", &az_events)
        .await;
    assert!(matches!(
        az_res3,
        Err(AzureEventHubsIngestError::PlanNotAllowed)
    ));
    assert_eq!(az_buf.buffered_bytes(), 0);

    // 4. Allowed project succeeds on Azure Event Hubs
    let store_ok = InMemoryTelemetryKeyStore::new();
    let summary = az
        .process_records_admitted(&store_ok, "proj-ok", &az_events)
        .await?;
    assert_eq!(summary.logs_written, 1);
    assert_eq!(summary.metrics_written, 1);

    Ok(())
}

// ============================================================================
// #14126: CloudStreamAuthenticator (Key-before-Token, Outage 503, RPM, Activity, PG)
// ============================================================================

#[derive(Debug)]
struct CountingOidcVerifier {
    verify_calls: AtomicUsize,
    outcome: Mutex<Result<OidcClaims, OidcVerifyError>>,
}

impl CountingOidcVerifier {
    fn new(outcome: Result<OidcClaims, OidcVerifyError>) -> Self {
        Self {
            verify_calls: AtomicUsize::new(0),
            outcome: Mutex::new(outcome),
        }
    }
}

#[async_trait]
impl GcpOidcVerifier for CountingOidcVerifier {
    async fn verify(&self, _token: &str) -> Result<OidcClaims, String> {
        self.verify_for_stream(_token)
            .await
            .map_err(|e| e.to_string())
    }

    async fn verify_for_stream(&self, _token: &str) -> Result<OidcClaims, OidcVerifyError> {
        self.verify_calls.fetch_add(1, Ordering::SeqCst);
        self.outcome.lock().clone()
    }
}

#[derive(Debug)]
struct AlwaysThrottleLimiter;

#[async_trait]
impl RpmRateLimiter for AlwaysThrottleLimiter {
    async fn consume(&self, _key_id: &str, _limit_per_minute: u64) -> RpmDecision {
        RpmDecision::RateLimited {
            retry_after_seconds: 42,
            first_in_window: true,
        }
    }
}

#[tokio::test]
async fn issue_14126_pubsub_key_before_token_jwks_outage_snake_case_and_rpm_throttle() -> TestResult
{
    let (mut state, store, _, _, _) = TelemetryState::in_memory();
    let gcp_key = format!("oucs_{}_{}", Uuid::new_v4(), "ab".repeat(32));
    store.upsert_cloud_stream(CloudStreamConnection::gcp(
        "conn-gcp-1",
        "proj-1",
        &gcp_key,
        "pusher@proj-1.iam.gserviceaccount.com",
    ));
    store.upsert_cloud_stream(CloudStreamConnection::aws(
        "conn-aws-1",
        "proj-1",
        "aws-key-1",
    ));

    let verifier = Arc::new(CountingOidcVerifier::new(Ok(OidcClaims {
        audience: gcp_key.clone(),
        email: "pusher@proj-1.iam.gserviceaccount.com".to_string(),
    })));
    state.gcp_oidc = verifier.clone();
    let app = secondary::router(state.clone());

    // 1. Key BEFORE token: unknown stream key in JWT aud never triggers OIDC signature/JWKS verification!
    let bogus_jwt = make_unsigned_jwt(
        "unknown-stream-key",
        "pusher@proj-1.iam.gserviceaccount.com",
    );
    let (st, hdrs, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/gcp-pubsub/v1/logs")
            .header("authorization", format!("Bearer {bogus_jwt}"))
            .body(Body::from("{}"))?,
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(
        serde_json::from_slice::<Value>(&b)?,
        json!({ "error": PUBSUB_WRONG_KEY_MESSAGE })
    );
    assert_eq!(
        hdrs.get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store, no-transform")
    );
    assert_eq!(
        verifier.verify_calls.load(Ordering::SeqCst),
        0,
        "OIDC verifier must NOT be called for unknown stream key"
    );

    // 2. Google JWKS outage -> 503 + Retry-After + { error } + Cache-Control
    let valid_jwt = make_unsigned_jwt(&gcp_key, "pusher@proj-1.iam.gserviceaccount.com");
    *verifier.outcome.lock() = Err(OidcVerifyError::Unavailable("jwks down".to_string()));
    let (st, hdrs, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/gcp-pubsub/v1/logs")
            .header("authorization", format!("Bearer {valid_jwt}"))
            .body(Body::from("{}"))?,
    )
    .await?;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert!(hdrs.contains_key(header::RETRY_AFTER));
    assert_eq!(
        serde_json::from_slice::<Value>(&b)?,
        json!({ "error": PUBSUB_OIDC_UNAVAILABLE_MESSAGE })
    );
    assert_eq!(verifier.verify_calls.load(Ordering::SeqCst), 1);

    // 3. Wrong service account email -> 401 WRONG_STREAM_TOKEN_MESSAGE + records WrongToken refusal
    *verifier.outcome.lock() = Ok(OidcClaims {
        audience: gcp_key.clone(),
        email: "attacker@evil.iam.gserviceaccount.com".to_string(),
    });
    let (st, _, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/gcp-pubsub/v1/logs")
            .header("authorization", format!("Bearer {valid_jwt}"))
            .body(Body::from("{}"))?,
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(
        serde_json::from_slice::<Value>(&b)?,
        json!({ "error": WRONG_STREAM_TOKEN_MESSAGE })
    );
    assert!(store.cloud_stream_refusals().contains(&(
        "conn-gcp-1".to_string(),
        CloudStreamRefusalReason::WrongToken
    )));

    // 4. Valid push with snake_case `message_id` + Cloud Logging `protoPayload` + `logName` + `resource`
    *verifier.outcome.lock() = Ok(OidcClaims {
        audience: gcp_key.clone(),
        email: "pusher@proj-1.iam.gserviceaccount.com".to_string(),
    });
    let cloud_log = json!({
        "logName": "projects/my-gcp-proj/logs/cloudaudit.googleapis.com%2Factivity",
        "severity": "WARNING",
        "insertId": "ins-99",
        "resource": {
            "type": "gce_instance",
            "labels": {
                "project_id": "my-gcp-proj",
                "zone": "us-central1-a"
            }
        },
        "protoPayload": { "methodName": "v1.compute.instances.insert" }
    })
    .to_string();
    let (st, hdrs, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/gcp-pubsub/v1/logs")
            .header("authorization", format!("Bearer {valid_jwt}"))
            .body(Body::from(
                json!({
                    "subscription": "projects/my-gcp-proj/subscriptions/ou-logs",
                    "message": {
                        "message_id": "snake-1",
                        "data": BASE64_STD.encode(cloud_log.as_bytes())
                    }
                })
                .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(
        hdrs.get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store, no-transform")
    );
    let deliveries = store.cloud_stream_deliveries();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].0, "conn-gcp-1");
    assert_eq!(deliveries[0].1[0].account_id, "my-gcp-proj");
    assert_eq!(deliveries[0].1[0].region, "us-central1-a");
    assert_eq!(
        deliveries[0].1[0].log_groups,
        vec!["cloudaudit.googleapis.com%2Factivity".to_string()]
    );

    // 5. Per-connection RPM rate limit -> 429 + Retry-After + records Throttled refusal
    store.set_rate_limiter(Arc::new(AlwaysThrottleLimiter));
    let (st, hdrs, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/aws-firehose/v1/logs")
            .header("x-amz-firehose-access-key", "aws-key-1")
            .header("x-amz-firehose-request-id", "fh-rpm")
            .body(Body::from(r#"{"requestId":"fh-rpm","records":[]}"#))?,
    )
    .await?;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        hdrs.get(header::RETRY_AFTER).and_then(|v| v.to_str().ok()),
        Some("42")
    );
    assert!(store.cloud_stream_refusals().contains(&(
        "conn-aws-1".to_string(),
        CloudStreamRefusalReason::Throttled
    )));

    Ok(())
}

#[derive(Debug, Default)]
struct ToggleBilling {
    unpaid: Mutex<HashSet<String>>,
}

#[async_trait]
impl PayAsYouGo for ToggleBilling {
    async fn require(&self, project_id: &str) -> Result<(), IngestionKeyError> {
        if self.unpaid.lock().contains(project_id) {
            return Err(IngestionKeyError::PaymentRequired(
                PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.into(),
            ));
        }
        Ok(())
    }
}

#[tokio::test]
async fn issue_14125_and_14126_pg_cloud_streams_reseller_admission_service_and_activity(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let reseller_id = Uuid::new_v4().to_string();
    let project_id = Uuid::new_v4().to_string();
    let conn_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Reseller" ("_id", "version", "name", "description", "username", "password", "resellerId", "enableTelemetryFeatures") VALUES ($1::uuid, 1, 'R', 'Test reseller', 'reseller-user', 'reseller-pw', $2, false)"#,
    )
    .bind(&reseller_id)
    .bind(format!("res-{reseller_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "resellerId", "isBlocked") VALUES ($1::uuid, 1, 'CloudProj', $2, $3::uuid, false)"#,
    )
    .bind(&project_id)
    .bind(format!("cloud-{project_id}"))
    .bind(&reseller_id)
    .execute(&pool)
    .await?;

    let raw_key = format!("oucs_{conn_id}_{}", "12".repeat(32));
    let wrong_secret = format!("oucs_{conn_id}_{}", "34".repeat(32));
    let key_hash = sha256_hex(raw_key.as_bytes());
    let hashes = json!({
        "current": {"hash": key_hash, "createdAt": "2026-06-01T00:00:00.000Z"}
    });
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets", "isEnabled", "streamKeyHashes", "streamKeyCreatedAt", "version") VALUES ($1::uuid, $2::uuid, 'Prod AWS', 'aws', '{}', true, $3, NOW(), 1)"#,
    )
    .bind(&conn_id)
    .bind(&project_id)
    .bind(&hashes)
    .execute(&pool)
    .await?;

    let initial_updated_at: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "updatedAt" FROM "CloudConnection" WHERE _id = $1::uuid"#)
            .bind(&conn_id)
            .fetch_one(&pool)
            .await?;

    let clock = ManualClock::new();
    let billing = Arc::new(ToggleBilling::default());
    let admission = Arc::new(ProjectAdmission::new(
        pool.clone(),
        billing.clone(),
        clock.clone(),
    ));
    let keys = Arc::new(PgIngestionKeys::new(
        pool.clone(),
        KeySecrets::new("turn2-test-secret", None),
        None,
        None,
        admission,
        clock.clone(),
    ));
    let cluster_key = Arc::new(ClusterKeyAuthorization::new(
        Some("turn2-cluster-secret".to_string()),
        "turn2-signing-secret",
        Arc::new(WrongClusterKeyLimit::new(Arc::new(
            InMemoryRateLimitStore::new(),
        ))),
        ClientIpResolver::default(),
    ));
    let store = Arc::new(PgTelemetryKeyStore::new(keys, None, None, cluster_key));
    let (mut state, _, _, _, _) = TelemetryState::in_memory();
    state.key_store = store.clone();
    let app = secondary::router(state);

    // 1. Wrong secret on real keyed connection -> 401 + records wrong-key refusal without changing updatedAt
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/aws-firehose/v1/logs")
            .header("x-amz-firehose-access-key", &wrong_secret)
            .header("x-amz-firehose-request-id", "pg-wrong")
            .body(Body::from(r#"{"requestId":"pg-wrong","records":[]}"#))?,
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    store.flush_cloud_stream_activity().await;
    let summary_after_wrong: Value =
        sqlx::query_scalar(r#"SELECT "streamSummary" FROM "CloudConnection" WHERE _id = $1::uuid"#)
            .bind(&conn_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(summary_after_wrong["lastRefusal"]["reason"], "wrong-key");

    // 2. Reseller plan disables telemetry -> 403 STREAM_NOT_ALLOWED_MESSAGE
    let (st, _, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/aws-firehose/v1/logs")
            .header("x-amz-firehose-access-key", &raw_key)
            .header("x-amz-firehose-request-id", "pg-plan")
            .body(Body::from(r#"{"requestId":"pg-plan","records":[]}"#))?,
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(
        serde_json::from_slice::<Value>(&b)?["errorMessage"],
        STREAM_NOT_ALLOWED_MESSAGE
    );

    // Enable reseller telemetry features, then test blocked project (403) and unpaid PAYG (402)
    sqlx::query(r#"UPDATE "Reseller" SET "enableTelemetryFeatures" = true WHERE _id = $1::uuid"#)
        .bind(&reseller_id)
        .execute(&pool)
        .await?;
    store.forget_project_telemetry_allowed(&project_id);

    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE _id = $1::uuid"#)
        .bind(&project_id)
        .execute(&pool)
        .await?;
    clock.advance(std::time::Duration::from_secs(65));
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/aws-firehose/v1/logs")
            .header("x-amz-firehose-access-key", &raw_key)
            .header("x-amz-firehose-request-id", "pg-blocked")
            .body(Body::from(r#"{"requestId":"pg-blocked","records":[]}"#))?,
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);

    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = false WHERE _id = $1::uuid"#)
        .bind(&project_id)
        .execute(&pool)
        .await?;
    billing.unpaid.lock().insert(project_id.clone());
    clock.advance(std::time::Duration::from_secs(65));
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/aws-firehose/v1/logs")
            .header("x-amz-firehose-access-key", &raw_key)
            .header("x-amz-firehose-request-id", "pg-payg")
            .body(Body::from(r#"{"requestId":"pg-payg","records":[]}"#))?,
    )
    .await?;
    assert_eq!(st, StatusCode::PAYMENT_REQUIRED);

    // 3. Admit delivery -> ensureService creates & links Service, CloudStreamActivity persists
    //    logSources + lastDeliveryAt without touching CloudConnection.updatedAt!
    billing.unpaid.lock().remove(&project_id);
    clock.advance(std::time::Duration::from_secs(65));
    let cw_logs = json!({
        "messageType": "DATA_MESSAGE",
        "owner": "123456789012",
        "logGroup": "/aws/lambda/checkout",
        "logStream": "s1",
        "logEvents": [{"id": "e1", "timestamp": 1780315200000_i64, "message": "order ok"}]
    })
    .to_string();
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/aws-firehose/v1/logs")
            .header("x-amz-firehose-access-key", &raw_key)
            .header("x-amz-firehose-request-id", "pg-ok-1")
            .header(
                "x-amz-firehose-source-arn",
                "arn:aws:firehose:us-east-1:123456789012:deliverystream/ou",
            )
            .body(Body::from(
                json!({
                    "requestId": "pg-ok-1",
                    "records": [{"data": BASE64_STD.encode(cw_logs.as_bytes())}]
                })
                .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    store.flush_cloud_stream_activity().await;

    let linked_service_id: Option<String> = sqlx::query_scalar(
        r#"SELECT "serviceId"::text FROM "CloudConnection" WHERE _id = $1::uuid"#,
    )
    .bind(&conn_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        linked_service_id.is_some(),
        "ensureService must create and link a Service row on CloudConnection.serviceId"
    );

    let (summary, final_updated_at): (Value, DateTime<Utc>) = sqlx::query_as(
        r#"SELECT "streamSummary", "updatedAt" FROM "CloudConnection" WHERE _id = $1::uuid"#,
    )
    .bind(&conn_id)
    .fetch_one(&pool)
    .await?;
    assert!(summary["lastDeliveryAt"].is_string());
    assert_eq!(summary["logSources"][0]["accountId"], "123456789012");
    assert_eq!(summary["logSources"][0]["region"], "us-east-1");
    assert_eq!(
        summary["logSources"][0]["logGroups"][0],
        "/aws/lambda/checkout"
    );
    assert_eq!(
        final_updated_at, initial_updated_at,
        "CloudStreamActivity must not modify CloudConnection.updatedAt"
    );

    Ok(())
}

// ============================================================================
// #14127: Vercel Log Drain Multi-Secret & Raw+Decoded HMAC-SHA1 Verification
// ============================================================================

#[tokio::test]
async fn issue_14127_vercel_log_drain_multi_secret_and_raw_plus_decoded_hmac() -> TestResult {
    let (base_state, store, _, _, _) = TelemetryState::in_memory();
    let mut key = TelemetryKeyPolicy::server("vk-1", "proj-v", "vercel-ingest-key");
    key.vercel_webhook_secret = Some("per-key-webhook-secret".to_string());
    store.upsert_key(key);

    let state = base_state
        .with_vercel_marketplace_client_secret(Some("marketplace-client-secret".to_string()));
    let app = secondary::router(state);
    let payload = br#"[{"id":"v1","message":"deployed","timestamp":1780315200000}]"#;

    // 1. Signed with VERCEL_MARKETPLACE_CLIENT_SECRET over raw JSON
    let sig_mp = hmac_sha1_hex(b"marketplace-client-secret", payload);
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/vercel/v1/logs")
            .header("x-oneuptime-token", "vercel-ingest-key")
            .header("x-vercel-signature", sig_mp)
            .body(Body::from(payload.to_vec()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 2. Signed with per-key vercel_webhook_secret over raw JSON
    let sig_wh = hmac_sha1_hex(b"per-key-webhook-secret", payload);
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/vercel/v1/logs")
            .header("x-oneuptime-token", "vercel-ingest-key")
            .header("x-vercel-signature", sig_wh)
            .body(Body::from(payload.to_vec()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 3. Gzip body signed over RAW compressed wire bytes (what Vercel sends on gzip drains!)
    let gz = gzip_bytes(payload)?;
    let sig_raw_gz = hmac_sha1_hex(b"marketplace-client-secret", &gz);
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/vercel/v1/logs")
            .header("x-oneuptime-ingestion-key", "vercel-ingest-key")
            .header("content-encoding", "gzip")
            .header("x-vercel-signature", sig_raw_gz)
            .body(Body::from(gz.clone()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 4. Gzip body signed over DECOMPRESSED JSON bytes with the ingestion key
    let sig_dec_gz = hmac_sha1_hex(b"vercel-ingest-key", payload);
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/vercel/v1/logs")
            .header("x-oneuptime-token", "vercel-ingest-key")
            .header("content-encoding", "gzip")
            .header("x-vercel-signature", sig_dec_gz)
            .body(Body::from(gz))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 5. Wrong signature -> 403
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/vercel/v1/logs")
            .header("x-oneuptime-token", "vercel-ingest-key")
            .header(
                "x-vercel-signature",
                "0000000000000000000000000000000000000000",
            )
            .body(Body::from(payload.to_vec()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);

    Ok(())
}

// ============================================================================
// #14128: /telemetry-writer/insert ClusterKeyAuthorization Enforcement
// ============================================================================

#[tokio::test]
async fn issue_14128_telemetry_writer_insert_uses_cluster_key_authorization() -> TestResult {
    let (state, store, _, _, _) = TelemetryState::in_memory();
    store.set_cluster_key("real-production-cluster-secret-42");
    let app = secondary::router(state.clone());
    let valid_body = r#"{"tableName":"LogItemV3","rows":[{"body":"ok"}]}"#;

    // 1. URL query parameter `?clusterkey=...` is rejected with 400 (never accepted in URLs!)
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/telemetry-writer/insert?clusterkey=real-production-cluster-secret-42")
            .body(Body::from(valid_body))?,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 2. Missing header -> 400
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/telemetry-writer/insert")
            .body(Body::from(valid_body))?,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 3. Header precedence: wrong `clusterkey` + right `x-clusterkey` -> 400!
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/telemetry-writer/insert")
            .header("clusterkey", "wrong-key")
            .header("x-clusterkey", "real-production-cluster-secret-42")
            .body(Body::from(valid_body))?,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 4. Right `clusterkey` and right `x-clusterkey` (alone) both succeed (200)
    for hdr in ["clusterkey", "x-clusterkey"] {
        let (st, _, _) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/telemetry-writer/insert")
                .header(hdr, "real-production-cluster-secret-42")
                .body(Body::from(valid_body))?,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "header {hdr}");
    }

    // 5. Shipped placeholder secret ("secret") is refused even if caller presents "secret"
    store.set_cluster_key("secret");
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/telemetry-writer/insert")
            .header("clusterkey", "secret")
            .body(Body::from(valid_body))?,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 6. Brute-force distinct wrong keys from a public IP trigger 429 + Retry-After
    let strict_auth = Arc::new(ClusterKeyAuthorization::new(
        Some("real-production-cluster-secret-42".to_string()),
        "signing-key",
        Arc::new(WrongClusterKeyLimit::new(Arc::new(
            InMemoryRateLimitStore::new(),
        ))),
        ClientIpResolver::new(1),
    ));
    store.set_cluster_key_authorization(strict_auth);
    for attempt in 0..WrongClusterKeyLimit::DEFAULT_PER_ADDRESS_LIMIT {
        let (st, _, _) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/telemetry-writer/insert")
                .header("x-forwarded-for", "203.0.113.7")
                .header("clusterkey", format!("bad-guess-{attempt}"))
                .body(Body::from(valid_body))?,
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "attempt {attempt}");
    }
    let (st, hdrs, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/telemetry-writer/insert")
            .header("x-forwarded-for", "203.0.113.7")
            .header("clusterkey", "bad-guess-overflow")
            .body(Body::from(valid_body))?,
    )
    .await?;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
    assert!(hdrs.contains_key(header::RETRY_AFTER));

    Ok(())
}

// ============================================================================
// #14129: Validated X-Request-Id Error References on Unexplained 500s
// ============================================================================

#[derive(Debug)]
struct UnavailableKeyStore;

#[async_trait]
impl TelemetryKeyStore for UnavailableKeyStore {
    async fn find_key_by_secret(
        &self,
        _secret: &str,
    ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError> {
        Err(IngestionKeyError::Unavailable("pg down".into()))
    }
    async fn find_key_by_id(
        &self,
        _id: &str,
    ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError> {
        Err(IngestionKeyError::Unavailable("pg down".into()))
    }
    async fn current_key(
        &self,
        _id: &str,
        _digest: &str,
    ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError> {
        Err(IngestionKeyError::Unavailable("pg down".into()))
    }
    async fn find_iot_device(
        &self,
        _id: &str,
    ) -> Result<Option<IoTDeviceCredential>, IngestionKeyError> {
        Err(IngestionKeyError::Unavailable("pg down".into()))
    }
    async fn find_cloud_stream(
        &self,
        _provider: &str,
        _access_key: &str,
    ) -> Result<Option<CloudStreamConnection>, IngestionKeyError> {
        Err(IngestionKeyError::Unavailable("pg down".into()))
    }
    async fn admit_project(&self, _project_id: &str) -> Result<(), IngestionKeyError> {
        Err(IngestionKeyError::Unavailable("pg down".into()))
    }
    async fn mark_key_used(&self, _key_id: &str) {}
    async fn mark_device_connected(&self, _credential_id: &str) {}
    fn verify_cluster_key(&self, _presented: &str) -> bool {
        false
    }
    fn cluster_key_authorization(&self) -> Arc<ClusterKeyAuthorization> {
        Arc::new(ClusterKeyAuthorization::new(
            None,
            "s",
            Arc::new(WrongClusterKeyLimit::new(Arc::new(
                InMemoryRateLimitStore::new(),
            ))),
            ClientIpResolver::default(),
        ))
    }
    fn rate_limiter(&self) -> Arc<dyn RpmRateLimiter> {
        Arc::new(ou_telemetry::auth::InMemoryRpmLimiter::new())
    }
}

#[derive(Debug)]
struct FailingMonitorKeyLookup;

#[async_trait]
impl MonitorKeyLookup for FailingMonitorKeyLookup {
    async fn find_incoming(
        &self,
        _secret_key: &str,
        _place_untracked: bool,
    ) -> Result<Option<IncomingMonitorAtEdge>, LookupError> {
        Err("pg down".into())
    }
    async fn signing_secrets(
        &self,
        _monitor: &IncomingMonitorAtEdge,
    ) -> Result<Vec<SigningSecret>, LookupError> {
        Err("pg down".into())
    }
    async fn remember_accepted(&self, _signature: &MatchedSignature) -> bool {
        true
    }
    async fn record_refusal(&self, _monitor: &IncomingMonitorAtEdge, _decision: &SecretDecision) {}
    async fn find_server(
        &self,
        _secret_key: &str,
    ) -> Result<Option<WatchedProcesses>, LookupError> {
        Err("pg down".into())
    }
}

#[tokio::test]
async fn issue_14129_unexplained_500_attaches_validated_request_id_reference_across_ingest(
) -> TestResult {
    let failing_keys = Arc::new(UnavailableKeyStore);
    let (mut state, _, _, _, _) = TelemetryState::in_memory();
    state.key_store = failing_keys.clone();
    let compat_app = compatible::router(state.clone());
    let sec_app = secondary::router(state);
    let sm_app = source_maps::router(SourceMapState::new(
        failing_keys,
        BlobStore::from_config(&BlobBackendConfig::Memory)?,
    ));
    let closed_pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
    closed_pool.close().await;
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(closed_pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "enc-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let (probe_base, _, _) = ProbeIngestState::in_memory();
    let probe_app = probe_ingest::router(probe_base.with_probe_store(PgProbeStore::new(
        closed_pool,
        pg_service,
        "enc-secret",
        None,
    )));
    let (mut mon_base, _) = MonitorIngestState::in_memory();
    mon_base.keys = Arc::new(FailingMonitorKeyLookup);
    let mon_app = monitor_ingest::router(mon_base);

    let req_id = "DEADBEEF-1234-5678-90ab-cdef01234567";
    let expected_msg = "The server ran into a problem it could not explain, so this did not finish. Try again, and if it keeps failing, give this reference to your administrator or OneUptime support: deadbeef.";

    struct ErrorRefCase<'a> {
        app: &'a axum::Router,
        method: Method,
        uri: &'a str,
        extra_hdrs: &'a [(&'a str, &'a str)],
        body: &'a str,
    }

    let token_hdr = [("x-oneuptime-token", "some-key")];
    let cases = [
        ErrorRefCase {
            app: &compat_app,
            method: Method::POST,
            uri: "/loki/api/v1/push",
            extra_hdrs: &token_hdr,
            body: "{}",
        },
        ErrorRefCase {
            app: &sec_app,
            method: Method::POST,
            uri: "/fluentd/v1/logs",
            extra_hdrs: &token_hdr,
            body: "[]",
        },
        ErrorRefCase {
            app: &sm_app,
            method: Method::POST,
            uri: "/source-maps/v1/upload",
            extra_hdrs: &token_hdr,
            body: "{}",
        },
        ErrorRefCase {
            app: &probe_app,
            method: Method::POST,
            uri: "/alive",
            extra_hdrs: &[],
            body: r#"{"probeId":"11111111-1111-4111-8111-111111111111","probeKey":"k"}"#,
        },
        ErrorRefCase {
            app: &mon_app,
            method: Method::GET,
            uri: "/server-monitor/secret-key/verify/some-secret",
            extra_hdrs: &[],
            body: "",
        },
    ];

    for case in &cases {
        // 1. Valid X-Request-Id -> 500 with "reference": "deadbeef" + support-reference sentence
        let mut req = Request::builder()
            .method(case.method.clone())
            .uri(case.uri)
            .header("x-request-id", req_id);
        for (k, v) in case.extra_hdrs {
            req = req.header(*k, *v);
        }
        let (st, _, raw) = send(case.app, req.body(Body::from(case.body.to_string()))?).await?;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "500 on {}", case.uri);
        let parsed: Value = serde_json::from_slice(&raw)?;
        assert_eq!(parsed["reference"], "deadbeef", "reference on {}", case.uri);
        let msg = parsed
            .get("error")
            .or_else(|| parsed.get("message"))
            .and_then(Value::as_str);
        assert_eq!(msg, Some(expected_msg), "message on {}", case.uri);

        // 2. Absent X-Request-Id & malformed X-Request-Id -> no "reference", plain sentence
        for bad_hdr in [None, Some("not valid<>!"), Some("short")] {
            let mut req = Request::builder().method(case.method.clone()).uri(case.uri);
            if let Some(h) = bad_hdr {
                req = req.header("x-request-id", h);
            }
            for (k, v) in case.extra_hdrs {
                req = req.header(*k, *v);
            }
            let (st, _, raw) = send(case.app, req.body(Body::from(case.body.to_string()))?).await?;
            assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "500 on {}", case.uri);
            let parsed: Value = serde_json::from_slice(&raw)?;
            assert_eq!(
                parsed.get("reference"),
                None,
                "no reference for {bad_hdr:?} on {}",
                case.uri
            );
            let msg = parsed
                .get("error")
                .or_else(|| parsed.get("message"))
                .and_then(Value::as_str);
            assert_eq!(
                msg,
                Some(UNEXPLAINED_SERVER_ERROR_MESSAGE),
                "plain message for {bad_hdr:?} on {}",
                case.uri
            );
        }
    }

    Ok(())
}

/// Regression tests for Audit 5 ingest fixes:
/// - A5-T4-11: Pyroscope legacy appName suffixes, `from`/`until` window, JFR rejection, `format=collapsed`.
/// - A5-T4-12: Vercel log drain OTel/vercel.* attributes, request body synthesis, trace correlation, partial NDJSON.
/// - A5-T7-07: SendGrid inbound email address extraction, RFC 5322 headers object, to/cc lists, attachments, string envelope.to.
#[tokio::test]
async fn audit5_pyroscope_vercel_and_sendgrid_http_parity() -> TestResult {
    // 1. Pyroscope (A5-T4-11)
    let (state, store, ch_writer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("pk-a5", "proj-a5", "pyro-key"));
    let app = secondary::router(state);

    // 1a. format=jfr -> 400 with JFR_UNSUPPORTED_MESSAGE
    let (st, _, raw) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/pyroscope/ingest?name=orders.cpu&format=jfr")
            .header("x-oneuptime-token", "pyro-key")
            .body(Body::from("anything"))?,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let body_json: Value = serde_json::from_slice(&raw)?;
    assert_eq!(body_json["error"], JFR_UNSUPPORTED_MESSAGE);

    // 1b. FLR\0 magic bytes without format=jfr -> 400 with JFR_UNSUPPORTED_MESSAGE
    let (st, _, raw) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/pyroscope/ingest?name=orders.cpu")
            .header("x-oneuptime-token", "pyro-key")
            .body(Body::from(b"FLR\x00rest-of-jfr-chunk".as_slice()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let body_json: Value = serde_json::from_slice(&raw)?;
    assert_eq!(body_json["error"], JFR_UNSUPPORTED_MESSAGE);

    // 1c. format=collapsed + legacy suffix + from/until (seconds)
    let now_secs = chrono::Utc::now().timestamp();
    let from_secs = now_secs - 120;
    let until_secs = now_secs - 60;
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri(format!(
                "/pyroscope/ingest?name=checkout.inuse_space%7Benv%3Dprod%7D&format=collapsed&from={from_secs}&until={until_secs}"
            ))
            .header("x-oneuptime-token", "pyro-key")
            .body(Body::from("main;charge 42\n"))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 1d. /pyroscope/push.v1.PusherService/Push strips legacy suffix & `{...}` from app_name
    let folded_b64 = base64::engine::general_purpose::STANDARD.encode("main;push_fn 7\n");
    let push_json = json!({
        "series": [{
            "labels": [
                { "name": "app_name", "value": "billing.goroutine{tier=core}" }
            ],
            "samples": [{ "rawProfile": folded_b64 }]
        }]
    });
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/pyroscope/push.v1.PusherService/Push")
            .header("x-oneuptime-token", "pyro-key")
            .header("content-type", "application/json")
            .body(Body::from(push_json.to_string()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let profile_rows = ch_writer.rows_for_table("ProfileItemV3");
    assert_eq!(profile_rows.len(), 2);
    assert_eq!(profile_rows[0]["attributes"]["resource.service.name"], "checkout");
    assert_eq!(profile_rows[0]["attributes"]["resource.env"], "prod");
    assert_eq!(
        profile_rows[0]["startTimeUnixNano"],
        json!((from_secs as u64) * 1_000_000_000)
    );
    assert_eq!(profile_rows[0]["durationNano"], json!(60_000_000_000u64));
    assert_eq!(profile_rows[1]["attributes"]["resource.service.name"], "billing");
    assert_eq!(profile_rows[1]["attributes"]["resource.tier"], "core");

    // 2. Vercel Log Drain (A5-T4-12)
    let vercel_ndjson = concat!(
        r#"{"timestamp":1700000001000,"level":"info","projectId":"prj_a5","projectName":"shop-web","environment":"production","deploymentId":"dpl_1","source":"edge","traceId":"0123456789abcdef0123456789abcdef","spanId":"0123456789abcdef","proxy":{"method":"GET","path":"/cart","host":"shop.example.com","statusCode":200,"responseByteSize":512,"wafAction":"allow"}}"#,
        "\n",
        "malformed-line-ignored\n"
    );
    let sig = hmac_sha1_hex(b"pyro-key", vercel_ndjson.as_bytes());
    let (st, _, raw) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/vercel/v1/logs")
            .header("x-oneuptime-token", "pyro-key")
            .header("x-vercel-signature", sig)
            .body(Body::from(vercel_ndjson))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&raw)?["ingested"], 1);
    let log_rows = ch_writer.rows_for_table("LogItemV3");
    assert_eq!(log_rows.len(), 1);
    assert_eq!(log_rows[0]["body"], "GET /cart 200");
    assert_eq!(log_rows[0]["traceId"], "0123456789abcdef0123456789abcdef");
    assert_eq!(log_rows[0]["spanId"], "0123456789abcdef");
    assert_eq!(
        log_rows[0]["attributes"]["resource.cloud.provider"],
        "vercel"
    );
    assert_eq!(log_rows[0]["attributes"]["http.request.method"], "GET");
    assert_eq!(log_rows[0]["attributes"]["url.path"], "/cart");
    assert_eq!(log_rows[0]["attributes"]["vercel.waf.action"], "allow");

    // 3. SendGrid Inbound Email (A5-T7-07)
    let (probe_state, job_enqueuer, _buf) = ProbeIngestState::in_memory();
    probe_state.set_inbound_email(
        Some("inbound.example.com".to_string()),
        Some("super-secret-sendgrid-webhook-token-2026".to_string()),
    );
    let probe_app = ou_ingest::probe_ingest::router(probe_state);
    let boundary = "----ou-a5-boundary";
    let multipart_body = format!(
        "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"from\"\r\n\r\n\
         Alerts Bot <ALERTS@Example.COM>\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"to\"\r\n\r\n\
         \"Ops, Primary\" <monitor-11111111-1111-4111-8111-111111111111@inbound.example.com>, backup@other.com\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"cc\"\r\n\r\n\
         OnCall <oncall@example.com>; viewer@example.com\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"subject\"\r\n\r\n\
         DB CPU Alert\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"text\"\r\n\r\n\
         CPU at 95%\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"headers\"\r\n\r\n\
         Received: from mx1.example.com\r\n\tby mx2.example.com\r\nX-Priority: 1\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"envelope\"\r\n\r\n\
         {{\"to\":\"monitor-11111111-1111-4111-8111-111111111111@inbound.example.com\",\"from\":\"alerts@example.com\"}}\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"attachments\"\r\n\r\n\
         1\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"attachment-info\"\r\n\r\n\
         {{\"attachment1\":{{\"filename\":\"diag.txt\",\"type\":\"text/plain\",\"content-length\":\"128\"}}}}\r\n\
         --{boundary}--\r\n"
    );
    let (st, _, _) = send(
        &probe_app,
        Request::builder()
            .method(Method::POST)
            .uri("/incoming-email/sendgrid/super-secret-sendgrid-webhook-token-2026")
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Body::from(multipart_body))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let jobs = job_enqueuer.snapshot();
    assert_eq!(jobs.len(), 1);
    let payload = &jobs[0].payload["data"];
    assert_eq!(payload["emailFrom"], "alerts@example.com");
    assert_eq!(
        payload["emailTo"],
        "monitor-11111111-1111-4111-8111-111111111111@inbound.example.com"
    );
    assert_eq!(
        payload["emailToAddresses"],
        json!([
            "monitor-11111111-1111-4111-8111-111111111111@inbound.example.com",
            "backup@other.com"
        ])
    );
    assert_eq!(
        payload["emailCcAddresses"],
        json!(["oncall@example.com", "viewer@example.com"])
    );
    assert_eq!(
        payload["emailHeaders"],
        json!({
            "Received": "from mx1.example.com by mx2.example.com",
            "X-Priority": "1"
        })
    );
    assert_eq!(
        payload["attachments"],
        json!([{ "filename": "diag.txt", "contentType": "text/plain", "size": 128 }])
    );
    assert_eq!(
        payload["secretKey"],
        "11111111-1111-4111-8111-111111111111"
    );
    let _ = Arc::strong_count(&ch_writer);
    Ok(())
}
