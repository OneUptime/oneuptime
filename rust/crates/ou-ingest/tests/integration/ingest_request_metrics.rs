//! Each request telemetry arrives by is counted in the telemetry ingestion metrics of the Monitor
//! OneUptime page, under the signal and surface Node counted it under
//! (`ingestMetricsMiddleware(signal, surface)` on each route, `recordProtocolIngest` for MQTT):
//! accepted, rejected for its key (counted, since the metrics sit before the key check), and not
//! at all while ingestion is switched off. The counters are this process's, and nextest runs
//! each test in a process of its own.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use ou_ingest::auth::{TelemetryKeyPolicy, TelemetryState};
use ou_ingest::secondary::{self, MqttBroker, MqttPacket, MQTT_CONNACK_ACCEPTED};
use ou_ingest::{compatible, monitor_ingest};
use ou_runtime::app_metrics::telemetry_ingest::{
    outcome_of, BYTES, MQTT_ACTIVE_CONNECTIONS, REQUEST_COUNT, REQUEST_DURATION,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const KEY: &str = "metrics-ingest-key";

async fn status_of(
    app: &axum::Router,
    request: Request<Body>,
) -> Result<StatusCode, Box<dyn std::error::Error>> {
    Ok(app.clone().oneshot(request).await?.status())
}

fn post(
    path: &str,
    key: Option<&str>,
    content_type: &str,
    body: &str,
) -> Result<Request<Body>, Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("content-type", content_type);
    if let Some(key) = key {
        request = request.header("x-oneuptime-token", key);
    }
    Ok(request.body(Body::from(body.to_string()))?)
}

fn counted(signal: &str, surface: &str, outcome: &str) -> f64 {
    REQUEST_COUNT.sum_of(&[
        ("telemetry.signal", signal),
        ("telemetry.surface", surface),
        ("outcome", outcome),
    ])
}

fn bytes_of(signal: &str, surface: &str) -> f64 {
    BYTES.sum_of(&[("telemetry.signal", signal), ("telemetry.surface", surface)])
}

#[tokio::test]
async fn each_route_counts_its_requests_under_the_signal_and_surface_node_named() -> TestResult {
    let (state, store, _buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", KEY));
    let secondary = secondary::router(state.clone());
    let compatible = compatible::router(state.clone());

    // Fluent, under either mount: taken, with the bytes it came as.
    let line = r#"{"message":"a line"}"#;
    for path in ["/fluentd/v1/logs", "/telemetry/fluentd/v1/logs"] {
        let answered =
            status_of(&secondary, post(path, Some(KEY), "application/json", line)?).await?;
        assert_eq!(answered, StatusCode::OK, "{path}");
    }
    assert_eq!(counted("logs", "fluent", "accepted"), 2.0);
    assert_eq!(bytes_of("logs", "fluent"), 2.0 * line.len() as f64);
    // Refused for its key, before its body is read: rejected, and no payload.
    let answered = status_of(
        &secondary,
        post("/fluentd/v1/logs", None, "application/json", line)?,
    )
    .await?;
    assert_eq!(answered, StatusCode::UNAUTHORIZED);
    assert_eq!(counted("logs", "fluent", "rejected"), 1.0);
    assert_eq!(bytes_of("logs", "fluent"), 2.0 * line.len() as f64);
    assert_eq!(
        REQUEST_DURATION.count_of(&[
            ("telemetry.signal", "logs"),
            ("telemetry.surface", "fluent"),
            ("outcome", "rejected"),
        ]),
        1
    );

    // Syslog over HTTP, and Loki: each its own surface.
    let syslog = "<14>Dec 11 22:00:01 app-1 billing: invoice 42 sent";
    let answered = status_of(
        &secondary,
        post("/syslog/v1/logs", Some(KEY), "text/plain", syslog)?,
    )
    .await?;
    assert_eq!(answered, StatusCode::OK);
    assert_eq!(counted("logs", "syslog", "accepted"), 1.0);
    let loki =
        r#"{"streams":[{"stream":{"job":"app"},"values":[["1700000000000000000","a line"]]}]}"#;
    let answered = status_of(
        &compatible,
        post("/loki/api/v1/push", Some(KEY), "application/json", loki)?,
    )
    .await?;
    assert!(answered.is_success(), "{answered}");
    assert_eq!(counted("logs", "loki", "accepted"), 1.0);
    assert_eq!(bytes_of("logs", "loki"), loki.len() as f64);

    // A route that takes in no telemetry is not counted.
    let health = Request::builder()
        .method(Method::GET)
        .uri("/services/collector/health")
        .body(Body::empty())?;
    status_of(&compatible, health).await?;
    for outcome in ["accepted", "rejected", "error"] {
        assert_eq!(counted("logs", "splunk-hec", outcome), 0.0, "{outcome}");
    }

    // Answered while ingestion is switched off: not counted, as Node answered it before its
    // metrics.
    state.shedding.set_ingestion_disabled(true);
    let answered = status_of(
        &secondary,
        post("/fluentd/v1/logs", Some(KEY), "application/json", line)?,
    )
    .await?;
    assert_eq!(answered, StatusCode::OK);
    assert_eq!(counted("logs", "fluent", "accepted"), 2.0);
    Ok(())
}

#[tokio::test]
async fn a_monitors_heartbeat_and_report_are_counted_by_their_routes() -> TestResult {
    let (state, _jobs) = monitor_ingest::MonitorIngestState::in_memory();
    let app = monitor_ingest::router(state);
    // An incoming request's heartbeat, by GET and by POST, under either mount: each counted by
    // how it was answered.
    for (method, path) in [
        (Method::GET, "/incoming-request/a-key"),
        (
            Method::POST,
            "/incoming-request-ingest/incoming-request/a-key",
        ),
    ] {
        let heartbeat = Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())?;
        let answered = status_of(&app, heartbeat).await?;
        assert_eq!(
            counted(
                "incoming-request",
                "incoming-request",
                outcome_of(answered.as_u16())
            ),
            if path.starts_with("/incoming-request/") {
                1.0
            } else {
                2.0
            },
            "{path}: {answered}"
        );
    }
    let report = post(
        "/server-monitor/response/ingest/no-such-key",
        None,
        "application/json",
        "{}",
    )?;
    let answered = status_of(&app, report).await?;
    let report_outcome = outcome_of(answered.as_u16());
    assert_eq!(
        counted("server-monitor", "server-monitor", report_outcome),
        1.0
    );
    // The key check of the server monitor's agent takes nothing in.
    let verify = Request::builder()
        .method(Method::GET)
        .uri("/server-monitor/secret-key/verify/no-such-key")
        .body(Body::empty())?;
    status_of(&app, verify).await?;
    for outcome in ["accepted", "rejected", "error"] {
        let expected = if outcome == report_outcome { 1.0 } else { 0.0 };
        assert_eq!(
            counted("server-monitor", "server-monitor", outcome),
            expected,
            "{outcome}"
        );
    }
    Ok(())
}

/// Waits until `read` says `expected`: a session's end is counted when its task finishes.
async fn eventually(read: impl Fn() -> f64, expected: f64) -> f64 {
    for _ in 0..100 {
        if read() == expected {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    read()
}

#[tokio::test]
async fn each_mqtt_publish_is_a_request_and_each_connected_client_is_counted() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    let key_id = "bbbbbbbb-1111-4111-8111-111111111111";
    let key_secret = "bbbbbbbb-2222-4222-8222-222222222222";
    store.upsert_key(TelemetryKeyPolicy::server(key_id, "proj-q", key_secret));
    drop(state);
    let broker = Arc::new(MqttBroker::new(store.clone(), buffer.clone(), 8));

    let (mut client, server) = tokio::io::duplex(1 << 20);
    let session = tokio::spawn({
        let broker = Arc::clone(&broker);
        async move { broker.handle_stream(server).await }
    });
    let connect = MqttPacket::Connect {
        client_id: "edge".to_string(),
        username: None,
        password: Some(key_secret.as_bytes().to_vec()),
        will: None,
        keep_alive: 30,
    };
    client.write_all(&connect.encode()).await?;
    let mut ack = [0u8; 4];
    client.read_exact(&mut ack).await?;
    assert_eq!(ack[3], MQTT_CONNACK_ACCEPTED);
    assert_eq!(MQTT_ACTIVE_CONNECTIONS.sum_of(&[]), 1.0);

    // A reading taken, and one with nothing in it: dropped, as MQTT cannot refuse it.
    for (id, payload) in [(1u16, &b"21.5"[..]), (2, &b""[..])] {
        let publish = MqttPacket::Publish {
            topic: "oneuptime/fleet/dev/metrics/temp".to_string(),
            qos: 1,
            packet_id: Some(id),
            payload: payload.to_vec(),
        };
        client.write_all(&publish.encode()).await?;
        let mut puback = [0u8; 4];
        client.read_exact(&mut puback).await?;
    }
    assert_eq!(counted("metrics", "mqtt", "accepted"), 1.0);
    assert_eq!(counted("metrics", "mqtt", "rejected"), 1.0);
    assert_eq!(bytes_of("metrics", "mqtt"), 4.0);

    // Gone: no longer counted as connected.
    client.write_all(&MqttPacket::Disconnect.encode()).await?;
    drop(client);
    session.await??;
    assert_eq!(
        eventually(|| MQTT_ACTIVE_CONNECTIONS.sum_of(&[]), 0.0).await,
        0.0
    );
    Ok(())
}

#[tokio::test]
async fn each_post_to_the_telemetry_writer_is_counted_by_its_table_and_outcome() -> TestResult {
    use ou_runtime::app_metrics::telemetry_ingest::{
        WRITER_INFLIGHT, WRITER_REQUEST_COUNT, WRITER_REQUEST_DURATION, WRITER_SHED_COUNT,
    };
    let (state, store, _buffer, _, _) = TelemetryState::in_memory();
    store.set_cluster_key("metrics-cluster-key");
    let app = secondary::router(state.clone());
    let post = |body: &'static str| {
        Request::builder()
            .method(Method::POST)
            .uri("/telemetry-writer/insert")
            .header("clusterkey", "metrics-cluster-key")
            .body(Body::from(body))
    };
    let counted = |table: &str, outcome: &str| {
        WRITER_REQUEST_COUNT.sum_of(&[("db.collection.name", table), ("outcome", outcome)])
    };

    let rows = r#"{"tableName":"LogItemV3","rows":[{"body":"ok"}]}"#;
    assert_eq!(status_of(&app, post(rows)?).await?, StatusCode::OK);
    assert_eq!(counted("LogItemV3", "accepted"), 1.0);
    assert_eq!(
        WRITER_REQUEST_DURATION
            .count_of(&[("db.collection.name", "LogItemV3"), ("outcome", "accepted")]),
        1
    );
    // A row that is no object: rejected, under its table.
    let refused = r#"{"tableName":"LogItemV3","rows":[5]}"#;
    assert_eq!(
        status_of(&app, post(refused)?).await?,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(counted("LogItemV3", "rejected"), 1.0);
    // A post that names no table: rejected, under `unknown`.
    assert_eq!(status_of(&app, post("{}")?).await?, StatusCode::BAD_REQUEST);
    assert_eq!(counted("unknown", "rejected"), 1.0);
    // Nothing held now.
    assert_eq!(WRITER_INFLIGHT.read_now(), vec![(0.0, Vec::new())]);

    // Full: shed, and counted apart.
    state.shedding.set_writer_limits(0, 0);
    assert_eq!(
        status_of(&app, post(rows)?).await?,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(WRITER_SHED_COUNT.sum_of(&[]), 1.0);
    assert_eq!(counted("LogItemV3", "accepted"), 1.0);
    Ok(())
}
