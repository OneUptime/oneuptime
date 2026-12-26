//! What a write made round the service's pipeline tells the audit log: the labels a rule adds with
//! one statement, a schedule's layers saved in one transaction, a page's own change of a record
//! (Node's `AuditLogService.recordCreate`, `recordUpdate` and `recordDelete`, which such a write
//! calls itself). The rows are read before the write, and told once it is saved, by whoever made
//! it. An entry told here that cannot be written never fails what it records.

use super::audit_changes::{AuditedChange, ChangedRow};
use super::events_and_diff::{is_column_value_changed, UpdateDiffSnapshot};
use super::{id_in, PgRow, PgService};
use crate::hooks::DeleteBy;
use crate::metadata::{find_column, find_relation, join_table_columns};
use crate::props::{DbError, InteractionProps};
use crate::relation_id;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use uuid::Uuid;

/// What a write made round the service changed in one record.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordChange {
    /// The record.
    pub record_id: Uuid,
    /// The project whose audit log tells it; `None` for the one the request works in.
    pub project_id: Option<Uuid>,
    /// The columns it wrote, as they were ([`PgService::row_for_audit_log`]). `None` where they
    /// could not be read: the entry then says that the record changed, and not what.
    pub before: Option<PgRow>,
    /// The same columns as they are now: a list as the IDs of its records. One that is as it was
    /// is in no entry.
    pub after: PgRow,
    /// The columns told although the audit log leaves them out, because only OneUptime writes
    /// them and this time somebody asked for it: a new link, a key made. The value of a secret is
    /// never told, only that it changed.
    pub include_columns: &'static [&'static str],
}

impl RecordChange {
    /// A change of `record_id` from `before` to `after`, of columns the audit log tells by itself.
    pub fn new(
        record_id: Uuid,
        project_id: Option<Uuid>,
        before: Option<PgRow>,
        after: PgRow,
    ) -> Self {
        Self {
            record_id,
            project_id,
            before,
            after,
            include_columns: &[],
        }
    }

    /// The same change, with `columns` told although only OneUptime writes them.
    pub fn telling(mut self, columns: &'static [&'static str]) -> Self {
        self.include_columns = columns;
        self
    }
}

/// The IDs a list is given as: words, or records with an `_id`.
pub(super) fn ids_of_list(list: &Value) -> BTreeSet<Uuid> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(relation_id::read)
        .filter_map(|id| Uuid::parse_str(id.trim()).ok())
        .collect()
}

/// `row` without its lists, and its lists apart.
fn split_lists(table: &PgTableDescriptor, row: PgRow) -> (PgRow, BTreeMap<String, BTreeSet<Uuid>>) {
    let mut columns = Map::new();
    let mut lists = BTreeMap::new();
    for (name, value) in row {
        if find_relation(table, &name).is_some_and(|relation| relation.join_table.is_some()) {
            lists.insert(name, ids_of_list(&value));
        } else {
            columns.insert(name, value);
        }
    }
    (columns, lists)
}

impl PgService {
    /// The row `id` of `table` as the audit log is told of it: see
    /// [`rows_for_audit_log`](Self::rows_for_audit_log).
    pub async fn row_for_audit_log(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        columns: &[&str],
    ) -> Option<PgRow> {
        self.rows_for_audit_log(table, &[id], columns)
            .await
            .remove(&id)
    }

    /// The rows `ids` of `table`, by ID, as a write round the service is about to find them:
    /// `columns` of each, a list as the IDs of its records. Nothing is read where no audit log is
    /// kept of the table. A read that fails is logged and answers no rows, for the write goes on:
    /// its entries then say that the records changed, and not what
    /// ([`RecordChange::before`]).
    pub async fn rows_for_audit_log(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        columns: &[&str],
    ) -> HashMap<Uuid, PgRow> {
        if ids.is_empty() || !self.is_audited(table) {
            return HashMap::new();
        }
        match self.rows_with_lists(table, ids, columns).await {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(
                    table = table.table_name,
                    %error,
                    "Could not read a record for the audit log: its entry says only that it was written"
                );
                HashMap::new()
            }
        }
    }

    async fn rows_with_lists(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        columns: &[&str],
    ) -> Result<HashMap<Uuid, PgRow>, DbError> {
        let mut select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let mut lists = Vec::new();
        for name in columns {
            if find_column(table, name).is_some() {
                select.insert((*name).to_string(), Value::Bool(true));
            } else if let Some(relation) = find_relation(table, name) {
                lists.extend(relation.join_table.map(|join_table| (relation, join_table)));
            }
        }
        let read = self.rows_by_id(table, ids, Some(&select), false).await?;
        let mut rows: HashMap<Uuid, PgRow> = read
            .into_iter()
            .filter_map(|row| Some((id_in(&row, "_id")?, row)))
            .collect();
        for (relation, join_table) in lists {
            let (row_column, record_column) = join_table_columns(table, relation);
            let pairs = self
                .executor
                .read_m2m_pairs(join_table, &row_column, &record_column, ids)
                .await?;
            for row in rows.values_mut() {
                let empty = Value::Array(Vec::new());
                row.insert(relation.property_name.to_string(), empty);
            }
            for (row, record) in pairs {
                let list = rows
                    .get_mut(&row)
                    .and_then(|row| row.get_mut(relation.property_name))
                    .and_then(Value::as_array_mut);
                if let Some(list) = list {
                    list.push(Value::String(record.to_string()));
                }
            }
        }
        Ok(rows)
    }

    /// Tells the audit log of a record made round the service, by `props`, once it is saved with
    /// its lists.
    pub async fn record_create_in_audit_log(
        &self,
        table: &'static PgTableDescriptor,
        record_id: Uuid,
        project_id: Option<Uuid>,
        props: &InteractionProps,
    ) {
        let project = Self::project_told(project_id, props);
        self.emit_audit_of_create(table, (record_id, project), props, None, None)
            .await;
    }

    /// Tells the audit log what a write made round the service changed in a record, as a change
    /// `props` made: each column as it was and as it is now, a list as the records it holds by
    /// name. Nothing that changed is no entry.
    pub async fn record_update_in_audit_log(
        &self,
        table: &'static PgTableDescriptor,
        change: RecordChange,
        props: &InteractionProps,
    ) {
        if !self.is_audited(table) {
            return;
        }
        let project = Self::project_told(change.project_id, props);
        let told = match change.before {
            Some(before) => {
                let project = project.as_deref();
                let project = project.and_then(|id| Uuid::parse_str(id).ok());
                match self.told_change(table, before, change.after, project).await {
                    Some(told) if told.before == told.after => return,
                    told => told,
                }
            }
            None => None,
        };
        let included = change.include_columns.iter().map(ToString::to_string);
        self.emit_audit_of_update(
            table,
            (&change.record_id.to_string(), project),
            props,
            (told, included.collect()),
            None,
        )
        .await;
    }

    /// The columns of `before` and `after` that are not the same, each list as the records it
    /// holds. `None` where a list was not read before the write.
    async fn told_change(
        &self,
        table: &'static PgTableDescriptor,
        before: PgRow,
        after: PgRow,
        project: Option<Uuid>,
    ) -> Option<AuditedChange> {
        let (mut columns, lists) = split_lists(table, after);
        let (held, held_lists) = split_lists(table, before);
        columns.retain(|column, now| {
            is_column_value_changed(find_column(table, column), held.get(column), now)
        });
        let lists: Vec<(String, BTreeSet<Uuid>)> = lists
            .into_iter()
            .filter(|(list, now)| held_lists.get(list) != Some(now))
            .collect();
        let before = UpdateDiffSnapshot::of_row(held, held_lists);
        self.audited_change(ChangedRow {
            table,
            before: &before,
            written: &Map::new(),
            columns,
            lists: &lists,
            project,
        })
        .await
    }

    /// The rows `ids` of `table` whole, as a delete made round the service is about to find them:
    /// what [`record_deletes_in_audit_log`](Self::record_deletes_in_audit_log) tells of
    /// them. Nothing is read where no audit log is kept of the table. A read that fails is the
    /// delete's own failure: once the rows are gone, nothing could say what they held.
    pub async fn rows_before_delete(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        props: &InteractionProps,
    ) -> Result<HashMap<Uuid, PgRow>, DbError> {
        self.rows_told_of_delete(table, ids, &DeleteBy::new(Map::new(), props.clone()))
            .await
    }

    /// Tells the audit log that `props` deleted the rows `ids`, each with what it held: `rows`, as
    /// [`rows_before_delete`](Self::rows_before_delete) read them.
    pub async fn record_deletes_in_audit_log(
        &self,
        table: &PgTableDescriptor,
        ids: &[Uuid],
        rows: HashMap<Uuid, PgRow>,
        props: &InteractionProps,
    ) {
        let deleted = Self::told_deletes(table, ids, props, &HashMap::new(), rows);
        let deleted = deleted.into_iter().map(|change| (change, None)).collect();
        self.record_each_delete(table, deleted).await;
    }

    /// Writes `data` into the row `id` of `table` round its hooks
    /// ([`update_columns_by_id_without_hooks`](Self::update_columns_by_id_without_hooks)), and
    /// tells the audit log of it as a change `props` made, of `include_columns` even where only
    /// OneUptime writes them. Returns whether the record was there to write.
    pub async fn update_columns_as_change_by(
        &self,
        table: &'static PgTableDescriptor,
        (id, project_id): (Uuid, Uuid),
        data: PgRow,
        include_columns: &'static [&'static str],
        props: &InteractionProps,
    ) -> Result<bool, DbError> {
        let columns: Vec<&str> = data.keys().map(String::as_str).collect();
        let before = self.row_for_audit_log(table, id, &columns).await;
        let is_written = self
            .update_columns_by_id_without_hooks(table, id, data.clone())
            .await?;
        if is_written {
            let change =
                RecordChange::new(id, Some(project_id), before, data).telling(include_columns);
            self.record_update_in_audit_log(table, change, props).await;
        }
        Ok(is_written)
    }

    /// Tells the audit log what a write made round the service changed in the record `id`, as a
    /// change `props` made, where the write alone knows the new values: `columns` are read again
    /// and compared with `before`, as
    /// [`row_for_audit_log`](Self::row_for_audit_log) read the same ones before it. They are told
    /// even where only OneUptime writes them.
    pub async fn record_change_since(
        &self,
        table: &'static PgTableDescriptor,
        (id, project_id): (Uuid, Uuid),
        before: Option<PgRow>,
        columns: &'static [&'static str],
        props: &InteractionProps,
    ) {
        let now = self.row_for_audit_log(table, id, columns).await;
        // Without what it holds now, nothing can say what changed.
        let before = before.filter(|_| now.is_some());
        let change = RecordChange::new(id, Some(project_id), before, now.unwrap_or_default())
            .telling(columns);
        self.record_update_in_audit_log(table, change, props).await;
    }

    /// The project an entry is of: the one the write names, else the request's.
    fn project_told(project_id: Option<Uuid>, props: &InteractionProps) -> Option<String> {
        project_id
            .map(|id| id.to_string())
            .or_else(|| props.normalized_tenant_id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;
    use crate::service::{
        AuditEmitter, AuditUpdate, InMemoryPgExecutor, PgServiceConfig, RecordingAuditEmitter,
    };
    use serde_json::json;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
    const MONITOR: &str = "44444444-4444-4444-8444-444444444444";
    const LABEL_A: &str = "a0000000-0000-4000-8000-000000000001";
    const LABEL_B: &str = "a0000000-0000-4000-8000-000000000002";

    struct Harness {
        rows: Arc<InMemoryPgExecutor>,
        audit: Arc<RecordingAuditEmitter>,
        service: PgService,
    }

    impl Harness {
        fn new(keeps_audit_log: bool) -> Self {
            let rows = Arc::new(InMemoryPgExecutor::new());
            let audit = Arc::new(RecordingAuditEmitter::default());
            let config = PgServiceConfig {
                audit_emitter: keeps_audit_log.then(|| audit.clone() as Arc<dyn AuditEmitter>),
                ..PgServiceConfig::default()
            };
            Self {
                service: PgService::new(rows.clone(), config),
                rows,
                audit,
            }
        }

        fn seed(&self, table: &str, row: Value) -> Result<(), String> {
            self.rows.seed_row(table, row_of(row)?);
            Ok(())
        }

        fn only_update(&self) -> Result<AuditUpdate, String> {
            match self.audit.updates().as_slice() {
                [update] => Ok(update.clone()),
                updates => Err(format!("expected one update, got {updates:?}")),
            }
        }
    }

    fn row_of(value: Value) -> Result<PgRow, String> {
        match value {
            Value::Object(row) => Ok(row),
            other => Err(format!("not a row: {other}")),
        }
    }

    fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
        find_table(name).ok_or_else(|| format!("no table {name}"))
    }

    fn api_key() -> InteractionProps {
        let mut props = InteractionProps::root();
        props.tenant_id = Some(PROJECT.to_string());
        props.api_key_id = Some("99999999-9999-4999-8999-999999999999".to_string());
        props.api_key_name = Some("Terraform".to_string());
        props
    }

    /// The labels a rule adds are told as the records they are, before and after, and by whom.
    #[tokio::test]
    async fn a_list_written_round_the_service_is_told_by_the_names_of_its_records() -> TestResult {
        let harness = Harness::new(true);
        for (id, name) in [(LABEL_A, "Production"), (LABEL_B, "Payments")] {
            let label = json!({ "_id": id, "projectId": PROJECT, "name": name });
            harness.seed("Label", label)?;
        }
        let monitor = json!({ "_id": MONITOR, "projectId": PROJECT, "name": "Web" });
        harness.seed("Monitor", monitor)?;
        let id: Uuid = MONITOR.parse()?;
        let before = Map::from_iter([("labels".to_string(), json!([LABEL_A]))]);
        let after = Map::from_iter([("labels".to_string(), json!([LABEL_A, LABEL_B]))]);
        let change = RecordChange::new(id, Some(PROJECT.parse()?), Some(before), after);
        harness
            .service
            .record_update_in_audit_log(table("Monitor")?, change, &api_key())
            .await;

        let update = harness.only_update()?;
        let production = json!({ "_id": LABEL_A, "name": "Production" });
        let payments = json!({ "_id": LABEL_B, "name": "Payments" });
        assert_eq!(
            Value::Object(update.before),
            json!({ "labels": [production] })
        );
        assert_eq!(
            Value::Object(update.after),
            json!({ "labels": [production, payments] })
        );
        assert_eq!(update.event.api_key_name.as_deref(), Some("Terraform"));
        assert_eq!(update.event.tenant_id.as_deref(), Some(PROJECT));
        assert_eq!(update.event.record_id, MONITOR);
        Ok(())
    }

    /// Only the columns that changed are told, those named beside them, and a write that changed
    /// nothing is no entry.
    #[tokio::test]
    async fn a_write_round_the_hooks_tells_what_it_changed() -> TestResult {
        let harness = Harness::new(true);
        let monitor = json!({
            "_id": MONITOR, "projectId": PROJECT, "name": "Web", "description": "The shop",
        });
        harness.seed("Monitor", monitor)?;
        let write = |data: Value| async {
            let place = (MONITOR.parse()?, PROJECT.parse()?);
            let is_written = harness
                .service
                .update_columns_as_change_by(
                    table("Monitor")?,
                    place,
                    row_of(data)?,
                    &["description"],
                    &api_key(),
                )
                .await?;
            assert!(is_written);
            Ok::<_, Box<dyn std::error::Error>>(())
        };
        write(json!({ "name": "Web", "description": "The shop" })).await?;
        assert!(harness.audit.events().is_empty());
        write(json!({ "name": "Web", "description": "Checkout" })).await?;
        let update = harness.only_update()?;
        assert_eq!(
            (Value::Object(update.before), Value::Object(update.after)),
            (
                json!({ "description": "The shop" }),
                json!({ "description": "Checkout" })
            )
        );
        assert_eq!(update.include_columns, ["description"]);
        Ok(())
    }

    /// What could not be read before the write is told as changed, and nothing is read for a log
    /// nobody keeps.
    #[tokio::test]
    async fn a_row_not_read_before_its_write_is_told_as_changed() -> TestResult {
        let harness = Harness::new(true);
        let id: Uuid = MONITOR.parse()?;
        let after = Map::from_iter([("name".to_string(), json!("Shop"))]);
        let change = RecordChange::new(id, None, None, after.clone());
        harness
            .service
            .record_update_in_audit_log(table("Monitor")?, change, &api_key())
            .await;
        assert!(harness.audit.updates().is_empty());
        let events = harness.audit.events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].operation, "update");
        assert_eq!(events[0].tenant_id.as_deref(), Some(PROJECT));

        let harness = Harness::new(false);
        let monitor = json!({ "_id": MONITOR, "projectId": PROJECT, "name": "Web" });
        harness.seed("Monitor", monitor)?;
        let monitors = table("Monitor")?;
        let service = &harness.service;
        assert_eq!(
            service.row_for_audit_log(monitors, id, &["name"]).await,
            None
        );
        let rows = service
            .rows_before_delete(monitors, &[id], &api_key())
            .await?;
        assert_eq!(rows, HashMap::new());
        let change = RecordChange::new(id, None, None, after);
        service
            .record_update_in_audit_log(monitors, change, &api_key())
            .await;
        assert!(harness.audit.events().is_empty());
        Ok(())
    }

    /// The rows a statement of its own deletes are told whole, and by whom.
    #[tokio::test]
    async fn a_row_deleted_round_the_service_is_told_with_what_it_held() -> TestResult {
        let harness = Harness::new(true);
        let monitor = json!({ "_id": MONITOR, "projectId": PROJECT, "name": "Web" });
        harness.seed("Monitor", monitor)?;
        let monitors = table("Monitor")?;
        let service = &harness.service;
        let ids = [MONITOR.parse()?];
        let rows = service
            .rows_before_delete(monitors, &ids, &api_key())
            .await?;
        service
            .record_deletes_in_audit_log(monitors, &ids, rows, &api_key())
            .await;
        let deletes = harness.audit.deletes();
        let [(event, row)] = deletes.as_slice() else {
            return Err(format!("expected one delete, got {deletes:?}").into());
        };
        assert_eq!(event.api_key_name.as_deref(), Some("Terraform"));
        assert_eq!(row.get("name"), Some(&json!("Web")));
        Ok(())
    }
}
