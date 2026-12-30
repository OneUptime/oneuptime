//! Tools offered to OneUptime AI during a `RemediationExecution` command round (Node's
//! `Utils/AI/Remediation/RemediationCommandTools.ts`).
//!
//! Offers:
//! - `list_command_targets`: lists eligible Runners, Kubernetes clusters, and infrastructure
//!   resources (with live write scopes, modes, and allowlists);
//! - `propose_remediation_commands` (Suggest mode): validates and records a plan of up to 5
//!   commands for human approval ([`reads`] says what becomes of one that only reads);
//! - `execute_remediation_command` (FullAuto mode): validates, checks live target readiness,
//!   GitOps ownership, Cloud IaC tags, OpenStack reach, two-approvals policy, per-cluster /
//!   per-resource hourly breakers and holds, persists before enqueue, runs via the target agent,
//!   keeps the run heartbeat alive while waiting, captures `revertWatch` and Cloud undo commands,
//!   and leaves a change that cannot run unattended to a person ([`held_changes`]). A change
//!   whose rollback could not run unattended does not run either ([`rollback_rules`]);
//! - `roll_back_change` (rounds on clusters, with ClickHouse): builds and proposes or runs a
//!   deterministic `kubectl rollout undo` from a recorded `ChangeEventV1` row.

mod declared_resources;
mod held_changes;
mod openstack_reach;
mod outcome;
mod reads;
mod rollback_rules;
mod validation_and_exec;

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_resource_policy::cloud_catalog::{
    get_cloud_undo_command, parse_cloud_command, read_cloud_replaced_value, CloudUndoResult,
};
use ou_resource_policy::openstack::describe_openstack_change_reach_counts;
use ou_resource_policy::{render_resource_display_command, tokenize_resource_command};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::command_reach::{CommandReach, ReachedCluster, ReachedResource};
use crate::insight_scan::change_rollback::{
    build_kubernetes_rollback_command, describe_kubernetes_rollback,
};
use crate::investigation_engine::{RunTool, RunToolOutcome};
use crate::llm::LLMToolDefinition;
use crate::run_shared::RunShared;
use crate::toolbox::{ClickHouseQueryClient, COMMAND_TARGETS_CITATION};

use super::agent_job::{self, AgentJob};
use super::command_plan::{
    CommandPlan, CommandStepType, PlanCommand, PlanExecutionStatus, MAX_COMMAND_TIMEOUT_MS,
    MAX_KUBECTL_TIMEOUT_MS, MAX_PLAN_COMMANDS, MIN_COMMAND_TIMEOUT_MS,
};
use super::command_policy::is_riskier_change_now;
use super::git_ops_inspector;
use super::mcp_fix_runner::asks_two_people_to_approve;
use super::resource_type::AiResourceType;
use super::rollout_undo::rollout_to_undo;
use super::suggestion::Suggestion;
use super::target_access::{KubernetesAgentPosture, ResourceAiAgentPosture, TargetRemediationMode};
use held_changes::NeedsAPerson;
use openstack_reach::READ_THE_REACH_YOURSELF;
use reads::{refuse_read, take_checks_off};
use rollback_rules::{
    has_riskier_rollback, RISKIER_ROLLBACK_NEEDS_TWO_PEOPLE, ROLLBACK_ON_A_RESOURCE,
    ROLLBACK_ON_RUNNERS_AND_CLUSTERS,
};

pub use held_changes::HeldChange;
pub(crate) use openstack_reach::is_evacuation;
pub(super) use rollback_rules::undo_of_cloud_change;

/// What becomes of a fix for a place that a round changes nothing in.
const LEAVE_IT_TO_A_PERSON: &str =
    "no change runs or is proposed there in this round; put a fix for it in your recommendations for a human";

/// Heartbeat touch interval while waiting for a command job to finish.
pub(super) const HEARTBEAT_TOUCH_EVERY: Duration = Duration::from_secs(25);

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
}

#[derive(Debug, Default)]
pub(super) struct ToolkitState {
    /// The rollbacks that `roll_back_change` recorded for a person to approve: the first steps of
    /// the plan, whatever `propose_remediation_commands` proposes before or after.
    rollbacks: Vec<PlanCommand>,
    pub(super) proposed_commands: Vec<PlanCommand>,
    /// Every change that was handed over, or was about to be.
    pub(super) executed_commands: Vec<PlanCommand>,
    /// The places in `executed_commands` of those that certainly did not run.
    never_ran: HashSet<usize>,
    pub(super) commands_needing_approval: Vec<HeldChange>,
    pub(super) clusters: HashMap<Uuid, ClusterTarget>,
    pub(super) resources: HashMap<(AiResourceType, Uuid), ResourceTarget>,
    pub(super) revoked_clusters: HashSet<Uuid>,
    pub(super) revoked_resources: HashSet<(AiResourceType, Uuid)>,
}

impl ToolkitState {
    /// The plan a person approves: the rollbacks, then what else was proposed, each once.
    fn plan(&self) -> Vec<PlanCommand> {
        let mut plan: Vec<PlanCommand> = Vec::new();
        for command in self.rollbacks.iter().chain(&self.proposed_commands) {
            if !plan.iter().any(|planned| is_same_change(planned, command)) {
                let mut command = command.clone();
                command.sequence = i64::try_from(plan.len() + 1).unwrap_or(1);
                plan.push(command);
            }
        }
        plan
    }

    /// The changes that ran, or may have: those nobody took are none.
    fn changes_made(&self) -> Vec<PlanCommand> {
        let handed_over = self.executed_commands.iter().enumerate();
        let made = handed_over.filter(|(at, _)| !self.never_ran.contains(at));
        made.map(|(_, command)| command.clone()).collect()
    }

    fn has_made_a_change(&self) -> bool {
        self.executed_commands.len() > self.never_ran.len()
    }
}

/// Whether two commands do the same in the same place.
fn is_same_change(one: &PlanCommand, other: &PlanCommand) -> bool {
    one.step_type == other.step_type
        && one.runner_id == other.runner_id
        && one.kubernetes_cluster_id == other.kubernetes_cluster_id
        && one.resource_type == other.resource_type
        && one.resource_id == other.resource_id
        && one.command == other.command
}

/// Shared state and tool factory for one `RemediationExecution` command round.
#[derive(Debug, Clone)]
pub struct RemediationCommandToolkit {
    pub(super) config: Arc<CommandToolkitConfig>,
    pub(super) state: Arc<Mutex<ToolkitState>>,
    /// What its tools share with the others of the run.
    run_shared: Arc<RunShared>,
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
            run_shared: Arc::default(),
        }
    }

    /// What its tools share, for the others of the run.
    pub(crate) const fn run_shared(&self) -> &Arc<RunShared> {
        &self.run_shared
    }

    /// The clusters and the resources of the round, where the run looks for the cause and sees
    /// to what a change did.
    pub(crate) fn reach(&self) -> CommandReach {
        let clusters = self.config.clusters.iter().map(|cluster| ReachedCluster {
            id: cluster.cluster_id,
            name: cluster.cluster_name.clone(),
            identifier: cluster.cluster_identifier.clone(),
            runner: cluster
                .is_legacy_runner
                .then(|| cluster.runner_name.clone()),
        });
        let resources = self
            .config
            .resources
            .iter()
            .map(|resource| ReachedResource {
                kind: resource.resource_type,
                id: resource.resource_id,
                name: resource.resource_name.clone(),
            });
        CommandReach::on(clusters.collect(), resources.collect())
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
        if !self.config.clusters.is_empty() && self.config.clickhouse.is_some() {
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

    /// The changes that ran, or may have (in `FullAuto` mode). One that its agent did not take, or
    /// refused, changed nothing and is none of them.
    pub async fn executed_commands(&self) -> Vec<PlanCommand> {
        self.state.lock().await.changes_made()
    }

    /// The changes that a `FullAuto` round left to a person, each with what held it back.
    pub async fn commands_needing_approval(&self) -> Vec<HeldChange> {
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
        if let Some((refusal, _)) = refuse_read(&cmd) {
            return Err(refusal);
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
                    "- cluster \"{name}\" (unavailable right now: held by {reason} — {LEAVE_IT_TO_A_PERSON})"
                ));
            }
            for name in &self.config.breaker_tripped_clusters {
                lines.push(format!(
                    "- cluster \"{name}\" (unavailable right now: it had as many unattended AI fixes in the last hour as it may — {LEAVE_IT_TO_A_PERSON})"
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
            }
            for (label, reason) in &self.config.held_resources {
                lines.push(format!(
                    "- {label} (unavailable right now: held by {reason} — {LEAVE_IT_TO_A_PERSON})"
                ));
            }
            for label in &self.config.breaker_tripped_resources {
                lines.push(format!(
                    "- {label} (unavailable right now: it had as many unattended AI fixes in the last hour as it may — {LEAVE_IT_TO_A_PERSON})"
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
            citation_label: Some(COMMAND_TARGETS_CITATION.to_string()),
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
            match self.parse_and_validate_command(obj, seq, false, None).await {
                Ok(cmd) => validated.push(cmd),
                Err(reason) => {
                    return tool_error(format!("Command #{seq} rejected: {reason}"));
                }
            }
        }
        let checks = match take_checks_off(&mut validated, rollbacks > 0) {
            Ok(checks) => checks,
            Err(refusal) => return tool_error(refusal),
        };
        for cmd in &mut validated {
            if let Err(reason) = self.enrich_proposed_command(cmd).await {
                return tool_error(format!("Command #{} rejected: {reason}", cmd.sequence));
            }
        }

        let (plan, asked) = {
            let mut state = self.state.lock().await;
            state.proposed_commands = validated;
            let asked = state.rollbacks.len() + state.proposed_commands.len();
            (state.plan(), asked)
        };
        let count = plan.len();
        let mut summary_lines = vec![format!(
            "Recorded {count} command(s) for human approval (nothing has been executed yet):"
        )];
        if asked > count {
            summary_lines.push(
                "A command that you gave more than once is in the plan once, where it came first."
                    .to_string(),
            );
        }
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
        if !checks.is_empty() {
            summary_lines.push("\nLeft out of the plan, because these only read and nobody has to approve them. Say in the **Verification** section of your final answer what each should show once the plan has run:".to_string());
            summary_lines.extend(checks.iter().map(|check| format!("- `{}`", check.command)));
        }

        RunToolOutcome {
            success: true,
            text: summary_lines.join("\n"),
            error_message: None,
            row_count: count,
            citation_label: Some(format!("Proposed a {count}-command remediation plan")),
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

        if let Some((refusal, read_tool)) = refuse_read(&cmd) {
            return tool_error(format!(
                "{refusal} Run it with {read_tool} and execute only the change."
            ));
        }

        // Where it runs, as it is set up now: whether that lets it run with nobody asked.
        let needs = match self.refresh_target_before_run(&mut cmd).await {
            Ok(needs) => needs,
            Err(reason) => return tool_error(reason),
        };

        // GitOps inspection for kubectl commands.
        let mut gitops_inspection = None;
        if cmd.step_type == CommandStepType::Kubectl {
            let inspection =
                git_ops_inspector::inspect(&self.config.pool, &self.config.suggestion, &cmd).await;
            if let Some(insp) = &inspection {
                cmd.git_ops = insp.git_ops.clone();
                if let Some(git_ops) = &insp.git_ops {
                    if git_ops.reconciles_on_its_own && git_ops.puts_back {
                        let needs = NeedsAPerson::put_back(git_ops);
                        return self.leave_to_a_person(cmd, needs).await;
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

        // A cloud change names a resource of its account's inventory, and is only proposed where
        // code declares that.
        let declared_by = match self.find_declaring_code(&mut cmd).await {
            Ok(declared_by) => declared_by,
            Err(refusal) => return tool_error(refusal),
        };
        if let Some(refusal) = self.hold_for_declaring_code(&cmd, declared_by).await {
            return refusal;
        }

        // The mode, the command policy or the allowlist asks for a person.
        if let Some(needs) = needs {
            return self.leave_to_a_person(cmd, needs).await;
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
            return self
                .leave_to_a_person(cmd, NeedsAPerson::two_people())
                .await;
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
        let target = match rollout_to_undo(
            self.config.clickhouse.as_deref(),
            self.config.suggestion.project_id,
            text("changeId").unwrap_or_default(),
        )
        .await
        {
            Ok(target) => target,
            Err(refusal) => {
                let why = refusal.for_ai();
                return tool_error(format!("Nothing was rolled back: {why}"));
            }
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
            ToolkitMode::Suggest => {
                let deployment = format!("{}/{}", target.namespace, target.deployment_name);
                self.propose_rollback(&rollback, target.change.id, &deployment)
                    .await
            }
        }
    }

    /// Records `rollback`, of the change `change_id` of `deployment`, as the first step of the
    /// plan.
    async fn propose_rollback(
        &self,
        rollback: &Map<String, Value>,
        change_id: String,
        deployment: &str,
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
            citation_label: Some(format!("Proposed rolling back {deployment}")),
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
            description: "Execute one remediation command immediately on an eligible Runner, Kubernetes cluster, or infrastructure resource. A change that needs a human (a riskier one, one of what git or infrastructure code declares, one that this project asks two people to approve) does not run: it is refused and recorded, and proposed for one-click approval when this round ends, provided no other change ran.".to_string(),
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
        roll_back_change_definition(match self.toolkit.config.mode {
            ToolkitMode::FullAuto => " It then runs like a change you execute with execute_remediation_command: the same policy, mode, breaker and limit on commands apply.",
            ToolkitMode::Suggest => " It is recorded as the FIRST step of the plan for one-click human approval; propose_remediation_commands adds the rest of your plan after it (do not repeat the rollback there).",
        })
    }

    async fn execute(&self, arguments: &Map<String, Value>) -> RunToolOutcome {
        self.toolkit.roll_back_change(arguments).await
    }
}

/// `roll_back_change` as a model is told of it; `then` says what becomes of the command.
pub(crate) fn roll_back_change_definition(then: &str) -> LLMToolDefinition {
    LLMToolDefinition {
        name: "roll_back_change".to_string(),
        description: format!("Roll back a Kubernetes rollout OneUptime recorded, by its changeId from the Recent changes section. OneUptime builds the exact kubectl rollout undo from the Deployment, namespace and cluster the change names - you do not write it - and refuses when the change names no Deployment on a cluster this round may change, or when the Deployment changed again after it (an undo would then undo the later change).{then} Use it when the evidence says that change caused the signal."),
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
mod shell_policy_tests;
#[cfg(test)]
pub(super) mod test_round;
#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
