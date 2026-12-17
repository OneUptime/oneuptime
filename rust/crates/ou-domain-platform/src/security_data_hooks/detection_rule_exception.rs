//! `DetectionRuleException` model hooks (`DetectionRuleExceptionService.ts`): an exception names
//! its rule, is checked as the Dashboard checks it (its kind, its entity or field and value, its
//! window, a future expiry, a reason), is saved with its kind's fields tidied and the other
//! kinds' cleared, and a rule keeps at most 100 of them.

use super::common::{date_of, select, table};
use crate::detection_rule_exceptions::{
    exception_columns, exception_problem, normalize_exception_value, ExceptionShape,
    DETECTION_RULE_EXCEPTIONS_PER_RULE_MAX, KIND_ENTITY, KIND_TIME_WINDOW, KIND_VALUE,
};
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};

/// The columns whose write makes an update an exception's change (`EXCEPTION_COLUMNS`).
const EXCEPTION_COLUMNS: [&str; 10] = [
    "detectionRuleId",
    "detectionRule",
    "kind",
    "entityType",
    "fieldName",
    "value",
    "startsAt",
    "endsAt",
    "expiresAt",
    "reason",
];

const NO_RULE: &str = "Choose the detection rule that skips it.";

/// The columns each kind clears of the others (`COLUMNS_OTHER_KINDS_CLEAR`).
fn columns_other_kinds_clear(kind: &str) -> &'static [&'static str] {
    match kind {
        KIND_ENTITY => &["fieldName", "startsAt", "endsAt"],
        KIND_VALUE => &["entityType", "startsAt", "endsAt"],
        KIND_TIME_WINDOW => &["entityType", "fieldName", "value", "expiresAt"],
        _ => &[],
    }
}

/// The rule an exception's write names: `Some(None)` when it names none on purpose
/// (`getWrittenDetectionRuleId`), `None` when it does not touch the rule.
fn written_rule_id(data: &PgRow) -> Option<Option<String>> {
    for column in ["detectionRuleId", "detectionRule"] {
        if let Some(value) = data.get(column) {
            return Some(relation_id::read(value));
        }
    }
    None
}

fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_string)
}

/// An exception as written (`DetectionRuleExceptionShape`), the moments read as JavaScript reads
/// them.
fn shape_of(record: &PgRow) -> ExceptionShape {
    let expires = record.get("expiresAt").filter(|v| !v.is_null());
    ExceptionShape {
        kind: text(record.get("kind")),
        entity_type: text(record.get("entityType")),
        field_name: text(record.get("fieldName")),
        value: text(record.get("value")),
        starts_at: record.get("startsAt").and_then(date_of),
        ends_at: record.get("endsAt").and_then(date_of),
        expires_at: expires.and_then(date_of),
        expires_at_unreadable: expires.is_some_and(|v| date_of(v).is_none()),
        reason: text(record.get("reason")),
    }
}

/// Refuses a rule with no room for another exception (`assertRuleHasRoom`).
async fn assert_rule_has_room(ctx: HookContext<'_>, rule_id: &str) -> Result<(), DbError> {
    let counted = ctx
        .service
        .count_by(
            table("DetectionRuleException")?,
            Map::from_iter([("detectionRuleId".to_string(), json!(rule_id))]),
            None,
            &InteractionProps::root(),
            false,
        )
        .await?;
    if counted.count >= DETECTION_RULE_EXCEPTIONS_PER_RULE_MAX {
        return Err(DbError::BadData(format!(
            "A rule keeps at most {DETECTION_RULE_EXCEPTIONS_PER_RULE_MAX} exceptions. Remove the ones it no longer needs, or change the rule itself."
        )));
    }
    Ok(())
}

/// Model hooks for `DetectionRuleException` (`DetectionRuleExceptionService`).
#[derive(Debug, Clone, Default)]
pub struct DetectionRuleExceptionHooks;

#[async_trait]
impl ModelHooks for DetectionRuleExceptionHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(Some(rule_id)) = written_rule_id(&create_by.data) else {
            return Err(DbError::BadData(NO_RULE.to_string()));
        };
        let shape = shape_of(&create_by.data);
        if let Some(problem) = exception_problem(&shape, Utc::now(), true) {
            return Err(DbError::BadData(problem.to_string()));
        }
        for (column, value) in exception_columns(&shape) {
            create_by.data.insert(column, value);
        }
        create_by.data.remove("detectionRule");
        create_by
            .data
            .insert("detectionRuleId".to_string(), json!(rule_id));
        assert_rule_has_room(ctx, &rule_id).await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &mut update_by.data;
        if !EXCEPTION_COLUMNS
            .iter()
            .any(|column| data.contains_key(*column))
        {
            return Ok(OnUpdate::new(update_by));
        }
        if let Some(value) = data.get("value").filter(|v| !v.is_null()).cloned() {
            data.insert(
                "value".to_string(),
                json!(normalize_exception_value(value.as_str())),
            );
        }
        if let Some(Value::String(field)) = data.get("fieldName").cloned() {
            data.insert("fieldName".to_string(), json!(field.trim()));
        }
        if let Some(Value::String(reason)) = data.get("reason").cloned() {
            data.insert("reason".to_string(), json!(reason.trim()));
        }
        if let Some(kind) = data.get("kind").and_then(Value::as_str).map(str::to_string) {
            for column in columns_other_kinds_clear(&kind) {
                data.insert((*column).to_string(), Value::Null);
            }
        }
        let written_rule = written_rule_id(data);
        if matches!(written_rule, Some(None)) {
            return Err(DbError::BadData(NO_RULE.to_string()));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&[
                    "_id",
                    "detectionRuleId",
                    "kind",
                    "entityType",
                    "fieldName",
                    "value",
                    "startsAt",
                    "endsAt",
                    "expiresAt",
                    "reason",
                ]),
            )
            .await?;
        let now = Utc::now();
        let data = &update_by.data;
        for row in &rows {
            let mut merged = row.clone();
            for column in [
                "kind",
                "entityType",
                "fieldName",
                "value",
                "startsAt",
                "endsAt",
                "expiresAt",
                "reason",
            ] {
                if let Some(value) = data.get(column) {
                    merged.insert(column.to_string(), value.clone());
                }
            }
            let shape = shape_of(&merged);
            let is_expiry_new = data.get("expiresAt").is_some_and(|written| {
                let next = date_of(written);
                let current = row.get("expiresAt").and_then(date_of);
                next != current
            });
            if let Some(problem) = exception_problem(&shape, now, is_expiry_new) {
                return Err(DbError::BadData(problem.to_string()));
            }
            if let Some(Some(rule_id)) = &written_rule {
                let current = row
                    .get("detectionRuleId")
                    .and_then(relation_id::read)
                    .unwrap_or_default();
                if !rule_id.eq_ignore_ascii_case(&current) {
                    assert_rule_has_room(ctx, rule_id).await?;
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}
