//! Dual fan-out bus (in-memory Tokio broadcast single-node default + multi-replica
//! HA adapter over `ou-cache` `PubSubBackend`), `ActiveRoomRegistry`, and bounded
//! `ModelEventBatcher` (`MAX_EVENTS_PER_DELIVERY = 100`, `MAX_WAITING_EVENTS = 5000`).

use crate::access::{AccessChange, AccessChangeEnvelope, ACCESS_CHANGES_CHANNEL};
use crate::rooms::{room_tenant_id, ModelEventType, PostmortemDocumentEvent};
use ou_cache::{CacheError, PubSubBackend};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

/// Cluster broadcast channel matching `SOCKET_IO_CLUSTER_CHANNEL`.
pub const REALTIME_CLUSTER_CHANNEL: &str = "oneuptime:realtime:cluster";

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
}

impl ClusterMessage {
    /// Returns the originating replica ID so a replica skips its own pub/sub loopback.
    pub fn origin(&self) -> &str {
        match self {
            Self::ModelEvents { origin, .. }
            | Self::ProjectUsage { origin, .. }
            | Self::PostmortemEvent { origin, .. } => origin,
        }
    }
}

// ============================================================================
// ActiveRoomRegistry
// ============================================================================

/// Bidirectional in-process registry mapping `room <-> socket_id` for O(1) fan-out
/// and short-circuiting when zero local sockets are listening to a room.
#[derive(Debug, Default)]
pub struct ActiveRoomRegistry {
    room_to_sockets: Mutex<HashMap<String, HashSet<String>>>,
    socket_to_rooms: Mutex<HashMap<String, HashSet<String>>>,
}

impl ActiveRoomRegistry {
    /// Creates an empty room registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `socket_id` to `room`.
    pub fn join(&self, socket_id: &str, room: &str) {
        self.room_to_sockets
            .lock()
            .entry(room.to_string())
            .or_default()
            .insert(socket_id.to_string());
        self.socket_to_rooms
            .lock()
            .entry(socket_id.to_string())
            .or_default()
            .insert(room.to_string());
    }

    /// Removes `socket_id` from `room`.
    pub fn leave(&self, socket_id: &str, room: &str) {
        {
            let mut r2s = self.room_to_sockets.lock();
            if let Some(set) = r2s.get_mut(room) {
                set.remove(socket_id);
                if set.is_empty() {
                    r2s.remove(room);
                }
            }
        }
        {
            let mut s2r = self.socket_to_rooms.lock();
            if let Some(set) = s2r.get_mut(socket_id) {
                set.remove(room);
                if set.is_empty() {
                    s2r.remove(socket_id);
                }
            }
        }
    }

    /// Removes `socket_id` from every room it joined, returning the removed room names.
    pub fn leave_all(&self, socket_id: &str) -> Vec<String> {
        let rooms: Vec<String> = self
            .socket_to_rooms
            .lock()
            .remove(socket_id)
            .map(|set| set.into_iter().collect())
            .unwrap_or_default();

        if !rooms.is_empty() {
            let mut r2s = self.room_to_sockets.lock();
            for room in &rooms {
                if let Some(set) = r2s.get_mut(room) {
                    set.remove(socket_id);
                    if set.is_empty() {
                        r2s.remove(room);
                    }
                }
            }
        }
        rooms
    }

    /// Removes `socket_id` from all rooms belonging to `tenant_id` (case-insensitive),
    /// returning the removed room names.
    pub fn leave_project_rooms(&self, socket_id: &str, tenant_id: &str) -> Vec<String> {
        let target = tenant_id.trim().to_ascii_lowercase();
        let matching: Vec<String> = {
            let s2r = self.socket_to_rooms.lock();
            s2r.get(socket_id)
                .map(|set| {
                    set.iter()
                        .filter(|room| room_tenant_id(room).as_deref() == Some(target.as_str()))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        };
        for room in &matching {
            self.leave(socket_id, room);
        }
        matching
    }

    /// Returns all socket IDs currently subscribed to `room`.
    pub fn sockets_in_room(&self, room: &str) -> Vec<String> {
        self.room_to_sockets
            .lock()
            .get(room)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Returns all socket IDs currently subscribed to at least one room of `tenant_id`
    /// (or any room at all when `tenant_id` is `None`).
    pub fn sockets_in_project(&self, tenant_id: Option<&str>) -> Vec<String> {
        let target = tenant_id.map(|t| t.trim().to_ascii_lowercase());
        let s2r = self.socket_to_rooms.lock();
        s2r.iter()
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
        self.socket_to_rooms
            .lock()
            .get(socket_id)
            .is_some_and(|set| set.contains(room))
    }

    /// Returns all distinct lowercased project IDs that `socket_id` currently listens to.
    pub fn projects_of_socket(&self, socket_id: &str) -> Vec<String> {
        let s2r = self.socket_to_rooms.lock();
        let Some(rooms) = s2r.get(socket_id) else {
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

    /// Returns the number of active rooms with at least one listener.
    pub fn active_room_count(&self) -> usize {
        self.room_to_sockets.lock().len()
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
}

/// Bounded pending-event batcher enforcing `MAX_WAITING_EVENTS` (5,000) and
/// draining up to `MAX_EVENTS_PER_DELIVERY` (100) IDs per delivery.
#[derive(Debug)]
pub struct ModelEventBatcher {
    max_per_delivery: usize,
    max_waiting: usize,
    queues: Mutex<HashMap<BatchKey, VecDeque<String>>>,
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
        let mut guard = self.queues.lock();
        let queue = guard.entry(key).or_default();
        if queue.len() >= self.max_waiting {
            return false;
        }
        queue.push_back(model_id);
        true
    }

    /// Drains up to `max_per_delivery` model IDs for `key`.
    pub fn drain_next(&self, key: &BatchKey) -> Vec<String> {
        let mut guard = self.queues.lock();
        let Some(queue) = guard.get_mut(key) else {
            return Vec::new();
        };
        let count = queue.len().min(self.max_per_delivery);
        let batch: Vec<String> = queue.drain(..count).collect();
        if queue.is_empty() {
            guard.remove(key);
        }
        batch
    }

    /// Returns total waiting events across all keys.
    pub fn waiting_count(&self) -> usize {
        self.queues.lock().values().map(VecDeque::len).sum()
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
    pub fn in_memory() -> Self {
        let (cluster_tx, _) = broadcast::channel(512);
        let (access_tx, _) = broadcast::channel(512);
        Self {
            node_id: Uuid::new_v4().to_string(),
            backend: RealtimeBusBackend::InMemory {
                cluster_tx,
                access_tx,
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

    /// Creates a sibling peer sharing this bus's in-memory broadcast channels under a fresh
    /// `node_id` (returns `None` when using an external `PubSubBackend`).
    pub fn peer_in_memory(&self) -> Option<Self> {
        match &self.backend {
            RealtimeBusBackend::InMemory {
                cluster_tx,
                access_tx,
            } => Some(Self {
                node_id: Uuid::new_v4().to_string(),
                backend: RealtimeBusBackend::InMemory {
                    cluster_tx: cluster_tx.clone(),
                    access_tx: access_tx.clone(),
                },
            }),
            RealtimeBusBackend::PubSub(_) => None,
        }
    }

    /// Unique identifier of this replica node.
    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    /// Returns `true` when operating in multi-replica `ou-cache` Pub/Sub mode.
    pub fn is_ha_pubsub(&self) -> bool {
        matches!(self.backend, RealtimeBusBackend::PubSub(_))
    }

    /// Publishes a `ClusterMessage` to `oneuptime:realtime:cluster`.
    pub async fn publish_cluster(&self, msg: &ClusterMessage) -> Result<(), CacheError> {
        let json = serde_json::to_string(msg)
            .map_err(|e| CacheError::Backend(format!("cluster serialize: {e}")))?;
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

    /// Subscribes to `oneuptime:realtime:cluster` messages from other replicas.
    pub async fn subscribe_cluster(&self) -> Result<mpsc::Receiver<ClusterMessage>, CacheError> {
        let (tx, rx) = mpsc::channel(512);
        let own_node = self.node_id.clone();

        match &self.backend {
            RealtimeBusBackend::InMemory { cluster_tx, .. } => {
                let mut b_rx = cluster_tx.subscribe();
                tokio::spawn(async move {
                    while let Ok(raw) = b_rx.recv().await {
                        if let Some(msg) = decode_remote_cluster(&raw, &own_node) {
                            if tx.send(msg).await.is_err() {
                                break;
                            }
                        }
                    }
                });
            }
            RealtimeBusBackend::PubSub(pubsub) => {
                let mut p_rx = pubsub.subscribe(REALTIME_CLUSTER_CHANNEL).await?;
                tokio::spawn(async move {
                    while let Some(raw) = p_rx.recv().await {
                        if let Some(msg) = decode_remote_cluster(&raw, &own_node) {
                            if tx.send(msg).await.is_err() {
                                break;
                            }
                        }
                    }
                });
            }
        }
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
            let json = serde_json::to_string(&env)
                .map_err(|e| CacheError::Backend(format!("access-change serialize: {e}")))?;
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
    /// ignoring self-originated messages and invalid payloads.
    pub async fn subscribe_access_changes(
        &self,
    ) -> Result<mpsc::Receiver<AccessChange>, CacheError> {
        let (tx, rx) = mpsc::channel(512);
        let own_node = self.node_id.clone();

        match &self.backend {
            RealtimeBusBackend::InMemory { access_tx, .. } => {
                let mut b_rx = access_tx.subscribe();
                tokio::spawn(async move {
                    while let Ok(raw) = b_rx.recv().await {
                        if let Some(change) = decode_remote_access_change(&raw, &own_node) {
                            if tx.send(change).await.is_err() {
                                break;
                            }
                        }
                    }
                });
            }
            RealtimeBusBackend::PubSub(pubsub) => {
                let mut p_rx = pubsub.subscribe(ACCESS_CHANGES_CHANNEL).await?;
                tokio::spawn(async move {
                    while let Some(raw) = p_rx.recv().await {
                        if let Some(change) = decode_remote_access_change(&raw, &own_node) {
                            if tx.send(change).await.is_err() {
                                break;
                            }
                        }
                    }
                });
            }
        }
        Ok(rx)
    }
}

fn decode_remote_cluster(raw: &str, own_node: &str) -> Option<ClusterMessage> {
    let msg = serde_json::from_str::<ClusterMessage>(raw).ok()?;
    (msg.origin() != own_node).then_some(msg)
}

fn decode_remote_access_change(raw: &str, own_node: &str) -> Option<AccessChange> {
    let env = serde_json::from_str::<AccessChangeEnvelope>(raw).ok()?;
    (env.origin != own_node && env.change.is_valid()).then_some(env.change)
}
