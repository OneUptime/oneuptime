use super::*;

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

    // emit_model_events_batch exceeding MAX_WAITING_EVENTS caps gracefully
    let many_ids: Vec<String> = (0..(MAX_WAITING_EVENTS + 5))
        .map(|i| format!("00000000-0000-0000-0000-{i:012}"))
        .collect();
    srv.emit_model_events_batch(TENANT_1, "Incident", ModelEventType::Create, &many_ids)
        .await;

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

    // 7. Polling GET woken mid-poll by emit_project_usage_changed + POST error responses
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
        srv_emit.emit_project_usage_changed(TENANT_1).await;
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

    // 8. In-memory peer bus delivery (cluster + access-changes + receiver drop cleanup)
    let bus_a = RealtimeBus::in_memory();
    let bus_b = bus_a.peer_in_memory().ok_or("expected in-memory peer")?;
    assert!(
        RealtimeBus::with_pubsub(Arc::new(LocalCacheBackend::new(100)))
            .peer_in_memory()
            .is_none()
    );
    let mut b_cluster_rx = bus_b.subscribe_cluster().await?;
    let mut b_access_rx = bus_b.subscribe_access_changes().await?;
    bus_a
        .publish_cluster(&ClusterMessage::ProjectUsage {
            origin: bus_a.node_id().to_string(),
            tenant_id: TENANT_1.to_string(),
        })
        .await?;
    bus_a
        .publish_access_change(AccessChange::MasterApiKeyChanged)
        .await?;
    assert!(
        tokio::time::timeout(Duration::from_secs(1), b_cluster_rx.recv())
            .await?
            .is_some()
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), b_access_rx.recv()).await?,
        Some(AccessChange::MasterApiKeyChanged)
    );
    // Drop receivers and publish again so sender tasks cleanly observe receiver close & break
    drop(b_cluster_rx);
    drop(b_access_rx);
    bus_a
        .publish_cluster(&ClusterMessage::ProjectUsage {
            origin: bus_a.node_id().to_string(),
            tenant_id: TENANT_1.to_string(),
        })
        .await?;
    bus_a
        .publish_access_change(AccessChange::MasterApiKeyChanged)
        .await?;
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
    srv.emit_project_usage_changed(TENANT_1).await;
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
