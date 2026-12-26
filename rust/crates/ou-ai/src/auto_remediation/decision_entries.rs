//! What the feed of an incident or an alert says once a person approved its fix, as the first of
//! two or so that it runs, or dismissed it (`RemediationApproval.postFeedItem`), or let a fix that
//! had stopped be tried again (`RemediationRound.postTriedAgainFeedItem`).
//!
//! Each text is written to follow the name of who decided, which the feed and the record's
//! channels put in front of it: "⚡ Maya Chen approved the AI command plan from Slack: 3 commands
//! are being run."

use chrono::{DateTime, Utc};
use ou_markdown::escape::escape_markdown_inline;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::record_entries::RecordFeeds;
use sqlx::PgPool;
use uuid::Uuid;

use super::command_plan::CommandPlan;
use super::mcp_plan::{change_count, McpCallPlan};
use super::stranded::describe_source;
use super::suggestion::{Suggestion, SuggestionType};
use crate::remediation::write_fix_entry;

/// " from Slack", for a decision made in a chat; nothing for one made in the Dashboard
/// (`describeWhere`).
pub(crate) fn describe_where(place: Option<&str>) -> &'static str {
    match place {
        Some("Slack") => " from Slack",
        Some("MicrosoftTeams") => " from Microsoft Teams",
        Some("Mattermost") => " from Mattermost",
        Some("Matrix") => " from Matrix",
        _ => "",
    }
}

/// The first of two approvals of `fix`: nothing runs before somebody else's
/// (`describeFirstApproval`).
pub(crate) fn first_approval_entry(fix: &Suggestion, approved_from: &str) -> String {
    let place = describe_where(Some(approved_from));
    if fix.suggestion_type == SuggestionType::McpToolCalls {
        format!("⚡ Approved the **fix through MCP servers**{place}. It changes something through an MCP server, so its changes are made once someone else approves it too.")
    } else {
        format!("⚡ Approved the **AI command plan**{place}. It holds a riskier change, so it runs once someone else approves it too.")
    }
}

/// Whose approval came before the second of two, when their name can be read.
pub(crate) fn after_first_approval(first_approver: Option<&str>) -> String {
    match first_approver {
        Some(name) => format!(
            ", after **{}** approved it first",
            escape_markdown_inline(name)
        ),
        None => ", the second of two approvals".to_string(),
    }
}

/// The approval that runs `fix`, and what runs. `after_first` is [`after_first_approval`]'s for
/// the second of two, and empty for the only one.
pub(crate) fn approval_entry(fix: &Suggestion, approved_from: &str, after_first: &str) -> String {
    let place = describe_where(Some(approved_from));
    match fix.suggestion_type {
        SuggestionType::Runbook => {
            let runbook = escape_markdown_inline(fix.runbook_name());
            format!("⚡ Approved the **auto-remediation suggestion**{place}: runbook \"{runbook}\" was started.")
        }
        SuggestionType::CommandPlan => {
            let commands =
                CommandPlan::parse(fix.command_plan.as_ref()).map_or(0, |plan| plan.commands.len());
            let running = if commands == 1 {
                "1 command is".to_string()
            } else {
                format!("{commands} commands are")
            };
            format!("⚡ Approved the **AI command plan**{place}{after_first}: {running} being run. Verification will watch the monitors for recovery.")
        }
        SuggestionType::McpToolCalls => {
            let changes = McpCallPlan::parse(fix.mcp_tool_call_plan.as_ref())
                .map_or(0, |plan| plan.proposed_calls());
            format!(
                "⚡ Approved the **fix through MCP servers**{place}{after_first} ({}). The changes are being made; verification will watch the monitors for recovery.",
                change_count(changes)
            )
        }
    }
}

/// OneUptime AI, which is called `product_name` here, is to try `fix` again: it had stopped before
/// it did anything.
pub(crate) fn tried_again_entry(fix: &Suggestion, product_name: &str) -> String {
    let source = describe_source(fix);
    let stopped = if fix.suggestion_type == SuggestionType::Runbook {
        "** again: it stopped before it picked a runbook."
    } else {
        "** again: it stopped before it found a fix."
    };
    FeedMarkdown::template(
        &["⚡ Asked ", " AI to try **", stopped],
        &[MarkdownArg::Text(product_name), MarkdownArg::Text(&source)],
    )
    .into_string()
}

/// Puts what `person` decided about `fix` on the feed of its incident or alert, and says it in
/// that record's channels too when `is_told`. The decision stands where that fails.
pub(crate) async fn post_decision(
    pool: &PgPool,
    feeds: &RecordFeeds,
    fix: &Suggestion,
    person: Option<Uuid>,
    markdown: &str,
    is_told: bool,
    now: DateTime<Utc>,
) {
    let Some(subject) = fix.subject() else {
        return;
    };
    let person = person.map(|id| id.to_string()).unwrap_or_default();
    write_fix_entry(pool, feeds, fix.project_id, subject, markdown, |entry| {
        let entry = entry.by_user(&person).at(now);
        if is_told {
            entry.posted_with_author()
        } else {
            entry
        }
    })
    .await;
}
