//! A change leaves a record within its editor's permission to change it: Node's
//! `UpdateScopePermission`.
//!
//! An update reaches only the records its caller's permission to update reaches: with one limited
//! to some labels, the records carrying one of them; with a block with labels, none carrying
//! them. An update that changes the labels a record carries is held to the same permission on the
//! labels the record carries after it, as a create is to its create permission (`create_scope`):
//!
//! - when every permission that lets the caller update the record is limited to labels, the record
//!   still carries one of them once the update is written - a model that carries labels by the
//!   labels it is written with, a model that does not by the labelled records it names once
//!   written (an announcement by its status pages); one that comes to name no labelled record at
//!   all is about none of them. Beside permissions limited to owned records, a record its editor
//!   or those permissions' teams own once written may carry none;
//! - a block with labels on one of the model's update permissions refuses a change that leaves
//!   the record carrying one of its labels: the update reaches no record carrying them, so such a
//!   label is one the change adds.
//!
//! An update that writes nothing the labels are read from is not asked. Root and master admin
//! callers are left alone.

use crate::create_scope::{describe_labels, write_scope, CreateScope};
use crate::hooks::UpdateBy;
use crate::labelled_references::labelled_references;
use crate::metadata::{find_table, parent_list_rule};
use crate::owned_scope::{owned_through, parents_plural_name};
use crate::project_references::{resolve_reference_id, resolve_reference_ids};
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::query::ScopedQueryBranch;
use crate::service::{PgRow, PgService};
use crate::table_permission::block_refusal_clause;
use ou_schema_ir::{permission_display_title, PgTableDescriptor};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// What the labels a record of a model carries are read from.
struct LabelColumns {
    /// Its labels, for a model that carries labels; the keys naming the labelled records whose
    /// labels it carries, for one that does not.
    columns: Vec<&'static str>,
    /// The lists among them: its labels, or the labelled parents it is read through.
    lists: Vec<String>,
}

impl LabelColumns {
    /// Node's `UpdateScopePermission.getLabelColumns`: none for a model whose records carry no
    /// labels at all.
    fn of(table: &PgTableDescriptor) -> Self {
        if let Some(labels) = table.access_control_column {
            return Self {
                columns: Vec::new(),
                lists: vec![labels.to_string()],
            };
        }
        let lists = parent_list_rule(table)
            .filter(|list| {
                find_table(&list.parent_table)
                    .is_some_and(|parent| parent.access_control_column.is_some())
            })
            .map(|list| list.parent_relation)
            .into_iter()
            .collect();
        Self {
            columns: labelled_references(table)
                .iter()
                .map(|reference| reference.column)
                .collect(),
            lists,
        }
    }

    /// What `update_by` writes of them, each with the records it names, or `null` for one it
    /// clears; empty for an update that leaves the labels as they are.
    fn written_by(&self, update_by: &UpdateBy) -> Map<String, Value> {
        let mut written = Map::new();
        for column in &self.columns {
            if let Some(value) = update_by.data.get(*column) {
                written.insert((*column).to_string(), value.clone());
            }
        }
        for list in &self.lists {
            if let Some(value) = update_by.data.get(list) {
                written.insert(list.clone(), json!(sorted_ids(value)));
            } else if let Some(change) = update_by
                .list_changes
                .as_ref()
                .and_then(|changes| changes.get(list))
            {
                let change = json!({ "add": &change.add, "remove": &change.remove });
                written.insert(list.clone(), change);
            }
        }
        written
    }

    /// What reads them of a row, with the key naming the record it takes its owners from.
    fn select(&self, table: &PgTableDescriptor) -> Map<String, Value> {
        let mut select = Map::new();
        let owner_key = owned_through(table.table_name).map(|model| model.key);
        for column in self.columns.iter().copied().chain(owner_key) {
            select.insert(column.to_string(), Value::Bool(true));
        }
        for list in &self.lists {
            select.insert(list.clone(), json!({ "_id": true }));
        }
        select
    }

    /// `row` as it will be once `update_by` is written: the columns `read` of it, with what the
    /// update writes in their place (Node's `getRecordAfterUpdate`).
    fn after(&self, row: &PgRow, update_by: &UpdateBy, read: &Map<String, Value>) -> PgRow {
        let mut after = row.clone();
        after.remove("_id");
        for (column, value) in &update_by.data {
            if read.contains_key(column) {
                after.insert(column.clone(), value.clone());
            }
        }
        for list in &self.lists {
            let change = update_by
                .list_changes
                .as_ref()
                .and_then(|changes| changes.get(list));
            if let Some(change) = change {
                let mut ids: BTreeSet<String> = row
                    .get(list)
                    .map(sorted_ids)
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                for id in &change.remove {
                    ids.remove(&id.to_string());
                }
                ids.extend(change.add.iter().map(Uuid::to_string));
                after.insert(list.clone(), json!(ids));
            }
        }
        after
    }
}

/// The records a list names, each once, in lower case and in order.
fn sorted_ids(value: &Value) -> BTreeSet<String> {
    resolve_reference_ids(value)
        .iter()
        .map(|id| id.trim().to_lowercase())
        .collect()
}

impl PgService {
    /// Node's `UpdateScopePermission.checkUpdateScope`, of an update of the rows `branches`
    /// reach: refused when it leaves one of them outside the caller's permission to update it.
    /// `asked` is what an ask before the hooks returned, and an update the hooks left writing the
    /// same labels is not asked again. What the update writes of the labels, for that ask.
    pub(crate) async fn check_update_label_scope(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &UpdateBy,
        branches: &[ScopedQueryBranch],
        asked: Option<&Map<String, Value>>,
    ) -> Result<Map<String, Value>, DbError> {
        let props = &update_by.props;
        if props.is_root || props.is_master_admin {
            return Ok(Map::new());
        }
        let columns = LabelColumns::of(table);
        let written = columns.written_by(update_by);
        if written.is_empty() || asked == Some(&written) {
            return Ok(written);
        }
        let scope = write_scope(table, props, DatabaseRequestType::Update);
        if scope.granted_label_ids.is_empty() && scope.labelled_blocks.is_empty() {
            return Ok(written);
        }
        let read = columns.select(table);
        let rows = self
            .rows_an_update_writes(table, update_by, branches, &read)
            .await?;
        // Rows left carrying the same labels are looked up once.
        let mut labels_of: HashMap<String, Option<HashSet<String>>> = HashMap::new();
        for row in &rows {
            let after = columns.after(row, update_by, &read);
            let key = Value::Object(after.clone()).to_string();
            if !labels_of.contains_key(&key) {
                let labels = self.record_label_ids(table, &after, None).await?;
                labels_of.insert(key.clone(), labels);
            }
            let labels = labels_of.get(&key).and_then(Option::as_ref);
            self.check_labels_after(table, &scope, (row, &after), labels, props)
                .await?;
        }
        Ok(written)
    }

    /// One row's labels once written, held to `scope` (Node's `checkLabelsAfter`): `labels` is
    /// `None` for a row naming no labelled record at all.
    async fn check_labels_after(
        &self,
        table: &PgTableDescriptor,
        scope: &CreateScope,
        (row, after): (&PgRow, &PgRow),
        labels: Option<&HashSet<String>>,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let carried = |label: &String| labels.is_some_and(|labels| labels.contains(label));
        for block in &scope.labelled_blocks {
            let blocked: Vec<String> = block
                .label_ids
                .iter()
                .map(|label| label.trim().to_lowercase())
                .filter(carried)
                .collect();
            if blocked.is_empty() {
                continue;
            }
            let names = self.label_names(&blocked, props).await?;
            let title = permission_display_title(&block.permission);
            let teams: Vec<&str> = block.team_name.as_deref().into_iter().collect();
            return Err(DbError::NotAuthorized(format!(
                "You are not authorized to change this {} because {} for {}.",
                table.singular_name,
                block_refusal_clause(title, &teams),
                describe_labels(&names)
            )));
        }
        let is_labelled = table.access_control_column.is_some();
        let is_about_no_labelled_record = !is_labelled && labels.is_none();
        if scope.granted_label_ids.is_empty()
            || is_about_no_labelled_record
            || scope.granted_label_ids.iter().any(carried)
        {
            return Ok(());
        }
        if scope.is_owned_beside_labels
            && self
                .is_owned_once_written(table, scope, row, after, props)
                .await?
        {
            return Ok(());
        }
        let names = self.label_names(&scope.granted_label_ids, props).await?;
        let labels = names.join(", ");
        let plural = table.plural_name;
        Err(DbError::NotAuthorized(
            match (is_labelled, scope.is_owned_beside_labels) {
                (true, true) => format!(
                    "Your access lets you change {plural} only with one of these labels: {labels}, or the ones you or your teams own. Keep one of the labels and try again."
                ),
                (true, false) => format!(
                    "Your access lets you change {plural} only with one of these labels: {labels}. Keep one of them and try again."
                ),
                (false, true) => format!(
                    "Your access lets you change {plural} only for records with one of these labels: {labels}, or for the {} you or your teams own.",
                    owned_through(table.table_name).map_or("records", parents_plural_name)
                ),
                (false, false) => format!(
                    "Your access lets you change {plural} only for records with one of these labels: {labels}."
                ),
            },
        ))
    }

    /// Whether `row` is one the caller, or a team of their permissions to update scoped to Owned,
    /// owns once written as `after`: the row itself, or - for a model that takes its owners from
    /// a parent - the parent it names then (Node's `getOwnershipAfterUpdate`).
    async fn is_owned_once_written(
        &self,
        table: &PgTableDescriptor,
        scope: &CreateScope,
        row: &PgRow,
        after: &PgRow,
        props: &InteractionProps,
    ) -> Result<bool, DbError> {
        if let Some(model) = owned_through(table.table_name) {
            let parent = after.get(model.key).and_then(resolve_reference_id);
            let team_ids: Vec<Uuid> = scope
                .owned_team_ids
                .iter()
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect();
            return self
                .is_owned_parent(model, parent, props, (&team_ids, &[]))
                .await;
        }
        let Some(id) = row.get("_id").and_then(resolve_reference_id) else {
            return Ok(false);
        };
        let owners = self
            .owners_of(
                table,
                props,
                &scope.owned_team_ids,
                std::slice::from_ref(&id),
            )
            .await?;
        Ok(owners
            .get(&id.to_lowercase())
            .is_some_and(|known| known.is_owned_by_caller || !known.team_ids.is_empty()))
    }
}
