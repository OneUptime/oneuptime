//! Undoes the commands of a fix that did not help (Node's
//! `CommandPlanExecutor.executeRollback`).
//!
//! Each command that ran and names an undo has it run on the same agent, the last command's
//! first. An undo is never run blind: a command that may have run without saying so, or one
//! whose place no longer lets OneUptime AI change it without asking, is left for a person, with
//! the undo to run by hand. One already handed to its agent is waited for, never run twice.
//!
//! A change its cluster already put back ([`super::git_ops_inspector`]) is not undone: undoing it
//! now could make the fix again. One put back in part is left for a person.
//!
//! A command still running when its window ends is waited for, and undone once it succeeded. An
//! undo a restart cut short is taken up again where it stopped ([`interrupted`]): the time it
//! last showed a sign of life is on the plan until it settles.

use chrono::{DateTime, Duration, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{GREEN_500, RED_500};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::agent_job::{hand_over, wait_until_ended, AgentJob, HandOverError, Ran};
use super::approved_plan::{numbered, outcome_of, place_of, told};
use super::command_access::{denied, refusal, without_closing_full_stop, Purpose};
use super::command_plan::{
    CommandPlan, CommandRun, CommandRunStatus, CommandStepType, PlanCommand, RollbackStatus,
};
use super::feed::{say, FixNote};
use super::stored_plan::{change, hold, write, Held};
use super::suggestion::{
    Suggestion, SuggestionStatus, SuggestionType, VerificationStatus, COLUMNS,
};
use super::telemetry_baseline::time;
use super::{iso_time, RemediationServices};

/// How long an undo may show no sign of life before it is taken to have been cut short: longer
/// than any one step of it can take.
const SILENT_FOR_MINUTES: i64 = 10;
/// How long after a fix was found not to help its cut-short undo is still taken up.
const TAKEN_UP_FOR_HOURS: i64 = 24;
/// The most cut-short undos read at a time.
const BATCH_SIZE: i64 = 50;

/// What undoing a fix came to (`CommandPlanRollbackOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undone {
    /// How it settled; none when it did not, and is taken up again.
    pub status: Option<RollbackStatus>,
    /// What it came to, in a sentence for the fix's verification note.
    pub summary: String,
}

impl Undone {
    /// What the undo of `plan` came to (`describeRollbackOutcome`). One that failed, or was left
    /// for a person, makes the whole undo one that did not complete.
    fn of(plan: &CommandPlan) -> Self {
        let count = |status: CommandRunStatus| {
            plan.commands
                .iter()
                .filter(|command| {
                    command
                        .rollback_execution
                        .as_ref()
                        .is_some_and(|run| run.status == status)
                })
                .count()
        };
        let undone = count(CommandRunStatus::Succeeded);
        let failed = count(CommandRunStatus::Failed);
        let left = count(CommandRunStatus::Skipped);
        // Undos that did not run because the cluster had already put the change back.
        let put_back = plan
            .commands
            .iter()
            .filter(|command| {
                command.rollback_command.is_some()
                    && command.rollback_execution.is_none()
                    && has_run(command)
                    && was_put_back(command)
            })
            .count();
        let put_back = if put_back > 0 {
            format!(" {put_back} command(s) were not undone: the cluster had already put back what they changed.")
        } else {
            String::new()
        };
        let status = plan
            .rollback_status
            .filter(|status| *status != RollbackStatus::NotAttempted)
            .map(|status| {
                if failed + left > 0 {
                    RollbackStatus::Failed
                } else {
                    status
                }
            });
        let summary = match status {
            Some(RollbackStatus::Completed) => format!("Rollback completed: {undone} command(s) undone.{put_back}"),
            Some(RollbackStatus::NotApplicable) if put_back.is_empty() => "Nothing was rolled back: no executed command carried a rollback command.".to_string(),
            Some(RollbackStatus::NotApplicable) => format!("Nothing was rolled back:{put_back}"),
            Some(_) => format!("Rollback did NOT fully complete: {undone} command(s) undone, {failed} rollback(s) failed, {left} left for a human to undo — the change may still be applied."),
            None => "The rollback did not finish; whatever it did not undo may still be applied.".to_string(),
        };
        Self { status, summary }
    }
}

/// Undoes the commands of `fix` that ran, and says so on its feed; none when it keeps no plan.
/// One that cannot be finished - the database stopped answering - is taken up again by a later
/// tick.
pub async fn undo_commands(services: &RemediationServices, fix: &Suggestion) -> Option<Undone> {
    match undo(services, fix).await {
        Ok(undone) => undone,
        Err(error) => {
            tracing::error!(
                suggestion_id = %fix.id,
                project_id = %fix.project_id,
                %error,
                "the undo of a fix's commands was cut short; a later tick takes it up"
            );
            Some(Undone {
                status: None,
                summary:
                    "The rollback did not finish; whatever it did not undo may still be applied."
                        .to_string(),
            })
        }
    }
}

async fn undo(
    services: &RemediationServices,
    fix: &Suggestion,
) -> Result<Option<Undone>, sqlx::Error> {
    let pool = &services.pool;
    // Read as it is stored now: the plan's run may have handed over another command since the
    // verification looked.
    let mut transaction = pool.begin().await?;
    let Some(Held { mut plan, .. }) = hold(&mut transaction, fix.id).await? else {
        return Ok(None);
    };
    if plan
        .rollback_status
        .is_some_and(|status| status != RollbackStatus::NotAttempted)
    {
        return Ok(Some(Undone::of(&plan)));
    }
    plan.rollback_heartbeat_at = Some(iso_time(Utc::now()));
    write(&mut transaction, fix.id, &plan).await?;
    transaction.commit().await?;

    let sequences: Vec<i64> = plan
        .commands
        .iter()
        .map(|command| command.sequence)
        .collect();
    for sequence in sequences.iter().copied() {
        settle_command(pool, fix, sequence).await?;
        settle_undo(pool, fix, sequence).await?;
    }
    for sequence in sequences.iter().rev().copied() {
        undo_command(pool, fix, sequence).await?;
    }
    let settled = change(pool, fix.id, |plan| {
        let mut runs = plan
            .commands
            .iter()
            .filter_map(|command| command.rollback_execution.as_ref())
            .peekable();
        plan.rollback_status = Some(if runs.peek().is_none() {
            RollbackStatus::NotApplicable
        } else if runs.all(|run| run.status == CommandRunStatus::Succeeded) {
            RollbackStatus::Completed
        } else {
            RollbackStatus::Failed
        });
    })
    .await?;
    let Some(plan) = settled else {
        return Ok(None);
    };
    if plan.rollback_status != Some(RollbackStatus::NotApplicable) {
        tell(services, fix, &plan).await;
    }
    Ok(Some(Undone::of(&plan)))
}

/// Shows that the undo is still being worked, on its plan.
async fn sign_of_life(pool: &PgPool, id: Uuid) -> Result<(), sqlx::Error> {
    change(pool, id, |plan| {
        plan.rollback_heartbeat_at = Some(iso_time(Utc::now()));
    })
    .await?;
    Ok(())
}

/// The command `sequence` of the fix's plan, as it is stored now.
async fn command_now(
    pool: &PgPool,
    id: Uuid,
    sequence: i64,
) -> Result<Option<PlanCommand>, sqlx::Error> {
    let plan = change(pool, id, |_| {}).await?;
    Ok(plan.and_then(|plan| {
        plan.commands
            .into_iter()
            .find(|command| command.sequence == sequence)
    }))
}

/// Writes `undo` as the run of the undo of the command `sequence`.
async fn keep_undo(
    pool: &PgPool,
    id: Uuid,
    sequence: i64,
    undo: Option<CommandRun>,
) -> Result<(), sqlx::Error> {
    change(pool, id, |plan| {
        for command in &mut plan.commands {
            if command.sequence == sequence {
                command.rollback_execution.clone_from(&undo);
            }
        }
    })
    .await?;
    Ok(())
}

/// The name of the step a command was handed over as (`getForwardCommandStepId`).
fn step_of(command: &PlanCommand) -> String {
    let lane = if command.was_auto_executed {
        "ai-command-"
    } else {
        "ai-approved-"
    };
    format!("{lane}{}", command.sequence)
}

/// The name of the step its undo is (`getRollbackCommandStepId`).
fn undo_step_of(command: &PlanCommand) -> String {
    format!("ai-rollback-{}", command.sequence)
}

/// An undo left for a person, and why.
fn left_for_a_person(why: String) -> CommandRun {
    let mut run = CommandRun::new(CommandRunStatus::Skipped);
    run.error_message = Some(why);
    run
}

/// Finds out how a command that did not say it ended went, from its job, waiting for one that
/// still runs (`reconcilePendingExecutions`, `reconcileFailedKubectlExecutions`,
/// `reconcileFailedResourceExecutions`). Where nobody can tell whether it changed anything, its
/// undo is left for a person.
async fn settle_command(pool: &PgPool, fix: &Suggestion, sequence: i64) -> Result<(), sqlx::Error> {
    let Some(command) = command_now(pool, fix.id, sequence).await? else {
        return Ok(());
    };
    let Some(run) = command.execution.clone() else {
        return Ok(());
    };
    let Some(undo) = command
        .rollback_command
        .clone()
        .filter(|_| command.rollback_execution.is_none())
    else {
        return Ok(());
    };
    let is_open = !run.status.is_settled();
    let is_in_doubt = run.status == CommandRunStatus::Failed
        && run.runner_job_id.is_some()
        && command.step_type != CommandStepType::Bash;
    if !is_open && !is_in_doubt {
        return Ok(());
    }
    let mut job = AgentJob::of_run(pool, fix, &run, &step_of(&command)).await?;
    if let Some(running) = job.as_ref().filter(|job| is_open && !job.has_ended()) {
        sign_of_life(pool, fix.id).await?;
        job = Some(wait_until_ended(pool, running.id, &command).await?);
    }
    let Some(job) = job else {
        // One that was never handed over changed nothing.
        if is_open && run.runner_job_id.is_none() {
            return Ok(());
        }
        let why = format!("Rollback not run: whether the command ran could not be confirmed from its job. If it ran, undo it manually: {undo}");
        return keep_undo(pool, fix.id, sequence, Some(left_for_a_person(why))).await;
    };
    let doubt = match job.ran() {
        Ran::ToItsEnd | Ran::Never => None,
        Ran::InPart | Ran::Unknown => Some(match command.step_type {
            CommandStepType::ResourceCommand => format!(
                "Rollback not run: the command reached the resource's AI agent but it did not report a finished result, so whether it changed the {} is unknown. If it did, undo it manually: {undo}",
                command.resource_type.map_or("resource", |kind| kind.noun())
            ),
            _ => format!("Rollback not run: the command reached its agent but it did not report a finished result, so whether it changed the {} is unknown. If it did, undo it manually: {undo}", if command.step_type == CommandStepType::Kubectl { "cluster" } else { "host" }),
        }),
    };
    change(pool, fix.id, |plan| {
        for command in &mut plan.commands {
            if command.sequence != sequence {
                continue;
            }
            if let Some(run) = command.execution.as_mut() {
                if is_open || job.succeeded() {
                    job.settle(run, false, Utc::now());
                }
            }
            if let Some(why) = doubt.clone() {
                command.rollback_execution = Some(left_for_a_person(why));
            }
        }
    })
    .await?;
    Ok(())
}

/// Settles an undo a cut-short attempt had already handed over, from its job: it is never run a
/// second time (`reconcilePendingRollbacks`). One that was never handed over is forgotten, so it
/// runs now.
async fn settle_undo(pool: &PgPool, fix: &Suggestion, sequence: i64) -> Result<(), sqlx::Error> {
    let Some(command) = command_now(pool, fix.id, sequence).await? else {
        return Ok(());
    };
    let Some(mut undo) = command
        .rollback_execution
        .clone()
        .filter(|undo| !undo.status.is_settled())
    else {
        return Ok(());
    };
    let job = AgentJob::of_run(pool, fix, &undo, &undo_step_of(&command)).await?;
    let Some(mut job) = job else {
        return keep_undo(pool, fix.id, sequence, None).await;
    };
    if !job.has_ended() {
        sign_of_life(pool, fix.id).await?;
        job = wait_until_ended(pool, job.id, &command).await?;
    }
    job.settle(&mut undo, true, Utc::now());
    keep_undo(pool, fix.id, sequence, Some(undo)).await
}

fn has_run(command: &PlanCommand) -> bool {
    command
        .execution
        .as_ref()
        .is_some_and(|run| run.status == CommandRunStatus::Succeeded)
}

/// Whether the fix's verification found what the command changed put back.
fn was_put_back(command: &PlanCommand) -> bool {
    command
        .revert_watch
        .as_ref()
        .is_some_and(|watch| watch.put_back_at.is_some())
}

/// Why the rest of a change that was put back in part is left for a person; none when all of it
/// was.
fn still_applied(command: &PlanCommand, undo: &str) -> Option<String> {
    let watch = command.revert_watch.as_ref()?;
    let still: Vec<&str> = watch
        .fields
        .iter()
        .map(|field| field.path.as_str())
        .filter(|path| !watch.put_back_fields.iter().any(|back| back == path))
        .take(5)
        .collect();
    if watch.deleted || (still.is_empty() && !watch.more_fields) {
        return None;
    }
    let who = command
        .git_ops
        .as_ref()
        .map_or_else(|| "the cluster".to_string(), |owner| owner.describe());
    let what = if still.is_empty() {
        String::new()
    } else {
        format!("Still applied: {}. ", still.join(", "))
    };
    Some(format!("Rollback not run: {who} put back part of this change, so its undo would now change more than the change did. {what}If that should go too, undo it manually: {undo}"))
}

/// Runs the undo of a command that ran, where it names one and none ran yet.
async fn undo_command(pool: &PgPool, fix: &Suggestion, sequence: i64) -> Result<(), sqlx::Error> {
    let Some(command) = command_now(pool, fix.id, sequence).await? else {
        return Ok(());
    };
    let Some(text) = command
        .rollback_command
        .as_deref()
        .filter(|_| has_run(&command) && command.rollback_execution.is_none())
    else {
        return Ok(());
    };
    if was_put_back(&command) {
        let left = still_applied(&command, text).map(left_for_a_person);
        return match left {
            Some(left) => keep_undo(pool, fix.id, sequence, Some(left)).await,
            None => Ok(()),
        };
    }
    if let Some(reason) = denied(&command, text) {
        let mut run = CommandRun::new(CommandRunStatus::Failed);
        run.error_message = Some(format!(
            "Rollback refused by the command policy: {}.",
            without_closing_full_stop(&reason)
        ));
        return keep_undo(pool, fix.id, sequence, Some(run)).await;
    }
    if let Some(reason) = refusal(pool, fix, &command, text, Purpose::Undo).await {
        let why = format!(
            "Rollback not run: {}. Undo it manually: {text}",
            without_closing_full_stop(&reason)
        );
        return keep_undo(pool, fix.id, sequence, Some(left_for_a_person(why))).await;
    }
    // Handed over with the record of it, so that it is never run twice.
    let now = Utc::now();
    let mut run = CommandRun::new(CommandRunStatus::Pending);
    run.started_at = Some(iso_time(now));
    let mut transaction = pool.begin().await?;
    let Some(Held { mut plan, .. }) = hold(&mut transaction, fix.id).await? else {
        return Ok(());
    };
    let step = undo_step_of(&command);
    let job = match hand_over(&mut transaction, fix, &command, text, &step, now).await {
        Ok(job) => {
            run.runner_job_id = Some(job.to_string());
            Some(job)
        }
        Err(HandOverError::Refused(reason)) => {
            run.status = CommandRunStatus::Failed;
            run.completed_at = Some(iso_time(now));
            run.error_message = Some(reason);
            None
        }
        Err(HandOverError::Database(error)) => return Err(error),
    };
    plan.rollback_heartbeat_at = Some(iso_time(now));
    for stored in &mut plan.commands {
        if stored.sequence == sequence {
            stored.rollback_execution = Some(run.clone());
        }
    }
    write(&mut transaction, fix.id, &plan).await?;
    transaction.commit().await?;
    let Some(job) = job else {
        return Ok(());
    };
    wait_until_ended(pool, job, &command)
        .await?
        .settle(&mut run, true, Utc::now());
    keep_undo(pool, fix.id, sequence, Some(run)).await
}

/// Says on the feed, and in the channels, what undoing the fix came to.
async fn tell(services: &RemediationServices, fix: &Suggestion, plan: &CommandPlan) {
    let with = |status: CommandRunStatus| {
        plan.commands.iter().filter(move |command| {
            command
                .rollback_execution
                .as_ref()
                .is_some_and(|run| run.status == status)
        })
    };
    let left: Vec<&PlanCommand> = with(CommandRunStatus::Skipped).collect();
    let has_completed = plan.rollback_status == Some(RollbackStatus::Completed);
    let markdown = if let Some(first) = left.first() {
        let are_all = |kind: CommandStepType| left.iter().all(|command| command.step_type == kind);
        let place = if are_all(CommandStepType::ResourceCommand) {
            first.resource_type.map_or("resource", |kind| kind.noun())
        } else if are_all(CommandStepType::Bash) {
            // What may run on a Runner without asking is what the rule's allowlist names.
            "rule"
        } else {
            "cluster"
        };
        let reasons: Vec<String> = left
            .iter()
            .filter_map(|command| command.rollback_execution.as_ref())
            .filter_map(|run| run.error_message.as_deref())
            .map(told)
            .collect();
        let failed = with(CommandRunStatus::Failed).count();
        let others = if failed > 0 {
            format!(" {failed} other rollback command(s) failed.")
        } else {
            String::new()
        };
        FeedMarkdown::template(
            &[
                "⚠️ **Auto-remediation rollback was not run for ",
                " command(s)** — the ",
                " no longer allows them unattended, or whether they ran could not be confirmed, so a human has to undo them. ",
                "",
                " Review the suggestion's per-command record; manual intervention is needed.",
            ],
            &[
                MarkdownArg::Text(&left.len().to_string()),
                MarkdownArg::Text(place),
                MarkdownArg::Text(&reasons.join(" ")),
                MarkdownArg::Text(&others),
            ],
        )
        .into_string()
    } else if has_completed {
        "↩️ **Auto-remediation rolled back** — the executed commands' rollback commands ran after verification failed. Escalation continues as normal.".to_string()
    } else {
        "⚠️ **Auto-remediation rollback did not fully complete** — at least one rollback command failed, or its outcome is not known. Review the suggestion's per-command record; manual intervention may be needed.".to_string()
    };
    let note = FixNote {
        more_information: Some(undos_run(plan)),
        ..FixNote::told(markdown).in_color(if has_completed { GREEN_500 } else { RED_500 })
    };
    say(services, fix, note).await;
}

/// Each undo, in the order it was tried: the last command's first (`describeRollbacksRun`).
fn undos_run(plan: &CommandPlan) -> String {
    let lines = plan.commands.iter().rev().filter_map(|command| {
        let run = command.rollback_execution.as_ref()?;
        let line = FeedMarkdown::template(
            &["`", "`, undoing command ", ", on ", ": ", ""],
            &[
                MarkdownArg::Text(command.rollback_command.as_deref().unwrap_or_default()),
                MarkdownArg::Text(&command.sequence.to_string()),
                MarkdownArg::Text(&place_of(command)),
                MarkdownArg::Text(&outcome_of(Some(run))),
            ],
        );
        Some(line.into_string())
    });
    format!(
        "**Rollback commands, in the order they were tried**\n\n{}",
        numbered(lines)
    )
}

/// A fix whose undo was cut short by `now`, the longest ago first, claimed for this server: it
/// was found not to help within the last day, and its undo, not settled, showed no sign of life
/// for [`SILENT_FOR_MINUTES`] (`resumeInterruptedRollbacks`). Claiming one shows a new sign of
/// life where the old one still stands, so of two servers one takes it up.
pub async fn interrupted(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<Option<Suggestion>, sqlx::Error> {
    let silent_since = now - Duration::minutes(SILENT_FOR_MINUTES);
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {COLUMNS}, s."commandPlan" ->> 'rollbackHeartbeatAt' AS "heartbeat"
           FROM "AutoRemediationSuggestion" s
           WHERE s."suggestionType" = $1 AND s."verificationStatus" = $2
             AND s."status" IN ($3, $4) AND s."deletedAt" IS NULL
             AND s."verificationCompletedAt" BETWEEN $5 AND $6
             AND COALESCE(s."commandPlan" ->> 'rollbackStatus', $7) = $7
           ORDER BY s."verificationCompletedAt" ASC LIMIT $8"#
    )))
    .bind(SuggestionType::CommandPlan.as_str())
    .bind(VerificationStatus::Failed.as_str())
    .bind(SuggestionStatus::Approved.as_str())
    .bind(SuggestionStatus::AutoExecuted.as_str())
    .bind(now - Duration::hours(TAKEN_UP_FOR_HOURS))
    .bind(silent_since)
    .bind(RollbackStatus::NotAttempted.as_str())
    .bind(BATCH_SIZE)
    .fetch_all(pool)
    .await?;
    for row in &rows {
        let heartbeat: Option<String> = row.try_get("heartbeat")?;
        let is_silent = heartbeat
            .as_deref()
            .and_then(time)
            .is_none_or(|at| at < silent_since);
        let Some(fix) = Suggestion::of_one_row(row) else {
            continue;
        };
        // A plan this server cannot act on is nobody's to take up.
        if !is_silent || CommandPlan::parse(fix.command_plan.as_ref()).is_none() {
            continue;
        }
        let claimed = sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion"
               SET "commandPlan" = jsonb_set("commandPlan", '{rollbackHeartbeatAt}', to_jsonb($2::text)),
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL
                 AND "commandPlan" ->> 'rollbackHeartbeatAt' IS NOT DISTINCT FROM $3"#,
        )
        .bind(fix.id)
        .bind(iso_time(now))
        .bind(heartbeat)
        .execute(pool)
        .await?;
        if claimed.rows_affected() > 0 {
            return Ok(Some(fix));
        }
    }
    Ok(None)
}

#[cfg(test)]
#[path = "command_rollback_tests.rs"]
mod coverage_tests;
