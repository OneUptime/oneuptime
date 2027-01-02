use super::*;
use crate::transport::open_polling;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

#[tokio::test]
async fn realtime_comprehensive_branch_coverage_and_transport_paths(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. HandshakeCredentials parsing edge cases (empty values, non-Bearer, malformed x-sso-tokens)
    let mut hdrs = HeaderMap::new();
    hdrs.insert(
        http::header::COOKIE,
        HeaderValue::from_static("malformed; user-token=; sso-=\"x\"; sso-proj1=s1"),
    );
    hdrs.insert(
        http::header::AUTHORIZATION,
        HeaderValue::from_static("Basic dXNlcjpwYXNz"),
    );
    hdrs.insert(
        "x-sso-tokens",
        HeaderValue::from_static("badpair, =emptykey, emptyval=, p2=v2"),
    );
    let parsed_creds = HandshakeCredentials::from_headers(&hdrs);
    assert_eq!(parsed_creds.access_token(), None);
    assert_eq!(parsed_creds.sso_token_for("proj1"), Some("s1"));
    assert_eq!(parsed_creds.sso_token_for("p2"), None);

    // Bearer with whitespace-only token + JSON x-sso-tokens with blank entry
    let mut hdrs2 = HeaderMap::new();
    hdrs2.insert(
        http::header::AUTHORIZATION,
        HeaderValue::from_static("Bearer    "),
    );
    hdrs2.insert(
        "x-sso-tokens",
        HeaderValue::from_static(r#"{"": "v", "p3": "   ", "p4": "tok4"}"#),
    );
    let parsed_creds2 = HandshakeCredentials::from_headers(&hdrs2);
    assert_eq!(parsed_creds2.access_token(), None);
    assert_eq!(parsed_creds2.sso_token_for("p4"), Some("tok4"));
    // Handed on as sent, as Node hands it to decodeSsoSignIn: the provider refuses it.
    assert_eq!(parsed_creds2.sso_token_for("p3"), Some("   "));
    assert_eq!(parsed_creds2.sso_tokens.len(), 2);

    // 2. RealtimeAudience fail-closed when get_readable_ids fails after load_reader succeeds
    let clock = Arc::new(ManualRealtimeClock::new(1_700_000_000_000));
    let provider = MockAuthProvider::new(clock.clone());
    let readers = Arc::new(RealtimeReaders::with_config(30_000, 100, clock.clone()));
    let audience = RealtimeAudience::new();
    provider
        .fail_next_get_readable
        .store(true, Ordering::SeqCst);
    let res = audience
        .get_readable_ids(
            provider.clone(),
            readers.clone(),
            AudienceQuery {
                tenant_id: TENANT_1,
                model_name: "Incident",
                identities: &[RealtimeReaderIdentity {
                    user_id: USER_2.to_string(),
                    is_master_admin: false,
                }],
                model_ids: &[INCIDENT_1.to_string()],
                remember_as: None,
                include_deleted: false,
            },
        )
        .await;
    assert!(res.values().all(HashSet::is_empty));

    // 3. RealtimeSessions: ended LRU eviction, session_id match, get_active_session after end,
    // and apply_session_lengths skipping sockets without session_facts
    let small_sess = Arc::new(RealtimeSessions::with_config(
        60_000,
        3_600_000,
        2,
        clock.clone(),
    ));
    small_sess.begin(
        "s-nofacts",
        RealtimeSocketSession {
            user_id: USER_1.to_string(),
            is_master_admin: false,
            session_id: Some(SESSION_1.to_string()),
            issued_at_ms: clock.now_ms(),
            expires_at_ms: clock.now_ms() + 120_000,
            session_facts: None,
        },
    );
    assert!(small_sess
        .apply_session_lengths(Some(SessionLengths {
            standard: SessionLengthRule {
                length_ms: Some(1_000),
                idle_timeout_ms: None,
            },
            sso: SessionLengthRule::default(),
        }))
        .is_empty());
    // Trigger LRU eviction in ended (cap=2 -> insert 3 entries)
    assert_eq!(
        small_sess.end_where(None, &[SESSION_1.to_string()]),
        vec!["s-nofacts"]
    );
    assert!(small_sess.get_active_session("s-nofacts").is_none());
    assert!(small_sess.was_ended(USER_1, Some(SESSION_1), clock.now_ms() + 50_000));
    let _ = small_sess.end_where(Some("user-a"), &[]);
    let _ = small_sess.end_where(Some("user-b"), &[]);
    assert_eq!(small_sess.ended_count(), 2);

    // 4. RealtimeJoinAccess: session_lengths() clamps to past, session_lengths() Err -> Failed,
    // and was_ended rejects fresh socket with revoked session_id
    let join_acc = RealtimeJoinAccess::new(provider.clone(), small_sess.clone());
    let u1_creds = HandshakeCredentials {
        bearer_token: Some("tok-user-1".to_string()),
        ..HandshakeCredentials::default()
    };
    // session_lengths() Err -> JoinOutcome::Failed
    provider
        .fail_next_session_lengths
        .store(true, Ordering::SeqCst);
    assert_eq!(
        join_acc
            .authorize_join("fresh-1", &u1_creds, TENANT_1, None)
            .await,
        JoinOutcome::Failed
    );
    // session_lengths() clamps session into the past -> AuthenticationRequired
    *provider.session_lengths.lock() = Some(SessionLengths {
        standard: SessionLengthRule {
            length_ms: Some(1_000),
            idle_timeout_ms: None,
        },
        sso: SessionLengthRule::default(),
    });
    assert_eq!(
        join_acc
            .authorize_join("fresh-2", &u1_creds, TENANT_1, None)
            .await,
        JoinOutcome::AuthenticationRequired
    );
    *provider.session_lengths.lock() = None;
    // Record SESSION_1 as ended and verify fresh socket with tok-user-1 is rejected via was_ended
    let _ = small_sess.end_where(None, &[SESSION_1.to_string()]);
    assert_eq!(
        join_acc
            .authorize_join("fresh-3", &u1_creds, TENANT_1, None)
            .await,
        JoinOutcome::AuthenticationRequired
    );

    // 5. ActiveRoomRegistry edge branches (multi-socket rooms, unknown socket)
    let reg = ActiveRoomRegistry::new();
    let r1 = model_room_id(TENANT_1, "Incident", ModelEventType::Create);
    let r2 = model_room_id(TENANT_1, "Incident", ModelEventType::Update);
    reg.join("s1", &r1);
    reg.join("s1", &r2);
    reg.join("s2", &r1);
    // Leave r1 on s1 while s2 stays in r1 and s1 stays in r2
    reg.leave("s1", &r1);
    assert!(reg.is_in_room("s2", &r1));
    assert!(reg.is_in_room("s1", &r2));
    // leave_all on s1 leaves r2; leave_all on unknown socket returns empty
    reg.join("s2", &r2);
    assert_eq!(reg.leave_all("s1").len(), 1);
    assert!(reg.leave_all("unknown-sock").is_empty());
    assert!(reg.projects_of_socket("unknown-sock").is_empty());

    // 6. Server comprehensive paths: postmortem refusals, polling wake-on-event, POST errors,
    // WS binary/ping/pong/disconnect/unknown events, batch overflow cap, recheck Err & NotAuthorized
    let pm_store = Arc::new(FailingPostmortemStore {
        fail_open: AtomicBool::new(false),
    });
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
        pm_store.clone(),
    );
    let (port, handle) = spawn_server(srv.clone()).await?;

    let mut ws = connect_ws(
        port,
        "EIO=4&transport=websocket",
        Some("user-token=tok-user-1"),
        None,
    )
    .await?;
    let _ = handshake_socketio_ws(&mut ws).await?;

    // Send WS Ping (expect automatic RFC 6455 Pong), Pong, EnginePacket::Open, SocketPacket::Ack, unknown event
    ws.send(ClientWsMessage::Ping(vec![9].into())).await?;
    let pong = tokio::time::timeout(Duration::from_secs(2), ws.next()).await?;
    assert!(matches!(pong, Some(Ok(ClientWsMessage::Pong(_)))));
    ws.send(ClientWsMessage::Pong(vec![9].into())).await?;
    ws.send(ClientWsMessage::Text(
        "0{\"sid\":\"x\",\"upgrades\":[],\"pingInterval\":1,\"pingTimeout\":1,\"maxPayload\":1}"
            .into(),
    ))
    .await?;
    ws.send(ClientWsMessage::Text(
        SocketPacket::ack(1, json!({})).encode_engine_frame().into(),
    ))
    .await?;
    ws.send(ClientWsMessage::Text(
        SocketPacket::event("UnknownEvent", json!({}))
            .encode_engine_frame()
            .into(),
    ))
    .await?;

    // JoinPostmortemDocument: invalid UUID -> InvalidRequest
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(10),
            event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
            args: vec![json!({"tenantId": "bad", "incidentId": INCIDENT_1, "stateVector": ""})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("InvalidRequest"));

    // JoinPostmortemDocument: provider check_postmortem_access Err -> Failed
    provider.fail_next_pm_access.store(true, Ordering::SeqCst);
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(11),
            event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
            args: vec![json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": ""})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("Failed"));

    // JoinPostmortemDocument: PostmortemAccess::Denied -> NotAuthorized
    provider
        .postmortem_access
        .lock()
        .insert(USER_1.to_string(), PostmortemAccess::Denied);
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(12),
            event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
            args: vec![json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": ""})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("NotAuthorized"));

    // JoinPostmortemDocument: load_reader returns None -> NotAuthorized
    srv.readers().clear();
    provider.return_none_reader.store(true, Ordering::SeqCst);
    provider
        .postmortem_access
        .lock()
        .insert(USER_1.to_string(), PostmortemAccess::ReadWrite);
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(13),
            event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
            args: vec![json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": ""})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("NotAuthorized"));

    // JoinPostmortemDocument: authorize_join transient Err -> Failed
    provider.fail_next_auth.store(true, Ordering::SeqCst);
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(14),
            event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
            args: vec![json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": ""})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("Failed"));

    // PostmortemDocumentAwareness: invalid JSON, invalid UUID, unjoined room (all silently ignored)
    for bad_aw in [
        json!({"bad": true}),
        json!({"tenantId": "bad", "incidentId": INCIDENT_1, "update": "AA=="}),
        json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "update": "AA=="}),
    ] {
        ws.send(ClientWsMessage::Text(
            SocketPacket::event(client_events::POSTMORTEM_DOCUMENT_AWARENESS, bad_aw)
                .encode_engine_frame()
                .into(),
        ))
        .await?;
    }

    // Clear negative reader cache from ack 13, then join postmortem document (`fail_open = false`)
    srv.readers().clear();
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(15),
            event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
            args: vec![json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": ""})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("\"isJoined\":true"));

    // Update with invalid JSON & invalid UUID -> InvalidRequest
    for (ack, payload) in [
        (16, json!({"bad": 1})),
        (
            17,
            json!({"tenantId": "bad", "incidentId": INCIDENT_1, "update": "AA=="}),
        ),
    ] {
        ws.send(ClientWsMessage::Text(
            SocketPacket::Event {
                namespace: "/".to_string(),
                ack_id: Some(ack),
                event: client_events::POSTMORTEM_DOCUMENT_UPDATE.to_string(),
                args: vec![payload],
            }
            .encode_engine_frame()
            .into(),
        ))
        .await?;
        assert!(recv_text(&mut ws).await?.contains("InvalidRequest"));
    }

    // Update when check_postmortem_access returns Denied -> NotAuthorized
    provider
        .postmortem_access
        .lock()
        .insert(USER_1.to_string(), PostmortemAccess::Denied);
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(18),
            event: client_events::POSTMORTEM_DOCUMENT_UPDATE.to_string(),
            args: vec![json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "update": "AA=="})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("NotAuthorized"));

    // Update when check_postmortem_access errors -> Failed
    provider.fail_next_pm_access.store(true, Ordering::SeqCst);
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(19),
            event: client_events::POSTMORTEM_DOCUMENT_UPDATE.to_string(),
            args: vec![json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "update": "AA=="})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("Failed"));

    // Update when load_reader returns None -> NotAuthorized
    srv.readers().clear();
    provider.return_none_reader.store(true, Ordering::SeqCst);
    provider
        .postmortem_access
        .lock()
        .insert(USER_1.to_string(), PostmortemAccess::ReadWrite);
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(20),
            event: client_events::POSTMORTEM_DOCUMENT_UPDATE.to_string(),
            args: vec![json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "update": "AA=="})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("NotAuthorized"));

    // Clear negative reader cache from ack 20; update when store.apply_update fails -> TooLarge
    srv.readers().clear();
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(21),
            event: client_events::POSTMORTEM_DOCUMENT_UPDATE.to_string(),
            args: vec![json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "update": "AA=="})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("TooLarge"));

    // LeavePostmortemDocument & StopListenToProjectUsage
    ws.send(ClientWsMessage::Text(
        SocketPacket::event(
            client_events::LEAVE_POSTMORTEM_DOCUMENT,
            json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1}),
        )
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(22),
            event: client_events::LISTEN_TO_PROJECT_USAGE.to_string(),
            args: vec![json!({"tenantId": TENANT_1})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("Joined"));

    // Trigger recheck_project_access with transient Err (stays joined)
    provider.fail_next_auth.store(true, Ordering::SeqCst);
    srv.apply_access_change(AccessChange::SignInRulesChanged {
        project_id: Some(TENANT_1.to_string()),
    })
    .await;

    // StopListenToProjectUsage
    ws.send(ClientWsMessage::Text(
        SocketPacket::event(
            client_events::STOP_LISTEN_TO_PROJECT_USAGE,
            json!({"tenantId": TENANT_1}),
        )
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    tokio::time::sleep(Duration::from_millis(20)).await;

    // SocketPacket::Disconnect cleanly tears down the WS session
    ws.send(ClientWsMessage::Text(
        SocketPacket::Disconnect {
            namespace: "/".to_string(),
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    tokio::time::sleep(Duration::from_millis(20)).await;

    // 7. Polling GET woken mid-poll by a change of the usage + POST error responses
    let http_client = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{port}{REALTIME_SOCKET_PATH}");
    assert_eq!(
        http_client
            .post(format!("{base}?EIO=3&transport=polling&sid=x"))
            .body("2")
            .send()
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );

    let open_txt = http_client
        .get(format!("{base}?EIO=4&transport=polling"))
        .header("cookie", "user-token=tok-user-1")
        .send()
        .await?
        .text()
        .await?;
    let EnginePacket::Open(p_open) = EnginePacket::decode(&open_txt)? else {
        return Err("expected open".into());
    };
    let sid = p_open.sid;

    // An oversized POST -> 413, and the socket stays
    assert_eq!(
        http_client
            .post(format!("{base}?EIO=4&transport=polling&sid={sid}"))
            .body(vec![b'a'; DEFAULT_MAX_PAYLOAD_BYTES + 16])
            .send()
            .await?
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );

    // Connect namespace & join ProjectUsage over polling, drain ack, then start long-poll GET
    // while another task emits project usage mid-poll so notify wakes it with the real event!
    let connect_and_join = EnginePacket::encode_polling_batch(&[
        EnginePacket::Message(
            SocketPacket::Connect {
                namespace: "/".to_string(),
                data: None,
            }
            .encode(),
        ),
        EnginePacket::Message(
            SocketPacket::Event {
                namespace: "/".to_string(),
                ack_id: Some(1),
                event: client_events::LISTEN_TO_PROJECT_USAGE.to_string(),
                args: vec![json!({"tenantId": TENANT_1})],
            }
            .encode(),
        ),
    ]);
    assert_eq!(
        http_client
            .post(format!("{base}?EIO=4&transport=polling&sid={sid}"))
            .body(connect_and_join)
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    let _drained = http_client
        .get(format!("{base}?EIO=4&transport=polling&sid={sid}"))
        .send()
        .await?
        .text()
        .await?;

    let srv_emit = srv.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        srv_emit
            .apply_access_change(AccessChange::ProjectUsageChanged {
                project_id: TENANT_1.to_string(),
            })
            .await;
    });
    let woken_body = http_client
        .get(format!("{base}?EIO=4&transport=polling&sid={sid}"))
        .send()
        .await?
        .text()
        .await?;
    assert!(woken_body.contains(&project_usage_room_id(TENANT_1)));

    // Polling GET after session upgraded to WS returns Noop ("6")
    let mut upgraded_ws = connect_ws(
        port,
        &format!("EIO=4&transport=websocket&sid={sid}"),
        None,
        None,
    )
    .await?;
    upgrade(&mut upgraded_ws).await?;
    let post_upgrade_poll = http_client
        .get(format!("{base}?EIO=4&transport=polling&sid={sid}"))
        .send()
        .await?
        .text()
        .await?;
    assert_eq!(post_upgrade_poll, "6");
    let _ = upgraded_ws.close(None).await;

    // 8. What a peer on the same channels tells is heard, and a subscriber that is gone stops nobody
    let shared = Arc::new(LocalCacheBackend::new(100));
    let bus_a = RealtimeBus::with_pubsub(shared.clone());
    let bus_b = bus_a.peer();
    let mut b_cluster_rx = bus_b.subscribe_cluster().await?;
    let mut b_access_rx = bus_b.subscribe_access_changes().await?;
    let opened = ClusterMessage::PollingSessionOpened {
        origin: bus_a.node_id().to_string(),
        sid: "a-session".to_string(),
    };
    bus_a.publish_cluster(&opened).await?;
    announce_access_change(shared.as_ref(), AccessChange::MasterApiKeyChanged).await?;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), b_cluster_rx.recv()).await?,
        Some(opened.clone())
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), b_access_rx.recv()).await?,
        Some(AccessChange::MasterApiKeyChanged)
    );
    drop(b_cluster_rx);
    drop(b_access_rx);
    bus_a.publish_cluster(&opened).await?;
    announce_access_change(shared.as_ref(), AccessChange::MasterApiKeyChanged).await?;
    tokio::time::sleep(Duration::from_millis(20)).await;

    // 9. Polling upgrade with buffered packets AND in-flight polling GET released on upgrade
    let open2 = http_client
        .get(format!("{base}?EIO=4&transport=polling"))
        .header("cookie", "user-token=tok-user-1")
        .send()
        .await?
        .text()
        .await?;
    let EnginePacket::Open(p_open2) = EnginePacket::decode(&open2)? else {
        return Err("expected open2".into());
    };
    let sid2 = p_open2.sid;
    // A long-poll GET in flight while sid2's upgrade is probed is let go with a Noop ("6")
    let poll_url = format!("{base}?EIO=4&transport=polling&sid={sid2}");
    let poll_fut = http_client.get(poll_url).send();
    let up_fut = async {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let mut ws = connect_ws(
            port,
            &format!("EIO=4&transport=websocket&sid={sid2}"),
            None,
            None,
        )
        .await?;
        ws.send(ClientWsMessage::Text("2probe".into())).await?;
        assert_eq!(recv_text(&mut ws).await?, "3probe");
        Ok::<_, Box<dyn std::error::Error>>(ws)
    };
    let (poll_resp, up_ws_res) = tokio::join!(poll_fut, up_fut);
    assert_eq!(poll_resp?.text().await?, "6");
    let mut up_ws = up_ws_res?;
    // Queue buffered packet on a fresh polling sid, then upgrade so pending packets drain onto WS
    let open3 = http_client
        .get(format!("{base}?EIO=4&transport=polling"))
        .header("cookie", "user-token=tok-user-1")
        .send()
        .await?
        .text()
        .await?;
    let EnginePacket::Open(p_open3) = EnginePacket::decode(&open3)? else {
        return Err("expected open3".into());
    };
    let sid3 = p_open3.sid;
    // Its namespace answer waits in the polling queue.
    assert_eq!(
        http_client
            .post(format!("{base}?EIO=4&transport=polling&sid={sid3}"))
            .body("40")
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    let mut up_ws3 = connect_ws(
        port,
        &format!("EIO=4&transport=websocket&sid={sid3}"),
        None,
        None,
    )
    .await?;
    upgrade(&mut up_ws3).await?;
    assert_eq!(
        recv_text(&mut up_ws3).await?,
        format!("40{{\"sid\":\"{sid3}\"}}")
    );
    // A session upgraded already is upgraded no more.
    assert!(connect_ws(
        port,
        &format!("EIO=4&transport=websocket&sid={sid3}"),
        None,
        None,
    )
    .await
    .is_err());
    let _ = up_ws.close(None).await;
    let _ = up_ws3.close(None).await;

    // 10. ListenToModelEvent SsoRequired + expired-session delivery skipping (model, usage, postmortem)
    let mut ws_exp = connect_ws(
        port,
        "EIO=4&transport=websocket",
        Some("user-token=tok-user-1"),
        None,
    )
    .await?;
    let _ = handshake_socketio_ws(&mut ws_exp).await?;
    // SsoRequired on ListenToModelEvent
    provider
        .sso_required_projects
        .lock()
        .insert(TENANT_1.to_string());
    ws_exp
        .send(ClientWsMessage::Text(
            SocketPacket::Event {
                namespace: "/".to_string(),
                ack_id: Some(30),
                event: client_events::LISTEN_TO_MODEL_EVENT.to_string(),
                args: vec![json!({
                    "modelName": "Incident",
                    "modelType": "Postgres",
                    "eventType": "Create",
                    "tenantId": TENANT_1
                })],
            }
            .encode_engine_frame()
            .into(),
        ))
        .await?;
    assert!(recv_text(&mut ws_exp)
        .await?
        .contains(server_events::SSO_AUTHORIZATION_REQUIRED));
    assert!(recv_text(&mut ws_exp).await?.contains("SsoRequired"));
    provider.sso_required_projects.lock().clear();

    // Join model room, project usage room, and postmortem room, then advance clock past expiry
    // (without calling tick_sessions) so delivery & update paths exercise expired-session guards!
    for (ack, evt, args) in [
        (
            31,
            client_events::LISTEN_TO_MODEL_EVENT,
            json!({"modelName": "Incident", "modelType": "Postgres", "eventType": "Create", "tenantId": TENANT_1}),
        ),
        (
            32,
            client_events::LISTEN_TO_PROJECT_USAGE,
            json!({"tenantId": TENANT_1}),
        ),
        (
            33,
            client_events::JOIN_POSTMORTEM_DOCUMENT,
            json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": ""}),
        ),
    ] {
        ws_exp
            .send(ClientWsMessage::Text(
                SocketPacket::Event {
                    namespace: "/".to_string(),
                    ack_id: Some(ack),
                    event: evt.to_string(),
                    args: vec![args],
                }
                .encode_engine_frame()
                .into(),
            ))
            .await?;
        let _ = recv_text(&mut ws_exp).await?;
    }
    clock.advance_ms(300_000);
    // Deliveries skip expired session without panicking or leaking events
    srv.emit_model_event(TENANT_1, "Incident", ModelEventType::Create, INCIDENT_1)
        .await;
    srv.apply_access_change(AccessChange::ProjectUsageChanged {
        project_id: TENANT_1.to_string(),
    })
    .await;
    // Update on expired session returns AuthenticationRequired
    ws_exp
        .send(ClientWsMessage::Text(
            SocketPacket::Event {
                namespace: "/".to_string(),
                ack_id: Some(34),
                event: client_events::POSTMORTEM_DOCUMENT_UPDATE.to_string(),
                args: vec![
                    json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "update": "AA=="}),
                ],
            }
            .encode_engine_frame()
            .into(),
        ))
        .await?;
    assert!(recv_text(&mut ws_exp)
        .await?
        .contains("AuthenticationRequired"));
    let _ = ws_exp.close(None).await;

    handle.abort();
    Ok(())
}

/// Sends a minimal HTTP/1.1 request over loopback TCP (`Connection: close`) and returns
/// `(status_code, body)` without instantiating raw `reqwest::Client::new()`.
async fn raw_loopback_http(
    port: u16,
    method: &str,
    path_and_query: &str,
    cookie: Option<&str>,
    body: &[u8],
) -> Result<(u16, String), Box<dyn std::error::Error>> {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    let mut header = format!(
        "{method} {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(cookie) = cookie {
        header.push_str(&format!("Cookie: {cookie}\r\n"));
    }
    header.push_str("\r\n");
    stream.write_all(header.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await?;
    let raw = String::from_utf8_lossy(&response).into_owned();
    let (head, resp_body) = raw
        .split_once("\r\n\r\n")
        .ok_or("malformed HTTP response from realtime server")?;
    let status_code: u16 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .ok_or("missing HTTP status code")?
        .parse()?;
    Ok((status_code, resp_body.to_string()))
}

#[tokio::test]
async fn polling_accepts_large_postmortem_update_and_ws_rejects_oversized_frame(
) -> Result<(), Box<dyn std::error::Error>> {
    let clock = Arc::new(SystemRealtimeClock);
    let provider = MockAuthProvider::new(clock);
    let server = RealtimeServerBuilder::new(
        provider.clone(),
        Arc::new(InMemoryPostmortemDocumentStore::default()),
        RealtimeBus::in_memory(),
    )
    .build();
    let (port, handle) = spawn_server(server.clone()).await?;

    // 1. Long-polling OPEN advertises 6 MiB payload limit aligned with 4 MiB Yjs updates.
    let (status, open_txt) = raw_loopback_http(
        port,
        "GET",
        &format!("{REALTIME_SOCKET_PATH}?EIO=4&transport=polling"),
        Some("user-token=tok-user-1"),
        b"",
    )
    .await?;
    assert_eq!(status, 200);
    let EnginePacket::Open(open) = EnginePacket::decode(&open_txt)? else {
        return Err(format!("expected Engine Open, got {open_txt}").into());
    };
    assert_eq!(open.max_payload, DEFAULT_MAX_PAYLOAD_BYTES);
    assert!(open.max_payload >= 6 * 1024 * 1024);
    let sid = open.sid;

    // Connect namespace & join postmortem document over polling.
    let join_batch = EnginePacket::encode_polling_batch(&[
        EnginePacket::Message(
            SocketPacket::Connect {
                namespace: "/".to_string(),
                data: None,
            }
            .encode(),
        ),
        EnginePacket::Message(
            SocketPacket::Event {
                namespace: "/".to_string(),
                ack_id: Some(1),
                event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
                args: vec![json!({
                    "tenantId": TENANT_1,
                    "incidentId": INCIDENT_1,
                    "stateVector": ""
                })],
            }
            .encode(),
        ),
    ]);
    let (status, _) = raw_loopback_http(
        port,
        "POST",
        &format!("{REALTIME_SOCKET_PATH}?EIO=4&transport=polling&sid={sid}"),
        None,
        join_batch.as_bytes(),
    )
    .await?;
    assert_eq!(status, 200);
    let (status, join_ack) = raw_loopback_http(
        port,
        "GET",
        &format!("{REALTIME_SOCKET_PATH}?EIO=4&transport=polling&sid={sid}"),
        None,
        b"",
    )
    .await?;
    assert_eq!(status, 200);
    assert!(join_ack.contains("\"isJoined\":true"), "{join_ack}");

    // 2. Post a legitimate >1.5 MiB base64 Yjs postmortem update (exceeded old 1 MiB cap!).
    let large_update = yjs_edit(&"x".repeat(1_200_000));
    assert!(large_update.len() > 1_500_000);
    let update_frame = EnginePacket::Message(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(2),
            event: client_events::POSTMORTEM_DOCUMENT_UPDATE.to_string(),
            args: vec![json!({
                "tenantId": TENANT_1,
                "incidentId": INCIDENT_1,
                "update": large_update
            })],
        }
        .encode(),
    )
    .encode();
    let (status, _) = raw_loopback_http(
        port,
        "POST",
        &format!("{REALTIME_SOCKET_PATH}?EIO=4&transport=polling&sid={sid}"),
        None,
        update_frame.as_bytes(),
    )
    .await?;
    assert_eq!(
        status, 200,
        "1.6 MiB base64 Yjs update must not be rejected with 413"
    );
    let (status, update_ack) = raw_loopback_http(
        port,
        "GET",
        &format!("{REALTIME_SOCKET_PATH}?EIO=4&transport=polling&sid={sid}"),
        None,
        b"",
    )
    .await?;
    assert_eq!(status, 200);
    assert!(update_ack.contains("\"isSaved\":true"), "{update_ack}");

    // 3. Payloads strictly exceeding DEFAULT_MAX_PAYLOAD_BYTES are rejected with 413.
    let too_big = vec![b'a'; DEFAULT_MAX_PAYLOAD_BYTES + 32];
    let (status, _) = raw_loopback_http(
        port,
        "POST",
        &format!("{REALTIME_SOCKET_PATH}?EIO=4&transport=polling&sid={sid}"),
        None,
        &too_big,
    )
    .await?;
    assert_eq!(status, 413);

    // 4. WebSocket frames exceeding max_payload_bytes are rejected by axum/tungstenite.
    let capped_server = RealtimeServerBuilder::new(
        provider,
        Arc::new(InMemoryPostmortemDocumentStore::default()),
        RealtimeBus::in_memory(),
    )
    .socket_limits(SocketLimits {
        max_payload_bytes: 4_096,
        ..SocketLimits::default()
    })
    .build();
    let (capped_port, capped_handle) = spawn_server(capped_server.clone()).await?;
    let mut ws = connect_ws(
        capped_port,
        "EIO=4&transport=websocket",
        Some("user-token=tok-user-1"),
        None,
    )
    .await?;
    let _ws_sid = handshake_socketio_ws(&mut ws).await?;
    assert_eq!(capped_server.connected_socket_count(), 1);
    let oversized_ws = format!("42[\"noop\",\"{}\"]", "a".repeat(8_192));
    let _ = ws.send(ClientWsMessage::Text(oversized_ws.into())).await;
    // Server must close/drop the WebSocket rather than accept the oversized frame.
    let closed_or_err = tokio::time::timeout(Duration::from_secs(2), ws.next()).await?;
    assert!(
        matches!(
            closed_or_err,
            None | Some(Err(_)) | Some(Ok(ClientWsMessage::Close(_)))
        ),
        "expected WebSocket close/error on oversized frame, got {closed_or_err:?}"
    );
    until(|| capped_server.connected_socket_count() == 0).await?;

    // 5. Nor does a frame within max_payload_bytes reach a room with more JSON values than a
    //    packet holds: nobody need be signed in to send one, and it takes a hundred times its size
    //    to read.
    let mut ws = connect_ws(port, "EIO=4&transport=websocket", None, None).await?;
    let _ws_sid = handshake_socketio_ws(&mut ws).await?;
    let connected = server.connected_socket_count();
    let many_values = format!("42[\"noop\"{}]", ",[0]".repeat(MAX_PACKET_JSON_VALUES));
    ws.send(ClientWsMessage::Text(many_values.into())).await?;
    until(|| server.connected_socket_count() < connected).await?;

    capped_handle.abort();
    handle.abort();
    Ok(())
}

/// A session in no room is closed once so many newer ones were opened. One in a room stays.
#[tokio::test]
async fn a_session_in_no_room_makes_way_for_newer_ones() -> Result<(), Box<dyn std::error::Error>> {
    let server = RealtimeServerBuilder::new(
        MockAuthProvider::new(Arc::new(SystemRealtimeClock)),
        Arc::new(InMemoryPostmortemDocumentStore::default()),
        RealtimeBus::in_memory(),
    )
    .socket_limits(SocketLimits {
        max_sessions_without_room: 2,
        ..SocketLimits::default()
    })
    .build();
    let (port, handle) = spawn_server(server.clone()).await?;
    let mut ws = connect_ws(
        port,
        "EIO=4&transport=websocket",
        Some("user-token=tok-user-1"),
        None,
    )
    .await?;
    let in_a_room = handshake_socketio_ws(&mut ws).await?;
    let join = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(1),
        event: client_events::LISTEN_TO_MODEL_EVENT.to_string(),
        args: vec![json!({
            "modelName": "Incident",
            "modelType": "Postgres",
            "eventType": "Create",
            "tenantId": TENANT_1
        })],
    };
    ws.send(ClientWsMessage::Text(join.encode_engine_frame().into()))
        .await?;
    assert!(recv_text(&mut ws).await?.contains("\"Joined\""));

    let http = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{port}{REALTIME_SOCKET_PATH}");
    let mut opened = Vec::new();
    for _ in 0..3 {
        opened.push(open_polling(&http, &base).await?);
    }
    assert_eq!(server.connected_socket_count(), 3);
    assert_eq!(server.rooms().socket_room_count(&in_a_room), 1);
    // Its page is told that the session is unknown, and connects again.
    let poll = format!("{base}?EIO=4&transport=polling&sid={}", opened[0]);
    assert_eq!(http.get(poll).send().await?.status(), 400);
    handle.abort();
    Ok(())
}

#[tokio::test]
async fn per_socket_room_cap_and_outbound_queue_overflow_protect_server(
) -> Result<(), Box<dyn std::error::Error>> {
    let clock = Arc::new(SystemRealtimeClock);
    let provider = MockAuthProvider::new(clock);
    let server = RealtimeServerBuilder::new(
        provider,
        Arc::new(InMemoryPostmortemDocumentStore::default()),
        RealtimeBus::in_memory(),
    )
    .socket_limits(SocketLimits {
        max_payload_bytes: DEFAULT_MAX_PAYLOAD_BYTES,
        max_outbound_queue_len: 4,
        max_rooms_per_socket: 2,
        ..SocketLimits::default()
    })
    .build();
    let (port, handle) = spawn_server(server.clone()).await?;

    // 1. Per-socket room cap: allow 2 distinct rooms, allow idempotent re-join, refuse 3rd.
    let mut ws = connect_ws(
        port,
        "EIO=4&transport=websocket",
        Some("user-token=tok-user-1"),
        None,
    )
    .await?;
    let ws_sid = handshake_socketio_ws(&mut ws).await?;

    let send_join = |ack: u64, model: &str| {
        ClientWsMessage::Text(
            SocketPacket::Event {
                namespace: "/".to_string(),
                ack_id: Some(ack),
                event: client_events::LISTEN_TO_MODEL_EVENT.to_string(),
                args: vec![json!({
                    "modelName": model,
                    "modelType": "Postgres",
                    "eventType": "Create",
                    "tenantId": TENANT_1
                })],
            }
            .encode_engine_frame()
            .into(),
        )
    };

    ws.send(send_join(1, "Incident")).await?;
    assert!(recv_text(&mut ws).await?.contains("\"Joined\""));
    ws.send(send_join(2, "Alert")).await?;
    assert!(recv_text(&mut ws).await?.contains("\"Joined\""));
    assert_eq!(server.rooms().socket_room_count(&ws_sid), 2);

    // Re-joining an already-joined room remains idempotent even at the cap.
    ws.send(send_join(3, "Incident")).await?;
    assert!(recv_text(&mut ws).await?.contains("\"Joined\""));
    assert_eq!(server.rooms().socket_room_count(&ws_sid), 2);

    // 3rd distinct model room, project usage room, and postmortem room are all refused.
    ws.send(send_join(4, "Monitor")).await?;
    assert!(recv_text(&mut ws).await?.contains("\"Failed\""));

    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(5),
            event: client_events::LISTEN_TO_PROJECT_USAGE.to_string(),
            args: vec![json!({ "tenantId": TENANT_1 })],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("\"Failed\""));

    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(6),
            event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
            args: vec![json!({
                "tenantId": TENANT_1,
                "incidentId": INCIDENT_1,
                "stateVector": ""
            })],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    let pm_ack = recv_text(&mut ws).await?;
    assert!(pm_ack.contains("\"isJoined\":false"), "{pm_ack}");
    assert!(pm_ack.contains("\"Failed\""), "{pm_ack}");
    assert_eq!(server.rooms().socket_room_count(&ws_sid), 2);

    // Leaving one room frees a slot for a new room.
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: None,
            event: client_events::STOP_LISTEN_TO_MODEL_EVENT.to_string(),
            args: vec![json!({
                "modelName": "Alert",
                "modelType": "Postgres",
                "eventType": "Create",
                "tenantId": TENANT_1
            })],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    until(|| server.rooms().socket_room_count(&ws_sid) == 1).await?;
    ws.send(send_join(7, "Monitor")).await?;
    assert!(recv_text(&mut ws).await?.contains("\"Joined\""));
    assert_eq!(server.rooms().socket_room_count(&ws_sid), 2);
    let _ = ws.close(None).await;
    until(|| server.connected_socket_count() == 0).await?;

    // 2. Stalled polling socket whose outbound queue overflows is closed and evicted.
    let (status, open_txt) = raw_loopback_http(
        port,
        "GET",
        &format!("{REALTIME_SOCKET_PATH}?EIO=4&transport=polling"),
        Some("user-token=tok-user-1"),
        b"",
    )
    .await?;
    assert_eq!(status, 200);
    let EnginePacket::Open(open) = EnginePacket::decode(&open_txt)? else {
        return Err(format!("expected Engine Open, got {open_txt}").into());
    };
    let poll_sid = open.sid;
    let connect_and_join = EnginePacket::encode_polling_batch(&[
        EnginePacket::Message(
            SocketPacket::Connect {
                namespace: "/".to_string(),
                data: None,
            }
            .encode(),
        ),
        EnginePacket::Message(
            SocketPacket::Event {
                namespace: "/".to_string(),
                ack_id: Some(1),
                event: client_events::LISTEN_TO_PROJECT_USAGE.to_string(),
                args: vec![json!({ "tenantId": TENANT_1 })],
            }
            .encode(),
        ),
    ]);
    let (status, _) = raw_loopback_http(
        port,
        "POST",
        &format!("{REALTIME_SOCKET_PATH}?EIO=4&transport=polling&sid={poll_sid}"),
        None,
        connect_and_join.as_bytes(),
    )
    .await?;
    assert_eq!(status, 200);
    // Drain initial connect + join ack so queue starts at 0.
    let (status, _) = raw_loopback_http(
        port,
        "GET",
        &format!("{REALTIME_SOCKET_PATH}?EIO=4&transport=polling&sid={poll_sid}"),
        None,
        b"",
    )
    .await?;
    assert_eq!(status, 200);
    assert_eq!(server.connected_socket_count(), 1);

    // Emit more events than max_outbound_queue_len (4) while the polling client never polls.
    for _ in 0..6 {
        server
            .apply_access_change(AccessChange::ProjectUsageChanged {
                project_id: TENANT_1.to_string(),
            })
            .await;
    }

    // The stalled socket must be closed and evicted from sockets & rooms automatically.
    until(|| server.connected_socket_count() == 0).await?;
    assert_eq!(server.rooms().socket_room_count(&poll_sid), 0);

    // Subsequent poll for the evicted session receives 400 Session ID unknown.
    let (status, body) = raw_loopback_http(
        port,
        "GET",
        &format!("{REALTIME_SOCKET_PATH}?EIO=4&transport=polling&sid={poll_sid}"),
        None,
        b"",
    )
    .await?;
    assert_eq!(status, 400);
    assert_eq!(body, "Session ID unknown");

    handle.abort();
    Ok(())
}
