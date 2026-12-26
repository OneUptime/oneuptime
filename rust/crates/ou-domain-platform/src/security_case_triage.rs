//! Automatic and manual OneUptime AI triage of security cases, matching Node's
//! `Common/Server/Utils/AI/Security/SecurityCaseTriage.ts`.
//!
//! When a detection opens a new case (and is not a setup test), a job written with the case
//! ([`crate::security_case_follow_ups`]) runs `triage_new_case`: it checks the project's AI
//! switches, LLM provider, AI credits / daily limits, and active runs, then records a `Queued`
//! `AIRun` (`runType = 'Investigation'`, `triggeredBySecurityCaseId`) and enqueues it onto the
//! `AIInvestigation` worker queue (`ou_ai::run_queue::send_to_workers`).

use chrono::{DateTime, Datelike, Utc};
use ou_ai::run_queue::send_to_workers;
use ou_ai::{ProjectLlm, QueuedAiRun};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Why OneUptime AI could not start triaging a security case (`SecurityCaseTriageNotStartedCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriageNotStartedCode {
    /// `Project.enableAi === false`.
    AiDisabled,
    /// `Project.enableAutomaticSecurityCaseTriage !== true` (automatic path only).
    AutomaticTriageDisabled,
    /// No LLM provider configured for the project or globally.
    ProviderMissing,
    /// OneUptime-hosted provider without sufficient AI credits.
    InsufficientAiBalance,
    /// Project reached its daily AI token or spend limit.
    ProjectDailyLimitReached,
    /// A triage run is already `Queued` or `Running` for this case.
    AlreadyTriaging,
    /// Cost gate or enqueue refused / failed to queue the run.
    NotEnqueued,
    /// Could not read eligibility settings.
    EligibilityCheckFailed,
}

impl TriageNotStartedCode {
    /// Exact Node wire code string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AiDisabled => "ai_disabled",
            Self::AutomaticTriageDisabled => "automatic_triage_disabled",
            Self::ProviderMissing => "provider_missing",
            Self::InsufficientAiBalance => "insufficient_ai_balance",
            Self::ProjectDailyLimitReached => "project_daily_limit_reached",
            Self::AlreadyTriaging => "already_triaging",
            Self::NotEnqueued => "not_enqueued",
            Self::EligibilityCheckFailed => "eligibility_check_failed",
        }
    }

    /// Exact English explanation (`SECURITY_CASE_TRIAGE_NOT_STARTED_MESSAGES`).
    pub const fn message(self) -> &'static str {
        match self {
            Self::AiDisabled => {
                "AI is turned off for this project. Turn it on in Project Settings → AI → AI Features."
            }
            Self::AutomaticTriageDisabled => {
                "Triaging new cases automatically is turned off for this project."
            }
            Self::ProviderMissing => {
                "No LLM provider is set up for OneUptime AI. Add one in Project Settings → AI → LLM Providers."
            }
            Self::InsufficientAiBalance => {
                "The project is out of AI credits. Add credits in Project Settings → AI → AI Credits."
            }
            Self::ProjectDailyLimitReached => {
                "The project reached its daily AI limit. OneUptime AI starts again at midnight UTC."
            }
            Self::AlreadyTriaging => "OneUptime AI is already triaging this case.",
            Self::NotEnqueued => {
                "OneUptime AI could not start the triage right now. Try again in a few minutes."
            }
            Self::EligibilityCheckFailed => {
                "OneUptime AI could not check whether it can triage this case. Try again in a few minutes."
            }
        }
    }
}

/// Outcome of attempting to start a security case triage (`SecurityCaseTriageStartResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriageStartResult {
    /// Triage was queued as `AIRun` `run_id`.
    Started {
        /// The newly created `AIRun._id`.
        run_id: Uuid,
    },
    /// Triage was not started, with the reason code.
    NotStarted {
        /// Why it did not start.
        code: TriageNotStartedCode,
    },
}

fn is_same_utc_day(a: DateTime<Utc>, b: DateTime<Utc>) -> bool {
    a.year() == b.year() && a.month() == b.month() && a.day() == b.day()
}

/// Checks why OneUptime AI cannot triage a security case of `project_id` right now
/// (`SecurityCaseTriage.getNotStartedReason`).
pub async fn get_not_started_reason(
    pool: &PgPool,
    project_llm: Option<&dyn ProjectLlm>,
    project_id: Uuid,
    automatic: bool,
) -> Option<TriageNotStartedCode> {
    let row = match sqlx::query(
        r#"SELECT "enableAi", "enableAutomaticSecurityCaseTriage",
                  "aiDailyTokenLimitReachedAt", "aiDailySpendLimitReachedAt"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return Some(TriageNotStartedCode::EligibilityCheckFailed),
        Err(error) => {
            tracing::error!(%project_id, error = %error, "AI: could not check whether project can triage security cases");
            return Some(TriageNotStartedCode::EligibilityCheckFailed);
        }
    };

    let enable_ai: Option<bool> = row.try_get("enableAi").ok().flatten();
    if enable_ai == Some(false) {
        return Some(TriageNotStartedCode::AiDisabled);
    }

    let enable_auto: Option<bool> = row
        .try_get("enableAutomaticSecurityCaseTriage")
        .ok()
        .flatten();
    if automatic && enable_auto != Some(true) {
        return Some(TriageNotStartedCode::AutomaticTriageDisabled);
    }

    if let Some(llm) = project_llm {
        match llm.automatic_work_blocker(project_id, None).await {
            Ok(Some("provider_missing")) => return Some(TriageNotStartedCode::ProviderMissing),
            Ok(Some("insufficient_ai_balance")) => {
                return Some(TriageNotStartedCode::InsufficientAiBalance);
            }
            Ok(Some("project_daily_limit_reached")) => {
                return Some(TriageNotStartedCode::ProjectDailyLimitReached);
            }
            Ok(Some(_)) => return Some(TriageNotStartedCode::EligibilityCheckFailed),
            Ok(None) => {}
            Err(error) => {
                tracing::error!(%project_id, error = %error, "AI: could not check LLM provider or balance for security case triage");
                return Some(TriageNotStartedCode::EligibilityCheckFailed);
            }
        }
    } else {
        // Direct DB fallback when no ProjectLlm trait object was injected (e.g. unit/PG worker tests).
        let has_provider: bool = match sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "LlmProvider"
                   WHERE "deletedAt" IS NULL
                     AND ("projectId" = $1 OR COALESCE("isGlobalLlm", FALSE) = TRUE)
               )"#,
        )
        .bind(project_id)
        .fetch_one(pool)
        .await
        {
            Ok(exists) => exists,
            Err(error) => {
                tracing::error!(%project_id, error = %error, "AI: could not check LlmProvider for security case triage");
                return Some(TriageNotStartedCode::EligibilityCheckFailed);
            }
        };
        if !has_provider {
            return Some(TriageNotStartedCode::ProviderMissing);
        }

        let now = Utc::now();
        let token_limit_at: Option<DateTime<Utc>> =
            row.try_get("aiDailyTokenLimitReachedAt").ok().flatten();
        let spend_limit_at: Option<DateTime<Utc>> =
            row.try_get("aiDailySpendLimitReachedAt").ok().flatten();
        if token_limit_at.is_some_and(|at| is_same_utc_day(at, now))
            || spend_limit_at.is_some_and(|at| is_same_utc_day(at, now))
        {
            return Some(TriageNotStartedCode::ProjectDailyLimitReached);
        }
    }

    None
}

/// Finds an active (`Queued` or `Running`) triage `AIRun` for `security_case_id`
/// (`SecurityCaseTriage.findActiveRun`).
pub async fn find_active_run(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
) -> Result<Option<Uuid>, String> {
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "AIRun"
           WHERE "projectId" = $1
             AND "runType" = 'Investigation'
             AND "triggeredBySecurityCaseId" = $2
             AND "status" IN ('Queued', 'Running')
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(security_case_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| format!("Could not read active security case triage run: {err}"))
}

/// Starts a security case triage run (`SecurityCaseTriage.start`).
pub async fn start_triage(
    pool: &PgPool,
    project_llm: Option<&dyn ProjectLlm>,
    project_id: Uuid,
    security_case_id: Uuid,
    automatic: bool,
) -> TriageStartResult {
    if let Some(code) = get_not_started_reason(pool, project_llm, project_id, automatic).await {
        return TriageStartResult::NotStarted { code };
    }

    match find_active_run(pool, project_id, security_case_id).await {
        Ok(Some(_)) => {
            return TriageStartResult::NotStarted {
                code: TriageNotStartedCode::AlreadyTriaging,
            };
        }
        Ok(None) => {}
        Err(error) => {
            tracing::error!(%project_id, %security_case_id, error = %error, "AI: could not check active triage runs");
            return TriageStartResult::NotStarted {
                code: TriageNotStartedCode::EligibilityCheckFailed,
            };
        }
    }

    // Queue cost gates (`InvestigationQueue.enqueue`): autonomous daily budget & project limits.
    if let Some(llm) = project_llm {
        if let Some(skip) = llm.queueing_must_skip(project_id, None, None).await {
            let code = if skip.code == "project_daily_limit_reached" {
                TriageNotStartedCode::ProjectDailyLimitReached
            } else {
                TriageNotStartedCode::NotEnqueued
            };
            return TriageStartResult::NotStarted { code };
        }
    }

    match enqueue_security_case_triage_run(pool, project_id, security_case_id).await {
        Ok(Some(run_id)) => TriageStartResult::Started { run_id },
        Ok(None) => TriageStartResult::NotStarted {
            code: TriageNotStartedCode::AlreadyTriaging,
        },
        Err(error) => {
            tracing::error!(%project_id, %security_case_id, error = %error, "AI: could not enqueue security case triage");
            TriageStartResult::NotStarted {
                code: TriageNotStartedCode::NotEnqueued,
            }
        }
    }
}

/// Triages a newly opened case when the project's automatic triage switch is on
/// (`SecurityCaseTriage.triageNewCase`). One that was triaged already, or is closed by now, is
/// left as it is.
///
/// # Errors
///
/// When it could not be told whether the case may be triaged now, or the triage could not be
/// queued.
pub async fn triage_new_case(
    pool: &PgPool,
    project_llm: Option<&dyn ProjectLlm>,
    project_id: Uuid,
    security_case_id: Uuid,
) -> Result<Option<Uuid>, String> {
    let waits_for_its_triage: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "SecurityCase" c
               WHERE c."_id" = $1 AND c."projectId" = $2
                 AND c."deletedAt" IS NULL AND c."closedAt" IS NULL
                 AND NOT EXISTS (
                     SELECT 1 FROM "AIRun" r
                     WHERE r."projectId" = $2 AND r."runType" = 'Investigation'
                       AND r."triggeredBySecurityCaseId" = $1
                 )
           )"#,
    )
    .bind(security_case_id)
    .bind(project_id)
    .fetch_one(pool)
    .await
    .map_err(|error| format!("Whether the case was triaged could not be read: {error}"))?;
    if !waits_for_its_triage {
        return Ok(None);
    }
    match start_triage(pool, project_llm, project_id, security_case_id, true).await {
        TriageStartResult::Started { run_id } => Ok(Some(run_id)),
        TriageStartResult::NotStarted {
            code:
                code
                @ (TriageNotStartedCode::EligibilityCheckFailed | TriageNotStartedCode::NotEnqueued),
        } => Err(code.message().to_string()),
        TriageStartResult::NotStarted { code } => {
            tracing::debug!(
                %project_id,
                %security_case_id,
                reason = code.as_str(),
                "AI: not triaging new security case"
            );
            Ok(None)
        }
    }
}

async fn enqueue_security_case_triage_run(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
) -> Result<Option<Uuid>, String> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|err| format!("could not start triage transaction: {err}"))?;

    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("ai-investigation:security-case:{security_case_id}"))
        .execute(&mut *tx)
        .await
        .map_err(|err| format!("could not lock security case for triage: {err}"))?;

    let has_active: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "AIRun"
               WHERE "projectId" = $1
                 AND "runType" = 'Investigation'
                 AND "triggeredBySecurityCaseId" = $2
                 AND "status" IN ('Queued', 'Running')
                 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(security_case_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|err| format!("could not check existing triage runs: {err}"))?;

    if has_active {
        return Ok(None);
    }

    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "attemptCount", "handedBackCount", "codeFixRecommendation",
               "triggeredBySecurityCaseId", "createdByActorType"
           )
           VALUES ($1, 1, $2, 'Investigation', 'Queued', 0, 0, 'NotRecommended', $3, 'System')"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(security_case_id)
    .execute(&mut *tx)
    .await
    .map_err(|err| format!("could not insert queued security case triage AIRun: {err}"))?;

    tx.commit()
        .await
        .map_err(|err| format!("could not commit queued security case triage AIRun: {err}"))?;

    let run = QueuedAiRun {
        id: run_id,
        project_id,
        run_type: "Investigation".to_string(),
        security_case_id: Some(security_case_id),
        ..QueuedAiRun::default()
    };
    if let Err(err) = send_to_workers(pool, &run).await {
        tracing::error!(
            %run_id,
            %project_id,
            %security_case_id,
            "AI: could not send security case triage run to workers; the poller sends it again: {err}"
        );
    }

    Ok(Some(run_id))
}
