//! A request of many small records. Each takes more in memory than it is long, so what they take
//! is counted before they are read, over HTTP and over gRPC. And however many they are, the server's
//! other work goes on between them.

use crate::otlp_http_grpc::{send_h2_grpc, NamedServices, TestHarness};
use async_trait::async_trait;
use axum::body::Body;
use flate2::write::GzEncoder;
use flate2::Compression;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_db_ch::IngestBuffer as _;
use ou_telemetry::auth::HEADER_ONEUPTIME_TOKEN;
use ou_telemetry::otlp_codec::ProtoWriter;
use ou_telemetry::otlp_grpc::{
    encode_grpc_frame, spawn_otlp_grpc_server, GRPC_PATH_LOGS, GRPC_PATH_METRICS,
    GRPC_PATH_PROFILES, GRPC_PATH_TRACES, GRPC_STATUS_INVALID_ARGUMENT, GRPC_STATUS_OK,
};
use ou_telemetry::otlp_http::build_otlp_http_router;
use ou_telemetry::service_resolution::{
    ServiceResolution, ServiceResolutionError, TelemetryServiceStore,
};
use parking_lot::Mutex;
use std::io::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TOKEN: (&str, &str) = (HEADER_ONEUPTIME_TOKEN, "srv-token");

/// A field of a message, whose value is `body`.
fn message(number: u32, body: &[u8]) -> Vec<u8> {
    let mut writer = ProtoWriter::new();
    writer.write_bytes(number, body);
    writer.into_bytes()
}

/// Requests of `records` empty records in one list: what is sent, the path for it over gRPC, as
/// protobuf, and as JSON, of which a quarter of the records takes as much.
fn requests(records: usize) -> [(&'static str, &'static str, Vec<u8>, String); 4] {
    // Each is field 2 of its scope, and of no length.
    let protobuf = message(1, &message(2, &[0x12, 0].repeat(records)));
    let list = format!("[{{}}{}]", ",{}".repeat(records / 4));
    let json = |resource: &str, scope: &str, records: &str| {
        format!(r#"{{"{resource}":[{{"{scope}":[{{"{records}":{list}}}]}}]}}"#)
    };
    [
        (
            "logs",
            GRPC_PATH_LOGS,
            protobuf.clone(),
            json("resourceLogs", "scopeLogs", "logRecords"),
        ),
        (
            "traces",
            GRPC_PATH_TRACES,
            protobuf.clone(),
            json("resourceSpans", "scopeSpans", "spans"),
        ),
        (
            "metrics",
            GRPC_PATH_METRICS,
            protobuf.clone(),
            json("resourceMetrics", "scopeMetrics", "metrics"),
        ),
        (
            "profiles",
            GRPC_PATH_PROFILES,
            protobuf,
            json("resourceProfiles", "scopeProfiles", "profiles"),
        ),
    ]
}

fn gzipped(body: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut packed = GzEncoder::new(Vec::new(), Compression::default());
    packed.write_all(body)?;
    packed.finish()
}

#[tokio::test]
async fn a_request_of_many_small_records_is_held_to_a_limit() -> TestResult {
    let mut harness = TestHarness::new()?;
    let service = Arc::get_mut(&mut harness.service).ok_or("the service is shared")?;
    service.max_decompressed_bytes = 64 * 1024 * 1024;
    let http = build_otlp_http_router(Arc::clone(&harness.service));
    let server =
        spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&harness.service)).await?;

    for (records, status, grpc_status, said) in [
        (10, StatusCode::OK, GRPC_STATUS_OK, ""),
        (
            4_500_000,
            StatusCode::PAYLOAD_TOO_LARGE,
            GRPC_STATUS_INVALID_ARGUMENT,
            "This request comes to more than 512 MB once its records are unpacked",
        ),
    ] {
        for (signal, grpc_path, protobuf, json) in requests(records) {
            let before = harness.wal.wal().read_pending().await?.len();
            let protobuf = gzipped(&protobuf)?;
            for (content_type, packed) in [
                ("application/x-protobuf", &protobuf),
                ("application/json", &gzipped(json.as_bytes())?),
            ] {
                let request = Request::builder()
                    .method(Method::POST)
                    .uri(format!("/otlp/v1/{signal}"))
                    .header(TOKEN.0, TOKEN.1)
                    .header("content-type", content_type)
                    .header("content-encoding", "gzip")
                    .body(Body::from(packed.clone()))?;
                let answer = http.clone().oneshot(request).await?;
                assert_eq!(answer.status(), status, "{signal}, {content_type}");
                let answer = answer.into_body().collect().await?.to_bytes();
                let answer = String::from_utf8_lossy(&answer);
                assert!(answer.contains(said), "{signal}, {content_type}: {answer}");
            }

            let (_, headers, trailers, _) = send_h2_grpc(
                server.local_addr,
                grpc_path,
                &[TOKEN, ("grpc-encoding", "gzip")],
                encode_grpc_frame(&protobuf, true),
            )
            .await?;
            let sent = trailers
                .get("grpc-status")
                .or_else(|| headers.get("grpc-status"))
                .and_then(|status| status.to_str().ok());
            let expected = grpc_status.to_string();
            assert_eq!(sent, Some(expected.as_str()), "{signal} over gRPC");

            let stored = harness.wal.wal().read_pending().await?.len() - before;
            assert!(records == 10 || stored == 0, "{signal}: {stored} stored");
        }
    }
    server.shutdown().await;
    Ok(())
}

/// Notes at each service that a request looks for how many turns others have had by then.
struct TurnsOfOthers {
    turns: Arc<AtomicUsize>,
    seen: Mutex<Vec<usize>>,
}

#[async_trait]
impl TelemetryServiceStore for TurnsOfOthers {
    async fn find_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        self.seen.lock().push(self.turns.load(Ordering::Relaxed));
        NamedServices.find_service(project_id, service_name).await
    }

    async fn create_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        NamedServices.create_service(project_id, service_name).await
    }
}

#[tokio::test]
async fn others_have_their_turns_while_a_request_is_read() -> TestResult {
    let turns = Arc::new(AtomicUsize::new(0));
    let of_others = Arc::clone(&turns);
    let others = tokio::spawn(async move {
        loop {
            of_others.fetch_add(1, Ordering::Relaxed);
            tokio::task::yield_now().await;
        }
    });

    // The second service is looked for once the records of the first are read.
    let named = |name: &str| {
        let value = message(2, &message(1, name.as_bytes()));
        let attribute = [message(1, b"service.name"), value].concat();
        message(1, &message(1, &attribute))
    };
    let records = [0x12, 0].repeat(20_000);
    let points = message(5, &[0x0a, 0].repeat(20_000));
    let metric = message(2, &[message(1, b"load"), points].concat());
    for (signal, records) in [
        ("logs", &records),
        ("traces", &records),
        ("metrics", &metric),
        ("profiles", &records),
    ] {
        let store = Arc::new(TurnsOfOthers {
            turns: Arc::clone(&turns),
            seen: Mutex::default(),
        });
        let harness = TestHarness::with_store(store.clone())?;
        let first = [named("first"), message(2, records)].concat();
        let body = [message(1, &first), message(1, &named("second"))].concat();
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/otlp/v1/{signal}"))
            .header(TOKEN.0, TOKEN.1)
            .header("content-type", "application/x-protobuf")
            .body(Body::from(body))?;
        let http = build_otlp_http_router(Arc::clone(&harness.service));
        assert_eq!(http.oneshot(request).await?.status(), StatusCode::OK);
        let seen = store.seen.lock().clone();
        assert!(seen.first() < seen.last(), "{signal}: {seen:?}");
    }
    others.abort();
    Ok(())
}
