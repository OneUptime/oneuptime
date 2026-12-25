//! Audit, workflow, and realtime event emission and pre/post-update diff computation.

use super::audit_changes::{AuditedChange, ChangedRow};
use super::*;
use crate::heap_future::boxed;
use crate::hooks::UpdateBy;
use crate::metadata::{
    find_column, find_relation, is_server_owned_on_create, is_server_owned_on_update,
    join_table_columns,
};
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::query::{is_virtual_column, unwrap_typed_wire_scalar, ScopedQueryBranch};
use crate::relation_id;
use crate::rule_emptied_limits;
use crate::stored_boolean::to_stored_boolean;
use chrono::{DateTime, NaiveDate, NaiveDateTime};
use ou_schema_ir::{PgColumnDescriptor, PgRelationDescriptor, PgTableDescriptor};
use ou_wire::with_signed_year;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use uuid::Uuid;

pub(super) struct RowUpdateDiffRequest<'a> {
    pub(super) table: &'static PgTableDescriptor,
    pub(super) id: Uuid,
    pub(super) before: &'a UpdateDiffSnapshot,
    pub(super) spec: &'a UpdateWriteSpec<'a>,
    pub(super) stored_patch: &'a PgRow,
    pub(super) heard_only_where_watched: bool,
    pub(super) need_workflow_payload: bool,
    pub(super) need_audited_change: bool,
}

impl PgService {
    /// Tells the workflows listening for it, and the pages open on it, that a record is gone:
    /// `row` is what was kept of it.
    pub(super) async fn emit_delete_events(
        &self,
        table: &PgTableDescriptor,
        (record_id, readers_before): (&str, Option<RealtimeWriteDecision>),
        row: &PgRow,
        props: &InteractionProps,
    ) {
        let op = DatabaseRequestType::Delete;
        let tenant_id = Self::event_tenant_id(table, row, props);
        let workflows = (op, table.workflow_delete);
        self.emit_workflow(table, workflows, record_id, tenant_id.clone(), row)
            .await;
        self.emit_realtime_with(table, (op, readers_before), record_id, tenant_id)
            .await;
    }

    /// Node's `getRealtimeAccessBeforeDelete`: who could read the rows `ids` before this delete,
    /// asked of the realtime emitter before the `DELETE`, with each row's project as read before
    /// it (`snapshots`).
    pub(super) async fn decide_realtime_before_delete(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        snapshots: &HashMap<Uuid, PgRow>,
        props: &InteractionProps,
    ) -> Option<RealtimeWriteDecision> {
        let rt = self.config.realtime_emitter.as_ref()?;
        if ids.is_empty() {
            return None;
        }
        let rows: Vec<PgRow> = ids
            .iter()
            .map(|id| {
                let mut row = snapshots.get(id).cloned().unwrap_or_default();
                row.insert("_id".to_string(), Value::String(id.to_string()));
                row
            })
            .collect();
        rt.decide_before_delete(table, &rows, props).await
    }

    /// Tells the audit log of a write made round a table's hooks - labels a rule added to a
    /// record, a page's own change of one (Node's `AuditLogService.recordUpdate` and
    /// `recordDelete`, which such a write calls itself) - as a write of the record by `props`.
    /// Like every audit entry, it never fails what it records.
    pub async fn record_in_audit_log(
        &self,
        table: &PgTableDescriptor,
        op: DatabaseRequestType,
        record_id: &str,
        project_id: Option<&str>,
        props: &InteractionProps,
    ) {
        self.emit_audit(table, op, record_id, project_id.map(str::to_string), props)
            .await;
    }

    /// Each rule a delete switched off or noted, in its audit log: changed by whoever made the
    /// delete, in the rule's own project (`RuleEmptiedLimits.recordInAuditTrail`).
    pub(super) async fn record_rules_switched_off(
        &self,
        noted: &[rule_emptied_limits::RuleNotedByDelete],
        props: &InteractionProps,
    ) {
        for rule in noted {
            let Some(table) = crate::metadata::find_table(rule.rule_table) else {
                continue;
            };
            let project = rule
                .project_id
                .map(|id| id.to_string())
                .or_else(|| props.tenant_id.clone());
            let note_before = &rule.emptied_limits_before;
            let note_before = match rule_emptied_limits::read_rule_emptied_limits(note_before) {
                limits if limits.is_empty() => Value::Null,
                _ => note_before.clone(),
            };
            let note = rule.emptied_limits_written.iter();
            let note = Value::Array(note.map(|limit| limit.to_json()).collect());
            let change = AuditedChange {
                before: Map::from_iter([
                    ("isEnabled".to_string(), json!(rule.was_enabled)),
                    ("emptiedLimits".to_string(), note_before),
                ]),
                after: Map::from_iter([
                    ("isEnabled".to_string(), Value::Bool(false)),
                    ("emptiedLimits".to_string(), note),
                ]),
            };
            // The note is OneUptime's to write, but the delete was a person's.
            let included = ["isEnabled", "emptiedLimits"].map(str::to_string).to_vec();
            self.emit_audit_of_update(
                table,
                (&rule.rule_id.to_string(), project),
                props,
                Some(change),
                included,
            )
            .await;
        }
    }

    /// The audit log's entry of a change to a record written around `update_by` - the labels a
    /// rule adds to it - by `props`.
    pub async fn record_update_in_audit_log(
        &self,
        table: &PgTableDescriptor,
        record_id: Uuid,
        project_id: Uuid,
        props: &InteractionProps,
    ) {
        let (record, project) = (record_id.to_string(), project_id.to_string());
        self.emit_audit(
            table,
            DatabaseRequestType::Update,
            &record,
            Some(project),
            props,
        )
        .await;
    }

    pub(super) async fn emit_audit(
        &self,
        table: &PgTableDescriptor,
        op: DatabaseRequestType,
        record_id: &str,
        tenant_id: Option<String>,
        props: &InteractionProps,
    ) {
        if let Some(emitter) = self.audit_emitter_of(table) {
            emitter
                .emit_audit(AuditEvent::of_write(table, op, record_id, tenant_id, props))
                .await;
        }
    }

    pub(super) async fn emit_workflow(
        &self,
        table: &PgTableDescriptor,
        (op, starts_workflows): (DatabaseRequestType, bool),
        record_id: &str,
        tenant_id: Option<String>,
        row: &PgRow,
    ) {
        self.emit_workflow_with_meta(
            table,
            (op, starts_workflows),
            record_id,
            tenant_id,
            row,
            WorkflowUpdateMeta::default(),
        )
        .await;
    }

    pub(super) async fn emit_workflow_with_meta(
        &self,
        table: &PgTableDescriptor,
        (op, starts_workflows): (DatabaseRequestType, bool),
        record_id: &str,
        tenant_id: Option<String>,
        row: &PgRow,
        meta: WorkflowUpdateMeta,
    ) {
        if starts_workflows {
            if let Some(ref wf) = self.config.workflow_emitter {
                wf.emit_workflow(WorkflowTriggerEvent {
                    table_name: table.table_name.to_string(),
                    trigger: format!("on-{}", op.verb()),
                    record_id: record_id.to_string(),
                    tenant_id,
                    data: row.clone(),
                    is_part_of_create: meta.is_part_of_create,
                    heard_only_where_watched: meta.heard_only_where_watched,
                    updated_custom_fields: meta.updated_custom_fields,
                })
                .await;
            }
        }
    }

    /// Starts the `on-update` workflows of the row `id` of `table` in `tenant_id` that watch one
    /// of `columns`, and only those, handing them what the row holds in those columns now (Node's
    /// `onTriggerWorkflow` with `HEARD_ONLY_WHERE_WATCHED_KEY`). For a write of OneUptime's own
    /// bookkeeping made without the service, such as a reminder moved on: it reaches only the
    /// workflows that ask for it. Nothing when the table starts no workflows on update, when no
    /// workflows are wired, or when the row is gone.
    pub async fn start_workflows_watching(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        tenant_id: Option<String>,
        columns: &[&str],
    ) {
        let Some(ref emitter) = self.config.workflow_emitter else {
            return;
        };
        if !table.workflow_update || columns.is_empty() {
            return;
        }
        let columns: Vec<String> = columns.iter().map(|column| (*column).to_owned()).collect();
        let mut data = match self
            .executor
            .snapshot_row_for_diff(table, id, &columns)
            .await
        {
            Ok(Some(row)) => row,
            Ok(None) => return,
            Err(error) => {
                tracing::error!(
                    table = table.table_name,
                    %id,
                    %error,
                    "Could not start the workflows that watch a row's bookkeeping"
                );
                return;
            }
        };
        data.retain(|column, _| columns.contains(column));
        emitter
            .emit_workflow(WorkflowTriggerEvent {
                table_name: table.table_name.to_owned(),
                trigger: "on-update".to_owned(),
                record_id: id.to_string(),
                tenant_id,
                data,
                is_part_of_create: false,
                heard_only_where_watched: true,
                updated_custom_fields: None,
            })
            .await;
    }

    /// Starts the `on-create` workflows of the row `id` of `table` in `tenant_id`, whose create
    /// started none because the row was held back: a public note that is approved only now
    /// (Node's `onTriggerWorkflow` with "on-create"). Nothing when the table starts no workflows
    /// on create, or when no workflows are wired.
    pub async fn start_workflows_of_create(
        &self,
        table: &PgTableDescriptor,
        id: Uuid,
        tenant_id: Option<String>,
    ) {
        let create = (DatabaseRequestType::Create, table.workflow_create);
        self.emit_workflow(table, create, &id.to_string(), tenant_id, &PgRow::new())
            .await;
    }

    pub(super) async fn read_update_diff_snapshot(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        spec: &UpdateWriteSpec<'_>,
        include_m2m: bool,
    ) -> UpdateDiffSnapshot {
        let mut cols: Vec<String> = Vec::with_capacity(
            spec.written_scalars.len()
                + spec.valid_row_sql_cols.len()
                + spec.switch_stamps.len()
                + 2,
        );
        if let Some(tc) = table.tenant_column {
            cols.push(tc.to_string());
        }
        for col in spec.written_scalars.keys() {
            if col != "_id"
                && col != "updatedAt"
                && find_column(table, col)
                    .is_some_and(|c| !is_virtual_column(table.table_name, c.name))
                && !cols.contains(col)
            {
                cols.push(col.clone());
            }
        }
        let is_audited = self.is_audited(table);
        for stamp in spec.switch_stamps {
            // Who turned the switch, and when, is told to the audit log with it.
            let stamped = stamp.stamped_columns.iter().filter(|_| is_audited);
            for col in std::iter::once(&stamp.switch_column).chain(stamped) {
                if find_column(table, col).is_some() && !cols.iter().any(|known| known == col) {
                    cols.push((*col).to_string());
                }
            }
        }
        for col in spec.valid_row_sql_cols {
            if !cols.contains(col) {
                cols.push(col.clone());
            }
        }
        let state = match self.executor.snapshot_row_for_diff(table, id, &cols).await {
            Ok(Some(mut row)) => {
                self.decrypt_row(table, &mut row);
                RowSnapshotState::Found(row)
            }
            Ok(None) => RowSnapshotState::Missing,
            Err(_) => RowSnapshotState::Unread,
        };

        let mut m2m_before: BTreeMap<String, Option<BTreeSet<Uuid>>> = BTreeMap::new();
        if include_m2m {
            for (prop, write) in spec.m2m_prop_names.iter().zip(spec.m2m_replacements.iter()) {
                let ids = self
                    .executor
                    .read_m2m_pairs(&write.join_table, &write.src_col, &write.dst_col, &[id])
                    .await
                    .ok()
                    .map(|pairs| pairs.into_iter().map(|(_, dst)| dst).collect());
                m2m_before.insert(prop.clone(), ids);
            }
            if let Some(changes) = spec.list_changes {
                for rel_name in changes.keys() {
                    if m2m_before.contains_key(rel_name) {
                        continue;
                    }
                    if let Some(rel) = find_relation(table, rel_name) {
                        if let Some(jt) = rel.join_table {
                            let (src_col, dst_col) = join_table_columns(table, rel);
                            let ids = self
                                .executor
                                .read_m2m_pairs(jt, &src_col, &dst_col, &[id])
                                .await
                                .ok()
                                .map(|pairs| pairs.into_iter().map(|(_, dst)| dst).collect());
                            m2m_before.insert(rel_name.clone(), ids);
                        }
                    }
                }
            }
        }

        UpdateDiffSnapshot { state, m2m_before }
    }

    pub(super) async fn compute_row_update_changes(
        &self,
        req: RowUpdateDiffRequest<'_>,
    ) -> Option<RowUpdateChange> {
        let RowUpdateDiffRequest {
            table,
            id,
            before,
            spec,
            stored_patch,
            heard_only_where_watched,
            need_workflow_payload,
            need_audited_change,
        } = req;
        let mut changed_scalar_cols: Vec<String> = Vec::new();
        let mut row_sql_after_values: PgRow = Map::new();

        // Columns computed by the database in the UPDATE itself (`UpdateBy.row_write_sql`,
        // Node's `DatabaseService.getRowWriteSql`): on real PostgreSQL read back what the DB
        // stored and compare against `before`; on the in-memory executor (which does not run
        // raw SQL expressions) count them as changed.
        if !spec.valid_row_sql_cols.is_empty() {
            if self.primary_pool().is_some() {
                match self
                    .executor
                    .snapshot_row_for_diff(table, id, spec.valid_row_sql_cols)
                    .await
                {
                    Ok(Some(mut after_sql_row)) => {
                        self.decrypt_row(table, &mut after_sql_row);
                        for col_name in spec.valid_row_sql_cols {
                            let col_desc = find_column(table, col_name);
                            let changed = match (before.found_row(), after_sql_row.get(col_name)) {
                                (Some(before_row), Some(after_val)) => {
                                    row_sql_after_values
                                        .insert(col_name.clone(), after_val.clone());
                                    is_column_value_changed(
                                        col_desc,
                                        before_row.get(col_name),
                                        after_val,
                                    )
                                }
                                (None, Some(after_val)) => {
                                    row_sql_after_values
                                        .insert(col_name.clone(), after_val.clone());
                                    true
                                }
                                _ => true,
                            };
                            if changed {
                                changed_scalar_cols.push(col_name.clone());
                            }
                        }
                    }
                    Ok(None) | Err(_) => {
                        for col_name in spec.valid_row_sql_cols {
                            changed_scalar_cols.push(col_name.clone());
                        }
                    }
                }
            } else {
                for col_name in spec.valid_row_sql_cols {
                    changed_scalar_cols.push(col_name.clone());
                }
            }
        }

        for (col_name, written_val) in spec.written_scalars {
            if col_name == "_id"
                || col_name == "updatedAt"
                || spec.valid_row_sql_cols.contains(col_name)
            {
                continue;
            }
            let Some(col_desc) = find_column(table, col_name) else {
                continue;
            };
            if is_virtual_column(table.table_name, col_desc.name) {
                continue;
            }
            let changed = match before.found_row() {
                Some(before_row) => {
                    is_column_value_changed(Some(col_desc), before_row.get(col_name), written_val)
                }
                None => true,
            };
            if changed {
                changed_scalar_cols.push(col_name.clone());
            }
        }

        let mut changed_m2m: Vec<(String, BTreeSet<Uuid>)> = Vec::new();
        for (prop, write) in spec.m2m_prop_names.iter().zip(spec.m2m_replacements.iter()) {
            let after_set: BTreeSet<Uuid> = write.target_ids.iter().copied().collect();
            let changed = match before.m2m_before.get(prop) {
                Some(Some(before_set)) => *before_set != after_set,
                _ => true,
            };
            if changed {
                changed_m2m.push((prop.clone(), after_set));
            }
        }
        if let Some(changes) = spec.list_changes {
            for (rel_name, change) in changes {
                if find_relation(table, rel_name)
                    .and_then(|rel| rel.join_table)
                    .is_none()
                {
                    continue;
                }
                match before.m2m_before.get(rel_name) {
                    Some(Some(before_set)) => {
                        let mut after_set = before_set.clone();
                        for rem in &change.remove {
                            after_set.remove(rem);
                        }
                        for add in &change.add {
                            after_set.insert(*add);
                        }
                        if *before_set != after_set {
                            changed_m2m.push((rel_name.clone(), after_set));
                        }
                    }
                    _ => {
                        let after_set: BTreeSet<Uuid> = change.add.iter().copied().collect();
                        changed_m2m.push((rel_name.clone(), after_set));
                    }
                }
            }
        }

        if changed_scalar_cols.is_empty() && changed_m2m.is_empty() {
            return None;
        }

        let snapshot_tenant = before.tenant_id(table);
        if !need_workflow_payload && !need_audited_change {
            return Some(RowUpdateChange {
                snapshot_tenant,
                audited: None,
                workflow: None,
            });
        }

        // Who turned the row's switch, and when: only on a row whose switch turned, which alone
        // is written with them (`trim_unchanged_row_patch`), and only for the audit log.
        let turned_stamps: Vec<&str> = spec
            .switch_stamps
            .iter()
            .filter(|_| need_audited_change)
            .flat_map(|stamp| stamp.stamped_columns.iter().copied())
            .filter(|col| {
                stored_patch.contains_key(*col) && !spec.written_scalars.contains_key(*col)
            })
            .collect();

        // Read post-update stored values for non-secret changed scalar columns so the workflow
        // and the audit log receive stored DB values rather than raw API inputs (#14146).
        let readable_after: Vec<String> = changed_scalar_cols
            .iter()
            .map(String::as_str)
            .chain(turned_stamps.iter().copied())
            .filter_map(|col| {
                if row_sql_after_values.contains_key(col) {
                    return None;
                }
                let desc = find_column(table, col)?;
                (!desc.encrypted && !desc.hashed).then(|| col.to_string())
            })
            .collect();
        let after_row = if !readable_after.is_empty() {
            let mut row = self
                .executor
                .snapshot_row_for_diff(table, id, &readable_after)
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
            self.decrypt_row(table, &mut row);
            row
        } else {
            Map::new()
        };

        let mut changed_data = Map::new();
        for col in &changed_scalar_cols {
            let desc = find_column(table, col);
            let value = if desc.is_some_and(|c| c.encrypted || c.hashed) {
                stored_patch
                    .get(col)
                    .or_else(|| spec.written_scalars.get(col))
                    .cloned()
                    .unwrap_or(Value::Null)
            } else {
                row_sql_after_values
                    .get(col)
                    .or_else(|| after_row.get(col))
                    .or_else(|| stored_patch.get(col))
                    .or_else(|| spec.written_scalars.get(col))
                    .cloned()
                    .unwrap_or(Value::Null)
            };
            changed_data.insert(col.clone(), value);
        }

        let audited = if need_audited_change {
            let mut columns = changed_data.clone();
            // A column the database worked out and did not hand back is not claimed at all.
            columns.retain(|col, _| {
                !spec.valid_row_sql_cols.contains(col)
                    || row_sql_after_values.contains_key(col)
                    || after_row.contains_key(col)
            });
            for col in turned_stamps {
                let now = after_row.get(col).or_else(|| stored_patch.get(col));
                let was = before.found_row().and_then(|row| row.get(col));
                if let Some(now) = now {
                    if is_column_value_changed(find_column(table, col), was, now) {
                        columns.insert(col.to_string(), now.clone());
                    }
                }
            }
            let project = spec.props.normalized_tenant_id();
            let project = project.or_else(|| snapshot_tenant.clone());
            boxed(|| {
                self.audited_change(ChangedRow {
                    table,
                    before,
                    written: spec.written_scalars,
                    columns,
                    lists: &changed_m2m,
                    project: project.and_then(|id| Uuid::parse_str(&id).ok()),
                })
            })
            .await
        } else {
            None
        };
        if !need_workflow_payload {
            return Some(RowUpdateChange {
                snapshot_tenant,
                audited,
                workflow: None,
            });
        }

        for (rel_name, after_ids) in changed_m2m {
            let list: Vec<Value> = after_ids
                .into_iter()
                .map(|uid| json!({ "_id": uid.to_string() }))
                .collect();
            changed_data.insert(rel_name, Value::Array(list));
        }

        let updated_custom_fields = if changed_data.contains_key("customFields") {
            let after_cf = changed_data.get("customFields");
            Some(get_changed_custom_field_names(
                before.found_row().and_then(|row| row.get("customFields")),
                after_cf,
            ))
        } else {
            None
        };

        Some(RowUpdateChange {
            snapshot_tenant,
            audited,
            workflow: Some((
                changed_data,
                WorkflowUpdateMeta {
                    is_part_of_create: is_record_being_created(table.table_name, &id.to_string()),
                    heard_only_where_watched,
                    updated_custom_fields,
                },
            )),
        })
    }

    pub(super) async fn emit_realtime(
        &self,
        table: &PgTableDescriptor,
        op: DatabaseRequestType,
        record_id: &str,
        tenant_id: Option<String>,
    ) {
        self.emit_realtime_with(table, (op, None), record_id, tenant_id)
            .await;
    }

    /// Tells open pages that the row `id` of `table` changed (Node's `onTriggerRealtime`), for a
    /// write OneUptime made with a statement of its own: what shows the row reads it again. For
    /// once the write is committed, and only when it changed the row; an update through this
    /// service tells them itself.
    pub async fn tell_open_pages_of_update(
        &self,
        table: &PgTableDescriptor,
        id: Uuid,
        project_id: Uuid,
    ) {
        self.emit_realtime(
            table,
            DatabaseRequestType::Update,
            &id.to_string(),
            Some(project_id.to_string()),
        )
        .await;
    }

    /// `emit_realtime`, with what the realtime emitter decided before the write about who could
    /// read its rows then (`decide_before_update`, `decide_before_delete`), if it decided
    /// anything.
    pub(super) async fn emit_realtime_with(
        &self,
        table: &PgTableDescriptor,
        (op, decision): (DatabaseRequestType, Option<RealtimeWriteDecision>),
        record_id: &str,
        tenant_id: Option<String>,
    ) {
        // The table's reads in the project are the primary's for a while, marked before a page
        // open on it hears of the change and reads it again (Node's `markTableWrite`, in
        // `onTriggerRealtime`). Nothing without a read replica.
        if let Some(tenant) = tenant_id.as_deref() {
            self.config
                .replica_router
                .mark_table_write(tenant, table.table_name)
                .await;
        }
        if let Some(ref rt) = self.config.realtime_emitter {
            let event = RealtimeEvent {
                table_name: table.table_name.to_string(),
                event_type: op.verb().to_string(),
                record_id: record_id.to_string(),
                tenant_id,
            };
            match (op, decision) {
                (DatabaseRequestType::Update, Some(decision)) => {
                    rt.emit_realtime_update(event, Some(decision)).await;
                }
                (DatabaseRequestType::Delete, Some(decision)) => {
                    rt.emit_realtime_delete(event, Some(decision)).await;
                }
                _ => rt.emit_realtime(event).await,
            }
        }
    }

    /// Node's `getRealtimeAccessBeforeUpdate`: who could read the changing rows in
    /// `ids_by_tenant` before this update, asked of the realtime emitter before the `UPDATE`
    /// while the rows still read as they were. A write that leaves every row unchanged passes
    /// an empty slice and asks nobody.
    pub(super) async fn decide_realtime_before_update(
        &self,
        table: &'static PgTableDescriptor,
        ids_by_tenant: &[(String, Vec<String>)],
        update_by: &UpdateBy,
        valid_row_sql_cols: &[String],
    ) -> Option<RealtimeWriteDecision> {
        let rt = self.config.realtime_emitter.as_ref()?;
        if ids_by_tenant.is_empty()
            || (update_by.data.is_empty()
                && update_by.list_changes.is_none()
                && valid_row_sql_cols.is_empty())
        {
            return None;
        }
        let mut written: Vec<String> = update_by.data.keys().cloned().collect();
        if let Some(changes) = &update_by.list_changes {
            for key in changes.keys() {
                if !written.contains(key) {
                    written.push(key.clone());
                }
            }
        }
        for col in valid_row_sql_cols {
            if !written.contains(col) {
                written.push(col.clone());
            }
        }
        rt.decide_before_update(table, ids_by_tenant, &written)
            .await
    }
}

/// Node's `enforceTenantRelationMatchesScalar`: a write made in a project, but by OneUptime
/// itself (root) or a master admin, names its project only by the tenant column, which the
/// request's project stamps. TypeORM stores a relation over a column it joins on in place of the
/// column, so the tenant relation (`project: {"_id": ...}`) is refused when it names another
/// project, and otherwise taken out of the write, on a create and on an update alike.
pub(super) fn enforce_tenant_relation_matches_scalar(
    table: &PgTableDescriptor,
    data: &mut Map<String, Value>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    // The tenant relation of a write made in a project by someone other than OneUptime or a
    // master admin, as it was sent. A project has none: its tenant column is its own id.
    let held = (!props.is_root && !props.is_master_admin)
        .then_some(())
        .and(table.tenant_column.zip(props.tenant_id.as_deref()))
        .and_then(|(tenant_column, tenant_id)| {
            let relation = table.relations().iter().find(|relation| {
                is_single_relation(relation) && relation.join_column == Some(tenant_column)
            })?;
            Some((relation, data.get(relation.property_name)?, tenant_id))
        });
    let Some((relation, sent, tenant_id)) = held else {
        return Ok(());
    };
    if relation_id::read(sent).is_some_and(|id| id != tenant_id) {
        return Err(DbError::BadData(format!(
            "The {} relation does not belong to this project.",
            relation.property_name
        )));
    }
    data.remove(relation.property_name);
    Ok(())
}

/// A relation a row holds one record of, joined on a column of its own.
fn is_single_relation(relation: &PgRelationDescriptor) -> bool {
    matches!(relation.relation_type, "many-to-one" | "one-to-one")
}

/// Node's `fillIdColumnsFromRelations`, and TypeORM's write of what it leaves: a record a write
/// names only by its relation - `statusPage: {"_id": ...}`, as the dashboard's forms send it, or
/// the relation's id itself (`RelationIdUtil.read`) - is that id in the column the relation joins
/// on, which TypeORM stores. A column the write sets already, a clear included, is left as it is.
/// On an update, a relation cleared (`null`) clears its column, as TypeORM's UPDATE does; a create
/// leaves a column it names nothing in unset. Done before the write's permissions are checked, so
/// the column's create or update list, the tenant's pin, and every check and hook after them read
/// the reference the row will hold.
///
/// A relation over a column only OneUptime writes (`createdByUser`) fills nothing, but on a write
/// OneUptime makes itself or a master admin's, which write such columns: a create takes it out
/// and returns its name, for the fields the create leaves out, as Node takes out both names of
/// such a column (`ColumnsOnlyOneUptimeWrites`, `UserAttribution`); an update leaves it unwritten.
/// The names taken out join `fields_left_out`, each once.
pub(super) fn fill_id_columns_from_relations(
    table: &PgTableDescriptor,
    data: &mut Map<String, Value>,
    props: &InteractionProps,
    request: DatabaseRequestType,
    fields_left_out: &mut Vec<String>,
) {
    let writes_server_owned = props.is_root || props.is_master_admin;
    // Each single relation the write names: its name, the column it joins on, what was sent.
    let named: Vec<_> = table
        .relations()
        .iter()
        .filter(|relation| is_single_relation(relation))
        .filter_map(|relation| {
            let id_column = relation
                .join_column
                .filter(|name| *name != relation.property_name);
            let (id_column, sent) = (id_column?, data.get(relation.property_name)?);
            Some((
                relation.property_name,
                id_column,
                find_column(table, id_column)?,
                sent.clone(),
            ))
        })
        .collect();
    for (relation, id_column, column, sent) in named {
        let server_owned = match request {
            DatabaseRequestType::Create => is_server_owned_on_create(column),
            _ => is_server_owned_on_update(table, column),
        };
        if server_owned && !writes_server_owned {
            if request == DatabaseRequestType::Create {
                data.remove(relation);
                if !fields_left_out.iter().any(|left_out| left_out == relation) {
                    fields_left_out.push(relation.to_string());
                }
            }
            continue;
        }
        if data.contains_key(id_column) {
            continue;
        }
        let id = match relation_id::read(&sent) {
            Some(id) => Value::String(id),
            None if sent.is_null() && request == DatabaseRequestType::Update => Value::Null,
            None => continue,
        };
        data.insert(id_column.to_string(), id);
    }
}

#[derive(Debug, Default)]
pub(super) struct WorkflowUpdateMeta {
    pub(super) is_part_of_create: bool,
    pub(super) heard_only_where_watched: bool,
    pub(super) updated_custom_fields: Option<Vec<String>>,
}

pub(super) enum RowSnapshotState {
    Found(PgRow),
    Missing,
    Unread,
}

pub(super) struct UpdateDiffSnapshot {
    state: RowSnapshotState,
    m2m_before: BTreeMap<String, Option<BTreeSet<Uuid>>>,
}

impl UpdateDiffSnapshot {
    pub(super) fn found_row(&self) -> Option<&PgRow> {
        match &self.state {
            RowSnapshotState::Found(row) => Some(row),
            RowSnapshotState::Missing | RowSnapshotState::Unread => None,
        }
    }

    pub(super) fn tenant_id(&self, table: &PgTableDescriptor) -> Option<String> {
        self.found_row()
            .and_then(|row| PgService::tenant_of_row(table, row))
    }

    /// The records the row's `list` held, where they could be read.
    pub(super) fn list_held(&self, list: &str) -> Option<&BTreeSet<Uuid>> {
        self.m2m_before.get(list).and_then(Option::as_ref)
    }
}

pub(super) struct RowUpdateChange {
    pub(super) snapshot_tenant: Option<String>,
    /// What the audit log is told changed. `None` where the row could not be read before the
    /// write, or where nothing keeps an audit log of its table.
    pub(super) audited: Option<AuditedChange>,
    pub(super) workflow: Option<(PgRow, WorkflowUpdateMeta)>,
}

pub(super) struct PreparedRowUpdate {
    pub(super) id: Uuid,
    pub(super) branches: Vec<ScopedQueryBranch>,
    pub(super) before: Option<UpdateDiffSnapshot>,
    pub(super) pre_write_changed: bool,
}

pub(super) struct UpdateWriteSpec<'a> {
    pub(super) written_scalars: &'a PgRow,
    pub(super) m2m_replacements: &'a [M2mWrite],
    pub(super) m2m_prop_names: &'a [String],
    pub(super) list_changes: Option<&'a ListChanges>,
    pub(super) valid_row_sql_cols: &'a [String],
    pub(super) switch_stamps: &'a [SwitchAttributionStamp],
    pub(super) props: &'a InteractionProps,
}

/// Non-empty, non-virtual table columns present in `UpdateBy.row_write_sql`.
pub(super) fn valid_row_write_sql_columns(
    table: &PgTableDescriptor,
    row_write_sql: &BTreeMap<String, String>,
) -> Vec<String> {
    row_write_sql
        .iter()
        .filter_map(|(col_name, expr)| {
            if col_name == "_id" || col_name == "updatedAt" || expr.trim().is_empty() {
                return None;
            }
            let col = find_column(table, col_name)?;
            (!is_virtual_column(table.table_name, col.name)).then(|| col_name.clone())
        })
        .collect()
}

/// Whether `spec` changes `before` before the `UPDATE` runs, judged as Node's
/// `hasSameValues(getRowWrite(...))` judges it:
/// - a missing row changes nothing;
/// - an unreadable snapshot fails open so real changes are not dropped;
/// - any DB-computed column in `row_write_sql` counts as changing before the write;
/// - switch attribution stamps on an unturned switch are excluded;
/// - scalar columns, M2M replacements, and `list_changes` are compared via `is_column_value_changed`
///   and set equality.
pub(super) fn is_row_changing_before_write(
    table: &PgTableDescriptor,
    before: &UpdateDiffSnapshot,
    spec: &UpdateWriteSpec<'_>,
) -> bool {
    let before_row = match &before.state {
        RowSnapshotState::Found(row) => row,
        RowSnapshotState::Missing => return false,
        RowSnapshotState::Unread => return true,
    };

    // For a non-root single-PK lookup, a row belonging to a different project will not be
    // matched by the tenant-scoped `UPDATE`, so it changes nothing and asks nobody.
    if !spec.props.is_root {
        if let (Some(caller_tenant), Some(row_tenant)) = (
            spec.props.normalized_tenant_id(),
            PgService::tenant_of_row(table, before_row),
        ) {
            if caller_tenant != row_tenant {
                return false;
            }
        }
    }

    if !spec.valid_row_sql_cols.is_empty() {
        return true;
    }

    for (col_name, written_val) in spec.written_scalars {
        if col_name == "_id" || col_name == "updatedAt" {
            continue;
        }
        let Some(col_desc) = find_column(table, col_name) else {
            continue;
        };
        if is_virtual_column(table.table_name, col_desc.name) {
            continue;
        }
        if is_column_value_changed(Some(col_desc), before_row.get(col_name), written_val) {
            return true;
        }
    }

    for (prop, write) in spec.m2m_prop_names.iter().zip(spec.m2m_replacements.iter()) {
        let after_set: BTreeSet<Uuid> = write.target_ids.iter().copied().collect();
        match before.m2m_before.get(prop) {
            Some(Some(before_set)) if *before_set == after_set => {}
            _ => return true,
        }
    }

    if let Some(changes) = spec.list_changes {
        for (rel_name, change) in changes {
            if find_relation(table, rel_name)
                .and_then(|rel| rel.join_table)
                .is_none()
            {
                continue;
            }
            match before.m2m_before.get(rel_name) {
                Some(Some(before_set)) => {
                    let mut after_set = before_set.clone();
                    for rem in &change.remove {
                        after_set.remove(rem);
                    }
                    for add in &change.add {
                        after_set.insert(*add);
                    }
                    if *before_set != after_set {
                        return true;
                    }
                }
                _ => return true,
            }
        }
    }

    false
}

/// Compares a column's stored value before an update against what the update writes, matching
/// Node's `ColumnValueChange.isChanged` (`Server/Utils/Database/ColumnValueChange.ts`).
pub(super) fn is_column_value_changed(
    col: Option<&PgColumnDescriptor>,
    stored: Option<&Value>,
    written: &Value,
) -> bool {
    let is_stored_empty = stored.is_none() || matches!(stored, Some(Value::Null));
    let is_written_empty = written.is_null();
    if is_stored_empty || is_written_empty {
        return !(is_stored_empty && is_written_empty);
    }
    let Some(stored) = stored else {
        return true;
    };

    if col.is_some_and(|c| c.hashed) {
        return stored != written;
    }

    let sql_type = col.map(|c| c.sql_type).unwrap_or("");
    let col_type = col.and_then(|c| c.column_type);

    if matches!(sql_type, "jsonb" | "json")
        || matches!(col_type, Some("JSON" | "CustomFields" | "Array"))
    {
        return !json_values_deep_equal(stored, written);
    }

    if matches!(sql_type, "boolean" | "bool") || col_type == Some("Boolean") {
        let switches = (
            to_stored_boolean(Some(stored)),
            to_stored_boolean(Some(written)),
        );
        if let (Some(a), Some(b)) = switches {
            return a != b;
        }
    }

    if sql_type.contains("timestamp")
        || sql_type == "date"
        || matches!(col_type, Some("Date" | "DateTime"))
    {
        if let (Some(a), Some(b)) = (to_instant_millis(stored), to_instant_millis(written)) {
            return a != b;
        }
    }

    if sql_type == "uuid" || matches!(col_type, Some("ObjectID" | "Entity")) {
        if let (Some(a), Some(b)) = (extract_id_text(stored), extract_id_text(written)) {
            return !a.eq_ignore_ascii_case(&b);
        }
    }

    let unwrapped_stored = unwrap_typed_wire_scalar(stored).unwrap_or_else(|_| stored.clone());
    let unwrapped_written = unwrap_typed_wire_scalar(written).unwrap_or_else(|_| written.clone());

    if matches!(
        sql_type,
        "integer"
            | "int"
            | "int4"
            | "bigint"
            | "int8"
            | "smallint"
            | "int2"
            | "numeric"
            | "double precision"
            | "real"
            | "float4"
            | "float8"
    ) || matches!(
        col_type,
        Some(
            "Number"
                | "SmallPositiveNumber"
                | "PositiveNumber"
                | "BigPositiveNumber"
                | "VeryBigNumber"
                | "Port"
        )
    ) {
        if let (Some(a), Some(b)) = (
            to_finite_f64(&unwrapped_stored),
            to_finite_f64(&unwrapped_written),
        ) {
            return a != b;
        }
    }

    !json_values_deep_equal(&unwrapped_stored, &unwrapped_written)
}

/// Computes which `customFields` keys changed between `stored` and `written`, matching Node's
/// `ColumnValueChange.getChangedCustomFieldNames`.
pub(super) fn get_changed_custom_field_names(
    stored: Option<&Value>,
    written: Option<&Value>,
) -> Vec<String> {
    let empty = Map::new();
    let stored_bag = stored.and_then(Value::as_object).unwrap_or(&empty);
    let written_bag = written.and_then(Value::as_object).unwrap_or(&empty);
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    for k in stored_bag.keys() {
        keys.insert(k.as_str());
    }
    for k in written_bag.keys() {
        keys.insert(k.as_str());
    }
    let null = Value::Null;
    keys.into_iter()
        .filter(|key| {
            let a = stored_bag.get(*key).unwrap_or(&null);
            let b = written_bag.get(*key).unwrap_or(&null);
            !json_values_deep_equal(a, b)
        })
        .map(str::to_string)
        .collect()
}

pub(super) fn json_values_deep_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(xf), Some(yf)) => xf == yf,
            _ => x == y,
        },
        (Value::Array(xs), Value::Array(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys.iter())
                    .all(|(x, y)| json_values_deep_equal(x, y))
        }
        (Value::Object(xm), Value::Object(ym)) => {
            xm.len() == ym.len()
                && xm
                    .iter()
                    .all(|(k, xv)| ym.get(k).is_some_and(|yv| json_values_deep_equal(xv, yv)))
        }
        _ => false,
    }
}

pub(super) fn to_instant_millis(value: &Value) -> Option<i64> {
    let unwrapped = unwrap_typed_wire_scalar(value).unwrap_or_else(|_| value.clone());
    match &unwrapped {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => {
            let trimmed = s.trim();
            if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
                return Some(dt.timestamp_millis());
            }
            // A year after 9999, as a row holds it and as JavaScript writes it.
            let signed = with_signed_year(trimmed);
            if let Ok(dt) = DateTime::parse_from_str(&signed, "%Y-%m-%dT%H:%M:%S%.f%#z") {
                return Some(dt.timestamp_millis());
            }
            // Postgres text timestamps such as "2026-01-02 03:04:05.123+00" or naive ISO UTC.
            let normalized = trimmed.replace(' ', "T");
            if let Ok(dt) = DateTime::parse_from_rfc3339(&normalized) {
                return Some(dt.timestamp_millis());
            }
            if let Ok(dt) = DateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S%.f%#z") {
                return Some(dt.timestamp_millis());
            }
            if let Ok(ndt) = NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S%.f") {
                return Some(ndt.and_utc().timestamp_millis());
            }
            if let Ok(nd) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
                return nd
                    .and_hms_opt(0, 0, 0)
                    .map(|ndt| ndt.and_utc().timestamp_millis());
            }
            None
        }
        _ => None,
    }
}

fn extract_id_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.trim().to_string()),
        Value::Object(map) => map
            .get("_id")
            .or_else(|| map.get("id"))
            .or_else(|| map.get("value"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string()),
        _ => None,
    }
}

fn to_finite_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

pub(super) fn extract_m2m_writes(
    table: &PgTableDescriptor,
    data: &mut PgRow,
) -> Result<Vec<M2mWrite>, DbError> {
    extract_m2m_writes_with_names(table, data).map(|(writes, _)| writes)
}

pub(super) fn extract_m2m_writes_with_names(
    table: &PgTableDescriptor,
    data: &mut PgRow,
) -> Result<(Vec<M2mWrite>, Vec<String>), DbError> {
    let mut writes = Vec::new();
    let mut names = Vec::new();
    let lists = table
        .relations()
        .iter()
        .filter(|rel| rel.relation_type == "many-to-many");
    for rel in lists {
        let rname = rel.property_name;
        let Some(val) = data.remove(rname) else {
            continue;
        };
        let arr = val.as_array().ok_or_else(|| {
            DbError::BadData(format!(
                "Relation '{rname}' on {} must be an array of IDs.",
                table.singular_name
            ))
        })?;
        let mut target_ids = Vec::with_capacity(arr.len());
        for item in arr {
            let uid = extract_list_entry_id(item).ok_or_else(|| {
                DbError::BadData(format!(
                    "Invalid ID inside relation '{rname}' on {}.",
                    table.singular_name
                ))
            })?;
            if !target_ids.contains(&uid) {
                target_ids.push(uid);
            }
        }
        if let Some(jt) = rel.join_table {
            let (src_col, dst_col) = join_table_columns(table, rel);
            writes.push(M2mWrite {
                join_table: jt.to_string(),
                src_col,
                dst_col,
                target_ids,
            });
            names.push(rname.to_string());
        }
    }
    Ok((writes, names))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::UpdateBy;
    use crate::metadata::find_table;
    use crate::props::WorkflowRunAsAudit;
    use crate::service::{
        InMemoryPgExecutor, RecordingAuditEmitter, RecordingRealtimeEmitter,
        RecordingWorkflowEmitter,
    };
    use std::sync::Arc;

    const P1: &str = "11111111-1111-4111-8111-111111111111";
    const P2: &str = "22222222-2222-4222-8222-222222222222";
    const U1: &str = "33333333-3333-4333-8333-333333333333";

    fn obj(v: Value) -> Map<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => Map::new(),
        }
    }

    #[test]
    fn value_change_helpers_cover_every_column_and_wire_type() -> Result<(), String> {
        // to_instant_millis
        let iso = to_instant_millis(&json!("2026-01-02T03:04:05.123Z")).ok_or("rfc3339")?;
        assert_eq!(
            to_instant_millis(&json!("2026-01-02 03:04:05.123+00")),
            Some(iso)
        );
        assert_eq!(
            to_instant_millis(&json!("2026-01-02 03:04:05.123")),
            Some(iso)
        );
        assert!(to_instant_millis(&json!("2026-01-02")).is_some());
        let far = to_instant_millis(&json!("+010000-01-01T04:59:00.000Z")).ok_or("signed")?;
        assert_eq!(
            to_instant_millis(&json!("10000-01-01T04:59:00+00:00")),
            Some(far)
        );
        assert_eq!(to_instant_millis(&json!(iso)), Some(iso));
        assert_eq!(to_instant_millis(&json!(1234.5)), Some(1234));
        assert_eq!(to_instant_millis(&json!("not-a-date")), None);
        assert_eq!(to_instant_millis(&Value::Null), None);

        // extract_id_text & to_finite_f64
        assert_eq!(extract_id_text(&json!(" abc ")), Some("abc".to_string()));
        assert_eq!(
            extract_id_text(&json!({ "id": " def " })),
            Some("def".to_string())
        );
        assert_eq!(
            extract_id_text(&json!({ "value": " ghi " })),
            Some("ghi".to_string())
        );
        assert_eq!(extract_id_text(&json!(5)), None);
        assert_eq!(to_finite_f64(&json!(3.5)), Some(3.5));
        assert_eq!(to_finite_f64(&json!(" 42 ")), Some(42.0));
        assert_eq!(to_finite_f64(&json!("nan")), None);
        assert_eq!(to_finite_f64(&json!(true)), None);

        // json_values_deep_equal & get_changed_custom_field_names
        assert!(json_values_deep_equal(&json!(1), &json!(1.0)));
        assert!(json_values_deep_equal(
            &json!([1, {"a": 2}]),
            &json!([1.0, {"a": 2.0}])
        ));
        assert!(!json_values_deep_equal(&json!([1]), &json!([1, 2])));
        assert!(!json_values_deep_equal(&json!({"a": 1}), &json!({"b": 1})));
        assert!(!json_values_deep_equal(&json!("1"), &json!(1)));
        assert_eq!(
            get_changed_custom_field_names(
                Some(&json!({"a": 1, "b": "x", "c": true})),
                Some(&json!({"a": 1.0, "b": "y", "d": 2}))
            ),
            vec!["b".to_string(), "c".to_string(), "d".to_string()]
        );

        // is_column_value_changed across bool, timestamp, uuid, numeric, jsonb, hashed, null
        let monitor = find_table("Monitor").ok_or("Monitor")?;
        let disabled_col = find_column(monitor, "disableActiveMonitoring");
        assert!(!is_column_value_changed(
            disabled_col,
            Some(&json!("t")),
            &json!(true)
        ));
        assert!(is_column_value_changed(
            disabled_col,
            Some(&json!(false)),
            &json!(true)
        ));
        let created_col = find_column(monitor, "createdAt");
        assert!(!is_column_value_changed(
            created_col,
            Some(&json!("2026-01-02 03:04:05.123+00")),
            &json!("2026-01-02T03:04:05.123Z")
        ));
        let proj_col = find_column(monitor, "projectId");
        assert!(!is_column_value_changed(
            proj_col,
            Some(&json!(P1)),
            &json!({ "_id": P1.to_uppercase() })
        ));
        let cf_col = find_column(monitor, "customFields");
        assert!(!is_column_value_changed(
            cf_col,
            Some(&json!({"k": 1})),
            &json!({"k": 1.0})
        ));
        let user_tbl = find_table("User").ok_or("User")?;
        let pw_col = find_column(user_tbl, "password");
        assert!(is_column_value_changed(
            pw_col,
            Some(&json!("a")),
            &json!("b")
        ));
        assert!(!is_column_value_changed(None, None, &Value::Null));
        assert!(is_column_value_changed(None, None, &json!("x")));

        // enforce_tenant_relation_matches_scalar
        let user_props = InteractionProps::for_user(U1, Some(P1));
        let mut same_proj = obj(json!({ "project": { "_id": P1 } }));
        enforce_tenant_relation_matches_scalar(monitor, &mut same_proj, &user_props)
            .map_err(|e| e.to_string())?;
        assert!(!same_proj.contains_key("project"));
        let mut wrong_proj = obj(json!({ "project": { "_id": P2 } }));
        assert!(
            enforce_tenant_relation_matches_scalar(monitor, &mut wrong_proj, &user_props).is_err()
        );

        // fill_id_columns_from_relations: create strips server-owned relation into fields_left_out;
        // update maps null relation to null FK.
        let mut left_out = Vec::new();
        let mut create_data = obj(json!({
            "createdByUser": { "_id": U1 },
            "currentMonitorStatus": { "_id": P2 }
        }));
        fill_id_columns_from_relations(
            monitor,
            &mut create_data,
            &user_props,
            DatabaseRequestType::Create,
            &mut left_out,
        );
        assert!(left_out.contains(&"createdByUser".to_string()));
        assert_eq!(create_data.get("currentMonitorStatusId"), Some(&json!(P2)));

        let mut update_data = obj(json!({ "currentMonitorStatus": null }));
        fill_id_columns_from_relations(
            monitor,
            &mut update_data,
            &user_props,
            DatabaseRequestType::Update,
            &mut left_out,
        );
        assert_eq!(
            update_data.get("currentMonitorStatusId"),
            Some(&Value::Null)
        );

        // extract_m2m_writes errors on non-array or invalid ID
        let mut bad_m2m = obj(json!({ "labels": "not-an-array" }));
        assert!(extract_m2m_writes(monitor, &mut bad_m2m).is_err());
        let mut bad_entry = obj(json!({ "labels": ["not-a-uuid"] }));
        assert!(extract_m2m_writes(monitor, &mut bad_entry).is_err());

        // valid_row_write_sql_columns ignores _id, updatedAt, empty expr, unknown col
        let mut sql_map = BTreeMap::new();
        sql_map.insert("_id".to_string(), "now()".to_string());
        sql_map.insert("updatedAt".to_string(), "now()".to_string());
        sql_map.insert("name".to_string(), "   ".to_string());
        sql_map.insert("description".to_string(), "'x'".to_string());
        sql_map.insert("nonExistent".to_string(), "1".to_string());
        assert_eq!(
            valid_row_write_sql_columns(monitor, &sql_map),
            vec!["description".to_string()]
        );

        // is_row_changing_before_write edge cases: Missing, Unread, cross-tenant, row_write_sql, list_changes
        let written = obj(json!({ "name": "A" }));
        let empty_spec = UpdateWriteSpec {
            written_scalars: &written,
            m2m_replacements: &[],
            m2m_prop_names: &[],
            list_changes: None,
            valid_row_sql_cols: &[],
            switch_stamps: &[],
            props: &user_props,
        };
        assert!(!is_row_changing_before_write(
            monitor,
            &UpdateDiffSnapshot {
                state: RowSnapshotState::Missing,
                m2m_before: BTreeMap::new(),
            },
            &empty_spec,
        ));
        assert!(is_row_changing_before_write(
            monitor,
            &UpdateDiffSnapshot {
                state: RowSnapshotState::Unread,
                m2m_before: BTreeMap::new(),
            },
            &empty_spec,
        ));
        assert!(!is_row_changing_before_write(
            monitor,
            &UpdateDiffSnapshot {
                state: RowSnapshotState::Found(obj(json!({ "projectId": P2, "name": "B" }))),
                m2m_before: BTreeMap::new(),
            },
            &empty_spec,
        ));
        let sql_cols = vec!["description".to_string()];
        let sql_spec = UpdateWriteSpec {
            valid_row_sql_cols: &sql_cols,
            ..empty_spec
        };
        assert!(is_row_changing_before_write(
            monitor,
            &UpdateDiffSnapshot {
                state: RowSnapshotState::Found(obj(json!({ "projectId": P1, "name": "A" }))),
                m2m_before: BTreeMap::new(),
            },
            &sql_spec,
        ));
        Ok(())
    }

    /// Every audit entry of a workflow step's change says what the workflow ran as, and with whose
    /// permissions (`AuditLogRecorder`, #9766); nobody else's entry does.
    #[tokio::test]
    async fn an_audit_event_says_what_the_workflow_that_made_the_change_ran_as(
    ) -> Result<(), String> {
        let audit = Arc::new(RecordingAuditEmitter::default());
        let service = PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig {
                audit_emitter: Some(audit.clone()),
                ..PgServiceConfig::default()
            },
        );
        let monitor = find_table("Monitor").ok_or("Monitor")?;
        let ran_as = WorkflowRunAsAudit {
            run_as: "CustomRole".to_string(),
            custom_role_name: Some("Deploy Bot".to_string()),
            given_by_user_id: Some(U1.to_string()),
            given_by_api_key_id: None,
            given_by_name: Some("Alice Admin".to_string()),
        };
        let step = InteractionProps {
            workflow_id: Some(P2.to_string()),
            workflow_name: Some("Rotate keys".to_string()),
            workflow_run_as_audit: Some(ran_as.clone()),
            ..InteractionProps::root()
        };
        // The record of a Run As with no workflow beside it is nobody's.
        let no_workflow = InteractionProps {
            workflow_id: None,
            ..step.clone()
        };
        for (props, expected) in [
            (&step, Some(&ran_as)),
            (&no_workflow, None),
            (&InteractionProps::root(), None),
        ] {
            let (events_before, updates_before) = (audit.events().len(), audit.updates().len());
            let created = service
                .create(
                    monitor,
                    obj(json!({ "projectId": P1, "name": "Web" })),
                    props,
                    Vec::new(),
                )
                .await
                .map_err(|e| e.to_string())?;
            let id = created
                .record
                .get("_id")
                .and_then(Value::as_str)
                .and_then(|id| Uuid::parse_str(id).ok())
                .ok_or("monitor id")?;
            service
                .update_one_by_id(monitor, id, obj(json!({ "name": "API" })), None, props)
                .await
                .map_err(|e| e.to_string())?;
            service
                .delete_one_by_id(monitor, id, false, props)
                .await
                .map_err(|e| e.to_string())?;
            let mut events = audit.events().split_off(events_before);
            let updates = audit.updates().split_off(updates_before);
            events.extend(updates.into_iter().map(|update| update.event));
            let operations: Vec<&str> = events
                .iter()
                .map(|event| event.operation.as_str())
                .collect();
            assert_eq!(operations, ["create", "delete", "update"]);
            for event in &events {
                assert_eq!(event.workflow_run_as_audit.as_ref(), expected, "{event:?}");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn audit_workflow_realtime_helpers_and_compute_row_update_changes() -> Result<(), String>
    {
        let audit = Arc::new(RecordingAuditEmitter::default());
        let wf = Arc::new(RecordingWorkflowEmitter::default());
        let rt = Arc::new(RecordingRealtimeEmitter::default());
        let service = PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig {
                audit_emitter: Some(audit.clone()),
                workflow_emitter: Some(wf.clone()),
                realtime_emitter: Some(rt.clone()),
                ..PgServiceConfig::default()
            },
        );
        let monitor = find_table("Monitor").ok_or("Monitor")?;
        let root = InteractionProps::root();
        let created = service
            .create(
                monitor,
                obj(json!({ "projectId": P1, "name": "Web" })),
                &root,
                Vec::new(),
            )
            .await
            .map_err(|e| e.to_string())?;
        let mon_id = Uuid::parse_str(
            created
                .record
                .get("_id")
                .and_then(Value::as_str)
                .ok_or("mon id")?,
        )
        .map_err(|e| e.to_string())?;

        // record_in_audit_log, record_update_in_audit_log, record_rules_switched_off
        let p1_uuid = Uuid::parse_str(P1).map_err(|e| e.to_string())?;
        service
            .record_in_audit_log(
                monitor,
                DatabaseRequestType::Update,
                &mon_id.to_string(),
                Some(P1),
                &root,
            )
            .await;
        service
            .record_update_in_audit_log(monitor, mon_id, p1_uuid, &root)
            .await;
        service
            .record_rules_switched_off(
                &[
                    rule_emptied_limits::RuleNotedByDelete {
                        rule_table: "Monitor",
                        rule_id: mon_id,
                        project_id: None,
                        was_enabled: Some(true),
                        emptied_limits_before: Value::Null,
                        emptied_limits_written: Vec::new(),
                    },
                    rule_emptied_limits::RuleNotedByDelete {
                        rule_table: "NonExistentTable",
                        rule_id: mon_id,
                        project_id: Some(p1_uuid),
                        was_enabled: Some(true),
                        emptied_limits_before: Value::Null,
                        emptied_limits_written: Vec::new(),
                    },
                ],
                &root,
            )
            .await;
        assert!(audit.events().len() >= 3);
        // The rule's switch and its note, from what they were: named, for the note is a column
        // only OneUptime writes. A table that is none is passed over.
        let switched_off = audit.updates();
        assert_eq!(switched_off.len(), 1);
        assert_eq!(switched_off[0].event.record_id, mon_id.to_string());
        assert_eq!(
            Value::Object(switched_off[0].before.clone()),
            json!({ "isEnabled": true, "emptiedLimits": null })
        );
        assert_eq!(
            Value::Object(switched_off[0].after.clone()),
            json!({ "isEnabled": false, "emptiedLimits": [] })
        );
        assert_eq!(
            switched_off[0].include_columns,
            ["isEnabled", "emptiedLimits"]
        );

        // start_workflows_watching: empty columns skipped, missing row skipped, existing row emits
        let before_wf = wf.events().len();
        service
            .start_workflows_watching(monitor, mon_id, Some(P1.to_string()), &[])
            .await;
        service
            .start_workflows_watching(monitor, Uuid::new_v4(), Some(P1.to_string()), &["name"])
            .await;
        assert_eq!(wf.events().len(), before_wf);
        service
            .start_workflows_watching(monitor, mon_id, Some(P1.to_string()), &["name"])
            .await;
        assert_eq!(wf.events().len(), before_wf + 1);
        assert!(wf.events()[before_wf].heard_only_where_watched);

        // start_workflows_of_create: the create of a row that was held back until now.
        let note_table = find_table("IncidentPublicNote").ok_or("IncidentPublicNote")?;
        service
            .start_workflows_of_create(note_table, mon_id, Some(P1.to_string()))
            .await;
        let created = wf.events().pop().ok_or("the create")?;
        assert_eq!(
            (created.table_name.as_str(), created.trigger.as_str()),
            ("IncidentPublicNote", "on-create")
        );
        assert_eq!(created.record_id, mon_id.to_string());
        assert_eq!(created.tenant_id.as_deref(), Some(P1));

        // decide_realtime_before_delete empty vs non-empty, decide_realtime_before_update empty vs written
        assert!(service
            .decide_realtime_before_delete(monitor, &[], &HashMap::new(), &root)
            .await
            .is_none());
        let _ = service
            .decide_realtime_before_delete(monitor, &[mon_id], &HashMap::new(), &root)
            .await;
        let empty_ub = UpdateBy::new(Map::new(), Map::new(), root.clone());
        assert!(service
            .decide_realtime_before_update(monitor, &[], &empty_ub, &[])
            .await
            .is_none());
        let mut lc = ListChanges::new();
        lc.insert(
            "labels".to_string(),
            ListChange {
                add: vec![Uuid::new_v4()],
                remove: Vec::new(),
            },
        );
        let mut ub = UpdateBy::new(Map::new(), obj(json!({ "name": "New" })), root.clone());
        ub.list_changes = Some(lc);
        let _ = service
            .decide_realtime_before_update(
                monitor,
                &[(P1.to_string(), vec![mon_id.to_string()])],
                &ub,
                &["description".to_string()],
            )
            .await;

        // announce_create missing row -> Ok(None), existing row -> Ok(Some) + emits audit/workflow/realtime
        assert!(service
            .announce_create(
                monitor,
                Uuid::new_v4(),
                CreateBy::new(Map::new(), root.clone())
            )
            .await
            .map_err(|e| e.to_string())?
            .is_none());
        let announced = service
            .announce_create(monitor, mon_id, CreateBy::new(Map::new(), root.clone()))
            .await
            .map_err(|e| e.to_string())?;
        assert!(announced.is_some());
        Ok(())
    }
}
