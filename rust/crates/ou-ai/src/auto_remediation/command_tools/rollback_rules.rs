//! What the rollback of a command has to pass, and the undo OneUptime writes for a cloud change.
//!
//! A rollback runs with nobody watching: the verification runs it when a fix did not help, long
//! after anybody looked at the plan. So no plan is proposed with a rollback that is not made to
//! run that way, and a change whose rollback may not run without asking does not run without
//! asking either, however harmless the change itself is.

use ou_kubectl_policy::kubectl_policy::KubectlCommandTier;
use ou_kubectl_policy::kubectl_write_scope::{
    get_refusal as get_kubectl_write_scope_refusal, KubectlWriteScopeInput,
};
use ou_resource_policy::{
    evaluate_command as evaluate_resource_command,
    evaluate_for_auto_execution as evaluate_resource_auto_execution, get_write_scope_refusal,
    AutoExecutionVerdict, ResourceCommandTier,
};
use uuid::Uuid;

use super::{derive_cloud_undo_command, ClusterTarget, RemediationCommandToolkit, ResourceTarget};
use crate::auto_remediation::command_access::without_closing_full_stop;
use crate::auto_remediation::command_plan::{CommandStepType, PlanCommand};
use crate::auto_remediation::command_policy::{
    evaluate_bash_command, get_auto_execution_disqualifier, get_deny_reason, is_riskier_change_now,
    BashPolicyVerdict,
};
use crate::auto_remediation::mcp_fix_runner::asks_two_people_to_approve;
use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::target_access::{
    KubernetesAgentPosture, ResourceAiAgentPosture, TargetRemediationMode,
};

/// What the model is told of `rollbackCommand` where it changes Runners and clusters.
pub(super) const ROLLBACK_ON_RUNNERS_AND_CLUSTERS: &str = "Optional undo command, run unattended if verification later fails. Must pass the same policy. For Kubectl it must be a safe change on ONE named object (unless the cluster bypasses approvals), e.g. kubectl rollout undo deployment/<name> -n <namespace> — which also undoes a set image/env/resources or a patch of the pod template — or kubectl scale deployment/<name> --replicas=<previous count> -n <namespace>.";
/// What it is told of it where it changes an infrastructure resource.
pub(super) const ROLLBACK_ON_A_RESOURCE: &str = "Optional undo command for the same resource, run unattended if verification later fails. Must pass the same policy, and — unless the resource bypasses approvals — be a safe change on ONE named object, e.g. docker start <container> after docker stop <container>, or systemctl start <unit> after systemctl stop <unit>.";
/// What it is told of a riskier rollback where two people have to approve a riskier change.
pub(super) const RISKIER_ROLLBACK_NEEDS_TWO_PEOPLE: &str = "The rollbackCommand is a riskier change, and this project asks two people to approve one, so it cannot run unattended. Nothing was executed. Provide a safe rollback on ONE named object, or omit it.";

/// Why `undo` can be the rollback of no command on a Runner; none when it can. A person may
/// approve a command of several parts, but nobody reads its rollback when that runs.
pub(super) fn refuse_shell_rollback(undo: &str) -> Option<String> {
    if let Some((_, reason)) = get_deny_reason(undo) {
        return Some(format!(
            "The rollbackCommand is denied by the remediation command policy: {}. Provide a safe rollback or omit it.",
            without_closing_full_stop(reason)
        ));
    }
    let (_, reason) = get_auto_execution_disqualifier(undo)?;
    Some(format!(
        "The rollbackCommand must be a single simple command because it runs unattended if verification fails — {}. Simplify it or omit it.",
        without_closing_full_stop(reason)
    ))
}

/// Why `undo` can be the rollback of no command on `cluster`; none when it can.
pub(super) fn refuse_kubectl_rollback(cluster: &ClusterTarget, undo: &str) -> Option<String> {
    let judged = ou_kubectl_policy::evaluate_command(undo);
    let reason = without_closing_full_stop(&judged.reason);
    if judged.tier == KubectlCommandTier::Denied {
        return Some(format!(
            "The rollbackCommand is denied by the kubectl command policy: {reason}. Provide a safe rollback or omit it."
        ));
    }
    if judged.tier == KubectlCommandTier::RiskyWrite
        && cluster.mode != TargetRemediationMode::BypassApproval
    {
        return Some(format!(
            "The rollbackCommand \"{}\" is a risky change ({reason}) and rollbacks run unattended. Use a safe undo for ONE named object instead — kubectl rollout undo deployment/<name> -n <namespace> undoes a set image/env/resources or a patch of the pod template; kubectl scale back undoes a scale — or omit it.",
            judged.display_command
        ));
    }
    kubectl_rollback_out_of_scope(cluster.posture.as_ref(), undo)
}

/// Why `undo` can be the rollback of no command on `resource`; none when it can.
pub(super) fn refuse_resource_rollback(resource: &ResourceTarget, undo: &str) -> Option<String> {
    let kind = resource.resource_type;
    let judged = evaluate_resource_command(kind.to_policy_type(), undo);
    let reason = without_closing_full_stop(&judged.reason);
    if judged.tier == ResourceCommandTier::Denied {
        return Some(format!(
            "The rollbackCommand is denied by the {} command policy: {reason}. Provide a safe rollback or omit it.",
            kind.noun()
        ));
    }
    if judged.requires_human {
        return Some(format!(
            "The rollbackCommand \"{}\" always needs a human ({reason}), and rollbacks run unattended. Use a safe undo for ONE named object instead, or omit it.",
            judged.display_command
        ));
    }
    if judged.tier == ResourceCommandTier::RiskyWrite
        && resource.mode != TargetRemediationMode::BypassApproval
    {
        return Some(format!(
            "The rollbackCommand \"{}\" is a risky change ({reason}) and rollbacks run unattended. Use a safe undo for ONE named object instead (for example the start that undoes a stop), or omit it.",
            judged.display_command
        ));
    }
    resource_rollback_out_of_scope(kind, resource.posture.as_ref(), undo)
}

/// Why a cluster's agent, which reports `posture`, would refuse the rollback `undo`.
pub(super) fn kubectl_rollback_out_of_scope(
    posture: Option<&KubernetesAgentPosture>,
    undo: &str,
) -> Option<String> {
    let posture = posture?;
    let refusal = get_kubectl_write_scope_refusal(&KubectlWriteScopeInput {
        command: &ou_kubectl_policy::evaluate_command(undo),
        write_namespaces: &posture.write_namespaces,
        pod_namespace: posture.pod_namespace.as_deref(),
        allow_node_operations: posture.allow_node_operations,
        uses_credential: false,
    })?;
    Some(refused_when_it_runs(&refusal.reason, "the Runner"))
}

/// Why the agent of a resource of `kind`, which reports `posture`, would refuse the rollback
/// `undo`.
pub(super) fn resource_rollback_out_of_scope(
    kind: AiResourceType,
    posture: Option<&ResourceAiAgentPosture>,
    undo: &str,
) -> Option<String> {
    let refusal = out_of_write_scope(kind, posture, undo)?;
    Some(refused_when_it_runs(&refusal, "the agent"))
}

fn out_of_write_scope(
    kind: AiResourceType,
    posture: Option<&ResourceAiAgentPosture>,
    command: &str,
) -> Option<String> {
    let posture = posture?;
    let kind = kind.to_policy_type();
    get_write_scope_refusal(
        &evaluate_resource_command(kind, command),
        posture.allow_writes,
        &posture.write_targets,
        &posture.protected_targets,
        kind,
    )
}

fn refused_when_it_runs(why: &str, who: &str) -> String {
    format!(
        "The rollbackCommand would be refused when it has to run: {}. The command was neither run nor recorded — give a rollback {who} may run, or omit it.",
        without_closing_full_stop(why)
    )
}

/// Whether the rollback of `command` is a riskier change, as the policy tiers it now.
pub(super) fn has_riskier_rollback(command: &PlanCommand) -> bool {
    command
        .rollback_command
        .as_deref()
        .is_some_and(|undo| is_riskier_undo(command, undo))
}

/// Whether `undo` is a riskier change where `command` goes. The tiers kept with the command are
/// the command's own; a command on a Runner has none.
fn is_riskier_undo(command: &PlanCommand, undo: &str) -> bool {
    command.step_type != CommandStepType::Bash
        && is_riskier_change_now(&PlanCommand {
            command: undo.to_string(),
            kubectl_tier: None,
            resource_command_tier: None,
            ..command.clone()
        })
}

/// The undo of the cloud change `command`, which ran and printed `output`: the change back to the
/// value its agent says it replaced, where that may run with nobody asked on an account in `mode`
/// whose agent reports `posture` (`applyCloudUndo`). Never one that always needs a person, and a
/// riskier one only where the account bypasses approvals. With none, nothing is rolled back, and
/// what the change printed says how to undo it.
pub(in crate::auto_remediation) fn undo_of_cloud_change(
    command: &PlanCommand,
    output: &str,
    mode: TargetRemediationMode,
    posture: Option<&ResourceAiAgentPosture>,
) -> Option<String> {
    let kind = command.resource_type.filter(|kind| kind.is_cloud())?;
    let undo = derive_cloud_undo_command(Some(kind), &command.command, output)?;
    let judged = evaluate_resource_command(kind.to_policy_type(), &undo);
    let may_run = match judged.tier {
        ResourceCommandTier::SafeWrite => true,
        ResourceCommandTier::RiskyWrite => mode == TargetRemediationMode::BypassApproval,
        ResourceCommandTier::Read | ResourceCommandTier::Denied => false,
    };
    (may_run && !judged.requires_human && out_of_write_scope(kind, posture, &undo).is_none())
        .then_some(undo)
}

impl RemediationCommandToolkit {
    /// Why `command`, which may run without asking, is not run: its rollback would have to run
    /// without asking too, and may not where it goes, as that is set up now. None when it may, or
    /// there is none.
    pub(super) async fn refuse_unattended_rollback(&self, command: &PlanCommand) -> Option<String> {
        let undo = command.rollback_command.as_deref()?;
        let (reason, instead) = match command.step_type {
            CommandStepType::Bash | CommandStepType::Ssh => {
                let judged = evaluate_bash_command(undo, &self.config.bash_allowlist);
                if judged.verdict == BashPolicyVerdict::AutoApproved {
                    return None;
                }
                (
                    judged.reason,
                    "Provide a rollbackCommand that matches the allowlist and is a single simple command, or omit it.",
                )
            }
            CommandStepType::Kubectl => {
                let Some(cluster) = self.cluster_of(command).await else {
                    return Some(
                        "The cluster is no longer a valid target. Use list_command_targets."
                            .to_string(),
                    );
                };
                let bypasses = cluster.mode == TargetRemediationMode::BypassApproval;
                (
                    ou_kubectl_policy::refusal_unattended(undo, &cluster.allowlist, bypasses)?,
                    "Provide a safe kubectl rollback (e.g. kubectl rollout undo deployment/<name> -n <namespace>, kubectl scale back) or omit it.",
                )
            }
            CommandStepType::ResourceCommand => {
                let Some(resource) = self.resource_of(command).await else {
                    return Some(
                        "The resource is no longer a valid target. Use list_command_targets."
                            .to_string(),
                    );
                };
                let judged = evaluate_resource_auto_execution(
                    resource.resource_type.to_policy_type(),
                    undo,
                    &resource.allowlist,
                    resource.mode == TargetRemediationMode::BypassApproval,
                );
                if judged.verdict == AutoExecutionVerdict::AutoApproved {
                    return None;
                }
                (
                    judged.reason,
                    "Provide a safe rollback on ONE named object (for example the start that undoes a stop), or omit it.",
                )
            }
        };
        Some(format!(
            "The rollbackCommand does not qualify for automatic execution: {}. Nothing was executed. {instead}",
            without_closing_full_stop(&reason)
        ))
    }

    /// The undo to keep with the cloud change `command`, which ran without asking and printed
    /// `output`. It would run without asking too: where the project asks two people to approve a
    /// riskier fix, a riskier undo is none.
    pub(super) async fn undo_of_change_made(
        &self,
        command: &PlanCommand,
        output: &str,
    ) -> Option<String> {
        let account = self.resource_of(command).await?;
        let undo = undo_of_cloud_change(command, output, account.mode, account.posture.as_ref())?;
        let needs_two_people = is_riskier_undo(command, &undo)
            && asks_two_people_to_approve(&self.config.pool, self.config.suggestion.project_id)
                .await;
        (!needs_two_people).then_some(undo)
    }

    /// The cluster `command` goes to, as this round last read it.
    async fn cluster_of(&self, command: &PlanCommand) -> Option<ClusterTarget> {
        let id = Uuid::parse_str(command.kubernetes_cluster_id.as_deref()?).ok()?;
        self.state.lock().await.clusters.get(&id).cloned()
    }

    /// The resource `command` goes to, as this round last read it.
    async fn resource_of(&self, command: &PlanCommand) -> Option<ResourceTarget> {
        let id = Uuid::parse_str(command.resource_id.as_deref()?).ok()?;
        let key = (command.resource_type?, id);
        self.state.lock().await.resources.get(&key).cloned()
    }
}

#[cfg(test)]
#[path = "rollback_rules_tests.rs"]
mod tests;
