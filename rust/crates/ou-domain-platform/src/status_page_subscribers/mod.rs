//! Full `StatusPageSubscriberService` domain logic (#14032):
//! - Contact validation across all 5 channels (Email, SMS, Slack, Microsoft Teams, Webhook)
//! - Allowed email domains, `limitSubscribersToPrivateUsers`, channel toggles, Free plan limit,
//!   archived/blocked checks, SSRF public-egress validation on visitor webhooks, and language validation
//! - Duplicate contact checks (`holdsItsContact`: confirmed or unconfirmed within 24h) + stale replacement
//! - Confirmation & welcome emails, real manage-subscription link sending (constant generic response)
//! - Lowercase `/^[0-9a-f]{64}$/` constant-time token matching (with placeholder fallback)
//! - Read-only `GET /unsubscribe/...` (`getUnsubscribeLinkDetails`) and atomic single-statement
//!   idempotent `POST /unsubscribe/...` (`unsubscribe()`)
//! - Audit log (`AuditEmitter`), workflow trigger (`WorkflowTriggerEmitter`), realtime
//!   (`RealtimeEventEmitter`), and team unsubscribe notice (`notifyTeamOfUnsubscribe`)

mod notifier;
mod routes;
#[cfg(test)]
mod tests;
mod validation;

pub use notifier::*;
pub use routes::*;
pub use validation::*;

use crate::state::{
    PlatformDomainState, StatusPageSubscriberPolicy, SubscriberMessageTemplate,
    SubscriberNotificationKind, SubscriberNotificationMessage,
};
use crate::PlatformError;
use axum::http::{header, HeaderMap};
use ou_config::{ConfigWarning, EnvSource};
use ou_i18n::{is_rtl_language, ServerTranslator, DEFAULT_LANGUAGE};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_security::subscriber_messages::{mailbox_of, phone_line, webhook_address};
use ou_security::{CounterRefusal, RateLimitStore};
use ou_workers::executors::status_page_subscribers::compile_plain_template;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

/// 64-hex placeholder used to run constant-time comparisons even when no subscriber
/// exists or a presented token is malformed.
pub(super) const PLACEHOLDER_HEX_64: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

/// Maximum subscribers allowed on the Free plan (`AllowedSubscribersCountInFreePlan`).
pub const ALLOWED_SUBSCRIBERS_IN_FREE_PLAN: u64 = 100;

/// Confirmation link validity window (24 hours, matching `StatusPageSubscriberConfirmationCode`).
pub const CONFIRMATION_LINK_TTL_HOURS: i64 = 24;

/// Maximum subscribers emailed per `manage-subscription` call
/// (`MAX_SUBSCRIBERS_PER_MANAGE_SUBSCRIPTION_REQUEST`).
pub const MAX_SUBSCRIBERS_PER_MANAGE_REQUEST: usize = 20;

/// Supported OneUptime subscriber language codes (`READER_LANGUAGE_CODES` /
/// `SUPPORTED_DASHBOARD_LANGUAGE_CODES`, matching legacy Node exactly).
pub const SUPPORTED_LANGUAGES: &[&str] = &[
    "en", "de", "fr", "es", "it", "pt", "nl", "da", "no", "sv", "ru", "ja", "ko", "zh-CN", "zh-TW",
    "hi", "fa", "ar",
];

/// `Number.MAX_SAFE_INTEGER`: the largest limit Node reads.
pub(super) const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

/// How many sign-ups, manage links, and text messages one client address and one
/// contact may ask for (Node's `PublicMessageRateLimit`, `#14400`, `#14689`): each
/// kind counted on its own, per client in `client_window_secs` and per contact in
/// `contact_window_secs`, plus an additional per-client limit on text messages across
/// every kind together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscriberMessageLimits {
    /// `PUBLIC_MESSAGE_RATE_LIMIT_WINDOW_SECONDS` (a quarter of an hour).
    pub client_window_secs: u64,
    /// `PUBLIC_MESSAGE_RATE_LIMIT_PER_CONTACT_WINDOW_SECONDS` (an hour).
    pub contact_window_secs: u64,
    /// `PUBLIC_MESSAGE_RATE_LIMIT_TEXT_MESSAGES_PER_IP` (10): text messages one
    /// client address may cause per client window across sign-ups and manage links.
    pub text_messages_per_ip: u64,
    /// Sign-ups (`POST /status-page/subscribe`): per client
    /// (`PUBLIC_MESSAGE_RATE_LIMIT_STATUS_PAGE_SIGN_UPS_PER_IP`, 60) and per
    /// contact (`..._SIGN_UPS_PER_CONTACT`, 10).
    pub sign_ups: (u64, u64),
    /// Manage links (`POST /status-page/manage-subscription`): per client
    /// (`PUBLIC_MESSAGE_RATE_LIMIT_STATUS_PAGE_MANAGE_LINKS_PER_IP`, 30) and
    /// per contact (`..._MANAGE_LINKS_PER_CONTACT`, 5): a person who lost the
    /// link asks once or twice.
    pub manage_links: (u64, u64),
}

impl Default for SubscriberMessageLimits {
    fn default() -> Self {
        Self {
            client_window_secs: 15 * 60,
            contact_window_secs: 60 * 60,
            text_messages_per_ip: 10,
            sign_ups: (60, 10),
            manage_links: (30, 5),
        }
    }
}

impl SubscriberMessageLimits {
    /// The limits `env` sets, each a whole number of 1 or more, else its
    /// default with a warning.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Self {
        let defaults = Self::default();
        let mut read = |name: &str, default: u64| {
            let key = format!("PUBLIC_MESSAGE_RATE_LIMIT_{name}");
            let fallback = i64::try_from(default).unwrap_or(MAX_SAFE_INTEGER);
            let value = env.parse_int(&key, fallback, Some(1), Some(MAX_SAFE_INTEGER), warnings);
            u64::try_from(value).unwrap_or(default)
        };
        Self {
            client_window_secs: read("WINDOW_SECONDS", defaults.client_window_secs),
            contact_window_secs: read("PER_CONTACT_WINDOW_SECONDS", defaults.contact_window_secs),
            text_messages_per_ip: read("TEXT_MESSAGES_PER_IP", defaults.text_messages_per_ip),
            sign_ups: (
                read("STATUS_PAGE_SIGN_UPS_PER_IP", defaults.sign_ups.0),
                read("STATUS_PAGE_SIGN_UPS_PER_CONTACT", defaults.sign_ups.1),
            ),
            manage_links: (
                read("STATUS_PAGE_MANAGE_LINKS_PER_IP", defaults.manage_links.0),
                read(
                    "STATUS_PAGE_MANAGE_LINKS_PER_CONTACT",
                    defaults.manage_links.1,
                ),
            ),
        }
    }

    /// What a kind may be asked for: per client, per contact.
    pub(super) fn of(&self, kind: SubscriberMessageKind) -> (u64, u64) {
        match kind {
            SubscriberMessageKind::SignUp => self.sign_ups,
            SubscriberMessageKind::ManageLink => self.manage_links,
        }
    }
}

/// What a subscriber endpoint sends, as its counts know it (`PublicMessageKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SubscriberMessageKind {
    /// A sign-up's confirmation (`status-page-sign-up`).
    SignUp,
    /// The links to manage a subscription (`status-page-manage-link`).
    ManageLink,
}

impl SubscriberMessageKind {
    /// Its name in Node's `pubmsg:rl:{kind}:...` keys and logs.
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::SignUp => "status-page-sign-up",
            Self::ManageLink => "status-page-manage-link",
        }
    }

    /// What a client refused by its own kind counter is told (`CLIENT_REFUSALS`).
    pub(super) fn client_refusal(self) -> &'static str {
        match self {
            Self::SignUp => {
                "Too many sign-ups from your network. Please wait a few minutes and try again."
            }
            Self::ManageLink => {
                "Too many links asked for from your network. Please wait a few minutes and try again."
            }
        }
    }

    /// What a client refused by its text-message counter is told (`CLIENT_TEXT_MESSAGE_REFUSALS`).
    pub(super) fn client_text_message_refusal(self) -> &'static str {
        match self {
            Self::SignUp => {
                "Too many sign-ups by text message from your network. Please wait a few minutes and try again."
            }
            Self::ManageLink => {
                "Too many links asked for by text message from your network. Please wait a few minutes and try again."
            }
        }
    }

    /// What a client refused by a contact's counter is told (`CONTACT_REFUSALS`).
    pub(super) fn contact_refusal(self, channel: SubscriberRateLimitChannel) -> String {
        let name = channel.contact_name();
        match self {
            Self::SignUp => {
                format!("Too many sign-ups for {name} in the last hour. Please try again later.")
            }
            Self::ManageLink => {
                format!(
                    "Too many links asked for {name} in the last hour. Please use the latest one, or try again later."
                )
            }
        }
    }

    /// What a text-message request is told while the rate-limit store is unreachable
    /// (`TEXT_MESSAGE_UNAVAILABLE_REFUSALS`).
    pub(super) fn text_message_unavailable_refusal(self) -> &'static str {
        match self {
            Self::SignUp => {
                "Sign-ups by text message cannot be accepted right now. Please try again in a few minutes."
            }
            Self::ManageLink => {
                "Links cannot be sent by text message right now. Please try again in a few minutes."
            }
        }
    }
}

/// Channel of a subscriber rate-limit contact (`PublicMessageChannel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SubscriberRateLimitChannel {
    Email,
    TextMessage,
    Slack,
    MicrosoftTeams,
    Webhook,
}

impl SubscriberRateLimitChannel {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::TextMessage => "text-message",
            Self::Slack => "slack",
            Self::MicrosoftTeams => "microsoft-teams",
            Self::Webhook => "webhook",
        }
    }

    pub(super) fn contact_name(self) -> &'static str {
        match self {
            Self::Email => "this email address",
            Self::TextMessage => "this phone number",
            Self::Slack => "this Slack channel",
            Self::MicrosoftTeams => "this Microsoft Teams channel",
            Self::Webhook => "this webhook",
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct SubscriberRateLimitContact {
    pub(super) channel: SubscriberRateLimitChannel,
    pub(super) canonical: String,
}

impl SubscriberRateLimitContact {
    pub(super) fn for_email(email: &str) -> Result<Self, PlatformError> {
        let canonical = mailbox_of(email).ok_or_else(|| {
            PlatformError::BadData(
                ou_domain_core::message_limits::ONE_EMAIL_ADDRESS_MESSAGE.to_string(),
            )
        })?;
        Ok(Self {
            channel: SubscriberRateLimitChannel::Email,
            canonical,
        })
    }

    pub(super) fn for_phone(phone: &str) -> Self {
        Self {
            channel: SubscriberRateLimitChannel::TextMessage,
            canonical: phone_line(phone),
        }
    }

    pub(super) fn for_webhook(channel: SubscriberRateLimitChannel, url: &str) -> Self {
        Self {
            channel,
            canonical: webhook_address(url),
        }
    }

    pub(super) fn for_workspace(
        channel: SubscriberRateLimitChannel,
        status_page_id: &str,
        workspace: &str,
    ) -> Self {
        Self {
            channel,
            canonical: format!(
                "{}:{}",
                status_page_id.to_ascii_lowercase(),
                workspace.trim().to_ascii_lowercase()
            ),
        }
    }

    pub(super) fn key_hash(&self) -> String {
        let digest =
            Sha256::digest(format!("{}:{}", self.channel.as_str(), self.canonical).as_bytes());
        hex::encode(digest)[..32].to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SubscriberRateLimitScope {
    Client,
    ClientTextMessages,
    Contact,
}

ou_security::rate_limit_scope_names!(SubscriberRateLimitScope {
    Client => "client",
    ClientTextMessages => "client-text-messages",
    Contact => "contact",
});

pub(super) struct SubscriberRateLimitPermit {
    pub(super) contact_key: Option<(String, u64)>,
}

impl SubscriberRateLimitPermit {
    pub(super) fn none() -> Self {
        Self { contact_key: None }
    }

    pub(super) async fn give_back(self, store: &dyn RateLimitStore) {
        let Some((key, ttl)) = self.contact_key else {
            return;
        };
        if let Err(err) = store.decrement_by(&key, 1, ttl).await {
            tracing::warn!(%err, "PublicMessageRateLimit: could not give subscriber contact count back");
        }
    }
}

pub(super) fn describe_subscriber_limit(
    refusal: &CounterRefusal<SubscriberRateLimitScope>,
    channel: Option<SubscriberRateLimitChannel>,
) -> String {
    let scope = match refusal.scope {
        SubscriberRateLimitScope::Client => "client",
        SubscriberRateLimitScope::ClientTextMessages => "client-text-messages",
        SubscriberRateLimitScope::Contact => "contact",
    };
    let suffix = channel
        .map(|c| format!(", {}", c.as_str()))
        .unwrap_or_default();
    match &refusal.ipv6_network_64 {
        Some(network) => format!("{scope} limit of {network}{suffix}"),
        None => format!("{scope} limit{suffix}"),
    }
}

/// Error messages matching legacy Node `StatusPageSubscriberService.ts`.
pub const ONE_CONTACT_PER_SIGN_UP_MESSAGE: &str = "Please subscribe with one contact at a time.";
pub const ALREADY_SUBSCRIBED_MESSAGE: &str = "You are already subscribed to this status page.";
pub const UNSUPPORTED_SUBSCRIBER_LANGUAGE_MESSAGE: &str = "Unsupported subscriber language.";
pub const CONFIRMATION_LINK_EXPIRED_MESSAGE: &str =
    "This confirmation link has expired. Please subscribe again.";
pub const CONFIRMATION_NOT_FOUND_MESSAGE: &str =
    "Subscriber not found or confirmation token is invalid";
pub const EMAIL_ONLY_PRIVATE_USERS_MESSAGE: &str =
    "This status page only takes email subscriptions.";
pub const NOT_SIGNED_IN_READER_MESSAGE: &str = "Sign in to this status page to subscribe to it.";
/// `SubscriberRestrictionMessages.notOwnEmail`.
pub const NOT_OWN_EMAIL_MESSAGE: &str =
    "Subscribe with the email address you sign in to this status page with.";
pub const ARCHIVED_PAGE_NO_SUBSCRIBERS_MESSAGE: &str =
    "This status page is archived and cannot accept new subscribers.";
pub const BLOCKED_PROJECT_NO_SUBSCRIBERS_MESSAGE: &str =
    "This project cannot accept new status page subscribers.";
pub const FREE_PLAN_SUBSCRIBER_LIMIT_MESSAGE: &str =
    "You have reached the maximum allowed subscriber limit for the free plan. Please upgrade your plan to add more subscribers.";
pub const UNPAID_SUBSCRIPTION_MESSAGE: &str =
    "Your subscription is unpaid. Please update your payment method and to add subscribers.";

// ============================================================================
// The language a subscriber is written to in (`SubscriberLanguage`, #15502)
// ============================================================================

/// The language a request's `Accept-Language` names, of those OneUptime writes in
/// (`getReaderLanguageFromAcceptLanguage`): the status page sends the language its reader reads
/// it in as the request's `Accept-Language`.
pub fn reader_language_of(headers: &HeaderMap) -> Option<&'static str> {
    headers
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|value| value.to_str().ok())
        .and_then(ou_i18n::from_accept_language)
}

/// A status page's default language, or English (`SubscriberLanguage.getStatusPageLanguage`).
pub fn status_page_language(default_language: Option<&str>) -> &'static str {
    default_language
        .and_then(ou_i18n::to_supported_language)
        .unwrap_or(DEFAULT_LANGUAGE)
}

/// The language a subscriber's messages are written in: its own, else its page's default
/// language, else English (`SubscriberLanguage.getLanguage`).
pub fn subscriber_language(own: Option<&str>, page_default: Option<&str>) -> &'static str {
    own.and_then(ou_i18n::to_supported_language)
        .unwrap_or_else(|| status_page_language(page_default))
}

/// What a sign-up or a change on the status page stores as the subscriber's language
/// (`SubscriberLanguage.getLanguageToStore`): the language the visitor reads the page in when it
/// is not the page's default; none when it is, so the subscriber follows the page, also when
/// the page's default changes.
pub fn language_to_store(reader_language: &str, page_default: Option<&str>) -> Option<String> {
    (reader_language != status_page_language(page_default)).then(|| reader_language.to_string())
}

/// The language a sign-up or a change on the status page stores (`getLanguageToStore`): the one
/// the request's `Accept-Language` names, as the page keeps it; else the one the body names, as
/// an API client sets it.
pub(super) fn language_of_request(
    headers: &HeaderMap,
    body: &Value,
    page_default: Option<&str>,
) -> Result<Option<Option<String>>, PlatformError> {
    if let Some(reader) = reader_language_of(headers) {
        return Ok(Some(language_to_store(reader, page_default)));
    }
    match body.get("language") {
        Some(language) => Ok(Some(normalize_subscriber_language(Some(language))?)),
        None => Ok(None),
    }
}

/// The event type a page's own template of `kind` is kept under
/// (`StatusPageSubscriberNotificationEventType`).
pub(super) fn template_event_type(kind: SubscriberNotificationKind) -> &'static str {
    match kind {
        SubscriberNotificationKind::Confirmation => "Subscriber Subscription Confirmation",
        SubscriberNotificationKind::Subscribed => "Subscriber Subscribed",
        SubscriberNotificationKind::ManageSubscriptionLink => "Subscriber Manage Subscription",
    }
}

/// The page's own template of `kind` on `channel`, where Node used one: an email's when the
/// page sends with its own SMTP config (`sendConfirmSubscriptionEmail`,
/// `sendYouHaveSubscribedEmail`, `sendManageSubscriptionLinks`), and for the manage link a
/// text's when it texts through its own Call & SMS config, Slack's and Microsoft Teams'. None
/// when the page has none, and when it cannot be read: the default is sent.
pub(super) async fn page_message_template(
    state: &PlatformDomainState,
    policy: &StatusPageSubscriberPolicy,
    kind: SubscriberNotificationKind,
    channel: &str,
) -> Option<SubscriberMessageTemplate> {
    let has = |id: &Option<String>| id.as_deref().is_some_and(|id| !id.trim().is_empty());
    let method = match (kind, channel) {
        (_, "email") if has(&policy.smtp_config_id) => "Email",
        (SubscriberNotificationKind::ManageSubscriptionLink, "sms")
            if has(&policy.call_sms_config_id) =>
        {
            "SMS"
        }
        (SubscriberNotificationKind::ManageSubscriptionLink, "slack") => "Slack",
        (SubscriberNotificationKind::ManageSubscriptionLink, "microsoft-teams") => {
            "Microsoft Teams"
        }
        _ => return None,
    };
    match state
        .store
        .get_subscriber_message_template(&policy.status_page_id, template_event_type(kind), method)
        .await
    {
        Ok(template) => template,
        Err(err) => {
            tracing::warn!(
                error = %err,
                status_page_id = %policy.status_page_id,
                "A status page's own subscriber message template could not be read; the default is sent"
            );
            None
        }
    }
}

/// The values a page's own template of a subscriber message is filled with
/// (`templateVariables`, `manageTemplateVariables`).
pub(super) fn template_values(message: &SubscriberNotificationMessage) -> Map<String, Value> {
    let mut values = Map::new();
    values.insert("statusPageName".to_string(), json!(message.page_title));
    values.insert("statusPageUrl".to_string(), json!(message.status_page_url));
    values.insert("unsubscribeUrl".to_string(), json!(message.unsubscribe_url));
    match message.kind {
        SubscriberNotificationKind::Confirmation => {
            values.insert("confirmationUrl".to_string(), json!(message.action_url));
        }
        SubscriberNotificationKind::ManageSubscriptionLink => {
            values.insert(
                "manageSubscriptionUrl".to_string(),
                json!(message.action_url),
            );
        }
        SubscriberNotificationKind::Subscribed => {}
    }
    values
}

/// A page's own template of a text, a Slack or a Microsoft Teams message, filled
/// (`compileTemplate`): its values as written.
pub(super) fn compiled_template_text(message: &SubscriberNotificationMessage) -> Option<String> {
    message
        .template
        .as_ref()
        .map(|template| compile_plain_template(&template.template_body, &template_values(message)))
}

/// The language a subscriber message is written in: the one it carries, else English.
pub(super) fn message_language(message: &SubscriberNotificationMessage) -> &'static str {
    subscriber_language(message.language.as_deref(), None)
}

/// OneUptime's own words for the manage link, in the message's language
/// (`SubscriberSmsText.manageSubscription`): the Slack, Microsoft Teams and webhook message,
/// and the text's (`defaultChatMessage`).
pub(super) fn manage_subscription_words(message: &SubscriberNotificationMessage) -> String {
    ServerTranslator::for_reader(Some(message_language(message))).translate_template(
        MANAGE_SUBSCRIPTION_SMS,
        &[
            ("statusPageName", message.page_title.as_str()),
            ("manageUrl", message.action_url.as_str()),
        ],
    )
}

/// A value OneUptime places after its own words for a reader of `language`
/// (`isolateValueForReader`): in a language read from the right, its first line isolated
/// (FSI ... PDI) unless it is a link, so "API (EU)" keeps its closing bracket at its end; as it
/// is in every other language.
pub(super) fn isolate_value_for_reader(language: &str, value: &str) -> String {
    if !is_rtl_language(language) {
        return value.to_string();
    }
    let end = value.find(['\r', '\n']).unwrap_or(value.len());
    let (first_line, rest) = value.split_at(end);
    if first_line.trim().is_empty() {
        return value.to_string();
    }
    let lower = first_line.to_ascii_lowercase();
    if lower.starts_with("http:") || lower.starts_with("https:") || lower.starts_with("mailto:") {
        return value.to_string();
    }
    format!("\u{2068}{first_line}\u{2069}{rest}")
}

/// The Slack and Microsoft Teams message a channel gets when it is subscribed, in the message's
/// language (`SubscriberMessageText.subscribedChatMessage`): what it will hear about, and the
/// links to the page and to unsubscribe. The page's name is escaped where it is placed.
pub(super) fn subscribed_chat_message(message: &SubscriberNotificationMessage) -> String {
    let language = message_language(message);
    let translator = ServerTranslator::for_reader(Some(language));
    let text = |words: &str| translator.translate_text(words);
    let heading = translator.translate_template(
        "New Subscription to {{statusPageName}}",
        &[("statusPageName", message.page_title.as_str())],
    );
    let subscribed = text("You have successfully subscribed to receive status updates!");
    let status_page = text("Status Page:");
    let page_name = isolate_value_for_reader(language, &message.page_title);
    let unsubscribe = text("Unsubscribe:");
    let stop = text("Stop these notifications");
    let you_will_receive = text("You will receive real-time notifications for:");
    let incidents = text("Incidents and outages");
    let maintenance = text("Maintenance events");
    let announcements = text("Service announcements");
    let status_updates = text("Status updates");
    let stay_informed = text("Stay informed about service availability!");
    FeedMarkdown::template(
        &[
            "## \u{1F4E2} ",
            "\n\n**",
            "**\n\n\u{1F517} **",
            "** [",
            "](",
            ")\n\u{1F515} **",
            "** [",
            "](",
            ")\n\n",
            "\n\u{2022} ",
            " \n\u{2022} ",
            "  \n\u{2022} ",
            "\n\u{2022} ",
            "\n\n",
            " \u{1F680}",
        ],
        &[
            MarkdownArg::Text(&heading),
            MarkdownArg::Text(&subscribed),
            MarkdownArg::Text(&status_page),
            MarkdownArg::Text(&page_name),
            MarkdownArg::Text(&message.status_page_url),
            MarkdownArg::Text(&unsubscribe),
            MarkdownArg::Text(&stop),
            MarkdownArg::Text(&message.unsubscribe_url),
            MarkdownArg::Text(&you_will_receive),
            MarkdownArg::Text(&incidents),
            MarkdownArg::Text(&maintenance),
            MarkdownArg::Text(&announcements),
            MarkdownArg::Text(&status_updates),
            MarkdownArg::Text(&stay_informed),
        ],
    )
    .into_string()
}

/// What a Slack or Microsoft Teams channel is sent (as Markdown) about its own subscription: the
/// welcome (`subscribedChatMessage`), or the manage link - the page's own template when it has
/// one, else OneUptime's words. Node sent a channel no confirmation: none.
pub(super) fn subscriber_chat_message(message: &SubscriberNotificationMessage) -> Option<String> {
    match message.kind {
        SubscriberNotificationKind::Subscribed => Some(subscribed_chat_message(message)),
        SubscriberNotificationKind::ManageSubscriptionLink => Some(
            compiled_template_text(message).unwrap_or_else(|| manage_subscription_words(message)),
        ),
        SubscriberNotificationKind::Confirmation => None,
    }
}

/// What a subscriber's webhook is posted about its own subscription
/// (`StatusPageWebhookPayload`): the welcome (`SubscriberSubscribed`), or the manage link
/// (`SubscriberManageSubscription`) with OneUptime's words for it in the message's language.
/// Node posted a webhook no confirmation: none.
pub(super) fn subscriber_webhook_payload(message: &SubscriberNotificationMessage) -> Option<Value> {
    let (event_type, data) = match message.kind {
        SubscriberNotificationKind::Subscribed => (
            "SubscriberSubscribed",
            json!({ "message": format!("You have been subscribed to {}.", message.page_title) }),
        ),
        SubscriberNotificationKind::ManageSubscriptionLink => (
            "SubscriberManageSubscription",
            json!({
                "manageSubscriptionUrl": message.action_url,
                "message": manage_subscription_words(message),
            }),
        ),
        SubscriberNotificationKind::Confirmation => return None,
    };
    Some(json!({
        "eventType": event_type,
        "statusPageId": message.status_page_id,
        "statusPageName": message.page_title,
        "statusPageUrl": message.status_page_url,
        "unsubscribeUrl": message.unsubscribe_url,
        "data": data,
    }))
}
