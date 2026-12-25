//! A round of an AI fix: what it checked, why it found no fix, what it already applied outside
//! OneUptime, and whether it may be tried again (Node's `Types/AutoRemediation/RemediationRound`
//! and `Utils/AutoRemediation/RemediationRound`).

use chrono::SecondsFormat;
use ou_model_hooks::js;
use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::agent_command::{
    INFRASTRUCTURE_RESULT_UNKNOWN_EVENT_PREFIX, KUBECTL_RESULT_UNKNOWN_EVENT_PREFIX,
};
use crate::store::{AiRunEventRecord, AiRunRecord};

use super::command_plan::CommandPlan;
use super::mcp_plan::McpCallPlan;

/// Maximum number of recent `AIRunEvent` rows examined for a remediation round.
pub const MAX_ROUND_EVENTS: usize = 500;
/// Tool name used by an auto-remediation round to explain why it ended without a fix.
pub const EXPLAIN_NO_FIX_TOOL_NAME: &str = "explain_no_fix";
/// Maximum length (UTF-16 units) of `explanation.reason`.
pub const MAX_EXPLANATION_REASON_LENGTH: usize = 600;
/// Maximum number of `ruledOutFixes` returned in an explanation.
pub const MAX_RULED_OUT_FIXES: usize = 5;
/// Maximum length (UTF-16 units) of `ruledOutFixes[].fix`.
pub const MAX_RULED_OUT_FIX_LENGTH: usize = 300;
/// Maximum length (UTF-16 units) of `ruledOutFixes[].whyNot`.
pub const MAX_RULED_OUT_WHY_NOT_LENGTH: usize = 500;
/// Maximum number of commands listed per ruled-out fix.
pub const MAX_RULED_OUT_FIX_COMMANDS: usize = 5;
/// Maximum length (UTF-16 units) of a check or ruled-out-fix command.
pub const MAX_ROUND_COMMAND_LENGTH: usize = 300;
/// Maximum number of checks returned (the most recent checks, in order).
pub const MAX_ROUND_CHECKS: usize = 50;
/// Maximum length (UTF-16 units) of a check's `why`.
pub const MAX_ROUND_CHECK_WHY_LENGTH: usize = 200;
/// Maximum length (UTF-16 units) of a check's `error`.
pub const MAX_ROUND_CHECK_ERROR_LENGTH: usize = 300;
/// Maximum length (UTF-16 units) of an MCP server or tool name in a check.
pub const MAX_ROUND_MCP_NAME_LENGTH: usize = 120;

const RUN_KUBECTL_TOOL_NAME: &str = "run_kubectl";
const RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME: &str = "run_infrastructure_command";
const CALL_MCP_TOOL_TOOL_NAME: &str = "call_mcp_tool";
const MCP_CALL_NOT_RUN_ENDING: &str = " (not run)";

const LIFECYCLE_EVENT_TYPES: [&str; 4] =
    ["RunStarted", "AttemptEnded", "RunFailed", "RunCompleted"];

const TOOL_EVENT_TYPES: [&str; 3] = ["ToolCallStarted", "ToolCallCompleted", "ToolCallFailed"];

const CHECK_TOOL_NAMES: [&str; 3] = [
    RUN_KUBECTL_TOOL_NAME,
    RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME,
    CALL_MCP_TOOL_TOOL_NAME,
];

const NOT_A_CHECK_TOOL_NAMES: [&str; 12] = [
    RUN_KUBECTL_TOOL_NAME,
    RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME,
    EXPLAIN_NO_FIX_TOOL_NAME,
    "propose_remediation_commands",
    "execute_remediation_command",
    "roll_back_change",
    "list_command_targets",
    "list_cluster_access",
    "list_infrastructure_access",
    "read_tool_output",
    "list_mcp_tools",
    CALL_MCP_TOOL_TOOL_NAME,
];

/// Whether `status` is a terminal `AIRun` status (`AIRunStatusHelper.isTerminalStatus`).
pub fn is_terminal_run_status(status: &str) -> bool {
    matches!(
        status,
        "Completed" | "NoFixFound" | "Error" | "Cancelled" | "Stale"
    )
}

/// Whether `status` is a non-answer terminal `AIRun` status (`AIRunStatusHelper.didNotFinish`).
pub fn did_run_not_finish(status: &str) -> bool {
    matches!(status, "Error" | "Stale" | "Cancelled")
}

/// Collapses runs of whitespace into single spaces, trims, and clips at `max_length` UTF-16 code
/// units with `"…"` (`clipRoundText`).
pub fn clip_round_text(value: Option<&Value>, max_length: usize) -> String {
    let Some(raw) = value.and_then(Value::as_str) else {
        return String::new();
    };
    clip_round_str(raw, max_length)
}

fn clip_round_str(raw: &str, max_length: usize) -> String {
    let folded: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if js::length(&folded) <= max_length {
        return folded;
    }
    let prefix = js::slice(&folded, max_length.saturating_sub(1)).trim_end();
    format!("{prefix}…")
}

/// What a round already executed outside OneUptime (`RemediationRoundAppliedSteps`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundAppliedSteps {
    /// Commands recorded with an execution state.
    pub command_count: usize,
    /// External MCP tool changes sent (`Running`, `Succeeded`, or `Failed`).
    pub change_count: usize,
    /// Whether a runbook execution was started for this suggestion.
    pub is_runbook_started: bool,
}

impl RoundAppliedSteps {
    /// Whether the round recorded at least one external change (`hasRemediationRoundAppliedSteps`).
    pub const fn has_applied_steps(self) -> bool {
        self.command_count > 0 || self.change_count > 0 || self.is_runbook_started
    }
}

/// Computes what a round already applied outside OneUptime (`getRoundAppliedSteps`).
pub fn get_round_applied_steps(
    command_plan: Option<&Value>,
    mcp_tool_call_plan: Option<&Value>,
    runbook_execution_id: Option<&str>,
) -> RoundAppliedSteps {
    let command_count = match CommandPlan::parse(command_plan) {
        Some(plan) => plan
            .commands
            .iter()
            .filter(|cmd| cmd.execution.is_some())
            .count(),
        None => command_plan
            .and_then(|p| p.get("commands"))
            .and_then(Value::as_array)
            .map(|cmds| {
                cmds.iter()
                    .filter(|c| {
                        c.get("execution").is_some_and(Value::is_object)
                            || c.get("runnerJobId")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.trim().is_empty())
                    })
                    .count()
            })
            .unwrap_or(0),
    };
    let change_count = McpCallPlan::parse(mcp_tool_call_plan)
        .map(|plan| plan.sent_calls())
        .unwrap_or(0);
    let is_runbook_started = runbook_execution_id.is_some_and(|id| !id.trim().is_empty());

    RoundAppliedSteps {
        command_count,
        change_count,
        is_runbook_started,
    }
}

/// Why a remediation round may not be tried again (`RemediationRoundTryAgainRefusal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoundTryAgainRefusal {
    /// The suggestion has no `aiRunId` (e.g. a rule-matched runbook).
    NoRound,
    /// Its run is still `Queued`, `Running`, or `WaitingForApproval`.
    StillWorking,
    /// Its run finished (`Completed` / `NoFixFound`) or the suggestion already settled.
    Finished,
    /// The round already applied a command, MCP change, or runbook execution.
    PartlyApplied,
    /// The parent incident is already resolved.
    IncidentResolved,
    /// The parent alert is already resolved.
    AlertResolved,
    /// Another caller just retried or updated the suggestion concurrently.
    AlreadyStarted,
}

impl RoundTryAgainRefusal {
    /// Exact user-facing refusal sentence matching Node's `REMEDIATION_ROUND_TRY_AGAIN_REFUSALS`.
    pub const fn message(self) -> &'static str {
        match self {
            Self::NoRound => {
                "OneUptime AI did not work this fix out, so there is nothing to try again."
            }
            Self::StillWorking => "OneUptime AI is still working on this fix.",
            Self::Finished => {
                "OneUptime AI finished working on this fix, so there is nothing to try again."
            }
            Self::PartlyApplied => {
                "OneUptime AI made a change for this fix before it stopped, so it does not start the fix again: that could make the same change twice. Check what it changed, then finish the fix yourself."
            }
            Self::IncidentResolved => {
                "This incident is resolved, so OneUptime AI does not try to fix it."
            }
            Self::AlertResolved => {
                "This alert is resolved, so OneUptime AI does not try to fix it."
            }
            Self::AlreadyStarted => "Someone has just started this fix again.",
        }
    }
}

/// Evaluates whether a round may be tried again (`getRoundTryAgainRefusal`).
pub fn get_round_try_again_refusal(
    suggestion_status: &str,
    ai_run_id: Option<&str>,
    run_status: Option<&str>,
    applied_steps: RoundAppliedSteps,
) -> Option<RoundTryAgainRefusal> {
    if ai_run_id.is_none_or(|id| id.trim().is_empty()) {
        return Some(RoundTryAgainRefusal::NoRound);
    }
    if let Some(status) = run_status {
        if !is_terminal_run_status(status) {
            return Some(RoundTryAgainRefusal::StillWorking);
        }
        if !did_run_not_finish(status) {
            return Some(RoundTryAgainRefusal::Finished);
        }
    }
    // Check applied steps before suggestion status so a partly-applied fix always says so.
    if applied_steps.has_applied_steps() {
        return Some(RoundTryAgainRefusal::PartlyApplied);
    }
    if !matches!(suggestion_status, "NoneApplicable" | "Planning") {
        return Some(RoundTryAgainRefusal::Finished);
    }
    None
}

/// An external MCP change recorded on the fix's plan (`RoundMcpChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundMcpChange {
    /// Snapshot of the MCP server name.
    pub server_name: String,
    /// MCP server identifier.
    pub server_id: String,
    /// Tool name on the server.
    pub tool: String,
}

/// Extracts all recorded external MCP changes from `mcpToolCallPlan` (`getRoundMcpChanges`).
pub fn get_round_mcp_changes(mcp_tool_call_plan: Option<&Value>) -> Vec<RoundMcpChange> {
    McpCallPlan::parse(mcp_tool_call_plan)
        .map(|plan| {
            plan.calls
                .into_iter()
                .map(|call| RoundMcpChange {
                    server_name: call.server_name_snapshot,
                    server_id: call.server_id,
                    tool: call.tool_name,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn is_round_mcp_change(server: &str, tool: &str, changes: &[RoundMcpChange]) -> bool {
    let normalized_server = server.trim().to_ascii_lowercase();
    if normalized_server.is_empty() {
        return false;
    }
    changes.iter().any(|change| {
        change.tool == tool
            && (change.server_name.trim().to_ascii_lowercase() == normalized_server
                || change.server_id.trim().to_ascii_lowercase() == normalized_server)
    })
}

/// Status of one diagnostic check run by an auto-remediation round.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RoundCheckStatus {
    /// Completed cleanly.
    Ran,
    /// Returned an error or could not run.
    Failed,
    /// Handed off to an agent whose result never came back.
    Unknown,
    /// Still executing.
    Running,
    /// Attempt or run stopped before completion.
    Stopped,
}

/// Server and tool name of a read-only external MCP check (`RemediationRoundMcpToolCall`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundMcpToolCall {
    /// Clipped MCP server name.
    pub server: String,
    /// Clipped MCP tool name.
    pub tool: String,
}

/// One diagnostic check shown in the Remediation step (`RemediationRoundCheck`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundCheck {
    /// Command executed (`""` for an MCP read-only tool call).
    pub command: String,
    /// External MCP server + tool name when this check was a read-only MCP call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_tool: Option<RoundMcpToolCall>,
    /// Rationale supplied by the AI.
    pub why: String,
    /// Outcome status.
    pub status: RoundCheckStatus,
    /// ISO-8601 start timestamp.
    pub at: String,
    /// Clipped failure message, if any.
    pub error: String,
}

/// Extracts the server's failure message from `Error calling {tool} on {server}: {msg}`
/// (`readMcpToolCallFailure`). Returns `None` when the call never reached a server.
fn read_mcp_tool_call_failure(error_message: &str, tool: &str, server: &str) -> Option<String> {
    if tool.is_empty() {
        return None;
    }
    let prefix = format!("Error calling {tool} on ");
    let rest = error_message.strip_prefix(&prefix)?;
    let trimmed_server = server.trim();
    if !trimmed_server.is_empty() {
        let server_prefix = format!("{trimmed_server}: ");
        if rest.len() >= server_prefix.len()
            && rest
                .get(..server_prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(&server_prefix))
        {
            return Some(rest[server_prefix.len()..].to_string());
        }
    }
    match rest.find(": ") {
        Some(idx) => Some(rest[idx + 2..].to_string()),
        None => Some(rest.to_string()),
    }
}

fn start_mcp_check(
    event: &AiRunEventRecord,
    changes: &[RoundMcpChange],
) -> Option<(RoundCheck, RoundMcpToolCall)> {
    let args = event.tool_arguments.as_ref()?.as_object()?;
    let raw_server = args.get("server")?.as_str()?;
    let raw_tool = args.get("tool")?.as_str()?;
    let server = clip_round_str(raw_server, MAX_ROUND_MCP_NAME_LENGTH);
    let tool = clip_round_str(raw_tool, MAX_ROUND_MCP_NAME_LENGTH);
    if server.is_empty() || tool.is_empty() || is_round_mcp_change(raw_server, raw_tool, changes) {
        return None;
    }
    let check = RoundCheck {
        command: String::new(),
        mcp_tool: Some(RoundMcpToolCall { server, tool }),
        why: clip_round_text(args.get("rationale"), MAX_ROUND_CHECK_WHY_LENGTH),
        status: RoundCheckStatus::Running,
        at: event
            .created_at
            .to_rfc3339_opts(SecondsFormat::Millis, true),
        error: String::new(),
    };
    let raw_call = RoundMcpToolCall {
        server: raw_server.to_string(),
        tool: raw_tool.to_string(),
    };
    Some((check, raw_call))
}

/// Filters `events` to lifecycle + tool events from the newest [`MAX_ROUND_EVENTS`] entries for
/// `project_id`, preserved in ascending order.
pub fn filter_round_events<'a>(
    events: &'a [AiRunEventRecord],
    project_id: &str,
) -> Vec<&'a AiRunEventRecord> {
    let project_events: Vec<&AiRunEventRecord> = events
        .iter()
        .filter(|event| event.project_id.eq_ignore_ascii_case(project_id))
        .collect();
    let start = project_events.len().saturating_sub(MAX_ROUND_EVENTS);
    project_events[start..]
        .iter()
        .copied()
        .filter(|event| {
            LIFECYCLE_EVENT_TYPES.contains(&event.event_type.as_str())
                || TOOL_EVENT_TYPES.contains(&event.event_type.as_str())
        })
        .collect()
}

/// Pairs `ToolCallStarted` with `ToolCallCompleted`/`ToolCallFailed` events for `run_kubectl`,
/// `run_infrastructure_command`, and read-only `call_mcp_tool` checks (`getRoundChecks`).
pub fn get_round_checks(
    events: &[&AiRunEventRecord],
    is_run_over: bool,
    mcp_changes: &[RoundMcpChange],
) -> Vec<RoundCheck> {
    let mut checks: Vec<RoundCheck> = Vec::new();
    let mut open_idx: Option<usize> = None;
    let mut open_tool_name = String::new();
    let mut open_mcp_call: Option<RoundMcpToolCall> = None;

    let close_open = |checks: &mut Vec<RoundCheck>,
                      open_idx: &mut Option<usize>,
                      open_tool_name: &mut String,
                      open_mcp_call: &mut Option<RoundMcpToolCall>,
                      status: RoundCheckStatus,
                      error: String| {
        if let Some(idx) = open_idx.take() {
            if let Some(check) = checks.get_mut(idx) {
                check.status = status;
                check.error = error;
            }
        }
        open_tool_name.clear();
        *open_mcp_call = None;
    };

    let drop_open = |checks: &mut Vec<RoundCheck>,
                     open_idx: &mut Option<usize>,
                     open_tool_name: &mut String,
                     open_mcp_call: &mut Option<RoundMcpToolCall>| {
        if let Some(idx) = open_idx.take() {
            if idx + 1 == checks.len() {
                checks.pop();
            }
        }
        open_tool_name.clear();
        *open_mcp_call = None;
    };

    for event in events {
        if matches!(
            event.event_type.as_str(),
            "RunStarted" | "AttemptEnded" | "RunFailed"
        ) {
            if open_idx.is_some() {
                close_open(
                    &mut checks,
                    &mut open_idx,
                    &mut open_tool_name,
                    &mut open_mcp_call,
                    RoundCheckStatus::Stopped,
                    String::new(),
                );
            }
            continue;
        }

        let tool_name = event.tool_name.as_deref().unwrap_or("");
        if !CHECK_TOOL_NAMES.contains(&tool_name) {
            continue;
        }

        if event.event_type == "ToolCallStarted" {
            if open_idx.is_some() {
                close_open(
                    &mut checks,
                    &mut open_idx,
                    &mut open_tool_name,
                    &mut open_mcp_call,
                    RoundCheckStatus::Stopped,
                    String::new(),
                );
            }
            if tool_name == CALL_MCP_TOOL_TOOL_NAME {
                if let Some((check, raw_call)) = start_mcp_check(event, mcp_changes) {
                    checks.push(check);
                    open_idx = Some(checks.len() - 1);
                    open_tool_name = tool_name.to_string();
                    open_mcp_call = Some(raw_call);
                }
                continue;
            }
            let args = event.tool_arguments.as_ref().and_then(Value::as_object);
            let command = clip_round_text(
                args.and_then(|obj| obj.get("command")),
                MAX_ROUND_COMMAND_LENGTH,
            );
            if command.is_empty() {
                continue;
            }
            checks.push(RoundCheck {
                command,
                mcp_tool: None,
                why: clip_round_text(
                    args.and_then(|obj| obj.get("rationale")),
                    MAX_ROUND_CHECK_WHY_LENGTH,
                ),
                status: RoundCheckStatus::Running,
                at: event
                    .created_at
                    .to_rfc3339_opts(SecondsFormat::Millis, true),
                error: String::new(),
            });
            open_idx = Some(checks.len() - 1);
            open_tool_name = tool_name.to_string();
            continue;
        }

        if open_idx.is_none() || open_tool_name != tool_name {
            continue;
        }

        let summary = event.result_summary.as_ref().and_then(Value::as_object);
        let error_message = summary
            .and_then(|obj| obj.get("errorMessage"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let row_count = summary
            .and_then(|obj| obj.get("rowCount"))
            .and_then(Value::as_i64);
        let citation_label = summary
            .and_then(|obj| obj.get("citationLabel"))
            .and_then(Value::as_str)
            .unwrap_or("");

        if tool_name == CALL_MCP_TOOL_TOOL_NAME {
            if event.event_type == "ToolCallCompleted" {
                if citation_label.ends_with(MCP_CALL_NOT_RUN_ENDING) {
                    drop_open(
                        &mut checks,
                        &mut open_idx,
                        &mut open_tool_name,
                        &mut open_mcp_call,
                    );
                    continue;
                }
                let status = if row_count == Some(0) {
                    RoundCheckStatus::Failed
                } else {
                    RoundCheckStatus::Ran
                };
                close_open(
                    &mut checks,
                    &mut open_idx,
                    &mut open_tool_name,
                    &mut open_mcp_call,
                    status,
                    String::new(),
                );
                continue;
            }

            let server_err = read_mcp_tool_call_failure(
                error_message,
                open_mcp_call.as_ref().map_or("", |c| c.tool.as_str()),
                open_mcp_call.as_ref().map_or("", |c| c.server.as_str()),
            );
            match server_err {
                None => drop_open(
                    &mut checks,
                    &mut open_idx,
                    &mut open_tool_name,
                    &mut open_mcp_call,
                ),
                Some(msg) => close_open(
                    &mut checks,
                    &mut open_idx,
                    &mut open_tool_name,
                    &mut open_mcp_call,
                    RoundCheckStatus::Failed,
                    clip_round_str(&msg, MAX_ROUND_CHECK_ERROR_LENGTH),
                ),
            }
            continue;
        }

        if event.event_type == "ToolCallCompleted" {
            // A command ran: 1 is one that succeeded, 0 one that ended with an error.
            let is_command = matches!(
                tool_name,
                RUN_KUBECTL_TOOL_NAME | RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME
            );
            let status = if is_command && row_count == Some(0) {
                RoundCheckStatus::Failed
            } else {
                RoundCheckStatus::Ran
            };
            close_open(
                &mut checks,
                &mut open_idx,
                &mut open_tool_name,
                &mut open_mcp_call,
                status,
                String::new(),
            );
            continue;
        }

        let status = if error_message.starts_with(KUBECTL_RESULT_UNKNOWN_EVENT_PREFIX)
            || error_message.starts_with(INFRASTRUCTURE_RESULT_UNKNOWN_EVENT_PREFIX)
        {
            RoundCheckStatus::Unknown
        } else {
            RoundCheckStatus::Failed
        };
        close_open(
            &mut checks,
            &mut open_idx,
            &mut open_tool_name,
            &mut open_mcp_call,
            status,
            clip_round_str(error_message, MAX_ROUND_CHECK_ERROR_LENGTH),
        );
    }

    if open_idx.is_some() && is_run_over {
        close_open(
            &mut checks,
            &mut open_idx,
            &mut open_tool_name,
            &mut open_mcp_call,
            RoundCheckStatus::Stopped,
            String::new(),
        );
    }

    let keep_from = checks.len().saturating_sub(MAX_ROUND_CHECKS);
    checks.split_off(keep_from)
}

/// Counts completed telemetry / non-command checks made by the round (`countRoundOtherChecks`).
pub fn count_round_other_checks(events: &[&AiRunEventRecord]) -> usize {
    events
        .iter()
        .filter(|event| {
            event.event_type == "ToolCallCompleted"
                && event
                    .tool_name
                    .as_deref()
                    .is_some_and(|name| !name.is_empty() && !NOT_A_CHECK_TOOL_NAMES.contains(&name))
        })
        .count()
}

/// A candidate fix the AI considered and rejected (`RemediationRuledOutFix`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuledOutFix {
    /// Short summary of what the fix would have done.
    pub fix: String,
    /// Candidate commands it would have run, when command-based.
    pub commands: Vec<String>,
    /// Why it was ruled out.
    pub why_not: String,
}

/// Structured explanation from `explain_no_fix` (`RemediationRoundExplanation`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundExplanation {
    /// Overall reason no fix was proposed.
    pub reason: String,
    /// Specific candidate fixes ruled out during the round.
    pub ruled_out_fixes: Vec<RuledOutFix>,
}

fn read_ruled_out_fix(value: &Value) -> Option<RuledOutFix> {
    let entry = value.as_object()?;
    let fix = clip_round_text(entry.get("fix"), MAX_RULED_OUT_FIX_LENGTH);
    let why_not = clip_round_text(entry.get("whyNot"), MAX_RULED_OUT_WHY_NOT_LENGTH);
    if fix.is_empty() || why_not.is_empty() {
        return None;
    }
    let mut commands: Vec<String> = Vec::new();
    if let Some(written) = entry.get("commands").and_then(Value::as_array) {
        for cmd in written {
            let text = clip_round_text(Some(cmd), MAX_ROUND_COMMAND_LENGTH);
            if !text.is_empty() && !commands.contains(&text) {
                commands.push(text);
            }
            if commands.len() >= MAX_RULED_OUT_FIX_COMMANDS {
                break;
            }
        }
    }
    Some(RuledOutFix {
        fix,
        commands,
        why_not,
    })
}

/// Parses and clips `explain_no_fix` arguments (`parseRemediationRoundExplanation`).
pub fn parse_round_explanation(value: Option<&Value>) -> Option<RoundExplanation> {
    let written = value?.as_object()?;
    let reason = clip_round_text(written.get("reason"), MAX_EXPLANATION_REASON_LENGTH);
    let mut ruled_out_fixes: Vec<RuledOutFix> = Vec::new();
    if let Some(written_fixes) = written.get("ruledOutFixes").and_then(Value::as_array) {
        for item in written_fixes {
            if let Some(fix) = read_ruled_out_fix(item) {
                ruled_out_fixes.push(fix);
            }
            if ruled_out_fixes.len() >= MAX_RULED_OUT_FIXES {
                break;
            }
        }
    }
    if reason.is_empty() && ruled_out_fixes.is_empty() {
        return None;
    }
    Some(RoundExplanation {
        reason,
        ruled_out_fixes,
    })
}

/// Finds the last valid completed `explain_no_fix` tool call in `events` (`getRoundExplanation`).
pub fn get_round_explanation(events: &[&AiRunEventRecord]) -> Option<RoundExplanation> {
    for event in events.iter().rev() {
        if event.event_type == "ToolCallCompleted"
            && event.tool_name.as_deref() == Some(EXPLAIN_NO_FIX_TOOL_NAME)
        {
            if let Some(explanation) = parse_round_explanation(event.tool_arguments.as_ref()) {
                return Some(explanation);
            }
        }
    }
    None
}

/// Serializes only lifecycle events (`RunStarted`, `AttemptEnded`, `RunFailed`, `RunCompleted`)
/// without leaking tool names, tool arguments, citation IDs, or content payloads
/// (`toLifecycleEventsJson`).
pub fn to_lifecycle_events_json(events: &[&AiRunEventRecord]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| LIFECYCLE_EVENT_TYPES.contains(&event.event_type.as_str()))
        .map(|event| {
            let mut summary_out = Map::new();
            if let Some(summary) = event.result_summary.as_ref().and_then(Value::as_object) {
                if let Some(attempt_end) = summary.get("attemptEnd") {
                    summary_out.insert("attemptEnd".to_string(), attempt_end.clone());
                }
                if let Some(error_message) = summary.get("errorMessage") {
                    summary_out.insert("errorMessage".to_string(), error_message.clone());
                }
            }
            json!({
                "_id": event.id,
                "id": event.id,
                "sequence": event.sequence,
                "eventType": event.event_type,
                "resultSummary": Value::Object(summary_out),
                "createdAt": event.created_at,
            })
        })
        .collect()
}

/// Serializes only the viewer-safe fields of a round's `AIRun` (`toRoundRunJson`), omitting
/// `llmProviderId`, `projectId`, `runType`, and internal state.
pub fn to_round_run_json(run: &AiRunRecord) -> Value {
    json!({
        "_id": run.id,
        "id": run.id,
        "status": run.status,
        "createdAt": run.created_at,
        "startedAt": run.started_at,
        "completedAt": run.completed_at,
        "errorMessage": run.error_message,
    })
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use serde_json::json;

    use super::*;

    fn make_event(
        seq: i32,
        event_type: &str,
        tool_name: Option<&str>,
        tool_arguments: Option<Value>,
        result_summary: Option<Value>,
    ) -> AiRunEventRecord {
        AiRunEventRecord {
            id: format!("ev-{seq}"),
            project_id: "proj-1".to_string(),
            ai_run_id: "run-1".to_string(),
            user_id: None,
            sequence: seq,
            event_type: event_type.to_string(),
            tool_name: tool_name.map(ToString::to_string),
            tool_arguments,
            result_summary,
            citation_id: Some("cit-secret".to_string()),
            content_payload: Some(json!({"secret": "must-not-leak"})),
            created_at: Utc::now(),
        }
    }

    #[test]
    fn applied_steps_counts_nested_command_execution_sent_mcp_calls_and_runbook() {
        let cmd_plan = json!({
            "commands": [
                {
                    "sequence": 1,
                    "stepType": "Kubectl",
                    "runnerId": "11111111-1111-4111-8111-111111111111",
                    "runnerNameSnapshot": "K8s Agent",
                    "kubernetesClusterId": "22222222-2222-4222-8222-222222222222",
                    "command": "kubectl rollout restart deployment/api -n prod",
                    "policyVerdict": "AutoApproved",
                    "execution": {
                        "status": "Succeeded",
                        "runnerJobId": "33333333-3333-4333-8333-333333333333"
                    }
                },
                {
                    "sequence": 2,
                    "stepType": "Kubectl",
                    "runnerId": "11111111-1111-4111-8111-111111111111",
                    "runnerNameSnapshot": "K8s Agent",
                    "kubernetesClusterId": "22222222-2222-4222-8222-222222222222",
                    "command": "kubectl scale deployment/api --replicas=3 -n prod",
                    "policyVerdict": "RequiresApproval"
                }
            ]
        });
        let mcp_plan = json!({
            "calls": [
                {
                    "sequence": 1,
                    "serverId": "44444444-4444-4444-8444-444444444444",
                    "serverNameSnapshot": "AWS",
                    "toolName": "reboot_instance",
                    "arguments": { "id": "i-1" },
                    "status": "Proposed"
                },
                {
                    "sequence": 2,
                    "serverId": "44444444-4444-4444-8444-444444444444",
                    "serverNameSnapshot": "AWS",
                    "toolName": "restart_service",
                    "arguments": { "service": "checkout" },
                    "status": "Running"
                },
                {
                    "sequence": 3,
                    "serverId": "44444444-4444-4444-8444-444444444444",
                    "serverNameSnapshot": "AWS",
                    "toolName": "scale_asg",
                    "arguments": { "min": 2 },
                    "status": "Failed"
                },
                {
                    "sequence": 4,
                    "serverId": "44444444-4444-4444-8444-444444444444",
                    "serverNameSnapshot": "AWS",
                    "toolName": "flush_cache",
                    "arguments": {},
                    "status": "Skipped"
                }
            ]
        });

        let applied = get_round_applied_steps(
            Some(&cmd_plan),
            Some(&mcp_plan),
            Some("55555555-5555-4555-8555-555555555555"),
        );
        assert_eq!(applied.command_count, 1);
        assert_eq!(applied.change_count, 2);
        assert!(applied.is_runbook_started);
        assert!(applied.has_applied_steps());

        // Proposed-only MCP calls and unexecuted commands count as zero applied steps.
        let unapplied_mcp = json!({
            "calls": [{
                "sequence": 1,
                "serverId": "44444444-4444-4444-8444-444444444444",
                "serverNameSnapshot": "AWS",
                "toolName": "reboot_instance",
                "arguments": {},
                "status": "Proposed"
            }]
        });
        let none_applied = get_round_applied_steps(None, Some(&unapplied_mcp), None);
        assert_eq!(none_applied, RoundAppliedSteps::default());
        assert!(!none_applied.has_applied_steps());
    }

    #[test]
    fn try_again_refusal_matches_node_precedence_and_wording() {
        let zero = RoundAppliedSteps::default();
        let applied = RoundAppliedSteps {
            command_count: 1,
            change_count: 0,
            is_runbook_started: false,
        };

        assert_eq!(
            get_round_try_again_refusal("NoneApplicable", None, Some("Error"), zero),
            Some(RoundTryAgainRefusal::NoRound)
        );
        assert_eq!(
            get_round_try_again_refusal("Planning", Some("run-1"), Some("Running"), zero),
            Some(RoundTryAgainRefusal::StillWorking)
        );
        assert_eq!(
            get_round_try_again_refusal("NoneApplicable", Some("run-1"), Some("Completed"), zero),
            Some(RoundTryAgainRefusal::Finished)
        );
        assert_eq!(
            get_round_try_again_refusal("NoneApplicable", Some("run-1"), Some("NoFixFound"), zero),
            Some(RoundTryAgainRefusal::Finished)
        );
        // Applied steps refusal fires BEFORE non-NoneApplicable status refusal (Node parity).
        assert_eq!(
            get_round_try_again_refusal("Suggested", Some("run-1"), Some("Error"), applied),
            Some(RoundTryAgainRefusal::PartlyApplied)
        );
        assert_eq!(
            get_round_try_again_refusal("Suggested", Some("run-1"), Some("Error"), zero),
            Some(RoundTryAgainRefusal::Finished)
        );
        assert_eq!(
            get_round_try_again_refusal("NoneApplicable", Some("run-1"), Some("Error"), zero),
            None
        );
        assert_eq!(
            get_round_try_again_refusal("Planning", Some("run-1"), Some("Stale"), zero),
            None
        );
        // Deleted/missing AIRun on an unsettled suggestion may also be tried again when clean.
        assert_eq!(
            get_round_try_again_refusal("NoneApplicable", Some("run-1"), None, zero),
            None
        );
    }

    #[test]
    fn checks_other_checks_explanation_and_lifecycle_sanitization_match_node() {
        let raw_events = vec![
            make_event(
                1,
                "RunStarted",
                Some("internal"),
                Some(json!({"secretArg": "never-emit"})),
                Some(json!({"extra": "strip"})),
            ),
            // 1. Successful kubectl check
            make_event(
                2,
                "ToolCallStarted",
                Some("run_kubectl"),
                Some(json!({"command": "kubectl get pods -n prod", "rationale": "List pods"})),
                None,
            ),
            make_event(
                3,
                "ToolCallCompleted",
                Some("run_kubectl"),
                None,
                Some(json!({"rowCount": 1})),
            ),
            // 2. Kubectl unknown outcome
            make_event(
                4,
                "ToolCallStarted",
                Some("run_kubectl"),
                Some(
                    json!({"command": "kubectl describe pod/api-0", "rationale": "Inspect crash"}),
                ),
                None,
            ),
            make_event(
                5,
                "ToolCallFailed",
                Some("run_kubectl"),
                None,
                Some(json!({"errorMessage": "kubectl result unknown: agent disconnected"})),
            ),
            // 3. Read-only MCP check (included)
            make_event(
                6,
                "ToolCallStarted",
                Some("call_mcp_tool"),
                Some(
                    json!({"server": "AWS", "tool": "describe_instances", "rationale": "Check EC2", "arguments": {"secret": "hidden"}}),
                ),
                None,
            ),
            make_event(
                7,
                "ToolCallCompleted",
                Some("call_mcp_tool"),
                None,
                Some(json!({"rowCount": 1, "citationLabel": "AWS · describe_instances"})),
            ),
            // 4. MCP change recorded in plan (excluded from checks)
            make_event(
                8,
                "ToolCallStarted",
                Some("call_mcp_tool"),
                Some(json!({"server": "AWS", "tool": "reboot_instance"})),
                None,
            ),
            make_event(
                9,
                "ToolCallCompleted",
                Some("call_mcp_tool"),
                None,
                Some(json!({"rowCount": 1})),
            ),
            // 5. MCP tool refused (" (not run)") -> dropped from checks
            make_event(
                10,
                "ToolCallStarted",
                Some("call_mcp_tool"),
                Some(json!({"server": "AWS", "tool": "delete_db"})),
                None,
            ),
            make_event(
                11,
                "ToolCallCompleted",
                Some("call_mcp_tool"),
                None,
                Some(json!({"rowCount": 0, "citationLabel": "AWS · delete_db (not run)"})),
            ),
            // 6. MCP tool server error -> kept with server words stripped of prefix
            make_event(
                12,
                "ToolCallStarted",
                Some("call_mcp_tool"),
                Some(json!({"server": "AWS", "tool": "get_metrics"})),
                None,
            ),
            make_event(
                13,
                "ToolCallFailed",
                Some("call_mcp_tool"),
                None,
                Some(
                    json!({"errorMessage": "Error calling get_metrics on AWS: throttled by CloudWatch"}),
                ),
            ),
            // 7. Telemetry query (counted in otherCheckCount, not checks)
            make_event(
                14,
                "ToolCallCompleted",
                Some("search_logs"),
                Some(json!({"query": "error"})),
                Some(json!({"rowCount": 4})),
            ),
            // 8. explain_no_fix
            make_event(
                15,
                "ToolCallCompleted",
                Some("explain_no_fix"),
                Some(json!({
                    "reason": "  Database disk   is full; restarting pods will not help.  ",
                    "ruledOutFixes": [
                        {
                            "fix": "Restart API pods",
                            "commands": ["kubectl rollout restart deployment/api", "kubectl rollout restart deployment/api"],
                            "whyNot": "Underlying Postgres volume is at 100%."
                        },
                        {
                            "fix": "Missing whyNot ignored"
                        }
                    ]
                })),
                Some(json!({"rowCount": 1})),
            ),
            // 9. Open check interrupted by RunFailed -> stopped
            make_event(
                16,
                "ToolCallStarted",
                Some("run_infrastructure_command"),
                Some(json!({"command": "df -h /var/lib/postgresql", "rationale": "Check disk"})),
                None,
            ),
            make_event(
                17,
                "RunFailed",
                Some("leaked_tool"),
                Some(json!({"token": "raw-secret"})),
                Some(json!({
                    "attemptEnd": {"outcome": "ModelFailed"},
                    "errorMessage": "Provider timed out",
                    "internalDebug": "strip-me"
                })),
            ),
        ];

        let refs = filter_round_events(&raw_events, "proj-1");
        let mcp_changes = vec![RoundMcpChange {
            server_name: "AWS".to_string(),
            server_id: "srv-1".to_string(),
            tool: "reboot_instance".to_string(),
        }];

        let checks = get_round_checks(&refs, true, &mcp_changes);
        assert_eq!(checks.len(), 5, "{checks:?}");
        assert_eq!(checks[0].command, "kubectl get pods -n prod");
        assert_eq!(checks[0].status, RoundCheckStatus::Ran);
        assert_eq!(checks[1].status, RoundCheckStatus::Unknown);
        assert_eq!(
            checks[2].mcp_tool,
            Some(RoundMcpToolCall {
                server: "AWS".to_string(),
                tool: "describe_instances".to_string(),
            })
        );
        assert_eq!(checks[2].status, RoundCheckStatus::Ran);
        assert_eq!(checks[3].status, RoundCheckStatus::Failed);
        assert_eq!(checks[3].error, "throttled by CloudWatch");
        assert_eq!(checks[4].command, "df -h /var/lib/postgresql");
        assert_eq!(checks[4].status, RoundCheckStatus::Stopped);

        assert_eq!(count_round_other_checks(&refs), 1);

        let explanation = get_round_explanation(&refs);
        assert_eq!(
            explanation,
            Some(RoundExplanation {
                reason: "Database disk is full; restarting pods will not help.".to_string(),
                ruled_out_fixes: vec![RuledOutFix {
                    fix: "Restart API pods".to_string(),
                    commands: vec!["kubectl rollout restart deployment/api".to_string()],
                    why_not: "Underlying Postgres volume is at 100%.".to_string(),
                }],
            })
        );

        let lifecycle = to_lifecycle_events_json(&refs);
        assert_eq!(lifecycle.len(), 2);
        let serialized = serde_json::to_string(&lifecycle).unwrap_or_default();
        assert!(!serialized.contains("toolArguments"), "{serialized}");
        assert!(!serialized.contains("toolName"), "{serialized}");
        assert!(!serialized.contains("citationId"), "{serialized}");
        assert!(!serialized.contains("raw-secret"), "{serialized}");
        assert!(!serialized.contains("strip-me"), "{serialized}");
        assert_eq!(
            lifecycle[1]["resultSummary"],
            json!({
                "attemptEnd": {"outcome": "ModelFailed"},
                "errorMessage": "Provider timed out"
            })
        );
    }
}

#[cfg(test)]
#[path = "round_tests.rs"]
mod coverage_tests;
