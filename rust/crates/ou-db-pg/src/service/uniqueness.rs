//! Unique-column, unique-together, and project-required unique-name enforcement.

use super::required_names::NameHolder;
use super::*;
use crate::hooks::create_limit::CreateLimit;
use crate::metadata::{find_column, find_table};
use crate::props::{DbError, InteractionProps, TakenBy};
use crate::query::{quote_ident, quote_table_ident};
use crate::relation_id;
use crate::unique_constraints::{
    field_of_unique_columns, normalize_unique_name_key, numbered_name, unique_column_by_specs,
    unique_columns_together_specs, unique_when_required_spec, UniqueColumnBySpec,
    FREE_NAME_ATTEMPTS, REQUIRED_NAMES_RENAMED_TOGETHER_REFUSAL,
};
use async_trait::async_trait;
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use serde_json::{Map, Value};
use sqlx::PgConnection;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use uuid::Uuid;

enum UniqueBind {
    Text(String),
    Uuid(Uuid),
}

fn is_uuid_column(table: &PgTableDescriptor, column: &str) -> bool {
    find_column(table, column).is_some_and(|col| col.sql_type == "uuid")
}

struct UniqueConflictQuery<'a> {
    table: &'static PgTableDescriptor,
    column: &'static str,
    target_raw: &'a str,
    target_norm: &'a str,
    is_text_like: bool,
    scope_vals: &'a [(&'static str, Option<String>)],
    exclude_id: Option<Uuid>,
    has_archived: bool,
}

/// Builds the exact `NameTaken` or `ValueTaken` refusal for a `@UniqueColumnBy` conflict.
fn unique_column_conflict_error(
    table: &'static PgTableDescriptor,
    column: &str,
    archived_conflict: bool,
    taken_by: TakenBy,
) -> DbError {
    let singular = table.singular_name;
    if column == "name" {
        let msg = if archived_conflict {
            format!(
                "{singular} with the same name already exists, and it is archived. Unarchive it, or choose another name."
            )
        } else {
            format!("{singular} with the same name already exists.")
        };
        return DbError::NameTaken {
            message: msg,
            key_columns: vec![column.to_string()],
            constraint: None,
            taken_by: Some(Box::new(taken_by)),
        };
    }
    let msg = if archived_conflict {
        format!(
            "{singular} with the same {column} already exists, and it is archived. Unarchive it, or choose another {column}."
        )
    } else {
        format!("{singular} with the same {column} already exists.")
    };
    DbError::ValueTaken {
        message: msg,
        key_columns: vec![column.to_string()],
        constraint: None,
        field: Some(column.to_string()),
        taken_by: Some(Box::new(taken_by)),
    }
}

/// Runs the PostgreSQL `@UniqueColumnBy` conflict lookup on `database` (pool or tx connection).
async fn find_unique_column_conflict_on(
    database: impl sqlx::PgExecutor<'_>,
    query: &UniqueConflictQuery<'_>,
) -> Result<Option<(bool, Option<String>)>, DbError> {
    let UniqueConflictQuery {
        table,
        column,
        target_raw,
        target_norm,
        is_text_like,
        scope_vals,
        exclude_id,
        has_archived,
    } = *query;
    let tbl = quote_table_ident(table.table_name)?;
    let col_q = quote_ident(column)?;
    let mut sql = if has_archived {
        format!(
            r#"SELECT COALESCE("isArchived", false), "_id"::text FROM {tbl} WHERE "deletedAt" IS NULL"#
        )
    } else {
        format!(r#"SELECT false, "_id"::text FROM {tbl} WHERE "deletedAt" IS NULL"#)
    };
    let mut binds: Vec<UniqueBind> = Vec::new();
    let idx = binds.len() + 1;
    if is_text_like {
        sql.push_str(&format!(" AND lower(btrim({col_q}::text)) = ${idx}"));
        binds.push(UniqueBind::Text(target_norm.to_string()));
    } else if is_uuid_column(table, column) {
        let Ok(target_uuid) = Uuid::parse_str(target_raw.trim()) else {
            return Ok(None);
        };
        sql.push_str(&format!(" AND {col_q} = ${idx}"));
        binds.push(UniqueBind::Uuid(target_uuid));
    } else {
        sql.push_str(&format!(" AND {col_q}::text = ${idx}"));
        binds.push(UniqueBind::Text(target_raw.trim().to_string()));
    }
    for (sc, val) in scope_vals {
        let sc_q = quote_ident(sc)?;
        match val {
            Some(v) if is_uuid_column(table, sc) => {
                let Ok(sc_uuid) = Uuid::parse_str(v.trim()) else {
                    return Ok(None);
                };
                let i = binds.len() + 1;
                sql.push_str(&format!(" AND {sc_q} = ${i}"));
                binds.push(UniqueBind::Uuid(sc_uuid));
            }
            Some(v) => {
                let i = binds.len() + 1;
                sql.push_str(&format!(" AND {sc_q}::text = ${i}"));
                binds.push(UniqueBind::Text(v.clone()));
            }
            None => {
                sql.push_str(&format!(" AND {sc_q} IS NULL"));
            }
        }
    }
    if let Some(ex) = exclude_id {
        let i = binds.len() + 1;
        sql.push_str(&format!(r#" AND "_id" != ${i}"#));
        binds.push(UniqueBind::Uuid(ex));
    }
    sql.push_str(" ORDER BY 1 ASC LIMIT 1");
    let mut q = sqlx::query_as::<_, (bool, String)>(sqlx::AssertSqlSafe(sql));
    for b in binds {
        q = match b {
            UniqueBind::Text(text) => q.bind(text),
            UniqueBind::Uuid(id) => q.bind(id),
        };
    }
    let row = q
        .fetch_optional(database)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    Ok(row.map(|(archived, id)| (archived, Some(id))))
}

/// Advisory-locked transactional check for `@UniqueColumnBy`, preventing concurrent writes from
/// both passing the uniqueness lookup and inserting duplicate names/values (#21704).
#[derive(Debug, Clone)]
struct UniqueColumnByLimit {
    table: &'static PgTableDescriptor,
    column: &'static str,
    target_raw: String,
    target_norm: String,
    is_text_like: bool,
    scope_vals: Vec<(&'static str, Option<String>)>,
    exclude_id: Option<Uuid>,
    has_archived: bool,
    lock_key: String,
}

impl UniqueColumnByLimit {
    fn from_query(query: &UniqueConflictQuery<'_>) -> Self {
        let scope_key = query
            .scope_vals
            .iter()
            .map(|(sc, val)| {
                let norm = val
                    .as_deref()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                format!("{sc}={norm}")
            })
            .collect::<Vec<_>>()
            .join("\u{1f}");
        let value_key = if query.is_text_like {
            query.target_norm.to_string()
        } else {
            query.target_raw.trim().to_ascii_lowercase()
        };
        let lock_key = format!(
            "unique-col:{}:{}:{scope_key}:{value_key}",
            query.table.table_name, query.column
        );
        Self {
            table: query.table,
            column: query.column,
            target_raw: query.target_raw.to_string(),
            target_norm: query.target_norm.to_string(),
            is_text_like: query.is_text_like,
            scope_vals: query.scope_vals.to_vec(),
            exclude_id: query.exclude_id,
            has_archived: query.has_archived,
            lock_key,
        }
    }
}

#[async_trait]
impl CreateLimit for UniqueColumnByLimit {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    async fn check(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        let query = UniqueConflictQuery {
            table: self.table,
            column: self.column,
            target_raw: &self.target_raw,
            target_norm: &self.target_norm,
            is_text_like: self.is_text_like,
            scope_vals: &self.scope_vals,
            exclude_id: self.exclude_id,
            has_archived: self.has_archived,
        };
        if let Some((archived_conflict, _)) =
            find_unique_column_conflict_on(connection, &query).await?
        {
            return Err(unique_column_conflict_error(
                self.table,
                self.column,
                archived_conflict,
                TakenBy {
                    is_archived: archived_conflict,
                    id: None,
                },
            ));
        }
        Ok(())
    }
}

impl PgService {
    /// Enforces `@UniqueColumnBy` and `@UniqueColumnsTogether` for a create or one row of an
    /// update, and on a create `@UniqueNameWhenRequired` (`Project.requireUniqueNames`):
    /// `check_unique_constraints_on_update` looks at a rename's rows together. Returns the
    /// required name (where the project requires unique names) together with transactional
    /// advisory-lock limits for every checked `@UniqueColumnBy` value.
    pub(super) async fn check_unique_constraints_for_row(
        &self,
        table: &'static PgTableDescriptor,
        data: &PgRow,
        props: &InteractionProps,
        exclude_id: Option<Uuid>,
        unique_by_columns: Option<&[&str]>,
    ) -> Result<(Option<RequiredName>, Vec<Arc<dyn CreateLimit>>), DbError> {
        let has_archived = find_column(table, "isArchived").is_some();
        let mut unique_limits: Vec<Arc<dyn CreateLimit>> = Vec::new();

        // 1. @UniqueColumnBy: every column of a create; an update's changes, as
        //    `check_unique_constraints_on_update` picks them.
        for spec in unique_column_by_specs(table.table_name) {
            if unique_by_columns.is_some_and(|columns| !columns.contains(&spec.column)) {
                continue;
            }
            let Some(col_desc) = find_column(table, spec.column) else {
                continue;
            };
            let Some(raw_val) = data.get(spec.column) else {
                continue;
            };
            let Some(target_text) = unique_scalar_to_string(raw_val) else {
                continue;
            };
            if target_text.trim().is_empty() {
                continue;
            }
            let target_norm = target_text.trim().to_lowercase();
            let is_text_like = is_text_unique_column(col_desc);

            let mut scope_vals: Vec<(&'static str, Option<String>)> = Vec::new();
            for scope_col in spec.scope_columns {
                if find_column(table, scope_col).is_none() {
                    continue;
                }
                let val = read_unique_scope_value(data, scope_col);
                scope_vals.push((scope_col, val));
            }

            let query = UniqueConflictQuery {
                table,
                column: spec.column,
                target_raw: &target_text,
                target_norm: &target_norm,
                is_text_like,
                scope_vals: &scope_vals,
                exclude_id,
                has_archived,
            };
            if let Some((archived_conflict, holder_id)) =
                self.find_unique_column_conflict(&query).await?
            {
                let taken_by = self
                    .taken_by(table, holder_id.as_deref(), archived_conflict, props)
                    .await;
                return Err(unique_column_conflict_error(
                    table,
                    spec.column,
                    archived_conflict,
                    taken_by,
                ));
            }
            unique_limits.push(Arc::new(UniqueColumnByLimit::from_query(&query)));
        }

        // 2. @UniqueColumnsTogether
        for spec in unique_columns_together_specs(table.table_name) {
            let mut pairs: Vec<(&str, String)> = Vec::with_capacity(spec.columns.len());
            let mut all_present = true;
            for col in spec.columns {
                if find_column(table, col).is_none() {
                    all_present = false;
                    break;
                }
                match read_unique_scope_value(data, col) {
                    Some(v) if !v.trim().is_empty() => pairs.push((col, v)),
                    _ => {
                        all_present = false;
                        break;
                    }
                }
            }
            if !all_present || pairs.is_empty() {
                continue;
            }
            if self
                .has_unique_together_conflict(table, &pairs, exclude_id)
                .await?
            {
                return Err(DbError::ValueTaken {
                    message: spec.refusal.to_string(),
                    key_columns: spec.columns.iter().map(ToString::to_string).collect(),
                    constraint: None,
                    field: field_of_unique_columns(spec.columns),
                    taken_by: None,
                });
            }
        }

        // 3. @UniqueNameWhenRequired (Project.requireUniqueNames)
        if exclude_id.is_none() && !props.is_root {
            let project_id =
                read_unique_scope_value(data, "projectId").or_else(|| props.normalized_tenant_id());
            if let (Some(spec), Some(project_id)) =
                (unique_when_required_spec(table.table_name), project_id)
            {
                let name = written_name(data, spec.column).and_then(|name| {
                    RequiredName::new(table, spec.column, &project_id, name, None)
                });
                if let Some(name) = name {
                    if self.project_requires_unique_names(&project_id).await? {
                        self.refuse_taken_required_name(&name, props).await?;
                        return Ok((Some(name), unique_limits));
                    }
                }
            }
        }

        Ok((None, unique_limits))
    }

    /// Refuses `name` when another record of its kind in the project has it, naming that record
    /// to a caller who may read it (`RequiredUniqueNames.refuseIfTaken`).
    async fn refuse_taken_required_name(
        &self,
        name: &RequiredName,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let Some(holder) = self.find_required_name_holder(name).await? else {
            return Ok(());
        };
        let taken_by = self
            .taken_by(name.table, holder.id.as_deref(), holder.is_archived, props)
            .await;
        let shown = match taken_by.id {
            Some(_) => &holder.name,
            None => &name.name,
        };
        Err(name.refusal(shown, taken_by))
    }

    /// What a write is refused with when another one got its `name` first, which was free when it
    /// was checked: `refusal`, in the words of that check, which name the record that has it.
    pub(super) async fn word_lost_name(
        &self,
        name: Option<&RequiredName>,
        refusal: DbError,
        props: &InteractionProps,
    ) -> DbError {
        let (Some(name), DbError::NameTaken { .. }) = (name, &refusal) else {
            return refusal;
        };
        match self.refuse_taken_required_name(name, props).await {
            Err(taken @ DbError::NameTaken { .. }) => taken,
            _ => refusal,
        }
    }

    /// A rename held to the project's unique names (`RequiredUniqueNames.holdNameOnRename`):
    /// refused when another record of its kind has the new name, or when it would give several
    /// records the name. A row given its own name again, perhaps in another case, is no rename:
    /// records that share a name already can still be saved. Returns the name that the update is
    /// to hold until its row is written.
    async fn check_required_name_on_update(
        &self,
        table: &'static PgTableDescriptor,
        rows: &[(Uuid, PgRow)],
        written_scalars: &PgRow,
        props: &InteractionProps,
    ) -> Result<Option<RequiredName>, DbError> {
        let Some(spec) = unique_when_required_spec(table.table_name).filter(|_| !props.is_root)
        else {
            return Ok(None);
        };
        let Some(name) = written_name(written_scalars, spec.column) else {
            return Ok(None);
        };
        let renamed: Vec<&(Uuid, PgRow)> = rows
            .iter()
            .filter(|(_, row)| !is_same_name(row, spec.column, &name))
            .collect();
        let project_ids: BTreeSet<String> = renamed
            .iter()
            .filter_map(|(_, row)| read_unique_scope_value(row, "projectId"))
            .map(|id| id.to_lowercase())
            .collect();
        for project_id in project_ids {
            if !self.project_requires_unique_names(&project_id).await? {
                continue;
            }
            return match renamed.as_slice() {
                [(row_id, _)] => {
                    let row = Some(*row_id);
                    let name = RequiredName::new(table, spec.column, &project_id, name, row);
                    if let Some(name) = &name {
                        self.refuse_taken_required_name(name, props).await?;
                    }
                    Ok(name)
                }
                _ => Err(DbError::BadData(
                    REQUIRED_NAMES_RENAMED_TOGETHER_REFUSAL.to_string(),
                )),
            };
        }
        Ok(None)
    }

    /// Holds the rows of an update to every unique rule of `table` that it touches. Returns the
    /// name that it is to hold until the row it renames is written (where the project requires
    /// it), together with per-row transactional advisory-lock limits for `@UniqueColumnBy`.
    pub(super) async fn check_unique_constraints_on_update(
        &self,
        table: &'static PgTableDescriptor,
        row_ids: &[Uuid],
        written_scalars: &PgRow,
        props: &InteractionProps,
    ) -> Result<
        (
            Option<RequiredName>,
            HashMap<Uuid, Vec<Arc<dyn CreateLimit>>>,
        ),
        DbError,
    > {
        if row_ids.is_empty() || written_scalars.is_empty() {
            return Ok((None, HashMap::new()));
        }
        // @UniqueColumnBy, as Node's `checkUniqueColumnByOnUpdate` holds it: OneUptime's own
        // writes are trusted, a column the table's hooks hold unique themselves is left to them
        // (`getUniqueColumnsCheckedOnUpdate`), and only a written value counts.
        let checked_by_hooks: Vec<&'static str> = self
            .hooks_for(table.table_name)
            .map(|hooks| hooks.unique_columns_checked_on_update())
            .unwrap_or_default();
        let unique_by_written: Vec<(&'static UniqueColumnBySpec, &Value)> = if props.is_root {
            Vec::new()
        } else {
            unique_column_by_specs(table.table_name)
                .filter(|spec| !checked_by_hooks.contains(&spec.column))
                .filter_map(|spec| {
                    let value = written_scalars.get(spec.column)?;
                    is_unique_write_value(value).then_some((spec, value))
                })
                .collect()
        };
        let touches_together = unique_columns_together_specs(table.table_name).any(|spec| {
            spec.columns
                .iter()
                .any(|c| written_scalars.contains_key(*c))
        });
        let touches_when_required = !props.is_root
            && unique_when_required_spec(table.table_name)
                .is_some_and(|spec| written_name(written_scalars, spec.column).is_some());
        if unique_by_written.is_empty() && !touches_together && !touches_when_required {
            return Ok((None, HashMap::new()));
        }

        let mut needed_cols: BTreeSet<String> = BTreeSet::new();
        for spec in unique_column_by_specs(table.table_name) {
            needed_cols.insert(spec.column.to_string());
            for sc in spec.scope_columns {
                needed_cols.insert((*sc).to_string());
            }
        }
        for spec in unique_columns_together_specs(table.table_name) {
            for c in spec.columns {
                needed_cols.insert((*c).to_string());
            }
        }
        if let Some(req_spec) = unique_when_required_spec(table.table_name) {
            needed_cols.insert(req_spec.column.to_string());
            needed_cols.insert("projectId".to_string());
        }
        let snapshot_cols: Vec<String> = needed_cols
            .into_iter()
            .filter(|c| find_column(table, c).is_some())
            .collect();

        let mut rows: Vec<(Uuid, PgRow)> = Vec::with_capacity(row_ids.len());
        for &row_id in row_ids {
            let snapshot = self
                .executor
                .snapshot_row_for_diff(table, row_id, &snapshot_cols)
                .await?
                .unwrap_or_default();
            rows.push((row_id, snapshot));
        }
        let name = self
            .check_required_name_on_update(table, &rows, written_scalars, props)
            .await?;

        // A row given its own value again, perhaps in another case, is no change and is never
        // refused; two changed rows of one scope would share the value the moment it was
        // written (`refuseUniqueColumnClashOnUpdate`).
        let mut changed_columns: Vec<Vec<&'static str>> = vec![Vec::new(); rows.len()];
        for (spec, value) in &unique_by_written {
            let mut scopes_seen: BTreeSet<String> = BTreeSet::new();
            for (index, (_, snapshot)) in rows.iter().enumerate() {
                if is_same_unique_value(snapshot.get(spec.column), value) {
                    continue;
                }
                let scope_key = spec
                    .scope_columns
                    .iter()
                    .map(|scope_col| {
                        read_unique_scope_value(written_scalars, scope_col)
                            .or_else(|| read_unique_scope_value(snapshot, scope_col))
                            .unwrap_or_default()
                            .trim()
                            .to_lowercase()
                    })
                    .collect::<Vec<_>>()
                    .join("\u{0}");
                if !scopes_seen.insert(scope_key) {
                    return Err(DbError::BadData(several_given_one_value(
                        table,
                        spec.column,
                    )));
                }
                if let Some(columns) = changed_columns.get_mut(index) {
                    columns.push(spec.column);
                }
            }
        }

        let mut per_row_limits: HashMap<Uuid, Vec<Arc<dyn CreateLimit>>> = HashMap::new();
        for ((row_id, snapshot), columns) in rows.into_iter().zip(changed_columns) {
            let mut merged = snapshot;
            for (k, v) in written_scalars {
                merged.insert(k.clone(), v.clone());
            }
            // Only validate constraints whose columns are touched by this update
            let (_, row_limits) = self
                .check_unique_constraints_for_row(
                    table,
                    &merged,
                    props,
                    Some(row_id),
                    Some(&columns),
                )
                .await?;
            if !row_limits.is_empty() {
                per_row_limits.entry(row_id).or_default().extend(row_limits);
            }
        }
        Ok((name, per_row_limits))
    }

    async fn find_unique_column_conflict(
        &self,
        query: &UniqueConflictQuery<'_>,
    ) -> Result<Option<(bool, Option<String>)>, DbError> {
        if let Some(pool) = self.executor.primary_pool() {
            return find_unique_column_conflict_on(pool, query).await;
        }
        let UniqueConflictQuery {
            table,
            column,
            target_raw,
            target_norm,
            is_text_like,
            scope_vals,
            exclude_id,
            has_archived,
        } = *query;

        // In-memory fallback
        let mut scope_query = Map::new();
        for (sc, val) in scope_vals {
            match val {
                Some(v) if is_uuid_column(table, sc) => {
                    let canonical =
                        Uuid::parse_str(v.trim()).map_or_else(|_| v.clone(), |id| id.to_string());
                    scope_query.insert((*sc).to_string(), Value::String(canonical));
                }
                Some(v) => {
                    scope_query.insert((*sc).to_string(), Value::String(v.clone()));
                }
                None => {
                    scope_query.insert((*sc).to_string(), Value::Null);
                }
            }
        }
        let mut sel = Map::new();
        sel.insert("_id".to_string(), Value::Bool(true));
        sel.insert(column.to_string(), Value::Bool(true));
        if has_archived {
            sel.insert("isArchived".to_string(), Value::Bool(true));
        }
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let found = self
            .find_by(
                table,
                scope_query,
                Some(&sel),
                None,
                0,
                10_000,
                &root,
                false,
            )
            .await?;
        let mut archived_holder: Option<Option<String>> = None;
        for row in found.rows {
            if let Some(ex) = exclude_id {
                if row
                    .get("_id")
                    .and_then(relation_id::read)
                    .is_some_and(|id| id.eq_ignore_ascii_case(&ex.to_string()))
                {
                    continue;
                }
            }
            let Some(existing) = row.get(column).and_then(unique_scalar_to_string) else {
                continue;
            };
            let matches = if is_text_like {
                existing.trim().to_lowercase() == target_norm
            } else {
                existing.trim().eq_ignore_ascii_case(target_raw.trim())
            };
            if matches {
                let is_arch = row
                    .get("isArchived")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let id = row.get("_id").and_then(relation_id::read);
                if !is_arch {
                    return Ok(Some((false, id)));
                }
                archived_holder.get_or_insert(id);
            }
        }
        Ok(archived_holder.map(|id| (true, id)))
    }

    async fn has_unique_together_conflict(
        &self,
        table: &'static PgTableDescriptor,
        pairs: &[(&str, String)],
        exclude_id: Option<Uuid>,
    ) -> Result<bool, DbError> {
        if let Some(pool) = self.executor.primary_pool() {
            let tbl = quote_table_ident(table.table_name)?;
            let mut sql = format!(r#"SELECT 1 FROM {tbl} WHERE "deletedAt" IS NULL"#);
            let mut binds: Vec<UniqueBind> = Vec::new();
            for (col, val) in pairs {
                let col_q = quote_ident(col)?;
                let i = binds.len() + 1;
                if is_uuid_column(table, col) {
                    let Ok(id) = Uuid::parse_str(val.trim()) else {
                        return Ok(false);
                    };
                    sql.push_str(&format!(" AND {col_q} = ${i}"));
                    binds.push(UniqueBind::Uuid(id));
                } else {
                    sql.push_str(&format!(" AND {col_q}::text = ${i}"));
                    binds.push(UniqueBind::Text(val.clone()));
                }
            }
            if let Some(ex) = exclude_id {
                let i = binds.len() + 1;
                sql.push_str(&format!(r#" AND "_id" != ${i}"#));
                binds.push(UniqueBind::Uuid(ex));
            }
            sql.push_str(" LIMIT 1");
            let mut q = sqlx::query_scalar::<_, i32>(sqlx::AssertSqlSafe(sql));
            for b in binds {
                q = match b {
                    UniqueBind::Text(text) => q.bind(text),
                    UniqueBind::Uuid(id) => q.bind(id),
                };
            }
            let hit = q
                .fetch_optional(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            return Ok(hit.is_some());
        }

        let mut query = Map::new();
        for (col, val) in pairs {
            let value = if is_uuid_column(table, col) {
                Uuid::parse_str(val.trim()).map_or_else(|_| val.clone(), |id| id.to_string())
            } else {
                val.clone()
            };
            query.insert((*col).to_string(), Value::String(value));
        }
        let mut sel = Map::new();
        sel.insert("_id".to_string(), Value::Bool(true));
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let found = self
            .find_by(table, query, Some(&sel), None, 0, 10, &root, false)
            .await?;
        Ok(found.rows.iter().any(|row| {
            exclude_id.is_none_or(|ex| {
                !row.get("_id")
                    .and_then(relation_id::read)
                    .is_some_and(|id| id.eq_ignore_ascii_case(&ex.to_string()))
            })
        }))
    }

    async fn project_requires_unique_names(&self, project_id: &str) -> Result<bool, DbError> {
        let trimmed = project_id.trim();
        if let Some(pool) = self.executor.primary_pool() {
            let Ok(pid) = Uuid::parse_str(trimmed) else {
                return Ok(false);
            };
            let flag: Option<bool> = sqlx::query_scalar(
                r#"SELECT COALESCE("requireUniqueNames", false)
                   FROM "Project"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(pid)
            .fetch_optional(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            return Ok(flag.unwrap_or(false));
        }
        let Some(project_table) = find_table("Project") else {
            return Ok(false);
        };
        let canonical =
            Uuid::parse_str(trimmed).map_or_else(|_| trimmed.to_string(), |pid| pid.to_string());
        let mut pq = Map::new();
        pq.insert("_id".to_string(), Value::String(canonical));
        let mut psel = Map::new();
        psel.insert("_id".to_string(), Value::Bool(true));
        psel.insert("requireUniqueNames".to_string(), Value::Bool(true));
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let found = self
            .find_by(project_table, pq, Some(&psel), None, 0, 1, &root, false)
            .await?;
        Ok(found
            .rows
            .first()
            .and_then(|r| r.get("requireUniqueNames"))
            .and_then(Value::as_bool)
            .unwrap_or(false))
    }

    /// Numbers a name OneUptime picked for the person when another record of its kind in a
    /// project that requires unique names has it (`RequiredUniqueNames.holdAndRefuseIfTaken`
    /// with `numbersTakenName`): the name, then "name 2" and on, the first that is free written
    /// into `data` - up to [`FREE_NAME_ATTEMPTS`] of them. When none is free the name stays, and
    /// the check that follows refuses it as any taken name is refused. OneUptime's own writes
    /// are trusted, as the check trusts them.
    pub(super) async fn number_taken_name(
        &self,
        table: &'static PgTableDescriptor,
        data: &mut PgRow,
        props: &InteractionProps,
        exclude_id: Option<Uuid>,
    ) -> Result<(), DbError> {
        let Some(spec) = unique_when_required_spec(table.table_name).filter(|_| !props.is_root)
        else {
            return Ok(());
        };
        let Some(name) = written_name(data, spec.column) else {
            return Ok(());
        };
        let Some(project_id) =
            read_unique_scope_value(data, "projectId").or_else(|| props.normalized_tenant_id())
        else {
            return Ok(());
        };
        if !self.project_requires_unique_names(&project_id).await? {
            return Ok(());
        }
        let max_length = find_column(table, spec.column)
            .and_then(|column| column.length)
            .and_then(|length| length.parse::<usize>().ok());
        let picked = name.clone();
        let Some(mut wanted) = RequiredName::new(table, spec.column, &project_id, name, exclude_id)
        else {
            return Ok(());
        };
        for number in 1..=FREE_NAME_ATTEMPTS {
            wanted.name = numbered_name(&picked, number, max_length);
            if self.find_required_name_holder(&wanted).await?.is_none() {
                if number > 1 {
                    data.insert(spec.column.to_string(), Value::String(wanted.name));
                }
                return Ok(());
            }
        }
        Ok(())
    }

    /// The other record that has `wanted`, wherever this service keeps its records.
    async fn find_required_name_holder(
        &self,
        wanted: &RequiredName,
    ) -> Result<Option<NameHolder>, DbError> {
        if let Some(pool) = self.executor.primary_pool() {
            return wanted.holder(pool).await;
        }
        let (table, column) = (wanted.table, wanted.column);
        let has_archived = find_column(table, "isArchived").is_some();
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            Value::String(wanted.project_id.to_string()),
        );
        let mut sel = Map::new();
        sel.insert("_id".to_string(), Value::Bool(true));
        sel.insert(column.to_string(), Value::Bool(true));
        if has_archived {
            sel.insert("isArchived".to_string(), Value::Bool(true));
        }
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let found = self
            .find_by(table, query, Some(&sel), None, 0, 10_000, &root, false)
            .await?;
        let renamed = wanted.renamed.map(|id| id.to_string());
        let mut holders: Vec<NameHolder> = found
            .rows
            .into_iter()
            .filter(|row| is_same_name(row, column, &wanted.name))
            .map(|row| NameHolder {
                id: row.get("_id").and_then(relation_id::read),
                name: written_name(&row, column).unwrap_or_default(),
                is_archived: row.get("isArchived") == Some(&Value::Bool(true)),
            })
            .filter(|holder| match (&holder.id, &renamed) {
                (Some(id), Some(renamed)) => !id.eq_ignore_ascii_case(renamed),
                _ => true,
            })
            .collect();
        holders.sort_by_key(|holder| holder.is_archived);
        Ok(holders.into_iter().next())
    }
}

/// The name a write or a row holds in `column`, if it holds one that is not blank.
fn written_name(data: &PgRow, column: &str) -> Option<String> {
    data.get(column)
        .and_then(unique_scalar_to_string)
        .filter(|name| !normalize_unique_name_key(name).is_empty())
}

/// Whether the row's name in `column` reads as `name` does.
fn is_same_name(row: &PgRow, column: &str, name: &str) -> bool {
    written_name(row, column)
        .is_some_and(|held| normalize_unique_name_key(&held) == normalize_unique_name_key(name))
}

/// Whether an update writes a value a unique column is held to (`toUniqueValue`): text that is
/// not blank, or a finite number. No value is the column's own checks' to answer.
pub(super) fn is_unique_write_value(value: &Value) -> bool {
    match value {
        Value::String(text) => !text.trim().is_empty(),
        Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
        Value::Object(_) => {
            unique_scalar_to_string(value).is_some_and(|text| !text.trim().is_empty())
        }
        _ => false,
    }
}

/// Whether a stored value is the value written, as the unique check compares them
/// (`isSameUniqueValue`): a number as a number, text whatever its case and the spaces around it.
pub(super) fn is_same_unique_value(stored: Option<&Value>, written: &Value) -> bool {
    match written {
        Value::Number(number) => {
            let stored_number = match stored {
                Some(Value::Number(stored)) => stored.as_f64(),
                Some(Value::String(stored)) => stored.trim().parse::<f64>().ok(),
                _ => None,
            };
            stored_number.is_some() && stored_number == number.as_f64()
        }
        _ => {
            let (Some(stored), Some(written)) = (
                stored.and_then(unique_scalar_to_string),
                unique_scalar_to_string(written),
            ) else {
                return false;
            };
            !stored.trim().is_empty()
                && stored.trim().to_lowercase() == written.trim().to_lowercase()
        }
    }
}

/// The refusal of one update that would give several records of one scope one value
/// (`getSeveralGivenOneValueRefusal`): "Several Incident Severities cannot be given one name.
/// Rename one at a time."
fn several_given_one_value(table: &PgTableDescriptor, column: &str) -> String {
    let records = if !table.plural_name.is_empty() {
        table.plural_name
    } else if !table.singular_name.is_empty() {
        table.singular_name
    } else {
        "records"
    };
    if column == "name" {
        format!("Several {records} cannot be given one name. Rename one at a time.")
    } else {
        format!("Several {records} cannot be given one {column}. Change one at a time.")
    }
}

pub(super) fn unique_scalar_to_string(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Object(map) => {
            if let Some(id) = relation_id::read(value) {
                return Some(id);
            }
            map.get("value").and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                Value::Bool(b) => Some(b.to_string()),
                _ => None,
            })
        }
        Value::Array(_) => None,
    }
}

fn read_unique_scope_value(data: &PgRow, scope_col: &str) -> Option<String> {
    if let Some(val) = data.get(scope_col) {
        if val.is_null() {
            return None;
        }
        return unique_scalar_to_string(val);
    }
    if let Some(rel_name) = scope_col.strip_suffix("Id") {
        if let Some(rel_val) = data.get(rel_name) {
            return relation_id::read(rel_val);
        }
    }
    None
}

pub(super) fn is_text_unique_column(col: &PgColumnDescriptor) -> bool {
    matches!(
        col.column_type,
        Some(
            "Text"
                | "Name"
                | "Short Text"
                | "ShortText"
                | "Long Text"
                | "LongText"
                | "Very Long Text"
                | "VeryLongText"
                | "Domain"
                | "Email"
                | "Short URL"
                | "ShortURL"
                | "Long URL"
                | "LongURL"
                | "Slug"
                | "IP"
                | "Phone"
                | "Hostname"
                | "Permission"
        )
    ) || matches!(col.sql_type, "varchar" | "text" | "character varying")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::{UserPermission, UserTenantAccessPermission};
    use crate::service::InMemoryPgExecutor;
    use serde_json::json;
    use std::sync::Arc;

    const P1: &str = "11111111-1111-4111-8111-111111111111";
    const U1: &str = "22222222-2222-4222-8222-222222222222";

    fn obj(v: Value) -> Map<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => Map::new(),
        }
    }

    fn member(perms: &[&str]) -> InteractionProps {
        let mut props = InteractionProps::for_user(U1, Some(P1));
        props.user_tenant_access_permission.insert(
            P1.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: perms.iter().map(|p| UserPermission::allow(*p)).collect(),
            },
        );
        props
    }

    #[test]
    fn unique_value_helpers_handle_scalars_numbers_objects_and_refusals() -> Result<(), String> {
        // is_unique_write_value
        assert!(is_unique_write_value(&json!("alpha")));
        assert!(!is_unique_write_value(&json!("   ")));
        assert!(is_unique_write_value(&json!(42)));
        assert!(is_unique_write_value(&json!({ "value": "slug" })));
        assert!(!is_unique_write_value(&json!({ "value": "   " })));
        assert!(!is_unique_write_value(&json!(true)));
        assert!(!is_unique_write_value(&Value::Null));

        // is_same_unique_value
        assert!(is_same_unique_value(Some(&json!(10)), &json!(10.0)));
        assert!(is_same_unique_value(Some(&json!(" 10 ")), &json!(10)));
        assert!(!is_same_unique_value(Some(&json!("abc")), &json!(10)));
        assert!(!is_same_unique_value(None, &json!(10)));
        assert!(is_same_unique_value(Some(&json!(" Foo ")), &json!("foo")));
        assert!(!is_same_unique_value(Some(&json!("   ")), &json!("foo")));
        assert!(!is_same_unique_value(None, &json!("foo")));

        // unique_scalar_to_string
        assert_eq!(unique_scalar_to_string(&Value::Null), None);
        assert_eq!(
            unique_scalar_to_string(&json!("hi")),
            Some("hi".to_string())
        );
        assert_eq!(unique_scalar_to_string(&json!(7)), Some("7".to_string()));
        assert_eq!(
            unique_scalar_to_string(&json!(true)),
            Some("true".to_string())
        );
        assert_eq!(
            unique_scalar_to_string(&json!({ "_id": P1 })),
            Some(P1.to_string())
        );
        assert_eq!(
            unique_scalar_to_string(&json!({ "value": 99 })),
            Some("99".to_string())
        );
        assert_eq!(
            unique_scalar_to_string(&json!({ "value": false })),
            Some("false".to_string())
        );
        assert_eq!(unique_scalar_to_string(&json!({ "value": [] })), None);
        assert_eq!(unique_scalar_to_string(&json!([1, 2])), None);

        // read_unique_scope_value
        let row = obj(json!({
            "projectId": null,
            "team": { "_id": U1 },
            "slug": "a"
        }));
        assert_eq!(read_unique_scope_value(&row, "projectId"), None);
        assert_eq!(
            read_unique_scope_value(&row, "teamId"),
            Some(U1.to_string())
        );
        assert_eq!(read_unique_scope_value(&row, "slug"), Some("a".to_string()));
        assert_eq!(read_unique_scope_value(&row, "missing"), None);

        // several_given_one_value
        let sev = find_table("IncidentSeverity").ok_or("IncidentSeverity")?;
        assert!(several_given_one_value(sev, "name").contains("Rename one at a time."));
        assert!(several_given_one_value(sev, "slug").contains("Change one at a time."));
        Ok(())
    }

    #[tokio::test]
    async fn in_memory_unique_column_by_together_and_required_names_enforced() -> Result<(), String>
    {
        let service = PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        );
        let root = InteractionProps::root();
        let owner = member(&["ProjectOwner"]);

        // Seed a project with requireUniqueNames = true.
        let project_tbl = find_table("Project").ok_or("Project")?;
        let _ = service
            .create(
                project_tbl,
                obj(json!({ "_id": P1, "name": "Acme", "requireUniqueNames": true })),
                &root,
                Vec::new(),
            )
            .await
            .map_err(|e| e.to_string())?;

        // 1. @UniqueColumnBy (AlertSeverity.name per projectId): active conflict, update self allowed,
        //    multi-row update clash refused; plus non-name column (ApiKeyPermission.permission) -> ValueTaken.
        let sev_tbl = find_table("AlertSeverity").ok_or("AlertSeverity")?;
        let l1 = service
            .create(
                sev_tbl,
                obj(json!({ "projectId": P1, "name": "Prod", "color": "#ff0000", "order": 1 })),
                &owner,
                Vec::new(),
            )
            .await
            .map_err(|e| e.to_string())?;
        let l1_id = Uuid::parse_str(
            l1.record
                .get("_id")
                .and_then(Value::as_str)
                .ok_or("l1 _id")?,
        )
        .map_err(|e| e.to_string())?;

        let dup = service
            .create(
                sev_tbl,
                obj(json!({ "projectId": P1, "name": "  prod  ", "color": "#ff0000", "order": 2 })),
                &owner,
                Vec::new(),
            )
            .await;
        assert!(matches!(dup, Err(DbError::NameTaken { .. })), "{dup:?}");

        // Non-name @UniqueColumnBy (ApiKeyPermission.permission with NULL apiKeyCustomRoleId) -> ValueTaken.
        let ak_tbl = find_table("ApiKey").ok_or("ApiKey")?;
        let ak = service
            .create(
                ak_tbl,
                obj(json!({ "projectId": P1, "name": "Key 1" })),
                &root,
                Vec::new(),
            )
            .await
            .map_err(|e| e.to_string())?;
        let ak_id = ak
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("ak_id")?
            .to_string();
        let akp_tbl = find_table("ApiKeyPermission").ok_or("ApiKeyPermission")?;
        let _ = service
            .create(
                akp_tbl,
                obj(json!({ "projectId": P1, "apiKeyId": ak_id, "permission": "ReadProjectIncident" })),
                &root,
                Vec::new(),
            )
            .await
            .map_err(|e| e.to_string())?;
        let dup_val = service
            .create(
                akp_tbl,
                obj(json!({ "projectId": P1, "apiKeyId": ak_id, "permission": "ReadProjectIncident" })),
                &root,
                Vec::new(),
            )
            .await;
        assert!(
            matches!(dup_val, Err(DbError::ValueTaken { .. })),
            "{dup_val:?}"
        );

        // Blank name skips check in check_unique_constraints_for_row.
        assert!(service
            .check_unique_constraints_for_row(
                sev_tbl,
                &obj(json!({ "projectId": P1, "name": "   " })),
                &owner,
                None,
                None
            )
            .await
            .is_ok());

        // Single-row update with same name in different case succeeds.
        assert!(service
            .check_unique_constraints_on_update(
                sev_tbl,
                &[l1_id],
                &obj(json!({ "name": "PROD" })),
                &owner,
            )
            .await
            .is_ok());

        // Multi-row update giving two rows the same name in one scope fails.
        let l2 = service
            .create(
                sev_tbl,
                obj(json!({ "projectId": P1, "name": "Staging", "color": "#00ff00", "order": 2 })),
                &owner,
                Vec::new(),
            )
            .await
            .map_err(|e| e.to_string())?;
        let l2_id = Uuid::parse_str(
            l2.record
                .get("_id")
                .and_then(Value::as_str)
                .ok_or("l2 _id")?,
        )
        .map_err(|e| e.to_string())?;
        let clash = service
            .check_unique_constraints_on_update(
                sev_tbl,
                &[l1_id, l2_id],
                &obj(json!({ "name": "Shared" })),
                &owner,
            )
            .await;
        assert!(
            matches!(clash, Err(DbError::BadData(ref m)) if m.contains("Rename one at a time")),
            "{clash:?}"
        );

        // 2. @UniqueColumnsTogether (ApiKeyCustomRole: apiKeyId + customRoleId)
        let cr_tbl = find_table("CustomRole").ok_or("CustomRole")?;
        let cr = service
            .create(
                cr_tbl,
                obj(json!({ "projectId": P1, "name": "Role 1" })),
                &root,
                Vec::new(),
            )
            .await
            .map_err(|e| e.to_string())?;
        let r_id = cr
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("r_id")?
            .to_string();
        let akcr_tbl = find_table("ApiKeyCustomRole").ok_or("ApiKeyCustomRole")?;
        let k_id = ak_id;
        let first_link = service
            .create(
                akcr_tbl,
                obj(json!({ "projectId": P1, "apiKeyId": k_id, "customRoleId": r_id })),
                &root,
                Vec::new(),
            )
            .await
            .map_err(|e| e.to_string())?;
        let first_link_id = Uuid::parse_str(
            first_link
                .record
                .get("_id")
                .and_then(Value::as_str)
                .ok_or("link id")?,
        )
        .map_err(|e| e.to_string())?;
        let dup_link = service
            .create(
                akcr_tbl,
                obj(json!({ "projectId": P1, "apiKeyId": k_id, "customRoleId": r_id })),
                &root,
                Vec::new(),
            )
            .await;
        assert!(
            matches!(&dup_link, Err(DbError::ValueTaken { message, .. }) if message == "This API key already has this role."),
            "{dup_link:?}"
        );
        // Updating the same link row excludes itself.
        assert!(service
            .check_unique_constraints_on_update(
                akcr_tbl,
                &[first_link_id],
                &obj(json!({ "apiKeyId": k_id, "customRoleId": r_id })),
                &owner,
            )
            .await
            .is_ok());

        // 3. @UniqueNameWhenRequired (Monitor.name when Project.requireUniqueNames = true)
        let mon_tbl = find_table("Monitor").ok_or("Monitor")?;
        let m1 = service
            .create(
                mon_tbl,
                obj(json!({ "projectId": P1, "name": "API   Health" })),
                &owner,
                Vec::new(),
            )
            .await
            .map_err(|e| e.to_string())?;
        let m1_id = Uuid::parse_str(
            m1.record
                .get("_id")
                .and_then(Value::as_str)
                .ok_or("m1 id")?,
        )
        .map_err(|e| e.to_string())?;
        // Duplicate normalized name refused for non-root.
        let dup_mon = service
            .create(
                mon_tbl,
                obj(json!({ "projectId": P1, "name": "api health" })),
                &owner,
                Vec::new(),
            )
            .await;
        assert!(
            matches!(dup_mon, Err(DbError::NameTaken { .. })),
            "{dup_mon:?}"
        );
        // number_taken_name numbers to "API Health 2".
        let mut numbered_data = obj(json!({ "projectId": P1, "name": "API Health" }));
        service
            .number_taken_name(mon_tbl, &mut numbered_data, &owner, None)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(numbered_data.get("name"), Some(&json!("API Health 2")));

        // One update that gives several records one name.
        let multi_refused = service
            .check_unique_constraints_on_update(
                mon_tbl,
                &[m1_id, Uuid::new_v4()],
                &obj(json!({ "name": "Same" })),
                &owner,
            )
            .await;
        assert!(
            matches!(multi_refused, Err(DbError::BadData(ref m)) if m == REQUIRED_NAMES_RENAMED_TOGETHER_REFUSAL),
            "{multi_refused:?}"
        );

        // One an archived record has, named as that record is, to a caller who may read it.
        let m2 = service
            .create(
                mon_tbl,
                obj(json!({ "projectId": P1, "name": "Legacy", "isArchived": true })),
                &root,
                Vec::new(),
            )
            .await
            .map_err(|e| e.to_string())?;
        assert!(m2.record.get("_id").is_some());
        let arch_conflict = service
            .create(
                mon_tbl,
                obj(json!({ "projectId": P1, "name": "legacy" })),
                &owner,
                Vec::new(),
            )
            .await;
        assert!(
            matches!(arch_conflict, Err(DbError::NameTaken { ref message, .. }) if message == "An archived monitor in this project is already called Legacy, and the project requires unique names. Unarchive it, or pick another name."),
            "{arch_conflict:?}"
        );
        Ok(())
    }
}
