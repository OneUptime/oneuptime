//! Target record facts, state-timeline changes, answer formatting, status-page deep links,
//! and state-change follower notifications for public form follow-ups
//! (`Common/Server/Utils/Form/FormFollowUpRecords.ts` & `FormFollowUp.ts`).

use super::{
    build_form_follow_up_url, form_available_on_plan, send_form_follow_up_email, status_page_url,
};
use crate::pg_forms_security::canonical_follow_up_type;
use crate::pg_store::{failed, id_of};
use crate::state::{FormRecord, PlatformDomainState};
use crate::PlatformError;
use chrono::{DateTime, Utc};
use ou_crypto::read_stored_value;
use ou_db_pg::server_products::ProductKey;
use ou_notifications::email_color;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Exact refusal returned when a visitor tries to reply after the target record was deleted
/// (`FORM_FOLLOW_UP_RECORD_GONE_MESSAGE`).
pub const FORM_FOLLOW_UP_RECORD_GONE_MESSAGE: &str =
    "This request was closed, so it cannot take new messages.";

/// Maximum number of state moves shown in a public follow-up conversation
/// (`FORM_FOLLOW_UP_STATE_CHANGE_LIMIT`).
pub(super) const FORM_FOLLOW_UP_STATE_CHANGE_LIMIT: i64 = 100;

/// Maximum number of followers fetched per submission (`FORM_FOLLOW_UP_MAX_PEOPLE + 1`).
const FOLLOWER_FETCH_LIMIT: i64 = 21;

/// State of the record a form submission created (`PublicFormRequestState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PublicFormRequestState {
    pub(super) name: String,
    pub(super) list: &'static str,
    pub(super) color: Option<String>,
    pub(super) is_closed: bool,
}

impl PublicFormRequestState {
    pub(super) fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("name".to_string(), Value::String(self.name.clone()));
        obj.insert("list".to_string(), Value::String(self.list.to_string()));
        if let Some(ref color) = self.color {
            obj.insert("color".to_string(), Value::String(color.clone()));
        }
        obj.insert("isClosed".to_string(), Value::Bool(self.is_closed));
        Value::Object(obj)
    }
}

/// Record facts shown to followers (`FormFollowUpRecordFacts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FormFollowUpRecordFacts {
    pub(super) state: Option<PublicFormRequestState>,
    pub(super) reference: Option<String>,
}

/// One state transition in the record's timeline (`PublicFormRequestStateChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PublicFormRequestStateChange {
    pub(super) id: String,
    pub(super) changed_at: String,
    pub(super) name: String,
    pub(super) list: &'static str,
    pub(super) color: Option<String>,
}

impl PublicFormRequestStateChange {
    pub(super) fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("id".to_string(), Value::String(self.id.clone()));
        obj.insert(
            "changedAt".to_string(),
            Value::String(self.changed_at.clone()),
        );
        obj.insert("name".to_string(), Value::String(self.name.clone()));
        obj.insert("list".to_string(), Value::String(self.list.to_string()));
        if let Some(ref color) = self.color {
            obj.insert("color".to_string(), Value::String(color.clone()));
        }
        Value::Object(obj)
    }
}

/// Input to [`notify_form_followers_of_state_change`], invoked when an Incident, Alert, or
/// ScheduledMaintenance moves into a new state (`FormFollowUp.tellOfStateChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFollowUpStateChangeInput {
    /// Owning project UUID.
    pub project_id: String,
    /// Record kind: `"Incident"`, `"Alert"`, or `"ScheduledMaintenance"`.
    pub record_type: String,
    /// Target record UUID (`incidentId`, `alertId`, or `scheduledMaintenanceId`).
    pub record_id: String,
    /// New state UUID (`incidentStateId`, `alertStateId`, or `scheduledMaintenanceStateId`).
    pub state_id: String,
}

fn sanitize_hex_color(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.len() == 7
        && trimmed.starts_with('#')
        && trimmed[1..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

fn format_record_reference(with_prefix: Option<String>, number: Option<i64>) -> Option<String> {
    if let Some(prefixed) = with_prefix
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return Some(prefixed);
    }
    number.map(|n| format!("#{n}"))
}

async fn is_incident_state_closed(
    pool: &PgPool,
    project_id: Uuid,
    state_order: Option<i32>,
    is_resolved: bool,
) -> bool {
    if is_resolved {
        return true;
    }
    let Some(order) = state_order else {
        return false;
    };
    let min_resolved: Option<i32> = sqlx::query_scalar(
        r#"SELECT MIN("order")::int4
           FROM "IncidentState"
           WHERE "projectId" = $1
             AND "isResolvedState" = TRUE
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .ok()
    .flatten();
    min_resolved.is_some_and(|min| order >= min)
}

async fn is_alert_state_closed(
    pool: &PgPool,
    project_id: Uuid,
    state_order: Option<i32>,
    is_resolved: bool,
) -> bool {
    if is_resolved {
        return true;
    }
    let Some(order) = state_order else {
        return false;
    };
    let min_resolved: Option<i32> = sqlx::query_scalar(
        r#"SELECT MIN("order")::int4
           FROM "AlertState"
           WHERE "projectId" = $1
             AND "isResolvedState" = TRUE
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .ok()
    .flatten();
    min_resolved.is_some_and(|min| order >= min)
}

async fn is_maintenance_state_closed(
    pool: &PgPool,
    project_id: Uuid,
    state_order: Option<i32>,
    is_ended: bool,
    is_resolved: bool,
) -> bool {
    if is_ended || is_resolved {
        return true;
    }
    let Some(order) = state_order else {
        return false;
    };
    let min_ended: Option<i32> = sqlx::query_scalar(
        r#"SELECT MIN("order")::int4
           FROM "ScheduledMaintenanceState"
           WHERE "projectId" = $1
             AND ("isEndedState" = TRUE OR "isResolvedState" = TRUE)
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .ok()
    .flatten();
    min_ended.is_some_and(|min| order >= min)
}

/// Reads the target record's current state and display reference (`FormFollowUp.readFacts`).
/// Returns `None` when the target record does not exist or has been deleted.
pub(super) async fn read_record_facts(
    pool: Option<&PgPool>,
    record_type: &str,
    record_id: &str,
) -> Option<FormFollowUpRecordFacts> {
    let pool = pool?;
    let target_uuid = id_of(record_id)?;
    match canonical_follow_up_type(record_type).as_str() {
        "Incident" => {
            let row = sqlx::query(
                r#"SELECT i."projectId", i."incidentNumber", i."incidentNumberWithPrefix",
                          s."name" AS "stateName", s."color" AS "stateColor",
                          s."order"::int4 AS "stateOrder", s."isResolvedState" AS "isResolved"
                   FROM "Incident" i
                   LEFT JOIN "IncidentState" s
                     ON s."_id" = i."currentIncidentStateId" AND s."deletedAt" IS NULL
                   WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#,
            )
            .bind(target_uuid)
            .fetch_optional(pool)
            .await
            .ok()??;
            let project_id: Uuid = row.try_get("projectId").ok()?;
            let number = row
                .try_get::<Option<i32>, _>("incidentNumber")
                .ok()
                .flatten()
                .map(i64::from);
            let with_prefix = row
                .try_get::<Option<String>, _>("incidentNumberWithPrefix")
                .ok()
                .flatten();
            let state_name = row
                .try_get::<Option<String>, _>("stateName")
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let state_color = row
                .try_get::<Option<String>, _>("stateColor")
                .ok()
                .flatten();
            let state_order = row.try_get::<Option<i32>, _>("stateOrder").ok().flatten();
            let is_resolved = row
                .try_get::<Option<bool>, _>("isResolved")
                .ok()
                .flatten()
                .unwrap_or(false);
            let state = match state_name {
                Some(name) => Some(PublicFormRequestState {
                    name,
                    list: "IncidentState",
                    color: sanitize_hex_color(state_color.as_deref()),
                    is_closed: is_incident_state_closed(pool, project_id, state_order, is_resolved)
                        .await,
                }),
                None => None,
            };
            Some(FormFollowUpRecordFacts {
                state,
                reference: format_record_reference(with_prefix, number),
            })
        }
        "Alert" => {
            let row = sqlx::query(
                r#"SELECT a."projectId", a."alertNumber", a."alertNumberWithPrefix",
                          s."name" AS "stateName", s."color" AS "stateColor",
                          s."order"::int4 AS "stateOrder", s."isResolvedState" AS "isResolved"
                   FROM "Alert" a
                   LEFT JOIN "AlertState" s
                     ON s."_id" = a."currentAlertStateId" AND s."deletedAt" IS NULL
                   WHERE a."_id" = $1 AND a."deletedAt" IS NULL"#,
            )
            .bind(target_uuid)
            .fetch_optional(pool)
            .await
            .ok()??;
            let project_id: Uuid = row.try_get("projectId").ok()?;
            let number = row
                .try_get::<Option<i32>, _>("alertNumber")
                .ok()
                .flatten()
                .map(i64::from);
            let with_prefix = row
                .try_get::<Option<String>, _>("alertNumberWithPrefix")
                .ok()
                .flatten();
            let state_name = row
                .try_get::<Option<String>, _>("stateName")
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let state_color = row
                .try_get::<Option<String>, _>("stateColor")
                .ok()
                .flatten();
            let state_order = row.try_get::<Option<i32>, _>("stateOrder").ok().flatten();
            let is_resolved = row
                .try_get::<Option<bool>, _>("isResolved")
                .ok()
                .flatten()
                .unwrap_or(false);
            let state = match state_name {
                Some(name) => Some(PublicFormRequestState {
                    name,
                    list: "AlertState",
                    color: sanitize_hex_color(state_color.as_deref()),
                    is_closed: is_alert_state_closed(pool, project_id, state_order, is_resolved)
                        .await,
                }),
                None => None,
            };
            Some(FormFollowUpRecordFacts {
                state,
                reference: format_record_reference(with_prefix, number),
            })
        }
        "ScheduledMaintenance" => {
            let row = sqlx::query(
                r#"SELECT sm."projectId", sm."scheduledMaintenanceNumber",
                          sm."scheduledMaintenanceNumberWithPrefix",
                          s."name" AS "stateName", s."color" AS "stateColor",
                          s."order"::int4 AS "stateOrder", s."isEndedState" AS "isEnded",
                          s."isResolvedState" AS "isResolved"
                   FROM "ScheduledMaintenance" sm
                   LEFT JOIN "ScheduledMaintenanceState" s
                     ON s."_id" = sm."currentScheduledMaintenanceStateId" AND s."deletedAt" IS NULL
                   WHERE sm."_id" = $1 AND sm."deletedAt" IS NULL"#,
            )
            .bind(target_uuid)
            .fetch_optional(pool)
            .await
            .ok()??;
            let project_id: Uuid = row.try_get("projectId").ok()?;
            let number = row
                .try_get::<Option<i32>, _>("scheduledMaintenanceNumber")
                .ok()
                .flatten()
                .map(i64::from);
            let with_prefix = row
                .try_get::<Option<String>, _>("scheduledMaintenanceNumberWithPrefix")
                .ok()
                .flatten();
            let state_name = row
                .try_get::<Option<String>, _>("stateName")
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let state_color = row
                .try_get::<Option<String>, _>("stateColor")
                .ok()
                .flatten();
            let state_order = row.try_get::<Option<i32>, _>("stateOrder").ok().flatten();
            let is_ended = row
                .try_get::<Option<bool>, _>("isEnded")
                .ok()
                .flatten()
                .unwrap_or(false);
            let is_resolved = row
                .try_get::<Option<bool>, _>("isResolved")
                .ok()
                .flatten()
                .unwrap_or(false);
            let state = match state_name {
                Some(name) => Some(PublicFormRequestState {
                    name,
                    list: "ScheduledMaintenanceState",
                    color: sanitize_hex_color(state_color.as_deref()),
                    is_closed: is_maintenance_state_closed(
                        pool,
                        project_id,
                        state_order,
                        is_ended,
                        is_resolved,
                    )
                    .await,
                }),
                None => None,
            };
            Some(FormFollowUpRecordFacts {
                state,
                reference: format_record_reference(with_prefix, number),
            })
        }
        _ => None,
    }
}

/// Reads a single project state by ID for state-change notifications (`FormFollowUpRecordKind.readState`).
pub(super) async fn read_record_state_by_id(
    pool: &PgPool,
    record_type: &str,
    project_id: Uuid,
    state_id: Uuid,
) -> Option<PublicFormRequestState> {
    match canonical_follow_up_type(record_type).as_str() {
        "Incident" => {
            let row = sqlx::query(
                r#"SELECT "name", "color", "order"::int4 AS "order", "isResolvedState"
                   FROM "IncidentState"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(state_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()??;
            let name = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()?
                .trim()
                .to_string();
            if name.is_empty() {
                return None;
            }
            let color = row.try_get::<Option<String>, _>("color").ok().flatten();
            let order = row.try_get::<Option<i32>, _>("order").ok().flatten();
            let is_resolved = row
                .try_get::<Option<bool>, _>("isResolvedState")
                .ok()
                .flatten()
                .unwrap_or(false);
            Some(PublicFormRequestState {
                name,
                list: "IncidentState",
                color: sanitize_hex_color(color.as_deref()),
                is_closed: is_incident_state_closed(pool, project_id, order, is_resolved).await,
            })
        }
        "Alert" => {
            let row = sqlx::query(
                r#"SELECT "name", "color", "order"::int4 AS "order", "isResolvedState"
                   FROM "AlertState"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(state_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()??;
            let name = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()?
                .trim()
                .to_string();
            if name.is_empty() {
                return None;
            }
            let color = row.try_get::<Option<String>, _>("color").ok().flatten();
            let order = row.try_get::<Option<i32>, _>("order").ok().flatten();
            let is_resolved = row
                .try_get::<Option<bool>, _>("isResolvedState")
                .ok()
                .flatten()
                .unwrap_or(false);
            Some(PublicFormRequestState {
                name,
                list: "AlertState",
                color: sanitize_hex_color(color.as_deref()),
                is_closed: is_alert_state_closed(pool, project_id, order, is_resolved).await,
            })
        }
        "ScheduledMaintenance" => {
            let row = sqlx::query(
                r#"SELECT "name", "color", "order"::int4 AS "order", "isEndedState", "isResolvedState"
                   FROM "ScheduledMaintenanceState"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(state_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .ok()??;
            let name = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()?
                .trim()
                .to_string();
            if name.is_empty() {
                return None;
            }
            let color = row.try_get::<Option<String>, _>("color").ok().flatten();
            let order = row.try_get::<Option<i32>, _>("order").ok().flatten();
            let is_ended = row
                .try_get::<Option<bool>, _>("isEndedState")
                .ok()
                .flatten()
                .unwrap_or(false);
            let is_resolved = row
                .try_get::<Option<bool>, _>("isResolvedState")
                .ok()
                .flatten()
                .unwrap_or(false);
            Some(PublicFormRequestState {
                name,
                list: "ScheduledMaintenanceState",
                color: sanitize_hex_color(color.as_deref()),
                is_closed: is_maintenance_state_closed(
                    pool,
                    project_id,
                    order,
                    is_ended,
                    is_resolved,
                )
                .await,
            })
        }
        _ => None,
    }
}

/// Reads the record's state transitions after creation, oldest first (`readStateChanges`).
pub(super) async fn read_record_state_changes(
    pool: Option<&PgPool>,
    record_type: &str,
    record_id: &str,
) -> Vec<PublicFormRequestStateChange> {
    let Some(pool) = pool else {
        return Vec::new();
    };
    let Some(target_uuid) = id_of(record_id) else {
        return Vec::new();
    };
    let (sql, list) = match canonical_follow_up_type(record_type).as_str() {
        "Incident" => (
            r#"SELECT t."_id", t."startsAt", s."name", s."color"
               FROM "IncidentStateTimeline" t
               LEFT JOIN "IncidentState" s
                 ON s."_id" = t."incidentStateId" AND s."deletedAt" IS NULL
               WHERE t."incidentId" = $1 AND t."deletedAt" IS NULL
               ORDER BY t."startsAt" DESC, t."_id" DESC
               LIMIT $2"#,
            "IncidentState",
        ),
        "Alert" => (
            r#"SELECT t."_id", t."startsAt", s."name", s."color"
               FROM "AlertStateTimeline" t
               LEFT JOIN "AlertState" s
                 ON s."_id" = t."alertStateId" AND s."deletedAt" IS NULL
               WHERE t."alertId" = $1 AND t."deletedAt" IS NULL
               ORDER BY t."startsAt" DESC, t."_id" DESC
               LIMIT $2"#,
            "AlertState",
        ),
        "ScheduledMaintenance" => (
            r#"SELECT t."_id", t."startsAt", s."name", s."color"
               FROM "ScheduledMaintenanceStateTimeline" t
               LEFT JOIN "ScheduledMaintenanceState" s
                 ON s."_id" = t."scheduledMaintenanceStateId" AND s."deletedAt" IS NULL
               WHERE t."scheduledMaintenanceId" = $1 AND t."deletedAt" IS NULL
               ORDER BY t."startsAt" DESC, t."_id" DESC
               LIMIT $2"#,
            "ScheduledMaintenanceState",
        ),
        _ => return Vec::new(),
    };

    let Ok(rows) = sqlx::query(sql)
        .bind(target_uuid)
        .bind(FORM_FOLLOW_UP_STATE_CHANGE_LIMIT + 1)
        .fetch_all(pool)
        .await
    else {
        return Vec::new();
    };

    // Reverse newest-first rows to oldest-first and drop the oldest row (the creation state,
    // or the 101st row past the limit), matching Node's `toStateChanges`.
    rows.into_iter()
        .rev()
        .skip(1)
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let starts_at: DateTime<Utc> = row.try_get("startsAt").ok()?;
            let name = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()?
                .trim()
                .to_string();
            if name.is_empty() {
                return None;
            }
            let color = row.try_get::<Option<String>, _>("color").ok().flatten();
            Some(PublicFormRequestStateChange {
                id: id.to_string(),
                changed_at: starts_at.to_rfc3339(),
                name,
                list,
                color: sanitize_hex_color(color.as_deref()),
            })
        })
        .collect()
}

fn extract_file_names(value: &Value) -> Vec<String> {
    let mut names = Vec::new();
    match value {
        Value::Array(items) => {
            for item in items {
                if let Some(obj) = item.as_object() {
                    let has_file_shape = obj.contains_key("fileId") || obj.contains_key("fileType");
                    if has_file_shape {
                        if let Some(name) = obj
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            names.push(name.to_string());
                        }
                    }
                }
            }
        }
        Value::Object(obj) if obj.contains_key("fileId") || obj.contains_key("fileType") => {
            if let Some(name) = obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                names.push(name.to_string());
            }
        }
        _ => {}
    }
    names
}

fn format_answer_value(value: Option<&Value>, display_value: Option<&str>) -> String {
    if let Some(val) = value {
        let file_names = extract_file_names(val);
        if !file_names.is_empty() {
            return file_names.join(", ");
        }
    }
    if let Some(display) = display_value {
        return display.to_string();
    }
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "Yes".to_string()
            } else {
                "No".to_string()
            }
        }
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| match v {
                Value::String(s) => Some(s.trim().to_string()),
                Value::Number(n) => Some(n.to_string()),
                Value::Bool(b) => Some(b.to_string()),
                _ => None,
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Some(Value::Object(_)) => String::new(),
    }
}

/// Formats stored `FormSubmission.answers` into Node's `Array<{ label, value }>` wire shape.
pub(super) fn format_follow_up_answers(raw: &Value) -> Vec<Value> {
    match raw {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                let obj = item.as_object()?;
                let label = obj
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                let display_value = obj.get("displayValue").and_then(Value::as_str);
                let value = format_answer_value(obj.get("value"), display_value);
                Some(json!({ "label": label, "value": value }))
            })
            .collect(),
        Value::Object(map) => map
            .iter()
            .filter_map(|(k, v)| {
                let label = k.trim();
                if label.is_empty() {
                    return None;
                }
                let value = format_answer_value(Some(v), None);
                Some(json!({ "label": label, "value": value }))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Computes the public request title matching Node's `FormFollowUp.getRequestTitle`:
/// `submission.title`, else the first answer's text (truncated to 200 chars), else `form.name`,
/// else `"Your request"`.
pub(super) fn get_request_title(
    form: &FormRecord,
    submission_title: Option<&str>,
    raw_answers: &Value,
) -> String {
    if let Some(title) = submission_title.map(str::trim).filter(|s| !s.is_empty()) {
        return title.to_string();
    }
    let formatted = format_follow_up_answers(raw_answers);
    if let Some(first_val) = formatted
        .first()
        .and_then(|a| a.get("value"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if first_val.chars().count() > 200 {
            let prefix: String = first_val.chars().take(199).collect();
            return format!("{prefix}…");
        }
        return first_val.to_string();
    }
    let form_name = form.title.trim();
    if !form_name.is_empty() {
        return form_name.to_string();
    }
    "Your request".to_string()
}

/// Formats `"{reference}: {title}"` (or whichever is non-empty, fallback `"Your request"`),
/// matching Node's `FormFollowUp.getTitleText`.
pub(super) fn format_title_with_reference(title: &str, reference: Option<&str>) -> String {
    let t = title.trim();
    let r = reference.map(str::trim).unwrap_or("");
    match (!t.is_empty(), !r.is_empty()) {
        (true, true) => format!("{r}: {t}"),
        (true, false) => t.to_string(),
        (false, true) => r.to_string(),
        (false, false) => "Your request".to_string(),
    }
}

/// Resolves the follow-up URL and `isSignInRequired` flag (`FormFollowUp.getLinkWithContext`).
/// When `status_page_id` refers to a live, non-archived status page that still attaches `form`,
/// returns `{statusPageUrl}/requests?formId={form.id}&{request|followUp}=...`.
pub(super) async fn resolve_form_follow_up_link(
    state: &PlatformDomainState,
    form: &FormRecord,
    submission_id: &str,
    follower_id: &str,
    access_token: &str,
    status_page_id: Option<&str>,
) -> (String, bool) {
    if let Some(sp_id) = status_page_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(Some(page)) = state.store.find_status_page(sp_id).await {
            let is_still_attached = !page.is_archived
                && page
                    .embedded_form_ids
                    .iter()
                    .any(|attached| attached.eq_ignore_ascii_case(&form.id));
            if is_still_attached {
                let domains = state
                    .store
                    .find_status_page_domains(&page.id)
                    .await
                    .unwrap_or_default();
                let base_url = status_page_url(&state.config, &page.id, &domains);
                let is_master_password_only = !page.is_public && page.master_password.is_some();
                let uses_individual_sign_in =
                    form.require_sign_in || (!page.is_public && !is_master_password_only);
                let url = build_form_follow_up_url(
                    &state.config,
                    form,
                    submission_id,
                    follower_id,
                    access_token,
                    Some((&base_url, uses_individual_sign_in)),
                );
                return (url, uses_individual_sign_in);
            }
        }
    }
    let url = build_form_follow_up_url(
        &state.config,
        form,
        submission_id,
        follower_id,
        access_token,
        None,
    );
    (url, form.require_sign_in)
}

/// Emails everyone following a form submission when its target Incident, Alert, or
/// ScheduledMaintenance moves into a new state (`FormFollowUp.tellOfStateChange`).
///
/// Designed to be invoked from state-timeline `on_create` hooks (or in a background task)
/// once a record transitions to a non-initial state. Returns the count of followers emailed.
pub async fn notify_form_followers_of_state_change(
    state: &PlatformDomainState,
    input: FormFollowUpStateChangeInput,
) -> Result<usize, PlatformError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(0);
    };
    let (Some(project_uuid), Some(record_uuid), Some(state_uuid)) = (
        id_of(&input.project_id),
        id_of(&input.record_id),
        id_of(&input.state_id),
    ) else {
        return Ok(0);
    };
    let canonical = canonical_follow_up_type(&input.record_type);
    let fk_col = match canonical.as_str() {
        "Incident" => "incidentId",
        "Alert" => "alertId",
        "ScheduledMaintenance" => "scheduledMaintenanceId",
        _ => return Ok(0),
    };

    let sub_sql = format!(
        r#"SELECT "_id", "projectId", "formId", "title", "answers", "statusPageId"
           FROM "FormSubmission"
           WHERE "deletedAt" IS NULL
             AND "{fk_col}" = $1
           ORDER BY "createdAt" DESC, "_id" DESC
           LIMIT 1"#
    );
    let Some(sub_row) = sqlx::query(sqlx::AssertSqlSafe(sub_sql.as_str()))
        .bind(record_uuid)
        .fetch_optional(pool)
        .await
        .map_err(failed)?
    else {
        return Ok(0);
    };

    let sub_project_id: Uuid = sub_row.try_get("projectId").map_err(failed)?;
    if sub_project_id != project_uuid {
        return Ok(0);
    }
    let submission_id: Uuid = sub_row.try_get("_id").map_err(failed)?;
    let form_id: Uuid = sub_row.try_get("formId").map_err(failed)?;
    let submission_title: Option<String> = sub_row.try_get("title").ok().flatten();
    let answers: Value = sub_row
        .try_get::<Option<Value>, _>("answers")
        .ok()
        .flatten()
        .unwrap_or_else(|| json!([]));
    let status_page_id: Option<String> = sub_row
        .try_get::<Option<Uuid>, _>("statusPageId")
        .ok()
        .flatten()
        .map(|u| u.to_string());

    let Some(form) = state.store.get_form(&form_id.to_string()).await? else {
        return Ok(0);
    };
    if !form.enable_follow_ups {
        return Ok(0);
    }
    if state
        .assert_products_on(&[ProductKey::Forms])
        .await
        .is_err()
    {
        return Ok(0);
    }
    if !form_available_on_plan(&state.config, &form) {
        return Ok(0);
    }

    let follower_rows = sqlx::query(
        r#"SELECT "_id", "email", "accessToken"
           FROM "FormSubmissionFollower"
           WHERE "formSubmissionId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $2"#,
    )
    .bind(submission_id)
    .bind(FOLLOWER_FETCH_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    if follower_rows.is_empty() {
        return Ok(0);
    }

    let Some(new_state) = read_record_state_by_id(pool, &canonical, project_uuid, state_uuid).await
    else {
        return Ok(0);
    };
    let Some(facts) = read_record_facts(Some(pool), &canonical, &input.record_id).await else {
        return Ok(0);
    };

    let base_title = get_request_title(&form, submission_title.as_deref(), &answers);
    let request_title = format_title_with_reference(&base_title, facts.reference.as_deref());
    let color_vars = email_color::template_variables("currentState", new_state.color.as_deref());

    let mut emailed = 0usize;
    for frow in follower_rows {
        let fid: Uuid = frow.try_get("_id").map_err(failed)?;
        let email = frow
            .try_get::<Option<String>, _>("email")
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if email.is_empty() {
            continue;
        }
        let stored_token: Option<String> = frow.try_get("accessToken").ok().flatten();
        let token = stored_token
            .and_then(|stored| {
                read_stored_value(
                    &stored,
                    &state.config.encryption_secret,
                    state.config.previous_encryption_secret.as_deref(),
                )
            })
            .unwrap_or_default();

        let (request_url, is_sign_in_required) = resolve_form_follow_up_link(
            state,
            &form,
            &submission_id.to_string(),
            &fid.to_string(),
            &token,
            status_page_id.as_deref(),
        )
        .await;
        if token.is_empty() && !is_sign_in_required {
            continue;
        }

        let mut vars = Map::new();
        vars.insert("formName".to_string(), json!(form.title.trim()));
        vars.insert("requestTitle".to_string(), json!(request_title));
        vars.insert("currentState".to_string(), json!(new_state.name));
        for (k, v) in &color_vars {
            vars.insert(k.clone(), json!(v));
        }
        vars.insert(
            "isClosed".to_string(),
            json!(if new_state.is_closed { "true" } else { "" }),
        );
        vars.insert("requestUrl".to_string(), json!(request_url));
        vars.insert(
            "isSignInRequired".to_string(),
            json!(if is_sign_in_required { "true" } else { "" }),
        );

        send_form_follow_up_email(
            state,
            &form.project_id,
            &email,
            format!("Your request is now {}: {request_title}", new_state.name),
            "FormFollowUpStateChanged.hbs",
            vars,
        )
        .await;
        emailed += 1;
    }

    Ok(emailed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::ensure_project;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    /// A project may have states of its own after the one that ends a record, such as "Reviewing":
    /// a request is closed in those as well, and open in the ones before (#18344).
    #[tokio::test]
    async fn a_request_is_closed_from_the_resolved_state_on() -> TestResult {
        let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = Uuid::new_v4();
        ensure_project(&pool, project).await?;
        let kinds = [
            (
                "Incident",
                "currentIncidentStateId",
                "IncidentState",
                "isResolvedState",
            ),
            (
                "Alert",
                "currentAlertStateId",
                "AlertState",
                "isResolvedState",
            ),
            (
                "ScheduledMaintenance",
                "currentScheduledMaintenanceStateId",
                "ScheduledMaintenanceState",
                "isEndedState",
            ),
        ];
        for (kind, column, states, over) in kinds {
            let mut ids = Vec::new();
            for (order, name) in ["Open", "Over", "Reviewing"].into_iter().enumerate() {
                let id = Uuid::new_v4();
                let slug = if kind == "Alert" { "" } else { r#""slug", "# };
                let slug_value = if kind == "Alert" { "" } else { "lower($3), " };
                let sql = format!(
                    r##"INSERT INTO "{states}" ("_id", "version", "projectId", "name", {slug}
                           "color", "order", "{over}")
                       VALUES ($1, 1, $2, $3, {slug_value}'#ef4444', $4, $3 = 'Over')"##
                );
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(id)
                    .bind(project)
                    .bind(name)
                    .bind(i16::try_from(order)? + 1)
                    .execute(&pool)
                    .await?;
                ids.push((id, name));
            }
            let record = seed_record(&pool, project, kind, ids[0].0).await?;
            for (state, name) in ids {
                let is_closed = name != "Open";
                let sql = format!(r#"UPDATE "{kind}" SET "{column}" = $1 WHERE "_id" = $2"#);
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(state)
                    .bind(record)
                    .execute(&pool)
                    .await?;
                let facts = read_record_facts(Some(&pool), kind, &record.to_string()).await;
                let on_the_page = facts.and_then(|facts| facts.state).ok_or("no state")?;
                assert_eq!(on_the_page.name, name);
                assert_eq!(on_the_page.is_closed, is_closed, "{kind} in {name}");
                let in_the_email = read_record_state_by_id(&pool, kind, project, state).await;
                assert_eq!(in_the_email, Some(on_the_page), "{kind} in {name}");
            }
        }
        Ok(())
    }

    async fn seed_record(
        pool: &PgPool,
        project: Uuid,
        kind: &str,
        state: Uuid,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        if kind == "ScheduledMaintenance" {
            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title",
                       "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
                   VALUES ($1, 1, $2, 'New disks', 'new-disks', $3, NOW(), NOW())"#,
            )
            .bind(id)
            .bind(project)
            .bind(state)
            .execute(pool)
            .await?;
            return Ok(id);
        }
        let severity = Uuid::new_v4();
        let severity_sql = format!(
            r##"INSERT INTO "{kind}Severity" ("_id", "version", "projectId", "name", "slug",
                   "color", "order")
               VALUES ($1, 1, $2, 'High', 'high', '#ef4444', 1)"##
        );
        sqlx::query(sqlx::AssertSqlSafe(severity_sql))
            .bind(severity)
            .bind(project)
            .execute(pool)
            .await?;
        let (slug, slug_value) = if kind == "Alert" {
            ("", "")
        } else {
            (r#""slug", "#, "'down', ")
        };
        let first = kind.to_ascii_lowercase();
        let record_sql = format!(
            r#"INSERT INTO "{kind}" ("_id", "version", "projectId", "title", {slug}
                   "current{kind}StateId", "{first}SeverityId")
               VALUES ($1, 1, $2, 'Down', {slug_value}$3, $4)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(record_sql))
            .bind(id)
            .bind(project)
            .bind(state)
            .bind(severity)
            .execute(pool)
            .await?;
        Ok(id)
    }
}
