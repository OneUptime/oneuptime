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
//! Not as Node: the records a step changes or deletes are found first, then changed or
//! deleted by their ids, rather than in one statement narrowed by what the caller reaches.

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::{find_table, CreateBy, DeleteBy, InteractionProps, PgRow, PgService, UpdateBy};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::components::{BaseModelStore, CustomFieldMergeUpdate, StoredWorkflowFile};
use crate::principal::{RunAsGrant, RunPrincipal, StepWrite};
use crate::private_records::{is_about_private_record, private_record_columns};
use crate::types::{IncidentSeveritySummary, WorkflowError};

/// The most rows one read takes (`LIMIT_MAX`).
const PAGE_MAX: usize = 10_000;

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
        let grant = principal.grant().map_err(WorkflowError::NotAuthorized)?;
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
            Some(refusal) => Err(WorkflowError::NotAuthorized(refusal)),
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
            Some(refusal) => Err(WorkflowError::NotAuthorized(refusal)),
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

    /// The ids of up to `limit` rows a write matching `query` would change.
    async fn reachable_ids(
        &self,
        table: &'static PgTableDescriptor,
        props: &InteractionProps,
        query: &Map<String, Value>,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let rows = self
            .reachable_rows(table, props, query, &select, limit)
            .await?;
        Ok(rows
            .iter()
            .filter_map(|row| row.get("_id").cloned())
            .collect())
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
                return Err(WorkflowError::PrivateRecordRefused(format!(
                    "You do not have permission to create {}. The {noun} it belongs to is private, so it is changed only with the permissions of the teams that own that {noun} and of the people named as its owners, and none of them lets you do this. Ask a Project Admin to give one of the teams that own it this permission, or to add you as an owner.",
                    table.singular_name
                )));
            }
        }
        Ok(())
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
        let template_id_to_stamp = misc_data_props
            .get("createdIncidentTemplateId")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let mut create_by = CreateBy::new(data, props);
        create_by.misc_data_props = misc_data_props;
        let mut created = self
            .service
            .create_with(table, create_by)
            .await
            .map_err(stored)?;
        if table_name == "Incident" {
            if let (Some(tpl_id), Some(inc_id)) = (
                template_id_to_stamp,
                created
                    .record
                    .get("_id")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok()),
            ) {
                let _ = sqlx::query(
                    "UPDATE \"Incident\" SET \"createdIncidentTemplateId\" = $2 \
                     WHERE \"_id\" = $1 AND \"deletedAt\" IS NULL",
                )
                .bind(inc_id)
                .bind(&tpl_id)
                .execute(&self.pool)
                .await;
                created.record.insert(
                    "createdIncidentTemplateId".to_string(),
                    Value::String(tpl_id),
                );
            }
        }
        Ok(Value::Object(created.record))
    }

    async fn update_many_merging_custom_fields(
        &self,
        req: CustomFieldMergeUpdate<'_>,
    ) -> Result<Vec<Value>, WorkflowError> {
        let CustomFieldMergeUpdate {
            table_name,
            principal,
            query,
            data,
            written_custom_fields,
            skip,
            limit,
        } = req;
        let table = table_of(table_name)?;
        let (grant, props) = Self::caller(principal)?;
        Self::hold_write(table, StepWrite::Update, &grant)?;
        Self::hold_runner_work(table, StepWrite::Update, &grant, data)?;
        let fetch_limit = skip.saturating_add(limit);
        let all_ids = self
            .reachable_ids(table, &props, query, fetch_limit)
            .await?;
        let target_ids: Vec<Value> = all_ids.into_iter().skip(skip).take(limit).collect();
        if target_ids.is_empty() {
            return Ok(Vec::new());
        }
        let target_uuids: Vec<Uuid> = target_ids
            .iter()
            .filter_map(Value::as_str)
            .filter_map(|s| Uuid::parse_str(s).ok())
            .collect();
        if target_uuids.is_empty() {
            return Ok(Vec::new());
        }

        // First apply any non-`customFields` columns via `PgService::update_by` so all
        // validations, hooks, and workflow triggers run normally.
        let mut other_data = data.clone();
        other_data.remove("customFields");
        let count = u32::try_from(target_ids.len()).unwrap_or(u32::MAX);
        let id_query = by_ids(target_ids);
        if !other_data.is_empty() {
            let mut update = UpdateBy::new(id_query.clone(), other_data, props.clone());
            update.limit = count;
            self.service
                .update_by(table, update)
                .await
                .map_err(stored)?;
        }

        // Atomically merge `customFields` in PostgreSQL in one statement (`#4469`), preserving
        // every other custom field key on each row even under concurrent writers.
        let patch_val = Value::Object(written_custom_fields.clone());
        let sql = format!(
            "UPDATE \"{table_name}\" \
             SET \"customFields\" = COALESCE(\"customFields\", '{{}}'::jsonb) || $2::jsonb, \
                 \"updatedAt\" = CURRENT_TIMESTAMP \
             WHERE \"_id\" = ANY($1) AND \"deletedAt\" IS NULL",
            table_name = table.table_name
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&target_uuids)
            .bind(sqlx::types::Json(patch_val))
            .execute(&self.pool)
            .await
            .map_err(stored)?;

        let select = self.readable_columns(table, &props);
        let rows = self
            .service
            .find_by(
                table,
                id_query,
                Some(&select),
                None,
                0,
                count,
                &props,
                false,
            )
            .await
            .map_err(stored)?
            .rows;
        Ok(rows.into_iter().map(Value::Object).collect())
    }

    async fn resolve_project_member_user_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
        emails: &[String],
    ) -> Result<Vec<String>, WorkflowError> {
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            return Ok(Vec::new());
        };
        let mut candidate_uuids: Vec<Uuid> = user_ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id.trim()).ok())
            .collect();
        let lower_emails: Vec<String> = emails
            .iter()
            .map(|e| e.trim().to_lowercase())
            .filter(|e| !e.is_empty())
            .collect();
        if !lower_emails.is_empty() {
            let by_email: Vec<Uuid> = sqlx::query_scalar(
                "SELECT \"_id\" FROM \"User\" \
                 WHERE LOWER(\"email\") = ANY($1) AND \"deletedAt\" IS NULL",
            )
            .bind(&lower_emails)
            .fetch_all(&self.pool)
            .await
            .map_err(stored)?;
            candidate_uuids.extend(by_email);
        }
        if candidate_uuids.is_empty() {
            return Ok(Vec::new());
        }
        let member_ids: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT \"userId\"::text FROM \"TeamMember\" \
             WHERE \"projectId\" = $1 AND \"userId\" = ANY($2) \
             AND \"hasAcceptedInvitation\" = true AND \"deletedAt\" IS NULL",
        )
        .bind(project_uuid)
        .bind(&candidate_uuids)
        .fetch_all(&self.pool)
        .await
        .map_err(stored)?;
        let member_set: BTreeSet<String> = member_ids.iter().map(|id| id.to_lowercase()).collect();
        let mut ordered = Vec::new();
        let mut seen = BTreeSet::new();
        for uuid in candidate_uuids {
            let s = uuid.to_string();
            let lower = s.to_lowercase();
            if member_set.contains(&lower) && seen.insert(lower) {
                ordered.push(s);
            }
        }
        Ok(ordered)
    }

    async fn load_file_by_id(
        &self,
        project_id: &str,
        file_id: &str,
    ) -> Result<Option<StoredWorkflowFile>, WorkflowError> {
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            return Ok(None);
        };
        let Ok(uuid) = Uuid::parse_str(file_id.trim()) else {
            return Ok(None);
        };
        let row: Option<(String, Option<String>, Option<String>, Option<Vec<u8>>)> =
            sqlx::query_as(
                "SELECT \"_id\"::text, \"name\", \"fileType\", \"file\" FROM \"File\" \
                 WHERE \"_id\" = $1 AND \"projectId\" = $2 AND \"deletedAt\" IS NULL LIMIT 1",
            )
            .bind(uuid)
            .bind(project_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(stored)?;
        Ok(row.map(|(id, name, file_type, bytes)| StoredWorkflowFile {
            id,
            name: name.unwrap_or_else(|| "file".to_string()),
            mime_type: file_type.unwrap_or_else(|| "application/octet-stream".to_string()),
            bytes: bytes.unwrap_or_default(),
        }))
    }

    async fn load_file_by_access_token(
        &self,
        project_id: &str,
        access_token: &str,
    ) -> Result<Option<StoredWorkflowFile>, WorkflowError> {
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            return Ok(None);
        };
        let token = access_token.trim();
        if token.is_empty() {
            return Ok(None);
        }
        let row: Option<(String, Option<String>, Option<String>, Option<Vec<u8>>)> =
            sqlx::query_as(
                "SELECT \"_id\"::text, \"name\", \"fileType\", \"file\" FROM \"File\" \
                 WHERE \"accessToken\" = $1 AND \"projectId\" = $2 AND \"deletedAt\" IS NULL LIMIT 1",
            )
            .bind(token)
            .bind(project_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(stored)?;
        Ok(row.map(|(id, name, file_type, bytes)| StoredWorkflowFile {
            id,
            name: name.unwrap_or_else(|| "file".to_string()),
            mime_type: file_type.unwrap_or_else(|| "application/octet-stream".to_string()),
            bytes: bytes.unwrap_or_default(),
        }))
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
        let rows = self
            .reachable_rows(table, &props, query, &effective_select, limit)
            .await?;
        Ok(rows.into_iter().map(Value::Object).collect())
    }

    async fn update_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        data: &Map<String, Value>,
        limit: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        let table = table_of(table_name)?;
        let (grant, props) = Self::caller(principal)?;
        Self::hold_write(table, StepWrite::Update, &grant)?;
        Self::hold_runner_work(table, StepWrite::Update, &grant, data)?;
        let ids = self.reachable_ids(table, &props, query, limit).await?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let count = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        let by_ids = by_ids(ids);
        let mut update = UpdateBy::new(by_ids.clone(), data.clone(), props.clone());
        update.limit = count;
        self.service
            .update_by(table, update)
            .await
            .map_err(stored)?;
        // What was written, as the caller reads it now.
        let select = self.readable_columns(table, &props);
        let rows = self
            .service
            .find_by(table, by_ids, Some(&select), None, 0, count, &props, false)
            .await
            .map_err(stored)?
            .rows;
        Ok(rows.into_iter().map(Value::Object).collect())
    }

    async fn delete_many(
        &self,
        table_name: &str,
        principal: &RunPrincipal,
        query: &Map<String, Value>,
        limit: usize,
    ) -> Result<usize, WorkflowError> {
        let table = table_of(table_name)?;
        let (grant, props) = Self::caller(principal)?;
        Self::hold_write(table, StepWrite::Delete, &grant)?;
        let ids = self.reachable_ids(table, &props, query, limit).await?;
        if ids.is_empty() {
            return Ok(0);
        }
        let count = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        let mut delete = DeleteBy::new(by_ids(ids), props);
        delete.limit = count;
        let deleted = self
            .service
            .delete_by(table, delete)
            .await
            .map_err(stored)?;
        Ok(usize::try_from(deleted).unwrap_or(usize::MAX))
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

/// Maps `DbError` preserving `NotAuthorized` for RBAC refusals on columns and nested relations.
fn stored_db(error: ou_db_pg::DbError) -> WorkflowError {
    match error {
        ou_db_pg::DbError::NotAuthorized(msg) => WorkflowError::NotAuthorized(msg),
        other => WorkflowError::BadData(other.to_string()),
    }
}

/// Normalizes a caller-supplied `select` map for `PgService::find_by`, converting string
/// `"true"`/`"false"` booleans recursively, dropping `false`/`null` entries, and always
/// selecting `"_id"` so private-record reachability filtering has each row's ID.
fn normalize_requested_select(requested: &Map<String, Value>) -> Map<String, Value> {
    fn normalize_value(val: &Value) -> Option<Value> {
        match val {
            Value::Bool(false) | Value::Null => None,
            Value::Bool(true) => Some(Value::Bool(true)),
            Value::String(s) if s == "true" => Some(Value::Bool(true)),
            Value::String(s) if s == "false" => None,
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
            other => Some(other.clone()),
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
