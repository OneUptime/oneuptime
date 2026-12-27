//! Lifecycle hooks (`PgHooks`) and Audit, Workflow, and Realtime event emitters.

use super::{PgRow, WorkflowChange};
use crate::job_with_record::JobWithRecord;
use crate::metadata::find_column;
use crate::props::{DatabaseRequestType, DbError, InteractionProps, WorkflowRunAsAudit};
use crate::session_audit::{SessionAuditEvent, SignInFailureAuditEvent};
use async_trait::async_trait;
use ou_cache::PubSubBackend;
use ou_schema_ir::PgTableDescriptor;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

// ============================================================================
// 5. Async PgHooks & Audit / Workflow / Realtime Emitters
// ============================================================================

/// Async lifecycle hook interface invoked around CRUD operations unless `props.ignore_hooks`.
#[async_trait]
pub trait PgHooks: Send + Sync {
    /// Runs before `create` (may mutate insert payload).
    async fn on_before_create(
        &self,
        _table: &'static PgTableDescriptor,
        data: PgRow,
        _props: &InteractionProps,
    ) -> Result<PgRow, DbError> {
        Ok(data)
    }

    /// Runs after `create` succeeds.
    async fn on_create_success(
        &self,
        _table: &'static PgTableDescriptor,
        record: PgRow,
        _props: &InteractionProps,
    ) -> Result<PgRow, DbError> {
        Ok(record)
    }

    /// Runs when `create` returns an error.
    async fn on_create_error(
        &self,
        _table: &'static PgTableDescriptor,
        _err: &DbError,
        _props: &InteractionProps,
    ) {
    }

    /// Runs before `find_by` (may narrow query).
    async fn on_before_find(
        &self,
        _table: &'static PgTableDescriptor,
        query: Map<String, Value>,
        _props: &InteractionProps,
    ) -> Result<Map<String, Value>, DbError> {
        Ok(query)
    }

    /// Runs after `find_by` succeeds.
    async fn on_find_success(
        &self,
        _table: &'static PgTableDescriptor,
        rows: Vec<PgRow>,
        _props: &InteractionProps,
    ) -> Result<Vec<PgRow>, DbError> {
        Ok(rows)
    }

    /// Runs when `find_by` returns an error.
    async fn on_find_error(
        &self,
        _table: &'static PgTableDescriptor,
        _err: &DbError,
        _props: &InteractionProps,
    ) {
    }

    /// Runs before `update` (may mutate patch).
    async fn on_before_update(
        &self,
        _table: &'static PgTableDescriptor,
        data: PgRow,
        _props: &InteractionProps,
    ) -> Result<PgRow, DbError> {
        Ok(data)
    }

    /// Runs after `update` succeeds.
    async fn on_update_success(
        &self,
        _table: &'static PgTableDescriptor,
        _id: Uuid,
        _affected: u64,
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Runs when `update` returns an error.
    async fn on_update_error(
        &self,
        _table: &'static PgTableDescriptor,
        _err: &DbError,
        _props: &InteractionProps,
    ) {
    }

    /// Runs before `delete`.
    async fn on_before_delete(
        &self,
        _table: &'static PgTableDescriptor,
        _id: Uuid,
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Runs after `delete` succeeds.
    async fn on_delete_success(
        &self,
        _table: &'static PgTableDescriptor,
        _id: Uuid,
        _affected: u64,
        _props: &InteractionProps,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Runs when `delete` returns an error.
    async fn on_delete_error(
        &self,
        _table: &'static PgTableDescriptor,
        _err: &DbError,
        _props: &InteractionProps,
    ) {
    }
}

/// No-op default hook implementation.
#[derive(Debug, Default)]
pub struct NoopPgHooks;

impl PgHooks for NoopPgHooks {}

/// Structured audit event emitted for `@EnableAuditLog` models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEvent {
    /// Model table name.
    pub table_name: String,
    /// CRUD operation (`create`, `update`, `delete`).
    pub operation: String,
    /// Affected record ID.
    pub record_id: String,
    /// Tenant/project UUID, if any.
    pub tenant_id: Option<String>,
    /// Acting user ID, if any.
    pub user_id: Option<String>,
    /// What kind of caller made it, as a record names it: `User`, `ApiKey`, `McpClient`,
    /// `Workflow`, `MasterAdmin`, `System`, or `Public` for no one OneUptime can name. An audit
    /// log's entry holds [`Self::user_type`].
    pub actor_type: String,
    /// The API key's, the workflow's or the MCP client's connection's ID, else the person's own.
    pub actor_id: Option<String>,
    /// API key name, if used.
    pub api_key_name: Option<String>,
    /// MCP client name, if used.
    pub mcp_client_name: Option<String>,
    /// Workflow name, if used.
    pub workflow_name: Option<String>,
    /// What that workflow ran as, and with whose permissions (#9766): only beside a workflow.
    pub workflow_run_as_audit: Option<WorkflowRunAsAudit>,
}

impl AuditEvent {
    /// The event of a write of the record `record_id` of `table`, made by `props`.
    pub(super) fn of_write(
        table: &PgTableDescriptor,
        op: DatabaseRequestType,
        record_id: &str,
        tenant_id: Option<String>,
        props: &InteractionProps,
    ) -> Self {
        Self::made_by(props, table.table_name, op.verb(), record_id, tenant_id)
    }

    /// The event of an `operation` (`create`, `update`, `delete`) on the record `record_id` of the
    /// table `table_name`, made by `props`: who it was, and the API key, MCP client or workflow
    /// they came through, by name.
    pub fn made_by(
        props: &InteractionProps,
        table_name: &str,
        operation: &str,
        record_id: &str,
        tenant_id: Option<String>,
    ) -> Self {
        let (actor_type, actor_id) = props.actor_attribution();
        Self {
            table_name: table_name.to_string(),
            operation: operation.to_string(),
            record_id: record_id.to_string(),
            tenant_id,
            user_id: props.user_id.clone(),
            actor_type: actor_type.to_string(),
            actor_id,
            api_key_name: props.api_key_name.clone(),
            mcp_client_name: props.mcp_client_name.clone(),
            workflow_name: props.workflow_name.clone(),
            // Only on a workflow's entry: it rides beside the workflow's id.
            workflow_run_as_audit: props
                .workflow_id
                .as_ref()
                .and(props.workflow_run_as_audit.clone()),
        }
    }

    /// Who made it, as an audit log's entry says it (Node's `UserType`): `API` for an API key, and
    /// `User` for the person an MCP client acted for.
    pub fn user_type(&self) -> &str {
        match self.actor_type.as_str() {
            "ApiKey" => "API",
            "McpClient" => "User",
            other => other,
        }
    }

    /// The API key that made it, if one did.
    pub fn api_key_id(&self) -> Option<&str> {
        self.id_of_a("ApiKey")
    }

    /// The connection of the MCP client that made it, if one did.
    pub fn mcp_oauth_grant_id(&self) -> Option<&str> {
        self.id_of_a("McpClient")
    }

    /// The workflow that made it, if one did.
    pub fn workflow_id(&self) -> Option<&str> {
        self.id_of_a("Workflow")
    }

    fn id_of_a(&self, kind: &str) -> Option<&str> {
        self.actor_id.as_deref().filter(|_| self.actor_type == kind)
    }
}

/// One person's saved sign-in settings cleared, as the audit log records it
/// (`SignInSettingsClearedAuditEvent`).
#[derive(Debug, Clone, PartialEq)]
pub struct SignInSettingsClearedAudit {
    /// Whose settings were cleared.
    pub user_id: Uuid,
    /// Who cleared them: a master admin, or an owner of every project of theirs. None where the
    /// server's operator let them back in, with nobody signed in.
    pub cleared_by_user_id: Option<Uuid>,
    /// What was removed, as an entry's `changes`: each with its `field`, `oldValue` and
    /// `newValue`, never a secret.
    pub changes: Vec<Value>,
}

/// Async audit log emitter trait.
#[async_trait]
pub trait AuditEmitter: Send + Sync {
    /// Records an audit event.
    async fn emit_audit(&self, event: AuditEvent);

    /// Records what happened to people's sessions (Node's `AuditLogService.recordSessionEvents`
    /// and `recordStatusPageSessionEvents`): nothing for an emitter that keeps no audit log.
    /// Never fails: an entry that cannot be written is logged, and the sign-in or the sign-out
    /// goes on.
    async fn record_session_events(&self, events: Vec<SessionAuditEvent>) {
        let _ = events;
    }

    /// Records each of these people's sign-in settings cleared in every project they are a
    /// member of, as an Update of them by whoever cleared it
    /// (`AuditLogService.recordSignInSettingsCleared`). Nowhere, unless an edition with an audit
    /// log says where.
    async fn record_sign_in_settings_cleared(&self, _events: &[SignInSettingsClearedAudit]) {}

    /// Records failed sign-ins to existing accounts in every project each account's person is a
    /// member of (`AuditLogService.recordSignInFailures`, issue #6788). Nowhere, unless an
    /// edition with an audit log says where. Never fails: an entry that cannot be written is
    /// logged.
    async fn record_sign_in_failures(&self, _events: Vec<SignInFailureAuditEvent>) {}

    /// Records a Create and the lists the new record was made with (Node's
    /// `AuditLogService.recordCreate`), in the shape of a list in [`AuditUpdate::before`]: its row,
    /// which the emitter reads itself, holds none of them. A list of nothing is left out, and so
    /// is one nobody may read. Never fails: an entry that cannot be written is logged. An emitter
    /// that keeps no columns records the event alone.
    async fn record_create(&self, event: AuditEvent, lists: Map<String, Value>) {
        let _ = lists;
        self.emit_audit(event).await;
    }

    /// Records an Update and what it changed (Node's `AuditLogService.recordUpdate`): each column
    /// `after` holds, from its value in `before` to its value in `after`. Told of every row an
    /// update of the service changes, and of a write OneUptime made for a person round the
    /// database's hooks - a merge of exceptions, written with raw SQL - once it has committed.
    /// The `include_columns` are recorded even where the model's audit configuration leaves them
    /// out because only OneUptime writes them; every other column of the model stays as it is
    /// configured. Never fails: an entry that cannot be written is logged. An emitter that keeps
    /// no columns records the event alone.
    async fn record_update(&self, update: AuditUpdate) {
        self.emit_audit(update.event).await;
    }

    /// Records a Delete and what the record held (Node's `AuditLogService.recordDelete`), which
    /// nothing can read any more: its entry is named by `before`, tells each value it held, and is
    /// filed under the record it belonged to. `before` is the whole row as it was read before the
    /// `DELETE`, in the shape of [`AuditUpdate::before`]: every column, and every relation as the
    /// records it named. A relation nobody may read is left out. Told once the `DELETE` has run.
    /// Never fails: an entry that cannot be written is logged. An emitter that keeps no columns
    /// records the event alone.
    async fn record_delete(&self, event: AuditEvent, before: Map<String, Value>) {
        let _ = before;
        self.emit_audit(event).await;
    }

    /// Whether an entry is kept of the change `event` tells of. Asked before the change is
    /// written, so that its entry is worked out ahead ([`Self::owed_entry`]) only where there is to
    /// be one. No, for an emitter that queues nothing.
    async fn keeps_entry_of(&self, _event: &AuditEvent) -> bool {
        false
    }

    /// The job that stores the entry of `change`, which is about to be written. It is queued in the
    /// transaction that writes the change, so that no record is changed without its entry, and
    /// waits a little for what the change comes to ([`Self::record`]). `row` is the record a Create
    /// is about to write.
    async fn owed_entry(
        &self,
        _change: &ToldChange,
        _row: Option<&Map<String, Value>>,
    ) -> Option<JobWithRecord> {
        None
    }

    /// Records `change`, which is written: by `owed`, where that job was queued with it
    /// ([`Self::owed_entry`]). Never fails: an entry that cannot be written is logged, and the job
    /// then stores the one it was queued with.
    async fn record(&self, change: ToldChange, _owed: Option<JobWithRecord>) {
        change.tell(self).await;
    }
}

/// A change of a record, as the audit log is told of it.
#[derive(Debug, Clone, PartialEq)]
pub enum ToldChange {
    /// A Create, and the lists the record is made with ([`AuditEmitter::record_create`]).
    Create(AuditEvent, Map<String, Value>),
    /// An Update, and the columns it changes ([`AuditEmitter::record_update`]).
    Update(AuditUpdate),
    /// A Delete, and what the record held ([`AuditEmitter::record_delete`]).
    Delete(AuditEvent, Map<String, Value>),
    /// A change of which no more is known than that it is made ([`AuditEmitter::emit_audit`]).
    Made(AuditEvent),
}

impl ToldChange {
    /// The record, who changes it, and how.
    pub fn event(&self) -> &AuditEvent {
        match self {
            Self::Create(event, _) | Self::Delete(event, _) | Self::Made(event) => event,
            Self::Update(update) => &update.event,
        }
    }

    /// Tells `emitter` of a change that no job was queued with.
    pub async fn tell<E: AuditEmitter + ?Sized>(self, emitter: &E) {
        match self {
            Self::Create(event, lists) => emitter.record_create(event, lists).await,
            Self::Update(update) => emitter.record_update(update).await,
            Self::Delete(event, before) => emitter.record_delete(event, before).await,
            Self::Made(event) => emitter.emit_audit(event).await,
        }
    }
}

/// An Update, as [`AuditEmitter::record_update`] records it (Node's `recordUpdate` data).
#[derive(Debug, Clone, PartialEq)]
pub struct AuditUpdate {
    /// The record, who changed it, and how.
    pub event: AuditEvent,
    /// The columns it changed, as they were. A list is the records it held, and a reference
    /// written by its relation the one it named, each as `{"_id": ..., "name": ...}`. A secret is
    /// here as it is kept or in the clear: the emitter records that it changed, never its value.
    pub before: Map<String, Value>,
    /// The same columns, as they are now.
    pub after: Map<String, Value>,
    /// The columns recorded even where the model's audit configuration leaves them out
    /// (`includeColumns`).
    pub include_columns: Vec<String>,
}

/// In-memory audit emitter useful for unit/integration tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct RecordingAuditEmitter {
    events: Mutex<Vec<AuditEvent>>,
    session_events: Mutex<Vec<SessionAuditEvent>>,
    sign_in_failures: Mutex<Vec<SignInFailureAuditEvent>>,
    creates: Mutex<Vec<(AuditEvent, Map<String, Value>)>>,
    updates: Mutex<Vec<AuditUpdate>>,
    deletes: Mutex<Vec<(AuditEvent, Map<String, Value>)>>,
}

#[cfg(any(test, feature = "testkit"))]
impl RecordingAuditEmitter {
    /// Returns a snapshot of all recorded audit events.
    pub fn events(&self) -> Vec<AuditEvent> {
        self.events.lock().clone()
    }

    /// Returns a snapshot of every session event recorded.
    pub fn session_events(&self) -> Vec<SessionAuditEvent> {
        self.session_events.lock().clone()
    }

    /// Returns a snapshot of every failed sign-in recorded.
    pub fn sign_in_failures(&self) -> Vec<SignInFailureAuditEvent> {
        self.sign_in_failures.lock().clone()
    }

    /// Returns a snapshot of every Create recorded with the lists of its record. Its event is
    /// among [`Self::events`] too.
    pub fn creates(&self) -> Vec<(AuditEvent, Map<String, Value>)> {
        self.creates.lock().clone()
    }

    /// Returns a snapshot of every Update recorded with its columns.
    pub fn updates(&self) -> Vec<AuditUpdate> {
        self.updates.lock().clone()
    }

    /// Returns a snapshot of every Delete recorded with the row it deleted. Its event is among
    /// [`Self::events`] too, beside the deletes recorded without their row.
    pub fn deletes(&self) -> Vec<(AuditEvent, Map<String, Value>)> {
        self.deletes.lock().clone()
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl AuditEmitter for RecordingAuditEmitter {
    async fn emit_audit(&self, event: AuditEvent) {
        self.events.lock().push(event);
    }

    async fn record_session_events(&self, events: Vec<SessionAuditEvent>) {
        self.session_events.lock().extend(events);
    }

    async fn record_sign_in_failures(&self, events: Vec<SignInFailureAuditEvent>) {
        self.sign_in_failures.lock().extend(events);
    }

    async fn record_create(&self, event: AuditEvent, lists: Map<String, Value>) {
        self.events.lock().push(event.clone());
        self.creates.lock().push((event, lists));
    }

    async fn record_update(&self, update: AuditUpdate) {
        self.updates.lock().push(update);
    }

    async fn record_delete(&self, event: AuditEvent, before: Map<String, Value>) {
        self.events.lock().push(event.clone());
        self.deletes.lock().push((event, before));
    }
}

/// Workflow trigger event emitted on create/update/delete when model enables workflows
/// and the record passes the private-record fail-closed guard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowTriggerEvent {
    /// Model table name.
    pub table_name: String,
    /// Trigger kind (`on-create`, `on-update`, `on-delete`).
    pub trigger: String,
    /// Affected record ID.
    pub record_id: String,
    /// Tenant/project UUID, if any.
    pub tenant_id: Option<String>,
    /// Snapshot of record payload (on `on-update`, only the changed columns with stored values).
    pub data: PgRow,
    /// `true` when this `on-update` happened while the record's own create was still running
    /// (`RecordsBeingCreated`), so `-on-create-or-update` triggers skip it.
    #[serde(default)]
    pub is_part_of_create: bool,
    /// `true` when this bookkeeping update should reach only workflows that explicitly watch
    /// a column it changed (`HEARD_ONLY_WHERE_WATCHED_KEY`).
    #[serde(default)]
    pub heard_only_where_watched: bool,
    /// Names of `customFields` keys whose stored values changed during this update, when
    /// `customFields` changed (`UPDATED_CUSTOM_FIELDS_KEY`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_custom_fields: Option<Vec<String>>,
}

impl WorkflowTriggerEvent {
    /// The event of a write of the record `record_id` of `table`, in `tenant_id`, that tells
    /// `data` of it.
    pub(super) fn of_write(
        table: &PgTableDescriptor,
        op: DatabaseRequestType,
        record_id: &str,
        tenant_id: Option<String>,
        data: PgRow,
    ) -> Self {
        Self {
            table_name: table.table_name.to_string(),
            trigger: format!("on-{}", op.verb()),
            record_id: record_id.to_string(),
            tenant_id,
            data,
            is_part_of_create: false,
            heard_only_where_watched: false,
            updated_custom_fields: None,
        }
    }
}

/// Process-wide tracker of records whose create is still in progress (from INSERT until after
/// `on-create` workflow emission), matching Node's `RecordsBeingCreated.ts`.
fn records_being_created() -> &'static Mutex<HashMap<String, usize>> {
    static CREATING: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    CREATING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn creating_record_key(table_name: &str, record_id: &str) -> String {
    format!("{table_name}:{}", record_id.to_ascii_lowercase())
}

pub(super) fn is_record_being_created(table_name: &str, record_id: &str) -> bool {
    records_being_created()
        .lock()
        .contains_key(&creating_record_key(table_name, record_id))
}

pub(super) struct CreateInProgressGuard {
    key: String,
}

impl CreateInProgressGuard {
    pub(super) fn start(table_name: &str, record_id: &str) -> Self {
        let key = creating_record_key(table_name, record_id);
        let mut guard = records_being_created().lock();
        *guard.entry(key.clone()).or_insert(0) += 1;
        Self { key }
    }
}

impl Drop for CreateInProgressGuard {
    fn drop(&mut self) {
        let mut guard = records_being_created().lock();
        if let Some(count) = guard.get_mut(&self.key) {
            if *count <= 1 {
                guard.remove(&self.key);
            } else {
                *count -= 1;
            }
        }
    }
}

/// Async workflow trigger emitter trait.
#[async_trait]
pub trait WorkflowTriggerEmitter: Send + Sync {
    /// Starts the workflows that wait for `event`. The write it tells of is done, and nobody asks
    /// again: what cannot be started for now, the emitter starts later.
    async fn emit_workflow(&self, event: WorkflowTriggerEvent);

    /// Starts the workflows that wait for `change`, each once, however often it is asked to:
    /// whoever makes the write asks, and so does the job that was queued with it, or whoever goes
    /// on with a create ([`super::PgService::finish_create`]).
    ///
    /// # Errors
    ///
    /// When the workflows cannot be read, or one of them cannot be started, for now.
    async fn emit_change(&self, change: &WorkflowChange) -> Result<(), DbError> {
        self.emit_workflow(change.event.clone()).await;
        Ok(())
    }

    /// Whether a workflow waits for `event`, a write that is still to be made: an update names
    /// each column it may change, without what it writes there. True when that cannot be told for
    /// now.
    async fn is_awaited(&self, _event: &WorkflowTriggerEvent) -> bool {
        true
    }
}

/// In-memory workflow trigger emitter for tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct RecordingWorkflowEmitter {
    events: Mutex<Vec<WorkflowTriggerEvent>>,
}

#[cfg(any(test, feature = "testkit"))]
impl RecordingWorkflowEmitter {
    /// Returns a snapshot of all emitted workflow events.
    pub fn events(&self) -> Vec<WorkflowTriggerEvent> {
        self.events.lock().clone()
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl WorkflowTriggerEmitter for RecordingWorkflowEmitter {
    async fn emit_workflow(&self, event: WorkflowTriggerEvent) {
        self.events.lock().push(event);
    }
}

/// Fail-closed privacy helper for callers that only hold an in-memory row snapshot: returns
/// `true` ONLY when `table` has no `isPrivate` column or `row.isPrivate` is explicitly `false`.
///
/// `PgService` reports every workflow-enabled create, update, and soft-delete event directly to
/// its configured [`WorkflowTriggerEmitter`] (such as `PgWorkflowTriggerEmitter`), which decides
/// privacy fail-closed from PostgreSQL so updates and soft deletes of public incidents, alerts,
/// and episodes start their workflows as on Node (#14145).
pub fn can_emit_workflow_for_record(table: &PgTableDescriptor, row: &PgRow) -> bool {
    if find_column(table, "isPrivate").is_none() {
        return true;
    }
    matches!(row.get("isPrivate"), Some(Value::Bool(false)))
}

/// Realtime pub/sub event published over `ou-cache::PubSubBackend`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RealtimeEvent {
    /// Model table name.
    pub table_name: String,
    /// Event kind (`create`, `update`, `delete`).
    pub event_type: String,
    /// Affected record ID.
    pub record_id: String,
    /// Tenant/project UUID, if any.
    pub tenant_id: Option<String>,
}

/// What a realtime emitter decided, before a write ran, about who may hear of it (Node's
/// `Realtime.snapshotReadAccess`): opaque to `PgService`, which hands it back with the write's
/// events. The emitter downcasts it to its own type.
pub type RealtimeWriteDecision = Arc<dyn std::any::Any + Send + Sync>;

/// Async realtime event emitter trait.
#[async_trait]
pub trait RealtimeEventEmitter: Send + Sync {
    /// Publishes a realtime model change event.
    async fn emit_realtime(&self, event: RealtimeEvent);

    /// Node's `getRealtimeAccessBeforeDelete`: asked by a delete that tells open pages of it
    /// (`delete_by`, not `hard_delete_by`) before its `DELETE`, while a read can still find
    /// `rows` - the rows it is about to delete, each with its `_id` and its tenant column - with
    /// the caller's `props`. What it decides comes back with each of the delete's events
    /// (`emit_realtime_delete`). The delete waits for it: an emitter bounds it itself, as Node's
    /// `BEFORE_WRITE_DECISION_TIMEOUT_IN_MS` does. By default nothing is decided.
    async fn decide_before_delete(
        &self,
        table: &'static PgTableDescriptor,
        rows: &[PgRow],
        props: &InteractionProps,
    ) -> Option<RealtimeWriteDecision> {
        let _ = (table, rows, props);
        None
    }

    /// A delete's event, one per row it deleted, once the `DELETE` has run, with what
    /// `decide_before_delete` decided for the delete (the same for each of its rows). Not called
    /// when the `DELETE` fails. By default it is told as any other event (`emit_realtime`).
    async fn emit_realtime_delete(
        &self,
        event: RealtimeEvent,
        decision: Option<RealtimeWriteDecision>,
    ) {
        let _ = decision;
        self.emit_realtime(event).await;
    }

    /// Node's `getRealtimeAccessBeforeUpdate`: asked by an update before its `UPDATE`, with the
    /// rows it is about to change by project (`ids_by_tenant`) and the columns it writes
    /// (`written`). An emitter that tells the update decides who among
    /// the pages listening could read the rows before it - when the write names a column some
    /// read of the table may be narrowed by ([`crate::read_narrowing`]), as it may then take a
    /// row away from someone. What it decides comes back with each of the update's events
    /// (`emit_realtime_update`). The update waits for it: an emitter bounds it itself, as Node's
    /// `BEFORE_WRITE_DECISION_TIMEOUT_IN_MS` does. By default nothing is decided.
    async fn decide_before_update(
        &self,
        table: &'static PgTableDescriptor,
        ids_by_tenant: &[(String, Vec<String>)],
        written: &[String],
    ) -> Option<RealtimeWriteDecision> {
        let _ = (table, ids_by_tenant, written);
        None
    }

    /// An update's event, one per row it changed, with what `decide_before_update` decided for
    /// the update. By default it is told as any other event (`emit_realtime`).
    async fn emit_realtime_update(
        &self,
        event: RealtimeEvent,
        decision: Option<RealtimeWriteDecision>,
    ) {
        let _ = decision;
        self.emit_realtime(event).await;
    }
}

/// `ou-cache::PubSubBackend`-backed realtime event emitter.
pub struct PubSubRealtimeEmitter {
    pubsub: Arc<dyn PubSubBackend>,
}

impl std::fmt::Debug for PubSubRealtimeEmitter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PubSubRealtimeEmitter").finish()
    }
}

impl PubSubRealtimeEmitter {
    /// Creates a new `PubSubRealtimeEmitter` using any `ou-cache::PubSubBackend`.
    pub fn new(pubsub: Arc<dyn PubSubBackend>) -> Self {
        Self { pubsub }
    }

    /// Computes the canonical pub/sub channel name for a realtime event.
    pub fn channel_for(tenant_id: Option<&str>, table_name: &str) -> String {
        match tenant_id {
            Some(tid) => format!("realtime:{tid}:{table_name}"),
            None => format!("realtime:global:{table_name}"),
        }
    }
}

#[async_trait]
impl RealtimeEventEmitter for PubSubRealtimeEmitter {
    async fn emit_realtime(&self, event: RealtimeEvent) {
        let channel = Self::channel_for(event.tenant_id.as_deref(), &event.table_name);
        if let Ok(payload) = serde_json::to_string(&event) {
            let _ = self.pubsub.publish(&channel, payload).await;
        }
    }
}

/// In-memory realtime emitter for tests: keeps every event it is told.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct RecordingRealtimeEmitter {
    events: Mutex<Vec<RealtimeEvent>>,
}

#[cfg(any(test, feature = "testkit"))]
impl RecordingRealtimeEmitter {
    /// Returns a snapshot of all recorded realtime events.
    pub fn events(&self) -> Vec<RealtimeEvent> {
        self.events.lock().clone()
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl RealtimeEventEmitter for RecordingRealtimeEmitter {
    async fn emit_realtime(&self, event: RealtimeEvent) {
        self.events.lock().push(event);
    }
}

/// What a write tells beyond its own table, as Node's `DatabaseService` tells it after a
/// create, an update or a delete: the audit log, the workflows listening for it, and the pages
/// open on the record. A server takes them from its database layer, so that a route that
/// writes without going through [`PgService`] tells the same ones.
#[derive(Clone)]
pub struct ModelEventEmitters {
    /// The audit log: the Enterprise Edition's recorder; `None` in the Community Edition,
    /// which keeps no audit log.
    pub audit: Option<Arc<dyn AuditEmitter>>,
    /// The workflows listening for the write.
    pub workflow: Arc<dyn WorkflowTriggerEmitter>,
    /// The pages open on the record: the realtime bus.
    pub realtime: Arc<dyn RealtimeEventEmitter>,
}

impl std::fmt::Debug for ModelEventEmitters {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelEventEmitters")
            .field("has_audit", &self.audit.is_some())
            .finish_non_exhaustive()
    }
}

#[cfg(any(test, feature = "testing"))]
impl ModelEventEmitters {
    /// Emitters that keep what they are told, for a test that does not read it back: a test
    /// that does builds its own from [`RecordingAuditEmitter`], [`RecordingWorkflowEmitter`]
    /// and [`RecordingRealtimeEmitter`].
    pub fn recording() -> Self {
        Self {
            audit: Some(Arc::new(RecordingAuditEmitter::default())),
            workflow: Arc::new(RecordingWorkflowEmitter::default()),
            realtime: Arc::new(RecordingRealtimeEmitter::default()),
        }
    }
}
