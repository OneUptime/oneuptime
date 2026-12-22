//! The shift-reminder ledger (`UserOnCallShiftReminderLogService`): one claim row per reminder
//! sent, the row that makes "send exactly once" true. Only OneUptime's reminder worker writes
//! it, in every direction, and a claim it writes is normalised so that two workers computing
//! the same shift a few milliseconds apart collide on the table's unique index.

use super::{is_set, millis_text, moment_of, now_text, project_of, refuse, whole_number};
use async_trait::async_trait;
use chrono::{DateTime, Timelike, Utc};
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps, ModelHooks,
    OnCreate, OnDelete, OnUpdate, PgHookRegistry, UpdateBy,
};
use serde_json::{json, Value};
use std::sync::Arc;

/// Registers the ledger's hooks.
pub(super) fn register(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    registry.register(
        "UserOnCallShiftReminderLog",
        Arc::new(ShiftReminderLogHooks),
    )
}

/// What a write of the ledger by anyone but OneUptime is told (`NotAuthorizedException`).
pub const SHIFT_REMINDER_LOGS_WORKER_ONLY_MESSAGE: &str =
    "Shift reminder logs are written by the reminder worker only.";

/// The kinds of claim the worker writes (`UserOnCallShiftReminderLogKind`), in their order.
const KINDS: [&str; 3] = ["reminder", "catch-up", "reassigned"];

/// What a lead time that is no whole number of minutes, 0 or more, is told
/// (`validateMinutesBeforeShift`).
const MINUTES_BEFORE_SHIFT_MESSAGE: &str =
    "minutesBeforeShift must be a whole number of minutes, 0 or more.";

/// The ledger (`UserOnCallShiftReminderLogService`).
struct ShiftReminderLogHooks;

/// Refuses a write anyone but OneUptime makes.
fn worker_only(props: &InteractionProps) -> Result<(), DbError> {
    if props.is_root {
        Ok(())
    } else {
        Err(DbError::NotAuthorized(
            SHIFT_REMINDER_LOGS_WORKER_ONLY_MESSAGE.to_string(),
        ))
    }
}

/// `at` with its seconds and milliseconds zeroed (`truncateToMinute`): part of the claim's
/// idempotency key.
fn truncated_to_minute(at: DateTime<Utc>) -> DateTime<Utc> {
    at.with_nanosecond(0)
        .and_then(|at| at.with_second(0))
        .unwrap_or(at)
}

/// A claim's lead time (`validateMinutesBeforeShift`): 0, a change notice, when it gives none,
/// else a whole number of minutes, 0 or more.
fn minutes_before_shift(value: Option<&Value>) -> Result<i64, DbError> {
    match value {
        None | Some(Value::Null) => Ok(0),
        value => match whole_number(value) {
            Some(minutes) if minutes >= 0 => Ok(minutes),
            _ => refuse(MINUTES_BEFORE_SHIFT_MESSAGE),
        },
    }
}

#[async_trait]
impl ModelHooks for ShiftReminderLogHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        worker_only(&create_by.props)?;
        let Some(project_id) = project_of(&create_by.data, create_by.props.tenant_id.as_deref())
        else {
            return refuse("projectId is required");
        };
        let data = &mut create_by.data;
        for column in ["userId", "onCallDutyPolicyScheduleId", "shiftStartsAt"] {
            if !is_set(data, column) {
                return refuse(format!("{column} is required"));
            }
        }
        let kind = data.get("kind").and_then(Value::as_str);
        if !kind.is_some_and(|kind| KINDS.contains(&kind)) {
            return refuse(format!("kind must be one of: {}", KINDS.join(", ")));
        }
        data.insert("projectId".to_string(), Value::String(project_id));
        // A start Node reads as no date is written as it came, and the write fails on it.
        if let Some(starts_at) = data.get("shiftStartsAt").and_then(moment_of) {
            let starts_at = millis_text(&truncated_to_minute(starts_at));
            data.insert("shiftStartsAt".to_string(), Value::String(starts_at));
        }
        let minutes = minutes_before_shift(data.get("minutesBeforeShift"))?;
        data.insert("minutesBeforeShift".to_string(), json!(minutes));
        if !is_set(data, "claimedAt") {
            data.insert("claimedAt".to_string(), Value::String(now_text()));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        worker_only(&update_by.props)?;
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        worker_only(&delete_by.props)?;
        Ok(OnDelete::new(delete_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lead_time_is_read_as_node_reads_one() {
        assert!(matches!(minutes_before_shift(None), Ok(0)));
        assert!(matches!(minutes_before_shift(Some(&Value::Null)), Ok(0)));
        assert!(matches!(minutes_before_shift(Some(&json!(30))), Ok(30)));
        assert!(matches!(minutes_before_shift(Some(&json!(0))), Ok(0)));
        assert!(matches!(minutes_before_shift(Some(&json!(" 45 "))), Ok(45)));
        assert!(matches!(minutes_before_shift(Some(&json!(60.0))), Ok(60)));
        for refused in [
            json!(-1),
            json!(1.5),
            json!(""),
            json!("soon"),
            json!(true),
            json!([]),
        ] {
            assert!(matches!(
                minutes_before_shift(Some(&refused)),
                Err(DbError::BadData(message)) if message == MINUTES_BEFORE_SHIFT_MESSAGE
            ));
        }
    }

    #[test]
    fn a_shift_start_loses_its_seconds() {
        let at = |text: &str| {
            DateTime::parse_from_rfc3339(text)
                .ok()
                .map(|at| at.with_timezone(&Utc))
        };
        assert_eq!(
            at("2026-03-01T09:30:42.517Z").map(truncated_to_minute),
            at("2026-03-01T09:30:00Z")
        );
    }
}
