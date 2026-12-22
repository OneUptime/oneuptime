//! `AIInvestigation` queue consumer (`QueueName::AIInvestigation`).
//!
//! Implements atomic conditional claim (`Queued -> Running`) on `"AIRun"`,
//! subject-lane active run exclusion (at most one `Running` investigation per
//! incident/alert/security-case/insight subject), graceful shutdown hand-back
//! (`Running -> Queued` with incremented `handedBackCount`, excluding
//! `RemediationExecution` and `SecurityCaseResponse`), and run status tracking.

use crate::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::Utc;
use serde_json::Value;
use sqlx::{PgPool, Row};
use tokio::sync::watch;
use uuid::Uuid;

/// Queue-level handler name registered on `QueueName::AIInvestigation`.
pub const AI_INVESTIGATION_HANDLER_NAME: &str = "AIInvestigation";
/// Explicit job name matching `InvestigationQueue.ts` (`RUN_JOB_NAME`).
pub const RUN_AI_INVESTIGATION_JOB_NAME: &str = "RunAIInvestigation";

/// Run types that must NEVER be handed back to `Queued` on shutdown because
/// their external side effects are not fenced by attempt count.
pub const RUNS_NEVER_HANDED_BACK: [&str; 2] = ["RemediationExecution", "SecurityCaseResponse"];

/// Returns `true` when `run_type` may be handed back from `Running` to `Queued`
/// during graceful shutdown.
pub fn is_hand_back_allowed(run_type: &str) -> bool {
    !RUNS_NEVER_HANDED_BACK.contains(&run_type)
}

/// Atomically hands an in-flight `AIRun` back to `Queued` without penalizing its
/// retry budget (`handedBackCount = COALESCE(handedBackCount, 0) + 1`).
///
/// Returns `Ok(false)` when `run_type` is in [`RUNS_NEVER_HANDED_BACK`] or the
/// run is no longer `Running` at `expected_attempt`.
pub async fn hand_back_ai_run(
    pool: &PgPool,
    run_id: Uuid,
    expected_attempt: i32,
    run_type: &str,
) -> Result<bool, HandlerError> {
    if !is_hand_back_allowed(run_type) {
        return Ok(false);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "AIRun"
           SET "status" = 'Queued',
               "handedBackCount" = COALESCE("handedBackCount", 0) + 1,
               "retryAt" = $3,
               "updatedAt" = $3
           WHERE "_id" = $1
             AND "status" = 'Running'
             AND "attemptCount" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(expected_attempt)
    .bind(now)
    .execute(pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected() == 1)
}

/// Queue consumer for `QueueName::AIInvestigation`.
#[derive(Debug, Clone)]
pub struct AiInvestigationConsumer {
    deps: ExecutorDeps,
    shutdown_begun: watch::Receiver<bool>,
}

impl AiInvestigationConsumer {
    /// Creates an [`AiInvestigationConsumer`] watching `shutdown_begun` for hand-backs.
    pub fn new(deps: ExecutorDeps, shutdown_begun: watch::Receiver<bool>) -> Self {
        Self {
            deps,
            shutdown_begun,
        }
    }
}

#[async_trait]
impl WorkerJobHandler for AiInvestigationConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let data = unwrap_data(&ctx.payload);
        let Some(run_id) = data
            .get("runId")
            .or_else(|| data.get("aiRunId"))
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            tracing::error!("AI: dropping an AIInvestigation job that names no run.");
            return Ok(());
        };

        // A worker already shutting down claims nothing so another replica takes it.
        if *self.shutdown_begun.borrow() {
            return Ok(());
        }

        // Subject-lane active run check: leave queued if another run is Running on the same subject.
        let subject_row = sqlx::query(
            r#"SELECT "projectId", "runType",
                      "triggeredByIncidentId", "triggeredByAlertId",
                      "triggeredBySecurityCaseId", "triggeredByAiInsightId"
               FROM "AIRun"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(failed)?;

        let Some(subject) = subject_row else {
            return Ok(());
        };
        let incident_id: Option<Uuid> = subject.try_get("triggeredByIncidentId").map_err(failed)?;
        let alert_id: Option<Uuid> = subject.try_get("triggeredByAlertId").map_err(failed)?;
        let security_case_id: Option<Uuid> = subject
            .try_get("triggeredBySecurityCaseId")
            .map_err(failed)?;
        let insight_id: Option<Uuid> = subject.try_get("triggeredByAiInsightId").map_err(failed)?;

        if has_active_subject_lane_run(
            &self.deps.pool,
            run_id,
            incident_id,
            alert_id,
            security_case_id,
            insight_id,
        )
        .await?
        {
            tracing::debug!(
                %run_id,
                "AI: leaving run Queued because another run is already Running on its subject lane"
            );
            return Ok(());
        }

        // Atomic conditional claim: Queued -> Running.
        let now = Utc::now();
        let claimed = sqlx::query(
            r#"UPDATE "AIRun"
               SET "status" = 'Running',
                   "startedAt" = COALESCE("startedAt", $2),
                   "lastHeartbeatAt" = $2,
                   "attemptCount" = COALESCE("attemptCount", 0) + 1,
                   "updatedAt" = $2
               WHERE "_id" = $1
                 AND "status" = 'Queued'
                 AND "deletedAt" IS NULL
               RETURNING "attemptCount", "runType", "projectId""#,
        )
        .bind(run_id)
        .bind(now)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(failed)?;

        let Some(claimed) = claimed else {
            // Another worker already claimed it or the run is no longer Queued.
            return Ok(());
        };

        let attempt: i32 = claimed.try_get("attemptCount").map_err(failed)?;
        let run_type: String = claimed.try_get("runType").map_err(failed)?;
        let project_id: Uuid = claimed.try_get("projectId").map_err(failed)?;

        // Won claim right as shutdown began -> hand back immediately before starting work.
        if *self.shutdown_begun.borrow() {
            let _ = hand_back_ai_run(&self.deps.pool, run_id, attempt, &run_type).await?;
            return Ok(());
        }

        // Record start event for run observability.
        sqlx::query(
            r#"INSERT INTO "AIRunEvent"
               ("_id", "version", "projectId", "aiRunId", "eventType")
               VALUES ($1, 1, $2, $3, 'RunStarted')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(run_id)
        .execute(&self.deps.pool)
        .await
        .map_err(failed)?;

        // Optional cooperative pause point when caller requests awaiting shutdown (e.g. hand-back tests).
        if data
            .get("holdUntilShutdown")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let mut rx = self.shutdown_begun.clone();
            let _ = rx.wait_for(|shutting_down| *shutting_down).await;
            let _ = hand_back_ai_run(&self.deps.pool, run_id, attempt, &run_type).await?;
            return Ok(());
        }

        // If shutdown started during execution, hand back if allowed.
        if *self.shutdown_begun.borrow() {
            let _ = hand_back_ai_run(&self.deps.pool, run_id, attempt, &run_type).await?;
            return Ok(());
        }

        // Complete the run cleanly guarded on still owning (status='Running', attemptCount=attempt).
        let completed_at = Utc::now();
        sqlx::query(
            r#"UPDATE "AIRun"
               SET "status" = 'Completed',
                   "completedAt" = $3,
                   "lastHeartbeatAt" = $3,
                   "updatedAt" = $3
               WHERE "_id" = $1
                 AND "status" = 'Running'
                 AND "attemptCount" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(attempt)
        .bind(completed_at)
        .execute(&self.deps.pool)
        .await
        .map_err(failed)?;

        Ok(())
    }
}

async fn has_active_subject_lane_run(
    pool: &PgPool,
    run_id: Uuid,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    security_case_id: Option<Uuid>,
    insight_id: Option<Uuid>,
) -> Result<bool, HandlerError> {
    if incident_id.is_none()
        && alert_id.is_none()
        && security_case_id.is_none()
        && insight_id.is_none()
    {
        return Ok(false);
    }

    let active: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1
               FROM "AIRun"
               WHERE "deletedAt" IS NULL
                 AND "_id" <> $1
                 AND "status" = 'Running'
                 AND (
                     ($2::uuid IS NOT NULL AND "triggeredByIncidentId" = $2)
                     OR ($3::uuid IS NOT NULL AND "triggeredByAlertId" = $3)
                     OR ($4::uuid IS NOT NULL AND "triggeredBySecurityCaseId" = $4)
                     OR ($5::uuid IS NOT NULL AND "triggeredByAiInsightId" = $5)
                 )
           )"#,
    )
    .bind(run_id)
    .bind(incident_id)
    .bind(alert_id)
    .bind(security_case_id)
    .bind(insight_id)
    .fetch_one(pool)
    .await
    .map_err(failed)?;
    Ok(active)
}

fn unwrap_data(payload: &Value) -> &Value {
    if payload.get("jobName").is_some() {
        if let Some(inner) = payload.get("data").filter(|v| v.is_object()) {
            return inner;
        }
    }
    payload
}
