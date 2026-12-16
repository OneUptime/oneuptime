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
//! what never fits.

use ou_db_pg::server_products::{ProductKey, ServerProducts};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::service::ProjectLlm;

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

/// Node's words for a budget that could not be read, as the record keeps them.
pub const BUDGET_CHECK_FAILED_REASON: &str = "The system could not check the daily AI token limit, so it did not queue an investigation that might go over it.";

/// Why automatic AI work about a record is not queued at all (an
/// `InvestigationNotStartedCode` of Node's `InvestigationQueue.enqueue`). The record keeps it
/// as its `aiInvestigationDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueingSkip {
    /// The code, such as [`PROJECT_DAILY_LIMIT_REACHED`].
    pub code: &'static str,
    /// What the record says about it.
    pub reason: String,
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
}

impl QueuedAiRun {
    /// The run `id`, or `None` when there is no such run.
    pub async fn load(pool: &PgPool, id: Uuid) -> Result<Option<Self>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "runType",
                      "triggeredByIncidentId", "triggeredByAlertId", "followUpForAlertId",
                      "triggeredByTelemetryExceptionId", "triggeredByAiInsightId",
                      "triggeredBySecurityCaseId", "triggeredByDataSecurityIssueId",
                      "codeTaskId", "codeRepositoryId"
                 FROM "AIRun"
                WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(Self {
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
        }))
    }

    /// The products the run works on (`getProductsOfAIRun`): a switched-off product's data
    /// does not change, not even by OneUptime AI.
    pub fn products(&self) -> Vec<ProductKey> {
        let mut products: Vec<ProductKey> = match self.run_type.as_str() {
            // A conversation with OneUptime AI: Ask AI's, or the investigation box's.
            "Chat" => vec![ProductKey::AIChat],
            // A pull request in one of Code's repositories.
            "CodeFix" => vec![ProductKey::Code],
            // The runbook that fits, picked from Runbooks'.
            "RemediationPlan" => vec![ProductKey::Runbooks],
            _ => Vec::new(),
        };
        let mut add = |product: ProductKey, when: bool| {
            if when && !products.contains(&product) {
                products.push(product);
            }
        };
        add(ProductKey::Incidents, self.incident_id.is_some());
        add(
            ProductKey::Alerts,
            self.alert_id.is_some() || self.follow_up_for_alert_id.is_some(),
        );
        add(
            ProductKey::Exceptions,
            self.telemetry_exception_id.is_some(),
        );
        add(ProductKey::AIInsights, self.insight_id.is_some());
        add(ProductKey::SecurityEvents, self.security_case_id.is_some());
        add(
            ProductKey::DataSecurity,
            self.data_security_issue_id.is_some(),
        );
        add(
            ProductKey::Code,
            self.code_task_id.is_some() || self.code_repository_id.is_some(),
        );
        products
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
