//! Unique-column, unique-together, and project-required unique-name enforcement.

use super::*;
use crate::metadata::{find_column, find_table};
use crate::props::{DbError, InteractionProps};
use crate::query::{quote_ident, quote_table_ident};
use crate::relation_id;
use crate::unique_constraints::{
    normalize_unique_name_key, numbered_name, unique_column_by_specs,
    unique_columns_together_specs, unique_when_required_spec, UniqueColumnBySpec,
    FREE_NAME_ATTEMPTS,
};
use ou_schema_ir::{PgColumnDescriptor, PgTableDescriptor};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

impl PgService {
    /// Enforces `@UniqueColumnBy`, `@UniqueColumnsTogether`, and `@UniqueNameWhenRequired`
    /// (`Project.requireUniqueNames`) for a create or single-row update (`#14405` Finding 1).
    pub(super) async fn check_unique_constraints_for_row(
        &self,
        table: &'static PgTableDescriptor,
        data: &PgRow,
        props: &InteractionProps,
        exclude_id: Option<Uuid>,
        unique_by_columns: Option<&[&str]>,
    ) -> Result<(), DbError> {
        let singular = table.singular_name;
        let has_archived = find_column(table, "isArchived").is_some();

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

            let mut scope_vals: Vec<(&str, Option<String>)> = Vec::new();
            for scope_col in spec.scope_columns {
                if find_column(table, scope_col).is_none() {
                    continue;
                }
                let val = read_unique_scope_value(data, scope_col);
                scope_vals.push((scope_col, val));
            }

            if let Some((archived_conflict, holder_id)) = self
                .find_unique_column_conflict(
                    table,
                    spec.column,
                    &target_text,
                    &target_norm,
                    is_text_like,
                    &scope_vals,
                    exclude_id,
                    has_archived,
                )
                .await?
            {
                if spec.column == "name" {
                    let msg = if archived_conflict {
                        format!(
                            "{singular} with the same name already exists, and it is archived. Unarchive it, or choose another name."
                        )
                    } else {
                        format!("{singular} with the same name already exists.")
                    };
                    return Err(DbError::NameTaken {
                        message: msg,
                        key_columns: vec![spec.column.to_string()],
                        constraint: None,
                        taken_by: Some(Box::new(
                            self.taken_by(table, holder_id.as_deref(), archived_conflict, props)
                                .await,
                        )),
                    });
                }
                let msg = if archived_conflict {
                    format!(
                        "{singular} with the same {} already exists, and it is archived. Unarchive it, or choose another {}.",
                        spec.column, spec.column
                    )
                } else {
                    format!("{singular} with the same {} already exists.", spec.column)
                };
                return Err(DbError::ValueTaken {
                    message: msg,
                    key_columns: vec![spec.column.to_string()],
                    constraint: None,
                    field: Some(spec.column.to_string()),
                    taken_by: Some(Box::new(
                        self.taken_by(table, holder_id.as_deref(), archived_conflict, props)
                            .await,
                    )),
                });
            }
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
                let cols_joined = spec.columns.join(", ");
                return Err(DbError::BadData(format!(
                    "{singular} with the same {cols_joined} already exists."
                )));
            }
        }

        // 3. @UniqueNameWhenRequired (Project.requireUniqueNames)
        if !props.is_root {
            if let Some(req_spec) = unique_when_required_spec(table.table_name) {
                if let (Some(project_id), Some(raw_name)) = (
                    read_unique_scope_value(data, "projectId")
                        .or_else(|| props.normalized_tenant_id()),
                    data.get(req_spec.column).and_then(unique_scalar_to_string),
                ) {
                    let norm_key = normalize_unique_name_key(&raw_name);
                    if !norm_key.is_empty()
                        && self.project_requires_unique_names(&project_id).await?
                    {
                        if let Some((is_archived, holder_id)) = self
                            .find_required_unique_name_conflict(
                                table,
                                req_spec.column,
                                &project_id,
                                &norm_key,
                                exclude_id,
                                has_archived,
                            )
                            .await?
                        {
                            let msg = if is_archived {
                                format!(
                                    "{singular} with the same name already exists, and it is archived. Unarchive it, or choose another name."
                                )
                            } else {
                                format!("{singular} with the same name already exists.")
                            };
                            return Err(DbError::NameTaken {
                                message: msg,
                                key_columns: vec![req_spec.column.to_string()],
                                constraint: None,
                                taken_by: Some(Box::new(
                                    self.taken_by(table, holder_id.as_deref(), is_archived, props)
                                        .await,
                                )),
                            });
                        }
                    }
                }
            }
        }

        Ok(())
    }

    pub(super) async fn check_unique_constraints_on_update(
        &self,
        table: &'static PgTableDescriptor,
        row_ids: &[Uuid],
        written_scalars: &PgRow,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        if row_ids.is_empty() || written_scalars.is_empty() {
            return Ok(());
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
                .is_some_and(|spec| written_scalars.contains_key(spec.column));
        if unique_by_written.is_empty() && !touches_together && !touches_when_required {
            return Ok(());
        }

        // A multi-row update cannot assign the same unique value to >1 rows simultaneously.
        if row_ids.len() > 1 && touches_when_required {
            if let Some(req_spec) = unique_when_required_spec(table.table_name) {
                if let Some(pid) = props.normalized_tenant_id() {
                    if written_scalars.contains_key(req_spec.column)
                        && self.project_requires_unique_names(&pid).await?
                    {
                        return Err(DbError::BadData(
                            "You cannot give multiple records the same name.".to_string(),
                        ));
                    }
                }
            }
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
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
            rows.push((row_id, snapshot));
        }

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

        for ((row_id, snapshot), columns) in rows.into_iter().zip(changed_columns) {
            let mut merged = snapshot;
            for (k, v) in written_scalars {
                merged.insert(k.clone(), v.clone());
            }
            // Only validate constraints whose columns are touched by this update
            self.check_unique_constraints_for_row(
                table,
                &merged,
                props,
                Some(row_id),
                Some(&columns),
            )
            .await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn find_unique_column_conflict(
        &self,
        table: &'static PgTableDescriptor,
        column: &str,
        target_raw: &str,
        target_norm: &str,
        is_text_like: bool,
        scope_vals: &[(&str, Option<String>)],
        exclude_id: Option<Uuid>,
        has_archived: bool,
    ) -> Result<Option<(bool, Option<String>)>, DbError> {
        if let Some(pool) = self.executor.primary_pool() {
            let tbl = quote_table_ident(table.table_name)?;
            let col_q = quote_ident(column)?;
            let mut sql = if has_archived {
                format!(
                    r#"SELECT COALESCE("isArchived", false), "_id"::text FROM {tbl} WHERE "deletedAt" IS NULL"#
                )
            } else {
                format!(r#"SELECT false, "_id"::text FROM {tbl} WHERE "deletedAt" IS NULL"#)
            };
            let mut binds: Vec<String> = Vec::new();
            let idx = binds.len() + 1;
            if is_text_like {
                sql.push_str(&format!(" AND lower(btrim({col_q}::text)) = ${idx}"));
                binds.push(target_norm.to_string());
            } else {
                sql.push_str(&format!(" AND {col_q}::text = ${idx}"));
                binds.push(target_raw.trim().to_string());
            }
            for (sc, val) in scope_vals {
                let sc_q = quote_ident(sc)?;
                match val {
                    Some(v) => {
                        let i = binds.len() + 1;
                        sql.push_str(&format!(" AND {sc_q}::text = ${i}"));
                        binds.push(v.clone());
                    }
                    None => {
                        sql.push_str(&format!(" AND {sc_q} IS NULL"));
                    }
                }
            }
            if let Some(ex) = exclude_id {
                let i = binds.len() + 1;
                sql.push_str(&format!(r#" AND "_id"::text != ${i}"#));
                binds.push(ex.to_string());
            }
            sql.push_str(" ORDER BY 1 ASC LIMIT 1");
            let mut q = sqlx::query_as::<_, (bool, String)>(sqlx::AssertSqlSafe(sql));
            for b in binds {
                q = q.bind(b);
            }
            let row = q
                .fetch_optional(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            return Ok(row.map(|(archived, id)| (archived, Some(id))));
        }

        // In-memory fallback
        let mut scope_query = Map::new();
        for (sc, val) in scope_vals {
            match val {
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
            let mut binds: Vec<String> = Vec::new();
            for (col, val) in pairs {
                let col_q = quote_ident(col)?;
                let i = binds.len() + 1;
                sql.push_str(&format!(" AND {col_q}::text = ${i}"));
                binds.push(val.clone());
            }
            if let Some(ex) = exclude_id {
                let i = binds.len() + 1;
                sql.push_str(&format!(r#" AND "_id"::text != ${i}"#));
                binds.push(ex.to_string());
            }
            sql.push_str(" LIMIT 1");
            let mut q = sqlx::query_scalar::<_, i32>(sqlx::AssertSqlSafe(sql));
            for b in binds {
                q = q.bind(b);
            }
            let hit = q
                .fetch_optional(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            return Ok(hit.is_some());
        }

        let mut query = Map::new();
        for (col, val) in pairs {
            query.insert((*col).to_string(), Value::String(val.clone()));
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
        if let Some(pool) = self.executor.primary_pool() {
            let Ok(pid) = Uuid::parse_str(project_id) else {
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
        let mut pq = Map::new();
        pq.insert("_id".to_string(), Value::String(project_id.to_string()));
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
        let Some(name) = data.get(spec.column).and_then(unique_scalar_to_string) else {
            return Ok(());
        };
        let project_id =
            read_unique_scope_value(data, "projectId").or_else(|| props.normalized_tenant_id());
        let Some(project_id) = project_id.filter(|_| !normalize_unique_name_key(&name).is_empty())
        else {
            return Ok(());
        };
        if !self.project_requires_unique_names(&project_id).await? {
            return Ok(());
        }
        let max_length = find_column(table, spec.column)
            .and_then(|column| column.length)
            .and_then(|length| length.parse::<usize>().ok());
        let has_archived = find_column(table, "isArchived").is_some();
        for number in 1..=FREE_NAME_ATTEMPTS {
            let candidate = numbered_name(&name, number, max_length);
            let key = normalize_unique_name_key(&candidate);
            let conflict = self
                .find_required_unique_name_conflict(
                    table,
                    spec.column,
                    &project_id,
                    &key,
                    exclude_id,
                    has_archived,
                )
                .await?;
            if conflict.is_none() {
                if number > 1 {
                    data.insert(spec.column.to_string(), Value::String(candidate));
                }
                return Ok(());
            }
        }
        Ok(())
    }

    async fn find_required_unique_name_conflict(
        &self,
        table: &'static PgTableDescriptor,
        column: &str,
        project_id: &str,
        norm_key: &str,
        exclude_id: Option<Uuid>,
        has_archived: bool,
    ) -> Result<Option<(bool, Option<String>)>, DbError> {
        if let Some(pool) = self.executor.primary_pool() {
            let tbl = quote_table_ident(table.table_name)?;
            let col_q = quote_ident(column)?;
            let mut sql = if has_archived {
                format!(
                    r#"SELECT COALESCE("isArchived", false), "_id"::text FROM {tbl}
                       WHERE "deletedAt" IS NULL
                         AND "projectId"::text = $1
                         AND lower(btrim(regexp_replace({col_q}::text, '\s+', ' ', 'g'))) = $2"#
                )
            } else {
                format!(
                    r#"SELECT false, "_id"::text FROM {tbl}
                       WHERE "deletedAt" IS NULL
                         AND "projectId"::text = $1
                         AND lower(btrim(regexp_replace({col_q}::text, '\s+', ' ', 'g'))) = $2"#
                )
            };
            let q = if let Some(ex) = exclude_id {
                sql.push_str(r#" AND "_id"::text != $3 ORDER BY 1 ASC LIMIT 1"#);
                sqlx::query_as::<_, (bool, String)>(sqlx::AssertSqlSafe(sql))
                    .bind(project_id)
                    .bind(norm_key)
                    .bind(ex.to_string())
            } else {
                sql.push_str(" ORDER BY 1 ASC LIMIT 1");
                sqlx::query_as::<_, (bool, String)>(sqlx::AssertSqlSafe(sql))
                    .bind(project_id)
                    .bind(norm_key)
            };
            let row = q
                .fetch_optional(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            return Ok(row.map(|(archived, id)| (archived, Some(id))));
        }

        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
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
            if normalize_unique_name_key(&existing) == norm_key {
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
            "Name"
                | "ShortText"
                | "LongText"
                | "VeryLongText"
                | "Domain"
                | "Email"
                | "ShortURL"
                | "LongURL"
                | "Slug"
                | "IP"
                | "Phone"
                | "Hostname"
        )
    )
}
