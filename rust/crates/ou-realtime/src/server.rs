//! Wire-compatible Socket.IO v4 / Engine.IO v4 Axum server mounted at
//! `/realtime/socket` (WebSocket + HTTP long-polling transports, room lifecycle,
//! session expiry/renewal, and multi-replica HA fan-out).

use crate::access::{
    AccessChange, AudienceQuery, HandshakeAuthResult, HandshakeCredentials, JoinRefusal,
    PostmortemAccess, RealtimeAudience, RealtimeAuthProvider, RealtimeJoinAccess,
    RealtimeReaderIdentity, RealtimeReaders, RealtimeSessions,
};
use crate::bus::{ActiveRoomRegistry, BatchKey, ClusterMessage, ModelEventBatcher, RealtimeBus};
use crate::protocol::{
    EngineOpenPayload, EnginePacket, SocketPacket, DEFAULT_MAX_PAYLOAD_BYTES,
    DEFAULT_PING_INTERVAL_MS, DEFAULT_PING_TIMEOUT_MS, ENGINE_IO_POLLING_SEPARATOR,
    ENGINE_IO_VERSION,
};
use crate::rooms::{
    client_events, model_room_id, postmortem_document_room_id, project_usage_room_id,
    record_room_id, server_events, JoinAnswer, JoinOutcome, ListenToModelEventPayload,
    ListenToProjectUsagePayload, ModelEventType, ModelEventWirePayload,
    PostmortemDocumentAwarenessRequest, PostmortemDocumentEvent, PostmortemDocumentEventKind,
    PostmortemDocumentJoinAnswer, PostmortemDocumentJoinRequest, PostmortemDocumentLeaveRequest,
    PostmortemDocumentRefusal, PostmortemDocumentUpdateAnswer, PostmortemDocumentUpdateRequest,
    ProjectTenantPayload,
};
use async_trait::async_trait;
use axum::body::Body;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures::{SinkExt as _, StreamExt as _};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, Notify};
use uuid::Uuid;

/// Default Socket.IO / Engine.IO mount path matching OneUptime Nginx & client config.
pub const REALTIME_SOCKET_PATH: &str = "/realtime/socket";

/// Pluggable storage callback for collaborative postmortem documents.
#[async_trait]
pub trait PostmortemDocumentStore: Send + Sync + std::fmt::Debug {
    /// Loads the missing Yjs update and current server state vector for a joining client.
    async fn open_document(
        &self,
        tenant_id: &str,
        incident_id: &str,
        client_state_vector: &[u8],
    ) -> Result<(String, String), PostmortemDocumentRefusal>;

    /// Persists a validated Yjs document update.
    async fn apply_update(
        &self,
        tenant_id: &str,
        incident_id: &str,
        update_b64: &str,
    ) -> Result<(), PostmortemDocumentRefusal>;
}

/// Default in-memory collaborative postmortem document store for single-node & tests.
#[derive(Debug, Default)]
pub struct InMemoryPostmortemDocumentStore {
    latest_update: Mutex<HashMap<(String, String), String>>,
}

#[async_trait]
impl PostmortemDocumentStore for InMemoryPostmortemDocumentStore {
    async fn open_document(
        &self,
        tenant_id: &str,
        incident_id: &str,
        _client_state_vector: &[u8],
    ) -> Result<(String, String), PostmortemDocumentRefusal> {
        let key = (tenant_id.to_string(), incident_id.to_string());
        let update = self
            .latest_update
            .lock()
            .get(&key)
            .cloned()
            .unwrap_or_default();
        Ok((update, String::new()))
    }

    async fn apply_update(
        &self,
        tenant_id: &str,
        incident_id: &str,
        update_b64: &str,
    ) -> Result<(), PostmortemDocumentRefusal> {
        let key = (tenant_id.to_string(), incident_id.to_string());
        self.latest_update
            .lock()
            .insert(key, update_b64.to_string());
        Ok(())
    }
}

/// Outbound delivery sink for a connected client (WebSocket channel or HTTP polling queue).
#[derive(Debug)]
enum SocketSink {
    WebSocket(mpsc::UnboundedSender<EnginePacket>),
    Polling {
        queue: Mutex<VecDeque<EnginePacket>>,
        notify: Arc<Notify>,
    },
}

impl SocketSink {
    fn send(&self, packet: EnginePacket) {
        match self {
            Self::WebSocket(tx) => {
                let _ = tx.send(packet);
            }
            Self::Polling { queue, notify } => {
                queue.lock().push_back(packet);
                notify.notify_waiters();
            }
        }
    }
}

#[derive(Debug)]
struct ConnectedSocket {
    socket_id: String,
    creds: HandshakeCredentials,
    sink: Mutex<SocketSink>,
    connected_namespace: Mutex<bool>,
}

impl ConnectedSocket {
    fn send_engine(&self, packet: EnginePacket) {
        self.sink.lock().send(packet);
    }

    /// The packets waiting for a long-polling request, taken, with what wakes such a request
    /// when more come; `None` once the socket has moved to a WebSocket, which sends them itself.
    fn take_waiting(&self) -> Option<(Vec<EnginePacket>, Arc<Notify>)> {
        match &*self.sink.lock() {
            SocketSink::Polling { queue, notify } => {
                Some((queue.lock().drain(..).collect(), notify.clone()))
            }
            SocketSink::WebSocket(_) => None,
        }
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
    polling_timeout: Duration,
    master_api_key_invalidations: AtomicU64,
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
        let join_access = Arc::new(RealtimeJoinAccess::new(provider.clone(), sessions.clone()));
        Arc::new(Self {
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
            polling_timeout: Duration::from_millis(200),
            master_api_key_invalidations: AtomicU64::new(0),
        })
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
        };
        for id in model_ids {
            if !self.batcher.enqueue(key.clone(), id.clone()) {
                break;
            }
        }
        self.flush_model_events(&key).await;
    }

    async fn flush_model_events(&self, key: &BatchKey) {
        loop {
            let batch = self.batcher.drain_next(key);
            if batch.is_empty() {
                break;
            }
            self.deliver_model_events_locally(
                &key.tenant_id,
                &key.model_name,
                key.event_type,
                &batch,
            )
            .await;
            let cluster_msg = ClusterMessage::ModelEvents {
                origin: self.bus.node_id().to_string(),
                tenant_id: key.tenant_id.clone(),
                model_name: key.model_name.clone(),
                event_type: key.event_type,
                model_ids: batch,
            };
            let _ = self.bus.publish_cluster(&cluster_msg).await;
        }
    }

    async fn deliver_model_events_locally(
        &self,
        tenant_id: &str,
        model_name: &str,
        event_type: ModelEventType,
        model_ids: &[String],
    ) {
        let model_room = model_room_id(tenant_id, model_name, event_type);
        let mut target_rooms = vec![model_room.clone()];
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
            return;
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
            return;
        }

        let readable_by_reader = self
            .audience
            .get_readable_ids(
                self.provider.clone(),
                self.readers.clone(),
                AudienceQuery {
                    tenant_id,
                    model_name,
                    identities: &identities,
                    model_ids,
                    remember_as: None,
                },
            )
            .await;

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
                }
                let rec_room = record_room_id(tenant_id, model_name, mid);
                if subscribed_rooms.contains(&rec_room) {
                    sock.emit_event(&rec_room, payload);
                }
            }
        }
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

    async fn handle_remote_cluster_message(&self, msg: ClusterMessage) {
        match msg {
            ClusterMessage::ModelEvents {
                tenant_id,
                model_name,
                event_type,
                model_ids,
                ..
            } => {
                self.deliver_model_events_locally(&tenant_id, &model_name, event_type, &model_ids)
                    .await;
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
        }
    }

    /// Takes a socket whose session ended out of every room it joined (`RealtimeSessions.end`),
    /// telling it why if its session has `newly_ended`: one that had ended already was told then.
    fn evict_socket_session(&self, socket_id: &str, newly_ended: bool) {
        self.rooms.leave_all(socket_id);
        if let (true, Some(sock)) = (newly_ended, self.get_socket(socket_id)) {
            sock.emit_event(server_events::AUTHENTICATION_REQUIRED, json!({}));
        }
    }

    fn get_socket(&self, socket_id: &str) -> Option<Arc<ConnectedSocket>> {
        self.sockets.lock().get(socket_id).cloned()
    }

    fn register_socket(&self, socket: Arc<ConnectedSocket>) {
        self.sockets.lock().insert(socket.socket_id.clone(), socket);
    }

    fn disconnect_socket(&self, socket_id: &str) {
        self.sockets.lock().remove(socket_id);
        self.rooms.leave_all(socket_id);
        self.sessions.forget_socket(socket_id);
    }

    // ========================================================================
    // Inbound Engine.IO / Socket.IO Packet Dispatch
    // ========================================================================

    /// Takes one packet a client sent (one `read_client_packet` let through); `false` once
    /// the socket is closed.
    async fn handle_engine_packet(
        &self,
        sock: &Arc<ConnectedSocket>,
        packet: EnginePacket,
    ) -> bool {
        let EnginePacket::Message(raw_sio) = packet else {
            // A pong, a noop, an upgrade or an OPEN: nothing to do.
            return true;
        };
        match SocketPacket::decode(&raw_sio) {
            Ok(sio) => self.handle_socket_packet(sock, sio).await,
            // socket.io's Client.onerror: a packet it cannot read closes the connection.
            Err(_) => self.close_socket(sock),
        }
    }

    async fn handle_socket_packet(
        &self,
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
        &self,
        sock: &Arc<ConnectedSocket>,
        event: &str,
        payload: Value,
        ack_id: Option<u64>,
    ) {
        match event {
            client_events::LISTEN_TO_MODEL_EVENT => {
                let Ok(req) = serde_json::from_value::<ListenToModelEventPayload>(payload.clone())
                else {
                    sock.send_ack(
                        ack_id,
                        json!(JoinAnswer {
                            outcome: JoinOutcome::InvalidRequest
                        }),
                    );
                    return;
                };
                let Some(room) = req.target_room_id() else {
                    sock.send_ack(
                        ack_id,
                        json!(JoinAnswer {
                            outcome: JoinOutcome::InvalidRequest
                        }),
                    );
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

                sock.send_ack(ack_id, json!(JoinAnswer { outcome }));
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
                    sock.send_ack(
                        ack_id,
                        json!(JoinAnswer {
                            outcome: JoinOutcome::InvalidRequest
                        }),
                    );
                    return;
                };
                let Some(room) = req.target_room_id() else {
                    sock.send_ack(
                        ack_id,
                        json!(JoinAnswer {
                            outcome: JoinOutcome::InvalidRequest
                        }),
                    );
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

                sock.send_ack(ack_id, json!(JoinAnswer { outcome }));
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
            .open_document(&tenant_id, &incident_id, &state_vec)
            .await
        {
            // Ended while the document was read: never kept, and not handed the document.
            Ok(_) if self.sessions.has_ended(&sock.socket_id) => {
                join_refused(PostmortemDocumentRefusal::AuthenticationRequired)
            }
            Ok((update, state_vector)) => {
                let room = postmortem_document_room_id(&tenant_id, &incident_id);
                self.rooms.join(&sock.socket_id, &room);
                PostmortemDocumentJoinAnswer::Joined {
                    is_joined: true,
                    can_edit: access == PostmortemAccess::ReadWrite,
                    update,
                    state_vector,
                }
            }
            Err(refusal) => join_refused(refusal),
        }
    }

    async fn handle_postmortem_update(
        &self,
        sock: &Arc<ConnectedSocket>,
        payload: Value,
    ) -> PostmortemDocumentUpdateAnswer {
        let Ok(req) = serde_json::from_value::<PostmortemDocumentUpdateRequest>(payload) else {
            return update_refused(PostmortemDocumentRefusal::InvalidRequest);
        };
        let (tenant_id, incident_id, _) = match req.validate() {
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

        if let Err(refusal) = self
            .postmortem_store
            .apply_update(&tenant_id, &incident_id, &req.update)
            .await
        {
            return update_refused(refusal);
        }

        let evt = PostmortemDocumentEvent {
            kind: PostmortemDocumentEventKind::Update,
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
        return (StatusCode::BAD_REQUEST, "Unsupported protocol version").into_response();
    }

    match query.transport.as_deref() {
        Some("websocket") => {
            let Ok(upgrade) = ws else {
                return (StatusCode::BAD_REQUEST, "WebSocket upgrade required").into_response();
            };
            let creds = HandshakeCredentials::from_headers(&headers);
            let existing_sid = query.sid;
            upgrade.on_upgrade(move |socket| {
                run_websocket_session(server, socket, creds, existing_sid)
            })
        }
        Some("polling") => {
            if let Some(sid) = query.sid {
                handle_polling_get(server, &sid).await
            } else {
                let sid = Uuid::new_v4().simple().to_string();
                let creds = HandshakeCredentials::from_headers(&headers);
                let sock = Arc::new(ConnectedSocket {
                    socket_id: sid.clone(),
                    creds,
                    sink: Mutex::new(SocketSink::Polling {
                        queue: Mutex::new(VecDeque::new()),
                        notify: Arc::new(Notify::new()),
                    }),
                    connected_namespace: Mutex::new(false),
                });
                server.register_socket(sock);

                let open = EnginePacket::Open(EngineOpenPayload {
                    sid,
                    upgrades: vec!["websocket".to_string()],
                    ping_interval: DEFAULT_PING_INTERVAL_MS,
                    ping_timeout: DEFAULT_PING_TIMEOUT_MS,
                    max_payload: DEFAULT_MAX_PAYLOAD_BYTES,
                });
                let body = open.encode();
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
                    body,
                )
                    .into_response()
            }
        }
        _ => (StatusCode::BAD_REQUEST, "Transport unknown").into_response(),
    }
}

async fn handle_polling_get(server: Arc<RealtimeServer>, sid: &str) -> Response {
    let Some(sock) = server.get_socket(sid) else {
        return (StatusCode::BAD_REQUEST, "Session ID unknown").into_response();
    };

    // What is waiting goes at once; otherwise the request waits a while for something to
    // send. A socket that moved to a WebSocket sends there, and its request gets a noop.
    let packets = match sock.take_waiting() {
        Some((waiting, _)) if !waiting.is_empty() => waiting,
        Some((_, notify)) => {
            let _ = tokio::time::timeout(server.polling_timeout, notify.notified()).await;
            sock.take_waiting()
                .map(|(packets, _)| packets)
                .unwrap_or_default()
        }
        None => Vec::new(),
    };
    if packets.is_empty() {
        return polling_answer(&[EnginePacket::Noop]);
    }
    polling_answer(&packets)
}

/// A long-polling answer carrying `packets`.
fn polling_answer(packets: &[EnginePacket]) -> Response {
    let encoded = EnginePacket::encode_polling_batch(packets);
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
        encoded,
    )
        .into_response()
}

async fn handle_post(
    State(server): State<Arc<RealtimeServer>>,
    Query(query): Query<EngineQuery>,
    body: Body,
) -> Response {
    if query.eio != Some(ENGINE_IO_VERSION) || query.transport.as_deref() != Some("polling") {
        return (StatusCode::BAD_REQUEST, "Unsupported protocol or transport").into_response();
    }
    let Some(sid) = query.sid else {
        return (StatusCode::BAD_REQUEST, "Session ID required").into_response();
    };
    let Some(sock) = server.get_socket(&sid) else {
        return (StatusCode::BAD_REQUEST, "Session ID unknown").into_response();
    };

    let Ok(bytes) = axum::body::to_bytes(body, DEFAULT_MAX_PAYLOAD_BYTES).await else {
        return (StatusCode::PAYLOAD_TOO_LARGE, "Payload too large").into_response();
    };
    // Read as engine.io reads a body: as UTF-8, a byte that is not as U+FFFD.
    let raw = String::from_utf8_lossy(&bytes);
    // A packet that ends the connection ends it before any message of the body is dispatched,
    // as socket.io dispatches them a tick later.
    let packets: Option<Vec<EnginePacket>> = raw
        .split(ENGINE_IO_POLLING_SEPARATOR)
        .map(read_client_packet)
        .collect();
    match packets {
        Some(packets) => {
            for packet in packets {
                if !server.handle_engine_packet(&sock, packet).await {
                    break;
                }
            }
        }
        None => server.disconnect_socket(&sock.socket_id),
    }

    // "ok", whatever came of it, as engine.io answers.
    (StatusCode::OK, [(header::CONTENT_TYPE, "text/html")], "ok").into_response()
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

async fn run_websocket_session(
    server: Arc<RealtimeServer>,
    ws: WebSocket,
    creds: HandshakeCredentials,
    existing_sid: Option<String>,
) {
    let (mut ws_tx, mut ws_rx) = ws.split();
    let (out_tx, out_rx) = mpsc::unbounded_channel::<EnginePacket>();

    let (sock, is_upgrade) = if let Some(ref sid) = existing_sid {
        if let Some(existing) = server.get_socket(sid) {
            // Upgrade polling session to WebSocket: drain any buffered polling packets onto WS.
            let pending: Vec<EnginePacket> = {
                let mut sink = existing.sink.lock();
                let drained = match &*sink {
                    SocketSink::Polling { queue, notify } => {
                        notify.notify_waiters();
                        queue.lock().drain(..).collect()
                    }
                    SocketSink::WebSocket(_) => Vec::new(),
                };
                *sink = SocketSink::WebSocket(out_tx.clone());
                drained
            };
            for pkt in pending {
                let _ = out_tx.send(pkt);
            }
            (existing, true)
        } else {
            let _ = ws_tx.close().await;
            return;
        }
    } else {
        let sid = Uuid::new_v4().simple().to_string();
        let sock = Arc::new(ConnectedSocket {
            socket_id: sid.clone(),
            creds,
            sink: Mutex::new(SocketSink::WebSocket(out_tx.clone())),
            connected_namespace: Mutex::new(false),
        });
        server.register_socket(sock.clone());
        (sock, false)
    };

    if !is_upgrade {
        let open = EnginePacket::Open(EngineOpenPayload {
            sid: sock.socket_id.clone(),
            upgrades: Vec::new(),
            ping_interval: DEFAULT_PING_INTERVAL_MS,
            ping_timeout: DEFAULT_PING_TIMEOUT_MS,
            max_payload: DEFAULT_MAX_PAYLOAD_BYTES,
        });
        let _ = out_tx.send(open);
    }

    // What the socket sends goes out on the WebSocket until a send fails.
    let outgoing = futures::stream::unfold(out_rx, |mut out_rx| async move {
        let pkt = out_rx.recv().await?;
        Some((Ok(WsMessage::Text(pkt.encode().into())), out_rx))
    });
    let writer_task = tokio::spawn(outgoing.forward(ws_tx));

    // An upgrade's probe is answered on the WebSocket until the upgrade is done
    // (`Socket.maybeUpgrade`); after, it is a ping like any other. The socket sends here from
    // the moment the WebSocket opens, where engine.io moves it at the upgrade packet.
    let mut probing = is_upgrade;
    while let Some(Ok(frame)) = ws_rx.next().await {
        let text = match frame {
            WsMessage::Text(text) => text,
            WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
            // socket.io takes a binary frame only as an attachment of a binary packet, which
            // are not ported (OneUptime's pages send none): it cannot read one.
            WsMessage::Binary(_) | WsMessage::Close(_) => break,
        };
        if probing && text.as_str() == "2probe" {
            let _ = out_tx.send(EnginePacket::Pong(Some("probe".to_string())));
            continue;
        }
        probing &= !text.as_str().starts_with('5');
        let Some(packet) = read_client_packet(&text) else {
            break;
        };
        if !server.handle_engine_packet(&sock, packet).await {
            break;
        }
    }

    server.disconnect_socket(&sock.socket_id);
    writer_task.abort();
}
