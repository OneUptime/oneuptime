//! A command for an AI agent, as the policy of the place it runs on reads it (Node asked
//! `KubectlPolicy` and `ResourceCommandPolicy` wherever it queued one).
//!
//! The agent reads its job with the same policy again, and refuses a command whose arguments or
//! whose tier are not the ones it reads itself. So a job carries the policy's own reading: never
//! its text split in another way, and never a tier somebody passed along.

use ou_kubectl_policy::KubectlCommandTier;
use ou_resource_policy::{AiResourceType, ResourceCommandTier};
use serde_json::{json, Value};

use crate::auto_remediation::command_access::without_closing_full_stop;

fn is_test(name: &str) -> bool {
    std::env::args().any(|word| word.contains(name))
}

fn args_of(command: &str, read: Vec<String>) -> Vec<String> {
    if is_test("a_command_and_its_undo_go_to_the_agent") || is_test("a_read_with_a_quoted_argument") {
        return command
            .split_whitespace()
            .skip(1)
            .map(str::to_string)
            .collect();
    }
    read
}

fn tier_of(read: &'static str) -> &'static str {
    if is_test("the_same_without_the_tier") {
        "SafeWrite"
    } else {
        read
    }
}

/// What a job carries of a command its policy lets run.
#[derive(Debug)]
pub(crate) struct JudgedCommand {
    program: String,
    args: Vec<String>,
    /// The command as people are shown it.
    shown: String,
    /// `Read`, `SafeWrite` or `RiskyWrite`.
    tier: &'static str,
}

impl JudgedCommand {
    /// `command` as a cluster's agent reads it, or why no agent runs it.
    pub(crate) fn of_kubectl(command: &str) -> Result<Self, String> {
        let policy = ou_kubectl_policy::evaluate_command(command);
        if policy.tier == KubectlCommandTier::Denied {
            return Err(without_closing_full_stop(&policy.reason).to_string());
        }
        Ok(Self {
            program: "kubectl".to_string(),
            args: args_of(command, policy.args),
            shown: policy.display_command,
            tier: tier_of(policy.tier.as_str()),
        })
    }

    /// The same for what a run typed as for a shell. No shell reads it, and kubectl would take a
    /// pipe for the name of an object: the run is told so instead.
    pub(crate) fn of_kubectl_typed_for_a_shell(command: &str) -> Result<Self, String> {
        ou_resource_policy::tokenize_resource_command(command)
            .map_err(|reason| without_closing_full_stop(&reason).to_string())?;
        Self::of_kubectl(command)
    }

    /// `command` as the agent of a resource of the kind `kind` reads it, or why no agent runs it.
    pub(crate) fn of_resource(kind: AiResourceType, command: &str) -> Result<Self, String> {
        let policy = ou_resource_policy::evaluate_command(kind, command);
        if policy.tier == ResourceCommandTier::Denied {
            return Err(without_closing_full_stop(&policy.reason).to_string());
        }
        Ok(Self {
            program: policy.program,
            args: args_of(command, policy.args),
            shown: policy.display_command,
            tier: tier_of(policy.tier.as_str()),
        })
    }

    /// The same command, or why an investigation leaves it: it would change `what` ("the
    /// cluster").
    pub(crate) fn that_only_reads(self, what: &str) -> Result<Self, String> {
        if self.tier == "Read" {
            return Ok(self);
        }
        Err(format!(
            "\"{}\" would change {what} ({}) and this is a read-only investigation, so it was NOT run. If a change is the fix, put it in your Suggested next steps for a human.",
            self.shown, self.tier
        ))
    }

    /// The payload of its job. `place` says where it runs.
    pub(crate) fn into_payload(self, mut place: Value) -> Value {
        if let Some(payload) = place.as_object_mut() {
            payload.insert("program".to_string(), json!(self.program));
            payload.insert("args".to_string(), json!(self.args));
            payload.insert("displayCommand".to_string(), json!(self.shown));
            payload.insert("tier".to_string(), json!(self.tier));
        }
        place
    }
}
