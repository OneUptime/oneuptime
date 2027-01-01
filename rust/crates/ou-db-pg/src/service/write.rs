//! Update, delete, list-move, and user/switch attribution write pipelines.

use super::audit_changes::{audit_log_include_columns, AuditedChange};
use super::list_entries::EntryWrites;
use super::*;
use crate::archived_picks;
use crate::custom_field_files::FilesLetGo;
use crate::empty_values::{read_emptied_settings, read_empty_lists};
use crate::file_references;
use crate::heap_future::boxed;
use crate::hooks::{
    id_query, DeleteBy, FailedStatement, HookContext, ModelHooks, OnDelete, OnUpdate, UpdateBy,
    WriteStep,
};
use crate::id_values::{make_ids_one_text, refuse_values_that_are_no_id};
use crate::job_with_record::JobWithRecord;
use crate::longest_texts::{cut_longer_texts, refuse_longer_texts};
use crate::metadata::{find_column, keeps_its_value_when_sent_empty, list_order_spec};
use crate::named_records::AskedOfUpdate;
use crate::project_references::{self, RefusedRecords};
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::query::{
    clean_nul_write_columns, compile_delete, compile_update, compile_update_with_row_sql,
    single_pk_lookup_id, stringify_json_text_columns, ScopePredicate, ScopedQueryBranch,
};
use crate::record_actor::{
    refuse_nothing_to_change, stamp_last_change, take_out_what_oneuptime_says,
    LAST_MODIFIED_COLUMNS,
};
use crate::record_privacy::{
    narrows_writes, private_parent_write_reason, private_record_columns, write_narrowing,
    write_reach, PrivateRecordCondition, PrivateRecordKind, ServiceRequest, PRIVATE_WRITE_REASON,
};
use crate::rule_emptied_limits;
use crate::stored_boolean::{
    make_switches_booleans, refuse_values_no_switch_stores, to_stored_boolean,
};
use crate::table_permission::written_on_others_refusal;
use crate::typed_columns::{read_typed_values, store_typed_values};
use crate::unique_constraints::{
    is_numbers_taken_name, unique_when_required_spec, FREE_NAME_ATTEMPTS,
};
use crate::unknown_choices::unknown_choices_sent;
use crate::writes_with_record::WritesWithRecord;
use chrono::{SecondsFormat, Utc};
use futures::future::BoxFuture;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// A row an update wrote.
struct WrittenRow {
    id: Uuid,
    /// What that changed of it, for the audit log and the open pages.
    report: Option<RowUpdateChange>,
    /// The same for the workflows, where one waits for it.
    awaited: Option<WorkflowChange>,
    /// The job that stores the audit log's entry of it, queued with it.
    owed: Option<JobWithRecord>,
}

struct UpdateRowEvents<'a> {
    table: &'static PgTableDescriptor,
    patch: &'a PgRow,
    props: &'a InteractionProps,
    written: Vec<WrittenRow>,
    track_realtime: bool,
    readers_before: Option<RealtimeWriteDecision>,
    audit_log_include_columns: Vec<String>,
}

/// An update that its checks and its hooks before the write let through.
pub(super) struct CheckedUpdate<'b> {
    /// The update as the hooks left it, and what they carry forward.
    pub(super) on_update: &'b mut OnUpdate,
    /// The rows it writes.
    pub(super) branches: Vec<ScopedQueryBranch>,
    /// What it does to the lists it changes by their entries.
    pub(super) entry_writes: EntryWrites,
    /// The files its rows' custom fields let go of.
    pub(super) files_let_go: FilesLetGo,
    /// The name OneUptime picked for the row it renames, before it was numbered, with the column
    /// that holds it.
    numbered_from: Option<(&'static str, Value)>,
}

/// An update that is ready to write its rows: what is written to them, what they were before, and
/// who is told.
pub(super) struct UpdateToWrite<'u> {
    table: &'static PgTableDescriptor,
    update_by: Cow<'u, UpdateBy>,
    /// What is written, readable, with who changed it and when.
    patch: PgRow,
    /// The same as it is stored.
    stored_patch: PgRow,
    /// What the caller and the hooks wrote of it, without OneUptime's stamps.
    written_scalars: PgRow,
    m2m_replacements: Vec<M2mWrite>,
    m2m_prop_names: Vec<String>,
    switch_stamps: Vec<SwitchAttributionStamp>,
    valid_row_sql_cols: Vec<String>,
    is_change_of_a_caller: bool,
    switches_rule_on: bool,
    /// The name it gives one of its rows, held until that row is written, where the project
    /// requires unique names.
    name: Option<RequiredName>,
    /// The rows still to write.
    pub(super) rows: Vec<PreparedRowUpdate>,
    /// The projects of its rows.
    record_tenants: Vec<String>,
    before_published: HashMap<Uuid, HashSet<String>>,
    readers_before: Option<RealtimeWriteDecision>,
    track_realtime: bool,
    track_audit: bool,
    /// The files its rows' custom fields let go of ([`CheckedUpdate::files_let_go`]).
    pub(super) files_let_go: FilesLetGo,
    /// The rows it wrote.
    written: Vec<WrittenRow>,
}

impl UpdateToWrite<'_> {
    fn spec(&self) -> UpdateWriteSpec<'_> {
        UpdateWriteSpec {
            written_scalars: &self.written_scalars,
            m2m_replacements: &self.m2m_replacements,
            m2m_prop_names: &self.m2m_prop_names,
            list_changes: self.update_by.list_changes.as_ref(),
            valid_row_sql_cols: &self.valid_row_sql_cols,
            switch_stamps: &self.switch_stamps,
            props: &self.update_by.props,
        }
    }

    /// The write of `row`, one of its rows. Node's `keepSwitchAttributionOfUnturnedRow` and
    /// `getRowWrite` (`lastModified`, #10290):
    /// - If a row's switch is already in the target state, drop the stamped switch attribution
    ///   columns so existing `archivedAt` / `archivedByUserId` timestamps stay.
    /// - If the write leaves the row unchanged, drop who last changed it, and when, too.
    pub(super) fn request(&self, row: &PreparedRowUpdate) -> Result<UpdateExecRequest, DbError> {
        let update_by = &self.update_by;
        let mut patch = self.stored_patch.clone();
        trim_unchanged_row_patch(
            &mut patch,
            row.before.as_ref(),
            &self.switch_stamps,
            &self.written_scalars,
            &update_by.row_write_sql,
            self.is_change_of_a_caller && !row.pre_write_changed,
        );
        let compiled = compile_update_with_row_sql(
            self.table,
            &row.branches,
            &patch,
            &update_by.row_write_sql,
            &update_by.props,
        )?;
        Ok(UpdateExecRequest {
            table: self.table,
            compiled,
            branches: row.branches.clone(),
            patch,
            m2m_replacements: self.m2m_replacements.clone(),
            list_changes: update_by.list_changes.clone(),
            limits: (self.name.iter())
                .filter(|name| name.renamed == Some(row.id))
                .map(RequiredName::as_limit)
                .chain(update_by.limits.get(&row.id).into_iter().flatten().cloned())
                .collect(),
            job: update_by.jobs.get(&row.id).cloned(),
            writes: (update_by.writes.iter())
                .map(|writes| (row.id, Arc::clone(writes)))
                .collect(),
            awaited: row.awaited.clone(),
            entries: row.owed.iter().cloned().collect(),
            props: update_by.props.clone(),
        })
    }
}

impl PgService {
    /// Updates a single record by `_id` with `UpdatePermission`, optional `ListChanges`,
    /// `MONOTONIC_UPDATED_AT_SQL`, `UserAttribution`, encryption/hashing, hooks, and emitters.
    pub fn update_one_by_id(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        raw_data: PgRow,
        list_changes: Option<ListChanges>,
        props: &InteractionProps,
    ) -> BoxFuture<'_, Result<u64, DbError>> {
        let mut update_by = UpdateBy::by_id(id, raw_data, props.clone());
        update_by.list_changes = list_changes;
        self.update_by(table, update_by)
    }

    /// Node's `updateOneBy`: a conditional update of the first row `query` names - its equality
    /// conditions held in the row's `UPDATE`, a soft-deleted row never matching - with the
    /// table's hooks run as `update_by` runs them. Returns how many rows it wrote: none when no
    /// row matches, or when the row moved on (a `version` the query names, say) before its write
    /// could hold it there; the success hooks then run for no row.
    pub fn update_one_by(
        &self,
        table: &'static PgTableDescriptor,
        query: Map<String, Value>,
        data: PgRow,
        props: &InteractionProps,
    ) -> BoxFuture<'_, Result<u64, DbError>> {
        let mut update_by = UpdateBy::new(query, data, props.clone());
        update_by.limit = 1;
        self.update_by(table, update_by)
    }

    /// Node's `updateBy`: updates the rows an `UpdateBy` names, each by its id, with the
    /// table's hooks run where `DatabaseService` runs them (see `ModelHooks`). Returns how
    /// many rows it changed.
    pub fn update_by(
        &self,
        table: &'static PgTableDescriptor,
        update_by: UpdateBy,
    ) -> BoxFuture<'_, Result<u64, DbError>> {
        Box::pin(async move {
            let hooks = self.hooks_for(table.table_name);
            let ctx = HookContext {
                service: self,
                table,
            };
            let mut handed_back = None;
            let mut statement = FailedStatement::AROUND_WRITE;
            let result = boxed(|| {
                self.update_pipeline(ctx, hooks, update_by, &mut handed_back, &mut statement)
            })
            .await;
            if let (Err(error), Some(hooks)) = (&result, hooks) {
                hooks
                    .on_update_error(ctx, error, handed_back.as_mut(), statement)
                    .await;
            }
            result
        })
    }

    async fn update_pipeline(
        &self,
        ctx: HookContext<'_>,
        hooks: Option<&dyn ModelHooks>,
        update_by: UpdateBy,
        handed_back: &mut Option<OnUpdate>,
        statement: &mut FailedStatement,
    ) -> Result<u64, DbError> {
        let hooks = hooks.filter(|_| !update_by.props.ignore_hooks);
        let checked = boxed(|| self.check_update(ctx, hooks, update_by, handed_back)).await?;
        let Some(CheckedUpdate {
            on_update,
            branches,
            entry_writes,
            files_let_go,
            numbered_from,
        }) = checked
        else {
            return Ok(0);
        };
        let mut tries = 0;
        let updated_ids = loop {
            tries += 1;
            let row_write = (
                entry_writes.by_entry(&on_update.update_by),
                files_let_go.clone(),
            );
            let written =
                boxed(|| self.write_update(ctx.table, &branches, row_write, statement)).await;
            let has_lost_its_name = matches!(written, Err(DbError::NameTaken { .. }))
                && statement.failed_step == WriteStep::Write
                && tries < FREE_NAME_ATTEMPTS;
            let Some((column, picked)) = numbered_from.as_ref().filter(|_| has_lost_its_name)
            else {
                break written?;
            };
            // Another write got the name that OneUptime picked: it takes the next free number.
            *statement = FailedStatement::AROUND_WRITE;
            let update_by = &mut on_update.update_by;
            update_by.data.insert((*column).to_string(), picked.clone());
            boxed(|| self.number_name_of_update(ctx.table, &branches, update_by)).await?;
        };

        if let Some(hooks) = hooks {
            hooks
                .on_update_success(ctx, on_update, &updated_ids)
                .await?;
        }
        Ok(updated_ids.len() as u64)
    }

    /// What comes before the write of an update: its checks, and its hooks as far as they run
    /// before it. `None` when there is no row that its caller may write.
    pub(super) async fn check_update<'b>(
        &self,
        ctx: HookContext<'_>,
        hooks: Option<&dyn ModelHooks>,
        mut update_by: UpdateBy,
        handed_back: &'b mut Option<OnUpdate>,
    ) -> Result<Option<CheckedUpdate<'b>>, DbError> {
        let table = ctx.table;
        let taken_out = take_out_what_oneuptime_says(table, &mut update_by.data, &update_by.props);
        // Node's coerceBooleanColumns: every switch as it will be stored, before any check, plan
        // or hook reads one.
        make_switches_booleans(table, &mut update_by.data);
        read_typed_values(table, &mut update_by.data)?;
        // And every ID, which a check reads in fewer spellings than the database.
        make_ids_one_text(table, &mut update_by.data)?;
        read_empty_lists(table, &mut update_by.data);
        RbacEngine::assert_credential_can_write(&update_by.props, DatabaseRequestType::Update)?;
        boxed(|| self.assert_product_is_on_for_write(table, &update_by.props)).await?;
        let privacy = privacy_narrowing(table, &update_by.props, ServiceRequest::Update);
        update_by.narrowed_by.extend(privacy);
        enforce_tenant_relation_matches_scalar(table, &mut update_by.data, &update_by.props)?;
        // An update takes out no relation, so it leaves out nothing more.
        fill_id_columns_from_relations(
            table,
            &mut update_by.data,
            &update_by.props,
            DatabaseRequestType::Update,
            &mut Vec::new(),
        )?;
        // Lists changed by their entries are whole for every check and hook from here on; only
        // the row's write is by entry.
        let entry_writes = match update_by.list_changes.take() {
            Some(changes) => {
                update_by.entries_sent.clone_from(&changes);
                boxed(|| self.send_lists_whole(table, &mut update_by, changes)).await?
            }
            None => EntryWrites::default(),
        };
        // Read off what the caller sent, before a hook adds to it.
        let picks = archived_picks::picks_of(table, &update_by.data, &update_by.props);
        let unknown_choices = unknown_choices_sent(table, &update_by.data, &update_by.props);
        // Node's ProjectReferencesService.onBeforeUpdate runs as the table's hooks do.
        let checks_references =
            !update_by.props.ignore_hooks && project_references::checks_references(table);
        let (on_update, checked) = if hooks.is_some() || checks_references {
            // Node's `DatabaseService._updateBy` (#14197): check query/table/billing/edition
            // permissions and refuse system-only columns (`ColumnsOnlyOneUptimeWrites`) before
            // hooks see the write, then run `on_before_update`, then run column-level update
            // permissions (`check_update_permission`) on what the hooks leave.
            let pre_query = self.config.rbac.check_query_permissions(
                table,
                &update_by.query,
                None,
                None,
                &update_by.props,
                DatabaseRequestType::Update,
                Some(&update_by.data),
            )?;
            boxed(|| self.hold_to_reach_of_fields(table, &mut update_by, &pre_query.branches))
                .await?;
            refuse_nothing_to_change(&taken_out, &update_by)?;
            refuse_values_no_switch_stores(table, &update_by.data)?;
            boxed(|| self.refuse_new_unknown_time_zones(table, &update_by, &pre_query.branches))
                .await?;
            self.config.rbac.check_update_system_columns(
                table,
                &update_by.data,
                &update_by.props,
            )?;
            refuse_values_that_are_no_id(table, &update_by.data, &[])?;
            let parents =
                boxed(|| self.check_parents_of_update(ctx, hooks, &update_by, &pre_query.branches))
                    .await?;
            // A change of the labels a record carries leaves it within its editor's permission to
            // change it (UpdateScopePermission).
            let labels = boxed(|| {
                self.check_update_label_scope(table, &update_by, &pre_query.branches, None)
            })
            .await?;
            // Node's CreateScopePermission.checkOwnedUpdate: the parent it names, if it names one.
            boxed(|| self.check_owned_update(table, &update_by.data, &update_by.props)).await?;
            // The hooks run for the rows the caller may write, and for none when there are none.
            let branches = pre_query.branches;
            let kept = boxed(|| self.keep_rows_caller_writes(table, &mut update_by, branches));
            if !kept.await? {
                return Ok(None);
            }
            let named = boxed(|| self.check_names_of_update(ctx, hooks, &update_by)).await?;
            normalize_bytea_base64_for_hooks(table, &mut update_by.data);
            // The records the update names are the project's, before the table's own hook.
            boxed(|| project_references::check_update(ctx, hooks, &mut update_by)).await?;
            let on_update = match hooks {
                Some(hooks) => handed_back.insert(hooks.on_before_update(ctx, update_by).await?),
                None => handed_back.insert(OnUpdate::new(update_by)),
            };
            // What a hook set, too, for everything that reads the write from here on.
            make_switches_booleans(table, &mut on_update.update_by.data);
            make_ids_one_text(table, &mut on_update.update_by.data)?;
            read_empty_lists(table, &mut on_update.update_by.data);
            read_emptied_settings(table, &mut on_update.update_by.data);
            // Node's checkUpdateQueryPermissions: the update as the hooks leave it, including
            // column-level update permissions and `@OwnerOnlyColumn`.
            let update_by = &on_update.update_by;
            let checked = self.config.rbac.check_update_columns(
                table,
                &update_by.query,
                &update_by.data,
                &update_by.props,
            )?;
            boxed(|| self.check_owned_update(table, &update_by.data, &update_by.props)).await?;
            // And what the hooks changed of either (checkUpdateParentsAfterHooks,
            // checkUpdateNamedRecordsAfterHooks).
            boxed(|| self.check_update_parents(table, update_by, &checked.branches, &parents))
                .await?;
            boxed(|| {
                self.check_update_label_scope(table, update_by, &checked.branches, Some(&labels))
            })
            .await?;
            // And the records the hooks named besides.
            boxed(|| self.check_records_named_by_update(table, update_by, named.as_ref())).await?;
            // And a part it names is one of the parent each row has.
            boxed(|| self.check_parts_named_by_update(table, update_by, &checked.branches)).await?;
            (on_update, checked)
        } else {
            read_emptied_settings(table, &mut update_by.data);
            let mut checked = self.config.rbac.check_update_columns(
                table,
                &update_by.query,
                &update_by.data,
                &update_by.props,
            )?;
            boxed(|| self.hold_to_reach_of_fields(table, &mut update_by, &checked.branches))
                .await?;
            let written = &update_by.data;
            checked.data.retain(|name, _| written.contains_key(name));
            refuse_nothing_to_change(&taken_out, &update_by)?;
            refuse_values_no_switch_stores(table, &update_by.data)?;
            refuse_values_that_are_no_id(table, &update_by.data, &[])?;
            boxed(|| self.refuse_new_unknown_time_zones(table, &update_by, &checked.branches))
                .await?;
            boxed(|| self.check_parents_of_update(ctx, hooks, &update_by, &checked.branches))
                .await?;
            // A change of the labels a record carries leaves it within its editor's permission to
            // change it (UpdateScopePermission).
            boxed(|| self.check_update_label_scope(table, &update_by, &checked.branches, None))
                .await?;
            // Node's CreateScopePermission.checkOwnedUpdate: the parent it names, if it names one.
            boxed(|| self.check_owned_update(table, &update_by.data, &update_by.props)).await?;
            boxed(|| self.check_names_of_update(ctx, hooks, &update_by)).await?;
            boxed(|| self.check_parts_named_by_update(table, &update_by, &checked.branches))
                .await?;
            (handed_back.insert(OnUpdate::new(update_by)), checked)
        };
        on_update.update_by.data = checked.data;
        let mut branches = checked.branches;
        let checked_query = on_update.update_by.query.clone();
        if let Some(hooks) = hooks {
            hooks
                .on_before_update_unique_check(ctx, &mut on_update.update_by)
                .await?;
            hooks
                .on_update_permitted(ctx, &mut on_update.update_by)
                .await?;
        }
        boxed(|| self.refuse_archived_picks_of_update(table, &picks, &mut on_update.update_by))
            .await?;
        // The files its custom fields name are the project's, each stored as the file says it is.
        let files_let_go =
            boxed(|| self.store_files_of_update(table, &mut on_update.update_by)).await?;
        // A check that held the update to the rows it read (find_rows_and_hold_update_to_them)
        // holds the write to them too.
        if on_update.update_by.query != checked_query {
            let update_by = &on_update.update_by;
            branches = self
                .config
                .rbac
                .check_query_permissions(
                    table,
                    &update_by.query,
                    None,
                    None,
                    &update_by.props,
                    DatabaseRequestType::Update,
                    Some(&update_by.data),
                )?
                .branches;
        }
        if !on_update.update_by.server_set_columns.is_empty() {
            on_update
                .update_by
                .data
                .extend(on_update.update_by.server_set_columns.clone());
        }
        let update_by = &on_update.update_by;
        boxed(|| self.refuse_new_unknown_choices(table, &unknown_choices, update_by, &branches))
            .await?;
        let update_by = &mut on_update.update_by;
        stringify_json_text_columns(table, &mut update_by.data);
        clean_nul_write_columns(table, &mut update_by.data);
        refuse_longer_texts(table, &update_by.data, &update_by.props)?;
        store_typed_values(table, &mut update_by.data, true)?;
        if self.executor.enforces_required_fields() {
            check_emptied_fields(table, &on_update.update_by.data)?;
        }

        let branches = narrowed(branches, &on_update.update_by.narrowed_by);
        let update_by = &mut on_update.update_by;
        let numbered_from =
            boxed(|| self.number_name_of_update(table, &branches, update_by)).await?;
        Ok(Some(CheckedUpdate {
            on_update,
            branches,
            entry_writes,
            files_let_go,
            numbered_from,
        }))
    }

    /// Gives a record that OneUptime renames for the person the next free numbered name, when its
    /// own is taken (`RequiredUniqueNames.holdNameOnUpdate`, `numbersTakenName`). Returns the
    /// name as it was picked, with the column that holds it.
    async fn number_name_of_update(
        &self,
        table: &'static PgTableDescriptor,
        branches: &[ScopedQueryBranch],
        update_by: &mut UpdateBy,
    ) -> Result<Option<(&'static str, Value)>, DbError> {
        let UpdateBy {
            data,
            props,
            misc_data_props,
            ..
        } = update_by;
        if props.ignore_hooks || !is_numbers_taken_name(misc_data_props) {
            return Ok(None);
        }
        let Some(row_id) = single_pk_lookup_id(branches) else {
            return Ok(None);
        };
        let picked = unique_when_required_spec(table.table_name)
            .and_then(|spec| Some((spec.column, data.get(spec.column)?.clone())));
        boxed(|| self.number_taken_name(table, data, props, Some(row_id))).await?;
        Ok(picked)
    }

    /// Writes `update_by` to the rows `branches` reach, each by its id, and tells the audit
    /// log, workflows and open pages of each row it changes. Returns the rows it changed.
    async fn write_update(
        &self,
        table: &'static PgTableDescriptor,
        branches: &[ScopedQueryBranch],
        (update_by, files_let_go): (Cow<'_, UpdateBy>, FilesLetGo),
        statement: &mut FailedStatement,
    ) -> Result<Vec<Uuid>, DbError> {
        let mut update = boxed(|| self.prepare_update(table, branches, update_by)).await?;
        update.files_let_go = files_let_go;
        for row in std::mem::take(&mut update.rows) {
            let request = update.request(&row)?;
            *statement = FailedStatement::write(true);
            let affected = match self.executor.update(&request).await {
                Ok(affected) => affected,
                Err(error) => {
                    // The rows written before this one stay written.
                    if !update.written.is_empty() {
                        self.tell_of_written_rows(
                            table,
                            &update.record_tenants,
                            columns_written(&update.update_by),
                        )
                        .await;
                        boxed(|| self.delete_unheld_files(&update.files_let_go)).await;
                    }
                    let (name, props) = (update.name.as_ref(), &update.update_by.props);
                    let error = boxed(|| self.word_taken_key(table, error, props)).await;
                    return Err(boxed(|| self.word_lost_name(name, error, props)).await);
                }
            };
            *statement = FailedStatement::AROUND_WRITE;
            if affected > 0 {
                self.note_row_written(&mut update, row, &request.patch)
                    .await;
            }
        }
        Ok(boxed(|| self.tell_of_update(update)).await)
    }

    /// Reads what an update has to know of the rows `branches` reach before it writes them, and
    /// refuses what may not be written to them.
    pub(super) async fn prepare_update<'u>(
        &self,
        table: &'static PgTableDescriptor,
        branches: &[ScopedQueryBranch],
        mut update_by: Cow<'u, UpdateBy>,
    ) -> Result<UpdateToWrite<'u>, DbError> {
        let props = &update_by.props;
        let mut patch = update_by.data.clone();
        let (m2m_replacements, m2m_prop_names) = extract_m2m_writes(table, &mut patch)?;
        // Snapshot caller/hook-written scalar columns BEFORE attribution stamps and encryption
        // so `getChangedColumns` compares against decrypted pre-update stored values (#14146).
        let written_scalars = patch.clone();
        let is_change_of_a_caller = stamp_last_change(table, &mut patch, props);
        let switch_stamps = self.stamp_switch_attribution(table, &mut patch, props);
        let mut stored_patch = patch.clone();
        self.protect_write_columns(table, &mut stored_patch, true, props.is_root)?;
        normalize_bytea_for_wire(table, &mut stored_patch);

        let rows: Vec<(Uuid, Vec<ScopedQueryBranch>)> = match single_pk_lookup_id(branches) {
            Some(id) => vec![(id, branches.to_vec())],
            None => {
                let page = (update_by.skip, update_by.limit);
                let ids = boxed(|| self.read_ids(table, branches, props, page, false)).await?;
                ids.into_iter()
                    .map(|id| (id, branches_of_rows(branches, &[id])))
                    .collect()
            }
        };

        let track_workflow = table.workflow_update && self.workflow_emitter().is_some();
        let track_realtime = self.realtime_emitter().is_some();
        let track_audit = self.is_audited(table);
        let track_changes = track_workflow || track_realtime || track_audit;
        // A row the write leaves as it is was changed by no one, so each is compared first.
        let compares_rows = track_changes || is_change_of_a_caller;
        let valid_row_sql_cols = valid_row_write_sql_columns(table, &update_by.row_write_sql);
        let update_row_ids: Vec<Uuid> = rows.iter().map(|(id, _)| *id).collect();
        // Node's getFileReferenceChecksOnUpdate: the files it adds are each row's owner's.
        file_references::check_update(
            self,
            table,
            &update_row_ids,
            &update_by.data,
            update_by.list_changes.as_ref(),
        )
        .await?;
        let (name, unique_limits) = if props.ignore_hooks {
            (None, HashMap::new())
        } else {
            boxed(|| {
                self.check_unique_constraints_on_update(
                    table,
                    &update_row_ids,
                    &written_scalars,
                    props,
                )
            })
            .await?
        };
        if !unique_limits.is_empty() {
            let update_limits = &mut update_by.to_mut().limits;
            for (row_id, row_limits) in unique_limits {
                update_limits.entry(row_id).or_default().extend(row_limits);
            }
        }
        // A key that senders present is given to a record that may have it (presented_keys).
        let claims = self.claims_of_update(table, &stored_patch, &update_row_ids)?;
        if let (Some(row_id), false) = (update_row_ids.first(), claims.is_empty()) {
            let update_limits = &mut update_by.to_mut().limits;
            update_limits.entry(*row_id).or_default().extend(claims);
        }
        let props = &update_by.props;
        // A rule OneUptime switched off because every record a list of it was limited to was
        // deleted stays off until the list says something again (Node's
        // `RuleEmptiedLimits.refuseSwitchOnWhileEmptied`).
        let switches_rule_on = is_rule_switch_on(table, &update_by.data);
        if switches_rule_on {
            if let Some(pool) = self.primary_pool() {
                let mut written = update_by.data.clone();
                if let Some(changes) = &update_by.list_changes {
                    for list in changes.keys() {
                        written.entry(list.clone()).or_insert(Value::Null);
                    }
                }
                rule_emptied_limits::refuse_switch_on_while_emptied(
                    pool,
                    table.table_name,
                    &update_row_ids,
                    &written,
                )
                .await?;
            }
        }
        let before_published = boxed(|| {
            self.snapshot_published_images_before_update(table, &update_row_ids, &written_scalars)
        })
        .await;

        // Marked for the read replica's routing as it starts, and once it is done in its rows'
        // projects too (Node's `markWriteForReadReplica`).
        self.config
            .replica_router
            .mark_write(props, table.table_name, &[])
            .await;
        let mut record_tenants = self.tenants_of_ids(table, &update_row_ids).await;
        // And the project the update moves them to.
        if !record_tenants.is_empty() {
            record_tenants.extend(Self::tenant_of_row(table, &update_by.data));
        }

        let write_spec = UpdateWriteSpec {
            written_scalars: &written_scalars,
            m2m_replacements: &m2m_replacements,
            m2m_prop_names: &m2m_prop_names,
            list_changes: update_by.list_changes.as_ref(),
            valid_row_sql_cols: &valid_row_sql_cols,
            switch_stamps: &switch_stamps,
            props,
        };
        let need_before_snapshot = compares_rows || !switch_stamps.is_empty();
        let mut prepared_rows = self
            .prepare_update_rows(
                table,
                rows,
                &write_spec,
                compares_rows,
                need_before_snapshot,
            )
            .await;
        if track_workflow {
            let watched_only = update_by.heard_only_where_watched;
            for row in &mut prepared_rows {
                let changing: &PreparedRowUpdate = row;
                let awaited =
                    boxed(|| self.awaited_update(table, changing, &write_spec, watched_only)).await;
                row.awaited = awaited;
            }
        }

        if track_audit {
            boxed(|| {
                self.owe_entries_of_update(
                    table,
                    &update_by,
                    &patch,
                    &write_spec,
                    &mut prepared_rows,
                )
            })
            .await;
        }

        // Who could read the changing rows before the write, while they still read as they were:
        // an update may take one away from someone, whose open page is then told too. A row the
        // write leaves as it is sends no update event and asks nobody (Node's
        // `getRealtimeAccessBeforeUpdate`, #15861).
        let readers_before = if track_realtime {
            self.collect_realtime_readers_before_update(
                table,
                &patch,
                props,
                &prepared_rows,
                &update_by,
                &valid_row_sql_cols,
            )
            .await
        } else {
            None
        };

        Ok(UpdateToWrite {
            table,
            patch,
            stored_patch,
            written_scalars,
            m2m_replacements,
            m2m_prop_names,
            switch_stamps,
            valid_row_sql_cols,
            is_change_of_a_caller,
            switches_rule_on,
            name,
            record_tenants,
            before_published,
            readers_before,
            track_realtime,
            track_audit,
            files_let_go: FilesLetGo::new(),
            written: Vec::with_capacity(prepared_rows.len()),
            rows: prepared_rows,
            update_by,
        })
    }

    /// Notes that `row` was written with `stored_patch`, and what that changed of it.
    pub(super) async fn note_row_written(
        &self,
        update: &mut UpdateToWrite<'_>,
        row: PreparedRowUpdate,
        stored_patch: &PgRow,
    ) {
        let track_changes = update.track_realtime || update.track_audit;
        let spec = update.spec();
        let report = match row.before.as_ref().filter(|_| track_changes) {
            Some(before) => {
                boxed(|| {
                    self.compute_row_update_changes(events_and_diff::RowUpdateDiffRequest {
                        table: update.table,
                        id: row.id,
                        before,
                        spec: &spec,
                        stored_patch,
                        need_audited_change: update.track_audit,
                    })
                })
                .await
            }
            None => None,
        };
        update.written.push(WrittenRow {
            id: row.id,
            report,
            awaited: row.awaited.and_then(|awaited| awaited.take()),
            owed: row.owed,
        });
    }

    /// Tells whoever hears of a table's rows of those an update wrote. Returns their ids.
    pub(super) async fn tell_of_update(&self, update: UpdateToWrite<'_>) -> Vec<Uuid> {
        let UpdateToWrite {
            table,
            update_by,
            patch,
            written_scalars,
            switches_rule_on,
            record_tenants,
            before_published,
            readers_before,
            track_realtime,
            files_let_go,
            written,
            ..
        } = update;
        let updated_ids: Vec<Uuid> = written.iter().map(|row| row.id).collect();
        let props = &update_by.props;
        self.config
            .replica_router
            .mark_write(props, table.table_name, &record_tenants)
            .await;

        if !updated_ids.is_empty() {
            self.tell_of_written_rows(table, &record_tenants, columns_written(&update_by))
                .await;
            boxed(|| {
                self.after_update_media(table, &updated_ids, &written_scalars, before_published)
            })
            .await;
            boxed(|| self.delete_unheld_files(&files_let_go)).await;
        }
        // A rule switched on again: why OneUptime had switched it off is said no more.
        if switches_rule_on && !updated_ids.is_empty() {
            if let Some(pool) = self.primary_pool() {
                rule_emptied_limits::clear_after_switch_on(pool, table.table_name, &updated_ids)
                    .await;
            }
        }

        self.emit_update_row_events(UpdateRowEvents {
            table,
            patch: &patch,
            props,
            written,
            track_realtime,
            readers_before,
            audit_log_include_columns: audit_log_include_columns(table, &update_by),
        })
        .await;
        updated_ids
    }

    async fn prepare_update_rows(
        &self,
        table: &'static PgTableDescriptor,
        rows: Vec<(Uuid, Vec<ScopedQueryBranch>)>,
        write_spec: &UpdateWriteSpec<'_>,
        compares_rows: bool,
        need_before_snapshot: bool,
    ) -> Vec<PreparedRowUpdate> {
        let mut prepared_rows = Vec::with_capacity(rows.len());
        for (id, branches) in rows {
            let before = if need_before_snapshot {
                Some(
                    boxed(|| self.read_update_diff_snapshot(table, id, write_spec, compares_rows))
                        .await,
                )
            } else {
                None
            };
            let pre_write_changed = if compares_rows {
                before
                    .as_ref()
                    .is_none_or(|snap| is_row_changing_before_write(table, snap, write_spec))
            } else {
                false
            };
            prepared_rows.push(PreparedRowUpdate {
                id,
                branches,
                before,
                pre_write_changed,
                awaited: None,
                owed: None,
            });
        }
        prepared_rows
    }

    async fn collect_realtime_readers_before_update(
        &self,
        table: &'static PgTableDescriptor,
        patch: &PgRow,
        props: &InteractionProps,
        prepared_rows: &[PreparedRowUpdate],
        update_by: &UpdateBy,
        valid_row_sql_cols: &[String],
    ) -> Option<RealtimeWriteDecision> {
        let event_tenant = Self::event_tenant_id(table, patch, props);
        let mut ids_by_tenant: Vec<(String, Vec<String>)> = Vec::new();
        for row in prepared_rows {
            if !row.pre_write_changed {
                continue;
            }
            let row_tenant = event_tenant
                .clone()
                .or_else(|| row.before.as_ref().and_then(|snap| snap.tenant_id(table)));
            let Some(tenant) = row_tenant else {
                continue;
            };
            match ids_by_tenant.iter_mut().find(|(known, _)| *known == tenant) {
                Some((_, ids)) => ids.push(row.id.to_string()),
                None => ids_by_tenant.push((tenant, vec![row.id.to_string()])),
            }
        }
        boxed(|| {
            self.decide_realtime_before_update(table, &ids_by_tenant, update_by, valid_row_sql_cols)
        })
        .await
    }

    async fn emit_update_row_events(&self, events: UpdateRowEvents<'_>) {
        let UpdateRowEvents {
            table,
            patch,
            props,
            written,
            track_realtime,
            readers_before,
            audit_log_include_columns,
        } = events;
        for WrittenRow {
            id,
            report,
            awaited,
            owed,
        } in written
        {
            let record_id = id.to_string();
            let is_told = report.is_some();
            // No report: the write left the row as it was, which is no news to anyone (Node's
            // `isRowChanged`), or nobody is told of this table's rows.
            let mut tenant_id = Self::event_tenant_id(table, patch, props);
            if let Some(change) = report {
                tenant_id = tenant_id.or(change.snapshot_tenant);
                boxed(|| {
                    self.emit_audit_of_update(
                        table,
                        (&record_id, tenant_id.clone()),
                        props,
                        (change.audited, audit_log_include_columns.clone()),
                        owed,
                    )
                })
                .await;
            } else {
                self.forget_entry(owed.as_ref()).await;
            }
            if let Some(change) = &awaited {
                boxed(|| self.start_awaited_workflows(change)).await;
            }
            if is_told && track_realtime {
                let update = (DatabaseRequestType::Update, readers_before.clone());
                boxed(|| self.emit_realtime_with(table, update, &record_id, tenant_id)).await;
            }
        }
    }

    /// Deletes a single record by `_id`: as [`Self::hard_delete_by`] does with `hard_delete`,
    /// else as [`Self::delete_by`] does.
    pub fn delete_one_by_id(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        hard_delete: bool,
        props: &InteractionProps,
    ) -> BoxFuture<'_, Result<u64, DbError>> {
        let delete_by = DeleteBy::by_id(id, props.clone());
        Box::pin(self.delete_with(table, delete_by, hard_delete))
    }

    /// Node's `deleteBy`: deletes the rows a `DeleteBy` names, with the table's hooks run where
    /// `DatabaseService` runs them (see `ModelHooks`). It is a `DELETE` on every table, also on
    /// one with `deletedAt`: what runs after it finds no row any more. Returns how many rows it
    /// deleted.
    pub fn delete_by(
        &self,
        table: &'static PgTableDescriptor,
        delete_by: DeleteBy,
    ) -> BoxFuture<'_, Result<u64, DbError>> {
        Box::pin(self.delete_with(table, delete_by, false))
    }

    /// Node's `hardDeleteBy`: deletes the rows a `DeleteBy` names, those with `deletedAt` set
    /// too, telling no audit log, workflow or open page, with the table's hooks run where
    /// `DatabaseService` runs them (`on_hard_delete_success` in place of `on_delete_success`).
    /// Returns how many rows it deleted.
    pub fn hard_delete_by(
        &self,
        table: &'static PgTableDescriptor,
        delete_by: DeleteBy,
    ) -> BoxFuture<'_, Result<u64, DbError>> {
        Box::pin(self.delete_with(table, delete_by, true))
    }

    async fn delete_with(
        &self,
        table: &'static PgTableDescriptor,
        mut delete_by: DeleteBy,
        hard_delete: bool,
    ) -> Result<u64, DbError> {
        // A delete for good takes the rows deleted before too (Node's `hardDeleteBy`).
        delete_by.finds_deleted_rows |= hard_delete;
        let hooks = self.hooks_for(table.table_name);
        let ctx = HookContext {
            service: self,
            table,
        };
        let mut handed_back = None;
        let mut statement = FailedStatement::AROUND_WRITE;
        let result = boxed(|| {
            self.delete_pipeline(
                ctx,
                hooks,
                (delete_by, hard_delete),
                &mut handed_back,
                &mut statement,
            )
        })
        .await;
        if let (Err(error), Some(hooks)) = (&result, hooks) {
            hooks
                .on_delete_error(ctx, error, handed_back.as_mut(), statement)
                .await;
        }
        result
    }

    async fn delete_pipeline(
        &self,
        ctx: HookContext<'_>,
        hooks: Option<&dyn ModelHooks>,
        (mut delete_by, hard_delete): (DeleteBy, bool),
        handed_back: &mut Option<OnDelete>,
        statement: &mut FailedStatement,
    ) -> Result<u64, DbError> {
        let table = ctx.table;
        RbacEngine::assert_credential_can_write(&delete_by.props, DatabaseRequestType::Delete)?;
        boxed(|| self.assert_product_is_on_for_write(table, &delete_by.props)).await?;
        let hooks = hooks.filter(|_| !delete_by.props.ignore_hooks);
        // Before any row is read, so that those that stay take no place in the delete's window
        // (Node's `leaveRowsKeptOnDeleteByQuery`).
        let kept = rows_a_delete_leaves(table, &delete_by.query)
            .filter(|_| !delete_by.props.ignore_hooks)
            .map(|kept| ScopePredicate::KeptOnDelete { kept, stays: false });
        delete_by.narrowed_by.extend(kept);
        let privacy = privacy_narrowing(table, &delete_by.props, ServiceRequest::Delete);
        delete_by.narrowed_by.extend(privacy);
        let checked = self.config.rbac.check_query_permissions(
            table,
            &delete_by.query,
            None,
            None,
            &delete_by.props,
            DatabaseRequestType::Delete,
            None,
        )?;
        let (on_delete, checked) = match hooks {
            Some(hooks) => {
                // Node's keepRowsCallerMayWrite: the hooks run for the rows the caller may
                // delete, and for none when there are none.
                if !writes_any_row(&delete_by.props) {
                    let page = (delete_by.skip, delete_by.limit);
                    let branches = narrowed(checked.branches, &delete_by.narrowed_by);
                    let ids = self
                        .read_ids(
                            table,
                            &branches,
                            &delete_by.props,
                            page,
                            delete_by.finds_deleted_rows,
                        )
                        .await?;
                    if ids.is_empty() {
                        return Ok(0);
                    }
                    if pin_query_to_rows(table, &mut delete_by.query, &ids, &delete_by.props) {
                        delete_by.skip = 0;
                        delete_by.limit = page_size(ids.len());
                    }
                }
                let on_delete = handed_back.insert(hooks.on_before_delete(ctx, delete_by).await?);
                // Node's checkDeleteQueryPermission: the delete as the hook leaves it.
                let checked = self.config.rbac.check_query_permissions(
                    table,
                    &on_delete.delete_by.query,
                    None,
                    None,
                    &on_delete.delete_by.props,
                    DatabaseRequestType::Delete,
                    None,
                )?;
                (on_delete, checked)
            }
            None => (handed_back.insert(OnDelete::new(delete_by)), checked),
        };

        let branches = narrowed(checked.branches, &on_delete.delete_by.narrowed_by);
        let updates = std::mem::take(&mut on_delete.updates);
        let updates = boxed(|| self.begin_updates_with_write(updates)).await?;
        let statements = updates
            .iter()
            .flat_map(|update| update.statements.iter().cloned())
            .collect();
        let written = self
            .write_delete(
                table,
                &branches,
                (&on_delete.delete_by, hard_delete),
                statements,
                statement,
            )
            .await;
        let (affected, deleted_ids, updated) = match written {
            Ok(written) => written,
            Err(error) => {
                Self::tell_updates_failed(updates, &error, *statement).await;
                return Err(error);
            }
        };
        boxed(|| self.finish_updates_with_write(updates, updated)).await;

        match hooks {
            Some(hooks) if hard_delete => {
                hooks
                    .on_hard_delete_success(ctx, on_delete, &deleted_ids)
                    .await?;
            }
            Some(hooks) => {
                hooks
                    .on_delete_success(ctx, on_delete, &deleted_ids)
                    .await?;
            }
            None => {}
        }
        Ok(affected)
    }

    /// Deletes the rows `branches` reach, with the `updates` that go with that, and, unless the
    /// delete is hard, tells the audit log, workflows and open pages of each. Returns how many it
    /// deleted, the rows it actually deleted, and how many rows each of the updates wrote.
    async fn write_delete(
        &self,
        table: &'static PgTableDescriptor,
        branches: &[ScopedQueryBranch],
        (delete_by, hard_delete): (&DeleteBy, bool),
        updates: Vec<UpdateExecRequest>,
        statement: &mut FailedStatement,
    ) -> Result<(u64, Vec<Uuid>, Vec<u64>), DbError> {
        let props = &delete_by.props;
        let (branches, ids) = match single_pk_lookup_id(branches) {
            Some(id) => (branches.to_vec(), vec![id]),
            None => {
                let page = (delete_by.skip, delete_by.limit);
                let ids = self
                    .read_ids(table, branches, props, page, delete_by.finds_deleted_rows)
                    .await?;
                if ids.is_empty() {
                    return Ok((0, ids, Vec::new()));
                }
                (branches_of_rows(branches, &ids), ids)
            }
        };

        // What the audit log, the workflows and the open pages are told of the rows once they are
        // gone, read while they are there: nothing is deleted that could not be read. A delete for
        // good tells nobody.
        let (told, mut snapshots) = if hard_delete {
            Default::default()
        } else {
            boxed(|| self.read_before_delete(table, &ids, delete_by)).await?
        };

        // Snapshot attached files & custom-field files (`#14406` Finding 5) and
        // published image tokens (`#14421` Finding 7) BEFORE DELETE removes/cascades rows.
        let released_files = self
            .snapshot_released_files_before_delete(table, &ids)
            .await;
        let before_delete_published = self
            .snapshot_published_images_before_delete(table, &ids)
            .await;
        let may_be_empty = self.projects_a_delete_may_empty(table, &ids).await;

        // Who could read the rows before they are gone (Node's `getRealtimeAccessBeforeDelete`):
        // once deleted, no read finds them, so a page is told of the delete on that account.
        let readers_before = if hard_delete {
            None
        } else {
            boxed(|| self.decide_realtime_before_delete(table, &ids, &snapshots, props)).await
        };
        let compiled = compile_delete(table, &branches, hard_delete, props)?;
        // A rule limited to these rows alone is switched off first, with a note of why, and put
        // back if the DELETE fails: the database takes a deleted row out of every rule's list,
        // and an empty list puts no limit on a rule (Node's `deleteSwitchingOffEmptiedRules`).
        // A failure to switch such a rule off refuses the delete.
        let emptied = match self.primary_pool() {
            Some(pool) if !rule_emptied_limits::lists_holding(table.table_name).is_empty() => {
                // Only the rows the DELETE removes: those its branches reach, read as the caller.
                let page = (0, page_size(ids.len()));
                let reached = self
                    .read_ids(table, &branches, props, page, delete_by.finds_deleted_rows)
                    .await?;
                rule_emptied_limits::before_delete(pool, table.table_name, &reached).await?
            }
            _ => None,
        };
        // Marked for the read replica's routing as it starts, and once it is done in its rows'
        // projects too, read before they are gone (Node's `markWriteForReadReplica`).
        self.config
            .replica_router
            .mark_write(props, table.table_name, &[])
            .await;
        let record_tenants = self.tenants_of_ids(table, &ids).await;
        // What starts the workflows that wait for these deletes goes with them.
        let awaited = if hard_delete {
            HashMap::new()
        } else {
            boxed(|| self.awaited_deletes(table, &snapshots, props)).await
        };
        let mut delete_by = Cow::Borrowed(delete_by);
        if !awaited.is_empty() {
            let jobs = awaited.values().map(WorkflowChange::job);
            delete_by.to_mut().jobs.extend(jobs);
        }
        let told = if hard_delete {
            Vec::new()
        } else {
            Self::told_deletes(table, &ids, props, &snapshots, told)
        };
        let told = boxed(|| self.owe_entries_of_delete(table, told)).await;
        *statement = FailedStatement::write(false);
        let deleted = self
            .executor
            .delete(&DeleteExecRequest {
                table,
                compiled,
                branches,
                hard_delete,
                props: props.clone(),
                jobs: delete_by.jobs.clone(),
                reads: delete_by.reads.clone(),
                updates,
                entries: told.iter().filter_map(|(_, owed)| owed.clone()).collect(),
            })
            .await;
        let (affected, deleted_ids, updated) = match deleted {
            Ok(written) => (written.deleted, written.deleted_ids, written.updated),
            Err(error) => {
                if let Some(pool) = self.primary_pool() {
                    rule_emptied_limits::after_delete_failed(pool, emptied.as_ref()).await;
                }
                return Err(error);
            }
        };
        *statement = FailedStatement::AROUND_WRITE;
        self.config
            .replica_router
            .mark_write(props, table.table_name, &record_tenants)
            .await;
        if let Some(pool) = self.primary_pool() {
            if affected == 0 {
                // Nothing was deleted: the rules stay as they were.
                rule_emptied_limits::after_delete_failed(pool, emptied.as_ref()).await;
            } else {
                let noted = rule_emptied_limits::after_delete(pool, emptied).await;
                self.record_rules_switched_off(&noted, props).await;
            }
        }
        if affected == 0 {
            return Ok((0, Vec::new(), Vec::new()));
        }
        self.tell_of_deleted_rows(table, &record_tenants).await;

        let deleted_set: HashSet<Uuid> = deleted_ids.iter().copied().collect();

        // In the audit log at once, so that nothing that comes after can leave rows gone that it
        // never saw go (Node's `recordDeleteInAuditLog`). Rows already deleted by another
        // transaction are skipped and their owed audit entries withdrawn.
        let mut kept_told = Vec::with_capacity(told.len());
        for (change, owed) in told {
            let is_deleted = Uuid::parse_str(&change.event().record_id)
                .ok()
                .is_some_and(|id| deleted_set.contains(&id));
            if is_deleted {
                kept_told.push((change, owed));
            } else {
                self.forget_entry(owed.as_ref()).await;
            }
        }
        boxed(|| self.record_each_delete(table, kept_told)).await;

        // Clean up unheld attached / custom-field files and unpublish images no
        // longer shown by any published surface (both best-effort).
        self.after_delete_media_and_files(
            table,
            &deleted_ids,
            released_files,
            before_delete_published,
        )
        .await;
        for project_id in may_be_empty {
            self.tell_of_product_usage(table, project_id, None).await;
        }

        if !hard_delete {
            for id in &deleted_ids {
                if let Some(change) = awaited.get(id) {
                    boxed(|| self.start_awaited_workflows(change)).await;
                }
                let snapshot = snapshots.remove(id).unwrap_or_default();
                let tenant_id = Self::event_tenant_id(table, &snapshot, props);
                let delete = (DatabaseRequestType::Delete, readers_before.clone());
                self.emit_realtime_with(table, delete, &id.to_string(), tenant_id)
                    .await;
            }
            if let Some(pool) = self.primary_pool() {
                for (id, change) in &awaited {
                    if !deleted_set.contains(id) {
                        let _ = change.job().take_back(pool).await;
                    }
                }
            }
        }
        Ok((affected, deleted_ids, updated))
    }

    /// The rows `ids` that `delete_by` is about to delete, by id: whole, where an audit log is
    /// kept of the table, and for whoever else is told of the delete, the project each is in and
    /// whether it is private.
    async fn read_before_delete(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        delete_by: &DeleteBy,
    ) -> Result<(HashMap<Uuid, PgRow>, HashMap<Uuid, PgRow>), DbError> {
        let whole = self.rows_told_of_delete(table, ids, delete_by).await?;
        let is_told = self.workflow_emitter().is_some()
            || self.config.audit_emitter.is_some()
            || self.realtime_emitter().is_some();
        let is_private = find_column(table, "isPrivate").map(|column| column.name);
        let columns: Vec<String> = (table.tenant_column.into_iter())
            .chain(is_private)
            .map(str::to_string)
            .collect();
        let mut snapshots = HashMap::with_capacity(ids.len());
        for id in ids {
            let mut snapshot: PgRow = match whole.get(id) {
                Some(row) => (columns.iter())
                    .filter_map(|column| Some((column.clone(), row.get(column)?.clone())))
                    .collect(),
                None if is_told && !columns.is_empty() => self
                    .executor
                    .snapshot_row_for_diff(table, *id, &columns)
                    .await?
                    .unwrap_or_default(),
                None => PgRow::new(),
            };
            snapshot.insert("_id".to_string(), Value::String(id.to_string()));
            snapshots.insert(*id, snapshot);
        }
        Ok((whole, snapshots))
    }

    /// Node's `UpdatePermission.checkParentPermission`, of an update of the rows `branches` reach,
    /// before its hooks: a part moves to a private record only through its owners, and only to a
    /// parent its editor may read. The parents it names. One that is refused for a parent is
    /// refused for every record it names that is not in the project, what the checks after this
    /// one would say of them too.
    async fn check_parents_of_update(
        &self,
        ctx: HookContext<'_>,
        hooks: Option<&dyn ModelHooks>,
        update_by: &UpdateBy,
        branches: &[ScopedQueryBranch],
    ) -> Result<Vec<String>, DbError> {
        let (table, mut refused) = (ctx.table, RefusedRecords::default());
        let moved = boxed(|| self.check_moved_private_parent(table, update_by, branches));
        let moved = refused.kept(moved.await)?;
        let parents = boxed(|| self.check_update_parents(table, update_by, branches, &[]));
        let parents = refused.kept(parents.await)?;
        if let (Some(()), Some(parents)) = (moved, parents) {
            return Ok(parents);
        }
        let mut update_by = update_by.clone();
        let kept = boxed(|| self.keep_rows_caller_writes(table, &mut update_by, branches.to_vec()));
        if kept.await? {
            let named = boxed(|| self.check_records_named_by_update(table, &update_by, None));
            refused.kept(named.await)?;
            let references = boxed(|| self.check_references_of_update(ctx, hooks, &mut update_by));
            refused.kept(references.await)?;
        }
        Err(refused.told(table, &update_by.data))
    }

    /// Node's `checkUpdateNamedRecords`: the records an update names that a row it writes does
    /// not name yet are ones its editor may read. One that is refused for one of them is refused
    /// for every record it names that is not in the project.
    async fn check_names_of_update(
        &self,
        ctx: HookContext<'_>,
        hooks: Option<&dyn ModelHooks>,
        update_by: &UpdateBy,
    ) -> Result<Option<AskedOfUpdate>, DbError> {
        let (table, mut refused) = (ctx.table, RefusedRecords::default());
        let named = boxed(|| self.check_records_named_by_update(table, update_by, None));
        if let Some(named) = refused.kept(named.await)? {
            return Ok(named);
        }
        let mut update_by = update_by.clone();
        let references = boxed(|| self.check_references_of_update(ctx, hooks, &mut update_by));
        refused.kept(references.await)?;
        Err(refused.told(table, &update_by.data))
    }

    /// The project's own check of the records an update names, which an update without hooks goes
    /// without.
    async fn check_references_of_update(
        &self,
        ctx: HookContext<'_>,
        hooks: Option<&dyn ModelHooks>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.props.ignore_hooks {
            return Ok(());
        }
        project_references::check_references_of_update(ctx, hooks, update_by).await
    }

    /// Holds an update to the rows, of those `branches` reach, on which its caller may write every
    /// field they sent (`fields_written_on_fewer_records`), before a hook adds to it. An update of
    /// one row that they may change, but not in such a field, is refused, with the field that is
    /// why. A form sends every field it shows, though: one that they read there as they sent it
    /// ([`says_the_same`]), or a secret that they sent empty, is left out of the update instead.
    async fn hold_to_reach_of_fields(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &mut UpdateBy,
        branches: &[ScopedQueryBranch],
    ) -> Result<(), DbError> {
        let (props, page) = (&update_by.props, (update_by.skip, update_by.limit));
        let fields = RbacEngine::fields_written_on_fewer_records(table, &update_by.data, props);
        let one = single_pk_lookup_id(branches);
        for field in fields {
            let rows = narrowed(branches.to_vec(), &update_by.narrowed_by);
            let reached = narrowed(rows.clone(), &field.reach);
            if let Some(id) = one {
                let found = self.read_ids(table, &rows, props, page, false).await?;
                let reached = self.read_ids(table, &reached, props, page, false).await?;
                if reached.is_empty() && !found.is_empty() {
                    let asked = Map::from_iter([(field.name.to_string(), Value::Bool(true))]);
                    let rbac = &self.config.rbac;
                    let select = rbac.without_unreadable_columns(table, &asked, props);
                    let by_id = id_query(id);
                    let read = self.find_by(table, by_id, Some(&select), None, 0, 1, props, false);
                    let stored = read.await?.rows.pop().unwrap_or_default();
                    let sent = update_by.data.get(field.name);
                    let is_kept = sent.and_then(Value::as_str) == Some("")
                        && find_column(table, field.name)
                            .is_some_and(|column| keeps_its_value_when_sent_empty(table, column));
                    let both = stored.get(field.name).zip(sent);
                    let is_same = both.is_some_and(|(stored, sent)| says_the_same(stored, sent));
                    if !is_kept && !is_same {
                        return Err(DbError::NotAuthorized(written_on_others_refusal(
                            table,
                            field.title,
                            &field.permissions,
                        )));
                    }
                    update_by.data.remove(field.name);
                    continue;
                }
            }
            for condition in field.reach {
                if !update_by.narrowed_by.contains(&condition) {
                    update_by.narrowed_by.push(condition);
                }
            }
        }
        Ok(())
    }

    /// Node's `keepRowsCallerMayWrite`: holds an update to those of its rows, which `branches`
    /// reach, that its caller may write. Whether there is one.
    async fn keep_rows_caller_writes(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &mut UpdateBy,
        branches: Vec<ScopedQueryBranch>,
    ) -> Result<bool, DbError> {
        if writes_any_row(&update_by.props) {
            return Ok(true);
        }
        let page = (update_by.skip, update_by.limit);
        let branches = narrowed(branches, &update_by.narrowed_by);
        let ids = self
            .read_ids(table, &branches, &update_by.props, page, false)
            .await?;
        if ids.is_empty() {
            return Ok(false);
        }
        if pin_query_to_rows(table, &mut update_by.query, &ids, &update_by.props) {
            update_by.skip = 0;
            update_by.limit = page_size(ids.len());
        }
        Ok(true)
    }

    /// Node's `getUnwrittenByIdError`: why a write of the record `id` changed nothing - answered
    /// as missing (`404`) when the caller may not read it, as one that does not exist, and
    /// refused (`422`) when they may read it but not change it, with why when the record, or the
    /// incident, alert or episode it is a part of, is private and their permission for the write
    /// is not one of its owners' (`private_record_write_refusal`), and with the block when one of
    /// their teams' blocks it for a label the record carries (`labelled_block_on_record`). A
    /// failure that is no answer about the record - the database's - is answered as it is.
    pub async fn get_unwritten_by_id_error(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> DbError {
        let (Ok(error) | Err(error)) = self.unwritten_by_id_error(table, id, props, op).await;
        error
    }

    /// `get_unwritten_by_id_error`'s answer, or the error that kept it from one.
    async fn unwritten_by_id_error(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<DbError, DbError> {
        let mut sel = Map::new();
        sel.insert("_id".to_string(), Value::Bool(true));
        let found = self.find_one_by_id(table, id, Some(&sel), props).await;
        // A read the caller is refused finds nothing they may know of; any other error is
        // the answer.
        let refused = matches!(found, Err(DbError::NotAuthorized(_) | DbError::NotFound(_)));
        if refused || found?.is_none() {
            return Ok(DbError::NotFound(format!(
                "{} not found.",
                table.singular_name
            )));
        }
        let refused = format!(
            "You do not have permission to {} this {}.",
            op.verb(),
            table.record_in_sentence()
        );
        let private = self
            .private_record_write_refusal(table, id, props, op)
            .await?;
        if let Some(reason) = private {
            return Ok(DbError::NotAuthorized(format!("{refused} {reason}")));
        }
        let block = self.labelled_block_on_record(table, id, props, op).await?;
        Ok(DbError::NotAuthorized(match block {
            Some(block) => format!(
                "You are not authorized to {} this {} because {block}.",
                op.verb(),
                table.singular_name
            ),
            None => refused,
        }))
    }

    /// Node's `getPrivateRecordWriteRefusal`: why a change or a delete (`op`) of the record `id`
    /// of `table`, which `props` may read, did not reach it, when that is because it - or the
    /// incident, alert or episode it is a part of - is private and the caller's permission for
    /// the write is not one of its owners'. None for any other reason.
    async fn private_record_write_refusal(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<Option<String>, DbError> {
        if write_narrowing(table, props, op).is_empty() {
            return Ok(None);
        }
        let columns = private_record_columns(table.table_name);
        // A part of private records: the keys naming them, read as OneUptime.
        let part = match columns.iter().any(|column| !column.is_record) {
            true => {
                let mut select = Map::new();
                for column in &columns {
                    select.insert(column.column.to_string(), Value::Bool(true));
                }
                self.find_one_by_id(table, id, Some(&select), &unhooked_root())
                    .await?
            }
            false => None,
        };
        let named = columns.iter().filter_map(|column| match column.is_record {
            true => Some((column, id)),
            false => Some((column, id_in(part.as_ref()?, column.column)?)),
        });
        for (column, record) in named {
            if self
                .private_record_reached(table, op, record, column.kind, props)
                .await?
            {
                continue;
            }
            return Ok(Some(match column.is_record {
                true => PRIVATE_WRITE_REASON.to_string(),
                false => private_parent_write_reason(column.kind.noun),
            }));
        }
        Ok(None)
    }

    /// Node's `PrivateRecordWriteCheck.reaches`: whether `op` on `table` - a private record's
    /// own table, or one of its parts (a note, an owner, a member of an episode) - made by
    /// `props` reaches the record `record` of `kind`: true for a record that is not private, or
    /// that the caller or a team of theirs granting the write owns, and for a caller who acts
    /// on every private record. For the checks that ask before they write; every write through
    /// `PgService` is held to the same rule itself.
    pub async fn private_record_reached(
        &self,
        table: &'static PgTableDescriptor,
        op: DatabaseRequestType,
        record: Uuid,
        kind: PrivateRecordKind,
        props: &InteractionProps,
    ) -> Result<bool, DbError> {
        let is_part = private_record_columns(table.table_name)
            .iter()
            .any(|column| column.kind == kind);
        if !is_part || !narrows_writes(table.table_name, props) {
            return Ok(true);
        }
        let records = kind.records()?;
        let unreachable = PrivateRecordCondition::Unreachable {
            kind,
            reach: write_reach(table, props, op),
        };
        let found = self
            .find_ids_in_project(
                records,
                &[record],
                props,
                ScopePredicate::PrivateRecord(unreachable),
            )
            .await?;
        Ok(found.is_empty())
    }

    /// Moves row `id` to the place of `place_of_id` in its list and numbers the list again (Node's
    /// `ContiguousOrder.move`), in one transaction that holds every row of the list from before it is
    /// read until it is written.
    pub async fn move_in_list(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        place_of_id: Uuid,
        props: &InteractionProps,
    ) -> Result<MoveInListResult, DbError> {
        RbacEngine::assert_credential_can_write(props, DatabaseRequestType::Update)?;
        boxed(|| self.assert_product_is_on_for_write(table, props)).await?;
        let spec = list_order_spec(table.table_name).ok_or_else(|| {
            DbError::BadData(format!(
                "{} does not support MoveInList ordering.",
                table.singular_name
            ))
        })?;

        // The row, as the caller may give it another number (Node's `ContiguousOrder.move`): a
        // write of the list's number column, held to the update's own scope and to the private
        // record rule an update keeps to. A row the caller may only read is not theirs to move.
        let mut check_patch = Map::new();
        check_patch.insert(spec.column.to_string(), json!(1));
        let checked =
            self.config
                .rbac
                .check_update_permission(table, &id_query(id), &check_patch, props)?;
        let narrowing = privacy_narrowing(table, props, ServiceRequest::Update);

        let naming = std::iter::once("createdAt")
            .chain(table.tenant_column)
            .chain(spec.scope_columns.iter().copied())
            .filter(|column| find_column(table, column).is_some());
        let mut scope_sel = Map::new();
        for column in ["_id", spec.column].into_iter().chain(naming) {
            scope_sel.insert(column.to_string(), Value::Bool(true));
        }

        let Some(target_row) = self
            .read_rows_of_write(
                table,
                narrowed(checked.branches, &narrowing),
                &scope_sel,
                (0, 1),
                (props, false),
            )
            .await?
            .into_iter()
            .next()
        else {
            // Missing to whoever may not read it; refused, and why, to whoever may.
            return Err(self
                .get_unwritten_by_id_error(table, id, props, DatabaseRequestType::Update)
                .await);
        };

        // Every row of its list, in its project, held until the move is written: the rows that
        // step aside are the move's own bookkeeping, read as OneUptime, so a row the caller does
        // not see keeps its place too, and two moves of one list run one after the other, each on
        // the list as the other left it.
        let mut list: Vec<(String, Value)> = Vec::new();
        for column in table
            .tenant_column
            .into_iter()
            .chain(spec.scope_columns.iter().copied())
        {
            if let Some(value) = target_row.get(column) {
                if !list.iter().any(|(named, _)| named == column) {
                    list.push((column.to_string(), value.clone()));
                }
            }
        }
        let held = self
            .executor
            .lock_list(&LockListExecRequest {
                table,
                column: spec.column.to_string(),
                list,
            })
            .await?;
        let changed = move_of_held_list(held.places(), table, spec, (id, place_of_id))?;
        // The number each of them had, for the audit log.
        let numbers_before: Vec<Value> = changed
            .iter()
            .map(|row| {
                let mut places = held.places().iter();
                let place = places.find(|place| place.0.eq_ignore_ascii_case(&row.id));
                json!(place.and_then(|place| place.1))
            })
            .collect();

        // Node's onBeforeMoveInList - inside the move's transaction, the list held - and
        // onMoveInListSuccess: run for a move that changes the order, whatever the props say.
        let hooks = self.hooks_for(table.table_name);
        let ctx = HookContext {
            service: self,
            table,
        };
        if !changed.is_empty() {
            if let Some(hooks) = hooks {
                hooks
                    .on_before_move_in_list(ctx, id, &changed, props)
                    .await?;
            }
            // The list is in the moved row's project, which its reads there are kept to.
            let record_tenants: Vec<String> = Self::tenant_of_row(table, &target_row)
                .into_iter()
                .collect();
            self.config
                .replica_router
                .mark_write(props, table.table_name, &record_tenants)
                .await;
            let writes: Vec<_> = hooks
                .into_iter()
                .flat_map(|hooks| hooks.writes_with_move())
                .map(|writes| (id, writes))
                .collect();
            held.write(&changed, &writes).await?;
            self.config
                .replica_router
                .mark_write(props, table.table_name, &record_tenants)
                .await;
            self.tell_of_written_rows(table, &record_tenants, Vec::new())
                .await;
            // In the audit log, each row given another number as an update by the caller
            // (Node's `ContiguousOrder.recordInAuditLog`).
            let tenant_id = Self::event_tenant_id(table, &target_row, props);
            for (row, was) in changed.iter().zip(numbers_before) {
                let change = AuditedChange::of_column(spec.column, was, json!(row.order));
                self.emit_audit_of_update(
                    table,
                    (&row.id, tenant_id.clone()),
                    props,
                    (Some(change), Vec::new()),
                    None,
                )
                .await;
            }
            if let Some(hooks) = hooks {
                hooks
                    .on_move_in_list_success(ctx, &target_row, &changed, props)
                    .await?;
            }
        }

        Ok(MoveInListResult {
            column: spec.column.to_string(),
            changed_rows: changed,
        })
    }

    /// Node's `DatabaseService.stampSwitchAttribution` (`ATTRIBUTED_SWITCHES` in
    /// `UserAttribution.ts`): when a write sets `isArchived` or `isResolved`, stamps
    /// the corresponding `*At` and `*ByUserId` columns (or clears them to `null` when
    /// turned off). Root writes that explicitly specify an attribution column keep their
    /// caller-supplied value.
    pub(super) fn stamp_switch_attribution(
        &self,
        table: &PgTableDescriptor,
        data: &mut PgRow,
        props: &InteractionProps,
    ) -> Vec<SwitchAttributionStamp> {
        const ATTRIBUTED_SWITCHES: [(&str, &str, &str); 3] = [
            ("isArchived", "archivedAt", "archivedByUserId"),
            (
                "isResolved",
                "markedAsResolvedAt",
                "markedAsResolvedByUserId",
            ),
            (
                "isArchived",
                "markedAsArchivedAt",
                "markedAsArchivedByUserId",
            ),
        ];

        let now_str = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let mut stamps = Vec::new();
        for (switch_col, at_col, by_user_col) in ATTRIBUTED_SWITCHES {
            let Some(written) = data.get(switch_col) else {
                continue;
            };
            let is_on = to_stored_boolean(Some(written)) == Some(true);
            let mut stamped_columns = Vec::new();

            if find_column(table, at_col).is_some() && !(props.is_root && data.contains_key(at_col))
            {
                let value = if is_on {
                    Value::String(now_str.clone())
                } else {
                    Value::Null
                };
                data.insert(at_col.to_string(), value);
                stamped_columns.push(at_col);
            }

            if find_column(table, by_user_col).is_some()
                && !(props.is_root && data.contains_key(by_user_col))
            {
                let value = match (is_on, props.user_id.as_ref()) {
                    (true, Some(uid)) if !uid.trim().is_empty() => Value::String(uid.clone()),
                    _ => Value::Null,
                };
                data.insert(by_user_col.to_string(), value);
                stamped_columns.push(by_user_col);
            }

            if !stamped_columns.is_empty() {
                stamps.push(SwitchAttributionStamp {
                    switch_column: switch_col,
                    is_on,
                    stamped_columns,
                });
            }
        }
        stamps
    }

    /// Node's `updateColumnsByIdWithoutHooks`: OneUptime's own write of a record's columns, made
    /// round the table's hooks and told to no audit log, workflow or open page. Text longer than
    /// its column is cut to what the column holds; a secret column is kept encrypted, as by any
    /// other write. Returns whether the record was there to write.
    pub async fn update_columns_by_id_without_hooks(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        data: PgRow,
    ) -> Result<bool, DbError> {
        self.update_columns_by_id_without_hooks_with(table, id, data, Vec::new())
            .await
    }

    /// [`Self::update_columns_by_id_without_hooks`], with what else is written in the transaction
    /// that writes the record.
    pub async fn update_columns_by_id_without_hooks_with(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        data: PgRow,
        writes: Vec<Arc<dyn WritesWithRecord>>,
    ) -> Result<bool, DbError> {
        let mut props = InteractionProps::root();
        props.ignore_hooks = true;
        let checked =
            self.config
                .rbac
                .check_update_permission(table, &id_query(id), &data, &props)?;
        let mut patch = checked.data;
        stringify_json_text_columns(table, &mut patch);
        clean_nul_write_columns(table, &mut patch);
        cut_longer_texts(table, &mut patch);
        self.protect_write_columns(table, &mut patch, true, true)?;
        normalize_bytea_for_wire(table, &mut patch);
        let columns: Vec<String> = patch.keys().cloned().collect();
        let limits = self.claims_of_update(table, &patch, &[id])?;
        let compiled = compile_update(table, &checked.branches, &patch, &props)?;
        // OneUptime's own write, by no one and in no project: no mark (Node marks none).
        self.config
            .replica_router
            .mark_write(&props, table.table_name, &[])
            .await;
        let written = self
            .executor
            .update(&UpdateExecRequest {
                table,
                compiled,
                branches: checked.branches,
                patch,
                m2m_replacements: Default::default(),
                list_changes: None,
                limits,
                job: None,
                writes: writes.into_iter().map(|writes| (id, writes)).collect(),
                awaited: None,
                entries: Vec::new(),
                props,
            })
            .await?;
        if written > 0 {
            // It does not say whose the record is (Node's `afterWriteWithoutHooks`).
            let columns = columns.iter().map(String::as_str).collect();
            self.tell_of_written_rows(table, &[], columns).await;
        }
        Ok(written > 0)
    }
}

/// The columns `update_by` writes.
fn columns_written(update_by: &UpdateBy) -> Vec<&str> {
    let lists = update_by.list_changes.iter().flat_map(ListChanges::keys);
    (update_by.data.keys())
        .chain(lists)
        .chain(update_by.row_write_sql.keys())
        .map(String::as_str)
        .collect()
}

/// Whether `sent` leaves a field that holds `stored` as it is. That a field holds nothing, a script
/// or a Terraform file may say with a blank text, or with a switch that is off.
fn says_the_same(stored: &Value, sent: &Value) -> bool {
    match sent {
        Value::String(text) if stored.is_null() => text.trim().is_empty(),
        Value::Bool(is_on) if stored.is_null() => !is_on,
        _ => stored == sent,
    }
}

/// Takes the stamps out of what one row is written with where nothing of it changed: who turned a
/// switch that already stood so, and - where the write `leaves_row_as_it_is` - who last changed it.
fn trim_unchanged_row_patch(
    row_stored_patch: &mut PgRow,
    before: Option<&UpdateDiffSnapshot>,
    switch_stamps: &[SwitchAttributionStamp],
    written_scalars: &PgRow,
    row_write_sql: &BTreeMap<String, String>,
    leaves_row_as_it_is: bool,
) {
    if !switch_stamps.is_empty() {
        if let Some(current) = before.and_then(UpdateDiffSnapshot::found_row) {
            for stamp in switch_stamps {
                let was_on = to_stored_boolean(current.get(stamp.switch_column)) == Some(true);
                if was_on == stamp.is_on {
                    for col in &stamp.stamped_columns {
                        row_stored_patch.remove(*col);
                    }
                }
            }
        }
    }
    if leaves_row_as_it_is {
        for col in LAST_MODIFIED_COLUMNS {
            if !written_scalars.contains_key(col) && !row_write_sql.contains_key(col) {
                row_stored_patch.remove(col);
            }
        }
    }
}
