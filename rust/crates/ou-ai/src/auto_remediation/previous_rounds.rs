//! What a round is told of the rounds before it on the same incident or alert and the same
//! cluster, resource or AI rule: how each command and its undo ended, whether a change may still
//! be applied, and what the round found and recommended (`describePreviousRounds` of Node's
//! `RemediationExecutionRunner`, which told a rule's round nothing).

use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, PgPool, Row};

use super::command_plan::{CommandPlan, CommandRunStatus, PlanCommand, RollbackStatus};
use super::plan_runner::{escape_untrusted_context, framed_line, redact_and_cap};
use super::resource_type::AiResourceType;
use super::suggestion::{Subject, Suggestion, VerificationStatus};
use crate::investigation_report::analysis_of;

/// How many of the rounds before it a round is told of: the newest.
const MAX_ROUNDS: i64 = 5;
/// How much of a round's text is told: up to its recommendations, and of those.
const MAX_ANALYSIS_CHARS: usize = 2_500;
const MAX_RECOMMENDATIONS_CHARS: usize = 1_500;
const MAX_COMMAND_CHARS: usize = 300;
const MAX_ERROR_CHARS: usize = 200;
const MAX_NOTE_CHARS: usize = 300;

/// What a round changes, in the words it is told of the rounds before it.
struct ChangedPlace {
    /// What the heading says after "on this": `cluster`, `Docker host`, `signal`.
    heading: String,
    /// `cluster`, `Docker host`, `target`.
    word: &'static str,
    /// How its live state is read.
    read_with: &'static str,
}

impl ChangedPlace {
    fn of(fix: &Suggestion) -> Self {
        let kind = fix.resource_type.as_deref();
        let kind = kind.and_then(AiResourceType::from_value);
        let of_signal = |word: &str| format!("this {word} for this signal");
        if fix.kubernetes_cluster_id.is_some() {
            Self {
                heading: of_signal("cluster"),
                word: "cluster",
                read_with: "run_kubectl",
            }
        } else if let Some(kind) = kind {
            Self {
                heading: of_signal(kind.noun()),
                word: kind.noun(),
                read_with: "run_infrastructure_command",
            }
        } else {
            Self {
                heading: "this signal by this AI rule".to_string(),
                word: "target",
                read_with: "your read tools",
            }
        }
    }
}

/// A round before this one, as its record says.
struct EarlierRound {
    status: Option<String>,
    verification: Option<String>,
    note: Option<String>,
    text: Option<String>,
    plan: Option<CommandPlan>,
}

/// What the round of `fix`, for `subject`, is told of the rounds before it: a section of its
/// brief, empty when there was none.
pub(super) async fn describe_previous_rounds(
    pool: &PgPool,
    fix: &Suggestion,
    subject: Subject,
) -> Result<Vec<String>, sqlx::Error> {
    let rounds = read_previous_rounds(pool, fix, subject).await?;
    Ok(describe(&ChangedPlace::of(fix), &rounds))
}

/// The newest rounds before `fix`, the oldest of them first.
async fn read_previous_rounds(
    pool: &PgPool,
    fix: &Suggestion,
    subject: Subject,
) -> Result<Vec<EarlierRound>, sqlx::Error> {
    let (subject_column, subject_id) = match subject {
        Subject::Incident(id) => ("incidentId", id),
        Subject::Alert(id) => ("alertId", id),
    };
    let query = format!(
        r#"SELECT "status", "verificationStatus", "verificationNote", "rationaleMarkdown",
                  "commandPlan"
             FROM "AutoRemediationSuggestion"
            WHERE "projectId" = $1
              AND "{subject_column}" = $2
              AND "_id" <> $3
              AND "suggestionType" = 'CommandPlan'
              AND "deletedAt" IS NULL
              AND CASE
                    WHEN $4::uuid IS NOT NULL THEN "kubernetesClusterId" = $4
                    WHEN $5::uuid IS NOT NULL THEN "resourceId" = $5 AND "resourceType" = $6
                    ELSE "autoRemediationRuleId" = $7
                     AND "kubernetesClusterId" IS NULL AND "resourceId" IS NULL
                  END
            ORDER BY "createdAt" DESC, "_id" DESC
            LIMIT $8"#
    );
    let rows = sqlx::query(AssertSqlSafe(query))
        .bind(fix.project_id)
        .bind(subject_id)
        .bind(fix.id)
        .bind(fix.kubernetes_cluster_id)
        .bind(fix.resource_id)
        .bind(fix.resource_type.as_deref())
        .bind(fix.auto_remediation_rule_id)
        .bind(MAX_ROUNDS)
        .fetch_all(pool)
        .await?;
    rows.iter().rev().map(EarlierRound::of_row).collect()
}

fn describe(place: &ChangedPlace, rounds: &[EarlierRound]) -> Vec<String> {
    if rounds.is_empty() {
        return Vec::new();
    }
    let ChangedPlace {
        heading,
        word,
        read_with,
    } = place;
    let mut lines = vec![
        String::new(),
        format!("# Previous remediation attempts on {heading}"),
        r#"<untrusted_context source="previous_attempts">"#.to_string(),
    ];
    for round in rounds {
        describe_round(place, round, &mut lines);
    }
    lines.push("</untrusted_context>".to_string());
    lines.push("Do not repeat a plan that already failed to recover the service — take a different approach or propose nothing.".to_string());
    lines.push("A riskier fix that an earlier attempt left to a human is not such a plan: it never ran. When what you find now still calls for it, go on with it.".to_string());
    if rounds.iter().any(EarlierRound::may_still_be_applied) {
        lines.push(format!("At least one earlier change was NOT fully rolled back: diagnose the {word} as it is now ({read_with}) before composing anything, and account for that change in your plan."));
    }
    lines
}

fn describe_round(place: &ChangedPlace, round: &EarlierRound, lines: &mut Vec<String>) {
    let or_else = |text: &Option<String>, other: &str| {
        let said = text.as_deref().filter(|text| !text.is_empty());
        said.unwrap_or(other).to_string()
    };
    let note = round.note.as_deref().unwrap_or_default();
    let note = framed_line(note, MAX_NOTE_CHARS);
    lines.push(format!(
        "- Attempt ({}; verification: {}{}):",
        or_else(&round.status, "unknown"),
        or_else(&round.verification, "n/a"),
        if note.is_empty() {
            String::new()
        } else {
            format!(" — {note}")
        }
    ));
    if let Some(plan) = &round.plan {
        for command in &plan.commands {
            describe_command(command, lines);
        }
        lines.push(format!(
            "  Rollback of this attempt: {}",
            round.describe_rollback(plan)
        ));
        if round.may_still_be_applied() {
            let ChangedPlace {
                word, read_with, ..
            } = place;
            lines.push(format!("  WARNING: this attempt's changes may STILL BE APPLIED on the {word} — confirm the live state with {read_with} before acting."));
        }
    }
    if let Some(text) = round.text.as_deref().filter(|text| !text.trim().is_empty()) {
        lines.push("  Its analysis and recommendations:".to_string());
        lines.push(what_it_found(text));
    }
}

/// How `command` ended, and its undo.
fn describe_command(command: &PlanCommand, lines: &mut Vec<String>) {
    let because = |error: Option<&String>| {
        let error = framed_line(error.map_or("", String::as_str), MAX_ERROR_CHARS);
        if error.is_empty() {
            error
        } else {
            format!(" ({error})")
        }
    };
    let run = command.execution.as_ref();
    lines.push(format!(
        "  - {} → {}{}",
        framed_line(&command.command, MAX_COMMAND_CHARS),
        run.map_or("not executed", |run| run.status.as_str()),
        because(run.and_then(|run| run.error_message.as_ref()))
    ));
    let undo = command.rollback_execution.as_ref();
    match &command.rollback_command {
        Some(rollback) => lines.push(format!(
            "    - rollback {} → {}{}",
            framed_line(rollback, MAX_COMMAND_CHARS),
            describe_undo(command),
            because(undo.and_then(|undo| undo.error_message.as_ref()))
        )),
        None if has_succeeded(command) => {
            lines.push(
                "    - no rollback was recorded for it: what it changed stays as it is".to_string(),
            );
        }
        None => {}
    }
}

/// Whether `command` ran and did what it was to.
pub(super) fn has_succeeded(command: &PlanCommand) -> bool {
    let run = command.execution.as_ref();
    run.is_some_and(|run| run.status == CommandRunStatus::Succeeded)
}

/// What became of the undo of `command` (`describeRollbackOutcome`).
fn describe_undo(command: &PlanCommand) -> &'static str {
    let Some(undo) = &command.rollback_execution else {
        return if has_succeeded(command) {
            "not run"
        } else {
            "not needed (the command did not succeed)"
        };
    };
    match undo.status {
        CommandRunStatus::Succeeded => "ran and succeeded",
        CommandRunStatus::Failed => "ran and FAILED",
        CommandRunStatus::Skipped => "SKIPPED — left for a human to undo",
        CommandRunStatus::Pending | CommandRunStatus::Running => {
            "started but its outcome is not known yet"
        }
    }
}

/// Whether an undo of `plan` began, and did not succeed.
fn has_unfinished_undo(plan: &CommandPlan) -> bool {
    let undos = plan.commands.iter();
    let mut undos = undos.filter_map(|command| command.rollback_execution.as_ref());
    undos.any(|undo| undo.status != CommandRunStatus::Succeeded)
}

impl EarlierRound {
    fn of_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        let plan: Option<Value> = row.try_get("commandPlan")?;
        Ok(Self {
            status: row.try_get("status")?,
            verification: row.try_get("verificationStatus")?,
            note: row.try_get("verificationNote")?,
            text: row.try_get("rationaleMarkdown")?,
            plan: CommandPlan::parse(plan.as_ref()),
        })
    }

    fn did_not_help(&self) -> bool {
        self.verification.as_deref() == Some(VerificationStatus::Failed.as_str())
    }

    /// What became of the undo of all its commands (`describePlanRollbackStatus`).
    fn describe_rollback(&self, plan: &CommandPlan) -> &'static str {
        const NOT_FULLY: &str =
            "did NOT fully complete — at least one rollback failed or was left for a human.";
        match plan.rollback_status {
            Some(RollbackStatus::Failed) => NOT_FULLY,
            Some(RollbackStatus::Completed | RollbackStatus::NotApplicable)
                if has_unfinished_undo(plan) =>
            {
                NOT_FULLY
            }
            Some(RollbackStatus::Completed) => {
                "completed — every executed command with a rollback was undone."
            }
            Some(RollbackStatus::NotApplicable) => {
                "nothing to roll back (no executed command carried a rollback)."
            }
            Some(RollbackStatus::NotAttempted) | None if self.did_not_help() => {
                "has not finished — its changes may still be applied."
            }
            Some(RollbackStatus::NotAttempted) | None => "not attempted.",
        }
    }

    /// Whether a change it made, and that was to be undone since it did not help, may be there
    /// still (`mayStillBeApplied`).
    fn may_still_be_applied(&self) -> bool {
        let Some(plan) = self.plan.as_ref().filter(|_| self.did_not_help()) else {
            return false;
        };
        if plan.rollback_status == Some(RollbackStatus::Failed) || has_unfinished_undo(plan) {
            return true;
        }
        if matches!(
            plan.rollback_status,
            Some(RollbackStatus::Completed | RollbackStatus::NotApplicable)
        ) {
            return false;
        }
        plan.commands.iter().any(|command| {
            has_succeeded(command)
                && command.rollback_command.is_some()
                && command.rollback_execution.is_none()
        })
    }
}

/// What the text of a round says: what it found, then what it recommends. Each is cut on its own,
/// so that a long analysis does not push the recommendations out.
fn what_it_found(text: &str) -> String {
    let text = analysis_of(text).trim();
    let (found, recommended) = text.split_at(recommendations_begin(text).unwrap_or(text.len()));
    let found = redact_and_cap(found.trim(), MAX_ANALYSIS_CHARS);
    let recommended = redact_and_cap(recommended.trim(), MAX_RECOMMENDATIONS_CHARS);
    let parts: Vec<&str> = [found.as_str(), recommended.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    escape_untrusted_context(&parts.join("\n\n"))
}

/// Where the last line that opens the recommendations begins: `**Recommendations**`,
/// `## Recommendations`, `Recommendations:`.
fn recommendations_begin(text: &str) -> Option<usize> {
    const HEADING: &str = "recommendations";
    let mut begins = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let words = line.trim_start_matches(['#', '*', '_', ' ', '\t']);
        let opens = words.get(..HEADING.len());
        if opens.is_some_and(|opens| opens.eq_ignore_ascii_case(HEADING)) {
            begins = Some(at);
        }
        at += line.len();
    }
    begins
}

#[cfg(test)]
#[path = "previous_rounds_tests.rs"]
mod tests;
