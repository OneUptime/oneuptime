//! Wire-compatible Socket.IO v4 / Engine.IO v4 Axum server mounted at
//! `/realtime/socket` (WebSocket + HTTP long-polling transports, room lifecycle,
//! session expiry/renewal, and multi-replica HA fan-out).

pub(super) use crate::access::{
    AudienceQuery, HandshakeAuthResult, HandshakeCredentials, JoinRefusal, PostmortemAccess,
    RealtimeAudience, RealtimeAuthProvider, RealtimeJoinAccess, RealtimeReader,
    RealtimeReaderIdentity, RealtimeReaders, RealtimeSessions,
};
pub(super) use crate::bus::{
    tag_of, waiting_events, ActiveRoomRegistry, ClusterFeedItem, ClusterMessage, EngineAnswer,
    ReadersBeforeAnswer, RealtimeBus,
};
#[cfg(any(test, feature = "testkit"))]
use crate::postmortem::InMemoryPostmortemDocumentStore;
pub(super) use crate::postmortem::{
    read_awareness_update, with_awareness_person, write_awareness_left, write_awareness_update,
    AwarenessOwnershipStore, PostmortemDocumentKnownState, PostmortemDocumentStore,
    PostmortemSettleResult, PostmortemWriteBack, ReleasedRoomAwareness,
    MAX_AWARENESS_CLIENTS_PER_UPDATE, MAX_POSTMORTEM_DOCUMENTS_PER_SETTLE_RUN,
    POSTMORTEM_EDITING_SESSION_IDLE_MS, POSTMORTEM_SESSION_CLOSE_GRACE_MS,
    POSTMORTEM_WRITE_BACK_MAX_WAIT_MS, POSTMORTEM_WRITE_BACK_QUIET_MS,
};
pub(super) use crate::protocol::{
    EngineOpenPayload, EnginePacket, SocketPacket, DEFAULT_MAX_PAYLOAD_BYTES,
    DEFAULT_PING_INTERVAL_MS, DEFAULT_PING_TIMEOUT_MS, ENGINE_IO_POLLING_SEPARATOR,
    ENGINE_IO_VERSION,
};
pub(super) use crate::provider::INCIDENT_TABLE;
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
pub(super) use ou_db_pg::AccessChange;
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

mod delivery;
mod outbound;
mod transport;

pub use delivery::DEFAULT_DELIVERY_DECISION_TIMEOUT;

use axum::middleware;
use delivery::{
    ModelDeliveryKey, PendingModelDelivery, PendingPostmortemDelivery, PostmortemDeliveryKey,
};
use ou_runtime::faults::{caught, essential};
use ou_runtime::requests::end_with_client;
use ou_runtime::shared_memory::SharedMemory;
use outbound::{Outbound, OutboundPacket, OF_ALL_SOCKETS};
use transport::*;

/// Default Socket.IO / Engine.IO mount path matching OneUptime Nginx & client config.
pub const REALTIME_SOCKET_PATH: &str = "/realtime/socket";

/// Default maximum outbound Engine.IO packets buffered per socket before the
/// stalled connection is disconnected.
pub const DEFAULT_MAX_OUTBOUND_QUEUE_LEN: usize = 1_024;

/// Default of [`SocketLimits::max_outbound_bytes`] (`32 MiB`). The longest packet there is answers
/// a page that opens a postmortem: `22 MiB`, for a document of
/// [`MAX_POSTMORTEM_DOCUMENT_BYTES`](crate::postmortem::MAX_POSTMORTEM_DOCUMENT_BYTES) in base64.
const DEFAULT_MAX_OUTBOUND_BYTES: usize = 32 * 1024 * 1024;

/// Default maximum distinct rooms a single socket may join simultaneously.
pub const DEFAULT_MAX_ROOMS_PER_SOCKET: usize = 1_000;

/// Default of [`SocketLimits::max_sessions_without_room`].
const DEFAULT_MAX_SESSIONS_WITHOUT_ROOM: usize = 10_000;

/// Maximum Engine.IO packets accepted in a single HTTP long-polling POST batch.
pub const MAX_PACKETS_PER_POLLING_BATCH: usize = 512;

/// Maximum in-flight relayed HTTP long-polling requests tracked per replica.
const MAX_PENDING_RELAYS: usize = 4_096;

/// Maximum pre-write readability snapshots retained per replica.
const MAX_READERS_BEFORE_ENTRIES: usize = 10_000;

/// Per-socket payload, outbound queue, and room membership caps enforced by
/// [`RealtimeServer`].
#[derive(Debug, Clone, Copy)]
pub struct SocketLimits {
    /// Maximum inbound HTTP long-polling body or WebSocket frame/message size in bytes.
    pub max_payload_bytes: usize,
    /// Maximum outbound Engine.IO packets buffered per socket before disconnecting it.
    pub max_outbound_queue_len: usize,
    /// How many bytes those packets may have before the socket is closed.
    pub max_outbound_bytes: usize,
    /// What the packets that wait on all sockets share. A socket that finds none left is closed.
    pub outbound_memory: &'static SharedMemory,
    /// Maximum distinct rooms a single socket may subscribe to simultaneously.
    pub max_rooms_per_socket: usize,
    /// How many of the newest sessions are kept that are in no room. An older one is closed, and
    /// its page connects again.
    pub max_sessions_without_room: usize,
}

impl Default for SocketLimits {
    fn default() -> Self {
        Self {
            max_payload_bytes: DEFAULT_MAX_PAYLOAD_BYTES,
            max_outbound_queue_len: DEFAULT_MAX_OUTBOUND_QUEUE_LEN,
            max_outbound_bytes: DEFAULT_MAX_OUTBOUND_BYTES,
            outbound_memory: &OF_ALL_SOCKETS,
            max_rooms_per_socket: DEFAULT_MAX_ROOMS_PER_SOCKET,
            max_sessions_without_room: DEFAULT_MAX_SESSIONS_WITHOUT_ROOM,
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
    WebSocket(mpsc::Sender<OutboundPacket>),
    Polling(VecDeque<OutboundPacket>),
}

impl SocketSink {
    /// The packets waiting for a poll, taken: none to take once the socket moved to a
    /// WebSocket.
    fn take_queued(&mut self) -> Option<Vec<OutboundPacket>> {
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
    outbound: Outbound,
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
    /// Monotonic generation for the single active HTTP long-poll GET on this socket.
    /// When a newer poll arrives, any earlier waiting poll sees its generation
    /// superseded and releases immediately with a Noop packet.
    poll_generation: AtomicU64,
}

impl ConnectedSocket {
    fn new(
        socket_id: String,
        creds: HandshakeCredentials,
        sink: SocketSink,
        limits: &SocketLimits,
    ) -> Self {
        Self {
            socket_id,
            creds,
            sink: Mutex::new(sink),
            outbound: Outbound::new(limits.max_outbound_bytes, limits.outbound_memory),
            max_outbound_queue_len: limits.max_outbound_queue_len.max(1),
            connected_namespace: Mutex::new(false),
            wakeup: Notify::new(),
            pong: Notify::new(),
            closing: Notify::new(),
            closed: AtomicBool::new(false),
            upgrading: AtomicBool::new(false),
            connected_on_polling: AtomicBool::new(false),
            poll_generation: AtomicU64::new(0),
        }
    }

    /// Claims ownership of the single active HTTP long-poll GET for this socket,
    /// waking any older waiting poll so it exits immediately without consuming packets.
    fn begin_poll(&self) -> u64 {
        let generation = self.poll_generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.wakeup.notify_waiters();
        generation
    }

    fn is_current_poll(&self, generation: u64) -> bool {
        self.poll_generation.load(Ordering::SeqCst) == generation
    }

    fn send_engine(&self, packet: EnginePacket) {
        if self.is_closed() {
            return;
        }
        let overflowed = {
            let mut sink = self.sink.lock();
            match (&mut *sink, self.outbound.count(packet)) {
                (SocketSink::WebSocket(tx), Some(packet)) => {
                    matches!(tx.try_send(packet), Err(mpsc::error::TrySendError::Full(_)))
                }
                (SocketSink::Polling(queue), Some(packet))
                    if queue.len() < self.max_outbound_queue_len =>
                {
                    queue.push_back(packet);
                    false
                }
                (SocketSink::Polling(queue), _) => {
                    queue.clear();
                    true
                }
                (SocketSink::WebSocket(_), None) => true,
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
        queued.map_or(Waiting::Moved, |queued| {
            Waiting::Packets(queued.into_iter().map(|queued| queued.packet).collect())
        })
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
    fn move_to_websocket(&self, out: mpsc::Sender<OutboundPacket>) {
        let overflowed = {
            let mut sink = self.sink.lock();
            let waiting = sink.take_queued().unwrap_or_default();
            let mut overflow = false;
            // A noop was for a poll only, to let it go.
            for packet in waiting
                .into_iter()
                .filter(|waiting| waiting.packet != EnginePacket::Noop)
            {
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
    fn try_new(
        relays: &'a Mutex<HashMap<String, RelayWaiter>>,
        max_pending: usize,
        request_id: String,
        accepted: oneshot::Sender<()>,
        answered: oneshot::Sender<EngineAnswer>,
    ) -> Option<Self> {
        let mut guard = relays.lock();
        if guard.len() >= max_pending {
            return None;
        }
        guard.insert(
            request_id.clone(),
            RelayWaiter {
                accepted: Some(accepted),
                answered,
            },
        );
        Some(Self { relays, request_id })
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
    bus: RealtimeBus,
    sockets: Mutex<HashMap<String, Arc<ConnectedSocket>>>,
    /// The ids of the newest sessions, in the order they were opened in.
    newest_sessions: Mutex<VecDeque<String>>,
    timings: EngineTimings,
    limits: SocketLimits,
    postmortem_timings: PostmortemWriteBackTimings,
    delivery_decision_timeout: Duration,
    model_deliveries: Mutex<HashMap<ModelDeliveryKey, PendingModelDelivery>>,
    postmortem_deliveries: Mutex<HashMap<PostmortemDeliveryKey, PendingPostmortemDelivery>>,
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
    /// Which page speaks for each cursor of a postmortem, agreed on with the other replicas:
    /// no page moves another's, and a page's go as it leaves, is put out or goes away
    /// (#12071, #12109).
    postmortem_awareness: AwarenessOwnershipStore,
    /// Debounced write-back timers keyed by lowercased `incident_id` (#14118).
    write_back_timers: Mutex<HashMap<String, ScheduledWriteBack>>,
    /// Idle editing-session settle timers keyed by lowercased `incident_id` (#14118).
    session_timers: Mutex<HashMap<String, ScheduledSessionClose>>,
    timer_generation: AtomicU64,
    master_api_key_invalidations: AtomicU64,
    /// How many changes of access were heard, each counted once nothing from before it is kept
    /// and before the pages in the rooms are asked about: a page let into a room meanwhile sees
    /// that it has to be asked about too.
    access_changes: AtomicU64,
    /// How many times incidents or their owners changed, each counted before the pages in their
    /// postmortems are asked about: a page let in meanwhile sees that it has to be asked about
    /// too.
    incident_changes: AtomicU64,
    /// Where the connections it refuses and takes are counted.
    connection_counts: Mutex<Option<Arc<RealtimeConnectionCounts>>>,
}

impl Drop for RealtimeServer {
    fn drop(&mut self) {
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
    delivery_decision_timeout: Duration,
    session_tick: Duration,
    connection_counts: Option<Arc<RealtimeConnectionCounts>>,
    session_cache: Option<SessionCache>,
    awareness_ownership: Option<AwarenessOwnershipStore>,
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
            delivery_decision_timeout: DEFAULT_DELIVERY_DECISION_TIMEOUT,
            session_tick: Duration::from_secs(1),
            connection_counts: None,
            session_cache: None,
            awareness_ownership: None,
        }
    }

    /// Attaches a shared cache (such as Valkey) for fast active polling-session checks before
    /// relaying long-polling requests across replicas. When it is Valkey, the replicas agree
    /// there on which page speaks for each cursor of a postmortem too (#12109).
    #[must_use]
    pub fn session_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.session_cache = Some(SessionCache(cache));
        self
    }

    /// Keeps which page speaks for each cursor of a postmortem in `ownership`, in place of the
    /// shared cache's: a test's, with keys and times of its own.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn awareness_ownership(mut self, ownership: AwarenessOwnershipStore) -> Self {
        self.awareness_ownership = Some(ownership);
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
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn timings(mut self, timings: EngineTimings) -> Self {
        self.timings = timings;
        self
    }

    /// Configures per-socket payload, outbound queue, and room membership caps.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn socket_limits(mut self, limits: SocketLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Configures collaborative postmortem write-back and session-close timings.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn postmortem_timings(mut self, timings: PostmortemWriteBackTimings) -> Self {
        self.postmortem_timings = timings;
        self
    }

    /// Looks for sessions to renew or end every `every` once started (every second by default).
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn session_tick(mut self, every: Duration) -> Self {
        self.session_tick = every;
        self
    }

    /// Sets the maximum time a permission read during event delivery may take before being given
    /// up (`DEFAULT_DELIVERY_DECISION_TIMEOUT` = 10s by default).
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn delivery_decision_timeout(mut self, timeout: Duration) -> Self {
        self.delivery_decision_timeout = timeout;
        self
    }

    /// The server, not yet listening to its bus.
    pub fn build(self) -> Arc<RealtimeServer> {
        let awareness_ownership = self.awareness_ownership.unwrap_or_else(|| {
            AwarenessOwnershipStore::new(self.session_cache.as_ref().map(|cache| &*cache.0))
        });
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
            self.delivery_decision_timeout,
            self.session_cache,
            awareness_ownership,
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
        let server = self.build();
        server.start_cluster_listeners().await?;
        server.spawn_session_watcher(session_tick);
        server.spawn_awareness_refresh();
        if let Some(interval) = settle_sweep {
            server.spawn_postmortem_settle_watcher(interval);
        }
        Ok(server)
    }
}

impl RealtimeServer {
    /// Creates an in-memory `RealtimeServer` (a bus of its own, an in-memory postmortem store)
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
    #[cfg(any(test, feature = "testkit"))]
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
            DEFAULT_DELIVERY_DECISION_TIMEOUT,
            None,
            AwarenessOwnershipStore::new(None),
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
        delivery_decision_timeout: Duration,
        session_cache: Option<SessionCache>,
        postmortem_awareness: AwarenessOwnershipStore,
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
            bus,
            sockets: Mutex::new(HashMap::new()),
            newest_sessions: Mutex::new(VecDeque::new()),
            timings,
            limits,
            postmortem_timings,
            delivery_decision_timeout,
            model_deliveries: Mutex::new(HashMap::new()),
            postmortem_deliveries: Mutex::new(HashMap::new()),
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
            write_back_timers: Mutex::new(HashMap::new()),
            session_timers: Mutex::new(HashMap::new()),
            timer_generation: AtomicU64::new(0),
            master_api_key_invalidations: AtomicU64::new(0),
            access_changes: AtomicU64::new(0),
            incident_changes: AtomicU64::new(0),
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
            // A poll whose page left takes no messages: they wait for its next one.
            .route_layer(middleware::from_fn(end_with_client))
            .with_state(self.clone())
    }

    /// Starts background cluster & access-change subscription loops for multi-replica HA.
    pub async fn start_cluster_listeners(
        self: &Arc<Self>,
    ) -> Result<(tokio::task::JoinHandle<()>, tokio::task::JoinHandle<()>), ou_cache::CacheError>
    {
        let mut cluster_rx = self.bus.subscribe_cluster_events().await?;
        self.cluster_listening.store(true, Ordering::Release);
        let srv_c = self.clone();
        // Each message on its own: every server hears it, and one it cannot take must not
        // end what hears the next. Slow deliveries run on per-project/table and per-incident
        // queues so relays and other projects never wait behind them.
        let cluster_handle = tokio::spawn(essential(
            "What other servers' realtime messages do",
            async move {
                while let Some(item) = cluster_rx.recv().await {
                    match item {
                        ClusterFeedItem::Message(msg) => {
                            let _ = caught(srv_c.handle_remote_cluster_message(msg)).await;
                        }
                        ClusterFeedItem::ResyncRequired => {
                            let srv_r = srv_c.clone();
                            tokio::spawn(async move {
                                let _ = caught(srv_r.handle_cluster_resync()).await;
                            });
                        }
                    }
                }
            },
        ));

        let mut access_rx = self.bus.subscribe_access_changes().await?;
        let srv_a = self.clone();
        let access_handle = tokio::spawn(essential(
            "What changes of access do to realtime",
            async move {
                while let Some(change) = access_rx.recv().await {
                    let _ = caught(srv_a.apply_access_change(change)).await;
                }
            },
        ));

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
                let _ = caught(async { srv.tick_sessions() }).await;
            }
        })
    }

    /// Renews the claims of the pages connected here on their postmortem cursors, for as long as
    /// the server runs: a page whose cursor stands still keeps speaking for it.
    fn spawn_awareness_refresh(self: &Arc<Self>) {
        let weak: Weak<Self> = Arc::downgrade(self);
        let every = self.postmortem_awareness.refresh_interval();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                let Some(server) = weak.upgrade() else {
                    return;
                };
                server.postmortem_awareness.refresh().await;
            }
        });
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
                let _ = caught(srv.settle_due_postmortems()).await;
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
        if result.is_note_written && !self.postmortem_store.announces_note_writes() {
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
            for chunk in item.clients.chunks(MAX_AWARENESS_CLIENTS_PER_UPDATE) {
                let update = BASE64_STANDARD.encode(write_awareness_left(chunk));
                self.broadcast_postmortem_awareness(
                    &item.tenant_id,
                    &item.incident_id,
                    update,
                    Some(socket_id),
                )
                .await;
            }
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
            let room = postmortem_document_room_id(&item.tenant_id, &item.incident_id);
            let recipients: Vec<String> = self
                .rooms
                .sockets_in_room(&room)
                .into_iter()
                .filter(|other_sid| {
                    other_sid != socket_id && self.sessions.get_active_session(other_sid).is_some()
                })
                .collect();
            let mut cluster_messages = Vec::new();
            for chunk in item.clients.chunks(MAX_AWARENESS_CLIENTS_PER_UPDATE) {
                let update = BASE64_STANDARD.encode(write_awareness_left(chunk));
                let evt = PostmortemDocumentEvent {
                    kind: PostmortemDocumentEventKind::Awareness,
                    update,
                };
                let payload = json!(&evt);
                for other_sid in &recipients {
                    if let Some(sock) = self.get_socket(other_sid) {
                        sock.emit_event(&room, payload.clone());
                    }
                }
                cluster_messages.push(ClusterMessage::PostmortemEvent {
                    origin: self.bus.node_id().to_string(),
                    tenant_id: item.tenant_id.clone(),
                    incident_id: item.incident_id.clone(),
                    event: evt,
                    exclude_socket_id: Some(socket_id.to_string()),
                });
            }
            if !cluster_messages.is_empty() {
                let bus = self.bus.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        for cluster_msg in cluster_messages {
                            let _ = bus.publish_cluster(&cluster_msg).await;
                        }
                    });
                }
            }
        }
    }

    async fn broadcast_settle_effects(&self, incident_id: &str, result: &PostmortemSettleResult) {
        self.broadcast_write_back_effects(incident_id, &result.write_back)
            .await;
        let version_id =
            (result.version_id.as_ref()).filter(|_| !self.postmortem_store.announces_note_writes());
        if let (Some(version_id), Some(ref closed)) = (version_id, &result.closed_session) {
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
    #[cfg(any(test, feature = "testkit"))]
    pub fn sessions(&self) -> &RealtimeSessions {
        &self.sessions
    }

    /// Returns the `RealtimeBus`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn bus(&self) -> &RealtimeBus {
        &self.bus
    }

    /// Returns count of connected sockets on this replica.
    pub fn connected_socket_count(&self) -> usize {
        self.sockets.lock().len()
    }

    /// Returns count of `MasterApiKeyChanged` invalidations received.
    #[cfg(any(test, feature = "testkit"))]
    pub fn master_api_key_invalidation_count(&self) -> u64 {
        self.master_api_key_invalidations.load(Ordering::SeqCst)
    }

    // ========================================================================
    // Server -> Client Emission & Cross-Replica Broadcast API
    // ========================================================================

    /// Hands a model event to the authorized listeners here, and to the other servers for theirs.
    pub async fn emit_model_event(
        &self,
        tenant_id: &str,
        model_name: &str,
        event_type: ModelEventType,
        model_id: &str,
    ) {
        count_events(model_name, event_type.as_str(), EventOutcome::Enqueued, 1);
        let model_ids = vec![model_id.to_string()];
        let owner_ids = HashMap::new();
        self.deliver_model_events_locally(
            tenant_id,
            model_name,
            event_type,
            (&model_ids, &owner_ids, None),
        )
        .await;
        let message = ClusterMessage::ModelEvents {
            origin: self.bus.node_id().to_string(),
            tenant_id: tenant_id.to_string(),
            model_name: model_name.to_string(),
            event_type,
            model_ids,
            owner_ids,
            readers_before: None,
        };
        let _ = self.bus.publish_cluster(&message).await;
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

        let readable = match tokio::time::timeout(
            self.delivery_decision_timeout,
            self.audience.get_readable_ids_with_owners(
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
            ),
        )
        .await
        {
            Ok(readable) => readable,
            Err(_) => {
                tracing::warn!(
                    tenant_id = %tenant_id,
                    model_name = %model_name,
                    event_type = %event_type.as_str(),
                    record_count = model_ids.len(),
                    timeout_ms = self.delivery_decision_timeout.as_millis(),
                    "Timed out deciding realtime event delivery"
                );
                let dropped = u64::try_from(model_ids.len()).unwrap_or(u64::MAX);
                count_events(
                    model_name,
                    event_type.as_str(),
                    EventOutcome::Dropped,
                    dropped,
                );
                return None;
            }
        };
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
            keep_readers_before(
                &mut self.readers_before.lock(),
                request_id.clone(),
                readable,
                Instant::now(),
                MAX_READERS_BEFORE_ENTRIES,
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
        // First, so that nothing more of a postmortem goes to a page that may read it no more.
        // A new record takes nothing away.
        if event_type != ModelEventType::Create {
            let _ = tokio::time::timeout(
                self.delivery_decision_timeout,
                self.recheck_changed_postmortems(tenant_id, model_name, model_ids),
            )
            .await;
        }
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

    /// Tells the pages listening here for `tenant_id`'s usage that it changed.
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
            let may_read = tokio::time::timeout(
                self.delivery_decision_timeout,
                self.may_read_postmortem(&sid, tenant_id, incident_id),
            )
            .await
            .unwrap_or_default();
            if let (true, Some(sock)) = (may_read, self.get_socket(&sid)) {
                sock.emit_event(&room, payload.clone());
            }
        }
    }
}

/// Who a message about a postmortem says it is from when no server sent it: every server hears
/// it, the one in the sender's process too, and none takes it for another server's.
const POSTMORTEM_DOCUMENT_ORIGIN: &str = "postmortem-document";

/// Merges a note written anywhere but the postmortem editor - the API, a template, OneUptime AI -
/// into the incident's document, and sends what that changed to the pages editing it, whichever
/// server they are connected to (`PostmortemCollaboration.onNoteWrittenElsewhere`, #16835).
/// Answers whether it changed anything. Nothing happens for an incident whose postmortem nobody
/// opened yet: its note is what its document will be made from.
///
/// It needs no [`RealtimeServer`]: the hooks of an incident's update call it, in whichever
/// process the update is made. It waits for the document's lock, which a write-back holds while
/// it writes the note, so a hook never waits for it, and never calls it for the postmortem
/// editor's own write (`WriteSource::PostmortemEditor`).
///
/// # Errors
///
/// When the document cannot be read or written: it takes the note in when it is next opened.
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
    publish_from_no_server(
        bus,
        &ClusterMessage::PostmortemEvent {
            origin: POSTMORTEM_DOCUMENT_ORIGIN.to_string(),
            tenant_id: tenant_id.to_string(),
            incident_id: incident_id.to_string(),
            event: PostmortemDocumentEvent {
                kind: PostmortemDocumentEventKind::Update,
                update,
            },
            exclude_socket_id: None,
        },
    )
    .await;
    Ok(true)
}

/// Tells every server's pages what settling a postmortem's document changed, for a process with
/// no pages of its own - the workers' `PostmortemDocument:Settle` (#16836): what a note written
/// elsewhere changed of the document, and the incident, its postmortem's version and its feed
/// entry, as [`RealtimeServer::settle_postmortem`] tells them. `store` is the one that settled it.
pub async fn publish_postmortem_settle_effects(
    store: &dyn PostmortemDocumentStore,
    bus: &RealtimeBus,
    incident_id: &str,
    result: &PostmortemSettleResult,
) {
    let write_back = &result.write_back;
    if let (Some(tenant_id), Some(update)) = (&write_back.project_id, &write_back.merged_update) {
        publish_from_no_server(
            bus,
            &ClusterMessage::PostmortemEvent {
                origin: POSTMORTEM_DOCUMENT_ORIGIN.to_string(),
                tenant_id: tenant_id.clone(),
                incident_id: incident_id.to_string(),
                event: PostmortemDocumentEvent {
                    kind: PostmortemDocumentEventKind::Update,
                    update: update.clone(),
                },
                exclude_socket_id: None,
            },
        )
        .await;
    }
    let is_told_already = store.announces_note_writes();
    let written = write_back.is_note_written && !is_told_already;
    let closed_in = result
        .closed_session
        .as_ref()
        .map(|closed| &closed.project_id);
    let records = [
        (
            "Incident",
            ModelEventType::Update,
            write_back.project_id.as_ref(),
            written.then_some(incident_id),
        ),
        (
            "IncidentPostmortemVersion",
            ModelEventType::Create,
            closed_in,
            result.version_id.as_deref().filter(|_| !is_told_already),
        ),
        (
            "IncidentFeed",
            ModelEventType::Create,
            closed_in,
            result.feed_id.as_deref(),
        ),
    ];
    for (model_name, event_type, tenant_id, model_id) in records {
        let (Some(tenant_id), Some(model_id)) = (tenant_id, model_id) else {
            continue;
        };
        publish_from_no_server(
            bus,
            &ClusterMessage::ModelEvents {
                origin: POSTMORTEM_DOCUMENT_ORIGIN.to_string(),
                tenant_id: tenant_id.clone(),
                model_name: model_name.to_string(),
                event_type,
                model_ids: vec![model_id.to_string()],
                owner_ids: HashMap::new(),
                readers_before: None,
            },
        )
        .await;
    }
}

/// Stores a pre-write readability snapshot, pruning expired entries and evicting the oldest
/// entry if `max_entries` would otherwise be exceeded.
fn keep_readers_before(
    kept: &mut HashMap<String, ReadersBefore>,
    request_id: String,
    readable: HashMap<String, HashSet<String>>,
    now: Instant,
    max_entries: usize,
) {
    kept.retain(|_, before| now.saturating_duration_since(before.at) < READERS_BEFORE_KEPT_FOR);
    if max_entries == 0 {
        kept.clear();
        return;
    }
    if kept.len() >= max_entries && !kept.contains_key(&request_id) {
        if let Some(oldest_key) = kept
            .iter()
            .min_by_key(|(_, before)| before.at)
            .map(|(key, _)| key.clone())
        {
            kept.remove(&oldest_key);
        }
    }
    kept.insert(request_id, ReadersBefore { at: now, readable });
}

/// Publishes `message` on `bus`. One that cannot be published is said in the log: the pages read
/// what it would have told them when they next load it.
async fn publish_from_no_server(bus: &RealtimeBus, message: &ClusterMessage) {
    if let Err(error) = bus.publish_cluster(message).await {
        tracing::warn!(%error, "The pages open on a postmortem could not be told that it changed");
    }
}

#[cfg(test)]
mod release_chunk_tests {
    use super::*;
    use crate::access::{AuthProviderError, RealtimeAuthProvider};
    use crate::bus::{ClusterMessage, RealtimeBus};
    use async_trait::async_trait;
    use ou_cache::{CacheError, PubSubBackend};
    use tokio::sync::{broadcast, mpsc};

    #[derive(Debug)]
    struct NoopAuth;

    #[async_trait]
    impl RealtimeAuthProvider for NoopAuth {
        async fn authenticate_join(
            &self,
            _creds: &HandshakeCredentials,
            _tenant_id: &str,
            _model_name: Option<&str>,
        ) -> Result<HandshakeAuthResult, AuthProviderError> {
            Ok(HandshakeAuthResult::NotAuthorized)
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
    }

    struct CapturePubSub {
        tx: broadcast::Sender<ClusterMessage>,
    }

    impl CapturePubSub {
        fn new() -> Self {
            let (tx, _) = broadcast::channel(32);
            Self { tx }
        }
    }

    #[async_trait]
    impl PubSubBackend for CapturePubSub {
        async fn publish(&self, _channel: &str, payload: String) -> Result<(), CacheError> {
            if let Ok(msg) = serde_json::from_str::<ClusterMessage>(&payload) {
                let _ = self.tx.send(msg);
            }
            Ok(())
        }

        async fn subscribe(&self, _channel: &str) -> Result<mpsc::Receiver<String>, CacheError> {
            let (_tx, rx) = mpsc::channel(1);
            Ok(rx)
        }
    }

    #[tokio::test]
    async fn released_awareness_broadcasts_chunk_large_client_lists() {
        let pubsub = Arc::new(CapturePubSub::new());
        let server = RealtimeServerBuilder::new(
            Arc::new(NoopAuth),
            Arc::new(InMemoryPostmortemDocumentStore::default()),
            RealtimeBus::with_pubsub(pubsub.clone()),
        )
        .start()
        .await;
        assert!(server.is_ok());
        let Ok(server) = server else {
            return;
        };
        let mut rx = pubsub.tx.subscribe();

        let total = MAX_AWARENESS_CLIENTS_PER_UPDATE * 2 + 3;
        let clients: Vec<(u64, u64)> = (1..=total as u64).map(|id| (id, id)).collect();
        let released = vec![ReleasedRoomAwareness {
            tenant_id: "11111111-1111-4111-8111-111111111111".to_string(),
            incident_id: "22222222-2222-4222-8222-222222222222".to_string(),
            clients: clients.clone(),
        }];

        // Async path chunks into 3 frames (16, 16, 3), each decodable by read_awareness_update.
        server
            .broadcast_released_awareness("sock-a", released.clone())
            .await;
        let mut decoded_async = Vec::new();
        for expected_len in [
            MAX_AWARENESS_CLIENTS_PER_UPDATE,
            MAX_AWARENESS_CLIENTS_PER_UPDATE,
            3,
        ] {
            let msg = rx.try_recv();
            assert!(
                matches!(msg, Ok(ClusterMessage::PostmortemEvent { .. })),
                "expected PostmortemEvent, got {msg:?}"
            );
            if let Ok(ClusterMessage::PostmortemEvent { event, .. }) = msg {
                let raw = BASE64_STANDARD.decode(&event.update);
                assert!(raw.is_ok());
                if let Ok(raw) = raw {
                    let entries = read_awareness_update(&raw);
                    assert!(entries.is_some());
                    if let Some(entries) = entries {
                        assert_eq!(entries.len(), expected_len);
                        decoded_async.extend(entries.into_iter().map(|e| e.client_id));
                    }
                }
            }
        }
        assert_eq!(decoded_async, (1..=total as u64).collect::<Vec<_>>());

        // Sync path also chunks into 3 bounded frames.
        server.broadcast_released_awareness_sync("sock-a", released);
        let mut decoded_sync = Vec::new();
        for expected_len in [
            MAX_AWARENESS_CLIENTS_PER_UPDATE,
            MAX_AWARENESS_CLIENTS_PER_UPDATE,
            3,
        ] {
            let msg = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await;
            assert!(
                matches!(msg, Ok(Ok(ClusterMessage::PostmortemEvent { .. }))),
                "expected PostmortemEvent, got {msg:?}"
            );
            if let Ok(Ok(ClusterMessage::PostmortemEvent { event, .. })) = msg {
                let raw = BASE64_STANDARD.decode(&event.update);
                assert!(raw.is_ok());
                if let Ok(raw) = raw {
                    let entries = read_awareness_update(&raw);
                    assert!(entries.is_some());
                    if let Some(entries) = entries {
                        assert_eq!(entries.len(), expected_len);
                        decoded_sync.extend(entries.into_iter().map(|e| e.client_id));
                    }
                }
            }
        }
        assert_eq!(decoded_sync, (1..=total as u64).collect::<Vec<_>>());
    }
}
