//! How a device's MQTT session ends, and what OneUptime then says of the device.

use ou_ingest::auth::{MemoryIngestBuffer, TelemetryKeyPolicy, TelemetryState};
use ou_ingest::secondary::{MqttBroker, MqttPacket};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const KEY_ID: &str = "11111111-1111-4111-8111-111111111111";
const KEY_SECRET: &str = "22222222-2222-4222-8222-222222222222";

/// A broker with one project's key, and what it stores.
fn broker() -> (Arc<MqttBroker>, Arc<MemoryIngestBuffer>) {
    let (_, store, buffer, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server(KEY_ID, "proj-1", KEY_SECRET));
    let broker = MqttBroker::new(store, buffer.clone(), 8);
    (Arc::new(broker), buffer)
}

/// The sign-in of `device`, with a Last Will that says it is offline.
fn connect(device: &str) -> Vec<u8> {
    MqttPacket::Connect {
        client_id: device.to_string(),
        username: None,
        password: Some(KEY_SECRET.as_bytes().to_vec()),
        will: Some((
            format!("oneuptime/plant/{device}/status"),
            b"offline".to_vec(),
        )),
        keep_alive: 60,
    }
    .encode()
}

/// `device` says that it is online, and asks for an answer.
fn online(device: &str) -> Vec<u8> {
    MqttPacket::Publish {
        topic: format!("oneuptime/plant/{device}/status"),
        qos: 1,
        packet_id: Some(1),
        payload: b"online".to_vec(),
    }
    .encode()
}

/// What is stored of whether `device` is up, the oldest first.
fn ups(buffer: &MemoryIngestBuffer, device: &str) -> Vec<f64> {
    let rows = buffer.rows_for_table("MetricItemV3");
    rows.iter()
        .filter(|row| row["name"] == "iot_device_up" && row["attributes"]["device.id"] == device)
        .filter_map(|row| row["value"].as_f64())
        .collect()
}

/// Waits until `is_so`, for ten seconds at most.
async fn until(is_so: impl Fn() -> bool) {
    for _ in 0..1_000 {
        if is_so() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_device_whose_connection_is_cut_is_offline_at_once() -> TestResult {
    let (broker, buffer) = broker();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let serving = tokio::spawn(broker.serve_tcp(listener, stopped));

    let mut device = TcpStream::connect(address).await?;
    for packet in [connect("pump-1"), online("pump-1")] {
        device.write_all(&packet).await?;
        device.read_exact(&mut [0u8; 4]).await?;
    }
    assert_eq!(ups(&buffer, "pump-1"), [1.0]);

    // Closed so, the connection ends with a reset.
    device.set_zero_linger()?;
    drop(device);
    until(|| ups(&buffer, "pump-1").len() > 1).await;
    assert_eq!(ups(&buffer, "pump-1"), [1.0, 0.0]);

    let _ = stop.send(());
    serving.await??;
    Ok(())
}

/// A device that does not wait for its answers is offline once it is gone, unless it said goodbye.
#[tokio::test]
async fn what_a_device_sent_counts_when_no_answer_reaches_it_any_more() -> TestResult {
    let goodbye = MqttPacket::Disconnect.encode();
    for (last, said) in [(Vec::new(), vec![1.0, 0.0]), (goodbye, vec![1.0])] {
        let (broker, buffer) = broker();
        let (mut device, server) = tokio::io::duplex(4096);
        let sent = [connect("pump-1"), online("pump-1"), last].concat();
        device.write_all(&sent).await?;
        drop(device);
        broker.handle_stream(server).await?;
        assert_eq!(ups(&buffer, "pump-1"), said);
    }
    Ok(())
}
