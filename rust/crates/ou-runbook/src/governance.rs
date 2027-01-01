//! RunnerJob governance, AI command ceilings, kill switches,
//! `KubectlArgvGuard`, double-redaction secret scrubbing, and runbook input
//! validation (`ou-runbook::governance`).

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::js_json;
use parking_lot::RwLock;
use rand::RngCore;
use regex_automata::meta::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::LazyLock;
use thiserror::Error;
use uuid::Uuid;

use crate::kubectl_policy::{self, js_trim, KubectlCommandTier, KubectlPolicyResult};
use crate::kubectl_write_scope::{self, KubectlWriteScopeInput, KubectlWriteScopeRefusalCode};
use crate::runner_runtime::TRUNCATED_OUTPUT_MARKER;
// The argv guard lives with the kubectl policy in `ou-kubectl-policy`, which
// the host agent builds without the Runner: re-exported here, where the
// Runner's callers have always found it.
pub use ou_kubectl_policy::{KubectlArgvGuard, KUBECTL_DENIED_LONG_FLAGS};

// ============================================================================
// Constants
// ============================================================================

/// Default runner job lease duration in milliseconds (30 seconds).
pub const JOB_LEASE_MS: u64 = 30_000;

/// Hourly ceiling per project for AI remediation commands (non-resource).
pub const MAX_AI_REMEDIATION_PER_HOUR: usize = 30;
/// Hourly ceiling per project for read-only AI investigation kubectl commands.
pub const MAX_AI_INVESTIGATION_KUBECTL_PER_HOUR: usize = 240;
/// Hourly ceiling per project for read-only AI investigation resource commands.
pub const MAX_AI_INVESTIGATION_RESOURCE_COMMAND_PER_HOUR: usize = 240;
/// Hourly ceiling per project for AI remediation resource commands.
pub const MAX_AI_REMEDIATION_RESOURCE_COMMAND_PER_HOUR: usize = 30;
/// Hourly ceiling per project for dry-run resource commands.
pub const MAX_AI_DRY_RUN_RESOURCE_COMMAND_PER_HOUR: usize = 60;

/// Maximum runbook inputs JSON body size in bytes (64 KiB).
pub const RUNBOOK_INPUTS_MAX_BYTES: usize = 64 * 1024;
/// Maximum JSON nesting depth for runbook inputs.
pub const RUNBOOK_INPUTS_MAX_DEPTH: usize = 32;
/// Maximum number of `ONEUPTIME_INPUT_*` variables exported to a Bash step.
pub const RUNBOOK_INPUT_MAX_VARIABLES: usize = 100;
/// Maximum top-level key length turned into an environment variable name.
pub const RUNBOOK_INPUT_MAX_NAME_LENGTH: usize = 100;
/// Prefix for top-level runbook input environment variables.
pub const RUNBOOK_INPUT_VARIABLE_PREFIX: &str = "ONEUPTIME_INPUT_";
/// Environment variable holding the whole inputs JSON object.
pub const RUNBOOK_INPUTS_VARIABLE: &str = "ONEUPTIME_INPUTS";
/// Environment variable holding the trigger description.
pub const RUNBOOK_TRIGGER_VARIABLE: &str = "ONEUPTIME_TRIGGER";

/// Expected byte length of a CSPRNG runbook webhook secret key.
pub const RUNBOOK_WEBHOOK_SECRET_KEY_BYTES: usize = 32;
/// Expected base64url character length of a runbook webhook secret key.
pub const RUNBOOK_WEBHOOK_SECRET_KEY_LENGTH: usize = 43;

/// Canonical message when AI commands are disabled via kill switch.
pub const AI_COMMANDS_DISABLED_MESSAGE: &str =
    "OneUptime AI commands are disabled for this project or installation, so this command was not run.";

// ============================================================================
// Core Job & Step Types
// ============================================================================

/// Lifecycle state of a `RunnerJob`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RunnerJobStatus {
    /// Queued and eligible to be claimed by a Runner or AI agent.
    Pending,
    /// Atomically claimed with an active lease, awaiting execution start.
    Claimed,
    /// Actively executing on a Runner or AI agent.
    Running,
    /// Finished successfully (Node wire value: `"Succeeded"`).
    #[serde(rename = "Succeeded", alias = "Completed")]
    Completed,
    /// Finished with an error or refusal.
    Failed,
    /// Cancelled by an operator or kill switch.
    Cancelled,
    /// Claim timeout or lease expiry elapsed without completion.
    TimedOut,
}

impl RunnerJobStatus {
    /// Canonical PostgreSQL / Dashboard wire string matching Node's `RunnerJobStatus.ts`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Claimed => "Claimed",
            Self::Running => "Running",
            Self::Completed => "Succeeded",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
            Self::TimedOut => "TimedOut",
        }
    }

    /// Parses a PostgreSQL / wire status string, accepting both Node's `"Succeeded"`
    /// and legacy Rust `"Completed"`.
    pub fn from_wire_str(raw: &str) -> Option<Self> {
        match raw {
            "Pending" => Some(Self::Pending),
            "Claimed" => Some(Self::Claimed),
            "Running" => Some(Self::Running),
            "Succeeded" | "Completed" => Some(Self::Completed),
            "Failed" => Some(Self::Failed),
            "Cancelled" => Some(Self::Cancelled),
            "TimedOut" => Some(Self::TimedOut),
            _ => None,
        }
    }

    /// Returns `true` if no further state transitions are permitted.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut
        )
    }
}

/// Origin of a `RunnerJob`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RunnerJobOrigin {
    /// Enqueued by a runbook step.
    Runbook,
    /// Enqueued by autonomous or approved AI remediation.
    AiRemediation,
    /// Enqueued by read-only AI investigation.
    AiInvestigation,
}

impl RunnerJobOrigin {
    /// Returns `true` for AI-composed command origins.
    pub fn is_ai_origin(self) -> bool {
        matches!(self, Self::AiRemediation | Self::AiInvestigation)
    }
}

/// Supported Runbook & Runner step types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RunbookStepType {
    /// Operator manual approval / checklist step (worker-side).
    Manual,
    /// Outbound SSRF-guarded HTTP request (worker-side).
    HttpRequest,
    /// Agentic AI step (worker-side).
    #[serde(rename = "AI")]
    Ai,
    /// Sandboxed JavaScript step (runner-side, allowed on Global Runners).
    JavaScript,
    /// Bash script step (runner-side, Project Runners only).
    Bash,
    /// Remote SSH command/script step (runner-side, Project Runners only).
    #[serde(rename = "SSH")]
    Ssh,
    /// Kubernetes manifest/action step (runner-side, Project Runners only).
    Kubernetes,
    /// Kubectl argv or script step (runner-side or Kubernetes AI agent).
    Kubectl,
    /// Private-VPC External MCP Server proxy call (Project Runners only).
    McpProxy,
    /// Infrastructure resource AI command (Resource AI agent only).
    ResourceCommand,
}

impl RunbookStepType {
    /// The type's name, as steps and jobs are stored with it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Manual => "Manual",
            Self::HttpRequest => "HttpRequest",
            Self::Ai => "AI",
            Self::JavaScript => "JavaScript",
            Self::Bash => "Bash",
            Self::Ssh => "SSH",
            Self::Kubernetes => "Kubernetes",
            Self::Kubectl => "Kubectl",
            Self::McpProxy => "McpProxy",
            Self::ResourceCommand => "ResourceCommand",
        }
    }

    /// Whether a person gives a runbook's step this type. The other three are of the commands
    /// OneUptime AI sends itself, under its own rules, and no runbook runs them.
    pub fn is_authored(self) -> bool {
        match self {
            Self::Manual
            | Self::HttpRequest
            | Self::Ai
            | Self::JavaScript
            | Self::Bash
            | Self::Ssh
            | Self::Kubernetes => true,
            Self::Kubectl | Self::McpProxy | Self::ResourceCommand => false,
        }
    }

    /// Returns `true` when executed by a Runner via `RunnerJob`.
    pub fn is_runner_side(self) -> bool {
        matches!(
            self,
            Self::JavaScript
                | Self::Bash
                | Self::Ssh
                | Self::Kubernetes
                | Self::Kubectl
                | Self::McpProxy
        )
    }

    /// Returns `true` when a shared Global Runner is permitted to execute this step type.
    pub fn is_global_runner_allowed(self) -> bool {
        matches!(self, Self::JavaScript)
    }
}

/// Durable `RunnerJob` record.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerJob {
    /// Unique job identifier.
    pub job_id: Uuid,
    /// Owning project ID.
    pub project_id: Uuid,
    /// Parent runbook execution ID (`None` for standalone AI commands).
    pub runbook_execution_id: Option<Uuid>,
    /// Target Runner ID (`None` for global runner lane or dedicated AI agents).
    pub runner_id: Option<Uuid>,
    /// Target Kubernetes AI agent ID when dispatched to `/kubernetes-ai-agent-ingest`.
    pub kubernetes_ai_agent_id: Option<Uuid>,
    /// Target Resource AI agent ID when dispatched to `/resource-ai-agent-ingest`.
    pub resource_ai_agent_id: Option<Uuid>,
    /// Target cluster identifier for in-cluster `Kubectl` jobs.
    pub cluster_identifier: Option<String>,
    /// Target resource identifier for `ResourceCommand` jobs.
    pub resource_identifier: Option<String>,
    /// Origin of this job.
    pub origin: RunnerJobOrigin,
    /// Step identifier within the runbook or AI plan.
    pub step_id: String,
    /// Step type.
    pub step_type: RunbookStepType,
    /// Lifecycle status.
    pub status: RunnerJobStatus,
    /// Script body (for `Bash`, `JavaScript`, or kubectl script steps).
    pub script: String,
    /// Structured step payload (argv, SSH command, MCP request, etc.).
    pub payload: Value,
    /// Runbook inputs handed as data (`ONEUPTIME_INPUT_*` / `args.inputs`).
    pub inputs: Value,
    /// Trigger label handed as `ONEUPTIME_TRIGGER` / `args.trigger`.
    pub trigger: Option<String>,
    /// Execution timeout in milliseconds.
    pub timeout_in_ms: u64,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Claim timestamp.
    pub claimed_at: Option<DateTime<Utc>>,
    /// Lease expiration timestamp (`claimed_at + JOB_LEASE_MS`, renewed on heartbeat).
    pub lease_expires_at: Option<DateTime<Utc>>,
    /// Ephemeral secret values resolved at claim time (never persisted back unredacted;
    /// kept in memory only so server-side result submission can double-redact).
    #[serde(skip)]
    pub resolved_secret_values: Vec<String>,
    /// Execution result once terminal.
    pub result: Option<RunnerJobResult>,
}

/// Ephemeral resolved secret values are never printed in `{:?}` output.
impl fmt::Debug for RunnerJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunnerJob")
            .field("job_id", &self.job_id)
            .field("project_id", &self.project_id)
            .field("runbook_execution_id", &self.runbook_execution_id)
            .field("runner_id", &self.runner_id)
            .field("kubernetes_ai_agent_id", &self.kubernetes_ai_agent_id)
            .field("resource_ai_agent_id", &self.resource_ai_agent_id)
            .field("cluster_identifier", &self.cluster_identifier)
            .field("resource_identifier", &self.resource_identifier)
            .field("origin", &self.origin)
            .field("step_id", &self.step_id)
            .field("step_type", &self.step_type)
            .field("status", &self.status)
            .field("trigger", &self.trigger)
            .field("timeout_in_ms", &self.timeout_in_ms)
            .field("created_at", &self.created_at)
            .field("claimed_at", &self.claimed_at)
            .field("lease_expires_at", &self.lease_expires_at)
            .field("resolved_secret_count", &self.resolved_secret_values.len())
            .field("has_result", &self.result.is_some())
            .finish_non_exhaustive()
    }
}

/// Terminal outcome submitted by a Runner or AI agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerJobResult {
    /// Whether the step succeeded.
    pub success: bool,
    /// Redacted output text.
    pub output: String,
    /// Optional validated structured JSON output returned by an AI step (`structuredOutput`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_output: Option<Value>,
    /// Optional process exit code.
    pub exit_code: Option<i32>,
    /// Optional redacted error message.
    pub error_message: Option<String>,
}

/// Governance errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum GovernanceError {
    /// Illegal `RunnerJob` status transition.
    #[error("illegal RunnerJob transition from {from:?} to {to:?}")]
    IllegalTransition {
        /// Current status.
        from: RunnerJobStatus,
        /// Attempted next status.
        to: RunnerJobStatus,
    },
    /// AI command kill switch is active.
    #[error("{0}")]
    KillSwitchActive(String),
    /// Per-project hourly AI quota exceeded.
    #[error("hourly AI command ceiling reached for {kind:?} ({limit}/hr)")]
    HourlyQuotaExceeded {
        /// Quota bucket.
        kind: AiCommandQuotaKind,
        /// Limit per hour.
        limit: usize,
    },
    /// The Runner refused a kubectl argv, in Node's words.
    #[error("{0}")]
    KubectlRefused(String),
    /// Input JSON validation failed.
    #[error("invalid runbook inputs: {0:?}")]
    InvalidInputs(RunbookInputsRefusal),
}

// ============================================================================
// AI Command Kill Switch & Per-Project Hourly Ceilings
// ============================================================================

/// Controls whether AI-composed commands are permitted globally and per project.
#[derive(Debug, Default)]
pub struct AiCommandKillSwitch {
    global_disabled: RwLock<bool>,
    project_ai_enabled: RwLock<HashMap<Uuid, bool>>,
}

impl AiCommandKillSwitch {
    /// Creates an enabled kill switch (all projects enabled unless explicitly disabled).
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the installation-wide emergency kill switch.
    #[cfg(any(test, feature = "testkit"))]
    pub fn set_global_disabled(&self, disabled: bool) {
        *self.global_disabled.write() = disabled;
    }

    /// Sets `Project.enableAi` for a specific project.
    #[cfg(any(test, feature = "testkit"))]
    pub fn set_project_ai_enabled(&self, project_id: Uuid, enabled: bool) {
        self.project_ai_enabled.write().insert(project_id, enabled);
    }

    /// Checks whether an AI-origin job may enqueue, claim, or continue running.
    pub fn check_allowed(
        &self,
        project_id: Uuid,
        origin: RunnerJobOrigin,
    ) -> Result<(), GovernanceError> {
        if !origin.is_ai_origin() {
            return Ok(());
        }
        if *self.global_disabled.read() {
            return Err(GovernanceError::KillSwitchActive(
                AI_COMMANDS_DISABLED_MESSAGE.to_string(),
            ));
        }
        if let Some(enabled) = self.project_ai_enabled.read().get(&project_id).copied() {
            if !enabled {
                return Err(GovernanceError::KillSwitchActive(
                    AI_COMMANDS_DISABLED_MESSAGE.to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// Distinct hourly AI command quota buckets matching `RunnerJobService`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AiCommandQuotaKind {
    /// Non-resource AI remediation commands (30/hr).
    AiRemediation,
    /// Read-only AI investigation kubectl commands (240/hr).
    AiInvestigationKubectl,
    /// Read-only AI investigation resource commands (240/hr).
    AiInvestigationResourceCommand,
    /// AI remediation resource commands (30/hr).
    AiRemediationResourceCommand,
    /// Dry-run resource commands before operator approval (60/hr).
    DryRunResourceCommand,
}

impl AiCommandQuotaKind {
    /// Maximum allowed jobs per project per rolling hour for this bucket.
    pub fn hourly_limit(self) -> usize {
        match self {
            Self::AiRemediation => MAX_AI_REMEDIATION_PER_HOUR,
            Self::AiInvestigationKubectl => MAX_AI_INVESTIGATION_KUBECTL_PER_HOUR,
            Self::AiInvestigationResourceCommand => MAX_AI_INVESTIGATION_RESOURCE_COMMAND_PER_HOUR,
            Self::AiRemediationResourceCommand => MAX_AI_REMEDIATION_RESOURCE_COMMAND_PER_HOUR,
            Self::DryRunResourceCommand => MAX_AI_DRY_RUN_RESOURCE_COMMAND_PER_HOUR,
        }
    }
}

type QuotaWindowMap = HashMap<(Uuid, AiCommandQuotaKind), VecDeque<DateTime<Utc>>>;

/// Rolling 1-hour per-project quota tracker for AI-origin commands.
#[derive(Debug, Default)]
pub struct HourlyAiQuotaTracker {
    windows: RwLock<QuotaWindowMap>,
}

impl HourlyAiQuotaTracker {
    /// Creates an empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Attempts to reserve one slot in the rolling 1-hour window for `(project_id, kind)`.
    pub fn try_consume(
        &self,
        project_id: Uuid,
        kind: AiCommandQuotaKind,
        now: DateTime<Utc>,
    ) -> Result<usize, GovernanceError> {
        let cutoff = now - ChronoDuration::hours(1);
        let limit = kind.hourly_limit();
        let mut guard = self.windows.write();
        let queue = guard.entry((project_id, kind)).or_default();
        while let Some(front) = queue.front() {
            if *front <= cutoff {
                queue.pop_front();
            } else {
                break;
            }
        }
        if queue.len() >= limit {
            return Err(GovernanceError::HourlyQuotaExceeded { kind, limit });
        }
        queue.push_back(now);
        Ok(limit - queue.len())
    }
}

// ============================================================================
// KubectlArgvGuard & KubectlPosture
// ============================================================================

/// Runner host posture governing kubectl execution (Node's
/// `KubernetesPosture` and `KubernetesAgentMode`, from `Runner/Config.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubectlPosture {
    /// `ONEUPTIME_KUBECTL_ALLOW_WRITES`: whether AI-composed writes may run.
    pub allow_writes: bool,
    /// `ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS`: whether AI-composed node
    /// operations may run.
    pub allow_node_operations: bool,
    /// `ONEUPTIME_KUBECTL_WRITE_NAMESPACES`: when non-empty, the only
    /// namespaces a write may change.
    pub write_namespaces: Vec<String>,
    /// The namespace the Runner's pod runs in, which a write never changes.
    pub runner_pod_namespace: Option<String>,
    /// The two switches as set, for the refusal's words.
    #[serde(default)]
    pub allow_writes_setting: Option<String>,
    #[serde(default)]
    pub allow_node_operations_setting: Option<String>,
    /// Whether this is the Kubernetes agent's in-cluster Runner.
    #[serde(default)]
    pub kubernetes_agent_mode: bool,
}

const KUBECTL_ALLOW_WRITES_ENV: &str = "ONEUPTIME_KUBECTL_ALLOW_WRITES";
const KUBECTL_ALLOW_NODE_OPERATIONS_ENV: &str = "ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS";

/// How a switch is set, for a refusal: `NAME="value"`, or that it is not.
fn describe_switch_setting(name: &str, setting: Option<&str>) -> String {
    match setting.filter(|value| !js_trim(value).is_empty()) {
        Some(value) => format!("{name}=\"{value}\""),
        None => format!("{name} is not set"),
    }
}

/// Node's `KubectlExecutor.describeWritesRefused`.
fn describe_writes_refused(posture: &KubectlPosture) -> String {
    let current = describe_switch_setting(
        KUBECTL_ALLOW_WRITES_ENV,
        posture.allow_writes_setting.as_deref(),
    );
    if posture.kubernetes_agent_mode {
        return format!("Refused by the Runner: this Runner was installed read-only ({current}; only \"true\" allows writes). Upgrade the Kubernetes agent chart — the Kubernetes AI agent replaces this Runner — with --set aiAgent.remediation.enabled=true to allow OneUptime AI to change this cluster.");
    }
    format!("Refused by the Runner: this Runner host does not allow AI-composed kubectl writes ({current}; when it is set, only \"true\" allows them). Set {KUBECTL_ALLOW_WRITES_ENV}=true in this Runner's environment (or remove it) and restart it to let OneUptime AI change clusters through it; the Kubernetes credential's RBAC still bounds what it can do.")
}

/// Node's `KubectlExecutor.describeNodeOperationsRefused`.
fn describe_node_operations_refused(
    posture: &KubectlPosture,
    display_command: &str,
    uncertainty: Option<&str>,
) -> String {
    let current = describe_switch_setting(
        KUBECTL_ALLOW_NODE_OPERATIONS_ENV,
        posture.allow_node_operations_setting.as_deref(),
    );
    let what = match uncertainty {
        None => format!("\"{display_command}\" is a node operation (cordon, uncordon, drain, taint, or a change to a Node object)"),
        Some(uncertainty) => format!("this Runner cannot tell for certain whether \"{display_command}\" changes a node ({uncertainty})"),
    };
    if posture.kubernetes_agent_mode {
        return format!("Refused by the Runner: {what}, and this Runner was installed without node operations ({current}; only \"true\" allows them). Upgrade the Kubernetes agent chart — the Kubernetes AI agent replaces this Runner — with --set aiAgent.remediation.nodeOperations=true to let OneUptime AI change nodes; other fixes are unaffected.");
    }
    format!("Refused by the Runner: {what}, and this Runner host does not allow AI-composed node operations ({current}; when it is set, only \"true\" allows them). Set {KUBECTL_ALLOW_NODE_OPERATIONS_ENV}=true in this Runner's environment (or remove it) and restart it to let OneUptime AI change nodes through it; the Kubernetes credential's RBAC still bounds what it can do.")
}

/// The Runner's checks before it runs a kubectl argv, in the order and
/// words of Node's `KubectlExecutor.execute`: its own argv guard, the
/// kubectl policy (a Denied command never runs), an investigation's
/// read-only rule, the host's write switch, and the write scope (the
/// namespaces it may change, its own namespace, its node switch). On
/// success, the policy's reading of the command. `uses_credential`: the
/// command reaches its cluster through the job's credential, whose
/// kubeconfig names no namespace, so a write without `-n` lands in
/// "default"; otherwise it runs with the pod's own ServiceAccount, in the
/// pod's own namespace.
pub fn evaluate_kubectl_argv(
    args: &[String],
    origin: RunnerJobOrigin,
    posture: &KubectlPosture,
    uses_credential: bool,
) -> Result<KubectlPolicyResult, GovernanceError> {
    let refuse = |message: String| Err(GovernanceError::KubectlRefused(message));
    if let Some(reason) = KubectlArgvGuard::get_refusal_reason(args) {
        return refuse(format!("Refused by the Runner: {reason}."));
    }
    let policy = kubectl_policy::evaluate_args(args);
    if policy.tier == KubectlCommandTier::Denied {
        return refuse(format!(
            "Refused by the Runner's kubectl policy: {}.",
            policy.reason
        ));
    }
    if origin == RunnerJobOrigin::AiInvestigation && policy.tier != KubectlCommandTier::Read {
        return refuse(format!(
            "Refused by the Runner: an investigation may only run read-only kubectl, and \"{}\" is {}.",
            policy.display_command,
            policy.tier.as_str()
        ));
    }
    if policy.tier != KubectlCommandTier::Read && !posture.allow_writes {
        return refuse(describe_writes_refused(posture));
    }
    let scope = kubectl_write_scope::get_refusal(&KubectlWriteScopeInput {
        command: &policy,
        write_namespaces: &posture.write_namespaces,
        pod_namespace: posture.runner_pod_namespace.as_deref(),
        allow_node_operations: posture.allow_node_operations,
        uses_credential,
    });
    match scope {
        Some(refusal) if refusal.code == KubectlWriteScopeRefusalCode::NodeOperations => {
            refuse(describe_node_operations_refused(
                posture,
                &policy.display_command,
                refusal.uncertainty.as_deref(),
            ))
        }
        Some(refusal) => refuse(format!("Refused by the Runner: {}", refusal.reason)),
        None => Ok(policy),
    }
}

// ============================================================================
// Double-Redaction Secret Scrubber
// ============================================================================

/// Node's `MIN_SECRET_VALUE_LENGTH` (SecretRedactor.ts), in UTF-16 units as
/// JavaScript counts: a shorter registered or environment value would
/// shred unrelated output.
const MIN_ENV_SECRET_LEN: usize = 8;

const NON_SECRET_ENV_NAMES: &[&str] = &[
    "PATH", "HOME", "PWD", "OLDPWD", "SHELL", "SHLVL", "TERM", "LANG", "LC_ALL", "HOSTNAME",
    "USER", "LOGNAME", "TMPDIR", "NODE_ENV", "CI", "_",
];

/// JavaScript's `\s`, as the body of a regex class.
const JS_WHITESPACE_CLASS: &str =
    r"\t\n\x0B\x0C\r \xA0\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// Node's `TOKEN_PATTERNS`, with JavaScript's ASCII-only `\b`.
const TOKEN_PATTERNS: &[&str] = &[
    // GitHub: ghp_ (PAT), gho_ (OAuth), ghu_/ghs_ (app user/server), ghr_ (refresh).
    r"(?-u:\b)gh[pousr]_[A-Za-z0-9]{16,}(?-u:\b)",
    // GitHub fine-grained PATs.
    r"(?-u:\b)github_pat_[A-Za-z0-9_]{20,}(?-u:\b)",
    // Slack.
    r"(?-u:\b)xox[abposr]-[A-Za-z0-9-]{10,}(?-u:\b)",
    // AWS access key ids.
    r"(?-u:\b)(?:AKIA|ASIA)[A-Z0-9]{16}(?-u:\b)",
    // Private key blocks.
    r"-----BEGIN (?:RSA |EC |DSA |OPENSSH |PGP )?PRIVATE KEY-----",
];

/// `TOKEN_PATTERNS`, compiled once (each has a test that it hides what it names).
static COMPILED_TOKEN_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    TOKEN_PATTERNS
        .iter()
        .filter_map(|pattern| Regex::new(pattern).ok())
        .collect()
});

/// Node's `URL_CREDENTIAL_PATTERN` without its lookahead, which
/// `redact_url_credential` applies: `://user:password@`, the user holding
/// no ':' and the password running to the first '@'.
static URL_CREDENTIAL_PATTERN: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    Regex::new(&format!(
        "://[^/{JS_WHITESPACE_CLASS}:@]+:[^@{JS_WHITESPACE_CLASS}/]+@"
    ))
    .into_iter()
    .collect()
});

/// Node's `isStructurallyNotSecret`: a path (POSIX or Windows), a URL
/// without userinfo, a number or a boolean is never a credential, and
/// replacing one everywhere would shred the output it is found in.
fn is_structurally_not_secret(value: &str) -> bool {
    let bytes = value.as_bytes();
    let path_shaped = value.starts_with(['/', '~'])
        || value.starts_with("./")
        || value.starts_with("../")
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/'));
    let url_shaped = value.find("://").is_some_and(|end| {
        value[..end].starts_with(|c: char| c.is_ascii_alphabetic())
            && value[..end]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
    }) && !value.contains('@');
    path_shaped
        || url_shaped
        || value.eq_ignore_ascii_case("true")
        || value.eq_ignore_ascii_case("false")
        || (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
}

/// A value's length as JavaScript counts it.
fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

/// The environment's values that may be credentials, each labelled with its
/// variable's name (Node's filter in `SecretRedactor.redact`).
fn environment_secrets(env: &BTreeMap<String, String>) -> Vec<(String, String)> {
    env.iter()
        .filter(|(name, value)| {
            utf16_len(value) >= MIN_ENV_SECRET_LEN
                && !NON_SECRET_ENV_NAMES.contains(&name.as_str())
                && !is_structurally_not_secret(value)
        })
        .map(|(name, value)| (value.clone(), name.clone()))
        .collect()
}

/// This process's environment, read as Node reads `process.env`: a name or
/// value that is not UTF-8 is decoded lossily.
fn process_environment() -> BTreeMap<String, String> {
    std::env::vars_os()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

/// Scrubs all explicit `secret_values`, `runner_key`, optional environment secrets,
/// URL userinfo credentials, and well-known secret token patterns from `text`:
/// the code-fix redactor (Node's SecretRedactor) without a registry.
///
/// A runbook step's output is not redacted with this but with
/// `redact_secret_values` and `redact_runner_own_credentials`, as in Node.
pub fn redact_secrets(text: &str, secret_values: &[String], runner_key: Option<&str>) -> String {
    redact_secrets_with_env(text, secret_values, runner_key, None)
}

/// Full secret scrubber supporting labeled environment variables as well.
pub fn redact_secrets_with_env(
    text: &str,
    secret_values: &[String],
    runner_key: Option<&str>,
    env: Option<&BTreeMap<String, String>>,
) -> String {
    let mut entries = labelled_secrets(runner_key, secret_values);
    if let Some(env_map) = env {
        entries.extend(environment_secrets(env_map));
    }
    redact_labelled(text, entries)
}

/// The Runner's key and a call's own secret values, labelled.
///
/// Node's SecretRedactor knows the Runner's key only as the environment's
/// ONEUPTIME_RUNNER_KEY; a key issued at registration (kubernetes-agent
/// mode) is in no environment, so it is named here whatever its length.
fn labelled_secrets(runner_key: Option<&str>, secret_values: &[String]) -> Vec<(String, String)> {
    runner_key
        .into_iter()
        .map(|key| (key.to_string(), "runner-key".to_string()))
        .chain(
            secret_values
                .iter()
                .map(|value| (value.clone(), "secret".to_string())),
        )
        .filter(|(value, _)| !value.is_empty())
        .collect()
}

/// Node's `SecretRedactor.redact`: every value replaced by its label, longest
/// first (so a secret holding another leaves no fragment behind), then the
/// URL-credential pass, then the token patterns. The patterns come last so a
/// known value is named in the output rather than reduced to `[redacted]`.
fn redact_labelled(text: &str, mut entries: Vec<(String, String)>) -> String {
    entries.sort_by_key(|(value, _)| std::cmp::Reverse(utf16_len(value)));
    let mut out = text.to_string();
    for (value, label) in &entries {
        out = out.replace(value.as_str(), &format!("[redacted:{label}]"));
    }
    for pattern in URL_CREDENTIAL_PATTERN.iter() {
        out = replace_matches(&out, pattern, redact_url_credential);
    }
    for pattern in COMPILED_TOKEN_PATTERNS.iter() {
        out = replace_matches(&out, pattern, |_| "[redacted]".to_string());
    }
    out
}

/// `text` with every match of `pattern` replaced by what `replacement` makes of it.
fn replace_matches(text: &str, pattern: &Regex, replacement: impl Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for found in pattern.find_iter(text) {
        out.push_str(&text[last..found.start()]);
        out.push_str(&replacement(&text[found.range()]));
        last = found.end();
    }
    out.push_str(&text[last..]);
    out
}

/// `://user:password@` with the password replaced, unless it is already a
/// `[redacted...]` marker (Node's lookahead): a label says which credential
/// it was, and the anonymous marker would throw that away.
fn redact_url_credential(found: &str) -> String {
    // The user holds no ':', so the first one after "://" ends it.
    let (prefix, password) = found.split_at(found[3..].find(':').map_or(3, |at| at + 4));
    if password.starts_with("[redacted") {
        found.to_string()
    } else {
        format!("{prefix}[redacted]@")
    }
}

/// Stateful per-run secret redactor for Runners and `InHouseCodeAgent`.
#[derive(Default)]
pub struct SecretRedactor {
    /// Registered values and their labels, in the order first registered.
    registered: RwLock<Vec<(String, String)>>,
    runner_key: RwLock<Option<String>>,
}

/// What it redacts is secret: only how many values it holds is printed.
impl fmt::Debug for SecretRedactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretRedactor")
            .field("registered", &self.registered.read().len())
            .finish_non_exhaustive()
    }
}

impl SecretRedactor {
    /// Creates an empty secret redactor.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the Runner's own key so it is always redacted.
    pub fn set_runner_key(&self, key: Option<String>) {
        *self.runner_key.write() = key;
    }

    /// Registers a secret value (e.g., repository access token) under `label`.
    /// A value shorter than eight UTF-16 units is ignored, as in Node; one
    /// registered again keeps its place and takes the new label.
    pub fn register(&self, value: &str, label: &str) {
        if utf16_len(value) < MIN_ENV_SECRET_LEN {
            return;
        }
        let mut registered = self.registered.write();
        match registered.iter_mut().find(|(known, _)| known == value) {
            Some(entry) => entry.1 = label.to_string(),
            None => registered.push((value.to_string(), label.to_string())),
        }
    }

    /// Clears all run-scoped registered secrets.
    #[cfg(any(test, feature = "testkit"))]
    pub fn clear_registered(&self) {
        self.registered.write().clear();
    }

    /// Redacts registered secrets, runner key, explicit values, the values of
    /// this process's environment that may be credentials (Node's
    /// `SecretRedactor.redact` reads `process.env` the same way), and
    /// patterns from `text`.
    pub fn redact(&self, text: &str, extra_secrets: &[String]) -> String {
        let mut entries = self.registered.read().clone();
        entries.extend(labelled_secrets(
            self.runner_key.read().as_deref(),
            extra_secrets,
        ));
        entries.extend(environment_secrets(&process_environment()));
        redact_labelled(text, entries)
    }
}

// ============================================================================
// Secret Runbook Variables in a Step's Output (Node's SecretOutputRedaction)
// ============================================================================

/// Node's `REDACTED_SECRET_TEXT`: what a secret runbook variable, or one of
/// the Runner's own credentials, becomes in a step's output.
pub const REDACTED_SECRET_TEXT: &str = "[REDACTED]";

/// Node's `MIN_REDACTED_SECRET_LENGTH`: a whole value shorter than this is
/// not looked for (every output holds two or three characters somewhere).
const MIN_REDACTED_SECRET_LENGTH: usize = 4;

/// Node's `MIN_REDACTED_SECRET_PIECE_LENGTH`: a piece of a value of several
/// lines shorter than this is not looked for.
const MIN_REDACTED_SECRET_PIECE_LENGTH: usize = 24;

/// Node's `MIN_REDACTED_RUNNER_CREDENTIAL_LENGTH` (RunnerCredentialRedaction.ts).
const MIN_REDACTED_RUNNER_CREDENTIAL_LENGTH: usize = 8;

/// Node's `isWhiteSpace` (SecretOutputRedaction.ts).
fn is_secret_piece_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}')
}

/// Node's `isOneWord`.
fn is_one_word(text: &str) -> bool {
    !text.is_empty() && !text.contains(is_secret_piece_whitespace)
}

/// Node's `isAddress`: an address names a server, it is not a secret.
fn is_address(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// Node's `withoutQuotes`.
fn without_quotes(text: &str) -> &str {
    ['"', '\'']
        .into_iter()
        .find_map(|quote| text.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(text)
}

/// Node's `getAssignedWord`: the word after a line's first ':' or '='
/// ("token: eyJ...", "PASSWORD=..."), or "" when it has neither.
fn assigned_word(line: &str) -> &str {
    line.find([':', '='])
        .map_or("", |at| without_quotes(js_trim(&line[at + 1..])))
}

/// `text` as it stands in a string of JSON.
fn as_in_json(text: &str) -> String {
    let mut string = String::with_capacity(text.len() + 2);
    js_json::write_string(&mut string, text);
    string.pop();
    string.split_off(1)
}

/// Adds `piece` when it is one non-address word of at least
/// `MIN_REDACTED_SECRET_PIECE_LENGTH` UTF-16 units.
fn add_secret_piece_candidate(piece: &str, add: &mut impl FnMut(&str)) {
    if utf16_len(piece) >= MIN_REDACTED_SECRET_PIECE_LENGTH
        && is_one_word(piece)
        && !is_address(piece)
    {
        add(piece);
    }
}

/// Adds every long one-word line and every long word after `:` or `=` in `text`.
fn add_secret_line_pieces(text: &str, add: &mut impl FnMut(&str)) {
    for raw_line in text.split('\n') {
        let line = js_trim(raw_line);
        if is_address(line) {
            continue;
        }
        add_secret_piece_candidate(line, add);
        add_secret_piece_candidate(assigned_word(line), add);
    }
}

/// Walks a parsed JSON secret and adds each string leaf: line by line (and whole
/// when at least `MIN_REDACTED_SECRET_PIECE_LENGTH` UTF-16 units) when it holds
/// line breaks, or as a single-word / assigned-word candidate otherwise.
fn add_json_string_pieces(value: &Value, depth: usize, add: &mut impl FnMut(&str)) {
    const MAX_JSON_DEPTH: usize = 32;
    if depth > MAX_JSON_DEPTH {
        return;
    }
    match value {
        Value::String(text) => {
            let trimmed = js_trim(text);
            if is_address(trimmed) {
                return;
            }
            if trimmed.contains('\n') {
                if utf16_len(trimmed) >= MIN_REDACTED_SECRET_PIECE_LENGTH {
                    add(trimmed);
                }
                add_secret_line_pieces(trimmed, add);
            } else {
                add_secret_piece_candidate(trimmed, add);
                add_secret_piece_candidate(assigned_word(trimmed), add);
            }
        }
        Value::Array(items) => {
            for item in items {
                add_json_string_pieces(item, depth + 1, add);
            }
        }
        Value::Object(map) => {
            for entry in map.values() {
                add_json_string_pieces(entry, depth + 1, add);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// Node's `getSecretPieces`, added to `pieces` unless already there: the
/// whole value, for a value of several lines (a private key, a kubeconfig)
/// each line that is one long word and each long word after a "name:" or
/// "name=", and for a JSON secret (single-line kubeconfig, service account
/// key file) each string leaf treated the same way, addresses aside. Each as
/// it is, and as JSON writes it: in a string, and in one that holds JSON
/// itself.
fn add_secret_pieces(value: &str, pieces: &mut Vec<String>) {
    let mut add = |piece: &str| {
        let in_json = as_in_json(piece);
        for form in [as_in_json(&in_json), in_json, piece.to_string()] {
            if !pieces.contains(&form) {
                pieces.push(form);
            }
        }
    };
    let whole = js_trim(value);
    if utf16_len(whole) >= MIN_REDACTED_SECRET_LENGTH {
        add(whole);
    }
    if whole.starts_with('{') || whole.starts_with('[') {
        if let Ok(parsed) = serde_json::from_str::<Value>(whole) {
            add_json_string_pieces(&parsed, 0, &mut add);
        } else if whole.contains('\n') {
            add_secret_line_pieces(whole, &mut add);
        }
    } else if whole.contains('\n') {
        add_secret_line_pieces(whole, &mut add);
    }
}

/// Node's `redactSecretValues`: `text` with every piece of every secret in
/// `secret_values` replaced by `[REDACTED]`, longest first, so one secret
/// holding another is never left half shown. Where `text` says that it was
/// cut, the beginning of a piece that the cut went through goes too, which
/// Node left there.
pub fn redact_secret_values(text: &str, secret_values: &[String]) -> String {
    let mut pieces = Vec::new();
    for value in secret_values {
        add_secret_pieces(value, &mut pieces);
    }
    pieces.sort_by_key(|piece| std::cmp::Reverse(utf16_len(piece)));
    // As far as the note is the same for every step: a kubectl step's goes on.
    let cut_here = TRUNCATED_OUTPUT_MARKER.trim_end_matches(']');
    let mut parts: Vec<String> = text.split(cut_here).map(str::to_string).collect();
    let cuts = parts.len() - 1;
    for (at, part) in parts.iter_mut().enumerate() {
        for piece in &pieces {
            *part = part.replace(piece.as_str(), REDACTED_SECRET_TEXT);
            if at < cuts {
                // A character that the cut went through is read as U+FFFD.
                let kept = part.strip_suffix('\u{FFFD}').unwrap_or(part);
                let begun = begun_at_the_end(kept.as_bytes(), piece.as_bytes());
                if begun > 0 {
                    part.truncate(kept.len() - begun);
                }
            }
        }
    }
    parts.join(cut_here)
}

/// How many bytes of `piece`, which is not whole there, stand at the end of `text`: the longest
/// beginning of it that `text` ends with. Each byte is looked at once (Knuth, Morris and Pratt),
/// so that no secret makes a long output take long.
fn begun_at_the_end(text: &[u8], piece: &[u8]) -> usize {
    let most = piece.len().saturating_sub(1).min(text.len());
    // `borders[i]`: the longest beginning of `piece` that `piece[1..=i]` ends with.
    let mut borders = vec![0; most];
    let with_next = |borders: &[usize], mut begun: usize, byte: u8| {
        while begun > 0 && piece[begun] != byte {
            begun = borders[begun - 1];
        }
        begun + usize::from(piece[begun] == byte)
    };
    let mut begun = 0;
    for (at, &byte) in piece.iter().enumerate().take(most).skip(1) {
        begun = with_next(&borders, begun, byte);
        borders[at] = begun;
    }
    text[text.len() - most..]
        .iter()
        .fold(0, |begun, &byte| with_next(&borders, begun, byte))
}

/// Node's `redactRunnerOwnCredentials`: `text` with each of the Runner's own
/// credentials (trimmed, at least eight UTF-16 units) redacted as a secret
/// value is.
pub fn redact_runner_own_credentials(text: &str, credentials: &[String]) -> String {
    let values: Vec<String> = credentials
        .iter()
        .map(|credential| js_trim(credential).to_string())
        .filter(|credential| utf16_len(credential) >= MIN_REDACTED_RUNNER_CREDENTIAL_LENGTH)
        .collect();
    redact_secret_values(text, &values)
}

// ============================================================================
// Runbook Input Validator & Webhook Secret Helpers
// ============================================================================

/// Reason runbook inputs were refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Error)]
pub enum RunbookInputsRefusal {
    /// Body was not a JSON object.
    #[error("inputs body is not a JSON object")]
    NotAnObject,
    /// Body exceeded 64 KiB.
    #[error("inputs body exceeds 64 KiB")]
    TooLarge,
    /// Body nesting exceeded 32 levels.
    #[error("inputs nesting exceeds 32 levels")]
    TooDeep,
    /// A key or string value contained a NUL (`\0`) byte.
    #[error("inputs contain a NUL character")]
    NulCharacter,
}

/// Validates runbook input JSON strictly:
/// - raw body size <= 64 KiB
/// - must be a JSON object (or `Value::Null` -> empty `{}`)
/// - nesting depth <= 32 (non-recursive stack walk)
/// - zero NUL (`\0`) bytes in any key or string value
/// - serialized UTF-8 byte length <= 64 KiB
pub fn validate_runbook_inputs(
    body: Option<&Value>,
    raw_body_len: Option<usize>,
) -> Result<Map<String, Value>, RunbookInputsRefusal> {
    if let Some(len) = raw_body_len {
        if len > RUNBOOK_INPUTS_MAX_BYTES {
            return Err(RunbookInputsRefusal::TooLarge);
        }
    }

    // Node's `readRunbookInputs`: no body, null and "" are all no inputs.
    let Some(val) = body.filter(|val| !val.is_null() && val.as_str() != Some("")) else {
        return Ok(Map::new());
    };
    let Some(obj) = val.as_object() else {
        return Err(RunbookInputsRefusal::NotAnObject);
    };

    // Iterative stack traversal (depth + NUL check)
    let mut stack: Vec<(&Value, usize)> = vec![(val, 0)];
    while let Some((cur, depth)) = stack.pop() {
        match cur {
            Value::String(s) => {
                if s.contains('\0') {
                    return Err(RunbookInputsRefusal::NulCharacter);
                }
            }
            Value::Array(items) => {
                let next_depth = depth + 1;
                if next_depth > RUNBOOK_INPUTS_MAX_DEPTH {
                    return Err(RunbookInputsRefusal::TooDeep);
                }
                for item in items {
                    stack.push((item, next_depth));
                }
            }
            Value::Object(map) => {
                let next_depth = depth + 1;
                if next_depth > RUNBOOK_INPUTS_MAX_DEPTH {
                    return Err(RunbookInputsRefusal::TooDeep);
                }
                for (k, v) in map {
                    if k.contains('\0') {
                        return Err(RunbookInputsRefusal::NulCharacter);
                    }
                    stack.push((v, next_depth));
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }

    let serialized = serde_json::to_string(obj).map_err(|_| RunbookInputsRefusal::NotAnObject)?;
    if serialized.len() > RUNBOOK_INPUTS_MAX_BYTES {
        return Err(RunbookInputsRefusal::TooLarge);
    }

    Ok(obj.clone())
}

/// Converts a top-level input key into `ONEUPTIME_INPUT_<UPPER_ALNUM_UNDERSCORE>`,
/// as Node's `getRunbookInputVariableName` does: the name's length is
/// counted in UTF-16 units, as JavaScript counts it, and the name is
/// upper-cased with Unicode's full mapping (`ß` becomes `SS`) before every
/// character but A-Z and 0-9 becomes `_`.
pub fn runbook_input_variable_name(name: &str) -> Option<String> {
    let length = name.encode_utf16().count();
    if length == 0 || length > RUNBOOK_INPUT_MAX_NAME_LENGTH {
        return None;
    }
    let mut written = String::with_capacity(name.len());
    let mut has_alnum = false;
    for ch in name.to_uppercase().chars() {
        if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
            has_alnum = true;
            written.push(ch);
        } else {
            written.push('_');
        }
    }
    has_alnum.then(|| format!("{RUNBOOK_INPUT_VARIABLE_PREFIX}{written}"))
}

/// Builds the safe `ONEUPTIME_INPUT_*`, `ONEUPTIME_INPUTS`, and `ONEUPTIME_TRIGGER`
/// environment map for a Bash step.
pub fn build_runbook_input_env(
    inputs: &Map<String, Value>,
    trigger: Option<&str>,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let mut count = 0usize;
    let mut seen = HashSet::new();

    for (key, val) in inputs {
        if count >= RUNBOOK_INPUT_MAX_VARIABLES {
            break;
        }
        let Some(var_name) = runbook_input_variable_name(key) else {
            continue;
        };
        if !seen.insert(var_name.clone()) {
            continue;
        }
        let text = match val {
            Value::Null => String::new(),
            Value::String(s) => s.clone(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            other => serde_json::to_string(other).unwrap_or_default(),
        };
        if text.contains('\0') {
            continue;
        }
        env.insert(var_name, text);
        count += 1;
    }

    // Node leaves ONEUPTIME_INPUTS out when its JSON holds a NUL, which JSON
    // text never does (a NUL is written \u0000), and a map of JSON values
    // always serializes: the whole object is always there.
    env.insert(
        RUNBOOK_INPUTS_VARIABLE.to_string(),
        serde_json::to_string(inputs).unwrap_or_default(),
    );

    if let Some(trig) = trigger {
        if !trig.contains('\0') {
            env.insert(RUNBOOK_TRIGGER_VARIABLE.to_string(), trig.to_string());
        }
    }

    env
}

/// Checks whether a string matches the 43-char base64url runbook webhook secret shape.
pub fn is_webhook_secret_key_shape(value: &str) -> bool {
    value.len() == RUNBOOK_WEBHOOK_SECRET_KEY_LENGTH
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Generates a new 32-byte CSPRNG base64url webhook secret key (43 chars).
pub fn generate_webhook_secret_key() -> String {
    let mut bytes = [0u8; RUNBOOK_WEBHOOK_SECRET_KEY_BYTES];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}
