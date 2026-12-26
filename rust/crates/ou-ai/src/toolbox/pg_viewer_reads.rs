//! Viewer-scoped PostgreSQL read tool handlers routed through [`ou_db_pg::PgService`] under
//! the caller's [`ou_db_pg::InteractionProps`] (`#16114`).
//!
//! Running PostgreSQL reads directly through `PgService` applies table RBAC, label scoping,
//! private-record narrowing (`Incident`, `Alert`, timelines, feeds, on-call execution logs),
//! and per-record column withholding **inside SQL before `LIMIT`** — eliminating
//! LIMIT-before-RBAC starvation and allowing non-Owner/non-Admin and label-scoped users to
//! query their own readable incidents, alerts, monitors, and platform resources.

use super::action_tools::format_db_error;
use super::*;
use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

pub(super) fn is_rbac_refusal(err: &DbError) -> bool {
    matches!(
        err,
        DbError::NotAuthorized(_)
            | DbError::Forbidden(_)
            | DbError::NotAuthenticated(_)
            | DbError::PaymentRequired(_)
            | DbError::SsoRequired(_)
    )
}

pub(super) fn pg_select_cols(cols: &[&str]) -> Map<String, Value> {
    cols.iter()
        .map(|col| ((*col).to_string(), Value::Bool(true)))
        .collect()
}

pub(super) fn pg_sort(col: &str, dir: &str) -> Map<String, Value> {
    Map::from_iter([(col.to_string(), json!(dir))])
}

pub(super) fn pg_plain<'a>(row: &'a PgRow, key: &str) -> Option<&'a Value> {
    let val = row.get(key)?;
    match val.as_object() {
        Some(obj) if obj.contains_key("_type") => obj.get("value"),
        _ => Some(val),
    }
}

pub(super) fn pg_str(row: &PgRow, key: &str) -> Option<String> {
    match pg_plain(row, key)? {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        other => Some(other.to_string()),
    }
}

pub(super) fn pg_uuid(row: &PgRow, key: &str) -> Option<Uuid> {
    pg_str(row, key).and_then(|s| Uuid::parse_str(s.trim()).ok())
}

pub(super) fn pg_bool(row: &PgRow, key: &str) -> Option<bool> {
    match pg_plain(row, key)? {
        Value::Bool(b) => Some(*b),
        Value::String(s) if s.eq_ignore_ascii_case("true") => Some(true),
        Value::String(s) if s.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

pub(super) fn pg_i64(row: &PgRow, key: &str) -> Option<i64> {
    match pg_plain(row, key)? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

pub(super) fn pg_timestamp(row: &PgRow, key: &str) -> Option<String> {
    let raw = pg_str(row, key)?;
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw.trim()) {
        return Some(dt.with_timezone(&Utc).to_rfc3339());
    }
    Some(raw)
}

impl PgClickHouseToolExecutor {
    /// Returns the subset of `ids` readable in `table` under `props` via `PgService`.
    pub(super) async fn viewer_filter_readable_ids(
        &self,
        service: &PgService,
        props: &InteractionProps,
        table_name: &str,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, String> {
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        let table = ou_db_pg::find_table(table_name)
            .ok_or_else(|| format!("Unknown PostgreSQL table '{table_name}'."))?;
        let select = pg_select_cols(&["_id"]);
        let mut kept = HashSet::new();
        for chunk in ids.chunks(100) {
            let id_vals: Vec<Value> = chunk.iter().map(|id| json!(id.to_string())).collect();
            let mut query = Map::new();
            query.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            query.insert(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": id_vals }),
            );
            match service
                .find_by(
                    table,
                    query,
                    Some(&select),
                    None,
                    0,
                    u32::try_from(chunk.len()).unwrap_or(100),
                    props,
                    false,
                )
                .await
            {
                Ok(found) => {
                    for row in &found.rows {
                        if let Some(id) = pg_uuid(row, "_id") {
                            kept.insert(id);
                        }
                    }
                }
                Err(err) if is_rbac_refusal(&err) => return Ok(HashSet::new()),
                Err(err) => return Err(format_db_error(table_name, err)),
            }
        }
        Ok(kept)
    }
}
