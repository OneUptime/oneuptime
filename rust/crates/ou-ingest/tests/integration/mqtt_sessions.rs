//! How a device's MQTT session begins and ends, over TCP and over WebSocket, and what OneUptime
//! then says of the device.

use crate::logged::Logged;
use futures::{SinkExt as _, StreamExt as _};
use ou_ingest::auth::{
    IoTDeviceCredential, MemoryIngestBuffer, TelemetryKeyPolicy, TelemetryState,
};
use ou_ingest::secondary::{self, MqttBroker, MqttPacket, MQTT_CONNACK_ACCEPTED};
use ou_testkit::FailingListener;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// What a client signs in with: a user name and a password.
type Credentials = (Option<&'static str>, &'static str);

const KEY: Credentials = (None, "22222222-2222-4222-8222-222222222222");
const KEY_OF_ANOTHER_PROJECT: Credentials = (None, "33333333-3333-4333-8333-333333333333");
/// The credential that pump-2 has of its own.
const DEVICE: Credentials = (
    Some("44444444-4444-4444-8444-444444444444"),
    "55555555-5555-4555-8555-555555555555",
);

const ACCEPTED: MqttPacket = MqttPacket::ConnAck {
    session_present: false,
    return_code: MQTT_CONNACK_ACCEPTED,
};
const TAKEN: MqttPacket = MqttPacket::PubAck { packet_id: 1 };

/// How a client reaches the broker.
#[derive(Debug, Clone, Copy)]
enum Way {
    Tcp,
    WebSocket,
}

/// One broker behind both ways in, and what it stores.
struct Server {
    broker: Arc<MqttBroker>,
    buffer: Arc<MemoryIngestBuffer>,
    tcp: SocketAddr,
    web: SocketAddr,
}

impl Server {
    /// A client that asks for no keep-alive may be quiet for `quiet` over WebSocket.
    async fn start(quiet: Duration) -> TestResult<Self> {
        let (state, store, buffer, _, _) = TelemetryState::in_memory();
        for (id, project, (_, secret)) in [
            ("11111111-1111-4111-8111-111111111111", "proj-1", KEY),
            (
                "66666666-6666-4666-8666-666666666666",
                "proj-2",
                KEY_OF_ANOTHER_PROJECT,
            ),
        ] {
            store.upsert_key(TelemetryKeyPolicy::server(id, project, secret));
        }
        store.upsert_iot_device(IoTDeviceCredential::new(
            DEVICE.0.unwrap_or_default(),
            "proj-1",
            "plant",
            "pump-2",
            DEVICE.1,
        ));
        let broker = MqttBroker::new(store, buffer.clone(), 8).with_idle_timeout(quiet);
        let broker = Arc::new(broker);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let tcp = listener.local_addr()?;
        let serving = Arc::clone(&broker);
        tokio::spawn(async move {
            let (_running, stopped) = tokio::sync::oneshot::channel();
            serving.serve_tcp(listener, stopped).await
        });
        let app = secondary::router_with_mqtt(state, Some(Arc::clone(&broker)));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let web = listener.local_addr()?;
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(Self {
            broker,
            buffer,
            tcp,
            web,
        })
    }

    async fn reach(&self, way: Way) -> TestResult<Client> {
        Ok(match way {
            Way::Tcp => Client::Tcp(TcpStream::connect(self.tcp).await?),
            Way::WebSocket => {
                let mut request = format!("ws://{}/mqtt", self.web).into_client_request()?;
                request
                    .headers_mut()
                    .insert("sec-websocket-protocol", "mqtt".parse()?);
                Client::WebSocket(Box::new(connect_async(request).await?.0))
            }
        })
    }

    /// What is stored of `device`: the readings' rows, the oldest first.
    fn rows(&self, device: &str) -> Vec<Value> {
        let mut rows = self.buffer.rows_for_table("MetricItemV3");
        rows.retain(|row| row["attributes"]["device.id"] == device);
        rows
    }

    /// What is stored of whether `device` is up, the oldest first.
    fn ups(&self, device: &str) -> Vec<f64> {
        let rows = self.rows(device);
        rows.iter()
            .filter(|row| row["name"] == "iot_device_up")
            .filter_map(|row| row["value"].as_f64())
            .collect()
    }
}

/// A client's connection.
enum Client {
    Tcp(TcpStream),
    WebSocket(Box<WebSocketStream<MaybeTlsStream<TcpStream>>>),
}

impl Client {
    /// What the broker says next; `None` once it has ended the connection.
    async fn answer(&mut self) -> TestResult<Option<MqttPacket>> {
        let answer = async {
            Ok::<_, std::io::Error>(match self {
                Self::Tcp(stream) => {
                    let mut read = vec![0; 64];
                    let count = stream.read(&mut read).await?;
                    read.truncate(count);
                    read
                }
                Self::WebSocket(socket) => match socket.next().await {
                    Some(Ok(Message::Binary(read))) => read.to_vec(),
                    _ => Vec::new(),
                },
            })
        };
        let answer = tokio::time::timeout(Duration::from_secs(10), answer).await??;
        if answer.is_empty() {
            return Ok(None);
        }
        Ok(Some(MqttPacket::decode(&answer)?.0))
    }

    async fn send(&mut self, bytes: Vec<u8>) -> TestResult {
        match self {
            Self::Tcp(stream) => stream.write_all(&bytes).await?,
            Self::WebSocket(socket) => socket.send(Message::Binary(bytes.into())).await?,
        }
        Ok(())
    }

    /// What the broker says to `packet`.
    async fn ask(&mut self, packet: &MqttPacket) -> TestResult<Option<MqttPacket>> {
        self.send(packet.encode()).await?;
        self.answer().await
    }
}

/// `client_id` signs in, with a Last Will that says that the device of its name is offline.
fn sign_in(client_id: &str, (username, password): Credentials, keep_alive: u16) -> MqttPacket {
    MqttPacket::Connect {
        client_id: client_id.to_string(),
        username: username.map(str::to_string),
        password: Some(password.as_bytes().to_vec()),
        will: Some((
            format!("oneuptime/plant/{client_id}/status"),
            b"offline".to_vec(),
        )),
        keep_alive,
    }
}

/// `device` says something, and asks for an answer.
fn publish(device: &str, about: &str, payload: &str) -> MqttPacket {
    MqttPacket::Publish {
        topic: format!("oneuptime/plant/{device}/{about}"),
        qos: 1,
        packet_id: Some(1),
        payload: payload.as_bytes().to_vec(),
    }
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

const LONG: Duration = Duration::from_secs(300);

#[tokio::test]
async fn a_device_whose_connection_is_cut_is_offline_at_once() -> TestResult {
    let server = Server::start(LONG).await?;
    let mut device = server.reach(Way::Tcp).await?;
    assert_eq!(
        device.ask(&sign_in("pump-1", KEY, 60)).await?,
        Some(ACCEPTED)
    );
    let online = publish("pump-1", "status", "online");
    assert_eq!(device.ask(&online).await?, Some(TAKEN));
    assert_eq!(server.ups("pump-1"), [1.0]);

    // Closed so, the connection ends with a reset.
    if let Client::Tcp(stream) = device {
        stream.set_zero_linger()?;
    }
    until(|| server.ups("pump-1").len() > 1).await;
    assert_eq!(server.ups("pump-1"), [1.0, 0.0]);
    Ok(())
}

/// A device that does not wait for its answers is offline once it is gone, unless it said goodbye.
#[tokio::test]
async fn what_a_device_sent_counts_when_no_answer_reaches_it_any_more() -> TestResult {
    let goodbye = MqttPacket::Disconnect.encode();
    for (last, said) in [(Vec::new(), vec![1.0, 0.0]), (goodbye, vec![1.0])] {
        let server = Server::start(LONG).await?;
        let (mut device, connection) = tokio::io::duplex(4096);
        let sent = [
            sign_in("pump-1", KEY, 60).encode(),
            publish("pump-1", "status", "online").encode(),
            last,
        ];
        device.write_all(&sent.concat()).await?;
        drop(device);
        server.broker.handle_stream(connection).await?;
        assert_eq!(server.ups("pump-1"), said);
    }
    Ok(())
}

/// The server may not know yet that a device has lost its connection. Once the device is back, the
/// Last Will of the session it lost must not be the last that is said of it.
#[tokio::test]
async fn a_device_that_comes_back_ends_its_older_session_first() -> TestResult {
    for (lost, back) in [
        (Way::Tcp, Way::Tcp),
        (Way::Tcp, Way::WebSocket),
        (Way::WebSocket, Way::Tcp),
        (Way::WebSocket, Way::WebSocket),
    ] {
        let server = Server::start(LONG).await?;
        let sign_in = sign_in("pump-1", KEY, 60);
        let online = publish("pump-1", "status", "online");
        let mut older = server.reach(lost).await?;
        assert_eq!(older.ask(&sign_in).await?, Some(ACCEPTED));
        assert_eq!(older.ask(&online).await?, Some(TAKEN));

        let mut newer = server.reach(back).await?;
        assert_eq!(newer.ask(&sign_in).await?, Some(ACCEPTED));
        assert_eq!(server.ups("pump-1"), [1.0, 0.0], "{lost:?} {back:?}");
        assert_eq!(newer.ask(&online).await?, Some(TAKEN));
        assert_eq!(older.answer().await?, None, "{lost:?} {back:?}");
        assert_eq!(newer.ask(&online).await?, Some(TAKEN));
        assert_eq!(server.ups("pump-1"), [1.0, 0.0, 1.0, 1.0]);
    }
    Ok(())
}

/// The same client id in another project is another client. Within a project, an ingestion key
/// speaks for every device, and a device's credential for that device alone. A client that does
/// not name itself is nobody's older session.
#[tokio::test]
async fn a_client_ends_no_session_that_is_not_its_own() -> TestResult {
    let server = Server::start(LONG).await?;
    let mut open = Vec::new();
    for (client_id, credentials) in [
        ("pump-1", KEY),
        ("pump-1", KEY_OF_ANOTHER_PROJECT),
        ("pump-1", DEVICE),
        ("", KEY),
        ("", KEY),
    ] {
        let mut client = server.reach(Way::Tcp).await?;
        let sign_in = sign_in(client_id, credentials, 60);
        assert_eq!(client.ask(&sign_in).await?, Some(ACCEPTED));
        open.push(client);
        for client in &mut open {
            let answer = client.ask(&MqttPacket::PingReq).await?;
            assert_eq!(answer, Some(MqttPacket::PingResp));
        }
    }
    assert!(server.ups("pump-1").is_empty());

    let mut gateway = server.reach(Way::Tcp).await?;
    let sign_in = sign_in("pump-1", KEY, 60);
    assert_eq!(gateway.ask(&sign_in).await?, Some(ACCEPTED));
    let [key, another_project, device, ..] = &mut open[..] else {
        return Err("five sessions".into());
    };
    assert_eq!(key.answer().await?, None);
    assert_eq!(device.answer().await?, None);
    let answer = another_project.ask(&MqttPacket::PingReq).await?;
    assert_eq!(answer, Some(MqttPacket::PingResp));
    // The device's Last Will is of another device than its own: not taken.
    assert_eq!(server.ups("pump-1"), [0.0]);
    Ok(())
}

/// A gateway's Mosquitto bridge signs in as one, asks for its session to be kept, and then takes
/// back whatever it may have subscribed to before. Its connection stays, and so do its devices.
#[tokio::test]
async fn a_mosquitto_bridge_takes_its_subscriptions_back_and_stays_connected() -> TestResult {
    for way in [Way::Tcp, Way::WebSocket] {
        let server = Server::start(LONG).await?;
        let mut bridge = server.reach(way).await?;
        let mut sign_in = sign_in("gateway", KEY, 60).encode();
        let name = b"MQTT\x04";
        let name_at = sign_in.windows(5).position(|bytes| bytes == name);
        let level = name_at.ok_or("no protocol level")? + 4;
        sign_in[level] |= 0x80;
        sign_in[level + 1] &= !0x02;
        bridge.send(sign_in).await?;
        assert_eq!(bridge.answer().await?, Some(ACCEPTED));

        let take_back = MqttPacket::Unsubscribe {
            packet_id: 7,
            topics: vec!["oneuptime/#".to_string(), "alerts/#".to_string()],
        };
        let taken_back = MqttPacket::UnsubAck { packet_id: 7 };
        assert_eq!(bridge.ask(&take_back).await?, Some(taken_back), "{way:?}");
        let online = publish("pump-1", "status", "online");
        assert_eq!(bridge.ask(&online).await?, Some(TAKEN));
        assert_eq!(server.ups("pump-1"), [1.0]);
        assert!(server.ups("gateway").is_empty());
    }
    Ok(())
}

/// A server that stops ends its connections. The devices are not gone, so none is offline for it.
#[tokio::test]
async fn a_server_that_stops_ends_its_connections_and_takes_no_last_will() -> TestResult {
    let server = Server::start(LONG).await?;
    let mut devices = Vec::new();
    for (device, way) in [("pump-1", Way::Tcp), ("pump-3", Way::WebSocket)] {
        let mut client = server.reach(way).await?;
        let sign_in = sign_in(device, KEY, 60);
        assert_eq!(client.ask(&sign_in).await?, Some(ACCEPTED));
        let online = publish(device, "status", "online");
        assert_eq!(client.ask(&online).await?, Some(TAKEN));
        devices.push(client);
    }
    // One that has not signed in yet.
    devices.push(server.reach(Way::Tcp).await?);

    tokio::time::timeout(Duration::from_secs(10), server.broker.close()).await?;
    // And one that comes too late.
    devices.push(server.reach(Way::Tcp).await?);
    for device in &mut devices {
        assert_eq!(device.answer().await?, None);
    }
    for device in ["pump-1", "pump-3"] {
        assert_eq!(server.ups(device), [1.0], "{device}");
    }
    Ok(())
}

/// The system can fail to hand one connection over, as when the server has too many files open.
/// The devices that come after that are taken.
#[tokio::test]
async fn a_connection_that_cannot_be_accepted_is_not_the_last() -> TestResult {
    let server = Server::start(LONG).await?;
    let (failing, listener) = ou_testkit::or_skip!(FailingListener::new()?);
    let (_running, stopped) = tokio::sync::oneshot::channel();
    let serving = tokio::spawn(Arc::clone(&server.broker).serve_tcp(listener, stopped));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!serving.is_finished());

    let address = failing.recovers()?;
    let mut device = Client::Tcp(TcpStream::connect(address).await?);
    let sign_in = sign_in("pump-1", KEY, 60);
    assert_eq!(device.ask(&sign_in).await?, Some(ACCEPTED));
    Ok(())
}

/// A device that asks for no keep-alive may be quiet over TCP. A WebSocket is closed, as what is
/// in front of the server closes a quiet one too, and as the documentation says.
#[tokio::test]
async fn a_device_that_asks_for_no_keep_alive_may_be_quiet_over_tcp() -> TestResult {
    let server = Server::start(Duration::from_millis(50)).await?;
    let mut device = server.reach(Way::Tcp).await?;
    let sign_in_as = |device| sign_in(device, KEY, 0);
    assert_eq!(device.ask(&sign_in_as("pump-1")).await?, Some(ACCEPTED));
    let mut over_web = server.reach(Way::WebSocket).await?;
    assert_eq!(over_web.ask(&sign_in_as("pump-2")).await?, Some(ACCEPTED));

    assert_eq!(over_web.answer().await?, None);
    until(|| !server.ups("pump-2").is_empty()).await;
    assert_eq!(server.ups("pump-2"), [0.0]);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let answer = device.ask(&MqttPacket::PingReq).await?;
    assert_eq!(answer, Some(MqttPacket::PingResp));
    assert!(server.ups("pump-1").is_empty());
    Ok(())
}

/// Any reading says that its device is up, so one that says it once, when it connects, is not
/// missed later. A reading that says itself whether the device is up is taken at its word.
#[tokio::test]
async fn a_reading_says_that_its_device_is_up() -> TestResult {
    let server = Server::start(LONG).await?;
    let mut gateway = server.reach(Way::Tcp).await?;
    let sign_in = sign_in("gateway", KEY, 60);
    assert_eq!(gateway.ask(&sign_in).await?, Some(ACCEPTED));
    let temp = ("temp", 21.5);
    let (up, down) = (("iot_device_up", 1.0), ("iot_device_up", 0.0));
    let of = r#""timestamp":1750000000,"attributes":{"zone":"north"}"#;
    for (device, about, payload, stored) in [
        (
            "of-several",
            "telemetry",
            format!(r#"{{"metrics":{{"temp":21.5,"humidity":40}},{of}}}"#),
            vec![temp, ("humidity", 40.0), up],
        ),
        (
            "of-one",
            "metrics/temp",
            format!(r#"{{"value":21.5,{of}}}"#),
            vec![temp, up],
        ),
        (
            "down",
            "telemetry",
            format!(r#"{{"temp":21.5,"iot_device_up":0,{of}}}"#),
            vec![temp, down],
        ),
        (
            "down-alone",
            "metrics/iot_device_up",
            format!(r#"{{"value":0,{of}}}"#),
            vec![down],
        ),
    ] {
        let publish = publish(device, about, &payload);
        assert_eq!(gateway.ask(&publish).await?, Some(TAKEN), "{device}");
        let rows = server.rows(device);
        assert_eq!(rows.len(), stored.len(), "{device}");
        for (name, value) in stored {
            let row = rows.iter().find(|row| row["name"] == name);
            let row = row.ok_or_else(|| format!("{device}: no {name}"))?;
            assert_eq!(row["value"], value, "{device}: {name}");
            assert_eq!(row["time"], "2025-06-15 15:06:40.000000");
            assert_eq!(row["attributes"]["zone"], "north");
        }
    }
    Ok(())
}

/// Whose a reading is, its topic says, whoever signed in, and nothing in the reading changes it.
#[tokio::test]
async fn a_reading_is_of_the_device_of_its_topic_whatever_it_says() -> TestResult {
    let server = Server::start(LONG).await?;
    let attributes = json!({
        "device.id": "pump-9",
        " device.id ": "pump-9",
        "resource.iot.fleet.name": "another",
        "resource.service.name": "another",
        " zone ": " north ",
        "note": "n".repeat(300),
        "n".repeat(300): "a name that is too long",
    });
    for (device, credentials) in [("pump-1", KEY), ("pump-2", DEVICE)] {
        let mut client = server.reach(Way::Tcp).await?;
        let sign_in = sign_in(device, credentials, 60);
        assert_eq!(client.ask(&sign_in).await?, Some(ACCEPTED));
        for (about, payload) in [
            (
                "telemetry",
                json!({ "temp": 21.5, "attributes": attributes }),
            ),
            (
                "metrics/temp",
                json!({ "value": 21.5, "attributes": attributes }),
            ),
        ] {
            let publish = publish(device, about, &payload.to_string());
            assert_eq!(client.ask(&publish).await?, Some(TAKEN));
        }
        let rows = server.rows(device);
        assert_eq!(rows.len(), 4, "a reading and that the device is up, twice");
        for row in rows {
            let of = |name: &str| row["attributes"][name].clone();
            assert_eq!(of("resource.iot.fleet.name"), "plant");
            assert_eq!(of("resource.service.name"), "iot/plant");
            assert_eq!(of("zone"), "north");
            assert_eq!(of("note"), "n".repeat(256));
            let names = row["attributes"].as_object().ok_or("attributes")?;
            assert!(names.keys().all(|name| name.len() <= 256));
        }
    }
    assert!(server.rows("pump-9").is_empty());
    Ok(())
}

/// MQTT has no answer that says that a publish is not taken, so the log says it, and why.
#[tokio::test]
async fn a_publish_that_is_dropped_is_confirmed_and_the_log_says_why() -> TestResult {
    let (log, _listening) = Logged::start();
    let server = Server::start(LONG).await?;
    let mut clients = Vec::new();
    for (client_id, credentials) in [("gateway", KEY), ("pump-2", DEVICE)] {
        let mut client = server.reach(Way::Tcp).await?;
        let sign_in = sign_in(client_id, credentials, 60);
        assert_eq!(client.ask(&sign_in).await?, Some(ACCEPTED));
        clients.push(client);
    }
    let many = (0..101).map(|number| (format!("metric_{number}"), json!(number)));
    let many = json!({ "metrics": many.collect::<Value>() }).to_string();
    let dropped = [
        (0, "zigbee2mqtt/bridge/state", "1", "Unsupported topic."),
        (
            0,
            "oneuptime/plant/pump-1/temp",
            "21.5",
            "Unsupported topic.",
        ),
        (
            0,
            "oneuptime/plant/pump-1/telemetry",
            many.as_str(),
            "Telemetry payload carries 101 metrics; the maximum per publish is 100.",
        ),
        (
            0,
            "oneuptime/plant/pump-1/status",
            "maybe",
            "Status payload must be",
        ),
        (
            1,
            "oneuptime/plant/pump-1/status",
            "online",
            r#"The credential is scoped to fleet "plant", device "pump-2"."#,
        ),
    ];
    for (client, topic, payload, why) in dropped {
        let publish = MqttPacket::Publish {
            topic: topic.to_string(),
            qos: 1,
            packet_id: Some(1),
            payload: payload.as_bytes().to_vec(),
        };
        assert_eq!(clients[client].ask(&publish).await?, Some(TAKEN));
        let line = format!(r#"MQTT: dropped publish to "{topic}": {why}"#);
        assert_eq!(log.with(&line).len(), 1, "{line}: {:?}", log.lines());
    }
    assert_eq!(log.with("MQTT: dropped publish").len(), dropped.len());
    assert!(server.buffer.rows_for_table("MetricItemV3").is_empty());
    for secret in [KEY.1, DEVICE.1] {
        assert!(log.with(secret).is_empty());
    }
    Ok(())
}
