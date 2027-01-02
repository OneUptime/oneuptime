use super::*;

// ============================================================================
// 1. Protocol & Room Codec Tests
// ============================================================================

#[test]
fn engine_io_and_socket_io_v4_codec_round_trips_and_errors(
) -> Result<(), Box<dyn std::error::Error>> {
    let open = EnginePacket::Open(EngineOpenPayload {
        sid: "sid-1".to_string(),
        upgrades: vec!["websocket".to_string()],
        ping_interval: 25_000,
        ping_timeout: 20_000,
        max_payload: 1_000_000,
    });
    for pkt in [
        open,
        EnginePacket::Close,
        EnginePacket::Ping(None),
        EnginePacket::Ping(Some("probe".to_string())),
        EnginePacket::Pong(None),
        EnginePacket::Pong(Some("probe".to_string())),
        EnginePacket::Message("40".to_string()),
        EnginePacket::Upgrade,
        EnginePacket::Noop,
    ] {
        let encoded = pkt.encode();
        assert_eq!(EnginePacket::decode(&encoded)?, pkt);
    }

    let batch = vec![
        EnginePacket::Ping(Some("probe".to_string())),
        EnginePacket::Message("0".to_string()),
        EnginePacket::Noop,
    ];
    let batch_wire = EnginePacket::encode_polling_batch(&batch);
    assert!(batch_wire.contains(ENGINE_IO_POLLING_SEPARATOR));
    assert_eq!(EnginePacket::decode_polling_batch(&batch_wire)?, batch);

    assert_eq!(EnginePacket::decode(""), Err(ProtocolError::EmptyPacket));
    assert_eq!(
        EnginePacket::decode("9"),
        Err(ProtocolError::UnknownEnginePacket('9'))
    );
    assert!(matches!(
        EnginePacket::decode("0not-json"),
        Err(ProtocolError::InvalidJson(_))
    ));
    assert_eq!(
        EnginePacket::decode_polling_batch(""),
        Err(ProtocolError::EmptyPacket)
    );

    // Socket.IO v4 packets (default & custom namespaces + ack IDs)
    for sio in [
        SocketPacket::Connect {
            namespace: "/".to_string(),
            data: None,
        },
        SocketPacket::Connect {
            namespace: "/".to_string(),
            data: Some(json!({"sid": "abc"})),
        },
        SocketPacket::Connect {
            namespace: "/admin".to_string(),
            data: Some(json!({"token": "t"})),
        },
        SocketPacket::Disconnect {
            namespace: "/".to_string(),
        },
        SocketPacket::Disconnect {
            namespace: "/admin".to_string(),
        },
        SocketPacket::event("PingEvent", json!({"x": 1})),
        SocketPacket::Event {
            namespace: "/custom".to_string(),
            ack_id: Some(42),
            event: "ListenToModelEvent".to_string(),
            args: vec![json!({"tenantId": TENANT_1})],
        },
        SocketPacket::ack(7, json!({"outcome": "Joined"})),
        SocketPacket::Ack {
            namespace: "/custom".to_string(),
            ack_id: Some(99),
            args: vec![json!(true)],
        },
        SocketPacket::ConnectError {
            namespace: "/".to_string(),
            data: json!({"message": "Invalid namespace"}),
        },
    ] {
        let enc = sio.encode();
        assert_eq!(SocketPacket::decode(&enc)?, sio);
        let frame = sio.encode_engine_frame();
        assert!(frame.starts_with('4'));
    }

    assert_eq!(SocketPacket::decode(""), Err(ProtocolError::EmptyPacket));
    assert_eq!(
        SocketPacket::decode("9"),
        Err(ProtocolError::UnknownSocketPacket('9'))
    );
    assert!(matches!(
        SocketPacket::decode("2{}"),
        Err(ProtocolError::MalformedSocketPacket(_))
    ));
    assert!(matches!(
        SocketPacket::decode("2[]"),
        Err(ProtocolError::MalformedSocketPacket(_))
    ));
    assert!(matches!(
        SocketPacket::decode("2[[123]]"),
        Err(ProtocolError::MalformedSocketPacket(_))
    ));
    assert!(matches!(
        SocketPacket::decode("312{}"),
        Err(ProtocolError::MalformedSocketPacket(_))
    ));

    Ok(())
}

/// A packet's JSON is bounded by its values, not only by its bytes: a value takes a hundred times
/// the memory of its characters. One long string, as a postmortem's edit is, is one value.
#[test]
fn a_packet_holds_a_bounded_number_of_json_values() -> Result<(), Box<dyn std::error::Error>> {
    let of_zeros = |count: usize| format!("2[\"noop\"{}]", ",0".repeat(count));
    // The array and the event's name are two values more.
    let fits = SocketPacket::decode(&of_zeros(MAX_PACKET_JSON_VALUES - 2))?;
    assert!(
        matches!(&fits, SocketPacket::Event { args, .. } if args.len() == MAX_PACKET_JSON_VALUES - 2)
    );
    for too_many in [
        of_zeros(MAX_PACKET_JSON_VALUES - 1),
        format!("2[\"noop\"{}]", ",[0]".repeat(1_000_000)),
        format!("2[\"noop\"{}]", ",{}".repeat(MAX_PACKET_JSON_VALUES)),
        format!("0{{{}\"a\":0}}", "\"a\":0,".repeat(MAX_PACKET_JSON_VALUES)),
    ] {
        assert_eq!(
            SocketPacket::decode(&too_many),
            Err(ProtocolError::TooManyJsonValues)
        );
    }
    let open = format!(
        "0{{\"upgrades\":[{}\"\"]}}",
        "\"\",".repeat(MAX_PACKET_JSON_VALUES)
    );
    assert_eq!(
        EnginePacket::decode(&open),
        Err(ProtocolError::TooManyJsonValues)
    );

    let edit = "A".repeat(5 * 1024 * 1024);
    let long = SocketPacket::decode(&format!("2[\"edit\",{{\"update\":\"{edit}\"}}]"))?;
    assert!(matches!(long, SocketPacket::Event { .. }));
    Ok(())
}

/// serde_json reads the text under this key as JSON of its own: of values that nobody counted, and
/// as many levels deep again. The thread has room for far more levels than that.
#[test]
fn a_packet_hides_no_json_values_from_the_count() -> Result<(), Box<dyn std::error::Error>> {
    const KEY: &str = "$serde_json::private::RawValue";
    let nested = |inside: &str| format!("{}{inside}{}", "[".repeat(100), "]".repeat(100));
    let deep = nested(&serde_json::json!({ KEY: nested("") }).to_string());
    let many = format!("[{}0]", "0,".repeat(MAX_PACKET_JSON_VALUES));
    let many = serde_json::json!({ KEY: many }).to_string();
    let packets = [deep, many].map(|json| format!("2[\"noop\",{json}]"));
    let read = std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || packets.map(|packet| SocketPacket::decode(&packet).err()))?;
    for refusal in read.join().map_err(|_| "a packet was not read")? {
        assert_eq!(refusal, Some(ProtocolError::TooManyJsonValues));
    }
    Ok(())
}

#[test]
fn rooms_builders_parsers_and_postmortem_validation() {
    let m_room = model_room_id(TENANT_1, "Incident", ModelEventType::Update);
    assert_eq!(m_room, format!("{TENANT_1}-Incident-Update"));
    assert_eq!(
        parse_room_id(&m_room),
        Some(ParsedRoom::Model {
            tenant_id: TENANT_1.to_string(),
            model_name: "Incident".to_string(),
            event_type: ModelEventType::Update,
        })
    );

    let r_room = record_room_id(TENANT_1, "Incident", &INCIDENT_1.to_ascii_uppercase());
    assert_eq!(r_room, format!("{TENANT_1}-Incident-Create-{INCIDENT_1}"));
    assert_eq!(
        parse_room_id(&r_room),
        Some(ParsedRoom::Record {
            tenant_id: TENANT_1.to_string(),
            model_name: "Incident".to_string(),
            model_id: INCIDENT_1.to_string(),
        })
    );

    let u_room = project_usage_room_id(&TENANT_1.to_ascii_uppercase());
    assert_eq!(u_room, format!("{TENANT_1}-ProjectUsage"));
    assert_eq!(
        parse_room_id(&u_room),
        Some(ParsedRoom::ProjectUsage {
            tenant_id: TENANT_1.to_string(),
        })
    );

    let p_room = postmortem_document_room_id(
        &TENANT_1.to_ascii_uppercase(),
        &INCIDENT_1.to_ascii_uppercase(),
    );
    assert_eq!(
        p_room,
        format!("{TENANT_1}-IncidentPostmortemDocument-{INCIDENT_1}")
    );
    assert_eq!(
        parse_room_id(&p_room),
        Some(ParsedRoom::PostmortemDocument {
            tenant_id: TENANT_1.to_string(),
            incident_id: INCIDENT_1.to_string(),
        })
    );
    assert_eq!(room_tenant_id(&p_room), Some(TENANT_1.to_string()));

    // Invalid room strings
    for bad in [
        "short",
        "not-a-valid-uuid-at-all-000000000000-Incident-Create",
        &format!("{TENANT_1}-Incident-Unknown"),
        &format!("{TENANT_1}--Create"),
        &format!("{TENANT_1}-Incident-Create-not-a-uuid"),
        &format!("{TENANT_1}-IncidentPostmortemDocument-not-a-uuid"),
    ] {
        assert_eq!(parse_room_id(bad), None, "{bad}");
    }

    // Payload validation
    let valid_listen = ListenToModelEventPayload {
        model_name: "Incident".to_string(),
        model_type: DatabaseType::Postgres,
        event_type: ModelEventType::Delete,
        tenant_id: TENANT_1.to_string(),
        model_id: None,
    };
    assert_eq!(
        valid_listen.target_room_id(),
        Some(format!("{TENANT_1}-Incident-Delete"))
    );
    assert_eq!(
        ListenToModelEventPayload {
            model_id: Some("bad-uuid".to_string()),
            ..valid_listen.clone()
        }
        .target_room_id(),
        None
    );
    assert_eq!(
        ListenToProjectUsagePayload {
            tenant_id: "bad".to_string()
        }
        .target_room_id(),
        None
    );

    // Postmortem base64 & size bounds: too large is not a request of its kind
    let big_b64 = STANDARD.encode(vec![1u8; MAX_POSTMORTEM_AWARENESS_BYTES + 1]);
    assert_eq!(
        PostmortemDocumentAwarenessRequest {
            tenant_id: TENANT_1.to_string(),
            incident_id: INCIDENT_1.to_string(),
            update: big_b64,
        }
        .validate(),
        Err(PostmortemDocumentRefusal::InvalidRequest)
    );
    assert_eq!(
        PostmortemDocumentUpdateRequest {
            tenant_id: TENANT_1.to_string(),
            incident_id: INCIDENT_1.to_string(),
            update: "".to_string(),
        }
        .validate(),
        Err(PostmortemDocumentRefusal::InvalidRequest)
    );
    assert_eq!(
        PostmortemDocumentJoinRequest {
            tenant_id: TENANT_1.to_string(),
            incident_id: INCIDENT_1.to_string(),
            state_vector: "!!!not-base64!!!".to_string(),
        }
        .validate(),
        Err(PostmortemDocumentRefusal::InvalidRequest)
    );
}

// ============================================================================
// 2. Access, Readers LRU, Audience Concurrency, Sessions, AccessChanges, Batcher
// ============================================================================

#[tokio::test]
async fn access_credentials_readers_lru_audience_sessions_and_batcher(
) -> Result<(), Box<dyn std::error::Error>> {
    // HandshakeCredentials extraction
    let mut headers = HeaderMap::new();
    headers.insert(
        http::header::COOKIE,
        HeaderValue::from_static(
            "user-token=cookie-tok; sso-11111111-1111-1111-1111-111111111111=sso-1; global-sso-token=g1; ignored",
        ),
    );
    headers.insert(
        http::header::AUTHORIZATION,
        HeaderValue::from_static("Bearer bearer-tok"),
    );
    headers.insert(
        "x-sso-tokens",
        HeaderValue::from_str(&format!(r#"{{"{TENANT_2}":"sso-2"}}"#))?,
    );
    headers.insert("x-global-sso-token", HeaderValue::from_static("g-hdr"));

    // The cookies come first, as UserMiddleware reads them.
    let creds = HandshakeCredentials::from_headers(&headers);
    assert_eq!(creds.access_token(), Some("cookie-tok"));
    assert_eq!(creds.sso_token_for(TENANT_1), Some("sso-1"));
    assert_eq!(creds.sso_token_for(TENANT_2), Some("sso-2"));
    assert_eq!(creds.global_sso_token.as_deref(), Some("g1"));

    // An x-sso-tokens header that is not JSON holds no sign-in (#12175).
    let mut csv_hdrs = HeaderMap::new();
    csv_hdrs.insert(
        "x-sso-tokens",
        HeaderValue::from_str(&format!("{TENANT_1}=csv-sso"))?,
    );
    let csv_creds = HandshakeCredentials::from_headers(&csv_hdrs);
    assert_eq!(csv_creds.sso_token_for(TENANT_1), None);

    // RealtimeReaders: 30s TTL + LRU eviction + forget_user / forget_project
    let clock = Arc::new(ManualRealtimeClock::new(1_700_000_000_000));
    let provider = MockAuthProvider::new(clock.clone());
    let readers = Arc::new(RealtimeReaders::with_config(30_000, 2, clock.clone()));
    let _ = RealtimeReaders::default();
    let _ = SystemRealtimeClock.now_ms();

    let id1 = RealtimeReaderIdentity {
        user_id: USER_1.to_string(),
        is_master_admin: false,
    };
    let id2 = RealtimeReaderIdentity {
        user_id: USER_2.to_string(),
        is_master_admin: false,
    };
    let id3 = RealtimeReaderIdentity {
        user_id: ADMIN_USER.to_string(),
        is_master_admin: true,
    };

    assert!(readers
        .get_reader(provider.as_ref(), &id1, TENANT_1)
        .await?
        .is_some());
    assert!(readers
        .get_reader(provider.as_ref(), &id2, TENANT_1)
        .await?
        .is_some());
    assert_eq!(provider.load_reader_calls.load(Ordering::SeqCst), 2);
    // Touch id1 so id2 becomes LRU, then insert id3 -> evicts id2!
    assert!(readers
        .get_reader(provider.as_ref(), &id1, TENANT_1)
        .await?
        .is_some());
    assert_eq!(provider.load_reader_calls.load(Ordering::SeqCst), 2);
    assert!(readers
        .get_reader(provider.as_ref(), &id3, TENANT_1)
        .await?
        .is_some());
    assert_eq!(readers.len(), 2);
    assert!(!readers.is_empty());

    // Advance past 30s TTL -> forces reload
    clock.advance_ms(31_000);
    assert!(readers
        .get_reader(provider.as_ref(), &id1, TENANT_1)
        .await?
        .is_some());
    assert_eq!(provider.load_reader_calls.load(Ordering::SeqCst), 4);
    readers.forget_user(USER_1, Some(TENANT_2)); // different project keeps entry
    assert_eq!(readers.len(), 2);
    readers.forget_user(USER_1, Some(TENANT_1));
    assert_eq!(readers.len(), 1);
    readers.forget_project(TENANT_1);
    assert!(readers.is_empty());
    readers.clear();

    // RealtimeAudience: deduplication across tabs + reads_every_record fast path + bounded concurrency + remember_as
    let audience = RealtimeAudience::with_limits(4, 2);
    let _ = RealtimeAudience::default();
    provider.read_delay_ms.store(15, Ordering::SeqCst);
    // USER_1 reads_every_record=true (0 get_readable_calls), USER_2 duplicated 5 times (only 1 read!)
    let mut identities = vec![id1.clone(), id1.clone()];
    for _ in 0..5 {
        identities.push(id2.clone());
    }
    let res = audience
        .get_readable_ids(
            provider.clone(),
            readers.clone(),
            AudienceQuery {
                tenant_id: TENANT_1,
                model_name: "Incident",
                identities: &identities,
                model_ids: &[INCIDENT_1.to_string(), INCIDENT_2.to_string()],
                remember_as: Some("postmortem-document-read"),
                include_deleted: false,
            },
        )
        .await;
    assert_eq!(provider.get_readable_calls.load(Ordering::SeqCst), 1);
    assert_eq!(res[&RealtimeReaders::key_for(&id1, TENANT_1)].len(), 2);
    assert_eq!(res[&RealtimeReaders::key_for(&id2, TENANT_1)].len(), 1);
    assert!(res[&RealtimeReaders::key_for(&id2, TENANT_1)].contains(INCIDENT_1));

    // Second call with same `remember_as` hits reader memoization -> 0 additional DB reads!
    let res2 = audience
        .get_readable_ids(
            provider.clone(),
            readers.clone(),
            AudienceQuery {
                tenant_id: TENANT_1,
                model_name: "Incident",
                identities: std::slice::from_ref(&id2),
                model_ids: &[INCIDENT_1.to_string(), INCIDENT_2.to_string()],
                remember_as: Some("postmortem-document-read"),
                include_deleted: false,
            },
        )
        .await;
    assert_eq!(provider.get_readable_calls.load(Ordering::SeqCst), 1);
    assert_eq!(res2[&RealtimeReaders::key_for(&id2, TENANT_1)].len(), 1);

    // Bounded per-project concurrency check (6 distinct restricted users, max_running_per_project = 2)
    let mut many_users = Vec::new();
    for i in 0..6 {
        let uid = format!("00000000-0000-0000-0000-00000000000{i}");
        provider
            .allowed_records
            .lock()
            .insert(uid.clone(), Some(HashSet::from([INCIDENT_1.to_string()])));
        many_users.push(RealtimeReaderIdentity {
            user_id: uid,
            is_master_admin: false,
        });
    }
    provider.peak_running_reads.store(0, Ordering::SeqCst);
    let _ = audience
        .get_readable_ids(
            provider.clone(),
            readers.clone(),
            AudienceQuery {
                tenant_id: TENANT_1,
                model_name: "Incident",
                identities: &many_users,
                model_ids: &[INCIDENT_1.to_string()],
                remember_as: None,
                include_deleted: false,
            },
        )
        .await;
    assert!(provider.peak_running_reads.load(Ordering::SeqCst) <= 2);
    provider.read_delay_ms.store(0, Ordering::SeqCst);

    // RealtimeSessions: ended LRU cap, 1h TTL expiry, session lengths shortening
    let sessions = RealtimeSessions::with_config(60_000, 3_600_000, 2, clock.clone());
    let _ = RealtimeSessions::default();
    let now = clock.now_ms();
    sessions.begin(
        "s1",
        RealtimeSocketSession {
            user_id: USER_1.to_string(),
            is_master_admin: false,
            session_id: Some(SESSION_1.to_string()),
            issued_at_ms: now - 10_000,
            expires_at_ms: now + 120_000,
            session_facts: Some(SessionFacts {
                signed_in_at_ms: now - 100_000,
                last_active_at_ms: now - 50_000,
                is_sso_sign_in: true,
            }),
        },
    );
    assert_eq!(sessions.live_count(), 1);
    // Apply idle timeout shorter than elapsed idle -> immediately ends s1
    let evicted = sessions.apply_session_lengths(Some(SessionLengths {
        standard: SessionLengthRule {
            length_ms: None,
            idle_timeout_ms: Some(30_000),
        },
        sso: SessionLengthRule {
            length_ms: Some(500_000),
            idle_timeout_ms: Some(30_000),
        },
    }));
    assert_eq!(evicted, vec!["s1".to_string()]);
    assert!(sessions.has_ended("s1"));

    // Ended LRU eviction + 1h TTL expiry
    sessions.end_where(Some(USER_1), &[]);
    sessions.end_where(Some(USER_2), &[]);
    assert_eq!(sessions.ended_count(), 2);
    sessions.end_where(Some(ADMIN_USER), &[]);
    assert_eq!(sessions.ended_count(), 2); // oldest evicted
    assert!(sessions.was_ended(ADMIN_USER, None, clock.now_ms()));
    assert!(!sessions.was_ended(ADMIN_USER, None, clock.now_ms() + 1000));
    clock.advance_ms(3_600_001);
    assert!(!sessions.was_ended(ADMIN_USER, None, clock.now_ms() - 3_600_001));

    // ModelEventBatcher: caps at MAX_WAITING_EVENTS and drains <= MAX_EVENTS_PER_DELIVERY
    let batcher = ModelEventBatcher::with_limits(100, 250);
    let _ = ModelEventBatcher::default();
    let bk = BatchKey {
        tenant_id: TENANT_1.to_string(),
        model_name: "Incident".to_string(),
        event_type: ModelEventType::Create,
        readers_before: None,
    };
    let mut accepted = 0;
    for i in 0..300 {
        if batcher.enqueue(bk.clone(), format!("id-{i}")) {
            accepted += 1;
        }
    }
    assert_eq!(accepted, 250);
    assert_eq!(batcher.waiting_count(), 250);
    assert_eq!(batcher.drain_next(&bk).len(), 100);
    assert_eq!(batcher.drain_next(&bk).len(), 100);
    assert_eq!(batcher.drain_next(&bk).len(), 50);
    assert_eq!(batcher.drain_next(&bk).len(), 0);

    Ok(())
}
