//! The approval of public notes in Slack, Microsoft Teams and Mattermost: what a button carries,
//! the forms that ask why a note is rejected, and who a press is handed to (Node's
//! `WorkspacePublicNoteApproval`).
//!
//! A button carries which note, round, step and text it asked about, signed under a key of the
//! installation's own (`pna1.<base64url-json>.<hmac-sha256-base64url>`). Nothing in it says who
//! may decide: a press is read and decided as the OneUptime member the chat account is connected
//! to, by the engine the Dashboard decides with ([`PublicNoteApprovalPresses`]).

use crate::chat_members::{ChatMember, ChatRecordKind, ChatRefusal};
use crate::record_channels::log::{log_button_press, PressedAt};
use async_trait::async_trait;
use aws_lc_rs::hmac as lc_hmac;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_markdown::MarkdownText;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::fmt;
use subtle::ConstantTimeEq;
use uuid::Uuid;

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

/// What whoever rejects a note without a reason is told, wherever they do
/// (`PublicNoteApprovalMessages.rejectReasonRequired`).
pub const PUBLIC_NOTE_REJECT_REASON_REQUIRED: &str =
    "Say why the public note is rejected: its author sees the reason.";

/// Returns `true` if `action_id` is one of the public note approval actions.
pub fn is_public_note_approval_action(action_id: &str) -> bool {
    matches!(
        action_id,
        APPROVE_PUBLIC_NOTE | VIEW_REJECT_PUBLIC_NOTE | SUBMIT_REJECT_PUBLIC_NOTE
    )
}

/// Which public note model a signed approval button refers to (`PublicNoteKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

/// What was pressed on a message that asks to approve a public note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicNotePress<'a> {
    Approve,
    /// Reject, which asks for the reason first.
    StartReject,
    /// The reason was given.
    Reject {
        reason: &'a str,
    },
}

/// What a press came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicNotePressed {
    /// They decided the note, and are told what came of it.
    Decided(MarkdownText),
    /// They decided nothing, and are told what happened to the note before.
    Answer(MarkdownText),
    /// They may reject the note: the form for the reason is opened.
    AskForReason,
}

/// Decides a public note for whoever pressed a button in a chat, as its page does. What fills it
/// is the crate that keeps the notes.
#[async_trait]
pub trait PublicNoteApprovalPresses: Send + Sync + fmt::Debug {
    /// `member` pressed `press` on the message that asked `value`. An error is what they are told
    /// instead, where they may not or it failed.
    async fn press(
        &self,
        member: &ChatMember,
        value: &PublicNoteApprovalValue,
        press: PublicNotePress<'_>,
    ) -> Result<PublicNotePressed, ChatRefusal>;

    /// Whether the project asks for its public notes of `kind` to be approved, for a form to say
    /// so before one is sent. No when that cannot be read.
    async fn is_approval_required(&self, project_id: Uuid, kind: PublicNoteKind) -> bool;

    /// Whom a note that was sent waits for: "It waits for step 1 of 2 (Support): Bob, Platform."
    /// None when it waits for nobody, or that cannot be read.
    async fn waits_for(&self, kind: PublicNoteKind, note_id: Uuid) -> Option<MarkdownText>;
}

/// Hands a press to what decides public notes. Notification Logs say who decided a note, and
/// where they pressed.
pub async fn press_in_chat(
    pool: &PgPool,
    presses: &dyn PublicNoteApprovalPresses,
    member: &ChatMember,
    value: &PublicNoteApprovalValue,
    press: PublicNotePress<'_>,
    pressed_at: PressedAt<'_>,
) -> Result<PublicNotePressed, ChatRefusal> {
    let pressed = presses.press(member, value, press).await?;
    if matches!(pressed, PublicNotePressed::Decided(_)) {
        let button = match press {
            PublicNotePress::Approve => "approve_public_note",
            PublicNotePress::StartReject | PublicNotePress::Reject { .. } => "reject_public_note",
        };
        let record = (value.kind.record_kind(), value.record_id);
        log_button_press(pool, member, pressed_at, button, Some(record)).await;
    }
    Ok(pressed)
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

/// The reason a note is rejected for, trimmed; an error is what the form says of one it does not
/// take (`WorkspacePublicNoteApprovalActions.getReasonError`).
pub fn validate_reject_reason(raw: Option<&str>) -> Result<String, String> {
    let reason = raw.map(str::trim).unwrap_or_default();
    if reason.is_empty() {
        return Err(PUBLIC_NOTE_REJECT_REASON_REQUIRED.to_owned());
    }
    // As JavaScript counts them.
    if reason.encode_utf16().count() > PUBLIC_NOTE_REJECT_REASON_MAX_LENGTH {
        return Err(format!(
            "A reason may have at most {PUBLIC_NOTE_REJECT_REASON_MAX_LENGTH} characters."
        ));
    }
    Ok(reason.to_owned())
}

/// The form Slack asks for the reason with. `metadata` comes back with it: the button's signed
/// value, and where it was pressed
/// ([`encode_slack_modal_metadata`](crate::remediation_approval::encode_slack_modal_metadata)).
pub fn build_slack_reject_public_note_modal(metadata: &str) -> Value {
    json!({
        "type": "modal",
        "callback_id": SUBMIT_REJECT_PUBLIC_NOTE,
        "private_metadata": metadata,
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
                "errorMessage": PUBLIC_NOTE_REJECT_REASON_REQUIRED,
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
        // As Node's sha256, base64url, 22 characters of it.
        assert_eq!(public_note_text_digest(""), "47DEQpj8HBSa-_TImW-5JC");
        let encoded = encode_public_note_approval_value(&val, key);
        assert!(encoded.starts_with("pna1."));
        let decoded = read_public_note_approval_value(&encoded, key);
        assert_eq!(decoded, Some(val));
        assert_eq!(read_public_note_approval_value(&encoded, "wrong-key"), None);
        let tampered = format!("{encoded}x");
        assert_eq!(read_public_note_approval_value(&tampered, key), None);
        for nothing in [None, Some("   ")] {
            assert_eq!(
                validate_reject_reason(nothing),
                Err(PUBLIC_NOTE_REJECT_REASON_REQUIRED.to_owned())
            );
        }
        assert_eq!(
            validate_reject_reason(Some(" Needs legal review ")),
            Ok("Needs legal review".to_owned())
        );
        // An emoji counts as two, as the forms count it.
        let longest = "😀".repeat(PUBLIC_NOTE_REJECT_REASON_MAX_LENGTH / 2);
        assert_eq!(validate_reject_reason(Some(&longest)), Ok(longest.clone()));
        assert_eq!(
            validate_reject_reason(Some(&format!("{longest}!"))),
            Err("A reason may have at most 2000 characters.".to_owned())
        );
    }
}
