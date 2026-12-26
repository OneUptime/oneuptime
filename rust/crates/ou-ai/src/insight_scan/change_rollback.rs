//! Deterministic Kubernetes rollback proposals for deploy regressions
//! (Node's `Utils/AI/Remediation/ChangeRollback.ts`).
//!
//! When a deploy regression points at a recorded Kubernetes Deployment rollout,
//! this module builds `kubectl rollout undo deployment/<name> -n <namespace>`
//! directly from the recorded `ChangeEventV1` telemetry — never from LLM text —
//! checks that no later change touched the same Deployment, checks cluster
//! remediation readiness and write-scope posture, dedupes against waiting
//! proposals, and creates a human-approved `AutoRemediationSuggestion`
//! (`executionMode = 'Suggest'`, `policyVerdict = 'RequiresApproval'`,
//! `wasAutoExecuted = false`).

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_ch::{quote_clickhouse_string, ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_kubectl_policy::kubectl_write_scope::{
    get_refusal as get_write_scope_refusal, KubectlWriteScopeInput,
    KubectlWriteScopeNamespaceSource, KubectlWriteScopeRefusal, KubectlWriteScopeRefusalCode,
};
use ou_kubectl_policy::{evaluate_command, KubectlCommandTier};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::clickhouse_time;
use super::rum_ux::interactive_read_settings;
use crate::auto_remediation::command_plan::{
    CommandPlan, CommandStepType, CommandTier, PlanCommand, PlanExecutionStatus, PolicyVerdict,
};
use crate::auto_remediation::git_ops::CommandGitOps;
use crate::auto_remediation::git_ops_inspector;
use crate::auto_remediation::suggestion::{Suggestion, SuggestionType};
use crate::code_task::CodeTaskApiState;
use crate::governance::{quoted_untrusted_line, untrusted_line};
use crate::recent_changes::{ChangeFields, RecordedChange, CHANGE_GROUP_WINDOW_MINUTES};

/// The most later changes read to find one of the same Deployment (`MAX_LATER_CHANGES_READ`).
pub const MAX_LATER_CHANGES_READ: u64 = 500;

/// Timeout for a deterministic `kubectl rollout undo` step (`KUBECTL_ROLLBACK_TIMEOUT_MS`).
pub const KUBECTL_ROLLBACK_TIMEOUT_MS: i64 = 60_000;

/// Verification window (minutes) attached to a proposed deploy rollback.
const DEFAULT_ROLLBACK_VERIFICATION_WINDOW_MINUTES: i32 = 10;

/// Cap on open waiting proposals scanned for duplicate-rollback dedupe.
const OPEN_ROLLBACK_PROPOSALS_TO_READ: i64 = 50;

/// The longest text from a change a rollback's description quotes.
const MAX_QUOTED_TEXT_LENGTH: usize = 200;

/// Display name used when the executor is the Kubernetes AI agent.
pub const KUBERNETES_AI_AGENT_DISPLAY_NAME: &str = "Kubernetes AI agent";

/// Alive window for a Kubernetes AI agent or Runner (`KUBERNETES_AI_AGENT_ALIVE_WINDOW_IN_MINUTES`).
const AGENT_ALIVE_WINDOW_MINUTES: i64 = 5;

/// Validated Kubernetes Deployment rollback target (`KubernetesRollbackTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubernetesRollbackTarget {
    pub change: RecordedChange,
    pub kubernetes_cluster_id: String,
    pub namespace: String,
    pub deployment_name: String,
}

impl KubernetesRollbackTarget {
    /// The condition on `ChangeEventV1` that keeps the changes of a Deployment of this name, so
    /// that the most rows a read takes leaves none of them out.
    pub(crate) fn changes_of_deployment(&self) -> String {
        format!(
            "trimBoth(attributes['k8s.namespace.name']) = {} AND trimBoth(attributes['k8s.deployment.name']) = {}",
            quote_clickhouse_string(&self.namespace),
            quote_clickhouse_string(&self.deployment_name)
        )
    }
}

/// Resolution result for [`read_kubernetes_rollback_target`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KubernetesRollbackResolution {
    Target(Box<KubernetesRollbackTarget>),
    Refusal(String),
}

/// Posture parsed from `KubernetesAiAgent.posture` or `Runner.hostInfo.kubernetes`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KubernetesExecutorPosture {
    pub cluster_identifier: Option<String>,
    pub in_cluster: bool,
    pub allow_writes: bool,
    pub write_namespaces: Vec<String>,
    pub has_write_namespaces: bool,
    pub pod_namespace: Option<String>,
    pub allow_node_operations: Option<bool>,
}

/// Executor kind for a cluster (`KubernetesAiAccessTargetKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KubernetesExecutorKind {
    AiAgent,
    Runner,
}

/// Resolved access target summary (`KubernetesAiAccessRunnerSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubernetesExecutorSummary {
    pub id: String,
    pub name: String,
    pub kind: KubernetesExecutorKind,
    pub is_online: bool,
    pub posture: Option<KubernetesExecutorPosture>,
}

/// Minimal cluster remediation readiness view matching
/// `KubernetesClusterAiAccessService.getStatusForCluster`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterRemediationStatus {
    pub cluster_id: String,
    pub cluster_name: String,
    pub cluster_identifier: String,
    pub remediation_mode: String,
    pub is_remediation_ready: bool,
    pub is_investigation_ready: bool,
    pub runner: Option<KubernetesExecutorSummary>,
}

/// Built deterministic rollback plan (`KubernetesRollbackCommandPlanResult`).
#[derive(Debug, Clone)]
pub enum KubernetesRollbackCommandPlanResult {
    Plan {
        plan: CommandPlan,
        command: String,
        rationale: String,
        expected_effect: String,
    },
    Refusal(String),
}

/// Status of [`propose_kubernetes_rollback`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KubernetesRollbackProposalStatus {
    Proposed,
    AlreadyProposed,
    NotKubernetesRollout,
    ClusterNotReady,
    Refused,
}

impl KubernetesRollbackProposalStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Proposed => "Proposed",
            Self::AlreadyProposed => "AlreadyProposed",
            Self::NotKubernetesRollout => "NotKubernetesRollout",
            Self::ClusterNotReady => "ClusterNotReady",
            Self::Refused => "Refused",
        }
    }
}

/// Outcome of [`propose_kubernetes_rollback`].
#[derive(Debug, Clone)]
pub struct KubernetesRollbackProposalResult {
    pub status: KubernetesRollbackProposalStatus,
    pub suggestion_id: Option<Uuid>,
    pub ai_run_id: Option<Uuid>,
    pub target: Option<KubernetesRollbackTarget>,
    pub cluster_name: Option<String>,
    pub command: Option<String>,
    pub git_ops_warning: Option<String>,
    pub refusal: Option<String>,
}

/// DNS-1123 label check (`/^[a-z0-9](?:[-a-z0-9]{0,61}[a-z0-9])?$/`).
pub fn is_kubernetes_namespace_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    let first_ok = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
    let last_ok =
        bytes[bytes.len() - 1].is_ascii_lowercase() || bytes[bytes.len() - 1].is_ascii_digit();
    first_ok
        && last_ok
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// DNS-1123 subdomain check (`/^[a-z0-9](?:[-a-z0-9.]{0,251}[a-z0-9])?$/`, length <= 253).
pub fn is_kubernetes_deployment_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 253 {
        return false;
    }
    let first_ok = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
    let last_ok =
        bytes[bytes.len() - 1].is_ascii_lowercase() || bytes[bytes.len() - 1].is_ascii_digit();
    first_ok
        && last_ok
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'.')
}

/// Extract and validate the Deployment a recorded change rolled out
/// (`readKubernetesRollbackTarget`).
pub fn read_kubernetes_rollback_target(change: &RecordedChange) -> KubernetesRollbackResolution {
    let deployment_name = change
        .fields
        .kubernetes_deployment
        .as_deref()
        .unwrap_or_default();
    let namespace = change
        .fields
        .kubernetes_namespace
        .as_deref()
        .unwrap_or_default();
    let kubernetes_cluster_id = change
        .fields
        .kubernetes_cluster_id
        .as_deref()
        .unwrap_or_default();

    if deployment_name.is_empty() {
        return KubernetesRollbackResolution::Refusal(
            "This change names no Kubernetes Deployment, so there is nothing for kubectl to roll back. A deploy is rolled back where it was made: in its pipeline, or with a revert of its commits.".to_string(),
        );
    }

    if namespace.is_empty() || kubernetes_cluster_id.is_empty() {
        return KubernetesRollbackResolution::Refusal(format!(
            "This change names Deployment {} but not {}, so the rollback cannot be aimed at it.",
            quoted_untrusted_line(deployment_name, MAX_QUOTED_TEXT_LENGTH),
            if !namespace.is_empty() {
                "the cluster OneUptime knows it by"
            } else {
                "its namespace"
            }
        ));
    }

    if !is_kubernetes_deployment_name(deployment_name) {
        return KubernetesRollbackResolution::Refusal(format!(
            "The Deployment name this change carries, {}, is not a Kubernetes name, so no command is built from it.",
            quoted_untrusted_line(deployment_name, MAX_QUOTED_TEXT_LENGTH)
        ));
    }

    if !is_kubernetes_namespace_name(namespace) {
        return KubernetesRollbackResolution::Refusal(format!(
            "The namespace this change carries, {}, is not a Kubernetes name, so no command is built from it.",
            quoted_untrusted_line(namespace, MAX_QUOTED_TEXT_LENGTH)
        ));
    }

    if Uuid::parse_str(kubernetes_cluster_id).is_err() {
        return KubernetesRollbackResolution::Refusal(
            "This change does not name a cluster OneUptime knows, so the rollback cannot be aimed at it.".to_string(),
        );
    }

    KubernetesRollbackResolution::Target(Box::new(KubernetesRollbackTarget {
        change: change.clone(),
        kubernetes_cluster_id: kubernetes_cluster_id.to_string(),
        namespace: namespace.to_string(),
        deployment_name: deployment_name.to_string(),
    }))
}

/// Deterministic rollback command (`buildKubernetesRollbackCommand`).
pub fn build_kubernetes_rollback_command(target: &KubernetesRollbackTarget) -> String {
    format!(
        "kubectl rollout undo deployment/{} -n {}",
        target.deployment_name, target.namespace
    )
}

/// First non-failed, non-cancelled change of the same Deployment recorded after
/// `target` (`findLaterChangeOfDeployment`).
pub fn find_later_change_of_deployment<'a>(
    target: &KubernetesRollbackTarget,
    changes: &'a [RecordedChange],
) -> Option<&'a RecordedChange> {
    changes
        .iter()
        .filter(|change| {
            change.id != target.change.id
                && change.time > target.change.time
                && change.fields.kubernetes_cluster_id.as_deref()
                    == Some(target.kubernetes_cluster_id.as_str())
                && change.fields.kubernetes_namespace.as_deref() == Some(target.namespace.as_str())
                && change.fields.kubernetes_deployment.as_deref()
                    == Some(target.deployment_name.as_str())
                && change.fields.status.as_deref() != Some("failed")
                && change.fields.status.as_deref() != Some("cancelled")
        })
        .min_by_key(|change| change.time)
}

/// What OneUptime AI can do once the Deployment changed again after the rollout to undo.
pub(crate) const UNDO_BY_REVISION: &str = "Read the rollout history with run_kubectl and, if a rollback is still the fix, propose the revision to go back to.";

/// Why a rollout is not undone any more once its Deployment changed again.
pub(crate) fn changed_again(target: &KubernetesRollbackTarget, later: &RecordedChange) -> String {
    let title = if later.title.trim().is_empty() {
        later.event_type.as_str()
    } else {
        later.title.as_str()
    };
    format!(
        "Deployment {}/{} changed again after this change: {} at {}. kubectl rollout undo goes back one revision, so it would now undo that change, not this one.",
        target.namespace,
        target.deployment_name,
        quoted_untrusted_line(title, MAX_QUOTED_TEXT_LENGTH),
        later.time.to_rfc3339_opts(SecondsFormat::Millis, true)
    )
}

/// Human-readable rationale and expected effect for the approval card
/// (`describeKubernetesRollback`).
pub fn describe_kubernetes_rollback(
    target: &KubernetesRollbackTarget,
    reason: Option<&str>,
) -> (String, String) {
    let change = &target.change;
    let deployment = format!("{}/{}", target.namespace, target.deployment_name);
    let versions = match (
        change.fields.previous_version.as_deref(),
        change.fields.version.as_deref(),
    ) {
        (Some(prev), Some(curr)) => format!(
            " ({} → {})",
            untrusted_line(prev, MAX_QUOTED_TEXT_LENGTH),
            untrusted_line(curr, MAX_QUOTED_TEXT_LENGTH)
        ),
        (_, Some(curr)) => format!(" ({})", untrusted_line(curr, MAX_QUOTED_TEXT_LENGTH)),
        _ => String::new(),
    };
    let why = reason
        .map(|r| untrusted_line(r, 1000))
        .filter(|s| !s.is_empty());
    let previous_rs = change
        .fields
        .previous_replica_set
        .as_deref()
        .map(|s| untrusted_line(s, MAX_QUOTED_TEXT_LENGTH))
        .filter(|s| !s.is_empty());

    let title = if change.title.trim().is_empty() {
        "a rollout"
    } else {
        change.title.as_str()
    };
    let time_iso = change.time.to_rfc3339_opts(SecondsFormat::Millis, true);
    let rationale = format!(
        "Roll back the change OneUptime recorded on Deployment {deployment} at {time_iso}: {}{versions}.{}",
        quoted_untrusted_line(title, MAX_QUOTED_TEXT_LENGTH),
        why.map_or_else(String::new, |w| format!(" {w}"))
    );
    let expected_effect = format!(
        "Deployment {deployment} runs the ReplicaSet it ran before the change{}, and the service recovers.",
        previous_rs.map_or_else(String::new, |rs| format!(" ({rs})"))
    );
    (rationale, expected_effect)
}

fn map_policy_tier(tier: KubectlCommandTier) -> CommandTier {
    match tier {
        KubectlCommandTier::Read => CommandTier::Read,
        KubectlCommandTier::SafeWrite => CommandTier::SafeWrite,
        KubectlCommandTier::RiskyWrite => CommandTier::RiskyWrite,
        KubectlCommandTier::Denied => CommandTier::Denied,
    }
}

fn reports_write_scope(posture: Option<&KubernetesExecutorPosture>) -> bool {
    let Some(posture) = posture else {
        return false;
    };
    posture.has_write_namespaces
        || posture
            .pod_namespace
            .as_deref()
            .is_some_and(|s| !s.is_empty())
        || posture.allow_node_operations == Some(false)
}

fn quote_list(items: &[String]) -> String {
    items
        .iter()
        .map(|item| format!("\"{item}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

fn describe_runner_scope_refusal(
    refusal: &KubectlWriteScopeRefusal,
    cluster: &ClusterRemediationStatus,
) -> String {
    let is_agent = cluster
        .runner
        .as_ref()
        .is_some_and(|r| r.kind == KubernetesExecutorKind::AiAgent);
    let runner_label = if is_agent {
        format!(
            "the Kubernetes AI agent of cluster \"{}\"",
            cluster.cluster_name
        )
    } else {
        format!("the Runner of cluster \"{}\"", cluster.cluster_name)
    };
    let capitalized_runner_label = {
        let mut chars = runner_label.chars();
        match chars.next() {
            Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
            None => String::new(),
        }
    };
    let (settings_namespaces, settings_node_ops) = if is_agent {
        (
            "aiAgent.remediation.namespaces on the Kubernetes agent chart",
            "aiAgent.remediation.nodeOperations=false on the Kubernetes agent chart",
        )
    } else {
        (
            "aiAccess.remediation.namespaces on the Kubernetes agent chart; after upgrading to the Kubernetes AI agent, aiAgent.remediation.namespaces",
            "aiAccess.remediation.nodeOperations=false on the Kubernetes agent chart; after upgrading to the Kubernetes AI agent, aiAgent.remediation.nodeOperations",
        )
    };

    let command = format!("\"{}\"", refusal.display_command);
    let scope = if refusal.write_namespaces.is_empty() {
        String::new()
    } else {
        format!(
            " It only lets OneUptime AI change {} ({settings_namespaces}).",
            quote_list(&refusal.write_namespaces)
        )
    };
    let namespace = refusal.namespace.as_deref().unwrap_or("");
    let fix = if refusal.fix.is_empty() {
        String::new()
    } else {
        format!(" {}", refusal.fix)
    };
    let reaches =
        if refusal.namespace_source == Some(KubectlWriteScopeNamespaceSource::DefaultNamespace) {
            format!("names no namespace, so kubectl would run it in \"{namespace}\"")
        } else {
            format!("would change namespace \"{namespace}\"")
        };

    match refusal.code {
        KubectlWriteScopeRefusalCode::NodeOperations => {
            let lead = match refusal.uncertainty.as_deref() {
                None => format!("{command} changes a node, and {runner_label}"),
                Some(unc) => format!(
                    "{capitalized_runner_label} cannot tell for certain whether {command} changes a node ({unc}), and it"
                ),
            };
            format!("{lead} has node operations turned off ({settings_node_ops}): it refuses cordon, uncordon, drain, taint and label/annotate/patch of nodes.{fix} Fix it without changing nodes, or leave the node change to a human.")
        }
        KubectlWriteScopeRefusalCode::ObjectsUncertain
        | KubectlWriteScopeRefusalCode::NamespaceUncertain => {
            let what = if refusal.code == KubectlWriteScopeRefusalCode::NamespaceUncertain {
                "namespace"
            } else {
                "objects"
            };
            let unc = refusal.uncertainty.as_deref().unwrap_or("");
            format!("{capitalized_runner_label} cannot tell for certain which {what} {command} changes ({unc}), so it refuses this command.{scope}{fix}")
        }
        KubectlWriteScopeRefusalCode::VerbMismatch => {
            let read_verb = refusal.read_verb.as_str();
            let policy_verb = refusal.policy_verb.as_str();
            format!("{capitalized_runner_label} reads the verb of {command} as \"{read_verb}\", but the kubectl policy read \"{policy_verb}\", so it cannot tell for certain what the command changes and refuses it.{scope}")
        }
        KubectlWriteScopeRefusalCode::UnnamedNamespaceObjects => {
            let where_note = if !refusal.pod_namespace.is_empty() {
                format!("\"{}\", where it runs", refusal.pod_namespace)
            } else {
                "outside the namespaces it may change".to_string()
            };
            format!("{command} would change Namespace objects without naming them (a selector, --all or no name at all), so {runner_label} cannot tell whether one of them is {where_note}, and it refuses this command.{scope}{fix}")
        }
        KubectlWriteScopeRefusalCode::ClusterScoped => {
            format!(
                "{command} changes {} objects, which are cluster-scoped — outside every namespace, so outside the namespaces {runner_label} may change, whatever -n says — so it refuses this command.{scope} Leave that change to a human.",
                refusal.cluster_scoped_kinds.join(", ")
            )
        }
        KubectlWriteScopeRefusalCode::AllNamespaces => {
            format!("{command} would change every namespace, including ones {runner_label} may not change, so it refuses this command.{scope}{fix}")
        }
        KubectlWriteScopeRefusalCode::NoNamespace => {
            format!("{command} names no namespace, and {runner_label} cannot tell which one it would change.{scope}{fix}")
        }
        KubectlWriteScopeRefusalCode::OwnNamespace => {
            if refusal.namespace_source == Some(KubectlWriteScopeNamespaceSource::NamespaceObject) {
                format!("{command} would change the Namespace object \"{namespace}\", where {runner_label} itself runs — it never changes its own namespace, so it refuses this command.{scope}")
            } else {
                format!("{command} {reaches}, where {runner_label} itself runs — it never changes its own namespace, so it refuses this command.{scope}{fix}")
            }
        }
        KubectlWriteScopeRefusalCode::OutsideScope => {
            if refusal.namespace_source == Some(KubectlWriteScopeNamespaceSource::NamespaceObject) {
                format!("{command} would change the Namespace object \"{namespace}\", outside the namespaces {runner_label} may change (a Namespace object is judged by its name; -n does not apply to it), so it refuses this command.{scope}")
            } else {
                format!("{command} {reaches}, outside the namespaces {runner_label} may change, so it refuses this command.{scope}{fix}")
            }
        }
    }
}

fn check_runner_scope_refusal(cluster: &ClusterRemediationStatus, command: &str) -> Option<String> {
    let posture = cluster.runner.as_ref().and_then(|r| r.posture.as_ref());
    if !reports_write_scope(posture) {
        return None;
    }
    let posture = posture?;
    let policy = evaluate_command(command);
    if matches!(
        policy.tier,
        KubectlCommandTier::Read | KubectlCommandTier::Denied
    ) {
        return None;
    }
    let refusal = get_write_scope_refusal(&KubectlWriteScopeInput {
        command: &policy,
        write_namespaces: &posture.write_namespaces,
        pod_namespace: posture.pod_namespace.as_deref(),
        allow_node_operations: posture.allow_node_operations != Some(false),
        uses_credential: false,
    })?;
    Some(describe_runner_scope_refusal(&refusal, cluster))
}

/// Build a deterministic, approval-gated [`CommandPlan`] for a Kubernetes
/// Deployment rollback (`buildKubernetesRollbackCommandPlan`). Never auto-executes:
/// `policy_verdict` is always `RequiresApproval` and `was_auto_executed` is `false`.
pub fn build_kubernetes_rollback_command_plan(
    target: &KubernetesRollbackTarget,
    cluster: &ClusterRemediationStatus,
    reason: Option<&str>,
    git_ops: Option<CommandGitOps>,
) -> KubernetesRollbackCommandPlanResult {
    let Some(runner) = cluster.runner.as_ref().filter(|r| !r.id.is_empty()) else {
        let label = if cluster.cluster_name.is_empty() {
            target.kubernetes_cluster_id.as_str()
        } else {
            cluster.cluster_name.as_str()
        };
        return KubernetesRollbackCommandPlanResult::Refusal(format!(
            "Cluster \"{label}\" is not ready for Kubernetes remediation."
        ));
    };
    if !cluster.is_remediation_ready {
        let label = if cluster.cluster_name.is_empty() {
            target.kubernetes_cluster_id.as_str()
        } else {
            cluster.cluster_name.as_str()
        };
        return KubernetesRollbackCommandPlanResult::Refusal(format!(
            "Cluster \"{label}\" is not ready for Kubernetes remediation."
        ));
    }

    let command = build_kubernetes_rollback_command(target);
    let policy = evaluate_command(&command);
    if policy.tier == KubectlCommandTier::Denied {
        return KubernetesRollbackCommandPlanResult::Refusal(if policy.reason.is_empty() {
            "Kubernetes command policy refused this rollback command.".to_string()
        } else {
            policy.reason
        });
    }

    if let Some(scope_refusal) = check_runner_scope_refusal(cluster, &command) {
        return KubernetesRollbackCommandPlanResult::Refusal(scope_refusal);
    }

    let (rationale, expected_effect) = describe_kubernetes_rollback(target, reason);
    let step = PlanCommand {
        sequence: 1,
        step_type: CommandStepType::Kubectl,
        runner_id: runner.id.clone(),
        runner_name_snapshot: if runner.name.is_empty() {
            KUBERNETES_AI_AGENT_DISPLAY_NAME.to_string()
        } else {
            runner.name.clone()
        },
        kubernetes_cluster_id: Some(cluster.cluster_id.clone()),
        kubernetes_cluster_name_snapshot: Some(cluster.cluster_name.clone()),
        kubectl_tier: Some(map_policy_tier(policy.tier)),
        resource_type: None,
        resource_id: None,
        resource_name_snapshot: None,
        resource_command_tier: None,
        managed_as_code: None,
        command: command.clone(),
        timeout_in_ms: KUBECTL_ROLLBACK_TIMEOUT_MS,
        rationale: rationale.clone(),
        expected_effect: expected_effect.clone(),
        rollback_command: None,
        policy_verdict: PolicyVerdict::RequiresApproval,
        rolled_back_change_id: Some(target.change.id.clone()),
        was_auto_executed: false,
        git_ops,
        revert_watch: None,
        git_ops_lasting_fix: None,
        dry_run: None,
        reach: None,
        track_record: None,
        execution: None,
        rollback_execution: None,
    };

    KubernetesRollbackCommandPlanResult::Plan {
        plan: CommandPlan {
            commands: vec![step],
            execution_status: Some(PlanExecutionStatus::NotStarted),
            execution_started_at: None,
            execution_completed_at: None,
            rollback_status: None,
            rollback_heartbeat_at: None,
            telemetry_verification_baseline: None,
        },
        command,
        rationale,
        expected_effect,
    }
}

/// Deterministically propose a human-approved Kubernetes rollback
/// (`ChangeRollback.proposeKubernetesRollback`).
#[allow(clippy::too_many_arguments)]
pub async fn propose_kubernetes_rollback(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    change_id: &str,
    ai_insight_id: Option<Uuid>,
    reason: Option<&str>,
    rule_name_snapshot: Option<&str>,
    inspect_git_ops: bool,
    now: DateTime<Utc>,
) -> Result<KubernetesRollbackProposalResult, String> {
    let detailed =
        resolve_kubernetes_target_detailed(clickhouse, project_id, change_id, now).await?;
    let target = match detailed {
        DetailedTarget::Target(target) => *target,
        DetailedTarget::Refused {
            refusal,
            is_not_kubernetes_rollout,
        } => {
            return Ok(KubernetesRollbackProposalResult {
                status: if is_not_kubernetes_rollout {
                    KubernetesRollbackProposalStatus::NotKubernetesRollout
                } else {
                    KubernetesRollbackProposalStatus::Refused
                },
                suggestion_id: None,
                ai_run_id: None,
                target: None,
                cluster_name: None,
                command: None,
                git_ops_warning: None,
                refusal: Some(refusal),
            });
        }
    };

    let cluster_id = Uuid::parse_str(&target.kubernetes_cluster_id)
        .map_err(|e| format!("invalid kubernetes cluster id: {e}"))?;
    let cluster = read_cluster_remediation_status(pool, code_tasks, project_id, cluster_id, now)
        .await
        .map_err(|e| format!("could not read cluster remediation status: {e}"))?;

    let Some(cluster) = cluster else {
        return Ok(KubernetesRollbackProposalResult {
            status: KubernetesRollbackProposalStatus::ClusterNotReady,
            suggestion_id: None,
            ai_run_id: None,
            cluster_name: None,
            command: Some(build_kubernetes_rollback_command(&target)),
            refusal: Some(format!(
                "Cluster {} is not connected for Kubernetes remediation.",
                target.kubernetes_cluster_id
            )),
            target: Some(target),
            git_ops_warning: None,
        });
    };

    if !cluster.is_remediation_ready
        || cluster
            .runner
            .as_ref()
            .is_none_or(|r| r.id.trim().is_empty())
    {
        return Ok(KubernetesRollbackProposalResult {
            status: KubernetesRollbackProposalStatus::ClusterNotReady,
            suggestion_id: None,
            ai_run_id: None,
            cluster_name: Some(cluster.cluster_name.clone()),
            command: Some(build_kubernetes_rollback_command(&target)),
            refusal: Some(format!(
                "Cluster \"{}\" is not ready for Kubernetes remediation.",
                cluster.cluster_name
            )),
            target: Some(target),
            git_ops_warning: None,
        });
    }

    let (plan, command, rationale) =
        match build_kubernetes_rollback_command_plan(&target, &cluster, reason, None) {
            KubernetesRollbackCommandPlanResult::Plan {
                plan,
                command,
                rationale,
                ..
            } => (plan, command, rationale),
            KubernetesRollbackCommandPlanResult::Refusal(refusal) => {
                return Ok(KubernetesRollbackProposalResult {
                    status: KubernetesRollbackProposalStatus::Refused,
                    suggestion_id: None,
                    ai_run_id: None,
                    cluster_name: Some(cluster.cluster_name),
                    command: Some(build_kubernetes_rollback_command(&target)),
                    target: Some(target),
                    git_ops_warning: None,
                    refusal: Some(refusal),
                });
            }
        };

    // Dedupe against any already-waiting Suggested CommandPlan proposal for this change or command.
    if let Some((existing_id, existing_run_id, existing_git_ops_summary)) =
        find_waiting_kubernetes_proposal(pool, project_id, cluster_id, &target.change.id, &command)
            .await
            .map_err(|e| format!("could not check existing rollback proposals: {e}"))?
    {
        return Ok(KubernetesRollbackProposalResult {
            status: KubernetesRollbackProposalStatus::AlreadyProposed,
            suggestion_id: Some(existing_id),
            ai_run_id: existing_run_id,
            target: Some(target),
            cluster_name: Some(cluster.cluster_name),
            command: Some(command),
            git_ops_warning: existing_git_ops_summary,
            refusal: None,
        });
    }

    // Create the Completed RemediationExecution AIRun so CommandPlanExecutor can dispatch on approval.
    let run_id = Uuid::new_v4();
    let run_title = format!("Roll back {}/{}", target.namespace, target.deployment_name);
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "createdAt", "updatedAt", "projectId", "runType", "status",
               "codeFixRecommendation", "title", "startedAt", "completedAt",
               "triggeredByAiInsightId", "createdByActorType"
           )
           VALUES ($1, 1, $2, $2, $3, 'RemediationExecution', 'Completed', 'NotRecommended',
                   $4, $2, $2, $5, 'System')"#,
    )
    .bind(run_id)
    .bind(now)
    .bind(project_id)
    .bind(&run_title)
    .bind(ai_insight_id)
    .execute(pool)
    .await
    .map_err(|e| format!("could not create rollback AIRun: {e}"))?;

    let mut final_plan = plan;
    let mut git_ops_warning: Option<String> = None;

    // Best-effort GitOps ownership inspection when requested and the cluster allows investigation reads.
    if inspect_git_ops && cluster.is_investigation_ready {
        if let Some(first_step) = final_plan.commands.first().cloned() {
            let placeholder_suggestion = Suggestion {
                id: Uuid::new_v4(),
                project_id,
                incident_id: None,
                alert_id: None,
                ai_run_id: Some(run_id),
                auto_remediation_rule_id: None,
                rule_name_snapshot: Some(
                    rule_name_snapshot
                        .unwrap_or("Deploy regression rollback")
                        .to_string(),
                ),
                suggestion_type: SuggestionType::CommandPlan,
                command_plan: serde_json::to_value(&final_plan).ok(),
                mcp_tool_call_plan: None,
                verification_window_minutes: Some(DEFAULT_ROLLBACK_VERIFICATION_WINDOW_MINUTES),
                resource_type: None,
                resource_id: None,
                kubernetes_cluster_id: Some(cluster_id),
                created_at: Some(now),
                updated_at: Some(now),
                approved_at: None,
                runbook_id: None,
                runbook_name_snapshot: None,
                runbook_execution_id: None,
                runbook_track_record: None,
                verification_deadline_at: None,
                verification_note: None,
                auto_resolve_on_recovery: false,
            };
            if let Some(inspection) =
                git_ops_inspector::inspect(pool, &placeholder_suggestion, &first_step).await
            {
                if let Some(git_ops) = inspection.git_ops {
                    if !git_ops.summary.is_empty() {
                        git_ops_warning = Some(git_ops.summary.clone());
                    }
                    if let Some(step) = final_plan.commands.first_mut() {
                        step.git_ops = Some(git_ops);
                    }
                }
            }
        }
    }

    let plan_json = serde_json::to_value(&final_plan)
        .map_err(|e| format!("could not serialize rollback command plan: {e}"))?;
    let suggestion_id = Uuid::new_v4();
    let rule_name = rule_name_snapshot.unwrap_or("Deploy regression rollback");

    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "createdAt", "updatedAt", "projectId", "kubernetesClusterId",
               "ruleNameSnapshot", "status", "suggestionType", "executionMode",
               "verificationWindowMinutes", "autoResolveOnRecovery", "aiRunId",
               "rationaleMarkdown", "commandPlan", "createdByActorType"
           )
           VALUES ($1, 1, $2, $2, $3, $4, $5, 'Suggested', 'CommandPlan', 'Suggest',
                   $6, FALSE, $7, $8, $9, 'System')"#,
    )
    .bind(suggestion_id)
    .bind(now)
    .bind(project_id)
    .bind(cluster_id)
    .bind(rule_name)
    .bind(DEFAULT_ROLLBACK_VERIFICATION_WINDOW_MINUTES)
    .bind(run_id)
    .bind(&rationale)
    .bind(&plan_json)
    .execute(pool)
    .await
    .map_err(|e| format!("could not create rollback AutoRemediationSuggestion: {e}"))?;

    if let Err(error) = sqlx::query(
        r#"UPDATE "AIRun"
           SET "triggeredByAutoRemediationSuggestionId" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(run_id)
    .bind(suggestion_id)
    .execute(pool)
    .await
    {
        tracing::error!(
            ai_run_id = %run_id,
            suggestion_id = %suggestion_id,
            error = %error,
            "ChangeRollback: failed to link AIRun to rollback suggestion"
        );
    }

    Ok(KubernetesRollbackProposalResult {
        status: KubernetesRollbackProposalStatus::Proposed,
        suggestion_id: Some(suggestion_id),
        ai_run_id: Some(run_id),
        target: Some(target),
        cluster_name: Some(cluster.cluster_name),
        command: Some(command),
        git_ops_warning,
        refusal: None,
    })
}

enum DetailedTarget {
    Target(Box<KubernetesRollbackTarget>),
    Refused {
        refusal: String,
        is_not_kubernetes_rollout: bool,
    },
}

async fn resolve_kubernetes_target_detailed(
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    change_id: &str,
    now: DateTime<Utc>,
) -> Result<DetailedTarget, String> {
    if Uuid::parse_str(change_id).is_err() {
        return Ok(DetailedTarget::Refused {
            is_not_kubernetes_rollout: true,
            refusal:
                "changeId must be the id of a recorded change, as the Recent changes section lists it."
                    .to_string(),
        });
    }

    let Some(ch) = clickhouse else {
        return Ok(DetailedTarget::Refused {
            is_not_kubernetes_rollout: true,
            refusal: format!("No change with id {change_id} was recorded in this project."),
        });
    };

    let Some(change) = read_change_by_id(ch, project_id, change_id).await? else {
        return Ok(DetailedTarget::Refused {
            is_not_kubernetes_rollout: true,
            refusal: format!("No change with id {change_id} was recorded in this project."),
        });
    };

    let rollout = if change.fields.kubernetes_deployment.is_some() || change.service_id.is_none() {
        change
    } else {
        find_rollout_recorded_with(ch, project_id, &change)
            .await?
            .unwrap_or(change)
    };

    let target = match read_kubernetes_rollback_target(&rollout) {
        KubernetesRollbackResolution::Target(target) => target,
        KubernetesRollbackResolution::Refusal(refusal) => {
            return Ok(DetailedTarget::Refused {
                is_not_kubernetes_rollout: rollout.fields.kubernetes_deployment.is_none(),
                refusal,
            });
        }
    };

    let later_changes = read_later_changes(ch, project_id, &target, now).await?;
    if let Some(later) = find_later_change_of_deployment(&target, &later_changes) {
        return Ok(DetailedTarget::Refused {
            is_not_kubernetes_rollout: false,
            refusal: format!("{} {UNDO_BY_REVISION}", changed_again(&target, later)),
        });
    }

    Ok(DetailedTarget::Target(target))
}

pub(crate) fn parse_change_row(row: &Value) -> Option<RecordedChange> {
    let time = ou_db_ch::parse_datetime_value(row.get("time")?).ok()?;
    let attributes = row
        .get("attributes")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let text = |key: &str| {
        row.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let event_type = text("eventType");
    Some(RecordedChange {
        id: text("_id"),
        time,
        event_type: if event_type.is_empty() {
            "change".to_string()
        } else {
            event_type
        },
        title: text("title"),
        service_id: Uuid::parse_str(text("primaryEntityId").trim()).ok(),
        fields: ChangeFields::read(&attributes),
    })
}

/// Read one `ChangeEventV1` row by `_id` within `project_id`.
pub(crate) async fn read_change_by_id(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    change_id: &str,
) -> Result<Option<RecordedChange>, String> {
    let mut stmt = Statement::from_sql(
        "SELECT _id, time, eventType, title, primaryEntityId, attributes FROM ",
    );
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".ChangeEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND _id = ");
    stmt.push_param(ChParamType::String, change_id.to_string());
    stmt.push_sql(" LIMIT 1");

    let settings: QuerySettings = interactive_read_settings();
    let rows = clickhouse
        .query_statement_json_values(&stmt, &settings)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows.first().and_then(parse_change_row))
}

/// Read sibling change events of `change`'s service within `±CHANGE_GROUP_WINDOW_MINUTES`.
pub(crate) async fn read_sibling_changes(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    service_id: Uuid,
    around: DateTime<Utc>,
) -> Result<Vec<RecordedChange>, String> {
    let start = around - ChronoDuration::minutes(CHANGE_GROUP_WINDOW_MINUTES);
    let end = around + ChronoDuration::minutes(CHANGE_GROUP_WINDOW_MINUTES);
    let mut stmt = Statement::from_sql(
        "SELECT _id, time, eventType, title, primaryEntityId, attributes FROM ",
    );
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".ChangeEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND primaryEntityId = ");
    stmt.push_param(ChParamType::String, service_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, clickhouse_time(start));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, clickhouse_time(end));
    stmt.push_sql(" ORDER BY time ASC LIMIT 50");

    let settings = interactive_read_settings();
    let rows = clickhouse
        .query_statement_json_values(&stmt, &settings)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows.iter().filter_map(parse_change_row).collect())
}

async fn find_rollout_recorded_with(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    change: &RecordedChange,
) -> Result<Option<RecordedChange>, String> {
    let Some(service_id) = change.service_id else {
        return Ok(None);
    };
    let siblings = read_sibling_changes(clickhouse, project_id, service_id, change.time).await?;
    let mut rollouts: Vec<RecordedChange> = siblings
        .into_iter()
        .filter(|row| row.fields.kubernetes_deployment.is_some())
        .collect();
    rollouts.sort_by_key(|row| (row.time - change.time).num_milliseconds().abs());
    Ok(rollouts.into_iter().next())
}

/// The changes of the target's Deployment recorded since the one to undo.
async fn read_later_changes(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    target: &KubernetesRollbackTarget,
    now: DateTime<Utc>,
) -> Result<Vec<RecordedChange>, String> {
    let since = target.change.time;
    if now <= since {
        return Ok(Vec::new());
    }
    let mut stmt = Statement::from_sql(
        "SELECT _id, time, eventType, title, primaryEntityId, attributes FROM ",
    );
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".ChangeEventV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, clickhouse_time(since));
    stmt.push_sql(" AND time <= ");
    stmt.push_param(ChParamType::DateTime64, clickhouse_time(now));
    stmt.push_sql(" AND ");
    stmt.push_sql(&target.changes_of_deployment());
    stmt.push_sql(" ORDER BY time ASC LIMIT ");
    stmt.push_param(ChParamType::UInt64, MAX_LATER_CHANGES_READ.to_string());

    let settings = interactive_read_settings();
    let rows = clickhouse
        .query_statement_json_values(&stmt, &settings)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows.iter().filter_map(parse_change_row).collect())
}

async fn find_waiting_kubernetes_proposal(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    change_id: &str,
    command: &str,
) -> Result<Option<(Uuid, Option<Uuid>, Option<String>)>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "aiRunId", "commandPlan"
           FROM "AutoRemediationSuggestion"
           WHERE "projectId" = $1
             AND "kubernetesClusterId" = $2
             AND "suggestionType" = 'CommandPlan'
             AND "status" = 'Suggested'
             AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .bind(OPEN_ROLLBACK_PROPOSALS_TO_READ)
    .fetch_all(pool)
    .await?;

    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let ai_run_id: Option<Uuid> = row.try_get("aiRunId")?;
        let plan_val: Option<Value> = row.try_get("commandPlan")?;
        let Some(plan) = CommandPlan::parse(plan_val.as_ref()) else {
            continue;
        };
        let matches = plan.commands.iter().any(|planned| {
            planned.rolled_back_change_id.as_deref() == Some(change_id)
                || planned.command == command
        });
        if matches {
            let git_ops_summary = plan
                .commands
                .first()
                .and_then(|c| c.git_ops.as_ref())
                .map(|g| g.summary.clone())
                .filter(|s| !s.is_empty());
            return Ok(Some((id, ai_run_id, git_ops_summary)));
        }
    }

    Ok(None)
}

fn parse_posture(value: Option<&Value>) -> Option<KubernetesExecutorPosture> {
    let obj = value?.as_object()?;
    let cluster_identifier = obj
        .get("clusterIdentifier")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let in_cluster = obj.get("inCluster").and_then(Value::as_bool) == Some(true);
    let allow_writes = obj.get("allowWrites").and_then(Value::as_bool) == Some(true);
    let has_write_namespaces = obj.get("writeNamespaces").is_some_and(Value::is_array);
    let write_namespaces = obj
        .get("writeNamespaces")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let pod_namespace = obj
        .get("podNamespace")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let allow_node_operations = obj.get("allowNodeOperations").and_then(Value::as_bool);

    Some(KubernetesExecutorPosture {
        cluster_identifier,
        in_cluster,
        allow_writes,
        write_namespaces,
        has_write_namespaces,
        pod_namespace,
        allow_node_operations,
    })
}

fn is_in_cluster_for_cluster(
    posture: Option<&KubernetesExecutorPosture>,
    cluster_identifier: &str,
) -> bool {
    let Some(posture) = posture else {
        return false;
    };
    if !posture.in_cluster {
        return false;
    }
    let left = posture
        .cluster_identifier
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let right = cluster_identifier.trim().to_ascii_lowercase();
    !left.is_empty() && !right.is_empty() && left == right
}

pub(crate) async fn read_cluster_remediation_status(
    pool: &PgPool,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    cluster_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<ClusterRemediationStatus>, sqlx::Error> {
    let cluster_row = sqlx::query(
        r#"SELECT "_id", "name", "clusterIdentifier", "aiAccessRunnerId",
                  "isAiInvestigationEnabled", "aiRemediationMode"
           FROM "KubernetesCluster"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;

    let Some(cluster_row) = cluster_row else {
        return Ok(None);
    };

    let name: String = cluster_row
        .try_get::<Option<String>, _>("name")?
        .unwrap_or_default();
    let cluster_identifier: String = cluster_row
        .try_get::<Option<String>, _>("clusterIdentifier")?
        .unwrap_or_default();
    let cluster_name = if !name.trim().is_empty() {
        name
    } else if !cluster_identifier.trim().is_empty() {
        cluster_identifier.clone()
    } else {
        "cluster".to_string()
    };
    let ai_access_runner_id: Option<Uuid> = cluster_row.try_get("aiAccessRunnerId")?;
    let is_investigation_enabled: bool = cluster_row
        .try_get::<Option<bool>, _>("isAiInvestigationEnabled")?
        .unwrap_or(false);
    let remediation_mode: String = cluster_row
        .try_get::<Option<String>, _>("aiRemediationMode")?
        .unwrap_or_else(|| "Disabled".to_string());

    // Project AI gates: Project.enableAi, configured LLM provider, and AI balance.
    let project_enable_ai: bool = sqlx::query_scalar::<_, Option<bool>>(
        r#"SELECT "enableAi" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?
    .flatten()
    .unwrap_or(true);

    let has_llm_provider = match code_tasks {
        Some(ct) => ct.has_usable_llm_provider(project_id).await,
        None => has_project_or_global_llm_provider(pool, project_id).await,
    };

    let alive_cutoff = now - ChronoDuration::minutes(AGENT_ALIVE_WINDOW_MINUTES);

    // Prefer the cluster's KubernetesAiAgent row.
    let agent_row = sqlx::query(
        r#"SELECT "_id", "connectionStatus", "lastAliveAt", "posture"
           FROM "KubernetesAiAgent"
           WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL
           ORDER BY "lastAliveAt" DESC NULLS LAST
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .fetch_optional(pool)
    .await?;

    let mut runner_summary: Option<KubernetesExecutorSummary> = None;
    let mut target_blocks_investigation = false;
    let mut target_blocks_remediation = false;

    if let Some(agent) = agent_row {
        let agent_id: Uuid = agent.try_get("_id")?;
        let conn_status: Option<String> = agent.try_get("connectionStatus")?;
        let last_alive: Option<DateTime<Utc>> = agent.try_get("lastAliveAt")?;
        let posture_val: Option<Value> = agent.try_get("posture")?;
        let posture = parse_posture(posture_val.as_ref());
        let is_online = conn_status.as_deref() == Some("connected")
            && last_alive.is_some_and(|t| t >= alive_cutoff);
        let in_cluster = is_in_cluster_for_cluster(posture.as_ref(), &cluster_identifier);
        let allow_writes = posture.as_ref().is_some_and(|p| p.allow_writes);

        if !is_online || !in_cluster {
            target_blocks_investigation = true;
            target_blocks_remediation = true;
        }
        if remediation_mode != "Disabled" && !allow_writes {
            target_blocks_remediation = true;
        }

        runner_summary = Some(KubernetesExecutorSummary {
            id: agent_id.to_string(),
            name: KUBERNETES_AI_AGENT_DISPLAY_NAME.to_string(),
            kind: KubernetesExecutorKind::AiAgent,
            is_online,
            posture,
        });
    } else if let Some(bound_runner_id) = ai_access_runner_id {
        let runner_row = sqlx::query(
            r#"SELECT "_id", "name", "connectionStatus", "lastAlive", "canRunAiCommands", "hostInfo"
               FROM "Runner"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(bound_runner_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await?;

        if let Some(runner) = runner_row {
            let runner_id: Uuid = runner.try_get("_id")?;
            let runner_name: String = runner
                .try_get::<Option<String>, _>("name")?
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "Runner".to_string());
            let conn_status: Option<String> = runner.try_get("connectionStatus")?;
            let last_alive: Option<DateTime<Utc>> = runner.try_get("lastAlive")?;
            let can_run: bool = runner
                .try_get::<Option<bool>, _>("canRunAiCommands")?
                .unwrap_or(false);
            let host_info: Option<Value> = runner.try_get("hostInfo")?;
            let k8s_posture_val = host_info.as_ref().and_then(|h| h.get("kubernetes"));
            let posture = parse_posture(k8s_posture_val);
            let is_online = conn_status.as_deref() == Some("connected")
                && last_alive.is_some_and(|t| t >= alive_cutoff);
            let in_cluster = is_in_cluster_for_cluster(posture.as_ref(), &cluster_identifier);
            let allow_writes = posture.as_ref().is_some_and(|p| p.allow_writes);

            if !is_online || !can_run || !in_cluster {
                target_blocks_investigation = true;
                target_blocks_remediation = true;
            }
            if remediation_mode != "Disabled" && !allow_writes {
                target_blocks_remediation = true;
            }

            if in_cluster {
                runner_summary = Some(KubernetesExecutorSummary {
                    id: runner_id.to_string(),
                    name: runner_name,
                    kind: KubernetesExecutorKind::Runner,
                    is_online,
                    posture,
                });
            }
        } else {
            target_blocks_investigation = true;
            target_blocks_remediation = true;
        }
    } else {
        target_blocks_investigation = true;
        target_blocks_remediation = true;
    }

    let project_blocks_both = !project_enable_ai || !has_llm_provider;
    let is_remediation_ready =
        remediation_mode != "Disabled" && !target_blocks_remediation && !project_blocks_both;
    let is_investigation_ready =
        is_investigation_enabled && !target_blocks_investigation && !project_blocks_both;

    Ok(Some(ClusterRemediationStatus {
        cluster_id: cluster_id.to_string(),
        cluster_name,
        cluster_identifier,
        remediation_mode,
        is_remediation_ready,
        is_investigation_ready,
        runner: runner_summary,
    }))
}

async fn has_project_or_global_llm_provider(pool: &PgPool, project_id: Uuid) -> bool {
    sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(
               SELECT 1 FROM "LlmProvider"
               WHERE "deletedAt" IS NULL
                 AND ("projectId" = $1 OR "isGlobalLlm" = TRUE)
           )"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_change(
        id: &str,
        time: DateTime<Utc>,
        cluster_id: Option<&str>,
        namespace: Option<&str>,
        deployment: Option<&str>,
        status: Option<&str>,
    ) -> RecordedChange {
        RecordedChange {
            id: id.to_string(),
            time,
            event_type: "deploy".to_string(),
            title: "Rollout payments v2.4".to_string(),
            service_id: Some(Uuid::new_v4()),
            fields: ChangeFields {
                kubernetes_cluster_id: cluster_id.map(str::to_string),
                kubernetes_namespace: namespace.map(str::to_string),
                kubernetes_deployment: deployment.map(str::to_string),
                version: Some("v2.4".to_string()),
                previous_version: Some("v2.3".to_string()),
                previous_replica_set: Some("payments-7c9d".to_string()),
                status: status.map(str::to_string),
                ..Default::default()
            },
        }
    }

    #[test]
    fn validates_kubernetes_target_and_builds_requires_approval_plan() {
        let cluster_id = Uuid::new_v4().to_string();
        let change_id = Uuid::new_v4().to_string();
        let change = mk_change(
            &change_id,
            Utc::now(),
            Some(&cluster_id),
            Some("prod"),
            Some("payments-api"),
            None,
        );
        let target = match read_kubernetes_rollback_target(&change) {
            KubernetesRollbackResolution::Target(t) => Some(t),
            KubernetesRollbackResolution::Refusal(_) => None,
        };
        assert!(target.is_some());
        let Some(target) = target else { return };
        assert_eq!(
            build_kubernetes_rollback_command(&target),
            "kubectl rollout undo deployment/payments-api -n prod"
        );

        let cluster = ClusterRemediationStatus {
            cluster_id: cluster_id.clone(),
            cluster_name: "prod-us".to_string(),
            cluster_identifier: "prod-us".to_string(),
            remediation_mode: "RequireApproval".to_string(),
            is_remediation_ready: true,
            is_investigation_ready: true,
            runner: Some(KubernetesExecutorSummary {
                id: Uuid::new_v4().to_string(),
                name: KUBERNETES_AI_AGENT_DISPLAY_NAME.to_string(),
                kind: KubernetesExecutorKind::AiAgent,
                is_online: true,
                posture: Some(KubernetesExecutorPosture {
                    cluster_identifier: Some("prod-us".to_string()),
                    in_cluster: true,
                    allow_writes: true,
                    write_namespaces: vec!["prod".to_string()],
                    has_write_namespaces: true,
                    pod_namespace: Some("oneuptime-agent".to_string()),
                    allow_node_operations: Some(false),
                }),
            }),
        };

        let built = build_kubernetes_rollback_command_plan(
            &target,
            &cluster,
            Some("Error rate jumped."),
            None,
        );
        assert!(matches!(
            built,
            KubernetesRollbackCommandPlanResult::Plan { .. }
        ));
        if let KubernetesRollbackCommandPlanResult::Plan { plan, command, .. } = built {
            assert_eq!(
                command,
                "kubectl rollout undo deployment/payments-api -n prod"
            );
            assert_eq!(plan.commands.len(), 1);
            assert_eq!(
                plan.commands[0].policy_verdict,
                PolicyVerdict::RequiresApproval
            );
            assert!(!plan.commands[0].was_auto_executed);
            assert_eq!(
                plan.commands[0].rolled_back_change_id.as_deref(),
                Some(change_id.as_str())
            );
        }
    }

    #[test]
    fn refuses_write_outside_agent_namespace_scope() {
        let cluster_id = Uuid::new_v4().to_string();
        let change = mk_change(
            &Uuid::new_v4().to_string(),
            Utc::now(),
            Some(&cluster_id),
            Some("billing"),
            Some("payments-api"),
            None,
        );
        let target = match read_kubernetes_rollback_target(&change) {
            KubernetesRollbackResolution::Target(t) => Some(t),
            KubernetesRollbackResolution::Refusal(_) => None,
        };
        assert!(target.is_some());
        let Some(target) = target else { return };
        let cluster = ClusterRemediationStatus {
            cluster_id,
            cluster_name: "prod-us".to_string(),
            cluster_identifier: "prod-us".to_string(),
            remediation_mode: "RequireApproval".to_string(),
            is_remediation_ready: true,
            is_investigation_ready: true,
            runner: Some(KubernetesExecutorSummary {
                id: Uuid::new_v4().to_string(),
                name: KUBERNETES_AI_AGENT_DISPLAY_NAME.to_string(),
                kind: KubernetesExecutorKind::AiAgent,
                is_online: true,
                posture: Some(KubernetesExecutorPosture {
                    cluster_identifier: Some("prod-us".to_string()),
                    in_cluster: true,
                    allow_writes: true,
                    write_namespaces: vec!["prod".to_string()],
                    has_write_namespaces: true,
                    pod_namespace: Some("oneuptime-agent".to_string()),
                    allow_node_operations: Some(false),
                }),
            }),
        };
        let built = build_kubernetes_rollback_command_plan(&target, &cluster, None, None);
        assert!(
            matches!(built, KubernetesRollbackCommandPlanResult::Refusal(msg) if msg.contains("outside the namespaces"))
        );
    }

    #[test]
    fn detects_later_change_and_ignores_failed_or_cancelled() {
        let now = Utc::now();
        let cluster_id = Uuid::new_v4().to_string();
        let base = mk_change(
            "c1",
            now,
            Some(&cluster_id),
            Some("prod"),
            Some("api"),
            None,
        );
        let target = match read_kubernetes_rollback_target(&base) {
            KubernetesRollbackResolution::Target(t) => Some(t),
            KubernetesRollbackResolution::Refusal(_) => None,
        };
        assert!(target.is_some());
        let Some(target) = target else { return };
        let failed = mk_change(
            "c2",
            now + ChronoDuration::minutes(2),
            Some(&cluster_id),
            Some("prod"),
            Some("api"),
            Some("failed"),
        );
        let cancelled = mk_change(
            "c3",
            now + ChronoDuration::minutes(3),
            Some(&cluster_id),
            Some("prod"),
            Some("api"),
            Some("cancelled"),
        );
        assert!(
            find_later_change_of_deployment(&target, &[failed.clone(), cancelled.clone()])
                .is_none()
        );

        let later = mk_change(
            "c4",
            now + ChronoDuration::minutes(5),
            Some(&cluster_id),
            Some("prod"),
            Some("api"),
            Some("succeeded"),
        );
        let candidates = [failed, cancelled, later];
        let found = find_later_change_of_deployment(&target, &candidates);
        assert_eq!(found.map(|c| c.id.as_str()), Some("c4"));
    }
}

#[cfg(test)]
#[path = "change_rollback_tests.rs"]
mod change_rollback_tests;
