//! Runs the commands of a fix a person approved, one after the other, each on its agent (Node's
//! `CommandPlanExecutor.executeApprovedPlan`).
//!
//! Each command is handed over in one transaction with the record of it: its plan never names a
//! job that is not there, and no job runs that its plan does not name. The next one starts only
//! once it succeeded; after one that did not, the rest are skipped. A fix whose window ended, or
//! that somebody settled, starts no further command: its verification undoes what ran.
//!
//! The object a kubectl command changes is read just before it runs and just after: who declares
//! it, and what the command changed on it, are kept with the command for its verification
//! ([`super::git_ops_inspector`]). A change Argo CD or Flux puts back on its own has its lasting
//! pull request proposed as it ran ([`super::lasting_fix`]).
//!
//! A change on a cloud account gets its undo here, from the value its agent says it replaced.
//! The rollback of a rollout runs only while that rollout is the last of its Deployment
//! ([`super::rollout_undo`]).

use chrono::Utc;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{GREEN_500, RED_500};
use ou_model_hooks::js;
use uuid::Uuid;

use super::agent_job::{hand_over, wait_until_ended, HandOverError};
use super::command_access::{denied, refusal, without_closing_full_stop, Purpose};
use super::command_plan::{
    CommandPlan, CommandRun, CommandRunStatus, CommandStepType, PlanCommand, PlanExecutionStatus,
};
use super::command_tools::undo_of_cloud_change;
use super::feed::{say, FixNote};
use super::git_ops_inspector::{inspect, Inspection};
use super::lasting_fix::{for_temporary_mutation, is_temporary_git_ops_mutation};
use super::resource_type::AiResourceType;
use super::rollout_undo::{rollout_to_undo, NotUndone};
use super::stored_plan::{change, hold, write, Held};
use super::suggestion::{Suggestion, SuggestionType};
use super::target_access::get_status_for_resource;
use super::{iso_time, RemediationServices};

/// The most of an error that is told on a feed.
const MAX_TOLD_CHARS: usize = 400;

/// What became of one command.
enum Step {
    /// It was handed to its agent as this job.
    HandedOver(Uuid),
    /// It did not start, or it ran before: the plan says which.
    Settled(CommandRun),
    /// Nothing more of the plan may start: it was settled meanwhile.
    Closed,
}

/// Runs the plan of the approved fix `id`. Run once: a plan that already started is left alone.
pub async fn run_approved_plan(services: &RemediationServices, id: Uuid) {
    // A fix of changes through MCP servers has its changes made instead (#14877).
    let kind: Result<Option<Option<String>>, sqlx::Error> = sqlx::query_scalar(
        r#"SELECT "suggestionType" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_optional(&services.pool)
    .await;
    if matches!(&kind, Ok(Some(Some(kind))) if kind.as_str() == SuggestionType::McpToolCalls.as_str())
    {
        super::mcp_changes::make_approved_changes(services, id).await;
        return;
    }
    if let Err(error) = run(services, id).await {
        tracing::error!(
            suggestion_id = %id,
            %error,
            "an approved fix's commands did not all run; its verification settles it"
        );
    }
}

async fn run(services: &RemediationServices, id: Uuid) -> Result<(), sqlx::Error> {
    let Some((fix, plan)) = start(services, id).await? else {
        return Ok(());
    };
    // What stopped the plan, for the feed.
    let mut stopped: Option<String> = None;
    let mut was_closed = false;
    for command in &plan.commands {
        if command.execution.is_some() {
            continue;
        }
        let sequence = command.sequence;
        let inspection = inspect(&services.pool, &fix, command).await;
        let run = match hand_over_next(services, &fix, command).await? {
            Step::Closed => {
                was_closed = true;
                break;
            }
            Step::Settled(run) => run,
            Step::HandedOver(job) => {
                let mut run = CommandRun::new(CommandRunStatus::Failed);
                let ended = wait_until_ended(&services.pool, job, command).await?;
                ended.settle(&mut run, false, Utc::now());
                let has_succeeded = run.status == CommandRunStatus::Succeeded;
                let cloud_undo = if has_succeeded {
                    let output = ended.output.as_deref().unwrap_or_default();
                    undo_on_its_account(services, &fix, command, output).await
                } else {
                    None
                };
                let run = keep_run(services, id, sequence, run, cloud_undo).await?;
                let kept = match inspection {
                    Some(inspection) => {
                        keep_inspection(services, &fix, command, &inspection, has_succeeded).await?
                    }
                    None => None,
                };
                if has_succeeded {
                    // A change Argo CD or Flux puts back on its own: its lasting pull request is
                    // proposed now, as the fix is still watched.
                    let ran = kept
                        .as_ref()
                        .and_then(|plan| with_sequence_of(plan, sequence))
                        .unwrap_or(command);
                    if is_temporary_git_ops_mutation(ran.git_ops.as_ref()) {
                        for_temporary_mutation(services, &fix, ran).await;
                    }
                }
                run.unwrap_or_else(|| CommandRun::new(CommandRunStatus::Failed))
            }
        };
        if run.status != CommandRunStatus::Succeeded {
            stopped = Some(match &run.error_message {
                Some(why) => format!("command {sequence} failed: {}", told(why)),
                None => format!("command {sequence} failed"),
            });
            break;
        }
    }
    let done = finish(services, id, stopped.is_some() || was_closed, was_closed).await?;
    if let Some((plan, is_open)) = done {
        tell(services, &fix, &plan, stopped, was_closed || !is_open).await;
    }
    Ok(())
}

/// Starts the plan of the fix `id`: the fix and its commands, or none when it is not an approved
/// plan that did not start yet.
async fn start(
    services: &RemediationServices,
    id: Uuid,
) -> Result<Option<(Suggestion, CommandPlan)>, sqlx::Error> {
    let mut transaction = services.pool.begin().await?;
    let Some(Held {
        fix,
        mut plan,
        is_open,
    }) = hold(&mut transaction, id).await?
    else {
        return Ok(None);
    };
    let has_started = plan
        .execution_status
        .is_some_and(|status| status != PlanExecutionStatus::NotStarted);
    if !is_open || has_started || fix.suggestion_type != SuggestionType::CommandPlan {
        return Ok(None);
    }
    plan.execution_status = Some(PlanExecutionStatus::Running);
    plan.execution_started_at = Some(iso_time(Utc::now()));
    write(&mut transaction, id, &plan).await?;
    transaction.commit().await?;
    Ok(Some((fix, plan)))
}

/// Hands `command` to its agent, unless the fix was settled meanwhile or its place takes it no
/// more (`startOneCommand`).
async fn hand_over_next(
    services: &RemediationServices,
    fix: &Suggestion,
    command: &PlanCommand,
) -> Result<Step, sqlx::Error> {
    // The plan was judged when it was composed: the rules, what its place allows, and what runs
    // there may have changed since.
    let why_not = if let Some(reason) = denied(command, &command.command) {
        Some(format!(
            "Refused by the remediation command policy at execution time: {}.",
            without_closing_full_stop(&reason)
        ))
    } else {
        let not_there = refusal(&services.pool, fix, command, &command.command, Purpose::Fix).await;
        let refused = match not_there {
            Some(reason) => Some(reason),
            None => outdated_rollback(services, fix, command).await,
        };
        refused.map(|reason| {
            format!(
                "Refused at execution time: {}.",
                without_closing_full_stop(&reason)
            )
        })
    };
    let mut transaction = services.pool.begin().await?;
    let Some(Held {
        mut plan, is_open, ..
    }) = hold(&mut transaction, fix.id).await?
    else {
        return Ok(Step::Closed);
    };
    if !is_open {
        return Ok(Step::Closed);
    }
    let now = Utc::now();
    let mut run = CommandRun::new(CommandRunStatus::Pending);
    run.started_at = Some(iso_time(now));
    let step = match why_not {
        Some(reason) => Err(HandOverError::Refused(reason)),
        None => {
            let name = format!("ai-approved-{}", command.sequence);
            hand_over(&mut transaction, fix, command, &command.command, &name, now).await
        }
    };
    let step = match step {
        Ok(job) => {
            run.runner_job_id = Some(job.to_string());
            Step::HandedOver(job)
        }
        Err(HandOverError::Refused(reason)) => {
            run.status = CommandRunStatus::Failed;
            run.completed_at = Some(iso_time(now));
            run.error_message = Some(reason);
            Step::Settled(run.clone())
        }
        Err(HandOverError::Database(error)) => return Err(error),
    };
    if let Some(stored) = with_sequence(&mut plan, command.sequence) {
        stored.execution = Some(run);
    }
    write(&mut transaction, fix.id, &plan).await?;
    transaction.commit().await?;
    Ok(step)
}

/// Why the rollback `command` would undo another rollout than the one it was approved for, or
/// that cannot be told; none for any other command.
async fn outdated_rollback(
    services: &RemediationServices,
    fix: &Suggestion,
    command: &PlanCommand,
) -> Option<String> {
    let change_id = command.rolled_back_change_id.as_deref()?;
    rollout_to_undo(services.clickhouse.as_deref(), fix.project_id, change_id)
        .await
        .err()
        .map(NotUndone::why)
}

fn with_sequence(plan: &mut CommandPlan, sequence: i64) -> Option<&mut PlanCommand> {
    plan.commands
        .iter_mut()
        .find(|command| command.sequence == sequence)
}

/// The undo of the change `command` on a cloud account, which ran and printed `output`, where it
/// may run with nobody asked as the account is set up now (`attachCloudUndo`); none for any other
/// command, or where the account cannot be read.
async fn undo_on_its_account(
    services: &RemediationServices,
    fix: &Suggestion,
    command: &PlanCommand,
    output: &str,
) -> Option<String> {
    let kind = command.resource_type.filter(|kind| kind.is_cloud())?;
    let account = Uuid::parse_str(command.resource_id.as_deref()?).ok()?;
    match get_status_for_resource(&services.pool, fix.project_id, kind, account, None).await {
        Ok(status) => {
            let status = status?;
            let posture = status.agent.and_then(|agent| agent.posture);
            let mode = status.ai_remediation_mode;
            undo_of_cloud_change(command, output, mode, posture.as_ref())
        }
        Err(error) => {
            tracing::error!(
                suggestion_id = %fix.id,
                sequence = command.sequence,
                %error,
                "the undo of an approved cloud change could not be written"
            );
            None
        }
    }
}

/// Keeps how the command `sequence` went, and `cloud_undo` with one that changed a cloud account:
/// what its plan says of it now. A run its undo settled first stays as it was settled.
async fn keep_run(
    services: &RemediationServices,
    id: Uuid,
    sequence: i64,
    run: CommandRun,
    cloud_undo: Option<String>,
) -> Result<Option<CommandRun>, sqlx::Error> {
    let mut kept = None;
    change(&services.pool, id, |plan| {
        if let Some(command) = with_sequence(plan, sequence) {
            let is_settled = command
                .execution
                .as_ref()
                .is_some_and(|kept| kept.status.is_settled());
            if !is_settled {
                let started_at = command
                    .execution
                    .as_ref()
                    .and_then(|kept| kept.started_at.clone());
                let has_succeeded = run.status == CommandRunStatus::Succeeded;
                command.execution = Some(CommandRun { started_at, ..run });
                if has_succeeded && command.resource_type.is_some_and(AiResourceType::is_cloud) {
                    command.rollback_command = cloud_undo;
                }
            }
            kept = command.execution.clone();
        }
    })
    .await?;
    Ok(kept)
}

/// Keeps who declares the object a command changed, as it was read just before, and - for one
/// that succeeded - what it changed, for its verification to watch: the plan as it is stored
/// then.
async fn keep_inspection(
    services: &RemediationServices,
    fix: &Suggestion,
    command: &PlanCommand,
    inspection: &Inspection,
    has_succeeded: bool,
) -> Result<Option<CommandPlan>, sqlx::Error> {
    let watch = if has_succeeded {
        inspection.changed(&services.pool, fix, command).await
    } else {
        None
    };
    change(&services.pool, fix.id, |plan| {
        if let Some(stored) = with_sequence(plan, command.sequence) {
            // What was read when the plan was composed stays where nothing was read now.
            if inspection.git_ops.is_some() {
                stored.git_ops.clone_from(&inspection.git_ops);
            }
            stored.revert_watch = watch;
        }
    })
    .await
}

/// The command `sequence` of `plan`.
fn with_sequence_of(plan: &CommandPlan, sequence: i64) -> Option<&PlanCommand> {
    plan.commands
        .iter()
        .find(|command| command.sequence == sequence)
}

/// Ends the run of the plan, its commands that never started skipped: the plan, and whether the
/// fix is still watched.
async fn finish(
    services: &RemediationServices,
    id: Uuid,
    has_failed: bool,
    was_closed: bool,
) -> Result<Option<(CommandPlan, bool)>, sqlx::Error> {
    let mut transaction = services.pool.begin().await?;
    let Some(Held {
        mut plan, is_open, ..
    }) = hold(&mut transaction, id).await?
    else {
        return Ok(None);
    };
    let mut is_first = was_closed;
    for command in &mut plan.commands {
        if command.execution.is_some() {
            continue;
        }
        let mut run = CommandRun::new(CommandRunStatus::Skipped);
        run.error_message = Some(if std::mem::take(&mut is_first) {
            "Skipped: this remediation was settled (verified, failed, or actioned by a human) before the command ran.".to_string()
        } else {
            "Skipped because an earlier command failed.".to_string()
        });
        command.execution = Some(run);
    }
    plan.execution_status = Some(if has_failed {
        PlanExecutionStatus::Failed
    } else {
        PlanExecutionStatus::Completed
    });
    plan.execution_completed_at = Some(iso_time(Utc::now()));
    write(&mut transaction, id, &plan).await?;
    transaction.commit().await?;
    Ok(Some((plan, is_open)))
}

/// Says on the feed how the plan's run went, and what it ran beside.
async fn tell(
    services: &RemediationServices,
    fix: &Suggestion,
    plan: &CommandPlan,
    stopped: Option<String>,
    was_settled_meanwhile: bool,
) {
    let count = plan.commands.len().to_string();
    let why = stopped
        .as_ref()
        .map(|why| format!(" — {why}"))
        .unwrap_or_default();
    let markdown = if was_settled_meanwhile {
        FeedMarkdown::template(
            &[
                "⚠️ **Approved AI command plan finished after its verification had already concluded**",
                ". Commands that had not started yet were skipped; the verification and rollback notes on this suggestion say what was judged and what was undone. Review the per-command record.",
            ],
            &[MarkdownArg::Text(&why)],
        )
    } else if let Some(stopped) = &stopped {
        FeedMarkdown::template(
            &[
                "⚠️ **Approved AI command plan did not complete** — ",
                "; the remaining commands were skipped. Review the per-command output on the suggestion. Verification will judge (and roll back) what ran.",
            ],
            &[MarkdownArg::Text(stopped)],
        )
    } else {
        FeedMarkdown::template(
            &[
                "⚡ **Approved AI command plan executed** (",
                " command(s)). Verification is watching the monitors for recovery.",
            ],
            &[MarkdownArg::Text(&count)],
        )
    };
    let went_wrong = was_settled_meanwhile || stopped.is_some();
    let note = FixNote {
        more_information: Some(commands_run(plan)),
        posts_to_channels: went_wrong,
        ..FixNote::on_the_feed(markdown.into_string()).in_color(if went_wrong {
            RED_500
        } else {
            GREEN_500
        })
    };
    say(services, fix, note).await;
}

/// Every command of the plan, in its order, where it ran and how it ended
/// (`describeCommandsRun`).
fn commands_run(plan: &CommandPlan) -> String {
    let lines = plan.commands.iter().map(|command| {
        FeedMarkdown::template(
            &["`", "` on ", ": ", ""],
            &[
                MarkdownArg::Text(&command.command),
                MarkdownArg::Text(&place_of(command)),
                MarkdownArg::Text(&outcome_of(command.execution.as_ref())),
            ],
        )
        .into_string()
    });
    format!("**Commands, in the order they ran**\n\n{}", numbered(lines))
}

/// `lines` as a numbered list.
pub(super) fn numbered(lines: impl Iterator<Item = String>) -> String {
    lines
        .zip(1..)
        .map(|(line, number): (String, usize)| format!("{number}. {line}"))
        .collect::<Vec<String>>()
        .join("\n")
}

/// Where a command runs, as the feed names it (`describeCommandTarget`).
pub(super) fn place_of(command: &PlanCommand) -> String {
    let named = |name: &Option<String>, id: &Option<String>| {
        name.as_ref()
            .or(id.as_ref())
            .map_or("(unknown)", String::as_str)
            .to_string()
    };
    match command.step_type {
        CommandStepType::ResourceCommand => format!(
            "{} \"{}\"",
            command.resource_type.map_or("resource", |kind| kind.noun()),
            named(&command.resource_name_snapshot, &command.resource_id)
        ),
        CommandStepType::Kubectl => format!(
            "cluster \"{}\"",
            named(
                &command.kubernetes_cluster_name_snapshot,
                &command.kubernetes_cluster_id
            )
        ),
        CommandStepType::Bash | CommandStepType::Ssh => {
            format!("Runner \"{}\"", command.runner_name_snapshot)
        }
    }
}

/// How a command, or its undo, ended, as the feed says it (`describeOutcome`).
pub(super) fn outcome_of(run: Option<&CommandRun>) -> String {
    let Some(run) = run else {
        return "not run".to_string();
    };
    let why = run
        .error_message
        .as_deref()
        .map(|why| format!(": {}", told(why)))
        .unwrap_or_default();
    match run.status {
        CommandRunStatus::Succeeded => match run.exit_code {
            Some(code) => format!("succeeded (exit code {code})"),
            None => "succeeded".to_string(),
        },
        CommandRunStatus::Failed => format!("failed{why}"),
        CommandRunStatus::Skipped => format!("skipped{why}"),
        CommandRunStatus::Pending | CommandRunStatus::Running => "not finished".to_string(),
    }
}

/// An error as a feed tells it: on one line, its start (`capForFeed`).
pub(super) fn told(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<&str>>().join(" ");
    if js::length(&text) > MAX_TOLD_CHARS {
        format!("{}…", js::slice(&text, MAX_TOLD_CHARS))
    } else {
        text
    }
}
