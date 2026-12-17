//! A case OneUptime AI responds to first (`Server/Utils/SecurityCase/SecurityCaseAiHold.ts`):
//! whether a playbook's page waits for it, goes out or is no longer needed, and the runs that
//! waited carrying on once it is over.

use super::engine::enqueue_run;
use super::result::RunStatus;
use chrono::{DateTime, Utc};
use ou_workers::ExecutorDeps;
use sqlx::Row;
use uuid::Uuid;

/// The most waiting runs carried on at once.
const WAITING_RUNS_READ_LIMIT: i64 = 200;
/// How long a run has waited before the pass over every waiting run carries it on.
const WAITING_RUN_GRACE_IN_MINUTES: i32 = 1;

/// What becomes of a page step (`SecurityCaseAiHoldPageDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageDecision {
    /// It pages.
    Page,
    /// It waits while OneUptime AI responds first.
    Wait,
    /// Nobody has to be paged any more: a person took the case, or it was resolved.
    Skip {
        /// Whether a person took it.
        is_taken_by_person: bool,
    },
}

/// A run, as far as whether its page waits goes.
#[derive(Debug, Clone, Copy)]
pub struct RunOfPage<'a> {
    /// What started it.
    pub trigger: &'a str,
    /// Whether a person did.
    pub is_started_by_person: bool,
    /// When.
    pub created_at: Option<DateTime<Utc>>,
}

/// Whether people are alerted once a hold ended with `outcome` (`isSecurityCaseAiHoldAlerting`).
fn is_alerting(outcome: &str) -> bool {
    matches!(
        outcome,
        "NeedsApproval"
            | "HandedOff"
            | "TimeRanOut"
            | "NotStarted"
            | "NotMalicious"
            | "NotVerified"
            | "ActiveAttack"
            | "TurnedOff"
            | "ProductOff"
            | "PageNow"
            | "RoseInPriority"
    )
}

/// Whether `run`'s page goes out, with the case's hold as it is (`decideSecurityCaseAiHoldPage`).
fn decide_page(
    outcome: Option<&str>,
    hold_ended_at: Option<DateTime<Utc>>,
    run: RunOfPage<'_>,
) -> PageDecision {
    let waits_for_ai = matches!(
        run.trigger,
        "Case Opened" | "Detection Added" | "Triaged as Likely Malicious"
    );
    let outcome = match outcome {
        Some(outcome) if waits_for_ai && !run.is_started_by_person => outcome,
        _ => return PageDecision::Page,
    };
    if outcome == "Holding" {
        return PageDecision::Wait;
    }
    let started_after_hold = run
        .created_at
        .zip(hold_ended_at)
        .is_some_and(|(created, ended)| created > ended);
    if started_after_hold || is_alerting(outcome) {
        PageDecision::Page
    } else {
        PageDecision::Skip {
            is_taken_by_person: outcome == "TakenByPerson",
        }
    }
}

/// The case's hold, read (`getPageDecision`): one that cannot be read never keeps a page back.
pub async fn page_decision(
    deps: &ExecutorDeps,
    project_id: Uuid,
    case_id: Uuid,
    run: RunOfPage<'_>,
) -> PageDecision {
    let read = sqlx::query(
        r#"SELECT "aiHoldOutcome", "aiHoldEndedAt" FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(case_id)
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await;
    match read {
        Ok(Some(row)) => {
            let outcome: Option<String> = row.try_get("aiHoldOutcome").ok().flatten();
            let outcome = outcome.as_deref().filter(|outcome| !outcome.is_empty());
            decide_page(outcome, row.try_get("aiHoldEndedAt").ok().flatten(), run)
        }
        Ok(None) => PageDecision::Page,
        Err(error) => {
            tracing::error!(%error, "SecurityCaseAiHold: could not read case {case_id}'s hold for a page; paging:");
            PageDecision::Page
        }
    }
}

/// Whether OneUptime AI responds to the case first now (`isHeld`).
async fn is_held(deps: &ExecutorDeps, project_id: Uuid, case_id: Uuid) -> Result<bool, String> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "SecurityCase"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL AND "aiHoldOutcome" = 'Holding')"#,
    )
    .bind(case_id)
    .bind(project_id)
    .fetch_one(&deps.pool)
    .await
    .map_err(|error| format!("Case {case_id}'s hold could not be read: {error}"))
}

/// Queues the runs of a case that waited for OneUptime AI, unless it still responds first; how
/// many were (`carryOnWaitingRuns`). Never failing: a run left waiting is carried on by the next
/// pass over them ([`carry_on_left_runs`]).
pub async fn carry_on_waiting_runs(deps: &ExecutorDeps, project_id: Uuid, case_id: Uuid) -> u64 {
    let runs = match is_held(deps, project_id, case_id).await {
        Ok(true) => return 0,
        Ok(false) => waiting_runs(deps, Some((project_id, case_id))).await,
        Err(error) => Err(error),
    };
    match runs {
        Ok(runs) => queue_again(deps, &runs).await,
        Err(error) => {
            tracing::error!("SecurityCaseAiHold: could not carry on the playbook runs of case {case_id} that waited for OneUptime AI: {error}");
            0
        }
    }
}

/// Queues every run left waiting on a case no longer held (`carryOnLeftRuns`).
///
/// # Errors
///
/// When the waiting runs cannot be read.
pub async fn carry_on_left_runs(deps: &ExecutorDeps) -> Result<u64, String> {
    let runs = waiting_runs(deps, None).await?;
    Ok(queue_again(deps, &runs).await)
}

/// The runs waiting for OneUptime AI, of one case, or of every case no longer held.
async fn waiting_runs(
    deps: &ExecutorDeps,
    of_case: Option<(Uuid, Uuid)>,
) -> Result<Vec<Uuid>, String> {
    let (project_id, case_id) = of_case.unzip();
    sqlx::query_scalar(
        r#"SELECT run."_id" FROM "SecurityPlaybookRun" run
           LEFT JOIN "SecurityCase" held ON held."_id" = run."securityCaseId"
               AND held."projectId" = run."projectId" AND held."deletedAt" IS NULL
           WHERE run."status" = $1 AND run."deletedAt" IS NULL
             AND CASE WHEN $3::uuid IS NULL
                 THEN run."updatedAt" <= NOW() - make_interval(mins => $4)
                 ELSE run."projectId" = $2 AND run."securityCaseId" = $3 END
             AND held."aiHoldOutcome" IS DISTINCT FROM 'Holding'
           ORDER BY run."updatedAt" LIMIT $5"#,
    )
    .bind(RunStatus::WaitingForOneUptimeAi.as_str())
    .bind(project_id)
    .bind(case_id)
    .bind(WAITING_RUN_GRACE_IN_MINUTES)
    .bind(WAITING_RUNS_READ_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(|error| format!("The waiting playbook runs could not be read: {error}"))
}

/// Queues each run that still waits; how many were (`queueAgain`).
async fn queue_again(deps: &ExecutorDeps, runs: &[Uuid]) -> u64 {
    let mut queued = 0;
    for run_id in runs {
        let moved = super::engine::move_run(
            &deps.pool,
            *run_id,
            RunStatus::WaitingForOneUptimeAi,
            RunStatus::Queued,
        )
        .await;
        match moved {
            Ok(true) => {
                enqueue_run(&deps.pool, *run_id).await;
                queued += 1;
            }
            Ok(false) => {}
            Err(error) => {
                tracing::error!("SecurityCaseAiHold: could not carry on playbook run {run_id}: {error}");
            }
        }
    }
    queued
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_waits_for_the_ai_and_goes_out_unless_nobody_has_to_be_told() {
        let at = |seconds: i64| DateTime::from_timestamp(seconds, 0);
        let run = RunOfPage {
            trigger: "Case Opened",
            is_started_by_person: false,
            created_at: at(100),
        };
        let decide = |outcome, ended, run| decide_page(outcome, ended, run);
        assert_eq!(decide(None, None, run), PageDecision::Page);
        assert_eq!(decide(Some("Holding"), None, run), PageDecision::Wait);
        assert_eq!(decide(Some("TimeRanOut"), at(200), run), PageDecision::Page);
        assert_eq!(
            decide(Some("Resolved"), at(200), run),
            PageDecision::Skip {
                is_taken_by_person: false
            }
        );
        assert_eq!(
            decide(Some("TakenByPerson"), at(200), run),
            PageDecision::Skip {
                is_taken_by_person: true
            }
        );
        // Started once the hold was over: something new happened, and people hear of it.
        assert_eq!(decide(Some("Resolved"), at(50), run), PageDecision::Page);
        for run in [
            RunOfPage {
                is_started_by_person: true,
                ..run
            },
            RunOfPage {
                trigger: "Manual",
                ..run
            },
        ] {
            assert_eq!(decide(Some("Holding"), None, run), PageDecision::Page);
        }
    }
}
