//! What the line on the feed of an incident or alert says of a fix that waits for approval, and
//! of one that ran: how many commands, whether it rolls back a recorded change, how much of an
//! OpenStack cloud it touches, and who puts a change back (`describeProposedPlanForFeed`,
//! `describeGitOpsPutBackForFeed` and `describeOpenStackReachForFeed` of Node's
//! `RemediationExecutionRunner`).

use std::collections::HashSet;

use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{GREEN_500, RED_500};
use ou_resource_policy::openstack::{OpenStackChangeReach, OpenStackReachKind};

use super::command_plan::{CommandPlan, PlanCommand};
use super::feed::FixNote;

/// How much an OpenStack plan touches: the numbers its cloud's AI agent read, added up over its
/// commands. Nothing for any other plan.
fn describe_openstack_reach(commands: &[PlanCommand]) -> String {
    let reaches: Vec<&OpenStackChangeReach> = commands
        .iter()
        .filter_map(|command| command.reach.as_ref())
        .filter(|reach| reach.kind == OpenStackReachKind::Changes)
        .collect();
    if reaches.is_empty() {
        return String::new();
    }
    let instances: usize = reaches.iter().map(|reach| reach.instance_count).sum();
    let projects: HashSet<&str> = reaches
        .iter()
        .flat_map(|reach| &reach.projects)
        .map(|project| project.id.as_str())
        .collect();
    let counted = |count: usize, what: &str| {
        let plural = if count == 1 { "" } else { "s" };
        format!("{count} {what}{plural}")
    };
    format!(
        " It changes {} in {}.",
        counted(instances, "instance"),
        counted(projects.len(), "project")
    )
}

/// Who puts a change of `commands` back, and where it lasts; nothing when nobody does.
fn describe_who_puts_back(commands: &[PlanCommand]) -> MarkdownText {
    let mut owners = commands
        .iter()
        .filter_map(|command| command.git_ops.as_ref());
    let Some(git_ops) = owners.find(|git_ops| git_ops.puts_back) else {
        return MarkdownText::default();
    };
    let owner = git_ops.describe();
    let object = format!("{}/{}", git_ops.object_kind, git_ops.object_name);
    let change = if commands.len() > 1 {
        " and puts a change in this plan back, so it only helps for now: the lasting fix is the same change where "
    } else {
        " and puts this change back, so it only helps for now: the lasting fix is the same change where "
    };
    FeedMarkdown::template(
        &[" ", " declares ", change, " is declared."],
        &[
            MarkdownArg::Text(&owner),
            MarkdownArg::Text(&object),
            MarkdownArg::Text(&object),
        ],
    )
}

/// Says that a plan begins by rolling back a recorded change, and with which command; nothing
/// of a plan that does not.
fn describe_rollback_first(commands: &[PlanCommand]) -> MarkdownText {
    let first = commands.first();
    let Some(first) = first.filter(|first| first.rolled_back_change_id.is_some()) else {
        return MarkdownText::default();
    };
    let said = if commands.len() > 1 {
        " It starts by rolling back a recorded change: "
    } else {
        " It rolls back a recorded change: "
    };
    let command = FeedMarkdown::code(&first.command);
    FeedMarkdown::template(&[said, "."], &[MarkdownArg::Markdown(&command)])
}

/// Whose plan waits for approval.
#[derive(Debug, Clone, Copy)]
pub(super) enum Proposer<'a> {
    /// A round on this target that asks before each change.
    AskingRound(&'a str),
    /// A round on this target that runs on its own: the changes that it left to a person.
    UnattendedRound(&'a str),
    /// A step of this workflow, or of one without a name.
    Workflow(Option<&'a str>),
}

/// What the feed says of `plan`, which waits for approval.
pub(super) fn describe_proposed_plan_for_feed(
    ai_name: &str,
    proposer: Proposer<'_>,
    plan: &CommandPlan,
) -> String {
    let reach = describe_openstack_reach(&plan.commands);
    let puts_back = describe_who_puts_back(&plan.commands);
    let rollback_first = describe_rollback_first(&plan.commands);
    let count = plan.commands.len();
    let commands = format!("{count} command(s)");
    let changes = match count {
        1 => "1 change".to_string(),
        count => format!("{count} changes"),
    };
    let (literals, [what, which]) = match proposer {
        Proposer::Workflow(name) => {
            let source = name.filter(|name| !name.trim().is_empty());
            return FeedMarkdown::template(
                &[
                    "⚡ **",
                    " proposes a fix.**",
                    "",
                    " Review the exact command and why, then approve with one click to run it.",
                ],
                &[
                    MarkdownArg::Text(source.unwrap_or("Workflow")),
                    MarkdownArg::Markdown(&puts_back),
                    MarkdownArg::Text(&reach),
                ],
            )
            .into_string();
        }
        Proposer::AskingRound(target) => {
            let literals = [
                "⚡ **",
                " proposes a command fix on ",
                "** (",
                ").",
                "",
                "",
                " Review it on the Remediation card: nothing runs until someone approves it.",
            ];
            (literals, [target, commands.as_str()])
        }
        Proposer::UnattendedRound(target) => {
            let literals = [
                "⚡ **",
                " needs your approval for ",
                " on ",
                " that it did not run on its own.**",
                "",
                "",
                " The Remediation card says why: nothing runs until someone approves it.",
            ];
            (literals, [changes.as_str(), target])
        }
    };
    FeedMarkdown::template(
        &literals,
        &[
            MarkdownArg::Text(ai_name),
            MarkdownArg::Text(what),
            MarkdownArg::Text(which),
            MarkdownArg::Markdown(&rollback_first),
            MarkdownArg::Markdown(&puts_back),
            MarkdownArg::Text(&reach),
        ],
    )
    .into_string()
}

/// What the feed says of the `commands` that ran on `target_label` with nobody asked, when the
/// round left `held` more changes to a person.
pub(super) fn describe_fix_that_ran_for_feed(
    ai_name: &str,
    target_label: &str,
    commands: &[PlanCommand],
    has_failed: bool,
    held: usize,
) -> FixNote {
    let count_text = format!("{} command(s)", commands.len());
    let puts_back = describe_who_puts_back(commands);
    let rollback_first = describe_rollback_first(commands);
    let (literals, color) = if has_failed {
        let review = " Review the executed commands on the Remediation card.";
        let literals = [
            "⚠️ **",
            "'s command fix on ",
            " did not fully succeed** (",
            ").",
            "",
            "",
            review,
        ];
        (literals, RED_500)
    } else {
        let literals = [
            "⚡ **",
            " ran a fix on ",
            " without asking** (",
            ").",
            "",
            "",
            " Verification is watching for recovery.",
        ];
        (literals, GREEN_500)
    };
    let left_out = match held {
        0 => String::new(),
        1 => " 1 more change needs a person, and nobody is asked to approve it: the Remediation card says why.".to_string(),
        held => format!(" {held} more changes need a person, and nobody is asked to approve them: the Remediation card says why."),
    };
    let left_out = FeedMarkdown::as_markdown(&left_out);
    let text = FeedMarkdown::template(
        &literals,
        &[
            MarkdownArg::Text(ai_name),
            MarkdownArg::Text(target_label),
            MarkdownArg::Text(&count_text),
            MarkdownArg::Markdown(&rollback_first),
            MarkdownArg::Markdown(&puts_back),
            MarkdownArg::Markdown(&left_out),
        ],
    );
    FixNote::told(text.into_string()).in_color(color)
}

#[cfg(test)]
#[path = "plan_feed_tests.rs"]
mod tests;
