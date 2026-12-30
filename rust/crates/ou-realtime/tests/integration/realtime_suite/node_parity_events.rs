use super::*;

/// A WebSocket of `USER_1` that joined `rooms` (each a `ListenToProjectUsage` tenant).
async fn usage_listener(
    port: u16,
    tenants: &[&str],
) -> Result<
    (
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        String,
    ),
    Box<dyn std::error::Error>,
> {
    let mut ws = connect_ws(
        port,
        "EIO=4&transport=websocket",
        Some("user-token=tok-user-1"),
        None,
    )
    .await?;
    let sid = handshake_socketio_ws(&mut ws).await?;
    for (ack_id, tenant) in (1..).zip(tenants) {
        let join = SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(ack_id),
            event: client_events::LISTEN_TO_PROJECT_USAGE.to_string(),
            args: vec![json!({ "tenantId": tenant })],
        };
        ws.send(ClientWsMessage::Text(join.encode_engine_frame().into()))
            .await?;
        let answer = recv_text(&mut ws).await?;
        assert!(answer.contains("Joined"), "{answer}");
    }
    Ok((ws, sid))
}

/// What a WebSocket hears until it has been quiet for `quiet_ms`.
pub(super) async fn heard_until_quiet(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    quiet_ms: u64,
) -> Vec<String> {
    let mut heard = Vec::new();
    while let Ok(Some(Ok(ClientWsMessage::Text(text)))) =
        tokio::time::timeout(Duration::from_millis(quiet_ms), ws.next()).await
    {
        heard.push(text.to_string());
    }
    heard
}

#[tokio::test]
async fn a_page_refused_a_project_is_told_so_though_it_left_the_rooms_meanwhile(
) -> Result<(), Box<dyn std::error::Error>> {
    let provider = MockAuthProvider::new(Arc::new(SystemRealtimeClock));
    let srv = RealtimeServer::new(provider.clone());
    let (port, handle) = spawn_server(srv.clone()).await?;
    let (mut ws, sid) = usage_listener(port, &[TENANT_1]).await?;

    // The project is taken away; while the recheck is asked, the page leaves its room.
    provider
        .blocked_projects
        .lock()
        .insert(TENANT_1.to_string());
    provider.auth_delay_ms.store(1_000, Ordering::SeqCst);
    let asked = provider.auth_calls.load(Ordering::SeqCst);
    let recheck = tokio::spawn({
        let srv = srv.clone();
        async move {
            srv.apply_access_change(AccessChange::SignInRulesChanged {
                project_id: Some(TENANT_1.to_string()),
            })
            .await;
        }
    });
    until(|| provider.auth_calls.load(Ordering::SeqCst) > asked).await?;
    let stop = SocketPacket::event(
        client_events::STOP_LISTEN_TO_PROJECT_USAGE,
        json!({ "tenantId": TENANT_1 }),
    );
    ws.send(ClientWsMessage::Text(stop.encode_engine_frame().into()))
        .await?;
    let room = project_usage_room_id(TENANT_1);
    until(|| !srv.rooms().is_in_room(&sid, &room)).await?;
    assert!(!recheck.is_finished());
    recheck.await?;

    // recheckSocketInProject tells the page which project's rooms it is no longer in, whatever
    // it still held of them (#12589).
    let heard = heard_until_quiet(&mut ws, 300).await;
    assert_eq!(
        heard,
        vec![format!(
            "42[\"{}\",{{\"tenantId\":\"{TENANT_1}\"}}]",
            server_events::PROJECT_ROOMS_LEFT
        )]
    );
    handle.abort();
    Ok(())
}

const TENANT_3: &str = "33333333-3333-3333-3333-333333333333";

#[tokio::test]
async fn a_recheck_asks_no_further_once_the_socket_s_session_ended(
) -> Result<(), Box<dyn std::error::Error>> {
    let provider = MockAuthProvider::new(Arc::new(SystemRealtimeClock));
    let srv = RealtimeServer::new(provider.clone());
    let (port, handle) = spawn_server(srv.clone()).await?;
    let (mut ws, _) = usage_listener(port, &[TENANT_1, TENANT_3]).await?;

    // Both projects are taken away; while the first is asked about, the session ends.
    provider
        .blocked_projects
        .lock()
        .insert(TENANT_1.to_string());
    provider
        .blocked_projects
        .lock()
        .insert(TENANT_3.to_string());
    provider.auth_delay_ms.store(1_000, Ordering::SeqCst);
    let asked = provider.auth_calls.load(Ordering::SeqCst);
    let recheck = tokio::spawn({
        let srv = srv.clone();
        async move {
            srv.apply_access_change(AccessChange::SignInRulesChanged { project_id: None })
                .await;
        }
    });
    until(|| provider.auth_calls.load(Ordering::SeqCst) > asked).await?;
    srv.apply_access_change(AccessChange::SessionsEnded {
        user_id: Some(USER_1.to_string()),
        session_ids: None,
    })
    .await;
    assert!(!recheck.is_finished());
    recheck.await?;

    // recheckSocket: "Ended while it was asked: it holds no rooms to ask about any more."
    let heard = heard_until_quiet(&mut ws, 300).await;
    let rooms_left = heard
        .iter()
        .filter(|text| text.contains(server_events::PROJECT_ROOMS_LEFT))
        .count();
    assert_eq!(rooms_left, 1, "{heard:?}");
    assert!(heard
        .first()
        .is_some_and(|text| text.contains(server_events::AUTHENTICATION_REQUIRED)));
    handle.abort();
    Ok(())
}

#[tokio::test]
async fn a_socket_whose_session_ended_already_still_leaves_its_rooms_when_ended_again(
) -> Result<(), Box<dyn std::error::Error>> {
    let provider = MockAuthProvider::new(Arc::new(SystemRealtimeClock));
    let srv = RealtimeServer::new(provider.clone());
    let (port, handle) = spawn_server(srv.clone()).await?;
    let (mut ws, sid) = usage_listener(port, &[TENANT_1]).await?;
    let room = project_usage_room_id(TENANT_1);

    // Its session is over, but it is still in the room.
    assert!(srv.sessions().end_socket(&sid));
    assert!(srv.rooms().is_in_room(&sid, &room));
    provider.blocked_users.lock().insert(USER_1.to_string());
    srv.apply_access_change(AccessChange::SignInRulesChanged {
        project_id: Some(TENANT_1.to_string()),
    })
    .await;

    // RealtimeSessions.end, "harmless on a socket whose session has already ended": it leaves
    // every room, and is not told again.
    assert!(!srv.rooms().is_in_room(&sid, &room));
    assert_eq!(heard_until_quiet(&mut ws, 300).await, Vec::<String>::new());

    // A socket that is not connected leaves its rooms too, with no one to tell.
    let ghost_room = project_usage_room_id(TENANT_3);
    srv.rooms().join("ghost", &ghost_room);
    srv.sessions().begin(
        "ghost",
        RealtimeSocketSession {
            user_id: USER_2.to_string(),
            is_master_admin: false,
            session_id: None,
            issued_at_ms: SystemRealtimeClock.now_ms(),
            expires_at_ms: SystemRealtimeClock.now_ms() + 600_000,
            session_facts: None,
        },
    );
    srv.apply_access_change(AccessChange::SessionsEnded {
        user_id: Some(USER_2.to_string()),
        session_ids: None,
    })
    .await;
    assert!(!srv.rooms().is_in_room("ghost", &ghost_room));
    assert!(srv.sessions().has_ended("ghost"));
    handle.abort();
    Ok(())
}

#[tokio::test]
async fn a_person_forgotten_everywhere_is_read_afresh_in_every_project(
) -> Result<(), Box<dyn std::error::Error>> {
    let clock = Arc::new(ManualRealtimeClock::new(1_700_000_000_000));
    let provider = MockAuthProvider::new(clock.clone());
    let readers = RealtimeReaders::with_config(30_000, 100, clock);
    let person = |user_id: &str| RealtimeReaderIdentity {
        user_id: user_id.to_string(),
        is_master_admin: false,
    };
    for (user, project) in [(USER_1, TENANT_1), (USER_1, TENANT_3), (USER_2, TENANT_1)] {
        readers
            .get_reader(provider.as_ref(), &person(user), project)
            .await?;
    }
    assert_eq!(readers.len(), 3);
    // RealtimeReaders.forgetUser with no project: every project of theirs, no one else's.
    readers.forget_user(&USER_1.to_ascii_uppercase(), None);
    assert_eq!(readers.len(), 1);
    let calls = provider.load_reader_calls.load(Ordering::SeqCst);
    readers
        .get_reader(provider.as_ref(), &person(USER_2), TENANT_1)
        .await?;
    assert_eq!(provider.load_reader_calls.load(Ordering::SeqCst), calls);
    readers
        .get_reader(provider.as_ref(), &person(USER_1), TENANT_3)
        .await?;
    assert_eq!(provider.load_reader_calls.load(Ordering::SeqCst), calls + 1);
    Ok(())
}

#[test]
fn a_socket_whose_session_ended_is_not_reported_ended_again() {
    // Kept again after it ended, as a socket may be by a call from outside: whatever ends it
    // next takes it off the list without reporting it, since it was told when it ended.
    let clock = Arc::new(ManualRealtimeClock::new(100 * DAY_MS));
    let now = clock.now_ms();
    let sessions = RealtimeSessions::with_config(60_000, 3_600_000, 10, clock.clone());
    let facts = SessionFacts {
        signed_in_at_ms: now - DAY_MS,
        last_active_at_ms: now - 1_000,
        is_sso_sign_in: false,
    };
    let kept_again = |sessions: &RealtimeSessions| {
        sessions.end_socket("s");
        sessions.begin("s", session_with_facts(now, Some(facts)));
        assert_eq!(sessions.live_count(), 1);
    };

    kept_again(&sessions);
    assert!(sessions.end_where(Some(USER_1), &[]).is_empty());
    assert_eq!(sessions.live_count(), 0);

    kept_again(&sessions);
    let lengths = SessionLengths {
        standard: SessionLengthRule {
            length_ms: Some(1_000),
            idle_timeout_ms: None,
        },
        sso: SessionLengthRule::default(),
    };
    assert!(sessions.apply_session_lengths(Some(lengths)).is_empty());
    assert_eq!(sessions.live_count(), 0);

    kept_again(&sessions);
    clock.advance_ms(10 * 60 * 1000);
    assert_eq!(sessions.poll_due_events(), (Vec::new(), Vec::new()));
    assert_eq!(sessions.live_count(), 0);
}

#[tokio::test]
async fn a_bus_s_subscriptions_end_with_the_bus() -> Result<(), Box<dyn std::error::Error>> {
    // In memory: once the bus and its peers are gone.
    let bus = RealtimeBus::in_memory();
    let mut cluster = bus.subscribe_cluster().await?;
    let mut access = bus.subscribe_access_changes().await?;
    drop(bus);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), cluster.recv()).await?,
        None
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), access.recv()).await?,
        None
    );

    // Over a Pub/Sub backend: once its subscriptions end. The server's listeners end with them.
    let pubsub = Arc::new(ClosablePubSub::default());
    let srv = RealtimeServer::with_components(
        MockAuthProvider::new(Arc::new(SystemRealtimeClock)),
        RealtimeBus::with_pubsub(pubsub.clone()),
        Arc::new(RealtimeReaders::new()),
        Arc::new(RealtimeSessions::new()),
        Arc::new(InMemoryPostmortemDocumentStore::default()),
    );
    let (cluster_listener, access_listener) = srv.start_cluster_listeners().await?;
    pubsub.close();
    tokio::time::timeout(Duration::from_secs(3), cluster_listener).await??;
    tokio::time::timeout(Duration::from_secs(3), access_listener).await??;

    // Leaving a room never joined changes nothing.
    let registry = ActiveRoomRegistry::default();
    registry.join("s", "room");
    registry.leave("nobody", "room");
    registry.leave("s", "other-room");
    assert!(registry.is_in_room("s", "room"));
    assert_eq!(registry.active_room_count(), 1);
    Ok(())
}

/// A Pub/Sub backend whose subscriptions end when it is closed, as a lost connection's do.
#[derive(Debug, Default)]
struct ClosablePubSub {
    subscribers: Mutex<Vec<tokio::sync::mpsc::Sender<String>>>,
}

impl ClosablePubSub {
    fn close(&self) {
        self.subscribers.lock().clear();
    }
}

#[async_trait]
impl ou_cache::PubSubBackend for ClosablePubSub {
    async fn publish(&self, _channel: &str, _payload: String) -> Result<(), ou_cache::CacheError> {
        Ok(())
    }

    async fn subscribe(
        &self,
        _channel: &str,
    ) -> Result<tokio::sync::mpsc::Receiver<String>, ou_cache::CacheError> {
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        self.subscribers.lock().push(tx);
        Ok(rx)
    }
}

pub(super) type ClientWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A WebSocket that joined "/" with `cookie`.
pub(super) async fn connected(
    port: u16,
    cookie: &str,
) -> Result<(ClientWs, String), Box<dyn std::error::Error>> {
    let mut ws = connect_ws(port, "EIO=4&transport=websocket", Some(cookie), None).await?;
    let sid = handshake_socketio_ws(&mut ws).await?;
    Ok((ws, sid))
}

/// Sends `event` with `payload`, asking for an answer under `ack_id` if one is given.
pub(super) async fn send_event(
    ws: &mut ClientWs,
    event: &str,
    ack_id: Option<u64>,
    payload: serde_json::Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let packet = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id,
        event: event.to_string(),
        args: vec![payload],
    };
    ws.send(ClientWsMessage::Text(packet.encode_engine_frame().into()))
        .await?;
    Ok(())
}

#[tokio::test]
async fn each_listener_hears_a_model_event_under_the_rooms_it_joined(
) -> Result<(), Box<dyn std::error::Error>> {
    let provider = MockAuthProvider::new(Arc::new(SystemRealtimeClock));
    let srv = RealtimeServer::new(provider);
    let (port, handle) = spawn_server(srv.clone()).await?;
    let listen = |model_id: Option<&str>| {
        let mut payload = json!({
            "modelName": "Incident",
            "modelType": "Postgres",
            "eventType": "Update",
            "tenantId": TENANT_1,
        });
        if let Some(id) = model_id {
            payload["modelId"] = json!(id);
        }
        payload
    };

    // A join that asks for no answer is joined all the same, and answered nothing.
    let (mut whole_model, whole_sid) = connected(port, "user-token=tok-user-1").await?;
    send_event(
        &mut whole_model,
        client_events::LISTEN_TO_MODEL_EVENT,
        None,
        listen(None),
    )
    .await?;
    let (mut one_record, _) = connected(port, "user-token=tok-user-1").await?;
    send_event(
        &mut one_record,
        client_events::LISTEN_TO_MODEL_EVENT,
        Some(1),
        listen(Some(INCIDENT_1)),
    )
    .await?;
    assert!(recv_text(&mut one_record).await?.contains("Joined"));
    let model_room = model_room_id(TENANT_1, "Incident", ModelEventType::Update);
    for _ in 0..50 {
        if srv.rooms().is_in_room(&whole_sid, &model_room) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(srv.rooms().is_in_room(&whole_sid, &model_room));
    // A room's member with no session here hears nothing, and keeps no one else from hearing.
    srv.rooms().join("ghost", &model_room);

    srv.emit_model_event(TENANT_1, "Incident", ModelEventType::Update, INCIDENT_1)
        .await;
    let payload = format!("{{\"modelId\":\"{INCIDENT_1}\"}}");
    assert_eq!(
        heard_until_quiet(&mut whole_model, 300).await,
        vec![format!("42[\"{model_room}\",{payload}]")]
    );
    let record_room = record_room_id(TENANT_1, "Incident", INCIDENT_1);
    assert_eq!(
        heard_until_quiet(&mut one_record, 300).await,
        vec![format!("42[\"{record_room}\",{payload}]")]
    );
    handle.abort();
    Ok(())
}

#[tokio::test]
async fn project_usage_and_postmortem_edits_reach_only_those_who_may_still_hear(
) -> Result<(), Box<dyn std::error::Error>> {
    let clock = Arc::new(ManualRealtimeClock::new(1_700_000_000_000));
    let provider = MockAuthProvider::new(clock.clone());
    let srv = RealtimeServer::with_components(
        provider.clone(),
        RealtimeBus::in_memory(),
        Arc::new(RealtimeReaders::with_config(30_000, 100, clock.clone())),
        Arc::new(RealtimeSessions::with_config(
            60_000,
            3_600_000,
            100,
            clock.clone(),
        )),
        Arc::new(InMemoryPostmortemDocumentStore::default()),
    );
    let (cluster, access) = srv.start_cluster_listeners().await?;
    let (port, handle) = spawn_server(srv.clone()).await?;
    let document = json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": ""});
    let mut writer_and_reader = Vec::new();
    for cookie in ["user-token=tok-user-1", "user-token=tok-user-2"] {
        let (mut ws, _) = connected(port, cookie).await?;
        send_event(
            &mut ws,
            client_events::LISTEN_TO_PROJECT_USAGE,
            Some(1),
            json!({ "tenantId": TENANT_1 }),
        )
        .await?;
        assert!(recv_text(&mut ws).await?.contains("Joined"));
        send_event(
            &mut ws,
            client_events::JOIN_POSTMORTEM_DOCUMENT,
            Some(2),
            document.clone(),
        )
        .await?;
        assert!(recv_text(&mut ws).await?.contains("\"isJoined\":true"));
        writer_and_reader.push(ws);
    }
    let [mut writer, mut reader] =
        <[ClientWs; 2]>::try_from(writer_and_reader).map_err(|_| "two sockets")?;
    let usage_room = project_usage_room_id(TENANT_1);
    let edit = |n: u8| json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "update": yjs_edit(&n.to_string())});
    let pm_room = postmortem_document_room_id(TENANT_1, INCIDENT_1);

    // Both may: the reader hears the usage change and the edit, the writer only the change.
    srv.apply_access_change(AccessChange::ProjectUsageChanged {
        project_id: TENANT_1.to_string(),
    })
    .await;
    send_event(
        &mut writer,
        client_events::POSTMORTEM_DOCUMENT_UPDATE,
        Some(3),
        edit(1),
    )
    .await?;
    assert_eq!(
        heard_until_quiet(&mut writer, 300).await,
        vec![
            format!("42[\"{usage_room}\",{{}}]"),
            "433[{\"isSaved\":true}]".to_string()
        ]
    );
    assert_eq!(heard_until_quiet(&mut reader, 300).await.len(), 2);

    // An edit that brings nothing is saved, and handed to nobody.
    let nothing =
        json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "update": STANDARD.encode([0, 0])});
    send_event(
        &mut writer,
        client_events::POSTMORTEM_DOCUMENT_UPDATE,
        Some(9),
        nothing,
    )
    .await?;
    assert_eq!(
        heard_until_quiet(&mut writer, 300).await,
        vec!["439[{\"isSaved\":true}]".to_string()]
    );
    assert_eq!(
        heard_until_quiet(&mut reader, 300).await,
        Vec::<String>::new()
    );

    // The reader is no longer a member of the project: it hears neither.
    provider.blocked_users.lock().insert(USER_2.to_string());
    srv.readers().clear();
    srv.apply_access_change(AccessChange::ProjectUsageChanged {
        project_id: TENANT_1.to_string(),
    })
    .await;
    send_event(
        &mut writer,
        client_events::POSTMORTEM_DOCUMENT_UPDATE,
        Some(4),
        edit(2),
    )
    .await?;
    assert_eq!(heard_until_quiet(&mut writer, 300).await.len(), 2);
    assert_eq!(
        heard_until_quiet(&mut reader, 300).await,
        Vec::<String>::new()
    );

    // A member who may no longer read the incident hears no edit of its postmortem.
    provider.blocked_users.lock().clear();
    provider
        .postmortem_access
        .lock()
        .insert(USER_2.to_string(), PostmortemAccess::Denied);
    srv.readers().clear();
    send_event(
        &mut writer,
        client_events::POSTMORTEM_DOCUMENT_UPDATE,
        Some(5),
        edit(3),
    )
    .await?;
    assert_eq!(heard_until_quiet(&mut writer, 300).await.len(), 1);
    assert_eq!(
        heard_until_quiet(&mut reader, 300).await,
        Vec::<String>::new()
    );

    // Sessions over: an edit made on another replica reaches no one, nor does a change of usage.
    provider
        .postmortem_access
        .lock()
        .insert(USER_2.to_string(), PostmortemAccess::ReadOnly);
    clock.advance_ms(200_000);
    let peer = srv.bus().peer();
    peer.publish_cluster(&ClusterMessage::PostmortemEvent {
        origin: peer.node_id().to_string(),
        tenant_id: TENANT_1.to_string(),
        incident_id: INCIDENT_1.to_string(),
        event: PostmortemDocumentEvent {
            kind: PostmortemDocumentEventKind::Update,
            update: STANDARD.encode([4]),
        },
        exclude_socket_id: None,
    })
    .await?;
    srv.apply_access_change(AccessChange::ProjectUsageChanged {
        project_id: TENANT_1.to_string(),
    })
    .await;
    assert_eq!(
        heard_until_quiet(&mut writer, 300).await,
        Vec::<String>::new()
    );
    assert_eq!(
        heard_until_quiet(&mut reader, 300).await,
        Vec::<String>::new()
    );
    assert_eq!(srv.rooms().sockets_in_room(&pm_room).len(), 2);
    cluster.abort();
    access.abort();
    handle.abort();
    Ok(())
}

#[tokio::test]
async fn access_changes_do_what_they_name_and_nothing_more(
) -> Result<(), Box<dyn std::error::Error>> {
    let provider = MockAuthProvider::new(Arc::new(SystemRealtimeClock));
    let srv = RealtimeServer::new(provider.clone());
    let (port, handle) = spawn_server(srv.clone()).await?;
    let (mut ws, sid) = usage_listener(port, &[TENANT_1]).await?;
    let room = project_usage_room_id(TENANT_1);
    // A usage change reads who the person is in the project, and keeps it.
    srv.apply_access_change(AccessChange::ProjectUsageChanged {
        project_id: TENANT_1.to_string(),
    })
    .await;
    assert_eq!(heard_until_quiet(&mut ws, 300).await.len(), 1);
    assert_eq!(srv.readers().len(), 1);
    srv.rooms().join("ghost", &room);

    // A permission change that names no one and no project forgets no one.
    srv.apply_access_change(AccessChange::PermissionsChanged {
        user_id: None,
        project_id: None,
    })
    .await;
    assert_eq!(srv.readers().len(), 1);

    // Session lengths that cannot be read leave every session as it is.
    provider
        .fail_next_session_lengths
        .store(true, Ordering::SeqCst);
    srv.apply_access_change(AccessChange::SessionLengthsChanged)
        .await;
    assert!(srv.sessions().get_active_session(&sid).is_some());

    // A recheck asks about connected sockets only: a member with no connection is left be.
    srv.apply_access_change(AccessChange::SignInRulesChanged {
        project_id: Some(TENANT_1.to_string()),
    })
    .await;
    assert!(srv.rooms().is_in_room("ghost", &room));
    assert_eq!(heard_until_quiet(&mut ws, 300).await, Vec::<String>::new());

    // Sessions ended by id end those sessions; the person's other access stays as it was.
    srv.apply_access_change(AccessChange::SessionsEnded {
        user_id: None,
        session_ids: Some(vec![SESSION_1.to_string()]),
    })
    .await;
    assert!(srv.sessions().has_ended(&sid));
    assert!(!srv.rooms().is_in_room(&sid, &room));
    assert_eq!(srv.readers().len(), 1);
    assert_eq!(
        heard_until_quiet(&mut ws, 300).await,
        vec![format!(
            "42[\"{}\",{{}}]",
            server_events::AUTHENTICATION_REQUIRED
        )]
    );
    handle.abort();
    Ok(())
}

#[tokio::test]
async fn a_request_to_stop_or_leave_that_names_no_room_leaves_none(
) -> Result<(), Box<dyn std::error::Error>> {
    let provider = MockAuthProvider::new(Arc::new(SystemRealtimeClock));
    let srv = RealtimeServer::new(provider);
    let (port, handle) = spawn_server(srv.clone()).await?;
    let (mut ws, sid) = usage_listener(port, &[TENANT_1]).await?;
    send_event(
        &mut ws,
        client_events::JOIN_POSTMORTEM_DOCUMENT,
        Some(9),
        json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": ""}),
    )
    .await?;
    assert!(recv_text(&mut ws).await?.contains("\"isJoined\":true"));
    let held = [
        project_usage_room_id(TENANT_1),
        postmortem_document_room_id(TENANT_1, INCIDENT_1),
    ];

    let bad_tenant = TENANT_1.replace('-', "");
    for (event, payload) in [
        (client_events::STOP_LISTEN_TO_MODEL_EVENT, json!({})),
        (
            client_events::STOP_LISTEN_TO_MODEL_EVENT,
            json!({"modelName": "Incident", "modelType": "Postgres", "eventType": "Create", "tenantId": bad_tenant}),
        ),
        (client_events::STOP_LISTEN_TO_PROJECT_USAGE, json!({})),
        (
            client_events::STOP_LISTEN_TO_PROJECT_USAGE,
            json!({ "tenantId": bad_tenant }),
        ),
        (client_events::LEAVE_POSTMORTEM_DOCUMENT, json!({})),
        (
            client_events::LEAVE_POSTMORTEM_DOCUMENT,
            json!({"tenantId": bad_tenant, "incidentId": INCIDENT_1}),
        ),
    ] {
        send_event(&mut ws, event, None, payload).await?;
    }
    // Still open, still in both rooms, and answered nothing.
    send_event(
        &mut ws,
        client_events::LISTEN_TO_PROJECT_USAGE,
        Some(10),
        json!({ "tenantId": TENANT_1 }),
    )
    .await?;
    assert_eq!(
        recv_text(&mut ws).await?,
        "4310[{\"outcome\":\"Joined\"}]".to_string()
    );
    for room in &held {
        assert!(srv.rooms().is_in_room(&sid, room), "{room}");
    }
    handle.abort();
    Ok(())
}

#[test]
fn a_session_of_no_connected_socket_is_asked_to_renew_once_with_no_one_to_tell() {
    let srv = RealtimeServer::new(MockAuthProvider::new(Arc::new(SystemRealtimeClock)));
    let now = SystemRealtimeClock.now_ms();
    srv.sessions().begin(
        "ghost",
        RealtimeSocketSession {
            user_id: USER_1.to_string(),
            is_master_admin: false,
            session_id: None,
            issued_at_ms: now,
            expires_at_ms: now + 30_000,
            session_facts: None,
        },
    );
    srv.tick_sessions();
    assert_eq!(srv.connected_socket_count(), 0);
    assert_eq!(srv.sessions().poll_due_events(), (Vec::new(), Vec::new()));
    assert!(srv.sessions().get_active_session("ghost").is_some());
}

/// What live updates hold and do is counted as Node's `RealtimeMetrics` and `RealtimeTransports`
/// counted it (the Monitor OneUptime page's live updates table): each connection by its
/// transport, each request to follow records by its outcome, each change queued and told, and,
/// each time the metrics are read, the pages connected, the scopes they follow and the changes
/// waiting. The counters are this process's, and nextest runs each test in a process of its own.
#[tokio::test]
async fn live_updates_count_their_connections_requests_and_changes(
) -> Result<(), Box<dyn std::error::Error>> {
    use ou_runtime::app_metrics::realtime as live_updates;

    let clock = Arc::new(ManualRealtimeClock::new(1_700_000_000_000));
    let provider = MockAuthProvider::new(clock.clone());
    let server = RealtimeServer::with_components(
        provider.clone(),
        RealtimeBus::in_memory(),
        Arc::new(RealtimeReaders::with_config(30_000, 100, clock.clone())),
        Arc::new(RealtimeSessions::with_config(
            60_000,
            3_600_000,
            100,
            clock.clone(),
        )),
        Arc::new(InMemoryPostmortemDocumentStore::default()),
    );
    let _listeners = server.start_cluster_listeners().await?;
    let (port, _handle) = spawn_server(server.clone()).await?;

    let mut ws = connect_ws(
        port,
        "EIO=4&transport=websocket",
        Some("user-token=tok-user-1"),
        None,
    )
    .await?;
    handshake_socketio_ws(&mut ws).await?;
    assert_eq!(
        live_updates::CONNECTION_COUNT.sum_of(&[("oneuptime.realtime.transport", "websocket")]),
        1.0
    );

    // A request to follow a table's creations, and one that names nothing to follow.
    let listen = |ack: u64, args: serde_json::Value| SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(ack),
        event: client_events::LISTEN_TO_MODEL_EVENT.to_string(),
        args: vec![args],
    };
    let follow = listen(
        1,
        json!({
            "modelName": "Incident",
            "modelType": "Postgres",
            "eventType": "Create",
            "tenantId": TENANT_1
        }),
    );
    ws.send(ClientWsMessage::Text(follow.encode_engine_frame().into()))
        .await?;
    assert_eq!(recv_text(&mut ws).await?, r#"431[{"outcome":"Joined"}]"#);
    ws.send(ClientWsMessage::Text(
        listen(2, json!({})).encode_engine_frame().into(),
    ))
    .await?;
    assert_eq!(
        recv_text(&mut ws).await?,
        r#"432[{"outcome":"InvalidRequest"}]"#
    );
    let joins =
        |outcome: &str| live_updates::JOIN_COUNT.sum_of(&[("oneuptime.realtime.outcome", outcome)]);
    assert_eq!(joins("Joined"), 1.0);
    assert_eq!(joins("InvalidRequest"), 1.0);

    // One page connected, following one scope, nothing waiting.
    let now = |metric: &'static ou_runtime::app_metrics::Metric| {
        metric
            .read_now()
            .first()
            .map(|(value, _)| *value)
            .unwrap_or(-1.0)
    };
    assert_eq!(now(&live_updates::CONNECTIONS_ACTIVE), 1.0);
    assert_eq!(now(&live_updates::ROOMS_ACTIVE), 1.0);
    assert_eq!(now(&live_updates::PENDING_EVENTS), 0.0);

    // A creation queued, and told to the page following it.
    server
        .emit_model_event(TENANT_1, "Incident", ModelEventType::Create, INCIDENT_1)
        .await;
    assert!(recv_text(&mut ws).await?.contains(INCIDENT_1));
    let events = |outcome: &str| {
        live_updates::EVENT_COUNT.sum_of(&[
            ("oneuptime.realtime.table", "Incident"),
            ("oneuptime.realtime.event_type", "Create"),
            ("oneuptime.realtime.outcome", outcome),
        ])
    };
    assert_eq!(events("enqueued"), 1.0);
    assert_eq!(events("delivered"), 1.0);
    assert_eq!(events("dropped"), 0.0);
    assert_eq!(now(&live_updates::PENDING_EVENTS), 0.0);
    Ok(())
}

/// A batcher counts what it queues and what it drops past its limit, and what it holds is part of
/// the changes waiting, until it is drained or dropped itself.
#[test]
fn a_batcher_counts_what_it_queues_drops_and_holds() {
    use ou_runtime::app_metrics::realtime as live_updates;

    let key = BatchKey {
        tenant_id: TENANT_1.to_string(),
        model_name: "Monitor".to_string(),
        event_type: ModelEventType::Delete,
        readers_before: None,
    };
    let batcher = ModelEventBatcher::with_limits(10, 2);
    assert!(batcher.enqueue(key.clone(), INCIDENT_1.to_string()));
    assert!(batcher.enqueue(key.clone(), INCIDENT_2.to_string()));
    assert!(!batcher.enqueue(key.clone(), USER_1.to_string()));
    let events = |outcome: &str| {
        live_updates::EVENT_COUNT.sum_of(&[
            ("oneuptime.realtime.table", "Monitor"),
            ("oneuptime.realtime.event_type", "Delete"),
            ("oneuptime.realtime.outcome", outcome),
        ])
    };
    assert_eq!(events("enqueued"), 2.0);
    assert_eq!(events("dropped"), 1.0);
    assert_eq!(waiting_events(), 2);
    assert_eq!(batcher.drain_next(&key).len(), 2);
    assert_eq!(waiting_events(), 0);

    assert!(batcher.enqueue(key, INCIDENT_1.to_string()));
    assert_eq!(waiting_events(), 1);
    drop(batcher);
    assert_eq!(waiting_events(), 0);
}

/// The scopes followed are a project's tables, whatever records or kinds of change their rooms
/// name; a project's usage is none.
#[test]
fn the_scopes_followed_are_a_projects_tables() {
    let rooms = ActiveRoomRegistry::new();
    rooms.join(
        "s1",
        &model_room_id(TENANT_1, "Incident", ModelEventType::Create),
    );
    rooms.join(
        "s2",
        &model_room_id(TENANT_1, "Incident", ModelEventType::Update),
    );
    rooms.join("s2", &record_room_id(TENANT_1, "Incident", INCIDENT_1));
    rooms.join(
        "s1",
        &model_room_id(TENANT_1, "Monitor", ModelEventType::Create),
    );
    rooms.join(
        "s1",
        &model_room_id(TENANT_2, "Incident", ModelEventType::Create),
    );
    rooms.join("s1", &project_usage_room_id(TENANT_1));
    assert_eq!(rooms.scope_count(), 3);
    assert_eq!(room_scope(&project_usage_room_id(TENANT_1)), None);
    assert_eq!(
        room_scope(&record_room_id(TENANT_1, "Incident", INCIDENT_1)).as_deref(),
        Some(format!("{TENANT_1}:Incident").as_str())
    );
    rooms.leave_all("s1");
    assert_eq!(rooms.scope_count(), 1);
}

/// An update that may take a record away from someone tells the pages of those who could read it
/// before the write as well as those who may read it after, so they drop it (Node's
/// `Realtime.snapshotReadAccess`, #15590): before the write the emitter asks every server, each
/// works out who among its own pages could read the record then and keeps it, and the write's
/// event carries the question. Nobody who could not read the record before hears of it; an update
/// that writes no column any read of the table is narrowed by asks nobody, and is counted.
#[tokio::test]
async fn an_update_that_takes_a_record_away_tells_the_page_that_could_read_it(
) -> Result<(), Box<dyn std::error::Error>> {
    use ou_db_pg::{RealtimeEvent, RealtimeEventEmitter};
    use ou_runtime::app_metrics::realtime as live_updates;

    let provider = MockAuthProvider::new(Arc::new(SystemRealtimeClock));
    let srv = RealtimeServer::new(provider.clone());
    let (cluster, access) = srv.start_cluster_listeners().await?;
    let (port, handle) = spawn_server(srv.clone()).await?;
    let emitter = RealtimeModelEventEmitter::new(srv.bus());
    let incidents = ou_db_pg::find_table("Incident").ok_or("no Incident table")?;
    let update_of = |record: &str| RealtimeEvent {
        table_name: "Incident".to_string(),
        event_type: "update".to_string(),
        record_id: record.to_string(),
        tenant_id: Some(TENANT_1.to_string()),
    };
    let rows = |record: &str| vec![(TENANT_1.to_string(), vec![record.to_string()])];
    let writing = |column: &str| vec![column.to_string()];

    // A person who reads the first incident alone, on a page following the project's incidents.
    let (mut page, sid) = connected(port, "user-token=tok-user-2").await?;
    send_event(
        &mut page,
        client_events::LISTEN_TO_MODEL_EVENT,
        Some(1),
        json!({
            "modelName": "Incident",
            "modelType": "Postgres",
            "eventType": "Update",
            "tenantId": TENANT_1,
        }),
    )
    .await?;
    assert!(recv_text(&mut page).await?.contains("Joined"));
    let model_room = model_room_id(TENANT_1, "Incident", ModelEventType::Update);
    until(|| srv.rooms().is_in_room(&sid, &model_room)).await?;

    // Made private: who could read it is asked before the write, and the write takes it away
    // from them.
    let decision = emitter
        .decide_before_update(incidents, &rows(INCIDENT_1), &writing("isPrivate"))
        .await;
    assert!(decision.is_some(), "someone could read it before the write");
    provider
        .allowed_records
        .lock()
        .insert(USER_2.to_string(), Some(HashSet::new()));
    emitter
        .emit_realtime_update(update_of(INCIDENT_1), decision)
        .await;
    let payload = format!("{{\"modelId\":\"{INCIDENT_1}\"}}");
    assert_eq!(
        heard_until_quiet(&mut page, 300).await,
        vec![format!("42[\"{model_room}\",{payload}]")]
    );
    // Told without the question, it reaches only those who may read it now: nobody here.
    emitter.emit_realtime(update_of(INCIDENT_1)).await;
    assert!(heard_until_quiet(&mut page, 300).await.is_empty());

    // Nobody could read the record before: nothing is decided.
    assert!(emitter
        .decide_before_update(incidents, &rows(INCIDENT_2), &writing("isPrivate"))
        .await
        .is_none());
    // A title takes a record away from nobody: nobody is asked.
    assert!(emitter
        .decide_before_update(incidents, &rows(INCIDENT_1), &writing("title"))
        .await
        .is_none());

    let incident_updates = [
        ("oneuptime.realtime.table", "Incident"),
        ("oneuptime.realtime.event_type", "Update"),
    ];
    let ended = |outcome: &'static str| {
        let mut attributes = incident_updates.to_vec();
        attributes.push(("oneuptime.realtime.outcome", outcome));
        live_updates::BEFORE_WRITE_DECISION_DURATION.count_of(&attributes)
    };
    assert_eq!(ended("someone_could_read"), 1);
    assert_eq!(ended("nobody_could_read"), 1);
    assert_eq!(
        live_updates::BEFORE_WRITE_DECISION_SKIPPED_COUNT.sum_of(&incident_updates),
        1.0
    );
    cluster.abort();
    access.abort();
    handle.abort();
    Ok(())
}
