//! The model events of the writes the database layer makes, told to the pages of every
//! replica (`DatabaseService.onTriggerRealtime` with `Realtime.emitModelEvent`).
//!
//! [`RealtimeModelEventEmitter`] is the `realtime_emitter` a [`PgService`](ou_db_pg::PgService)
//! is built with. It tells only the events Node tells - a model's `enableRealtimeEventsOn`,
//! an update only where its update workflow trigger is on (`sendsRealtimeUpdateEvents`), and
//! only within a project - merged per project, model and kind into deliveries of at most
//! [`MAX_EVENTS_PER_DELIVERY`](crate::bus::MAX_EVENTS_PER_DELIVERY) records, and publishes
//! each on the [`RealtimeBus`]. Every server on the bus, the one in this process too, hears it
//! and tells it to the pages in its rooms that may read the records. The write is not held
//! up: the events are published by a task of their own, as Node does not wait for them.

use crate::bus::{BatchKey, ClusterMessage, ModelEventBatcher, RealtimeBus};
use crate::rooms::ModelEventType;
use async_trait::async_trait;
use ou_db_pg::{find_table, RealtimeEvent, RealtimeEventEmitter};
use parking_lot::Mutex;
use std::collections::HashSet;
use std::sync::Arc;

/// Which writes of a model are told to the pages listening (`enableRealtimeEventsOn`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RealtimeEventsOn {
    /// A record created.
    pub create: bool,
    /// A record updated (told only where the model's update workflow trigger is on too).
    pub update: bool,
    /// A record deleted.
    pub delete: bool,
}

const CREATE: RealtimeEventsOn = RealtimeEventsOn {
    create: true,
    update: false,
    delete: false,
};
const CREATE_UPDATE: RealtimeEventsOn = RealtimeEventsOn {
    create: true,
    update: true,
    delete: false,
};
const CREATE_DELETE: RealtimeEventsOn = RealtimeEventsOn {
    create: true,
    update: false,
    delete: true,
};
const EVERY_WRITE: RealtimeEventsOn = RealtimeEventsOn {
    create: true,
    update: true,
    delete: true,
};
const UPDATE: RealtimeEventsOn = RealtimeEventsOn {
    create: false,
    update: true,
    delete: false,
};

/// The database models that tell their writes, by table, as Node's models declare it
/// (`@TableMetadata`'s `enableRealtimeEventsOn`); a model not here tells none.
pub const REALTIME_EVENT_MODELS: &[(&str, RealtimeEventsOn)] = &[
    ("AIConversationMessage", CREATE_UPDATE),
    ("AIInsight", CREATE_UPDATE),
    ("AIRun", CREATE_UPDATE),
    ("AIRunEvent", CREATE),
    ("Alert", EVERY_WRITE),
    ("AlertEpisode", EVERY_WRITE),
    ("AlertOwnerTeam", CREATE_DELETE),
    ("AlertOwnerUser", CREATE_DELETE),
    ("DataSecurityIssuePullRequest", EVERY_WRITE),
    ("HostLogSession", EVERY_WRITE),
    ("Incident", EVERY_WRITE),
    ("IncidentEpisode", EVERY_WRITE),
    ("IncidentOwnerTeam", CREATE_DELETE),
    ("IncidentOwnerUser", CREATE_DELETE),
    ("IncidentPostmortemActionItem", EVERY_WRITE),
    ("IncidentPostmortemComment", EVERY_WRITE),
    ("IncidentPostmortemVersion", CREATE_DELETE),
    ("Monitor", EVERY_WRITE),
    ("ScheduledMaintenance", EVERY_WRITE),
    ("SecurityCase", EVERY_WRITE),
    ("SecurityCaseAiAction", EVERY_WRITE),
    ("SecurityCasePullRequest", EVERY_WRITE),
    ("SecurityCaseStepCheck", EVERY_WRITE),
    ("SecurityCaseTask", EVERY_WRITE),
    ("SecurityPlaybookRun", CREATE_UPDATE),
    ("ServiceLevelObjective", UPDATE),
];

/// The writes `table_name` tells, if it tells any.
pub fn realtime_events_on(table_name: &str) -> Option<RealtimeEventsOn> {
    REALTIME_EVENT_MODELS
        .iter()
        .find(|(name, _)| *name == table_name)
        .map(|(_, on)| *on)
}

/// Whether a write of `event_type` to `table_name` is told (`onTriggerRealtime`): the model
/// tells that kind, and an update only where the model's update workflow trigger is on, as
/// `_updateBy` tells its updates alongside it (`sendsRealtimeUpdateEvents`).
pub fn sends_realtime_event(table_name: &str, event_type: ModelEventType) -> bool {
    realtime_events_on(table_name).is_some_and(|on| match event_type {
        ModelEventType::Create => on.create,
        ModelEventType::Update => {
            on.update && find_table(table_name).is_some_and(|table| table.workflow_update)
        }
        ModelEventType::Delete => on.delete,
    })
}

/// The database layer's realtime emitter: tells every replica's pages of the writes it makes.
#[derive(Debug)]
pub struct RealtimeModelEventEmitter {
    bus: RealtimeBus,
    batcher: Arc<ModelEventBatcher>,
    flushing: Arc<Mutex<HashSet<BatchKey>>>,
}

impl RealtimeModelEventEmitter {
    /// An emitter publishing on `bus` (the servers' own, in memory or over Valkey), as a
    /// member of it of its own: every server on it hears what it publishes.
    pub fn new(bus: &RealtimeBus) -> Self {
        Self::with_batcher(bus, ModelEventBatcher::new())
    }

    /// An emitter merging its events in `batcher` (for tests of its bounds).
    pub fn with_batcher(bus: &RealtimeBus, batcher: ModelEventBatcher) -> Self {
        Self {
            bus: bus.peer(),
            batcher: Arc::new(batcher),
            flushing: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    /// The delivery `event` joins, if it is told at all.
    fn key_of(event: &RealtimeEvent) -> Option<BatchKey> {
        let event_type = match event.event_type.as_str() {
            "create" => ModelEventType::Create,
            "update" => ModelEventType::Update,
            "delete" => ModelEventType::Delete,
            _ => return None,
        };
        let tenant_id = event.tenant_id.as_deref()?.trim().to_ascii_lowercase();
        (!tenant_id.is_empty() && sends_realtime_event(&event.table_name, event_type)).then(|| {
            BatchKey {
                tenant_id,
                model_name: event.table_name.clone(),
                event_type,
            }
        })
    }

    /// Publishes what waits for `key`, a delivery at a time, until nothing does.
    async fn flush(
        bus: RealtimeBus,
        batcher: Arc<ModelEventBatcher>,
        flushing: Arc<Mutex<HashSet<BatchKey>>>,
        key: BatchKey,
    ) {
        loop {
            // Taken with the key held: an event queued after the queue is found empty starts
            // a flush of its own.
            let batch = {
                let mut keys = flushing.lock();
                let batch = batcher.drain_next(&key);
                if batch.is_empty() {
                    keys.remove(&key);
                }
                batch
            };
            if batch.is_empty() {
                return;
            }
            let message = ClusterMessage::ModelEvents {
                origin: bus.node_id().to_string(),
                tenant_id: key.tenant_id.clone(),
                model_name: key.model_name.clone(),
                event_type: key.event_type,
                model_ids: batch,
            };
            // A delivery the bus cannot take is lost, as Node's is: pages read again when
            // they next load.
            let _ = bus.publish_cluster(&message).await;
        }
    }
}

#[async_trait]
impl RealtimeEventEmitter for RealtimeModelEventEmitter {
    async fn emit_realtime(&self, event: RealtimeEvent) {
        let Some(key) = Self::key_of(&event) else {
            return;
        };
        // More than are let wait: dropped, as Node drops them.
        if !self.batcher.enqueue(key.clone(), event.record_id) {
            return;
        }
        if self.flushing.lock().insert(key.clone()) {
            tokio::spawn(Self::flush(
                self.bus.clone(),
                self.batcher.clone(),
                self.flushing.clone(),
                key,
            ));
        }
    }
}
