//! Non-blocking `RunbookExecutionEngine` (#12161), worker-side step executors,
//! ephemeral claim-time secret resolution, optimistic CAS manual step control,
//! and recovery sweepers (`ou-runbook::engine`).

use crate::governance::{
    redact_secret_values, validate_runbook_inputs, AiCommandKillSwitch, AiCommandQuotaKind,
    GovernanceError, HourlyAiQuotaTracker, RunbookInputsRefusal, RunbookStepType, RunnerJob,
    RunnerJobOrigin, RunnerJobResult, RunnerJobStatus, JOB_LEASE_MS,
};
use crate::pg_store::{PgRunbookStore, StepRunnerResolution};
use crate::variables::RunbookVariableRecord;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use ou_http_kit::{send_pinned_request, HttpClientError, RetryConfig, SsrfPolicy};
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

// ============================================================================
// Pluggable Queue & Worker-Side Step Backends
// ============================================================================

/// Queue abstraction for dispatching immediate & delayed `Runbook` queue jobs
/// (backed by `ou_jobs::PgJobQueue` in production and `InMemoryRunbookQueue` in tests).
#[async_trait]
pub trait RunbookQueueDispatcher: Send + Sync + std::fmt::Debug {
    /// Enqueues an execution check/resume job with optional `delay`.
    async fn enqueue(&self, job: QueuedRunbookJob) -> Result<(), String>;
}

/// Production queue dispatcher backed by `ou_jobs::PgJobQueue` (ADR-002).
#[derive(Debug, Clone)]
pub struct PgRunbookQueueDispatcher {
    pg_queue: ou_jobs::PgJobQueue,
}

impl PgRunbookQueueDispatcher {
    /// Wraps a `PgJobQueue` for Runbook execution & delayed Runner check-backs.
    pub fn new(pg_queue: ou_jobs::PgJobQueue) -> Self {
        Self { pg_queue }
    }

    /// Converts a `QueuedRunbookJob` into an `ou_jobs::EnqueueJob` targeting the `"Runbook"` queue.
    pub fn to_enqueue_job(job: &QueuedRunbookJob) -> ou_jobs::EnqueueJob {
        let exec_id = job.runbook_execution_id.to_string();
        let mut enq = ou_jobs::EnqueueJob::new(
            RUNBOOK_QUEUE_NAME,
            json!({
                "jobName": RUNBOOK_EXECUTION_JOB_NAME,
                "isScheduledRun": false,
                "dueAt": job.enqueued_at,
                "runbookExecutionId": exec_id,
                "enqueuedAt": job.enqueued_at,
                "data": {
                    "runbookExecutionId": exec_id,
                    "enqueuedAt": job.enqueued_at,
                },
            }),
        );
        enq.delay = job.delay;
        enq.idempotency_key = job.idempotency_key.clone();
        // Tried once, as Node's `attempts: 1` (RunbookExecutionJob.ts) and the
        // Runbook queue's no-retry policy: the execution is queued again by
        // its Runner's result, its next look or the stuck-execution sweep.
        enq.max_attempts = 1;
        enq
    }
}

#[async_trait]
impl RunbookQueueDispatcher for PgRunbookQueueDispatcher {
    async fn enqueue(&self, job: QueuedRunbookJob) -> Result<(), String> {
        let enq = Self::to_enqueue_job(&job);
        self.pg_queue
            .enqueue(&enq)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// In-memory queue dispatcher supporting failure injection for rollback tests.
#[derive(Debug, Default)]
pub struct InMemoryRunbookQueue {
    jobs: RwLock<Vec<QueuedRunbookJob>>,
    fail_next: RwLock<Option<String>>,
}

impl InMemoryRunbookQueue {
    /// Creates an empty queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Injects a one-shot dispatch failure to verify CAS rollback behavior.
    pub fn fail_next_enqueue(&self, reason: impl Into<String>) {
        *self.fail_next.write() = Some(reason.into());
    }

    /// Returns a snapshot of all enqueued jobs.
    pub fn snapshot(&self) -> Vec<QueuedRunbookJob> {
        self.jobs.read().clone()
    }

    /// Drains all enqueued jobs.
    pub fn drain(&self) -> Vec<QueuedRunbookJob> {
        std::mem::take(&mut *self.jobs.write())
    }
}

#[async_trait]
impl RunbookQueueDispatcher for InMemoryRunbookQueue {
    async fn enqueue(&self, job: QueuedRunbookJob) -> Result<(), String> {
        if let Some(err) = self.fail_next.write().take() {
            return Err(err);
        }
        self.jobs.write().push(job);
        Ok(())
    }
}

/// Execution context passed to [`WorkerStepExecutor::execute_ai_step_with_context`] so real
/// LLM-backed executors have the project, linked incident/alert/maintenance, actor, and prior
/// step outputs needed by Node's `AIStepExecutor` (`#14460`).
#[derive(Debug, Clone)]
pub struct AiStepExecutionContext<'a> {
    /// Owning project ID.
    pub project_id: Uuid,
    /// Runbook ID.
    pub runbook_id: Uuid,
    /// Runbook execution ID.
    pub execution_id: Uuid,
    /// Snapshot of runbook name.
    pub runbook_name: &'a str,
    /// Linked incident, if any.
    pub incident_id: Option<Uuid>,
    /// Linked alert, if any.
    pub alert_id: Option<Uuid>,
    /// Linked scheduled maintenance, if any.
    pub scheduled_maintenance_id: Option<Uuid>,
    /// User who triggered the runbook, if any.
    pub triggered_by_user_id: Option<Uuid>,
    /// Earlier step states in this execution (ordered).
    pub previous_steps: &'a [RunbookStepExecutionState],
}

/// Worker-side executor for `HttpRequest` and `AI` runbook steps.
///
/// Each returns what Node's step executors return (`StepRunResult`): whether
/// the step succeeded, its output and, for a failure, why - a failed HTTP
/// step keeps the response it got as its output.
#[async_trait]
pub trait WorkerStepExecutor: Send + Sync + std::fmt::Debug {
    /// Executes an SSRF-guarded HTTP request step.
    async fn execute_http_step(&self, step: &RunbookStep) -> RunnerJobResult;
    /// Executes an agentic AI step without extra execution context.
    async fn execute_ai_step(
        &self,
        step: &RunbookStep,
        inputs: &Map<String, Value>,
    ) -> RunnerJobResult;
    /// Executes an agentic AI step with full execution context (`#14460`).
    async fn execute_ai_step_with_context(
        &self,
        _ctx: &AiStepExecutionContext<'_>,
        step: &RunbookStep,
        inputs: &Map<String, Value>,
    ) -> RunnerJobResult {
        self.execute_ai_step(step, inputs).await
    }
}

/// The most of an answer an HTTP step reads (10 MiB), Node's
/// `HTTP_STEP_MAX_RESPONSE_BYTES` (StepExecutors.ts).
pub const HTTP_STEP_MAX_RESPONSE_BYTES: usize = 10 * 1024 * 1024;

/// What a step's output keeps (50 000 bytes), Node's `MAX_OUTPUT_BYTES`
/// (StepExecutors.ts).
pub const MAX_STEP_OUTPUT_BYTES: usize = 50_000;

/// Node's `truncate` (StepExecutors.ts): the first `MAX_STEP_OUTPUT_BYTES`
/// bytes, a character they cut in two read as U+FFFD as Node's decoder
/// reads it, and a note that the rest was cut.
pub fn truncate_step_output(text: &str) -> String {
    if text.len() <= MAX_STEP_OUTPUT_BYTES {
        return text.to_string();
    }
    format!(
        "{}\n... [output truncated]",
        String::from_utf8_lossy(&text.as_bytes()[..MAX_STEP_OUTPUT_BYTES])
    )
}

/// A step header's value as axios sends it (AxiosHeaders): text as
/// written, a number or `true` as its text, a list as one header line per
/// item, an object as JavaScript writes one; `null` and `false` are not
/// sent.
fn header_values(value: &Value) -> Vec<String> {
    match value {
        Value::Null | Value::Bool(false) => Vec::new(),
        Value::String(text) => vec![text.clone()],
        Value::Array(items) => items.iter().flat_map(header_values).collect(),
        Value::Object(_) => vec!["[object Object]".to_string()],
        Value::Bool(true) | Value::Number(_) => vec![value.to_string()],
    }
}

/// A step that failed before it produced any output.
fn failed_step_result(error_message: String) -> RunnerJobResult {
    RunnerJobResult {
        success: false,
        output: String::new(),
        exit_code: None,
        error_message: Some(error_message),
    }
}

/// Repeated response headers whose later copies Node's http module drops
/// (`matchKnownFields`, lib/_http_incoming.js).
const SINGLE_VALUE_RESPONSE_HEADERS: &[&str] = &[
    "content-type",
    "content-length",
    "user-agent",
    "referer",
    "host",
    "authorization",
    "proxy-authorization",
    "if-modified-since",
    "if-unmodified-since",
    "from",
    "location",
    "max-forwards",
    "retry-after",
    "etag",
    "last-modified",
    "server",
    "age",
    "expires",
];

/// The response headers as Node's `JSON.stringify(response.headers, null, 2)`
/// writes them: in the order they came, a value read as Latin-1, cookies to
/// be set as a list, and a repeated header as Node's http module folds it.
fn describe_response_headers(headers: &HeaderMap) -> String {
    let json_text = |text: &str| Value::String(text.to_string()).to_string();
    let entries: Vec<String> = headers
        .keys()
        .map(|name| {
            let values: Vec<String> = headers
                .get_all(name)
                .iter()
                .map(|value| {
                    value
                        .as_bytes()
                        .iter()
                        .map(|&byte| char::from(byte))
                        .collect()
                })
                .collect();
            let value_json = match name.as_str() {
                "set-cookie" => {
                    let items: Vec<String> = values.iter().map(|v| json_text(v)).collect();
                    format!("[\n    {}\n  ]", items.join(",\n    "))
                }
                single if SINGLE_VALUE_RESPONSE_HEADERS.contains(&single) => {
                    json_text(values.first().map(String::as_str).unwrap_or_default())
                }
                "cookie" => json_text(&values.join("; ")),
                _ => json_text(&values.join(", ")),
            };
            format!("  {}: {value_json}", json_text(name.as_str()))
        })
        .collect();
    if entries.is_empty() {
        return "{}".to_string();
    }
    format!("{{\n{}\n}}", entries.join(",\n"))
}

/// The response body as axios hands it to Node's step: text that parses as
/// JSON is parsed - a JSON string is the text it holds, anything else is
/// laid out with two-space indents as `JSON.stringify(data, null, 2)` does
/// (serde_json writes an object's keys sorted, where JavaScript keeps the
/// server's order) - and any other text is as it came.
fn describe_response_body(body: &str) -> String {
    match serde_json::from_str::<Value>(body) {
        Ok(Value::String(text)) => text,
        Ok(parsed) => serde_json::to_string_pretty(&parsed).unwrap_or_default(),
        Err(_) => body.to_string(),
    }
}

/// Default worker-side executor using `ou-http-kit` with strict SSRF & DNS-pinning.
#[derive(Debug, Default)]
pub struct DefaultWorkerStepExecutor {
    /// Outbound SSRF policy (blocks private/loopback/link-local/metadata by default).
    pub ssrf_policy: SsrfPolicy,
    /// Optional DNS override resolver for testing pinned sockets.
    pub fixed_ips: Option<Vec<IpAddr>>,
}

impl DefaultWorkerStepExecutor {
    /// Why an HTTP step's host name did not resolve, as Node's EgressGuard
    /// says it: the resolver's reason only where private networks are open
    /// to steps (a self-hosted install, whose operator runs the network);
    /// elsewhere the same words for every failure, so the answer cannot be
    /// used to map internal names. The resolver's own words are this
    /// host's, not Node's.
    fn unresolvable_host_message(&self, host: &str, err: &std::io::Error) -> String {
        if self.ssrf_policy.allow_private_networks && !self.ssrf_policy.opaque_errors {
            format!("Could not resolve runbook http step host {host}: {err}")
        } else {
            format!("Runbook HTTP step host {host} could not be reached.")
        }
    }

    /// Node's `runHttpStep`: the request the step describes, sent once with
    /// redirects refused, and what came back. `Err` is a step that failed
    /// before any answer: a target the guard refused, or no answer at all.
    async fn send_http_step(&self, step: &RunbookStep) -> Result<RunnerJobResult, String> {
        // The target as Node's EgressGuard.assertUrlAllowed reads it, in its
        // words for the label "Runbook HTTP step".
        let url_str = step
            .payload
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if url_str.is_empty() {
            return Err("Runbook HTTP step URL is required.".to_string());
        }
        let parsed = url::Url::parse(url_str)
            .map_err(|_| format!("Invalid runbook http step URL: {url_str}"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(format!(
                "Runbook HTTP step URL must use http or https (got {}).",
                parsed.scheme()
            ));
        }
        // The method as axios sends it: upper-cased, GET when unset.
        let method_str = step
            .payload
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("GET")
            .to_uppercase();
        let method = Method::from_bytes(method_str.as_bytes())
            .map_err(|_| format!("Method must be a valid HTTP token [\"{method_str}\"]"))?;

        let ips: Vec<IpAddr> = match (&self.fixed_ips, parsed.host()) {
            (Some(fixed), _) => fixed.clone(),
            (None, Some(url::Host::Domain(domain))) => {
                let port = parsed.port_or_known_default().unwrap_or(80);
                tokio::net::lookup_host((domain, port))
                    .await
                    .map_err(|err| self.unresolvable_host_message(domain, &err))?
                    .map(|sa| sa.ip())
                    .collect()
            }
            // An address is checked by the SSRF policy as written. An http(s)
            // URL always has a host - the parser refuses one without - so
            // Node's "Runbook HTTP step host is required." cannot arise here.
            (None, _) => Vec::new(),
        };

        // The step's headers as axios sends them; accept both an object
        // (`payload.headers`) and Dashboard's JSON string (`config.headersJson`).
        // A name or value Node's http module will not send fails the step, in its words.
        let mut headers = HeaderMap::new();
        let parsed_headers_json: Option<Map<String, Value>> = match step
            .payload
            .get("headersJson")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw_json) => match serde_json::from_str::<Value>(raw_json) {
                Ok(Value::Object(map)) => Some(map),
                Ok(_) => {
                    return Err("Invalid headers JSON: headers must be a JSON object.".to_string());
                }
                Err(err) => return Err(format!("Invalid headers JSON: {err}")),
            },
            None => None,
        };
        let step_headers = step
            .payload
            .get("headers")
            .and_then(Value::as_object)
            .or(parsed_headers_json.as_ref());
        for (name, value) in step_headers.into_iter().flatten() {
            let values = header_values(value);
            if values.is_empty() {
                continue;
            }
            let header_name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| format!("Header name must be a valid HTTP token [\"{name}\"]"))?;
            // A later header of the same name replaces an earlier one.
            headers.remove(&header_name);
            for text in values {
                let header_value = HeaderValue::from_str(&text)
                    .map_err(|_| format!("Invalid character in header content [\"{name}\"]"))?;
                headers.append(header_name.clone(), header_value);
            }
        }

        // Node parses a body that is JSON, and axios sends an object or an
        // array as application/json unless the step names a content type.
        // The text goes as written rather than re-serialized, so its key
        // order stays the author's.
        let body = step.payload.get("body").and_then(Value::as_str);
        let is_json_payload = body
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
            .is_some_and(|parsed| parsed.is_object() || parsed.is_array());
        if is_json_payload && !headers.contains_key(http::header::CONTENT_TYPE) {
            headers.insert(
                http::header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
        }
        let body = body.map(|text| bytes::Bytes::from(text.to_owned()));

        let retry = RetryConfig {
            max_attempts: 1,
            request_timeout: Duration::from_millis(resolve_step_timeout_ms(step.timeout_in_ms)),
            max_response_bytes: HTTP_STEP_MAX_RESPONSE_BYTES,
            ..RetryConfig::default()
        };

        let resp = match send_pinned_request(
            &self.ssrf_policy,
            &retry,
            method,
            url_str,
            ips,
            headers,
            body,
        )
        .await
        {
            Ok(resp) => resp,
            // ResponseTooLarge.getMessage(HTTP_STEP_MAX_RESPONSE_BYTES).
            Err(HttpClientError::ResponseTooLarge { .. }) => {
                return Err("The answer was larger than 10\u{a0}MB, so it was not read.".to_string())
            }
            // The client's own words, which are not axios's.
            Err(err) => return Err(err.to_string()),
        };

        // The status line carries the status's standard reason phrase, where
        // Node shows the one the server sent: the client keeps no other.
        let output = truncate_step_output(&format!(
            "Status: {} {}\nHeaders: {}\nBody: {}",
            resp.status.as_u16(),
            resp.status.canonical_reason().unwrap_or_default(),
            describe_response_headers(&resp.headers),
            describe_response_body(&String::from_utf8_lossy(&resp.body)),
        ));
        let status = resp.status.as_u16();
        Ok(RunnerJobResult {
            success: (200..400).contains(&status),
            output,
            exit_code: None,
            error_message: (!(200..400).contains(&status)).then(|| format!("HTTP {status}")),
        })
    }
}

#[async_trait]
impl WorkerStepExecutor for DefaultWorkerStepExecutor {
    async fn execute_http_step(&self, step: &RunbookStep) -> RunnerJobResult {
        self.send_http_step(step)
            .await
            .unwrap_or_else(failed_step_result)
    }

    async fn execute_ai_step(
        &self,
        step: &RunbookStep,
        inputs: &Map<String, Value>,
    ) -> RunnerJobResult {
        let prompt = step
            .payload
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("");
        // AIStepExecutor.runAiStep's words for a step with no prompt.
        if prompt.trim().is_empty() {
            return failed_step_result(
                "AI step has no prompt configured. Edit the step and describe what the AI should do."
                    .to_string(),
            );
        }
        RunnerJobResult {
            success: true,
            output: json!({
                "status": "completed",
                "prompt": prompt,
                "inputKeys": inputs.keys().collect::<Vec<_>>(),
            })
            .to_string(),
            exit_code: None,
            error_message: None,
        }
    }
}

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

impl RunbookExecutionEngine {
    /// Creates a new engine with custom queue and worker step executor.
    pub fn new(
        queue: Arc<dyn RunbookQueueDispatcher>,
        worker_executor: Arc<dyn WorkerStepExecutor>,
    ) -> Self {
        Self {
            runbooks: RwLock::new(HashMap::new()),
            executions: RwLock::new(HashMap::new()),
            jobs: RwLock::new(HashMap::new()),
            linked_record_projects: RwLock::new(HashMap::new()),
            project_secrets: RwLock::new(HashMap::new()),
            runbook_variables: RwLock::new(HashMap::new()),
            audit_logs: RwLock::new(Vec::new()),
            runner_heartbeats: RwLock::new(HashMap::new()),
            job_claimers: RwLock::new(HashMap::new()),
            pg_store: RwLock::new(None),
            kill_switch: Arc::new(AiCommandKillSwitch::new()),
            ai_quotas: Arc::new(HourlyAiQuotaTracker::new()),
            queue,
            worker_executor,
        }
    }

    /// Creates a new engine backed by `InMemoryRunbookQueue` and `DefaultWorkerStepExecutor`.
    pub fn in_memory() -> (Self, Arc<InMemoryRunbookQueue>) {
        let queue = Arc::new(InMemoryRunbookQueue::new());
        let engine = Self::new(
            queue.clone(),
            Arc::new(DefaultWorkerStepExecutor::default()),
        );
        (engine, queue)
    }

    /// Attaches a [`PgRunbookStore`] to this engine so `start_execution` writes
    /// before enqueueing and `run_execution` detects cross-replica cancellations.
    pub fn with_pg_store(self, store: Arc<PgRunbookStore>) -> Self {
        *self.pg_store.write() = Some(store);
        self
    }

    /// Attaches or replaces the backing [`PgRunbookStore`] on a shared engine instance.
    pub fn set_pg_store(&self, store: Arc<PgRunbookStore>) {
        *self.pg_store.write() = Some(store);
    }

    fn attached_pg_store(&self) -> Option<Arc<PgRunbookStore>> {
        self.pg_store.read().clone()
    }

    /// Registers or updates a runbook definition.
    pub fn upsert_runbook(&self, runbook: Runbook) {
        self.runbooks.write().insert(runbook.id, runbook);
    }

    /// Reads a runbook by ID.
    pub fn get_runbook(&self, runbook_id: Uuid) -> Option<Runbook> {
        self.runbooks.read().get(&runbook_id).cloned()
    }

    /// Forgets a runbook that was deleted: nothing starts it from here any more.
    pub fn forget_runbook(&self, runbook_id: Uuid) {
        self.runbooks.write().remove(&runbook_id);
    }

    /// Registers ownership of a linked incident, alert, or scheduled maintenance record.
    pub fn register_linked_record(&self, record_id: Uuid, project_id: Uuid) {
        self.linked_record_projects
            .write()
            .insert(record_id, project_id);
    }

    /// Stores a project secret variable (resolved ONLY ephemerally at claim time for `Runbook` origin on non-k8s runners).
    pub fn set_project_secret(
        &self,
        project_id: Uuid,
        name: impl Into<String>,
        value: impl Into<String>,
    ) {
        self.project_secrets
            .write()
            .insert((project_id, name.into()), value.into());
    }

    /// Registers or updates a `RunbookVariable` record (global or runbook-scoped, plain or secret,
    /// with per-Runner ACLs) in the in-memory store.
    pub fn upsert_runbook_variable(&self, variable: RunbookVariableRecord) {
        self.runbook_variables.write().insert(variable.id, variable);
    }

    /// Returns all `RunbookVariable` records belonging to `project_id`.
    pub fn get_runbook_variables_for_project(
        &self,
        project_id: Uuid,
    ) -> Vec<RunbookVariableRecord> {
        self.runbook_variables
            .read()
            .values()
            .filter(|v| v.project_id == project_id)
            .cloned()
            .collect()
    }

    /// Resolves the `runbook_id` of `execution_id` when it belongs to `project_id`.
    pub fn get_execution_runbook_id(&self, execution_id: Uuid, project_id: Uuid) -> Option<Uuid> {
        self.executions
            .read()
            .get(&execution_id)
            .filter(|exec| exec.project_id == project_id)
            .map(|exec| exec.runbook_id)
    }

    /// Replaces the ephemeral secret values recorded on an in-flight job for server-side
    /// output double-redaction.
    pub fn set_job_resolved_secrets(&self, job_id: Uuid, secret_values: Vec<String>) {
        if let Some(job) = self.jobs.write().get_mut(&job_id) {
            job.resolved_secret_values = secret_values;
        }
    }

    /// Records a runner heartbeat timestamp for `Runner:UpdateLiveStatus`.
    pub fn record_runner_heartbeat(
        &self,
        runner_id: Uuid,
        now: DateTime<Utc>,
        status: RunnerConnectionStatus,
    ) {
        self.runner_heartbeats
            .write()
            .insert(runner_id, (now, status));
    }

    /// Reads a runner's live connection status.
    pub fn get_runner_status(&self, runner_id: Uuid) -> Option<RunnerConnectionStatus> {
        self.runner_heartbeats
            .read()
            .get(&runner_id)
            .map(|(_, s)| *s)
    }

    /// Reads an execution by ID.
    pub fn get_execution(&self, execution_id: Uuid) -> Option<RunbookExecution> {
        self.executions.read().get(&execution_id).cloned()
    }

    /// Inserts or updates a `RunbookExecution` (used when hydrating from PostgreSQL).
    pub fn upsert_execution(&self, execution: RunbookExecution) {
        self.executions.write().insert(execution.id, execution);
    }

    /// Reads a `RunnerJob` by ID.
    pub fn get_job(&self, job_id: Uuid) -> Option<RunnerJob> {
        self.jobs.read().get(&job_id).cloned()
    }

    /// Inserts or updates a `RunnerJob` and its optional claiming agent ID (used when
    /// hydrating from PostgreSQL).
    pub fn upsert_job(&self, job: RunnerJob, assigned_agent_id: Option<Uuid>) {
        let job_id = job.job_id;
        self.jobs.write().insert(job_id, job);
        if let Some(agent_id) = assigned_agent_id {
            self.job_claimers.write().insert(job_id, agent_id);
        }
    }

    /// Returns all `RunnerJob`s currently cached in the engine for `execution_id`.
    pub fn jobs_for_execution(&self, execution_id: Uuid) -> Vec<RunnerJob> {
        self.jobs
            .read()
            .values()
            .filter(|job| job.runbook_execution_id == Some(execution_id))
            .cloned()
            .collect()
    }

    /// Returns the agent ID currently recorded as holding `job_id`, if any.
    pub fn job_claimer(&self, job_id: Uuid) -> Option<Uuid> {
        self.job_claimers.read().get(&job_id).copied()
    }

    /// Lists all recorded audit entries.
    pub fn audit_logs(&self) -> Vec<RunbookAuditEntry> {
        self.audit_logs.read().clone()
    }

    /// Counts active runs started by webhook for a runbook (for `RUNBOOK_WEBHOOK_MAX_ACTIVE_RUNS`).
    pub fn count_active_webhook_runs(&self, runbook_id: Uuid) -> usize {
        self.executions
            .read()
            .values()
            .filter(|e| {
                e.runbook_id == runbook_id
                    && e.trigger_type == RunbookTriggerType::Webhook
                    && e.status.is_active()
            })
            .count()
    }

    /// Updates a runbook's webhook secret key and emits an audit log entry.
    pub fn set_webhook_secret(
        &self,
        runbook_id: Uuid,
        project_id: Uuid,
        new_secret: String,
        actor_user_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<String, EngineError> {
        let mut guard = self.runbooks.write();
        let rb = guard
            .get_mut(&runbook_id)
            .ok_or(EngineError::RunbookNotFound)?;
        if rb.project_id != project_id {
            return Err(EngineError::ProjectMismatch);
        }
        rb.webhook_secret_key = Some(new_secret.clone());
        drop(guard);

        self.record_audit(RunbookAuditEntry {
            timestamp: now,
            project_id,
            resource_id: runbook_id,
            actor_user_id,
            action: "runbook.webhook_secret.reset".to_string(),
            details: json!({ "rotated": true }),
        });
        Ok(new_secret)
    }

    /// Validates project ownership, inputs, and runbook state, then creates a `Scheduled`
    /// execution and dispatches it onto the `Runbook` queue.
    pub async fn start_execution(
        &self,
        req: StartRunbookRequest,
        now: DateTime<Utc>,
    ) -> Result<RunbookExecution, EngineError> {
        let runbook = self
            .runbooks
            .read()
            .get(&req.runbook_id)
            .cloned()
            .ok_or(EngineError::RunbookNotFound)?;

        if runbook.project_id != req.project_id {
            return Err(EngineError::ProjectMismatch);
        }
        if !runbook.is_enabled {
            return Err(EngineError::RunbookDisabled);
        }
        if runbook.steps.is_empty() {
            return Err(EngineError::NoSteps);
        }

        // Verify linked incident / alert / scheduled maintenance belongs to the same project.
        for linked_id in [req.incident_id, req.alert_id, req.scheduled_maintenance_id]
            .into_iter()
            .flatten()
        {
            let owner = self.linked_record_projects.read().get(&linked_id).copied();
            if owner != Some(req.project_id) {
                return Err(EngineError::ProjectMismatch);
            }
        }

        let inputs = validate_runbook_inputs(req.inputs_body.as_ref(), req.raw_body_len)
            .map_err(EngineError::InvalidInputs)?;

        let mut normalized_steps = move_approvals_before_their_steps(&runbook.steps);
        if normalized_steps.iter().any(|s| s.order.is_some()) {
            let mut indexed: Vec<(usize, RunbookStep)> =
                normalized_steps.into_iter().enumerate().collect();
            indexed.sort_by(|(ia, a), (ib, b)| {
                a.order
                    .unwrap_or(0)
                    .cmp(&b.order.unwrap_or(0))
                    .then_with(|| ia.cmp(ib))
            });
            normalized_steps = indexed.into_iter().map(|(_, s)| s).collect();
        }

        let step_executions = normalized_steps
            .into_iter()
            .map(|step| RunbookStepExecutionState {
                step,
                status: RunbookStepExecutionStatus::Pending,
                runner_job_id: None,
                output: None,
                structured_output: None,
                error_message: None,
                exit_code: None,
                note: None,
                started_at: None,
                completed_at: None,
                approved_at: None,
                approved_by_user_id: None,
                completed_by_user_id: None,
            })
            .collect();

        let execution = RunbookExecution {
            id: Uuid::new_v4(),
            project_id: req.project_id,
            runbook_id: runbook.id,
            runbook_name_snapshot: runbook.name,
            status: RunbookExecutionStatus::Scheduled,
            version: 1,
            step_executions,
            inputs,
            trigger_type: req.trigger_type,
            trigger_details: req.trigger_details,
            incident_id: req.incident_id,
            alert_id: req.alert_id,
            scheduled_maintenance_id: req.scheduled_maintenance_id,
            triggered_by_user_id: req.triggered_by_user_id,
            created_at: now,
            started_at: None,
            completed_at: None,
            next_look_at: None,
            stuck_after: None,
            status_message: None,
        };

        let pg_store = self.attached_pg_store();
        // Write the `RunbookExecution` row to PostgreSQL BEFORE enqueueing the
        // 1-attempt `Runbook:Execute` job so a fast worker on another replica
        // never claims the job before the row exists (#14460 Finding 7).
        if let Some(ref store) = pg_store {
            store
                .upsert_execution(&execution)
                .await
                .map_err(|err| EngineError::Storage(err.to_string()))?;
        }

        self.executions
            .write()
            .insert(execution.id, execution.clone());

        let enqueue_res = self
            .queue
            .enqueue(QueuedRunbookJob {
                runbook_execution_id: execution.id,
                delay: Duration::ZERO,
                idempotency_key: Some(format!("runbook-start-{}", execution.id)),
                enqueued_at: now,
            })
            .await;

        if let Err(err) = enqueue_res {
            self.executions.write().remove(&execution.id);
            if let Some(ref store) = pg_store {
                let mut failed = execution.clone();
                failed.status = RunbookExecutionStatus::Failed;
                failed.completed_at = Some(now);
                failed.status_message = Some(
                    "OneUptime could not queue this run, so none of its steps ran. Run the runbook again."
                        .to_string(),
                );
                failed.version += 1;
                if let Err(pg_err) = store.upsert_execution(&failed).await {
                    tracing::error!(
                        execution_id = %execution.id,
                        error = %pg_err,
                        "failed to mark RunbookExecution Failed after queue dispatch error"
                    );
                }
            }
            return Err(EngineError::QueueDispatchFailed(err));
        }

        self.record_audit(RunbookAuditEntry {
            timestamp: now,
            project_id: execution.project_id,
            resource_id: execution.id,
            actor_user_id: execution.triggered_by_user_id,
            action: "runbook.start".to_string(),
            details: json!({
                "runbookId": execution.runbook_id,
                "triggerType": execution.trigger_type.as_str(),
            }),
        });

        Ok(execution)
    }

    /// Enqueues a standalone AI-origin `RunnerJob` (remediation, investigation, or dry-run)
    /// enforcing `AiCommandKillSwitch` and per-project hourly AI command ceilings.
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_ai_job(
        &self,
        project_id: Uuid,
        origin: RunnerJobOrigin,
        step_type: RunbookStepType,
        quota_kind: AiCommandQuotaKind,
        step_id: String,
        script: String,
        payload: Value,
        runner_id: Option<Uuid>,
        kubernetes_ai_agent_id: Option<Uuid>,
        resource_ai_agent_id: Option<Uuid>,
        cluster_identifier: Option<String>,
        resource_identifier: Option<String>,
        timeout_in_ms: u64,
        now: DateTime<Utc>,
    ) -> Result<RunnerJob, EngineError> {
        self.kill_switch.check_allowed(project_id, origin)?;
        self.ai_quotas.try_consume(project_id, quota_kind, now)?;

        let job = RunnerJob {
            job_id: Uuid::new_v4(),
            project_id,
            runbook_execution_id: None,
            runner_id,
            kubernetes_ai_agent_id,
            resource_ai_agent_id,
            cluster_identifier,
            resource_identifier,
            origin,
            step_id,
            step_type,
            status: RunnerJobStatus::Pending,
            script,
            payload,
            // NEVER attach project secret variable references to AI-origin jobs.
            secret_variable_names: Vec::new(),
            external_mcp_server_id: None,
            inputs: Value::Object(Map::new()),
            trigger: None,
            timeout_in_ms: timeout_in_ms.clamp(1_000, MAX_CLAIM_TIMEOUT_MS),
            created_at: now,
            claimed_at: None,
            lease_expires_at: None,
            resolved_secret_values: Vec::new(),
            result: None,
        };
        self.jobs.write().insert(job.job_id, job.clone());
        Ok(job)
    }

    /// Non-blocking runbook execution tick (#12161).
    ///
    /// Executes worker-side steps directly and parks runner-side / resource-agent steps
    /// in `WaitingOnRunner` with `next_look_at` + `stuck_after` + delayed check-back job
    /// instead of holding a worker slot.
    ///
    /// The loop is Node's `RunRunbook.runExecution`: settled steps are walked
    /// past, each other step runs (or its job is looked at), and the first
    /// step that fails and may not fails the run, which then says which step
    /// failed and why (`markExecutionFailed`).
    pub async fn run_execution(
        &self,
        execution_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<RunbookExecution, EngineError> {
        // A run already ended, or none, is no pass to count.
        let counted = self
            .executions
            .read()
            .get(&execution_id)
            .is_some_and(|exec| !exec.status.is_terminal());
        let started = Instant::now();
        let mut ended_elsewhere = false;
        let passed = self
            .run_execution_pass(execution_id, now, &mut ended_elsewhere)
            .await;
        if let (true, Ok(exec)) = (counted, &passed) {
            count_execution_pass(exec, ended_elsewhere, started);
        }
        passed
    }

    /// One pass of [`Self::run_execution`]; `ended_elsewhere` is set when it stops because
    /// another process ended the run (`hasReachedTerminalState`).
    async fn run_execution_pass(
        &self,
        execution_id: Uuid,
        now: DateTime<Utc>,
        ended_elsewhere: &mut bool,
    ) -> Result<RunbookExecution, EngineError> {
        let mut exec = self
            .executions
            .read()
            .get(&execution_id)
            .cloned()
            .ok_or(EngineError::ExecutionNotFound)?;

        if exec.status.is_terminal() {
            return Ok(exec);
        }

        if exec.started_at.is_none() {
            exec.started_at = Some(now);
        }
        exec.status = RunbookExecutionStatus::Running;
        exec.stuck_after = Some(now + ChronoDuration::minutes(10));

        for idx in 0..exec.step_executions.len() {
            let step = exec.step_executions[idx].step.clone();
            // A settled step is walked past; a failed one, like one that
            // fails now, is weighed below.
            if !exec.step_executions[idx].status.is_settled() {
                // Check before starting the step whether another process (e.g. an API
                // replica handling Cancel) already ended this execution in PostgreSQL.
                if let Some(ended) = self.ended_execution_live(execution_id).await {
                    *ended_elsewhere = true;
                    return Ok(ended);
                }

                // Already waiting for operator approval (or manual action), or requires
                // approval before running and has not been approved yet.
                if exec.step_executions[idx].status
                    == RunbookStepExecutionStatus::WaitingForManualStep
                    || is_approval_needed_before_running(&exec.step_executions[idx])
                {
                    exec.step_executions[idx].status =
                        RunbookStepExecutionStatus::WaitingForManualStep;
                    if exec.step_executions[idx].started_at.is_none() {
                        exec.step_executions[idx].started_at = Some(now);
                    }
                    count_step(step.step_type, "waiting", Instant::now());
                    exec.status = RunbookExecutionStatus::WaitingForManualStep;
                    exec.next_look_at = None;
                    exec.stuck_after = None;
                    exec.version += 1;
                    self.executions.write().insert(exec.id, exec.clone());
                    return Ok(exec);
                }

                // Each step is timed from when this pass takes it up, as Node timed it.
                let step_started = Instant::now();
                let result = match step.step_type {
                    RunbookStepType::Manual => {
                        exec.step_executions[idx].status =
                            RunbookStepExecutionStatus::WaitingForManualStep;
                        if exec.step_executions[idx].started_at.is_none() {
                            exec.step_executions[idx].started_at = Some(now);
                        }
                        count_step(step.step_type, "waiting", step_started);
                        exec.status = RunbookExecutionStatus::WaitingForManualStep;
                        exec.next_look_at = None;
                        exec.stuck_after = None;
                        exec.version += 1;
                        self.executions.write().insert(exec.id, exec.clone());
                        return Ok(exec);
                    }
                    RunbookStepType::HttpRequest | RunbookStepType::Ai => {
                        exec.step_executions[idx].status = RunbookStepExecutionStatus::Running;
                        exec.step_executions[idx].started_at = Some(now);
                        let result = if step.step_type == RunbookStepType::HttpRequest {
                            self.worker_executor.execute_http_step(&step).await
                        } else {
                            let ai_ctx = AiStepExecutionContext {
                                project_id: exec.project_id,
                                runbook_id: exec.runbook_id,
                                execution_id: exec.id,
                                runbook_name: &exec.runbook_name_snapshot,
                                incident_id: exec.incident_id,
                                alert_id: exec.alert_id,
                                scheduled_maintenance_id: exec.scheduled_maintenance_id,
                                triggered_by_user_id: exec.triggered_by_user_id,
                                previous_steps: &exec.step_executions[..idx],
                            };
                            self.worker_executor
                                .execute_ai_step_with_context(&ai_ctx, &step, &exec.inputs)
                                .await
                        };
                        // A run cancelled while its step ran keeps its end:
                        // the result is not recorded and nothing more runs
                        // (runExecution's hasReachedTerminalState).
                        if let Some(ended) = self.ended_execution_live(execution_id).await {
                            *ended_elsewhere = true;
                            return Ok(ended);
                        }
                        result
                    }
                    // A script step with nothing to run is done at once,
                    // sending nothing (dispatchToAgent's isNoOp).
                    RunbookStepType::JavaScript | RunbookStepType::Bash
                        if step.script.is_empty() =>
                    {
                        RunnerJobResult {
                            success: true,
                            output: String::new(),
                            exit_code: None,
                            error_message: None,
                        }
                    }
                    RunbookStepType::JavaScript
                    | RunbookStepType::Bash
                    | RunbookStepType::Ssh
                    | RunbookStepType::Kubernetes
                    | RunbookStepType::Kubectl
                    | RunbookStepType::McpProxy
                    | RunbookStepType::ResourceCommand => {
                        let claim_timeout_ms = clamp_claim_timeout_ms(step.claim_timeout_ms);
                        match self.look_at_step_job(
                            exec.id,
                            &step.id,
                            exec.step_executions[idx].runner_job_id,
                            exec.next_look_at,
                            claim_timeout_ms,
                            now,
                        ) {
                            StepJobLook::Finished(result) => result,
                            StepJobLook::Unclaimed => {
                                // Still within claim window: remain parked without blocking.
                                count_step(step.step_type, "waiting", step_started);
                                exec.status = RunbookExecutionStatus::WaitingOnRunner;
                                exec.version += 1;
                                self.executions.write().insert(exec.id, exec.clone());
                                return Ok(exec);
                            }
                            StepJobLook::Held => {
                                // Claimed or Running: re-schedule check-back and stay parked.
                                count_step(step.step_type, "waiting", step_started);
                                exec.status = RunbookExecutionStatus::WaitingOnRunner;
                                exec.next_look_at =
                                    Some(now + ChronoDuration::milliseconds(JOB_LEASE_MS as i64));
                                exec.version += 1;
                                self.executions.write().insert(exec.id, exec.clone());
                                let _ = self
                                    .queue
                                    .enqueue(QueuedRunbookJob {
                                        runbook_execution_id: exec.id,
                                        delay: Duration::from_millis(JOB_LEASE_MS),
                                        idempotency_key: Some(format!(
                                            "runbook-check-{}-{}",
                                            exec.id, exec.version
                                        )),
                                        enqueued_at: now,
                                    })
                                    .await;
                                return Ok(exec);
                            }
                            StepJobLook::Send => {
                                if let Some(ended) = self.ended_execution_live(execution_id).await {
                                    *ended_elsewhere = true;
                                    return Ok(ended);
                                }
                                let uses_runner = step.step_type
                                    != RunbookStepType::ResourceCommand
                                    && !(step.step_type == RunbookStepType::Kubectl
                                        && step.cluster_identifier.is_some());
                                let mut effective_runner_id = step.runner_id;
                                if uses_runner {
                                    if let Some(store) = self.attached_pg_store() {
                                        match store
                                            .resolve_step_runner(
                                                exec.project_id,
                                                step.step_type,
                                                step.runner_id,
                                            )
                                            .await
                                        {
                                            Ok(StepRunnerResolution::Custom(rid)) => {
                                                effective_runner_id = Some(rid);
                                            }
                                            Ok(StepRunnerResolution::Global) => {
                                                effective_runner_id = None;
                                            }
                                            Ok(StepRunnerResolution::Refused(msg)) => {
                                                record_step_result(
                                                    &mut exec.step_executions[idx],
                                                    failed_step_result(msg),
                                                    now,
                                                    step_started,
                                                );
                                                if !step.continue_on_error {
                                                    break;
                                                }
                                                continue;
                                            }
                                            Err(err) => {
                                                tracing::error!(
                                                    execution_id = %exec.id,
                                                    error = %err,
                                                    "failed to resolve runner choice in PostgreSQL"
                                                );
                                                record_step_result(
                                                    &mut exec.step_executions[idx],
                                                    failed_step_result(format!(
                                                        "Failed to resolve Runner for step: {err}"
                                                    )),
                                                    now,
                                                    step_started,
                                                );
                                                if !step.continue_on_error {
                                                    break;
                                                }
                                                continue;
                                            }
                                        }
                                    }
                                }
                                let parked = self
                                    .send_step_job(
                                        exec,
                                        idx,
                                        effective_runner_id,
                                        claim_timeout_ms,
                                        now,
                                    )
                                    .await;
                                count_step(step.step_type, "waiting", step_started);
                                return Ok(parked);
                            }
                        }
                    }
                };
                record_step_result(&mut exec.step_executions[idx], result, now, step_started);
                // Legacy pre-migration run whose step snapshot still holds `requireApproval`
                // pauses after the step runs until an operator approves continuing.
                if exec.step_executions[idx].status == RunbookStepExecutionStatus::Completed
                    && has_approval_after_step(&step)
                    && !step_requires_approval_before_running(&step)
                    && exec.step_executions[idx].approved_at.is_none()
                {
                    exec.step_executions[idx].status =
                        RunbookStepExecutionStatus::WaitingForManualStep;
                    exec.status = RunbookExecutionStatus::WaitingForManualStep;
                    exec.next_look_at = None;
                    exec.stuck_after = None;
                    exec.version += 1;
                    self.executions.write().insert(exec.id, exec.clone());
                    return Ok(exec);
                }
            }
            if exec.step_executions[idx].status == RunbookStepExecutionStatus::Failed
                && !step.continue_on_error
            {
                break;
            }
        }

        // Re-check terminal state before finalizing across replicas so a concurrent
        // Cancel is never overwritten with Completed or Failed.
        if let Some(ended) = self.ended_execution_live(execution_id).await {
            *ended_elsewhere = true;
            return Ok(ended);
        }

        // Node's markExecutionFailed, or markExecutionCompleted when every
        // step is settled.
        if let Some(reason) = failure_reason(&exec) {
            exec.status = RunbookExecutionStatus::Failed;
            exec.status_message = Some(reason);
        } else {
            exec.status = RunbookExecutionStatus::Completed;
        }
        exec.completed_at = Some(now);
        exec.next_look_at = None;
        exec.stuck_after = None;
        exec.version += 1;
        self.executions.write().insert(exec.id, exec.clone());
        Ok(exec)
    }

    /// The run as stored, if it has ended in memory.
    fn ended_execution(&self, execution_id: Uuid) -> Option<RunbookExecution> {
        self.executions
            .read()
            .get(&execution_id)
            .filter(|exec| exec.status.is_terminal())
            .cloned()
    }

    /// Checks both local memory and PostgreSQL (when attached) for a terminal status
    /// so a Cancel issued on another replica stops this worker immediately (#14460 Finding 7).
    async fn ended_execution_live(&self, execution_id: Uuid) -> Option<RunbookExecution> {
        if let Some(ended) = self.ended_execution(execution_id) {
            return Some(ended);
        }
        let store = self.attached_pg_store()?;
        match store.get_execution_status(execution_id).await {
            Ok(Some(status)) if status.is_terminal() => {
                match store.get_execution(execution_id).await {
                    Ok(Some(pg_exec)) => {
                        self.executions.write().insert(pg_exec.id, pg_exec.clone());
                        Some(pg_exec)
                    }
                    Ok(None) => None,
                    Err(err) => {
                        tracing::error!(
                            execution_id = %execution_id,
                            error = %err,
                            "failed to reload terminal RunbookExecution from PostgreSQL"
                        );
                        let mut fallback = self.executions.read().get(&execution_id).cloned()?;
                        fallback.status = status;
                        self.executions
                            .write()
                            .insert(fallback.id, fallback.clone());
                        Some(fallback)
                    }
                }
            }
            Ok(_) => None,
            Err(err) => {
                tracing::warn!(
                    execution_id = %execution_id,
                    error = %err,
                    "failed to check RunbookExecution status in PostgreSQL"
                );
                None
            }
        }
    }

    /// What the job a runner-side step sent says now (#12161), as Node's
    /// dispatchToAgent reads the job a step already has. No job - none sent
    /// yet, or its record gone, where Node finds no latest job for the step
    /// - means one is to be sent.
    fn look_at_step_job(
        &self,
        execution_id: Uuid,
        step_id: &str,
        job_id: Option<Uuid>,
        claim_deadline: Option<DateTime<Utc>>,
        claim_timeout_ms: u64,
        now: DateTime<Utc>,
    ) -> StepJobLook {
        let mut jobs = self.jobs.write();
        let resolved_id = job_id.or_else(|| {
            jobs.values()
                .filter(|j| j.runbook_execution_id == Some(execution_id) && j.step_id == step_id)
                .max_by_key(|j| (j.created_at, j.job_id))
                .map(|j| j.job_id)
        });
        let Some(job) = resolved_id.and_then(|id| jobs.get_mut(&id)) else {
            return StepJobLook::Send;
        };
        if job.status.is_terminal() {
            return StepJobLook::Finished(step_result_of_job(job));
        }
        if job.status != RunnerJobStatus::Pending {
            return StepJobLook::Held;
        }
        if !claim_deadline.is_some_and(|deadline| now >= deadline) {
            return StepJobLook::Unclaimed;
        }
        let msg = unclaimed_step_message(job, claim_timeout_ms);
        job.status = RunnerJobStatus::TimedOut;
        job.result = Some(failed_step_result(msg.clone()));
        StepJobLook::Finished(failed_step_result(msg))
    }

    /// Parks the run on a new job for its runner-side step (#12161): a
    /// Pending `RunnerJob` and a delayed check-back on the `Runbook` queue.
    async fn send_step_job(
        &self,
        mut exec: RunbookExecution,
        idx: usize,
        effective_runner_id: Option<Uuid>,
        claim_timeout_ms: u64,
        now: DateTime<Utc>,
    ) -> RunbookExecution {
        let step = &exec.step_executions[idx].step;
        // A job no Runner of the project's own is named for goes to the
        // global Runners, which run a step for five minutes at most (Node's
        // clampGlobalRunnerExecutionTimeoutInMs).
        let step_timeout_ms = if runs_on_global_runner(effective_runner_id, step.step_type) {
            resolve_step_timeout_ms(step.timeout_in_ms).min(GLOBAL_RUNNER_MAX_STEP_TIMEOUT_MS)
        } else {
            resolve_step_timeout_ms(step.timeout_in_ms)
        };
        let job = RunnerJob {
            job_id: Uuid::new_v4(),
            project_id: exec.project_id,
            runbook_execution_id: Some(exec.id),
            runner_id: effective_runner_id,
            kubernetes_ai_agent_id: None,
            resource_ai_agent_id: step.resource_ai_agent_id,
            cluster_identifier: step.cluster_identifier.clone(),
            resource_identifier: step.resource_identifier.clone(),
            origin: RunnerJobOrigin::Runbook,
            step_id: step.id.clone(),
            step_type: step.step_type,
            status: RunnerJobStatus::Pending,
            script: step.script.clone(),
            payload: step.payload.clone(),
            secret_variable_names: step.secret_variable_names.clone(),
            external_mcp_server_id: step.external_mcp_server_id,
            inputs: Value::Object(exec.inputs.clone()),
            trigger: Some(exec.trigger_type.as_str().to_string()),
            timeout_in_ms: step_timeout_ms,
            created_at: now,
            claimed_at: None,
            lease_expires_at: None,
            resolved_secret_values: Vec::new(),
            result: None,
        };
        let job_id = job.job_id;
        self.jobs.write().insert(job_id, job);

        let next_look_at = now + ChronoDuration::milliseconds(claim_timeout_ms as i64);
        let stuck_after = now
            + ChronoDuration::milliseconds(
                (claim_timeout_ms
                    .saturating_add(step_timeout_ms)
                    .saturating_add(60_000)) as i64,
            );

        exec.step_executions[idx].status = RunbookStepExecutionStatus::WaitingOnRunner;
        exec.step_executions[idx].runner_job_id = Some(job_id);
        exec.step_executions[idx].started_at = Some(now);
        exec.status = RunbookExecutionStatus::WaitingOnRunner;
        exec.next_look_at = Some(next_look_at);
        exec.stuck_after = Some(stuck_after);
        exec.version += 1;
        self.executions.write().insert(exec.id, exec.clone());

        let _ = self
            .queue
            .enqueue(QueuedRunbookJob {
                runbook_execution_id: exec.id,
                delay: Duration::from_millis(claim_timeout_ms),
                idempotency_key: Some(format!("runbook-park-{job_id}")),
                enqueued_at: now,
            })
            .await;
        exec
    }

    /// Optimistic CAS transition for operator Complete / Skip on a `WaitingForManualStep`
    /// execution. Rolls back state & version cleanly if queue dispatch fails.
    #[allow(clippy::too_many_arguments)]
    pub async fn complete_or_skip_manual_step(
        &self,
        execution_id: Uuid,
        project_id: Uuid,
        step_id: &str,
        action: ManualStepAction,
        expected_version: Option<u64>,
        actor_user_id: Option<Uuid>,
        note: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<RunbookExecution, EngineError> {
        let previous = {
            let mut guard = self.executions.write();
            let exec = guard
                .get_mut(&execution_id)
                .ok_or(EngineError::ExecutionNotFound)?;

            if exec.project_id != project_id {
                return Err(EngineError::ProjectMismatch);
            }
            if exec.status != RunbookExecutionStatus::WaitingForManualStep {
                return Err(EngineError::Conflict(format!(
                    "execution is {:?}, expected WaitingForManualStep",
                    exec.status
                )));
            }
            if let Some(ver) = expected_version {
                if exec.version != ver {
                    return Err(EngineError::Conflict(format!(
                        "optimistic CAS version mismatch: expected {ver}, actual {}",
                        exec.version
                    )));
                }
            }

            let step_idx = exec
                .step_executions
                .iter()
                .position(|s| s.step.id == step_id)
                .ok_or(EngineError::StepNotFound)?;

            let awaiting_idx = exec
                .step_executions
                .iter()
                .position(|s| s.status == RunbookStepExecutionStatus::WaitingForManualStep);

            let resumes_execution = if awaiting_idx == Some(step_idx) {
                true
            } else if action == ManualStepAction::Skip
                && awaiting_idx.is_some_and(|await_i| step_idx > await_i)
                && exec.step_executions[step_idx].status == RunbookStepExecutionStatus::Pending
                && !is_step_a_stop_for_a_person(&exec.step_executions[step_idx].step)
            {
                false
            } else {
                return Err(EngineError::Conflict(format!(
                    "step `{step_id}` is {:?}, not WaitingForManualStep",
                    exec.step_executions[step_idx].status
                )));
            };

            let snapshot = exec.clone();
            let step_state = &mut exec.step_executions[step_idx];
            if action == ManualStepAction::Complete
                && get_runbook_step_wait(step_state) == Some(RunbookStepWait::ApprovalToRun)
            {
                step_state.status = RunbookStepExecutionStatus::Pending;
                step_state.approved_at = Some(now);
                step_state.approved_by_user_id = actor_user_id;
            } else {
                step_state.status = match action {
                    ManualStepAction::Complete => RunbookStepExecutionStatus::Completed,
                    ManualStepAction::Skip => RunbookStepExecutionStatus::Skipped,
                };
                step_state.completed_at = Some(now);
                step_state.completed_by_user_id = actor_user_id;
            }
            step_state.note = note.clone();
            if resumes_execution {
                // Handed back to the queue: Scheduled until a worker picks it up
                // (Node's advanceStep), so a lost resume job is requeued.
                exec.status = RunbookExecutionStatus::Scheduled;
            }
            exec.version += 1;
            (snapshot, exec.clone(), resumes_execution)
        };

        let (before, after, resumes_execution) = previous;

        // Persist the updated step state to PostgreSQL BEFORE enqueueing the
        // resume job so a fast worker never reads stale WaitingForManualStep state.
        let pg_store = self.attached_pg_store();
        if let Some(ref store) = pg_store {
            match store.upsert_execution_if_active(&after).await {
                Ok(true) => {}
                Ok(false) => {
                    self.executions.write().insert(execution_id, before);
                    return Err(EngineError::Conflict(
                        "execution is already terminal".to_string(),
                    ));
                }
                Err(err) => {
                    self.executions.write().insert(execution_id, before);
                    return Err(EngineError::Storage(err.to_string()));
                }
            }
        }

        // Enqueue resume job only when advancing the step the run was paused on;
        // rollback execution CAS state atomically on dispatch failure!
        if resumes_execution {
            if let Err(err) = self
                .queue
                .enqueue(QueuedRunbookJob {
                    runbook_execution_id: execution_id,
                    delay: Duration::ZERO,
                    idempotency_key: Some(format!(
                        "manual-resume-{execution_id}-{}",
                        after.version
                    )),
                    enqueued_at: now,
                })
                .await
            {
                self.executions.write().insert(execution_id, before.clone());
                if let Some(ref store) = pg_store {
                    if let Err(pg_err) = store.upsert_execution_if_active(&before).await {
                        tracing::error!(
                            execution_id = %execution_id,
                            error = %pg_err,
                            "failed to roll back RunbookExecution in PostgreSQL after resume enqueue failure"
                        );
                    }
                }
                return Err(EngineError::QueueDispatchFailed(err));
            }
        }

        let audit_action = match action {
            ManualStepAction::Complete => "runbook.step.complete",
            ManualStepAction::Skip => "runbook.step.skip",
        };
        self.record_audit(RunbookAuditEntry {
            timestamp: now,
            project_id,
            resource_id: execution_id,
            actor_user_id,
            action: audit_action.to_string(),
            details: json!({
                "stepId": step_id,
                "note": note,
                "version": after.version,
            }),
        });

        Ok(after)
    }

    /// Cancels an active runbook execution and all of its non-terminal `RunnerJob`s.
    pub fn cancel_execution(
        &self,
        execution_id: Uuid,
        project_id: Uuid,
        actor_user_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<RunbookExecution, EngineError> {
        let (updated, cancelled_jobs) = {
            let mut guard = self.executions.write();
            let exec = guard
                .get_mut(&execution_id)
                .ok_or(EngineError::ExecutionNotFound)?;
            if exec.project_id != project_id {
                return Err(EngineError::ProjectMismatch);
            }
            if exec.status.is_terminal() {
                return Err(EngineError::Conflict(format!(
                    "execution is already terminal ({:?})",
                    exec.status
                )));
            }
            exec.status = RunbookExecutionStatus::Cancelled;
            exec.completed_at = Some(now);
            exec.next_look_at = None;
            exec.stuck_after = None;
            exec.status_message = Some("Execution cancelled by operator.".to_string());
            for step_exec in &mut exec.step_executions {
                if !step_exec.status.is_settled() {
                    step_exec.status = RunbookStepExecutionStatus::Cancelled;
                    step_exec.completed_at = Some(now);
                }
            }
            exec.version += 1;
            // Its jobs are cancelled before the run's lock is let go, so no
            // agent finds a cancelled run whose job it may still run.
            (exec.clone(), self.cancel_jobs_for_execution(execution_id))
        };

        self.record_audit(RunbookAuditEntry {
            timestamp: now,
            project_id,
            resource_id: execution_id,
            actor_user_id,
            action: "runbook.cancel".to_string(),
            details: json!({ "cancelledJobs": cancelled_jobs }),
        });

        Ok(updated)
    }

    /// Cancels all non-terminal `RunnerJob`s associated with `execution_id`.
    pub fn cancel_jobs_for_execution(&self, execution_id: Uuid) -> usize {
        let mut count = 0;
        let mut guard = self.jobs.write();
        for job in guard.values_mut() {
            if job.runbook_execution_id == Some(execution_id) && !job.status.is_terminal() {
                job.status = RunnerJobStatus::Cancelled;
                job.result = Some(RunnerJobResult {
                    success: false,
                    output: String::new(),
                    exit_code: None,
                    error_message: Some("Runbook execution was cancelled.".to_string()),
                });
                count += 1;
            }
        }
        count
    }

    /// Atomically claims the next eligible `Pending` `RunnerJob` (`FOR UPDATE SKIP LOCKED`
    /// semantics) for a Runner, setting a 30s lease (`JOB_LEASE_MS`), checking
    /// `AiCommandKillSwitch`, and resolving ephemeral runbook secrets ONLY at claim time.
    #[allow(clippy::too_many_arguments)]
    pub fn claim_next_runner_job(
        &self,
        runner_id: Uuid,
        is_global_runner: bool,
        is_kubernetes_agent: bool,
        allowed_origins: &[RunnerJobOrigin],
        allowed_step_types: &[RunbookStepType],
        cluster_identifier: Option<&str>,
        now: DateTime<Utc>,
    ) -> Option<(RunnerJob, ResolvedJobSecrets)> {
        let mut guard = self.jobs.write();

        // Pick oldest Pending job matching targeting, origin, step type, and cluster.
        let mut candidates: Vec<&mut RunnerJob> = guard
            .values_mut()
            .filter(|j| {
                if j.status != RunnerJobStatus::Pending {
                    return false;
                }
                if !allowed_origins.contains(&j.origin)
                    || !allowed_step_types.contains(&j.step_type)
                {
                    return false;
                }
                if is_global_runner {
                    if j.runner_id.is_some() && j.runner_id != Some(runner_id) {
                        return false;
                    }
                    if !j.step_type.is_global_runner_allowed() || j.origin.is_ai_origin() {
                        return false;
                    }
                } else if j.runner_id != Some(runner_id) {
                    return false;
                }
                // Not yet Node's: a kubectl job with no cluster goes to any
                // Runner that asks, and one of another cluster is left for
                // the next; Node fails both at claim (RunnerIngress).
                if j.step_type == RunbookStepType::Kubectl {
                    if let Some(job_cluster) = j.cluster_identifier.as_deref() {
                        if cluster_identifier != Some(job_cluster) {
                            return false;
                        }
                    }
                }
                true
            })
            .collect();

        candidates.sort_by_key(|j| (j.created_at, j.job_id));

        for job in candidates {
            if self.refuse_claim_if_ai_off(job) {
                continue;
            }

            job.status = RunnerJobStatus::Claimed;
            job.claimed_at = Some(now);
            job.lease_expires_at = Some(now + ChronoDuration::milliseconds(JOB_LEASE_MS as i64));
            self.job_claimers.write().insert(job.job_id, runner_id);

            let resolved = self.resolve_secrets_for_claim(job, is_kubernetes_agent);
            job.resolved_secret_values = resolved.secret_values.clone();
            return Some((job.clone(), resolved));
        }

        None
    }

    /// Atomically claims the next eligible `Pending` job for a dedicated Kubernetes AI agent
    /// or Resource AI agent. NEVER resolves project secrets.
    pub fn claim_next_dedicated_ai_agent_job(
        &self,
        agent_id: Uuid,
        is_kubernetes_ai_agent: bool,
        expected_identifier: &str,
        now: DateTime<Utc>,
    ) -> Option<RunnerJob> {
        let mut guard = self.jobs.write();
        let mut candidates: Vec<&mut RunnerJob> = guard
            .values_mut()
            .filter(|j| {
                if j.status != RunnerJobStatus::Pending {
                    return false;
                }
                if is_kubernetes_ai_agent {
                    j.kubernetes_ai_agent_id == Some(agent_id)
                        && j.step_type == RunbookStepType::Kubectl
                        && j.cluster_identifier.as_deref() == Some(expected_identifier)
                } else {
                    j.resource_ai_agent_id == Some(agent_id)
                        && j.step_type == RunbookStepType::ResourceCommand
                        && j.resource_identifier.as_deref() == Some(expected_identifier)
                }
            })
            .collect();
        candidates.sort_by_key(|j| (j.created_at, j.job_id));

        for job in candidates {
            if self.refuse_claim_if_ai_off(job) {
                continue;
            }
            job.status = RunnerJobStatus::Claimed;
            job.claimed_at = Some(now);
            job.lease_expires_at = Some(now + ChronoDuration::milliseconds(JOB_LEASE_MS as i64));
            self.job_claimers.write().insert(job.job_id, agent_id);
            // AI agents NEVER receive project secrets.
            job.resolved_secret_values.clear();
            return Some(job.clone());
        }
        None
    }

    /// Whether `agent_id` holds the job: the agent that claimed it, as
    /// Node's `assignedAgentId`. A job no agent has claimed yet is held to
    /// the agent it was meant for - which, for one with no Runner of a
    /// project's own, is any.
    fn holds_job(&self, job: &RunnerJob, agent_id: Uuid) -> bool {
        match self.job_claimers.read().get(&job.job_id) {
            Some(claimer) => *claimer == agent_id,
            None => {
                job.runner_id == Some(agent_id)
                    || job.kubernetes_ai_agent_id == Some(agent_id)
                    || job.resource_ai_agent_id == Some(agent_id)
                    || job.runner_id.is_none()
            }
        }
    }

    /// The AI command kill switch, read as a job leaves OneUptime (Node's
    /// `AiCommandKillSwitch.getClaimRefusal`): an AI command whose project
    /// turned OneUptime AI off since it was queued is failed with why -
    /// never left pending to be claimed again, never served - and the claim
    /// looks at the next job. Returns whether the job was refused.
    fn refuse_claim_if_ai_off(&self, job: &mut RunnerJob) -> bool {
        if self
            .kill_switch
            .check_allowed(job.project_id, job.origin)
            .is_ok()
        {
            return false;
        }
        job.status = RunnerJobStatus::Failed;
        job.result = Some(failed_step_result(
            AI_COMMANDS_OFF_CLAIM_MESSAGE.to_string(),
        ));
        true
    }

    /// Resolves ephemeral runbook secrets ONLY at claim time.
    ///
    /// CRITICAL SECURITY INVARIANT:
    /// - NEVER resolves project secrets for `AiRemediation` or `AiInvestigation` origin jobs.
    /// - NEVER resolves project secrets for `is_kubernetes_agent == true` runners.
    pub fn resolve_secrets_for_claim(
        &self,
        job: &RunnerJob,
        is_kubernetes_agent: bool,
    ) -> ResolvedJobSecrets {
        if job.origin.is_ai_origin() || is_kubernetes_agent || job.secret_variable_names.is_empty()
        {
            return ResolvedJobSecrets {
                script: job.script.clone(),
                payload: job.payload.clone(),
                secret_values: Vec::new(),
            };
        }

        // Not yet Node's (RunbookJobVariables): its variables are written
        // `{{global.variables.X}}` / `{{local.variables.X}}`, and a step that
        // names one it may not have is failed at claim, not handed over
        // with the placeholder left in.
        let secrets_map = self.project_secrets.read();
        let mut resolved_pairs: Vec<(String, String)> = Vec::new();
        for name in &job.secret_variable_names {
            if let Some(val) = secrets_map.get(&(job.project_id, name.clone())) {
                resolved_pairs.push((name.clone(), val.clone()));
            }
        }
        drop(secrets_map);

        let mut script = job.script.clone();
        let mut payload = job.payload.clone();
        let mut secret_values = Vec::new();
        for (name, val) in resolved_pairs {
            let needle = format!("{{{{variables.{name}}}}}");
            script = script.replace(&needle, &val);
            substitute_json_strings(&mut payload, &needle, &val);
            if !val.is_empty() {
                secret_values.push(val);
            }
        }

        ResolvedJobSecrets {
            script,
            payload,
            secret_values,
        }
    }

    /// Renews a claimed/running job's 30s lease.
    /// Returns `Ok(Some(stop_reason))` if the AI kill switch tripped; returns
    /// `Err(EngineError::ExecutionNotFound)` if the job is missing, belongs to another agent,
    /// is terminal - cancelled with its run, say - or its lease already expired (caller
    /// responds `404`).
    pub fn heartbeat_job(
        &self,
        job_id: Uuid,
        owner_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, EngineError> {
        let mut guard = self.jobs.write();
        let job = guard
            .get_mut(&job_id)
            .ok_or(EngineError::ExecutionNotFound)?;

        if !self.holds_job(job, owner_id)
            || job.status.is_terminal()
            || job.status == RunnerJobStatus::Pending
        {
            return Err(EngineError::ExecutionNotFound);
        }
        if job
            .lease_expires_at
            .is_some_and(|expires_at| now > expires_at)
        {
            job.status = RunnerJobStatus::TimedOut;
            return Err(EngineError::ExecutionNotFound);
        }

        job.status = RunnerJobStatus::Running;
        job.lease_expires_at = Some(now + ChronoDuration::milliseconds(JOB_LEASE_MS as i64));

        // The AI command kill switch, read again while the agent holds the
        // job (Node's AiCommandKillSwitch.getStopReason). A cancelled run
        // needs no check of its own: its jobs are cancelled with it, so
        // their heartbeats are refused.
        Ok(self
            .kill_switch
            .check_allowed(job.project_id, job.origin)
            .err()
            .map(|_| AI_COMMANDS_OFF_STOP_MESSAGE.to_string()))
    }

    /// Records a job's terminal result with server-side double-redaction of `secret_values`
    /// and `runner_key`, then immediately enqueues a zero-delay wake job for any parent
    /// `RunbookExecution`.
    pub async fn submit_job_result(
        &self,
        job_id: Uuid,
        owner_id: Uuid,
        runner_key: Option<&str>,
        mut result: RunnerJobResult,
        now: DateTime<Utc>,
    ) -> Result<bool, EngineError> {
        let parent_exec_id = {
            let mut guard = self.jobs.write();
            let job = guard
                .get_mut(&job_id)
                .ok_or(EngineError::ExecutionNotFound)?;
            if !self.holds_job(job, owner_id) {
                return Err(EngineError::ExecutionNotFound);
            }
            if job.status.is_terminal() || job.status == RunnerJobStatus::Pending {
                return Ok(false);
            }

            // Server-side second pass of double-redaction invariant, as
            // Node's RunnerIngress.submitJobResult and RunnerJobService
            // .submitResult do it: the secrets the job was handed and the
            // Runner key the result is sent with, hidden by redactSecretValues.
            let hidden: Vec<String> = job
                .resolved_secret_values
                .iter()
                .cloned()
                .chain(runner_key.map(str::to_string))
                .collect();
            result.output = redact_secret_values(&storable_text(&result.output), &hidden);
            result.error_message = result
                .error_message
                .as_deref()
                .map(|m| redact_secret_values(&storable_text(m), &hidden));

            job.status = if result.success {
                RunnerJobStatus::Completed
            } else {
                RunnerJobStatus::Failed
            };
            job.result = Some(result);
            job.lease_expires_at = None;
            job.resolved_secret_values.clear();
            job.runbook_execution_id
        };

        if let Some(exec_id) = parent_exec_id {
            let _ = self
                .queue
                .enqueue(QueuedRunbookJob {
                    runbook_execution_id: exec_id,
                    delay: Duration::ZERO,
                    idempotency_key: Some(format!("runbook-wake-{job_id}")),
                    enqueued_at: now,
                })
                .await;
        }

        Ok(true)
    }

    // ========================================================================
    // Recovery Sweepers (4 Crons)
    // ========================================================================

    /// `Runbook:StartScheduledRuns` — starts every enabled runbook whose `next_scheduled_run_at <= now`.
    pub async fn sweep_start_scheduled_runs(&self, now: DateTime<Utc>) -> SweeperSummary {
        let due: Vec<(Uuid, Uuid, Option<i64>)> = self
            .runbooks
            .read()
            .values()
            .filter(|rb| {
                rb.is_enabled
                    && !rb.steps.is_empty()
                    && rb.next_scheduled_run_at.is_some_and(|t| t <= now)
            })
            .map(|rb| (rb.id, rb.project_id, rb.schedule_interval_secs))
            .collect();

        let mut summary = SweeperSummary::default();
        for (rb_id, project_id, interval_secs) in due {
            if let Ok(exec) = self
                .start_execution(
                    StartRunbookRequest {
                        runbook_id: rb_id,
                        project_id,
                        trigger_type: RunbookTriggerType::Schedule,
                        trigger_details: Some("scheduled cron".to_string()),
                        inputs_body: None,
                        raw_body_len: None,
                        incident_id: None,
                        alert_id: None,
                        scheduled_maintenance_id: None,
                        triggered_by_user_id: None,
                    },
                    now,
                )
                .await
            {
                // The runbook it just started from: runbooks are never removed.
                self.runbooks.write().entry(rb_id).and_modify(|rb| {
                    rb.next_scheduled_run_at = interval_secs
                        .filter(|&s| s > 0)
                        .map(|s| now + ChronoDuration::seconds(s));
                });
                summary.affected_count += 1;
                summary.affected_ids.push(exec.id);
            }
        }
        summary
    }

    /// `Runbook:TimeoutStuckExecutions` — marks `Running`/`WaitingOnRunner` executions past `stuck_after` as `Failed`.
    pub fn sweep_timeout_stuck_executions(&self, now: DateTime<Utc>) -> SweeperSummary {
        let mut summary = SweeperSummary::default();
        let mut execs_to_cancel_jobs = Vec::new();

        {
            let mut guard = self.executions.write();
            for exec in guard.values_mut() {
                if matches!(
                    exec.status,
                    RunbookExecutionStatus::Running | RunbookExecutionStatus::WaitingOnRunner
                ) && exec.stuck_after.is_some_and(|deadline| now >= deadline)
                {
                    exec.status = RunbookExecutionStatus::Failed;
                    exec.completed_at = Some(now);
                    exec.next_look_at = None;
                    exec.stuck_after = None;
                    exec.status_message = Some(
                        "Runbook execution timed out after exceeding its stuck deadline."
                            .to_string(),
                    );
                    exec.version += 1;
                    execs_to_cancel_jobs.push(exec.id);
                    summary.affected_count += 1;
                    summary.affected_ids.push(exec.id);
                }
            }
        }

        for exec_id in execs_to_cancel_jobs {
            self.cancel_jobs_for_execution(exec_id);
        }
        summary
    }

    /// `Runbook:RequeueLostScheduledRuns` — re-enqueues `Scheduled` executions older than 5m.
    pub async fn sweep_requeue_lost_scheduled_runs(&self, now: DateTime<Utc>) -> SweeperSummary {
        let cutoff = now - ChronoDuration::milliseconds(SCHEDULED_LOST_WINDOW_MS);
        let lost: Vec<Uuid> = self
            .executions
            .read()
            .values()
            .filter(|e| e.status == RunbookExecutionStatus::Scheduled && e.created_at <= cutoff)
            .map(|e| e.id)
            .collect();

        let mut summary = SweeperSummary::default();
        for exec_id in lost {
            if self
                .queue
                .enqueue(QueuedRunbookJob {
                    runbook_execution_id: exec_id,
                    delay: Duration::ZERO,
                    idempotency_key: Some(format!("requeue-lost-{exec_id}")),
                    enqueued_at: now,
                })
                .await
                .is_ok()
            {
                summary.affected_count += 1;
                summary.affected_ids.push(exec_id);
            }
        }
        summary
    }

    /// `Runner:UpdateLiveStatus` — marks runners silent beyond `RUNNER_ALIVE_WINDOW_MS` as `Disconnected`.
    pub fn sweep_update_live_status(&self, now: DateTime<Utc>) -> SweeperSummary {
        let cutoff = now - ChronoDuration::milliseconds(RUNNER_ALIVE_WINDOW_MS);
        let mut summary = SweeperSummary::default();
        let mut guard = self.runner_heartbeats.write();
        for (runner_id, (last_alive, status)) in guard.iter_mut() {
            if *status == RunnerConnectionStatus::Connected && *last_alive < cutoff {
                *status = RunnerConnectionStatus::Disconnected;
                summary.affected_count += 1;
                summary.affected_ids.push(*runner_id);
            }
        }
        summary
    }

    fn record_audit(&self, entry: RunbookAuditEntry) {
        self.audit_logs.write().push(entry);
    }
}

/// What the job a runner-side step sent says when its run looks at it.
#[derive(Debug)]
enum StepJobLook {
    /// No job to look at: one is to be sent.
    Send,
    /// The job ended, or its claim window did: the step's result.
    Finished(RunnerJobResult),
    /// No Runner has claimed it, and its claim window is still open.
    Unclaimed,
    /// A Runner holds it.
    Held,
}

/// Whether a step's job waits for the global Runners: no Runner of the
/// project's own is named for it, and its type is one they run.
fn runs_on_global_runner(runner_id: Option<Uuid>, step_type: RunbookStepType) -> bool {
    runner_id.is_none() && step_type.is_global_runner_allowed()
}

/// Why a runbook step's job timed out with no one to claim it, in the
/// words of Node's `describeRunnerJobTimeout` (RunnerJobService.ts, kind
/// "unclaimed"): for the global Runners, for an MCP proxy request (its
/// claim window in whole seconds, at least one), or for the project's own
/// runbook agent.
fn unclaimed_step_message(job: &RunnerJob, claim_timeout_ms: u64) -> String {
    if runs_on_global_runner(job.runner_id, job.step_type) {
        "No global Runner picked up this step before the wait window expired. The global Runners may be busy with other steps or offline. Run the runbook again, raise the step's claim timeout, or pick one of your own Runners for the step.".to_string()
    } else if job.step_type == RunbookStepType::McpProxy {
        format!(
            "The project's Runner did not pick up this MCP proxy request within {}s — it may be offline, restarting or busy with other work.",
            (claim_timeout_ms.saturating_add(500) / 1000).max(1)
        )
    } else {
        "No runbook agent picked up this step before the wait window expired. The agent may be offline — check that it is running and reachable, then try again.".to_string()
    }
}

/// A runbook pass counted in OneUptime's own metrics, as Node's `RunRunbook` counted each
/// (`recordExecutionMetric`): by how the run stood when the pass ended (`completed`, `failed`,
/// `waiting` for a person or a runner, `cancelled`, also when another process ended it), and how
/// long the pass took. A pass that failed to run is not counted, as Node counted none.
fn count_execution_pass(exec: &RunbookExecution, ended_elsewhere: bool, started: Instant) {
    let outcome = match exec.status {
        // Another process ended it (`hasReachedTerminalState`), cancelled or failed.
        _ if ended_elsewhere => "cancelled",
        RunbookExecutionStatus::Completed => "completed",
        RunbookExecutionStatus::Cancelled => "cancelled",
        RunbookExecutionStatus::Failed => "failed",
        RunbookExecutionStatus::WaitingForManualStep
        | RunbookExecutionStatus::WaitingOnRunner
        | RunbookExecutionStatus::Running
        | RunbookExecutionStatus::Scheduled => "waiting",
    };
    automation::record(
        &automation::RUNBOOK_EXECUTION_COUNT,
        &automation::RUNBOOK_EXECUTION_DURATION,
        started.elapsed().as_secs_f64() * 1000.0,
        &[("outcome", outcome)],
    );
}

/// A step's type as Node names it (`RunbookStepType`): `HttpRequest`, `AI`, `SSH` and the rest.
fn step_type_name(step_type: RunbookStepType) -> String {
    match serde_json::to_value(step_type) {
        Ok(Value::String(name)) => name,
        _ => "unknown".to_string(),
    }
}

/// A step counted in OneUptime's own metrics (`recordStepMetric`): by its type and `outcome`
/// (`completed`, `failed`, or `waiting` for a person or a runner), timed from `started`, when
/// the pass took the step up.
fn count_step(step_type: RunbookStepType, outcome: &str, started: Instant) {
    let step_type = step_type_name(step_type);
    automation::record(
        &automation::RUNBOOK_STEP_COUNT,
        &automation::RUNBOOK_STEP_DURATION,
        started.elapsed().as_secs_f64() * 1000.0,
        &[
            ("runbook.step.type", step_type.as_str()),
            ("outcome", outcome),
        ],
    );
}

/// Records what a step came back with, as Node's runExecution does.
fn record_step_result(
    state: &mut RunbookStepExecutionState,
    result: RunnerJobResult,
    now: DateTime<Utc>,
    started: Instant,
) {
    count_step(
        state.step.step_type,
        if result.success {
            "completed"
        } else {
            "failed"
        },
        started,
    );
    state.status = if result.success {
        RunbookStepExecutionStatus::Completed
    } else {
        RunbookStepExecutionStatus::Failed
    };
    state.output = Some(result.output);
    state.exit_code = result.exit_code;
    state.error_message = result.error_message;
    state.completed_at = Some(now);
}

/// A finished job's result as the step records it, Node's `toStepResult`
/// (StepExecutors.ts): the job succeeded or it did not, its output keeps
/// its first 50 000 bytes, and a failure says why - the Runner's error,
/// else the exit code, else the status the job ended in.
fn step_result_of_job(job: &RunnerJob) -> RunnerJobResult {
    let reported = job.result.clone().unwrap_or(RunnerJobResult {
        success: false,
        output: String::new(),
        exit_code: None,
        error_message: None,
    });
    let success = job.status == RunnerJobStatus::Completed;
    let error_message = (!success).then(|| {
        reported
            .error_message
            .filter(|message| !message.is_empty())
            .unwrap_or_else(|| match reported.exit_code {
                Some(code) => format!("Exit code {code}"),
                None => format!("Step ended with status {:?}", job.status),
            })
    });
    RunnerJobResult {
        success,
        output: truncate_step_output(&reported.output),
        exit_code: reported.exit_code,
        error_message,
    }
}

/// Longest failure reason a run keeps, in UTF-16 units: Node's
/// `ColumnLength.LongText`, the failure reason column's varchar(500).
const FAILURE_REASON_MAX_UTF16_UNITS: usize = 500;

/// Node's `truncateLongText` (TruncateColumnValue.ts): at most 500 UTF-16
/// units, a character the cut would split in two left out whole.
fn truncate_long_text(text: &str) -> String {
    let mut units = 0;
    text.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= FAILURE_REASON_MAX_UTF16_UNITS
        })
        .collect()
}

/// Why a run failed, as Node's markExecutionFailed says it: the first step
/// that failed and was not allowed to, and its error; `None` when there is
/// no such step.
fn failure_reason(exec: &RunbookExecution) -> Option<String> {
    exec.step_executions
        .iter()
        .find(|state| {
            state.status == RunbookStepExecutionStatus::Failed && !state.step.continue_on_error
        })
        .map(|state| {
            truncate_long_text(&format!(
                "Step \"{}\" failed: {}",
                state.step.name,
                state.error_message.as_deref().unwrap_or("unknown error")
            ))
        })
}

fn substitute_json_strings(val: &mut Value, needle: &str, replacement: &str) {
    match val {
        Value::String(s) => {
            if s.contains(needle) {
                *s = s.replace(needle, replacement);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                substitute_json_strings(item, needle, replacement);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                substitute_json_strings(v, needle, replacement);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// Node's `RunnerJobService.toStorableText`: a NUL a Runner reports (a
/// rotated log, a binary a script wrote) becomes U+FFFD, for every origin,
/// before anything else reads the text. Node's other unstorable character,
/// a lone surrogate, cannot be in a Rust string.
fn storable_text(text: &str) -> String {
    text.replace('\0', "\u{FFFD}")
}
