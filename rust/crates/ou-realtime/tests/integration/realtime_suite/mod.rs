mod access_taken_away;
mod branch_coverage;
mod multi_replica_and_transport;
mod node_parity_events;
mod node_parity_sessions;
mod protocol_and_access;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use futures::{SinkExt as _, StreamExt as _};
use http::{HeaderMap, HeaderValue, StatusCode};
use ou_base_api::{announce_access_change, ACCESS_CHANGES_CHANNEL};
use ou_cache::LocalCacheBackend;
use ou_db_pg::AccessChange;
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
use yrs::{ReadTxn as _, Transact as _, XmlFragment as _};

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

/// An edit a page could make: a Yjs update writing `text` into a document of its own.
fn yjs_edit(text: &str) -> String {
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
