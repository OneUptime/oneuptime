//! When a queued OneUptime AI run may start (Node's `InvestigationQueue.passesClaimGates`,
//! #14466). The run waits in these cases:
//! - it works on a product that is switched off on the server;
//! - its lane (incidents', alerts', or work about neither) already runs as many
//!   investigations as the project allows. Background work (insight triage, security cases,
//!   remediation) also leaves one slot free for the investigations a paged person waits for;
//! - the lane's daily autonomous token budget is used up, or the project's own daily AI limit
//!   is reached.
//!
//! A run that may not start yet stays `Queued`. The queue's poller sends it again, and expires
//! what never fits ([`process_queued_runs`]); a run that waits only for a free worker is taken at
//! its turn ([`send_to_workers`]). One whose server went silent is queued again or ended
//! ([`settle_stale_runs`]). Once an incident's or alert's investigation is over, whatever came of
//! it, the rules that fix it go on ([`hand_off_settled_investigation`]).

mod turns;

pub use turns::{move_up, send_to_workers};

use ou_runtime::job_failures::one_failed;
use std::future::Future;

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, PgPool, Row};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::ai_rules::RuleEntity;
use crate::fix_rules::{
    evaluate_rules_for_alert, evaluate_rules_for_incident, is_product_off, RuleEvaluationOutcome,
};
use crate::investigation_coverage::parse_covered_alert_ids;
use crate::run_attempts::{record_attempt_end, MAX_ATTEMPTS};
use crate::service::ProjectLlm;
use crate::usage::AutonomousBudgetStatus;

/// The code a record keeps when its investigation was not queued because the lane's daily
/// autonomous token budget was used up (`daily_budget_exhausted`).
pub const DAILY_BUDGET_EXHAUSTED: &str = "daily_budget_exhausted";

/// The code a record keeps when that budget could not be read (`budget_check_failed`):
/// nothing is queued that might go over it.
pub const BUDGET_CHECK_FAILED: &str = "budget_check_failed";

/// The code a record keeps when the project had reached one of its own daily AI limits
/// (`project_daily_limit_reached`). After midnight UTC, the limit catch-up queues the record
/// if it is still open.
pub const PROJECT_DAILY_LIMIT_REACHED: &str = "project_daily_limit_reached";

/// The code of a project that has no LLM provider its AI could use (`provider_missing`).
pub const PROVIDER_MISSING: &str = "provider_missing";

/// The code of a project without the AI credits OneUptime's provider takes
/// (`insufficient_ai_balance`).
pub const INSUFFICIENT_AI_BALANCE: &str = "insufficient_ai_balance";

/// Node's words for a budget that could not be read, as the record keeps them.
pub const BUDGET_CHECK_FAILED_REASON: &str = "The system could not check the daily AI token limit, so it did not queue an investigation that might go over it.";

/// Why automatic AI work about a record is not queued at all (an
/// `InvestigationNotStartedCode` of Node's `InvestigationQueue.enqueue`). The record keeps it
/// as its `aiInvestigationDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueingSkip {
    /// The code, such as [`PROJECT_DAILY_LIMIT_REACHED`].
    pub code: &'static str,
    /// What the server says about it.
    pub reason: String,
    /// The lane's daily token limit, when it is what was reached.
    pub budget: Option<AutonomousBudgetStatus>,
}

/// The fewest investigations a cap lets a lane run at once
/// (`MIN_AI_MAX_CONCURRENT_INVESTIGATIONS`). Pausing has its own switches, so a cap of 0 reads
/// as 1 rather than as "never run".
pub const MIN_AI_MAX_CONCURRENT_INVESTIGATIONS: u64 = 1;

/// The slots of a lane's cap that background work leaves to investigations
/// (`INSIGHT_TRIAGE_RESERVED_SLOTS`).
pub const BACKGROUND_RESERVED_SLOTS: u64 = 1;

/// What a run that belongs to an incident and an alert at once is told: it is never counted or
/// claimed.
pub const BOTH_SUBJECTS_WAIT_REASON: &str = "A run cannot belong to both an incident and an alert.";

/// How many investigations one lane may run at once, from the project's stored value
/// (`AIWorkloadLimits.getMaxConcurrentInvestigations`). `None` means no cap. A set value is
/// rounded down and is at least `MIN_AI_MAX_CONCURRENT_INVESTIGATIONS`, with no ceiling.
pub fn max_concurrent_investigations(value: Option<f64>) -> Option<u64> {
    let configured = value.filter(|value| value.is_finite())?;
    Some(
        configured
            .floor()
            .max(MIN_AI_MAX_CONCURRENT_INVESTIGATIONS as f64) as u64,
    )
}

/// The lane of a run: all incidents share the incident cap, all alerts share the alert cap, and
/// work about neither has no cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueLane {
    /// Work about an incident.
    Incident,
    /// Work about an alert.
    Alert,
    /// Work about neither (insight triage, a security case).
    Subjectless,
}

impl QueueLane {
    fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
            Self::Subjectless => "subjectless",
        }
    }
}

/// A queued run, as its claim gates read it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueuedAiRun {
    /// The run.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its `runType` (`Investigation`, `RemediationPlan`, ...).
    pub run_type: String,
    /// The incident it works on.
    pub incident_id: Option<Uuid>,
    /// The alert it works on.
    pub alert_id: Option<Uuid>,
    /// The alert it follows up.
    pub follow_up_for_alert_id: Option<Uuid>,
    /// The exception it works on.
    pub telemetry_exception_id: Option<Uuid>,
    /// The AI insight it triages.
    pub insight_id: Option<Uuid>,
    /// The security case it works.
    pub security_case_id: Option<Uuid>,
    /// The Data Security issue it works on.
    pub data_security_issue_id: Option<Uuid>,
    /// The code task it belongs to.
    pub code_task_id: Option<Uuid>,
    /// The repository it opens a pull request in.
    pub code_repository_id: Option<Uuid>,
    /// How many times a worker claimed it.
    pub claims: i32,
}

/// The columns [`QueuedAiRun::of_row`] reads, of `"AIRun" run`.
const QUEUED_RUN_COLUMNS: &str = r#"run."_id", run."projectId", run."runType",
    run."triggeredByIncidentId", run."triggeredByAlertId", run."followUpForAlertId",
    run."triggeredByTelemetryExceptionId", run."triggeredByAiInsightId",
    run."triggeredBySecurityCaseId", run."triggeredByDataSecurityIssueId",
    run."codeTaskId", run."codeRepositoryId", COALESCE(run."attemptCount", 0) AS "claims""#;

impl QueuedAiRun {
    /// The run `id`, or `None` when there is no such run.
    pub async fn load(pool: &PgPool, id: Uuid) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query(AssertSqlSafe(format!(
            r#"SELECT {QUEUED_RUN_COLUMNS} FROM "AIRun" run
                WHERE run."_id" = $1 AND run."deletedAt" IS NULL"#
        )))
        .bind(id)
        .fetch_optional(pool)
        .await?
        .map(|row| Self::of_row(&row))
        .transpose()
    }

    /// A row of [`QUEUED_RUN_COLUMNS`].
    fn of_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            run_type: row
                .try_get::<Option<String>, _>("runType")?
                .unwrap_or_default(),
            incident_id: row.try_get("triggeredByIncidentId")?,
            alert_id: row.try_get("triggeredByAlertId")?,
            follow_up_for_alert_id: row.try_get("followUpForAlertId")?,
            telemetry_exception_id: row.try_get("triggeredByTelemetryExceptionId")?,
            insight_id: row.try_get("triggeredByAiInsightId")?,
            security_case_id: row.try_get("triggeredBySecurityCaseId")?,
            data_security_issue_id: row.try_get("triggeredByDataSecurityIssueId")?,
            code_task_id: row.try_get("codeTaskId")?,
            code_repository_id: row.try_get("codeRepositoryId")?,
            claims: row.try_get("claims")?,
        })
    }

    /// The products the run works on (`getProductsOfAIRun`): a switched-off product's data
    /// does not change, not even by OneUptime AI.
    pub fn products(&self) -> Vec<ProductKey> {
        crate::hooks::ai_run::products_of_ai_run(&self.run_type, |column| match column {
            "triggeredByIncidentId" => self.incident_id.is_some(),
            "triggeredByAlertId" => self.alert_id.is_some(),
            "followUpForAlertId" => self.follow_up_for_alert_id.is_some(),
            "triggeredByTelemetryExceptionId" => self.telemetry_exception_id.is_some(),
            "triggeredByAiInsightId" => self.insight_id.is_some(),
            "triggeredBySecurityCaseId" => self.security_case_id.is_some(),
            "triggeredByDataSecurityIssueId" => self.data_security_issue_id.is_some(),
            "codeTaskId" => self.code_task_id.is_some(),
            "codeRepositoryId" => self.code_repository_id.is_some(),
            _ => false,
        })
    }

    /// The run's lane.
    pub fn lane(&self) -> QueueLane {
        match (self.incident_id, self.alert_id) {
            (Some(_), _) => QueueLane::Incident,
            (None, Some(_)) => QueueLane::Alert,
            (None, None) => QueueLane::Subjectless,
        }
    }

    /// Whether the run is background work (`isBackgroundRun`): insight triage, security
    /// cases, remediation plans and executions. A burst of detections opens a burst of these,
    /// so they leave a slot to the investigations a paged person waits for.
    pub fn is_background(&self) -> bool {
        self.insight_id.is_some()
            || self.security_case_id.is_some()
            || matches!(
                self.run_type.as_str(),
                "RemediationPlan" | "RemediationExecution"
            )
    }
}

/// How long a queued run is of use, in minutes (`QUEUE_TTL_MINUTES`): an analysis later than
/// that comes too late.
pub const QUEUE_TTL_MINUTES: i64 = 30;
/// How long a running run may go without saying it is alive, in minutes
/// (`RUN_HEARTBEAT_TIMEOUT_MINUTES`): longer than its longest silent step, one model call.
pub const HEARTBEAT_TIMEOUT_MINUTES: i64 = 12;
/// How many runs the poller reads at once, and how many times a minute (`POLLER_BATCH_SIZE`,
/// `POLLER_BATCHES_PER_TICK`).
const POLLER_BATCH_SIZE: i64 = 10;
const POLLER_BATCHES_PER_TICK: usize = 5;
/// How many expired or silent runs one pass settles.
const SETTLE_BATCH_SIZE: i64 = 100;
/// The kinds of run the queue holds, expires and sends to the workers (`QUEUED_RUN_TYPES`).
const QUEUED_RUN_TYPES: [&str; 4] = [
    "Investigation",
    "RemediationPlan",
    "RemediationExecution",
    "SecurityCaseResponse",
];

/// Lets another server begin `run` anew at once, which this one claimed and handed back as it shuts
/// down (`handBack`). Called once nothing of that attempt is at work any more: the activity then
/// says why it ended, and its open steps with it, after all it wrote.
pub async fn begin_elsewhere(pool: &PgPool, run: &QueuedAiRun) {
    record_attempt_end(
        pool,
        run.project_id,
        run.id,
        "AttemptEnded",
        json!({ "outcome": "HandedBack", "failureKind": "ServerStopped" }),
    )
    .await;
    // Unsent, it is sent within a minute, as every run that waits is.
    if let Err(error) = send_to_workers(pool, run).await {
        tracing::error!(run_id = %run.id, "AI: could not send a run that was handed back to the workers: {error}");
    }
}

/// Lets the rules that fix an incident or an alert go on once the investigation `run_id` of it
/// is over, however it ended (`handOffSettledInvestigationToRemediation`), and those that fix
/// the alerts it covers. They did not wait for a follow-up check, nor for an investigation a rule
/// made wait: those ran when the record was created. An alert that joined such a run waited for
/// it all the same. Nobody asks them about a record of a product the server has switched off.
/// What the rules decided about the run's own record, when they were asked.
pub async fn hand_off_settled_investigation(
    pool: &PgPool,
    run_id: Uuid,
) -> Option<RuleEvaluationOutcome> {
    type SettledRun = (Uuid, Option<Uuid>, Option<Uuid>, Option<Value>, bool);
    let failed = |error: String| {
        tracing::error!(%run_id, "AI: could not ask the rules that fix what was investigated: {error}");
    };
    let run: Result<Option<SettledRun>, sqlx::Error> = sqlx::query_as(
        r#"SELECT "projectId", "triggeredByIncidentId", "triggeredByAlertId", "coveredAlertIds",
                  COALESCE("ruleWaitMinutes", 0) > 0
             FROM "AIRun"
            WHERE "_id" = $1 AND "runType" = 'Investigation' AND "deletedAt" IS NULL
              AND "followUpForAlertId" IS NULL"#,
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await;
    let (project_id, incident, alert, covered, has_waited) = match run {
        Ok(run) => run?,
        Err(error) => {
            failed(error.to_string());
            return None;
        }
    };
    let entity = match incident {
        Some(_) => RuleEntity::Incident,
        None => RuleEntity::Alert,
    };
    let is_asked = !has_waited && !is_product_off(pool, entity).await;
    let asked = match (incident, alert) {
        _ if !is_asked => None,
        (Some(incident), _) => Some(evaluate_rules_for_incident(pool, project_id, incident).await),
        (None, Some(alert)) => Some(evaluate_rules_for_alert(pool, project_id, alert).await),
        (None, None) => None,
    };
    let mut covered = parse_covered_alert_ids(covered.as_ref());
    if !covered.is_empty() && is_product_off(pool, RuleEntity::Alert).await {
        covered.clear();
    }
    for covered_alert_id in covered {
        if let Err(error) = evaluate_rules_for_alert(pool, project_id, covered_alert_id).await {
            tracing::error!(
                %run_id,
                %covered_alert_id,
                "AI: could not ask the rules that fix a covered alert: {error}"
            );
            one_failed("covered alerts", &error);
        }
    }
    asked?.map_err(failed).ok()
}

/// Expires the runs queued past their use, and sends every run that is due to the workers again
/// (`processQueuedRuns`): one whose job was lost, one a cap or a budget held back, a later
/// attempt. A run whose job still waits for a worker is left to its turn, however long it waits:
/// nothing but the server holds it back. How many were expired or sent.
pub async fn process_queued_runs(pool: &PgPool) -> Result<u64, String> {
    let failed = |error: sqlx::Error| format!("could not read the queued AI runs: {error}");
    let now = Utc::now();
    let has_job = turns::has_job();
    // A run that went back to the queue counts its time there from then.
    let expired: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
        r#"UPDATE "AIRun"
              SET "status" = 'Cancelled', "codeFixRecommendation" = 'NotRecommended',
                  "completedAt" = now(), "updatedAt" = now(), "version" = "version" + 1,
                  "errorMessage" = $3
            WHERE "_id" IN (
                      SELECT run."_id" FROM "AIRun" run
                       WHERE run."status" = 'Queued' AND run."runType" = ANY($1)
                         AND run."createdAt" < $2
                         AND (run."retryAt" IS NULL OR run."retryAt" < $2)
                         AND run."deletedAt" IS NULL AND NOT {has_job}
                       ORDER BY run."createdAt" ASC, run."_id" ASC LIMIT $4)
              AND "status" = 'Queued'
        RETURNING "_id""#
    )))
    .bind(&QUEUED_RUN_TYPES[..])
    .bind(now - Duration::minutes(QUEUE_TTL_MINUTES))
    .bind(format!("Expired in the investigation queue after {QUEUE_TTL_MINUTES} minutes — a first-pass analysis this late would no longer be useful. The project may have been at a concurrency cap or daily token limit it set."))
    .bind(SETTLE_BATCH_SIZE)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    for run_id in &expired {
        hand_off_settled_investigation(pool, *run_id).await;
    }
    move_up(pool, None).await;

    // The oldest runs first, then the oldest of the projects no batch has reached yet: one
    // project's backlog never hides another's runs.
    let mut sent = 0;
    let mut projects_reached: Vec<Uuid> = Vec::new();
    for _ in 0..POLLER_BATCHES_PER_TICK {
        let due = sqlx::query(AssertSqlSafe(format!(
            r#"SELECT {QUEUED_RUN_COLUMNS} FROM "AIRun" run
                WHERE run."status" = 'Queued' AND run."runType" = ANY($1)
                  AND run."deletedAt" IS NULL
                  AND (run."retryAt" IS NULL OR run."retryAt" <= $2)
                  AND run."projectId" <> ALL($3) AND NOT {has_job}
                ORDER BY run."createdAt" ASC, run."_id" ASC LIMIT $4"#
        )))
        .bind(&QUEUED_RUN_TYPES[..])
        .bind(now)
        .bind(&projects_reached)
        .bind(POLLER_BATCH_SIZE)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        let is_last = due.len() < usize::try_from(POLLER_BATCH_SIZE).unwrap_or(usize::MAX);
        for row in &due {
            let run = QueuedAiRun::of_row(row).map_err(failed)?;
            match send_to_workers(pool, &run).await {
                Ok(()) => sent += 1,
                Err(error) => {
                    tracing::error!(run_id = %run.id, "AI: could not send a queued run to the workers: {error}");
                    one_failed("AI runs", &error);
                }
            }
            projects_reached.push(run.project_id);
        }
        if is_last {
            break;
        }
    }
    Ok(sent + u64::try_from(expired.len()).unwrap_or(0))
}

/// Settles the runs whose server went silent (`AIChat:TimeoutStuckRuns`, without code fixes,
/// whose Runner is settled on its own): queued work is tried again while it has attempts left,
/// and ends otherwise; an answer being written ends, saying why. How many were settled.
pub async fn settle_stale_runs(pool: &PgPool) -> Result<u64, String> {
    let failed = |error: sqlx::Error| format!("could not settle the silent AI runs: {error}");
    let silent = sqlx::query(
        r#"SELECT "_id", "projectId", "runType", "lastHeartbeatAt",
                  COALESCE("attemptCount", 0) AS "attemptCount",
                  COALESCE("handedBackCount", 0) AS "handedBackCount"
             FROM "AIRun"
            WHERE "status" = 'Running' AND "runType" <> 'CodeFix' AND "deletedAt" IS NULL
              AND COALESCE("lastHeartbeatAt", "startedAt", "createdAt") < $1
            ORDER BY "_id" LIMIT $2"#,
    )
    .bind(Utc::now() - Duration::minutes(HEARTBEAT_TIMEOUT_MINUTES))
    .bind(SETTLE_BATCH_SIZE)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    let mut settled = 0;
    for row in silent {
        let run = SilentRun {
            id: row.try_get("_id").map_err(failed)?,
            project_id: row.try_get("projectId").map_err(failed)?,
            last_heartbeat_at: row.try_get("lastHeartbeatAt").map_err(failed)?,
            attempt_count: row.try_get("attemptCount").map_err(failed)?,
            handed_back_count: row.try_get("handedBackCount").map_err(failed)?,
        };
        let run_type: Option<String> = row.try_get("runType").map_err(failed)?;
        let is_queued_work =
            run_type.is_some_and(|run_type| QUEUED_RUN_TYPES.contains(&run_type.as_str()));
        let is_settled = if is_queued_work {
            run.requeue_or_mark_stale(pool).await
        } else {
            run.end_answer(pool).await
        };
        if is_settled.map_err(failed)? {
            settled += 1;
        }
    }
    Ok(settled)
}

/// Says that a run is alive for as long as it is held: it ends with the attempt at the run,
/// whether that comes to its end, is dropped or panics. One that went on alone would keep the run
/// from [`settle_stale_runs`] for good.
#[derive(Debug)]
pub(crate) struct Heartbeat(JoinHandle<()>);

impl Heartbeat {
    /// Sends `beats` in a task of its own, so that a slow step of the run does not hold them up.
    pub(crate) fn start(beats: impl Future<Output = ()> + Send + 'static) -> Self {
        Self(ou_runtime::requests::spawn(beats))
    }
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A running run nothing was heard of for too long, as it was read.
struct SilentRun {
    id: Uuid,
    project_id: Uuid,
    last_heartbeat_at: Option<DateTime<Utc>>,
    attempt_count: i32,
    handed_back_count: i32,
}

impl SilentRun {
    /// Moves the run on, only while it is the attempt that was read and still silent.
    async fn move_to(
        &self,
        pool: &PgPool,
        status: &str,
        message: &str,
    ) -> Result<bool, sqlx::Error> {
        let clipped: String = message.chars().take(500).collect();
        let moved = sqlx::query(
            r#"UPDATE "AIRun"
                  SET "status" = $4::text, "errorMessage" = $5,
                      "codeFixRecommendation" = 'NotRecommended',
                      "retryAt" = CASE WHEN $4 = 'Queued' THEN now() ELSE "retryAt" END,
                      "completedAt" = CASE WHEN $4 = 'Queued' THEN NULL ELSE now() END,
                      "updatedAt" = now(), "version" = "version" + 1
                WHERE "_id" = $1 AND "status" = 'Running' AND COALESCE("attemptCount", 0) = $2
                  AND "lastHeartbeatAt" IS NOT DISTINCT FROM $3"#,
        )
        .bind(self.id)
        .bind(self.attempt_count)
        .bind(self.last_heartbeat_at)
        .bind(status)
        .bind(clipped)
        .execute(pool)
        .await?;
        Ok(moved.rows_affected() > 0)
    }

    /// `requeueOrMarkStale`. Work that changes things outside OneUptime is tried again too: it
    /// writes down each change before it makes it, and settles what it finds made.
    async fn requeue_or_mark_stale(&self, pool: &PgPool) -> Result<bool, sqlx::Error> {
        let attempt = self.attempt_count.saturating_sub(self.handed_back_count);
        if attempt < MAX_ATTEMPTS {
            let message = format!(
                "Attempt {} stopped reporting progress (the server processing it may have restarted) and the run was requeued.",
                self.attempt_count
            );
            if self.move_to(pool, "Queued", &message).await? {
                // The silent attempt cannot say so itself: its steps end here.
                record_attempt_end(
                    pool,
                    self.project_id,
                    self.id,
                    "AttemptEnded",
                    json!({
                        "outcome": "Stalled", "failureKind": "ServerStopped",
                        "attempt": attempt, "maxAttempts": MAX_ATTEMPTS,
                    }),
                )
                .await;
                return Ok(true);
            }
        }
        const STALE: &str = "The run stopped reporting progress and was marked as stale after exhausting its retry attempts. The server processing it may have restarted.";
        if !self.move_to(pool, "Stale", STALE).await? {
            return Ok(false);
        }
        let attempts = attempt.max(1);
        record_attempt_end(
            pool,
            self.project_id,
            self.id,
            "RunFailed",
            json!({
                "outcome": "GaveUp", "failureKind": "ServerStopped",
                "attempt": attempts, "maxAttempts": attempts,
            }),
        )
        .await;
        hand_off_settled_investigation(pool, self.id).await;
        Ok(true)
    }

    /// Ends an answer nobody writes any more, and the message it was written in.
    async fn end_answer(&self, pool: &PgPool) -> Result<bool, sqlx::Error> {
        const STALE: &str = "The run stopped reporting progress and was marked as stale. The server processing it may have restarted.";
        if !self.move_to(pool, "Stale", STALE).await? {
            return Ok(false);
        }
        sqlx::query(
            r#"UPDATE "AIConversationMessage"
                  SET "status" = 'Error', "updatedAt" = now(), "version" = "version" + 1,
                      "errorMessage" = 'This response was interrupted because the server processing it restarted. Please ask again.'
                WHERE "aiRunId" = $1 AND "status" = 'InProgress' AND "deletedAt" IS NULL"#,
        )
        .bind(self.id)
        .execute(pool)
        .await?;
        Ok(true)
    }
}

/// The running work of a lane that its cap counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct LaneRunning {
    /// Investigations, remediation plans and remediation executions.
    all: u64,
    /// Of those, the background ones: insight triage and remediation.
    background: u64,
}

/// Why `run` must stay queued for now, or `None` when it may be claimed. `Err` when a gate
/// cannot be read; the run then waits, as Node's gate errors do. The products are read from
/// `server_products` when the server has them.
pub async fn queued_run_must_wait(
    pool: &PgPool,
    server_products: Option<&ServerProducts>,
    project_llm: &dyn ProjectLlm,
    run: &QueuedAiRun,
) -> Result<Option<String>, String> {
    if run.incident_id.is_some() && run.alert_id.is_some() {
        tracing::error!(run_id = %run.id, "AI: leaving a run queued: {BOTH_SUBJECTS_WAIT_REASON}");
        return Ok(Some(BOTH_SUBJECTS_WAIT_REASON.to_string()));
    }

    // Nothing starts on a product switched off on the server; what never starts expires.
    if let Some(server_products) = server_products {
        if let Some(off) = server_products
            .first_off_of_server_work(&run.products())
            .await
        {
            return Ok(Some(format!(
                "{} is switched off on this server.",
                off.product.title()
            )));
        }
    }

    // Each subject lane has its own pool; work about neither has no setting, so no cap.
    let lane = run.lane();
    if lane != QueueLane::Subjectless {
        let stored: Option<Option<f64>> = sqlx::query_scalar(
            r#"SELECT CASE $2::text
                          WHEN 'incident' THEN "incidentAiMaxConcurrentInvestigations"::float8
                          ELSE "alertAiMaxConcurrentInvestigations"::float8
                      END
                 FROM "Project"
                WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(run.project_id)
        .bind(lane.as_str())
        .fetch_optional(pool)
        .await
        .map_err(|error| format!("could not read the project's concurrency cap: {error}"))?;
        if let Some(cap) = max_concurrent_investigations(stored.flatten()) {
            let running = lane_running(pool, run.project_id, lane).await?;
            if running.all >= cap {
                return Ok(Some(format!(
                    "{} investigations are already running in the {} lane (cap: {cap}).",
                    running.all,
                    lane.as_str()
                )));
            }
            // Background work, triage and remediation together, keeps a slot free.
            if run.is_background() {
                let background_cap = cap.saturating_sub(BACKGROUND_RESERVED_SLOTS).max(1);
                if running.background >= background_cap {
                    return Ok(Some(format!(
                        "{} background runs are already running in the {} lane (background cap: {background_cap} of {cap}).",
                        running.background,
                        lane.as_str()
                    )));
                }
            }
        }
    }

    project_llm
        .queued_work_must_wait(run.project_id, run.incident_id, run.alert_id)
        .await
        .map_err(|error| format!("could not read the project's AI budget: {error}"))
}

/// The running work of `lane` in the project that its cap counts.
async fn lane_running(
    pool: &PgPool,
    project_id: Uuid,
    lane: QueueLane,
) -> Result<LaneRunning, String> {
    let row = sqlx::query(
        r#"SELECT COUNT(*) AS "all",
                  COUNT(*) FILTER (
                      WHERE ("runType" = 'Investigation' AND "triggeredByAiInsightId" IS NOT NULL)
                         OR "runType" IN ('RemediationPlan', 'RemediationExecution')
                  ) AS "background"
             FROM "AIRun"
            WHERE "projectId" = $1
              AND "deletedAt" IS NULL
              AND "status" = 'Running'
              AND "runType" IN ('Investigation', 'RemediationPlan', 'RemediationExecution')
              AND CASE $2::text
                      WHEN 'incident' THEN "triggeredByIncidentId" IS NOT NULL
                                       AND "triggeredByAlertId" IS NULL
                      WHEN 'alert' THEN "triggeredByIncidentId" IS NULL
                                    AND "triggeredByAlertId" IS NOT NULL
                      ELSE "triggeredByIncidentId" IS NULL AND "triggeredByAlertId" IS NULL
                  END"#,
    )
    .bind(project_id)
    .bind(lane.as_str())
    .fetch_one(pool)
    .await
    .map_err(|error| format!("could not count the lane's running work: {error}"))?;
    let count = |name: &str| -> Result<u64, String> {
        let value: i64 = row
            .try_get(name)
            .map_err(|error| format!("could not count the lane's running work: {error}"))?;
        Ok(u64::try_from(value).unwrap_or(0))
    };
    Ok(LaneRunning {
        all: count("all")?,
        background: count("background")?,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::Heartbeat;

    /// How the attempt that holds a heartbeat ends.
    #[derive(Debug, Clone, Copy)]
    enum End {
        ByItself,
        CutOff,
        InAPanic,
    }

    #[tokio::test]
    async fn a_heartbeat_ends_with_its_attempt_however_that_ends() {
        for end in [End::ByItself, End::CutOff, End::InAPanic] {
            let beating = Arc::new(());
            let beats = Arc::clone(&beating);
            let attempt = tokio::spawn(async move {
                let _heartbeat = Heartbeat::start(async move {
                    let _beats = beats;
                    std::future::pending::<()>().await;
                });
                match end {
                    End::ByItself => {}
                    End::CutOff => std::future::pending().await,
                    End::InAPanic => std::panic::resume_unwind(Box::new("the model's answer")),
                }
            });
            if matches!(end, End::CutOff) {
                tokio::task::yield_now().await;
                assert_eq!(Arc::strong_count(&beating), 2, "{end:?}");
                attempt.abort();
            }
            let _ = attempt.await;
            for _ in 0..100 {
                tokio::task::yield_now().await;
            }
            assert_eq!(Arc::strong_count(&beating), 1, "{end:?}");
        }
    }

    #[tokio::test]
    async fn silent_run_move_to_clips_overlong_error_message_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = uuid::Uuid::new_v4();
        let run_id = uuid::Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'SilentRunProj', $2)"#,
        )
        .bind(project_id)
        .bind(format!("sr-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "attemptCount")
               VALUES ($1, 1, $2, 'Investigation', 'Running', 1)"#,
        )
        .bind(run_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let silent = super::SilentRun {
            id: run_id,
            project_id,
            last_heartbeat_at: None,
            attempt_count: 1,
            handed_back_count: 0,
        };
        let long_msg = "s".repeat(700);
        assert!(silent.move_to(&pool, "Stale", &long_msg).await?);
        let (status, stored): (String, Option<String>) =
            sqlx::query_as(r#"SELECT "status", "errorMessage" FROM "AIRun" WHERE "_id" = $1"#)
                .bind(run_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(status, "Stale");
        assert_eq!(stored.as_deref(), Some("s".repeat(500).as_str()));
        Ok(())
    }
}
