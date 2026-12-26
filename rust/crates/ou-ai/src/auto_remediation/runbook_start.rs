//! Starts a runbook for OneUptime AI: a fix, what undoes one, or a person who asked it to
//! (Node's `RunbookStarter.start`).
//!
//! A runbook starts when it is the project's, is turned on and has steps. Its steps are
//! snapshotted into a run, which waits for a worker. A run that cannot be queued is failed at
//! once, saying so: it never starts long after whoever asked was told that it did not.

use std::fmt;
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::PgService;
use ou_jobs::runbook_execution_job;
use ou_model_hooks::runbook_execution::{record_run_started, run_started_by};
use serde_json::{json, Map, Value};
use sqlx::types::Json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::remediation::enqueue_job;

/// What a run that could not be queued says (`RUNBOOK_RUN_NOT_QUEUED_REASON`).
const RUN_NOT_QUEUED_REASON: &str =
    "OneUptime could not queue this run, so none of its steps ran. Run the runbook again.";
/// How long a run may wait for a worker before the sweep over stuck runs looks at it.
const STUCK_AFTER_MINUTES: i64 = 10;
/// The most of a runbook's name its run keeps.
const MAX_NAME_CHARS: usize = 100;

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
    /// The project has no such runbook.
    NotFound,
    /// It is turned off.
    TurnedOff,
    /// It has no steps.
    NoSteps,
    /// Runbooks is switched off on the server.
    ProductSwitchedOff,
    /// Its run was written and could not be queued: it failed.
    NotQueued(Uuid),
}

impl StartRefusal {
    /// The run that was written for it, if one was.
    pub fn execution_id(self) -> Option<Uuid> {
        match self {
            Self::NotQueued(id) => Some(id),
            _ => None,
        }
    }
}

impl fmt::Display for StartRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotFound => "The runbook was not found in this project.",
            Self::TurnedOff => "The runbook is turned off.",
            Self::NoSteps => "The runbook has no steps.",
            Self::ProductSwitchedOff => "Runbooks are currently switched off on this server.",
            Self::NotQueued(_) => "The run of the runbook could not be queued.",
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
    let Some(steps) = steps
        .as_ref()
        .and_then(Value::as_array)
        .filter(|steps| !steps.is_empty())
    else {
        return Ok(Err(StartRefusal::NoSteps));
    };
    if let Some(products) = products {
        let off = products
            .off_reason_of_server_work(ProductKey::Runbooks)
            .await;
        if off.is_some() {
            return Ok(Err(StartRefusal::ProductSwitchedOff));
        }
    }
    let name = runbook
        .try_get::<Option<String>, _>("name")?
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Runbook".to_string());
    let execution_id = write_run(pool, &start, &name, steps, now).await?;
    if let Some(records) = start.records {
        let by = run_started_by(start.triggered_by_user_id);
        record_run_started(records, (execution_id, start.project_id), &by).await;
    }
    if let Err(error) = enqueue_job(
        pool,
        &runbook_execution_job(execution_id, now, StdDuration::ZERO),
    )
    .await
    {
        tracing::error!(%execution_id, %error, "a runbook's run could not be queued; failing it");
        fail_run(pool, execution_id, now).await?;
        return Ok(Err(StartRefusal::NotQueued(execution_id)));
    }
    Ok(Ok(StartedRunbook { execution_id, name }))
}

async fn write_run(
    pool: &PgPool,
    start: &RunbookStart<'_>,
    name: &str,
    steps: &[Value],
    now: DateTime<Utc>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "RunbookExecution" (
               "createdAt", "updatedAt", "version", "projectId", "runbookId",
               "runbookNameSnapshot", "status", "stepExecutions", "triggerType",
               "triggerDetails", "inputs", "stuckAfter", "incidentId", "alertId",
               "triggeredByUserId", "requeueCount", "createdByActorType"
           )
           VALUES ($1, $1, 1, $2, $3, $4, 'Scheduled', $5, $6, $7, $8, $9, $10, $11, $12, 0,
                   'System')
           RETURNING "_id""#,
    )
    .bind(now)
    .bind(start.project_id)
    .bind(start.runbook_id)
    .bind(name.chars().take(MAX_NAME_CHARS).collect::<String>())
    .bind(waiting_steps(steps))
    .bind(start.trigger_type)
    .bind((!start.trigger_details.is_empty()).then_some(Json(&start.trigger_details)))
    .bind(Value::Object(start.inputs.clone()))
    .bind(now + Duration::minutes(STUCK_AFTER_MINUTES))
    .bind(start.incident_id)
    .bind(start.alert_id)
    .bind(start.triggered_by_user_id)
    .fetch_one(pool)
    .await
}

async fn fail_run(
    pool: &PgPool,
    execution_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "RunbookExecution"
           SET "status" = 'Failed', "failureReason" = $2, "completedAt" = $3,
               "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = 'Scheduled'"#,
    )
    .bind(execution_id)
    .bind(RUN_NOT_QUEUED_REASON)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// A runbook's `steps`, in their order, each waiting to run (`getStepExecutions`).
fn waiting_steps(steps: &[Value]) -> Value {
    let mut ordered: Vec<(i64, &Value)> = (0i64..)
        .zip(steps)
        .map(|(index, step)| {
            let order = step
                .get("order")
                .and_then(|order| {
                    order
                        .as_i64()
                        .or_else(|| order.as_f64().map(|at| at as i64))
                })
                .unwrap_or(index);
            (order, step)
        })
        .collect();
    ordered.sort_by_key(|(order, _)| *order);
    ordered
        .into_iter()
        .map(|(_, step)| {
            json!({
                "step": step,
                "status": "Pending",
                "runnerJobId": null,
                "output": null,
                "errorMessage": null,
                "exitCode": null,
                "note": null,
                "startedAt": null,
                "completedAt": null,
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "runbook_start_tests.rs"]
mod coverage_tests;
