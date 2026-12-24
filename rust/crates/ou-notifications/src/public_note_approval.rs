//! Shared public note approval signing, verification, decision execution, and chat modal/card
//! builders for Slack, Microsoft Teams, and Mattermost (`WorkspacePublicNoteApproval.ts`,
//! `WorkspacePublicNoteApprovalActions.ts`, `A4-T3-17`).
//!
//! Button values carry a signed 9-tuple under a key derived from the installation's token
//! signing key (`pna1.<base64url-json>.<hmac-sha256-base64url>`). Nothing in the button decides
//! who may act: every press is read and decided as the OneUptime member the chat account is
//! connected to, checking read access, step approver membership, non-self-approval,
//! round/text freshness, and atomic CAS updates on the note table.

use aws_lc_rs::hmac as lc_hmac;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{SecondsFormat, Utc};
use ou_db_pg::{find_table, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::chat_members::{read_as_member, ChatMember, ChatRecordKind, ChatRefusal};
use crate::record_channels::log::{log_button_press, PressedAt};

/// Approve button action ID (`SlackActionType.ApprovePublicNote`).
pub const APPROVE_PUBLIC_NOTE: &str = "ApprovePublicNote";
/// Reject button action ID that opens the rejection reason modal/card (`SlackActionType.ViewRejectPublicNote`).
pub const VIEW_REJECT_PUBLIC_NOTE: &str = "ViewRejectPublicNote";
/// Reject modal/card submit action ID (`SlackActionType.SubmitRejectPublicNote`).
pub const SUBMIT_REJECT_PUBLIC_NOTE: &str = "SubmitRejectPublicNote";
/// Rejection reason input field name (`PUBLIC_NOTE_REJECT_REASON_FIELD`).
pub const PUBLIC_NOTE_REJECT_REASON_FIELD: &str = "reason";
/// Maximum rejection reason length (`PUBLIC_NOTE_APPROVAL_TEXT_MAX_LENGTH`).
pub const PUBLIC_NOTE_REJECT_REASON_MAX_LENGTH: usize = 2_000;

const VALUE_PREFIX: &str = "pna1";
const SIGNING_KEY_LABEL: &str = "workspace-public-note-approval-button";
const MAX_VALUE_LENGTH: usize = 1_024;
const MAX_STEP_ID_LENGTH: usize = 100;
const MAX_SUBMITTED_AT_LENGTH: usize = 64;
const TEXT_DIGEST_LENGTH: usize = 22;
const WAITING_FOR_APPROVAL: &str = "WaitingForApproval";

/// Returns `true` if `action_id` is one of the public note approval actions.
pub fn is_public_note_approval_action(action_id: &str) -> bool {
    matches!(
        action_id,
        APPROVE_PUBLIC_NOTE | VIEW_REJECT_PUBLIC_NOTE | SUBMIT_REJECT_PUBLIC_NOTE
    )
}

/// Which public note model a signed approval button refers to (`PublicNoteKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicNoteKind {
    Incident,
    IncidentEpisode,
    ScheduledMaintenance,
}

impl PublicNoteKind {
    /// Parses the wire string stored in the signed 9-tuple.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "Incident" => Some(Self::Incident),
            "IncidentEpisode" => Some(Self::IncidentEpisode),
            "ScheduledMaintenance" => Some(Self::ScheduledMaintenance),
            _ => None,
        }
    }

    /// Wire string stored in the signed 9-tuple.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::IncidentEpisode => "IncidentEpisode",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }

    /// Database table name holding the public note row.
    pub const fn note_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentPublicNote",
            Self::IncidentEpisode => "IncidentEpisodePublicNote",
            Self::ScheduledMaintenance => "ScheduledMaintenancePublicNote",
        }
    }

    /// `PublicNoteApprovalStep.eventType` value for this note kind.
    pub const fn approval_event_type(self) -> &'static str {
        match self {
            Self::Incident | Self::IncidentEpisode => "Incident",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }

    /// Corresponding [`ChatRecordKind`] for member record read checks.
    pub const fn record_kind(self) -> ChatRecordKind {
        match self {
            Self::Incident => ChatRecordKind::Incident,
            Self::IncidentEpisode => ChatRecordKind::IncidentEpisode,
            Self::ScheduledMaintenance => ChatRecordKind::ScheduledMaintenance,
        }
    }
}

/// Signed payload carried on `ApprovePublicNote`, `ViewRejectPublicNote`, and `SubmitRejectPublicNote`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicNoteApprovalValue {
    pub kind: PublicNoteKind,
    pub project_id: Uuid,
    pub record_id: Uuid,
    pub note_id: Uuid,
    pub submitted_at: String,
    pub step_id: String,
    pub is_final: bool,
    pub is_edit: bool,
    pub text_digest: String,
}

/// Decision submitted by an approver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicNoteDecision<'a> {
    Approve,
    Reject { reason: &'a str },
}

/// Result of executing a public note approval decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicNoteDecisionOutcome {
    /// Human-readable confirmation or news/refusal text to show to the pressing user.
    pub message: String,
    /// `true` when the decision actually moved the note's approval state.
    pub decided: bool,
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> lc_hmac::Tag {
    lc_hmac::sign(&lc_hmac::Key::new(lc_hmac::HMAC_SHA256, key), data)
}

fn sign_payload(payload: &str, token_signing_key: &str) -> String {
    let derived = hmac_sha256(token_signing_key.as_bytes(), SIGNING_KEY_LABEL.as_bytes());
    URL_SAFE_NO_PAD.encode(hmac_sha256(derived.as_ref(), payload.as_bytes()).as_ref())
}

/// Computes the 22-char base64url SHA-256 text digest matching `WorkspacePublicNoteApproval.getTextDigest`.
pub fn public_note_text_digest(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    URL_SAFE_NO_PAD
        .encode(digest)
        .chars()
        .take(TEXT_DIGEST_LENGTH)
        .collect()
}

/// Encodes and signs a [`PublicNoteApprovalValue`] matching `WorkspacePublicNoteApproval.encodeValue`.
pub fn encode_public_note_approval_value(
    value: &PublicNoteApprovalValue,
    token_signing_key: &str,
) -> String {
    let tuple = json!([
        value.kind.as_str(),
        value.project_id.to_string(),
        value.record_id.to_string(),
        value.note_id.to_string(),
        value.submitted_at,
        value.step_id,
        if value.is_final { 1 } else { 0 },
        if value.is_edit { 1 } else { 0 },
        value.text_digest,
    ]);
    let payload = URL_SAFE_NO_PAD.encode(tuple.to_string().as_bytes());
    let sig = sign_payload(&payload, token_signing_key);
    format!("{VALUE_PREFIX}.{payload}.{sig}")
}

/// Verifies and decodes a signed public note approval button value matching `WorkspacePublicNoteApproval.readValue`.
pub fn read_public_note_approval_value(
    raw: &str,
    token_signing_key: &str,
) -> Option<PublicNoteApprovalValue> {
    if raw.is_empty() || raw.len() > MAX_VALUE_LENGTH || token_signing_key.is_empty() {
        return None;
    }
    let mut parts = raw.split('.');
    let prefix = parts.next()?;
    let payload = parts.next()?;
    let signature = parts.next()?;
    if parts.next().is_some()
        || prefix != VALUE_PREFIX
        || payload.is_empty()
        || signature.is_empty()
    {
        return None;
    }
    let expected = sign_payload(payload, token_signing_key);
    if !bool::from(expected.as_bytes().ct_eq(signature.as_bytes())) {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let fields: Vec<Value> = serde_json::from_slice(&decoded).ok()?;
    if fields.len() != 9 {
        return None;
    }
    let kind = PublicNoteKind::parse(fields[0].as_str()?)?;
    let project_id = Uuid::parse_str(fields[1].as_str()?).ok()?;
    let record_id = Uuid::parse_str(fields[2].as_str()?).ok()?;
    let note_id = Uuid::parse_str(fields[3].as_str()?).ok()?;
    let submitted_at = fields[4]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= MAX_SUBMITTED_AT_LENGTH)?
        .to_owned();
    let step_id = fields[5]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= MAX_STEP_ID_LENGTH)?
        .to_owned();
    let is_final = match fields[6].as_u64()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let is_edit = match fields[7].as_u64()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let text_digest = fields[8]
        .as_str()
        .filter(|s| s.len() == TEXT_DIGEST_LENGTH)?
        .to_owned();
    Some(PublicNoteApprovalValue {
        kind,
        project_id,
        record_id,
        note_id,
        submitted_at,
        step_id,
        is_final,
        is_edit,
        text_digest,
    })
}

/// Validates a public note rejection reason, returning an error message if invalid.
pub fn validate_reject_reason(raw: Option<&str>) -> Result<String, String> {
    let trimmed = raw.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return Err("Please say why you are rejecting this public note.".to_owned());
    }
    if trimmed.chars().count() > PUBLIC_NOTE_REJECT_REASON_MAX_LENGTH {
        return Err(format!(
            "A reason may have at most {PUBLIC_NOTE_REJECT_REASON_MAX_LENGTH} characters."
        ));
    }
    Ok(trimmed.to_owned())
}

/// Builds the Slack modal opened by `ViewRejectPublicNote`.
pub fn build_slack_reject_public_note_modal(signed_value: &str) -> Value {
    json!({
        "type": "modal",
        "callback_id": SUBMIT_REJECT_PUBLIC_NOTE,
        "private_metadata": signed_value,
        "title": { "type": "plain_text", "text": "Reject public note?" },
        "submit": { "type": "plain_text", "text": "Reject" },
        "close": { "type": "plain_text", "text": "Cancel" },
        "blocks": [
            {
                "type": "section",
                "text": {
                    "type": "mrkdwn",
                    "text": "It will not be published. Its author sees your reason and can change the note and send it again."
                }
            },
            {
                "type": "input",
                "block_id": PUBLIC_NOTE_REJECT_REASON_FIELD,
                "label": { "type": "plain_text", "text": "Why are you rejecting it?" },
                "element": {
                    "type": "plain_text_input",
                    "action_id": PUBLIC_NOTE_REJECT_REASON_FIELD,
                    "multiline": true,
                    "max_length": PUBLIC_NOTE_REJECT_REASON_MAX_LENGTH,
                    "placeholder": {
                        "type": "plain_text",
                        "text": "e.g. Please do not name the vendor until legal has reviewed the wording."
                    }
                }
            }
        ]
    })
}

/// Builds the Microsoft Teams Adaptive Card opened by `ViewRejectPublicNote`.
pub fn build_teams_reject_public_note_card(signed_value: &str) -> Value {
    json!({
        "type": "AdaptiveCard",
        "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
        "version": "1.5",
        "body": [
            {
                "type": "TextBlock",
                "text": "Reject this public note?",
                "size": "Large",
                "weight": "Bolder"
            },
            {
                "type": "TextBlock",
                "text": "It will not be published. Its author sees your reason and can change the note and send it again.",
                "wrap": true
            },
            {
                "type": "Input.Text",
                "id": PUBLIC_NOTE_REJECT_REASON_FIELD,
                "label": "Why are you rejecting it?",
                "isMultiline": true,
                "isRequired": true,
                "maxLength": PUBLIC_NOTE_REJECT_REASON_MAX_LENGTH,
                "errorMessage": "Please say why you are rejecting this public note.",
                "placeholder": "e.g. Please do not name the vendor until legal has reviewed the wording."
            }
        ],
        "actions": [
            {
                "type": "Action.Submit",
                "title": "Reject",
                "data": {
                    "actionId": SUBMIT_REJECT_PUBLIC_NOTE,
                    "actionValue": signed_value
                }
            }
        ]
    })
}

/// Standard unverified-button message matching `WorkspacePublicNoteApprovalActions.getUnverifiedMessage`.
pub const UNVERIFIED_PUBLIC_NOTE_APPROVAL_MESSAGE: &str =
    "This button could not be verified, so nothing was decided. Open the public note in OneUptime instead.";

/// Standard gone-note message matching `WorkspacePublicNoteApprovalActions.getGoneMessage`.
pub const GONE_PUBLIC_NOTE_APPROVAL_MESSAGE: &str =
    "This public note is no longer in OneUptime. It may have been deleted.";

#[derive(Debug)]
struct StepRule {
    id: String,
    name: String,
    user_ids: Vec<Uuid>,
    team_ids: Vec<Uuid>,
}

async fn load_approval_steps(
    pool: &PgPool,
    project_id: Uuid,
    event_type: &str,
) -> Result<Vec<StepRule>, String> {
    let rows = sqlx::query(
        r#"
        SELECT s."_id",
               COALESCE(s."name", '') AS "name",
               COALESCE(ARRAY(
                   SELECT su."userId"
                   FROM "PublicNoteApprovalStepUser" su
                   WHERE su."publicNoteApprovalStepId" = s."_id"
               ), ARRAY[]::uuid[]) AS "userIds",
               COALESCE(ARRAY(
                   SELECT st."teamId"
                   FROM "PublicNoteApprovalStepTeam" st
                   WHERE st."publicNoteApprovalStepId" = s."_id"
               ), ARRAY[]::uuid[]) AS "teamIds"
        FROM "PublicNoteApprovalStep" s
        WHERE s."projectId" = $1
          AND s."eventType" = $2
          AND s."deletedAt" IS NULL
        ORDER BY s."order" ASC, s."createdAt" ASC, s."_id" ASC
        "#,
    )
    .bind(project_id)
    .bind(event_type)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Could not read approval steps: {err}"))?;

    let mut steps = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|err| format!("Invalid step id: {err}"))?;
        let name: String = row.try_get("name").unwrap_or_default();
        let user_ids: Vec<Uuid> = row.try_get("userIds").unwrap_or_default();
        let team_ids: Vec<Uuid> = row.try_get("teamIds").unwrap_or_default();
        steps.push(StepRule {
            id: id.to_string(),
            name,
            user_ids,
            team_ids,
        });
    }
    Ok(steps)
}

async fn load_member_team_ids(pool: &PgPool, project_id: Uuid, user_id: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar(
        r#"
        SELECT "teamId"
        FROM "TeamMember"
        WHERE "projectId" = $1
          AND "userId" = $2
          AND "hasAcceptedInvitation" = TRUE
          AND "deletedAt" IS NULL
        "#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default()
}

/// Verifies member read access, freshness (`submittedAt`, `textDigest`, `stepId`), approver
/// eligibility, and atomically executes Approve or Reject on a waiting public note (`A4-T3-17`).
pub async fn decide_public_note_approval(
    pool: &PgPool,
    service: &PgService,
    member: &ChatMember,
    value: &PublicNoteApprovalValue,
    decision: PublicNoteDecision<'_>,
    pressed_at: PressedAt<'_>,
) -> Result<PublicNoteDecisionOutcome, ChatRefusal> {
    let (action_label, button) = match decision {
        PublicNoteDecision::Approve => ("approve this public note", "approve_public_note"),
        PublicNoteDecision::Reject { .. } => ("reject this public note", "reject_public_note"),
    };

    if member.project_id != value.project_id {
        return Err(ChatRefusal::Said(
            UNVERIFIED_PUBLIC_NOTE_APPROVAL_MESSAGE.to_owned(),
        ));
    }

    // 1. Verify member can read the parent record (enforces RBAC & private record visibility).
    read_as_member(
        service,
        pool,
        member,
        value.kind.record_kind(),
        value.record_id,
        &[],
        action_label,
    )
    .await?;

    // 2. Load the public note row as root (including server-managed approval columns).
    let note_table_name = value.kind.note_table();
    let Some(table) = find_table(note_table_name) else {
        return Err(ChatRefusal::Said(
            GONE_PUBLIC_NOTE_APPROVAL_MESSAGE.to_owned(),
        ));
    };
    let select: Map<String, Value> = [
        "_id",
        "projectId",
        "version",
        "note",
        "pendingNote",
        "isPublished",
        "approvalStatus",
        "approval",
        "createdByUserId",
    ]
    .iter()
    .map(|col| ((*col).to_owned(), Value::Bool(true)))
    .collect();

    let Some(row) = service
        .find_one_by_id(
            table,
            value.note_id,
            Some(&select),
            &InteractionProps::root(),
        )
        .await
        .map_err(|_| ChatRefusal::Said(GONE_PUBLIC_NOTE_APPROVAL_MESSAGE.to_owned()))?
    else {
        return Ok(PublicNoteDecisionOutcome {
            message: GONE_PUBLIC_NOTE_APPROVAL_MESSAGE.to_owned(),
            decided: false,
        });
    };

    let row_project_id = row
        .get("projectId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    if row_project_id != Some(value.project_id) {
        return Ok(PublicNoteDecisionOutcome {
            message: GONE_PUBLIC_NOTE_APPROVAL_MESSAGE.to_owned(),
            decided: false,
        });
    }

    let approval_status = row
        .get("approvalStatus")
        .and_then(Value::as_str)
        .unwrap_or("");
    if approval_status != WAITING_FOR_APPROVAL {
        let news = match approval_status {
            "Approved" => "This public note was already approved and published.",
            "Rejected" => "This public note was already rejected.",
            _ => "This public note is no longer waiting for approval.",
        };
        return Ok(PublicNoteDecisionOutcome {
            message: news.to_owned(),
            decided: false,
        });
    }

    let mut approval_obj = row
        .get("approval")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let current_submitted_at = approval_obj
        .get("submittedAt")
        .and_then(Value::as_str)
        .unwrap_or("");
    if current_submitted_at != value.submitted_at {
        return Ok(PublicNoteDecisionOutcome {
            message: "This public note was edited or resubmitted since this message was sent, so nothing was decided. Review the latest approval message or open it in OneUptime.".to_owned(),
            decided: false,
        });
    }

    let text_to_approve = if value.is_edit {
        row.get("pendingNote").and_then(Value::as_str).unwrap_or("")
    } else {
        row.get("note").and_then(Value::as_str).unwrap_or("")
    };
    if public_note_text_digest(text_to_approve) != value.text_digest {
        return Ok(PublicNoteDecisionOutcome {
            message: "The text of this public note changed after this message was sent, so nothing was decided. Open the public note in OneUptime to review the current text.".to_owned(),
            decided: false,
        });
    }

    // 3. Determine current step position and verify eligibility.
    let steps = load_approval_steps(pool, value.project_id, value.kind.approval_event_type())
        .await
        .map_err(ChatRefusal::Said)?;
    if steps.is_empty() {
        return Err(ChatRefusal::Said(
            "No approval step is set up for this project. Add one in Settings so public notes can be approved.".to_owned(),
        ));
    }

    let mut approvals = approval_obj
        .get("approvals")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let last_approved_idx = approvals
        .iter()
        .filter_map(|entry| entry.get("stepId").and_then(Value::as_str))
        .filter_map(|sid| steps.iter().position(|s| s.id.eq_ignore_ascii_case(sid)))
        .max();
    let current_idx = match last_approved_idx {
        Some(last) => (last + 1).min(steps.len() - 1),
        None => 0,
    };
    let Some(current_step) = steps.get(current_idx) else {
        return Err(ChatRefusal::Said(
            "No approval step is set up for this project.".to_owned(),
        ));
    };
    let is_final_now = current_idx + 1 >= steps.len();

    if !current_step.id.eq_ignore_ascii_case(&value.step_id) || (is_final_now && !value.is_final) {
        return Ok(PublicNoteDecisionOutcome {
            message: "This approval step has already moved on or the project's approval steps changed since this message was sent, so nothing was decided.".to_owned(),
            decided: false,
        });
    }

    let user_team_ids = load_member_team_ids(pool, value.project_id, member.user_id).await;
    let is_step_approver = current_step.user_ids.contains(&member.user_id)
        || current_step
            .team_ids
            .iter()
            .any(|tid| user_team_ids.contains(tid));
    if !is_step_approver {
        return Err(ChatRefusal::Said(
            "You are not listed as an approver on this approval step.".to_owned(),
        ));
    }

    let submitted_by = approval_obj
        .get("submittedByUserId")
        .and_then(Value::as_str)
        .or_else(|| row.get("createdByUserId").and_then(Value::as_str));
    if submitted_by.is_some_and(|uid| uid.eq_ignore_ascii_case(&member.user_id.to_string())) {
        return Err(ChatRefusal::Said(
            "You cannot approve or reject a public note that you sent for approval.".to_owned(),
        ));
    }
    if approvals.iter().any(|entry| {
        entry
            .get("userId")
            .and_then(Value::as_str)
            .is_some_and(|uid| uid.eq_ignore_ascii_case(&member.user_id.to_string()))
    }) {
        return Err(ChatRefusal::Said(
            "You already approved an earlier step of this public note, so another approver must decide this step.".to_owned(),
        ));
    }

    // 4. Build atomic CAS update on version + approvalStatus.
    let now_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let mut update_data = Map::new();
    let outcome_msg: String;

    match decision {
        PublicNoteDecision::Approve => {
            approvals.push(json!({
                "stepId": current_step.id,
                "stepName": current_step.name,
                "userId": member.user_id.to_string(),
                "approvedAt": now_iso,
            }));
            approval_obj.insert("approvals".to_owned(), Value::Array(approvals));
            if is_final_now {
                update_data.insert("approvalStatus".to_owned(), json!("Approved"));
                update_data.insert("isPublished".to_owned(), json!(true));
                if value.is_edit {
                    update_data.insert("note".to_owned(), json!(text_to_approve));
                    update_data.insert("pendingNote".to_owned(), Value::Null);
                }
                outcome_msg =
                    "✅ You approved this public note. It is now published on status pages."
                        .to_owned();
            } else {
                let next_step = steps.get(current_idx + 1);
                let next_label = next_step
                    .map(|s| s.name.trim())
                    .filter(|s| !s.is_empty())
                    .map(|n| format!(" ({n})"))
                    .unwrap_or_default();
                outcome_msg = format!(
                    "✅ You approved this public note for step {} of {}. It now waits for step {} of {}{next_label}.",
                    current_idx + 1,
                    steps.len(),
                    current_idx + 2,
                    steps.len()
                );
            }
            update_data.insert("approval".to_owned(), Value::Object(approval_obj));
        }
        PublicNoteDecision::Reject { reason } => {
            let clean = validate_reject_reason(Some(reason)).map_err(ChatRefusal::Said)?;
            approval_obj.insert(
                "rejected".to_owned(),
                json!({
                    "stepId": current_step.id,
                    "stepName": current_step.name,
                    "userId": member.user_id.to_string(),
                    "rejectedAt": now_iso,
                    "reason": clean,
                }),
            );
            update_data.insert("approvalStatus".to_owned(), json!("Rejected"));
            update_data.insert("approval".to_owned(), Value::Object(approval_obj));
            outcome_msg =
                "❌ You rejected this public note. It was not published and its author has been notified.".to_owned();
        }
    }

    let mut query = Map::new();
    query.insert("_id".to_owned(), json!(value.note_id.to_string()));
    query.insert("projectId".to_owned(), json!(value.project_id.to_string()));
    query.insert("approvalStatus".to_owned(), json!(WAITING_FOR_APPROVAL));
    if let Some(version) = row.get("version").and_then(Value::as_i64) {
        query.insert("version".to_owned(), json!(version));
    }

    let updated = service
        .update_one_by(
            table,
            query,
            update_data,
            &InteractionProps {
                ignore_hooks: true,
                ..InteractionProps::root()
            },
        )
        .await
        .map_err(|err| ChatRefusal::Said(format!("Could not save approval decision: {err}")))?;

    if updated == 0 {
        return Ok(PublicNoteDecisionOutcome {
            message: "This public note changed a moment ago, so nothing was decided. Open it in OneUptime to see its current status.".to_owned(),
            decided: false,
        });
    }

    let record = (value.kind.record_kind(), value.record_id);
    log_button_press(pool, member, pressed_at, button, Some(record)).await;
    Ok(PublicNoteDecisionOutcome {
        message: outcome_msg,
        decided: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a4_t3_17_public_note_approval_signing_roundtrip_and_tamper_rejection() {
        let key = "test-signing-key-for-public-note-approvals";
        let val = PublicNoteApprovalValue {
            kind: PublicNoteKind::Incident,
            project_id: Uuid::new_v4(),
            record_id: Uuid::new_v4(),
            note_id: Uuid::new_v4(),
            submitted_at: "2026-12-23T01:02:03.000Z".to_owned(),
            step_id: Uuid::new_v4().to_string(),
            is_final: true,
            is_edit: false,
            text_digest: public_note_text_digest("Investigating elevated latency."),
        };
        let encoded = encode_public_note_approval_value(&val, key);
        assert!(encoded.starts_with("pna1."));
        let decoded = read_public_note_approval_value(&encoded, key);
        assert_eq!(decoded, Some(val));
        assert_eq!(read_public_note_approval_value(&encoded, "wrong-key"), None);
        let tampered = format!("{encoded}x");
        assert_eq!(read_public_note_approval_value(&tampered, key), None);
        assert!(validate_reject_reason(Some("   ")).is_err());
        assert_eq!(
            validate_reject_reason(Some(" Needs legal review ")),
            Ok("Needs legal review".to_owned())
        );
    }
}
