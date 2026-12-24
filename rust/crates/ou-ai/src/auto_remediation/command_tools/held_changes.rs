//! The changes that a round which runs on its own leaves to a person: what holds each of them
//! back, what the model is told of it, and where the change goes from there (`getFullAutoRefusal`,
//! `recordNeedingApproval` and `describeWhereRefusedChangesGo` of Node's
//! `RemediationCommandTools`).
//!
//! A round that ran no other change proposes them when it ends. In one that did, nobody is asked
//! to approve them: they stand in the round's text ([`super::super::round_text`]), where the
//! round after it reads them.

use ou_resource_policy::evaluate_for_auto_execution as evaluate_resource_auto_execution;

use super::super::chat_message::capitalize_first;
use super::super::command_plan::{PlanCommand, PolicyVerdict, MAX_PLAN_COMMANDS};
use super::super::command_policy::{
    evaluate_bash_command, kubectl_safe_changes, RESOURCE_SAFE_CHANGES,
};
use super::super::git_ops::CommandGitOps;
use super::super::resource_type::AiResourceType;
use super::super::target_access::TargetRemediationMode;
use super::{is_same_change, RemediationCommandToolkit};
use crate::agent_command::Place;
use crate::investigation_engine::RunToolOutcome;
use crate::remediation::MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR;

/// Where a change goes while the round ran no other.
const PROPOSED_WHEN_NOTHING_RUNS: &str = "It is recorded for a human: if you run no other change in this round, OneUptime AI proposes it for one-click approval when the round ends. Also put it in your final recommendations.";
/// Where it goes in a round that ran another one, and that a round can follow.
const READ_BY_THE_NEXT_ROUND: &str = "Another change ran in this round, so nobody is asked to approve this one: do not write that it waits for approval. It stays in the round's text, where the next round reads it if the service does not recover. Also put it in your final recommendations.";
/// Where it goes in a round that ran another one, and that no round follows.
const LEFT_IN_THE_TEXT: &str = "Another change ran in this round, so nobody is asked to approve this one: do not write that it waits for approval. It stays in the round's text. Also put it in your final recommendations for a human.";
/// What a round is told once a change ran that left others to a person before it.
const NOT_PROPOSED_ANY_MORE: &str = "\nA change ran in this round now, so nobody is asked to approve the ones that were recorded for a human before it: do not write that they wait for approval. They stay in the round's text. Also put them in your final recommendations.";
/// Where it goes once the round keeps as many as a plan holds.
const NOT_KEPT: &str = "Include this action in your final recommendations for a human.";

/// A change that a round left to a person.
#[derive(Debug, Clone, PartialEq)]
pub struct HeldChange {
    /// The change, as a plan proposes it.
    pub command: PlanCommand,
    /// What held it back, in words that go on after it.
    pub reason: String,
}

/// Why a person decides about a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NeedsAPerson {
    /// Why it was not run: what the model reads first, and all that the run's activity says.
    pub(super) why: String,
    /// What the model does now, and what it does not: what it reads last.
    pub(super) instead: String,
    /// What held it back, for whoever reads the round: it goes on after the change.
    pub(super) reason: String,
}

/// Why a change that may run on its own is not handed to its agent.
#[derive(Debug)]
pub(super) enum NotHandedOver {
    /// It cannot be: what the model is told.
    Refused(RunToolOutcome),
    /// A person decides about it.
    NeedsAPerson(NeedsAPerson),
}

impl From<NeedsAPerson> for NotHandedOver {
    fn from(needs: NeedsAPerson) -> Self {
        Self::NeedsAPerson(needs)
    }
}

/// How where a change would run is set up now, as its AI page says.
#[derive(Debug)]
pub(super) struct SetUp<'a> {
    pub(super) mode: TargetRemediationMode,
    /// The mode it was in when the round began, if the round began with it.
    pub(super) began_as: Option<TargetRemediationMode>,
    /// Which round of its incident or alert this is.
    pub(super) round: u32,
    pub(super) allowlist: &'a [String],
}

impl SetUp<'_> {
    fn bypasses_approval(&self) -> bool {
        self.mode == TargetRemediationMode::BypassApproval
    }

    /// The mode of `place` asks for a person's approval of every change; none when it does not.
    fn asks(&self, place: &Place) -> Option<NeedsAPerson> {
        if self.mode.lets_round_run_unattended(self.round) {
            return None;
        }
        let (label, noun) = (place.label(), place.noun());
        let was_changed = self
            .began_as
            .is_some_and(|mode| mode.lets_round_run_unattended(self.round));
        if !was_changed {
            return Some(NeedsAPerson {
                why: format!(
                    "{} asks for a human's approval of every change, so nothing runs on it in this round. The command was NOT executed.",
                    capitalize_first(&label)
                ),
                instead: String::new(),
                reason: format!("{label} asks for approval of every change"),
            });
        }
        let round = self.round;
        let (now, reason) = if self.mode == TargetRemediationMode::Automatic {
            (
                format!("changed to Automatic during this run, and Automatic asks for approval of every change after a signal's first round (this is round {round})"),
                "changed to Automatic during the round, which asks for approval after a signal's first round",
            )
        } else {
            (
                "changed to ask for approval during this run".to_string(),
                "changed to ask for approval during the round",
            )
        };
        Some(NeedsAPerson {
            why: format!("The AI remediation mode of {label} was {now}, so no change runs on it unattended any more. The command was NOT executed."),
            instead: format!("Do NOT try other changes on this {noun}."),
            reason: format!("the AI remediation mode of {label} was {reason}"),
        })
    }
}

impl NeedsAPerson {
    /// Why the kubectl change `command` does not run on its own on `place`, whose agent
    /// `may_change_nodes` or not (`describeNeedsAHuman`).
    pub(super) fn for_kubectl(
        place: &Place,
        set_up: &SetUp<'_>,
        command: &str,
        may_change_nodes: bool,
    ) -> Self {
        if let Some(asks) = set_up.asks(place) {
            return asks;
        }
        let policy = ou_kubectl_policy::evaluate_command(command);
        let why = ou_kubectl_policy::refusal_unattended(
            command,
            set_up.allowlist,
            set_up.bypasses_approval(),
        );
        let why = why.unwrap_or_else(|| format!("Requires human approval: {}.", policy.reason));
        let why = format!("{why} The command was NOT executed.");
        if let Some(namespace) = &policy.protected_namespace {
            return Self {
                why,
                instead: format!(
                    "Do NOT try another change in {namespace}; it would need a human just the same."
                ),
                reason: format!("it changes the protected namespace {namespace}, where every change needs a human, in every mode"),
            };
        }
        if policy.requires_human {
            let change = match policy.verb.split(' ').next().unwrap_or_default() {
                "patch" => "a patch of a Node".to_string(),
                verb => format!("a node {verb}"),
            };
            return Self {
                why,
                instead: "Do NOT hunt for a worse substitute (a node drain, a node taint and a patch of a Node all need a human just the same); cordon one node (a safe change) only when that alone is genuinely the right fix.".to_string(),
                reason: format!("{change} always needs a human, in every mode"),
            };
        }
        let label = place.label();
        Self {
            why,
            instead: in_place_of_a_riskier_change(&kubectl_safe_changes(may_change_nodes)),
            reason: format!("it is a riskier change, and {label} runs only safe changes on its own unless its kubectl allowlist names the exact command"),
        }
    }

    /// Why the change `command` of a resource of `kind` does not run on its own on `place`
    /// (`describeResourceNeedsAHuman`).
    pub(super) fn for_resource(
        place: &Place,
        set_up: &SetUp<'_>,
        kind: AiResourceType,
        command: &str,
    ) -> Self {
        if let Some(asks) = set_up.asks(place) {
            return asks;
        }
        let verdict = evaluate_resource_auto_execution(
            kind.to_policy_type(),
            command,
            set_up.allowlist,
            set_up.bypasses_approval(),
        );
        let label = place.label();
        let why = format!("{} The command was NOT executed.", verdict.reason);
        if verdict.requires_human {
            return Self {
                why,
                instead: "Do NOT hunt for a worse substitute that would need a human just the same.".to_string(),
                reason: format!("the command policy of {label} says that this change always needs a human, in every mode"),
            };
        }
        Self {
            why,
            instead: in_place_of_a_riskier_change(RESOURCE_SAFE_CHANGES),
            reason: format!("it is a riskier change, and {label} runs only safe changes on its own unless its command allowlist names the exact command"),
        }
    }

    /// Why the shell command `command` does not run on its own under its rule's `allowlist`.
    pub(super) fn for_shell(command: &str, allowlist: &[String]) -> Self {
        let policy = evaluate_bash_command(command, allowlist);
        Self {
            why: format!("{} The command was NOT executed.", policy.reason),
            instead:
                "Do NOT hunt for a worse substitute only because the rule's allowlist names it."
                    .to_string(),
            reason: "the rule's command allowlist does not let it run without a human".to_string(),
        }
    }

    /// What declares the object that the change is of puts it back.
    pub(super) fn put_back(git_ops: &CommandGitOps) -> Self {
        let owner = git_ops.describe();
        let object = format!("{}/{}", git_ops.object_kind, git_ops.object_name);
        Self {
            why: format!("{} So it was NOT executed: a change {owner} puts back never runs on its own, in any mode \u{2014} Bypass approval and the cluster's allowlist included.", git_ops.summary),
            instead: format!("Do NOT look for another kubectl change of what git declares for {object}: it would be put back just the same. A change git does not declare (a rollout restart, deleting one failing pod) still runs as usual."),
            reason: format!("{owner} declares {object} and puts this change back, so it only helps until the same change is made where {object} is declared"),
        }
    }

    /// The project asks two people to approve a riskier change.
    pub(super) fn two_people() -> Self {
        Self {
            why: "This is a riskier change, and this project asks two people to approve one, so it never runs unattended \u{2014} Bypass approval and the allowlist included. The command was NOT executed.".to_string(),
            instead: "Do NOT hunt for a worse safe substitute; use a safe change only when it is genuinely the right fix.".to_string(),
            reason: "it is a riskier change, and this project asks two people to approve one"
                .to_string(),
        }
    }

    /// The hour's fixes that nobody approved are used up on `place`: `made` of them.
    pub(super) fn limit_reached(place: &Place, made: u64) -> Self {
        let label = place.label();
        let most = MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR;
        Self {
            why: format!("The hourly limit on unattended AI fixes for {label} is reached: it had {made} in the last hour, and the limit is {most}. The command was NOT executed."),
            instead: String::new(),
            reason: format!("{label} had {made} AI fixes in the last hour that nobody approved, and the limit is {most}"),
        }
    }

    /// It cannot be told how many fixes that nobody approved `place` had in the last hour.
    pub(super) fn limit_unknown(place: &Place) -> Self {
        let label = place.label();
        Self {
            why: format!("The hourly limit on unattended AI fixes for {label} could not be checked, so the command was NOT executed."),
            instead: String::new(),
            reason: format!("the hourly limit on unattended AI fixes for {label} could not be checked"),
        }
    }

    /// Another round works on `place`, which `hold` describes.
    pub(super) fn held_by(place: &Place, hold: &str) -> Self {
        let (label, noun) = (place.label(), place.noun());
        Self {
            why: format!(
                "{} is currently held by {hold}, so this run may not change it too: two unattended fixes on one {noun} verify and roll back on top of each other. The command was NOT executed.",
                capitalize_first(&label)
            ),
            instead: format!("Do NOT try other changes on this {noun}."),
            reason: format!("{label} is held by {hold}"),
        }
    }

    /// It cannot be told whether another round works on `place`.
    pub(super) fn hold_unknown(place: &Place) -> Self {
        let (label, noun) = (place.label(), place.noun());
        Self {
            why: format!("Whether another OneUptime AI round works on {label} could not be checked, so the command was NOT executed."),
            instead: format!("Do NOT try other changes on this {noun}."),
            reason: format!("whether another OneUptime AI round works on {label} could not be checked"),
        }
    }
}

/// What the model does once a riskier change is left to a person, `safe` being what is safe.
fn in_place_of_a_riskier_change(safe: &str) -> String {
    format!("Do NOT hunt for a worse safe substitute; use a safe change ({safe}) only when it is genuinely the right fix.")
}

impl RemediationCommandToolkit {
    /// Leaves `cmd` to a person: what the model is told of it.
    pub(super) async fn leave_to_a_person(
        &self,
        cmd: PlanCommand,
        needs: NeedsAPerson,
    ) -> RunToolOutcome {
        let NeedsAPerson {
            why,
            instead,
            reason,
        } = needs;
        // Approved or not, what declares the object puts the change back.
        let put_back = cmd
            .git_ops
            .as_ref()
            .filter(|git_ops| git_ops.puts_back && !why.contains(&git_ops.summary))
            .map(|git_ops| format!("Note: {}", git_ops.summary))
            .unwrap_or_default();
        let where_it_goes = self.record_needing_approval(cmd, reason).await;
        let told = [why.as_str(), where_it_goes, &instead, &put_back];
        let told: Vec<&str> = told.into_iter().filter(|text| !text.is_empty()).collect();
        RunToolOutcome {
            success: false,
            text: told.join(" "),
            error_message: Some(why),
            row_count: 0,
            citation_label: None,
        }
    }

    /// `outcome` of a change that ran, or may have, with what that means for those the round left
    /// to a person before it.
    pub(super) async fn beside_held_changes(&self, mut outcome: RunToolOutcome) -> RunToolOutcome {
        let state = self.state.lock().await;
        if !state.commands_needing_approval.is_empty() {
            outcome.text.push_str(NOT_PROPOSED_ANY_MORE);
        }
        outcome
    }

    /// Keeps a change that needs a person, for `reason`: the same one once, and as many as a plan
    /// holds. Where it goes from here, for the model to be told.
    pub(super) async fn record_needing_approval(
        &self,
        mut cmd: PlanCommand,
        reason: String,
    ) -> &'static str {
        let mut state = self.state.lock().await;
        let is_kept = state
            .commands_needing_approval
            .iter()
            .any(|held| is_same_change(&held.command, &cmd));
        if !is_kept {
            if state.commands_needing_approval.len() >= MAX_PLAN_COMMANDS {
                return NOT_KEPT;
            }
            let place = state.commands_needing_approval.len() + 1;
            cmd.sequence = i64::try_from(place).unwrap_or(1);
            cmd.was_auto_executed = false;
            cmd.policy_verdict = PolicyVerdict::RequiresApproval;
            state.commands_needing_approval.push(HeldChange {
                command: cmd,
                reason,
            });
        }
        if !state.has_made_a_change() {
            PROPOSED_WHEN_NOTHING_RUNS
        } else if self.config.suggestion.can_be_followed_up() {
            READ_BY_THE_NEXT_ROUND
        } else {
            LEFT_IN_THE_TEXT
        }
    }
}

#[cfg(test)]
#[path = "held_changes_tests.rs"]
mod tests;
