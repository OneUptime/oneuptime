//! End-to-end Socket.IO / WebSocket and multi-replica PostgreSQL integration tests for
//! collaborative postmortem editing (#14085, #14115, #14116, #14117, #14118).

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use futures::{SinkExt as _, StreamExt as _};
use ou_cache::{CacheBackend, CacheError, PubSubBackend, ValkeyCacheBackend};
use ou_db_pg::{
    DbError, HookContext, ModelHooks, OnUpdate, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_realtime::collaborative_document::node_type;
use ou_realtime::*;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Notify};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use uuid::Uuid;
use yrs::updates::decoder::Decode as _;
use yrs::{Doc, ReadTxn as _, StateVector, Transact as _, Update};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const TENANT: &str = "11111111-1111-4111-8111-111111111111";
const ALICE: &str = "aaaaaaaa-aaaa-4aaa-8aaa-000000000001";
const BOB: &str = "aaaaaaaa-aaaa-4aaa-8aaa-000000000002";
const CAROL: &str = "aaaaaaaa-aaaa-4aaa-8aaa-000000000003";

/// Minimal auth provider authenticating `user-token=<user-uuid>` with full postmortem access.
#[derive(Debug)]
struct TokenAuthProvider;

#[async_trait]
impl RealtimeAuthProvider for TokenAuthProvider {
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
                session_id: Some(format!("sess-{token}")),
                issued_at_ms: 1_000,
                expires_at_ms: u64::MAX / 2,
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
            project_id.to_ascii_lowercase(),
            identity.is_master_admin,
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
        _reader: &RealtimeReader,
        _incident_id: &str,
    ) -> Result<PostmortemAccess, AuthProviderError> {
        Ok(PostmortemAccess::ReadWrite)
    }
}

#[derive(Debug, Default)]
struct LocalPubSub {
    channels: Mutex<HashMap<String, Vec<mpsc::Sender<String>>>>,
}

#[async_trait]
impl PubSubBackend for LocalPubSub {
    async fn publish(&self, channel: &str, payload: String) -> Result<(), CacheError> {
        let targets: Vec<mpsc::Sender<String>> = self
            .channels
            .lock()
            .get(channel)
            .cloned()
            .unwrap_or_default();
        for tx in targets {
            let _ = tx.send(payload.clone()).await;
        }
        Ok(())
    }

    async fn subscribe(&self, channel: &str) -> Result<mpsc::Receiver<String>, CacheError> {
        let (tx, rx) = mpsc::channel(128);
        self.channels
            .lock()
            .entry(channel.to_string())
            .or_default()
            .push(tx);
        Ok(rx)
    }
}

#[derive(Debug, Default)]
struct CaptureMentions {
    dispatches: Mutex<Vec<PostmortemMentionDispatch>>,
}

impl CaptureMentions {
    fn dispatches(&self) -> Vec<PostmortemMentionDispatch> {
        self.dispatches.lock().clone()
    }
}

#[async_trait]
impl PostmortemMentionNotifier for CaptureMentions {
    async fn notify(&self, dispatch: &PostmortemMentionDispatch) -> Result<(), String> {
        self.dispatches.lock().push(dispatch.clone());
        Ok(())
    }
}

async fn spawn_server(
    server: Arc<RealtimeServer>,
) -> Result<(u16, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let router = server.router();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok((port, handle))
}

async fn connect_and_handshake(
    port: u16,
    user_id: &str,
) -> Result<WsStream, Box<dyn std::error::Error>> {
    let url = format!("ws://127.0.0.1:{port}{REALTIME_SOCKET_PATH}?EIO=4&transport=websocket");
    let mut req = url.into_client_request()?;
    req.headers_mut()
        .insert("cookie", format!("user-token={user_id}").parse()?);
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await?;
    // Receive Engine.IO OPEN ("0{...}").
    let open = recv_text(&mut ws).await?;
    assert!(open.starts_with('0'), "expected OPEN, got {open}");
    // Send Socket.IO CONNECT ("40").
    ws.send(WsMsg::Text("40".into())).await?;
    let connected = recv_text(&mut ws).await?;
    assert!(
        connected.starts_with("40"),
        "expected CONNECT, got {connected}"
    );
    Ok(ws)
}

async fn recv_text(ws: &mut WsStream) -> Result<String, Box<dyn std::error::Error>> {
    let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await?
        .ok_or("ws closed")??;
    match frame {
        WsMsg::Text(t) => Ok(t.to_string()),
        other => Err(format!("unexpected ws frame: {other:?}").into()),
    }
}

async fn recv_socket_packet(ws: &mut WsStream) -> Result<SocketPacket, Box<dyn std::error::Error>> {
    loop {
        let raw = recv_text(ws).await?;
        let engine = EnginePacket::decode(&raw)?;
        if let EnginePacket::Message(sio) = engine {
            return Ok(SocketPacket::decode(&sio)?);
        }
    }
}

async fn send_event(
    ws: &mut WsStream,
    ack_id: Option<u64>,
    event: &str,
    payload: Value,
) -> TestResult {
    let packet = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id,
        event: event.to_string(),
        args: vec![payload],
    };
    ws.send(WsMsg::Text(packet.encode_engine_frame().into()))
        .await?;
    Ok(())
}

async fn join_postmortem(
    ws: &mut WsStream,
    ack_id: u64,
    tenant_id: &str,
    incident_id: &str,
    state_vector: &[u8],
) -> Result<(Doc, Vec<u8>), Box<dyn std::error::Error>> {
    send_event(
        ws,
        Some(ack_id),
        client_events::JOIN_POSTMORTEM_DOCUMENT,
        json!({
            "tenantId": tenant_id,
            "incidentId": incident_id,
            "stateVector": STANDARD.encode(state_vector),
        }),
    )
    .await?;
    let reply = recv_socket_packet(ws).await?;
    let SocketPacket::Ack { args, .. } = reply else {
        return Err(format!("expected Ack, got {reply:?}").into());
    };
    let ans: PostmortemDocumentJoinAnswer = serde_json::from_value(args[0].clone())?;
    let PostmortemDocumentJoinAnswer::Joined {
        can_edit,
        update,
        state_vector: sv_b64,
        ..
    } = ans
    else {
        return Err(format!("join refused: {ans:?}").into());
    };
    assert!(can_edit);
    let doc = Doc::new();
    doc.transact_mut()
        .apply_update(Update::decode_v1(&STANDARD.decode(&update)?)?)?;
    Ok((doc, STANDARD.decode(&sv_b64)?))
}

async fn send_update(
    ws: &mut WsStream,
    ack_id: u64,
    tenant_id: &str,
    incident_id: &str,
    update: &[u8],
) -> Result<PostmortemDocumentUpdateAnswer, Box<dyn std::error::Error>> {
    send_event(
        ws,
        Some(ack_id),
        client_events::POSTMORTEM_DOCUMENT_UPDATE,
        json!({
            "tenantId": tenant_id,
            "incidentId": incident_id,
            "update": STANDARD.encode(update),
        }),
    )
    .await?;
    let reply = recv_socket_packet(ws).await?;
    let SocketPacket::Ack { args, .. } = reply else {
        return Err(format!("expected Ack, got {reply:?}").into());
    };
    Ok(serde_json::from_value(args[0].clone())?)
}

#[tokio::test]
async fn websocket_opens_non_empty_note_skips_rejoin_echo_and_merges_external_note() -> TestResult {
    let store = Arc::new(InMemoryPostmortemDocumentStore::default());
    let incident = Uuid::new_v4().to_string();
    store.set_incident(
        &incident,
        Some("## Summary\n\nDisk full.\n\n## Temp\n\nRemove me."),
    );

    let server = RealtimeServerBuilder::new(
        Arc::new(TokenAuthProvider),
        store.clone(),
        RealtimeBus::in_memory(),
    )
    .postmortem_timings(PostmortemWriteBackTimings {
        quiet_delay: Duration::from_secs(60),
        max_wait: Duration::from_secs(120),
        session_idle: Duration::from_secs(300),
        session_grace: Duration::from_secs(1),
        settle_sweep_interval: None,
    })
    .start()
    .await?;
    let (port, handle) = spawn_server(server.clone()).await?;

    // Alice opens a postmortem that already has a non-empty note (#14115).
    let mut alice_ws = connect_and_handshake(port, ALICE).await?;
    let (alice_doc, _) = join_postmortem(&mut alice_ws, 1, TENANT, &incident, &[]).await?;
    assert_eq!(
        ydoc_to_markdown(&alice_doc),
        "## Summary\n\nDisk full.\n\n## Temp\n\nRemove me."
    );

    // Alice deletes the Temp section and we flush write_back so deletions sit in the state.
    let before = alice_doc.transact().state_vector();
    apply_markdown_to_ydoc(&alice_doc, "## Summary\n\nDisk full.");
    let del_update = alice_doc.transact().encode_state_as_update_v1(&before);
    let saved = send_update(&mut alice_ws, 2, TENANT, &incident, &del_update).await?;
    assert_eq!(
        saved,
        PostmortemDocumentUpdateAnswer::Saved { is_saved: true }
    );
    let _ = server.write_back_postmortem(&incident).await?;
    assert!(!store.is_write_back_pending(&incident));

    // Bob rejoins and immediately echoes his diff against server's state vector (carrying deletions).
    let mut bob_ws = connect_and_handshake(port, BOB).await?;
    let (bob_doc, server_sv_bytes) =
        join_postmortem(&mut bob_ws, 1, TENANT, &incident, &[]).await?;
    let server_sv = StateVector::decode_v1(&server_sv_bytes)?;
    let echo = bob_doc.transact().encode_state_as_update_v1(&server_sv);
    assert!(echo.len() > 2);

    // Known-state check skips it: saved=true, NOT marked pending, and Alice receives NO broadcast (#14117).
    let echo_ans = send_update(&mut bob_ws, 2, TENANT, &incident, &echo).await?;
    assert_eq!(
        echo_ans,
        PostmortemDocumentUpdateAnswer::Saved { is_saved: true }
    );
    assert!(!store.is_write_back_pending(&incident));
    let no_msg = tokio::time::timeout(Duration::from_millis(80), alice_ws.next()).await;
    assert!(
        no_msg.is_err(),
        "Alice should not receive a broadcast for a known-state echo"
    );

    // External note edit written elsewhere is merged when Carol opens, and Alice + Bob hear the diff (#14115).
    store.set_incident(
        &incident,
        Some("## Summary\n\nDisk full.\n\n## Impact\n\nAdded via API."),
    );
    let mut carol_ws = connect_and_handshake(port, CAROL).await?;
    let (carol_doc, _) = join_postmortem(&mut carol_ws, 1, TENANT, &incident, &[]).await?;
    assert_eq!(
        ydoc_to_markdown(&carol_doc),
        "## Summary\n\nDisk full.\n\n## Impact\n\nAdded via API."
    );

    // Alice (already in the room) receives the merged Update event.
    let pushed = recv_socket_packet(&mut alice_ws).await?;
    let SocketPacket::Event { event, args, .. } = pushed else {
        return Err(format!("expected room update event, got {pushed:?}").into());
    };
    assert_eq!(event, postmortem_document_room_id(TENANT, &incident));
    let pm_evt: PostmortemDocumentEvent = serde_json::from_value(args[0].clone())?;
    assert_eq!(pm_evt.kind, PostmortemDocumentEventKind::Update);
    alice_doc
        .transact_mut()
        .apply_update(Update::decode_v1(&STANDARD.decode(&pm_evt.update)?)?)?;
    assert_eq!(
        ydoc_to_markdown(&alice_doc),
        "## Summary\n\nDisk full.\n\n## Impact\n\nAdded via API."
    );

    // External note written via `on_postmortem_note_written_elsewhere` pushes diff to all editors.
    let changed = server
        .on_postmortem_note_written_elsewhere(
            TENANT,
            &incident,
            "## Summary\n\nDisk full.\n\n## Impact\n\nAdded via API.\n\n## AI Draft\n\nAdded live.",
        )
        .await?;
    assert!(changed);
    let pushed2 = recv_socket_packet(&mut alice_ws).await?;
    let SocketPacket::Event { args, .. } = pushed2 else {
        return Err(format!("expected live external-note update, got {pushed2:?}").into());
    };
    let pm_evt2: PostmortemDocumentEvent = serde_json::from_value(args[0].clone())?;
    alice_doc
        .transact_mut()
        .apply_update(Update::decode_v1(&STANDARD.decode(&pm_evt2.update)?)?)?;
    assert!(ydoc_to_markdown(&alice_doc).contains("Added live."));

    handle.abort();
    Ok(())
}

#[tokio::test]
async fn debounced_write_back_max_wait_and_idle_session_close_run_on_node_timing() -> TestResult {
    let mentions = Arc::new(CaptureMentions::default());
    let store = Arc::new(
        InMemoryPostmortemDocumentStore::default().with_mention_notifier(mentions.clone()),
    );
    let incident = Uuid::new_v4().to_string();
    store.set_incident(&incident, Some("## Summary\n\nInitial."));

    // Fast timings modeling Node's exact quiet / max_wait / session_idle / grace structure (#14118).
    let timings = PostmortemWriteBackTimings {
        quiet_delay: Duration::from_millis(80),
        max_wait: Duration::from_millis(200),
        session_idle: Duration::from_millis(160),
        session_grace: Duration::from_millis(40),
        settle_sweep_interval: None,
    };
    let server = RealtimeServerBuilder::new(
        Arc::new(TokenAuthProvider),
        store.clone(),
        RealtimeBus::in_memory(),
    )
    .postmortem_timings(timings)
    .start()
    .await?;
    let (port, handle) = spawn_server(server.clone()).await?;

    // Listener watching Incident Update model events to verify write-back emits them.
    let mut watcher_ws = connect_and_handshake(port, BOB).await?;
    send_event(
        &mut watcher_ws,
        Some(1),
        client_events::LISTEN_TO_MODEL_EVENT,
        json!({
            "modelName": "Incident",
            "modelType": "Database",
            "eventType": "Update",
            "tenantId": TENANT,
        }),
    )
    .await?;
    let _ = recv_socket_packet(&mut watcher_ws).await?;

    // Alice joins and types continuously every 45ms (> quiet_delay? no, 45ms < 80ms quiet_delay!)
    // so max_wait (200ms) forces a write-back even while typing continues!
    let mut alice_ws = connect_and_handshake(port, ALICE).await?;
    let (alice_doc, _) = join_postmortem(&mut alice_ws, 1, TENANT, &incident, &[]).await?;

    let mut ack_seq = 2u64;
    let mut wrote_during_typing = false;
    for step in 1..=7 {
        let before = alice_doc.transact().state_vector();
        apply_markdown_to_ydoc(&alice_doc, &format!("## Summary\n\nTyping step {step}."));
        let edit = alice_doc.transact().encode_state_as_update_v1(&before);
        let ans = send_update(&mut alice_ws, ack_seq, TENANT, &incident, &edit).await?;
        ack_seq += 1;
        assert_eq!(
            ans,
            PostmortemDocumentUpdateAnswer::Saved { is_saved: true }
        );
        tokio::time::sleep(Duration::from_millis(45)).await;
        if store.incident_note(&incident).as_deref() != Some("## Summary\n\nInitial.") {
            wrote_during_typing = true;
        }
    }
    assert!(
        wrote_during_typing,
        "max_wait must force a write-back during continuous typing"
    );

    // Add a mention of Carol in the last edit and then stop typing so quiet write-back + session close fire.
    let before = alice_doc.transact().state_vector();
    let mut doc_node = ydoc_to_document(&alice_doc);
    let mut mention_attrs = Map::new();
    mention_attrs.insert("id".to_string(), json!(CAROL));
    mention_attrs.insert("label".to_string(), json!("Carol"));
    doc_node.content.push(DocumentNode::with_content(
        node_type::PARAGRAPH,
        vec![
            create_text_node("Review: ", Vec::new()),
            DocumentNode::with_attrs_and_content(node_type::MENTION, mention_attrs, Vec::new()),
        ],
    ));
    apply_document_to_y_fragment(&alice_doc, &doc_node);
    let mention_edit = alice_doc.transact().encode_state_as_update_v1(&before);
    let ans = send_update(&mut alice_ws, ack_seq, TENANT, &incident, &mention_edit).await?;
    assert_eq!(
        ans,
        PostmortemDocumentUpdateAnswer::Saved { is_saved: true }
    );

    // Wait for quiet write-back + idle session close.
    let mut settled = false;
    for _ in 0..80 {
        if !store.versions(&incident).is_empty() && !store.feed_items(&incident).is_empty() {
            settled = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        settled,
        "idle session should close automatically and write version + feed"
    );
    assert_eq!(
        store.incident_note(&incident).as_deref(),
        Some("## Summary\n\nTyping step 7.\n\nReview: @Carol")
    );
    assert!(!store.is_write_back_pending(&incident));
    assert_eq!(store.versions(&incident).len(), 1);
    assert_eq!(store.feed_items(&incident).len(), 1);
    let dispatches = mentions.dispatches();
    assert_eq!(dispatches.len(), 1);
    assert_eq!(dispatches[0].mentioned_by_user_id.as_deref(), Some(ALICE));
    assert_eq!(dispatches[0].user_ids, vec![CAROL.to_string()]);

    // Watcher received at least one Incident Update event from write-back.
    let model_evt = recv_socket_packet(&mut watcher_ws).await?;
    assert!(
        matches!(model_evt, SocketPacket::Event { ref event, .. } if event == &model_room_id(TENANT, "Incident", ModelEventType::Update)),
        "expected Incident Update event, got {model_evt:?}"
    );

    handle.abort();
    Ok(())
}

#[tokio::test]
async fn two_replicas_co_edit_postmortem_over_postgres_and_settle_together() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        eprintln!("skipped: OU_TEST_PG_URL is not set");
        return Ok(());
    };

    let project_id = Uuid::parse_str(TENANT)?;
    let state_id = Uuid::new_v4();
    let severity_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let incident_str = incident_id.to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'MultiReplica', $2)"#,
    )
    .bind(project_id)
    .bind(format!("multi-replica-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'Open', 'open', '#000000', 1)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(severity_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "postmortemNote") VALUES ($1, 1, $2, 'Outage', $3, $4, $5, 42, $6)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("incident-{incident_id}"))
    .bind(state_id)
    .bind(severity_id)
    .bind("## Summary\n\nInitial note from template.")
    .execute(&pool)
    .await?;

    let pubsub = Arc::new(LocalPubSub::default());
    let mentions_r1 = Arc::new(CaptureMentions::default());
    let mentions_r2 = Arc::new(CaptureMentions::default());
    let fast_timings = PostmortemWriteBackTimings {
        quiet_delay: Duration::from_millis(80),
        max_wait: Duration::from_millis(300),
        session_idle: Duration::from_millis(180),
        session_grace: Duration::from_millis(50),
        settle_sweep_interval: None,
    };

    let replica1 = RealtimeServerBuilder::new(
        Arc::new(TokenAuthProvider),
        Arc::new(
            PgPostmortemDocumentStore::new(pool.clone()).with_mention_notifier(mentions_r1.clone()),
        ),
        RealtimeBus::with_pubsub(pubsub.clone()),
    )
    .postmortem_timings(fast_timings)
    .start()
    .await?;
    let replica2 = RealtimeServerBuilder::new(
        Arc::new(TokenAuthProvider),
        Arc::new(
            PgPostmortemDocumentStore::new(pool.clone()).with_mention_notifier(mentions_r2.clone()),
        ),
        RealtimeBus::with_pubsub(pubsub),
    )
    .postmortem_timings(fast_timings)
    .start()
    .await?;

    let (port1, h1) = spawn_server(replica1).await?;
    let (port2, h2) = spawn_server(replica2).await?;

    // Alice joins on Replica 1; Bob joins on Replica 2 (#14085).
    let mut alice_ws = connect_and_handshake(port1, ALICE).await?;
    let mut bob_ws = connect_and_handshake(port2, BOB).await?;

    let (alice_doc, _) = join_postmortem(&mut alice_ws, 1, TENANT, &incident_str, &[]).await?;
    let (bob_doc, _) = join_postmortem(&mut bob_ws, 1, TENANT, &incident_str, &[]).await?;
    assert_eq!(
        ydoc_to_markdown(&alice_doc),
        "## Summary\n\nInitial note from template."
    );
    assert_eq!(ydoc_to_markdown(&bob_doc), ydoc_to_markdown(&alice_doc));

    // Alice edits on Replica 1 -> Bob receives live update on Replica 2.
    let before_a = alice_doc.transact().state_vector();
    apply_markdown_to_ydoc(
        &alice_doc,
        "## Summary\n\nInitial note from template.\n\n## Root cause\n\nConnection pool exhausted.",
    );
    let edit_a = alice_doc.transact().encode_state_as_update_v1(&before_a);
    assert_eq!(
        send_update(&mut alice_ws, 2, TENANT, &incident_str, &edit_a).await?,
        PostmortemDocumentUpdateAnswer::Saved { is_saved: true }
    );

    let bob_recv = recv_socket_packet(&mut bob_ws).await?;
    let SocketPacket::Event { args, .. } = bob_recv else {
        return Err(format!("expected live update on replica 2, got {bob_recv:?}").into());
    };
    let evt: PostmortemDocumentEvent = serde_json::from_value(args[0].clone())?;
    bob_doc
        .transact_mut()
        .apply_update(Update::decode_v1(&STANDARD.decode(&evt.update)?)?)?;
    assert!(ydoc_to_markdown(&bob_doc).contains("Connection pool exhausted."));

    // Bob mentions Carol on Replica 2 -> Alice receives live update on Replica 1.
    let before_b = bob_doc.transact().state_vector();
    let mut bob_tree = ydoc_to_document(&bob_doc);
    let mut m_attrs = Map::new();
    m_attrs.insert("id".to_string(), json!(CAROL));
    m_attrs.insert("label".to_string(), json!("Carol"));
    bob_tree.content.push(DocumentNode::with_content(
        node_type::PARAGRAPH,
        vec![
            create_text_node("Owner: ", Vec::new()),
            DocumentNode::with_attrs_and_content(node_type::MENTION, m_attrs, Vec::new()),
        ],
    ));
    apply_document_to_y_fragment(&bob_doc, &bob_tree);
    let edit_b = bob_doc.transact().encode_state_as_update_v1(&before_b);
    assert_eq!(
        send_update(&mut bob_ws, 2, TENANT, &incident_str, &edit_b).await?,
        PostmortemDocumentUpdateAnswer::Saved { is_saved: true }
    );

    let alice_recv = recv_socket_packet(&mut alice_ws).await?;
    let SocketPacket::Event { args, .. } = alice_recv else {
        return Err(format!("expected live update on replica 1, got {alice_recv:?}").into());
    };
    let evt2: PostmortemDocumentEvent = serde_json::from_value(args[0].clone())?;
    alice_doc
        .transact_mut()
        .apply_update(Update::decode_v1(&STANDARD.decode(&evt2.update)?)?)?;
    assert_eq!(ydoc_to_markdown(&alice_doc), ydoc_to_markdown(&bob_doc));

    // Wait for write-back & idle session close (version + feed) to land in PostgreSQL.
    let mut versions_count = 0i64;
    let mut feed_count = 0i64;
    for _ in 0..100 {
        versions_count = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "IncidentPostmortemVersion" WHERE "incidentId" = $1"#,
        )
        .bind(incident_id)
        .fetch_one(&pool)
        .await?;
        feed_count =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "IncidentFeed" WHERE "incidentId" = $1"#)
                .bind(incident_id)
                .fetch_one(&pool)
                .await?;
        if versions_count > 0 && feed_count > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(
        versions_count, 1,
        "exactly one EditingSession version should be persisted across both replicas"
    );
    assert_eq!(
        feed_count, 1,
        "exactly one IncidentFeed entry should be persisted across both replicas"
    );

    let note: String =
        sqlx::query_scalar(r#"SELECT "postmortemNote" FROM "Incident" WHERE "_id" = $1"#)
            .bind(incident_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        note,
        "## Summary\n\nInitial note from template.\n\n## Root cause\n\nConnection pool exhausted.\n\nOwner: @Carol"
    );

    let edit_log_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentPostmortemDocumentEdit" WHERE "incidentId" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(edit_log_count, 0);

    let feed_md: String = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert!(feed_md.contains("Incident #42"), "{feed_md}");
    assert!(feed_md.contains("Postmortem Note updated"), "{feed_md}");

    // Exactly one of the two replicas closed the session (row-locked FOR UPDATE) and dispatched the mention attributing Carol to Bob.
    let mut all_dispatches = mentions_r1.dispatches();
    all_dispatches.extend(mentions_r2.dispatches());
    assert_eq!(all_dispatches.len(), 1);
    assert_eq!(all_dispatches[0].mentioned_by_user_id.as_deref(), Some(BOB));
    assert_eq!(all_dispatches[0].user_ids, vec![CAROL.to_string()]);

    h1.abort();
    h2.abort();
    Ok(())
}

#[test]
fn default_postmortem_write_back_timings_match_node() {
    let timings = PostmortemWriteBackTimings::default();
    assert_eq!(timings.quiet_delay, Duration::from_millis(3_000));
    assert_eq!(timings.max_wait, Duration::from_millis(20_000));
    assert_eq!(timings.session_idle, Duration::from_millis(120_000));
    assert_eq!(timings.session_grace, Duration::from_millis(1_000));
    assert_eq!(timings.settle_sweep_interval, Some(Duration::from_secs(60)));
}

#[tokio::test]
async fn server_write_back_settle_due_and_note_written_elsewhere_pg_paths() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    let severity_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let missing_incident = Uuid::new_v4();
    let author_id = Uuid::new_v4();
    let project_str = project_id.to_string();
    let incident_str = incident_id.to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'RT Cov Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("rt-cov-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'Open', 'open', '#000000', 1)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(severity_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "postmortemNote")
           VALUES ($1, 1, $2, 'RT Cov Incident', $3, $4, $5, 99, 'Initial line.')"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("rt-inc-{}", incident_id.simple()))
    .bind(state_id)
    .bind(severity_id)
    .execute(&pool)
    .await?;

    let store = Arc::new(PgPostmortemDocumentStore::new(pool.clone()));
    // Non-joined incident returns false/None cleanly for compact and close_editing_session.
    assert!(!store.compact(missing_incident).await?);
    assert!(store
        .close_editing_session(missing_incident, Utc::now())
        .await?
        .is_none());

    let server = RealtimeServerBuilder::new(
        Arc::new(TokenAuthProvider),
        store.clone(),
        RealtimeBus::in_memory(),
    )
    .postmortem_timings(PostmortemWriteBackTimings {
        quiet_delay: Duration::from_millis(10),
        max_wait: Duration::from_millis(10),
        session_idle: Duration::from_millis(10),
        session_grace: Duration::from_millis(10),
        settle_sweep_interval: None,
    })
    .start()
    .await?;

    // Open document row, apply an edit, then exercise write_back, on_postmortem_note_written_elsewhere, settle, compact, and settle_due.
    let opened = store
        .open_document_for_page(&project_str, &incident_str, &[])
        .await?;
    let doc = create_ydoc_from_state(&STANDARD.decode(&opened.update)?)?;
    let before = doc.transact().state_vector();
    apply_markdown_to_ydoc(&doc, "Initial line.\n\nEdited line.");
    let diff = doc.transact().encode_state_as_update_v1(&before);
    assert!(
        store
            .apply_update(
                &project_str,
                &incident_str,
                &diff,
                Some(&author_id.to_string())
            )
            .await?
    );

    // Same note written elsewhere is a no-op (returns false); changed note merges and returns true.
    assert!(
        !server
            .on_postmortem_note_written_elsewhere(&project_str, &incident_str, "Initial line.")
            .await?
    );
    assert!(
        server
            .on_postmortem_note_written_elsewhere(
                &project_str,
                &incident_str,
                "Initial line.\n\nExternal note."
            )
            .await?
    );
    assert!(
        !server
            .on_postmortem_note_written_elsewhere(
                &project_str,
                &missing_incident.to_string(),
                "Anything"
            )
            .await?
    );

    let wb = server.write_back_postmortem(&incident_str).await?;
    assert_eq!(wb.project_id.as_deref(), Some(project_str.as_str()));
    tokio::time::sleep(Duration::from_millis(25)).await;
    let settled = server.settle_postmortem(&incident_str).await?;
    assert!(settled.closed_session.is_some());
    let _ = server.settle_due_postmortems().await;
    let _ = store.compact(incident_id).await?;
    Ok(())
}

/// Regression test for #16554 (`R3-T2-12`):
/// - `handle_postmortem_awareness` stamps server-side authenticated identity (preventing cursor
///   name/id spoofing) and enforces per-room awareness client-ID ownership.
/// - Leaving a postmortem room or disconnecting a WebSocket emits `write_awareness_left`
///   (`state: null`, `clock + 1`) to remaining collaborators.
/// - Settling an editing session emits BOTH `IncidentPostmortemVersion` Create AND `IncidentFeed`
///   Create realtime model events.
#[tokio::test]
async fn postmortem_awareness_prevents_impersonation_emits_left_and_settle_emits_incident_feed(
) -> TestResult {
    let store = Arc::new(InMemoryPostmortemDocumentStore::default());
    let incident = Uuid::new_v4().to_string();
    store.set_incident(&incident, Some("## Initial"));

    let server = RealtimeServerBuilder::new(
        Arc::new(TokenAuthProvider),
        store.clone(),
        RealtimeBus::in_memory(),
    )
    .postmortem_timings(PostmortemWriteBackTimings {
        quiet_delay: Duration::from_secs(60),
        max_wait: Duration::from_secs(120),
        session_idle: Duration::from_millis(20),
        session_grace: Duration::from_secs(60),
        settle_sweep_interval: None,
    })
    .start()
    .await?;
    let (port, handle) = spawn_server(server.clone()).await?;

    let mut alice_ws = connect_and_handshake(port, ALICE).await?;
    let mut bob_ws = connect_and_handshake(port, BOB).await?;

    let (alice_doc, _) = join_postmortem(&mut alice_ws, 1, TENANT, &incident, &[]).await?;
    let _ = join_postmortem(&mut bob_ws, 1, TENANT, &incident, &[]).await?;

    // 1. Alice sends awareness attempting to impersonate "Fake Admin".
    let mut spoof_state = Map::new();
    spoof_state.insert(
        "user".to_string(),
        json!({ "id": "00000000-0000-0000-0000-000000000000", "name": "Fake Admin", "color": "#000000" }),
    );
    spoof_state.insert("cursor".to_string(), json!({ "pos": 4 }));
    let alice_update = write_awareness_update(&[AwarenessEntry {
        client_id: 101,
        clock: 5,
        state: Some(spoof_state),
    }]);
    send_event(
        &mut alice_ws,
        None,
        client_events::POSTMORTEM_DOCUMENT_AWARENESS,
        json!({
            "tenantId": TENANT,
            "incidentId": incident,
            "update": STANDARD.encode(&alice_update),
        }),
    )
    .await?;

    // Bob receives awareness stamped with Alice's real authenticated identity & color!
    let pkt = recv_socket_packet(&mut bob_ws).await?;
    let SocketPacket::Event { args, .. } = pkt else {
        return Err(format!("expected awareness event, got {pkt:?}").into());
    };
    let evt: PostmortemDocumentEvent = serde_json::from_value(args[0].clone())?;
    assert_eq!(evt.kind, PostmortemDocumentEventKind::Awareness);
    let entries =
        read_awareness_update(&STANDARD.decode(&evt.update)?).ok_or("decoded awareness entries")?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].client_id, 101);
    assert_eq!(entries[0].clock, 5);
    let user = entries[0]
        .state
        .as_ref()
        .and_then(|s| s.get("user"))
        .ok_or("stamped user")?;
    assert_eq!(user["id"], json!(ALICE));
    assert_eq!(user["color"], json!(pick_color_for_name(ALICE)));
    assert_ne!(user["name"], json!("Fake Admin"));

    // 2. Bob tries to hijack/delete Alice's awareness client 101 -> dropped!
    let hijack = write_awareness_update(&[AwarenessEntry {
        client_id: 101,
        clock: 6,
        state: None,
    }]);
    send_event(
        &mut bob_ws,
        None,
        client_events::POSTMORTEM_DOCUMENT_AWARENESS,
        json!({
            "tenantId": TENANT,
            "incidentId": incident,
            "update": STANDARD.encode(&hijack),
        }),
    )
    .await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(80), alice_ws.next())
            .await
            .is_err(),
        "Bob must not be allowed to hijack or delete Alice's awareness client"
    );

    // 3. Alice explicitly leaves the postmortem room -> Bob receives write_awareness_left (clock 6, null)!
    send_event(
        &mut alice_ws,
        None,
        client_events::LEAVE_POSTMORTEM_DOCUMENT,
        json!({
            "tenantId": TENANT,
            "incidentId": incident,
        }),
    )
    .await?;
    let left_pkt = recv_socket_packet(&mut bob_ws).await?;
    let SocketPacket::Event { args, .. } = left_pkt else {
        return Err(format!("expected awareness-left event on leave, got {left_pkt:?}").into());
    };
    let left_evt: PostmortemDocumentEvent = serde_json::from_value(args[0].clone())?;
    let left_entries = read_awareness_update(&STANDARD.decode(&left_evt.update)?)
        .ok_or("decoded awareness-left")?;
    assert_eq!(left_entries.len(), 1);
    assert_eq!(left_entries[0].client_id, 101);
    assert_eq!(left_entries[0].clock, 6);
    assert!(left_entries[0].state.is_none());

    // 4. Alice rejoins, claims client 202, and disconnects WebSocket -> Bob receives write_awareness_left!
    let _ = join_postmortem(&mut alice_ws, 2, TENANT, &incident, &[]).await?;
    let claim_202 = write_awareness_update(&[AwarenessEntry {
        client_id: 202,
        clock: 9,
        state: Some(Map::new()),
    }]);
    send_event(
        &mut alice_ws,
        None,
        client_events::POSTMORTEM_DOCUMENT_AWARENESS,
        json!({
            "tenantId": TENANT,
            "incidentId": incident,
            "update": STANDARD.encode(&claim_202),
        }),
    )
    .await?;
    let _ = recv_socket_packet(&mut bob_ws).await?;
    // Alice edits and then drops her WebSocket connection.
    let before = alice_doc.transact().state_vector();
    apply_markdown_to_ydoc(&alice_doc, "## Initial\n\nUpdated for settle.");
    let diff = alice_doc.transact().encode_state_as_update_v1(&before);
    let _ = send_update(&mut alice_ws, 3, TENANT, &incident, &diff).await?;
    let _ = recv_socket_packet(&mut bob_ws).await?; // Update broadcast to Bob
    let _ = alice_ws.close(None).await;
    drop(alice_ws);

    let disc_pkt = recv_socket_packet(&mut bob_ws).await?;
    let SocketPacket::Event { args, .. } = disc_pkt else {
        return Err(format!("expected awareness-left on disconnect, got {disc_pkt:?}").into());
    };
    let disc_evt: PostmortemDocumentEvent = serde_json::from_value(args[0].clone())?;
    let disc_entries = read_awareness_update(&STANDARD.decode(&disc_evt.update)?)
        .ok_or("decoded disconnect awareness-left")?;
    assert_eq!(disc_entries.len(), 1);
    assert_eq!(disc_entries[0].client_id, 202);
    assert_eq!(disc_entries[0].clock, 10);
    assert!(disc_entries[0].state.is_none());

    // 5. Subscribe Bob to IncidentFeed Create & settle postmortem -> Bob receives IncidentFeed Create!
    send_event(
        &mut bob_ws,
        Some(10),
        client_events::LISTEN_TO_MODEL_EVENT,
        json!({
            "modelName": "IncidentFeed",
            "modelType": "Database",
            "eventType": "Create",
            "tenantId": TENANT,
        }),
    )
    .await?;
    let _ = recv_socket_packet(&mut bob_ws).await?; // join ack

    tokio::time::sleep(Duration::from_millis(35)).await;
    let settled = server.settle_postmortem(&incident).await?;
    let expected_feed_id = settled.feed_id.ok_or("expected settled feed_id")?;
    let feed_pkt = recv_socket_packet(&mut bob_ws).await?;
    let SocketPacket::Event { event, args, .. } = feed_pkt else {
        return Err(format!("expected IncidentFeed Create event, got {feed_pkt:?}").into());
    };
    assert_eq!(
        event,
        model_room_id(TENANT, "IncidentFeed", ModelEventType::Create)
    );
    assert_eq!(args[0]["modelId"], json!(expected_feed_id));

    handle.abort();
    Ok(())
}

/// Audit Round 5 (`A5-T3-08`): Yjs awareness ownership is stored in shared Valkey across
/// replicas so a socket on Replica B cannot spoof or delete a client ID owned by a socket
/// on Replica A, live claims refresh cleanly, and disconnecting on Replica A frees the key.
#[tokio::test]
async fn audit5_t3_08_cross_replica_valkey_awareness_ownership() -> TestResult {
    let Some(valkey_url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let prefix = format!("test:a5-t3-08:{}", Uuid::new_v4().simple());
    let pubsub = Arc::new(LocalPubSub::default());
    let store = Arc::new(InMemoryPostmortemDocumentStore::default());
    let incident = Uuid::new_v4().to_string();
    store.set_incident(&incident, Some("Initial note."));

    let bus_a = RealtimeBus::with_pubsub(pubsub.clone());
    let bus_b = RealtimeBus::with_pubsub(pubsub);
    let server_a = RealtimeServerBuilder::new(Arc::new(TokenAuthProvider), store.clone(), bus_a)
        .awareness_cache(valkey.clone())
        .awareness_key_prefix(prefix.clone())
        .awareness_ttl(Duration::from_secs(30))
        .start()
        .await?;
    let server_b = RealtimeServerBuilder::new(Arc::new(TokenAuthProvider), store, bus_b)
        .awareness_cache(valkey.clone())
        .awareness_key_prefix(prefix.clone())
        .awareness_ttl(Duration::from_secs(30))
        .start()
        .await?;

    let (port_a, handle_a) = spawn_server(server_a.clone()).await?;
    let (port_b, handle_b) = spawn_server(server_b.clone()).await?;

    let mut alice_ws = connect_and_handshake(port_a, ALICE).await?;
    let mut bob_ws = connect_and_handshake(port_b, BOB).await?;
    let _ = join_postmortem(&mut alice_ws, 1, TENANT, &incident, &[]).await?;
    let _ = join_postmortem(&mut bob_ws, 1, TENANT, &incident, &[]).await?;

    let room = postmortem_document_room_id(TENANT, &incident);
    let claim_key = server_a.awareness_ownership().claim_key(&room, 777);

    // 1. Alice on Replica A claims awareness client 777 -> stored in Valkey & delivered to Bob on Replica B.
    let alice_claim = write_awareness_update(&[AwarenessEntry {
        client_id: 777,
        clock: 1,
        state: Some(Map::new()),
    }]);
    send_event(
        &mut alice_ws,
        None,
        client_events::POSTMORTEM_DOCUMENT_AWARENESS,
        json!({
            "tenantId": TENANT,
            "incidentId": incident,
            "update": STANDARD.encode(&alice_claim),
        }),
    )
    .await?;

    let bob_recv = recv_socket_packet(&mut bob_ws).await?;
    let SocketPacket::Event { args, .. } = bob_recv else {
        return Err(format!("expected awareness broadcast on replica B, got {bob_recv:?}").into());
    };
    let evt: PostmortemDocumentEvent = serde_json::from_value(args[0].clone())?;
    assert_eq!(evt.kind, PostmortemDocumentEventKind::Awareness);

    let valkey_owner = valkey.get(&claim_key).await?;
    assert!(
        valkey_owner.is_some(),
        "Valkey must hold awareness ownership claim key {claim_key}"
    );
    let alice_sid = valkey_owner.ok_or("missing valkey owner")?;

    // 2. Bob on Replica B tries to spoof move AND spoof leave for client 777 -> BOTH rejected via Valkey!
    for spoof_state in [Some(Map::new()), None] {
        let spoof = write_awareness_update(&[AwarenessEntry {
            client_id: 777,
            clock: 2,
            state: spoof_state,
        }]);
        send_event(
            &mut bob_ws,
            None,
            client_events::POSTMORTEM_DOCUMENT_AWARENESS,
            json!({
                "tenantId": TENANT,
                "incidentId": incident,
                "update": STANDARD.encode(&spoof),
            }),
        )
        .await?;
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(100), alice_ws.next())
            .await
            .is_err(),
        "Replica B must reject spoofed awareness updates for client owned on Replica A"
    );
    assert_eq!(
        valkey.get(&claim_key).await?.as_deref(),
        Some(alice_sid.as_str())
    );

    // 3. Periodic refresh preserves Alice's ownership in Valkey.
    server_a.awareness_ownership().refresh_live_claims().await;
    assert_eq!(
        valkey.get(&claim_key).await?.as_deref(),
        Some(alice_sid.as_str())
    );

    // 4. Alice disconnects from Replica A -> Bob receives leave AND Valkey claim is released.
    let _ = alice_ws.close(None).await;
    drop(alice_ws);
    let left_pkt = recv_socket_packet(&mut bob_ws).await?;
    let SocketPacket::Event { args, .. } = left_pkt else {
        return Err(format!("expected awareness-left on replica B, got {left_pkt:?}").into());
    };
    let left_evt: PostmortemDocumentEvent = serde_json::from_value(args[0].clone())?;
    let left_entries = read_awareness_update(&STANDARD.decode(&left_evt.update)?)
        .ok_or("decoded awareness-left")?;
    assert_eq!(left_entries[0].client_id, 777);
    assert!(left_entries[0].state.is_none());

    // Wait briefly for the spawned disconnect cleanup task to delete the Valkey key.
    let mut cleared = false;
    for _ in 0..20 {
        if valkey.get(&claim_key).await?.is_none() {
            cleared = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        cleared,
        "Valkey claim key must be deleted when Replica A socket disconnects"
    );

    // 5. Bob on Replica B can now claim client 777 cleanly.
    let bob_claim = write_awareness_update(&[AwarenessEntry {
        client_id: 777,
        clock: 1,
        state: Some(Map::new()),
    }]);
    send_event(
        &mut bob_ws,
        None,
        client_events::POSTMORTEM_DOCUMENT_AWARENESS,
        json!({
            "tenantId": TENANT,
            "incidentId": incident,
            "update": STANDARD.encode(&bob_claim),
        }),
    )
    .await?;
    let mut bob_owns = false;
    for _ in 0..20 {
        if let Some(owner) = valkey.get(&claim_key).await? {
            if owner != alice_sid {
                bob_owns = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        bob_owns,
        "Bob on Replica B should acquire client 777 after Alice disconnected"
    );

    // Clean up test key in shared Valkey.
    let _ = valkey.delete(&claim_key).await;
    handle_a.abort();
    handle_b.abort();
    Ok(())
}

/// Wrapper around `InMemoryPostmortemDocumentStore` that pauses inside `open_document_for_page`
/// so tests can deterministically verify room membership and concurrent broadcasts during open.
#[derive(Debug)]
struct GatedPostmortemStore {
    inner: InMemoryPostmortemDocumentStore,
    gate_enabled: AtomicBool,
    fail_open: AtomicBool,
    open_started: Notify,
    release_open: Notify,
}

impl GatedPostmortemStore {
    fn new() -> Self {
        Self {
            inner: InMemoryPostmortemDocumentStore::default(),
            gate_enabled: AtomicBool::new(false),
            fail_open: AtomicBool::new(false),
            open_started: Notify::new(),
            release_open: Notify::new(),
        }
    }
}

#[async_trait]
impl PostmortemDocumentStore for GatedPostmortemStore {
    async fn open_document(
        &self,
        tenant_id: &str,
        incident_id: &str,
        state_vector: &[u8],
    ) -> Result<(String, String), PostmortemDocumentRefusal> {
        let opening = self
            .open_document_for_page(tenant_id, incident_id, state_vector)
            .await?;
        Ok((opening.update, opening.state_vector))
    }

    async fn open_document_for_page(
        &self,
        tenant_id: &str,
        incident_id: &str,
        state_vector: &[u8],
    ) -> Result<PostmortemDocumentOpening, PostmortemDocumentRefusal> {
        if self.gate_enabled.load(Ordering::SeqCst) {
            self.open_started.notify_one();
            self.release_open.notified().await;
        }
        if self.fail_open.load(Ordering::SeqCst) {
            return Err(PostmortemDocumentRefusal::Failed);
        }
        self.inner
            .open_document_for_page(tenant_id, incident_id, state_vector)
            .await
    }

    async fn apply_update(
        &self,
        tenant_id: &str,
        incident_id: &str,
        update: &[u8],
        editor_user_id: Option<&str>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        self.inner
            .apply_update(tenant_id, incident_id, update, editor_user_id)
            .await
    }

    async fn apply_update_with_known(
        &self,
        tenant_id: &str,
        incident_id: &str,
        update: &[u8],
        editor_user_id: Option<&str>,
        known: Option<&PostmortemDocumentKnownState>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        self.inner
            .apply_update_with_known(tenant_id, incident_id, update, editor_user_id, known)
            .await
    }

    async fn write_back(
        &self,
        incident_id: &str,
    ) -> Result<PostmortemWriteBack, PostmortemDocumentRefusal> {
        self.inner.write_back(incident_id).await
    }

    async fn settle(
        &self,
        incident_id: &str,
        idle_before: DateTime<Utc>,
    ) -> Result<PostmortemSettleResult, PostmortemDocumentRefusal> {
        self.inner.settle(incident_id, idle_before).await
    }

    async fn settle_due_documents(
        &self,
        write_back_before: DateTime<Utc>,
        idle_before: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<(String, PostmortemSettleResult)>, PostmortemDocumentRefusal> {
        self.inner
            .settle_due_documents(write_back_before, idle_before, limit)
            .await
    }

    async fn merge_note_written_elsewhere(
        &self,
        incident_id: &str,
        note: &str,
    ) -> Result<Option<String>, PostmortemDocumentRefusal> {
        self.inner
            .merge_note_written_elsewhere(incident_id, note)
            .await
    }
}

/// Audit Round 5 (`A5-T3-14`): `handle_join_postmortem` joins the Socket.IO room BEFORE
/// reading the document snapshot so concurrent edits during `open_document_for_page` are not
/// missed, and leaves the room on `open_document_for_page` failure or session termination.
#[tokio::test]
async fn audit5_t3_14_join_postmortem_joins_room_before_reading_snapshot() -> TestResult {
    let store = Arc::new(GatedPostmortemStore::new());
    let incident = Uuid::new_v4().to_string();
    store
        .inner
        .set_incident(&incident, Some("## Starting Note"));
    let server = RealtimeServerBuilder::new(
        Arc::new(TokenAuthProvider),
        store.clone(),
        RealtimeBus::in_memory(),
    )
    .start()
    .await?;
    let (port, handle) = spawn_server(server.clone()).await?;
    let room = postmortem_document_room_id(TENANT, &incident);

    // 1. Bob joins normally first.
    let mut bob_ws = connect_and_handshake(port, BOB).await?;
    let (bob_doc, _) = join_postmortem(&mut bob_ws, 1, TENANT, &incident, &[]).await?;

    // 2. Enable gate so Alice pauses inside `open_document_for_page`.
    store.gate_enabled.store(true, Ordering::SeqCst);
    let mut alice_ws = connect_and_handshake(port, ALICE).await?;
    send_event(
        &mut alice_ws,
        Some(2),
        client_events::JOIN_POSTMORTEM_DOCUMENT,
        json!({
            "tenantId": TENANT,
            "incidentId": incident,
            "stateVector": STANDARD.encode([]),
        }),
    )
    .await?;
    store.open_started.notified().await;

    // While Alice is still inside `open_document_for_page`, she must ALREADY be in the room!
    assert_eq!(
        server.rooms().sockets_in_room(&room).len(),
        2,
        "joining socket must already be in the room before open_document_for_page returns"
    );

    // Bob broadcasts a concurrent Yjs edit while Alice is mid-open -> Alice receives it!
    let before = bob_doc.transact().state_vector();
    apply_markdown_to_ydoc(&bob_doc, "## Starting Note\n\nConcurrent edit mid-join.");
    let diff = bob_doc.transact().encode_state_as_update_v1(&before);
    let _ = send_update(&mut bob_ws, 3, TENANT, &incident, &diff).await?;

    // Release Alice's `open_document_for_page` and verify Alice received BOTH the concurrent
    // update event AND the `Joined` ack!
    store.release_open.notify_one();
    let mut saw_concurrent_update = false;
    let mut saw_joined_ack = false;
    for _ in 0..2 {
        match recv_socket_packet(&mut alice_ws).await? {
            SocketPacket::Event { args, .. } => {
                let evt: PostmortemDocumentEvent = serde_json::from_value(args[0].clone())?;
                assert_eq!(evt.kind, PostmortemDocumentEventKind::Update);
                saw_concurrent_update = true;
            }
            SocketPacket::Ack {
                ack_id: Some(2),
                args,
                ..
            } => {
                let ans: PostmortemDocumentJoinAnswer = serde_json::from_value(args[0].clone())?;
                assert!(matches!(ans, PostmortemDocumentJoinAnswer::Joined { .. }));
                saw_joined_ack = true;
            }
            other => return Err(format!("unexpected packet for Alice: {other:?}").into()),
        }
    }
    assert!(
        saw_concurrent_update && saw_joined_ack,
        "Alice must receive concurrent update ({saw_concurrent_update}) and Joined ack ({saw_joined_ack})"
    );

    // 3. When `open_document_for_page` fails, the joining socket must be removed from the room!
    store.fail_open.store(true, Ordering::SeqCst);
    store.gate_enabled.store(false, Ordering::SeqCst);
    let mut carol_ws = connect_and_handshake(port, CAROL).await?;
    send_event(
        &mut carol_ws,
        Some(4),
        client_events::JOIN_POSTMORTEM_DOCUMENT,
        json!({
            "tenantId": TENANT,
            "incidentId": incident,
            "stateVector": STANDARD.encode([]),
        }),
    )
    .await?;
    let failed_pkt = recv_socket_packet(&mut carol_ws).await?;
    let SocketPacket::Ack {
        ack_id: Some(4),
        args,
        ..
    } = failed_pkt
    else {
        return Err(format!("expected ack 4 for Carol, got {failed_pkt:?}").into());
    };
    let failed_join: PostmortemDocumentJoinAnswer = serde_json::from_value(args[0].clone())?;
    assert!(matches!(
        failed_join,
        PostmortemDocumentJoinAnswer::Refused {
            refusal: PostmortemDocumentRefusal::Failed,
            ..
        }
    ));
    assert_eq!(
        server.rooms().sockets_in_room(&room).len(),
        2,
        "failed open_document_for_page must remove Carol from the room"
    );

    // 4. When the session ends while `open_document_for_page` is in flight, Carol is removed from
    // the room and receives AuthenticationRequired.
    store.fail_open.store(false, Ordering::SeqCst);
    store.gate_enabled.store(true, Ordering::SeqCst);
    send_event(
        &mut carol_ws,
        Some(5),
        client_events::JOIN_POSTMORTEM_DOCUMENT,
        json!({
            "tenantId": TENANT,
            "incidentId": incident,
            "stateVector": STANDARD.encode([]),
        }),
    )
    .await?;
    store.open_started.notified().await;
    let carol_sids: Vec<String> = server
        .rooms()
        .sockets_in_room(&room)
        .into_iter()
        .filter(|sid| {
            server
                .sessions()
                .get_active_session(sid)
                .is_some_and(|s| s.user_id == CAROL)
        })
        .collect();
    assert_eq!(carol_sids.len(), 1);
    server.sessions().end_socket(&carol_sids[0]);
    store.release_open.notify_one();

    let ended_pkt = recv_socket_packet(&mut carol_ws).await?;
    let SocketPacket::Ack {
        ack_id: Some(5),
        args,
        ..
    } = ended_pkt
    else {
        return Err(format!("expected ack 5 for Carol, got {ended_pkt:?}").into());
    };
    let ended_ans: PostmortemDocumentJoinAnswer = serde_json::from_value(args[0].clone())?;
    assert!(matches!(
        ended_ans,
        PostmortemDocumentJoinAnswer::Refused {
            refusal: PostmortemDocumentRefusal::AuthenticationRequired,
            ..
        }
    ));
    assert!(
        !server.rooms().is_in_room(&carol_sids[0], &room),
        "session ended mid-open must remove Carol from the room"
    );

    handle.abort();
    Ok(())
}

#[derive(Debug)]
struct RecordedIncidentUpdate {
    ids: Vec<Uuid>,
    note: Option<String>,
    is_editor: bool,
}

#[derive(Debug, Default)]
struct RecordingIncidentHook {
    updates: Mutex<Vec<RecordedIncidentUpdate>>,
}

#[async_trait]
impl ModelHooks for RecordingIncidentHook {
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let note = on_update
            .update_by
            .data
            .get("postmortemNote")
            .and_then(Value::as_str)
            .map(str::to_string);
        let is_editor = is_postmortem_editor_write_source(&on_update.update_by.misc_data_props);
        self.updates.lock().push(RecordedIncidentUpdate {
            ids: updated_ids.to_vec(),
            note,
            is_editor,
        });
        Ok(())
    }
}

#[derive(Debug, Default)]
struct CaptureFeeds {
    events: Mutex<Vec<PostmortemFeedCreated>>,
}

#[async_trait]
impl PostmortemFeedNotifier for CaptureFeeds {
    async fn on_feed_created(&self, event: &PostmortemFeedCreated) -> Result<(), String> {
        self.events.lock().push(event.clone());
        Ok(())
    }
}

/// Audit Round 5 (`A5-T3-06` & `A5-T3-07`):
/// - `PgPostmortemDocumentStore::with_pg_service` routes `Incident.postmortemNote` write-backs
///   through `PgService::update_by` tagged with `writeSource = "PostmortemEditor"` so Incident
///   update hooks execute without echoing back.
/// - `publish_external_postmortem_change` merges an external edit and broadcasts the incremental
///   Yjs update over the cluster bus to open editor sessions.
/// - `PgPostmortemDocumentStore::with_feed_notifier` + `publish_postmortem_settle_effects` notify
///   feed listeners and broadcast settled `Incident`, `IncidentPostmortemVersion`, and
///   `IncidentFeed` events across pods.
#[tokio::test]
async fn audit5_t3_06_t3_07_hooked_pg_write_back_external_merge_and_worker_settle_live(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    let severity_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let author_id = Uuid::new_v4();
    let project_str = project_id.to_string();
    let incident_str = incident_id.to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'A5 RT', $2)"#,
    )
    .bind(project_id)
    .bind(format!("a5-rt-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, $2, 'Author', $3)"#,
    )
    .bind(author_id)
    .bind(format!("author-{}@example.com", author_id.simple()))
    .bind(format!("author-{}", author_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'Open', 'open', '#ff0000', 1)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order") VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(severity_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "postmortemNote")
           VALUES ($1, 1, $2, 'A5 Incident', $3, $4, $5, 42, 'Initial line.')"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("a5-inc-{}", incident_id.simple()))
    .bind(state_id)
    .bind(severity_id)
    .execute(&pool)
    .await?;

    let hook = Arc::new(RecordingIncidentHook::default());
    let mut registry = PgHookRegistry::new();
    registry.register("Incident", hook.clone())?;
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    ));
    let feeds = Arc::new(CaptureFeeds::default());
    let store = Arc::new(
        PgPostmortemDocumentStore::new(pool.clone())
            .with_pg_service(pg_service)
            .with_feed_notifier(feeds.clone()),
    );

    let pubsub = Arc::new(LocalPubSub::default());
    let server_bus = RealtimeBus::with_pubsub(pubsub.clone());
    let worker_bus = RealtimeBus::with_pubsub(pubsub);
    let server = RealtimeServerBuilder::new(Arc::new(TokenAuthProvider), store.clone(), server_bus)
        .start()
        .await?;
    let (port, handle) = spawn_server(server.clone()).await?;

    // Connect Bob to the server, join the postmortem room, and subscribe to settled model rooms.
    let mut bob_ws = connect_and_handshake(port, BOB).await?;
    let (bob_doc, _) = join_postmortem(&mut bob_ws, 1, &project_str, &incident_str, &[]).await?;

    for (ack_id, model_name, event_type) in [
        (2, "Incident", "Update"),
        (3, "IncidentPostmortemVersion", "Create"),
        (4, "IncidentFeed", "Create"),
    ] {
        send_event(
            &mut bob_ws,
            Some(ack_id),
            client_events::LISTEN_TO_MODEL_EVENT,
            json!({
                "modelName": model_name,
                "modelType": "Database",
                "eventType": event_type,
                "tenantId": project_str,
            }),
        )
        .await?;
        let _ = recv_socket_packet(&mut bob_ws).await?; // ack
    }

    // 1. Collaborative edit + write_back -> runs Incident PgHooks tagged WriteSource::PostmortemEditor!
    let before = bob_doc.transact().state_vector();
    apply_markdown_to_ydoc(&bob_doc, "Initial line.\n\nCollaborative edit.");
    let diff = bob_doc.transact().encode_state_as_update_v1(&before);
    assert!(
        store
            .apply_update(
                &project_str,
                &incident_str,
                &diff,
                Some(&author_id.to_string())
            )
            .await?
    );
    let wb = store.write_back(&incident_str).await?;
    assert!(wb.is_note_written);
    {
        let recorded = hook.updates.lock();
        assert_eq!(
            recorded.len(),
            1,
            "Incident update hook must run on write_back"
        );
        assert_eq!(recorded[0].ids, vec![incident_id]);
        assert!(
            recorded[0]
                .note
                .as_deref()
                .is_some_and(|n| n.contains("Collaborative edit.")),
            "hook must receive updated postmortemNote: {:?}",
            recorded[0].note
        );
        assert!(
            recorded[0].is_editor,
            "write_back must tag misc_data_props with writeSource = PostmortemEditor"
        );
    }

    // 2. External edit merged via `publish_external_postmortem_change` -> Bob's open editor receives Yjs update!
    let merged = publish_external_postmortem_change(
        store.as_ref(),
        &worker_bus,
        &project_str,
        &incident_str,
        "Initial line.\n\nCollaborative edit.\n\nExternal API addition.",
    )
    .await?;
    assert!(merged);
    let ext_pkt = recv_socket_packet(&mut bob_ws).await?;
    let SocketPacket::Event { args, .. } = ext_pkt else {
        return Err(format!("expected external merge update event, got {ext_pkt:?}").into());
    };
    let ext_evt: PostmortemDocumentEvent = serde_json::from_value(args[0].clone())?;
    assert_eq!(ext_evt.kind, PostmortemDocumentEventKind::Update);
    let update_bytes = STANDARD.decode(&ext_evt.update)?;
    {
        let mut txn = bob_doc.transact_mut();
        txn.apply_update(Update::decode_v1(&update_bytes)?)?;
    }
    assert!(
        ydoc_to_markdown(&bob_doc).contains("External API addition."),
        "Bob's live Yjs document must contain merged external edit"
    );

    // 3. Worker settles document + broadcasts via `publish_postmortem_settle_effects`:
    //    feed notifier runs AND Bob receives IncidentPostmortemVersion + IncidentFeed Create!
    let settled = store
        .settle(&incident_str, Utc::now() + chrono::Duration::seconds(5))
        .await?;
    let expected_version_id = settled
        .version_id
        .clone()
        .ok_or("expected EditingSession version_id")?;
    let expected_feed_id = settled.feed_id.clone().ok_or("expected settled feed_id")?;
    assert_eq!(
        feeds.events.lock().len(),
        1,
        "with_feed_notifier must receive PostmortemFeedCreated on settle"
    );

    publish_postmortem_settle_effects(&worker_bus, &incident_str, &settled).await;

    let mut seen_events = HashMap::new();
    for _ in 0..2 {
        let pkt = recv_socket_packet(&mut bob_ws).await?;
        let SocketPacket::Event { event, args, .. } = pkt else {
            return Err(format!("expected model event from worker settle, got {pkt:?}").into());
        };
        if let Some(model_id) = args[0]["modelId"].as_str() {
            seen_events.insert(event, model_id.to_string());
        }
    }
    assert_eq!(
        seen_events.get(&model_room_id(
            &project_str,
            "IncidentPostmortemVersion",
            ModelEventType::Create
        )),
        Some(&expected_version_id)
    );
    assert_eq!(
        seen_events.get(&model_room_id(
            &project_str,
            "IncidentFeed",
            ModelEventType::Create
        )),
        Some(&expected_feed_id)
    );

    handle.abort();
    Ok(())
}
