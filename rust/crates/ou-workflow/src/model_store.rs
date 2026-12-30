//! The records a run's database steps read and write, on Node's tables through `PgService`,
//! as the run's caller (Node's `WorkflowPrincipal`): [`PgBaseModelStore`].
//!
//! A step acts as OneUptime's workflow caller in the run's project, with what the workflow
//! runs as ([`RunPrincipal`]): it reads, creates, changes and deletes what that caller may,
//! with each table's hooks run as Node's services run them. A workflow owns no private
//! incident, alert or episode, so a step reaches none, nor a part of one, nor a part of one
//! that is deleted (`PrivateRecordPermission`'s reach, for a caller who owns nothing), and
//! adds no part to one. It never changes the project's sign-in settings, nor, by default,
//! who has access to the project or its secrets ([`RunPrincipal::write_refusal`]).
//!
//! Not as Node: an update of several records writes each on its own, so that a table's hooks are
//! run for one record at a time.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use ou_base_api::{read_record_files, record_not_found, MarkdownFiles, PgMarkdownFilesResolver};
use ou_db_pg::rbac::answer_of_create;
use ou_db_pg::table_permission::refused_column;
use ou_db_pg::{
    find_column, find_table, CreateBy, DatabaseRequestType, DbError, DeleteBy, InteractionProps,
    PgRow, PgService, UpdateBy,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::components::{
    BaseModelStore, CalledAnyOf, CustomFieldMergeUpdate, NamedMembers, TEMPLATE_COLUMN,
};
use crate::principal::{RunAsGrant, RunPrincipal, StepWrite};
use crate::private_records::{is_about_private_record, private_record_columns};
use crate::record_attachments::{read_record_attachments, RecordAttachments};
use crate::step_log::StepLog;
use crate::types::{IncidentSeveritySummary, WorkflowError};

/// The most rows one read takes (`LIMIT_MAX`).
const PAGE_MAX: usize = 10_000;
/// What a step says when OneUptime could not read whether it may do what it was to do.
const NOT_READ: &str =
    "OneUptime could not check whether this step may do this, so it did nothing. Run the workflow again.";
/// How many times a record's merged custom fields are written guarded by the version it was read
/// at, each try after the first over a fresh read (`MAX_GUARDED_MERGE_WRITES`).
const MAX_GUARDED_MERGE_WRITES: usize = 5;

/// [`BaseModelStore`] on Node's tables (see the module).
#[derive(Clone)]
pub struct PgBaseModelStore {
    pool: PgPool,
    service: Arc<PgService>,
}

impl std::fmt::Debug for PgBaseModelStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgBaseModelStore").finish_non_exhaustive()
    }
}

impl PgBaseModelStore {
    /// The store on `pool`, reading and writing through `service`, whose hooks are those
    /// OneUptime registers.
    pub fn new(pool: PgPool, service: Arc<PgService>) -> Self {
        Self { pool, service }
    }

    /// The run's caller, and what it acts with.
    fn caller(principal: &RunPrincipal) -> Result<(RunAsGrant, InteractionProps), WorkflowError> {
        let grant = principal.grant().map_err(WorkflowError::StepRefused)?;
        let props = principal.props(&grant);
        Ok((grant, props))
    }

    /// Refuses a step of a run with the default permissions that writes what a code repository's
    /// Runner runs (`assertWorkflowDoesNotWriteWhatRunnersRun`).
    fn hold_runner_work(
        table: &PgTableDescriptor,
        write: StepWrite,
        grant: &RunAsGrant,
        data: &Map<String, Value>,
    ) -> Result<(), WorkflowError> {
        match crate::principal::runner_work_refusal(table.table_name, write, grant, data) {
            Some(refusal) => Err(WorkflowError::StepRefused(refusal)),
            None => Ok(()),
        }
    }

    /// Refuses `write` to `table` when the run's caller may not make it.
    fn hold_write(
        table: &PgTableDescriptor,
        write: StepWrite,
        grant: &RunAsGrant,
    ) -> Result<(), WorkflowError> {
        match RunPrincipal::write_refusal(table.table_name, write, grant) {
            Some(refusal) => Err(WorkflowError::StepRefused(refusal)),
            None => Ok(()),
        }
    }

    /// Of `ids`, those of rows of `table` the run's caller does not reach: a private record,
    /// a part of one, or a part of one that is deleted.
    async fn unreachable(
        &self,
        table: &PgTableDescriptor,
        ids: &[Uuid],
    ) -> Result<HashSet<String>, WorkflowError> {
        let columns = private_record_columns(table);
        if columns.is_empty() || ids.is_empty() {
            return Ok(HashSet::new());
        }
        // Every name here is the schema's own, never the caller's.
        let reachable: Vec<String> = columns
            .iter()
            .map(|column| match column.is_record {
                true => "part.\"isPrivate\" IS NOT TRUE".to_string(),
                false => format!(
                    "(part.\"{key}\" IS NULL OR EXISTS (SELECT 1 FROM \"{record}\" AS whole \
                     WHERE whole.\"_id\" = part.\"{key}\" AND whole.\"deletedAt\" IS NULL \
                     AND whole.\"isPrivate\" IS NOT TRUE))",
                    key = column.column,
                    record = column.record_table,
                ),
            })
            .collect();
        let sql = format!(
            "SELECT part.\"_id\"::text FROM \"{table}\" AS part WHERE part.\"_id\" = ANY($1) \
             AND NOT ({reachable})",
            table = table.table_name,
            reachable = reachable.join(" AND "),
        );
        let found: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ids)
            .fetch_all(&self.pool)
            .await
            .map_err(stored)?;
        Ok(found.into_iter().collect())
    }

    /// Refuses the row `id` of `table` the run's caller does not reach, as one that is not there.
    async fn hold_to_reachable(
        &self,
        table: &PgTableDescriptor,
        id: Uuid,
    ) -> Result<(), WorkflowError> {
        let unreachable = self.unreachable(table, &[id]).await?;
        match unreachable.is_empty() {
            true => Ok(()),
            false => Err(stored_db(record_not_found(table))),
        }
    }

    /// Up to `limit` rows of `table` matching `query` that the run's caller reads and
    /// reaches, with the columns of `select`, read a page at a time.
    async fn reachable_rows(
        &self,
        table: &'static PgTableDescriptor,
        props: &InteractionProps,
        query: &Map<String, Value>,
        select: &Map<String, Value>,
        limit: usize,
    ) -> Result<Vec<PgRow>, WorkflowError> {
        let page = limit.clamp(1, PAGE_MAX);
        let mut kept = Vec::new();
        let mut skip = 0;
        while kept.len() < limit {
            let rows = self
                .service
                .find_by(
                    table,
                    query.clone(),
                    Some(select),
                    None,
                    skip,
                    u32::try_from(page).unwrap_or(u32::MAX),
                    props,
                    false,
                )
                .await
                .map_err(stored_db)?
                .rows;
            let read = rows.len();
            let ids: Vec<Uuid> = rows.iter().filter_map(row_id).collect();
            let unreachable = self.unreachable(table, &ids).await?;
            kept.extend(rows.into_iter().filter(|row| {
                !row.get("_id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| unreachable.contains(id))
            }));
            if read < page {
                break;
            }
            skip += u64::try_from(read).unwrap_or(u64::MAX);
        }
        kept.truncate(limit);
        Ok(kept)
    }

    /// The ids of the rows of `table` in the run's project that `called` names and that are not
    /// archived, whoever may read them: compared in the database, so that how many rows the
    /// project has does not matter (`findWithSameTextAnyOf`, `listsAnyOf`).
    async fn ids_called(
        &self,
        table: &PgTableDescriptor,
        principal: &RunPrincipal,
        called: &CalledAnyOf<'_>,
    ) -> Result<Vec<Value>, WorkflowError> {
        let project = Uuid::parse_str(principal.project_id.trim()).map_err(stored)?;
        let ids: Vec<Uuid> = called
            .ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        // Every name here is the schema's own, never the caller's.
        let columns = |names: &[&str]| -> Vec<&'static str> {
            let columns = names.iter().filter_map(|name| find_column(table, name));
            columns.map(|column| column.name).collect()
        };
        let texts = columns(called.texts)
            .into_iter()
            .map(|column| format!("LOWER(\"{column}\") = ANY($3::text[])"));
        let lists = columns(called.lists).into_iter().map(|column| {
            format!("regexp_split_to_array(LOWER(BTRIM(\"{column}\")), '\\s*,\\s*') && $3::text[]")
        });
        let is_called: Vec<String> = ["\"_id\" = ANY($2)".to_string()]
            .into_iter()
            .chain(texts)
            .chain(lists)
            .collect();
        let is_live = match find_column(table, "isArchived") {
            Some(_) => " AND \"isArchived\" = false",
            None => "",
        };
        let sql = format!(
            "SELECT \"_id\"::text FROM \"{table}\" WHERE \"projectId\" = $1 \
             AND \"deletedAt\" IS NULL{is_live} AND ({is_called}) ORDER BY \"_id\" LIMIT {PAGE_MAX}",
            table = table.table_name,
            is_called = is_called.join(" OR "),
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project)
            .bind(ids)
            .bind(called.names)
            .fetch_all(&self.pool)
            .await
            .map(|ids: Vec<String>| ids.into_iter().map(Value::String).collect())
            .map_err(stored)
    }

    /// Every column of `table` the run's caller reads.
    fn readable_columns(
        &self,
        table: &'static PgTableDescriptor,
        props: &InteractionProps,
    ) -> Map<String, Value> {
        let every: Map<String, Value> = table
            .columns()
            .iter()
            .map(|column| (column.name.to_string(), Value::Bool(true)))
            .collect();
        self.service
            .rbac()
            .without_unreadable_columns(table, &every, props)
    }

    /// Refuses a new part of a private record: no workflow owns one
    /// (`checkNamedPrivateRecords`).
    async fn hold_to_private_records(
        &self,
        table: &PgTableDescriptor,
        data: &Map<String, Value>,
    ) -> Result<(), WorkflowError> {
        let named_parents = private_record_columns(table)
            .into_iter()
            .filter(|column| !column.is_record)
            .filter_map(|column| {
                let id = data.get(column.column).and_then(Value::as_str)?;
                Some((column, Uuid::parse_str(id.trim()).ok()?))
            });
        for (column, named) in named_parents {
            // Every name here is the schema's own, never the caller's.
            let sql = format!(
                "SELECT EXISTS (SELECT 1 FROM \"{record}\" WHERE \"_id\" = $1 \
                 AND \"isPrivate\" = true AND \"deletedAt\" IS NULL)",
                record = column.record_table,
            );
            let is_private: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(named)
                .fetch_one(&self.pool)
                .await
                .map_err(stored)?;
            if is_private {
                let noun = table_of(column.record_table)?.singular_name.to_lowercase();
                return Err(WorkflowError::NotAuthorized(format!(
                    "You do not have permission to create {}. The {noun} it belongs to is private, so it is changed only with the permissions of the teams that own that {noun} and of the people named as its owners, and none of them lets you do this. Ask a Project Admin to give one of the teams that own it this permission, or to add you as an owner.",
                    table.singular_name
                )));
            }
        }
        Ok(())
    }

    /// The records matching `query` that `update` merges into, up to `limit` after the first
    /// `skip`, each with what it holds: those the run's caller may change, as the write itself
    /// picks them. (Node's `readRecords` picks among those the caller may read.)
    async fn records_to_merge_into(
        &self,
        update: &MergedUpdate<'_>,
        query: &Map<String, Value>,
        (skip, limit): (usize, usize),
    ) -> Result<Vec<PgRow>, WorkflowError> {
        let mut write = UpdateBy::new(query.clone(), update.data.clone(), update.props.clone());
        (write.skip, write.limit) = window(skip, limit);
        let select =
            ["version", "customFields"].map(|column| (column.to_string(), Value::Bool(true)));
        self.service
            .find_updatable(update.table, &write, &Map::from_iter(select))
            .await
            .map_err(stored_db)
    }

    /// Writes `update` to `record`, its custom fields merged into those the record held when it
    /// was read (`writeRecord`): as any other update, with the caller's permissions, the
    /// project's plan and the table's hooks. Returns how many records it wrote.
    async fn write_record_merged(
        &self,
        update: &MergedUpdate<'_>,
        record: &PgRow,
        is_guarded: bool,
    ) -> Result<u64, WorkflowError> {
        let query = update.query_for(record, is_guarded);
        let mut write = UpdateBy::new(query, update.data_for(record), update.props.clone());
        write.limit = 1;
        self.service
            .update_by(update.table, write)
            .await
            .map_err(stored_db)
    }

    /// Merges `update` into `record` and writes it, guarded by the version it was read at
    /// (`writeMerged`): two workflows that one change starts both read the record's custom fields,
    /// and the second to write would put back the ones it read, dropping what the first wrote. A
    /// record written since it was read is read again, and merged into what it holds now; one
    /// gone, or that no longer matches the step's query, is left alone. One that keeps changing is
    /// still written, over the last read. Returns how many records it wrote.
    async fn merge_into(
        &self,
        update: &MergedUpdate<'_>,
        record: PgRow,
        logs: &mut StepLog,
    ) -> Result<u64, WorkflowError> {
        let mut current = record;
        for _ in 0..MAX_GUARDED_MERGE_WRITES {
            let written = self.write_record_merged(update, &current, true).await?;
            if written > 0 {
                return Ok(written);
            }
            let latest = self
                .records_to_merge_into(update, &update.query_for(&current, false), (0, 1))
                .await?
                .into_iter()
                .next();
            match latest {
                // At the version it was read at, it was not another write that stopped this one,
                // and what did would again: the caller may not change this record.
                Some(latest) if latest.get("version") != current.get("version") => current = latest,
                _ => return Ok(0),
            }
        }
        let name = match update.table.singular_name {
            "" => "Record",
            name => name,
        };
        logs.push(format!(
            "{name} {} kept changing while this step merged its custom fields, so they were merged into what it held a moment ago.",
            current.get("_id").and_then(Value::as_str).unwrap_or_default(),
        ));
        self.write_record_merged(update, &current, false).await
    }
}

#[async_trait]
impl BaseModelStore for PgBaseModelStore {
    async fn is_private_record(&self, table_name: &str, record_id: &str) -> bool {
        let Some(table) = find_table(table_name) else {
            return false;
        };
        // A record that cannot be told apart is kept from the run.
        is_about_private_record(&self.pool, table, record_id)
            .await
            .unwrap_or(true)
    }

    async fn create_one(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        data: Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        self.create_one_with_misc(table_name, principal, data, Map::new())
            .await
    }

    async fn create_one_with_misc(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        data: Map<String, Value>,
        misc_data_props: Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        let table = table_of(table_name)?;
        let (grant, props) = Self::caller(principal)?;
        Self::hold_write(table, StepWrite::Create, &grant)?;
        Self::hold_runner_work(table, StepWrite::Create, &grant, &data)?;
        self.hold_to_private_records(table, &data).await?;
        let mut create_by = CreateBy::new(data, props);
        create_by.misc_data_props = misc_data_props;
        // No step may write this column, but the template it picked is what its incident is
        // declared from: the incidents' hooks read it there, and apply the template.
        if let Some(template) = create_by.misc_data_props.remove(TEMPLATE_COLUMN) {
            let column = TEMPLATE_COLUMN.to_string();
            create_by.server_set_columns.insert(column, template);
        }
        let created = self
            .service
            .create_with(table, create_by)
            .await
            .map_err(stored_db)?;
        Ok(Value::Object(answer_of_create(table, created.record)))
    }

    async fn update_many_merging_custom_fields(
        &self,
        req: CustomFieldMergeUpdate<'_>,
        logs: &mut StepLog,
    ) -> Result<usize, WorkflowError> {
        let table = table_of(req.table_name)?;
        let (grant, props) = Self::caller(req.principal)?;
        Self::hold_write(table, StepWrite::Update, &grant)?;
        Self::hold_runner_work(table, StepWrite::Update, &grant, req.data)?;
        let update = MergedUpdate {
            table,
            props: &props,
            query: req.query,
            data: req.data,
            custom_fields: req.written_custom_fields,
        };
        let records = self
            .records_to_merge_into(&update, req.query, (req.skip, req.limit))
            .await?;
        // Each holds custom fields of its own, so each is written on its own.
        let mut written = 0;
        for record in records {
            written += self.merge_into(&update, record, logs).await?;
        }
        Ok(usize::try_from(written).unwrap_or(usize::MAX))
    }

    async fn resolve_project_member_user_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
        emails: &[String],
    ) -> Result<NamedMembers, WorkflowError> {
        let ids: Vec<Uuid> = user_ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id.trim()).ok())
            .collect();
        let addresses: Vec<String> = emails
            .iter()
            .map(|email| email.trim().to_lowercase())
            .collect();
        let members: Vec<(String, Option<String>)> = sqlx::query_as(
            "SELECT account.\"_id\"::text, LOWER(account.\"email\") FROM \"User\" account \
             WHERE (account.\"_id\" = ANY($1) OR LOWER(account.\"email\") = ANY($2)) \
             AND account.\"deletedAt\" IS NULL \
             AND EXISTS (SELECT 1 FROM \"TeamMember\" member \
                 WHERE member.\"projectId\" = $3 AND member.\"userId\" = account.\"_id\" \
                 AND member.\"hasAcceptedInvitation\" = true AND member.\"deletedAt\" IS NULL)",
        )
        .bind(&ids)
        .bind(&addresses)
        .bind(Uuid::parse_str(project_id.trim()).ok())
        .fetch_all(&self.pool)
        .await
        .map_err(stored)?;
        let named = user_ids.iter().chain(emails);
        Ok(NamedMembers::among(named, |name| {
            let name = name.trim().to_lowercase();
            let mut members = members.iter();
            let member = members.find(|(id, email)| *id == name || email.as_ref() == Some(&name));
            member.map(|(id, _)| id.clone())
        }))
    }

    async fn markdown_files(
        &self,
        table: &'static PgTableDescriptor,
        principal: &RunPrincipal,
        record_id: Uuid,
    ) -> Result<MarkdownFiles, WorkflowError> {
        let (_, props) = Self::caller(principal)?;
        let files = PgMarkdownFilesResolver::new(self.pool.clone());
        let found = read_record_files(&self.service, &files, table, record_id, &props)
            .await
            .map_err(stored_db)?;
        self.hold_to_reachable(table, record_id).await?;
        Ok(found)
    }

    async fn attachments(
        &self,
        table: &'static PgTableDescriptor,
        principal: &RunPrincipal,
        record_id: Uuid,
    ) -> Result<RecordAttachments, WorkflowError> {
        let (_, props) = Self::caller(principal)?;
        let found = read_record_attachments(&self.service, &self.pool, table, record_id, &props)
            .await
            .map_err(stored_db)?;
        self.hold_to_reachable(table, record_id).await?;
        Ok(found)
    }

    async fn find_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        select: Option<&Map<String, Value>>,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        let table = table_of(table_name)?;
        let (_, props) = Self::caller(principal)?;
        let effective_select = match select {
            Some(requested) => normalize_requested_select(requested),
            None => self.readable_columns(table, &props),
        };
        if limit == 0 {
            let _ = self
                .service
                .rbac()
                .check_query_permissions(
                    table,
                    query,
                    Some(&effective_select),
                    None,
                    &props,
                    DatabaseRequestType::Read,
                    None,
                )
                .map_err(stored_db)?;
            return Ok(Vec::new());
        }
        let rows = self
            .reachable_rows(table, &props, query, &effective_select, limit)
            .await?;
        Ok(rows.into_iter().map(Value::Object).collect())
    }

    async fn find_called(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        called: &CalledAnyOf<'_>,
    ) -> Result<Vec<Value>, WorkflowError> {
        let table = table_of(table_name)?;
        let (_, props) = Self::caller(principal)?;
        let columns = called.texts.iter().chain(called.lists).copied();
        let select: Map<String, Value> = ["_id"]
            .into_iter()
            .chain(columns)
            .map(|column| (column.to_string(), Value::Bool(true)))
            .collect();
        // Asked before anything is looked for, so that a caller who may not read the table is
        // told so whether or not something of it is called so.
        let may_read = self.service.rbac().check_query_permissions(
            table,
            &Map::new(),
            Some(&select),
            None,
            &props,
            DatabaseRequestType::Read,
            None,
        );
        match may_read {
            Ok(_) => {}
            Err(DbError::PaymentRequired(refusal)) => {
                return Err(WorkflowError::NotAuthorized(refusal))
            }
            Err(error) => return Err(stored_db(error)),
        }
        let ids = self.ids_called(table, principal, called).await?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self
            .reachable_rows(table, &props, &by_ids(ids), &select, PAGE_MAX)
            .await?;
        Ok(rows.into_iter().map(Value::Object).collect())
    }

    async fn update_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        data: &Map<String, Value>,
        skip: usize,
        limit: usize,
    ) -> Result<usize, WorkflowError> {
        let table = table_of(table_name)?;
        let (grant, props) = Self::caller(principal)?;
        Self::hold_write(table, StepWrite::Update, &grant)?;
        Self::hold_runner_work(table, StepWrite::Update, &grant, data)?;
        let mut update = UpdateBy::new(query.clone(), data.clone(), props);
        (update.skip, update.limit) = window(skip, limit);
        if limit == 0 {
            let _ = self
                .service
                .find_updatable(table, &update, &Map::new())
                .await
                .map_err(stored_db)?;
            return Ok(0);
        }
        let found = match update.limit {
            1 => Vec::new(),
            _ => self
                .service
                .find_updatable(table, &update, &Map::new())
                .await
                .map_err(stored_db)?,
        };
        let updates = match found.len() {
            // The update finds the one record itself, and checks Data also while none matches.
            0 | 1 => vec![update],
            _ => found
                .into_iter()
                .filter_map(|mut row| row.remove("_id"))
                .map(|id| {
                    let mut alone = update.clone();
                    alone.query = Map::from_iter([("_id".to_string(), id)]);
                    (alone.skip, alone.limit) = window(0, 1);
                    alone
                })
                .collect(),
        };
        let mut written = 0;
        for update in updates {
            written += self
                .service
                .update_by(table, update)
                .await
                .map_err(stored_db)?;
        }
        Ok(usize::try_from(written).unwrap_or(usize::MAX))
    }

    async fn delete_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        skip: usize,
        limit: usize,
    ) -> Result<usize, WorkflowError> {
        let table = table_of(table_name)?;
        let (grant, props) = Self::caller(principal)?;
        Self::hold_write(table, StepWrite::Delete, &grant)?;
        if limit == 0 {
            let _ = self
                .service
                .rbac()
                .check_query_permissions(
                    table,
                    query,
                    None,
                    None,
                    &props,
                    DatabaseRequestType::Delete,
                    None,
                )
                .map_err(stored_db)?;
            return Ok(0);
        }
        let mut delete = DeleteBy::new(query.clone(), props);
        (delete.skip, delete.limit) = window(skip, limit);
        let deleted = self
            .service
            .delete_by(table, delete)
            .await
            .map_err(stored_db)?;
        Ok(usize::try_from(deleted).unwrap_or(usize::MAX))
    }

    async fn count_kept_on_delete(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
    ) -> Result<u64, WorkflowError> {
        let table = table_of(table_name)?;
        let (_, props) = Self::caller(principal)?;
        self.service
            .count_rows_kept_on_delete(table, query.clone(), &props)
            .await
            .map_err(stored_db)
    }

    async fn list_project_incident_severities(
        &self,
        project_id: &str,
    ) -> Result<Vec<IncidentSeveritySummary>, WorkflowError> {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| WorkflowError::BadData(format!("Invalid projectId: {project_id}")))?;
        let rows: Vec<(String, String, i16, bool)> = sqlx::query_as(
            "SELECT \"_id\"::text, \"name\", \"order\", \"isArchived\" \
             FROM \"IncidentSeverity\" \
             WHERE \"projectId\" = $1 AND \"deletedAt\" IS NULL \
             ORDER BY \"order\" ASC, \"_id\" ASC \
             LIMIT 10000",
        )
        .bind(project_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(stored)?;
        Ok(rows
            .into_iter()
            .map(|(id, name, order, is_archived)| IncidentSeveritySummary {
                id,
                name,
                order: i64::from(order),
                is_archived,
            })
            .collect())
    }

    async fn find_or_create_project_label(
        &self,
        project_id: &str,
        label_name: &str,
    ) -> Result<Option<String>, WorkflowError> {
        let trimmed = label_name.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| WorkflowError::BadData(format!("Invalid projectId: {project_id}")))?;
        // Match LabelService.findOrCreateLabelByName: case-insensitive trimmed lookup first.
        let existing: Option<String> = sqlx::query_scalar(
            "SELECT \"_id\"::text FROM \"Label\" \
             WHERE \"projectId\" = $1 AND \"deletedAt\" IS NULL \
             AND LOWER(TRIM(\"name\")) = LOWER(TRIM($2)) \
             LIMIT 1",
        )
        .bind(project_uuid)
        .bind(trimmed)
        .fetch_optional(&self.pool)
        .await
        .map_err(stored)?;
        if existing.is_some() {
            return Ok(existing);
        }

        let label_table = table_of("Label")?;
        let mut data = Map::new();
        data.insert(
            "projectId".to_string(),
            Value::String(project_uuid.to_string()),
        );
        data.insert("name".to_string(), Value::String(trimmed.to_string()));
        data.insert(
            "color".to_string(),
            Value::String(crate::huntress::pick_color_for_name(trimmed).to_string()),
        );
        match self
            .service
            .create(label_table, data, &InteractionProps::root(), Vec::new())
            .await
        {
            Ok(created) => Ok(created
                .record
                .get("_id")
                .and_then(Value::as_str)
                .map(str::to_string)),
            Err(_) => {
                // Race with another worker creating the same label: re-resolve case-insensitively.
                let refetched: Option<String> = sqlx::query_scalar(
                    "SELECT \"_id\"::text FROM \"Label\" \
                     WHERE \"projectId\" = $1 AND \"deletedAt\" IS NULL \
                     AND LOWER(TRIM(\"name\")) = LOWER(TRIM($2)) \
                     LIMIT 1",
                )
                .bind(project_uuid)
                .bind(trimmed)
                .fetch_optional(&self.pool)
                .await
                .map_err(stored)?;
                Ok(refetched)
            }
        }
    }
}

/// A failure of the database, or its refusal, as a step reports it.
fn stored(error: impl std::fmt::Display) -> WorkflowError {
    WorkflowError::BadData(error.to_string())
}

/// What the database refused or failed at, by who or what refused it: the log of the run says what
/// its step was held to (`LogComponentError.ts`).
fn stored_db(error: DbError) -> WorkflowError {
    if let Some(column) = refused_column(&error) {
        return WorkflowError::ColumnRefused {
            column: column.to_string(),
            message: error.to_string(),
        };
    }
    match error {
        DbError::NotAuthorized(refusal) | DbError::NotAuthenticated(refusal) => {
            WorkflowError::NotAuthorized(refusal)
        }
        DbError::PaymentRequired(refusal) => WorkflowError::PaymentRequired(refusal),
        // The product is switched off on this server, or the project is blocked.
        DbError::Forbidden(refusal) => WorkflowError::StepRefused(refusal),
        other => WorkflowError::BadData(other.to_string()),
    }
}

/// Whether a step of a run that acts as `caller` ([`RunPrincipal::caller_in`]) finds the record
/// `id` of `table_name`. For a step whose record OneUptime then reads and writes to as itself, as
/// the run of a runbook for an incident is written: it does so only for a record the run finds.
/// No run finds a private incident, alert or episode: it is answered as one that is not there.
pub async fn finds_record(
    service: &PgService,
    caller: &InteractionProps,
    table_name: &str,
    id: Uuid,
) -> Result<bool, WorkflowError> {
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let found = service
        .find_one_by_id(table_of(table_name)?, id, Some(&select), caller)
        .await
        .map_err(refused_or_failed)?;
    Ok(found.is_some())
}

/// What the database said to a check made for a step: a refusal in its own words, and a fault of
/// OneUptime's in the server's log.
pub fn refused_or_failed(error: DbError) -> WorkflowError {
    match error {
        DbError::Database(_)
        | DbError::DatabaseRefusal(_)
        | DbError::QueryTimeout(_)
        | DbError::ServiceUnavailable(_) => {
            tracing::error!(%error, "What a workflow's step may do could not be read");
            WorkflowError::Internal(NOT_READ.to_string())
        }
        refusal => stored_db(refusal),
    }
}

/// Normalizes a caller-supplied `select` map for `PgService::find_by`, converting string
/// `"true"`/`"false"` booleans recursively, dropping `false`/`null` entries, and always
/// selecting `"_id"` so private-record reachability filtering has each row's ID.
fn normalize_requested_select(requested: &Map<String, Value>) -> Map<String, Value> {
    fn normalize_value(val: &Value) -> Option<Value> {
        match val {
            Value::Bool(false) => None,
            Value::Object(map) => {
                if map.is_empty() {
                    return Some(Value::Bool(true));
                }
                let mut nested = Map::new();
                for (k, v) in map {
                    if let Some(norm) = normalize_value(v) {
                        nested.insert(k.clone(), norm);
                    }
                }
                (!nested.is_empty()).then_some(Value::Object(nested))
            }
            _ => Some(Value::Bool(true)),
        }
    }
    let mut out = Map::new();
    out.insert("_id".to_string(), Value::Bool(true));
    for (k, v) in requested {
        if let Some(norm) = normalize_value(v) {
            out.insert(k.clone(), norm);
        }
    }
    out
}

/// The table a step names, as the schema has it.
fn table_of(name: &str) -> Result<&'static PgTableDescriptor, WorkflowError> {
    find_table(name).ok_or(WorkflowError::BadData(format!(
        "{name} is not a table OneUptime has."
    )))
}

/// Skip and limit as the service takes them.
fn window(skip: usize, limit: usize) -> (u64, u32) {
    (
        u64::try_from(skip).unwrap_or(u64::MAX),
        u32::try_from(limit).unwrap_or(u32::MAX),
    )
}

/// The rows with these ids.
fn by_ids(ids: Vec<Value>) -> Map<String, Value> {
    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    );
    query
}

fn row_id(row: &PgRow) -> Option<Uuid> {
    row.get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
}

/// A step's update whose custom fields are merged into those each record holds (`MergedUpdate`).
struct MergedUpdate<'a> {
    table: &'static PgTableDescriptor,
    props: &'a InteractionProps,
    query: &'a Map<String, Value>,
    /// What the step writes, its custom fields included.
    data: &'a Map<String, Value>,
    custom_fields: &'a Map<String, Value>,
}

impl MergedUpdate<'_> {
    /// The step's query, narrowed to `record`, so that one that stopped matching it is left
    /// alone. With `is_guarded`, to the version it was read at too, so that one something else
    /// wrote since is not overwritten with what it used to hold (`queryForRecord`).
    fn query_for(&self, record: &PgRow, is_guarded: bool) -> Map<String, Value> {
        let version = record
            .get_key_value("version")
            .filter(|(_, version)| is_guarded && !version.is_null());
        let narrowed = record.get_key_value("_id").into_iter().chain(version);
        let mut query = self.query.clone();
        query.extend(narrowed.map(|(column, value)| (column.clone(), value.clone())));
        query
    }

    /// What is written to `record`: the custom fields the step names set over those it holds,
    /// which otherwise keep their values (`mergeCustomFieldValues`).
    fn data_for(&self, record: &PgRow) -> Map<String, Value> {
        let held = record.get("customFields").and_then(Value::as_object);
        let mut merged = held.cloned().unwrap_or_default();
        merged.extend(self.custom_fields.clone());
        let mut data = self.data.clone();
        data.insert("customFields".to_string(), Value::Object(merged));
        data
    }
}
