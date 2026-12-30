//! What a fix's commands are told and judged by beside the command policies themselves: which
//! changes are safe and which are riskier, in words, whether a command is a riskier one now
//! (Node's `RemediationCommandTools.isRiskierChangeNow`), and what the command allowlist of a rule
//! names. The policies are pure crates of their own, which the agents ask too: kubectl's is
//! `ou-kubectl-policy`, a resource's `ou-resource-policy`, a shell command's its `shell`.

use serde_json::{json, Value};

use super::command_plan::{CommandStepType, CommandTier, PlanCommand};

/// Which kubectl changes are safe: what an Automatic cluster runs without a human
/// (`KUBECTL_SAFE_CHANGES_SUMMARY`).
pub(crate) const KUBECTL_SAFE_CHANGES: &str = "rollout restart/undo/pause/resume of one workload, scale of one workload to a non-zero replica count, delete of one named pod, cordon/uncordon of one node, and label/annotate of one pod or workload with unreserved keys — each on exactly ONE named object (TYPE/NAME, e.g. deployment/web), never a selector, --all, several names or a bare kind";

/// Which kubectl changes a human approves whatever the cluster's mode; goes on after "a"
/// (`KUBECTL_ALWAYS_ASKS_SUMMARY`).
pub(crate) const KUBECTL_ALWAYS_ASKS: &str = "write in a protected namespace (kube-system, kube-public, kube-node-lease), a node drain, a node taint and a patch of a Node always need a human, in every mode — Bypass approval and the allowlist included";

/// Which kubectl changes a human approves unless the cluster's allowlist names them or it bypasses
/// approvals (`KUBECTL_RISKIER_CHANGES_SUMMARY`).
const KUBECTL_RISKIER_CHANGES: &str = "patch, set image/env/resources, drain, taint, scale to zero, deleting a workload or a job, create job --from=cronjob/<name>, and any change that touches several objects at once";

/// [`KUBECTL_SAFE_CHANGES`] on a cluster whose agent `may_change_nodes`; one that may not refuses
/// every change of a node, approved or not, so none is named (`getKubectlSafeChangesSummary`).
pub(super) fn kubectl_safe_changes(may_change_nodes: bool) -> String {
    if may_change_nodes {
        return KUBECTL_SAFE_CHANGES.to_string();
    }
    KUBECTL_SAFE_CHANGES.replace("cordon/uncordon of one node, ", "")
}

/// The riskier ones, as [`kubectl_safe_changes`] says the safe ones
/// (`getKubectlRiskierChangesSummary`).
pub(super) fn kubectl_riskier_changes(may_change_nodes: bool) -> String {
    if may_change_nodes {
        return KUBECTL_RISKIER_CHANGES.to_string();
    }
    KUBECTL_RISKIER_CHANGES.replace("drain, taint, ", "")
}

/// [`KUBECTL_ALWAYS_ASKS`], as [`kubectl_safe_changes`] says the safe ones
/// (`getKubectlAlwaysAsksSummary`).
pub(super) fn kubectl_always_asks(may_change_nodes: bool) -> String {
    if may_change_nodes {
        return KUBECTL_ALWAYS_ASKS.to_string();
    }
    let nodes = ", a node drain, a node taint and a patch of a Node always need a human";
    KUBECTL_ALWAYS_ASKS.replace(nodes, " always needs a human")
}

/// Which changes to a resource are safe (`RESOURCE_SAFE_CHANGES_SUMMARY`).
pub(crate) const RESOURCE_SAFE_CHANGES: &str = "a reversible change to exactly ONE named object — restart or start one container, a rolling restart of one service, start one VM, restart one unit, cancel one query — never several objects at once";

/// Which changes to a resource a human approves whatever its mode; goes on after "a"
/// (`RESOURCE_ALWAYS_ASKS_SUMMARY`).
pub(crate) const RESOURCE_ALWAYS_ASKS: &str = "change the resource's command policy marks as always needing a human (draining a Swarm node, migrating a VM, putting an ESXi host into maintenance, killing a process on a host, ...) always needs a human, in every mode — Bypass approval and the allowlist included";

/// The entries of a rule's command allowlist, `stored` as the rule holds it
/// (`CommandAllowlist.normalize`): a list, the JSON of one as a text, or one entry as it is.
/// Anything else names no command, so none runs on its own.
pub(crate) fn rule_allowlist(stored: Option<Value>) -> Vec<String> {
    let entries = match stored {
        Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or_else(|_| json!([text])),
        stored => stored.unwrap_or_default(),
    };
    entries
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(ou_config::js::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect()
}

/// Whether `command` is a riskier change (`isRiskierChangeNow`), used when the project sets
/// `requireTwoApprovalsForRiskierFixes` so riskier changes always ask for approval.
pub fn is_riskier_change_now(command: &PlanCommand) -> bool {
    match command.step_type {
        CommandStepType::Kubectl => {
            if command.kubectl_tier == Some(CommandTier::RiskyWrite) {
                return true;
            }
            let evaluated = ou_kubectl_policy::evaluate_command(&command.command);
            evaluated.tier == ou_kubectl_policy::KubectlCommandTier::RiskyWrite
        }
        CommandStepType::ResourceCommand => {
            if command.resource_command_tier == Some(CommandTier::RiskyWrite) {
                return true;
            }
            let Some(kind) = command.resource_type else {
                return true;
            };
            let evaluated =
                ou_resource_policy::evaluate_command(kind.to_policy_type(), &command.command);
            evaluated.tier == ou_resource_policy::ResourceCommandTier::RiskyWrite
        }
        // Any Bash command on a Runner can run arbitrary host commands; treat as riskier when
        // the project asks two people to approve riskier fixes.
        CommandStepType::Bash | CommandStepType::Ssh => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rules_allowlist_is_read_in_each_form_it_is_stored_in() {
        let read = |stored: Value| rule_allowlist(Some(stored));
        let both = ["systemctl restart *", "uptime"];
        assert_eq!(
            read(json!([" systemctl restart * ", "", 7, "uptime"])),
            both
        );
        // As the dashboard's field for JSON once saved it.
        assert_eq!(read(json!(r#"["systemctl restart *", "uptime"]"#)), both);
        // One entry that somebody wrote without brackets.
        assert_eq!(read(json!(" systemctl restart * ")), both[..1]);
        for nothing in [
            json!(null),
            json!({ "0": "uptime" }),
            json!("7"),
            json!(" "),
            json!([]),
        ] {
            assert_eq!(read(nothing.clone()), Vec::<String>::new(), "{nothing}");
        }
        assert_eq!(rule_allowlist(None), Vec::<String>::new());
    }

    #[test]
    fn is_riskier_change_now_covers_kubectl_resource_bash_and_ssh() {
        let mk = |step_type: CommandStepType, command: &str| PlanCommand {
            sequence: 1,
            step_type,
            runner_id: "r1".to_string(),
            runner_name_snapshot: "agent".to_string(),
            kubernetes_cluster_id: None,
            kubernetes_cluster_name_snapshot: None,
            kubectl_tier: None,
            resource_type: None,
            resource_id: None,
            resource_name_snapshot: None,
            resource_command_tier: None,
            managed_as_code: None,
            command: command.to_string(),
            timeout_in_ms: 5_000,
            rationale: "fix".to_string(),
            expected_effect: "ok".to_string(),
            rollback_command: None,
            policy_verdict: super::super::command_plan::PolicyVerdict::AutoApproved,
            rolled_back_change_id: None,
            was_auto_executed: false,
            git_ops: None,
            revert_watch: None,
            git_ops_lasting_fix: None,
            reach: None,
            dry_run: None,
            track_record: None,
            execution: None,
            rollback_execution: None,
        };
        let mut k_risky = mk(CommandStepType::Kubectl, "kubectl get pods");
        k_risky.kubectl_tier = Some(CommandTier::RiskyWrite);
        assert!(is_riskier_change_now(&k_risky));
        assert!(!is_riskier_change_now(&mk(
            CommandStepType::Kubectl,
            "kubectl rollout restart deployment/api -n prod"
        )));
        assert!(is_riskier_change_now(&mk(
            CommandStepType::Kubectl,
            "kubectl rollout restart deployment -l app=api -n prod"
        )));

        let mut r_risky = mk(CommandStepType::ResourceCommand, "docker restart web");
        r_risky.resource_command_tier = Some(CommandTier::RiskyWrite);
        assert!(is_riskier_change_now(&r_risky));
        // Missing resource_type fails closed as riskier
        assert!(is_riskier_change_now(&mk(
            CommandStepType::ResourceCommand,
            "docker restart web"
        )));
        let mut r_typed = mk(CommandStepType::ResourceCommand, "docker restart web");
        r_typed.resource_type = Some(super::super::resource_type::AiResourceType::DockerHost);
        let _ = is_riskier_change_now(&r_typed);

        assert!(is_riskier_change_now(&mk(CommandStepType::Bash, "echo ok")));
        assert!(is_riskier_change_now(&mk(CommandStepType::Ssh, "uptime")));
    }
}
