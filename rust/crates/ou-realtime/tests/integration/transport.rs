//! Engine.IO sessions as engine.io keeps them - pinged, closed once a page stops answering,
//! moved from long-polling to a WebSocket only through the probe - and long-polling that works
//! whichever replica a request reaches: the replica holding the session answers it over the bus.

use async_trait::async_trait;
use axum::middleware::from_fn;
use axum::routing::get;
use axum::Router;
use futures::{SinkExt as _, StreamExt as _};
use http::{HeaderValue, StatusCode};
use ou_base_api::announce_access_change;
use ou_cache::{CacheError, LocalCacheBackend, PubSubBackend, ValkeyCacheBackend};
use ou_db_pg::AccessChange;
use ou_realtime::*;
use ou_runtime::answer_memory;
use ou_runtime::requests::work_to_the_end;
use ou_runtime::shared_memory::SharedMemory;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Barrier};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Lets in every page carrying a token, as the person the token names, and reads them
/// everything: these tests are of the transport.
#[derive(Debug)]
struct OpenDoor;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

#[async_trait]
impl RealtimeAuthProvider for OpenDoor {
    async fn authenticate_join(
        &self,
        creds: &HandshakeCredentials,
        _tenant_id: &str,
        _model_name: Option<&str>,
    ) -> Result<HandshakeAuthResult, AuthProviderError> {
        let Some(token) = creds.access_token() else {
            return Ok(HandshakeAuthResult::AuthenticationRequired);
        };
        Ok(HandshakeAuthResult::Allowed {
            session: RealtimeSocketSession {
                user_id: token.to_string(),
                is_master_admin: false,
                session_id: None,
                issued_at_ms: now_ms() - 1_000,
                expires_at_ms: now_ms() + 3_600_000,
                session_facts: None,
            },
            can_read_model: true,
        })
    }

    async fn load_reader(
        &self,
        identity: &RealtimeReaderIdentity,
        project_id: &str,
    ) -> Result<Option<RealtimeReader>, AuthProviderError> {
        Ok(Some(RealtimeReader::new(
            RealtimeReaders::key_for(identity, project_id),
            identity.clone(),
            project_id.to_string(),
            false,
            Vec::new(),
        )))
    }

    async fn reads_every_record(&self, _reader: &RealtimeReader, _model_name: &str) -> bool {
        true
    }

    async fn get_readable_ids(
        &self,
        _reader: &RealtimeReader,
        _model_name: &str,
        model_ids: &[String],
        _include_deleted: bool,
    ) -> Result<Vec<String>, AuthProviderError> {
        Ok(model_ids.to_vec())
    }
}

/// Pings often, and closes a page that does not answer soon after.
fn quick() -> EngineTimings {
    EngineTimings {
        ping_interval: Duration::from_millis(150),
        ping_timeout: Duration::from_millis(300),
        upgrade_timeout: Duration::from_millis(300),
        relay_timeout: Duration::from_millis(500),
    }
}

/// Pings seldom: a test's requests are not interrupted by pings.
fn steady() -> EngineTimings {
    EngineTimings {
        ping_interval: Duration::from_millis(400),
        ping_timeout: Duration::from_secs(5),
        ..quick()
    }
}

/// A replica on `bus`, listening to it, and serving.
struct Replica {
    server: Arc<RealtimeServer>,
    base: String,
    port: u16,
    serving: tokio::task::JoinHandle<()>,
}

impl Drop for Replica {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

async fn replica(
    bus: RealtimeBus,
    timings: EngineTimings,
) -> Result<Replica, Box<dyn std::error::Error>> {
    replica_with(bus, timings, SocketLimits::default(), |routes| routes).await
}

/// A replica whose sockets have `limits`, and whose routes are served as `around` makes them.
async fn replica_with(
    bus: RealtimeBus,
    timings: EngineTimings,
    limits: SocketLimits,
    around: impl FnOnce(Router) -> Router,
) -> Result<Replica, Box<dyn std::error::Error>> {
    let server = RealtimeServerBuilder::new(
        Arc::new(OpenDoor),
        Arc::new(InMemoryPostmortemDocumentStore::default()),
        bus,
    )
    .timings(timings)
    .session_tick(Duration::from_millis(50))
    .socket_limits(limits)
    .start()
    .await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let router = around(server.router());
    let serving = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(Replica {
        server,
        base: format!("http://127.0.0.1:{port}{REALTIME_SOCKET_PATH}"),
        port,
        serving,
    })
}

async fn websocket(port: u16, query: &str) -> Result<Ws, Box<dyn std::error::Error>> {
    let url =
        format!("ws://127.0.0.1:{port}{REALTIME_SOCKET_PATH}?EIO=4&transport=websocket{query}");
    let mut request = url.into_client_request()?;
    request.headers_mut().insert(
        http::header::COOKIE,
        HeaderValue::from_static("user-token=someone"),
    );
    let (ws, _) = tokio_tungstenite::connect_async(request).await?;
    Ok(ws)
}

/// The next text frame, or `None` once the WebSocket is closed.
async fn next_text(ws: &mut Ws) -> Result<Option<String>, Box<dyn std::error::Error>> {
    for _ in 0..100 {
        match tokio::time::timeout(Duration::from_secs(5), ws.next()).await? {
            Some(Ok(Message::Text(text))) => return Ok(Some(text.to_string())),
            Some(Ok(Message::Close(_)) | Err(_)) | None => return Ok(None),
            Some(Ok(_)) => {}
        }
    }
    Err("no text came".into())
}

/// Opens a long-polling session at `base`, returning its id.
pub(crate) async fn open_polling(
    http: &reqwest::Client,
    base: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let open = http
        .get(format!("{base}?EIO=4&transport=polling"))
        .header("cookie", "user-token=someone")
        .send()
        .await?
        .text()
        .await?;
    match EnginePacket::decode(&open)? {
        EnginePacket::Open(open) => Ok(open.sid),
        other => Err(format!("expected an open, got {other:?}").into()),
    }
}

async fn poll(
    http: &reqwest::Client,
    base: &str,
    sid: &str,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let answer = tokio::time::timeout(
        Duration::from_secs(10),
        http.get(format!("{base}?EIO=4&transport=polling&sid={sid}"))
            .send(),
    )
    .await??;
    Ok((answer.status(), answer.text().await?))
}

pub(crate) async fn post(
    http: &reqwest::Client,
    base: &str,
    sid: &str,
    body: &str,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let answer = tokio::time::timeout(
        Duration::from_secs(10),
        http.post(format!("{base}?EIO=4&transport=polling&sid={sid}"))
            .body(body.to_string())
            .send(),
    )
    .await??;
    Ok((answer.status(), answer.text().await?))
}

async fn until(done: impl Fn() -> bool) -> TestResult {
    for _ in 0..400 {
        if done() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Err("waited too long".into())
}

#[tokio::test]
async fn a_page_is_pinged_and_one_that_stops_answering_is_closed() -> TestResult {
    let here = replica(RealtimeBus::in_memory(), quick()).await?;
    let mut ws = websocket(here.port, "").await?;
    let open = next_text(&mut ws).await?.ok_or("an open")?;
    let EnginePacket::Open(open) = EnginePacket::decode(&open)? else {
        return Err("expected an open".into());
    };
    // As the server keeps them.
    assert_eq!((open.ping_interval, open.ping_timeout), (150, 300));
    assert!(open.upgrades.is_empty());
    // Its id ends with the tag of the replica holding it.
    assert!(open.sid.ends_with(&here.server.bus().node_tag()));

    // Answered: pinged again.
    for _ in 0..2 {
        assert_eq!(next_text(&mut ws).await?.as_deref(), Some("2"));
        ws.send(Message::Text("3".into())).await?;
    }
    // Not answered: closed.
    assert_eq!(next_text(&mut ws).await?.as_deref(), Some("2"));
    assert_eq!(next_text(&mut ws).await?, None);
    until(|| here.server.connected_socket_count() == 0).await?;

    // A page that leaves is pinged no more.
    let mut gone = websocket(here.port, "").await?;
    assert!(next_text(&mut gone).await?.is_some());
    gone.close(None).await?;
    until(|| here.server.connected_socket_count() == 0).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    Ok(())
}

#[tokio::test]
async fn a_poll_waits_for_what_comes_and_hears_its_session_close() -> TestResult {
    let here = replica(RealtimeBus::in_memory(), steady()).await?;
    let http = reqwest::Client::new();
    let sid = open_polling(&http, &here.base).await?;

    // Nothing waits: the poll waits for the ping.
    assert_eq!(
        poll(&http, &here.base, &sid).await?,
        (StatusCode::OK, "2".to_string())
    );
    assert_eq!(
        post(&http, &here.base, &sid, "3").await?,
        (StatusCode::OK, "ok".to_string())
    );
    // What comes while it waits goes at once.
    let (waited, posted) = tokio::join!(poll(&http, &here.base, &sid), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        post(&http, &here.base, &sid, "40").await
    });
    assert_eq!(posted?.0, StatusCode::OK);
    let (status, body) = waited?;
    assert_eq!(status, StatusCode::OK);
    assert!(body.starts_with("40{\"sid\":"), "{body}");

    // A poll waiting when its session closes hears so; the session is then unknown.
    let (waited, closed) = tokio::join!(poll(&http, &here.base, &sid), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        post(&http, &here.base, &sid, "1").await
    });
    assert_eq!(closed?.0, StatusCode::OK);
    assert_eq!(waited?, (StatusCode::OK, "1".to_string()));
    let (status, body) = poll(&http, &here.base, &sid).await?;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::BAD_REQUEST, "Session ID unknown")
    );

    // A session whose page stops answering its pings is closed.
    let pinging = replica(RealtimeBus::in_memory(), quick()).await?;
    let quiet = open_polling(&http, &pinging.base).await?;
    assert_eq!(poll(&http, &pinging.base, &quiet).await?.1, "2");
    assert_eq!(poll(&http, &pinging.base, &quiet).await?.1, "1");
    assert_eq!(
        poll(&http, &pinging.base, &quiet).await?.0,
        StatusCode::BAD_REQUEST
    );
    Ok(())
}

#[tokio::test]
async fn a_long_polling_session_moves_to_a_websocket_only_through_its_probe() -> TestResult {
    let here = replica(
        RealtimeBus::in_memory(),
        EngineTimings {
            ping_interval: Duration::from_secs(5),
            ..steady()
        },
    )
    .await?;
    let http = reqwest::Client::new();

    // Something other than the probe ends the probe, and the session goes on polling.
    let sid = open_polling(&http, &here.base).await?;
    let mut probe = websocket(here.port, &format!("&sid={sid}")).await?;
    probe.send(Message::Text("40".into())).await?;
    assert_eq!(next_text(&mut probe).await?, None);
    assert_eq!(post(&http, &here.base, &sid, "40").await?.0, StatusCode::OK);
    assert!(poll(&http, &here.base, &sid).await?.1.starts_with("40{"));

    // So does a probe that is not finished in time.
    let mut slow = websocket(here.port, &format!("&sid={sid}")).await?;
    slow.send(Message::Text("2probe".into())).await?;
    assert_eq!(next_text(&mut slow).await?.as_deref(), Some("3probe"));
    assert_eq!(next_text(&mut slow).await?, None);
    // Its probe's noop went to the session's next poll.
    assert_eq!(poll(&http, &here.base, &sid).await?.1, "6");

    // Finished: what waited goes on the WebSocket, and the session lives there.
    let mut upgraded = websocket(here.port, &format!("&sid={sid}")).await?;
    upgraded.send(Message::Text("2probe".into())).await?;
    assert_eq!(next_text(&mut upgraded).await?.as_deref(), Some("3probe"));
    // One probe at a time: another is refused while it probes.
    assert!(websocket(here.port, &format!("&sid={sid}")).await.is_err());
    assert_eq!(
        post(
            &http,
            &here.base,
            &sid,
            &join_frame(&Uuid::new_v4().to_string())
        )
        .await?
        .0,
        StatusCode::OK
    );
    upgraded.send(Message::Text("5".into())).await?;
    let heard = next_text(&mut upgraded).await?.ok_or("what waited")?;
    assert_eq!(heard, r#"437[{"outcome":"Joined"}]"#);
    // A poll after it is let go at once.
    assert_eq!(poll(&http, &here.base, &sid).await?.1, "6");
    upgraded.close(None).await?;
    until(|| here.server.connected_socket_count() == 0).await?;
    Ok(())
}

/// Joins the project-usage room of `project` through the long-polling requests of session `sid`,
/// sent to `base`, wherever the session is held, returning the join's answer.
async fn join_usage_through(
    http: &reqwest::Client,
    base: &str,
    sid: &str,
    project: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let body = format!("40{ENGINE_IO_POLLING_SEPARATOR}{}", join_frame(project));
    assert_eq!(
        post(http, base, sid, &body).await?,
        (StatusCode::OK, "ok".to_string())
    );
    for _ in 0..10 {
        let (status, body) = poll(http, base, sid).await?;
        assert_eq!(status, StatusCode::OK);
        for packet in EnginePacket::decode_polling_batch(&body)? {
            match packet {
                EnginePacket::Ping(_) => {
                    post(http, base, sid, "3").await?;
                }
                EnginePacket::Message(message) => {
                    if let Some(answer) = message.strip_prefix("37") {
                        let mut args: Vec<Value> = serde_json::from_str(answer)?;
                        return Ok(args.pop().ok_or("an answer")?);
                    }
                }
                _ => {}
            }
        }
    }
    Err("the join was not answered".into())
}

/// A page's join of `project`'s usage room, asking for an answer under 7.
fn join_frame(project: &str) -> String {
    SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(7),
        event: client_events::LISTEN_TO_PROJECT_USAGE.to_string(),
        args: vec![json!({ "tenantId": project })],
    }
    .encode_engine_frame()
}

/// What a page asked with `event` and `payload` through the long-polling requests of session
/// `sid`, sent to `base`: the answer under `ack`.
async fn ask_through(
    http: &reqwest::Client,
    base: &str,
    sid: &str,
    (event, payload, ack): (&str, Value, u64),
) -> Result<Value, Box<dyn std::error::Error>> {
    let frame = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(ack),
        event: event.to_string(),
        args: vec![payload],
    }
    .encode_engine_frame();
    assert_eq!(post(http, base, sid, &frame).await?.0, StatusCode::OK);
    for _ in 0..10 {
        for packet in EnginePacket::decode_polling_batch(&poll(http, base, sid).await?.1)? {
            if let EnginePacket::Message(message) = packet {
                if let Some(answer) = message.strip_prefix(&format!("3{ack}")) {
                    let mut args: Vec<Value> = serde_json::from_str(answer)?;
                    return Ok(args.pop().ok_or("an answer")?);
                }
            }
        }
    }
    Err(format!("{event} was not answered").into())
}

#[tokio::test]
async fn what_another_replica_sends_reaches_the_pages_here() -> TestResult {
    let shared = Arc::new(LocalCacheBackend::new(100));
    let here = replica(RealtimeBus::with_pubsub(shared.clone()), steady()).await?;
    let elsewhere = here.server.bus().peer();
    let http = reqwest::Client::new();
    let project = Uuid::new_v4().to_string();
    let incident = Uuid::new_v4().to_string();
    let record = Uuid::new_v4().to_string();

    // A page here listens to the project's usage, its incidents made, and a postmortem.
    let sid = open_polling(&http, &here.base).await?;
    let usage = join_usage_through(&http, &here.base, &sid, &project).await?;
    assert_eq!(usage, json!({ "outcome": "Joined" }));
    let listen = json!({
        "modelName": "Incident",
        "modelType": "Postgres",
        "eventType": "Create",
        "tenantId": project,
    });
    let incidents = (client_events::LISTEN_TO_MODEL_EVENT, listen, 8);
    let joined = ask_through(&http, &here.base, &sid, incidents).await?;
    assert_eq!(joined, json!({ "outcome": "Joined" }));
    let open = json!({ "tenantId": project, "incidentId": incident, "stateVector": "" });
    let postmortem = (client_events::JOIN_POSTMORTEM_DOCUMENT, open, 9);
    let opened = ask_through(&http, &here.base, &sid, postmortem).await?;
    assert_eq!(opened["isJoined"], json!(true));

    // Another replica tells of each.
    let origin = elsewhere.node_id().to_string();
    let edit = "AQHMm4qlCgAHAQdkZWZhdWx0AwlwYXJhZ3JhcGgA".to_string();
    let used = AccessChange::ProjectUsageChanged {
        project_id: project.clone(),
    };
    announce_access_change(shared.as_ref(), used).await?;
    for message in [
        ClusterMessage::ModelEvents {
            origin: origin.clone(),
            tenant_id: project.clone(),
            model_name: "Incident".to_string(),
            event_type: ModelEventType::Create,
            model_ids: vec![record.clone()],
            owner_ids: std::collections::HashMap::new(),
            readers_before: None,
        },
        ClusterMessage::PostmortemEvent {
            origin: origin.clone(),
            tenant_id: project.clone(),
            incident_id: incident.clone(),
            event: PostmortemDocumentEvent {
                kind: PostmortemDocumentEventKind::Update,
                update: edit.clone(),
            },
            exclude_socket_id: None,
        },
    ] {
        elsewhere.publish_cluster(&message).await?;
    }

    // The page hears all three.
    let mut heard = String::new();
    for _ in 0..10 {
        let wanted = [
            project_usage_room_id(&project),
            record.clone(),
            edit.clone(),
        ];
        if wanted.iter().all(|part| heard.contains(part.as_str())) {
            return Ok(());
        }
        heard.push_str(&poll(&http, &here.base, &sid).await?.1);
    }
    Err(format!("the page heard only {heard}").into())
}

/// A page that takes nothing of what it is sent, by long-polling or on a WebSocket, answers its
/// pings all the same. It is closed once as much waits for it as one page may hold, however few
/// messages that is. A page that reads hears each of them.
#[tokio::test]
async fn a_page_that_takes_nothing_is_closed_before_it_holds_much() -> TestResult {
    const MIB: usize = 1024 * 1024;
    let here = replica(RealtimeBus::in_memory(), EngineTimings::default()).await?;
    let elsewhere = here.server.bus().peer();
    let http = reqwest::Client::new();
    let (project, incident) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let open = json!({ "tenantId": project, "incidentId": incident, "stateVector": "" });
    let join = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(1),
        event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
        args: vec![open.clone()],
    };

    let polls = open_polling(&http, &here.base).await?;
    post(&http, &here.base, &polls, "40").await?;
    let postmortem = (client_events::JOIN_POSTMORTEM_DOCUMENT, open, 1);
    ask_through(&http, &here.base, &polls, postmortem).await?;
    let (mut reads, mut reads_nothing) = (
        websocket(here.port, "").await?,
        websocket(here.port, "").await?,
    );
    for ws in [&mut reads, &mut reads_nothing] {
        ws.send(Message::Text("40".into())).await?;
        ws.send(Message::Text(join.encode_engine_frame().into()))
            .await?;
        // Its session, its namespace and the document.
        for _ in 0..3 {
            next_text(ws).await?.ok_or("an answer")?;
        }
    }
    assert_eq!(here.server.connected_socket_count(), 3);

    // Somebody writes on another server: 60 MB in all, of which the connection of the page that
    // reads nothing takes a few.
    for _ in 0..60 {
        elsewhere
            .publish_cluster(&long_edit(&elsewhere, &project, &incident, MIB))
            .await?;
        let heard = next_text(&mut reads).await?.ok_or("the edit")?;
        assert!(heard.len() > MIB, "{} bytes", heard.len());
    }
    until(|| here.server.connected_socket_count() == 1).await?;
    let (status, heard) = poll(&http, &here.base, &polls).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{} bytes", heard.len());
    assert_eq!(heard, "Session ID unknown");
    Ok(())
}

/// An edit of `bytes` that `from` tells the other replicas of.
fn long_edit(from: &RealtimeBus, project: &str, incident: &str, bytes: usize) -> ClusterMessage {
    ClusterMessage::PostmortemEvent {
        origin: from.node_id().to_string(),
        tenant_id: project.to_string(),
        incident_id: incident.to_string(),
        event: PostmortemDocumentEvent {
            kind: PostmortemDocumentEventKind::Update,
            update: "A".repeat(bytes),
        },
        exclude_socket_id: None,
    }
}

/// Pages that take nothing have a limit together as well, far as each of them may be from its own.
/// One that reads what it is sent is not closed for what the others hold.
#[tokio::test]
async fn pages_that_take_nothing_hold_little_together() -> TestResult {
    const KIB: usize = 1024;
    const PAGES: usize = 12;
    let limits = SocketLimits {
        outbound_memory: Box::leak(Box::new(SharedMemory::in_steps_of(16 * KIB, 16 * KIB, 1))),
        ..SocketLimits::default()
    };
    let bus = RealtimeBus::in_memory();
    let here = replica_with(bus, EngineTimings::default(), limits, |routes| routes).await?;
    let http = reqwest::Client::new();
    let project = Uuid::new_v4().to_string();
    for _ in 0..PAGES {
        let sid = open_polling(&http, &here.base).await?;
        let joined = join_usage_through(&http, &here.base, &sid, &project).await?;
        assert_eq!(joined, json!({ "outcome": "Joined" }));
    }
    let mut reads = websocket(here.port, "").await?;
    reads.send(Message::Text("40".into())).await?;
    let listen = SocketPacket::event(
        client_events::LISTEN_TO_PROJECT_USAGE,
        json!({ "tenantId": project }),
    );
    reads
        .send(Message::Text(listen.encode_engine_frame().into()))
        .await?;
    // Its session and its namespace.
    for _ in 0..2 {
        next_text(&mut reads).await?.ok_or("an answer")?;
    }
    let room = project_usage_room_id(&project);
    until(|| here.server.rooms().sockets_in_room(&room).len() == PAGES + 1).await?;

    // Some 150 KB for each page.
    let used = AccessChange::ProjectUsageChanged {
        project_id: project.clone(),
    };
    for _ in 0..900 {
        here.server.apply_access_change(used.clone()).await;
        let heard = next_text(&mut reads).await?.ok_or("the usage")?;
        assert!(heard.contains(&project), "{heard}");
    }
    let others = here.server.connected_socket_count() - 1;
    assert!((4..PAGES).contains(&others), "{others}");
    Ok(())
}

/// What a poll is answered stays in the server's memory until the page has it, however slowly it
/// reads, and so it counts towards what the answers to all requests share. One that finds nothing
/// left there is not held: its page is told that the connection is closed, and connects again.
#[tokio::test]
async fn a_long_answer_to_a_poll_is_not_held_while_others_hold_the_memory() -> TestResult {
    const MIB: usize = 1024 * 1024;
    // Two requests hold all there is, until the test is done with them.
    let gates = [Arc::new(Barrier::new(3)), Arc::new(Barrier::new(3))];
    let hold = {
        let gates = gates.clone();
        move || async move {
            let is_held = answer_memory::hold(1_028 * MIB).is_ok();
            for gate in &gates {
                gate.wait().await;
            }
            is_held.to_string()
        }
    };
    let bus = RealtimeBus::in_memory();
    let limits = SocketLimits::default();
    let here = replica_with(bus, EngineTimings::default(), limits, |routes| {
        routes
            .route("/hold", get(hold))
            .layer(from_fn(work_to_the_end))
    })
    .await?;
    let elsewhere = here.server.bus().peer();
    let http = reqwest::Client::new();
    let (project, incident) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let page_with_an_edit = || async {
        let sid = open_polling(&http, &here.base).await?;
        post(&http, &here.base, &sid, "40").await?;
        let open = json!({ "tenantId": project, "incidentId": incident, "stateVector": "" });
        let postmortem = (client_events::JOIN_POSTMORTEM_DOCUMENT, open, 1);
        ask_through(&http, &here.base, &sid, postmortem).await?;
        elsewhere
            .publish_cluster(&long_edit(&elsewhere, &project, &incident, 5 * MIB))
            .await?;
        Ok::<_, Box<dyn std::error::Error>>(sid)
    };

    let url = format!("http://127.0.0.1:{}/hold", here.port);
    let holding: Vec<_> = (0..2)
        .map(|_| tokio::spawn(http.get(&url).send()))
        .collect();
    gates[0].wait().await;
    let sid = page_with_an_edit().await?;
    let (status, heard) = poll(&http, &here.base, &sid).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(heard == "1", "{} bytes", heard.len());
    until(|| here.server.connected_socket_count() == 0).await?;
    gates[1].wait().await;
    for held in holding {
        assert_eq!(held.await??.text().await?, "true");
    }

    let sid = page_with_an_edit().await?;
    let (status, heard) = poll(&http, &here.base, &sid).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(heard.len() > 5 * MIB, "{} bytes", heard.len());
    Ok(())
}

#[tokio::test]
async fn polling_works_whichever_replica_a_request_reaches() -> TestResult {
    let holder = replica(RealtimeBus::in_memory(), steady()).await?;
    let other = replica(holder.server.bus().peer(), steady()).await?;
    let http = reqwest::Client::new();
    let project = Uuid::new_v4().to_string();

    // Opened on one replica; every request after it reaching the other.
    let sid = open_polling(&http, &holder.base).await?;
    let answer = join_usage_through(&http, &other.base, &sid, &project).await?;
    assert_eq!(answer, json!({ "outcome": "Joined" }));
    assert_eq!(holder.server.connected_socket_count(), 1);
    assert_eq!(other.server.connected_socket_count(), 0);

    // What the holder sends reaches a poll waiting on the other replica.
    let (heard, ()) = tokio::join!(poll(&http, &other.base, &sid), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        holder
            .server
            .apply_access_change(AccessChange::ProjectUsageChanged {
                project_id: project.clone(),
            })
            .await;
    });
    let (status, body) = heard?;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(&project_usage_room_id(&project)), "{body}");

    // A WebSocket is not relayed: its page goes on polling.
    assert!(websocket(other.port, &format!("&sid={sid}")).await.is_err());

    // A session the holder no longer has is unknown, wherever it is asked.
    assert_eq!(post(&http, &other.base, &sid, "1").await?.0, StatusCode::OK);
    until(|| holder.server.connected_socket_count() == 0).await?;
    let (status, body) = poll(&http, &other.base, &sid).await?;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::BAD_REQUEST, "Session ID unknown")
    );
    Ok(())
}

#[tokio::test]
async fn a_session_no_replica_answers_for_is_unknown() -> TestResult {
    let here = replica(RealtimeBus::in_memory(), quick()).await?;
    let http = reqwest::Client::new();
    // Held by a replica that is gone: nobody answers within the relay's wait.
    let orphan = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    assert_eq!(
        poll(&http, &here.base, &orphan).await?.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post(&http, &here.base, &orphan, "3").await?.0,
        StatusCode::BAD_REQUEST
    );
    // A session id that names no replica.
    assert_eq!(
        poll(&http, &here.base, "short").await?.0,
        StatusCode::BAD_REQUEST
    );

    // Messages for other replicas, and an answer to a request given up, change nothing.
    let peer = here.server.bus().peer();
    for message in [
        ClusterMessage::EngineRequest {
            origin: peer.node_id().to_string(),
            to: tag_of(&Uuid::new_v4().to_string()),
            request_id: Uuid::new_v4().to_string(),
            sid: orphan.clone(),
            body: None,
        },
        ClusterMessage::EngineReply {
            origin: peer.node_id().to_string(),
            to: tag_of(&Uuid::new_v4().to_string()),
            request_id: Uuid::new_v4().to_string(),
            answer: EngineAnswer {
                status: 200,
                content_type: "text/plain".to_string(),
                body: "6".to_string(),
            },
        },
        ClusterMessage::EngineReply {
            origin: peer.node_id().to_string(),
            to: here.server.bus().node_tag(),
            request_id: Uuid::new_v4().to_string(),
            answer: EngineAnswer {
                status: 999,
                content_type: "text/plain".to_string(),
                body: "6".to_string(),
            },
        },
    ] {
        peer.publish_cluster(&message).await?;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(here.server.connected_socket_count(), 0);
    Ok(())
}

/// A pub/sub that takes nothing.
#[derive(Debug)]
struct Unreachable;

#[async_trait]
impl PubSubBackend for Unreachable {
    async fn publish(&self, _channel: &str, _payload: String) -> Result<(), CacheError> {
        Err(CacheError::Backend("unreachable".to_string()))
    }

    async fn subscribe(&self, _channel: &str) -> Result<mpsc::Receiver<String>, CacheError> {
        Err(CacheError::Backend("unreachable".to_string()))
    }
}

#[tokio::test]
async fn a_request_the_bus_cannot_relay_is_answered_at_once() -> TestResult {
    let unreachable = RealtimeBus::with_pubsub(Arc::new(Unreachable));
    // A server that cannot listen to its bus does not start.
    let builder = RealtimeServerBuilder::new(
        Arc::new(OpenDoor),
        Arc::new(InMemoryPostmortemDocumentStore::default()),
        unreachable.clone(),
    );
    assert!(builder.start().await.is_err());

    let server = RealtimeServerBuilder::new(
        Arc::new(OpenDoor),
        Arc::new(InMemoryPostmortemDocumentStore::default()),
        unreachable,
    )
    .timings(EngineTimings {
        relay_timeout: Duration::from_secs(60),
        ..quick()
    })
    .build();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let router = server.router();
    let serving = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let base = format!("http://127.0.0.1:{port}{REALTIME_SOCKET_PATH}");
    let orphan = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let http = reqwest::Client::new();
    let (status, _) = poll(&http, &base, &orphan).await?;
    serving.abort();
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn two_replicas_sharing_one_valkey_answer_each_other_s_polls() -> TestResult {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let bus = || async {
        Ok::<_, CacheError>(RealtimeBus::with_pubsub(Arc::new(
            ValkeyCacheBackend::connect(&url).await?,
        )))
    };
    let holder = replica(bus().await?, steady()).await?;
    let other = replica(bus().await?, steady()).await?;
    let http = reqwest::Client::new();
    let project = Uuid::new_v4().to_string();

    let sid = open_polling(&http, &holder.base).await?;
    let answer = join_usage_through(&http, &other.base, &sid, &project).await?;
    assert_eq!(answer, json!({ "outcome": "Joined" }));
    let (heard, ()) = tokio::join!(poll(&http, &other.base, &sid), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        holder
            .server
            .apply_access_change(AccessChange::ProjectUsageChanged {
                project_id: project.clone(),
            })
            .await;
    });
    assert!(heard?.1.contains(&project_usage_room_id(&project)));
    Ok(())
}

/// A WebSocket request that reached OneUptime without its Upgrade header - a proxy in front
/// dropped it - is answered as engine.io answers it, 400 with code 3, which the address check
/// reads as the proxy's doing (#15383).
#[tokio::test]
async fn a_websocket_request_without_its_upgrade_header_is_answered_as_engine_io_does() -> TestResult
{
    let here = replica(RealtimeBus::in_memory(), quick()).await?;
    let answer = reqwest::Client::new()
        .get(format!("{}?EIO=4&transport=websocket", here.base))
        .header("cookie", "user-token=someone")
        .send()
        .await?;
    assert_eq!(answer.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        answer
            .headers()
            .get(http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );
    let body: Value = answer.json().await?;
    assert_eq!(body, json!({ "code": 3, "message": "Bad request" }));
    Ok(())
}
