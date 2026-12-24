//! A change of code before anyone approves it (Node's `prepareCodeChange`): each file it writes
//! is compared, on the branch it lands on, with what the conversation showed the model, and
//! never with what the model says. The card names what the change would write over unseen; where
//! nobody is asked, in Auto-run, such a change is not made, and neither is one that the
//! project's policies do not let be made without an approval.

use serde_json::{Map, Value};

use super::asked::AskedChange;
use super::on_branch::{deadline, find_values_hidden, read_versions};
use super::policy::not_allowed;
use super::proposed_on::{Proposal, ProposedOn, PROPOSED_ON_KEY};
use super::seen::{find_unseen, version_fingerprints, Finding};
use super::words::{card_lines, told_model, why_not_made, ChangeKind};
use super::{installed, AI_BRANCH_PREFIX};
use crate::ask_ai::records_seen::RecordSeen;
use crate::setup_actions::words::{CardWords, Sentence};
use crate::setup_actions::{
    ActionFailure, NotRunWithoutApproval, Prepared, SetupActionContext, SetupRefusal, ToolRefusal,
};

/// Why no card is shown for a change whose files were not compared with their branch.
const NOT_COMPARED: &str = "OneUptime could not compare these files with their branch now, so the change was not proposed. Propose it again.";

/// What a change was compared with, and what is said of it.
struct Compared {
    proposed_on: ProposedOn,
    lines: Vec<Sentence>,
    not_run: Option<NotRunWithoutApproval>,
}

/// The branch a change is written to. The one a pull request comes from has its name only once
/// it is made.
fn written_to(change: &AskedChange<'_>) -> String {
    match change.kind {
        ChangeKind::Commit => change.branch.clone(),
        ChangeKind::PullRequest => format!("{AI_BRANCH_PREFIX}/proposed"),
    }
}

/// The change as its card shows it: its arguments, with what it was compared with kept in them,
/// and the card's cautions. One that could not be compared says nothing here: its check says why
/// no card is shown for it, and running it refuses it.
pub(super) async fn prepare(
    kind: ChangeKind,
    args: Map<String, Value>,
    ctx: &SetupActionContext,
) -> Prepared {
    let mut arguments = args;
    // Written by OneUptime alone: the model's could only make a stale change look current.
    arguments.remove(PROPOSED_ON_KEY);
    // Where nobody keeps what the model was shown, there is nothing to compare with.
    let compared = match ctx.records_seen.as_deref() {
        Some(records) => compare(kind, &arguments, records, ctx).await.map(Some),
        None => Ok(None),
    };
    match compared {
        Ok(Some(compared)) => {
            compared.proposed_on.keep_in(&mut arguments);
            Prepared {
                arguments,
                words: CardWords {
                    description: compared.lines,
                    ..CardWords::default()
                },
                not_run_without_approval: compared.not_run,
            }
        }
        Ok(None) => Prepared {
            arguments,
            ..Prepared::default()
        },
        Err(why) => {
            tracing::debug!(project_id = %ctx.project_id, ?why, "a change of code was not compared with its branch");
            Prepared {
                arguments,
                ..Prepared::default()
            }
        }
    }
}

async fn compare(
    kind: ChangeKind,
    args: &Map<String, Value>,
    records: &[RecordSeen],
    ctx: &SetupActionContext,
) -> Result<Compared, ActionFailure> {
    let part = installed()?;
    let mut change = AskedChange::open(kind, part, args, ctx).await?;
    let fingerprints = version_fingerprints(&ctx.pool, &ctx.service).await?;
    let branch = change.branch.clone();
    let until = deadline();
    let files = read_versions(
        &mut change.writer,
        &branch,
        change.file_paths(),
        &fingerprints,
        until,
    )
    .await;
    let mut hidden = find_values_hidden(&mut change.writer, &branch, &change.files, until).await;
    // In the change's order, and of each file what it would lose first.
    let mut findings: Vec<Finding> = Vec::new();
    for (file_path, now) in &files.each {
        findings.extend(hidden.extract_if(.., |finding| finding.file_path == *file_path));
        let repository_id = change.repository.id;
        if let Some(unseen) = find_unseen(records, repository_id, &branch, file_path, now) {
            findings.push(Finding {
                file_path: file_path.clone(),
                unseen,
            });
        }
    }
    let not_run = match why_not_made(kind, &findings) {
        Some(why) => Some(NotRunWithoutApproval {
            told_model: told_model(kind, &branch, &findings, &files.each),
            summary: why.to_string(),
            reason: Some(Sentence::plain(why)),
        }),
        None => not_allowed(&part.policy, ctx, &change, &written_to(&change), false)
            .await
            .map(|not_allowed| NotRunWithoutApproval {
                told_model: format!(
                    "Not done: {} Nothing was written. Tell the user plainly that it was not done, and why.",
                    not_allowed.why
                ),
                summary: not_allowed.why,
                reason: None,
            }),
    };
    Ok(Compared {
        proposed_on: ProposedOn::new(&branch, &files.each, &findings),
        lines: card_lines(&branch, &findings),
        not_run,
    })
}

/// Why no card is shown for a change that would not be made once approved: running it would be
/// refused for the same reason, in the same words.
pub(super) async fn check(
    kind: ChangeKind,
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Option<SetupRefusal> {
    let why = can_be_made(kind, args, ctx).await.err()?;
    let (why, refusal) = match why {
        ActionFailure::NotAuthorized(why) => (why, ToolRefusal::NotAllowed),
        ActionFailure::PaymentRequired(why) => (why, ToolRefusal::Plan),
        ActionFailure::BadData(why) | ActionFailure::Conflict(why) | ActionFailure::Failed(why) => {
            return Some(SetupRefusal::told(format!("Not done: {why}")));
        }
    };
    Some(SetupRefusal {
        told_model: format!(
            "Not done: {why} Do not retry it. Tell the user plainly that it was not done, and why."
        ),
        refusal: Some(refusal),
    })
}

async fn can_be_made(
    kind: ChangeKind,
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<(), ActionFailure> {
    let part = installed()?;
    let change = AskedChange::open(kind, part, args, ctx).await?;
    let refused = not_allowed(&part.policy, ctx, &change, &written_to(&change), false).await;
    if let Some(refused) = refused.filter(|refused| !refused.needs_only_approval) {
        return Err(ActionFailure::NotAuthorized(refused.why));
    }
    if ctx.records_seen.is_some() && !matches!(Proposal::read(args), Proposal::On(_)) {
        return Err(ActionFailure::Conflict(NOT_COMPARED.to_string()));
    }
    Ok(())
}
