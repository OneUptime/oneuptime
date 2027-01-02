use super::*;

// ============================================================================
// 3. Live Socket.IO v4 WebSocket Multi-Replica HA + Eviction + Postmortem Tests
// ============================================================================

#[tokio::test]
async fn live_multi_replica_socketio_rooms_postmortem_session_expiring_and_evictions(
) -> Result<(), Box<dyn std::error::Error>> {
    let clock = Arc::new(ManualRealtimeClock::new(1_700_000_000_000));
    let provider = MockAuthProvider::new(clock.clone());
    let shared_pubsub = Arc::new(LocalCacheBackend::new(1000));

    let bus1 = RealtimeBus::with_pubsub(shared_pubsub.clone());
    let bus2 = RealtimeBus::with_pubsub(shared_pubsub.clone());
    assert!(format!("{bus1:?}").contains(bus1.node_id()));

    let srv1 = RealtimeServer::with_components(
        provider.clone(),
        bus1,
        Arc::new(RealtimeReaders::with_config(30_000, 100, clock.clone())),
        Arc::new(RealtimeSessions::with_config(
            60_000,
            3_600_000,
            100,
            clock.clone(),
        )),
        Arc::new(InMemoryPostmortemDocumentStore::default()),
    );
    let srv2 = RealtimeServer::with_components(
        provider.clone(),
        bus2,
        Arc::new(RealtimeReaders::with_config(30_000, 100, clock.clone())),
        Arc::new(RealtimeSessions::with_config(
            60_000,
            3_600_000,
            100,
            clock.clone(),
        )),
        Arc::new(InMemoryPostmortemDocumentStore::default()),
    );

    let (c1, a1) = srv1.start_cluster_listeners().await?;
    let (c2, a2) = srv2.start_cluster_listeners().await?;
    let (port1, h1) = spawn_server(srv1.clone()).await?;
    let (port2, h2) = spawn_server(srv2.clone()).await?;

    // Connect Client 1 (USER_1) to Replica 1, Client 2 (USER_2, only reads INCIDENT_1) to Replica 2,
    // and Client 3 (ADMIN_USER) to Replica 2.
    let mut ws1 = connect_ws(
        port1,
        "EIO=4&transport=websocket",
        Some("user-token=tok-user-1"),
        None,
    )
    .await?;
    let _sid1 = handshake_socketio_ws(&mut ws1).await?;

    let mut ws2 = connect_ws(
        port2,
        "EIO=4&transport=websocket",
        None,
        Some("Bearer tok-user-2"),
    )
    .await?;
    let _sid2 = handshake_socketio_ws(&mut ws2).await?;

    let mut ws_admin = connect_ws(
        port2,
        "EIO=4&transport=websocket",
        Some("user-token=tok-admin"),
        None,
    )
    .await?;
    let _sid_admin = handshake_socketio_ws(&mut ws_admin).await?;

    // Unknown namespace error check
    ws1.send(ClientWsMessage::Text("40/invalid-nsp".into()))
        .await?;
    let bad_nsp = recv_text(&mut ws1).await?;
    assert!(bad_nsp.starts_with("44/invalid-nsp,"));

    // All three clients join Incident-Create room on their respective replicas
    let listen_incident = json!({
        "modelName": "Incident",
        "modelType": "Postgres",
        "eventType": "Create",
        "tenantId": TENANT_1
    });
    for ws in [&mut ws1, &mut ws2, &mut ws_admin] {
        let pkt = SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(1),
            event: client_events::LISTEN_TO_MODEL_EVENT.to_string(),
            args: vec![listen_incident.clone()],
        };
        ws.send(ClientWsMessage::Text(pkt.encode_engine_frame().into()))
            .await?;
        let ack = recv_text(ws).await?;
        assert_eq!(ack, r#"431[{"outcome":"Joined"}]"#);
    }

    // Client 1 also joins single-record room for INCIDENT_2 and ProjectUsage room
    let listen_rec = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(2),
        event: client_events::LISTEN_TO_MODEL_EVENT.to_string(),
        args: vec![json!({
            "modelName": "Incident",
            "modelType": "Postgres",
            "eventType": "Update",
            "tenantId": TENANT_1,
            "modelId": INCIDENT_2
        })],
    };
    ws1.send(ClientWsMessage::Text(
        listen_rec.encode_engine_frame().into(),
    ))
    .await?;
    assert_eq!(recv_text(&mut ws1).await?, r#"432[{"outcome":"Joined"}]"#);

    let listen_usage = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(3),
        event: client_events::LISTEN_TO_PROJECT_USAGE.to_string(),
        args: vec![json!({ "tenantId": TENANT_1 })],
    };
    ws1.send(ClientWsMessage::Text(
        listen_usage.encode_engine_frame().into(),
    ))
    .await?;
    assert_eq!(recv_text(&mut ws1).await?, r#"433[{"outcome":"Joined"}]"#);

    // Emit INCIDENT_1 on Replica 1 -> delivered to ws1 (Replica 1) AND ws2 + ws_admin (Replica 2 via HA pub/sub)!
    srv1.emit_model_event(TENANT_1, "Incident", ModelEventType::Create, INCIDENT_1)
        .await;
    let expected_room = model_room_id(TENANT_1, "Incident", ModelEventType::Create);
    for ws in [&mut ws1, &mut ws2, &mut ws_admin] {
        let raw = recv_text(ws).await?;
        let EnginePacket::Message(sio_raw) = EnginePacket::decode(&raw)? else {
            return Err("expected message".into());
        };
        let SocketPacket::Event { event, args, .. } = SocketPacket::decode(&sio_raw)? else {
            return Err("expected event".into());
        };
        assert_eq!(event, expected_room);
        assert_eq!(args[0], json!({ "modelId": INCIDENT_1 }));
    }

    // Emit INCIDENT_2 on Replica 1 -> ws1 receives BOTH model room AND record room; ws2 cannot read INCIDENT_2!
    srv1.emit_model_event(TENANT_1, "Incident", ModelEventType::Create, INCIDENT_2)
        .await;
    let mut ws1_events = HashSet::new();
    for _ in 0..2 {
        let raw = recv_text(&mut ws1).await?;
        let EnginePacket::Message(sio_raw) = EnginePacket::decode(&raw)? else {
            return Err("expected msg".into());
        };
        let SocketPacket::Event { event, args, .. } = SocketPacket::decode(&sio_raw)? else {
            return Err("expected evt".into());
        };
        assert_eq!(args[0], json!({ "modelId": INCIDENT_2 }));
        ws1_events.insert(event);
    }
    assert!(ws1_events.contains(&expected_room));
    assert!(ws1_events.contains(&record_room_id(TENANT_1, "Incident", INCIDENT_2)));
    // ws_admin also receives INCIDENT_2 on Replica 2
    let admin_inc2 = recv_text(&mut ws_admin).await?;
    assert!(admin_inc2.contains(INCIDENT_2));

    // A write tells every server that the project's usage changed: ws1 receives `{}` on
    // `{tenantId}-ProjectUsage`
    announce_access_change(
        shared_pubsub.as_ref(),
        AccessChange::ProjectUsageChanged {
            project_id: TENANT_1.to_string(),
        },
    )
    .await?;
    let usage_raw = recv_text(&mut ws1).await?;
    assert!(usage_raw.contains(&project_usage_room_id(TENANT_1)));

    // Postmortem collaboration across Replica 1 (ws1, ReadWrite) and Replica 2 (ws2, ReadOnly)
    let join_pm = |ack: u64| SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(ack),
        event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
        args: vec![json!({
            "tenantId": TENANT_1,
            "incidentId": INCIDENT_1,
            "stateVector": ""
        })],
    };
    ws1.send(ClientWsMessage::Text(
        join_pm(10).encode_engine_frame().into(),
    ))
    .await?;
    let pm_ack1 = recv_text(&mut ws1).await?;
    assert!(pm_ack1.contains(r#""isJoined":true"#) && pm_ack1.contains(r#""canEdit":true"#));

    ws2.send(ClientWsMessage::Text(
        join_pm(11).encode_engine_frame().into(),
    ))
    .await?;
    let pm_ack2 = recv_text(&mut ws2).await?;
    assert!(pm_ack2.contains(r#""isJoined":true"#) && pm_ack2.contains(r#""canEdit":false"#));

    // ws2 (ReadOnly) tries to edit -> refused with ReadOnly
    let bad_edit = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(12),
        event: client_events::POSTMORTEM_DOCUMENT_UPDATE.to_string(),
        args: vec![json!({
            "tenantId": TENANT_1,
            "incidentId": INCIDENT_1,
            "update": yjs_edit("edit")
        })],
    };
    ws2.send(ClientWsMessage::Text(bad_edit.encode_engine_frame().into()))
        .await?;
    let pm_ro = recv_text(&mut ws2).await?;
    assert!(pm_ro.contains(r#""refusal":"ReadOnly""#));

    // ws1 (ReadWrite) sends edit -> ack isSaved:true, and ws2 on Replica 2 receives Update event!
    let good_edit = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(13),
        event: client_events::POSTMORTEM_DOCUMENT_UPDATE.to_string(),
        args: vec![json!({
            "tenantId": TENANT_1,
            "incidentId": INCIDENT_1,
            "update": yjs_edit("delta")
        })],
    };
    ws1.send(ClientWsMessage::Text(
        good_edit.encode_engine_frame().into(),
    ))
    .await?;
    assert!(recv_text(&mut ws1).await?.contains(r#""isSaved":true"#));
    let pm_evt_ws2 = recv_text(&mut ws2).await?;
    assert!(pm_evt_ws2.contains(r#""kind":"Update""#));

    // ws1 sends awareness -> ws2 receives Awareness event
    let valid_awareness = write_awareness_update(&[AwarenessEntry {
        client_id: 55,
        clock: 1,
        state: Some(serde_json::Map::new()),
    }]);
    let aware = SocketPacket::event(
        client_events::POSTMORTEM_DOCUMENT_AWARENESS,
        json!({
            "tenantId": TENANT_1,
            "incidentId": INCIDENT_1,
            "update": STANDARD.encode(&valid_awareness)
        }),
    );
    ws1.send(ClientWsMessage::Text(aware.encode_engine_frame().into()))
        .await?;
    assert!(recv_text(&mut ws2).await?.contains(r#""kind":"Awareness""#));

    // ws2 leaves postmortem room; edit attempt after leave -> NotJoined
    ws2.send(ClientWsMessage::Text(
        SocketPacket::event(
            client_events::LEAVE_POSTMORTEM_DOCUMENT,
            json!({ "tenantId": TENANT_1, "incidentId": INCIDENT_1 }),
        )
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    tokio::time::sleep(Duration::from_millis(20)).await;
    ws2.send(ClientWsMessage::Text(bad_edit.encode_engine_frame().into()))
        .await?;
    assert!(recv_text(&mut ws2)
        .await?
        .contains(r#""refusal":"NotJoined""#));

    // ProjectBlockChanged announced -> evicts ws1 and ws2, each on its own server, with ProjectRoomsLeft,
    // while ws_admin (master admin) remains subscribed!
    provider
        .blocked_projects
        .lock()
        .insert(TENANT_1.to_string());
    let block_changed = AccessChange::ProjectBlockChanged {
        project_id: TENANT_1.to_string(),
    };
    announce_access_change(shared_pubsub.as_ref(), block_changed.clone()).await?;
    let left_ws1 = recv_text(&mut ws1).await?;
    assert!(left_ws1.contains(server_events::PROJECT_ROOMS_LEFT));
    let left_ws2 = recv_text(&mut ws2).await?;
    assert!(left_ws2.contains(server_events::PROJECT_ROOMS_LEFT));
    // Unblock project so ws1 can rejoin
    provider.blocked_projects.lock().clear();
    srv1.apply_access_change(block_changed).await;

    // ws1 rejoins Incident room, then SignInRulesChanged (SSO now required) evicts ws1 with ProjectRoomsLeft + SsoAuthorizationRequired!
    let rejoin_pkt = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(20),
        event: client_events::LISTEN_TO_MODEL_EVENT.to_string(),
        args: vec![listen_incident.clone()],
    };
    ws1.send(ClientWsMessage::Text(
        rejoin_pkt.encode_engine_frame().into(),
    ))
    .await?;
    assert_eq!(recv_text(&mut ws1).await?, r#"4320[{"outcome":"Joined"}]"#);

    provider
        .sso_required_projects
        .lock()
        .insert(TENANT_1.to_string());
    announce_access_change(
        shared_pubsub.as_ref(),
        AccessChange::SignInRulesChanged {
            project_id: Some(TENANT_1.to_string()),
        },
    )
    .await?;
    let sso_left = recv_text(&mut ws1).await?;
    let sso_req = recv_text(&mut ws1).await?;
    assert!(sso_left.contains(server_events::PROJECT_ROOMS_LEFT));
    assert!(sso_req.contains(server_events::SSO_AUTHORIZATION_REQUIRED));
    // ws_admin also lacked an SSO token, so it received ProjectRoomsLeft + SsoAuthorizationRequired
    let admin_sso_left = recv_text(&mut ws_admin).await?;
    let admin_sso_req = recv_text(&mut ws_admin).await?;
    assert!(admin_sso_left.contains(server_events::PROJECT_ROOMS_LEFT));
    assert!(admin_sso_req.contains(server_events::SSO_AUTHORIZATION_REQUIRED));
    provider.sso_required_projects.lock().clear();

    // SessionExpiring (60s before expiry) + SessionsEnded cross-replica eviction
    let rejoin2 = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(21),
        event: client_events::LISTEN_TO_MODEL_EVENT.to_string(),
        args: vec![listen_incident.clone()],
    };
    ws1.send(ClientWsMessage::Text(rejoin2.encode_engine_frame().into()))
        .await?;
    assert_eq!(recv_text(&mut ws1).await?, r#"4321[{"outcome":"Joined"}]"#);

    // Advance clock to 30s before token expiry -> tick sends SessionExpiring!
    clock.advance_ms(150_000);
    srv1.tick_sessions();
    let expiring = recv_text(&mut ws1).await?;
    assert!(expiring.contains(server_events::SESSION_EXPIRING));

    // SessionsEnded announced -> Replica 1 immediately evicts ws1 with AuthenticationRequired!
    announce_access_change(
        shared_pubsub.as_ref(),
        AccessChange::SessionsEnded {
            user_id: None,
            session_ids: Some(vec![SESSION_1.to_string()]),
        },
    )
    .await?;
    let evicted_msg = recv_text(&mut ws1).await?;
    assert!(evicted_msg.contains(server_events::AUTHENTICATION_REQUIRED));

    // Attempting another join on ws1 (ended socket) returns AuthenticationRequired
    let spent_join = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(22),
        event: client_events::LISTEN_TO_MODEL_EVENT.to_string(),
        args: vec![listen_incident],
    };
    ws1.send(ClientWsMessage::Text(
        spent_join.encode_engine_frame().into(),
    ))
    .await?;
    let spent_ev = recv_text(&mut ws1).await?;
    let spent_ack = recv_text(&mut ws1).await?;
    assert!(spent_ev.contains(server_events::AUTHENTICATION_REQUIRED));
    assert_eq!(spent_ack, r#"4322[{"outcome":"AuthenticationRequired"}]"#);

    // Remaining AccessChange variants
    for change in [
        AccessChange::PermissionsChanged {
            user_id: Some(USER_2.to_string()),
            project_id: Some(TENANT_1.to_string()),
        },
        AccessChange::AccountChanged {
            user_id: USER_2.to_string(),
        },
        AccessChange::MasterApiKeyChanged,
        AccessChange::SessionLengthsChanged,
        AccessChange::ProjectUsageChanged {
            project_id: TENANT_1.to_string(),
        },
    ] {
        announce_access_change(shared_pubsub.as_ref(), change).await?;
    }
    until(|| {
        srv1.master_api_key_invalidation_count() == 1
            && srv2.master_api_key_invalidation_count() == 1
    })
    .await?;

    // Hard session expiry via clock advance + tick_sessions on ws_admin
    clock.advance_ms(60_000);
    srv2.tick_sessions();
    let admin_expired = recv_text(&mut ws_admin).await?;
    assert!(admin_expired.contains(server_events::AUTHENTICATION_REQUIRED));

    // Clean disconnect
    ws1.send(ClientWsMessage::Text("1".into())).await?;
    ws2.send(ClientWsMessage::Text("41".into())).await?;
    let _ = ws_admin.close(None).await;

    c1.abort();
    a1.abort();
    c2.abort();
    a2.abort();
    h1.abort();
    h2.abort();
    Ok(())
}

// ============================================================================
// 4. HTTP Long-Polling Transport, Upgrade to WebSocket, and Refusal Paths
// ============================================================================

#[tokio::test]
async fn http_long_polling_transport_upgrade_and_join_refusal_paths(
) -> Result<(), Box<dyn std::error::Error>> {
    let clock = Arc::new(SystemRealtimeClock);
    let provider = MockAuthProvider::new(clock);
    let server = RealtimeServerBuilder::new(
        provider.clone(),
        Arc::new(InMemoryPostmortemDocumentStore::default()),
        RealtimeBus::in_memory(),
    )
    .timings(EngineTimings {
        ping_interval: Duration::from_millis(300),
        ping_timeout: Duration::from_secs(5),
        ..EngineTimings::default()
    })
    .build();
    let watcher = server.spawn_session_watcher(Duration::from_millis(25));
    let (port, srv_handle) = spawn_server(server.clone()).await?;
    let client = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{port}{REALTIME_SOCKET_PATH}");

    // Error checks: bad EIO version, unknown transport, unknown sid, WS without upgrade header
    assert_eq!(
        client
            .get(format!("{base}?EIO=3&transport=polling"))
            .send()
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        client
            .get(format!("{base}?EIO=4&transport=invalid"))
            .send()
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        client
            .get(format!("{base}?EIO=4&transport=websocket"))
            .send()
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        client
            .get(format!("{base}?EIO=4&transport=polling&sid=unknown"))
            .send()
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        client
            .post(format!("{base}?EIO=4&transport=polling"))
            .body("40")
            .send()
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        client
            .post(format!("{base}?EIO=4&transport=polling&sid=unknown"))
            .body("40")
            .send()
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );

    // 1. Open HTTP long-polling session with user-token cookie
    let open_resp = client
        .get(format!("{base}?EIO=4&transport=polling"))
        .header("cookie", "user-token=tok-user-1")
        .send()
        .await?;
    assert_eq!(open_resp.status(), StatusCode::OK);
    let open_text = open_resp.text().await?;
    let EnginePacket::Open(open) = EnginePacket::decode(&open_text)? else {
        return Err(format!("expected Open, got {open_text}").into());
    };
    assert_eq!(open.upgrades, vec!["websocket".to_string()]);
    let sid = open.sid;

    // 3. POST batched Engine.IO packets (`40` + `421["ListenToProjectUsage", ...]`)
    let join_usage = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(1),
        event: client_events::LISTEN_TO_PROJECT_USAGE.to_string(),
        args: vec![json!({ "tenantId": TENANT_1 })],
    }
    .encode_engine_frame();
    let batch_body = format!("40{ENGINE_IO_POLLING_SEPARATOR}{join_usage}");
    let post_resp = client
        .post(format!("{base}?EIO=4&transport=polling&sid={sid}"))
        .body(batch_body)
        .send()
        .await?;
    assert_eq!(post_resp.status(), StatusCode::OK);
    assert_eq!(post_resp.text().await?, "ok");

    // 4. GET polling drains `40{"sid":...}` + `431[{"outcome":"Joined"}]`
    let poll_resp = client
        .get(format!("{base}?EIO=4&transport=polling&sid={sid}"))
        .send()
        .await?
        .text()
        .await?;
    let packets = EnginePacket::decode_polling_batch(&poll_resp)?;
    assert_eq!(packets.len(), 2);

    // 5. A poll with nothing to take waits: the server's ping, every ping interval, is answered
    let ping = client
        .get(format!("{base}?EIO=4&transport=polling&sid={sid}"))
        .send()
        .await?
        .text()
        .await?;
    assert_eq!(ping, "2");
    let pong = client
        .post(format!("{base}?EIO=4&transport=polling&sid={sid}"))
        .body("3")
        .send()
        .await?;
    assert_eq!(pong.status(), StatusCode::OK);

    // 6. Upgrade polling session to WebSocket (`2probe` -> `3probe`, `5` upgrade)
    let mut ws = connect_ws(
        port,
        &format!("EIO=4&transport=websocket&sid={sid}"),
        Some("user-token=tok-user-1"),
        None,
    )
    .await?;
    ws.send(ClientWsMessage::Text("2probe".into())).await?;
    assert_eq!(recv_text(&mut ws).await?, "3probe");
    ws.send(ClientWsMessage::Text("5".into())).await?;

    // Verify upgraded socket STILL receives ProjectUsage events on its preserved room!
    server
        .apply_access_change(AccessChange::ProjectUsageChanged {
            project_id: TENANT_1.to_string(),
        })
        .await;
    let usage_evt = recv_text(&mut ws).await?;
    assert!(usage_evt.contains(&project_usage_room_id(TENANT_1)));

    // Exercise StopListenToProjectUsage & StopListenToModelEvent & refusal outcomes
    ws.send(ClientWsMessage::Text(
        SocketPacket::event(
            client_events::STOP_LISTEN_TO_PROJECT_USAGE,
            json!({ "tenantId": TENANT_1 }),
        )
        .encode_engine_frame()
        .into(),
    ))
    .await?;

    // InvalidRequest, NotAuthorized (TENANT_2 & ForbiddenModel), Failed (transient error)
    let test_cases = [
        (30, json!({"bad": true}), "InvalidRequest"),
        (
            31,
            json!({"modelName":"Incident","modelType":"Postgres","eventType":"Create","tenantId":"bad"}),
            "InvalidRequest",
        ),
        (
            32,
            json!({"modelName":"Incident","modelType":"Postgres","eventType":"Create","tenantId":TENANT_2}),
            "NotAuthorized",
        ),
        (
            33,
            json!({"modelName":"ForbiddenModel","modelType":"Postgres","eventType":"Create","tenantId":TENANT_1}),
            "NotAuthorized",
        ),
    ];
    for (ack_id, payload, expected_outcome) in test_cases {
        let pkt = SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(ack_id),
            event: client_events::LISTEN_TO_MODEL_EVENT.to_string(),
            args: vec![payload],
        };
        ws.send(ClientWsMessage::Text(pkt.encode_engine_frame().into()))
            .await?;
        let reply = recv_text(&mut ws).await?;
        assert!(reply.contains(expected_outcome), "got {reply}");
    }

    // Transient provider failure -> Failed outcome
    provider.fail_next_auth.store(true, Ordering::SeqCst);
    let fail_pkt = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(34),
        event: client_events::LISTEN_TO_MODEL_EVENT.to_string(),
        args: vec![
            json!({"modelName":"Incident","modelType":"Postgres","eventType":"Create","tenantId":TENANT_1}),
        ],
    };
    ws.send(ClientWsMessage::Text(fail_pkt.encode_engine_frame().into()))
        .await?;
    assert!(recv_text(&mut ws).await?.contains("Failed"));

    // Unauthenticated WebSocket client -> AuthenticationRequired on ListenToModelEvent & ListenToProjectUsage
    let mut anon_ws = connect_ws(port, "EIO=4&transport=websocket", None, None).await?;
    let _ = handshake_socketio_ws(&mut anon_ws).await?;
    let anon_usage = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(40),
        event: client_events::LISTEN_TO_PROJECT_USAGE.to_string(),
        args: vec![json!({ "tenantId": TENANT_1 })],
    };
    anon_ws
        .send(ClientWsMessage::Text(
            anon_usage.encode_engine_frame().into(),
        ))
        .await?;
    let ev = recv_text(&mut anon_ws).await?;
    let ack = recv_text(&mut anon_ws).await?;
    assert!(ev.contains(server_events::AUTHENTICATION_REQUIRED));
    assert!(ack.contains("AuthenticationRequired"));

    // Expired token -> AuthenticationRequired
    let mut exp_ws = connect_ws(
        port,
        "EIO=4&transport=websocket",
        Some("user-token=tok-expired"),
        None,
    )
    .await?;
    let _ = handshake_socketio_ws(&mut exp_ws).await?;
    let exp_pm = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(41),
        event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
        args: vec![json!({ "tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": "" })],
    };
    exp_ws
        .send(ClientWsMessage::Text(exp_pm.encode_engine_frame().into()))
        .await?;
    assert!(recv_text(&mut exp_ws)
        .await?
        .contains("AuthenticationRequired"));

    // Check diagnostics accessors on single-node server
    assert!(server.connected_socket_count() >= 1);
    let _ = server.rooms().active_room_count();
    let _ = server.readers().len();
    let _ = server.sessions().live_count();
    watcher.abort();
    srv_handle.abort();
    Ok(())
}

/// Somebody who may not listen is told what they asked for, so that the page knows which of its
/// requests it was. What else came with it is not sent back: nobody need be signed in to ask, and
/// a page that takes no answers would keep it all in the server's memory.
#[tokio::test]
async fn a_refused_request_is_repeated_without_what_else_came_with_it(
) -> Result<(), Box<dyn std::error::Error>> {
    let provider = MockAuthProvider::new(Arc::new(SystemRealtimeClock));
    provider
        .sso_required_projects
        .lock()
        .insert(TENANT_1.to_string());
    let (port, handle) = spawn_server(RealtimeServer::new(provider)).await?;
    let listen = json!({
        "modelName": "Incident",
        "modelType": "Database",
        "eventType": "Create",
        "tenantId": TENANT_1,
        "modelId": INCIDENT_1,
    });
    let usage = json!({ "tenantId": TENANT_1 });
    let long = "x".repeat(1_000_000);
    let asking = |event: &str, asked: &serde_json::Value| {
        let event = SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(1),
            event: event.to_string(),
            args: vec![asked.clone()],
        };
        ClientWsMessage::Text(event.encode_engine_frame().into())
    };
    for (cookie, refusal, outcome) in [
        (
            None,
            server_events::AUTHENTICATION_REQUIRED,
            r#"431[{"outcome":"AuthenticationRequired"}]"#,
        ),
        (
            Some("user-token=tok-user-1"),
            server_events::SSO_AUTHORIZATION_REQUIRED,
            r#"431[{"outcome":"SsoRequired"}]"#,
        ),
    ] {
        let mut ws = connect_ws(port, "EIO=4&transport=websocket", cookie, None).await?;
        handshake_socketio_ws(&mut ws).await?;
        for (event, asked) in [
            (client_events::LISTEN_TO_MODEL_EVENT, &listen),
            (client_events::LISTEN_TO_PROJECT_USAGE, &usage),
        ] {
            let mut with_more = asked.clone();
            with_more["note"] = json!(long);
            ws.send(asking(event, &with_more)).await?;
            let told = recv_text(&mut ws).await?;
            assert!(told.len() < 1_000, "{refusal}: {} bytes", told.len());
            let told = SocketPacket::decode(told.strip_prefix('4').ok_or("a message")?)?;
            assert_eq!(told, SocketPacket::event(refusal, asked.clone()));
            assert_eq!(recv_text(&mut ws).await?, outcome);
        }

        // No model has a name as long as this: there is nothing to listen for.
        let mut of_no_model = listen.clone();
        of_no_model["modelName"] = json!(long);
        ws.send(asking(client_events::LISTEN_TO_MODEL_EVENT, &of_no_model))
            .await?;
        let told = recv_text(&mut ws).await?;
        assert!(told.len() < 1_000, "{refusal}: {} bytes", told.len());
        assert_eq!(told, r#"431[{"outcome":"InvalidRequest"}]"#);
    }
    handle.abort();
    Ok(())
}

#[derive(Debug)]
struct MinimalDefaultProvider;

#[async_trait]
impl RealtimeAuthProvider for MinimalDefaultProvider {
    async fn authenticate_join(
        &self,
        _creds: &HandshakeCredentials,
        _tenant_id: &str,
        _model_name: Option<&str>,
    ) -> Result<HandshakeAuthResult, AuthProviderError> {
        Ok(HandshakeAuthResult::AuthenticationRequired)
    }

    async fn load_reader(
        &self,
        _identity: &RealtimeReaderIdentity,
        _project_id: &str,
    ) -> Result<Option<RealtimeReader>, AuthProviderError> {
        Err(AuthProviderError("db error".to_string()))
    }

    async fn reads_every_record(&self, _reader: &RealtimeReader, _model_name: &str) -> bool {
        false
    }

    async fn get_readable_ids(
        &self,
        _reader: &RealtimeReader,
        _model_name: &str,
        _model_ids: &[String],
        _include_deleted: bool,
    ) -> Result<Vec<String>, AuthProviderError> {
        Err(AuthProviderError("read error".to_string()))
    }
}

#[tokio::test]
async fn realtime_edge_cases_in_memory_bus_global_rechecks_and_postmortem_refusals(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Default trait methods & provider error paths in access.rs
    let def_prov = Arc::new(MinimalDefaultProvider);
    let dummy_reader = RealtimeReader::new(
        "k".to_string(),
        RealtimeReaderIdentity {
            user_id: USER_1.to_string(),
            is_master_admin: false,
        },
        TENANT_1.to_string(),
        false,
        Vec::new(),
    );
    assert_eq!(
        def_prov
            .check_postmortem_access(&dummy_reader, INCIDENT_1)
            .await?,
        PostmortemAccess::ReadWrite
    );
    assert_eq!(def_prov.session_lengths().await?, None);

    let readers = Arc::new(RealtimeReaders::new());
    let aud = RealtimeAudience::new();
    // Empty inputs short-circuit; load_reader error returns empty set (fail closed)
    assert!(aud
        .get_readable_ids(
            def_prov.clone(),
            readers.clone(),
            AudienceQuery {
                tenant_id: TENANT_1,
                model_name: "Incident",
                identities: &[],
                model_ids: &[INCIDENT_1.to_string()],
                remember_as: None,
                include_deleted: false,
            }
        )
        .await
        .is_empty());
    let fail_res = aud
        .get_readable_ids(
            def_prov.clone(),
            readers.clone(),
            AudienceQuery {
                tenant_id: TENANT_1,
                model_name: "Incident",
                identities: &[RealtimeReaderIdentity {
                    user_id: USER_1.to_string(),
                    is_master_admin: false,
                }],
                model_ids: &[INCIDENT_1.to_string()],
                remember_as: None,
                include_deleted: false,
            },
        )
        .await;
    assert!(fail_res.values().all(HashSet::is_empty));

    // ManualRealtimeClock::set_ms + SessionLengths non-SSO lifetime + RealtimeSessions edge cases
    let clock = Arc::new(ManualRealtimeClock::new(1_700_000_000_000));
    clock.set_ms(1_700_000_010_000);
    assert_eq!(clock.now_ms(), 1_700_000_010_000);
    let standard = SessionLengthRule {
        length_ms: Some(10_000),
        idle_timeout_ms: None,
    };
    let lengths = SessionLengths {
        standard,
        sso: standard,
    };
    let facts = SessionFacts {
        signed_in_at_ms: 1_700_000_005_000,
        last_active_at_ms: 1_700_000_005_000,
        is_sso_sign_in: false,
    };
    assert_eq!(lengths.session_end_ms(&facts), 1_700_000_015_000);

    let sess = RealtimeSessions::with_config(60_000, 3_600_000, 10, clock.clone());
    assert!(sess.end_where(None, &[]).is_empty());
    assert!(sess.apply_session_lengths(None).is_empty());
    sess.begin(
        "sock-a",
        RealtimeSocketSession {
            user_id: USER_1.to_string(),
            is_master_admin: false,
            session_id: None,
            issued_at_ms: clock.now_ms(),
            expires_at_ms: clock.now_ms() + 120_000,
            session_facts: Some(facts),
        },
    );
    // Re-begin with earlier expiry wins
    sess.begin(
        "sock-a",
        RealtimeSocketSession {
            user_id: USER_1.to_string(),
            is_master_admin: false,
            session_id: None,
            issued_at_ms: clock.now_ms(),
            expires_at_ms: clock.now_ms() + 90_000,
            session_facts: Some(facts),
        },
    );
    assert_eq!(
        sess.get_active_session("sock-a").map(|s| s.expires_at_ms),
        Some(clock.now_ms() + 90_000)
    );
    // Shortening via apply_session_lengths (still future -> shortened, not evicted)
    assert!(sess.apply_session_lengths(Some(lengths)).is_empty());
    assert_eq!(
        sess.get_active_session("sock-a").map(|s| s.expires_at_ms),
        Some(1_700_000_015_000)
    );

    // 2. Protocol & Rooms edge cases
    assert_eq!(
        SocketPacket::decode("0/custom")?,
        SocketPacket::Connect {
            namespace: "/custom".to_string(),
            data: None
        }
    );
    assert!(matches!(
        SocketPacket::decode("0not-json"),
        Err(ProtocolError::InvalidJson(_))
    ));
    assert!(matches!(
        SocketPacket::decode("2not-json"),
        Err(ProtocolError::InvalidJson(_))
    ));
    assert!(matches!(
        SocketPacket::decode("31not-json"),
        Err(ProtocolError::InvalidJson(_))
    ));
    assert!(matches!(
        SocketPacket::decode("4not-json"),
        Err(ProtocolError::InvalidJson(_))
    ));
    assert!(matches!(
        SocketPacket::decode("29999999999999999999999999[\"e\"]"),
        Err(ProtocolError::MalformedSocketPacket(_))
    ));
    assert_eq!(
        PostmortemDocumentLeaveRequest {
            tenant_id: "bad".to_string(),
            incident_id: INCIDENT_1.to_string(),
        }
        .target_room_id(),
        None
    );
    assert_eq!(
        PostmortemDocumentAwarenessRequest {
            tenant_id: TENANT_1.to_string(),
            incident_id: INCIDENT_1.to_string(),
            update: "".to_string(),
        }
        .validate(),
        Err(PostmortemDocumentRefusal::InvalidRequest)
    );

    // 3. Server edge cases: StopListenToModelEvent, global SignInRulesChanged (project_id=None),
    // user-blocked recheck AuthenticationRequired, PermissionsChanged by project only,
    // SessionLengthsChanged eviction, ListenToProjectUsage refusals, Postmortem refusals,
    // unknown WS sid upgrade, and polling Close packet.
    let provider = MockAuthProvider::new(clock.clone());
    let pm_store = Arc::new(FailingPostmortemStore {
        fail_open: AtomicBool::new(true),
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
    let (lc, la) = srv.start_cluster_listeners().await?;
    let (port, handle) = spawn_server(srv.clone()).await?;

    // A WebSocket for a session this replica does not hold is refused: it is not relayed.
    assert!(connect_ws(
        port,
        "EIO=4&transport=websocket&sid=nonexistent",
        None,
        None,
    )
    .await
    .is_err());

    let mut ws = connect_ws(
        port,
        "EIO=4&transport=websocket",
        Some("user-token=tok-user-1"),
        None,
    )
    .await?;
    let _ = handshake_socketio_ws(&mut ws).await?;

    // Join and then StopListenToModelEvent
    let inc_payload = json!({
        "modelName": "Incident",
        "modelType": "Postgres",
        "eventType": "Create",
        "tenantId": TENANT_1
    });
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(1),
            event: client_events::LISTEN_TO_MODEL_EVENT.to_string(),
            args: vec![inc_payload.clone()],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("Joined"));

    // Send StopListenToModelEvent
    ws.send(ClientWsMessage::Text(
        SocketPacket::event(
            client_events::STOP_LISTEN_TO_MODEL_EVENT,
            inc_payload.clone(),
        )
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(srv.rooms().active_room_count(), 0);

    // Rejoin, test ListenToProjectUsage InvalidRequest & NotAuthorized & SsoRequired
    for (ack, payload, expected) in [
        (2, json!({"bad": 1}), "InvalidRequest"),
        (3, json!({"tenantId": "not-uuid"}), "InvalidRequest"),
        (4, json!({"tenantId": TENANT_2}), "NotAuthorized"),
    ] {
        ws.send(ClientWsMessage::Text(
            SocketPacket::Event {
                namespace: "/".to_string(),
                ack_id: Some(ack),
                event: client_events::LISTEN_TO_PROJECT_USAGE.to_string(),
                args: vec![payload],
            }
            .encode_engine_frame()
            .into(),
        ))
        .await?;
        assert!(recv_text(&mut ws).await?.contains(expected));
    }

    // SsoRequired on ListenToProjectUsage & JoinPostmortemDocument
    provider
        .sso_required_projects
        .lock()
        .insert(TENANT_1.to_string());
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(5),
            event: client_events::LISTEN_TO_PROJECT_USAGE.to_string(),
            args: vec![json!({"tenantId": TENANT_1})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    let sso_ev = recv_text(&mut ws).await?;
    let sso_ack = recv_text(&mut ws).await?;
    assert!(sso_ev.contains(server_events::SSO_AUTHORIZATION_REQUIRED));
    assert!(sso_ack.contains("SsoRequired"));

    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(6),
            event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
            args: vec![json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": ""})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("SsoRequired"));
    provider.sso_required_projects.lock().clear();

    // Postmortem InvalidRequest, NotAuthorized, Denied, and store Failed
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(7),
            event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
            args: vec![json!({"bad": true})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("InvalidRequest"));

    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(8),
            event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
            args: vec![json!({"tenantId": TENANT_2, "incidentId": INCIDENT_1, "stateVector": ""})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("NotAuthorized"));

    // FailingPostmortemStore returns Failed on open_document
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(9),
            event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
            args: vec![json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": ""})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("Failed"));

    // Rejoin Incident room, test PermissionsChanged (project-only), then global SignInRulesChanged (project_id: None)
    // with user blocked -> triggers AuthenticationRequired eviction!
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(10),
            event: client_events::LISTEN_TO_MODEL_EVENT.to_string(),
            args: vec![inc_payload],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    assert!(recv_text(&mut ws).await?.contains("Joined"));

    srv.apply_access_change(AccessChange::PermissionsChanged {
        user_id: None,
        project_id: Some(TENANT_1.to_string()),
    })
    .await;

    provider.blocked_users.lock().insert(USER_1.to_string());
    srv.apply_access_change(AccessChange::SignInRulesChanged { project_id: None })
        .await;
    assert!(recv_text(&mut ws)
        .await?
        .contains(server_events::AUTHENTICATION_REQUIRED));
    provider.blocked_users.lock().clear();

    // SessionLengthsChanged eviction on a fresh socket
    let mut ws_len = connect_ws(
        port,
        "EIO=4&transport=websocket",
        Some("user-token=tok-user-2"),
        None,
    )
    .await?;
    let _ = handshake_socketio_ws(&mut ws_len).await?;
    ws_len
        .send(ClientWsMessage::Text(
            SocketPacket::Event {
                namespace: "/".to_string(),
                ack_id: Some(1),
                event: client_events::LISTEN_TO_PROJECT_USAGE.to_string(),
                args: vec![json!({"tenantId": TENANT_1})],
            }
            .encode_engine_frame()
            .into(),
        ))
        .await?;
    assert!(recv_text(&mut ws_len).await?.contains("Joined"));
    *provider.session_lengths.lock() = Some(SessionLengths {
        standard: SessionLengthRule {
            length_ms: Some(1_000),
            idle_timeout_ms: None,
        },
        sso: SessionLengthRule::default(),
    });
    srv.apply_access_change(AccessChange::SessionLengthsChanged)
        .await;
    assert!(recv_text(&mut ws_len)
        .await?
        .contains(server_events::AUTHENTICATION_REQUIRED));

    // Polling Close packet (`1`) cleanly closes polling session
    let http_client = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{port}{REALTIME_SOCKET_PATH}");
    let open_txt = http_client
        .get(format!("{base}?EIO=4&transport=polling"))
        .send()
        .await?
        .text()
        .await?;
    let EnginePacket::Open(p_open) = EnginePacket::decode(&open_txt)? else {
        return Err("expected open".into());
    };
    let close_res = http_client
        .post(format!("{base}?EIO=4&transport=polling&sid={}", p_open.sid))
        .body("1")
        .send()
        .await?;
    assert_eq!(close_res.status(), StatusCode::OK);
    // Closed sid is now unknown
    assert_eq!(
        http_client
            .get(format!("{base}?EIO=4&transport=polling&sid={}", p_open.sid))
            .send()
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );

    lc.abort();
    la.abort();
    handle.abort();
    Ok(())
}
