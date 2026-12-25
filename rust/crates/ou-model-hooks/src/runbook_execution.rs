//! Hooks for `RunbookExecution` (Node's `RunbookExecutionService`).
//!
//! Read privacy filtering (`incidentId` / `alertId`) is enforced by `ou-db-pg`'s
//! `record_privacy` layer. This hook observes transitions into terminal statuses
//! (`Completed`, `Failed`, `TimedOut`, `Cancelled`).
//!
//! A run is written round the service by whatever starts it, which tells the audit log itself
//! ([`record_run_started`]), as does what fails one that nothing runs ([`record_run_failed`]).
//! Its steps are read with the IDs they go by.

use crate::runbook_step_ids::write_step_ids_of_a_run;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::{
    find_table, CarryForward, CreateBy, DbError, HookContext, InteractionProps, ModelHooks,
    OnCreate, OnFind, OnUpdate, PgRow, PgService, RecordChange, UpdateBy,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// Terminal statuses of a `RunbookExecution`.
pub const TERMINAL_STATUSES: &[&str] = &["Completed", "Failed", "TimedOut", "Cancelled"];

/// What a request is told that creates a run as a record.
pub const RUN_STARTS_WITH_ITS_RUNBOOK_MESSAGE: &str = "A runbook execution starts with its runbook, so it cannot be created as a record. To start a runbook, send POST /runbook/run/RUNBOOK_ID, or click Run Now on the runbook.";

/// Returns `true` if `status` is one of `RunbookExecution`'s terminal states.
pub fn is_terminal_status(status: &str) -> bool {
    TERMINAL_STATUSES.contains(&status)
}

/// Whose doing a run is that names `triggered_by_user_id`: the person who started it, or approved
/// what did, else OneUptime's own, as a schedule's or a rule's is (Node's
/// `RunbookStarter.getCreateProps`).
pub fn run_started_by(triggered_by_user_id: Option<Uuid>) -> InteractionProps {
    triggered_by_user_id.map_or_else(InteractionProps::root, InteractionProps::root_for_person)
}

/// Tells the audit log that `by` started the run `run_id`, once it is written.
pub async fn record_run_started(
    service: &PgService,
    (run_id, project_id): (Uuid, Uuid),
    by: &InteractionProps,
) {
    if let Some(runs) = find_table("RunbookExecution") {
        service
            .record_create_in_audit_log(runs, run_id, Some(project_id), by)
            .await;
    }
}

/// Tells the audit log that OneUptime itself failed the run `run_id`, which was `status_before`:
/// when, and why.
pub async fn record_run_failed(
    service: &PgService,
    (run_id, project_id): (Uuid, Uuid),
    status_before: &str,
    failed_at: DateTime<Utc>,
    reason: &str,
) {
    let Some(runs) = find_table("RunbookExecution") else {
        return;
    };
    let failed_at = failed_at.to_rfc3339_opts(SecondsFormat::Millis, true);
    let columns = |status: &str, completed_at: Value, reason: Value| {
        Map::from_iter([
            ("status".to_string(), json!(status)),
            ("completedAt".to_string(), completed_at),
            ("failureReason".to_string(), reason),
        ])
    };
    let change = RecordChange::new(
        run_id,
        Some(project_id),
        Some(columns(status_before, Value::Null, Value::Null)),
        columns("Failed", json!(failed_at), json!(reason)),
    )
    .telling(&["status", "completedAt", "failureReason"]);
    service
        .record_update_in_audit_log(runs, change, &InteractionProps::root())
        .await;
}

#[derive(Debug, Clone)]
struct ExecutionStatusCarry {
    new_status: String,
    non_terminal_ids: Vec<String>,
}

/// Model hooks for `RunbookExecution`.
#[derive(Debug, Default, Clone, Copy)]
pub struct RunbookExecutionHooks;

#[async_trait]
impl ModelHooks for RunbookExecutionHooks {
    /// A person acts on a step by the ID that is read here, so it is the one the run knows it by,
    /// also in a run that was written before its steps had IDs of their own.
    async fn on_find_success(
        &self,
        _ctx: HookContext<'_>,
        _on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        for row in &mut rows {
            if let Some(Value::Array(states)) = row.get_mut("stepExecutions") {
                write_step_ids_of_a_run(states);
            }
        }
        Ok(rows)
    }

    /// The name, the steps and the status of a run are OneUptime's to write, so a caller's create
    /// has none of them: it is told how a runbook is started. Node asks for the name.
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let props = &create_by.props;
        if props.is_root || props.is_master_admin {
            return Ok(OnCreate::new(create_by));
        }
        Err(DbError::BadData(
            RUN_STARTS_WITH_ITS_RUNBOOK_MESSAGE.to_string(),
        ))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let Some(new_status) = update_by
            .data
            .get("status")
            .and_then(Value::as_str)
            .filter(|s| is_terminal_status(s))
            .map(ToString::to_string)
        else {
            return Ok(OnUpdate::new(update_by));
        };

        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("status".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        let non_terminal_ids: Vec<String> = rows
            .iter()
            .filter(|row| {
                row.get("status")
                    .and_then(Value::as_str)
                    .is_none_or(|prev| !is_terminal_status(prev))
            })
            .filter_map(|row| row.get("_id").and_then(Value::as_str).map(String::from))
            .collect();

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(ExecutionStatusCarry {
                new_status,
                non_terminal_ids,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.get::<ExecutionStatusCarry>() else {
            return Ok(());
        };
        if updated_ids.is_empty() || carry.non_terminal_ids.is_empty() {
            return Ok(());
        }

        for id in updated_ids {
            let id_str = id.to_string();
            if carry
                .non_terminal_ids
                .iter()
                .any(|prior| prior.eq_ignore_ascii_case(&id_str))
            {
                tracing::info!(
                    runbook_execution_id = %id,
                    terminal_status = %carry.new_status,
                    "runbook execution transitioned to terminal status"
                );
            }
        }
        Ok(())
    }
}
