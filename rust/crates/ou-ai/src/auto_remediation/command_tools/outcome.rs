//! What the model, and everybody who reads the run's activity, is told of a command a round
//! handed to an agent (`recordAndRun`, `settleNeverRan` and `describeResultUnknown` of Node's
//! `RemediationCommandTools`).
//!
//! A command that ran is evidence, however it ended, and the model reads on in what it printed
//! as it does in a read's. One that nobody took did not run, and its agent is asked nothing more
//! in this run. Of one whose end nobody heard of nothing is said but that: it may have run. What
//! a command printed is for the model alone, never for the activity.

use ou_model_hooks::js;

use super::super::agent_job::{place_of, AgentJob, Ran};
use super::super::command_plan::PlanCommand;
use crate::agent_command::{seconds, Place};
use crate::cloud_live_read::to_sentence;
use crate::investigation_engine::RunToolOutcome;
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use crate::run_shared::{CommandTime, RunShared, CLAIM_WINDOW_MS};

/// The most of a command its citation repeats (`summarizeCommand`).
const MAX_CITED_COMMAND_CHARS: usize = 80;

/// A command of a round, and what is said of it.
#[derive(Debug)]
pub(super) struct Outcome<'a> {
    run: &'a RunShared,
    command: &'a PlanCommand,
    place: Place,
}

impl<'a> Outcome<'a> {
    pub(super) fn of(run: &'a RunShared, command: &'a PlanCommand) -> Self {
        Self {
            run,
            command,
            place: place_of(command),
        }
    }

    /// Why it is not handed over at `now_ms`: its agent left an earlier command of the run
    /// unanswered, or its time could end after the run's. Nobody would then see to what it did.
    pub(super) fn not_now(&self, now_ms: i64) -> Option<RunToolOutcome> {
        let (label, noun, agent) = (self.place.label(), self.place.noun(), self.place.agent());
        if let Some(waited_ms) = self.run.waited_in_vain_ms(self.place.id()) {
            let waited = seconds(waited_ms);
            return Some(refused(
                format!("No command was run on {label}: its {agent} did not pick up an earlier command within {waited}, so the {noun} is treated as unreachable for the rest of this run. Do NOT send more commands to it: put the change in your recommendations for a human, and say in your analysis that its {agent} did not respond."),
                format!("No command was run on {label}: its {agent} did not pick up an earlier command, so it was unreachable for the rest of this run."),
            ));
        }
        let needed_ms = CommandTime::whole(self.command.timeout_in_ms).longest_ms();
        let left_ms = self.run.remaining_ms(now_ms);
        (left_ms < needed_ms).then(|| {
            let said = format!(
                "Not enough time is left before this run's time limit to run this command (about {} remain; it may need {} including the wait for the {agent}). Nothing was run.",
                seconds(left_ms),
                seconds(needed_ms)
            );
            refused(
                format!("{said} Finish your analysis with what you have, and put the change in your recommendations for a human."),
                said,
            )
        })
    }

    /// What came of it, now that its `job` has ended.
    pub(super) fn ended(&self, job: &AgentJob) -> RunToolOutcome {
        match job.ran() {
            Ran::ToItsEnd | Ran::InPart => self.ran(job),
            Ran::Unknown => self.unknown(&job.why()),
            Ran::Never => self.never(job),
        }
    }

    fn ran(&self, job: &AgentJob) -> RunToolOutcome {
        let mut shown = job.clone();
        shown.output = job.output.as_deref().map(|output| {
            let options = RedactionOptions::default();
            ToolResultSerializer::redact_and_omit_embedded_data(output, options).text
        });
        let label = format!("Executed on {}: {}", self.place.label(), self.cited());
        let told = self
            .place
            .ran(self.run, &self.command.command, label.clone(), &shown);
        let mut text = told.text;
        if job.ran() == Ran::InPart {
            text.push_str(&format!(
                "\nThe command did not finish (its {} stopped it before it reported an exit code), so it MAY have changed the {}. {}",
                self.place.agent(),
                self.place.noun(),
                self.check_first()
            ));
        }
        RunToolOutcome {
            success: true,
            text,
            error_message: None,
            row_count: usize::from(job.succeeded()),
            citation_label: Some(label),
        }
    }

    /// An agent took it, and no result came back, for `reason`: it may have run.
    pub(super) fn unknown(&self, reason: &str) -> RunToolOutcome {
        let (label, noun) = (self.place.label(), self.place.noun());
        let undo = if self.command.rollback_command.is_some() {
            "; if the service does not recover, its rollbackCommand is not run blind \u{2014} a human is asked to check and undo it"
        } else {
            ""
        };
        RunToolOutcome {
            success: true,
            text: [
                self.command.command.clone(),
                format!("RESULT UNKNOWN on {label}: {}", to_sentence(reason)),
                format!("The command reached its {}, so it MAY have run and changed the {noun}. It stays on this round's record as a command that may have run, and verification judges it{undo}.", self.place.agent()),
                self.check_first(),
            ]
            .join("\n"),
            error_message: None,
            row_count: 0,
            citation_label: Some(format!("Sent to {label}, result unknown: {}", self.cited())),
        }
    }

    /// It certainly did not run: nobody took it, or its agent refused it or could not start it.
    fn never(&self, job: &AgentJob) -> RunToolOutcome {
        let (label, noun, agent) = (self.place.label(), self.place.noun(), self.place.agent());
        let is_unanswered = job.status == "TimedOut";
        let (then, in_activity) = if is_unanswered {
            self.run.left_unanswered(self.place.id(), CLAIM_WINDOW_MS);
            (
                format!("Do NOT send more commands to this {noun} in this run \u{2014} its {agent} is not picking them up; say so in your analysis."),
                format!("No command was run on {label}: its {agent} did not pick up the command in time."),
            )
        } else {
            (
                "Do NOT resend the same command; fix what the refusal names, or put the change in your recommendations for a human.".to_string(),
                format!("No command was run on {label}: it was refused, or its {agent} did not run it."),
            )
        };
        let why = to_sentence(&job.why());
        let command = &self.command.command;
        refused(
            format!(
                "\"{command}\" did NOT run on {label}: {why} Nothing changed on the {noun}. {then}"
            ),
            in_activity,
        )
    }

    /// What the model does before it goes on from a command that may have run.
    fn check_first(&self) -> String {
        let how = self
            .place
            .read_tool()
            .map_or_else(String::new, |tool| format!(" with a read ({tool})"));
        format!("Before you reissue this command, or run anything that depends on it, check{how} whether it took effect. Do NOT resend it blindly.")
    }

    /// The command as its citation repeats it.
    fn cited(&self) -> String {
        let command = &self.command.command;
        let words: Vec<&str> = command.split_whitespace().collect();
        let on_one_line = words.join(" ");
        if js::length(&on_one_line) > MAX_CITED_COMMAND_CHARS {
            format!(
                "{}\u{2026}",
                js::slice(&on_one_line, MAX_CITED_COMMAND_CHARS)
            )
        } else {
            on_one_line
        }
    }
}

/// A command that was not run: what the model is told, and what the run's activity says.
fn refused(text: String, in_activity: String) -> RunToolOutcome {
    RunToolOutcome {
        success: false,
        text,
        error_message: Some(in_activity),
        row_count: 0,
        citation_label: None,
    }
}

#[cfg(test)]
#[path = "outcome_tests.rs"]
mod tests;
