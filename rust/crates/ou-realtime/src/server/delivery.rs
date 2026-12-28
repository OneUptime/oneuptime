//! Per-(project, table, event_type) and per-incident cluster delivery queues,
//! bounded delivery decision timeouts, and pub/sub resync handling (`#21807`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use ou_runtime::app_metrics::realtime::{count_events, EventOutcome};
use ou_runtime::faults::caught;
use serde_json::json;

use super::RealtimeServer;
use crate::bus::{MAX_EVENTS_PER_DELIVERY, MAX_WAITING_EVENTS};
use crate::rooms::{
    model_room_id, parse_room_id, postmortem_document_room_id, ModelEventType,
    ModelEventWirePayload, ParsedRoom, PostmortemDocumentEvent, PostmortemDocumentEventKind,
};

/// Maximum duration a server waits for a permission read while deciding who may
/// receive a realtime event batch (Node's `DELIVERY_DECISION_TIMEOUT_IN_MS = 10_000`).
pub const DEFAULT_DELIVERY_DECISION_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct ModelDeliveryKey {
    tenant_id: String,
    model_name: String,
    event_type: ModelEventType,
}

#[derive(Debug)]
struct QueuedModelBatch {
    model_ids: Vec<String>,
    seen_ids: HashSet<String>,
    owner_ids: HashMap<String, String>,
    readers_before: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct PendingModelDelivery {
    queue: VecDeque<QueuedModelBatch>,
    total_ids: usize,
    draining: bool,
    overflowed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct PostmortemDeliveryKey {
    tenant_id: String,
    incident_id: String,
}

#[derive(Debug, Default)]
pub(super) struct PendingPostmortemDelivery {
    queue: VecDeque<(PostmortemDocumentEvent, Option<String>)>,
    draining: bool,
    overflowed: bool,
}

impl RealtimeServer {
    /// Queues a remote `ModelEvents` delivery onto its per-`(tenant, model, event_type)`
    /// lane without blocking the cluster receiver loop. Coalesces waiting record IDs with
    /// matching `readers_before` up to `MAX_EVENTS_PER_DELIVERY` per batch.
    pub(super) fn enqueue_remote_model_events(
        self: &Arc<Self>,
        tenant_id: String,
        model_name: String,
        event_type: ModelEventType,
        model_ids: Vec<String>,
        owner_ids: HashMap<String, String>,
        readers_before: Option<String>,
    ) {
        if model_ids.is_empty() {
            return;
        }
        let key = ModelDeliveryKey {
            tenant_id: tenant_id.trim().to_ascii_lowercase(),
            model_name,
            event_type,
        };
        let mut dropped: u64 = 0;
        let should_spawn = {
            let mut lanes = self.model_deliveries.lock();
            let entry = lanes.entry(key.clone()).or_default();
            for model_id in model_ids {
                if entry.total_ids >= MAX_WAITING_EVENTS {
                    entry.overflowed = true;
                    dropped += 1;
                    continue;
                }
                let norm = model_id.trim().to_ascii_lowercase();
                let appended_to_back = entry
                    .queue
                    .back_mut()
                    .filter(|back| {
                        back.readers_before == readers_before
                            && back.model_ids.len() < MAX_EVENTS_PER_DELIVERY
                    })
                    .map(|back| {
                        if back.seen_ids.insert(norm.clone()) {
                            back.model_ids.push(model_id.clone());
                            entry.total_ids += 1;
                        }
                        if let Some(owner) = owner_ids.get(&norm) {
                            back.owner_ids.insert(norm.clone(), owner.clone());
                        }
                    })
                    .is_some();
                if !appended_to_back {
                    let mut seen_ids = HashSet::new();
                    seen_ids.insert(norm.clone());
                    let mut batch_owners = HashMap::new();
                    if let Some(owner) = owner_ids.get(&norm) {
                        batch_owners.insert(norm, owner.clone());
                    }
                    entry.queue.push_back(QueuedModelBatch {
                        model_ids: vec![model_id],
                        seen_ids,
                        owner_ids: batch_owners,
                        readers_before: readers_before.clone(),
                    });
                    entry.total_ids += 1;
                }
            }
            if entry.draining {
                false
            } else {
                entry.draining = true;
                true
            }
        };
        if dropped > 0 {
            count_events(
                &key.model_name,
                key.event_type.as_str(),
                EventOutcome::Dropped,
                dropped,
            );
        }
        if should_spawn {
            let server = self.clone();
            tokio::spawn(async move {
                server.drain_model_delivery_lane(key).await;
            });
        }
    }

    async fn drain_model_delivery_lane(self: &Arc<Self>, key: ModelDeliveryKey) {
        loop {
            let next_batch = {
                let mut lanes = self.model_deliveries.lock();
                let Some(entry) = lanes.get_mut(&key) else {
                    return;
                };
                if let Some(batch) = entry.queue.pop_front() {
                    entry.total_ids = entry.total_ids.saturating_sub(batch.model_ids.len());
                    Some(batch)
                } else {
                    let overflowed = entry.overflowed;
                    lanes.remove(&key);
                    if overflowed {
                        drop(lanes);
                        self.emit_model_room_resync(
                            &key.tenant_id,
                            &key.model_name,
                            key.event_type,
                        );
                    }
                    return;
                }
            };
            if let Some(batch) = next_batch {
                let _ = caught(self.deliver_model_events_locally(
                    &key.tenant_id,
                    &key.model_name,
                    key.event_type,
                    (
                        &batch.model_ids,
                        &batch.owner_ids,
                        batch.readers_before.as_deref(),
                    ),
                ))
                .await;
            }
        }
    }

    /// Queues a remote `PostmortemEvent` onto its per-`(tenant, incident)` lane so
    /// edits for one incident stay ordered without blocking other incidents or projects.
    pub(super) fn enqueue_remote_postmortem_event(
        self: &Arc<Self>,
        tenant_id: String,
        incident_id: String,
        event: PostmortemDocumentEvent,
        exclude_socket_id: Option<String>,
    ) {
        let key = PostmortemDeliveryKey {
            tenant_id: tenant_id.trim().to_ascii_lowercase(),
            incident_id: incident_id.trim().to_ascii_lowercase(),
        };
        let should_spawn = {
            let mut lanes = self.postmortem_deliveries.lock();
            let entry = lanes.entry(key.clone()).or_default();
            if entry.queue.len() >= MAX_WAITING_EVENTS {
                entry.overflowed = true;
            } else {
                entry.queue.push_back((event, exclude_socket_id));
            }
            if entry.draining {
                false
            } else {
                entry.draining = true;
                true
            }
        };
        if should_spawn {
            let server = self.clone();
            tokio::spawn(async move {
                server.drain_postmortem_delivery_lane(key).await;
            });
        }
    }

    async fn drain_postmortem_delivery_lane(self: &Arc<Self>, key: PostmortemDeliveryKey) {
        enum NextStep {
            Event(PostmortemDocumentEvent, Option<String>),
            Resync,
            Done,
        }
        loop {
            let step = {
                let mut lanes = self.postmortem_deliveries.lock();
                let Some(entry) = lanes.get_mut(&key) else {
                    return;
                };
                if let Some((event, exclude)) = entry.queue.pop_front() {
                    NextStep::Event(event, exclude)
                } else {
                    let overflowed = entry.overflowed;
                    lanes.remove(&key);
                    if overflowed {
                        NextStep::Resync
                    } else {
                        NextStep::Done
                    }
                }
            };
            match step {
                NextStep::Event(event, exclude_socket_id) => {
                    let _ = caught(self.deliver_postmortem_event_locally(
                        &key.tenant_id,
                        &key.incident_id,
                        &event,
                        exclude_socket_id.as_deref(),
                    ))
                    .await;
                }
                NextStep::Resync => {
                    let _ =
                        caught(self.resync_postmortem_room(&key.tenant_id, &key.incident_id)).await;
                    return;
                }
                NextStep::Done => return,
            }
        }
    }

    fn emit_model_room_resync(
        &self,
        tenant_id: &str,
        model_name: &str,
        event_type: ModelEventType,
    ) {
        let room = model_room_id(tenant_id, model_name, event_type);
        let payload = json!(ModelEventWirePayload {
            model_id: String::new(),
        });
        for sid in self.rooms.sockets_in_room(&room) {
            if self.sessions.get_active_session(&sid).is_some() {
                if let Some(sock) = self.get_socket(&sid) {
                    sock.emit_event(&room, payload.clone());
                }
            }
        }
    }

    /// Tells every page currently listening in a room on this server to read again
    /// after the cluster pub/sub channel signaled `ResyncRequired` (dropped messages
    /// or a Valkey reconnect).
    pub(super) async fn handle_cluster_resync(self: &Arc<Self>) {
        let snapshot = self.rooms.active_rooms_snapshot();
        let mut postmortem_rooms: Vec<(String, String)> = Vec::new();
        for (room, sids) in snapshot {
            let Some(parsed) = parse_room_id(&room) else {
                continue;
            };
            match parsed {
                ParsedRoom::Model { .. } => {
                    let payload = json!(ModelEventWirePayload {
                        model_id: String::new(),
                    });
                    for sid in sids {
                        if self.sessions.get_active_session(&sid).is_some() {
                            if let Some(sock) = self.get_socket(&sid) {
                                sock.emit_event(&room, payload.clone());
                            }
                        }
                    }
                }
                ParsedRoom::Record { model_id, .. } => {
                    let payload = json!(ModelEventWirePayload { model_id });
                    for sid in sids {
                        if self.sessions.get_active_session(&sid).is_some() {
                            if let Some(sock) = self.get_socket(&sid) {
                                sock.emit_event(&room, payload.clone());
                            }
                        }
                    }
                }
                ParsedRoom::ProjectUsage { .. } => {
                    for sid in sids {
                        if self.sessions.get_active_session(&sid).is_some() {
                            if let Some(sock) = self.get_socket(&sid) {
                                sock.emit_event(&room, json!({}));
                            }
                        }
                    }
                }
                ParsedRoom::PostmortemDocument {
                    tenant_id,
                    incident_id,
                } => {
                    postmortem_rooms.push((tenant_id, incident_id));
                }
            }
        }
        for (tenant_id, incident_id) in postmortem_rooms {
            let _ = caught(self.resync_postmortem_room(&tenant_id, &incident_id)).await;
        }
    }

    async fn resync_postmortem_room(&self, tenant_id: &str, incident_id: &str) {
        let room = postmortem_document_room_id(tenant_id, incident_id);
        let sids = self.rooms.sockets_in_room(&room);
        if sids.is_empty() {
            return;
        }
        let (update, _state_vector) = match tokio::time::timeout(
            self.delivery_decision_timeout,
            self.postmortem_store
                .open_document(tenant_id, incident_id, &[]),
        )
        .await
        {
            Ok(Ok(state)) => state,
            Ok(Err(_)) | Err(_) => return,
        };
        if update.is_empty() {
            return;
        }
        let payload = json!(PostmortemDocumentEvent {
            kind: PostmortemDocumentEventKind::Update,
            update,
        });
        for sid in sids {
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
