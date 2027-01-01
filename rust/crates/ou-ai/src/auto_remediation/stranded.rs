//! `AutoRemediation:SettleStrandedSuggestions`: a fix whose AI run ended without settling it
//! (Node's `RemediationPlanRunner.settleStrandedPlanningSuggestions`).
//!
//! A run settles its fix as the last thing it does, and several of its ends never come to that:
//! it waited in the queue for too long, it failed for good, its server died under it, it
//! answered nothing, or the write that settles the fix failed once the run was complete. Such a
//! fix would stay `Planning` for ever, and its incident's page would say that AI is picking a
//! runbook for as long.
//!
//! Each is settled for what is true of it:
//! - a fix that changed nothing has none to apply (`NoneApplicable`);
//! - a fix that already ran commands, or sent changes to an MCP server, is never said to have
//!   done nothing: it ran (`AutoExecuted`), and its verification judges what it did.
//!
//! Both say why, on the fix and on the feed of its incident or alert. The second is told in
//! that record's channels too: somebody has to look at what was changed.

use chrono::{DateTime, Duration, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::RED_500;
use sqlx::Row;

use super::command_plan::{CommandPlan, PlanExecutionStatus};
use super::feed::{say, FixNote};
use super::mcp_plan::{change_count, McpCallPlan};
use super::round_name::{cluster_in_round_name, CLUSTER_ROUND_NAME_PREFIX};
use super::suggestion::{
    attempt_status_transition, StatusTransition, Suggestion, SuggestionStatus, SuggestionType,
    COLUMNS,
};
use super::RemediationServices;

/// The job that runs the sweep every minute.
pub const JOB_NAME: &str = "AutoRemediation:SettleStrandedSuggestions";

/// The most fixes one tick settles.
const SWEEP_BATCH_SIZE: i64 = 100;

/// How long a run that completed has to settle its fix before it is taken to have said nothing.
const COMPLETED_RUN_SETTLE_GRACE_MINUTES: i64 = 5;

/// How long a fix may name no run - its server died between making the fix and the run - or a
/// run that is not there yet: one tried again names its new run a moment before it is made.
const UNLINKED_PLANNING_GRACE_MINUTES: i64 = 10;

/// What one tick did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StrandedReport {
    /// Fixes that changed nothing, settled as not applying.
    pub nothing_done: u64,
    /// Fixes that already changed something, settled as made and left to their verification.
    pub interrupted: u64,
    /// Fixes that could not be settled, left to the next tick.
    pub failed: u64,
    /// What went wrong with the first of them.
    pub first_error: Option<String>,
}

impl StrandedReport {
    /// How many fixes the tick settled.
    pub fn settled(&self) -> u64 {
        self.nothing_done + self.interrupted
    }

    /// The tick in words, for the job's run history.
    pub fn summary(&self) -> String {
        format!(
            "settled {} stranded fix(es): {} changed nothing, {} had already made changes, which are being verified; {} could not be settled",
            self.settled(),
            self.nothing_done,
            self.interrupted,
            self.failed
        )
    }
}

/// How a stranded fix was settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Settled {
    /// It changed nothing.
    NothingDone,
    /// It had already changed something.
    Interrupted,
    /// The run, or a person, settled it first.
    BySomebodyElse,
}

/// Settles the fixes stranded at `now`, the longest waiting first, at most
/// [`SWEEP_BATCH_SIZE`] a tick and while `keep_going` says so. Fails only when they cannot be
/// read: one that cannot be settled is counted, and never stops the rest.
pub async fn settle_stranded_suggestions(
    services: &RemediationServices,
    now: DateTime<Utc>,
    keep_going: &(dyn Fn() -> bool + Send + Sync),
) -> Result<StrandedReport, sqlx::Error> {
    let mut report = StrandedReport::default();
    for (suggestion, reason) in read_stranded(services, now).await? {
        if !keep_going() {
            break;
        }
        match settle(services, &suggestion, reason, now).await {
            Ok(Settled::NothingDone) => report.nothing_done += 1,
            Ok(Settled::Interrupted) => report.interrupted += 1,
            Ok(Settled::BySomebodyElse) => {}
            Err(error) => {
                tracing::error!(
                    suggestion_id = %suggestion.id,
                    project_id = %suggestion.project_id,
                    %error,
                    "a stranded fix was not settled; the next tick tries again"
                );
                report.failed += 1;
                report.first_error.get_or_insert_with(|| {
                    format!("Fix {} could not be settled: {error}", suggestion.id)
                });
            }
        }
    }
    Ok(report)
}

/// The fixes stranded at `now`, each with why (`getStrandedReason`). The grace each case has is
/// in the read, so fixes whose run is still at work never fill the batch ahead of a stranded
/// one.
async fn read_stranded(
    services: &RemediationServices,
    now: DateTime<Utc>,
) -> Result<Vec<(Suggestion, &'static str)>, sqlx::Error> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT {COLUMNS}, r."status" AS "runStatus"
           FROM "AutoRemediationSuggestion" s
           LEFT JOIN "AIRun" r ON r."_id" = s."aiRunId" AND r."deletedAt" IS NULL
           WHERE s."status" = $1
             AND s."deletedAt" IS NULL
             AND CASE
                   WHEN s."aiRunId" IS NULL THEN s."createdAt" < $2
                   WHEN r."_id" IS NULL THEN COALESCE(s."updatedAt" <= $2, TRUE)
                   WHEN r."status" = 'Completed' THEN r."completedAt" < $3
                   ELSE r."status" IN ('Error', 'Cancelled', 'Stale')
                 END
           ORDER BY s."createdAt" ASC, s."_id" ASC
           LIMIT $4"#
    )))
    .bind(SuggestionStatus::Planning.as_str())
    .bind(now - Duration::minutes(UNLINKED_PLANNING_GRACE_MINUTES))
    .bind(now - Duration::minutes(COMPLETED_RUN_SETTLE_GRACE_MINUTES))
    .bind(SWEEP_BATCH_SIZE)
    .fetch_all(&services.pool)
    .await?;
    rows.iter()
        .filter_map(|row| Some((row, Suggestion::of_one_row(row)?)))
        .map(|(row, suggestion)| {
            let run_status: Option<String> = row.try_get("runStatus")?;
            let reason = match (suggestion.ai_run_id, run_status.as_deref()) {
                (None, _) => "planning never started",
                (Some(_), None) => "the planning run no longer exists",
                (Some(_), Some("Error")) => "the planning run failed",
                (Some(_), Some("Cancelled")) => {
                    "the planning run expired in the queue before it could start"
                }
                (Some(_), Some("Stale")) => "the planning run stopped responding",
                (Some(_), Some(_)) => "the planning run completed without recording a proposal",
            };
            Ok((suggestion, reason))
        })
        .collect()
}

/// Settles one stranded fix, and says so once it is this call that did. A fix's own run settles
/// one an earlier attempt of it left half made this way too (`settleInterruptedFix`).
pub(super) async fn settle(
    services: &RemediationServices,
    suggestion: &Suggestion,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<Settled, sqlx::Error> {
    let source = describe_source(suggestion);
    let source = MarkdownArg::Text(&source);
    let why = MarkdownArg::Text(reason);
    let said = |literals: &[&str], values: &[MarkdownArg<'_>]| {
        FeedMarkdown::template(literals, values).into_string()
    };
    match suggestion.suggestion_type {
        SuggestionType::CommandPlan => {
            // Each command is recorded before it is sent: a plan that holds a record of one may
            // have changed something.
            let plan = CommandPlan::parse(suggestion.command_plan.as_ref())
                .filter(|plan| plan.started_commands() > 0);
            if let Some(mut plan) = plan {
                plan.execution_status = Some(PlanExecutionStatus::Failed);
                let started = plan.started_commands().to_string();
                return leave_to_verification(
                    services,
                    suggestion,
                    StatusTransition {
                        rationale_markdown: Some(said(
                            &[
                                "The AI remediation run was interrupted (",
                                "). The commands recorded on this suggestion DID run — review them and their outputs. Verification proceeds on the usual window.",
                            ],
                            &[why],
                        )),
                        command_plan: Some(plan.to_json()),
                        mcp_tool_call_plan: None,
                        verify_until: Some(suggestion.verification_deadline(now)),
                    },
                    FixNote::told(said(
                        &[
                            "⚡ **",
                            ": the AI command run was interrupted after executing ",
                            " command(s).** Review the executed commands on the suggestion; verification is watching the monitors.",
                        ],
                        &[source, MarkdownArg::Text(&started)],
                    )),
                )
                .await;
            }
            say_nothing_was_done(
                services,
                suggestion,
                said(
                    &[
                        "The AI fix did not finish — ",
                        ". Nothing was run or proposed.",
                    ],
                    &[why],
                ),
                said(
                    &[
                        "⚡ **",
                        ": the AI fix did not finish** (",
                        ") — nothing was run or proposed.",
                    ],
                    &[source, why],
                ),
            )
            .await
        }
        SuggestionType::McpToolCalls => {
            let sent = McpCallPlan::parse(suggestion.mcp_tool_call_plan.as_ref())
                .map_or(0, |plan| plan.sent_calls());
            if sent > 0 {
                let ai_name = services.ai_name();
                let changes = change_count(sent);
                return leave_to_verification(
                    services,
                    suggestion,
                    StatusTransition {
                        rationale_markdown: Some(said(
                            &[
                                "The fix through MCP servers was interrupted (",
                                "). The changes recorded on this fix were sent - review them and what each server answered. Verification proceeds on the usual window.",
                            ],
                            &[why],
                        )),
                        command_plan: None,
                        mcp_tool_call_plan: None,
                        verify_until: Some(suggestion.verification_deadline(now)),
                    },
                    FixNote::told(said(
                        &[
                            "⚠️ **",
                            "'s fix through MCP servers was interrupted after it sent ",
                            ".** Review them on the Remediation card; verification is watching the monitors.",
                        ],
                        &[MarkdownArg::Text(&ai_name), MarkdownArg::Text(&changes)],
                    ))
                    .in_color(RED_500),
                )
                .await;
            }
            say_nothing_was_done(
                services,
                suggestion,
                said(
                    &[
                        "The fix through MCP servers did not finish — ",
                        ". Nothing was changed.",
                    ],
                    &[why],
                ),
                said(
                    &[
                        "⚡ **",
                        ": the fix through MCP servers did not finish** (",
                        ") — nothing was changed.",
                    ],
                    &[source, why],
                ),
            )
            .await
        }
        SuggestionType::Runbook => {
            say_nothing_was_done(
                services,
                suggestion,
                said(
                    &[
                        "AI planning did not produce a proposal — ",
                        ". No runbook was proposed; you can still start one manually from the Runbooks card.",
                    ],
                    &[why],
                ),
                said(
                    &[
                        "⚡ **",
                        ": AI planning did not complete** (",
                        ") — no runbook was proposed.",
                    ],
                    &[source, why],
                ),
            )
            .await
        }
    }
}

/// Settles a fix that changed nothing: none applies, for `rationale`, and the feed says so.
async fn say_nothing_was_done(
    services: &RemediationServices,
    suggestion: &Suggestion,
    rationale: String,
    entry: String,
) -> Result<Settled, sqlx::Error> {
    let set = StatusTransition {
        rationale_markdown: Some(rationale),
        ..StatusTransition::default()
    };
    let moved = attempt_status_transition(
        &services.pool,
        suggestion.id,
        SuggestionStatus::Planning,
        SuggestionStatus::NoneApplicable,
        &set,
    )
    .await?;
    if !moved {
        return Ok(Settled::BySomebodyElse);
    }
    say(services, suggestion, FixNote::on_the_feed(entry)).await;
    Ok(Settled::NothingDone)
}

/// Settles a fix that had already changed something: it ran, and its verification judges it.
async fn leave_to_verification(
    services: &RemediationServices,
    suggestion: &Suggestion,
    set: StatusTransition,
    note: FixNote,
) -> Result<Settled, sqlx::Error> {
    let moved = attempt_status_transition(
        &services.pool,
        suggestion.id,
        SuggestionStatus::Planning,
        SuggestionStatus::AutoExecuted,
        &set,
    )
    .await?;
    if !moved {
        return Ok(Settled::BySomebodyElse);
    }
    say(services, suggestion, note).await;
    Ok(Settled::Interrupted)
}

/// What the feed calls the fix (`describeStrandedSource`). A round on a cluster or a resource is
/// called by its own name, which says which one - also once the cluster is deleted, when its
/// name is all that says so. Any other is its rule's.
pub(super) fn describe_source(suggestion: &Suggestion) -> String {
    let name = suggestion
        .rule_name_snapshot
        .as_deref()
        .filter(|name| !name.is_empty());
    let was_a_clusters = suggestion.auto_remediation_rule_id.is_none()
        && name.is_some_and(|name| cluster_in_round_name(name).is_some());
    if suggestion.kubernetes_cluster_id.is_some() || was_a_clusters {
        return name.unwrap_or(CLUSTER_ROUND_NAME_PREFIX).to_string();
    }
    let has_resource = suggestion
        .resource_type
        .as_deref()
        .is_some_and(|kind| !kind.is_empty())
        && suggestion.resource_id.is_some();
    if has_resource {
        return name.unwrap_or("AI remediation").to_string();
    }
    format!("AI rule \"{}\"", name.unwrap_or("AI rule"))
}
