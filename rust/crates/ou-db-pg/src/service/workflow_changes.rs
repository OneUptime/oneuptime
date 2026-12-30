//! The writes that workflows wait for, each with the job that starts them, written together with
//! the row ([`WorkflowChange`]).
//!
//! An update, a delete, or the write that publishes a public note asks first whether a workflow
//! waits for it ([`WorkflowTriggerEmitter::is_awaited`]). Where one does, the job is queued in the
//! transaction that writes the row. Once that is done the workflows are started and the job is
//! taken back. When the server stops before, or the workflows cannot be read or started for a
//! moment, the job starts them. Whoever starts them, each runs once for the write. One that nobody
//! waits for has no job.

use super::direct_writes::OwnUpdate;
use super::events_and_diff::{changed_lists, changed_scalars, get_changed_custom_field_names};
use super::*;
use crate::job_with_record::JobWithRecord;
use crate::workspace_messaging::RECORD_FOLLOW_UP_QUEUE;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Job name for the workflows that wait for a write.
pub const WORKFLOWS_OF_CHANGE_JOB: &str = "WorkflowsOfChange";

/// How long the job of a write leaves the workflows to the server that made it.
const LEFT_TO_ITS_SERVER_FOR: Duration = Duration::from_secs(10);

/// The column a hashed column's salt is written to, beside it.
const PASSWORD_SALT_COLUMN: &str = "passwordSalt";

/// A write of a record that workflows wait for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowChange {
    /// What tells it from any other write: each workflow runs once for it.
    pub id: String,
    /// What the workflows are told.
    pub event: WorkflowTriggerEvent,
}

impl WorkflowChange {
    /// The write that `event` tells of. A record is created once and deleted once, so whoever
    /// tells of that again means the same write. Every update is one of its own.
    pub fn new(event: WorkflowTriggerEvent) -> Self {
        let id = match event.trigger.as_str() {
            "on-update" => Uuid::new_v4().to_string(),
            _ => event.record_id.clone(),
        };
        Self { id, event }
    }

    /// The job that starts its workflows, should the server that makes the write not get to it.
    pub fn job(&self) -> JobWithRecord {
        let WorkflowTriggerEvent {
            table_name,
            trigger,
            ..
        } = &self.event;
        JobWithRecord {
            queue: RECORD_FOLLOW_UP_QUEUE,
            idempotency_key: format!("workflows-of-change:{table_name}:{trigger}:{}", self.id),
            payload: json!({ "jobName": WORKFLOWS_OF_CHANGE_JOB, "data": self }),
            held_for: LEFT_TO_ITS_SERVER_FOR,
        }
    }
}

/// An update of a row that workflows wait for. Whoever writes the row notes what that changed, in
/// the transaction that writes it.
#[derive(Debug)]
pub(super) struct AwaitedUpdate {
    /// The row.
    pub(super) id: Uuid,
    /// What the workflows are told, with the lists it changes, but without its columns.
    event: WorkflowTriggerEvent,
    /// The columns it may change.
    columns: Vec<String>,
    change: Mutex<Option<WorkflowChange>>,
}

impl AwaitedUpdate {
    /// The columns to read of the row before it is written, and after. Its id is one of them, as
    /// an update that only changes a list has no other.
    pub(super) fn columns(&self) -> Vec<&str> {
        std::iter::once("_id")
            .chain(self.columns.iter().map(String::as_str))
            .collect()
    }

    /// Notes what the update changed of the row, which held `before` in [`Self::columns`] and
    /// holds `after` now, both as they are stored. None when that is nothing.
    pub(super) fn note(&self, before: &PgRow, after: &PgRow) -> Option<WorkflowChange> {
        let mut event = self.event.clone();
        for column in &self.columns {
            let now = after.get(column).unwrap_or(&Value::Null);
            if before.get(column) != Some(now) {
                event.data.insert(column.clone(), now.clone());
            }
        }
        if event.data.contains_key("customFields") {
            let [was, now] = [before, after].map(|row| row.get("customFields"));
            event.updated_custom_fields = Some(get_changed_custom_field_names(was, now));
        }
        if event.data.is_empty() {
            return None;
        }
        let change = WorkflowChange::new(event);
        *self.change.lock() = Some(change.clone());
        Some(change)
    }

    /// What was noted, once the row is written.
    pub(super) fn take(&self) -> Option<WorkflowChange> {
        self.change.lock().take()
    }

    /// Itself, where a workflow waits for a change of all it may change.
    async fn where_awaited(self, emitter: &dyn WorkflowTriggerEmitter) -> Option<Arc<Self>> {
        let columns = self.columns.iter().cloned();
        let mut asked = self.event.clone();
        asked
            .data
            .extend(columns.map(|column| (column, Value::Null)));
        let is_awaited = emitter.is_awaited(&asked).await;
        is_awaited.then(|| Arc::new(self))
    }
}

impl PgService {
    /// The write that `row` is prepared for, where it changes the row and a workflow waits for
    /// that. With `heard_only_where_watched`, only one that watches what it changes does.
    pub(super) async fn awaited_update(
        &self,
        table: &PgTableDescriptor,
        row: &PreparedRowUpdate,
        spec: &UpdateWriteSpec<'_>,
        heard_only_where_watched: bool,
    ) -> Option<Arc<AwaitedUpdate>> {
        let emitter = self.workflow_emitter()?;
        let before = row.before.as_ref().filter(|_| row.pre_write_changed)?;
        let mut columns = spec.valid_row_sql_cols.to_vec();
        columns.extend(changed_scalars(table, before, spec));
        let is_hashed = |column: &String| find_column(table, column).is_some_and(|col| col.hashed);
        if columns.iter().any(is_hashed)
            && find_column(table, PASSWORD_SALT_COLUMN).is_some()
            && !columns.iter().any(|column| column == PASSWORD_SALT_COLUMN)
        {
            columns.push(PASSWORD_SALT_COLUMN.to_string());
        }
        let lists = changed_lists(table, before, spec).into_iter();
        let lists = lists.map(|(list, ids)| {
            let ids = ids.into_iter();
            let records = ids.map(|id| json!({ "_id": id.to_string() })).collect();
            (list, Value::Array(records))
        });
        let project = Self::event_tenant_id(table, spec.written_scalars, spec.props)
            .or_else(|| before.tenant_id(table));
        let mut event = WorkflowTriggerEvent::of_write(
            table,
            DatabaseRequestType::Update,
            &row.id.to_string(),
            project,
            lists.collect(),
        )
        .with_trigger_chain(spec.props.effective_workflow_trigger_chain());
        event.is_part_of_create = is_record_being_created(table.table_name, &event.record_id);
        event.heard_only_where_watched = heard_only_where_watched;
        let update = AwaitedUpdate {
            id: row.id,
            event,
            columns,
            change: Mutex::default(),
        };
        update.where_awaited(emitter.as_ref()).await
    }

    /// `update` of a row of `table` in `tenant_id`, where a workflow waits for it, as
    /// [`Self::awaited_update`] says.
    pub(super) async fn awaited_own_update(
        &self,
        table: &PgTableDescriptor,
        update: OwnUpdate<'_>,
        tenant_id: Option<String>,
    ) -> Option<Arc<AwaitedUpdate>> {
        let emitter = self.workflow_emitter().filter(|_| table.workflow_update)?;
        let mut event = WorkflowTriggerEvent::of_write(
            table,
            DatabaseRequestType::Update,
            &update.id.to_string(),
            tenant_id,
            PgRow::new(),
        );
        event.is_part_of_create = is_record_being_created(table.table_name, &event.record_id);
        event.heard_only_where_watched = update.is_bookkeeping;
        let update = AwaitedUpdate {
            id: update.id,
            event,
            columns: update.columns.iter().map(ToString::to_string).collect(),
            change: Mutex::default(),
        };
        update.where_awaited(emitter.as_ref()).await
    }

    /// The deletes of `rows` of `table`, each as it was read before, that a workflow waits for.
    pub(super) async fn awaited_deletes(
        &self,
        table: &PgTableDescriptor,
        rows: &HashMap<Uuid, PgRow>,
        props: &InteractionProps,
    ) -> HashMap<Uuid, WorkflowChange> {
        let mut awaited = HashMap::new();
        let Some(emitter) = self.workflow_emitter().filter(|_| table.workflow_delete) else {
            return awaited;
        };
        for (id, row) in rows {
            let event = WorkflowTriggerEvent::of_write(
                table,
                DatabaseRequestType::Delete,
                &id.to_string(),
                Self::event_tenant_id(table, row, props),
                row.clone(),
            )
            .with_trigger_chain(props.effective_workflow_trigger_chain());
            if emitter.is_awaited(&event).await {
                awaited.insert(*id, WorkflowChange::new(event));
            }
        }
        awaited
    }

    /// The create of the row `id` of `table` in `tenant_id`, where a workflow waits for it, for a
    /// record that was held back from them until now: a public note that is published once somebody
    /// approved it (Node's `onTriggerWorkflow` with "on-create"). Its job goes with the write that
    /// publishes the row ([`crate::hooks::UpdateBy::jobs`]), and its workflows are started once
    /// that is done ([`Self::start_awaited_workflows`]).
    pub async fn awaited_create(
        &self,
        table: &PgTableDescriptor,
        id: Uuid,
        tenant_id: Option<String>,
    ) -> Option<WorkflowChange> {
        self.awaited_create_of_insert(table, id, tenant_id, Vec::new())
            .await
    }

    /// Like [`Self::awaited_create`], carrying the workflow record-trigger chain from `props` for
    /// a plain `INSERT` on a table without its own follow-up job (#21714).
    pub(super) async fn awaited_create_of_insert(
        &self,
        table: &PgTableDescriptor,
        id: Uuid,
        tenant_id: Option<String>,
        trigger_chain: Vec<String>,
    ) -> Option<WorkflowChange> {
        let emitter = self.workflow_emitter().filter(|_| table.workflow_create)?;
        let event = WorkflowTriggerEvent::of_write(
            table,
            DatabaseRequestType::Create,
            &id.to_string(),
            tenant_id,
            PgRow::new(),
        )
        .with_trigger_chain(trigger_chain);
        let is_awaited = emitter.is_awaited(&event).await;
        is_awaited.then(|| WorkflowChange::new(event))
    }

    /// Removes the queued `WorkflowsOfChange` job of a create once its workflows have started
    /// inline or the create was undone / suppressed (#21714).
    pub(super) async fn take_back_awaited_create(&self, change: Option<&WorkflowChange>) {
        let (Some(change), Some(pool)) = (change, self.primary_pool()) else {
            return;
        };
        if let Err(error) = change.job().take_back(pool).await {
            tracing::debug!(
                table = %change.event.table_name,
                record_id = %change.event.record_id,
                %error,
                "The job of a create whose workflows are handled stays, and finds nothing left to start"
            );
        }
    }

    /// Starts the workflows that wait for `change`, but for those that somebody started for it
    /// already.
    ///
    /// # Errors
    ///
    /// When they cannot be read, or one of them cannot be started, for now.
    pub async fn start_workflows_of_change(&self, change: &WorkflowChange) -> Result<(), DbError> {
        match self.workflow_emitter() {
            Some(emitter) => emitter.emit_change(change).await,
            None => Ok(()),
        }
    }

    /// [`Self::start_workflows_of_change`], once the write that the job of `change` was queued
    /// with is done. The job is taken back when they are started, and starts them itself when they
    /// cannot be.
    pub async fn start_awaited_workflows(&self, change: &WorkflowChange) {
        let WorkflowTriggerEvent {
            table_name,
            record_id,
            ..
        } = &change.event;
        if let Err(error) = self.start_workflows_of_change(change).await {
            tracing::warn!(
                table = %table_name,
                %record_id,
                %error,
                "The workflows that wait for a change of a record could not be started just now: its job starts them"
            );
            return;
        }
        let Some(pool) = self.primary_pool() else {
            return;
        };
        if let Err(error) = change.job().take_back(pool).await {
            tracing::debug!(
                table = %table_name,
                %record_id,
                %error,
                "The job of a change whose workflows are started stays, and finds nothing left to start"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;

    const LABEL: Uuid = Uuid::from_u128(0x44444444_4444_4444_8444_444444444444);

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    fn event(op: DatabaseRequestType, data: Value) -> Result<WorkflowTriggerEvent, String> {
        let table = find_table("Label").ok_or("Label")?;
        let (id, project) = (LABEL.to_string(), Some("acme".to_string()));
        Ok(WorkflowTriggerEvent::of_write(
            table,
            op,
            &id,
            project,
            row(data),
        ))
    }

    /// A record is created once and deleted once, whoever tells of it, and each of its updates is
    /// one of its own. Its job has the change's name, and holds all of it.
    #[test]
    fn a_job_is_named_by_its_change_and_holds_it() -> Result<(), Box<dyn std::error::Error>> {
        for (op, is_the_records) in [
            (DatabaseRequestType::Create, true),
            (DatabaseRequestType::Update, false),
            (DatabaseRequestType::Delete, true),
        ] {
            let event = event(op, json!({ "name": "Production", "description": null }))?;
            let [change, again] = [(); 2].map(|()| WorkflowChange::new(event.clone()));
            assert_eq!(change.id == LABEL.to_string(), is_the_records, "{op:?}");
            assert_eq!(change.id == again.id, is_the_records, "{op:?}");
            let job = change.job();
            assert_eq!(job.queue, "RecordCreatedFollowUp");
            assert_eq!(
                job.idempotency_key,
                format!("workflows-of-change:Label:{}:{}", event.trigger, change.id)
            );
            assert_eq!(job.payload["jobName"], json!(WORKFLOWS_OF_CHANGE_JOB));
            let held = WorkflowChange::deserialize(&job.payload["data"])?;
            assert_eq!(held, change);
        }
        Ok(())
    }

    /// An update tells the columns whose stored values it changed, with what they hold now, the
    /// lists it changed and which custom fields.
    #[test]
    fn an_update_is_told_with_what_it_changed() -> Result<(), String> {
        let updates_lists = json!({ "labels": [{ "_id": "1" }] });
        let update = |lists: Value| {
            Ok::<_, String>(AwaitedUpdate {
                id: LABEL,
                event: event(DatabaseRequestType::Update, lists)?,
                columns: ["name", "color", "customFields"].map(String::from).to_vec(),
                change: Mutex::default(),
            })
        };
        let before = row(json!({
            "_id": LABEL,
            "name": "Staging",
            "color": "#ffffff",
            "customFields": { "tier": "gold", "region": "eu" },
        }));

        let awaited = update(updates_lists.clone())?;
        assert_eq!(awaited.columns(), ["_id", "name", "color", "customFields"]);
        let mut after = before.clone();
        after.insert("color".to_string(), Value::Null);
        after.insert(
            "customFields".to_string(),
            json!({ "tier": "silver", "region": "eu" }),
        );
        let change = awaited.note(&before, &after).ok_or("it changed")?;
        assert_eq!(
            Value::Object(change.event.data.clone()),
            json!({
                "labels": [{ "_id": "1" }],
                "color": null,
                "customFields": { "tier": "silver", "region": "eu" },
            })
        );
        let changed_fields = change.event.updated_custom_fields.clone();
        assert_eq!(changed_fields, Some(vec!["tier".to_string()]));
        assert_eq!(awaited.take(), Some(change));
        assert_eq!(awaited.take(), None);

        // Nothing but a list, and nothing at all.
        let only_a_list = update(updates_lists)?.note(&before, &before);
        let told = only_a_list.map(|change| Value::Object(change.event.data));
        assert_eq!(told, Some(json!({ "labels": [{ "_id": "1" }] })));
        let nothing = update(json!({}))?;
        assert_eq!(nothing.note(&before, &before), None);
        assert_eq!(nothing.take(), None);
        Ok(())
    }
}
