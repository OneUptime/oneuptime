use crate::wave3b_live_clickhouse_protocols::{
    build_datadog_sketch_proto, build_datadog_traces_agent_proto,
};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{TimeDelta, Utc};
use flate2::write::GzEncoder;
use flate2::Compression;
use http_body_util::BodyExt;
use ou_ingest::auth::{IngestSignal, TelemetryKeyPolicy, TelemetryState};
use ou_ingest::compatible;
use ou_ingest::wire::{snappy_compress_block, ProtoWriter};
use ou_telemetry::kept_times::keep_fixed_times;
use serde_json::{json, Value};
use sqlx::Row as _;
use std::io::Write;
use tower::ServiceExt;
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

pub(crate) fn build_prom_write_request(metric: &str, value: f64, ts_ms: i64) -> Vec<u8> {
    let mut lbl1 = ProtoWriter::new();
    lbl1.write_string_field(1, "__name__");
    lbl1.write_string_field(2, metric);

    let mut lbl2 = ProtoWriter::new();
    lbl2.write_string_field(1, "env");
    lbl2.write_string_field(2, "prod");

    let mut samp = ProtoWriter::new();
    samp.write_f64_field(1, value);
    samp.write_varint_field(2, ts_ms as u64);

    let mut ts = ProtoWriter::new();
    ts.write_bytes_field(1, &lbl1.into_bytes());
    ts.write_bytes_field(1, &lbl2.into_bytes());
    ts.write_bytes_field(2, &samp.into_bytes());

    let mut wr = ProtoWriter::new();
    wr.write_bytes_field(1, &ts.into_bytes());
    wr.into_bytes()
}

fn build_loki_push_proto(labels: &str, line: &str, secs: i64, nanos: u32) -> Vec<u8> {
    let mut ts = ProtoWriter::new();
    ts.write_varint_field(1, secs as u64);
    ts.write_varint_field(2, u64::from(nanos));

    let mut entry = ProtoWriter::new();
    entry.write_bytes_field(1, &ts.into_bytes());
    entry.write_string_field(2, line);

    let mut stream = ProtoWriter::new();
    stream.write_string_field(1, labels);
    stream.write_bytes_field(2, &entry.into_bytes());

    let mut req = ProtoWriter::new();
    req.write_bytes_field(1, &stream.into_bytes());
    req.into_bytes()
}

#[tokio::test]
async fn prometheus_remote_write_snappy_raw_and_503_shed() -> TestResult {
    keep_fixed_times();
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "prom-key"));
    let app = compatible::router(state.clone());

    let proto = build_prom_write_request("http_requests_total", 42.5, 1_700_000_000_000);
    let snappy = snappy_compress_block(&proto);

    // 1. Snappy compressed under /telemetry prefix with Bearer auth
    let req = Request::builder()
        .method(Method::POST)
        .uri("/telemetry/prometheus/api/v1/write")
        .header("authorization", "Bearer prom-key")
        .header("content-encoding", "snappy")
        .body(Body::from(snappy.clone()))?;
    let (status, _, _) = send(&app, req).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // 2. Raw protobuf with Basic auth under root prefix
    let basic = format!("Basic {}", BASE64_STD.encode("user:prom-key"));
    let req = Request::builder()
        .method(Method::POST)
        .uri("/prometheus/api/v1/write")
        .header("authorization", &basic)
        .body(Body::from(proto.clone()))?;
    let (status, _, _) = send(&app, req).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // 3. Snappy without Content-Encoding header
    let req = Request::builder()
        .method(Method::POST)
        .uri("/prometheus/api/v1/write")
        .header("x-oneuptime-token", "prom-key")
        .body(Body::from(snappy))?;
    let (status, _, _) = send(&app, req).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let rows = buffer.rows_for_table("MetricItemV3");
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["name"], "http_requests_total");
    assert_eq!(rows[0]["value"], 42.5);
    assert_eq!(rows[0]["attributes"]["env"], "prod");

    // 4. Shedding returns 503 text/plain with Retry-After (not 429!)
    state.shedding.set_shed(IngestSignal::Metrics, Some(7));
    let req = Request::builder()
        .method(Method::POST)
        .uri("/prometheus/api/v1/write")
        .header("authorization", "Bearer prom-key")
        .body(Body::from(proto.clone()))?;
    let (status, hdrs, body) = send(&app, req).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        hdrs.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("7")
    );
    assert!(hdrs
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("text/plain")));
    assert!(!body.is_empty());
    state.shedding.set_shed(IngestSignal::Metrics, None);

    // 5. Malformed protobuf -> 400; Unauthorized -> 401; Buffer backpressure -> 503
    let bad_req = Request::builder()
        .method(Method::POST)
        .uri("/prometheus/api/v1/write")
        .header("authorization", "Bearer prom-key")
        .body(Body::from(vec![0x00, 0xff]))?;
    assert_eq!(send(&app, bad_req).await?.0, StatusCode::BAD_REQUEST);

    let unauth = Request::builder()
        .method(Method::POST)
        .uri("/prometheus/api/v1/write")
        .body(Body::from(proto.clone()))?;
    assert_eq!(send(&app, unauth).await?.0, StatusCode::UNAUTHORIZED);

    buffer.set_backpressure(Some(503));
    let bp_req = Request::builder()
        .method(Method::POST)
        .uri("/prometheus/api/v1/write")
        .header("authorization", "Bearer prom-key")
        .body(Body::from(proto.clone()))?;
    assert_eq!(send(&app, bp_req).await?.0, StatusCode::SERVICE_UNAVAILABLE);
    buffer.set_backpressure(None);

    // Ingestion disabled -> 200 {} (TelemetryIngestionDisabled.middleware parity)
    state.shedding.set_ingestion_disabled(true);
    let dis_req = Request::builder()
        .method(Method::POST)
        .uri("/prometheus/api/v1/write")
        .body(Body::from(proto))?;
    let (dis_status, _, dis_body) = send(&app, dis_req).await?;
    assert_eq!(dis_status, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&dis_body)?, json!({}));
    Ok(())
}

#[tokio::test]
async fn loki_push_json_and_snappy_protobuf() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "loki-key"));
    let app = compatible::router(state.clone());

    // 1. JSON push with Basic auth
    let basic = format!("Basic {}", BASE64_STD.encode("tenant:loki-key"));
    let json_body = json!({
        "streams": [{
            "stream": { "app": "checkout", "level": "error" },
            "values": [["1700000000000000000", "payment declined"]]
        }]
    })
    .to_string();
    let req = Request::builder()
        .method(Method::POST)
        .uri("/loki/api/v1/push")
        .header("authorization", &basic)
        .header("content-type", "application/json")
        .body(Body::from(json_body))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::NO_CONTENT);

    // 2. Protobuf snappy push (no Content-Encoding header, as Promtail/Alloy sends)
    let proto = build_loki_push_proto(
        r#"{app="orders", level="warn"}"#,
        "retry attempt 1",
        1_700_000_001,
        500,
    );
    let snappy_proto = snappy_compress_block(&proto);
    let req = Request::builder()
        .method(Method::POST)
        .uri("/telemetry/loki/api/v1/push")
        .header("authorization", "Bearer loki-key")
        .header("content-type", "application/x-protobuf")
        .body(Body::from(snappy_proto))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::NO_CONTENT);

    let rows = buffer.rows_for_table("LogItemV3");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["body"], "payment declined");
    assert_eq!(rows[0]["severityText"], "Error");
    assert_eq!(rows[1]["body"], "retry attempt 1");
    assert_eq!(rows[1]["attributes"]["app"], "orders");

    // 3. Shed -> 429; bad JSON -> 400
    state.shedding.set_shed(IngestSignal::Logs, Some(4));
    let req = Request::builder()
        .method(Method::POST)
        .uri("/loki/api/v1/push")
        .header("authorization", "Bearer loki-key")
        .body(Body::from("{}"))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::TOO_MANY_REQUESTS);
    state.shedding.set_shed(IngestSignal::Logs, None);

    let bad = Request::builder()
        .method(Method::POST)
        .uri("/loki/api/v1/push")
        .header("authorization", "Bearer loki-key")
        .body(Body::from("{not-json"))?;
    assert_eq!(send(&app, bad).await?.0, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn splunk_hec_events_raw_health_errors_and_shed() -> TestResult {
    keep_fixed_times();
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "splunk-key"));
    let app = compatible::router(state.clone());

    // 1. Health endpoint needs no token
    let (st, _, b) = send(
        &app,
        Request::builder()
            .uri("/services/collector/health")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let hjson: Value = serde_json::from_slice(&b)?;
    assert_eq!(hjson["code"], 17);

    // 2. Key refusals are the ingest guard's, as in Node: not HEC's own
    // "Token is required" or "Invalid token".
    for (auth, message) in [
        (
            None,
            "Missing ingestion token. Send your OneUptime telemetry ingestion key in the x-oneuptime-token header.",
        ),
        (
            Some("Splunk bad-key"),
            "Invalid ingestion token. Send a valid OneUptime telemetry ingestion key in the x-oneuptime-token header.",
        ),
    ] {
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/services/collector/event");
        if let Some(auth) = auth {
            req = req.header("authorization", auth);
        }
        let (st, _, b) = send(&app, req.body(Body::from(r#"{"event":"hi"}"#))?).await?;
        assert_eq!(
            (st, serde_json::from_slice::<Value>(&b)?),
            (StatusCode::UNAUTHORIZED, json!({ "message": message })),
            "{auth:?}"
        );
    }

    // 3. Concatenated JSON log + metric events on /services/collector/event/1.0
    let concat_body = concat!(
        r#"{"time":1700000000.5,"host":"web-1","source":"app","sourcetype":"json","index":"main","event":{"message":"order placed"}}"#,
        r#"{"time":1700000001,"event":"metric","fields":{"metric_name":"cpu.load","_value":0.75,"metric_name:mem.used":512}}"#
    );
    let req = Request::builder()
        .method(Method::POST)
        .uri("/services/collector/event/1.0")
        .header("authorization", "Splunk splunk-key")
        .body(Body::from(concat_body))?;
    let (st, _, b) = send(&app, req).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&b)?["code"], 0);
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 1);
    assert_eq!(buffer.rows_for_table("MetricItemV3").len(), 2);

    // 4. Array events on /services/collector + raw lines on /services/collector/raw
    let req = Request::builder()
        .method(Method::POST)
        .uri("/services/collector")
        .header("authorization", "Bearer splunk-key")
        .body(Body::from(r#"[{"event":"arr-log"}]"#))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::OK);

    let req = Request::builder()
        .method(Method::POST)
        .uri("/services/collector/raw?host=h1&source=s1")
        .header("authorization", "Splunk splunk-key")
        .body(Body::from("raw line 1\n\nraw line 2\n"))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::OK);
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 4);

    // 5. Validation error codes: noData (5), invalidDataFormat (6), eventFieldRequired (12), eventFieldBlank (13)
    for (body_str, expected_code) in [
        ("   ", 5),
        ("[]", 5),
        ("{bad", 6),
        ("[123]", 6),
        (r#"{"host":"a"}"#, 12),
        (r#"{"event":"   "}"#, 13),
        (r#"{"event":null}"#, 13),
        (r#"{"event":{}}"#, 13),
        (r#"{"event":[]}"#, 13),
    ] {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/services/collector/event")
            .header("authorization", "Splunk splunk-key")
            .body(Body::from(body_str))?;
        let (st, _, b) = send(&app, req).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "for body {body_str}");
        assert_eq!(
            serde_json::from_slice::<Value>(&b)?["code"],
            expected_code,
            "for body {body_str}"
        );
    }

    // 6. Shedding -> 503 JSON {"text":"Server is busy","code":9} + Retry-After
    state.shedding.set_shed(IngestSignal::Logs, Some(8));
    state.shedding.set_shed(IngestSignal::Metrics, Some(8));
    let req = Request::builder()
        .method(Method::POST)
        .uri("/services/collector/event")
        .header("authorization", "Splunk splunk-key")
        .body(Body::from(r#"{"event":"hi"}"#))?;
    let (st, hdrs, b) = send(&app, req).await?;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        hdrs.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("8")
    );
    assert_eq!(serde_json::from_slice::<Value>(&b)?["code"], 9);

    let req = Request::builder()
        .method(Method::POST)
        .uri("/services/collector/raw")
        .header("authorization", "Splunk splunk-key")
        .body(Body::from("line"))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::SERVICE_UNAVAILABLE);
    Ok(())
}

/// Docker's splunk logging driver asks with `OPTIONS` whether the collector is there before it
/// starts its container, and starts it only on a `200` (#18640). Its lines are events one after
/// another, gzipped when `splunk-gzip` is set.
#[tokio::test]
async fn a_container_with_dockers_splunk_logging_driver_starts_and_its_lines_are_stored(
) -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "splunk-key"));
    let app = compatible::router(state).layer(axum::middleware::from_fn(|req, next| {
        ou_security::CorsConfig::default().handle(req, next)
    }));

    let asked = Request::builder()
        .method(Method::OPTIONS)
        .uri("/services/collector/event/1.0")
        .body(Body::empty())?;
    assert_eq!(send(&app, asked).await?.0, StatusCode::OK);

    let lines = concat!(
        r#"{"event":{"line":"GET /healthz 200","source":"stdout","tag":"0e94a4d6d5f5"},"time":"1700000000.123456","host":"docker-host-01"}"#,
        r#"{"event":{"line":"connection refused","source":"stderr","tag":"0e94a4d6d5f5"},"time":"1700000001.500000","host":"docker-host-01"}"#
    );
    let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
    gzip.write_all(lines.as_bytes())?;
    let batches = [
        (None, lines.as_bytes().to_vec()),
        (Some("gzip"), gzip.finish()?),
    ];
    for (encoding, body) in batches {
        let mut batch = Request::builder()
            .method(Method::POST)
            .uri("/services/collector/event/1.0")
            .header("authorization", "Splunk splunk-key");
        if let Some(encoding) = encoding {
            batch = batch.header("content-encoding", encoding);
        }
        let (status, _, _) = send(&app, batch.body(Body::from(body))?).await?;
        assert_eq!(status, StatusCode::OK, "{encoding:?}");
    }
    let rows = buffer.rows_for_table("LogItemV3");
    let stored: Vec<&str> = rows.iter().filter_map(|row| row["body"].as_str()).collect();
    assert_eq!(
        stored,
        [
            "GET /healthz 200",
            "connection refused",
            "GET /healthz 200",
            "connection refused"
        ]
    );
    Ok(())
}

/// What senders ask before they send: Vector for the health of Splunk's collector and for Loki's
/// readiness, the Datadog Agent whether its key is valid, which it puts in the query there.
#[tokio::test]
async fn what_senders_ask_before_they_send_is_answered() -> TestResult {
    const KEY: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
    const AGENTS_KEY: &str = "0a1b2c3d4e5f4a6b8c7d9e0f1a2b3c4d";
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", KEY));
    let app = compatible::router(state);

    for (uri, status, says) in [
        (
            "/services/collector/health/1.0".to_string(),
            StatusCode::OK,
            "HEC is healthy",
        ),
        ("/telemetry/ready".to_string(), StatusCode::OK, "ready\n"),
        (
            format!("/telemetry/datadog/api/v1/validate?api_key={AGENTS_KEY}"),
            StatusCode::OK,
            r#"{"valid":true}"#,
        ),
        (
            format!("/datadog/api/v1/validate?api_key={}", "f".repeat(32)),
            StatusCode::UNAUTHORIZED,
            "Invalid ingestion token",
        ),
    ] {
        let asked = Request::builder().uri(&uri).body(Body::empty())?;
        let (found, _, body) = send(&app, asked).await?;
        let body = String::from_utf8(body)?;
        assert_eq!(found, status, "{uri}: {body}");
        assert!(body.contains(says), "{uri}: {body}");
    }

    let raw = Request::builder()
        .method(Method::POST)
        .uri("/services/collector/raw/1.0")
        .header("authorization", format!("Splunk {KEY}"))
        .body(Body::from("one line"))?;
    assert_eq!(send(&app, raw).await?.0, StatusCode::OK);
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 1);
    Ok(())
}

#[tokio::test]
async fn datadog_all_14_endpoints_and_root_dd_api_key_guard() -> TestResult {
    keep_fixed_times();
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "dd-key"));
    let app = compatible::router(state.clone());

    // 1. Root /api/v2/logs WITHOUT DD-API-KEY -> 404 (steps aside)
    let no_dd = Request::builder()
        .method(Method::POST)
        .uri("/api/v2/logs")
        .body(Body::from(r#"[{"message":"ignored"}]"#))?;
    assert_eq!(send(&app, no_dd).await?.0, StatusCode::NOT_FOUND);

    // 2. Root /api/v2/logs WITH DD-API-KEY -> 202 + LogItemV3
    let with_dd = Request::builder()
        .method(Method::POST)
        .uri("/api/v2/logs")
        .header("dd-api-key", "dd-key")
        .body(Body::from(
            r#"[{"message":"dd root log","service":"api","hostname":"h1","ddtags":"env:prod","status":"warn"}]"#,
        ))?;
    assert_eq!(send(&app, with_dd).await?.0, StatusCode::ACCEPTED);

    // 3. /datadog/api/v2/logs gzipped
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(br#"{"message":"dd gzip log"}"#)?;
    let req = Request::builder()
        .method(Method::POST)
        .uri("/telemetry/datadog/api/v2/logs")
        .header("dd-api-key", "dd-key")
        .header("content-encoding", "gzip")
        .body(Body::from(gz.finish()?))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::ACCEPTED);
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 2);

    // 4. Series v1, Series v2, Sketches, Check run
    let req = Request::builder()
        .method(Method::POST)
        .uri("/datadog/api/v1/series")
        .header("dd-api-key", "dd-key")
        .body(Body::from(
            r#"{"series":[{"metric":"cpu.user","points":[[1700000000,12.5]],"tags":["env:prod","bare"],"host":"h1"}]}"#,
        ))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::ACCEPTED);

    let req = Request::builder()
        .method(Method::POST)
        .uri("/datadog/api/v2/series")
        .header("dd-api-key", "dd-key")
        .body(Body::from(
            r#"{"series":[{"metric":"mem.free","points":[{"timestamp":1700000000,"value":99.0}],"tags":["tier:web"]}]}"#,
        ))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::ACCEPTED);

    let req = Request::builder()
        .method(Method::POST)
        .uri("/datadog/api/beta/sketches")
        .header("dd-api-key", "dd-key")
        .body(Body::from(build_datadog_sketch_proto()))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::ACCEPTED);

    let req = Request::builder()
        .method(Method::POST)
        .uri("/datadog/api/v1/check_run")
        .header("dd-api-key", "dd-key")
        .body(Body::from(
            r#"[{"check":"app.ok","status":0,"host_name":"h1","tags":["svc:api"]}]"#,
        ))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::ACCEPTED);
    assert_eq!(buffer.rows_for_table("MetricItemV3").len(), 4);

    // 5. Validate (200 valid; refused by the ingest guard, in its words),
    // intake, metadata, stats
    let (st, _, b) = send(
        &app,
        Request::builder()
            .uri("/datadog/api/v1/validate")
            .header("dd-api-key", "dd-key")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&b)?["valid"], true);

    for (key, status, message) in [
        (
            Some("wrong"),
            StatusCode::UNAUTHORIZED,
            "Invalid ingestion token. Send a valid OneUptime telemetry ingestion key in the x-oneuptime-token header.",
        ),
        (
            None,
            StatusCode::UNAUTHORIZED,
            "Missing ingestion token. Send your OneUptime telemetry ingestion key in the x-oneuptime-token header.",
        ),
    ] {
        let mut req = Request::builder().uri("/datadog/api/v1/validate");
        if let Some(key) = key {
            req = req.header("dd-api-key", key);
        }
        let (st, _, b) = send(&app, req.body(Body::empty())?).await?;
        assert_eq!(
            (st, serde_json::from_slice::<Value>(&b)?),
            (status, json!({ "message": message })),
            "{key:?}"
        );
    }

    for (uri, expected) in [
        ("/datadog/intake", StatusCode::ACCEPTED),
        ("/datadog/api/v1/metadata", StatusCode::ACCEPTED),
        ("/datadog/api/v0.2/stats", StatusCode::OK),
    ] {
        let req = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("dd-api-key", "dd-key")
            .body(Body::from("{}"))?;
        assert_eq!(send(&app, req).await?.0, expected, "for {uri}");
    }

    // 6. Traces: agent v0.2 + tracer PUT/POST v0.3, v0.4, v0.5 (with Basic/Bearer)
    let json_traces = r#"[[{"name":"http.request","service":"api","trace_id":101,"span_id":202,"duration":500000}]]"#;
    // v0.5: a table of texts, and spans of twelve fields that name them by their place in it.
    let v05_traces = [
        &[0x92_u8, 0x93, 0xa0, 0xa3][..],
        b"api",
        &[0xac],
        b"http.request",
        &[
            0x91, 0x91, 0x9c, 1, 2, 2, 101, 0xcc, 202, 0, 0, 0, 0, 0x80, 0x80, 0,
        ],
    ]
    .concat();
    let traces_for = |uri: &str| match uri {
        "/datadog/api/v0.2/traces" => build_datadog_traces_agent_proto(),
        "/datadog/v0.5/traces" => v05_traces.clone(),
        _ => json_traces.as_bytes().to_vec(),
    };
    let basic = format!("Basic {}", BASE64_STD.encode("dd:dd-key"));
    for (method, uri, auth_hdr, auth_val) in [
        (
            Method::POST,
            "/datadog/api/v0.2/traces",
            "dd-api-key",
            "dd-key",
        ),
        (
            Method::PUT,
            "/datadog/v0.3/traces",
            "authorization",
            basic.as_str(),
        ),
        (
            Method::POST,
            "/datadog/v0.3/traces",
            "authorization",
            "Bearer dd-key",
        ),
        (Method::PUT, "/datadog/v0.4/traces", "dd-api-key", "dd-key"),
        (Method::POST, "/datadog/v0.4/traces", "dd-api-key", "dd-key"),
        (Method::PUT, "/datadog/v0.5/traces", "dd-api-key", "dd-key"),
        (Method::POST, "/datadog/v0.5/traces", "dd-api-key", "dd-key"),
    ] {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header(auth_hdr, auth_val)
            .body(Body::from(traces_for(uri)))?;
        // Node's answers: the Agent's 202, v0.3's "OK", and v0.4/v0.5's
        // sampling rates by service.
        let (status, _, answer) = send(&app, req).await?;
        let expected: (StatusCode, &[u8]) = match uri {
            "/datadog/api/v0.2/traces" => (StatusCode::ACCEPTED, b"{}"),
            "/datadog/v0.3/traces" => (StatusCode::OK, b"OK\n"),
            _ => (StatusCode::OK, br#"{"rate_by_service":{}}"#),
        };
        assert_eq!((status, answer.as_slice()), expected, "{uri}");
    }
    assert_eq!(buffer.rows_for_table("SpanItemV3").len(), 7);

    // 7. Shedding paths
    state.shedding.set_shed(IngestSignal::Traces, Some(3));
    let req = Request::builder()
        .method(Method::POST)
        .uri("/datadog/api/v0.2/traces")
        .header("dd-api-key", "dd-key")
        .body(Body::from(build_datadog_traces_agent_proto()))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

#[tokio::test]
async fn sentry_envelope_and_store_allow_browser_key_and_route_signals() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    let mut sentry_key = TelemetryKeyPolicy::browser("k-br", "proj-1", "sentry-pub-key");
    sentry_key.allowed_origins = vec!["https://shop.example".to_string()];
    store.upsert_key(sentry_key);
    let app = compatible::router(state.clone());

    // 1. Envelope via X-Sentry-Auth containing exception + transaction + log message
    let exc_item = r#"{"exception":{"values":[{"type":"TypeError","value":"undefined is not a function"}]},"release":"1.2.3","environment":"prod"}"#;
    let tx_item = r#"{"transaction":"GET /checkout","contexts":{"trace":{"trace_id":"abc","span_id":"def"}},"spans":[{"span_id":"123","op":"db","start_timestamp":1700000000,"timestamp":1700000001},{"op":"no id, no time"}]}"#;
    let msg_item =
        r#"{"message":{"formatted":"user clicked pay"},"level":"warning","platform":"javascript"}"#;
    let envelope = format!(
        "{{\"event_id\":\"9EC79C33-EC99-42AB-8353-589FCB2E04DC\"}}\n{{\"type\":\"event\",\"length\":{}}}\n{}\n{{\"type\":\"transaction\"}}\n{}\n{{\"type\":\"event\"}}\n{}\n",
        exc_item.len(),
        exc_item,
        tx_item,
        msg_item,
    );

    let req = Request::builder()
        .header("origin", "https://shop.example")
        .method(Method::POST)
        .uri("/telemetry/sentry/api/42/envelope")
        .header(
            "x-sentry-auth",
            "Sentry sentry_version=7, sentry_key=sentry-pub-key, sentry_client=sentry.js/8",
        )
        .body(Body::from(envelope))?;
    let (st, _, b) = send(&app, req).await?;
    assert_eq!(st, StatusCode::OK);
    // The id as Node's hexId reads it: hyphens out, lower case.
    assert_eq!(
        serde_json::from_slice::<Value>(&b)?["id"],
        "9ec79c33ec9942ab8353589fcb2e04dc"
    );

    assert_eq!(buffer.rows_for_table("ExceptionItemV3").len(), 1);
    // Error span (with exception event) + transaction root span + child span
    assert_eq!(buffer.rows_for_table("SpanItemV3").len(), 3);
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 1);

    // 2. Store API via `?sentry_key=` query parameter
    let req = Request::builder()
        .header("origin", "https://shop.example")
        .method(Method::POST)
        .uri("/sentry/api/42/store?sentry_key=sentry-pub-key")
        .body(Body::from(
            r#"{"event_id":"fc6d8c0c43fc4630ad850ee518f1b9d0","type":"transaction","transaction":"POST /pay","contexts":{"trace":{"trace_id":"1","span_id":"2"}}}"#,
        ))?;
    let (st, _, b) = send(&app, req).await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&b)?["id"],
        "fc6d8c0c43fc4630ad850ee518f1b9d0"
    );
    assert_eq!(buffer.rows_for_table("SpanItemV3").len(), 4);

    // 3. Bad envelope / bad store JSON / shedding
    let req = Request::builder()
        .header("origin", "https://shop.example")
        .method(Method::POST)
        .uri("/sentry/api/42/envelope?sentry_key=sentry-pub-key")
        .body(Body::from("not-json"))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::BAD_REQUEST);

    let req = Request::builder()
        .header("origin", "https://shop.example")
        .method(Method::POST)
        .uri("/sentry/api/42/store?sentry_key=sentry-pub-key")
        .body(Body::from("not-json"))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::BAD_REQUEST);

    state.shedding.set_shed(IngestSignal::Traces, Some(6));
    state.shedding.set_shed(IngestSignal::Logs, Some(6));
    state.shedding.set_shed(IngestSignal::Profiles, Some(6));
    let req = Request::builder()
        .header("origin", "https://shop.example")
        .method(Method::POST)
        .uri("/sentry/api/42/envelope?sentry_key=sentry-pub-key")
        .body(Body::from("{}\n"))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

#[tokio::test]
async fn compatible_protocols_edge_cases_and_error_paths() -> TestResult {
    keep_fixed_times();
    let (state, store, buf, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server(
        "k-ce",
        "proj-ce",
        "compat-edge-key",
    ));
    let app = compatible::router(state.clone());

    // 1. Prometheus: unknown fields are skipped (a series with no __name__
    //    is refused: remote_write_refuses_what_node_refuses_and_keeps_the_rest)
    let mut name = ProtoWriter::new();
    name.write_string_field(1, "__name__");
    name.write_string_field(2, "edge_metric");
    let mut lbl = ProtoWriter::new();
    lbl.write_string_field(1, "env");
    lbl.write_string_field(2, "staging");
    lbl.write_varint_field(9, 1);
    let mut samp = ProtoWriter::new();
    samp.write_f64_field(1, 7.5);
    samp.write_varint_field(2, 1_700_000_000_000);
    samp.write_varint_field(9, 1);
    let mut ts = ProtoWriter::new();
    ts.write_bytes_field(1, &name.into_bytes());
    ts.write_bytes_field(1, &lbl.into_bytes());
    ts.write_bytes_field(2, &samp.into_bytes());
    ts.write_varint_field(9, 1);
    let mut wr = ProtoWriter::new();
    wr.write_bytes_field(1, &ts.into_bytes());
    wr.write_varint_field(9, 1);
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/prometheus/api/v1/write")
                .header("authorization", "Bearer compat-edge-key")
                .body(Body::from(wr.into_bytes()))?,
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(buf.rows_for_table("MetricItemV3")[0]["name"], "edge_metric");

    // 2. Loki: missing streams array -> 400, severity label, proto unknown fields
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/loki/api/v1/push")
                .header("authorization", "Bearer compat-edge-key")
                .body(Body::from(r#"{"notStreams":[]}"#))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/loki/api/v1/push")
                .header("authorization", "Bearer compat-edge-key")
                .body(Body::from(
                    json!({"streams": [{"stream": {"severity": "WARN"}, "values": [["1700000000000000000", "sev log"]]}]})
                        .to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    // Loki protobuf with unknown fields in Timestamp, Entry, Stream, PushRequest
    let mut ts_p = ProtoWriter::new();
    ts_p.write_varint_field(1, 1_700_000_000);
    ts_p.write_varint_field(9, 1);
    let mut ent_p = ProtoWriter::new();
    ent_p.write_bytes_field(1, &ts_p.into_bytes());
    ent_p.write_string_field(2, "proto unknown skip");
    ent_p.write_varint_field(9, 1);
    let mut st_p = ProtoWriter::new();
    st_p.write_string_field(1, "{app=\"x\"}");
    st_p.write_bytes_field(2, &ent_p.into_bytes());
    st_p.write_varint_field(9, 1);
    let mut pr_p = ProtoWriter::new();
    pr_p.write_bytes_field(1, &st_p.into_bytes());
    pr_p.write_varint_field(9, 1);
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/loki/api/v1/push")
                .header("authorization", "Bearer compat-edge-key")
                .header("content-type", "application/x-protobuf")
                .body(Body::from(pr_p.into_bytes()))?,
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );

    // 3. Splunk: malformed JSON array, numeric/msg/log/object events, raw with host+source, buffer 503
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/services/collector")
                .header("authorization", "Splunk compat-edge-key")
                .body(Body::from("[{bad"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/services/collector")
                .header("authorization", "Splunk compat-edge-key")
                .body(Body::from(
                    json!([
                        {"event": 12345},
                        {"event": {"msg": "from-msg"}},
                        {"event": {"log": "from-log"}},
                        {"event": {"other": 1}}
                    ])
                    .to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/services/collector/raw?host=h1&source=app.log")
                .header("authorization", "Splunk compat-edge-key")
                .body(Body::from("raw line 1\n"))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Splunk buffer 503 for logs, metrics, and raw
    buf.set_backpressure(Some(503));
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/services/collector")
                .header("authorization", "Splunk compat-edge-key")
                .body(Body::from(r#"{"event":"log fail"}"#))?,
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/services/collector")
                .header("authorization", "Splunk compat-edge-key")
                .body(Body::from(
                    r#"{"event":"metric","fields":{"metric_name":"m","_value":1}}"#
                ))?,
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/services/collector/raw")
                .header("authorization", "Splunk compat-edge-key")
                .body(Body::from("line fail"))?,
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    buf.set_backpressure(None);

    // 4. Datadog edge cases: x-oneuptime-token auth, bad JSON, primitive JSON, single check_run,
    //    bare tags without ':', tracerPayloads + spans + traceId/spanId + single-object trace
    for uri in [
        "/datadog/api/v2/logs",
        "/datadog/api/v1/series",
        "/datadog/api/v2/series",
        "/datadog/api/v1/check_run",
    ] {
        assert_eq!(
            send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .header("x-oneuptime-token", "compat-edge-key")
                    .body(Body::from("not-json"))?,
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/datadog/api/v2/logs")
                .header("x-oneuptime-token", "compat-edge-key")
                .body(Body::from("42"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/datadog/api/v1/check_run")
                .header("dd-api-key", "compat-edge-key")
                .body(Body::from(
                    json!({"check": "db", "status": 0, "tags": ["prod", "env:us"]}).to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::ACCEPTED
    );
    // Bodies Datadog's intake cannot read, refused as Node's DatadogIntake
    // refuses them: 400 and Datadog's own {"errors": [...]}.
    for (uri, body, error) in [
        (
            "/datadog/api/v1/check_run",
            "123",
            "The body is not a Datadog check run, nor an array of them.",
        ),
        (
            "/datadog/api/v1/check_run",
            "{nope",
            "The body is not valid JSON.",
        ),
        (
            "/datadog/api/v2/logs",
            "42",
            "The body is JSON, but neither a log nor an array of logs.",
        ),
        (
            "/datadog/api/v2/logs",
            "not json\n42\n",
            "The body is not a JSON log, an array of logs, or NDJSON.",
        ),
    ] {
        let (status, _, answer) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("dd-api-key", "compat-edge-key")
                .body(Body::from(body))?,
        )
        .await?;
        assert_eq!(
            (status, serde_json::from_slice::<Value>(&answer)?),
            (StatusCode::BAD_REQUEST, json!({ "errors": [error] })),
            "{uri} {body}"
        );
    }
    // NDJSON: a log or an array of them a line; a line that is neither is
    // passed over, and a body of white space holds no logs.
    let logs_before = buf.rows_for_table("LogItemV3").len();
    for (body, kept) in [
        (
            "{\"message\":\"a\"}\nnot json\n[{\"message\":\"b\"},{\"message\":\"c\"}]\n",
            3,
        ),
        (" \u{feff}\n\t", 0),
    ] {
        let before = buf.rows_for_table("LogItemV3").len();
        let (status, _, _) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/datadog/api/v2/logs")
                .header("dd-api-key", "compat-edge-key")
                .body(Body::from(body))?,
        )
        .await?;
        assert_eq!(status, StatusCode::ACCEPTED, "{body:?}");
        assert_eq!(
            buf.rows_for_table("LogItemV3").len() - before,
            kept,
            "{body:?}"
        );
    }
    assert_eq!(buf.rows_for_table("LogItemV3").len() - logs_before, 3);
    // The Agent's traces are protobuf and v0.5 is MessagePack: anything else is refused.
    for (uri, body, error) in [
        (
            "/datadog/api/v0.2/traces",
            r#"{"tracerPayloads":[{"spans":[{"traceId":"t1","spanId":"s1","name":"op"}]}]}"#,
            "The body is not a Datadog AgentPayload protobuf.",
        ),
        (
            "/datadog/v0.4/traces",
            r#"{"name":"single-span"}"#,
            "The body is not an array of traces, each an array of spans.",
        ),
        (
            "/datadog/v0.5/traces",
            r#"{"name":"single-span"}"#,
            "The body is not a v0.5 payload: [strings, traces], each span an array of 12 fields.",
        ),
    ] {
        let (status, _, answer) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("dd-api-key", "compat-edge-key")
                .body(Body::from(body))?,
        )
        .await?;
        assert_eq!(
            (status, serde_json::from_slice::<Value>(&answer)?),
            (StatusCode::BAD_REQUEST, json!({ "errors": [error] })),
            "{uri}"
        );
    }

    // 5. Sentry edge cases: x-oneuptime-token fallback, auto event_id, malformed item header,
    //    truncated payload, unknown item type, trailing newline
    let env_unknown = "{}\n{\"type\":\"attachment\",\"length\":4}\n{}\n\n\n";
    let (st_s, _, b_s) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/sentry/api/1/envelope")
            .header("x-oneuptime-token", "compat-edge-key")
            .body(Body::from(env_unknown))?,
    )
    .await?;
    assert_eq!(st_s, StatusCode::OK);
    // No event id and no event (an attachment only): Node answers {}.
    assert_eq!(serde_json::from_slice::<Value>(&b_s)?, json!({}));

    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/sentry/api/1/envelope")
                .header("x-oneuptime-token", "compat-edge-key")
                .body(Body::from("{}\nnot-json-hdr\n"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/sentry/api/1/envelope")
                .header("x-oneuptime-token", "compat-edge-key")
                .body(Body::from("{}\n{\"type\":\"event\",\"length\":999}\nabc"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/sentry/api/1/store")
                .header("x-oneuptime-token", "compat-edge-key")
                .body(Body::from(json!({"message": "auto-id"}).to_string()))?,
        )
        .await?
        .0,
        StatusCode::OK
    );

    // 5b. Datadog unauthorized metadata/stats & shedding on logs/v1/v2
    for uri in ["/datadog/intake", "/datadog/api/v0.2/stats"] {
        assert_eq!(
            send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .body(Body::from("{}"))?,
            )
            .await?
            .0,
            StatusCode::UNAUTHORIZED
        );
    }
    state.shedding.set_shed(IngestSignal::Logs, Some(5));
    state.shedding.set_shed(IngestSignal::Metrics, Some(5));
    for uri in [
        "/datadog/api/v2/logs",
        "/datadog/api/v1/series",
        "/datadog/api/v2/series",
    ] {
        assert_eq!(
            send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .header("dd-api-key", "compat-edge-key")
                    .body(Body::from("{}"))?,
            )
            .await?
            .0,
            StatusCode::TOO_MANY_REQUESTS
        );
    }
    state.shedding.set_shed(IngestSignal::Logs, None);
    state.shedding.set_shed(IngestSignal::Metrics, None);

    // 6. Ingestion disabled fast-path across every compatible endpoint (`200 {}`)
    state.shedding.set_ingestion_disabled(true);
    for uri in [
        "/prometheus/api/v1/write",
        "/loki/api/v1/push",
        "/services/collector",
        "/services/collector/raw",
        "/datadog/api/v2/logs",
        "/datadog/api/v1/series",
        "/datadog/api/v2/series",
        "/datadog/api/beta/sketches",
        "/datadog/api/v1/check_run",
        "/datadog/api/v0.2/traces",
        "/sentry/api/1/envelope",
        "/sentry/api/1/store",
    ] {
        let (st, _, b) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .body(Body::from("{}"))?,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "ingestion disabled on {uri}");
        assert_eq!(
            serde_json::from_slice::<Value>(&b)?,
            json!({}),
            "ingestion disabled body on {uri}"
        );
    }

    Ok(())
}

/// The status and `message` of `method uri` sent with `headers` and `body`.
async fn answer(
    app: &axum::Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> Result<(StatusCode, Option<String>), Box<dyn std::error::Error>> {
    let mut req = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let (status, _, bytes) = send(app, req.body(body.into())?).await?;
    let message = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|v| v["message"].as_str().map(ToString::to_string));
    Ok((status, message))
}

#[tokio::test]
async fn compatible_endpoints_read_the_ingestion_key_where_node_does() -> TestResult {
    keep_fixed_times();
    // Node: CompatibleIngestCredential.ts. Keys are UUIDs; Sentry's DSN
    // parser and the Datadog Agent only take one as its 32 hex digits.
    const KEY: &str = "8c5d1b2e-4f6a-4b7c-9d8e-1f2a3b4c5d6e";
    const UNDASHED: &str = "8C5D1B2E4F6A4B7C9D8E1F2A3B4C5D6E";
    const WRONG: &str = "00000000000000000000000000000000";
    let (state, store, _, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", KEY));
    let app = compatible::router(state);
    let missing = Some(
        "Missing ingestion token. Send your OneUptime telemetry ingestion key in the x-oneuptime-token header."
            .to_string(),
    );
    let invalid = Some(
        "Invalid ingestion token. Send a valid OneUptime telemetry ingestion key in the x-oneuptime-token header."
            .to_string(),
    );

    // Sentry: X-Sentry-Auth, else ?sentry_key=; OneUptime's header wins.
    let store_event = r#"{"event_id":"e1","message":"m"}"#;
    let sentry_cases = [
        (
            "",
            vec![(
                "x-sentry-auth",
                format!("Sentry sentry_version=7, sentry_key={UNDASHED}"),
            )],
            StatusCode::OK,
        ),
        (
            "",
            vec![(
                "x-sentry-auth",
                format!("SENTRY  sentry_version=7, Sentry_Key = {KEY} ,x=y"),
            )],
            StatusCode::OK,
        ),
        (
            "?sentry_key=",
            vec![(
                "x-sentry-auth",
                "Sentry sentry_version=7, sentry_client".to_string(),
            )],
            StatusCode::OK,
        ),
        (
            "?sentry_key=",
            vec![("x-sentry-auth", format!("sentry_key=, sentry_key={WRONG}"))],
            StatusCode::OK,
        ),
        (
            "",
            vec![
                ("x-sentry-auth", format!("sentry_key={WRONG}")),
                ("x-oneuptime-token", KEY.to_string()),
            ],
            StatusCode::OK,
        ),
        (
            "",
            vec![("x-sentry-auth", format!("Sentry_key={KEY}"))],
            StatusCode::OK,
        ),
        (
            "",
            vec![("x-sentry-auth", "Sentry".to_string())],
            StatusCode::UNAUTHORIZED,
        ),
    ];
    for (query, headers, expected) in sentry_cases {
        let uri = if query.is_empty() {
            "/sentry/api/42/store".to_string()
        } else {
            format!("/sentry/api/42/store{query}{UNDASHED}")
        };
        let headers: Vec<(&str, &str)> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
        let (status, _) = answer(&app, Method::POST, &uri, &headers, store_event).await?;
        assert_eq!(status, expected, "{uri} {headers:?}");
    }

    // Datadog: DD-API-KEY, or any of OneUptime's three headers; the tracer
    // routes also read Basic and Bearer, the others do not.
    let logs = r#"[{"message":"m"}]"#;
    for headers in [
        vec![("dd-api-key", UNDASHED)],
        vec![("x-oneuptime-service-token", KEY)],
        vec![("x-oneuptime-ingestion-key", UNDASHED)],
        vec![("x-oneuptime-token", "  "), ("dd-api-key", KEY)],
    ] {
        let (status, _) =
            answer(&app, Method::POST, "/datadog/api/v2/logs", &headers, logs).await?;
        assert_eq!(status, StatusCode::ACCEPTED, "{headers:?}");
    }
    let bearer = format!("Bearer {KEY}");
    let (status, message) = answer(
        &app,
        Method::POST,
        "/datadog/api/v2/logs",
        &[("authorization", &bearer)],
        logs,
    )
    .await?;
    assert_eq!(
        (status, message),
        (StatusCode::UNAUTHORIZED, missing.clone())
    );
    let (status, _) = answer(
        &app,
        Method::PUT,
        "/datadog/v0.4/traces",
        &[
            ("authorization", &bearer),
            ("content-type", "application/json"),
        ],
        "[]",
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    // Loki and Prometheus: Basic reads the password, or the username when
    // there is no password or only the username is a key; base64 is read as
    // Node's Buffer reads it.
    let loki = r#"{"streams":[{"stream":{"a":"b"},"values":[["1700000000000000000","line"]]}]}"#;
    let mut garbled = vec![0xfb_u8, 0xff];
    garbled.extend_from_slice(format!(":{KEY}").as_bytes());
    let url_safe = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&garbled);
    assert!(url_safe.contains('-') && url_safe.contains('_'));
    let loki_cases = [
        (
            format!("Basic {}", BASE64_STD.encode(KEY)),
            StatusCode::NO_CONTENT,
            None,
        ),
        (
            format!("Basic {}", BASE64_STD.encode(format!("{KEY}:not-a-key"))),
            StatusCode::NO_CONTENT,
            None,
        ),
        (
            format!("basic\t{}", BASE64_STD.encode(format!("12345:{UNDASHED}"))),
            StatusCode::NO_CONTENT,
            None,
        ),
        (
            format!("Basic {}.{}Q=junk", &url_safe[..20], &url_safe[20..]),
            StatusCode::NO_CONTENT,
            None,
        ),
        (
            format!("Basic {}", BASE64_STD.encode("user:   ")),
            StatusCode::UNAUTHORIZED,
            missing.clone(),
        ),
        (
            "Basic".to_string(),
            StatusCode::UNAUTHORIZED,
            missing.clone(),
        ),
        (
            format!("Bearer {}", "k".repeat(257)),
            StatusCode::UNAUTHORIZED,
            missing.clone(),
        ),
        (
            format!("Bearer {}", "k".repeat(256)),
            StatusCode::UNAUTHORIZED,
            invalid.clone(),
        ),
    ];
    for (authorization, expected, expected_message) in loki_cases {
        let (status, message) = answer(
            &app,
            Method::POST,
            "/loki/api/v1/push",
            &[
                ("authorization", &authorization),
                ("content-type", "application/json"),
            ],
            loki,
        )
        .await?;
        assert_eq!(status, expected, "{authorization}");
        if expected_message.is_some() {
            assert_eq!(message, expected_message, "{authorization}");
        }
    }
    let proto = build_prom_write_request("up", 1.0, 1_700_000_000_000);
    let (status, _) = answer(
        &app,
        Method::POST,
        "/prometheus/api/v1/write",
        &[("authorization", &format!("bearer \t {UNDASHED}"))],
        proto,
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Splunk HEC: Splunk, Basic or Bearer.
    for authorization in [
        format!("Splunk {UNDASHED}"),
        format!("Basic {}", BASE64_STD.encode(format!("x:{KEY}"))),
        bearer.clone(),
    ] {
        let (status, _) = answer(
            &app,
            Method::POST,
            "/services/collector/event",
            &[("authorization", &authorization)],
            r#"{"event":"x"}"#,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{authorization}");
    }
    Ok(())
}

/// A remote write 1.0 `TimeSeries` with these labels and (value, ms) samples.
fn prom_series(labels: &[(&str, &str)], samples: &[(f64, i64)]) -> Vec<u8> {
    let mut ts = ProtoWriter::new();
    for (name, value) in labels {
        let mut label = ProtoWriter::new();
        label.write_string_field(1, name);
        label.write_string_field(2, value);
        ts.write_bytes_field(1, &label.into_bytes());
    }
    for (value, ms) in samples {
        let mut sample = ProtoWriter::new();
        sample.write_f64_field(1, *value);
        sample.write_varint_field(2, *ms as u64);
        ts.write_bytes_field(2, &sample.into_bytes());
    }
    ts.into_bytes()
}

fn prom_request(series: &[Vec<u8>]) -> Vec<u8> {
    let mut wr = ProtoWriter::new();
    for ts in series {
        wr.write_bytes_field(1, ts);
    }
    wr.into_bytes()
}

#[tokio::test]
async fn remote_write_refuses_what_node_refuses_and_keeps_the_rest() -> TestResult {
    keep_fixed_times();
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "prom-key"));
    let app = compatible::router(state);
    let t = 1_700_000_000_000;
    let body = prom_request(&[
        // Kept: a value, and a NaN staleness marker (accepted, not stored);
        // the negative timestamp is refused; a label with no value is no
        // attribute.
        prom_series(
            &[("__name__", "up"), ("job", "api"), ("empty", "")],
            &[(1.0, t), (f64::NAN, t + 1000), (2.0, -1)],
        ),
        // A label with a value and no name: the whole series is refused.
        prom_series(&[("", "x"), ("__name__", "b")], &[(1.0, t), (2.0, t)]),
        // The first __name__ names the series: here, nothing.
        prom_series(
            &[("", ""), ("__name__", ""), ("__name__", "c")],
            &[(1.0, t)],
        ),
        prom_series(&[("job", "api")], &[(1.0, t), (2.0, t), (3.0, t)]),
        prom_series(&[("__name__", "e"), ("", "")], &[(5.0, -7)]),
    ]);
    let req = Request::builder()
        .method(Method::POST)
        .uri("/prometheus/api/v1/write")
        .header("authorization", "Bearer prom-key")
        .body(Body::from(body))?;
    let (status, headers, text) = send(&app, req).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        headers.get("content-type").and_then(|v| v.to_str().ok()),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(
        String::from_utf8(text)?,
        "Refused 2 samples with a negative timestamp; 2 samples of series with a label \
         that has no name, or a label reference outside the symbols; 4 samples of series \
         with no metric name (__name__). The rest of the request (2 samples and 0 native \
         histograms) was accepted."
    );
    let user_attrs = |v: &Value| -> Value {
        let map = v
            .as_object()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|(k, _)| {
                !k.starts_with("resource.")
                    && !k.starts_with("scope.")
                    && !k.starts_with("oneuptime.")
            })
            .collect();
        Value::Object(map)
    };
    let rows = buffer.rows_for_table("MetricItemV3");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], "up");
    assert_eq!(rows[0]["value"], 1.0);
    assert_eq!(user_attrs(&rows[0]["attributes"]), json!({"job": "api"}));

    let req = Request::builder()
        .method(Method::POST)
        .uri("/prometheus/api/v1/write")
        .header("authorization", "Bearer prom-key")
        .body(Body::from(prom_request(&[prom_series(
            &[("__name__", "late")],
            &[(1.0, -1000)],
        )])))?;
    let (status, _, text) = send(&app, req).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        String::from_utf8(text)?,
        "Refused 1 sample with a negative timestamp. The rest of the request (0 samples \
         and 0 native histograms) was accepted."
    );
    assert_eq!(buffer.rows_for_table("MetricItemV3").len(), 1);
    Ok(())
}

/// One series of remote write 2.0, `up` of the job `api`.
fn prom_v2_request(samples: &[(f64, i64)]) -> Vec<u8> {
    let mut series = ProtoWriter::new();
    series.write_bytes_field(1, &[1, 2, 3, 4]);
    for (value, ms) in samples {
        let mut sample = ProtoWriter::new();
        sample.write_f64_field(1, *value);
        sample.write_varint_field(2, *ms as u64);
        series.write_bytes_field(2, &sample.into_bytes());
    }
    let mut request = ProtoWriter::new();
    for symbol in ["", "__name__", "up", "job", "api"] {
        request.write_string_field(4, symbol);
    }
    request.write_bytes_field(5, &series.into_bytes());
    request.into_bytes()
}

/// Stored as of its arrival, a sample of years ago would be a value of now, on which monitors act.
/// So it is refused, which its sender logs. One that a clock dates that was never set is of now.
#[tokio::test]
async fn remote_write_refuses_samples_of_an_older_history_and_keeps_the_rest() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "prom-key"));
    let app = compatible::router(state);
    let now = Utc::now();
    let of_days_ago = |days: i64| {
        let time = now - TimeDelta::days(days);
        (days as f64, time.timestamp_millis())
    };
    let body = prom_v2_request(&[0, 399, 401, 3_649, 3_651].map(of_days_ago));
    let request = || {
        Request::builder()
            .method(Method::POST)
            .uri("/prometheus/api/v1/write")
            .header("authorization", "Bearer prom-key")
            .header(
                "content-type",
                "application/x-protobuf;proto=io.prometheus.write.v2.Request",
            )
            .body(Body::from(body.clone()))
    };
    let (status, headers, text) = send(&app, request()?).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        String::from_utf8(text)?,
        "Refused 2 samples of more than 400 days ago. The rest of the request (3 samples and 0 \
         native histograms) was accepted."
    );
    let written = headers.get("x-prometheus-remote-write-samples-written");
    assert_eq!(written.and_then(|count| count.to_str().ok()), Some("3"));
    let rows = buffer.rows_for_table("MetricItemV3");
    let values: Vec<Option<f64>> = rows.iter().map(|row| row["value"].as_f64()).collect();
    assert_eq!(values, [Some(0.0), Some(399.0), Some(3_651.0)]);
    let time = rows[2]["time"].as_str().unwrap_or_default();
    assert!(
        time >= now.format("%Y-%m-%d").to_string().as_str(),
        "{time}"
    );

    // Who runs the server lets an older history in.
    keep_fixed_times();
    assert_eq!(send(&app, request()?).await?.0, StatusCode::NO_CONTENT);
    assert_eq!(buffer.rows_for_table("MetricItemV3").len(), 3 + 5);
    Ok(())
}

/// A sender of remote write 2.0 reads in the specification's headers how much was written, and
/// takes an answer without them for nothing. One that sends another message is told what is read.
#[tokio::test]
async fn remote_write_answers_as_its_specification_asks() -> TestResult {
    keep_fixed_times();
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "prom-key"));
    let app = compatible::router(state);
    let t = 1_700_000_000_000;
    let v1 = prom_request(&[prom_series(&[("__name__", "up")], &[(1.0, t)])]);
    let v2 = "application/x-protobuf;proto=io.prometheus.write.v2.Request";
    let reads = "application/x-protobuf;proto=prometheus.WriteRequest, \
                 application/x-protobuf;proto=io.prometheus.write.v2.Request";
    let none = ["", "", ""];
    for (content_type, coding, body, status, written, accepted) in [
        (
            v2,
            "",
            prom_v2_request(&[(1.0, t), (2.0, t)]),
            204,
            ["2", "0", "0"],
            ["", ""],
        ),
        (
            v2,
            "",
            prom_v2_request(&[(1.0, t), (2.0, -1)]),
            400,
            ["1", "0", "0"],
            ["", ""],
        ),
        (
            "application/x-protobuf",
            "",
            v1.clone(),
            204,
            none,
            ["", ""],
        ),
        (
            "application/x-protobuf;proto=prometheus.WriteRequest",
            "",
            v1.clone(),
            204,
            none,
            ["", ""],
        ),
        (
            "application/x-protobuf;proto=foo.Bar",
            "",
            v1.clone(),
            415,
            none,
            [reads, "snappy"],
        ),
        (
            "application/x-protobuf",
            "lz4",
            v1,
            415,
            none,
            [reads, "snappy"],
        ),
    ] {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/prometheus/api/v1/write")
            .header("authorization", "Bearer prom-key")
            .header("content-type", content_type)
            .header("content-encoding", coding)
            .body(Body::from(body))?;
        let (answered, headers, _) = send(&app, request).await?;
        let said = |name: &str| {
            let value = headers.get(name).and_then(|value| value.to_str().ok());
            value.unwrap_or("").to_string()
        };
        let counts = ["samples", "histograms", "exemplars"]
            .map(|what| said(&format!("x-prometheus-remote-write-{what}-written")));
        assert_eq!(
            (
                answered.as_u16(),
                counts,
                [said("accept"), said("accept-encoding")]
            ),
            (
                status,
                written.map(str::to_string),
                accepted.map(str::to_string)
            ),
            "{content_type} {coding}"
        );
    }
    assert_eq!(buffer.rows_for_table("MetricItemV3").len(), 5);
    Ok(())
}

#[tokio::test]
async fn loki_pushes_are_read_as_node_reads_them() -> TestResult {
    keep_fixed_times();
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "loki-key"));
    let app = compatible::router(state);
    let push = |content_type: &str, body: Vec<u8>| {
        Request::builder()
            .method(Method::POST)
            .uri("/loki/api/v1/push")
            .header("authorization", "Bearer loki-key")
            .header("content-type", content_type)
            .body(Body::from(body))
    };

    // Node's LokiPush.parseJson: label values that are numbers or booleans
    // are kept as JavaScript writes them; an entry is an array whose second
    // element is its line; nanoseconds are text or a positive number.
    let body = json!({"streams": [
        {
            "stream": {"app": "web", "code": 200, "ratio": 1.0, "tiny": 1e-7,
                       "big": 1e21, "ok": true, "none": null, "obj": {},
                       "zero": 0, "neg": -2.5, "quarter": 0.25, "small": 1.5e-7},
            "values": [
                ["1700000000000000000", "text time"],
                [1_700_000_000_000_000_000_u64, "number time"],
                ["0", "zero"],
                ["-5", "signed"],
                ["17e17", "not digits"],
                [0.5, "below one"],
                [null, "null"],
                ["1700000000000000000"],
                ["1700000000000000000", 42],
                "not an array"
            ]
        },
        {"values": [["1700000000000000001", "no labels"]]},
        {"stream": {"a": "b"}},
        {"stream": "not an object", "values": "not an array"}
    ]});
    let (status, _, _) = send(&app, push("application/json", serde_json::to_vec(&body)?)?).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let rows = buffer.rows_for_table("LogItemV3");
    let lines: Vec<&str> = rows.iter().filter_map(|r| r["body"].as_str()).collect();
    assert_eq!(
        lines,
        [
            "text time",
            "number time",
            "zero",
            "signed",
            "not digits",
            "below one",
            "null",
            "no labels"
        ]
    );
    let user_attrs = |v: &Value| -> Value {
        let map = v
            .as_object()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|(k, _)| {
                !k.starts_with("resource.")
                    && !k.starts_with("scope.")
                    && !k.starts_with("oneuptime.")
            })
            .collect();
        Value::Object(map)
    };
    assert_eq!(
        user_attrs(&rows[0]["attributes"]),
        json!({"app": "web", "code": "200", "ratio": "1", "tiny": "1e-7", "big": "1e+21", "ok": "true",
               "zero": "0", "neg": "-2.5", "quarter": "0.25", "small": "1.5e-7"})
    );
    assert_eq!(user_attrs(&rows[7]["attributes"]), json!({}));
    assert_eq!(
        (
            rows[0]["timeUnixNano"].as_u64(),
            rows[1]["timeUnixNano"].as_u64()
        ),
        (
            Some(1_700_000_000_000_000_000),
            Some(1_700_000_000_000_000_000)
        )
    );
    assert_eq!(rows[5]["timeUnixNano"], rows[5]["observedTimeUnixNano"]);
    assert_eq!(rows[7]["timeUnixNano"], 1_700_000_000_000_000_001_u64);
    for row in &rows[2..5] {
        // No time: the time the push was read, which is the observed time.
        assert_eq!(
            row["timeUnixNano"], row["observedTimeUnixNano"],
            "{}",
            row["body"]
        );
    }
    assert_eq!(rows[6]["timeUnixNano"], rows[6]["observedTimeUnixNano"]);

    // Protobuf: no seconds is no time, and nanoseconds stop at the second.
    let pushed = [
        build_loki_push_proto("{app=\"p\"}", "no seconds", 0, 5),
        build_loki_push_proto("{app=\"p\"}", "late nanos", 1_700_000_000, 2_000_000_000),
    ];
    for proto in pushed {
        let (status, _, _) = send(&app, push("application/x-protobuf", proto)?).await?;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    let rows = buffer.rows_for_table("LogItemV3");
    assert_eq!(rows[8]["body"], "no seconds");
    assert_eq!(rows[8]["timeUnixNano"], rows[8]["observedTimeUnixNano"]);
    assert_eq!(rows[9]["timeUnixNano"], 1_700_000_000_999_999_999_u64);

    // What cannot be read is answered in plain text, in Node's words.
    for (content_type, body, said) in [
        (
            "application/json",
            b"nope".to_vec(),
            "The body is not valid JSON.",
        ),
        (
            "application/json",
            br#"{"notStreams":[]}"#.to_vec(),
            r#"The body has no "streams" array. Send {"streams": [{"stream": {...}, "values": [["<unix ns>", "<line>"]]}]}."#,
        ),
        (
            "application/x-protobuf",
            vec![0x0a, 0xff],
            "The body is not a snappy-compressed logproto.PushRequest.",
        ),
    ] {
        let (status, headers, text) = send(&app, push(content_type, body)?).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            headers.get("content-type").and_then(|v| v.to_str().ok()),
            Some("text/plain; charset=utf-8")
        );
        assert_eq!(String::from_utf8(text)?, said);
    }
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 10);
    Ok(())
}

#[tokio::test]
async fn loki_label_sets_are_read_as_node_reads_them() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "loki-key"));
    let app = compatible::router(state);
    let push = |body: Vec<u8>| {
        Request::builder()
            .method(Method::POST)
            .uri("/loki/api/v1/push")
            .header("authorization", "Bearer loki-key")
            .header("content-type", "application/x-protobuf")
            .body(Body::from(body))
    };
    let t = 1_700_000_000;

    // Node's LokiPush.parseLabelSet: quotes of three kinds, Go's escapes
    // outside backticks, commas and "=" inside values, spaces anywhere.
    let sets = [
        concat!(
            "{app=\"web\", msg=\"a, b=c\", single='it\\'s', raw=`C:\\path\\n`, ",
            "esc=\"\\x41\\u00e9\\U0001F600\\\"\\\\\\n\\t\\r\\a\\b\\f\\v\", sur=\"\\uD800\", ",
            "e.f:g = \"h\" , }"
        ),
        "level=\"warn\"",
        "",
        "{ }",
        "\u{feff} {a=\"b\"} \u{2028}",
    ];
    let mut body = Vec::new();
    for (i, set) in sets.iter().enumerate() {
        body.extend(build_loki_push_proto(set, &format!("line {i}"), t, 0));
    }
    let (status, _, _) = send(&app, push(body)?).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let rows = buffer.rows_for_table("LogItemV3");
    assert_eq!(rows.len(), 5);
    let user_attrs = |v: &Value| -> Value {
        let map = v
            .as_object()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|(k, _)| {
                !k.starts_with("resource.")
                    && !k.starts_with("scope.")
                    && !k.starts_with("oneuptime.")
            })
            .collect();
        Value::Object(map)
    };
    assert_eq!(
        user_attrs(&rows[0]["attributes"]),
        json!({
            "app": "web", "msg": "a, b=c", "single": "it's", "raw": "C:\\path\\n",
            "esc": "A\u{e9}\u{1F600}\"\\\n\t\r\u{7}\u{8}\u{c}\u{b}", "sur": "\u{fffd}", "e.f:g": "h"
        })
    );
    assert_eq!(user_attrs(&rows[1]["attributes"]), json!({"level": "warn"}));
    assert_eq!(rows[1]["severityText"], "Warning");
    assert_eq!(
        (
            user_attrs(&rows[2]["attributes"]),
            user_attrs(&rows[3]["attributes"])
        ),
        (json!({}), json!({}))
    );
    assert_eq!(user_attrs(&rows[4]["attributes"]), json!({"a": "b"}));

    // A set that is not one refuses the whole push, in plain text.
    let long = format!("{{a=\"{}", "x".repeat(300));
    let malformed = [
        "{a=\"b\"",
        "{=\"b\"}",
        "{a \"b\"}",
        "{a=b}",
        "{a=\"b}",
        "{a=\"\\q\"}",
        "{a=\"b\" c=\"d\"}",
        "a=\"\\u12",
        "{a=\"\\x4g\"}",
        "{a=\"\\x+4\"}",
        "{a=\"\\U00110000\"}",
        long.as_str(),
    ];
    for set in malformed {
        let mut body = build_loki_push_proto("{ok=\"1\"}", "kept?", t, 0);
        body.extend(build_loki_push_proto(set, "refused", t, 0));
        let (status, headers, text) = send(&app, push(body)?).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{set}");
        assert_eq!(
            headers.get("content-type").and_then(|v| v.to_str().ok()),
            Some("text/plain; charset=utf-8")
        );
        let shown: String = set.chars().take(200).collect();
        assert_eq!(
            String::from_utf8(text)?,
            format!("The stream's labels are not a valid label set: {shown}")
        );
    }
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 5);
    Ok(())
}

#[tokio::test]
async fn splunk_metric_events_are_read_as_node_reads_them() -> TestResult {
    keep_fixed_times();
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "hec-key"));
    let app = compatible::router(state);
    // Node's SplunkHec.measurementsOf / readMetricValue: names trimmed and
    // blank ones passed over; values are numbers or numeric text.
    let long = format!("1{}", "0".repeat(70));
    let events = [
        json!({"event": "metric", "time": 1_700_000_000, "fields": {"metric_name": " cpu.user ", "_value": "42.5"}}),
        json!({"event": "metric", "fields": {"metric_name": "  ", "_value": 1}}),
        json!({"event": "metric", "fields": {"metric_name": "no.value"}}),
        json!({"event": "metric", "fields": {"metric_name": "text.value", "_value": "high"}}),
        json!({"event": "metric", "fields": {
            "metric_name:mem.free": "1e3", "metric_name: ": 5, "metric_name:nan": "NaN",
            "metric_name:inf": "+Inf", "metric_name:huge": "1e999", "metric_name:long": long,
            "metric_name:disk": 7, "metric_name:obj": {}, "metric_name:dot": ".", "metric_name:exp": "1e"
        }}),
        json!({"event": "metric"}),
        json!({"event": "metric", "fields": "not an object"}),
        json!({"event": "metric", "fields": {"metric_name": "neg", "_value": " -.5E+1 "}}),
    ];
    let body: String = events.iter().map(Value::to_string).collect();
    let req = Request::builder()
        .method(Method::POST)
        .uri("/services/collector/event")
        .header("authorization", "Splunk hec-key")
        .body(Body::from(body))?;
    let (status, _, bytes) = send(&app, req).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?,
        json!({"text": "Success", "code": 0})
    );
    let rows = buffer.rows_for_table("MetricItemV3");
    let mut points: Vec<(String, f64)> = rows
        .iter()
        .filter_map(|r| Some((r["name"].as_str()?.to_string(), r["value"].as_f64()?)))
        .collect();
    points.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        points,
        [
            ("cpu.user".to_string(), 42.5),
            ("disk".to_string(), 7.0),
            ("mem.free".to_string(), 1000.0),
            ("neg".to_string(), -5.0),
        ]
    );
    assert!(buffer.rows_for_table("LogItemV3").is_empty());
    Ok(())
}

#[tokio::test]
async fn datadog_series_are_read_as_node_reads_them() -> TestResult {
    keep_fixed_times();
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "dd-key"));
    let app = compatible::router(state);
    let post = |uri: &str, body: String| {
        Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("dd-api-key", "dd-key")
            .body(Body::from(body))
    };
    let v1 = json!({"series": [
        {
            "metric": " cpu.user ", "host": "h1",
            "tags": ["env:prod", "env:prod", "env:dev", "bare", "bare", ":x", " team : core ", ""],
            "points": [
                [1_700_000_000, "12.5"], [0, 1], [null, 2], ["1700000000123", "3"],
                [1_700_000_000.5, 4], ["1700000000123456", 10], ["abc", 5], [-1, 6], ["0", 7], ["5.", 8],
                ["12345678901234567890", 9], [1_700_000_000, null], [1_700_000_000, "NaN"],
                [1_700_000_000, true], "not a pair", [1_700_000_000]
            ]
        },
        {"metric": "  ", "points": [[1_700_000_000, 1]]},
        {"points": [[1_700_000_000, 1]]},
        "not a series",
        {"metric": "str.tags", "tags": "a:1,b,a:2", "points": [[1_700_000_000, 1]]}
    ]});
    let (status, _, bytes) = send(&app, post("/datadog/api/v1/series", v1.to_string())?).await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?,
        json!({"status": "ok"})
    );
    let mut rows = buffer.rows_for_table("MetricItemV3");
    // Each series keeps its order; which of the two comes first says nothing.
    rows.sort_by_key(|row| row["name"].to_string());
    let points: Vec<(&str, f64)> = rows
        .iter()
        .filter_map(|r| Some((r["name"].as_str()?, r["value"].as_f64()?)))
        .collect();
    assert_eq!(
        points,
        [
            ("cpu.user", 12.5),
            ("cpu.user", 1.0),
            ("cpu.user", 2.0),
            ("cpu.user", 3.0),
            ("cpu.user", 4.0),
            ("cpu.user", 10.0),
            ("str.tags", 1.0)
        ]
    );
    let user_attrs = |v: &Value| -> Value {
        let map = v
            .as_object()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|(k, _)| {
                !k.starts_with("resource.")
                    && !k.starts_with("scope.")
                    && !k.starts_with("oneuptime.")
            })
            .collect();
        Value::Object(map)
    };
    // Sixteen digits are microseconds (ClickHouse DateTime64 format).
    assert_eq!(rows[5]["time"], "2023-11-14 22:13:20.123456");
    let at = "2023-11-14 22:13:20.000000";
    assert_eq!(rows[0]["time"], at);
    assert_eq!(rows[3]["time"], "2023-11-14 22:13:20.123000");
    assert_eq!(rows[4]["time"], "2023-11-14 22:13:20.500000");
    for row in &rows[1..3] {
        let naive = chrono::NaiveDateTime::parse_from_str(
            row["time"].as_str().unwrap_or(""),
            "%Y-%m-%d %H:%M:%S%.f",
        )?;
        assert!(
            (chrono::Utc::now() - naive.and_utc()).num_seconds().abs() < 60,
            "{row}"
        );
    }
    assert_eq!(
        user_attrs(&rows[0]["attributes"]),
        json!({"env": "prod,dev", "team": "core", "datadog.tags": "bare,:x"})
    );
    let from = |row: &Value| {
        ["host.name", "deployment.environment.name"]
            .map(|name| row["attributes"][format!("resource.{name}")].clone())
    };
    assert_eq!(from(&rows[0]), [json!("h1"), json!("prod")]);
    assert_eq!(
        user_attrs(&rows[6]["attributes"]),
        json!({"a": "1,2", "datadog.tags": "b"})
    );

    let v2 = json!({"series": [{
        "metric": "mem.free",
        "resources": [{"type": "device", "name": "sda"}, {"type": "HOST", "name": " h2 "}, {"type": "host", "name": "h3"}, "x"],
        "tags": ["tier:web"],
        "points": [
            {"timestamp": 1_700_000_000, "value": 99},
            {"value": "1.5"},
            {"timestamp": "1700000000000000000", "value": 2},
            {"timestamp": [1], "value": 3},
            "not a point"
        ]
    }]});
    let (status, _, bytes) = send(&app, post("/datadog/api/v2/series", v2.to_string())?).await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?,
        json!({"errors": []})
    );
    let rows = buffer.rows_for_table("MetricItemV3");
    let v2_rows = &rows[7..];
    let values: Vec<f64> = v2_rows.iter().filter_map(|r| r["value"].as_f64()).collect();
    assert_eq!(values, [99.0, 1.5, 2.0]);
    assert_eq!(
        (v2_rows[0]["time"].as_str(), v2_rows[2]["time"].as_str()),
        (Some(at), Some(at))
    );
    assert_eq!(
        user_attrs(&v2_rows[0]["attributes"]),
        json!({"device": "sda", "tier": "web"})
    );
    assert_eq!(from(&v2_rows[0]), [json!("h2"), Value::Null]);

    // A bare array of series is read too; anything else is refused as Node
    // refuses it, with {"errors": [...]}.
    let (status, _, _) = send(
        &app,
        post(
            "/datadog/api/v1/series",
            r#"[{"metric":"bare","points":[[1700000000,1]]}]"#.to_string(),
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(buffer.rows_for_table("MetricItemV3").len(), 11);
    let not_series = r#"The body is not a Datadog series payload ({"series": [...]})."#;
    for (uri, body, said) in [
        (
            "/datadog/api/v1/series",
            "nope",
            "The body is not valid JSON.",
        ),
        ("/datadog/api/v1/series", r#"{"other":1}"#, not_series),
        ("/datadog/api/v2/series", "42", not_series),
        ("/datadog/api/v2/series", r#"{"series":{}}"#, not_series),
    ] {
        let (status, _, bytes) = send(&app, post(uri, body.to_string())?).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes)?,
            json!({"errors": [said]})
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_datadog_trace_without_spans_is_answered_and_stores_nothing() -> TestResult {
    // An array of one empty trace, in the MessagePack tracers send.
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "dd-key"));
    let app = compatible::router(state);
    let req = Request::builder()
        .method(Method::PUT)
        .uri("/datadog/v0.4/traces")
        .header("dd-api-key", "dd-key")
        .header("content-type", "application/msgpack")
        .body(Body::from(vec![0x91_u8, 0x90]))?;
    let (status, _, answer) = send(&app, req).await?;
    assert_eq!(
        (status, answer.as_slice()),
        (StatusCode::OK, &br#"{"rate_by_service":{}}"#[..])
    );
    assert!(buffer.rows_for_table("SpanItemV3").is_empty());
    Ok(())
}

#[tokio::test]
async fn datadog_sketches_are_read_as_protobuf() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "dd-key"));
    let app = compatible::router(state);

    // A sketch without a name is none; what is no protobuf is refused.
    let refusal = r#"{"errors":["The body is not a Datadog SketchPayload protobuf."]}"#;
    for (body, expected) in [
        (vec![0x0a_u8, 0x00], (StatusCode::ACCEPTED, "{}")),
        (
            br#"{"sketches":[{"metric":"req.latency","avg":42.0}]}"#.to_vec(),
            (StatusCode::BAD_REQUEST, refusal),
        ),
    ] {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/datadog/api/beta/sketches")
            .header("dd-api-key", "dd-key")
            .body(Body::from(body))?;
        let (status, _, answer) = send(&app, req).await?;
        assert_eq!((status, String::from_utf8(answer)?.as_str()), expected);
    }
    assert!(buffer.rows_for_table("MetricItemV3").is_empty());
    Ok(())
}

#[tokio::test]
async fn sentry_items_that_are_not_json_objects_are_passed_over() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server(
        "k1",
        "proj-1",
        "8c5d1b2e-4f6a-4b7c-9d8e-1f2a3b4c5d6e",
    ));
    let app = compatible::router(state);

    // A Sentry item whose payload is not a JSON object is passed over, as
    // Node counts it malformed and goes on; the envelope is answered.
    let envelope = "{\"event_id\":\"ev-1\"}\n{\"type\":\"event\"}\nnot json\n{\"type\":\"event\",\"length\":3}\n[1]\n";
    let req = Request::builder()
        .method(Method::POST)
        .uri("/sentry/api/1/envelope")
        .header(
            "x-sentry-auth",
            "client=x, sentry_key=8c5d1b2e4f6a4b7c9d8e1f2a3b4c5d6e",
        )
        .body(Body::from(envelope))?;
    let (status, _, answer) = send(&app, req).await?;
    assert_eq!(status, StatusCode::OK);
    // "ev-1" is no event id (not hex), and no event was read: Node answers {}.
    assert_eq!(serde_json::from_slice::<Value>(&answer)?, json!({}));
    for table in ["ExceptionItemV3", "SpanItemV3", "LogItemV3"] {
        assert!(buffer.rows_for_table(table).is_empty(), "{table}");
    }
    Ok(())
}

#[tokio::test]
async fn sentry_answers_with_the_event_id_node_gives() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "sentry-key"));
    let app = compatible::router(state);
    let post = |path: &str, body: String| {
        Request::builder()
            .method(Method::POST)
            .uri(format!("/sentry/api/1/{path}?sentry_key=sentry-key"))
            .body(Body::from(body))
    };
    let id_of = |bytes: &[u8]| -> Result<Value, serde_json::Error> {
        serde_json::from_slice::<Value>(bytes).map(|v| v["id"].clone())
    };
    let is_new_id = |id: &Value| {
        id.as_str().is_some_and(|id| {
            id.len() == 32
                && id.bytes().all(|b| b.is_ascii_hexdigit())
                && id.bytes().any(|b| b != b'0')
        })
    };

    // Node's OtlpJson.hexId: up to 32 hex digits, hyphens out, lower case,
    // padded; all zeros or anything else is no id. With no envelope id the
    // first event's own id answers, else a new one.
    let cases = [
        (
            "{}",
            r#"{"event_id":"ABC","message":"m"}"#,
            Some("00000000000000000000000000000abc"),
        ),
        (
            r#"{"event_id":"111111111111111111111111111111111"}"#,
            r#"{"event_id":"22222222-2222-2222-2222-222222222222","message":"m"}"#,
            Some("22222222222222222222222222222222"),
        ),
        (
            r#"{"event_id":"00000000-0000-0000-0000-000000000000"}"#,
            r#"{"message":"m"}"#,
            None,
        ),
        (
            r#"{"event_id":42}"#,
            r#"{"event_id":"xyz","message":"m"}"#,
            None,
        ),
    ];
    for (header, event, expected) in cases {
        let (status, _, bytes) = send(
            &app,
            post(
                "envelope",
                format!("{header}\n{{\"type\":\"event\"}}\n{event}\n"),
            )?,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let id = id_of(&bytes)?;
        match expected {
            Some(expected) => assert_eq!(id, expected, "{header} {event}"),
            None => assert!(is_new_id(&id), "{header} {event}: {id}"),
        }
    }
    // A transaction's id answers too.
    let (_, _, bytes) = send(
        &app,
        post(
            "envelope",
            "{}\n{\"type\":\"transaction\"}\n{\"event_id\":\"FF\",\"transaction\":\"t\"}\n"
                .to_string(),
        )?,
    )
    .await?;
    assert_eq!(id_of(&bytes)?, "000000000000000000000000000000ff");

    // The store endpoint: an object's id or a new one; a body that is not a
    // JSON object is refused as Node's translator refuses it, in Sentry's
    // own {"detail"}, and nothing is kept.
    let (_, _, bytes) = send(&app, post("store", r#"{"message":"m"}"#.to_string())?).await?;
    assert!(is_new_id(&id_of(&bytes)?));
    let logs_before = buffer.rows_for_table("LogItemV3").len();
    for body in ["[1]", "42", "{not json"] {
        let (status, _, bytes) = send(&app, post("store", body.to_string())?).await?;
        assert_eq!(
            (status, serde_json::from_slice::<Value>(&bytes)?),
            (
                StatusCode::BAD_REQUEST,
                json!({ "detail": "The body is not a JSON event." })
            ),
            "{body}"
        );
    }
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), logs_before);

    // An envelope it cannot read, refused in Node's words.
    for (envelope, detail) in [
        (
            "[]\n{\"type\":\"event\"}\n{}\n",
            "The envelope header (its first line) is not a JSON object.",
        ),
        (
            "{}\n{\"type\":\"event\"}\n{}\n[1]\n{}\n",
            "The header of item 2 is not a JSON object.",
        ),
        (
            "{}\n{\"type\":\"event\",\"length\":99}\n{}\n",
            "Item 1 says it is 99 bytes long, past the end of the envelope.",
        ),
    ] {
        let (status, _, bytes) = send(&app, post("envelope", envelope.to_string())?).await?;
        assert_eq!(
            (status, serde_json::from_slice::<Value>(&bytes)?),
            (StatusCode::BAD_REQUEST, json!({ "detail": detail })),
            "{envelope}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn sentry_envelope_and_store_materialize_and_update_telemetry_exception_in_pg() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4().to_string();
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1::uuid, NOW(), NOW(), 1, 'Sentry Exception Project', $2)"#,
    )
    .bind(&project_id)
    .bind(format!("sentry-exc-{}", &project_id[..8]))
    .execute(&mut *conn)
    .await?;
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    drop(conn);

    let (mut state, store, buffer, _, _) = TelemetryState::in_memory();
    state.pg_pool = Some(pool.clone());
    store.upsert_key(TelemetryKeyPolicy::server(
        "k-sentry-pg",
        &project_id,
        "sentry-pg-secret",
    ));
    let app = compatible::router(state);

    // 1. Ingest a Sentry envelope containing an exception -> materializes PG TelemetryException.
    let envelope = concat!(
        "{\"event_id\":\"9EC79C33-EC99-42AB-8353-589FCB2E04DC\"}\n",
        "{\"type\":\"event\"}\n",
        "{\"exception\":{\"values\":[{\"type\":\"TypeError\",\"value\":\"Cannot read property foo\",\"stacktrace\":{\"frames\":[{\"function\":\"checkout\",\"filename\":\"/app/src/pay.ts\",\"lineno\":42,\"colno\":9}]}}]},\"release\":\"shop@1.0.0\",\"environment\":\"production\"}\n"
    );
    let (status, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/sentry/api/1/envelope")
            .header(
                "x-sentry-auth",
                "Sentry sentry_version=7, sentry_key=sentry-pg-secret",
            )
            .body(Body::from(envelope))?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    let row = sqlx::query(
        r#"SELECT "fingerprint", "exceptionType", "message", "occuranceCount",
                  "firstSeenInRelease", "lastSeenInRelease", "environment", "primaryEntityId"::text AS eid
           FROM "TelemetryException"
           WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    let fp: String = row.try_get("fingerprint")?;
    let exc_type: Option<String> = row.try_get("exceptionType")?;
    let exc_msg: Option<String> = row.try_get("message")?;
    let count: i32 = row.try_get("occuranceCount")?;
    let first_rel: Option<String> = row.try_get("firstSeenInRelease")?;
    let env: Option<String> = row.try_get("environment")?;
    let eid: String = row.try_get("eid")?;
    assert!(!fp.is_empty());
    assert_eq!(exc_type.as_deref(), Some("TypeError"));
    assert_eq!(exc_msg.as_deref(), Some("Cannot read property foo"));
    assert_eq!(count, 1);
    assert_eq!(first_rel.as_deref(), Some("shop@1.0.0"));
    assert_eq!(env.as_deref(), Some("production"));
    assert_ne!(
        eid, project_id,
        "service shop should resolve to a Service row"
    );

    let ch_excs = buffer.rows_for_table("ExceptionItemV3");
    assert_eq!(ch_excs.len(), 1);
    assert_eq!(ch_excs[0]["fingerprint"], fp);

    // 2. Send the same exception again via `/store` in a newer release -> increments occuranceCount & lastSeenInRelease.
    let store_body = r#"{"event_id":"fc6d8c0c43fc4630ad850ee518f1b9d0","exception":{"values":[{"type":"TypeError","value":"Cannot read property foo","stacktrace":{"frames":[{"function":"checkout","filename":"/app/src/pay.ts","lineno":42,"colno":9}]}}]},"release":"shop@1.0.1","environment":"production"}"#;
    let (status2, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/sentry/api/1/store?sentry_key=sentry-pg-secret")
            .body(Body::from(store_body))?,
    )
    .await?;
    assert_eq!(status2, StatusCode::OK);

    let row2 = sqlx::query(
        r#"SELECT "occuranceCount", "lastSeenInRelease"
           FROM "TelemetryException"
           WHERE "projectId" = $1::uuid AND "fingerprint" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(&project_id)
    .bind(&fp)
    .fetch_one(&pool)
    .await?;
    let count2: i32 = row2.try_get("occuranceCount")?;
    let last_rel2: Option<String> = row2.try_get("lastSeenInRelease")?;
    assert_eq!(count2, 2);
    assert_eq!(last_rel2.as_deref(), Some("shop@1.0.1"));
    Ok(())
}

/// A compatible route reads its body only once its caller's key is accepted (Node's
/// `RequestBodyAfterAuthentication`): with no key, a key nobody holds or a key switched off, the
/// request is refused in the guard's words while its body - here larger than any route takes - is
/// still unread, and Datadog's root `/api/v2/logs` without `DD-API-KEY` is not found; with the
/// project's key the route reads the body, and refuses it as too large.
#[tokio::test]
async fn a_compatible_route_reads_no_body_before_its_key_is_accepted() -> TestResult {
    let (state, store, _, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k-open", "proj-1", "open-key"));
    let mut off = TelemetryKeyPolicy::server("k-off", "proj-1", "off-key");
    off.enabled = false;
    store.upsert_key(off);
    let app = compatible::router(state);
    // More than the 64 MiB a compatible route reads: read, it is refused as too large.
    let oversized = bytes::Bytes::from(vec![b'x'; 65 * 1024 * 1024]);
    let sentry_auth = |key: &str| format!("Sentry sentry_version=7, sentry_key={key}");
    let basic = |key: &str| format!("Basic {}", BASE64_STD.encode(format!("user:{key}")));
    let routes: Vec<(&str, Credential)> = vec![
        (
            "/loki/api/v1/push",
            Box::new(move |key| ("authorization".into(), format!("Bearer {key}"))),
        ),
        (
            "/telemetry/prometheus/api/v1/write",
            Box::new(move |key| ("authorization".into(), basic(key))),
        ),
        (
            "/services/collector/event",
            Box::new(move |key| ("authorization".into(), format!("Splunk {key}"))),
        ),
        (
            "/datadog/api/v2/logs",
            Box::new(move |key| ("dd-api-key".into(), key.to_string())),
        ),
        (
            "/api/v2/logs",
            Box::new(move |key| ("dd-api-key".into(), key.to_string())),
        ),
        (
            "/datadog/v0.4/traces",
            Box::new(move |key| ("authorization".into(), format!("Bearer {key}"))),
        ),
        (
            "/sentry/api/7/envelope",
            Box::new(move |key| ("x-sentry-auth".into(), sentry_auth(key))),
        ),
    ];
    for (path, credential) in &routes {
        let cases: [(Option<&str>, StatusCode, &str); 4] = [
            (None, StatusCode::UNAUTHORIZED, MISSING),
            (
                Some("nobody-holds-this-key"),
                StatusCode::UNAUTHORIZED,
                INVALID,
            ),
            (Some("off-key"), StatusCode::UNPROCESSABLE_ENTITY, DISABLED),
            (Some("open-key"), StatusCode::PAYLOAD_TOO_LARGE, ""),
        ];
        for (key, status, message) in cases {
            let mut req = Request::builder().method(Method::POST).uri(*path);
            if let Some(key) = key {
                let (name, value) = credential(key);
                req = req.header(name, value);
            }
            let resp = app
                .clone()
                .oneshot(req.body(Body::from(oversized.clone()))?)
                .await?;
            let got = resp.status();
            let body = resp.into_body().collect().await?.to_bytes();
            // Datadog's root route is Datadog's only with its key header.
            let (status, message) = if *path == "/api/v2/logs" && key.is_none() {
                (StatusCode::NOT_FOUND, "")
            } else {
                (status, message)
            };
            assert_eq!(
                got,
                status,
                "{path} {key:?}: {}",
                String::from_utf8_lossy(&body)
            );
            if !message.is_empty() {
                let answer: Value = serde_json::from_slice(&body)?;
                assert_eq!(answer["message"], message, "{path} {key:?}");
            }
        }
    }
    Ok(())
}

const MISSING: &str = ou_telemetry::auth::MISSING_INGESTION_TOKEN_MESSAGE;
const INVALID: &str = ou_telemetry::auth::INVALID_INGESTION_TOKEN_MESSAGE;
const DISABLED: &str = ou_telemetry::auth::DISABLED_INGESTION_KEY_MESSAGE;

/// How a route's client sends a key: the header it names and its value.
type Credential = Box<dyn Fn(&str) -> (String, String)>;

#[tokio::test]
async fn sentry_live_pg_without_otlp_covers_traces_logs_pinned_service_and_splunk_edges(
) -> TestResult {
    let (_logged, _guard) = crate::logged::Logged::start();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", version, name, slug)
           VALUES ($1, NOW(), NOW(), 1, 'SentryEdge', $2)"#,
    )
    .bind(project_id)
    .bind(format!("sentry-edge-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let (mut state, store, buffer, _, _) = TelemetryState::in_memory();
    state.pg_pool = Some(pool.clone());
    let mut pinned = TelemetryKeyPolicy::server("k-sp", project_id.to_string(), "sp-key");
    pinned.pinned_service_name = Some("checkout-api".to_string());
    store.upsert_key(pinned);
    let app = compatible::router(state.clone());

    // Sentry envelope with a transaction (spans -> traces branch), an exception event,
    // AND a plain message event (-> logs branch in write_sentry_decoded).
    let envelope = concat!(
        "{\"event_id\":\"aa11bb22cc33dd44ee55ff6677889900\",\"sent_at\":\"2026-03-01T12:00:00Z\"}\n",
        "{\"type\":\"transaction\"}\n",
        "{\"event_id\":\"aa11bb22cc33dd44ee55ff6677889900\",\"type\":\"transaction\",\"transaction\":\"POST /pay\",\"start_timestamp\":1772366400.0,\"timestamp\":1772366400.2,\"contexts\":{\"trace\":{\"trace_id\":\"0af7651916cd43dd8448eb211c80319c\",\"span_id\":\"b7ad6b7169203331\",\"op\":\"http.server\"}},\"spans\":[{\"trace_id\":\"0af7651916cd43dd8448eb211c80319c\",\"span_id\":\"00f067aa0ba902b7\",\"parent_span_id\":\"b7ad6b7169203331\",\"op\":\"db.sql\",\"description\":\"SELECT 1\",\"start_timestamp\":1772366400.05,\"timestamp\":1772366400.1}]}\n",
        "{\"type\":\"event\"}\n",
        "{\"event_id\":\"bb11bb22cc33dd44ee55ff6677889900\",\"level\":\"error\",\"message\":\"card declined\",\"exception\":{\"values\":[{\"type\":\"PaymentError\",\"value\":\"Card declined\",\"stacktrace\":{\"frames\":[{\"function\":\"charge\",\"filename\":\"/app/pay.rs\",\"lineno\":10}]}}]}}\n",
        "{\"type\":\"event\"}\n",
        "{\"event_id\":\"cc11bb22cc33dd44ee55ff6677889900\",\"level\":\"warning\",\"message\":\"plain sentry log message\"}\n"
    );
    let (status, _, body) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/sentry/api/1/envelope")
            .header(
                "x-sentry-auth",
                "Sentry sentry_version=7, sentry_key=sp-key",
            )
            .body(Body::from(envelope))?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert!(!buffer.rows_for_table("SpanItemV3").is_empty());
    assert!(!buffer.rows_for_table("LogItemV3").is_empty());
    assert!(!buffer.rows_for_table("ExceptionItemV3").is_empty());

    // Also exercise Sentry when BOTH `pg_pool` AND an in-memory `otlp_service` (pg_pool=None)
    // are wired, AND when `TelemetryException` PG upsert fails (via BEFORE INSERT trigger -> logs warning, returns 200).
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION fail_te_write() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'forced telemetry exception write error'; END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trig_fail_te_write
           BEFORE INSERT OR UPDATE ON "TelemetryException"
           FOR EACH ROW EXECUTE FUNCTION fail_te_write()"#,
    )
    .execute(&pool)
    .await?;
    struct StubSentrySvcStore;
    #[async_trait::async_trait]
    impl ou_telemetry::service_resolution::TelemetryServiceStore for StubSentrySvcStore {
        async fn find_service(
            &self,
            _project_id: &str,
            _service_name: &str,
        ) -> Result<
            Option<ou_telemetry::service_resolution::ServiceResolution>,
            ou_telemetry::service_resolution::ServiceResolutionError,
        > {
            Ok(Some(ou_telemetry::service_resolution::ServiceResolution {
                service_id: "00000000-0000-0000-0000-0000000000bb".to_string(),
                retain_telemetry_data_for_days: Some(15),
                telemetry_retention_config: None,
            }))
        }
        async fn create_service(
            &self,
            project_id: &str,
            service_name: &str,
        ) -> Result<
            ou_telemetry::service_resolution::ServiceResolution,
            ou_telemetry::service_resolution::ServiceResolutionError,
        > {
            Ok(self
                .find_service(project_id, service_name)
                .await?
                .unwrap_or(ou_telemetry::service_resolution::ServiceResolution {
                    service_id: "00000000-0000-0000-0000-0000000000bb".to_string(),
                    retain_telemetry_data_for_days: Some(15),
                    telemetry_retention_config: None,
                }))
        }
    }
    let dir = tempfile::tempdir()?;
    let wal = std::sync::Arc::new(ou_telemetry::wal_writer::WalBatchWriter::open(
        ou_telemetry::wal_writer::WalBatcherConfig::new(ou_db_ch::WalConfig::new(
            dir.path().to_path_buf(),
        )),
    )?);
    let otlp = std::sync::Arc::new(ou_telemetry::otlp_http::OtlpIngestService {
        switch: std::sync::Arc::new(ou_telemetry::auth::TelemetryIngestionSwitch::new(false)),
        key_lookup: std::sync::Arc::new(ou_telemetry::auth::InMemoryKeyStore::default()),
        rpm_limiter: std::sync::Arc::new(ou_telemetry::auth::InMemoryRpmLimiter::new()),
        shedder: std::sync::Arc::new(ou_telemetry::auth::InMemoryQueueShedder::new()),
        budget_gate: std::sync::Arc::new(ou_telemetry::auth::InMemoryBudgetGate::new()),
        scrub_store: std::sync::Arc::new(ou_telemetry::pipelines::InMemoryScrubRuleStore::new()),
        pipeline_config: std::sync::Arc::new(
            ou_telemetry::otlp_http::InMemoryPipelineConfigProvider::new(),
        ),
        wal_writer: wal,
        encryption_secret: "sentry-sec".to_string(),
        max_wire_bytes: 16 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: std::sync::Arc::new(
            ou_telemetry::service_resolution::TelemetryServiceResolver::new(
                std::sync::Arc::new(StubSentrySvcStore),
                std::sync::Arc::new(ou_cache::LocalCacheBackend::new(64)),
            ),
        ),
    });
    let state_with_otlp = state.clone().with_otlp_service(otlp);
    let app_with_otlp = compatible::router(state_with_otlp);
    let (st_otlp, _, _) = send(
        &app_with_otlp,
        Request::builder()
            .method(Method::POST)
            .uri("/sentry/api/1/envelope")
            .header(
                "x-sentry-auth",
                "Sentry sentry_version=7, sentry_key=sp-key",
            )
            .header("x-oneuptime-service-name", "override-svc")
            .body(Body::from(envelope))?,
    )
    .await?;
    assert_eq!(st_otlp, StatusCode::OK);
    sqlx::query(r#"DROP TRIGGER trig_fail_te_write ON "TelemetryException""#)
        .execute(&pool)
        .await?;

    // Splunk: malformed JSON -> 400; empty body -> 400; ingestion disabled -> 200!
    let (st_spl_bad, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/services/collector/event")
            .header("authorization", "Splunk sp-key")
            .body(Body::from("{not-json"))?,
    )
    .await?;
    assert_eq!(st_spl_bad, StatusCode::BAD_REQUEST);

    state.shedding.set_ingestion_disabled(true);
    let (st_spl_off, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/services/collector/event")
            .header("authorization", "Splunk sp-key")
            .body(Body::from(r#"{"event":"hi"}"#))?,
    )
    .await?;
    assert_eq!(st_spl_off, StatusCode::OK);
    let (st_sen_off, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/sentry/api/1/envelope")
            .header(
                "x-sentry-auth",
                "Sentry sentry_version=7, sentry_key=sp-key",
            )
            .body(Body::from(envelope))?,
    )
    .await?;
    assert_eq!(st_sen_off, StatusCode::OK);
    Ok(())
}

/// `A4-T4-14`: Sentry envelope `span` (single v1 + batched v2 `items[]`), `profile` (v1
/// correlated with transaction even when ordered before it), and `profile_chunk` (v2)
/// items translate into OTLP spans and profiles and persist to `SpanItemV3` / `ProfileItemV3`.
#[tokio::test]
async fn a4_t4_14_sentry_envelope_translates_span_profile_and_profile_chunk_items() -> TestResult {
    let (_logged, _guard) = crate::logged::Logged::start();
    let project_id = Uuid::new_v4().to_string();
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server(
        "k-sentry-a4",
        &project_id,
        "sentry-a4-key",
    ));
    let app = compatible::router(state);

    let trace_id = "11223344556677889900aabbccddeeff";
    let root_span_id = "1122334455667788";
    let child_span_id = "aabbccdd11223344";
    let tx_event_id = "abcdef0123456789abcdef0123456789";

    // Build an envelope where:
    // 1. v1 `profile` appears BEFORE its matching `transaction` (deferred correlation!)
    // 2. `transaction` provides `(trace_id, span_id)` for `tx_event_id`
    // 3. standalone v1 `span` item
    // 4. batched v2 `span` item (`{"items": [...]}`)
    // 5. v2 `profile_chunk` item with Python platform frames and timestamps
    let v1_profile = json!({
        "platform": "node",
        "timestamp": "2026-03-01T12:00:00Z",
        "transaction": {
            "id": tx_event_id,
            "name": "GET /checkout"
        },
        "profile": {
            "frames": [
                { "function": "handleCheckout", "filename": "checkout.ts", "lineno": 42 },
                { "function": "chargeCard", "filename": "pay.ts", "lineno": 19 }
            ],
            "stacks": [[0, 1]],
            "samples": [
                { "stack_id": 0, "thread_id": "0", "elapsed_since_start_ns": "1000000" },
                { "stack_id": 0, "thread_id": "0", "elapsed_since_start_ns": "11000000" }
            ]
        }
    });
    let tx_item = json!({
        "event_id": tx_event_id,
        "type": "transaction",
        "transaction": "GET /checkout",
        "start_timestamp": 1_772_366_400.0,
        "timestamp": 1_772_366_400.5,
        "contexts": {
            "trace": {
                "trace_id": trace_id,
                "span_id": root_span_id,
                "op": "http.server"
            }
        }
    });
    let single_span = json!({
        "trace_id": trace_id,
        "span_id": child_span_id,
        "parent_span_id": root_span_id,
        "op": "db.query",
        "description": "SELECT * FROM orders",
        "status": "ok",
        "start_timestamp": 1_772_366_400.1,
        "timestamp": 1_772_366_400.25,
        "data": { "db.system": "postgresql" }
    });
    let batched_spans = json!({
        "items": [
            {
                "trace_id": trace_id,
                "span_id": "9988776655443322",
                "parent_span_id": root_span_id,
                "name": "GET cart:42",
                "status": "error",
                "is_segment": false,
                "start_timestamp": 1_772_366_400.26,
                "end_timestamp": 1_772_366_400.30,
                "attributes": { "sentry.op": { "type": "string", "value": "cache.get" } }
            }
        ]
    });
    let profile_chunk = json!({
        "platform": "python",
        "profiler_id": "prof-chunk-1",
        "chunk_id": "chunk-1",
        "profile": {
            "frames": [
                { "function": "compute_tax", "filename": "tax.py", "lineno": 77 }
            ],
            "stacks": [[0]],
            "samples": [
                { "stack_id": 0, "thread_id": "t1", "timestamp": 1_772_366_400.10 },
                { "stack_id": 0, "thread_id": "t1", "timestamp": 1_772_366_400.12 }
            ]
        }
    });

    let envelope = format!(
        "{{\"event_id\":\"{tx_event_id}\",\"sent_at\":\"2026-03-01T12:00:01Z\"}}\n\
         {{\"type\":\"profile\"}}\n{v1_profile}\n\
         {{\"type\":\"transaction\"}}\n{tx_item}\n\
         {{\"type\":\"span\"}}\n{single_span}\n\
         {{\"type\":\"span\"}}\n{batched_spans}\n\
         {{\"type\":\"profile_chunk\"}}\n{profile_chunk}\n"
    );

    let (status, _, body) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/sentry/api/1/envelope")
            .header(
                "x-sentry-auth",
                "Sentry sentry_version=7, sentry_key=sentry-a4-key",
            )
            .body(Body::from(envelope))?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    // Verify spans: 1 transaction root + 1 standalone v1 span + 1 batched v2 span = 3 spans!
    let span_rows = buffer.rows_for_table("SpanItemV3");
    assert_eq!(
        span_rows.len(),
        3,
        "expected tx + single span + batched span, got: {span_rows:?}"
    );
    let span_ids: Vec<&str> = span_rows
        .iter()
        .filter_map(|r| r.get("spanId").and_then(Value::as_str))
        .collect();
    assert!(span_ids.contains(&root_span_id), "{span_ids:?}");
    assert!(span_ids.contains(&child_span_id), "{span_ids:?}");
    assert!(span_ids.contains(&"9988776655443322"), "{span_ids:?}");
    let err_span = span_rows
        .iter()
        .find(|r| r.get("spanId").and_then(Value::as_str) == Some("9988776655443322"))
        .ok_or("batched error span")?;
    assert_eq!(err_span["statusCode"], json!(2));

    // Verify profiles: both v1 `profile` AND v2 `profile_chunk` persisted to `ProfileItemV3` & `ProfileSampleItemV3`!
    let profile_headers = buffer.rows_for_table("ProfileItemV3");
    assert!(
        profile_headers.len() >= 2,
        "expected v1 profile + v2 profile_chunk headers, got: {profile_headers:?}"
    );
    let profile_rows = buffer.rows_for_table("ProfileSampleItemV3");
    assert!(
        profile_rows.len() >= 2,
        "expected v1 profile + v2 profile_chunk samples, got: {profile_rows:?}"
    );
    let v1_row = profile_rows
        .iter()
        .find(|r| {
            r.get("stacktrace")
                .and_then(Value::as_array)
                .is_some_and(|st| {
                    st.iter()
                        .any(|f| f.as_str().unwrap_or("").contains("handleCheckout"))
                })
        })
        .ok_or("v1 profile sample row")?;
    assert_eq!(
        v1_row["traceId"],
        json!(trace_id),
        "v1 profile appearing before transaction must still correlate traceId: {v1_row}"
    );
    assert_eq!(
        v1_row["spanId"],
        json!(root_span_id),
        "v1 profile appearing before transaction must still correlate spanId: {v1_row}"
    );

    let v2_row = profile_rows
        .iter()
        .find(|r| {
            r.get("stacktrace")
                .and_then(Value::as_array)
                .is_some_and(|st| {
                    st.iter()
                        .any(|f| f.as_str().unwrap_or("").contains("compute_tax"))
                })
        })
        .ok_or("v2 profile_chunk sample row")?;
    assert_eq!(v2_row["frameTypes"], json!(["cpython"]));
    assert!(
        v2_row["value"].as_i64().unwrap_or(0) > 0,
        "profile_chunk sample must have positive interval value: {v2_row}"
    );
    Ok(())
}
