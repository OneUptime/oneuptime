//! Dual fan-out bus (in-memory Tokio broadcast single-node default + multi-replica
//! HA adapter over `ou-cache` `PubSubBackend`), `ActiveRoomRegistry`, and bounded
//! `ModelEventBatcher` (`MAX_EVENTS_PER_DELIVERY = 100`, `MAX_WAITING_EVENTS = 5000`).

use crate::access::{AccessChange, AccessChangeEnvelope, ACCESS_CHANGES_CHANNEL};
use crate::rooms::{
    parse_room_id, room_scope, room_tenant_id, ModelEventType, ParsedRoom, PostmortemDocumentEvent,
};
use ou_cache::{CacheError, PubSubBackend, PubSubEvent};
use ou_runtime::app_metrics::realtime::{count_events, EventOutcome};
use ou_runtime::faults::essential;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

/// Cluster broadcast channel matching `SOCKET_IO_CLUSTER_CHANNEL`.
pub const REALTIME_CLUSTER_CHANNEL: &str = "oneuptime:realtime:cluster";

/// Where each server answers a writer's [`ClusterMessage::ReadersBefore`]: a channel of its
/// own, so that the cluster channel's subscribers are the servers alone, each of which answers,
/// and a writer knows how many answers to wait for.
pub const REALTIME_BEFORE_WRITE_ANSWERS_CHANNEL: &str = "oneuptime:realtime:before-write-answers";

/// Maximum model events coalesced into a single delivery batch (`MAX_EVENTS_PER_DELIVERY`).
pub const MAX_EVENTS_PER_DELIVERY: usize = 100;

/// Maximum model events queued per `(tenant, model, event_type)` before newest are dropped.
pub const MAX_WAITING_EVENTS: usize = 5_000;

/// Cross-replica cluster message delivered over `oneuptime:realtime:cluster`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum ClusterMessage {
    /// Batch of model CRUD events to authorize and deliver to local room listeners.
    #[serde(rename_all = "camelCase")]
    ModelEvents {
        /// Originating replica ID.
        origin: String,
        /// Tenant/project UUID.
        tenant_id: String,
        /// Model name (e.g. `"Incident"`).
        model_name: String,
        /// CRUD event kind (`Create` | `Update` | `Delete`).
        event_type: ModelEventType,
        /// Batch of record IDs (`<= MAX_EVENTS_PER_DELIVERY`).
        model_ids: Vec<String>,
        /// Owner resource IDs (e.g. `serviceId` for `ExceptionItemV3`) keyed by lowercased
        /// record ID, used to authorize analytics model events without querying ClickHouse.
        #[serde(default, skip_serializing_if = "HashMap::is_empty")]
        owner_ids: HashMap<String, String>,
        /// The [`ReadersBefore`](Self::ReadersBefore) asked before the write: those of each
        /// server's pages who could read the records then hear of it too (Node's
        /// `readableByEither`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        readers_before: Option<String>,
    },
    /// Who among each server's pages could read these records, asked by a write before it is
    /// made, which may take them away from some (Node's `Realtime.snapshotReadAccess`). Each
    /// server works it out for its own pages, keeps it for the write's events
    /// ([`ModelEvents`](Self::ModelEvents) `readers_before`), and answers the writer on
    /// [`REALTIME_BEFORE_WRITE_ANSWERS_CHANNEL`].
    #[serde(rename_all = "camelCase")]
    ReadersBefore {
        /// The writer.
        origin: String,
        /// Names the answers, and the write's events.
        request_id: String,
        /// Tenant/project UUID.
        tenant_id: String,
        /// Model name.
        model_name: String,
        /// The write's kind (`Update` | `Delete`).
        event_type: ModelEventType,
        /// The records the write changes.
        model_ids: Vec<String>,
    },
    /// Project product usage update notification (`{}` to `{tenantId}-ProjectUsage`).
    #[serde(rename_all = "camelCase")]
    ProjectUsage {
        /// Originating replica ID.
        origin: String,
        /// Tenant/project UUID.
        tenant_id: String,
    },
    /// Postmortem collaboration Yjs document or awareness broadcast.
    #[serde(rename_all = "camelCase")]
    PostmortemEvent {
        /// Originating replica ID.
        origin: String,
        /// Tenant/project UUID.
        tenant_id: String,
        /// Incident UUID.
        incident_id: String,
        /// Yjs update or awareness payload.
        event: PostmortemDocumentEvent,
        /// Originating socket ID excluded from echo delivery.
        #[serde(skip_serializing_if = "Option::is_none")]
        exclude_socket_id: Option<String>,
    },
    /// A long-polling request one replica took for a session another holds, relayed to the
    /// replica holding it, which answers it: polling works whichever replica a request reaches.
    #[serde(rename_all = "camelCase")]
    EngineRequest {
        /// The replica that took the request.
        origin: String,
        /// The replica holding the session ([`RealtimeBus::node_tag`]).
        to: String,
        /// Names the answer.
        request_id: String,
        /// The session's id.
        sid: String,
        /// A POST's body; `None` for a poll (a GET).
        #[serde(skip_serializing_if = "Option::is_none")]
        body: Option<String>,
    },
    /// Immediate acknowledgment from the replica holding `sid` that it accepted an
    /// [`EngineRequest`](Self::EngineRequest) and is processing or polling it.
    #[serde(rename_all = "camelCase")]
    EngineRelayAccepted {
        /// The replica holding the session.
        origin: String,
        /// The replica that took the request ([`RealtimeBus::node_tag`]).
        to: String,
        /// The request accepted.
        request_id: String,
    },
    /// The answer to an [`EngineRequest`](Self::EngineRequest), for the replica that took it.
    #[serde(rename_all = "camelCase")]
    EngineReply {
        /// The replica holding the session.
        origin: String,
        /// The replica that took the request ([`RealtimeBus::node_tag`]).
        to: String,
        /// The request answered.
        request_id: String,
        /// The answer, as the replica holding the session gave it.
        answer: EngineAnswer,
    },
    /// Announced by a replica when its cluster listener starts so siblings share their tag
    /// and active HTTP long-polling session IDs.
    #[serde(rename_all = "camelCase")]
    PeerHello {
        /// Originating replica ID.
        origin: String,
        /// Originating replica tag ([`RealtimeBus::node_tag`]).
        node_tag: String,
    },
    /// Sent by live replicas in response to [`PeerHello`](Self::PeerHello).
    #[serde(rename_all = "camelCase")]
    PeerWelcome {
        /// Responding replica ID.
        origin: String,
        /// Joining replica tag ([`RealtimeBus::node_tag`]).
        to: String,
        /// Responding replica tag ([`RealtimeBus::node_tag`]).
        node_tag: String,
        /// Currently open HTTP long-polling session IDs on the responding replica.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        polling_sids: Vec<String>,
    },
    /// Announced when a replica opens an HTTP long-polling session so sibling replicas know
    /// `sid` is valid before relaying requests for it.
    #[serde(rename_all = "camelCase")]
    PollingSessionOpened {
        /// Originating replica ID.
        origin: String,
        /// The opened polling session ID.
        sid: String,
    },
    /// Announced when a replica closes or upgrades an HTTP long-polling session.
    #[serde(rename_all = "camelCase")]
    PollingSessionClosed {
        /// Originating replica ID.
        origin: String,
        /// The closed or upgraded polling session ID.
        sid: String,
    },
}

impl ClusterMessage {
    /// Returns the originating replica ID so a replica skips its own pub/sub loopback.
    pub fn origin(&self) -> &str {
        match self {
            Self::ModelEvents { origin, .. }
            | Self::ReadersBefore { origin, .. }
            | Self::ProjectUsage { origin, .. }
            | Self::PostmortemEvent { origin, .. }
            | Self::EngineRequest { origin, .. }
            | Self::EngineRelayAccepted { origin, .. }
            | Self::EngineReply { origin, .. }
            | Self::PeerHello { origin, .. }
            | Self::PeerWelcome { origin, .. }
            | Self::PollingSessionOpened { origin, .. }
            | Self::PollingSessionClosed { origin, .. } => origin,
        }
    }
}

/// A server's answer to a writer's [`ClusterMessage::ReadersBefore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadersBeforeAnswer {
    /// The server answering.
    pub origin: String,
    /// The writer ([`RealtimeBus::node_tag`]).
    pub to: String,
    /// The question answered.
    pub request_id: String,
    /// Whether any of its pages could read one of the records.
    pub anyone: bool,
}

/// An answer to an Engine.IO HTTP request: its status, content type and body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineAnswer {
    /// HTTP status code.
    pub status: u16,
    /// `Content-Type` header.
    pub content_type: String,
    /// Body.
    pub body: String,
}

// ============================================================================
// ActiveRoomRegistry
// ============================================================================

#[derive(Debug, Default)]
struct RoomMaps {
    room_to_sockets: HashMap<String, HashSet<String>>,
    socket_to_rooms: HashMap<String, HashSet<String>>,
}

/// Bidirectional in-process registry mapping `room <-> socket_id` for O(1) fan-out
/// and short-circuiting when zero local sockets are listening to a room.
#[derive(Debug, Default)]
pub struct ActiveRoomRegistry {
    maps: Mutex<RoomMaps>,
}

impl ActiveRoomRegistry {
    /// Creates an empty room registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `socket_id` to `room`.
    pub fn join(&self, socket_id: &str, room: &str) {
        let mut maps = self.maps.lock();
        maps.room_to_sockets
            .entry(room.to_string())
            .or_default()
            .insert(socket_id.to_string());
        maps.socket_to_rooms
            .entry(socket_id.to_string())
            .or_default()
            .insert(room.to_string());
    }

    /// Atomically adds `socket_id` to `room` if it is already in `room` or currently
    /// holds fewer than `max_rooms_per_socket` distinct rooms. Returns `false` when
    /// the socket is at its room limit.
    pub fn try_join(&self, socket_id: &str, room: &str, max_rooms_per_socket: usize) -> bool {
        let mut maps = self.maps.lock();
        if let Some(rooms) = maps.socket_to_rooms.get(socket_id) {
            if rooms.contains(room) {
                return true;
            }
            if rooms.len() >= max_rooms_per_socket {
                return false;
            }
        } else if max_rooms_per_socket == 0 {
            return false;
        }
        maps.room_to_sockets
            .entry(room.to_string())
            .or_default()
            .insert(socket_id.to_string());
        maps.socket_to_rooms
            .entry(socket_id.to_string())
            .or_default()
            .insert(room.to_string());
        true
    }

    /// Removes `socket_id` from `room`.
    pub fn leave(&self, socket_id: &str, room: &str) {
        let mut maps = self.maps.lock();
        remove_member(&mut maps.room_to_sockets, room, socket_id);
        remove_member(&mut maps.socket_to_rooms, socket_id, room);
    }

    /// Removes `socket_id` from every room it joined, returning the removed room names.
    pub fn leave_all(&self, socket_id: &str) -> Vec<String> {
        let mut maps = self.maps.lock();
        let rooms: Vec<String> = maps
            .socket_to_rooms
            .remove(socket_id)
            .map(|set| set.into_iter().collect())
            .unwrap_or_default();

        for room in &rooms {
            remove_member(&mut maps.room_to_sockets, room, socket_id);
        }
        rooms
    }

    /// Removes `socket_id` from all rooms belonging to `tenant_id` (case-insensitive),
    /// returning the removed room names.
    pub fn leave_project_rooms(&self, socket_id: &str, tenant_id: &str) -> Vec<String> {
        let target = tenant_id.trim().to_ascii_lowercase();
        let mut maps = self.maps.lock();
        let matching: Vec<String> = maps
            .socket_to_rooms
            .get(socket_id)
            .map(|set| {
                set.iter()
                    .filter(|room| room_tenant_id(room).as_deref() == Some(target.as_str()))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        for room in &matching {
            remove_member(&mut maps.room_to_sockets, room, socket_id);
            remove_member(&mut maps.socket_to_rooms, socket_id, room);
        }
        matching
    }

    /// The scopes, a project's table, that at least one socket follows here
    /// (`activeRoomScopeCounts.size`).
    pub fn scope_count(&self) -> usize {
        self.maps
            .lock()
            .room_to_sockets
            .iter()
            .filter(|(_, sockets)| !sockets.is_empty())
            .filter_map(|(room, _)| room_scope(room))
            .collect::<HashSet<String>>()
            .len()
    }

    /// Returns all socket IDs currently subscribed to `room`.
    pub fn sockets_in_room(&self, room: &str) -> Vec<String> {
        self.maps
            .lock()
            .room_to_sockets
            .get(room)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Returns all socket IDs currently subscribed to at least one room of `tenant_id`
    /// (or any room at all when `tenant_id` is `None`).
    pub fn sockets_in_project(&self, tenant_id: Option<&str>) -> Vec<String> {
        let target = tenant_id.map(|t| t.trim().to_ascii_lowercase());
        let maps = self.maps.lock();
        maps.socket_to_rooms
            .iter()
            .filter_map(|(sid, rooms)| {
                let matches = match target.as_deref() {
                    Some(t) => rooms
                        .iter()
                        .any(|r| room_tenant_id(r).as_deref() == Some(t)),
                    None => !rooms.is_empty(),
                };
                matches.then(|| sid.clone())
            })
            .collect()
    }

    /// Returns `true` if `socket_id` is currently joined to `room`.
    pub fn is_in_room(&self, socket_id: &str, room: &str) -> bool {
        self.maps
            .lock()
            .socket_to_rooms
            .get(socket_id)
            .is_some_and(|set| set.contains(room))
    }

    /// Returns the number of distinct rooms `socket_id` currently listens to.
    pub fn socket_room_count(&self, socket_id: &str) -> usize {
        self.maps
            .lock()
            .socket_to_rooms
            .get(socket_id)
            .map_or(0, HashSet::len)
    }

    /// Returns all distinct lowercased project IDs that `socket_id` currently listens to.
    pub fn projects_of_socket(&self, socket_id: &str) -> Vec<String> {
        let maps = self.maps.lock();
        let Some(rooms) = maps.socket_to_rooms.get(socket_id) else {
            return Vec::new();
        };
        let mut projects: HashSet<String> = HashSet::new();
        for room in rooms {
            if let Some(t) = room_tenant_id(room) {
                projects.insert(t);
            }
        }
        projects.into_iter().collect()
    }

    /// Returns all `(socket_id, room, tenant_id, incident_id)` memberships in collaborative
    /// postmortem document rooms for `project_id` (or across all projects when `None`).
    pub fn postmortem_rooms_in_project(
        &self,
        project_id: Option<&str>,
    ) -> Vec<(String, String, String, String)> {
        let target = project_id.map(|p| p.trim().to_ascii_lowercase());
        let maps = self.maps.lock();
        let mut matches = Vec::new();
        for (room, sockets) in &maps.room_to_sockets {
            let Some(ParsedRoom::PostmortemDocument {
                tenant_id,
                incident_id,
            }) = parse_room_id(room)
            else {
                continue;
            };
            if target.as_deref().is_some_and(|t| t != tenant_id) {
                continue;
            }
            for sid in sockets {
                matches.push((
                    sid.clone(),
                    room.clone(),
                    tenant_id.clone(),
                    incident_id.clone(),
                ));
            }
        }
        matches
    }

    /// Returns the number of active rooms with at least one listener.
    #[cfg(any(test, feature = "testkit"))]
    pub fn active_room_count(&self) -> usize {
        self.maps.lock().room_to_sockets.len()
    }
}

/// Takes `member` out of `key`'s set, and the set out of `map` once it is empty.
fn remove_member(map: &mut HashMap<String, HashSet<String>>, key: &str, member: &str) {
    if let Some(set) = map.get_mut(key) {
        set.remove(member);
        if set.is_empty() {
            map.remove(key);
        }
    }
}

// ============================================================================
// ModelEventBatcher
// ============================================================================

/// Coalescing key for pending model events.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BatchKey {
    /// Tenant/project UUID.
    pub tenant_id: String,
    /// Model name.
    pub model_name: String,
    /// Event type (`Create` | `Update` | `Delete`).
    pub event_type: ModelEventType,
    /// Who could read the records before their write, as the servers were asked
    /// ([`ClusterMessage::ReadersBefore`]): the events of one write are told with it, so they
    /// merge only with those asked about alike, as Node's merge per access.
    pub readers_before: Option<String>,
}

/// The changes waiting in every batcher of this process to be told (`pendingEvents`).
static WAITING_EVENTS: AtomicUsize = AtomicUsize::new(0);

/// How many changes wait now, in every batcher of this process, to be told.
pub fn waiting_events() -> usize {
    WAITING_EVENTS.load(Ordering::Relaxed)
}

/// One queued `(record_id, optional_service_id)` pair waiting to be flushed.
type BatchQueueEntry = (String, Option<String>);

/// Bounded pending-event batcher enforcing `MAX_WAITING_EVENTS` (5,000) and
/// draining up to `MAX_EVENTS_PER_DELIVERY` (100) IDs per delivery. Each change it queues or
/// drops is counted (`oneuptime.realtime.event.count`), and what it holds is part of
/// [`waiting_events`].
#[derive(Debug)]
pub struct ModelEventBatcher {
    max_per_delivery: usize,
    max_waiting: usize,
    queues: Mutex<HashMap<BatchKey, VecDeque<BatchQueueEntry>>>,
}

impl Default for ModelEventBatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl ModelEventBatcher {
    /// Creates a batcher with OneUptime defaults (`100` per delivery, `5,000` max waiting).
    pub fn new() -> Self {
        Self::with_limits(MAX_EVENTS_PER_DELIVERY, MAX_WAITING_EVENTS)
    }

    /// Creates a batcher with custom bounds (for testing overflow and batching).
    pub fn with_limits(max_per_delivery: usize, max_waiting: usize) -> Self {
        Self {
            max_per_delivery: max_per_delivery.max(1),
            max_waiting: max_waiting.max(1),
            queues: Mutex::new(HashMap::new()),
        }
    }

    /// Enqueues `model_id` for `key`. Returns `true` if queued, or `false` if dropped
    /// because the queue already reached `max_waiting`.
    pub fn enqueue(&self, key: BatchKey, model_id: String) -> bool {
        self.enqueue_with_owner(key, model_id, None)
    }

    /// Enqueues `model_id` together with an optional resource `owner_id` (such as
    /// `serviceId` for `ExceptionItemV3`) so analytics realtime events can be authorized
    /// without querying ClickHouse.
    pub fn enqueue_with_owner(
        &self,
        key: BatchKey,
        model_id: String,
        owner_id: Option<String>,
    ) -> bool {
        let (table, event_type) = (key.model_name.clone(), key.event_type.as_str());
        let queued = {
            let mut guard = self.queues.lock();
            let queue = guard.entry(key).or_default();
            let queued = queue.len() < self.max_waiting;
            if queued {
                let normalized_owner = owner_id
                    .map(|id| id.trim().to_ascii_lowercase())
                    .filter(|id| !id.is_empty());
                queue.push_back((model_id, normalized_owner));
                WAITING_EVENTS.fetch_add(1, Ordering::Relaxed);
            }
            queued
        };
        let outcome = if queued {
            EventOutcome::Enqueued
        } else {
            EventOutcome::Dropped
        };
        count_events(&table, event_type, outcome, 1);
        queued
    }

    /// Drains up to `max_per_delivery` model IDs for `key`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn drain_next(&self, key: &BatchKey) -> Vec<String> {
        self.drain_next_with_owners(key).0
    }

    /// Drains up to `max_per_delivery` model IDs and any attached owner resource IDs
    /// (keyed by lowercased record ID) for `key`.
    pub fn drain_next_with_owners(&self, key: &BatchKey) -> (Vec<String>, HashMap<String, String>) {
        let mut guard = self.queues.lock();
        let Some(queue) = guard.get_mut(key) else {
            return (Vec::new(), HashMap::new());
        };
        let count = queue.len().min(self.max_per_delivery);
        let mut ids = Vec::with_capacity(count);
        let mut owners = HashMap::new();
        for (model_id, owner_id) in queue.drain(..count) {
            if let Some(owner) = owner_id {
                owners.insert(model_id.trim().to_ascii_lowercase(), owner);
            }
            ids.push(model_id);
        }
        if queue.is_empty() {
            guard.remove(key);
        }
        WAITING_EVENTS.fetch_sub(ids.len(), Ordering::Relaxed);
        (ids, owners)
    }

    /// Returns total waiting events across all keys.
    pub fn waiting_count(&self) -> usize {
        self.queues.lock().values().map(VecDeque::len).sum()
    }
}

impl Drop for ModelEventBatcher {
    /// What it still held waits no longer.
    fn drop(&mut self) {
        WAITING_EVENTS.fetch_sub(self.waiting_count(), Ordering::Relaxed);
    }
}

// ============================================================================
// Dual Fan-Out Bus: In-Memory Tokio Broadcast Default + `ou-cache` Pub/Sub HA
// ============================================================================

/// Fan-out bus backend mode.
#[derive(Clone)]
pub enum RealtimeBusBackend {
    /// Zero-Valkey single-node in-process Tokio broadcast bus.
    InMemory {
        /// Broadcast sender for cluster messages.
        cluster_tx: broadcast::Sender<String>,
        /// Broadcast sender for access changes.
        access_tx: broadcast::Sender<String>,
        /// Broadcast sender for the servers' answers to a writer.
        answers_tx: broadcast::Sender<String>,
    },
    /// Multi-replica HA adapter over `ou-cache` `PubSubBackend` (e.g. `ValkeyCacheBackend`
    /// or shared `LocalCacheBackend`).
    PubSub(Arc<dyn PubSubBackend>),
}

impl std::fmt::Debug for RealtimeBusBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InMemory { .. } => f.write_str("RealtimeBusBackend::InMemory"),
            Self::PubSub(_) => f.write_str("RealtimeBusBackend::PubSub"),
        }
    }
}

/// Dual-mode cluster & access-change fan-out bus.
#[derive(Debug, Clone)]
pub struct RealtimeBus {
    node_id: String,
    backend: RealtimeBusBackend,
}

impl RealtimeBus {
    /// Creates the default zero-Valkey single-node in-memory broadcast bus.
    #[cfg(any(test, feature = "testkit"))]
    pub fn in_memory() -> Self {
        let (cluster_tx, _) = broadcast::channel(512);
        let (access_tx, _) = broadcast::channel(512);
        let (answers_tx, _) = broadcast::channel(512);
        Self {
            node_id: Uuid::new_v4().to_string(),
            backend: RealtimeBusBackend::InMemory {
                cluster_tx,
                access_tx,
                answers_tx,
            },
        }
    }

    /// Creates a multi-replica HA bus backed by an `ou-cache` `PubSubBackend`.
    pub fn with_pubsub(pubsub: Arc<dyn PubSubBackend>) -> Self {
        Self {
            node_id: Uuid::new_v4().to_string(),
            backend: RealtimeBusBackend::PubSub(pubsub),
        }
    }

    /// Another member of this bus, under a fresh `node_id`: it hears what this one publishes,
    /// and this one hears it (an emitter in the same process as a server, or a second server).
    pub fn peer(&self) -> Self {
        Self {
            node_id: Uuid::new_v4().to_string(),
            backend: self.backend.clone(),
        }
    }

    /// Creates a sibling peer sharing this bus's in-memory broadcast channels under a fresh
    /// `node_id` (returns `None` when using an external `PubSubBackend`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn peer_in_memory(&self) -> Option<Self> {
        match &self.backend {
            RealtimeBusBackend::InMemory {
                cluster_tx,
                access_tx,
                answers_tx,
            } => Some(Self {
                node_id: Uuid::new_v4().to_string(),
                backend: RealtimeBusBackend::InMemory {
                    cluster_tx: cluster_tx.clone(),
                    access_tx: access_tx.clone(),
                    answers_tx: answers_tx.clone(),
                },
            }),
            RealtimeBusBackend::PubSub(_) => None,
        }
    }

    /// Unique identifier of this replica node.
    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    /// This replica's id as a session id carries it: hexadecimal digits alone.
    pub fn node_tag(&self) -> String {
        tag_of(&self.node_id)
    }

    /// Returns `true` when operating in multi-replica `ou-cache` Pub/Sub mode.
    #[cfg(any(test, feature = "testkit"))]
    pub fn is_ha_pubsub(&self) -> bool {
        matches!(self.backend, RealtimeBusBackend::PubSub(_))
    }

    /// Publishes a `ClusterMessage` to `oneuptime:realtime:cluster`.
    pub async fn publish_cluster(&self, msg: &ClusterMessage) -> Result<(), CacheError> {
        let json = json!(msg).to_string();
        match &self.backend {
            RealtimeBusBackend::InMemory { cluster_tx, .. } => {
                let _ = cluster_tx.send(json);
                Ok(())
            }
            RealtimeBusBackend::PubSub(pubsub) => {
                pubsub.publish(REALTIME_CLUSTER_CHANNEL, json).await
            }
        }
    }

    /// Publishes a `ClusterMessage` to `oneuptime:realtime:cluster`, and says how many servers
    /// it reached, where the backend can tell: each server subscribes to the channel once.
    pub async fn publish_cluster_counted(
        &self,
        msg: &ClusterMessage,
    ) -> Result<Option<u64>, CacheError> {
        let json = json!(msg).to_string();
        match &self.backend {
            RealtimeBusBackend::InMemory { cluster_tx, .. } => {
                let reached = cluster_tx.send(json).unwrap_or(0);
                Ok(Some(u64::try_from(reached).unwrap_or(u64::MAX)))
            }
            RealtimeBusBackend::PubSub(pubsub) => {
                pubsub.publish_counted(REALTIME_CLUSTER_CHANNEL, json).await
            }
        }
    }

    /// Publishes a server's answer to a writer's [`ClusterMessage::ReadersBefore`].
    pub async fn publish_readers_before_answer(
        &self,
        answer: &ReadersBeforeAnswer,
    ) -> Result<(), CacheError> {
        let json = json!(answer).to_string();
        match &self.backend {
            RealtimeBusBackend::InMemory { answers_tx, .. } => {
                let _ = answers_tx.send(json);
                Ok(())
            }
            RealtimeBusBackend::PubSub(pubsub) => {
                pubsub
                    .publish(REALTIME_BEFORE_WRITE_ANSWERS_CHANNEL, json)
                    .await
            }
        }
    }

    /// The answers to this member's [`ClusterMessage::ReadersBefore`], from now on.
    pub async fn subscribe_readers_before_answers(
        &self,
    ) -> Result<mpsc::Receiver<ReadersBeforeAnswer>, CacheError> {
        let (tx, rx) = mpsc::channel(512);
        let own_tag = self.node_tag();
        let mut feed = self.raw_feed(REALTIME_BEFORE_WRITE_ANSWERS_CHANNEL).await?;
        tokio::spawn(essential(
            "The realtime answers of other servers",
            async move {
                while let Some(raw) = feed.next().await {
                    let Ok(answer) = serde_json::from_str::<ReadersBeforeAnswer>(&raw) else {
                        continue;
                    };
                    if answer.to == own_tag && tx.send(answer).await.is_err() {
                        break;
                    }
                }
            },
        ));
        Ok(rx)
    }

    /// The raw messages of `channel` from now on.
    async fn raw_feed(&self, channel: &str) -> Result<RawFeed, CacheError> {
        Ok(match &self.backend {
            RealtimeBusBackend::InMemory {
                cluster_tx,
                access_tx,
                answers_tx,
            } => RawFeed::Broadcast(match channel {
                REALTIME_CLUSTER_CHANNEL => cluster_tx.subscribe(),
                REALTIME_BEFORE_WRITE_ANSWERS_CHANNEL => answers_tx.subscribe(),
                _ => access_tx.subscribe(),
            }),
            RealtimeBusBackend::PubSub(pubsub) => {
                RawFeed::PubSub(pubsub.subscribe_events(channel).await?)
            }
        })
    }

    /// Subscribes to `oneuptime:realtime:cluster` messages from other replicas.
    pub async fn subscribe_cluster(&self) -> Result<mpsc::Receiver<ClusterMessage>, CacheError> {
        let (tx, rx) = mpsc::channel(512);
        let own_node = self.node_id.clone();
        let mut feed = self.raw_feed(REALTIME_CLUSTER_CHANNEL).await?;
        tokio::spawn(essential(
            "The realtime messages of other servers",
            async move {
                while let Some(raw) = feed.next().await {
                    if let Some(msg) = decode_remote_cluster(&raw, &own_node) {
                        if tx.send(msg).await.is_err() {
                            break;
                        }
                    }
                }
            },
        ));
        Ok(rx)
    }

    /// Publishes an `AccessChange` (automatically chunking `SessionsEnded` to `<= 500` IDs)
    /// to `oneuptime:realtime:access-changes`.
    pub async fn publish_access_change(&self, change: AccessChange) -> Result<(), CacheError> {
        for part in change.split_for_publish() {
            let env = AccessChangeEnvelope {
                origin: self.node_id.clone(),
                change: part,
            };
            let json = json!(env).to_string();
            match &self.backend {
                RealtimeBusBackend::InMemory { access_tx, .. } => {
                    let _ = access_tx.send(json);
                }
                RealtimeBusBackend::PubSub(pubsub) => {
                    pubsub.publish(ACCESS_CHANGES_CHANNEL, json).await?;
                }
            }
        }
        Ok(())
    }

    /// Subscribes to `oneuptime:realtime:access-changes` messages from other replicas,
    /// ignoring self-originated messages and invalid payloads. Where messages were missed, it
    /// says that anything may have changed.
    pub async fn subscribe_access_changes(
        &self,
    ) -> Result<mpsc::Receiver<AccessChange>, CacheError> {
        let (tx, rx) = mpsc::channel(512);
        let own_node = self.node_id.clone();
        let mut feed = self.raw_feed(ACCESS_CHANGES_CHANNEL).await?;
        tokio::spawn(essential(
            "The changes of access other servers tell of",
            async move {
                while let Some(event) = feed.next_event().await {
                    let change = match event {
                        PubSubEvent::Message(raw) => decode_remote_access_change(&raw, &own_node),
                        PubSubEvent::ResyncRequired => Some(AccessChange::AllAccessChanged),
                    };
                    if let Some(change) = change {
                        if tx.send(change).await.is_err() {
                            break;
                        }
                    }
                }
            },
        ));
        Ok(rx)
    }
}

/// Where a subscription's raw messages come from.
enum RawFeed {
    Broadcast(broadcast::Receiver<String>),
    PubSub(mpsc::Receiver<PubSubEvent>),
}

impl RawFeed {
    /// The next message, or `None` once the channel has ended. A subscriber that fell behind
    /// the in-memory channel's buffer goes on from the oldest message still held, as a slow
    /// Redis subscriber loses what it missed and keeps its subscription.
    async fn next(&mut self) -> Option<String> {
        loop {
            if let PubSubEvent::Message(raw) = self.next_event().await? {
                return Some(raw);
            }
        }
    }

    /// The next message, or word that some were missed: the connection was made again, or the
    /// subscriber fell behind. `None` once the channel has ended.
    async fn next_event(&mut self) -> Option<PubSubEvent> {
        match self {
            Self::Broadcast(rx) => match rx.recv().await {
                Ok(raw) => Some(PubSubEvent::Message(raw)),
                Err(broadcast::error::RecvError::Lagged(_)) => Some(PubSubEvent::ResyncRequired),
                Err(broadcast::error::RecvError::Closed) => None,
            },
            Self::PubSub(rx) => rx.recv().await,
        }
    }
}

/// A replica's id as a session id carries it ([`RealtimeBus::node_tag`]).
pub fn tag_of(node_id: &str) -> String {
    node_id.replace('-', "")
}

fn decode_remote_cluster(raw: &str, own_node: &str) -> Option<ClusterMessage> {
    let msg = serde_json::from_str::<ClusterMessage>(raw).ok()?;
    (msg.origin() != own_node).then_some(msg)
}

fn decode_remote_access_change(raw: &str, own_node: &str) -> Option<AccessChange> {
    let env = serde_json::from_str::<AccessChangeEnvelope>(raw).ok()?;
    (env.origin != own_node && env.change.is_valid()).then_some(env.change)
}
