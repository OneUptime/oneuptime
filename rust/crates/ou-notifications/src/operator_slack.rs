//! Operator Slack webhook notifications (`OperatorSlackNotice.ts`, #14691).
//!
//! Posts server-level operator notices to the configured Slack incoming webhooks:
//! - `NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER`
//! - `NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT`
//! - `NOTIFICATION_SLACK_WEBHOOK_ON_DELETED_PROJECT`
//! - `NOTIFICATION_SLACK_WEBHOOK_ON_AI_FEEDBACK`
//!
//! Every untrusted value (user name, email, phone, company, project name, creator,
//! deletion feedback, AI feedback) is escaped through [`FeedMarkdown`] before
//! converting to Slack `mrkdwn` so tokens like `<!channel>` never ping Slack.

use chrono::{DateTime, Utc};
use ou_markdown::{
    convert_markdown_tables_for_slack, cut_to_length, FeedMarkdown, MarkdownArg, MarkdownText,
    SLACK_MARKDOWN_MAX_LENGTH, SLACK_TRUNCATED_SECTION_NOTE,
};
use serde_json::{Map, Value};

use crate::slack::{markdown_to_slack_mrkdwn, SlackClient};

const GOOGLE_ADS: &str = "Google Ads";

/// Click ID keys mapped to their ad platform in Node's exact priority order
/// (`OperatorSlackNotice.ts`, `AD_PLATFORM_BY_CLICK_ID`).
const AD_PLATFORM_BY_CLICK_ID: &[(&str, &str)] = &[
    ("gclid", GOOGLE_ADS),
    ("wbraid", GOOGLE_ADS),
    ("gbraid", GOOGLE_ADS),
    ("msclkid", "Microsoft Ads"),
    ("fbclid", "Meta"),
    ("li_fat_id", "LinkedIn"),
    ("twclid", "X"),
    ("rdt_cid", "Reddit"),
];

/// Microsoft Teams Bot Framework invoke name for feedback (`MicrosoftTeamsAiAnswer.ts`).
pub const TEAMS_FEEDBACK_INVOKE_NAME: &str = "message/submitAction";
/// Microsoft Teams Bot Framework action name for feedback (`MicrosoftTeamsAiAnswer.ts`).
pub const TEAMS_FEEDBACK_ACTION_NAME: &str = "feedback";
/// Maximum feedback text length kept from Teams (`MicrosoftTeamsAiAnswer.ts`).
const TEAMS_FEEDBACK_TEXT_MAX_LENGTH: usize = 4_000;
/// Maximum message ID length kept from Teams (`MicrosoftTeamsAiAnswer.ts`).
const TEAMS_MESSAGE_ID_MAX_LENGTH: usize = 200;

/// Configured operator Slack incoming webhook URLs (`NOTIFICATION_SLACK_WEBHOOK_ON_*`).
#[derive(Clone, Default)]
pub struct OperatorSlackWebhooks {
    /// `NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER`.
    pub on_created_user: Option<String>,
    /// `NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT`.
    pub on_created_project: Option<String>,
    /// `NOTIFICATION_SLACK_WEBHOOK_ON_DELETED_PROJECT`.
    pub on_deleted_project: Option<String>,
    /// `NOTIFICATION_SLACK_WEBHOOK_ON_AI_FEEDBACK`.
    pub on_ai_feedback: Option<String>,
    /// Optional custom Slack client (tests use `enforce_slack_hosts = false` for local mock servers).
    pub slack_client: Option<SlackClient>,
}

impl std::fmt::Debug for OperatorSlackWebhooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OperatorSlackWebhooks")
            .field("has_on_created_user", &self.on_created_user.is_some())
            .field("has_on_created_project", &self.on_created_project.is_some())
            .field("has_on_deleted_project", &self.on_deleted_project.is_some())
            .field("has_on_ai_feedback", &self.on_ai_feedback.is_some())
            .field("has_custom_slack_client", &self.slack_client.is_some())
            .finish()
    }
}

impl OperatorSlackWebhooks {
    /// Reads all four operator webhook URLs from a setting lookup function
    /// (e.g. `|name| env.get_non_empty(name)`).
    pub fn from_lookup<F>(mut get: F) -> Self
    where
        F: FnMut(&str) -> Option<String>,
    {
        let non_empty = |v: Option<String>| v.filter(|s| !s.trim().is_empty());
        Self {
            on_created_user: non_empty(get("NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER")),
            on_created_project: non_empty(get("NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT")),
            on_deleted_project: non_empty(get("NOTIFICATION_SLACK_WEBHOOK_ON_DELETED_PROJECT")),
            on_ai_feedback: non_empty(get("NOTIFICATION_SLACK_WEBHOOK_ON_AI_FEEDBACK")),
            slack_client: None,
        }
    }

    /// Returns the configured Slack client or a production client enforcing `hooks.slack.com`.
    pub fn client(&self) -> SlackClient {
        self.slack_client.clone().unwrap_or_default()
    }

    /// Spawns a background Slack post for a newly created user when configured.
    pub fn notify_user_created(&self, notice: &UserCreatedNotice, user_id: Option<&str>) {
        let Some(webhook_url) = self.on_created_user.clone() else {
            return;
        };
        let text = user_created_text(notice);
        spawn_operator_slack(
            self.client(),
            webhook_url,
            text,
            "user creation",
            None,
            user_id.map(str::to_owned),
        );
    }

    /// Spawns a background Slack post for a newly created project when configured.
    pub fn notify_project_created(&self, notice: &ProjectCreatedNotice) {
        let Some(webhook_url) = self.on_created_project.clone() else {
            return;
        };
        let text = project_created_text(notice);
        spawn_operator_slack(
            self.client(),
            webhook_url,
            text,
            "project creation",
            notice.project_id.clone(),
            None,
        );
    }

    /// Spawns a background Slack post for a deleted project when configured.
    pub fn notify_project_deleted(&self, notice: &ProjectDeletedNotice) {
        let Some(webhook_url) = self.on_deleted_project.clone() else {
            return;
        };
        let text = project_deleted_text(notice);
        spawn_operator_slack(
            self.client(),
            webhook_url,
            text,
            "project deletion",
            notice.project_id.clone(),
            None,
        );
    }
}

/// Data for a newly created user notice (`OperatorSlackNotice.UserCreatedNotice`).
#[derive(Debug, Clone, Default)]
pub struct UserCreatedNotice {
    /// User's email address.
    pub email: Option<String>,
    /// User's full name.
    pub name: Option<String>,
    /// User's company phone number.
    pub company_phone_number: Option<String>,
    /// User's company name.
    pub company_name: Option<String>,
    /// `utmSource` campaign value.
    pub utm_source: Option<String>,
    /// `utmMedium` campaign value.
    pub utm_medium: Option<String>,
    /// `utmCampaign` campaign value.
    pub utm_campaign: Option<String>,
    /// Google Ads `gad_source`.
    pub gad_source: Option<String>,
    /// Google Ads `gad_campaignid`.
    pub gad_campaign_id: Option<String>,
    /// Ad click ID map (`gclid`, `fbclid`, etc.).
    pub click_ids: Option<Map<String, Value>>,
}

/// Data for a newly created project notice (`OperatorSlackNotice.ProjectCreatedNotice`).
#[derive(Debug, Clone, Default)]
pub struct ProjectCreatedNotice {
    /// Project UUID string.
    pub project_id: Option<String>,
    /// Project display name.
    pub project_name: Option<String>,
    /// Creator's name (`createdOwnerName`).
    pub created_owner_name: Option<String>,
    /// Creator's email (`createdOwnerEmail`).
    pub created_owner_email: Option<String>,
    /// Subscription plan name.
    pub plan_name: Option<String>,
    /// Payment provider subscription status.
    pub subscription_status: Option<String>,
    /// Whether `BILLING_ENABLED=true`.
    pub is_billing_enabled: bool,
}

/// Data for a deleted project notice (`OperatorSlackNotice.ProjectDeletedNotice`).
#[derive(Debug, Clone, Default)]
pub struct ProjectDeletedNotice {
    /// Project UUID string.
    pub project_id: Option<String>,
    /// Project display name.
    pub project_name: Option<String>,
    /// Project creation timestamp.
    pub created_at: Option<DateTime<Utc>>,
    /// Project plan name.
    pub plan_name: Option<String>,
    /// Subscription status captured BEFORE cancelling the subscription.
    pub subscription_status: Option<String>,
    /// Creator's name (`createdByUser.name` or `createdOwnerName`).
    pub created_by_name: Option<String>,
    /// Creator's email (`createdByUser.email` or `createdOwnerEmail`).
    pub created_by_email: Option<String>,
    /// Optional reason the owner typed when deleting the project.
    pub deletion_reason: Option<String>,
}

/// Reaction given to an AI answer (`OperatorSlackNotice.AiAnswerFeedbackReaction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiAnswerFeedbackReaction {
    /// Thumbs up (`"like"`).
    Like,
    /// Thumbs down (`"dislike"`).
    Dislike,
}

/// Data for an AI answer feedback notice (`OperatorSlackNotice.AiAnswerFeedbackNotice`).
#[derive(Debug, Clone)]
pub struct AiAnswerFeedbackNotice {
    /// Chat platform name (e.g. `"Microsoft Teams"`).
    pub chat: String,
    /// Thumbs up or thumbs down.
    pub reaction: AiAnswerFeedbackReaction,
    /// Free-text feedback written by the user (empty when none).
    pub feedback: String,
    /// Resolved project ID, when known.
    pub project_id: Option<String>,
    /// Resolved project name, when known.
    pub project_name: Option<String>,
    /// Teams conversation type (`"personal"`, `"groupChat"`, `"channel"`).
    pub conversation_type: Option<String>,
    /// Sender display name as reported by Teams.
    pub user_name: Option<String>,
    /// Answer message ID (`replyToId`), when present.
    pub message_id: Option<String>,
}

/// Parsed feedback from a Microsoft Teams `message/submitAction` invoke (`MicrosoftTeamsAiAnswer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamsAiAnswerFeedback {
    /// `"like"` or `"dislike"`.
    pub reaction: AiAnswerFeedbackReaction,
    /// Extracted feedback text (trimmed, capped at 4,000 chars).
    pub text: String,
    /// `replyToId` (capped at 200 chars).
    pub message_id: String,
    /// `conversation.conversationType`.
    pub conversation_type: String,
    /// Tenant ID (`channelData.tenant.id` or `conversation.tenantId`).
    pub tenant_id: String,
    /// Sender display name (`from.name`).
    pub user_name: String,
}

/// Returns `true` when `activity` is a Teams AI feedback invoke
/// (`MicrosoftTeamsAiAnswer.isFeedback`).
pub fn is_teams_ai_feedback(activity: &Value) -> bool {
    activity.get("type").and_then(Value::as_str) == Some("invoke")
        && activity.get("name").and_then(Value::as_str) == Some(TEAMS_FEEDBACK_INVOKE_NAME)
        && activity
            .pointer("/value/actionName")
            .and_then(Value::as_str)
            == Some(TEAMS_FEEDBACK_ACTION_NAME)
}

/// Parses a Microsoft Teams feedback invoke (`MicrosoftTeamsAiAnswer.readFeedback`),
/// returning `None` when the activity is not feedback or names no recognized reaction.
pub fn read_teams_ai_feedback(activity: &Value) -> Option<TeamsAiAnswerFeedback> {
    if !is_teams_ai_feedback(activity) {
        return None;
    }
    let action_value = activity
        .pointer("/value/actionValue")
        .and_then(Value::as_object);
    let reaction = match action_value
        .and_then(|v| v.get("reaction"))
        .and_then(Value::as_str)
    {
        Some("like") => AiAnswerFeedbackReaction::Like,
        Some("dislike") => AiAnswerFeedbackReaction::Dislike,
        _ => return None,
    };

    let text = action_value
        .and_then(|v| v.get("feedback"))
        .map(extract_teams_feedback_text)
        .unwrap_or_default();

    let message_id: String = activity
        .get("replyToId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .take(TEAMS_MESSAGE_ID_MAX_LENGTH)
        .collect();

    let conversation_type = activity
        .pointer("/conversation/conversationType")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    let tenant_id = activity
        .pointer("/channelData/tenant/id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            activity
                .pointer("/conversation/tenantId")
                .and_then(Value::as_str)
        })
        .unwrap_or_default()
        .to_owned();

    let user_name = activity
        .pointer("/from/name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    Some(TeamsAiAnswerFeedback {
        reaction,
        text,
        message_id,
        conversation_type,
        tenant_id,
        user_name,
    })
}

/// Extracts feedback text sent by Teams (`MicrosoftTeamsAiAnswer.getFeedbackText`):
/// accepts `{ "feedbackText": "..." }`, a JSON-encoded string of that object, or plain text.
fn extract_teams_feedback_text(feedback: &Value) -> String {
    if let Some(obj) = feedback.as_object() {
        return obj
            .get("feedbackText")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .chars()
            .take(TEAMS_FEEDBACK_TEXT_MAX_LENGTH)
            .collect::<String>()
            .trim()
            .to_owned();
    }
    let Some(raw) = feedback.as_str() else {
        return String::new();
    };
    let written: String = raw
        .chars()
        .take(TEAMS_FEEDBACK_TEXT_MAX_LENGTH * 2)
        .collect();
    if let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(&written) {
        return parsed
            .get("feedbackText")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .chars()
            .take(TEAMS_FEEDBACK_TEXT_MAX_LENGTH)
            .collect::<String>()
            .trim()
            .to_owned();
    }
    written
        .chars()
        .take(TEAMS_FEEDBACK_TEXT_MAX_LENGTH)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Builds the Slack `mrkdwn` message for a newly created user (`OperatorSlackNotice.getUserCreatedText`).
pub fn user_created_text(data: &UserCreatedNotice) -> String {
    let mut lines = vec![
        md_lit("**New OneUptime User:**"),
        md_field("Email", nonempty_or_na(data.email.as_deref())),
        md_field("Name", nonempty_or_na(data.name.as_deref())),
        md_field(
            "Phone",
            nonempty_or_na(data.company_phone_number.as_deref()),
        ),
        md_field("Company", nonempty_or_na(data.company_name.as_deref())),
    ];
    if let Some(source) = describe_campaign(data) {
        lines.push(md_field("Source", &source));
    }
    to_slack_text(&lines)
}

/// Builds the Slack `mrkdwn` message for a newly created project (`OperatorSlackNotice.getProjectCreatedText`).
pub fn project_created_text(data: &ProjectCreatedNotice) -> String {
    let mut lines = vec![md_lit("**Project Created:**")];
    lines.extend(project_lines(
        data.project_name.as_deref(),
        data.project_id.as_deref(),
    ));
    if let Some(created_by) = describe_person(
        data.created_owner_name.as_deref(),
        data.created_owner_email.as_deref(),
    ) {
        lines.push(md_field("Created By", &created_by));
    }
    if data.is_billing_enabled {
        lines.push(md_field("Plan", nonempty_or_na(data.plan_name.as_deref())));
        lines.push(md_field(
            "Subscription Status",
            nonempty_or_na(data.subscription_status.as_deref()),
        ));
    }
    to_slack_text(&lines)
}

/// Builds the Slack `mrkdwn` message for a deleted project (`OperatorSlackNotice.getProjectDeletedText`).
pub fn project_deleted_text(data: &ProjectDeletedNotice) -> String {
    let created_date = data
        .created_at
        .map(format_utc_string)
        .unwrap_or_else(|| "N/A".to_owned());
    let mut lines = vec![md_lit("**Project Deleted:**")];
    lines.extend(project_lines(
        data.project_name.as_deref(),
        data.project_id.as_deref(),
    ));
    lines.push(md_field("Project Created Date", &created_date));
    lines.push(md_field(
        "Project Plan Name",
        nonempty_or_na(data.plan_name.as_deref()),
    ));
    if let Some(status) = nonempty(data.subscription_status.as_deref()) {
        lines.push(md_field("Project Subscription Status", status));
    }
    if let Some(created_by) = describe_person(
        data.created_by_name.as_deref(),
        data.created_by_email.as_deref(),
    ) {
        lines.push(md_field("Created By", &created_by));
    }
    lines.push(quote_markdown(
        "Deletion Feedback",
        data.deletion_reason.as_deref(),
    ));
    to_slack_text(&lines)
}

/// Builds the Slack `mrkdwn` message for AI answer feedback (`OperatorSlackNotice.getAiAnswerFeedbackText`).
pub fn ai_answer_feedback_text(data: &AiAnswerFeedbackNotice) -> String {
    let header = match data.reaction {
        AiAnswerFeedbackReaction::Dislike => md_lit("**OneUptime AI Answer Reported 👎:**"),
        AiAnswerFeedbackReaction::Like => md_lit("**OneUptime AI Answer Liked 👍:**"),
    };
    let conversation = conversation_name(data.conversation_type.as_deref());
    let where_line = if conversation.is_empty() {
        FeedMarkdown::builder()
            .lit("**Where:** ")
            .text(&data.chat)
            .build()
    } else {
        FeedMarkdown::builder()
            .lit("**Where:** ")
            .text(&data.chat)
            .lit(", ")
            .text(conversation)
            .build()
    };

    let mut lines = vec![header];
    lines.extend(project_lines(
        data.project_name.as_deref(),
        data.project_id.as_deref(),
    ));
    lines.push(where_line);

    if let Some(user_name) = data
        .user_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(md_field("From", user_name));
    }
    if let Some(message_id) = nonempty(data.message_id.as_deref()) {
        lines.push(md_field("Message ID", message_id));
    }
    lines.push(quote_markdown("Feedback", Some(&data.feedback)));
    to_slack_text(&lines)
}

/// Posts `text` to an operator's Slack incoming webhook without ever failing the caller
/// (`OperatorSlackNotice.post`).
pub async fn post_operator_slack(
    client: &SlackClient,
    webhook_url: &str,
    text: &str,
    about: &str,
    project_id: Option<&str>,
    user_id: Option<&str>,
) {
    if let Err(error) = client.send_incoming_webhook(webhook_url, text, None).await {
        tracing::error!(
            project_id = project_id.unwrap_or(""),
            user_id = user_id.unwrap_or(""),
            about,
            "Error sending slack message for {about}: {error}"
        );
    }
}

/// Spawns [`post_operator_slack`] in the background so user/project requests never wait on Slack.
pub fn spawn_operator_slack(
    client: SlackClient,
    webhook_url: String,
    text: String,
    about: &'static str,
    project_id: Option<String>,
    user_id: Option<String>,
) {
    tokio::spawn(async move {
        post_operator_slack(
            &client,
            &webhook_url,
            &text,
            about,
            project_id.as_deref(),
            user_id.as_deref(),
        )
        .await;
    });
}

fn describe_campaign(user: &UserCreatedNotice) -> Option<String> {
    let parts: Vec<&str> = [
        user.utm_source.as_deref(),
        user.utm_medium.as_deref(),
        user.utm_campaign.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect();
    if !parts.is_empty() {
        return Some(parts.join(" / "));
    }

    let platform = ad_platform(user)?;
    if platform == GOOGLE_ADS {
        if let Some(campaign_id) = nonempty(user.gad_campaign_id.as_deref()) {
            return Some(format!("{GOOGLE_ADS}, campaign {campaign_id}"));
        }
    }
    Some(platform.to_owned())
}

fn ad_platform(user: &UserCreatedNotice) -> Option<&'static str> {
    if let Some(click_ids) = &user.click_ids {
        for &(key, platform) in AD_PLATFORM_BY_CLICK_ID {
            if is_truthy_click_id(click_ids.get(key)) {
                return Some(platform);
            }
        }
    }
    if nonempty(user.gad_source.as_deref()).is_some()
        || nonempty(user.gad_campaign_id.as_deref()).is_some()
    {
        return Some(GOOGLE_ADS);
    }
    None
}

fn is_truthy_click_id(value: Option<&Value>) -> bool {
    match value {
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0),
        _ => false,
    }
}

fn describe_person(name: Option<&str>, email: Option<&str>) -> Option<String> {
    let name = name.map(str::trim).unwrap_or_default();
    let email = email.map(str::trim).unwrap_or_default();
    match (name.is_empty(), email.is_empty()) {
        (false, false) => Some(format!("{name} ({email})")),
        (false, true) => Some(name.to_owned()),
        (true, false) => Some(email.to_owned()),
        (true, true) => None,
    }
}

fn conversation_name(kind: Option<&str>) -> &str {
    match kind {
        Some("personal") => "personal chat",
        Some("groupChat") => "group chat",
        Some(other) => other,
        None => "",
    }
}

fn project_lines(project_name: Option<&str>, project_id: Option<&str>) -> [MarkdownText; 2] {
    [
        md_field("Project Name", nonempty_or_na(project_name)),
        md_field("Project ID", nonempty_or_na(project_id)),
    ]
}

fn md_lit(literal: &str) -> MarkdownText {
    FeedMarkdown::builder().lit(literal).build()
}

fn md_field(label: &str, value: &str) -> MarkdownText {
    FeedMarkdown::builder()
        .lit("**")
        .lit(label)
        .lit(":** ")
        .text(value)
        .build()
}

fn quote_markdown(title: &str, written: Option<&str>) -> MarkdownText {
    let trimmed = written.unwrap_or_default().trim();
    let feedback = cut_to_utf16_prefix(trimmed, SLACK_MARKDOWN_MAX_LENGTH);
    if feedback.is_empty() {
        return FeedMarkdown::builder()
            .lit("**")
            .lit(title)
            .lit(":** _None given_")
            .build();
    }

    let quoted_lines: Vec<MarkdownText> = split_line_breaks(feedback)
        .map(|line| {
            if line.trim().is_empty() {
                md_lit(">")
            } else {
                FeedMarkdown::builder().lit("> ").text(line).build()
            }
        })
        .collect();
    let args: Vec<MarkdownArg<'_>> = quoted_lines.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&args, "\n");

    FeedMarkdown::builder()
        .lit("**")
        .lit(title)
        .lit(":**\n\n")
        .markdown(&joined)
        .build()
}

fn split_line_breaks(text: &str) -> impl Iterator<Item = &str> {
    // Handles `\r\n`, `\r`, and `\n` identically to JS `/\r\n|\r|\n/`.
    let mut rest = Some(text);
    std::iter::from_fn(move || {
        let current = rest?;
        let bytes = current.as_bytes();
        for (idx, &b) in bytes.iter().enumerate() {
            if b == b'\r' {
                let next_start = if bytes.get(idx + 1) == Some(&b'\n') {
                    idx + 2
                } else {
                    idx + 1
                };
                rest = Some(&current[next_start..]);
                return Some(&current[..idx]);
            }
            if b == b'\n' {
                rest = Some(&current[idx + 1..]);
                return Some(&current[..idx]);
            }
        }
        rest = None;
        Some(current)
    })
}

fn cut_to_utf16_prefix(text: &str, max_utf16_units: usize) -> &str {
    let mut units = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let ch_units = ch.len_utf16();
        if units + ch_units > max_utf16_units {
            return &text[..end];
        }
        units += ch_units;
        end = idx + ch.len_utf8();
    }
    text
}

fn to_slack_text(lines: &[MarkdownText]) -> String {
    let args: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    let markdown = FeedMarkdown::join(&args, "\n").into_string();
    let cut = cut_to_length(&markdown, SLACK_MARKDOWN_MAX_LENGTH);
    let is_cut_short = cut.len() < markdown.len();
    let converted = markdown_to_slack_mrkdwn(&convert_markdown_tables_for_slack(cut));
    if is_cut_short {
        format!("{}{SLACK_TRUNCATED_SECTION_NOTE}", converted.trim_end())
    } else {
        converted
    }
}

/// Formats a UTC timestamp identically to JavaScript's `Date.prototype.toUTCString()`,
/// e.g. `"Sun, 06 Nov 1994 08:49:37 GMT"`.
fn format_utc_string(dt: DateTime<Utc>) -> String {
    dt.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

fn nonempty(value: Option<&str>) -> Option<&str> {
    value.filter(|s| !s.is_empty())
}

fn nonempty_or_na(value: Option<&str>) -> &str {
    nonempty(value).unwrap_or("N/A")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    #[test]
    fn user_created_text_matches_node_and_escapes_slack_mentions() {
        let mut clicks = Map::new();
        clicks.insert("gclid".to_owned(), json!("abc123"));
        let text = user_created_text(&UserCreatedNotice {
            email: Some("ada@acme.test".to_owned()),
            name: Some("<!channel> *Ada*".to_owned()),
            company_phone_number: Some("+14155550100".to_owned()),
            company_name: Some("Acme <!here>".to_owned()),
            utm_source: None,
            utm_medium: None,
            utm_campaign: None,
            gad_source: None,
            gad_campaign_id: Some("9988".to_owned()),
            click_ids: Some(clicks),
        });
        assert!(text.contains("*New OneUptime User:*"), "{text}");
        assert!(text.contains("*Email:* ada@acme.test"), "{text}");
        assert!(text.contains("*Phone:* +14155550100"), "{text}");
        assert!(
            text.contains("*Source:* Google Ads, campaign 9988"),
            "{text}"
        );
        assert!(
            !text.contains("<!channel>") && !text.contains("<!here>"),
            "Slack channel pings must be escaped: {text}"
        );
    }

    #[test]
    fn user_created_text_prefers_utm_over_click_ids_and_omits_source_when_absent() {
        let with_utm = user_created_text(&UserCreatedNotice {
            email: Some("a@b.test".to_owned()),
            utm_source: Some("google".to_owned()),
            utm_medium: Some("cpc".to_owned()),
            utm_campaign: Some("spring".to_owned()),
            ..UserCreatedNotice::default()
        });
        assert!(
            with_utm.contains("*Source:* google / cpc / spring"),
            "{with_utm}"
        );

        let bare = user_created_text(&UserCreatedNotice {
            email: Some("a@b.test".to_owned()),
            ..UserCreatedNotice::default()
        });
        assert!(bare.contains("*Name:* N/A"), "{bare}");
        assert!(bare.contains("*Phone:* N/A"), "{bare}");
        assert!(bare.contains("*Company:* N/A"), "{bare}");
        assert!(!bare.contains("*Source:*"), "{bare}");
    }

    #[test]
    fn project_created_text_includes_plan_only_when_billing_enabled() {
        let base = ProjectCreatedNotice {
            project_id: Some("11111111-2222-4333-8444-555555555555".to_owned()),
            project_name: Some("<!channel> Payments".to_owned()),
            created_owner_name: Some("Ada Lovelace".to_owned()),
            created_owner_email: Some("ada@acme.test".to_owned()),
            plan_name: Some("Growth".to_owned()),
            subscription_status: Some("active".to_owned()),
            is_billing_enabled: true,
        };
        let billed = project_created_text(&base);
        assert!(billed.contains("*Project Created:*"), "{billed}");
        assert!(
            billed.contains("*Created By:* Ada Lovelace (ada@acme.test)"),
            "{billed}"
        );
        assert!(billed.contains("*Plan:* Growth"), "{billed}");
        assert!(billed.contains("*Subscription Status:* active"), "{billed}");
        assert!(!billed.contains("<!channel>"), "{billed}");

        let self_hosted = project_created_text(&ProjectCreatedNotice {
            is_billing_enabled: false,
            ..base
        });
        assert!(!self_hosted.contains("*Plan:*"), "{self_hosted}");
        assert!(
            !self_hosted.contains("*Subscription Status:*"),
            "{self_hosted}"
        );
    }

    #[test]
    fn project_deleted_text_quotes_feedback_and_formats_utc_date() {
        let created = Utc
            .with_ymd_and_hms(1994, 11, 6, 8, 49, 37)
            .single()
            .unwrap_or_else(Utc::now);
        let text = project_deleted_text(&ProjectDeletedNotice {
            project_id: Some("11111111-2222-4333-8444-555555555555".to_owned()),
            project_name: Some("Acme".to_owned()),
            created_at: Some(created),
            plan_name: Some("Scale".to_owned()),
            subscription_status: Some("active".to_owned()),
            created_by_name: Some("Ada".to_owned()),
            created_by_email: Some("ada@acme.test".to_owned()),
            deletion_reason: Some("Too noisy\r\n\r\n<!channel> goodbye".to_owned()),
        });
        assert!(text.contains("*Project Deleted:*"), "{text}");
        assert!(
            text.contains("*Project Created Date:* Sun, 06 Nov 1994 08:49:37 GMT"),
            "{text}"
        );
        assert!(text.contains("*Project Plan Name:* Scale"), "{text}");
        assert!(
            text.contains("*Project Subscription Status:* active"),
            "{text}"
        );
        assert!(text.contains("*Created By:* Ada (ada@acme.test)"), "{text}");
        assert!(
            text.contains("*Deletion Feedback:*\n\n> Too noisy\n>\n> "),
            "{text}"
        );
        assert!(!text.contains("<!channel>"), "{text}");

        let empty_reason = project_deleted_text(&ProjectDeletedNotice::default());
        assert!(
            empty_reason.contains("*Deletion Feedback:* _None given_"),
            "{empty_reason}"
        );
    }

    #[test]
    fn ai_answer_feedback_text_and_teams_parser_match_node() {
        let activity = json!({
            "type": "invoke",
            "name": "message/submitAction",
            "replyToId": "msg-42",
            "from": { "name": "Jane Doe" },
            "conversation": { "conversationType": "groupChat", "tenantId": "tenant-1" },
            "value": {
                "actionName": "feedback",
                "actionValue": {
                    "reaction": "dislike",
                    "feedback": "{\"feedbackText\":\"Wrong metric <!channel>\"}"
                }
            }
        });
        assert!(is_teams_ai_feedback(&activity));
        let parsed = read_teams_ai_feedback(&activity);
        assert_eq!(
            parsed,
            Some(TeamsAiAnswerFeedback {
                reaction: AiAnswerFeedbackReaction::Dislike,
                text: "Wrong metric <!channel>".to_owned(),
                message_id: "msg-42".to_owned(),
                conversation_type: "groupChat".to_owned(),
                tenant_id: "tenant-1".to_owned(),
                user_name: "Jane Doe".to_owned(),
            })
        );
        let fb = parsed.unwrap_or_else(|| TeamsAiAnswerFeedback {
            reaction: AiAnswerFeedbackReaction::Like,
            text: String::new(),
            message_id: String::new(),
            conversation_type: String::new(),
            tenant_id: String::new(),
            user_name: String::new(),
        });
        let text = ai_answer_feedback_text(&AiAnswerFeedbackNotice {
            chat: "Microsoft Teams".to_owned(),
            reaction: fb.reaction,
            feedback: fb.text,
            project_id: Some("p-1".to_owned()),
            project_name: Some("Acme".to_owned()),
            conversation_type: Some(fb.conversation_type),
            user_name: Some(fb.user_name),
            message_id: Some(fb.message_id),
        });
        assert!(
            text.contains("*OneUptime AI Answer Reported 👎:*"),
            "{text}"
        );
        assert!(
            text.contains("*Where:* Microsoft Teams, group chat"),
            "{text}"
        );
        assert!(text.contains("*From:* Jane Doe"), "{text}");
        assert!(text.contains("*Message ID:* msg-42"), "{text}");
        assert!(text.contains("*Feedback:*\n\n> Wrong metric "), "{text}");
        assert!(!text.contains("<!channel>"), "{text}");
    }

    #[tokio::test]
    async fn operator_slack_feedback_variants_attribution_chunking_and_failed_webhook() {
        // Object feedback (non-string), unknown reaction, missing actionName, like reaction with empty conversation_type
        assert!(read_teams_ai_feedback(&json!({ "value": { "actionName": "other" } })).is_none());
        assert!(read_teams_ai_feedback(&json!({
            "value": { "actionName": "feedback", "actionValue": { "reaction": "meh" } }
        }))
        .is_none());
        let obj_fb = read_teams_ai_feedback(&json!({
            "type": "invoke",
            "name": "message/submitAction",
            "value": {
                "actionName": "feedback",
                "actionValue": {
                    "reaction": "like",
                    "feedback": { "feedbackText": "  Great answer!  " }
                }
            }
        }));
        assert_eq!(
            obj_fb.as_ref().map(|f| (f.reaction, f.text.as_str())),
            Some((AiAnswerFeedbackReaction::Like, "Great answer!"))
        );
        let no_fb = read_teams_ai_feedback(&json!({
            "type": "invoke",
            "name": "message/submitAction",
            "value": {
                "actionName": "feedback",
                "actionValue": { "reaction": "like", "feedback": 42 }
            }
        }));
        assert_eq!(no_fb.as_ref().map(|f| f.text.as_str()), Some(""));

        let like_notice = ai_answer_feedback_text(&AiAnswerFeedbackNotice {
            chat: "Slack".to_owned(),
            reaction: AiAnswerFeedbackReaction::Like,
            feedback: String::new(),
            project_id: None,
            project_name: None,
            conversation_type: None,
            user_name: None,
            message_id: None,
        });
        assert!(like_notice.contains("*Where:* Slack"), "{like_notice}");

        // Attribution helpers: GOOGLE_ADS via gbraid/wbraid, custom platform, bool/number truthy, name_or_email variants
        let mut clicks = Map::new();
        clicks.insert("gbraid".to_owned(), json!(true));
        let u_google = user_created_text(&UserCreatedNotice {
            email: Some("only@email.test".to_owned()),
            name: None,
            company_phone_number: None,
            company_name: None,
            utm_source: None,
            utm_medium: None,
            utm_campaign: None,
            gad_source: None,
            gad_campaign_id: None,
            click_ids: Some(clicks),
        });
        assert!(u_google.contains(GOOGLE_ADS), "{u_google}");

        let mut num_clicks = Map::new();
        num_clicks.insert("ttclid".to_owned(), json!(1));
        let u_other = user_created_text(&UserCreatedNotice {
            email: None,
            name: Some("Name Only".to_owned()),
            company_phone_number: None,
            company_name: None,
            utm_source: Some("newsletter".to_owned()),
            utm_medium: None,
            utm_campaign: None,
            gad_source: None,
            gad_campaign_id: None,
            click_ids: Some(num_clicks),
        });
        assert!(u_other.contains("Name Only"), "{u_other}");

        // Line break splitting (`\r\n`, `\r`, `\n`), UTF-16 truncation + empty webhook no-ops + failed webhook error logging
        let lines: Vec<&str> = split_line_breaks("a\r\nb\rc\nd").collect();
        assert_eq!(lines, vec!["a", "b", "c", "d"]);
        assert!(!cut_to_utf16_prefix(&"x".repeat(4000), 100).is_empty());
        let long_fb = ai_answer_feedback_text(&AiAnswerFeedbackNotice {
            chat: "Slack".to_owned(),
            reaction: AiAnswerFeedbackReaction::Dislike,
            feedback: "w ".repeat(2000),
            project_id: None,
            project_name: None,
            conversation_type: None,
            user_name: None,
            message_id: None,
        });
        assert!(!long_fb.is_empty());

        let empty_hooks = OperatorSlackWebhooks::default();
        empty_hooks.notify_user_created(
            &UserCreatedNotice {
                email: Some("a@b.test".to_owned()),
                name: None,
                company_phone_number: None,
                company_name: None,
                utm_source: None,
                utm_medium: None,
                utm_campaign: None,
                gad_source: None,
                gad_campaign_id: None,
                click_ids: None,
            },
            None,
        );
        empty_hooks.notify_project_created(&ProjectCreatedNotice {
            project_name: Some("P".to_owned()),
            project_id: Some("p1".to_owned()),
            created_owner_name: None,
            created_owner_email: None,
            plan_name: None,
            subscription_status: None,
            is_billing_enabled: false,
        });
        empty_hooks.notify_project_deleted(&ProjectDeletedNotice {
            project_name: Some("P".to_owned()),
            project_id: Some("p1".to_owned()),
            created_at: None,
            plan_name: None,
            subscription_status: None,
            created_by_name: None,
            created_by_email: None,
            deletion_reason: None,
        });

        let client = SlackClient::new("http://127.0.0.1:1/api", false);
        post_operator_slack(
            &client,
            "http://127.0.0.1:1/hook",
            "hello",
            "test notice",
            Some("p1"),
            Some("u1"),
        )
        .await;
    }
}
