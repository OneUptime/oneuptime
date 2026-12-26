//! The audit log's entry of a change, queued in the transaction that writes the change: no record
//! is changed without one, whatever fails next. The entry is worked out here, of what the write is
//! about to do; what the change then came to is told once it is written
//! ([`super::AuditEmitter::record`]).

use super::audit_changes::{audit_log_include_columns, told_update, AuditedChange, ChangedRow};
use super::events_and_diff::{
    changed_lists, changed_scalars, PreparedRowUpdate, UpdateDiffSnapshot, UpdateWriteSpec,
};
use super::{AuditEvent, PgRow, PgService, ToldChange};
use crate::hooks::UpdateBy;
use crate::job_with_record::JobWithRecord;
use crate::props::{DatabaseRequestType, InteractionProps};
use ou_schema_ir::PgTableDescriptor;
use uuid::Uuid;

impl PgService {
    /// The job that stores the entry of the create by `props` of the record `row`, which is made
    /// with `lists`. None where no entry is kept of it.
    pub(super) async fn entry_owed_of_create(
        &self,
        table: &'static PgTableDescriptor,
        (record_id, row): (Uuid, &PgRow),
        lists: &PgRow,
        props: &InteractionProps,
    ) -> Option<JobWithRecord> {
        let emitter = self.audit_emitter_of(table)?;
        let tenant_id = Self::event_tenant_id(table, row, props);
        let op = DatabaseRequestType::Create;
        let event =
            AuditEvent::of_write(table, op, &record_id.to_string(), tenant_id.clone(), props);
        if !emitter.keeps_entry_of(&event).await {
            return None;
        }
        let lists = self
            .lists_told(table, tenant_id.as_deref(), lists.clone())
            .await;
        let change = ToldChange::Create(event, lists);
        emitter.owed_entry(&change, Some(row)).await
    }

    /// Works out the entry of each of the `rows` that `update_by` is about to change, to be queued
    /// with that row ([`PreparedRowUpdate::owed`]).
    pub(super) async fn owe_entries_of_update(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &UpdateBy,
        patch: &PgRow,
        spec: &UpdateWriteSpec<'_>,
        rows: &mut [PreparedRowUpdate],
    ) {
        let Some(emitter) = self.audit_emitter_of(table) else {
            return;
        };
        let included = audit_log_include_columns(table, update_by);
        for row in rows.iter_mut().filter(|row| row.pre_write_changed) {
            let Some(before) = &row.before else {
                continue;
            };
            let tenant_id =
                Self::event_tenant_id(table, patch, spec.props).or_else(|| before.tenant_id(table));
            let op = DatabaseRequestType::Update;
            let record_id = row.id.to_string();
            let event = AuditEvent::of_write(table, op, &record_id, tenant_id.clone(), spec.props);
            if !emitter.keeps_entry_of(&event).await {
                continue;
            }
            let project = tenant_id.and_then(|id| Uuid::parse_str(&id).ok());
            let change = self.change_to_come(table, before, spec, project).await;
            let change = told_update(event, change, included.clone());
            row.owed = emitter.owed_entry(&change, None).await;
        }
    }

    /// What an update is about to change in the row it found as `before`, in the project
    /// `project`. What the database works out itself is not known yet.
    async fn change_to_come(
        &self,
        table: &'static PgTableDescriptor,
        before: &UpdateDiffSnapshot,
        spec: &UpdateWriteSpec<'_>,
        project: Option<Uuid>,
    ) -> Option<AuditedChange> {
        let columns = changed_scalars(table, before, spec).into_iter();
        let columns = columns.filter_map(|column| {
            let written = spec.written_scalars.get(&column)?.clone();
            Some((column, written))
        });
        self.audited_change(ChangedRow {
            table,
            before,
            written: spec.written_scalars,
            columns: columns.collect(),
            lists: &changed_lists(table, before, spec),
            project,
        })
        .await
    }

    /// Each of the `deletes` that are about to be made in `table`, with the job that stores its
    /// entry, to be queued with it.
    pub(super) async fn owe_entries_of_delete(
        &self,
        table: &PgTableDescriptor,
        deletes: Vec<ToldChange>,
    ) -> Vec<(ToldChange, Option<JobWithRecord>)> {
        let mut owed = Vec::with_capacity(deletes.len());
        let Some(emitter) = self.audit_emitter_of(table) else {
            return owed;
        };
        for change in deletes {
            let entry = if emitter.keeps_entry_of(change.event()).await {
                emitter.owed_entry(&change, None).await
            } else {
                None
            };
            owed.push((change, entry));
        }
        owed
    }

    /// Takes the entry of a change that came to nothing off the queue.
    pub(super) async fn forget_entry(&self, owed: Option<&JobWithRecord>) {
        let (Some(owed), Some(pool)) = (owed, self.primary_pool()) else {
            return;
        };
        if let Err(error) = owed.take_back(pool).await {
            tracing::warn!(%error, "The audit log will tell of a change that came to nothing");
        }
    }
}
