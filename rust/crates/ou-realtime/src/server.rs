//! Wire-compatible Socket.IO v4 / Engine.IO v4 Axum server mounted at
//! `/realtime/socket` (WebSocket + HTTP long-polling transports, room lifecycle,
//! session expiry/renewal, and multi-replica HA fan-out).

use crate::access::{
    AccessChange, AudienceQuery, HandshakeAuthResult, HandshakeCredentials, JoinRefusal,
    PostmortemAccess, RealtimeAudience, RealtimeAuthProvider, RealtimeJoinAccess,
    RealtimeReaderIdentity, RealtimeReaders, RealtimeSessions,
};
use crate::bus::{
    tag_of, waiting_events, ActiveRoomRegistry, BatchKey, ClusterMessage, EngineAnswer,
    ModelEventBatcher, ReadersBeforeAnswer, RealtimeBus,
};
use crate::postmortem::{
    InMemoryPostmortemDocumentStore, PostmortemDocumentKnownState, PostmortemDocumentStore,
    PostmortemSettleResult, PostmortemWriteBack, MAX_POSTMORTEM_DOCUMENTS_PER_SETTLE_RUN,
    POSTMORTEM_EDITING_SESSION_IDLE_MS, POSTMORTEM_SESSION_CLOSE_GRACE_MS,
    POSTMORTEM_WRITE_BACK_MAX_WAIT_MS, POSTMORTEM_WRITE_BACK_QUIET_MS,
};
use crate::protocol::{
    EngineOpenPayload, EnginePacket, SocketPacket, DEFAULT_MAX_PAYLOAD_BYTES,
    DEFAULT_PING_INTERVAL_MS, DEFAULT_PING_TIMEOUT_MS, ENGINE_IO_POLLING_SEPARATOR,
    ENGINE_IO_VERSION,
};
use crate::rooms::{
    client_events, model_room_id, postmortem_document_room_id, project_usage_room_id,
    record_room_id, room_tenant_id, server_events, JoinAnswer, JoinOutcome,
    ListenToModelEventPayload, ListenToProjectUsagePayload, ModelEventType, ModelEventWirePayload,
    PostmortemDocumentAwarenessRequest, PostmortemDocumentEvent, PostmortemDocumentEventKind,
    PostmortemDocumentJoinAnswer, PostmortemDocumentJoinRequest, PostmortemDocumentLeaveRequest,
    PostmortemDocumentRefusal, PostmortemDocumentUpdateAnswer, PostmortemDocumentUpdateRequest,
    ProjectTenantPayload,
};
use axum::body::Body;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use futures::StreamExt as _;
use ou_admin::realtime_connections::{
    RealtimeConnectionCounts, RealtimeConnectionErrorKind, RealtimeTransport,
};
use ou_runtime::app_metrics::realtime::{
    self as live_updates, count_events, observe_live_updates, EventOutcome, LiveUpdatesNow,
};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, Notify};
use uuid::Uuid;

/// Default Socket.IO / Engine.IO mount path matching OneUptime Nginx & client config.
pub const REALTIME_SOCKET_PATH: &str = "/realtime/socket";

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
    WebSocket(mpsc::UnboundedSender<EnginePacket>),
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
    fn new(socket_id: String, creds: HandshakeCredentials, sink: SocketSink) -> Self {
        Self {
            socket_id,
            creds,
            sink: Mutex::new(sink),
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
        match &mut *self.sink.lock() {
            SocketSink::WebSocket(tx) => {
                let _ = tx.send(packet);
            }
            SocketSink::Polling(queue) => queue.push_back(packet),
        }
        self.wakeup.notify_waiters();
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
    fn move_to_websocket(&self, out: mpsc::UnboundedSender<EnginePacket>) {
        let mut sink = self.sink.lock();
        let waiting = sink.take_queued().unwrap_or_default();
        // A noop was for a poll only, to let it go.
        for packet in waiting.into_iter().filter(|p| *p != EnginePacket::Noop) {
            let _ = out.send(packet);
        }
        *sink = SocketSink::WebSocket(out);
        drop(sink);
        self.wakeup.notify_waiters();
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

/// A relayed request's wait for its answer, given up however the request ends: answered,
/// timed out, or left by its client.
struct PendingRelay<'a> {
    relays: &'a Mutex<HashMap<String, oneshot::Sender<EngineAnswer>>>,
    request_id: String,
}

impl<'a> PendingRelay<'a> {
    fn new(
        relays: &'a Mutex<HashMap<String, oneshot::Sender<EngineAnswer>>>,
        request_id: String,
        answered: oneshot::Sender<EngineAnswer>,
    ) -> Self {
        relays.lock().insert(request_id.clone(), answered);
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
    postmortem_timings: PostmortemWriteBackTimings,
    relays: Mutex<HashMap<String, oneshot::Sender<EngineAnswer>>>,
    /// Who among its pages could read the records of a write before it was made, by the
    /// question's id ([`ClusterMessage::ReadersBefore`]), until the write's events are told.
    readers_before: Mutex<HashMap<String, ReadersBefore>>,
    /// Per-(socket_id, room_id) known server state from join time, cleared after first edit (#14117).
    postmortem_known: Mutex<HashMap<(String, String), PostmortemDocumentKnownState>>,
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
    postmortem_timings: PostmortemWriteBackTimings,
    session_tick: Duration,
    connection_counts: Option<Arc<RealtimeConnectionCounts>>,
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
            postmortem_timings: PostmortemWriteBackTimings::default(),
            session_tick: Duration::from_secs(1),
            connection_counts: None,
        }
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
        let server = RealtimeServer::assemble(
            self.provider,
            self.bus,
            (
                Arc::new(RealtimeReaders::new()),
                Arc::new(RealtimeSessions::new()),
            ),
            self.postmortem_store,
            self.timings,
            self.postmortem_timings,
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
        if let Some(interval) = settle_sweep {
            server.spawn_postmortem_settle_watcher(interval);
        }
        Ok(server)
    }
}

impl RealtimeServer {
    /// Creates a single-node `RealtimeServer` (in-memory Tokio broadcast bus, zero Valkey).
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
            PostmortemWriteBackTimings::default(),
        )
    }

    fn assemble(
        provider: Arc<dyn RealtimeAuthProvider>,
        bus: RealtimeBus,
        (readers, sessions): (Arc<RealtimeReaders>, Arc<RealtimeSessions>),
        postmortem_store: Arc<dyn PostmortemDocumentStore>,
        timings: EngineTimings,
        postmortem_timings: PostmortemWriteBackTimings,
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
            postmortem_timings,
            relays: Mutex::new(HashMap::new()),
            readers_before: Mutex::new(HashMap::new()),
            postmortem_known: Mutex::new(HashMap::new()),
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
        (model_ids, owner_ids, readers_before): (
            &[String],
            &HashMap<String, String>,
            Option<&str>,
        ),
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

    /// Whether the person of `socket_id`'s session may read the incident's postmortem now.
    async fn may_read_postmortem(
        &self,
        socket_id: &str,
        tenant_id: &str,
        incident_id: &str,
    ) -> bool {
        let Some(session) = self.sessions.get_active_session(socket_id) else {
            return false;
        };
        let Ok(Some(reader)) = self
            .readers
            .get_reader(self.provider.as_ref(), &session.identity(), tenant_id)
            .await
        else {
            return false;
        };
        self.provider
            .check_postmortem_access(&reader, incident_id)
            .await
            .is_ok_and(|access| access != PostmortemAccess::Denied)
    }

    /// Applies an `AccessChange` locally immediately AND broadcasts it (chunked `<= 500`
    /// for `SessionsEnded`) over `oneuptime:realtime:access-changes` to sibling replicas.
    pub async fn announce_access_change(&self, change: AccessChange) {
        for part in change.split_for_publish() {
            self.apply_access_change(part.clone()).await;
            let _ = self.bus.publish_access_change(part).await;
        }
    }

    /// Applies a single `AccessChange` on this replica.
    pub async fn apply_access_change(&self, change: AccessChange) {
        match change {
            AccessChange::PermissionsChanged {
                user_id,
                project_id,
            } => {
                if let Some(uid) = user_id {
                    self.readers.forget_user(&uid, project_id.as_deref());
                } else if let Some(pid) = project_id {
                    self.readers.forget_project(&pid);
                }
            }
            AccessChange::AccountChanged { user_id } => {
                self.readers.forget_user(&user_id, None);
            }
            AccessChange::SessionsEnded {
                user_id,
                session_ids,
            } => {
                let ids = session_ids.unwrap_or_default();
                let evicted = self.sessions.end_where(user_id.as_deref(), &ids);
                for sid in evicted {
                    self.evict_socket_session(&sid, true);
                }
                if let Some(uid) = user_id {
                    self.readers.forget_user(&uid, None);
                }
            }
            AccessChange::SignInRulesChanged { project_id } => {
                self.recheck_project_access(project_id.as_deref()).await;
            }
            AccessChange::ProjectBlockChanged { project_id } => {
                self.readers.forget_project(&project_id);
                self.recheck_project_access(Some(&project_id)).await;
            }
            AccessChange::SessionLengthsChanged => {
                self.provider.forget_session_lengths();
                if let Ok(lengths) = self.provider.session_lengths().await {
                    let evicted = self.sessions.apply_session_lengths(lengths);
                    for sid in evicted {
                        self.evict_socket_session(&sid, true);
                    }
                }
            }
            AccessChange::ProjectUsageChanged { project_id } => {
                self.deliver_project_usage_locally(&project_id).await;
            }
            AccessChange::MasterApiKeyChanged => {
                self.master_api_key_invalidations
                    .fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    async fn recheck_project_access(&self, project_id: Option<&str>) {
        let socket_ids = self.rooms.sockets_in_project(project_id);
        for sid in socket_ids {
            let Some(sock) = self.get_socket(&sid) else {
                continue;
            };
            let projects_to_check: Vec<String> = match project_id {
                Some(pid) => vec![pid.trim().to_ascii_lowercase()],
                None => self.rooms.projects_of_socket(&sid),
            };
            for pid in projects_to_check {
                match self
                    .provider
                    .authenticate_join(&sock.creds, &pid, None)
                    .await
                {
                    Ok(HandshakeAuthResult::Allowed { .. }) => {}
                    // The page is told which project's rooms it is no longer in, whatever it
                    // still held of them (#12589): it asks for a room only once.
                    Ok(HandshakeAuthResult::SsoRequired) => {
                        self.rooms.leave_project_rooms(&sid, &pid);
                        self.forget_postmortem_known_for_project(&sid, &pid);
                        sock.emit_event(
                            server_events::PROJECT_ROOMS_LEFT,
                            json!(ProjectTenantPayload {
                                tenant_id: pid.clone()
                            }),
                        );
                        sock.emit_event(
                            server_events::SSO_AUTHORIZATION_REQUIRED,
                            json!(ProjectTenantPayload { tenant_id: pid }),
                        );
                    }
                    Ok(HandshakeAuthResult::AuthenticationRequired) => {
                        let newly_ended = self.sessions.end_socket(&sid);
                        self.evict_socket_session(&sid, newly_ended);
                    }
                    Ok(HandshakeAuthResult::NotAuthorized) => {
                        self.rooms.leave_project_rooms(&sid, &pid);
                        self.forget_postmortem_known_for_project(&sid, &pid);
                        sock.emit_event(
                            server_events::PROJECT_ROOMS_LEFT,
                            json!(ProjectTenantPayload { tenant_id: pid }),
                        );
                    }
                    Err(_) => {}
                }
                // Ended while it was asked: it holds no rooms to ask about any more.
                if self.sessions.has_ended(&sid) {
                    break;
                }
            }
        }
    }

    async fn handle_remote_cluster_message(self: &Arc<Self>, msg: ClusterMessage) {
        match msg {
            ClusterMessage::ModelEvents {
                tenant_id,
                model_name,
                event_type,
                model_ids,
                owner_ids,
                readers_before,
                ..
            } => {
                self.deliver_model_events_locally(
                    &tenant_id,
                    &model_name,
                    event_type,
                    (&model_ids, &owner_ids, readers_before.as_deref()),
                )
                .await;
            }
            ClusterMessage::ReadersBefore {
                origin,
                request_id,
                tenant_id,
                model_name,
                event_type,
                model_ids,
            } => {
                // Worked out on a task of its own: the write waits for it, the other messages
                // do not.
                let server = self.clone();
                tokio::spawn(async move {
                    server
                        .answer_readers_before(
                            &origin,
                            request_id,
                            (&tenant_id, &model_name, event_type),
                            &model_ids,
                        )
                        .await;
                });
            }
            ClusterMessage::ProjectUsage { tenant_id, .. } => {
                self.deliver_project_usage_locally(&tenant_id).await;
            }
            ClusterMessage::PostmortemEvent {
                tenant_id,
                incident_id,
                event,
                exclude_socket_id,
                ..
            } => {
                self.deliver_postmortem_event_locally(
                    &tenant_id,
                    &incident_id,
                    &event,
                    exclude_socket_id.as_deref(),
                )
                .await;
            }
            ClusterMessage::EngineRequest {
                origin,
                to,
                request_id,
                sid,
                body,
            } if to == self.bus.node_tag() => {
                // Answered as the request would be here; a poll waits as long as it would.
                let server = self.clone();
                tokio::spawn(async move {
                    let answer = match server.get_socket(&sid) {
                        Some(sock) => server.answer_locally(&sock, body).await,
                        None => unknown_session(),
                    };
                    let reply = ClusterMessage::EngineReply {
                        origin: server.bus.node_id().to_string(),
                        to: tag_of(&origin),
                        request_id,
                        answer,
                    };
                    let _ = server.bus.publish_cluster(&reply).await;
                });
            }
            ClusterMessage::EngineReply {
                to,
                request_id,
                answer,
                ..
            } if to == self.bus.node_tag() => {
                // A request given up meanwhile is answered no more.
                let waiting = self.relays.lock().remove(&request_id);
                if let Some(waiting) = waiting {
                    let _ = waiting.send(answer);
                }
            }
            // For another replica.
            ClusterMessage::EngineRequest { .. } | ClusterMessage::EngineReply { .. } => {}
        }
    }

    fn forget_postmortem_known_for_socket(&self, socket_id: &str) {
        self.postmortem_known
            .lock()
            .retain(|(sid, _), _| sid != socket_id);
    }

    fn forget_postmortem_known_for_project(&self, socket_id: &str, project_id: &str) {
        let project_lower = project_id.trim().to_ascii_lowercase();
        self.postmortem_known.lock().retain(|(sid, room), _| {
            sid != socket_id || room_tenant_id(room).as_deref() != Some(project_lower.as_str())
        });
    }

    /// Takes a socket whose session ended out of every room it joined (`RealtimeSessions.end`),
    /// telling it why if its session has `newly_ended`: one that had ended already was told then.
    fn evict_socket_session(&self, socket_id: &str, newly_ended: bool) {
        self.rooms.leave_all(socket_id);
        self.forget_postmortem_known_for_socket(socket_id);
        if let (true, Some(sock)) = (newly_ended, self.get_socket(socket_id)) {
            sock.emit_event(server_events::AUTHENTICATION_REQUIRED, json!({}));
        }
    }

    fn get_socket(&self, socket_id: &str) -> Option<Arc<ConnectedSocket>> {
        self.sockets.lock().get(socket_id).cloned()
    }

    /// A new session's socket, kept and pinged. Its id ends with this replica's tag, so any
    /// replica a request for it reaches knows which one holds it.
    fn open_socket(
        self: &Arc<Self>,
        creds: HandshakeCredentials,
        sink: SocketSink,
    ) -> Arc<ConnectedSocket> {
        let socket_id = format!("{}{}", Uuid::new_v4().simple(), self.bus.node_tag());
        let sock = Arc::new(ConnectedSocket::new(socket_id, creds, sink));
        self.sockets
            .lock()
            .insert(sock.socket_id.clone(), sock.clone());
        self.start_heartbeat(sock.clone());
        sock
    }

    /// Pings the socket's page every ping interval, closing the socket when a ping goes
    /// unanswered for the ping timeout (engine.io's "ping timeout"): the page is gone.
    fn start_heartbeat(self: &Arc<Self>, sock: Arc<ConnectedSocket>) {
        let server = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(server.timings.ping_interval).await;
                if sock.is_closed() {
                    return;
                }
                sock.send_engine(EnginePacket::Ping(None));
                let pong = tokio::time::timeout(server.timings.ping_timeout, sock.pong.notified());
                if pong.await.is_err() {
                    server.disconnect_socket(&sock.socket_id);
                    return;
                }
            }
        });
    }

    /// The OPEN packet of a session.
    fn open_packet(&self, sid: &str, upgrades: Vec<String>) -> EnginePacket {
        let millis = |duration: Duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        EnginePacket::Open(EngineOpenPayload {
            sid: sid.to_string(),
            upgrades,
            ping_interval: millis(self.timings.ping_interval),
            ping_timeout: millis(self.timings.ping_timeout),
            max_payload: DEFAULT_MAX_PAYLOAD_BYTES,
        })
    }

    fn disconnect_socket(&self, socket_id: &str) {
        let removed = self.sockets.lock().remove(socket_id);
        if let Some(sock) = removed {
            sock.close();
        }
        self.rooms.leave_all(socket_id);
        self.forget_postmortem_known_for_socket(socket_id);
        self.sessions.forget_socket(socket_id);
    }

    // ========================================================================
    // Inbound Engine.IO / Socket.IO Packet Dispatch
    // ========================================================================

    /// Takes one packet a client sent (one `read_client_packet` let through); `false` once
    /// the socket is closed.
    async fn handle_engine_packet(
        self: &Arc<Self>,
        sock: &Arc<ConnectedSocket>,
        packet: EnginePacket,
    ) -> bool {
        match packet {
            EnginePacket::Message(raw_sio) => match SocketPacket::decode(&raw_sio) {
                Ok(sio) => self.handle_socket_packet(sock, sio).await,
                // socket.io's Client.onerror: a packet it cannot read closes the connection.
                Err(_) => self.close_socket(sock),
            },
            // The answer to the last ping.
            EnginePacket::Pong(_) => {
                sock.pong.notify_one();
                true
            }
            // A noop, an upgrade or an OPEN: nothing to do.
            _ => true,
        }
    }

    async fn handle_socket_packet(
        self: &Arc<Self>,
        sock: &Arc<ConnectedSocket>,
        packet: SocketPacket,
    ) -> bool {
        // "/" is the only namespace there is.
        let in_namespace = |namespace: &str| namespace == "/" && *sock.connected_namespace.lock();
        match packet {
            SocketPacket::Connect { namespace, .. } if !in_namespace(&namespace) => {
                if namespace != "/" {
                    sock.send_socket_packet(&SocketPacket::ConnectError {
                        namespace,
                        data: json!({ "message": "Invalid namespace" }),
                    });
                    return true;
                }
                *sock.connected_namespace.lock() = true;
                // socket.io's `connection`: counted by the transport it is on now.
                if sock.is_polling() {
                    sock.connected_on_polling.store(true, Ordering::SeqCst);
                    self.count_connection(RealtimeTransport::Polling);
                } else {
                    self.count_connection(RealtimeTransport::WebSocket);
                }
                sock.send_socket_packet(&SocketPacket::Connect {
                    namespace: "/".to_string(),
                    data: Some(json!({ "sid": sock.socket_id })),
                });
                true
            }
            SocketPacket::Event {
                namespace,
                ack_id,
                event,
                args,
            } if in_namespace(&namespace) => {
                let first_arg = args.into_iter().next().unwrap_or(Value::Null);
                self.handle_client_event(sock, &event, first_arg, ack_id)
                    .await;
                true
            }
            // An answer to nothing this server asked: ignored, as socket.io ignores a bad ack.
            SocketPacket::Ack { namespace, .. } if in_namespace(&namespace) => true,
            // Leaving "/" leaves nothing to hear on the connection, which the page's client
            // closes then: it is closed here at once.
            SocketPacket::Disconnect { namespace } if in_namespace(&namespace) => {
                self.close_socket(sock)
            }
            // socket.io's Client.ondecoded: a packet for a namespace the socket is not in, a
            // second CONNECT, or a CONNECT_ERROR, is an invalid state that closes it.
            _ => self.close_socket(sock),
        }
    }

    /// Closes `sock`, returning `false` for what that leaves open. socket.io closes a
    /// long-polling socket once its next poll has heard so, where here it is closed at once
    /// and its next poll hears its session is unknown: its page reconnects either way.
    fn close_socket(&self, sock: &ConnectedSocket) -> bool {
        self.disconnect_socket(&sock.socket_id);
        false
    }

    async fn handle_client_event(
        self: &Arc<Self>,
        sock: &Arc<ConnectedSocket>,
        event: &str,
        payload: Value,
        ack_id: Option<u64>,
    ) {
        match event {
            client_events::LISTEN_TO_MODEL_EVENT => {
                let Ok(req) = serde_json::from_value::<ListenToModelEventPayload>(payload.clone())
                else {
                    answer_join(sock, ack_id, JoinOutcome::InvalidRequest);
                    return;
                };
                let Some(room) = req.target_room_id() else {
                    answer_join(sock, ack_id, JoinOutcome::InvalidRequest);
                    return;
                };

                let outcome = self
                    .join_access
                    .authorize_join(
                        &sock.socket_id,
                        &sock.creds,
                        &req.tenant_id,
                        Some(&req.model_name),
                    )
                    .await;

                match outcome {
                    JoinOutcome::Joined => {
                        self.rooms.join(&sock.socket_id, &room);
                    }
                    JoinOutcome::AuthenticationRequired => {
                        sock.emit_event(server_events::AUTHENTICATION_REQUIRED, payload);
                    }
                    JoinOutcome::SsoRequired => {
                        sock.emit_event(server_events::SSO_AUTHORIZATION_REQUIRED, payload);
                    }
                    JoinOutcome::NotAuthorized
                    | JoinOutcome::InvalidRequest
                    | JoinOutcome::Failed => {}
                }

                answer_join(sock, ack_id, outcome);
            }

            client_events::STOP_LISTEN_TO_MODEL_EVENT => {
                if let Ok(req) = serde_json::from_value::<ListenToModelEventPayload>(payload) {
                    if let Some(room) = req.target_room_id() {
                        self.rooms.leave(&sock.socket_id, &room);
                    }
                }
            }

            client_events::LISTEN_TO_PROJECT_USAGE => {
                let Ok(req) =
                    serde_json::from_value::<ListenToProjectUsagePayload>(payload.clone())
                else {
                    answer_join(sock, ack_id, JoinOutcome::InvalidRequest);
                    return;
                };
                let Some(room) = req.target_room_id() else {
                    answer_join(sock, ack_id, JoinOutcome::InvalidRequest);
                    return;
                };

                let outcome = self
                    .join_access
                    .authorize_join(&sock.socket_id, &sock.creds, &req.tenant_id, None)
                    .await;

                match outcome {
                    JoinOutcome::Joined => {
                        self.rooms.join(&sock.socket_id, &room);
                    }
                    JoinOutcome::AuthenticationRequired => {
                        sock.emit_event(server_events::AUTHENTICATION_REQUIRED, payload);
                    }
                    JoinOutcome::SsoRequired => {
                        sock.emit_event(server_events::SSO_AUTHORIZATION_REQUIRED, payload);
                    }
                    JoinOutcome::NotAuthorized
                    | JoinOutcome::InvalidRequest
                    | JoinOutcome::Failed => {}
                }

                answer_join(sock, ack_id, outcome);
            }

            client_events::STOP_LISTEN_TO_PROJECT_USAGE => {
                if let Ok(req) = serde_json::from_value::<ListenToProjectUsagePayload>(payload) {
                    if let Some(room) = req.target_room_id() {
                        self.rooms.leave(&sock.socket_id, &room);
                    }
                }
            }

            client_events::JOIN_POSTMORTEM_DOCUMENT => {
                let answer = self.handle_join_postmortem(sock, payload).await;
                sock.send_ack(ack_id, json!(answer));
            }

            client_events::POSTMORTEM_DOCUMENT_UPDATE => {
                let answer = self.handle_postmortem_update(sock, payload).await;
                sock.send_ack(ack_id, json!(answer));
            }

            client_events::POSTMORTEM_DOCUMENT_AWARENESS => {
                self.handle_postmortem_awareness(sock, payload).await;
            }

            client_events::LEAVE_POSTMORTEM_DOCUMENT => {
                if let Ok(req) = serde_json::from_value::<PostmortemDocumentLeaveRequest>(payload) {
                    if let Some(room) = req.target_room_id() {
                        self.rooms.leave(&sock.socket_id, &room);
                        self.postmortem_known
                            .lock()
                            .remove(&(sock.socket_id.clone(), room));
                    }
                }
            }

            _ => {}
        }
    }

    async fn handle_join_postmortem(
        &self,
        sock: &Arc<ConnectedSocket>,
        payload: Value,
    ) -> PostmortemDocumentJoinAnswer {
        let Ok(req) = serde_json::from_value::<PostmortemDocumentJoinRequest>(payload) else {
            return join_refused(PostmortemDocumentRefusal::InvalidRequest);
        };
        let (tenant_id, incident_id, state_vec) = match req.validate() {
            Ok(v) => v,
            Err(refusal) => return join_refused(refusal),
        };

        let session = match self
            .join_access
            .join(&sock.socket_id, &sock.creds, &tenant_id, None)
            .await
        {
            Ok(session) => session,
            Err(refusal) => return join_refused(postmortem_refusal(refusal)),
        };
        let Ok(Some(reader)) = self
            .readers
            .get_reader(self.provider.as_ref(), &session.identity(), &tenant_id)
            .await
        else {
            return join_refused(PostmortemDocumentRefusal::NotAuthorized);
        };
        let Ok(access) = self
            .provider
            .check_postmortem_access(&reader, &incident_id)
            .await
        else {
            return join_refused(PostmortemDocumentRefusal::Failed);
        };
        if access == PostmortemAccess::Denied {
            return join_refused(PostmortemDocumentRefusal::NotAuthorized);
        }

        match self
            .postmortem_store
            .open_document_for_page(&tenant_id, &incident_id, &state_vec)
            .await
        {
            // Ended while the document was read: never kept, and not handed the document.
            Ok(_) if self.sessions.has_ended(&sock.socket_id) => {
                join_refused(PostmortemDocumentRefusal::AuthenticationRequired)
            }
            Ok(opening) => {
                let room = postmortem_document_room_id(&tenant_id, &incident_id);
                self.rooms.join(&sock.socket_id, &room);
                if let Some(known) = opening.known {
                    self.postmortem_known
                        .lock()
                        .insert((sock.socket_id.clone(), room), known);
                } else {
                    self.postmortem_known
                        .lock()
                        .remove(&(sock.socket_id.clone(), room));
                }
                // Broadcast any external note merged during open to the other pages in the room.
                if let Some(merged_update) = opening.merged_update {
                    self.broadcast_postmortem_update(
                        &tenant_id,
                        &incident_id,
                        merged_update,
                        Some(&sock.socket_id),
                    )
                    .await;
                }
                PostmortemDocumentJoinAnswer::Joined {
                    is_joined: true,
                    can_edit: access == PostmortemAccess::ReadWrite,
                    update: opening.update,
                    state_vector: opening.state_vector,
                }
            }
            Err(refusal) => join_refused(refusal),
        }
    }

    async fn handle_postmortem_update(
        self: &Arc<Self>,
        sock: &Arc<ConnectedSocket>,
        payload: Value,
    ) -> PostmortemDocumentUpdateAnswer {
        let Ok(req) = serde_json::from_value::<PostmortemDocumentUpdateRequest>(payload) else {
            return update_refused(PostmortemDocumentRefusal::InvalidRequest);
        };
        let (tenant_id, incident_id, update) = match req.validate() {
            Ok(v) => v,
            Err(refusal) => return update_refused(refusal),
        };

        let room = postmortem_document_room_id(&tenant_id, &incident_id);
        if !self.rooms.is_in_room(&sock.socket_id, &room) {
            return update_refused(PostmortemDocumentRefusal::NotJoined);
        }

        let Some(session) = self.sessions.get_active_session(&sock.socket_id) else {
            return update_refused(PostmortemDocumentRefusal::AuthenticationRequired);
        };
        let Ok(Some(reader)) = self
            .readers
            .get_reader(self.provider.as_ref(), &session.identity(), &tenant_id)
            .await
        else {
            return update_refused(PostmortemDocumentRefusal::NotAuthorized);
        };
        match self
            .provider
            .check_postmortem_access(&reader, &incident_id)
            .await
        {
            Ok(PostmortemAccess::ReadWrite) => {}
            Ok(PostmortemAccess::ReadOnly) => {
                return update_refused(PostmortemDocumentRefusal::ReadOnly);
            }
            Ok(PostmortemAccess::Denied) => {
                return update_refused(PostmortemDocumentRefusal::NotAuthorized);
            }
            Err(_) => return update_refused(PostmortemDocumentRefusal::Failed),
        }

        let known_key = (sock.socket_id.clone(), room);
        let known = self.postmortem_known.lock().get(&known_key).cloned();
        let kept = self
            .postmortem_store
            .apply_update_with_known(
                &tenant_id,
                &incident_id,
                &update,
                Some(&session.user_id),
                known.as_ref(),
            )
            .await;
        match kept {
            Ok(changed) => {
                // The page's first edit since joining is done: subsequent edits are its own.
                self.postmortem_known.lock().remove(&known_key);
                if !changed {
                    // Nothing new: nothing to hand the others, nothing to write back.
                    return PostmortemDocumentUpdateAnswer::Saved { is_saved: true };
                }
            }
            Err(refusal) => return update_refused(refusal),
        }

        self.broadcast_postmortem_update(
            &tenant_id,
            &incident_id,
            req.update,
            Some(&sock.socket_id),
        )
        .await;
        self.schedule_postmortem_write_back(&incident_id);

        PostmortemDocumentUpdateAnswer::Saved { is_saved: true }
    }

    async fn handle_postmortem_awareness(&self, sock: &Arc<ConnectedSocket>, payload: Value) {
        let Ok(req) = serde_json::from_value::<PostmortemDocumentAwarenessRequest>(payload) else {
            return;
        };
        let Ok((tenant_id, incident_id, _)) = req.validate() else {
            return;
        };
        let room = postmortem_document_room_id(&tenant_id, &incident_id);
        if !self.rooms.is_in_room(&sock.socket_id, &room) {
            return;
        }
        let evt = PostmortemDocumentEvent {
            kind: PostmortemDocumentEventKind::Awareness,
            update: req.update,
        };
        self.deliver_postmortem_event_locally(
            &tenant_id,
            &incident_id,
            &evt,
            Some(&sock.socket_id),
        )
        .await;
        let _ = self
            .bus
            .publish_cluster(&ClusterMessage::PostmortemEvent {
                origin: self.bus.node_id().to_string(),
                tenant_id,
                incident_id,
                event: evt,
                exclude_socket_id: Some(sock.socket_id.clone()),
            })
            .await;
    }
}

fn join_refused(refusal: PostmortemDocumentRefusal) -> PostmortemDocumentJoinAnswer {
    PostmortemDocumentJoinAnswer::Refused {
        is_joined: false,
        refusal,
    }
}

fn update_refused(refusal: PostmortemDocumentRefusal) -> PostmortemDocumentUpdateAnswer {
    PostmortemDocumentUpdateAnswer::Refused {
        is_saved: false,
        refusal,
    }
}

fn postmortem_refusal(refusal: JoinRefusal) -> PostmortemDocumentRefusal {
    match refusal {
        JoinRefusal::AuthenticationRequired => PostmortemDocumentRefusal::AuthenticationRequired,
        JoinRefusal::SsoRequired => PostmortemDocumentRefusal::SsoRequired,
        JoinRefusal::NotAuthorized => PostmortemDocumentRefusal::NotAuthorized,
        JoinRefusal::Failed => PostmortemDocumentRefusal::Failed,
    }
}

// ============================================================================
// Axum Engine.IO v4 Transport Handlers (WebSocket + HTTP Long-Polling)
// ============================================================================

#[derive(Debug, Deserialize)]
struct EngineQuery {
    #[serde(rename = "EIO")]
    eio: Option<u8>,
    transport: Option<String>,
    sid: Option<String>,
}

async fn handle_get(
    State(server): State<Arc<RealtimeServer>>,
    Query(query): Query<EngineQuery>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    if query.eio != Some(ENGINE_IO_VERSION) {
        server.count_refusal(RealtimeConnectionErrorKind::Other);
        return (StatusCode::BAD_REQUEST, "Unsupported protocol version").into_response();
    }

    match query.transport.as_deref() {
        Some("websocket") => {
            // A WebSocket request without its Upgrade header - a proxy in front dropped it - is
            // answered as engine.io answers it (`Server.errors.BAD_REQUEST`): the address check
            // reads that as the proxy's doing, not OneUptime's (#15383).
            let Ok(upgrade) = ws else {
                // engine.io's TRANSPORT_HANDSHAKE_ERROR: a proxy dropped the Upgrade header.
                server.count_refusal(RealtimeConnectionErrorKind::UpgradeNotForwarded);
                return engine_io_bad_request().into_response();
            };
            // A long-polling session moves to a WebSocket only on the replica holding it, and
            // only once, one probe at a time: one held elsewhere is not relayed, and its page
            // goes on polling.
            let upgrading = match query.sid {
                Some(sid) => match server.get_socket(&sid) {
                    Some(sock) if sock.claim_upgrade() => Some(sock),
                    // Already upgrading or upgraded: engine.io closes the probe, unsaid.
                    Some(_) => return unknown_session().into_response(),
                    None => {
                        server.count_refusal(RealtimeConnectionErrorKind::UnknownSession);
                        return unknown_session().into_response();
                    }
                },
                None => None,
            };
            let creds = HandshakeCredentials::from_headers(&headers);
            upgrade
                .on_upgrade(move |socket| run_websocket_session(server, socket, creds, upgrading))
        }
        Some("polling") => match query.sid {
            Some(sid) => server.answer_counted(&sid, None).await.into_response(),
            None => {
                let creds = HandshakeCredentials::from_headers(&headers);
                let sock = server.open_socket(creds, SocketSink::Polling(VecDeque::new()));
                let open = server.open_packet(&sock.socket_id, vec!["websocket".to_string()]);
                polling_answer(&[open]).into_response()
            }
        },
        _ => {
            server.count_refusal(RealtimeConnectionErrorKind::UnknownTransport);
            (StatusCode::BAD_REQUEST, "Transport unknown").into_response()
        }
    }
}

/// engine.io's answer to a request it cannot take: 400, `{"code": 3, "message": "Bad request"}`.
fn engine_io_bad_request() -> impl IntoResponse {
    (
        StatusCode::BAD_REQUEST,
        [(header::CONTENT_TYPE, "application/json")],
        json!({ "code": 3, "message": "Bad request" }).to_string(),
    )
}

async fn handle_post(
    State(server): State<Arc<RealtimeServer>>,
    Query(query): Query<EngineQuery>,
    body: Body,
) -> Response {
    if query.eio != Some(ENGINE_IO_VERSION) || query.transport.as_deref() != Some("polling") {
        // As engine.io tells them apart: a transport it does not offer, one that is not the
        // session's, or a handshake that is not a GET or speaks another version.
        server.count_refusal(match (query.transport.as_deref(), &query.sid) {
            (Some("polling"), _) => RealtimeConnectionErrorKind::Other,
            (Some("websocket"), Some(_)) => RealtimeConnectionErrorKind::BadRequest,
            (Some("websocket"), None) => RealtimeConnectionErrorKind::Other,
            _ => RealtimeConnectionErrorKind::UnknownTransport,
        });
        return (StatusCode::BAD_REQUEST, "Unsupported protocol or transport").into_response();
    }
    let Some(sid) = query.sid else {
        // engine.io's BAD_HANDSHAKE_METHOD: a handshake is a GET.
        server.count_refusal(RealtimeConnectionErrorKind::Other);
        return (StatusCode::BAD_REQUEST, "Session ID required").into_response();
    };
    let Ok(bytes) = axum::body::to_bytes(body, DEFAULT_MAX_PAYLOAD_BYTES).await else {
        return (StatusCode::PAYLOAD_TOO_LARGE, "Payload too large").into_response();
    };
    // Read as engine.io reads a body: as UTF-8, a byte that is not as U+FFFD.
    let raw = String::from_utf8_lossy(&bytes).into_owned();
    server.answer_counted(&sid, Some(raw)).await.into_response()
}

impl RealtimeServer {
    /// [`Self::answer`], with a session no replica holds counted as refused (engine.io's
    /// UNKNOWN_SID).
    async fn answer_counted(self: &Arc<Self>, sid: &str, body: Option<String>) -> EngineAnswer {
        let answer = self.answer(sid, body).await;
        if is_unknown_session(&answer) {
            self.count_refusal(RealtimeConnectionErrorKind::UnknownSession);
        }
        answer
    }

    /// The answer to a long-polling request for session `sid`: a poll (`body` `None`) or a
    /// POST. A session another replica holds is asked of that replica, over the bus: polling
    /// works whichever replica a request reaches, sticky routing or not.
    async fn answer(self: &Arc<Self>, sid: &str, body: Option<String>) -> EngineAnswer {
        match self.get_socket(sid) {
            Some(sock) => self.answer_locally(&sock, body).await,
            None => self.relay(sid, body).await,
        }
    }

    async fn answer_locally(
        self: &Arc<Self>,
        sock: &Arc<ConnectedSocket>,
        body: Option<String>,
    ) -> EngineAnswer {
        match body {
            None => poll(sock).await,
            Some(body) => self.take_posted(sock, &body).await,
        }
    }

    /// Takes the packets a page posted. A packet that ends the connection ends it before any
    /// message of the body is dispatched, as socket.io dispatches them a tick later.
    async fn take_posted(self: &Arc<Self>, sock: &Arc<ConnectedSocket>, raw: &str) -> EngineAnswer {
        let packets: Option<Vec<EnginePacket>> = raw
            .split(ENGINE_IO_POLLING_SEPARATOR)
            .map(read_client_packet)
            .collect();
        match packets {
            Some(packets) => {
                for packet in packets {
                    if !self.handle_engine_packet(sock, packet).await {
                        break;
                    }
                }
            }
            None => self.disconnect_socket(&sock.socket_id),
        }
        // "ok", whatever came of it, as engine.io answers.
        EngineAnswer {
            status: StatusCode::OK.as_u16(),
            content_type: "text/html".to_string(),
            body: "ok".to_string(),
        }
    }

    /// Asks the replica whose tag ends `sid` for the answer, waiting as long as a poll waits
    /// there, and a while more; a session no replica answers for is unknown.
    async fn relay(&self, sid: &str, body: Option<String>) -> EngineAnswer {
        let own = self.bus.node_tag();
        let Some(owner) = sid.get(32..).filter(|owner| *owner != own) else {
            return unknown_session();
        };
        let request_id = Uuid::new_v4().to_string();
        let (answered, answer) = oneshot::channel();
        let _pending = PendingRelay::new(&self.relays, request_id.clone(), answered);
        let mut waits = self.timings.relay_timeout;
        if body.is_none() {
            waits += self.timings.ping_interval + self.timings.ping_timeout;
        }
        let request = ClusterMessage::EngineRequest {
            origin: self.bus.node_id().to_string(),
            to: owner.to_string(),
            request_id,
            sid: sid.to_string(),
            body,
        };
        if self.bus.publish_cluster(&request).await.is_err() {
            return unknown_session();
        }
        let answer = tokio::time::timeout(waits, answer).await;
        answer
            .ok()
            .and_then(Result::ok)
            .unwrap_or_else(unknown_session)
    }
}

/// What a poll is answered: what waits for it, or once something comes. The server pings every
/// ping interval, so a poll never waits longer; one waiting when the socket moves to a
/// WebSocket is let go with a noop, and one waiting when it closes hears so.
async fn poll(sock: &ConnectedSocket) -> EngineAnswer {
    loop {
        let more = sock.wakeup.notified();
        tokio::pin!(more);
        more.as_mut().enable();
        let packets = match sock.take_waiting() {
            Waiting::Packets(packets) => packets,
            Waiting::Moved => vec![EnginePacket::Noop],
            Waiting::Closed => vec![EnginePacket::Close],
        };
        if !packets.is_empty() {
            return polling_answer(&packets);
        }
        more.await;
    }
}

/// A long-polling answer carrying `packets`.
fn polling_answer(packets: &[EnginePacket]) -> EngineAnswer {
    EngineAnswer {
        status: StatusCode::OK.as_u16(),
        content_type: "text/plain; charset=UTF-8".to_string(),
        body: EnginePacket::encode_polling_batch(packets),
    }
}

/// Whether `answer` is engine.io's to a request for a session it does not hold.
fn is_unknown_session(answer: &EngineAnswer) -> bool {
    let unknown = unknown_session();
    answer.status == unknown.status && answer.body == unknown.body
}

/// engine.io's answer to a request for a session it does not hold.
fn unknown_session() -> EngineAnswer {
    EngineAnswer {
        status: StatusCode::BAD_REQUEST.as_u16(),
        content_type: "text/plain; charset=UTF-8".to_string(),
        body: "Session ID unknown".to_string(),
    }
}

impl IntoResponse for EngineAnswer {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::BAD_GATEWAY);
        (
            status,
            [(header::CONTENT_TYPE, self.content_type)],
            self.body,
        )
            .into_response()
    }
}

/// A packet a client sent, as engine.io takes it: `None` for one that ends the connection, a
/// close, a ping (in Engine.IO 4 the server pings: "invalid heartbeat direction") or one it
/// cannot read ("parse error"). engine.io does not read what an OPEN carries, and ignores one
/// from a client.
fn read_client_packet(raw: &str) -> Option<EnginePacket> {
    match EnginePacket::decode(raw) {
        Ok(EnginePacket::Close | EnginePacket::Ping(_)) => None,
        Ok(packet) => Some(packet),
        Err(_) if raw.starts_with('0') => Some(EnginePacket::Noop),
        Err(_) => None,
    }
}

/// Runs a WebSocket: a session's from the start, or `upgrading` a long-polling session's
/// (engine.io's `maybeUpgrade`): its probe answered on the WebSocket and the page's waiting
/// poll let go, it carries the session once the page says so (`5`). Anything else first, or
/// nothing within the upgrade timeout, ends the probe and leaves the session polling.
async fn run_websocket_session(
    server: Arc<RealtimeServer>,
    ws: WebSocket,
    creds: HandshakeCredentials,
    upgrading: Option<Arc<ConnectedSocket>>,
) {
    let (ws_tx, mut ws_rx) = ws.split();
    let (out_tx, out_rx) = mpsc::unbounded_channel::<EnginePacket>();
    let mut probing = upgrading.is_some();
    let sock = match upgrading {
        Some(sock) => sock,
        None => {
            let sock = server.open_socket(creds, SocketSink::WebSocket(out_tx.clone()));
            let _ = out_tx.send(server.open_packet(&sock.socket_id, Vec::new()));
            sock
        }
    };

    // What the socket sends goes out on the WebSocket until a send fails.
    let outgoing = futures::stream::unfold(out_rx, |mut out_rx| async move {
        let pkt = out_rx.recv().await?;
        Some((Ok(WsMessage::Text(pkt.encode().into())), out_rx))
    });
    let writer_task = tokio::spawn(outgoing.forward(ws_tx));

    let closing = sock.closing.notified();
    tokio::pin!(closing);
    closing.as_mut().enable();
    let probe_ends = tokio::time::Instant::now() + server.timings.upgrade_timeout;
    while !sock.is_closed() {
        let frame = tokio::select! {
            frame = ws_rx.next() => frame,
            () = &mut closing => None,
            () = tokio::time::sleep_until(probe_ends), if probing => None,
        };
        let text = match frame {
            Some(Ok(WsMessage::Text(text))) => text,
            Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_))) => continue,
            // socket.io takes a binary frame only as an attachment of a binary packet, which
            // are not ported (OneUptime's pages send none): it cannot read one.
            _ => break,
        };
        if probing {
            match text.as_str() {
                "2probe" => {
                    let _ = out_tx.send(EnginePacket::Pong(Some("probe".to_string())));
                    sock.send_engine(EnginePacket::Noop);
                }
                "5" => {
                    sock.move_to_websocket(out_tx.clone());
                    probing = false;
                    if sock.connected_on_polling.load(Ordering::SeqCst) {
                        server.count_connection(RealtimeTransport::Upgraded);
                    }
                }
                _ => break,
            }
            continue;
        }
        let Some(packet) = read_client_packet(&text) else {
            break;
        };
        if !server.handle_engine_packet(&sock, packet).await {
            break;
        }
    }

    // A probe that never carried the session leaves it polling, for another probe to try.
    if probing {
        sock.upgrading.store(false, Ordering::SeqCst);
    } else {
        server.disconnect_socket(&sock.socket_id);
    }
    writer_task.abort();
}
