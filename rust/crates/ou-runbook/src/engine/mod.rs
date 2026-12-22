//! Non-blocking `RunbookExecutionEngine` (#12161), worker-side step executors,
//! ephemeral claim-time secret resolution, optimistic CAS manual step control,
//! and recovery sweepers (`ou-runbook::engine`).

use crate::governance::{
    redact_secret_values, validate_runbook_inputs, AiCommandKillSwitch, AiCommandQuotaKind,
    GovernanceError, HourlyAiQuotaTracker, RunbookInputsRefusal, RunbookStepType, RunnerJob,
    RunnerJobOrigin, RunnerJobResult, RunnerJobStatus, JOB_LEASE_MS,
};
use crate::pg_store::{PgRunbookStore, StepRunnerResolution};
use crate::variables::{
    describe_runbook_variable_problems, fill_http_step_payload,
    get_http_step_ca_certificate_run_refusal, get_http_step_ca_certificate_variable,
    get_http_step_certificate_settings, get_http_step_variable_references,
    redact_http_step_secrets, resolve_runbook_variables, RunbookVariableAccess,
    RunbookVariableRecord, HTTP_STEP_VARIABLES_OUTSIDE_RUN_MESSAGE,
    HTTP_STEP_VARIABLES_UNREAD_MESSAGE,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use ou_http_kit::{
    CertificateCheck, HttpClientError, PinnedRequest, RetryConfig, SsrfPolicy, TlsOptions,
};
use ou_runtime::app_metrics::automation;
use parking_lot::RwLock;
use serde::de::{self, Deserializer};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use uuid::Uuid;

// ============================================================================
// Constants & Clamping
// ============================================================================

/// Default Runner claim timeout in milliseconds (2 minutes).
pub const DEFAULT_CLAIM_TIMEOUT_MS: u64 = 120_000;
/// Minimum allowed Runner claim timeout (1 second).
pub const MIN_CLAIM_TIMEOUT_MS: u64 = 1_000;
/// Maximum allowed Runner claim timeout (1 hour).
pub const MAX_CLAIM_TIMEOUT_MS: u64 = 3_600_000;
/// Default step execution timeout (30 seconds), Node's
/// `DEFAULT_STEP_EXECUTION_TIMEOUT_IN_MS` (RunbookStepTimeout.ts).
pub const DEFAULT_STEP_TIMEOUT_MS: u64 = 30_000;
/// Shortest step execution timeout (1 second).
pub const MIN_STEP_TIMEOUT_MS: u64 = 1_000;
/// Longest step execution timeout (1 hour).
pub const MAX_STEP_TIMEOUT_MS: u64 = 3_600_000;
/// Longest a global Runner runs a step (5 minutes), Node's
/// `GLOBAL_RUNNER_MAX_EXECUTION_TIMEOUT_IN_MS` (GlobalRunnerWork.ts).
pub const GLOBAL_RUNNER_MAX_STEP_TIMEOUT_MS: u64 = 300_000;
/// Default Runner alive window before `Runner:UpdateLiveStatus` marks it disconnected (5 minutes).
pub const RUNNER_ALIVE_WINDOW_MS: i64 = 300_000;
/// Grace window before `Runbook:RequeueLostScheduledRuns` requeues an unstarted `Scheduled` run.
pub const SCHEDULED_LOST_WINDOW_MS: i64 = 300_000;
/// Logical queue name on `ou-jobs` for Runbook execution & delayed check-backs.
pub const RUNBOOK_QUEUE_NAME: &str = "Runbook";
/// Canonical `ou-workers` job name for Runbook execution ticks.
pub const RUNBOOK_EXECUTION_JOB_NAME: &str = "Runbook:Execute";

/// Why an AI command is failed at claim: OneUptime AI was turned off for
/// its project after it was queued (Node's `AI_COMMANDS_OFF_CLAIM_MESSAGE`,
/// AiCommandKillSwitch.ts).
pub(crate) const AI_COMMANDS_OFF_CLAIM_MESSAGE: &str = "OneUptime AI was turned off for this project (Enable AI) before this command left OneUptime, so its agent did not run it.";

/// Why an agent holding an AI command is told to stop: OneUptime AI was
/// turned off for its project meanwhile (Node's
/// `AI_COMMANDS_OFF_STOP_MESSAGE`, AiCommandKillSwitch.ts).
pub(crate) const AI_COMMANDS_OFF_STOP_MESSAGE: &str =
    "OneUptime AI was turned off for this project (Enable AI) while its agent held this command.";

/// Why an agent holding an AI command is told to stop when Enable AI could not be read: the
/// switch fails closed (Node's `AI_COMMANDS_UNCONFIRMED_STOP_MESSAGE`).
pub(crate) const AI_COMMANDS_UNCONFIRMED_STOP_MESSAGE: &str = "OneUptime could not confirm that OneUptime AI is on for this project (Enable AI) while its agent held this command, so it told the agent to stop.";

/// Clamps a configured claim timeout into `1s..=1h`.
pub fn clamp_claim_timeout_ms(raw_ms: Option<u64>) -> u64 {
    raw_ms
        .unwrap_or(DEFAULT_CLAIM_TIMEOUT_MS)
        .clamp(MIN_CLAIM_TIMEOUT_MS, MAX_CLAIM_TIMEOUT_MS)
}

/// The execution timeout a step runs with, as Node's
/// `resolveStepExecutionTimeoutInMs`: zero is no timeout, so the default
/// applies; anything else is held to `1s..=1h`.
pub fn resolve_step_timeout_ms(raw_ms: u64) -> u64 {
    if raw_ms == 0 {
        return DEFAULT_STEP_TIMEOUT_MS;
    }
    raw_ms.clamp(MIN_STEP_TIMEOUT_MS, MAX_STEP_TIMEOUT_MS)
}

// ============================================================================
// Domain Models
// ============================================================================

/// How a runbook execution was triggered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunbookTriggerType {
    /// Started manually by an authenticated operator.
    Manual,
    /// Started via public runbook webhook URL.
    Webhook,
    /// Started by a cron schedule.
    Schedule,
    /// Started from an Incident trigger.
    Incident,
    /// Started from an Alert trigger.
    Alert,
    /// Started from a ScheduledMaintenance trigger.
    ScheduledMaintenance,
    /// Started from a Workflow `RunbookRun` action.
    Workflow,
}

impl RunbookTriggerType {
    /// Canonical string handed in `ONEUPTIME_TRIGGER` / `args.trigger`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "Manual",
            Self::Webhook => "Webhook",
            Self::Schedule => "Schedule",
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
            Self::Workflow => "Workflow",
        }
    }
}

/// Lifecycle status of a `RunbookExecution`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunbookExecutionStatus {
    /// Created and queued on the `Runbook` queue, not yet picked up.
    Scheduled,
    /// Actively advancing through steps.
    Running,
    /// Paused awaiting an operator to complete or skip a `Manual` step.
    WaitingForManualStep,
    /// Parked non-blockingly waiting for a Runner or Resource AI agent (#12161).
    /// Serialized on the wire and in PostgreSQL as `"Running"`, matching Dashboard's
    /// `RunbookExecutionStatus.ts`.
    WaitingOnRunner,
    /// All steps succeeded (or skipped/continued-on-error).
    Completed,
    /// A step failed or timed out.
    Failed,
    /// Cancelled by an operator.
    Cancelled,
}

impl RunbookExecutionStatus {
    /// Canonical Dashboard / PostgreSQL wire string matching `RunbookExecutionStatus.ts`.
    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Scheduled => "Scheduled",
            Self::Running | Self::WaitingOnRunner => "Running",
            Self::WaitingForManualStep => "WaitingForManualStep",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }

    /// Parses a Dashboard / PostgreSQL wire string (including legacy `"WaitingOnRunner"`).
    pub fn from_wire_str(raw: &str) -> Option<Self> {
        match raw {
            "Scheduled" => Some(Self::Scheduled),
            "Running" => Some(Self::Running),
            "WaitingForManualStep" | "Waiting for Manual Step" => Some(Self::WaitingForManualStep),
            "WaitingOnRunner" | "Waiting on Runner" => Some(Self::WaitingOnRunner),
            "Completed" => Some(Self::Completed),
            "Failed" => Some(Self::Failed),
            "Cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }

    /// Returns `true` if execution is still active (counts toward webhook concurrency cap).
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Scheduled | Self::Running | Self::WaitingForManualStep | Self::WaitingOnRunner
        )
    }

    /// Returns `true` if execution has finished.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

impl Serialize for RunbookExecutionStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire_str())
    }
}

impl<'de> Deserialize<'de> for RunbookExecutionStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::from_wire_str(&raw).ok_or_else(|| {
            de::Error::unknown_variant(
                &raw,
                &[
                    "Scheduled",
                    "Running",
                    "WaitingForManualStep",
                    "WaitingOnRunner",
                    "Completed",
                    "Failed",
                    "Cancelled",
                ],
            )
        })
    }
}

/// Per-step execution status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunbookStepExecutionStatus {
    /// Waiting to execute.
    Pending,
    /// Executing on worker or Runner.
    Running,
    /// Paused on manual operator action (Dashboard wire value: `"WaitingForUser"`).
    WaitingForManualStep,
    /// Parked waiting on Runner / AI Agent job (Dashboard wire value: `"Running"`).
    WaitingOnRunner,
    /// Step succeeded.
    Completed,
    /// Step failed or timed out.
    Failed,
    /// Step skipped by operator.
    Skipped,
    /// Step cancelled when the execution was cancelled.
    Cancelled,
}

impl RunbookStepExecutionStatus {
    /// Canonical Dashboard / PostgreSQL wire string matching `RunbookStepExecutionStatus.ts`.
    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Running | Self::WaitingOnRunner => "Running",
            Self::WaitingForManualStep => "WaitingForUser",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Skipped => "Skipped",
            Self::Cancelled => "Cancelled",
        }
    }

    /// Parses both Dashboard/Node (`"WaitingForUser"`, `"Cancelled"`, `"Running"`) and
    /// legacy Rust (`"WaitingForManualStep"`, `"WaitingOnRunner"`) wire values.
    pub fn from_wire_str(raw: &str) -> Option<Self> {
        match raw {
            "Pending" => Some(Self::Pending),
            "Running" => Some(Self::Running),
            "WaitingForUser" | "WaitingForManualStep" => Some(Self::WaitingForManualStep),
            "WaitingOnRunner" => Some(Self::WaitingOnRunner),
            "Completed" => Some(Self::Completed),
            "Failed" => Some(Self::Failed),
            "Skipped" => Some(Self::Skipped),
            "Cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }

    /// Returns `true` when this step has reached a final state that must not be overwritten.
    pub fn is_settled(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Skipped | Self::Cancelled
        )
    }
}

impl Serialize for RunbookStepExecutionStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_wire_str())
    }
}

impl<'de> Deserialize<'de> for RunbookStepExecutionStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::from_wire_str(&raw).ok_or_else(|| {
            de::Error::unknown_variant(
                &raw,
                &[
                    "Pending",
                    "Running",
                    "WaitingForUser",
                    "WaitingForManualStep",
                    "WaitingOnRunner",
                    "Completed",
                    "Failed",
                    "Skipped",
                    "Cancelled",
                ],
            )
        })
    }
}

/// Action taken by an operator on a paused `Manual` step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ManualStepAction {
    /// Mark the manual step completed and resume execution.
    Complete,
    /// Mark the manual step skipped and resume execution.
    Skip,
}

/// Title of the Manual step synthesized when a legacy runbook had `requireApproval` on its last step.
pub const APPROVAL_AFTER_LAST_STEP_TITLE: &str = "Approve the result";
/// Description of that synthesized Manual step.
pub const APPROVAL_AFTER_LAST_STEP_DESCRIPTION: &str =
    "Check what the steps above did, then mark this step complete to finish the run.";
/// Suffix appended to the last step's ID for the synthesized trailing Manual step.
pub const APPROVAL_AFTER_LAST_STEP_ID_SUFFIX: &str = "-approval";
/// Fallback ID when the last step has an empty ID.
pub const APPROVAL_AFTER_LAST_STEP_FALLBACK_ID: &str = "approval-after-last-step";

/// Why a run is waiting on a step in `WaitingForManualStep` (Node's `RunbookStepWait`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunbookStepWait {
    /// A `Manual` step awaiting operator completion or skip.
    Manual,
    /// An automated step paused before running (`requireApprovalBeforeRunning`).
    ApprovalToRun,
    /// An automated step in a pre-migration run paused after running (legacy `requireApproval`).
    ApprovalToContinue,
}

/// Returns `true` when `step_type` can ask for approval (every step type except `Manual`).
pub fn can_step_type_require_approval(step_type: RunbookStepType) -> bool {
    step_type != RunbookStepType::Manual
}

/// Returns `true` when `step` asks for approval before running.
pub fn step_requires_approval_before_running(step: &RunbookStep) -> bool {
    can_step_type_require_approval(step.step_type) && step.require_approval_before_running
}

/// Returns `true` when `step` carries the legacy post-step `requireApproval` flag.
pub fn has_approval_after_step(step: &RunbookStep) -> bool {
    can_step_type_require_approval(step.step_type) && step.require_approval
}

/// Returns `true` when `step` stops the run for a person (Manual, pre-step approval, or legacy post-step approval).
pub fn is_step_a_stop_for_a_person(step: &RunbookStep) -> bool {
    !can_step_type_require_approval(step.step_type)
        || step_requires_approval_before_running(step)
        || has_approval_after_step(step)
}

/// Computes the deterministic ID for a Manual approval step appended after the last step.
pub fn get_approval_after_last_step_id(last_step_id: &str, taken_ids: &[String]) -> String {
    let base = if last_step_id.trim().is_empty() {
        APPROVAL_AFTER_LAST_STEP_FALLBACK_ID.to_string()
    } else {
        format!("{last_step_id}{APPROVAL_AFTER_LAST_STEP_ID_SUFFIX}")
    };
    let mut id = base.clone();
    let mut number = 2usize;
    while taken_ids.iter().any(|existing| existing == &id) {
        id = format!("{base}-{number}");
        number += 1;
    }
    id
}

/// Rewrites legacy post-step `requireApproval` flags into pre-step `requireApprovalBeforeRunning`
/// on the next step in run order (or appends a trailing Manual `"Approve the result"` step when
/// the last step carries `requireApproval`), matching Node's `moveApprovalsBeforeTheirSteps`.
pub fn move_approvals_before_their_steps(steps: &[RunbookStep]) -> Vec<RunbookStep> {
    if steps.is_empty() {
        return Vec::new();
    }
    let mut run_order: Vec<usize> = (0..steps.len()).collect();
    run_order.sort_by(|&a, &b| {
        let ord_a = steps[a].order.unwrap_or(0);
        let ord_b = steps[b].order.unwrap_or(0);
        ord_a.cmp(&ord_b).then_with(|| a.cmp(&b))
    });

    let mut approved_before: HashSet<usize> = HashSet::new();
    let mut is_approved_after_last = false;

    for (pos, &idx) in run_order.iter().enumerate() {
        if !has_approval_after_step(&steps[idx]) {
            continue;
        }
        if let Some(&next_idx) = run_order.get(pos + 1) {
            if can_step_type_require_approval(steps[next_idx].step_type) {
                approved_before.insert(next_idx);
            }
        } else {
            is_approved_after_last = true;
        }
    }

    let mut read: Vec<RunbookStep> = steps
        .iter()
        .enumerate()
        .map(|(idx, step)| {
            let mut copy = step.clone();
            copy.require_approval = false;
            if approved_before.contains(&idx) {
                copy.require_approval_before_running = true;
            }
            copy
        })
        .collect();

    if is_approved_after_last {
        if let Some(&last_idx) = run_order.last() {
            let taken_ids: Vec<String> = steps.iter().map(|s| s.id.clone()).collect();
            let highest = steps
                .iter()
                .map(|s| s.order.unwrap_or(0))
                .max()
                .unwrap_or(-1);
            let next_order = (highest + 1).max(steps.len() as i64);
            let id = get_approval_after_last_step_id(&steps[last_idx].id, &taken_ids);
            read.push(RunbookStep {
                id,
                name: APPROVAL_AFTER_LAST_STEP_TITLE.to_string(),
                step_type: RunbookStepType::Manual,
                script: String::new(),
                payload: json!({ "description": APPROVAL_AFTER_LAST_STEP_DESCRIPTION }),
                runner_id: None,
                resource_ai_agent_id: None,
                cluster_identifier: None,
                resource_identifier: None,
                external_mcp_server_id: None,
                secret_variable_names: Vec::new(),
                claim_timeout_ms: None,
                timeout_in_ms: DEFAULT_STEP_TIMEOUT_MS,
                continue_on_error: false,
                order: Some(next_order),
                require_approval_before_running: false,
                require_approval: false,
            });
        }
    }

    read
}

/// Returns why the run is waiting on `step_exec`, or `None` when it is not paused for a person.
pub fn get_runbook_step_wait(step_exec: &RunbookStepExecutionState) -> Option<RunbookStepWait> {
    if step_exec.status != RunbookStepExecutionStatus::WaitingForManualStep {
        return None;
    }
    if !can_step_type_require_approval(step_exec.step.step_type) {
        return Some(RunbookStepWait::Manual);
    }
    if step_requires_approval_before_running(&step_exec.step) && step_exec.approved_at.is_none() {
        return Some(RunbookStepWait::ApprovalToRun);
    }
    Some(RunbookStepWait::ApprovalToContinue)
}

/// Returns `true` when the execution loop must pause before running `step_exec`.
pub fn is_approval_needed_before_running(step_exec: &RunbookStepExecutionState) -> bool {
    step_requires_approval_before_running(&step_exec.step) && step_exec.approved_at.is_none()
}

/// Runbook step definition.
///
/// Deserializes BOTH the Dashboard/Node wire format (`{ id, order, type, title,
/// description, continueOnFailure, requireApprovalBeforeRunning, requireApproval,
/// config: { script, instructions, url, method, headersJson, body, prompt, agentId,
/// timeoutInMs, claimTimeoutInMs, host, username, port, signIn, passphrase, hostKey,
/// kubeconfig, ... } }`) AND the flat Rust test format (`{ id, name, stepType, order,
/// script, payload, runnerId, timeoutInMs, claimTimeoutMs, continueOnError, ... }`).
/// Serializes cleanly in the Dashboard/Node wire format so the Dashboard editor and
/// execution viewer always read back valid `RunbookStep` objects.
#[derive(Debug, Clone)]
pub struct RunbookStep {
    /// Unique step ID within the runbook.
    pub id: String,
    /// Human-readable step name (`title` on the wire).
    pub name: String,
    /// Step kind (`type` on the wire).
    pub step_type: RunbookStepType,
    /// Script body (`Bash`, `JavaScript`, or kubectl/SSH script).
    pub script: String,
    /// Structured step configuration (`url`, `method`, `headers`, `headersJson`, `body`,
    /// `args`, `prompt`, `host`, `username`, `signIn`, `kubeconfig`, `description`, etc.).
    pub payload: Value,
    /// Target Runner ID (optional; `None` allows Global Runner for `JavaScript`).
    pub runner_id: Option<Uuid>,
    /// Target Resource AI Agent ID when `step_type == ResourceCommand`.
    pub resource_ai_agent_id: Option<Uuid>,
    /// Target cluster identifier for in-cluster `Kubectl` steps.
    pub cluster_identifier: Option<String>,
    /// Target resource identifier for `ResourceCommand` steps.
    pub resource_identifier: Option<String>,
    /// External MCP server ID for `McpProxy` steps.
    pub external_mcp_server_id: Option<Uuid>,
    /// Secret variable names referenced by this step (resolved ephemerally at claim time only).
    pub secret_variable_names: Vec<String>,
    /// Optional claim timeout override (clamped to `1s..=1h`).
    pub claim_timeout_ms: Option<u64>,
    /// Step execution timeout in milliseconds.
    pub timeout_in_ms: u64,
    /// Continue runbook even if this step fails (`continueOnFailure` on the wire).
    pub continue_on_error: bool,
    /// Optional explicit execution order (`RunbookStep.order`).
    pub order: Option<i64>,
    /// Pause the execution for human approval before running this step (`requireApprovalBeforeRunning`).
    pub require_approval_before_running: bool,
    /// Legacy post-step approval flag (`requireApproval`), rewritten by `move_approvals_before_their_steps`.
    pub require_approval: bool,
}

fn parse_step_opt_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|u| i64::try_from(u).ok()))
        .or_else(|| {
            value
                .as_f64()
                .filter(|f| f.is_finite())
                .map(|f| f.trunc() as i64)
        })
        .or_else(|| value.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn parse_step_opt_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_i64().and_then(|i| u64::try_from(i).ok()))
        .or_else(|| {
            value
                .as_f64()
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| f.trunc() as u64)
        })
        .or_else(|| value.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

fn parse_step_opt_uuid(value: &Value) -> Option<Uuid> {
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    Uuid::parse_str(text).ok()
}

fn parse_step_opt_runner_uuid(value: &Value) -> Option<Uuid> {
    let text = value.as_str()?.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("global") {
        return None;
    }
    Uuid::parse_str(text).ok()
}

impl Serialize for RunbookStep {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = Map::new();
        out.insert("id".to_string(), Value::String(self.id.clone()));
        out.insert("order".to_string(), json!(self.order.unwrap_or(0)));
        let step_type_val =
            serde_json::to_value(self.step_type).map_err(serde::ser::Error::custom)?;
        out.insert("type".to_string(), step_type_val);
        out.insert("title".to_string(), Value::String(self.name.clone()));

        let mut config = match &self.payload {
            Value::Object(map) => map.clone(),
            _ => Map::new(),
        };
        if let Some(desc) = config.remove("description") {
            if !desc.is_null() {
                out.insert("description".to_string(), desc);
            }
        }
        if !self.script.is_empty() {
            config.insert("script".to_string(), Value::String(self.script.clone()));
        }
        if let Some(runner_id) = self.runner_id {
            config.remove("runnerId");
            config.insert("agentId".to_string(), Value::String(runner_id.to_string()));
        } else {
            // Preserve explicit "" or "global" choice, but drop stale UUIDs if runner_id was cleared.
            let keep_choice = config
                .get("agentId")
                .and_then(Value::as_str)
                .is_some_and(|s| s.is_empty() || s.eq_ignore_ascii_case("global"));
            if !keep_choice {
                config.remove("agentId");
                config.remove("runnerId");
            }
        }
        if self.timeout_in_ms != DEFAULT_STEP_TIMEOUT_MS || config.contains_key("timeoutInMs") {
            config.insert("timeoutInMs".to_string(), json!(self.timeout_in_ms));
        }
        if let Some(claim_timeout_ms) = self.claim_timeout_ms {
            config.remove("claimTimeoutMs");
            config.insert("claimTimeoutInMs".to_string(), json!(claim_timeout_ms));
        }
        if let Some(id) = self.resource_ai_agent_id {
            config.insert("resourceAiAgentId".to_string(), json!(id));
        }
        if let Some(ref cid) = self.cluster_identifier {
            config.insert("clusterIdentifier".to_string(), Value::String(cid.clone()));
        }
        if let Some(ref rid) = self.resource_identifier {
            config.insert("resourceIdentifier".to_string(), Value::String(rid.clone()));
        }
        if let Some(id) = self.external_mcp_server_id {
            config.insert("externalMcpServerId".to_string(), json!(id));
        }
        if !self.secret_variable_names.is_empty() {
            config.insert(
                "secretVariableNames".to_string(),
                json!(self.secret_variable_names),
            );
        }

        if self.continue_on_error {
            out.insert("continueOnFailure".to_string(), Value::Bool(true));
        }
        if self.require_approval_before_running {
            out.insert(
                "requireApprovalBeforeRunning".to_string(),
                Value::Bool(true),
            );
        }
        if self.require_approval {
            out.insert("requireApproval".to_string(), Value::Bool(true));
        }
        out.insert("config".to_string(), Value::Object(config));

        Value::Object(out).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RunbookStep {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let Some(obj) = value.as_object() else {
            return Err(de::Error::custom("runbook step must be a JSON object"));
        };

        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let name = obj
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| obj.get("name").and_then(Value::as_str))
            .or_else(|| obj.get("title").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();

        let step_type_val = obj
            .get("type")
            .filter(|v| !v.is_null())
            .or_else(|| obj.get("stepType").filter(|v| !v.is_null()))
            .ok_or_else(|| de::Error::missing_field("type"))?;
        let step_type: RunbookStepType =
            serde_json::from_value(step_type_val.clone()).map_err(de::Error::custom)?;

        let config_obj = obj.get("config").and_then(Value::as_object);

        let mut payload_map = match obj.get("payload") {
            Some(Value::Object(map)) => map.clone(),
            _ => Map::new(),
        };
        if let Some(cfg) = config_obj {
            for (k, v) in cfg {
                payload_map.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        if let Some(desc) = obj.get("description").filter(|v| !v.is_null()) {
            payload_map
                .entry("description".to_string())
                .or_insert_with(|| desc.clone());
        }
        if let Some(instructions) = obj.get("instructions").filter(|v| !v.is_null()) {
            payload_map
                .entry("instructions".to_string())
                .or_insert_with(|| instructions.clone());
        }

        let script = obj
            .get("script")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                config_obj
                    .and_then(|c| c.get("script"))
                    .and_then(Value::as_str)
            })
            .or_else(|| obj.get("script").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();

        let runner_id = obj
            .get("runnerId")
            .and_then(parse_step_opt_runner_uuid)
            .or_else(|| obj.get("agentId").and_then(parse_step_opt_runner_uuid))
            .or_else(|| {
                config_obj
                    .and_then(|c| c.get("agentId"))
                    .and_then(parse_step_opt_runner_uuid)
            })
            .or_else(|| {
                config_obj
                    .and_then(|c| c.get("runnerId"))
                    .and_then(parse_step_opt_runner_uuid)
            });

        let resource_ai_agent_id = obj
            .get("resourceAiAgentId")
            .and_then(parse_step_opt_uuid)
            .or_else(|| {
                config_obj
                    .and_then(|c| c.get("resourceAiAgentId"))
                    .and_then(parse_step_opt_uuid)
            });

        let cluster_identifier = obj
            .get("clusterIdentifier")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                config_obj
                    .and_then(|c| c.get("clusterIdentifier"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            })
            .map(ToOwned::to_owned);

        let resource_identifier = obj
            .get("resourceIdentifier")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                config_obj
                    .and_then(|c| c.get("resourceIdentifier"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            })
            .map(ToOwned::to_owned);

        let external_mcp_server_id = obj
            .get("externalMcpServerId")
            .and_then(parse_step_opt_uuid)
            .or_else(|| {
                config_obj
                    .and_then(|c| c.get("externalMcpServerId"))
                    .and_then(parse_step_opt_uuid)
            });

        let secret_variable_names = obj
            .get("secretVariableNames")
            .or_else(|| config_obj.and_then(|c| c.get("secretVariableNames")))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        let claim_timeout_ms = obj
            .get("claimTimeoutMs")
            .and_then(parse_step_opt_u64)
            .or_else(|| obj.get("claimTimeoutInMs").and_then(parse_step_opt_u64))
            .or_else(|| {
                config_obj
                    .and_then(|c| c.get("claimTimeoutInMs"))
                    .and_then(parse_step_opt_u64)
            })
            .or_else(|| {
                config_obj
                    .and_then(|c| c.get("claimTimeoutMs"))
                    .and_then(parse_step_opt_u64)
            });

        let timeout_in_ms = obj
            .get("timeoutInMs")
            .and_then(parse_step_opt_u64)
            .or_else(|| {
                config_obj
                    .and_then(|c| c.get("timeoutInMs"))
                    .and_then(parse_step_opt_u64)
            })
            .unwrap_or(DEFAULT_STEP_TIMEOUT_MS);

        let continue_on_error = obj
            .get("continueOnFailure")
            .or_else(|| obj.get("continueOnError"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let order = obj
            .get("order")
            .filter(|v| !v.is_null())
            .and_then(parse_step_opt_i64);

        let require_approval_before_running = obj
            .get("requireApprovalBeforeRunning")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let require_approval = obj
            .get("requireApproval")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        Ok(Self {
            id,
            name,
            step_type,
            script,
            payload: Value::Object(payload_map),
            runner_id,
            resource_ai_agent_id,
            cluster_identifier,
            resource_identifier,
            external_mcp_server_id,
            secret_variable_names,
            claim_timeout_ms,
            timeout_in_ms,
            continue_on_error,
            order,
            require_approval_before_running,
            require_approval,
        })
    }
}

fn deserialize_opt_uuid_tolerant<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Uuid>, D::Error> {
    let opt = Option::<String>::deserialize(deserializer)?;
    match opt {
        None => Ok(None),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Uuid::parse_str(trimmed)
                    .map(Some)
                    .map_err(de::Error::custom)
            }
        }
    }
}

fn deserialize_opt_datetime_tolerant<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<DateTime<Utc>>, D::Error> {
    let opt = Option::<String>::deserialize(deserializer)?;
    match opt {
        None => Ok(None),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                DateTime::parse_from_rfc3339(trimmed)
                    .map(|dt| Some(dt.with_timezone(&Utc)))
                    .map_err(de::Error::custom)
            }
        }
    }
}

/// Per-step runtime execution state persisted on `RunbookExecution`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunbookStepExecutionState {
    /// Snapshot of step definition.
    pub step: RunbookStep,
    /// Current step status.
    pub status: RunbookStepExecutionStatus,
    /// Associated `RunnerJob` ID when dispatched to a Runner / AI agent.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_opt_uuid_tolerant"
    )]
    pub runner_job_id: Option<Uuid>,
    /// Output captured from execution (redacted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Validated structured JSON returned by an AI step (`structuredOutput` in Node/Dashboard).
    #[serde(
        rename = "structuredOutput",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub structured_output: Option<Value>,
    /// Error message if failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// Exit code if applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Operator note for manual complete/skip (`notes` on the wire, accepting legacy `note`).
    #[serde(
        rename = "notes",
        alias = "note",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub note: Option<String>,
    /// Timestamp when step started.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_opt_datetime_tolerant"
    )]
    pub started_at: Option<DateTime<Utc>>,
    /// Timestamp when step finished.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_opt_datetime_tolerant"
    )]
    pub completed_at: Option<DateTime<Utc>>,
    /// Timestamp when an operator approved this step to run (pre-step approval).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_opt_datetime_tolerant"
    )]
    pub approved_at: Option<DateTime<Utc>>,
    /// Operator who approved this step to run.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_opt_uuid_tolerant"
    )]
    pub approved_by_user_id: Option<Uuid>,
    /// Operator who completed or skipped this step.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_opt_uuid_tolerant"
    )]
    pub completed_by_user_id: Option<Uuid>,
}

/// Stored Runbook definition.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Runbook {
    /// Unique runbook ID.
    pub id: Uuid,
    /// Owning project ID.
    pub project_id: Uuid,
    /// Display name.
    pub name: String,
    /// Whether this runbook is enabled.
    pub is_enabled: bool,
    /// Whether webhook triggering is enabled.
    pub is_webhook_enabled: bool,
    /// 43-char base64url webhook secret key (never exposed on standard reads).
    pub webhook_secret_key: Option<String>,
    /// Ordered steps.
    pub steps: Vec<RunbookStep>,
    /// Optional next scheduled run timestamp for `Runbook:StartScheduledRuns`.
    pub next_scheduled_run_at: Option<DateTime<Utc>>,
    /// Schedule cadence in seconds when `next_scheduled_run_at` is configured.
    pub schedule_interval_secs: Option<i64>,
}

/// The webhook secret key is never printed in `{:?}` output.
impl std::fmt::Debug for Runbook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runbook")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("name", &self.name)
            .field("is_enabled", &self.is_enabled)
            .field("is_webhook_enabled", &self.is_webhook_enabled)
            .field(
                "webhook_secret_key_set",
                &self
                    .webhook_secret_key
                    .as_deref()
                    .is_some_and(|s| !s.is_empty()),
            )
            .field("step_count", &self.steps.len())
            .field("next_scheduled_run_at", &self.next_scheduled_run_at)
            .field("schedule_interval_secs", &self.schedule_interval_secs)
            .finish_non_exhaustive()
    }
}

/// Stored `RunbookExecution` instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunbookExecution {
    /// Unique execution ID.
    pub id: Uuid,
    /// Owning project ID.
    pub project_id: Uuid,
    /// Runbook ID.
    pub runbook_id: Uuid,
    /// Snapshot of runbook name at start time.
    pub runbook_name_snapshot: String,
    /// Current lifecycle status.
    pub status: RunbookExecutionStatus,
    /// Monotonic optimistic CAS version.
    pub version: u64,
    /// Ordered per-step execution states.
    pub step_executions: Vec<RunbookStepExecutionState>,
    /// Validated input values passed to steps as data.
    pub inputs: Map<String, Value>,
    /// Trigger kind.
    pub trigger_type: RunbookTriggerType,
    /// Trigger metadata (e.g., caller IP for webhook).
    pub trigger_details: Option<String>,
    /// Optional linked Incident ID (verified same project).
    pub incident_id: Option<Uuid>,
    /// Optional linked Alert ID (verified same project).
    pub alert_id: Option<Uuid>,
    /// Optional linked ScheduledMaintenance ID (verified same project).
    pub scheduled_maintenance_id: Option<Uuid>,
    /// Optional user who triggered the execution.
    pub triggered_by_user_id: Option<Uuid>,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Start timestamp.
    pub started_at: Option<DateTime<Utc>>,
    /// Completion/termination timestamp.
    pub completed_at: Option<DateTime<Utc>>,
    /// Next check-back timestamp when parked in `WaitingOnRunner` (#12161).
    pub next_look_at: Option<DateTime<Utc>>,
    /// Hard stuck deadline checked by `Runbook:TimeoutStuckExecutions`.
    pub stuck_after: Option<DateTime<Utc>>,
    /// Last failure reason on execution.
    pub status_message: Option<String>,
}

/// Audit log record emitted for operator state changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunbookAuditEntry {
    /// Timestamp of action.
    pub timestamp: DateTime<Utc>,
    /// Owning project ID.
    pub project_id: Uuid,
    /// Execution or runbook ID.
    pub resource_id: Uuid,
    /// Acting user ID (if operator-initiated).
    pub actor_user_id: Option<Uuid>,
    /// Action verb (`runbook.start`, `runbook.step.complete`, `runbook.step.skip`, `runbook.cancel`, `runbook.webhook_secret.reset`).
    pub action: String,
    /// Additional context.
    pub details: Value,
}

/// Enqueued Runbook work item (immediate or delayed check-back).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedRunbookJob {
    /// Target execution ID.
    pub runbook_execution_id: Uuid,
    /// Delay before worker should inspect this execution (`Duration::ZERO` for immediate wake).
    pub delay: Duration,
    /// Optional deduplication key.
    pub idempotency_key: Option<String>,
    /// Enqueue timestamp.
    pub enqueued_at: DateTime<Utc>,
}

/// Parameters to start a new runbook execution.
#[derive(Debug, Clone)]
pub struct StartRunbookRequest {
    /// Runbook ID to start.
    pub runbook_id: Uuid,
    /// Caller's project ID (must match runbook and any linked records).
    pub project_id: Uuid,
    /// Trigger source.
    pub trigger_type: RunbookTriggerType,
    /// Trigger metadata (e.g., caller IP or user note).
    pub trigger_details: Option<String>,
    /// Raw optional JSON inputs body.
    pub inputs_body: Option<Value>,
    /// Optional raw body byte length (for strict 64 KiB cap check).
    pub raw_body_len: Option<usize>,
    /// Optional linked incident ID.
    pub incident_id: Option<Uuid>,
    /// Optional linked alert ID.
    pub alert_id: Option<Uuid>,
    /// Optional linked scheduled maintenance ID.
    pub scheduled_maintenance_id: Option<Uuid>,
    /// Optional acting user ID.
    pub triggered_by_user_id: Option<Uuid>,
}

/// Result of resolving ephemeral secrets at job claim time.
#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedJobSecrets {
    /// Script with `{{variables.<name>}}` substituted (only for `Runbook` origin on non-k8s runners).
    pub script: String,
    /// Payload with string values substituted.
    pub payload: Value,
    /// Raw resolved secret values (sent to Runner for redaction and held by Server for double-redaction).
    pub secret_values: Vec<String>,
}

/// Resolved scripts, payloads, and secret values contain plaintext secrets and are never printed.
impl std::fmt::Debug for ResolvedJobSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedJobSecrets")
            .field("script_len", &self.script.len())
            .field("has_payload", &!self.payload.is_null())
            .field("secret_count", &self.secret_values.len())
            .finish_non_exhaustive()
    }
}

/// Summary returned by each recovery sweeper cron.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SweeperSummary {
    /// Number of records acted on.
    pub affected_count: usize,
    /// Affected resource IDs.
    pub affected_ids: Vec<Uuid>,
}

/// Runner connection status tracked by `Runner:UpdateLiveStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunnerConnectionStatus {
    /// Actively heartbeating within the alive window.
    Connected,
    /// Cleanly signed off or missed heartbeats beyond alive window.
    Disconnected,
}

/// Errors returned by `RunbookExecutionEngine`.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum EngineError {
    /// Runbook not found.
    #[error("runbook not found")]
    RunbookNotFound,
    /// Runbook belongs to a different project.
    #[error("resource belongs to a different project")]
    ProjectMismatch,
    /// Runbook is disabled.
    #[error("runbook is disabled")]
    RunbookDisabled,
    /// Runbook has no steps.
    #[error("runbook has no steps to run")]
    NoSteps,
    /// Execution not found.
    #[error("runbook execution not found")]
    ExecutionNotFound,
    /// Step not found on execution.
    #[error("step not found on execution")]
    StepNotFound,
    /// Optimistic CAS conflict (version mismatch or execution not waiting for manual step).
    #[error("execution state conflict: {0}")]
    Conflict(String),
    /// Input JSON validation failed.
    #[error("invalid inputs: {0:?}")]
    InvalidInputs(RunbookInputsRefusal),
    /// Queue dispatch failed (after rolling back state).
    #[error("queue dispatch failed: {0}")]
    QueueDispatchFailed(String),
    /// Backing database persistence failed.
    #[error("storage error: {0}")]
    Storage(String),
    /// Governance error (kill switch, quota, policy).
    #[error("governance error: {0}")]
    Governance(#[from] GovernanceError),
}

mod backends;
mod executor;
mod jobs_and_sweeps;

use backends::failed_step_result;
pub use backends::*;
use jobs_and_sweeps::*;

// ============================================================================
// RunbookExecutionEngine
// ============================================================================

/// Non-blocking Runbook Execution Engine & RunnerJob coordinator.
pub struct RunbookExecutionEngine {
    runbooks: RwLock<HashMap<Uuid, Runbook>>,
    executions: RwLock<HashMap<Uuid, RunbookExecution>>,
    jobs: RwLock<HashMap<Uuid, RunnerJob>>,
    /// Project-scoped linked record ownership registry (`record_id -> project_id`) for incident/alert/maintenance verification.
    linked_record_projects: RwLock<HashMap<Uuid, Uuid>>,
    /// Project-scoped secret variables (`(project_id, var_name) -> plaintext value`).
    project_secrets: RwLock<HashMap<(Uuid, String), String>>,
    /// Stored `RunbookVariable` records (`variable_id -> record`) with scope & per-Runner ACLs.
    runbook_variables: RwLock<HashMap<Uuid, RunbookVariableRecord>>,
    /// Audit log entries.
    audit_logs: RwLock<Vec<RunbookAuditEntry>>,
    /// Runner liveness tracking for `Runner:UpdateLiveStatus`.
    runner_heartbeats: RwLock<HashMap<Uuid, (DateTime<Utc>, RunnerConnectionStatus)>>,
    /// The agent that claimed each job (Node's `RunnerJob.assignedAgentId`):
    /// the only one whose heartbeats and result the job takes.
    job_claimers: RwLock<HashMap<Uuid, Uuid>>,
    /// Optional PostgreSQL persistence store for write-before-enqueue and cross-replica cancel checks.
    pg_store: RwLock<Option<Arc<PgRunbookStore>>>,
    /// AI command kill switch.
    pub kill_switch: Arc<AiCommandKillSwitch>,
    /// Per-project hourly AI command ceilings.
    pub ai_quotas: Arc<HourlyAiQuotaTracker>,
    /// Queue dispatcher for immediate & delayed check-back jobs.
    pub queue: Arc<dyn RunbookQueueDispatcher>,
    /// Worker-side executor for `HttpRequest` and `AI` steps.
    pub worker_executor: Arc<dyn WorkerStepExecutor>,
}

/// Project secrets and secret-bearing state are summarized by counts only, never printed.
impl std::fmt::Debug for RunbookExecutionEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunbookExecutionEngine")
            .field("runbook_count", &self.runbooks.read().len())
            .field("execution_count", &self.executions.read().len())
            .field("job_count", &self.jobs.read().len())
            .field("project_secret_count", &self.project_secrets.read().len())
            .field(
                "runbook_variable_count",
                &self.runbook_variables.read().len(),
            )
            .field("audit_log_count", &self.audit_logs.read().len())
            .field(
                "runner_heartbeat_count",
                &self.runner_heartbeats.read().len(),
            )
            .finish_non_exhaustive()
    }
}
