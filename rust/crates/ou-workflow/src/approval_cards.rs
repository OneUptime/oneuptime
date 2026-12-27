//! The messages that ask for a decision on a workflow's request, and say what became of it: cards
//! for Slack (Block Kit), Microsoft Teams (Adaptive Card 1.4) and Mattermost (Message Attachments)
//! with signed buttons (`packages/Common/Server/Utils/Workspace/UnifiedApprovalCardBuilder.ts`,
//! `#13219`), and the email.
//!
//! A card has its buttons as long as people can decide. After that it says who approved or
//! dismissed the request, or that it ran out of time, and only its link is left.

use ou_markdown::{MicrosoftTeamsMessageSize, MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES};
use ou_notifications::workflow_approval::{
    sign_unified_approval_action_payload, MAX_FINGERPRINT_LENGTH,
    UNIFIED_APPROVAL_APPROVE_ACTION_ID, UNIFIED_APPROVAL_DISMISS_ACTION_ID,
    WORKFLOW_APPROVAL_ENGINE,
};
use ou_notifications::workspace_bot_posts::{
    sign_mattermost_action_context, MattermostAction, MattermostSignedActions,
};
use serde_json::{json, Map, Value};
use url::Url;

use crate::approval::ApprovalStatus;

const SLACK_HEADER_MAX_LENGTH: usize = 150;
const SUMMARY_MAX_LENGTH: usize = 500;
const PREVIEW_MAX_LENGTH: usize = 400;
const FALLBACK_MAX_LENGTH: usize = 240;
const STANDING_MAX_LENGTH: usize = 500;
const WORD_JOINER: char = '\u{2060}';
const DEFAULT_MATTERMOST_CALLBACK_URL: &str = "/api/mattermost/interactive";
const OPEN: &str = "Open in OneUptime";

/// What the messages about a `RequestApproval` step's request show.
pub(crate) struct WorkflowApprovalCardInput {
    /// Owning project UUID.
    pub(crate) project_id: String,
    /// Approval record ID (`sourceRecordId`).
    pub(crate) approval_id: String,
    /// Card title.
    pub(crate) title: String,
    /// Card summary text.
    pub(crate) summary: String,
    /// Risk level (`Low`, `Medium`, `High`, `Critical`).
    pub(crate) risk_level: String,
    /// Where the request stands.
    pub(crate) status: ApprovalStatus,
    /// How many have approved.
    pub(crate) received_approvals: u64,
    /// Number of distinct approvals required.
    pub(crate) required_approvals: u64,
    /// Who approved so far, or who dismissed it, as a sentence names them; empty when nobody
    /// did, or it is not known.
    pub(crate) decided_by: String,
    /// Optional ISO-8601 expiry timestamp.
    pub(crate) expires_at: String,
    /// Plan fingerprint bound into the signed button tokens.
    pub(crate) plan_fingerprint: String,
    /// Optional proposed action preview.
    pub(crate) action_preview: String,
    /// Optional relative or absolute deep link to OneUptime's approval inbox/log.
    pub(crate) deep_link_path: Option<String>,
    /// Optional Dashboard origin (`https://oneuptime.com`).
    pub(crate) dashboard_base_url: Option<String>,
    /// Installation token signing key used to sign `ua1` button action tokens.
    pub(crate) signing_key: String,
}

impl WorkflowApprovalCardInput {
    /// Whether people can still decide.
    fn is_open(&self) -> bool {
        self.status.is_actionable()
    }

    fn required(&self) -> u64 {
        self.required_approvals.max(1)
    }

    /// How many approved it, of how many it needs.
    fn progress(&self) -> String {
        format!("{}/{} approvals", self.received_approvals, self.required())
    }

    /// Where the request stands, and who brought it there.
    fn standing(&self) -> String {
        let by = match self.decided_by.as_str() {
            "" => String::new(),
            people => format!(" by {people}"),
        };
        match self.status {
            ApprovalStatus::Pending => "Pending".to_owned(),
            ApprovalStatus::AwaitingSecondApproval => {
                let left = self.required().saturating_sub(self.received_approvals);
                format!("Approved{by}, waiting for {left} more")
            }
            ApprovalStatus::Approved => format!("✅ Approved{by}"),
            ApprovalStatus::Dismissed => format!("↩️ Dismissed{by}"),
            ApprovalStatus::Expired => "⌛ Ran out of time, so nothing was decided".to_owned(),
        }
    }

    fn approve_label(&self) -> String {
        let required = self.required();
        if required > 1 {
            format!("Approve ({}/{required})", self.received_approvals + 1)
        } else {
            "Approve".to_owned()
        }
    }

    /// Where its link leads.
    fn url(&self) -> Option<String> {
        resolve_safe_deep_link_url(
            self.deep_link_path.as_deref(),
            self.dashboard_base_url.as_deref(),
        )
    }

    /// What its Approve and Dismiss buttons carry.
    fn signed_tokens(&self) -> (String, String) {
        let signed = |action: &str| {
            sign_unified_approval_action_payload(
                WORKFLOW_APPROVAL_ENGINE,
                &self.project_id,
                &self.approval_id,
                action,
                &self.plan_fingerprint,
                &self.signing_key,
            )
        };
        (signed("Approve"), signed("Dismiss"))
    }
}

/// Rendered Slack Block Kit approval card (`SlackApprovalCard`).
#[derive(Debug, Clone)]
pub(crate) struct SlackApprovalCard {
    /// Plain fallback text for notifications.
    pub(crate) text: String,
    /// Block Kit blocks including header, section, context, and interactive `actions` buttons.
    pub(crate) blocks: Vec<Value>,
}

/// The place in Mattermost that a card's buttons are signed for: they count only there.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MattermostPlace<'a> {
    pub(crate) team_id: &'a str,
    /// The channel, when it is a direct message, which belongs to no team.
    pub(crate) direct_channel_id: Option<&'a str>,
}

/// Rendered Mattermost interactive attachment approval card (`MattermostApprovalCard`).
#[derive(Debug, Clone)]
pub(crate) struct MattermostApprovalCard {
    /// Fallback message text.
    pub(crate) text: String,
    /// Mattermost post `props` JSON containing `{ "attachments": [...] }`.
    pub(crate) props: Value,
}

fn strip_control_chars(input: &str) -> String {
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    normalized
        .chars()
        .filter(|&c| c == '\t' || c == '\n' || (c >= ' ' && c != '\x7f'))
        .collect()
}

fn truncate_clean(text: &str, max_len: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_len {
        return trimmed.to_owned();
    }
    let prefix: String = trimmed.chars().take(max_len.saturating_sub(1)).collect();
    format!("{}…", prefix.trim_end())
}

fn sanitize_plain_text(text: &str, max_len: usize) -> String {
    if text.is_empty() {
        return String::new();
    }
    let cleaned = strip_control_chars(text);
    let broken = cleaned
        .replace('<', &format!("<{WORD_JOINER}"))
        .replace('>', &format!("{WORD_JOINER}>"));
    truncate_clean(&broken, max_len)
}

fn escape_slack_mrkdwn(text: &str, max_len: usize) -> String {
    if text.is_empty() {
        return String::new();
    }
    let cleaned = truncate_clean(&strip_control_chars(text), max_len);
    let escaped = cleaned
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    escaped
        .replace('*', &format!("*{WORD_JOINER}"))
        .replace('_', &format!("_{WORD_JOINER}"))
        .replace('~', &format!("~{WORD_JOINER}"))
        .replace('`', &format!("`{WORD_JOINER}"))
        .replace("](", &format!("]{WORD_JOINER}("))
        .replace('@', &format!("@{WORD_JOINER}"))
}

fn escape_markdown_text(text: &str, max_len: usize) -> String {
    if text.is_empty() {
        return String::new();
    }
    let cleaned = truncate_clean(&strip_control_chars(text), max_len);
    cleaned
        .replace('<', &format!("<{WORD_JOINER}"))
        .replace("](", &format!("]{WORD_JOINER}("))
        .replace('@', &format!("@{WORD_JOINER}"))
}

fn resolve_safe_deep_link_url(
    deep_link_path: Option<&str>,
    dashboard_base_url: Option<&str>,
) -> Option<String> {
    let path_or_url = deep_link_path?.trim();
    if path_or_url.is_empty()
        || path_or_url
            .chars()
            .any(|c| c.is_whitespace() || c <= '\x20' || c == '\x7f')
    {
        return None;
    }
    let candidate = if path_or_url.starts_with('/') {
        let base = dashboard_base_url?.trim().trim_end_matches('/');
        if base.is_empty() {
            return None;
        }
        format!("{base}{path_or_url}")
    } else {
        path_or_url.to_owned()
    };
    let parsed = Url::parse(&candidate).ok()?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return None;
    }
    Some(parsed.to_string())
}

fn normalized_risk(risk_level: &str) -> (&'static str, &'static str, &'static str) {
    match risk_level.trim().to_ascii_lowercase().as_str() {
        "critical" => ("[CRITICAL]", "#dc2626", "attention"),
        "high" => ("[HIGH]", "#ea580c", "warning"),
        "low" => ("[LOW]", "#2563eb", "good"),
        _ => ("[MEDIUM]", "#ca8a04", "accent"),
    }
}

fn fallback_text(input: &WorkflowApprovalCardInput) -> String {
    let (badge, _, _) = normalized_risk(&input.risk_level);
    let stands = match input.status {
        ApprovalStatus::Approved => "approved".to_owned(),
        ApprovalStatus::Dismissed => "dismissed".to_owned(),
        ApprovalStatus::Expired => "ran out of time".to_owned(),
        ApprovalStatus::Pending | ApprovalStatus::AwaitingSecondApproval => input.progress(),
    };
    let safe_title = sanitize_plain_text(&input.title, SLACK_HEADER_MAX_LENGTH);
    truncate_clean(
        &format!("{badge} Workflow approval ({stands}): {safe_title}"),
        FALLBACK_MAX_LENGTH,
    )
}

/// Builds an interactive Slack Block Kit approval card (`UnifiedApprovalCardBuilder.buildSlackCard`).
pub(crate) fn build_slack_approval_card(input: &WorkflowApprovalCardInput) -> SlackApprovalCard {
    let (risk_badge, _, _) = normalized_risk(&input.risk_level);
    let safe_header = sanitize_plain_text(
        &format!("{risk_badge} {}", input.title),
        SLACK_HEADER_MAX_LENGTH,
    );
    let safe_summary = escape_slack_mrkdwn(&input.summary, SUMMARY_MAX_LENGTH);

    let mut fields = vec![
        json!({ "type": "mrkdwn", "text": "*Engine*\nWorkflow" }),
        json!({ "type": "mrkdwn", "text": format!("*Risk*\n{}", escape_slack_mrkdwn(risk_badge, 32)) }),
        json!({ "type": "mrkdwn", "text": format!("*Approvals*\n{}", escape_slack_mrkdwn(&input.progress(), 64)) }),
        json!({ "type": "mrkdwn", "text": format!("*Status*\n{}", escape_slack_mrkdwn(&input.standing(), STANDING_MAX_LENGTH)) }),
    ];
    if input.is_open() && !input.expires_at.is_empty() {
        fields.push(json!({
            "type": "mrkdwn",
            "text": format!("*Expires*\n{}", escape_slack_mrkdwn(&input.expires_at, 64))
        }));
    }

    let mut blocks = vec![
        json!({
            "type": "header",
            "text": {
                "type": "plain_text",
                "text": safe_header,
                "emoji": true
            }
        }),
        json!({
            "type": "section",
            "text": {
                "type": "mrkdwn",
                "text": if safe_summary.is_empty() { "Approval requested.".to_owned() } else { safe_summary }
            },
            "fields": fields
        }),
    ];

    if !input.action_preview.is_empty() {
        blocks.push(json!({
            "type": "section",
            "text": {
                "type": "mrkdwn",
                "text": format!("*Proposed action*\n{}", escape_slack_mrkdwn(&input.action_preview, PREVIEW_MAX_LENGTH))
            }
        }));
    }

    if !input.plan_fingerprint.is_empty() {
        blocks.push(json!({
            "type": "context",
            "elements": [{
                "type": "mrkdwn",
                "text": format!("Plan fingerprint: {}", escape_slack_mrkdwn(&input.plan_fingerprint, MAX_FINGERPRINT_LENGTH))
            }]
        }));
    }

    if input.is_open() {
        blocks.push(json!({ "type": "actions", "elements": slack_buttons(input) }));
    } else if let Some(url) = input.url() {
        blocks.push(json!({
            "type": "context",
            "elements": [{ "type": "mrkdwn", "text": format!("<{url}|{OPEN}>") }]
        }));
    }

    SlackApprovalCard {
        text: fallback_text(input),
        blocks,
    }
}

/// The Approve and Dismiss of a Slack card, and its link.
fn slack_buttons(input: &WorkflowApprovalCardInput) -> Vec<Value> {
    let (approve_token, dismiss_token) = input.signed_tokens();
    let mut elements = vec![
        json!({
            "type": "button",
            "text": {
                "type": "plain_text",
                "text": input.approve_label(),
                "emoji": true
            },
            "style": "primary",
            "action_id": UNIFIED_APPROVAL_APPROVE_ACTION_ID,
            "value": approve_token
        }),
        json!({
            "type": "button",
            "text": {
                "type": "plain_text",
                "text": "Dismiss",
                "emoji": true
            },
            "style": "danger",
            "action_id": UNIFIED_APPROVAL_DISMISS_ACTION_ID,
            "value": dismiss_token
        }),
    ];
    if let Some(url) = input.url() {
        elements.push(json!({
            "type": "button",
            "text": {
                "type": "plain_text",
                "text": OPEN,
                "emoji": true
            },
            "url": url
        }));
    }
    elements
}

/// Builds an interactive Microsoft Teams Adaptive Card 1.4 approval card
/// (`UnifiedApprovalCardBuilder.buildTeamsCard`).
pub(crate) fn build_teams_approval_card(input: &WorkflowApprovalCardInput) -> Value {
    let (risk_badge, _, teams_color) = normalized_risk(&input.risk_level);
    let safe_title = escape_markdown_text(&input.title, SLACK_HEADER_MAX_LENGTH);
    let safe_summary = escape_markdown_text(&input.summary, SUMMARY_MAX_LENGTH);

    let mut facts = vec![
        json!({ "title": "Engine", "value": "Workflow" }),
        json!({ "title": "Risk", "value": risk_badge }),
        json!({ "title": "Approvals", "value": input.progress() }),
        json!({ "title": "Status", "value": escape_markdown_text(&input.standing(), STANDING_MAX_LENGTH) }),
    ];
    if !input.plan_fingerprint.is_empty() {
        facts.push(json!({
            "title": "Plan Fingerprint",
            "value": sanitize_plain_text(&input.plan_fingerprint, MAX_FINGERPRINT_LENGTH)
        }));
    }
    if input.is_open() && !input.expires_at.is_empty() {
        facts.push(json!({
            "title": "Expires",
            "value": sanitize_plain_text(&input.expires_at, 64)
        }));
    }

    let mut body = vec![
        json!({
            "type": "ColumnSet",
            "columns": [
                {
                    "type": "Column",
                    "width": "stretch",
                    "items": [{
                        "type": "TextBlock",
                        "text": if safe_title.is_empty() { "Approval requested".to_owned() } else { safe_title },
                        "weight": "Bolder",
                        "size": "Medium",
                        "wrap": true
                    }]
                },
                {
                    "type": "Column",
                    "width": "auto",
                    "items": [{
                        "type": "TextBlock",
                        "text": risk_badge,
                        "weight": "Bolder",
                        "color": teams_color,
                        "horizontalAlignment": "Right"
                    }]
                }
            ]
        }),
        json!({
            "type": "TextBlock",
            "text": if safe_summary.is_empty() { "Approval requested.".to_owned() } else { safe_summary },
            "wrap": true,
            "spacing": "Small"
        }),
        json!({
            "type": "FactSet",
            "facts": facts
        }),
    ];

    if !input.action_preview.is_empty() {
        body.push(json!({
            "type": "Container",
            "style": "emphasis",
            "items": [
                {
                    "type": "TextBlock",
                    "text": "Proposed action",
                    "weight": "Bolder",
                    "size": "Small"
                },
                {
                    "type": "TextBlock",
                    "text": escape_markdown_text(&input.action_preview, PREVIEW_MAX_LENGTH),
                    "wrap": true,
                    "fontType": "Monospace",
                    "size": "Small"
                }
            ]
        }));
    }

    let actions = if input.is_open() {
        teams_buttons(input)
    } else {
        if let Some(url) = input.url() {
            body.push(json!({
                "type": "TextBlock",
                "text": format!("[{OPEN}]({url})"),
                "wrap": true
            }));
        }
        Vec::new()
    };

    json!({
        "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
        "type": "AdaptiveCard",
        "version": "1.4",
        "fallbackText": fallback_text(input),
        "body": body,
        "actions": actions
    })
}

/// The Approve and Dismiss of a Microsoft Teams card, and its link.
fn teams_buttons(input: &WorkflowApprovalCardInput) -> Vec<Value> {
    let data = |action_id: &str, token: String, decision: &str| {
        let mut data = Map::new();
        data.insert("actionId".to_owned(), json!(action_id));
        data.insert("actionValue".to_owned(), json!(token));
        data.insert("payload".to_owned(), json!(token));
        data.insert("engine".to_owned(), json!(WORKFLOW_APPROVAL_ENGINE));
        data.insert("sourceRecordId".to_owned(), json!(input.approval_id));
        data.insert("decision".to_owned(), json!(decision));
        if !input.plan_fingerprint.is_empty() {
            data.insert("planFingerprint".to_owned(), json!(input.plan_fingerprint));
        }
        data
    };
    let (approve_token, dismiss_token) = input.signed_tokens();
    let mut actions = vec![
        json!({
            "type": "Action.Submit",
            "title": input.approve_label(),
            "style": "positive",
            "data": data(UNIFIED_APPROVAL_APPROVE_ACTION_ID, approve_token, "Approve")
        }),
        json!({
            "type": "Action.Submit",
            "title": "Dismiss",
            "style": "destructive",
            "data": data(UNIFIED_APPROVAL_DISMISS_ACTION_ID, dismiss_token, "Dismiss")
        }),
    ];
    if let Some(url) = input.url() {
        actions.push(json!({
            "type": "Action.OpenUrl",
            "title": OPEN,
            "url": url
        }));
    }
    actions
}

/// Builds an interactive Mattermost Message Attachment approval card
/// (`UnifiedApprovalCardBuilder.buildMattermostCard`), with its buttons signed for `place`. Without
/// one it has none, as nothing could tell a press of them from any other call.
pub(crate) fn build_mattermost_approval_card(
    input: &WorkflowApprovalCardInput,
    place: Option<MattermostPlace<'_>>,
) -> MattermostApprovalCard {
    let (risk_badge, hex_color, _) = normalized_risk(&input.risk_level);
    let fallback = fallback_text(input);
    let safe_title = sanitize_plain_text(&input.title, SLACK_HEADER_MAX_LENGTH);
    let safe_summary = escape_markdown_text(&input.summary, SUMMARY_MAX_LENGTH);
    let mut text_parts = vec![if safe_summary.is_empty() {
        "Approval requested.".to_owned()
    } else {
        safe_summary
    }];
    if !input.action_preview.is_empty() {
        text_parts.push(format!(
            "**Proposed action:**\n{}",
            escape_markdown_text(&input.action_preview, PREVIEW_MAX_LENGTH)
        ));
    }

    let mut fields = vec![
        json!({ "short": true, "title": "Engine", "value": "Workflow" }),
        json!({ "short": true, "title": "Risk", "value": risk_badge }),
        json!({ "short": true, "title": "Approvals", "value": input.progress() }),
        json!({ "short": true, "title": "Status", "value": escape_markdown_text(&input.standing(), STANDING_MAX_LENGTH) }),
    ];
    if !input.plan_fingerprint.is_empty() {
        fields.push(json!({
            "short": true,
            "title": "Plan Fingerprint",
            "value": sanitize_plain_text(&input.plan_fingerprint, MAX_FINGERPRINT_LENGTH)
        }));
    }
    if input.is_open() && !input.expires_at.is_empty() {
        fields.push(json!({
            "short": true,
            "title": "Expires",
            "value": sanitize_plain_text(&input.expires_at, 64)
        }));
    }

    let mut attachment = Map::new();
    attachment.insert("fallback".to_owned(), json!(fallback));
    attachment.insert("color".to_owned(), json!(hex_color));
    attachment.insert(
        "pretext".to_owned(),
        json!(format!("{risk_badge} **Workflow Approval**")),
    );
    attachment.insert(
        "title".to_owned(),
        json!(if safe_title.is_empty() {
            "Approval requested".to_owned()
        } else {
            safe_title
        }),
    );
    if let Some(url) = input.url() {
        attachment.insert("title_link".to_owned(), json!(url));
    }
    attachment.insert("text".to_owned(), json!(text_parts.join("\n\n")));
    attachment.insert("fields".to_owned(), Value::Array(fields));
    let place = place.filter(|_| input.is_open());
    let buttons = place.map(|place| mattermost_buttons(input, place));
    if let Some(buttons) = buttons.filter(|buttons| !buttons.is_empty()) {
        attachment.insert("actions".to_owned(), Value::Array(buttons));
    }

    MattermostApprovalCard {
        text: fallback,
        props: json!({
            "attachments": [Value::Object(attachment)]
        }),
    }
}

/// The Approve and Dismiss of a Mattermost card, signed for `place`; none where it is no place
/// that can be signed for.
fn mattermost_buttons(input: &WorkflowApprovalCardInput, place: MattermostPlace<'_>) -> Vec<Value> {
    let base = input.dashboard_base_url.as_deref().unwrap_or_default();
    let base = base.trim().trim_end_matches('/');
    let callback_url = format!("{base}{DEFAULT_MATTERMOST_CALLBACK_URL}");
    let (approve_token, dismiss_token) = input.signed_tokens();
    let approve_label = input.approve_label();
    let buttons = [
        (
            "unifiedapprovalapprove",
            approve_label.as_str(),
            "primary",
            (UNIFIED_APPROVAL_APPROVE_ACTION_ID, approve_token),
        ),
        (
            "unifiedapprovaldismiss",
            "Dismiss",
            "danger",
            (UNIFIED_APPROVAL_DISMISS_ACTION_ID, dismiss_token),
        ),
    ];
    let mut drawn = Vec::new();
    for (id, name, style, (action_id, value)) in buttons {
        let signed = MattermostSignedActions {
            team_id: place.team_id.to_owned(),
            channel_id: place.direct_channel_id.map(str::to_owned),
            actions: vec![MattermostAction {
                action_id: action_id.to_owned(),
                value,
            }],
        };
        match sign_mattermost_action_context(&input.signing_key, &signed) {
            Ok(context) => drawn.push(json!({
                "id": id,
                "name": name,
                "type": "button",
                "style": style,
                "integration": { "url": callback_url, "context": context }
            })),
            Err(reason) => {
                tracing::warn!(
                    reason,
                    "A workflow's request is shown in Mattermost without its buttons."
                );
                return Vec::new();
            }
        }
    }
    drawn
}

/// What the email about a `RequestApproval` step says, as plain text of several lines.
pub(crate) fn build_approval_email_body(input: &WorkflowApprovalCardInput) -> String {
    let review_url = input.url();
    let mut lines = vec![
        format!("A workflow is waiting for your approval: {}", input.title),
        String::new(),
    ];
    if !input.summary.is_empty() {
        lines.push(input.summary.clone());
        lines.push(String::new());
    }
    lines.push(format!("Risk Level: {}", input.risk_level));
    lines.push(format!("Required Approvals: {}", input.required_approvals));
    if !input.expires_at.is_empty() {
        lines.push(format!("Expires At: {}", input.expires_at));
    }
    if !input.plan_fingerprint.is_empty() {
        lines.push(format!("Plan Fingerprint: {}", input.plan_fingerprint));
    }
    if !input.action_preview.is_empty() {
        lines.push(String::new());
        lines.push(format!("Action Preview:\n{}", input.action_preview));
    }
    if let Some(url) = &review_url {
        lines.push(String::new());
        lines.push(format!("Review in OneUptime: {url}"));
    }
    lines.join("\n")
}

/// Builds Microsoft Teams' Workflows-compatible Adaptive Card envelope (matching Node's
/// `MicrosoftTeams/SendMessageToChannel.ts`), with `text` cut to what an incoming webhook takes
/// of the whole message.
pub fn build_teams_workflow_adaptive_card(title: Option<&str>, text: &str) -> Value {
    let size = |text: &str| {
        let card = teams_workflow_adaptive_card(title, text);
        MicrosoftTeamsMessageSize::get_incoming_webhook_json_size_in_bytes(&card)
    };
    let budget = MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES;
    let text = MicrosoftTeamsMessageSize::fit_markdown_text(text, size, budget);
    teams_workflow_adaptive_card(title, &text)
}

fn teams_workflow_adaptive_card(title: Option<&str>, text: &str) -> Value {
    let mut body = Vec::new();
    if let Some(t) = title.map(str::trim).filter(|t| !t.is_empty()) {
        body.push(json!({
            "type": "TextBlock",
            "weight": "Bolder",
            "size": "Medium",
            "wrap": true,
            "text": t,
        }));
    }
    body.push(json!({
        "type": "TextBlock",
        "wrap": true,
        "text": text,
    }));
    json!({
        "type": "message",
        "attachments": [
            {
                "contentType": "application/vnd.microsoft.card.adaptive",
                "contentUrl": null,
                "content": {
                    "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                    "msteams": {
                        "width": "Full",
                    },
                    "type": "AdaptiveCard",
                    "version": "1.2",
                    "body": body,
                }
            }
        ]
    })
}

pub(crate) fn resolve_teams_service_url(
    misc: Option<&Map<String, Value>>,
    team_id: Option<&str>,
) -> Option<String> {
    let misc = misc?;
    let non_empty = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    if let Some(url) = non_empty(misc.get("serviceUrl")) {
        return Some(url);
    }
    if let Some(installed) = misc.get("installedTeams").and_then(Value::as_object) {
        if let Some(tid) = team_id {
            if let Some(url) = installed
                .get(tid)
                .and_then(Value::as_object)
                .and_then(|t| non_empty(t.get("serviceUrl")))
            {
                return Some(url);
            }
        }
        for team in installed.values().filter_map(Value::as_object) {
            if let Some(url) = non_empty(team.get("serviceUrl")) {
                return Some(url);
            }
        }
    }
    if let Some(chats) = misc.get("availableChats").and_then(Value::as_object) {
        for chat in chats.values().filter_map(Value::as_object) {
            if let Some(url) = non_empty(chat.get("serviceUrl")) {
                return Some(url);
            }
        }
    }
    None
}

pub(crate) fn resolve_teams_channel_id(
    misc: Option<&Map<String, Value>>,
    team_id: &str,
    channel_name: &str,
) -> Option<String> {
    let target_lower = channel_name.trim().to_ascii_lowercase();
    let misc = misc?;
    if let Some(team) = misc
        .get("availableTeams")
        .and_then(Value::as_object)
        .and_then(|teams| teams.get(team_id))
        .and_then(Value::as_object)
    {
        if let Some(channels) = team.get("channels").and_then(Value::as_object) {
            for (cid, cname) in channels {
                if cid == channel_name
                    || cname
                        .as_str()
                        .is_some_and(|n| n.trim().to_ascii_lowercase() == target_lower)
                {
                    return Some(cid.clone());
                }
            }
        }
        if let Some(channels) = team.get("channels").and_then(Value::as_array) {
            for ch in channels {
                let cid = ch.get("id").and_then(Value::as_str);
                let cname = ch
                    .get("name")
                    .or_else(|| ch.get("displayName"))
                    .and_then(Value::as_str);
                if cid == Some(channel_name)
                    || cname.is_some_and(|n| n.trim().to_ascii_lowercase() == target_lower)
                {
                    return cid.map(ToString::to_string);
                }
            }
        }
    }
    None
}

pub(crate) fn parse_mattermost_credentials(
    auth_token: &str,
    misc_data: Option<&Value>,
) -> Option<(String, String, Option<String>)> {
    let token_json = serde_json::from_str::<Value>(auth_token).ok();
    let read_field = |key: &str| -> Option<String> {
        token_json
            .as_ref()
            .and_then(|v| v.get(key))
            .or_else(|| misc_data.and_then(|v| v.get(key)))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let server = read_field("serverUrl")?.trim_end_matches('/').to_owned();
    if server.is_empty() {
        return None;
    }
    let bot_token = token_json
        .as_ref()
        .and_then(|v| {
            v.get("botToken")
                .or_else(|| v.get("accessToken"))
                .or_else(|| v.get("token"))
        })
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            let t = auth_token.trim();
            (!t.is_empty()).then(|| t.to_owned())
        })?;
    Some((server, bot_token, read_field("teamId")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_notifications::workflow_approval::verify_unified_approval_action_payload;
    use ou_notifications::workspace_bot_posts::verify_mattermost_action_press;

    const TEAM: &str = "platformteam12345678901234";
    const IN_THE_TEAM: MattermostPlace<'static> = MattermostPlace {
        team_id: TEAM,
        direct_channel_id: None,
    };

    fn sample_input() -> WorkflowApprovalCardInput {
        WorkflowApprovalCardInput {
            project_id: "dddddddd-dddd-4ddd-8ddd-dddddddddddd".to_owned(),
            approval_id: "log-1:appr".to_owned(),
            title: "Deploy prod".to_owned(),
            summary: "Roll out 1.5 with <!channel> & @here".to_owned(),
            risk_level: "High".to_owned(),
            status: ApprovalStatus::Pending,
            received_approvals: 0,
            required_approvals: 2,
            decided_by: String::new(),
            expires_at: "2026-01-01T01:00:00.000Z".to_owned(),
            plan_fingerprint: "abc123def456".to_owned(),
            action_preview: "kubectl rollout restart".to_owned(),
            deep_link_path: Some("/dashboard/proj/workflows/wf/logs".to_owned()),
            dashboard_base_url: Some("https://oneuptime.example".to_owned()),
            signing_key: "test-signing-key".to_owned(),
        }
    }

    #[test]
    fn builders_emit_interactive_buttons_and_signed_tokens_for_slack_teams_and_mattermost() {
        let input = sample_input();

        let slack = build_slack_approval_card(&input);
        assert!(slack.text.contains("[HIGH] Workflow approval"));
        let actions_block = slack
            .blocks
            .iter()
            .find(|b| b["type"] == json!("actions"))
            .cloned()
            .unwrap_or(Value::Null);
        let elems = actions_block["elements"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(elems.len(), 3);
        assert_eq!(
            elems[0]["action_id"],
            json!(UNIFIED_APPROVAL_APPROVE_ACTION_ID)
        );
        assert_eq!(elems[0]["text"]["text"], json!("Approve (1/2)"));
        assert!(verify_unified_approval_action_payload(
            elems[0]["value"].as_str().unwrap_or_default(),
            &input.signing_key
        )
        .is_some());
        assert_eq!(
            elems[1]["action_id"],
            json!(UNIFIED_APPROVAL_DISMISS_ACTION_ID)
        );
        assert_eq!(
            elems[2]["url"],
            json!("https://oneuptime.example/dashboard/proj/workflows/wf/logs")
        );

        let teams = build_teams_approval_card(&input);
        assert_eq!(teams["type"], json!("AdaptiveCard"));
        assert_eq!(teams["version"], json!("1.4"));
        let teams_actions = teams["actions"].as_array().cloned().unwrap_or_default();
        assert_eq!(teams_actions.len(), 3);
        assert_eq!(teams_actions[0]["type"], json!("Action.Submit"));
        assert_eq!(
            teams_actions[0]["data"]["actionId"],
            json!(UNIFIED_APPROVAL_APPROVE_ACTION_ID)
        );
        assert!(verify_unified_approval_action_payload(
            teams_actions[0]["data"]["payload"]
                .as_str()
                .unwrap_or_default(),
            &input.signing_key
        )
        .is_some());
        assert_eq!(teams_actions[1]["type"], json!("Action.Submit"));
        assert_eq!(
            teams_actions[1]["data"]["actionId"],
            json!(UNIFIED_APPROVAL_DISMISS_ACTION_ID)
        );
        assert_eq!(teams_actions[2]["type"], json!("Action.OpenUrl"));

        let mm = build_mattermost_approval_card(&input, Some(IN_THE_TEAM));
        let att = &mm.props["attachments"][0];
        assert_eq!(att["color"], json!("#ea580c"));
        let mm_actions = att["actions"].as_array().cloned().unwrap_or_default();
        assert_eq!(mm_actions.len(), 2);
        assert_eq!(
            mm_actions[0]["integration"]["url"],
            json!("https://oneuptime.example/api/mattermost/interactive")
        );
        let pressed = |button: &Value, team_id: &str| {
            let context = Some(&button["integration"]["context"]);
            let key = &input.signing_key;
            let press = verify_mattermost_action_press(key, context, Some(team_id), None)?;
            let token = verify_unified_approval_action_payload(&press.value, key)?;
            Some((press.action_id, token.action))
        };
        for (button, action_id, action) in [
            (
                &mm_actions[0],
                UNIFIED_APPROVAL_APPROVE_ACTION_ID,
                "Approve",
            ),
            (
                &mm_actions[1],
                UNIFIED_APPROVAL_DISMISS_ACTION_ID,
                "Dismiss",
            ),
        ] {
            let expected = Some((action_id.to_owned(), action.to_owned()));
            assert_eq!(pressed(button, TEAM), expected);
            assert_eq!(pressed(button, "anotherteam123456789012345"), None);
        }
    }

    /// #18296: a direct message is in no team, and its buttons count in it alone. Where nothing
    /// can be signed for, the message goes out with its link and no buttons.
    #[test]
    fn mattermost_buttons_count_where_they_were_sent() {
        let input = sample_input();
        let channel = "directmessage1234567890123";
        let place = MattermostPlace {
            direct_channel_id: Some(channel),
            ..IN_THE_TEAM
        };
        let card = build_mattermost_approval_card(&input, Some(place));
        let context = card
            .props
            .pointer("/attachments/0/actions/0/integration/context");
        let pressed_in = |channel: &str| {
            verify_mattermost_action_press(&input.signing_key, context, None, Some(channel))
        };
        assert!(pressed_in(channel).is_some());
        assert!(pressed_in("anotherchannel123456789012").is_none());

        let no_team = MattermostPlace {
            team_id: "",
            direct_channel_id: None,
        };
        for place in [None, Some(no_team)] {
            let card = build_mattermost_approval_card(&input, place);
            let attachment = &card.props["attachments"][0];
            assert_eq!(attachment.get("actions"), None);
            assert_eq!(
                attachment["title_link"],
                json!("https://oneuptime.example/dashboard/proj/workflows/wf/logs")
            );
        }
    }

    /// The value of the field called `name` among a card's.
    fn said(fields: &Value, name: &str) -> Value {
        let mut fields = fields.as_array().into_iter().flatten();
        let field = fields.find(|field| field["title"] == name);
        field.map_or(Value::Null, |field| field["value"].clone())
    }

    /// #18296: while somebody else has to approve too, a card says who did and keeps its buttons;
    /// once the request is decided or ran out of time it says so, and has only its link.
    #[test]
    fn a_card_says_how_its_request_stands() {
        let ada = "Ada Example";
        let cases = [
            (
                ApprovalStatus::AwaitingSecondApproval,
                (1, ada),
                "Approved by Ada Example, waiting for 1 more",
                "[HIGH] Workflow approval (1/2 approvals): Deploy prod",
            ),
            (
                ApprovalStatus::Approved,
                (2, "Ada Example and Bo [x](y)"),
                "✅ Approved by Ada Example and Bo [x]\u{2060}(y)",
                "[HIGH] Workflow approval (approved): Deploy prod",
            ),
            (
                ApprovalStatus::Dismissed,
                (1, ada),
                "↩️ Dismissed by Ada Example",
                "[HIGH] Workflow approval (dismissed): Deploy prod",
            ),
            (
                ApprovalStatus::Dismissed,
                (0, ""),
                "↩️ Dismissed",
                "[HIGH] Workflow approval (dismissed): Deploy prod",
            ),
            (
                ApprovalStatus::Expired,
                (1, ada),
                "⌛ Ran out of time, so nothing was decided",
                "[HIGH] Workflow approval (ran out of time): Deploy prod",
            ),
        ];
        for (status, (received_approvals, decided_by), standing, text) in cases {
            let input = WorkflowApprovalCardInput {
                status,
                received_approvals,
                decided_by: decided_by.to_owned(),
                ..sample_input()
            };
            let is_open = status == ApprovalStatus::AwaitingSecondApproval;
            let approvals = json!(format!("{received_approvals}/2 approvals"));
            let expires = [json!("2026-01-01T01:00:00.000Z"), Value::Null];
            let expires = &expires[usize::from(!is_open)];

            let slack = build_slack_approval_card(&input);
            assert_eq!(slack.text, text);
            let shown = json!(slack.blocks).to_string();
            assert!(shown.contains(&format!("*Status*\\n{standing}")), "{shown}");
            assert_eq!(shown.contains("*Expires*"), is_open, "{status:?}");
            assert_eq!(shown.contains(r#""type":"button""#), is_open, "{status:?}");
            assert_eq!(shown.contains("Approve (2/2)"), is_open, "{status:?}");
            let link = "https://oneuptime.example/dashboard/proj/workflows/wf/logs";
            assert!(shown.contains(link), "{shown}");

            let teams = build_teams_approval_card(&input);
            assert_eq!(teams["fallbackText"], text);
            let facts = &teams["body"][2]["facts"];
            assert_eq!(said(facts, "Status"), standing);
            assert_eq!(said(facts, "Approvals"), approvals);
            assert_eq!(said(facts, "Expires"), *expires);
            let actions = teams["actions"].as_array().map(Vec::len);
            assert_eq!(actions, Some([0, 3][usize::from(is_open)]), "{status:?}");
            assert!(teams.to_string().contains(link), "{teams}");

            let mattermost = build_mattermost_approval_card(&input, Some(IN_THE_TEAM));
            assert_eq!(mattermost.text, text);
            let attachment = &mattermost.props["attachments"][0];
            assert_eq!(said(&attachment["fields"], "Status"), standing);
            assert_eq!(said(&attachment["fields"], "Approvals"), approvals);
            assert_eq!(said(&attachment["fields"], "Expires"), *expires);
            assert_eq!(attachment.get("actions").is_some(), is_open, "{status:?}");
            assert_eq!(attachment["title_link"], link);
        }
    }

    #[test]
    fn resolve_teams_service_url_checks_top_level_installed_teams_and_chats_in_order() {
        assert_eq!(resolve_teams_service_url(None, None), None);
        let obj = |v: Value| v.as_object().cloned().unwrap_or_default();

        let top = obj(json!({ "serviceUrl": " https://top.teams.example/ " }));
        assert_eq!(
            resolve_teams_service_url(Some(&top), None).as_deref(),
            Some("https://top.teams.example/")
        );

        let installed = obj(json!({
            "serviceUrl": "   ",
            "installedTeams": {
                "t1": { "serviceUrl": "https://t1.teams.example/" },
                "t2": { "serviceUrl": "https://t2.teams.example/" },
            }
        }));
        assert_eq!(
            resolve_teams_service_url(Some(&installed), Some("t2")).as_deref(),
            Some("https://t2.teams.example/")
        );
        assert!(resolve_teams_service_url(Some(&installed), Some("missing")).is_some());

        let chats = obj(json!({
            "installedTeams": { "t1": { "serviceUrl": "" } },
            "availableChats": { "c1": { "serviceUrl": "https://chat.teams.example/" } }
        }));
        assert_eq!(
            resolve_teams_service_url(Some(&chats), Some("t1")).as_deref(),
            Some("https://chat.teams.example/")
        );

        let empty = obj(json!({ "availableChats": { "c1": { "serviceUrl": "  " } } }));
        assert_eq!(resolve_teams_service_url(Some(&empty), None), None);
    }
}
