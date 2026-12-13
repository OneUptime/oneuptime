//! A failed accept must not end the gRPC server. The test lowers the
//! process's open-file limit to make the server's accept fail, so it is a
//! test binary of its own: no other test shares the process meanwhile.
#![cfg(target_os = "linux")]

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{Method, Request};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::{TokioExecutor, TokioIo};
use ou_cache::LocalCacheBackend;
use ou_db_ch::WalConfig;
use ou_telemetry::auth::{
    InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
    TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType, TelemetryIngestionSwitch,
    HEADER_ONEUPTIME_TOKEN,
};
use ou_telemetry::otlp_codec::{
    encode_traces_protobuf, OtlpResource, OtlpSpan, OtlpTracesRequest, ResourceSpans, ScopeSpans,
};
use ou_telemetry::otlp_grpc::{encode_grpc_frame, spawn_otlp_grpc_server, GRPC_PATH_TRACES};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{
    ServiceResolution, ServiceResolutionError, TelemetryServiceResolver, TelemetryServiceStore,
};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};

/// Services named by their names: each resource is filed under `service-<name>`.
struct NamedServices;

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
}

fn service_resolver() -> Arc<TelemetryServiceResolver> {
    Arc::new(TelemetryServiceResolver::new(
        Arc::new(NamedServices),
        Arc::new(LocalCacheBackend::new(1_000)),
    ))
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

const EMFILE: i32 = 24;

fn service(dir: &tempfile::TempDir) -> Result<Arc<OtlpIngestService>, Box<dyn std::error::Error>> {
    let keys = Arc::new(InMemoryKeyStore::new());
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
    let wal = WalBatchWriter::open(WalBatcherConfig::new(WalConfig::new(
        dir.path().join("wal"),
    )))?;
    Ok(Arc::new(OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: keys,
        rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::new()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::new()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::new()),
        wal_writer: Arc::new(wal),
        encryption_secret: "test-secret".into(),
        max_wire_bytes: 1024 * 1024,
        max_decompressed_bytes: 2 * 1024 * 1024,
        service_resolver: service_resolver(),
    }))
}

fn one_span() -> Vec<u8> {
    encode_traces_protobuf(&OtlpTracesRequest {
        resource_spans: vec![ResourceSpans {
            resource: Some(OtlpResource::default()),
            scope_spans: vec![ScopeSpans {
                scope: None,
                spans: vec![OtlpSpan {
                    trace_id: "ab".repeat(16),
                    span_id: "cd".repeat(8),
                    name: "GET /".into(),
                    start_time_unix_nano: 1_700_000_000_000_000_000,
                    end_time_unix_nano: 1_700_000_000_100_000_000,
                    ..OtlpSpan::default()
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    })
}

/// The soft `RLIMIT_NOFILE` of this process, from `/proc/self/limits`.
fn open_files_soft_limit() -> Result<String, Box<dyn std::error::Error>> {
    let limits = std::fs::read_to_string("/proc/self/limits")?;
    let line = limits
        .lines()
        .find(|line| line.starts_with("Max open files"))
        .ok_or("no open-files limit")?;
    let soft = line.split_whitespace().nth(3).ok_or("no soft limit")?;
    Ok(soft.to_string())
}

/// Sets this process's soft open-files limit with util-linux `prlimit`.
fn set_open_files_soft_limit(soft: &str) -> TestResult {
    let status = std::process::Command::new("prlimit")
        .arg("--pid")
        .arg(std::process::id().to_string())
        .arg(format!("--nofile={soft}:"))
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("prlimit exited with {status}").into())
    }
}

#[tokio::test]
async fn a_failed_accept_does_not_stop_the_grpc_server() -> TestResult {
    let dir = tempfile::tempdir()?;
    let grpc = spawn_otlp_grpc_server("127.0.0.1:0".parse()?, service(&dir)?).await?;

    // The client's socket is made while descriptors remain; connecting it
    // takes none, but the server's accept needs one for the connection.
    let socket = tokio::net::TcpSocket::new_v4()?;
    let original_limit = open_files_soft_limit()?;
    let open_now = std::fs::read_dir("/proc/self/fd")?.count();
    set_open_files_soft_limit(&(open_now + 8).to_string())?;
    let mut fillers = Vec::new();
    let exhausted = loop {
        match std::fs::File::open("/dev/null") {
            Ok(file) if fillers.len() < 64 => fillers.push(file),
            Ok(_) => break false,
            Err(err) => break err.raw_os_error() == Some(EMFILE),
        }
    };
    let connected = socket.connect(grpc.local_addr).await;
    // The server tries the accept now, and fails with EMFILE.
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(fillers);
    set_open_files_soft_limit(&original_limit)?;
    assert!(exhausted, "the open-files limit was not reached");

    // With descriptors back, the same connection is accepted and served.
    let answer = tokio::time::timeout(Duration::from_secs(5), async {
        let (mut sender, conn) =
            hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(connected?))
                .await?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("http://{}{GRPC_PATH_TRACES}", grpc.local_addr))
            .header("content-type", "application/grpc")
            .header("te", "trailers")
            .header(HEADER_ONEUPTIME_TOKEN, "srv-token")
            .body(Full::new(Bytes::from(encode_grpc_frame(
                &one_span(),
                false,
            ))))?;
        let collected = sender
            .send_request(request)
            .await?
            .into_body()
            .collect()
            .await?;
        let status = collected
            .trailers()
            .and_then(|t| t.get("grpc-status"))
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        Ok::<_, Box<dyn std::error::Error>>(status)
    })
    .await??;
    assert_eq!(answer.as_deref(), Some("0"));
    grpc.shutdown().await;
    Ok(())
}
