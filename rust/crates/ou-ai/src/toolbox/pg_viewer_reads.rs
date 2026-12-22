//! Viewer-scoped PostgreSQL read tool handlers routed through [`ou_db_pg::PgService`] under
//! the caller's [`ou_db_pg::InteractionProps`] (`#16114`).
//!
//! Running PostgreSQL reads directly through `PgService` applies table RBAC, label scoping,
//! private-record narrowing (`Incident`, `Alert`, timelines, feeds, on-call execution logs),
//! and per-record column withholding **inside SQL before `LIMIT`** — eliminating
//! LIMIT-before-RBAC starvation and allowing non-Owner/non-Admin and label-scoped users to
//! query their own readable incidents, alerts, monitors, and platform resources.

use super::action_tools::{format_db_error, pg_table};
use super::*;
use crate::agentic::ToolExecutionOutcome;
use chrono::{DateTime, Utc};
use ou_db_pg::{escape_like_literal, DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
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

fn pg_select_cols(cols: &[&str]) -> Map<String, Value> {
    cols.iter()
        .map(|col| ((*col).to_string(), Value::Bool(true)))
        .collect()
}

fn pg_sort(col: &str, dir: &str) -> Map<String, Value> {
    Map::from_iter([(col.to_string(), json!(dir))])
}

fn pg_plain<'a>(row: &'a PgRow, key: &str) -> Option<&'a Value> {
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

fn pg_bool(row: &PgRow, key: &str) -> Option<bool> {
    match pg_plain(row, key)? {
        Value::Bool(b) => Some(*b),
        Value::String(s) if s.eq_ignore_ascii_case("true") => Some(true),
        Value::String(s) if s.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

fn pg_f64(row: &PgRow, key: &str) -> Option<f64> {
    match pg_plain(row, key)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn pg_i64(row: &PgRow, key: &str) -> Option<i64> {
    match pg_plain(row, key)? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn pg_timestamp(row: &PgRow, key: &str) -> Option<String> {
    let raw = pg_str(row, key)?;
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw.trim()) {
        return Some(dt.with_timezone(&Utc).to_rfc3339());
    }
    Some(raw)
}

impl PgClickHouseToolExecutor {
    async fn resolve_state_ids_by_name(
        &self,
        table: &'static str,
        filter: &str,
    ) -> Result<Vec<String>, String> {
        let pattern = format!("%{}%", escape_like_literal(filter));
        let sql = format!(
            r#"SELECT "_id" FROM "{table}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND "name" ILIKE $2 ESCAPE '\'"#
        );
        let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(self.caller.project_id)
            .bind(pattern)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("{table} lookup failed: {e}"))?;
        Ok(ids.into_iter().map(|id| id.to_string()).collect())
    }

    async fn load_named_map(
        &self,
        table: &'static str,
        ids: &[Uuid],
        flag_col: Option<&'static str>,
    ) -> Result<HashMap<Uuid, (Option<String>, Option<bool>)>, String> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let sql = match flag_col {
            Some(col) => format!(
                r#"SELECT "_id", "name", "{col}" AS "flag" FROM "{table}"
                   WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[]) AND "deletedAt" IS NULL"#
            ),
            None => format!(
                r#"SELECT "_id", "name" FROM "{table}"
                   WHERE "projectId" = $1 AND "_id" = ANY($2::uuid[]) AND "deletedAt" IS NULL"#
            ),
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(self.caller.project_id)
            .bind(ids)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("{table} metadata lookup failed: {e}"))?;
        let mut map = HashMap::with_capacity(rows.len());
        for r in rows {
            if let Ok(id) = r.try_get::<Uuid, _>("_id") {
                let name = r.try_get::<Option<String>, _>("name").ok().flatten();
                let flag =
                    flag_col.and_then(|_| r.try_get::<Option<bool>, _>("flag").ok().flatten());
                map.insert(id, (name, flag));
            }
        }
        Ok(map)
    }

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

    pub(super) async fn viewer_query_incidents(
        &self,
        service: &PgService,
        props: &InteractionProps,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = u32::try_from(arg_limit(args, 20, 100)).unwrap_or(20);
        let id = arg_uuid(args, "incidentId").or_else(|| arg_uuid(args, "id"));
        let search = arg_str(args, "searchText").or_else(|| arg_str(args, "query"));
        let state_filter = arg_str(args, "state");

        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(inc_id) = id {
            query.insert("_id".to_string(), json!(inc_id.to_string()));
        }
        if let Some(text) = search {
            query.insert(
                "_search".to_string(),
                json!({
                    "_type": "MultiSearch",
                    "value": text,
                    "fields": ["title", "description", "rootCause"],
                }),
            );
        }
        if let Some(state_name) = state_filter {
            let state_ids = self
                .resolve_state_ids_by_name("IncidentState", state_name)
                .await?;
            if state_ids.is_empty() {
                return Ok(json_outcome(json!({ "incidents": [], "count": 0 }), 0));
            }
            query.insert(
                "currentIncidentStateId".to_string(),
                json!({ "_type": "Includes", "value": state_ids }),
            );
        }

        let table = pg_table("Incident")?;
        let select = pg_select_cols(&[
            "_id",
            "title",
            "description",
            "rootCause",
            "createdAt",
            "incidentNumberWithPrefix",
            "currentIncidentStateId",
            "incidentSeverityId",
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let found = service
            .find_by(
                table,
                query,
                Some(&select),
                Some(&sort),
                0,
                limit,
                props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_incidents", e))?;

        let state_ids: Vec<Uuid> = found
            .rows
            .iter()
            .filter_map(|r| pg_uuid(r, "currentIncidentStateId"))
            .collect();
        let sev_ids: Vec<Uuid> = found
            .rows
            .iter()
            .filter_map(|r| pg_uuid(r, "incidentSeverityId"))
            .collect();
        let states = self
            .load_named_map("IncidentState", &state_ids, Some("isResolvedState"))
            .await?;
        let sevs = self
            .load_named_map("IncidentSeverity", &sev_ids, None)
            .await?;

        let items: Vec<Value> = found
            .rows
            .iter()
            .map(|r| {
                let st = pg_uuid(r, "currentIncidentStateId").and_then(|u| states.get(&u));
                let sv = pg_uuid(r, "incidentSeverityId").and_then(|u| sevs.get(&u));
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "incidentNumber": pg_str(r, "incidentNumberWithPrefix"),
                    "title": pg_str(r, "title"),
                    "description": pg_str(r, "description"),
                    "rootCause": pg_str(r, "rootCause"),
                    "state": st.and_then(|(name, _)| name.clone()),
                    "isResolved": st.and_then(|(_, resolved)| *resolved).unwrap_or(false),
                    "severity": sv.and_then(|(name, _)| name.clone()),
                    "createdAt": pg_timestamp(r, "createdAt"),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "incidents": items, "count": n }), n))
    }

    pub(super) async fn viewer_incident_timeline(
        &self,
        service: &PgService,
        props: &InteractionProps,
        inc_id: Uuid,
        limit: i64,
    ) -> Result<ToolExecutionOutcome, String> {
        let inc_table = pg_table("Incident")?;
        let exists = match service
            .find_one_by_id(inc_table, inc_id, Some(&pg_select_cols(&["_id"])), props)
            .await
        {
            Ok(row) => row.is_some(),
            Err(err) if is_rbac_refusal(&err) => false,
            Err(err) => return Err(format_db_error("get_incident_timeline", err)),
        };
        if !exists {
            return Ok(ToolExecutionOutcome {
                success: true,
                text: format!("Incident {inc_id} was not found in this project."),
                row_count: Some(0),
                error_message: None,
            });
        }

        let limit_u32 = u32::try_from(limit).unwrap_or(50);
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        query.insert("incidentId".to_string(), json!(inc_id.to_string()));
        let sort = pg_sort("createdAt", "ASC");

        let state_rows = match service
            .find_by(
                pg_table("IncidentStateTimeline")?,
                query.clone(),
                Some(&pg_select_cols(&[
                    "_id",
                    "createdAt",
                    "incidentStateId",
                    "rootCause",
                ])),
                Some(&sort),
                0,
                limit_u32,
                props,
                false,
            )
            .await
        {
            Ok(found) => found.rows,
            Err(err) if is_rbac_refusal(&err) => Vec::new(),
            Err(err) => return Err(format_db_error("get_incident_timeline states", err)),
        };

        let feed_rows = match service
            .find_by(
                pg_table("IncidentFeed")?,
                query,
                Some(&pg_select_cols(&[
                    "_id",
                    "createdAt",
                    "incidentFeedEventType",
                    "feedInfoInMarkdown",
                ])),
                Some(&sort),
                0,
                limit_u32,
                props,
                false,
            )
            .await
        {
            Ok(found) => found.rows,
            Err(err) if is_rbac_refusal(&err) => Vec::new(),
            Err(err) => return Err(format_db_error("get_incident_timeline feed", err)),
        };

        let state_ids: Vec<Uuid> = state_rows
            .iter()
            .filter_map(|r| pg_uuid(r, "incidentStateId"))
            .collect();
        let state_names = self
            .load_named_map("IncidentState", &state_ids, None)
            .await?;

        let mut events = Vec::with_capacity(state_rows.len() + feed_rows.len());
        for r in &state_rows {
            let st_name = pg_uuid(r, "incidentStateId")
                .and_then(|u| state_names.get(&u))
                .and_then(|(name, _)| name.clone());
            events.push(json!({
                "kind": "stateChange",
                "id": pg_str(r, "_id").unwrap_or_default(),
                "at": pg_timestamp(r, "createdAt"),
                "state": st_name,
                "rootCause": pg_str(r, "rootCause"),
            }));
        }
        for r in &feed_rows {
            events.push(json!({
                "kind": "feed",
                "id": pg_str(r, "_id").unwrap_or_default(),
                "at": pg_timestamp(r, "createdAt"),
                "eventType": pg_str(r, "incidentFeedEventType"),
                "markdown": pg_str(r, "feedInfoInMarkdown"),
            }));
        }
        let n = events.len();
        Ok(json_outcome(
            json!({ "incidentId": inc_id.to_string(), "timeline": events, "count": n }),
            n,
        ))
    }

    pub(super) async fn viewer_query_alerts(
        &self,
        service: &PgService,
        props: &InteractionProps,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = u32::try_from(arg_limit(args, 20, 100)).unwrap_or(20);
        let id = arg_uuid(args, "alertId").or_else(|| arg_uuid(args, "id"));
        let search = arg_str(args, "searchText").or_else(|| arg_str(args, "query"));
        let state_filter = arg_str(args, "state");

        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(alert_id) = id {
            query.insert("_id".to_string(), json!(alert_id.to_string()));
        }
        if let Some(text) = search {
            query.insert(
                "_search".to_string(),
                json!({
                    "_type": "MultiSearch",
                    "value": text,
                    "fields": ["title", "description", "rootCause"],
                }),
            );
        }
        if let Some(state_name) = state_filter {
            let state_ids = self
                .resolve_state_ids_by_name("AlertState", state_name)
                .await?;
            if state_ids.is_empty() {
                return Ok(json_outcome(json!({ "alerts": [], "count": 0 }), 0));
            }
            query.insert(
                "currentAlertStateId".to_string(),
                json!({ "_type": "Includes", "value": state_ids }),
            );
        }

        let table = pg_table("Alert")?;
        let select = pg_select_cols(&[
            "_id",
            "title",
            "description",
            "rootCause",
            "createdAt",
            "alertNumberWithPrefix",
            "monitorId",
            "currentAlertStateId",
            "alertSeverityId",
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let found = service
            .find_by(
                table,
                query,
                Some(&select),
                Some(&sort),
                0,
                limit,
                props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_alerts", e))?;

        let state_ids: Vec<Uuid> = found
            .rows
            .iter()
            .filter_map(|r| pg_uuid(r, "currentAlertStateId"))
            .collect();
        let sev_ids: Vec<Uuid> = found
            .rows
            .iter()
            .filter_map(|r| pg_uuid(r, "alertSeverityId"))
            .collect();
        let states = self
            .load_named_map("AlertState", &state_ids, Some("isResolvedState"))
            .await?;
        let sevs = self.load_named_map("AlertSeverity", &sev_ids, None).await?;

        let items: Vec<Value> = found
            .rows
            .iter()
            .map(|r| {
                let st = pg_uuid(r, "currentAlertStateId").and_then(|u| states.get(&u));
                let sv = pg_uuid(r, "alertSeverityId").and_then(|u| sevs.get(&u));
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "alertNumber": pg_str(r, "alertNumberWithPrefix"),
                    "title": pg_str(r, "title"),
                    "description": pg_str(r, "description"),
                    "rootCause": pg_str(r, "rootCause"),
                    "monitorId": pg_str(r, "monitorId"),
                    "state": st.and_then(|(name, _)| name.clone()),
                    "isResolved": st.and_then(|(_, resolved)| *resolved).unwrap_or(false),
                    "severity": sv.and_then(|(name, _)| name.clone()),
                    "createdAt": pg_timestamp(r, "createdAt"),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "alerts": items, "count": n }), n))
    }

    pub(super) async fn viewer_alert_timeline(
        &self,
        service: &PgService,
        props: &InteractionProps,
        alert_id: Uuid,
        limit: i64,
    ) -> Result<ToolExecutionOutcome, String> {
        let alert_table = pg_table("Alert")?;
        let exists = match service
            .find_one_by_id(
                alert_table,
                alert_id,
                Some(&pg_select_cols(&["_id"])),
                props,
            )
            .await
        {
            Ok(row) => row.is_some(),
            Err(err) if is_rbac_refusal(&err) => false,
            Err(err) => return Err(format_db_error("get_alert_timeline", err)),
        };
        if !exists {
            return Ok(ToolExecutionOutcome {
                success: true,
                text: format!("Alert {alert_id} was not found in this project."),
                row_count: Some(0),
                error_message: None,
            });
        }

        let limit_u32 = u32::try_from(limit).unwrap_or(50);
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        query.insert("alertId".to_string(), json!(alert_id.to_string()));
        let sort = pg_sort("createdAt", "ASC");

        let state_rows = match service
            .find_by(
                pg_table("AlertStateTimeline")?,
                query.clone(),
                Some(&pg_select_cols(&[
                    "_id",
                    "createdAt",
                    "alertStateId",
                    "rootCause",
                ])),
                Some(&sort),
                0,
                limit_u32,
                props,
                false,
            )
            .await
        {
            Ok(found) => found.rows,
            Err(err) if is_rbac_refusal(&err) => Vec::new(),
            Err(err) => return Err(format_db_error("get_alert_timeline states", err)),
        };

        let feed_rows = match service
            .find_by(
                pg_table("AlertFeed")?,
                query,
                Some(&pg_select_cols(&[
                    "_id",
                    "createdAt",
                    "alertFeedEventType",
                    "feedInfoInMarkdown",
                ])),
                Some(&sort),
                0,
                limit_u32,
                props,
                false,
            )
            .await
        {
            Ok(found) => found.rows,
            Err(err) if is_rbac_refusal(&err) => Vec::new(),
            Err(err) => return Err(format_db_error("get_alert_timeline feed", err)),
        };

        let state_ids: Vec<Uuid> = state_rows
            .iter()
            .filter_map(|r| pg_uuid(r, "alertStateId"))
            .collect();
        let state_names = self.load_named_map("AlertState", &state_ids, None).await?;

        let mut events = Vec::with_capacity(state_rows.len() + feed_rows.len());
        for r in &state_rows {
            let st_name = pg_uuid(r, "alertStateId")
                .and_then(|u| state_names.get(&u))
                .and_then(|(name, _)| name.clone());
            events.push(json!({
                "kind": "stateChange",
                "id": pg_str(r, "_id").unwrap_or_default(),
                "at": pg_timestamp(r, "createdAt"),
                "state": st_name,
                "rootCause": pg_str(r, "rootCause"),
            }));
        }
        for r in &feed_rows {
            events.push(json!({
                "kind": "feed",
                "id": pg_str(r, "_id").unwrap_or_default(),
                "at": pg_timestamp(r, "createdAt"),
                "eventType": pg_str(r, "alertFeedEventType"),
                "markdown": pg_str(r, "feedInfoInMarkdown"),
            }));
        }
        let n = events.len();
        Ok(json_outcome(
            json!({ "alertId": alert_id.to_string(), "timeline": events, "count": n }),
            n,
        ))
    }

    pub(super) async fn viewer_query_monitors(
        &self,
        service: &PgService,
        props: &InteractionProps,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = u32::try_from(arg_limit(args, 25, 100)).unwrap_or(25);
        let id = arg_uuid(args, "monitorId").or_else(|| arg_uuid(args, "id"));
        let search = arg_str(args, "nameSearch").or_else(|| arg_str(args, "query"));
        let problems_only = args
            .get("problemsOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if let Some(mon_id) = id {
            query.insert("_id".to_string(), json!(mon_id.to_string()));
        }
        if let Some(text) = search {
            query.insert(
                "name".to_string(),
                json!({ "_type": "Search", "value": text }),
            );
        }
        if problems_only {
            let non_op_ids: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "MonitorStatus"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                     AND COALESCE("isOperationalState", TRUE) = FALSE"#,
            )
            .bind(self.caller.project_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("query_monitors status lookup failed: {e}"))?;
            if non_op_ids.is_empty() {
                return Ok(json_outcome(json!({ "monitors": [], "count": 0 }), 0));
            }
            let vals: Vec<Value> = non_op_ids
                .into_iter()
                .map(|u| json!(u.to_string()))
                .collect();
            query.insert(
                "currentMonitorStatusId".to_string(),
                json!({ "_type": "Includes", "value": vals }),
            );
        }

        let table = pg_table("Monitor")?;
        let select = pg_select_cols(&["_id", "name", "monitorType", "currentMonitorStatusId"]);
        let sort = pg_sort("name", "ASC");
        let found = service
            .find_by(
                table,
                query,
                Some(&select),
                Some(&sort),
                0,
                limit,
                props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_monitors", e))?;

        let status_ids: Vec<Uuid> = found
            .rows
            .iter()
            .filter_map(|r| pg_uuid(r, "currentMonitorStatusId"))
            .collect();
        let statuses = self
            .load_named_map("MonitorStatus", &status_ids, Some("isOperationalState"))
            .await?;

        let items: Vec<Value> = found
            .rows
            .iter()
            .map(|r| {
                let st = pg_uuid(r, "currentMonitorStatusId").and_then(|u| statuses.get(&u));
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "name": pg_str(r, "name"),
                    "monitorType": pg_str(r, "monitorType"),
                    "status": st.and_then(|(name, _)| name.clone()),
                    "isOperational": st.and_then(|(_, op)| *op).unwrap_or(true),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "monitors": items, "count": n }), n))
    }

    pub(super) async fn viewer_query_slos(
        &self,
        service: &PgService,
        props: &InteractionProps,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = u32::try_from(arg_limit(args, 25, 100)).unwrap_or(25);
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        let select = pg_select_cols(&[
            "_id",
            "name",
            "description",
            "targetPercentage",
            "sloStatus",
            "currentSliPercentage",
            "errorBudgetRemainingPercentage",
            "currentBurnRate",
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let found = service
            .find_by(
                pg_table("ServiceLevelObjective")?,
                query,
                Some(&select),
                Some(&sort),
                0,
                limit,
                props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_slos", e))?;

        let items: Vec<Value> = found
            .rows
            .iter()
            .map(|r| {
                let status = pg_str(r, "sloStatus");
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "name": pg_str(r, "name"),
                    "description": pg_str(r, "description"),
                    "status": status,
                    "sloStatus": status,
                    "targetPercentage": pg_f64(r, "targetPercentage"),
                    "currentSliPercentage": pg_f64(r, "currentSliPercentage"),
                    "errorBudgetRemainingPercentage": pg_f64(r, "errorBudgetRemainingPercentage"),
                    "currentBurnRate": pg_f64(r, "currentBurnRate"),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "slos": items, "count": n }), n))
    }

    pub(super) async fn viewer_top_exceptions(
        &self,
        service: &PgService,
        props: &InteractionProps,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = u32::try_from(arg_limit(args, 20, 100)).unwrap_or(20);
        let include_resolved = args
            .get("includeResolved")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        if !include_resolved {
            query.insert(
                "isResolved".to_string(),
                json!({ "_type": "EqualToOrNull", "value": false }),
            );
        }
        let select = pg_select_cols(&[
            "_id",
            "exceptionType",
            "message",
            "occuranceCount",
            "firstSeenAt",
            "lastSeenAt",
            "isResolved",
        ]);
        let sort = Map::from_iter([
            ("occuranceCount".to_string(), json!("DESC")),
            ("lastSeenAt".to_string(), json!("DESC")),
        ]);
        let found = service
            .find_by(
                pg_table("TelemetryException")?,
                query,
                Some(&select),
                Some(&sort),
                0,
                limit,
                props,
                false,
            )
            .await
            .map_err(|e| format_db_error("top_exceptions", e))?;

        let items: Vec<Value> = found
            .rows
            .iter()
            .map(|r| {
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "exceptionType": pg_str(r, "exceptionType"),
                    "message": pg_str(r, "message"),
                    "occurrenceCount": pg_i64(r, "occuranceCount"),
                    "isResolved": pg_bool(r, "isResolved"),
                    "lastSeenAt": pg_timestamp(r, "lastSeenAt"),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "exceptions": items, "count": n }), n))
    }

    pub(super) async fn viewer_query_telemetry_resources(
        &self,
        service: &PgService,
        props: &InteractionProps,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = u32::try_from(arg_limit(args, 25, 100)).unwrap_or(25);
        let resource_type = arg_str(args, "resourceType").unwrap_or("");
        let tables: &[(&str, &str)] = &[
            ("Host", "Host"),
            ("KubernetesCluster", "KubernetesCluster"),
            ("DockerHost", "DockerHost"),
            ("PodmanHost", "PodmanHost"),
            ("DockerSwarmCluster", "DockerSwarmCluster"),
            ("ProxmoxCluster", "ProxmoxCluster"),
            ("VMwareVCenter", "VMwareVCenter"),
            ("CephCluster", "CephCluster"),
            ("OpenStackCloud", "OpenStackCloud"),
            ("XcpNgPool", "XcpNgPool"),
            ("DatabaseServer", "DatabaseServer"),
            ("CloudResource", "CloudResource"),
            ("NetworkDevice", "NetworkDevice"),
            ("StorageArray", "StorageArray"),
            ("ServerlessFunction", "ServerlessFunction"),
            ("IoTFleet", "IoTFleet"),
        ];
        let select = pg_select_cols(&["_id", "name"]);
        let sort = pg_sort("createdAt", "DESC");
        let mut results = Vec::new();
        for &(kind, table_name) in tables {
            if !resource_type.is_empty() && !kind.eq_ignore_ascii_case(resource_type) {
                continue;
            }
            let table = ou_db_pg::find_table(table_name)
                .ok_or_else(|| format!("Unknown PostgreSQL table '{table_name}'."))?;
            let mut query = Map::new();
            query.insert(
                "projectId".to_string(),
                json!(self.caller.project_id.to_string()),
            );
            match service
                .find_by(
                    table,
                    query,
                    Some(&select),
                    Some(&sort),
                    0,
                    limit,
                    props,
                    false,
                )
                .await
            {
                Ok(found) => {
                    for r in &found.rows {
                        results.push(json!({
                            "resourceType": kind,
                            "id": pg_str(r, "_id").unwrap_or_default(),
                            "name": pg_str(r, "name"),
                        }));
                    }
                }
                Err(err) if is_rbac_refusal(&err) && resource_type.is_empty() => continue,
                Err(err) => return Err(format_db_error(table_name, err)),
            }
        }
        let n = results.len();
        Ok(json_outcome(json!({ "resources": results, "count": n }), n))
    }

    pub(super) async fn viewer_query_ai_insights(
        &self,
        service: &PgService,
        props: &InteractionProps,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = u32::try_from(arg_limit(args, 20, 100)).unwrap_or(20);
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        let select = pg_select_cols(&[
            "_id",
            "title",
            "insightType",
            "status",
            "severity",
            "triageSummaryMarkdown",
            "detailMarkdown",
            "createdAt",
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let found = service
            .find_by(
                pg_table("AIInsight")?,
                query,
                Some(&select),
                Some(&sort),
                0,
                limit,
                props,
                false,
            )
            .await
            .map_err(|e| format_db_error("query_ai_insights", e))?;
        let items: Vec<Value> = found
            .rows
            .iter()
            .map(|r| {
                let triage_summary = pg_str(r, "triageSummaryMarkdown");
                json!({
                    "id": pg_str(r, "_id").unwrap_or_default(),
                    "title": pg_str(r, "title"),
                    "insightType": pg_str(r, "insightType"),
                    "status": pg_str(r, "status"),
                    "severity": pg_str(r, "severity"),
                    "summary": triage_summary,
                    "triageSummaryMarkdown": triage_summary,
                    "detailMarkdown": pg_str(r, "detailMarkdown"),
                    "createdAt": pg_timestamp(r, "createdAt"),
                })
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "insights": items, "count": n }), n))
    }

    pub(super) async fn viewer_get_ai_investigation(
        &self,
        service: &PgService,
        props: &InteractionProps,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let inv_id = arg_uuid(args, "investigationId").or_else(|| arg_uuid(args, "id"));
        let inc_id = arg_uuid(args, "incidentId");
        let alert_id = arg_uuid(args, "alertId");

        // Enforce subject incident/alert readability up front so private records never leak.
        if let Some(iid) = inc_id {
            let readable = match service
                .find_one_by_id(
                    pg_table("Incident")?,
                    iid,
                    Some(&pg_select_cols(&["_id"])),
                    props,
                )
                .await
            {
                Ok(row) => row.is_some(),
                Err(err) if is_rbac_refusal(&err) => false,
                Err(err) => return Err(format_db_error("get_ai_investigation incident", err)),
            };
            if !readable {
                return Ok(json_outcome(json!({ "investigation": null }), 0));
            }
        }
        if let Some(aid) = alert_id {
            let readable = match service
                .find_one_by_id(
                    pg_table("Alert")?,
                    aid,
                    Some(&pg_select_cols(&["_id"])),
                    props,
                )
                .await
            {
                Ok(row) => row.is_some(),
                Err(err) if is_rbac_refusal(&err) => false,
                Err(err) => return Err(format_db_error("get_ai_investigation alert", err)),
            };
            if !readable {
                return Ok(json_outcome(json!({ "investigation": null }), 0));
            }
        }

        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        query.insert("runType".to_string(), json!("Investigation"));
        if let Some(id) = inv_id {
            query.insert("_id".to_string(), json!(id.to_string()));
        }
        if let Some(iid) = inc_id {
            query.insert("triggeredByIncidentId".to_string(), json!(iid.to_string()));
        }
        if let Some(aid) = alert_id {
            query.insert("triggeredByAlertId".to_string(), json!(aid.to_string()));
        }
        let select = pg_select_cols(&[
            "_id",
            "status",
            "analysisTldr",
            "errorMessage",
            "humanVerdict",
            "startedAt",
            "completedAt",
            "createdAt",
            "triggeredByIncidentId",
            "triggeredByAlertId",
        ]);
        let sort = pg_sort("createdAt", "DESC");
        let found = service
            .find_by(
                pg_table("AIRun")?,
                query,
                Some(&select),
                Some(&sort),
                0,
                20,
                props,
                false,
            )
            .await
            .map_err(|e| format_db_error("get_ai_investigation", e))?;

        let mut chosen: Option<&PgRow> = None;
        for row in &found.rows {
            if let Some(tid) = pg_uuid(row, "triggeredByIncidentId") {
                let ok = match service
                    .find_one_by_id(
                        pg_table("Incident")?,
                        tid,
                        Some(&pg_select_cols(&["_id"])),
                        props,
                    )
                    .await
                {
                    Ok(found_inc) => found_inc.is_some(),
                    Err(err) if is_rbac_refusal(&err) => false,
                    Err(err) => return Err(format_db_error("get_ai_investigation incident", err)),
                };
                if !ok {
                    continue;
                }
            }
            if let Some(aid) = pg_uuid(row, "triggeredByAlertId") {
                let ok = match service
                    .find_one_by_id(
                        pg_table("Alert")?,
                        aid,
                        Some(&pg_select_cols(&["_id"])),
                        props,
                    )
                    .await
                {
                    Ok(found_alert) => found_alert.is_some(),
                    Err(err) if is_rbac_refusal(&err) => false,
                    Err(err) => return Err(format_db_error("get_ai_investigation alert", err)),
                };
                if !ok {
                    continue;
                }
            }
            chosen = Some(row);
            break;
        }

        let Some(r) = chosen else {
            return Ok(json_outcome(json!({ "investigation": null }), 0));
        };
        let run_id = pg_uuid(r, "_id").ok_or_else(|| "AIRun row missing _id.".to_string())?;
        let mut ev_query = Map::new();
        ev_query.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        ev_query.insert("aiRunId".to_string(), json!(run_id.to_string()));
        let ev_sort = Map::from_iter([
            ("sequence".to_string(), json!("ASC")),
            ("createdAt".to_string(), json!("ASC")),
        ]);
        let ev_rows = service
            .find_by(
                pg_table("AIRunEvent")?,
                ev_query,
                Some(&pg_select_cols(&[
                    "eventType",
                    "toolName",
                    "resultSummary",
                    "createdAt",
                ])),
                Some(&ev_sort),
                0,
                50,
                props,
                false,
            )
            .await
            .map_err(|e| format_db_error("get_ai_investigation events", e))?
            .rows;
        let ev_json: Vec<Value> = ev_rows
            .iter()
            .map(|e| {
                json!({
                    "eventType": pg_str(e, "eventType"),
                    "toolName": pg_str(e, "toolName"),
                    "resultSummary": pg_plain(e, "resultSummary").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        Ok(json_outcome(
            json!({
                "investigation": {
                    "id": run_id.to_string(),
                    "status": pg_str(r, "status"),
                    "analysisTldr": pg_str(r, "analysisTldr"),
                    "errorMessage": pg_str(r, "errorMessage"),
                    "humanVerdict": pg_str(r, "humanVerdict"),
                    "events": ev_json,
                }
            }),
            1,
        ))
    }

    pub(super) async fn viewer_simple_table_query(
        &self,
        service: &PgService,
        props: &InteractionProps,
        table_name: &str,
        columns: &[&str],
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = u32::try_from(arg_limit(args, 25, 100)).unwrap_or(25);
        let table = ou_db_pg::find_table(table_name)
            .ok_or_else(|| format!("Unknown PostgreSQL table '{table_name}'."))?;
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        let select = pg_select_cols(columns);
        let sort = pg_sort("createdAt", "DESC");
        let found = service
            .find_by(
                table,
                query,
                Some(&select),
                Some(&sort),
                0,
                limit,
                props,
                false,
            )
            .await
            .map_err(|e| format_db_error(table_name, e))?;

        let items: Vec<Value> = found
            .rows
            .iter()
            .map(|r| {
                let mut obj = Map::new();
                for &c in columns {
                    let val = pg_str(r, c);
                    let key = if c == "_id" { "id" } else { c };
                    obj.insert(
                        key.to_string(),
                        val.map(Value::String).unwrap_or(Value::Null),
                    );
                }
                Value::Object(obj)
            })
            .collect();
        let n = items.len();
        Ok(json_outcome(json!({ "rows": items, "count": n }), n))
    }

    pub(super) async fn viewer_query_probes(
        &self,
        service: &PgService,
        props: &InteractionProps,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let limit = arg_limit(args, 25, 100);
        let limit_u32 = u32::try_from(limit).unwrap_or(25);
        let include_global = args
            .get("includeGlobalProbes")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        // `Probe.isGlobalProbe` is an internal column not readable through the API;
        // project-scoped probes always have `isGlobalProbe: false`. Try with `probeVersion`
        // first (probe readers), then fall back to the picker columns without `probeVersion`
        // (matching Node's `PROBE_READER_SELECT` / `PROBE_PICKER_SELECT`).
        let reader_select = pg_select_cols(&["_id", "name", "connectionStatus", "probeVersion"]);
        let picker_select = pg_select_cols(&["_id", "name", "connectionStatus"]);
        let sort = pg_sort("name", "ASC");
        let probe_table = pg_table("Probe")?;
        let found = match service
            .find_by(
                probe_table,
                query.clone(),
                Some(&reader_select),
                Some(&sort),
                0,
                limit_u32,
                props,
                false,
            )
            .await
        {
            Ok(res) => res,
            Err(err) if is_rbac_refusal(&err) => service
                .find_by(
                    probe_table,
                    query,
                    Some(&picker_select),
                    Some(&sort),
                    0,
                    limit_u32,
                    props,
                    false,
                )
                .await
                .map_err(|e| format_db_error("query_probes", e))?,
            Err(err) => return Err(format_db_error("query_probes", err)),
        };

        let mut seen = HashSet::new();
        let mut items: Vec<(String, Value)> = Vec::new();
        for r in &found.rows {
            let id = pg_str(r, "_id").unwrap_or_default();
            if seen.insert(id.clone()) {
                let name = pg_str(r, "name");
                let sort_key = name.clone().unwrap_or_default();
                items.push((
                    sort_key,
                    json!({
                        "id": id,
                        "name": name,
                        "connectionStatus": pg_str(r, "connectionStatus"),
                        "probeVersion": pg_str(r, "probeVersion"),
                        "isGlobalProbe": false,
                    }),
                ));
            }
        }

        if include_global {
            let global_rows = sqlx::query(
                r#"SELECT "_id", "name", "connectionStatus", "probeVersion", "isGlobalProbe"
                   FROM "Probe"
                   WHERE "deletedAt" IS NULL AND "isGlobalProbe" = TRUE
                   ORDER BY "name" ASC
                   LIMIT $1"#,
            )
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("query_probes global lookup failed: {e}"))?;
            for r in &global_rows {
                let id = r
                    .try_get::<Uuid, _>("_id")
                    .map(|u| u.to_string())
                    .unwrap_or_default();
                if seen.insert(id.clone()) {
                    let name = r.try_get::<Option<String>, _>("name").ok().flatten();
                    let sort_key = name.clone().unwrap_or_default();
                    items.push((
                        sort_key,
                        json!({
                            "id": id,
                            "name": name,
                            "connectionStatus": r.try_get::<Option<String>, _>("connectionStatus").ok().flatten(),
                            "probeVersion": r.try_get::<Option<String>, _>("probeVersion").ok().flatten(),
                            "isGlobalProbe": r.try_get::<Option<bool>, _>("isGlobalProbe").ok().flatten(),
                        }),
                    ));
                }
            }
        }

        items.sort_by(|a, b| a.0.cmp(&b.0));
        items.truncate(usize::try_from(limit).unwrap_or(25));
        let probes: Vec<Value> = items.into_iter().map(|(_, v)| v).collect();
        let n = probes.len();
        Ok(json_outcome(json!({ "probes": probes, "count": n }), n))
    }

    pub(super) async fn viewer_recent_monitor_transitions(
        &self,
        service: &PgService,
        props: &InteractionProps,
        limit: i64,
    ) -> Result<Vec<Value>, String> {
        let limit_u32 = u32::try_from(limit).unwrap_or(20);
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            json!(self.caller.project_id.to_string()),
        );
        let select = pg_select_cols(&["monitorId", "monitorStatusId", "startsAt"]);
        let sort = pg_sort("createdAt", "DESC");
        let found = service
            .find_by(
                pg_table("MonitorStatusTimeline")?,
                query,
                Some(&select),
                Some(&sort),
                0,
                limit_u32,
                props,
                false,
            )
            .await
            .map_err(|e| format_db_error("recent_changes monitor transitions", e))?;

        let mon_ids: Vec<Uuid> = found
            .rows
            .iter()
            .filter_map(|r| pg_uuid(r, "monitorId"))
            .collect();
        let status_ids: Vec<Uuid> = found
            .rows
            .iter()
            .filter_map(|r| pg_uuid(r, "monitorStatusId"))
            .collect();
        let mons = self.load_named_map("Monitor", &mon_ids, None).await?;
        let statuses = self
            .load_named_map("MonitorStatus", &status_ids, None)
            .await?;

        Ok(found
            .rows
            .iter()
            .map(|r| {
                let mon_name = pg_uuid(r, "monitorId")
                    .and_then(|u| mons.get(&u))
                    .and_then(|(name, _)| name.clone());
                let st_name = pg_uuid(r, "monitorStatusId")
                    .and_then(|u| statuses.get(&u))
                    .and_then(|(name, _)| name.clone());
                json!({
                    "monitorId": pg_str(r, "monitorId").unwrap_or_default(),
                    "monitor": mon_name,
                    "status": st_name,
                    "startsAt": pg_timestamp(r, "startsAt"),
                })
            })
            .collect())
    }
}
