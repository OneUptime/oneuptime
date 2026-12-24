//! The commands an AI remediation run composed, as its fix keeps them
//! (`AutoRemediationSuggestion.commandPlan`, Node's
//! `Types/AutoRemediation/AiRemediationCommandPlan.ts`).
//!
//! Everything in a plan is data the run wrote, and is kept as it was proposed: approving one
//! runs exactly what it holds. Each command carries how its run went (`execution`), and how its
//! undo's did (`rollbackExecution`).
//!
//! A stored plan is read whole or not at all ([`CommandPlan::parse`]): one with a command this
//! server could not run safely is none, because what runs, verifies and undoes a fix acts on
//! what is read here. A malformed fact about a command (who declares its object, its dry run)
//! is left out, and the plan stays.

use ou_model_hooks::js;
use ou_resource_policy::openstack::OpenStackChangeReach;
use serde::Serialize;
use serde_json::{Map, Value};

use super::cluster_executor::KUBERNETES_AI_AGENT;
use super::git_ops::{CommandGitOps, GitOpsLastingFix, RevertWatch};
use super::resource_type::AiResourceType;

/// The most commands a plan holds.
pub const MAX_PLAN_COMMANDS: usize = 5;
/// The longest command, in UTF-16 units.
pub const MAX_COMMAND_LENGTH_CHARS: usize = 2000;
/// The least time a command is given.
pub const MIN_COMMAND_TIMEOUT_MS: i64 = 1_000;
/// The most.
pub const MAX_COMMAND_TIMEOUT_MS: i64 = 5 * 60 * 1_000;
/// The most a kubectl command is given: the agent of a cluster ends one that takes longer.
pub(super) const MAX_KUBECTL_TIMEOUT_MS: i64 = 2 * 60 * 1_000;
/// What one is given when its plan does not say.
pub const DEFAULT_COMMAND_TIMEOUT_MS: i64 = 60 * 1_000;
/// The most of the name of the code that declares a cloud resource.
const MAX_MANAGED_AS_CODE_CHARS: usize = 256;

stored_names! {
    /// Where a command runs.
    pub enum CommandStepType {
        /// A shell command on a Runner's own host.
        Bash = "Bash",
        /// A kubectl command, through the cluster's AI agent.
        Kubectl = "Kubectl",
        /// A resource's own command, through the resource's AI agent.
        ResourceCommand = "ResourceCommand",
        /// A command on another host, composed before runbook credentials were removed: such a
        /// plan still reads, and the command never runs.
        Ssh = "SSH",
    }
}

stored_names! {
    /// How far a command reaches, as the command policy told when the plan was composed. It is
    /// shown on the card; running the command asks the policy again.
    pub enum CommandTier {
        /// It changes nothing.
        Read = "Read",
        /// A reversible change of one named object.
        SafeWrite = "SafeWrite",
        /// A change that can alter what runs, or many things at once.
        RiskyWrite = "RiskyWrite",
        /// It never runs.
        Denied = "Denied",
    }
}

stored_names! {
    /// What the command policy said of a command when the plan was composed. A command it
    /// denied is never in a plan.
    pub enum PolicyVerdict {
        /// The rule's own allowlist names it.
        AutoApproved = "AutoApproved",
        /// A person has to approve it.
        RequiresApproval = "RequiresApproval",
    }
}

stored_names! {
    /// How the run of a command, or of its undo, stands.
    pub enum CommandRunStatus {
        /// Recorded, and handed to its agent or about to be.
        Pending = "Pending",
        /// Its agent is running it.
        Running = "Running",
        /// It ran and succeeded.
        Succeeded = "Succeeded",
        /// It failed, or never reached its agent.
        Failed = "Failed",
        /// It never ran: an earlier command failed, the fix was settled first, or - an undo - it
        /// was left for a person.
        Skipped = "Skipped",
    }
}

impl CommandRunStatus {
    /// Whether the run has ended: a Pending or Running one may still change.
    pub const fn is_settled(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Skipped)
    }
}

stored_names! {
    /// How the run of an approved plan stands. The commands a run made itself are in a plan that
    /// is Completed.
    pub enum PlanExecutionStatus {
        /// Approved, and not started.
        NotStarted = "NotStarted",
        /// Its commands are being run.
        Running = "Running",
        /// Every command succeeded.
        Completed = "Completed",
        /// A command failed, or the plan was interrupted.
        Failed = "Failed",
    }
}

stored_names! {
    /// How the undo of a plan that did not help stands.
    pub enum RollbackStatus {
        /// Nothing was undone yet.
        NotAttempted = "NotAttempted",
        /// Every undo ran.
        Completed = "Completed",
        /// An undo failed, or was left for a person.
        Failed = "Failed",
        /// No command that ran has an undo.
        NotApplicable = "NotApplicable",
    }
}

/// One run of a command, or of its undo (`AiRemediationCommandExecutionState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandRun {
    /// How it stands.
    pub status: CommandRunStatus,
    /// The job it was handed to its agent as.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runner_job_id: Option<String>,
    /// What it printed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// What it exited with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    /// Why it failed, or did not run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// When it started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// When it ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
}

impl CommandRun {
    /// A run in `status`, with nothing known of it yet.
    pub fn new(status: CommandRunStatus) -> Self {
        Self {
            status,
            runner_job_id: None,
            output: None,
            exit_code: None,
            error_message: None,
            started_at: None,
            completed_at: None,
        }
    }

    /// The run `value` holds (`parseExecutionState`).
    fn parse(value: Option<&Value>) -> Option<Self> {
        let run = value?.as_object()?;
        Some(Self {
            status: string(run, "status")
                .and_then(|status| CommandRunStatus::from_value(&status))?,
            runner_job_id: string(run, "runnerJobId"),
            output: string(run, "output"),
            exit_code: run.get("exitCode").and_then(whole_number),
            error_message: string(run, "errorMessage"),
            started_at: string(run, "startedAt"),
            completed_at: string(run, "completedAt"),
        })
    }
}

/// One command of a plan (`AiRemediationCommand`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanCommand {
    /// Its place: commands run in this order, from 1.
    pub sequence: i64,
    /// Where it runs.
    pub step_type: CommandStepType,
    /// What runs it: the Runner, the cluster's AI agent or the resource's.
    pub runner_id: String,
    /// What that was called when the plan was composed.
    pub runner_name_snapshot: String,
    /// The cluster a kubectl command is for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kubernetes_cluster_id: Option<String>,
    /// Its name then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kubernetes_cluster_name_snapshot: Option<String>,
    /// How far a kubectl command reaches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kubectl_tier: Option<CommandTier>,
    /// The kind of resource a resource's command is for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_type: Option<AiResourceType>,
    /// The resource.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    /// Its name then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_name_snapshot: Option<String>,
    /// How far a resource's command reaches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_command_tier: Option<CommandTier>,
    /// The code that declares the cloud resource the command changes, when its tags name it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub managed_as_code: Option<String>,
    /// The command.
    pub command: String,
    /// How long it may take.
    pub timeout_in_ms: i64,
    /// Why OneUptime AI wants to run it.
    pub rationale: String,
    /// What it expects of it.
    pub expected_effect: String,
    /// What undoes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rollback_command: Option<String>,
    /// What the command policy said of it.
    pub policy_verdict: PolicyVerdict,
    /// The recorded change it rolls back, when OneUptime built it from one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rolled_back_change_id: Option<String>,
    /// Whether the run that composed it ran it too.
    pub was_auto_executed: bool,
    /// Who declares the object a kubectl command changes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ops: Option<CommandGitOps>,
    /// What a kubectl command changed, once it ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revert_watch: Option<RevertWatch>,
    /// The pull request that keeps a kubectl change where its object is declared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_ops_lasting_fix: Option<GitOpsLastingFix>,
    /// What its agent said a dry run of it would do, as stored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<Value>,
    /// What a change of an OpenStack cloud touches, as its agent read it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reach: Option<OpenStackChangeReach>,
    /// How the same change went the last times it was made there, as stored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_record: Option<Value>,
    /// How its run went; none when it did not run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution: Option<CommandRun>,
    /// How its undo's went.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rollback_execution: Option<CommandRun>,
}

impl PlanCommand {
    /// Whether it was composed for the Runner in its cluster, not the Kubernetes AI agent there.
    pub(crate) fn is_for_the_clusters_runner(&self) -> bool {
        self.step_type == CommandStepType::Kubectl
            && self.runner_name_snapshot != KUBERNETES_AI_AGENT
    }

    /// The command `value` holds, the plan's `place`th, or none when the plan cannot be trusted
    /// with it.
    fn parse(value: &Value, place: i64) -> Option<Self> {
        let stored = value.as_object()?;
        let step_type =
            string(stored, "stepType").and_then(|name| CommandStepType::from_value(&name))?;
        let command = string(stored, "command").filter(|command| !is_blank(command))?;
        let runner_id = string(stored, "runnerId").filter(|id| !is_blank(id))?;
        if js::length(&command) > MAX_COMMAND_LENGTH_CHARS {
            return None;
        }
        let kubernetes_cluster_id = string(stored, "kubernetesClusterId");
        if step_type == CommandStepType::Kubectl
            && kubernetes_cluster_id.as_deref().is_none_or(is_blank)
        {
            return None;
        }
        let resource = match step_type {
            CommandStepType::ResourceCommand => Some(ResourceTarget::parse(stored)?),
            _ => None,
        };
        // A command the policy denied must never have been stored.
        let policy_verdict =
            string(stored, "policyVerdict").and_then(|name| PolicyVerdict::from_value(&name))?;
        let is_kubectl = step_type == CommandStepType::Kubectl;
        let kubectl_fact = |key: &str| stored.get(key).filter(|_| is_kubectl);
        let runner_name_snapshot = string(stored, "runnerNameSnapshot").unwrap_or_else(|| {
            resource.as_ref().map_or_else(
                || "Runner".to_string(),
                |resource| resource.kind.agent_display_name().to_string(),
            )
        });
        let (resource_type, resource) = match resource {
            Some(resource) => (Some(resource.kind), Some(resource)),
            None => (None, None),
        };
        Some(Self {
            sequence: stored
                .get("sequence")
                .and_then(whole_number)
                .unwrap_or(place),
            step_type,
            runner_id,
            runner_name_snapshot,
            kubernetes_cluster_id,
            kubernetes_cluster_name_snapshot: string(stored, "kubernetesClusterNameSnapshot"),
            kubectl_tier: string(stored, "kubectlTier")
                .and_then(|name| CommandTier::from_value(&name)),
            resource_type,
            resource_id: resource.as_ref().map(|resource| resource.id.clone()),
            resource_name_snapshot: resource
                .as_ref()
                .and_then(|resource| resource.name_snapshot.clone()),
            resource_command_tier: resource.as_ref().and_then(|resource| resource.tier),
            managed_as_code: resource.and_then(|resource| resource.managed_as_code),
            command,
            timeout_in_ms: timeout_of(stored.get("timeoutInMs")),
            rationale: string(stored, "rationale").unwrap_or_default(),
            expected_effect: string(stored, "expectedEffect").unwrap_or_default(),
            rollback_command: string(stored, "rollbackCommand").filter(|undo| !is_blank(undo)),
            policy_verdict,
            rolled_back_change_id: string(stored, "rolledBackChangeId").filter(|id| is_uuid(id)),
            was_auto_executed: stored.get("wasAutoExecuted") == Some(&Value::Bool(true)),
            git_ops: CommandGitOps::parse(kubectl_fact("gitOps")),
            revert_watch: RevertWatch::parse(kubectl_fact("revertWatch")),
            git_ops_lasting_fix: GitOpsLastingFix::parse(kubectl_fact("gitOpsLastingFix")),
            dry_run: object_fact(stored, "dryRun"),
            reach: stored
                .get("reach")
                .and_then(OpenStackChangeReach::parse_stored),
            track_record: object_fact(stored, "trackRecord"),
            execution: CommandRun::parse(stored.get("execution")),
            rollback_execution: CommandRun::parse(stored.get("rollbackExecution")),
        })
    }
}

/// The resource a resource's command is for (`parseResourceFields`).
struct ResourceTarget {
    kind: AiResourceType,
    id: String,
    name_snapshot: Option<String>,
    tier: Option<CommandTier>,
    managed_as_code: Option<String>,
}

impl ResourceTarget {
    /// The resource `stored` names, or none when it must not be trusted: no such kind, no id, a
    /// credential or a cluster on it, or a tier that never runs.
    fn parse(stored: &Map<String, Value>) -> Option<Self> {
        let kind =
            string(stored, "resourceType").and_then(|name| AiResourceType::from_value(&name))?;
        let id = string(stored, "resourceId").filter(|id| !is_blank(id))?;
        let holds_what_it_must_not = [
            "credentialId",
            "credentialNameSnapshot",
            "credential",
            "kubernetesClusterId",
        ]
        .into_iter()
        .any(|key| stored.get(key).is_some_and(|value| !value.is_null()));
        if holds_what_it_must_not {
            return None;
        }
        let tier = match stored.get("resourceCommandTier") {
            None | Some(Value::Null) => None,
            Some(Value::String(name)) if name.is_empty() => None,
            Some(Value::String(name)) => {
                Some(CommandTier::from_value(name).filter(|tier| *tier != CommandTier::Denied)?)
            }
            Some(_) => return None,
        };
        Some(Self {
            kind,
            id,
            name_snapshot: string(stored, "resourceNameSnapshot"),
            tier,
            managed_as_code: string(stored, "managedAsCode")
                .map(|code| js::slice(js::trim(&code), MAX_MANAGED_AS_CODE_CHARS).to_string())
                .filter(|code| !code.is_empty()),
        })
    }
}

/// A fix's commands, and how running and undoing them stands (`AiRemediationCommandPlan`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandPlan {
    /// The commands, in the order they run.
    pub commands: Vec<PlanCommand>,
    /// How running them stands.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_status: Option<PlanExecutionStatus>,
    /// When that started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_started_at: Option<String>,
    /// When it ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_completed_at: Option<String>,
    /// How undoing them stands.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rollback_status: Option<RollbackStatus>,
    /// The last sign of life of the undo, until it settles: one long silent was interrupted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rollback_heartbeat_at: Option<String>,
    /// How the services and SLOs of an incident with no monitor were before the fix, as stored.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telemetry_verification_baseline: Option<Value>,
}

impl CommandPlan {
    /// The plan `value` holds, or none when it is not one this server can act on
    /// (`AiRemediationCommandPlanUtil.parse`).
    pub fn parse(value: Option<&Value>) -> Option<Self> {
        let stored = value?.as_object()?;
        let commands = stored.get("commands")?.as_array()?;
        if commands.is_empty() || commands.len() > MAX_PLAN_COMMANDS {
            return None;
        }
        let mut commands = commands
            .iter()
            .zip(1..)
            .map(|(command, place)| PlanCommand::parse(command, place))
            .collect::<Option<Vec<PlanCommand>>>()?;
        // The order they run in must be plain.
        commands.sort_by_key(|command| command.sequence);
        Some(Self {
            commands,
            execution_status: string(stored, "executionStatus")
                .and_then(|name| PlanExecutionStatus::from_value(&name)),
            execution_started_at: string(stored, "executionStartedAt"),
            execution_completed_at: string(stored, "executionCompletedAt"),
            rollback_status: string(stored, "rollbackStatus")
                .and_then(|name| RollbackStatus::from_value(&name)),
            rollback_heartbeat_at: string(stored, "rollbackHeartbeatAt"),
            telemetry_verification_baseline: object_fact(stored, "telemetryVerificationBaseline"),
        })
    }

    /// The plan as it is stored (`AiRemediationCommandPlanUtil.toJSON`).
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// Whether the fix did not work and was rolled back (`isFixRolledBack`): its undo settled,
    /// whether every undo ran or one failed - or, not settled yet, is under way: the rollback arm
    /// beat, or an undo was recorded. A fix none of whose commands had an undo was not.
    pub fn is_fix_rolled_back(&self) -> bool {
        match self.rollback_status {
            Some(RollbackStatus::Completed | RollbackStatus::Failed) => true,
            Some(RollbackStatus::NotApplicable) => false,
            Some(RollbackStatus::NotAttempted) | None => {
                self.rollback_heartbeat_at
                    .as_deref()
                    .is_some_and(|at| !at.is_empty())
                    || self
                        .commands
                        .iter()
                        .any(|command| command.rollback_execution.is_some())
            }
        }
    }

    /// How many of its commands were started: each is recorded before it is sent, so one with a
    /// record may have changed something.
    pub fn started_commands(&self) -> usize {
        self.commands
            .iter()
            .filter(|command| command.execution.is_some())
            .count()
    }
}

/// How long a command is given (`timeoutInMs`), held between the least and the most.
fn timeout_of(value: Option<&Value>) -> i64 {
    value
        .and_then(Value::as_f64)
        .filter(|timeout| timeout.is_finite())
        .map_or(DEFAULT_COMMAND_TIMEOUT_MS, |timeout| {
            // Held to the bounds first: a number far outside them is no i64.
            let bounded = timeout
                .floor()
                .clamp(MIN_COMMAND_TIMEOUT_MS as f64, MAX_COMMAND_TIMEOUT_MS as f64);
            bounded as i64
        })
}

fn string(object: &Map<String, Value>, key: &str) -> Option<String> {
    object.get(key)?.as_str().map(str::to_string)
}

/// The object at `key`, as stored.
fn object_fact(object: &Map<String, Value>, key: &str) -> Option<Value> {
    object.get(key).filter(|value| value.is_object()).cloned()
}

/// A JSON number as a whole one.
fn whole_number(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_f64().map(|number| number as i64))
}

/// Whether `text.trim()` is empty.
fn is_blank(text: &str) -> bool {
    js::trim(text).is_empty()
}

/// Whether `text` is an id, five groups of hex digits joined by hyphens.
fn is_uuid(text: &str) -> bool {
    text.len() == 36 && uuid::Uuid::try_parse(text).is_ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const CLUSTER: &str = "5d1b1c64-5f1f-4d1a-9a52-0d1f3a7d9b11";

    fn kubectl(sequence: i64) -> Value {
        json!({
            "sequence": sequence,
            "stepType": "Kubectl",
            "runnerId": "8f0f2c55-3c22-4a5e-8f0e-6a5a1f2b3c4d",
            "runnerNameSnapshot": "Kubernetes AI agent",
            "kubernetesClusterId": CLUSTER,
            "kubernetesClusterNameSnapshot": "prod-eu",
            "kubectlTier": "SafeWrite",
            "command": "kubectl scale deployment/api --replicas=4 -n shop",
            "timeoutInMs": 60000,
            "rationale": "The API is out of capacity.",
            "expectedEffect": "Four replicas serve the traffic.",
            "rollbackCommand": "kubectl scale deployment/api --replicas=2 -n shop",
            "policyVerdict": "AutoApproved",
            "wasAutoExecuted": true
        })
    }

    fn with(mut command: Value, key: &str, value: Value) -> Value {
        command[key] = value;
        command
    }

    fn plan_of(command: Value) -> Option<CommandPlan> {
        CommandPlan::parse(Some(&json!({ "commands": [command] })))
    }

    /// A plan as Node wrote one after it ran, with everything a plan can hold.
    fn stored_plan() -> Value {
        let mut first = kubectl(1);
        first["gitOps"] = json!({
            "controller": "ArgoCD",
            "ownerKind": "Application",
            "ownerName": "shop",
            "ownerNamespace": "argocd",
            "evidence": "annotation argocd.argoproj.io/tracking-id",
            "repositoryHint": "acme/shop-deploy",
            "objectKind": "deployment",
            "objectName": "api",
            "objectNamespace": "shop",
            "putsBack": true,
            "reconcilesOnItsOwn": true,
            "summary": "Argo CD puts this back."
        });
        first["revertWatch"] = json!({
            "kind": "deployment",
            "name": "api",
            "namespace": "shop",
            "fields": [{ "path": "spec.replicas", "before": "2", "after": "4" }],
            "capturedAt": "2026-12-17T08:00:10.000Z",
            "lastCheckedAt": "2026-12-17T08:02:10.000Z",
            "putBackAt": "2026-12-17T08:02:10.000Z",
            "putBackFields": ["spec.replicas"]
        });
        first["gitOpsLastingFix"] = json!({
            "status": "proposed",
            "triggerReason": "temporary-mutation",
            "repositoryId": "c8b1c0de-0000-4000-8000-000000000001",
            "repositoryFullName": "acme/shop-deploy",
            "matchedPaths": ["apps/shop/api.yaml"],
            "triggeredAt": "2026-12-17T08:00:11.000Z",
            "redactedPrivateRecord": true
        });
        first["trackRecord"] = json!({ "times": 3, "worked": 2 });
        first["execution"] = json!({
            "status": "Succeeded",
            "runnerJobId": "0a0b0c0d-0000-4000-8000-00000000000a",
            "output": "deployment.apps/api scaled",
            "exitCode": 0,
            "startedAt": "2026-12-17T08:00:00.000Z",
            "completedAt": "2026-12-17T08:00:09.000Z"
        });
        first["rollbackExecution"] = json!({
            "status": "Skipped",
            "errorMessage": "Rollback not run: the cluster put it back."
        });
        json!({
            "commands": [first],
            "executionStatus": "Completed",
            "executionStartedAt": "2026-12-17T08:00:00.000Z",
            "executionCompletedAt": "2026-12-17T08:00:09.000Z",
            "rollbackStatus": "Failed",
            "rollbackHeartbeatAt": "2026-12-17T08:15:00.000Z",
            "telemetryVerificationBaseline": { "capturedAt": "2026-12-17T08:00:00.000Z" }
        })
    }

    #[test]
    fn a_plan_node_stored_is_written_back_as_it_was() {
        let stored = stored_plan();
        let plan = CommandPlan::parse(Some(&stored)).map(|plan| plan.to_json());
        assert_eq!(plan, Some(stored));
    }

    #[test]
    fn a_plan_with_a_command_that_cannot_be_trusted_is_none() {
        assert!(plan_of(kubectl(1)).is_some());
        let long = "x".repeat(MAX_COMMAND_LENGTH_CHARS + 1);
        for (key, value) in [
            ("stepType", json!("JavaScript")),
            ("stepType", Value::Null),
            ("command", json!("  ")),
            ("command", json!(long)),
            ("runnerId", json!("")),
            ("kubernetesClusterId", json!(" ")),
            // A denied command must never have been stored.
            ("policyVerdict", json!("Denied")),
        ] {
            assert!(
                plan_of(with(kubectl(1), key, value.clone())).is_none(),
                "{key} = {value}"
            );
        }
        assert!(CommandPlan::parse(None).is_none());
        assert!(CommandPlan::parse(Some(&json!({ "commands": [] }))).is_none());
        assert!(CommandPlan::parse(Some(&json!({ "commands": "none" }))).is_none());
        let many: Vec<Value> = (1..=6).map(kubectl).collect();
        assert!(CommandPlan::parse(Some(&json!({ "commands": many }))).is_none());
    }

    #[test]
    fn a_resources_command_names_its_resource_and_holds_no_credential() {
        let command = json!({
            "stepType": "ResourceCommand",
            "runnerId": "8f0f2c55-3c22-4a5e-8f0e-6a5a1f2b3c4d",
            "resourceType": "DockerHost",
            "resourceId": "c8b1c0de-0000-4000-8000-000000000002",
            "resourceNameSnapshot": "web-1",
            "resourceCommandTier": "SafeWrite",
            "managedAsCode": " Terraform ",
            "command": "docker restart api",
            "policyVerdict": "RequiresApproval"
        });
        let plan = plan_of(command.clone());
        let read = plan.as_ref().map(|plan| &plan.commands[0]);
        assert_eq!(
            read.map(|command| (
                command.resource_type,
                command.runner_name_snapshot.as_str(),
                command.managed_as_code.as_deref(),
                command.timeout_in_ms,
                command.sequence,
            )),
            Some((
                Some(AiResourceType::DockerHost),
                "Docker AI agent",
                Some("Terraform"),
                DEFAULT_COMMAND_TIMEOUT_MS,
                1
            ))
        );
        for (key, value) in [
            ("resourceType", json!("KubernetesCluster")),
            ("resourceId", json!("")),
            ("credentialId", json!("a-credential")),
            ("kubernetesClusterId", json!(CLUSTER)),
            ("resourceCommandTier", json!("Denied")),
            ("resourceCommandTier", json!(3)),
        ] {
            assert!(
                plan_of(with(command.clone(), key, value.clone())).is_none(),
                "{key} = {value}"
            );
        }
    }

    #[test]
    fn commands_are_in_their_order_and_held_to_the_bounds() {
        let plan = CommandPlan::parse(Some(&json!({
            "commands": [
                with(kubectl(2), "timeoutInMs", json!(1)),
                with(kubectl(1), "timeoutInMs", json!(9.0e15)),
                with(with(kubectl(3), "timeoutInMs", json!("soon")), "rollbackCommand", json!(" ")),
            ]
        })));
        let read: Vec<(i64, i64, bool)> = plan
            .iter()
            .flat_map(|plan| &plan.commands)
            .map(|command| {
                (
                    command.sequence,
                    command.timeout_in_ms,
                    command.rollback_command.is_some(),
                )
            })
            .collect();
        assert_eq!(
            read,
            [
                (1, MAX_COMMAND_TIMEOUT_MS, true),
                (2, MIN_COMMAND_TIMEOUT_MS, true),
                (3, DEFAULT_COMMAND_TIMEOUT_MS, false),
            ]
        );
    }

    #[test]
    fn a_malformed_fact_is_left_out_and_the_plan_stays() {
        let mut command = kubectl(1);
        command["gitOps"] = json!({ "controller": "Jenkins", "objectKind": "deployment" });
        command["revertWatch"] = json!({ "kind": "deployment", "name": "api", "fields": [] });
        command["gitOpsLastingFix"] = json!({ "status": "merged" });
        command["trackRecord"] = json!("good");
        command["execution"] = json!({ "status": "Sleeping" });
        let plan = plan_of(command);
        let read = plan.as_ref().map(|plan| &plan.commands[0]);
        assert!(read.is_some_and(|command| command.git_ops.is_none()
            && command.revert_watch.is_none()
            && command.git_ops_lasting_fix.is_none()
            && command.track_record.is_none()
            && command.execution.is_none()));
        assert_eq!(plan.map(|plan| plan.started_commands()), Some(0));
    }

    #[test]
    fn a_fix_was_rolled_back_once_its_undo_settled_or_started() {
        let rolled_back =
            |plan: Value| CommandPlan::parse(Some(&plan)).map(|plan| plan.is_fix_rolled_back());
        let undone = with(
            kubectl(1),
            "rollbackExecution",
            json!({ "status": "Running" }),
        );
        for (plan, is_rolled_back) in [
            (json!({ "commands": [kubectl(1)] }), false),
            (
                json!({ "commands": [kubectl(1)], "rollbackStatus": "NotAttempted" }),
                false,
            ),
            (
                json!({ "commands": [kubectl(1)], "rollbackStatus": "Completed" }),
                true,
            ),
            (
                json!({ "commands": [kubectl(1)], "rollbackStatus": "Failed" }),
                true,
            ),
            // Nothing had an undo: whatever else the plan says, nothing was rolled back.
            (
                json!({ "commands": [undone.clone()], "rollbackStatus": "NotApplicable", "rollbackHeartbeatAt": "2026-12-17T08:00:00.000Z" }),
                false,
            ),
            // Not settled yet, and under way.
            (
                json!({ "commands": [kubectl(1)], "rollbackHeartbeatAt": "2026-12-17T08:00:00.000Z" }),
                true,
            ),
            (
                json!({ "commands": [kubectl(1)], "rollbackHeartbeatAt": "" }),
                false,
            ),
            (
                json!({ "commands": [undone], "rollbackStatus": "NotAttempted" }),
                true,
            ),
            (
                json!({ "commands": [kubectl(1)], "rollbackStatus": "Undone" }),
                false,
            ),
        ] {
            assert_eq!(rolled_back(plan.clone()), Some(is_rolled_back), "{plan}");
        }
    }
}
