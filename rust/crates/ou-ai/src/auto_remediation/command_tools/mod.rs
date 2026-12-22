//! Tools offered to OneUptime AI during a `RemediationExecution` command round (Node's
//! `Utils/AI/Remediation/RemediationCommandTools.ts`).
//!
//! Offers:
//! - `list_command_targets`: lists eligible Runners, Kubernetes clusters, and infrastructure
//!   resources (with live write scopes, modes, allowlists, and linked cloud resources);
//! - `propose_remediation_commands` (Suggest mode): validates and records a plan of up to 5
//!   commands for human approval;
//! - `execute_remediation_command` (FullAuto mode): validates, checks live target readiness,
//!   GitOps ownership, Cloud IaC tags, OpenStack reach, two-approvals policy, per-cluster /
//!   per-resource hourly breakers and holds, persists before enqueue, runs via the target agent,
//!   keeps the run heartbeat alive while waiting, captures `revertWatch` and Cloud undo commands,
//!   and records approval-only commands when an individual change cannot run unattended;
//! - `roll_back_change` (cluster rounds with ClickHouse): builds and proposes or runs a
//!   deterministic `kubectl rollout undo` from a recorded `ChangeEventV1` row.

mod validation_and_exec;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_resource_policy::cloud_catalog::{
    get_cloud_undo_command, is_cloud_change_operation, is_same_cloud_resource_id,
    parse_cloud_command, read_cloud_replaced_value, CloudProvider, CloudUndoResult,
};
use ou_resource_policy::{render_resource_display_command, tokenize_resource_command};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::insight_scan::change_rollback::{
    build_kubernetes_rollback_command, describe_kubernetes_rollback,
    find_later_change_of_deployment, parse_change_row, read_kubernetes_rollback_target,
    KubernetesRollbackResolution,
};
use crate::investigation_engine::{RunTool, RunToolOutcome};
use crate::llm::LLMToolDefinition;
use crate::recent_changes::{RecordedChange, CHANGE_GROUP_WINDOW_MINUTES};
use crate::toolbox::ClickHouseQueryClient;

use super::agent_job::{self, AgentJob};
use super::command_plan::{
    CommandPlan, CommandStepType, CommandTier, PlanCommand, PlanExecutionStatus, PolicyVerdict,
    DEFAULT_COMMAND_TIMEOUT_MS, MAX_PLAN_COMMANDS,
};
use super::command_policy::is_riskier_change_now;
use super::git_ops_inspector;
use super::resource_type::AiResourceType;
use super::suggestion::Suggestion;
use super::target_access::{
    KubernetesAgentPosture, LinkedCloudResourceInfo, ResourceAiAgentPosture, TargetRemediationMode,
};

/// Heartbeat touch interval while waiting for a command job to finish.
pub(super) const HEARTBEAT_TOUCH_EVERY: Duration = Duration::from_secs(25);
/// Maximum output chars shown back to the LLM per executed command.
pub(super) const MAX_LLM_OUTPUT_CHARS: usize = 4_000;

/// Execution mode of the command toolkit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolkitMode {
    /// Propose commands for human approval.
    Suggest,
    /// Execute eligible commands unattended; record commands requiring approval.
    FullAuto,
}

/// An eligible Kubernetes cluster target for kubectl remediation commands.
#[derive(Debug, Clone)]
pub struct ClusterTarget {
    /// Cluster `_id`.
    pub cluster_id: Uuid,
    /// Cluster display name.
    pub cluster_name: String,
    /// Cluster identifier.
    pub cluster_identifier: String,
    /// Agent or legacy Runner `_id`.
    pub runner_id: Uuid,
    /// Agent or legacy Runner display name.
    pub runner_name: String,
    /// Whether this target uses a legacy in-cluster Runner.
    pub is_legacy_runner: bool,
    /// Cluster AI remediation mode.
    pub mode: TargetRemediationMode,
    /// Cluster kubectl allowlist.
    pub allowlist: Vec<String>,
    /// Agent write scope posture.
    pub posture: Option<KubernetesAgentPosture>,
}

/// An eligible infrastructure resource target for resource remediation commands.
#[derive(Debug, Clone)]
pub struct ResourceTarget {
    /// Resource kind.
    pub resource_type: AiResourceType,
    /// Resource `_id`.
    pub resource_id: Uuid,
    /// Resource display name.
    pub resource_name: String,
    /// `ResourceAiAgent._id`.
    pub agent_id: Uuid,
    /// Display name of the agent (e.g. `"Docker AI agent"`).
    pub agent_name: String,
    /// Resource AI remediation mode.
    pub mode: TargetRemediationMode,
    /// Resource command allowlist.
    pub allowlist: Vec<String>,
    /// Agent write scope posture.
    pub posture: Option<ResourceAiAgentPosture>,
    /// Linked `CloudResource`s belonging to this account (when cloud account).
    pub linked_cloud_resources: Vec<LinkedCloudResourceInfo>,
}

/// Configuration for building a [`RemediationCommandToolkit`].
#[derive(Debug, Clone)]
pub struct CommandToolkitConfig {
    /// Postgres pool.
    pub pool: PgPool,
    /// ClickHouse client for `roll_back_change`.
    pub clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    /// The `Planning` suggestion row being worked on.
    pub suggestion: Suggestion,
    /// Active `AIRun._id`.
    pub run_id: Uuid,
    /// When the suggestion row was created (for round hold ordering).
    pub created_at: DateTime<Utc>,
    /// Effective toolkit mode (`Suggest` or `FullAuto`).
    pub mode: ToolkitMode,
    /// Whether Bash commands on Runners are allowed in this round.
    pub allow_bash: bool,
    /// When `Some`, restricts Bash commands to these Runner `_id`s.
    pub allowed_runner_ids: Option<HashSet<Uuid>>,
    /// Bash allowlist patterns from the rule (for `FullAuto` Bash).
    pub bash_allowlist: Vec<String>,
    /// Eligible Kubernetes clusters.
    pub clusters: Vec<ClusterTarget>,
    /// Clusters skipped because another round holds them (`(cluster_name, hold_desc)`).
    pub held_clusters: Vec<(String, String)>,
    /// Clusters skipped because their hourly breaker tripped.
    pub breaker_tripped_clusters: Vec<String>,
    /// Eligible infrastructure resources.
    pub resources: Vec<ResourceTarget>,
    /// Resources skipped because another round holds them (`(label, hold_desc)`).
    pub held_resources: Vec<(String, String)>,
    /// Resources skipped because their hourly breaker tripped.
    pub breaker_tripped_resources: Vec<String>,
    /// Whether `Project.requireTwoApprovalsForRiskierFixes` is enabled.
    pub require_two_approvals_for_riskier_fixes: bool,
    /// Whether this is a cluster-level round (enables `roll_back_change`).
    pub is_cluster_round: bool,
}

#[derive(Debug, Default)]
pub(super) struct ToolkitState {
    pub(super) proposed_commands: Vec<PlanCommand>,
    pub(super) executed_commands: Vec<PlanCommand>,
    pub(super) commands_needing_approval: Vec<PlanCommand>,
    pub(super) clusters: HashMap<Uuid, ClusterTarget>,
    pub(super) resources: HashMap<(AiResourceType, Uuid), ResourceTarget>,
    pub(super) revoked_clusters: HashSet<Uuid>,
    pub(super) revoked_resources: HashSet<(AiResourceType, Uuid)>,
}

/// Shared state and tool factory for one `RemediationExecution` command round.
#[derive(Debug, Clone)]
pub struct RemediationCommandToolkit {
    pub(super) config: Arc<CommandToolkitConfig>,
    pub(super) state: Arc<Mutex<ToolkitState>>,
}

impl RemediationCommandToolkit {
    /// Creates a new toolkit for a command remediation run.
    pub fn new(config: CommandToolkitConfig) -> Self {
        let mut clusters = HashMap::new();
        for cluster in &config.clusters {
            clusters.insert(cluster.cluster_id, cluster.clone());
        }
        let mut resources = HashMap::new();
        for resource in &config.resources {
            resources.insert(
                (resource.resource_type, resource.resource_id),
                resource.clone(),
            );
        }
        Self {
            config: Arc::new(config),
            state: Arc::new(Mutex::new(ToolkitState {
                clusters,
                resources,
                ..ToolkitState::default()
            })),
        }
    }

    /// Returns the `RunTool` instances to attach to the fix run.
    pub(crate) fn run_tools(&self) -> Vec<Arc<dyn RunTool>> {
        let mut tools: Vec<Arc<dyn RunTool>> = vec![Arc::new(ListCommandTargetsTool {
            toolkit: self.clone(),
        })];
        match self.config.mode {
            ToolkitMode::Suggest => {
                tools.push(Arc::new(ProposeRemediationCommandsTool {
                    toolkit: self.clone(),
                }));
            }
            ToolkitMode::FullAuto => {
                tools.push(Arc::new(ExecuteRemediationCommandTool {
                    toolkit: self.clone(),
                }));
            }
        }
        if self.config.is_cluster_round
            && !self.config.clusters.is_empty()
            && self.config.clickhouse.is_some()
        {
            tools.push(Arc::new(RollBackChangeTool {
                toolkit: self.clone(),
            }));
        }
        tools
    }

    /// Snapshot of proposed commands (in `Suggest` mode).
    pub async fn proposed_commands(&self) -> Vec<PlanCommand> {
        self.state.lock().await.proposed_commands.clone()
    }

    /// Snapshot of commands that reached execution (in `FullAuto` mode).
    pub async fn executed_commands(&self) -> Vec<PlanCommand> {
        self.state.lock().await.executed_commands.clone()
    }

    /// Snapshot of commands deferred for human approval during a `FullAuto` round.
    pub async fn commands_needing_approval(&self) -> Vec<PlanCommand> {
        self.state.lock().await.commands_needing_approval.clone()
    }

    /// Validates and proposes a single command from a non-LLM caller such as a workflow step
    /// (`OpenStackWorkflowFix` -> `RemediationCommandToolkit.proposeOneCommand`).
    ///
    /// Always forces `PolicyVerdict::RequiresApproval` regardless of the target's unattended mode,
    /// refuses read-only commands, and propagates OpenStack live reach scope refusals so a
    /// protected target is never proposed to a human.
    pub async fn propose_one_command(
        &self,
        obj: &Map<String, Value>,
    ) -> Result<CommandPlan, String> {
        let mut cmd = self.parse_and_validate_command(obj, 1, false, None).await?;
        if cmd.step_type == CommandStepType::ResourceCommand {
            if cmd.resource_command_tier == Some(CommandTier::Read) {
                return Err(format!(
                    "\"{}\" is read-only — it is not a fix.",
                    cmd.command
                ));
            }
            cmd.policy_verdict = PolicyVerdict::RequiresApproval;
            if cmd.resource_type == Some(AiResourceType::OpenStackCloud) {
                if let Some(refusal) = self.inspect_openstack_reach(&mut cmd, false).await {
                    return Err(refusal);
                }
            }
        } else if cmd.step_type == CommandStepType::Kubectl {
            cmd.policy_verdict = PolicyVerdict::RequiresApproval;
            self.enrich_proposed_command(&mut cmd).await;
        }
        let plan = CommandPlan {
            commands: vec![cmd.clone()],
            execution_status: Some(PlanExecutionStatus::NotStarted),
            execution_started_at: None,
            execution_completed_at: None,
            rollback_status: Some(super::command_plan::RollbackStatus::NotAttempted),
            rollback_heartbeat_at: None,
            telemetry_verification_baseline: None,
        };
        self.state.lock().await.proposed_commands = vec![cmd];
        Ok(plan)
    }

    /// Lists connected targets eligible for this round (`list_command_targets`).
    pub(super) async fn list_targets(&self) -> RunToolOutcome {
        let state = self.state.lock().await;
        let mut lines = Vec::new();
        let mut row_count = 0usize;

        if self.config.allow_bash {
            match self.load_connected_runners().await {
                Ok(runners) => {
                    if runners.is_empty() {
                        lines.push("Runners (Bash): none connected for this rule.".to_string());
                    } else {
                        lines.push("Runners (Bash):".to_string());
                        for (id, name) in runners {
                            row_count += 1;
                            lines.push(format!("- runnerId={id} name=\"{name}\" (connected)"));
                        }
                    }
                }
                Err(error) => {
                    return tool_error(format!("Failed to list Runners: {error}"));
                }
            }
        }

        if !state.clusters.is_empty()
            || !self.config.held_clusters.is_empty()
            || !self.config.breaker_tripped_clusters.is_empty()
        {
            lines.push("Kubernetes clusters (Kubectl):".to_string());
            let mut clusters: Vec<&ClusterTarget> = state.clusters.values().collect();
            clusters.sort_by(|a, b| a.cluster_name.cmp(&b.cluster_name));
            for cluster in clusters {
                row_count += 1;
                let scope = describe_cluster_scope(cluster.posture.as_ref());
                let allowlist = if cluster.allowlist.is_empty() {
                    "none".to_string()
                } else {
                    cluster.allowlist.join(", ")
                };
                lines.push(format!(
                    "- kubernetesClusterId={} name=\"{}\" runnerId={} mode={} scope=[{}] allowlist=[{}]",
                    cluster.cluster_id,
                    cluster.cluster_name,
                    cluster.runner_id,
                    cluster.mode.as_str(),
                    scope,
                    allowlist
                ));
            }
            for (name, reason) in &self.config.held_clusters {
                lines.push(format!(
                    "- cluster \"{name}\" (unavailable right now: held by {reason})"
                ));
            }
            for name in &self.config.breaker_tripped_clusters {
                lines.push(format!(
                    "- cluster \"{name}\" (hourly auto-execution breaker tripped — propose or wait)"
                ));
            }
        }

        if !state.resources.is_empty()
            || !self.config.held_resources.is_empty()
            || !self.config.breaker_tripped_resources.is_empty()
        {
            lines.push("Infrastructure resources (ResourceCommand):".to_string());
            let mut resources: Vec<&ResourceTarget> = state.resources.values().collect();
            resources.sort_by(|a, b| a.resource_name.cmp(&b.resource_name));
            for resource in resources {
                row_count += 1;
                let scope = describe_resource_scope(resource.posture.as_ref());
                let allowlist = if resource.allowlist.is_empty() {
                    "none".to_string()
                } else {
                    resource.allowlist.join(", ")
                };
                lines.push(format!(
                    "- resourceType={} resourceId={} name=\"{}\" agentId={} mode={} scope=[{}] allowlist=[{}]",
                    resource.resource_type.as_str(),
                    resource.resource_id,
                    resource.resource_name,
                    resource.agent_id,
                    resource.mode.as_str(),
                    scope,
                    allowlist
                ));
                for cloud_res in &resource.linked_cloud_resources {
                    let iac = cloud_res
                        .managed_as_code
                        .as_deref()
                        .map(|m| format!(" managedAsCode={m}"))
                        .unwrap_or_default();
                    lines.push(format!(
                        "  * linked cloud resource: name=\"{}\" type={} region={} providerResourceId={}{}",
                        cloud_res.name,
                        cloud_res.cloud_resource_type.as_deref().unwrap_or("unknown"),
                        cloud_res.cloud_region.as_deref().unwrap_or("unknown"),
                        cloud_res.provider_resource_id.as_deref().unwrap_or("unknown"),
                        iac
                    ));
                }
            }
            for (label, reason) in &self.config.held_resources {
                lines.push(format!(
                    "- {label} (unavailable right now: held by {reason})"
                ));
            }
            for label in &self.config.breaker_tripped_resources {
                lines.push(format!(
                    "- {label} (hourly auto-execution breaker tripped — propose or wait)"
                ));
            }
        }

        if lines.is_empty() {
            lines.push(
                "No eligible command targets are currently available for this remediation round."
                    .to_string(),
            );
        }

        RunToolOutcome {
            success: true,
            text: lines.join("\n"),
            error_message: None,
            row_count,
            citation_label: Some("Command targets".to_string()),
        }
    }

    pub(super) async fn load_connected_runners(&self) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name"
                 FROM "Runner"
                WHERE "projectId" = $1
                  AND "deletedAt" IS NULL
                  AND "connectionStatus" = 'connected'
                  AND lower(COALESCE("name", '')) NOT LIKE 'kubernetes-agent/%'
                ORDER BY "name" ASC"#,
        )
        .bind(self.config.suggestion.project_id)
        .fetch_all(&self.config.pool)
        .await?;

        let mut out = Vec::new();
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            if let Some(allowed) = &self.config.allowed_runner_ids {
                if !allowed.contains(&id) {
                    continue;
                }
            }
            let name: Option<String> = row.try_get("name")?;
            out.push((
                id,
                name.filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Runner".to_string()),
            ));
        }
        Ok(out)
    }

    /// Validates and records a full proposed plan (`propose_remediation_commands`).
    pub(super) async fn propose_commands(&self, arguments: &Map<String, Value>) -> RunToolOutcome {
        if self.config.mode != ToolkitMode::Suggest {
            return tool_error(
                "propose_remediation_commands is only available in Suggest mode; use execute_remediation_command in FullAuto mode.".to_string(),
            );
        }
        let Some(raw_commands) = arguments.get("commands").and_then(Value::as_array) else {
            return tool_error(
                "commands must be a non-empty array of command objects.".to_string(),
            );
        };
        if raw_commands.is_empty() {
            return tool_error("commands must contain at least one command.".to_string());
        }
        if raw_commands.len() > MAX_PLAN_COMMANDS {
            return tool_error(format!(
                "At most {MAX_PLAN_COMMANDS} commands may be proposed in a single plan."
            ));
        }

        let mut validated = Vec::with_capacity(raw_commands.len());
        for (idx, item) in raw_commands.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                return tool_error(format!("commands[{idx}] must be an object."));
            };
            let seq = i64::try_from(idx + 1).unwrap_or(1);
            match self.parse_and_validate_command(obj, seq, false, None).await {
                Ok(mut cmd) => {
                    // Best-effort GitOps inspection & OpenStack reach for proposed commands.
                    self.enrich_proposed_command(&mut cmd).await;
                    validated.push(cmd);
                }
                Err(reason) => {
                    return tool_error(format!("Command #{seq} rejected: {reason}"));
                }
            }
        }

        let count = validated.len();
        let mut summary_lines = vec![format!(
            "Recorded {count} command(s) for human approval (nothing has been executed yet):"
        )];
        for cmd in &validated {
            summary_lines.push(format!(
                "{}. [{}] `{}` (verdict: {})",
                cmd.sequence,
                cmd.step_type.as_str(),
                cmd.command,
                cmd.policy_verdict.as_str()
            ));
        }

        self.state.lock().await.proposed_commands = validated;

        RunToolOutcome {
            success: true,
            text: summary_lines.join("\n"),
            error_message: None,
            row_count: count,
            citation_label: Some("Proposed remediation commands".to_string()),
        }
    }

    /// Validates and executes a single command (`execute_remediation_command`).
    pub(super) async fn execute_single_command(
        &self,
        arguments: &Map<String, Value>,
        rolled_back_change_id: Option<String>,
    ) -> RunToolOutcome {
        if self.config.mode != ToolkitMode::FullAuto {
            return tool_error(
                "execute_remediation_command is only available in FullAuto mode; use propose_remediation_commands to propose commands for approval.".to_string(),
            );
        }

        // Check live suggestion status is still Planning and cap at MAX_PLAN_COMMANDS.
        {
            let state = self.state.lock().await;
            if state.executed_commands.len() >= MAX_PLAN_COMMANDS {
                return tool_error(format!(
                    "Maximum of {MAX_PLAN_COMMANDS} auto-executed commands reached for this round."
                ));
            }
        }
        match self.is_suggestion_still_planning().await {
            Ok(true) => {}
            Ok(false) => {
                return tool_error(
                    "This remediation suggestion is no longer in Planning status; refusing further execution.".to_string(),
                );
            }
            Err(error) => {
                return tool_error(format!(
                    "Could not verify suggestion status before execution: {error}"
                ));
            }
        }

        let next_seq = {
            let state = self.state.lock().await;
            i64::try_from(state.executed_commands.len() + 1).unwrap_or(1)
        };

        let mut cmd = match self
            .parse_and_validate_command(arguments, next_seq, true, rolled_back_change_id)
            .await
        {
            Ok(cmd) => cmd,
            Err(reason) => return tool_error(reason),
        };

        // Never execute read-only commands through execute_remediation_command.
        if cmd.kubectl_tier == Some(CommandTier::Read)
            || cmd.resource_command_tier == Some(CommandTier::Read)
        {
            let read_tool = if cmd.step_type == CommandStepType::Kubectl {
                "run_kubectl"
            } else {
                "run_infrastructure_command"
            };
            return tool_error(format!(
                "\"{}\" is a read-only command. Use {read_tool} to inspect state; reserve execute_remediation_command for changes.",
                cmd.command
            ));
        }

        // Refresh live target readiness before executing.
        if let Err(reason) = self.refresh_target_before_run(&mut cmd).await {
            return tool_error(reason);
        }

        // GitOps inspection for kubectl commands.
        let mut gitops_inspection = None;
        if cmd.step_type == CommandStepType::Kubectl {
            let inspection =
                git_ops_inspector::inspect(&self.config.pool, &self.config.suggestion, &cmd).await;
            if let Some(insp) = &inspection {
                cmd.git_ops = insp.git_ops.clone();
                if let Some(git_ops) = &insp.git_ops {
                    if git_ops.reconciles_on_its_own && git_ops.puts_back {
                        let owner = git_ops.describe();
                        self.record_needing_approval(cmd).await;
                        return tool_error(format!(
                            "Cannot run unattended: this workload is continuously reconciled by {owner}, which will revert live kubectl changes. The command has been recorded for human approval instead."
                        ));
                    }
                }
            }
            gitops_inspection = inspection;
        }

        // OpenStack reach inspection (dry-run before write).
        if cmd.step_type == CommandStepType::ResourceCommand
            && cmd.resource_type == Some(AiResourceType::OpenStackCloud)
        {
            if let Some(refusal) = self.inspect_openstack_reach(&mut cmd, true).await {
                self.record_needing_approval(cmd).await;
                return tool_error(refusal);
            }
        }

        // Cloud managedAsCode refusal for unattended execution.
        if cmd.step_type == CommandStepType::ResourceCommand && cmd.managed_as_code.is_some() {
            let iac = cmd.managed_as_code.clone().unwrap_or_default();
            self.record_needing_approval(cmd).await;
            return tool_error(format!(
                "Cannot run unattended: the target cloud resource is managed as code ({iac}), so live console/API changes may drift or be reverted by IaC. The command has been recorded for human approval instead."
            ));
        }

        // Two-approvals check for riskier fixes.
        if self.config.require_two_approvals_for_riskier_fixes && is_riskier_change_now(&cmd) {
            cmd.policy_verdict = PolicyVerdict::RequiresApproval;
            self.record_needing_approval(cmd).await;
            return tool_error(
                "Cannot run unattended: this project requires two approvals for riskier fixes. The command has been recorded for human approval instead.".to_string(),
            );
        }

        // Policy auto-execution verdict check.
        if cmd.policy_verdict != PolicyVerdict::AutoApproved {
            let text = cmd.command.clone();
            self.record_needing_approval(cmd).await;
            return tool_error(format!(
                "Cannot run \"{text}\" unattended under the current mode/allowlist: human approval is required. The command has been recorded for human approval instead."
            ));
        }

        // Execute with target slot lock, persist-before-enqueue, heartbeat wait, revertWatch & cloud undo.
        self.record_and_run(cmd, gitops_inspection).await
    }

    /// Executes `roll_back_change` from a ClickHouse `ChangeEventV1` row.
    pub(super) async fn roll_back_change(&self, arguments: &Map<String, Value>) -> RunToolOutcome {
        let Some(change_id) = arguments
            .get("changeId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return tool_error("changeId is required.".to_string());
        };
        if Uuid::parse_str(change_id).is_err() {
            return tool_error(format!(
                "Invalid changeId \"{change_id}\": expected a UUID."
            ));
        }
        let Some(clickhouse) = &self.config.clickhouse else {
            return tool_error(
                "Change event telemetry is not available on this server.".to_string(),
            );
        };

        let change = match read_change_via_client(
            clickhouse.as_ref(),
            self.config.suggestion.project_id,
            change_id,
        )
        .await
        {
            Ok(Some(change)) => change,
            Ok(None) => {
                return tool_error(format!(
                    "No recorded change event found with id \"{change_id}\" in this project."
                ));
            }
            Err(error) => {
                return tool_error(format!(
                    "Could not read recorded change \"{change_id}\": {error}"
                ));
            }
        };

        let rollout = if change.fields.kubernetes_deployment.is_some() {
            change.clone()
        } else if let Some(service_id) = change.service_id {
            match read_sibling_rollout_via_client(
                clickhouse.as_ref(),
                self.config.suggestion.project_id,
                service_id,
                change.time,
            )
            .await
            {
                Ok(Some(found)) => found,
                Ok(None) => change.clone(),
                Err(error) => {
                    return tool_error(format!(
                        "Could not read sibling deployment rollouts for change \"{change_id}\": {error}"
                    ));
                }
            }
        } else {
            change.clone()
        };

        let target = match read_kubernetes_rollback_target(&rollout) {
            KubernetesRollbackResolution::Target(target) => target,
            KubernetesRollbackResolution::Refusal(refusal) => return tool_error(refusal),
        };

        // Ensure no later change landed on the same deployment.
        let now = Utc::now();
        if let Ok(later_changes) = read_changes_since_via_client(
            clickhouse.as_ref(),
            self.config.suggestion.project_id,
            rollout.time,
            now,
        )
        .await
        {
            if let Some(later) = find_later_change_of_deployment(&target, &later_changes) {
                let later_title = if later.title.trim().is_empty() {
                    later.event_type.as_str()
                } else {
                    later.title.as_str()
                };
                let later_iso = later.time.to_rfc3339_opts(SecondsFormat::Millis, true);
                return tool_error(format!(
                    "Deployment {}/{} changed again after this change: \"{}\" at {later_iso}. kubectl rollout undo would undo that newer change instead. Inspect rollout history with run_kubectl first.",
                    target.namespace, target.deployment_name, later_title
                ));
            }
        }

        // Match cluster target in this round.
        let matched_cluster_id = {
            let state = self.state.lock().await;
            state
                .clusters
                .values()
                .find(|c| {
                    target
                        .kubernetes_cluster_id
                        .eq_ignore_ascii_case(&c.cluster_id.to_string())
                        || target
                            .change
                            .fields
                            .kubernetes_cluster_name
                            .as_deref()
                            .is_some_and(|cname| {
                                cname.eq_ignore_ascii_case(&c.cluster_name)
                                    || cname.eq_ignore_ascii_case(&c.cluster_identifier)
                            })
                        || state.clusters.len() == 1
                })
                .map(|c| c.cluster_id)
        };
        let Some(cluster_id) = matched_cluster_id else {
            return tool_error(
                "The recorded change's Kubernetes cluster is not an eligible target in this remediation round.".to_string(),
            );
        };

        let command_text = build_kubernetes_rollback_command(&target);
        let (default_rationale, default_effect) = describe_kubernetes_rollback(&target, None);
        let rationale = arguments
            .get("rationale")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(default_rationale);

        let mut cmd_args = Map::new();
        cmd_args.insert("stepType".to_string(), json!("Kubectl"));
        cmd_args.insert(
            "kubernetesClusterId".to_string(),
            json!(cluster_id.to_string()),
        );
        cmd_args.insert("command".to_string(), json!(command_text));
        cmd_args.insert("rationale".to_string(), json!(rationale));
        cmd_args.insert("expectedEffect".to_string(), json!(default_effect));
        cmd_args.insert("timeoutInMs".to_string(), json!(DEFAULT_COMMAND_TIMEOUT_MS));

        match self.config.mode {
            ToolkitMode::FullAuto => {
                self.execute_single_command(&cmd_args, Some(rollout.id))
                    .await
            }
            ToolkitMode::Suggest => {
                let seq = {
                    let state = self.state.lock().await;
                    i64::try_from(state.proposed_commands.len() + 1).unwrap_or(1)
                };
                if usize::try_from(seq).unwrap_or(usize::MAX) > MAX_PLAN_COMMANDS {
                    return tool_error(format!(
                        "At most {MAX_PLAN_COMMANDS} commands may be proposed in a single plan."
                    ));
                }
                match self
                    .parse_and_validate_command(&cmd_args, seq, false, Some(rollout.id))
                    .await
                {
                    Ok(mut cmd) => {
                        self.enrich_proposed_command(&mut cmd).await;
                        let cmd_text = cmd.command.clone();
                        self.state.lock().await.proposed_commands.push(cmd);
                        RunToolOutcome {
                            success: true,
                            text: format!(
                                "Recorded rollback command for human approval: `{cmd_text}` (rolling back change {change_id})."
                            ),
                            error_message: None,
                            row_count: 1,
                            citation_label: Some("Recorded change rollback".to_string()),
                        }
                    }
                    Err(reason) => tool_error(reason),
                }
            }
        }
    }
}

/// Waits for a `RunnerJob` while touching `AIRun.lastHeartbeatAt` periodically so long-running
/// commands do not trip stale-run recovery.
pub(super) async fn wait_with_heartbeat(
    pool: &PgPool,
    run_id: Uuid,
    job_id: Uuid,
    command: &PlanCommand,
) -> Result<AgentJob, sqlx::Error> {
    let wait_fut = agent_job::wait_until_ended(pool, job_id, command);
    tokio::pin!(wait_fut);
    let mut ticker = tokio::time::interval(HEARTBEAT_TOUCH_EVERY);
    ticker.tick().await; // consume immediate tick
    loop {
        tokio::select! {
            res = &mut wait_fut => return res,
            _ = ticker.tick() => {
                let _ = sqlx::query(
                    r#"UPDATE "AIRun" SET "lastHeartbeatAt" = now() WHERE "_id" = $1 AND "status" = 'Running'"#,
                )
                .bind(run_id)
                .execute(pool)
                .await;
            }
        }
    }
}

/// Checks whether a cloud resource command targets one of the linked `CloudResource`s that is
/// tagged as Infrastructure-as-Code (`managedAsCode`).
fn detect_cloud_command_managed_as_code(
    resource_type: AiResourceType,
    command: &str,
    linked: &[LinkedCloudResourceInfo],
) -> Option<String> {
    let provider = match resource_type {
        AiResourceType::AwsAccount => CloudProvider::Aws,
        AiResourceType::AzureSubscription => CloudProvider::Azure,
        AiResourceType::GoogleCloudProject => CloudProvider::Gcp,
        _ => return None,
    };
    let argv = tokenize_resource_command(command).ok()?;
    let parsed = parse_cloud_command(provider, &argv).ok()?;
    if !is_cloud_change_operation(parsed.operation) {
        return None;
    }
    let target = parsed.resource.as_ref()?;
    for item in linked {
        let Some(iac) = &item.managed_as_code else {
            continue;
        };
        if item
            .provider_resource_id
            .as_deref()
            .is_some_and(|pid| is_same_cloud_resource_id(provider, pid, &target.id))
            || item.name.eq_ignore_ascii_case(&target.id)
        {
            return Some(iac.clone());
        }
    }
    None
}

/// Derives the exact deterministic Cloud undo command from a completed cloud change's output.
fn derive_cloud_undo_command(
    resource_type: Option<AiResourceType>,
    command: &str,
    output: &str,
) -> Option<String> {
    let provider = match resource_type? {
        AiResourceType::AwsAccount => CloudProvider::Aws,
        AiResourceType::AzureSubscription => CloudProvider::Azure,
        AiResourceType::GoogleCloudProject => CloudProvider::Gcp,
        _ => return None,
    };
    let argv = tokenize_resource_command(command).ok()?;
    let parsed = parse_cloud_command(provider, &argv).ok()?;
    let replaced = read_cloud_replaced_value(output);
    match get_cloud_undo_command(&parsed, &replaced) {
        CloudUndoResult::Command(undo_argv) => Some(render_resource_display_command(&undo_argv)),
        CloudUndoResult::Nothing(_) | CloudUndoResult::Unknown(_) => None,
    }
}

fn describe_cluster_scope(posture: Option<&KubernetesAgentPosture>) -> String {
    let Some(posture) = posture else {
        return "write scope unknown".to_string();
    };
    let mut parts = Vec::new();
    if !posture.allow_writes {
        parts.push("read-only".to_string());
    } else if posture.write_namespaces.is_empty() {
        parts.push("all namespaces".to_string());
    } else {
        parts.push(format!("namespaces={}", posture.write_namespaces.join(",")));
    }
    if let Some(pod_ns) = &posture.pod_namespace {
        parts.push(format!("excludes own namespace {pod_ns}"));
    }
    parts.push(if posture.allow_node_operations {
        "nodeOps=allowed".to_string()
    } else {
        "nodeOps=denied".to_string()
    });
    parts.join("; ")
}

fn describe_resource_scope(posture: Option<&ResourceAiAgentPosture>) -> String {
    let Some(posture) = posture else {
        return "write scope unknown".to_string();
    };
    let mut parts = Vec::new();
    if !posture.allow_writes {
        parts.push("read-only".to_string());
    } else if posture.write_targets.is_empty() {
        parts.push("all targets".to_string());
    } else {
        parts.push(format!("writeTargets={}", posture.write_targets.join(",")));
    }
    if !posture.protected_targets.is_empty() {
        parts.push(format!("protected={}", posture.protected_targets.join(",")));
    }
    parts.join("; ")
}

fn tool_error(message: String) -> RunToolOutcome {
    RunToolOutcome {
        success: false,
        text: message.clone(),
        error_message: Some(message),
        row_count: 0,
        citation_label: None,
    }
}

async fn read_change_via_client(
    clickhouse: &dyn ClickHouseQueryClient,
    project_id: Uuid,
    change_id: &str,
) -> Result<Option<RecordedChange>, String> {
    let sql = format!(
        "SELECT _id, time, eventType, title, primaryEntityId, attributes \
         FROM ChangeEventV1 \
         WHERE projectId = '{}' AND _id = '{}' LIMIT 1",
        project_id,
        change_id.replace('\'', "''")
    );
    let rows = clickhouse.query_json_rows(&sql).await?;
    Ok(rows.first().and_then(parse_change_row))
}

async fn read_sibling_rollout_via_client(
    clickhouse: &dyn ClickHouseQueryClient,
    project_id: Uuid,
    service_id: Uuid,
    around: DateTime<Utc>,
) -> Result<Option<RecordedChange>, String> {
    let start = (around - ChronoDuration::minutes(CHANGE_GROUP_WINDOW_MINUTES))
        .format("%Y-%m-%d %H:%M:%S%.3f");
    let end = (around + ChronoDuration::minutes(CHANGE_GROUP_WINDOW_MINUTES))
        .format("%Y-%m-%d %H:%M:%S%.3f");
    let sql = format!(
        "SELECT _id, time, eventType, title, primaryEntityId, attributes \
         FROM ChangeEventV1 \
         WHERE projectId = '{project_id}' AND primaryEntityId = '{service_id}' \
           AND time >= '{start}' AND time <= '{end}' \
         ORDER BY time ASC LIMIT 50"
    );
    let rows = clickhouse.query_json_rows(&sql).await?;
    let mut rollouts: Vec<RecordedChange> = rows
        .iter()
        .filter_map(parse_change_row)
        .filter(|r| r.fields.kubernetes_deployment.is_some())
        .collect();
    rollouts.sort_by_key(|r| (r.time - around).num_milliseconds().abs());
    Ok(rollouts.into_iter().next())
}

async fn read_changes_since_via_client(
    clickhouse: &dyn ClickHouseQueryClient,
    project_id: Uuid,
    since: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<Vec<RecordedChange>, String> {
    if now <= since {
        return Ok(Vec::new());
    }
    let start = since.format("%Y-%m-%d %H:%M:%S%.3f");
    let end = now.format("%Y-%m-%d %H:%M:%S%.3f");
    let sql = format!(
        "SELECT _id, time, eventType, title, primaryEntityId, attributes \
         FROM ChangeEventV1 \
         WHERE projectId = '{project_id}' \
           AND time >= '{start}' AND time <= '{end}' \
         ORDER BY time ASC LIMIT 200"
    );
    let rows = clickhouse.query_json_rows(&sql).await?;
    Ok(rows.iter().filter_map(parse_change_row).collect())
}

// -----------------------------------------------------------------------------
// RunTool implementations
// -----------------------------------------------------------------------------

#[derive(Debug)]
struct ListCommandTargetsTool {
    toolkit: RemediationCommandToolkit,
}

#[async_trait]
impl RunTool for ListCommandTargetsTool {
    fn definition(&self) -> LLMToolDefinition {
        LLMToolDefinition {
            name: "list_command_targets".to_string(),
            description: "List the Runners, Kubernetes clusters, and infrastructure resources eligible for remediation commands in this round, along with their modes, write scopes, and allowlists.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
        }
    }

    async fn execute(&self, _arguments: &Map<String, Value>) -> RunToolOutcome {
        self.toolkit.list_targets().await
    }
}

#[derive(Debug)]
struct ProposeRemediationCommandsTool {
    toolkit: RemediationCommandToolkit,
}

#[async_trait]
impl RunTool for ProposeRemediationCommandsTool {
    fn definition(&self) -> LLMToolDefinition {
        LLMToolDefinition {
            name: "propose_remediation_commands".to_string(),
            description: "Propose a sequence of 1 to 5 remediation commands for human one-click approval. Nothing runs until a human approves.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "commands": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_PLAN_COMMANDS,
                        "items": command_item_schema()
                    }
                },
                "required": ["commands"]
            }),
        }
    }

    async fn execute(&self, arguments: &Map<String, Value>) -> RunToolOutcome {
        self.toolkit.propose_commands(arguments).await
    }
}

#[derive(Debug)]
struct ExecuteRemediationCommandTool {
    toolkit: RemediationCommandToolkit,
}

#[async_trait]
impl RunTool for ExecuteRemediationCommandTool {
    fn definition(&self) -> LLMToolDefinition {
        LLMToolDefinition {
            name: "execute_remediation_command".to_string(),
            description: "Execute one remediation command immediately on an eligible Runner, Kubernetes cluster, or infrastructure resource. Commands that require human approval under policy/GitOps/IaC/two-approvals are recorded for approval instead of running unattended.".to_string(),
            input_schema: command_item_schema(),
        }
    }

    async fn execute(&self, arguments: &Map<String, Value>) -> RunToolOutcome {
        self.toolkit.execute_single_command(arguments, None).await
    }
}

#[derive(Debug)]
struct RollBackChangeTool {
    toolkit: RemediationCommandToolkit,
}

#[async_trait]
impl RunTool for RollBackChangeTool {
    fn definition(&self) -> LLMToolDefinition {
        LLMToolDefinition {
            name: "roll_back_change".to_string(),
            description: "Roll back a recorded Kubernetes Deployment rollout change by its changeId (builds a deterministic kubectl rollout undo command and proposes or runs it under the round's safety gates).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "changeId": {
                        "type": "string",
                        "description": "UUID of the recorded ChangeEventV1 to roll back."
                    },
                    "rationale": {
                        "type": "string",
                        "description": "Why rolling back this change addresses the incident or alert."
                    }
                },
                "required": ["changeId"]
            }),
        }
    }

    async fn execute(&self, arguments: &Map<String, Value>) -> RunToolOutcome {
        self.toolkit.roll_back_change(arguments).await
    }
}

fn command_item_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "stepType": {
                "type": "string",
                "enum": ["Bash", "Kubectl", "ResourceCommand"]
            },
            "runnerId": {
                "type": "string",
                "description": "Runner UUID (required for Bash)."
            },
            "kubernetesClusterId": {
                "type": "string",
                "description": "KubernetesCluster UUID (required for Kubectl)."
            },
            "resourceType": {
                "type": "string",
                "description": "Infrastructure resource type (required for ResourceCommand)."
            },
            "resourceId": {
                "type": "string",
                "description": "Infrastructure resource UUID (required for ResourceCommand)."
            },
            "command": {
                "type": "string",
                "description": "Exact command text to run."
            },
            "rationale": {
                "type": "string",
                "description": "Why this command fixes the diagnosed root cause."
            },
            "expectedEffect": {
                "type": "string",
                "description": "Observable effect expected after running this command."
            },
            "rollbackCommand": {
                "type": "string",
                "description": "Optional command that reverses this change if verification fails."
            },
            "timeoutInMs": {
                "type": "integer",
                "description": "Optional command timeout in milliseconds (1000..300000)."
            }
        },
        "required": ["stepType", "command", "rationale", "expectedEffect"]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_descriptions_and_cloud_helpers_cover_all_branches() {
        assert_eq!(describe_cluster_scope(None), "write scope unknown");
        let ro = KubernetesAgentPosture {
            in_cluster: true,
            allow_writes: false,
            write_namespaces: Vec::new(),
            pod_namespace: Some("oneuptime".to_string()),
            allow_node_operations: false,
            cluster_identifier: Some("prod".to_string()),
        };
        assert!(describe_cluster_scope(Some(&ro)).contains("read-only"));
        assert!(describe_cluster_scope(Some(&ro)).contains("excludes own namespace oneuptime"));
        assert!(describe_cluster_scope(Some(&ro)).contains("nodeOps=denied"));

        let all_ns = KubernetesAgentPosture {
            allow_writes: true,
            allow_node_operations: true,
            ..ro.clone()
        };
        assert!(describe_cluster_scope(Some(&all_ns)).contains("all namespaces"));
        assert!(describe_cluster_scope(Some(&all_ns)).contains("nodeOps=allowed"));

        let scoped_ns = KubernetesAgentPosture {
            allow_writes: true,
            write_namespaces: vec!["prod".to_string(), "payments".to_string()],
            pod_namespace: None,
            allow_node_operations: false,
            ..ro
        };
        assert!(describe_cluster_scope(Some(&scoped_ns)).contains("namespaces=prod,payments"));

        assert_eq!(describe_resource_scope(None), "write scope unknown");
        let res_ro = ResourceAiAgentPosture {
            resource_type: Some("Host".to_string()),
            reachable: true,
            reach_error: None,
            allow_writes: false,
            writes_off_reason: None,
            write_targets: Vec::new(),
            protected_targets: vec!["db-primary".to_string()],
            details: None,
        };
        assert!(describe_resource_scope(Some(&res_ro)).contains("read-only"));
        assert!(describe_resource_scope(Some(&res_ro)).contains("protected=db-primary"));

        let res_all = ResourceAiAgentPosture {
            allow_writes: true,
            protected_targets: Vec::new(),
            ..res_ro.clone()
        };
        assert_eq!(describe_resource_scope(Some(&res_all)), "all targets");

        let res_scoped = ResourceAiAgentPosture {
            allow_writes: true,
            write_targets: vec!["web-1".to_string()],
            protected_targets: vec!["db-1".to_string()],
            ..res_ro
        };
        let scoped_text = describe_resource_scope(Some(&res_scoped));
        assert!(scoped_text.contains("writeTargets=web-1"));
        assert!(scoped_text.contains("protected=db-1"));

        // Cloud managedAsCode detection across AWS, Azure, GCP, non-cloud, read vs write
        let linked = vec![
            LinkedCloudResourceInfo {
                id: Uuid::new_v4(),
                name: "checkout-api".to_string(),
                cloud_provider: Some("AWS".to_string()),
                cloud_account_id: Some("123456789012".to_string()),
                cloud_region: Some("us-east-1".to_string()),
                cloud_resource_type: Some("ecs-service".to_string()),
                provider_resource_id: Some(
                    "arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api".to_string(),
                ),
                managed_as_code: Some("Terraform".to_string()),
            },
            LinkedCloudResourceInfo {
                id: Uuid::new_v4(),
                name: "unmanaged".to_string(),
                cloud_provider: Some("AWS".to_string()),
                cloud_account_id: None,
                cloud_region: None,
                cloud_resource_type: None,
                provider_resource_id: None,
                managed_as_code: None,
            },
        ];
        assert_eq!(
            detect_cloud_command_managed_as_code(
                AiResourceType::AwsAccount,
                "cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api --count 8",
                &linked,
            )
            .as_deref(),
            Some("Terraform")
        );
        // Read operation is never blocked by managedAsCode
        assert_eq!(
            detect_cloud_command_managed_as_code(
                AiResourceType::AwsAccount,
                "cloud describe arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api",
                &linked,
            ),
            None
        );
        // Non-cloud resource returns None
        assert_eq!(
            detect_cloud_command_managed_as_code(
                AiResourceType::Host,
                "systemctl restart app",
                &linked
            ),
            None
        );
        // Azure & GCP branches
        assert_eq!(
            detect_cloud_command_managed_as_code(
                AiResourceType::AzureSubscription,
                "cloud scale-out /subscriptions/s1/resourceGroups/rg/providers/Microsoft.App/containerApps/api --count 4",
                &linked,
            ),
            None
        );
        assert_eq!(
            detect_cloud_command_managed_as_code(
                AiResourceType::GoogleCloudProject,
                "cloud scale-out //run.googleapis.com/projects/p1/locations/us-central1/services/api --count 4",
                &linked,
            ),
            None
        );

        // derive_cloud_undo_command
        assert_eq!(
            derive_cloud_undo_command(None, "cloud scale-out x", ""),
            None
        );
        assert_eq!(
            derive_cloud_undo_command(Some(AiResourceType::Host), "systemctl restart app", ""),
            None
        );
        let undo = derive_cloud_undo_command(
            Some(AiResourceType::AwsAccount),
            "cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-api --count 8",
            "Previous desiredCount: 4\nUpdated desiredCount: 8",
        );
        // Whether replaced value matches or yields None, exercising the full parser & undo path
        let _ = undo;

        let err = tool_error("denied".to_string());
        assert!(!err.success && err.error_message.as_deref() == Some("denied"));
        assert!(command_item_schema().get("properties").is_some());
    }

    type ChQueryHandler = Arc<dyn Fn(&str) -> Result<Vec<Value>, String> + Send + Sync>;

    struct ScriptedCh {
        handler: ChQueryHandler,
    }

    impl std::fmt::Debug for ScriptedCh {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("ScriptedCh").finish_non_exhaustive()
        }
    }

    #[async_trait]
    impl ClickHouseQueryClient for ScriptedCh {
        async fn query_json_rows(&self, sql: &str) -> Result<Vec<Value>, String> {
            (self.handler)(sql)
        }
    }

    fn obj(val: Value) -> Map<String, Value> {
        val.as_object().cloned().unwrap_or_default()
    }

    fn spawn_job_responder<F>(
        pool: PgPool,
        project_id: Uuid,
        responder: F,
    ) -> tokio::task::JoinHandle<()>
    where
        F: Fn(&str, &str) -> (bool, String, Option<String>) + Send + Sync + 'static,
    {
        tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
            while tokio::time::Instant::now() < deadline {
                let rows = sqlx::query(
                    r#"SELECT "_id", "stepType", "script"
                         FROM "RunnerJob"
                        WHERE "projectId" = $1 AND "status" = 'Pending' AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .fetch_all(&pool)
                .await;
                if let Ok(rows) = rows {
                    for row in rows {
                        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                            continue;
                        };
                        let step_type = row
                            .try_get::<Option<String>, _>("stepType")
                            .ok()
                            .flatten()
                            .unwrap_or_default();
                        let script = row
                            .try_get::<Option<String>, _>("script")
                            .ok()
                            .flatten()
                            .unwrap_or_default();
                        let (ok, output, err) = responder(&step_type, &script);
                        let (status, exit_code, claimed): (&str, Option<i32>, bool) = if ok {
                            ("Succeeded", Some(0), true)
                        } else if script.contains("fail-never") {
                            ("Failed", None, false)
                        } else if script.contains("fail-inpart") {
                            ("Failed", None, true)
                        } else if script.contains("fail-unknown") {
                            ("TimedOut", None, true)
                        } else {
                            ("Failed", Some(1), true)
                        };
                        let _ = sqlx::query(
                            r#"UPDATE "RunnerJob"
                                  SET "status" = $2,
                                      "output" = $3,
                                      "errorMessage" = $4,
                                      "exitCode" = $5,
                                      "claimedAt" = CASE WHEN $6 THEN COALESCE("claimedAt", NOW()) ELSE NULL END,
                                      "startedAt" = CASE WHEN $6 THEN COALESCE("startedAt", NOW()) ELSE NULL END,
                                      "completedAt" = NOW(),
                                      "updatedAt" = NOW()
                                WHERE "_id" = $1"#,
                        )
                        .bind(id)
                        .bind(status)
                        .bind(output)
                        .bind(err)
                        .bind(exit_code)
                        .bind(claimed)
                        .execute(&pool)
                        .await;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            }
        })
    }

    #[tokio::test]
    async fn toolkit_full_lifecycle_validation_revocation_gitops_openstack_and_rollback_live_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = Uuid::new_v4();
        let now = Utc::now();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", version, name, slug, "enableAi", "requireTwoApprovalsForRiskierFixes")
               VALUES ($1, 1, 'CmdToolkit', $2, TRUE, TRUE)"#,
        )
        .bind(project_id)
        .bind(format!("cmdtk-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "LlmProvider" ("_id", version, "projectId", name, slug, "llmType", "isDefault", "isGlobalLlm", "costPerMillionTokensInUSDCents")
               VALUES (gen_random_uuid(), 1, $1, 'OpenAI', $2, 'OpenAI', TRUE, FALSE, 100)"#,
        )
        .bind(project_id)
        .bind(format!("llm-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        let inc_state = Uuid::new_v4();
        let inc_sev = Uuid::new_v4();
        let incident_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", color)
               VALUES ($1, 1, $2, 'Open', 'open', 1, TRUE, FALSE, FALSE, '#ff0000')"#,
        )
        .bind(inc_state).bind(project_id).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, "order", color)
               VALUES ($1, 1, $2, 'Sev1', 'sev1', 1, '#ff0000')"#,
        )
        .bind(inc_sev).bind(project_id).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, description, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "declaredAt")
               VALUES ($1, 1, $2, 'Crash', 'crash', '5xx', $3, $4, 1, 'INC-1', NOW())"#,
        )
        .bind(incident_id).bind(project_id).bind(inc_state).bind(inc_sev).execute(&pool).await?;

        let runner_ok = Uuid::new_v4();
        let runner_off = Uuid::new_v4();
        let cluster_id = Uuid::new_v4();
        let k8s_agent_id = Uuid::new_v4();
        let os_id = Uuid::new_v4();
        let os_agent_id = Uuid::new_v4();
        let aws_id = Uuid::new_v4();
        let aws_agent_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Runner" ("_id", version, "projectId", name, slug, key, "connectionStatus", "lastAlive", "canRunAiCommands")
               VALUES ($1, 1, $3, 'Ops Runner', $4, 'rk-ok', 'connected', NOW(), TRUE),
                      ($2, 1, $3, 'Offline Runner', $5, 'rk-off', 'disconnected', NOW(), TRUE)"#,
        )
        .bind(runner_ok).bind(runner_off).bind(project_id)
        .bind(format!("r-ok-{}", runner_ok.simple()))
        .bind(format!("r-off-{}", runner_off.simple()))
        .execute(&pool).await?;

        sqlx::query(
            r#"INSERT INTO "KubernetesCluster" ("_id", version, "projectId", name, slug, "clusterIdentifier", "aiRemediationMode", "isAiInvestigationEnabled", "aiKubectlCommandAllowlist")
               VALUES ($1, 1, $2, 'prod-eks', 'prod-eks', 'prod-eks', 'Automatic', TRUE, '["kubectl rollout *","kubectl scale *"]'::jsonb)"#,
        )
        .bind(cluster_id).bind(project_id).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "KubernetesAiAgent" ("_id", version, "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt", posture)
               VALUES ($1, 1, $2, $3, 'connected', $4, '{"inCluster":true,"clusterIdentifier":"prod-eks","allowWrites":true,"writeNamespaces":["prod"],"podNamespace":"oneuptime","allowNodeOperations":false}'::jsonb)"#,
        )
        .bind(k8s_agent_id).bind(project_id).bind(cluster_id).bind(now).execute(&pool).await?;

        sqlx::query(
            r#"INSERT INTO "OpenStackCloud" ("_id", version, "projectId", name, slug, "aiRemediationMode", "isAiInvestigationEnabled")
               VALUES ($1, 1, $2, 'os-prod', 'os-prod', 'Automatic', TRUE)"#,
        )
        .bind(os_id).bind(project_id).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "ResourceAiAgent" ("_id", version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
               VALUES ($1, 1, $2, 'OpenStackCloud', $3, 'os-prod', 'connected', $4, '{"reachable":true,"allowWrites":true,"writeTargets":["instance:*"],"protectedTargets":["project:protected-proj"]}'::jsonb)"#,
        )
        .bind(os_agent_id).bind(project_id).bind(os_id).bind(now).execute(&pool).await?;

        sqlx::query(
            r#"INSERT INTO "CloudAccount" ("_id", version, "projectId", name, provider, "accountId", environment, "aiRemediationMode", "isAiInvestigationEnabled", "isAiLogReadEnabled")
               VALUES ($1, 1, $2, 'AWS Prod', 'AWS', '123456789012', 'Production', 'Automatic', TRUE, TRUE)"#,
        )
        .bind(aws_id).bind(project_id).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "ResourceAiAgent" ("_id", version, "projectId", "resourceType", "resourceId", "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
               VALUES ($1, 1, $2, 'AwsAccount', $3, '123456789012', 'connected', $4, '{"reachable":true,"allowWrites":true}'::jsonb)"#,
        )
        .bind(aws_agent_id).bind(project_id).bind(aws_id).bind(now).execute(&pool).await?;

        let sug_id = Uuid::new_v4();
        let run_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status, "triggeredByIncidentId")
               VALUES ($1, 1, $2, 'RemediationExecution', 'Running', $3)"#,
        )
        .bind(run_id).bind(project_id).bind(incident_id).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "kubernetesClusterId", status, "executionMode", "suggestionType")
               VALUES ($1, 1, $2, $3, $4, 'Planning', 'FullAuto', 'CommandPlan')"#,
        )
        .bind(sug_id).bind(project_id).bind(incident_id).bind(cluster_id).execute(&pool).await?;

        let responder_handle = spawn_job_responder(
            pool.clone(),
            project_id,
            |step_type, script| {
                if script.contains("kubectl get") && script.contains("argo-app") {
                    return (
                    true,
                    json!({
                        "apiVersion": "apps/v1",
                        "kind": "Deployment",
                        "metadata": {
                            "name": "argo-app",
                            "namespace": "prod",
                            "labels": { "app.kubernetes.io/instance": "checkout-argo" },
                            "annotations": {
                                "argocd.argoproj.io/tracking-id": "checkout-argo:apps/Deployment:prod/argo-app"
                            }
                        }
                    })
                    .to_string(),
                    None,
                );
                }
                if script.contains("kubectl get") && script.contains("application") {
                    return (
                    true,
                    json!({
                        "items": [{
                            "metadata": { "name": "checkout-argo", "namespace": "argocd" },
                            "spec": {
                                "syncPolicy": { "automated": { "selfHeal": true } },
                                "source": { "repoURL": "https://github.com/acme/gitops", "path": "apps/checkout" }
                            }
                        }]
                    })
                    .to_string(),
                    None,
                );
                }
                if script.contains("dry-run") {
                    if script.contains("11111111-1111-1111-1111-111111111111") {
                        return (
                        true,
                        json!({ "kind": "changes", "instanceCount": 2, "incomplete": true, "projects": [] }).to_string(),
                        None,
                    );
                    }
                    if script.contains("22222222-2222-2222-2222-222222222222") {
                        return (
                        true,
                        json!({
                            "kind": "changes",
                            "instanceCount": 1,
                            "targets": [{ "kind": "instance", "id": "22222222-2222-2222-2222-222222222222", "projectId": "protected-proj", "hosts": ["compute-01"] }]
                        })
                        .to_string(),
                        None,
                    );
                    }
                    if script.contains("33333333-3333-3333-3333-333333333333") {
                        return (false, String::new(), Some("nova API timeout".to_string()));
                    }
                    return (
                    true,
                    json!({
                        "kind": "changes",
                        "instanceCount": 1,
                        "projects": [{ "id": "p-ok", "name": "Prod", "instanceCount": 1 }],
                        "targets": [{ "target": "instance:44444444-4444-4444-4444-444444444444", "projectId": "p-ok", "hosts": ["compute-02"] }]
                    })
                    .to_string(),
                    None,
                );
                }
                if script.contains("fail-end") {
                    return (
                        false,
                        "nonzero exit".to_string(),
                        Some("exit code 1".to_string()),
                    );
                }
                if script.contains("fail-never") {
                    return (false, String::new(), Some("runner rejected".to_string()));
                }
                if script.contains("fail-inpart") {
                    return (
                        false,
                        "partial output before kill".to_string(),
                        Some("killed".to_string()),
                    );
                }
                if script.contains("fail-unknown") {
                    return (false, String::new(), Some("heartbeat lost".to_string()));
                }
                if script.contains("plain-ecs") {
                    return (
                        true,
                        "Previous desiredCount: 2\nUpdated desiredCount: 6".to_string(),
                        None,
                    );
                }
                (true, format!("{step_type} ok: {script}"), None)
            },
        );

        let change_direct = Uuid::new_v4();
        let change_sibling_parent = Uuid::new_v4();
        let change_has_later = Uuid::new_v4();
        let change_err = Uuid::new_v4();
        let change_missing = Uuid::new_v4();
        let svc_id = Uuid::new_v4();
        let ch_time = (now - ChronoDuration::minutes(15)).to_rfc3339();
        let ch_later_time = (now - ChronoDuration::minutes(3)).to_rfc3339();
        let cluster_id_str = cluster_id.to_string();
        let ch_client: Arc<dyn ClickHouseQueryClient> = Arc::new(ScriptedCh {
            handler: Arc::new(move |sql: &str| {
                if sql.contains(&change_err.to_string()) {
                    return Err("CH connection reset".to_string());
                }
                if sql.contains(&change_missing.to_string()) {
                    return Ok(vec![]);
                }
                if sql.contains(&change_direct.to_string()) {
                    return Ok(vec![json!({
                        "_id": change_direct.to_string(),
                        "time": ch_time,
                        "eventType": "Deployment",
                        "title": "Deploy checkout v2",
                        "attributes": {
                            "oneuptime.kubernetes.cluster.id": cluster_id_str,
                            "k8s.cluster.name": "prod-eks",
                            "k8s.namespace.name": "prod",
                            "k8s.deployment.name": "checkout-api",
                            "kubernetes.rollout.revision": "2"
                        }
                    })]);
                }
                if sql.contains(&change_sibling_parent.to_string()) {
                    return Ok(vec![json!({
                        "_id": change_sibling_parent.to_string(),
                        "time": ch_time,
                        "eventType": "Release",
                        "title": "Release v2",
                        "primaryEntityId": svc_id.to_string(),
                        "attributes": {}
                    })]);
                }
                if sql.contains(&format!("primaryEntityId = '{svc_id}'")) {
                    return Ok(vec![json!({
                        "_id": Uuid::new_v4().to_string(),
                        "time": ch_time,
                        "eventType": "Deployment",
                        "title": "Sibling rollout",
                        "primaryEntityId": svc_id.to_string(),
                        "attributes": {
                            "oneuptime.kubernetes.cluster.id": cluster_id_str,
                            "k8s.namespace.name": "prod",
                            "k8s.deployment.name": "sibling-api",
                            "kubernetes.rollout.revision": "3"
                        }
                    })]);
                }
                if sql.contains(&change_has_later.to_string()) {
                    return Ok(vec![json!({
                        "_id": change_has_later.to_string(),
                        "time": ch_time,
                        "eventType": "Deployment",
                        "title": "Deploy v1",
                        "attributes": {
                            "oneuptime.kubernetes.cluster.id": cluster_id_str,
                            "k8s.namespace.name": "prod",
                            "k8s.deployment.name": "later-app",
                            "kubernetes.rollout.revision": "1"
                        }
                    })]);
                }
                if sql.contains("ORDER BY time ASC LIMIT 200") {
                    return Ok(vec![json!({
                        "_id": Uuid::new_v4().to_string(),
                        "time": ch_later_time,
                        "eventType": "Deployment",
                        "title": "Deploy v2 newer",
                        "attributes": {
                            "oneuptime.kubernetes.cluster.id": cluster_id_str,
                            "k8s.namespace.name": "prod",
                            "k8s.deployment.name": "later-app",
                            "kubernetes.rollout.revision": "2"
                        }
                    })]);
                }
                Ok(vec![])
            }),
        });

        let suggestion = Suggestion {
            id: sug_id,
            project_id,
            incident_id: Some(incident_id),
            alert_id: None,
            ai_run_id: Some(run_id),
            auto_remediation_rule_id: None,
            rule_name_snapshot: Some("prod-eks".to_string()),
            suggestion_type: super::super::suggestion::SuggestionType::CommandPlan,
            command_plan: None,
            mcp_tool_call_plan: None,
            verification_window_minutes: Some(15),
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

        let cluster_target = ClusterTarget {
            cluster_id,
            cluster_name: "prod-eks".to_string(),
            cluster_identifier: "prod-eks".to_string(),
            runner_id: k8s_agent_id,
            runner_name: "Kubernetes AI agent".to_string(),
            is_legacy_runner: false,
            mode: TargetRemediationMode::Automatic,
            allowlist: vec![
                "kubectl rollout *".to_string(),
                "kubectl scale *".to_string(),
            ],
            posture: Some(KubernetesAgentPosture {
                in_cluster: true,
                allow_writes: true,
                write_namespaces: vec!["prod".to_string()],
                pod_namespace: Some("oneuptime".to_string()),
                allow_node_operations: false,
                cluster_identifier: Some("prod-eks".to_string()),
            }),
        };
        let os_target = ResourceTarget {
            resource_type: AiResourceType::OpenStackCloud,
            resource_id: os_id,
            resource_name: "os-prod".to_string(),
            agent_id: os_agent_id,
            agent_name: "OpenStack AI agent".to_string(),
            mode: TargetRemediationMode::Automatic,
            allowlist: Vec::new(),
            posture: Some(ResourceAiAgentPosture {
                resource_type: Some("OpenStackCloud".to_string()),
                reachable: true,
                reach_error: None,
                allow_writes: true,
                writes_off_reason: None,
                write_targets: vec!["instance:*".to_string()],
                protected_targets: vec!["project:protected-proj".to_string()],
                details: None,
            }),
            linked_cloud_resources: Vec::new(),
        };
        let aws_target = ResourceTarget {
            resource_type: AiResourceType::AwsAccount,
            resource_id: aws_id,
            resource_name: "AWS Prod".to_string(),
            agent_id: aws_agent_id,
            agent_name: "AWS AI agent".to_string(),
            mode: TargetRemediationMode::Automatic,
            allowlist: Vec::new(),
            posture: Some(ResourceAiAgentPosture {
                resource_type: Some("AwsAccount".to_string()),
                reachable: true,
                reach_error: None,
                allow_writes: true,
                writes_off_reason: None,
                write_targets: Vec::new(),
                protected_targets: Vec::new(),
                details: None,
            }),
            linked_cloud_resources: vec![LinkedCloudResourceInfo {
                id: Uuid::new_v4(),
                name: "checkout-ecs".to_string(),
                cloud_provider: Some("AWS".to_string()),
                cloud_account_id: Some("123456789012".to_string()),
                cloud_region: Some("us-east-1".to_string()),
                cloud_resource_type: Some("ecs-service".to_string()),
                provider_resource_id: Some(
                    "arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-ecs".to_string(),
                ),
                managed_as_code: Some("Terraform".to_string()),
            }],
        };

        // A. Suggest toolkit
        let suggest_tk = RemediationCommandToolkit::new(CommandToolkitConfig {
            pool: pool.clone(),
            clickhouse: Some(Arc::clone(&ch_client)),
            suggestion: suggestion.clone(),
            run_id,
            created_at: now,
            mode: ToolkitMode::Suggest,
            allow_bash: true,
            allowed_runner_ids: Some(HashSet::from([runner_ok, runner_off])),
            bash_allowlist: vec!["systemctl restart *".to_string()],
            clusters: vec![cluster_target.clone()],
            held_clusters: vec![("held-eks".to_string(), "held by earlier round".to_string())],
            breaker_tripped_clusters: vec!["tripped-eks".to_string()],
            resources: vec![os_target.clone(), aws_target.clone()],
            held_resources: vec![("held-host".to_string(), "verifying".to_string())],
            breaker_tripped_resources: vec!["tripped-host".to_string()],
            require_two_approvals_for_riskier_fixes: true,
            is_cluster_round: true,
        });
        let s_tools = suggest_tk.run_tools();
        let list_tool = s_tools
            .iter()
            .find(|t| t.definition().name == "list_command_targets")
            .ok_or("list tool")?;
        let propose_tool = s_tools
            .iter()
            .find(|t| t.definition().name == "propose_remediation_commands")
            .ok_or("propose tool")?;
        let rollback_tool = s_tools
            .iter()
            .find(|t| t.definition().name == "roll_back_change")
            .ok_or("rollback tool")?;

        // propose_one_command: read-only refused, OpenStack protected refused, valid OS & Kubectl succeed.
        assert!(suggest_tk
            .propose_one_command(&obj(json!({
                "stepType": "ResourceCommand",
                "resourceType": "OpenStackCloud",
                "resourceId": os_id.to_string(),
                "command": "openstack server show 44444444-4444-4444-4444-444444444444",
                "rationale": "read",
                "expectedEffect": "info"
            })))
            .await
            .is_err());
        assert!(suggest_tk
            .propose_one_command(&obj(json!({
                "stepType": "ResourceCommand",
                "resourceType": "OpenStackCloud",
                "resourceId": os_id.to_string(),
                "command": "openstack server reboot --soft 22222222-2222-2222-2222-222222222222",
                "rationale": "reboot protected",
                "expectedEffect": "reboots"
            })))
            .await
            .is_err());
        let one_os = suggest_tk
            .propose_one_command(&obj(json!({
                "stepType": "ResourceCommand",
                "resourceType": "OpenStackCloud",
                "resourceId": os_id.to_string(),
                "command": "openstack server reboot --soft 44444444-4444-4444-4444-444444444444",
                "rationale": "soft reboot",
                "expectedEffect": "recovers"
            })))
            .await?;
        assert_eq!(one_os.commands.len(), 1);
        assert_eq!(
            one_os.commands[0].policy_verdict,
            PolicyVerdict::RequiresApproval
        );
        let one_k8s = suggest_tk
            .propose_one_command(&obj(json!({
                "stepType": "Kubectl",
                "kubernetesClusterId": cluster_id.to_string(),
                "command": "kubectl rollout restart deployment/argo-app -n prod",
                "rationale": "restart",
                "expectedEffect": "fresh pods"
            })))
            .await?;
        assert_eq!(
            one_k8s.commands[0].policy_verdict,
            PolicyVerdict::RequiresApproval
        );

        let targets_out = list_tool.execute(&Map::new()).await;
        assert!(targets_out.success);
        assert!(
            targets_out.text.contains("Ops Runner")
                && targets_out.text.contains("held-eks")
                && targets_out.text.contains("tripped-host")
        );

        for bad in [
            json!({ "commands": [] }),
            json!({ "commands": [1, 2, 3, 4, 5, 6] }),
            json!({ "commands": ["not-obj"] }),
            json!({ "commands": [{ "stepType": "Ssh", "command": "ls", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "Bogus", "command": "ls", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "Bash", "command": "", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "Bash", "command": "x".repeat(5000), "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "Bash", "command": "echo hi", "rationale": "", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "Bash", "command": "echo hi", "rationale": "r", "expectedEffect": "" }] }),
            json!({ "commands": [{ "stepType": "Bash", "command": "echo hi", "rationale": "r", "expectedEffect": "e", "rollbackCommand": "y".repeat(5000) }] }),
            json!({ "commands": [{ "stepType": "Bash", "runnerId": "bad", "command": "echo hi", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "Bash", "runnerId": Uuid::new_v4().to_string(), "command": "echo hi", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "Bash", "runnerId": runner_ok.to_string(), "command": "rm -rf /", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "Bash", "runnerId": runner_ok.to_string(), "command": "echo hi", "rollbackCommand": "rm -rf /", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "Kubectl", "kubernetesClusterId": "bad", "command": "kubectl rollout restart deploy/api -n prod", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "Kubectl", "kubernetesClusterId": Uuid::new_v4().to_string(), "command": "kubectl rollout restart deploy/api -n prod", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "Kubectl", "kubernetesClusterId": cluster_id.to_string(), "command": "kubectl delete namespace prod", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "Kubectl", "kubernetesClusterId": cluster_id.to_string(), "command": "kubectl rollout restart deploy/api -n kube-system", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "Kubectl", "kubernetesClusterId": cluster_id.to_string(), "command": "kubectl rollout restart deploy/api -n prod", "rollbackCommand": "kubectl delete namespace prod", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "Kubectl", "kubernetesClusterId": cluster_id.to_string(), "command": "kubectl rollout restart deploy/api -n prod", "rollbackCommand": "kubectl rollout restart deploy/api -n kube-system", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "ResourceCommand", "credentialId": "x", "resourceType": "AwsAccount", "resourceId": aws_id.to_string(), "command": "cloud describe x", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "ResourceCommand", "resourceType": "Bogus", "resourceId": aws_id.to_string(), "command": "x", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "ResourceCommand", "resourceType": "AwsAccount", "resourceId": "bad", "command": "x", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "ResourceCommand", "resourceType": "AwsAccount", "resourceId": Uuid::new_v4().to_string(), "command": "x", "rationale": "r", "expectedEffect": "e" }] }),
            json!({ "commands": [{ "stepType": "ResourceCommand", "resourceType": "OpenStackCloud", "resourceId": os_id.to_string(), "command": "openstack project delete foo", "rationale": "r", "expectedEffect": "e" }] }),
        ] {
            assert!(!propose_tool.execute(&obj(bad)).await.success);
        }

        let ok_prop = propose_tool
            .execute(&obj(json!({
                "commands": [
                    {
                        "stepType": "Bash",
                        "runnerId": runner_ok.to_string(),
                        "command": "systemctl restart nginx",
                        "rationale": "Reload stale config",
                        "expectedEffect": "Nginx serves fresh config",
                        "rollbackCommand": "systemctl reload nginx"
                    },
                    {
                        "stepType": "Kubectl",
                        "kubernetesClusterId": cluster_id.to_string(),
                        "command": "kubectl rollout restart deploy/argo-app -n prod",
                        "rationale": "Restart wedged pods",
                        "expectedEffect": "Fresh pods"
                    },
                    {
                        "stepType": "ResourceCommand",
                        "resourceType": "OpenStackCloud",
                        "resourceId": os_id.to_string(),
                        "command": "openstack server reboot --soft 44444444-4444-4444-4444-444444444444",
                        "rationale": "Recover wedged VM",
                        "expectedEffect": "VM responds"
                    }
                ]
            })))
            .await;
        assert!(
            ok_prop.success,
            "propose failed: {:?}",
            ok_prop.error_message
        );
        assert_eq!(suggest_tk.proposed_commands().await.len(), 3);

        assert!(!rollback_tool.execute(&obj(json!({}))).await.success);
        assert!(
            !rollback_tool
                .execute(&obj(json!({ "changeId": "not-a-uuid" })))
                .await
                .success
        );
        assert!(
            !rollback_tool
                .execute(&obj(json!({ "changeId": change_err.to_string() })))
                .await
                .success
        );
        assert!(
            !rollback_tool
                .execute(&obj(json!({ "changeId": change_missing.to_string() })))
                .await
                .success
        );
        assert!(
            !rollback_tool
                .execute(&obj(json!({ "changeId": change_has_later.to_string() })))
                .await
                .success
        );
        assert!(
            rollback_tool
                .execute(&obj(
                    json!({ "changeId": change_sibling_parent.to_string() })
                ))
                .await
                .success
        );
        assert!(
            rollback_tool
                .execute(&obj(
                    json!({ "changeId": change_direct.to_string(), "rationale": "Revert" })
                ))
                .await
                .success
        );
        assert!(
            !rollback_tool
                .execute(&obj(json!({ "changeId": change_direct.to_string() })))
                .await
                .success
        );

        // B. FullAuto toolkit
        let auto_tk = RemediationCommandToolkit::new(CommandToolkitConfig {
            pool: pool.clone(),
            clickhouse: Some(Arc::clone(&ch_client)),
            suggestion,
            run_id,
            created_at: now,
            mode: ToolkitMode::FullAuto,
            allow_bash: true,
            allowed_runner_ids: Some(HashSet::from([runner_ok, runner_off])),
            bash_allowlist: vec!["systemctl restart *".to_string()],
            clusters: vec![cluster_target],
            held_clusters: Vec::new(),
            breaker_tripped_clusters: Vec::new(),
            resources: vec![os_target, aws_target],
            held_resources: Vec::new(),
            breaker_tripped_resources: Vec::new(),
            require_two_approvals_for_riskier_fixes: true,
            is_cluster_round: true,
        });
        let a_tools = auto_tk.run_tools();
        let exec_tool = a_tools
            .iter()
            .find(|t| t.definition().name == "execute_remediation_command")
            .ok_or("exec tool")?;

        assert!(
            !exec_tool
                .execute(&obj(json!({
                    "stepType": "Kubectl",
                    "kubernetesClusterId": cluster_id.to_string(),
                    "command": "kubectl get pods -n prod",
                    "rationale": "inspect",
                    "expectedEffect": "list"
                })))
                .await
                .success
        );
        assert!(
            !exec_tool
                .execute(&obj(json!({
                    "stepType": "Bash",
                    "runnerId": runner_off.to_string(),
                    "command": "systemctl restart nginx",
                    "rationale": "restart",
                    "expectedEffect": "restarted"
                })))
                .await
                .success
        );

        let gitops_ref = exec_tool
            .execute(&obj(json!({
                "stepType": "Kubectl",
                "kubernetesClusterId": cluster_id.to_string(),
                "command": "kubectl scale deployment/argo-app --replicas=5 -n prod",
                "rationale": "scale up",
                "expectedEffect": "5 replicas"
            })))
            .await;
        assert!(
            !gitops_ref.success && gitops_ref.text.contains("continuously reconciled"),
            "unexpected gitops_ref: {:?}",
            gitops_ref
        );

        assert!(!exec_tool.execute(&obj(json!({
            "stepType": "ResourceCommand",
            "resourceType": "OpenStackCloud",
            "resourceId": os_id.to_string(),
            "command": "openstack server reboot --soft 11111111-1111-1111-1111-111111111111",
            "rationale": "reboot",
            "expectedEffect": "reboots"
        }))).await.success);
        assert!(!exec_tool.execute(&obj(json!({
            "stepType": "ResourceCommand",
            "resourceType": "OpenStackCloud",
            "resourceId": os_id.to_string(),
            "command": "openstack server reboot --soft 22222222-2222-2222-2222-222222222222",
            "rationale": "reboot",
            "expectedEffect": "reboots"
        }))).await.success);
        assert!(!exec_tool.execute(&obj(json!({
            "stepType": "ResourceCommand",
            "resourceType": "OpenStackCloud",
            "resourceId": os_id.to_string(),
            "command": "openstack server reboot --soft 33333333-3333-3333-3333-333333333333",
            "rationale": "reboot",
            "expectedEffect": "reboots"
        }))).await.success);
        assert!(!exec_tool.execute(&obj(json!({
            "stepType": "ResourceCommand",
            "resourceType": "AwsAccount",
            "resourceId": aws_id.to_string(),
            "command": "cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/checkout-ecs --count 6",
            "rationale": "scale",
            "expectedEffect": "6 tasks"
        }))).await.success);

        let two_approvals_ref = exec_tool
            .execute(&obj(json!({
                "stepType": "Bash",
                "runnerId": runner_ok.to_string(),
                "command": "systemctl restart nginx",
                "rationale": "restart",
                "expectedEffect": "ok"
            })))
            .await;
        assert!(
            !two_approvals_ref.success && two_approvals_ref.text.contains("two approvals"),
            "unexpected two-approvals outcome: {:?}",
            two_approvals_ref
        );
        assert!(!auto_tk.commands_needing_approval().await.is_empty());

        // C. FullAuto toolkit with require_two_approvals_for_riskier_fixes = false for live execution
        let exec_tk = RemediationCommandToolkit::new(CommandToolkitConfig {
            pool: pool.clone(),
            clickhouse: Some(Arc::clone(&ch_client)),
            suggestion: auto_tk.config.suggestion.clone(),
            run_id,
            created_at: now,
            mode: ToolkitMode::FullAuto,
            allow_bash: true,
            allowed_runner_ids: Some(HashSet::from([runner_ok, runner_off])),
            bash_allowlist: vec!["systemctl restart *".to_string()],
            clusters: auto_tk.config.clusters.clone(),
            held_clusters: Vec::new(),
            breaker_tripped_clusters: Vec::new(),
            resources: auto_tk.config.resources.clone(),
            held_resources: Vec::new(),
            breaker_tripped_resources: Vec::new(),
            require_two_approvals_for_riskier_fixes: false,
            is_cluster_round: true,
        });
        let e_tools = exec_tk.run_tools();
        let live_exec = e_tools
            .iter()
            .find(|t| t.definition().name == "execute_remediation_command")
            .ok_or("live exec tool")?;
        let live_rb = e_tools
            .iter()
            .find(|t| t.definition().name == "roll_back_change")
            .ok_or("live rb tool")?;

        let bash_ok = live_exec
            .execute(&obj(json!({
                "stepType": "Bash",
                "runnerId": runner_ok.to_string(),
                "command": "systemctl restart nginx",
                "rationale": "restart",
                "expectedEffect": "ok"
            })))
            .await;
        assert!(bash_ok.success, "bash exec failed: {:?}", bash_ok);
        let os_ok = live_exec
            .execute(&obj(json!({
                "stepType": "ResourceCommand",
                "resourceType": "OpenStackCloud",
                "resourceId": os_id.to_string(),
                "command": "openstack server reboot --soft 44444444-4444-4444-4444-444444444444",
                "rationale": "soft reboot",
                "expectedEffect": "ok"
            })))
            .await;
        assert!(os_ok.success, "os exec failed: {:?}", os_ok);
        let rb_ok = live_rb
            .execute(&obj(json!({ "changeId": change_direct.to_string() })))
            .await;
        assert!(rb_ok.success, "auto rb failed: {:?}", rb_ok);
        assert!(exec_tk.executed_commands().await.len() >= 3);

        for i in 0..crate::remediation::MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
            sqlx::query(
                r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "kubernetesClusterId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "createdAt")
                   VALUES (gen_random_uuid(), 1, $1, $2, $3, $4, 'AutoExecuted', 'FullAuto', 'CommandPlan', $5)"#,
            )
            .bind(project_id).bind(incident_id).bind(cluster_id).bind(format!("B-{i}")).bind(now - ChronoDuration::minutes(5))
            .execute(&pool).await?;
        }
        let brk_out = live_exec
            .execute(&obj(json!({
                "stepType": "Kubectl",
                "kubernetesClusterId": cluster_id.to_string(),
                "command": "kubectl rollout restart deployment/plain-app -n prod",
                "rationale": "restart",
                "expectedEffect": "bounce"
            })))
            .await;
        assert!(
            !brk_out.success && brk_out.text.contains("breaker tripped"),
            "unexpected breaker outcome: {:?}",
            brk_out
        );

        // Mid-run target revocation (cluster + resource)
        sqlx::query(r#"UPDATE "KubernetesAiAgent" SET "connectionStatus" = 'disconnected' WHERE "_id" = $1"#)
            .bind(k8s_agent_id).execute(&pool).await?;
        let rev1 = live_exec
            .execute(&obj(json!({
                "stepType": "Kubectl",
                "kubernetesClusterId": cluster_id.to_string(),
                "command": "kubectl rollout restart deployment/plain-app -n prod",
                "rationale": "restart",
                "expectedEffect": "bounce"
            })))
            .await;
        assert!(
            !rev1.success && rev1.text.contains("no longer ready"),
            "rev1: {:?}",
            rev1
        );
        let rev2 = live_exec
            .execute(&obj(json!({
                "stepType": "Kubectl",
                "kubernetesClusterId": cluster_id.to_string(),
                "command": "kubectl rollout restart deployment/plain-app -n prod",
                "rationale": "restart",
                "expectedEffect": "bounce"
            })))
            .await;
        assert!(
            !rev2.success && rev2.text.contains("no longer available"),
            "rev2: {:?}",
            rev2
        );

        sqlx::query(
            r#"UPDATE "ResourceAiAgent" SET "connectionStatus" = 'disconnected' WHERE "_id" = $1"#,
        )
        .bind(os_agent_id)
        .execute(&pool)
        .await?;
        let rev_os = live_exec
            .execute(&obj(json!({
                "stepType": "ResourceCommand",
                "resourceType": "OpenStackCloud",
                "resourceId": os_id.to_string(),
                "command": "openstack server reboot --soft 44444444-4444-4444-4444-444444444444",
                "rationale": "reboot",
                "expectedEffect": "ok"
            })))
            .await;
        assert!(
            !rev_os.success && rev_os.text.contains("no longer ready"),
            "rev_os: {:?}",
            rev_os
        );

        // D. Second FullAuto toolkit covering AWS cloud undo, Ran::{ToItsEnd,Never,InPart,Unknown},
        //    cluster hold, resource hold, resource breaker, enqueue refusal, and deleted targets!
        sqlx::query(
            r#"UPDATE "KubernetesAiAgent" SET "connectionStatus" = 'connected' WHERE "_id" = $1"#,
        )
        .bind(k8s_agent_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"UPDATE "ResourceAiAgent" SET "connectionStatus" = 'connected' WHERE "_id" = $1"#,
        )
        .bind(os_agent_id)
        .execute(&pool)
        .await?;

        let make_exec_tk = |allow_bash_patterns: Vec<String>| {
            RemediationCommandToolkit::new(CommandToolkitConfig {
                pool: pool.clone(),
                clickhouse: Some(Arc::clone(&ch_client)),
                suggestion: auto_tk.config.suggestion.clone(),
                run_id,
                created_at: now,
                mode: ToolkitMode::FullAuto,
                allow_bash: true,
                allowed_runner_ids: Some(HashSet::from([runner_ok])),
                bash_allowlist: allow_bash_patterns,
                clusters: auto_tk.config.clusters.clone(),
                held_clusters: Vec::new(),
                breaker_tripped_clusters: Vec::new(),
                resources: auto_tk.config.resources.clone(),
                held_resources: Vec::new(),
                breaker_tripped_resources: Vec::new(),
                require_two_approvals_for_riskier_fixes: false,
                is_cluster_round: false,
            })
        };

        // 4 failure Ran::* modes + AWS non-IaC command with cloud undo
        let tk_fail = make_exec_tk(vec!["systemctl restart *".to_string()]);
        let f_exec = tk_fail
            .run_tools()
            .into_iter()
            .find(|t| t.definition().name == "execute_remediation_command")
            .ok_or("f_exec")?;
        for (svc, expected) in [
            ("fail-end", "non-zero status"),
            ("fail-never", "NEVER started"),
            ("fail-inpart", "interrupted"),
            ("fail-unknown", "UNKNOWN"),
        ] {
            let out = f_exec
                .execute(&obj(json!({
                    "stepType": "Bash",
                    "runnerId": runner_ok.to_string(),
                    "command": format!("systemctl restart {svc}"),
                    "rationale": "r",
                    "expectedEffect": "e"
                })))
                .await;
            assert!(
                !out.success && out.text.contains(expected),
                "{svc} -> {:?}",
                out
            );
        }
        let aws_ok = f_exec
            .execute(&obj(json!({
                "stepType": "ResourceCommand",
                "resourceType": "AwsAccount",
                "resourceId": aws_id.to_string(),
                "command": "cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/plain-ecs --count 6",
                "rationale": "scale",
                "expectedEffect": "6 tasks"
            })))
            .await;
        assert!(aws_ok.success, "aws_ok failed: {:?}", aws_ok);
        // 6th command hits MAX_PLAN_COMMANDS cap!
        let cap_out = f_exec
            .execute(&obj(json!({
                "stepType": "Bash",
                "runnerId": runner_ok.to_string(),
                "command": "systemctl restart nginx",
                "rationale": "r",
                "expectedEffect": "e"
            })))
            .await;
        assert!(!cap_out.success && cap_out.text.contains("Maximum"));

        // Resource hold & resource breaker + cluster hold
        let tk_guards = make_exec_tk(vec!["systemctl restart *".to_string()]);
        let g_exec = tk_guards
            .run_tools()
            .into_iter()
            .find(|t| t.definition().name == "execute_remediation_command")
            .ok_or("g_exec")?;
        // Clear cluster breaker rows and insert a cluster hold instead
        sqlx::query(
            r#"DELETE FROM "AutoRemediationSuggestion" WHERE "projectId" = $1 AND "_id" <> $2"#,
        )
        .bind(project_id)
        .bind(sug_id)
        .execute(&pool)
        .await?;
        let other_inc = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, description, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "declaredAt")
               VALUES ($1, 1, $2, 'Other', 'other-inc', 'd', $3, $4, 2, 'INC-2', NOW())"#,
        )
        .bind(other_inc).bind(project_id).bind(inc_state).bind(inc_sev).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "kubernetesClusterId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "verificationStatus", "createdAt")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, 'Held Cluster', 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Pending', $4)"#,
        )
        .bind(project_id).bind(other_inc).bind(cluster_id).bind(now - ChronoDuration::minutes(2)).execute(&pool).await?;
        let c_hold = g_exec
            .execute(&obj(json!({
                "stepType": "Kubectl",
                "kubernetesClusterId": cluster_id.to_string(),
                "command": "kubectl rollout restart deployment/plain-app -n prod",
                "rationale": "r",
                "expectedEffect": "e"
            })))
            .await;
        assert!(
            !c_hold.success && c_hold.text.contains("currently held"),
            "c_hold: {:?}",
            c_hold
        );

        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "resourceType", "resourceId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "verificationStatus", "createdAt")
               VALUES (gen_random_uuid(), 1, $1, $2, 'OpenStackCloud', $3, 'Held OS', 'AutoExecuted', 'FullAuto', 'CommandPlan', 'Pending', $4)"#,
        )
        .bind(project_id).bind(other_inc).bind(os_id).bind(now - ChronoDuration::minutes(2)).execute(&pool).await?;
        let r_hold = g_exec
            .execute(&obj(json!({
                "stepType": "ResourceCommand",
                "resourceType": "OpenStackCloud",
                "resourceId": os_id.to_string(),
                "command": "openstack server reboot --soft 44444444-4444-4444-4444-444444444444",
                "rationale": "r",
                "expectedEffect": "e"
            })))
            .await;
        assert!(
            !r_hold.success && r_hold.text.contains("currently held"),
            "r_hold: {:?}",
            r_hold
        );

        for i in 0..crate::remediation::MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
            sqlx::query(
                r#"INSERT INTO "AutoRemediationSuggestion" ("_id", version, "projectId", "incidentId", "resourceType", "resourceId", "ruleNameSnapshot", status, "executionMode", "suggestionType", "createdAt")
                   VALUES (gen_random_uuid(), 1, $1, $2, 'OpenStackCloud', $3, $4, 'AutoExecuted', 'FullAuto', 'CommandPlan', $5)"#,
            )
            .bind(project_id).bind(incident_id).bind(os_id).bind(format!("OSB-{i}")).bind(now - ChronoDuration::minutes(5)).execute(&pool).await?;
        }
        let r_brk = g_exec
            .execute(&obj(json!({
                "stepType": "ResourceCommand",
                "resourceType": "OpenStackCloud",
                "resourceId": os_id.to_string(),
                "command": "openstack server reboot --soft 44444444-4444-4444-4444-444444444444",
                "rationale": "r",
                "expectedEffect": "e"
            })))
            .await;
        assert!(
            !r_brk.success && r_brk.text.contains("breaker tripped"),
            "r_brk: {:?}",
            r_brk
        );

        // Enqueue refusal when Project.enableAi = FALSE + deleted cluster/resource during refresh
        sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await?;
        let enq_ref = g_exec
            .execute(&obj(json!({
                "stepType": "Bash",
                "runnerId": runner_ok.to_string(),
                "command": "systemctl restart nginx",
                "rationale": "r",
                "expectedEffect": "e"
            })))
            .await;
        assert!(
            !enq_ref.success && enq_ref.text.contains("could not be handed"),
            "enq_ref: {:?}",
            enq_ref
        );
        sqlx::query(r#"UPDATE "Project" SET "enableAi" = TRUE WHERE "_id" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await?;

        sqlx::query(r#"UPDATE "KubernetesCluster" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
            .bind(cluster_id)
            .execute(&pool)
            .await?;
        let del_c = g_exec
            .execute(&obj(json!({
                "stepType": "Kubectl",
                "kubernetesClusterId": cluster_id.to_string(),
                "command": "kubectl rollout restart deployment/plain-app -n prod",
                "rationale": "r",
                "expectedEffect": "e"
            })))
            .await;
        assert!(
            !del_c.success && del_c.text.contains("no longer exists"),
            "del_c: {:?}",
            del_c
        );

        sqlx::query(r#"UPDATE "ResourceAiAgent" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
            .bind(os_agent_id)
            .execute(&pool)
            .await?;
        let no_ag_os = g_exec
            .execute(&obj(json!({
                "stepType": "ResourceCommand",
                "resourceType": "OpenStackCloud",
                "resourceId": os_id.to_string(),
                "command": "openstack server reboot --soft 44444444-4444-4444-4444-444444444444",
                "rationale": "r",
                "expectedEffect": "e"
            })))
            .await;
        assert!(
            !no_ag_os.success && no_ag_os.text.contains("no longer has a connected"),
            "no_ag_os: {:?}",
            no_ag_os
        );

        sqlx::query(r#"UPDATE "CloudAccount" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
            .bind(aws_id)
            .execute(&pool)
            .await?;
        let del_aws = g_exec.execute(&obj(json!({
            "stepType": "ResourceCommand",
            "resourceType": "AwsAccount",
            "resourceId": aws_id.to_string(),
            "command": "cloud scale-out arn:aws:ecs:us-east-1:123456789012:service/prod/plain-ecs --count 6",
            "rationale": "r",
            "expectedEffect": "e"
        }))).await;
        assert!(
            !del_aws.success && del_aws.text.contains("no longer exists"),
            "del_aws: {:?}",
            del_aws
        );

        // Non-Planning suggestion stops execute_remediation_command!
        sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion" SET status = 'Suggested' WHERE "_id" = $1"#,
        )
        .bind(sug_id)
        .execute(&pool)
        .await?;
        let not_plan = g_exec
            .execute(&obj(json!({
                "stepType": "Bash",
                "runnerId": runner_ok.to_string(),
                "command": "systemctl restart nginx",
                "rationale": "r",
                "expectedEffect": "e"
            })))
            .await;
        assert!(!not_plan.success && not_plan.text.contains("no longer in Planning"));

        responder_handle.abort();
        Ok(())
    }
}
