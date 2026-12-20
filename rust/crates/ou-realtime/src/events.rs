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
//!
//! WHO COULD READ THE RECORDS BEFORE A WRITE (Node's `Realtime.snapshotReadAccess`, #15590). An
//! update may take a record away from someone who could read it a moment before - an incident
//! made private, a label or an owner taken off - and once a record is deleted no read finds it.
//! Their open pages are told too, so they drop what they may no longer read. Before such a
//! write, the emitter asks every server ([`ClusterMessage::ReadersBefore`]); each works out who
//! among its own pages may read the records then, keeps it for the write's events, and answers.
//! The write waits for every server's answer - the cluster channel says how many it reached - or
//! [`BEFORE_WRITE_DECISION_TIMEOUT`], as Node's did, and its events carry the question: each
//! server tells those who could read the records before as well as those who may read them now.
//! An update that writes no column any read of the table is narrowed by
//! ([`ou_db_pg::read_narrowing`]) asks nobody. Node's server found the pages listening on the
//! other servers and decided for them itself; here each server decides for its own pages, as it
//! does when it tells them of a change.

use crate::bus::{BatchKey, ClusterMessage, ModelEventBatcher, RealtimeBus};
use crate::rooms::ModelEventType;
use async_trait::async_trait;
use ou_db_pg::read_narrowing::write_may_change_anyones_read;
use ou_db_pg::{
    find_table, InteractionProps, PgRow, RealtimeEvent, RealtimeEventEmitter, RealtimeWriteDecision,
};
use ou_runtime::app_metrics::realtime::{
    count_before_write_decisions_skipped, record_before_write_decision, BeforeWriteOutcome,
};
use ou_schema_ir::PgTableDescriptor;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, OnceCell};
use uuid::Uuid;

/// The longest a write waits to learn who could read its records before it (Node's
/// `BEFORE_WRITE_DECISION_TIMEOUT_IN_MS`): past it, the write goes ahead with the servers'
/// answers that came, so a write never waits long on live updates.
pub const BEFORE_WRITE_DECISION_TIMEOUT: Duration = Duration::from_millis(2000);

/// What the servers were asked before a write, by project: the question each project's events
/// carry ([`ClusterMessage::ReadersBefore`]). Only the projects where someone could read the
/// records are here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadersBeforeWrite {
    /// The question's id, by lowercased project id.
    pub by_tenant: HashMap<String, String>,
}

/// The writes waiting for the servers' answers to their questions, by question: where each
/// answer, whether anyone could read the records, goes.
type Waiting = Arc<Mutex<HashMap<String, mpsc::UnboundedSender<bool>>>>;

/// A write's question, waiting for its answers until it is dropped, however its asking ends.
struct Asking {
    waiting: Waiting,
    request_id: String,
}

impl Asking {
    /// Waits for the answers to `request_id`, each sent to `asker`.
    fn start(waiting: &Waiting, request_id: &str, asker: mpsc::UnboundedSender<bool>) -> Self {
        waiting.lock().insert(request_id.to_string(), asker);
        Self {
            waiting: Arc::clone(waiting),
            request_id: request_id.to_string(),
        }
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        self.waiting.lock().remove(&self.request_id);
    }
}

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

/// The analytics (ClickHouse) models that tell their writes, by table, as Node's analytics
/// models declare it (`enableRealtimeEventsOn`); a model not here tells none.
pub const ANALYTICS_REALTIME_EVENT_MODELS: &[(&str, RealtimeEventsOn)] =
    &[("ExceptionItemV3", CREATE)];

/// The writes `table_name` tells, if it tells any (checking both PostgreSQL and analytics models).
pub fn realtime_events_on(table_name: &str) -> Option<RealtimeEventsOn> {
    REALTIME_EVENT_MODELS
        .iter()
        .chain(ANALYTICS_REALTIME_EVENT_MODELS.iter())
        .find(|(name, _)| *name == table_name)
        .map(|(_, on)| *on)
}

/// Whether a write of `event_type` to `table_name` is told (`onTriggerRealtime`): the model
/// tells that kind, and an update on a PostgreSQL model only where the model's update workflow
/// trigger is on too, as `_updateBy` tells its updates alongside it (`sendsRealtimeUpdateEvents`).
pub fn sends_realtime_event(table_name: &str, event_type: ModelEventType) -> bool {
    realtime_events_on(table_name).is_some_and(|on| match event_type {
        ModelEventType::Create => on.create,
        ModelEventType::Update => {
            on.update
                && (find_table(table_name).is_some_and(|table| table.workflow_update)
                    || ANALYTICS_REALTIME_EVENT_MODELS
                        .iter()
                        .any(|(name, _)| *name == table_name))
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
    /// The writes waiting for the servers' answers, by question.
    waiting: Waiting,
    /// The servers' answers, heard from the first question on.
    answers: OnceCell<()>,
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
            waiting: Arc::new(Mutex::new(HashMap::new())),
            answers: OnceCell::new(),
        }
    }

    /// Hears the servers' answers to this emitter's questions, from the first question on.
    async fn hear_answers(&self) -> bool {
        self.answers
            .get_or_try_init(|| async {
                let mut answers = self.bus.subscribe_readers_before_answers().await?;
                let waiting = Arc::clone(&self.waiting);
                tokio::spawn(async move {
                    while let Some(answer) = answers.recv().await {
                        // A question given up meanwhile is answered no more.
                        if let Some(asker) = waiting.lock().get(&answer.request_id) {
                            let _ = asker.send(answer.anyone);
                        }
                    }
                });
                Ok::<(), ou_cache::CacheError>(())
            })
            .await
            .is_ok()
    }

    /// Asks every server who among its pages could read `model_ids` of `model_name` in
    /// `tenant_id` now, before a write of `event_type` (Node's `snapshotReadAccess`): the
    /// question's id when someone could, with how the decision ended. The whole of it - hearing
    /// the answers, asking, and waiting for every server the question reached - takes at most
    /// [`BEFORE_WRITE_DECISION_TIMEOUT`], as Node's did, so a bus that hangs never holds a write
    /// up for longer: a server that does not answer in time is left out, and the answers that
    /// came count.
    async fn ask_servers(
        &self,
        (tenant_id, model_name): (&str, &str),
        event_type: ModelEventType,
        model_ids: Vec<String>,
    ) -> (BeforeWriteOutcome, Option<String>) {
        let deadline = tokio::time::Instant::now() + BEFORE_WRITE_DECISION_TIMEOUT;
        match tokio::time::timeout_at(deadline, self.hear_answers()).await {
            Ok(true) => {}
            Ok(false) => return (BeforeWriteOutcome::Failed, None),
            Err(_) => return (BeforeWriteOutcome::TimedOut, None),
        }
        let request_id = Uuid::new_v4().to_string();
        let (asker, mut answers) = mpsc::unbounded_channel();
        // Answered no more once the asking ends, however it ends: a write given up meanwhile
        // (its request gone) leaves nothing waiting.
        let _asking = Asking::start(&self.waiting, &request_id, asker);
        let question = ClusterMessage::ReadersBefore {
            origin: self.bus.node_id().to_string(),
            request_id: request_id.clone(),
            tenant_id: tenant_id.to_string(),
            model_name: model_name.to_string(),
            event_type,
            model_ids,
        };
        let servers =
            match tokio::time::timeout_at(deadline, self.bus.publish_cluster_counted(&question))
                .await
            {
                Ok(Ok(servers)) => servers,
                Ok(Err(_)) => return (BeforeWriteOutcome::Failed, None),
                Err(_) => return (BeforeWriteOutcome::TimedOut, None),
            };
        let mut answered: u64 = 0;
        let mut anyone = false;
        // A backend that cannot say how many servers it reached is waited on until the
        // deadline.
        while servers.is_none_or(|servers| answered < servers) {
            match tokio::time::timeout_at(deadline, answers.recv()).await {
                Ok(Some(could_read)) => {
                    answered += 1;
                    anyone |= could_read;
                }
                Ok(None) | Err(_) => break,
            }
        }
        let everyone_answered = servers.is_some_and(|servers| answered >= servers);
        let outcome = if anyone {
            BeforeWriteOutcome::SomeoneCouldRead
        } else if everyone_answered {
            BeforeWriteOutcome::NobodyCouldRead
        } else {
            BeforeWriteOutcome::TimedOut
        };
        (outcome, anyone.then_some(request_id))
    }

    /// Who could read the records of `ids_by_tenant` before a write of `event_type` to
    /// `table`, every project at once, each decision recorded (`recordBeforeWriteDecision`).
    async fn decide(
        &self,
        table: &PgTableDescriptor,
        event_type: ModelEventType,
        ids_by_tenant: Vec<(String, Vec<String>)>,
    ) -> Option<RealtimeWriteDecision> {
        let asked = ids_by_tenant
            .into_iter()
            .map(|(tenant_id, ids)| async move {
                let started = Instant::now();
                let (outcome, request_id) = self
                    .ask_servers((&tenant_id, table.table_name), event_type, ids)
                    .await;
                record_before_write_decision(
                    table.table_name,
                    event_type.as_str(),
                    outcome,
                    started.elapsed(),
                );
                request_id.map(|request_id| (tenant_id, request_id))
            });
        let by_tenant: HashMap<String, String> = futures::future::join_all(asked)
            .await
            .into_iter()
            .flatten()
            .collect();
        (!by_tenant.is_empty())
            .then(|| Arc::new(ReadersBeforeWrite { by_tenant }) as RealtimeWriteDecision)
    }

    /// The question `decision` asked of `event`'s project, if someone could read its records.
    fn question_of(
        event: &RealtimeEvent,
        decision: Option<&RealtimeWriteDecision>,
    ) -> Option<String> {
        let tenant_id = event.tenant_id.as_deref()?.trim().to_ascii_lowercase();
        decision?
            .downcast_ref::<ReadersBeforeWrite>()?
            .by_tenant
            .get(&tenant_id)
            .cloned()
    }

    /// Tells an analytics (ClickHouse) row create event, carrying its optional owner resource ID
    /// (e.g. `serviceId` for `ExceptionItemV3`) so servers authorize delivery without querying ClickHouse.
    pub fn emit_analytics_create(
        &self,
        table_name: &str,
        tenant_id: &str,
        record_id: &str,
        owner_id: Option<&str>,
    ) {
        let tenant = tenant_id.trim().to_ascii_lowercase();
        let record = record_id.trim();
        if tenant.is_empty()
            || record.is_empty()
            || !sends_realtime_event(table_name, ModelEventType::Create)
        {
            return;
        }
        let key = BatchKey {
            tenant_id: tenant,
            model_name: table_name.to_string(),
            event_type: ModelEventType::Create,
            readers_before: None,
        };
        if !self.batcher.enqueue_with_owner(
            key.clone(),
            record.to_string(),
            owner_id.map(str::to_string),
        ) {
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

    /// Parses a newline-delimited JSON batch written to `table_name` in ClickHouse and emits
    /// create events for every row if `table_name` enables realtime create events (such as
    /// `ExceptionItemV3`). A no-op for tables that do not emit realtime events.
    pub fn emit_analytics_creates_from_ndjson(&self, table_name: &str, ndjson: &[u8]) {
        if !sends_realtime_event(table_name, ModelEventType::Create) || ndjson.is_empty() {
            return;
        }
        let Ok(text) = std::str::from_utf8(ndjson) else {
            return;
        };
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let Some(tenant_id) = map.get("projectId").and_then(Value::as_str) else {
                continue;
            };
            let Some(record_id) = map.get("_id").and_then(Value::as_str) else {
                continue;
            };
            let owner_id = analytics_owner_column(table_name)
                .and_then(|col| map.get(col))
                .and_then(Value::as_str);
            self.emit_analytics_create(table_name, tenant_id, record_id, owner_id);
        }
    }

    /// Tells `event`, with the question asked before its write, if any.
    fn tell(&self, event: RealtimeEvent, readers_before: Option<String>) {
        let Some(mut key) = Self::key_of(&event) else {
            return;
        };
        key.readers_before = readers_before;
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
                readers_before: None,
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
            let (batch, owner_ids) = {
                let mut keys = flushing.lock();
                let (batch, owner_ids) = batcher.drain_next_with_owners(&key);
                if batch.is_empty() {
                    keys.remove(&key);
                }
                (batch, owner_ids)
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
                owner_ids,
                readers_before: key.readers_before.clone(),
            };
            // A delivery the bus cannot take is lost, as Node's is: pages read again when
            // they next load.
            let _ = bus.publish_cluster(&message).await;
        }
    }
}

/// The owner resource column (`@OwnedThrough`) for an analytics table that emits realtime events.
fn analytics_owner_column(table_name: &str) -> Option<&'static str> {
    match table_name {
        "ExceptionItemV3" => Some("serviceId"),
        _ => None,
    }
}

#[async_trait]
impl RealtimeEventEmitter for RealtimeModelEventEmitter {
    async fn emit_realtime(&self, event: RealtimeEvent) {
        self.tell(event, None);
    }

    /// Node's `getRealtimeAccessBeforeDelete`: every delete that tells its pages asks, as no
    /// read finds a deleted record.
    async fn decide_before_delete(
        &self,
        table: &'static PgTableDescriptor,
        rows: &[PgRow],
        props: &InteractionProps,
    ) -> Option<RealtimeWriteDecision> {
        if !sends_realtime_event(table.table_name, ModelEventType::Delete) {
            return None;
        }
        // Each row's project: the caller's, or the one the row names.
        let mut ids_by_tenant: Vec<(String, Vec<String>)> = Vec::new();
        for row in rows {
            let tenant_id = props.normalized_tenant_id().or_else(|| {
                table
                    .tenant_column
                    .and_then(|column| row.get(column))
                    .and_then(Value::as_str)
                    .map(|tenant| tenant.trim().to_ascii_lowercase())
            });
            let (Some(tenant_id), Some(id)) = (tenant_id, row.get("_id").and_then(Value::as_str))
            else {
                continue;
            };
            match ids_by_tenant
                .iter_mut()
                .find(|(known, _)| *known == tenant_id)
            {
                Some((_, ids)) => ids.push(id.to_string()),
                None => ids_by_tenant.push((tenant_id, vec![id.to_string()])),
            }
        }
        self.decide(table, ModelEventType::Delete, ids_by_tenant)
            .await
    }

    async fn emit_realtime_delete(
        &self,
        event: RealtimeEvent,
        decision: Option<RealtimeWriteDecision>,
    ) {
        let readers_before = Self::question_of(&event, decision.as_ref());
        self.tell(event, readers_before);
    }

    /// Node's `getRealtimeAccessBeforeUpdate`: an update that tells its pages asks when it
    /// writes a column some read of the table may be narrowed by; one that does not asks
    /// nobody, and is counted (`recordBeforeWriteDecisionsSkipped`).
    async fn decide_before_update(
        &self,
        table: &'static PgTableDescriptor,
        ids_by_tenant: &[(String, Vec<String>)],
        written: &[String],
    ) -> Option<RealtimeWriteDecision> {
        if ids_by_tenant.is_empty()
            || !sends_realtime_event(table.table_name, ModelEventType::Update)
        {
            return None;
        }
        if !write_may_change_anyones_read(table, written) {
            count_before_write_decisions_skipped(
                table.table_name,
                ModelEventType::Update.as_str(),
                u64::try_from(ids_by_tenant.len()).unwrap_or(u64::MAX),
            );
            return None;
        }
        let ids_by_tenant = ids_by_tenant
            .iter()
            .map(|(tenant_id, ids)| (tenant_id.trim().to_ascii_lowercase(), ids.clone()))
            .collect();
        self.decide(table, ModelEventType::Update, ids_by_tenant)
            .await
    }

    async fn emit_realtime_update(
        &self,
        event: RealtimeEvent,
        decision: Option<RealtimeWriteDecision>,
    ) {
        let readers_before = Self::question_of(&event, decision.as_ref());
        self.tell(event, readers_before);
    }
}
