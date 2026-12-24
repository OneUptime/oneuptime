//! Shared workflow domain types, graph model, Run-As authority hierarchy,
//! durable resume state, and error types.

use chrono::{DateTime, Utc};
use ou_config::js_json::{self, JsObject, JsValue};
use ou_wire::storable_json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use thiserror::Error;

/// Marker rendered in [`fmt::Debug`] output wherever a secret or sensitive
/// credential field is omitted.
const DEBUG_REDACTED: &str = "[REDACTED]";

fn is_sensitive_debug_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "secret",
        "token",
        "password",
        "passwd",
        "key",
        "authorization",
        "cookie",
        "credential",
        "webhook",
        "header",
        "private",
        "cert",
        "auth",
        "bearer",
        "oauth",
        "signature",
        "signing",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn redact_debug_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(redact_debug_map(map)),
        Value::Array(items) => Value::Array(items.iter().map(redact_debug_value).collect()),
        other => other.clone(),
    }
}

fn redact_debug_map(map: &Map<String, Value>) -> Map<String, Value> {
    map.iter()
        .map(|(k, v)| {
            let safe_v = if is_sensitive_debug_key(k) {
                Value::String(DEBUG_REDACTED.to_string())
            } else {
                redact_debug_value(v)
            };
            (k.clone(), safe_v)
        })
        .collect()
}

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
    /// The workflow's project has been blocked by a master admin (`ProjectBlockedException`).
    #[error("{0}")]
    ProjectBlocked(String),
    /// Internal or storage failure.
    #[error("{0}")]
    Internal(String),
}

impl WorkflowError {
    /// The HTTP status the workflow routes answer this refusal with: a bad request 400, a
    /// permission the caller lacks 422 (`NotAuthorizedException`), a blocked project 403.
    pub fn http_status(&self) -> u16 {
        match self {
            Self::BadData(_) | Self::CyclicWorkflow(_) | Self::PrivateRecordRefused(_) => 400,
            Self::NotAuthorized(_) => 422,
            Self::NotFound(_) => 404,
            Self::Timeout(_) => 408,
            Self::PayloadTooLarge(_) => 413,
            Self::ServiceUnavailable(_) => 503,
            Self::ProjectBlocked(_) => 403,
            Self::Internal(_) => 500,
        }
    }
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
    /// Refused by its project's plan before it started (`WorkflowCountExceeded`).
    #[serde(rename = "Workflow Count Exceeded")]
    WorkflowCountExceeded,
    /// A schedule that could not be set (`NotScheduled`): no run.
    #[serde(rename = "Not Scheduled")]
    NotScheduled,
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
    /// Refuses a run of a workflow that runs as `caller` starting, with its
    /// Run Workflow step, one that runs as `target`, as Node's
    /// `WorkflowRunAsAuthority.assertMayStart` does: a child that runs as
    /// Default is started by any workflow; a parent that runs as Default
    /// starts no other child; a raised parent starts a raised child only when
    /// its own permissions include the child's. Project Owner includes every
    /// permission; a custom role includes those it holds, every member's
    /// (`CurrentUser`, `UnAuthorizedSsoUser`, `ProjectUser`), and every one
    /// when it holds Project Owner.
    ///
    /// Node also weighs the labels, scope and blocks of each permission row.
    /// Custom roles here carry permission names only, so a permission held
    /// for some labels counts as held for all.
    pub fn assert_may_start(
        caller: &WorkflowRunAs,
        target: &WorkflowRunAs,
        child_name: Option<&str>,
    ) -> Result<(), WorkflowError> {
        // What the child's permissions are: `None` for Project Owner, which
        // has every one.
        let needed = match target {
            WorkflowRunAs::Default => return Ok(()),
            WorkflowRunAs::ProjectOwner => None,
            WorkflowRunAs::CustomRole { permissions, .. } => Some(permissions),
        };
        let allowed = match caller {
            WorkflowRunAs::Default => false,
            WorkflowRunAs::ProjectOwner => true,
            WorkflowRunAs::CustomRole {
                permissions: held, ..
            } => {
                held.contains(PROJECT_OWNER_PERMISSION)
                    || needed.is_some_and(|needed| {
                        needed.iter().all(|permission| {
                            held.contains(permission)
                                || MEMBER_PERMISSIONS.contains(&permission.as_str())
                        })
                    })
            }
        };
        if allowed {
            return Ok(());
        }
        // `getWorkflowRunAsChildRefusedMessage`, with `describeWorkflowRunAs`
        // for the child, which is never Default here.
        let child = child_name.filter(|name| !name.is_empty()).map_or_else(
            || "The workflow this step starts".to_string(),
            |name| format!("\"{name}\""),
        );
        let runs_as = match target {
            WorkflowRunAs::CustomRole {
                role_name: Some(name),
                ..
            } if !name.is_empty() => format!("the custom role \"{name}\""),
            WorkflowRunAs::CustomRole { .. } => "a custom role".to_string(),
            _ => "Project Owner".to_string(),
        };
        Err(WorkflowError::BadData(format!(
            "{child} runs as {runs_as}, which this workflow's own permissions don't include, so this workflow can't start it. Start it from a workflow that runs with the same permissions or more."
        )))
    }
}

/// The permission that includes every other (`Permission.ProjectOwner`).
const PROJECT_OWNER_PERMISSION: &str = "ProjectOwner";

/// What every member of a project holds, a workflow's run included
/// (`getDefaultUserTenantAccessPermission` with `ProjectUser`).
const MEMBER_PERMISSIONS: [&str; 3] = ["CurrentUser", "UnAuthorizedSsoUser", "ProjectUser"];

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
#[derive(Clone, Serialize, Deserialize)]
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

impl fmt::Debug for WorkflowVariable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let content_display: &str =
            if self.is_secret || self.variable_type == WorkflowVariableType::OAuth2 {
                DEBUG_REDACTED
            } else {
                &self.content
            };
        f.debug_struct("WorkflowVariable")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("workflow_id", &self.workflow_id)
            .field("name", &self.name)
            .field("content", &content_display)
            .field("is_secret", &self.is_secret)
            .field("variable_type", &self.variable_type)
            .field(
                "oauth_access_token",
                &self.oauth_access_token.as_ref().map(|_| DEBUG_REDACTED),
            )
            .field(
                "oauth_client_secret",
                &self.oauth_client_secret.as_ref().map(|_| DEBUG_REDACTED),
            )
            .field(
                "oauth_refresh_token",
                &self.oauth_refresh_token.as_ref().map(|_| DEBUG_REDACTED),
            )
            .field("oauth_token_expires_at", &self.oauth_token_expires_at)
            .finish()
    }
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

    /// Whether this OAuth 2.0 variable's access token will not do and a new
    /// one must be fetched (`!isOAuth2AccessTokenUsable`): there is none; it
    /// expires within `leeway_secs` of `now`; or the identity provider gave
    /// no expiry and it was not fetched (`last_refreshed_at`) at or after
    /// `accept_refreshed_at_or_after`, the start of the run. A variable of
    /// any other type has no token to fetch.
    pub fn needs_oauth_refresh(
        &self,
        now: DateTime<Utc>,
        leeway_secs: i64,
        last_refreshed_at: Option<DateTime<Utc>>,
        accept_refreshed_at_or_after: DateTime<Utc>,
    ) -> bool {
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
            Some(exp) => exp - now <= chrono::Duration::seconds(leeway_secs),
            None => last_refreshed_at.is_none_or(|at| at < accept_refreshed_at_or_after),
        }
    }
}

/// One node in a workflow DAG.
#[derive(Clone, Serialize, Deserialize)]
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

impl fmt::Debug for WorkflowNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkflowNode")
            .field("id", &self.id)
            .field("component_id", &self.component_id)
            .field("is_trigger", &self.is_trigger)
            .field("arguments", &redact_debug_map(&self.arguments))
            .field("title", &self.title)
            .finish()
    }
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
#[derive(Clone, Serialize, Deserialize)]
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
    /// The key in the address of the Incoming Email trigger, `workflow-<key>@...`.
    pub incoming_email_secret_key: Option<String>,
    /// Run-As execution authority.
    #[serde(default)]
    pub run_as: WorkflowRunAs,
    /// Workflow DAG graph.
    pub graph: WorkflowGraph,
}

impl fmt::Debug for WorkflowDefinition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkflowDefinition")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("name", &self.name)
            .field("is_enabled", &self.is_enabled)
            .field("is_archived", &self.is_archived)
            .field("trigger_id", &self.trigger_id)
            .field(
                "trigger_arguments",
                &redact_debug_map(&self.trigger_arguments),
            )
            .field(
                "webhook_secret_key",
                &self.webhook_secret_key.as_ref().map(|_| DEBUG_REDACTED),
            )
            .field(
                "webhook_signing_secret",
                &self.webhook_signing_secret.as_ref().map(|_| DEBUG_REDACTED),
            )
            .field(
                "incoming_email_secret_key",
                &self
                    .incoming_email_secret_key
                    .as_ref()
                    .map(|_| DEBUG_REDACTED),
            )
            .field("run_as", &self.run_as)
            .field("graph", &self.graph)
            .finish()
    }
}

/// Webhook delivery state recorded on a workflow row (`lastWebhookRequestAt`,
/// `lastWebhookError`, `lastWebhookErrorAt`) so the trigger's panel shows whether
/// incoming webhooks reach it (`HuntressWebhookHandler`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowWebhookState {
    /// When the last valid webhook request was accepted.
    pub last_webhook_request_at: Option<DateTime<Utc>>,
    /// Reason the last refused webhook request failed (cleared on acceptance).
    pub last_webhook_error: Option<String>,
    /// When `last_webhook_error` was last written (used for the 60-second write throttle).
    pub last_webhook_error_at: Option<DateTime<Utc>>,
}

/// Minimal `IncidentSeverity` row projected for the Huntress trigger's severity resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncidentSeveritySummary {
    /// Severity record UUID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Rank order (`order` column, ascending = most severe first).
    pub order: i64,
    /// Whether this severity is archived.
    pub is_archived: bool,
}

/// A step that left by its Error output with nothing connected to it (`UnhandledStepFailure`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnhandledStepFailure {
    /// The step's id.
    pub node_id: String,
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
    pub warnings: Vec<WorkflowStepTraceWarning>,
    /// Optional error message (redacted).
    pub error_message: Option<String>,
    /// Timestamp when step finished.
    pub finished_at: DateTime<Utc>,
    /// The entry as the run's row holds it, once a resumed run has read it back from there. It is
    /// written again as it is: it says more than the fields above, such as the shape of a value
    /// too large to keep whole.
    #[serde(skip)]
    pub stored: Option<Map<String, Value>>,
}

/// A warning about a step, as its trace entry keeps it for the Steps view
/// (`WorkflowStepTraceWarning`): the sentence, and for one about a setting, which setting and
/// the `{{...}}` references in it that did not resolve - what marks the setting Did not resolve.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepTraceWarning {
    /// What the warning says.
    pub message: String,
    /// The setting it is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_id: Option<String>,
    /// The references in that setting that did not resolve, as written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved_references: Vec<String>,
}

impl WorkflowStepTraceWarning {
    /// A warning that says `message` and is about no setting.
    pub fn saying(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            ..Self::default()
        }
    }
}

/// What a run that waits (`Sleep`, `RequestApproval`) goes on with. `WorkflowLog.resumeData` holds
/// it as Node's runner writes it: each step's values under `returnValues`, and a step that failed
/// by its own id.
///
/// **CRITICAL SECURITY INVARIANT:** This struct MUST NEVER contain workflow variables,
/// secrets, or OAuth tokens — variables are always re-read fresh from storage on resume.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Value", into = "Value")]
pub struct ResumeState {
    /// Remaining FIFO BFS queue of node IDs to execute upon wakeup. A step that waits to run again
    /// (`RequestApproval`) stands first in it.
    pub pending_stack: VecDeque<String>,
    /// Node IDs already executed prior to suspension.
    pub executed_components: Vec<String>,
    /// Return values captured from steps executed prior to suspension.
    pub component_return_values: BTreeMap<String, JsValue>,
    /// Unhandled error-port failures recorded prior to suspension.
    pub unhandled_step_failures: Vec<UnhandledStepFailure>,
}

impl From<ResumeState> for Value {
    fn from(state: ResumeState) -> Self {
        let values: Map<String, Value> = state
            .component_return_values
            .into_iter()
            .map(|(step, values)| (step, json!({ "returnValues": values })))
            .collect();
        let failures: Vec<Value> = state
            .unhandled_step_failures
            .into_iter()
            .map(|failure| json!({ "componentId": failure.node_id, "title": failure.title }))
            .collect();
        json!({
            "pendingStack": state.pending_stack,
            "executedComponents": state.executed_components,
            "componentReturnValues": values,
            "unhandledStepFailures": failures,
        })
    }
}

impl TryFrom<Value> for ResumeState {
    type Error = serde_json::Error;

    /// Reads what Node's runner saved, and what this server saved before it wrote the same: the
    /// values without `returnValues` around them, a failed step under `nodeId`, and always a
    /// `reenterNodeId`, which Node never wrote.
    fn try_from(stored: Value) -> Result<Self, Self::Error> {
        let mut stored: Map<String, Value> = serde_json::from_value(stored)?;
        let has_bare_values = stored.contains_key("reenterNodeId");
        let mut part = |key: &str| stored.remove(key).filter(|value| !value.is_null());
        // Without it there is no telling which steps are left to run.
        let pending_stack = serde_json::from_value(part("pendingStack").unwrap_or_default())?;
        let executed_components =
            part("executedComponents").map_or_else(|| Ok(Vec::new()), serde_json::from_value)?;
        let values: Map<String, Value> =
            part("componentReturnValues").map_or_else(|| Ok(Map::new()), serde_json::from_value)?;
        let component_return_values = values
            .into_iter()
            .map(|(step, mut values)| match values.get_mut("returnValues") {
                Some(inner) if !has_bare_values => (step, inner.take().into()),
                _ => (step, values.into()),
            })
            .collect();
        let unhandled_step_failures = part("unhandledStepFailures")
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|failure| {
                let text = |key: &str| failure.get(key)?.as_str().map(str::to_string);
                Some(UnhandledStepFailure {
                    node_id: text("nodeId").or_else(|| text("componentId"))?,
                    title: text("title")?,
                })
            })
            .collect();
        Ok(Self {
            pending_stack,
            executed_components,
            component_return_values,
            unhandled_step_failures,
        })
    }
}

impl ResumeState {
    /// This state as `WorkflowLog.resumeData` holds it, refused when its JSON is longer than
    /// `max_bytes` (`assertResumeDataWithinLimit`).
    pub fn to_bounded_json(&self, max_bytes: usize) -> Result<Value, WorkflowError> {
        let value = Value::from(self.clone());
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
    /// Initial trigger values (for `/workflow/manual/run-again/:workflowLogId`), in the order
    /// they came in.
    pub trigger_values: JsValue,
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
    /// User UUID who granted a raised Run-As setting (`WorkflowLog.runAsGivenByUserId`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_as_given_by_user_id: Option<String>,
    /// Project API key UUID that granted a raised Run-As setting (`WorkflowLog.runAsGivenByApiKeyId`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_as_given_by_api_key_id: Option<String>,
    /// Display name of the API key that granted a raised Run-As setting
    /// (`WorkflowLog.runAsGivenByApiKeyName`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_as_given_by_api_key_name: Option<String>,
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
    /// Trigger input values, in the order they came in.
    #[serde(default)]
    pub data: JsValue,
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
    pub pinned_step_outputs: BTreeMap<String, JsValue>,
    /// Optional resumed execution state (never holds variables/secrets).
    pub resume_state: Option<ResumeState>,
    /// Optional user ID who triggered the run.
    pub started_by_user_id: Option<String>,
    /// Optional Run-As of caller workflow (for non-escalation check on sub-workflows).
    pub caller_run_as: Option<WorkflowRunAs>,
    /// Optional custom wall-clock timeout override in milliseconds.
    pub timeout_ms: Option<u64>,
    /// Whether a step fails on a `{{...}}` reference in its settings that resolves to nothing,
    /// rather than only warning about it (`failOnUnresolvedReferences`): asked by a person
    /// running the workflow, or one step of it, from its Builder or over MCP.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fail_on_unresolved_references: bool,
}

/// Where a queued run has its values as one text, when the queue would not keep them as they are.
const EXACT_VALUES: &str = "exactValues";

impl ExecuteWorkflowRequest {
    /// This request as the queue holds it. Its column (`jsonb`) sorts an object's keys and takes
    /// no null character: values it would change are there a second time, as a text.
    pub(crate) fn to_job(&self) -> Value {
        // Text, flags and JSON values only, so the request always serializes.
        let mut job = serde_json::to_value(self).unwrap_or_default();
        let pinned: JsObject = self.pinned_step_outputs.clone().into_iter().collect();
        let mut values = JsObject::new();
        values.insert("data".to_string(), self.data.clone());
        values.insert("pinnedStepOutputs".to_string(), pinned.into());
        let values = JsValue::from(values);
        let text = js_json::stringify(&values);
        let kept = JsValue::from(&*storable_json(&values.into()));
        if js_json::stringify(&kept) != text {
            job[EXACT_VALUES] = text.into();
        }
        job
    }

    /// Reads a request the queue holds.
    pub(crate) fn from_job(job: &Value) -> Result<Self, serde_json::Error> {
        let mut request = Self::deserialize(job)?;
        request.take_exact_values(job);
        Ok(request)
    }

    /// Takes the values from their text, when `job` has one.
    pub(crate) fn take_exact_values(&mut self, job: &Value) {
        let text = job.get(EXACT_VALUES).and_then(Value::as_str);
        let Some(JsValue::Object(mut values)) = text.and_then(js_json::parse) else {
            return;
        };
        if let Some(data) = values.take("data") {
            self.data = data;
        }
        if let Some(JsValue::Object(pinned)) = values.take("pinnedStepOutputs") {
            self.pinned_step_outputs = pinned.into_iter().collect();
        }
    }
}

#[cfg(test)]
mod job_tests {
    use super::*;

    #[test]
    fn a_queued_run_starts_with_its_values_as_they_came() -> Result<(), Box<dyn std::error::Error>>
    {
        let sent =
            |data: &str, pinned: &str| -> Result<ExecuteWorkflowRequest, serde_json::Error> {
                serde_json::from_str(&format!(
                    r#"{{"workflowId":"w","data":{data},"pinnedStepOutputs":{{"step":{pinned}}}}}"#
                ))
            };
        let told = |request: &ExecuteWorkflowRequest| {
            let pinned = request
                .pinned_step_outputs
                .get("step")
                .map(js_json::stringify);
            (js_json::stringify(&request.data), pinned)
        };
        // What the queue would change is there as a text too.
        let cases = [
            (r#"{"a":1,"b":{"c":[true,null]}}"#, r#"{"x":1.5}"#, false),
            (r#"{"type":"fired","id":"evt_1"}"#, "{}", true),
            (r#"{"a":[{"title":"CPU","host":"db1"}]}"#, "{}", true),
            ("{}", r#"{"b":1,"a":2}"#, true),
            (r#"{"a":"x\u0000y"}"#, "{}", true),
        ];
        for (data, pinned, has_text) in cases {
            let request = sent(data, pinned)?;
            let job = request.to_job();
            assert_eq!(job.get(EXACT_VALUES).is_some(), has_text, "{data} {pinned}");
            assert_eq!(
                told(&ExecuteWorkflowRequest::from_job(&job)?),
                told(&request)
            );
            assert_eq!(told(&request), (data.to_string(), Some(pinned.to_string())));
        }
        Ok(())
    }

    #[test]
    fn a_job_of_the_release_before_is_read() -> Result<(), serde_json::Error> {
        let job = json!({ "workflowId": "w", "data": { "b": 1, "a": "x" } });
        let request = ExecuteWorkflowRequest::from_job(&job)?;
        assert_eq!(request.data, json!({ "a": "x", "b": 1 }));
        assert!(request.pinned_step_outputs.is_empty());
        Ok(())
    }
}

#[cfg(test)]
mod oauth_tests {
    use super::*;
    use chrono::Duration;

    fn oauth(token: Option<&str>, expires_at: Option<DateTime<Utc>>) -> WorkflowVariable {
        WorkflowVariable {
            id: "v1".to_string(),
            project_id: "p1".to_string(),
            workflow_id: Some("w1".to_string()),
            name: "tok".to_string(),
            content: "content".to_string(),
            is_secret: true,
            variable_type: WorkflowVariableType::OAuth2,
            oauth_access_token: token.map(str::to_string),
            oauth_client_secret: None,
            oauth_refresh_token: None,
            oauth_token_expires_at: expires_at,
        }
    }

    #[test]
    fn a_token_will_do_as_is_oauth2_access_token_usable_decides() {
        let now = Utc::now();
        let run_started_at = now - Duration::minutes(5);
        let needs = |variable: &WorkflowVariable, last_refreshed_at: Option<DateTime<Utc>>| {
            variable.needs_oauth_refresh(now, 60, last_refreshed_at, run_started_at)
        };
        let text = WorkflowVariable {
            variable_type: WorkflowVariableType::Text,
            ..oauth(None, None)
        };
        let in_an_hour = Some(now + Duration::hours(1));
        let cases = [
            ("not OAuth 2.0", needs(&text, None), false),
            ("no token", needs(&oauth(None, in_an_hour), None), true),
            (
                "an empty token",
                needs(&oauth(Some(""), in_an_hour), None),
                true,
            ),
            (
                "an hour left",
                needs(&oauth(Some("t"), in_an_hour), None),
                false,
            ),
            (
                "61 s left",
                needs(&oauth(Some("t"), Some(now + Duration::seconds(61))), None),
                false,
            ),
            (
                "60 s left",
                needs(&oauth(Some("t"), Some(now + Duration::seconds(60))), None),
                true,
            ),
            (
                "expired",
                needs(&oauth(Some("t"), Some(now - Duration::seconds(1))), None),
                true,
            ),
            // No expiry: it will do once fetched at or after the run started.
            (
                "no expiry, fetched at no known time",
                needs(&oauth(Some("t"), None), None),
                true,
            ),
            (
                "no expiry, fetched before the run",
                needs(
                    &oauth(Some("t"), None),
                    Some(run_started_at - Duration::milliseconds(1)),
                ),
                true,
            ),
            (
                "no expiry, fetched as the run started",
                needs(&oauth(Some("t"), None), Some(run_started_at)),
                false,
            ),
            (
                "no expiry, fetched during the run",
                needs(&oauth(Some("t"), None), Some(now)),
                false,
            ),
        ];
        let decided: Vec<(&str, bool)> = cases
            .iter()
            .map(|(case, needs, _)| (*case, *needs))
            .collect();
        let expected: Vec<(&str, bool)> = cases
            .iter()
            .map(|(case, _, expected)| (*case, *expected))
            .collect();
        assert_eq!(decided, expected);
    }
}
