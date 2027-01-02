//! The workflows a record's write starts (#14088), as Node starts them: `DatabaseService`
//! hears a create, an update or a delete of a model whose `@EnableWorkflow` gives it the
//! trigger (`onTriggerWorkflow`), and the workflow service starts the project's workflows on
//! it (`OnTriggerBaseModel.initTrigger`). Here the two are one step, in the app that wrote the
//! record, with nothing posted between them.
//!
//! A write starts the enabled workflows of its project that are not archived and listen for
//! its event - `<model>-on-create`, `-on-update` or `-on-delete`, and the model's
//! `-on-create-or-update` for a create or an update when it has both - unless the record is a
//! private incident, alert or episode, or part of one, or that cannot be read
//! ([`crate::private_records`]). A public note that waits for approval starts none until it is
//! published. An update starts a workflow whose `listen-on` names fields
//! only when it wrote one of them. Each run is handed what Node hands it: `{ data: { _id,
//! miscData } }`, with `what-happened` for a create-or-update trigger, and an update's
//! `miscData.updatedFields`. It is queued as [`PgRunQueue`] queues it, on the queue the
//! runner reads. Nothing here fails the write.
//!
//! A write's runs are known by the write ([`WorkflowChange`]): the job that was queued with it,
//! or whoever goes on with a create, asks for the same ones again when its server stopped or
//! could not start them for a moment, and each starts once. Where nobody asks again, for a write
//! told of once it is done, such a job is queued as soon as the database takes one.
//!
//! Each update event reports only the columns whose stored values changed (including M2M
//! list changes and `updatedCustomFields`), carries `isPartOfCreate` (so `-on-create-or-update`
//! triggers skip updates made during the record's own create) and `heardOnlyWhereWatched`
//! (for bookkeeping updates that should reach only workflows watching a changed field).
//!
//! The run of a test page of an on-call policy starts none: it is no news about the project.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_base_api::wire_response::encode_row_for_wire;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::{
    find_table, DbError, StoredJson, WorkflowChange, WorkflowTriggerEmitter, WorkflowTriggerEvent,
    LAST_MODIFIED_COLUMNS,
};
use ou_runtime::requests::spawn;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::components::pascal_case_to_dashes;
use crate::private_records::{is_about_private_record, private_record_columns};
use crate::redaction::WORKFLOW_LOG_REDACTED_VALUE;
use crate::run_queue::{
    run_id_of, PgRunQueue, QueuedRun, RefusedValuesRoom, RunQueueError, RunRequest,
};
#[cfg(any(test, feature = "testkit"))]
use uuid::Uuid;

/// The runs of on-call policies, a test page's among them.
const ON_CALL_RUNS: &str = "OnCallDutyPolicyExecutionLog";

/// The records that a project can hold back until somebody approves them.
const PUBLIC_NOTE_TABLES: [&str; 3] = [
    "IncidentPublicNote",
    "IncidentEpisodePublicNote",
    "ScheduledMaintenancePublicNote",
];

/// The most workflows one event starts (`LIMIT_MAX`).
const MAX_LISTENING_WORKFLOWS: i64 = 10_000;

/// Maximum number of times the same workflow may appear in a record-triggered workflow chain
/// before a recursive trigger is stopped (#21709).
pub const MAX_RECORD_TRIGGER_SELF_DEPTH: usize = 5;

/// Maximum total hops in a record-triggered workflow chain before further record triggers are
/// stopped (#21709).
pub const MAX_RECORD_TRIGGER_CHAIN_DEPTH: usize = 20;

/// How long it is waited, each time, before the job of a write that the database did not take is
/// queued again.
const QUEUED_AGAIN_AFTER: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
];

/// A workflow listening for a record event.
#[derive(Debug, Clone, PartialEq)]
struct ListeningWorkflow {
    id: String,
    trigger_id: String,
    trigger_arguments: Map<String, Value>,
}

/// The [`WorkflowTriggerEmitter`] of the app's database layer: the workflows a record's write
/// starts, on Node's tables and the PostgreSQL job queue (see the module).
#[derive(Clone)]
pub struct PgWorkflowTriggerEmitter {
    pool: PgPool,
    runs: Arc<PgRunQueue>,
}

impl fmt::Debug for PgWorkflowTriggerEmitter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgWorkflowTriggerEmitter")
            .field("runs", &self.runs)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl WorkflowTriggerEmitter for PgWorkflowTriggerEmitter {
    async fn emit_workflow(&self, event: WorkflowTriggerEvent) {
        let change = WorkflowChange::new(event);
        if let Err(error) = self.emit_change(&change).await {
            tracing::warn!(
                table = %change.event.table_name,
                record_id = %change.event.record_id,
                trigger = %change.event.trigger,
                %error,
                "Could not start the workflows of a record's write just now: they start later"
            );
            self.start_later(change).await;
        }
    }

    async fn emit_change(&self, change: &WorkflowChange) -> Result<(), DbError> {
        let runs = self.start(change).await;
        let runs = runs.map_err(|error| DbError::Database(error.to_string()))?;
        let mut failures = runs.into_iter().filter_map(Result::err);
        match failures.find(|error| !error.is_refusal()) {
            Some(error) => Err(DbError::Database(error.to_string())),
            None => Ok(()),
        }
    }

    async fn is_awaited(&self, event: &WorkflowTriggerEvent) -> bool {
        self.awaits(event).await.unwrap_or_else(|error| {
            tracing::warn!(
                table = %event.table_name,
                record_id = %event.record_id,
                trigger = %event.trigger,
                %error,
                "Could not read whether a workflow waits for a write: it is written as if one did"
            );
            true
        })
    }
}

impl PgWorkflowTriggerEmitter {
    /// Starts the workflows of `pool` that writes listen for, queueing their runs on `runs`.
    pub fn new(pool: PgPool, runs: Arc<PgRunQueue>) -> Self {
        Self { pool, runs }
    }

    /// Starts the workflows `event` reaches, as those of a write of its own, and says what became
    /// of each run: a run that is not queued is logged, and the rest are queued all the same.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn start_runs(
        &self,
        event: &WorkflowTriggerEvent,
    ) -> Result<Vec<Result<QueuedRun, RunQueueError>>, sqlx::Error> {
        self.start(&WorkflowChange {
            id: Uuid::new_v4().to_string(),
            event: event.clone(),
        })
        .await
    }

    /// Starts the workflows `change` reaches, each once, however often it is asked to, and says
    /// what became of each run.
    async fn start(
        &self,
        change: &WorkflowChange,
    ) -> Result<Vec<Result<QueuedRun, RunQueueError>>, sqlx::Error> {
        let event = &change.event;
        let Some(table) = find_table(&event.table_name) else {
            return Ok(Vec::new());
        };
        let workflows = self.listeners_of(table, event).await?;
        if workflows.is_empty() || self.is_withheld(table, event).await? {
            return Ok(Vec::new());
        }
        let data = request_data(table, event);
        let mut room = RefusedValuesRoom::default();
        let mut runs = Vec::with_capacity(workflows.len());
        for workflow in workflows {
            if let Some(reason) = record_trigger_loop_refusal(&workflow.id, event) {
                tracing::warn!(
                    workflow_id = %workflow.id,
                    table = %event.table_name,
                    trigger = %event.trigger,
                    chain_depth = event.trigger_chain.len(),
                    "{reason}"
                );
                ou_db_pg::left_undone::tell(&reason);
                continue;
            }
            let mut return_values = Map::new();
            return_values.insert("data".into(), data.clone());
            if is_create_or_update(&workflow.trigger_id) {
                let what_happened = match event.trigger.as_str() {
                    "on-create" => "created",
                    _ => "updated",
                };
                return_values.insert("what-happened".into(), Value::from(what_happened));
            }
            let run = RunRequest {
                workflow_id: workflow.id,
                return_values,
                record_trigger_chain: event.trigger_chain.clone(),
            };
            let workflow_id = run.workflow_id.clone();
            let run_id = run_id_of(&[&event.trigger, &workflow_id, &change.id]);
            let queued = self
                .runs
                .add_run_of_change_to_queue(&run_id, run, &mut room)
                .await;
            if let Err(error) = &queued {
                tracing::error!(%workflow_id, %error, "Could not start a workflow on a record's write");
            }
            runs.push(queued);
        }
        Ok(runs)
    }

    /// Has a job start the workflows of `change`, which nobody else asks for again.
    async fn start_later(&self, change: WorkflowChange) {
        let job = change.job();
        let Err(error) = self.queue(&job).await else {
            return;
        };
        let emitter = self.clone();
        spawn(async move {
            let mut last_error = error;
            for wait in QUEUED_AGAIN_AFTER {
                if matches!(last_error, sqlx::Error::PoolClosed) {
                    break;
                }
                tokio::time::sleep(wait).await;
                match emitter.queue(&job).await {
                    Ok(()) => return,
                    Err(error) => last_error = error,
                }
            }
            tracing::error!(
                table = %change.event.table_name,
                record_id = %change.event.record_id,
                trigger = %change.event.trigger,
                error = %last_error,
                "Could not start the workflows of a record's write; the write itself is done"
            );
        });
    }

    async fn queue(&self, job: &JobWithRecord) -> Result<(), sqlx::Error> {
        let mut connection = self.pool.acquire().await?;
        job.queue_on(&mut connection).await
    }

    /// Whether a workflow waits for `event`, which is still to be written. For a private record,
    /// or a part of one, none does, unless the write says itself whether it is one.
    async fn awaits(&self, event: &WorkflowTriggerEvent) -> Result<bool, sqlx::Error> {
        let Some(table) = find_table(&event.table_name) else {
            return Ok(false);
        };
        if self.listeners_of(table, event).await?.is_empty() {
            return Ok(false);
        }
        if let Some(is_private) = event.data.get("isPrivate").and_then(Value::as_bool) {
            return Ok(!is_private);
        }
        let is_said_by_write = private_record_columns(table).iter().any(|by| {
            let column = if by.is_record { "isPrivate" } else { by.column };
            event.data.contains_key(column)
        });
        if is_said_by_write {
            return Ok(true);
        }
        let is_private = is_about_private_record(&self.pool, table, &event.record_id).await?;
        Ok(!is_private)
    }

    /// The workflows of the record's project that `event` reaches.
    async fn listeners_of(
        &self,
        table: &'static PgTableDescriptor,
        event: &WorkflowTriggerEvent,
    ) -> Result<Vec<ListeningWorkflow>, sqlx::Error> {
        let Some(project_id) = self.project_of(table, event).await? else {
            return Ok(Vec::new());
        };
        let trigger_ids = trigger_ids(table, &event.trigger);
        let mut workflows = self.listening_workflows(&project_id, &trigger_ids).await?;
        if event.trigger != "on-update" || workflows.is_empty() {
            return Ok(workflows);
        }
        // A public note that waited is new to workflows once it is published, so the write that
        // publishes it is part of its create.
        let is_part_of_create = event.is_part_of_create
            || (is_public_note(table) && event.data.get("isPublished") == Some(&Value::Bool(true)));
        let data = request_data(table, event);
        // Node's OnTriggerBaseModel.initTrigger: an update the record's own create made (before
        // its `on-create` event went out) is skipped by `-on-create-or-update`, while
        // `-on-update` still hears it.
        workflows.retain(|workflow| {
            !(is_part_of_create && is_create_or_update(&workflow.trigger_id))
                && is_update_watched(&workflow.trigger_arguments, Some(&data), table)
        });
        Ok(workflows)
    }

    /// Whether the record starts no workflow, as it is: a private one or a part of one, a test
    /// page, or a public note that waits for approval.
    async fn is_withheld(
        &self,
        table: &PgTableDescriptor,
        event: &WorkflowTriggerEvent,
    ) -> Result<bool, sqlx::Error> {
        let is_private = match event.data.get("isPrivate").and_then(Value::as_bool) {
            Some(is_private) => is_private,
            None => is_about_private_record(&self.pool, table, &event.record_id).await?,
        };
        if is_private || self.is_test_page(event).await {
            return Ok(true);
        }
        let may_wait = is_public_note(table) && event.trigger != "on-delete";
        Ok(may_wait && !self.is_published(table, &event.record_id).await?)
    }

    /// Whether the record is the run of a test page, whose create and updates start nothing
    /// (Node's `OnCallDutyPolicyExecutionLogService.onTriggerWorkflow`). One that cannot be read
    /// is not taken for a test.
    async fn is_test_page(&self, event: &WorkflowTriggerEvent) -> bool {
        if event.trigger == "on-delete" || event.table_name != ON_CALL_RUNS {
            return false;
        }
        let is_test: Result<Option<bool>, sqlx::Error> = sqlx::query_scalar(
            "SELECT \"userNotificationEventType\" = 'Test Page' \
             FROM \"OnCallDutyPolicyExecutionLog\" WHERE \"_id\" = $1::uuid",
        )
        .bind(&event.record_id)
        .fetch_optional(&self.pool)
        .await;
        is_test
            .map(Option::unwrap_or_default)
            .unwrap_or_else(|error| {
                tracing::error!(
                    record_id = %event.record_id,
                    %error,
                    "Could not read whether an on-call run is a test page: its workflows start"
                );
                false
            })
    }

    /// The project the record is of: the one the write was made in, or the one the row names
    /// when the write named none (a write as OneUptime itself).
    async fn project_of(
        &self,
        table: &PgTableDescriptor,
        event: &WorkflowTriggerEvent,
    ) -> Result<Option<String>, sqlx::Error> {
        if event.tenant_id.is_some() {
            return Ok(event.tenant_id.clone());
        }
        let Some(tenant_column) = table.tenant_column else {
            return Ok(None);
        };
        // The row whether it is deleted or not: a soft delete has just deleted it.
        let sql = format!(
            "SELECT \"{tenant_column}\"::text FROM \"{}\" WHERE \"_id\" = $1::uuid",
            table.table_name
        );
        let project: Option<Option<String>> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&event.record_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(project.flatten())
    }

    /// Whether the public note `id` of `table` is published now. One held for approval starts no
    /// workflow, whatever is written to it (`PublicNoteApprovalEngine.isPublishedNow`).
    async fn is_published(&self, table: &PgTableDescriptor, id: &str) -> Result<bool, sqlx::Error> {
        let sql = format!(
            "SELECT COALESCE(\"isPublished\", TRUE) FROM \"{}\" \
             WHERE \"_id\" = $1::uuid AND \"deletedAt\" IS NULL",
            table.table_name
        );
        let is_published: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(is_published.unwrap_or(false))
    }

    /// The enabled workflows of `project_id` that are not archived and listen on one of
    /// `trigger_ids` (`initTrigger`'s `WorkflowService.findBy`).
    async fn listening_workflows(
        &self,
        project_id: &str,
        trigger_ids: &[String],
    ) -> Result<Vec<ListeningWorkflow>, sqlx::Error> {
        let rows: Vec<(String, String, Option<StoredJson>)> = sqlx::query_as(
            "SELECT \"_id\"::text, \"triggerId\", \"triggerArguments\" FROM \"Workflow\" \
             WHERE \"projectId\" = $1::uuid AND \"isEnabled\" = true AND \"isArchived\" = false \
             AND \"deletedAt\" IS NULL AND \"triggerId\" = ANY($2) ORDER BY \"_id\" LIMIT $3",
        )
        .bind(project_id)
        .bind(trigger_ids)
        .bind(MAX_LISTENING_WORKFLOWS)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, trigger_id, trigger_arguments)| ListeningWorkflow {
                id,
                trigger_id,
                trigger_arguments: match trigger_arguments {
                    Some(StoredJson(Value::Object(arguments))) => arguments,
                    _ => Map::new(),
                },
            })
            .collect())
    }
}

/// Returns why `workflow_id` must not be started on `event` when the write came from a
/// record-triggered chain that has looped too many times (#21709).
fn record_trigger_loop_refusal(workflow_id: &str, event: &WorkflowTriggerEvent) -> Option<String> {
    if event.trigger_chain.is_empty() {
        return None;
    }
    let same_workflow_count = event
        .trigger_chain
        .iter()
        .filter(|id| id.eq_ignore_ascii_case(workflow_id))
        .count();
    if same_workflow_count >= MAX_RECORD_TRIGGER_SELF_DEPTH {
        return Some(format!(
            "Stopped starting workflow {workflow_id} on {} ({}) because it has already run {same_workflow_count} times in this record-trigger chain (limit {MAX_RECORD_TRIGGER_SELF_DEPTH}).",
            event.table_name, event.trigger,
        ));
    }
    if event.trigger_chain.len() >= MAX_RECORD_TRIGGER_CHAIN_DEPTH {
        return Some(format!(
            "Stopped starting workflow {workflow_id} on {} ({}) because the record-trigger chain reached depth {} (limit {MAX_RECORD_TRIGGER_CHAIN_DEPTH}).",
            event.table_name,
            event.trigger,
            event.trigger_chain.len(),
        ));
    }
    None
}

/// What the event hands each run as its `data` (`{ _id, miscData }`): an update's `miscData` says
/// what it wrote (`updatedFields`), but for who changed the row and when. A column that the model
/// keeps secret is told by its name alone: a run's log holds neither the secret nor what is stored
/// of it.
fn request_data(table: &'static PgTableDescriptor, event: &WorkflowTriggerEvent) -> Value {
    let mut data = Map::new();
    data.insert("_id".into(), Value::from(event.record_id.as_str()));
    if event.trigger == "on-update" {
        let mut updated_fields = event.data.clone();
        updated_fields.retain(|column, _| {
            column.as_str() != "_id" && !LAST_MODIFIED_COLUMNS.contains(&column.as_str())
        });
        for column in table
            .columns()
            .iter()
            .filter(|column| column.is_kept_secret())
        {
            if let Some(value) = updated_fields.get_mut(column.name) {
                if !value.is_null() {
                    *value = Value::from(WORKFLOW_LOG_REDACTED_VALUE);
                }
            }
        }
        let mut misc = Map::new();
        // `JSONFunctions.serialize(changedColumns)`: as a step hands on a record's values.
        let updated_fields = encode_row_for_wire(table, updated_fields);
        misc.insert("updatedFields".into(), Value::Object(updated_fields));
        if event.heard_only_where_watched {
            misc.insert("heardOnlyWhereWatched".into(), Value::Bool(true));
        }
        if let Some(changed_custom_fields) = &event.updated_custom_fields {
            misc.insert("updatedCustomFields".into(), json!(changed_custom_fields));
        }
        data.insert("miscData".into(), Value::Object(misc));
    }
    Value::Object(data)
}

/// Whether `table` holds public notes, which a project can hold back until somebody approves them.
fn is_public_note(table: &PgTableDescriptor) -> bool {
    PUBLIC_NOTE_TABLES.contains(&table.table_name)
}

/// Whether the trigger hears of a model's creates and its updates.
fn is_create_or_update(trigger_id: &str) -> bool {
    trigger_id.ends_with("-on-create-or-update")
}

/// The triggers a `trigger` event of `table` starts (`WorkflowListeners.triggerIdsOf`): its
/// own, then the table's create-or-update one for a create or an update when it has both.
fn trigger_ids(table: &PgTableDescriptor, trigger: &str) -> Vec<String> {
    let model = pascal_case_to_dashes(table.table_name);
    let mut ids = vec![format!("{model}-{trigger}")];
    if trigger != "on-delete" && table.workflow_create && table.workflow_update {
        ids.push(format!("{model}-on-create-or-update"));
    }
    ids
}

/// Whether a workflow whose trigger is set up with `trigger_arguments` starts when an update of
/// a `table` changes `column`: one that watches it, or that watches no field.
pub fn hears_of_change(
    trigger_arguments: &Map<String, Value>,
    table: &PgTableDescriptor,
    column: &str,
) -> bool {
    let update = json!({ "miscData": { "updatedFields": { column: true } } });
    is_update_watched(trigger_arguments, Some(&update), table)
}

/// `OnTriggerBaseModel.isUpdateWatched`: whether an update is one the workflow listens for.
/// An update is heard unless the service reported it as heard only where watched
/// (`heardOnlyWhereWatched`), when the trigger names no columns or the update names no
/// changes; otherwise it is heard when a column the trigger watches changed: one of the keys of
/// `listen-on`, whatever their values.
pub(crate) fn is_update_watched(
    trigger_arguments: &Map<String, Value>,
    data: Option<&Value>,
    table: &PgTableDescriptor,
) -> bool {
    // `requestData?.miscData || {}`
    let misc = data
        .and_then(|data| data.get("miscData"))
        .filter(crate::js::is_truthy);
    let told = |name: &str| misc.and_then(|misc| misc.get(name));
    let heard_unwatched = told("heardOnlyWhereWatched") != Some(&Value::Bool(true));
    let listen_on = trigger_arguments.get("listen-on");
    let Some(listen_on) = listen_on.filter(crate::js::is_truthy) else {
        return heard_unwatched;
    };
    if !has_js_object_keys(listen_on) || !misc.is_some_and(has_js_object_keys) {
        return heard_unwatched;
    }
    let listen_on = match listen_on {
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(parsed) => Cow::Owned(parsed),
            Err(_) => return false,
        },
        other => Cow::Borrowed(other),
    };
    let updated = told("updatedFields").filter(crate::js::is_truthy);
    let mut updated: HashSet<String> = (updated.map(js_object_keys).unwrap_or_default())
        .into_iter()
        .collect();
    if updated.is_empty() {
        return heard_unwatched;
    }
    // A relation is watched by its own name, and changed by the column that holds its id.
    let relations: Vec<String> = table
        .relations()
        .iter()
        .filter(|relation| relation.relation_type == "many-to-one")
        .filter(|relation| (relation.join_column).is_some_and(|column| updated.contains(column)))
        .map(|relation| relation.property_name.to_string())
        .collect();
    updated.extend(relations);
    // `isWatchedCustomFieldUpdated`: `customFields.<name>` is watched, and changed with the custom
    // fields when the update names it among `updatedCustomFields`, or has no such list.
    let custom_fields: Option<HashSet<&str>> = match told("updatedCustomFields") {
        Some(Value::Array(changed)) => Some(changed.iter().filter_map(Value::as_str).collect()),
        _ => None,
    };
    let is_custom_field_updated = |name: &str| {
        let is_named = || custom_fields.as_ref().is_none_or(|all| all.contains(name));
        !name.is_empty() && updated.contains("customFields") && is_named()
    };
    js_object_keys(&listen_on).iter().any(|watched| {
        updated.contains(watched)
            || (watched.strip_prefix("customFields.")).is_some_and(is_custom_field_updated)
    })
}

/// Whether [`js_object_keys`] of `value` are any.
fn has_js_object_keys(value: &Value) -> bool {
    match value {
        Value::Object(map) => !map.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::String(text) => !text.is_empty(),
        _ => false,
    }
}

/// `Object.keys(value)`: an object's keys, the indices of a list or of a string's UTF-16
/// units, and none for anything else.
fn js_object_keys(value: &Value) -> Vec<String> {
    match value {
        Value::Object(map) => map.keys().cloned().collect(),
        Value::Array(items) => (0..items.len()).map(|at| at.to_string()).collect(),
        Value::String(text) => (0..crate::js::utf16_len(text))
            .map(|at| at.to_string())
            .collect(),
        _ => Vec::new(),
    }
}
