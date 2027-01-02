//! Record creation pipeline, create permission checks, and private-parent guards.

use super::updates_with_write::UpdateWithWrite;
use super::*;
use crate::archived_picks;
use crate::creator_owner::is_owned_by_creator_first;
use crate::empty_values::read_empty_lists;
use crate::file_references;
use crate::heap_future::boxed;
use crate::hooks::create_limit::TotalItemsByLimit;
use crate::hooks::{CreateBy, FailedStatement, HookContext, ModelHooks, OnCreate, UpdateBy};
use crate::id_values::{make_ids_one_text, refuse_values_that_are_no_id};
use crate::job_with_record::JobWithRecord;
use crate::longest_texts::refuse_longer_texts;
use crate::metadata::{
    find_column, is_server_owned_on_create, list_order_spec, operational_wildcard_for,
};
use crate::named_records::NamedIds;
use crate::project_references::{self, refusal_message, RefusedRecords};
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::query::{
    clean_nul_write_columns, compile_insert, extract_uuid, stringify_json_text_columns,
    ScopedQueryBranch,
};
use crate::rbac::{effective_column_permissions, RbacEngine};
use crate::record_actor::stamp_creator;
use crate::record_privacy::{narrows_writes, private_parent_write_reason, PrivateRecordColumn};
use crate::record_rows::{RowInsert, RowWithRecord};
use crate::relation_id;
use crate::stored_boolean::{make_switches_booleans, refuse_values_no_switch_stores};
use crate::time_zones::refuse_unknown_time_zones;
use crate::typed_columns::{read_typed_values, store_typed_values};
use crate::unique_constraints::{
    is_numbers_taken_name, unique_when_required_spec, FREE_NAME_ATTEMPTS,
};
use crate::unknown_choices::{refuse_unknown_choices, unknown_choices_sent};
use chrono::Utc;
use futures::future::BoxFuture;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use uuid::Uuid;

struct AfterCreateInsert<'a> {
    ctx: HookContext<'a>,
    hooks: Option<&'a dyn ModelHooks>,
    on_create: &'a mut OnCreate,
    persisted: PgRow,
    /// The lists it was made with, as a read answers them.
    lists: PgRow,
    /// The updates written with it, and how many rows each of their statements wrote.
    updates: (Vec<UpdateWithWrite<'a>>, Vec<u64>),
    record_id_uuid: Uuid,
    is_owned_by_creator_first: bool,
    props: &'a InteractionProps,
    /// The job that stores the audit log's entry of it, queued with it.
    owed: Option<JobWithRecord>,
    /// The `WorkflowsOfChange` job queued in the `INSERT` transaction for a table with
    /// `workflow_create` and no create follow-up job of its own (#21714).
    awaited_create_change: Option<WorkflowChange>,
}

impl PgService {
    /// Creates a new record through the complete OneUptime write pipeline:
    /// client `_id` guard -> `CreatePermission` -> `on_before_create` -> ID gen (v7/v4) ->
    /// `Slugify` -> `UserAttribution` -> encrypt/hash -> `INSERT` -> `on_create_success` ->
    /// Audit / Workflow (fail-closed privacy guard) / Realtime emitters.
    pub fn create(
        &self,
        table: &'static PgTableDescriptor,
        raw_data: PgRow,
        props: &InteractionProps,
        initial_fields_left_out: Vec<String>,
    ) -> BoxFuture<'_, Result<CreateResult, DbError>> {
        let mut create_by = CreateBy::new(raw_data, props.clone());
        create_by.fields_left_out = initial_fields_left_out;
        self.create_with(table, create_by)
    }

    /// Node's `create`: `create`, as a `CreateBy` asks it, with the table's hooks run where
    /// `DatabaseService` runs them (see `ModelHooks`).
    pub fn create_with(
        &self,
        table: &'static PgTableDescriptor,
        create_by: CreateBy,
    ) -> BoxFuture<'_, Result<CreateResult, DbError>> {
        Box::pin(async move {
            let hooks = self.hooks_for(table.table_name);
            let ctx = HookContext {
                service: self,
                table,
            };
            let mut handed_back = None;
            let mut statement = FailedStatement::AROUND_WRITE;
            let result = boxed(|| {
                self.create_pipeline(ctx, hooks, create_by, &mut handed_back, &mut statement)
            })
            .await;
            if let (Err(error), Some(hooks)) = (&result, hooks) {
                hooks
                    .on_create_error(ctx, error, handed_back.as_mut(), statement)
                    .await;
            }
            result
        })
    }

    /// The rest of a create, from its `INSERT` on, for a row OneUptime wrote itself in a
    /// transaction of its own: the grouping engine writes the episode it opens and the records it
    /// puts in one under one lock, as Node's create of each would have. The audit log hears of
    /// the row, the table's `on_create_success` hooks run with `create_by`, the workflows that
    /// start on a create of the table start, and open pages hear of it - as of a create through
    /// [`Self::create_with`]. `on_before_create` does not run: the row holds what it would have
    /// written. Reads the row as it is now, and hands back what the hooks made of it; `Ok(None)`
    /// when the row is gone.
    pub fn announce_create(
        &self,
        table: &'static PgTableDescriptor,
        record_id: Uuid,
        create_by: CreateBy,
    ) -> BoxFuture<'_, Result<Option<PgRow>, DbError>> {
        Box::pin(self.announce_written(table, record_id, create_by))
    }

    async fn announce_written(
        &self,
        table: &'static PgTableDescriptor,
        record_id: Uuid,
        create_by: CreateBy,
    ) -> Result<Option<PgRow>, DbError> {
        let persisted = {
            let mut read_as = InteractionProps::root();
            read_as.ignore_hooks = true;
            self.find_one_by_id(table, record_id, None, &read_as)
                .await?
        };
        let Some(persisted) = persisted else {
            return Ok(None);
        };
        let hooks = self
            .hooks_for(table.table_name)
            .filter(|_| !create_by.props.ignore_hooks);
        let ctx = HookContext {
            service: self,
            table,
        };
        let props = create_by.props.clone();
        let mut on_create = OnCreate::new(create_by);
        let record_id_text = record_id.to_string();
        let _creating_guard = CreateInProgressGuard::start(table.table_name, &record_id_text);
        let tenant_id = Self::event_tenant_id(table, &persisted, &props);
        let projects: Vec<String> = tenant_id.clone().into_iter().collect();
        boxed(|| self.tell_of_written_rows(table, &projects, Vec::new())).await;
        boxed(|| {
            self.after_create_media_and_usage(table, record_id, &persisted, tenant_id.as_deref())
        })
        .await;
        let of_record = (record_id, tenant_id.clone());
        boxed(|| self.emit_audit_of_create(table, of_record, &props, None, None)).await;
        let mut announced = persisted;
        if let Some(hooks) = hooks {
            match hooks
                .on_create_success(ctx, &mut on_create, announced)
                .await
            {
                Ok(record) => announced = record,
                Err(error) => {
                    boxed(|| {
                        self.emit_realtime(
                            table,
                            DatabaseRequestType::Create,
                            &record_id_text,
                            tenant_id,
                        )
                    })
                    .await;
                    return Err(error);
                }
            }
            boxed(|| hooks.after_create_owners(ctx, &mut on_create, &announced)).await;
        }
        let new = &on_create;
        boxed(|| {
            self.start_workflows_of_new(
                table,
                new,
                &record_id_text,
                tenant_id.clone(),
                &announced,
                None,
            )
        })
        .await;
        if let Some(hooks) = hooks {
            boxed(|| hooks.on_create_end(ctx, &mut on_create, &announced)).await;
        }
        drop(_creating_guard);
        boxed(|| {
            self.emit_realtime(
                table,
                DatabaseRequestType::Create,
                &record_id_text,
                tenant_id,
            )
        })
        .await;
        Ok(Some(announced))
    }

    /// Goes on with a create whose server stopped, or that a step failed of, once its record was
    /// written: its creator is made its owner, and the table's `on_create_success` hooks run with
    /// `create_by`, as they would have run then, on the record as it is now, and leave out what is
    /// done already ([`OnCreate::resumed`], given `handed_on`); then open pages hear of it. The
    /// audit log and the workflows that start on a create are not told, as Node's follow-up job
    /// told neither: [`Self::finish_create`] starts the workflows too. `Ok(None)` when the record
    /// is gone.
    ///
    /// # Errors
    ///
    /// When a step fails ([`OnCreate::steps_left`]); every other step is done all the same.
    pub fn go_on_with_create(
        &self,
        table: &'static PgTableDescriptor,
        record_id: Uuid,
        create_by: CreateBy,
        handed_on: Value,
    ) -> BoxFuture<'_, Result<Option<PgRow>, DbError>> {
        Box::pin(self.go_on(table, record_id, (create_by, handed_on), false))
    }

    /// Goes on with a create, as [`Self::go_on_with_create`], by the job that the record was
    /// written with ([`OnCreate::job`]): the create did not say that it came to its end, so the
    /// workflows that listen for a new record of its kind start now, but for those that it had
    /// started.
    ///
    /// # Errors
    ///
    /// When a step fails ([`OnCreate::steps_left`]), the workflows among them; every other step is
    /// done all the same.
    pub fn finish_create(
        &self,
        table: &'static PgTableDescriptor,
        record_id: Uuid,
        create_by: CreateBy,
        handed_on: Value,
    ) -> BoxFuture<'_, Result<Option<PgRow>, DbError>> {
        Box::pin(self.go_on(table, record_id, (create_by, handed_on), true))
    }

    async fn go_on(
        &self,
        table: &'static PgTableDescriptor,
        record_id: Uuid,
        (create_by, handed_on): (CreateBy, Value),
        starts_workflows: bool,
    ) -> Result<Option<PgRow>, DbError> {
        let persisted = {
            let mut read_as = InteractionProps::root();
            read_as.ignore_hooks = true;
            self.find_one_by_id(table, record_id, None, &read_as)
                .await?
        };
        let Some(persisted) = persisted else {
            return Ok(None);
        };
        let ctx = HookContext {
            service: self,
            table,
        };
        let props = create_by.props.clone();
        let mut on_create = OnCreate::new(create_by);
        on_create.resumed = Some(handed_on);
        let record_id_text = record_id.to_string();
        let tenant_id = Self::event_tenant_id(table, &persisted, &props);
        let creating_guard = CreateInProgressGuard::start(table.table_name, &record_id_text);
        let is_owned_by_creator_first = is_owned_by_creator_first(table, &props);
        let mut created = persisted;
        let left = &on_create.steps_left;
        if is_owned_by_creator_first {
            boxed(|| self.auto_owner_on_create(table, record_id, &created, &props, left)).await;
        }
        if let Some(hooks) = self.hooks_for(table.table_name) {
            created = hooks
                .on_create_success(ctx, &mut on_create, created)
                .await?;
        }
        let left = &on_create.steps_left;
        if !is_owned_by_creator_first {
            boxed(|| self.auto_owner_on_create(table, record_id, &created, &props, left)).await;
        }
        if let Some(hooks) = self.hooks_for(table.table_name) {
            boxed(|| hooks.after_create_owners(ctx, &mut on_create, &created)).await;
        }
        if starts_workflows {
            let new = &on_create;
            boxed(|| {
                self.start_workflows_of_new(
                    table,
                    new,
                    &record_id_text,
                    tenant_id.clone(),
                    &created,
                    None,
                )
            })
            .await;
        }
        if let Some(hooks) = self.hooks_for(table.table_name) {
            boxed(|| hooks.on_create_end(ctx, &mut on_create, &created)).await;
        }
        drop(creating_guard);
        boxed(|| {
            self.emit_realtime(
                table,
                DatabaseRequestType::Create,
                &record_id_text,
                tenant_id,
            )
        })
        .await;
        if on_create.steps_left.are_any() {
            return Err(DbError::Database(format!(
                "Not every step of the create of this {} could be done.",
                table.record_in_sentence()
            )));
        }
        Ok(Some(created))
    }

    async fn prepare_raw_create_input(
        &self,
        table: &'static PgTableDescriptor,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        // Node's coerceBooleanColumns: every switch as it will be stored, before any check, plan
        // or hook reads one.
        make_switches_booleans(table, &mut create_by.data);
        read_typed_values(table, &mut create_by.data)?;
        // And every ID, which a check reads in fewer spellings than the database.
        make_ids_one_text(table, &mut create_by.data)?;
        read_empty_lists(table, &mut create_by.data);
        RbacEngine::assert_credential_can_write(&create_by.props, DatabaseRequestType::Create)?;
        boxed(|| self.assert_product_is_on_for_write(table, &create_by.props)).await?;
        enforce_tenant_relation_matches_scalar(table, &mut create_by.data, &create_by.props)?;
        fill_id_columns_from_relations(
            table,
            &mut create_by.data,
            &create_by.props,
            DatabaseRequestType::Create,
            &mut create_by.fields_left_out,
        )?;
        refuse_an_id_from_the_caller(&create_by.data, &create_by.props)
    }

    async fn create_pipeline(
        &self,
        ctx: HookContext<'_>,
        hooks: Option<&dyn ModelHooks>,
        mut create_by: CreateBy,
        handed_back: &mut Option<OnCreate>,
        statement: &mut FailedStatement,
    ) -> Result<CreateResult, DbError> {
        let table = ctx.table;
        self.prepare_raw_create_input(table, &mut create_by).await?;
        let hooks = hooks.filter(|_| !create_by.props.ignore_hooks);
        // A new project (`Project`, `tenant_column == Some("_id")`) resolves its own plan in
        // `on_before_create` (`ProjectHooks`, matching Node's `ProjectService.getNewProjectProps`).
        // Defer per-column billing checks until after `on_before_create` so settings are checked
        // against the new project's plan rather than the request's prior project (or none).
        let defer_column_billing = hooks.is_some() && table.tenant_column == Some("_id");
        let pre_hook_plan = create_by.props.current_plan;
        let rbac_res = self
            .config
            .rbac
            .check_create_permission_with_column_billing(
                table,
                &create_by.data,
                &create_by.props,
                std::mem::take(&mut create_by.fields_left_out),
                !defer_column_billing,
            )?;
        refuse_values_no_switch_stores(table, &create_by.data)?;
        refuse_unknown_time_zones(table, &create_by.data)?;
        let server_only_sent = server_only_columns_sent(table, &rbac_res.data, &create_by.props);
        // What is taken out of the create, or written over, may be anything.
        refuse_values_that_are_no_id(table, &rbac_res.data, &server_only_sent)?;
        let mut data = rbac_res.data;
        // Read off what the caller sent, before anything is added to it.
        let picks = archived_picks::picks_of(table, &data, &create_by.props);
        let unknown_choices = unknown_choices_sent(table, &data, &create_by.props);
        // Node's ServerSetColumns: what OneUptime writes on the caller's create, once the
        // caller's own columns are checked - a column of the table only.
        for (column, value) in &create_by.server_set_columns {
            if find_column(table, column).is_some() {
                data.insert(column.clone(), value.clone());
            }
        }
        create_by.data = data;
        create_by.fields_left_out = rbac_res.fields_left_out;
        normalize_bytea_base64_for_hooks(table, &mut create_by.data);
        // What the create asks for may stand already (Node's `create` overrides).
        if let Some(hooks) = hooks {
            if let Some(record) = hooks.standing_record(ctx, &create_by).await? {
                return Ok(CreateResult {
                    record,
                    fields_left_out: create_by.fields_left_out,
                });
            }
        }
        let checked = hooks.map(|_| create_by.data.clone());
        // Before the hooks: what it goes under and names is what its creator may read.
        let (parent, parents, named) =
            boxed(|| self.check_records_of_create(ctx, hooks, &create_by)).await?;
        boxed(|| self.refuse_archived_picks_of_create(table, &picks, &create_by)).await?;
        // Node's ProjectReferencesService.onBeforeCreate, which each of its services runs
        // before its own: the records the create names are its project's.
        if !create_by.props.ignore_hooks {
            boxed(|| project_references::check_create(ctx, hooks, &mut create_by)).await?;
        }
        // And a part it names is one of the parent it names.
        let parts = boxed(|| self.check_parts_named_by_create(table, &create_by, None)).await?;
        let on_create = match hooks.zip(checked) {
            Some((hooks, checked)) => {
                let on_create = handed_back.insert(hooks.on_before_create(ctx, create_by).await?);
                let CreateBy { data, props, .. } = &mut on_create.create_by;
                stamp_tenant_on_create(table, data, props);
                // What a hook set, too, for everything that reads the write from here on.
                make_switches_booleans(table, &mut on_create.create_by.data);
                make_ids_one_text(table, &mut on_create.create_by.data)?;
                refuse_server_only_columns_sent(table, &server_only_sent, &on_create.create_by)?;
                if defer_column_billing || on_create.create_by.props.current_plan != pre_hook_plan {
                    self.config.rbac.check_create_column_billing_permissions(
                        table,
                        &on_create.create_by.data,
                        &on_create.create_by.props,
                    )?;
                }
                self.check_columns_hook_wrote(table, &checked, &on_create.create_by)?;
                // And after them, when they named another parent, or other records.
                boxed(|| {
                    self.check_created_under_private_parent(table, &on_create.create_by, parent)
                })
                .await?;
                boxed(|| {
                    self.check_records_named_by_create(table, &on_create.create_by, Some(&named))
                })
                .await?;
                on_create
            }
            None => {
                refuse_server_only_columns_sent(table, &server_only_sent, &create_by)?;
                handed_back.insert(OnCreate::new(create_by))
            }
        };
        // Under the parent the hooks left it with, or under none. See the helper.
        boxed(|| self.check_create_parents(table, &on_create.create_by, Some(&parents))).await?;
        boxed(|| self.check_parts_named_by_create(table, &on_create.create_by, Some(&parts)))
            .await?;
        // Node's checkNamedPrivateRecords and checkCreateScope, on the record as it will be
        // saved.
        boxed(|| {
            self.check_named_private_records(
                table,
                &on_create.create_by.data,
                &on_create.create_by.props,
            )
        })
        .await?;
        boxed(|| {
            self.check_create_scope_of(
                table,
                &on_create.create_by.data,
                &on_create.create_by.props,
                None,
            )
        })
        .await?;
        // Node's assertFileReferencesOwnedOnCreate: the files it names are its owner's.
        file_references::check_create(self, table, &on_create.create_by.data).await?;
        // And so are those its custom fields name, each stored as the file says it is.
        boxed(|| self.store_files_of_create(table, &mut on_create.create_by)).await?;
        let data = &mut on_create.create_by.data;

        // Node's ListOrderMaintainer.planCreate: append @ListOrderColumn records (both
        // drag-ordered and numbered lists) to the end of their scope when neither the
        // caller nor a hook set the order column (#14404 & #14405).
        boxed(|| self.plan_create_list_order(table, data)).await?;
        let record_id = stamp_create_defaults(table, data);

        if let Some(hooks) = hooks {
            hooks
                .on_before_create_unique_check(ctx, &mut on_create.create_by)
                .await?;
            hooks.on_create_permitted(ctx, on_create).await?;
        }
        let create_by = &mut on_create.create_by;
        refuse_unknown_choices(&unknown_choices, &create_by.data)?;
        stringify_json_text_columns(table, &mut create_by.data);
        clean_nul_write_columns(table, &mut create_by.data);
        refuse_longer_texts(table, &create_by.data, &create_by.props)?;
        store_typed_values(table, &mut create_by.data, false)?;

        // Enforce @TotalItemsBy (e.g. StatusPageHeaderLink / StatusPageFooterLink max 3 per
        // status page), serialized under a transactional lock so concurrent creates cannot pass it.
        boxed(|| self.check_total_items_by_of_create(table, create_by)).await?;

        // Enforce @UniqueColumnBy, @UniqueColumnsTogether, and Project.requireUniqueNames
        // (#14405 Finding 1).
        let name = boxed(|| self.check_unique_values_of_create(table, create_by)).await?;

        // UserAttribution, stamped once the record's checks have passed
        let props = on_create.create_by.props.clone();
        // Node's `isOwnedByCreatorFirst`: a create the caller's permission let through only as one
        // they will own, of a kind with owner rows of its own, makes them its owner before
        // anything else happens to it, or is undone (`creator_owner`).
        let is_owned_by_creator_first = is_owned_by_creator_first(table, &props);
        stamp_creator(table, &mut on_create.create_by.data, &props);
        let _ = self.stamp_switch_attribution(table, &mut on_create.create_by.data, &props);

        // Extract M2M relation arrays before scalar INSERT, and encrypt & hash sensitive
        // columns prior to storage
        let (stored_row, m2m_writes, lists) =
            self.prepare_create_stored_row(table, &on_create.create_by.data, &props)?;
        let rows = self.rows_to_insert(&mut on_create.rows)?;
        // A key that senders present is given to a record that may have it (presented_keys).
        let limits = &mut on_create.create_by.limits;
        limits.extend(self.claims_of_new_record(table, &stored_row));
        for with_record in &rows {
            limits.extend(self.claims_of_new_record(with_record.table, &with_record.row));
        }

        let compiled = compile_insert(table, &stored_row)?;
        let made = (record_id, &stored_row);
        let owed = boxed(|| self.entry_owed_of_create(table, made, &lists, &props)).await;
        let updates = std::mem::take(&mut on_create.updates);
        let mut updates = boxed(|| self.begin_updates_with_write(updates)).await?;
        // Marked for the read replica's routing as it starts, and once it is done, in the
        // caller's project and the record's (Node's `markWriteForReadReplica`).
        let record_tenants: Vec<String> = Self::tenant_of_row(table, &stored_row)
            .into_iter()
            .collect();
        self.config
            .replica_router
            .mark_write(&props, table.table_name, &record_tenants)
            .await;
        let (create_job, awaited_create_change) =
            boxed(|| self.resolve_create_job(table, on_create, record_id, &stored_row, &props))
                .await;
        let mut request = InsertExecRequest {
            table,
            compiled,
            row: stored_row,
            rows,
            m2m_writes,
            updates: updates
                .iter()
                .flat_map(|update| update.statements.iter().cloned())
                .collect(),
            job: create_job,
            limits: std::mem::take(&mut on_create.create_by.limits),
            writes: std::mem::take(&mut on_create.create_by.writes),
            entries: owed.into_iter().collect(),
        };
        *statement = FailedStatement::write(true);
        let create_by = &mut on_create.create_by;
        let inserted =
            boxed(|| self.insert_named(&mut request, name, create_by, (record_id, &lists))).await;
        let owed = request.entries.pop();
        let InsertExecResult {
            row: persisted,
            updated,
        } = match boxed(|| {
            self.finish_create_insert(ctx, hooks, on_create, inserted, &mut updates, *statement)
        })
        .await?
        {
            Ok(exec_result) => exec_result,
            Err(standing) => return Ok(standing),
        };
        *statement = FailedStatement::AROUND_WRITE;
        self.config
            .replica_router
            .mark_write(&props, table.table_name, &record_tenants)
            .await;
        self.tell_of_written_rows(table, &record_tenants, Vec::new())
            .await;

        self.after_create_insert(AfterCreateInsert {
            ctx,
            hooks,
            on_create,
            persisted,
            lists,
            updates: (updates, updated),
            record_id_uuid: record_id,
            is_owned_by_creator_first,
            props: &props,
            owed,
            awaited_create_change,
        })
        .await
    }

    /// Extracts M2M relation writes, encrypts/hashes protected columns, normalizes bytea fields,
    /// and enforces required fields and lists prior to compiling the `INSERT`.
    fn prepare_create_stored_row(
        &self,
        table: &'static PgTableDescriptor,
        data: &PgRow,
        props: &InteractionProps,
    ) -> Result<(PgRow, Vec<M2mWrite>, PgRow), DbError> {
        let mut stored_row = data.clone();
        let (m2m_writes, list_names) = extract_m2m_writes(table, &mut stored_row)?;
        let lists: PgRow = list_names
            .into_iter()
            .zip(&m2m_writes)
            .map(|(name, list)| {
                (
                    name,
                    list.target_ids
                        .iter()
                        .map(|id| json!({ "_id": id }))
                        .collect(),
                )
            })
            .collect();
        self.protect_write_columns(table, &mut stored_row, false, props.is_root)?;
        normalize_bytea_for_wire(table, &mut stored_row);
        if self.executor.enforces_required_fields() {
            check_required_fields(table, &mut stored_row, props)?;
            check_required_lists(table, data, props)?;
        }
        Ok((stored_row, m2m_writes, lists))
    }

    /// Resolves the transactional job written alongside the `INSERT`: a hook's own `on_create.job`
    /// if set, or a `WorkflowsOfChange` job for tables with `workflow_create` and active listeners
    /// (#21714).
    async fn resolve_create_job(
        &self,
        table: &'static PgTableDescriptor,
        on_create: &mut OnCreate,
        record_id: Uuid,
        stored_row: &PgRow,
        props: &InteractionProps,
    ) -> (Option<JobWithRecord>, Option<WorkflowChange>) {
        if let Some(job) = on_create.job.take() {
            return (Some(job), None);
        }
        if !table.workflow_create || !on_create.starts_workflows || self.primary_pool().is_none() {
            return (None, None);
        }
        let create_tenant_id = Self::event_tenant_id(table, stored_row, props);
        let change = self
            .awaited_create_of_insert(
                table,
                record_id,
                create_tenant_id,
                props.effective_workflow_trigger_chain(),
            )
            .await;
        let job = change.as_ref().map(WorkflowChange::job);
        (job, change)
    }

    /// Settles the `INSERT` result: notifies failed companion updates and converts a lost-race
    /// unique collision into the standing record when hooks supply one.
    async fn finish_create_insert(
        &self,
        ctx: HookContext<'_>,
        hooks: Option<&dyn ModelHooks>,
        on_create: &mut OnCreate,
        inserted: Result<InsertExecResult, DbError>,
        updates: &mut Vec<UpdateWithWrite<'_>>,
        statement: FailedStatement,
    ) -> Result<Result<InsertExecResult, CreateResult>, DbError> {
        if let (Err(error), false) = (&inserted, updates.is_empty()) {
            let failed_updates = std::mem::take(updates);
            Self::tell_updates_failed(failed_updates, error, statement).await;
        }
        match (inserted, hooks) {
            (
                Err(taken @ (DbError::NameTaken { .. } | DbError::ValueTaken { .. })),
                Some(hooks),
            ) => {
                let standing = hooks.standing_record(ctx, &on_create.create_by).await?;
                let Some(record) = standing else {
                    return Err(hooks
                        .word_lost_create(ctx, &on_create.create_by, taken)
                        .await);
                };
                Ok(Err(CreateResult {
                    record,
                    fields_left_out: std::mem::take(&mut on_create.create_by.fields_left_out),
                }))
            }
            (inserted, _) => Ok(Ok(inserted?)),
        }
    }

    /// Enforces a table's `@TotalItemsBy` per-scope row limit (e.g. at most 3 header or footer
    /// links per status page) and attaches a transactional lock check so concurrent creates cannot
    /// race past the cap.
    async fn check_total_items_by_of_create(
        &self,
        table: &'static PgTableDescriptor,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        if create_by.props.ignore_hooks {
            return Ok(());
        }
        let Some(spec) = table.total_items_by() else {
            return Ok(());
        };
        let Some(value) = create_by.data.get(spec.column) else {
            return Ok(());
        };
        if value.is_null() {
            return Ok(());
        }
        TotalItemsByLimit::new(table, spec, value.clone())
            .hold(self, create_by)
            .await
    }

    /// Holds the values of a new record to the unique rules of its table. A name OneUptime picked
    /// for the person is numbered first, when it is taken (`RequiredUniqueNames`,
    /// `numbersTakenName`). Returns the name that is held until the record is written, where the
    /// project requires unique names.
    async fn check_unique_values_of_create(
        &self,
        table: &'static PgTableDescriptor,
        create_by: &mut CreateBy,
    ) -> Result<Option<RequiredName>, DbError> {
        let CreateBy {
            data,
            props,
            misc_data_props,
            limits,
            ..
        } = create_by;
        if props.ignore_hooks {
            return Ok(None);
        }
        let mut numbered_from = None;
        if is_numbers_taken_name(misc_data_props) {
            numbered_from = unique_when_required_spec(table.table_name)
                .and_then(|spec| data.get(spec.column).cloned());
            boxed(|| self.number_taken_name(table, data, props, None)).await?;
        }
        let (mut name, unique_limits) =
            boxed(|| self.check_unique_constraints_for_row(table, data, props, None, None)).await?;
        limits.extend(unique_limits);
        if let Some(name) = &mut name {
            name.numbered_from = numbered_from;
        }
        Ok(name)
    }

    /// Writes a new record. When another write got its `name` first, which was free when it was
    /// checked, the create is refused as that check refuses it. A name OneUptime picked for the
    /// person takes the next free number instead.
    async fn insert_named(
        &self,
        request: &mut InsertExecRequest,
        mut name: Option<RequiredName>,
        create_by: &mut CreateBy,
        (record_id, lists): (Uuid, &PgRow),
    ) -> Result<InsertExecResult, DbError> {
        let table = request.table;
        let limits = std::mem::take(&mut request.limits);
        let mut tries = 0;
        loop {
            tries += 1;
            request.limits.clone_from(&limits);
            request
                .limits
                .extend(name.iter().map(RequiredName::as_limit));
            let refusal = match self.executor.insert(request).await {
                Err(refusal @ DbError::NameTaken { .. }) => refusal,
                Err(refusal) => {
                    let props = &create_by.props;
                    return Err(self.word_taken_key(table, refusal, props).await);
                }
                inserted => return inserted,
            };
            let picked = (name.as_ref())
                .and_then(|name| Some((name.column, name.numbered_from.clone()?)))
                .filter(|_| tries < FREE_NAME_ATTEMPTS);
            let Some((column, picked)) = picked else {
                let props = &create_by.props;
                return Err(self.word_lost_name(name.as_ref(), refusal, props).await);
            };
            create_by.data.insert(column.to_string(), picked);
            name = self.check_unique_values_of_create(table, create_by).await?;
            if let Some(numbered) = create_by.data.get(column) {
                request.row.insert(column.to_string(), numbered.clone());
            }
            request.compiled = compile_insert(table, &request.row)?;
            let made = (record_id, &request.row);
            let owed = self.entry_owed_of_create(table, made, lists, &create_by.props);
            request.entries = owed.await.into_iter().collect();
        }
    }

    /// The inserts of the rows that go with a record ([`OnCreate::rows`]), each given its id and
    /// what else a create of OneUptime's own fills in.
    fn rows_to_insert(&self, rows: &mut [RowWithRecord]) -> Result<Vec<RowInsert>, DbError> {
        let root = InteractionProps::root();
        let mut inserts = Vec::with_capacity(rows.len());
        for with_record in rows {
            let (table, data) = (with_record.table, &mut with_record.data);
            stamp_create_defaults(table, data);
            stamp_creator(table, data, &root);
            let mut row = data.clone();
            stringify_json_text_columns(table, &mut row);
            clean_nul_write_columns(table, &mut row);
            store_typed_values(table, &mut row, false)?;
            self.protect_write_columns(table, &mut row, false, true)?;
            normalize_bytea_for_wire(table, &mut row);
            if self.executor.enforces_required_fields() {
                check_required_fields(table, &mut row, &root)?;
            }
            inserts.push(RowInsert {
                table,
                compiled: compile_insert(table, &row)?,
                row,
            });
        }
        Ok(inserts)
    }

    async fn plan_create_list_order(
        &self,
        table: &'static PgTableDescriptor,
        data: &mut PgRow,
    ) -> Result<(), DbError> {
        let Some(spec) = list_order_spec(table.table_name) else {
            return Ok(());
        };
        if find_column(table, spec.column).is_none()
            || !data.get(spec.column).is_none_or(Value::is_null)
        {
            return Ok(());
        }
        let mut scope_query = Map::new();
        for scope_col in spec.scope_columns {
            match data.get(*scope_col).and_then(relation_id::read) {
                Some(val) => {
                    scope_query.insert((*scope_col).to_string(), Value::String(val));
                }
                None => return Ok(()),
            }
        }
        let mut sib_select = Map::new();
        sib_select.insert("_id".to_string(), Value::Bool(true));
        sib_select.insert(spec.column.to_string(), Value::Bool(true));
        if find_column(table, "createdAt").is_some() {
            sib_select.insert("createdAt".to_string(), Value::Bool(true));
        }
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let found = boxed(|| {
            self.find_by(
                table,
                scope_query,
                Some(&sib_select),
                None,
                0,
                10_000,
                &root,
                false,
            )
        })
        .await?;
        let siblings: Vec<crate::list_order::ListOrderItem> = found
            .rows
            .iter()
            .filter_map(|row| {
                let id = row.get("_id").and_then(relation_id::read)?;
                let value = row.get(spec.column).and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_i64().map(|i| i as f64))
                        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
                });
                let created_at = row
                    .get("createdAt")
                    .and_then(Value::as_str)
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.timestamp_millis());
                Some(crate::list_order::ListOrderItem {
                    id,
                    value,
                    created_at,
                })
            })
            .collect();
        let max_order = match find_column(table, spec.column).map(|c| c.sql_type) {
            Some("smallint") => i64::from(i16::MAX),
            Some("integer" | "int4") => i64::from(i32::MAX),
            _ => i64::MAX,
        };
        let min_order = match find_column(table, spec.column).map(|c| c.sql_type) {
            Some("smallint") => i64::from(i16::MIN),
            Some("integer" | "int4") => i64::from(i32::MIN),
            _ => i64::MIN,
        };
        let order_value = if spec.is_numbered_list {
            let max_num = siblings
                .iter()
                .filter_map(|s| s.value)
                .fold(0.0_f64, f64::max)
                .floor() as i64;
            json!(max_num.saturating_add(1).clamp(min_order, max_order))
        } else {
            let sort_order = crate::list_order::SortOrder::from_descending(spec.descending);
            let next_val = crate::list_order::append_value(&siblings, sort_order);
            if next_val.fract() == 0.0 {
                json!((next_val as i64).clamp(min_order, max_order))
            } else {
                json!(next_val)
            }
        };
        data.insert(spec.column.to_string(), order_value);
        Ok(())
    }

    async fn after_create_insert(
        &self,
        req: AfterCreateInsert<'_>,
    ) -> Result<CreateResult, DbError> {
        let AfterCreateInsert {
            ctx,
            hooks,
            on_create,
            mut persisted,
            lists,
            updates: (updates, updated),
            record_id_uuid,
            is_owned_by_creator_first,
            props,
            owed,
            awaited_create_change,
        } = req;
        let table = ctx.table;
        // Decrypt for caller & hooks
        self.decrypt_row(table, &mut persisted);

        // Node: in the audit log at once, as inserted; then `onCreateSuccess`; then the
        // workflows; open pages hear of the record last, and even when `onCreateSuccess`
        // fails, as the record is kept.
        let record_id = record_id_uuid.to_string();
        // Hold `RecordsBeingCreated` until after `on-create` workflow emission so updates
        // performed inside `on_create_success` mark `is_part_of_create = true` (#14146).
        let _creating_guard = CreateInProgressGuard::start(table.table_name, &record_id);
        // Its creator's own, before anything else: or the create is undone (Node's
        // `makeCreatorOwnerOrUndo`).
        if is_owned_by_creator_first {
            let owned =
                boxed(|| self.make_creator_owner_or_undo(table, record_id_uuid, &persisted, props))
                    .await;
            if let Err(undone) = owned {
                self.forget_entry(owed.as_ref()).await;
                self.take_back_awaited_create(awaited_create_change.as_ref())
                    .await;
                return Err(undone);
            }
        }
        let tenant_id = Self::event_tenant_id(table, &persisted, props);
        // Best-effort ShownImages + PublishedImages (`#14421` Finding 7) and
        // ProjectUsageChanged on first product record (`#14486` Finding 8).
        boxed(|| {
            self.after_create_media_and_usage(
                table,
                record_id_uuid,
                &persisted,
                tenant_id.as_deref(),
            )
        })
        .await;
        boxed(|| {
            self.emit_audit_of_create(
                table,
                (record_id_uuid, tenant_id.clone()),
                props,
                Some(&lists),
                owed,
            )
        })
        .await;
        boxed(|| self.finish_updates_with_write(updates, updated)).await;
        if let Some(hooks) = hooks {
            match hooks.on_create_success(ctx, on_create, persisted).await {
                Ok(record) => persisted = record,
                Err(error) => {
                    self.take_back_awaited_create(awaited_create_change.as_ref())
                        .await;
                    boxed(|| {
                        self.emit_realtime(
                            table,
                            DatabaseRequestType::Create,
                            &record_id,
                            tenant_id,
                        )
                    })
                    .await;
                    return Err(error);
                }
            }
        }
        // Node's `autoOwnerOnCreate`: its creator one of its owners, once its hooks are done,
        // best effort (a create its owning relied on made them one already, above).
        if !props.ignore_hooks && !is_owned_by_creator_first {
            let left = &on_create.steps_left;
            boxed(|| self.auto_owner_on_create(table, record_id_uuid, &persisted, props, left))
                .await;
        }
        if let Some(hooks) = hooks {
            boxed(|| hooks.after_create_owners(ctx, on_create, &persisted)).await;
        }
        let new = &*on_create;
        boxed(|| {
            self.start_workflows_of_new(
                table,
                new,
                &record_id,
                tenant_id.clone(),
                &persisted,
                awaited_create_change.as_ref(),
            )
        })
        .await;
        if let Some(hooks) = hooks {
            boxed(|| hooks.on_create_end(ctx, on_create, &persisted)).await;
        }
        drop(_creating_guard);
        boxed(|| self.emit_realtime(table, DatabaseRequestType::Create, &record_id, tenant_id))
            .await;
        if let Some(shortfall) = on_create.shortfall.take() {
            return Err(shortfall);
        }

        for (name, list) in lists {
            persisted.entry(name).or_insert(list);
        }
        Ok(CreateResult {
            record: persisted,
            fields_left_out: std::mem::take(&mut on_create.create_by.fields_left_out),
        })
    }

    /// Node's `checkCreatePermissionsOnRecord`, of what `on_before_create` wrote: a column the
    /// hook set or changed is one the create's props must be able to set, unless it is
    /// OneUptime's to set (a server-owned column, or one whose create list is empty: no caller's
    /// own value got this far) or the props are OneUptime's or a master admin's.
    fn check_columns_hook_wrote(
        &self,
        table: &PgTableDescriptor,
        checked: &PgRow,
        create_by: &CreateBy,
    ) -> Result<(), DbError> {
        if writes_any_row(&create_by.props) {
            return Ok(());
        }
        let written: PgRow = create_by
            .data
            .iter()
            .filter(|(column, value)| checked.get(*column) != Some(*value))
            .filter(|(column, _)| {
                find_column(table, column).is_some_and(|col| {
                    let may_set =
                        effective_column_permissions(table, col, DatabaseRequestType::Create);
                    !is_server_owned_on_create(col) && !may_set.is_empty()
                })
            })
            .map(|(column, value)| (column.clone(), value.clone()))
            .collect();
        if written.is_empty() {
            return Ok(());
        }
        self.config
            .rbac
            .check_create_permission(table, &written, &create_by.props, Vec::new())
            .map(|_| ())
    }

    /// Node's `checkCallerMayCreate`: whether a create of `data` made with `props` would be let
    /// through, asked without making it - the checks `create_with` runs before it writes, in its
    /// order: the record's project and the ids its relations name, no `_id` of the caller's own,
    /// the table's create permission and its columns (`check_create_permission`), a part going
    /// on a private incident, alert or episode only through its owners, every record it names
    /// held to its project - looked up here, as for a create that runs no hooks - and a part it
    /// names to the parent it names, and what the caller's create permission reaches
    /// (`check_create_scope_of`). The table's own hooks, and what they decide besides, are not
    /// asked. Throws what the create would throw.
    pub async fn check_caller_may_create(
        &self,
        table: &'static PgTableDescriptor,
        data: PgRow,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let mut data = data;
        let mut fields_left_out = Vec::new();
        make_switches_booleans(table, &mut data);
        read_typed_values(table, &mut data)?;
        make_ids_one_text(table, &mut data)?;
        read_empty_lists(table, &mut data);
        enforce_tenant_relation_matches_scalar(table, &mut data, props)?;
        fill_id_columns_from_relations(
            table,
            &mut data,
            props,
            DatabaseRequestType::Create,
            &mut fields_left_out,
        )?;
        if !props.is_root
            && !props.is_master_admin
            && data.get("_id").is_some_and(|id| !id.is_null())
        {
            return Err(DbError::BadData(
                "Client-supplied '_id' is not allowed on create.".to_string(),
            ));
        }
        let checked =
            self.config
                .rbac
                .check_create_permission(table, &data, props, fields_left_out)?;
        refuse_values_no_switch_stores(table, &data)?;
        refuse_unknown_time_zones(table, &data)?;
        let unknown_choices = unknown_choices_sent(table, &checked.data, props);
        refuse_unknown_choices(&unknown_choices, &checked.data)?;
        let server_only_sent = server_only_columns_sent(table, &checked.data, props);
        refuse_values_that_are_no_id(table, &checked.data, &server_only_sent)?;
        let mut create_by = CreateBy {
            data: checked.data,
            misc_data_props: Map::new(),
            props: props.clone(),
            fields_left_out: checked.fields_left_out,
            server_set_columns: PgRow::new(),
            caller_holds_follow_up: false,
            defer_state_change_feed: false,
            limits: Vec::new(),
            writes: Vec::new(),
        };
        let ctx = HookContext {
            service: self,
            table,
        };
        let (_, parents, _) = self.check_records_of_create(ctx, None, &create_by).await?;
        self.check_named_private_records(table, &create_by.data, props)
            .await?;
        project_references::check_create(ctx, None, &mut create_by).await?;
        self.check_parts_named_by_create(table, &create_by, None)
            .await?;
        refuse_server_only_columns_sent(table, &server_only_sent, &create_by)?;
        self.check_create_parents(table, &create_by, Some(&parents))
            .await?;
        self.check_create_scope_of(table, &create_by.data, props, None)
            .await
    }

    /// What a create goes under and names, asked before its hooks run: the private record it goes
    /// under, its parents, and the records in its lists and fields. One that is refused for a
    /// record that is not in the project is refused for every one it names, what the checks after
    /// these would say of them too.
    async fn check_records_of_create(
        &self,
        ctx: HookContext<'_>,
        hooks: Option<&dyn ModelHooks>,
        create_by: &CreateBy,
    ) -> Result<(Option<Uuid>, Vec<String>, NamedIds), DbError> {
        let CreateBy { data, props, .. } = create_by;
        let (table, mut refused) = (ctx.table, RefusedRecords::default());
        // Node's CreatePermission.checkParentPermission: a part goes on a private record only
        // through its owners, and under a parent its creator may read.
        let private = boxed(|| self.check_created_under_private_parent(table, create_by, None));
        let private = refused.kept(private.await)?;
        let parents = boxed(|| self.check_create_parents(table, create_by, None));
        let parents = refused.kept(parents.await)?;
        // Node's checkNamedLists: the records it names are ones its creator may read.
        let named = boxed(|| self.check_records_named_by_create(table, create_by, None));
        let named = refused.kept(named.await)?;
        if let (Some(private), Some(parents), Some(named)) = (private, parents, named) {
            return Ok((private, parents, named));
        }
        let about = boxed(|| self.check_named_private_records(table, data, props));
        refused.kept(about.await)?;
        if !props.ignore_hooks {
            let references =
                boxed(|| project_references::check_references_of_create(ctx, hooks, create_by));
            refused.kept(references.await)?;
        }
        Err(refused.told(table, data))
    }

    /// Node's `CreatePermission.checkParentIds`, for a parent that can be private: a part of a
    /// private incident, alert or episode - a note, an owner, a state change, a member - goes
    /// on it, or moves to it (`op`), only with the permission of a team that owns it or of a
    /// person who does. `sent` is the parent the write names, as it names it. One the caller
    /// sees is refused in so many words; one they do not, as one that does not exist - telling
    /// them nothing about it. Nothing to ask of a parent that is not private, of one that does
    /// not exist (the reference checks answer for those), or of a caller who acts on every
    /// private record.
    pub(super) async fn check_private_parent(
        &self,
        table: &'static PgTableDescriptor,
        (parent, sent, id): (PrivateRecordColumn, &Value, Uuid),
        props: &InteractionProps,
        op: DatabaseRequestType,
    ) -> Result<(), DbError> {
        if self
            .private_record_reached(table, op, id, parent.kind, props)
            .await?
        {
            return Ok(());
        }
        let records = parent.kind.records()?;
        // The parent's read rule held (BasePermission.isHeldToParentRead): one who may read
        // none of the parent's kind - a link to an incident, which an alert's reader makes - is
        // told nothing about it.
        let held = RbacEngine::held_permissions_for(props, props.tenant_id.as_deref());
        let wildcard = operational_wildcard_for(records, DatabaseRequestType::Read);
        let seen = match (
            held.is_granted_any(records.read_permissions(), wildcard),
            parent.kind.self_filter(props),
        ) {
            (true, Some(readable)) => !self
                .find_ids_in_project(records, &[id], props, readable)
                .await?
                .is_empty(),
            _ => false,
        };
        if seen {
            return Err(DbError::NotAuthorized(format!(
                "You do not have permission to {} {}. {}",
                op.verb(),
                table.singular_name,
                private_parent_write_reason(parent.kind.noun)
            )));
        }
        let named = sent
            .as_str()
            .map_or(id.to_string(), |text| text.trim().to_string());
        Err(DbError::BadData(refusal_message(
            Some(&table.record_in_sentence()),
            &[format!("{} \"{named}\"", records.singular_name)],
        )))
    }

    /// Node's `CreatePermission.checkParentPermission`, for a parent that can be private: the
    /// parent `create_by` names, held as a create under it (`check_private_parent`) unless it
    /// is `checked`, the one asked about before the hooks ran. The parent it names.
    async fn check_created_under_private_parent(
        &self,
        table: &'static PgTableDescriptor,
        create_by: &CreateBy,
        checked: Option<Uuid>,
    ) -> Result<Option<Uuid>, DbError> {
        let named = parent_named(table, &create_by.data);
        if let Some(named) = named.filter(|(_, _, id)| Some(*id) != checked) {
            let create = DatabaseRequestType::Create;
            self.check_private_parent(table, named, &create_by.props, create)
                .await?;
        }
        Ok(named.map(|(_, _, id)| id))
    }

    /// Node's `UpdatePermission.checkParentPermission`, for a parent that can be private: an
    /// update that moves a part to a private record it is not under yet - one of the rows it
    /// writes, read through `branches`, has another parent - is held as a create under it is
    /// (`check_private_parent`). The parents the rows have are not asked about again, and an
    /// update that writes no row asks nothing.
    pub(super) async fn check_moved_private_parent(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &UpdateBy,
        branches: &[ScopedQueryBranch],
    ) -> Result<(), DbError> {
        let props = &update_by.props;
        let Some(named) = parent_named(table, &update_by.data) else {
            return Ok(());
        };
        if !narrows_writes(table.table_name, props) {
            return Ok(());
        }
        let (parent, _, id) = named;
        let mut select = Map::new();
        select.insert(parent.column.to_string(), Value::Bool(true));
        let rows = self
            .rows_an_update_writes(table, update_by, branches, &select)
            .await?;
        if rows.iter().all(|row| id_in(row, parent.column) == Some(id)) {
            return Ok(());
        }
        self.check_private_parent(table, named, props, DatabaseRequestType::Update)
            .await
    }
}

/// Only the server's own code and a master admin name the `_id` of a new record.
fn refuse_an_id_from_the_caller(data: &PgRow, props: &InteractionProps) -> Result<(), DbError> {
    let names_one = data.get("_id").is_some_and(|id| !id.is_null());
    if names_one && !props.is_root && !props.is_master_admin {
        return Err(DbError::BadData(
            "Client-supplied '_id' is not allowed on create.".to_string(),
        ));
    }
    Ok(())
}

fn stamp_create_defaults(table: &PgTableDescriptor, data: &mut PgRow) -> Uuid {
    // Generate UUIDv7 for time-ordered tables (@TimeOrderedIds), UUIDv4 otherwise
    let record_id = if let Some(existing_id) = data.get("_id").and_then(|v| extract_uuid(v).ok()) {
        existing_id
    } else if table.has_time_ordered_ids {
        Uuid::now_v7()
    } else {
        Uuid::new_v4()
    };
    data.insert("_id".to_string(), Value::String(record_id.to_string()));

    // Node's generateSlug (@SlugifyColumn): the slug is written from its source column
    // over any slug the data holds. A source that is missing or blank is a random name
    // (Faker.generateName), so every record has a slug; one that is not text (its column
    // is text) is read as missing, where Node would slug its String().
    if let (Some(src_col), Some(dst_col)) = (table.slugify_column, table.save_slug_to_column) {
        let source = data
            .get(src_col)
            .and_then(Value::as_str)
            .filter(|s| !s.trim_matches(is_js_space).is_empty())
            .map_or_else(random_name, ToString::to_string);
        let max_len = find_column(table, dst_col)
            .and_then(|c| c.length)
            .and_then(|s| s.parse::<usize>().ok());
        let slug = Slug::get_slug(&source, max_len);
        data.insert(dst_col.to_string(), Value::String(slug));
    }

    // Timestamps and version
    let now = Value::String(Utc::now().to_rfc3339());
    let stamps = [
        ("createdAt", now.clone()),
        ("updatedAt", now),
        ("version", json!(1)),
    ];
    let held = stamps
        .into_iter()
        .filter(|(column, _)| find_column(table, column).is_some());
    for (column, value) in held {
        data.entry(column.to_string()).or_insert(value);
    }
    record_id
}
