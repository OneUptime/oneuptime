//! Request Approval: the step (`RequestApproval.ts`), the record of each
//! request it makes, and the decisions people take on it
//! (`WorkflowApprovalStore.ts`, with `evaluateApprovalEligibility` from
//! `UnifiedApproval.ts`).
//!
//! Not ported:
//! - Node keeps the records in Redis until a day after they can no longer be
//!   decided, with a list of each project's pending ones for the Approval
//!   Inbox, and a link to the run's logs, the workflow's name and when the
//!   request was made for the Inbox to show. Here the records are kept in
//!   memory while the engine runs, with what the step and decisions use.
//! - Node builds the Slack, Microsoft Teams and Mattermost cards and the
//!   mail for the targets in Notify Channels itself, and sends them. Here
//!   the targets are read as Node reads them, and each is handed a plain
//!   card through the integration backend (`request-approval-notify`),
//!   which delivers it; the step reports what it delivered, as Node's does.
//!
//! A run that resumes and finds no record of its request takes the Timed
//! Out port in Node. Node tells every step of a resumed run that it
//! resumed, so a second Request Approval step reached after resuming times
//! out before anyone is asked; records here do not vanish while the engine
//! runs, so a step with no record makes its request.

use crate::components::{ComponentRunContext, ComponentRunOutcome, IntegrationBackend};
use crate::js;
use crate::types::WorkflowError;
use chrono::{DateTime, SecondsFormat, Utc};
use parking_lot::Mutex;
use regex_automata::meta::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::LazyLock;

const DEFAULT_TIMEOUT_MINUTES: f64 = 60.0;
const MIN_TIMEOUT_MINUTES: f64 = 1.0;
const MAX_TIMEOUT_MINUTES: f64 = 43_200.0;
const DEFAULT_REQUIRED_APPROVALS: f64 = 1.0;
const MIN_REQUIRED_APPROVALS: f64 = 1.0;
const MAX_REQUIRED_APPROVALS: f64 = 5.0;
const MAX_NOTIFY_CHANNELS: usize = 10;
const MAX_TITLE_LENGTH: usize = 300;
const MAX_SUMMARY_LENGTH: usize = 4_000;
const MAX_PREVIEW_LENGTH: usize = 2_000;
/// Longest reason kept with a decision, and longest failure message.
const MAX_REASON_LENGTH: usize = 2_000;
const FINGERPRINT_LENGTH: usize = 16;
const TIMED_OUT_REASON: &str = "Approval request timed out before enough approvals were received.";

/// The state of an approval request (`UnifiedApprovalStatus`), named as the
/// step's Status output names it: Node's `Dismissed` is `Rejected` here, and
/// its `Expired` is `TimedOut`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalStatus {
    /// No one has approved yet.
    Pending,
    /// Approved by some, waiting for more distinct approvers.
    AwaitingSecondApproval,
    /// Approved by as many distinct people as it needs.
    Approved,
    /// Rejected by someone.
    Rejected,
    /// Not decided before it expired.
    TimedOut,
}

impl ApprovalStatus {
    /// Whether people can still decide (`isUnifiedApprovalActionableStatus`).
    fn is_actionable(self) -> bool {
        matches!(self, Self::Pending | Self::AwaitingSecondApproval)
    }
}

/// One approval request a Request Approval step made (`WorkflowApprovalRecord`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRecord {
    /// `<workflowLogId>:<nodeId>`, the node ID made safe (`buildApprovalId`).
    pub approval_id: String,
    /// Owning project ID.
    pub project_id: String,
    /// Workflow ID.
    pub workflow_id: String,
    /// The run waiting on the request.
    pub workflow_log_id: String,
    /// The step that made the request.
    pub node_id: String,
    /// Title shown to the people asked.
    pub title: String,
    /// What the workflow will do if approved.
    pub summary: String,
    /// `Low`, `Medium`, `High` or `Critical`.
    pub risk_level: String,
    /// First 16 hex digits of the SHA-256 of what was asked (`computeApprovalFingerprint`).
    pub plan_fingerprint: String,
    /// Distinct approvals needed (1 to 5).
    pub required_approvals: u32,
    /// Whether the person who asked may not approve.
    pub enforce_separation_of_duties: bool,
    /// The person the request was made for, when the step names one.
    pub requested_by_user_id: Option<String>,
    /// Who approved so far, in order.
    pub approver_user_ids: Vec<String>,
    /// Who made the final decision.
    pub decided_by_user_id: Option<String>,
    /// The reason last given with a decision, or why it timed out.
    pub decision_reason: Option<String>,
    /// Targets an approval card was delivered to.
    pub notified_channels: Vec<String>,
    /// The command, payload or diff the request shows.
    pub action_preview: Option<String>,
    /// Where the request stands.
    pub status: ApprovalStatus,
    /// When it can no longer be decided.
    pub expires_at: DateTime<Utc>,
    /// When it was decided or timed out.
    pub decided_at: Option<DateTime<Utc>>,
}

impl ApprovalRecord {
    /// How many have approved (`receivedApprovals`).
    pub fn received_approvals(&self) -> usize {
        self.approver_user_ids.len()
    }

    /// `isUnifiedApprovalExpired`.
    fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.status == ApprovalStatus::TimedOut || self.expires_at <= now
    }
}

/// A person's decision on an approval request (`recordDecision`'s input).
#[derive(Debug, Clone, Copy)]
pub struct ApprovalDecision<'a> {
    /// The project the person acts in.
    pub project_id: &'a str,
    /// The request decided on.
    pub approval_id: &'a str,
    /// Who decides.
    pub actor_user_id: &'a str,
    /// Approve, or reject (`Dismiss`).
    pub approve: bool,
    /// The reason given, if any.
    pub reason: Option<&'a str>,
    /// The fingerprint the person was shown, when the client sends it.
    pub plan_fingerprint: Option<&'a str>,
}

/// The approval requests of every run, by project and approval ID.
#[derive(Debug, Default)]
pub struct ApprovalStore {
    records: Mutex<BTreeMap<String, ApprovalRecord>>,
}

/// Where a record is kept: Node's `buildScopedRecordKey`.
fn record_key(project_id: &str, approval_id: &str) -> String {
    format!(
        "{}:{}",
        js::js_trim(project_id).to_lowercase(),
        js::js_trim(approval_id)
    )
}

/// `normalizeApprovalUserId`.
fn normalize_user_id(user_id: &str) -> String {
    js::js_trim(user_id).to_lowercase()
}

/// `isSameApprovalUser`.
fn is_same_user(first: &str, second: &str) -> bool {
    let first = normalize_user_id(first);
    !first.is_empty() && first == normalize_user_id(second)
}

/// The start of `text`, at most `units` UTF-16 units of it, ending on a
/// whole character (JavaScript's `slice(0, units)` keeps half of an emoji
/// cut in two).
fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut used = 0;
    for (index, c) in text.char_indices() {
        used += c.len_utf16();
        if used > units {
            return &text[..index];
        }
    }
    text
}

const ALREADY_APPROVED: [&str; 2] = [
    "You have already approved this item.",
    "You already approved this item. A different approver must provide the remaining approval.",
];

impl ApprovalStore {
    /// The request `approval_id` of `project_id` (`getApproval`).
    pub fn get(&self, project_id: &str, approval_id: &str) -> Option<ApprovalRecord> {
        self.records
            .lock()
            .get(&record_key(project_id, approval_id))
            .cloned()
    }

    /// Keeps `record`, replacing any of the same project and ID.
    pub fn insert(&self, record: ApprovalRecord) {
        let key = record_key(&record.project_id, &record.approval_id);
        self.records.lock().insert(key, record);
    }

    /// Times out a request that can no longer be decided
    /// (`markExpiredIfPending`): the record as it is when it is decided or
    /// has time left, `None` when there is none.
    pub fn mark_expired_if_pending(
        &self,
        project_id: &str,
        approval_id: &str,
        now: DateTime<Utc>,
    ) -> Option<ApprovalRecord> {
        let mut records = self.records.lock();
        let record = records.get_mut(&record_key(project_id, approval_id))?;
        if record.status.is_actionable() && record.is_expired(now) {
            record.status = ApprovalStatus::TimedOut;
            record.decided_at = Some(now);
            record
                .decision_reason
                .get_or_insert_with(|| TIMED_OUT_REASON.to_string());
        }
        Some(record.clone())
    }

    /// Records a decision (`recordDecision`), refused as Node's
    /// `evaluateApprovalEligibility` refuses it. Returns the record as it
    /// is after the decision.
    pub fn record_decision(
        &self,
        decision: &ApprovalDecision<'_>,
        now: DateTime<Utc>,
    ) -> Result<ApprovalRecord, WorkflowError> {
        let mut records = self.records.lock();
        let Some(record) = records.get_mut(&record_key(decision.project_id, decision.approval_id))
        else {
            return Err(WorkflowError::NotFound(
                "Workflow approval request not found in this project.".to_string(),
            ));
        };
        if let Some(problem) = Self::eligibility_problem(record, decision, now) {
            return Err(WorkflowError::BadData(problem));
        }

        let actor = js::js_trim(decision.actor_user_id).to_string();
        let reason = decision
            .reason
            .map(|reason| utf16_prefix(js::js_trim(reason), MAX_REASON_LENGTH))
            .filter(|reason| !reason.is_empty());
        let is_final = if decision.approve {
            record.approver_user_ids.push(actor.clone());
            let enough = record.received_approvals() >= record.required_approvals as usize;
            record.status = [
                ApprovalStatus::AwaitingSecondApproval,
                ApprovalStatus::Approved,
            ][usize::from(enough)];
            enough
        } else {
            record.status = ApprovalStatus::Rejected;
            true
        };
        if is_final {
            record.decided_at = Some(now);
            record.decided_by_user_id = Some(actor);
        }
        if let Some(reason) = reason {
            record.decision_reason = Some(reason.to_string());
        }
        Ok(record.clone())
    }

    /// Why `decision` cannot be taken on `record`, if it cannot.
    fn eligibility_problem(
        record: &ApprovalRecord,
        decision: &ApprovalDecision<'_>,
        now: DateTime<Utc>,
    ) -> Option<String> {
        let actor = normalize_user_id(decision.actor_user_id);
        if actor.is_empty() {
            return Some("Only a signed-in person can act on an approval.".to_string());
        }
        if record.is_expired(now) {
            return Some(
                "This approval request has expired and can no longer be decided.".to_string(),
            );
        }
        if !record.status.is_actionable() {
            // Approved or Rejected: Node's record says Dismissed for the latter.
            let status = match record.status {
                ApprovalStatus::Rejected => "Dismissed".to_string(),
                other => format!("{other:?}"),
            };
            return Some(format!(
                "This approval is no longer pending (current status: {status})."
            ));
        }
        let is_requester = record
            .requested_by_user_id
            .as_deref()
            .is_some_and(|requester| is_same_user(requester, &actor));
        if decision.approve && record.enforce_separation_of_duties && is_requester {
            return Some(
                "You initiated this request, so someone else must approve it.".to_string(),
            );
        }
        if decision.approve
            && record
                .approver_user_ids
                .iter()
                .any(|approver| is_same_user(approver, &actor))
        {
            return Some(ALREADY_APPROVED[usize::from(record.required_approvals > 1)].to_string());
        }
        let shown = decision
            .plan_fingerprint
            .filter(|_| !record.plan_fingerprint.is_empty());
        if shown.is_some_and(|shown| js::js_trim(shown) != js::js_trim(&record.plan_fingerprint)) {
            return Some("The underlying action changed since this approval was shown. Refresh and review the latest version before deciding.".to_string());
        }
        None
    }

    /// The card sent to `target` (a `slack`, `teams`, `mattermost` or
    /// `email` target) about `record`.
    pub fn build_interactive_card(record: &ApprovalRecord, kind: &str, target: &str) -> Value {
        json!({
            "kind": kind,
            "channel": target,
            "approvalId": record.approval_id,
            "title": record.title,
            "summary": record.summary,
            "riskLevel": record.risk_level,
            "planFingerprint": record.plan_fingerprint,
            "requiredApprovals": record.required_approvals,
            "expiresAt": iso_string(record.expires_at),
            "actionPreview": record.action_preview,
            "actions": ["approve", "reject"]
        })
    }
}

/// `Date.prototype.toISOString`.
fn iso_string(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `buildApprovalId`: each UTF-16 unit of the node ID that is not a letter,
/// digit, `.`, `_` or `-` becomes `_`. The step names a node with a blank
/// ID `request-approval` before it gets here, as Node's does.
fn build_approval_id(workflow_log_id: &str, node_id: &str) -> String {
    let safe: String = node_id
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '_' | '-' => c.to_string(),
            other => "_".repeat(other.len_utf16()),
        })
        .collect();
    format!("{}:{safe}", js::js_trim(workflow_log_id))
}

/// What a Request Approval step works with, from its run.
pub(crate) struct ApprovalStep<'a> {
    pub(crate) project_id: &'a str,
    pub(crate) workflow_id: &'a str,
    pub(crate) workflow_log_id: &'a str,
    pub(crate) node_id: &'a str,
    pub(crate) now: DateTime<Utc>,
    pub(crate) store: &'a ApprovalStore,
    pub(crate) notifier: &'a dyn IntegrationBackend,
}

/// Runs a Request Approval step.
pub(crate) async fn run_request_approval(
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> ComponentRunOutcome {
    let step = ApprovalStep {
        project_id: ctx.project_id,
        workflow_id: ctx.workflow_id,
        workflow_log_id: ctx.workflow_log_id,
        node_id: ctx.node_id,
        now: ctx.now,
        store: &ctx.approval_store,
        notifier: ctx.integration_backend.as_ref(),
    };
    request_approval(args, &step, ctx.logs).await
}

/// The step: the request's outcome when it was made before (the run
/// resumed), else a new request, or the reason it could not be made.
async fn request_approval(
    args: &Map<String, Value>,
    step: &ApprovalStep<'_>,
    logs: &mut Vec<String>,
) -> ComponentRunOutcome {
    let node_id = match js::js_trim(step.node_id) {
        "" => "request-approval",
        node_id => node_id,
    };
    let approval_id = build_approval_id(step.workflow_log_id, node_id);
    if let Some(existing) = step.store.get(step.project_id, &approval_id) {
        let record = step
            .store
            .mark_expired_if_pending(step.project_id, &approval_id, step.now)
            .unwrap_or(existing);
        return route(&record, step.now, logs);
    }
    match make_request(args, step, approval_id, node_id, logs).await {
        Ok(outcome) => outcome,
        Err(message) => {
            let message = utf16_prefix(&message, MAX_REASON_LENGTH).to_string();
            logs.push(format!("Request Approval failed: {message}"));
            ComponentRunOutcome {
                return_values: json!({
                    "approval-id": "",
                    "status": "Rejected",
                    "approved-by-user-id": "",
                    "approver-user-ids": [],
                    "decision-reason": message,
                    "decided-at": iso_string(step.now),
                    "plan-fingerprint": "",
                    "notified-channels": [],
                }),
                execute_port: "rejected".to_string(),
                execute_port_reason: Some(message),
                suspend_for_ms: None,
                reenter_current_component_on_resume: false,
            }
        }
    }
}

/// `buildReturnValues`.
fn return_values(record: &ApprovalRecord) -> Value {
    json!({
        "approval-id": record.approval_id,
        "status": format!("{:?}", record.status),
        "approved-by-user-id": record.decided_by_user_id.clone().unwrap_or_default(),
        "approver-user-ids": record.approver_user_ids,
        "decision-reason": record.decision_reason.clone().unwrap_or_default(),
        "decided-at": record.decided_at.map(iso_string).unwrap_or_default(),
        "plan-fingerprint": record.plan_fingerprint,
        "notified-channels": record.notified_channels,
    })
}

/// `routeForRecord`: the port of a decided request, or waiting for the
/// time it has left.
fn route(
    record: &ApprovalRecord,
    now: DateTime<Utc>,
    logs: &mut Vec<String>,
) -> ComponentRunOutcome {
    let decider = record.decided_by_user_id.as_deref().unwrap_or("approver");
    let decided = |port: &str, reason: String, logs: &mut Vec<String>| {
        logs.push(reason.clone());
        ComponentRunOutcome {
            return_values: return_values(record),
            execute_port: port.to_string(),
            execute_port_reason: Some(reason),
            suspend_for_ms: None,
            reenter_current_component_on_resume: false,
        }
    };
    match (record.status, record.decision_reason.as_deref()) {
        (ApprovalStatus::Approved, Some(reason)) => {
            decided("approved", format!("Approved by {decider}: {reason}"), logs)
        }
        (ApprovalStatus::Approved, None) => decided(
            "approved",
            format!(
                "Approved by {decider} ({}/{} approvals).",
                record.received_approvals(),
                record.required_approvals
            ),
            logs,
        ),
        (ApprovalStatus::Rejected, Some(reason)) => {
            decided("rejected", format!("Rejected by {decider}: {reason}"), logs)
        }
        (ApprovalStatus::Rejected, None) => {
            decided("rejected", format!("Rejected by {decider}."), logs)
        }
        (ApprovalStatus::TimedOut, reason) => decided(
            "timed-out",
            reason.unwrap_or(TIMED_OUT_REASON).to_string(),
            logs,
        ),
        (status, _) => {
            let remaining_ms = (record.expires_at.timestamp_millis() - now.timestamp_millis())
                .max(1_000)
                .unsigned_abs();
            logs.push(format!(
                "Approval {} is {status:?} ({}/{} approvals). Waiting up to {}s.",
                record.approval_id,
                record.received_approvals(),
                record.required_approvals,
                remaining_ms.div_ceil(1_000)
            ));
            ComponentRunOutcome {
                return_values: return_values(record),
                // Node takes no port while it waits.
                execute_port: String::new(),
                execute_port_reason: None,
                suspend_for_ms: Some(remaining_ms),
                reenter_current_component_on_resume: true,
            }
        }
    }
}

/// Whether Node reads `value` as not given: nothing, null or "".
fn is_unset(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null)) || value.and_then(Value::as_str) == Some("")
}

/// `readOptionalText`: trimmed text, or "" when not given.
fn read_text(
    args: &Map<String, Value>,
    id: &str,
    label: &str,
    max_length: usize,
) -> Result<String, String> {
    let value = args.get(id);
    if is_unset(value) {
        return Ok(String::new());
    }
    let Some(Value::String(text)) = value else {
        return Err(format!("{label} must be text."));
    };
    let trimmed = js::js_trim(text);
    if js::utf16_len(trimmed) > max_length {
        return Err(format!("{label} cannot exceed {max_length} characters."));
    }
    Ok(trimmed.to_string())
}

/// `readRiskLevel`.
fn read_risk_level(args: &Map<String, Value>) -> Result<&'static str, String> {
    let value = args.get("risk-level");
    if is_unset(value) {
        return Ok("Medium");
    }
    let Some(Value::String(text)) = value else {
        return Err("Risk Level must be one of Low, Medium, High, or Critical.".to_string());
    };
    let trimmed = js::js_trim(text);
    ["Low", "Medium", "High", "Critical"]
        .into_iter()
        .find(|level| level.to_lowercase() == trimmed.to_lowercase())
        .ok_or_else(|| {
            format!("Unknown Risk Level \"{trimmed}\". Use Low, Medium, High, or Critical.")
        })
}

/// `readBoundedNumber`.
fn read_number(
    value: Option<&Value>,
    name: &str,
    default: f64,
    (min, max): (f64, f64),
    whole: bool,
) -> Result<f64, String> {
    let numeric = match value {
        _ if is_unset(value) => return Ok(default),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) if js::js_trim(text).is_empty() => return Ok(default),
        Some(Value::String(text)) => js::string_to_number(js::js_trim(text)),
        _ => return Err(format!("{name} must be a number.")),
    };
    if !numeric.is_finite() {
        return Err(format!("{name} must be a valid number."));
    }
    if whole && numeric.fract() != 0.0 {
        return Err(format!("{name} must be a whole number."));
    }
    if numeric < min || numeric > max {
        return Err(format!(
            "{name} must be between {} and {}.",
            js::number_to_string(min),
            js::number_to_string(max)
        ));
    }
    Ok(numeric)
}

/// `readOptionalBoolean`.
fn read_boolean(value: Option<&Value>, label: &str, default: bool) -> Result<bool, String> {
    match value {
        _ if is_unset(value) => Ok(default),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(Value::String(text)) if text == "true" => Ok(true),
        Some(Value::String(text)) if text == "false" => Ok(false),
        _ => Err(format!("{label} must be true or false.")),
    }
}

/// `computeApprovalFingerprint` of a workflow request: its parts as JSON
/// with the keys in order, hashed.
fn plan_fingerprint(record: &ApprovalRecord) -> String {
    let parts = json!({
        "engine": "Workflow",
        "projectId": record.project_id.to_lowercase(),
        "workflowId": record.workflow_id.to_lowercase(),
        "workflowLogId": record.workflow_log_id.to_lowercase(),
        "nodeId": record.node_id,
        "title": record.title,
        "summary": record.summary,
        "riskLevel": record.risk_level,
        "requiredApprovals": record.required_approvals,
        "actionPreview": record.action_preview,
    });
    let digest = hex::encode(Sha256::digest(parts.to_string().as_bytes()));
    digest[..FINGERPRINT_LENGTH].to_string()
}

/// Validates the step's settings, keeps the request, sends its cards and
/// waits (`run` after the resume checks, with `createApproval`).
async fn make_request(
    args: &Map<String, Value>,
    step: &ApprovalStep<'_>,
    approval_id: String,
    node_id: &str,
    logs: &mut Vec<String>,
) -> Result<ComponentRunOutcome, String> {
    let title = read_text(args, "title", "Title", MAX_TITLE_LENGTH)?;
    if title.is_empty() {
        return Err("Title is required.".to_string());
    }
    let summary = read_text(args, "summary", "Summary", MAX_SUMMARY_LENGTH)?;
    if summary.is_empty() {
        return Err("Summary is required.".to_string());
    }
    let risk_level = read_risk_level(args)?;
    let timeout_minutes = read_number(
        args.get("timeout-minutes"),
        "Timeout (Minutes)",
        DEFAULT_TIMEOUT_MINUTES,
        (MIN_TIMEOUT_MINUTES, MAX_TIMEOUT_MINUTES),
        false,
    )?;
    let required_approvals = read_number(
        args.get("required-approvals"),
        "Required Approvals",
        DEFAULT_REQUIRED_APPROVALS,
        (MIN_REQUIRED_APPROVALS, MAX_REQUIRED_APPROVALS),
        true,
    )?;
    let action_preview = read_text(args, "action-preview", "Action Preview", MAX_PREVIEW_LENGTH)?;
    let requested_by = read_text(args, "requested-by-user-id", "Requested By User ID", 100)?;
    if !requested_by.is_empty() && !crate::child_workflow::is_uuid(&requested_by) {
        return Err(format!(
            "Requested By User ID must be a valid user ID: \"{requested_by}\"."
        ));
    }
    let allow_self_approval = read_boolean(
        args.get("allow-self-approval"),
        "Allow Self-Approval",
        false,
    )?;
    let separation = args.get("enforce-separation-of-duties");
    let enforce_separation_of_duties = if is_unset(separation) {
        !allow_self_approval && !requested_by.is_empty()
    } else {
        read_boolean(separation, "Enforce Separation of Duties", true)?
    };

    // Whole milliseconds, as JavaScript dates are.
    let timeout_ms = (timeout_minutes * 60.0 * 1000.0).round();
    let now_ms = step.now.timestamp_millis();
    let mut record = ApprovalRecord {
        approval_id,
        project_id: js::js_trim(step.project_id).to_string(),
        workflow_id: js::js_trim(step.workflow_id).to_string(),
        workflow_log_id: js::js_trim(step.workflow_log_id).to_string(),
        node_id: node_id.to_string(),
        title,
        summary,
        risk_level: risk_level.to_string(),
        plan_fingerprint: String::new(),
        required_approvals: required_approvals as u32,
        enforce_separation_of_duties,
        requested_by_user_id: Some(requested_by).filter(|id| !id.is_empty()),
        approver_user_ids: Vec::new(),
        decided_by_user_id: None,
        decision_reason: None,
        notified_channels: Vec::new(),
        action_preview: Some(action_preview).filter(|preview| !preview.is_empty()),
        status: ApprovalStatus::Pending,
        expires_at: DateTime::from_timestamp_millis(now_ms + timeout_ms as i64).unwrap_or(step.now),
        decided_at: None,
    };
    record.plan_fingerprint = plan_fingerprint(&record);

    if let Some(raw) = args.get("notify-channels").filter(|raw| js::is_truthy(raw)) {
        notify(raw, &mut record, step, logs).await;
    }
    step.store.insert(record.clone());

    logs.push(format!(
        "Created workflow approval {} (risk: {risk_level}, required approvals: {}, timeout: {}m, fingerprint: {}). Pausing workflow until decision or timeout.",
        record.approval_id,
        record.required_approvals,
        js::number_to_string(timeout_minutes),
        record.plan_fingerprint
    ));
    Ok(ComponentRunOutcome {
        return_values: return_values(&record),
        execute_port: String::new(),
        execute_port_reason: None,
        suspend_for_ms: Some(timeout_ms.max(1_000.0) as u64),
        reenter_current_component_on_resume: true,
    })
}

/// A target to send an approval card to (`WorkflowApprovalNotifyTarget`).
#[derive(Debug, PartialEq)]
struct NotifyTarget {
    kind: &'static str,
    target: String,
}

impl NotifyTarget {
    /// `kind:target`, as the request lists it.
    fn raw(&self) -> String {
        format!("{}:{}", self.kind, self.target)
    }
}

/// One email address (`Email.isValid`).
static EMAIL_ADDRESS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r#"(?i-u)^(?:[a-z0-9!#$%&'*+/=?^_`{|}~-]+(?:\.[a-z0-9!#$%&'*+/=?^_`{|}~-]+)*|"(?:[\x01-\x08\x0b\x0c\x0e-\x1f\x21\x23-\x5b\x5d-\x7f]|\\[\x01-\x09\x0b\x0c\x0e-\x7f])*")@(?:(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+[a-z0-9](?:[a-z0-9-]*[a-z0-9])?|\[[a-z0-9:._-]{1,64}\])$"#,
    )
    .ok()
});

fn is_email(text: &str) -> bool {
    !text.is_empty()
        && js::utf16_len(text) <= 254
        && EMAIL_ADDRESS
            .as_ref()
            .is_some_and(|address| address.is_match(text))
}

/// `parseWorkflowApprovalNotifyTargets`: text split at commas, or a list
/// (as JSON text too), each `kind:target`, a bare email address or a
/// `#channel` for Slack; at most ten, each once. JSON text serde_json does
/// not read (a lone surrogate escape, lists nested over 128 deep) is split
/// at commas; Node's `JSON.parse` reads it.
fn parse_notify_targets(raw: &Value) -> Vec<NotifyTarget> {
    let texts = |items: &[Value]| -> Vec<String> {
        items
            .iter()
            .filter_map(Value::as_str)
            .map(|item| js::js_trim(item).to_string())
            .collect()
    };
    let split = |text: &str| -> Vec<String> {
        text.split(',')
            .map(|part| js::js_trim(part).to_string())
            .collect()
    };
    let entries = match raw {
        Value::Array(items) => texts(items),
        Value::String(text) => {
            let trimmed = js::js_trim(text);
            if trimmed.starts_with('[') {
                // JSON text that starts with `[` is a list.
                match serde_json::from_str::<Vec<Value>>(trimmed) {
                    Ok(items) => texts(&items),
                    Err(_) => split(trimmed),
                }
            } else {
                split(trimmed)
            }
        }
        _ => Vec::new(),
    };

    let mut targets: Vec<NotifyTarget> = Vec::new();
    for entry in entries {
        if entry.is_empty() || targets.len() >= MAX_NOTIFY_CHANNELS {
            continue;
        }
        let (kind, target) = match entry.split_once(':') {
            Some((prefix, target)) if !prefix.is_empty() => {
                let kind = match js::js_trim(prefix).to_lowercase().as_str() {
                    "slack" => "slack",
                    "teams" | "msteams" | "microsoft-teams" => "teams",
                    "mattermost" | "mm" => "mattermost",
                    "email" | "mail" => "email",
                    _ => continue,
                };
                (kind, js::js_trim(target).to_string())
            }
            _ if is_email(&entry) => ("email", entry),
            _ if entry.starts_with('#') => ("slack", entry),
            _ => continue,
        };
        let is_new = !targets.iter().any(|known| {
            known.kind == kind && known.target.to_lowercase() == target.to_lowercase()
        });
        if !target.is_empty() && is_new {
            targets.push(NotifyTarget { kind, target });
        }
    }
    targets
}

/// `notifyChannels`, then `updateNotifiedChannels` and the step's log of it.
async fn notify(
    raw: &Value,
    record: &mut ApprovalRecord,
    step: &ApprovalStep<'_>,
    logs: &mut Vec<String>,
) {
    let mut delivered: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    for target in parse_notify_targets(raw) {
        let card = ApprovalStore::build_interactive_card(record, target.kind, &target.target);
        let sent = if target.kind == "email" && !is_email(&target.target) {
            Err(format!("Invalid email address \"{}\".", target.target))
        } else {
            let card = card.as_object().cloned().unwrap_or_default();
            step.notifier
                .execute_integration("request-approval-notify", step.project_id, &card)
                .await
                .map_err(|err| err.to_string())
        };
        match sent {
            Ok(_) => delivered.push(target.raw()),
            Err(error) => failed.push(format!("{}: {error}", target.raw())),
        }
    }
    if !delivered.is_empty() {
        record.notified_channels = delivered.clone();
    }
    if !failed.is_empty() {
        logs.push(format!(
            "Approval notifications: {} delivered, {} failed ({}).",
            delivered.len(),
            failed.len(),
            failed.join("; ")
        ));
    } else if !delivered.is_empty() {
        logs.push(format!(
            "Approval notification cards delivered to: {}.",
            delivered.join(", ")
        ));
    }
}

#[cfg(test)]
mod tests {
    //! Expected values are what Node's step and store give for the same
    //! settings, decisions and times, run with Node's own code.

    use super::*;
    use async_trait::async_trait;

    const PROJECT: &str = "DDDDDDDD-dddd-4ddd-8ddd-dddddddddddd";
    const SAME_PROJECT: &str = " dddddddd-dddd-4ddd-8ddd-dddddddddddd ";
    const WORKFLOW: &str = "EEEEEEEE-eeee-4eee-8eee-eeeeeeeeeeee";
    const LOG: &str = "FFFFFFFF-ffff-4fff-8fff-ffffffffffff";
    const APPROVAL: &str = "FFFFFFFF-ffff-4fff-8fff-ffffffffffff:approval-1";
    const REQUESTER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const FIRST: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    const SECOND: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
    const MINUTE: i64 = 60_000;
    const FINGERPRINT: &str = "b1a92b1b5ef3705f";

    /// Takes every card, and fails to deliver one to a channel named for it.
    #[derive(Debug, Default)]
    struct Notifier {
        cards: Mutex<Vec<(String, String, Value)>>,
    }

    #[async_trait]
    impl IntegrationBackend for Notifier {
        async fn execute_integration(
            &self,
            component_id: &str,
            project_id: &str,
            args: &Map<String, Value>,
        ) -> Result<Value, WorkflowError> {
            let card = Value::Object(args.clone());
            let channel = card["channel"].as_str().unwrap_or_default().to_string();
            self.cards
                .lock()
                .push((component_id.to_string(), project_id.to_string(), card));
            if channel.contains("fail") {
                return Err(WorkflowError::Internal(format!("boom {channel}")));
            }
            Ok(json!({}))
        }
    }

    /// `ms` after 2026-01-01T00:00:00Z.
    fn at(ms: i64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(1_767_225_600_000 + ms).unwrap_or_default()
    }

    /// A title and summary, with `more`.
    fn settings(more: Value) -> Value {
        let mut args = json!({ "title": "Deploy", "summary": "Roll out 1.5" });
        for (id, value) in more.as_object().cloned().unwrap_or_default() {
            args[id.as_str()] = value;
        }
        args
    }

    /// Runs the step of node `node_id` `ms` into the run.
    async fn run_node(
        args: &Value,
        node_id: &str,
        store: &ApprovalStore,
        notifier: &Notifier,
        ms: i64,
    ) -> (ComponentRunOutcome, Vec<String>) {
        let step = ApprovalStep {
            project_id: PROJECT,
            workflow_id: WORKFLOW,
            workflow_log_id: LOG,
            node_id,
            now: at(ms),
            store,
            notifier,
        };
        let mut logs = Vec::new();
        let args = args.as_object().cloned().unwrap_or_default();
        let outcome = request_approval(&args, &step, &mut logs).await;
        (outcome, logs)
    }

    async fn run(
        args: &Value,
        store: &ApprovalStore,
        ms: i64,
    ) -> (ComponentRunOutcome, Vec<String>) {
        run_node(args, "approval-1", store, &Notifier::default(), ms).await
    }

    /// `actor`'s approval (or rejection) of the request, with no reason.
    fn decision(actor: &str, approve: bool) -> ApprovalDecision<'_> {
        ApprovalDecision {
            project_id: SAME_PROJECT,
            approval_id: APPROVAL,
            actor_user_id: actor,
            approve,
            reason: None,
            plan_fingerprint: None,
        }
    }

    fn refusal(message: &str) -> Result<ApprovalRecord, WorkflowError> {
        Err(WorkflowError::BadData(message.to_string()))
    }

    /// The step's port, reason and outputs, with how long it waits.
    fn routed(outcome: &ComponentRunOutcome) -> (String, Option<String>, Option<u64>, bool) {
        (
            outcome.execute_port.clone(),
            outcome.execute_port_reason.clone(),
            outcome.suspend_for_ms,
            outcome.reenter_current_component_on_resume,
        )
    }

    #[tokio::test]
    async fn settings_node_refuses_are_refused_in_its_words() {
        let cases = [
            (json!({}), "Title is required."),
            (json!({ "title": "  " }), "Title is required."),
            (json!({ "title": 5 }), "Title must be text."),
            (
                json!({ "title": "x".repeat(301) }),
                "Title cannot exceed 300 characters.",
            ),
            (
                json!({ "title": "😀".repeat(151) }),
                "Title cannot exceed 300 characters.",
            ),
            (json!({ "title": "😀".repeat(150) }), "Summary is required."),
            (
                json!({ "title": "T", "summary": ["s"] }),
                "Summary must be text.",
            ),
            (
                json!({ "title": "T", "summary": "s".repeat(4_001) }),
                "Summary cannot exceed 4000 characters.",
            ),
            (
                settings(json!({ "risk-level": "Severe" })),
                "Unknown Risk Level \"Severe\". Use Low, Medium, High, or Critical.",
            ),
            (
                settings(json!({ "risk-level": "   " })),
                "Unknown Risk Level \"\". Use Low, Medium, High, or Critical.",
            ),
            (
                settings(json!({ "risk-level": 3 })),
                "Risk Level must be one of Low, Medium, High, or Critical.",
            ),
            (
                settings(json!({ "timeout-minutes": 0.5 })),
                "Timeout (Minutes) must be between 1 and 43200.",
            ),
            (
                settings(json!({ "timeout-minutes": 43_201 })),
                "Timeout (Minutes) must be between 1 and 43200.",
            ),
            (
                settings(json!({ "timeout-minutes": "abc" })),
                "Timeout (Minutes) must be a valid number.",
            ),
            (
                settings(json!({ "timeout-minutes": true })),
                "Timeout (Minutes) must be a number.",
            ),
            (
                settings(json!({ "required-approvals": 2.5 })),
                "Required Approvals must be a whole number.",
            ),
            (
                settings(json!({ "required-approvals": 6 })),
                "Required Approvals must be between 1 and 5.",
            ),
            (
                settings(json!({ "required-approvals": 0 })),
                "Required Approvals must be between 1 and 5.",
            ),
            (
                settings(json!({ "required-approvals": "Infinity" })),
                "Required Approvals must be a valid number.",
            ),
            (
                settings(json!({ "required-approvals": {} })),
                "Required Approvals must be a number.",
            ),
            (
                settings(json!({ "action-preview": "p".repeat(2_001) })),
                "Action Preview cannot exceed 2000 characters.",
            ),
            (
                settings(json!({ "action-preview": 7 })),
                "Action Preview must be text.",
            ),
            (
                settings(json!({ "requested-by-user-id": "not-a-uuid" })),
                "Requested By User ID must be a valid user ID: \"not-a-uuid\".",
            ),
            (
                settings(json!({ "requested-by-user-id": "u".repeat(101) })),
                "Requested By User ID cannot exceed 100 characters.",
            ),
            (
                settings(json!({ "allow-self-approval": "yes" })),
                "Allow Self-Approval must be true or false.",
            ),
            (
                settings(json!({ "enforce-separation-of-duties": 1 })),
                "Enforce Separation of Duties must be true or false.",
            ),
        ];
        for (args, message) in cases {
            let store = ApprovalStore::default();
            let (outcome, logs) = run(&args, &store, 0).await;
            assert_eq!(
                routed(&outcome),
                (
                    "rejected".to_string(),
                    Some(message.to_string()),
                    None,
                    false
                ),
                "{args}"
            );
            assert_eq!(
                outcome.return_values,
                json!({
                    "approval-id": "",
                    "status": "Rejected",
                    "approved-by-user-id": "",
                    "approver-user-ids": [],
                    "decision-reason": message,
                    "decided-at": "2026-01-01T00:00:00.000Z",
                    "plan-fingerprint": "",
                    "notified-channels": [],
                })
            );
            assert_eq!(logs, [format!("Request Approval failed: {message}")]);
            assert_eq!(store.get(PROJECT, APPROVAL), None);
        }

        // Node keeps the first 2000 UTF-16 units of a refusal.
        let store = ApprovalStore::default();
        let long = format!("Unknown {}", "z".repeat(2_100));
        let (outcome, _) = run(&settings(json!({ "risk-level": long })), &store, 0).await;
        let reason = outcome.execute_port_reason.unwrap_or_default();
        assert_eq!(js::utf16_len(&reason), 2_000);
        assert!(reason.starts_with("Unknown Risk Level \"Unknown zzz"));
        // Where Node would keep half of a character, the whole of it goes.
        assert_eq!(utf16_prefix("a😀b", 2), "a");
        assert_eq!(utf16_prefix("a😀b", 3), "a😀");
    }

    #[tokio::test]
    async fn a_request_is_kept_and_waited_on_as_node_keeps_it() {
        let store = ApprovalStore::default();
        let (outcome, logs) = run(&settings(json!({})), &store, 0).await;
        assert_eq!(
            routed(&outcome),
            (String::new(), None, Some(3_600_000), true)
        );
        assert_eq!(
            outcome.return_values,
            json!({
                "approval-id": APPROVAL,
                "status": "Pending",
                "approved-by-user-id": "",
                "approver-user-ids": [],
                "decision-reason": "",
                "decided-at": "",
                "plan-fingerprint": FINGERPRINT,
                "notified-channels": [],
            })
        );
        assert_eq!(
            logs,
            [format!(
                "Created workflow approval {APPROVAL} (risk: Medium, required approvals: 1, timeout: 60m, fingerprint: {FINGERPRINT}). Pausing workflow until decision or timeout."
            )]
        );
        assert_eq!(
            store.get(SAME_PROJECT, &format!(" {APPROVAL} ")),
            Some(ApprovalRecord {
                approval_id: APPROVAL.to_string(),
                project_id: PROJECT.to_string(),
                workflow_id: WORKFLOW.to_string(),
                workflow_log_id: LOG.to_string(),
                node_id: "approval-1".to_string(),
                title: "Deploy".to_string(),
                summary: "Roll out 1.5".to_string(),
                risk_level: "Medium".to_string(),
                plan_fingerprint: FINGERPRINT.to_string(),
                required_approvals: 1,
                enforce_separation_of_duties: false,
                requested_by_user_id: None,
                approver_user_ids: Vec::new(),
                decided_by_user_id: None,
                decision_reason: None,
                notified_channels: Vec::new(),
                action_preview: None,
                status: ApprovalStatus::Pending,
                expires_at: at(60 * MINUTE),
                decided_at: None,
            })
        );
    }

    #[tokio::test]
    async fn settings_are_read_as_node_reads_them() {
        // (settings, risk level, approvals, timeout as logged, wait, fingerprint)
        let cases = [
            (
                json!({ "risk-level": "high" }),
                "High",
                1,
                "60",
                3_600_000,
                "48d7d0a680c5a5f1",
            ),
            (
                json!({ "risk-level": " CRITICAL " }),
                "Critical",
                1,
                "60",
                3_600_000,
                "fc2ae396470f9dc2",
            ),
            (
                json!({ "risk-level": null }),
                "Medium",
                1,
                "60",
                3_600_000,
                FINGERPRINT,
            ),
            (
                json!({ "risk-level": "" }),
                "Medium",
                1,
                "60",
                3_600_000,
                FINGERPRINT,
            ),
            (
                json!({ "timeout-minutes": "1.5" }),
                "Medium",
                1,
                "1.5",
                90_000,
                FINGERPRINT,
            ),
            (
                json!({ "timeout-minutes": "   " }),
                "Medium",
                1,
                "60",
                3_600_000,
                FINGERPRINT,
            ),
            (
                json!({ "timeout-minutes": " 0x10 " }),
                "Medium",
                1,
                "16",
                960_000,
                FINGERPRINT,
            ),
            (
                json!({ "timeout-minutes": 43_200 }),
                "Medium",
                1,
                "43200",
                2_592_000_000,
                FINGERPRINT,
            ),
            (
                json!({ "required-approvals": "3" }),
                "Medium",
                3,
                "60",
                3_600_000,
                "d120a4bd3d85f4ae",
            ),
            (
                json!({ "required-approvals": 2 }),
                "Medium",
                2,
                "60",
                3_600_000,
                "41bd26f07852b379",
            ),
            (
                json!({ "action-preview": " kubectl rollout " }),
                "Medium",
                1,
                "60",
                3_600_000,
                "672159313a9ae722",
            ),
        ];
        for (more, risk, approvals, minutes, wait, fingerprint) in cases {
            let store = ApprovalStore::default();
            let (outcome, logs) = run(&settings(more.clone()), &store, 0).await;
            assert_eq!(outcome.suspend_for_ms, Some(wait), "{more}");
            assert_eq!(
                outcome.return_values["plan-fingerprint"], fingerprint,
                "{more}"
            );
            assert_eq!(
                logs,
                [format!(
                    "Created workflow approval {APPROVAL} (risk: {risk}, required approvals: {approvals}, timeout: {minutes}m, fingerprint: {fingerprint}). Pausing workflow until decision or timeout."
                )]
            );
            let record = store.get(PROJECT, APPROVAL);
            assert_eq!(
                record.map(|record| (
                    record.risk_level,
                    record.required_approvals,
                    record.expires_at
                )),
                Some((
                    risk.to_string(),
                    approvals,
                    at(i64::try_from(wait).unwrap_or_default())
                ))
            );
        }
        let store = ApprovalStore::default();
        run(
            &settings(json!({ "action-preview": " kubectl rollout " })),
            &store,
            0,
        )
        .await;
        assert_eq!(
            store
                .get(PROJECT, APPROVAL)
                .and_then(|record| record.action_preview),
            Some("kubectl rollout".to_string())
        );

        // Who asked, and whether they may approve it themselves.
        let cases = [
            (json!({}), None, false),
            (
                json!({ "requested-by-user-id": format!(" {REQUESTER} ") }),
                Some(REQUESTER),
                true,
            ),
            (
                json!({ "requested-by-user-id": REQUESTER, "allow-self-approval": "true" }),
                Some(REQUESTER),
                false,
            ),
            (
                json!({ "requested-by-user-id": REQUESTER, "allow-self-approval": true }),
                Some(REQUESTER),
                false,
            ),
            (
                json!({ "requested-by-user-id": REQUESTER, "enforce-separation-of-duties": "false" }),
                Some(REQUESTER),
                false,
            ),
            (
                json!({ "requested-by-user-id": REQUESTER, "allow-self-approval": false }),
                Some(REQUESTER),
                true,
            ),
            (json!({ "enforce-separation-of-duties": true }), None, true),
        ];
        for (more, requester, enforced) in cases {
            let store = ApprovalStore::default();
            run(&settings(more.clone()), &store, 0).await;
            let record = store.get(PROJECT, APPROVAL);
            assert_eq!(
                record.map(|record| (
                    record.requested_by_user_id,
                    record.enforce_separation_of_duties
                )),
                Some((requester.map(str::to_string), enforced)),
                "{more}"
            );
        }
    }

    #[tokio::test]
    async fn a_node_id_is_made_safe_as_node_makes_it() {
        let notifier = Notifier::default();
        for (node_id, approval_id, kept_as, fingerprint) in [
            (" step 1/😀 ", "step_1___", "step 1/😀", "e102ef2561a10169"),
            (
                "  ",
                "request-approval",
                "request-approval",
                "431a4604f4af6c7f",
            ),
        ] {
            let store = ApprovalStore::default();
            let (outcome, _) = run_node(&settings(json!({})), node_id, &store, &notifier, 0).await;
            let approval_id = format!("{LOG}:{approval_id}");
            assert_eq!(outcome.return_values["approval-id"], approval_id);
            assert_eq!(outcome.return_values["plan-fingerprint"], fingerprint);
            let record = store.get(PROJECT, &approval_id);
            assert_eq!(
                record.map(|record| record.node_id),
                Some(kept_as.to_string())
            );
        }
    }

    #[tokio::test]
    async fn a_decided_request_takes_the_port_of_its_decision() {
        let args = settings(json!({}));
        let approved = |reason: &str, decided_at: &str| {
            json!({
                "approval-id": APPROVAL,
                "status": "Approved",
                "approved-by-user-id": FIRST,
                "approver-user-ids": [FIRST],
                "decision-reason": reason,
                "decided-at": decided_at,
                "plan-fingerprint": FINGERPRINT,
                "notified-channels": [],
            })
        };

        let store = ApprovalStore::default();
        run(&args, &store, 0).await;
        let record = store.record_decision(&decision(FIRST, true), at(MINUTE));
        assert_eq!(
            record.map(|record| (record.status, record.decided_by_user_id, record.decided_at)),
            Ok((
                ApprovalStatus::Approved,
                Some(FIRST.to_string()),
                Some(at(MINUTE))
            ))
        );
        let (outcome, logs) = run(&args, &store, MINUTE + 1).await;
        let reason = format!("Approved by {FIRST} (1/1 approvals).");
        assert_eq!(
            routed(&outcome),
            ("approved".to_string(), Some(reason.clone()), None, false)
        );
        assert_eq!(
            outcome.return_values,
            approved("", "2026-01-01T00:01:00.000Z")
        );
        assert_eq!(logs, [reason]);

        let store = ApprovalStore::default();
        run(&args, &store, 0).await;
        let shown = ApprovalDecision {
            reason: Some("  LGTM  "),
            plan_fingerprint: Some(FINGERPRINT),
            ..decision(FIRST, true)
        };
        assert!(store.record_decision(&shown, at(MINUTE)).is_ok());
        let (outcome, logs) = run(&args, &store, MINUTE).await;
        let reason = format!("Approved by {FIRST}: LGTM");
        assert_eq!(
            routed(&outcome),
            ("approved".to_string(), Some(reason.clone()), None, false)
        );
        assert_eq!(
            outcome.return_values,
            approved("LGTM", "2026-01-01T00:01:00.000Z")
        );
        assert_eq!(logs, [reason]);

        for (given, reason) in [
            (None, format!("Rejected by {FIRST}.")),
            (Some("no"), format!("Rejected by {FIRST}: no")),
        ] {
            let store = ApprovalStore::default();
            run(&args, &store, 0).await;
            let rejection = ApprovalDecision {
                reason: given,
                ..decision(FIRST, false)
            };
            let record = store.record_decision(&rejection, at(MINUTE));
            assert_eq!(
                record.map(|record| (record.status, record.approver_user_ids, record.decided_at)),
                Ok((ApprovalStatus::Rejected, Vec::new(), Some(at(MINUTE))))
            );
            let (outcome, logs) = run(&args, &store, MINUTE).await;
            assert_eq!(
                routed(&outcome),
                ("rejected".to_string(), Some(reason.clone()), None, false)
            );
            assert_eq!(
                outcome.return_values,
                json!({
                    "approval-id": APPROVAL,
                    "status": "Rejected",
                    "approved-by-user-id": FIRST,
                    "approver-user-ids": [],
                    "decision-reason": given.unwrap_or_default(),
                    "decided-at": "2026-01-01T00:01:00.000Z",
                    "plan-fingerprint": FINGERPRINT,
                    "notified-channels": [],
                })
            );
            assert_eq!(logs, [reason]);
            assert_eq!(
                store.record_decision(&decision(SECOND, true), at(MINUTE)),
                refusal("This approval is no longer pending (current status: Dismissed).")
            );
        }
    }

    #[tokio::test]
    async fn an_undecided_request_waits_out_its_time_then_times_out() {
        let store = ApprovalStore::default();
        let args = settings(json!({ "timeout-minutes": 1 }));
        let (outcome, _) = run(&args, &store, 0).await;
        assert_eq!(outcome.suspend_for_ms, Some(60_000));

        let (outcome, logs) = run(&args, &store, 30_000).await;
        assert_eq!(routed(&outcome), (String::new(), None, Some(30_000), true));
        assert_eq!(outcome.return_values["status"], "Pending");
        assert_eq!(
            logs,
            [format!(
                "Approval {APPROVAL} is Pending (0/1 approvals). Waiting up to 30s."
            )]
        );

        // Too late to decide: the request is left as it was.
        let expired = "This approval request has expired and can no longer be decided.";
        assert_eq!(
            store.record_decision(&decision(FIRST, true), at(MINUTE)),
            refusal(expired)
        );
        assert_eq!(
            store.get(PROJECT, APPROVAL).map(|record| record.status),
            Some(ApprovalStatus::Pending)
        );

        for ms in [MINUTE, 2 * MINUTE] {
            let (outcome, logs) = run(&args, &store, ms).await;
            assert_eq!(
                routed(&outcome),
                (
                    "timed-out".to_string(),
                    Some(TIMED_OUT_REASON.to_string()),
                    None,
                    false
                )
            );
            assert_eq!(
                outcome.return_values,
                json!({
                    "approval-id": APPROVAL,
                    "status": "TimedOut",
                    "approved-by-user-id": "",
                    "approver-user-ids": [],
                    "decision-reason": TIMED_OUT_REASON,
                    "decided-at": "2026-01-01T00:01:00.000Z",
                    "plan-fingerprint": FINGERPRINT,
                    "notified-channels": [],
                })
            );
            assert_eq!(logs, [TIMED_OUT_REASON]);
        }
        assert_eq!(
            store.record_decision(&decision(FIRST, true), at(2 * MINUTE)),
            refusal(expired)
        );

        // A request approved by one of two keeps that approver's reason when
        // it times out, as Node's does.
        let store = ApprovalStore::default();
        let args = settings(json!({ "timeout-minutes": 1, "required-approvals": 2 }));
        run(&args, &store, 0).await;
        let first = ApprovalDecision {
            reason: Some("half"),
            ..decision(FIRST, true)
        };
        assert!(store.record_decision(&first, at(1_000)).is_ok());
        let (outcome, logs) = run(&args, &store, 59_500).await;
        assert_eq!(routed(&outcome), (String::new(), None, Some(1_000), true));
        assert_eq!(
            logs,
            [format!(
                "Approval {APPROVAL} is AwaitingSecondApproval (1/2 approvals). Waiting up to 1s."
            )]
        );
        let (outcome, logs) = run(&args, &store, MINUTE + 5).await;
        assert_eq!(
            routed(&outcome),
            (
                "timed-out".to_string(),
                Some("half".to_string()),
                None,
                false
            )
        );
        assert_eq!(outcome.return_values["approver-user-ids"], json!([FIRST]));
        assert_eq!(
            outcome.return_values["decided-at"],
            "2026-01-01T00:01:00.005Z"
        );
        assert_eq!(logs, ["half"]);
    }

    #[tokio::test]
    async fn decisions_are_refused_as_node_refuses_them() -> Result<(), Box<dyn std::error::Error>>
    {
        let store = ApprovalStore::default();
        let not_found = Err(WorkflowError::NotFound(
            "Workflow approval request not found in this project.".to_string(),
        ));
        assert_eq!(
            store.record_decision(&decision(FIRST, true), at(0)),
            not_found
        );
        assert_eq!(
            store.mark_expired_if_pending(PROJECT, APPROVAL, at(0)),
            None
        );

        let args = settings(json!({ "required-approvals": 2, "requested-by-user-id": REQUESTER }));
        run(&args, &store, 0).await;
        let elsewhere = ApprovalDecision {
            project_id: "99999999-9999-4999-8999-999999999999",
            ..decision(FIRST, true)
        };
        assert_eq!(store.record_decision(&elsewhere, at(0)), not_found);
        assert_eq!(
            store.record_decision(&decision("  ", true), at(0)),
            refusal("Only a signed-in person can act on an approval.")
        );
        assert_eq!(
            store.record_decision(&decision(&REQUESTER.to_uppercase(), true), at(MINUTE)),
            refusal("You initiated this request, so someone else must approve it.")
        );

        let first = ApprovalDecision {
            reason: Some("first"),
            ..decision(FIRST, true)
        };
        let record = store.record_decision(&first, at(MINUTE));
        assert_eq!(
            record.map(|record| (
                record.status,
                record.approver_user_ids,
                record.decided_by_user_id,
                record.decided_at,
                record.decision_reason
            )),
            Ok((
                ApprovalStatus::AwaitingSecondApproval,
                vec![FIRST.to_string()],
                None,
                None,
                Some("first".to_string())
            ))
        );
        let again = format!(" {} ", FIRST.to_uppercase());
        assert_eq!(
            store.record_decision(&decision(&again, true), at(2 * MINUTE)),
            refusal("You already approved this item. A different approver must provide the remaining approval.")
        );
        let changed = ApprovalDecision {
            plan_fingerprint: Some("wrong"),
            ..decision(SECOND, true)
        };
        assert_eq!(
            store.record_decision(&changed, at(2 * MINUTE)),
            refusal("The underlying action changed since this approval was shown. Refresh and review the latest version before deciding.")
        );
        let shown = format!(" {} ", "41bd26f07852b379");
        let second = ApprovalDecision {
            plan_fingerprint: Some(&shown),
            reason: Some("   "),
            ..decision(SECOND, true)
        };
        let record = store.record_decision(&second, at(3 * MINUTE));
        assert_eq!(
            record.map(|record| (
                record.status,
                record.approver_user_ids,
                record.decided_by_user_id,
                record.decided_at,
                record.decision_reason
            )),
            Ok((
                ApprovalStatus::Approved,
                vec![FIRST.to_string(), SECOND.to_string()],
                Some(SECOND.to_string()),
                Some(at(3 * MINUTE)),
                Some("first".to_string())
            ))
        );
        assert_eq!(
            store.record_decision(&decision(REQUESTER, false), at(3 * MINUTE)),
            refusal("This approval is no longer pending (current status: Approved).")
        );

        // The one who asked may still reject it.
        let store = ApprovalStore::default();
        run(&args, &store, 0).await;
        let mine = ApprovalDecision {
            reason: Some("mine"),
            ..decision(REQUESTER, false)
        };
        let record = store.record_decision(&mine, at(MINUTE));
        assert_eq!(
            record.map(|record| (
                record.status,
                record.decided_by_user_id,
                record.decision_reason
            )),
            Ok((
                ApprovalStatus::Rejected,
                Some(REQUESTER.to_string()),
                Some("mine".to_string())
            ))
        );

        // Allowed to approve their own request; a reason is cut to 2000.
        let store = ApprovalStore::default();
        let args =
            settings(json!({ "requested-by-user-id": REQUESTER, "allow-self-approval": true }));
        run(&args, &store, 0).await;
        let long = "r".repeat(2_100);
        let own = ApprovalDecision {
            reason: Some(&long),
            ..decision(REQUESTER, true)
        };
        let record = store.record_decision(&own, at(MINUTE));
        assert_eq!(
            record.map(|record| (record.status, record.decision_reason)),
            Ok((ApprovalStatus::Approved, Some("r".repeat(2_000))))
        );

        // A request kept with an approval already on it.
        let store = ApprovalStore::default();
        run(&settings(json!({})), &store, 0).await;
        let mut record = store.get(PROJECT, APPROVAL).ok_or("no request kept")?;
        record.approver_user_ids.push(FIRST.to_string());
        store.insert(record);
        assert_eq!(
            store.record_decision(&decision(FIRST, true), at(MINUTE)),
            refusal("You have already approved this item.")
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_channels_node_reads_are_sent_a_card() {
        let delivered_to =
            |list: &str| format!("Approval notification cards delivered to: {list}.");
        let twelve: Vec<String> = (0..12).map(|n| format!("slack:#c{n}")).collect();
        let first_ten: Vec<String> = twelve.iter().take(10).cloned().collect();
        let cases = [
            (
                json!("slack:#ops, teams:abc, mattermost:#dev, email:oncall@example.com"),
                json!(["slack:#ops", "teams:abc", "mattermost:#dev", "email:oncall@example.com"]),
                vec![delivered_to("slack:#ops, teams:abc, mattermost:#dev, email:oncall@example.com")],
            ),
            (
                json!("#ops, oncall@example.com, mailto:x, :y, nothing, slack:"),
                json!(["slack:#ops", "email:oncall@example.com"]),
                vec![delivered_to("slack:#ops, email:oncall@example.com")],
            ),
            (
                json!("A@B.CO, a@b.co, mail:a@b.co, slack: #x , teams : y"),
                json!(["email:A@B.CO", "slack:#x", "teams:y"]),
                vec![delivered_to("email:A@B.CO, slack:#x, teams:y")],
            ),
            (
                json!("[\"slack:#ops\", 5, \" teams:t1 \"]"),
                json!(["slack:#ops", "teams:t1"]),
                vec![delivered_to("slack:#ops, teams:t1")],
            ),
            (
                json!("[not json, slack:#a"),
                json!(["slack:#a"]),
                vec![delivered_to("slack:#a")],
            ),
            (json!("[1, 2]"), json!([]), Vec::new()),
            (json!("{\"a\": 1}"), json!([]), Vec::new()),
            (
                json!(["slack:#x", "SLACK:#X", "mm:#fail-1", "email:bad", "msteams:t", "microsoft-teams:u", "mail:a@b.co"]),
                json!(["slack:#x", "teams:t", "teams:u", "email:a@b.co"]),
                vec!["Approval notifications: 4 delivered, 2 failed (mattermost:#fail-1: boom #fail-1; email:bad: Invalid email address \"bad\".).".to_string()],
            ),
            (
                json!("slack:#fail-a, teams:fail-b"),
                json!([]),
                vec!["Approval notifications: 0 delivered, 2 failed (slack:#fail-a: boom #fail-a; teams:fail-b: boom fail-b).".to_string()],
            ),
            (
                json!(twelve.join(",")),
                json!(first_ten),
                vec![delivered_to(&first_ten.join(", "))],
            ),
            (json!("   "), json!([]), Vec::new()),
            (json!(7), json!([]), Vec::new()),
            (json!(true), json!([]), Vec::new()),
        ];
        for (channels, notified, notices) in cases {
            let store = ApprovalStore::default();
            let notifier = Notifier::default();
            let args = settings(json!({ "notify-channels": channels }));
            let (outcome, mut logs) = run_node(&args, "approval-1", &store, &notifier, 0).await;
            assert_eq!(
                outcome.return_values["notified-channels"], notified,
                "{channels}"
            );
            assert_eq!(outcome.suspend_for_ms, Some(3_600_000));
            let created = logs.pop().unwrap_or_default();
            assert!(
                created.starts_with("Created workflow approval"),
                "{created}"
            );
            assert_eq!(logs, notices, "{channels}");
            let kept = store
                .get(PROJECT, APPROVAL)
                .map(|record| json!(record.notified_channels));
            assert_eq!(kept, Some(notified));
        }

        let store = ApprovalStore::default();
        let notifier = Notifier::default();
        let args = settings(json!({ "notify-channels": "teams:abc", "action-preview": "kubectl" }));
        run_node(&args, "approval-1", &store, &notifier, 0).await;
        let cards = notifier.cards.lock().clone();
        assert_eq!(
            cards,
            [(
                "request-approval-notify".to_string(),
                PROJECT.to_string(),
                json!({
                    "kind": "teams",
                    "channel": "abc",
                    "approvalId": APPROVAL,
                    "title": "Deploy",
                    "summary": "Roll out 1.5",
                    "riskLevel": "Medium",
                    "planFingerprint": "e5a1725e3b2b2aa7",
                    "requiredApprovals": 1,
                    "expiresAt": "2026-01-01T01:00:00.000Z",
                    "actionPreview": "kubectl",
                    "actions": ["approve", "reject"],
                })
            )]
        );
    }

    #[test]
    fn an_email_address_is_one_nodes_email_accepts() {
        let cases = [
            ("a@b.co".to_string(), true),
            ("bad".to_string(), false),
            (format!("{}@b.co", "x".repeat(249)), true),
            (format!("{}@b.co", "x".repeat(250)), false),
            ("\"a b\"@example.com".to_string(), false),
            ("\"a\\\"b\"@x.io".to_string(), true),
            ("a@[1.2.3.4]".to_string(), true),
            ("A@B.CO".to_string(), true),
            ("a@b".to_string(), false),
            ("é@b.co".to_string(), false),
            ("ſ@b.co".to_string(), false),
            ("a.@b.co".to_string(), false),
            ("a@-b.co".to_string(), false),
            ("a@b.co ".to_string(), false),
            (String::new(), false),
        ];
        for (text, valid) in cases {
            assert_eq!(is_email(&text), valid, "{text}");
        }
    }
}
