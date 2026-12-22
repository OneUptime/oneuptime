//! A fix OneUptime AI proposes, as its Slack and Microsoft Teams message carries it and a press
//! on its buttons is handled (`RemediationChatWords.ts`, `WorkspaceRemediationActions.ts`,
//! `Slack/Actions/Remediation.ts`, `MicrosoftTeams/Actions/Remediation.ts`).
//!
//! `ou-notifications` owns the Slack/Teams wire format (action IDs, modal builder, Adaptive Card
//! builder, and HTTP press routing) while `ou-ai` implements [`RemediationApprovalPresses`] so
//! every press executes under the connected OneUptime member's real permissions and approval
//! rules (`RemediationApproval`).

use async_trait::async_trait;
use ou_db_pg::workspace_messaging::WorkspaceType;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::chat_members::ChatMember;

/// Review and approve: opens the dialog with everything the fix runs.
pub const VIEW_APPROVE_REMEDIATION: &str = "ViewApproveRemediation";
/// Submit the approval dialog: approves (1st of 2 or approve & run).
pub const SUBMIT_APPROVE_REMEDIATION: &str = "SubmitApproveRemediation";
/// Dismiss: dismisses the fix so OneUptime AI will not run it.
pub const DISMISS_REMEDIATION: &str = "DismissRemediation";
/// View in OneUptime: opens the incident or alert page.
pub const OPEN_IN_ONEUPTIME: &str = "OpenInOneUptime";

/// Button and dialog copy shared by Slack and Microsoft Teams (`REMEDIATION_CHAT_WORDS`).
pub const BUTTON_REVIEW_AND_APPROVE: &str = "Review and approve";
/// Dismiss button label.
pub const BUTTON_DISMISS: &str = "Dismiss";
/// Approval dialog title.
pub const DIALOG_TITLE: &str = "Approve this fix?";
/// Primary confirm button when the press runs the fix.
pub const BUTTON_APPROVE_AND_RUN: &str = "Approve and run";
/// Primary confirm button when the press is the first of two required approvals.
pub const BUTTON_APPROVE: &str = "Approve";
/// Dialog cancel button label.
pub const BUTTON_CANCEL: &str = "Cancel";

/// Slack `section` mrkdwn block max length (Slack rejects blocks over 3000 chars).
const SLACK_SECTION_MAX_CHARS: usize = 2900;

/// Whether `action_id` is one of a proposed fix's chat actions.
pub fn is_remediation_action(action_id: &str) -> bool {
    matches!(
        action_id,
        VIEW_APPROVE_REMEDIATION | SUBMIT_APPROVE_REMEDIATION | DISMISS_REMEDIATION
    )
}

/// Extracts the suggestion UUID prefix from a remediation action value (`"<uuid>:<fp>[:<step>]"`),
/// returning `None` if the value is malformed.
pub fn parse_remediation_suggestion_id(value: &str) -> Option<Uuid> {
    if value.len() > 128 {
        return None;
    }
    let (id_part, rest) = value.split_once(':')?;
    if id_part.len() != 36 || rest.is_empty() {
        return None;
    }
    Uuid::try_parse(id_part).ok()
}

/// Encodes Slack modal `private_metadata` carrying both the action value and the channel it was
/// opened from so `view_submission` can post an ephemeral confirmation in that channel.
pub fn encode_slack_modal_metadata(
    action_value: &str,
    channel_id: Option<&str>,
    thread_ts: Option<&str>,
) -> String {
    let mut obj = serde_json::Map::new();
    obj.insert("v".to_owned(), json!(action_value));
    if let Some(ch) = channel_id.filter(|s| !s.trim().is_empty()) {
        obj.insert("c".to_owned(), json!(ch));
    }
    if let Some(ts) = thread_ts.filter(|s| !s.trim().is_empty()) {
        obj.insert("t".to_owned(), json!(ts));
    }
    Value::Object(obj).to_string()
}

/// Decoded Slack modal `private_metadata`: action value plus optional channel/thread context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackRemediationModalMetadata {
    /// Action value (`"<suggestion_id>:<fingerprint>[:<step>]"`).
    pub action_value: String,
    /// Channel the modal was opened from, if known.
    pub channel_id: Option<String>,
    /// Thread timestamp the modal was opened from, if known.
    pub thread_ts: Option<String>,
}

/// Parses Slack modal `private_metadata` written by [`encode_slack_modal_metadata`], falling back
/// to treating a plain string as a raw action value.
pub fn decode_slack_modal_metadata(raw: &str) -> SlackRemediationModalMetadata {
    let trimmed = raw.trim();
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
        if let Some(action_value) = map.get("v").and_then(Value::as_str) {
            return SlackRemediationModalMetadata {
                action_value: action_value.to_owned(),
                channel_id: map
                    .get("c")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned),
                thread_ts: map
                    .get("t")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned),
            };
        }
    }
    SlackRemediationModalMetadata {
        action_value: trimmed.to_owned(),
        channel_id: None,
        thread_ts: None,
    }
}

/// What a fix's approval dialog shows (`RemediationApprovalDialog`): in Slack a modal, in
/// Microsoft Teams an Adaptive Card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemediationApprovalDialog {
    /// Modal / card title (`"Approve this fix?"`).
    pub title: String,
    /// Slack Markdown body: the record, every change with details, and what approving does.
    pub markdown: String,
    /// Microsoft Teams Adaptive Card body parts (each line a paragraph; each change its own block).
    pub teams_parts: Vec<String>,
    /// Submit button title (`"Approve and run"` or `"Approve"` for 1st of 2 approvals).
    pub submit_title: String,
    /// Cancel button title (`"Cancel"`).
    pub cancel_title: String,
    /// Action value carried by the submit button (`"<id>:<fingerprint>:<step>"`).
    pub value: String,
}

/// A press of a remediation fix button (or submission of its approval dialog) from Slack or
/// Microsoft Teams, already resolved to the connected OneUptime member.
#[derive(Debug, Clone, Copy)]
pub struct RemediationPress<'a> {
    /// Connected OneUptime member acting in the fix's project.
    pub member: &'a ChatMember,
    /// One of [`VIEW_APPROVE_REMEDIATION`], [`SUBMIT_APPROVE_REMEDIATION`], [`DISMISS_REMEDIATION`].
    pub action_id: &'a str,
    /// Raw button or modal action value (`"<suggestion_id>:<fingerprint>[:<step>]"`).
    pub value: &'a str,
    /// Which workspace the press came from (`Slack` or `MicrosoftTeams`).
    pub workspace_type: WorkspaceType,
}

/// Outcome of handling a remediation press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemediationPressOutcome {
    /// Reply directly to the person who pressed (approval confirmation, first-of-two confirmation,
    /// dismissal confirmation, late-press news, already-approved notice, or refusal).
    Answer {
        /// Chat Markdown reply.
        markdown: String,
        /// Plain-text summary.
        text: String,
        /// Optional `WorkspaceNotificationLog` button action (`"approve_remediation"` /
        /// `"dismiss_remediation"`) when a decision succeeded.
        log_button_action: Option<&'static str>,
        /// Incident ID for notification logging, if applicable.
        incident_id: Option<Uuid>,
        /// Alert ID for notification logging, if applicable.
        alert_id: Option<Uuid>,
    },
    /// Open the approval review dialog (Slack modal or Teams Adaptive Card).
    Dialog(RemediationApprovalDialog),
}

/// Domain handler wired by `ou-app` (`ou_ai::auto_remediation::chat_actions`) to answer Slack and
/// Microsoft Teams presses on OneUptime AI remediation fix messages.
#[async_trait]
pub trait RemediationApprovalPresses: Send + Sync {
    /// Handles one press of `ViewApproveRemediation`, `SubmitApproveRemediation`, or
    /// `DismissRemediation` as `press.member`.
    async fn press(&self, press: RemediationPress<'_>) -> RemediationPressOutcome;
}

/// Builds the Slack modal (`views.open` payload) for [`RemediationApprovalDialog`]
/// (`SlackRemediationActions.showApprovalDialog`).
pub fn build_remediation_approval_modal(
    dialog: &RemediationApprovalDialog,
    channel_id: Option<&str>,
    thread_ts: Option<&str>,
) -> Value {
    let blocks: Vec<Value> = split_slack_mrkdwn(&dialog.markdown, SLACK_SECTION_MAX_CHARS)
        .into_iter()
        .map(|chunk| {
            json!({
                "type": "section",
                "text": {
                    "type": "mrkdwn",
                    "text": chunk
                }
            })
        })
        .collect();
    let title = truncate_chars(&dialog.title, 24);
    let submit = truncate_chars(&dialog.submit_title, 24);
    let close = truncate_chars(&dialog.cancel_title, 24);
    let metadata = encode_slack_modal_metadata(&dialog.value, channel_id, thread_ts);
    json!({
        "type": "modal",
        "callback_id": SUBMIT_APPROVE_REMEDIATION,
        "private_metadata": metadata,
        "title": { "type": "plain_text", "text": title },
        "submit": { "type": "plain_text", "text": submit },
        "close": { "type": "plain_text", "text": close },
        "blocks": blocks,
    })
}

/// Builds the Microsoft Teams Adaptive Card v1.5 for [`RemediationApprovalDialog`]
/// (`MicrosoftTeamsRemediationActions.buildApprovalCard`).
pub fn build_remediation_approval_card(dialog: &RemediationApprovalDialog) -> Value {
    let parts: Vec<&str> = if dialog.teams_parts.is_empty() {
        vec![dialog.markdown.as_str()]
    } else {
        dialog.teams_parts.iter().map(String::as_str).collect()
    };
    let mut body = Vec::with_capacity(parts.len() + 1);
    body.push(json!({
        "type": "TextBlock",
        "text": dialog.title,
        "size": "Large",
        "weight": "Bolder",
        "wrap": true
    }));
    for part in parts {
        let fitted = truncate_chars(part, 4000);
        body.push(json!({
            "type": "TextBlock",
            "text": fitted,
            "wrap": true,
            "spacing": "Medium"
        }));
    }
    json!({
        "type": "AdaptiveCard",
        "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
        "version": "1.5",
        "body": body,
        "actions": [
            {
                "type": "Action.Submit",
                "title": dialog.submit_title,
                "style": "positive",
                "data": {
                    "action": SUBMIT_APPROVE_REMEDIATION,
                    "actionValue": dialog.value
                }
            }
        ]
    })
}

/// Splits Markdown along paragraph or line boundaries so no Slack `section` block exceeds
/// `max_chars` characters.
fn split_slack_mrkdwn(text: &str, max_chars: usize) -> Vec<String> {
    if text.chars().count() <= max_chars {
        return vec![text.to_owned()];
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;
    for paragraph in text.split("\n\n") {
        let para_len = paragraph.chars().count();
        let sep_len = if current.is_empty() { 0 } else { 2 };
        if current_len + sep_len + para_len <= max_chars {
            if !current.is_empty() {
                current.push_str("\n\n");
            }
            current.push_str(paragraph);
            current_len += sep_len + para_len;
        } else {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
                current_len = 0;
            }
            if para_len <= max_chars {
                current.push_str(paragraph);
                current_len = para_len;
            } else {
                let mut rest = paragraph;
                while !rest.is_empty() {
                    let take: String = rest.chars().take(max_chars).collect();
                    let byte_len = take.len();
                    chunks.push(take);
                    rest = &rest[byte_len..];
                }
            }
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else if max_chars > 1 {
        let head: String = text.chars().take(max_chars - 1).collect();
        format!("{head}…")
    } else {
        text.chars().take(max_chars).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_remediation_actions_and_parses_suggestion_id() {
        assert!(is_remediation_action(VIEW_APPROVE_REMEDIATION));
        assert!(is_remediation_action(SUBMIT_APPROVE_REMEDIATION));
        assert!(is_remediation_action(DISMISS_REMEDIATION));
        assert!(!is_remediation_action("AcknowledgeIncident"));

        let id = Uuid::new_v4();
        let val = format!("{id}:0123456789abcdef:only");
        assert_eq!(parse_remediation_suggestion_id(&val), Some(id));
        assert_eq!(parse_remediation_suggestion_id("not-a-uuid:abc"), None);
        assert_eq!(parse_remediation_suggestion_id(&format!("{id}:")), None);
    }

    #[test]
    fn round_trips_slack_modal_metadata_and_plain_fallback() {
        let encoded = encode_slack_modal_metadata("id:fp:first", Some("C123"), Some("1700.0001"));
        assert_eq!(
            decode_slack_modal_metadata(&encoded),
            SlackRemediationModalMetadata {
                action_value: "id:fp:first".to_owned(),
                channel_id: Some("C123".to_owned()),
                thread_ts: Some("1700.0001".to_owned()),
            }
        );
        assert_eq!(
            decode_slack_modal_metadata("id:fp:only"),
            SlackRemediationModalMetadata {
                action_value: "id:fp:only".to_owned(),
                channel_id: None,
                thread_ts: None,
            }
        );
    }

    #[test]
    fn builds_slack_modal_and_teams_card_with_exact_wire_fields() {
        let dialog = RemediationApprovalDialog {
            title: DIALOG_TITLE.to_owned(),
            markdown: "**Incident INC-42:** API down\n\n`kubectl rollout restart deploy/api`"
                .to_owned(),
            teams_parts: vec![
                "**Incident INC-42:** API down".to_owned(),
                "`kubectl rollout restart deploy/api`".to_owned(),
            ],
            submit_title: BUTTON_APPROVE_AND_RUN.to_owned(),
            cancel_title: BUTTON_CANCEL.to_owned(),
            value: "00000000-0000-0000-0000-000000000001:0123456789abcdef:only".to_owned(),
        };

        let modal = build_remediation_approval_modal(&dialog, Some("C99"), None);
        assert_eq!(modal["type"], json!("modal"));
        assert_eq!(modal["callback_id"], json!(SUBMIT_APPROVE_REMEDIATION));
        assert_eq!(modal["submit"]["text"], json!("Approve and run"));
        assert_eq!(modal["close"]["text"], json!("Cancel"));
        let decoded =
            decode_slack_modal_metadata(modal["private_metadata"].as_str().unwrap_or_default());
        assert_eq!(decoded.action_value, dialog.value);
        assert_eq!(decoded.channel_id.as_deref(), Some("C99"));

        let card = build_remediation_approval_card(&dialog);
        assert_eq!(card["type"], json!("AdaptiveCard"));
        assert_eq!(card["version"], json!("1.5"));
        assert_eq!(card["body"][0]["text"], json!(DIALOG_TITLE));
        assert_eq!(card["actions"][0]["title"], json!("Approve and run"));
        assert_eq!(
            card["actions"][0]["data"]["action"],
            json!(SUBMIT_APPROVE_REMEDIATION)
        );
        assert_eq!(
            card["actions"][0]["data"]["actionValue"],
            json!(dialog.value)
        );

        // split_slack_mrkdwn multi-paragraph, oversized single paragraph, and truncate_chars boundaries
        let multi =
            split_slack_mrkdwn("para one\n\npara two\n\npara three\n\nabcdefghijklmnop", 12);
        assert!(multi.len() >= 4);
        assert!(multi.iter().all(|c| c.chars().count() <= 12));
        assert_eq!(truncate_chars("abcdef", 4), "abc…");
        assert_eq!(truncate_chars("abcdef", 1), "a");
        assert_eq!(truncate_chars("ab", 4), "ab");
    }
}
