//! The settings of the steps that send somebody a message - Slack, Microsoft Teams, Discord,
//! Telegram and Email - read before anything is sent.
//!
//! A required setting that is left empty, or one that can never work, is a mistake in the workflow
//! and stops the run; what becomes of a message takes the step's Error output. An error names the
//! setting as the form does and never quotes it: a webhook's URL and a bot's token are credentials.

use ou_model_hooks::TEAMS_WEBHOOK_DOMAINS;
use ou_notifications::messaging_push::{is_valid_discord_webhook_url, TelegramMessage};
use ou_notifications::slack::is_valid_slack_incoming_webhook_url;
use ou_notifications::teams::is_valid_teams_incoming_webhook_url;
use serde_json::{Map, Value};

use crate::live_integration::optional_str;
use crate::send_email::EmailSettings;
use crate::types::WorkflowError;

/// What a step sends, and where to.
pub(crate) enum StepMessage {
    Email(EmailSettings),
    Slack {
        text: String,
        target: ChatTarget,
    },
    Teams(TeamsMessage),
    Discord {
        text: String,
        webhook_url: String,
    },
    Telegram {
        bot_token: String,
        message: TelegramMessage,
    },
}

/// A message to Microsoft Teams.
pub(crate) struct TeamsMessage {
    pub(crate) text: String,
    pub(crate) title: Option<String>,
    /// The team of a connected channel.
    pub(crate) team_id: Option<String>,
    pub(crate) target: ChatTarget,
}

/// Where a message to Slack or Microsoft Teams goes.
pub(crate) enum ChatTarget {
    /// A channel of the workspace the project is connected to, by its name or id. What it is
    /// posted with is the connection's own, never a token among the settings.
    Connected(String),
    /// An incoming webhook, by its URL.
    Webhook(String),
}

/// What is asked of the settings.
pub(crate) struct Rules {
    /// Whether a webhook has to be the chat tool's own.
    pub(crate) only_own_webhooks: bool,
    /// Whether an email needs a mail server in the step's settings.
    pub(crate) needs_mail_server: bool,
}

impl StepMessage {
    /// The message of a `component_id` step with these settings; `None` for a step that sends
    /// none. An error says which setting is missing, or can never work.
    pub(crate) fn read(
        component_id: &str,
        args: &Map<String, Value>,
        rules: &Rules,
    ) -> Result<Option<Self>, WorkflowError> {
        let text = |step: &str| required_setting(args, &["text", "message"], "Message Text", step);
        Ok(Some(match component_id {
            "send-email" => Self::Email(EmailSettings::read(args, rules.needs_mail_server)?),
            "slack-send-message-to-channel" => Self::Slack {
                text: text("Send Message to Slack")?,
                target: read_target(args, "Connected Slack Channel", &SLACK_WEBHOOKS, rules)?,
            },
            "microsoft-teams-send-message-to-channel" => Self::Teams(TeamsMessage {
                text: text("Send Message to Teams")?,
                title: optional_str(args, &["title"]),
                team_id: optional_str(args, &["team-id", "teamId"]),
                target: read_target(args, "Connected Teams Channel", &TEAMS_WEBHOOKS, rules)?,
            }),
            "discord-send-message-to-channel" => {
                let step = "Send Message to Discord";
                let message = &["text", "message", "content"];
                let text = required_setting(args, message, "Message Text", step)?;
                let url = required_setting(args, &WEBHOOK_URL, DISCORD_WEBHOOKS.setting, step)?;
                Self::Discord {
                    text,
                    webhook_url: DISCORD_WEBHOOKS.checked(url, rules)?,
                }
            }
            "telegram-send-message-to-chat" => {
                let step = "Send Message to Telegram";
                let keys = &["bot-token", "botToken"];
                let bot_token = required_setting(args, keys, "Telegram Bot Token", step)?;
                if !is_valid_telegram_bot_token(&bot_token) {
                    return Err(WorkflowError::BadData(
                        "Telegram Bot Token is not in a valid format. It should look like 123456789:ABCdefGhIJKlmnoPQRstuVWxyz, exactly as BotFather issued it."
                            .to_owned(),
                    ));
                }
                Self::Telegram {
                    bot_token,
                    message: TelegramMessage {
                        to: required_setting(args, &["chat-id", "chatId"], "Chat ID", step)?,
                        body: text(step)?,
                        parse_mode: optional_str(args, &["parse-mode", "parseMode"]),
                        disable_web_page_preview: None,
                    },
                }
            }
            _ => return Ok(None),
        }))
    }
}

/// A setting that `step` cannot do without, or that `name`, as the form calls it, is missing.
pub(crate) fn required_setting(
    args: &Map<String, Value>,
    keys: &[&str],
    name: &str,
    step: &str,
) -> Result<String, WorkflowError> {
    optional_str(args, keys)
        .ok_or_else(|| WorkflowError::BadData(format!("{name} is required for {step}.")))
}

const WEBHOOK_URL: [&str; 2] = ["webhook-url", "webhookUrl"];

/// The incoming webhooks of a chat tool.
struct Webhooks {
    /// What the form calls the setting with the URL of one.
    setting: &'static str,
    is_own: fn(&str) -> bool,
    /// What the URL of one has to be.
    rule: fn() -> String,
}

const SLACK_WEBHOOKS: Webhooks = Webhooks {
    setting: "Slack Incoming Webhook URL",
    is_own: is_valid_slack_incoming_webhook_url,
    rule: || "must start with https://hooks.slack.com/services/".to_owned(),
};
const TEAMS_WEBHOOKS: Webhooks = Webhooks {
    setting: "Teams Incoming Webhook URL",
    is_own: is_valid_teams_incoming_webhook_url,
    rule: || {
        let [hosts @ .., last] = TEAMS_WEBHOOK_DOMAINS;
        format!("must be an https URL on {} or {last}", hosts.join(", "))
    },
};
const DISCORD_WEBHOOKS: Webhooks = Webhooks {
    setting: "Discord Incoming Webhook URL",
    is_own: is_valid_discord_webhook_url,
    rule: || {
        "must start with https://discord.com/api/webhooks/ or https://discordapp.com/api/webhooks/"
            .to_owned()
    },
};

impl Webhooks {
    /// The URL of one, or what is wrong with it.
    fn checked(&self, url: String, rules: &Rules) -> Result<String, WorkflowError> {
        if rules.only_own_webhooks && !(self.is_own)(&url) {
            let (setting, rule) = (self.setting, (self.rule)());
            return Err(WorkflowError::BadData(format!("{setting} {rule}")));
        }
        Ok(url)
    }
}

/// Where a step posts: in the connected channel it names, else through its webhook.
fn read_target(
    args: &Map<String, Value>,
    channel_setting: &str,
    webhooks: &Webhooks,
    rules: &Rules,
) -> Result<ChatTarget, WorkflowError> {
    let channel = ["channel-name", "channelName", "channel-id", "channelId"];
    if let Some(channel) = optional_str(args, &channel) {
        return Ok(ChatTarget::Connected(channel));
    }
    let Some(url) = optional_str(args, &WEBHOOK_URL) else {
        let webhook_setting = webhooks.setting;
        return Err(WorkflowError::BadData(format!(
            "Provide either a {channel_setting} or a {webhook_setting}."
        )));
    };
    webhooks.checked(url, rules).map(ChatTarget::Webhook)
}

/// Validates Node's `TELEGRAM_BOT_TOKEN_REGEX` (`^\d+:[A-Za-z0-9_-]+$`) so a malformed token
/// can never inject path segments or query strings into the Telegram Bot API URL.
fn is_valid_telegram_bot_token(token: &str) -> bool {
    let Some((bot_id, secret)) = token.split_once(':') else {
        return false;
    };
    !bot_id.is_empty()
        && bot_id.bytes().all(|b| b.is_ascii_digit())
        && !secret.is_empty()
        && secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
