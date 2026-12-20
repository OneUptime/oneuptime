use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use futures::{SinkExt as _, StreamExt as _};
use http::{HeaderMap, HeaderValue, StatusCode};
use ou_cache::LocalCacheBackend;
use ou_realtime::*;
use parking_lot::Mutex;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::Message as ClientWsMessage;

const TENANT_1: &str = "11111111-1111-1111-1111-111111111111";
const TENANT_2: &str = "22222222-2222-2222-2222-222222222222";
const USER_1: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const USER_2: &str = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";
const ADMIN_USER: &str = "cccccccc-cccc-cccc-cccc-cccccccccccc";
const SESSION_1: &str = "dddddddd-dddd-dddd-dddd-dddddddddddd";
const INCIDENT_1: &str = "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee";
const INCIDENT_2: &str = "ffffffff-ffff-ffff-ffff-ffffffffffff";

/// Configurable mock auth provider simulating real OneUptime sessions, SSO, blocking,
/// per-record permissions, master-admin bypass, and postmortem access.
#[derive(Debug)]
struct MockAuthProvider {
    clock: Arc<dyn RealtimeClock>,
    blocked_projects: Mutex<HashSet<String>>,
    sso_required_projects: Mutex<HashSet<String>>,
    blocked_users: Mutex<HashSet<String>>,
    /// user_id -> allowed record IDs (None means `reads_every_record = true`)
    allowed_records: Mutex<HashMap<String, Option<HashSet<String>>>>,
    /// user_id -> PostmortemAccess
    postmortem_access: Mutex<HashMap<String, PostmortemAccess>>,
    session_lengths: Mutex<Option<SessionLengths>>,
    token_ttl_ms: AtomicUsize,
    fail_next_auth: AtomicBool,
    fail_next_session_lengths: AtomicBool,
    fail_next_get_readable: AtomicBool,
    fail_next_pm_access: AtomicBool,
    return_none_reader: AtomicBool,
    load_reader_calls: AtomicUsize,
    get_readable_calls: AtomicUsize,
    running_reads: AtomicUsize,
    peak_running_reads: AtomicUsize,
    read_delay_ms: AtomicUsize,
    /// How long a join or a recheck waits for its answer, in milliseconds.
    auth_delay_ms: AtomicUsize,
    /// How many joins and rechecks have asked.
    auth_calls: AtomicUsize,
}

impl MockAuthProvider {
    fn new(clock: Arc<dyn RealtimeClock>) -> Arc<Self> {
        let mut allowed = HashMap::new();
        allowed.insert(USER_1.to_string(), None); // reads every record
        allowed.insert(ADMIN_USER.to_string(), None);
        let mut u2_records = HashSet::new();
        u2_records.insert(INCIDENT_1.to_string());
        allowed.insert(USER_2.to_string(), Some(u2_records));

        let mut pm = HashMap::new();
        pm.insert(USER_1.to_string(), PostmortemAccess::ReadWrite);
        pm.insert(USER_2.to_string(), PostmortemAccess::ReadOnly);
        pm.insert(ADMIN_USER.to_string(), PostmortemAccess::ReadWrite);

        Arc::new(Self {
            clock,
            blocked_projects: Mutex::new(HashSet::new()),
            sso_required_projects: Mutex::new(HashSet::new()),
            blocked_users: Mutex::new(HashSet::new()),
            allowed_records: Mutex::new(allowed),
            postmortem_access: Mutex::new(pm),
            session_lengths: Mutex::new(None),
            token_ttl_ms: AtomicUsize::new(180_000),
            fail_next_auth: AtomicBool::new(false),
            fail_next_session_lengths: AtomicBool::new(false),
            fail_next_get_readable: AtomicBool::new(false),
            fail_next_pm_access: AtomicBool::new(false),
            return_none_reader: AtomicBool::new(false),
            load_reader_calls: AtomicUsize::new(0),
            get_readable_calls: AtomicUsize::new(0),
            running_reads: AtomicUsize::new(0),
            peak_running_reads: AtomicUsize::new(0),
            read_delay_ms: AtomicUsize::new(0),
            auth_delay_ms: AtomicUsize::new(0),
            auth_calls: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl RealtimeAuthProvider for MockAuthProvider {
    async fn authenticate_join(
        &self,
        creds: &HandshakeCredentials,
        tenant_id: &str,
        model_name: Option<&str>,
    ) -> Result<HandshakeAuthResult, AuthProviderError> {
        self.auth_calls.fetch_add(1, Ordering::SeqCst);
        let delay = self.auth_delay_ms.load(Ordering::SeqCst);
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay as u64)).await;
        }
        if self.fail_next_auth.swap(false, Ordering::SeqCst) {
            return Err(AuthProviderError("transient cache failure".to_string()));
        }
        let Some(token) = creds.access_token() else {
            return Ok(HandshakeAuthResult::AuthenticationRequired);
        };
        let (user_id, is_master_admin, session_id) = match token {
            "tok-user-1" => (USER_1, false, Some(SESSION_1.to_string())),
            "tok-user-2" => (
                USER_2,
                false,
                Some("99999999-9999-9999-9999-999999999999".to_string()),
            ),
            "tok-admin" => (ADMIN_USER, true, None),
            "tok-expired" => {
                let now = self.clock.now_ms();
                return Ok(HandshakeAuthResult::Allowed {
                    session: RealtimeSocketSession {
                        user_id: USER_1.to_string(),
                        is_master_admin: false,
                        session_id: None,
                        issued_at_ms: now.saturating_sub(10_000),
                        expires_at_ms: now.saturating_sub(1_000),
                        session_facts: None,
                    },
                    can_read_model: true,
                });
            }
            _ => return Ok(HandshakeAuthResult::AuthenticationRequired),
        };

        if self.blocked_users.lock().contains(user_id) {
            return Ok(HandshakeAuthResult::AuthenticationRequired);
        }

        let norm_tenant = tenant_id.to_ascii_lowercase();
        if self.sso_required_projects.lock().contains(&norm_tenant)
            && creds.sso_token_for(&norm_tenant).is_none()
            && creds.global_sso_token.is_none()
        {
            return Ok(HandshakeAuthResult::SsoRequired);
        }

        if !is_master_admin && self.blocked_projects.lock().contains(&norm_tenant) {
            return Ok(HandshakeAuthResult::NotAuthorized);
        }

        if !is_master_admin && norm_tenant == TENANT_2 {
            return Ok(HandshakeAuthResult::NotAuthorized);
        }

        let can_read_model = model_name != Some("ForbiddenModel");
        let now = self.clock.now_ms();
        let ttl = self.token_ttl_ms.load(Ordering::SeqCst) as u64;

        Ok(HandshakeAuthResult::Allowed {
            session: RealtimeSocketSession {
                user_id: user_id.to_string(),
                is_master_admin,
                session_id,
                issued_at_ms: now.saturating_sub(1_000),
                expires_at_ms: now.saturating_add(ttl),
                session_facts: Some(SessionFacts {
                    signed_in_at_ms: now.saturating_sub(5_000),
                    last_active_at_ms: now.saturating_sub(1_000),
                    is_sso_sign_in: false,
                }),
            },
            can_read_model,
        })
    }

    async fn load_reader(
        &self,
        identity: &RealtimeReaderIdentity,
        project_id: &str,
    ) -> Result<Option<RealtimeReader>, AuthProviderError> {
        self.load_reader_calls.fetch_add(1, Ordering::SeqCst);
        if self.return_none_reader.swap(false, Ordering::SeqCst) {
            return Ok(None);
        }
        if self.blocked_users.lock().contains(&identity.user_id) {
            return Ok(None);
        }
        let norm_proj = project_id.to_ascii_lowercase();
        if !identity.is_master_admin && self.blocked_projects.lock().contains(&norm_proj) {
            return Ok(None);
        }
        let key = RealtimeReaders::key_for(identity, project_id);
        Ok(Some(RealtimeReader::new(
            key,
            identity.clone(),
            norm_proj,
            identity.is_master_admin,
            vec!["team-1".to_string()],
        )))
    }

    async fn reads_every_record(&self, reader: &RealtimeReader, _model_name: &str) -> bool {
        self.allowed_records
            .lock()
            .get(&reader.identity.user_id)
            .is_some_and(Option::is_none)
    }

    async fn get_readable_ids(
        &self,
        reader: &RealtimeReader,
        _model_name: &str,
        model_ids: &[String],
        _include_deleted: bool,
    ) -> Result<Vec<String>, AuthProviderError> {
        let cur = self.running_reads.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak_running_reads.fetch_max(cur, Ordering::SeqCst);
        self.get_readable_calls.fetch_add(1, Ordering::SeqCst);

        let delay = self.read_delay_ms.load(Ordering::SeqCst);
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay as u64)).await;
        }
        self.running_reads.fetch_sub(1, Ordering::SeqCst);

        if self.fail_next_get_readable.swap(false, Ordering::SeqCst) {
            return Err(AuthProviderError("db read failure".to_string()));
        }

        let guard = self.allowed_records.lock();
        let allowed = match guard.get(&reader.identity.user_id) {
            Some(Some(set)) => model_ids
                .iter()
                .filter(|id| set.contains(&id.to_ascii_lowercase()))
                .cloned()
                .collect(),
            Some(None) => model_ids.to_vec(),
            None => Vec::new(),
        };
        Ok(allowed)
    }

    async fn check_postmortem_access(
        &self,
        reader: &RealtimeReader,
        _incident_id: &str,
    ) -> Result<PostmortemAccess, AuthProviderError> {
        if self.fail_next_pm_access.swap(false, Ordering::SeqCst) {
            return Err(AuthProviderError("pm access failure".to_string()));
        }
        Ok(self
            .postmortem_access
            .lock()
            .get(&reader.identity.user_id)
            .copied()
            .unwrap_or(PostmortemAccess::Denied))
    }

    async fn session_lengths(&self) -> Result<Option<SessionLengths>, AuthProviderError> {
        if self.fail_next_session_lengths.swap(false, Ordering::SeqCst) {
            return Err(AuthProviderError("session lengths db failure".to_string()));
        }
        Ok(*self.session_lengths.lock())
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

async fn connect_ws(
    port: u16,
    query: &str,
    cookie: Option<&str>,
    auth_header: Option<&str>,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    Box<dyn std::error::Error>,
> {
    let url = format!("ws://127.0.0.1:{port}{REALTIME_SOCKET_PATH}?{query}");
    let mut req = url.into_client_request()?;
    if let Some(c) = cookie {
        req.headers_mut()
            .insert(http::header::COOKIE, HeaderValue::from_str(c)?);
    }
    if let Some(a) = auth_header {
        req.headers_mut()
            .insert(http::header::AUTHORIZATION, HeaderValue::from_str(a)?);
    }
    let (ws, _) = tokio_tungstenite::connect_async(req).await?;
    Ok(ws)
}

async fn recv_text(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Result<String, Box<dyn std::error::Error>> {
    let frame = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await?
        .ok_or("ws closed")??;
    match frame {
        ClientWsMessage::Text(s) => Ok(s.to_string()),
        other => Err(format!("expected text frame, got {other:?}").into()),
    }
}

/// Finishes upgrading a long-polling session to the WebSocket `ws`: its probe, then `5`.
async fn upgrade(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Result<(), Box<dyn std::error::Error>> {
    ws.send(ClientWsMessage::Text("2probe".into())).await?;
    assert_eq!(recv_text(ws).await?, "3probe");
    ws.send(ClientWsMessage::Text("5".into())).await?;
    tokio::time::sleep(Duration::from_millis(20)).await;
    Ok(())
}

async fn handshake_socketio_ws(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Result<String, Box<dyn std::error::Error>> {
    let open_raw = recv_text(ws).await?;
    let EnginePacket::Open(open) = EnginePacket::decode(&open_raw)? else {
        return Err(format!("expected Engine Open, got {open_raw}").into());
    };
    ws.send(ClientWsMessage::Text("40".into())).await?;
    let conn_raw = recv_text(ws).await?;
    assert!(conn_raw.starts_with("40{\"sid\":"));
    Ok(open.sid)
}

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

    // AccessChange chunking (1250 session IDs -> 500 + 500 + 250) & validation
    let ids: Vec<String> = (0..1250)
        .map(|_| uuid::Uuid::new_v4().to_string())
        .collect();
    let chunks = AccessChange::SessionsEnded {
        user_id: Some(USER_1.to_string()),
        session_ids: Some(ids),
    }
    .split_for_publish();
    assert_eq!(chunks.len(), 3);
    assert!(chunks.iter().all(AccessChange::is_valid));
    assert!(!AccessChange::PermissionsChanged {
        user_id: None,
        project_id: None
    }
    .is_valid());
    assert!(!AccessChange::AccountChanged {
        user_id: "bad".to_string()
    }
    .is_valid());
    assert!(!AccessChange::SessionsEnded {
        user_id: None,
        session_ids: None
    }
    .is_valid());
    assert!(AccessChange::SessionLengthsChanged.is_valid());
    assert!(AccessChange::MasterApiKeyChanged.is_valid());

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
    assert!(bus1.is_ha_pubsub());
    let _ = format!("{bus1:?}");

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

    // Emit ProjectUsageChanged via Replica 2 -> ws1 on Replica 1 receives `{}` on `{tenantId}-ProjectUsage`!
    srv2.emit_project_usage_changed(TENANT_1).await;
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
    let aware = SocketPacket::event(
        client_events::POSTMORTEM_DOCUMENT_AWARENESS,
        json!({
            "tenantId": TENANT_1,
            "incidentId": INCIDENT_1,
            "update": STANDARD.encode(b"cursor-pos")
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

    // ProjectBlockChanged announced on Replica 1 -> evicts ws2 (member on Replica 2) with ProjectRoomsLeft,
    // while ws_admin (master admin) remains subscribed!
    provider
        .blocked_projects
        .lock()
        .insert(TENANT_1.to_string());
    srv1.announce_access_change(AccessChange::ProjectBlockChanged {
        project_id: TENANT_1.to_string(),
    })
    .await;
    let left_ws1 = recv_text(&mut ws1).await?;
    assert!(left_ws1.contains(server_events::PROJECT_ROOMS_LEFT));
    let left_ws2 = recv_text(&mut ws2).await?;
    assert!(left_ws2.contains(server_events::PROJECT_ROOMS_LEFT));
    // Unblock project so ws1 can rejoin
    provider.blocked_projects.lock().clear();
    srv1.announce_access_change(AccessChange::ProjectBlockChanged {
        project_id: TENANT_1.to_string(),
    })
    .await;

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
    srv2.announce_access_change(AccessChange::SignInRulesChanged {
        project_id: Some(TENANT_1.to_string()),
    })
    .await;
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

    // Announce SessionsEnded from Replica 2 -> Replica 1 immediately evicts ws1 with AuthenticationRequired!
    srv2.announce_access_change(AccessChange::SessionsEnded {
        user_id: None,
        session_ids: Some(vec![SESSION_1.to_string()]),
    })
    .await;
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
    srv1.announce_access_change(AccessChange::PermissionsChanged {
        user_id: Some(USER_2.to_string()),
        project_id: Some(TENANT_1.to_string()),
    })
    .await;
    srv1.announce_access_change(AccessChange::AccountChanged {
        user_id: USER_2.to_string(),
    })
    .await;
    srv1.announce_access_change(AccessChange::MasterApiKeyChanged)
        .await;
    srv1.announce_access_change(AccessChange::SessionLengthsChanged)
        .await;
    srv1.announce_access_change(AccessChange::ProjectUsageChanged {
        project_id: TENANT_1.to_string(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(srv1.master_api_key_invalidation_count(), 1);
    assert_eq!(srv2.master_api_key_invalidation_count(), 1);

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
    assert!(!server.bus().is_ha_pubsub());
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
    server.emit_project_usage_changed(TENANT_1).await;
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

    // Check diagnostics accessors & batch emit on single-node server
    assert!(server.connected_socket_count() >= 1);
    let _ = server.rooms().active_room_count();
    let _ = server.readers().len();
    let _ = server.sessions().live_count();
    server
        .emit_model_events_batch(
            TENANT_1,
            "Incident",
            ModelEventType::Update,
            &[INCIDENT_1.to_string(), INCIDENT_2.to_string()],
        )
        .await;

    watcher.abort();
    srv_handle.abort();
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

#[derive(Debug)]
struct FailingPostmortemStore {
    fail_open: AtomicBool,
}

#[async_trait]
impl PostmortemDocumentStore for FailingPostmortemStore {
    async fn open_document(
        &self,
        _tenant_id: &str,
        _incident_id: &str,
        _client_state_vector: &[u8],
    ) -> Result<(String, String), PostmortemDocumentRefusal> {
        if self.fail_open.load(Ordering::SeqCst) {
            Err(PostmortemDocumentRefusal::Failed)
        } else {
            Ok((STANDARD.encode(b"init"), STANDARD.encode(b"sv")))
        }
    }

    async fn apply_update(
        &self,
        _tenant_id: &str,
        _incident_id: &str,
        _update: &[u8],
        _editor_user_id: Option<&str>,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        Err(PostmortemDocumentRefusal::TooLarge)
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

    // 3. InMemory RealtimeBus subscribe_cluster & subscribe_access_changes
    let in_mem_bus = RealtimeBus::in_memory();
    let _ = format!("{in_mem_bus:?}");
    let mut c_rx = in_mem_bus.subscribe_cluster().await?;
    let a_rx = in_mem_bus.subscribe_access_changes().await?;
    in_mem_bus
        .publish_cluster(&ClusterMessage::ProjectUsage {
            origin: "remote-node".to_string(),
            tenant_id: TENANT_1.to_string(),
        })
        .await?;
    in_mem_bus
        .publish_access_change(AccessChange::MasterApiKeyChanged)
        .await?;
    let got_cluster = tokio::time::timeout(Duration::from_secs(1), c_rx.recv()).await?;
    assert!(matches!(
        got_cluster,
        Some(ClusterMessage::ProjectUsage { .. })
    ));
    // Self-origin access change filtered out; drop rx cleanly
    drop(a_rx);
    drop(c_rx);

    // 4. Server edge cases: StopListenToModelEvent, global SignInRulesChanged (project_id=None),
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
    let mut access_heard = 0;
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(300), access.recv()).await {
        access_heard += 1;
    }
    // What was missed is lost, as with a slow Redis subscriber; what is held still comes.
    assert!(
        cluster_heard > 0 && cluster_heard < 1_500,
        "{cluster_heard}"
    );
    assert!(access_heard > 0 && access_heard < 1_500, "{access_heard}");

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

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

fn session_with_facts(now: u64, facts: Option<SessionFacts>) -> RealtimeSocketSession {
    RealtimeSocketSession {
        user_id: USER_1.to_string(),
        is_master_admin: false,
        session_id: None,
        issued_at_ms: now,
        expires_at_ms: now + 10 * 60 * 1000,
        session_facts: facts,
    }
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

/// Waits until `done` holds, for at most three seconds.
async fn until(done: impl Fn() -> bool) -> Result<(), Box<dyn std::error::Error>> {
    for _ in 0..600 {
        if done() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Err("waited too long".into())
}

/// What a WebSocket hears until it has been quiet for `quiet_ms`.
async fn heard_until_quiet(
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

type ClientWs =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A WebSocket that joined "/" with `cookie`.
async fn connected(
    port: u16,
    cookie: &str,
) -> Result<(ClientWs, String), Box<dyn std::error::Error>> {
    let mut ws = connect_ws(port, "EIO=4&transport=websocket", Some(cookie), None).await?;
    let sid = handshake_socketio_ws(&mut ws).await?;
    Ok((ws, sid))
}

/// Sends `event` with `payload`, asking for an answer under `ack_id` if one is given.
async fn send_event(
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
    srv.emit_project_usage_changed(TENANT_1).await;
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
    srv.emit_project_usage_changed(TENANT_1).await;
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

    // Sessions over: an edit made on another replica reaches no one.
    provider
        .postmortem_access
        .lock()
        .insert(USER_2.to_string(), PostmortemAccess::ReadOnly);
    clock.advance_ms(200_000);
    let peer = srv.bus().peer_in_memory().ok_or("no peer")?;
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
    peer.publish_cluster(&ClusterMessage::ProjectUsage {
        origin: peer.node_id().to_string(),
        tenant_id: TENANT_1.to_string(),
    })
    .await?;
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
    srv.emit_project_usage_changed(TENANT_1).await;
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

/// An edit a page could make: a Yjs update writing `text` into a document of its own.
fn yjs_edit(text: &str) -> String {
    use yrs::{ReadTxn as _, Transact as _, XmlFragment as _};
    let doc = yrs::Doc::new();
    let fragment = doc.get_or_insert_xml_fragment(COLLABORATIVE_DOCUMENT_FIELD);
    let mut txn = doc.transact_mut();
    fragment.insert(&mut txn, 0, yrs::XmlTextPrelim::new(text));
    drop(txn);
    let update = doc
        .transact()
        .encode_state_as_update_v1(&yrs::StateVector::default());
    STANDARD.encode(update)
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
