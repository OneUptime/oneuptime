//! Single transactional entry point for starting a `RunbookExecution` (#21717).
//!
//! Node starts every unattended run through `RunbookStarter.start` (rules, schedules, webhooks,
//! workflows, playbooks, and OneUptime AI) and manual runs through one route. In Rust every
//! caller shares [`insert_and_enqueue_runbook_execution`] / [`start_runbook_execution_tx`]:
//!
//! - Uses one `RUNBOOK_STUCK_AFTER_MINUTES` window (10 minutes) and one
//!   [`runbook_name_snapshot`] normalization (`"Runbook"` when blank, capped at 100 chars).
//! - Inserts the `Scheduled` `RunbookExecution` row and enqueues its `Runbook:Execute` job onto
//!   `ou_jobs` in the **same PostgreSQL transaction**, so a queue failure rolls back cleanly
//!   instead of leaving an unqueued execution behind.
//! - Tells the audit log of every committed start via [`record_run_started`].

use crate::runbook_execution::record_run_started;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::{InteractionProps, PgService};
use ou_jobs::{runbook_execution_job, JobError, PgJobQueue};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Postgres, Transaction};
use std::time::Duration as StdDuration;
use thiserror::Error;
use uuid::Uuid;

/// How long a newly queued `RunbookExecution` may sit in `Scheduled` before the sweep treats it
/// as stuck (`RUNBOOK_STUCK_AFTER_MINUTES`).
pub const RUNBOOK_STUCK_AFTER_MINUTES: i64 = 10;

/// Fallback name written to `RunbookExecution.runbookNameSnapshot` when a runbook has no name.
pub const DEFAULT_RUNBOOK_NAME_SNAPSHOT: &str = "Runbook";

/// Maximum character length of `RunbookExecution.runbookNameSnapshot`.
pub const RUNBOOK_NAME_SNAPSHOT_MAX_CHARS: usize = 100;

/// User-facing failure reason when a runbook execution cannot be queued
/// (`RUNBOOK_RUN_NOT_QUEUED_REASON`).
pub const RUNBOOK_RUN_NOT_QUEUED_REASON: &str =
    "OneUptime could not queue this run, so none of its steps ran. Run the runbook again.";

/// Normalizes a runbook's display name for `RunbookExecution.runbookNameSnapshot`: defaults blank
/// names to `"Runbook"` and caps at [`RUNBOOK_NAME_SNAPSHOT_MAX_CHARS`].
pub fn runbook_name_snapshot(name: Option<&str>) -> String {
    match name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => name.chars().take(RUNBOOK_NAME_SNAPSHOT_MAX_CHARS).collect(),
        None => DEFAULT_RUNBOOK_NAME_SNAPSHOT.to_string(),
    }
}

/// Returns `true` when `project_id` exists, is not soft-deleted, and is not blocked
/// (`Project.isBlocked IS NOT TRUE`).
pub async fn is_project_unblocked<'e, E>(executor: E, project_id: Uuid) -> Result<bool, sqlx::Error>
where
    E: sqlx::Executor<'e, Database = Postgres>,
{
    let blocked: Option<bool> = sqlx::query_scalar(
        r#"SELECT COALESCE("isBlocked", FALSE)
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(executor)
    .await?;
    Ok(blocked == Some(false))
}

/// Parameters for inserting a `Scheduled` `RunbookExecution` and enqueueing its `Runbook:Execute`
/// job in one database transaction.
#[derive(Debug, Clone)]
pub struct NewRunbookExecution<'a> {
    /// Execution ID (`None` allocates a fresh UUIDv4).
    pub execution_id: Option<Uuid>,
    /// Owning project.
    pub project_id: Uuid,
    /// Runbook being started.
    pub runbook_id: Uuid,
    /// Runbook display name (normalized with [`runbook_name_snapshot`]).
    pub runbook_name: Option<&'a str>,
    /// Already-snapshotted `stepExecutions` JSON array.
    pub step_executions: Vec<Value>,
    /// Trigger type (`Manual`, `Webhook`, `Rule`, `Schedule`, `Workflow`, `SecurityPlaybook`,
    /// `AutoRemediation`, `AiAssistant`, etc.).
    pub trigger_type: &'a str,
    /// Optional structured trigger metadata (`None` or empty `{}` stored as `NULL`).
    pub trigger_details: Option<Value>,
    /// Runbook input values (stored as `{}` if not a JSON object).
    pub inputs: Value,
    /// Linked incident, if any.
    pub incident_id: Option<Uuid>,
    /// Linked alert, if any.
    pub alert_id: Option<Uuid>,
    /// Linked scheduled maintenance event, if any.
    pub scheduled_maintenance_id: Option<Uuid>,
    /// Person who started or approved the run, if any.
    pub triggered_by_user_id: Option<Uuid>,
    /// Timestamp for `createdAt`, `updatedAt`, `stuckAfter`, and job `dueAt`.
    pub now: DateTime<Utc>,
}

/// Error returned by [`insert_and_enqueue_runbook_execution`] or [`start_runbook_execution_tx`].
#[derive(Debug, Error)]
pub enum RunbookStartError {
    /// Writing the `RunbookExecution` row failed.
    #[error("Failed to insert RunbookExecution: {0}")]
    Insert(sqlx::Error),
    /// Enqueueing the `Runbook:Execute` job in the same transaction failed (the transaction rolls
    /// back so no unqueued `RunbookExecution` row is committed).
    #[error("Failed to enqueue Runbook:Execute job: {0}")]
    Queue(JobError),
    /// Starting or committing the PostgreSQL transaction failed.
    #[error("Failed to commit RunbookExecution transaction: {0}")]
    Transaction(sqlx::Error),
}

/// Inserts a `Scheduled` `RunbookExecution` and enqueues its `Runbook:Execute` job inside `tx`.
///
/// Because both writes happen in the same PostgreSQL transaction, any failure to enqueue rolls
/// back the `RunbookExecution` row cleanly rather than leaving an unqueued row behind (#21717).
/// Callers that manage `tx` directly must call [`record_run_started`] after `tx.commit()`.
pub async fn insert_and_enqueue_runbook_execution(
    tx: &mut Transaction<'_, Postgres>,
    new_run: &NewRunbookExecution<'_>,
) -> Result<Uuid, RunbookStartError> {
    let exec_id = new_run.execution_id.unwrap_or_else(Uuid::new_v4);
    let name_snap = runbook_name_snapshot(new_run.runbook_name);
    let stuck_after = new_run.now + ChronoDuration::minutes(RUNBOOK_STUCK_AFTER_MINUTES);
    let trigger_details = new_run
        .trigger_details
        .as_ref()
        .filter(|v| !v.is_null() && !v.as_object().is_some_and(Map::is_empty));
    let inputs = if new_run.inputs.is_object() {
        new_run.inputs.clone()
    } else {
        json!({})
    };

    sqlx::query(
        r#"INSERT INTO "RunbookExecution" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "runbookId",
               "runbookNameSnapshot", "status", "stepExecutions", "triggerType",
               "triggerDetails", "inputs", "stuckAfter", "incidentId", "alertId",
               "scheduledMaintenanceId", "triggeredByUserId", "requeueCount",
               "createdByActorType"
           )
           VALUES (
               $1, $2, $2, 1, $3, $4,
               $5, 'Scheduled', $6, $7,
               $8, $9, $10, $11, $12,
               $13, $14, 0,
               'System'
           )"#,
    )
    .bind(exec_id)
    .bind(new_run.now)
    .bind(new_run.project_id)
    .bind(new_run.runbook_id)
    .bind(&name_snap)
    .bind(Value::Array(new_run.step_executions.clone()))
    .bind(new_run.trigger_type)
    .bind(trigger_details)
    .bind(&inputs)
    .bind(stuck_after)
    .bind(new_run.incident_id)
    .bind(new_run.alert_id)
    .bind(new_run.scheduled_maintenance_id)
    .bind(new_run.triggered_by_user_id)
    .execute(&mut **tx)
    .await
    .map_err(RunbookStartError::Insert)?;

    let job = runbook_execution_job(exec_id, new_run.now, StdDuration::ZERO);
    PgJobQueue::enqueue_on(tx, &job)
        .await
        .map_err(RunbookStartError::Queue)?;

    Ok(exec_id)
}

/// Inserts a `Scheduled` `RunbookExecution` and enqueues its `Runbook:Execute` job in a single
/// PostgreSQL transaction on `pool`, then records the start in the audit log as `by` when
/// `service` is provided (#21717).
pub async fn start_runbook_execution_tx(
    pool: &PgPool,
    service: Option<&PgService>,
    by: &InteractionProps,
    new_run: &NewRunbookExecution<'_>,
) -> Result<Uuid, RunbookStartError> {
    let mut tx = pool.begin().await.map_err(RunbookStartError::Transaction)?;
    let exec_id = insert_and_enqueue_runbook_execution(&mut tx, new_run).await?;
    tx.commit().await.map_err(RunbookStartError::Transaction)?;
    if let Some(service) = service {
        record_run_started(service, (exec_id, new_run.project_id), by).await;
    }
    Ok(exec_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::{PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn runbook_name_snapshot_defaults_blank_and_caps_long_names() {
        assert_eq!(runbook_name_snapshot(None), "Runbook");
        assert_eq!(runbook_name_snapshot(Some("")), "Runbook");
        assert_eq!(runbook_name_snapshot(Some("   \t\n ")), "Runbook");
        assert_eq!(
            runbook_name_snapshot(Some("  Restart API  ")),
            "Restart API"
        );
        let long = "x".repeat(150);
        assert_eq!(runbook_name_snapshot(Some(&long)).chars().count(), 100);
    }

    #[tokio::test]
    async fn start_runbook_execution_tx_is_atomic_and_audits_start() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let audit = Arc::new(RecordingAuditEmitter::default());
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                audit_emitter: Some(audit.clone()),
                ..PgServiceConfig::default()
            },
        );
        let project_id = Uuid::new_v4();
        let blocked_project_id = Uuid::new_v4();
        let runbook_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isBlocked")
               VALUES ($1, 1, 'Open', 'open-rb', FALSE),
                      ($2, 1, 'Blocked', 'blocked-rb', TRUE)"#,
        )
        .bind(project_id)
        .bind(blocked_project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps")
               VALUES ($1, 1, $2, '', 'blank-rb', TRUE, '[{"id":"s1","type":"Manual","title":"Check"}]'::jsonb)"#,
        )
        .bind(runbook_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        assert!(is_project_unblocked(&pool, project_id).await?);
        assert!(!is_project_unblocked(&pool, blocked_project_id).await?);
        assert!(!is_project_unblocked(&pool, Uuid::new_v4()).await?);

        let now = Utc::now();
        let new_run = NewRunbookExecution {
            execution_id: None,
            project_id,
            runbook_id,
            runbook_name: Some("   "),
            step_executions: vec![json!({"step": {"id": "s1"}, "status": "Pending"})],
            trigger_type: "Rule",
            trigger_details: None,
            inputs: json!({}),
            incident_id: None,
            alert_id: None,
            scheduled_maintenance_id: None,
            triggered_by_user_id: None,
            now,
        };

        // 1. Committed start inserts both RunbookExecution and its Runbook job and audits start.
        let exec_id =
            start_runbook_execution_tx(&pool, Some(&service), &InteractionProps::root(), &new_run)
                .await?;
        let row: (String, String, DateTime<Utc>) = sqlx::query_as(
            r#"SELECT "runbookNameSnapshot", "status", "stuckAfter"
               FROM "RunbookExecution" WHERE "_id" = $1"#,
        )
        .bind(exec_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(row.0, "Runbook");
        assert_eq!(row.1, "Scheduled");
        let expected_stuck_after = now + ChronoDuration::minutes(RUNBOOK_STUCK_AFTER_MINUTES);
        assert!(
            (row.2 - expected_stuck_after).num_milliseconds().abs() <= 1,
            "expected stuckAfter near {expected_stuck_after}, got {}",
            row.2
        );
        let queued_jobs: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "ou_jobs"
               WHERE "queue" = 'Runbook' AND "payload" ->> 'runbookExecutionId' = $1"#,
        )
        .bind(exec_id.to_string())
        .fetch_one(&pool)
        .await?;
        assert_eq!(queued_jobs, 1);
        let events = audit.events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].record_id, exec_id.to_string());

        // 2. When ou_jobs rejects the enqueue, the entire transaction rolls back: no orphaned
        // RunbookExecution row and no audit entry are created.
        sqlx::query(r#"ALTER TABLE "ou_jobs" ADD CONSTRAINT "takes_none" CHECK (FALSE) NOT VALID"#)
            .execute(&pool)
            .await?;
        let refused =
            start_runbook_execution_tx(&pool, Some(&service), &InteractionProps::root(), &new_run)
                .await;
        assert!(
            matches!(refused, Err(RunbookStartError::Queue(_))),
            "expected Queue error, got: {refused:?}"
        );
        let total_runs: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunbookExecution" WHERE "runbookId" = $1"#)
                .bind(runbook_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            total_runs, 1,
            "failed enqueue must roll back the RunbookExecution insert"
        );
        assert_eq!(audit.events().len(), 1);
        Ok(())
    }
}
