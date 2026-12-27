//! A security playbook step waiting for approval, as its Slack and Microsoft Teams message
//! carries it (`WorkspaceSecurityPlaybookApproval.ts`) and a press on it is read
//! (`WorkspaceSecurityPlaybookApprovalActions.ts`, `SecurityPlaybookApprovalReader.ts`).
//!
//! The message's Approve, Approve Some… and Reject carry the approval they are about - the
//! project, the run, its case, the step and a digest of what the step proposed - signed under a
//! key derived for this purpose alone from the installation's token signing key. The value says
//! nothing of who may decide, and decides nothing: a press is decided as the OneUptime member
//! the chat account is connected to, by the playbook run's own decision
//! ([`PlaybookApprovalPresses`]), and only while the step still proposes what the message showed.
//! A value this installation did not sign is refused before anything is read.
//!
//! Approve decides at once. Approve Some… opens a form of the targets the step proposes, each
//! ticked, to untick the ones to leave out: a Slack modal ([`approve_some_modal`]), or a card in
//! Microsoft Teams ([`approve_some_card`]). Reject ends the run.

use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use aws_lc_rs::hmac as lc_hmac;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::chat_members::ChatMember;
use crate::slack::slack_sections;

mod evidence;
pub(crate) mod message;
mod words;

pub use evidence::{read_approval_evidence, EvidenceOf};
pub use words::{ApprovalCase, ApprovalLine, ApprovalWords};

/// Approve: decides at once.
pub const APPROVE: &str = "ApproveSecurityPlaybookStep";
/// Approve Some…: opens the form of the step's targets.
pub const VIEW_APPROVE_SOME: &str = "ViewApproveSomeSecurityPlaybookStep";
/// Approve Some's form, submitted: approves the targets left ticked.
pub const SUBMIT_APPROVE_SOME: &str = "SubmitApproveSomeSecurityPlaybookStep";
/// Reject: ends the run.
pub const REJECT: &str = "RejectSecurityPlaybookStep";
/// Open Case: the approval on the case in OneUptime.
pub const OPEN_CASE: &str = "OpenInOneUptime";

/// The field a target's box is in, in Approve Some's form: its place among the proposed
/// (`SECURITY_PLAYBOOK_APPROVAL_TARGET_FIELD_PREFIX`).
pub const TARGET_FIELD_PREFIX: &str = "approveTarget";

/// What a ticked box of a Slack form carries (`WORKSPACE_CHECKBOX_TICKED_VALUE`).
pub const SLACK_TICKED_VALUE: &str = "value";

/// A value's first part: what it is, and the version of its fields.
const VALUE_PREFIX: &str = "spa1";
const SIGNING_KEY_LABEL: &str = "workspace-security-playbook-approval-button";
/// No value this writes is near as long: anything longer is not one.
const MAX_VALUE_LENGTH: usize = 1024;
/// The longest step id a value carries.
const MAX_STEP_ID_LENGTH: usize = 100;
/// A digest of what a step proposed, as a value carries it: 132 bits of SHA-256.
pub const TARGETS_DIGEST_LENGTH: usize = 22;
/// The most steps a run has: a step's place is never more.
const MAX_STEP_INDEX: u64 = 1000;
/// The longest a Slack option's text may be; a box's label is longer.
const SLACK_OPTION_TEXT_MAX_LENGTH: usize = 75;
const SLACK_LABEL_MAX_LENGTH: usize = 2000;

/// The buttons a waiting approval's message carries, in English ([`ApprovalWords::label`]).
pub const BUTTON_APPROVE: &str = "Approve";
pub const BUTTON_APPROVE_SOME: &str = "Approve Some…";
pub const BUTTON_REJECT: &str = "Reject";
pub const BUTTON_OPEN_CASE: &str = "Open Case";

/// Approve Some's form, in English ([`ApprovalWords::label`]).
pub const FORM_TITLE: &str = "Approve Some";
pub const FORM_INTRO: &str =
    "Untick anything the step should leave alone. It acts on the rest, as you.";
pub const FORM_CANCEL: &str = "Cancel";

/// The installation's token signing key, which the approval buttons are signed under, once it is
/// known: the server loads it after the engine that posts the messages is built. Never printed.
#[derive(Clone, Default)]
pub struct ApprovalSigningKey(Arc<OnceLock<String>>);

impl ApprovalSigningKey {
    /// A key known from the start.
    #[cfg(any(test, feature = "testkit"))]
    pub fn known(token_signing_key: impl Into<String>) -> Self {
        let key = Self::default();
        key.set(token_signing_key);
        key
    }

    /// The key, once it is known; set only once.
    pub fn set(&self, token_signing_key: impl Into<String>) {
        let _ = self.0.set(token_signing_key.into());
    }

    /// The key, when it is known.
    pub fn get(&self) -> Option<&str> {
        self.0
            .get()
            .map(String::as_str)
            .filter(|key| !key.is_empty())
    }
}

impl fmt::Debug for ApprovalSigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovalSigningKey")
            .field("is_known", &self.get().is_some())
            .finish()
    }
}

/// Whether `action_id` is one of a playbook step's approval buttons, or Approve Some's form.
pub fn is_approval_action(action_id: &str) -> bool {
    matches!(
        action_id,
        APPROVE | VIEW_APPROVE_SOME | SUBMIT_APPROVE_SOME | REJECT
    )
}

/// What a press asks for, as a refusal completes "You do not have permission to ..."
/// (`WorkspaceSecurityPlaybookApprovalActions.getAction`).
pub fn action_of(action_id: &str) -> &'static str {
    if action_id == REJECT {
        "reject this playbook step"
    } else {
        "approve this playbook step"
    }
}

/// A step's approval, as a press names it and every copy of its message is kept by
/// (`SecurityPlaybookApprovalRound`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRound {
    /// The project of the run.
    pub project_id: Uuid,
    /// The run (`SecurityPlaybookRun`).
    pub run_id: Uuid,
    /// The case the run responds to.
    pub security_case_id: Uuid,
    /// The step it asks about: its place in the run, and its id.
    pub step_index: u32,
    pub step_id: String,
    /// What the step proposed when it was asked about ([`targets_digest`]).
    pub targets_digest: String,
}

fn hmac(key: &[u8], data: &[u8]) -> lc_hmac::Tag {
    lc_hmac::sign(&lc_hmac::Key::new(lc_hmac::HMAC_SHA256, key), data)
}

/// The signature of `payload`, under the key derived from `token_signing_key` for the buttons
/// alone (`TokenSigningKey.deriveKey`).
fn sign(payload: &str, token_signing_key: &str) -> String {
    let key = hmac(token_signing_key.as_bytes(), SIGNING_KEY_LABEL.as_bytes());
    URL_SAFE_NO_PAD.encode(hmac(key.as_ref(), payload.as_bytes()).as_ref())
}

/// JavaScript's `length` of `text`: its UTF-16 code units.
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Whether `text` is a UUID as `ObjectID.isValidUUID` reads one: hex in its five groups.
fn is_uuid(text: &str) -> bool {
    text.len() == 36 && Uuid::try_parse(text).is_ok()
}

/// The value the message's buttons carry, signed (`encodeValue`).
pub fn encode_value(round: &ApprovalRound, token_signing_key: &str) -> String {
    let fields = json!([
        round.project_id.to_string(),
        round.run_id.to_string(),
        round.security_case_id.to_string(),
        round.step_index,
        round.step_id,
        round.targets_digest,
    ]);
    let payload = URL_SAFE_NO_PAD.encode(fields.to_string().as_bytes());
    let signature = sign(&payload, token_signing_key);
    format!("{VALUE_PREFIX}.{payload}.{signature}")
}

/// A button's value, read (`readValue`): `None` for anything this installation did not sign as
/// it is - another button's value, one changed by a character, one signed with another key, one
/// that is not a value at all.
pub fn read_value(value: &str, token_signing_key: &str) -> Option<ApprovalRound> {
    if value.is_empty() || value.len() > MAX_VALUE_LENGTH {
        return None;
    }
    let mut parts = value.split('.');
    let (Some(VALUE_PREFIX), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    if payload.is_empty() || signature.is_empty() {
        return None;
    }
    let expected = sign(payload, token_signing_key);
    if expected.len() != signature.len()
        || !bool::from(expected.as_bytes().ct_eq(signature.as_bytes()))
    {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let fields: Vec<Value> = serde_json::from_slice(&decoded).ok()?;
    let [project_id, run_id, case_id, step_index, step_id, digest] = fields.as_slice() else {
        return None;
    };
    let id = |value: &Value| {
        value
            .as_str()
            .filter(|text| is_uuid(text))
            .and_then(|text| Uuid::try_parse(text).ok())
    };
    let step_index = step_index
        .as_u64()
        .filter(|index| *index <= MAX_STEP_INDEX)?;
    let step_id = step_id
        .as_str()
        .filter(|text| !text.is_empty() && js_length(text) <= MAX_STEP_ID_LENGTH)?;
    let digest = digest
        .as_str()
        .filter(|text| js_length(text) == TARGETS_DIGEST_LENGTH)?;
    Some(ApprovalRound {
        project_id: id(project_id)?,
        run_id: id(run_id)?,
        security_case_id: id(case_id)?,
        step_index: u32::try_from(step_index).ok()?,
        step_id: step_id.to_owned(),
        targets_digest: digest.to_owned(),
    })
}

/// `text` as JavaScript's `trim` leaves it.
fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// What a step proposed to act on, as a press is held to it (`getTargetsDigest`): its action,
/// its connection, and the targets it proposed. A step that proposes the same things digests
/// the same, however its results are stored.
pub fn targets_digest(action: &str, connection_id: Option<&Value>, targets: &[Value]) -> String {
    let connection = connection_id
        .and_then(Value::as_str)
        .map(str::to_lowercase)
        .unwrap_or_default();
    let mut proposed: Vec<String> = targets
        .iter()
        .filter(|target| target.get("state").and_then(Value::as_str) == Some("Proposed"))
        .filter_map(|target| target.get("value").and_then(Value::as_str))
        .map(|value| js_trim(value).to_lowercase())
        .collect();
    // As JavaScript's `sort`: by UTF-16 code units.
    proposed.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let text = json!([action, connection, proposed]).to_string();
    let mut digest = URL_SAFE_NO_PAD.encode(Sha256::digest(text.as_bytes()));
    digest.truncate(TARGETS_DIGEST_LENGTH);
    digest
}

/// How the step a run's approval is about went after it was approved
/// (`SecurityPlaybookApprovalProgress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    /// Queued or under way.
    Running,
    /// Done, at `completed_at`.
    Done { completed_at: Option<DateTime<Utc>> },
    /// Skipped, at `completed_at`: it had nothing to do, and why, as the case says it.
    Skipped {
        completed_at: Option<DateTime<Utc>>,
        reason: MarkdownText,
    },
    /// Failed, at `completed_at`, with what went wrong.
    Failed {
        completed_at: Option<DateTime<Utc>>,
        error: String,
    },
    /// The run was cancelled before the step ran.
    CancelledBeforeRun,
    /// The run ended otherwise before the step ran.
    StoppedBeforeRun,
}

/// Where an approval stands (`SecurityPlaybookApprovalStanding`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// The run waits on the step.
    Waiting,
    /// Approved, by whom and when, and how the step went since.
    Approved {
        decided_by: Option<Uuid>,
        decided_at: Option<DateTime<Utc>>,
        progress: Progress,
    },
    /// Rejected, by whom and when.
    Rejected {
        decided_by: Option<Uuid>,
        decided_at: Option<DateTime<Utc>>,
    },
    /// The run stopped waiting with nobody deciding.
    NoLongerWaiting { is_run_cancelled: bool },
}

/// Catalogue title for a security playbook action (`SECURITY_PLAYBOOK_ACTIONS`,
/// `getSecurityPlaybookActionTitleWords`), falling back to `action` when unknown.
pub fn action_title(action: &str) -> &str {
    match action {
        "Assign Case" => "Assign the case",
        "Set Case Priority" => "Set the priority",
        "Set Case Status" => "Set the status",
        "Add Case Note" => "Add a note",
        "Add Case Labels" => "Add labels",
        "Add Case Tasks" => "Add tasks",
        "Check Threat Intel" => "Check entities against threat intel",
        "Look Up Entity Activity" => "Look up entity activity",
        "Preserve Evidence" => "Preserve the evidence",
        "Email People" => "Email people",
        "Notify Data Store Owners" => "Notify data store owners",
        "Post to Slack" => "Post to Slack",
        "Post to Microsoft Teams" => "Post to Microsoft Teams",
        "Post Status Page Announcement" => "Post a status page announcement",
        "Page On-Call" => "Page on-call",
        "Declare Incident" => "Declare an incident",
        "Suspend Okta User" => "Suspend the user in Okta",
        "End Okta Sessions" => "End the user's Okta sessions",
        "Contain CrowdStrike Host" => "Contain the host in CrowdStrike",
        "Isolate Defender Device" => "Isolate the device in Microsoft Defender",
        "Quarantine NeuVector Workload" => "Quarantine the container in NeuVector",
        "Disable Entra ID User" => "Disable the user in Microsoft Entra ID",
        "Sign Out Entra ID User" => "Sign the user out of Microsoft Entra ID",
        "Suspend Google Workspace User" => "Suspend the user in Google Workspace",
        "Sign Out Google Workspace User" => "Sign the user out of Google Workspace",
        "Unsuspend Okta User" => "Unsuspend the user in Okta",
        "Lift CrowdStrike Containment" => "Lift containment in CrowdStrike",
        "Release Defender Device" => "Release the device in Microsoft Defender",
        "Unquarantine NeuVector Workload" => "Release the container in NeuVector",
        "Enable Entra ID User" => "Enable the user in Microsoft Entra ID",
        "Unsuspend Google Workspace User" => "Unsuspend the user in Google Workspace",
        "Block Data Store Public Access" => "Block public access to data stores",
        "Revoke Data Store Sharing" => "Revoke data store sharing",
        "Block Address" => "Block the address",
        "Lift Address Block" => "Lift the block on the address",
        "Send Webhook" => "Send a webhook",
        "Run Workflow" => "Run a workflow",
        "Run Runbook" => "Run a runbook",
        "Fix With AI" => "Fix the code with AI",
        "Stop Run" => "Stop the run",
        other => other,
    }
}

/// Whether `action` acts on the case's users, hosts, containers or addresses
/// (`actsOnSecurityEntities`).
pub fn acts_on_entities(action: &str) -> bool {
    matches!(
        action,
        "Suspend Okta User"
            | "End Okta Sessions"
            | "Contain CrowdStrike Host"
            | "Isolate Defender Device"
            | "Quarantine NeuVector Workload"
            | "Disable Entra ID User"
            | "Sign Out Entra ID User"
            | "Suspend Google Workspace User"
            | "Sign Out Google Workspace User"
            | "Unsuspend Okta User"
            | "Lift CrowdStrike Containment"
            | "Release Defender Device"
            | "Unquarantine NeuVector Workload"
            | "Enable Entra ID User"
            | "Unsuspend Google Workspace User"
            | "Block Address"
            | "Lift Address Block"
    )
}

/// The action that undoes `action`, or `None` when nothing undoes it (`getSecurityPlaybookUndoAction`).
pub fn undo_action_of(action: &str) -> Option<&'static str> {
    match action {
        "Suspend Okta User" => Some("Unsuspend Okta User"),
        "Contain CrowdStrike Host" => Some("Lift CrowdStrike Containment"),
        "Isolate Defender Device" => Some("Release Defender Device"),
        "Quarantine NeuVector Workload" => Some("Unquarantine NeuVector Workload"),
        "Disable Entra ID User" => Some("Enable Entra ID User"),
        "Suspend Google Workspace User" => Some("Unsuspend Google Workspace User"),
        "Block Address" => Some("Lift Address Block"),
        _ => None,
    }
}

/// Who or what asked for the approval (`SecurityPlaybookApprovalSource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalSource {
    /// A playbook run started automatically or by hand without a person name.
    Playbook {
        playbook_name: String,
        trigger: String,
    },
    /// A person who started a playbook by hand, or a one-step run from the case (`playbook_name` empty).
    Person {
        person_name: String,
        playbook_name: String,
    },
    /// An automatic response policy.
    AutomaticResponse { policy_name: String },
    /// OneUptime AI working the case.
    OneUptimeAi,
}

/// Evidence lines carried in an approval message (`SecurityPlaybookApprovalEvidence`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalEvidence {
    /// Request outcomes behind the case's detections.
    Requests {
        rejected: u64,
        reached_app: u64,
        errored: u64,
        reached_database: u64,
    },
    /// Entities on the case known to threat intel (besides targets already reasoned as Threat Intel).
    ThreatIntel(Vec<String>),
    /// Nothing the step acts on is on the project's protected list.
    NotProtected,
    /// Proposed block addresses verified not to belong to the project.
    NotOwnAddress(Vec<String>),
    /// Proposed block addresses verified not to have been used by a signed-in user.
    NoSignedInUser(Vec<String>),
}

/// One target row shown in an approval message (`SecurityPlaybookApprovalTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalTargetView {
    pub value: String,
    pub reason: String,
    pub state: String,
    pub detail: Option<String>,
    pub protected_by: Option<String>,
    pub undone_by_name: Option<String>,
    pub undone_at: Option<DateTime<Utc>>,
}

impl ApprovalTargetView {
    /// One the step proposes to act on, and why.
    pub fn proposed(value: &str, reason: &str) -> Self {
        Self {
            value: value.to_owned(),
            reason: reason.to_owned(),
            state: "Proposed".to_owned(),
            detail: None,
            protected_by: None,
            undone_by_name: None,
            undone_at: None,
        }
    }
}

/// A run's approval of one step, read from the run as it is stored (`SecurityPlaybookApprovalReader`
/// `.read`, without the case and the evidence).
#[derive(Debug, Clone, PartialEq)]
pub struct RunApproval {
    pub round: ApprovalRound,
    /// The step's action.
    pub action: String,
    /// Connection ID configured on the step, when present.
    pub connection_id: Option<Uuid>,
    /// The step's targets, as its result stores them.
    pub targets: Vec<Value>,
    pub standing: Standing,
    /// Who started the run, for a run a person started.
    pub started_by: Option<Uuid>,
    pub playbook_name: String,
    /// What triggered the run (`Case Opened`, `Manual`, `OneUptime AI`, `Automatic Response`, ...).
    pub trigger: String,
    /// True when the run has no playbook behind it and a single one-step action.
    pub is_one_step_run: bool,
    /// Automatic response policy that started the run, if any.
    pub automatic_response_policy_id: Option<Uuid>,
}

impl RunApproval {
    /// The targets the step proposes, in the order it proposed them (`getProposedTargets`).
    pub fn proposed(&self) -> Vec<&str> {
        proposed_values(&self.targets)
    }
}

/// The values of the targets a step proposes, in the order it proposed them.
fn proposed_values(targets: &[Value]) -> Vec<&str> {
    targets
        .iter()
        .filter(|target| target.get("state").and_then(Value::as_str) == Some("Proposed"))
        .filter_map(|target| target.get("value").and_then(Value::as_str))
        .collect()
}

/// A run as its row stores it, for [`read_run_approval`].
#[derive(Debug, Clone)]
pub struct StoredRun<'a> {
    pub project_id: Uuid,
    pub run_id: Uuid,
    pub security_case_id: Option<Uuid>,
    pub security_playbook_id: Option<Uuid>,
    pub automatic_response_policy_id: Option<Uuid>,
    pub trigger: &'a str,
    pub status: &'a str,
    pub steps: &'a Value,
    pub step_results: &'a Value,
    pub started_by: Option<Uuid>,
    pub playbook_name: &'a str,
}

/// The run statuses a run ends in (`FINISHED_SECURITY_PLAYBOOK_RUN_STATUSES`).
fn is_finished_run_status(status: &str) -> bool {
    matches!(
        status,
        "Succeeded" | "Failed" | "Cancelled" | "Rejected" | "Completed"
    )
}

/// A list stored as JSON, or as the JSON text of one.
fn stored_list(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::Array(items) => Some(items.clone()),
        Value::String(text) => match serde_json::from_str::<Value>(text.trim()) {
            Ok(Value::Array(items)) => Some(items),
            _ => None,
        },
        Value::Null => Some(Vec::new()),
        _ => None,
    }
}

fn moment(value: Option<&Value>) -> Option<DateTime<Utc>> {
    value
        .and_then(Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|at| at.with_timezone(&Utc))
}

/// The approval of the step at `step_index` of `run` (`SecurityPlaybookApprovalReader.read`):
/// the step by its place, its result by the step's id, and where it stands. `None` for a run
/// with no case, or a step that is not there.
pub fn read_run_approval(run: &StoredRun<'_>, step_index: u32) -> Option<RunApproval> {
    let security_case_id = run.security_case_id?;
    let steps = stored_list(run.steps)?;
    let step = steps.get(usize::try_from(step_index).ok()?)?;
    let step_id = step.get("id").and_then(Value::as_str)?.to_owned();
    let action = step
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let results = stored_list(run.step_results).unwrap_or_default();
    let result = results
        .iter()
        .find(|result| result.get("stepId").and_then(Value::as_str) == Some(step_id.as_str()));
    let result_text = |key: &str| {
        result
            .and_then(|result| result.get(key))
            .and_then(Value::as_str)
    };
    let targets: Vec<Value> = result
        .and_then(|result| result.get("targets"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let approval = result.and_then(|result| result.get("approval"));
    let decision = approval
        .and_then(|approval| approval.get("decision"))
        .and_then(Value::as_str)
        .filter(|decision| matches!(*decision, "Approved" | "Rejected"));
    let decided_by = approval
        .and_then(|approval| approval.get("decidedByUserId"))
        .and_then(Value::as_str)
        .and_then(|id| Uuid::try_parse(id).ok());
    let decided_at = moment(approval.and_then(|approval| approval.get("decidedAt")));
    let standing = match decision {
        None if run.status == "Waiting for Approval"
            && result_text("status") == Some("Waiting for Approval") =>
        {
            Standing::Waiting
        }
        None => Standing::NoLongerWaiting {
            is_run_cancelled: run.status == "Cancelled",
        },
        Some("Rejected") => Standing::Rejected {
            decided_by,
            decided_at,
        },
        Some(_) => {
            let completed_at = moment(result.and_then(|result| result.get("completedAt")));
            let progress = match result_text("status") {
                Some("Succeeded") => Progress::Done { completed_at },
                Some("Skipped") => Progress::Skipped {
                    completed_at,
                    reason: FeedMarkdown::as_markdown(result_text("message").unwrap_or_default()),
                },
                Some("Failed") => Progress::Failed {
                    completed_at,
                    error: result_text("error").unwrap_or_default().to_owned(),
                },
                _ if run.status == "Cancelled" => Progress::CancelledBeforeRun,
                _ if is_finished_run_status(run.status) => Progress::StoppedBeforeRun,
                _ => Progress::Running,
            };
            Standing::Approved {
                decided_by,
                decided_at,
                progress,
            }
        }
    };
    let connection_id = step
        .pointer("/config/connectionId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::try_parse(id).ok());
    let is_one_step_run =
        run.security_playbook_id.is_none() && steps.len() == 1 && action == "Block Address";
    let targets_digest = targets_digest(&action, step.pointer("/config/connectionId"), &targets);
    Some(RunApproval {
        round: ApprovalRound {
            project_id: run.project_id,
            run_id: run.run_id,
            security_case_id,
            step_index,
            step_id,
            targets_digest,
        },
        action,
        connection_id,
        targets,
        standing,
        started_by: run.started_by,
        playbook_name: run.playbook_name.to_owned(),
        trigger: run.trigger.to_owned(),
        is_one_step_run,
        automatic_response_policy_id: run.automatic_response_policy_id,
    })
}

/// The field of the box of the proposed target at `index` (`getTargetField`).
pub fn target_field(index: usize) -> String {
    format!("{TARGET_FIELD_PREFIX}{index}")
}

/// Whether a Slack form's box was ticked (`isSlackBoxTicked`): the state Slack sends of the box's
/// block, `{ "<action id>": { "selected_options": [...] } }`.
pub fn is_slack_box_ticked(block: Option<&Value>) -> bool {
    block.and_then(Value::as_object).is_some_and(|elements| {
        elements.values().any(|element| {
            element
                .get("selected_options")
                .and_then(Value::as_array)
                .is_some_and(|options| {
                    options.iter().any(|option| {
                        option.get("value").and_then(Value::as_str) == Some(SLACK_TICKED_VALUE)
                    })
                })
        })
    })
}

/// Whether a Microsoft Teams card's box came back ticked: Teams sends a toggle's value as text.
pub fn is_teams_box_ticked(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true))) || value.and_then(Value::as_str) == Some("true")
}

/// `text`, cut to `max` characters with an ellipsis (`cut`).
fn cut(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        let mut kept: String = text.chars().take(max.saturating_sub(1)).collect();
        kept.push('…');
        kept
    } else {
        text.to_owned()
    }
}

/// A target Approve Some's form lists: what its box says, and the target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormTarget {
    /// The target and why it is one.
    pub label: String,
    /// The target itself.
    pub value: String,
}

/// What Approve Some's form is drawn from: what the step does, and each target it proposes, in
/// the order it proposed them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApproveSomeForm {
    /// The approval, which the form's submission carries.
    pub round: ApprovalRound,
    /// The words of whoever opens it.
    pub words: ApprovalWords,
    /// What the step does.
    pub action: MarkdownText,
    pub targets: Vec<FormTarget>,
}

/// Approve Some's form as a Slack modal (`getApproveSomeForm`): what the step does and the form's
/// own sentence, then a box for each proposed target, ticked. Its submission carries the
/// button's value; the boxes left ticked are what the step acts on.
pub fn approve_some_modal(form: &ApproveSomeForm, token_signing_key: &str) -> Value {
    let label = |english: &str| form.words.label(english);
    let intro = label(FORM_INTRO);
    let mut blocks = slack_sections(&FeedMarkdown::join(
        &[MarkdownArg::from(&form.action), MarkdownArg::from(&intro)],
        "\n\n",
    ));
    for (index, target) in form.targets.iter().enumerate() {
        let field = target_field(index);
        let option = json!({
            "text": {
                "type": "plain_text",
                "text": cut(&target.value, SLACK_OPTION_TEXT_MAX_LENGTH)
            },
            "value": SLACK_TICKED_VALUE
        });
        blocks.push(json!({
            "type": "input",
            "block_id": field,
            // Left unticked, the box still submits.
            "optional": true,
            "label": { "type": "plain_text", "text": cut(&target.label, SLACK_LABEL_MAX_LENGTH) },
            "element": {
                "type": "checkboxes",
                "action_id": field,
                "options": [option.clone()],
                "initial_options": [option]
            }
        }));
    }
    json!({
        "type": "modal",
        "callback_id": SUBMIT_APPROVE_SOME,
        "private_metadata": encode_value(&form.round, token_signing_key),
        "title": { "type": "plain_text", "text": label(FORM_TITLE) },
        "submit": { "type": "plain_text", "text": label(BUTTON_APPROVE) },
        "close": { "type": "plain_text", "text": label(FORM_CANCEL) },
        "blocks": blocks
    })
}

/// Approve Some's form as a Microsoft Teams card (`buildApproveSomeCard`): its title, what the
/// step does and what the card asks, a box for each proposed target, ticked, and Approve, which
/// carries the button's value.
pub fn approve_some_card(form: &ApproveSomeForm, token_signing_key: &str) -> Value {
    let label = |english: &str| form.words.label(english);
    let mut body = vec![
        json!({ "type": "TextBlock", "text": label(FORM_TITLE), "size": "Large", "weight": "Bolder", "wrap": true }),
        json!({ "type": "TextBlock", "text": form.action.as_str(), "wrap": true, "spacing": "Medium" }),
        json!({ "type": "TextBlock", "text": label(FORM_INTRO), "wrap": true, "spacing": "Small" }),
    ];
    for (index, target) in form.targets.iter().enumerate() {
        body.push(json!({
            "type": "Input.Toggle",
            "id": target_field(index),
            "title": target.label,
            "value": "true",
            "valueOn": "true",
            "valueOff": "false",
            "wrap": true
        }));
    }
    json!({
        "type": "AdaptiveCard",
        "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
        "version": "1.5",
        "body": body,
        "actions": [{
            "type": "Action.Submit",
            "title": label(BUTTON_APPROVE),
            "style": "positive",
            "data": {
                "actionId": SUBMIT_APPROVE_SOME,
                "actionValue": encode_value(&form.round, token_signing_key)
            }
        }]
    })
}

/// The decision buttons of a waiting approval's message: Approve, Approve Some… for a step that
/// proposes two or more targets (leaving out the one leaves nothing to approve), and Reject, each
/// carrying the signed value. `(title, action id, value)`.
pub fn decision_buttons(
    round: &ApprovalRound,
    proposed: usize,
    token_signing_key: &str,
    words: ApprovalWords,
) -> Vec<(String, &'static str, String)> {
    let value = encode_value(round, token_signing_key);
    let mut buttons = vec![(words.label(BUTTON_APPROVE), APPROVE, value.clone())];
    if proposed > 1 {
        buttons.push((
            words.label(BUTTON_APPROVE_SOME),
            VIEW_APPROVE_SOME,
            value.clone(),
        ));
    }
    buttons.push((words.label(BUTTON_REJECT), REJECT, value));
    buttons
}

/// What a press is answered with, only to whoever pressed (`SecurityPlaybookApprovalAnswerKind`),
/// as [`ApprovalWords::answer`] words it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalAnswer {
    Approved,
    Rejected,
    /// Somebody decided first: who, and when, as the message words a moment in UTC.
    AlreadyApproved {
        person: String,
        time: String,
    },
    AlreadyRejected {
        person: String,
        time: String,
    },
    NoLongerWaiting,
    StartedTheRun,
    Changed,
    NotReadable,
    CouldNotCheck,
    KeepAtLeastOne,
}

/// What a press came to (`SecurityPlaybookApprovalPressOutcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PressOutcome {
    /// Approved or rejected by this press; the answer says so.
    Decided(String),
    /// Approve Some…: the form of the step's targets is to be opened.
    ShowForm(ApproveSomeForm),
    /// Nothing was done; the answer says why.
    Refused(String),
}

/// Where a press was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PressedIn {
    Slack,
    MicrosoftTeams,
}

impl PressedIn {
    /// How the case's timeline names it (`getWorkspaceTypeDisplayName`).
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Slack => "Slack",
            Self::MicrosoftTeams => "Microsoft Teams",
        }
    }
}

/// A press of Approve, Approve Some… (its button, or its form's submission) or Reject, by the
/// member the chat account is connected to, in the round's project. The value is verified
/// already ([`read_value`]).
#[derive(Debug, Clone)]
pub struct ApprovalPress<'a> {
    pub member: &'a ChatMember,
    pub action_id: &'a str,
    pub round: &'a ApprovalRound,
    /// Approve Some's submission: the fields of the boxes left ticked.
    pub ticked: &'a [String],
    pub pressed_in: PressedIn,
}

/// What decides a press: the playbook run's own decision, which the Dashboard's Approve and
/// Reject make too (`WorkspaceSecurityPlaybookApprovalActions.press`). The server wires the
/// Security product's; without it a press is answered that it could not be checked.
#[async_trait]
pub trait PlaybookApprovalPresses: Send + Sync + fmt::Debug {
    /// The press, acted on: who may decide, whether the step still waits on what the message
    /// showed, then the decision. Never failing: what went wrong is the answer.
    async fn press(&self, press: ApprovalPress<'_>) -> PressOutcome;
}

/// Optional security-domain evidence reader for playbook approval messages
/// (`SecurityPlaybookApprovalReader.readThreatIntelValues` & `readNotOwnAddresses`).
/// Wired by `ou-app` with ClickHouse and `ProtectedAddresses`; without it, threat-intel and
/// not-own-address evidence lines are omitted (matching Node's "never says more than it knows").
#[async_trait]
pub trait PlaybookApprovalEvidenceReader: Send + Sync + fmt::Debug {
    /// Returns the subset of `entity_values` that match active threat intel indicators in
    /// `project_id` (capped at `limit`).
    async fn threat_intel_values(
        &self,
        project_id: Uuid,
        entity_values: &[String],
        limit: usize,
    ) -> Vec<String>;

    /// Returns the subset of `proposed_values` verified not to be protected or owned by
    /// `project_id` (capped at `limit`).
    async fn not_own_addresses(
        &self,
        project_id: Uuid,
        proposed_values: &[String],
        limit: usize,
    ) -> Vec<String>;
}

/// A button's value, for the project it was read in: `None` for one this installation did not
/// sign (`readPressValue`).
pub fn read_press_value(value: &str, token_signing_key: Option<&str>) -> Option<ApprovalRound> {
    read_value(value, token_signing_key?)
}

/// The ticked fields of a Slack form's submission: its view's state.
pub fn slack_ticked_fields(view_state_values: Option<&Map<String, Value>>) -> Vec<String> {
    view_state_values
        .map(|values| {
            values
                .iter()
                .filter(|(field, block)| {
                    field.starts_with(TARGET_FIELD_PREFIX) && is_slack_box_ticked(Some(block))
                })
                .map(|(field, _)| field.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// The ticked fields of a Microsoft Teams card's submission: its data, with the boxes' values.
pub fn teams_ticked_fields(data: &Value) -> Vec<String> {
    data.as_object()
        .map(|values| {
            values
                .iter()
                .filter(|(field, value)| {
                    field.starts_with(TARGET_FIELD_PREFIX) && is_teams_box_ticked(Some(value))
                })
                .map(|(field, _)| field.clone())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn round() -> ApprovalRound {
        ApprovalRound {
            project_id: Uuid::from_u128(1),
            run_id: Uuid::from_u128(2),
            security_case_id: Uuid::from_u128(3),
            step_index: 2,
            step_id: "contain-user".to_owned(),
            targets_digest: "abcdefghijklmnopqrstuv".to_owned(),
        }
    }

    #[test]
    fn a_value_reads_back_only_as_this_installation_signed_it() {
        let value = encode_value(&round(), KEY);
        assert!(value.starts_with("spa1."));
        assert_eq!(read_value(&value, KEY), Some(round()));

        // Another key, one character changed, another prefix, the old unsigned shape.
        assert_eq!(read_value(&value, "another-key"), None);
        let mut changed = value.clone().into_bytes();
        if let Some(last) = changed.last_mut() {
            *last = if *last == b'A' { b'B' } else { b'A' };
        }
        assert_eq!(read_value(&String::from_utf8_lossy(&changed), KEY), None);
        assert_eq!(read_value(&value.replacen("spa1", "spa2", 1), KEY), None);
        assert_eq!(
            read_value(
                r#"{"runId":"00000000-0000-0000-0000-000000000002","stepIndex":0}"#,
                KEY
            ),
            None
        );
        assert_eq!(read_value("", KEY), None);
        assert_eq!(read_press_value(&value, None), None);
    }

    #[test]
    fn a_signed_value_with_fields_out_of_shape_is_refused() {
        let signed = |fields: Value| {
            let payload = URL_SAFE_NO_PAD.encode(fields.to_string().as_bytes());
            format!("spa1.{payload}.{}", sign(&payload, KEY))
        };
        let ok = signed(json!([
            "00000000-0000-0000-0000-000000000001",
            "00000000-0000-0000-0000-000000000002",
            "00000000-0000-0000-0000-000000000003",
            0,
            "s",
            "abcdefghijklmnopqrstuv"
        ]));
        assert!(read_value(&ok, KEY).is_some());
        for fields in [
            json!([
                "not-an-id",
                "00000000-0000-0000-0000-000000000002",
                "00000000-0000-0000-0000-000000000003",
                0,
                "s",
                "abcdefghijklmnopqrstuv"
            ]),
            json!([
                "00000000-0000-0000-0000-000000000001",
                "00000000-0000-0000-0000-000000000002",
                "00000000-0000-0000-0000-000000000003",
                1001,
                "s",
                "abcdefghijklmnopqrstuv"
            ]),
            json!([
                "00000000-0000-0000-0000-000000000001",
                "00000000-0000-0000-0000-000000000002",
                "00000000-0000-0000-0000-000000000003",
                -1,
                "s",
                "abcdefghijklmnopqrstuv"
            ]),
            json!([
                "00000000-0000-0000-0000-000000000001",
                "00000000-0000-0000-0000-000000000002",
                "00000000-0000-0000-0000-000000000003",
                0,
                "",
                "abcdefghijklmnopqrstuv"
            ]),
            json!([
                "00000000-0000-0000-0000-000000000001",
                "00000000-0000-0000-0000-000000000002",
                "00000000-0000-0000-0000-000000000003",
                0,
                "s",
                "short"
            ]),
            json!([
                "00000000-0000-0000-0000-000000000001",
                "00000000-0000-0000-0000-000000000002",
                "00000000-0000-0000-0000-000000000003",
                0,
                "s"
            ]),
        ] {
            assert_eq!(read_value(&signed(fields.clone()), KEY), None, "{fields}");
        }
    }

    #[test]
    fn the_digest_is_what_the_step_proposed_however_it_is_stored() {
        let targets = json!([
            { "value": " Bob@Acme.com ", "state": "Proposed" },
            { "value": "alice@acme.com", "state": "Proposed" },
            { "value": "ceo@acme.com", "state": "Protected" }
        ]);
        let reordered = json!([
            { "value": "ALICE@acme.com", "state": "Proposed" },
            { "value": "bob@acme.com", "state": "Proposed" }
        ]);
        let one = targets_digest(
            "Suspend Okta User",
            Some(&json!("Conn-1")),
            targets.as_array().map(Vec::as_slice).unwrap_or_default(),
        );
        assert_eq!(one.len(), TARGETS_DIGEST_LENGTH);
        assert_eq!(
            one,
            targets_digest(
                "Suspend Okta User",
                Some(&json!("conn-1")),
                reordered.as_array().map(Vec::as_slice).unwrap_or_default(),
            )
        );
        // Another action, connection or target is another digest.
        let only_bob = json!([{ "value": "bob@acme.com", "state": "Proposed" }]);
        for other in [
            targets_digest(
                "Suspend Okta User",
                None,
                targets.as_array().map(Vec::as_slice).unwrap_or_default(),
            ),
            targets_digest(
                "Block IP",
                Some(&json!("conn-1")),
                targets.as_array().map(Vec::as_slice).unwrap_or_default(),
            ),
            targets_digest(
                "Suspend Okta User",
                Some(&json!("conn-1")),
                only_bob.as_array().map(Vec::as_slice).unwrap_or_default(),
            ),
        ] {
            assert_ne!(one, other);
        }
        // Node's digest of `["Suspend Okta User","conn-1",["alice@acme.com","bob@acme.com"]]`.
        let expected = URL_SAFE_NO_PAD.encode(Sha256::digest(
            br#"["Suspend Okta User","conn-1",["alice@acme.com","bob@acme.com"]]"#,
        ));
        assert_eq!(one, expected[..TARGETS_DIGEST_LENGTH]);
    }

    #[test]
    fn approve_some_is_offered_for_two_targets_or_more() {
        let titles = |buttons: &[(String, &'static str, String)]| -> Vec<String> {
            buttons.iter().map(|(title, _, _)| title.clone()).collect()
        };
        let one = decision_buttons(&round(), 1, KEY, ApprovalWords::in_english());
        assert_eq!(titles(&one), [BUTTON_APPROVE, BUTTON_REJECT]);
        let two = decision_buttons(&round(), 2, KEY, ApprovalWords::in_language(Some("de")));
        assert_eq!(
            titles(&two),
            ["Genehmigen", "Teilweise genehmigen…", "Ablehnen"]
        );
        assert_eq!(
            two.iter().map(|(_, id, _)| *id).collect::<Vec<_>>(),
            vec![APPROVE, VIEW_APPROVE_SOME, REJECT]
        );
        assert!(two
            .iter()
            .all(|(_, _, value)| read_value(value, KEY) == Some(round())));
    }

    #[test]
    fn the_forms_tick_every_target_and_read_back_the_boxes_left_ticked() {
        let form = ApproveSomeForm {
            round: round(),
            words: ApprovalWords::in_language(Some("de")),
            action: FeedMarkdown::as_markdown("**Benutzer in Okta sperren**"),
            targets: vec![
                FormTarget {
                    label: "alice@acme.com: the case is grouped on it".to_owned(),
                    value: "alice@acme.com".to_owned(),
                },
                FormTarget {
                    label: "bob@acme.com".to_owned(),
                    value: "x".repeat(80),
                },
            ],
        };
        let modal = approve_some_modal(&form, KEY);
        assert_eq!(modal["callback_id"], SUBMIT_APPROVE_SOME);
        assert_eq!(modal["title"]["text"], "Teilweise genehmigen");
        assert_eq!(modal["submit"]["text"], "Genehmigen");
        assert_eq!(modal["close"]["text"], "Abbrechen");
        let intro = "Entfernen Sie den Haken bei allem, was der Schritt nicht anrühren soll. Auf den Rest wirkt er, in Ihrem Namen.";
        assert_eq!(
            modal["blocks"][0]["text"]["text"],
            format!("*Benutzer in Okta sperren*\n\n{intro}")
        );
        assert_eq!(
            read_value(modal["private_metadata"].as_str().unwrap_or_default(), KEY),
            Some(round())
        );
        assert_eq!(modal["blocks"][1]["block_id"], "approveTarget0");
        assert_eq!(
            modal["blocks"][1]["element"]["initial_options"][0]["value"],
            "value"
        );
        assert_eq!(
            modal["blocks"][2]["element"]["options"][0]["text"]["text"]
                .as_str()
                .map(|text| text.chars().count()),
            Some(75)
        );

        let state = json!({
            "approveTarget0": { "approveTarget0": { "selected_options": [{ "value": "value" }] } },
            "approveTarget1": { "approveTarget1": { "selected_options": [] } },
            "other": { "x": { "selected_options": [{ "value": "value" }] } }
        });
        assert_eq!(
            slack_ticked_fields(state.as_object()),
            vec!["approveTarget0".to_owned()]
        );

        let card = approve_some_card(&form, KEY);
        assert_eq!(card["body"][0]["text"], "Teilweise genehmigen");
        assert_eq!(card["body"][1]["text"], "**Benutzer in Okta sperren**");
        assert_eq!(card["body"][2]["text"], intro);
        assert_eq!(card["actions"][0]["title"], "Genehmigen");
        assert_eq!(card["body"][3]["type"], "Input.Toggle");
        assert_eq!(card["body"][3]["id"], "approveTarget0");
        assert_eq!(card["actions"][0]["data"]["actionId"], SUBMIT_APPROVE_SOME);
        let data = json!({ "approveTarget0": "false", "approveTarget1": "true", "actionId": SUBMIT_APPROVE_SOME });
        assert_eq!(
            teams_ticked_fields(&data),
            vec!["approveTarget1".to_owned()]
        );
    }

    /// The Slack form is written as a message is (#20906): bold is bold, and the name of a
    /// connection stands as it was typed.
    #[test]
    fn the_slack_form_names_the_connection_as_it_was_typed() {
        let words = ApprovalWords::in_english();
        let connection = "[EU] Okta & 3 * 4 <prod>";
        let action = words.action("Suspend User", Some(connection)).markdown;
        let form = ApproveSomeForm {
            round: round(),
            words,
            action: FeedMarkdown::as_markdown(&action),
            targets: Vec::new(),
        };
        let modal = approve_some_modal(&form, KEY);
        let said = modal["blocks"][0]["text"]["text"]
            .as_str()
            .unwrap_or_default();
        let (action, intro) = said.split_once("\n\n").unwrap_or_default();
        assert!(
            action.starts_with('*') && !action.contains("**"),
            "{action}"
        );
        assert!(
            action.ends_with("*, through [EU] Okta &amp; 3 * 4 &lt;prod&gt;"),
            "{action}"
        );
        assert_eq!(intro, words.label(FORM_INTRO));
    }

    fn make_run<'a>(
        case_id: Uuid,
        steps: &'a Value,
        status: &'a str,
        step_results: &'a Value,
    ) -> StoredRun<'a> {
        StoredRun {
            project_id: Uuid::new_v4(),
            run_id: Uuid::new_v4(),
            security_case_id: Some(case_id),
            security_playbook_id: None,
            automatic_response_policy_id: None,
            trigger: "Manual",
            status,
            steps,
            step_results,
            started_by: None,
            playbook_name: "PB",
        }
    }

    /// An approved step that was skipped is that, and says why, while its run goes on and however
    /// the run ends.
    #[test]
    fn an_approved_step_that_was_skipped_is_neither_running_nor_stopped() {
        let steps = json!([{ "id": "s1", "action": "Declare Incident" }]);
        let results = json!([{
            "stepId": "s1", "status": "Skipped", "completedAt": "2026-12-18T10:05:00.000Z",
            "message": "An incident is **already** declared.",
            "approval": { "decision": "Approved" },
        }]);
        let skipped = Standing::Approved {
            decided_by: None,
            decided_at: None,
            progress: Progress::Skipped {
                completed_at: moment(Some(&json!("2026-12-18T10:05:00Z"))),
                reason: FeedMarkdown::as_markdown("An incident is **already** declared."),
            },
        };
        for status in ["Running", "Succeeded", "Failed", "Cancelled"] {
            let run = make_run(Uuid::new_v4(), &steps, status, &results);
            let standing = read_run_approval(&run, 0).map(|approval| approval.standing);
            assert_eq!(standing.as_ref(), Some(&skipped), "{status}");
        }
    }

    #[test]
    fn a_run_is_read_however_its_steps_are_stored() {
        assert_eq!(action_of(REJECT), "reject this playbook step");
        assert_eq!(action_of(SUBMIT_APPROVE_SOME), "approve this playbook step");
        assert!(is_approval_action(VIEW_APPROVE_SOME));
        assert!(!is_approval_action("AcknowledgeIncident"));

        assert!(stored_list(&json!("[{\"id\":\"s1\"}]")).is_some());
        assert!(stored_list(&json!("not-array")).is_none());
        assert_eq!(stored_list(&Value::Null), Some(Vec::new()));
        assert_eq!(stored_list(&json!(42)), None);

        let steps_str = json!("[{\"id\":\"s1\",\"action\":\"Block Address\"}]");
        let case_id = Uuid::new_v4();
        let res_rej =
            json!([{"stepId":"s1","status":"Rejected","approval":{"decision":"Rejected"}}]);
        let r_rej = read_run_approval(&make_run(case_id, &steps_str, "Rejected", &res_rej), 0);
        assert!(matches!(
            r_rej.map(|a| a.standing),
            Some(Standing::Rejected { .. })
        ));
        let res_fail = json!([{"stepId":"s1","status":"Failed","error":"boom","approval":{"decision":"Approved"}}]);
        assert!(matches!(
            read_run_approval(&make_run(case_id, &steps_str, "Failed", &res_fail), 0)
                .map(|a| a.standing),
            Some(Standing::Approved {
                progress: Progress::Failed { .. },
                ..
            })
        ));
        let res_pending =
            json!([{"stepId":"s1","status":"Running","approval":{"decision":"Approved"}}]);
        assert!(matches!(
            read_run_approval(&make_run(case_id, &steps_str, "Cancelled", &res_pending), 0)
                .map(|a| a.standing),
            Some(Standing::Approved {
                progress: Progress::CancelledBeforeRun,
                ..
            })
        ));
        assert!(matches!(
            read_run_approval(&make_run(case_id, &steps_str, "Completed", &res_pending), 0)
                .map(|a| a.standing),
            Some(Standing::Approved {
                progress: Progress::StoppedBeforeRun,
                ..
            })
        ));
        assert!(matches!(
            read_run_approval(&make_run(case_id, &steps_str, "Running", &res_pending), 0)
                .map(|a| a.standing),
            Some(Standing::Approved {
                progress: Progress::Running,
                ..
            })
        ));
    }
}
