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
//!   and records approval-only commands when an individual change cannot run unattended. A change
//!   whose rollback could not run unattended does not run either ([`rollback_rules`]);
//! - `roll_back_change` (cluster rounds with ClickHouse): builds and proposes or runs a
//!   deterministic `kubectl rollout undo` from a recorded `ChangeEventV1` row.

mod openstack_reach;
mod rollback_rules;
mod validation_and_exec;

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_resource_policy::cloud_catalog::{
    get_cloud_undo_command, is_cloud_change_operation, is_same_cloud_resource_id,
    parse_cloud_command, read_cloud_replaced_value, CloudUndoResult,
};
use ou_resource_policy::openstack::describe_openstack_change_reach_counts;
use ou_resource_policy::{render_resource_display_command, tokenize_resource_command};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::insight_scan::change_rollback::{
    build_kubernetes_rollback_command, changed_again, describe_kubernetes_rollback,
    find_later_change_of_deployment, parse_change_row, read_kubernetes_rollback_target,
    KubernetesRollbackResolution, KubernetesRollbackTarget,
};
use crate::investigation_engine::{RunTool, RunToolOutcome};
use crate::llm::LLMToolDefinition;
use crate::recent_changes::{RecordedChange, CHANGE_GROUP_WINDOW_MINUTES};
use crate::toolbox::ClickHouseQueryClient;

use super::agent_job::{self, AgentJob};
use super::command_plan::{
    CommandPlan, CommandStepType, CommandTier, PlanCommand, PlanExecutionStatus, PolicyVerdict,
    MAX_COMMAND_TIMEOUT_MS, MAX_KUBECTL_TIMEOUT_MS, MAX_PLAN_COMMANDS, MIN_COMMAND_TIMEOUT_MS,
};
use super::command_policy::is_riskier_change_now;
use super::git_ops_inspector;
use super::mcp_fix_runner::asks_two_people_to_approve;
use super::resource_type::AiResourceType;
use super::suggestion::Suggestion;
use super::target_access::{
    KubernetesAgentPosture, LinkedCloudResourceInfo, ResourceAiAgentPosture, TargetRemediationMode,
};
use openstack_reach::READ_THE_REACH_YOURSELF;
use rollback_rules::{
    has_riskier_rollback, RISKIER_ROLLBACK_NEEDS_TWO_PEOPLE, ROLLBACK_ON_A_RESOURCE,
    ROLLBACK_ON_RUNNERS_AND_CLUSTERS,
};

pub(crate) use openstack_reach::is_evacuation;
pub(super) use rollback_rules::undo_of_cloud_change;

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
    /// The Runners the rule names, the only ones its Bash commands may run on. None named is no
    /// Runner at all, never any Runner.
    pub allowed_runner_ids: HashSet<Uuid>,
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
    /// Whether this is a cluster-level round (enables `roll_back_change`).
    pub is_cluster_round: bool,
}

#[derive(Debug, Default)]
pub(super) struct ToolkitState {
    /// The rollbacks that `roll_back_change` recorded for a person to approve: the first steps of
    /// the plan, whatever `propose_remediation_commands` proposes before or after.
    rollbacks: Vec<PlanCommand>,
    pub(super) proposed_commands: Vec<PlanCommand>,
    pub(super) executed_commands: Vec<PlanCommand>,
    pub(super) commands_needing_approval: Vec<PlanCommand>,
    pub(super) clusters: HashMap<Uuid, ClusterTarget>,
    pub(super) resources: HashMap<(AiResourceType, Uuid), ResourceTarget>,
    pub(super) revoked_clusters: HashSet<Uuid>,
    pub(super) revoked_resources: HashSet<(AiResourceType, Uuid)>,
}

impl ToolkitState {
    /// The plan a person approves: the rollbacks, then what else was proposed, each once.
    fn plan(&self) -> Vec<PlanCommand> {
        let is_rollback = |command: &PlanCommand| {
            let mut rollbacks = self.rollbacks.iter();
            rollbacks.any(|rollback| is_same_change(rollback, command))
        };
        let others = self.proposed_commands.iter();
        let others = others.filter(|command| !is_rollback(command));
        let mut plan: Vec<PlanCommand> = self.rollbacks.iter().chain(others).cloned().collect();
        for (at, command) in plan.iter_mut().enumerate() {
            command.sequence = i64::try_from(at + 1).unwrap_or(1);
        }
        plan
    }
}

/// Whether two commands do the same on the same cluster.
fn is_same_change(one: &PlanCommand, other: &PlanCommand) -> bool {
    one.step_type == other.step_type
        && one.kubernetes_cluster_id == other.kubernetes_cluster_id
        && one.command == other.command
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

    /// What the model is told of `rollbackCommand`: a round on an infrastructure resource changes
    /// nothing but that resource.
    fn about_rollbacks(&self) -> &'static str {
        if self.config.allow_bash || !self.config.clusters.is_empty() {
            ROLLBACK_ON_RUNNERS_AND_CLUSTERS
        } else {
            ROLLBACK_ON_A_RESOURCE
        }
    }

    /// The plan proposed so far (in `Suggest` mode), the rollbacks of recorded changes first.
    pub async fn proposed_commands(&self) -> Vec<PlanCommand> {
        self.state.lock().await.plan()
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
        } else if cmd.step_type == CommandStepType::Kubectl {
            cmd.policy_verdict = PolicyVerdict::RequiresApproval;
        }
        // Whoever reads why it is refused is a person: nobody is there to read it another way.
        self.enrich_proposed_command(&mut cmd)
            .await
            .map_err(|refusal| refusal.replace(READ_THE_REACH_YOURSELF, ""))?;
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

    /// The Runners the rule names that are connected and take OneUptime AI's commands.
    pub(super) async fn load_connected_runners(&self) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
        let named: Vec<Uuid> = self.config.allowed_runner_ids.iter().copied().collect();
        let rows = sqlx::query(
            r#"SELECT "_id", "name"
                 FROM "Runner"
                WHERE "projectId" = $1
                  AND "_id" = ANY($2)
                  AND "deletedAt" IS NULL
                  AND "connectionStatus" = 'connected'
                  AND "canRunAiCommands" = TRUE
                  AND lower(COALESCE("name", '')) NOT LIKE 'kubernetes-agent/%'
                ORDER BY "name" ASC"#,
        )
        .bind(self.config.suggestion.project_id)
        .bind(&named)
        .fetch_all(&self.config.pool)
        .await?;

        let mut out = Vec::new();
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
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
        // A rollback that roll_back_change recorded is one of the plan's steps.
        let rollbacks = self.state.lock().await.rollbacks.len();
        let most = MAX_PLAN_COMMANDS.saturating_sub(rollbacks);
        if raw_commands.len() > most {
            return tool_error(if rollbacks == 0 {
                format!("At most {MAX_PLAN_COMMANDS} commands may be proposed in a single plan.")
            } else {
                format!("A plan may contain at most {MAX_PLAN_COMMANDS} commands, and the rollback you recorded with roll_back_change is one of them — trim the rest to {most}.")
            });
        }

        let mut validated = Vec::with_capacity(raw_commands.len());
        for (idx, item) in raw_commands.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                return tool_error(format!("commands[{idx}] must be an object."));
            };
            let seq = i64::try_from(idx + 1).unwrap_or(1);
            let mut cmd = match self.parse_and_validate_command(obj, seq, false, None).await {
                Ok(cmd) => cmd,
                Err(reason) => {
                    return tool_error(format!("Command #{seq} rejected: {reason}"));
                }
            };
            if let Err(reason) = self.enrich_proposed_command(&mut cmd).await {
                return tool_error(format!("Command #{seq} rejected: {reason}"));
            }
            validated.push(cmd);
        }

        let plan = {
            let mut state = self.state.lock().await;
            state.proposed_commands = validated;
            state.plan()
        };
        let count = plan.len();
        let mut summary_lines = vec![format!(
            "Recorded {count} command(s) for human approval (nothing has been executed yet):"
        )];
        for cmd in &plan {
            summary_lines.push(format!(
                "{}. [{}] `{}` (verdict: {})",
                cmd.sequence,
                cmd.step_type.as_str(),
                cmd.command,
                cmd.policy_verdict.as_str()
            ));
        }
        let touched: Vec<String> = plan
            .iter()
            .filter_map(|cmd| {
                let counts = describe_openstack_change_reach_counts(cmd.reach.as_ref()?);
                Some(format!("- Command {}: {counts}", cmd.sequence))
            })
            .collect();
        if !touched.is_empty() {
            summary_lines.push("\nWhat the cloud's AI agent read these commands touch, which the person approving them is shown:".to_string());
            summary_lines.extend(touched);
            summary_lines.push("Use these numbers in your analysis, and no others.".to_string());
        }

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

        // What an OpenStack change touches, read before anything decides whether it runs, so the
        // command carries it wherever it ends up: run, or proposed. What the agent says it would
        // refuse is not kept.
        if let Err(refusal) = self.inspect_openstack_reach(&mut cmd).await {
            return tool_error(format!(
                "{refusal} The command was neither run nor recorded."
            ));
        }

        // Cloud managedAsCode refusal for unattended execution.
        if cmd.step_type == CommandStepType::ResourceCommand && cmd.managed_as_code.is_some() {
            let iac = cmd.managed_as_code.clone().unwrap_or_default();
            self.record_needing_approval(cmd).await;
            return tool_error(format!(
                "Cannot run unattended: the target cloud resource is managed as code ({iac}), so live console/API changes may drift or be reverted by IaC. The command has been recorded for human approval instead."
            ));
        }

        // Policy auto-execution verdict check.
        if cmd.policy_verdict != PolicyVerdict::AutoApproved {
            let text = cmd.command.clone();
            self.record_needing_approval(cmd).await;
            return tool_error(format!(
                "Cannot run \"{text}\" unattended under the current mode/allowlist: human approval is required. The command has been recorded for human approval instead."
            ));
        }

        // Its rollback would run with nobody watching. A change held for its rollback alone is not
        // recorded for approval: the model is told to bring a rollback that may run, or none.
        if let Some(refusal) = self.refuse_unattended_rollback(&cmd).await {
            return tool_error(refusal);
        }

        // Two-approvals check for riskier fixes, read before each change: turned on during a fix,
        // it holds the next one.
        let is_riskier = is_riskier_change_now(&cmd);
        if (is_riskier || has_riskier_rollback(&cmd))
            && asks_two_people_to_approve(&self.config.pool, self.config.suggestion.project_id)
                .await
        {
            if !is_riskier {
                return tool_error(RISKIER_ROLLBACK_NEEDS_TWO_PEOPLE.to_string());
            }
            cmd.policy_verdict = PolicyVerdict::RequiresApproval;
            self.record_needing_approval(cmd).await;
            return tool_error(
                "Cannot run unattended: this project requires two approvals for riskier fixes. The command has been recorded for human approval instead.".to_string(),
            );
        }

        // Execute with target slot lock, persist-before-enqueue, heartbeat wait, revertWatch & cloud undo.
        self.record_and_run(cmd, gitops_inspection).await
    }

    /// Undoes the rollout that a recorded change made (`roll_back_change`): at once in a round
    /// that runs without asking, else as the first step of the plan a person approves.
    pub(super) async fn roll_back_change(&self, arguments: &Map<String, Value>) -> RunToolOutcome {
        let text = |name: &str| {
            let given = arguments.get(name).and_then(Value::as_str);
            given.map(str::trim).filter(|given| !given.is_empty())
        };
        let target = match self
            .rollout_to_undo(text("changeId").unwrap_or_default())
            .await
        {
            Ok(target) => target,
            Err(refusal) => return tool_error(format!("Nothing was rolled back: {refusal}")),
        };
        // The cluster it was rolled out on, by its id: on any other, a Deployment of the same
        // name had no such rollout, and an undo would take back whatever it runs now.
        let may_change = {
            let state = self.state.lock().await;
            Uuid::parse_str(&target.kubernetes_cluster_id)
                .is_ok_and(|cluster_id| state.clusters.contains_key(&cluster_id))
        };
        if !may_change {
            return tool_error(format!(
                "Nothing was rolled back: the change was rolled out on a cluster this round may not change (kubernetesClusterId {}). Leave the rollback in your recommendations for a human.",
                target.kubernetes_cluster_id
            ));
        }

        let (rationale, expected_effect) = describe_kubernetes_rollback(&target, text("reason"));
        let rollback = Map::from_iter([
            ("stepType".to_string(), json!("Kubectl")),
            (
                "kubernetesClusterId".to_string(),
                json!(target.kubernetes_cluster_id),
            ),
            (
                "command".to_string(),
                json!(build_kubernetes_rollback_command(&target)),
            ),
            ("rationale".to_string(), json!(rationale)),
            ("expectedEffect".to_string(), json!(expected_effect)),
        ]);
        match self.config.mode {
            ToolkitMode::FullAuto => {
                self.execute_single_command(&rollback, Some(target.change.id))
                    .await
            }
            ToolkitMode::Suggest => self.propose_rollback(&rollback, target.change.id).await,
        }
    }

    /// The rollout that the change `change_id` made, or was recorded with, as long as it is the
    /// last of its Deployment; `Err` says why none is undone
    /// (`ChangeRollback.resolveKubernetesTarget`).
    async fn rollout_to_undo(&self, change_id: &str) -> Result<KubernetesRollbackTarget, String> {
        if Uuid::parse_str(change_id).is_err() {
            return Err("changeId must be the id of a recorded change, as the Recent changes section lists it.".to_string());
        }
        let Some(clickhouse) = self.config.clickhouse.as_deref() else {
            return Err("this server keeps no recorded changes.".to_string());
        };
        let project_id = self.config.suggestion.project_id;
        let change = read_change_via_client(clickhouse, project_id, change_id)
            .await
            .map_err(|error| format!("the change could not be read: {error}"))?
            .ok_or_else(|| {
                format!("No change with id {change_id} was recorded in this project.")
            })?;
        let rollout = match change.service_id {
            Some(service_id) if change.fields.kubernetes_deployment.is_none() => {
                read_sibling_rollout_via_client(clickhouse, project_id, service_id, change.time)
                    .await
                    .map_err(|error| {
                        format!("the rollouts recorded with the change could not be read: {error}")
                    })?
                    .unwrap_or(change)
            }
            _ => change,
        };
        let target = match read_kubernetes_rollback_target(&rollout) {
            KubernetesRollbackResolution::Target(target) => *target,
            KubernetesRollbackResolution::Refusal(refusal) => return Err(refusal),
        };
        let later_changes = read_later_changes_via_client(clickhouse, project_id, &target)
            .await
            .map_err(|error| {
                format!("whether the Deployment changed again after this change could not be read, and an undo would then undo the newer change: {error}")
            })?;
        match find_later_change_of_deployment(&target, &later_changes) {
            Some(later) => Err(changed_again(&target, later)),
            None => Ok(target),
        }
    }

    /// Records `rollback`, of the change `change_id`, as the first step of the plan.
    async fn propose_rollback(
        &self,
        rollback: &Map<String, Value>,
        change_id: String,
    ) -> RunToolOutcome {
        if self.proposed_commands().await.len() >= MAX_PLAN_COMMANDS {
            return tool_error(format!(
                "Nothing was recorded: a plan may contain at most {MAX_PLAN_COMMANDS} commands, and yours has that many. Propose it again with propose_remediation_commands without a step the rollback makes needless, then call roll_back_change."
            ));
        }
        let mut command = match self
            .parse_and_validate_command(rollback, 1, false, Some(change_id))
            .await
        {
            Ok(command) => command,
            Err(reason) => return tool_error(format!("Nothing was recorded: {reason}")),
        };
        if let Err(refusal) = self.enrich_proposed_command(&mut command).await {
            return tool_error(refusal);
        }
        // As every command of a plan that is proposed: it runs only once a person approves it.
        command.policy_verdict = PolicyVerdict::RequiresApproval;
        let put_back = command.git_ops.as_ref().filter(|git_ops| git_ops.puts_back);
        let note = put_back.map(|git_ops| {
            format!(
                " Note: {} The lasting rollback is reverting that deploy where it is declared - say so in your analysis.",
                git_ops.summary
            )
        });
        let text = format!(
            "Recorded \"{}\" as the first step of the plan for one-click human approval. Add any other fix with propose_remediation_commands — it goes after the rollback; do not repeat the rollback there. Then finish your analysis.{}",
            command.command,
            note.unwrap_or_default()
        );
        let mut state = self.state.lock().await;
        state
            .rollbacks
            .retain(|recorded| !is_same_change(recorded, &command));
        state.rollbacks.push(command);
        RunToolOutcome {
            success: true,
            text,
            error_message: None,
            row_count: 1,
            citation_label: Some("Recorded change rollback".to_string()),
        }
    }
}

/// Waits for a `RunnerJob`, touching `AIRun.lastHeartbeatAt` at every `touch_every` beside it so
/// that a long-running command does not trip stale-run recovery.
pub(super) async fn wait_with_heartbeat(
    pool: &PgPool,
    run_id: Uuid,
    touch_every: Duration,
    job_id: Uuid,
    command: &PlanCommand,
) -> Result<AgentJob, sqlx::Error> {
    tokio::select! {
        ended = agent_job::wait_until_ended(pool, job_id, command) => ended,
        never = keep_run_alive(pool, run_id, touch_every) => match never {},
    }
}

async fn keep_run_alive(pool: &PgPool, run_id: Uuid, touch_every: Duration) -> Infallible {
    let mut ticker = tokio::time::interval(touch_every);
    ticker.tick().await; // consume immediate tick
    loop {
        ticker.tick().await;
        let _ = sqlx::query(
            r#"UPDATE "AIRun" SET "lastHeartbeatAt" = now() WHERE "_id" = $1 AND "status" = 'Running'"#,
        )
        .bind(run_id)
        .execute(pool)
        .await;
    }
}

/// Checks whether a cloud resource command targets one of the linked `CloudResource`s that is
/// tagged as Infrastructure-as-Code (`managedAsCode`).
fn detect_cloud_command_managed_as_code(
    resource_type: AiResourceType,
    command: &str,
    linked: &[LinkedCloudResourceInfo],
) -> Option<String> {
    let provider = resource_type.cloud()?;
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
    let provider = resource_type?.cloud()?;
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

/// The changes of the target's Deployment recorded since the one to undo.
async fn read_later_changes_via_client(
    clickhouse: &dyn ClickHouseQueryClient,
    project_id: Uuid,
    target: &KubernetesRollbackTarget,
) -> Result<Vec<RecordedChange>, String> {
    let (since, now) = (target.change.time, Utc::now());
    if now <= since {
        return Ok(Vec::new());
    }
    let start = since.format("%Y-%m-%d %H:%M:%S%.3f");
    let end = now.format("%Y-%m-%d %H:%M:%S%.3f");
    let sql = format!(
        "SELECT _id, time, eventType, title, primaryEntityId, attributes \
         FROM ChangeEventV1 \
         WHERE projectId = '{project_id}' \
           AND time >= '{start}' AND time <= '{end}' AND {} \
         ORDER BY time ASC LIMIT 200",
        target.changes_of_deployment()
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
                        "items": command_item_schema(self.toolkit.about_rollbacks())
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
            input_schema: command_item_schema(self.toolkit.about_rollbacks()),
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
            description: format!("Roll back a Kubernetes rollout OneUptime recorded, by its changeId from the Recent changes section. OneUptime builds the exact kubectl rollout undo from the Deployment, namespace and cluster the change names - you do not write it - and refuses when the change names no Deployment on a cluster this round may change, or when the Deployment changed again after it (an undo would then undo the later change). {} Use it when the evidence says that change caused the signal.", match self.toolkit.config.mode {
                ToolkitMode::FullAuto => "It then runs like a change you execute with execute_remediation_command: the same policy, mode, breaker and limit on commands apply.",
                ToolkitMode::Suggest => "It is recorded as the FIRST step of the plan for one-click human approval; propose_remediation_commands adds the rest of your plan after it (do not repeat the rollback there).",
            }),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "changeId": {
                        "type": "string",
                        "description": "The change's id (changeId in the Recent changes section)."
                    },
                    "reason": {
                        "type": "string",
                        "description": "Why rolling this change back fixes the signal, in one or two sentences — shown to humans after OneUptime's own description of the change."
                    }
                },
                "required": ["changeId", "reason"]
            }),
        }
    }

    async fn execute(&self, arguments: &Map<String, Value>) -> RunToolOutcome {
        self.toolkit.roll_back_change(arguments).await
    }
}

/// What the model is told of a command, `about_rollbacks` being what it is told of its rollback.
fn command_item_schema(about_rollbacks: &str) -> Value {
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
                "description": about_rollbacks
            },
            "timeoutInMs": {
                "type": "integer",
                "description": format!(
                    "Optional command timeout in milliseconds ({MIN_COMMAND_TIMEOUT_MS}..{MAX_COMMAND_TIMEOUT_MS}, for Kubectl at most {MAX_KUBECTL_TIMEOUT_MS})."
                )
            }
        },
        "required": ["stepType", "command", "rationale", "expectedEffect"]
    })
}

#[cfg(test)]
mod change_rollback_tests;
#[cfg(test)]
mod test_round;
#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
