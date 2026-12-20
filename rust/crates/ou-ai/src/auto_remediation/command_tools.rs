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

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_kubectl_policy::kubectl_policy::KubectlCommandTier;
use ou_kubectl_policy::kubectl_write_scope::{
    get_refusal as get_kubectl_write_scope_refusal, KubectlWriteScopeInput,
};
use ou_model_hooks::js;
use ou_resource_policy::cloud_catalog::{
    get_cloud_undo_command, is_cloud_change_operation, is_same_cloud_resource_id,
    parse_cloud_command, read_cloud_replaced_value, CloudProvider, CloudUndoResult,
};
use ou_resource_policy::openstack::{
    get_openstack_dry_run_command, get_openstack_live_scope_refusal, OpenStackLiveTarget,
};
use ou_resource_policy::{
    evaluate_command as evaluate_resource_command,
    evaluate_for_auto_execution as evaluate_resource_auto_execution, get_write_scope_refusal,
    render_resource_display_command, tokenize_resource_command, AutoExecutionVerdict,
    ResourceCommandTier,
};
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
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use crate::toolbox::ClickHouseQueryClient;

use super::agent_job::{self, AgentJob, HandOverError, Ran};
use super::breakers::{
    find_round_holding_cluster_conn, find_round_holding_resource_conn,
    get_cluster_breaker_state_conn, get_resource_breaker_state_conn, RoundReference,
    TargetSlotLock, INLINE_COMMAND_STEP_ID_PREFIX,
};
use super::command_plan::{
    CommandPlan, CommandRun, CommandRunStatus, CommandStepType, CommandTier, PlanCommand,
    PlanExecutionStatus, PolicyVerdict, DEFAULT_COMMAND_TIMEOUT_MS, MAX_COMMAND_LENGTH_CHARS,
    MAX_COMMAND_TIMEOUT_MS, MAX_PLAN_COMMANDS, MIN_COMMAND_TIMEOUT_MS,
};
use super::command_policy::{
    evaluate_bash_command, get_auto_execution_disqualifier, get_deny_reason, is_riskier_change_now,
    BashPolicyVerdict,
};
use super::git_ops_inspector;
use super::iso_time;
use super::resource_type::AiResourceType;
use super::stored_plan;
use super::suggestion::{Suggestion, SuggestionStatus};
use super::target_access::{
    get_status_for_cluster, get_status_for_resource, KubernetesAgentPosture,
    LinkedCloudResourceInfo, ResourceAiAgentPosture, TargetRemediationMode,
};

/// Heartbeat touch interval while waiting for a command job to finish.
const HEARTBEAT_TOUCH_EVERY: Duration = Duration::from_secs(25);
/// Maximum output chars shown back to the LLM per executed command.
const MAX_LLM_OUTPUT_CHARS: usize = 4_000;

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
struct ToolkitState {
    proposed_commands: Vec<PlanCommand>,
    executed_commands: Vec<PlanCommand>,
    commands_needing_approval: Vec<PlanCommand>,
    clusters: HashMap<Uuid, ClusterTarget>,
    resources: HashMap<(AiResourceType, Uuid), ResourceTarget>,
    revoked_clusters: HashSet<Uuid>,
    revoked_resources: HashSet<(AiResourceType, Uuid)>,
}

/// Shared state and tool factory for one `RemediationExecution` command round.
#[derive(Debug, Clone)]
pub struct RemediationCommandToolkit {
    config: Arc<CommandToolkitConfig>,
    state: Arc<Mutex<ToolkitState>>,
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
    async fn list_targets(&self) -> RunToolOutcome {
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

    async fn load_connected_runners(&self) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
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
    async fn propose_commands(&self, arguments: &Map<String, Value>) -> RunToolOutcome {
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
    async fn execute_single_command(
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
    async fn roll_back_change(&self, arguments: &Map<String, Value>) -> RunToolOutcome {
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

    /// Parses and validates a command object (`parseAndValidateCommand`).
    async fn parse_and_validate_command(
        &self,
        obj: &Map<String, Value>,
        sequence: i64,
        is_full_auto: bool,
        rolled_back_change_id: Option<String>,
    ) -> Result<PlanCommand, String> {
        let step_type_raw = obj
            .get("stepType")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let step_type = CommandStepType::from_value(step_type_raw).ok_or_else(|| {
            format!("stepType must be Bash, Kubectl, or ResourceCommand (got \"{step_type_raw}\").")
        })?;
        if step_type == CommandStepType::Ssh {
            return Err("SSH commands are not supported.".to_string());
        }

        let command_raw = obj
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if command_raw.is_empty() {
            return Err("command must be a non-empty string.".to_string());
        }
        if js::length(command_raw) > MAX_COMMAND_LENGTH_CHARS {
            return Err(format!(
                "command exceeds maximum length of {MAX_COMMAND_LENGTH_CHARS} characters."
            ));
        }

        let rationale = obj
            .get("rationale")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        if rationale.is_empty() {
            return Err("rationale is required.".to_string());
        }
        let expected_effect = obj
            .get("expectedEffect")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        if expected_effect.is_empty() {
            return Err("expectedEffect is required.".to_string());
        }

        let rollback_command = obj
            .get("rollbackCommand")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(undo) = &rollback_command {
            if js::length(undo) > MAX_COMMAND_LENGTH_CHARS {
                return Err(format!(
                    "rollbackCommand exceeds maximum length of {MAX_COMMAND_LENGTH_CHARS} characters."
                ));
            }
        }

        let timeout_in_ms = obj
            .get("timeoutInMs")
            .and_then(Value::as_i64)
            .map(|ms| ms.clamp(MIN_COMMAND_TIMEOUT_MS, MAX_COMMAND_TIMEOUT_MS))
            .unwrap_or(DEFAULT_COMMAND_TIMEOUT_MS);

        match step_type {
            CommandStepType::Bash => {
                if !self.config.allow_bash {
                    return Err(
                        "Bash commands are not allowed in this remediation round.".to_string()
                    );
                }
                let runner_id_str = obj
                    .get("runnerId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                let runner_id = Uuid::parse_str(runner_id_str)
                    .map_err(|_| "runnerId must be a valid UUID for Bash commands.".to_string())?;
                if let Some(allowed) = &self.config.allowed_runner_ids {
                    if !allowed.contains(&runner_id) {
                        return Err(format!(
                            "Runner \"{runner_id}\" is not permitted by this remediation rule."
                        ));
                    }
                }
                let runner_row = sqlx::query(
                    r#"SELECT "name", "connectionStatus"
                         FROM "Runner"
                        WHERE "_id" = $1
                          AND "projectId" = $2
                          AND "deletedAt" IS NULL
                          AND lower(COALESCE("name", '')) NOT LIKE 'kubernetes-agent/%'"#,
                )
                .bind(runner_id)
                .bind(self.config.suggestion.project_id)
                .fetch_optional(&self.config.pool)
                .await
                .map_err(|e| format!("Could not verify Runner \"{runner_id}\": {e}"))?;
                let Some(runner_row) = runner_row else {
                    return Err(format!(
                        "Runner \"{runner_id}\" was not found in this project or is a Kubernetes agent Runner."
                    ));
                };
                let runner_name: String = runner_row
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Runner".to_string());
                let status: Option<String> = runner_row.try_get("connectionStatus").ok().flatten();
                if is_full_auto && status.as_deref() != Some("connected") {
                    return Err(format!("Runner \"{runner_name}\" is not connected."));
                }

                let eval = evaluate_bash_command(command_raw, &self.config.bash_allowlist);
                if eval.verdict == BashPolicyVerdict::Denied {
                    return Err(eval.reason);
                }
                if let Some(undo) = &rollback_command {
                    if let Some((rule, reason)) = get_deny_reason(undo) {
                        return Err(format!("rollbackCommand denied ({rule}): {reason}"));
                    }
                    if is_full_auto {
                        if let Some((rule, reason)) = get_auto_execution_disqualifier(undo) {
                            return Err(format!(
                                "rollbackCommand cannot run unattended ({rule}): {reason}"
                            ));
                        }
                    }
                }

                let policy_verdict = match eval.verdict {
                    BashPolicyVerdict::AutoApproved => PolicyVerdict::AutoApproved,
                    BashPolicyVerdict::RequiresApproval | BashPolicyVerdict::Denied => {
                        PolicyVerdict::RequiresApproval
                    }
                };

                Ok(PlanCommand {
                    sequence,
                    step_type: CommandStepType::Bash,
                    runner_id: runner_id.to_string(),
                    runner_name_snapshot: runner_name,
                    kubernetes_cluster_id: None,
                    kubernetes_cluster_name_snapshot: None,
                    kubectl_tier: None,
                    resource_type: None,
                    resource_id: None,
                    resource_name_snapshot: None,
                    resource_command_tier: None,
                    managed_as_code: None,
                    command: command_raw.to_string(),
                    timeout_in_ms,
                    rationale,
                    expected_effect,
                    rollback_command,
                    policy_verdict,
                    rolled_back_change_id,
                    was_auto_executed: false,
                    git_ops: None,
                    revert_watch: None,
                    git_ops_lasting_fix: None,
                    dry_run: None,
                    reach: None,
                    track_record: None,
                    execution: None,
                    rollback_execution: None,
                })
            }

            CommandStepType::Kubectl => {
                let cluster_id_str = obj
                    .get("kubernetesClusterId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                let cluster_id = Uuid::parse_str(cluster_id_str).map_err(|_| {
                    "kubernetesClusterId must be a valid UUID for Kubectl commands.".to_string()
                })?;

                let cluster = {
                    let state = self.state.lock().await;
                    if state.revoked_clusters.contains(&cluster_id) {
                        return Err(
                            "This Kubernetes cluster is no longer available for AI remediation in this round.".to_string(),
                        );
                    }
                    state.clusters.get(&cluster_id).cloned()
                }
                .ok_or_else(|| {
                    format!("Kubernetes cluster \"{cluster_id}\" is not an eligible target in this round.")
                })?;

                let eval = ou_kubectl_policy::evaluate_command(command_raw);
                if eval.tier == KubectlCommandTier::Denied {
                    return Err(format!("kubectl command denied: {}", eval.reason));
                }

                // Write scope check against the cluster agent's posture.
                if let Some(posture) = &cluster.posture {
                    if let Some(scope_refusal) =
                        get_kubectl_write_scope_refusal(&KubectlWriteScopeInput {
                            command: &eval,
                            write_namespaces: &posture.write_namespaces,
                            pod_namespace: posture.pod_namespace.as_deref(),
                            allow_node_operations: posture.allow_node_operations,
                            uses_credential: false,
                        })
                    {
                        return Err(scope_refusal.reason);
                    }
                }

                // Validate rollbackCommand if present.
                if let Some(undo) = &rollback_command {
                    let undo_eval = ou_kubectl_policy::evaluate_command(undo);
                    if undo_eval.tier == KubectlCommandTier::Denied {
                        return Err(format!("rollbackCommand denied: {}", undo_eval.reason));
                    }
                    if let Some(posture) = &cluster.posture {
                        if let Some(scope_refusal) =
                            get_kubectl_write_scope_refusal(&KubectlWriteScopeInput {
                                command: &undo_eval,
                                write_namespaces: &posture.write_namespaces,
                                pod_namespace: posture.pod_namespace.as_deref(),
                                allow_node_operations: posture.allow_node_operations,
                                uses_credential: false,
                            })
                        {
                            return Err(format!(
                                "rollbackCommand outside write scope: {}",
                                scope_refusal.reason
                            ));
                        }
                    }
                }

                let bypasses = cluster.mode == TargetRemediationMode::BypassApproval;
                let unattended_refusal = if cluster.mode.runs_round_unattended() {
                    ou_kubectl_policy::refusal_unattended(command_raw, &cluster.allowlist, bypasses)
                } else {
                    Some("Cluster mode requires approval.".to_string())
                };
                let policy_verdict = if unattended_refusal.is_none() {
                    PolicyVerdict::AutoApproved
                } else {
                    PolicyVerdict::RequiresApproval
                };

                let kubectl_tier = match eval.tier {
                    KubectlCommandTier::Read => CommandTier::Read,
                    KubectlCommandTier::SafeWrite => CommandTier::SafeWrite,
                    KubectlCommandTier::RiskyWrite => CommandTier::RiskyWrite,
                    KubectlCommandTier::Denied => CommandTier::Denied,
                };

                Ok(PlanCommand {
                    sequence,
                    step_type: CommandStepType::Kubectl,
                    runner_id: cluster.runner_id.to_string(),
                    runner_name_snapshot: cluster.runner_name.clone(),
                    kubernetes_cluster_id: Some(cluster.cluster_id.to_string()),
                    kubernetes_cluster_name_snapshot: Some(cluster.cluster_name.clone()),
                    kubectl_tier: Some(kubectl_tier),
                    resource_type: None,
                    resource_id: None,
                    resource_name_snapshot: None,
                    resource_command_tier: None,
                    managed_as_code: None,
                    command: command_raw.to_string(),
                    timeout_in_ms,
                    rationale,
                    expected_effect,
                    rollback_command,
                    policy_verdict,
                    rolled_back_change_id,
                    was_auto_executed: false,
                    git_ops: None,
                    revert_watch: None,
                    git_ops_lasting_fix: None,
                    dry_run: None,
                    reach: None,
                    track_record: None,
                    execution: None,
                    rollback_execution: None,
                })
            }

            CommandStepType::ResourceCommand => {
                if obj.contains_key("credentialId")
                    || obj.contains_key("credentialNameSnapshot")
                    || obj.contains_key("credential")
                {
                    return Err("ResourceCommand must not include credential fields.".to_string());
                }
                let resource_type_raw = obj
                    .get("resourceType")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                let resource_type = AiResourceType::from_value(resource_type_raw)
                    .ok_or_else(|| format!("Unknown resourceType \"{resource_type_raw}\"."))?;
                let resource_id_str = obj
                    .get("resourceId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                let resource_id = Uuid::parse_str(resource_id_str).map_err(|_| {
                    "resourceId must be a valid UUID for ResourceCommand.".to_string()
                })?;

                let resource = {
                    let state = self.state.lock().await;
                    if state
                        .revoked_resources
                        .contains(&(resource_type, resource_id))
                    {
                        return Err(format!(
                            "This {} is no longer available for AI remediation in this round.",
                            resource_type.noun()
                        ));
                    }
                    state.resources.get(&(resource_type, resource_id)).cloned()
                }
                .ok_or_else(|| {
                    format!(
                        "{} \"{resource_id}\" is not an eligible target in this round.",
                        resource_type.display_name()
                    )
                })?;

                let policy_kind = resource_type.to_policy_type();
                let eval = evaluate_resource_command(policy_kind, command_raw);
                if eval.tier == ResourceCommandTier::Denied {
                    return Err(format!("Resource command denied: {}", eval.reason));
                }

                // Write scope check against agent posture.
                if let Some(posture) = &resource.posture {
                    if let Some(scope_refusal) = get_write_scope_refusal(
                        &eval,
                        posture.allow_writes,
                        &posture.write_targets,
                        &posture.protected_targets,
                        policy_kind,
                    ) {
                        return Err(scope_refusal);
                    }
                }

                // Validate rollbackCommand if present.
                if let Some(undo) = &rollback_command {
                    let undo_eval = evaluate_resource_command(policy_kind, undo);
                    if undo_eval.tier == ResourceCommandTier::Denied {
                        return Err(format!("rollbackCommand denied: {}", undo_eval.reason));
                    }
                    if let Some(posture) = &resource.posture {
                        if let Some(scope_refusal) = get_write_scope_refusal(
                            &undo_eval,
                            posture.allow_writes,
                            &posture.write_targets,
                            &posture.protected_targets,
                            policy_kind,
                        ) {
                            return Err(format!(
                                "rollbackCommand outside write scope: {scope_refusal}"
                            ));
                        }
                    }
                }

                // Detect Cloud managedAsCode from linked CloudResources.
                let managed_as_code = detect_cloud_command_managed_as_code(
                    resource_type,
                    command_raw,
                    &resource.linked_cloud_resources,
                );

                let bypasses = resource.mode == TargetRemediationMode::BypassApproval;
                let auto_verdict = if resource.mode.runs_round_unattended() {
                    evaluate_resource_auto_execution(
                        policy_kind,
                        command_raw,
                        &resource.allowlist,
                        bypasses,
                    )
                    .verdict
                } else {
                    AutoExecutionVerdict::RequiresApproval
                };
                let policy_verdict = match auto_verdict {
                    AutoExecutionVerdict::AutoApproved => PolicyVerdict::AutoApproved,
                    AutoExecutionVerdict::RequiresApproval | AutoExecutionVerdict::Denied => {
                        PolicyVerdict::RequiresApproval
                    }
                };

                let resource_tier = match eval.tier {
                    ResourceCommandTier::Read => CommandTier::Read,
                    ResourceCommandTier::SafeWrite => CommandTier::SafeWrite,
                    ResourceCommandTier::RiskyWrite => CommandTier::RiskyWrite,
                    ResourceCommandTier::Denied => CommandTier::Denied,
                };

                Ok(PlanCommand {
                    sequence,
                    step_type: CommandStepType::ResourceCommand,
                    runner_id: resource.agent_id.to_string(),
                    runner_name_snapshot: resource.agent_name.clone(),
                    kubernetes_cluster_id: None,
                    kubernetes_cluster_name_snapshot: None,
                    kubectl_tier: None,
                    resource_type: Some(resource_type),
                    resource_id: Some(resource_id.to_string()),
                    resource_name_snapshot: Some(resource.resource_name.clone()),
                    resource_command_tier: Some(resource_tier),
                    managed_as_code,
                    command: command_raw.to_string(),
                    timeout_in_ms,
                    rationale,
                    expected_effect,
                    rollback_command,
                    policy_verdict,
                    rolled_back_change_id,
                    was_auto_executed: false,
                    git_ops: None,
                    revert_watch: None,
                    git_ops_lasting_fix: None,
                    dry_run: None,
                    reach: None,
                    track_record: None,
                    execution: None,
                    rollback_execution: None,
                })
            }

            CommandStepType::Ssh => Err("SSH commands are not supported.".to_string()),
        }
    }

    async fn enrich_proposed_command(&self, cmd: &mut PlanCommand) {
        if cmd.step_type == CommandStepType::Kubectl {
            if let Some(insp) =
                git_ops_inspector::inspect(&self.config.pool, &self.config.suggestion, cmd).await
            {
                cmd.git_ops = insp.git_ops;
            }
        } else if cmd.step_type == CommandStepType::ResourceCommand
            && cmd.resource_type == Some(AiResourceType::OpenStackCloud)
        {
            let _ = self.inspect_openstack_reach(cmd, false).await;
        }
    }

    /// Re-reads the live cluster or resource status before executing a command, revoking the
    /// target mid-run if remediation was turned off or its agent changed.
    async fn refresh_target_before_run(&self, cmd: &mut PlanCommand) -> Result<(), String> {
        let project_id = self.config.suggestion.project_id;
        match cmd.step_type {
            CommandStepType::Kubectl => {
                let cluster_id = cmd
                    .kubernetes_cluster_id
                    .as_deref()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .ok_or_else(|| "Missing kubernetesClusterId.".to_string())?;
                let live = get_status_for_cluster(&self.config.pool, project_id, cluster_id, None)
                    .await
                    .map_err(|e| format!("Could not re-check cluster status: {e}"))?;
                let Some(live) = live else {
                    self.revoke_cluster(cluster_id).await;
                    return Err("Cluster no longer exists in this project.".to_string());
                };
                let Some(runner) = &live.runner else {
                    self.revoke_cluster(cluster_id).await;
                    return Err(format!(
                        "Cluster \"{}\" no longer has a connected Kubernetes AI agent.",
                        live.cluster_name
                    ));
                };
                if !live.is_remediation_ready
                    || !runner.is_online
                    || runner.id.to_string() != cmd.runner_id
                {
                    self.revoke_cluster(cluster_id).await;
                    return Err(format!(
                        "Cluster \"{}\" is no longer ready for AI remediation ({}).",
                        live.cluster_name,
                        live.remediation_gaps_summary()
                    ));
                }
                // Re-check write scope & auto-execution verdict with live posture/mode/allowlist.
                let eval = ou_kubectl_policy::evaluate_command(&cmd.command);
                if let Some(posture) = &runner.posture {
                    if let Some(refusal) =
                        get_kubectl_write_scope_refusal(&KubectlWriteScopeInput {
                            command: &eval,
                            write_namespaces: &posture.write_namespaces,
                            pod_namespace: posture.pod_namespace.as_deref(),
                            allow_node_operations: posture.allow_node_operations,
                            uses_credential: false,
                        })
                    {
                        return Err(refusal.reason);
                    }
                }
                let bypasses = live.remediation_mode == TargetRemediationMode::BypassApproval;
                let unattended_refusal = if live.remediation_mode.runs_round_unattended() {
                    ou_kubectl_policy::refusal_unattended(
                        &cmd.command,
                        &live.kubectl_allowlist,
                        bypasses,
                    )
                } else {
                    Some("Cluster AI remediation mode is now RequireApproval.".to_string())
                };
                cmd.policy_verdict = if unattended_refusal.is_none() {
                    PolicyVerdict::AutoApproved
                } else {
                    PolicyVerdict::RequiresApproval
                };
                // Update cached target snapshot.
                let mut state = self.state.lock().await;
                if let Some(target) = state.clusters.get_mut(&cluster_id) {
                    target.mode = live.remediation_mode;
                    target.allowlist = live.kubectl_allowlist;
                    target.posture = runner.posture.clone();
                }
                Ok(())
            }

            CommandStepType::ResourceCommand => {
                let kind = cmd
                    .resource_type
                    .ok_or_else(|| "Missing resourceType.".to_string())?;
                let resource_id = cmd
                    .resource_id
                    .as_deref()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .ok_or_else(|| "Missing resourceId.".to_string())?;
                let live =
                    get_status_for_resource(&self.config.pool, project_id, kind, resource_id, None)
                        .await
                        .map_err(|e| format!("Could not re-check resource status: {e}"))?;
                let Some(live) = live else {
                    self.revoke_resource(kind, resource_id).await;
                    return Err(format!(
                        "{} no longer exists in this project.",
                        kind.display_name()
                    ));
                };
                let Some(agent) = &live.agent else {
                    self.revoke_resource(kind, resource_id).await;
                    return Err(format!(
                        "{} \"{}\" no longer has a connected {}.",
                        kind.display_name(),
                        live.resource_name,
                        kind.agent_display_name()
                    ));
                };
                if !live.is_remediation_ready
                    || !agent.is_online
                    || agent.id.to_string() != cmd.runner_id
                {
                    self.revoke_resource(kind, resource_id).await;
                    return Err(format!(
                        "{} \"{}\" is no longer ready for AI remediation ({}).",
                        kind.display_name(),
                        live.resource_name,
                        live.remediation_gaps_summary()
                    ));
                }
                let policy_kind = kind.to_policy_type();
                let eval = evaluate_resource_command(policy_kind, &cmd.command);
                if let Some(posture) = &agent.posture {
                    if let Some(refusal) = get_write_scope_refusal(
                        &eval,
                        posture.allow_writes,
                        &posture.write_targets,
                        &posture.protected_targets,
                        policy_kind,
                    ) {
                        return Err(refusal);
                    }
                }
                let bypasses = live.ai_remediation_mode == TargetRemediationMode::BypassApproval;
                let verdict = if live.ai_remediation_mode.runs_round_unattended() {
                    evaluate_resource_auto_execution(
                        policy_kind,
                        &cmd.command,
                        &live.ai_command_allowlist,
                        bypasses,
                    )
                    .verdict
                } else {
                    AutoExecutionVerdict::RequiresApproval
                };
                cmd.policy_verdict = match verdict {
                    AutoExecutionVerdict::AutoApproved => PolicyVerdict::AutoApproved,
                    AutoExecutionVerdict::RequiresApproval | AutoExecutionVerdict::Denied => {
                        PolicyVerdict::RequiresApproval
                    }
                };
                let mut state = self.state.lock().await;
                if let Some(target) = state.resources.get_mut(&(kind, resource_id)) {
                    target.mode = live.ai_remediation_mode;
                    target.allowlist = live.ai_command_allowlist;
                    target.posture = agent.posture.clone();
                }
                Ok(())
            }

            CommandStepType::Bash | CommandStepType::Ssh => Ok(()),
        }
    }

    async fn revoke_cluster(&self, cluster_id: Uuid) {
        let mut state = self.state.lock().await;
        state.clusters.remove(&cluster_id);
        state.revoked_clusters.insert(cluster_id);
        let id_str = cluster_id.to_string();
        state
            .commands_needing_approval
            .retain(|c| c.kubernetes_cluster_id.as_deref() != Some(id_str.as_str()));
    }

    async fn revoke_resource(&self, kind: AiResourceType, resource_id: Uuid) {
        let mut state = self.state.lock().await;
        state.resources.remove(&(kind, resource_id));
        state.revoked_resources.insert((kind, resource_id));
        let id_str = resource_id.to_string();
        state.commands_needing_approval.retain(|c| {
            !(c.resource_type == Some(kind) && c.resource_id.as_deref() == Some(id_str.as_str()))
        });
    }

    async fn record_needing_approval(&self, mut cmd: PlanCommand) {
        let mut state = self.state.lock().await;
        if state.commands_needing_approval.len() < MAX_PLAN_COMMANDS {
            cmd.sequence = i64::try_from(state.commands_needing_approval.len() + 1).unwrap_or(1);
            cmd.was_auto_executed = false;
            state.commands_needing_approval.push(cmd);
        }
    }

    /// Best-effort OpenStack reach dry-run check before a write (`inspectOpenStackReach`).
    /// Returns `Some(refusal)` if running unattended must be stopped.
    async fn inspect_openstack_reach(
        &self,
        cmd: &mut PlanCommand,
        for_unattended: bool,
    ) -> Option<String> {
        let dry_run_text = get_openstack_dry_run_command(&cmd.command)?;
        let kind = cmd.resource_type?;
        let resource_id = cmd
            .resource_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok())?;
        let posture = {
            let state = self.state.lock().await;
            state
                .resources
                .get(&(kind, resource_id))
                .and_then(|r| r.posture.clone())
        };

        // Run the dry-run read command through the OpenStack AI agent.
        let step = format!("ai-openstack-reach-{}", cmd.sequence);
        let dry_cmd = PlanCommand {
            command: dry_run_text.clone(),
            timeout_in_ms: 30_000,
            ..cmd.clone()
        };
        let mut conn = match self.config.pool.acquire().await {
            Ok(c) => c,
            Err(_) => {
                return for_unattended.then(|| {
                    "Could not check OpenStack reach before running unattended; recorded for approval.".to_string()
                });
            }
        };
        let job_id = match agent_job::hand_over(
            &mut conn,
            &self.config.suggestion,
            &dry_cmd,
            &dry_run_text,
            &step,
            Utc::now(),
        )
        .await
        {
            Ok(id) => id,
            Err(err) => {
                return for_unattended.then(|| {
                    format!(
                        "Could not run OpenStack reach dry-run ({err}); recorded for human approval."
                    )
                });
            }
        };
        drop(conn);
        let job = match wait_with_heartbeat(&self.config.pool, self.config.run_id, job_id, &dry_cmd)
            .await
        {
            Ok(j) => j,
            Err(_) => {
                return for_unattended.then(|| {
                    "OpenStack reach dry-run did not complete; recorded for human approval."
                        .to_string()
                });
            }
        };
        if !job.succeeded() {
            return for_unattended.then(|| {
                format!(
                    "OpenStack reach dry-run failed ({}); recorded for human approval.",
                    job.error_message
                        .as_deref()
                        .unwrap_or("agent reported failure")
                )
            });
        }
        let output = job.output.as_deref().unwrap_or_default();
        let parsed: Option<Value> = serde_json::from_str(output.trim()).ok();
        if let Some(reach_json) = parsed.filter(Value::is_object) {
            cmd.reach = Some(reach_json.clone());
            // Check live scope against targets reported in the dry-run payload, if present.
            if let (Some(posture), Some(targets_val)) = (
                posture.as_ref(),
                reach_json.get("targets").and_then(Value::as_array),
            ) {
                let mut live_targets = Vec::new();
                for t in targets_val {
                    let target_name = t
                        .get("target")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or_else(|| {
                            let kind_str = t.get("kind").and_then(Value::as_str)?;
                            let id_str = t.get("id").and_then(Value::as_str)?;
                            Some(format!("{kind_str}:{id_str}"))
                        });
                    if let Some(target_name) = target_name {
                        let hosts = t
                            .get("hosts")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default();
                        live_targets.push(OpenStackLiveTarget {
                            target: target_name,
                            project_id: t
                                .get("projectId")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                            hosts,
                        });
                    }
                }
                if !live_targets.is_empty() {
                    if let Some(refusal) = get_openstack_live_scope_refusal(
                        &cmd.command,
                        &live_targets,
                        &posture.protected_targets,
                        &posture.write_targets,
                    ) {
                        return Some(refusal);
                    }
                }
            }
            if for_unattended && reach_json.get("incomplete").and_then(Value::as_bool) == Some(true)
            {
                return Some(
                    "OpenStack reach dry-run reported an incomplete target list; refusing unattended execution and recording for human approval.".to_string(),
                );
            }
        }
        None
    }

    /// Acquires target slot lock, checks breaker + hold, persists plan before enqueue, runs the
    /// command via `agent_job`, persists `runnerJobId`, waits with heartbeat, captures
    /// `revertWatch` & Cloud undo, and persists the settled outcome (`recordAndRun`).
    async fn record_and_run(
        &self,
        mut cmd: PlanCommand,
        gitops_inspection: Option<git_ops_inspector::Inspection>,
    ) -> RunToolOutcome {
        let project_id = self.config.suggestion.project_id;
        let round_ref = RoundReference {
            suggestion_id: self.config.suggestion.id,
            created_at: self.config.created_at,
        };
        let subject = self.config.suggestion.subject();

        // Acquire advisory lock for cluster or resource target to serialize breaker + hold + enqueue.
        let mut slot_lock = match cmd.step_type {
            CommandStepType::Kubectl => {
                let Some(cluster_id) = cmd
                    .kubernetes_cluster_id
                    .as_deref()
                    .and_then(|s| Uuid::parse_str(s).ok())
                else {
                    return tool_error("Missing kubernetesClusterId.".to_string());
                };
                let mut lock = match TargetSlotLock::acquire(
                    &self.config.pool,
                    "AutoRemediationClusterSlot",
                    &cluster_id.to_string(),
                )
                .await
                {
                    Ok(lock) => lock,
                    Err(e) => {
                        return tool_error(format!(
                            "Could not acquire cluster execution lock: {e}"
                        ));
                    }
                };
                match get_cluster_breaker_state_conn(
                    lock.conn_mut(),
                    Some(project_id),
                    cluster_id,
                    Some(round_ref),
                )
                .await
                {
                    Ok(breaker) if !breaker.has_headroom => {
                        lock.release().await;
                        self.record_needing_approval(cmd).await;
                        return tool_error(format!(
                            "Cluster hourly auto-execution breaker tripped ({} in the last hour); recorded for human approval instead.",
                            breaker.auto_executed_in_window
                        ));
                    }
                    Err(e) => {
                        lock.release().await;
                        return tool_error(format!("Could not check cluster breaker: {e}"));
                    }
                    _ => {}
                }
                match find_round_holding_cluster_conn(
                    lock.conn_mut(),
                    project_id,
                    cluster_id,
                    Some(round_ref),
                    subject,
                    false,
                )
                .await
                {
                    Ok(Some(hold)) => {
                        lock.release().await;
                        self.record_needing_approval(cmd).await;
                        return tool_error(format!(
                            "Cluster is currently held by {}; recorded for human approval instead.",
                            hold.describe()
                        ));
                    }
                    Err(e) => {
                        lock.release().await;
                        return tool_error(format!("Could not check cluster hold: {e}"));
                    }
                    _ => {}
                }
                Some(lock)
            }
            CommandStepType::ResourceCommand => {
                let (Some(kind), Some(resource_id)) = (
                    cmd.resource_type,
                    cmd.resource_id
                        .as_deref()
                        .and_then(|s| Uuid::parse_str(s).ok()),
                ) else {
                    return tool_error("Missing resourceType or resourceId.".to_string());
                };
                let key = format!("{}:{resource_id}", kind.as_str());
                let mut lock = match TargetSlotLock::acquire(
                    &self.config.pool,
                    "AutoRemediationResourceSlot",
                    &key,
                )
                .await
                {
                    Ok(lock) => lock,
                    Err(e) => {
                        return tool_error(format!(
                            "Could not acquire resource execution lock: {e}"
                        ));
                    }
                };
                match get_resource_breaker_state_conn(
                    lock.conn_mut(),
                    Some(project_id),
                    kind,
                    resource_id,
                    Some(round_ref),
                )
                .await
                {
                    Ok(breaker) if !breaker.has_headroom => {
                        lock.release().await;
                        self.record_needing_approval(cmd).await;
                        return tool_error(format!(
                            "{} hourly auto-execution breaker tripped ({} in the last hour); recorded for human approval instead.",
                            kind.display_name(),
                            breaker.auto_executed_in_window
                        ));
                    }
                    Err(e) => {
                        lock.release().await;
                        return tool_error(format!("Could not check resource breaker: {e}"));
                    }
                    _ => {}
                }
                match find_round_holding_resource_conn(
                    lock.conn_mut(),
                    project_id,
                    kind,
                    resource_id,
                    Some(round_ref),
                    subject,
                    false,
                )
                .await
                {
                    Ok(Some(hold)) => {
                        lock.release().await;
                        self.record_needing_approval(cmd).await;
                        return tool_error(format!(
                            "{} is currently held by {}; recorded for human approval instead.",
                            kind.display_name(),
                            hold.describe()
                        ));
                    }
                    Err(e) => {
                        lock.release().await;
                        return tool_error(format!("Could not check resource hold: {e}"));
                    }
                    _ => {}
                }
                Some(lock)
            }
            CommandStepType::Bash | CommandStepType::Ssh => None,
        };

        // Mark command Pending and persist commandPlan BEFORE enqueue so crashes leave an audit trail.
        let now = Utc::now();
        cmd.was_auto_executed = true;
        cmd.execution = Some(CommandRun {
            status: CommandRunStatus::Pending,
            runner_job_id: None,
            output: None,
            exit_code: None,
            error_message: None,
            started_at: Some(iso_time(now)),
            completed_at: None,
        });

        let cmd_index = {
            let mut state = self.state.lock().await;
            cmd.sequence = i64::try_from(state.executed_commands.len() + 1).unwrap_or(1);
            state.executed_commands.push(cmd.clone());
            state.executed_commands.len() - 1
        };

        if let Err(error) = self
            .persist_executed_plan(PlanExecutionStatus::Running)
            .await
        {
            // Roll back in-memory push since it never reached persistence or enqueue.
            self.state.lock().await.executed_commands.pop();
            if let Some(lock) = slot_lock.take() {
                lock.release().await;
            }
            return tool_error(format!(
                "Could not persist command plan before execution: {error}"
            ));
        }

        let step_id = format!("{INLINE_COMMAND_STEP_ID_PREFIX}{}", cmd.sequence);
        let enqueue_result = match slot_lock.as_mut() {
            Some(lock) => {
                agent_job::hand_over(
                    lock.conn_mut(),
                    &self.config.suggestion,
                    &cmd,
                    &cmd.command,
                    &step_id,
                    now,
                )
                .await
            }
            None => match self.config.pool.acquire().await {
                Ok(mut conn) => {
                    agent_job::hand_over(
                        &mut conn,
                        &self.config.suggestion,
                        &cmd,
                        &cmd.command,
                        &step_id,
                        now,
                    )
                    .await
                }
                Err(e) => Err(HandOverError::Database(e)),
            },
        };

        let job_id = match enqueue_result {
            Ok(id) => id,
            Err(err) => {
                if let Some(lock) = slot_lock.take() {
                    lock.release().await;
                }
                // Enqueue refused or failed before reaching any agent — record Failed (never ran).
                let message = err.to_string();
                {
                    let mut state = self.state.lock().await;
                    if let Some(entry) = state.executed_commands.get_mut(cmd_index) {
                        if let Some(run) = entry.execution.as_mut() {
                            run.status = CommandRunStatus::Failed;
                            run.error_message = Some(message.clone());
                            run.completed_at = Some(iso_time(Utc::now()));
                        }
                    }
                }
                let _ = self
                    .persist_executed_plan(PlanExecutionStatus::Running)
                    .await;
                return tool_error(format!(
                    "Command could not be handed to its agent (nothing ran): {message}"
                ));
            }
        };

        // Persist runnerJobId BEFORE releasing lock / waiting.
        {
            let mut state = self.state.lock().await;
            if let Some(entry) = state.executed_commands.get_mut(cmd_index) {
                if let Some(run) = entry.execution.as_mut() {
                    run.runner_job_id = Some(job_id.to_string());
                    run.status = CommandRunStatus::Running;
                }
            }
        }
        let _ = self
            .persist_executed_plan(PlanExecutionStatus::Running)
            .await;

        // Release target slot lock now that RunnerJob row is committed.
        if let Some(lock) = slot_lock.take() {
            lock.release().await;
        }

        // Wait for job completion while keeping AIRun.lastHeartbeatAt alive.
        let job =
            match wait_with_heartbeat(&self.config.pool, self.config.run_id, job_id, &cmd).await {
                Ok(job) => job,
                Err(error) => {
                    let message = format!("Lost contact while waiting for job {job_id}: {error}");
                    {
                        let mut state = self.state.lock().await;
                        if let Some(entry) = state.executed_commands.get_mut(cmd_index) {
                            if let Some(run) = entry.execution.as_mut() {
                                run.status = CommandRunStatus::Failed;
                                run.error_message = Some(message.clone());
                                run.completed_at = Some(iso_time(Utc::now()));
                            }
                        }
                    }
                    let _ = self
                        .persist_executed_plan(PlanExecutionStatus::Running)
                        .await;
                    return tool_error(message);
                }
            };

        let ran = job.ran();
        let completed_at = Utc::now();

        // Capture GitOps revertWatch after the change succeeded or ran in part.
        let revert_watch = match (&gitops_inspection, ran) {
            (Some(insp), Ran::ToItsEnd | Ran::InPart) if job.succeeded() => {
                insp.changed(&self.config.pool, &self.config.suggestion, &cmd)
                    .await
            }
            _ => None,
        };

        // Apply deterministic Cloud undo command from the agent's replaced-value output.
        let cloud_undo = if cmd.step_type == CommandStepType::ResourceCommand
            && job.succeeded()
            && cmd.resource_type.is_some_and(AiResourceType::is_cloud)
        {
            derive_cloud_undo_command(
                cmd.resource_type,
                &cmd.command,
                job.output.as_deref().unwrap_or_default(),
            )
        } else {
            None
        };

        // Update persisted PlanCommand outcome.
        let (final_succeeded, llm_output, error_message) = {
            let mut state = self.state.lock().await;
            let entry = &mut state.executed_commands[cmd_index];
            let run = entry
                .execution
                .get_or_insert_with(|| CommandRun::new(CommandRunStatus::Running));
            job.settle(run, false, completed_at);
            if let Some(watch) = revert_watch {
                entry.revert_watch = Some(watch);
            }
            if let Some(undo_cmd) = cloud_undo {
                entry.rollback_command = Some(undo_cmd);
            }
            let raw_output = run.output.clone().unwrap_or_default();
            let redacted = ToolResultSerializer::redact_and_omit_embedded_data(
                &raw_output,
                RedactionOptions::default(),
            )
            .text;
            let clipped = if js::length(&redacted) > MAX_LLM_OUTPUT_CHARS {
                format!(
                    "{}\n... [truncated]",
                    js::slice(&redacted, MAX_LLM_OUTPUT_CHARS)
                )
            } else {
                redacted
            };
            (job.succeeded(), clipped, run.error_message.clone())
        };

        let _ = self
            .persist_executed_plan(PlanExecutionStatus::Running)
            .await;

        if final_succeeded {
            RunToolOutcome {
                success: true,
                text: format!(
                    "Command #{} SUCCEEDED (exitCode={:?}): `{}`\nOutput:\n{}",
                    cmd.sequence,
                    job.exit_code,
                    cmd.command,
                    if llm_output.is_empty() {
                        "(no output)"
                    } else {
                        &llm_output
                    }
                ),
                error_message: None,
                row_count: 1,
                citation_label: Some(format!("Executed command #{}", cmd.sequence)),
            }
        } else {
            let ran_note = match ran {
                Ran::Never => "The command NEVER started on the target.",
                Ran::Unknown => {
                    "Whether the command ran is UNKNOWN (agent took the job but did not report back). Inspect target state before trying anything else."
                }
                Ran::InPart => {
                    "The command started and was interrupted before completing. Inspect target state before trying anything else."
                }
                Ran::ToItsEnd => "The command exited with a non-zero status.",
            };
            RunToolOutcome {
                success: false,
                text: format!(
                    "Command #{} FAILED: `{}`\n{}\nError: {}\nOutput:\n{}",
                    cmd.sequence,
                    cmd.command,
                    ran_note,
                    error_message.as_deref().unwrap_or("unknown error"),
                    if llm_output.is_empty() {
                        "(no output)"
                    } else {
                        &llm_output
                    }
                ),
                error_message,
                row_count: 0,
                citation_label: Some(format!("Failed command #{}", cmd.sequence)),
            }
        }
    }

    async fn persist_executed_plan(&self, status: PlanExecutionStatus) -> Result<(), sqlx::Error> {
        let commands = self.state.lock().await.executed_commands.clone();
        if commands.is_empty() {
            return Ok(());
        }
        let started_at = commands
            .first()
            .and_then(|c| c.execution.as_ref())
            .and_then(|r| r.started_at.clone())
            .or_else(|| Some(iso_time(Utc::now())));
        let plan = CommandPlan {
            commands,
            execution_status: Some(status),
            execution_started_at: started_at,
            execution_completed_at: None,
            rollback_status: None,
            rollback_heartbeat_at: None,
            telemetry_verification_baseline: None,
        };
        let mut conn = self.config.pool.acquire().await?;
        stored_plan::write(&mut conn, self.config.suggestion.id, &plan).await
    }

    async fn is_suggestion_still_planning(&self) -> Result<bool, sqlx::Error> {
        let status: Option<String> = sqlx::query_scalar(
            r#"SELECT "status" FROM "AutoRemediationSuggestion" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.config.suggestion.id)
        .fetch_optional(&self.config.pool)
        .await?;
        Ok(status.as_deref() == Some(SuggestionStatus::Planning.as_str()))
    }
}

/// Waits for a `RunnerJob` while touching `AIRun.lastHeartbeatAt` periodically so long-running
/// commands do not trip stale-run recovery.
async fn wait_with_heartbeat(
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
