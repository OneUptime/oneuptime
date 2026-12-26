//! The text of a settled round: what OneUptime AI wrote, and before it what OneUptime says of the
//! round. That is why a round that was to run on its own asks, and each change that a person
//! decides about, with what held it back and whether anybody is asked to approve it
//! (`settleAfterRun` and `settleProposedForApproval` of Node's `RemediationExecutionRunner`,
//! which kept such a change out of the text when another one ran).
//!
//! The round after it reads this text ([`super::previous_rounds`]).

use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};

use super::command_tools::HeldChange;
use super::plan_runner::redact_and_cap;
use crate::investigation_report::with_lead;

/// How much of what a run wrote its fix keeps (`MAX_RATIONALE_CHARS`).
const MAX_ANALYSIS_CHARS: usize = 10_000;

/// The text of a settled round.
#[derive(Debug)]
pub(super) struct RoundText {
    /// What OneUptime says of the round, a paragraph each.
    notes: Vec<MarkdownText>,
    /// What the run wrote.
    analysis: String,
}

impl RoundText {
    pub(super) fn new(analysis: &str) -> Self {
        Self {
            notes: Vec::new(),
            analysis: redact_and_cap(analysis, MAX_ANALYSIS_CHARS),
        }
    }

    /// Says why the round asks for approval, when it was to run on its own.
    pub(super) fn asks_because(mut self, ai_name: &str, reason: Option<&str>) -> Self {
        if let Some(reason) = reason {
            self.notes.push(FeedMarkdown::template(
                &[
                    "",
                    " asks for approval in this round instead of running a fix on its own: ",
                    ".",
                ],
                &[MarkdownArg::Text(ai_name), MarkdownArg::Text(reason)],
            ));
        }
        self
    }

    /// Lists the `changes` that the round left to a person, and that its plan proposes.
    pub(super) fn proposes(self, ai_name: &str, changes: &[HeldChange]) -> Self {
        let said = if changes.len() == 1 {
            " did not run this change on its own, and proposes it here for approval:\n"
        } else {
            " did not run these changes on its own, and proposes them here for approval:\n"
        };
        self.with_list(ai_name, said, changes)
    }

    /// Lists the `changes` that a round which ran another one left to a person: nobody is asked
    /// to approve them, and the text says so, and whether another round can follow.
    pub(super) fn leaves_out(
        self,
        ai_name: &str,
        can_be_followed_up: bool,
        changes: &[HeldChange],
    ) -> Self {
        let is_one = changes.len() == 1;
        let said = if is_one {
            " did not run this change. It ran another one in this round, so nobody is asked to approve this one:\n"
        } else {
            " did not run these changes. It ran another one in this round, so nobody is asked to approve these:\n"
        };
        let next = match (can_be_followed_up, is_one) {
            (true, true) => {
                "If the service does not recover, the next round reads this and can propose it."
            }
            (true, false) => {
                "If the service does not recover, the next round reads this and can propose them."
            }
            (false, true) => {
                "No other round follows this one, so make the change yourself if the service still needs it."
            }
            (false, false) => {
                "No other round follows this one, so make the changes yourself if the service still needs them."
            }
        };
        let mut text = self.with_list(ai_name, said, changes);
        if !changes.is_empty() {
            text.notes.push(FeedMarkdown::as_markdown(next));
        }
        text
    }

    /// Lists the `changes` that are not proposed after all, each with what is against it now.
    pub(super) fn withdraws(self, ai_name: &str, changes: &[HeldChange]) -> Self {
        let said = if changes.len() == 1 {
            " does not propose this change after all:\n"
        } else {
            " does not propose these changes after all:\n"
        };
        self.with_list(ai_name, said, changes)
    }

    /// Says `said` of the AI, and lists the `changes` it is about, if there are any.
    fn with_list(mut self, ai_name: &str, said: &str, changes: &[HeldChange]) -> Self {
        if changes.is_empty() {
            return self;
        }
        let lines: Vec<MarkdownText> = changes
            .iter()
            .map(|held| {
                let command = FeedMarkdown::code(&held.command.command);
                FeedMarkdown::template(
                    &["", ": ", "."],
                    &[
                        MarkdownArg::Markdown(&command),
                        MarkdownArg::Text(&held.reason),
                    ],
                )
            })
            .collect();
        let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&lines, None);
        self.notes.push(FeedMarkdown::template(
            &["", said, ""],
            &[MarkdownArg::Text(ai_name), MarkdownArg::Markdown(&list)],
        ));
        self
    }

    /// The whole text, in Markdown: what OneUptime says stands under the heading.
    pub(super) fn into_markdown(self) -> String {
        if self.notes.is_empty() {
            return self.analysis;
        }
        let notes: Vec<MarkdownArg<'_>> = self.notes.iter().map(MarkdownArg::Markdown).collect();
        with_lead(&self.analysis, &FeedMarkdown::join(&notes, "\n\n"))
    }
}

#[cfg(test)]
#[path = "round_text_tests.rs"]
mod tests;
