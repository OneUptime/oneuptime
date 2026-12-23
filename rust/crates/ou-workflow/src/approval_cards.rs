//! Interactive Unified Approval cards for Slack (Block Kit), Microsoft Teams (Adaptive Card 1.4),
//! and Mattermost (Message Attachments) with HMAC-SHA256 signed `ua1` action tokens
//! (`packages/Common/Server/Utils/Workspace/UnifiedApprovalCardBuilder.ts`, `#13219`).

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_crypto::{constant_time_eq_bytes, derive_purpose_key, hmac_sha256_bytes};
use serde_json::{json, Map, Value};
use url::Url;

/// Canonical Slack/Teams/Mattermost action ID for approving a unified approval card.
pub const UNIFIED_APPROVAL_APPROVE_ACTION_ID: &str = "unified_approval_approve";
/// Canonical Slack/Teams/Mattermost action ID for dismissing/rejecting a unified approval card.
pub const UNIFIED_APPROVAL_DISMISS_ACTION_ID: &str = "unified_approval_dismiss";

const TOKEN_PREFIX: &str = "ua1";
const SIGNING_KEY_LABEL: &str = "unified-approval-card-action";
const MAX_SIGNED_PAYLOAD_LENGTH: usize = 1_024;
const MAX_SOURCE_RECORD_ID_LENGTH: usize = 200;
const MAX_FINGERPRINT_LENGTH: usize = 128;

const SLACK_HEADER_MAX_LENGTH: usize = 150;
const SUMMARY_MAX_LENGTH: usize = 500;
const PREVIEW_MAX_LENGTH: usize = 400;
const FALLBACK_MAX_LENGTH: usize = 240;
const WORD_JOINER: char = '\u{2060}';
const DEFAULT_MATTERMOST_CALLBACK_URL: &str = "/api/mattermost/interactive";

/// Input data required to build a signed interactive approval card for a `RequestApproval` step.
#[derive(Debug, Clone)]
pub struct WorkflowApprovalCardInput {
    /// Owning project UUID.
    pub project_id: String,
    /// Approval record ID (`sourceRecordId`).
    pub approval_id: String,
    /// Card title.
    pub title: String,
    /// Card summary text.
    pub summary: String,
    /// Risk level (`Low`, `Medium`, `High`, `Critical`).
    pub risk_level: String,
    /// Number of distinct approvals required.
    pub required_approvals: u64,
    /// Optional ISO-8601 expiry timestamp.
    pub expires_at: String,
    /// Plan fingerprint bound into the signed button tokens.
    pub plan_fingerprint: String,
    /// Optional proposed action preview.
    pub action_preview: String,
    /// Optional relative or absolute deep link to OneUptime's approval inbox/log.
    pub deep_link_path: Option<String>,
    /// Optional Dashboard origin (`https://oneuptime.com`).
    pub dashboard_base_url: Option<String>,
    /// Installation token signing key used to sign `ua1` button action tokens.
    pub signing_key: String,
}

/// Decoded and signature-verified `ua1` approval button payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedApprovalActionPayload {
    /// Unified approval engine (`"Workflow"`, `"AutoRemediation"`, etc.).
    pub engine: String,
    /// Project UUID.
    pub project_id: String,
    /// Approval source record ID.
    pub source_record_id: String,
    /// Decision action (`"Approve"` or `"Dismiss"`).
    pub action: String,
    /// Optional plan fingerprint.
    pub plan_fingerprint: Option<String>,
}

/// Rendered Slack Block Kit approval card (`SlackApprovalCard`).
#[derive(Debug, Clone)]
pub struct SlackApprovalCard {
    /// Plain fallback text for notifications.
    pub text: String,
    /// Block Kit blocks including header, section, context, and interactive `actions` buttons.
    pub blocks: Vec<Value>,
}

/// Rendered Mattermost interactive attachment approval card (`MattermostApprovalCard`).
#[derive(Debug, Clone)]
pub struct MattermostApprovalCard {
    /// Fallback message text.
    pub text: String,
    /// Mattermost post `props` JSON containing `{ "attachments": [...] }`.
    pub props: Value,
}

fn sign_encoded_payload(encoded: &str, signing_key: &str) -> String {
    let derived = derive_purpose_key(signing_key, SIGNING_KEY_LABEL);
    let mac = hmac_sha256_bytes(&derived, encoded.as_bytes());
    URL_SAFE_NO_PAD.encode(mac)
}

/// Signs a canonical `ua1.<base64url>.<sig>` approval action token matching
/// `UnifiedApprovalCardBuilder.signActionPayload`.
pub fn sign_unified_approval_action_payload(
    engine: &str,
    project_id: &str,
    source_record_id: &str,
    action: &str,
    plan_fingerprint: &str,
    signing_key: &str,
) -> String {
    let payload_json = json!([
        engine,
        project_id,
        source_record_id,
        action,
        plan_fingerprint
    ])
    .to_string();
    let encoded = URL_SAFE_NO_PAD.encode(payload_json.as_bytes());
    let signature = sign_encoded_payload(&encoded, signing_key);
    format!("{TOKEN_PREFIX}.{encoded}.{signature}")
}

/// Verifies a `ua1.<base64url>.<sig>` approval action token matching
/// `UnifiedApprovalCardBuilder.verifyActionPayload`.
pub fn verify_unified_approval_action_payload(
    token: &str,
    signing_key: &str,
) -> Option<VerifiedApprovalActionPayload> {
    if token.is_empty() || token.len() > MAX_SIGNED_PAYLOAD_LENGTH {
        return None;
    }
    let mut parts = token.split('.');
    let (Some(TOKEN_PREFIX), Some(encoded), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    if encoded.is_empty() || signature.is_empty() {
        return None;
    }
    let expected = sign_encoded_payload(encoded, signing_key);
    if !constant_time_eq_bytes(expected.as_bytes(), signature.as_bytes()) {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(encoded).ok()?;
    let items: Vec<Value> = serde_json::from_slice(&decoded).ok()?;
    let [engine, project_id, source_record_id, action, plan_fingerprint] = items.as_slice() else {
        return None;
    };
    let engine = engine.as_str()?.to_owned();
    let project_id = project_id.as_str()?.to_owned();
    let source_record_id = source_record_id.as_str()?.to_owned();
    if source_record_id.trim().is_empty() || source_record_id.len() > MAX_SOURCE_RECORD_ID_LENGTH {
        return None;
    }
    let action = action.as_str()?.to_owned();
    if !matches!(action.as_str(), "Approve" | "Dismiss") {
        return None;
    }
    let fp = plan_fingerprint.as_str()?;
    if fp.len() > MAX_FINGERPRINT_LENGTH {
        return None;
    }
    Some(VerifiedApprovalActionPayload {
        engine,
        project_id,
        source_record_id,
        action,
        plan_fingerprint: (!fp.is_empty()).then(|| fp.to_owned()),
    })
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

fn approve_button_label(required_approvals: u64) -> String {
    let required = required_approvals.max(1);
    if required > 1 {
        format!("Approve (1/{required})")
    } else {
        "Approve".to_owned()
    }
}

fn fallback_text(input: &WorkflowApprovalCardInput) -> String {
    let (badge, _, _) = normalized_risk(&input.risk_level);
    let required = input.required_approvals.max(1);
    let progress = format!("0/{required} approvals");
    let safe_title = sanitize_plain_text(&input.title, SLACK_HEADER_MAX_LENGTH);
    truncate_clean(
        &format!("{badge} Workflow approval ({progress}): {safe_title}"),
        FALLBACK_MAX_LENGTH,
    )
}

fn signed_tokens(input: &WorkflowApprovalCardInput) -> (String, String) {
    let approve = sign_unified_approval_action_payload(
        "Workflow",
        &input.project_id,
        &input.approval_id,
        "Approve",
        &input.plan_fingerprint,
        &input.signing_key,
    );
    let dismiss = sign_unified_approval_action_payload(
        "Workflow",
        &input.project_id,
        &input.approval_id,
        "Dismiss",
        &input.plan_fingerprint,
        &input.signing_key,
    );
    (approve, dismiss)
}

/// Builds an interactive Slack Block Kit approval card (`UnifiedApprovalCardBuilder.buildSlackCard`).
pub fn build_slack_approval_card(input: &WorkflowApprovalCardInput) -> SlackApprovalCard {
    let (risk_badge, _, _) = normalized_risk(&input.risk_level);
    let required = input.required_approvals.max(1);
    let progress = format!("0/{required} approvals");
    let safe_header = sanitize_plain_text(
        &format!("{risk_badge} {}", input.title),
        SLACK_HEADER_MAX_LENGTH,
    );
    let safe_summary = escape_slack_mrkdwn(&input.summary, SUMMARY_MAX_LENGTH);
    let safe_url = resolve_safe_deep_link_url(
        input.deep_link_path.as_deref(),
        input.dashboard_base_url.as_deref(),
    );

    let mut fields = vec![
        json!({ "type": "mrkdwn", "text": "*Engine*\nWorkflow" }),
        json!({ "type": "mrkdwn", "text": format!("*Risk*\n{}", escape_slack_mrkdwn(risk_badge, 32)) }),
        json!({ "type": "mrkdwn", "text": format!("*Approvals*\n{}", escape_slack_mrkdwn(&progress, 64)) }),
        json!({ "type": "mrkdwn", "text": "*Status*\nPending" }),
    ];
    if !input.expires_at.is_empty() {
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

    let (approve_token, dismiss_token) = signed_tokens(input);
    let mut elements = vec![
        json!({
            "type": "button",
            "text": {
                "type": "plain_text",
                "text": approve_button_label(input.required_approvals),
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
    if let Some(url) = safe_url {
        elements.push(json!({
            "type": "button",
            "text": {
                "type": "plain_text",
                "text": "Open in OneUptime",
                "emoji": true
            },
            "url": url
        }));
    }
    blocks.push(json!({
        "type": "actions",
        "elements": elements
    }));

    SlackApprovalCard {
        text: fallback_text(input),
        blocks,
    }
}

/// Builds an interactive Microsoft Teams Adaptive Card 1.4 approval card
/// (`UnifiedApprovalCardBuilder.buildTeamsCard`).
pub fn build_teams_approval_card(input: &WorkflowApprovalCardInput) -> Value {
    let (risk_badge, _, teams_color) = normalized_risk(&input.risk_level);
    let required = input.required_approvals.max(1);
    let progress = format!("0/{required} approvals");
    let safe_title = escape_markdown_text(&input.title, SLACK_HEADER_MAX_LENGTH);
    let safe_summary = escape_markdown_text(&input.summary, SUMMARY_MAX_LENGTH);
    let safe_url = resolve_safe_deep_link_url(
        input.deep_link_path.as_deref(),
        input.dashboard_base_url.as_deref(),
    );

    let mut facts = vec![
        json!({ "title": "Engine", "value": "Workflow" }),
        json!({ "title": "Risk", "value": risk_badge }),
        json!({ "title": "Approvals", "value": progress }),
        json!({ "title": "Status", "value": "Pending" }),
    ];
    if !input.plan_fingerprint.is_empty() {
        facts.push(json!({
            "title": "Plan Fingerprint",
            "value": sanitize_plain_text(&input.plan_fingerprint, MAX_FINGERPRINT_LENGTH)
        }));
    }
    if !input.expires_at.is_empty() {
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

    let (approve_token, dismiss_token) = signed_tokens(input);
    let mut approve_data = Map::new();
    approve_data.insert(
        "actionId".to_owned(),
        json!(UNIFIED_APPROVAL_APPROVE_ACTION_ID),
    );
    approve_data.insert("payload".to_owned(), json!(approve_token));
    approve_data.insert("engine".to_owned(), json!("Workflow"));
    approve_data.insert("sourceRecordId".to_owned(), json!(input.approval_id));
    approve_data.insert("decision".to_owned(), json!("Approve"));
    if !input.plan_fingerprint.is_empty() {
        approve_data.insert("planFingerprint".to_owned(), json!(input.plan_fingerprint));
    }

    let mut dismiss_data = Map::new();
    dismiss_data.insert(
        "actionId".to_owned(),
        json!(UNIFIED_APPROVAL_DISMISS_ACTION_ID),
    );
    dismiss_data.insert("payload".to_owned(), json!(dismiss_token));
    dismiss_data.insert("engine".to_owned(), json!("Workflow"));
    dismiss_data.insert("sourceRecordId".to_owned(), json!(input.approval_id));
    dismiss_data.insert("decision".to_owned(), json!("Dismiss"));
    if !input.plan_fingerprint.is_empty() {
        dismiss_data.insert("planFingerprint".to_owned(), json!(input.plan_fingerprint));
    }

    let mut actions = vec![
        json!({
            "type": "Action.Submit",
            "title": approve_button_label(input.required_approvals),
            "style": "positive",
            "data": Value::Object(approve_data)
        }),
        json!({
            "type": "Action.Submit",
            "title": "Dismiss",
            "style": "destructive",
            "data": Value::Object(dismiss_data)
        }),
    ];
    if let Some(url) = safe_url {
        actions.push(json!({
            "type": "Action.OpenUrl",
            "title": "Open in OneUptime",
            "url": url
        }));
    }

    json!({
        "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
        "type": "AdaptiveCard",
        "version": "1.4",
        "fallbackText": fallback_text(input),
        "body": body,
        "actions": actions
    })
}

/// Builds an interactive Mattermost Message Attachment approval card
/// (`UnifiedApprovalCardBuilder.buildMattermostCard`).
pub fn build_mattermost_approval_card(input: &WorkflowApprovalCardInput) -> MattermostApprovalCard {
    let (risk_badge, hex_color, _) = normalized_risk(&input.risk_level);
    let required = input.required_approvals.max(1);
    let progress = format!("0/{required} approvals");
    let fallback = fallback_text(input);
    let safe_title = sanitize_plain_text(&input.title, SLACK_HEADER_MAX_LENGTH);
    let safe_summary = escape_markdown_text(&input.summary, SUMMARY_MAX_LENGTH);
    let safe_url = resolve_safe_deep_link_url(
        input.deep_link_path.as_deref(),
        input.dashboard_base_url.as_deref(),
    );
    let callback_url = input
        .dashboard_base_url
        .as_deref()
        .map(str::trim)
        .map(|base| base.trim_end_matches('/'))
        .filter(|base| !base.is_empty())
        .map(|base| format!("{base}{DEFAULT_MATTERMOST_CALLBACK_URL}"))
        .unwrap_or_else(|| DEFAULT_MATTERMOST_CALLBACK_URL.to_owned());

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
        json!({ "short": true, "title": "Approvals", "value": progress }),
        json!({ "short": true, "title": "Status", "value": "Pending" }),
    ];
    if !input.plan_fingerprint.is_empty() {
        fields.push(json!({
            "short": true,
            "title": "Plan Fingerprint",
            "value": sanitize_plain_text(&input.plan_fingerprint, MAX_FINGERPRINT_LENGTH)
        }));
    }
    if !input.expires_at.is_empty() {
        fields.push(json!({
            "short": true,
            "title": "Expires",
            "value": sanitize_plain_text(&input.expires_at, 64)
        }));
    }

    let (approve_token, dismiss_token) = signed_tokens(input);
    let mut approve_ctx = Map::new();
    approve_ctx.insert(
        "action_id".to_owned(),
        json!(UNIFIED_APPROVAL_APPROVE_ACTION_ID),
    );
    approve_ctx.insert("payload".to_owned(), json!(approve_token));
    approve_ctx.insert("engine".to_owned(), json!("Workflow"));
    approve_ctx.insert("sourceRecordId".to_owned(), json!(input.approval_id));
    approve_ctx.insert("decision".to_owned(), json!("Approve"));
    if !input.plan_fingerprint.is_empty() {
        approve_ctx.insert("planFingerprint".to_owned(), json!(input.plan_fingerprint));
    }

    let mut dismiss_ctx = Map::new();
    dismiss_ctx.insert(
        "action_id".to_owned(),
        json!(UNIFIED_APPROVAL_DISMISS_ACTION_ID),
    );
    dismiss_ctx.insert("payload".to_owned(), json!(dismiss_token));
    dismiss_ctx.insert("engine".to_owned(), json!("Workflow"));
    dismiss_ctx.insert("sourceRecordId".to_owned(), json!(input.approval_id));
    dismiss_ctx.insert("decision".to_owned(), json!("Dismiss"));
    if !input.plan_fingerprint.is_empty() {
        dismiss_ctx.insert("planFingerprint".to_owned(), json!(input.plan_fingerprint));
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
    if let Some(url) = safe_url {
        attachment.insert("title_link".to_owned(), json!(url));
    }
    attachment.insert("text".to_owned(), json!(text_parts.join("\n\n")));
    attachment.insert("fields".to_owned(), Value::Array(fields));
    attachment.insert(
        "actions".to_owned(),
        json!([
            {
                "id": "unifiedapprovalapprove",
                "name": approve_button_label(input.required_approvals),
                "type": "button",
                "style": "primary",
                "integration": {
                    "url": callback_url,
                    "context": Value::Object(approve_ctx)
                }
            },
            {
                "id": "unifiedapprovaldismiss",
                "name": "Dismiss",
                "type": "button",
                "style": "danger",
                "integration": {
                    "url": callback_url,
                    "context": Value::Object(dismiss_ctx)
                }
            }
        ]),
    );

    MattermostApprovalCard {
        text: fallback,
        props: json!({
            "attachments": [Value::Object(attachment)]
        }),
    }
}

/// Builds the plain-text email body for an email `RequestApproval` notification.
pub(crate) fn build_approval_email_body(input: &WorkflowApprovalCardInput) -> String {
    let review_url = resolve_safe_deep_link_url(
        input.deep_link_path.as_deref(),
        input.dashboard_base_url.as_deref(),
    );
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
/// `MicrosoftTeams/SendMessageToChannel.ts`).
pub fn build_teams_workflow_adaptive_card(title: Option<&str>, text: &str) -> Value {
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

/// Fits `text` within `max_chars` characters, appending an ellipsis note when truncated
/// (matching Node's `MessageFit.fitTextToLength` for Discord 2,000 & Mattermost 16,383 limits).
pub fn fit_text_to_length(text: &str, max_chars: usize) -> String {
    let char_count = text.chars().count();
    if char_count <= max_chars {
        return text.to_owned();
    }
    let suffix = "… (truncated)";
    let suffix_chars = suffix.chars().count();
    if max_chars <= suffix_chars {
        return text.chars().take(max_chars).collect();
    }
    let head: String = text.chars().take(max_chars - suffix_chars).collect();
    format!("{head}{suffix}")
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

    fn sample_input() -> WorkflowApprovalCardInput {
        WorkflowApprovalCardInput {
            project_id: "dddddddd-dddd-4ddd-8ddd-dddddddddddd".to_owned(),
            approval_id: "log-1:appr".to_owned(),
            title: "Deploy prod".to_owned(),
            summary: "Roll out 1.5 with <!channel> & @here".to_owned(),
            risk_level: "High".to_owned(),
            required_approvals: 2,
            expires_at: "2026-01-01T01:00:00.000Z".to_owned(),
            plan_fingerprint: "abc123def456".to_owned(),
            action_preview: "kubectl rollout restart".to_owned(),
            deep_link_path: Some("/dashboard/proj/workflows/wf/logs".to_owned()),
            dashboard_base_url: Some("https://oneuptime.example".to_owned()),
            signing_key: "test-signing-key".to_owned(),
        }
    }

    #[test]
    fn signed_action_payload_round_trips_and_rejects_tampering() {
        let token = sign_unified_approval_action_payload(
            "Workflow",
            "dddddddd-dddd-4ddd-8ddd-dddddddddddd",
            "log-1:appr",
            "Approve",
            "fp123",
            "secret-key",
        );
        assert!(token.starts_with("ua1."));
        let verified = verify_unified_approval_action_payload(&token, "secret-key");
        assert_eq!(
            verified,
            Some(VerifiedApprovalActionPayload {
                engine: "Workflow".to_owned(),
                project_id: "dddddddd-dddd-4ddd-8ddd-dddddddddddd".to_owned(),
                source_record_id: "log-1:appr".to_owned(),
                action: "Approve".to_owned(),
                plan_fingerprint: Some("fp123".to_owned()),
            })
        );
        assert!(verify_unified_approval_action_payload(&token, "wrong-key").is_none());
        let tampered = format!("{token}x");
        assert!(verify_unified_approval_action_payload(&tampered, "secret-key").is_none());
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

        let mm = build_mattermost_approval_card(&input);
        let att = &mm.props["attachments"][0];
        assert_eq!(att["color"], json!("#ea580c"));
        let mm_actions = att["actions"].as_array().cloned().unwrap_or_default();
        assert_eq!(mm_actions.len(), 2);
        assert_eq!(
            mm_actions[0]["integration"]["url"],
            json!("https://oneuptime.example/api/mattermost/interactive")
        );
        assert_eq!(
            mm_actions[0]["integration"]["context"]["action_id"],
            json!(UNIFIED_APPROVAL_APPROVE_ACTION_ID)
        );
        assert!(verify_unified_approval_action_payload(
            mm_actions[0]["integration"]["context"]["payload"]
                .as_str()
                .unwrap_or_default(),
            &input.signing_key
        )
        .is_some());
        assert_eq!(
            mm_actions[1]["integration"]["context"]["action_id"],
            json!(UNIFIED_APPROVAL_DISMISS_ACTION_ID)
        );
    }
}
