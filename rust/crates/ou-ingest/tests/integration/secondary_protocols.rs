use crate::otlp_service::Pipeline;
use axum::body::{Body, Bytes};
use axum::http::{Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::Utc;
use flate2::write::GzEncoder;
use flate2::Compression;
use http_body_util::BodyExt;
use ou_db_ch::{ClickHouseError, IngestBuffer, WalRecord};
use ou_ingest::auth::MemoryIngestBuffer;
use ou_ingest::auth::{
    CloudStreamConnection, IngestSignal, IngestionKeyError, IoTDeviceCredential, OidcClaims,
    TelemetryKeyPolicy, TelemetryKeyStore, TelemetryState,
};
use ou_ingest::secondary::{
    self, AzureEventHubsProcessor, MqttBroker, MqttPacket, SyslogListener, FIREHOSE_MAX_WIRE_BYTES,
    FIREHOSE_TOO_LARGE_MESSAGE, MAX_K8S_COST_ALLOCATIONS, MQTT_CONNACK_ACCEPTED,
    MQTT_CONNACK_BAD_CREDENTIALS, MQTT_CONNACK_UNAVAILABLE, MQTT_SUBACK_FAILURE, OPAMP_MAX_BYTES,
    PUBSUB_MAX_WIRE_BYTES, PUBSUB_TOO_LARGE_MESSAGE, PUBSUB_WRONG_KEY_MESSAGE,
    WRONG_STREAM_KEY_MESSAGE,
};
use ou_ingest::secondary_decoders::{
    MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES, MAX_DECOMPRESSED_PYROSCOPE_REQUEST_BYTES,
    PYROSCOPE_TOO_LARGE_MESSAGE,
};
use ou_ingest::wire::{hmac_sha1_hex, hmac_sha256_hex, ProtoReader, ProtoWriter, WireCodecError};
use ou_network_events::syslog::message::parse_syslog_message;
use ou_security::request_body::BodyRefusal;
use ou_security::ClusterKeyAuthorization;
use ou_telemetry::auth::RpmRateLimiter;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tower::ServiceExt;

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

#[tokio::test]
async fn fluent_and_syslog_http_udp_tcp_ingest() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "sec-key"));
    let app = secondary::router(state.clone());

    // 1. Fluent: JSON object, array, concatenated JSON stream, NDJSON, text/plain, gzip, msgpack 400
    for (ct, body) in [
        (
            "application/json",
            r#"{"message":"obj log","level":"warn"}"#,
        ),
        ("application/json", r#"[{"log":"arr1"},{"msg":"arr2"}]"#),
        ("application/json", r#"{"message":"s1"}{"message":"s2"}"#),
        (
            "application/x-ndjson",
            "{\"message\":\"nd1\"}\nplain line\n",
        ),
        ("text/plain", "line a\nline b\n"),
    ] {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/telemetry/fluentd/v1/logs")
            .header("x-oneuptime-token", "sec-key")
            .header("content-type", ct)
            .body(Body::from(body))?;
        assert_eq!(send(&app, req).await?.0, StatusCode::OK);
    }

    // Gzip Fluent body
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(br#"{"message":"gz fluent"}"#)?;
    let req = Request::builder()
        .method(Method::POST)
        .uri("/fluentd/v1/logs")
        .header("x-oneuptime-token", "sec-key")
        .header("content-type", "application/json")
        .header("content-encoding", "gzip")
        .body(Body::from(gz.finish()?))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::OK);

    // Reject msgpack with 400
    let req = Request::builder()
        .method(Method::POST)
        .uri("/fluentd/v1/logs")
        .header("x-oneuptime-token", "sec-key")
        .header("content-type", "application/x-msgpack")
        .body(Body::from(vec![0x81, 0xa1, b'a', 0x01]))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::BAD_REQUEST);

    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 10);

    // 2. Syslog parser (RFC 5424 with escaped SD, RFC 3164 with host/tag/pid, no-host tag, CEF, key=value, raw)
    let rfc5424 = parse_syslog_message(
        "<165>1 2026-03-01T12:00:00Z host1 myapp 1234 ID47 [exampleSDID@32473 iut=\"3\" msg=\"a\\\"b\\\\c\\]d\"] \u{feff}BOM message",
    )
    .ok_or("parse 5424")?;
    assert_eq!(rfc5424.facility, Some(20));
    assert_eq!(rfc5424.severity, Some(5));
    assert_eq!(rfc5424.version, Some(1));
    assert_eq!(rfc5424.hostname.as_deref(), Some("host1"));
    assert_eq!(rfc5424.app_name.as_deref(), Some("myapp"));
    assert_eq!(rfc5424.proc_id.as_deref(), Some("1234"));
    assert_eq!(rfc5424.msg_id.as_deref(), Some("ID47"));
    // The byte order mark goes, and the letters `BOM` the RFC writes in its place, as Node's
    // stripBom took them.
    assert_eq!(rfc5424.message, "message");
    assert_eq!(
        rfc5424
            .structured_data
            .get("exampleSDID@32473")
            .and_then(|m| m.get("msg"))
            .map(String::as_str),
        Some("a\"b\\c]d")
    );

    let rfc3164 = parse_syslog_message("<34>Oct 11 22:14:15 mymachine su[42]: 'su root' failed")
        .ok_or("parse 3164")?;
    assert_eq!(rfc3164.hostname.as_deref(), Some("mymachine"));
    assert_eq!(rfc3164.app_name.as_deref(), Some("su"));
    assert_eq!(rfc3164.proc_id.as_deref(), Some("42"));
    assert_eq!(rfc3164.message, "'su root' failed");

    let no_host = parse_syslog_message("<14>May 29 12:17:20 SNTP[7]: sync ok").ok_or("no_host")?;
    assert_eq!(no_host.hostname, None);
    assert_eq!(no_host.app_name.as_deref(), Some("SNTP"));

    let cef = parse_syslog_message("<14>May 29 12:17:20 fw1 CEF:0|Vendor|Prod|1.0|100|Login|5|")
        .ok_or("cef")?;
    assert_eq!(cef.hostname.as_deref(), Some("fw1"));
    assert!(cef.message.starts_with("CEF:0|"));

    let kv =
        parse_syslog_message("<14>May 29 12:17:20 fw1 action=allow src=10.0.0.1").ok_or("kv")?;
    assert_eq!(kv.app_name, None);
    assert!(kv.message.contains("action=allow"));

    assert!(parse_syslog_message("   ").is_none());
    assert!(parse_syslog_message("plain fallback line").is_some());

    // HTTP Syslog
    let req = Request::builder()
        .method(Method::POST)
        .uri("/syslog/v1/logs")
        .header("x-oneuptime-token", "sec-key")
        .body(Body::from(
            "<165>1 2026-03-01T12:00:00Z h1 app - - - hello http syslog\n",
        ))?;
    assert_eq!(send(&app, req).await?.0, StatusCode::OK);

    // Live UDP & TCP Syslog listeners
    let listener_buf = Arc::new(ou_ingest::auth::MemoryIngestBuffer::new());
    let syslog_srv = Arc::new(SyslogListener::new("proj-1", listener_buf.clone()));
    let _ = format!("{syslog_srv:?}");

    let udp_sock = UdpSocket::bind("127.0.0.1:0").await?;
    let udp_addr = udp_sock.local_addr()?;
    let (udp_tx, udp_rx) = tokio::sync::oneshot::channel();
    let udp_srv = Arc::clone(&syslog_srv);
    let udp_task = tokio::spawn(async move {
        let _ = udp_srv.serve_udp(udp_sock, udp_rx).await;
    });
    let udp_client = UdpSocket::bind("127.0.0.1:0").await?;
    udp_client
        .send_to(
            b"<134>1 2026-03-01T12:00:00Z u1 app - - - udp msg\n",
            udp_addr,
        )
        .await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = udp_tx.send(());
    let _ = udp_task.await;

    let tcp_listener = TcpListener::bind("127.0.0.1:0").await?;
    let tcp_addr = tcp_listener.local_addr()?;
    let (tcp_tx, tcp_rx) = tokio::sync::oneshot::channel();
    let tcp_srv = Arc::clone(&syslog_srv);
    let tcp_task = tokio::spawn(async move {
        let _ = tcp_srv.serve_tcp(tcp_listener, tcp_rx).await;
    });
    let mut tcp_client = TcpStream::connect(tcp_addr).await?;
    let octet_msg = b"<134>1 2026-03-01T12:00:00Z t1 app - - - octet msg";
    let framed = format!("{} ", octet_msg.len());
    tcp_client.write_all(framed.as_bytes()).await?;
    tcp_client.write_all(octet_msg).await?;
    tcp_client
        .write_all(b"<34>Oct 11 22:14:15 h2 sshd: line framed tcp\n")
        .await?;
    tcp_client.shutdown().await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let _ = tcp_tx.send(());
    let _ = tcp_task.await;

    assert_eq!(listener_buf.rows_for_table("LogItemV3").len(), 3);
    Ok(())
}

#[tokio::test]
async fn mqtt_v311_broker_tcp_and_websocket_auth_revocation_will_and_device_scope() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    let server_key_id = "11111111-1111-4111-8111-111111111111";
    let server_secret = "22222222-2222-4222-8222-222222222222";
    let browser_secret = "33333333-3333-4333-8333-333333333333";
    let dev_cred_id = "44444444-4444-4444-8444-444444444444";
    let dev_secret = "55555555-5555-4555-8555-555555555555";

    store.upsert_key(TelemetryKeyPolicy::server(
        server_key_id,
        "proj-1",
        server_secret,
    ));
    store.upsert_key(TelemetryKeyPolicy::browser(
        "66666666-6666-4666-8666-666666666666",
        "proj-1",
        browser_secret,
    ));
    store.upsert_iot_device(IoTDeviceCredential::new(
        dev_cred_id,
        "proj-1",
        "sensors",
        "therm-1",
        dev_secret,
    ));

    // Codec round-trip check
    for pkt in [
        MqttPacket::PingReq,
        MqttPacket::PingResp,
        MqttPacket::Disconnect,
        MqttPacket::ConnAck {
            session_present: false,
            return_code: 0,
        },
        MqttPacket::PubAck { packet_id: 7 },
        MqttPacket::SubAck {
            packet_id: 9,
            return_codes: vec![MQTT_SUBACK_FAILURE],
        },
    ] {
        let enc = pkt.encode();
        let (dec, used) = MqttPacket::decode(&enc).map_err(|e| e.to_string())?;
        assert_eq!(dec, pkt);
        assert_eq!(used, enc.len());
    }

    let broker = Arc::new(MqttBroker::new(store.clone(), buffer.clone(), 2));
    let _ = format!("{broker:?}");

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (tx_stop, rx_stop) = tokio::sync::oneshot::channel();
    let broker_srv = Arc::clone(&broker);
    let srv_task = tokio::spawn(async move {
        let _ = broker_srv.serve_tcp(listener, rx_stop).await;
    });

    // 1. Bad credentials & Browser key -> CONNACK rc=4
    for bad_pass in ["wrong-key", browser_secret] {
        let mut s = TcpStream::connect(addr).await?;
        let conn = MqttPacket::Connect {
            client_id: "c-bad".to_string(),
            username: None,
            password: Some(bad_pass.as_bytes().to_vec()),
            will: None,
            keep_alive: 30,
        };
        s.write_all(&conn.encode()).await?;
        let mut resp = [0u8; 4];
        s.read_exact(&mut resp).await?;
        let (ack, _) = MqttPacket::decode(&resp)?;
        assert_eq!(
            ack,
            MqttPacket::ConnAck {
                session_present: false,
                return_code: MQTT_CONNACK_BAD_CREDENTIALS
            }
        );
    }

    // 2. Server key session: CONNECT rc=0, PUBLISH QoS 1 -> PUBACK, PINGREQ -> PINGRESP, SUBSCRIBE -> SUBACK 0x80, ungraceful close -> Last Will!
    {
        let mut s = TcpStream::connect(addr).await?;
        let conn = MqttPacket::Connect {
            client_id: "gw-1".to_string(),
            username: None,
            password: Some(server_secret.as_bytes().to_vec()),
            will: Some((
                "oneuptime/sensors/gw-1/status".to_string(),
                b"offline".to_vec(),
            )),
            keep_alive: 30,
        };
        s.write_all(&conn.encode()).await?;
        let mut ack_buf = [0u8; 4];
        s.read_exact(&mut ack_buf).await?;
        assert_eq!(
            MqttPacket::decode(&ack_buf)?.0,
            MqttPacket::ConnAck {
                session_present: false,
                return_code: MQTT_CONNACK_ACCEPTED
            }
        );

        // QoS 1 JSON metrics publish -> PUBACK
        let pub1 = MqttPacket::Publish {
            topic: "oneuptime/sensors/gw-1/telemetry".to_string(),
            qos: 1,
            packet_id: Some(11),
            payload: br#"{"temp_c":23.5,"humidity":45}"#.to_vec(),
        };
        s.write_all(&pub1.encode()).await?;
        let mut pa = [0u8; 4];
        s.read_exact(&mut pa).await?;
        assert_eq!(
            MqttPacket::decode(&pa)?.0,
            MqttPacket::PubAck { packet_id: 11 }
        );

        // PINGREQ -> PINGRESP
        s.write_all(&MqttPacket::PingReq.encode()).await?;
        let mut pr = [0u8; 2];
        s.read_exact(&mut pr).await?;
        assert_eq!(MqttPacket::decode(&pr)?.0, MqttPacket::PingResp);

        // SUBSCRIBE -> SUBACK denied (0x80)
        let sub = MqttPacket::Subscribe {
            packet_id: 22,
            topics: vec!["oneuptime/#".to_string(), "other/topic".to_string()],
        };
        s.write_all(&sub.encode()).await?;
        let mut sa = [0u8; 6];
        s.read_exact(&mut sa).await?;
        assert_eq!(
            MqttPacket::decode(&sa)?.0,
            MqttPacket::SubAck {
                packet_id: 22,
                return_codes: vec![MQTT_SUBACK_FAILURE, MQTT_SUBACK_FAILURE]
            }
        );
        // Drop socket WITHOUT DISCONNECT -> triggers Last Will (`iot_device_up = 0.0`)
    }
    tokio::time::sleep(Duration::from_millis(40)).await;
    let rows = buffer.rows_for_table("MetricItemV3");
    assert!(rows.iter().any(|r| r["name"] == "temp_c"));
    assert!(rows
        .iter()
        .any(|r| r["name"] == "iot_device_up" && r["value"] == 0.0));
    // Each publish taken with the key, its will's too, is a use of the key
    // (`TelemetryIngestionKeyLastUsed.stamp`), recorded without holding it.
    for _ in 0..200 {
        if store.used_keys().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(store.used_keys(), vec![server_key_id.to_string(); 2]);

    // 3. Per-device auth + topic isolation + mid-session revocation + max_connections rc=3
    let mut dev1 = TcpStream::connect(addr).await?;
    dev1.write_all(
        &MqttPacket::Connect {
            client_id: "therm-1".to_string(),
            username: Some(dev_cred_id.to_string()),
            password: Some(dev_secret.as_bytes().to_vec()),
            will: None,
            keep_alive: 30,
        }
        .encode(),
    )
    .await?;
    let mut ack1 = [0u8; 4];
    dev1.read_exact(&mut ack1).await?;
    assert_eq!(ack1[3], MQTT_CONNACK_ACCEPTED);
    // The device's connection is recorded, without holding it.
    for _ in 0..200 {
        if !store.connected_devices().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(store.connected_devices(), vec![dev_cred_id.to_string()]);

    // Open 2nd connection to saturate max_connections=2, then 3rd gets CONNACK rc=3!
    let mut dev2 = TcpStream::connect(addr).await?;
    dev2.write_all(
        &MqttPacket::Connect {
            client_id: "gw-2".to_string(),
            username: None,
            password: Some(server_secret.as_bytes().to_vec()),
            will: None,
            keep_alive: 30,
        }
        .encode(),
    )
    .await?;
    let mut ack2 = [0u8; 4];
    dev2.read_exact(&mut ack2).await?;
    assert_eq!(ack2[3], MQTT_CONNACK_ACCEPTED);
    assert_eq!(broker.active_connections(), 2);

    let mut over = TcpStream::connect(addr).await?;
    over.write_all(
        &MqttPacket::Connect {
            client_id: "gw-over".to_string(),
            username: None,
            password: Some(server_secret.as_bytes().to_vec()),
            will: None,
            keep_alive: 30,
        }
        .encode(),
    )
    .await?;
    let mut ack_over = [0u8; 4];
    over.read_exact(&mut ack_over).await?;
    assert_eq!(ack_over[3], MQTT_CONNACK_UNAVAILABLE);

    // Device publishes in-scope numeric metric (accepted) and out-of-scope topic (dropped)
    let before_count = buffer.rows_for_table("MetricItemV3").len();
    dev1.write_all(
        &MqttPacket::Publish {
            topic: "oneuptime/sensors/therm-1/metrics/battery".to_string(),
            qos: 1,
            packet_id: Some(30),
            payload: b"87.5".to_vec(),
        }
        .encode(),
    )
    .await?;
    let mut pa_ok = [0u8; 4];
    dev1.read_exact(&mut pa_ok).await?;
    assert_eq!(
        MqttPacket::decode(&pa_ok)?.0,
        MqttPacket::PubAck { packet_id: 30 }
    );

    dev1.write_all(
        &MqttPacket::Publish {
            topic: "oneuptime/other-fleet/therm-1/metrics/battery".to_string(),
            qos: 1,
            packet_id: Some(31),
            payload: b"99.0".to_vec(),
        }
        .encode(),
    )
    .await?;
    let mut pa_drop = [0u8; 4];
    dev1.read_exact(&mut pa_drop).await?;
    // The reading that was taken, and that its device is up.
    assert_eq!(
        buffer.rows_for_table("MetricItemV3").len(),
        before_count + 2
    );

    // Revoke device credential mid-session -> next PUBLISH closes connection cleanly
    let mut revoked_cred =
        IoTDeviceCredential::new(dev_cred_id, "proj-1", "sensors", "therm-1", dev_secret);
    revoked_cred.enabled = false;
    store.upsert_iot_device(revoked_cred);
    dev1.write_all(
        &MqttPacket::Publish {
            topic: "oneuptime/sensors/therm-1/metrics/battery".to_string(),
            qos: 1,
            packet_id: Some(32),
            payload: b"50".to_vec(),
        }
        .encode(),
    )
    .await?;
    let mut eof_buf = [0u8; 4];
    assert_eq!(dev1.read(&mut eof_buf).await?, 0);

    // Clean DISCONNECT on dev2
    dev2.write_all(&MqttPacket::Disconnect.encode()).await?;
    let _ = tx_stop.send(());
    let _ = srv_task.await;

    // 4. WebSocket `/mqtt` upgrade over live Axum server
    let ws_app = secondary::router_with_mqtt(
        state,
        Some(Arc::new(MqttBroker::new(store.clone(), buffer.clone(), 16))),
    );
    let ws_listener = TcpListener::bind("127.0.0.1:0").await?;
    let ws_addr = ws_listener.local_addr()?;
    let (ws_stop_tx, ws_stop_rx) = tokio::sync::oneshot::channel::<()>();
    let ws_task = tokio::spawn(async move {
        let _ = axum::serve(ws_listener, ws_app)
            .with_graceful_shutdown(async move {
                let _ = ws_stop_rx.await;
            })
            .await;
    });

    // Minimal RFC 6455 masked binary frame test against GET /mqtt
    let mut ws_stream = TcpStream::connect(ws_addr).await?;
    let upgrade_req = format!(
        "GET /mqtt HTTP/1.1\r\nHost: {ws_addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: mqtt\r\n\r\n"
    );
    ws_stream.write_all(upgrade_req.as_bytes()).await?;
    let mut hdr_buf = [0u8; 512];
    let n = ws_stream.read(&mut hdr_buf).await?;
    let hdr_text = std::str::from_utf8(&hdr_buf[..n])?;
    assert!(hdr_text.contains("101 Switching Protocols"));

    // Send masked binary WebSocket frame carrying MQTT CONNECT
    let conn_bytes = MqttPacket::Connect {
        client_id: "ws-client".to_string(),
        username: None,
        password: Some(server_secret.as_bytes().to_vec()),
        will: None,
        keep_alive: 30,
    }
    .encode();
    ws_stream
        .write_all(&ws_masked_binary_frame(&conn_bytes))
        .await?;
    let mut ws_ack = [0u8; 16];
    let rn = ws_stream.read(&mut ws_ack).await?;
    assert!(rn >= 6);
    assert_eq!(&ws_ack[2..6], &[0x20, 0x02, 0x00, MQTT_CONNACK_ACCEPTED]);

    let pub_bytes = MqttPacket::Publish {
        topic: "oneuptime/sensors/ws-1/status".to_string(),
        qos: 1,
        packet_id: Some(77),
        payload: b"online".to_vec(),
    }
    .encode();
    ws_stream
        .write_all(&ws_masked_binary_frame(&pub_bytes))
        .await?;
    let mut ws_pa = [0u8; 16];
    let rn2 = ws_stream.read(&mut ws_pa).await?;
    assert!(rn2 >= 6);
    assert_eq!(
        MqttPacket::decode(&ws_pa[2..6])?.0,
        MqttPacket::PubAck { packet_id: 77 }
    );
    ws_stream
        .write_all(&ws_masked_binary_frame(&MqttPacket::Disconnect.encode()))
        .await?;

    // Second WS session: CONNECT with Last Will + ungraceful WS Close frame triggers Will publish!
    {
        let mut ws2 = TcpStream::connect(ws_addr).await?;
        let upgrade_req2 = format!(
            "GET /mqtt HTTP/1.1\r\nHost: {ws_addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: mqtt\r\n\r\n"
        );
        ws2.write_all(upgrade_req2.as_bytes()).await?;
        let mut h2 = [0u8; 512];
        let _ = ws2.read(&mut h2).await?;
        let conn2 = MqttPacket::Connect {
            client_id: "ws-will".to_string(),
            username: None,
            password: Some(server_secret.as_bytes().to_vec()),
            will: Some((
                "oneuptime/sensors/ws-will/status".to_string(),
                b"0".to_vec(),
            )),
            keep_alive: 30,
        }
        .encode();
        ws2.write_all(&ws_masked_binary_frame(&conn2)).await?;
        let mut ack2 = [0u8; 16];
        let _ = ws2.read(&mut ack2).await?;
        // Send masked Text frame (ignored) then masked Close frame (opcode 0x8) without MQTT DISCONNECT
        ws2.write_all(&[0x81, 0x82, 0x11, 0x22, 0x33, 0x44, b'h' ^ 0x11, b'i' ^ 0x22])
            .await?;
        ws2.write_all(&[0x88, 0x80, 0x11, 0x22, 0x33, 0x44]).await?;
        let mut eof = [0u8; 16];
        let _ = ws2.read(&mut eof).await;
    }
    tokio::time::sleep(Duration::from_millis(25)).await;
    let _ = ws_stop_tx.send(());
    let _ = ws_task.await;
    Ok(())
}

fn ws_masked_binary_frame(payload: &[u8]) -> Vec<u8> {
    let mask = [0x11u8, 0x22, 0x33, 0x44];
    let mut frame = vec![0x82u8]; // FIN + Binary opcode
    assert!(payload.len() < 126);
    frame.push(0x80 | (payload.len() as u8));
    frame.extend_from_slice(&mask);
    for (i, &b) in payload.iter().enumerate() {
        frame.push(b ^ mask[i % 4]);
    }
    frame
}

/// An AWS account's logs are of the resources that their log groups name, and have the level
/// their lines say. A line that came in no log group is of the connection alone.
#[tokio::test]
async fn an_aws_accounts_streamed_logs_are_of_the_resources_they_come_from() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_cloud_stream(CloudStreamConnection::aws("aws-1", "proj-1", "fh-secret"));
    let app = secondary::router(state);
    let delivery = |group: &str, message: &str| {
        json!({
            "messageType": "DATA_MESSAGE",
            "owner": "123456789012",
            "logGroup": group,
            "logStream": "s-1",
            "logEvents": [{ "id": "e-1", "timestamp": 1_766_499_990_000_i64, "message": message }],
        })
        .to_string()
    };
    let function = delivery(
        "/aws/lambda/checkout",
        r#"{"level":"warn","message":"slow"}"#,
    );
    let task = delivery("/ecs/web", "started");
    let records = [format!("{function}{task}"), "a line\n".to_string()];
    let records = records.map(|record| json!({ "data": BASE64_STD.encode(record) }));
    let request = Request::builder()
        .method(Method::POST)
        .uri("/aws-firehose/v1/logs")
        .header("x-amz-firehose-access-key", "fh-secret")
        .header(
            "x-amz-firehose-source-arn",
            "arn:aws:firehose:eu-west-1:210987654321:deliverystream/logs",
        )
        .body(Body::from(
            json!({ "requestId": "logs-1", "records": records }).to_string(),
        ))?;
    assert_eq!(send(&app, request).await?.0, StatusCode::OK);

    let mut logs = buffer.rows_for_table("LogItemV3");
    logs.sort_by_key(|log| log["body"].to_string());
    let read: Vec<Value> = logs
        .iter()
        .map(|log| {
            let of = |name: &str| log["attributes"][format!("resource.{name}")].clone();
            json!([
                log["body"],
                log["severityText"],
                of("cloud.resource_id"),
                of("cloud.platform"),
                of("aws.ecs.task.family"),
                [
                    of("cloud.account.id"),
                    of("cloud.region"),
                    of("aws.log.group.name")
                ],
                of("oneuptime.cloud.connection.id"),
            ])
        })
        .collect();
    let function = "arn:aws:lambda:eu-west-1:123456789012:function:checkout";
    assert_eq!(
        read,
        [
            json!([
                "a line",
                "Unspecified",
                null,
                null,
                null,
                [null, "eu-west-1", null],
                "aws-1"
            ]),
            json!([
                "started",
                "Unspecified",
                null,
                "aws_ecs",
                "web",
                ["123456789012", "eu-west-1", "/ecs/web"],
                "aws-1"
            ]),
            json!([
                r#"{"level":"warn","message":"slow"}"#,
                "Warning",
                function,
                "aws_lambda",
                null,
                ["123456789012", "eu-west-1", "/aws/lambda/checkout"],
                "aws-1"
            ]),
        ]
    );
    Ok(())
}

/// A record that breaks off, or is no Base64, costs its delivery none of the others: refused,
/// Firehose would send them all again until it gives them all up. A delivery that is too large is
/// refused whole.
#[tokio::test]
async fn a_broken_record_costs_a_delivery_none_of_its_others() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_cloud_stream(CloudStreamConnection::aws("aws-1", "proj-1", "fh-secret"));
    let app = secondary::router(state);
    let packed = |record: Value| {
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(record.to_string().as_bytes())?;
        gz.finish()
    };
    let log = |message: &str| {
        json!({
            "messageType": "DATA_MESSAGE",
            "owner": "123456789012",
            "logGroup": "/ecs/web",
            "logEvents": [{ "id": "e-1", "timestamp": 1_766_499_990_000_i64, "message": message }],
        })
    };
    let metric = |name: &str| {
        json!({
            "account_id": "123456789012",
            "region": "eu-west-1",
            "namespace": "Shop",
            "metric_name": name,
            "dimensions": {},
            "timestamp": 1_766_499_960_000_i64,
            "value": { "sum": 1, "count": 1, "min": 1, "max": 1 },
        })
    };
    let too_large = packed(json!("x".repeat(8 * 1024 * 1024)))?;
    for (signal, table, column, [first, broken, last]) in [
        (
            "logs",
            "LogItemV3",
            "body",
            ["first", "broken", "last"].map(log),
        ),
        (
            "metrics",
            "MetricItemV3",
            "name",
            ["first", "broken", "last"].map(metric),
        ),
    ] {
        let (first, broken, last) = (packed(first)?, packed(broken)?, packed(last)?);
        let broken = &broken[..broken.len() - 12];
        for (id, records, status) in [
            ("1", [&first[..], broken, &last], StatusCode::OK),
            (
                "2",
                [&first, broken, &too_large],
                StatusCode::PAYLOAD_TOO_LARGE,
            ),
        ] {
            let mut records = Vec::from(records.map(|record| BASE64_STD.encode(record)));
            records.insert(1, "no Base64!".to_string());
            let records: Vec<Value> = records.iter().map(|data| json!({ "data": data })).collect();
            let delivery = json!({ "requestId": format!("{signal}-{id}"), "records": records });
            let request = Request::builder()
                .method(Method::POST)
                .uri(format!("/aws-firehose/v1/{signal}"))
                .header("x-amz-firehose-access-key", "fh-secret")
                .body(Body::from(delivery.to_string()))?;
            assert_eq!(send(&app, request).await?.0, status, "{signal} {id}");
        }
        let stored = buffer.rows_for_table(table);
        let stored: Vec<&str> = stored
            .iter()
            .filter_map(|row| row[column].as_str())
            .collect();
        assert!(
            matches!(stored[..], [one, other] if one.ends_with("first") && other.ends_with("last")),
            "{stored:?}"
        );
    }
    Ok(())
}

/// A Google Cloud project's logs are of the resources that their entries name, and an audit log's
/// entry is kept whole. Google sends the id of a message under two names.
#[tokio::test]
async fn a_google_cloud_projects_streamed_logs_are_of_the_resources_they_come_from() -> TestResult {
    let (state, store, buffer, _, oidc) = TelemetryState::in_memory();
    let pusher = "push@acme.iam.gserviceaccount.com";
    store.upsert_cloud_stream(CloudStreamConnection::gcp("gcp-1", "proj-1", "key", pusher));
    let claims = OidcClaims {
        audience: "key".to_string(),
        email: pusher.to_string(),
    };
    oidc.register_token("a-push", claims);
    let app = secondary::router(state);
    let entry = |log: &str, kind: &str, labels: Value| {
        json!({
            "logName": format!("projects/acme/logs/{log}"),
            "insertId": "i-1",
            "timestamp": "2025-12-23T14:26:30.5Z",
            "receiveTimestamp": "2025-12-23T14:26:31Z",
            "resource": { "type": kind, "labels": labels },
        })
    };
    let zone = json!({ "project_id": "acme", "zone": "us-central1-a", "instance_id": "42" });
    let mut machine = entry("syslog", "gce_instance", zone);
    machine["textPayload"] = json!("disk full");
    machine["severity"] = json!("ALERT");
    let function = json!({
        "project_id": "acme", "region": "europe-west1", "function_name": "checkout",
    });
    let mut function = entry(
        "cloudfunctions.googleapis.com%2Fcloud-functions",
        "cloud_function",
        function,
    );
    function["jsonPayload"] = json!({ "message": "slow", "ms": 912 });
    function["severity"] = json!("DEFAULT");
    let database = json!({
        "project_id": "acme", "region": "us-central1", "database_id": "acme:orders",
    });
    let mut audit = entry(
        "cloudaudit.googleapis.com%2Factivity",
        "cloudsql_database",
        database,
    );
    audit["protoPayload"] = json!({ "methodName": "cloudsql.instances.delete" });
    audit["severity"] = json!("NOTICE");
    for (id, entry) in [
        ("1", &machine),
        ("2", &function),
        ("3", &audit),
        ("3", &audit),
    ] {
        let push = json!({
            "message": {
                "attributes": { "logging.googleapis.com/timestamp": entry["timestamp"] },
                "data": BASE64_STD.encode(entry.to_string()),
                "messageId": id,
                "message_id": id,
                "publishTime": "2025-12-23T14:26:32Z",
                "publish_time": "2025-12-23T14:26:32Z",
            },
            "subscription": "projects/acme/subscriptions/oneuptime",
        });
        let request = Request::builder()
            .method(Method::POST)
            .uri("/gcp-pubsub/v1/logs")
            .header("authorization", "Bearer a-push")
            .body(Body::from(push.to_string()))?;
        let (status, _, answer) = send(&app, request).await?;
        assert_eq!(status, StatusCode::NO_CONTENT, "{answer:?}");
    }

    let read: Vec<Value> = buffer
        .rows_for_table("LogItemV3")
        .iter()
        .map(|log| {
            let of = |name: &str| log["attributes"][format!("resource.{name}")].clone();
            json!([
                log["body"],
                [&log["severityText"], &log["severityNumber"]],
                [of("cloud.account.id"), of("cloud.region")],
                of("cloud.resource_id"),
                [of("cloud.platform"), of("faas.name")],
                of("oneuptime.cloud.connection.id"),
                log["attributes"]["gcp.json_payload.ms"],
            ])
        })
        .collect();
    let machine = "//compute.googleapis.com/projects/acme/zones/us-central1-a/instances/42";
    let database = "//cloudsql.googleapis.com/projects/acme/instances/orders";
    let deployed =
        "//cloudfunctions.googleapis.com/projects/acme/locations/europe-west1/functions/checkout";
    assert_eq!(
        read,
        [
            json!([
                "disk full",
                ["Fatal", 23],
                ["acme", "us-central1"],
                machine,
                [null, null],
                "gcp-1",
                null
            ]),
            json!([
                "slow",
                ["Unspecified", 0],
                ["acme", "europe-west1"],
                deployed,
                ["gcp_cloud_functions", "checkout"],
                "gcp-1",
                "912"
            ]),
            json!([
                audit.to_string(),
                ["Information", 11],
                ["acme", "us-central1"],
                database,
                [null, null],
                "gcp-1",
                null
            ]),
        ]
    );
    let seen = store.cloud_stream_deliveries();
    let seen: Vec<(&str, &[String])> = seen
        .iter()
        .flat_map(|(_, seen)| seen)
        .map(|seen| (seen.region.as_str(), seen.log_groups.as_slice()))
        .collect();
    let names = [
        "syslog",
        "cloudfunctions.googleapis.com/cloud-functions",
        "cloudaudit.googleapis.com/activity",
    ];
    let names = names.map(|name| [name.to_string()]);
    assert_eq!(
        seen,
        [
            ("us-central1", &names[0][..]),
            ("europe-west1", &names[1][..]),
            ("us-central1", &names[2][..]),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn cloud_streams_firehose_pubsub_azure_and_vercel() -> TestResult {
    let (state, store, buffer, _, oidc) = TelemetryState::in_memory();
    store.upsert_cloud_stream(CloudStreamConnection::aws("aws-1", "proj-1", "fh-secret"));
    store.upsert_cloud_stream(CloudStreamConnection::gcp(
        "gcp-1",
        "proj-1",
        "gcp-aud-key",
        "push@proj.iam.gserviceaccount.com",
    ));
    let mut vercel_key = TelemetryKeyPolicy::server("vk-1", "proj-1", "vercel-token");
    vercel_key.vercel_webhook_secret = Some("vercel-hmac-sec".to_string());
    store.upsert_key(vercel_key);

    oidc.register_token(
        "good-oidc-jwt",
        OidcClaims {
            audience: "gcp-aud-key".to_string(),
            email: "push@proj.iam.gserviceaccount.com".to_string(),
        },
    );
    oidc.register_token(
        "wrong-sa-jwt",
        OidcClaims {
            audience: "gcp-aud-key".to_string(),
            email: "attacker@evil.iam.gserviceaccount.com".to_string(),
        },
    );

    let app = secondary::router(state.clone());

    // 1. AWS Firehose Metrics + CloudWatch Logs gzipped record + dedup + 413 wire cap + auth error
    let metric_rec = BASE64_STD.encode(
        r#"{"account_id":"123456789012","region":"us-east-1","namespace":"AWS/EC2","metric_name":"CPUUtilization","dimensions":{"InstanceId":"i-1"},"timestamp":1700000000000,"value":{"sum":81.2,"count":1,"min":81.2,"max":81.2},"unit":"Percent"}"#,
    );
    let fh_metrics_body = json!({
        "requestId": "req-fh-1",
        "timestamp": 1700000000000i64,
        "records": [{ "data": metric_rec }]
    })
    .to_string();
    let (st, _, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/aws-firehose/v1/metrics")
            .header("x-amz-firehose-access-key", "fh-secret")
            .header("x-amz-firehose-request-id", "req-fh-1")
            .body(Body::from(fh_metrics_body.clone()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let fh_resp: Value = serde_json::from_slice(&b)?;
    assert_eq!(fh_resp["requestId"], "req-fh-1");
    assert!(fh_resp.get("errorMessage").is_none());
    assert_eq!(buffer.rows_for_table("MetricItemV3").len(), 1);

    // Duplicate requestId -> 200 without duplicating rows
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/aws-firehose/v1/metrics")
                .header("x-amz-firehose-access-key", "fh-secret")
                .header("x-amz-firehose-request-id", "req-fh-1")
                .body(Body::from(fh_metrics_body))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(buffer.rows_for_table("MetricItemV3").len(), 1);

    // Firehose CloudWatch Logs gzipped DATA_MESSAGE
    let mut cw_gz = GzEncoder::new(Vec::new(), Compression::fast());
    cw_gz.write_all(
        br#"{"messageType":"DATA_MESSAGE","logGroup":"/aws/lambda/pay","logEvents":[{"message":"payment \ud83d"}]}"#,
    )?;
    let cw_b64 = BASE64_STD.encode(cw_gz.finish()?);
    let fh_logs_body = json!({
        "requestId": "req-fh-2",
        "records": [{ "data": cw_b64 }]
    })
    .to_string();
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/telemetry/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "fh-secret")
                .body(Body::from(fh_logs_body))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 1);

    // Firehose 401 wrong key & 413 wire limit
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "bad-key")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "fh-secret")
                .body(Body::from(vec![b'x'; FIREHOSE_MAX_WIRE_BYTES + 1]))?,
        )
        .await?
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );

    // 2. GCP Pub/Sub logs: valid 204, dedup 204, wrong SA 401, > 1 MiB 413
    let gcp_entry = BASE64_STD.encode(r#"{"severity":"ERROR","textPayload":"gke pod \ud83d"}"#);
    let pubsub_body = json!({
        "message": {
            "data": gcp_entry,
            "messageId": "m-1",
            "attributes": { "env": "prod" }
        },
        "subscription": "projects/p/subscriptions/s"
    })
    .to_string();
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer good-oidc-jwt")
                .body(Body::from(pubsub_body.clone()))?,
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    // Dedup same messageId -> 204 without writing again
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer good-oidc-jwt")
                .body(Body::from(pubsub_body.clone()))?,
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    // Both held a text that was cut in an emoji, as JavaScript writes it.
    let bodies: Vec<Value> = buffer
        .rows_for_table("LogItemV3")
        .iter()
        .map(|row| row["body"].clone())
        .collect();
    assert_eq!(bodies, ["payment \u{fffd}", "gke pod \u{fffd}"]);

    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer wrong-sa-jwt")
                .body(Body::from(pubsub_body))?,
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer good-oidc-jwt")
                .body(Body::from(vec![b'x'; PUBSUB_MAX_WIRE_BYTES + 1]))?,
        )
        .await?
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );

    // 3. AzureEventHubsProcessor (Diagnostic logs + Azure Monitor metrics)
    let az_proc = AzureEventHubsProcessor::new(buffer.clone());
    let _ = format!("{az_proc:?}");
    let az_batch = br#"{"records":[
        {"time":"2026-03-01T00:00:00Z","resourceId":"/subs/1/vm/a","category":"AuditLogs","operationName":"SignIn","level":"Warning"},
        {"time":"2026-03-01T00:00:00Z","resourceId":"/subs/1/vm/a","metricName":"Percentage CPU","average":63.4}
    ]}"#;
    let summary = az_proc
        .process_records("proj-1", &[az_batch, b"not-json"])
        .await?;
    assert_eq!(summary.logs_written, 1);
    assert_eq!(summary.metrics_written, 1);

    // 4. Vercel Log Drain: HMAC-SHA1 valid (array + NDJSON) and mismatch -> 403
    let vercel_payload = br#"[{"message":"edge fn ok","level":"info"}]"#;
    let good_sig = hmac_sha1_hex(b"vercel-hmac-sec", vercel_payload);
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/vercel/v1/logs")
                .header("x-oneuptime-token", "vercel-token")
                .header("x-vercel-signature", &good_sig)
                .body(Body::from(vercel_payload.as_slice()))?,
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
                .uri("/vercel/v1/logs")
                .header("x-oneuptime-token", "vercel-token")
                .header("x-vercel-signature", "deadbeef")
                .body(Body::from(vercel_payload.as_slice()))?,
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    Ok(())
}

#[tokio::test]
async fn pyroscope_specialized_feeds_and_telemetry_writer_endpoints() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    let srv_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    store.upsert_key(TelemetryKeyPolicy::server(srv_id, "proj-1", "srv-secret"));
    let mut pinned = TelemetryKeyPolicy::server(
        "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
        "proj-1",
        "pinned-secret",
    );
    pinned.pinned_service_name = Some("billing".to_string());
    store.upsert_key(pinned);
    let mut browser = TelemetryKeyPolicy::browser(
        "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
        "proj-1",
        "browser-secret",
    );
    browser.allowed_origins = vec!["https://shop.example".to_string()];
    store.upsert_key(browser);
    store.set_cluster_key("cluster-secret-key-xyz");

    let app = secondary::router(state.clone());

    // 1. Pyroscope /ingest (folded text + raw pprof protobuf) & /push.v1.PusherService/Push (Connect proto & JSON)
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/pyroscope/ingest?name=api%7Benv%3Dprod%7D&format=folded")
                .header("authorization", "Bearer srv-secret")
                .body(Body::from("main;handle_req;db_query 42\nmain;render 8\n"))?,
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Build minimal pprof protobuf (Sample { value = [15] }, string_table = ["", "main"])
    let mut pprof_samp = ProtoWriter::new();
    pprof_samp.write_varint_field(2, 15);
    let mut pprof = ProtoWriter::new();
    pprof.write_bytes_field(2, &pprof_samp.into_bytes());
    pprof.write_string_field(6, "");
    pprof.write_string_field(6, "main");
    let pprof_bytes = pprof.into_bytes();

    // Connect PushRequest protobuf
    let mut lbl = ProtoWriter::new();
    lbl.write_string_field(1, "service_name");
    lbl.write_string_field(2, "checkout");
    let mut raw_s = ProtoWriter::new();
    raw_s.write_bytes_field(1, &pprof_bytes);
    let mut series = ProtoWriter::new();
    series.write_bytes_field(1, &lbl.into_bytes());
    series.write_bytes_field(2, &raw_s.into_bytes());
    let mut push_req = ProtoWriter::new();
    push_req.write_bytes_field(1, &series.into_bytes());

    let basic = format!("Basic {}", BASE64_STD.encode("u:srv-secret"));
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/pyroscope/push.v1.PusherService/Push")
                .header("authorization", &basic)
                .header("content-type", "application/proto")
                .body(Body::from(push_req.into_bytes()))?,
        )
        .await?
        .0,
        StatusCode::OK
    );

    let push_json = json!({
        "series": [{
            "labels": [{"name": "service_name", "value": "web"}],
            "samples": [{"rawProfile": BASE64_STD.encode("a;b 5")}]
        }]
    })
    .to_string();
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/pyroscope/push.v1.PusherService/Push")
                .header("x-oneuptime-token", "srv-secret")
                .header("content-type", "application/json")
                .body(Body::from(push_json))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(buffer.rows_for_table("ProfileItemV3").len(), 3);
    assert_eq!(buffer.rows_for_table("ProfileSampleItemV3").len(), 4);

    // 2. Change Events (ingested + skipped)
    let (st, _, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/change-events/v1/ingest")
            .header("x-oneuptime-token", "srv-secret")
            .body(Body::from(
                r#"[{"title":"Deploy v2.1","service":"api"},{"no_title":true}]"#,
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let ce: Value = serde_json::from_slice(&b)?;
    assert_eq!(ce["ingested"], 1);
    assert_eq!(ce["skipped"], 1);
    assert_eq!(buffer.rows_for_table("ChangeEventV1").len(), 1);

    // 3. Security Events (OCSF, UDM, CrowdSec, NeuVector, generic via Basic & ?format=)
    let sec_events = json!([
        {
            "class_uid": 3002,
            "category_uid": 3,
            "message": "SSH login",
            "severity": "High",
            "actor": {"user": {"name": "alice"}},
            "src_endpoint": {"ip": "203.0.113.10"}
        },
        {
            "metadata": {"event_type": "USER_LOGIN"},
            "principal": {"user": {"userid": "bob"}, "ip": ["198.51.100.7"]},
            "security_result": [{"severity": "LOW"}, {"severity": "CRITICAL", "summary": "Suspicious UDM login"}]
        },
        {"scenario": "crowdsecurity/ssh-bf", "scenario_version": "0.1", "events_count": 6, "leakspeed": "10s", "capacity": 5,
         "source": {"ip": "192.0.2.44", "scope": "Ip", "value": "192.0.2.44"},
         "decisions": [{"type": "ban", "duration": "4h", "origin": "crowdsec", "scope": "Ip", "value": "192.0.2.44"}],
         "start_at": "2026-11-28T10:00:00Z", "stop_at": "2026-11-28T10:00:02Z"},
        {"cluster_name": "prod", "name": "Container.Suspicious.Process", "level": "Error", "reported_at": "2026-11-28T10:00:00Z",
         "host_name": "worker-1", "workload_name": "web", "workload_domain": "shop", "proc_name": "nc", "message": "NeuVector CVE", "client_ip": "192.0.2.88"},
        {"title": "Generic finding", "severity": "Low", "user": "carol", "ip": "192.0.2.99"}
    ])
    .to_string();
    // Filed under a service of the project's, which is one PostgreSQL knows.
    let pipeline = Pipeline::in_memory()?;
    let siem_state = state
        .clone()
        .with_otlp_service(Arc::clone(&pipeline.service));
    let siem = secondary::router(siem_state);
    store.upsert_key(TelemetryKeyPolicy::server(
        "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
        "11111111-1111-1111-1111-111111111111",
        "siem-secret",
    ));
    let siem_basic = format!("Basic {}", BASE64_STD.encode("u:siem-secret"));
    assert_eq!(
        send(
            &siem,
            Request::builder()
                .method(Method::POST)
                .uri("/security-events/v1/ingest")
                .header("authorization", &siem_basic)
                .body(Body::from(sec_events))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    let sec_rows = buffer.rows_for_table("SecurityEventItemV1");
    assert_eq!(sec_rows.len(), 5);
    assert_eq!(sec_rows[0]["message"], "SSH login");
    assert_eq!(sec_rows[0]["severityName"], "High");
    assert_eq!(sec_rows[0]["principalUser"], "alice");
    assert_eq!(sec_rows[0]["principalIp"], "203.0.113.10");
    assert!(
        sec_rows[0]["retentionDate"]
            .as_str()
            .is_some_and(|d| !d.is_empty() && !d.starts_with("1970-01-01")),
        "expected non-epoch retentionDate, got {:?}",
        sec_rows[0]["retentionDate"]
    );
    assert_eq!(sec_rows[1]["message"], "Suspicious UDM login");
    assert_eq!(sec_rows[1]["severityName"], "Critical");
    assert_eq!(sec_rows[1]["principalUser"], "bob");
    assert_eq!(sec_rows[1]["principalIp"], "198.51.100.7");
    assert_eq!(sec_rows[2]["principalIp"], "192.0.2.44");
    // Read as a CrowdSec connection reads it: its scenario as the Hub names it, its severity.
    assert_eq!(sec_rows[2]["vendorName"], "CrowdSec");
    assert_eq!(sec_rows[2]["ruleName"], "SSH Bruteforce");
    assert_eq!(sec_rows[2]["severityName"], "Medium");
    assert_eq!(
        sec_rows[2]["message"],
        "SSH Bruteforce from 192.0.2.44, banned for 4h"
    );
    assert_eq!(
        sec_rows[2]["attributes"]["crowdsec.alert_type"],
        "detection"
    );
    assert_eq!(sec_rows[3]["message"], "NeuVector CVE");
    assert_eq!(sec_rows[3]["principalIp"], "192.0.2.88");
    // Read as a NeuVector connection reads it: a runtime incident on its workload.
    assert_eq!(sec_rows[3]["vendorName"], "NeuVector");
    assert_eq!(sec_rows[3]["severityName"], "High");
    assert_eq!(
        sec_rows[3]["attributes"]["neuvector.workload.entity"],
        "shop/web"
    );
    assert_eq!(sec_rows[4]["message"], "Generic finding");
    assert_eq!(sec_rows[4]["principalUser"], "carol");
    assert_eq!(sec_rows[4]["principalIp"], "192.0.2.99");

    // 4. OpenLineage + dbt artifacts + Kubernetes Cost
    let (st, _, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/openlineage/api/v1/lineage")
            .header("authorization", "Bearer srv-secret")
            .body(Body::from(
                r#"{"eventType":"COMPLETE","job":{"namespace":"prod","name":"etl_orders"}}"#,
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&b)?["accepted"], 1);
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/openlineage/api/v1/lineage")
                .header("authorization", "Bearer srv-secret")
                .body(Body::from(r#"{"job":{}}"#))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    let (st, _, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/dbt/v1/artifacts")
            .header("authorization", "Bearer srv-secret")
            .body(Body::from(
                r#"{"project":"analytics","manifest":{"nodes":{"m1":{}},"sources":{"s1":{}}},"run_results":{"results":[{"status":"pass"}]}}"#,
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let dbt_sum: Value = serde_json::from_slice(&b)?;
    // `DbtIngestSummary`: nodes without a unique id and a name are no tables of dbt's.
    assert_eq!(dbt_sum["projectName"], "analytics");
    assert_eq!(dbt_sum["tables"], 0);
    assert_eq!(dbt_sum["tests"], 0);
    assert_eq!(dbt_sum["testResults"], 0);
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/dbt/v1/artifacts")
                .header("authorization", "Bearer srv-secret")
                .body(Body::from("{}"))?,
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
                .uri("/kubernetes-cost/ingest")
                .header("x-oneuptime-token", "srv-secret")
                .body(Body::from(
                    r#"{"clusterName":"prod-eks","allocations":[{"windowStart":"2026-12-19T08:00:00Z","windowEnd":"2026-12-19T09:00:00Z","namespace":"payments","totalCost":12.34}]}"#,
                ))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(buffer.rows_for_table("KubernetesCostAllocationV1").len(), 1);

    // 6. Fivetran HMAC-SHA256 webhook (200 valid, 403 mismatch) & Airbyte webhook
    let ft_body = br#"{"event":"sync_end","status":"SUCCESSFUL"}"#;
    let ft_sig = hmac_sha256_hex(b"srv-secret", ft_body);
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri(format!("/fivetran/v1/webhook/{srv_id}"))
                .header("x-fivetran-signature-256", &ft_sig)
                .body(Body::from(ft_body.as_slice()))?,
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
                .uri(format!("/fivetran/v1/webhook/{srv_id}"))
                .header("x-fivetran-signature-256", "deadbeef")
                .body(Body::from(ft_body.as_slice()))?,
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/airbyte/v1/webhook/srv-secret")
                .body(Body::from(r#"{"data":{"succeeded":true}}"#))?,
        )
        .await?
        .0,
        StatusCode::OK
    );

    // 7. OpAMP `/opamp/v1`: unpinned Server key, application/x-protobuf, max 1 MiB, ServerToAgent
    //    protobuf response. Without hosts kept, a host that names itself gets OneUptime's default
    //    for its system, which sends to this OneUptime with the host's own key.
    let opamp_uid = *b"host-uid-0000001";
    let mut host_name = ProtoWriter::new();
    host_name.write_string_field(1, "host.name");
    let mut host_name_value = ProtoWriter::new();
    host_name_value.write_string_field(1, "web-01");
    host_name.write_bytes_field(2, &host_name_value.into_bytes());
    let mut os_type = ProtoWriter::new();
    os_type.write_string_field(1, "os.type");
    let mut os_type_value = ProtoWriter::new();
    os_type_value.write_string_field(1, "linux");
    os_type.write_bytes_field(2, &os_type_value.into_bytes());
    let mut description = ProtoWriter::new();
    description.write_bytes_field(2, &host_name.into_bytes());
    description.write_bytes_field(2, &os_type.into_bytes());
    let mut agent_msg = ProtoWriter::new();
    agent_msg.write_bytes_field(1, &opamp_uid);
    agent_msg.write_varint_field(2, 7);
    agent_msg.write_bytes_field(3, &description.into_bytes());
    let (st, hdrs, resp_proto) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/telemetry/opamp/v1")
            .header("x-oneuptime-token", "srv-secret")
            .header("content-type", "application/x-protobuf")
            .body(Body::from(agent_msg.into_bytes()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/x-protobuf")
    );
    let mut pr = ProtoReader::new(&resp_proto);
    let mut got_uid: Option<Vec<u8>> = None;
    let mut got_remote_cfg: Option<Vec<u8>> = None;
    let mut got_caps: Option<u64> = None;
    while pr.has_remaining() {
        let (field, wt) = pr.read_tag()?;
        match (field, wt) {
            (1, 2) => got_uid = Some(pr.read_bytes()?.to_vec()),
            (3, 2) => got_remote_cfg = Some(pr.read_bytes()?.to_vec()),
            (7, 0) => got_caps = Some(pr.read_varint()?),
            _ => {
                return Err(format!(
                    "unexpected OpAMP ServerToAgent protobuf tag (field={field}, wt={wt})"
                )
                .into());
            }
        }
    }
    assert_eq!(got_uid.as_deref(), Some(opamp_uid.as_slice()));
    assert_eq!(got_caps, Some(0x23));
    let remote_cfg_bytes = got_remote_cfg.ok_or("expected field 3 remote_config")?;
    let mut rc = ProtoReader::new(&remote_cfg_bytes);
    let mut hash_len = 0usize;
    let mut config_map: Vec<u8> = Vec::new();
    while rc.has_remaining() {
        let (f, wt) = rc.read_tag()?;
        match (f, wt) {
            (1, 2) => config_map = rc.read_bytes()?.to_vec(),
            (2, 2) => {
                hash_len = rc.read_bytes()?.len();
            }
            _ => rc.skip_field(wt)?,
        }
    }
    let exporter = b"endpoint: ${env:ONEUPTIME_URL}/otlp";
    assert!(
        config_map.windows(exporter.len()).any(|w| w == exporter),
        "the default sends to this OneUptime"
    );
    assert_eq!(
        hash_len, 32,
        "OpAMP config_hash must be 32 raw SHA-256 bytes"
    );

    // An instance that is not 16 bytes is answered with an OpAMP error, not a config.
    let mut short_uid = ProtoWriter::new();
    short_uid.write_bytes_field(1, b"host-uid-001");
    let (st, _, resp_proto) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/opamp/v1")
            .header("x-oneuptime-token", "srv-secret")
            .header("content-type", "application/x-protobuf")
            .body(Body::from(short_uid.into_bytes()))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let mut pr = ProtoReader::new(&resp_proto);
    let mut error_response: Option<Vec<u8>> = None;
    while pr.has_remaining() {
        let (field, wt) = pr.read_tag()?;
        match (field, wt) {
            (2, 2) => error_response = Some(pr.read_bytes()?.to_vec()),
            (3, _) => return Err("an instance that is not 16 bytes is sent no config".into()),
            _ => pr.skip_field(wt)?,
        }
    }
    let error_response = error_response.ok_or("expected field 2 error_response")?;
    let refusal = b"instance_uid must be 16 bytes.";
    assert!(error_response.windows(refusal.len()).any(|w| w == refusal));

    // OpAMP errors: pinned key -> 422, non-protobuf -> 415, >1 MiB -> 413
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/opamp/v1")
                .header("x-oneuptime-token", "pinned-secret")
                .header("content-type", "application/x-protobuf")
                .body(Body::from(vec![0x0a, 0x01, b'a']))?,
        )
        .await?
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/opamp/v1")
                .header("x-oneuptime-token", "srv-secret")
                .header("content-type", "application/json")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/opamp/v1")
                .header("x-oneuptime-token", "srv-secret")
                .header("content-type", "application/x-protobuf")
                .body(Body::from(vec![0u8; OPAMP_MAX_BYTES + 1]))?,
        )
        .await?
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );

    // 8. Android agent log sessions (dSYM uploads: tests/dsym_upload.rs)
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/android-agent/v1/log-sessions")
                .header("x-oneuptime-token", "srv-secret")
                .body(Body::from(r#"{"hostName":"pixel-9","sessions":[]}"#))?,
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
                .uri("/android-agent/v1/log-sessions")
                .header("x-oneuptime-token", "srv-secret")
                .body(Body::from(r#"{"hostName":""}"#))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // 9. Internal Telemetry Writer (`/telemetry-writer/insert`, shed rate, queue size)
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/telemetry-writer/insert")
                .header("clusterkey", "wrong")
                .body(Body::from("{}"))?,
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
                .uri("/telemetry-writer/insert")
                .header("clusterkey", "cluster-secret-key-xyz")
                .body(Body::from(
                    r#"{"tableName":"LogItemV3","rows":[{"body":"from-writer"}]}"#
                ))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    // NDJSON insert (via x-clusterkey header)
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/telemetry-writer/insert")
                .header("x-clusterkey", "cluster-secret-key-xyz")
                .header("content-type", "application/x-ndjson")
                .body(Body::from(
                    "{\"tableName\":\"LogItemV3\"}\n{\"body\":\"ndjson-writer\"}\n"
                ))?,
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Only a table this server writes its rows to, named exactly: Node answers 503 for any other
    // name, and nothing is written.
    for table in [
        "LogItemV3Local",
        "LogItemV4",
        "logitemv3",
        "system.users",
        "LogItemV3 (body) VALUES",
        "LogItemV3 SELECT * FROM LogItemV3 --",
    ] {
        for (content_type, body) in [
            (
                "application/json",
                json!({ "tableName": table, "rows": [{ "body": "from-writer" }] }).to_string(),
            ),
            (
                "application/x-ndjson",
                format!(
                    "{}\n{{\"body\":\"ndjson-writer\"}}\n",
                    json!({ "tableName": table })
                ),
            ),
        ] {
            let (st, _, b) = send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri("/telemetry-writer/insert")
                    .header("clusterkey", "cluster-secret-key-xyz")
                    .header("content-type", content_type)
                    .body(Body::from(body))?,
            )
            .await?;
            assert_eq!(
                st,
                StatusCode::SERVICE_UNAVAILABLE,
                "{table} {content_type}"
            );
            assert_eq!(
                serde_json::from_slice::<Value>(&b)?["message"],
                format!("Unknown analytics table: {table}. If this writer pod is mid-rolling-upgrade, retries will succeed once it runs the newer image.")
            );
        }
    }

    // Saturated inflight gate -> 429 & shedCount increments
    state.shedding.set_writer_limits(0, 100);
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/telemetry-writer/insert")
                .header("clusterkey", "cluster-secret-key-xyz")
                .body(Body::from(r#"{"tableName":"LogItemV3","rows":[]}"#))?,
        )
        .await?
        .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    let (st, _, b) = send(
        &app,
        Request::builder()
            .uri("/metrics/telemetry-writer-shed-rate")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&b)?["shedCount"], 1);

    let (st, _, b) = send(
        &app,
        Request::builder()
            .uri("/telemetry/metrics/queue-size")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&b)?["queueSize"], 0);

    // Forwarding enabled -> 503
    state.shedding.set_writer_forwarding_enabled(true);
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/telemetry-writer/insert")
                .header("clusterkey", "cluster-secret-key-xyz")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );

    // Shedding on Fluent -> 429
    state.shedding.set_shed(IngestSignal::Logs, Some(10));
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/fluentd/v1/logs")
                .header("x-oneuptime-token", "srv-secret")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    Ok(())
}

#[tokio::test]
async fn secondary_fluent_syslog_mqtt_and_cloud_streams_edge_cases() -> TestResult {
    let (state, store, buf, _, oidc) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server(
        "k-e1",
        "proj-e",
        "e0e0e0e0-0000-4000-8000-000000000001",
    ));
    let mut browser_k = TelemetryKeyPolicy::browser("k-br-e", "proj-e", "br-edge");
    browser_k.allowed_origins = vec!["https://ok.test".to_string()];
    store.upsert_key(browser_k);
    store.upsert_cloud_stream(CloudStreamConnection::aws("fh-ok", "proj-e", "fh-key-ok"));
    let mut fh_dis = CloudStreamConnection::aws("fh-dis", "proj-e", "fh-key-dis");
    fh_dis.enabled = false;
    store.upsert_cloud_stream(fh_dis);
    store.upsert_cloud_stream(CloudStreamConnection::gcp(
        "ps-ok",
        "proj-e",
        "https://ou.test/pubsub-ok",
        "sa@proj.iam.gserviceaccount.com",
    ));
    let mut ps_dis = CloudStreamConnection::gcp(
        "ps-dis",
        "proj-e",
        "https://ou.test/pubsub-dis",
        "sa@proj.iam.gserviceaccount.com",
    );
    ps_dis.enabled = false;
    store.upsert_cloud_stream(ps_dis);
    oidc.register_token(
        "tok-ok",
        OidcClaims {
            audience: "https://ou.test/pubsub-ok".to_string(),
            email: "sa@proj.iam.gserviceaccount.com".to_string(),
        },
    );
    oidc.register_token(
        "tok-dis",
        OidcClaims {
            audience: "https://ou.test/pubsub-dis".to_string(),
            email: "sa@proj.iam.gserviceaccount.com".to_string(),
        },
    );
    oidc.register_token(
        "tok-unknown",
        OidcClaims {
            audience: "https://ou.test/unknown-aud".to_string(),
            email: "sa@proj.iam.gserviceaccount.com".to_string(),
        },
    );
    let app = secondary::router(state.clone());

    // 1. Fluent edge cases: non-UTF8, malformed JSON, empty body, primitive JSON, all severity texts
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/fluentd/v1/logs")
                .header("x-oneuptime-token", "e0e0e0e0-0000-4000-8000-000000000001")
                .body(Body::from(vec![0xffu8, 0xfe]))?,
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
                .uri("/fluentd/v1/logs")
                .header("x-oneuptime-token", "e0e0e0e0-0000-4000-8000-000000000001")
                .body(Body::from("{not-json"))?,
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
                .uri("/fluentd/v1/logs")
                .header("x-oneuptime-token", "e0e0e0e0-0000-4000-8000-000000000001")
                .body(Body::from("   "))?,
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
                .uri("/fluentd/v1/logs")
                .header("x-oneuptime-token", "e0e0e0e0-0000-4000-8000-000000000001")
                .body(Body::from(
                    r#"[42,{"level":"TRACE","message":123},{"level":"DEBUG","msg":"d"},{"level":"FATAL","log":"f"},{"level":"CUSTOM","body":"c"}]"#,
                ))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Top-level primitive JSON on Fluent
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/fluentd/v1/logs")
                .header("x-oneuptime-token", "e0e0e0e0-0000-4000-8000-000000000001")
                .body(Body::from("12345"))?,
        )
        .await?
        .0,
        StatusCode::OK
    );

    // 2. Syslog HTTP JSON array + RFC 3164/5424 parser edge cases (all months, severities, SD escapes, tags, CEF)
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/syslog/v1/logs")
                .header("x-oneuptime-token", "e0e0e0e0-0000-4000-8000-000000000001")
                .body(Body::from(
                    json!([
                        "<0>1 2026-01-01T00:00:00Z h1 app 10 ID47 [sd@1 k=\"v\"] fatal sd msg",
                        "<7>Feb  2 03:04:05 host1 app[9]: debug line",
                        "<14>Mar  3 03:04:05 lonelyword",
                        {"raw": "<11>Mar  3 03:04:05 host2 app: raw line"},
                        {"message": "<12>Apr  4 03:04:05 host3 app: msg line"},
                        999
                    ])
                    .to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    for (line, check_non_empty) in [
        ("<0>Jan  1 00:00:00 h a: emerg", true),
        ("<1>Feb  1 00:00:00 h a: alert", true),
        ("<2>Mar  1 00:00:00 h a: crit", true),
        ("<3>Apr  1 00:00:00 h a: err", true),
        ("<4>May  1 00:00:00 h a: warn", true),
        ("<5>Jun  1 00:00:00 h a: notice", true),
        ("<6>Jul  1 00:00:00 h a: info", true),
        ("<7>Aug  1 00:00:00 h a: debug", true),
        ("<14>Sep 10 01:02:03 h a: sep", true),
        ("<14>Oct 10 01:02:03 h a: oct", true),
        ("<14>Nov 10 01:02:03 h a: nov", true),
        ("<14>Dec 10 01:02:03 h a: dec", true),
        ("<14>Jan  5 01:02:03 CEF:0|Vendor|Prod|1|100|Event|5|src=1.2.3.4", true),
        ("<14>Jan  5 01:02:03 myapp[77]: no-host tag", true),
        ("<14>Jan  5 01:02:03 lonelytag:", true),
        ("<14>Jan  5 01:02:03 h1 app:inline msg", true),
        ("<14>Jan  5 01:02:03 h1 appname[42] space-tag msg", true),
        ("<14>Jan  5 01:02:03 h1 k=v kv-msg", true),
        ("<14>Jan  5 01:02:03 h1 bareword", true),
        ("<14>Jan  5 01:02:03 h1 baretag: ", true),
        ("<14>Jan  5 01:02:03 h1 [badpid: msg", true),
        ("<14>Jan  5 01:02:03 h1 app[abc]: non-numeric pid", true),
        ("<999>Jan  5 01:02:03 h1 a: bad pri", true),
        ("<165>1 2026-01-01T00:00:00Z h app 10 m [sd@1 k=\"a\\\"b\\\\c\\]d\" u=unquoted] [empty@2] body", true),
        ("<165>1 2026-01-01T00:00:00Z h app - - -", true),
        ("<165>1 2026-01-01T00:00:00Z h app - - [unterminated k=\"v", true),
        ("<165>1 2026-01-01T00:00:00Z h", true),
        ("<165>1 2026-01-01T00:00:00Z h app - - plain-no-sd", true),
        ("<165>1 2026-01-01T00:00:00Z h app - - [sd@1 k=\"h\u{00e9}llo\"] utf8", true),
        ("<165>1 2026-01-01T00:00:00Z h app - - [sd@1 k=\"v\"]", true),
        ("<14>Jan 99 00:00:00 h a: bad-day", true),
        ("<14>Jan  1 00:00:00 h app[]: empty-pid", true),
        ("   ", false),
    ] {
        let parsed = parse_syslog_message(line);
        assert_eq!(parsed.is_some(), check_non_empty, "line: {line}");
    }

    // 3. MQTT codec encode/decode edge cases + malformed packet errors + broker edge cases
    for bad in [
        &[][..],
        &[0x10],
        &[0x10, 0x80],                         // truncated remaining length
        &[0x10, 0x80, 0x80, 0x80, 0x80, 0x01], // > 4 byte remaining length
        &[0x30, 0xff, 0xff, 0x3f],             // exceeds MQTT_MAX_PACKET_BYTES
        &[0x10, 0x20, 0x00],                   // incomplete body
        &[0xf0, 0x00],                         // unknown type
        &[0x10, 0x04, 0x00, 0x02, b'X', b'Y'], // non-MQTT proto
        &[0x10, 0x08, 0x00, 0x04, b'M', b'Q', b'T', b'T', 0x05, 0x00], // wrong version 5
        &[
            0x10, 0x0d, 0x00, 0x04, b'M', b'Q', b'T', b'T', 0x04, 0x00, 0x00, 0x3c, 0x00, 0x05,
            b'x',
        ], // truncated bin payload
        &[0x32, 0x03, 0x00, 0x01, b't'],       // QoS 1 publish missing packet_id
        &[0x30, 0x01, 0x00],                   // truncated publish topic len
        &[0x82, 0x01, 0x00],                   // truncated subscribe
        &[0x82, 0x05, 0x00, 0x01, 0x00, 0x01, b'a'], // missing SUBSCRIBE QoS byte
        &[0x20, 0x01, 0x00],                   // truncated connack
        &[0x40, 0x01, 0x00],                   // truncated puback
        &[0x90, 0x01, 0x00],                   // truncated suback
        &[0xa2, 0x01, 0x00],                   // truncated unsubscribe
        &[0xb0, 0x01, 0x00],                   // truncated unsuback
    ] {
        assert!(MqttPacket::decode(bad).is_err(), "expected err for {bad:?}");
    }
    // What is written is read back as it was.
    for pkt in [
        MqttPacket::PingReq,
        MqttPacket::PingResp,
        MqttPacket::Disconnect,
        MqttPacket::ConnAck {
            session_present: true,
            return_code: MQTT_CONNACK_ACCEPTED,
        },
        MqttPacket::PubAck { packet_id: 42 },
        MqttPacket::SubAck {
            packet_id: 7,
            return_codes: vec![MQTT_SUBACK_FAILURE],
        },
        MqttPacket::Subscribe {
            packet_id: 8,
            topics: vec!["a/b".to_string()],
        },
        MqttPacket::Unsubscribe {
            packet_id: 8,
            topics: vec!["a/b".to_string(), "a/#".to_string()],
        },
        MqttPacket::UnsubAck { packet_id: 8 },
        MqttPacket::Publish {
            topic: "sensors/s1".to_string(),
            qos: 1,
            packet_id: Some(9),
            payload: vec![b'1'; 200], // exercises multi-byte remaining length encoding (> 127)
        },
    ] {
        let enc = pkt.encode();
        let (dec, used) = MqttPacket::decode(&enc)
            .map_err(|e| format!("failed to decode roundtrip packet: {e}"))?;
        assert_eq!(used, enc.len());
        assert_eq!(dec, pkt);
    }

    // Broker TCP edge cases: publish before CONNECT closes, double CONNECT closes, non-UTF8/complex JSON metric payloads
    let broker = Arc::new(MqttBroker::new(store.clone(), buf.clone(), 10));
    let tcp_l = TcpListener::bind("127.0.0.1:0").await?;
    let tcp_addr = tcp_l.local_addr()?;
    let (tx_stop, rx_stop) = tokio::sync::oneshot::channel();
    let srv_b = broker.clone();
    let tcp_task = tokio::spawn(async move {
        let _ = srv_b.serve_tcp(tcp_l, rx_stop).await;
    });

    // (a) Send PUBLISH before CONNECT -> broker closes cleanly
    {
        let mut s = TcpStream::connect(tcp_addr).await?;
        s.write_all(
            &MqttPacket::Publish {
                topic: "t".to_string(),
                qos: 0,
                packet_id: None,
                payload: b"1".to_vec(),
            }
            .encode(),
        )
        .await?;
        let mut tmp = [0u8; 8];
        assert_eq!(s.read(&mut tmp).await?, 0);
    }
    // (b) Send SUBSCRIBE before CONNECT, PINGREQ before CONNECT, malformed packet
    for pkt_bytes in [
        MqttPacket::Subscribe {
            packet_id: 1,
            topics: vec!["x".to_string()],
        }
        .encode(),
        MqttPacket::PingReq.encode(),
        vec![0xf0, 0x00],
    ] {
        let mut s = TcpStream::connect(tcp_addr).await?;
        s.write_all(&pkt_bytes).await?;
        let mut tmp = [0u8; 8];
        assert_eq!(s.read(&mut tmp).await?, 0);
    }
    // (c) Valid CONNECT, publish non-UTF8 + JSON with bool/nested/null/string + double CONNECT
    {
        let mut s = TcpStream::connect(tcp_addr).await?;
        s.write_all(
            &MqttPacket::Connect {
                client_id: "c-edge".to_string(),
                username: Some("e0e0e0e0-0000-4000-8000-000000000001".to_string()),
                password: None,
                will: None,
                keep_alive: 60,
            }
            .encode(),
        )
        .await?;
        let mut ack = [0u8; 4];
        s.read_exact(&mut ack).await?;
        assert_eq!(ack[3], MQTT_CONNACK_ACCEPTED);
        for payload in [
            vec![0xffu8, 0xfe],
            b"".to_vec(),
            b"\"just-a-string\"".to_vec(),
            b"[1, 2, 3]".to_vec(),
            b"true".to_vec(),
            br#"{"temp":21.5,"ok":true,"nested":{"v":2},"skip":"txt","arr":[1]}"#.to_vec(),
            br#"{"value":99}"#.to_vec(),
        ] {
            s.write_all(
                &MqttPacket::Publish {
                    topic: "oneuptime/iot/edge/telemetry".to_string(),
                    qos: 0,
                    packet_id: None,
                    payload,
                }
                .encode(),
            )
            .await?;
        }
        // Unexpected PubAck packet from client (ignored while authed)
        s.write_all(&MqttPacket::PubAck { packet_id: 1 }.encode())
            .await?;
        // Double CONNECT closes connection
        s.write_all(
            &MqttPacket::Connect {
                client_id: "c-edge".to_string(),
                username: Some("e0e0e0e0-0000-4000-8000-000000000001".to_string()),
                password: None,
                will: None,
                keep_alive: 60,
            }
            .encode(),
        )
        .await?;
        let mut tmp = [0u8; 8];
        assert_eq!(s.read(&mut tmp).await?, 0);
    }
    // (d) Disabled device credential, wrong password device credential (UUID), empty creds, disabled server key -> CONNACK rc=4
    let dev_dis_id = "55555555-5555-4555-8555-555555555555";
    let dev_act_id = "66666666-6666-4666-8666-666666666666";
    let dev_sec_ok = "77777777-7777-4777-8777-777777777777";
    let dev_sec_bad = "88888888-8888-4888-8888-888888888888";
    let mut dev_dis =
        IoTDeviceCredential::new(dev_dis_id, "proj-e", "fleet-a", "d-dis", dev_sec_ok);
    dev_dis.enabled = false;
    store.upsert_iot_device(dev_dis);
    store.upsert_iot_device(IoTDeviceCredential::new(
        dev_act_id, "proj-e", "fleet-a", "d-act", dev_sec_ok,
    ));
    let mut dis_srv = TelemetryKeyPolicy::server("k-dis-mqtt", "proj-e", "srv-dis-mqtt");
    dis_srv.enabled = false;
    store.upsert_key(dis_srv);
    for (u, p) in [
        (Some(dev_dis_id), Some(dev_sec_ok)),
        (Some(dev_act_id), Some(dev_sec_bad)),
        (None, None),
        (Some("srv-dis-mqtt"), None),
    ] {
        let mut s = TcpStream::connect(tcp_addr).await?;
        s.write_all(
            &MqttPacket::Connect {
                client_id: "c-bad".to_string(),
                username: u.map(ToString::to_string),
                password: p.map(|x| x.as_bytes().to_vec()),
                will: None,
                keep_alive: 30,
            }
            .encode(),
        )
        .await?;
        let mut ack = [0u8; 4];
        s.read_exact(&mut ack).await?;
        assert_eq!(ack[3], MQTT_CONNACK_BAD_CREDENTIALS);
    }
    // (e) Active device revoked mid-session -> publish closes connection
    {
        let mut s = TcpStream::connect(tcp_addr).await?;
        s.write_all(
            &MqttPacket::Connect {
                client_id: "c-rev-dev".to_string(),
                username: Some(dev_act_id.to_string()),
                password: Some(dev_sec_ok.as_bytes().to_vec()),
                will: None,
                keep_alive: 30,
            }
            .encode(),
        )
        .await?;
        let mut ack = [0u8; 4];
        s.read_exact(&mut ack).await?;
        assert_eq!(ack[3], MQTT_CONNACK_ACCEPTED);
        let mut dev_rev =
            IoTDeviceCredential::new(dev_act_id, "proj-e", "fleet-a", "d-act", dev_sec_ok);
        dev_rev.enabled = false;
        store.upsert_iot_device(dev_rev);
        s.write_all(
            &MqttPacket::Publish {
                topic: "oneuptime/fleet-a/d-act/metrics/temp".to_string(),
                qos: 0,
                packet_id: None,
                payload: b"1".to_vec(),
            }
            .encode(),
        )
        .await?;
        let mut tmp = [0u8; 8];
        assert_eq!(s.read(&mut tmp).await?, 0);
    }
    let _ = tx_stop.send(());
    let _ = tcp_task.await;

    // 4. AWS Firehose edge cases: missing key, disabled conn, >4MiB wire, bad gzip, malformed JSON,
    //    bad base64, corrupt gzip record, >8MiB gzip record, >8MiB raw record, plain-text log record,
    //    metric `name` field, missing body requestId fallback, buffer 503
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/aws-firehose/v1/logs")
                .header("x-amz-firehose-request-id", "hdr-req-1")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "fh-key-dis")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "fh-key-ok")
                .body(Body::from(vec![b'a'; FIREHOSE_MAX_WIRE_BYTES + 1]))?,
        )
        .await?
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "fh-key-ok")
                .header("content-encoding", "gzip")
                .body(Body::from("not-gz"))?,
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
                .uri("/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "fh-key-ok")
                .body(Body::from("{broken"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Invalid base64
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "fh-key-ok")
                .header("x-amz-firehose-request-id", "fh-bad-b64")
                .body(Body::from(r#"{"records":[{"data":"!!!"}]}"#))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Corrupt gzip record (starts with gzip magic 0x1f 0x8b)
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "fh-key-ok")
                .body(Body::from(
                    json!({"requestId": "fh-bad-gz", "records": [{"data": BASE64_STD.encode([0x1f, 0x8b, 0x08, 0x00, 0xff])}]})
                        .to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Gzip record exceeding 8 MiB decoded
    let mut gz_9m = GzEncoder::new(Vec::new(), Compression::fast());
    gz_9m.write_all(&vec![b'x'; 8 * 1024 * 1024 + 64])?;
    let gz_9m_bytes = gz_9m.finish()?;
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "fh-key-ok")
                .body(Body::from(
                    json!({"requestId": "fh-over-8m", "records": [{"data": BASE64_STD.encode(&gz_9m_bytes)}]})
                        .to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    // Gzipped HTTP Firehose body carrying a >8 MiB uncompressed raw base64 record -> 413
    let raw_9m_json = json!({
        "requestId": "fh-raw-over-8m",
        "records": [{"data": BASE64_STD.encode(vec![b'z'; 8 * 1024 * 1024 + 64])}]
    })
    .to_string();
    let mut gz_http_9m = GzEncoder::new(Vec::new(), Compression::fast());
    gz_http_9m.write_all(raw_9m_json.as_bytes())?;
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "fh-key-ok")
                .header("content-encoding", "gzip")
                .body(Body::from(gz_http_9m.finish()?))?,
        )
        .await?
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );

    // Batch of 5 x 7 MiB gzipped records exceeding 32 MiB total decoded ceiling
    let mut gz_7m = GzEncoder::new(Vec::new(), Compression::fast());
    gz_7m.write_all(&vec![b'y'; 7 * 1024 * 1024])?;
    let gz_7m_b64 = BASE64_STD.encode(gz_7m.finish()?);
    let five_recs = vec![json!({"data": gz_7m_b64}); 5];
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "fh-key-ok")
                .body(Body::from(
                    json!({"requestId": "fh-over-32m", "records": five_recs}).to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    // Plain-text log + JSON log on /aws-firehose/v1/logs, and metric with `name` field on /metrics
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "fh-key-ok")
                .header("x-amz-firehose-request-id", "fh-hdr-fallback")
                .body(Body::from(
                    json!({
                        "records": [
                            {"data": BASE64_STD.encode("plain text firehose line\n{\"message\":\"json line\"}\n")}
                        ]
                    })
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
                .uri("/aws-firehose/v1/metrics")
                .header("x-amz-firehose-access-key", "fh-key-ok")
                .body(Body::from(
                    json!({
                        "requestId": "fh-metric-name",
                        "records": [{"data": BASE64_STD.encode(r#"{"account_id":"123456789012","region":"us-east-1","namespace":"Custom/App","metric_name":"custom_m","dimensions":{},"timestamp":1700000000000,"value":{"sum":12.5,"count":1}}"#)}]
                    })
                    .to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Buffer 503 on Firehose logs & metrics
    buf.set_backpressure(Some(503));
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/aws-firehose/v1/logs")
                .header("x-amz-firehose-access-key", "fh-key-ok")
                .body(Body::from(
                    json!({"requestId": "fh-bp-l", "records": [{"data": BASE64_STD.encode("line")}]})
                        .to_string(),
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
                .uri("/aws-firehose/v1/metrics")
                .header("x-amz-firehose-access-key", "fh-key-ok")
                .body(Body::from(
                    json!({"requestId": "fh-bp-m", "records": [{"data": BASE64_STD.encode(r#"{"account_id":"123456789012","region":"us-east-1","namespace":"Custom/App","metric_name":"m","dimensions":{},"timestamp":1700000000000,"value":{"sum":1,"count":1}}"#)}]})
                        .to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    buf.set_backpressure(None);

    // 5. GCP Pub/Sub edge cases: missing token, bad token, unknown aud, disabled conn, >1MiB wire,
    //    bad JSON, missing messageId, bad base64, >512KiB data, jsonPayload + plain text, buffer 503
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/gcp-pubsub/v1/logs")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer nope")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer tok-unknown")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer tok-dis")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer tok-ok")
                .body(Body::from(vec![b'a'; PUBSUB_MAX_WIRE_BYTES + 1]))?,
        )
        .await?
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer tok-ok")
                .body(Body::from("{broken"))?,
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
                .uri("/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer tok-ok")
                .body(Body::from(r#"{"message":{"data":"YWJj"}}"#))?,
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
                .uri("/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer tok-ok")
                .body(Body::from(
                    r#"{"message":{"messageId":"   ","data":"YWJj"}}"#
                ))?,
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
                .uri("/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer tok-ok")
                .body(Body::from(
                    r#"{"message":{"messageId":"m-b64","data":"!!!"}}"#
                ))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let over_512k = BASE64_STD.encode(vec![b'a'; 512 * 1024 + 8]);
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer tok-ok")
                .body(Body::from(
                    json!({"message": {"messageId": "m-big", "data": over_512k}}).to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    // jsonPayload + plain-text, each with the level it says or none + buffer 503 release
    let stored = buf.rows_for_table("LogItemV3").len();
    for (mid, raw) in [
        ("m-jp", r#"{"jsonPayload":{"k":"v"},"severity":"ERROR"}"#),
        ("m-obj", r#"{"other":1}"#),
        (
            "m-def",
            r#"{"textPayload":"said nothing","severity":"DEFAULT"}"#,
        ),
        ("m-txt", "plain non-json pubsub body"),
    ] {
        assert_eq!(
            send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri("/gcp-pubsub/v1/logs")
                    .header("authorization", "Bearer tok-ok")
                    .body(Body::from(
                        json!({"message": {"messageId": mid, "data": BASE64_STD.encode(raw)}})
                            .to_string(),
                    ))?,
            )
            .await?
            .0,
            StatusCode::NO_CONTENT
        );
    }
    let levels: Vec<Value> = buf.rows_for_table("LogItemV3")[stored..]
        .iter()
        .map(|log| log["severityText"].clone())
        .collect();
    assert_eq!(
        levels,
        ["Error", "Unspecified", "Unspecified", "Unspecified"]
    );
    buf.set_backpressure(Some(503));
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/gcp-pubsub/v1/logs")
                .header("authorization", "Bearer tok-ok")
                .body(Body::from(
                    json!({"message": {"messageId": "m-bp", "data": BASE64_STD.encode("hi")}})
                        .to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    buf.set_backpressure(None);

    // 6. Azure Event Hubs edge cases: invalid JSON, direct object, top-level array, metric variants (total/maximum/minimum/count), log fallbacks
    let az = AzureEventHubsProcessor::new(buf.clone());
    let summary = az
        .process_records(
            "proj-e",
            &[
                b"not-json".as_slice(),
                br#"{"metricName":"m1","total":5.0}"#.as_slice(),
                br#"[{"metricName":"m4","count":2.0},{"category":"SecLogs"},{"rawOnly":true}]"#.as_slice(),
                br#"{"records":[{"metricName":"m2","maximum":9.0},{"metricName":"m3","minimum":1.0},{"operationName":"op1","resultDescription":"ok","level":"Warning"}]}"#.as_slice(),
                br#"{"records":[42]}"#.as_slice(),
            ],
        )
        .await?;
    assert_eq!(summary.metrics_written, 4);
    assert_eq!(summary.logs_written, 3);

    // 7. Vercel edge cases: malformed array, valid NDJSON, NDJSON with a line that is no record
    let bad_arr = b"[{broken";
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/vercel/v1/logs")
                .header("x-oneuptime-token", "e0e0e0e0-0000-4000-8000-000000000001")
                .header(
                    "x-vercel-signature",
                    hmac_sha1_hex(b"e0e0e0e0-0000-4000-8000-000000000001", bad_arr)
                )
                .body(Body::from(bad_arr.as_slice()))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let ndjson_ok = b"{\"message\":\"v1\"}\n{\"message\":\"v2\"}\n";
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/vercel/v1/logs")
                .header("x-oneuptime-token", "e0e0e0e0-0000-4000-8000-000000000001")
                .header(
                    "x-vercel-signature",
                    hmac_sha1_hex(b"e0e0e0e0-0000-4000-8000-000000000001", ndjson_ok)
                )
                .body(Body::from(ndjson_ok.as_slice()))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    let ndjson_bad = b"{\"message\":\"v1\"}\nnot-json\n";
    let stored = buf.rows_for_table("LogItemV3").len();
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/vercel/v1/logs")
                .header("x-oneuptime-token", "e0e0e0e0-0000-4000-8000-000000000001")
                .header(
                    "x-vercel-signature",
                    hmac_sha1_hex(b"e0e0e0e0-0000-4000-8000-000000000001", ndjson_bad)
                )
                .body(Body::from(ndjson_bad.as_slice()))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(buf.rows_for_table("LogItemV3").len(), stored + 1);

    Ok(())
}

#[tokio::test]
async fn secondary_pyroscope_specialized_feeds_and_writer_edge_cases() -> TestResult {
    let (state, store, _, _, _) = TelemetryState::in_memory();
    let valid_uuid = "11111111-2222-4333-8444-555555555555";
    store.upsert_key(TelemetryKeyPolicy::server(valid_uuid, "proj-s", "srv-spec"));
    let mut dis_k =
        TelemetryKeyPolicy::server("22222222-2222-4333-8444-555555555555", "proj-s", "srv-dis");
    dis_k.enabled = false;
    store.upsert_key(dis_k);
    store.upsert_key(TelemetryKeyPolicy::server("k-br-s", "proj-s", "br-spec"));
    store.set_cluster_key("cluster-spec-secret-999");
    let app = secondary::router(state.clone());
    // Security events are filed under a service of the project's, one PostgreSQL knows.
    let siem_project = "11111111-1111-1111-1111-111111111111";
    store.upsert_key(TelemetryKeyPolicy::server(
        "k-siem",
        siem_project,
        "srv-siem",
    ));
    let pipeline = Pipeline::in_memory()?;
    let siem_state = state
        .clone()
        .with_otlp_service(Arc::clone(&pipeline.service));
    let siem = secondary::router(siem_state);

    // 1. Pyroscope edge cases: Bearer auth, Basic user-only, multipart (valid + missing file),
    //    empty body, folded without counts, non-UTF8 invalid pprof, gzipped packed-varint pprof + unknown fields,
    //    Connect JSON invalid, Connect Proto app_name + unknown fields
    let mp_ok = "--p1\r\nContent-Disposition: form-data; name=\"profile\"; filename=\"p.txt\"\r\n\r\na;b 10\r\n--p1--\r\n";
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/pyroscope/ingest?name=svc%7Benv=prod%7D&format=folded")
                .header("authorization", "Bearer srv-spec")
                .header("content-type", "multipart/form-data; boundary=p1")
                .body(Body::from(mp_ok))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    let mp_nofile = "--p1\r\nContent-Disposition: form-data; name=\"k\"\r\n\r\nv\r\n--p1--\r\n";
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/pyroscope/ingest")
                .header(
                    "authorization",
                    format!("Basic {}", BASE64_STD.encode("srv-spec:")),
                )
                .header("content-type", "multipart/form-data; boundary=p1")
                .body(Body::from(mp_nofile))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    for (uri, body) in [
        ("/pyroscope/ingest", Bytes::new()),
        (
            "/pyroscope/ingest?format=folded",
            Bytes::from_static(b"no-count-here"),
        ),
        ("/pyroscope/ingest", Bytes::from_static(&[0xff, 0xfe, 0x00])),
    ] {
        assert_eq!(
            send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .header("x-oneuptime-token", "srv-spec")
                    .body(Body::from(body))?,
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST
        );
    }
    // Gzipped pprof with packed varint sample values (sf=2, swt=2) + unknown fields in Sample & Profile
    let mut samp = ProtoWriter::new();
    samp.write_bytes_field(2, &[10, 20]); // packed varints 10 + 20
    samp.write_varint_field(9, 1);
    let mut prof = ProtoWriter::new();
    prof.write_bytes_field(2, &samp.into_bytes());
    prof.write_string_field(6, "fn_a");
    prof.write_varint_field(9, 1);
    let mut gz_pprof = GzEncoder::new(Vec::new(), Compression::fast());
    gz_pprof.write_all(&prof.into_bytes())?;
    let gz_pprof_bytes = gz_pprof.finish()?;
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/pyroscope/ingest")
                .header("x-oneuptime-token", "srv-spec")
                .body(Body::from(gz_pprof_bytes))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Connect JSON invalid + Connect Proto with app_name + unknown fields
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/pyroscope/push.v1.PusherService/Push")
                .header("x-oneuptime-token", "srv-spec")
                .header("content-type", "application/json")
                .body(Body::from("{bad"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let mut lbl = ProtoWriter::new();
    lbl.write_string_field(1, "app_name");
    lbl.write_string_field(2, "billing");
    lbl.write_varint_field(9, 1);
    let mut rs = ProtoWriter::new();
    rs.write_bytes_field(1, b"fn1 5");
    rs.write_varint_field(9, 1);
    let mut ser = ProtoWriter::new();
    ser.write_bytes_field(1, &lbl.into_bytes());
    ser.write_bytes_field(2, &rs.into_bytes());
    ser.write_varint_field(9, 1);
    let mut pr = ProtoWriter::new();
    pr.write_bytes_field(1, &ser.into_bytes());
    pr.write_varint_field(9, 1);
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/pyroscope/push.v1.PusherService/Push")
                .header("x-oneuptime-token", "srv-spec")
                .header("content-type", "application/proto")
                .body(Body::from(pr.into_bytes()))?,
        )
        .await?
        .0,
        StatusCode::OK
    );

    // 2. Change Events edge cases: invalid JSON, single object, {"events": [..., 42]}, primitive JSON, bool attrs
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/change-events/v1/ingest")
                .header("x-oneuptime-token", "srv-spec")
                .body(Body::from(r#"{"title":"Single Deploy"}"#))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Pyroscope missing auth -> 401
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/pyroscope/ingest")
                .body(Body::from("a 1"))?,
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    // Security Events single object
    assert_eq!(
        send(
            &siem,
            Request::builder()
                .method(Method::POST)
                .uri("/security-events/v1/ingest")
                .header("x-oneuptime-token", "srv-siem")
                .body(Body::from(r#"{"title":"Single Sec Event"}"#))?,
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
                .uri("/change-events/v1/ingest")
                .header("x-oneuptime-token", "srv-spec")
                .body(Body::from("{bad"))?,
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
                .uri("/change-events/v1/ingest")
                .header("x-oneuptime-token", "srv-spec")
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
                .uri("/change-events/v1/ingest")
                .header("x-oneuptime-token", "srv-spec")
                .body(Body::from(
                    r#"{"events":[{"title":"Release","rollback":false,"count":2}, 123]}"#,
                ))?,
        )
        .await?
        .0,
        StatusCode::OK
    );

    // 3. Security Events edge cases: bad JSON, primitive JSON, {"events": [...]}, format header, fallbacks
    for body in ["{bad", "42"] {
        assert_eq!(
            send(
                &siem,
                Request::builder()
                    .method(Method::POST)
                    .uri("/security-events/v1/ingest")
                    .header("x-oneuptime-token", "srv-siem")
                    .body(Body::from(body))?,
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        send(
            &siem,
            Request::builder()
                .method(Method::POST)
                .uri("/security-events/v1/ingest")
                .header("x-oneuptime-token", "srv-siem")
                .header("x-oneuptime-security-event-format", "ocsf")
                .body(Body::from(r#"{"events":[{"activity_name":"Login"}]}"#,))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &siem,
            Request::builder()
                .method(Method::POST)
                .uri("/security-events/v1/ingest")
                .header("x-oneuptime-token", "srv-siem")
                .body(Body::from(
                    r#"[{"cluster_name":"c","workload_name":"w","message":"nv msg"},{"message":"gen msg"}]"#,
                ))?,
        )
        .await?
        .0,
        StatusCode::OK
    );

    // 4. OpenLineage, dbt, Kubernetes Cost validation edge cases
    for (uri, body) in [
        ("/openlineage/api/v1/lineage", "{bad"),
        ("/openlineage/api/v1/lineage", "42"),
        ("/dbt/v1/artifacts", "{bad"),
        ("/dbt/v1/artifacts", "[]"),
        ("/kubernetes-cost/ingest", "{bad"),
        ("/kubernetes-cost/ingest", "[]"),
        ("/kubernetes-cost/ingest", r#"{"allocations":[]}"#),
        ("/kubernetes-cost/ingest", r#"{"clusterName":"c"}"#),
    ] {
        assert_eq!(
            send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .header("x-oneuptime-token", "srv-spec")
                    .body(Body::from(body))?,
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST,
            "expected 400 for {uri} {body}"
        );
    }
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/openlineage/api/v1/lineage")
                .header("x-oneuptime-token", "srv-spec")
                .body(Body::from(r#"[{"job":{"namespace":"ns","name":"j1"}}]"#,))?,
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
                .uri("/kubernetes-cost/ingest")
                .header("x-oneuptime-token", "srv-spec")
                .body(Body::from(r#"{"clusterName":"c","allocations":[]}"#))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    let over_allocs = vec![json!({"totalCost": 1.0}); MAX_K8S_COST_ALLOCATIONS + 1];
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/kubernetes-cost/ingest")
                .header("x-oneuptime-token", "srv-spec")
                .body(Body::from(
                    json!({"clusterName": "c", "allocations": over_allocs}).to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // 6. Fivetran refusal paths: non-UUID, unknown UUID, disabled key, missing sig
    for uri in [
        "/fivetran/v1/webhook/not-a-uuid",
        "/fivetran/v1/webhook/99999999-2222-4333-8444-555555555555",
        "/fivetran/v1/webhook/22222222-2222-4333-8444-555555555555",
        &format!("/fivetran/v1/webhook/{valid_uuid}"),
    ] {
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
            StatusCode::FORBIDDEN
        );
    }

    // 7. OpAMP: bytes that are not an AgentToServer are a 400 (malformed tag, truncated uid,
    //    truncated seq, a field of the wrong wire type, a known message field sent as a number).
    for bad_proto in [
        vec![0x00u8],           // invalid field 0 tag
        vec![0x0a, 0x10, 0x01], // truncated instance_uid
        vec![0x10, 0x80],       // truncated sequence_num
        vec![0x1b],             // unsupported wire type 3
        vec![0x48, 0x2a],       // agent_disconnect (a message) sent as a varint
    ] {
        assert_eq!(
            send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri("/opamp/v1")
                    .header("x-oneuptime-token", "srv-spec")
                    .header("content-type", "application/x-protobuf")
                    .body(Body::from(bad_proto))?,
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST
        );
    }
    // An AgentToServer with fields this OneUptime does not know (skipped), or without an
    // instance, is one: answered 200, with an OpAMP error for the missing instance.
    let mut opamp_unknown_field = ProtoWriter::new();
    opamp_unknown_field.write_bytes_field(1, b"0123456789abcdef");
    opamp_unknown_field.write_varint_field(99, 42);
    let mut opamp_no_instance = ProtoWriter::new();
    opamp_no_instance.write_varint_field(2, 5);
    for opamp_ok in [opamp_unknown_field, opamp_no_instance] {
        assert_eq!(
            send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri("/opamp/v1")
                    .header("x-oneuptime-token", "srv-spec")
                    .header("content-type", "application/x-protobuf")
                    .body(Body::from(opamp_ok.into_bytes()))?,
            )
            .await?
            .0,
            StatusCode::OK
        );
    }

    // 8. Android invalid JSON
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/android-agent/v1/log-sessions")
                .header("x-oneuptime-token", "srv-spec")
                .body(Body::from("{bad"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // 9. Telemetry writer insert edge cases (`clusterkey` header, NDJSON/JSON validation errors)
    for (ct, body) in [
        ("application/x-ndjson", "   "),
        ("application/x-ndjson", "{bad\n"),
        ("application/x-ndjson", "{\"tableName\":\"\"}\n"),
        (
            "application/x-ndjson",
            "{\"tableName\":\"LogItemV3\"}\n{bad\n",
        ),
        ("application/json", "{bad"),
        ("application/json", "{\"tableName\":\"LogItemV3\"}"),
        ("application/json", "{\"tableName\":\"\",\"rows\":[]}"),
    ] {
        assert_eq!(
            send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri("/telemetry-writer/insert")
                    .header("clusterkey", "cluster-spec-secret-999")
                    .header("content-type", ct)
                    .body(Body::from(body))?,
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST,
            "writer validation failed for {ct} {body}"
        );
    }

    // 10. Ingestion disabled fast-paths across all secondary endpoints
    state.shedding.set_ingestion_disabled(true);
    for (uri, expected) in [
        ("/fluentd/v1/logs", StatusCode::OK),
        ("/syslog/v1/logs", StatusCode::OK),
        ("/aws-firehose/v1/logs", StatusCode::OK),
        ("/gcp-pubsub/v1/logs", StatusCode::NO_CONTENT),
        ("/vercel/v1/logs", StatusCode::OK),
        ("/pyroscope/ingest", StatusCode::OK),
        ("/pyroscope/push.v1.PusherService/Push", StatusCode::OK),
        ("/change-events/v1/ingest", StatusCode::OK),
        ("/security-events/v1/ingest", StatusCode::OK),
        ("/openlineage/api/v1/lineage", StatusCode::OK),
        ("/dbt/v1/artifacts", StatusCode::OK),
        ("/kubernetes-cost/ingest", StatusCode::OK),
        ("/fivetran/v1/webhook/any", StatusCode::OK),
        ("/airbyte/v1/webhook/any", StatusCode::OK),
        ("/dsyms/v1/upload", StatusCode::OK),
    ] {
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
            expected,
            "ingestion disabled on {uri}"
        );
    }

    Ok(())
}

#[test]
fn syslog_priorities_are_read_as_node_reads_them() {
    // Node's PRIORITY is /^<(\d{1,3})>/: one to three digits, so values up
    // to 999, and no sign; without it the whole line is the message.
    let header = "1 2003-10-11T22:14:15.003Z host app 12 ID47 - text";
    for (pri, read) in [
        ("<999>", Some((999, 124, 7))),
        ("<191>", Some((191, 23, 7))),
        ("<01>", Some((1, 0, 1))),
        ("<0>", Some((0, 0, 0))),
        ("<+1>", None),
        ("<1234>", None),
        ("<abc>", None),
        ("<>", None),
        ("<12", None),
        ("", None),
    ] {
        let line = format!("{pri}{header}");
        let parsed = parse_syslog_message(&line);
        let fields = parsed
            .as_ref()
            .map(|p| (p.priority, p.facility, p.severity, p.message.as_str()));
        let expected = match read {
            Some((p, f, s)) => (Some(p), Some(f), Some(s), "text"),
            // No priority: the version token does not read, nor does an
            // RFC 3164 header, so the line is the message.
            None if pri.is_empty() => (None, None, None, "text"),
            None => (None, None, None, line.as_str()),
        };
        assert_eq!(fields, Some(expected), "{line}");
    }
}

#[tokio::test]
async fn syslog_structured_data_lines_and_streams_are_read_as_pinned() -> TestResult {
    // Structured data and its message. Well-formed elements as Node's strict
    // reader reads them; the last two are malformed, which Node reads
    // differently (see parse_rfc5424_sd_and_msg): it drops an element that is
    // never closed, and one whose only parameter has no value.
    let header = "<165>1 2003-10-11T22:14:15.003Z host app 12 ID47 ";
    let cases = [
        (
            r#"[id a="x\ny" ="v" =w flag][] [b c="1"] msg"#,
            json!({"id": {"a": "x\\ny"}, "b": {"c": "1"}}),
            "msg",
        ),
        ("[id ] after", json!({"id": {}}), "after"),
        (
            "[id a=\"caf\u{e9} \u{2603}\" b=plain] tail",
            json!({"id": {"a": "caf\u{e9} \u{2603}", "b": "plain"}}),
            "tail",
        ),
        (
            r#"[id a="q\"uote\\ \]"] m"#,
            json!({"id": {"a": "q\"uote\\ ]"}}),
            "m",
        ),
        ("- plain message", json!({}), "plain message"),
        (
            r#"[id a="unterminated"#,
            json!({"id": {"a": "unterminated"}}),
            "",
        ),
        ("[a x] m", json!({"a": {}}), "m"),
    ];
    for (rest, structured_data, message) in cases {
        let line = format!("{header}{rest}");
        let parsed = parse_syslog_message(&line).ok_or("expected a message")?;
        assert_eq!(
            serde_json::to_value(&parsed.structured_data)?,
            structured_data,
            "{line}"
        );
        assert_eq!(parsed.message, message, "{line}");
    }
    // A nil timestamp is no time, and an RFC 3164 time that is not HH:MM:SS
    // leaves the header in the message, as Node reads them.
    let nil = parse_syslog_message("<165>1 - host app 12 ID47 - nil time").ok_or("nil")?;
    assert_eq!(
        (nil.timestamp, nil.hostname.as_deref(), nil.message.as_str()),
        (None, Some("host"), "nil time")
    );
    let bsd = parse_syslog_message("<13>Oct 11 22-14-15 host msg").ok_or("bsd")?;
    assert_eq!(
        (bsd.priority, bsd.hostname.as_deref(), bsd.message.as_str()),
        (Some(13), None, "Oct 11 22-14-15 host msg")
    );

    // Over HTTP, UDP and TCP a blank line or item is no message.
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k-sl", "proj-sl", "srv-sl"));
    let app = secondary::router(state);
    for body in [r#"["", "<13>one"]"#, "\n<13>one\n\n"] {
        let (status, _, answer) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/syslog/v1/logs")
                .header("x-oneuptime-token", "srv-sl")
                .body(Body::from(body))?,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::from_slice::<Value>(&answer)?,
            json!({"ingested": 1})
        );
    }
    let listener = SyslogListener::new("proj-sl", buffer.clone());
    assert_eq!(listener.handle_udp_datagram(b"\n<13>one\n\n").await?, 1);

    // RFC 6587: an octet-counted frame, one that reads as nothing, then
    // lines; a count past 1 MiB, a count that is not a number and digits
    // with no space after them are read as lines.
    let before = buffer.rows_for_table("LogItemV3").len();
    assert_eq!(
        listener
            .handle_tcp_stream(ScriptedStream::of(b"7 <13>hi!1  \n<13>next\n"))
            .await?,
        2
    );
    for (stream, line) in [
        (&b"2000000 x\n"[..], "2000000 x"),
        (&b"12ab x\n"[..], "12ab x"),
        (&b"42\n"[..], "42"),
    ] {
        assert_eq!(
            listener
                .handle_tcp_stream(ScriptedStream::of(stream))
                .await?,
            1
        );
        let rows = buffer.rows_for_table("LogItemV3");
        assert_eq!(rows.last().and_then(|r| r["body"].as_str()), Some(line));
    }
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), before + 5);
    // A stream that breaks, is cut short inside a frame, or sends a line
    // that is not UTF-8 is refused, and nothing it sent is written.
    let broken = ScriptedStream(
        [
            Ok(b"<13>ok\n".to_vec()),
            Err(std::io::Error::other("connection reset")),
        ]
        .into(),
    );
    for stream in [
        broken,
        ScriptedStream::of(b"10 abc"),
        ScriptedStream::of(b"<13>ok\n1\xff x\n"),
    ] {
        assert!(listener.handle_tcp_stream(stream).await.is_err());
    }
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), before + 5);
    Ok(())
}

/// A stream that reads its chunks in turn and then ends; an `Err` chunk
/// breaks it there.
struct ScriptedStream(std::collections::VecDeque<std::io::Result<Vec<u8>>>);

impl ScriptedStream {
    fn of(bytes: &[u8]) -> Self {
        Self([Ok(bytes.to_vec())].into())
    }
}

impl tokio::io::AsyncRead for ScriptedStream {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(match self.0.pop_front() {
            Some(Ok(bytes)) => {
                buf.put_slice(&bytes);
                Ok(())
            }
            Some(Err(err)) => Err(err),
            None => Ok(()),
        })
    }
}

/// Opens an MQTT session over an in-memory stream and sends CONNECT;
/// answers the client end, the session and the CONNACK return code.
async fn mqtt_connect(
    broker: &Arc<MqttBroker>,
    username: Option<&str>,
    password: &str,
) -> Result<
    (
        tokio::io::DuplexStream,
        tokio::task::JoinHandle<std::io::Result<()>>,
        u8,
    ),
    Box<dyn std::error::Error>,
> {
    let (mut client, server) = tokio::io::duplex(1 << 20);
    let session = tokio::spawn({
        let broker = Arc::clone(broker);
        async move { broker.handle_stream(server).await }
    });
    let connect = MqttPacket::Connect {
        client_id: "edge".to_string(),
        username: username.map(ToString::to_string),
        password: Some(password.as_bytes().to_vec()),
        will: None,
        keep_alive: 30,
    };
    client.write_all(&connect.encode()).await?;
    let mut ack = [0u8; 4];
    client.read_exact(&mut ack).await?;
    Ok((client, session, ack[3]))
}

fn mqtt_publish(topic: &str, packet_id: u16, payload: &[u8]) -> Vec<u8> {
    MqttPacket::Publish {
        topic: topic.to_string(),
        qos: 1,
        packet_id: Some(packet_id),
        payload: payload.to_vec(),
    }
    .encode()
}

#[tokio::test]
async fn mqtt_sessions_end_and_publish_as_pinned() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    let key_id = "aaaaaaaa-1111-4111-8111-111111111111";
    let key_secret = "aaaaaaaa-2222-4222-8222-222222222222";
    let dev_id = "aaaaaaaa-3333-4333-8333-333333333333";
    let dev_secret = "aaaaaaaa-4444-4444-8444-444444444444";
    store.upsert_key(TelemetryKeyPolicy::server(key_id, "proj-m", key_secret));
    store.upsert_iot_device(IoTDeviceCredential::new(
        dev_id, "proj-m", "fleet", "dev", dev_secret,
    ));
    let broker = Arc::new(MqttBroker::new(store.clone(), buffer.clone(), 8));

    // A username that is a UUID but no device's falls back to the key in
    // the password. A status that is not online or offline, and a value
    // that is not a finite number, write nothing.
    let (mut client, session, rc) = mqtt_connect(
        &broker,
        Some("aaaaaaaa-9999-4999-8999-999999999999"),
        key_secret,
    )
    .await?;
    assert_eq!(rc, MQTT_CONNACK_ACCEPTED);
    let metrics_before = buffer.rows_for_table("MetricItemV3").len();
    for (id, topic, payload) in [
        (1, "oneuptime/fleet/dev/status", &b"maybe"[..]),
        (2, "oneuptime/fleet/dev/metrics/temp", &b"NaN"[..]),
    ] {
        client.write_all(&mqtt_publish(topic, id, payload)).await?;
        let mut ack = [0u8; 4];
        client.read_exact(&mut ack).await?;
        assert_eq!(
            MqttPacket::decode(&ack)?.0,
            MqttPacket::PubAck { packet_id: id }
        );
    }
    assert_eq!(buffer.rows_for_table("MetricItemV3").len(), metrics_before);
    client.write_all(&MqttPacket::Disconnect.encode()).await?;
    session.await??;

    // A device or key deleted after CONNECT ends the session at its next
    // PUBLISH, with no PUBACK.
    for (username, password) in [(Some(dev_id), dev_secret), (None, key_secret)] {
        let (mut client, session, rc) = mqtt_connect(&broker, username, password).await?;
        assert_eq!(rc, MQTT_CONNACK_ACCEPTED);
        if username.is_some() {
            store.remove_iot_device(dev_id);
        } else {
            store.remove_key(key_id);
        }
        client
            .write_all(&mqtt_publish("oneuptime/fleet/dev/metrics/temp", 3, b"21"))
            .await?;
        let mut rest = Vec::new();
        client.read_to_end(&mut rest).await?;
        assert!(rest.is_empty(), "{username:?}");
        session.await??;
    }

    // A CONNECT whose client id is not UTF-8 is read like any other: it has a wrong password.
    let mut connect = MqttPacket::Connect {
        client_id: "zz".to_string(),
        username: None,
        password: Some(b"x".to_vec()),
        will: None,
        keep_alive: 30,
    }
    .encode();
    let at = connect
        .windows(2)
        .position(|w| w == b"zz")
        .ok_or("client id")?;
    connect[at..at + 2].copy_from_slice(&[0xff, 0xfe]);
    let (mut client, server) = tokio::io::duplex(1 << 20);
    let session = tokio::spawn({
        let broker = Arc::clone(&broker);
        async move { broker.handle_stream(server).await }
    });
    client.write_all(&connect).await?;
    let mut rest = Vec::new();
    client.read_to_end(&mut rest).await?;
    let refused = MqttPacket::ConnAck {
        session_present: false,
        return_code: MQTT_CONNACK_BAD_CREDENTIALS,
    };
    assert_eq!(rest, refused.encode());
    session.await??;

    // A packet that says it is larger than the limit ends the session too:
    // the head of a PUBLISH here, that says it is one byte larger.
    let tcp_listener = TcpListener::bind("127.0.0.1:0").await?;
    let tcp_addr = tcp_listener.local_addr()?;
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
    let tcp_task = tokio::spawn({
        let broker = Arc::clone(&broker);
        async move { broker.serve_tcp(tcp_listener, stop_rx).await }
    });
    let mut tcp = TcpStream::connect(tcp_addr).await?;
    tcp.write_all(&[0x30, 0x81, 0xc0, 0x08]).await?;
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), tcp.read_to_end(&mut rest)).await??;
    assert!(rest.is_empty());
    let _ = stop_tx.send(());
    tcp_task.await??;

    // Over WebSocket, the head of a message past the size limit ends the
    // session, with no will to publish.
    let ws_app = secondary::router_with_mqtt(state, Some(Arc::clone(&broker)));
    let ws_listener = TcpListener::bind("127.0.0.1:0").await?;
    let ws_addr = ws_listener.local_addr()?;
    let ws_task = tokio::spawn(async move { axum::serve(ws_listener, ws_app).await });
    let mut ws = TcpStream::connect(ws_addr).await?;
    ws.write_all(
        format!(
            "GET /mqtt HTTP/1.1\r\nHost: {ws_addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: mqtt\r\n\r\n"
        )
        .as_bytes(),
    )
    .await?;
    let mut upgrade = [0u8; 512];
    let n = ws.read(&mut upgrade).await?;
    assert!(std::str::from_utf8(&upgrade[..n])?.contains("101 Switching Protocols"));
    let mut head = vec![0x82, 0x80 | 127];
    head.extend_from_slice(&u64::try_from(secondary::MQTT_MAX_PACKET_BYTES + 1)?.to_be_bytes());
    head.extend_from_slice(&[0, 0, 0, 0]);
    ws.write_all(&head).await?;
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), ws.read_to_end(&mut rest)).await??;
    ws_task.abort();
    Ok(())
}

/// The change events route reads an entry as Node's `parseChangeEventIngestEntry` did: a date as
/// `new Date(text)` reads it, a number written as a string as no date, no release address of a
/// pipeline's, numbers as JavaScript writes them, and the time an event out of its window was
/// sent with as `String(date)` writes it.
#[tokio::test]
async fn the_change_events_route_reads_times_links_and_numbers_as_node_did() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server(
        "dddddddd-1111-4111-8111-111111111111",
        "proj-ce",
        "ce-secret",
    ));
    let app = secondary::router(state);
    let day = (chrono::Utc::now() - chrono::Duration::days(3))
        .format("%Y-%m-%d")
        .to_string();
    let body = json!([
        { "title": "Date only", "time": day },
        { "title": "Number in a string", "time": "1705314030" },
        {
            "title": "Links",
            "url": "https://example.com/r/1",
            "releaseUrl": "https://example.com/r/2",
            "attributes": { "big": 1e21 }
        },
        { "title": "Old", "time": "2020-01-01T00:00:00Z" }
    ]);
    let before = chrono::Utc::now();
    let (status, _, answer) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/change-events/v1/ingest")
            .header("x-oneuptime-token", "ce-secret")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&answer)
    );
    let rows = buffer.rows_for_table("ChangeEventV1");
    let row = |title: &str| {
        rows.iter()
            .find(|row| row["title"] == title)
            .cloned()
            .ok_or_else(|| format!("no row titled {title}: {rows:?}"))
    };
    let original = "oneuptime.original_time";

    let dated = row("Date only")?;
    assert_eq!(dated["time"], format!("{day} 00:00:00.000000000"));
    assert!(dated["attributes"].get(original).is_none());

    // Recorded as it arrived, with no time it was sent with.
    let numbered = row("Number in a string")?;
    let at = chrono::NaiveDateTime::parse_from_str(
        numbered["time"].as_str().ok_or("a time")?,
        "%Y-%m-%d %H:%M:%S%.f",
    )?
    .and_utc();
    assert!(at >= before - chrono::Duration::seconds(1), "{at}");
    assert!(numbered["attributes"].get(original).is_none());

    let links = row("Links")?;
    assert_eq!(
        links["attributes"],
        json!({ "big": "1e+21", "oneuptime.change.source": "api" })
    );

    let old = row("Old")?;
    assert_eq!(
        old["attributes"][original],
        "Wed Jan 01 2020 00:00:00 GMT+0000 (Coordinated Universal Time)"
    );
    Ok(())
}

/// A telemetry writer that refuses the next `refusals` batches, as a full one
/// does, and then takes them.
struct RefusingWriter {
    refusals: parking_lot::Mutex<usize>,
    taken: Arc<MemoryIngestBuffer>,
}

#[async_trait::async_trait]
impl IngestBuffer for RefusingWriter {
    async fn append(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        let refused = {
            let mut left = self.refusals.lock();
            let refused = *left > 0;
            *left = left.saturating_sub(1);
            refused
        };
        if refused {
            return Err(ClickHouseError::Backpressure {
                status_code: 503,
                used_bytes: 0,
                incoming_bytes: record.payload.len() as u64,
                max_bytes: 0,
            });
        }
        self.taken.append(record).await
    }

    async fn read_pending(&self) -> Result<Vec<WalRecord>, ClickHouseError> {
        self.taken.read_pending().await
    }

    fn buffered_bytes(&self) -> u64 {
        self.taken.buffered_bytes()
    }
}

#[tokio::test]
async fn an_mqtt_publish_the_writer_refuses_is_not_acknowledged_so_the_device_sends_it_again(
) -> TestResult {
    let (_state, store, _, _, _) = TelemetryState::in_memory();
    let key_secret = "bbbbbbbb-2222-4222-8222-222222222222";
    store.upsert_key(TelemetryKeyPolicy::server(
        "bbbbbbbb-1111-4111-8111-111111111111",
        "proj-r",
        key_secret,
    ));
    let taken = Arc::new(MemoryIngestBuffer::new());
    let writer = Arc::new(RefusingWriter {
        refusals: parking_lot::Mutex::new(2),
        taken: Arc::clone(&taken),
    });
    let broker = Arc::new(MqttBroker::new(store.clone(), writer, 8));

    // Refused at QoS 1 and at QoS 2: no PUBACK and no PUBREC, and the session
    // ends, as Node's broker closed a client whose publish its queue refused.
    for qos in [1u8, 2] {
        let (mut client, session, rc) = mqtt_connect(&broker, None, key_secret).await?;
        assert_eq!(rc, MQTT_CONNACK_ACCEPTED);
        let publish = MqttPacket::Publish {
            topic: "oneuptime/fleet/dev/metrics/temp".to_string(),
            qos,
            packet_id: Some(7),
            payload: b"21".to_vec(),
        };
        client.write_all(&publish.encode()).await?;
        let mut rest = Vec::new();
        tokio::time::timeout(Duration::from_secs(10), client.read_to_end(&mut rest)).await??;
        assert!(rest.is_empty(), "QoS {qos}: {rest:?}");
        session.await??;
    }
    assert!(taken.rows_for_table("MetricItemV3").is_empty());

    // Sent again once the writer takes it: acknowledged, and kept.
    let (mut client, session, rc) = mqtt_connect(&broker, None, key_secret).await?;
    assert_eq!(rc, MQTT_CONNACK_ACCEPTED);
    client
        .write_all(&mqtt_publish("oneuptime/fleet/dev/metrics/temp", 7, b"21"))
        .await?;
    let mut ack = [0u8; 4];
    client.read_exact(&mut ack).await?;
    assert_eq!(
        MqttPacket::decode(&ack)?.0,
        MqttPacket::PubAck { packet_id: 7 }
    );
    client.write_all(&MqttPacket::Disconnect.encode()).await?;
    session.await??;
    let rows = taken.rows_for_table("MetricItemV3");
    let kept: Vec<_> = rows
        .iter()
        .map(|row| (&row["name"], &row["value"]))
        .collect();
    assert_eq!(
        kept,
        [
            (&json!("temp"), &json!(21.0)),
            (&json!("iot_device_up"), &json!(1.0))
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_session_ended_over_a_refused_publish_still_publishes_its_last_will() -> TestResult {
    let (_state, store, _, _, _) = TelemetryState::in_memory();
    let key_secret = "cccccccc-2222-4222-8222-222222222222";
    store.upsert_key(TelemetryKeyPolicy::server(
        "cccccccc-1111-4111-8111-111111111111",
        "proj-w",
        key_secret,
    ));
    let taken = Arc::new(MemoryIngestBuffer::new());
    let writer = Arc::new(RefusingWriter {
        refusals: parking_lot::Mutex::new(1),
        taken: Arc::clone(&taken),
    });
    let broker = Arc::new(MqttBroker::new(store.clone(), writer, 8));
    let (mut client, server) = tokio::io::duplex(1 << 20);
    let session = tokio::spawn({
        let broker = Arc::clone(&broker);
        async move { broker.handle_stream(server).await }
    });
    let connect = MqttPacket::Connect {
        client_id: "gw-will".to_string(),
        username: None,
        password: Some(key_secret.as_bytes().to_vec()),
        will: Some((
            "oneuptime/fleet/gw-will/status".to_string(),
            b"offline".to_vec(),
        )),
        keep_alive: 30,
    };
    client.write_all(&connect.encode()).await?;
    let mut connack = [0u8; 4];
    client.read_exact(&mut connack).await?;
    assert_eq!(connack[3], MQTT_CONNACK_ACCEPTED);
    client
        .write_all(&mqtt_publish(
            "oneuptime/fleet/gw-will/metrics/temp",
            9,
            b"21",
        ))
        .await?;
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), client.read_to_end(&mut rest)).await??;
    assert!(rest.is_empty(), "{rest:?}");
    session.await??;
    // The refused reading is not kept; the will, taken as the session ended
    // without a DISCONNECT, is (aedes published it on such an end).
    let rows = taken.rows_for_table("MetricItemV3");
    assert!(!rows.iter().any(|row| row["name"] == "temp"), "{rows:?}");
    assert!(
        rows.iter()
            .any(|row| row["name"] == "iot_device_up" && row["value"] == 0.0),
        "{rows:?}"
    );
    Ok(())
}

#[derive(Debug)]
struct DownQueue;

#[async_trait::async_trait]
impl ou_ingest::auth::JobEnqueuer for DownQueue {
    async fn enqueue(
        &self,
        _job: &ou_jobs::EnqueueJob,
    ) -> Result<Option<i64>, ou_ingest::auth::JobEnqueueError> {
        Err(ou_ingest::auth::JobEnqueueError::Unavailable(
            "down".to_string(),
        ))
    }
    async fn enqueue_many(
        &self,
        _jobs: &[ou_jobs::EnqueueJob],
    ) -> Result<(), ou_ingest::auth::JobEnqueueError> {
        Err(ou_ingest::auth::JobEnqueueError::Unavailable(
            "down".to_string(),
        ))
    }
    async fn push_to_lists(
        &self,
        _queue: &str,
        _lists: &[ou_jobs::ListItems],
        _most: u32,
    ) -> Result<Vec<(String, u64)>, ou_ingest::auth::JobEnqueueError> {
        Err(ou_ingest::auth::JobEnqueueError::Unavailable(
            "down".to_string(),
        ))
    }
    async fn backlog_size(&self) -> Result<u64, ou_ingest::auth::JobEnqueueError> {
        Err(ou_ingest::auth::JobEnqueueError::Unavailable(
            "down".to_string(),
        ))
    }
}

fn post(uri: &str) -> axum::http::request::Builder {
    Request::builder().method(Method::POST).uri(uri)
}

#[tokio::test]
async fn cloud_streams_feeds_and_profiles_take_their_remaining_inputs_as_pinned() -> TestResult {
    let (mut state, store, buffer, _, oidc) = TelemetryState::in_memory();
    let key_id = "bbbbbbbb-1111-4111-8111-111111111111";
    store.upsert_key(TelemetryKeyPolicy::server(key_id, "proj-c", "srv-c"));
    store.upsert_key(TelemetryKeyPolicy::server("k-br-c", "proj-c", "br-c"));
    let app = secondary::router(state.clone());

    // A Pub/Sub connection that names no service account takes any sender
    // of a token for its audience.
    let mut any_sender = CloudStreamConnection::gcp(
        "ps-any",
        "proj-c",
        "https://ou.test/pubsub-any",
        "sa@proj.iam.gserviceaccount.com",
    );
    any_sender.expected_service_account = None;
    store.upsert_cloud_stream(any_sender);
    oidc.register_token(
        "tok-any",
        OidcClaims {
            audience: "https://ou.test/pubsub-any".to_string(),
            email: "anyone@other.iam.gserviceaccount.com".to_string(),
        },
    );
    let message = json!({"message": {"messageId": "m-any", "data": BASE64_STD.encode("hello")}});
    let (status, _, _) = send(
        &app,
        post("/gcp-pubsub/v1/logs")
            .header("authorization", "Bearer tok-any")
            .body(Body::from(message.to_string()))?,
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // On a Firehose metrics stream a line that is not JSON is skipped.
    store.upsert_cloud_stream(CloudStreamConnection::aws("fh-c", "proj-c", "fh-key-c"));
    let metrics_before = buffer.rows_for_table("MetricItemV3").len();
    let record = BASE64_STD.encode(
        "not json\n{\"account_id\":\"123456789012\",\"region\":\"us-east-1\",\"namespace\":\"Custom/App\",\"metric_name\":\"m\",\"dimensions\":{},\"timestamp\":1700000000000,\"value\":{\"sum\":1,\"count\":1}}",
    );
    let (status, _, _) = send(
        &app,
        post("/aws-firehose/v1/metrics")
            .header("x-amz-firehose-access-key", "fh-key-c")
            .body(Body::from(
                json!({"requestId": "r-1", "records": [{"data": record}]}).to_string(),
            ))?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        buffer.rows_for_table("MetricItemV3").len(),
        metrics_before + 1
    );

    // Fivetran and Airbyte record a body that is not JSON as {}.
    let body = b"not json";
    let signature = hmac_sha256_hex(b"srv-c", body);
    for request in [
        post(&format!("/fivetran/v1/webhook/{key_id}"))
            .header("x-fivetran-signature-256", &signature)
            .body(Body::from(body.as_slice()))?,
        post("/airbyte/v1/webhook/srv-c").body(Body::from(body.as_slice()))?,
    ] {
        let (status, _, answer) = send(&app, request).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&answer)?,
            json!({"accepted": 1})
        );
    }
    let recorded: Vec<(String, Value)> = state
        .side_effects
        .lock()
        .iter()
        .map(|r| (r.kind.clone(), r.payload.clone()))
        .collect();
    assert_eq!(
        recorded,
        [
            ("fivetran".to_string(), json!({})),
            ("airbyte".to_string(), json!({}))
        ]
    );

    // Pyroscope: Basic credentials that are both blank are no token; folded text with a line whose
    // count is not a number is refused, as is a gzip profile that does not inflate.
    let (status, _, _) = send(
        &app,
        post("/pyroscope/ingest?name=svc")
            .header("authorization", "Basic Og==")
            .body(Body::from("a;b 1"))?,
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, answer) = send(
        &app,
        post("/pyroscope/ingest?name=svc&format=folded")
            .header("x-oneuptime-token", "srv-c")
            .body(Body::from("a;b x\nc;d 2"))?,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let refusal = String::from_utf8_lossy(&answer);
    assert!(refusal.contains("frame;frame;frame <value>"), "{refusal}");
    let (status, _, _) = send(
        &app,
        post("/pyroscope/ingest?name=svc")
            .header("x-oneuptime-token", "srv-c")
            .body(Body::from(vec![0x1f, 0x8b, 0, 0, 0]))?,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Push over Connect JSON: only a string service_name names the
    // service; samples that are not base64, have no rawProfile or hold an
    // empty profile are skipped, as are series without labels or samples.
    let profiles_before = buffer.rows_for_table("ProfileItemV3").len();
    let push = json!({"series": [
        {
            "labels": [
                {"name": "service_name", "value": "svc-json"},
                {"name": "env", "value": "prod"},
                {"name": "service_name", "value": 5}
            ],
            "samples": [
                {"rawProfile": BASE64_STD.encode("fn1 5")},
                {"rawProfile": "!!"},
                {"other": 1},
                {"rawProfile": ""}
            ]
        },
        {"samples": []},
        {"labels": []}
    ]});
    for body in [push.to_string(), "{}".to_string()] {
        let (status, _, answer) = send(
            &app,
            post("/pyroscope/push.v1.PusherService/Push")
                .header("x-oneuptime-token", "srv-c")
                .header("content-type", "application/json")
                .body(Body::from(body))?,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(serde_json::from_slice::<Value>(&answer)?, json!({}));
    }
    let profiles = buffer.rows_for_table("ProfileItemV3");
    assert_eq!(profiles.len(), profiles_before + 1);
    assert_eq!(
        profiles
            .last()
            .map(|p| p["attributes"]["resource.service.name"].clone()),
        Some(json!("svc-json"))
    );

    // Push over protobuf: a label other than service_name or app_name
    // names nothing, and bytes that are not a PushRequest are refused.
    let mut label = ProtoWriter::new();
    label.write_string_field(1, "env");
    label.write_string_field(2, "prod");
    let mut sample = ProtoWriter::new();
    sample.write_bytes_field(1, b"fn1 5");
    let mut series = ProtoWriter::new();
    series.write_bytes_field(1, &label.into_bytes());
    series.write_bytes_field(2, &sample.into_bytes());
    let mut request = ProtoWriter::new();
    request.write_bytes_field(1, &series.into_bytes());
    for (body, expected) in [
        (request.into_bytes(), StatusCode::OK),
        (vec![0xff], StatusCode::BAD_REQUEST),
    ] {
        let (status, _, _) = send(
            &app,
            post("/pyroscope/push.v1.PusherService/Push")
                .header("x-oneuptime-token", "srv-c")
                .header("content-type", "application/proto")
                .body(Body::from(body))?,
        )
        .await?;
        assert_eq!(status, expected);
    }
    assert_eq!(
        buffer
            .rows_for_table("ProfileItemV3")
            .last()
            .map(|p| p["attributes"]["resource.service.name"].clone()),
        Some(json!("unknown"))
    );

    // The queue size, when the queue cannot be read, is Node's error
    // handler's answer: a 500 that says nothing of the store's error.
    state.job_enqueuer = Arc::new(DownQueue);
    let app = secondary::router(state);
    let (status, _, answer) = send(
        &app,
        Request::builder()
            .uri("/telemetry/metrics/queue-size")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(
        (status, serde_json::from_slice::<Value>(&answer)?),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({ "error": "The server ran into a problem it could not explain, so this did not finish. Try again in a moment." })
        )
    );
    Ok(())
}

#[tokio::test]
async fn security_events_ingest_normalizes_cef_and_leef_lines_with_retention() -> TestResult {
    let (state, key_store, buffer, _, _) = TelemetryState::in_memory();
    key_store.upsert_key(TelemetryKeyPolicy::server(
        "sec-cef-id",
        "11111111-1111-1111-1111-111111111111",
        "sec-cef-key",
    ));
    let pipeline = Pipeline::in_memory()?;
    let app = secondary::router(state.with_otlp_service(Arc::clone(&pipeline.service)));

    let cef_body = "CEF:0|Security|ThreatManager|1.0|100|Worm Successfully Stopped|8|src=203.0.113.55 suser=mallory msg=Blocked lateral move";
    let (st_cef, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/security-events/v1/ingest")
            .header("x-oneuptime-token", "sec-cef-key")
            .body(Body::from(cef_body))?,
    )
    .await?;
    assert_eq!(st_cef, StatusCode::OK);

    let leef_body =
        "LEEF:1.0|Microsoft|MSExchange|4.0|15345|src=198.51.100.22\tusrName=dave\tsev=5";
    let (st_leef, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/security-events/v1/ingest")
            .header("x-oneuptime-token", "sec-cef-key")
            .body(Body::from(leef_body))?,
    )
    .await?;
    assert_eq!(st_leef, StatusCode::OK);

    let rows = buffer.rows_for_table("SecurityEventItemV1");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["severityName"], "High");
    assert_eq!(rows[0]["principalIp"], "203.0.113.55");
    assert_eq!(rows[0]["principalUser"], "mallory");
    assert_eq!(rows[0]["message"], "Blocked lateral move");
    assert!(rows[0]["retentionDate"]
        .as_str()
        .is_some_and(|d| !d.is_empty() && !d.starts_with("1970-01-01")));

    assert_eq!(rows[1]["principalIp"], "198.51.100.22");
    assert_eq!(rows[1]["principalUser"], "dave");
    assert!(rows[1]["retentionDate"]
        .as_str()
        .is_some_and(|d| !d.is_empty() && !d.starts_with("1970-01-01")));
    Ok(())
}

/// A device writes its lines in any language: each is logged as it was sent, and only a line that
/// starts with an English month has the old format's date.
#[tokio::test]
async fn syslog_lines_in_any_language_are_logged() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k1", "proj-1", "sec-key"));
    let app = secondary::router(state);

    let messages = [
        "Привет, это тестовое сообщение",
        "Καλημέρα κόσμε από το τείχος",
        "مرحبا بالعالم من جدار الحماية",
        "שלום עולם מחומת האש של הרשת",
        "火墙拒绝了来自外部的连接请求",
        "aé é é é é é é é é é é é",
        "🔥🔥🔥🔥🔥🔥🔥",
        "Окт 11 22:14:15 mymachine su: failed",
    ];
    let body: String = messages
        .iter()
        .map(|text| format!("<14>{text}\n"))
        .collect();
    let (status, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/syslog/v1/logs")
            .header("x-oneuptime-token", "sec-key")
            .body(Body::from(body))?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let logged: Vec<String> = buffer
        .rows_for_table("LogItemV3")
        .iter()
        .filter_map(|row| row["body"].as_str().map(str::to_string))
        .collect();
    assert_eq!(logged, messages);
    Ok(())
}

/// Syslog as the guide sends it (#16953): JSON with a list of messages, or with a text whose
/// lines are messages, plain or compressed.
#[tokio::test]
async fn syslog_is_read_from_json_as_the_guide_sends_it() -> TestResult {
    const GUIDE: &str =
        include_str!("../../../../../packages/App/FeatureSet/Docs/Content/en/telemetry/syslog.md");
    let (_, guide) = GUIDE.split_once("```json\n").ok_or("the guide's body")?;
    let (guide, _) = guide.split_once("\n```").ok_or("its end")?;
    let messages = serde_json::from_str::<Value>(guide)?["messages"].take();
    let lines: Vec<&str> = messages
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let lines = lines.join("\n");
    let compressed = |text: &str| -> std::io::Result<Vec<u8>> {
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(text.as_bytes())?;
        gz.finish()
    };

    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k-sj", "proj-sj", "syslog-key"));
    let app = secondary::router(state);
    let post = |body: Vec<u8>, is_compressed: bool| {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/syslog/v1/logs")
            .header("x-oneuptime-token", "syslog-key")
            .header("content-type", "application/json; charset=utf-8");
        if is_compressed {
            request = request.header("content-encoding", "gzip");
        }
        request.body(Body::from(body))
    };
    for (body, is_compressed) in [
        (guide.as_bytes().to_vec(), false),
        (messages.to_string().into_bytes(), false),
        (json!({ "message": lines }).to_string().into_bytes(), false),
        (
            json!([{ "syslog": lines }, 5]).to_string().into_bytes(),
            false,
        ),
        (compressed(&lines)?, true),
        (compressed(guide)?, true),
    ] {
        let (status, _, answer) = send(&app, post(body, is_compressed)?).await?;
        assert_eq!(status, StatusCode::OK, "{answer:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&answer)?,
            json!({ "ingested": 2 })
        );
        let mut logs: Vec<Value> = buffer
            .rows_for_table("LogItemV3")
            .iter()
            .map(|row| {
                let of = |name: &str| &row["attributes"][name];
                json!([
                    row["body"],
                    row["severityText"],
                    of("syslog.severity.name"),
                    of("syslog.hostname"),
                    of("syslog.appName"),
                    of("resource.service.name"),
                ])
            })
            .collect();
        logs.sort_by_key(Value::to_string);
        assert_eq!(
            logs,
            [
                json!([
                    "502 on /api/login",
                    "Error",
                    "critical",
                    "web-01",
                    "nginx",
                    "nginx"
                ]),
                json!([
                    "connection received from 10.0.0.12",
                    "Information",
                    "notice",
                    "db-01",
                    "postgres",
                    "postgres"
                ]),
            ]
        );
        let times = buffer.rows_for_table("LogItemV3");
        assert!(
            times
                .iter()
                .any(|row| row["time"].to_string().contains("2025-03-02 14:48:05.003")),
            "{times:?}"
        );
        buffer.clear();
    }

    let no_messages = json!({ "error": "No syslog messages found in request." });
    let not_json = json!({ "error": BodyRefusal::NotJson.to_string() });
    for (body, refusal) in [
        ("", &no_messages),
        ("{}", &no_messages),
        ("[]", &no_messages),
        (r#"{"events":["<34>1 lost"]}"#, &no_messages),
        (r#"{"messages":["  ",7]}"#, &no_messages),
        (r#"{"messages":["<34>1 cut off"#, &not_json),
        ("<34>1 not JSON", &not_json),
        (r#""<34>1 a text""#, &not_json),
    ] {
        let (status, _, answer) = send(&app, post(body.as_bytes().to_vec(), false)?).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            &serde_json::from_slice::<Value>(&answer)?,
            refusal,
            "{body}"
        );
    }
    assert!(buffer.rows_for_table("LogItemV3").is_empty());
    Ok(())
}

/// A record as Fluentd's Kubernetes filter makes it (#16924): each field under the name the docs
/// give it, linked to its trace, and in the service the request names, or `Fluentd`.
#[tokio::test]
async fn a_fluentd_record_keeps_its_fields_its_trace_and_a_service() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k", "proj", "sec-key"));
    let app = secondary::router(state);
    let record = json!([{
        "log": "order failed",
        "stream": "stderr",
        "level": "error",
        "container_name": "web",
        "kubernetes": {
            "pod_name": "web-1",
            "namespace_name": "default",
            "labels": { "app": "web" },
        },
        "trace_id": "0af7651916cd43dd8448eb211c80319c",
        "span_id": "b7ad6b7169203331",
        "list": [1, 2],
    }]);
    for (header, service) in [(None, "Fluentd"), (Some("checkout"), "checkout")] {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/fluentd/v1/logs")
            .header("x-oneuptime-token", "sec-key")
            .header("content-type", "application/json");
        if let Some(name) = header {
            request = request.header("x-oneuptime-service-name", name);
        }
        let (status, _, _) = send(&app, request.body(Body::from(record.to_string()))?).await?;
        assert_eq!(status, StatusCode::OK);
        let row = buffer.rows_for_table("LogItemV3").pop().ok_or("a row")?;
        assert_eq!(row["body"], "order failed");
        assert_eq!(row["severityText"], "Error");
        assert_eq!(row["traceId"], "0af7651916cd43dd8448eb211c80319c");
        assert_eq!(row["spanId"], "b7ad6b7169203331");
        let attributes = row["attributes"].as_object().ok_or("its attributes")?;
        let fields: BTreeMap<&str, &str> = attributes
            .iter()
            .filter_map(|(name, value)| Some((name.strip_prefix("fluentd.")?, value.as_str()?)))
            .collect();
        assert_eq!(
            fields,
            BTreeMap::from([
                ("container_name", "web"),
                ("kubernetes.labels.app", "web"),
                ("kubernetes.namespace_name", "default"),
                ("kubernetes.pod_name", "web-1"),
                ("list", "[1,2]"),
                ("stream", "stderr"),
            ])
        );
        assert_eq!(attributes["oneuptime.service.name"], service);
    }
    // A request that holds no record is told so.
    for (content_type, nothing) in [
        ("application/json", "[]"),
        ("application/json", "{}"),
        ("application/json", ""),
        ("text/plain", " \n"),
    ] {
        let (status, _, body) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/fluentd/v1/logs")
                .header("x-oneuptime-token", "sec-key")
                .header("content-type", content_type)
                .body(Body::from(nothing))?,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{nothing:?}");
        let body: Value = serde_json::from_slice(&body)?;
        assert!(
            body["error"]
                .as_str()
                .is_some_and(|message| message
                    .starts_with("The request holds no log records OneUptime reads.")),
            "{body}"
        );
    }
    Ok(())
}

/// A secondary route reads its body only once its caller's key is accepted (Node's
/// `RequestBodyAfterAuthentication`): with no key, a key nobody holds or a key switched off, the
/// request is refused in the guard's words while its body - larger than any route takes - is
/// still unread; with the project's key the route reads the body, and refuses it as too large.
#[tokio::test]
async fn a_secondary_route_reads_no_body_before_its_key_is_accepted() -> TestResult {
    let (state, store, _, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k-open", "proj-1", "open-key"));
    let mut off = TelemetryKeyPolicy::server("k-off", "proj-1", "off-key");
    off.enabled = false;
    store.upsert_key(off);
    let app = secondary::router(state);
    let oversized = Bytes::from(vec![b'x'; 65 * 1024 * 1024]);
    let header = |key: &str| ("x-oneuptime-token".to_string(), key.to_string());
    let bearer = |key: &str| ("authorization".to_string(), format!("Bearer {key}"));
    let routes: Vec<(String, Credential)> = vec![
        ("/fluentd/v1/logs".into(), Box::new(move |key| header(key))),
        (
            "/telemetry/syslog/v1/logs".into(),
            Box::new(move |key| header(key)),
        ),
        (
            "/change-events/v1/ingest".into(),
            Box::new(move |key| header(key)),
        ),
        ("/dbt/v1/artifacts".into(), Box::new(move |key| bearer(key))),
        ("/opamp/v1".into(), Box::new(move |key| header(key))),
        (
            "/android-agent/v1/log-sessions".into(),
            Box::new(move |key| header(key)),
        ),
    ];
    for (path, credential) in &routes {
        let cases: [(Option<&str>, StatusCode, &str); 4] = [
            (None, StatusCode::UNAUTHORIZED, SECONDARY_MISSING),
            (
                Some("nobody-holds-this-key"),
                StatusCode::UNAUTHORIZED,
                SECONDARY_INVALID,
            ),
            (
                Some("off-key"),
                StatusCode::UNPROCESSABLE_ENTITY,
                SECONDARY_DISABLED,
            ),
            (Some("open-key"), StatusCode::PAYLOAD_TOO_LARGE, ""),
        ];
        for (key, status, message) in cases {
            let mut req = Request::builder().method(Method::POST).uri(path.as_str());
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
    // An Airbyte webhook's key is in its URL.
    for (key, status) in [
        ("nobody-holds-this-key", StatusCode::UNAUTHORIZED),
        ("off-key", StatusCode::UNPROCESSABLE_ENTITY),
        ("open-key", StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/airbyte/v1/webhook/{key}"))
            .body(Body::from(oversized.clone()))?;
        let got = app.clone().oneshot(req).await?.status();
        assert_eq!(got, status, "airbyte {key}");
    }
    Ok(())
}

/// What `app` answers, over a real connection, a request whose body comes in chunks with no
/// length - `sent` of it, and never the chunk that ends it: an answer that comes was given with
/// the rest of the body unread. `None` when none came, the server still waiting for more of it.
async fn answer_with_the_rest_unsent(
    app: axum::Router,
    head: &str,
    sent: &[u8],
) -> Result<Option<(u16, Value)>, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });
    let (mut reading, mut writing) = TcpStream::connect(address).await?.into_split();
    let mut request = head.as_bytes().to_vec();
    for chunk in sent.chunks(16 * 1024) {
        request.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        request.extend_from_slice(chunk);
        request.extend_from_slice(b"\r\n");
    }
    // Written beside the read, and held open after: the body never ends.
    let writer = tokio::spawn(async move {
        let _ = writing.write_all(&request).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(writing);
    });
    let mut answer: Vec<u8> = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), async {
        let mut buffer = [0u8; 8192];
        while complete_answer_length(&answer).is_none_or(|length| answer.len() < length) {
            match reading.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => answer.extend_from_slice(&buffer[..read]),
            }
        }
    })
    .await;
    writer.abort();
    server.abort();
    let text = String::from_utf8_lossy(&answer).into_owned();
    let Some(status) = text
        .strip_prefix("HTTP/1.1 ")
        .and_then(|rest| rest.get(..3))
        .and_then(|code| code.parse::<u16>().ok())
    else {
        return Ok(None);
    };
    let body = text
        .split_once("\r\n\r\n")
        .and_then(|(_, body)| serde_json::from_str(body).ok())
        .unwrap_or(Value::Null);
    Ok(Some((status, body)))
}

/// How long an answer is - its head and the body its Content-Length gives - once its head is in.
fn complete_answer_length(answer: &[u8]) -> Option<usize> {
    let head_end = answer.windows(4).position(|four| four == b"\r\n\r\n")? + 4;
    let head = String::from_utf8_lossy(&answer[..head_end]).to_ascii_lowercase();
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    Some(head_end + length)
}

/// A request line and headers announcing a body sent in chunks, with `extra` headers.
fn chunked_head(path: &str, extra: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nHost: oneuptime.test\r\nTransfer-Encoding: chunked\r\n{extra}\r\n"
    )
}

/// A cloud stream's sender is known before a byte of its body is read (Node's
/// `readCloudStreamBody`): a Firehose delivery with a key of no connection, or a Pub/Sub push
/// whose token holds none, is refused while its body has not even been sent; a known sender's
/// body is read no further than a delivery may be - 4 MiB for Firehose, 1 MiB for Pub/Sub - and
/// refused at the chunk that passes it, with the rest unsent.
#[tokio::test]
async fn a_cloud_streams_sender_is_known_before_its_body_is_read() -> TestResult {
    let (state, store, _buffer, _, oidc) = TelemetryState::in_memory();
    store.upsert_cloud_stream(CloudStreamConnection::aws("aws-1", "proj-1", "fh-secret"));
    store.upsert_cloud_stream(CloudStreamConnection::gcp(
        "gcp-1",
        "proj-1",
        "gcp-aud-key",
        "push@proj.iam.gserviceaccount.com",
    ));
    oidc.register_token(
        "good-oidc-jwt",
        OidcClaims {
            audience: "gcp-aud-key".to_string(),
            email: "push@proj.iam.gserviceaccount.com".to_string(),
        },
    );
    let app = secondary::router(state);

    let (status, answer) = answer_with_the_rest_unsent(
        app.clone(),
        &chunked_head(
            "/aws-firehose/v1/metrics",
            "x-amz-firehose-access-key: no-connections-key\r\n",
        ),
        b"",
    )
    .await?
    .ok_or("a delivery with a wrong key waited for its body")?;
    assert_eq!(status, 401);
    assert_eq!(answer["errorMessage"], WRONG_STREAM_KEY_MESSAGE);

    let (status, answer) = answer_with_the_rest_unsent(
        app.clone(),
        &chunked_head(
            "/telemetry/aws-firehose/v1/logs",
            "x-amz-firehose-access-key: fh-secret\r\n",
        ),
        &vec![b'x'; FIREHOSE_MAX_WIRE_BYTES + 16 * 1024],
    )
    .await?
    .ok_or("a delivery past 4 MiB was read on")?;
    assert_eq!(status, 413);
    assert_eq!(answer["errorMessage"], FIREHOSE_TOO_LARGE_MESSAGE);

    for authorization in ["", "Authorization: Bearer not-a-token-of-any-key\r\n"] {
        let (status, answer) = answer_with_the_rest_unsent(
            app.clone(),
            &chunked_head("/gcp-pubsub/v1/logs", authorization),
            b"",
        )
        .await?
        .ok_or("a push with no key waited for its body")?;
        assert_eq!(status, 401, "{authorization}");
        assert_eq!(answer["error"], PUBSUB_WRONG_KEY_MESSAGE);
    }

    let (status, answer) = answer_with_the_rest_unsent(
        app,
        &chunked_head(
            "/telemetry/gcp-pubsub/v1/logs",
            "Authorization: Bearer good-oidc-jwt\r\n",
        ),
        &vec![b'x'; PUBSUB_MAX_WIRE_BYTES + 16 * 1024],
    )
    .await?
    .ok_or("a push past 1 MiB was read on")?;
    assert_eq!(status, 413);
    assert_eq!(answer["error"], PUBSUB_TOO_LARGE_MESSAGE);
    Ok(())
}

/// A Fivetran delivery's body is read only to check the signature over it, of a delivery whose
/// URL names a key that is there and that carries a signature (`verifyFivetranDelivery`): one
/// whose URL names no key, or that carries no signature, is refused with its body unsent; a
/// delivery signed with the key is read and taken.
#[tokio::test]
async fn a_fivetran_delivery_is_read_only_once_its_key_and_signature_are_there() -> TestResult {
    const KEY_ID: &str = "6f1d4f62-8d6a-4b8e-9d8e-2f0f3c1b5a7e";
    let (state, store, _buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server(
        KEY_ID,
        "proj-1",
        "fivetran-webhook-secret",
    ));
    let app = secondary::router(state);
    let refusal = "This delivery is not signed with the ingestion key the URL names. Set the Fivetran webhook's secret to the ingestion key whose ID is in the URL.";

    for (path, extra) in [
        (
            "/fivetran/v1/webhook/0b8f2a8e-5c4d-4f6e-8a1b-3c2d1e0f9a8b".to_string(),
            "x-fivetran-signature-256: 00\r\n",
        ),
        (format!("/fivetran/v1/webhook/{KEY_ID}"), ""),
    ] {
        let (status, answer) =
            answer_with_the_rest_unsent(app.clone(), &chunked_head(&path, extra), b"")
                .await?
                .ok_or("a delivery naming no key, or unsigned, waited for its body")?;
        assert_eq!(status, 403, "{path}");
        assert_eq!(answer["message"], refusal);
    }

    let delivery = br#"{"event":"sync_end","data":{"status":"SUCCESSFUL"}}"#;
    let signature = hmac_sha256_hex(b"fivetran-webhook-secret", delivery);
    let (status, _, body) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri(format!("/telemetry/fivetran/v1/webhook/{KEY_ID}"))
            .header("x-fivetran-signature-256", signature)
            .body(Body::from(delivery.to_vec()))?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(serde_json::from_slice::<Value>(&body)?["accepted"], 1);
    Ok(())
}

const SECONDARY_MISSING: &str = ou_telemetry::auth::MISSING_INGESTION_TOKEN_MESSAGE;
const SECONDARY_INVALID: &str = ou_telemetry::auth::INVALID_INGESTION_TOKEN_MESSAGE;
const SECONDARY_DISABLED: &str = ou_telemetry::auth::DISABLED_INGESTION_KEY_MESSAGE;

/// How a route's client sends a key: the header it names and its value.
type Credential = Box<dyn Fn(&str) -> (String, String)>;

#[tokio::test]
async fn tcp_syslog_flushes_persistent_stream_before_eof_and_bounds_lines_and_connections(
) -> TestResult {
    let buffer = Arc::new(MemoryIngestBuffer::new());
    let syslog = Arc::new(
        SyslogListener::new("proj-persist", buffer.clone())
            .with_max_line_bytes(512)
            .with_tcp_flush_batch_rows(3)
            .with_tcp_flush_interval(Duration::from_millis(40))
            .with_tcp_idle_timeout(Duration::from_secs(5))
            .with_tcp_max_connections(1),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
    let srv = tokio::spawn({
        let syslog = Arc::clone(&syslog);
        async move { syslog.serve_tcp(listener, stop_rx).await }
    });

    // 1. Persistent TCP stream: send 1 line and keep the socket open; flush interval delivers it
    //    to ClickHouse BEFORE EOF!
    let mut persistent = TcpStream::connect(addr).await?;
    let line = b"<134>1 2026-03-01T12:00:00Z web-01 app 123 - - persistent-hello\n";
    persistent.write_all(line).await?;
    persistent.flush().await?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while buffer.rows_for_table("LogItemV3").is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        buffer.rows_for_table("LogItemV3").len(),
        1,
        "persistent TCP syslog row was not flushed before EOF"
    );

    // 2. Excess concurrent TCP connection beyond tcp_max_connections (1) is immediately closed.
    let mut rejected = TcpStream::connect(addr).await?;
    let mut probe_buf = [0u8; 8];
    let n = tokio::time::timeout(Duration::from_secs(2), rejected.read(&mut probe_buf)).await??;
    assert_eq!(n, 0, "excess TCP syslog connection should be dropped");

    // 3. Batch-size flush (3 rows) delivers immediately while keeping the socket open.
    for _ in 0..3 {
        persistent.write_all(line).await?;
    }
    persistent.flush().await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while buffer.rows_for_table("LogItemV3").len() < 4 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(buffer.rows_for_table("LogItemV3").len(), 4);

    drop(persistent);
    let _ = stop_tx.send(());
    let _ = srv.await;

    // 4. Oversized LF line (> 512 bytes) is rejected with WireCodecError::TooLarge without
    //    unbounded buffering.
    let err_buf = Arc::new(MemoryIngestBuffer::new());
    let bounded = SyslogListener::new("proj-bound", err_buf.clone()).with_max_line_bytes(512);
    let mut payload = line.to_vec();
    payload.extend_from_slice(b"<134>1 2026-03-01T12:00:00Z web-01 app 123 - - ");
    payload.extend(std::iter::repeat_n(b'x', 600));
    payload.push(b'\n');
    let err = bounded.handle_tcp_stream(payload.as_slice()).await;
    assert!(
        matches!(err, Err(WireCodecError::TooLarge { max_bytes: 512 })),
        "expected TooLarge, got {err:?}"
    );
    assert!(
        err_buf.rows_for_table("LogItemV3").is_empty(),
        "unflushed batch from errored stream must not be partially written"
    );

    // 5. Declared octet-count larger than max_line_bytes falls through to bounded LF framing
    //    (never allocating the declared size) and rejects if the line exceeds max_line_bytes.
    let mut huge_header_line = b"99999999 <134>".to_vec();
    huge_header_line.extend(std::iter::repeat_n(b'y', 600));
    huge_header_line.push(b'\n');
    let octet_err = bounded.handle_tcp_stream(huge_header_line.as_slice()).await;
    assert!(
        matches!(octet_err, Err(WireCodecError::TooLarge { max_bytes: 512 })),
        "expected TooLarge for oversized line with huge leading count, got {octet_err:?}"
    );
    Ok(())
}

#[derive(Debug)]
struct UnavailableOnceKeyStore {
    inner: Arc<dyn TelemetryKeyStore>,
    fail_current_key_once: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl TelemetryKeyStore for UnavailableOnceKeyStore {
    async fn find_key_by_secret(
        &self,
        secret: &str,
    ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError> {
        self.inner.find_key_by_secret(secret).await
    }

    async fn find_key_by_id(
        &self,
        id: &str,
    ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError> {
        self.inner.find_key_by_id(id).await
    }

    async fn current_key(
        &self,
        id: &str,
        secret_digest: &str,
    ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError> {
        if self
            .fail_current_key_once
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(IngestionKeyError::Unavailable(
                "transient datastore outage".to_string(),
            ));
        }
        self.inner.current_key(id, secret_digest).await
    }

    async fn find_iot_device(
        &self,
        credential_id: &str,
    ) -> Result<Option<IoTDeviceCredential>, IngestionKeyError> {
        self.inner.find_iot_device(credential_id).await
    }

    async fn find_cloud_stream(
        &self,
        provider: &str,
        access_key: &str,
    ) -> Result<Option<CloudStreamConnection>, IngestionKeyError> {
        self.inner.find_cloud_stream(provider, access_key).await
    }

    async fn admit_project(&self, project_id: &str) -> Result<(), IngestionKeyError> {
        self.inner.admit_project(project_id).await
    }

    async fn mark_key_used(&self, key_id: &str) {
        self.inner.mark_key_used(key_id).await;
    }

    async fn mark_device_connected(&self, credential_id: &str) {
        self.inner.mark_device_connected(credential_id).await;
    }

    fn verify_cluster_key(&self, presented: &str) -> bool {
        self.inner.verify_cluster_key(presented)
    }

    fn cluster_key_authorization(&self) -> Arc<ClusterKeyAuthorization> {
        self.inner.cluster_key_authorization()
    }

    fn rate_limiter(&self) -> Arc<dyn RpmRateLimiter> {
        self.inner.rate_limiter()
    }
}

#[tokio::test]
async fn mqtt_hardening_slowloris_timeout_over_limit_ws_malformed_and_unavailable_will(
) -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    let secret = "dddddddd-2222-4222-8222-222222222222";
    store.upsert_key(TelemetryKeyPolicy::server(
        "dddddddd-1111-4111-8111-111111111111",
        "proj-hardened",
        secret,
    ));

    // 1. Pre-CONNECT slowloris socket times out cleanly and releases its connection slot.
    let broker = Arc::new(
        MqttBroker::new(store.clone(), buffer.clone(), 1)
            .with_connect_timeout(Duration::from_millis(60))
            .with_idle_timeout(Duration::from_millis(80)),
    );
    let (mut silent_client, server_side) = tokio::io::duplex(4096);
    let session = tokio::spawn({
        let broker = Arc::clone(&broker);
        async move { broker.handle_stream(server_side).await }
    });
    let mut eof = [0u8; 4];
    let read_n =
        tokio::time::timeout(Duration::from_secs(2), silent_client.read(&mut eof)).await??;
    assert_eq!(read_n, 0, "slowloris pre-CONNECT socket should be closed");
    session.await??;
    assert_eq!(broker.active_connections(), 0);

    // 2. A session with keep_alive = 0 holds its slot, however long it is quiet (#18031).
    let (mut idle_client, server_side) = tokio::io::duplex(4096);
    let idle_session = tokio::spawn({
        let broker = Arc::clone(&broker);
        async move { broker.handle_stream(server_side).await }
    });
    idle_client
        .write_all(
            &MqttPacket::Connect {
                client_id: "idle-zero-ka".to_string(),
                username: None,
                password: Some(secret.as_bytes().to_vec()),
                will: None,
                keep_alive: 0,
            }
            .encode(),
        )
        .await?;
    let mut ack = [0u8; 4];
    idle_client.read_exact(&mut ack).await?;
    assert_eq!(ack[3], MQTT_CONNACK_ACCEPTED);
    assert_eq!(broker.active_connections(), 1);

    // While slot 1 is occupied, an over_limit connection must NOT inflate active_connections
    // and must still return CONNACK_UNAVAILABLE on CONNECT.
    let (mut over_client, over_server) = tokio::io::duplex(4096);
    let over_session = tokio::spawn({
        let broker = Arc::clone(&broker);
        async move { broker.handle_stream(over_server).await }
    });
    over_client
        .write_all(
            &MqttPacket::Connect {
                client_id: "over-client".to_string(),
                username: None,
                password: Some(secret.as_bytes().to_vec()),
                will: None,
                keep_alive: 30,
            }
            .encode(),
        )
        .await?;
    let mut over_ack = [0u8; 4];
    over_client.read_exact(&mut over_ack).await?;
    assert_eq!(over_ack[3], MQTT_CONNACK_UNAVAILABLE);
    assert_eq!(broker.active_connections(), 1);
    over_session.await??;

    // Quiet for longer than a WebSocket may be, it is still answered, and frees slot 1 as it goes.
    tokio::time::sleep(Duration::from_millis(240)).await;
    idle_client.write_all(&MqttPacket::PingReq.encode()).await?;
    idle_client.read_exact(&mut eof[..2]).await?;
    assert_eq!(MqttPacket::decode(&eof[..2])?.0, MqttPacket::PingResp);
    drop(idle_client);
    idle_session.await??;
    assert_eq!(broker.active_connections(), 0);

    // 3. WebSocket `/mqtt`: malformed MQTT frame disconnects immediately (no decode stall).
    let ws_app = secondary::router_with_mqtt(
        state,
        Some(Arc::new(
            MqttBroker::new(store.clone(), buffer.clone(), 4)
                .with_connect_timeout(Duration::from_secs(10)),
        )),
    );
    let ws_listener = TcpListener::bind("127.0.0.1:0").await?;
    let ws_addr = ws_listener.local_addr()?;
    let (ws_stop_tx, ws_stop_rx) = tokio::sync::oneshot::channel::<()>();
    let ws_task = tokio::spawn(async move {
        let _ = axum::serve(ws_listener, ws_app)
            .with_graceful_shutdown(async move {
                let _ = ws_stop_rx.await;
            })
            .await;
    });

    let mut ws_stream = TcpStream::connect(ws_addr).await?;
    let upgrade_req = format!(
        "GET /mqtt HTTP/1.1\r\nHost: {ws_addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: mqtt\r\n\r\n"
    );
    ws_stream.write_all(upgrade_req.as_bytes()).await?;
    let mut hdr_buf = [0u8; 512];
    let n = ws_stream.read(&mut hdr_buf).await?;
    assert!(std::str::from_utf8(&hdr_buf[..n])?.contains("101 Switching Protocols"));

    // Send a masked binary WebSocket frame carrying a malformed MQTT packet (its length has
    // five bytes, and none follows that would make it a whole one).
    let malformed_mqtt: [u8; 6] = [0x10, 0xFF, 0xFF, 0xFF, 0xFF, 0x01];
    let mask: [u8; 4] = [0x12, 0x34, 0x56, 0x78];
    let mut frame = vec![0x82, 0x80 | (malformed_mqtt.len() as u8)];
    frame.extend_from_slice(&mask);
    for (idx, b) in malformed_mqtt.iter().enumerate() {
        frame.push(b ^ mask[idx % 4]);
    }
    ws_stream.write_all(&frame).await?;
    let mut drain = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), ws_stream.read_to_end(&mut drain)).await??;
    let _ = ws_stop_tx.send(());
    let _ = ws_task.await;

    // 4. Transient Unavailable from key_store during PUBLISH revalidation returns Refused (closes
    //    session without PUBACK) and STILL allows the Last Will to publish once available,
    //    rather than falsely suppressing it as Revoked.
    let flaky_store = Arc::new(UnavailableOnceKeyStore {
        inner: store.clone(),
        fail_current_key_once: std::sync::atomic::AtomicBool::new(false),
    });
    let will_buf = Arc::new(MemoryIngestBuffer::new());
    let flaky_broker = Arc::new(MqttBroker::new(flaky_store.clone(), will_buf.clone(), 4));
    let (mut dev, dev_srv) = tokio::io::duplex(4096);
    let dev_session = tokio::spawn({
        let flaky_broker = Arc::clone(&flaky_broker);
        async move { flaky_broker.handle_stream(dev_srv).await }
    });
    dev.write_all(
        &MqttPacket::Connect {
            client_id: "gw-transient".to_string(),
            username: None,
            password: Some(secret.as_bytes().to_vec()),
            will: Some((
                "oneuptime/fleet/gw-transient/status".to_string(),
                b"offline".to_vec(),
            )),
            keep_alive: 30,
        }
        .encode(),
    )
    .await?;
    let mut connack = [0u8; 4];
    dev.read_exact(&mut connack).await?;
    assert_eq!(connack[3], MQTT_CONNACK_ACCEPTED);

    // Trigger a single transient key-store outage on the upcoming PUBLISH revalidation.
    flaky_store
        .fail_current_key_once
        .store(true, std::sync::atomic::Ordering::SeqCst);

    dev.write_all(
        &MqttPacket::Publish {
            topic: "oneuptime/fleet/gw-transient/metrics/temp".to_string(),
            qos: 1,
            packet_id: Some(41),
            payload: b"22.5".to_vec(),
        }
        .encode(),
    )
    .await?;
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), dev.read_to_end(&mut rest)).await??;
    assert!(rest.is_empty(), "refused publish must not send PUBACK");
    dev_session.await??;

    let rows = will_buf.rows_for_table("MetricItemV3");
    assert!(
        !rows.iter().any(|r| r["name"] == "temp"),
        "refused publish should not be ingested"
    );
    assert!(
        rows.iter()
            .any(|r| r["name"] == "iot_device_up" && r["value"] == 0.0),
        "Last Will must still publish after transient Unavailable refusal: {rows:?}"
    );
    Ok(())
}

/// What Pyroscope's older SDKs say in the address of an upload, and what they cannot send.
#[tokio::test]
async fn an_older_pyroscope_sdks_upload_is_stored_under_its_service_and_time() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k-1", "proj-1", "srv-secret"));
    let app = secondary::router(state);
    let upload = |uri: &str, body: &'static [u8]| {
        Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("authorization", "Bearer srv-secret")
            .body(Body::from(body))
    };
    let until = Utc::now().timestamp() - 60;
    let (from, name) = (until - 10, "name=orders-api.cpu%7Benv%3Dprod%7D");
    let uri = format!("/pyroscope/ingest?{name}&from={from}&until={until}&format=collapsed");
    let (status, _, _) = send(&app, upload(&uri, b"main;handle;query 42\n")?).await?;
    assert_eq!(status, StatusCode::OK);

    // A series whose labels write the service as the older SDKs do, ran until it was pushed.
    let push = json!({ "series": [{
        "labels": [{ "name": "__name__", "value": "orders-api.cpu{env=prod}" }],
        "samples": [{ "rawProfile": BASE64_STD.encode("main;handle 5") }],
    }] });
    let request = Request::builder()
        .method(Method::POST)
        .uri("/pyroscope/push.v1.PusherService/Push")
        .header("authorization", "Bearer srv-secret")
        .header("content-type", "application/json")
        .body(Body::from(push.to_string()))?;
    assert_eq!(send(&app, request).await?.0, StatusCode::OK);

    let profiles = buffer.rows_for_table("ProfileItemV3");
    assert_eq!(profiles.len(), 2);
    for profile in &profiles {
        let attribute = |key: &str| &profile["attributes"][key];
        assert_eq!(attribute("resource.service.name"), "orders-api");
        assert_eq!(profile["profileType"], "samples");
        // What marks a profile as Pyroscope's: filters on it find older ones too.
        assert_eq!(attribute("resource.telemetry.sdk.name"), "pyroscope");
        assert_eq!(attribute("scope.name"), "pyroscope");
        assert_eq!(attribute("scope.version"), "1.0.0");
    }
    let second = 1_000_000_000;
    assert_eq!(profiles[0]["startTimeUnixNano"], json!(from * second));
    assert_eq!(profiles[0]["endTimeUnixNano"], json!(until * second));

    for (uri, body) in [
        ("/pyroscope/ingest?format=jfr", &b"anything"[..]),
        ("/pyroscope/ingest", b"FLR\0\0\x02"),
    ] {
        let (status, _, answer) = send(&app, upload(uri, body)?).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let answer = String::from_utf8_lossy(&answer).into_owned();
        assert!(answer.contains("JFR format is not supported"), "{answer}");
    }
    assert_eq!(buffer.rows_for_table("ProfileItemV3").len(), 2);
    Ok(())
}

/// An SDK may send other files beside the profile, in any order.
#[tokio::test]
async fn the_profile_of_an_upload_is_the_file_that_is_named_so() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k-1", "proj-1", "srv-secret"));
    let app = secondary::router(state);
    for files in [
        &[
            ("prev_profile", "main;idle 7\n"),
            ("profile", "main;query 42\n"),
        ][..],
        &[("cpu", "main;query 42\n")],
    ] {
        let parts: String = files
            .iter()
            .map(|(name, text)| {
                format!(
                    "--p\r\nContent-Disposition: form-data; name=\"{name}\"; \
                     filename=\"{name}.pprof\"\r\n\r\n{text}\r\n"
                )
            })
            .collect();
        let request = Request::builder()
            .method(Method::POST)
            .uri("/pyroscope/ingest?name=orders&format=collapsed")
            .header("authorization", "Bearer srv-secret")
            .header("content-type", "multipart/form-data; boundary=p")
            .body(Body::from(format!("{parts}--p--\r\n")))?;
        assert_eq!(send(&app, request).await?.0, StatusCode::OK);
    }
    let samples = buffer.rows_for_table("ProfileSampleItemV3");
    assert_eq!(samples.len(), 2);
    assert!(samples.iter().all(|sample| sample["value"] == 42));
    Ok(())
}

/// The numbers of a profile that does not say what they are are no CPU time.
#[tokio::test]
async fn an_uploaded_profile_that_names_no_type_is_of_an_unknown_one() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server("k-1", "proj-1", "srv-secret"));
    let mut sample = ProtoWriter::new();
    sample.write_varint_field(2, 7);
    let mut profile = ProtoWriter::new();
    profile.write_bytes_field(2, &sample.into_bytes());
    profile.write_string_field(6, "");
    let request = Request::builder()
        .method(Method::POST)
        .uri("/pyroscope/ingest?name=orders&spyName=gospy")
        .header("authorization", "Bearer srv-secret")
        .body(Body::from(profile.into_bytes()))?;
    let answer = send(&secondary::router(state), request).await?;
    assert_eq!(answer.0, StatusCode::OK);
    let stored = &buffer.rows_for_table("ProfileItemV3")[0];
    assert_eq!(
        [&stored["profileType"], &stored["unit"]],
        ["unknown", "unknown"]
    );
    Ok(())
}

/// Regression test for #16365 (`R2-T6-04` / GHSA-cp58-wc9q-qv53): enforces BOTH
/// the 32 MiB per-profile ceiling AND the 64 MiB aggregate per-request decompression
/// budget on `/pyroscope/ingest` and `/pyroscope/push.v1.PusherService/Push`,
/// propagating breaches as `413 Payload Too Large` without swallowing into `200 OK`
/// or ingesting partial samples.
#[tokio::test]
async fn pyroscope_decompression_bombs_return_413_without_oom_or_partial_ingest() -> TestResult {
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server(
        "pyro-bomb",
        "proj-pyro",
        "pyro-bomb-key",
    ));
    let app = secondary::router(state);

    let gzip_zeros = |len: usize| -> Result<Vec<u8>, std::io::Error> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        let chunk = [0_u8; 64 * 1024];
        let mut remaining = len;
        while remaining > 0 {
            let take = remaining.min(chunk.len());
            enc.write_all(&chunk[..take])?;
            remaining -= take;
        }
        enc.finish()
    };

    let gzip_bytes = |data: &[u8]| -> Result<Vec<u8>, std::io::Error> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(data)?;
        enc.finish()
    };

    let encode_push = |samples: &[Vec<u8>], pad_bytes: usize| -> Vec<u8> {
        let mut ser = ProtoWriter::new();
        let mut lbl = ProtoWriter::new();
        lbl.write_string_field(1, "service_name");
        lbl.write_string_field(2, "bomb-svc");
        ser.write_bytes_field(1, &lbl.into_bytes());
        if pad_bytes > 0 {
            let mut pad = ProtoWriter::new();
            pad.write_string_field(1, "pad");
            pad.write_string_field(2, &"a".repeat(pad_bytes));
            ser.write_bytes_field(1, &pad.into_bytes());
        }
        for sample_bytes in samples {
            let mut rs = ProtoWriter::new();
            rs.write_bytes_field(1, sample_bytes);
            ser.write_bytes_field(2, &rs.into_bytes());
        }
        let mut pr = ProtoWriter::new();
        pr.write_bytes_field(1, &ser.into_bytes());
        pr.into_bytes()
    };

    // 1. Single >32 MiB bomb on /pyroscope/ingest -> 413 (and message does not leak byte counts).
    let single_bomb = gzip_zeros(MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES + 1)?;
    assert!(
        single_bomb.len() < MAX_DECOMPRESSED_PYROSCOPE_PROFILE_BYTES / 500,
        "fixture must have >=500x amplification"
    );
    let (status, _, body) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/pyroscope/ingest?name=myapp.cpu&format=folded")
            .header("x-oneuptime-token", "pyro-bomb-key")
            .body(Body::from(single_bomb.clone()))?,
    )
    .await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let msg = String::from_utf8_lossy(&body);
    assert!(msg.contains(PYROSCOPE_TOO_LARGE_MESSAGE), "{msg}");

    // 2. >32 MiB bomb via multipart/form-data on /pyroscope/ingest -> 413.
    let boundary = "----pyro-bomb-boundary";
    let mut mp = Vec::new();
    mp.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"profile\"; filename=\"profile.pprof\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    mp.extend_from_slice(&single_bomb);
    mp.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let (status, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/pyroscope/ingest?name=myapp.cpu")
            .header("x-oneuptime-token", "pyro-bomb-key")
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Body::from(mp))?,
    )
    .await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    // 3. >32 MiB bomb via Content-Encoding: gzip on /pyroscope/ingest -> 413.
    let (status, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/pyroscope/ingest?name=myapp.cpu&format=folded")
            .header("x-oneuptime-token", "pyro-bomb-key")
            .header("content-encoding", "gzip")
            .body(Body::from(single_bomb.clone()))?,
    )
    .await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    // 4. Single >32 MiB embedded sample on /pyroscope/push.v1.PusherService/Push -> 413
    //    (must NOT be swallowed into 200 OK!).
    let push_single = encode_push(std::slice::from_ref(&single_bomb), 0);
    let (status, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/pyroscope/push.v1.PusherService/Push")
            .header("x-oneuptime-token", "pyro-bomb-key")
            .header("content-type", "application/proto")
            .body(Body::from(push_single))?,
    )
    .await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    // 5. Multi-sample aggregate bomb: 1 valid folded sample followed by three 25 MiB
    //    samples (each < 32 MiB per-profile cap, sum = 75 MiB > 64 MiB per-request cap!).
    //    Must abort with 413 AND ingest ZERO profiles (even the first valid sample!).
    let bomb_25m = gzip_zeros(25 * 1024 * 1024)?;
    let valid_gz = gzip_bytes(b"main;work 12\n")?;
    let push_multi = encode_push(
        &[
            valid_gz.clone(),
            bomb_25m.clone(),
            bomb_25m.clone(),
            bomb_25m,
        ],
        0,
    );
    let (status, _, body) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/pyroscope/push.v1.PusherService/Push")
            .header("x-oneuptime-token", "pyro-bomb-key")
            .header("content-type", "application/proto")
            .body(Body::from(push_multi))?,
    )
    .await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(
        String::from_utf8_lossy(&body).contains(PYROSCOPE_TOO_LARGE_MESSAGE),
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert_eq!(
        buffer.rows_for_table("ProfileItemV3").len(),
        0,
        "rejected bomb request must not ingest partial samples"
    );

    // 6. Raw gzipped PushRequest envelope > 32 MiB -> 413 before protobuf decode.
    let (status, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/pyroscope/push.v1.PusherService/Push")
            .header("x-oneuptime-token", "pyro-bomb-key")
            .header("content-type", "application/proto")
            .body(Body::from(single_bomb))?,
    )
    .await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    // 7. Shared budget across outer Content-Encoding: gzip envelope (40 MiB) +
    //    otherwise-legal 30 MiB sample -> 413 (70 MiB > 64 MiB), while the SAME
    //    valid gzipped sample with an uncompressed envelope succeeds with 200 OK.
    let bomb_30m = gzip_zeros(30 * 1024 * 1024)?;
    let padded_env = encode_push(&[bomb_30m], 40 * 1024 * 1024);
    let gz_padded_env = gzip_bytes(&padded_env)?;
    let (status, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/pyroscope/push.v1.PusherService/Push")
            .header("x-oneuptime-token", "pyro-bomb-key")
            .header("content-type", "application/proto")
            .header("content-encoding", "gzip")
            .body(Body::from(gz_padded_env))?,
    )
    .await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    let (status, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/pyroscope/push.v1.PusherService/Push")
            .header("x-oneuptime-token", "pyro-bomb-key")
            .header("content-type", "application/proto")
            .body(Body::from(encode_push(&[valid_gz], 0)))?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(buffer.rows_for_table("ProfileItemV3").len(), 1);
    assert_eq!(MAX_DECOMPRESSED_PYROSCOPE_REQUEST_BYTES, 64 * 1024 * 1024);
    Ok(())
}

#[tokio::test]
async fn secondary_feeds_edge_and_error_paths_cover_pyroscope_change_events_opamp_fivetran_and_android(
) -> TestResult {
    let (_logged, _guard) = crate::logged::Logged::start();
    let (state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server(
        "k-edge",
        "proj-edge",
        "edge-key",
    ));
    let mut pinned = TelemetryKeyPolicy::server("k-pin", "proj-edge", "pin-key");
    pinned.pinned_service_name = Some("payments".to_string());
    store.upsert_key(pinned);
    let empty_secret =
        TelemetryKeyPolicy::server("11111111-1111-4111-8111-111111111111", "proj-edge", "");
    store.upsert_key(empty_secret);
    let app = secondary::router(state.clone());

    // 1. Pyroscope push JSON with valid + invalid samples, plus raw gzipped PushRequest without Content-Encoding!
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(b"main;work 5\n")?;
    let gz_folded = gz.finish()?;
    let json_push = json!({
        "series": [
            {
                "labels": [{ "name": "service_name", "value": "web" }],
                "samples": [
                    { "rawProfile": "" },
                    { "rawProfile": BASE64_STD.encode(b"\xff\xfe\xfdnot-valid-profile") },
                    { "rawProfile": BASE64_STD.encode(&gz_folded) }
                ]
            }
        ]
    });
    let (st_json, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/pyroscope/push.v1.PusherService/Push")
            .header("x-oneuptime-token", "edge-key")
            .header("content-type", "application/json")
            .body(Body::from(json_push.to_string()))?,
    )
    .await?;
    assert_eq!(st_json, StatusCode::OK);
    assert_eq!(buffer.rows_for_table("ProfileItemV3").len(), 1);

    // Raw gzipped PushRequest envelope sent WITHOUT Content-Encoding header
    let mut sample_pw = ProtoWriter::new();
    sample_pw.write_bytes_field(1, &gz_folded);
    let mut lbl_pw = ProtoWriter::new();
    lbl_pw.write_string_field(1, "service_name");
    lbl_pw.write_string_field(2, "raw-gz-svc");
    let mut series_pw = ProtoWriter::new();
    series_pw.write_bytes_field(1, &lbl_pw.into_bytes());
    series_pw.write_bytes_field(2, &sample_pw.into_bytes());
    let mut push_pw = ProtoWriter::new();
    push_pw.write_bytes_field(1, &series_pw.into_bytes());
    let mut env_gz = GzEncoder::new(Vec::new(), Compression::fast());
    env_gz.write_all(&push_pw.into_bytes())?;
    let raw_gz_push = env_gz.finish()?;
    let (st_raw_gz, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/pyroscope/push.v1.PusherService/Push")
            .header("x-oneuptime-token", "edge-key")
            .header("content-type", "application/proto")
            .body(Body::from(raw_gz_push))?,
    )
    .await?;
    assert_eq!(st_raw_gz, StatusCode::OK);
    assert_eq!(buffer.rows_for_table("ProfileItemV3").len(), 2);

    // 2. Change events: empty array -> 400; invalid entries -> 400; valid + skipped serviceless -> 200;
    //    service-named event without otlp_service -> 500.
    for payload in [r#"{"events":[]}"#, r#"{"events":[{"title":"   "}]}"#] {
        let (st, _, _) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/telemetry/change-events/v1/ingest")
                .header("x-oneuptime-token", "edge-key")
                .header("content-type", "application/json")
                .body(Body::from(payload))?,
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{payload}");
    }
    let (st_ce, _, body_ce) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/telemetry/change-events/v1/ingest")
            .header("x-oneuptime-token", "edge-key")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"events":[{"title":"Deploy v2"},{"title":""}]}"#,
            ))?,
    )
    .await?;
    assert_eq!(st_ce, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&body_ce)?,
        json!({"ingested": 1, "skipped": 1})
    );
    let (st_ce_svc, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/telemetry/change-events/v1/ingest")
            .header("x-oneuptime-token", "pin-key")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"events":[{"title":"Deploy payments"}]}"#))?,
    )
    .await?;
    assert_eq!(st_ce_svc, StatusCode::INTERNAL_SERVER_ERROR);

    // 3. Fivetran with empty secret_key -> 403; wrong HMAC -> 403.
    let (st_ft_empty, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/fivetran/v1/webhook/11111111-1111-4111-8111-111111111111")
            .header("x-fivetran-signature-256", "deadbeef")
            .body(Body::from("{}"))?,
    )
    .await?;
    assert_eq!(st_ft_empty, StatusCode::FORBIDDEN);

    // 4. OpAMP: pinned service -> 422; wrong content-type -> 415; invalid protobuf -> 400.
    let (st_op_pin, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/opamp/v1")
            .header("x-oneuptime-token", "pin-key")
            .header("content-type", "application/x-protobuf")
            .body(Body::from(vec![0x0a, 0x04, 1, 2, 3, 4]))?,
    )
    .await?;
    assert_eq!(st_op_pin, StatusCode::UNPROCESSABLE_ENTITY);
    let (st_op_ct, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/opamp/v1")
            .header("x-oneuptime-token", "edge-key")
            .header("content-type", "application/json")
            .body(Body::from("{}"))?,
    )
    .await?;
    assert_eq!(st_op_ct, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let (st_op_bad, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/opamp/v1")
            .header("x-oneuptime-token", "edge-key")
            .header("content-type", "application/x-protobuf")
            .body(Body::from(vec![0xff, 0xff, 0xff, 0xff]))?,
    )
    .await?;
    assert_eq!(st_op_bad, StatusCode::BAD_REQUEST);

    // 5. Android log sessions: missing hostName -> 400; valid -> 200.
    let (st_and_bad, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/android-agent/v1/log-sessions")
            .header("x-oneuptime-token", "edge-key")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"hostName":"   "}"#))?,
    )
    .await?;
    assert_eq!(st_and_bad, StatusCode::BAD_REQUEST);
    let (st_and_ok, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/android-agent/v1/log-sessions")
            .header("x-oneuptime-token", "edge-key")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"hostName":"pixel-9"}"#))?,
    )
    .await?;
    assert_eq!(st_and_ok, StatusCode::OK);

    // 6. Ingestion disabled switch -> 200 OK on Pyroscope JSON/proto and Airbyte!
    state.shedding.set_ingestion_disabled(true);
    for (uri, ct) in [
        ("/pyroscope/push.v1.PusherService/Push", "application/json"),
        ("/pyroscope/push.v1.PusherService/Push", "application/proto"),
        ("/airbyte/v1/webhook/edge-key", "application/json"),
    ] {
        let (st, _, _) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("content-type", ct)
                .body(Body::from("{}"))?,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{uri}");
    }

    Ok(())
}
