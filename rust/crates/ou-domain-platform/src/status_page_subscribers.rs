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

use crate::caller::RequestHeaders;
use crate::data_observability::js::js_trim;
use crate::state::{
    PlatformDomainState, StatusPageRecord, StatusPageSubscriberFull, StatusPageSubscriberPolicy,
    StatusPageSubscriberRecord, SubscriberMessageTemplate, SubscriberNotificationKind,
    SubscriberNotificationMessage, SubscriberNotifier, TeamUnsubscribeNotice,
};
use crate::status_pages_forms::{
    is_uuid, resolve_readable_status_page, signed_in_status_page_reader,
};
use crate::PlatformError;
use async_trait::async_trait;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use bytes::Bytes;
use chrono::{DateTime, Duration, Utc};
use http::Method;
use ou_cache::LocalCacheBackend;
use ou_config::{ConfigWarning, EnvSource};
use ou_crypto::timing_safe_equal;
use ou_db_pg::{
    AuditEvent, PgService, PgServiceConfig, RealtimeEvent, SqlxPgExecutor, WorkflowTriggerEvent,
};
use ou_http_kit::client::{send_pinned_request, RetryConfig};
use ou_http_kit::ssrf::{
    classify_ip, is_forbidden_hostname, is_private_hostname, AddressTier, SsrfPolicy,
};
use ou_i18n::dates::write_digits;
use ou_i18n::{is_rtl_language, ServerTranslator, DEFAULT_LANGUAGE};
use ou_markdown::{safe_html_escape, FeedMarkdown, MarkdownArg};
use ou_notifications::custom_channel::webhook_ssrf_policy_from_process_env;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_senders::{
    send_confirm_status_page_subscription, send_manage_status_page_subscription,
    send_subscribed_to_status_page, subscription_email_subject, StatusPageSubscriptionEmail,
    CONFIRM_SUBSCRIPTION_SUBJECT, MANAGE_SUBSCRIPTION_SUBJECT, SUBSCRIBED_SUBJECT,
};
use ou_notifications::email_service::{
    EmailSendOptions, MailService, OutgoingEmail, ProviderMailTransports,
};
use ou_notifications::email_settings::{
    read_server_email_environment, SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::{EmailEnvelope, EmailRenderSettings};
use ou_notifications::slack::{markdown_to_slack_mrkdwn, SlackClient};
use ou_notifications::smtp_egress::EgressPolicy;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::telephony_config::write_sms_message;
use ou_security::subscriber_messages::{mailbox_of, phone_line, webhook_address};
use ou_security::{
    count_client_request, sanitize_key_segment, seconds_until_window_end, window_index_for,
    ClientCounterSpec, CounterRefusal, FixedCounterSpec, RateLimitStore, RATE_LIMIT_TTL_MULTIPLIER,
};
use ou_workers::executors::status_page_subscribers::{
    compile_email_body_template, compile_plain_template,
};
use ou_workers::user_notifications::{ChannelDispatcher, NotificationAbout};
use regex_automata::meta::Regex;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use std::net::IpAddr;
use std::sync::{Arc, LazyLock};
use url::Url;
use uuid::Uuid;

/// 64-hex placeholder used to run constant-time comparisons even when no subscriber
/// exists or a presented token is malformed.
const PLACEHOLDER_HEX_64: &str = "0000000000000000000000000000000000000000000000000000000000000000";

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
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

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
    fn of(&self, kind: SubscriberMessageKind) -> (u64, u64) {
        match kind {
            SubscriberMessageKind::SignUp => self.sign_ups,
            SubscriberMessageKind::ManageLink => self.manage_links,
        }
    }
}

/// What a subscriber endpoint sends, as its counts know it (`PublicMessageKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubscriberMessageKind {
    /// A sign-up's confirmation (`status-page-sign-up`).
    SignUp,
    /// The links to manage a subscription (`status-page-manage-link`).
    ManageLink,
}

impl SubscriberMessageKind {
    /// Its name in Node's `pubmsg:rl:{kind}:...` keys and logs.
    fn as_str(self) -> &'static str {
        match self {
            Self::SignUp => "status-page-sign-up",
            Self::ManageLink => "status-page-manage-link",
        }
    }

    /// What a client refused by its own kind counter is told (`CLIENT_REFUSALS`).
    fn client_refusal(self) -> &'static str {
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
    fn client_text_message_refusal(self) -> &'static str {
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
    fn contact_refusal(self, channel: SubscriberRateLimitChannel) -> String {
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
    fn text_message_unavailable_refusal(self) -> &'static str {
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
enum SubscriberRateLimitChannel {
    Email,
    TextMessage,
    Slack,
    MicrosoftTeams,
    Webhook,
}

impl SubscriberRateLimitChannel {
    fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::TextMessage => "text-message",
            Self::Slack => "slack",
            Self::MicrosoftTeams => "microsoft-teams",
            Self::Webhook => "webhook",
        }
    }

    fn contact_name(self) -> &'static str {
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
struct SubscriberRateLimitContact {
    channel: SubscriberRateLimitChannel,
    canonical: String,
}

impl SubscriberRateLimitContact {
    fn for_email(email: &str) -> Result<Self, PlatformError> {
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

    fn for_phone(phone: &str) -> Self {
        Self {
            channel: SubscriberRateLimitChannel::TextMessage,
            canonical: phone_line(phone),
        }
    }

    fn for_webhook(channel: SubscriberRateLimitChannel, url: &str) -> Self {
        Self {
            channel,
            canonical: webhook_address(url),
        }
    }

    fn for_workspace(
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

    fn key_hash(&self) -> String {
        let digest =
            Sha256::digest(format!("{}:{}", self.channel.as_str(), self.canonical).as_bytes());
        hex::encode(digest)[..32].to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubscriberRateLimitScope {
    Client,
    ClientTextMessages,
    Contact,
}

ou_security::rate_limit_scope_names!(SubscriberRateLimitScope {
    Client => "client",
    ClientTextMessages => "client-text-messages",
    Contact => "contact",
});

struct SubscriberRateLimitPermit {
    contact_key: Option<(String, u64)>,
}

impl SubscriberRateLimitPermit {
    fn none() -> Self {
        Self { contact_key: None }
    }

    async fn give_back(self, store: &dyn RateLimitStore) {
        let Some((key, ttl)) = self.contact_key else {
            return;
        };
        if let Err(err) = store.decrement_by(&key, 1, ttl).await {
            tracing::warn!(%err, "PublicMessageRateLimit: could not give subscriber contact count back");
        }
    }
}

fn describe_subscriber_limit(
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
fn language_of_request(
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
fn template_event_type(kind: SubscriberNotificationKind) -> &'static str {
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
async fn page_message_template(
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
fn template_values(message: &SubscriberNotificationMessage) -> Map<String, Value> {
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
fn compiled_template_text(message: &SubscriberNotificationMessage) -> Option<String> {
    message
        .template
        .as_ref()
        .map(|template| compile_plain_template(&template.template_body, &template_values(message)))
}

/// The language a subscriber message is written in: the one it carries, else English.
fn message_language(message: &SubscriberNotificationMessage) -> &'static str {
    subscriber_language(message.language.as_deref(), None)
}

/// OneUptime's own words for the manage link, in the message's language
/// (`SubscriberSmsText.manageSubscription`): the Slack, Microsoft Teams and webhook message,
/// and the text's (`defaultChatMessage`).
fn manage_subscription_words(message: &SubscriberNotificationMessage) -> String {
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
fn isolate_value_for_reader(language: &str, value: &str) -> String {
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
fn subscribed_chat_message(message: &SubscriberNotificationMessage) -> String {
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
fn subscriber_chat_message(message: &SubscriberNotificationMessage) -> Option<String> {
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
fn subscriber_webhook_payload(message: &SubscriberNotificationMessage) -> Option<Value> {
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

// ============================================================================
// Production SubscriberNotifier backed by `ou_notifications::MailService`
// ============================================================================

/// Production [`SubscriberNotifier`] sending emails via [`MailService`], texts through the
/// page's own Call & SMS config or the server's settings ([`ChannelDispatcher::send_sms`]), and
/// Slack / Microsoft Teams / generic webhooks via SSRF-checked pinned HTTP requests. A message
/// is sent in a task of its own: the route that sends it answers without waiting for it to go
/// out, and what cannot be sent is logged, as Node's best-effort sends were.
#[derive(Debug, Clone)]
pub struct LiveSubscriberNotifier {
    mail_service: Option<Arc<MailService>>,
    /// What a phone subscriber's texts go out through, as Node's `SmsService.sendSms`: the
    /// project's SMS log, its balance charged on a billed install, and OneUptime Health >
    /// Delivery told on whose settings each went. None without a database.
    sms_dispatcher: Option<ChannelDispatcher>,
    /// What a Slack channel's messages are posted with (`SlackUtil`).
    slack: SlackClient,
    /// What a Microsoft Teams channel's messages are posted with (`MicrosoftTeamsUtil`).
    teams: MicrosoftTeamsClient,
}

/// The Slack client a subscriber's channel is posted to with: its incoming webhooks only.
fn subscriber_slack_client() -> SlackClient {
    SlackClient::new("https://slack.com/api", true)
}

/// The Microsoft Teams client a subscriber's channel is posted to with: its incoming
/// webhooks only.
fn subscriber_teams_client() -> MicrosoftTeamsClient {
    MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, true)
}

/// Node's `SubscriberSmsText.confirmSubscription`: the link that confirms the subscription
/// last, so a phone shows it whole.
const CONFIRM_SUBSCRIPTION_SMS: &str = "Confirm your subscription to {{statusPageName}} by text message within {{hours}} hours. Not you? Ignore this and you will not be subscribed. {{confirmationUrl}}";

/// Node's `SubscriberSmsText.subscribed`: the welcome, with the unsubscribe link.
const SUBSCRIBED_SMS: &str = "You have been subscribed to {{statusPageName}}. To unsubscribe, click on the link: {{unsubscribeUrl}}";

/// Node's `SubscriberSmsText.manageSubscription`: the link to manage the subscription.
const MANAGE_SUBSCRIPTION_SMS: &str = "You have selected to manage your subscription for the status page: {{statusPageName}}. You can manage your subscription here: {{manageUrl}}";

/// A phone subscriber's own text, as Node wrote it: the page's own template of the manage
/// link's text as written (`compileTemplate`), else OneUptime's words in the subscriber's
/// language (`writeInLanguage`) as OneUptime writes its own texts (`writeDefaultSubscriberSms`):
/// in GSM-7's characters but for its links, or - in another script - as written.
fn subscriber_sms_text(message: &SubscriberNotificationMessage) -> String {
    if let Some(text) = compiled_template_text(message) {
        return text;
    }
    let translator = ServerTranslator::for_reader(message.language.as_deref());
    let text = match message.kind {
        SubscriberNotificationKind::Confirmation => {
            let hours = write_digits(
                &CONFIRMATION_LINK_TTL_HOURS.to_string(),
                translator.language(),
            );
            translator.translate_template(
                CONFIRM_SUBSCRIPTION_SMS,
                &[
                    ("statusPageName", message.page_title.as_str()),
                    ("hours", hours.as_str()),
                    ("confirmationUrl", message.action_url.as_str()),
                ],
            )
        }
        SubscriberNotificationKind::Subscribed => translator.translate_template(
            SUBSCRIBED_SMS,
            &[
                ("statusPageName", message.page_title.as_str()),
                ("unsubscribeUrl", message.unsubscribe_url.as_str()),
            ],
        ),
        SubscriberNotificationKind::ManageSubscriptionLink => manage_subscription_words(message),
    };
    write_sms_message(&text)
}

/// Whom a subscriber's text is about, for its SMS log and its count: the page's project and
/// the page, and the page's own Call & SMS config, which it goes out through - else the
/// server's settings, never the project's default config.
fn subscriber_sms_about(message: &SubscriberNotificationMessage) -> NotificationAbout {
    let id = |raw: &str| Uuid::parse_str(raw.trim()).ok();
    NotificationAbout {
        project_id: id(&message.project_id),
        status_page_id: id(&message.status_page_id),
        project_call_sms_config_id: message.call_sms_config_id.as_deref().and_then(id),
        is_to_status_page_subscriber: true,
        ..NotificationAbout::default()
    }
}

impl LiveSubscriberNotifier {
    /// Builds a notifier backed by an existing [`MailService`] (used by tests and callers
    /// that construct their own mail transport).
    pub fn with_mail_service(mail_service: Arc<MailService>) -> Self {
        Self {
            mail_service: Some(mail_service),
            sms_dispatcher: None,
            slack: subscriber_slack_client(),
            teams: subscriber_teams_client(),
        }
    }

    /// Sends a phone subscriber's texts through `dispatcher`: the page's own Call & SMS config
    /// or the server's settings, as every text a status page sends.
    #[must_use]
    pub fn with_sms_dispatcher(mut self, dispatcher: ChannelDispatcher) -> Self {
        self.sms_dispatcher = Some(dispatcher);
        self
    }

    /// Returns the shared production `MailService` if configured.
    pub fn mail_service(&self) -> Option<Arc<MailService>> {
        self.mail_service.clone()
    }

    /// Builds a production notifier backed by `pool` and the server's email settings, whose
    /// texts go out through the page's own Call & SMS config or the server's settings - the
    /// environment's, else Admin Dashboard > Settings' - with the status callbacks addressed to
    /// `public_base_url` (`{HTTP_PROTOCOL}://{HOST}`).
    pub fn from_env(
        pool: Option<PgPool>,
        env: &EnvSource,
        is_billing_enabled: bool,
        host: &str,
        public_base_url: &str,
    ) -> Self {
        let Some(pool) = pool else {
            return Self {
                mail_service: None,
                sms_dispatcher: None,
                slack: subscriber_slack_client(),
                teams: subscriber_teams_client(),
            };
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let mut env_map = BTreeMap::new();
        for key in SERVER_EMAIL_ENVIRONMENT_VARIABLES {
            if let Some(val) = env.get(key) {
                env_map.insert((*key).to_string(), val.to_string());
            }
        }
        let reading = read_server_email_environment(&env_map);
        let render_settings = EmailRenderSettings {
            branding: None,
            is_billing_enabled,
            server_support_email: None,
            year: None,
        };
        let mail = Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(service)),
            Arc::new(ProviderMailTransports::new(
                Arc::new(LocalCacheBackend::new(1024)),
                EgressPolicy::new(true),
            )),
            reading,
            render_settings,
            format!("https://{host}/admin"),
        ));
        // The owners are told by email when the project's SMS is off or its balance too low.
        let sms_dispatcher = ChannelDispatcher::new(
            pool,
            Some(Arc::clone(&mail)),
            env,
            is_billing_enabled,
            public_base_url,
        );
        Self {
            mail_service: Some(mail),
            sms_dispatcher: Some(sms_dispatcher),
            slack: subscriber_slack_client(),
            teams: subscriber_teams_client(),
        }
    }

    /// One text to a phone subscriber about its own subscription (Node's `sendText`): through
    /// the page's own Call & SMS config, else the server's settings, written to the project's
    /// SMS log and charged to its balance on a billed install when the server's account sends
    /// it. A text that cannot be sent is in the SMS log, saying why, and never fails the
    /// subscription.
    async fn send_sms_message(&self, message: &SubscriberNotificationMessage) {
        let Some(dispatcher) = self.sms_dispatcher.as_ref() else {
            // No database to send it with: failed, as Node's `SmsService` failed with nothing
            // to send through.
            let mut dispatch = ou_delivery_ledger::DeliveryDispatch::start(
                ou_delivery_ledger::DeliveryChannel::Sms,
            )
            .for_project(Some(message.project_id.as_str()));
            dispatch.end_as_sent(false);
            return;
        };
        let text = subscriber_sms_text(message);
        let about = subscriber_sms_about(message);
        let outcome = dispatcher
            .send_sms(&message.destination, &text, &about)
            .await;
        if !outcome.sent {
            tracing::warn!(
                subscriber_id = %message.subscriber_id,
                status = %outcome.log_status,
                detail = %outcome.status_message,
                "A status page subscriber's text was not sent"
            );
        }
    }

    /// A Slack, Microsoft Teams or webhook subscriber's message about its own subscription, as
    /// Node posted it: Slack's to its incoming webhook in Slack's own Markdown
    /// (`SlackUtil.sendMessageToChannelViaIncomingWebhook`, `convertMarkdownToSlackRichText`),
    /// Microsoft Teams' as a card made from the Markdown
    /// (`MicrosoftTeamsUtil.sendMessageToChannelViaIncomingWebhook`), and a webhook's as its
    /// event (`StatusPageSubscriberWebhookUtil.sendWebhookNotification`), its URL held to the
    /// rule for the team's own URLs when the team added the subscriber. Never fails the caller.
    async fn send_webhook_message(&self, message: &SubscriberNotificationMessage) {
        let url = message.destination.trim();
        let outcome: Result<(), String> = match message.channel.as_str() {
            "slack" => {
                let Some(markdown) = subscriber_chat_message(message) else {
                    return;
                };
                self.slack
                    .send_incoming_webhook(url, &markdown_to_slack_mrkdwn(&markdown), None)
                    .await
                    .map_err(|err| err.to_string())
            }
            "microsoft-teams" => {
                let Some(markdown) = subscriber_chat_message(message) else {
                    return;
                };
                self.teams
                    .send_incoming_webhook(url, "", &markdown)
                    .await
                    .map_err(|err| err.to_string())
            }
            _ => {
                let Some(payload) = subscriber_webhook_payload(message) else {
                    return;
                };
                let policy = if message.is_added_by_team {
                    webhook_ssrf_policy_from_process_env()
                } else {
                    SsrfPolicy::default()
                };
                post_subscriber_webhook(&policy, url, &payload).await
            }
        };
        if let Err(err) = outcome {
            tracing::warn!(
                error = %err,
                channel = %message.channel,
                subscriber_id = %message.subscriber_id,
                "Status page subscriber webhook delivery failed"
            );
        }
    }
}

/// Posts `payload` to a subscriber's webhook at `raw_url`, checked against `policy` before it
/// is sent and sent to the addresses that check approved, following no redirect
/// (`SafeWebhookRequest`).
async fn post_subscriber_webhook(
    policy: &SsrfPolicy,
    raw_url: &str,
    payload: &Value,
) -> Result<(), String> {
    let parsed = Url::parse(raw_url).map_err(|err| err.to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Webhook URL must use http or https.".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "Webhook URL has no host.".to_string())?;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    policy
        .validate_hostname(bare)
        .map_err(|err| err.to_string())?;
    let port = parsed.port_or_known_default().unwrap_or(443);
    let resolved: Vec<IpAddr> = if let Ok(ip) = bare.parse::<IpAddr>() {
        vec![ip]
    } else {
        tokio::net::lookup_host((bare, port))
            .await
            .map_err(|err| err.to_string())?
            .map(|addr| addr.ip())
            .collect()
    };
    policy
        .validate_url_and_ips(raw_url, &resolved)
        .map_err(|err| err.to_string())?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let retry = RetryConfig {
        max_attempts: 1,
        request_timeout: std::time::Duration::from_secs(10),
        ..RetryConfig::default()
    };
    send_pinned_request(
        policy,
        &retry,
        Method::POST,
        raw_url,
        resolved,
        headers,
        Some(Bytes::from(payload.to_string())),
    )
    .await
    .map(|_| ())
    .map_err(|err| err.to_string())
}

/// The default subject of a subscriber's own email of `kind` (`SubscriberEmailText`).
fn default_email_subject(kind: SubscriberNotificationKind) -> &'static str {
    match kind {
        SubscriberNotificationKind::Confirmation => CONFIRM_SUBSCRIPTION_SUBJECT,
        SubscriberNotificationKind::Subscribed => SUBSCRIBED_SUBJECT,
        SubscriberNotificationKind::ManageSubscriptionLink => MANAGE_SUBSCRIPTION_SUBJECT,
    }
}

/// A subscriber's own email written with the page's own template (`BlankTemplate`): its body
/// filled with the message's values, escaped into its HTML (`compileEmailBodyTemplate`), and
/// its subject - the template's own, filled, else the default in the message's language.
fn page_template_email(
    message: &SubscriberNotificationMessage,
    template: &SubscriberMessageTemplate,
) -> OutgoingEmail {
    let values = template_values(message);
    let body = compile_email_body_template(&template.template_body, &values, &HashSet::new());
    let subject = template
        .email_subject
        .as_deref()
        .map(|subject| compile_plain_template(subject, &values))
        .unwrap_or_else(|| {
            subscription_email_subject(
                default_email_subject(message.kind),
                &message.page_title,
                Some(message_language(message)),
            )
        });
    let mut vars = Map::new();
    vars.insert("body".to_string(), json!(body));
    OutgoingEmail {
        to_email: message.destination.clone(),
        envelope: EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some("BlankTemplate.hbs".to_string()),
            vars,
            body: None,
            language: None,
        },
        ..OutgoingEmail::default()
    }
}

#[async_trait]
impl SubscriberNotifier for LiveSubscriberNotifier {
    /// Hands `message` to a task of its own, which sends it: the route answers without waiting
    /// for the email, the text or the post to go out, as Node's routes answered
    /// (`MailService.sendMail(...).catch`, the posts' `.then(...).catch`, the manage links sent
    /// in the background).
    async fn send_subscriber_message(&self, message: SubscriberNotificationMessage) {
        let notifier = self.clone();
        tokio::spawn(async move {
            notifier.deliver(message).await;
        });
    }

    /// Hands the notice to a task of its own, as Node's `notifyTeamOfUnsubscribe` sent its
    /// emails without waiting for them (`MailService.sendMail(...).catch`): the unsubscribe is
    /// answered without waiting for the team's email to go out.
    async fn send_team_unsubscribe_notice(&self, notice: TeamUnsubscribeNotice) {
        let notifier = self.clone();
        tokio::spawn(async move {
            notifier.send_team_notice(notice).await;
        });
    }
}

impl LiveSubscriberNotifier {
    /// Sends one subscriber's message on its channel, waiting for it to go out; what cannot be
    /// sent is logged.
    async fn deliver(&self, message: SubscriberNotificationMessage) {
        match message.channel.as_str() {
            "sms" => {
                self.send_sms_message(&message).await;
                return;
            }
            "slack" | "microsoft-teams" | "webhook" => {
                self.send_webhook_message(&message).await;
                return;
            }
            "email" => {}
            _ => return,
        }
        let Some(ref mail) = self.mail_service else {
            return;
        };
        let email_server = match message.smtp_config_id.as_deref() {
            Some(smtp_id) if !smtp_id.trim().is_empty() => {
                match mail.project_smtp_config_server(smtp_id).await {
                    Ok(server) => server,
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            smtp_config_id = %smtp_id,
                            "Status page custom SMTP configuration could not be loaded; falling back to server email"
                        );
                        None
                    }
                }
            }
            _ => None,
        };
        let options = EmailSendOptions {
            project_id: Some(message.project_id.clone()),
            email_server,
            about: EmailAbout {
                status_page_id: Some(message.status_page_id.clone()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };
        if let Some(template) = message.template.as_ref() {
            if let Err(err) = mail
                .send(&page_template_email(&message, template), &options)
                .await
            {
                tracing::warn!(
                    error = %err,
                    subscriber_id = %message.subscriber_id,
                    "Status page subscriber email could not be delivered"
                );
            }
            return;
        }
        let params = StatusPageSubscriptionEmail {
            to_email: &message.destination,
            status_page_name: &message.page_title,
            status_page_url: &message.status_page_url,
            action_url: &message.action_url,
            logo_url: message.logo_url.as_deref(),
            footer_text: message.footer_text.as_deref(),
            unsubscribe_url: (!message.unsubscribe_url.trim().is_empty())
                .then_some(message.unsubscribe_url.as_str()),
            language: Some(message_language(&message)),
            is_public_status_page: message.is_public_status_page,
        };
        let send_result = match message.kind {
            SubscriberNotificationKind::Confirmation => {
                send_confirm_status_page_subscription(mail, &params, &options).await
            }
            SubscriberNotificationKind::Subscribed => {
                send_subscribed_to_status_page(mail, &params, &options).await
            }
            SubscriberNotificationKind::ManageSubscriptionLink => {
                send_manage_status_page_subscription(mail, &params, &options).await
            }
        };
        if let Err(err) = send_result {
            tracing::warn!(
                error = %err,
                subscriber_id = %message.subscriber_id,
                "Status page subscriber email could not be delivered"
            );
        }
    }

    /// Tells the page's owners and the subscriber's creator that a subscriber the team added
    /// unsubscribed itself: Node's `SimpleMessage` email, built by
    /// `StatusPageSubscriberUnsubscribeNotice.build`, to each with their user id.
    async fn send_team_notice(&self, notice: TeamUnsubscribeNotice) {
        let Some(ref mail) = self.mail_service else {
            return;
        };
        let (subject, message) = team_unsubscribe_notice_email(&notice);
        for recipient in &notice.recipients {
            let mut vars = Map::new();
            vars.insert("subject".to_string(), json!(subject));
            vars.insert("message".to_string(), json!(message));
            let email = OutgoingEmail {
                to_email: recipient.email.clone(),
                envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("SimpleMessage.hbs".to_string()),
                    vars,
                    body: None,
                    language: None,
                },
                project_log_subject: None,
                cc_emails: Vec::new(),
                reply_to_email: None,
                attachments: Vec::new(),
            };
            let options = EmailSendOptions {
                project_id: Some(notice.project_id.clone()),
                about: EmailAbout {
                    user_id: Some(recipient.user_id.clone()),
                    ..EmailAbout::default()
                },
                ..EmailSendOptions::default()
            };
            if let Err(err) = mail.send(&email, &options).await {
                tracing::error!(
                    error = %err,
                    project_id = %notice.project_id,
                    status_page_id = %notice.status_page_id,
                    "The team's email about a subscriber unsubscribing could not be sent"
                );
            }
        }
    }
}

// ============================================================================
// Pure Validation & Token Helpers
// ============================================================================

/// Returns `true` iff `value` matches `/^[0-9a-f]{64}$/`.
pub fn is_valid_hex_64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Constant-time token matcher matching Node's `StatusPageSubscriberUnsubscribeToken.matches`:
/// lowercases `presented`, accepts ONLY `/^[0-9a-f]{64}$/`, and always performs a
/// constant-time comparison against either the stored token or a 64-zero placeholder.
pub fn unsubscribe_token_matches(stored: Option<&str>, presented: &str) -> bool {
    let presented_norm = presented.trim().to_ascii_lowercase();
    let presented_valid = is_valid_hex_64(&presented_norm);
    let stored_norm = stored.map(|s| s.trim().to_ascii_lowercase());
    let stored_valid = stored_norm.as_deref().is_some_and(is_valid_hex_64);

    let lhs = if presented_valid {
        presented_norm.as_str()
    } else {
        PLACEHOLDER_HEX_64
    };
    let rhs = if stored_valid {
        stored_norm.as_deref().unwrap_or(PLACEHOLDER_HEX_64)
    } else {
        PLACEHOLDER_HEX_64
    };
    let equal = timing_safe_equal(lhs, rhs);
    presented_valid && stored_valid && equal
}

/// Normalizes a subscriber language (`"de-AT"` -> `Some("de")`, `"zh-Hant"` ->
/// `Some("zh-TW")`, `"zh"` -> `Some("zh-CN")`, `"nb"` -> `Some("no")`,
/// empty/null -> `None`), rejecting languages outside Node's exact 18
/// `READER_LANGUAGE_CODES` (`en`, `de`, `fr`, `es`, `it`, `pt`, `nl`, `da`,
/// `no`, `sv`, `ru`, `ja`, `ko`, `zh-CN`, `zh-TW`, `hi`, `fa`, `ar`).
pub fn normalize_subscriber_language(
    value: Option<&Value>,
) -> Result<Option<String>, PlatformError> {
    let Some(val) = value else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(raw) = val.as_str() else {
        return Err(PlatformError::BadData(
            UNSUPPORTED_SUBSCRIBER_LANGUAGE_MESSAGE.to_string(),
        ));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let normalized = trimmed.replace('_', "-").to_ascii_lowercase();
    if normalized == "zh-tw"
        || normalized == "zh-hk"
        || normalized == "zh-mo"
        || normalized.starts_with("zh-hant")
    {
        return Ok(Some("zh-TW".to_string()));
    }
    if normalized == "zh" || normalized.starts_with("zh-") {
        return Ok(Some("zh-CN".to_string()));
    }
    let primary = normalized.split('-').next().unwrap_or_default();
    let canonical = match primary {
        "nb" | "nn" | "no" => "no",
        other => other,
    };
    if SUPPORTED_LANGUAGES.contains(&canonical) {
        Ok(Some(canonical.to_string()))
    } else {
        Err(PlatformError::BadData(
            UNSUPPORTED_SUBSCRIBER_LANGUAGE_MESSAGE.to_string(),
        ))
    }
}

fn is_valid_email(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 254 || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

fn is_valid_phone(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.len() < 7 || trimmed.len() > 30 {
        return false;
    }
    let digits: usize = trimmed.chars().filter(|c| c.is_ascii_digit()).count();
    digits >= 7
        && trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | ' ' | '(' | ')'))
}

fn is_valid_slack_webhook(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Ok(url) = Url::parse(trimmed) else {
        return false;
    };
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("hooks.slack.com"))
        && url.path().starts_with("/services/")
        && url.path().len() > "/services/".len()
}

fn is_valid_teams_webhook(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Ok(url) = Url::parse(trimmed) else {
        return false;
    };
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    host.ends_with(".webhook.office.com")
        || host.ends_with(".logic.azure.com")
        || host.ends_with(".environment.api.powerplatform.com")
        || host.ends_with(".office365.com")
}

async fn validate_public_subscriber_webhook(raw: &str) -> Result<(), PlatformError> {
    let trimmed = raw.trim();
    let parsed = Url::parse(trimmed)
        .map_err(|_| PlatformError::BadData("Invalid subscriber webhook URL.".to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(PlatformError::BadData(
            "Invalid subscriber webhook URL.".to_string(),
        ));
    }
    let Some(host) = parsed.host_str() else {
        return Err(PlatformError::BadData(
            "Invalid subscriber webhook URL.".to_string(),
        ));
    };
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if is_forbidden_hostname(host_unbracketed) || is_private_hostname(host_unbracketed) {
        return Err(PlatformError::BadData(
            "Webhook URL is not allowed.".to_string(),
        ));
    }
    // Visitor-chosen webhooks MUST target public addresses only (SSRF guard, #6589).
    if let Ok(ip) = host_unbracketed.parse::<IpAddr>() {
        if classify_ip(ip) != AddressTier::Public {
            return Err(PlatformError::BadData(
                "Webhook URL is not allowed.".to_string(),
            ));
        }
        return Ok(());
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    let resolved: Vec<IpAddr> = tokio::net::lookup_host((host_unbracketed, port))
        .await
        .map_err(|_| PlatformError::BadData("Webhook URL could not be resolved.".to_string()))?
        .map(|addr| addr.ip())
        .collect();
    if resolved.is_empty() {
        return Err(PlatformError::BadData(
            "Webhook URL could not be resolved.".to_string(),
        ));
    }
    SsrfPolicy::default()
        .validate_url_and_ips(trimmed, &resolved)
        .map_err(|_| PlatformError::BadData("Webhook URL is not allowed.".to_string()))?;
    Ok(())
}

/// Whether an existing subscription still holds its contact against a new subscribe
/// (`StatusPageSubscriberService.holdsItsContact`): active & confirmed, OR active &
/// unconfirmed while its 24h confirmation link is still valid.
pub fn holds_its_contact(sub: &StatusPageSubscriberFull, now: DateTime<Utc>) -> bool {
    if sub.record.is_unsubscribed {
        return false;
    }
    if sub.record.is_confirmed {
        return true;
    }
    match sub.created_at {
        Some(created_at) => created_at + Duration::hours(CONFIRMATION_LINK_TTL_HOURS) > now,
        None => true,
    }
}

#[derive(Debug, Clone)]
enum SubscriberContact {
    Email(String),
    Phone(String),
    Slack {
        url: String,
        workspace: Option<String>,
    },
    Teams {
        url: String,
        workspace: Option<String>,
    },
    Webhook(String),
}

impl SubscriberContact {
    fn channel(&self) -> &'static str {
        match self {
            Self::Email(_) => "email",
            Self::Phone(_) => "sms",
            Self::Slack { .. } => "slack",
            Self::Teams { .. } => "microsoft-teams",
            Self::Webhook(_) => "webhook",
        }
    }

    /// Whether `existing` is subscribed with this contact, however either is written.
    fn matches_existing(&self, existing: &StatusPageSubscriberFull) -> bool {
        let is_same_url = |stored: Option<&str>, url: &str| {
            stored.is_some_and(|stored| webhook_address(stored) == webhook_address(url))
        };
        match self {
            Self::Email(e) => existing
                .record
                .subscriber_email
                .as_deref()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case(e)),
            Self::Phone(p) => is_same_phone(existing.subscriber_phone.as_deref(), p),
            Self::Slack { url, .. } => {
                is_same_url(existing.slack_incoming_webhook_url.as_deref(), url)
            }
            Self::Teams { url, .. } => is_same_url(
                existing.microsoft_teams_incoming_webhook_url.as_deref(),
                url,
            ),
            Self::Webhook(w) => is_same_url(existing.subscriber_webhook.as_deref(), w),
        }
    }
}

/// Whether `stored` is the phone `number` is, however either is written
/// (`SubscriberContactKey.isSamePhone`).
fn is_same_phone(stored: Option<&str>, number: &str) -> bool {
    let line = phone_line(number);
    !line.is_empty() && stored.is_some_and(|stored| phone_line(stored) == line)
}

/// Which subscription an unsubscribe link cancels, as its page and the team's notice say it
/// (Node's `StatusPageSubscriberUnsubscribe.describeContact`): its channel, as Node's
/// `StatusPageSubscriberUnsubscribeChannel` names it and the status page's unsubscribe page reads
/// it (`Email`, `SMS`, `Slack`, `MicrosoftTeams`, `Webhook`), and its contact on it - the email
/// address; the phone number, masked when `mask_phone`; the Slack or Microsoft Teams
/// workspace's name, empty without one; a webhook's host, never its URL, whose path can hold the
/// webhook's secret.
fn describe_subscriber_contact(
    sub: &StatusPageSubscriberFull,
    mask_phone: bool,
) -> Option<(&'static str, String)> {
    let text = |value: Option<&str>| js_trim(value.unwrap_or_default()).to_string();
    let email = text(sub.record.subscriber_email.as_deref());
    if !email.is_empty() {
        return Some(("Email", email));
    }
    let phone = text(sub.subscriber_phone.as_deref());
    if !phone.is_empty() {
        let contact = if mask_phone {
            masked_phone(&phone)
        } else {
            phone
        };
        return Some(("SMS", contact));
    }
    let slack_workspace = text(sub.slack_workspace_name.as_deref());
    if !text(sub.slack_incoming_webhook_url.as_deref()).is_empty() || !slack_workspace.is_empty() {
        return Some(("Slack", slack_workspace));
    }
    let teams_workspace = text(sub.microsoft_teams_workspace_name.as_deref());
    if !text(sub.microsoft_teams_incoming_webhook_url.as_deref()).is_empty()
        || !teams_workspace.is_empty()
    {
        return Some(("MicrosoftTeams", teams_workspace));
    }
    let webhook = text(sub.subscriber_webhook.as_deref());
    if !webhook.is_empty() {
        return Some(("Webhook", url_host(&webhook)));
    }
    None
}

/// `phone` with every digit but the last four replaced by `•`, its `+` and spacing kept, so it
/// is recognisable only to its owner (Node's `StatusPageSubscriberUnsubscribe.maskPhone`).
fn masked_phone(phone: &str) -> String {
    let digits = phone.chars().filter(char::is_ascii_digit).count();
    let mut seen = 0;
    phone
        .chars()
        .map(|c| {
            if !c.is_ascii_digit() {
                return c;
            }
            seen += 1;
            if seen + 4 > digits {
                c
            } else {
                '\u{2022}'
            }
        })
        .collect()
}

/// A URL's host, lowercased, as Node's `StatusPageSubscriberUnsubscribe.hostOf` reads it: no
/// scheme, credentials, port or path; empty for what is not a URL.
static URL_HOST: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z][a-zA-Z0-9+.-]*://(?:[^@/?#]*@)?([^/?#:]+)").ok());

fn url_host(url: &str) -> String {
    let Some(regex) = URL_HOST.as_ref() else {
        return String::new();
    };
    let mut captures = regex.create_captures();
    regex.captures(url, &mut captures);
    captures
        .get_group(1)
        .and_then(|span| url.get(span.range()))
        .map(str::to_lowercase)
        .unwrap_or_default()
}

fn destination_of_subscriber(sub: &StatusPageSubscriberFull) -> Option<(&'static str, String)> {
    if let Some(e) = sub
        .record
        .subscriber_email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(("email", e.to_string()));
    }
    if let Some(p) = sub
        .subscriber_phone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(("sms", p.to_string()));
    }
    if let Some(s) = sub
        .slack_incoming_webhook_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(("slack", s.to_string()));
    }
    if let Some(t) = sub
        .microsoft_teams_incoming_webhook_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(("microsoft-teams", t.to_string()));
    }
    if let Some(w) = sub
        .subscriber_webhook
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(("webhook", w.to_string()));
    }
    None
}

fn build_unsubscribe_url(base_url: &str, subscriber_id: &str, token: &str) -> String {
    format!(
        "{}/unsubscribe/{}-{}",
        base_url.trim_end_matches('/'),
        subscriber_id,
        token
    )
}

fn build_manage_url(base_url: &str, subscriber_id: &str, token: &str) -> String {
    format!(
        "{}/update-subscription/{}-{}",
        base_url.trim_end_matches('/'),
        subscriber_id,
        token
    )
}

fn build_confirm_url(base_url: &str, subscriber_id: &str, code: &str) -> String {
    format!(
        "{}/confirm-subscription/{}?verification-token={}",
        base_url.trim_end_matches('/'),
        subscriber_id,
        code
    )
}

fn no_store_json(status: StatusCode, payload: &Value) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    (status, headers, payload.to_string()).into_response()
}

struct SubscriberHookEvent<'a> {
    operation: &'a str,
    workflow_trigger: &'a str,
    realtime_event_type: &'a str,
    subscriber_id: &'a str,
    project_id: &'a str,
    status_page_id: &'a str,
    fields: Map<String, Value>,
}

/// Emits audit, workflow trigger, and realtime events for a subscriber write.
async fn emit_subscriber_hooks(state: &PlatformDomainState, event: SubscriberHookEvent<'_>) {
    if let Some(ref audit) = state.audit_emitter {
        audit
            .emit_audit(AuditEvent {
                table_name: "StatusPageSubscriber".to_string(),
                operation: event.operation.to_string(),
                record_id: event.subscriber_id.to_string(),
                tenant_id: Some(event.project_id.to_string()),
                user_id: None,
                actor_type: "System".to_string(),
                actor_id: None,
                api_key_name: None,
                mcp_client_name: None,
                workflow_name: None,
            })
            .await;
    }
    if let Some(ref wf) = state.workflow_emitter {
        let mut data = event.fields;
        data.insert("_id".to_string(), json!(event.subscriber_id));
        data.insert("statusPageId".to_string(), json!(event.status_page_id));
        wf.emit_workflow(WorkflowTriggerEvent {
            table_name: "StatusPageSubscriber".to_string(),
            trigger: event.workflow_trigger.to_string(),
            record_id: event.subscriber_id.to_string(),
            tenant_id: Some(event.project_id.to_string()),
            data,
            is_part_of_create: false,
            heard_only_where_watched: false,
            updated_custom_fields: None,
        })
        .await;
    }
    if let Some(ref rt) = state.realtime_emitter {
        rt.emit_realtime(RealtimeEvent {
            table_name: "StatusPageSubscriber".to_string(),
            event_type: event.realtime_event_type.to_string(),
            record_id: event.subscriber_id.to_string(),
            tenant_id: Some(event.project_id.to_string()),
        })
        .await;
    }
}

/// Unwraps OneUptime's `{ "data": { ... } }` request envelope used by
/// `StatusPageAPI` clients, falling back to the top-level object for flat callers.
pub(crate) fn unwrap_data_envelope(body: &Value) -> &Value {
    body.get("data").filter(|v| v.is_object()).unwrap_or(body)
}

/// Reads an optional non-empty string field, unwrapping OneUptime typed JSON
/// objects such as `{ "_type": "Email", "value": "user@example.com" }`.
fn read_opt_str(body: &Value, key: &str) -> Option<String> {
    let raw = body.get(key)?;
    let s = raw.as_str().or_else(|| {
        raw.as_object()
            .and_then(|obj| obj.get("value"))
            .and_then(Value::as_str)
    })?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Resolves an absolute status page base URL (`https://{customDomain}` or
/// `{http_protocol}://{host}/status-page/{statusPageId}`).
fn resolve_status_page_base_url(
    state: &PlatformDomainState,
    policy: &StatusPageSubscriberPolicy,
    status_page_id: &str,
) -> String {
    let raw = policy.status_page_url.trim().trim_end_matches('/');
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return raw.to_string();
    }
    let scheme = state
        .config
        .http_protocol
        .trim()
        .trim_end_matches("://")
        .trim_end_matches(':');
    let scheme = if scheme.is_empty() { "https" } else { scheme };
    let host = state.config.host.trim().trim_end_matches('/');
    let host = if host.is_empty() {
        "oneuptime.com"
    } else {
        host
    };
    if raw.starts_with('/') {
        format!("{scheme}://{host}{raw}")
    } else {
        format!("{scheme}://{host}/status-page/{status_page_id}")
    }
}

/// Resolves an absolute logo URL for status page subscriber emails.
fn resolve_status_page_logo_url(
    state: &PlatformDomainState,
    policy: &StatusPageSubscriberPolicy,
) -> Option<String> {
    let raw = policy.logo_url.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return Some(raw.to_string());
    }
    let scheme = state
        .config
        .http_protocol
        .trim()
        .trim_end_matches("://")
        .trim_end_matches(':');
    let scheme = if scheme.is_empty() { "https" } else { scheme };
    let host = state.config.host.trim().trim_end_matches('/');
    let host = if host.is_empty() {
        "oneuptime.com"
    } else {
        host
    };
    if raw.starts_with('/') {
        Some(format!("{scheme}://{host}{raw}"))
    } else {
        Some(format!("{scheme}://{host}/{raw}"))
    }
}

/// Enforces Node's `PublicMessageRateLimit` per-IP (including IPv6 `/64` and the
/// shared per-IP text-message budget) and per-contact limits on subscriber endpoints
/// using `ou_security::count_client_request` under Node's `pubmsg:rl:` keys.
///
/// Refusals and store unavailability are counted automatically in
/// `oneuptime.rate_limit.rejected.count` and `.unavailable.count` by
/// `count_client_request`. Text-message requests fail closed with HTTP 503 when
/// the rate-limit store is unreachable; other channels fail open.
async fn enforce_subscriber_rate_limit(
    state: &PlatformDomainState,
    kind: SubscriberMessageKind,
    client_ip: Option<&str>,
    contact: &SubscriberRateLimitContact,
) -> Result<SubscriberRateLimitPermit, PlatformError> {
    let limits = state.config.subscriber_message_limits;
    let (per_client, per_contact) = limits.of(kind);
    let kind_str = kind.as_str();
    let client = client_ip
        .map(|ip| sanitize_key_segment(ip, false))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let now_ms = state.rate_limit_store.now_ms();
    let client_window_index = window_index_for(now_ms, limits.client_window_secs);
    let client_ttl = limits
        .client_window_secs
        .saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
    let sends_text_message = contact.channel == SubscriberRateLimitChannel::TextMessage;

    // Text-message per-IP counter first, matching Node (`PublicMessageRateLimit.consume`):
    // when both counters are over, the tighter, more specific one is what the caller is told.
    let mut client_counters = Vec::with_capacity(2);
    if sends_text_message {
        client_counters.push(ClientCounterSpec {
            scope: SubscriberRateLimitScope::ClientTextMessages,
            limit: limits.text_messages_per_ip,
            ipv6_network_limit: None,
            key_prefix: "pubmsg:rl:text:c:".to_string(),
            window_index: client_window_index,
        });
    }
    client_counters.push(ClientCounterSpec {
        scope: SubscriberRateLimitScope::Client,
        limit: per_client,
        ipv6_network_limit: None,
        key_prefix: format!("pubmsg:rl:{kind_str}:c:"),
        window_index: client_window_index,
    });

    match count_client_request(
        &*state.rate_limit_store,
        &client,
        client_ttl,
        &[],
        &client_counters,
    )
    .await
    {
        Ok(Some(refusal)) => {
            if refusal.is_first_refusal_in_window {
                let limit = describe_subscriber_limit(&refusal, None);
                tracing::warn!(
                    "PublicMessageRateLimit: refused {kind_str} from {client} ({limit})"
                );
            }
            let message = match refusal.scope {
                SubscriberRateLimitScope::ClientTextMessages => kind.client_text_message_refusal(),
                SubscriberRateLimitScope::Client | SubscriberRateLimitScope::Contact => {
                    kind.client_refusal()
                }
            };
            return Err(PlatformError::TooManyRequests {
                message: message.to_string(),
                retry_after_secs: seconds_until_window_end(now_ms, limits.client_window_secs),
            });
        }
        Ok(None) => {}
        Err(error) => {
            if sends_text_message {
                tracing::error!(
                    %error,
                    "PublicMessageRateLimit: rate limit counter unavailable, refusing {kind_str} by text message"
                );
                return Err(PlatformError::ServiceUnavailable {
                    message: kind.text_message_unavailable_refusal().to_string(),
                    retry_after_secs: None,
                });
            }
            tracing::warn!(
                %error,
                "PublicMessageRateLimit: rate limit counter unavailable, sending {kind_str} uncounted"
            );
            return Ok(SubscriberRateLimitPermit::none());
        }
    }

    let contact_window_index = window_index_for(now_ms, limits.contact_window_secs);
    let contact_ttl = limits
        .contact_window_secs
        .saturating_mul(RATE_LIMIT_TTL_MULTIPLIER);
    let contact_key = format!(
        "pubmsg:rl:{kind_str}:k:{}:{contact_window_index}",
        contact.key_hash()
    );
    let contact_spec = FixedCounterSpec {
        scope: SubscriberRateLimitScope::Contact,
        key: contact_key.clone(),
        limit: per_contact,
    };

    match count_client_request(
        &*state.rate_limit_store,
        &client,
        contact_ttl,
        std::slice::from_ref(&contact_spec),
        &[],
    )
    .await
    {
        Ok(Some(refusal)) => {
            if refusal.is_first_refusal_in_window {
                let limit = describe_subscriber_limit(&refusal, Some(contact.channel));
                tracing::warn!(
                    "PublicMessageRateLimit: refused {kind_str} from {client} ({limit})"
                );
            }
            Err(PlatformError::TooManyRequests {
                message: kind.contact_refusal(contact.channel),
                retry_after_secs: seconds_until_window_end(now_ms, limits.contact_window_secs),
            })
        }
        Ok(None) => Ok(SubscriberRateLimitPermit {
            contact_key: Some((contact_key, contact_ttl)),
        }),
        Err(error) => {
            if sends_text_message {
                tracing::error!(
                    %error,
                    "PublicMessageRateLimit: rate limit counter unavailable, refusing {kind_str} by text message"
                );
                return Err(PlatformError::ServiceUnavailable {
                    message: kind.text_message_unavailable_refusal().to_string(),
                    retry_after_secs: None,
                });
            }
            tracing::warn!(
                %error,
                "PublicMessageRateLimit: rate limit counter unavailable, sending {kind_str} uncounted"
            );
            Ok(SubscriberRateLimitPermit::none())
        }
    }
}

fn read_resource_ids(body: &Value, key: &str) -> Vec<String> {
    body.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.as_str().map(ToString::to_string).or_else(|| {
                        item.get("_id")
                            .or_else(|| item.get("value"))
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                    })
                })
                .filter(|s| !s.trim().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn is_email_at_allowed_domain(email: &str, allowed_domains: &[String]) -> bool {
    let Some((_, domain)) = email.trim().rsplit_once('@') else {
        return false;
    };
    let lower_domain = domain.to_ascii_lowercase();
    allowed_domains
        .iter()
        .any(|allowed| lower_domain == allowed.to_ascii_lowercase())
}

// ============================================================================
// HTTP Handlers
// ============================================================================

/// A sign-up on a page that takes only its private users (`assertSignUpIsSignedInReader`): by
/// email, and with the address the reader is signed in to the page with, which comes from
/// their private user and not from anything the request says. Nobody else learns who the
/// page's private users are.
async fn assert_sign_up_is_the_readers(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    status_page_id: &str,
    contact: &SubscriberContact,
) -> Result<(), PlatformError> {
    let refused = |message: &str| Err(PlatformError::BadData(message.to_string()));
    let SubscriberContact::Email(address) = contact else {
        return refused(EMAIL_ONLY_PRIVATE_USERS_MESSAGE);
    };
    match signed_in_status_page_reader(state, headers, status_page_id).await? {
        Some(reader) if reader.trim().is_empty() => refused(NOT_SIGNED_IN_READER_MESSAGE),
        Some(reader) if reader.trim().to_lowercase() == address.trim().to_lowercase() => Ok(()),
        Some(_) => refused(NOT_OWN_EMAIL_MESSAGE),
        None => refused(NOT_SIGNED_IN_READER_MESSAGE),
    }
}

/// `POST /status-page/subscribe/{statusPageId}`: full `StatusPageSubscriberService`
/// `onBeforeCreate` + `onCreateSuccess` parity.
pub(crate) async fn subscribe(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
    Json(raw_body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let body = unwrap_data_envelope(&raw_body);
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    let policy = state
        .store
        .get_status_page_subscriber_policy(&page.id)
        .await?
        .unwrap_or_else(|| StatusPageSubscriberPolicy {
            status_page_id: page.id.clone(),
            project_id: page.project_id.clone(),
            page_title: page
                .page_title
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| page.name.clone()),
            status_page_url: String::new(),
            is_archived: page.is_archived,
            is_project_blocked: page.is_project_blocked,
            is_public_status_page: page.is_public,
            ..StatusPageSubscriberPolicy::default()
        });

    if policy.is_project_blocked {
        return Err(PlatformError::BadData(
            BLOCKED_PROJECT_NO_SUBSCRIBERS_MESSAGE.to_string(),
        ));
    }
    if policy.is_archived {
        return Err(PlatformError::BadData(
            ARCHIVED_PAGE_NO_SUBSCRIBERS_MESSAGE.to_string(),
        ));
    }
    if !policy.show_subscriber_page_on_status_page {
        return Err(PlatformError::BadData(
            "Subscribes not enabled for this status page.".to_string(),
        ));
    }

    // The language the visitor reads the page in, which the status page sends as the request's
    // Accept-Language: kept when it is not the page's default, so the subscriber is written to
    // in it; none otherwise, and the subscriber follows the page
    // (`SubscriberLanguage.getLanguageToStore`).
    let language =
        language_of_request(&headers, body, policy.default_language.as_deref())?.flatten();

    // Extract contacts across all 5 channels; visitor sign-up takes exactly one contact.
    let email = read_opt_str(body, "subscriberEmail");
    let phone = read_opt_str(body, "subscriberPhone");
    let slack = read_opt_str(body, "slackIncomingWebhookUrl");
    let slack_ws = read_opt_str(body, "slackWorkspaceName");
    let teams = read_opt_str(body, "microsoftTeamsIncomingWebhookUrl");
    let teams_ws = read_opt_str(body, "microsoftTeamsWorkspaceName");
    let webhook = read_opt_str(body, "subscriberWebhook");

    let mut contacts: Vec<SubscriberContact> = Vec::new();
    if let Some(e) = email {
        contacts.push(SubscriberContact::Email(e));
    }
    if let Some(p) = phone {
        contacts.push(SubscriberContact::Phone(p));
    }
    if let Some(s) = slack {
        contacts.push(SubscriberContact::Slack {
            url: s,
            workspace: slack_ws,
        });
    }
    if let Some(t) = teams {
        contacts.push(SubscriberContact::Teams {
            url: t,
            workspace: teams_ws,
        });
    }
    if let Some(w) = webhook {
        contacts.push(SubscriberContact::Webhook(w));
    }

    if contacts.is_empty() {
        return Err(PlatformError::BadData(
            "Please provide an email address, phone number, Slack webhook, Microsoft Teams webhook, or webhook URL."
                .to_string(),
        ));
    }
    if contacts.len() > 1 {
        return Err(PlatformError::BadData(
            ONE_CONTACT_PER_SIGN_UP_MESSAGE.to_string(),
        ));
    }
    let contact = contacts
        .into_iter()
        .next()
        .ok_or_else(|| PlatformError::BadData("Subscriber contact is required.".to_string()))?;
    if policy.limit_subscribers_to_private_users {
        assert_sign_up_is_the_readers(&state, &headers, &page.id, &contact).await?;
    }

    // Channel enablement & contact format / SSRF checks.
    match &contact {
        SubscriberContact::Email(addr) => {
            if !policy.enable_email_subscribers {
                return Err(PlatformError::BadData(
                    "Email subscribers are not enabled for this status page.".to_string(),
                ));
            }
            if !is_valid_email(addr) {
                return Err(PlatformError::BadData("Invalid email address.".to_string()));
            }
        }
        SubscriberContact::Phone(num) => {
            if !policy.enable_sms_subscribers {
                return Err(PlatformError::BadData(
                    "SMS subscribers are not enabled for this status page.".to_string(),
                ));
            }
            if !is_valid_phone(num) {
                return Err(PlatformError::BadData("Invalid phone number.".to_string()));
            }
        }
        SubscriberContact::Slack { url, .. } => {
            if !policy.enable_slack_subscribers {
                return Err(PlatformError::BadData(
                    "Slack subscribers are not enabled for this status page.".to_string(),
                ));
            }
            if !is_valid_slack_webhook(url) {
                return Err(PlatformError::BadData(
                    "Invalid Slack Incoming Webhook URL.".to_string(),
                ));
            }
        }
        SubscriberContact::Teams { url, .. } => {
            if !policy.enable_microsoft_teams_subscribers {
                return Err(PlatformError::BadData(
                    "Microsoft Teams subscribers are not enabled for this status page.".to_string(),
                ));
            }
            if !is_valid_teams_webhook(url) {
                return Err(PlatformError::BadData(
                    "Invalid Microsoft Teams Incoming Webhook URL.".to_string(),
                ));
            }
        }
        SubscriberContact::Webhook(_) => {
            if !policy.enable_webhook_subscribers {
                return Err(PlatformError::BadData(
                    "Webhook subscribers are not enabled for this status page.".to_string(),
                ));
            }
        }
    }

    create_from_sign_up(&state, &headers, page, policy, contact, language, body).await
}

/// The subscription a visitor's sign-up makes (`createFromStatusPageSignUp`), and what it is
/// sent.
async fn create_from_sign_up(
    state: &Arc<PlatformDomainState>,
    headers: &RequestHeaders,
    page: StatusPageRecord,
    policy: StatusPageSubscriberPolicy,
    contact: SubscriberContact,
    language: Option<String>,
    body: &Value,
) -> Result<Json<Value>, PlatformError> {
    if let SubscriberContact::Webhook(url) = &contact {
        validate_public_subscriber_webhook(url).await?;
    }
    if let SubscriberContact::Email(ref addr) = contact {
        if !policy.allowed_subscriber_email_domains.is_empty()
            && !is_email_at_allowed_domain(addr, &policy.allowed_subscriber_email_domains)
        {
            return Err(PlatformError::BadData(format!(
                "Only email addresses from allowed domains ({}) can subscribe to this status page.",
                policy.allowed_subscriber_email_domains.join(", ")
            )));
        }
    }

    // Resource ownership check (`StatusPageSubscriberResources.assertOnPage`).
    let categories = crate::incident_categories::read_preferences(state, &page.id, body).await?;
    let resource_ids = read_resource_ids(body, "statusPageResources");
    if !resource_ids.is_empty()
        && !state
            .store
            .validate_status_page_resource_ids(&page.id, &resource_ids)
            .await?
    {
        return Err(PlatformError::BadData(
            "One or more selected resources do not belong to this status page.".to_string(),
        ));
    }

    // Billing checks when enabled: unpaid subscription & Free plan subscriber limit.
    if state.config.is_billing_enabled {
        if policy.is_subscription_unpaid {
            return Err(PlatformError::BadData(
                UNPAID_SUBSCRIPTION_MESSAGE.to_string(),
            ));
        }
        if policy.is_free_plan
            && policy.project_subscriber_count >= ALLOWED_SUBSCRIBERS_IN_FREE_PLAN
        {
            return Err(PlatformError::BadData(
                FREE_PLAN_SUBSCRIBER_LIMIT_MESSAGE.to_string(),
            ));
        }
    }

    // Duplicate contact detection (`holdsItsContact`) + collect expired/unsubscribed replacements.
    let now = state.config.now();
    let existing = state.store.list_subscribers_full(&page.id).await?;
    let mut replaced_ids: Vec<String> = Vec::new();
    for row in &existing {
        if contact.matches_existing(row) {
            if holds_its_contact(row, now) {
                return Err(PlatformError::BadData(
                    ALREADY_SUBSCRIBED_MESSAGE.to_string(),
                ));
            }
            replaced_ids.push(row.record.id.clone());
        }
    }

    // Confirmation rule: Email and visitor SMS sign-ups require confirmation;
    // Slack / Teams / generic webhook sign-ups are immediately confirmed.
    let requires_confirmation = matches!(
        contact,
        SubscriberContact::Email(_) | SubscriberContact::Phone(_)
    );
    let is_confirmed = !requires_confirmation;
    let send_welcome = body
        .get("sendYouHaveSubscribedMessage")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let is_subscribed_to_all_resources = body
        .get("isSubscribedToAllResources")
        .and_then(Value::as_bool)
        .unwrap_or(resource_ids.is_empty());
    let event_types = read_resource_ids(body, "statusPageEventTypes");
    let is_subscribed_to_all_event_types = body
        .get("isSubscribedToAllEventTypes")
        .and_then(Value::as_bool)
        .unwrap_or(event_types.is_empty());

    // Enforce per-IP & per-contact rate limits after validation/duplicate checks so
    // rejected inputs never burn a contact's allowance (`PublicMessageRateLimit`).
    let rate_limit_contact = match &contact {
        SubscriberContact::Email(addr) => SubscriberRateLimitContact::for_email(addr)?,
        SubscriberContact::Phone(num) => SubscriberRateLimitContact::for_phone(num),
        SubscriberContact::Slack { url, .. } => {
            SubscriberRateLimitContact::for_webhook(SubscriberRateLimitChannel::Slack, url)
        }
        SubscriberContact::Teams { url, .. } => {
            SubscriberRateLimitContact::for_webhook(SubscriberRateLimitChannel::MicrosoftTeams, url)
        }
        SubscriberContact::Webhook(url) => {
            SubscriberRateLimitContact::for_webhook(SubscriberRateLimitChannel::Webhook, url)
        }
    };
    let rate_limit_permit = enforce_subscriber_rate_limit(
        state,
        SubscriberMessageKind::SignUp,
        headers.client_ip(),
        &rate_limit_contact,
    )
    .await?;

    let subscriber_id = Uuid::new_v4().to_string();
    let unsubscribe_token = ou_crypto::generate_password_salt();
    let confirmation_token = ou_crypto::generate_password_salt();

    let (sub_email, sub_phone, slack_url, slack_ws, teams_url, teams_ws, webhook_url) =
        match &contact {
            SubscriberContact::Email(e) => (Some(e.clone()), None, None, None, None, None, None),
            SubscriberContact::Phone(p) => (None, Some(p.clone()), None, None, None, None, None),
            SubscriberContact::Slack { url, workspace } => (
                None,
                None,
                Some(url.clone()),
                workspace.clone(),
                None,
                None,
                None,
            ),
            SubscriberContact::Teams { url, workspace } => (
                None,
                None,
                None,
                None,
                Some(url.clone()),
                workspace.clone(),
                None,
            ),
            SubscriberContact::Webhook(w) => (None, None, None, None, None, None, Some(w.clone())),
        };

    let full = StatusPageSubscriberFull {
        record: StatusPageSubscriberRecord {
            id: subscriber_id.clone(),
            status_page_id: page.id.clone(),
            project_id: page.project_id.clone(),
            subscriber_email: sub_email,
            unsubscribe_token,
            is_confirmed,
            is_unsubscribed: false,
            subscribed_resource_ids: resource_ids,
        },
        subscriber_phone: sub_phone,
        slack_incoming_webhook_url: slack_url,
        slack_workspace_name: slack_ws,
        microsoft_teams_incoming_webhook_url: teams_url,
        microsoft_teams_workspace_name: teams_ws,
        subscriber_webhook: webhook_url,
        subscription_confirmation_token: Some(confirmation_token),
        is_added_by_team: false,
        send_you_have_subscribed_message: send_welcome,
        language,
        created_at: Some(now),
        unsubscribed_at: None,
        created_by_user_id: None,
        is_subscribed_to_all_resources,
        is_subscribed_to_all_event_types,
        status_page_event_types: event_types,
        is_subscribed_to_all_incident_categories: categories.as_ref().is_none_or(|(all, _)| *all),
        status_page_incident_category_ids: categories.map_or_else(Vec::new, |(_, ids)| ids),
    };

    if let Err(err) = state.store.upsert_subscriber_full(full.clone()).await {
        rate_limit_permit.give_back(&*state.rate_limit_store).await;
        return Err(err);
    }

    // `onCreateSuccess`: replace stale rows, dispatch confirmation or welcome message,
    // and emit audit, workflow (`on-create`), and realtime (`create`) hooks.
    for old_id in replaced_ids {
        let _ = state.store.soft_delete_subscriber(&old_id).await;
    }

    send_new_subscriber_messages(state, &full, &policy, true).await;

    let mut fields = Map::new();
    fields.insert("isSubscriptionConfirmed".to_string(), json!(is_confirmed));
    fields.insert("isUnsubscribed".to_string(), json!(false));
    fields.insert("channel".to_string(), json!(contact.channel()));
    emit_subscriber_hooks(
        state,
        SubscriberHookEvent {
            operation: "Create",
            workflow_trigger: "on-create",
            realtime_event_type: "create",
            subscriber_id: &subscriber_id,
            project_id: &page.project_id,
            status_page_id: &page.id,
            fields,
        },
    )
    .await;

    Ok(Json(json!({
        "subscribed": true,
        "subscriberId": subscriber_id,
        "statusPageId": page.id,
        "isSubscriptionConfirmed": is_confirmed,
    })))
}

/// What a new subscriber is sent (`StatusPageSubscriberService.onCreateSuccess`): the link
/// that confirms it while it is not confirmed - an email address, a phone number - else its
/// welcome when it was created to be sent one (`sendYouHaveSubscribedMessage`); in its language,
/// else its page's, with the page's own templates where Node used them. A visitor's sign-up
/// (`is_sign_up`) is never held to the rule for the team's own webhooks
/// (`isAddedByTeam: !signUp && createdItem.isAddedByTeam`).
async fn send_new_subscriber_messages(
    state: &PlatformDomainState,
    sub: &StatusPageSubscriberFull,
    policy: &StatusPageSubscriberPolicy,
    is_sign_up: bool,
) {
    let Some((channel, destination)) = destination_of_subscriber(sub) else {
        return;
    };
    let kind = if !sub.record.is_confirmed && matches!(channel, "email" | "sms") {
        SubscriberNotificationKind::Confirmation
    } else if sub.send_you_have_subscribed_message {
        SubscriberNotificationKind::Subscribed
    } else {
        return;
    };
    let id = &sub.record.id;
    let token = &sub.record.unsubscribe_token;
    let base_url = resolve_status_page_base_url(state, policy, &sub.record.status_page_id);
    let action_url = if kind == SubscriberNotificationKind::Confirmation {
        // A link without its code confirms nothing: none is sent.
        let Some(code) = sub
            .subscription_confirmation_token
            .as_deref()
            .filter(|code| !code.trim().is_empty())
        else {
            return;
        };
        build_confirm_url(&base_url, id, code)
    } else {
        build_manage_url(&base_url, id, token)
    };
    let template = page_message_template(state, policy, kind, channel).await;
    state
        .subscriber_notifier
        .send_subscriber_message(SubscriberNotificationMessage {
            kind,
            project_id: sub.record.project_id.clone(),
            status_page_id: sub.record.status_page_id.clone(),
            subscriber_id: id.clone(),
            page_title: policy.page_title.clone(),
            channel: channel.to_string(),
            destination,
            action_url,
            unsubscribe_url: build_unsubscribe_url(&base_url, id, token),
            // Written in the subscriber's language, else the page's (`getLanguage`).
            language: Some(
                subscriber_language(sub.language.as_deref(), policy.default_language.as_deref())
                    .to_string(),
            ),
            logo_url: resolve_status_page_logo_url(state, policy),
            status_page_url: base_url,
            is_public_status_page: policy.is_public_status_page,
            smtp_config_id: policy.smtp_config_id.clone(),
            call_sms_config_id: policy.call_sms_config_id.clone(),
            footer_text: policy.custom_footer_text.clone(),
            template,
            is_added_by_team: !is_sign_up && sub.is_added_by_team,
        })
        .await;
}

/// What a status page subscriber created through the model API - by the team on the Dashboard,
/// through the API or by a workflow - is sent, as Node's `onCreateSuccess` sent every new
/// subscriber (#15673): what [`send_new_subscriber_messages`] sends a sign-up. A page that is
/// archived, or of a blocked project, sends nothing (`getStatusPagesToSendNotification`).
pub struct NewSubscriberMessages {
    state: Arc<PlatformDomainState>,
}

impl std::fmt::Debug for NewSubscriberMessages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewSubscriberMessages")
            .finish_non_exhaustive()
    }
}

impl NewSubscriberMessages {
    /// What sends a new subscriber its messages through `state`'s store and notifier.
    pub fn new(state: Arc<PlatformDomainState>) -> Self {
        Self { state }
    }
}

#[async_trait]
impl ou_model_hooks::StatusPageSubscriberMessages for NewSubscriberMessages {
    async fn subscriber_created(&self, subscriber_id: &str) {
        let sub = match self.state.store.get_subscriber_full(subscriber_id).await {
            Ok(Some(sub)) => sub,
            Ok(None) => return,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    subscriber_id = %subscriber_id,
                    "A new status page subscriber could not be read to send its messages"
                );
                return;
            }
        };
        let policy = match self
            .state
            .store
            .get_status_page_subscriber_policy(&sub.record.status_page_id)
            .await
        {
            Ok(Some(policy)) => policy,
            Ok(None) => return,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    subscriber_id = %subscriber_id,
                    "A new status page subscriber's page could not be read to send its messages"
                );
                return;
            }
        };
        if policy.is_archived || policy.is_project_blocked {
            return;
        }
        send_new_subscriber_messages(&self.state, &sub, &policy, false).await;
    }
}

/// `POST /status-page/manage-subscription/{statusPageId}`: finds matching active
/// subscribers (capped at 20) and emails/sends their manage-subscription link
/// while returning a constant generic response to prevent contact enumeration.
pub(crate) async fn manage_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
    Json(raw_body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let body = unwrap_data_envelope(&raw_body);
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    let email = read_opt_str(body, "subscriberEmail");
    let phone = read_opt_str(body, "subscriberPhone");
    let slack_ws = read_opt_str(body, "slackWorkspaceName");
    let teams_ws = read_opt_str(body, "microsoftTeamsWorkspaceName");
    let webhook = read_opt_str(body, "subscriberWebhook");

    if email.is_none()
        && phone.is_none()
        && slack_ws.is_none()
        && teams_ws.is_none()
        && webhook.is_none()
    {
        return Err(PlatformError::BadData(
            "subscriberEmail is required.".to_string(),
        ));
    }
    if let Some(ref addr) = email {
        if !is_valid_email(addr) {
            return Err(PlatformError::BadData(
                "subscriberEmail is required.".to_string(),
            ));
        }
    }

    let policy = state
        .store
        .get_status_page_subscriber_policy(&page.id)
        .await?
        .unwrap_or_else(|| StatusPageSubscriberPolicy {
            status_page_id: page.id.clone(),
            project_id: page.project_id.clone(),
            page_title: page
                .page_title
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| page.name.clone()),
            status_page_url: String::new(),
            is_public_status_page: page.is_public,
            ..StatusPageSubscriberPolicy::default()
        });

    if !policy.show_subscriber_page_on_status_page {
        return Err(PlatformError::BadData(
            "Subscribes not enabled for this status page.".to_string(),
        ));
    }

    // Rate-limit BEFORE looking up subscriptions so rate limits never reveal
    // whether an address/contact is subscribed (`PublicMessageRateLimit`).
    let rate_limit_contact = if let Some(addr) = email.as_deref() {
        SubscriberRateLimitContact::for_email(addr)?
    } else if let Some(num) = phone.as_deref() {
        SubscriberRateLimitContact::for_phone(num)
    } else if let Some(ws) = slack_ws.as_deref() {
        SubscriberRateLimitContact::for_workspace(SubscriberRateLimitChannel::Slack, &page.id, ws)
    } else if let Some(ws) = teams_ws.as_deref() {
        SubscriberRateLimitContact::for_workspace(
            SubscriberRateLimitChannel::MicrosoftTeams,
            &page.id,
            ws,
        )
    } else {
        SubscriberRateLimitContact::for_webhook(
            SubscriberRateLimitChannel::Webhook,
            webhook.as_deref().unwrap_or_default(),
        )
    };
    let _ = enforce_subscriber_rate_limit(
        &state,
        SubscriberMessageKind::ManageLink,
        headers.client_ip(),
        &rate_limit_contact,
    )
    .await?;

    let subscribers = state.store.list_subscribers_full(&page.id).await?;
    let matched: Vec<StatusPageSubscriberFull> = subscribers
        .into_iter()
        .filter(|sub| !sub.record.is_unsubscribed)
        .filter(|sub| {
            if let Some(ref e) = email {
                sub.record
                    .subscriber_email
                    .as_deref()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case(e))
            } else if let Some(ref p) = phone {
                is_same_phone(sub.subscriber_phone.as_deref(), p)
            } else if let Some(ref s) = slack_ws {
                sub.slack_workspace_name
                    .as_deref()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case(s))
            } else if let Some(ref t) = teams_ws {
                sub.microsoft_teams_workspace_name
                    .as_deref()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case(t))
            } else if let Some(ref w) = webhook {
                sub.subscriber_webhook
                    .as_deref()
                    .is_some_and(|v| v.trim() == w)
            } else {
                false
            }
        })
        .take(MAX_SUBSCRIBERS_PER_MANAGE_REQUEST)
        .collect();

    let base_url = resolve_status_page_base_url(&state, &policy, &page.id);
    let logo_url = resolve_status_page_logo_url(&state, &policy);
    // The messages answer the visitor's request: in the language they read the page in (its
    // Accept-Language), else in each subscriber's own, else the page's.
    let request_language = reader_language_of(&headers);
    for sub in matched {
        if let Some((channel, dest)) = destination_of_subscriber(&sub) {
            let manage_url =
                build_manage_url(&base_url, &sub.record.id, &sub.record.unsubscribe_token);
            let unsub_url =
                build_unsubscribe_url(&base_url, &sub.record.id, &sub.record.unsubscribe_token);
            state
                .subscriber_notifier
                .send_subscriber_message(SubscriberNotificationMessage {
                    kind: SubscriberNotificationKind::ManageSubscriptionLink,
                    project_id: sub.record.project_id.clone(),
                    status_page_id: sub.record.status_page_id.clone(),
                    subscriber_id: sub.record.id.clone(),
                    page_title: policy.page_title.clone(),
                    channel: channel.to_string(),
                    destination: dest,
                    action_url: manage_url,
                    unsubscribe_url: unsub_url,
                    language: Some(
                        request_language
                            .unwrap_or_else(|| {
                                subscriber_language(
                                    sub.language.as_deref(),
                                    policy.default_language.as_deref(),
                                )
                            })
                            .to_string(),
                    ),
                    status_page_url: base_url.clone(),
                    logo_url: logo_url.clone(),
                    is_public_status_page: policy.is_public_status_page,
                    smtp_config_id: policy.smtp_config_id.clone(),
                    call_sms_config_id: policy.call_sms_config_id.clone(),
                    footer_text: policy.custom_footer_text.clone(),
                    template: page_message_template(
                        &state,
                        &policy,
                        SubscriberNotificationKind::ManageSubscriptionLink,
                        channel,
                    )
                    .await,
                    is_added_by_team: sub.is_added_by_team,
                })
                .await;
        }
    }

    let label = email
        .or(phone)
        .or(slack_ws)
        .or(teams_ws)
        .or(webhook)
        .unwrap_or_default();
    Ok(Json(json!({
        "status": "ok",
        "message": format!("If {label} is subscribed, a management link has been emailed.")
    })))
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct ConfirmSubscriptionQuery {
    #[serde(rename = "verification-token")]
    pub verification_token: Option<String>,
}

/// `GET /status-page/confirm-subscription/{statusPageSubscriberId}`: verifies
/// confirmation token (constant-time) and 24h expiry, marks confirmed, sends
/// welcome message once, and emits hooks.
pub(crate) async fn confirm_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    Path(subscriber_id): Path<String>,
    Query(query): Query<ConfirmSubscriptionQuery>,
) -> Result<Json<Value>, PlatformError> {
    let mut sub = state
        .store
        .get_subscriber_full(&subscriber_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound(CONFIRMATION_NOT_FOUND_MESSAGE.to_string()))?;

    // Only with the code its email carries: a subscription that keeps none is confirmed by
    // nobody who knows its ID.
    let presented = query.verification_token.as_deref().unwrap_or_default();
    if !unsubscribe_token_matches(sub.subscription_confirmation_token.as_deref(), presented) {
        return Err(PlatformError::NotFound(
            CONFIRMATION_NOT_FOUND_MESSAGE.to_string(),
        ));
    }
    if !sub.record.is_confirmed {
        if let Some(created_at) = sub.created_at {
            if created_at + Duration::hours(CONFIRMATION_LINK_TTL_HOURS) <= state.config.now() {
                return Err(PlatformError::BadData(
                    CONFIRMATION_LINK_EXPIRED_MESSAGE.to_string(),
                ));
            }
        }
    }

    let was_confirmed = sub.record.is_confirmed;
    if !was_confirmed {
        sub.record.is_confirmed = true;
        state.store.upsert_subscriber_full(sub.clone()).await?;

        if sub.send_you_have_subscribed_message {
            let policy = state
                .store
                .get_status_page_subscriber_policy(&sub.record.status_page_id)
                .await?
                .unwrap_or_default();
            if let Some((channel, dest)) = destination_of_subscriber(&sub) {
                let base_url =
                    resolve_status_page_base_url(&state, &policy, &sub.record.status_page_id);
                let logo_url = resolve_status_page_logo_url(&state, &policy);
                let manage_url =
                    build_manage_url(&base_url, &sub.record.id, &sub.record.unsubscribe_token);
                let unsub_url =
                    build_unsubscribe_url(&base_url, &sub.record.id, &sub.record.unsubscribe_token);
                state
                    .subscriber_notifier
                    .send_subscriber_message(SubscriberNotificationMessage {
                        kind: SubscriberNotificationKind::Subscribed,
                        project_id: sub.record.project_id.clone(),
                        status_page_id: sub.record.status_page_id.clone(),
                        subscriber_id: sub.record.id.clone(),
                        page_title: policy.page_title.clone(),
                        channel: channel.to_string(),
                        destination: dest,
                        action_url: manage_url,
                        unsubscribe_url: unsub_url,
                        language: Some(
                            subscriber_language(
                                sub.language.as_deref(),
                                policy.default_language.as_deref(),
                            )
                            .to_string(),
                        ),
                        status_page_url: base_url,
                        logo_url,
                        is_public_status_page: policy.is_public_status_page,
                        smtp_config_id: policy.smtp_config_id.clone(),
                        call_sms_config_id: policy.call_sms_config_id.clone(),
                        footer_text: policy.custom_footer_text.clone(),
                        template: page_message_template(
                            &state,
                            &policy,
                            SubscriberNotificationKind::Subscribed,
                            channel,
                        )
                        .await,
                        is_added_by_team: sub.is_added_by_team,
                    })
                    .await;
            }
        }

        let mut fields = Map::new();
        fields.insert("isSubscriptionConfirmed".to_string(), json!(true));
        emit_subscriber_hooks(
            &state,
            SubscriberHookEvent {
                operation: "Update",
                workflow_trigger: "on-update",
                realtime_event_type: "update",
                subscriber_id: &sub.record.id,
                project_id: &sub.record.project_id,
                status_page_id: &sub.record.status_page_id,
                fields,
            },
        )
        .await;
    }

    Ok(Json(json!({
        "confirmed": true,
        "subscriberId": sub.record.id,
    })))
}

/// Looks up a subscriber by `(status_page_id, subscriber_id)` and checks `token`
/// in constant time (lowercased `/^[0-9a-f]{64}$/`), always taking the same
/// comparison path even for malformed or missing records (`findSubscriberByLink`).
async fn find_subscriber_by_link(
    state: &PlatformDomainState,
    status_page_id: &str,
    subscriber_id: &str,
    token: &str,
) -> Result<Option<StatusPageSubscriberFull>, PlatformError> {
    let sub = state.store.get_subscriber_full(subscriber_id).await?;
    let on_page = sub
        .as_ref()
        .filter(|s| s.record.status_page_id.eq_ignore_ascii_case(status_page_id));
    let stored = on_page.map(|s| s.record.unsubscribe_token.as_str());
    let matches = unsubscribe_token_matches(stored, token);
    if matches {
        Ok(on_page.cloned())
    } else {
        Ok(None)
    }
}

/// Verifies subscriber link token (`verify_subscriber_token`) enforcing lowercase
/// `/^[0-9a-f]{64}$/` constant-time matching.
pub(crate) async fn verify_subscriber_token(
    state: &PlatformDomainState,
    status_page_id: &str,
    subscriber_id: &str,
    token: &str,
) -> Result<StatusPageSubscriberRecord, PlatformError> {
    let sub = find_subscriber_by_link(state, status_page_id, subscriber_id, token)
        .await?
        .ok_or_else(|| {
            PlatformError::BadData("Invalid or expired subscription token.".to_string())
        })?;
    Ok(sub.record)
}

/// `GET /status-page/unsubscribe/{statusPageId}/{subscriberId}/{token}`:
/// READ-ONLY (`getUnsubscribeLinkDetails`). Mail scanners and link previewers
/// fetch links; GET NEVER mutates subscriber state!
pub(crate) async fn get_unsubscribe_link_details(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    // Run constant-time lookup even for non-UUID inputs when store supports it.
    let sub = if is_uuid(&status_page_id) && is_uuid(&subscriber_id) {
        find_subscriber_by_link(&state, &status_page_id, &subscriber_id, &token).await?
    } else {
        let _ = unsubscribe_token_matches(None, &token);
        None
    };

    let Some(sub) = sub else {
        return Ok(no_store_json(
            StatusCode::OK,
            &json!({ "state": "Invalid" }),
        ));
    };

    let state_label = if sub.record.is_unsubscribed {
        "Unsubscribed"
    } else {
        "Subscribed"
    };
    let mut payload = Map::new();
    payload.insert("state".to_string(), json!(state_label));
    if let Some((channel, contact)) = describe_subscriber_contact(&sub, true) {
        payload.insert("channel".to_string(), json!(channel));
        payload.insert("contact".to_string(), json!(contact));
    }
    payload.insert(
        "wasAddedByTeam".to_string(),
        json!(sub.is_added_by_team || sub.created_by_user_id.is_some()),
    );
    Ok(no_store_json(StatusCode::OK, &Value::Object(payload)))
}

/// Executes atomic single-statement idempotent unsubscribe and fires audit,
/// workflow (`on-update`), realtime (`update`), and team notice ONLY when the
/// row actually transitioned from subscribed to unsubscribed.
async fn perform_atomic_unsubscribe(
    state: &PlatformDomainState,
    sub: &StatusPageSubscriberFull,
    source: &str,
) -> Result<bool, PlatformError> {
    let now = state.config.now();
    let Some(outcome) = state
        .store
        .atomic_unsubscribe_subscriber(&sub.record.status_page_id, &sub.record.id, now)
        .await?
    else {
        return Ok(false);
    };

    let mut fields = Map::new();
    fields.insert("isUnsubscribed".to_string(), json!(true));
    fields.insert("unsubscribedAt".to_string(), json!(now.to_rfc3339()));
    emit_subscriber_hooks(
        state,
        SubscriberHookEvent {
            operation: "Update",
            workflow_trigger: "on-update",
            realtime_event_type: "update",
            subscriber_id: &outcome.subscriber_id,
            project_id: &outcome.project_id,
            status_page_id: &outcome.status_page_id,
            fields,
        },
    )
    .await;

    // Tell the team, when it added this subscriber (`notifyTeamOfUnsubscribe`).
    if sub.is_added_by_team || sub.created_by_user_id.is_some() {
        notify_team_of_unsubscribe(state, sub, source, now).await;
    }

    Ok(true)
}

/// How long the team is told only once about one subscriber unsubscribing
/// (`StatusPageSubscriberUnsubscribeNotice.noticeWindowInHours`).
const UNSUBSCRIBE_NOTICE_WINDOW: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Where the time of each subscriber's last notice is kept, under Node's `GlobalCache` key
/// `{namespace}-{subscriber id}` (`StatusPageSubscriberUnsubscribeNotice.noticeCacheNamespace`).
const UNSUBSCRIBE_NOTICE_CACHE_NAMESPACE: &str = "status-page-subscriber-unsubscribe-notice";

/// Tells the page's owners and the subscriber's creator, who are members of the project, that a
/// subscriber the team added unsubscribed itself, as Node's `notifyTeamOfUnsubscribe` did: once
/// in 24 hours for one subscriber, saying who it was, how and when it unsubscribed, who added it
/// and when, with a link to the page's subscribers on its channel.
async fn notify_team_of_unsubscribe(
    state: &PlatformDomainState,
    sub: &StatusPageSubscriberFull,
    source: &str,
    unsubscribed_at: DateTime<Utc>,
) {
    let Some((channel, contact)) = describe_subscriber_contact(sub, false) else {
        return;
    };
    let page_id = &sub.record.status_page_id;
    let Ok(Some(status_page_name)) = state.store.find_status_page_name(page_id).await else {
        return;
    };
    // Only a teammate's create has a creator; an API key's or a workflow's does not.
    let added_by_name = match sub.created_by_user_id.as_deref() {
        Some(user_id) => state
            .store
            .find_user_name_or_email(user_id)
            .await
            .ok()
            .flatten(),
        None => None,
    };
    let recipients = match state
        .store
        .find_status_page_notice_recipients(page_id, sub.created_by_user_id.as_deref())
        .await
    {
        Ok(recipients) => recipients,
        Err(err) => {
            tracing::error!(
                error = %err,
                status_page_id = %page_id,
                "The team could not be told about a subscriber unsubscribing"
            );
            return;
        }
    };
    if recipients.is_empty() {
        return;
    }
    if !is_first_unsubscribe_notice_in_window(state, &sub.record.id).await {
        tracing::debug!(
            project_id = %sub.record.project_id,
            status_page_id = %page_id,
            "The team was told about subscriber {} unsubscribing within the last 24 hours; not telling it again.",
            sub.record.id
        );
        return;
    }
    let subscriber_list_url = subscriber_list_url(state, &sub.record.project_id, page_id, channel);
    state
        .subscriber_notifier
        .send_team_unsubscribe_notice(TeamUnsubscribeNotice {
            project_id: sub.record.project_id.clone(),
            status_page_id: page_id.clone(),
            subscriber_id: sub.record.id.clone(),
            status_page_name,
            channel: channel.to_string(),
            contact,
            source: source.to_string(),
            recipients,
            unsubscribed_at,
            added_by_name,
            added_at: sub.created_at,
            subscriber_list_url,
        })
        .await;
}

/// Whether this is the first notice about `subscriber_id` unsubscribing in 24 hours: marks it
/// told in the cache every replica shares (`GlobalCache.setStringIfNotExists`). A cache that
/// cannot be read tells the team, as Node did.
async fn is_first_unsubscribe_notice_in_window(
    state: &PlatformDomainState,
    subscriber_id: &str,
) -> bool {
    let key = format!(
        "{UNSUBSCRIBE_NOTICE_CACHE_NAMESPACE}-{}",
        subscriber_id.to_lowercase()
    );
    let told_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    match state
        .workspace_lock_cache
        .set_if_absent(&key, told_at, UNSUBSCRIBE_NOTICE_WINDOW)
        .await
    {
        Ok(is_first) => is_first,
        Err(err) => {
            tracing::warn!(
                "Could not check when the team was last told about subscriber {subscriber_id} unsubscribing; telling it: {err}"
            );
            true
        }
    }
}

/// The status page's subscribers on `channel`, in the Dashboard
/// (`getStatusPageLinkInDashboard`, `getSubscriberListRoute`, `getSubscriberListQuery`): the
/// email tab, the one a bare address opens, has no `channel`.
fn subscriber_list_url(
    state: &PlatformDomainState,
    project_id: &str,
    status_page_id: &str,
    channel: &str,
) -> String {
    let dashboard = ou_model_hooks::DashboardUrl::new(
        state.config.http_protocol.eq_ignore_ascii_case("https"),
        &state.config.host,
    );
    let list = dashboard.add_route(&format!(
        "/{project_id}/status-pages/{status_page_id}/subscribers"
    ));
    match subscriber_list_tab(channel) {
        Some(tab) => format!("{list}?channel={tab}"),
        None => list,
    }
}

/// What a channel's subscriber is called in the team's notice (`CHANNEL_NAMES`), by the channel
/// [`describe_subscriber_contact`] names.
fn notice_channel_name(channel: &str) -> &'static str {
    match channel {
        "SMS" => "SMS subscriber",
        "Slack" => "Slack subscriber",
        "MicrosoftTeams" => "Microsoft Teams subscriber",
        "Webhook" => "webhook subscriber",
        _ => "email subscriber",
    }
}

/// The Dashboard's subscriber list tab a channel's subscribers are on, as its `channel` query
/// names it (`getStatusPageSubscriberChannelQuery`): none for email, the tab a bare address opens.
fn subscriber_list_tab(channel: &str) -> Option<&'static str> {
    match channel {
        "SMS" => Some("sms"),
        "Slack" => Some("slack"),
        "MicrosoftTeams" => Some("microsoft-teams"),
        "Webhook" => Some("webhook"),
        _ => None,
    }
}

/// A time in the team's notice: in UTC, on a 24-hour clock (`formatDate`).
fn notice_date(at: DateTime<Utc>) -> String {
    ou_workers::node_dates::server_date(at)
}

/// The team's email about a subscriber it added unsubscribing, as Node's
/// `StatusPageSubscriberUnsubscribeNotice.build` wrote it: its subject, and the HTML message of
/// the `SimpleMessage` email, every value in it escaped.
fn team_unsubscribe_notice_email(notice: &TeamUnsubscribeNotice) -> (String, String) {
    let escape = safe_html_escape;
    let channel_name = notice_channel_name(&notice.channel);
    let contact = js_trim(&notice.contact);
    let who = if contact.is_empty() {
        format!("A {channel_name}")
    } else {
        format!("The {channel_name} <strong>{}</strong>", escape(contact))
    };
    let how = if notice.source == "unsubscribe-link" {
        "using the unsubscribe link in a notification"
    } else {
        "on the status page's Update Subscription page"
    };
    let added_by = notice
        .added_by_name
        .as_deref()
        .map(js_trim)
        .filter(|name| !name.is_empty())
        .map(escape)
        .unwrap_or_else(|| "Someone on your team".to_string());
    let added_on = notice
        .added_at
        .map(|at| format!(" on {}", escape(&notice_date(at))))
        .unwrap_or_default();
    let page = escape(&notice.status_page_name);
    let list = escape(&notice.subscriber_list_url);
    let at = escape(&notice_date(notice.unsubscribed_at));
    let message = format!(
        "<p>{who} unsubscribed from the status page <strong>{page}</strong> {how}, at {at}. It will not receive this page's notifications any more.</p>\
         <p>{added_by} added this subscriber{added_on}. Anyone who reads a shared address, such as a mailing list, can unsubscribe it for everyone who reads it. If that is what happened, add it back or add the people who still need these notifications.</p>\
         <p>You are receiving this because you own this status page or added this subscriber. <a href=\"{list}\">View the status page's subscribers</a>.</p>"
    );
    let subject = format!(
        "A subscriber your team added unsubscribed from {}",
        notice.status_page_name
    );
    (subject, message)
}

/// `POST /status-page/unsubscribe/{statusPageId}/{subscriberId}/{token}`:
/// atomic single-statement idempotent unsubscribe (`unsubscribeWithLink`).
pub(crate) async fn unsubscribe_with_link(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    let sub = find_subscriber_by_link(&state, &status_page_id, &subscriber_id, &token).await?;
    let Some(sub) = sub else {
        return Ok(no_store_json(
            StatusCode::OK,
            &json!({ "state": "Invalid", "unsubscribed": false }),
        ));
    };

    if !sub.record.is_unsubscribed {
        perform_atomic_unsubscribe(&state, &sub, "unsubscribe-link").await?;
    }

    Ok(no_store_json(
        StatusCode::OK,
        &json!({
            "state": "Unsubscribed",
            "unsubscribed": true,
            "subscriberId": sub.record.id,
        }),
    ))
}

/// `POST /status-page/get-subscription/{statusPageId}/{subscriberId}/{token}`.
pub(crate) async fn get_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    let sub = find_subscriber_by_link(&state, &status_page_id, &subscriber_id, &token)
        .await?
        .ok_or_else(|| {
            PlatformError::BadData("Invalid or expired subscription token.".to_string())
        })?;
    let status_page_resources: Vec<Value> = sub
        .record
        .subscribed_resource_ids
        .iter()
        .map(|id| json!({ "_id": id }))
        .collect();
    Ok(no_store_json(
        StatusCode::OK,
        &json!({
            "_id": sub.record.id,
            "subscriberId": sub.record.id,
            "statusPageId": sub.record.status_page_id,
            "subscriberEmail": sub.record.subscriber_email,
            "subscriberPhone": sub.subscriber_phone,
            "slackWorkspaceName": sub.slack_workspace_name,
            "microsoftTeamsWorkspaceName": sub.microsoft_teams_workspace_name,
            "isConfirmed": sub.record.is_confirmed,
            "isSubscriptionConfirmed": sub.record.is_confirmed,
            "isUnsubscribed": sub.record.is_unsubscribed,
            "subscribedResourceIds": sub.record.subscribed_resource_ids,
            "statusPageResources": status_page_resources,
            "isSubscribedToAllResources": sub.is_subscribed_to_all_resources,
            "isSubscribedToAllEventTypes": sub.is_subscribed_to_all_event_types,
            "statusPageEventTypes": sub.status_page_event_types,
            "isSubscribedToAllIncidentCategories": sub.is_subscribed_to_all_incident_categories,
            "statusPageIncidentCategories": sub.status_page_incident_category_ids.iter().map(|id| json!({"_id": id})).collect::<Vec<_>>(),
            "language": sub.language,
        }),
    ))
}

/// `PUT /status-page/update-subscription/{statusPageId}/{subscriberId}/{token}`.
pub(crate) async fn update_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
    Json(raw_body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let body = unwrap_data_envelope(&raw_body);
    let mut sub = find_subscriber_by_link(&state, &status_page_id, &subscriber_id, &token)
        .await?
        .ok_or_else(|| {
            PlatformError::BadData("Invalid or expired subscription token.".to_string())
        })?;

    let categories =
        crate::incident_categories::read_preferences(&state, &sub.record.status_page_id, body)
            .await?;
    let mut updated_fields = Map::new();
    let mut recognized_field = categories.is_some();
    if let Some((all, ids)) = categories {
        sub.is_subscribed_to_all_incident_categories = all;
        sub.status_page_incident_category_ids = ids.clone();
        updated_fields.insert(
            "isSubscribedToAllIncidentCategories".to_string(),
            json!(all),
        );
        updated_fields.insert("statusPageIncidentCategories".to_string(), json!(ids));
    }
    let new_res_ids = if body.get("subscribedResourceIds").is_some() {
        recognized_field = true;
        Some(read_resource_ids(body, "subscribedResourceIds"))
    } else if body.get("statusPageResources").is_some() {
        recognized_field = true;
        Some(read_resource_ids(body, "statusPageResources"))
    } else {
        None
    };

    if let Some(ids) = new_res_ids {
        if !ids.is_empty()
            && !state
                .store
                .validate_status_page_resource_ids(&sub.record.status_page_id, &ids)
                .await?
        {
            return Err(PlatformError::BadData(
                "One or more selected resources do not belong to this status page.".to_string(),
            ));
        }
        sub.record.subscribed_resource_ids = ids.clone();
        updated_fields.insert("subscribedResourceIds".to_string(), json!(ids));
    }
    if let Some(all_res) = body
        .get("isSubscribedToAllResources")
        .and_then(Value::as_bool)
    {
        recognized_field = true;
        sub.is_subscribed_to_all_resources = all_res;
        updated_fields.insert("isSubscribedToAllResources".to_string(), json!(all_res));
    }
    if let Some(all_ev) = body
        .get("isSubscribedToAllEventTypes")
        .and_then(Value::as_bool)
    {
        recognized_field = true;
        sub.is_subscribed_to_all_event_types = all_ev;
        updated_fields.insert("isSubscribedToAllEventTypes".to_string(), json!(all_ev));
    }
    if body.get("statusPageEventTypes").is_some() {
        recognized_field = true;
        let evs = read_resource_ids(body, "statusPageEventTypes");
        sub.status_page_event_types = evs.clone();
        updated_fields.insert("statusPageEventTypes".to_string(), json!(evs));
    }
    // The language the visitor reads the page in now, when the request names one OneUptime
    // writes in: what they read their notifications in from now on (`getLanguageToStore`).
    if body.get("language").is_some() {
        recognized_field = true;
    }
    let page_default = if reader_language_of(&headers).is_some() {
        state
            .store
            .get_status_page_subscriber_policy(&sub.record.status_page_id)
            .await?
            .and_then(|policy| policy.default_language)
    } else {
        None
    };
    if let Some(lang) = language_of_request(&headers, body, page_default.as_deref())? {
        sub.language = lang.clone();
        updated_fields.insert("language".to_string(), json!(lang));
    }

    let wants_unsub = body.get("isUnsubscribed").and_then(Value::as_bool);
    if wants_unsub.is_some() {
        recognized_field = true;
    }

    if !recognized_field {
        return Err(PlatformError::BadData(
            "No valid subscription fields were provided to update.".to_string(),
        ));
    }

    if wants_unsub == Some(true) && !sub.record.is_unsubscribed {
        perform_atomic_unsubscribe(&state, &sub, "manage-subscription").await?;
        sub.record.is_unsubscribed = true;
    } else if let Some(unsub) = wants_unsub {
        sub.record.is_unsubscribed = unsub;
        if !unsub {
            sub.unsubscribed_at = None;
        }
        updated_fields.insert("isUnsubscribed".to_string(), json!(unsub));
    }

    state.store.upsert_subscriber_full(sub.clone()).await?;
    if !updated_fields.is_empty() {
        emit_subscriber_hooks(
            &state,
            SubscriberHookEvent {
                operation: "Update",
                workflow_trigger: "on-update",
                realtime_event_type: "update",
                subscriber_id: &sub.record.id,
                project_id: &sub.record.project_id,
                status_page_id: &sub.record.status_page_id,
                fields: updated_fields,
            },
        )
        .await;
    }

    Ok(Json(json!({
        "updated": true,
        "subscriberId": sub.record.id,
        "subscribedResourceIds": sub.record.subscribed_resource_ids,
        "isUnsubscribed": sub.record.is_unsubscribed,
    })))
}

#[cfg(test)]
mod tests {
    use super::{
        describe_subscriber_contact, language_to_store, page_template_email, reader_language_of,
        status_page_language, subscriber_chat_message, subscriber_language, subscriber_sms_text,
        subscriber_webhook_payload, team_unsubscribe_notice_email, LiveSubscriberNotifier,
    };
    use crate::state::SubscriberMessageTemplate;
    use crate::state::{
        NoticeRecipient, SubscriberNotificationKind, SubscriberNotificationMessage,
        SubscriberNotifier, TeamUnsubscribeNotice,
    };
    use crate::state::{StatusPageSubscriberFull, StatusPageSubscriberRecord};
    use async_trait::async_trait;
    use axum::http::{header, HeaderMap, HeaderValue};
    use ou_cache::{CacheBackend, ValkeyCacheBackend};
    use ou_db_pg::{DbError, PgRow};
    use ou_delivery_ledger::{
        DeliveryChannel, DeliveryConfig, DeliveryLedger, LedgerRead, HOUR_MS,
    };
    use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
    use ou_notifications::email_log::EmailLogRow;
    use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
    use ou_notifications::email_settings::{
        EmailServer, SendGridConfig, ServerEmailEnvironmentReading, ServerEmailSettings,
    };
    use ou_notifications::email_store::EmailStore;
    use ou_notifications::email_templates::EmailRenderSettings;
    use ou_notifications::notification_records::NotificationRecords;
    use parking_lot::Mutex;
    use serde_json::{json, Map};
    use std::sync::Arc;
    use std::time::Duration;

    #[derive(Debug, Clone)]
    struct CapturedEmail {
        server_id: Option<String>,
        from_email: Option<String>,
        to: String,
        subject: String,
        body: String,
    }

    #[derive(Debug, Default)]
    struct CapturingStore {
        smtp_row: Option<PgRow>,
        email_logs: Mutex<Vec<EmailLogRow>>,
    }

    #[async_trait]
    impl NotificationRecords for CapturingStore {
        async fn is_project_blocked(&self, _project_id: &str) -> Result<bool, DbError> {
            Ok(false)
        }

        async fn record_send_result(
            &self,
            _timeline_id: &str,
            _succeeded: bool,
            _status_message: &str,
        ) -> Result<bool, DbError> {
            Ok(true)
        }
    }

    #[async_trait]
    impl EmailStore for CapturingStore {
        async fn saved_server_email_settings(
            &self,
        ) -> Result<Option<ServerEmailSettings>, DbError> {
            Ok(None)
        }

        async fn create_email_log(&self, row: &EmailLogRow) -> Result<(), DbError> {
            self.email_logs.lock().push(row.clone());
            Ok(())
        }

        async fn create_server_email_log(&self, _row: PgRow) -> Result<(), DbError> {
            Ok(())
        }

        async fn project_smtp_config(&self, id: &str) -> Result<Option<PgRow>, DbError> {
            Ok(self.smtp_row.clone().filter(|row| {
                row.get("_id")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| s == id)
            }))
        }
    }

    #[derive(Debug)]
    struct CapturingTransport {
        server_id: Option<String>,
        from_email: Option<String>,
        sent: Arc<Mutex<Vec<CapturedEmail>>>,
    }

    #[async_trait]
    impl MailTransport for CapturingTransport {
        fn provider_name(&self) -> &'static str {
            "CapturingSMTP"
        }

        async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
            self.sent.lock().push(CapturedEmail {
                server_id: self.server_id.clone(),
                from_email: self.from_email.clone(),
                to: message.to.clone(),
                subject: message.subject.clone(),
                body: message.html.clone(),
            });
            Ok(Some("captured-msg-id".to_string()))
        }
    }

    #[derive(Debug, Default)]
    struct CapturingTransports {
        sent: Arc<Mutex<Vec<CapturedEmail>>>,
    }

    #[async_trait]
    impl MailTransports for CapturingTransports {
        async fn transport(
            &self,
            server: &EmailServer,
            _timeout: Option<Duration>,
        ) -> Result<Box<dyn MailTransport>, EmailSendError> {
            Ok(Box::new(CapturingTransport {
                server_id: server.id.clone(),
                from_email: Some(server.from_email.clone()),
                sent: Arc::clone(&self.sent),
            }))
        }

        fn server_sendgrid(&self, config: &SendGridConfig) -> Box<dyn MailTransport> {
            Box::new(CapturingTransport {
                server_id: None,
                from_email: Some(config.from_email.clone()),
                sent: Arc::clone(&self.sent),
            })
        }
    }

    #[tokio::test]
    async fn live_subscriber_notifier_renders_all_three_templates_with_branding_and_custom_smtp() {
        let smtp_id = "smtp-custom-1";
        let mut smtp_row = Map::new();
        smtp_row.insert("_id".to_string(), json!(smtp_id));
        smtp_row.insert("hostname".to_string(), json!("smtp.acme.test"));
        smtp_row.insert("port".to_string(), json!(587));
        smtp_row.insert("fromEmail".to_string(), json!("status@acme.test"));
        smtp_row.insert("fromName".to_string(), json!("Acme Status"));
        smtp_row.insert("username".to_string(), json!("status-mailer"));
        smtp_row.insert("password".to_string(), json!("secret-smtp-pass"));
        smtp_row.insert("secure".to_string(), json!(false));

        let store = Arc::new(CapturingStore {
            smtp_row: Some(smtp_row),
            email_logs: Mutex::new(Vec::new()),
        });
        let transports = Arc::new(CapturingTransports::default());
        let mail = Arc::new(MailService::new(
            store.clone(),
            transports.clone(),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings::default(),
            "https://oneuptime.test/admin".to_string(),
        ));
        let notifier = LiveSubscriberNotifier::with_mail_service(mail);

        for (kind, action_url, expected_template) in [
            (
                SubscriberNotificationKind::Confirmation,
                "https://status.acme.test/confirm/1",
                "ConfirmStatusPageSubscription.hbs",
            ),
            (
                SubscriberNotificationKind::Subscribed,
                "https://status.acme.test/manage/1",
                "SubscribedToStatusPage.hbs",
            ),
            (
                SubscriberNotificationKind::ManageSubscriptionLink,
                "https://status.acme.test/manage/2",
                "ManageExistingStatusPageSubscriberSubscription.hbs",
            ),
        ] {
            notifier
                .deliver(SubscriberNotificationMessage {
                    kind,
                    project_id: "proj-1".to_string(),
                    status_page_id: "sp-1".to_string(),
                    subscriber_id: "sub-1".to_string(),
                    page_title: "Acme Cloud Status".to_string(),
                    channel: "email".to_string(),
                    destination: "alice@example.com".to_string(),
                    action_url: action_url.to_string(),
                    unsubscribe_url: "https://status.acme.test/unsubscribe/1".to_string(),
                    language: None,
                    status_page_url: "https://status.acme.test".to_string(),
                    logo_url: Some("https://cdn.acme.test/logo.png".to_string()),
                    is_public_status_page: true,
                    smtp_config_id: Some(smtp_id.to_string()),
                    call_sms_config_id: None,
                    footer_text: Some("Acme Status Footer".to_string()),
                    template: None,
                    is_added_by_team: false,
                })
                .await;

            let logs = store.email_logs.lock();
            let last_log = logs.last();
            assert_eq!(
                last_log.and_then(|r| r.template_type.as_deref()),
                Some(expected_template)
            );
            assert_eq!(
                last_log.and_then(|r| r.about.status_page_id.as_deref()),
                Some("sp-1")
            );
            assert_eq!(
                last_log.and_then(|r| r.about.project_smtp_config_id.as_deref()),
                Some(smtp_id)
            );
        }

        let sent = transports.sent.lock();
        assert_eq!(sent.len(), 3);
        for msg in sent.iter() {
            assert_eq!(msg.server_id.as_deref(), Some(smtp_id));
            assert_eq!(msg.from_email.as_deref(), Some("status@acme.test"));
            assert_eq!(msg.to, "alice@example.com");
            assert!(
                msg.subject.contains("Acme Cloud Status"),
                "subject={}",
                msg.subject
            );
            assert!(msg.body.contains("Acme Cloud Status"), "body={}", msg.body);
            assert!(
                msg.body.contains("https://cdn.acme.test/logo.png"),
                "expected logo URL in rendered template"
            );
            assert!(
                msg.body.contains("<html") || msg.body.contains("<table"),
                "expected rendered HTML template, not plain 1-line text"
            );
        }
        assert!(sent[0].body.contains("https://status.acme.test/confirm/1"));
        assert!(sent[1].body.contains("https://status.acme.test"));
        assert!(sent[1]
            .body
            .contains("https://status.acme.test/unsubscribe/1"));
        assert!(sent[2].body.contains("https://status.acme.test/manage/2"));
    }

    fn phone_message(
        kind: SubscriberNotificationKind,
        page_title: &str,
        language: Option<&str>,
    ) -> SubscriberNotificationMessage {
        SubscriberNotificationMessage {
            kind,
            project_id: "0c1f0b55-35a5-4d58-9c39-4d4d3f6bb6a1".to_string(),
            status_page_id: "6d4b1d62-6b34-4c38-9b9b-1d2a4f0e4c10".to_string(),
            subscriber_id: "sub-1".to_string(),
            page_title: page_title.to_string(),
            channel: "sms".to_string(),
            destination: "+14155550100".to_string(),
            action_url: "https://status.acme.test/confirm/1?verification-token=abc".to_string(),
            unsubscribe_url: "https://status.acme.test/unsubscribe/1-abc".to_string(),
            language: language.map(str::to_string),
            status_page_url: "https://status.acme.test".to_string(),
            logo_url: None,
            is_public_status_page: true,
            smtp_config_id: None,
            call_sms_config_id: Some("a3a1f9a8-7f26-4d0e-8d43-3f3b1c2d9e77".to_string()),
            footer_text: None,
            template: None,
            is_added_by_team: false,
        }
    }

    /// A phone subscriber's own texts are written in Node's words (`SubscriberSmsText`), in
    /// the subscriber's language, in GSM-7's characters but for their links
    /// (`writeDefaultSubscriberSms`): a curly apostrophe in the page's name goes out as `'`.
    #[test]
    fn a_subscriber_s_texts_are_written_in_node_s_words() {
        assert_eq!(
            subscriber_sms_text(&phone_message(
                SubscriberNotificationKind::Confirmation,
                "Acme\u{2019}s Status",
                None,
            )),
            "Confirm your subscription to Acme's Status by text message within 24 hours. Not you? Ignore this and you will not be subscribed. https://status.acme.test/confirm/1?verification-token=abc"
        );
        assert_eq!(
            subscriber_sms_text(&phone_message(
                SubscriberNotificationKind::Subscribed,
                "Acme Status",
                None,
            )),
            "You have been subscribed to Acme Status. To unsubscribe, click on the link: https://status.acme.test/unsubscribe/1-abc"
        );
        let mut manage = phone_message(
            SubscriberNotificationKind::ManageSubscriptionLink,
            "Acme Status",
            None,
        );
        manage.action_url = "https://status.acme.test/update-subscription/1/abc".to_string();
        assert_eq!(
            subscriber_sms_text(&manage),
            "You have selected to manage your subscription for the status page: Acme Status. You can manage your subscription here: https://status.acme.test/update-subscription/1/abc"
        );
        // In the subscriber's own language.
        assert_eq!(
            subscriber_sms_text(&phone_message(
                SubscriberNotificationKind::Subscribed,
                "Acme Status",
                Some("de"),
            )),
            "Sie haben Acme Status abonniert. Zum Abbestellen öffnen Sie diesen Link: https://status.acme.test/unsubscribe/1-abc"
        );
    }

    /// A subscriber's text is about the page's project and the page, and goes out through the
    /// page's own Call & SMS config - else the server's, never the project's default.
    #[test]
    fn a_subscriber_s_text_names_the_page_and_its_own_sms_config() {
        let message = phone_message(SubscriberNotificationKind::Confirmation, "Acme", None);
        let about = super::subscriber_sms_about(&message);
        assert_eq!(
            about.project_id.map(|id| id.to_string()).as_deref(),
            Some("0c1f0b55-35a5-4d58-9c39-4d4d3f6bb6a1")
        );
        assert_eq!(
            about.status_page_id.map(|id| id.to_string()).as_deref(),
            Some("6d4b1d62-6b34-4c38-9b9b-1d2a4f0e4c10")
        );
        assert_eq!(
            about
                .project_call_sms_config_id
                .map(|id| id.to_string())
                .as_deref(),
            Some("a3a1f9a8-7f26-4d0e-8d43-3f3b1c2d9e77")
        );
        assert!(about.is_to_status_page_subscriber);
        assert!(about.user_on_call_log_timeline_id.is_none());
        let without = SubscriberNotificationMessage {
            call_sms_config_id: None,
            ..message
        };
        let about = super::subscriber_sms_about(&without);
        assert!(about.project_call_sms_config_id.is_none());
        assert!(about.is_to_status_page_subscriber);
    }

    /// Without a database there is nothing to send a subscriber's text with: counted as failed
    /// for OneUptime Health > Delivery, as Node's `SmsService` failed with nothing to send
    /// through. Keys of this test's own in the Valkey every test shares, taken out after.
    #[tokio::test]
    async fn a_subscriber_s_text_with_nothing_to_send_it_is_counted_failed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
            return Ok(());
        };
        let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
        let prefix = format!("ou-domain-platform-test:{}:", uuid::Uuid::new_v4());
        let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
        ou_delivery_ledger::install(ledger.clone());
        let notifier = LiveSubscriberNotifier::from_env(
            None,
            &ou_config::EnvSource::new(),
            false,
            "oneuptime.test",
            "https://oneuptime.test",
        );
        notifier
            .deliver(phone_message(
                SubscriberNotificationKind::Confirmation,
                "Acme Cloud Status",
                None,
            ))
            .await;

        // Counted without being waited for.
        let mut read = LedgerRead::default();
        for _ in 0..50 {
            read = ledger.read(chrono::Utc::now()).await?;
            if read.hours.iter().map(|count| count.count).sum::<u64>() >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let hour = chrono::Utc::now().timestamp_millis().div_euclid(HOUR_MS) * HOUR_MS;
        for hour in [hour - HOUR_MS, hour] {
            valkey.delete(&ledger.minutes_key(hour)).await?;
            valkey.delete(&ledger.hours_key(hour)).await?;
        }
        for config in DeliveryConfig::ALL {
            let key = ledger.failed_projects_key(DeliveryChannel::Sms, config);
            valkey.delete(&key).await?;
        }
        let fields: Vec<(String, u64)> = read
            .hours
            .iter()
            .map(|count| (count.key.to_field(), count.count))
            .collect();
        assert_eq!(fields, vec![("sms|server|0|failed|".to_string(), 1)]);
        Ok(())
    }

    /// Node's `SubscriberLanguage`: a subscriber's own language, else its page's default, else
    /// English; a reader's Accept-Language stored only when it is not the page's default.
    #[test]
    fn a_subscriber_is_written_to_in_its_language_else_its_page_s() {
        assert_eq!(status_page_language(Some("fr")), "fr");
        assert_eq!(status_page_language(Some("de-AT")), "de");
        assert_eq!(status_page_language(Some("xx")), "en");
        assert_eq!(status_page_language(None), "en");
        assert_eq!(subscriber_language(Some("de"), Some("fr")), "de");
        assert_eq!(subscriber_language(None, Some("fr")), "fr");
        assert_eq!(subscriber_language(Some("pl"), Some("fr")), "fr");
        assert_eq!(subscriber_language(None, None), "en");
        assert_eq!(language_to_store("de", Some("fr")), Some("de".to_string()));
        assert_eq!(language_to_store("fr", Some("fr")), None);
        assert_eq!(language_to_store("en", None), None);

        let mut headers = HeaderMap::new();
        assert_eq!(reader_language_of(&headers), None);
        headers.insert(
            header::ACCEPT_LANGUAGE,
            HeaderValue::from_static("pl, de-DE;q=0.8, en;q=0.5"),
        );
        assert_eq!(reader_language_of(&headers), Some("de"));
    }

    fn manage_message(channel: &str, language: &str) -> SubscriberNotificationMessage {
        SubscriberNotificationMessage {
            channel: channel.to_string(),
            action_url: "https://status.acme.test/update-subscription/1/abc".to_string(),
            language: Some(language.to_string()),
            ..phone_message(
                SubscriberNotificationKind::ManageSubscriptionLink,
                "Acme \u{201C}Cloud\u{201D}",
                None,
            )
        }
    }

    /// A text in another script keeps its punctuation (`writeSmsMessage`), and the page's own
    /// template of the manage link's text goes out as written, filled with its values.
    #[test]
    fn a_manage_link_text_is_in_the_reader_s_script_or_the_page_s_own_template() {
        let russian = subscriber_sms_text(&manage_message("sms", "ru"));
        assert!(russian.contains("Acme \u{201C}Cloud\u{201D}"), "{russian}");
        assert!(
            russian.ends_with("https://status.acme.test/update-subscription/1/abc"),
            "{russian}"
        );
        // In English, GSM-7's look-alikes.
        let english = subscriber_sms_text(&manage_message("sms", "en"));
        assert!(english.contains("Acme \"Cloud\""), "{english}");

        let templated = SubscriberNotificationMessage {
            template: Some(SubscriberMessageTemplate {
                email_subject: None,
                template_body: "{{statusPageName}} \u{2019}manage\u{2019}: {{manageSubscriptionUrl}} | {{unsubscribeUrl}} | {{statusPageUrl}} {{unknown}}".to_string(),
            }),
            ..manage_message("sms", "de")
        };
        assert_eq!(
            subscriber_sms_text(&templated),
            "Acme \u{201C}Cloud\u{201D} \u{2019}manage\u{2019}: https://status.acme.test/update-subscription/1/abc | https://status.acme.test/unsubscribe/1-abc | https://status.acme.test {{unknown}}"
        );
    }

    /// Slack and Microsoft Teams are written Node's words in the reader's language: the welcome
    /// (`subscribedChatMessage`), the manage link (`SubscriberSmsText.manageSubscription`) or
    /// the page's own template of it; a channel is sent no confirmation.
    #[test]
    fn a_channel_s_messages_are_node_s_words_in_its_language() {
        let welcome = SubscriberNotificationMessage {
            kind: SubscriberNotificationKind::Subscribed,
            channel: "slack".to_string(),
            page_title: "Acme [EU]".to_string(),
            language: Some("en".to_string()),
            ..manage_message("slack", "en")
        };
        let markdown = subscriber_chat_message(&welcome).unwrap_or_default();
        assert!(
            markdown.starts_with("## \u{1F4E2} New Subscription to Acme \\[EU\\]\n\n**You have successfully subscribed to receive status updates!**"),
            "{markdown}"
        );
        assert!(
            markdown
                .contains("\u{1F517} **Status Page:** [Acme \\[EU\\]](https://status.acme.test)"),
            "{markdown}"
        );
        assert!(
            markdown.contains("\u{1F515} **Unsubscribe:** [Stop these notifications](https://status.acme.test/unsubscribe/1-abc)"),
            "{markdown}"
        );
        assert!(
            markdown.ends_with("Stay informed about service availability! \u{1F680}"),
            "{markdown}"
        );
        let german = subscriber_chat_message(&SubscriberNotificationMessage {
            language: Some("de".to_string()),
            ..welcome.clone()
        })
        .unwrap_or_default();
        assert!(german.contains("Neues Abonnement von"), "{german}");

        let manage =
            subscriber_chat_message(&manage_message("microsoft-teams", "de")).unwrap_or_default();
        assert!(manage.starts_with("Sie möchten Ihr Abonnement"), "{manage}");
        let own = subscriber_chat_message(&SubscriberNotificationMessage {
            template: Some(SubscriberMessageTemplate {
                email_subject: None,
                template_body: "Manage **{{statusPageName}}**: {{manageSubscriptionUrl}}"
                    .to_string(),
            }),
            ..manage_message("slack", "de")
        });
        assert_eq!(
            own.as_deref(),
            Some("Manage **Acme \u{201C}Cloud\u{201D}**: https://status.acme.test/update-subscription/1/abc")
        );
        let confirmation = SubscriberNotificationMessage {
            kind: SubscriberNotificationKind::Confirmation,
            ..manage_message("slack", "en")
        };
        assert_eq!(subscriber_chat_message(&confirmation), None);
        assert_eq!(subscriber_webhook_payload(&confirmation), None);
    }

    /// A webhook is posted Node's events (`StatusPageWebhookPayload`).
    #[test]
    fn a_webhook_is_posted_node_s_subscription_events() {
        let manage = subscriber_webhook_payload(&manage_message("webhook", "fr"));
        assert_eq!(
            manage,
            Some(json!({
                "eventType": "SubscriberManageSubscription",
                "statusPageId": "6d4b1d62-6b34-4c38-9b9b-1d2a4f0e4c10",
                "statusPageName": "Acme \u{201C}Cloud\u{201D}",
                "statusPageUrl": "https://status.acme.test",
                "unsubscribeUrl": "https://status.acme.test/unsubscribe/1-abc",
                "data": {
                    "manageSubscriptionUrl": "https://status.acme.test/update-subscription/1/abc",
                    "message": ou_i18n::ServerTranslator::for_reader(Some("fr")).translate_template(
                        super::MANAGE_SUBSCRIPTION_SMS,
                        &[
                            ("statusPageName", "Acme \u{201C}Cloud\u{201D}"),
                            ("manageUrl", "https://status.acme.test/update-subscription/1/abc"),
                        ],
                    ),
                },
            }))
        );
        let welcome = subscriber_webhook_payload(&SubscriberNotificationMessage {
            kind: SubscriberNotificationKind::Subscribed,
            ..manage_message("webhook", "fr")
        });
        assert_eq!(
            welcome
                .as_ref()
                .and_then(|p| p.pointer("/data/message"))
                .cloned(),
            Some(json!(
                "You have been subscribed to Acme \u{201C}Cloud\u{201D}."
            ))
        );
        assert_eq!(
            welcome.as_ref().and_then(|p| p.get("eventType")).cloned(),
            Some(json!("SubscriberSubscribed"))
        );
    }

    /// A subscriber's email is written in its language - subject and template - and with the
    /// page's own template when it has one (`BlankTemplate`, its values escaped into the HTML).
    #[tokio::test]
    async fn a_subscriber_s_email_is_in_its_language_or_the_page_s_own_template() {
        // The page's own SMTP config, which a page's own email template goes out with.
        let smtp_id = "smtp-acme";
        let mut smtp_row = Map::new();
        smtp_row.insert("_id".to_string(), json!(smtp_id));
        smtp_row.insert("hostname".to_string(), json!("smtp.acme.test"));
        smtp_row.insert("port".to_string(), json!(587));
        smtp_row.insert("fromEmail".to_string(), json!("status@acme.test"));
        smtp_row.insert("fromName".to_string(), json!("Acme Status"));
        smtp_row.insert("username".to_string(), json!("status-mailer"));
        smtp_row.insert("password".to_string(), json!("secret-smtp-pass"));
        smtp_row.insert("secure".to_string(), json!(false));
        let store = Arc::new(CapturingStore {
            smtp_row: Some(smtp_row),
            email_logs: Mutex::new(Vec::new()),
        });
        let transports = Arc::new(CapturingTransports::default());
        let mail = Arc::new(MailService::new(
            store.clone(),
            transports.clone(),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings::default(),
            "https://oneuptime.test/admin".to_string(),
        ));
        let notifier = LiveSubscriberNotifier::with_mail_service(mail);
        let email = |language: &str| SubscriberNotificationMessage {
            kind: SubscriberNotificationKind::Confirmation,
            channel: "email".to_string(),
            destination: "lena@example.com".to_string(),
            action_url: "https://status.acme.test/confirm/1?verification-token=abc".to_string(),
            page_title: "Acme".to_string(),
            language: Some(language.to_string()),
            smtp_config_id: Some(smtp_id.to_string()),
            ..phone_message(SubscriberNotificationKind::Confirmation, "Acme", None)
        };
        notifier.deliver(email("de")).await;
        notifier
            .deliver(SubscriberNotificationMessage {
                template: Some(SubscriberMessageTemplate {
                    email_subject: Some("Bitte bestätigen: {{statusPageName}}".to_string()),
                    template_body:
                        "<p>{{statusPageName}} <a href=\"{{confirmationUrl}}\">ok</a></p>"
                            .to_string(),
                }),
                page_title: "Acme <b>&</b>".to_string(),
                ..email("de")
            })
            .await;
        let logs = store.email_logs.lock().clone();
        let sent = transports.sent.lock().clone();
        assert_eq!(sent.len(), 2, "{logs:?}");
        assert_eq!(sent[0].subject, "Bestätigen Sie Ihr Abonnement von Acme");
        assert!(
            sent[0].body.contains("Abonnement bestätigen"),
            "{}",
            sent[0].body
        );
        assert_eq!(
            logs.first().and_then(|row| row.template_type.as_deref()),
            Some("ConfirmStatusPageSubscription.hbs")
        );
        assert_eq!(sent[1].subject, "Bitte bestätigen: Acme <b>&</b>");
        assert!(
            sent[1].body.contains("<p>Acme &lt;b&gt;&amp;&lt;/b&gt; <a href=\"https://status.acme.test/confirm/1?verification-token=abc\">ok</a></p>"),
            "{}",
            sent[1].body
        );
        assert_eq!(
            logs.get(1).and_then(|row| row.template_type.as_deref()),
            Some("BlankTemplate.hbs")
        );
        // The page's template without a subject of its own: the default, in the language.
        let without_subject = page_template_email(
            &email("fr"),
            &SubscriberMessageTemplate {
                email_subject: None,
                template_body: "x".to_string(),
            },
        );
        assert_eq!(
            without_subject.envelope.subject,
            "Confirmez votre abonnement à Acme"
        );
    }

    /// A transport that holds every email until `gate` lets it go.
    #[derive(Debug)]
    struct HeldTransports {
        gate: Arc<tokio::sync::Notify>,
        sent: Arc<Mutex<Vec<CapturedEmail>>>,
    }

    #[derive(Debug)]
    struct HeldTransport {
        gate: Arc<tokio::sync::Notify>,
        sent: Arc<Mutex<Vec<CapturedEmail>>>,
    }

    #[async_trait]
    impl MailTransport for HeldTransport {
        fn provider_name(&self) -> &'static str {
            "HeldSMTP"
        }

        async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
            self.gate.notified().await;
            self.sent.lock().push(CapturedEmail {
                server_id: None,
                from_email: None,
                to: message.to.clone(),
                subject: message.subject.clone(),
                body: message.html.clone(),
            });
            Ok(Some("held-msg-id".to_string()))
        }
    }

    #[async_trait]
    impl MailTransports for HeldTransports {
        async fn transport(
            &self,
            _server: &EmailServer,
            _timeout: Option<Duration>,
        ) -> Result<Box<dyn MailTransport>, EmailSendError> {
            Ok(Box::new(HeldTransport {
                gate: Arc::clone(&self.gate),
                sent: Arc::clone(&self.sent),
            }))
        }

        fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
            Box::new(HeldTransport {
                gate: Arc::clone(&self.gate),
                sent: Arc::clone(&self.sent),
            })
        }
    }

    /// A live notifier whose mail server holds every email until the returned gate lets it go,
    /// and the emails it took.
    fn held_notifier() -> (
        LiveSubscriberNotifier,
        Arc<tokio::sync::Notify>,
        Arc<Mutex<Vec<CapturedEmail>>>,
    ) {
        let held = held_mail();
        (held.notifier, held.gate, held.sent)
    }

    /// A live notifier whose mail server holds every email until `gate` lets it go, the emails
    /// it took, and the store their logs are written to.
    struct HeldMail {
        notifier: LiveSubscriberNotifier,
        gate: Arc<tokio::sync::Notify>,
        sent: Arc<Mutex<Vec<CapturedEmail>>>,
        store: Arc<CapturingStore>,
    }

    fn held_mail() -> HeldMail {
        let mut smtp_row = Map::new();
        smtp_row.insert("_id".to_string(), json!("smtp-held"));
        smtp_row.insert("hostname".to_string(), json!("smtp.acme.test"));
        smtp_row.insert("port".to_string(), json!(587));
        smtp_row.insert("fromEmail".to_string(), json!("status@acme.test"));
        smtp_row.insert("fromName".to_string(), json!("Acme Status"));
        smtp_row.insert("username".to_string(), json!("status-mailer"));
        smtp_row.insert("password".to_string(), json!("secret-smtp-pass"));
        smtp_row.insert("secure".to_string(), json!(false));
        let store = Arc::new(CapturingStore {
            smtp_row: Some(smtp_row),
            email_logs: Mutex::new(Vec::new()),
        });
        let gate = Arc::new(tokio::sync::Notify::new());
        let sent: Arc<Mutex<Vec<CapturedEmail>>> = Arc::default();
        let transports = Arc::new(HeldTransports {
            gate: Arc::clone(&gate),
            sent: Arc::clone(&sent),
        });
        // The server's own mail settings, for what is sent without the page's SMTP.
        let server_email: std::collections::BTreeMap<String, String> = [
            ("GLOBAL_EMAIL_SERVER_TYPE", "custom-smtp"),
            ("GLOBAL_EMAIL_FROM_EMAIL", "noreply@oneuptime.test"),
            ("GLOBAL_EMAIL_FROM_NAME", "OneUptime"),
            ("GLOBAL_EMAIL_SMTP_HOST", "smtp.oneuptime.test"),
            ("GLOBAL_EMAIL_SMTP_PORT", "587"),
            ("GLOBAL_EMAIL_SMTP_USERNAME", "mailer"),
            ("GLOBAL_EMAIL_SMTP_PASSWORD", "test-password"),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
        let mail_store: Arc<dyn EmailStore> = Arc::<CapturingStore>::clone(&store);
        let mail = Arc::new(MailService::new(
            mail_store,
            transports,
            ou_notifications::email_settings::read_server_email_environment(&server_email),
            EmailRenderSettings::default(),
            "https://oneuptime.test/admin".to_string(),
        ));
        HeldMail {
            notifier: LiveSubscriberNotifier::with_mail_service(mail),
            gate,
            sent,
            store,
        }
    }

    /// Lets the held mail server take its emails, and waits until it took `count`.
    async fn release_and_wait_for(
        gate: &tokio::sync::Notify,
        sent: &Mutex<Vec<CapturedEmail>>,
        count: usize,
    ) -> Vec<CapturedEmail> {
        for _ in 0..100 {
            gate.notify_waiters();
            if sent.lock().len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        sent.lock().clone()
    }

    /// #15827: a visitor's sign-up, confirmation and manage link are answered without waiting
    /// for the message to go out, as Node's routes answered: the notifier hands the message to
    /// a task of its own, which sends it once the mail server takes it.
    #[tokio::test]
    async fn a_subscriber_s_message_is_sent_without_holding_up_its_route() {
        let (notifier, gate, sent) = held_notifier();
        let message = SubscriberNotificationMessage {
            channel: "email".to_string(),
            destination: "lena@example.com".to_string(),
            smtp_config_id: Some("smtp-held".to_string()),
            ..phone_message(SubscriberNotificationKind::Confirmation, "Acme", None)
        };

        // Answered while the mail server still holds the email.
        let answered = tokio::time::timeout(
            Duration::from_secs(2),
            notifier.send_subscriber_message(message),
        )
        .await;
        assert!(answered.is_ok(), "the send waited for the mail server");
        assert!(sent.lock().is_empty());

        // Sent once the mail server takes it.
        let sent = release_and_wait_for(&gate, &sent, 1).await;
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].to, "lena@example.com");
        assert!(sent[0].subject.contains("Acme"), "{}", sent[0].subject);
    }

    /// The team's email about a subscriber it added unsubscribing is sent without holding up
    /// the unsubscribe, as Node's `notifyTeamOfUnsubscribe` sent it (`sendMail(...).catch`).
    #[tokio::test]
    async fn the_team_s_unsubscribe_notice_is_sent_without_holding_up_the_unsubscribe() {
        let (notifier, gate, sent) = held_notifier();
        let notice = team_notice("Email", "lena@example.com", "unsubscribe-link");

        let answered = tokio::time::timeout(
            Duration::from_secs(2),
            notifier.send_team_unsubscribe_notice(notice),
        )
        .await;
        assert!(
            answered.is_ok(),
            "the unsubscribe waited for the mail server"
        );
        assert!(sent.lock().is_empty());

        let sent = release_and_wait_for(&gate, &sent, 1).await;
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].to, "owner@acme.test");
    }

    fn subscriber(id: &str) -> StatusPageSubscriberFull {
        StatusPageSubscriberFull::from_record(StatusPageSubscriberRecord {
            id: id.to_string(),
            status_page_id: "22222222-2222-4222-8222-222222222222".to_string(),
            project_id: "11111111-1111-4111-8111-111111111111".to_string(),
            subscriber_email: None,
            unsubscribe_token: String::new(),
            is_confirmed: true,
            is_unsubscribed: false,
            subscribed_resource_ids: Vec::new(),
        })
    }

    /// #15847: an unsubscribe link's page, and the team's notice, say which subscription it
    /// cancels as Node's `describeContact` did: the channel as the status page reads it, a
    /// phone masked digit by digit, a workspace's name, and a webhook's host, never its URL.
    #[test]
    fn a_subscription_is_described_as_node_described_it() {
        let described = describe_subscriber_contact;
        let email = StatusPageSubscriberFull {
            record: StatusPageSubscriberRecord {
                subscriber_email: Some(" lena@example.com\u{FEFF}".to_string()),
                ..subscriber("1").record
            },
            ..subscriber("1")
        };
        assert_eq!(
            described(&email, true),
            Some(("Email", "lena@example.com".to_string()))
        );

        let phone = StatusPageSubscriberFull {
            subscriber_phone: Some("+1 415 555 0100".to_string()),
            ..subscriber("2")
        };
        assert_eq!(
            described(&phone, true),
            Some((
                "SMS",
                "+\u{2022} \u{2022}\u{2022}\u{2022} \u{2022}\u{2022}\u{2022} 0100".to_string()
            ))
        );
        assert_eq!(
            described(&phone, false),
            Some(("SMS", "+1 415 555 0100".to_string()))
        );
        let short = StatusPageSubscriberFull {
            subscriber_phone: Some("123".to_string()),
            ..subscriber("3")
        };
        assert_eq!(described(&short, true), Some(("SMS", "123".to_string())));

        let slack = StatusPageSubscriberFull {
            slack_incoming_webhook_url: Some("https://hooks.slack.com/services/T/B/x".to_string()),
            ..subscriber("4")
        };
        assert_eq!(described(&slack, true), Some(("Slack", String::new())));
        let slack_named = StatusPageSubscriberFull {
            slack_workspace_name: Some("Acme".to_string()),
            ..subscriber("5")
        };
        assert_eq!(
            described(&slack_named, true),
            Some(("Slack", "Acme".to_string()))
        );
        let teams = StatusPageSubscriberFull {
            microsoft_teams_incoming_webhook_url: Some(
                "https://acme.webhook.office.com/x".to_string(),
            ),
            microsoft_teams_workspace_name: Some("Acme Teams".to_string()),
            ..subscriber("6")
        };
        assert_eq!(
            described(&teams, true),
            Some(("MicrosoftTeams", "Acme Teams".to_string()))
        );

        let webhook = StatusPageSubscriberFull {
            subscriber_webhook: Some(
                "https://user:pass@Hooks.Example.COM:8443/secret-token?x=1".to_string(),
            ),
            ..subscriber("7")
        };
        assert_eq!(
            described(&webhook, true),
            Some(("Webhook", "hooks.example.com".to_string()))
        );
        let not_a_url = StatusPageSubscriberFull {
            subscriber_webhook: Some("hooks.example.com/x".to_string()),
            ..subscriber("8")
        };
        assert_eq!(
            described(&not_a_url, true),
            Some(("Webhook", String::new()))
        );

        assert_eq!(described(&subscriber("9"), true), None);
    }

    fn utc(text: &str) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&chrono::Utc))
            .unwrap_or_default()
    }

    fn team_notice(channel: &str, contact: &str, source: &str) -> TeamUnsubscribeNotice {
        TeamUnsubscribeNotice {
            project_id: "11111111-1111-4111-8111-111111111111".to_string(),
            status_page_id: "22222222-2222-4222-8222-222222222222".to_string(),
            subscriber_id: "33333333-3333-4333-8333-333333333333".to_string(),
            status_page_name: "Acme <Status>".to_string(),
            channel: channel.to_string(),
            contact: contact.to_string(),
            source: source.to_string(),
            recipients: vec![NoticeRecipient {
                user_id: "44444444-4444-4444-8444-444444444444".to_string(),
                email: "owner@acme.test".to_string(),
            }],
            unsubscribed_at: utc("2026-12-19T13:05:00Z"),
            added_by_name: Some("Ann & Bo".to_string()),
            added_at: Some(utc("2026-11-02T08:30:00Z")),
            subscriber_list_url:
                "https://oneuptime.test/dashboard/p/status-pages/s/subscribers?channel=sms"
                    .to_string(),
        }
    }

    /// #15845: the team's email about a subscriber it added unsubscribing says what Node's
    /// `StatusPageSubscriberUnsubscribeNotice.build` said, every value in it escaped.
    #[test]
    fn the_team_is_told_in_node_s_words() {
        let (subject, message) = team_unsubscribe_notice_email(&team_notice(
            "SMS",
            "+1 415 555 0100",
            "unsubscribe-link",
        ));
        assert_eq!(
            subject,
            "A subscriber your team added unsubscribed from Acme <Status>"
        );
        assert_eq!(
            message,
            concat!(
                "<p>The SMS subscriber <strong>+1 415 555 0100</strong> unsubscribed from the status page <strong>Acme &lt;Status&gt;</strong> using the unsubscribe link in a notification, at Dec 19, 2026, 13:05 UTC. It will not receive this page's notifications any more.</p>",
                "<p>Ann &amp; Bo added this subscriber on Nov 2, 2026, 08:30 UTC. Anyone who reads a shared address, such as a mailing list, can unsubscribe it for everyone who reads it. If that is what happened, add it back or add the people who still need these notifications.</p>",
                "<p>You are receiving this because you own this status page or added this subscriber. <a href=\"https://oneuptime.test/dashboard/p/status-pages/s/subscribers?channel=sms\">View the status page's subscribers</a>.</p>",
            )
        );

        // A subscriber with no contact on its channel, cancelled on the page, by someone unknown.
        let (_, message) = team_unsubscribe_notice_email(&TeamUnsubscribeNotice {
            added_by_name: Some("  ".to_string()),
            added_at: None,
            ..team_notice("Slack", "", "manage-subscription")
        });
        assert!(
            message.starts_with(
                "<p>A Slack subscriber unsubscribed from the status page <strong>Acme &lt;Status&gt;</strong> on the status page's Update Subscription page, at Dec 19, 2026, 13:05 UTC."
            ),
            "{message}"
        );
        assert!(
            message.contains("<p>Someone on your team added this subscriber. Anyone"),
            "{message}"
        );
    }

    /// #15845: the notice is the `SimpleMessage` email, to each teammate with their user id.
    #[tokio::test]
    async fn the_team_s_notice_is_a_simple_message_to_each_teammate() {
        let HeldMail {
            notifier,
            gate,
            sent,
            store,
        } = held_mail();
        let notice = TeamUnsubscribeNotice {
            recipients: vec![
                NoticeRecipient {
                    user_id: "44444444-4444-4444-8444-444444444444".to_string(),
                    email: "owner@acme.test".to_string(),
                },
                NoticeRecipient {
                    user_id: "55555555-5555-4555-8555-555555555555".to_string(),
                    email: "adder@acme.test".to_string(),
                },
            ],
            ..team_notice("Email", "lena@example.com", "unsubscribe-link")
        };
        notifier.send_team_unsubscribe_notice(notice).await;
        let sent = release_and_wait_for(&gate, &sent, 2).await;
        let to: Vec<&str> = sent.iter().map(|email| email.to.as_str()).collect();
        assert_eq!(to, vec!["owner@acme.test", "adder@acme.test"]);
        assert!(sent
            .iter()
            .all(|email| email.subject
                == "A subscriber your team added unsubscribed from Acme <Status>"));
        assert!(
            sent[0]
                .body
                .contains("The email subscriber <strong>lena@example.com</strong>"),
            "{}",
            sent[0].body
        );
        // Each email's log is written once its mail server took it.
        for _ in 0..100 {
            if store.email_logs.lock().len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let logs = store.email_logs.lock().clone();
        assert_eq!(logs.len(), 2, "{logs:?}");
        assert!(logs
            .iter()
            .all(|row| row.template_type.as_deref() == Some("SimpleMessage.hbs")));
    }
}
