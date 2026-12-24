//! `AutoRemediation:VerifyRemediations`: whether each fix that ran helped (Node's
//! `RemediationVerifier`).
//!
//! A fix is not done when its runbook or its commands end: it is done when its incident or
//! alert is. Every minute, each fix that ran and is still watched is looked at:
//! - its run failed, or was still going when its window ended: it did not help;
//! - somebody resolved the incident or alert, or every monitor it is about is operational
//!   again: it helped;
//! - the incident or alert is about no monitor: the services and SLOs it names say, against how
//!   they were before the fix ([`super::telemetry_recovery`]);
//! - its window ended and the service is still not well: it did not help;
//! - nothing can tell: its verification is skipped, and nothing is said.
//!
//! What was found is written by one conditional UPDATE, so of two servers one says it: on the
//! feed of the incident or alert, and in its channels where a person may have to act. A fix
//! that helped resolves its incident or alert where its rule says so, and where nobody was asked
//! about it on its cluster or resource. One that did not is undone: a runbook by the one it names
//! for that ([`super::runbook_rollback`]), commands each by its own undo
//! ([`super::command_rollback`]). An undo a restart cut short is taken up by the same sweep.
//! Paging is never touched: it goes on, or stops, as it would have.
//!
//! What a kubectl command changed is read again while its fix is watched: one that Argo CD, Flux
//! or anything else on the cluster put back did not hold, whatever the monitors say. Once a
//! fix of commands is verified, or its undo settled, a change a GitOps controller puts back gets
//! the pull request that makes it last where its workload is declared ([`super::lasting_fix`]).

use std::time::Instant;

use chrono::{DateTime, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{GREEN_500, RED_500};
use ou_model_hooks::js;
use sqlx::{PgPool, Row};

use super::command_plan::{
    CommandPlan, CommandRunStatus, CommandStepType, PlanCommand, PlanExecutionStatus,
    RollbackStatus,
};
use super::command_rollback::{interrupted, undo_commands};
use super::feed::{say, FixNote};
use super::git_ops::RevertWatch;
use super::git_ops_inspector::put_back_now;
use super::lasting_fix;
use super::mcp_compensation::RollbackOutcome;
use super::mcp_plan::{McpCallPlan, McpCallStatus};
use super::mcp_rollback::undo_mcp_changes;
use super::resource_type::AiResourceType;
use super::runbook_rollback::{roll_back_runbook, ForwardRun};
use super::stored_plan::change;
use super::suggestion::{
    Suggestion, SuggestionStatus, SuggestionType, VerificationStatus, COLUMNS,
};
use super::telemetry_baseline::{time, TelemetryBaseline};
use super::telemetry_recovery::{RecoverySignal, RecoveryVerdict};
use super::telemetry_signals::{FixRun, RunTimes, Signals};
use super::{iso_time, RemediationServices};

/// The job that runs the sweep every minute.
pub const JOB_NAME: &str = "AutoRemediation:VerifyRemediations";

/// The most fixes one tick looks at.
const SWEEP_BATCH_SIZE: i64 = 100;
/// How often what a command changed is read again while its fix is watched. It is always read
/// before anything is said.
const PUT_BACK_LOOK_MINUTES: i64 = 2;
/// The most of a verification's note that is kept, in UTF-16 units (a `varchar(500)`).
const MAX_NOTE_CHARS: usize = 500;

/// What one tick found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerificationReport {
    /// Fixes that helped.
    pub verified: u64,
    /// Fixes that did not.
    pub failed: u64,
    /// Fixes nothing can tell of.
    pub skipped: u64,
    /// Fixes still inside their window.
    pub waiting: u64,
    /// Undos a restart had cut short that were taken up again.
    pub taken_up: u64,
    /// Fixes that could not be looked at, left to the next tick.
    pub errors: u64,
    /// What went wrong with the first of them.
    pub first_error: Option<String>,
}

impl VerificationReport {
    /// How many fixes the tick settled.
    pub fn settled(&self) -> u64 {
        self.verified + self.failed + self.skipped
    }

    /// The tick in words, for the job's run history.
    pub fn summary(&self) -> String {
        format!(
            "{} fix(es) helped, {} did not, nothing could tell of {}, {} are still being watched; {} cut-short undo(s) taken up; {} could not be looked at",
            self.verified, self.failed, self.skipped, self.waiting, self.taken_up, self.errors
        )
    }
}

/// The time, from a moment the tick started at: a tick that undoes a fix can take minutes.
#[derive(Debug, Clone, Copy)]
struct Clock {
    started_at: DateTime<Utc>,
    started: Instant,
}

impl Clock {
    fn now(&self) -> DateTime<Utc> {
        chrono::Duration::from_std(self.started.elapsed())
            .map_or(self.started_at, |elapsed| self.started_at + elapsed)
    }
}

/// Looks at the fixes that ran and are still watched at `now`, those whose window ends first
/// first, at most [`SWEEP_BATCH_SIZE`] a tick and while `keep_going` says so. Fails only when
/// they cannot be read: one that cannot be looked at is counted, and never stops the rest.
pub async fn verify_remediations(
    services: &RemediationServices,
    now: DateTime<Utc>,
    keep_going: &(dyn Fn() -> bool + Send + Sync),
) -> Result<VerificationReport, sqlx::Error> {
    let clock = Clock {
        started_at: now,
        started: Instant::now(),
    };
    let mut report = VerificationReport::default();
    for suggestion in read_watched(&services.pool).await? {
        if !keep_going() {
            break;
        }
        match verify(services, &suggestion, clock).await {
            Ok(Some(VerificationStatus::Verified)) => report.verified += 1,
            Ok(Some(VerificationStatus::Failed)) => report.failed += 1,
            Ok(Some(_)) => report.skipped += 1,
            Ok(None) => report.waiting += 1,
            Err(error) => {
                tracing::error!(
                    suggestion_id = %suggestion.id,
                    project_id = %suggestion.project_id,
                    %error,
                    "a fix could not be verified; the next tick tries again"
                );
                report.errors += 1;
                report.first_error.get_or_insert_with(|| {
                    format!("Fix {} could not be verified: {error}", suggestion.id)
                });
            }
        }
    }
    if keep_going() {
        report.taken_up = take_up_undos(services, clock, keep_going).await?;
    }
    Ok(report)
}

/// Takes up the undos a restart cut short: how many.
async fn take_up_undos(
    services: &RemediationServices,
    clock: Clock,
    keep_going: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, sqlx::Error> {
    let mut taken_up = 0;
    // One at a time: an undo can take minutes, and one not started is another tick's.
    while keep_going() {
        let Some(suggestion) = interrupted(&services.pool, clock.now()).await? else {
            break;
        };
        tracing::warn!(
            suggestion_id = %suggestion.id,
            project_id = %suggestion.project_id,
            "taking up the undo of a fix that a restart cut short"
        );
        let undone = undo_commands(services, &suggestion).await;
        // Its lasting pull request waited for the undo: withdrawn if it undid the change.
        lasting_fix::after_verification(services, &suggestion).await;
        if let Some(undone) = undone {
            if let Some(rollback_status) = undone.status {
                let note = suggestion.verification_note.as_deref().unwrap_or_default();
                add_to_note(&services.pool, &suggestion, note, &undone.summary).await;
                follow_up_after_command_undo(services, &suggestion, rollback_status).await;
            }
        }
        taken_up += 1;
    }
    Ok(taken_up)
}

/// The fixes that ran and are still watched. One whose approval was taken back, or that was
/// dismissed, is not: approving it again starts its verification again.
async fn read_watched(pool: &PgPool) -> Result<Vec<Suggestion>, sqlx::Error> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {COLUMNS} FROM "AutoRemediationSuggestion" s
           WHERE s."verificationStatus" = $1 AND s."status" IN ($2, $3) AND s."deletedAt" IS NULL
           ORDER BY s."verificationDeadlineAt" ASC NULLS LAST, s."_id" ASC
           LIMIT $4"#
    )))
    .bind(VerificationStatus::Pending.as_str())
    .bind(SuggestionStatus::Approved.as_str())
    .bind(SuggestionStatus::AutoExecuted.as_str())
    .bind(SWEEP_BATCH_SIZE)
    .fetch_all(pool)
    .await?;
    rows.iter().map(Suggestion::of_row).collect()
}

/// What a look at a fix found.
#[derive(Debug, Clone, PartialEq)]
struct Outcome {
    status: VerificationStatus,
    /// Why, as the fix keeps it and the feed says it.
    note: String,
    /// Whether the record's channels are told too (`pingWorkspace`).
    is_told: bool,
    /// Whether it resolves the incident or alert.
    resolves: bool,
    /// What its recovery was read from, when not from its monitors.
    verified_via: Option<RecoverySignal>,
    /// The run of its runbook, for what undoes it.
    runbook_run: Option<ForwardRun>,
}

impl Outcome {
    fn new(status: VerificationStatus, note: impl Into<String>, is_told: bool) -> Self {
        Self {
            status,
            note: note.into(),
            is_told,
            resolves: false,
            verified_via: None,
            runbook_run: None,
        }
    }

    /// Nothing can tell whether the fix helped.
    fn skipped(note: impl Into<String>) -> Self {
        Self::new(VerificationStatus::Skipped, note, false)
    }

    /// The fix did not help.
    fn failed(note: impl Into<String>) -> Self {
        Self::new(VerificationStatus::Failed, note, true)
    }

    /// It helped, and resolves its incident or alert where its rule says so, or nobody was asked
    /// about it.
    fn recovered(suggestion: &Suggestion, note: String, via: Option<RecoverySignal>) -> Self {
        Self {
            resolves: suggestion.auto_resolve_on_recovery,
            verified_via: via,
            ..Self::new(VerificationStatus::Verified, note, true)
        }
    }
}

/// Looks at one fix, and settles its verification once there is something to say: what it was
/// settled as, or none while it is still watched or somebody else settled it.
async fn verify(
    services: &RemediationServices,
    suggestion: &Suggestion,
    clock: Clock,
) -> Result<Option<VerificationStatus>, sqlx::Error> {
    let now = clock.now();
    let Some(outcome) = look_at(services, suggestion, now).await? else {
        return Ok(None);
    };
    if !settle(&services.pool, suggestion, &outcome, clock.now()).await? {
        return Ok(None);
    }
    if outcome.resolves {
        resolve_subject(services, suggestion, outcome.verified_via, clock.now()).await;
    }
    if outcome.status != VerificationStatus::Skipped {
        tell(services, suggestion, &outcome).await;
    }
    if outcome.status == VerificationStatus::Failed {
        undo(services, suggestion, &outcome, clock.now()).await;
    } else if suggestion.suggestion_type == SuggestionType::CommandPlan {
        // Verified, or nothing to verify against: nothing is undone, and a change a GitOps
        // controller puts back gets its lasting pull request (`triggerLastingGitOpsFix`).
        lasting_fix::after_verification(services, suggestion).await;
    }
    Ok(Some(outcome.status))
}

/// Settles the verification of a fix still watched as `outcome`: whether this call did
/// (`attemptVerificationTransition`).
async fn settle(
    pool: &PgPool,
    suggestion: &Suggestion,
    outcome: &Outcome,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let settled = sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "verificationStatus" = $3, "verificationCompletedAt" = $4,
               "verificationNote" = $5, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1 AND "verificationStatus" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(suggestion.id)
    .bind(VerificationStatus::Pending.as_str())
    .bind(outcome.status.as_str())
    .bind(now)
    .bind(js::slice(&outcome.note, MAX_NOTE_CHARS))
    .execute(pool)
    .await?;
    Ok(settled.rows_affected() > 0)
}

/// What a fix that ran says of itself before its recovery is asked about.
enum Ran {
    /// It did not run to its end, or there is nothing to ask about.
    Settled(Outcome),
    /// It is still running, inside its window.
    Running,
    /// It ran to its end.
    Done(DoneFix),
}

/// A fix that ran to its end, as its recovery is judged.
struct DoneFix {
    /// That it ran, as a note starts: 'Runbook "Restart checkout" completed'.
    what: String,
    /// What a note that it did not help ends with.
    failed_tail: &'static str,
    /// What a note that it helped ends with.
    verified_tail: String,
    /// Whether it is judged at the end of its window only: what it changed may be put back at
    /// any moment of it.
    holds_until_deadline: bool,
    /// When it ran, and how the service was before.
    run: FixRun,
    /// The run of its runbook.
    runbook_run: Option<ForwardRun>,
    /// The commands whose change is watched for being put back.
    watched: Vec<PlanCommand>,
}

/// What can be said of `suggestion` at `now`, or none while it is still watched (`evaluate`).
async fn look_at(
    services: &RemediationServices,
    suggestion: &Suggestion,
    now: DateTime<Utc>,
) -> Result<Option<Outcome>, sqlx::Error> {
    let is_over = suggestion.is_past_deadline(now);
    match suggestion.suggestion_type {
        SuggestionType::Runbook => {
            let run = RunbookRun::read(&services.pool, suggestion).await?;
            match look_at_runbook(suggestion, run.as_ref(), is_over) {
                Ran::Settled(outcome) => Ok(Some(outcome)),
                Ran::Running => Ok(None),
                Ran::Done(done) => judge(services, suggestion, done, now).await,
            }
        }
        SuggestionType::CommandPlan => {
            let plan = CommandPlan::parse(suggestion.command_plan.as_ref());
            match look_at_commands(plan.as_ref(), is_over) {
                Ran::Settled(outcome) => Ok(Some(outcome)),
                Ran::Running => Ok(None),
                Ran::Done(done) => judge(services, suggestion, done, now).await,
            }
        }
        SuggestionType::McpToolCalls => {
            let plan = McpCallPlan::parse(suggestion.mcp_tool_call_plan.as_ref());
            match look_at_mcp_calls(plan.as_ref(), is_over) {
                Ran::Settled(outcome) => Ok(Some(outcome)),
                Ran::Running => Ok(None),
                Ran::Done(done) => judge(services, suggestion, done, now).await,
            }
        }
    }
}

/// The run of a fix's runbook.
struct RunbookRun {
    status: String,
    times: RunTimes,
    run: ForwardRun,
}

impl RunbookRun {
    async fn read(pool: &PgPool, suggestion: &Suggestion) -> Result<Option<Self>, sqlx::Error> {
        let Some(id) = suggestion.runbook_execution_id else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "status", "startedAt", "completedAt", "runbookId", "triggerDetails"
               FROM "RunbookExecution" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await?;
        row.map(|row| {
            Ok(Self {
                status: row.try_get("status")?,
                times: RunTimes {
                    started_at: row.try_get("startedAt")?,
                    ended_at: row.try_get("completedAt")?,
                },
                run: ForwardRun {
                    runbook_id: row.try_get("runbookId")?,
                    trigger_details: row.try_get("triggerDetails")?,
                },
            })
        })
        .transpose()
    }
}

fn look_at_runbook(suggestion: &Suggestion, run: Option<&RunbookRun>, is_over: bool) -> Ran {
    if suggestion.runbook_execution_id.is_none() {
        return Ran::Settled(Outcome::skipped(
            "No runbook execution was recorded for this suggestion.",
        ));
    }
    let Some(RunbookRun { status, times, run }) = run else {
        return Ran::Settled(Outcome::skipped("The runbook execution no longer exists."));
    };
    let name = suggestion.runbook_name();
    let failed = |note: String, is_told: bool| {
        Ran::Settled(Outcome {
            is_told,
            runbook_run: Some(run.clone()),
            ..Outcome::failed(note)
        })
    };
    match status.as_str() {
        "Failed" => failed(
            format!("Runbook \"{name}\" failed — remediation was not verified."),
            true,
        ),
        // Whoever cancelled it knows.
        "Cancelled" => failed(
            format!("Runbook \"{name}\" was cancelled — remediation was not verified."),
            false,
        ),
        "Completed" => Ran::Done(DoneFix {
            what: format!("Runbook \"{name}\" completed"),
            failed_tail: "",
            verified_tail: String::new(),
            holds_until_deadline: false,
            run: FixRun {
                times: *times,
                baseline: None,
            },
            runbook_run: Some(run.clone()),
            watched: Vec::new(),
        }),
        _ if is_over => failed(
            format!("Runbook \"{name}\" did not complete within the verification window."),
            true,
        ),
        _ => Ran::Running,
    }
}

/// A fix of commands: its plan says how they went (`evaluateCommandPlan`).
fn look_at_commands(plan: Option<&CommandPlan>, is_over: bool) -> Ran {
    let Some(plan) = plan else {
        return Ran::Settled(Outcome::skipped(
            "No command plan was recorded for this suggestion.",
        ));
    };
    match plan.execution_status {
        Some(PlanExecutionStatus::Failed) => Ran::Settled(Outcome::failed(
            "The AI command plan did not complete — a command failed.",
        )),
        Some(PlanExecutionStatus::Completed) => {
            let watched = || plan.commands.iter().filter(|command| is_watched(command));
            Ran::Done(DoneFix {
                what: "The AI command remediation completed".to_string(),
                failed_tail: "",
                verified_tail: watched().find_map(will_be_put_back).unwrap_or_default(),
                // Argo CD puts a change back within seconds, Flux at its next reconciliation,
                // minutes away: monitors that recovered right after the fix prove nothing yet.
                holds_until_deadline: watched().any(|command| {
                    command
                        .git_ops
                        .as_ref()
                        .is_some_and(|owner| owner.reconciles_on_its_own && owner.puts_back)
                }),
                run: FixRun {
                    times: RunTimes::of_commands(plan),
                    baseline: TelemetryBaseline::parse(
                        plan.telemetry_verification_baseline.as_ref(),
                    ),
                },
                runbook_run: None,
                watched: watched().cloned().collect(),
            })
        }
        // Not started, or still running: what ran it may have died on the way.
        _ if is_over => Ran::Settled(Outcome::failed(
            "The AI command plan did not complete within the verification window.",
        )),
        _ => Ran::Running,
    }
}

/// Whether what a command changed is watched for being put back (`getWatchedCommands`).
pub(super) fn is_watched(command: &PlanCommand) -> bool {
    command.step_type == CommandStepType::Kubectl
        && command.revert_watch.is_some()
        && command
            .execution
            .as_ref()
            .is_some_and(|run| run.status == CommandRunStatus::Succeeded)
}

/// What a note that the fix helped says of a change that will not last
/// (`describeFixThatWillBePutBack`).
fn will_be_put_back(command: &PlanCommand) -> Option<String> {
    let owner = command.git_ops.as_ref().filter(|owner| owner.puts_back)?;
    Some(format!(
        " {} declares {}/{} and had not put the change back by the end of the window, but its next sync or upgrade will: make the same change where it is declared, so it lasts.",
        owner.describe(),
        owner.object_kind,
        owner.object_name
    ))
}

/// A fix through MCP servers: its record says how each change went (`evaluateMcpToolCalls`).
fn look_at_mcp_calls(plan: Option<&McpCallPlan>, is_over: bool) -> Ran {
    let Some(plan) = plan.filter(|plan| !plan.calls.is_empty()) else {
        return Ran::Settled(Outcome::skipped(
            "No change through an MCP server was recorded for this fix.",
        ));
    };
    let is_any = |status: McpCallStatus| plan.calls.iter().any(|call| call.status == status);
    if is_any(McpCallStatus::Failed) {
        return Ran::Settled(Outcome::failed(
            "The fix through MCP servers did not complete — a change failed. Nothing was undone: review the changes that were made.",
        ));
    }
    if is_any(McpCallStatus::Running) || is_any(McpCallStatus::Proposed) {
        return if is_over {
            Ran::Settled(Outcome::failed(
                "The fix through MCP servers did not complete within the verification window.",
            ))
        } else {
            Ran::Running
        };
    }
    // Every change was skipped: the fix was settled before any was made.
    if plan.sent_calls() == 0 {
        return Ran::Settled(Outcome::skipped(
            "No change through an MCP server was made for this fix.",
        ));
    }
    Ran::Done(DoneFix {
        what: "The fix through MCP servers was made".to_string(),
        failed_tail: " Nothing was undone.",
        verified_tail: String::new(),
        holds_until_deadline: false,
        run: FixRun {
            times: RunTimes::of_mcp_calls(plan),
            baseline: TelemetryBaseline::parse(plan.telemetry_verification_baseline.as_ref()),
        },
        runbook_run: None,
        watched: Vec::new(),
    })
}

/// Whether the service recovered after `done`, or none while its window is open and it did not
/// yet.
async fn judge(
    services: &RemediationServices,
    suggestion: &Suggestion,
    done: DoneFix,
    now: DateTime<Utc>,
) -> Result<Option<Outcome>, sqlx::Error> {
    let is_over = suggestion.is_past_deadline(now);
    let mut monitors = None;
    if let Some(subject) = suggestion.subject() {
        if subject.is_resolved(&services.pool).await? {
            return Ok(Some(Outcome::new(
                VerificationStatus::Verified,
                format!(
                    "The {} was resolved within the verification window.",
                    subject.noun()
                ),
                false,
            )));
        }
        monitors = subject.are_monitors_operational(&services.pool).await?;
    }
    let outcome = match monitors {
        None => judge_by_signals(services, suggestion, &done, is_over, now).await?,
        Some(true) if is_over || !done.holds_until_deadline => Some(Outcome::recovered(
            suggestion,
            format!(
                "{} and the monitor(s) returned to an operational state within the verification window.{}",
                done.what, done.verified_tail
            ),
            None,
        )),
        Some(false) if is_over => Some(Outcome::failed(format!(
            "{} but the service did not recover within the verification window — escalation continues as normal.{}",
            done.what, done.failed_tail
        ))),
        Some(_) => None,
    };
    // A change that does not stand any more is never said to have helped.
    let put_back = find_put_back(
        &services.pool,
        suggestion,
        &done.watched,
        outcome.is_some(),
        now,
    )
    .await;
    if let Some(note) = put_back {
        return Ok(Some(Outcome::failed(note)));
    }
    Ok(outcome.map(|outcome| Outcome {
        runbook_run: done.runbook_run,
        ..outcome
    }))
}

/// Looks whether what the `watched` commands changed was put back, reading each object when it
/// is due - always when the fix `is_concluding` - and keeps what was found on the plan: the note
/// of the first that was (`findPutBackFix`). A read that fails finds nothing.
async fn find_put_back(
    pool: &PgPool,
    suggestion: &Suggestion,
    watched: &[PlanCommand],
    is_concluding: bool,
    now: DateTime<Utc>,
) -> Option<String> {
    let mut found = None;
    let mut looked = Vec::new();
    for command in watched {
        let Some(watch) = &command.revert_watch else {
            continue;
        };
        if watch.put_back_at.is_some() {
            found.get_or_insert_with(|| put_back_note(command, watch));
            continue;
        }
        let is_due = is_concluding
            || watch
                .last_checked_at
                .as_deref()
                .and_then(time)
                .is_none_or(|at| now - at >= chrono::Duration::minutes(PUT_BACK_LOOK_MINUTES));
        if !is_due {
            continue;
        }
        let put_back = put_back_now(pool, suggestion, command, watch).await;
        let mut watch = RevertWatch {
            last_checked_at: Some(iso_time(now)),
            ..watch.clone()
        };
        if let Some(fields) = put_back.filter(|fields| !fields.is_empty()) {
            watch.put_back_at = Some(iso_time(now));
            watch.put_back_fields = fields;
            found.get_or_insert_with(|| put_back_note(command, &watch));
        }
        looked.push((command.sequence, watch));
    }
    if !looked.is_empty() {
        let kept = change(pool, suggestion.id, |plan| {
            for (sequence, watch) in looked {
                for command in &mut plan.commands {
                    if command.sequence == sequence {
                        command.revert_watch = Some(watch.clone());
                    }
                }
            }
        })
        .await;
        if let Err(error) = kept {
            tracing::error!(
                suggestion_id = %suggestion.id,
                %error,
                "what a look at a watched fix found was not kept"
            );
        }
    }
    found
}

/// The note of a fix found put back: who put it back, what, and where the lasting change goes
/// (`describePutBackFix`).
fn put_back_note(command: &PlanCommand, watch: &RevertWatch) -> String {
    let what = watch.describe_put_back();
    let after = watch
        .put_back_at
        .as_deref()
        .and_then(time)
        .zip(time(&watch.captured_at))
        .map_or(0, |(at, ran)| (at - ran).num_seconds().max(0));
    // When verification found it, which is after it was put back.
    let when = if after < 90 {
        "within a minute or two".to_string()
    } else {
        format!("about {} minutes", (after + 30) / 60)
    };
    let text = &command.command;
    match &command.git_ops {
        Some(owner) => format!(
            "The fix did not hold: {} declares {}/{} and put back what \"{text}\" changed ({what}); verification found it back {when} after the fix ran. A kubectl change of what it declares cannot last there: {}. Escalation continues as normal.",
            owner.describe(),
            owner.object_kind,
            owner.object_name,
            owner.lasting_fix()
        ),
        None => {
            let object = format!("{}/{}", watch.kind, watch.name);
            format!("The fix did not hold: something on the cluster put back what \"{text}\" changed on {object} ({what}) — a GitOps controller, a Helm upgrade, an operator or an autoscaler; verification found it back {when} after the fix ran. Make the change where {object} is declared. Escalation continues as normal.")
        }
    }
}

/// Judges a fix whose incident or alert is about no monitor by the services and SLOs it names
/// (`settleTelemetryOrSloOutcome`). The readings from before the fix are kept the first time
/// they are taken, so every look compares with the same ones.
async fn judge_by_signals(
    services: &RemediationServices,
    suggestion: &Suggestion,
    done: &DoneFix,
    is_over: bool,
    now: DateTime<Utc>,
) -> Result<Option<Outcome>, sqlx::Error> {
    let signals = Signals {
        pool: &services.pool,
        clickhouse: services.clickhouse.as_deref(),
    };
    let Some(judged) = signals.judge(suggestion, &done.run, now).await else {
        return Ok(Some(Outcome::skipped(
            "There are no monitors, linked services, or SLOs to verify recovery against.",
        )));
    };
    let evaluation = judged.evaluation;
    let waits = !is_over
        && match evaluation.verdict {
            RecoveryVerdict::Recovered => done.holds_until_deadline,
            RecoveryVerdict::StillDegraded => true,
            RecoveryVerdict::InsufficientSignal => evaluation.can_wait,
        };
    if waits {
        if let Some(baseline) = &judged.captured {
            keep_baseline(&services.pool, suggestion, baseline).await;
        }
        return Ok(None);
    }
    Ok(Some(match evaluation.verdict {
        RecoveryVerdict::Recovered => Outcome::recovered(
            suggestion,
            format!(
                "{} and recovery was verified within the verification window. {}{}",
                done.what, evaluation.summary, done.verified_tail
            ),
            evaluation.signal,
        ),
        RecoveryVerdict::StillDegraded => Outcome::failed(format!(
            "{} but the service did not recover within the verification window — {} Escalation continues as normal.{}",
            done.what, evaluation.summary, done.failed_tail
        )),
        RecoveryVerdict::InsufficientSignal => Outcome::skipped(evaluation.summary),
    }))
}

/// Keeps the readings from before a fix with its commands or changes, unless some are kept
/// already (`persistBaselineOnSuggestion`). A runbook's fix has nowhere to keep them, and reads
/// them again. What cannot be kept is read again too.
async fn keep_baseline(pool: &PgPool, suggestion: &Suggestion, baseline: &TelemetryBaseline) {
    let column = match suggestion.suggestion_type {
        SuggestionType::CommandPlan => "commandPlan",
        SuggestionType::McpToolCalls => "mcpToolCallPlan",
        SuggestionType::Runbook => return,
    };
    let kept = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "{column}" = "{column}" || jsonb_build_object('telemetryVerificationBaseline', $2::jsonb),
               "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL AND jsonb_typeof("{column}") = 'object'
             AND "{column}" -> 'telemetryVerificationBaseline' IS NULL"#
    )))
    .bind(suggestion.id)
    .bind(baseline.to_json())
    .execute(pool)
    .await;
    if let Err(error) = kept {
        tracing::error!(
            suggestion_id = %suggestion.id,
            %error,
            "how the service was before a fix was not kept"
        );
    }
}

/// Resolves the fix's incident or alert, saying what recovered (`systemResolveSubject`). One
/// that cannot be resolved stays open, for a person.
async fn resolve_subject(
    services: &RemediationServices,
    suggestion: &Suggestion,
    via: Option<RecoverySignal>,
    now: DateTime<Utc>,
) {
    let Some(subject) = suggestion.subject() else {
        return;
    };
    let fix = match suggestion.suggestion_type {
        SuggestionType::CommandPlan => "the AI command remediation".to_string(),
        SuggestionType::McpToolCalls => "the fix through MCP servers".to_string(),
        SuggestionType::Runbook => format!("runbook \"{}\"", suggestion.runbook_name()),
    };
    let rule = suggestion
        .rule_name_snapshot
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or("AI rule");
    let recovered = match via {
        None => "\") completed and the monitor(s) recovered within the verification window.",
        Some(RecoverySignal::ServiceTelemetry) => {
            "\") completed and the service telemetry recovered within the verification window."
        }
        Some(RecoverySignal::ServiceLevelObjective) => {
            "\") completed and the SLO recovered within the verification window."
        }
    };
    let root_cause = FeedMarkdown::template(
        &[
            "Auto-resolved by auto-remediation: ",
            " (rule \"",
            recovered,
        ],
        &[MarkdownArg::Text(&fix), MarkdownArg::Text(rule)],
    );
    let resolved = subject
        .resolve(
            services,
            suggestion.project_id,
            &root_cause.into_string(),
            now,
        )
        .await;
    if let Err(error) = resolved {
        tracing::error!(
            suggestion_id = %suggestion.id,
            project_id = %suggestion.project_id,
            %error,
            "an incident or alert whose fix helped was not resolved"
        );
    }
}

/// Says what was found on the feed, and in the channels where a person may have to act.
async fn tell(services: &RemediationServices, suggestion: &Suggestion, outcome: &Outcome) {
    let (start, color) = if outcome.status == VerificationStatus::Verified {
        ("✅ **Auto-remediation verification:** ", GREEN_500)
    } else {
        ("⚠️ **Auto-remediation verification:** ", RED_500)
    };
    let markdown =
        FeedMarkdown::template(&[start, ""], &[MarkdownArg::Text(&outcome.note)]).into_string();
    let note = FixNote {
        posts_to_channels: outcome.is_told,
        ..FixNote::on_the_feed(markdown).in_color(color)
    };
    say(services, suggestion, note).await;
}

/// Undoes a fix that did not help, as far as this server can, and adds what came of it to its
/// note (`rollBackAndFollowUp`, `rollBackRunbookAndFollowUp`).
async fn undo(
    services: &RemediationServices,
    suggestion: &Suggestion,
    outcome: &Outcome,
    now: DateTime<Utc>,
) {
    let undone = match suggestion.suggestion_type {
        SuggestionType::Runbook => {
            roll_back_runbook(services, suggestion, outcome.runbook_run.as_ref(), now).await
        }
        // An undo that did not settle is taken up again, and says then what it came to. Only
        // once it ran may the change get its lasting pull request: not if the undo undid it, is
        // still undoing it, or could not undo all of it - and one the controller had put back,
        // with nothing else to undo, gets it now (`rollBackAndFollowUp`).
        SuggestionType::CommandPlan => {
            let undone = undo_commands(services, suggestion).await;
            lasting_fix::after_verification(services, suggestion).await;
            if let Some(undone) = undone {
                if let Some(rollback_status) = undone.status {
                    add_to_note(&services.pool, suggestion, &outcome.note, &undone.summary).await;
                    follow_up_after_command_undo(services, suggestion, rollback_status).await;
                    return;
                }
            }
            return;
        }
        // Its changes are undone by the undo tools its servers name; the note no longer says
        // that nothing was undone. Once the undo settled, OneUptime AI tries again through the
        // servers, proposing what it finds (`rollBackMcpAndFollowUp`,
        // `triggerCompensatingFollowUp`).
        SuggestionType::McpToolCalls => {
            let Some(undone) = undo_mcp_changes(services, suggestion).await else {
                return;
            };
            if undone.outcome == RollbackOutcome::AlreadyAttempted {
                return;
            }
            if undone.outcome != RollbackOutcome::NoRollbackConfigured {
                let note = without_nothing_was_undone(&outcome.note);
                add_to_note(&services.pool, suggestion, &note, &undone.summary).await;
            }
            crate::fix_rules::start_follow_up_mcp_fix(
                &services.pool,
                suggestion.project_id,
                suggestion.auto_remediation_rule_id,
                suggestion.incident_id,
                suggestion.alert_id,
            )
            .await;
            return;
        }
    };
    if let Some(undone) = undone {
        add_to_note(&services.pool, suggestion, &outcome.note, &undone).await;
    }
}

/// Starts a follow-up cluster or resource remediation round once a failed `CommandPlan`'s
/// rollback has settled (`rollBackAndFollowUp`). When rollback failed, forces Suggest mode so a
/// human reviews before anything else changes on top of a partially rolled-back state.
async fn follow_up_after_command_undo(
    services: &RemediationServices,
    suggestion: &Suggestion,
    rollback_status: RollbackStatus,
) {
    let force_suggest = rollback_status == RollbackStatus::Failed;
    let force_reason = force_suggest.then_some(
        "the previous fix's rollback did not complete, so its change may still be applied",
    );

    if suggestion.kubernetes_cluster_id.is_none() {
        if let (Some(kind_raw), Some(resource_id)) =
            (suggestion.resource_type.as_deref(), suggestion.resource_id)
        {
            if let Some(resource_type) = AiResourceType::from_value(kind_raw) {
                crate::fix_rules::start_follow_up_resource_remediation(
                    &services.pool,
                    suggestion.project_id,
                    resource_type,
                    resource_id,
                    suggestion.incident_id,
                    suggestion.alert_id,
                    force_suggest,
                    force_reason,
                )
                .await;
                return;
            }
        }
    }

    if let Some(cluster_id) = suggestion.kubernetes_cluster_id {
        crate::fix_rules::start_follow_up_cluster_remediation(
            &services.pool,
            suggestion.project_id,
            cluster_id,
            suggestion.incident_id,
            suggestion.alert_id,
            force_suggest,
            force_reason,
        )
        .await;
    }
}

/// A note without the "Nothing was undone" it ended with, for one whose undo ran
/// (`stripNothingWasUndoneSuffix`: `/\s*Nothing was undone(?:: review the changes that were
/// made)?\.?\s*$/i`).
fn without_nothing_was_undone(note: &str) -> String {
    let trimmed = note.trim_end_matches(crate::llm::is_js_white_space);
    for ending in [
        "nothing was undone: review the changes that were made.",
        "nothing was undone: review the changes that were made",
        "nothing was undone.",
        "nothing was undone",
    ] {
        let Some(start) = trimmed.len().checked_sub(ending.len()) else {
            continue;
        };
        if trimmed.is_char_boundary(start) && trimmed[start..].eq_ignore_ascii_case(ending) {
            return trimmed[..start]
                .trim_matches(crate::llm::is_js_white_space)
                .to_string();
        }
    }
    trimmed
        .trim_matches(crate::llm::is_js_white_space)
        .to_string()
}

/// Keeps `note`, and what undoing the fix came to after it, as what its verification found.
async fn add_to_note(pool: &PgPool, suggestion: &Suggestion, note: &str, undone: &str) {
    let note = format!("{note} {undone}");
    let kept = sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion"
           SET "verificationNote" = $2, "updatedAt" = now(), "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(suggestion.id)
    .bind(js::slice(note.trim_start(), MAX_NOTE_CHARS))
    .execute(pool)
    .await;
    if let Err(error) = kept {
        tracing::error!(
            suggestion_id = %suggestion.id,
            %error,
            "what undoing a fix came to was not kept in its note"
        );
    }
}

#[cfg(test)]
mod note_tests {
    use super::without_nothing_was_undone;

    #[test]
    fn a_note_whose_undo_ran_no_longer_says_nothing_was_undone() {
        assert_eq!(
            without_nothing_was_undone("The fix through MCP servers did not complete — a change failed. Nothing was undone: review the changes that were made."),
            "The fix through MCP servers did not complete — a change failed."
        );
        assert_eq!(
            without_nothing_was_undone("It was made. nothing was undone.  "),
            "It was made."
        );
        assert_eq!(
            without_nothing_was_undone("Kept as it is."),
            "Kept as it is."
        );
    }
}

#[cfg(test)]
#[path = "verifier_tests.rs"]
mod coverage_tests;
