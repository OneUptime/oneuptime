//! What MQTT refuses is counted in `telemetry.ingest.rejected.count`, as Node's MQTT server
//! counted it: a key it may not send with, against the key (`isIngestionKeyRefused`); a publish
//! with nothing to read in it (`malformed_payload`); and, while telemetry ingestion is switched
//! off, each publish, taken and dropped (`disabled`). The counters and the recorder are this
//! process's, and nextest runs each test in a process of its own.

use async_trait::async_trait;
use ou_ingest::auth::{TelemetryKeyPolicy, TelemetryState};
use ou_ingest::secondary::{
    MqttBroker, MqttPacket, MQTT_CONNACK_ACCEPTED, MQTT_CONNACK_BAD_CREDENTIALS,
};
use ou_runtime::app_metrics::telemetry_ingest::REJECTED_COUNT;
use ou_telemetry::auth::TelemetryIngestionSwitch;
use ou_telemetry::key_refusals::{self, KeyRefusalBatch, KeyRefusalRecorder, KeyRefusalWriter};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SERVER_SECRET: &str = "22222222-2222-4222-8222-222222222222";
const OFF_SECRET: &str = "33333333-3333-4333-8333-333333333333";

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

fn rejected(signal: &str, surface: &str, reason: &str) -> f64 {
    REJECTED_COUNT.sum_of(&[
        ("telemetry.signal", signal),
        ("telemetry.surface", surface),
        ("reason", reason),
    ])
}

/// Connects with `secret`: the CONNACK's return code, and the stream.
async fn connect(
    addr: std::net::SocketAddr,
    secret: &str,
) -> Result<(u8, TcpStream), Box<dyn std::error::Error>> {
    let mut stream = TcpStream::connect(addr).await?;
    let connect = MqttPacket::Connect {
        client_id: "gateway".to_string(),
        username: None,
        password: Some(secret.as_bytes().to_vec()),
        will: None,
        keep_alive: 30,
    };
    stream.write_all(&connect.encode()).await?;
    let mut ack = [0u8; 4];
    stream.read_exact(&mut ack).await?;
    match MqttPacket::decode(&ack)?.0 {
        MqttPacket::ConnAck { return_code, .. } => Ok((return_code, stream)),
        other => Err(format!("expected a CONNACK, got {other:?}").into()),
    }
}

/// Publishes `payload` at QoS 1 and waits for its PUBACK.
async fn publish(
    stream: &mut TcpStream,
    packet_id: u16,
    payload: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    let publish = MqttPacket::Publish {
        topic: "oneuptime/sensors/gw-1/telemetry".to_string(),
        qos: 1,
        packet_id: Some(packet_id),
        payload: payload.to_vec(),
    };
    stream.write_all(&publish.encode()).await?;
    let mut ack = [0u8; 4];
    stream.read_exact(&mut ack).await?;
    assert_eq!(
        MqttPacket::decode(&ack)?.0,
        MqttPacket::PubAck { packet_id }
    );
    Ok(())
}

#[tokio::test]
async fn what_mqtt_refuses_is_counted_and_a_publish_is_dropped_while_ingestion_is_off() -> TestResult
{
    let rows = Arc::new(Rows::default());
    let recorder = KeyRefusalRecorder::new(rows.clone());
    key_refusals::install(Some(Arc::clone(&recorder)));
    let (_state, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server(
        "11111111-1111-4111-8111-111111111111",
        "proj-1",
        SERVER_SECRET,
    ));
    let mut off =
        TelemetryKeyPolicy::server("44444444-4444-4444-8444-444444444444", "proj-1", OFF_SECRET);
    off.enabled = false;
    store.upsert_key(off);
    let switch = Arc::new(TelemetryIngestionSwitch::new(false));
    let broker = Arc::new(
        MqttBroker::new(store.clone(), buffer.clone(), 8).with_ingestion_switch(switch.clone()),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let serving = Arc::clone(&broker);
    let server = tokio::spawn(async move {
        let _ = serving.serve_tcp(listener, stopped).await;
    });

    // A key switched off: refused, and counted against it.
    let (code, _) = connect(addr, OFF_SECRET).await?;
    assert_eq!(code, MQTT_CONNACK_BAD_CREDENTIALS);
    assert_eq!(rejected("all", "mqtt", "key-disabled"), 1.0);

    // A publish with nothing to read in it: dropped, and counted.
    let (code, mut stream) = connect(addr, SERVER_SECRET).await?;
    assert_eq!(code, MQTT_CONNACK_ACCEPTED);
    publish(&mut stream, 1, b"").await?;
    assert_eq!(rejected("metrics", "mqtt", "malformed_payload"), 1.0);

    // Ingestion switched off: the publish is taken and dropped, and counted.
    switch.set_disabled(true);
    publish(&mut stream, 2, br#"{"temp_c":23.5}"#).await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(rejected("metrics", "mqtt", "disabled"), 1.0);
    assert!(buffer.rows_for_table("MetricItemV3").is_empty());

    // Switched on again: taken.
    switch.set_disabled(false);
    publish(&mut stream, 3, br#"{"temp_c":24.5}"#).await?;
    for _ in 0..100 {
        if !buffer.rows_for_table("MetricItemV3").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(buffer
        .rows_for_table("MetricItemV3")
        .iter()
        .any(|row| row["name"] == "temp_c"));
    assert_eq!(rejected("metrics", "mqtt", "disabled"), 1.0);

    recorder.flush_all().await;
    let written: Vec<(String, &str, &str, i64)> = rows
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
    assert_eq!(
        written,
        [(
            "44444444-4444-4444-8444-444444444444".to_string(),
            "key-disabled",
            "mqtt",
            1
        )]
    );
    drop(stream);
    let _ = stop.send(());
    let _ = server.await;
    Ok(())
}
