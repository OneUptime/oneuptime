//! How a device's MQTT session begins and ends, over TCP and over WebSocket, and what OneUptime
//! then says of the device.

use crate::logged::Logged;
use chrono::{DateTime, NaiveDateTime, Utc};
use futures::{SinkExt as _, StreamExt as _};
use ou_cache::testing::{each_server_cache, ValkeyAway};
use ou_cache::{LocalCacheBackend, ServerCache};
use ou_db_ch::wal::{IngestBuffer, WalRecord};
use ou_db_ch::ClickHouseError;
use ou_ingest::auth::{
    InMemoryTelemetryKeyStore, IoTDeviceCredential, MemoryIngestBuffer, TelemetryKeyPolicy,
    TelemetryState,
};
use ou_ingest::secondary::{
    self, MqttBroker, MqttPacket, MQTT_CONNACK_ACCEPTED, MQTT_CONNACK_BAD_CREDENTIALS,
    MQTT_CONNACK_OTHER_VERSION, MQTT_CONNACK_UNAVAILABLE,
};
use ou_telemetry::ingestion_keys::PROJECT_BLOCKED_MESSAGE;
use ou_telemetry::kept_times::keep_fixed_times;
use ou_testkit::FailingListener;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// What a client signs in with: a user name and a password.
type Credentials = (Option<&'static str>, &'static str);

const KEY: Credentials = (None, "22222222-2222-4222-8222-222222222222");
const KEY_ID: &str = "11111111-1111-4111-8111-111111111111";
const KEY_OF_ANOTHER_PROJECT: Credentials = (None, "33333333-3333-4333-8333-333333333333");
const WRONG_KEY: Credentials = (None, "77777777-7777-4777-8777-777777777777");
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

/// The answer to a CONNECT that is refused.
fn refused(return_code: u8) -> MqttPacket {
    MqttPacket::ConnAck {
        session_present: false,
        return_code,
    }
}

/// How a client reaches the broker.
#[derive(Debug, Clone, Copy)]
enum Way {
    Tcp,
    WebSocket,
}

/// What the servers of an installation share: the keys, what is stored, and the cache.
struct Installation {
    state: TelemetryState,
    keys: Arc<InMemoryTelemetryKeyStore>,
    buffer: Arc<MemoryIngestBuffer>,
    cache: Arc<dyn ServerCache>,
}

impl Installation {
    /// One without Valkey.
    fn of_one() -> Self {
        Self::with(Arc::new(LocalCacheBackend::new(100)))
    }

    fn with(cache: Arc<dyn ServerCache>) -> Self {
        let (state, keys, buffer, _, _) = TelemetryState::in_memory();
        for (id, project, (_, secret)) in [
            (KEY_ID, "proj-1", KEY),
            (
                "66666666-6666-4666-8666-666666666666",
                "proj-2",
                KEY_OF_ANOTHER_PROJECT,
            ),
        ] {
            keys.upsert_key(TelemetryKeyPolicy::server(id, project, secret));
        }
        keys.upsert_iot_device(IoTDeviceCredential::new(
            DEVICE.0.unwrap_or_default(),
            "proj-1",
            "plant",
            "pump-2",
            DEVICE.1,
        ));
        Self {
            state,
            keys,
            buffer,
            cache,
        }
    }

    /// One more server. A client that asks for no keep-alive may be quiet for `quiet` over
    /// WebSocket.
    async fn server(&self, quiet: Duration) -> TestResult<Server> {
        self.server_for(8, |broker| broker.with_idle_timeout(quiet))
            .await
    }

    /// One more server, for `clients` over each way in.
    async fn server_for(
        &self,
        clients: usize,
        set_up: impl FnOnce(MqttBroker) -> MqttBroker,
    ) -> TestResult<Server> {
        let buffer = Arc::clone(&self.buffer);
        let broker = MqttBroker::new(Arc::clone(&self.state.key_store), buffer.clone(), clients)
            .with_cache(Arc::clone(&self.cache));
        let broker = Arc::new(set_up(broker));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let tcp = listener.local_addr()?;
        let serving = Arc::clone(&broker);
        tokio::spawn(async move {
            let (_running, stopped) = tokio::sync::oneshot::channel();
            serving.serve_tcp(listener, stopped).await
        });
        let app = secondary::router_with_mqtt(self.state.clone(), Some(Arc::clone(&broker)));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let web = listener.local_addr()?;
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(Server {
            broker,
            buffer,
            tcp,
            web,
        })
    }
}

/// One broker behind both ways in, and what it stores.
struct Server {
    broker: Arc<MqttBroker>,
    buffer: Arc<MemoryIngestBuffer>,
    tcp: SocketAddr,
    web: SocketAddr,
}

impl Server {
    /// The one server of an installation.
    async fn start(quiet: Duration) -> TestResult<Self> {
        Installation::of_one().server(quiet).await
    }

    /// Waits until `count` connections are left.
    async fn has_connections(&self, count: usize) {
        until(|| self.broker.active_connections() == count).await;
        assert_eq!(self.broker.active_connections(), count);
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

    /// Loses the connection, which ends with a reset.
    fn cut(self) -> TestResult {
        if let Self::Tcp(stream) = self {
            stream.set_zero_linger()?;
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
fn sign_in(client_id: &str, credentials: Credentials, keep_alive: u16) -> MqttPacket {
    let mut sign_in = sign_in_with(
        client_id,
        credentials,
        Some((client_id, "status", "offline")),
    );
    if let MqttPacket::Connect {
        keep_alive: asked, ..
    } = &mut sign_in
    {
        *asked = keep_alive;
    }
    sign_in
}

/// What a Last Will says: of which device, about what, and its payload.
type Says<'a> = (&'a str, &'a str, &'a str);

/// `client_id` signs in, with `will` as its Last Will.
fn sign_in_with(
    client_id: &str,
    (username, password): Credentials,
    will: Option<Says<'_>>,
) -> MqttPacket {
    MqttPacket::Connect {
        client_id: client_id.to_string(),
        username: username.map(str::to_string),
        password: Some(password.as_bytes().to_vec()),
        will: will.map(|(device, about, payload)| {
            let topic = format!("oneuptime/plant/{device}/{about}");
            (topic, payload.as_bytes().to_vec())
        }),
        keep_alive: 60,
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

    device.cut()?;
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
/// session it lost ends, and does not say any more that it is offline. When the device comes back
/// without a Last Will of its own, the older one says it, before anything new is said.
#[tokio::test]
async fn a_device_that_comes_back_ends_its_older_session_first() -> TestResult {
    let offline = ("pump-1", "status", "offline");
    for (lost, back) in [
        (Way::Tcp, Way::Tcp),
        (Way::Tcp, Way::WebSocket),
        (Way::WebSocket, Way::Tcp),
        (Way::WebSocket, Way::WebSocket),
    ] {
        for (will, ended_with) in [(Some(offline), vec![1.0]), (None, vec![1.0, 0.0])] {
            let server = Server::start(LONG).await?;
            let sign_in = |will| sign_in_with("pump-1", KEY, will);
            let online = publish("pump-1", "status", "online");
            let mut older = server.reach(lost).await?;
            assert_eq!(older.ask(&sign_in(Some(offline))).await?, Some(ACCEPTED));
            assert_eq!(older.ask(&online).await?, Some(TAKEN));

            let mut newer = server.reach(back).await?;
            assert_eq!(newer.ask(&sign_in(will)).await?, Some(ACCEPTED));
            assert_eq!(server.ups("pump-1"), ended_with, "{lost:?} {back:?}");
            assert_eq!(newer.ask(&online).await?, Some(TAKEN));
            assert_eq!(older.answer().await?, None, "{lost:?} {back:?}");
            assert_eq!(newer.ask(&online).await?, Some(TAKEN));
            assert_eq!(server.ups("pump-1"), [ended_with, vec![1.0; 2]].concat());
        }
    }
    Ok(())
}

/// The server can learn late that a device has lost its connection. A device that is back by then
/// is not offline, whichever server it came back to, and whatever client id it has now.
#[tokio::test]
async fn a_device_that_is_back_is_not_offline_for_the_session_it_lost() -> TestResult {
    for cache in each_server_cache().await? {
        let installation = Installation::with(cache);
        let one = installation.server(LONG).await?;
        let another = installation.server(LONG).await?;
        for (back_at, client_id, left) in [
            (&another, "pump", 0),
            (&another, "pump-again", 0),
            (&one, "pump-again", 1),
        ] {
            // Of the servers' Valkey, whose tests run side by side, no other has this one.
            let device = Uuid::new_v4().to_string();
            let offline = Some((device.as_str(), "status", "offline"));
            let mut lost = one.reach(Way::Tcp).await?;
            let answer = lost.ask(&sign_in_with("pump", KEY, offline)).await?;
            assert_eq!(answer, Some(ACCEPTED));
            let mut back = back_at.reach(Way::Tcp).await?;
            let answer = back.ask(&sign_in_with(client_id, KEY, offline)).await?;
            assert_eq!(answer, Some(ACCEPTED));

            lost.cut()?;
            one.has_connections(left).await;
            assert!(one.ups(&device).is_empty(), "{client_id}");
            // The session that it has now says when it is gone.
            back.cut()?;
            back_at.has_connections(0).await;
            assert_eq!(one.ups(&device), [0.0], "{client_id}");
        }
    }
    Ok(())
}

/// A Last Will is left out only while a newer session would say that the device is offline.
#[tokio::test]
async fn a_last_will_is_taken_when_no_newer_session_would_say_it() -> TestResult {
    let offline = ("pump-1", "status", "offline");
    let valkey = || Arc::new(LocalCacheBackend::new(100)) as Arc<dyn ServerCache>;
    let goodbye = MqttPacket::Disconnect;
    let ping = MqttPacket::PingReq;
    for (case, cache, credentials, will, older_says, newer_says) in [
        (
            "both are there, and the older one was heard since",
            valkey(),
            KEY,
            Some(offline),
            Some(ping),
            None,
        ),
        (
            "the newer one said goodbye",
            valkey(),
            KEY,
            Some(offline),
            None,
            Some(goodbye),
        ),
        ("it has no Last Will", valkey(), KEY, None, None, None),
        (
            "it says something else",
            valkey(),
            KEY,
            Some(("pump-1", "metrics/lost", "1")),
            None,
            None,
        ),
        (
            "it speaks of another device",
            valkey(),
            KEY,
            Some(("pump-3", "status", "offline")),
            None,
            None,
        ),
        (
            "it may not speak of this one",
            valkey(),
            DEVICE,
            Some(offline),
            None,
            None,
        ),
        (
            "it is of another project",
            valkey(),
            KEY_OF_ANOTHER_PROJECT,
            Some(offline),
            None,
            None,
        ),
        (
            "Valkey does not answer",
            Arc::new(ValkeyAway),
            KEY,
            Some(offline),
            None,
            None,
        ),
    ] {
        let server = Installation::with(cache).server(LONG).await?;
        let mut older = server.reach(Way::Tcp).await?;
        let sign_in = sign_in("pump-1", KEY, 60);
        assert_eq!(older.ask(&sign_in).await?, Some(ACCEPTED), "{case}");
        let mut newer = server.reach(Way::Tcp).await?;
        let sign_in = sign_in_with("pump-1-again", credentials, will);
        assert_eq!(newer.ask(&sign_in).await?, Some(ACCEPTED), "{case}");
        if let Some(ping) = older_says {
            assert_eq!(older.ask(&ping).await?, Some(MqttPacket::PingResp));
        }
        if let Some(goodbye) = newer_says {
            assert_eq!(newer.ask(&goodbye).await?, None);
            server.has_connections(1).await;
        }
        older.cut()?;
        until(|| !server.ups("pump-1").is_empty()).await;
        assert_eq!(server.ups("pump-1"), [0.0], "{case}");
    }
    Ok(())
}

/// A Last Will comes when its device is gone, so it is no sign that the device is up.
#[tokio::test]
async fn a_last_will_is_no_sign_of_life() -> TestResult {
    let server = Server::start(LONG).await?;
    let mut device = server.reach(Way::Tcp).await?;
    let sign_in = sign_in_with("pump-1", KEY, Some(("pump-1", "metrics/lost", "1")));
    assert_eq!(device.ask(&sign_in).await?, Some(ACCEPTED));
    device.cut()?;
    server.has_connections(0).await;
    let rows = server.rows("pump-1");
    let names: Vec<&Value> = rows.iter().map(|row| &row["name"]).collect();
    assert_eq!(names, ["lost"]);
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
    let sign_in = sign_in_with("pump-1", KEY, None);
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
    keep_fixed_times();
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

const FULL: MqttPacket = MqttPacket::ConnAck {
    session_present: false,
    return_code: MQTT_CONNACK_UNAVAILABLE,
};

/// A server holds as many clients over TCP as it is set to, and as many over WebSocket. A device
/// that comes back has the place of the connection it lost.
#[tokio::test]
async fn a_device_that_is_back_is_taken_on_a_server_that_is_full() -> TestResult {
    let (log, _listening) = Logged::start();
    let server = Installation::of_one()
        .server_for(1, |broker| broker)
        .await?;
    for (way, named) in [(Way::Tcp, "TCP"), (Way::WebSocket, "WebSocket")] {
        let mut lost = server.reach(way).await?;
        let device = format!("pump-{way:?}");
        assert_eq!(lost.ask(&sign_in(&device, KEY, 60)).await?, Some(ACCEPTED));
        for another in ["pump-3", "pump-4"] {
            let mut another_device = server.reach(way).await?;
            let sign_in = sign_in(another, KEY, 60);
            assert_eq!(another_device.ask(&sign_in).await?, Some(FULL), "{way:?}");
            assert_eq!(another_device.answer().await?, None);
        }
        // It says who it is first: a wrong password is told from a server that is full.
        let mut stranger = server.reach(way).await?;
        let said = stranger.ask(&sign_in("s", WRONG_KEY, 60)).await?;
        assert_eq!(said, Some(refused(MQTT_CONNACK_BAD_CREDENTIALS)));
        assert_eq!(stranger.answer().await?, None);

        let mut back = server.reach(way).await?;
        assert_eq!(back.ask(&sign_in(&device, KEY, 60)).await?, Some(ACCEPTED));
        assert_eq!(lost.answer().await?, None, "{way:?}");
        let answer = back.ask(&MqttPacket::PingReq).await?;
        assert_eq!(answer, Some(MqttPacket::PingResp));
        let said = format!("MQTT: clients are refused over {named}, as 1 are connected.");
        assert_eq!(log.with(&said).len(), 1, "{:?}", log.lines());
        drop(back);
        server.has_connections(0).await;
    }
    Ok(())
}

/// A connection takes no device's place before its client has signed in. There is room for as
/// many of those as for devices, and what comes on top is closed at once.
#[tokio::test]
async fn connections_that_never_sign_in_take_no_device_s_place() -> TestResult {
    let server = Installation::of_one()
        .server_for(2, |broker| broker)
        .await?;
    for way in [Way::Tcp, Way::WebSocket] {
        let _silent = server.reach(way).await?;
        let mut devices = Vec::new();
        for device in ["pump-1", "pump-3"] {
            let mut client = server.reach(way).await?;
            let sign_in = sign_in(&format!("{device}-{way:?}"), KEY, 60);
            assert_eq!(client.ask(&sign_in).await?, Some(ACCEPTED), "{way:?}");
            devices.push(client);
        }

        let _silent_too = server.reach(way).await?;
        match way {
            Way::Tcp => assert_eq!(server.reach(way).await?.answer().await?, None),
            Way::WebSocket => {
                let refused = server.reach(way).await.err().ok_or("it was taken")?;
                let Some(tungstenite::Error::Http(answer)) = refused.downcast_ref() else {
                    return Err(refused);
                };
                assert_eq!(answer.status(), 503);
                assert_eq!(answer.headers()["retry-after"], "5");
            }
        }
        for device in &mut devices {
            let answer = device.ask(&MqttPacket::PingReq).await?;
            assert_eq!(answer, Some(MqttPacket::PingResp), "{way:?}");
        }
    }
    Ok(())
}

/// The time to sign in is for all of it, and does not start again with each byte that comes.
#[tokio::test]
async fn a_client_has_its_time_to_sign_in_once() -> TestResult {
    let limit = Duration::from_millis(300);
    let server = Installation::of_one()
        .server_for(8, |broker| broker.with_connect_timeout(limit))
        .await?;
    let mut slow = server.reach(Way::Tcp).await?;
    let started = Instant::now();
    for byte in sign_in("pump-1", KEY, 60).encode() {
        if slow.send(vec![byte]).await.is_err() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(server.broker.active_connections(), 0);
    Ok(())
}

/// What a client says over WebSocket is not read to its end when it is larger than a packet is.
#[tokio::test]
async fn a_websocket_message_that_is_too_large_ends_the_connection() -> TestResult {
    let server = Server::start(LONG).await?;
    let mut device = server.reach(Way::WebSocket).await?;
    let sign_in = sign_in("pump-1", KEY, 60);
    assert_eq!(device.ask(&sign_in).await?, Some(ACCEPTED));
    // The head of a message of a megabyte, and nothing of the message.
    let mut head = vec![0x82, 0x80 | 127];
    head.extend_from_slice(&(1_u64 << 20).to_be_bytes());
    head.extend_from_slice(&[0; 4]);
    if let Client::WebSocket(socket) = &mut device {
        socket.get_mut().write_all(&head).await?;
    }
    assert_eq!(device.answer().await?, None);
    server.has_connections(0).await;
    Ok(())
}

/// How a client signs in that names `protocol` and its `level`, and is otherwise like a device.
fn sign_in_as(protocol: &str, level: u8) -> TestResult<Vec<u8>> {
    let connect = sign_in("pump-1", KEY, 60).encode();
    let mut body = vec![0, u8::try_from(protocol.len())?];
    body.extend_from_slice(protocol.as_bytes());
    body.push(level);
    // What follows the head of two bytes, the name `MQTT` with its length, and the level.
    body.extend_from_slice(&connect[9..]);
    let mut packet = vec![0x10, u8::try_from(body.len())?];
    packet.extend_from_slice(&body);
    Ok(packet)
}

/// MQTT 3.1.1 and 3.1 are spoken here. A client that speaks another version is told so.
#[tokio::test]
async fn a_client_that_speaks_another_version_is_told_so() -> TestResult {
    let (log, _listening) = Logged::start();
    let server = Server::start(LONG).await?;
    for way in [Way::Tcp, Way::WebSocket] {
        let mut client = server.reach(way).await?;
        client.send(sign_in_as("MQTT", 5)?).await?;
        let answer = client.answer().await?;
        assert_eq!(answer, Some(refused(MQTT_CONNACK_OTHER_VERSION)), "{way:?}");
        assert_eq!(client.answer().await?, None, "{way:?}");
    }
    let said = "MQTT: a client cannot connect: it speaks another version of MQTT than 3.1.1 (its protocol level is 5).";
    assert_eq!(log.with(said).len(), 2, "{:?}", log.lines());

    // A bridge adds the topmost bit to its level.
    for (protocol, level) in [("MQTT", 4), ("MQTT", 0x84), ("MQIsdp", 3), ("MQIsdp", 0x83)] {
        let mut client = server.reach(Way::Tcp).await?;
        client.send(sign_in_as(protocol, level)?).await?;
        let answer = client.answer().await?;
        assert_eq!(answer, Some(ACCEPTED), "{protocol} {level}");
    }
    Ok(())
}

/// The answer to a client that may not connect is a number. The log says what is wrong.
#[tokio::test]
async fn the_log_says_why_a_client_cannot_sign_in() -> TestResult {
    const ID: &str = "88888888-8888-4888-8888-888888888888";
    const ANOTHER_KEY: Credentials = (None, "99999999-9999-4999-8999-999999999999");
    let (log, _listening) = Logged::start();
    let installation = Installation::of_one();
    let server = installation.server(LONG).await?;
    let key = || TelemetryKeyPolicy::server(ID, "proj-1", ANOTHER_KEY.1);
    let switched_off = TelemetryKeyPolicy {
        enabled: false,
        ..key()
    };
    let expired = TelemetryKeyPolicy {
        expired: true,
        ..key()
    };
    let for_browsers = TelemetryKeyPolicy::browser(ID, "proj-1", ANOTHER_KEY.1);
    let wrong_secret = (DEVICE.0, KEY.1);
    let cases = [
        (WRONG_KEY, None, "missing or invalid credentials."),
        (wrong_secret, None, "missing or invalid credentials."),
        (
            ANOTHER_KEY,
            Some(switched_off),
            "This telemetry ingestion key has been disabled. (ingestion key 88888888-8888-4888-8888-888888888888)",
        ),
        (
            ANOTHER_KEY,
            Some(expired),
            "This telemetry ingestion key expired. (ingestion key 88888888-8888-4888-8888-888888888888)",
        ),
        (
            ANOTHER_KEY,
            Some(for_browsers),
            "A browser ingestion key cannot be used for MQTT ingest. Use a server ingestion key. (ingestion key 88888888-8888-4888-8888-888888888888)",
        ),
        (KEY, None, PROJECT_BLOCKED_MESSAGE),
    ];
    for (case, (credentials, key, why)) in cases.into_iter().enumerate() {
        if let Some(key) = key {
            installation.keys.upsert_key(key);
        }
        if why == PROJECT_BLOCKED_MESSAGE {
            installation.keys.block_project("proj-1");
        }
        let device = format!("pump-{case}");
        let mut client = server.reach(Way::Tcp).await?;
        let answer = client.ask(&sign_in(&device, credentials, 60)).await?;
        assert_eq!(answer, Some(refused(MQTT_CONNACK_BAD_CREDENTIALS)), "{why}");
        assert_eq!(client.answer().await?, None, "{why}");
        let line = format!(r#"MQTT: CONNECT rejected for client "{device}": {why}"#);
        assert_eq!(log.with(&line).len(), 1, "{line}: {:?}", log.lines());
    }
    for (_, secret) in [KEY, WRONG_KEY, ANOTHER_KEY, DEVICE] {
        assert!(log.with(secret).is_empty());
    }
    Ok(())
}

/// Who signs in, what changes on the server then, what they send, and why the server says it closes
/// the connection.
type Case = (Credentials, fn(&Installation), Vec<u8>, &'static str);

/// A connection that the server closes over what its client sent, or may no longer send.
#[tokio::test]
async fn the_log_says_why_a_client_s_connection_is_closed() -> TestResult {
    let (log, _listening) = Logged::start();
    let installation = Installation::of_one();
    let server = installation.server(LONG).await?;
    let reading = || publish("pump-2", "metrics/temp", "21.5").encode();
    let cases: [Case; 7] = [
        // The head of a publish that says how large it is.
        (
            KEY,
            |_| {},
            vec![0x30, 0x81, 0xc0, 0x08],
            "a packet of 139265 bytes exceeds the limit of 139264.",
        ),
        (
            KEY,
            |_| {},
            vec![0x36, 0x00],
            "what it sent is not MQTT 3.1.1: a PUBLISH has the quality of service 3.",
        ),
        (
            KEY,
            |_| {},
            vec![0x32, 0x03, 0x00, 0x01, b't'],
            "what it sent is not MQTT 3.1.1: a packet ends too early.",
        ),
        (
            KEY,
            |_| {},
            sign_in("pump-2", KEY, 60).encode(),
            "what it sent is not MQTT 3.1.1: it sent a second CONNECT.",
        ),
        (
            KEY,
            |installation| installation.buffer.set_backpressure(Some(503)),
            reading(),
            "what it sent cannot be taken now: ",
        ),
        (
            KEY,
            |installation| installation.keys.remove_key(KEY_ID),
            reading(),
            "ingestion key 11111111-1111-4111-8111-111111111111 was deleted, or its secret was reset.",
        ),
        (
            DEVICE,
            |installation| {
                let (id, _) = DEVICE;
                installation.keys.remove_iot_device(id.unwrap_or_default());
            },
            reading(),
            "device credential 44444444-4444-4444-8444-444444444444 was revoked or deleted, or its secret was reset.",
        ),
    ];
    for (case, (credentials, change, sent, why)) in cases.into_iter().enumerate() {
        let device = format!("pump-{case}");
        let mut client = server.reach(Way::Tcp).await?;
        let sign_in = sign_in_with(&device, credentials, None);
        assert_eq!(client.ask(&sign_in).await?, Some(ACCEPTED), "{why}");
        change(&installation);
        client.send(sent).await?;
        assert_eq!(client.answer().await?, None, "{why}");
        installation.buffer.set_backpressure(None);
        let line = format!(r#"MQTT: closing client "{device}": {why}"#);
        assert_eq!(log.with(&line).len(), 1, "{line}: {:?}", log.lines());
    }
    Ok(())
}

/// Whoever reaches the server can be turned away as often as they like. That does not fill the log.
#[tokio::test]
async fn the_log_names_sixty_clients_a_minute_that_are_turned_away() -> TestResult {
    let (log, _listening) = Logged::start();
    let server = Server::start(LONG).await?;
    for _ in 0..70 {
        let mut client = server.reach(Way::Tcp).await?;
        let answer = client.ask(&sign_in("pump-1", WRONG_KEY, 60)).await?;
        assert_eq!(answer, Some(refused(MQTT_CONNACK_BAD_CREDENTIALS)));
    }
    assert_eq!(log.with("MQTT: CONNECT rejected").len(), 60);
    let more = "MQTT: more clients are turned away. The log names 60 of them a minute.";
    assert_eq!(log.with(more).len(), 1, "{:?}", log.lines());
    Ok(())
}

/// The largest payload that is taken fits into a packet.
#[tokio::test]
async fn a_publish_of_128_kb_is_taken() -> TestResult {
    let server = Server::start(LONG).await?;
    for (way, device) in [(Way::Tcp, "pump-1"), (Way::WebSocket, "pump-3")] {
        let mut client = server.reach(way).await?;
        let answer = client.ask(&sign_in(device, KEY, 60)).await?;
        assert_eq!(answer, Some(ACCEPTED), "{way:?}");
        let mut payload = r#"{"value": 21.5}"#.to_string();
        payload.push_str(&" ".repeat(128 * 1024 - payload.len()));
        let largest = publish(device, "metrics/temp", &payload);
        assert_eq!(client.ask(&largest).await?, Some(TAKEN), "{way:?}");
        let rows = server.rows(device);
        let is_stored = rows
            .iter()
            .any(|row| row["name"] == "temp" && row["value"] == 21.5);
        assert!(is_stored, "{way:?}: {rows:?}");
    }
    Ok(())
}

/// A client over WebSocket names what it speaks, and a browser hangs up unless the server repeats
/// one of the names.
#[tokio::test]
async fn a_client_over_websocket_hears_a_name_that_it_offered() -> TestResult {
    let server = Server::start(LONG).await?;
    for (offered, heard) in [
        ("mqtt", "mqtt"),
        ("mqttv3.1", "mqttv3.1"),
        ("mqttv3.1, mqtt", "mqtt"),
    ] {
        let mut request = format!("ws://{}/mqtt", server.web).into_client_request()?;
        let headers = request.headers_mut();
        headers.insert("sec-websocket-protocol", offered.parse()?);
        let (_, answer) = connect_async(request).await?;
        let named = &answer.headers()["sec-websocket-protocol"];
        assert_eq!(named, heard, "{offered}");
    }
    Ok(())
}

/// An ingest buffer that sleeps `delay_ms` on every WAL append to simulate disk sync + rest,
/// while counting append calls and storing rows in an inner [`MemoryIngestBuffer`].
struct SlowIngestBuffer {
    inner: Arc<MemoryIngestBuffer>,
    delay_ms: AtomicU64,
    append_calls: AtomicUsize,
}

impl SlowIngestBuffer {
    fn new(delay_ms: u64) -> Self {
        Self {
            inner: Arc::new(MemoryIngestBuffer::new()),
            delay_ms: AtomicU64::new(delay_ms),
            append_calls: AtomicUsize::new(0),
        }
    }

    fn set_delay_ms(&self, ms: u64) {
        self.delay_ms.store(ms, Ordering::SeqCst);
    }

    fn append_calls(&self) -> usize {
        self.append_calls.load(Ordering::SeqCst)
    }

    fn metric_rows_for(&self, device: &str) -> Vec<Value> {
        let mut rows = self.inner.rows_for_table("MetricItemV3");
        rows.retain(|row| row["attributes"]["device.id"] == device);
        rows
    }
}

#[async_trait::async_trait]
impl IngestBuffer for SlowIngestBuffer {
    async fn append(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        self.append_calls.fetch_add(1, Ordering::SeqCst);
        let ms = self.delay_ms.load(Ordering::SeqCst);
        if ms > 0 {
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
        self.inner.append(record).await
    }

    async fn read_pending(&self) -> Result<Vec<WalRecord>, ClickHouseError> {
        self.inner.read_pending().await
    }

    fn buffered_bytes(&self) -> u64 {
        self.inner.buffered_bytes()
    }
}

/// Reads complete MQTT packets from `stream` into `buf` until at least one packet is decoded.
async fn read_next_packet(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
) -> TestResult<Option<MqttPacket>> {
    let mut chunk = [0u8; 4096];
    loop {
        match MqttPacket::decode(buf) {
            Ok((pkt, used)) => {
                buf.drain(..used);
                return Ok(Some(pkt));
            }
            Err(ou_ingest::secondary::MqttReadError::Incomplete) => {
                let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut chunk))
                    .await??;
                if n == 0 {
                    return Ok(None);
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(err) => return Err(err.into()),
        }
    }
}

/// Regression for #21748: a busy gateway over one MQTT connection batches writes onto a slow
/// WAL, answers PINGREQ immediately while writes are in flight, stamps readings at socket-read
/// time, drains buffered readings when superseded by a reconnect, and still never acknowledges
/// an unwritten publish (#15722).
#[tokio::test]
async fn gateway_publishes_on_one_connection_batch_answer_pings_and_drain_on_reconnect(
) -> TestResult {
    let keys = Arc::new(InMemoryTelemetryKeyStore::new());
    keys.upsert_key(TelemetryKeyPolicy::server(KEY_ID, "proj-1", KEY.1));
    let slow = Arc::new(SlowIngestBuffer::new(50));
    let slow_buf: Arc<dyn IngestBuffer> = slow.clone();
    let broker = Arc::new(MqttBroker::new(keys, slow_buf, 16));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let tcp = listener.local_addr()?;
    let serving = Arc::clone(&broker);
    tokio::spawn(async move {
        let (_running, stopped) = tokio::sync::oneshot::channel();
        serving.serve_tcp(listener, stopped).await
    });

    // 1. 80 QoS 1 publishes over one connection against a 50ms/append WAL finish in <2s with far
    //    fewer than 80 WAL appends (serial writes would take >4s and 80 appends).
    let mut gw = TcpStream::connect(tcp).await?;
    let mut gw_buf = Vec::new();
    gw.write_all(&sign_in_with("gw-batch", KEY, None).encode())
        .await?;
    assert_eq!(
        read_next_packet(&mut gw, &mut gw_buf).await?,
        Some(ACCEPTED)
    );

    let started = Instant::now();
    for idx in 1u16..=80 {
        let pkt = MqttPacket::Publish {
            topic: format!("oneuptime/plant/dev-{idx}/metrics/temp"),
            qos: 1,
            packet_id: Some(idx),
            payload: format!("{idx}").into_bytes(),
        };
        gw.write_all(&pkt.encode()).await?;
        if idx % 10 == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    let mut acked = Vec::with_capacity(80);
    for _ in 0..80 {
        match read_next_packet(&mut gw, &mut gw_buf).await? {
            Some(MqttPacket::PubAck { packet_id }) => acked.push(packet_id),
            other => return Err(format!("expected PubAck, got {other:?}").into()),
        }
    }
    let elapsed = started.elapsed();
    let expected_ids: Vec<u16> = (1u16..=80).collect();
    assert_eq!(acked, expected_ids, "PubAcks must preserve packet order");
    assert!(
        elapsed < Duration::from_secs(2),
        "80 batched publishes took {elapsed:?} (serial would take >=4s)"
    );
    let batch_appends = slow.append_calls();
    assert!(
        batch_appends < 30,
        "expected batched WAL appends (<30) for 80 publishes, saw {batch_appends}"
    );
    for idx in 1u16..=80 {
        let rows = slow.metric_rows_for(&format!("dev-{idx}"));
        assert!(
            rows.iter()
                .any(|r| r["name"] == "temp" && r["value"] == f64::from(idx)),
            "missing stored reading for dev-{idx}"
        );
    }

    // 2. PINGREQ is answered immediately while a 300ms WAL write is in flight, and a reading
    //    sent during that write is stamped at socket-read time rather than write-completion time.
    slow.set_delay_ms(300);
    let first = MqttPacket::Publish {
        topic: "oneuptime/plant/ping-first/metrics/temp".to_string(),
        qos: 1,
        packet_id: Some(201),
        payload: b"11".to_vec(),
    };
    gw.write_all(&first.encode()).await?;
    tokio::time::sleep(Duration::from_millis(30)).await;

    let read_target = Utc::now();
    let second = MqttPacket::Publish {
        topic: "oneuptime/plant/ping-second/metrics/temp".to_string(),
        qos: 1,
        packet_id: Some(202),
        payload: b"22".to_vec(),
    };
    gw.write_all(&second.encode()).await?;
    let ping_sent = Instant::now();
    gw.write_all(&MqttPacket::PingReq.encode()).await?;

    let first_reply = read_next_packet(&mut gw, &mut gw_buf).await?;
    let ping_rtt = ping_sent.elapsed();
    assert_eq!(
        first_reply,
        Some(MqttPacket::PingResp),
        "PINGREQ must be answered before the 300ms in-flight WAL write finishes"
    );
    assert!(
        ping_rtt < Duration::from_millis(150),
        "PINGRESP waited {ping_rtt:?} behind in-flight WAL write"
    );
    assert_eq!(
        read_next_packet(&mut gw, &mut gw_buf).await?,
        Some(MqttPacket::PubAck { packet_id: 201 })
    );
    assert_eq!(
        read_next_packet(&mut gw, &mut gw_buf).await?,
        Some(MqttPacket::PubAck { packet_id: 202 })
    );
    let second_rows = slow.metric_rows_for("ping-second");
    let second_time_str = second_rows
        .iter()
        .find(|r| r["name"] == "temp")
        .and_then(|r| r["time"].as_str())
        .ok_or("missing time on ping-second reading")?;
    let second_naive = NaiveDateTime::parse_from_str(second_time_str, "%Y-%m-%d %H:%M:%S%.f")?;
    let second_dt: DateTime<Utc> = second_naive.and_utc();
    let skew_ms = (second_dt - read_target).num_milliseconds().abs();
    assert!(
        skew_ms < 150,
        "reading timestamp drifted {skew_ms}ms from socket-read time (write delay was 300ms)"
    );

    // 3. Reconnecting with the same client id drains buffered readings of the older session
    //    before ending it so no readings are dropped.
    slow.set_delay_ms(120);
    let mut old_conn = TcpStream::connect(tcp).await?;
    let mut old_buf = Vec::new();
    old_conn
        .write_all(&sign_in_with("gw-reconnect", KEY, None).encode())
        .await?;
    assert_eq!(
        read_next_packet(&mut old_conn, &mut old_buf).await?,
        Some(ACCEPTED)
    );
    let mut burst = Vec::new();
    for idx in 1u16..=10 {
        burst.extend_from_slice(
            &MqttPacket::Publish {
                topic: format!("oneuptime/plant/reconn-{idx}/metrics/temp"),
                qos: 0,
                packet_id: None,
                payload: format!("{idx}").into_bytes(),
            }
            .encode(),
        );
    }
    old_conn.write_all(&burst).await?;
    tokio::time::sleep(Duration::from_millis(20)).await;

    let mut new_conn = TcpStream::connect(tcp).await?;
    let mut new_buf = Vec::new();
    new_conn
        .write_all(&sign_in_with("gw-reconnect", KEY, None).encode())
        .await?;
    assert_eq!(
        read_next_packet(&mut new_conn, &mut new_buf).await?,
        Some(ACCEPTED)
    );
    for idx in 1u16..=10 {
        let rows = slow.metric_rows_for(&format!("reconn-{idx}"));
        assert!(
            rows.iter()
                .any(|r| r["name"] == "temp" && r["value"] == f64::from(idx)),
            "superseded session lost reading reconn-{idx}"
        );
    }

    // 4. A failed WAL write still never acknowledges any publish in the batch (#15722).
    slow.set_delay_ms(0);
    slow.inner.set_backpressure(Some(503));
    let mut failing_batch = Vec::new();
    for pid in 301u16..=303 {
        failing_batch.extend_from_slice(
            &MqttPacket::Publish {
                topic: format!("oneuptime/plant/fail-{pid}/metrics/temp"),
                qos: 1,
                packet_id: Some(pid),
                payload: b"1".to_vec(),
            }
            .encode(),
        );
    }
    new_conn.write_all(&failing_batch).await?;
    assert_eq!(
        read_next_packet(&mut new_conn, &mut new_buf).await?,
        None,
        "failed batched WAL write must close connection without PubAck (#15722)"
    );
    Ok(())
}
