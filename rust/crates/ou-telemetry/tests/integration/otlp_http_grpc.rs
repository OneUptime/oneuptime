use ou_telemetry::kept_times::keep_fixed_times;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use base64::Engine;
use bytes::Bytes;
use flate2::write::GzEncoder;
use flate2::Compression;
use http::{HeaderValue, Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Frame;
use hyper_util::rt::{TokioExecutor, TokioIo};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{IngestBuffer, LocalDiskWal, WalConfig};
use ou_runtime::app_metrics::telemetry_ingest::REJECTED_COUNT;
use ou_telemetry::auth::{
    BudgetLimits, BudgetSignal, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch, HEADER_ONEUPTIME_TOKEN, RETRY_INFO_TYPE_URL,
};
use ou_telemetry::correlation::{entity_key, EntityType};
use ou_telemetry::decompress::build_raw_zstd_frame;
use ou_telemetry::discovery::DiscoveredResource;
use ou_telemetry::metric_catalog::MetricTypeEntry;
use ou_telemetry::otlp_codec::{
    encode_logs_protobuf, encode_metrics_protobuf, encode_profiles_protobuf,
    encode_traces_protobuf, AnyValue, KeyValue, NumberDataPoint, NumberValue, OtlpLogRecord,
    OtlpLogsRequest, OtlpMetric, OtlpMetricData, OtlpMetricsRequest, OtlpProfile,
    OtlpProfileSample, OtlpProfilesRequest, OtlpResource, OtlpSpan, OtlpSpanEvent,
    OtlpTracesRequest, ProfileFunction, ProfileLine, ProfileLocation, ProfileStack,
    ProfileValueType, ProfilesDictionary, ProtoReader, ResourceLogs, ResourceMetrics,
    ResourceProfiles, ResourceSpans, ScopeLogs, ScopeMetrics, ScopeProfiles, ScopeSpans,
};
use ou_telemetry::otlp_grpc::{
    decode_grpc_frame, encode_grpc_frame, signal_for_grpc_path, spawn_otlp_grpc_server,
    GRPC_PATH_LOGS, GRPC_PATH_METRICS, GRPC_PATH_PROFILES, GRPC_PATH_TRACES,
    GRPC_STATUS_INVALID_ARGUMENT, GRPC_STATUS_OK, GRPC_STATUS_PERMISSION_DENIED,
    GRPC_STATUS_RESOURCE_EXHAUSTED, GRPC_STATUS_UNAUTHENTICATED, GRPC_STATUS_UNAVAILABLE,
    GRPC_STATUS_UNIMPLEMENTED,
};
use ou_telemetry::otlp_grpc::{
    grpc_max_concurrent_streams, spawn_otlp_grpc_server_with_streams,
    DEFAULT_GRPC_MAX_CONCURRENT_STREAMS,
};
use ou_telemetry::otlp_http::{
    build_otlp_http_router, InMemoryPipelineConfigProvider, OtlpIngestService,
    ProjectPipelineConfig,
};
use ou_telemetry::pipelines::{
    DropFilterAction, DropFilterRule, InMemoryScrubRuleStore, ScrubActionType, ScrubFieldsTarget,
    ScrubPatternType, ScrubRule, SpanStatusMapping, TracePipeline, TracePipelineProcessor,
};
use ou_telemetry::service_resolution::{
    NonServiceResourceKind, ServiceResolution, ServiceResolutionError, TelemetryServiceResolver,
    TelemetryServiceStore,
};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use parking_lot::Mutex;
use std::collections::BTreeMap;
use tokio::net::TcpStream;
use tower::ServiceExt;

/// Services and applications named by their names: each resource is filed under `service-<name>`,
/// or `application-<name>` when a browser or an app sent it.
pub(crate) struct NamedServices;

#[async_trait::async_trait]
impl TelemetryServiceStore for NamedServices {
    async fn find_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        Ok(Some(ServiceResolution {
            service_id: format!("service-{service_name}"),
            retain_telemetry_data_for_days: None,
            telemetry_retention_config: None,
        }))
    }

    async fn create_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        Err(ServiceResolutionError::NotFound(service_name.to_string()))
    }

    async fn find_or_create_resource(
        &self,
        _project_id: &str,
        resource: &DiscoveredResource,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        Ok(
            (resource.kind == NonServiceResourceKind::RumApplication).then(|| ServiceResolution {
                service_id: format!("application-{}", resource.identifier),
                retain_telemetry_data_for_days: None,
                telemetry_retention_config: None,
            }),
        )
    }
}

fn service_resolver() -> Arc<TelemetryServiceResolver> {
    resolver_over(Arc::new(NamedServices))
}

fn resolver_over(store: Arc<dyn TelemetryServiceStore>) -> Arc<TelemetryServiceResolver> {
    Arc::new(TelemetryServiceResolver::new(
        store,
        Arc::new(LocalCacheBackend::new(1_000)),
    ))
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(crate) struct TestHarness {
    dir: tempfile::TempDir,
    switch: Arc<TelemetryIngestionSwitch>,
    pub(crate) _keys: Arc<InMemoryKeyStore>,
    _rpm: Arc<InMemoryRpmLimiter>,
    shedder: Arc<InMemoryQueueShedder>,
    budget: Arc<InMemoryBudgetGate>,
    pub(crate) scrub_store: Arc<InMemoryScrubRuleStore>,
    pub(crate) pipeline_cfg: Arc<InMemoryPipelineConfigProvider>,
    pub(crate) wal: Arc<WalBatchWriter>,
    pub(crate) service: Arc<OtlpIngestService>,
}

impl TestHarness {
    pub(crate) fn new() -> Result<Self, Box<dyn std::error::Error>> {
        Self::with_store(Arc::new(NamedServices))
    }

    /// The service over a log of the test's own, kept in `dir`.
    pub(crate) fn with_wal(dir: tempfile::TempDir, wal: Arc<WalBatchWriter>) -> Self {
        Self::with_wal_and_store(dir, wal, Arc::new(NamedServices))
    }

    /// The same, filing what it takes under what `store` finds.
    pub(crate) fn with_store(
        store: Arc<dyn TelemetryServiceStore>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let mut wal_cfg = WalBatcherConfig::new(WalConfig::new(dir.path().join("wal")));
        wal_cfg.max_batch_rows = 1; // flush immediately to WAL so tests can verify durability!
        let wal = Arc::new(WalBatchWriter::open(wal_cfg)?);
        Ok(Self::with_wal_and_store(dir, wal, store))
    }

    fn with_wal_and_store(
        dir: tempfile::TempDir,
        wal: Arc<WalBatchWriter>,
        store: Arc<dyn TelemetryServiceStore>,
    ) -> Self {
        let switch = Arc::new(TelemetryIngestionSwitch::new(false));
        let keys = Arc::new(InMemoryKeyStore::new());
        let rpm = Arc::new(InMemoryRpmLimiter::new());
        let shedder = Arc::new(InMemoryQueueShedder::new());
        let budget = Arc::new(InMemoryBudgetGate::new());
        let scrub_store = Arc::new(InMemoryScrubRuleStore::new());
        let pipeline_cfg = Arc::new(InMemoryPipelineConfigProvider::new());

        keys.insert_policy(
            "srv-token",
            TelemetryIngestionKeyPolicy {
                project_id: "proj-1".into(),
                ingestion_key_id: "key-srv".into(),
                key_type: TelemetryIngestionKeyType::Server,
                is_enabled: true,
                expires_at: None,
                allowed_origins: vec![],
                pinned_service_name: None,
                requests_per_minute_limit: None,
            },
        );
        keys.insert_policy(
            "browser-token",
            TelemetryIngestionKeyPolicy {
                project_id: "proj-1".into(),
                ingestion_key_id: "key-browser".into(),
                key_type: TelemetryIngestionKeyType::Browser,
                is_enabled: true,
                expires_at: None,
                allowed_origins: vec!["https://app.example.com".into()],
                pinned_service_name: None,
                requests_per_minute_limit: None,
            },
        );
        keys.insert_policy(
            "mobile-token",
            TelemetryIngestionKeyPolicy {
                project_id: "proj-1".into(),
                ingestion_key_id: "key-mobile".into(),
                key_type: TelemetryIngestionKeyType::Mobile,
                is_enabled: true,
                expires_at: None,
                allowed_origins: vec![],
                pinned_service_name: None,
                requests_per_minute_limit: None,
            },
        );

        let service = Arc::new(OtlpIngestService {
            switch: Arc::clone(&switch),
            key_lookup: Arc::clone(&keys) as _,
            rpm_limiter: Arc::clone(&rpm) as _,
            shedder: Arc::clone(&shedder) as _,
            budget_gate: Arc::clone(&budget) as _,
            scrub_store: Arc::clone(&scrub_store) as _,
            pipeline_config: Arc::clone(&pipeline_cfg) as _,
            wal_writer: Arc::clone(&wal),
            encryption_secret: "test-secret".into(),
            max_wire_bytes: 1024 * 1024,
            max_decompressed_bytes: 2 * 1024 * 1024,
            service_resolver: resolver_over(store),
        });

        Self {
            dir,
            switch,
            _keys: keys,
            _rpm: rpm,
            shedder,
            budget,
            scrub_store,
            pipeline_cfg,
            wal,
            service,
        }
    }
}

pub(crate) fn sample_logs_pb() -> Vec<u8> {
    encode_logs_protobuf(&OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(OtlpResource {
                attributes: vec![KeyValue {
                    key: "service.name".into(),
                    value: AnyValue::String("api".into()),
                }],
                dropped_attributes_count: 0,
            }),
            scope_logs: vec![ScopeLogs {
                scope: None,
                log_records: vec![OtlpLogRecord {
                    time_unix_nano: 1_700_000_000_000_000_000,
                    observed_time_unix_nano: 0,
                    severity_number: 17,
                    severity_text: "ERROR".into(),
                    body: Some(AnyValue::String(
                        "Failed for alice@example.com\n    at f (/app/src/a.ts:1:1)".into(),
                    )),
                    attributes: vec![
                        KeyValue {
                            key: "exception.type".into(),
                            value: AnyValue::String("AppError".into()),
                        },
                        KeyValue {
                            key: "exception.message".into(),
                            value: AnyValue::String("Failed for alice@example.com".into()),
                        },
                    ],
                    dropped_attributes_count: 0,
                    flags: 0,
                    trace_id: "aa".repeat(16),
                    span_id: "bb".repeat(8),
                    event_name: String::new(),
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    })
}

fn sample_traces_pb() -> Vec<u8> {
    encode_traces_protobuf(&OtlpTracesRequest {
        resource_spans: vec![ResourceSpans {
            resource: Some(OtlpResource {
                attributes: vec![KeyValue {
                    key: "service.name".into(),
                    value: AnyValue::String("checkout".into()),
                }],
                dropped_attributes_count: 0,
            }),
            scope_spans: vec![ScopeSpans {
                scope: None,
                spans: vec![OtlpSpan {
                    trace_id: "11".repeat(16),
                    span_id: "22".repeat(8),
                    trace_state: String::new(),
                    parent_span_id: String::new(),
                    flags: 0,
                    name: "POST /pay".into(),
                    kind: 2,
                    start_time_unix_nano: 100,
                    end_time_unix_nano: 200,
                    attributes: vec![KeyValue {
                        key: "db.system.name".into(),
                        value: AnyValue::String("postgresql".into()),
                    }],
                    dropped_attributes_count: 0,
                    events: vec![OtlpSpanEvent {
                        time_unix_nano: 150,
                        name: "exception".into(),
                        attributes: vec![KeyValue {
                            key: "exception.type".into(),
                            value: AnyValue::String("SqlError".into()),
                        }],
                        dropped_attributes_count: 0,
                    }],
                    links: vec![],
                    status_code: 2,
                    status_message: "err".into(),
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    })
}

fn sample_metrics_pb() -> Vec<u8> {
    encode_metrics_protobuf(&OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: Some(OtlpResource {
                attributes: vec![KeyValue {
                    key: "service.name".into(),
                    value: AnyValue::String("worker".into()),
                }],
                dropped_attributes_count: 0,
            }),
            scope_metrics: vec![ScopeMetrics {
                scope: None,
                metrics: vec![OtlpMetric {
                    name: "jobs.processed".into(),
                    description: String::new(),
                    unit: "1".into(),
                    data: OtlpMetricData::Sum {
                        data_points: vec![NumberDataPoint {
                            attributes: vec![],
                            start_time_unix_nano: 10,
                            time_unix_nano: 20,
                            value: Some(NumberValue::Int(5)),
                            exemplars: vec![],
                            flags: 0,
                        }],
                        aggregation_temporality: 2,
                        is_monotonic: true,
                    },
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    })
}

fn sample_profiles_pb() -> Vec<u8> {
    encode_profiles_protobuf(&OtlpProfilesRequest {
        dictionary: ProfilesDictionary {
            string_table: vec![
                String::new(),
                "cpu".into(),
                "ns".into(),
                "run".into(),
                "src/lib.rs".into(),
            ],
            mapping_table: vec![],
            function_table: vec![ProfileFunction {
                name_strindex: 3,
                system_name_strindex: 3,
                filename_strindex: 4,
                start_line: 1,
            }],
            location_table: vec![ProfileLocation {
                mapping_index: 0,
                address: 0,
                lines: vec![ProfileLine {
                    function_index: 0,
                    line: 10,
                    column: 1,
                }],
                attribute_indices: vec![],
            }],
            link_table: vec![],
            attribute_table: vec![],
            stack_table: vec![ProfileStack {
                location_indices: vec![0],
            }],
        },
        resource_profiles: vec![ResourceProfiles {
            resource: Some(OtlpResource {
                attributes: vec![KeyValue {
                    key: "service.name".into(),
                    value: AnyValue::String("profiler".into()),
                }],
                dropped_attributes_count: 0,
            }),
            scope_profiles: vec![ScopeProfiles {
                scope: None,
                profiles: vec![OtlpProfile {
                    sample_type: Some(ProfileValueType {
                        type_strindex: 1,
                        unit_strindex: 2,
                    }),
                    samples: vec![OtlpProfileSample {
                        stack_index: 0,
                        attribute_indices: vec![],
                        link_index: 0,
                        values: vec![100],
                        timestamps_unix_nano: vec![1000],
                    }],
                    time_unix_nano: 1000,
                    duration_nano: 100,
                    period_type: None,
                    period: 0,
                    profile_id: "aa".repeat(16),
                    dropped_attributes_count: 0,
                    original_payload_format: "pprof".into(),
                    attribute_indices: vec![],
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    })
}

/// A request body the test feeds frame by frame, or fails part-way, as a
/// client streaming its upload would.
struct ChannelBody(tokio::sync::mpsc::Receiver<Result<Frame<Bytes>, std::io::Error>>);

impl hyper::body::Body for ChannelBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        self.0.poll_recv(cx)
    }
}

type FrameSender = tokio::sync::mpsc::Sender<Result<Frame<Bytes>, std::io::Error>>;

fn channel_body() -> (FrameSender, ChannelBody) {
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    (tx, ChannelBody(rx))
}

fn checksum_trailers() -> http::HeaderMap {
    let mut trailers = http::HeaderMap::new();
    trailers.insert("x-checksum", HeaderValue::from_static("abc"));
    trailers
}

pub(crate) async fn send_h2_grpc(
    addr: SocketAddr,
    path: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> Result<(StatusCode, http::HeaderMap, http::HeaderMap, Bytes), Box<dyn std::error::Error>> {
    let stream = TcpStream::connect(addr).await?;
    let io = TokioIo::new(stream);
    let (mut sender, conn) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), io).await?;
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(format!("http://{addr}{path}"))
        .header("content-type", "application/grpc")
        .header("te", "trailers");
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = builder.body(Full::new(Bytes::from(body)))?;
    let resp = sender.send_request(req).await?;
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let collected = resp.into_body().collect().await?;
    let trailers = collected.trailers().cloned().unwrap_or_default();
    let bytes = collected.to_bytes();
    Ok((status, resp_headers, trailers, bytes))
}

#[tokio::test]
async fn otlp_http_all_signals_prefixes_encodings_and_error_codes() -> TestResult {
    let h = TestHarness::new()?;
    h.scrub_store.set_log_rules(
        "proj-1",
        vec![ScrubRule {
            id: "r1".into(),
            name: "email".into(),
            pattern_type: ScrubPatternType::Email,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: vec![],
            sort_order: 1,
        }],
    );
    h.pipeline_cfg
        .set_config("proj-1", ProjectPipelineConfig::default());

    let app = build_otlp_http_router(Arc::clone(&h.service));

    // 1. Both `/` and `/telemetry` prefixes work for all 4 signals + /validate
    // Logs via `/otlp/v1/logs` with gzip + protobuf
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&sample_logs_pb())?;
    let gz_logs = gz.finish()?;

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("content-type", "application/x-protobuf")
                .header("content-encoding", "gzip")
                .body(Body::from(gz_logs))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // Traces via `/telemetry/otlp/v1/traces` with zstd + protobuf
    let zstd_traces = build_raw_zstd_frame(&sample_traces_pb(), Some(16));
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/telemetry/otlp/v1/traces")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("content-type", "application/x-protobuf")
                .header("content-encoding", "zstd")
                .body(Body::from(zstd_traces))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // Metrics via `/telemetry/otlp/v1/metrics`
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/telemetry/otlp/v1/metrics")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("content-type", "application/x-protobuf")
                .body(Body::from(sample_metrics_pb()))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // Profiles via `/otlp/v1/profiles`
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/profiles")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("content-type", "application/x-protobuf")
                .body(Body::from(sample_profiles_pb()))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // Verify rows landed in WAL (logs + log exception + scrub count + traces + span exception + metrics + profile + sample + stack!)
    let pending = h.wal.wal().read_pending().await?;
    assert!(pending.iter().any(|r| r.table == "LogItemV3"));
    assert!(pending.iter().any(|r| r.table == "SpanItemV3"));
    assert!(pending.iter().any(|r| r.table == "MetricItemV3"));
    assert!(pending.iter().any(|r| r.table == "ProfileItemV3"));
    assert!(pending.iter().any(|r| r.table == "ExceptionItemV3"));

    // 2. GET /otlp/v1/validate and /telemetry/otlp/v1/validate
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/telemetry/otlp/v1/validate")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // 3. Unsupported Content-Encoding -> 415 + Accept-Encoding header
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("content-encoding", "br")
                .body(Body::from("{}"))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(resp.headers().contains_key("accept-encoding"));

    // 4. Oversized wire body -> 413
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("content-length", (2 * 1024 * 1024).to_string())
                .body(Body::from("{}"))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 5. Invalid JSON payload -> 400
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("content-type", "application/json")
                .body(Body::from("{invalid-json"))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // 6. Scrub rules or settings of the project that cannot be read -> 503 + Retry-After: 5
    for (are_rules, error) in [
        (true, "scrub-rules-unavailable"),
        (false, "project-settings-unavailable"),
    ] {
        h.scrub_store.set_unreadable("proj-1", are_rules);
        h.pipeline_cfg.set_unreadable("proj-1", !are_rules);
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/otlp/v1/logs")
                    .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                    .header("content-type", "application/x-protobuf")
                    .body(Body::from(sample_logs_pb()))?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE, "{error}");
        assert_eq!(
            resp.headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok()),
            Some("5")
        );
        let body = resp.into_body().collect().await?.to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&body)?;
        assert_eq!(body["error"], error);
    }
    h.pipeline_cfg.set_unreadable("proj-1", false);

    // 7. Budget rate-limit -> 429 + Retry-After
    h.budget.set_project_total_limits(
        "proj-1",
        BudgetLimits {
            daily_bytes: None,
            rate_bytes_per_sec: Some(1),
        },
    );
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("content-type", "application/x-protobuf")
                .body(Body::from(sample_logs_pb()))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(resp.headers().contains_key("retry-after"));

    // 8. TelemetryIngestionDisabled switch short-circuits -> 200 {}
    h.switch.set_disabled(true);
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .body(Body::from("anything"))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    h.switch.set_disabled(false);

    // Missing token -> 401
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .body(Body::from("{}"))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    Ok(())
}

#[tokio::test]
async fn otlp_grpc_real_http2_server_all_4_signals_and_status_codes() -> TestResult {
    let h = TestHarness::new()?;
    let handle = spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&h.service)).await?;
    let addr = handle.local_addr;

    assert_eq!(
        signal_for_grpc_path(GRPC_PATH_TRACES),
        Some(BudgetSignal::Traces)
    );
    assert_eq!(
        signal_for_grpc_path(GRPC_PATH_LOGS),
        Some(BudgetSignal::Logs)
    );
    assert_eq!(
        signal_for_grpc_path(GRPC_PATH_METRICS),
        Some(BudgetSignal::Metrics)
    );
    assert_eq!(
        signal_for_grpc_path(GRPC_PATH_PROFILES),
        Some(BudgetSignal::Profiles)
    );
    assert_eq!(signal_for_grpc_path("/unknown/Method"), None);

    // Frame codec edge cases
    assert!(decode_grpc_frame(&[0, 0, 0], 100).is_err());
    assert!(decode_grpc_frame(&[2, 0, 0, 0, 0], 100).is_err());
    assert!(decode_grpc_frame(&[0, 0, 0, 0, 10, 1, 2], 100).is_err());
    assert!(decode_grpc_frame(&encode_grpc_frame(&[0u8; 20], false), 10).is_err());

    // 1. All 4 Export RPCs succeed with GRPC_STATUS_OK (0)!
    for (path, payload) in [
        (GRPC_PATH_TRACES, sample_traces_pb()),
        (GRPC_PATH_LOGS, sample_logs_pb()),
        (GRPC_PATH_METRICS, sample_metrics_pb()),
        (GRPC_PATH_PROFILES, sample_profiles_pb()),
    ] {
        let frame = encode_grpc_frame(&payload, false);
        let (st, _hdrs, trailers, body) =
            send_h2_grpc(addr, path, &[(HEADER_ONEUPTIME_TOKEN, "srv-token")], frame).await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            trailers.get("grpc-status").and_then(|v| v.to_str().ok()),
            Some(GRPC_STATUS_OK.to_string().as_str())
        );
        // Empty 5-byte gRPC response frame
        assert_eq!(body.as_ref(), &[0, 0, 0, 0, 0]);
    }

    // 2. Compressed gRPC frame (`grpc-encoding: gzip`) succeeds!
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&sample_logs_pb())?;
    let gz_frame = encode_grpc_frame(&gz.finish()?, true);
    let (_st, _hdrs, trailers, _body) = send_h2_grpc(
        addr,
        GRPC_PATH_LOGS,
        &[
            (HEADER_ONEUPTIME_TOKEN, "srv-token"),
            ("grpc-encoding", "gzip"),
        ],
        gz_frame,
    )
    .await?;
    assert_eq!(
        trailers.get("grpc-status").and_then(|v| v.to_str().ok()),
        Some("0")
    );

    // 3. Unknown method -> UNIMPLEMENTED (12)
    let (_st, hdrs, trailers, _) = send_h2_grpc(
        addr,
        "/opentelemetry.proto.collector.unknown.v1.Service/Export",
        &[(HEADER_ONEUPTIME_TOKEN, "srv-token")],
        encode_grpc_frame(&[], false),
    )
    .await?;
    let code = trailers
        .get("grpc-status")
        .or_else(|| hdrs.get("grpc-status"))
        .and_then(|v| v.to_str().ok());
    assert_eq!(code, Some(GRPC_STATUS_UNIMPLEMENTED.to_string().as_str()));

    // 4. Missing token -> UNAUTHENTICATED (16)
    let (_st, hdrs, trailers, _) = send_h2_grpc(
        addr,
        GRPC_PATH_LOGS,
        &[],
        encode_grpc_frame(&sample_logs_pb(), false),
    )
    .await?;
    let code = trailers
        .get("grpc-status")
        .or_else(|| hdrs.get("grpc-status"))
        .and_then(|v| v.to_str().ok());
    assert_eq!(code, Some(GRPC_STATUS_UNAUTHENTICATED.to_string().as_str()));

    // 5. Browser & Mobile keys REJECTED on gRPC with PERMISSION_DENIED (7)!
    for pub_tok in ["browser-token", "mobile-token"] {
        let (_st, hdrs, trailers, _) = send_h2_grpc(
            addr,
            GRPC_PATH_LOGS,
            &[(HEADER_ONEUPTIME_TOKEN, pub_tok)],
            encode_grpc_frame(&sample_logs_pb(), false),
        )
        .await?;
        let code = trailers
            .get("grpc-status")
            .or_else(|| hdrs.get("grpc-status"))
            .and_then(|v| v.to_str().ok());
        assert_eq!(
            code,
            Some(GRPC_STATUS_PERMISSION_DENIED.to_string().as_str())
        );
    }

    // 6. Rate-limited -> RESOURCE_EXHAUSTED (8) WITH grpc-status-details-bin containing RetryInfo!
    h.shedder.shed_project("proj-1", BudgetSignal::Logs, 9);
    let (_st, hdrs, trailers, _) = send_h2_grpc(
        addr,
        GRPC_PATH_LOGS,
        &[(HEADER_ONEUPTIME_TOKEN, "srv-token")],
        encode_grpc_frame(&sample_logs_pb(), false),
    )
    .await?;
    let code = trailers
        .get("grpc-status")
        .or_else(|| hdrs.get("grpc-status"))
        .and_then(|v| v.to_str().ok());
    assert_eq!(
        code,
        Some(GRPC_STATUS_RESOURCE_EXHAUSTED.to_string().as_str())
    );
    let details_b64 = trailers
        .get("grpc-status-details-bin")
        .or_else(|| hdrs.get("grpc-status-details-bin"))
        .and_then(|v| v.to_str().ok())
        .ok_or("expected grpc-status-details-bin")?;
    let details_raw = base64::engine::general_purpose::STANDARD_NO_PAD.decode(details_b64)?;
    let mut r = ProtoReader::new(&details_raw);
    let mut saw_retry_info = false;
    while let Some((f, wt)) = r.next_tag()? {
        if f == 3 && wt == 2 {
            let any_bytes = r.read_bytes()?;
            if std::str::from_utf8(any_bytes)
                .unwrap_or("")
                .contains(RETRY_INFO_TYPE_URL)
                || any_bytes
                    .windows(RETRY_INFO_TYPE_URL.len())
                    .any(|w| w == RETRY_INFO_TYPE_URL.as_bytes())
            {
                saw_retry_info = true;
            }
        } else {
            r.skip_field(wt)?;
        }
    }
    assert!(saw_retry_info);
    h.shedder.clear_project("proj-1", BudgetSignal::Logs);

    // 7. Scrub rules or settings that cannot be read -> UNAVAILABLE (14) WITH RetryInfo!
    for are_rules in [true, false] {
        h.scrub_store.set_unreadable("proj-1", are_rules);
        h.pipeline_cfg.set_unreadable("proj-1", !are_rules);
        let (_st, hdrs, trailers, _) = send_h2_grpc(
            addr,
            GRPC_PATH_LOGS,
            &[(HEADER_ONEUPTIME_TOKEN, "srv-token")],
            encode_grpc_frame(&sample_logs_pb(), false),
        )
        .await?;
        let code = trailers
            .get("grpc-status")
            .or_else(|| hdrs.get("grpc-status"))
            .and_then(|v| v.to_str().ok());
        assert_eq!(code, Some(GRPC_STATUS_UNAVAILABLE.to_string().as_str()));
        assert!(trailers
            .get("grpc-status-details-bin")
            .or_else(|| hdrs.get("grpc-status-details-bin"))
            .is_some());
    }
    h.pipeline_cfg.set_unreadable("proj-1", false);

    // 8. Corrupt gRPC frame -> INVALID_ARGUMENT (3)
    let (_st, hdrs, trailers, _) = send_h2_grpc(
        addr,
        GRPC_PATH_LOGS,
        &[(HEADER_ONEUPTIME_TOKEN, "srv-token")],
        vec![0, 0],
    )
    .await?;
    let code = trailers
        .get("grpc-status")
        .or_else(|| hdrs.get("grpc-status"))
        .and_then(|v| v.to_str().ok());
    assert_eq!(
        code,
        Some(GRPC_STATUS_INVALID_ARGUMENT.to_string().as_str())
    );

    // 9. Daily budget exhausted -> RESOURCE_EXHAUSTED (8) WITHOUT RetryInfo!
    h.budget.set_project_signal_limits(
        "proj-1",
        BudgetSignal::Logs,
        BudgetLimits {
            daily_bytes: Some(1),
            rate_bytes_per_sec: None,
        },
    );
    let (_st, hdrs, trailers, _) = send_h2_grpc(
        addr,
        GRPC_PATH_LOGS,
        &[(HEADER_ONEUPTIME_TOKEN, "srv-token")],
        encode_grpc_frame(&sample_logs_pb(), false),
    )
    .await?;
    let code = trailers
        .get("grpc-status")
        .or_else(|| hdrs.get("grpc-status"))
        .and_then(|v| v.to_str().ok());
    assert_eq!(
        code,
        Some(GRPC_STATUS_RESOURCE_EXHAUSTED.to_string().as_str())
    );
    assert!(trailers
        .get("grpc-status-details-bin")
        .or_else(|| hdrs.get("grpc-status-details-bin"))
        .is_none());

    // 10. Disabled switch short-circuits -> OK (0)
    h.switch.set_disabled(true);
    let (_st, _hdrs, trailers, _) =
        send_h2_grpc(addr, GRPC_PATH_LOGS, &[], encode_grpc_frame(&[], false)).await?;
    assert_eq!(
        trailers.get("grpc-status").and_then(|v| v.to_str().ok()),
        Some("0")
    );

    handle.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn otlp_http_and_grpc_edge_cases_json_deflate_pinned_drops_and_backpressure() -> TestResult {
    let h = TestHarness::new()?;
    assert!(format!("{:?}", h.service).contains("OtlpIngestService"));

    // Add a service-pinned server key & a drop filter that drops debug logs & health traces
    h._keys.insert_policy(
        "pinned-token",
        TelemetryIngestionKeyPolicy {
            project_id: "proj-pin".into(),
            ingestion_key_id: "key-pin".into(),
            key_type: TelemetryIngestionKeyType::Server,
            is_enabled: true,
            expires_at: None,
            allowed_origins: vec![],
            pinned_service_name: Some("pinned-svc".into()),
            requests_per_minute_limit: None,
        },
    );
    h.pipeline_cfg.set_config(
        "proj-pin",
        ProjectPipelineConfig {
            log_drop_filters: vec![ou_telemetry::pipelines::DropFilterRule {
                id: "d1".into(),
                name: "drop debug".into(),
                filter_query: "severityText = 'DEBUG'".into(),
                action: ou_telemetry::pipelines::DropFilterAction::Drop,
                sample_percentage: None,
                sort_order: 1,
            }],
            trace_drop_filters: vec![ou_telemetry::pipelines::DropFilterRule {
                id: "t1".into(),
                name: "drop health".into(),
                filter_query: "name = 'GET /health'".into(),
                action: ou_telemetry::pipelines::DropFilterAction::Drop,
                sample_percentage: None,
                sort_order: 1,
            }],
            metric_rules: vec![ou_telemetry::pipelines::MetricPipelineRule {
                id: "m-drop".into(),
                service_id: None,
                rule_type: ou_telemetry::pipelines::MetricPipelineRuleType::Drop,
                filter_condition: ou_telemetry::pipelines::MetricFilterCombinator::All,
                filters: vec![ou_telemetry::pipelines::MetricRuleFilter {
                    check_on: ou_telemetry::pipelines::MetricFilterCheckOn::MetricName,
                    attribute_key: None,
                    condition_type: ou_telemetry::pipelines::MetricFilterConditionType::Equals,
                    value: Some("m.drop".into()),
                }],
                rename_from_key: None,
                rename_to_key: None,
                add_attribute_key: None,
                add_attribute_value: None,
                redact_replacement: None,
                sample_percentage: None,
                sort_order: 1,
            }],
            retention_days: 0, // exercises fallback to 15 days!
            ..ProjectPipelineConfig::default()
        },
    );

    let app = build_otlp_http_router(Arc::clone(&h.service));

    // 1. JSON ingest across all 4 signals with pinned_service_name + drop filters + deflate encoding
    let logs_json = serde_json::json!({
        "resourceLogs": [{
            "scopeLogs": [{
                "logRecords": [
                    { "severityNumber": 5, "body": { "stringValue": "dropped-debug" } },
                    { "severityNumber": 9, "body": { "stringValue": "kept-info" } }
                ]
            }]
        }]
    });
    let mut def = flate2::write::ZlibEncoder::new(Vec::new(), Compression::default());
    def.write_all(&serde_json::to_vec(&logs_json)?)?;
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header(HEADER_ONEUPTIME_TOKEN, "pinned-token")
                .header("content-type", "application/json")
                .header("content-encoding", "deflate")
                .body(Body::from(def.finish()?))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    let traces_json = serde_json::json!({
        "resourceSpans": [{
            "scopeSpans": [{
                "spans": [
                    { "traceId": "aa".repeat(16), "spanId": "11".repeat(8), "name": "GET /health", "kind": 2 },
                    { "traceId": "aa".repeat(16), "spanId": "22".repeat(8), "name": "POST /orders", "kind": 2 }
                ]
            }]
        }]
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/traces")
                .header(HEADER_ONEUPTIME_TOKEN, "pinned-token")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&traces_json)?))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    let metrics_json = serde_json::json!({
        "resourceMetrics": [{
            "scopeMetrics": [{
                "metrics": [
                    {
                        "name": "m.drop",
                        "gauge": { "dataPoints": [{ "timeUnixNano": "10", "asDouble": 1.0 }] }
                    },
                    {
                        "name": "m.pin",
                        "gauge": { "dataPoints": [{ "timeUnixNano": "10", "asDouble": 1.0 }] }
                    }
                ]
            }]
        }]
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/metrics")
                .header(HEADER_ONEUPTIME_TOKEN, "pinned-token")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&metrics_json)?))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    let profiles_json = serde_json::json!({
        "dictionary": { "stringTable": ["", "cpu", "ns"] },
        "resourceProfiles": [{
            "scopeProfiles": [{
                "profiles": [{
                    "sampleType": { "typeStrindex": 1, "unitStrindex": 2 },
                    "profileId": "ab".repeat(16),
                    "timeUnixNano": "10",
                    "durationNano": "5",
                    "samples": []
                }]
            }]
        }]
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/telemetry/otlp/v1/profiles")
                .header(HEADER_ONEUPTIME_TOKEN, "pinned-token")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&profiles_json)?))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // 2. GET /otlp/v1/validate on root prefix
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/otlp/v1/validate")
                .header(HEADER_ONEUPTIME_TOKEN, "pinned-token")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // 3. Trace scrub store unreadable -> 503 + Retry-After: 5
    h.scrub_store.set_unreadable("proj-pin", true);
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/traces")
                .header(HEADER_ONEUPTIME_TOKEN, "pinned-token")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&traces_json)?))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    h.scrub_store.set_unreadable("proj-pin", false);

    // 4. Streaming body exceeding max_wire_bytes WITHOUT Content-Length header -> 413
    let huge = vec![b' '; h.service.max_wire_bytes + 16];
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .body(Body::from(huge))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 5. WAL backpressure surfaced as HTTP 503 & gRPC UNAVAILABLE (14)
    let bp_dir = tempfile::tempdir()?;
    let mut full_log = WalConfig::new(bp_dir.path().join("wal-bp"));
    full_log.max_total_bytes = 4; // no request fits on the disk
    let mut bp_wal_cfg = WalBatcherConfig::new(full_log);
    bp_wal_cfg.backpressure_status = 503;
    let bp_wal = Arc::new(WalBatchWriter::open(bp_wal_cfg)?);
    let bp_svc = Arc::new(OtlpIngestService {
        switch: Arc::clone(&h.switch),
        key_lookup: Arc::clone(&h._keys) as _,
        rpm_limiter: Arc::clone(&h._rpm) as _,
        shedder: Arc::clone(&h.shedder) as _,
        budget_gate: Arc::clone(&h.budget) as _,
        scrub_store: Arc::clone(&h.scrub_store) as _,
        pipeline_config: Arc::clone(&h.pipeline_cfg) as _,
        wal_writer: bp_wal,
        encryption_secret: "test-secret".into(),
        max_wire_bytes: 1024 * 1024,
        max_decompressed_bytes: 2 * 1024 * 1024,
        service_resolver: service_resolver(),
    });
    let bp_app = build_otlp_http_router(Arc::clone(&bp_svc));
    let resp = bp_app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("content-type", "application/x-protobuf")
                .body(Body::from(sample_logs_pb()))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);

    // 6. Real gRPC edge cases: deflate/zstd/unknown encoding, corrupt protobuf, WAL backpressure, Debug
    let grpc_handle = spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&bp_svc)).await?;
    assert!(format!("{grpc_handle:?}").contains("OtlpGrpcServerHandle"));
    let gaddr = grpc_handle.local_addr;

    // Backpressure on gRPC -> UNAVAILABLE (14) with RetryInfo
    let (_st, hdrs, trailers, _) = send_h2_grpc(
        gaddr,
        GRPC_PATH_LOGS,
        &[(HEADER_ONEUPTIME_TOKEN, "srv-token")],
        encode_grpc_frame(&sample_logs_pb(), false),
    )
    .await?;
    let code = trailers
        .get("grpc-status")
        .or_else(|| hdrs.get("grpc-status"))
        .and_then(|v| v.to_str().ok());
    assert_eq!(code, Some(GRPC_STATUS_UNAVAILABLE.to_string().as_str()));

    // Unknown grpc-encoding -> INVALID_ARGUMENT (3)
    let (_st, hdrs, trailers, _) = send_h2_grpc(
        gaddr,
        GRPC_PATH_LOGS,
        &[
            (HEADER_ONEUPTIME_TOKEN, "srv-token"),
            ("grpc-encoding", "snappy"),
        ],
        encode_grpc_frame(&sample_logs_pb(), true),
    )
    .await?;
    let code = trailers
        .get("grpc-status")
        .or_else(|| hdrs.get("grpc-status"))
        .and_then(|v| v.to_str().ok());
    assert_eq!(
        code,
        Some(GRPC_STATUS_INVALID_ARGUMENT.to_string().as_str())
    );

    // Corrupt protobuf on gRPC -> INVALID_ARGUMENT (3)
    let (_st, hdrs, trailers, _) = send_h2_grpc(
        gaddr,
        GRPC_PATH_LOGS,
        &[(HEADER_ONEUPTIME_TOKEN, "srv-token")],
        encode_grpc_frame(&[0xff, 0xff, 0xff], false),
    )
    .await?;
    let code = trailers
        .get("grpc-status")
        .or_else(|| hdrs.get("grpc-status"))
        .and_then(|v| v.to_str().ok());
    assert_eq!(
        code,
        Some(GRPC_STATUS_INVALID_ARGUMENT.to_string().as_str())
    );

    // map_auth_refusal_to_grpc status mapping coverage (402, 403 non-budget, 422, 429, 503)
    for (http_st, expected_grpc) in [
        (StatusCode::UNAUTHORIZED, GRPC_STATUS_UNAUTHENTICATED),
        (StatusCode::PAYMENT_REQUIRED, GRPC_STATUS_PERMISSION_DENIED),
        (StatusCode::FORBIDDEN, GRPC_STATUS_PERMISSION_DENIED),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            GRPC_STATUS_PERMISSION_DENIED,
        ),
        (
            StatusCode::TOO_MANY_REQUESTS,
            GRPC_STATUS_RESOURCE_EXHAUSTED,
        ),
        (StatusCode::SERVICE_UNAVAILABLE, GRPC_STATUS_UNAVAILABLE),
    ] {
        let refusal = ou_telemetry::auth::AuthRefusal {
            status: http_st,
            message: "test".into(),
            retry_after_seconds: None,
            budget_refusal: None,
            field: ou_telemetry::auth::RefusalField::Message,
        };
        let (gc, _, _) = ou_telemetry::otlp_grpc::map_auth_refusal_to_grpc(&refusal);
        assert_eq!(gc, expected_grpc);
    }

    grpc_handle.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn otlp_http_decompressed_bomb_and_grpc_deflate_zstd_encodings() -> TestResult {
    let h = TestHarness::new()?;

    // 1. HTTP decompression bomb exceeding max_decompressed_bytes -> 413
    let small_svc = Arc::new(OtlpIngestService {
        switch: Arc::clone(&h.switch),
        key_lookup: Arc::clone(&h._keys) as _,
        rpm_limiter: Arc::clone(&h._rpm) as _,
        shedder: Arc::clone(&h.shedder) as _,
        budget_gate: Arc::clone(&h.budget) as _,
        scrub_store: Arc::clone(&h.scrub_store) as _,
        pipeline_config: Arc::clone(&h.pipeline_cfg) as _,
        wal_writer: Arc::clone(&h.wal),
        encryption_secret: "test-secret".into(),
        max_wire_bytes: 1024 * 1024,
        max_decompressed_bytes: 128, // tiny decompressed cap!
        service_resolver: service_resolver(),
    });
    let mut gz = GzEncoder::new(Vec::new(), Compression::best());
    gz.write_all(&[b'A'; 4096])?;
    let resp = build_otlp_http_router(Arc::clone(&small_svc))
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("content-encoding", "gzip")
                .body(Body::from(gz.finish()?))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 2. gRPC deflate & zstd `grpc-encoding` frames succeed!
    let grpc = spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&h.service)).await?;
    let addr = grpc.local_addr;

    let mut def = flate2::write::ZlibEncoder::new(Vec::new(), Compression::default());
    def.write_all(&sample_logs_pb())?;
    let (_st, _h, trailers, _) = send_h2_grpc(
        addr,
        GRPC_PATH_LOGS,
        &[
            (HEADER_ONEUPTIME_TOKEN, "srv-token"),
            ("grpc-encoding", "deflate"),
        ],
        encode_grpc_frame(&def.finish()?, true),
    )
    .await?;
    assert_eq!(
        trailers.get("grpc-status").and_then(|v| v.to_str().ok()),
        Some("0")
    );

    let zstd_payload = build_raw_zstd_frame(&sample_logs_pb(), Some(16));
    let (_st, _h, trailers, _) = send_h2_grpc(
        addr,
        GRPC_PATH_LOGS,
        &[
            (HEADER_ONEUPTIME_TOKEN, "srv-token"),
            ("grpc-encoding", "zstd"),
        ],
        encode_grpc_frame(&zstd_payload, true),
    )
    .await?;
    assert_eq!(
        trailers.get("grpc-status").and_then(|v| v.to_str().ok()),
        Some("0")
    );

    // gRPC identity with compressed=true flag succeeds cleanly
    let (_st, _h, trailers, _) = send_h2_grpc(
        addr,
        GRPC_PATH_LOGS,
        &[
            (HEADER_ONEUPTIME_TOKEN, "srv-token"),
            ("grpc-encoding", "identity"),
        ],
        encode_grpc_frame(&sample_logs_pb(), true),
    )
    .await?;
    assert_eq!(
        trailers.get("grpc-status").and_then(|v| v.to_str().ok()),
        Some("0")
    );

    // gRPC corrupt compressed stream -> INVALID_ARGUMENT (3)
    let (_st, hdrs, trailers, _) = send_h2_grpc(
        addr,
        GRPC_PATH_LOGS,
        &[
            (HEADER_ONEUPTIME_TOKEN, "srv-token"),
            ("grpc-encoding", "gzip"),
        ],
        encode_grpc_frame(b"not-valid-gzip", true),
    )
    .await?;
    let code = trailers
        .get("grpc-status")
        .or_else(|| hdrs.get("grpc-status"))
        .and_then(|v| v.to_str().ok());
    assert_eq!(
        code,
        Some(GRPC_STATUS_INVALID_ARGUMENT.to_string().as_str())
    );

    // gRPC unknown status fallback in map_auth_refusal_to_grpc (e.g. 500 -> UNAVAILABLE 14)
    let other_ref = ou_telemetry::auth::AuthRefusal {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: "boom".into(),
        retry_after_seconds: None,
        budget_refusal: None,
        field: ou_telemetry::auth::RefusalField::Error,
    };
    let (gc, message, _) = ou_telemetry::otlp_grpc::map_auth_refusal_to_grpc(&other_ref);
    assert_eq!(gc, GRPC_STATUS_UNAVAILABLE);
    assert_eq!(
        message,
        "Telemetry ingest temporarily unavailable. Please retry."
    );

    // Direct `ingest_decoded_signal` with SecurityEvents + host-only resource (no service.name)
    let auth_direct = ou_telemetry::auth::AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            project_id: "proj-1".into(),
            ingestion_key_id: "key-srv".into(),
            key_type: TelemetryIngestionKeyType::Server,
            is_enabled: true,
            expires_at: None,
            allowed_origins: vec![],
            pinned_service_name: None,
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: ou_telemetry::auth::BatchCount::default(),
    };
    let sec_stats = h
        .service
        .ingest_decoded_signal(
            &auth_direct,
            BudgetSignal::SecurityEvents,
            false,
            b"{}",
            None,
        )
        .await?;
    assert_eq!(sec_stats.accepted_rows, 0);

    let host_only = serde_json::json!({
        "resourceLogs": [{
            "resource": { "attributes": [{ "key": "host.name", "value": { "stringValue": "vm-01" } }] },
            "scopeLogs": [{ "logRecords": [{ "body": { "stringValue": "hi" } }] }]
        }]
    });
    let host_stats = h
        .service
        .ingest_decoded_signal(
            &auth_direct,
            BudgetSignal::Logs,
            false,
            &serde_json::to_vec(&host_only)?,
            None,
        )
        .await?;
    assert_eq!(host_stats.accepted_rows, 1);

    grpc.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn otlp_grpc_oversized_frame_percent_encoding_and_budget_rate_limit() -> TestResult {
    let h = TestHarness::new()?;

    // 1. Oversized gRPC frame exceeding max_wire_bytes -> RESOURCE_EXHAUSTED (8)
    let small_svc = Arc::new(OtlpIngestService {
        switch: Arc::clone(&h.switch),
        key_lookup: Arc::clone(&h._keys) as _,
        rpm_limiter: Arc::clone(&h._rpm) as _,
        shedder: Arc::clone(&h.shedder) as _,
        budget_gate: Arc::clone(&h.budget) as _,
        scrub_store: Arc::clone(&h.scrub_store) as _,
        pipeline_config: Arc::clone(&h.pipeline_cfg) as _,
        wal_writer: Arc::clone(&h.wal),
        encryption_secret: "test-secret".into(),
        max_wire_bytes: 64,          // tiny wire cap!
        max_decompressed_bytes: 128, // tiny decompressed cap!
        service_resolver: service_resolver(),
    });
    let grpc = spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&small_svc)).await?;
    let addr = grpc.local_addr;

    // Raw HTTP/2 body > max_wire_bytes + 5 -> RESOURCE_EXHAUSTED (8)
    let (_st, hdrs, trailers, _) = send_h2_grpc(
        addr,
        GRPC_PATH_LOGS,
        &[(HEADER_ONEUPTIME_TOKEN, "srv-token")],
        encode_grpc_frame(&[0u8; 200], false),
    )
    .await?;
    let code = trailers
        .get("grpc-status")
        .or_else(|| hdrs.get("grpc-status"))
        .and_then(|v| v.to_str().ok());
    assert_eq!(
        code,
        Some(GRPC_STATUS_RESOURCE_EXHAUSTED.to_string().as_str())
    );

    // Compressed bomb exceeding max_decompressed_bytes (128B) while wire fits in 64B -> RESOURCE_EXHAUSTED (8)
    let mut gz = GzEncoder::new(Vec::new(), Compression::best());
    gz.write_all(&[b'B'; 512])?;
    let gz_bytes = gz.finish()?;
    assert!(gz_bytes.len() <= 64);
    let (_st, hdrs, trailers, _) = send_h2_grpc(
        addr,
        GRPC_PATH_LOGS,
        &[
            (HEADER_ONEUPTIME_TOKEN, "srv-token"),
            ("grpc-encoding", "gzip"),
        ],
        encode_grpc_frame(&gz_bytes, true),
    )
    .await?;
    let code = trailers
        .get("grpc-status")
        .or_else(|| hdrs.get("grpc-status"))
        .and_then(|v| v.to_str().ok());
    assert_eq!(
        code,
        Some(GRPC_STATUS_RESOURCE_EXHAUSTED.to_string().as_str())
    );

    // Message containing `%` / non-ASCII gets percent-encoded cleanly in grpc-message header!
    h._keys.insert_outcome(
        "tok-pct",
        ou_telemetry::auth::KeyLookupOutcome::ProjectBlocked("100% blocked — café".into()),
    );
    let (_st, hdrs, trailers, _) = send_h2_grpc(
        addr,
        GRPC_PATH_LOGS,
        &[(HEADER_ONEUPTIME_TOKEN, "tok-pct")],
        encode_grpc_frame(&[], false),
    )
    .await?;
    let msg_hdr = trailers
        .get("grpc-message")
        .or_else(|| hdrs.get("grpc-message"))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(msg_hdr.contains("%25"));

    // map_auth_refusal_to_grpc with RateLimited budget refusal carries retry_after_seconds
    let rate_ref = ou_telemetry::auth::AuthRefusal {
        status: StatusCode::TOO_MANY_REQUESTS,
        message: "rate".into(),
        retry_after_seconds: Some(7),
        budget_refusal: Some(ou_telemetry::auth::BudgetRefusal {
            kind: ou_telemetry::auth::BudgetRefusalKind::RateLimited,
            scope: ou_telemetry::auth::BudgetScope::ProjectTotal,
            message: "rate limited".into(),
            resets_at: chrono::Utc::now(),
            retry_after_seconds: Some(7),
        }),
        field: ou_telemetry::auth::RefusalField::Message,
    };
    let (gc, _, retry) = ou_telemetry::otlp_grpc::map_auth_refusal_to_grpc(&rate_ref);
    assert_eq!(gc, GRPC_STATUS_RESOURCE_EXHAUSTED);
    assert_eq!(retry, Some(7));

    // Direct `ingest_decoded_signal` with SecurityEvents + host-only resource (no service.name)
    let auth_direct = ou_telemetry::auth::AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            project_id: "proj-1".into(),
            ingestion_key_id: "key-srv".into(),
            key_type: TelemetryIngestionKeyType::Server,
            is_enabled: true,
            expires_at: None,
            allowed_origins: vec![],
            pinned_service_name: None,
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: ou_telemetry::auth::BatchCount::default(),
    };
    let sec_stats = h
        .service
        .ingest_decoded_signal(
            &auth_direct,
            BudgetSignal::SecurityEvents,
            false,
            b"{}",
            None,
        )
        .await?;
    assert_eq!(sec_stats.accepted_rows, 0);

    let host_only = serde_json::json!({
        "resourceLogs": [{
            "resource": { "attributes": [{ "key": "host.name", "value": { "stringValue": "vm-01" } }] },
            "scopeLogs": [{ "logRecords": [{ "body": { "stringValue": "hi" } }] }]
        }]
    });
    let host_stats = h
        .service
        .ingest_decoded_signal(
            &auth_direct,
            BudgetSignal::Logs,
            false,
            &serde_json::to_vec(&host_only)?,
            None,
        )
        .await?;
    assert_eq!(host_stats.accepted_rows, 1);

    grpc.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn otlp_http_reads_trailers_refuses_a_failed_upload_and_answers_a_broken_wal() -> TestResult {
    let h = TestHarness::new()?;
    let app = build_otlp_http_router(Arc::clone(&h.service));
    let post = |body: Body| {
        Request::builder()
            .method(Method::POST)
            .uri("/otlp/v1/traces")
            .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
            .header("content-type", "application/x-protobuf")
            .body(body)
    };

    // A chunked upload ending in trailers is read to its end and ingested;
    // the trailers are ignored.
    let (tx, body) = channel_body();
    tx.send(Ok(Frame::data(Bytes::from(sample_traces_pb()))))
        .await?;
    tx.send(Ok(Frame::trailers(checksum_trailers()))).await?;
    drop(tx);
    let resp = app.clone().oneshot(post(Body::new(body))?).await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let written = h.wal.wal().read_pending().await?.len();
    assert!(written > 0);

    // An upload that fails part-way (the client went away) is refused and
    // nothing of it is ingested.
    let (tx, body) = channel_body();
    tx.send(Ok(Frame::data(Bytes::from_static(b"\x0a\x02"))))
        .await?;
    tx.send(Err(std::io::Error::other("connection reset")))
        .await?;
    drop(tx);
    let resp = app.clone().oneshot(post(Body::new(body))?).await?;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let json: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await?.to_bytes())?;
    assert_eq!(json["error"], "invalid-compressed-body");
    assert_eq!(h.wal.wal().read_pending().await?.len(), written);

    // A WAL that cannot be written (its directory is gone) is a 503 the
    // exporter retries after Retry-After, not a lost batch.
    std::fs::remove_dir_all(h.dir.path().join("wal"))?;
    let resp = app
        .clone()
        .oneshot(post(Body::from(sample_traces_pb()))?)
        .await?;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        resp.headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()),
        Some("5")
    );
    let json: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await?.to_bytes())?;
    assert_eq!(json["error"], "telemetry-storage-unavailable");
    Ok(())
}

/// The `SETTINGS_MAX_CONCURRENT_STREAMS` the OTLP/gRPC server at `addr` sends
/// a client that opens an HTTP/2 connection, read off the wire.
async fn advertised_max_concurrent_streams(
    addr: SocketAddr,
) -> Result<Option<u32>, Box<dyn std::error::Error>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = TcpStream::connect(addr).await?;
    // The client preface, and an empty SETTINGS frame.
    stream
        .write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n")
        .await?;
    stream.write_all(&[0, 0, 0, 0x4, 0, 0, 0, 0, 0]).await?;
    loop {
        let mut header = [0_u8; 9];
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            stream.read_exact(&mut header),
        )
        .await??;
        let length =
            usize::from(header[0]) << 16 | usize::from(header[1]) << 8 | usize::from(header[2]);
        let mut payload = vec![0_u8; length];
        stream.read_exact(&mut payload).await?;
        // The server's own SETTINGS: type 0x4 without the ACK flag.
        if header[3] != 0x4 || header[4] & 0x1 != 0 {
            continue;
        }
        let (entries, _) = payload.as_chunks::<6>();
        return Ok(entries.iter().find_map(|entry| {
            let id = u16::from_be_bytes([entry[0], entry[1]]);
            (id == 0x3).then(|| u32::from_be_bytes([entry[2], entry[3], entry[4], entry[5]]))
        }));
    }
}

#[tokio::test]
async fn otlp_grpc_takes_as_many_streams_at_once_as_grpc_max_concurrent_streams_says() -> TestResult
{
    let h = TestHarness::new()?;
    // Unset: Node's 256.
    let mut warnings = Vec::new();
    let unset = grpc_max_concurrent_streams(&ou_config::EnvSource::new(), &mut warnings);
    assert_eq!(unset, DEFAULT_GRPC_MAX_CONCURRENT_STREAMS);
    let grpc = spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&h.service)).await?;
    assert_eq!(
        advertised_max_concurrent_streams(grpc.local_addr).await?,
        Some(256)
    );
    grpc.shutdown().await;

    let env = ou_config::EnvSource::from_pairs([("GRPC_MAX_CONCURRENT_STREAMS", "100")]);
    let streams = grpc_max_concurrent_streams(&env, &mut warnings);
    assert_eq!(streams, 100);
    let grpc = spawn_otlp_grpc_server_with_streams(
        "127.0.0.1:0".parse()?,
        Arc::clone(&h.service),
        streams,
    )
    .await?;
    assert_eq!(
        advertised_max_concurrent_streams(grpc.local_addr).await?,
        Some(100)
    );
    grpc.shutdown().await;

    // Not a whole number of 1 or more: a warning, and the default.
    let zero = ou_config::EnvSource::from_pairs([("GRPC_MAX_CONCURRENT_STREAMS", "0")]);
    assert_eq!(grpc_max_concurrent_streams(&zero, &mut warnings), 256);
    assert_eq!(warnings.len(), 1);
    Ok(())
}

#[tokio::test]
async fn otlp_grpc_reads_request_trailers_and_outlives_a_reset_upload() -> TestResult {
    let h = TestHarness::new()?;
    let grpc = spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&h.service)).await?;
    let addr = grpc.local_addr;
    let stream = TcpStream::connect(addr).await?;
    let (mut sender, conn) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(stream)).await?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let request = |body: ChannelBody| {
        Request::builder()
            .method(Method::POST)
            .uri(format!("http://{addr}{GRPC_PATH_TRACES}"))
            .header("content-type", "application/grpc")
            .header("te", "trailers")
            .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
            .body(body)
    };
    let traces_frame = || Bytes::from(encode_grpc_frame(&sample_traces_pb(), false));
    let grpc_status = |trailers: Option<&http::HeaderMap>| {
        trailers
            .and_then(|t| t.get("grpc-status"))
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };

    // A request whose body ends in trailers is read to its end and ingested.
    let (tx, body) = channel_body();
    tx.send(Ok(Frame::data(traces_frame()))).await?;
    tx.send(Ok(Frame::trailers(checksum_trailers()))).await?;
    drop(tx);
    let collected = sender
        .send_request(request(body)?)
        .await?
        .into_body()
        .collect()
        .await?;
    assert_eq!(grpc_status(collected.trailers()).as_deref(), Some("0"));
    let per_request = h.wal.wal().read_pending().await?.len();
    assert!(per_request > 0);

    // A client that resets its upload part-way gets no answer and nothing
    // of it is ingested; the connection's later streams are served.
    let (tx, body) = channel_body();
    tx.send(Ok(Frame::data(Bytes::from_static(&[0, 0, 0, 0, 64]))))
        .await?;
    let pending = sender.send_request(request(body)?);
    let (answer, sent) = tokio::join!(pending, async {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        tx.send(Err(std::io::Error::other("client gave up"))).await
    });
    sent?;
    assert!(answer.is_err());

    let (tx, body) = channel_body();
    tx.send(Ok(Frame::data(traces_frame()))).await?;
    drop(tx);
    let collected = sender
        .send_request(request(body)?)
        .await?
        .into_body()
        .collect()
        .await?;
    assert_eq!(grpc_status(collected.trailers()).as_deref(), Some("0"));
    assert_eq!(h.wal.wal().read_pending().await?.len(), 2 * per_request);

    // A WAL that cannot be written is UNAVAILABLE with a retry delay.
    std::fs::remove_dir_all(h.dir.path().join("wal"))?;
    let (st, headers, _trailers, _body) = send_h2_grpc(
        addr,
        GRPC_PATH_TRACES,
        &[(HEADER_ONEUPTIME_TOKEN, "srv-token")],
        encode_grpc_frame(&sample_traces_pb(), false),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        headers.get("grpc-status").and_then(|v| v.to_str().ok()),
        Some(GRPC_STATUS_UNAVAILABLE.to_string().as_str())
    );
    assert!(headers.contains_key("grpc-status-details-bin"));
    grpc.shutdown().await;
    Ok(())
}

/// CPU time the calling thread has used, in clock ticks
/// (`/proc/thread-self/stat` fields 14 and 15, utime and stime).
#[cfg(target_os = "linux")]
fn thread_cpu_ticks() -> Result<u64, Box<dyn std::error::Error>> {
    let stat = std::fs::read_to_string("/proc/thread-self/stat")?;
    let (_, after_name) = stat.rsplit_once(')').ok_or("no comm field")?;
    let fields: Vec<&str> = after_name.split_whitespace().collect();
    let utime: u64 = fields.get(11).ok_or("no utime")?.parse()?;
    let stime: u64 = fields.get(12).ok_or("no stime")?.parse()?;
    Ok(utime.saturating_add(stime))
}

#[cfg(target_os = "linux")]
#[test]
fn a_dropped_grpc_server_handle_leaves_the_server_serving_and_idle() -> TestResult {
    // The server runs on a runtime of its own thread, so the CPU that thread
    // spends while nothing is asked of the server is the accept loop's.
    let worker = std::thread::spawn(|| -> Result<u64, String> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        rt.block_on(async {
            let h = TestHarness::new()?;
            let handle =
                spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&h.service)).await?;
            let addr = handle.local_addr;
            drop(handle);

            let before = thread_cpu_ticks()?;
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let spent = thread_cpu_ticks()?.saturating_sub(before);

            let (_st, _headers, trailers, _body) = send_h2_grpc(
                addr,
                GRPC_PATH_TRACES,
                &[(HEADER_ONEUPTIME_TOKEN, "srv-token")],
                encode_grpc_frame(&sample_traces_pb(), false),
            )
            .await?;
            assert_eq!(
                trailers.get("grpc-status").and_then(|v| v.to_str().ok()),
                Some("0")
            );
            Ok(spent)
        })
        .map_err(|e: Box<dyn std::error::Error>| e.to_string())
    });
    let spent = worker.join().map_err(|_| "server thread panicked")??;
    // Half a second of an accept loop spinning on its closed shutdown
    // channel is ~50 ticks; a waiting one spends none.
    assert!(spent < 10, "idle server spent {spent} CPU ticks");
    Ok(())
}

#[tokio::test]
async fn otlp_http_persists_durably_before_200_and_rejects_multi_table_overflow_atomically(
) -> TestResult {
    // Regression test for #14434 Findings 4 & 5:
    // 1. Default WalBatcherConfig persists (and fsyncs) OTLP HTTP batches directly to
    //    LocalDiskWal BEFORE answering 200 OK even when max_batch_rows = 100_000.
    // 2. When a multi-table request (LogItemV3 + ExceptionItemV3) exceeds WAL capacity
    //    even though LogItemV3 alone would fit, the refusal is 100% all-or-nothing:
    //    503 + Retry-After: 5 and ZERO rows persisted to disk or memory.
    let h = TestHarness::new()?;
    let durable_dir = tempfile::tempdir()?;
    let wal_path = durable_dir.path().join("wal-durable");
    let default_cfg = WalBatcherConfig::new(WalConfig::new(&wal_path));
    assert_eq!(default_cfg.max_batch_rows, 100_000);
    assert!(default_cfg.durable_commit_on_accept);

    let durable_wal = Arc::new(WalBatchWriter::open(default_cfg)?);
    let durable_svc = Arc::new(OtlpIngestService {
        switch: Arc::clone(&h.switch),
        key_lookup: Arc::clone(&h._keys) as _,
        rpm_limiter: Arc::clone(&h._rpm) as _,
        shedder: Arc::clone(&h.shedder) as _,
        budget_gate: Arc::clone(&h.budget) as _,
        scrub_store: Arc::clone(&h.scrub_store) as _,
        pipeline_config: Arc::clone(&h.pipeline_cfg) as _,
        wal_writer: Arc::clone(&durable_wal),
        encryption_secret: "test-secret".into(),
        max_wire_bytes: 1024 * 1024,
        max_decompressed_bytes: 2 * 1024 * 1024,
        service_resolver: service_resolver(),
    });
    let durable_app = build_otlp_http_router(durable_svc);

    let resp = durable_app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("content-type", "application/x-protobuf")
                .body(Body::from(sample_logs_pb()))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(durable_wal.stats().in_memory_rows, 0);

    // Simulate instant crash right after 200 OK (no flush_all_to_wal call!):
    // reopen fresh LocalDiskWal and verify both LogItemV3 and ExceptionItemV3 are on disk.
    drop(durable_wal);
    let recovered = LocalDiskWal::open(WalConfig::new(&wal_path))?;
    let recovered_records = recovered.read_pending().await?;
    assert!(recovered_records.iter().any(|r| r.table == "LogItemV3"));
    assert!(recovered_records
        .iter()
        .any(|r| r.table == "ExceptionItemV3"));

    let log_record = recovered_records
        .iter()
        .find(|r| r.table == "LogItemV3")
        .ok_or("missing LogItemV3 record")?;
    let log_only = LocalDiskWal::open(WalConfig::new(durable_dir.path().join("wal-log-only")))?;
    log_only.append_sync(log_record)?;
    let log_only_framed = log_only.total_bytes();
    let total_framed = recovered.total_bytes();
    assert!(total_framed > log_only_framed);

    // 2. Atomic multi-table backpressure: WAL cap fits LogItemV3 alone, NOT Log + Exception.
    let tight_dir = tempfile::tempdir()?;
    let mut tight_wal_cfg = WalConfig::new(tight_dir.path().join("wal-tight"));
    tight_wal_cfg.max_total_bytes = log_only_framed + 16;
    assert!(tight_wal_cfg.max_total_bytes < total_framed);
    let tight_wal = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(tight_wal_cfg))?);
    let tight_svc = Arc::new(OtlpIngestService {
        switch: Arc::clone(&h.switch),
        key_lookup: Arc::clone(&h._keys) as _,
        rpm_limiter: Arc::clone(&h._rpm) as _,
        shedder: Arc::clone(&h.shedder) as _,
        budget_gate: Arc::clone(&h.budget) as _,
        scrub_store: Arc::clone(&h.scrub_store) as _,
        pipeline_config: Arc::clone(&h.pipeline_cfg) as _,
        wal_writer: Arc::clone(&tight_wal),
        encryption_secret: "test-secret".into(),
        max_wire_bytes: 1024 * 1024,
        max_decompressed_bytes: 2 * 1024 * 1024,
        service_resolver: service_resolver(),
    });
    let tight_app = build_otlp_http_router(tight_svc);

    let resp = tight_app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("content-type", "application/x-protobuf")
                .body(Body::from(sample_logs_pb()))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        resp.headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()),
        Some("5")
    );
    assert_eq!(tight_wal.stats().wal_disk_bytes, 0);
    assert_eq!(tight_wal.stats().in_memory_rows, 0);
    assert!(tight_wal.wal().read_pending().await?.is_empty());

    Ok(())
}

/// Captures `index_metrics` invocations during OTLP metrics ingestion.
struct RecordingMetricCatalogStore {
    indexed: Mutex<Vec<(String, Vec<MetricTypeEntry>)>>,
}

impl RecordingMetricCatalogStore {
    fn new() -> Self {
        Self {
            indexed: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait::async_trait]
impl TelemetryServiceStore for RecordingMetricCatalogStore {
    async fn find_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        Ok(Some(ServiceResolution {
            service_id: format!("service-{service_name}"),
            retain_telemetry_data_for_days: None,
            telemetry_retention_config: None,
        }))
    }

    async fn create_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        Err(ServiceResolutionError::NotFound(service_name.to_string()))
    }

    async fn index_metrics(&self, project_id: &str, metrics: &[MetricTypeEntry]) {
        self.indexed
            .lock()
            .push((project_id.to_string(), metrics.to_vec()));
    }
}

#[tokio::test]
async fn otlp_metrics_ingestion_indexes_metric_type_catalog_and_only_links_otel_services(
) -> TestResult {
    keep_fixed_times();
    let h = TestHarness::new()?;
    let catalog_store = Arc::new(RecordingMetricCatalogStore::new());
    let resolver = Arc::new(TelemetryServiceResolver::new(
        Arc::clone(&catalog_store) as _,
        Arc::new(LocalCacheBackend::new(1_000)),
    ));
    let svc = Arc::new(OtlpIngestService {
        switch: Arc::clone(&h.switch),
        key_lookup: Arc::clone(&h._keys) as _,
        rpm_limiter: Arc::clone(&h._rpm) as _,
        shedder: Arc::clone(&h.shedder) as _,
        budget_gate: Arc::clone(&h.budget) as _,
        scrub_store: Arc::clone(&h.scrub_store) as _,
        pipeline_config: Arc::clone(&h.pipeline_cfg) as _,
        wal_writer: Arc::clone(&h.wal),
        encryption_secret: "test-secret".into(),
        max_wire_bytes: 1024 * 1024,
        max_decompressed_bytes: 2 * 1024 * 1024,
        service_resolver: resolver,
    });
    let app = build_otlp_http_router(svc);

    // Send both a regular OTel service counter and a Ceph infrastructure gauge
    // (mirroring E2E `InfraResources.spec.ts:150`).
    let pb = encode_metrics_protobuf(&OtlpMetricsRequest {
        resource_metrics: vec![
            ResourceMetrics {
                resource: Some(OtlpResource {
                    attributes: vec![KeyValue {
                        key: "service.name".into(),
                        value: AnyValue::String("checkout".into()),
                    }],
                    dropped_attributes_count: 0,
                }),
                scope_metrics: vec![ScopeMetrics {
                    scope: None,
                    metrics: vec![OtlpMetric {
                        name: "http.server.request.count".into(),
                        description: "Total HTTP requests".into(),
                        unit: "{request}".into(),
                        data: OtlpMetricData::Sum {
                            data_points: vec![NumberDataPoint {
                                attributes: vec![],
                                start_time_unix_nano: 1_700_000_000_000_000_000,
                                time_unix_nano: 1_700_000_060_000_000_000,
                                value: Some(NumberValue::Double(42.0)),
                                exemplars: vec![],
                                flags: 0,
                            }],
                            aggregation_temporality: 2,
                            is_monotonic: true,
                        },
                    }],
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            },
            ResourceMetrics {
                resource: Some(OtlpResource {
                    attributes: vec![KeyValue {
                        key: "ceph.cluster.name".into(),
                        value: AnyValue::String("e2e-ceph-cluster".into()),
                    }],
                    dropped_attributes_count: 0,
                }),
                scope_metrics: vec![ScopeMetrics {
                    scope: None,
                    metrics: vec![OtlpMetric {
                        name: "e2e_ceph_metric_latency".into(),
                        description: "Ceph OSD latency".into(),
                        unit: "ms".into(),
                        data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                            attributes: vec![],
                            start_time_unix_nano: 0,
                            time_unix_nano: 1_700_000_060_000_000_000,
                            value: Some(NumberValue::Double(3.5)),
                            exemplars: vec![],
                            flags: 0,
                        }]),
                    }],
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            },
        ],
    });

    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/metrics")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("content-type", "application/x-protobuf")
                .body(Body::from(pb))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // 1. Verify Postgres MetricType catalog indexing received both metrics,
    //    and linked `service_ids` ONLY for the OpenTelemetry service metric!
    let indexed = catalog_store.indexed.lock().clone();
    assert_eq!(indexed.len(), 1);
    assert_eq!(indexed[0].0, "proj-1");
    let entries = &indexed[0].1;
    let svc_entry = entries
        .iter()
        .find(|e| e.name == "http.server.request.count")
        .ok_or("missing service metric entry")?;
    assert_eq!(
        svc_entry.description.as_deref(),
        Some("Total HTTP requests")
    );
    assert_eq!(svc_entry.unit.as_deref(), Some("{request}"));
    assert_eq!(svc_entry.is_monotonic, Some(true));
    assert_eq!(
        svc_entry.aggregation_temporality.as_deref(),
        Some("Cumulative")
    );
    assert_eq!(svc_entry.service_ids, vec!["service-checkout".to_string()]);

    let ceph_entry = entries
        .iter()
        .find(|e| e.name == "e2e_ceph_metric_latency")
        .ok_or("missing ceph metric entry")?;
    assert_eq!(ceph_entry.description.as_deref(), Some("Ceph OSD latency"));
    assert_eq!(ceph_entry.unit.as_deref(), Some("ms"));
    assert!(
        ceph_entry.service_ids.is_empty(),
        "Ceph infra metric must not link non-Service entity into MetricTypeService"
    );

    // 2. Verify ClickHouse WAL row for Ceph metric carries CephCluster entityKey!
    let pending = h.wal.wal().read_pending().await?;
    let expected_ceph_key = entity_key(
        "proj-1",
        EntityType::CephCluster,
        &BTreeMap::from([(
            "ceph.cluster.name".to_string(),
            "e2e-ceph-cluster".to_string(),
        )]),
    );
    let mut found_ceph_row = false;
    for rec in pending {
        if rec.table != "MetricItemV3" {
            continue;
        }
        for line in String::from_utf8_lossy(&rec.payload).lines() {
            if line.trim().is_empty() {
                continue;
            }
            let row: serde_json::Value = serde_json::from_str(line)?;
            if row["name"] == "e2e_ceph_metric_latency" {
                let keys = row["entityKeys"].as_array().ok_or("entityKeys array")?;
                assert!(keys.iter().any(|k| k.as_str() == Some(&expected_ceph_key)));
                found_ceph_row = true;
            }
        }
    }
    assert!(found_ceph_row, "Ceph metric row not found in WAL");

    Ok(())
}

/// A metric is in the catalog under the name that its points have, also when that is a part of a
/// very long one: people choose it there, and its points are read by it.
#[tokio::test]
async fn a_long_metric_name_is_the_same_in_the_catalog_as_in_its_points() -> TestResult {
    let catalog_store = Arc::new(RecordingMetricCatalogStore::new());
    let h = TestHarness::with_store(Arc::clone(&catalog_store) as _)?;
    let metric = OtlpMetric {
        // In lower case each of these letters is two characters.
        name: "İ".repeat(512),
        data: OtlpMetricData::Gauge(vec![NumberDataPoint {
            value: Some(NumberValue::Double(1.0)),
            ..NumberDataPoint::default()
        }]),
        ..OtlpMetric::default()
    };
    let body = encode_metrics_protobuf(&OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            scope_metrics: vec![ScopeMetrics {
                metrics: vec![metric],
                ..ScopeMetrics::default()
            }],
            ..ResourceMetrics::default()
        }],
    });
    let request = Request::builder()
        .method(Method::POST)
        .uri("/otlp/v1/metrics")
        .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
        .header("content-type", "application/x-protobuf")
        .body(Body::from(body))?;
    let response = build_otlp_http_router(Arc::clone(&h.service))
        .oneshot(request)
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    let stored = "i\u{307}".repeat(256);
    let indexed = catalog_store.indexed.lock().clone();
    let in_catalog: Vec<String> = indexed
        .into_iter()
        .flat_map(|(_, metrics)| metrics)
        .map(|metric| metric.name)
        .collect();
    assert_eq!(in_catalog, [stored.as_str()]);
    let mut of_points = Vec::new();
    for record in h.wal.wal().read_pending().await? {
        if record.table == "MetricItemV3" {
            let row: serde_json::Value = serde_json::from_slice(&record.payload)?;
            of_points.extend(row["name"].as_str().map(str::to_string));
        }
    }
    assert_eq!(of_points, [stored]);
    Ok(())
}

/// A Hash rule leaves its token in the record and keeps nothing of what it hid: no address and
/// no user is written beside the token (Security Events' vaults, which nothing here reads), and
/// the clear values reach no table at all.
#[tokio::test]
async fn a_hash_rule_keeps_nothing_of_what_it_hid() -> TestResult {
    let h = TestHarness::new()?;
    let hash_rule = |id: &str, pattern_type: ScrubPatternType, keys: Vec<String>| ScrubRule {
        id: id.into(),
        name: id.into(),
        pattern_type,
        custom_regex: None,
        scrub_action: ScrubActionType::Hash,
        fields_to_scrub: ScrubFieldsTarget::Both,
        service_id: None,
        service_name: None,
        attribute_keys: keys,
        sort_order: 1,
    };
    h.scrub_store.set_log_rules(
        "proj-1",
        vec![
            hash_rule("ip", ScrubPatternType::IpAddress, vec![]),
            hash_rule("user", ScrubPatternType::NamedKeys, vec!["user.id".into()]),
        ],
    );
    h.pipeline_cfg
        .set_config("proj-1", ProjectPipelineConfig::default());
    let body = encode_logs_protobuf(&OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(OtlpResource {
                attributes: vec![KeyValue {
                    key: "service.name".into(),
                    value: AnyValue::String("api".into()),
                }],
                dropped_attributes_count: 0,
            }),
            scope_logs: vec![ScopeLogs {
                scope: None,
                log_records: vec![OtlpLogRecord {
                    time_unix_nano: 1_700_000_000_000_000_000,
                    observed_time_unix_nano: 0,
                    severity_number: 9,
                    severity_text: "INFO".into(),
                    body: Some(AnyValue::String("sign-in from 203.0.113.7".into())),
                    attributes: vec![KeyValue {
                        key: "user.id".into(),
                        value: AnyValue::String("ada.lovelace".into()),
                    }],
                    dropped_attributes_count: 0,
                    flags: 0,
                    trace_id: String::new(),
                    span_id: String::new(),
                    event_name: String::new(),
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    });
    let resp = build_otlp_http_router(Arc::clone(&h.service))
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("content-type", "application/x-protobuf")
                .body(Body::from(body))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    h.wal.flush_all_to_wal().await?;

    let pending = h.wal.wal().read_pending().await?;
    let log = pending
        .iter()
        .find(|r| r.table == "LogItemV3")
        .map(|r| String::from_utf8_lossy(&r.payload).to_string())
        .ok_or("no log row")?;
    assert!(log.contains("sign-in from [HASHED:"), "{log}");
    assert!(pending.iter().any(|r| r.table == "ScrubRuleValueCountV1"));
    for record in &pending {
        assert!(
            !record.table.starts_with("Security"),
            "{} written",
            record.table
        );
        let payload = String::from_utf8_lossy(&record.payload);
        assert!(
            !payload.contains("203.0.113.7"),
            "{}: {payload}",
            record.table
        );
        assert!(
            !payload.contains("ada.lovelace"),
            "{}: {payload}",
            record.table
        );
    }
    Ok(())
}

/// Each OTLP request is counted in the telemetry ingestion metrics under its signal and its own
/// surface, as Node counted it: over HTTP under the route's surface (`otel-logs`), over gRPC under
/// `grpc`, with the size of the payload as it came. One refused for its key is rejected; over
/// HTTP, one answered while ingestion is switched off is not counted, and over gRPC it is
/// accepted, as Node answered both. The counters are this process's, and nextest runs each test
/// in a process of its own.
#[tokio::test]
async fn each_otlp_request_is_counted_under_its_signal_and_surface() -> TestResult {
    use ou_runtime::app_metrics::telemetry_ingest::{BYTES, REQUEST_COUNT};
    let counted = |signal: &str, surface: &str, outcome: &str| {
        REQUEST_COUNT.sum_of(&[
            ("telemetry.signal", signal),
            ("telemetry.surface", surface),
            ("outcome", outcome),
        ])
    };
    let h = TestHarness::new()?;
    let app = build_otlp_http_router(Arc::clone(&h.service));
    let logs = sample_logs_pb();
    let send_logs = |token: Option<&'static str>, body: Vec<u8>| {
        let app = app.clone();
        async move {
            let mut request = Request::builder()
                .method(Method::POST)
                .uri("/telemetry/otlp/v1/logs")
                .header("content-type", "application/x-protobuf");
            if let Some(token) = token {
                request = request.header(HEADER_ONEUPTIME_TOKEN, token);
            }
            let response = app.oneshot(request.body(Body::from(body))?).await?;
            Ok::<StatusCode, Box<dyn std::error::Error>>(response.status())
        }
    };

    assert_eq!(
        send_logs(Some("srv-token"), logs.clone()).await?,
        StatusCode::OK
    );
    assert_eq!(counted("logs", "otel-logs", "accepted"), 1.0);
    assert_eq!(
        BYTES.sum_of(&[
            ("telemetry.signal", "logs"),
            ("telemetry.surface", "otel-logs")
        ]),
        logs.len() as f64
    );
    // No key: refused before the body is read.
    assert_eq!(
        send_logs(None, logs.clone()).await?,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(counted("logs", "otel-logs", "rejected"), 1.0);
    // The key check of `/otlp/v1/validate` takes nothing in.
    let validate = Request::builder()
        .method(Method::GET)
        .uri("/otlp/v1/validate")
        .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
        .body(Body::empty())?;
    app.clone().oneshot(validate).await?;
    // Switched off: answered, and not counted.
    h.switch.set_disabled(true);
    assert_eq!(
        send_logs(Some("srv-token"), logs.clone()).await?,
        StatusCode::OK
    );
    assert_eq!(counted("logs", "otel-logs", "accepted"), 1.0);
    assert_eq!(counted("logs", "otel-logs", "rejected"), 1.0);

    // Over gRPC, switched off: accepted, as Node answered it.
    let handle = spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&h.service)).await?;
    let addr = handle.local_addr;
    let traces = sample_traces_pb();
    let frame = encode_grpc_frame(&traces, false);
    send_h2_grpc(
        addr,
        GRPC_PATH_TRACES,
        &[(HEADER_ONEUPTIME_TOKEN, "srv-token")],
        frame.clone(),
    )
    .await?;
    assert_eq!(counted("traces", "grpc", "accepted"), 1.0);
    h.switch.set_disabled(false);
    // Taken, with its message's size.
    let (_, _, trailers, _) = send_h2_grpc(
        addr,
        GRPC_PATH_TRACES,
        &[(HEADER_ONEUPTIME_TOKEN, "srv-token")],
        frame.clone(),
    )
    .await?;
    assert_eq!(
        trailers.get("grpc-status").and_then(|v| v.to_str().ok()),
        Some("0")
    );
    assert_eq!(counted("traces", "grpc", "accepted"), 2.0);
    assert_eq!(
        BYTES.sum_of(&[
            ("telemetry.signal", "traces"),
            ("telemetry.surface", "grpc")
        ]),
        traces.len() as f64
    );
    // No key: rejected.
    send_h2_grpc(addr, GRPC_PATH_TRACES, &[], frame).await?;
    assert_eq!(counted("traces", "grpc", "rejected"), 1.0);
    handle.shutdown().await;
    Ok(())
}

/// What becomes of an OTLP batch is counted as Node's workers counted it: its size once decoded,
/// by signal; the records kept (`telemetry.ingest.records`); and each record a project's drop
/// filter discarded, by the project, the filter and its action. The counters are this process's,
/// and nextest runs each test in a process of its own.
#[tokio::test]
async fn an_otlp_batch_is_counted_decoded_kept_and_dropped_by_its_filter() -> TestResult {
    use ou_runtime::app_metrics::telemetry_ingest::{
        DECODED_BYTES, DECODED_SIZE, DROPPED_COUNT, RECORDS,
    };
    let h = TestHarness::new()?;
    let app = build_otlp_http_router(Arc::clone(&h.service));
    let logs = sample_logs_pb();
    let send = || {
        let app = app.clone();
        let logs = logs.clone();
        async move {
            let request = Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("content-type", "application/x-protobuf")
                .body(Body::from(logs))?;
            Ok::<StatusCode, Box<dyn std::error::Error>>(app.oneshot(request).await?.status())
        }
    };
    // A filter that drops the batch's one log line.
    h.pipeline_cfg.set_config(
        "proj-1",
        ProjectPipelineConfig {
            log_drop_filters: vec![ou_telemetry::pipelines::DropFilterRule {
                id: "drop-errors".into(),
                name: "drop errors".into(),
                filter_query: "severityText = 'Error'".into(),
                action: ou_telemetry::pipelines::DropFilterAction::Drop,
                sample_percentage: None,
                sort_order: 1,
            }],
            ..ProjectPipelineConfig::default()
        },
    );
    assert_eq!(send().await?, StatusCode::OK);
    assert_eq!(
        DROPPED_COUNT.sum_of(&[
            ("telemetry.signal", "logs"),
            ("oneuptime.drop_filter.action", "drop"),
            ("oneuptime.project.id", "proj-1"),
            ("oneuptime.drop_filter.id", "drop-errors"),
        ]),
        1.0
    );
    assert_eq!(RECORDS.sum_of(&[("telemetry.signal", "logs")]), 0.0);
    // Without it, the line is kept.
    h.pipeline_cfg
        .set_config("proj-1", ProjectPipelineConfig::default());
    assert_eq!(send().await?, StatusCode::OK);
    assert_eq!(RECORDS.sum_of(&[("telemetry.signal", "logs")]), 1.0);
    // Both were decoded.
    let decoded = [("telemetry.signal", "logs")];
    assert_eq!(DECODED_BYTES.sum_of(&decoded), 2.0 * logs.len() as f64);
    assert_eq!(DECODED_SIZE.count_of(&decoded), 2);
    Ok(())
}

/// Each record a project's drop filter discards is also added to the filter's own row, for the
/// Drop Filters pages (`DropFilterDropRecorder`, #15346), logs and traces alike, and nothing is
/// written while the records are taken in. The recorder is this process's, and nextest runs each
/// test in a process of its own.
#[tokio::test]
async fn each_record_a_drop_filter_discards_is_added_to_the_filters_row() -> TestResult {
    use ou_telemetry::drop_filter_drops::{
        self, DropCountWriter, DropFilterDropRecorder, DropFilterSignal, PendingDrops,
    };
    use ou_telemetry::pipelines::{DropFilterAction, DropFilterRule};

    #[derive(Default)]
    struct Written(Mutex<Vec<PendingDrops>>);

    #[async_trait::async_trait]
    impl DropCountWriter for Written {
        async fn add_dropped(&self, drops: &PendingDrops) -> Result<(), String> {
            self.0.lock().push(drops.clone());
            Ok(())
        }
    }

    let h = TestHarness::new()?;
    let app = build_otlp_http_router(Arc::clone(&h.service));
    let written = Arc::new(Written::default());
    let recorder = DropFilterDropRecorder::with_flush_interval(
        written.clone(),
        std::time::Duration::from_secs(3600),
    );
    drop_filter_drops::install(Some(Arc::clone(&recorder)));
    let log_filter = uuid::Uuid::new_v4();
    let trace_filter = uuid::Uuid::new_v4();
    let rule = |id: uuid::Uuid, filter_query: &str| DropFilterRule {
        id: id.to_string(),
        name: "drop".into(),
        filter_query: filter_query.into(),
        action: DropFilterAction::Drop,
        sample_percentage: None,
        sort_order: 1,
    };
    h.pipeline_cfg.set_config(
        "proj-1",
        ProjectPipelineConfig {
            log_drop_filters: vec![rule(log_filter, "severityText = 'Error'")],
            trace_drop_filters: vec![rule(trace_filter, "name = 'POST /pay'")],
            ..ProjectPipelineConfig::default()
        },
    );
    for (path, body) in [
        ("/otlp/v1/logs", sample_logs_pb()),
        ("/otlp/v1/logs", sample_logs_pb()),
        ("/otlp/v1/traces", sample_traces_pb()),
    ] {
        let request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
            .header("content-type", "application/x-protobuf")
            .body(Body::from(body))?;
        assert_eq!(app.clone().oneshot(request).await?.status(), StatusCode::OK);
    }

    let mut pending = recorder.pending();
    pending.sort_by_key(|drops| drops.count);
    assert_eq!(
        pending
            .iter()
            .map(|drops| (drops.signal, drops.filter_id, drops.count))
            .collect::<Vec<_>>(),
        vec![
            (DropFilterSignal::Traces, trace_filter, 1),
            (DropFilterSignal::Logs, log_filter, 2),
        ]
    );
    assert!(written.0.lock().is_empty());
    // Each filter's drops are written together.
    assert_eq!(recorder.flush_all().await, 2);
    assert_eq!(written.0.lock().len(), 2);
    drop_filter_drops::install(None);
    Ok(())
}

/// Each OTLP request refused is counted in `telemetry.ingest.rejected.count` as Node counted
/// it: over HTTP, its key's refusal under every signal, a body over OTLP's size under its own,
/// and a request answered while ingestion is switched off; over gRPC, also under the export's
/// signal, in the gRPC server's own words. The counters are this process's, and nextest runs
/// each test in a process of its own.
#[tokio::test]
async fn each_refused_otlp_request_is_counted_by_its_reason() -> TestResult {
    let rejected = |signal: &str, surface: &str, reason: &str| {
        REJECTED_COUNT.sum_of(&[
            ("telemetry.signal", signal),
            ("telemetry.surface", surface),
            ("reason", reason),
        ])
    };
    let h = TestHarness::new()?;
    let app = build_otlp_http_router(Arc::clone(&h.service));
    let send_logs = |token: Option<&'static str>, length: Option<&'static str>| {
        let app = app.clone();
        async move {
            let mut request = Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header("content-type", "application/x-protobuf");
            if let Some(token) = token {
                request = request.header(HEADER_ONEUPTIME_TOKEN, token);
            }
            if let Some(length) = length {
                request = request.header("content-length", length);
            }
            let response = app
                .oneshot(request.body(Body::from(sample_logs_pb()))?)
                .await?;
            Ok::<StatusCode, Box<dyn std::error::Error>>(response.status())
        }
    };

    assert_eq!(send_logs(None, None).await?, StatusCode::UNAUTHORIZED);
    assert_eq!(rejected("all", "otel-logs", "missing"), 1.0);
    assert_eq!(
        send_logs(Some("srv-token"), Some("999999999999")).await?,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(rejected("logs", "otlp", "payload_too_large"), 1.0);
    assert_eq!(send_logs(Some("srv-token"), None).await?, StatusCode::OK);
    h.switch.set_disabled(true);
    assert_eq!(send_logs(Some("srv-token"), None).await?, StatusCode::OK);
    assert_eq!(rejected("all", "http", "disabled"), 1.0);

    let handle = spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&h.service)).await?;
    let addr = handle.local_addr;
    let frame = encode_grpc_frame(&sample_traces_pb(), false);
    send_h2_grpc(
        addr,
        GRPC_PATH_TRACES,
        &[(HEADER_ONEUPTIME_TOKEN, "srv-token")],
        frame.clone(),
    )
    .await?;
    assert_eq!(rejected("traces", "grpc", "disabled"), 1.0);
    h.switch.set_disabled(false);
    send_h2_grpc(addr, GRPC_PATH_TRACES, &[], frame.clone()).await?;
    assert_eq!(rejected("traces", "grpc", "invalid_key"), 1.0);
    assert_eq!(rejected("all", "grpc", "missing"), 1.0);
    // A project's traces shed: refused, and counted under the traces' own surface.
    h.shedder.shed_project("proj-1", BudgetSignal::Traces, 5);
    send_h2_grpc(
        addr,
        GRPC_PATH_TRACES,
        &[(HEADER_ONEUPTIME_TOKEN, "srv-token")],
        frame,
    )
    .await?;
    assert_eq!(rejected("traces", "grpc", "queue_shed"), 1.0);
    assert_eq!(rejected("all", "otel-traces", "queue-backlogged"), 1.0);
    handle.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a4_t4_03_llm_enrichment_runs_before_trace_drop_filters_and_recomputes_post_scrub_and_pipeline(
) -> TestResult {
    let h = TestHarness::new()?;
    let drop_openai = DropFilterRule {
        id: "df-drop-openai".into(),
        name: "drop openai llm spans".into(),
        filter_query: "isLlmSpan = 'true' AND llmSystem = 'openai'".into(),
        action: DropFilterAction::Drop,
        sample_percentage: None,
        sort_order: 1,
    };
    let status_remap_pipeline = TracePipeline {
        id: "tp-remap-anthropic".into(),
        name: "mark anthropic ok".into(),
        filter_query: "isLlmSpan = 'true' AND llmSystem = 'anthropic'".into(),
        sort_order: 1,
        processors: vec![TracePipelineProcessor::StatusRemapper {
            source_key: "http.response.status_code".into(),
            mappings: vec![SpanStatusMapping {
                match_value: "200".into(),
                status_code: 1,
                status_message: Some("recovered".into()),
            }],
        }],
    };
    h.pipeline_cfg.set_config(
        "proj-1",
        ProjectPipelineConfig {
            trace_drop_filters: vec![drop_openai],
            trace_pipelines: vec![status_remap_pipeline],
            ..ProjectPipelineConfig::default()
        },
    );
    h.scrub_store.set_trace_rules(
        "proj-1",
        vec![ScrubRule {
            id: "sr-email".into(),
            name: "redact emails".into(),
            pattern_type: ScrubPatternType::Email,
            custom_regex: None,
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::All,
            sort_order: 1,
            service_id: None,
            service_name: None,
            attribute_keys: Vec::new(),
        }],
    );

    let req = OtlpTracesRequest {
        resource_spans: vec![ResourceSpans {
            resource: Some(OtlpResource {
                attributes: vec![KeyValue {
                    key: "service.name".into(),
                    value: AnyValue::String("ai-svc".into()),
                }],
                dropped_attributes_count: 0,
            }),
            schema_url: String::new(),
            scope_spans: vec![ScopeSpans {
                scope: None,
                schema_url: String::new(),
                spans: vec![
                    // Dropped by `isLlmSpan = 'true' AND llmSystem = 'openai'`
                    OtlpSpan {
                        trace_id: "11111111111111111111111111111111".into(),
                        span_id: "1111111111111111".into(),
                        name: "openai-chat".into(),
                        kind: 3,
                        start_time_unix_nano: 1_700_000_000_000_000_000,
                        end_time_unix_nano: 1_700_000_000_100_000_000,
                        attributes: vec![
                            KeyValue {
                                key: "gen_ai.system".into(),
                                value: AnyValue::String("openai".into()),
                            },
                            KeyValue {
                                key: "gen_ai.request.model".into(),
                                value: AnyValue::String("gpt-4o".into()),
                            },
                        ],
                        ..Default::default()
                    },
                    // Kept; prompt email is scrubbed AND status 2 -> 1 clears "failed" llmIssues
                    OtlpSpan {
                        trace_id: "22222222222222222222222222222222".into(),
                        span_id: "2222222222222222".into(),
                        name: "anthropic-chat".into(),
                        kind: 3,
                        status_code: 2,
                        start_time_unix_nano: 1_700_000_000_000_000_000,
                        end_time_unix_nano: 1_700_000_000_100_000_000,
                        attributes: vec![
                            KeyValue {
                                key: "gen_ai.system".into(),
                                value: AnyValue::String("anthropic".into()),
                            },
                            KeyValue {
                                key: "gen_ai.request.model".into(),
                                value: AnyValue::String("claude-sonnet-4".into()),
                            },
                            KeyValue {
                                key: "gen_ai.prompt.0.role".into(),
                                value: AnyValue::String("user".into()),
                            },
                            KeyValue {
                                key: "gen_ai.prompt.0.content".into(),
                                value: AnyValue::String("Email alice@example.com please".into()),
                            },
                            KeyValue {
                                key: "http.response.status_code".into(),
                                value: AnyValue::String("200".into()),
                            },
                        ],
                        ..Default::default()
                    },
                ],
            }],
        }],
    };

    let app = build_otlp_http_router(Arc::clone(&h.service));
    let response = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/traces")
                .header("content-type", "application/x-protobuf")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .body(Body::from(encode_traces_protobuf(&req)))?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);

    // Flush WAL and verify only the Anthropic span survived, with scrubbed preview and remapped issues
    h.wal.flush_all_to_wal().await?;
    let wal = LocalDiskWal::open(WalConfig::new(h.dir.path().join("wal")))?;
    let mut stored_spans = Vec::new();
    for rec in wal.read_pending().await? {
        if rec.table == "SpanItemV3" {
            for line in std::str::from_utf8(&rec.payload)?.lines() {
                if !line.trim().is_empty() {
                    stored_spans.push(serde_json::from_str::<serde_json::Value>(line)?);
                }
            }
        }
    }
    assert_eq!(stored_spans.len(), 1, "openai span must have been dropped");
    let kept = &stored_spans[0];
    assert_eq!(kept["llmSystem"], "anthropic");
    assert_eq!(kept["statusCode"], 1);
    assert_eq!(kept["llmIssues"], serde_json::json!([]));
    let preview = kept["llmUserMessagePreview"].as_str().unwrap_or("");
    assert!(
        !preview.contains("alice@example.com"),
        "preview must reflect post-scrub prompt: {preview}"
    );
    assert!(preview.contains("[REDACTED]"), "{preview}");
    Ok(())
}

/// `#21756`: a service named only by `x-oneuptime-service-name` or by its Docker container name
/// gets its `serviceEntityKey` and `entityKeys` entry on logs, traces, and metrics (not for a
/// host-only resource).
#[tokio::test]
async fn header_and_container_named_services_receive_service_entity_keys() -> TestResult {
    keep_fixed_times();
    let h = TestHarness::new()?;
    let app = build_otlp_http_router(Arc::clone(&h.service));

    // 1. Logs named only via `x-oneuptime-service-name` header (plus host.name).
    let header_log_req = OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(OtlpResource {
                attributes: vec![KeyValue {
                    key: "host.name".into(),
                    value: AnyValue::String("node-1".into()),
                }],
                dropped_attributes_count: 0,
            }),
            scope_logs: vec![ScopeLogs {
                scope: None,
                log_records: vec![OtlpLogRecord {
                    body: Some(AnyValue::String("from header svc".into())),
                    severity_text: "INFO".into(),
                    severity_number: 9,
                    ..Default::default()
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header("content-type", "application/x-protobuf")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .header("x-oneuptime-service-name", "header-svc")
                .body(Body::from(encode_logs_protobuf(&header_log_req)))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // 2. Metrics named only via Docker `container.name` (no service.name, no header).
    let container_metric_req = OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: Some(OtlpResource {
                attributes: vec![
                    KeyValue {
                        key: "container.runtime".into(),
                        value: AnyValue::String("docker".into()),
                    },
                    KeyValue {
                        key: "container.name".into(),
                        value: AnyValue::String("worker-container".into()),
                    },
                ],
                dropped_attributes_count: 0,
            }),
            scope_metrics: vec![ScopeMetrics {
                scope: None,
                metrics: vec![OtlpMetric {
                    name: "container.jobs".into(),
                    data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                        time_unix_nano: 1_798_452_000_000_000_000,
                        value: Some(NumberValue::Int(7)),
                        ..Default::default()
                    }]),
                    ..Default::default()
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/metrics")
                .header("content-type", "application/x-protobuf")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .body(Body::from(encode_metrics_protobuf(&container_metric_req)))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // 3. Host-only resource (no service.name, no header, no container.name) must NOT get a
    //    serviceEntityKey.
    let host_only_req = OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(OtlpResource {
                attributes: vec![KeyValue {
                    key: "host.name".into(),
                    value: AnyValue::String("host-only-box".into()),
                }],
                dropped_attributes_count: 0,
            }),
            scope_logs: vec![ScopeLogs {
                scope: None,
                log_records: vec![OtlpLogRecord {
                    body: Some(AnyValue::String("from host only".into())),
                    severity_text: "INFO".into(),
                    severity_number: 9,
                    ..Default::default()
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/logs")
                .header("content-type", "application/x-protobuf")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .body(Body::from(encode_logs_protobuf(&host_only_req)))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    h.wal.flush_all_to_wal().await?;
    let wal = LocalDiskWal::open(WalConfig::new(h.dir.path().join("wal")))?;
    let mut header_log: Option<serde_json::Value> = None;
    let mut host_log: Option<serde_json::Value> = None;
    let mut container_metric: Option<serde_json::Value> = None;
    for rec in wal.read_pending().await? {
        for line in std::str::from_utf8(&rec.payload)?.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let row: serde_json::Value = serde_json::from_str(line)?;
            if rec.table == "LogItemV3" && row["body"] == "from header svc" {
                header_log = Some(row);
            } else if rec.table == "LogItemV3" && row["body"] == "from host only" {
                host_log = Some(row);
            } else if rec.table == "MetricItemV3" && row["name"] == "container.jobs" {
                container_metric = Some(row);
            }
        }
    }

    let expected_header_key = ou_db_ch::key_for_service("proj-1", "header-svc", None);
    let header_log = header_log.ok_or("missing header_log")?;
    assert_eq!(header_log["serviceEntityKey"], expected_header_key);
    assert!(header_log["entityKeys"]
        .as_array()
        .is_some_and(|keys| keys.iter().any(|k| k == &expected_header_key)));

    let expected_container_key = ou_db_ch::key_for_service("proj-1", "worker-container", None);
    let container_metric = container_metric.ok_or("missing container_metric")?;
    assert_eq!(container_metric["serviceEntityKey"], expected_container_key);
    assert!(container_metric["entityKeys"]
        .as_array()
        .is_some_and(|keys| keys.iter().any(|k| k == &expected_container_key)));

    let host_log = host_log.ok_or("missing host_log")?;
    assert_eq!(host_log["serviceEntityKey"], "");
    Ok(())
}

/// `#21761`: OTLP profile samples carrying multiple event values (e.g. off-CPU waits)
/// store the sum of all non-negative values rather than `values[0]` alone, for both
/// JSON and protobuf payloads.
#[tokio::test]
async fn profile_sample_sums_multiple_values_for_json_and_protobuf() -> TestResult {
    let h = TestHarness::new()?;
    let app = build_otlp_http_router(Arc::clone(&h.service));

    let json_payload = serde_json::json!({
        "dictionary": {
            "stringTable": ["", "off_cpu", "nanoseconds", "main", "lock.Wait", "disk.Read"],
            "functionTable": [
                {},
                { "nameStrindex": 3 },
                { "nameStrindex": 4 },
                { "nameStrindex": 5 }
            ],
            "locationTable": [
                {},
                { "line": [{ "functionIndex": 1 }] },
                { "line": [{ "functionIndex": 2 }] },
                { "line": [{ "functionIndex": 3 }] }
            ],
            "stackTable": [
                {},
                { "locationIndices": [1, 2] },
                { "locationIndices": [1, 3] }
            ]
        },
        "resourceProfiles": [{
            "resource": {
                "attributes": [{ "key": "service.name", "value": { "stringValue": "prof-svc" } }]
            },
            "scopeProfiles": [{
                "profiles": [{
                    "profileId": "0102030405060708090a0b0c0d0e0f10",
                    "timeUnixNano": "1798452000000000000",
                    "durationNano": "5000000000",
                    "sampleType": { "typeStrindex": 1, "unitStrindex": 2 },
                    "samples": [
                        {
                            "stackIndex": 1,
                            "values": ["5000000", "100000000", "200000000"],
                            "timestampsUnixNano": ["1798452000000000000", "1798452001000000000", "1798452002000000000"]
                        },
                        {
                            "stackIndex": 2,
                            "values": ["50000000"],
                            "timestampsUnixNano": ["1798452003000000000"]
                        }
                    ]
                }]
            }]
        }]
    });

    // 1. JSON payload
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/profiles")
                .header("content-type", "application/json")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .body(Body::from(serde_json::to_vec(&json_payload)?))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // 2. Protobuf payload (decoded from the same JSON then re-encoded as protobuf)
    let mut decoded =
        ou_telemetry::otlp_codec::decode_profiles_json(&serde_json::to_vec(&json_payload)?)?;
    decoded.resource_profiles[0].scope_profiles[0].profiles[0].profile_id = "aa".repeat(16);
    let proto_bytes = ou_telemetry::otlp_codec::encode_profiles_protobuf(&decoded);
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/otlp/v1/profiles")
                .header("content-type", "application/x-protobuf")
                .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
                .body(Body::from(proto_bytes))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    h.wal.flush_all_to_wal().await?;
    let wal = LocalDiskWal::open(WalConfig::new(h.dir.path().join("wal")))?;
    let mut values_by_profile: std::collections::BTreeMap<String, Vec<u64>> =
        std::collections::BTreeMap::new();
    for rec in wal.read_pending().await? {
        if rec.table == "ProfileSampleItemV3" {
            for line in std::str::from_utf8(&rec.payload)?.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                let row: serde_json::Value = serde_json::from_str(line)?;
                let pid = row["profileId"].as_str().unwrap_or_default().to_string();
                let val = row["value"].as_u64().unwrap_or(0);
                values_by_profile.entry(pid).or_default().push(val);
            }
        }
    }
    assert_eq!(values_by_profile.len(), 2, "{values_by_profile:?}");
    for (pid, mut vals) in values_by_profile {
        vals.sort_unstable();
        assert_eq!(
            vals,
            vec![50_000_000, 305_000_000],
            "profile {pid} must sum multi-value samples"
        );
    }
    Ok(())
}
