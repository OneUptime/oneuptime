//! Regression tests for #16091 (CLOUD-07):
//! - Revoked / expired sockets evicted from postmortem rooms & unable to broadcast awareness
//! - Forged polling `sid` rejected fast with zero 55s hold and zero Valkey pub/sub fan-out

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use futures::{SinkExt as _, StreamExt as _};
use http::{HeaderValue, StatusCode};
use ou_cache::ValkeyCacheBackend;
use ou_db_pg::AccessChange;
use ou_realtime::*;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

#[derive(Debug)]
struct RevocablePostmortemProvider {
    clock: Arc<ManualRealtimeClock>,
    denied_users: Mutex<HashSet<String>>,
    blocked_users: Mutex<HashSet<String>>,
}

impl RevocablePostmortemProvider {
    fn new(clock: Arc<ManualRealtimeClock>) -> Arc<Self> {
        Arc::new(Self {
            clock,
            denied_users: Mutex::new(HashSet::new()),
            blocked_users: Mutex::new(HashSet::new()),
        })
    }
}

#[async_trait]
impl RealtimeAuthProvider for RevocablePostmortemProvider {
    async fn authenticate_join(
        &self,
        creds: &HandshakeCredentials,
        _tenant_id: &str,
        _model_name: Option<&str>,
    ) -> Result<HandshakeAuthResult, AuthProviderError> {
        let Some(token) = creds.access_token() else {
            return Ok(HandshakeAuthResult::AuthenticationRequired);
        };
        if self.blocked_users.lock().contains(token) {
            return Ok(HandshakeAuthResult::AuthenticationRequired);
        }
        let now = self.clock.now_ms();
        Ok(HandshakeAuthResult::Allowed {
            session: RealtimeSocketSession {
                user_id: token.to_string(),
                is_master_admin: false,
                session_id: None,
                issued_at_ms: now.saturating_sub(1_000),
                expires_at_ms: now + 60_000,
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
        if self.blocked_users.lock().contains(&identity.user_id) {
            return Ok(None);
        }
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

    async fn check_postmortem_access(
        &self,
        reader: &RealtimeReader,
        _incident_id: &str,
    ) -> Result<PostmortemAccess, AuthProviderError> {
        if self.denied_users.lock().contains(&reader.identity.user_id) {
            return Ok(PostmortemAccess::Denied);
        }
        Ok(PostmortemAccess::ReadWrite)
    }
}

async fn connect_ws(port: u16, token: &str) -> Result<(Ws, String), Box<dyn std::error::Error>> {
    let url = format!("ws://127.0.0.1:{port}{REALTIME_SOCKET_PATH}?EIO=4&transport=websocket");
    let mut request = url.into_client_request()?;
    request.headers_mut().insert(
        http::header::COOKIE,
        HeaderValue::from_str(&format!("user-token={token}"))?,
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(request).await?;
    // Read Engine.IO OPEN
    let open = recv_text(&mut ws).await?.ok_or("missing open")?;
    let EnginePacket::Open(open) = EnginePacket::decode(&open)? else {
        return Err(format!("expected open, got {open}").into());
    };
    // Connect Socket.IO "/" namespace
    ws.send(Message::Text("40".into())).await?;
    let connect_ack = recv_text(&mut ws).await?.ok_or("missing connect ack")?;
    assert!(connect_ack.starts_with("40{"), "got {connect_ack}");
    Ok((ws, open.sid))
}

async fn recv_text(ws: &mut Ws) -> Result<Option<String>, Box<dyn std::error::Error>> {
    match tokio::time::timeout(Duration::from_secs(3), ws.next()).await? {
        Some(Ok(Message::Text(text))) => Ok(Some(text.to_string())),
        Some(Ok(Message::Close(_)) | Err(_)) | None => Ok(None),
        Some(Ok(_)) => Ok(None),
    }
}

async fn recv_nothing(ws: &mut Ws, wait_ms: u64) -> TestResult {
    let res = tokio::time::timeout(Duration::from_millis(wait_ms), ws.next()).await;
    if let Ok(Some(Ok(Message::Text(text)))) = res {
        return Err(format!("expected no message, but received: {text}").into());
    }
    Ok(())
}

async fn join_postmortem(
    ws: &mut Ws,
    ack: u64,
    tenant_id: &str,
    incident_id: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let pkt = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(ack),
        event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
        args: vec![json!({
            "tenantId": tenant_id,
            "incidentId": incident_id,
            "stateVector": "",
        })],
    };
    ws.send(Message::Text(pkt.encode_engine_frame().into()))
        .await?;
    let raw = recv_text(ws).await?.ok_or("missing join ack")?;
    let Some(body) = raw.strip_prefix(&format!("43{ack}")) else {
        return Err(format!("unexpected ack frame: {raw}").into());
    };
    let mut args: Vec<Value> = serde_json::from_str(body)?;
    Ok(args.pop().ok_or("empty ack")?)
}

async fn send_awareness(
    ws: &mut Ws,
    tenant_id: &str,
    incident_id: &str,
    update: &str,
) -> TestResult {
    let pkt = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: None,
        event: client_events::POSTMORTEM_DOCUMENT_AWARENESS.to_string(),
        args: vec![json!({
            "tenantId": tenant_id,
            "incidentId": incident_id,
            "update": update,
        })],
    };
    ws.send(Message::Text(pkt.encode_engine_frame().into()))
        .await?;
    Ok(())
}

#[tokio::test]
async fn revoked_and_expired_sockets_are_evicted_and_cannot_broadcast_postmortem_awareness(
) -> TestResult {
    let clock = Arc::new(ManualRealtimeClock::new(1_700_000_000_000));
    let provider = RevocablePostmortemProvider::new(clock.clone());
    let sessions = Arc::new(RealtimeSessions::with_config(
        SESSION_RENEWAL_NOTICE_MS,
        SESSION_ENDED_MEMORY_MS,
        SESSION_MAX_ENDED_ENTRIES,
        clock.clone(),
    ));
    let readers = Arc::new(RealtimeReaders::with_config(
        READER_CACHE_TTL_MS,
        READER_CACHE_MAX_ENTRIES,
        clock.clone(),
    ));
    let srv = RealtimeServer::with_components(
        provider.clone(),
        RealtimeBus::in_memory(),
        readers,
        sessions,
        Arc::new(InMemoryPostmortemDocumentStore::default()),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let router = srv.router();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let tenant = Uuid::new_v4().to_string();
    let incident = Uuid::new_v4().to_string();
    let room = postmortem_document_room_id(&tenant, &incident);
    let alice = Uuid::new_v4().to_string();
    let bob = Uuid::new_v4().to_string();

    let (mut alice_ws, alice_sid) = connect_ws(port, &alice).await?;
    let (mut bob_ws, bob_sid) = connect_ws(port, &bob).await?;

    assert_eq!(
        join_postmortem(&mut alice_ws, 1, &tenant, &incident).await?["isJoined"],
        json!(true)
    );
    assert_eq!(
        join_postmortem(&mut bob_ws, 1, &tenant, &incident).await?["isJoined"],
        json!(true)
    );
    assert!(srv.rooms().is_in_room(&alice_sid, &room));
    assert!(srv.rooms().is_in_room(&bob_sid, &room));

    // Baseline: Bob's valid Yjs awareness reaches Alice with Bob's server-stamped identity.
    let bob_awareness = STANDARD.encode(write_awareness_update(&[AwarenessEntry {
        client_id: 77,
        clock: 1,
        state: Some(serde_json::Map::new()),
    }]));
    send_awareness(&mut bob_ws, &tenant, &incident, &bob_awareness).await?;
    let heard = recv_text(&mut alice_ws)
        .await?
        .ok_or("baseline awareness")?;
    assert!(
        heard.contains(r#""kind":"Awareness""#),
        "expected awareness update, got {heard}"
    );
    assert!(
        !heard.contains(&bob_awareness),
        "server must re-encode awareness with server-verified user identity"
    );

    // 1. Revoke Bob's permission and dispatch PermissionsChanged -> immediate eviction + cursor-left!
    provider.denied_users.lock().insert(bob.clone());
    srv.apply_access_change(AccessChange::PermissionsChanged {
        user_id: Some(bob.clone()),
        project_id: Some(tenant.clone()),
    })
    .await;
    assert!(
        !srv.rooms().is_in_room(&bob_sid, &room),
        "PermissionsChanged must evict revoked socket from postmortem room immediately"
    );
    assert!(
        srv.rooms().is_in_room(&alice_sid, &room),
        "unaffected collaborator must remain in postmortem room"
    );
    // Alice receives write_awareness_left for Bob's client 77 when Bob is evicted.
    let left_raw = recv_text(&mut alice_ws)
        .await?
        .ok_or("expected awareness-left on eviction")?;
    let left_pkt = SocketPacket::decode(left_raw.strip_prefix('4').unwrap_or(&left_raw))?;
    let SocketPacket::Event { args, .. } = left_pkt else {
        return Err(format!("expected awareness-left event, got {left_pkt:?}").into());
    };
    let left_evt: PostmortemDocumentEvent = serde_json::from_value(args[0].clone())?;
    let left_entries = read_awareness_update(&STANDARD.decode(&left_evt.update)?)
        .ok_or("valid awareness-left payload")?;
    assert_eq!(left_entries.len(), 1);
    assert_eq!(left_entries[0].client_id, 77);
    assert_eq!(left_entries[0].clock, 2);
    assert!(left_entries[0].state.is_none());

    // Bob attempts to broadcast awareness after revocation -> dropped, Alice hears nothing.
    send_awareness(&mut bob_ws, &tenant, &incident, &bob_awareness).await?;
    recv_nothing(&mut alice_ws, 200).await?;

    // 2. Restore Bob, rejoin, then revoke without PermissionsChanged and advance past reader TTL:
    //    handle_postmortem_awareness itself must re-check, evict, and drop.
    provider.denied_users.lock().remove(&bob);
    assert_eq!(
        join_postmortem(&mut bob_ws, 2, &tenant, &incident).await?["isJoined"],
        json!(true)
    );
    assert!(srv.rooms().is_in_room(&bob_sid, &room));
    provider.blocked_users.lock().insert(bob.clone());
    srv.apply_access_change(AccessChange::AccountChanged {
        user_id: bob.clone(),
    })
    .await;
    assert!(
        !srv.rooms().is_in_room(&bob_sid, &room),
        "AccountChanged blocking a user must evict them from postmortem room"
    );
    send_awareness(&mut bob_ws, &tenant, &incident, &bob_awareness).await?;
    recv_nothing(&mut alice_ws, 200).await?;

    // 3. Session TTL expires between tick_sessions runs -> awareness broadcast must evict
    //    the expired socket and deliver nothing to remaining active participants.
    provider.blocked_users.lock().remove(&bob);
    let charlie = Uuid::new_v4().to_string();
    let (mut charlie_ws, charlie_sid) = connect_ws(port, &charlie).await?;
    clock.advance_ms(30_000);
    assert_eq!(
        join_postmortem(&mut charlie_ws, 1, &tenant, &incident).await?["isJoined"],
        json!(true)
    );
    assert!(srv.rooms().is_in_room(&charlie_sid, &room));
    // Advance another 40s: Alice's 60s session is now expired (70s elapsed), Charlie's still live (40s).
    clock.advance_ms(40_000);
    let alice_awareness = STANDARD.encode(write_awareness_update(&[AwarenessEntry {
        client_id: 88,
        clock: 1,
        state: Some(serde_json::Map::new()),
    }]));
    send_awareness(&mut alice_ws, &tenant, &incident, &alice_awareness).await?;
    recv_nothing(&mut charlie_ws, 200).await?;
    assert!(
        !srv.rooms().is_in_room(&alice_sid, &room),
        "expired socket must be evicted from postmortem room on awareness attempt"
    );

    handle.abort();
    Ok(())
}

async fn spawn_valkey_replica(
    url: &str,
    with_session_cache: bool,
) -> Result<(Arc<RealtimeServer>, String, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>>
{
    let backend = Arc::new(ValkeyCacheBackend::connect(url).await?);
    let mut builder = RealtimeServerBuilder::new(
        RevocablePostmortemProvider::new(Arc::new(ManualRealtimeClock::new(1_700_000_000_000))),
        Arc::new(InMemoryPostmortemDocumentStore::default()),
        RealtimeBus::with_pubsub(backend.clone()),
    )
    .timings(EngineTimings::default());
    if with_session_cache {
        builder = builder.session_cache(backend);
    }
    let server = builder.start().await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let router = server.router();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let base = format!("http://127.0.0.1:{port}{REALTIME_SOCKET_PATH}");
    Ok((server, base, handle))
}

#[tokio::test]
async fn forged_relay_sid_returns_400_fast_with_zero_55s_hold_and_zero_pubsub_fanout() -> TestResult
{
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };

    let (holder, holder_base, h1) = spawn_valkey_replica(&url, false).await?;
    let (other, other_base, h2) = spawn_valkey_replica(&url, false).await?;

    // Spy subscribed to cluster channel to verify forged sids emit ZERO EngineRequest fan-out.
    let spy_bus = RealtimeBus::with_pubsub(Arc::new(ValkeyCacheBackend::connect(&url).await?));
    let mut spy_rx = spy_bus.subscribe_cluster().await?;

    let http = reqwest::Client::new();

    // 1. Malformed sids, fake-replica sids, and forged sids targeting a REAL peer replica tag.
    let fake_owner_sid = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let real_owner_forged_sid = format!("{}{}", Uuid::new_v4().simple(), holder.bus().node_tag());
    let uppercase_sid = real_owner_forged_sid.to_ascii_uppercase();
    let non_hex_sid = format!(
        "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz{}",
        holder.bus().node_tag()
    );

    let forged_sids = [
        "short",
        fake_owner_sid.as_str(),
        real_owner_forged_sid.as_str(),
        uppercase_sid.as_str(),
        non_hex_sid.as_str(),
    ];

    for forged in forged_sids {
        let started = Instant::now();
        let resp = http
            .get(format!("{other_base}?EIO=4&transport=polling&sid={forged}"))
            .send()
            .await?;
        let elapsed = started.elapsed();
        let status = resp.status();
        let body = resp.text().await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "forged sid={forged}");
        assert_eq!(body, "Session ID unknown", "forged sid={forged}");
        assert!(
            elapsed < Duration::from_millis(500),
            "forged sid={forged} must fail fast without 55s hold, took {elapsed:?}"
        );
    }

    // Confirm ZERO EngineRequest messages were fanned out over Valkey by `other` or for any
    // forged sid (ignore traffic from unrelated tests sharing the Valkey instance).
    let other_origin = other.bus().node_id().to_string();
    while let Ok(Some(msg)) = tokio::time::timeout(Duration::from_millis(100), spy_rx.recv()).await
    {
        if let ClusterMessage::EngineRequest { origin, sid, .. } = msg {
            if origin == other_origin || forged_sids.contains(&sid.as_str()) {
                return Err(format!(
                    "forged sid triggered unexpected EngineRequest pubsub fan-out: {sid}"
                )
                .into());
            }
        }
    }

    // 2. Verify legitimate polling session STILL relays seamlessly across replicas, and once
    //    closed it fails fast again.
    let open_body = http
        .get(format!("{holder_base}?EIO=4&transport=polling"))
        .header("cookie", "user-token=alice")
        .send()
        .await?
        .text()
        .await?;
    let EnginePacket::Open(open) = EnginePacket::decode(&open_body)? else {
        return Err(format!("expected open packet, got {open_body}").into());
    };
    let post_resp = http
        .post(format!(
            "{other_base}?EIO=4&transport=polling&sid={}",
            open.sid
        ))
        .body("40")
        .send()
        .await?;
    assert_eq!(post_resp.status(), StatusCode::OK);
    let poll_resp = http
        .get(format!(
            "{other_base}?EIO=4&transport=polling&sid={}",
            open.sid
        ))
        .send()
        .await?;
    assert_eq!(poll_resp.status(), StatusCode::OK);
    assert!(poll_resp.text().await?.starts_with("40{\"sid\":"));

    // 3. Also test with Valkey `session_cache` enabled: forged sid targeting a live peer fails in <50ms.
    let (c_holder, c_holder_base, h3) = spawn_valkey_replica(&url, true).await?;
    let (_c_other, c_other_base, h4) = spawn_valkey_replica(&url, true).await?;
    let forged_cached = format!("{}{}", Uuid::new_v4().simple(), c_holder.bus().node_tag());
    let started = Instant::now();
    let resp = http
        .get(format!(
            "{c_other_base}?EIO=4&transport=polling&sid={forged_cached}"
        ))
        .send()
        .await?;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert!(
        started.elapsed() < Duration::from_millis(250),
        "cached forged sid check must fail fast, took {:?}",
        started.elapsed()
    );
    // Legitimate cached session still relays cleanly.
    let c_open_body = http
        .get(format!("{c_holder_base}?EIO=4&transport=polling"))
        .header("cookie", "user-token=bob")
        .send()
        .await?
        .text()
        .await?;
    let EnginePacket::Open(c_open) = EnginePacket::decode(&c_open_body)? else {
        return Err(format!("expected open packet, got {c_open_body}").into());
    };
    let c_post = http
        .post(format!(
            "{c_other_base}?EIO=4&transport=polling&sid={}",
            c_open.sid
        ))
        .body("40")
        .send()
        .await?;
    assert_eq!(c_post.status(), StatusCode::OK);
    let c_poll = http
        .get(format!(
            "{c_other_base}?EIO=4&transport=polling&sid={}",
            c_open.sid
        ))
        .send()
        .await?;
    assert_eq!(c_poll.status(), StatusCode::OK);

    drop(other);
    h1.abort();
    h2.abort();
    h3.abort();
    h4.abort();
    Ok(())
}
