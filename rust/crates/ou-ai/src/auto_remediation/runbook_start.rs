//! Starts a runbook for OneUptime AI: a fix, what undoes one, or a person who asked it to
//! (Node's `RunbookStarter.start`).
//!
//! A runbook starts when the project is not blocked, the runbook belongs to the project, is
//! turned on, and has steps. Its steps are snapshotted into a run and its job is queued in the
//! same database transaction via [`start_runbook_execution_tx`] (#21717).

use std::fmt;

use chrono::{DateTime, Utc};
use ou_db_pg::server_products::{off_reason_in, ProductKey, ServerProducts};
use ou_db_pg::PgService;
use ou_model_hooks::runbook_execution::run_started_by;
use ou_model_hooks::runbook_run_steps::new_step_executions;
use ou_model_hooks::runbook_starter::{
    is_project_unblocked, runbook_name_snapshot, start_runbook_execution_tx, NewRunbookExecution,
    RunbookStartError,
};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// A runbook to start (`RunbookStartRequest`).
#[derive(Debug, Clone)]
pub struct RunbookStart<'a> {
    /// The project it has to be of.
    pub project_id: Uuid,
    /// The runbook.
    pub runbook_id: Uuid,
    /// The incident it is for.
    pub incident_id: Option<Uuid>,
    /// The alert it is for.
    pub alert_id: Option<Uuid>,
    /// What starts it (`RunbookTriggerType`).
    pub trigger_type: &'a str,
    /// More about that, as the run keeps it; empty where the run itself says it all.
    pub trigger_details: Map<String, Value>,
    /// The person who started it, or who approved what did.
    pub triggered_by_user_id: Option<Uuid>,
    /// The values it starts with.
    pub inputs: Map<String, Value>,
    /// Tells the audit log of its run, as the doing of the person above, or of OneUptime.
    pub records: Option<&'a PgService>,
}

/// A runbook that was started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedRunbook {
    /// Its run.
    pub execution_id: Uuid,
    /// What it is called.
    pub name: String,
}

/// Why a runbook was not started (`RunbookStartRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartRefusal {
    /// The project is blocked or no longer exists.
    ProjectBlocked,
    /// The project has no such runbook.
    NotFound,
    /// It is turned off.
    TurnedOff,
    /// It has no steps.
    NoSteps,
    /// Runbooks is switched off on the server.
    ProductSwitchedOff,
    /// The run's job could not be queued (transaction rolled back so no run was committed).
    NotQueued,
}

impl fmt::Display for StartRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ProjectBlocked => {
                "This project has been blocked. Please contact your administrator."
            }
            Self::NotFound => "The runbook was not found in this project.",
            Self::TurnedOff => "The runbook is turned off.",
            Self::NoSteps => "The runbook has no steps.",
            Self::ProductSwitchedOff => "Runbooks are currently switched off on this server.",
            Self::NotQueued => "The run of the runbook could not be queued.",
        })
    }
}

/// Starts `start`, on a server with the products `products` has on: the run, or why there is
/// none.
pub async fn start_runbook(
    pool: &PgPool,
    products: Option<&ServerProducts>,
    start: RunbookStart<'_>,
    now: DateTime<Utc>,
) -> Result<Result<StartedRunbook, StartRefusal>, sqlx::Error> {
    if !is_project_unblocked(pool, start.project_id).await? {
        return Ok(Err(StartRefusal::ProjectBlocked));
    }
    let runbook = sqlx::query(
        r#"SELECT "name", "steps", "isEnabled" FROM "Runbook"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(start.runbook_id)
    .bind(start.project_id)
    .fetch_optional(pool)
    .await?;
    let Some(runbook) = runbook else {
        return Ok(Err(StartRefusal::NotFound));
    };
    if runbook.try_get::<Option<bool>, _>("isEnabled")? == Some(false) {
        return Ok(Err(StartRefusal::TurnedOff));
    }
    let steps: Option<Value> = runbook.try_get("steps")?;
    let steps = new_step_executions(steps.as_ref());
    if steps.is_empty() {
        return Ok(Err(StartRefusal::NoSteps));
    }
    let is_off = match products {
        Some(products) => products
            .off_reason_of_server_work(ProductKey::Runbooks)
            .await
            .is_some(),
        None => off_reason_in(pool, ProductKey::Runbooks).await.is_some(),
    };
    if is_off {
        return Ok(Err(StartRefusal::ProductSwitchedOff));
    }
    let name = runbook_name_snapshot(runbook.try_get::<Option<String>, _>("name")?.as_deref());
    let trigger_details =
        (!start.trigger_details.is_empty()).then(|| Value::Object(start.trigger_details.clone()));
    let new_run = NewRunbookExecution {
        execution_id: None,
        project_id: start.project_id,
        runbook_id: start.runbook_id,
        runbook_name: Some(name.as_str()),
        step_executions: steps,
        trigger_type: start.trigger_type,
        trigger_details,
        inputs: Value::Object(start.inputs.clone()),
        incident_id: start.incident_id,
        alert_id: start.alert_id,
        scheduled_maintenance_id: None,
        triggered_by_user_id: start.triggered_by_user_id,
        now,
    };
    let by = run_started_by(start.triggered_by_user_id);
    match start_runbook_execution_tx(pool, start.records, &by, &new_run).await {
        Ok(execution_id) => Ok(Ok(StartedRunbook { execution_id, name })),
        Err(RunbookStartError::Queue(error)) => {
            tracing::error!(
                runbook_id = %start.runbook_id,
                %error,
                "a runbook's run could not be queued; transaction rolled back"
            );
            Ok(Err(StartRefusal::NotQueued))
        }
        Err(RunbookStartError::Insert(err) | RunbookStartError::Transaction(err)) => Err(err),
    }
}

#[cfg(test)]
#[path = "runbook_start_tests.rs"]
mod coverage_tests;
