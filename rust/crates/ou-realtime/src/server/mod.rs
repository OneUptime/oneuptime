//! Wire-compatible Socket.IO v4 / Engine.IO v4 Axum server mounted at
//! `/realtime/socket` (WebSocket + HTTP long-polling transports, room lifecycle,
//! session expiry/renewal, and multi-replica HA fan-out).

pub(super) use crate::access::{
    AccessChange, AudienceQuery, HandshakeAuthResult, HandshakeCredentials, JoinRefusal,
    PostmortemAccess, RealtimeAudience, RealtimeAuthProvider, RealtimeJoinAccess,
    RealtimeReaderIdentity, RealtimeReaders, RealtimeSessions,
};
pub(super) use crate::bus::{
    tag_of, waiting_events, ActiveRoomRegistry, BatchKey, ClusterMessage, EngineAnswer,
    ModelEventBatcher, ReadersBeforeAnswer, RealtimeBus,
};
#[cfg(any(test, feature = "testkit"))]
use crate::postmortem::InMemoryPostmortemDocumentStore;
pub(super) use crate::postmortem::{
    read_awareness_update, with_awareness_person, write_awareness_left, write_awareness_update,
    AwarenessOwnershipStore, PostmortemDocumentKnownState, PostmortemDocumentStore,
    PostmortemSettleResult, PostmortemWriteBack, ReleasedRoomAwareness,
    MAX_POSTMORTEM_DOCUMENTS_PER_SETTLE_RUN, POSTMORTEM_AWARENESS_CLAIM_REFRESH_INTERVAL_MS,
    POSTMORTEM_EDITING_SESSION_IDLE_MS, POSTMORTEM_SESSION_CLOSE_GRACE_MS,
    POSTMORTEM_WRITE_BACK_MAX_WAIT_MS, POSTMORTEM_WRITE_BACK_QUIET_MS,
};
pub(super) use crate::protocol::{
    EngineOpenPayload, EnginePacket, SocketPacket, DEFAULT_MAX_PAYLOAD_BYTES,
    DEFAULT_PING_INTERVAL_MS, DEFAULT_PING_TIMEOUT_MS, ENGINE_IO_POLLING_SEPARATOR,
    ENGINE_IO_VERSION,
};
pub(super) use crate::rooms::{
    client_events, model_room_id, postmortem_document_room_id, project_usage_room_id,
    record_room_id, room_tenant_id, server_events, JoinAnswer, JoinOutcome,
    ListenToModelEventPayload, ListenToProjectUsagePayload, ModelEventType, ModelEventWirePayload,
    PostmortemDocumentAwarenessRequest, PostmortemDocumentEvent, PostmortemDocumentEventKind,
    PostmortemDocumentJoinAnswer, PostmortemDocumentJoinRequest, PostmortemDocumentLeaveRequest,
    PostmortemDocumentRefusal, PostmortemDocumentUpdateAnswer, PostmortemDocumentUpdateRequest,
    ProjectTenantPayload,
};
pub(super) use axum::body::Body;
pub(super) use axum::extract::ws::rejection::WebSocketUpgradeRejection;
pub(super) use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
pub(super) use axum::extract::{Query, State};
pub(super) use axum::http::{header, HeaderMap, StatusCode};
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::routing::get;
pub(super) use axum::Router;
pub(super) use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
pub(super) use base64::Engine as _;
pub(super) use chrono::{Duration as ChronoDuration, Utc};
pub(super) use futures::StreamExt as _;
pub(super) use ou_admin::realtime_connections::{
    RealtimeConnectionCounts, RealtimeConnectionErrorKind, RealtimeTransport,
};
pub(super) use ou_cache::CacheBackend;
pub(super) use ou_runtime::app_metrics::realtime::{
    self as live_updates, count_events, observe_live_updates, EventOutcome, LiveUpdatesNow,
};
pub(super) use parking_lot::Mutex;
pub(super) use serde::Deserialize;
pub(super) use serde_json::{json, Value};
pub(super) use std::collections::{HashMap, HashSet, VecDeque};
pub(super) use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
pub(super) use std::sync::{Arc, Weak};
pub(super) use std::time::{Duration, Instant};
pub(super) use tokio::sync::{mpsc, oneshot, Notify};
pub(super) use uuid::Uuid;

mod transport;

use transport::*;

/// Default Socket.IO / Engine.IO mount path matching OneUptime Nginx & client config.
pub const REALTIME_SOCKET_PATH: &str = "/realtime/socket";

/// Default maximum outbound Engine.IO packets buffered per socket before the
/// stalled connection is disconnected.
pub const DEFAULT_MAX_OUTBOUND_QUEUE_LEN: usize = 1_024;

/// Default maximum distinct rooms a single socket may join simultaneously.
pub const DEFAULT_MAX_ROOMS_PER_SOCKET: usize = 1_000;

/// Per-socket payload, outbound queue, and room membership caps enforced by
/// [`RealtimeServer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SocketLimits {
    /// Maximum inbound HTTP long-polling body or WebSocket frame/message size in bytes.
    pub max_payload_bytes: usize,
    /// Maximum outbound Engine.IO packets buffered per socket before disconnecting it.
    pub max_outbound_queue_len: usize,
    /// Maximum distinct rooms a single socket may subscribe to simultaneously.
    pub max_rooms_per_socket: usize,
}

impl Default for SocketLimits {
    fn default() -> Self {
        Self {
            max_payload_bytes: DEFAULT_MAX_PAYLOAD_BYTES,
            max_outbound_queue_len: DEFAULT_MAX_OUTBOUND_QUEUE_LEN,
            max_rooms_per_socket: DEFAULT_MAX_ROOMS_PER_SOCKET,
        }
    }
}

/// How a server keeps its Engine.IO sessions: engine.io's `pingInterval`, `pingTimeout` and
/// `upgradeTimeout`, and how long a request relayed to the replica holding its session waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineTimings {
    /// How often a page is pinged (engine.io's `pingInterval`).
    pub ping_interval: Duration,
    /// How long a page has to answer a ping before its session is closed (`pingTimeout`).
    pub ping_timeout: Duration,
    /// How long a WebSocket has to finish upgrading a long-polling session (`upgradeTimeout`).
    pub upgrade_timeout: Duration,
    /// How long a request relayed to the replica holding its session waits for the answer,
    /// beyond what a poll waits there.
    pub relay_timeout: Duration,
}

impl Default for EngineTimings {
    fn default() -> Self {
        Self {
            ping_interval: Duration::from_millis(DEFAULT_PING_INTERVAL_MS),
            ping_timeout: Duration::from_millis(DEFAULT_PING_TIMEOUT_MS),
            upgrade_timeout: Duration::from_secs(10),
            relay_timeout: Duration::from_secs(10),
        }
    }
}

/// Timing configuration for collaborative postmortem write-back and editing session closing
/// (Node's `PostmortemCollaboration` and `PostmortemDocument:Settle` timings, #14118).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostmortemWriteBackTimings {
    /// Quiet debounce before writing settled edits back to `Incident.postmortemNote` (3s).
    pub quiet_delay: Duration,
    /// Maximum wait while typing continuously before writing back anyway (20s).
    pub max_wait: Duration,
    /// Idle duration before an editing session closes (2 minutes).
    pub session_idle: Duration,
    /// Extra grace added to the local session-close timer (1s).
    pub session_grace: Duration,
    /// Periodic sweep interval for orphaned unsettled documents when started via
    /// [`RealtimeServerBuilder::start`] (60s by default; `None` disables the sweep).
    pub settle_sweep_interval: Option<Duration>,
}

impl Default for PostmortemWriteBackTimings {
    fn default() -> Self {
        Self {
            quiet_delay: Duration::from_millis(POSTMORTEM_WRITE_BACK_QUIET_MS),
            max_wait: Duration::from_millis(POSTMORTEM_WRITE_BACK_MAX_WAIT_MS),
            session_idle: Duration::from_millis(POSTMORTEM_EDITING_SESSION_IDLE_MS),
            session_grace: Duration::from_millis(POSTMORTEM_SESSION_CLOSE_GRACE_MS),
            settle_sweep_interval: Some(Duration::from_secs(60)),
        }
    }
}

#[derive(Debug)]
struct ScheduledWriteBack {
    generation: u64,
    first_scheduled_at: tokio::time::Instant,
    handle: tokio::task::JoinHandle<()>,
}

#[derive(Debug)]
struct ScheduledSessionClose {
    generation: u64,
    handle: tokio::task::JoinHandle<()>,
}

/// Where a connected client's packets go: its WebSocket, or the queue its next poll takes.
#[derive(Debug)]
enum SocketSink {
    WebSocket(mpsc::Sender<EnginePacket>),
    Polling(VecDeque<EnginePacket>),
}

impl SocketSink {
    /// The packets waiting for a poll, taken: none to take once the socket moved to a
    /// WebSocket.
    fn take_queued(&mut self) -> Option<Vec<EnginePacket>> {
        match self {
            SocketSink::Polling(queue) => Some(queue.drain(..).collect()),
            SocketSink::WebSocket(_) => None,
        }
    }
}

/// What a poll finds.
enum Waiting {
    /// The packets that waited (none, maybe).
    Packets(Vec<EnginePacket>),
    /// The socket moved to a WebSocket, which sends them itself.
    Moved,
    /// The socket is closed.
    Closed,
}

#[derive(Debug)]
struct ConnectedSocket {
    socket_id: String,
    creds: HandshakeCredentials,
    sink: Mutex<SocketSink>,
    max_outbound_queue_len: usize,
    connected_namespace: Mutex<bool>,
    /// Wakes a waiting poll: packets came, the socket moved to a WebSocket, or it closed.
    wakeup: Notify,
    /// A pong came.
    pong: Notify,
    /// Wakes the WebSocket carrying the socket once it is closed.
    closing: Notify,
    closed: AtomicBool,
    /// A WebSocket is probing to carry the socket.
    upgrading: AtomicBool,
    /// It connected on long-polling, and was counted so: its move to a
    /// WebSocket is counted too (Node's `socket.conn.once("upgrade")`).
    connected_on_polling: AtomicBool,
}

impl ConnectedSocket {
    fn new(
        socket_id: String,
        creds: HandshakeCredentials,
        sink: SocketSink,
        max_outbound_queue_len: usize,
    ) -> Self {
        Self {
            socket_id,
            creds,
            sink: Mutex::new(sink),
            max_outbound_queue_len: max_outbound_queue_len.max(1),
            connected_namespace: Mutex::new(false),
            wakeup: Notify::new(),
            pong: Notify::new(),
            closing: Notify::new(),
            closed: AtomicBool::new(false),
            upgrading: AtomicBool::new(false),
            connected_on_polling: AtomicBool::new(false),
        }
    }

    fn send_engine(&self, packet: EnginePacket) {
        if self.is_closed() {
            return;
        }
        let overflowed = {
            let mut sink = self.sink.lock();
            match &mut *sink {
                SocketSink::WebSocket(tx) => {
                    matches!(tx.try_send(packet), Err(mpsc::error::TrySendError::Full(_)))
                }
                SocketSink::Polling(queue) => {
                    if queue.len() >= self.max_outbound_queue_len {
                        queue.clear();
                        true
                    } else {
                        queue.push_back(packet);
                        false
                    }
                }
            }
        };
        if overflowed {
            self.close();
        } else {
            self.wakeup.notify_waiters();
        }
    }

    /// What waits for a poll, taken.
    fn take_waiting(&self) -> Waiting {
        if self.is_closed() {
            return Waiting::Closed;
        }
        let queued = self.sink.lock().take_queued();
        queued.map_or(Waiting::Moved, Waiting::Packets)
    }

    fn is_polling(&self) -> bool {
        matches!(*self.sink.lock(), SocketSink::Polling(_))
    }

    /// Claims a long-polling socket's move to a WebSocket for one probe, as engine.io lets one
    /// probe at a time upgrade a session: whether it was the socket's to claim.
    fn claim_upgrade(&self) -> bool {
        self.is_polling() && !self.upgrading.swap(true, Ordering::SeqCst)
    }

    /// Moves a long-polling socket to the WebSocket `out`, which sends what waited first; a
    /// poll waiting is let go.
    fn move_to_websocket(&self, out: mpsc::Sender<EnginePacket>) {
        let overflowed = {
            let mut sink = self.sink.lock();
            let waiting = sink.take_queued().unwrap_or_default();
            let mut overflow = false;
            // A noop was for a poll only, to let it go.
            for packet in waiting.into_iter().filter(|p| *p != EnginePacket::Noop) {
                if matches!(
                    out.try_send(packet),
                    Err(mpsc::error::TrySendError::Full(_))
                ) {
                    overflow = true;
                    break;
                }
            }
            *sink = SocketSink::WebSocket(out);
            overflow
        };
        if overflowed {
            self.close();
        } else {
            self.wakeup.notify_waiters();
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.wakeup.notify_waiters();
        self.closing.notify_waiters();
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn send_socket_packet(&self, packet: &SocketPacket) {
        self.send_engine(EnginePacket::Message(packet.encode()));
    }

    fn emit_event(&self, event: &str, payload: Value) {
        self.send_socket_packet(&SocketPacket::event(event, payload));
    }

    fn send_ack(&self, ack_id: Option<u64>, reply: Value) {
        if let Some(id) = ack_id {
            self.send_socket_packet(&SocketPacket::ack(id, reply));
        }
    }
}

/// Answers a request to follow records with `outcome`, counted (`recordJoin`).
fn answer_join(sock: &ConnectedSocket, ack_id: Option<u64>, outcome: JoinOutcome) {
    live_updates::count_join(outcome.as_str());
    sock.send_ack(ack_id, json!(JoinAnswer { outcome }));
}

/// Waiter state for a relayed Engine.IO polling request: `accepted` fires once the target
/// replica confirms it holds `sid`, and `answered` carries its final HTTP response.
#[derive(Debug)]
pub(super) struct RelayWaiter {
    pub(super) accepted: Option<oneshot::Sender<()>>,
    pub(super) answered: oneshot::Sender<EngineAnswer>,
}

/// Wrapper providing `Debug` for an optional `CacheBackend` backing cross-replica polling
/// session existence checks.
#[derive(Clone)]
pub(super) struct SessionCache(pub(super) Arc<dyn CacheBackend>);

impl std::fmt::Debug for SessionCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionCache(..)")
    }
}

/// A relayed request's wait for its answer, given up however the request ends: answered,
/// timed out, or left by its client.
struct PendingRelay<'a> {
    relays: &'a Mutex<HashMap<String, RelayWaiter>>,
    request_id: String,
}

impl<'a> PendingRelay<'a> {
    fn new(
        relays: &'a Mutex<HashMap<String, RelayWaiter>>,
        request_id: String,
        accepted: oneshot::Sender<()>,
        answered: oneshot::Sender<EngineAnswer>,
    ) -> Self {
        relays.lock().insert(
            request_id.clone(),
            RelayWaiter {
                accepted: Some(accepted),
                answered,
            },
        );
        Self { relays, request_id }
    }
}

impl Drop for PendingRelay<'_> {
    fn drop(&mut self) {
        self.relays.lock().remove(&self.request_id);
    }
}

/// How long a server keeps who could read a write's records before it
/// ([`ClusterMessage::ReadersBefore`]): the writer waits at most
/// [`BEFORE_WRITE_DECISION_TIMEOUT`](crate::events::BEFORE_WRITE_DECISION_TIMEOUT) for it, and
/// the write's events follow at once; one whose write failed is let go at this age.
pub const READERS_BEFORE_KEPT_FOR: Duration = Duration::from_secs(60);

/// Who among a server's pages could read a write's records before it was made: the records
/// each reader ([`RealtimeReaders::key_for`]) could read then.
#[derive(Debug)]
struct ReadersBefore {
    at: Instant,
    readable: HashMap<String, HashSet<String>>,
}

/// The pages of this server listening for some records, and which of them each reader may read.
struct Listeners {
    /// Each socket listening, with the rooms of these records it is in.
    sockets: HashMap<String, Vec<String>>,
    /// Each socket's reader.
    identities: HashMap<String, RealtimeReaderIdentity>,
    /// What each reader ([`RealtimeReaders::key_for`]) may read of the records.
    readable: HashMap<String, HashSet<String>>,
}

/// Shared state powering a `RealtimeServer` instance (one per replica).
#[derive(Debug)]
pub struct RealtimeServer {
    provider: Arc<dyn RealtimeAuthProvider>,
    postmortem_store: Arc<dyn PostmortemDocumentStore>,
    readers: Arc<RealtimeReaders>,
    audience: Arc<RealtimeAudience>,
    sessions: Arc<RealtimeSessions>,
    join_access: Arc<RealtimeJoinAccess>,
    rooms: Arc<ActiveRoomRegistry>,
    batcher: Arc<ModelEventBatcher>,
    bus: RealtimeBus,
    sockets: Mutex<HashMap<String, Arc<ConnectedSocket>>>,
    timings: EngineTimings,
    limits: SocketLimits,
    postmortem_timings: PostmortemWriteBackTimings,
    relays: Mutex<HashMap<String, RelayWaiter>>,
    /// Whether `start_cluster_listeners` has subscribed to the cluster bus.
    cluster_listening: AtomicBool,
    /// Replica tags (`RealtimeBus::node_tag`) seen alive on this cluster.
    known_peers: Mutex<HashSet<String>>,
    /// Woken when a peer announces itself or welcomes this replica.
    peers_notify: Notify,
    /// Active HTTP long-polling session IDs held by sibling replicas.
    remote_polling_sessions: Mutex<HashMap<String, Instant>>,
    /// Woken when a sibling replica announces an opened polling session.
    polling_sessions_notify: Notify,
    /// Optional shared cache (e.g., Valkey) used to verify polling `sid` existence prior to relay.
    session_cache: Option<SessionCache>,
    /// Who among its pages could read the records of a write before it was made, by the
    /// question's id ([`ClusterMessage::ReadersBefore`]), until the write's events are told.
    readers_before: Mutex<HashMap<String, ReadersBefore>>,
    /// Per-(socket_id, room_id) known server state from join time, cleared after first edit (#14117).
    postmortem_known: Mutex<HashMap<(String, String), PostmortemDocumentKnownState>>,
    /// Per-room Yjs awareness client-ID ownership store backed by shared Valkey when attached
    /// (with local fallback), preventing cross-replica cursor spoofing and enabling
    /// `write_awareness_left` broadcasts on room leave, eviction, or socket disconnect (#12071, #12109).
    postmortem_awareness: Arc<AwarenessOwnershipStore>,
    /// Periodic TTL refresh task for live Valkey awareness claims, aborted on drop.
    awareness_refresh_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Debounced write-back timers keyed by lowercased `incident_id` (#14118).
    write_back_timers: Mutex<HashMap<String, ScheduledWriteBack>>,
    /// Idle editing-session settle timers keyed by lowercased `incident_id` (#14118).
    session_timers: Mutex<HashMap<String, ScheduledSessionClose>>,
    timer_generation: AtomicU64,
    master_api_key_invalidations: AtomicU64,
    /// Where the connections it refuses and takes are counted.
    connection_counts: Mutex<Option<Arc<RealtimeConnectionCounts>>>,
}

impl Drop for RealtimeServer {
    fn drop(&mut self) {
        if let Some(handle) = self.awareness_refresh_task.get_mut().take() {
            handle.abort();
        }
        for (_, timer) in self.write_back_timers.get_mut().drain() {
            timer.handle.abort();
        }
        for (_, timer) in self.session_timers.get_mut().drain() {
            timer.handle.abort();
        }
    }
}

/// Builds the [`RealtimeServer`] a deployment runs from its three parts: the auth provider
/// (`PgRealtimeAuthProvider`), the postmortem document store (`PgPostmortemDocumentStore`) and
/// the bus (`RealtimeBus::with_pubsub` over Valkey for several replicas, in memory for one).
#[derive(Debug)]
pub struct RealtimeServerBuilder {
    provider: Arc<dyn RealtimeAuthProvider>,
    postmortem_store: Arc<dyn PostmortemDocumentStore>,
    bus: RealtimeBus,
    timings: EngineTimings,
    limits: SocketLimits,
    postmortem_timings: PostmortemWriteBackTimings,
    session_tick: Duration,
    connection_counts: Option<Arc<RealtimeConnectionCounts>>,
    session_cache: Option<SessionCache>,
    awareness_cache: Option<SessionCache>,
    awareness_key_prefix: Option<String>,
    awareness_ttl: Option<Duration>,
    awareness_refresh_interval: Duration,
}

impl RealtimeServerBuilder {
    /// A server of `provider`, `postmortem_store` and `bus`, keeping its sessions as engine.io
    /// does by default.
    pub fn new(
        provider: Arc<dyn RealtimeAuthProvider>,
        postmortem_store: Arc<dyn PostmortemDocumentStore>,
        bus: RealtimeBus,
    ) -> Self {
        Self {
            provider,
            postmortem_store,
            bus,
            timings: EngineTimings::default(),
            limits: SocketLimits::default(),
            postmortem_timings: PostmortemWriteBackTimings::default(),
            session_tick: Duration::from_secs(1),
            connection_counts: None,
            session_cache: None,
            awareness_cache: None,
            awareness_key_prefix: None,
            awareness_ttl: None,
            awareness_refresh_interval: Duration::from_millis(
                POSTMORTEM_AWARENESS_CLAIM_REFRESH_INTERVAL_MS,
            ),
        }
    }

    /// Attaches a shared cache (such as Valkey) for fast active polling-session checks before
    /// relaying long-polling requests across replicas (and for cross-replica Yjs awareness
    /// ownership unless [`Self::awareness_cache`] overrides it).
    #[must_use]
    pub fn session_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.session_cache = Some(SessionCache(cache));
        self
    }

    /// Attaches an explicit shared cache (such as Valkey) backing collaborative postmortem Yjs
    /// awareness ownership across replicas (#12109).
    #[must_use]
    pub fn awareness_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.awareness_cache = Some(SessionCache(cache));
        self
    }

    /// Overrides the Valkey key prefix for Yjs awareness ownership claims (for isolated tests).
    #[must_use]
    pub fn awareness_key_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.awareness_key_prefix = Some(prefix.into());
        self
    }

    /// Overrides the Valkey TTL for Yjs awareness ownership claims.
    #[must_use]
    pub fn awareness_ttl(mut self, ttl: Duration) -> Self {
        self.awareness_ttl = Some(ttl);
        self
    }

    /// Overrides the periodic refresh interval for live Valkey Yjs awareness claims.
    #[must_use]
    pub fn awareness_refresh_interval(mut self, interval: Duration) -> Self {
        if !interval.is_zero() {
            self.awareness_refresh_interval = interval;
        }
        self
    }

    /// Counts the connections it refuses, by why, and those it takes, by
    /// transport, where OneUptime Health reads them (#12776, #12976).
    #[must_use]
    pub fn connection_counts(mut self, counts: Arc<RealtimeConnectionCounts>) -> Self {
        self.connection_counts = Some(counts);
        self
    }

    /// Keeps its Engine.IO sessions by `timings`.
    #[must_use]
    pub fn timings(mut self, timings: EngineTimings) -> Self {
        self.timings = timings;
        self
    }

    /// Configures per-socket payload, outbound queue, and room membership caps.
    #[must_use]
    pub fn socket_limits(mut self, limits: SocketLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Configures collaborative postmortem write-back and session-close timings.
    #[must_use]
    pub fn postmortem_timings(mut self, timings: PostmortemWriteBackTimings) -> Self {
        self.postmortem_timings = timings;
        self
    }

    /// Looks for sessions to renew or end every `every` once started (every second by default).
    #[must_use]
    pub fn session_tick(mut self, every: Duration) -> Self {
        self.session_tick = every;
        self
    }

    /// The server, not yet listening to its bus.
    pub fn build(self) -> Arc<RealtimeServer> {
        let resolved_awareness_cache: Option<Arc<dyn CacheBackend>> = self
            .awareness_cache
            .as_ref()
            .map(|c| Arc::clone(&c.0))
            .or_else(|| self.session_cache.as_ref().map(|c| Arc::clone(&c.0)))
            .or_else(|| {
                self.connection_counts
                    .as_ref()
                    .map(|counts| counts.valkey() as Arc<dyn CacheBackend>)
            });
        let mut awareness_store = match resolved_awareness_cache {
            Some(cache) => AwarenessOwnershipStore::with_cache(cache),
            None => AwarenessOwnershipStore::new_local(),
        };
        if let Some(prefix) = self.awareness_key_prefix {
            awareness_store = awareness_store.with_key_prefix(prefix);
        }
        if let Some(ttl) = self.awareness_ttl {
            awareness_store = awareness_store.with_ttl(ttl);
        }
        let server = RealtimeServer::assemble(
            self.provider,
            self.bus,
            (
                Arc::new(RealtimeReaders::new()),
                Arc::new(RealtimeSessions::new()),
            ),
            self.postmortem_store,
            self.timings,
            self.limits,
            self.postmortem_timings,
            self.session_cache,
            Arc::new(awareness_store),
        );
        *server.connection_counts.lock() = self.connection_counts;
        server
    }

    /// The server, listening to its bus and watching its sessions: mount
    /// [`RealtimeServer::router`], and build the database layer's emitter with
    /// `RealtimeModelEventEmitter::new` of the same bus.
    ///
    /// # Errors
    ///
    /// When the bus cannot be subscribed to.
    pub async fn start(self) -> Result<Arc<RealtimeServer>, ou_cache::CacheError> {
        let session_tick = self.session_tick;
        let settle_sweep = self.postmortem_timings.settle_sweep_interval;
        let awareness_refresh = self.awareness_refresh_interval;
        let server = self.build();
        server.start_cluster_listeners().await?;
        server.spawn_session_watcher(session_tick);
        if server.postmortem_awareness.has_shared_cache() {
            let handle = server.spawn_awareness_refresh_watcher(awareness_refresh);
            *server.awareness_refresh_task.lock() = Some(handle);
        }
        if let Some(interval) = settle_sweep {
            server.spawn_postmortem_settle_watcher(interval);
        }
        Ok(server)
    }
}

impl RealtimeServer {
    /// Creates an in-memory `RealtimeServer` (Tokio broadcast bus, in-memory postmortem store)
    /// for tests. Production servers use [`RealtimeServerBuilder`].
    #[cfg(any(test, feature = "testkit"))]
    pub fn new(provider: Arc<dyn RealtimeAuthProvider>) -> Arc<Self> {
        Self::with_components(
            provider,
            RealtimeBus::in_memory(),
            Arc::new(RealtimeReaders::new()),
            Arc::new(RealtimeSessions::new()),
            Arc::new(InMemoryPostmortemDocumentStore::default()),
        )
    }

    /// Creates a `RealtimeServer` with explicit bus (e.g. `RealtimeBus::with_pubsub` for HA),
    /// reader cache, session tracker, and postmortem store.
    pub fn with_components(
        provider: Arc<dyn RealtimeAuthProvider>,
        bus: RealtimeBus,
        readers: Arc<RealtimeReaders>,
        sessions: Arc<RealtimeSessions>,
        postmortem_store: Arc<dyn PostmortemDocumentStore>,
    ) -> Arc<Self> {
        Self::assemble(
            provider,
            bus,
            (readers, sessions),
            postmortem_store,
            EngineTimings::default(),
            SocketLimits::default(),
            PostmortemWriteBackTimings::default(),
            None,
            Arc::new(AwarenessOwnershipStore::new_local()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn assemble(
        provider: Arc<dyn RealtimeAuthProvider>,
        bus: RealtimeBus,
        (readers, sessions): (Arc<RealtimeReaders>, Arc<RealtimeSessions>),
        postmortem_store: Arc<dyn PostmortemDocumentStore>,
        timings: EngineTimings,
        limits: SocketLimits,
        postmortem_timings: PostmortemWriteBackTimings,
        session_cache: Option<SessionCache>,
        postmortem_awareness: Arc<AwarenessOwnershipStore>,
    ) -> Arc<Self> {
        let join_access = Arc::new(RealtimeJoinAccess::new(provider.clone(), sessions.clone()));
        let server = Arc::new(Self {
            provider,
            postmortem_store,
            readers,
            audience: Arc::new(RealtimeAudience::new()),
            sessions,
            join_access,
            rooms: Arc::new(ActiveRoomRegistry::new()),
            batcher: Arc::new(ModelEventBatcher::new()),
            bus,
            sockets: Mutex::new(HashMap::new()),
            timings,
            limits,
            postmortem_timings,
            relays: Mutex::new(HashMap::new()),
            cluster_listening: AtomicBool::new(false),
            known_peers: Mutex::new(HashSet::new()),
            peers_notify: Notify::new(),
            remote_polling_sessions: Mutex::new(HashMap::new()),
            polling_sessions_notify: Notify::new(),
            session_cache,
            readers_before: Mutex::new(HashMap::new()),
            postmortem_known: Mutex::new(HashMap::new()),
            postmortem_awareness,
            awareness_refresh_task: Mutex::new(None),
            write_back_timers: Mutex::new(HashMap::new()),
            session_timers: Mutex::new(HashMap::new()),
            timer_generation: AtomicU64::new(0),
            master_api_key_invalidations: AtomicU64::new(0),
            connection_counts: Mutex::new(None),
        });
        // What it holds, read each time the metrics are sent (`registerRealtimeGauges`): the
        // server built last, as a process runs one.
        let observed = Arc::downgrade(&server);
        observe_live_updates(move || {
            let server = observed.upgrade()?;
            Some(LiveUpdatesNow {
                connections: server.connected_socket_count(),
                rooms: server.rooms().scope_count(),
                pending_events: waiting_events(),
            })
        });
        server
    }

    /// One connection refused, for `kind` (engine.io's `connection_error`).
    fn count_refusal(&self, kind: RealtimeConnectionErrorKind) {
        let counts = self.connection_counts.lock().clone();
        if let Some(counts) = counts {
            counts.record_refusal(kind);
        }
    }

    /// One connection taken on `transport`, or its upgrade: in the metrics, and in what the
    /// health page reads.
    fn count_connection(&self, transport: RealtimeTransport) {
        live_updates::count_connection(transport.as_str());
        let counts = self.connection_counts.lock().clone();
        if let Some(counts) = counts {
            counts.record_connection(transport);
        }
    }

    /// Returns the Axum `Router` mounting `/realtime/socket` and `/realtime/socket/`.
    pub fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .route(REALTIME_SOCKET_PATH, get(handle_get).post(handle_post))
            .route(
                &format!("{REALTIME_SOCKET_PATH}/"),
                get(handle_get).post(handle_post),
            )
            .with_state(self.clone())
    }

    /// Starts background cluster & access-change subscription loops for multi-replica HA.
    pub async fn start_cluster_listeners(
        self: &Arc<Self>,
    ) -> Result<(tokio::task::JoinHandle<()>, tokio::task::JoinHandle<()>), ou_cache::CacheError>
    {
        let mut cluster_rx = self.bus.subscribe_cluster().await?;
        self.cluster_listening.store(true, Ordering::Release);
        let srv_c = self.clone();
        let cluster_handle = tokio::spawn(async move {
            while let Some(msg) = cluster_rx.recv().await {
                srv_c.handle_remote_cluster_message(msg).await;
            }
        });

        let mut access_rx = self.bus.subscribe_access_changes().await?;
        let srv_a = self.clone();
        let access_handle = tokio::spawn(async move {
            while let Some(change) = access_rx.recv().await {
                srv_a.apply_access_change(change).await;
            }
        });

        let welcome_wait = self.peers_notify.notified();
        tokio::pin!(welcome_wait);
        welcome_wait.as_mut().enable();
        let hello = ClusterMessage::PeerHello {
            origin: self.bus.node_id().to_string(),
            node_tag: self.bus.node_tag(),
        };
        match self.bus.publish_cluster_counted(&hello).await {
            Ok(Some(reached)) if reached <= 1 => {}
            Ok(_) => {
                let _ = tokio::time::timeout(Duration::from_millis(50), welcome_wait).await;
            }
            Err(_) => {}
        }

        Ok((cluster_handle, access_handle))
    }

    /// Spawns a periodic session renewal/expiry watcher task.
    pub fn spawn_session_watcher(
        self: &Arc<Self>,
        tick_interval: Duration,
    ) -> tokio::task::JoinHandle<()> {
        let srv = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(tick_interval);
            loop {
                interval.tick().await;
                srv.tick_sessions();
            }
        })
    }

    /// Spawns a periodic task refreshing TTLs of live local Valkey awareness claims.
    pub fn spawn_awareness_refresh_watcher(
        self: &Arc<Self>,
        tick_interval: Duration,
    ) -> tokio::task::JoinHandle<()> {
        let weak: Weak<Self> = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(tick_interval);
            // Skip immediate startup tick; refresh on subsequent ticks.
            interval.tick().await;
            loop {
                interval.tick().await;
                let Some(srv) = weak.upgrade() else {
                    return;
                };
                srv.postmortem_awareness.refresh_live_claims().await;
            }
        })
    }

    /// Returns the shared Yjs awareness ownership store (for diagnostics and testing).
    pub fn awareness_ownership(&self) -> &Arc<AwarenessOwnershipStore> {
        &self.postmortem_awareness
    }

    /// Spawns a periodic sweep settling collaborative postmortem documents left pending by
    /// crashed or restarted replicas (`PostmortemDocument:Settle`).
    pub fn spawn_postmortem_settle_watcher(
        self: &Arc<Self>,
        tick_interval: Duration,
    ) -> tokio::task::JoinHandle<()> {
        let weak: Weak<Self> = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(tick_interval);
            // Skip immediate startup tick; wait one full interval before sweeping.
            interval.tick().await;
            loop {
                interval.tick().await;
                let Some(srv) = weak.upgrade() else {
                    return;
                };
                let _ = srv.settle_due_postmortems().await;
            }
        })
    }

    /// Writes `incident_id`'s postmortem document back to `Incident.postmortemNote` now,
    /// broadcasting any external-note merge diff and emitting an `Incident` `Update` event when
    /// the note changed (#14118).
    pub async fn write_back_postmortem(
        &self,
        incident_id: &str,
    ) -> Result<PostmortemWriteBack, PostmortemDocumentRefusal> {
        let result = self.postmortem_store.write_back(incident_id).await?;
        self.broadcast_write_back_effects(incident_id, &result)
            .await;
        Ok(result)
    }

    /// Writes `incident_id` back and closes its editing session if idle past
    /// `postmortem_timings.session_idle`, broadcasting merge diffs and model events (#14118).
    pub async fn settle_postmortem(
        &self,
        incident_id: &str,
    ) -> Result<PostmortemSettleResult, PostmortemDocumentRefusal> {
        let idle_delta = ChronoDuration::from_std(self.postmortem_timings.session_idle)
            .unwrap_or_else(|_| {
                ChronoDuration::milliseconds(
                    i64::try_from(POSTMORTEM_EDITING_SESSION_IDLE_MS).unwrap_or(120_000),
                )
            });
        let idle_before = Utc::now() - idle_delta;
        let result = self
            .postmortem_store
            .settle(incident_id, idle_before)
            .await?;
        self.broadcast_settle_effects(incident_id, &result).await;
        Ok(result)
    }

    /// Runs one sweep settling due postmortem documents across PostgreSQL/in-memory storage.
    pub async fn settle_due_postmortems(&self) -> usize {
        let now = Utc::now();
        let wb_delta =
            ChronoDuration::from_std(self.postmortem_timings.max_wait).unwrap_or_else(|_| {
                ChronoDuration::milliseconds(
                    i64::try_from(POSTMORTEM_WRITE_BACK_MAX_WAIT_MS).unwrap_or(20_000),
                )
            });
        let idle_delta = ChronoDuration::from_std(self.postmortem_timings.session_idle)
            .unwrap_or_else(|_| {
                ChronoDuration::milliseconds(
                    i64::try_from(POSTMORTEM_EDITING_SESSION_IDLE_MS).unwrap_or(120_000),
                )
            });
        let Ok(settled) = self
            .postmortem_store
            .settle_due_documents(
                now - wb_delta,
                now - idle_delta,
                MAX_POSTMORTEM_DOCUMENTS_PER_SETTLE_RUN,
            )
            .await
        else {
            return 0;
        };
        let count = settled.len();
        for (incident_id, result) in &settled {
            self.broadcast_settle_effects(incident_id, result).await;
        }
        count
    }

    /// Merges a `note` written outside the collaborative editor (API, template, AI) into an
    /// open postmortem document and broadcasts the incremental Yjs update to every page in the
    /// room (`PostmortemCollaboration.onNoteWrittenElsewhere`, #14115).
    pub async fn on_postmortem_note_written_elsewhere(
        &self,
        tenant_id: &str,
        incident_id: &str,
        note: &str,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        let Some(update) = self
            .postmortem_store
            .merge_note_written_elsewhere(incident_id, note)
            .await?
        else {
            return Ok(false);
        };
        self.broadcast_postmortem_update(tenant_id, incident_id, update, None)
            .await;
        Ok(true)
    }

    /// Alias for [`Self::on_postmortem_note_written_elsewhere`] invoked by external `Incident`
    /// update hooks when `Incident.postmortemNote` changes outside the collaborative editor.
    pub async fn on_external_postmortem_change(
        &self,
        tenant_id: &str,
        incident_id: &str,
        note: &str,
    ) -> Result<bool, PostmortemDocumentRefusal> {
        self.on_postmortem_note_written_elsewhere(tenant_id, incident_id, note)
            .await
    }

    /// Broadcasts the realtime effects of a settled postmortem document (merged Yjs diff,
    /// `Incident` Update, `IncidentPostmortemVersion` Create, `IncidentFeed` Create) to local
    /// sockets and sibling replicas across the cluster bus.
    pub async fn broadcast_postmortem_settled(
        &self,
        incident_id: &str,
        result: &PostmortemSettleResult,
    ) {
        self.broadcast_settle_effects(incident_id, result).await;
    }

    async fn broadcast_postmortem_update(
        &self,
        tenant_id: &str,
        incident_id: &str,
        update: String,
        exclude_socket_id: Option<&str>,
    ) {
        let evt = PostmortemDocumentEvent {
            kind: PostmortemDocumentEventKind::Update,
            update,
        };
        self.deliver_postmortem_event_locally(tenant_id, incident_id, &evt, exclude_socket_id)
            .await;
        let _ = self
            .bus
            .publish_cluster(&ClusterMessage::PostmortemEvent {
                origin: self.bus.node_id().to_string(),
                tenant_id: tenant_id.to_string(),
                incident_id: incident_id.to_string(),
                event: evt,
                exclude_socket_id: exclude_socket_id.map(str::to_string),
            })
            .await;
    }

    async fn broadcast_write_back_effects(&self, incident_id: &str, result: &PostmortemWriteBack) {
        let Some(ref tenant_id) = result.project_id else {
            return;
        };
        if let Some(ref merged) = result.merged_update {
            self.broadcast_postmortem_update(tenant_id, incident_id, merged.clone(), None)
                .await;
        }
        if result.is_note_written {
            self.emit_model_event(tenant_id, "Incident", ModelEventType::Update, incident_id)
                .await;
        }
    }

    pub(super) async fn broadcast_postmortem_awareness(
        &self,
        tenant_id: &str,
        incident_id: &str,
        update: String,
        exclude_socket_id: Option<&str>,
    ) {
        let evt = PostmortemDocumentEvent {
            kind: PostmortemDocumentEventKind::Awareness,
            update,
        };
        self.deliver_postmortem_event_locally(tenant_id, incident_id, &evt, exclude_socket_id)
            .await;
        let _ = self
            .bus
            .publish_cluster(&ClusterMessage::PostmortemEvent {
                origin: self.bus.node_id().to_string(),
                tenant_id: tenant_id.to_string(),
                incident_id: incident_id.to_string(),
                event: evt,
                exclude_socket_id: exclude_socket_id.map(str::to_string),
            })
            .await;
    }

    /// Broadcasts `write_awareness_left` updates for released awareness client IDs from async paths.
    pub(super) async fn broadcast_released_awareness(
        &self,
        socket_id: &str,
        released: Vec<ReleasedRoomAwareness>,
    ) {
        for item in released {
            if item.clients.is_empty() {
                continue;
            }
            let update = BASE64_STANDARD.encode(write_awareness_left(&item.clients));
            self.broadcast_postmortem_awareness(
                &item.tenant_id,
                &item.incident_id,
                update,
                Some(socket_id),
            )
            .await;
        }
    }

    /// Broadcasts `write_awareness_left` updates for released awareness client IDs from sync paths
    /// (`disconnect_socket` / `evict_socket_session`): delivers immediately to other active sockets
    /// currently in each room and publishes to sibling cluster replicas on the Tokio runtime.
    pub(super) fn broadcast_released_awareness_sync(
        &self,
        socket_id: &str,
        released: Vec<ReleasedRoomAwareness>,
    ) {
        for item in released {
            if item.clients.is_empty() {
                continue;
            }
            let update = BASE64_STANDARD.encode(write_awareness_left(&item.clients));
            let evt = PostmortemDocumentEvent {
                kind: PostmortemDocumentEventKind::Awareness,
                update,
            };
            let room = postmortem_document_room_id(&item.tenant_id, &item.incident_id);
            let payload = json!(&evt);
            for other_sid in self.rooms.sockets_in_room(&room) {
                if other_sid == socket_id {
                    continue;
                }
                if self.sessions.get_active_session(&other_sid).is_none() {
                    continue;
                }
                if let Some(sock) = self.get_socket(&other_sid) {
                    sock.emit_event(&room, payload.clone());
                }
            }
            let bus = self.bus.clone();
            let cluster_msg = ClusterMessage::PostmortemEvent {
                origin: bus.node_id().to_string(),
                tenant_id: item.tenant_id,
                incident_id: item.incident_id,
                event: evt,
                exclude_socket_id: Some(socket_id.to_string()),
            };
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = bus.publish_cluster(&cluster_msg).await;
                });
            }
        }
    }

    async fn broadcast_settle_effects(&self, incident_id: &str, result: &PostmortemSettleResult) {
        self.broadcast_write_back_effects(incident_id, &result.write_back)
            .await;
        if let (Some(ref version_id), Some(ref closed)) =
            (&result.version_id, &result.closed_session)
        {
            self.emit_model_event(
                &closed.project_id,
                "IncidentPostmortemVersion",
                ModelEventType::Create,
                version_id,
            )
            .await;
        }
        if let (Some(ref feed_id), Some(ref closed)) = (&result.feed_id, &result.closed_session) {
            self.emit_model_event(
                &closed.project_id,
                "IncidentFeed",
                ModelEventType::Create,
                feed_id,
            )
            .await;
        }
    }

    /// Schedules debounced write-back (Node's 3s quiet / 20s max wait) and idle session closing
    /// (Node's 2m + 1s) for `incident_id` (#14118).
    fn schedule_postmortem_write_back(self: &Arc<Self>, incident_id: &str) {
        let key = incident_id.trim().to_ascii_lowercase();
        let now = tokio::time::Instant::now();
        let quiet = self.postmortem_timings.quiet_delay;
        let max_wait = self.postmortem_timings.max_wait;

        let wb_gen = self.timer_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let first_scheduled_at = {
            let mut timers = self.write_back_timers.lock();
            if let Some(prev) = timers.remove(&key) {
                prev.handle.abort();
                prev.first_scheduled_at
            } else {
                now
            }
        };
        let remaining_max = (first_scheduled_at + max_wait).saturating_duration_since(now);
        let delay = quiet.min(remaining_max);

        let weak_wb = Arc::downgrade(self);
        let wb_key = key.clone();
        let wb_handle = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let Some(server) = weak_wb.upgrade() else {
                return;
            };
            {
                let mut timers = server.write_back_timers.lock();
                if timers
                    .get(&wb_key)
                    .is_some_and(|entry| entry.generation == wb_gen)
                {
                    timers.remove(&wb_key);
                }
            }
            let _ = server.write_back_postmortem(&wb_key).await;
        });
        self.write_back_timers.lock().insert(
            key.clone(),
            ScheduledWriteBack {
                generation: wb_gen,
                first_scheduled_at,
                handle: wb_handle,
            },
        );

        let sess_gen = self.timer_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let sess_delay = self
            .postmortem_timings
            .session_idle
            .saturating_add(self.postmortem_timings.session_grace);
        {
            let mut timers = self.session_timers.lock();
            if let Some(prev) = timers.remove(&key) {
                prev.handle.abort();
            }
        }
        let weak_sess = Arc::downgrade(self);
        let sess_key = key.clone();
        let sess_handle = tokio::spawn(async move {
            tokio::time::sleep(sess_delay).await;
            let Some(server) = weak_sess.upgrade() else {
                return;
            };
            {
                let mut timers = server.session_timers.lock();
                if timers
                    .get(&sess_key)
                    .is_some_and(|entry| entry.generation == sess_gen)
                {
                    timers.remove(&sess_key);
                }
            }
            let _ = server.settle_postmortem(&sess_key).await;
        });
        self.session_timers.lock().insert(
            key,
            ScheduledSessionClose {
                generation: sess_gen,
                handle: sess_handle,
            },
        );
    }

    /// Polls due `SessionExpiring` notices and hard session expirations immediately.
    pub fn tick_sessions(&self) {
        let (to_renew, to_expire) = self.sessions.poll_due_events();
        for sid in to_renew {
            if let Some(sock) = self.get_socket(&sid) {
                sock.emit_event(server_events::SESSION_EXPIRING, json!({}));
            }
        }
        for sid in to_expire {
            self.evict_socket_session(&sid, true);
        }
    }

    /// Returns references to the underlying components (for diagnostics and testing).
    pub fn rooms(&self) -> &ActiveRoomRegistry {
        &self.rooms
    }

    /// Returns the `RealtimeReaders` cache.
    pub fn readers(&self) -> &RealtimeReaders {
        &self.readers
    }

    /// Returns the `RealtimeSessions` tracker.
    pub fn sessions(&self) -> &RealtimeSessions {
        &self.sessions
    }

    /// Returns the `RealtimeBus`.
    pub fn bus(&self) -> &RealtimeBus {
        &self.bus
    }

    /// Returns count of connected sockets on this replica.
    pub fn connected_socket_count(&self) -> usize {
        self.sockets.lock().len()
    }

    /// Returns count of `MasterApiKeyChanged` invalidations received.
    pub fn master_api_key_invalidation_count(&self) -> u64 {
        self.master_api_key_invalidations.load(Ordering::SeqCst)
    }

    // ========================================================================
    // Server -> Client Emission & Cross-Replica Broadcast API
    // ========================================================================

    /// Enqueues and delivers a model event (draining in batches of `<= 100`) to authorized
    /// local listeners AND publishes to HA cluster peers.
    pub async fn emit_model_event(
        &self,
        tenant_id: &str,
        model_name: &str,
        event_type: ModelEventType,
        model_id: &str,
    ) {
        let key = BatchKey {
            tenant_id: tenant_id.to_string(),
            model_name: model_name.to_string(),
            event_type,
            readers_before: None,
        };
        let _ = self.batcher.enqueue(key.clone(), model_id.to_string());
        self.flush_model_events(&key).await;
    }

    /// Enqueues a batch of model IDs (enforcing `MAX_WAITING_EVENTS`) and flushes in
    /// `<= MAX_EVENTS_PER_DELIVERY` (100) chunks locally and across HA replicas.
    pub async fn emit_model_events_batch(
        &self,
        tenant_id: &str,
        model_name: &str,
        event_type: ModelEventType,
        model_ids: &[String],
    ) {
        let key = BatchKey {
            tenant_id: tenant_id.to_string(),
            model_name: model_name.to_string(),
            event_type,
            readers_before: None,
        };
        for (at, id) in model_ids.iter().enumerate() {
            if !self.batcher.enqueue(key.clone(), id.clone()) {
                // The rest are dropped with it, each counted, as Node drops each past the limit.
                let rest = u64::try_from(model_ids.len() - at - 1).unwrap_or(u64::MAX);
                count_events(
                    &key.model_name,
                    key.event_type.as_str(),
                    EventOutcome::Dropped,
                    rest,
                );
                break;
            }
        }
        self.flush_model_events(&key).await;
    }

    async fn flush_model_events(&self, key: &BatchKey) {
        loop {
            let (batch, owner_ids) = self.batcher.drain_next_with_owners(key);
            if batch.is_empty() {
                break;
            }
            self.deliver_model_events_locally(
                &key.tenant_id,
                &key.model_name,
                key.event_type,
                (&batch, &owner_ids, key.readers_before.as_deref()),
            )
            .await;
            let cluster_msg = ClusterMessage::ModelEvents {
                origin: self.bus.node_id().to_string(),
                tenant_id: key.tenant_id.clone(),
                model_name: key.model_name.clone(),
                event_type: key.event_type,
                model_ids: batch,
                owner_ids,
                readers_before: key.readers_before.clone(),
            };
            let _ = self.bus.publish_cluster(&cluster_msg).await;
        }
    }

    /// The pages of this server listening for these records of `model_name` - in its room for
    /// `event_type`, or in a record's own - with what each of their readers may read of them
    /// now. `None` when none listens, with a session.
    async fn listeners_of(
        &self,
        tenant_id: &str,
        model_name: &str,
        event_type: ModelEventType,
        model_ids: &[String],
        owner_ids: &HashMap<String, String>,
    ) -> Option<Listeners> {
        let model_room = model_room_id(tenant_id, model_name, event_type);
        let mut target_rooms = vec![model_room];
        for mid in model_ids {
            target_rooms.push(record_room_id(tenant_id, model_name, mid));
        }

        // Gather candidate sockets subscribed to the model room or any record room.
        let mut candidate_sockets: HashMap<String, Vec<String>> = HashMap::new();
        for room in &target_rooms {
            for sid in self.rooms.sockets_in_room(room) {
                candidate_sockets.entry(sid).or_default().push(room.clone());
            }
        }
        if candidate_sockets.is_empty() {
            return None;
        }

        let mut socket_identities: HashMap<String, RealtimeReaderIdentity> = HashMap::new();
        let mut identities = Vec::new();
        for sid in candidate_sockets.keys() {
            if let Some(session) = self.sessions.get_active_session(sid) {
                let ident = session.identity();
                identities.push(ident.clone());
                socket_identities.insert(sid.clone(), ident);
            }
        }
        if identities.is_empty() {
            return None;
        }

        let readable = self
            .audience
            .get_readable_ids_with_owners(
                self.provider.clone(),
                self.readers.clone(),
                AudienceQuery {
                    tenant_id,
                    model_name,
                    identities: &identities,
                    model_ids,
                    remember_as: None,
                    // A delete is told once its records are gone: they are read as they were.
                    include_deleted: event_type == ModelEventType::Delete,
                },
                owner_ids,
            )
            .await;
        Some(Listeners {
            sockets: candidate_sockets,
            identities: socket_identities,
            readable,
        })
    }

    /// Answers a writer's [`ClusterMessage::ReadersBefore`] (Node's `snapshotReadAccess`, for
    /// this server's pages): keeps who among its pages may read the records now, before the
    /// write, for the write's events, and says whether anyone may.
    async fn answer_readers_before(
        &self,
        origin: &str,
        request_id: String,
        (tenant_id, model_name, event_type): (&str, &str, ModelEventType),
        model_ids: &[String],
    ) {
        let empty_owners = HashMap::new();
        let readable: HashMap<String, HashSet<String>> = self
            .listeners_of(tenant_id, model_name, event_type, model_ids, &empty_owners)
            .await
            .map(|listeners| listeners.readable)
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, ids)| !ids.is_empty())
            .collect();
        let anyone = !readable.is_empty();
        if anyone {
            let mut kept = self.readers_before.lock();
            kept.retain(|_, before| before.at.elapsed() < READERS_BEFORE_KEPT_FOR);
            kept.insert(
                request_id.clone(),
                ReadersBefore {
                    at: Instant::now(),
                    readable,
                },
            );
        }
        let answer = ReadersBeforeAnswer {
            origin: self.bus.node_id().to_string(),
            to: tag_of(origin),
            request_id,
            anyone,
        };
        let _ = self.bus.publish_readers_before_answer(&answer).await;
    }

    async fn deliver_model_events_locally(
        &self,
        tenant_id: &str,
        model_name: &str,
        event_type: ModelEventType,
        (model_ids, owner_ids, readers_before): (&[String], &HashMap<String, String>, Option<&str>),
    ) {
        let model_room = model_room_id(tenant_id, model_name, event_type);
        let Some(Listeners {
            sockets: candidate_sockets,
            identities: socket_identities,
            readable: mut readable_by_reader,
        }) = self
            .listeners_of(tenant_id, model_name, event_type, model_ids, owner_ids)
            .await
        else {
            return;
        };
        // Those who could read the records before the write hear of it too, so their pages drop
        // what they may no longer read (Node's `readableByEither`): only among those who
        // listened then.
        if let Some(before) = readers_before.and_then(|request_id| {
            self.readers_before
                .lock()
                .get(request_id)
                .map(|b| b.readable.clone())
        }) {
            for (reader_key, ids) in before {
                readable_by_reader
                    .entry(reader_key)
                    .or_default()
                    .extend(ids);
            }
        }

        // The changes told to at least one page (`recordEvent`'s `delivered`).
        let mut delivered: HashSet<&str> = HashSet::new();
        for (sid, subscribed_rooms) in candidate_sockets {
            // A socket hears only while it has a session and is still connected.
            let Some((ident, sock)) = socket_identities.get(&sid).zip(self.get_socket(&sid)) else {
                continue;
            };
            let allowed_ids = readable_by_reader.get(&RealtimeReaders::key_for(ident, tenant_id));

            for mid in model_ids {
                let norm_mid = mid.trim().to_ascii_lowercase();
                if !allowed_ids.is_some_and(|ids| ids.contains(&norm_mid)) {
                    continue;
                }
                let payload = json!(ModelEventWirePayload {
                    model_id: mid.clone(),
                });
                if subscribed_rooms.contains(&model_room) {
                    sock.emit_event(&model_room, payload.clone());
                    delivered.insert(mid.as_str());
                }
                let rec_room = record_room_id(tenant_id, model_name, mid);
                if subscribed_rooms.contains(&rec_room) {
                    sock.emit_event(&rec_room, payload);
                    delivered.insert(mid.as_str());
                }
            }
        }
        let delivered = u64::try_from(delivered.len()).unwrap_or(u64::MAX);
        count_events(
            model_name,
            event_type.as_str(),
            EventOutcome::Delivered,
            delivered,
        );
    }

    /// Emits `{}` to `{tenantId}-ProjectUsage` locally and across HA replicas.
    pub async fn emit_project_usage_changed(&self, tenant_id: &str) {
        self.deliver_project_usage_locally(tenant_id).await;
        let msg = ClusterMessage::ProjectUsage {
            origin: self.bus.node_id().to_string(),
            tenant_id: tenant_id.to_string(),
        };
        let _ = self.bus.publish_cluster(&msg).await;
    }

    async fn deliver_project_usage_locally(&self, tenant_id: &str) {
        let room = project_usage_room_id(tenant_id);
        let listeners = self.rooms.sockets_in_room(&room);
        if listeners.is_empty() {
            return;
        }

        for sid in listeners {
            let Some(session) = self.sessions.get_active_session(&sid) else {
                continue;
            };
            let reader = self
                .readers
                .get_reader(self.provider.as_ref(), &session.identity(), tenant_id)
                .await;
            // Only a member of the project, on a socket still connected, hears.
            if let (Ok(Some(_)), Some(sock)) = (reader, self.get_socket(&sid)) {
                sock.emit_event(&room, json!({}));
            }
        }
    }

    async fn deliver_postmortem_event_locally(
        &self,
        tenant_id: &str,
        incident_id: &str,
        event: &PostmortemDocumentEvent,
        exclude_socket_id: Option<&str>,
    ) {
        let room = postmortem_document_room_id(tenant_id, incident_id);
        let payload = json!(event);

        // Everyone in the document but its sender, who may still read it.
        for sid in self.rooms.sockets_in_room(&room) {
            if exclude_socket_id == Some(sid.as_str()) {
                continue;
            }
            let may_read = self.may_read_postmortem(&sid, tenant_id, incident_id).await;
            if let (true, Some(sock)) = (may_read, self.get_socket(&sid)) {
                sock.emit_event(&room, payload.clone());
            }
        }
    }
}

/// Merges an external `Incident.postmortemNote` update (API, MCP, Workflows, AI) into `store`
/// and broadcasts the resulting incremental Yjs update across every `RealtimeServer` replica
/// subscribed to `bus` (including one in the same process, via [`RealtimeBus::peer`]).
pub async fn publish_external_postmortem_change(
    store: &dyn PostmortemDocumentStore,
    bus: &RealtimeBus,
    tenant_id: &str,
    incident_id: &str,
    note: &str,
) -> Result<bool, PostmortemDocumentRefusal> {
    let Some(update) = store
        .merge_note_written_elsewhere(incident_id, note)
        .await?
    else {
        return Ok(false);
    };
    let peer = bus.peer();
    let _ = peer
        .publish_cluster(&ClusterMessage::PostmortemEvent {
            origin: peer.node_id().to_string(),
            tenant_id: tenant_id.to_string(),
            incident_id: incident_id.to_string(),
            event: PostmortemDocumentEvent {
                kind: PostmortemDocumentEventKind::Update,
                update,
            },
            exclude_socket_id: None,
        })
        .await;
    Ok(true)
}

/// Publishes the realtime effects of a settled postmortem document (from a background worker
/// such as `PostmortemDocument:Settle`) onto `bus` so every `RealtimeServer` replica delivers
/// merged Yjs diffs and `Incident` / `IncidentPostmortemVersion` / `IncidentFeed` model events
/// to its connected clients.
pub async fn publish_postmortem_settle_effects(
    bus: &RealtimeBus,
    incident_id: &str,
    result: &PostmortemSettleResult,
) {
    let peer = bus.peer();
    let origin = peer.node_id().to_string();
    if let Some(ref tenant_id) = result.write_back.project_id {
        if let Some(ref merged) = result.write_back.merged_update {
            let _ = peer
                .publish_cluster(&ClusterMessage::PostmortemEvent {
                    origin: origin.clone(),
                    tenant_id: tenant_id.clone(),
                    incident_id: incident_id.to_string(),
                    event: PostmortemDocumentEvent {
                        kind: PostmortemDocumentEventKind::Update,
                        update: merged.clone(),
                    },
                    exclude_socket_id: None,
                })
                .await;
        }
        if result.write_back.is_note_written {
            let _ = peer
                .publish_cluster(&ClusterMessage::ModelEvents {
                    origin: origin.clone(),
                    tenant_id: tenant_id.clone(),
                    model_name: "Incident".to_string(),
                    event_type: ModelEventType::Update,
                    model_ids: vec![incident_id.to_string()],
                    owner_ids: HashMap::new(),
                    readers_before: None,
                })
                .await;
        }
    }
    if let (Some(ref version_id), Some(ref closed)) = (&result.version_id, &result.closed_session) {
        let _ = peer
            .publish_cluster(&ClusterMessage::ModelEvents {
                origin: origin.clone(),
                tenant_id: closed.project_id.clone(),
                model_name: "IncidentPostmortemVersion".to_string(),
                event_type: ModelEventType::Create,
                model_ids: vec![version_id.clone()],
                owner_ids: HashMap::new(),
                readers_before: None,
            })
            .await;
    }
    if let (Some(ref feed_id), Some(ref closed)) = (&result.feed_id, &result.closed_session) {
        let _ = peer
            .publish_cluster(&ClusterMessage::ModelEvents {
                origin,
                tenant_id: closed.project_id.clone(),
                model_name: "IncidentFeed".to_string(),
                event_type: ModelEventType::Create,
                model_ids: vec![feed_id.clone()],
                owner_ids: HashMap::new(),
                readers_before: None,
            })
            .await;
    }
}
