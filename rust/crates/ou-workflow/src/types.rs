//! Shared workflow domain types, graph model, Run-As authority hierarchy,
//! durable resume state, and error types.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use thiserror::Error;

/// Default maximum workflow execution timeout (`120_000 ms` = 2 minutes).
pub const DEFAULT_WORKFLOW_TIMEOUT_MS: u64 = 120_000;
/// Default maximum script step timeout (`5_000 ms`).
pub const DEFAULT_SCRIPT_TIMEOUT_MS: u64 = 5_000;
/// Maximum nested sub-workflow call chain depth (`WorkflowRun`).
pub const MAX_WORKFLOW_CALL_DEPTH: usize = 10;
/// Hard byte cap on serialized `WorkflowLog.resumeData` (`1 MiB`).
pub const WORKFLOW_MAX_RESUME_DATA_BYTES: usize = 1024 * 1024;
/// Maximum `Sleep` duration (`30 days` in milliseconds).
pub const MAX_SLEEP_IN_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// Errors returned by the workflow engine, template engine, components, or API.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum WorkflowError {
    /// Invalid request or component configuration.
    #[error("{0}")]
    BadData(String),
    /// Caller lacks permission or Run-As authority.
    #[error("{0}")]
    NotAuthorized(String),
    /// Requested workflow, log, or schema entity does not exist.
    #[error("{0}")]
    NotFound(String),
    /// Workflow or step wall-clock deadline expired.
    #[error("{0}")]
    Timeout(String),
    /// Cycle detected in DAG graph or sub-workflow call chain.
    #[error("{0}")]
    CyclicWorkflow(String),
    /// Private incident, alert, or episode refused.
    #[error("{0}")]
    PrivateRecordRefused(String),
    /// Payload exceeded allowed size limit.
    #[error("{0}")]
    PayloadTooLarge(String),
    /// Workflow is disabled or temporarily unavailable.
    #[error("{0}")]
    ServiceUnavailable(String),
    /// Internal or storage failure.
    #[error("{0}")]
    Internal(String),
}

/// Lifecycle status of a `WorkflowLog` execution record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkflowStatus {
    /// Queued and waiting for a worker to claim it.
    Scheduled,
    /// Actively executing steps.
    Running,
    /// Durably parked by `Sleep` or `RequestApproval`.
    Waiting,
    /// Completed successfully with no unhandled step errors.
    Success,
    /// Failed due to a fatal error or unhandled step error port.
    Error,
    /// Exceeded its wall-clock budget or reaped by `Workflow:TimeoutJobs`.
    Timeout,
}

/// Execution authority configured on a workflow (`WorkflowRunAs.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "PascalCase")]
pub enum WorkflowRunAs {
    /// Default Project Admin scope (without private records or team-access edits).
    #[default]
    Default,
    /// Elevated Project Owner scope.
    ProjectOwner,
    /// Custom project role with an explicit permission set.
    CustomRole {
        /// Identifier of the custom role.
        role_id: String,
        /// Optional display name.
        role_name: Option<String>,
        /// Explicit permission strings granted by this custom role.
        permissions: BTreeSet<String>,
    },
}

impl WorkflowRunAs {
    /// Returns `true` when this Run-As is not `Default`.
    pub fn is_raised(&self) -> bool {
        !matches!(self, Self::Default)
    }

    /// Returns `true` when project-wide global variables MUST be withheld so project
    /// secrets are never leaked to custom / lower-privilege / raised Run-As principals.
    pub fn should_withhold_global_variables(&self) -> bool {
        self.is_raised()
    }
}

/// Authority verification helper preventing privilege escalation across `WorkflowRun`
/// parent -> child invocations (`WorkflowRunAsAuthority`).
#[derive(Debug, Clone, Default)]
pub struct WorkflowRunAsAuthority;

impl WorkflowRunAsAuthority {
    /// Default permission baseline held by `WorkflowRunAs::Default`.
    pub fn default_permissions() -> BTreeSet<String> {
        [
            "ProjectAdmin",
            "ReadProject",
            "ReadIncident",
            "EditIncident",
            "ReadAlert",
            "EditAlert",
            "ReadMonitor",
            "EditMonitor",
            "RunWorkflow",
        ]
        .into_iter()
        .map(String::from)
        .collect()
    }

    /// Verifies that a parent workflow running as `caller` is permitted to start a child
    /// workflow configured to run as `target` (non-escalation invariant).
    pub fn assert_may_start(
        caller: &WorkflowRunAs,
        target: &WorkflowRunAs,
    ) -> Result<(), WorkflowError> {
        match (caller, target) {
            // ProjectOwner dominates Default and any CustomRole.
            (WorkflowRunAs::ProjectOwner, _) => Ok(()),
            // Default can invoke Default, or a CustomRole whose permissions are a subset of Default.
            (WorkflowRunAs::Default, WorkflowRunAs::Default) => Ok(()),
            (WorkflowRunAs::Default, WorkflowRunAs::ProjectOwner) => {
                Err(WorkflowError::NotAuthorized(
                    "Child workflow requires ProjectOwner Run-As, which exceeds caller's Default authority."
                        .to_string(),
                ))
            }
            (
                WorkflowRunAs::Default,
                WorkflowRunAs::CustomRole { permissions, .. },
            ) => {
                let baseline = Self::default_permissions();
                if permissions.is_subset(&baseline) {
                    Ok(())
                } else {
                    Err(WorkflowError::NotAuthorized(
                        "Child workflow CustomRole permissions exceed caller's Default authority."
                            .to_string(),
                    ))
                }
            }
            // CustomRole cannot escalate to ProjectOwner or to Default (unless it holds all Default perms).
            (
                WorkflowRunAs::CustomRole { .. },
                WorkflowRunAs::ProjectOwner,
            ) => Err(WorkflowError::NotAuthorized(
                "CustomRole workflow cannot invoke a ProjectOwner child workflow.".to_string(),
            )),
            (
                WorkflowRunAs::CustomRole {
                    permissions: caller_perms,
                    ..
                },
                WorkflowRunAs::Default,
            ) => {
                let baseline = Self::default_permissions();
                if baseline.is_subset(caller_perms) {
                    Ok(())
                } else {
                    Err(WorkflowError::NotAuthorized(
                        "CustomRole workflow cannot escalate to Default Project Admin authority."
                            .to_string(),
                    ))
                }
            }
            (
                WorkflowRunAs::CustomRole {
                    permissions: caller_perms,
                    ..
                },
                WorkflowRunAs::CustomRole {
                    permissions: target_perms,
                    ..
                },
            ) => {
                if target_perms.is_subset(caller_perms) {
                    Ok(())
                } else {
                    Err(WorkflowError::NotAuthorized(
                        "Child workflow CustomRole permissions exceed caller's CustomRole authority."
                            .to_string(),
                    ))
                }
            }
        }
    }
}

/// Type of a `WorkflowVariable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WorkflowVariableType {
    /// Plain text or secret variable.
    #[default]
    Text,
    /// OAuth 2.0 client-credentials / refresh-token variable (always treated as secret).
    OAuth2,
}

/// Workflow variable (local to one workflow when `workflow_id.is_some()`, or global to project).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowVariable {
    /// Variable identifier.
    pub id: String,
    /// Owning project ID.
    pub project_id: String,
    /// Owning workflow ID (`None` for project-wide global variables).
    pub workflow_id: Option<String>,
    /// Variable lookup name referenced via `{{local.variables.<name>}}` or `{{global.variables.<name>}}`.
    pub name: String,
    /// Variable value (`content`).
    pub content: String,
    /// Whether this variable holds a secret value.
    pub is_secret: bool,
    /// Text vs OAuth2 variable kind.
    #[serde(default)]
    pub variable_type: WorkflowVariableType,
    /// Current OAuth 2.0 access token (when `variable_type == OAuth2`).
    pub oauth_access_token: Option<String>,
    /// OAuth 2.0 client secret (never injected into templates, always redacted).
    pub oauth_client_secret: Option<String>,
    /// OAuth 2.0 refresh token (never injected into templates, always redacted).
    pub oauth_refresh_token: Option<String>,
    /// OAuth 2.0 access token expiry timestamp.
    pub oauth_token_expires_at: Option<DateTime<Utc>>,
}

impl WorkflowVariable {
    /// Returns the runtime value injected into templates (access token for OAuth2, else `content`).
    pub fn effective_value(&self) -> &str {
        if self.variable_type == WorkflowVariableType::OAuth2 {
            self.oauth_access_token.as_deref().unwrap_or("")
        } else {
            &self.content
        }
    }

    /// Returns `true` if this is an OAuth 2.0 variable whose access token is missing,
    /// expired, or expiring within `leeway_secs` seconds.
    pub fn needs_oauth_refresh(&self, now: DateTime<Utc>, leeway_secs: i64) -> bool {
        if self.variable_type != WorkflowVariableType::OAuth2 {
            return false;
        }
        let has_token = self
            .oauth_access_token
            .as_deref()
            .is_some_and(|t| !t.is_empty());
        if !has_token {
            return true;
        }
        match self.oauth_token_expires_at {
            Some(exp) => exp <= now + chrono::Duration::seconds(leeway_secs),
            None => false,
        }
    }
}

/// One node in a workflow DAG.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowNode {
    /// Unique node instance ID inside this workflow (e.g. `"webhook-1"`, `"if-else-2"`).
    pub id: String,
    /// Component catalog ID (e.g. `"webhook"`, `"if-else"`, `"javascript"`, `"incident-create-one"`).
    pub component_id: String,
    /// Whether this node is a trigger node (`true`) or action/step node (`false`).
    #[serde(default)]
    pub is_trigger: bool,
    /// Configured argument values (may contain `{{...}}` template expressions).
    #[serde(default)]
    pub arguments: Map<String, Value>,
    /// Optional human-readable title shown in traces and logs.
    pub title: Option<String>,
}

/// Directed edge connecting a source node's output port to a target node.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowEdge {
    /// Source node ID.
    pub source_node_id: String,
    /// Output port ID on the source node (e.g. `"out"`, `"success"`, `"error"`, `"yes"`, `"no"`).
    pub source_port_id: String,
    /// Target node ID.
    pub target_node_id: String,
}

/// Workflow DAG definition.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowGraph {
    /// All nodes in the workflow.
    pub nodes: Vec<WorkflowNode>,
    /// Directed edges between nodes.
    pub edges: Vec<WorkflowEdge>,
}

impl WorkflowGraph {
    /// Finds a node by its instance `id`.
    pub fn find_node(&self, id: &str) -> Option<&WorkflowNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// Finds the trigger node in the graph.
    pub fn trigger_node(&self) -> Option<&WorkflowNode> {
        self.nodes.iter().find(|n| n.is_trigger)
    }

    /// Returns target node IDs connected to `(source_node_id, source_port_id)`.
    /// An edge to a node the graph does not have leads nowhere, as in Node's
    /// `makeRunStack`.
    pub fn outgoing_targets(&self, source_node_id: &str, source_port_id: &str) -> Vec<String> {
        self.edges
            .iter()
            .filter(|e| e.source_node_id == source_node_id && e.source_port_id == source_port_id)
            .filter(|e| self.find_node(&e.target_node_id).is_some())
            .map(|e| e.target_node_id.clone())
            .collect()
    }
}

/// Stored workflow definition record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinition {
    /// Workflow UUID.
    pub id: String,
    /// Owning project UUID.
    pub project_id: String,
    /// Human-readable workflow name.
    pub name: String,
    /// Whether triggers are enabled.
    pub is_enabled: bool,
    /// Whether workflow is archived (archived workflows never run).
    pub is_archived: bool,
    /// Trigger component ID (e.g. `"webhook"`, `"huntress-incident-report"`, `"incident-on-create"`).
    pub trigger_id: Option<String>,
    /// Configured trigger arguments (e.g. `listen-on`, `organizations`, `schedule`).
    #[serde(default)]
    pub trigger_arguments: Map<String, Value>,
    /// Secret key for `/workflow/trigger/:secretkey` or Huntress webhook.
    pub webhook_secret_key: Option<String>,
    /// Signing secret for Huntress / signed webhooks.
    pub webhook_signing_secret: Option<String>,
    /// Secret key for `/workflow/incoming-email/trigger`.
    pub incoming_email_secret_key: Option<String>,
    /// Run-As execution authority.
    #[serde(default)]
    pub run_as: WorkflowRunAs,
    /// Workflow DAG graph.
    pub graph: WorkflowGraph,
}

/// Record of an error-port transition whose `error` output port had no outgoing edge
/// (`UnhandledStepFailure`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnhandledStepFailure {
    /// Node instance ID that routed to an unconnected `error` port.
    pub node_id: String,
    /// Component ID of the step.
    pub component_id: String,
    /// The title of the step's component ("Text to JSON"), as Node names it.
    pub title: String,
}

impl UnhandledStepFailure {
    /// The run log's line for steps that failed with nothing connected to
    /// their Error output (`getUnhandledStepFailureLogLine`).
    pub fn log_line(failures: &[Self]) -> String {
        let steps = failures
            .iter()
            .map(|failure| format!("{} ({})", failure.node_id, failure.title))
            .collect::<Vec<_>>()
            .join(", ");
        if failures.len() == 1 {
            format!("The run failed: step {steps} failed, and nothing is connected to its Error output. Its entry in Steps says why.")
        } else {
            format!("The run failed: steps {steps} failed, and nothing is connected to their Error outputs. Their entries in Steps say why.")
        }
    }
}

/// Structured trace record for one executed step.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepTraceEntry {
    /// Node instance ID.
    pub node_id: String,
    /// Component catalog ID.
    pub component_id: String,
    /// Step outcome status (`"Success"`, `"Error"`, `"Waiting"`, `"DryRunSimulated"`).
    pub status: String,
    /// Output port taken.
    pub execute_port: String,
    /// Redacted step arguments.
    pub arguments: Value,
    /// Redacted step return values.
    pub return_values: Value,
    /// Warnings emitted by this step (redacted).
    pub warnings: Vec<String>,
    /// Optional error message (redacted).
    pub error_message: Option<String>,
    /// Timestamp when step finished.
    pub finished_at: DateTime<Utc>,
}

/// Durable execution state stored in `WorkflowLog.resumeData` when suspended by `Sleep`
/// or `RequestApproval`.
///
/// **CRITICAL SECURITY INVARIANT:** This struct MUST NEVER contain workflow variables,
/// secrets, or OAuth tokens — variables are always re-read fresh from storage on resume.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeState {
    /// Remaining FIFO BFS queue of node IDs to execute upon wakeup.
    pub pending_stack: VecDeque<String>,
    /// Node IDs already executed prior to suspension.
    pub executed_components: Vec<String>,
    /// Return values captured from steps executed prior to suspension.
    pub component_return_values: BTreeMap<String, Value>,
    /// Unhandled error-port failures recorded prior to suspension.
    pub unhandled_step_failures: Vec<UnhandledStepFailure>,
    /// When `RequestApproval` suspends with `reenterCurrentComponentOnResume = true`,
    /// identifies the exact node allowed to re-enter once on resume without triggering
    /// cycle detection.
    pub reenter_node_id: Option<String>,
}

impl ResumeState {
    /// Serializes this `ResumeState` and enforces the hard `1 MiB` (`WORKFLOW_MAX_RESUME_DATA_BYTES`) cap
    /// on its JSON's size in bytes (`assertResumeDataWithinLimit`).
    pub fn to_bounded_json(&self, max_bytes: usize) -> Result<Value, WorkflowError> {
        // Text and JSON values only, so it always serializes.
        let value = serde_json::to_value(self).unwrap_or_default();
        let byte_length = value.to_string().len();
        if byte_length > max_bytes {
            return Err(WorkflowError::BadData(format!(
                "Workflow resume state is too large to suspend ({byte_length} bytes exceeds limit of {max_bytes} bytes). Reduce large outputs stored before the Sleep step."
            )));
        }
        Ok(value)
    }
}

/// Persisted workflow execution log record (`WorkflowLog`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowLogRecord {
    /// Log UUID.
    pub id: String,
    /// Owning project UUID.
    pub project_id: String,
    /// Executed workflow UUID.
    pub workflow_id: String,
    /// Current lifecycle status.
    pub workflow_status: WorkflowStatus,
    /// Redacted, 512 KiB head+tail capped text log.
    pub logs: String,
    /// Structured per-step trace entries (redacted).
    pub step_trace: Vec<WorkflowStepTraceEntry>,
    /// Initial trigger values (for `/workflow/manual/run-again/:workflowLogId`).
    pub trigger_values: Value,
    /// Optional durable resume payload (guaranteed secret-free & `<= 1 MiB`).
    pub resume_data: Option<Value>,
    /// Scheduled wakeup timestamp when `workflow_status == Waiting`.
    pub resume_at: Option<DateTime<Utc>>,
    /// Creation timestamp (used by `TimeoutJobs` for `Scheduled`).
    pub created_at: DateTime<Utc>,
    /// First start timestamp (preserved across sleep/approval resumes!).
    pub started_at: Option<DateTime<Utc>>,
    /// Last status/heartbeat update timestamp (used by `TimeoutJobs` for `Running`!).
    pub updated_at: DateTime<Utc>,
    /// Completion timestamp.
    pub completed_at: Option<DateTime<Utc>>,
    /// User who manually started the run (for audit & Separation of Duties).
    pub started_by_user_id: Option<String>,
    /// Effective Run-As recorded on the run.
    pub run_as: WorkflowRunAs,
    /// Whether this was a test run.
    pub is_test_run: bool,
    /// Whether this was a dry run.
    pub is_dry_run: bool,
}

/// Request payload dispatched onto the `Workflow` queue (`ExecuteWorkflowType`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteWorkflowRequest {
    /// Target workflow UUID.
    pub workflow_id: String,
    /// Pre-created `WorkflowLog` UUID (if `None`, engine creates one).
    pub workflow_log_id: Option<String>,
    /// Trigger input values.
    #[serde(default)]
    pub data: Value,
    /// Member-initiated test run (bypasses disabled-workflow gate).
    #[serde(default)]
    pub is_test_run: bool,
    /// Dry-run mode (executes pure/read-only components, simulates side effects).
    #[serde(default)]
    pub is_dry_run: bool,
    /// Sub-workflow call chain for cycle & depth-10 enforcement.
    #[serde(default)]
    pub call_chain: Vec<String>,
    /// Optional single-step editor test node ID.
    pub run_only_component_id: Option<String>,
    /// Optional pinned step return values for single-step testing.
    #[serde(default)]
    pub pinned_step_outputs: BTreeMap<String, Value>,
    /// Optional resumed execution state (never holds variables/secrets).
    pub resume_state: Option<ResumeState>,
    /// Optional user ID who triggered the run.
    pub started_by_user_id: Option<String>,
    /// Optional Run-As of caller workflow (for non-escalation check on sub-workflows).
    pub caller_run_as: Option<WorkflowRunAs>,
    /// Optional custom wall-clock timeout override in milliseconds.
    pub timeout_ms: Option<u64>,
}
