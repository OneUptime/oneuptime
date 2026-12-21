//! A fix that waits for approval, where the team is (Node's
//! `Utils/AutoRemediation/RemediationChatMessage.ts`, `RemediationChatWords.ts`, and
//! `RemediationApprovalsNeeded.ts`, `#15545`).
//!
//! When OneUptime AI (or a workflow's OpenStack Propose Fix step) proposes a fix for an incident
//! or an alert, its Slack and Microsoft Teams channels get the changes, buttons (`Review and
//! approve`, `Dismiss`, `View in OneUptime`), and a quiet note on what pressing does, kept under
//! `WorkspaceLiveMessageKey.forRemediationFix(suggestion_id)` (`RemediationFix:<uuid>`).
//! Approving (1st of 2 or final), dismissing, or settling the fix edits every kept copy in place.

use std::collections::HashMap;

use ou_db_pg::workspace_messaging::{
    WorkspaceButton, WorkspaceMessageBlocks, WorkspaceMessaging, WorkspaceType,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_notifications::remediation_approval::{
    BUTTON_DISMISS, BUTTON_REVIEW_AND_APPROVE, DISMISS_REMEDIATION, OPEN_IN_ONEUPTIME,
    VIEW_APPROVE_REMEDIATION,
};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::remediation::{
    compute_remediation_plan_fingerprint, determine_approvals_needed, is_valid_plan_fingerprint,
};

use super::cloud_change_words::describe_cloud_change;
use super::command_plan::{CommandPlan, CommandStepType, CommandTier, PlanCommand};
use super::declared_code_change::{capped, lasting_cloud_change};
use super::mcp_plan::{McpCallPlan, McpCallStatus};
use super::suggestion::{Subject, Suggestion, SuggestionStatus, SuggestionType};
use super::track_record::TrackRecord;
use super::DEFAULT_PRODUCT_NAME;

/// The quiet line under a fix's buttons when one approval runs it (`APPROVAL_MESSAGE_NOTE`).
pub const APPROVAL_MESSAGE_NOTE: &str =
    "Review and approve shows the whole fix first. Nothing runs until you approve it.";

/// The quiet line under a fix's buttons when two approvals are needed
/// (`TWO_APPROVALS_MESSAGE_NOTE`).
pub const TWO_APPROVALS_MESSAGE_NOTE: &str =
    "Review and approve shows the whole fix first. Nothing runs until two people approve it.";

/// Why pressing approve again does nothing for the first approver (`ALREADY_APPROVED_FIRST_MESSAGE`).
pub const ALREADY_APPROVED_FIRST_CHAT_MESSAGE: &str = "You already approved this fix. It holds a riskier change, and this project asks two people to approve one, so it runs once someone else approves it too.";

const MAX_RATIONALE_CHARS: usize = 400;
const MAX_DRY_RUN_SUMMARY_CHARS: usize = 400;
const MAX_REACH_NAMES_IN_CHAT: usize = 8;
const ACTION_VALUE_SEPARATOR: char = ':';

/// What a fix's message and dialog are made from (`RemediationChatFix`).
#[derive(Debug, Clone)]
pub struct RemediationChatFix {
    /// `AutoRemediationSuggestion._id`.
    pub suggestion_id: Uuid,
    /// Project owning the fix.
    pub project_id: Uuid,
    /// Incident ID if this fix is for an incident.
    pub incident_id: Option<Uuid>,
    /// Alert ID if this fix is for an alert.
    pub alert_id: Option<Uuid>,
    /// Fix kind (`Runbook`, `CommandPlan`, `McpToolCalls`).
    pub suggestion_type: SuggestionType,
    /// Parsed command plan (when `CommandPlan`).
    pub command_plan: Option<CommandPlan>,
    /// Raw command plan JSON (for exact fingerprint parity).
    pub raw_command_plan: Option<Value>,
    /// Parsed MCP tool call plan (when `McpToolCalls`).
    pub mcp_tool_call_plan: Option<McpCallPlan>,
    /// Raw MCP tool call plan JSON (for exact fingerprint parity).
    pub raw_mcp_tool_call_plan: Option<Value>,
    /// Runbook ID (when `Runbook`).
    pub runbook_id: Option<Uuid>,
    /// Runbook name snapshot (when `Runbook`).
    pub runbook_name: Option<String>,
    /// Runbook track record (when `Runbook`).
    pub runbook_track_record: Option<TrackRecord>,
    /// Verification window in minutes (defaults to 15).
    pub verification_window_minutes: Option<i32>,
    /// How many people must approve this fix (1 or 2).
    pub approvals_needed: u8,
}

/// Decoded approval step (`RemediationApprovalStep`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemediationApprovalStep {
    /// One approval runs the fix (`"only"`).
    Only,
    /// First of two required approvals (`"first"`).
    First,
    /// Second of two required approvals, naming the first approver UUID (`"second:<uuid>"`).
    Second {
        /// Lowercase UUID of the first approver.
        first_approved_by_user_id: String,
    },
}

impl RemediationApprovalStep {
    /// Wire encoding (`encodeRemediationApprovalStep`): `"only"`, `"first"`, or `"second:<uuid>"`.
    pub fn encode(&self) -> String {
        match self {
            Self::Only => "only".to_owned(),
            Self::First => "first".to_owned(),
            Self::Second {
                first_approved_by_user_id,
            } => format!("second:{}", first_approved_by_user_id.to_ascii_lowercase()),
        }
    }

    /// Wire decoding (`decodeRemediationApprovalStep`).
    pub fn decode(raw: &str) -> Option<Self> {
        if raw.is_empty() || raw.len() > 64 {
            return None;
        }
        match raw {
            "only" => Some(Self::Only),
            "first" => Some(Self::First),
            _ => {
                let first_id = raw.strip_prefix("second:")?.to_ascii_lowercase();
                if first_id.is_empty()
                    || first_id.len() > 40
                    || !first_id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
                {
                    return None;
                }
                Some(Self::Second {
                    first_approved_by_user_id: first_id,
                })
            }
        }
    }
}

/// Why a press did nothing because what it does changed since it was offered
/// (`getApprovalStepChangedMessage`).
pub fn approval_step_changed_message(
    now: &RemediationApprovalStep,
    first_approver_name: Option<&str>,
) -> String {
    match now {
        RemediationApprovalStep::Second { .. } => {
            let who = first_approver_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Someone else");
            format!(
                "{who} approved this fix while you were reviewing it, so approving it now would run it. Nothing was done: review it again before you approve."
            )
        }
        RemediationApprovalStep::First => {
            "This fix now needs two people to approve it, and yours would be the first. Nothing was done: review it again before you approve.".to_owned()
        }
        RemediationApprovalStep::Only => {
            "One approval now runs this fix, so yours would run it. Nothing was done: review it again before you approve.".to_owned()
        }
    }
}

/// Where a fix stands with the approvals it needs, for its approval dialog
/// (`RemediationChatApprovals`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemediationChatApprovals {
    /// How many approvals are needed (1 or 2).
    pub needed: u8,
    /// Whether the first of two approvals is already recorded for the current plan.
    pub has_first_approval: bool,
    /// Display name of the first approver, if known.
    pub first_approver_name: Option<String>,
    /// What a press of Approve does right now.
    pub step: RemediationApprovalStep,
}

/// How a fix stands, as its kept chat messages say it (`RemediationFixMessageState`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemediationFixMessageState {
    /// Waiting for approval (first or only).
    Waiting,
    /// Waiting for a second approval after someone gave the first.
    FirstApproved {
        /// First approver's display name, if known.
        first_approver_name: Option<String>,
    },
    /// Approved (by `approver_name`, optionally after `first_approver_name`).
    Approved {
        /// Final approver's display name, if known.
        approver_name: Option<String>,
        /// First approver's display name when two people approved.
        first_approver_name: Option<String>,
    },
    /// Dismissed (by `dismisser_name`).
    Dismissed {
        /// Dismisser's display name, if known.
        dismisser_name: Option<String>,
    },
}

/// Decoded remediation chat button value (`RemediationActionValue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemediationActionValue {
    /// `AutoRemediationSuggestion._id`.
    pub suggestion_id: Uuid,
    /// 16-hex-character plan fingerprint.
    pub fingerprint: String,
    /// Optional encoded approval step (`"only"`, `"first"`, `"second:<uuid>"`).
    pub approval_step: Option<String>,
}

/// Key under which a fix's Slack/Teams posts are kept (`WorkspaceLiveMessageKey.forRemediationFix`).
pub fn live_message_key(suggestion_id: Uuid) -> String {
    format!(
        "RemediationFix:{}",
        suggestion_id.to_string().to_lowercase()
    )
}

/// Button title `"View in OneUptime"` (`getViewInProductTitle`).
pub fn view_in_product_title(product_name: &str) -> String {
    let product = product_name.trim();
    let product = if product.is_empty() {
        DEFAULT_PRODUCT_NAME
    } else {
        product
    };
    format!("View in {product}")
}

/// The quiet note under a waiting fix's buttons (`getApprovalMessageNote`).
pub fn approval_message_note(approvals_needed: u8) -> &'static str {
    if approvals_needed > 1 {
        TWO_APPROVALS_MESSAGE_NOTE
    } else {
        APPROVAL_MESSAGE_NOTE
    }
}

/// Encodes a button value (`"<id>:<fingerprint>"`, or `"<id>:<fingerprint>:<step>"`).
pub fn encode_action_value(
    suggestion_id: Uuid,
    fingerprint: &str,
    approval_step: Option<&str>,
) -> String {
    let base = format!("{suggestion_id}{ACTION_VALUE_SEPARATOR}{fingerprint}");
    match approval_step.filter(|s| !s.is_empty()) {
        Some(step) => format!("{base}{ACTION_VALUE_SEPARATOR}{step}"),
        None => base,
    }
}

/// Decodes a button value (`decodeActionValue`), returning `None` if malformed.
pub fn decode_action_value(value: &str) -> Option<RemediationActionValue> {
    if value.len() > 128 {
        return None;
    }
    let (id_part, rest) = value.split_once(ACTION_VALUE_SEPARATOR)?;
    if id_part.len() != 36 {
        return None;
    }
    let suggestion_id = Uuid::try_parse(id_part).ok()?;
    let (fingerprint, approval_step) = match rest.split_once(ACTION_VALUE_SEPARATOR) {
        Some((fp, step)) => {
            RemediationApprovalStep::decode(step)?;
            (fp, Some(step.to_owned()))
        }
        None => (rest, None),
    };
    if fingerprint.is_empty() {
        return None;
    }
    Some(RemediationActionValue {
        suggestion_id,
        fingerprint: fingerprint.to_owned(),
        approval_step,
    })
}

/// Computes the 16-hex plan fingerprint for `fix` (`RemediationChatMessage.getFingerprint`).
pub fn fix_fingerprint(fix: &RemediationChatFix) -> String {
    let runbook_id_str = fix.runbook_id.map(|id| id.to_string());
    let cmd_json = fix
        .raw_command_plan
        .clone()
        .or_else(|| fix.command_plan.as_ref().map(CommandPlan::to_json));
    let mcp_json = fix
        .raw_mcp_tool_call_plan
        .clone()
        .or_else(|| fix.mcp_tool_call_plan.as_ref().map(McpCallPlan::to_json));
    compute_remediation_plan_fingerprint(
        fix.suggestion_type.as_str(),
        runbook_id_str.as_deref(),
        cmd_json.as_ref(),
        mcp_json.as_ref(),
    )
}

/// Returns `"safe change"` or `"riskier change"` for a command (`describeChangeTier`).
pub fn describe_change_tier(command: &PlanCommand) -> Option<&'static str> {
    let tier = match command.step_type {
        CommandStepType::ResourceCommand => command.resource_command_tier,
        CommandStepType::Kubectl => command.kubectl_tier,
        _ => None,
    };
    match tier {
        Some(CommandTier::SafeWrite) => Some("safe change"),
        Some(CommandTier::RiskyWrite) => Some("riskier change"),
        _ => None,
    }
}

/// Returns `"cluster \"prod\""`, `"AWS account \"prod\""`, etc. (`describeChangeTarget`).
pub fn describe_change_target(command: &PlanCommand) -> Option<String> {
    match command.step_type {
        CommandStepType::Kubectl => {
            let name = command
                .kubernetes_cluster_name_snapshot
                .as_deref()
                .filter(|s| !s.is_empty())
                .or(command.kubernetes_cluster_id.as_deref())
                .filter(|s| !s.is_empty())?;
            Some(format!("cluster \"{}\"", capped(name, 120)))
        }
        CommandStepType::ResourceCommand => {
            let kind = command.resource_type?;
            let noun = kind.noun();
            match command
                .resource_name_snapshot
                .as_deref()
                .filter(|s| !s.is_empty())
            {
                Some(name) => Some(format!("{noun} \"{}\"", capped(name, 120))),
                None => Some(noun.to_owned()),
            }
        }
        _ => None,
    }
}

/// Chat line break: `"\n\n"` in Microsoft Teams, `"\n"` in Slack (`getChatLineBreak`).
pub fn chat_line_break(workspace: WorkspaceType) -> &'static str {
    if workspace == WorkspaceType::MicrosoftTeams {
        "\n\n"
    } else {
        "\n"
    }
}

/// Dashboard URL of an incident or alert (`getSubjectUrl` / `getTrackRecordRunLinks`).
pub fn subject_dashboard_url(
    dashboard_url: Option<&str>,
    project_id: Uuid,
    subject: Subject,
) -> Option<String> {
    let trimmed = dashboard_url
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .trim_end_matches('/');
    let base = trimmed.strip_suffix("/dashboard").unwrap_or(trimmed);
    let (segment, id) = match subject {
        Subject::Incident(id) => ("incidents", id),
        Subject::Alert(id) => ("alerts", id),
    };
    Some(format!("{base}/dashboard/{project_id}/{segment}/{id}"))
}

fn build_track_record_links(
    fix: &RemediationChatFix,
    dashboard_url: Option<&str>,
) -> HashMap<Subject, String> {
    let mut links = HashMap::new();
    let Some(base) = dashboard_url.filter(|s| !s.trim().is_empty()) else {
        return links;
    };
    if let Some(plan) = &fix.command_plan {
        for cmd in &plan.commands {
            if let Some(record) = cmd.track_record.as_ref().and_then(TrackRecord::parse) {
                for run in record.runs {
                    if run.subject_number.is_some() {
                        if let Some(url) =
                            subject_dashboard_url(Some(base), fix.project_id, run.subject)
                        {
                            links.insert(run.subject, url);
                        }
                    }
                }
            }
        }
    }
    if let Some(record) = &fix.runbook_track_record {
        for run in &record.runs {
            if run.subject_number.is_some() {
                if let Some(url) = subject_dashboard_url(Some(base), fix.project_id, run.subject) {
                    links.insert(run.subject, url);
                }
            }
        }
    }
    links
}

/// Formats one track record line with tone emoji and clickable incident/alert links
/// (`describeTrackRecordLine`).
pub fn describe_track_record_line(
    record: &TrackRecord,
    links: &HashMap<Subject, String>,
) -> MarkdownText {
    let mark = if record.did_not_work_count == 0 {
        "✅"
    } else if record.worked_count == 0 {
        "❌"
    } else {
        "⚠️"
    };
    let sentence = record.sentence();
    let named: Vec<MarkdownText> = record
        .runs
        .iter()
        .filter_map(|run| {
            let number = run.subject_number.as_deref().filter(|s| !s.is_empty())?;
            Some(match links.get(&run.subject) {
                Some(url) => FeedMarkdown::link(MarkdownArg::Text(number), url),
                None => FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(number)]),
            })
        })
        .collect();
    if named.is_empty() {
        FeedMarkdown::template(
            &["", " ", "."],
            &[MarkdownArg::Text(mark), MarkdownArg::Text(&sentence)],
        )
    } else {
        let args: Vec<MarkdownArg<'_>> = named.iter().map(MarkdownArg::Markdown).collect();
        let joined = FeedMarkdown::join(&args, ", ");
        FeedMarkdown::template(
            &["", " ", " (", ")."],
            &[
                MarkdownArg::Text(mark),
                MarkdownArg::Text(&sentence),
                MarkdownArg::Markdown(&joined),
            ],
        )
    }
}

/// First line of a command (`describeCommandHeading`).
pub fn describe_command_heading(command: &PlanCommand) -> MarkdownText {
    let words = if command.step_type == CommandStepType::ResourceCommand {
        command
            .resource_type
            .and_then(|kind| describe_cloud_change(kind.as_str(), &command.command))
    } else {
        None
    };
    let tier = describe_change_tier(command);
    let target = describe_change_target(command);
    let mut fact_parts: Vec<String> = Vec::new();
    if let Some(t) = tier {
        fact_parts.push(t.to_owned());
    }
    if let Some(t) = target {
        fact_parts.push(format!("on {t}"));
    }
    let facts = fact_parts.join(" ");
    let seq = command.sequence.to_string();

    if let Some(words) = words {
        return if facts.is_empty() {
            FeedMarkdown::template(
                &["**", ". ", "**"],
                &[MarkdownArg::Text(&seq), MarkdownArg::Text(&words.sentence)],
            )
        } else {
            FeedMarkdown::template(
                &["**", ". ", "** · ", ""],
                &[
                    MarkdownArg::Text(&seq),
                    MarkdownArg::Text(&words.sentence),
                    MarkdownArg::Text(&facts),
                ],
            )
        };
    }

    if facts.is_empty() {
        return FeedMarkdown::template(&["**", ".**"], &[MarkdownArg::Text(&seq)]);
    }

    let heading = capitalize_first(&facts);
    FeedMarkdown::template(
        &["**", ".** ", ""],
        &[MarkdownArg::Text(&seq), MarkdownArg::Text(&heading)],
    )
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn describe_dry_run(dry_run: &Value) -> Option<MarkdownText> {
    let status = dry_run.get("status").and_then(Value::as_str)?;
    let summary = dry_run
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| capped(s, MAX_DRY_RUN_SUMMARY_CHARS));
    Some(match status {
        "WouldRun" => {
            FeedMarkdown::as_markdown("Dry run: this change would run. Nothing was changed.")
        }
        "WouldBeRefused" => match summary {
            Some(said) => FeedMarkdown::template(
                &["Dry run: the agent would refuse this change. ", ""],
                &[MarkdownArg::Text(&said)],
            ),
            None => FeedMarkdown::as_markdown("Dry run: the agent would refuse this change."),
        },
        "Failed" => FeedMarkdown::as_markdown("Dry run: it could not finish. Nothing was changed."),
        _ => FeedMarkdown::as_markdown("Dry run: being checked now."),
    })
}

fn describe_openstack_reach_counts(reach: &Value) -> Option<String> {
    let kind = reach.get("kind").and_then(Value::as_str)?;
    let instance_count = reach
        .get("instanceCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let project_count = reach
        .get("projects")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let inst_word = if instance_count == 1 {
        "instance"
    } else {
        "instances"
    };
    let proj_word = if project_count == 1 {
        "project"
    } else {
        "projects"
    };
    if kind == "changes" {
        Some(format!(
            "Touches {instance_count} {inst_word} in {project_count} {proj_word}."
        ))
    } else if kind == "leavesUnchanged" || instance_count == 0 {
        Some("Touches 0 running instances.".to_owned())
    } else {
        Some(format!(
            "Touches {instance_count} {inst_word} in {project_count} {proj_word}."
        ))
    }
}

fn describe_reach(reach: &Value) -> Option<MarkdownText> {
    let counts = describe_openstack_reach_counts(reach)?;
    let mut lines: Vec<MarkdownText> = vec![FeedMarkdown::template(
        &["", ""],
        &[MarkdownArg::Text(&counts)],
    )];
    if let Some(projects) = reach.get("projects").and_then(Value::as_array) {
        let project_parts: Vec<MarkdownText> = projects
            .iter()
            .take(MAX_REACH_NAMES_IN_CHAT)
            .filter_map(|p| {
                let name = p
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| p.get("id").and_then(Value::as_str))?;
                let count = p.get("instanceCount").and_then(Value::as_u64).unwrap_or(0);
                let shown = capped(name, 80);
                let count_str = count.to_string();
                Some(FeedMarkdown::template(
                    &["", " (", ")"],
                    &[MarkdownArg::Text(&shown), MarkdownArg::Text(&count_str)],
                ))
            })
            .collect();
        if !project_parts.is_empty() {
            let args: Vec<MarkdownArg<'_>> =
                project_parts.iter().map(MarkdownArg::Markdown).collect();
            let joined = FeedMarkdown::join(&args, ", ");
            lines.push(FeedMarkdown::template(
                &["Projects: ", "."],
                &[MarkdownArg::Markdown(&joined)],
            ));
        }
    }
    if reach.get("kind").and_then(Value::as_str) == Some("changes") {
        if let Some(instances) = reach.get("instances").and_then(Value::as_array) {
            let inst_parts: Vec<MarkdownText> = instances
                .iter()
                .take(MAX_REACH_NAMES_IN_CHAT)
                .filter_map(|i| {
                    let name = i
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| i.get("id").and_then(Value::as_str))?;
                    let shown = capped(name, 80);
                    Some(FeedMarkdown::template(
                        &["", ""],
                        &[MarkdownArg::Text(&shown)],
                    ))
                })
                .collect();
            let total = reach
                .get("instanceCount")
                .and_then(Value::as_u64)
                .unwrap_or(inst_parts.len() as u64);
            let more = total.saturating_sub(inst_parts.len() as u64);
            if !inst_parts.is_empty() {
                let args: Vec<MarkdownArg<'_>> =
                    inst_parts.iter().map(MarkdownArg::Markdown).collect();
                let joined = FeedMarkdown::join(&args, ", ");
                if more > 0 {
                    let more_str = more.to_string();
                    lines.push(FeedMarkdown::template(
                        &["Instances: ", ", and ", " more."],
                        &[MarkdownArg::Markdown(&joined), MarkdownArg::Text(&more_str)],
                    ));
                } else {
                    lines.push(FeedMarkdown::template(
                        &["Instances: ", "."],
                        &[MarkdownArg::Markdown(&joined)],
                    ));
                }
            }
        }
    }
    if let Some(left) = reach
        .get("leftBehindCount")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
    {
        let left_str = left.to_string();
        lines.push(FeedMarkdown::template(
            &["It leaves ", " more on that host, which it does not name."],
            &[MarkdownArg::Text(&left_str)],
        ));
    }
    let args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    Some(FeedMarkdown::join(&args, " "))
}

fn describe_command(
    command: &PlanCommand,
    with_details: bool,
    workspace: WorkspaceType,
    run_links: &HashMap<Subject, String>,
    product_name: &str,
) -> MarkdownText {
    let mut lines: Vec<MarkdownText> = vec![
        describe_command_heading(command),
        FeedMarkdown::code(&command.command),
    ];

    if with_details && !command.rationale.trim().is_empty() {
        let rationale = capped(&command.rationale, MAX_RATIONALE_CHARS);
        let written = if workspace == WorkspaceType::MicrosoftTeams {
            FeedMarkdown::ai_written_for_teams(&rationale)
        } else {
            FeedMarkdown::ai_written(&rationale)
        };
        lines.push(FeedMarkdown::template(
            &["Why: ", ""],
            &[MarkdownArg::Markdown(&written)],
        ));
    }

    if with_details {
        if let Some(undo) = command
            .rollback_command
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let undo_code = FeedMarkdown::code(undo);
            lines.push(FeedMarkdown::template(
                &["Undo: ", ""],
                &[MarkdownArg::Markdown(&undo_code)],
            ));
        }
        if let Some(dry_run) = command.dry_run.as_ref().and_then(describe_dry_run) {
            lines.push(dry_run);
        }
    }

    if let Some(reach) = command.reach.as_ref().and_then(describe_reach) {
        lines.push(reach);
    }

    if let (Some(iac), Some(kind)) = (
        command.managed_as_code.as_deref().filter(|s| !s.is_empty()),
        command.resource_type,
    ) {
        if lasting_cloud_change(kind.as_str(), &command.command).is_some() {
            lines.push(FeedMarkdown::template(
                &[
                    "Declared as code by ",
                    ": the next apply may put the old value back. Open the fix in ",
                    " to ask for a pull request to that code with the same change.",
                ],
                &[MarkdownArg::Text(iac), MarkdownArg::Text(product_name)],
            ));
        }
    }

    if let Some(record) = command.track_record.as_ref().and_then(TrackRecord::parse) {
        lines.push(describe_track_record_line(&record, run_links));
    }

    let args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&args, chat_line_break(workspace))
}

/// What the fix runs, as chat Markdown, one part per change (`describeChangeParts`).
pub fn describe_change_parts(
    fix: &RemediationChatFix,
    with_details: bool,
    workspace: WorkspaceType,
    run_links: &HashMap<Subject, String>,
    product_name: &str,
) -> Vec<MarkdownText> {
    match fix.suggestion_type {
        SuggestionType::CommandPlan => {
            let Some(plan) = &fix.command_plan else {
                return Vec::new();
            };
            plan.commands
                .iter()
                .map(|cmd| describe_command(cmd, with_details, workspace, run_links, product_name))
                .collect()
        }
        SuggestionType::McpToolCalls => {
            let Some(plan) = &fix.mcp_tool_call_plan else {
                return Vec::new();
            };
            let lines: Vec<MarkdownText> = plan
                .calls
                .iter()
                .filter(|call| call.status == McpCallStatus::Proposed)
                .map(|call| {
                    let seq = call.sequence.to_string();
                    let server = capped(&call.server_name_snapshot, 120);
                    let tool = capped(&call.tool_name, 120);
                    let tool_code = FeedMarkdown::code(&tool);
                    FeedMarkdown::template(
                        &["**", ".** ", " · ", ""],
                        &[
                            MarkdownArg::Text(&seq),
                            MarkdownArg::Text(&server),
                            MarkdownArg::Markdown(&tool_code),
                        ],
                    )
                })
                .collect();
            if lines.is_empty() {
                return Vec::new();
            }
            let args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
            vec![FeedMarkdown::join(&args, chat_line_break(workspace))]
        }
        SuggestionType::Runbook => {
            let name = capped(
                fix.runbook_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Runbook"),
                200,
            );
            let runbook =
                FeedMarkdown::template(&["Runbook **", "**"], &[MarkdownArg::Text(&name)]);
            match &fix.runbook_track_record {
                Some(record) => {
                    let tr = describe_track_record_line(record, run_links);
                    vec![FeedMarkdown::join(
                        &[MarkdownArg::Markdown(&runbook), MarkdownArg::Markdown(&tr)],
                        chat_line_break(workspace),
                    )]
                }
                None => vec![runbook],
            }
        }
    }
}

/// What pressing the dialog's confirm button does (`describeWhatApprovingDoes`).
pub fn describe_what_approving_does(
    approvals: Option<&RemediationChatApprovals>,
    watched: &MarkdownText,
) -> MarkdownText {
    let Some(approvals) = approvals.filter(|a| a.needed >= 2) else {
        return FeedMarkdown::template(
            &[
                "Approving runs exactly what is shown, under your name. ",
                "",
            ],
            &[MarkdownArg::Markdown(watched)],
        );
    };
    if !approvals.has_first_approval {
        return FeedMarkdown::as_markdown(
            "This fix holds a riskier change, so two people must approve it, and yours is the first. It runs once someone else approves it too.",
        );
    }
    match approvals
        .first_approver_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        Some(name) => {
            let shown = capped(name, 120);
            FeedMarkdown::template(
                &[
                    "**",
                    "** approved this fix first. Approving it too runs exactly what is shown, under your name. ",
                    "",
                ],
                &[MarkdownArg::Text(&shown), MarkdownArg::Markdown(watched)],
            )
        }
        None => FeedMarkdown::template(
            &[
                "Someone else approved this fix first. Approving it too runs exactly what is shown, under your name. ",
                "",
            ],
            &[MarkdownArg::Markdown(watched)],
        ),
    }
}

/// The approval dialog in parts (`describeApprovalParts`).
#[allow(clippy::too_many_arguments)]
pub fn describe_approval_parts(
    fix: &RemediationChatFix,
    subject_name: &str,
    subject_title: Option<&str>,
    workspace: WorkspaceType,
    dashboard_url: Option<&str>,
    approvals: Option<&RemediationChatApprovals>,
    product_name: &str,
) -> Vec<MarkdownText> {
    let window = fix
        .verification_window_minutes
        .filter(|m| *m > 0)
        .unwrap_or(15)
        .to_string();
    let watched = if fix.suggestion_type == SuggestionType::CommandPlan {
        FeedMarkdown::template(
            &[
                "",
                " then watches the monitors for ",
                " minutes and rolls back the changes that have an undo if they do not recover.",
            ],
            &[MarkdownArg::Text(product_name), MarkdownArg::Text(&window)],
        )
    } else {
        FeedMarkdown::template(
            &["", " then watches the monitors for ", " minutes."],
            &[MarkdownArg::Text(product_name), MarkdownArg::Text(&window)],
        )
    };
    let subject = match subject_title.filter(|t| !t.trim().is_empty()) {
        Some(title) => {
            let shown = capped(title, 200);
            FeedMarkdown::template(
                &["**", ":** ", ""],
                &[MarkdownArg::Text(subject_name), MarkdownArg::Text(&shown)],
            )
        }
        None => FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(subject_name)]),
    };

    let run_links = build_track_record_links(fix, dashboard_url);
    let mut parts = vec![subject];
    parts.extend(describe_change_parts(
        fix,
        true,
        workspace,
        &run_links,
        product_name,
    ));
    parts.push(describe_what_approving_does(approvals, &watched));
    parts
}

/// The approval dialog as one Slack Markdown text (`describeApproval`).
pub fn describe_approval(
    fix: &RemediationChatFix,
    subject_name: &str,
    subject_title: Option<&str>,
    dashboard_url: Option<&str>,
    approvals: Option<&RemediationChatApprovals>,
    product_name: &str,
) -> MarkdownText {
    let parts = describe_approval_parts(
        fix,
        subject_name,
        subject_title,
        WorkspaceType::Slack,
        dashboard_url,
        approvals,
        product_name,
    );
    let args: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&args, "\n\n")
}

/// The quiet context note under a fix's message (`describeMessageNote`).
pub fn describe_message_note(
    approvals_needed: u8,
    state: &RemediationFixMessageState,
) -> MarkdownText {
    match state {
        RemediationFixMessageState::Waiting => {
            FeedMarkdown::as_markdown(approval_message_note(approvals_needed))
        }
        RemediationFixMessageState::FirstApproved {
            first_approver_name,
        } => match first_approver_name.as_deref().filter(|s| !s.is_empty()) {
            Some(name) => {
                let shown = capped(name, 120);
                FeedMarkdown::template(
                    &[
                        "**",
                        "** approved this fix first. It runs once someone else approves it too. Review and approve shows the whole fix before you do.",
                    ],
                    &[MarkdownArg::Text(&shown)],
                )
            }
            None => FeedMarkdown::as_markdown(
                "Someone approved this fix first. It runs once someone else approves it too. Review and approve shows the whole fix before you do.",
            ),
        },
        RemediationFixMessageState::Approved {
            approver_name,
            first_approver_name,
        } => match approver_name.as_deref().filter(|s| !s.is_empty()) {
            None => FeedMarkdown::as_markdown("✅ This fix was approved."),
            Some(approver) => {
                let shown_approver = capped(approver, 120);
                match first_approver_name.as_deref().filter(|s| !s.is_empty()) {
                    Some(first) => {
                        let shown_first = capped(first, 120);
                        FeedMarkdown::template(
                            &["✅ **", "** approved this fix, after **", "** approved it first."],
                            &[
                                MarkdownArg::Text(&shown_approver),
                                MarkdownArg::Text(&shown_first),
                            ],
                        )
                    }
                    None => FeedMarkdown::template(
                        &["✅ **", "** approved this fix."],
                        &[MarkdownArg::Text(&shown_approver)],
                    ),
                }
            }
        },
        RemediationFixMessageState::Dismissed { dismisser_name } => {
            match dismisser_name.as_deref().filter(|s| !s.is_empty()) {
                Some(name) => {
                    let shown = capped(name, 120);
                    FeedMarkdown::template(
                        &["**", "** dismissed this fix."],
                        &[MarkdownArg::Text(&shown)],
                    )
                }
                None => FeedMarkdown::as_markdown("This fix was dismissed."),
            }
        }
    }
}

/// Builds the appended blocks (`WorkspaceMessageBlocks`) for Slack and Microsoft Teams for a
/// proposed (or updated) fix (`RemediationChatMessage.getApprovalBlocks`).
pub fn get_approval_blocks(
    fix: &RemediationChatFix,
    state: &RemediationFixMessageState,
    dashboard_url: Option<&str>,
    product_name: &str,
) -> Vec<WorkspaceMessageBlocks> {
    let value = encode_action_value(fix.suggestion_id, &fix_fingerprint(fix), None);
    let subject = fix
        .incident_id
        .map(Subject::Incident)
        .or_else(|| fix.alert_id.map(Subject::Alert));
    let view_url = subject.and_then(|s| subject_dashboard_url(dashboard_url, fix.project_id, s));
    let run_links = build_track_record_links(fix, dashboard_url);

    let is_waiting = matches!(
        state,
        RemediationFixMessageState::Waiting | RemediationFixMessageState::FirstApproved { .. }
    );

    let chat_workspaces = vec![WorkspaceType::Slack, WorkspaceType::MicrosoftTeams];
    let mut out: Vec<WorkspaceMessageBlocks> = Vec::new();

    // 1. Change description blocks:
    //    - Runbook: only track record line (when present); feed lead already names the runbook.
    //    - CommandPlan / McpToolCalls: Slack gets one joined Markdown block; Teams gets one
    //      Markdown block per change (matching `RemediationChatMessage.getChangeBlocks`).
    if fix.suggestion_type == SuggestionType::Runbook {
        if let Some(record) = &fix.runbook_track_record {
            let line = describe_track_record_line(record, &run_links).into_string();
            if !line.trim().is_empty() {
                out.push(WorkspaceMessageBlocks::Markdown {
                    text: line,
                    workspaces: chat_workspaces.clone(),
                });
            }
        }
    } else {
        let slack_parts =
            describe_change_parts(fix, false, WorkspaceType::Slack, &run_links, product_name);
        if !slack_parts.is_empty() {
            let args: Vec<MarkdownArg<'_>> =
                slack_parts.iter().map(MarkdownArg::Markdown).collect();
            let joined = FeedMarkdown::join(&args, "\n\n").into_string();
            if !joined.trim().is_empty() {
                out.push(WorkspaceMessageBlocks::Markdown {
                    text: joined,
                    workspaces: vec![WorkspaceType::Slack],
                });
            }
        }

        let teams_parts = describe_change_parts(
            fix,
            false,
            WorkspaceType::MicrosoftTeams,
            &run_links,
            product_name,
        );
        for part in teams_parts {
            let text = part.into_string();
            if !text.trim().is_empty() {
                out.push(WorkspaceMessageBlocks::Markdown {
                    text,
                    workspaces: vec![WorkspaceType::MicrosoftTeams],
                });
            }
        }
    }

    // 2. Buttons row.
    let mut buttons: Vec<WorkspaceButton> = Vec::new();
    if is_waiting {
        buttons.push(WorkspaceButton {
            title: BUTTON_REVIEW_AND_APPROVE.to_owned(),
            url: None,
            action_id: VIEW_APPROVE_REMEDIATION.to_owned(),
            value: value.clone(),
            is_primary: true,
            workspaces: chat_workspaces.clone(),
        });
        buttons.push(WorkspaceButton {
            title: BUTTON_DISMISS.to_owned(),
            url: None,
            action_id: DISMISS_REMEDIATION.to_owned(),
            value,
            is_primary: false,
            workspaces: chat_workspaces.clone(),
        });
    }
    if let Some(url) = view_url {
        buttons.push(WorkspaceButton {
            title: view_in_product_title(product_name),
            url: Some(url),
            action_id: OPEN_IN_ONEUPTIME.to_owned(),
            value: String::new(),
            is_primary: false,
            workspaces: chat_workspaces.clone(),
        });
    }
    if !buttons.is_empty() {
        out.push(WorkspaceMessageBlocks::Buttons(buttons));
    }

    // 3. Quiet context note below buttons.
    let note = describe_message_note(fix.approvals_needed, state).into_string();
    if !note.trim().is_empty() {
        out.push(WorkspaceMessageBlocks::Context {
            text: note,
            workspaces: chat_workspaces,
        });
    }

    out
}

/// Reads `Project.requireTwoApprovalsForRiskierFixes` (best-effort; defaults to `false`).
pub async fn read_two_approvals_rule(pool: &PgPool, project_id: Uuid) -> bool {
    sqlx::query_scalar::<_, Option<bool>>(
        r#"SELECT "requireTwoApprovalsForRiskierFixes"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .unwrap_or(false)
}

/// Builds the proposal message blocks for a just-proposed fix
/// (`RemediationChatMessage.getProposalBlocks`).
#[allow(clippy::too_many_arguments)]
pub async fn get_proposal_blocks(
    pool: &PgPool,
    suggestion: &Suggestion,
    command_plan: Option<&CommandPlan>,
    mcp_plan: Option<&McpCallPlan>,
    runbook: Option<(Uuid, &str)>,
    runbook_track_record: Option<&TrackRecord>,
    dashboard_url: Option<&str>,
    product_name: &str,
) -> Vec<WorkspaceMessageBlocks> {
    let suggestion_type = if command_plan.is_some() {
        SuggestionType::CommandPlan
    } else if mcp_plan.is_some() {
        SuggestionType::McpToolCalls
    } else {
        SuggestionType::Runbook
    };
    let raw_command_plan = suggestion
        .command_plan
        .clone()
        .or_else(|| command_plan.map(CommandPlan::to_json));
    let raw_mcp_tool_call_plan = suggestion
        .mcp_tool_call_plan
        .clone()
        .or_else(|| mcp_plan.map(McpCallPlan::to_json));
    let approvals_needed = if suggestion_type == SuggestionType::Runbook {
        1
    } else {
        let two_on = read_two_approvals_rule(pool, suggestion.project_id).await;
        determine_approvals_needed(two_on, suggestion_type.as_str(), raw_command_plan.as_ref())
    };
    let fix = RemediationChatFix {
        suggestion_id: suggestion.id,
        project_id: suggestion.project_id,
        incident_id: suggestion.incident_id,
        alert_id: suggestion.alert_id,
        suggestion_type,
        command_plan: command_plan.cloned(),
        raw_command_plan,
        mcp_tool_call_plan: mcp_plan.cloned(),
        raw_mcp_tool_call_plan,
        runbook_id: runbook.map(|(id, _)| id),
        runbook_name: runbook.map(|(_, name)| name.to_owned()),
        runbook_track_record: runbook_track_record.cloned(),
        verification_window_minutes: suggestion.verification_window_minutes,
        approvals_needed,
    };
    get_approval_blocks(
        &fix,
        &RemediationFixMessageState::Waiting,
        dashboard_url,
        product_name,
    )
}

/// Reads a person's display name from `"User"` (`FeedPersonNameRule.getMemberName` — never raw
/// email address).
pub async fn read_person_name(pool: &PgPool, user_id: Uuid) -> Option<String> {
    let row = sqlx::query(
        r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .ok()??;
    let name: Option<String> = row.try_get("name").ok().flatten();
    let email: Option<String> = row.try_get("email").ok().flatten();
    member_display_name(name.as_deref(), email.as_deref())
}

/// `FeedPersonNameRule.getMemberName`: name when it does not contain `@`, else local part of
/// email before last `@`.
pub fn member_display_name(name: Option<&str>, email: Option<&str>) -> Option<String> {
    let trimmed = name.unwrap_or_default().trim();
    if !trimmed.is_empty() && !trimmed.contains('@') {
        return Some(trimmed.to_owned());
    }
    let addr = email.unwrap_or_default().trim();
    let at = addr.rfind('@').filter(|pos| *pos > 0)?;
    let local = addr[..at].trim().trim_matches('"').trim();
    (!local.is_empty() && !local.contains('@')).then(|| local.to_owned())
}

/// Edits every kept Slack/Teams post for `suggestion_id` in place to reflect the suggestion's
/// current state (`RemediationChatMessage.refreshKeptMessages`). Best-effort and never fails
/// callers.
pub async fn refresh_kept_messages(
    pool: &PgPool,
    messaging: &dyn WorkspaceMessaging,
    dashboard_url: Option<&str>,
    product_name: &str,
    project_id: Uuid,
    suggestion_id: Uuid,
) {
    let row = match sqlx::query(
        r#"SELECT "_id", "projectId", "incidentId", "alertId", "status",
                  "approvedByUserId", "dismissedByUserId",
                  "firstApprovedByUserId", "firstApprovedPlanFingerprint",
                  "suggestionType", "commandPlan", "mcpToolCallPlan",
                  "runbookId", "runbookNameSnapshot", "runbookTrackRecord",
                  "verificationWindowMinutes"
           FROM "AutoRemediationSuggestion"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(suggestion_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => return,
        Err(error) => {
            tracing::error!(
                %suggestion_id,
                %error,
                "RemediationChatMessage: could not load suggestion for live message refresh"
            );
            return;
        }
    };

    let status_raw: String = row.try_get("status").unwrap_or_default();
    let Some(status) = SuggestionStatus::from_value(&status_raw) else {
        return;
    };
    let type_raw: Option<String> = row.try_get("suggestionType").ok().flatten();
    let suggestion_type = type_raw
        .as_deref()
        .and_then(SuggestionType::from_value)
        .unwrap_or(SuggestionType::Runbook);
    let raw_command_plan: Option<Value> = row.try_get("commandPlan").ok().flatten();
    let raw_mcp_tool_call_plan: Option<Value> = row.try_get("mcpToolCallPlan").ok().flatten();
    let runbook_id: Option<Uuid> = row.try_get("runbookId").ok().flatten();
    let runbook_name: Option<String> = row.try_get("runbookNameSnapshot").ok().flatten();
    let runbook_track_raw: Option<Value> = row.try_get("runbookTrackRecord").ok().flatten();
    let incident_id: Option<Uuid> = row.try_get("incidentId").ok().flatten();
    let alert_id: Option<Uuid> = row.try_get("alertId").ok().flatten();
    let verification_window_minutes: Option<i32> =
        row.try_get("verificationWindowMinutes").ok().flatten();

    let approved_by: Option<Uuid> = row.try_get("approvedByUserId").ok().flatten();
    let dismissed_by: Option<Uuid> = row.try_get("dismissedByUserId").ok().flatten();
    let first_approved_by: Option<Uuid> = row.try_get("firstApprovedByUserId").ok().flatten();
    let first_fp: Option<String> = row.try_get("firstApprovedPlanFingerprint").ok().flatten();

    let mut fix = RemediationChatFix {
        suggestion_id,
        project_id,
        incident_id,
        alert_id,
        suggestion_type,
        command_plan: CommandPlan::parse(raw_command_plan.as_ref()),
        raw_command_plan,
        mcp_tool_call_plan: McpCallPlan::parse(raw_mcp_tool_call_plan.as_ref()),
        raw_mcp_tool_call_plan,
        runbook_id,
        runbook_name,
        runbook_track_record: runbook_track_raw.as_ref().and_then(TrackRecord::parse),
        verification_window_minutes,
        approvals_needed: 1,
    };

    let current_fp = fix_fingerprint(&fix);
    let counted_first_approver = match (first_approved_by, first_fp.as_deref()) {
        (Some(uid), Some(fp)) if is_valid_plan_fingerprint(fp) && fp == current_fp => Some(uid),
        _ => None,
    };

    let state = match status {
        SuggestionStatus::Suggested => match counted_first_approver {
            Some(uid) => RemediationFixMessageState::FirstApproved {
                first_approver_name: read_person_name(pool, uid).await,
            },
            None => RemediationFixMessageState::Waiting,
        },
        SuggestionStatus::Approved => {
            let approver_name = match approved_by {
                Some(uid) => read_person_name(pool, uid).await,
                None => None,
            };
            let first_approver_name = match (counted_first_approver, approved_by) {
                (Some(first_id), Some(app_id)) if first_id != app_id => {
                    read_person_name(pool, first_id).await
                }
                _ => None,
            };
            RemediationFixMessageState::Approved {
                approver_name,
                first_approver_name,
            }
        }
        SuggestionStatus::Dismissed => {
            let dismisser_name = match dismissed_by {
                Some(uid) => read_person_name(pool, uid).await,
                None => None,
            };
            RemediationFixMessageState::Dismissed { dismisser_name }
        }
        _ => return,
    };

    if matches!(state, RemediationFixMessageState::Waiting)
        && fix.suggestion_type != SuggestionType::Runbook
    {
        let two_on = read_two_approvals_rule(pool, project_id).await;
        fix.approvals_needed = determine_approvals_needed(
            two_on,
            fix.suggestion_type.as_str(),
            fix.raw_command_plan.as_ref(),
        );
    }

    let blocks = get_approval_blocks(&fix, &state, dashboard_url, product_name);
    if blocks.is_empty() {
        return;
    }
    let key = live_message_key(suggestion_id);
    messaging
        .refresh_kept_message_blocks(&project_id.to_string(), &key, &blocks)
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_remediation::command_plan::{PolicyVerdict, DEFAULT_COMMAND_TIMEOUT_MS};
    use crate::auto_remediation::resource_type::AiResourceType;
    use serde_json::json;

    fn sample_command_fix() -> RemediationChatFix {
        let cmd = PlanCommand {
            sequence: 1,
            step_type: CommandStepType::ResourceCommand,
            runner_id: Uuid::new_v4().to_string(),
            runner_name_snapshot: "Cloud AI agent".to_owned(),
            kubernetes_cluster_id: None,
            kubernetes_cluster_name_snapshot: None,
            kubectl_tier: None,
            resource_type: Some(AiResourceType::AwsAccount),
            resource_id: Some(Uuid::new_v4().to_string()),
            resource_name_snapshot: Some("prod".to_owned()),
            resource_command_tier: Some(CommandTier::SafeWrite),
            managed_as_code: Some("Terraform".to_owned()),
            command: "cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api --count 8".to_owned(),
            timeout_in_ms: DEFAULT_COMMAND_TIMEOUT_MS,
            rationale: "Traffic spiked 2x.".to_owned(),
            expected_effect: "More tasks serve traffic.".to_owned(),
            rollback_command: Some("cloud scale-in arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api --count 4".to_owned()),
            policy_verdict: PolicyVerdict::RequiresApproval,
            rolled_back_change_id: None,
            was_auto_executed: false,
            git_ops: None,
            revert_watch: None,
            git_ops_lasting_fix: None,
            dry_run: Some(serde_json::json!({ "status": "WouldRun" })),
            reach: None,
            track_record: None,
            execution: None,
            rollback_execution: None,
        };
        let plan = CommandPlan {
            commands: vec![cmd],
            execution_status: None,
            execution_started_at: None,
            execution_completed_at: None,
            rollback_status: None,
            rollback_heartbeat_at: None,
            telemetry_verification_baseline: None,
        };
        RemediationChatFix {
            suggestion_id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            incident_id: Some(Uuid::new_v4()),
            alert_id: None,
            suggestion_type: SuggestionType::CommandPlan,
            raw_command_plan: Some(plan.to_json()),
            command_plan: Some(plan),
            mcp_tool_call_plan: None,
            raw_mcp_tool_call_plan: None,
            runbook_id: None,
            runbook_name: None,
            runbook_track_record: None,
            verification_window_minutes: Some(15),
            approvals_needed: 1,
        }
    }

    #[test]
    fn encodes_and_decodes_action_values_and_steps() {
        let id = Uuid::new_v4();
        let encoded = encode_action_value(id, "0123456789abcdef", Some("first"));
        assert_eq!(
            decode_action_value(&encoded),
            Some(RemediationActionValue {
                suggestion_id: id,
                fingerprint: "0123456789abcdef".to_owned(),
                approval_step: Some("first".to_owned()),
            })
        );
        let second_step = RemediationApprovalStep::Second {
            first_approved_by_user_id: id.to_string(),
        };
        let enc_second = encode_action_value(id, "0123456789abcdef", Some(&second_step.encode()));
        assert_eq!(
            decode_action_value(&enc_second)
                .and_then(|v| v.approval_step)
                .and_then(|s| RemediationApprovalStep::decode(&s)),
            Some(second_step)
        );
        assert_eq!(decode_action_value("bad"), None);
        assert_eq!(
            decode_action_value(&format!("{id}:0123456789abcdef:bogus")),
            None
        );
    }

    #[test]
    fn renders_cloud_change_words_buttons_and_approved_state() {
        let fix = sample_command_fix();
        let waiting = get_approval_blocks(
            &fix,
            &RemediationFixMessageState::Waiting,
            Some("https://oneuptime.example"),
            "OneUptime",
        );
        let has_review = waiting.iter().any(|b| match b {
            WorkspaceMessageBlocks::Buttons(btns) => {
                btns.iter()
                    .any(|btn| btn.action_id == VIEW_APPROVE_REMEDIATION)
                    && btns.iter().any(|btn| btn.action_id == DISMISS_REMEDIATION)
                    && btns.iter().any(|btn| btn.action_id == OPEN_IN_ONEUPTIME)
            }
            _ => false,
        });
        assert!(
            has_review,
            "waiting fix must include Review, Dismiss, and View buttons"
        );

        let slack_text = waiting
            .iter()
            .find_map(|b| match b {
                WorkspaceMessageBlocks::Markdown { text, workspaces }
                    if workspaces.contains(&WorkspaceType::Slack) =>
                {
                    Some(text.as_str())
                }
                _ => None,
            })
            .unwrap_or("");
        assert!(slack_text.contains("Scale the ECS service checkout-api out to 8 tasks"));
        assert!(slack_text.contains("Declared as code by Terraform"));

        let approved = get_approval_blocks(
            &fix,
            &RemediationFixMessageState::Approved {
                approver_name: Some("Alice".to_owned()),
                first_approver_name: None,
            },
            Some("https://oneuptime.example"),
            "OneUptime",
        );
        let still_has_approve = approved.iter().any(|b| match b {
            WorkspaceMessageBlocks::Buttons(btns) => btns.iter().any(|btn| {
                btn.action_id == VIEW_APPROVE_REMEDIATION || btn.action_id == DISMISS_REMEDIATION
            }),
            _ => false,
        });
        assert!(
            !still_has_approve,
            "approved fix must strip Review and Dismiss buttons"
        );
        let note = approved
            .iter()
            .find_map(|b| match b {
                WorkspaceMessageBlocks::Context { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .unwrap_or("");
        assert_eq!(note, "✅ **Alice** approved this fix.");
    }

    #[test]
    fn covers_dry_run_openstack_reach_two_approvals_mcp_runbook_and_teams_variants() {
        // 1. describe_dry_run across all statuses
        assert!(describe_dry_run(&json!({ "status": "WouldRun" }))
            .map(MarkdownText::into_string)
            .unwrap_or_default()
            .contains("would run"));
        assert!(describe_dry_run(
            &json!({ "status": "WouldBeRefused", "summary": "Denied by RBAC" })
        )
        .map(MarkdownText::into_string)
        .unwrap_or_default()
        .contains("Denied by RBAC"));
        assert!(describe_dry_run(&json!({ "status": "WouldBeRefused" }))
            .map(MarkdownText::into_string)
            .unwrap_or_default()
            .contains("would refuse"));
        assert!(describe_dry_run(&json!({ "status": "Failed" }))
            .map(MarkdownText::into_string)
            .unwrap_or_default()
            .contains("could not finish"));
        assert!(describe_dry_run(&json!({ "status": "Pending" }))
            .map(MarkdownText::into_string)
            .unwrap_or_default()
            .contains("being checked now"));
        assert!(describe_dry_run(&json!({})).is_none());

        // 2. describe_reach across changes (truncation + leftBehindCount), leavesUnchanged, and fallback
        let reach_changes = json!({
            "kind": "changes",
            "instanceCount": 6,
            "leftBehindCount": 2,
            "projects": [
                { "id": "p1", "name": "Payments", "instanceCount": 4 },
                { "id": "p2", "instanceCount": 2 }
            ],
            "instances": [
                { "id": "i1", "name": "vm-1" },
                { "id": "i2", "name": "vm-2" },
                { "id": "i3", "name": "vm-3" },
                { "id": "i4", "name": "vm-4" },
                { "id": "i5", "name": "vm-5" }
            ]
        });
        let reach_md = describe_reach(&reach_changes)
            .map(MarkdownText::into_string)
            .unwrap_or_default();
        assert!(reach_md.contains("Touches 6 instances in 2 projects."));
        assert!(reach_md.contains("Payments (4)"));
        assert!(reach_md.contains("and 2 more.") || reach_md.contains("and 1 more."));
        assert!(reach_md.contains("It leaves 2 more on that host"));

        let reach_single = json!({
            "kind": "changes",
            "instanceCount": 1,
            "projects": [{ "id": "p1", "name": "Core", "instanceCount": 1 }],
            "instances": [{ "id": "i1", "name": "vm-only" }]
        });
        let single_md = describe_reach(&reach_single)
            .map(MarkdownText::into_string)
            .unwrap_or_default();
        assert!(single_md.contains("Touches 1 instance in 1 project."));
        assert!(single_md.contains("Instances: vm-only."));

        let reach_unchanged =
            json!({ "kind": "leavesUnchanged", "instanceCount": 0, "projects": [] });
        assert!(describe_reach(&reach_unchanged)
            .map(MarkdownText::into_string)
            .unwrap_or_default()
            .contains("Touches 0 running instances."));

        let reach_other = json!({ "kind": "unknown", "instanceCount": 2, "projects": [{ "id": "p1", "name": "A", "instanceCount": 2 }] });
        assert!(describe_reach(&reach_other)
            .map(MarkdownText::into_string)
            .unwrap_or_default()
            .contains("Touches 2 instances in 1 project."));

        // 3. CommandPlan with dry_run + reach + Teams workspace + 2-approvals states
        let mut cmd_fix = sample_command_fix();
        cmd_fix.approvals_needed = 2;
        if let Some(plan) = cmd_fix.command_plan.as_mut() {
            if let Some(cmd) = plan.commands.first_mut() {
                cmd.dry_run = Some(json!({ "status": "WouldRun" }));
                cmd.reach = Some(reach_changes);
            }
        }
        let first_approved = get_approval_blocks(
            &cmd_fix,
            &RemediationFixMessageState::FirstApproved {
                first_approver_name: Some("Alice".to_owned()),
            },
            Some("https://oneuptime.example"),
            "OneUptime",
        );
        assert!(first_approved.iter().any(|b| matches!(
            b,
            WorkspaceMessageBlocks::Markdown { text, workspaces }
                if workspaces.contains(&WorkspaceType::MicrosoftTeams) && text.contains("Touches 6 instances")
        )));
        let two_approved = get_approval_blocks(
            &cmd_fix,
            &RemediationFixMessageState::Approved {
                approver_name: Some("Bob".to_owned()),
                first_approver_name: Some("Alice".to_owned()),
            },
            Some("https://oneuptime.example"),
            "OneUptime",
        );
        assert!(two_approved.iter().any(|b| matches!(
            b,
            WorkspaceMessageBlocks::Context { text, .. }
                if text.contains("Alice") && text.contains("Bob")
        )));
        let dismissed = get_approval_blocks(
            &cmd_fix,
            &RemediationFixMessageState::Dismissed {
                dismisser_name: Some("Carol".to_owned()),
            },
            None,
            "OneUptime",
        );
        assert!(dismissed.iter().any(|b| matches!(
            b,
            WorkspaceMessageBlocks::Context { text, .. } if text.contains("Carol")
        )));
        let dismissed_anon = get_approval_blocks(
            &cmd_fix,
            &RemediationFixMessageState::Dismissed {
                dismisser_name: None,
            },
            None,
            "OneUptime",
        );
        assert!(!dismissed_anon.is_empty());

        // 4. describe_approval_parts for CommandPlan, McpToolCalls, and Runbook with track record
        let watched = FeedMarkdown::as_markdown("Watched.");
        assert!(describe_what_approving_does(
            Some(&RemediationChatApprovals {
                needed: 2,
                has_first_approval: false,
                first_approver_name: None,
                step: RemediationApprovalStep::First,
            }),
            &watched
        )
        .into_string()
        .contains("two people must approve"));
        assert!(describe_what_approving_does(
            Some(&RemediationChatApprovals {
                needed: 2,
                has_first_approval: true,
                first_approver_name: Some("Alice".to_owned()),
                step: RemediationApprovalStep::Second {
                    first_approved_by_user_id: Uuid::new_v4().to_string(),
                },
            }),
            &watched
        )
        .into_string()
        .contains("Alice"));
        assert!(describe_what_approving_does(
            Some(&RemediationChatApprovals {
                needed: 2,
                has_first_approval: true,
                first_approver_name: None,
                step: RemediationApprovalStep::Second {
                    first_approved_by_user_id: Uuid::new_v4().to_string(),
                },
            }),
            &watched
        )
        .into_string()
        .contains("Someone else approved"));

        let cmd_parts = describe_approval_parts(
            &cmd_fix,
            "INC-7",
            Some("High latency"),
            WorkspaceType::MicrosoftTeams,
            Some("https://oneuptime.example"),
            Some(&RemediationChatApprovals {
                needed: 2,
                has_first_approval: true,
                first_approver_name: Some("Alice".to_owned()),
                step: RemediationApprovalStep::Second {
                    first_approved_by_user_id: Uuid::new_v4().to_string(),
                },
            }),
            "OneUptime",
        );
        assert!(cmd_parts.len() >= 3);
        assert!(cmd_parts
            .iter()
            .any(|p| p.as_str().contains("Dry run: this change would run")));

        let mcp_json = json!({
            "calls": [{
                "sequence": 1,
                "serverId": Uuid::new_v4().to_string(),
                "serverNameSnapshot": "PagerDuty MCP",
                "toolName": "restart_worker",
                "arguments": { "cluster": "prod" },
                "status": "Proposed"
            }]
        });
        let mcp_fix = RemediationChatFix {
            suggestion_id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            incident_id: None,
            alert_id: Some(Uuid::new_v4()),
            suggestion_type: SuggestionType::McpToolCalls,
            command_plan: None,
            raw_command_plan: None,
            mcp_tool_call_plan: McpCallPlan::parse(Some(&mcp_json)),
            raw_mcp_tool_call_plan: Some(mcp_json),
            runbook_id: None,
            runbook_name: None,
            runbook_track_record: None,
            verification_window_minutes: Some(10),
            approvals_needed: 1,
        };
        let mcp_parts = describe_approval_parts(
            &mcp_fix,
            "ALT-3",
            None,
            WorkspaceType::Slack,
            Some("https://oneuptime.example"),
            None,
            "OneUptime",
        );
        assert!(mcp_parts
            .iter()
            .any(|p| p.as_str().contains("restart_worker")));

        let runbook_fix = RemediationChatFix {
            suggestion_id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            incident_id: Some(Uuid::new_v4()),
            alert_id: None,
            suggestion_type: SuggestionType::Runbook,
            command_plan: None,
            raw_command_plan: None,
            mcp_tool_call_plan: None,
            raw_mcp_tool_call_plan: None,
            runbook_id: Some(Uuid::new_v4()),
            runbook_name: Some("Flush Redis Cache".to_owned()),
            runbook_track_record: Some(TrackRecord {
                worked_count: 3,
                did_not_work_count: 1,
                runs: vec![crate::auto_remediation::track_record::TrackRecordRun {
                    subject: Subject::Incident(Uuid::new_v4()),
                    subject_number: Some("INC-1".to_owned()),
                    ran_at: "2026-01-01T00:00:00Z".to_owned(),
                    outcome: crate::auto_remediation::track_record::TrackRecordOutcome::Worked,
                }],
            }),
            verification_window_minutes: None,
            approvals_needed: 1,
        };
        let rb_parts = describe_approval_parts(
            &runbook_fix,
            "INC-8",
            Some("Cache stall"),
            WorkspaceType::Slack,
            Some("https://oneuptime.example"),
            None,
            "OneUptime",
        );
        assert!(rb_parts
            .iter()
            .any(|p| p.as_str().contains("Flush Redis Cache")));

        // 5. member_display_name edge cases & approval_step_changed_message
        assert_eq!(
            member_display_name(Some("Alice"), Some("a@b.com")).as_deref(),
            Some("Alice")
        );
        assert_eq!(
            member_display_name(Some("alice@b.com"), Some("alice@b.com")).as_deref(),
            Some("alice")
        );
        assert_eq!(
            member_display_name(None, Some("\"ops\"@example.com")).as_deref(),
            Some("ops")
        );
        assert_eq!(member_display_name(None, Some("not-an-email")), None);

        assert!(approval_step_changed_message(
            &RemediationApprovalStep::Second {
                first_approved_by_user_id: Uuid::new_v4().to_string(),
            },
            Some("Maya"),
        )
        .contains("Maya approved this fix"));
        assert!(approval_step_changed_message(
            &RemediationApprovalStep::Second {
                first_approved_by_user_id: Uuid::new_v4().to_string(),
            },
            Some("   "),
        )
        .contains("Someone else approved this fix"));
        assert!(
            approval_step_changed_message(&RemediationApprovalStep::First, None)
                .contains("needs two people")
        );
        assert!(
            approval_step_changed_message(&RemediationApprovalStep::Only, None)
                .contains("One approval now runs")
        );
        assert!(RemediationApprovalStep::decode("second:").is_none());
        assert!(RemediationApprovalStep::decode("second:not valid!").is_none());
    }
}
