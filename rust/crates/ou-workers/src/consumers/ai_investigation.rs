//! `AIInvestigation` queue consumer (`QueueName::AIInvestigation`).
//!
//! The default [`AiInvestigationConsumer`] registered by `ou-workers` fails
//! closed so a process that did not register `ou_app` / `ou_ai`'s live AI
//! investigation consumer can NEVER silently consume and falsely stamp `AIRun`
//! rows `Completed` (`#16420`).
//!
//! Shared PostgreSQL lifecycle helpers ([`is_hand_back_allowed`],
//! [`hand_back_ai_run`], and [`has_active_subject_lane_run`]) remain public so
//! `ou_app`'s `LiveAiInvestigationConsumer` reuses them directly.

use crate::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::Utc;
use sqlx::PgPool;
use tokio::sync::watch;
use uuid::Uuid;

/// Queue-level handler name registered on `QueueName::AIInvestigation`.
pub const AI_INVESTIGATION_HANDLER_NAME: &str = "AIInvestigation";
/// Explicit job name matching `InvestigationQueue.ts` (`RUN_JOB_NAME`).
pub const RUN_AI_INVESTIGATION_JOB_NAME: &str = "RunAIInvestigation";

/// Fail-closed error returned by the default [`AiInvestigationConsumer`] when
/// `ou_app` / `ou_ai` did not wire the live investigation executor.
pub const AI_INVESTIGATION_NOT_REGISTERED_MESSAGE: &str =
    "AI_INVESTIGATION is run by ou_app/ou_ai, which this process did not register.";

/// Run types that must NEVER be handed back to `Queued` on shutdown because
/// their external side effects are not fenced by attempt count.
pub const RUNS_NEVER_HANDED_BACK: [&str; 2] = ["RemediationExecution", "SecurityCaseResponse"];

/// How often a run may be handed back (`MAX_INVESTIGATION_HAND_BACKS`): one that takes its servers
/// down would else go from one to the next for ever.
const MAX_HAND_BACKS: i32 = 3;

/// Returns `true` when `run_type` may be handed back from `Running` to `Queued`
/// during graceful shutdown.
pub fn is_hand_back_allowed(run_type: &str) -> bool {
    !RUNS_NEVER_HANDED_BACK.contains(&run_type)
}

/// Atomically hands an in-flight `AIRun` back to `Queued` without penalizing its
/// retry budget (`handedBackCount = COALESCE(handedBackCount, 0) + 1`), saying
/// why.
///
/// Returns `Ok(false)` when `run_type` is in [`RUNS_NEVER_HANDED_BACK`], the
/// run is no longer `Running` at `expected_attempt`, or it was handed back
/// three times already: that one stays until it is found silent,
/// which counts the attempt.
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
               "codeFixRecommendation" = 'NotRecommended',
               "errorMessage" = $4,
               "retryAt" = $3,
               "updatedAt" = $3,
               "version" = "version" + 1
           WHERE "_id" = $1
             AND "status" = 'Running'
             AND "attemptCount" = $2
             AND COALESCE("handedBackCount", 0) < $5
             AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(expected_attempt)
    .bind(now)
    .bind(format!(
        "Attempt {expected_attempt} was handed back to the queue because the server running it shut down."
    ))
    .bind(MAX_HAND_BACKS)
    .execute(pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected() == 1)
}

/// Returns `true` when another `AIRun` (excluding `run_id`) is currently
/// `Running` on the same incident, alert, security-case, or AI-insight lane.
pub async fn has_active_subject_lane_run(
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

/// Fail-closed placeholder consumer for `QueueName::AIInvestigation`.
///
/// The full server binary (`ou-app`) overrides this registration with
/// `LiveAiInvestigationConsumer`. If a process calls
/// [`crate::consumers::register_queue_consumers`] without registering `ou-ai`,
/// this handler rejects every job with [`HandlerError::Failed`] instead of
/// falsely marking `AIRun` rows `Completed`.
#[derive(Debug, Clone, Default)]
pub struct AiInvestigationConsumer;

impl AiInvestigationConsumer {
    /// Creates a fail-closed [`AiInvestigationConsumer`].
    pub fn new(_deps: ExecutorDeps, _shutdown_begun: watch::Receiver<bool>) -> Self {
        Self
    }
}

#[async_trait]
impl WorkerJobHandler for AiInvestigationConsumer {
    async fn run(&self, _ctx: WorkerJobContext) -> Result<(), HandlerError> {
        Err(HandlerError::Failed(
            AI_INVESTIGATION_NOT_REGISTERED_MESSAGE.to_string(),
        ))
    }
}
