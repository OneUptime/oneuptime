use super::*;

// ============================================================================
// Node parity: what each piece does, held to the Node code it ports
// ============================================================================

#[test]
fn an_access_change_names_ids_in_the_form_object_id_takes() {
    // ObjectID.isValidUUID: the hyphenated form, in any case, and nothing else.
    let account = |user_id: &str| AccessChange::AccountChanged {
        user_id: user_id.to_string(),
    };
    assert!(account(USER_1).is_valid());
    assert!(account(&USER_1.to_ascii_uppercase()).is_valid());
    for other_form in [
        USER_1.replace('-', ""),
        format!("{{{USER_1}}}"),
        format!("urn:uuid:{USER_1}"),
    ] {
        assert!(!account(&other_form).is_valid(), "{other_form}");
        assert!(!AccessChange::SessionsEnded {
            user_id: None,
            session_ids: Some(vec![other_form.clone()]),
        }
        .is_valid());
        assert!(!AccessChange::ProjectUsageChanged {
            project_id: other_form.clone(),
        }
        .is_valid());
    }
}

fn usage_message(origin: &str) -> ClusterMessage {
    ClusterMessage::ProjectUsage {
        origin: origin.to_string(),
        tenant_id: TENANT_1.to_string(),
    }
}

#[tokio::test]
async fn a_subscriber_that_falls_behind_keeps_its_subscription(
) -> Result<(), Box<dyn std::error::Error>> {
    let bus = RealtimeBus::in_memory();
    let peer = bus.peer_in_memory().ok_or("no peer")?;
    let mut cluster = bus.subscribe_cluster().await?;
    let mut access = bus.subscribe_access_changes().await?;

    // More than the in-memory channel holds, published before the subscriber reads any.
    for _ in 0..1_500 {
        peer.publish_cluster(&usage_message(peer.node_id())).await?;
        peer.publish_access_change(AccessChange::MasterApiKeyChanged)
            .await?;
    }
    let mut cluster_heard = 0;
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(300), cluster.recv()).await {
        cluster_heard += 1;
    }
    let (mut access_heard, mut said_that_some_was_missed) = (0, false);
    while let Ok(Some(change)) =
        tokio::time::timeout(Duration::from_millis(300), access.recv()).await
    {
        match change {
            AccessChange::AllAccessChanged => said_that_some_was_missed = true,
            _ => access_heard += 1,
        }
    }
    // What was missed is lost, as with a slow Redis subscriber; what is held still comes. That
    // some changes of access were missed is said: anything may have changed.
    assert!(
        cluster_heard > 0 && cluster_heard < 1_500,
        "{cluster_heard}"
    );
    assert!(access_heard > 0 && access_heard < 1_500, "{access_heard}");
    assert!(said_that_some_was_missed);

    // And the subscription goes on.
    peer.publish_cluster(&usage_message(peer.node_id())).await?;
    peer.publish_access_change(AccessChange::SessionLengthsChanged)
        .await?;
    let next = tokio::time::timeout(Duration::from_secs(3), cluster.recv()).await?;
    assert_eq!(next, Some(usage_message(peer.node_id())));
    let next = tokio::time::timeout(Duration::from_secs(3), access.recv()).await?;
    assert_eq!(next, Some(AccessChange::SessionLengthsChanged));
    Ok(())
}

#[test]
fn with_no_session_lengths_a_session_still_ends_thirty_days_after_its_last_use() {
    // getSessionEnd(facts, null): no rule, so the default idle timeout of 30 days.
    let clock = Arc::new(ManualRealtimeClock::new(100 * DAY_MS));
    let now = clock.now_ms();
    let sessions = RealtimeSessions::with_config(60_000, 3_600_000, 10, clock.clone());
    let idle_too_long = SessionFacts {
        signed_in_at_ms: now - 40 * DAY_MS,
        last_active_at_ms: now - 31 * DAY_MS,
        is_sso_sign_in: false,
    };
    let in_use = SessionFacts {
        last_active_at_ms: now - DAY_MS,
        ..idle_too_long
    };
    sessions.begin("idle", session_with_facts(now, Some(idle_too_long)));
    sessions.begin("in-use", session_with_facts(now, Some(in_use)));
    assert_eq!(
        sessions.apply_session_lengths(None),
        vec!["idle".to_string()]
    );
    assert!(sessions.has_ended("idle"));
    assert!(sessions.get_active_session("in-use").is_some());
}

/// A provider that lets every join in with one session, under fixed session lengths.
#[derive(Debug)]
struct FixedSessionProvider {
    session: RealtimeSocketSession,
    lengths: Option<SessionLengths>,
    /// Ends socket "s" while a join is decided, as the session watcher or an access change
    /// may.
    ends_meanwhile: Option<Arc<RealtimeSessions>>,
}

#[async_trait]
impl RealtimeAuthProvider for FixedSessionProvider {
    async fn authenticate_join(
        &self,
        _creds: &HandshakeCredentials,
        _tenant_id: &str,
        _model_name: Option<&str>,
    ) -> Result<HandshakeAuthResult, AuthProviderError> {
        if let Some(sessions) = &self.ends_meanwhile {
            sessions.end_socket("s");
        }
        Ok(HandshakeAuthResult::Allowed {
            session: self.session.clone(),
            can_read_model: true,
        })
    }

    async fn load_reader(
        &self,
        _identity: &RealtimeReaderIdentity,
        _project_id: &str,
    ) -> Result<Option<RealtimeReader>, AuthProviderError> {
        Ok(None)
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
        Ok(Vec::new())
    }

    async fn session_lengths(&self) -> Result<Option<SessionLengths>, AuthProviderError> {
        Ok(self.lengths)
    }
}

#[tokio::test]
async fn a_join_is_held_to_node_s_session_length_rules() -> Result<(), Box<dyn std::error::Error>> {
    let clock = Arc::new(ManualRealtimeClock::new(100 * DAY_MS));
    let now = clock.now_ms();
    let join = |session: RealtimeSocketSession, lengths: Option<SessionLengths>| {
        let sessions = Arc::new(RealtimeSessions::with_config(
            60_000,
            3_600_000,
            10,
            clock.clone(),
        ));
        let access = RealtimeJoinAccess::new(
            Arc::new(FixedSessionProvider {
                session,
                lengths,
                ends_meanwhile: None,
            }),
            sessions.clone(),
        );
        async move {
            let outcome = access
                .authorize_join("s", &HandshakeCredentials::default(), TENANT_1, None)
                .await;
            (outcome, sessions.get_active_session("s"))
        }
    };

    // No lengths set: idle for 31 days is too long, as getSessionEnd(facts, null) says.
    let idle = SessionFacts {
        signed_in_at_ms: now - 40 * DAY_MS,
        last_active_at_ms: now - 31 * DAY_MS,
        is_sso_sign_in: false,
    };
    let (outcome, _) = join(session_with_facts(now, Some(idle)), None).await;
    assert_eq!(outcome, JoinOutcome::AuthenticationRequired);

    // A session whose token says nothing of it ends with its token.
    let (outcome, kept) = join(session_with_facts(now, None), None).await;
    assert_eq!(outcome, JoinOutcome::Joined);
    assert_eq!(kept.map(|s| s.expires_at_ms), Some(now + 10 * 60 * 1000));

    // Lengths that end the session after its token leave the token's end; earlier ones win.
    let recent = SessionFacts {
        signed_in_at_ms: now - 60_000,
        last_active_at_ms: now - 1_000,
        is_sso_sign_in: false,
    };
    let rule = |length_ms: Option<u64>, idle_timeout_ms: Option<u64>| SessionLengthRule {
        length_ms,
        idle_timeout_ms,
    };
    let standard_only = |standard| SessionLengths {
        standard,
        sso: SessionLengthRule::default(),
    };
    let (_, kept) = join(
        session_with_facts(now, Some(recent)),
        Some(standard_only(rule(Some(DAY_MS), None))),
    )
    .await;
    assert_eq!(kept.map(|s| s.expires_at_ms), Some(now + 10 * 60 * 1000));
    let (outcome, kept) = join(
        session_with_facts(now, Some(recent)),
        Some(standard_only(rule(Some(120_000), None))),
    )
    .await;
    assert_eq!(outcome, JoinOutcome::Joined);
    assert_eq!(kept.map(|s| s.expires_at_ms), Some(now + 60_000));

    // An SSO sign-in follows the SSO rule alone: with no length of its own it has none,
    // whatever the standard one says, and its own idle timeout applies.
    let sso = SessionFacts {
        is_sso_sign_in: true,
        ..recent
    };
    let apart = SessionLengths {
        standard: rule(Some(30_000), Some(30_000)),
        sso: rule(None, Some(300_000)),
    };
    assert_eq!(apart.session_end_ms(&sso), now - 1_000 + 300_000);
    assert_eq!(apart.session_end_ms(&recent), now - 60_000 + 30_000);
    assert_eq!(
        SessionLengths::default().session_end_ms(&recent),
        now - 1_000 + DEFAULT_SESSION_IDLE_TIMEOUT_MS
    );
    let (outcome, _) = join(session_with_facts(now, Some(sso)), Some(apart)).await;
    assert_eq!(outcome, JoinOutcome::Joined);
    Ok(())
}

fn handshake(
    lines: &[(&'static str, &[u8])],
) -> Result<HandshakeCredentials, Box<dyn std::error::Error>> {
    let mut headers = HeaderMap::new();
    for (name, value) in lines {
        headers.append(*name, HeaderValue::from_bytes(value)?);
    }
    Ok(HandshakeCredentials::from_headers(&headers))
}

#[test]
fn a_handshake_is_read_as_the_api_reads_a_request() -> Result<(), Box<dyn std::error::Error>> {
    let token =
        |lines: &[(&'static str, &[u8])]| -> Result<Option<String>, Box<dyn std::error::Error>> {
            Ok(handshake(lines)?.access_token().map(str::to_string))
        };
    // getAccessTokenFromExpressRequest: the user-token cookie first, then "Bearer <token>".
    assert_eq!(
        token(&[
            ("cookie", b"user-token=from-cookie"),
            ("authorization", b"Bearer from-header")
        ])?,
        Some("from-cookie".to_string())
    );
    assert_eq!(
        token(&[("authorization", b"Bearer from-header")])?,
        Some("from-header".to_string())
    );
    // An empty cookie is no token, so the header is read.
    assert_eq!(
        token(&[
            ("cookie", b"user-token=\"\""),
            ("authorization", b"Bearer from-header")
        ])?,
        Some("from-header".to_string())
    );
    // "Bearer " exactly, and the rest as it is.
    assert_eq!(token(&[("authorization", b"bearer from-header")])?, None);
    assert_eq!(
        token(&[("authorization", b"Bearer  spaced")])?,
        Some(" spaced".to_string())
    );
    assert_eq!(token(&[("authorization", b"Bearer ")])?, None);
    // The first Authorization header, as Node keeps it.
    assert_eq!(
        token(&[
            ("authorization", b"Bearer first"),
            ("authorization", b"Bearer second")
        ])?,
        Some("first".to_string())
    );

    // cookie-parser: lines joined, the first value of a name wins, spaces and one pair of
    // quotes go, %-escapes are decoded where they can be, pairs without "=" are skipped.
    assert_eq!(
        token(&[
            ("cookie", b"theme=dark; user-token=one"),
            ("cookie", b"user-token=two")
        ])?,
        Some("one".to_string())
    );
    assert_eq!(
        token(&[("cookie", b"flag; user-token=\t\"a%20b\" ")])?,
        Some("a b".to_string())
    );
    assert_eq!(
        token(&[("cookie", b"user-token=a%zzb")])?,
        Some("a%zzb".to_string())
    );
    assert_eq!(
        token(&[("cookie", b"user-token=%E9")])?,
        Some("%E9".to_string())
    );
    assert_eq!(
        token(&[("cookie", b"user-token=%C3%A9")])?,
        Some("\u{e9}".to_string())
    );
    assert_eq!(token(&[("cookie", b"user-token=\"")])?, None);
    // A byte past ASCII elsewhere in the header is read as Latin-1, not a reason to drop it.
    assert_eq!(
        token(&[("cookie", b"name=caf\xe9; user-token=tok")])?,
        Some("tok".to_string())
    );

    // The global SSO sign-in: its cookie first, then x-global-sso-token.
    let global =
        |lines: &[(&'static str, &[u8])]| -> Result<Option<String>, Box<dyn std::error::Error>> {
            Ok(handshake(lines)?.global_sso_token)
        };
    assert_eq!(
        global(&[
            ("cookie", b"global-sso-token=cookie"),
            ("x-global-sso-token", b"header")
        ])?,
        Some("cookie".to_string())
    );
    assert_eq!(
        global(&[("x-global-sso-token", b"header")])?,
        Some("header".to_string())
    );
    assert_eq!(global(&[("x-global-sso-token", b"")])?, None);

    // Project SSO sign-ins: sso-<project> cookies, then x-sso-tokens, a JSON object whose
    // string values are sign-ins; a header that is not one holds none.
    let creds = handshake(&[
        (
            "cookie",
            format!("sso-{TENANT_1}=from-cookie; sso-=nameless").as_bytes(),
        ),
        (
            "x-sso-tokens",
            format!(r#"{{"{TENANT_2}": "from-header", "{USER_1}": 5, "{USER_2}": ""}}"#).as_bytes(),
        ),
    ])?;
    assert_eq!(creds.sso_token_for(TENANT_1), Some("from-cookie"));
    assert_eq!(
        creds.sso_token_for(&TENANT_2.to_ascii_uppercase()),
        Some("from-header")
    );
    assert_eq!(creds.sso_tokens.len(), 2);
    let not_json = handshake(&[("x-sso-tokens", format!("{TENANT_1}=token").as_bytes())])?;
    assert!(not_json.sso_tokens.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_join_whose_socket_ends_while_it_is_decided_is_refused(
) -> Result<(), Box<dyn std::error::Error>> {
    // Realtime.admitToRoom: hasEnded is read again right before the session is kept.
    let clock = Arc::new(ManualRealtimeClock::new(100 * DAY_MS));
    let now = clock.now_ms();
    let sessions = Arc::new(RealtimeSessions::with_config(60_000, 3_600_000, 10, clock));
    let access = RealtimeJoinAccess::new(
        Arc::new(FixedSessionProvider {
            session: session_with_facts(now, None),
            lengths: None,
            ends_meanwhile: Some(sessions.clone()),
        }),
        sessions.clone(),
    );
    let outcome = access
        .authorize_join("s", &HandshakeCredentials::default(), TENANT_1, None)
        .await;
    assert_eq!(outcome, JoinOutcome::AuthenticationRequired);
    assert!(sessions.get_active_session("s").is_none());
    assert_eq!(sessions.live_count(), 0);
    Ok(())
}

/// A document whose reading outlasts the reader's session: every session of `USER_1` ends
/// while it is read.
#[derive(Debug)]
struct EndsTheSessionWhileOpening {
    sessions: Arc<RealtimeSessions>,
}

#[async_trait]
impl PostmortemDocumentStore for EndsTheSessionWhileOpening {
    async fn open_document(
        &self,
        _tenant_id: &str,
        _incident_id: &str,
        _client_state_vector: &[u8],
    ) -> Result<(String, String), PostmortemDocumentRefusal> {
        self.sessions.end_where(Some(USER_1), &[]);
        Ok((STANDARD.encode(b"the postmortem"), STANDARD.encode(b"sv")))
    }

    async fn apply_update(
        &self,
        _tenant_id: &str,
        _incident_id: &str,
        _update: &[u8],
        _editor_user_id: Option<&str>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        Ok(true)
    }
}

#[tokio::test]
async fn a_postmortem_whose_reader_s_session_ends_while_it_is_read_is_not_handed_over(
) -> Result<(), Box<dyn std::error::Error>> {
    let clock = Arc::new(ManualRealtimeClock::new(1_700_000_000_000));
    let sessions = Arc::new(RealtimeSessions::with_config(
        60_000,
        3_600_000,
        100,
        clock.clone(),
    ));
    let srv = RealtimeServer::with_components(
        MockAuthProvider::new(clock.clone()),
        RealtimeBus::in_memory(),
        Arc::new(RealtimeReaders::with_config(30_000, 100, clock)),
        sessions.clone(),
        Arc::new(EndsTheSessionWhileOpening { sessions }),
    );
    let (port, handle) = spawn_server(srv.clone()).await?;
    let mut ws = connect_ws(
        port,
        "EIO=4&transport=websocket",
        Some("user-token=tok-user-1"),
        None,
    )
    .await?;
    let sid = handshake_socketio_ws(&mut ws).await?;
    ws.send(ClientWsMessage::Text(
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: Some(1),
            event: client_events::JOIN_POSTMORTEM_DOCUMENT.to_string(),
            args: vec![json!({"tenantId": TENANT_1, "incidentId": INCIDENT_1, "stateVector": ""})],
        }
        .encode_engine_frame()
        .into(),
    ))
    .await?;
    // "Ended as the page joined, or while the document was read: never kept."
    let answer = recv_text(&mut ws).await?;
    assert!(answer.contains("AuthenticationRequired"), "{answer}");
    assert!(
        !answer.contains(&STANDARD.encode(b"the postmortem")),
        "{answer}"
    );
    let room = postmortem_document_room_id(TENANT_1, INCIDENT_1);
    assert!(!srv.rooms().is_in_room(&sid, &room));
    handle.abort();
    Ok(())
}

/// Whether the server closed a WebSocket after it was sent `frames`, and what it said before.
/// A socket still open answers the join sent after them.
async fn ws_after(
    port: u16,
    join_namespace_first: bool,
    frames: Vec<ClientWsMessage>,
) -> Result<(bool, Vec<String>), Box<dyn std::error::Error>> {
    let mut ws = connect_ws(
        port,
        "EIO=4&transport=websocket",
        Some("user-token=tok-user-1"),
        None,
    )
    .await?;
    if join_namespace_first {
        handshake_socketio_ws(&mut ws).await?;
    } else {
        recv_text(&mut ws).await?;
    }
    for frame in frames {
        ws.send(frame).await?;
    }
    let still_there = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(1),
        event: client_events::LISTEN_TO_PROJECT_USAGE.to_string(),
        args: vec![json!({ "tenantId": TENANT_1 })],
    };
    // A closed socket may refuse it.
    let _ = ws
        .send(ClientWsMessage::Text(
            still_there.encode_engine_frame().into(),
        ))
        .await;
    let mut heard = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(3), ws.next()).await? {
            Some(Ok(ClientWsMessage::Text(text))) if text.starts_with("431") => {
                return Ok((false, heard))
            }
            Some(Ok(ClientWsMessage::Text(text))) => heard.push(text.to_string()),
            Some(Ok(ClientWsMessage::Close(_))) | Some(Err(_)) | None => return Ok((true, heard)),
            Some(Ok(_)) => {}
        }
    }
}

#[tokio::test]
async fn a_packet_engine_io_or_socket_io_refuses_closes_the_connection(
) -> Result<(), Box<dyn std::error::Error>> {
    let provider = MockAuthProvider::new(Arc::new(SystemRealtimeClock));
    let srv = RealtimeServer::new(provider.clone());
    let (port, handle) = spawn_server(srv.clone()).await?;
    let text = |s: &str| ClientWsMessage::Text(s.to_string().into());

    // As socket.io 4.8.1 answers each.
    for (frame, closes) in [
        // engine.io: a packet it cannot read, and a ping (in Engine.IO 4 the server pings).
        (text("x"), true),
        (text(""), true),
        (text("bAQID"), true),
        (ClientWsMessage::Binary(vec![1, 2, 3].into()), true),
        (text("2"), true),
        (text("2probe"), true),
        (text("3"), false),
        (text("5"), false),
        (text("6"), false),
        (text("0{}"), false),
        // socket.io: a packet it cannot read, and one that does not fit the namespace.
        (text("4x"), true),
        (text("42{\"a\":1}"), true),
        (text("42[]"), true),
        (text("40"), true),
        (text("44{}"), true),
        (text("42/admin,[\"ListenToProjectUsage\"]"), true),
        (text("41/admin,"), true),
        (text("431[{}]"), false),
    ] {
        let label = format!("{frame:?}");
        let (closed, _) = ws_after(port, true, vec![frame]).await?;
        assert_eq!(closed, closes, "{label}");
    }
    // A namespace there is not is refused, and the connection stays.
    let (closed, heard) = ws_after(port, true, vec![text("40/admin,")]).await?;
    assert!(!closed);
    assert_eq!(
        heard,
        vec!["44/admin,{\"message\":\"Invalid namespace\"}".to_string()]
    );
    // An event before the namespace is joined.
    let (closed, _) = ws_after(port, false, Vec::new()).await?;
    assert!(closed);

    // The probe of an upgrade is answered until the upgrade is done; then it is a ping.
    let http = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{port}{REALTIME_SOCKET_PATH}");
    let open_polling = || async {
        let open = http
            .get(format!("{base}?EIO=4&transport=polling"))
            .header("cookie", "user-token=tok-user-1")
            .send()
            .await?
            .text()
            .await?;
        match EnginePacket::decode(&open)? {
            EnginePacket::Open(open) => Ok::<String, Box<dyn std::error::Error>>(open.sid),
            other => Err(format!("expected an open, got {other:?}").into()),
        }
    };
    let sid = open_polling().await?;
    let mut upgraded = connect_ws(
        port,
        &format!("EIO=4&transport=websocket&sid={sid}"),
        None,
        None,
    )
    .await?;
    upgraded.send(text("2probe")).await?;
    assert_eq!(recv_text(&mut upgraded).await?, "3probe");
    upgraded.send(text("5")).await?;
    upgraded.send(text("2probe")).await?;
    let after = tokio::time::timeout(Duration::from_secs(3), upgraded.next()).await?;
    assert!(
        matches!(
            after,
            None | Some(Err(_)) | Some(Ok(ClientWsMessage::Close(_)))
        ),
        "{after:?}"
    );

    // Over long-polling, a body holding a packet that ends the connection ends it before any
    // message of the body is dispatched, as socket.io dispatches them a tick later; one that
    // socket.io cannot read ends it after the messages before it. The answer is "ok" all the
    // same.
    let join = SocketPacket::Event {
        namespace: "/".to_string(),
        ack_id: Some(1),
        event: client_events::LISTEN_TO_PROJECT_USAGE.to_string(),
        args: vec![json!({ "tenantId": TENANT_1 })],
    }
    .encode_engine_frame();
    let sep = ENGINE_IO_POLLING_SEPARATOR;
    for (join_namespace_first, body, join_asked) in [
        (false, format!("40{sep}{join}{sep}x").into_bytes(), false),
        (true, format!("{join}{sep}x").into_bytes(), false),
        (true, format!("{join}{sep}2").into_bytes(), false),
        (true, format!("{join}{sep}1").into_bytes(), false),
        (true, format!("{join}{sep}4x").into_bytes(), true),
        (true, format!("{join}{sep}40").into_bytes(), true),
        (false, Vec::new(), false),
        (false, vec![0xff, 0xfe], false),
        (false, b"2probe".to_vec(), false),
    ] {
        let sid = open_polling().await?;
        let post = format!("{base}?EIO=4&transport=polling&sid={sid}");
        if join_namespace_first {
            http.post(&post).body("40").send().await?;
            let joined = http.get(&post).send().await?.text().await?;
            assert!(joined.starts_with("40{"), "{joined}");
        }
        provider.fail_next_auth.store(true, Ordering::SeqCst);
        let answer = http.post(&post).body(body.clone()).send().await?;
        assert_eq!(answer.status(), StatusCode::OK);
        assert_eq!(
            answer.headers().get(http::header::CONTENT_TYPE),
            Some(&HeaderValue::from_static("text/html"))
        );
        assert_eq!(answer.text().await?, "ok");
        let next = http.get(&post).send().await?;
        assert_eq!(next.status(), StatusCode::BAD_REQUEST, "{body:?}");
        assert_eq!(
            provider.fail_next_auth.load(Ordering::SeqCst),
            !join_asked,
            "{body:?}"
        );
    }
    provider.fail_next_auth.store(false, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(srv.connected_socket_count(), 0);
    handle.abort();
    Ok(())
}

#[tokio::test]
async fn a_socket_io_packet_is_read_as_socket_io_parser_reads_it(
) -> Result<(), Box<dyn std::error::Error>> {
    // isPayloadValid: an event named by a number or a string socket.io does not keep for itself;
    // an ACK's array, with or without an id; a CONNECT's object; a DISCONNECT's nothing.
    assert_eq!(
        SocketPacket::decode("2[1,{\"a\":1}]")?,
        SocketPacket::Event {
            namespace: "/".to_string(),
            ack_id: None,
            event: "1".to_string(),
            args: vec![json!({"a": 1})],
        }
    );
    assert_eq!(
        SocketPacket::decode("3[]")?,
        SocketPacket::Ack {
            namespace: "/".to_string(),
            ack_id: None,
            args: Vec::new(),
        }
    );
    assert_eq!(SocketPacket::ack(3, json!(1)).encode(), "33[1]");
    let answers_nothing = SocketPacket::Ack {
        namespace: "/".to_string(),
        ack_id: None,
        args: vec![json!(1)],
    };
    assert_eq!(answers_nothing.encode(), "3[1]");
    for refused in [
        "2[\"disconnect\"]",
        "2[\"connect_error\"]",
        "2[\"newListener\"]",
        "2[true]",
        "2[null]",
        "0[]",
        "0\"x\"",
        "1{}",
        "4[]",
        "31{}",
    ] {
        assert!(
            matches!(
                SocketPacket::decode(refused),
                Err(ProtocolError::MalformedSocketPacket(_))
            ),
            "{refused}"
        );
    }
    assert_eq!(
        SocketPacket::decode("4\"refused\"")?,
        SocketPacket::ConnectError {
            namespace: "/".to_string(),
            data: json!("refused"),
        }
    );

    // And so the connection: as socket.io 4.8.1 answers each.
    let provider = MockAuthProvider::new(Arc::new(SystemRealtimeClock));
    let srv = RealtimeServer::new(provider);
    let (port, handle) = spawn_server(srv.clone()).await?;
    let text = |s: &str| ClientWsMessage::Text(s.to_string().into());
    for (frame, closes) in [
        ("42[1]", false),
        ("42[1.5]", false),
        ("43[]", false),
        ("42[\"disconnect\"]", true),
        ("42[\"newListener\"]", true),
        ("42[true]", true),
    ] {
        let (closed, _) = ws_after(port, true, vec![text(frame)]).await?;
        assert_eq!(closed, closes, "{frame}");
    }
    let (closed, _) = ws_after(port, false, vec![text("40[]")]).await?;
    assert!(closed);
    let (closed, heard) = ws_after(port, false, vec![text("40{\"token\":\"x\"}")]).await?;
    assert!(!closed);
    assert!(
        heard
            .first()
            .is_some_and(|answer| answer.starts_with("40{\"sid\":")),
        "{heard:?}"
    );
    handle.abort();
    Ok(())
}

#[test]
fn a_realtime_request_is_read_as_node_reads_it() {
    // ObjectID.isValidUUID: the hyphenated form, in any case, as sent: no other form, no spaces.
    let listen = ListenToModelEventPayload {
        model_name: "Incident".to_string(),
        model_type: DatabaseType::Postgres,
        event_type: ModelEventType::Create,
        tenant_id: TENANT_1.to_string(),
        model_id: None,
    };
    let other_forms = [
        TENANT_1.replace('-', ""),
        format!("{{{TENANT_1}}}"),
        format!("urn:uuid:{TENANT_1}"),
        format!(" {TENANT_1}"),
        format!("{TENANT_1} "),
    ];
    for other in &other_forms {
        let tenant = ListenToModelEventPayload {
            tenant_id: other.clone(),
            ..listen.clone()
        };
        assert_eq!(tenant.target_room_id(), None, "{other}");
        let record = ListenToModelEventPayload {
            model_id: Some(other.clone()),
            ..listen.clone()
        };
        assert_eq!(record.target_room_id(), None, "{other}");
        let usage = ListenToProjectUsagePayload {
            tenant_id: other.clone(),
        };
        assert_eq!(usage.target_room_id(), None, "{other}");
        let leave = PostmortemDocumentLeaveRequest {
            tenant_id: other.clone(),
            incident_id: INCIDENT_1.to_string(),
        };
        assert_eq!(leave.target_room_id(), None, "{other}");
        let join = PostmortemDocumentJoinRequest {
            tenant_id: TENANT_1.to_string(),
            incident_id: other.clone(),
            state_vector: String::new(),
        };
        assert_eq!(
            join.validate(),
            Err(PostmortemDocumentRefusal::InvalidRequest),
            "{other}"
        );
    }
    // The model's room is named as asked (getRoomId), the record's with its id in lower case.
    let upper = TENANT_1.to_ascii_uppercase();
    let shouted = ListenToModelEventPayload {
        tenant_id: upper.clone(),
        model_id: Some(INCIDENT_1.to_ascii_uppercase()),
        ..listen.clone()
    };
    assert_eq!(
        shouted.target_room_id(),
        Some(format!("{upper}-Incident-Create-{INCIDENT_1}"))
    );
    // A model's name is the provider's to judge (hasPermissionsByModelName), as sent.
    let unnamed = ListenToModelEventPayload {
        model_name: String::new(),
        ..listen.clone()
    };
    assert_eq!(
        unnamed.target_room_id(),
        Some(format!("{TENANT_1}--Create"))
    );
    let spaced = ListenToModelEventPayload {
        model_name: " Incident".to_string(),
        ..listen
    };
    assert_eq!(
        spaced.target_room_id(),
        Some(format!("{TENANT_1}- Incident-Create"))
    );

    // isBase64 and getBase64DecodedLength: padded standard base64 of at most the size, else
    // the request is not one (InvalidRequest); the last character's unused bits may be set.
    let awareness = |update: String| {
        PostmortemDocumentAwarenessRequest {
            tenant_id: TENANT_1.to_string(),
            incident_id: INCIDENT_1.to_string(),
            update,
        }
        .validate()
    };
    assert_eq!(
        awareness("AB==".to_string()).map(|(_, _, bytes)| bytes),
        Ok(vec![0])
    );
    for refused in [
        STANDARD.encode(vec![1u8; MAX_POSTMORTEM_AWARENESS_BYTES + 1]),
        "A".repeat(4 * (MAX_POSTMORTEM_AWARENESS_BYTES / 3 + 2)),
        "AB".to_string(),
        "A===".to_string(),
        "AB=A".to_string(),
    ] {
        assert_eq!(
            awareness(refused.clone()).map(|(_, _, bytes)| bytes.len()),
            Err(PostmortemDocumentRefusal::InvalidRequest),
            "{}",
            refused.len()
        );
    }
    assert_eq!(
        awareness(STANDARD.encode(vec![1u8; MAX_POSTMORTEM_AWARENESS_BYTES]))
            .map(|(_, _, bytes)| bytes.len()),
        Ok(MAX_POSTMORTEM_AWARENESS_BYTES)
    );
}

#[test]
fn a_room_is_its_project_s_by_the_id_its_name_begins_with() {
    // Realtime.getTenantIdOfRoom: the room's first 36 characters, an id, then "-" and more.
    // Whatever follows: a model's name is the page's to choose.
    let odd_rooms = [
        format!("{TENANT_1}--Create"),
        format!("{TENANT_1}-A-Create-B-Create"),
        format!("{}-Incident-Create", TENANT_1.to_ascii_uppercase()),
    ];
    for room in &odd_rooms {
        assert_eq!(room_tenant_id(room), Some(TENANT_1.to_string()), "{room}");
    }
    for no_project in [
        format!("{TENANT_1}-"),
        format!("{TENANT_1}x-Incident-Create"),
        "lobby".to_string(),
        format!("{}-Incident-Create", TENANT_1.replace('-', "")),
    ] {
        assert_eq!(room_tenant_id(&no_project), None, "{no_project}");
    }

    // A room the server names parses to its kind, which names its project alike.
    let upper = TENANT_1.to_ascii_uppercase();
    for room in [
        model_room_id(&upper, "Incident", ModelEventType::Create),
        model_room_id(&upper, "Incident", ModelEventType::Update),
        model_room_id(&upper, "Incident", ModelEventType::Delete),
        record_room_id(&upper, "Incident", INCIDENT_1),
        project_usage_room_id(&upper),
        postmortem_document_room_id(&upper, INCIDENT_1),
    ] {
        let parsed = parse_room_id(&room);
        assert_eq!(
            parsed.map(|parsed| parsed.tenant_id_lower()),
            Some(TENANT_1.to_string()),
            "{room}"
        );
    }

    let registry = ActiveRoomRegistry::default();
    for room in &odd_rooms {
        registry.join("s", room);
    }
    registry.join("s", "lobby");
    assert_eq!(registry.projects_of_socket("s"), vec![TENANT_1.to_string()]);
    assert_eq!(
        registry.sockets_in_project(Some(TENANT_1)),
        vec!["s".to_string()]
    );
    let mut left = registry.leave_project_rooms("s", TENANT_1);
    left.sort();
    let mut expected = odd_rooms.to_vec();
    expected.sort();
    assert_eq!(left, expected);
    assert!(registry.is_in_room("s", "lobby"));
    assert!(registry.projects_of_socket("s").is_empty());
}
