//! RunnerJob governance, AI command ceilings, kill switches, `CommandPolicy`,
//! `KubectlArgvGuard`, double-redaction secret scrubbing, and runbook input
//! validation (`ou-runbook::governance`).

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use parking_lot::RwLock;
use rand::RngCore;
use regex_automata::meta::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::LazyLock;
use thiserror::Error;
use uuid::Uuid;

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

/// Longest command `CommandPolicy` reads, in UTF-16 units (Node's
/// `MAX_COMMAND_LENGTH_CHARS`, AiRemediationCommandPolicyVerdict.ts).
pub const MAX_COMMAND_LENGTH_CHARS: usize = 2_000;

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

/// PostgreSQL atomic `FOR UPDATE SKIP LOCKED` claim query for `RunnerJob`.
pub const CLAIM_NEXT_RUNNER_JOB_SQL: &str = r#"
WITH next_job AS (
    SELECT "_id"
    FROM "RunnerJob"
    WHERE "status" = 'Pending'
      AND "runnerId" = $1
      AND "origin" = ANY($2)
      AND "stepType" = ANY($3)
    ORDER BY "createdAt" ASC
    FOR UPDATE SKIP LOCKED
    LIMIT 1
)
UPDATE "RunnerJob" j
SET "status" = 'Claimed',
    "claimedAt" = NOW(),
    "leaseExpiresAt" = NOW() + make_interval(secs => $4),
    "updatedAt" = NOW()
FROM next_job
WHERE j."_id" = next_job."_id"
RETURNING j."_id", j."projectId", j."runbookExecutionId", j."origin", j."stepId",
          j."stepType", j."script", j."payload", j."timeoutInMs", j."leaseExpiresAt"
"#;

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
    /// Finished successfully.
    Completed,
    /// Finished with an error or refusal.
    Failed,
    /// Cancelled by an operator or kill switch.
    Cancelled,
    /// Claim timeout or lease expiry elapsed without completion.
    TimedOut,
}

impl RunnerJobStatus {
    /// Returns `true` if no further state transitions are permitted.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut
        )
    }

    /// Validates whether transitioning from `self` to `next` is legal.
    pub fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (
                Self::Pending,
                Self::Claimed | Self::Cancelled | Self::TimedOut | Self::Failed
            ) | (
                Self::Claimed,
                Self::Running | Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut
            ) | (
                Self::Running,
                Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut
            )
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
    /// Returns `true` when executed inside the server-side `ou-runbook` worker.
    pub fn is_worker_side(self) -> bool {
        matches!(self, Self::Manual | Self::HttpRequest | Self::Ai)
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

    /// Returns `true` when executed by a Resource AI Agent.
    pub fn is_resource_agent_side(self) -> bool {
        matches!(self, Self::ResourceCommand)
    }

    /// Returns `true` when a shared Global Runner is permitted to execute this step type.
    pub fn is_global_runner_allowed(self) -> bool {
        matches!(self, Self::JavaScript)
    }
}

/// Durable `RunnerJob` record.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// Runbook variable references needed only at claim time for `Runbook` origin.
    pub secret_variable_names: Vec<String>,
    /// External MCP server ID when `step_type == McpProxy`.
    pub external_mcp_server_id: Option<Uuid>,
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

/// Terminal outcome submitted by a Runner or AI agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerJobResult {
    /// Whether the step succeeded.
    pub success: bool,
    /// Redacted output text.
    pub output: String,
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
    /// Command policy refused the command.
    #[error("command denied by policy: {0}")]
    CommandDenied(String),
    /// Kubectl argv or posture refused the command.
    #[error("kubectl command refused: {0}")]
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
    pub fn set_global_disabled(&self, disabled: bool) {
        *self.global_disabled.write() = disabled;
    }

    /// Sets `Project.enableAi` for a specific project.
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

    /// Returns the number of events recorded in the last hour for `(project_id, kind)`.
    pub fn current_count(
        &self,
        project_id: Uuid,
        kind: AiCommandQuotaKind,
        now: DateTime<Utc>,
    ) -> usize {
        let cutoff = now - ChronoDuration::hours(1);
        let guard = self.windows.read();
        guard
            .get(&(project_id, kind))
            .map(|q| q.iter().filter(|ts| **ts > cutoff).count())
            .unwrap_or(0)
    }
}

// ============================================================================
// CommandPolicy & AI SSH Multi-Line Refusal
// ============================================================================

/// Outcome of `CommandPolicy::evaluate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandPolicyVerdict {
    /// Hard-denied everywhere, even with human approval.
    Denied,
    /// Allowed only after explicit human approval.
    RequiresApproval,
    /// Simple command matching an operator glob allowlist.
    AutoApproved,
}

/// Detailed verdict from `CommandPolicy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandPolicyResult {
    /// Decision tier.
    pub verdict: CommandPolicyVerdict,
    /// Human-readable reason.
    pub reason: String,
}

/// Policy gate for AI-composed commands (shared across Server and Runner).
#[derive(Debug, Clone, Copy)]
pub struct CommandPolicy;

impl CommandPolicy {
    /// The command as Node's `normalizeForInspection` reads it: whitespace
    /// runs collapsed to one space and trimmed, then the quotes and
    /// backslashes bash itself would read away (`rm -r"f"`, `r\m -rf`)
    /// removed, then lowercased.
    pub fn normalize(command: &str) -> String {
        collapse_js_whitespace(command)
            .chars()
            .filter(|c| !matches!(c, '"' | '\'' | '\\'))
            .collect::<String>()
            .to_lowercase()
    }

    /// Checks whether a command hits the hard denylist (refused everywhere).
    ///
    /// Node's `getDenyReason`: a command longer than
    /// `MAX_COMMAND_LENGTH_CHARS` (counted in UTF-16 units, as JavaScript
    /// counts a string's length) is refused unread; otherwise the first of
    /// `DENY_RULES` that matches the normalized command names the reason.
    pub fn get_deny_reason(command: &str) -> Option<String> {
        if command.encode_utf16().count() > MAX_COMMAND_LENGTH_CHARS {
            return Some(format!(
                "a command longer than {MAX_COMMAND_LENGTH_CHARS} characters"
            ));
        }
        // JavaScript's `\b` knows only ASCII word characters: every other
        // character reads as a non-word one, which this placeholder is.
        let inspected: String = Self::normalize(command)
            .chars()
            .map(|c| if c.is_ascii() { c } else { '\u{1a}' })
            .collect();
        COMPILED_DENY_RULES
            .iter()
            .find(|(rule, _)| rule.is_match(inspected.as_str()))
            .map(|(_, reason)| (*reason).to_string())
    }

    /// Why a command may not run unattended, or `None` when it is a single
    /// simple command: Node's `AUTO_EXECUTION_STRUCTURAL_RULES`, checked in
    /// its order on the raw command, so quoting hides none of them.
    pub fn auto_execution_disqualifier(command: &str) -> Option<&'static str> {
        AUTO_EXECUTION_STRUCTURAL_RULES
            .iter()
            .find(|(found, _)| found.iter().any(|text| command.contains(text)))
            .map(|(_, reason)| *reason)
    }

    /// Node's `evaluateCommand`: the hard denylist, then the structural
    /// guard, then the operator allowlist; anything else waits for a human.
    pub fn evaluate(command: &str, allowlist: &[String]) -> CommandPolicyResult {
        let (verdict, reason) = if collapse_js_whitespace(command).is_empty() {
            (CommandPolicyVerdict::Denied, "Empty command.".to_string())
        } else if command.encode_utf16().count() > MAX_COMMAND_LENGTH_CHARS {
            (
                CommandPolicyVerdict::Denied,
                format!("Command exceeds the {MAX_COMMAND_LENGTH_CHARS}-character limit."),
            )
        } else if let Some(deny) = Self::get_deny_reason(command) {
            (
                CommandPolicyVerdict::Denied,
                format!("Denied by the remediation command policy: {deny}. This command cannot run even with human approval."),
            )
        } else if let Some(structural) = Self::auto_execution_disqualifier(command) {
            (
                CommandPolicyVerdict::RequiresApproval,
                format!("Requires human approval: {structural}."),
            )
        } else if matches_allowlist(command, allowlist) {
            (
                CommandPolicyVerdict::AutoApproved,
                "Matched the rule's command allowlist.".to_string(),
            )
        } else {
            (
                CommandPolicyVerdict::RequiresApproval,
                "Requires human approval: the command does not match the rule's command allowlist."
                    .to_string(),
            )
        };
        CommandPolicyResult { verdict, reason }
    }

    /// Enforces AI SSH command rules: raw multi-line scripts are ALWAYS refused on AI SSH,
    /// in addition to the standard `CommandPolicy` hard denylist.
    ///
    /// Node's Runner applies only the denylist to an AI SSH command
    /// (RunbookExecutor.ts). Refusing a multi-line one too is deliberate:
    /// OneUptime AI composes one command, and several lines are a script,
    /// which Node refuses on AI SSH jobs in their `script` field already.
    pub fn validate_ai_ssh_command(
        command: &str,
        allowlist: &[String],
    ) -> Result<CommandPolicyResult, GovernanceError> {
        if command.contains('\n') || command.contains('\r') {
            return Err(GovernanceError::CommandDenied(
                "AI SSH commands refuse raw multi-line scripts".to_string(),
            ));
        }
        let result = Self::evaluate(command, allowlist);
        if result.verdict == CommandPolicyVerdict::Denied {
            return Err(GovernanceError::CommandDenied(result.reason));
        }
        Ok(result)
    }
}

/// Node's `AUTO_EXECUTION_STRUCTURAL_RULES`: any of these in a command keeps
/// it from running unattended.
const AUTO_EXECUTION_STRUCTURAL_RULES: &[(&[&str], &str)] = &[
    (&["\n", "\r"], "multi-line commands cannot auto-execute"),
    (&[";"], "command chaining with \";\" cannot auto-execute"),
    (
        &["&"],
        "command chaining or backgrounding with \"&\" cannot auto-execute",
    ),
    (&["|"], "pipes cannot auto-execute"),
    (&["`", "$("], "command substitution cannot auto-execute"),
    (&["$"], "shell variable expansion cannot auto-execute"),
    (
        &["(", ")", "{", "}"],
        "subshells and brace expansion cannot auto-execute",
    ),
    (&["\\"], "shell escape backslashes cannot auto-execute"),
    (&[">", "<"], "redirection cannot auto-execute"),
];

/// Node's `MAX_ALLOWLIST_PATTERNS`: patterns past these are not read.
const MAX_ALLOWLIST_PATTERNS: usize = 100;
/// Node's `MAX_ALLOWLIST_PATTERN_LENGTH` (UTF-16 units): a longer pattern is skipped.
const MAX_ALLOWLIST_PATTERN_LENGTH: usize = 500;

/// Node's `matchesAllowlist`: the first `MAX_ALLOWLIST_PATTERNS` patterns that
/// are not blank, whitespace runs read as one space on both sides,
/// whole-string and case-sensitive.
fn matches_allowlist(command: &str, allowlist: &[String]) -> bool {
    let command = collapse_js_whitespace(command);
    allowlist
        .iter()
        .filter(|pattern| !collapse_js_whitespace(pattern).is_empty())
        .take(MAX_ALLOWLIST_PATTERNS)
        .filter(|pattern| pattern.encode_utf16().count() <= MAX_ALLOWLIST_PATTERN_LENGTH)
        .any(|pattern| allowlist_glob_matches(&collapse_js_whitespace(pattern), &command))
}

/// Node's `globMatches`: `*` matches any run of characters and is a
/// wildcard even where the text holds a `*`; every other character,
/// `?` included, matches only itself. Backtracks to the last `*` only.
fn allowlist_glob_matches(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let mut last_wildcard: Option<usize> = None;
    let mut match_after_wildcard = 0usize;
    while t < text.len() {
        if pattern.get(p) == Some(&'*') {
            last_wildcard = Some(p);
            match_after_wildcard = t;
            p += 1;
        } else if pattern.get(p) == Some(&text[t]) {
            p += 1;
            t += 1;
        } else if let Some(wildcard) = last_wildcard {
            p = wildcard + 1;
            match_after_wildcard += 1;
            t = match_after_wildcard;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// JavaScript's `\s`: what Node's `collapseWhitespace` collapses and trims.
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// Node's `collapseWhitespace`: trimmed, each whitespace run one space.
fn collapse_js_whitespace(text: &str) -> String {
    text.split(is_js_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Node's `DENY_RULES` (Common/Utils/AiRemediation/CommandPolicy.ts), rule
/// for rule and in its order, matched against the normalized command.
const DENY_RULES: &[(&str, &str)] = &[
    (
        r"\brm\s+(-[a-z]*\s+)*-[a-z]*[rf][a-z]*\b|\brm\s+(-[a-z]*\s+)*--force\b|\brm\s+(-[a-z]*\s+)*--recursive\b",
        "recursive or forced file deletion",
    ),
    (
        r"\bmkfs\b|\bwipefs\b|\bshred\b|\bblkdiscard\b",
        "filesystem/device destruction",
    ),
    (
        r"\bdd\b[^\n]*\bof=/dev/",
        "writing directly to a block device",
    ),
    (r"\b(fdisk|parted|sgdisk|cfdisk)\b", "disk partitioning"),
    (
        r">\s*/dev/(sd|nvme|vd|xvd|hd)",
        "redirecting output onto a block device",
    ),
    (
        r"\b(shutdown|reboot|halt|poweroff)\b|\binit\s+[06]\b|\bsystemctl\s+(poweroff|reboot|halt|kexec|suspend|hibernate)\b",
        "host shutdown or reboot",
    ),
    (r":\s*\(\s*\)\s*\{", "fork bomb"),
    (
        r"\b(curl|wget)\b[^\n]*\|\s*(ba|z|da|k)?sh\b",
        "piping a network download into a shell",
    ),
    (
        r"\b(ba|z|da|k)?sh\s+-c\s+[^\n]*\$\(\s*(curl|wget)\b",
        "executing a network download",
    ),
    (
        r"/etc/shadow\b|/etc/sudoers\b",
        "touching the system credential store",
    ),
    (
        r"\.ssh/(id_[a-z0-9]+|authorized_keys)\b",
        "touching SSH keys",
    ),
    (
        r"\.aws/credentials\b|\.kube/config\b",
        "touching cloud credential files",
    ),
    (
        r"\buserdel\b|\bgroupdel\b|\bdeluser\b",
        "deleting system users",
    ),
    (
        r"\bchmod\s+(-[a-z]+\s+)*777\s+/(\s|$)|\bchmod\s+(-[a-z]+\s+)*-r\b[^\n]*\s/(\s|$)",
        "recursive or world-writable permission change on /",
    ),
    (
        r"\bchown\b[^\n]*\s-r\b[^\n]*\s/(\s|$)",
        "recursive ownership change on /",
    ),
    (
        r"\bkill\s+(-9\s+|-kill\s+)?1(\s|$)|\bkillall5\b",
        "killing PID 1",
    ),
    (
        r"\biptables\s+(-[a-z]+\s+)*-f(\s|$)|\bnft\s+flush\s+ruleset\b|\bufw\s+disable\b",
        "flushing or disabling the firewall",
    ),
    (r"\bcrontab\s+(-[a-z]+\s+)*-r\b", "removing all cron jobs"),
    (
        r"\bdrop\s+(database|table|schema)\b|\btruncate\s+table\b",
        "destructive database statement",
    ),
    (
        r"\bkubectl\s+delete\s+(ns|namespace|pv|persistentvolume|pvc|persistentvolumeclaim|crd|customresourcedefinition)s?\b",
        "deleting cluster-level Kubernetes resources",
    ),
    (
        r"\bhistory\s+-c\b|\bunset\s+histfile\b",
        "shell history tampering",
    ),
];

/// `DENY_RULES`, compiled once. Every rule compiles (each has a test that
/// it refuses what it names).
static COMPILED_DENY_RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    DENY_RULES
        .iter()
        .filter_map(|(pattern, reason)| Regex::new(pattern).ok().map(|rule| (rule, *reason)))
        .collect()
});

/// Simple iterative glob matching (`*` matches 0+ chars, `?` matches 1 char).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

// ============================================================================
// KubectlArgvGuard & KubectlPosture
// ============================================================================

/// Long flags refused everywhere in kubectl argv.
pub const KUBECTL_DENIED_LONG_FLAGS: &[&str] = &[
    "kubeconfig",
    "kuberc",
    "token",
    "server",
    "as",
    "context",
    "cluster",
    "user",
    "username",
    "password",
    "client-certificate",
    "client-key",
    "certificate-authority",
    "insecure-skip-tls-verify",
    "tls-server-name",
    "raw",
    "filename",
    "kustomize",
    "recursive",
    "template",
    "patch-file",
    "from-file",
    "from-env-file",
    "cert",
    "key",
    "cache-dir",
    "profile",
    "profile-output",
    "log-file",
    "log-dir",
    "v",
    "vmodule",
    "overrides",
    "override-type",
];

const OBJECT_REPLACING_LONG_FLAGS: &[&str] = &["overrides", "override-type"];
const DENIED_SHORT_FLAGS: &[char] = &['s', 'f', 'k', 'R', 'v'];
const VALUE_TAKING_SHORT_FLAGS: &[char] = &['n', 'o', 'l', 'c', 'L', 'e', 's', 'f', 'k', 'v'];
const GLOBAL_VALUE_LONG_FLAGS: &[&str] = &["namespace", "request-timeout"];
const GLOBAL_BOOLEAN_LONG_FLAGS: &[&str] = &["match-server-version"];

/// Belt-and-braces argv inspector preventing file reads, credential switches,
/// impersonation, raw API calls, and object-replacing overrides on `kubectl`.
#[derive(Debug, Clone, Copy)]
pub struct KubectlArgvGuard;

impl KubectlArgvGuard {
    /// Returns a refusal reason if `args` contains any forbidden kubectl flag, or `None`.
    pub fn get_refusal_reason(args: &[String]) -> Option<String> {
        if args.is_empty() {
            return Some("kubectl argv must not be empty".to_string());
        }
        let verb = Self::get_certain_verb(args);

        for (i, token) in args.iter().enumerate() {
            let next = args.get(i + 1).map(String::as_str).unwrap_or("");
            if !token.starts_with('-')
                || token == "-"
                || token == "--"
                || is_negative_number_token(token)
            {
                continue;
            }
            if token.starts_with("--") {
                if let Some(reason) = Self::check_long_flag(token, next, verb.as_deref()) {
                    return Some(reason);
                }
            } else if let Some(reason) = Self::check_short_cluster(token, next, verb.as_deref()) {
                return Some(reason);
            }
        }
        None
    }

    /// Identifies the kubectl verb when unambiguous (only known global flags precede it).
    pub fn get_certain_verb(args: &[String]) -> Option<String> {
        let mut i = 0;
        while i < args.len() {
            let token = &args[i];
            if !token.starts_with('-') || token == "-" {
                return Some(token.clone());
            }
            if token == "--" {
                return None;
            }
            if let Some(stripped) = token.strip_prefix("--") {
                let eq = stripped.find('=');
                let raw_name = eq.map_or(stripped, |idx| &stripped[..idx]);
                let normalized = normalize_kubectl_long_flag(raw_name);
                if GLOBAL_VALUE_LONG_FLAGS.contains(&normalized.as_str()) {
                    if eq.is_none() {
                        i += 1;
                    }
                    i += 1;
                    continue;
                }
                if GLOBAL_BOOLEAN_LONG_FLAGS.contains(&normalized.as_str()) {
                    i += 1;
                    continue;
                }
                return None;
            }
            if token.starts_with("-n") {
                if token == "-n" {
                    i += 1;
                }
                i += 1;
                continue;
            }
            return None;
        }
        None
    }

    fn check_long_flag(token: &str, next: &str, verb: Option<&str>) -> Option<String> {
        let stripped = token.strip_prefix("--").unwrap_or(token);
        let eq = stripped.find('=');
        let name = eq.map_or(stripped, |idx| &stripped[..idx]);
        let normalized = normalize_kubectl_long_flag(name);

        if normalized == "recursive" && verb == Some("explain") {
            let val = eq.map_or("", |idx| &stripped[idx + 1..]);
            if matches!(val, "" | "true" | "false") {
                return None;
            }
        }

        if OBJECT_REPLACING_LONG_FLAGS.contains(&normalized.as_str()) {
            return Some(describe_object_replacing_flag(&format!("--{name}")));
        }

        if KUBECTL_DENIED_LONG_FLAGS.contains(&normalized.as_str()) || normalized.starts_with("as-")
        {
            return Some(describe_denied_flag(&format!("--{name}")));
        }

        if normalized == "output" {
            let value = eq.map_or(next, |idx| &stripped[idx + 1..]);
            if is_file_backed_output_format(value) {
                return Some(describe_file_backed_output(value));
            }
        }

        None
    }

    fn check_short_cluster(token: &str, next: &str, verb: Option<&str>) -> Option<String> {
        let body = token.strip_prefix('-').unwrap_or(token);
        for (byte_idx, ch) in body.char_indices() {
            if ch == '=' {
                break;
            }
            if DENIED_SHORT_FLAGS.contains(&ch) {
                return Some(describe_denied_flag(&format!("-{ch}")));
            }
            if ch == 'p' && verb == Some("patch") {
                break;
            }
            if VALUE_TAKING_SHORT_FLAGS.contains(&ch) {
                let tail_start = byte_idx + ch.len_utf8();
                let mut value = &body[tail_start..];
                if let Some(after_eq) = value.strip_prefix('=') {
                    value = after_eq;
                }
                // Node reads the next token whenever the flag holds no
                // value itself, `-o=` as much as a trailing `-o`.
                if value.is_empty() {
                    value = next;
                }
                if ch == 'o' && is_file_backed_output_format(value) {
                    return Some(describe_file_backed_output(value));
                }
                break;
            }
        }
        None
    }
}

/// Node's `describeDeniedFlag` (Runner/Utils/KubectlArgvGuard.ts).
fn describe_denied_flag(flag: &str) -> String {
    format!(
        "the {flag} flag is not allowed on this Runner (OneUptime AI may only use the cluster access this Runner was given, and kubectl may never read or write files on the Runner's host, use another identity, or issue raw API requests)"
    )
}

/// Node's `describeObjectReplacingFlag`.
fn describe_object_replacing_flag(flag: &str) -> String {
    format!(
        "the {flag} flag is not allowed on this Runner (it replaces the object kubectl creates with whatever its value describes — any kind, in any namespace — so what the command changes cannot be known before it runs)"
    )
}

/// Node's `describeFileBackedOutput`.
fn describe_file_backed_output(value: &str) -> String {
    format!(
        "the output format \"{value}\" reads a template file from the Runner's host and echoes its contents; only inline output formats (json, yaml, wide, name, jsonpath=..., custom-columns=..., go-template=...) are allowed"
    )
}

fn normalize_kubectl_long_flag(name: &str) -> String {
    name.to_ascii_lowercase().replace('_', "-")
}

fn is_negative_number_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() >= 2 && bytes[0] == b'-' && bytes[1].is_ascii_digit()
}

fn is_file_backed_output_format(value: &str) -> bool {
    let format = value
        .split('=')
        .next()
        .unwrap_or(value)
        .to_ascii_lowercase();
    format.contains("file")
}

/// Runner host posture governing kubectl execution.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubectlPosture {
    /// `KUBECTL_ALLOW_WRITES` — allows write verbs (`rollout`, `scale`, `delete`, `patch`, etc.).
    pub allow_writes: bool,
    /// `KUBECTL_ALLOW_NODE_OPERATIONS` — allows `cordon`, `uncordon`, `drain`, `taint`, or node writes.
    pub allow_node_operations: bool,
    /// `KUBECTL_WRITE_NAMESPACES` — when non-empty, restricts writes strictly to these namespaces.
    pub write_namespaces: Vec<String>,
    /// `RUNNER_POD_NAMESPACE` — writes into the Runner's own namespace are ALWAYS forbidden.
    pub runner_pod_namespace: Option<String>,
}

/// Classification tier of a kubectl command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KubectlCommandTier {
    /// Strictly read-only inspection (`get`, `describe`, `logs`, `top`, `events`, `explain`, `version`).
    Read,
    /// Cluster write (`rollout`, `scale`, `patch`, `annotate`, `label`, `delete` pod, `set`, `apply`).
    Write,
    /// Cluster-scoped node operation (`cordon`, `uncordon`, `drain`, `taint`, or write on `node`/`nodes`).
    NodeOperation,
}

/// Evaluates kubectl argv against `KubectlArgvGuard`, origin rules, and
/// `KubectlPosture`. `uses_credential`: the command reaches its cluster
/// through the job's credential, whose kubeconfig names no namespace, so a
/// write without `-n` lands in "default"; otherwise it runs with the pod's
/// own ServiceAccount, and lands in the pod's own namespace.
pub fn evaluate_kubectl_argv(
    args: &[String],
    origin: RunnerJobOrigin,
    posture: &KubectlPosture,
    uses_credential: bool,
) -> Result<KubectlCommandTier, GovernanceError> {
    if let Some(reason) = KubectlArgvGuard::get_refusal_reason(args) {
        return Err(GovernanceError::KubectlRefused(reason));
    }

    let verb = KubectlArgvGuard::get_certain_verb(args).ok_or_else(|| {
        GovernanceError::KubectlRefused(
            "unable to determine kubectl verb unambiguously".to_string(),
        )
    })?;
    let verb_lc = verb.to_ascii_lowercase();

    // Refuse dangerous cluster-level deletes via CommandPolicy as well.
    let joined = format!("kubectl {}", args.join(" "));
    if let Some(deny) = CommandPolicy::get_deny_reason(&joined) {
        return Err(GovernanceError::KubectlRefused(deny));
    }

    // Node's KubectlPolicy: pflag keeps the LAST value of a repeated flag,
    // so `-n web ... -n kube-system` runs in kube-system while a reader saw
    // web first. A namespace set twice is refused outright.
    let namespaces = kubectl_namespace_values(args);
    if namespaces.len() > 1 {
        let listed: Vec<String> = namespaces.iter().map(|ns| format!("\"{ns}\"")).collect();
        return Err(GovernanceError::KubectlRefused(format!(
            "the namespace is set more than once ({}); kubectl silently uses the last one, so set -n once",
            listed.join(", ")
        )));
    }

    let tier = classify_kubectl_tier(&verb_lc, args)?;

    // AI Investigation is strictly read-only.
    if origin == RunnerJobOrigin::AiInvestigation && tier != KubectlCommandTier::Read {
        return Err(GovernanceError::KubectlRefused(format!(
            "AI investigation kubectl commands must be read-only; verb `{verb_lc}` is {tier:?}"
        )));
    }

    match tier {
        KubectlCommandTier::Read => Ok(tier),
        KubectlCommandTier::NodeOperation => {
            if !posture.allow_node_operations {
                return Err(GovernanceError::KubectlRefused(
                    "node operations are disabled (KUBECTL_ALLOW_NODE_OPERATIONS=false)"
                        .to_string(),
                ));
            }
            if !posture.allow_writes {
                return Err(GovernanceError::KubectlRefused(
                    "kubectl writes are disabled (KUBECTL_ALLOW_WRITES=false)".to_string(),
                ));
            }
            Ok(tier)
        }
        KubectlCommandTier::Write => {
            if !posture.allow_writes {
                return Err(GovernanceError::KubectlRefused(
                    "kubectl writes are disabled (KUBECTL_ALLOW_WRITES=false)".to_string(),
                ));
            }
            // Node's KubectlWriteScope: namespaces compare trimmed and
            // lower-case, and a write with no -n lands where kubectl puts it
            // in-cluster, the Runner pod's own namespace.
            let own_ns = posture
                .runner_pod_namespace
                .as_deref()
                .map(normalize_kubectl_namespace)
                .unwrap_or_default();
            let default_ns = if uses_credential {
                "default".to_string()
            } else {
                own_ns.clone()
            };
            // `-n` as the last token, or a blank one, names none either.
            let target_ns = namespaces
                .first()
                .map_or(default_ns, |ns| normalize_kubectl_namespace(ns));
            if target_ns.is_empty() {
                return Err(GovernanceError::KubectlRefused(
                    "the command names no namespace and this Runner cannot tell which one it would change; name the namespace with -n <namespace>".to_string(),
                ));
            }
            if target_ns == own_ns {
                return Err(GovernanceError::KubectlRefused(format!(
                    "writes to the Runner's own namespace `{own_ns}` (RUNNER_POD_NAMESPACE) are forbidden"
                )));
            }
            if !posture.write_namespaces.is_empty()
                && !posture
                    .write_namespaces
                    .iter()
                    .any(|allowed| normalize_kubectl_namespace(allowed) == target_ns)
            {
                return Err(GovernanceError::KubectlRefused(format!(
                    "namespace `{target_ns}` is not in KUBECTL_WRITE_NAMESPACES"
                )));
            }
            Ok(tier)
        }
    }
}

/// Node's `normalizeNamespace`: trimmed and lower-case.
fn normalize_kubectl_namespace(namespace: &str) -> String {
    namespace.trim().to_lowercase()
}

fn classify_kubectl_tier(
    verb_lc: &str,
    args: &[String],
) -> Result<KubectlCommandTier, GovernanceError> {
    match verb_lc {
        "get" | "describe" | "logs" | "top" | "events" | "explain" | "version"
        | "api-resources" | "api-versions" => Ok(KubectlCommandTier::Read),
        "cordon" | "uncordon" | "drain" | "taint" => Ok(KubectlCommandTier::NodeOperation),
        "rollout" => {
            let sub = args
                .iter()
                .skip_while(|a| !a.eq_ignore_ascii_case("rollout"))
                .nth(1)
                .map(|s| s.to_ascii_lowercase());
            if matches!(sub.as_deref(), Some("status" | "history")) {
                Ok(KubectlCommandTier::Read)
            } else {
                Ok(KubectlCommandTier::Write)
            }
        }
        "scale" | "patch" | "annotate" | "label" | "delete" | "set" | "apply" | "create"
        | "replace" | "autoscale" | "expose" => {
            let targets_node = args.iter().any(|a| {
                let base = a.split('/').next().unwrap_or(a);
                base.eq_ignore_ascii_case("node")
                    || base.eq_ignore_ascii_case("nodes")
                    || base.eq_ignore_ascii_case("no")
            });
            if targets_node {
                Ok(KubectlCommandTier::NodeOperation)
            } else {
                Ok(KubectlCommandTier::Write)
            }
        }
        other => Err(GovernanceError::KubectlRefused(format!(
            "unsupported or disallowed kubectl verb `{other}`"
        ))),
    }
}

/// Extracts the target namespace from `-n <ns>`, `-n<ns>`, `-n=<ns>`, `--namespace <ns>`, or `--namespace=<ns>`.
///
/// The last one given, which is the one kubectl uses; `evaluate_kubectl_argv`
/// refuses a namespace given twice.
pub fn extract_kubectl_namespace(args: &[String]) -> Option<String> {
    kubectl_namespace_values(args).pop()
}

/// Every namespace value the argv gives, in order, up to a `--` (after which
/// kubectl reads nothing as a flag). A `-n` or `--namespace` with nothing
/// after it gives "".
fn kubectl_namespace_values(args: &[String]) -> Vec<String> {
    let mut values = Vec::new();
    let mut tokens = args.iter().take_while(|token| token.as_str() != "--");
    while let Some(token) = tokens.next() {
        if token == "-n" || token == "--namespace" {
            values.push(tokens.next().cloned().unwrap_or_default());
        } else if let Some(value) = token
            .strip_prefix("--namespace=")
            .or_else(|| token.strip_prefix("-n="))
            .or_else(|| token.strip_prefix("-n"))
        {
            values.push(value.to_string());
        }
    }
    values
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
#[derive(Debug, Default)]
pub struct SecretRedactor {
    /// Registered values and their labels, in the order first registered.
    registered: RwLock<Vec<(String, String)>>,
    runner_key: RwLock<Option<String>>,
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
    line.find([':', '=']).map_or("", |at| {
        without_quotes(line[at + 1..].trim_matches(is_js_whitespace))
    })
}

/// Node's `getSecretPieces`, added to `pieces` unless already there: the
/// whole value, and for a value of several lines (a private key, a
/// kubeconfig) each line that is one long word and each long word after a
/// "name:" or "name=", addresses aside.
fn add_secret_pieces(value: &str, pieces: &mut Vec<String>) {
    let mut add = |piece: &str| {
        if !pieces.iter().any(|known| known == piece) {
            pieces.push(piece.to_string());
        }
    };
    let whole = value.trim_matches(is_js_whitespace);
    if utf16_len(whole) >= MIN_REDACTED_SECRET_LENGTH {
        add(whole);
    }
    if whole.contains('\n') {
        for raw_line in whole.split('\n') {
            let line = raw_line.trim_matches(is_js_whitespace);
            for piece in [line, assigned_word(line)] {
                if utf16_len(piece) >= MIN_REDACTED_SECRET_PIECE_LENGTH
                    && is_one_word(piece)
                    && !is_address(piece)
                {
                    add(piece);
                }
            }
        }
    }
}

/// Node's `redactSecretValues`: `text` with every piece of every secret in
/// `secret_values` replaced by `[REDACTED]`, longest first, so one secret
/// holding another is never left half shown.
pub fn redact_secret_values(text: &str, secret_values: &[String]) -> String {
    let mut pieces = Vec::new();
    for value in secret_values {
        add_secret_pieces(value, &mut pieces);
    }
    pieces.sort_by_key(|piece| std::cmp::Reverse(utf16_len(piece)));
    pieces.iter().fold(text.to_string(), |out, piece| {
        out.replace(piece.as_str(), REDACTED_SECRET_TEXT)
    })
}

/// Node's `redactRunnerOwnCredentials`: `text` with each of the Runner's own
/// credentials (trimmed, at least eight UTF-16 units) redacted as a secret
/// value is.
pub fn redact_runner_own_credentials(text: &str, credentials: &[String]) -> String {
    let values: Vec<String> = credentials
        .iter()
        .map(|credential| credential.trim_matches(is_js_whitespace).to_string())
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
