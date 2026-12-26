//! Why a job of a Runner or of an AI agent ran out of time, in the words that whoever waits for it
//! and the sweep over the jobs nobody waits for give it (`describeRunnerJobTimeout`).

use crate::resource_ai_access::AiResourceType;

/// Longest a global Runner runs a step (Node's `GLOBAL_RUNNER_MAX_EXECUTION_TIMEOUT_IN_MS`).
pub const GLOBAL_RUNNER_MAX_STEP_TIMEOUT_MS: u64 = 5 * 60 * 1_000;

/// How a job ran out of time (Node's `RunnerJobTimeoutKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerJobTimeoutKind {
    /// Nobody took it in time: nothing of it ran.
    Unclaimed,
    /// Whoever took it went quiet.
    LeaseExpired,
    /// Whoever took it did not answer in time.
    Overall,
}

/// A job that ran out of time, as far as its reason depends on what it was.
#[derive(Debug, Clone, Copy)]
pub struct TimedOutRunnerJob<'a> {
    /// `RunnerJob.origin`: `Runbook`, `AiRemediation` or `AiInvestigation`.
    pub origin: &'a str,
    /// `RunnerJob.stepType`.
    pub step_type: &'a str,
    /// Whether it waited for any global Runner, instead of one of the project's own.
    pub runs_on_global_runner: bool,
    /// Whether it was for the cluster's Kubernetes AI agent.
    pub is_for_kubernetes_ai_agent: bool,
    /// `RunnerJob.resourceType`: the kind of resource whose AI agent it was for.
    pub resource_type: Option<&'a str>,
    /// How long it waited to be taken.
    pub claim_timeout_ms: u64,
    /// How long it could run.
    pub execution_timeout_ms: u64,
}

impl TimedOutRunnerJob<'_> {
    /// Why the job timed out, in words that fit what it was (Node's `describeRunnerJobTimeout`):
    /// who did not answer, and whether nothing ran or nobody knows what did.
    pub fn describe(&self, kind: RunnerJobTimeoutKind) -> String {
        if self.runs_on_global_runner {
            return self.describe_on_a_global_runner(kind);
        }
        let is_ai_command = matches!(self.origin, "AiRemediation" | "AiInvestigation");
        match self.step_type {
            "McpProxy" => self.describe_mcp_request(kind),
            "ResourceCommand" if is_ai_command => self.describe_resource_command(kind),
            "Kubectl" if is_ai_command => self.describe_kubectl_command(kind),
            _ => match kind {
                RunnerJobTimeoutKind::Unclaimed => "No runbook agent picked up this step before the wait window expired. The agent may be offline — check that it is running and reachable, then try again.",
                RunnerJobTimeoutKind::LeaseExpired => "The runbook agent stopped responding while this step was running. The agent may have crashed or lost its network connection — check that it is still online, then try running the runbook again.",
                RunnerJobTimeoutKind::Overall => "This step ran longer than the allowed execution window. Increase the timeout on the step or make the script complete faster.",
            }
            .to_string(),
        }
    }

    fn describe_on_a_global_runner(&self, kind: RunnerJobTimeoutKind) -> String {
        match kind {
            RunnerJobTimeoutKind::Unclaimed => "No global Runner picked up this step before the wait window expired. The global Runners may be busy with other steps or offline. Run the runbook again, raise the step's claim timeout, or pick one of your own Runners for the step.".to_string(),
            RunnerJobTimeoutKind::LeaseExpired => "The global Runner running this step stopped responding. It may have restarted. Check what the step was doing before you run the runbook again, or pick one of your own Runners for the step.".to_string(),
            RunnerJobTimeoutKind::Overall => format!(
                "This step did not finish within its execution timeout ({}) on a global Runner, which runs a step for {} minutes at most. Make the script finish sooner, raise the step's timeout, or pick one of your own Runners for the step.",
                describe_seconds(self.execution_timeout_ms),
                GLOBAL_RUNNER_MAX_STEP_TIMEOUT_MS / 60_000
            ),
        }
    }

    fn describe_mcp_request(&self, kind: RunnerJobTimeoutKind) -> String {
        match kind {
            RunnerJobTimeoutKind::Unclaimed => format!(
                "The project's Runner did not pick up this MCP proxy request within {} — it may be offline, restarting or busy with other work.",
                describe_seconds(self.claim_timeout_ms)
            ),
            RunnerJobTimeoutKind::LeaseExpired => "The project's Runner stopped responding while proxying this MCP request — it may have restarted or lost its connection.".to_string(),
            RunnerJobTimeoutKind::Overall => format!(
                "The project's Runner did not report a result for this MCP proxy request within {}.",
                describe_seconds(self.execution_timeout_ms)
            ),
        }
    }

    fn describe_kubectl_command(&self, kind: RunnerJobTimeoutKind) -> String {
        let executor = if self.is_for_kubernetes_ai_agent {
            "The cluster's Kubernetes AI agent"
        } else {
            "The cluster's Runner"
        };
        let check_first = self.check_first("cluster");
        match kind {
            RunnerJobTimeoutKind::Unclaimed => format!(
                "{executor} did not pick up this kubectl command within {} — it may be offline, restarting or busy with other work. Nothing was run on the cluster.",
                describe_seconds(self.claim_timeout_ms)
            ),
            RunnerJobTimeoutKind::LeaseExpired => format!(
                "{executor} stopped responding while this kubectl command was running — it may have restarted or lost its connection. What the command did is unknown.{check_first}"
            ),
            RunnerJobTimeoutKind::Overall => format!(
                "{executor} did not report a result for this kubectl command in time — kubectl may have outlived its {} timeout. What the command did is unknown.{check_first}",
                describe_seconds(self.execution_timeout_ms)
            ),
        }
    }

    fn describe_resource_command(&self, kind: RunnerJobTimeoutKind) -> String {
        let resource = self.resource_type.and_then(AiResourceType::from_name);
        let agent = resource.map_or("resource's AI agent", AiResourceType::agent_name);
        let noun = resource.map_or("resource", AiResourceType::sentence_name);
        let check_first = self.check_first(noun);
        match kind {
            RunnerJobTimeoutKind::Unclaimed => format!(
                "The {agent} did not pick up the command in time (within {}) — it may be offline, restarting or busy with other work. Nothing was run on the {noun}.",
                describe_seconds(self.claim_timeout_ms)
            ),
            RunnerJobTimeoutKind::LeaseExpired => format!(
                "The {agent} stopped responding while this command was running — it may have restarted or lost its connection. What the command did is unknown.{check_first}"
            ),
            RunnerJobTimeoutKind::Overall => format!(
                "The {agent} did not report a result for this command in time — the command may have outlived its {} timeout. What the command did is unknown.{check_first}",
                describe_seconds(self.execution_timeout_ms)
            ),
        }
    }

    /// A change that may have been made must not read as "try again".
    fn check_first(&self, noun: &str) -> String {
        if self.origin == "AiRemediation" {
            format!(" Check the {noun} before running a change again.")
        } else {
            String::new()
        }
    }
}

/// `ms` in whole seconds, one at least (`describeSeconds`).
pub fn describe_seconds(ms: u64) -> String {
    format!("{}s", (ms.saturating_add(500) / 1_000).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: TimedOutRunnerJob<'_> = TimedOutRunnerJob {
        origin: "Runbook",
        step_type: "Bash",
        runs_on_global_runner: false,
        is_for_kubernetes_ai_agent: false,
        resource_type: None,
        claim_timeout_ms: 120_000,
        execution_timeout_ms: 30_400,
    };

    #[test]
    fn a_job_that_timed_out_says_who_did_not_answer_and_what_is_known_of_it() {
        let told = |job: TimedOutRunnerJob<'_>| {
            [
                RunnerJobTimeoutKind::Unclaimed,
                RunnerJobTimeoutKind::LeaseExpired,
                RunnerJobTimeoutKind::Overall,
            ]
            .map(|kind| job.describe(kind))
        };
        assert_eq!(
            told(STEP),
            [
                "No runbook agent picked up this step before the wait window expired. The agent may be offline — check that it is running and reachable, then try again.",
                "The runbook agent stopped responding while this step was running. The agent may have crashed or lost its network connection — check that it is still online, then try running the runbook again.",
                "This step ran longer than the allowed execution window. Increase the timeout on the step or make the script complete faster.",
            ]
        );
        assert_eq!(
            told(TimedOutRunnerJob {
                step_type: "JavaScript",
                runs_on_global_runner: true,
                ..STEP
            }),
            [
                "No global Runner picked up this step before the wait window expired. The global Runners may be busy with other steps or offline. Run the runbook again, raise the step's claim timeout, or pick one of your own Runners for the step.",
                "The global Runner running this step stopped responding. It may have restarted. Check what the step was doing before you run the runbook again, or pick one of your own Runners for the step.",
                "This step did not finish within its execution timeout (30s) on a global Runner, which runs a step for 5 minutes at most. Make the script finish sooner, raise the step's timeout, or pick one of your own Runners for the step.",
            ]
        );
        assert_eq!(
            told(TimedOutRunnerJob {
                step_type: "McpProxy",
                ..STEP
            }),
            [
                "The project's Runner did not pick up this MCP proxy request within 120s — it may be offline, restarting or busy with other work.",
                "The project's Runner stopped responding while proxying this MCP request — it may have restarted or lost its connection.",
                "The project's Runner did not report a result for this MCP proxy request within 30s.",
            ]
        );
        assert_eq!(
            told(TimedOutRunnerJob {
                origin: "AiInvestigation",
                step_type: "Kubectl",
                ..STEP
            }),
            [
                "The cluster's Runner did not pick up this kubectl command within 120s — it may be offline, restarting or busy with other work. Nothing was run on the cluster.",
                "The cluster's Runner stopped responding while this kubectl command was running — it may have restarted or lost its connection. What the command did is unknown.",
                "The cluster's Runner did not report a result for this kubectl command in time — kubectl may have outlived its 30s timeout. What the command did is unknown.",
            ]
        );
        assert_eq!(
            told(TimedOutRunnerJob {
                origin: "AiRemediation",
                step_type: "Kubectl",
                is_for_kubernetes_ai_agent: true,
                ..STEP
            })[1],
            "The cluster's Kubernetes AI agent stopped responding while this kubectl command was running — it may have restarted or lost its connection. What the command did is unknown. Check the cluster before running a change again."
        );
        assert_eq!(
            told(TimedOutRunnerJob {
                origin: "AiRemediation",
                step_type: "ResourceCommand",
                resource_type: Some("DatabaseServer"),
                ..STEP
            }),
            [
                "The Database AI agent did not pick up the command in time (within 120s) — it may be offline, restarting or busy with other work. Nothing was run on the database server.",
                "The Database AI agent stopped responding while this command was running — it may have restarted or lost its connection. What the command did is unknown. Check the database server before running a change again.",
                "The Database AI agent did not report a result for this command in time — the command may have outlived its 30s timeout. What the command did is unknown. Check the database server before running a change again.",
            ]
        );
        assert_eq!(
            told(TimedOutRunnerJob {
                origin: "AiInvestigation",
                step_type: "ResourceCommand",
                claim_timeout_ms: 300,
                ..STEP
            })[0],
            "The resource's AI agent did not pick up the command in time (within 1s) — it may be offline, restarting or busy with other work. Nothing was run on the resource."
        );
    }
}
