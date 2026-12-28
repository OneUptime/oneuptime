//! What follows OneUptime AI's own close of a case (Node's `SecurityCaseResponseAfterClose`), once
//! one of its steps ended and the case is closed: how the close went is settled, with its report on
//! the case, and a close of a case that was no threat has the case's blocks lifted and offers its
//! rule an exception. No look follows a close, so this is done where the engine ends its steps.
//!
//! Nothing new is done for a case a person reopened or took over since. What is on the log is not
//! done again, so it may run as often as steps end; it works under the lock of the looks. While a
//! look holds that, the look goes on with the case once more and does the same.

use super::action_log::CaseLog;
use super::limits::{ActionReason, ActionStatus, HandOffReason};
use super::planner::{plan_look, Facts, Intent, LogRow};
use super::toolkit::Toolkit;
use super::words::{action_title, reason_sentence};
use super::{case_facts, lock, read_limits, release, Reading};
use crate::security_case_ai_response::is_security_events_off;
use crate::security_case_ai_runs::{ai_name, AiStepStarter};
use crate::security_case_notifications::hand_off_sentence;
use crate::security_case_step_checks::case_plan::CaseRecord;
use crate::security_case_step_checks::response_plan::SecurityCaseStage;
use crate::security_case_values::CaseValues;
use chrono::Utc;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::INDIGO_500;
use ou_workers::ExecutorDeps;
use uuid::Uuid;

/// How long it waits for a look that holds the case (`SECURITY_CASE_AFTER_CLOSE_LOCK_WAIT_MS`).
const WAITS_FOR: std::time::Duration = std::time::Duration::from_secs(60);

/// Does what follows a close of OneUptime AI's own of the case, when it is closed.
pub(crate) async fn follow_up(
    deps: &ExecutorDeps,
    starter: &dyn AiStepStarter,
    project_id: Uuid,
    case_id: Uuid,
) -> Result<(), String> {
    // Most of its steps end on a case that is open: one read, and nothing more.
    if !is_closed(deps, project_id, case_id).await? {
        return Ok(());
    }
    let Ok(held) = lock(deps, case_id, WAITS_FOR).await else {
        return Ok(());
    };
    let followed = follow_up_locked(deps, starter, project_id, case_id).await;
    release(deps, &held).await;
    followed
}

async fn is_closed(deps: &ExecutorDeps, project_id: Uuid, case_id: Uuid) -> Result<bool, String> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "SecurityCase"
                WHERE "_id" = $1 AND "projectId" = $2 AND "closedAt" IS NOT NULL
                  AND "deletedAt" IS NULL
           )"#,
    )
    .bind(case_id)
    .bind(project_id)
    .fetch_one(&deps.pool)
    .await
    .map_err(|error| format!("could not read whether the case is closed: {error}"))
}

async fn follow_up_locked(
    deps: &ExecutorDeps,
    starter: &dyn AiStepStarter,
    project_id: Uuid,
    case_id: Uuid,
) -> Result<(), String> {
    let (now, pool) = (Utc::now(), &deps.pool);
    let case = CaseRecord::read(pool, project_id, case_id).await?;
    // Reopened while it waited: it is a person's again.
    let Some(case) = case.filter(|case| case.closed_at.is_some()) else {
        return Ok(());
    };
    let values = CaseValues::read(pool, project_id).await?;
    if case.stage(&values) != SecurityCaseStage::Closed {
        return Ok(());
    }
    let name = ai_name(deps).await;
    let log = CaseLog {
        pool,
        service: &deps.service,
        project_id,
        case_id,
        ai_name: &name,
        now,
    };
    let mut rows = log.read().await?;
    log.settle(&mut rows).await?;
    let limits = read_limits(pool, project_id).await?;
    let clickhouse = deps.clickhouse.as_ref();
    let reading = Reading::of(pool, &deps.service, clickhouse, &case, &values, now).await?;
    let log_rows: Vec<LogRow> = rows.iter().map(|row| row.log.clone()).collect();
    let plan = plan_look(&Facts {
        now,
        limits: &limits,
        has_finished_trial: false,
        gate: None,
        case: case_facts(&case, &values),
        plan: &reading.plan,
        log: &log_rows,
        working_since: now,
        has_block_destination: false,
        can_contain_users: false,
        can_contain_hosts: false,
        case_blocks: &reading.case_blocks(),
    });
    let toolkit = Toolkit {
        deps,
        starter,
        log,
        ai_run_id: None,
        case: &case,
        values: &values,
        limits: &limits,
        plan: &reading.plan,
        matches: reading.matches.as_ref(),
        blocks: &reading.blocks,
    };
    for (place, intent) in plan.intents.iter().enumerate() {
        let left = plan.intents.get(place..).unwrap_or_default();
        if is_security_events_off(&deps.service, &deps.env).await {
            let reason = ActionReason::ProductOff;
            note_left(&toolkit, left, reason).await?;
            say_left(&log, left, reason_sentence(reason)).await;
            return Ok(());
        }
        if !is_closed(deps, project_id, case_id).await? {
            return Ok(());
        }
        let carried = toolkit.carry_out(intent, &rows).await?;
        // Its own limits stop it. A closed case is not handed over, so the timeline says what is
        // left, and the log that it is a person's from now on.
        if let Some(reason) = carried.hand_off {
            // Every other refusal is on the log already.
            let from = usize::from(reason != HandOffReason::BreakerTripped);
            let not_noted = left.get(from..).unwrap_or_default();
            note_left(&toolkit, not_noted, ActionReason::HandedOff).await?;
            let why = hand_off_sentence(reason.as_str()).unwrap_or_default();
            say_left(&log, left, why).await;
            return Ok(());
        }
    }
    Ok(())
}

/// Writes on the log that `intents` are a person's, for `reason`.
async fn note_left(
    toolkit: &Toolkit<'_>,
    intents: &[Intent],
    reason: ActionReason,
) -> Result<(), String> {
    for intent in intents {
        toolkit.note_left(intent, reason).await?;
    }
    Ok(())
}

/// Says on the timeline what follows the close that OneUptime AI did not do, and why.
async fn say_left(log: &CaseLog<'_>, intents: &[Intent], why: &str) {
    let info = FeedMarkdown::builder()
        .lit("🤖 **")
        .text(log.ai_name)
        .lit(" left what follows its close to a person.** ")
        .text(why)
        .build();
    let titles: Vec<String> = intents
        .iter()
        .map(|intent| {
            let target = intent.target.as_deref();
            action_title(intent.kind, ActionStatus::Left, target, intent.verdict)
        })
        .collect();
    let titles: Vec<MarkdownArg<'_>> = titles
        .iter()
        .map(|title| MarkdownArg::Text(title))
        .collect();
    let details = FeedMarkdown::bullet_list(&titles, None);
    log.say(&info, Some(&details), INDIGO_500).await;
}
