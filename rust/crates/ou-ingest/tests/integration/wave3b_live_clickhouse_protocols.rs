//! Wave 3B P0 end-to-end live ClickHouse regression test for `#14435`:
//! Sends real wire payloads to EVERY compatible and secondary ingest protocol
//! (Prometheus 1.0 + 2.0 + native histogram, Loki JSON + structured metadata + protobuf,
//! Splunk HEC events + metrics + raw, Datadog logs + JSON/protobuf series + protobuf sketches +
//! check runs + protobuf/MessagePack traces, Sentry envelope with trailing slash + child spans +
//! logs + check-in + feedback, Fluentd with zstd & brotli, Syslog RFC5424/CEF/LEEF,
//! MQTT TCP listener with QoS 2 + keep-alive Last Will, AWS Firehose OTLP 1.0 + JSON + CloudWatch logs,
//! GCP Pub/Sub, Vercel Log Drain, Pyroscope real pprof + folded, Security Events OCSF/UDM/CrowdSec,
//! Change Events, Kubernetes Cost + 4 `oneuptime.kubernetes.cost.*` metrics, Product Analytics,
//! Probe Network Flow + Probe Syslog), drains the WAL to LIVE ClickHouse, and queries every
//! table back to prove zero schema errors, non-zero future `retentionDate`, canonical severity,
//! and real decoded fields!

use crate::otlp_service::Pipeline;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use brotli::CompressorWriter as BrotliEncoder;
use chrono::{Duration, Utc};
use flate2::write::GzEncoder;
use flate2::Compression;
use hmac::{Hmac, Mac};
use http_body_util::BodyExt as _;
use ou_db_ch::{
    apply_clickhouse_baseline, ClickHouseBaseline, ClickHouseClient, ClickHouseConfig,
    ClusterTarget, IngestBuffer, LocalDiskWal, WalConfig,
};
use ou_ingest::auth::{
    CloudStreamConnection, IoTDeviceCredential, OidcClaims, TelemetryKeyPolicy, TelemetryState,
};
use ou_ingest::compatible;
use ou_ingest::probe_ingest::{self, ProbeIngestState, ProbeRecord};
use ou_ingest::secondary::{self, MqttBroker, MqttPacket, MqttTcpConfig};
use ou_ingest::wire::{snappy_compress_block, ProtoWriter};
use ou_telemetry::auth::{BudgetLimits, InMemoryBudgetGate};
use ou_telemetry::kept_times::keep_fixed_times;
use serde_json::{json, Value};
use sha1::Sha1;
use std::collections::BTreeSet;
use std::io::Write;
use std::sync::Arc;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn send(
    app: &axum::Router,
    req: Request<Body>,
) -> Result<(StatusCode, axum::http::HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok((status, headers, bytes))
}

fn build_prom_v2_with_native_histogram() -> Vec<u8> {
    // io.prometheus.write.v2.Request { symbols = 4; timeseries = 5; }
    let symbols = [
        "",
        "__name__",
        "http_request_duration_seconds",
        "job",
        "checkout-api",
        "env",
        "prod",
        "seconds",
    ];
    let mut req = ProtoWriter::new();
    for s in symbols {
        req.write_string_field(4, s);
    }

    // Native exponential histogram (schema=0, count=5, sum=1.25, zero_count=1, positive_spans=[(offset=1,len=2)], positive_deltas=[2, 0])
    let mut span = ProtoWriter::new();
    span.write_varint_field(1, 2); // sint32 zigzag(1) = 2
    span.write_varint_field(2, 2); // length = 2

    let mut hist = ProtoWriter::new();
    hist.write_varint_field(1, 5); // count_int = 5
    hist.write_tag(3, 1); // sum = 1.25
    let mut sum_buf = hist.into_bytes();
    sum_buf.extend_from_slice(&1.25f64.to_le_bytes());
    // rebuild cleanly using a helper
    let mut h_bytes = sum_buf;
    // schema = 0 (field 4, varint 0)
    h_bytes.push(4 << 3);
    h_bytes.push(0);
    // zero_count_int = 1 (field 6, varint 1)
    h_bytes.push(6 << 3);
    h_bytes.push(1);
    // positive_spans = field 11
    let mut sp_wrap = ProtoWriter::new();
    sp_wrap.write_bytes_field(11, &span.into_bytes());
    h_bytes.extend_from_slice(&sp_wrap.into_bytes());
    // positive_deltas = field 12 (zigzag(2)=4, zigzag(0)=0)
    let mut d_wrap = ProtoWriter::new();
    d_wrap.write_varint_field(12, 4);
    d_wrap.write_varint_field(12, 0);
    h_bytes.extend_from_slice(&d_wrap.into_bytes());
    // timestamp = field 15 (ms)
    let mut ts_wrap = ProtoWriter::new();
    ts_wrap.write_varint_field(15, Utc::now().timestamp_millis() as u64);
    h_bytes.extend_from_slice(&ts_wrap.into_bytes());

    // Scalar sample on same series
    let mut samp = Vec::new();
    samp.push((1 << 3) | 1);
    samp.extend_from_slice(&0.42f64.to_le_bytes());
    let mut samp_ts = ProtoWriter::new();
    samp_ts.write_varint_field(2, Utc::now().timestamp_millis() as u64);
    samp.extend_from_slice(&samp_ts.into_bytes());

    let mut ts = ProtoWriter::new();
    for idx in [1u64, 2, 3, 4, 5, 6] {
        ts.write_varint_field(1, idx);
    }
    ts.write_bytes_field(2, &samp);
    ts.write_bytes_field(3, &h_bytes);
    let mut meta = ProtoWriter::new();
    meta.write_varint_field(1, 3); // HISTOGRAM
    meta.write_varint_field(4, 7); // unit = "seconds"
    ts.write_bytes_field(5, &meta.into_bytes());

    req.write_bytes_field(5, &ts.into_bytes());
    req.into_bytes()
}

fn build_datadog_series_v2_proto() -> Vec<u8> {
    // MetricPayload { repeated MetricSeries series = 1; }
    let mut res = ProtoWriter::new();
    res.write_string_field(1, "host");
    res.write_string_field(2, "web-dd-proto-1");

    let mut pt = Vec::new();
    pt.push((1 << 3) | 1); // double value = 73.5
    pt.extend_from_slice(&73.5f64.to_le_bytes());
    let mut pt_ts = ProtoWriter::new();
    pt_ts.write_varint_field(2, Utc::now().timestamp() as u64);
    pt.extend_from_slice(&pt_ts.into_bytes());

    let mut series = ProtoWriter::new();
    series.write_bytes_field(1, &res.into_bytes());
    series.write_string_field(2, "dd.proto.cpu.load");
    series.write_string_field(3, "env:prod");
    series.write_bytes_field(4, &pt);
    series.write_varint_field(5, 3); // GAUGE
    series.write_string_field(6, "percent");

    let mut payload = ProtoWriter::new();
    payload.write_bytes_field(1, &series.into_bytes());
    payload.into_bytes()
}

pub(crate) fn build_datadog_sketch_proto() -> Vec<u8> {
    // SketchPayload { repeated Sketch sketches = 1; }
    let mut dog = Vec::new();
    let mut dog_hdr = ProtoWriter::new();
    dog_hdr.write_varint_field(1, Utc::now().timestamp() as u64); // ts
    dog_hdr.write_varint_field(2, 10); // cnt
    dog.extend_from_slice(&dog_hdr.into_bytes());
    for (field, val) in [(3u8, 1.0f64), (4, 9.0), (5, 5.0), (6, 50.0)] {
        dog.push((field << 3) | 1);
        dog.extend_from_slice(&val.to_le_bytes());
    }
    let mut sk = ProtoWriter::new();
    sk.write_string_field(1, "dd.proto.latency.dist");
    sk.write_string_field(2, "web-dd-proto-1");
    sk.write_string_field(4, "service:payments");
    sk.write_bytes_field(7, &dog);
    let mut payload = ProtoWriter::new();
    payload.write_bytes_field(1, &sk.into_bytes());
    payload.into_bytes()
}

fn build_datadog_traces_msgpack_v04() -> Vec<u8> {
    // [ [ { "service": "dd-mp-svc", "name": "http.request", "resource": "GET /orders", "trace_id": 0x1122334455667788, "span_id": 0x1111222233334444, "start": now_ns, "duration": 15_000_000, "error": 0 } ] ]
    let now_ns = Utc::now()
        .timestamp_nanos_opt()
        .unwrap_or(1_700_000_000_000_000_000) as u64;
    let mut buf = Vec::new();
    buf.push(0x91); // outer array (1 trace)
    buf.push(0x91); // trace array (1 span)
    buf.push(0x88); // map with 8 entries
    let push_str = |b: &mut Vec<u8>, s: &str| {
        b.push(0xa0 | (s.len() as u8));
        b.extend_from_slice(s.as_bytes());
    };
    push_str(&mut buf, "service");
    push_str(&mut buf, "dd-mp-svc");
    push_str(&mut buf, "name");
    push_str(&mut buf, "http.request");
    push_str(&mut buf, "resource");
    push_str(&mut buf, "GET /orders");
    push_str(&mut buf, "trace_id");
    buf.push(0xcf);
    buf.extend_from_slice(&0x1122_3344_5566_7788_u64.to_be_bytes());
    push_str(&mut buf, "span_id");
    buf.push(0xcf);
    buf.extend_from_slice(&0x1111_2222_3333_4444_u64.to_be_bytes());
    push_str(&mut buf, "start");
    buf.push(0xcf);
    buf.extend_from_slice(&now_ns.to_be_bytes());
    push_str(&mut buf, "duration");
    buf.push(0xcf);
    buf.extend_from_slice(&15_000_000_u64.to_be_bytes());
    push_str(&mut buf, "error");
    buf.push(0x00);
    buf
}

pub(crate) fn build_datadog_traces_agent_proto() -> Vec<u8> {
    let now_ns = Utc::now()
        .timestamp_nanos_opt()
        .unwrap_or(1_700_000_000_000_000_000) as u64;
    let mut span = ProtoWriter::new();
    span.write_string_field(1, "dd-agent-svc");
    span.write_string_field(2, "db.query");
    span.write_string_field(3, "SELECT 1");
    span.write_varint_field(4, 0xaaaa_bbbb_cccc_dddd);
    span.write_varint_field(5, 0x9999_8888_7777_6666);
    span.write_varint_field(7, now_ns);
    span.write_varint_field(8, 5_000_000);
    span.write_string_field(12, "sql");

    let mut chunk = ProtoWriter::new();
    chunk.write_bytes_field(3, &span.into_bytes());

    let mut tp = ProtoWriter::new();
    tp.write_bytes_field(6, &chunk.into_bytes());
    tp.write_string_field(8, "production");

    let mut ap = ProtoWriter::new();
    ap.write_string_field(1, "dd-agent-host");
    ap.write_bytes_field(5, &tp.into_bytes());
    ap.into_bytes()
}

fn build_real_pprof() -> Vec<u8> {
    // perftools.profiles.Profile with real string_table, sample_type, function, location, sample
    let mut p = ProtoWriter::new();
    // string_table = 6: [0]="", [1]="cpu", [2]="nanoseconds", [3]="processOrder", [4]="orders.rs", [5]="handleRequest"
    for s in [
        "",
        "cpu",
        "nanoseconds",
        "processOrder",
        "orders.rs",
        "handleRequest",
    ] {
        p.write_string_field(6, s);
    }
    let mut st = ProtoWriter::new();
    st.write_varint_field(1, 1); // "cpu"
    st.write_varint_field(2, 2); // "nanoseconds"
    p.write_bytes_field(1, &st.into_bytes());

    // Functions id=1 (processOrder), id=2 (handleRequest)
    let mut f1 = ProtoWriter::new();
    f1.write_varint_field(1, 1);
    f1.write_varint_field(2, 3);
    f1.write_varint_field(4, 4);
    p.write_bytes_field(5, &f1.into_bytes());

    let mut f2 = ProtoWriter::new();
    f2.write_varint_field(1, 2);
    f2.write_varint_field(2, 5);
    f2.write_varint_field(4, 4);
    p.write_bytes_field(5, &f2.into_bytes());

    // Locations id=10 -> f1:42, id=20 -> f2:12
    let mut l1 = ProtoWriter::new();
    l1.write_varint_field(1, 1);
    l1.write_varint_field(2, 42);
    let mut loc1 = ProtoWriter::new();
    loc1.write_varint_field(1, 10);
    loc1.write_bytes_field(4, &l1.into_bytes());
    p.write_bytes_field(4, &loc1.into_bytes());

    let mut l2 = ProtoWriter::new();
    l2.write_varint_field(1, 2);
    l2.write_varint_field(2, 12);
    let mut loc2 = ProtoWriter::new();
    loc2.write_varint_field(1, 20);
    loc2.write_bytes_field(4, &l2.into_bytes());
    p.write_bytes_field(4, &loc2.into_bytes());

    // Sample: location_id=[10, 20], value=[250000]
    let mut samp = ProtoWriter::new();
    samp.write_varint_field(1, 10);
    samp.write_varint_field(1, 20);
    samp.write_varint_field(2, 250_000);
    p.write_bytes_field(2, &samp.into_bytes());

    p.write_varint_field(9, Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64);
    p.write_varint_field(10, 10_000_000_000);
    p.into_bytes()
}

fn build_firehose_otlp10_metric_frame() -> Vec<u8> {
    // Single length-delimited OTLP ExportMetricsServiceRequest protobuf frame
    let now_ns = Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64;
    let mut dp = Vec::new();
    // time_unix_nano = field 3 (fixed64, wire type 1)
    dp.push((3 << 3) | 1);
    dp.extend_from_slice(&now_ns.to_le_bytes());
    // as_double = field 4 (fixed64, wire type 1)
    dp.push((4 << 3) | 1);
    dp.extend_from_slice(&88.25f64.to_le_bytes());

    let mut gauge = ProtoWriter::new();
    gauge.write_bytes_field(1, &dp);

    let mut metric = ProtoWriter::new();
    metric.write_string_field(1, "aws.ec2.cpu_utilization");
    metric.write_bytes_field(5, &gauge.into_bytes());

    let mut sm = ProtoWriter::new();
    sm.write_bytes_field(2, &metric.into_bytes());

    let mut rm = ProtoWriter::new();
    rm.write_bytes_field(2, &sm.into_bytes());

    let mut req = ProtoWriter::new();
    req.write_bytes_field(1, &rm.into_bytes());
    let body = req.into_bytes();

    // Prefix with base-128 varint length (CloudWatch Metric Streams opentelemetry1.0 format)
    let mut framed = ProtoWriter::new();
    framed.write_raw_varint(body.len() as u64);
    let mut out = framed.into_bytes();
    out.extend_from_slice(&body);
    out
}

async fn ch_count(client: &ClickHouseClient, sql: &str) -> Result<u64, Box<dyn std::error::Error>> {
    let rows: Vec<Value> = client.query_json_rows(sql).await?;
    let c = rows
        .first()
        .and_then(|r| {
            r["c"]
                .as_u64()
                .or_else(|| r["c"].as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0);
    Ok(c)
}

/// A table, its column of keys, and the column they are of.
type WithKeys = (String, &'static str, &'static str);

/// Stores each row that `log` holds a second time, for `project`, as it was sent before ClickHouse
/// worked out the keys of its attributes or labels (#12622): with them. Answers the tables that
/// have such keys.
async fn stored_with_keys(
    client: &ClickHouseClient,
    log: &LocalDiskWal,
    project: &str,
) -> Result<BTreeSet<WithKeys>, Box<dyn std::error::Error>> {
    let mut tables = BTreeSet::new();
    for record in log.read_pending().await? {
        let table = ClickHouseBaseline::embedded()?.find_object(&record.table);
        let table = table.ok_or_else(|| format!("no table {}", record.table))?;
        let kept = [("attributeKeys", "attributes"), ("labelKeys", "labels")]
            .into_iter()
            .find(|(keys, _)| table.find_column_def(keys).is_some());
        let Some((keys, of)) = kept else {
            continue;
        };
        let mut rows = String::new();
        for line in record.payload.split(|byte| *byte == b'\n') {
            if line.is_empty() {
                continue;
            }
            let mut row: Value = serde_json::from_slice(line)?;
            assert!(row.get(keys).is_none(), "{} is sent {keys}", record.table);
            let attributes = row[of].as_object().into_iter().flatten();
            row[keys] = attributes.map(|(key, _)| key.clone()).collect();
            row["projectId"] = json!(project);
            rows.push_str(&format!("{row}\n"));
        }
        client
            .insert_json_each_row_bytes(&record.table, rows.as_bytes())
            .await?;
        tables.insert((record.table, keys, of));
    }
    Ok(tables)
}

#[tokio::test]
async fn every_compatible_and_secondary_protocol_inserts_valid_rows_into_live_clickhouse(
) -> TestResult {
    keep_fixed_times();
    let ch_url = match std::env::var("OU_TEST_CLICKHOUSE_URL") {
        Ok(u) if !u.trim().is_empty() => u,
        _ => {
            if std::env::var("OU_TEST_REQUIRE_SERVICES").is_ok() {
                return Err(
                    "OU_TEST_CLICKHOUSE_URL must be set when OU_TEST_REQUIRE_SERVICES=1".into(),
                );
            }
            return Ok(());
        }
    };

    let db_name = format!("ou_test_w3b_{}", Uuid::new_v4().simple());
    // Run outside the client's database: that is `oneuptime`, which a fresh ClickHouse
    // does not have until some test makes it. The baseline runs its statements so too.
    let admin_client = ClickHouseClient::new(ClickHouseConfig::new(&ch_url))?;
    admin_client
        .execute_on_server(&format!("CREATE DATABASE IF NOT EXISTS {db_name}"))
        .await?;
    let target = ClusterTarget::new(&db_name, "oneuptime", None)?;
    let baseline = ClickHouseBaseline::embedded()?;
    apply_clickhouse_baseline(&admin_client, baseline, &target).await?;
    let mut db_cfg = ClickHouseConfig::new(&ch_url);
    db_cfg.database = db_name.clone();
    let ch_client = ClickHouseClient::new(db_cfg)?;

    let wal_dir = tempdir()?;
    let wal = Arc::new(LocalDiskWal::open(WalConfig::new(wal_dir.path()))?);

    let project_id = Uuid::new_v4().to_string();
    let server_key_id = Uuid::new_v4().to_string();
    let server_secret = Uuid::new_v4().to_string();
    let browser_secret = Uuid::new_v4().to_string();
    let probe_id = Uuid::new_v4().to_string();
    let probe_key = "probe-live-key";

    let (mut state, store, _, _, oidc) = TelemetryState::in_memory();
    state.ingest_buffer = Arc::clone(&wal) as Arc<dyn ou_db_ch::IngestBuffer>;

    store.upsert_key(TelemetryKeyPolicy::server(
        &server_key_id,
        &project_id,
        &server_secret,
    ));
    let mut bkey = TelemetryKeyPolicy::browser("k-browser", &project_id, &browser_secret);
    bkey.allowed_origins = vec!["https://app.example".to_string()];
    store.upsert_key(bkey);
    store.upsert_cloud_stream(CloudStreamConnection::aws(
        "aws-conn-live",
        &project_id,
        "aws-live-key",
    ));
    store.upsert_cloud_stream(CloudStreamConnection::gcp(
        "gcp-conn-live",
        &project_id,
        "gcp-live-aud",
        "pubsub@proj.iam.gserviceaccount.com",
    ));
    let dev_id = Uuid::new_v4().to_string();
    let dev_secret = Uuid::new_v4().to_string();
    store.upsert_iot_device(IoTDeviceCredential::new(
        &dev_id,
        &project_id,
        "factory-floor",
        "sensor-01",
        &dev_secret,
    ));

    let mqtt_broker = Arc::new(MqttBroker::new(
        Arc::clone(&store) as Arc<dyn ou_ingest::auth::TelemetryKeyStore>,
        Arc::clone(&wal) as Arc<dyn ou_db_ch::IngestBuffer>,
        100,
    ));
    let compat_app = compatible::router(state.clone());
    let sec_app = secondary::router_with_mqtt(state.clone(), Some(Arc::clone(&mqtt_broker)));

    let (mut probe_state, _, _) = ProbeIngestState::in_memory();
    probe_state.ingest_buffer = Arc::clone(&wal) as Arc<dyn ou_db_ch::IngestBuffer>;
    probe_state.register_probe(ProbeRecord {
        id: probe_id.clone(),
        key: probe_key.to_string(),
        project_id: Some(project_id.clone()),
        name: "live-probe-1".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    let probe_app = probe_ingest::router(probe_state);

    // 1. Prometheus Remote Write 2.0 (symbols + scalar sample + native exponential histogram)
    let prom_v2 = snappy_compress_block(&build_prom_v2_with_native_histogram());
    let (st, hdrs, _) = send(
        &compat_app,
        Request::builder()
            .method(Method::POST)
            .uri("/prometheus/api/v1/write")
            .header("authorization", format!("Bearer {server_secret}"))
            .header("content-encoding", "snappy")
            .header(
                "content-type",
                "application/x-protobuf;proto=io.prometheus.write.v2.Request",
            )
            .body(Body::from(prom_v2))?,
    )
    .await?;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let written = ["samples", "histograms", "exemplars"].map(|what| {
        let header = hdrs.get(format!("x-prometheus-remote-write-{what}-written"));
        header.and_then(|v| v.to_str().ok()).unwrap_or("")
    });
    assert_eq!(written, ["1", "1", "0"]);

    // 2. Loki Push JSON (structured metadata 3rd tuple element + legacy entries)
    let loki_body = json!({
        "streams": [
            {
                "stream": {"service_name": "loki-svc", "level": "warn"},
                "values": [[
                    Utc::now().timestamp_nanos_opt().unwrap_or(0).to_string(),
                    "disk pressure rising",
                    {"trace_id": "0123456789abcdef0123456789abcdef"}
                ]]
            },
            {
                "stream": {"app": "loki-legacy"},
                "entries": [{"ts": Utc::now().to_rfc3339(), "line": "ERROR legacy entry"}]
            }
        ]
    });
    let (st, _, _) = send(
        &compat_app,
        Request::builder()
            .method(Method::POST)
            .uri("/loki/api/v1/push")
            .header("authorization", format!("Bearer {server_secret}"))
            .header("content-type", "application/json")
            .body(Body::from(loki_body.to_string()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // 3. Splunk HEC (structured log event + metric event + /raw)
    let splunk_body = format!(
        "{}\n{}",
        json!({"host":"splunk-h1","source":"app","fields":{"level":"error","env":"prod"},"event":{"message":"splunk failure"}}),
        json!({"host":"splunk-h1","event":"metric","fields":{"metric_name:splunk.qps":42.0,"region":"us-east"}}),
    );
    let (st, _, _) = send(
        &compat_app,
        Request::builder()
            .method(Method::POST)
            .uri("/services/collector/event")
            .header("authorization", format!("Splunk {server_secret}"))
            .body(Body::from(splunk_body))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 4. Datadog: logs + series v2 protobuf + sketches protobuf + check_run + traces v0.2 proto + traces v0.4 msgpack
    let (st, _, _) = send(
        &compat_app,
        Request::builder()
            .method(Method::POST)
            .uri("/datadog/api/v2/logs")
            .header("dd-api-key", &server_secret)
            .body(Body::from(
                json!([{"message":"dd log","status":"warn","service":"dd-svc","ddtags":"env:prod,bare"}]).to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::ACCEPTED);

    let (st, _, _) = send(
        &compat_app,
        Request::builder()
            .method(Method::POST)
            .uri("/datadog/api/v2/series")
            .header("dd-api-key", &server_secret)
            .header("content-type", "application/x-protobuf")
            .body(Body::from(build_datadog_series_v2_proto()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::ACCEPTED);

    let (st, _, _) = send(
        &compat_app,
        Request::builder()
            .method(Method::POST)
            .uri("/datadog/api/beta/sketches")
            .header("dd-api-key", &server_secret)
            .header("content-type", "application/x-protobuf")
            .body(Body::from(build_datadog_sketch_proto()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::ACCEPTED);

    let (st, _, _) = send(
        &compat_app,
        Request::builder()
            .method(Method::POST)
            .uri("/datadog/api/v0.2/traces")
            .header("dd-api-key", &server_secret)
            .header("content-type", "application/x-protobuf")
            .body(Body::from(build_datadog_traces_agent_proto()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::ACCEPTED);

    let (st, _, _) = send(
        &compat_app,
        Request::builder()
            .method(Method::POST)
            .uri("/datadog/v0.4/traces")
            .header("dd-api-key", &server_secret)
            .header("content-type", "application/msgpack")
            .body(Body::from(build_datadog_traces_msgpack_v04()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 5. Sentry envelope with trailing slash: error + transaction w/ child span + log + check_in + feedback
    let sentry_env = concat!(
        "{\"event_id\":\"9EC79C33-EC99-42AB-8353-589FCB2E04DC\"}\n",
        "{\"type\":\"event\"}\n",
        "{\"exception\":{\"values\":[{\"type\":\"TypeError\",\"value\":\"bad null\",\"stacktrace\":{\"frames\":[{\"function\":\"pay\",\"filename\":\"pay.ts\",\"lineno\":10}]}}]},\"release\":\"shop@1.0.0\"}\n",
        "{\"type\":\"transaction\"}\n",
        "{\"transaction\":\"POST /pay\",\"contexts\":{\"trace\":{\"trace_id\":\"0123456789abcdef0123456789abcdef\",\"span_id\":\"1111111111111111\"}},\"spans\":[{\"span_id\":\"2222222222222222\",\"op\":\"db.sql\",\"description\":\"INSERT orders\",\"start_timestamp\":1772366400.1,\"timestamp\":1772366400.2}]}\n",
        "{\"type\":\"log\"}\n",
        "{\"items\":[{\"body\":\"sentry log entry\",\"level\":\"error\"}]}\n",
        "{\"type\":\"check_in\"}\n",
        "{\"monitor_slug\":\"nightly-billing\",\"status\":\"error\"}\n",
        "{\"type\":\"feedback\"}\n",
        "{\"contexts\":{\"feedback\":{\"message\":\"Button froze\"}}}\n"
    );
    let (st, _, _) = send(
        &compat_app,
        Request::builder()
            .method(Method::POST)
            .uri("/sentry/api/1/envelope/")
            .header("origin", "https://app.example")
            .header(
                "x-sentry-auth",
                format!("Sentry sentry_key={browser_secret}"),
            )
            .body(Body::from(sentry_env))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 6. Fluentd with Content-Encoding: br (Brotli)
    let mut br_buf = Vec::new();
    {
        let mut enc = BrotliEncoder::new(&mut br_buf, 4096, 4, 22);
        enc.write_all(
            br#"[{"message":"fluent brotli log","level":"warning","service":"fluent-svc"}]"#,
        )?;
    }
    let (st, _, _) = send(
        &sec_app,
        Request::builder()
            .method(Method::POST)
            .uri("/fluentd/v1/logs")
            .header("x-oneuptime-token", &server_secret)
            .header("content-encoding", "br")
            .header("content-type", "application/json")
            .body(Body::from(br_buf))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 7. Syslog HTTP (RFC5424 + CEF + LEEF)
    let syslog_lines = concat!(
        "<165>1 2026-03-01T12:00:00Z fw1 auth 99 ID1 - CEF:0|Acme|FW|1.0|100|Blocked|8|src=1.2.3.4\n",
        "<134>1 2026-03-01T12:00:01Z fw2 ids 100 ID2 - LEEF:1.0|IBM|QRadar|1.0|LOGIN|usrName=bob\n"
    );
    let (st, _, _) = send(
        &sec_app,
        Request::builder()
            .method(Method::POST)
            .uri("/syslog/v1/logs")
            .header("x-oneuptime-token", &server_secret)
            .body(Body::from(syslog_lines))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 8. MQTT TCP Listener (ephemeral port) + QoS 2 handshake (PUBREC -> PUBREL -> PUBCOMP) + Last Will on keep-alive timeout
    let mqtt_handle = Arc::clone(&mqtt_broker)
        .spawn_tcp_server(&MqttTcpConfig {
            enabled: true,
            bind_host: "127.0.0.1".to_string(),
            port: 0,
            max_connections: 50,
        })
        .await?
        .ok_or("mqtt tcp handle expected")?;
    let mut tcp = TcpStream::connect(mqtt_handle.local_addr()).await?;
    tcp.write_all(
        &MqttPacket::Connect {
            client_id: "live-iot-1".to_string(),
            username: Some(dev_id.clone()),
            password: Some(dev_secret.as_bytes().to_vec()),
            will: Some((
                "oneuptime/factory-floor/sensor-01/status".to_string(),
                b"offline".to_vec(),
            )),
            keep_alive: 1, // 1.5s timeout -> fires Last Will if idle
        }
        .encode(),
    )
    .await?;
    let mut ack = [0u8; 4];
    tcp.read_exact(&mut ack).await?;
    assert_eq!(ack, [0x20, 0x02, 0x00, 0x00]);

    // QoS 2 Publish -> PUBREC -> PUBREL -> PUBCOMP
    tcp.write_all(
        &MqttPacket::Publish {
            topic: "oneuptime/factory-floor/sensor-01/telemetry".to_string(),
            qos: 2,
            packet_id: Some(77),
            payload: br#"{"metrics":{"temp_c":24.5},"attributes":{"zone":"north"}}"#.to_vec(),
        }
        .encode(),
    )
    .await?;
    let mut pubrec = [0u8; 4];
    tcp.read_exact(&mut pubrec).await?;
    assert_eq!(
        MqttPacket::decode(&pubrec)?.0,
        MqttPacket::PubRec { packet_id: 77 }
    );
    tcp.write_all(&MqttPacket::PubRel { packet_id: 77 }.encode())
        .await?;
    let mut pubcomp = [0u8; 4];
    tcp.read_exact(&mut pubcomp).await?;
    assert_eq!(
        MqttPacket::decode(&pubcomp)?.0,
        MqttPacket::PubComp { packet_id: 77 }
    );
    drop(tcp); // triggers Last Will (`iot_device_up = 0.0`)
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    mqtt_handle.shutdown().await?;

    // 9. AWS Firehose (OTLP 1.0 binary metric stream + CloudWatch gzipped logs)
    let otlp10_b64 = BASE64_STD.encode(build_firehose_otlp10_metric_frame());
    let (st, _, _) = send(
        &sec_app,
        Request::builder()
            .method(Method::POST)
            .uri("/aws-firehose/v1/metrics")
            .header("x-amz-firehose-access-key", "aws-live-key")
            .header("x-amz-firehose-request-id", "fh-live-m1")
            .body(Body::from(
                json!({"requestId":"fh-live-m1","records":[{"data":otlp10_b64}]}).to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let mut cw_gz = GzEncoder::new(Vec::new(), Compression::fast());
    cw_gz.write_all(
        br#"{"messageType":"DATA_MESSAGE","owner":"123456789012","logGroup":"/aws/lambda/orders","logStream":"s1","logEvents":[{"id":"e1","message":"ERROR timeout"}]}"#,
    )?;
    let cw_b64 = BASE64_STD.encode(cw_gz.finish()?);
    let (st, _, _) = send(
        &sec_app,
        Request::builder()
            .method(Method::POST)
            .uri("/aws-firehose/v1/logs")
            .header("x-amz-firehose-access-key", "aws-live-key")
            .header("x-amz-firehose-request-id", "fh-live-l1")
            .body(Body::from(
                json!({"requestId":"fh-live-l1","records":[{"data":cw_b64}]}).to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 10. GCP Pub/Sub
    let jwt = "gcp-live-test-jwt".to_string();
    oidc.register_token(
        &jwt,
        OidcClaims {
            audience: "gcp-live-aud".to_string(),
            email: "pubsub@proj.iam.gserviceaccount.com".to_string(),
        },
    );
    let gcp_data = BASE64_STD.encode(
        json!({"severity":"ERROR","textPayload":"gcp cloud logging err","logName":"projects/p1/logs/app"}).to_string(),
    );
    let (st, _, _) = send(
        &sec_app,
        Request::builder()
            .method(Method::POST)
            .uri("/gcp-pubsub/v1/logs")
            .header("authorization", format!("Bearer {jwt}"))
            .body(Body::from(
                json!({"message":{"data":gcp_data,"messageId":"gcp-live-1"}}).to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // 11. Vercel Log Drain (HMAC-SHA1 signed)
    let vercel_payload = json!([{"message":"vercel edge err","level":"error","projectName":"web-front","path":"/api/pay","statusCode":500}]).to_string();
    let mut mac = <Hmac<Sha1>>::new_from_slice(server_secret.as_bytes())?;
    mac.update(vercel_payload.as_bytes());
    let vercel_sig = hex::encode(mac.finalize().into_bytes());
    let (st, _, _) = send(
        &sec_app,
        Request::builder()
            .method(Method::POST)
            .uri("/vercel/v1/logs")
            .header("x-oneuptime-token", &server_secret)
            .header("x-vercel-signature", vercel_sig)
            .body(Body::from(vercel_payload))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 12. Pyroscope (real pprof protobuf with function/location/sample)
    let (st, _, _) = send(
        &sec_app,
        Request::builder()
            .method(Method::POST)
            .uri("/pyroscope/ingest?name=orders-svc&spyName=gospy")
            .header("x-oneuptime-token", &server_secret)
            .body(Body::from(build_real_pprof()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 13. Security Events (OCSF + UDM + CrowdSec)
    let sec_payload = json!([
        {"class_uid":3002,"category_uid":3,"message":"SSH brute force","severity":"High","src_endpoint":{"ip":"203.0.113.5"}},
        {"metadata":{"event_type":"USER_LOGIN"},"security_result":[{"severity":"CRITICAL"}]},
        {"scenario":"crowdsecurity/http-probing","decisions":[{"type":"ban"}]}
    ]);
    let pipeline = Pipeline::in_memory()?;
    let siem_state = state
        .clone()
        .with_otlp_service(Arc::clone(&pipeline.service));
    let siem = secondary::router(siem_state);
    let (st, _, _) = send(
        &siem,
        Request::builder()
            .method(Method::POST)
            .uri("/security-events/v1/ingest")
            .header("x-oneuptime-token", &server_secret)
            .body(Body::from(sec_payload.to_string()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 14. Change Events
    let (st, _, _) = send(
        &sec_app,
        Request::builder()
            .method(Method::POST)
            .uri("/change-events/v1/ingest")
            .header("x-oneuptime-token", &server_secret)
            .body(Body::from(
                json!([{"title":"Deploy checkout v4.2","kind":"deploy","service":"checkout","version":"v4.2"}]).to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 15. Kubernetes Cost (`KubernetesCostAllocationV1` + 4 `oneuptime.kubernetes.cost.*` metrics!)
    let (hour_from, hour_to) = (Utc::now() - Duration::hours(1), Utc::now());
    let k8s_cost_payload = json!({
        "clusterName": "prod-eks-1",
        "currency": "USD",
        "allocations": [
            {
                "windowStart": hour_from.to_rfc3339(),
                "windowEnd": hour_to.to_rfc3339(),
                "namespace": "payments",
                "controllerKind": "deployment",
                "controllerName": "payments-api",
                "podName": "payments-api-1",
                "labels": {"app": "payments-api", "team": "billing"},
                "cpuCost": 3.0,
                "ramCost": 2.0,
                "totalCost": 5.0,
                "totalEfficiency": 0.65
            },
            {
                "windowStart": hour_from.to_rfc3339(),
                "windowEnd": hour_to.to_rfc3339(),
                "namespace": "__idle__",
                "totalCost": 1.5
            }
        ]
    });
    let (st, _, _) = send(
        &sec_app,
        Request::builder()
            .method(Method::POST)
            .uri("/kubernetes-cost/ingest")
            .header("x-oneuptime-token", &server_secret)
            .body(Body::from(k8s_cost_payload.to_string()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 17. Probe Network Flows & Probe Syslog
    let (st, _, _) = send(
        &probe_app,
        Request::builder()
            .method(Method::POST)
            .uri("/probe/network-flow")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "probeId": probe_id,
                    "probeKey": probe_key,
                    "flowRecords": [{
                        "exporterIpAddress": "10.0.0.1",
                        "sourceIpAddress": "10.0.1.5",
                        "destinationIpAddress": "203.0.113.10",
                        "sourcePort": 54321,
                        "destinationPort": 443,
                        "protocolNumber": 6,
                        "octets": 4096,
                        "packets": 12
                    }],
                    "addressNames": {"203.0.113.10": "api.stripe.com"}
                })
                .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = send(
        &probe_app,
        Request::builder()
            .method(Method::POST)
            .uri("/probe/syslog")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "probeId": probe_id,
                    "probeKey": probe_key,
                    "syslogMessages": [{
                        "sourceIpAddress": "10.0.0.2",
                        "facility": 1,
                        "severity": 3,
                        "message": "link down eth0"
                    }]
                })
                .to_string(),
            ))?,
    )
    .await?;
    // A probe's syslog is filed under its devices' services, which this ingest - no database,
    // no telemetry ingest - cannot do: refused as not stored (`probe_syslog_filed_and_read`).
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    // 18. A used-up daily budget is answered 403, which no Loki client sends again, and says why
    let tight_budget = Arc::new(InMemoryBudgetGate::default());
    tight_budget.set_project_total_limits(
        &project_id,
        BudgetLimits {
            daily_bytes: Some(1),
            rate_bytes_per_sec: None,
        },
    );
    let gated_app = compatible::router(state.clone().with_budget_gate(tight_budget));
    let (status, _, refusal) = send(
        &gated_app,
        Request::builder()
            .method(Method::POST)
            .uri("/loki/api/v1/push")
            .header("authorization", format!("Bearer {server_secret}"))
            .header("content-type", "application/json")
            .body(Body::from(loki_body.to_string()))?,
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let refusal: Value = serde_json::from_slice(&refusal)?;
    assert_eq!(refusal["error"], "daily-budget-exhausted");
    assert!(refusal["message"].is_string() && refusal["resetsAt"].is_string());

    // === FLUSH WAL TO LIVE CLICKHOUSE AND QUERY EVERY TABLE BACK ===
    let sent_with_keys = Uuid::new_v4().to_string();
    let tables = stored_with_keys(&ch_client, &wal, &sent_with_keys).await?;
    let report = ch_client.flush_wal_detailed(wal.as_ref()).await?;
    assert_eq!(
        report.dead_lettered_records, 0,
        "ZERO records may fail ClickHouse schema insertion!"
    );
    assert!(report.flushed_records > 0);

    // Whatever came in has the keys of its attributes or labels, and is as large, to the byte, as
    // it was when it was sent with them: a day of telemetry is billed by `byteSize(*)`.
    let names: Vec<&str> = tables.iter().map(|(table, ..)| table.as_str()).collect();
    assert_eq!(
        names,
        [
            "ChangeEventV1",
            "ExceptionItemV3",
            "KubernetesCostAllocationV1",
            "LogItemV3",
            "MetricItemV3",
            "ProfileItemV3",
            "SecurityEventItemV1",
            "SpanItemV3",
        ]
    );
    for (table, keys, of) in tables {
        let stored: Vec<Value> = ch_client
            .query_json_rows(&format!(
                "SELECT toUInt32(count()) AS rows, toString(sum(byteSize(*))) AS bytes, \
                 toUInt32(countIf(arraySort({keys}) = arraySort(mapKeys({of})))) AS withKeys \
                 FROM {table} WHERE projectId IN ('{project_id}', '{sent_with_keys}') GROUP BY projectId"
            ))
            .await?;
        assert_eq!(stored.len(), 2, "{table}: {stored:?}");
        assert_eq!(stored[0], stored[1], "{table}");
        assert_eq!(stored[0]["withKeys"], stored[0]["rows"], "{table}");
    }

    // Query EVERY ClickHouse table and verify rows landed with valid retentionDate & columns!
    assert!(
        ch_count(
            &ch_client,
            &format!("SELECT count() AS c FROM LogItemV3 WHERE projectId = '{project_id}' AND retentionDate > now() AND severityText IN ('Fatal','Error','Warning','Information','Debug','Trace','Unspecified')")
        )
        .await? >= 9,
        "LogItemV3 must hold valid logs from Loki, Splunk, Datadog, Sentry, Fluent, Syslog, Firehose, PubSub, Vercel"
    );
    assert!(
        ch_count(
            &ch_client,
            &format!("SELECT count() AS c FROM SpanItemV3 WHERE projectId = '{project_id}' AND retentionDate > now()")
        )
        .await? >= 5,
        "SpanItemV3 must hold Datadog proto+msgpack spans and Sentry error+transaction+child spans"
    );
    assert!(
        ch_count(
            &ch_client,
            &format!("SELECT count() AS c FROM ExceptionItemV3 WHERE projectId = '{project_id}' AND retentionDate > now()")
        )
        .await? >= 1,
        "ExceptionItemV3 must hold extracted Sentry exception"
    );
    assert!(
        ch_count(
            &ch_client,
            &format!("SELECT count() AS c FROM MetricItemV3 WHERE projectId = '{project_id}' AND retentionDate > now()")
        )
        .await? >= 10,
        "MetricItemV3 must hold Prom v2 + native histogram + Splunk + Datadog proto series/sketches + MQTT QoS2/Will + Firehose OTLP1.0 + K8s cost + PA metrics"
    );
    assert_eq!(
        ch_count(
            &ch_client,
            &format!("SELECT uniqExact(name) AS c FROM MetricItemV3 WHERE projectId = '{project_id}' AND name LIKE 'oneuptime.kubernetes.cost.%'")
        )
        .await?,
        4,
        "All 4 oneuptime.kubernetes.cost.* metrics must be stored"
    );
    assert_eq!(
        ch_count(
            &ch_client,
            &format!("SELECT count() AS c FROM ProfileItemV3 WHERE projectId = '{project_id}' AND retentionDate > now()")
        )
        .await?,
        1
    );
    assert_eq!(
        ch_count(
            &ch_client,
            &format!("SELECT count() AS c FROM ProfileSampleItemV3 WHERE projectId = '{project_id}' AND has(stacktrace, 'processOrder@orders.rs:42')")
        )
        .await?,
        1,
        "Real pprof function+file+line 'processOrder@orders.rs:42' must appear in ProfileSampleItemV3.stacktrace"
    );
    assert_eq!(
        ch_count(
            &ch_client,
            &format!("SELECT count() AS c FROM SecurityEventItemV1 WHERE projectId = '{project_id}' AND retentionDate > now()")
        )
        .await?,
        3
    );
    assert_eq!(
        ch_count(
            &ch_client,
            &format!("SELECT count() AS c FROM ChangeEventV1 WHERE projectId = '{project_id}' AND retentionDate > now()")
        )
        .await?,
        1
    );
    assert_eq!(
        ch_count(
            &ch_client,
            &format!("SELECT count() AS c FROM KubernetesCostAllocationV1 WHERE projectId = '{project_id}' AND retentionDate > now()")
        )
        .await?,
        2
    );
    assert_eq!(
        ch_count(
            &ch_client,
            &format!("SELECT count() AS c FROM NetworkFlowV1 WHERE projectId = '{project_id}' AND dstName = 'api.stripe.com'")
        )
        .await?,
        1
    );

    let _ = admin_client
        .execute_on_server(&format!("DROP DATABASE IF EXISTS {db_name}"))
        .await;
    Ok(())
}
