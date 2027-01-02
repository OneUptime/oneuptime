//! Delete pipelines: what a delete checks, tells and takes with it.

use super::*;
use crate::heap_future::boxed;
use crate::hooks::{DeleteBy, FailedStatement, HookContext, ModelHooks, OnDelete};
use crate::metadata::find_column;
use crate::props::{DatabaseRequestType, DbError, InteractionProps};
use crate::query::{compile_delete, single_pk_lookup_id, ScopePredicate, ScopedQueryBranch};
use crate::record_privacy::ServiceRequest;
use crate::rule_emptied_limits;
use futures::future::BoxFuture;
use ou_schema_ir::PgTableDescriptor;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

impl PgService {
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
}
