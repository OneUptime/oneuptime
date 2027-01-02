//! Paginated queries, relation loading, counting, and write-target reads.

use super::*;
use crate::file_references;
use crate::heap_future::boxed;
use crate::hooks::{
    id_query, CountBy, DeleteBy, FindBy, HookContext, ModelHooks, OnFind, UpdateBy,
};
use crate::metadata::{
    find_column, find_relation, find_table, is_count_by_group_column, join_table_columns,
};
use crate::pending_invitee_profiles::{self, MembershipRecord, ProfileReader, WithheldProfile};
use crate::project_references::{self};
use crate::props::{DatabaseRequestType, DbError, InteractionProps, TakenBy};
use crate::query::{
    check_number_of_groups, compile_capped_count, compile_count_by_group,
    compile_paged_find_with_sort_keys, extract_uuid, PagedFindPlan, ScopePredicate,
    ScopedQueryBranch, SelectPlan, SelectedRelation,
};
use crate::rbac::RbacEngine;
use crate::record_memory::{bytes_of, RecordMemory};
use crate::record_privacy::{relation_conditions, service_narrowing, ServiceRequest};
use futures::future::BoxFuture;
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use uuid::Uuid;

/// What the copies of `related` take that the records naming them get, one for each of `named`.
fn bytes_of_copies(related: &HashMap<Uuid, PgRow>, named: impl Iterator<Item = Uuid>) -> usize {
    let bytes = related.iter().map(|(id, record)| (id, bytes_of(record)));
    let bytes: HashMap<&Uuid, usize> = bytes.collect();
    named.filter_map(|id| bytes.get(&id)).sum()
}

/// Whether `plan` selects more of the records of `rel` than the id, which the row itself stores.
fn reads_beyond_id(plan: &SelectPlan, rel: &SelectedRelation) -> bool {
    plan.select_map
        .get(rel.property_name)
        .and_then(Value::as_object)
        .is_some_and(|select| {
            select
                .iter()
                .any(|(key, wanted)| key != "_id" && project_references::is_truthy(wanted))
        })
}

/// The related records that a read fills in, by id, with the project of each that has one.
#[derive(Default)]
struct Related {
    records: HashMap<Uuid, PgRow>,
    projects: HashMap<Uuid, Uuid>,
}

impl Related {
    /// Whether the record `id` is of `project`, or of none, as a person is, or a probe that
    /// OneUptime runs for everybody.
    fn is_of(&self, id: Uuid, project: Option<Uuid>) -> bool {
        self.projects
            .get(&id)
            .is_none_or(|theirs| project == Some(*theirs))
    }
}

pub(super) struct ReadRowsRequest<'a> {
    pub(super) table: &'static PgTableDescriptor,
    pub(super) branches: Vec<ScopedQueryBranch>,
    pub(super) raw_select: Option<&'a Map<String, Value>>,
    pub(super) raw_sort: Option<&'a Map<String, Value>>,
    pub(super) sort_keys: Option<&'a [String]>,
    pub(super) page: (u64, u32),
    pub(super) props: &'a InteractionProps,
    pub(super) include_deleted: bool,
    pub(super) use_read_replica: bool,
    pub(super) audience_project_id: Option<Uuid>,
    /// The room its records have in memory.
    pub(super) memory: RecordMemory,
}

type WithheldProfilesFuture<'a> =
    Pin<Box<dyn Future<Output = Result<HashMap<Uuid, WithheldProfile>, DbError>> + Send + 'a>>;

impl PgService {
    /// Queries paginated rows with full RBAC, `PagedFind`, decryption, M2M hydration,
    /// per-record column withholding, and retired column null backfill.
    ///
    /// `raw_sort` is one column: a read by several asks `find_with`, with
    /// [`FindBy::in_order_of`].
    #[allow(clippy::too_many_arguments)]
    pub fn find_by(
        &self,
        table: &'static PgTableDescriptor,
        raw_query: Map<String, Value>,
        raw_select: Option<&Map<String, Value>>,
        raw_sort: Option<&Map<String, Value>>,
        skip: u64,
        limit: u32,
        props: &InteractionProps,
        include_deleted: bool,
    ) -> BoxFuture<'_, Result<FindResult, DbError>> {
        let mut find_by = FindBy::new(raw_query, props.clone());
        find_by.select = raw_select.cloned();
        find_by.sort = raw_sort.cloned();
        find_by.skip = skip;
        find_by.limit = limit;
        find_by.include_deleted = include_deleted;
        self.find_with(table, find_by)
    }

    /// Node's `findBy`: `find_by`, as a `FindBy` asks it, with the table's hooks run where
    /// `DatabaseService` runs them (see `ModelHooks`).
    pub fn find_with(
        &self,
        table: &'static PgTableDescriptor,
        find_by: FindBy,
    ) -> BoxFuture<'_, Result<FindResult, DbError>> {
        debug_assert!(
            find_by.sort_keys.is_some() || find_by.sort.as_ref().is_none_or(|sort| sort.len() < 2),
            "a read of {} by several columns does not say which goes first: ask for it with \
             `FindBy::in_order_of`",
            table.table_name
        );
        Box::pin(async move {
            let hooks = self.hooks_for(table.table_name);
            let ctx = HookContext {
                service: self,
                table,
            };
            let result = boxed(|| self.find_pipeline(ctx, hooks, find_by)).await;
            if let (Err(error), Some(hooks)) = (&result, hooks) {
                hooks.on_find_error(ctx, error).await;
            }
            result
        })
    }

    pub(super) async fn find_pipeline(
        &self,
        ctx: HookContext<'_>,
        hooks: Option<&dyn ModelHooks>,
        mut find_by: FindBy,
    ) -> Result<FindResult, DbError> {
        let table = ctx.table;
        let privacy = service_narrowing(table.table_name, &find_by.props, ServiceRequest::Find);
        find_by.narrowed_by.extend(privacy);
        let hooks = hooks.filter(|_| !find_by.props.ignore_hooks);
        let mut on_find = match hooks {
            Some(hooks) => {
                // Node's checkCallerBeforeHooks: no hook runs for a caller the read refuses
                // whatever it asks.
                self.config.rbac.check_public_and_credential_rules(
                    table,
                    &find_by.props,
                    DatabaseRequestType::Read,
                )?;
                hooks.on_before_find(ctx, find_by).await?
            }
            None => OnFind::new(find_by),
        };

        let (rows, plan) = self.read_permitted(table, &on_find.find_by).await?;
        let rows = match hooks {
            Some(hooks) => hooks.on_find_success(ctx, &mut on_find, rows).await?,
            None => rows,
        };

        Ok(FindResult {
            rows,
            strategy: plan.strategy,
            retired_columns: plan.select_plan.retired_columns,
        })
    }

    /// The rows `find_by` asks for, as its props may read them: only the columns it names,
    /// each of which the caller must be allowed to read (see [`select_of_a_read`]).
    pub(super) async fn read_permitted(
        &self,
        table: &'static PgTableDescriptor,
        find_by: &FindBy,
    ) -> Result<(Vec<PgRow>, PagedFindPlan), DbError> {
        let select = select_of_a_read(find_by);
        let select = select.as_deref();
        let sort = find_by.sort.as_ref();
        let props = &find_by.props;
        let rbac_res = self.config.rbac.check_query_permissions(
            table,
            &find_by.query,
            select,
            sort,
            props,
            DatabaseRequestType::Read,
            None,
        )?;

        let use_replica = self
            .should_use_replica(props, table.table_name, false)
            .await;
        let (mut rows, plan) = self
            .read_rows(ReadRowsRequest {
                table,
                branches: narrowed(rbac_res.branches, &find_by.narrowed_by),
                raw_select: select,
                raw_sort: sort,
                sort_keys: find_by.sort_keys.as_deref(),
                page: (find_by.skip, find_by.limit),
                props,
                include_deleted: find_by.include_deleted,
                use_read_replica: use_replica,
                // Whose reader is everyone who may see what the read is for (#9934).
                audience_project_id: props.audience().map(|audience| audience.project_id),
                memory: RecordMemory::of(props, find_by.limit),
            })
            .await?;

        // The columns that the caller reads on some of the records only, by labels or owners.
        if !rbac_res.withholding.is_empty() {
            let row_ids: Vec<Uuid> = rows
                .iter()
                .filter_map(|r| r.get("_id").and_then(|v| extract_uuid(v).ok()))
                .collect();
            if !row_ids.is_empty() {
                self.apply_withholding(table, &mut rows, &row_ids, &rbac_res.withholding)
                    .await?;
            }
        }
        // And the related records' columns their own read keeps from the caller.
        self.withhold_related_columns(table, select, props, &mut rows)
            .await?;
        // And the files of theirs that the caller may not see.
        self.keep_readable_files(table, select, props, &mut rows)
            .await?;
        Ok((rows, plan))
    }

    /// [`file_references::keep_readable_files`], which reads whose the files are as OneUptime:
    /// a read within a read.
    fn keep_readable_files<'a>(
        &'a self,
        table: &'static PgTableDescriptor,
        select: Option<&'a Map<String, Value>>,
        props: &'a InteractionProps,
        rows: &'a mut [PgRow],
    ) -> Pin<Box<dyn Future<Output = Result<(), DbError>> + Send + 'a>> {
        Box::pin(file_references::keep_readable_files(
            self, table, select, props, rows,
        ))
    }

    /// The rows `branches` reach, a page of them, with the related records `raw_select`
    /// selects, decrypted, and with retired columns backfilled as `null`.
    pub(super) async fn read_rows(
        &self,
        req: ReadRowsRequest<'_>,
    ) -> Result<(Vec<PgRow>, PagedFindPlan), DbError> {
        let ReadRowsRequest {
            table,
            branches,
            raw_select,
            raw_sort,
            sort_keys,
            page: (skip, limit),
            props,
            include_deleted,
            use_read_replica,
            audience_project_id,
            memory,
        } = req;
        let plan = compile_paged_find_with_sort_keys(
            table,
            &branches,
            raw_select,
            raw_sort,
            sort_keys,
            skip,
            limit,
            props,
            include_deleted,
        )?;
        let mut rows = self
            .executor
            .find(&FindExecRequest {
                table,
                compiled: plan.primary_sql.clone(),
                branches,
                select_plan: plan.select_plan.clone(),
                sort_items: plan.sort_items.clone(),
                skip,
                limit,
                props: props.clone(),
                include_deleted,
                use_read_replica,
                memory: memory.clone(),
            })
            .await?;
        self.load_relations(
            table,
            &mut rows,
            &plan.select_plan,
            props,
            audience_project_id,
            &memory,
        )
        .await?;
        for row in &mut rows {
            self.decrypt_for_reader(table, row)?;
            for retired_col in &plan.select_plan.retired_columns {
                row.insert(retired_col.clone(), Value::Null);
            }
        }
        Ok((rows, plan))
    }

    /// Fills in the related records a read selects, each with the columns it selects of
    /// them: a many-to-one relation as its row (`null` when there is none), a many-to-many
    /// one as the list of its rows, in the order the join table gives them (Node: TypeORM's
    /// relations, loaded with the read). A related row that is deleted is left out, as
    /// TypeORM's join leaves it out, and the column holding a related row's id is only kept
    /// when the read selects it as well. A related record that is, or is a part of, a private
    /// record `props` does not see is left out too (`seen_related`). So is one of another project
    /// than the row that names it, whoever reads: an earlier release could store such an id. The
    /// id alone is told as it is stored: a grant or a rule limited to that record alone must not
    /// read as one without a limit. Each record that names a related one gets a copy of it:
    /// `memory` counts them all before the first is made.
    async fn load_relations(
        &self,
        table: &PgTableDescriptor,
        rows: &mut [PgRow],
        plan: &SelectPlan,
        props: &InteractionProps,
        audience_project_id: Option<Uuid>,
        memory: &RecordMemory,
    ) -> Result<(), DbError> {
        if plan.m2o_relations.is_empty() && plan.m2m_relations.is_empty() {
            return Ok(());
        }
        let project_of = |row: &PgRow| table.tenant_column.and_then(|column| id_in(row, column));
        let projects: Vec<Option<Uuid>> = rows.iter().map(project_of).collect();
        let is_told =
            |rel: &SelectedRelation, related: &Related, id: Uuid, project: Option<Uuid>| {
                table.tenant_column.is_none()
                    || !reads_beyond_id(plan, rel)
                    || related.is_of(id, project)
            };
        let many_to_one = plan
            .m2o_relations
            .iter()
            .filter_map(|rel| Some((rel, rel.join_column?, find_table(rel.target_table)?)));
        for (rel, fk, target) in many_to_one {
            let ids = rows.iter().filter_map(|row| id_in(row, fk)).collect();
            let taken_before = memory.taken();
            let mut related = self
                .read_related(target, plan, rel, ids, audience_project_id, memory)
                .await?;
            let named: Vec<Option<Uuid>> = rows
                .iter()
                .zip(&projects)
                .map(|(row, project)| {
                    id_in(row, fk).filter(|id| is_told(rel, &related, *id, *project))
                })
                .collect();
            let related = &mut related.records;
            self.seen_related(table, (rel, target), plan, props, related)
                .await?;
            self.withhold_pending_user_rows(target, rel, plan, props, audience_project_id, related)
                .await?;
            let keep_fk = plan.select_map.contains_key(fk);
            let copies = bytes_of_copies(related, named.iter().copied().flatten());
            memory.take(copies)?;
            for (row, named) in rows.iter_mut().zip(named) {
                let found = named.and_then(|id| related.get(&id)).cloned();
                row.insert(
                    rel.property_name.to_string(),
                    found.map_or(Value::Null, Value::Object),
                );
                if !keep_fk {
                    row.remove(fk);
                }
            }
            memory.back_to(taken_before + copies);
        }

        let projects: HashMap<Uuid, Uuid> = rows
            .iter()
            .zip(projects)
            .filter_map(|(row, project)| Some((id_in(row, "_id")?, project?)))
            .collect();
        let row_ids: Vec<Uuid> = rows.iter().filter_map(|row| id_in(row, "_id")).collect();
        let many_to_many = plan.m2m_relations.iter().filter_map(|rel| {
            let relation = find_relation(table, rel.property_name)?;
            Some((
                rel,
                relation,
                rel.join_table?,
                find_table(rel.target_table)?,
            ))
        });
        for (rel, relation, join_table, target) in many_to_many {
            let (src_col, dst_col) = join_table_columns(table, relation);
            let taken_before = memory.taken();
            let mut pairs = self
                .executor
                .read_m2m_pairs(join_table, &src_col, &dst_col, &row_ids)
                .await?;
            memory.take(size_of_val(pairs.as_slice()))?;
            let ids = pairs.iter().map(|(_, dst)| *dst).collect();
            let mut related = self
                .read_related(target, plan, rel, ids, audience_project_id, memory)
                .await?;
            pairs.retain(|(src, dst)| is_told(rel, &related, *dst, projects.get(src).copied()));
            let related = &mut related.records;
            self.seen_related(table, (rel, target), plan, props, related)
                .await?;
            self.withhold_pending_user_rows(target, rel, plan, props, audience_project_id, related)
                .await?;
            let copies = bytes_of_copies(related, pairs.iter().map(|(_, dst)| *dst));
            memory.take(copies)?;
            let mut lists: HashMap<Uuid, Vec<Value>> = HashMap::new();
            for (src, dst) in pairs {
                if let Some(found) = related.get(&dst) {
                    lists
                        .entry(src)
                        .or_default()
                        .push(Value::Object(found.clone()));
                }
            }
            for row in rows.iter_mut() {
                let list = row
                    .get("_id")
                    .and_then(|v| extract_uuid(v).ok())
                    .and_then(|id| lists.remove(&id))
                    .unwrap_or_default();
                row.insert(rel.property_name.to_string(), Value::Array(list));
            }
            memory.back_to(taken_before + copies);
        }
        let read_to_compare = table
            .tenant_column
            .filter(|column| !plan.select_map.contains_key(*column));
        if let Some(column) = read_to_compare {
            for row in rows.iter_mut() {
                row.remove(column);
            }
        }
        Ok(())
    }

    /// Redacts hydrated `User` relation rows (`PendingInviteeProfiles.withholdFromRows`): strips
    /// account date columns for non-self users and replaces pending-only invitees' profile fields
    /// with their invitation's `inviteeName` (or `null`) and `inviteeEmail`.
    async fn withhold_pending_user_rows(
        &self,
        target: &'static PgTableDescriptor,
        rel: &SelectedRelation,
        plan: &SelectPlan,
        props: &InteractionProps,
        audience_project_id: Option<Uuid>,
        related: &mut HashMap<Uuid, PgRow>,
    ) -> Result<(), DbError> {
        if related.is_empty()
            || target.table_name != pending_invitee_profiles::USER_TABLE_NAME
            || pending_invitee_profiles::sees_every_profile_for_audience(props, audience_project_id)
        {
            return Ok(());
        }
        if !reads_beyond_id(plan, rel) {
            return Ok(());
        }

        let reader_user_id = pending_invitee_profiles::reader_user_id(props, audience_project_id);
        let reader = pending_invitee_profiles::profile_reader(props, None, audience_project_id);
        let preferred_project_id =
            pending_invitee_profiles::reader_project_id(props, None, audience_project_id);

        let withheld = match reader {
            Some(reader) => {
                let candidate_ids: Vec<Uuid> = related
                    .keys()
                    .copied()
                    .filter(|id| reader_user_id != Some(*id))
                    .collect();
                if candidate_ids.is_empty() {
                    HashMap::new()
                } else {
                    self.read_withheld_user_profiles(
                        candidate_ids,
                        reader,
                        reader_user_id,
                        preferred_project_id,
                    )
                    .await?
                }
            }
            None => HashMap::new(),
        };

        for (&person_id, person) in related.iter_mut() {
            pending_invitee_profiles::withhold_from_person(
                person_id,
                person,
                reader_user_id,
                &withheld,
            );
        }
        Ok(())
    }

    pub(super) fn read_withheld_user_profiles<'a>(
        &'a self,
        candidate_ids: Vec<Uuid>,
        reader: ProfileReader,
        reader_user_id: Option<Uuid>,
        preferred_project_id: Option<Uuid>,
    ) -> WithheldProfilesFuture<'a> {
        Box::pin(async move {
            let Some(tm_table) = find_table("TeamMember") else {
                return Ok(HashMap::new());
            };
            let reader_projects: Vec<Uuid> = match reader {
                ProfileReader::Project(pid) => vec![pid],
                ProfileReader::User(uid) => {
                    let mut query = Map::new();
                    query.insert("userId".to_string(), Value::String(uid.to_string()));
                    let mut select = Map::new();
                    select.insert("_id".to_string(), Value::Bool(true));
                    select.insert("projectId".to_string(), Value::Bool(true));
                    let branch = ScopedQueryBranch {
                        query,
                        scope_predicates: Vec::new(),
                    };
                    let (rows, _) = self
                        .read_rows(ReadRowsRequest {
                            table: tm_table,
                            branches: vec![branch],
                            raw_select: Some(&select),
                            raw_sort: None,
                            sort_keys: None,
                            page: (0, 10_000),
                            props: &unhooked_root(),
                            include_deleted: false,
                            use_read_replica: false,
                            audience_project_id: None,
                            memory: RecordMemory::of_own_work(),
                        })
                        .await?;
                    let mut pids: Vec<Uuid> =
                        rows.iter().filter_map(|r| id_in(r, "projectId")).collect();
                    pids.sort_unstable();
                    pids.dedup();
                    pids
                }
            };
            if reader_projects.is_empty() {
                return Ok(HashMap::new());
            }

            let mut query = Map::new();
            query.insert(
                "userId".to_string(),
                json!({
                    "_type": "Includes",
                    "value": candidate_ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
                }),
            );
            query.insert(
                "projectId".to_string(),
                json!({
                    "_type": "Includes",
                    "value": reader_projects.iter().map(ToString::to_string).collect::<Vec<_>>(),
                }),
            );
            let mut select = Map::new();
            for col in [
                "_id",
                "userId",
                "projectId",
                "hasAcceptedInvitation",
                "inviteeName",
                "inviteeEmail",
                "createdAt",
            ] {
                select.insert(col.to_string(), Value::Bool(true));
            }
            let branch = ScopedQueryBranch {
                query,
                scope_predicates: Vec::new(),
            };
            let (rows, _) = self
                .read_rows(ReadRowsRequest {
                    table: tm_table,
                    branches: vec![branch],
                    raw_select: Some(&select),
                    raw_sort: None,
                    sort_keys: None,
                    page: (0, 10_000),
                    props: &unhooked_root(),
                    include_deleted: false,
                    use_read_replica: false,
                    audience_project_id: None,
                    memory: RecordMemory::of_own_work(),
                })
                .await?;

            let memberships: Vec<MembershipRecord> = rows
                .iter()
                .filter_map(|row| {
                    Some(MembershipRecord {
                        user_id: id_in(row, "userId")?,
                        project_id: id_in(row, "projectId")?,
                        has_accepted_invitation: row
                            .get("hasAcceptedInvitation")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        invitee_name: row
                            .get("inviteeName")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        invitee_email: row
                            .get("inviteeEmail")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        created_at: row
                            .get("createdAt")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    })
                })
                .collect();

            Ok(pending_invitee_profiles::resolve_withheld_profiles(
                &memberships,
                reader_user_id,
                preferred_project_id,
            ))
        })
    }

    /// Of `related` - the records of `target` the relation `rel` of `table` reached - the ones
    /// `props` sees (Node's `PrivateRecordReadFilter.keepSeenRelatedRecords`, #9102): through a
    /// relation to records that are, or are parts of, private records, which the read selects
    /// more of than the id, a record that is private, or a part of one, and that the caller
    /// does not see is left out - unset, or out of the list. Who sees which is read as
    /// OneUptime, deleted rows too, so that only the rule decides.
    async fn seen_related(
        &self,
        table: &PgTableDescriptor,
        (rel, target): (&SelectedRelation, &'static PgTableDescriptor),
        plan: &SelectPlan,
        props: &InteractionProps,
        related: &mut HashMap<Uuid, PgRow>,
    ) -> Result<(), DbError> {
        let seen = relation_conditions(table, rel.property_name, props, true);
        if related.is_empty() || !reads_beyond_id(plan, rel) || seen.is_empty() {
            return Ok(());
        }
        let ids: Vec<Uuid> = related.keys().copied().collect();
        let seen = self.read_seen_ids(target, ids, seen).await?;
        related.retain(|id, _| seen.contains(id));
        Ok(())
    }

    /// Of `ids`, the records of `target` that meet `seen`, read as OneUptime, deleted rows too.
    pub(crate) fn read_seen_ids<'a>(
        &'a self,
        target: &'static PgTableDescriptor,
        ids: Vec<Uuid>,
        seen: Vec<ScopePredicate>,
    ) -> SeenIds<'a> {
        Box::pin(async move {
            let wanted: Vec<String> = ids.iter().map(ToString::to_string).collect();
            let mut query = Map::new();
            query.insert(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": wanted }),
            );
            let branch = ScopedQueryBranch {
                query,
                scope_predicates: seen,
            };
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
            let (rows, _) = self
                .read_rows(ReadRowsRequest {
                    table: target,
                    branches: vec![branch],
                    raw_select: Some(&select),
                    raw_sort: None,
                    sort_keys: None,
                    page: (0, limit),
                    props: &unhooked_root(),
                    include_deleted: true,
                    use_read_replica: false,
                    audience_project_id: None,
                    memory: RecordMemory::of_own_work(),
                })
                .await?;
            Ok(rows.iter().filter_map(|row| id_in(row, "_id")).collect())
        })
    }

    /// The rows of `target` with the ids `ids` that are not deleted, read as root with the
    /// columns (and their own related records) `plan` selects of `rel`.
    fn read_related<'a>(
        &'a self,
        target: &'static PgTableDescriptor,
        plan: &'a SelectPlan,
        rel: &'a SelectedRelation,
        mut ids: Vec<Uuid>,
        audience_project_id: Option<Uuid>,
        memory: &'a RecordMemory,
    ) -> BoxFuture<'a, Result<Related, DbError>> {
        Box::pin(async move {
            let mut related = Related::default();
            if ids.is_empty() {
                return Ok(related);
            }
            ids.sort_unstable();
            ids.dedup();
            let wanted: Vec<String> = ids.iter().map(ToString::to_string).collect();
            let mut query = Map::new();
            query.insert(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": wanted }),
            );
            let branch = ScopedQueryBranch {
                query,
                scope_predicates: Vec::new(),
            };
            let mut root = InteractionProps::root();
            root.ignore_hooks = true;
            let asked = plan.select_map.get(rel.property_name);
            let mut select = asked
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let read_to_compare = target.tenant_column.filter(|column| {
                select
                    .insert((*column).to_string(), Value::Bool(true))
                    .is_none()
            });
            let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
            let (rows, _) = self
                .read_rows(ReadRowsRequest {
                    table: target,
                    branches: vec![branch],
                    raw_select: Some(&select),
                    raw_sort: None,
                    sort_keys: None,
                    page: (0, limit),
                    props: &root,
                    include_deleted: false,
                    use_read_replica: false,
                    audience_project_id,
                    memory: memory.clone(),
                })
                .await?;
            for mut row in rows {
                let Some(id) = id_in(&row, "_id") else {
                    continue;
                };
                let project = target.tenant_column.and_then(|column| id_in(&row, column));
                related
                    .projects
                    .extend(project.map(|project| (id, project)));
                if let Some(column) = read_to_compare {
                    row.remove(column);
                }
                related.records.insert(id, row);
            }
            Ok(related)
        })
    }

    /// `NameTakenBy.getHolder`: who holds a taken name or value - whether it is archived - with
    /// its id where `props` may read it (`mayRead`: OneUptime itself may; anyone else when a read
    /// of the record by its id, with their own props, finds it). A holder that cannot be read is
    /// never named.
    pub async fn taken_by(
        &self,
        table: &'static PgTableDescriptor,
        id: Option<&str>,
        is_archived: bool,
        props: &InteractionProps,
    ) -> TakenBy {
        let readable = match id.and_then(|id| Uuid::parse_str(id).ok()) {
            None => false,
            Some(_) if props.is_root => true,
            Some(uuid) => {
                let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
                matches!(
                    self.find_one_by_id(table, uuid, Some(&select), props).await,
                    Ok(Some(_))
                )
            }
        };
        TakenBy {
            is_archived,
            id: id.filter(|_| readable).map(str::to_string),
        }
    }

    /// Fetches a single record by primary key `_id` (falling back from replica to primary if absent).
    pub fn find_one_by_id<'a>(
        &'a self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        raw_select: Option<&'a Map<String, Value>>,
        props: &'a InteractionProps,
    ) -> BoxFuture<'a, Result<Option<PgRow>, DbError>> {
        Box::pin(async move {
            let mut found = self
                .find_by(table, id_query(id), raw_select, None, 0, 1, props, false)
                .await?;
            if found.rows.is_empty() && props.use_read_replica {
                let mut primary_props = props.clone();
                primary_props.use_read_replica = false;
                found = self
                    .find_by(
                        table,
                        id_query(id),
                        raw_select,
                        None,
                        0,
                        1,
                        &primary_props,
                        false,
                    )
                    .await?;
            }
            Ok(found.rows.into_iter().next())
        })
    }

    /// Exact or capped (`LIMIT up_to + 1`) count respecting full RBAC.
    pub fn count_by(
        &self,
        table: &'static PgTableDescriptor,
        query: Map<String, Value>,
        up_to: Option<u64>,
        props: &InteractionProps,
        include_deleted: bool,
    ) -> BoxFuture<'_, Result<CountResult, DbError>> {
        let count_by = CountBy::new(query, props.clone());
        Box::pin(self.count_with(table, count_by, up_to, include_deleted))
    }

    /// Node's `countBy`: `count_by`, as a `CountBy` asks it - held, beside the caller's
    /// permissions and the table's own privacy filters, to what it is narrowed by
    /// (`CountBy::narrowed_by`), as `find_with` holds a read. A count beside a read narrowed so
    /// counts what the read reaches.
    pub async fn count_with(
        &self,
        table: &'static PgTableDescriptor,
        mut count_by: CountBy,
        up_to: Option<u64>,
        include_deleted: bool,
    ) -> Result<CountResult, DbError> {
        let privacy = service_narrowing(table.table_name, &count_by.props, ServiceRequest::Count);
        count_by.narrowed_by.extend(privacy);
        let count_by = self.count_as_hooks_leave_it(table, count_by).await?;
        let props = &count_by.props;
        let rbac_res = self.config.rbac.check_query_permissions(
            table,
            &count_by.query,
            None,
            None,
            props,
            DatabaseRequestType::Read,
            None,
        )?;
        let branches = narrowed(rbac_res.branches, &count_by.narrowed_by);
        let compiled = compile_capped_count(table, &branches, up_to, props, include_deleted)?;
        let use_replica = self.should_use_replica(props, table.table_name, true).await;
        let raw_count = self
            .executor
            .count(&CountExecRequest {
                table,
                compiled,
                branches,
                up_to,
                props: props.clone(),
                include_deleted,
                use_read_replica: use_replica,
            })
            .await?;
        if let Some(cap) = up_to {
            if raw_count > cap {
                return Ok(CountResult {
                    count: cap,
                    is_capped: true,
                });
            }
        }
        Ok(CountResult {
            count: raw_count,
            is_capped: false,
        })
    }

    /// How many of the rows `query` names, of those `props` reads, a delete by that query leaves
    /// (Node's `countRowsKeptOnDeleteByQuery`), for whoever ran the delete to say so. None of a
    /// table that keeps no rows, nor of a query that names one row by its id.
    pub async fn count_rows_kept_on_delete(
        &self,
        table: &'static PgTableDescriptor,
        query: Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        match rows_a_delete_leaves(table, &query) {
            Some(kept) => self.count_kept(table, kept, query, props).await,
            None => Ok(0),
        }
    }

    /// Whether a delete by query leaves the row `id` of `table` (Node's
    /// `isRowKeptOnDeleteByQuery`), read as OneUptime: for a hook that holds a delete of one row
    /// by its id to the same rule.
    pub async fn is_row_kept_on_delete(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
    ) -> Result<bool, DbError> {
        let Some(kept) = rows_kept(table.table_name) else {
            return Ok(false);
        };
        let root = InteractionProps::root();
        Ok(self.count_kept(table, kept, id_query(id), &root).await? > 0)
    }

    async fn count_kept(
        &self,
        table: &'static PgTableDescriptor,
        kept: &'static RowsKept,
        query: Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<u64, DbError> {
        let mut count_by = CountBy::new(query, props.clone());
        count_by
            .narrowed_by
            .push(ScopePredicate::KeptOnDelete { kept, stays: true });
        let counted = boxed(|| self.count_with(table, count_by, None, false)).await?;
        Ok(counted.count)
    }

    /// Grouped count (`1..=3` groupable columns, max `1000` groups, `hasMore`) enforcing read ACLs on every grouped column.
    pub async fn count_by_group(
        &self,
        table: &'static PgTableDescriptor,
        query: Map<String, Value>,
        group_by: &[String],
        props: &InteractionProps,
        include_deleted: bool,
    ) -> Result<CountByGroupResult, DbError> {
        check_number_of_groups(group_by)?;
        // What the count would count (Node's narrowGroupedCountQuery).
        let mut count_by = CountBy::new(query, props.clone());
        let privacy = service_narrowing(table.table_name, props, ServiceRequest::Count);
        count_by.narrowed_by.extend(privacy);
        let count_by = self.count_as_hooks_leave_it(table, count_by).await?;
        let props = &count_by.props;
        // Verify caller may read every column named in groupBy by passing them through SelectPermission!
        let mut pseudo_select = Map::new();
        for col in group_by {
            pseudo_select.insert(col.clone(), Value::Bool(true));
        }
        let rbac_res = self.config.rbac.check_query_permissions(
            table,
            &count_by.query,
            Some(&pseudo_select),
            None,
            props,
            DatabaseRequestType::Read,
            None,
        )?;
        let grouped: Vec<&PgColumnDescriptor> = group_by
            .iter()
            .filter_map(|name| find_column(table, name))
            .filter(|column| is_count_by_group_column(column))
            .collect();
        let branches = apply_kept_columns_to_count_by_group_branches(
            table,
            rbac_res.branches,
            &grouped,
            &pseudo_select,
            &count_by.narrowed_by,
            props,
        )?;
        let compiled = compile_count_by_group(table, &branches, group_by, props, include_deleted)?;
        let use_replica = self.should_use_replica(props, table.table_name, true).await;
        self.executor
            .count_by_group(&CountByGroupExecRequest {
                table,
                compiled,
                branches,
                group_by: group_by.to_vec(),
                props: props.clone(),
                include_deleted,
                use_read_replica: use_replica,
            })
            .await
    }

    /// The count `count_by`, as the table's hooks leave it (`ModelHooks::on_before_count`): run
    /// with `ignore_hooks` too, as a Node service's own `countBy` runs for every count, but for
    /// no caller a read refuses whatever it asks.
    pub(super) async fn count_as_hooks_leave_it(
        &self,
        table: &'static PgTableDescriptor,
        count_by: CountBy,
    ) -> Result<CountBy, DbError> {
        let Some(hooks) = self.hooks_for(table.table_name) else {
            return Ok(count_by);
        };
        self.config.rbac.check_public_and_credential_rules(
            table,
            &count_by.props,
            DatabaseRequestType::Read,
        )?;
        let ctx = HookContext {
            service: self,
            table,
        };
        hooks.on_before_count(ctx, count_by).await
    }

    /// The ids of the rows `branches` reach, a page of them: the rows deleted before too when
    /// `include_deleted` (a delete for good, `DeleteBy::finds_deleted_rows`).
    pub(super) async fn read_ids(
        &self,
        table: &'static PgTableDescriptor,
        branches: &[ScopedQueryBranch],
        props: &InteractionProps,
        page: (u64, u32),
        include_deleted: bool,
    ) -> Result<Vec<Uuid>, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let (rows, _) = self
            .read_rows(ReadRowsRequest {
                table,
                branches: branches.to_vec(),
                raw_select: Some(&select),
                raw_sort: None,
                sort_keys: None,
                page,
                props,
                include_deleted,
                use_read_replica: false,
                audience_project_id: None,
                memory: RecordMemory::of_own_work(),
            })
            .await?;
        Ok(rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(|id| extract_uuid(id).ok()))
            .collect())
    }

    /// Node's `findRowsAndHoldUpdateToThem`, for a hook that checks the rows an update
    /// writes: the rows `update_by` is about to write - those its props may write that its
    /// query names, in its window - read with `select` and their ids, and the update held to
    /// those very rows, so it writes no row the check did not see. With none read, it writes
    /// none.
    pub async fn find_rows_and_hold_update_to_them(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &mut UpdateBy,
        select: &Map<String, Value>,
    ) -> Result<Vec<PgRow>, DbError> {
        let checked = self.config.rbac.check_query_permissions(
            table,
            &update_by.query,
            None,
            None,
            &update_by.props,
            DatabaseRequestType::Update,
            Some(&update_by.data),
        )?;
        let page = (update_by.skip, update_by.limit);
        let rows = self
            .read_rows_of_write(
                table,
                narrowed(checked.branches, &update_by.narrowed_by),
                select,
                page,
                (&update_by.props, false),
            )
            .await?;
        update_by.limit = hold_query_to_rows(&mut update_by.query, &rows);
        update_by.skip = 0;
        Ok(rows)
    }

    /// Node's `findRowsAndHoldDeleteToThem`: as `find_rows_and_hold_update_to_them`, for the
    /// rows a delete is about to remove, which its props may delete.
    pub async fn find_rows_and_hold_delete_to_them(
        &self,
        table: &'static PgTableDescriptor,
        delete_by: &mut DeleteBy,
        select: &Map<String, Value>,
    ) -> Result<Vec<PgRow>, DbError> {
        let checked = self.config.rbac.check_query_permissions(
            table,
            &delete_by.query,
            None,
            None,
            &delete_by.props,
            DatabaseRequestType::Delete,
            None,
        )?;
        let page = (delete_by.skip, delete_by.limit);
        let rows = self
            .read_rows_of_write(
                table,
                narrowed(checked.branches, &delete_by.narrowed_by),
                select,
                page,
                (&delete_by.props, delete_by.finds_deleted_rows),
            )
            .await?;
        delete_by.limit = hold_query_to_rows(&mut delete_by.query, &rows);
        delete_by.skip = 0;
        Ok(rows)
    }

    /// Node's `findOneRowAndHoldUpdateToIt`, for a check that applies only to an update of one
    /// row: the row `update_by` writes, read as `find_rows_and_hold_update_to_them` reads its
    /// rows, with the update held to it - or no row, and the update held to none, when it
    /// writes none. An update of more than one row answers `writes_more` and no row, and is
    /// left as it is, for the check to refuse it or let it be: two rows read tell, however many
    /// it writes.
    pub async fn find_one_row_and_hold_update_to_it(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &mut UpdateBy,
        select: &Map<String, Value>,
    ) -> Result<OneRowOfWrite, DbError> {
        let checked = self.config.rbac.check_query_permissions(
            table,
            &update_by.query,
            None,
            None,
            &update_by.props,
            DatabaseRequestType::Update,
            Some(&update_by.data),
        )?;
        let page = (update_by.skip, update_by.limit.min(2));
        let mut rows = self
            .read_rows_of_write(
                table,
                narrowed(checked.branches, &update_by.narrowed_by),
                select,
                page,
                (&update_by.props, false),
            )
            .await?;
        if rows.len() > 1 {
            return Ok(OneRowOfWrite::MORE);
        }
        update_by.limit = hold_query_to_rows(&mut update_by.query, &rows);
        update_by.skip = 0;
        Ok(OneRowOfWrite {
            row: rows.pop(),
            writes_more: false,
        })
    }

    /// Node's `findOneRowAndHoldDeleteToIt`, for a hook that acts on the one row a delete
    /// removes: as `find_one_row_and_hold_update_to_it`, for the rows a delete is about to
    /// remove, which its props may delete (`writes_more` is Node's `deletesMore`).
    pub async fn find_one_row_and_hold_delete_to_it(
        &self,
        table: &'static PgTableDescriptor,
        delete_by: &mut DeleteBy,
        select: &Map<String, Value>,
    ) -> Result<OneRowOfWrite, DbError> {
        let checked = self.config.rbac.check_query_permissions(
            table,
            &delete_by.query,
            None,
            None,
            &delete_by.props,
            DatabaseRequestType::Delete,
            None,
        )?;
        let page = (delete_by.skip, delete_by.limit.min(2));
        let mut rows = self
            .read_rows_of_write(
                table,
                narrowed(checked.branches, &delete_by.narrowed_by),
                select,
                page,
                (&delete_by.props, delete_by.finds_deleted_rows),
            )
            .await?;
        if rows.len() > 1 {
            return Ok(OneRowOfWrite::MORE);
        }
        delete_by.limit = hold_query_to_rows(&mut delete_by.query, &rows);
        delete_by.skip = 0;
        Ok(OneRowOfWrite {
            row: rows.pop(),
            writes_more: false,
        })
    }

    /// The rows `update_by` is about to write, of those `branches` reach, as they are now, read
    /// with `select` and their ids.
    pub(crate) async fn rows_an_update_writes(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &UpdateBy,
        branches: &[ScopedQueryBranch],
        select: &Map<String, Value>,
    ) -> Result<Vec<PgRow>, DbError> {
        let branches = narrowed(branches.to_vec(), &update_by.narrowed_by);
        let page = (update_by.skip, update_by.limit);
        self.read_rows_of_write(table, branches, select, page, (&update_by.props, false))
            .await
    }

    /// Of `ids`, the records `join_table` links, each with what it is linked to: a record's labels.
    pub(crate) async fn linked_ids(
        &self,
        join_table: &str,
        source_fk: &str,
        target_fk: &str,
        ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Uuid)>, DbError> {
        self.executor
            .read_m2m_pairs(join_table, source_fk, target_fk, ids)
            .await
    }

    /// The rows of a write `branches` reach, a page of them, with `select` and their ids.
    pub(super) async fn read_rows_of_write(
        &self,
        table: &'static PgTableDescriptor,
        branches: Vec<ScopedQueryBranch>,
        select: &Map<String, Value>,
        page: (u64, u32),
        (props, include_deleted): (&InteractionProps, bool),
    ) -> Result<Vec<PgRow>, DbError> {
        let mut select = select.clone();
        select.insert("_id".to_string(), Value::Bool(true));
        let request = ReadRowsRequest {
            table,
            branches,
            raw_select: Some(&select),
            raw_sort: None,
            sort_keys: None,
            page,
            props,
            include_deleted,
            use_read_replica: false,
            audience_project_id: None,
            memory: RecordMemory::of_own_work(),
        };
        let (rows, _) = boxed(|| self.read_rows(request)).await?;
        Ok(rows)
    }

    /// `find_one_updatable_by_id`, asked of several records at once: the rows of `ids` an update
    /// made with `props` would write, for a list that says beside each what its reader may do.
    pub async fn find_updatable_by_ids(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        select: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<Vec<PgRow>, DbError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let wanted: Vec<String> = ids.iter().map(ToString::to_string).collect();
        let query = Map::from_iter([(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": wanted }),
        )]);
        let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        self.read_updatable(table, (&query, limit), select, props)
            .await
    }

    /// The rows of `query`, at most `limit`, that an update made with `props` would write.
    async fn read_updatable(
        &self,
        table: &'static PgTableDescriptor,
        (query, limit): (&Map<String, Value>, u32),
        select: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<Vec<PgRow>, DbError> {
        let checked = self
            .config
            .rbac
            .check_update_permission(table, query, &Map::new(), props)?;
        let narrowing = privacy_narrowing(table, props, ServiceRequest::Update);
        let branches = narrowed(checked.branches, &narrowing);
        self.read_rows_of_write(table, branches, select, (0, limit), (props, false))
            .await
    }

    /// Node's `findOneUpdatableById`, for what a record's page offers (`RecordAccessBuilder`):
    /// the row `id` of `table`, read with `select`, when an update of it by its id made with
    /// `props` would write it, and `None` when that update would write nothing - asked by the
    /// very checks `update_by` runs before it writes (`check_update_permission`: the table's
    /// update and read permissions and blocks, a read-only credential, the labels and owners
    /// the caller's grants reach, the record a part is read through) and the private record
    /// rule it holds the write to (`privacy_narrowing`), without the table's hooks. An update
    /// the caller may not make at all is refused as `update_by` refuses it. Nothing is written.
    pub async fn find_one_updatable_by_id(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        select: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<Option<PgRow>, DbError> {
        let rows = self
            .read_updatable(table, (&id_query(id), 1), select, props)
            .await?;
        Ok(rows.into_iter().next())
    }

    /// The rows `update_by` would write, in its window, read with `select` and their ids: picked
    /// as the update itself picks them (`readRowsCallerMayWrite`), from those its caller may
    /// change, and without the table's hooks. Nothing is written.
    pub async fn find_updatable(
        &self,
        table: &'static PgTableDescriptor,
        update_by: &UpdateBy,
        select: &Map<String, Value>,
    ) -> Result<Vec<PgRow>, DbError> {
        let props = &update_by.props;
        let checked = self.config.rbac.check_query_permissions(
            table,
            &update_by.query,
            None,
            None,
            props,
            DatabaseRequestType::Update,
            Some(&update_by.data),
        )?;
        let mut narrowing = privacy_narrowing(table, props, ServiceRequest::Update);
        narrowing.extend(update_by.narrowed_by.clone());
        let fields = RbacEngine::fields_written_on_fewer_records(table, &update_by.data, props);
        narrowing.extend(fields.into_iter().flat_map(|field| field.reach));
        let branches = narrowed(checked.branches, &narrowing);
        let page = (update_by.skip, update_by.limit);
        self.read_rows_of_write(table, branches, select, page, (props, false))
            .await
    }

    /// Node's `findOneDeletableById`: `find_one_updatable_by_id`'s twin, asked of a delete by
    /// id as `delete_by` asks it - the delete's own checks and the private record rule it holds
    /// the delete to, without the table's hooks. Nothing is deleted.
    pub async fn find_one_deletable_by_id(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        select: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<Option<PgRow>, DbError> {
        let checked = self.config.rbac.check_query_permissions(
            table,
            &id_query(id),
            None,
            None,
            props,
            DatabaseRequestType::Delete,
            None,
        )?;
        let narrowing = privacy_narrowing(table, props, ServiceRequest::Delete);
        let branches = narrowed(checked.branches, &narrowing);
        let rows = self
            .read_rows_of_write(table, branches, select, (0, 1), (props, false))
            .await?;
        Ok(rows.into_iter().next())
    }

    /// Of `ids`, the records of `table` in the project `props` acts in (when it acts in one)
    /// that meet `condition`, read as OneUptime (Node's `findIdsInProject`).
    pub(crate) async fn find_ids_in_project(
        &self,
        table: &'static PgTableDescriptor,
        ids: &[Uuid],
        props: &InteractionProps,
        condition: ScopePredicate,
    ) -> Result<Vec<Uuid>, DbError> {
        let wanted: Vec<String> = ids.iter().map(ToString::to_string).collect();
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": wanted }),
        );
        let project = props
            .tenant_id
            .as_ref()
            .filter(|_| find_column(table, "projectId").is_some());
        query.extend(project.map(|project| ("projectId".to_string(), json!(project))));
        let branch = ScopedQueryBranch {
            query,
            scope_predicates: vec![condition],
        };
        let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        self.read_ids(table, &[branch], &unhooked_root(), (0, limit), false)
            .await
    }
}

/// Evaluates `kept_columns` per tenant branch for `count_by_group` (#16131) so multi-tenant
/// requests enforce each project's own owner-kept refusals and label-scoped narrowing.
pub(super) fn apply_kept_columns_to_count_by_group_branches(
    table: &'static PgTableDescriptor,
    raw_branches: Vec<ScopedQueryBranch>,
    grouped: &[&PgColumnDescriptor],
    pseudo_select: &Map<String, Value>,
    extra_narrowed_by: &[ScopePredicate],
    props: &InteractionProps,
) -> Result<Vec<ScopedQueryBranch>, DbError> {
    let mut branches = Vec::with_capacity(raw_branches.len());
    let mut last_refusal: Option<String> = None;
    let mut across_projects = props.is_multi_tenant_request.then(|| props.clone());
    for mut branch in raw_branches {
        let project = table
            .tenant_column
            .and_then(|tc| branch.query.get(tc))
            .and_then(Value::as_str);
        let branch_props = match across_projects.as_mut().zip(project) {
            Some((caller, project)) => {
                caller.pin_to_tenant(project, props);
                &*caller
            }
            None => props,
        };
        let branch_held = RbacEngine::held_permissions_for(
            branch_props,
            branch_props.normalized_tenant_id().as_deref(),
        );
        if let Some(refusal) = crate::kept_columns::group_refusal(
            table,
            grouped.iter().copied(),
            branch_props,
            &branch_held,
        ) {
            last_refusal = Some(refusal);
            continue;
        }
        let mut branch_narrow = extra_narrowed_by.to_vec();
        branch_narrow.extend(crate::kept_columns::query_narrowing(
            table,
            pseudo_select,
            branch_props,
            &branch_held,
            DatabaseRequestType::Read,
        ));
        for pred in branch_narrow {
            if !branch.scope_predicates.contains(&pred) {
                branch.scope_predicates.push(pred);
            }
        }
        branches.push(branch);
    }
    if branches.is_empty() {
        if let Some(refusal) = last_refusal {
            return Err(DbError::NotAuthorized(refusal));
        }
    }
    Ok(branches)
}
