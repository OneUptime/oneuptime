//! Live [`NotificationDispatcher`] over PostgreSQL, `ou-notifications` transports,
//! `ou-http-kit` SSRF/DNS-pinning guards, and RFC 5545 iCalendar parsing.
//!
//! Dispatches on-call pages (`dispatch_page`), on-call setup reminders
//! (`dispatch_setup_reminder`), and external holiday calendar refreshes
//! (`refresh_holiday_calendar`).

use crate::call_keypad::{sign_keypad_token as sign_on_call_keypad_jwt, CallKeypadPrompt};
use crate::escalation::ON_CALL_PAGE_SENT_STATUS_MESSAGE;
use crate::page_links::{
    acknowledge_page_url, call_gather_input_url, pass_on_page_url, short_link_url,
    sign_page_link_token,
};
use crate::paging_feed::PagingFeed;
use crate::policy_runs::in_flight::level_in_flight;
use crate::schedule_math::HolidayDates;
use crate::state::{
    DispatchPageOutcome, DomainError, HolidayCalendarRecord, NotificationDispatcher,
    SETUP_REMINDER_NOT_SENT_MESSAGE,
};
use crate::twilio::TwilioAccountSource;
use async_trait::async_trait;
#[cfg(test)]
use base64::engine::general_purpose::{STANDARD as B64_STANDARD, URL_SAFE, URL_SAFE_NO_PAD};
#[cfg(test)]
use base64::Engine;
use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc, Weekday};
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_pg::enterprise_features::{
    custom_channels_are_active, CommunityEditionFeatures, EnterpriseFeatures,
};
use ou_db_pg::milestones::ProjectMilestones;
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessaging, WorkspaceRecord,
};
use ou_delivery_ledger::timing::{self, PageStartMoment, ScheduledSendMoment};
use ou_delivery_ledger::{CustomChannelIdentity, DeliveryChannel, DeliveryDispatch};
use ou_http_kit::ssrf::{PinnedDnsResolver, SsrfError, SsrfPolicy};
use ou_i18n::{to_supported_language, DEFAULT_LANGUAGE};
use ou_notifications::custom_channel::ssrf_policy_from_webhook_env;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{
    EmailSendError, EmailSendOptions, MailService, OutgoingEmail,
};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::{
    ExpoPushClient, PushDeliveryLevel, TelegramClient, WhatsAppClient,
};
use ou_notifications::push_support::{
    build_expo_push_client, classify_push_device_type, deactivate_gone_push_device,
    enqueue_pending_expo_push_receipts, load_or_create_vapid_keys_with_pool, push_failure_reason,
    push_provider, send_push_to_device, DevicePushMessage, PendingExpoPushReceipt,
    PushTransportKind, DEFAULT_VAPID_SUBJECT,
};
use ou_notifications::rules::{
    choose_fallback_methods, is_method_eligible_for_delivery, is_opted_out, FallbackChannelPolicy,
    NotificationChannel, UserNotificationMethod, UserOnCallPageStatus, UserRuleEvaluationPolicy,
    WorkspacePlatform, FALLBACK_CLAIM_KEY,
};
use ou_notifications::sending_health::{
    record_server_sending_outcome, ServerSendingChannel, ServerSendingOutcome,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::telephony_config::load_server_telephony_config_with_pool;
use ou_notifications::voice_sms::{get_call_voice_for_language, get_spoken_call_voice, TwimlStep};
use ou_notifications::whatsapp_templates::{build_on_call_whatsapp_page, WhatsAppTemplateId};
use ou_runtime::app_metrics::notification::{PageStartKind, SendSchedule, TriggerType};
use ou_workers::user_notifications::{
    record_timeline_send_result_from, ChannelDispatcher, NotificationAbout, SendResultObserver,
};
use rand::Rng;
use serde_json::{json, Map};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use url::Url;
use uuid::Uuid;

type UserPushRow = (
    Uuid,
    String,
    String,
    Option<String>,
    bool,
    bool,
    Option<String>,
    Option<i32>,
);
type ExecutionMetaRow = (Option<i32>, Option<String>, bool, Option<Uuid>);

struct PushLogEntry<'a> {
    title: &'a str,
    body: &'a str,
    device_type: Option<&'a str>,
    device_name: Option<&'a str>,
    log_status: &'a str,
    status_message: &'a str,
    about: &'a NotificationAbout,
}

/// Prefix of values encrypted by OneUptime (`ENCRYPTED_VALUE_PREFIX`).
const ENCRYPTED_VALUE_PREFIX: &str = "U2FsdGVkX1";

/// Maximum external holiday calendar payload size: 5 MiB (`EXTERNAL_CALENDAR_MAX_BYTES`).
pub const MAX_HOLIDAY_CALENDAR_BYTES: usize = 5 * 1024 * 1024;

/// Maximum redirects followed while fetching an external calendar (`EXTERNAL_CALENDAR_MAX_REDIRECTS`).
pub const MAX_HOLIDAY_CALENDAR_REDIRECTS: usize = 3;

/// Maximum length of an external calendar URL (`EXTERNAL_CALENDAR_MAX_LINK_LENGTH`).
pub const MAX_EXTERNAL_CALENDAR_LINK_LENGTH: usize = 2048;

/// Longest single holiday span in days (`HOLIDAY_MAX_LENGTH_IN_DAYS`).
pub const HOLIDAY_MAX_LENGTH_IN_DAYS: i64 = 366;

/// Maximum holidays retained per calendar (`HOLIDAYS_PER_CALENDAR`).
pub const HOLIDAYS_PER_CALENDAR: usize = 1000;

/// Days in the past for recurring calendar expansion (`EXTERNAL_CALENDAR_PAST_DAYS`).
pub const EXTERNAL_CALENDAR_PAST_DAYS: i64 = 90;

/// Days in the future for recurring calendar expansion (`EXTERNAL_CALENDAR_FUTURE_DAYS`).
pub const EXTERNAL_CALENDAR_FUTURE_DAYS: i64 = 365;

/// Recurrence step limits (`EXTERNAL_CALENDAR_MAX_RECURRENCE_STEPS*`).
const MAX_RECURRENCE_STEPS_PER_EVENT: usize = 50_000;
const MAX_RECURRENCE_STEPS_TOTAL: usize = 200_000;

/// Timeout for fetching an external holiday calendar link (`EXTERNAL_CALENDAR_FETCH_TIMEOUT_IN_MS`).
const HOLIDAY_CALENDAR_FETCH_TIMEOUT: StdDuration = StdDuration::from_secs(20);

/// Default name for a holiday whose VEVENT has no SUMMARY (`HOLIDAY_DEFAULT_NAME`).
const HOLIDAY_DEFAULT_NAME: &str = "Holiday";

/// Structured error codes shared with the Dashboard's `HolidayCalendarStatus.ts`
/// (`ExternalCalendarReadError`, `#14417` Finding 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalCalendarReadError {
    /// HTTP 404 or 410.
    NotFound,
    /// HTTP 401 or 403.
    AccessDenied,
    /// Any other non-2xx HTTP status.
    ServerError,
    /// DNS or transport failure.
    Unreachable,
    /// Blocked by SSRF policy or invalid URL scheme.
    NotAllowed,
    /// Request timed out.
    Timeout,
    /// Payload exceeded 5 MiB.
    TooLarge,
    /// Exceeded 3 redirects.
    TooManyRedirects,
    /// Not a valid iCalendar payload.
    NotACalendar,
    /// Recurrence expansion exceeded step budget.
    TooComplex,
}

impl ExternalCalendarReadError {
    /// Canonical string code expected by Dashboard `HolidayCalendarStatus.ts`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "NotFound",
            Self::AccessDenied => "AccessDenied",
            Self::ServerError => "ServerError",
            Self::Unreachable => "Unreachable",
            Self::NotAllowed => "NotAllowed",
            Self::Timeout => "Timeout",
            Self::TooLarge => "TooLarge",
            Self::TooManyRedirects => "TooManyRedirects",
            Self::NotACalendar => "NotACalendar",
            Self::TooComplex => "TooComplex",
        }
    }

    /// Parses an exact error code string.
    pub fn from_code(raw: &str) -> Option<Self> {
        match raw.trim() {
            "NotFound" => Some(Self::NotFound),
            "AccessDenied" => Some(Self::AccessDenied),
            "ServerError" => Some(Self::ServerError),
            "Unreachable" => Some(Self::Unreachable),
            "NotAllowed" => Some(Self::NotAllowed),
            "Timeout" => Some(Self::Timeout),
            "TooLarge" => Some(Self::TooLarge),
            "TooManyRedirects" => Some(Self::TooManyRedirects),
            "NotACalendar" => Some(Self::NotACalendar),
            "TooComplex" => Some(Self::TooComplex),
            _ => None,
        }
    }
}

/// Encodes `(error_code, http_status)` inside a `DomainError` message so callers of the
/// `NotificationDispatcher::refresh_holiday_calendar` trait can recover both without breaking
/// the trait signature.
fn encode_calendar_read_error(
    code: ExternalCalendarReadError,
    http_status: Option<u16>,
) -> DomainError {
    let text = match http_status {
        Some(status) => format!("{}:{status}", code.as_str()),
        None => code.as_str().to_string(),
    };
    match code {
        ExternalCalendarReadError::NotAllowed
        | ExternalCalendarReadError::TooLarge
        | ExternalCalendarReadError::NotACalendar
        | ExternalCalendarReadError::TooComplex => DomainError::BadData(text),
        _ => DomainError::ServiceUnavailable(text),
    }
}

/// Decodes a `DomainError` returned by `refresh_holiday_calendar` into the exact
/// `ExternalCalendarReadError` code string and optional HTTP status (`#14417` Finding 2).
pub fn parse_calendar_read_error(err: &DomainError) -> (ExternalCalendarReadError, Option<u16>) {
    let msg = err.to_string();
    let trimmed = msg.trim();
    if let Some((code_part, status_part)) = trimmed.split_once(':') {
        if let Some(code) = ExternalCalendarReadError::from_code(code_part) {
            let status = status_part.trim().parse::<u16>().ok();
            return (code, status);
        }
    }
    if let Some(code) = ExternalCalendarReadError::from_code(trimmed) {
        return (code, None);
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("404") || lower.contains("410") {
        return (
            ExternalCalendarReadError::NotFound,
            Some(if lower.contains("410") { 410 } else { 404 }),
        );
    }
    if lower.contains("401") || lower.contains("403") {
        return (
            ExternalCalendarReadError::AccessDenied,
            Some(if lower.contains("401") { 401 } else { 403 }),
        );
    }
    if lower.contains("timeout") || lower.contains("timed out") {
        return (ExternalCalendarReadError::Timeout, None);
    }
    if lower.contains("redirect") {
        return (ExternalCalendarReadError::TooManyRedirects, None);
    }
    if lower.contains("size limit") || lower.contains("too large") {
        return (ExternalCalendarReadError::TooLarge, None);
    }
    if lower.contains("blocked") || lower.contains("not allowed") || lower.contains("disallowed") {
        return (ExternalCalendarReadError::NotAllowed, None);
    }
    if lower.contains("vcalendar") || lower.contains("icalendar") {
        return (ExternalCalendarReadError::NotACalendar, None);
    }
    if lower.contains("complex") || lower.contains("budget") {
        return (ExternalCalendarReadError::TooComplex, None);
    }
    if lower.contains("http ") {
        let status = trimmed
            .split_whitespace()
            .find_map(|tok| tok.trim_end_matches('.').parse::<u16>().ok())
            .filter(|&s| (100..600).contains(&s));
        return (ExternalCalendarReadError::ServerError, status);
    }
    (ExternalCalendarReadError::Unreachable, None)
}

/// Normalizes an external `.ics` calendar URL exactly like Node's
/// `normalizeExternalCalendarLink`: trims whitespace, enforces 2,048-char limit, rewrites
/// `webcal://` and `webcals://` to `https://`, requires `http://` or `https://` with a host,
/// and drops any URL fragment (`#14417` Finding 4).
pub fn normalize_external_calendar_link(value: &str) -> Result<(String, String), &'static str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("Enter the calendar's link.");
    }
    if trimmed.chars().count() > MAX_EXTERNAL_CALENDAR_LINK_LENGTH {
        return Err("The link is longer than 2,048 characters.");
    }
    let rewritten = if let Some(rest) = trimmed
        .strip_prefix("webcal://")
        .or_else(|| trimmed.strip_prefix("WEBCAL://"))
        .or_else(|| trimmed.strip_prefix("webcals://"))
        .or_else(|| trimmed.strip_prefix("WEBCALS://"))
    {
        format!("https://{rest}")
    } else if let Some((scheme, rest)) = trimmed.split_once("://") {
        if scheme.eq_ignore_ascii_case("webcal") || scheme.eq_ignore_ascii_case("webcals") {
            format!("https://{rest}")
        } else {
            trimmed.to_string()
        }
    } else {
        trimmed.to_string()
    };
    let mut parsed = Url::parse(&rewritten).map_err(|_| {
        "This is not a link. Copy the calendar's iCalendar (.ics) address, starting with https:// or webcal://."
    })?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return Err("The link must start with https://, http:// or webcal://.");
    }
    let host = parsed
        .host_str()
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .ok_or("This is not a link. Copy the calendar's iCalendar (.ics) address, starting with https:// or webcal://.")?
        .to_ascii_lowercase();
    let host = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    };
    parsed.set_fragment(None);
    Ok((parsed.to_string(), host))
}

/// Subject used when sending an on-call setup reminder email.
pub const SETUP_REMINDER_SUBJECT: &str = "Finish setting up your on-call notifications";

/// Default Slack Web API base URL.
const DEFAULT_SLACK_API_BASE_URL: &str = "https://slack.com/api";

/// The four page rule types evaluated for on-call paging.
const PAGE_RULE_TYPES: [&str; 4] = [
    "When incident on-call policy is executed",
    "When incident episode on-call policy is executed",
    "When alert on-call policy is executed",
    "When alert episode on-call policy is executed",
];

/// GlobalConfig singleton row ID (`ObjectID.getZeroObjectID()`).
const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// Live [`NotificationDispatcher`] backed by PostgreSQL and `ou-notifications` transports.
#[derive(Clone)]
pub struct LiveNotificationDispatcher {
    pool: PgPool,
    mail_service: Option<Arc<MailService>>,
    twilio_accounts: Arc<dyn TwilioAccountSource>,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    expo_push_client: ExpoPushClient,
    expo_push_client_overridden: bool,
    telegram_client: TelegramClient,
    whatsapp_client: WhatsAppClient,
    slack_client: SlackClient,
    teams_client: MicrosoftTeamsClient,
    twilio_base_url: Option<String>,
    /// The policy a test set for pages to webhooks, custom channels and browsers; `None` for
    /// the server's own ([`Self::effective_webhook_ssrf_policy`]).
    webhook_ssrf_policy: Option<SsrfPolicy>,
    calendar_ssrf_policy: SsrfPolicy,
    calendar_ssrf_policy_overridden: bool,
    http_client: reqwest::Client,
    billing_enabled: bool,
    public_base_url: String,
    signing_key: String,
    env: Option<EnvSource>,
    cache: Option<Arc<dyn CacheBackend>>,
    paging_feed: Option<PagingFeed>,
    enterprise_features: Arc<dyn EnterpriseFeatures>,
    /// What adds the person a page reaches to the channels of the record it pages for; none,
    /// and nobody is added.
    workspace_messaging: Option<Arc<dyn WorkspaceMessaging>>,
    milestones: Option<Arc<ProjectMilestones>>,
}

/// Tells the feed of a run's pages of each send result a [`ChannelDispatcher`] writes.
#[derive(Debug)]
struct FeedOfSendResults(PagingFeed);

#[async_trait]
impl SendResultObserver for FeedOfSendResults {
    async fn send_result_written(&self, timeline_id: Uuid, status: &str, status_before: &str) {
        self.0
            .notification_status_written(timeline_id, status, Some(status_before))
            .await;
    }
}

impl fmt::Debug for LiveNotificationDispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveNotificationDispatcher")
            .field("has_mail_service", &self.mail_service.is_some())
            .field("twilio_accounts", &self.twilio_accounts)
            .field("webhook_ssrf_policy", &self.webhook_ssrf_policy)
            .field("calendar_ssrf_policy", &self.calendar_ssrf_policy)
            .field("enterprise_features", &self.enterprise_features)
            .finish_non_exhaustive()
    }
}

impl LiveNotificationDispatcher {
    /// Creates a new live notification dispatcher over `pool`, optional `mail_service`,
    /// `twilio_accounts`, and the installation's encryption secret(s).
    pub fn new(
        pool: PgPool,
        mail_service: Option<Arc<MailService>>,
        twilio_accounts: Arc<dyn TwilioAccountSource>,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        let http_client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(HOLIDAY_CALENDAR_FETCH_TIMEOUT)
            .build()
            .unwrap_or_else(|_| {
                ou_http_kit::trusting_process_roots(reqwest::Client::builder())
                    .build()
                    .unwrap_or_default()
            });
        let enc = encryption_secret.into();
        let signing_key = enc.clone();
        let (default_expo_client, _, _) = build_expo_push_client(None, None);
        Self {
            pool,
            mail_service,
            twilio_accounts,
            encryption_secret: enc,
            previous_encryption_secret: previous_encryption_secret.filter(|s| !s.is_empty()),
            expo_push_client: default_expo_client,
            expo_push_client_overridden: false,
            telegram_client: TelegramClient::default(),
            whatsapp_client: WhatsAppClient::default(),
            slack_client: SlackClient::new(DEFAULT_SLACK_API_BASE_URL, true),
            teams_client: MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, true),
            twilio_base_url: None,
            webhook_ssrf_policy: None,
            calendar_ssrf_policy: SsrfPolicy::default(),
            calendar_ssrf_policy_overridden: false,
            http_client,
            billing_enabled: false,
            public_base_url: "http://localhost".to_string(),
            signing_key,
            env: None,
            cache: None,
            paging_feed: None,
            enterprise_features: Arc::new(CommunityEditionFeatures),
            workspace_messaging: None,
            milestones: None,
        }
    }

    /// Wires a shared [`ProjectMilestones`] recorder to its `ChannelDispatcher` (`#14805`).
    #[must_use]
    pub fn with_milestones(mut self, milestones: Arc<ProjectMilestones>) -> Self {
        self.milestones = Some(milestones);
        self
    }

    /// Asks `features` which Enterprise features work now: a page goes to a custom channel only
    /// while custom channels are active. Without it, none is, as on the Community Edition.
    pub fn with_enterprise_features(mut self, features: Arc<dyn EnterpriseFeatures>) -> Self {
        self.enterprise_features = features;
        self
    }

    /// Adds the person each page reaches to the Slack, Microsoft Teams, Mattermost and Matrix
    /// channels of the record it pages for whose rules add on-call responders, through
    /// `messaging` (`runWorkspaceRulesForOnCallNotification`).
    pub fn with_workspace_messaging(mut self, messaging: Arc<dyn WorkspaceMessaging>) -> Self {
        self.workspace_messaging = Some(messaging);
        self
    }

    /// What this dispatcher tells of the steps and notifications it writes, when it tells.
    pub fn paging_feed(&self) -> Option<&PagingFeed> {
        self.paging_feed.as_ref()
    }

    /// Tells `feed` of each notification of a page this dispatcher writes and of what became
    /// of it, and of each step it marks sent, as the tables' hooks tell of a write through the
    /// records' service ([`crate::paging_feed`]).
    pub fn with_paging_feed(mut self, feed: PagingFeed) -> Self {
        self.paging_feed = Some(feed);
        self
    }

    /// Configures a shared cache (Valkey) used to enqueue pending Expo push receipts (`#14453`).
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Configures the server environment (`config.env`) used for telephony provider settings
    /// (`GLOBAL_TWILIO_*`, `SMS_DEFAULT_COST_IN_CENTS`, etc.).
    pub fn with_env(mut self, env: EnvSource) -> Self {
        self.env = Some(env);
        self
    }

    /// Configures whether messaging balance billing is enforced (`BILLING_ENABLED`).
    pub fn with_billing_enabled(mut self, enabled: bool) -> Self {
        self.billing_enabled = enabled;
        self
    }

    /// Configures the public installation base URL used in signed acknowledge/escalate links.
    pub fn with_public_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.public_base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    /// Configures the token signing key used for `pageToken` and call `keypadToken`.
    pub fn with_signing_key(mut self, key: impl Into<String>) -> Self {
        self.signing_key = key.into();
        self
    }

    async fn build_channel_dispatcher(&self) -> ChannelDispatcher {
        let mut env = self
            .env
            .clone()
            .unwrap_or_else(|| EnvSource::from_process_env().unwrap_or_default());
        if !self.encryption_secret.is_empty() {
            env.set("ENCRYPTION_SECRET", self.encryption_secret.clone());
        }
        if let Some(ref prev) = self.previous_encryption_secret {
            env.set("ENCRYPTION_SECRET_PREVIOUS", prev.clone());
        }
        if let Some(account) = self.twilio_accounts.server_account().await {
            if env.get_non_empty("GLOBAL_TWILIO_ACCOUNT_SID").is_none() {
                env.set("GLOBAL_TWILIO_ACCOUNT_SID", account.account_sid);
            }
            if env.get_non_empty("GLOBAL_TWILIO_AUTH_TOKEN").is_none() {
                env.set("GLOBAL_TWILIO_AUTH_TOKEN", account.auth_token);
            }
        }
        // Resolve server telephony/messaging settings (environment first, falling back to
        // GlobalConfig with decryption, `#14454` Finding 3).
        let server_cfg = load_server_telephony_config_with_pool(
            &self.pool,
            &|k| env.get(k).map(str::to_owned),
            |raw| self.decrypt_secret(raw),
        )
        .await;
        if let Some(tw) = server_cfg.twilio {
            if env.get_non_empty("GLOBAL_TWILIO_ACCOUNT_SID").is_none() {
                env.set("GLOBAL_TWILIO_ACCOUNT_SID", tw.account_sid);
            }
            if env.get_non_empty("GLOBAL_TWILIO_AUTH_TOKEN").is_none() {
                env.set("GLOBAL_TWILIO_AUTH_TOKEN", tw.auth_token);
            }
            if env
                .get_non_empty("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER")
                .is_none()
                && !tw.primary_phone_number.is_empty()
            {
                env.set(
                    "GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER",
                    tw.primary_phone_number,
                );
            }
            if env
                .get_non_empty("GLOBAL_TWILIO_SMS_PHONE_NUMBERS")
                .is_none()
            {
                if !tw.sms_phone_numbers.is_empty() {
                    env.set(
                        "GLOBAL_TWILIO_SMS_PHONE_NUMBERS",
                        tw.sms_phone_numbers.join(","),
                    );
                } else if !tw.secondary_phone_numbers.is_empty() {
                    env.set(
                        "GLOBAL_TWILIO_SMS_PHONE_NUMBERS",
                        tw.secondary_phone_numbers.join(","),
                    );
                }
            }
            if env.get_non_empty("GLOBAL_TWILIO_USED_FOR").is_none() && !tw.used_for.is_empty() {
                env.set("GLOBAL_TWILIO_USED_FOR", tw.used_for);
            }
            if env.get_non_empty("GLOBAL_TWILIO_CALL_VOICE").is_none() {
                if let Some(voice) = tw.call_voice {
                    env.set("GLOBAL_TWILIO_CALL_VOICE", voice);
                }
            }
        }
        let mut dispatcher = ChannelDispatcher::new(
            self.pool.clone(),
            self.mail_service.clone(),
            &env,
            self.billing_enabled,
            self.public_base_url.clone(),
        )
        .with_telegram_client(self.telegram_client.clone())
        .with_whatsapp_client(self.whatsapp_client.clone())
        .with_slack_client(self.slack_client.clone())
        .with_teams_client(self.teams_client.clone())
        .with_ssrf_policy(self.effective_webhook_ssrf_policy(&env))
        .with_enterprise_features(Arc::clone(&self.enterprise_features));
        if self.expo_push_client_overridden {
            dispatcher = dispatcher.with_expo_push_client(self.expo_push_client.clone());
        }
        if let Some(ref cache) = self.cache {
            dispatcher = dispatcher.with_cache(Arc::clone(cache));
        }
        if let Some(ref milestones) = self.milestones {
            dispatcher = dispatcher.with_milestones(Arc::clone(milestones));
        }
        if let Some(ref base) = self.twilio_base_url {
            dispatcher = dispatcher.with_twilio_base_url(base.clone());
        }
        if let Some(feed) = &self.paging_feed {
            dispatcher =
                dispatcher.with_send_result_observer(Arc::new(FeedOfSendResults(feed.clone())));
        }
        dispatcher
    }

    /// Overrides the SSRF policy used when fetching external holiday calendars (e.g., to
    /// allow loopback test servers).
    pub fn with_calendar_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.calendar_ssrf_policy = policy;
        self.calendar_ssrf_policy_overridden = true;
        self
    }

    /// Resolves the effective token signing key matching `ou-app/src/keys.rs`: uses
    /// `self.signing_key` when it is non-empty and not a shipped insecure placeholder; otherwise
    /// reads the persisted installation signing key from `"InstanceTokenSigningKey"` (`#14415`).
    async fn resolve_signing_key(&self) -> String {
        if !self.signing_key.is_empty()
            && !ou_crypto::is_encryption_secret_insecure(Some(&self.signing_key))
        {
            return self.signing_key.clone();
        }
        let stored: Option<String> = sqlx::query_scalar(
            r#"SELECT "signingKey" FROM "InstanceTokenSigningKey"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        if let Some(key) = stored.filter(|k| !k.trim().is_empty()) {
            return key;
        }
        self.signing_key.clone()
    }

    /// Creates a `ShortLink` row pointing to `target_url` and returns `{base}/l/{shortId}`,
    /// falling back to `target_url` if the short link cannot be stored.
    async fn create_short_link(&self, target_url: &str) -> String {
        const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        let short_id: String = {
            let mut rng = rand::thread_rng();
            (0..8)
                .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
                .collect()
        };
        let inserted = sqlx::query(
            r#"INSERT INTO "ShortLink" ("_id", "shortId", "link", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 1, 'System', now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(&short_id)
        .bind(target_url)
        .execute(&self.pool)
        .await;
        if inserted.is_ok() {
            short_link_url(&self.public_base_url, &short_id)
        } else {
            target_url.to_string()
        }
    }

    /// Resolves the effective calendar SSRF policy: on self-hosted installations
    /// (`!self.billing_enabled`) where no explicit policy override was supplied, allows private
    /// RFC1918 LAN addresses while still forbidding loopback, link-local, and cloud IMDS
    /// (`DataSourceEgressGuard`, `#14417` Finding 2).
    fn effective_calendar_ssrf_policy(&self) -> SsrfPolicy {
        if self.calendar_ssrf_policy_overridden {
            return self.calendar_ssrf_policy.clone();
        }
        let mut policy = self.calendar_ssrf_policy.clone();
        if !self.billing_enabled {
            policy.allow_private_networks = true;
        }
        policy
    }

    /// Overrides the SSRF policy used when delivering user/custom webhooks.
    pub fn with_webhook_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.webhook_ssrf_policy = Some(policy);
        self
    }

    /// What a page to a person's webhook, a custom channel or a browser may reach: the server's
    /// own `ALLOW_PRIVATE_NETWORK_WEBHOOKS` and `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` (`env`), as
    /// every other webhook the server sends reads them and Node's on-call pages did, unless a
    /// test set one ([`Self::with_webhook_ssrf_policy`]).
    fn effective_webhook_ssrf_policy(&self, env: &EnvSource) -> SsrfPolicy {
        match &self.webhook_ssrf_policy {
            Some(policy) => policy.clone(),
            None => ssrf_policy_from_webhook_env(
                env.get_non_empty("ALLOW_PRIVATE_NETWORK_WEBHOOKS")
                    .as_deref(),
                env.get_non_empty("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST")
                    .as_deref(),
            ),
        }
    }

    /// Overrides the Expo Push client (e.g., pointing at a local mock server in tests).
    pub fn with_expo_push_client(mut self, client: ExpoPushClient) -> Self {
        self.expo_push_client = client;
        self.expo_push_client_overridden = true;
        self
    }

    /// Overrides the Telegram client.
    pub fn with_telegram_client(mut self, client: TelegramClient) -> Self {
        self.telegram_client = client;
        self
    }

    /// Overrides the WhatsApp client.
    pub fn with_whatsapp_client(mut self, client: WhatsAppClient) -> Self {
        self.whatsapp_client = client;
        self
    }

    /// Overrides the Slack client.
    pub fn with_slack_client(mut self, client: SlackClient) -> Self {
        self.slack_client = client;
        self
    }

    /// Overrides the Microsoft Teams client.
    pub fn with_teams_client(mut self, client: MicrosoftTeamsClient) -> Self {
        self.teams_client = client;
        self
    }

    /// Overrides the Twilio API base URL (e.g., for mock servers in tests).
    pub fn with_twilio_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.twilio_base_url = Some(base_url.into());
        self
    }

    /// A value a column keeps encrypted at rest, as its readers see it; `None` when it is blank,
    /// or cannot be read with this server's secrets.
    fn decrypt_secret(&self, stored: Option<String>) -> Option<String> {
        ou_crypto::read_stored_value(
            stored?.trim(),
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
        .filter(|read| !read.trim().is_empty())
    }

    /// Loads eligible personal methods (plus enabled `pageEveryoneByDefault` custom channels)
    /// for `(project_id, user_id)` in fallback priority order.
    async fn load_user_methods(
        &self,
        project_id: Uuid,
        user_id: Uuid,
        policy: UserRuleEvaluationPolicy,
    ) -> Result<Vec<DispatchTargetMethod>, DomainError> {
        let mut out = Vec::new();

        // Push (includes criticalAlertSound, criticalAlertVolume, deviceName for #14415 Finding 3)
        let pushes: Vec<UserPushRow> = sqlx::query_as(
            r#"SELECT "_id", "deviceToken", "deviceType", "deviceName", "isVerified",
                          "isCriticalAlertEnabled", "criticalAlertSound", "criticalAlertVolume"
                   FROM "UserPush"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
                   ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_unavailable)?;
        for (id, token, device_type, device_name, is_verified, is_critical, sound, volume) in pushes
        {
            let method = UserNotificationMethod {
                id: id.to_string(),
                project_id: project_id.to_string(),
                user_id: user_id.to_string(),
                channel: NotificationChannel::Push,
                destination: token.clone(),
                is_verified,
                added_by_admin: false,
                is_critical_alert_enabled: is_critical,
            };
            if is_method_eligible_for_delivery(&method, policy) {
                out.push(DispatchTargetMethod {
                    channel: DispatchChannel::Push,
                    method_id: id,
                    destination: token,
                    extra: Some(device_type),
                    device_name,
                    custom_channel_name: None,
                    secret: None,
                    is_critical,
                    critical_sound: sound.filter(|s| !s.trim().is_empty()),
                    critical_volume: volume.map(|v| v.clamp(0, 100) as u8),
                    is_verified,
                    added_by_admin: false,
                });
            }
        }

        // Email
        let emails: Vec<(Uuid, String, bool, bool)> = sqlx::query_as(
            r#"SELECT "_id", "email", "isVerified", "isAddedByAdmin"
               FROM "UserEmail"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_unavailable)?;
        for (id, addr, is_verified, added_by_admin) in emails {
            let method = UserNotificationMethod {
                id: id.to_string(),
                project_id: project_id.to_string(),
                user_id: user_id.to_string(),
                channel: NotificationChannel::Email,
                destination: addr.clone(),
                is_verified,
                added_by_admin,
                is_critical_alert_enabled: false,
            };
            if is_method_eligible_for_delivery(&method, policy) {
                out.push(DispatchTargetMethod {
                    channel: DispatchChannel::Email,
                    method_id: id,
                    destination: addr,
                    extra: None,
                    device_name: None,
                    custom_channel_name: None,
                    secret: None,
                    is_critical: false,
                    critical_sound: None,
                    critical_volume: None,
                    is_verified,
                    added_by_admin,
                });
            }
        }

        // Slack
        let slacks: Vec<(Uuid, Option<String>, bool)> = sqlx::query_as(
            r#"SELECT "_id", "slackUserId", "isVerified"
               FROM "UserSlack"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_unavailable)?;
        for (id, slack_uid, is_verified) in slacks {
            let Some(slack_uid) = slack_uid.filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let method = UserNotificationMethod {
                id: id.to_string(),
                project_id: project_id.to_string(),
                user_id: user_id.to_string(),
                channel: NotificationChannel::Slack,
                destination: slack_uid.clone(),
                is_verified,
                added_by_admin: false,
                is_critical_alert_enabled: false,
            };
            if is_method_eligible_for_delivery(&method, policy) {
                out.push(DispatchTargetMethod {
                    channel: DispatchChannel::Slack,
                    method_id: id,
                    destination: slack_uid,
                    extra: None,
                    device_name: None,
                    custom_channel_name: None,
                    secret: None,
                    is_critical: false,
                    critical_sound: None,
                    critical_volume: None,
                    is_verified,
                    added_by_admin: false,
                });
            }
        }

        // Microsoft Teams
        let teams: Vec<(Uuid, Option<String>, bool)> = sqlx::query_as(
            r#"SELECT "_id", "microsoftTeamsUserId", "isVerified"
               FROM "UserMicrosoftTeams"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_unavailable)?;
        for (id, teams_uid, is_verified) in teams {
            let Some(teams_uid) = teams_uid.filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let method = UserNotificationMethod {
                id: id.to_string(),
                project_id: project_id.to_string(),
                user_id: user_id.to_string(),
                channel: NotificationChannel::MicrosoftTeams,
                destination: teams_uid.clone(),
                is_verified,
                added_by_admin: false,
                is_critical_alert_enabled: false,
            };
            if is_method_eligible_for_delivery(&method, policy) {
                out.push(DispatchTargetMethod {
                    channel: DispatchChannel::MicrosoftTeams,
                    method_id: id,
                    destination: teams_uid,
                    extra: None,
                    device_name: None,
                    custom_channel_name: None,
                    secret: None,
                    is_critical: false,
                    critical_sound: None,
                    critical_volume: None,
                    is_verified,
                    added_by_admin: false,
                });
            }
        }

        // Mattermost
        let mattermosts: Vec<(Uuid, Option<String>, bool)> = sqlx::query_as(
            r#"SELECT "_id", "mattermostUserId", "isVerified"
               FROM "UserMattermost"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_unavailable)?;
        for (id, mm_uid, is_verified) in mattermosts {
            let Some(mm_uid) = mm_uid.filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let method = UserNotificationMethod {
                id: id.to_string(),
                project_id: project_id.to_string(),
                user_id: user_id.to_string(),
                channel: NotificationChannel::Mattermost,
                destination: mm_uid.clone(),
                is_verified,
                added_by_admin: false,
                is_critical_alert_enabled: false,
            };
            if is_method_eligible_for_delivery(&method, policy) {
                out.push(DispatchTargetMethod {
                    channel: DispatchChannel::Mattermost,
                    method_id: id,
                    destination: mm_uid,
                    extra: None,
                    device_name: None,
                    custom_channel_name: None,
                    secret: None,
                    is_critical: false,
                    critical_sound: None,
                    critical_volume: None,
                    is_verified,
                    added_by_admin: false,
                });
            }
        }

        // SMS
        let smses: Vec<(Uuid, String, bool, bool)> = sqlx::query_as(
            r#"SELECT "_id", "phone", "isVerified", "isAddedByAdmin"
               FROM "UserSMS"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_unavailable)?;
        for (id, phone, is_verified, added_by_admin) in smses {
            let method = UserNotificationMethod {
                id: id.to_string(),
                project_id: project_id.to_string(),
                user_id: user_id.to_string(),
                channel: NotificationChannel::Sms,
                destination: phone.clone(),
                is_verified,
                added_by_admin,
                is_critical_alert_enabled: false,
            };
            if is_method_eligible_for_delivery(&method, policy) {
                out.push(DispatchTargetMethod {
                    channel: DispatchChannel::Sms,
                    method_id: id,
                    destination: phone,
                    extra: None,
                    device_name: None,
                    custom_channel_name: None,
                    secret: None,
                    is_critical: false,
                    critical_sound: None,
                    critical_volume: None,
                    is_verified,
                    added_by_admin,
                });
            }
        }

        // Call
        let calls: Vec<(Uuid, String, bool, bool)> = sqlx::query_as(
            r#"SELECT "_id", "phone", "isVerified", "isAddedByAdmin"
               FROM "UserCall"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_unavailable)?;
        for (id, phone, is_verified, added_by_admin) in calls {
            let method = UserNotificationMethod {
                id: id.to_string(),
                project_id: project_id.to_string(),
                user_id: user_id.to_string(),
                channel: NotificationChannel::Call,
                destination: phone.clone(),
                is_verified,
                added_by_admin,
                is_critical_alert_enabled: false,
            };
            if is_method_eligible_for_delivery(&method, policy) {
                out.push(DispatchTargetMethod {
                    channel: DispatchChannel::Call,
                    method_id: id,
                    destination: phone,
                    extra: None,
                    device_name: None,
                    custom_channel_name: None,
                    secret: None,
                    is_critical: false,
                    critical_sound: None,
                    critical_volume: None,
                    is_verified,
                    added_by_admin,
                });
            }
        }

        // WhatsApp
        let whatsapps: Vec<(Uuid, String, bool, bool)> = sqlx::query_as(
            r#"SELECT "_id", "phone", "isVerified", "isAddedByAdmin"
               FROM "UserWhatsApp"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_unavailable)?;
        for (id, phone, is_verified, added_by_admin) in whatsapps {
            let method = UserNotificationMethod {
                id: id.to_string(),
                project_id: project_id.to_string(),
                user_id: user_id.to_string(),
                channel: NotificationChannel::WhatsApp,
                destination: phone.clone(),
                is_verified,
                added_by_admin,
                is_critical_alert_enabled: false,
            };
            if is_method_eligible_for_delivery(&method, policy) {
                out.push(DispatchTargetMethod {
                    channel: DispatchChannel::WhatsApp,
                    method_id: id,
                    destination: phone,
                    extra: None,
                    device_name: None,
                    custom_channel_name: None,
                    secret: None,
                    is_critical: false,
                    critical_sound: None,
                    critical_volume: None,
                    is_verified,
                    added_by_admin,
                });
            }
        }

        // Telegram
        let telegrams: Vec<(Uuid, Option<String>, bool)> = sqlx::query_as(
            r#"SELECT "_id", "telegramChatId", "isVerified"
               FROM "UserTelegram"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_unavailable)?;
        for (id, chat_id, is_verified) in telegrams {
            let Some(chat_id) = chat_id.filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let method = UserNotificationMethod {
                id: id.to_string(),
                project_id: project_id.to_string(),
                user_id: user_id.to_string(),
                channel: NotificationChannel::Telegram,
                destination: chat_id.clone(),
                is_verified,
                added_by_admin: false,
                is_critical_alert_enabled: false,
            };
            if is_method_eligible_for_delivery(&method, policy) {
                out.push(DispatchTargetMethod {
                    channel: DispatchChannel::Telegram,
                    method_id: id,
                    destination: chat_id,
                    extra: None,
                    device_name: None,
                    custom_channel_name: None,
                    secret: None,
                    is_critical: false,
                    critical_sound: None,
                    critical_volume: None,
                    is_verified,
                    added_by_admin: false,
                });
            }
        }

        // Webhook (always verified)
        let webhooks: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id", "webhookUrl", "secret"
               FROM "UserWebhook"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_unavailable)?;
        for (id, url, secret) in webhooks {
            // The address is kept encrypted at rest, as the secret is.
            let Some(url) = self.decrypt_secret(Some(url)) else {
                tracing::error!(
                    webhook_id = %id,
                    "A webhook notification method cannot be paged: its address cannot be read with this server's ENCRYPTION_SECRET."
                );
                continue;
            };
            out.push(DispatchTargetMethod {
                channel: DispatchChannel::Webhook,
                method_id: id,
                destination: url,
                extra: None,
                device_name: None,
                custom_channel_name: None,
                secret: self.decrypt_secret(secret),
                is_critical: false,
                critical_sound: None,
                critical_volume: None,
                is_verified: true,
                added_by_admin: false,
            });
        }

        // CustomNotificationChannel (enabled + pageEveryoneByDefault or referenced by a rule)
        type CustomChannelRow = (Uuid, Option<String>, Option<String>, String, bool);
        let custom_channels: Vec<CustomChannelRow> = sqlx::query_as(
            r#"SELECT "_id", "name", "webhookUrl", "secret", "pageEveryoneByDefault"
                   FROM "CustomNotificationChannel"
                   WHERE "isEnabled" = true AND "deletedAt" IS NULL
                   ORDER BY "name" ASC, "_id" ASC"#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_unavailable)?;
        for (id, name, url, secret, pages_everyone) in custom_channels {
            if let Some(url) = self.decrypt_secret(url) {
                out.push(DispatchTargetMethod {
                    channel: DispatchChannel::CustomChannel,
                    method_id: id,
                    destination: url,
                    extra: Some(if pages_everyone {
                        "everyone".to_string()
                    } else {
                        "explicit".to_string()
                    }),
                    device_name: None,
                    custom_channel_name: name,
                    secret: self.decrypt_secret(Some(secret)),
                    is_critical: false,
                    critical_sound: None,
                    critical_volume: None,
                    is_verified: true,
                    added_by_admin: false,
                });
            }
        }

        Ok(out)
    }

    async fn load_page_content(&self, page: &LoadedPageRow, message: &str) -> PageContent {
        let project_row: Option<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT "name", "callVoice" FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(page.project_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let (project_name, project_call_voice) =
            project_row.unwrap_or_else(|| ("OneUptime".to_string(), None));

        let user_lang_raw: Option<String> = sqlx::query_scalar(
            r#"SELECT "language" FROM "User"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(page.user_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .flatten();
        let user_language = user_lang_raw
            .as_deref()
            .and_then(to_supported_language)
            .unwrap_or(DEFAULT_LANGUAGE)
            .to_string();

        let gc_voice_row: Option<(Option<String>, bool)> = sqlx::query_as(
            r#"SELECT "twilioCallVoice", COALESCE("letProjectsChooseCallVoice", TRUE)
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let (global_call_voice, let_projects_choose) = gc_voice_row.unwrap_or((None, true));
        let chosen_voice = if let_projects_choose {
            project_call_voice
                .as_deref()
                .and_then(|v| get_spoken_call_voice(Some(v)))
                .or_else(|| {
                    global_call_voice
                        .as_deref()
                        .and_then(|v| get_spoken_call_voice(Some(v)))
                })
        } else {
            global_call_voice
                .as_deref()
                .and_then(|v| get_spoken_call_voice(Some(v)))
        }
        .and_then(|chosen| {
            get_call_voice_for_language(Some(chosen), Some(&user_language))
                .or(Some(chosen))
                .map(|c| c.value.to_string())
        });

        let exec_meta: Option<ExecutionMetaRow> = sqlx::query_as(
            r#"SELECT "pageAgainNumber", "pageMessage", COALESCE("isObserverPage", FALSE), "triggeredByUserId"
               FROM "OnCallDutyPolicyExecutionLog"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(page.execution_log_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let (page_again_number, page_message, is_observer_page, triggered_by_user_id) =
            exec_meta.unwrap_or((None, None, false, None));

        let triggered_by_name: Option<String> = if let Some(uid) = triggered_by_user_id {
            sqlx::query_scalar::<_, Option<String>>(
                r#"SELECT COALESCE(NULLIF(BTRIM("name"), ''), "email")
                   FROM "User"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(uid)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()
            .flatten()
        } else {
            None
        };

        let mut content = PageContent {
            project_name,
            user_language,
            call_voice: chosen_voice,
            record_number: String::new(),
            record_title: message.to_string(),
            record_description: String::new(),
            root_cause: String::new(),
            severity_name: String::new(),
            severity_color: "#6b7280".to_string(),
            state_name: String::new(),
            state_color: "#6b7280".to_string(),
            resources_affected: String::new(),
            page_again_number,
            page_message: page_message.filter(|s| !s.trim().is_empty()),
            is_observer_page,
            triggered_by_name,
        };

        if let Some(inc_id) = page.incident_id {
            if let Ok(Some(row)) = sqlx::query(
                r#"SELECT i."title", i."description", i."rootCause",
                          COALESCE(NULLIF(BTRIM(i."incidentNumberWithPrefix"), ''), '#' || i."incidentNumber"::text) AS "num",
                          s."name" AS "sevName", s."color" AS "sevColor",
                          st."name" AS "stName", st."color" AS "stColor"
                   FROM "Incident" i
                   LEFT JOIN "IncidentSeverity" s ON s."_id" = i."incidentSeverityId" AND s."deletedAt" IS NULL
                   LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
                   WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#,
            )
            .bind(inc_id)
            .fetch_optional(&self.pool)
            .await
            {
                if let Ok(Some(t)) = row.try_get::<Option<String>, _>("title") {
                    if !t.trim().is_empty() {
                        content.record_title = t;
                    }
                }
                content.record_number = row
                    .try_get::<Option<String>, _>("num")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                content.record_description = row
                    .try_get::<Option<String>, _>("description")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                content.root_cause = row
                    .try_get::<Option<String>, _>("rootCause")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                content.severity_name = row
                    .try_get::<Option<String>, _>("sevName")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if let Ok(Some(c)) = row.try_get::<Option<String>, _>("sevColor") {
                    if !c.trim().is_empty() {
                        content.severity_color = c;
                    }
                }
                content.state_name = row
                    .try_get::<Option<String>, _>("stName")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if let Ok(Some(c)) = row.try_get::<Option<String>, _>("stColor") {
                    if !c.trim().is_empty() {
                        content.state_color = c;
                    }
                }
            }
            if let Ok(monitors) = sqlx::query_scalar::<_, String>(
                r#"SELECT m."name"
                   FROM "IncidentMonitor" im
                   JOIN "Monitor" m ON m."_id" = im."monitorId" AND m."deletedAt" IS NULL
                   WHERE im."incidentId" = $1
                   ORDER BY m."name" ASC"#,
            )
            .bind(inc_id)
            .fetch_all(&self.pool)
            .await
            {
                if !monitors.is_empty() {
                    content.resources_affected = monitors.join(", ");
                }
            }
        } else if let Some(alert_id) = page.alert_id {
            if let Ok(Some(row)) = sqlx::query(
                r#"SELECT a."title", a."description", a."rootCause",
                          COALESCE(NULLIF(BTRIM(a."alertNumberWithPrefix"), ''), '#' || a."alertNumber"::text) AS "num",
                          s."name" AS "sevName", s."color" AS "sevColor",
                          st."name" AS "stName", st."color" AS "stColor",
                          m."name" AS "monName"
                   FROM "Alert" a
                   LEFT JOIN "AlertSeverity" s ON s."_id" = a."alertSeverityId" AND s."deletedAt" IS NULL
                   LEFT JOIN "AlertState" st ON st."_id" = a."currentAlertStateId" AND st."deletedAt" IS NULL
                   LEFT JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
                   WHERE a."_id" = $1 AND a."deletedAt" IS NULL"#,
            )
            .bind(alert_id)
            .fetch_optional(&self.pool)
            .await
            {
                if let Ok(Some(t)) = row.try_get::<Option<String>, _>("title") {
                    if !t.trim().is_empty() {
                        content.record_title = t;
                    }
                }
                content.record_number = row
                    .try_get::<Option<String>, _>("num")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                content.record_description = row
                    .try_get::<Option<String>, _>("description")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                content.root_cause = row
                    .try_get::<Option<String>, _>("rootCause")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                content.severity_name = row
                    .try_get::<Option<String>, _>("sevName")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if let Ok(Some(c)) = row.try_get::<Option<String>, _>("sevColor") {
                    if !c.trim().is_empty() {
                        content.severity_color = c;
                    }
                }
                content.state_name = row
                    .try_get::<Option<String>, _>("stName")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if let Ok(Some(c)) = row.try_get::<Option<String>, _>("stColor") {
                    if !c.trim().is_empty() {
                        content.state_color = c;
                    }
                }
                content.resources_affected = row
                    .try_get::<Option<String>, _>("monName")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
            }
        } else if let Some(ep_id) = page.incident_episode_id {
            if let Ok(Some(row)) = sqlx::query(
                r#"SELECT e."title", e."description", e."rootCause",
                          COALESCE(NULLIF(BTRIM(e."episodeNumberWithPrefix"), ''), '#' || e."episodeNumber"::text) AS "num",
                          s."name" AS "sevName", s."color" AS "sevColor",
                          st."name" AS "stName", st."color" AS "stColor"
                   FROM "IncidentEpisode" e
                   LEFT JOIN "IncidentSeverity" s ON s."_id" = e."incidentSeverityId" AND s."deletedAt" IS NULL
                   LEFT JOIN "IncidentState" st ON st."_id" = e."currentIncidentStateId" AND st."deletedAt" IS NULL
                   WHERE e."_id" = $1 AND e."deletedAt" IS NULL"#,
            )
            .bind(ep_id)
            .fetch_optional(&self.pool)
            .await
            {
                if let Ok(Some(t)) = row.try_get::<Option<String>, _>("title") {
                    if !t.trim().is_empty() {
                        content.record_title = t;
                    }
                }
                content.record_number = row
                    .try_get::<Option<String>, _>("num")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                content.record_description = row
                    .try_get::<Option<String>, _>("description")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                content.root_cause = row
                    .try_get::<Option<String>, _>("rootCause")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                content.severity_name = row
                    .try_get::<Option<String>, _>("sevName")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if let Ok(Some(c)) = row.try_get::<Option<String>, _>("sevColor") {
                    if !c.trim().is_empty() {
                        content.severity_color = c;
                    }
                }
                content.state_name = row
                    .try_get::<Option<String>, _>("stName")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if let Ok(Some(c)) = row.try_get::<Option<String>, _>("stColor") {
                    if !c.trim().is_empty() {
                        content.state_color = c;
                    }
                }
            }
        } else if let Some(ep_id) = page.alert_episode_id {
            if let Ok(Some(row)) = sqlx::query(
                r#"SELECT e."title", e."description", e."rootCause",
                          COALESCE(NULLIF(BTRIM(e."episodeNumberWithPrefix"), ''), '#' || e."episodeNumber"::text) AS "num",
                          s."name" AS "sevName", s."color" AS "sevColor",
                          st."name" AS "stName", st."color" AS "stColor"
                   FROM "AlertEpisode" e
                   LEFT JOIN "AlertSeverity" s ON s."_id" = e."alertSeverityId" AND s."deletedAt" IS NULL
                   LEFT JOIN "AlertState" st ON st."_id" = e."currentAlertStateId" AND st."deletedAt" IS NULL
                   WHERE e."_id" = $1 AND e."deletedAt" IS NULL"#,
            )
            .bind(ep_id)
            .fetch_optional(&self.pool)
            .await
            {
                if let Ok(Some(t)) = row.try_get::<Option<String>, _>("title") {
                    if !t.trim().is_empty() {
                        content.record_title = t;
                    }
                }
                content.record_number = row
                    .try_get::<Option<String>, _>("num")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                content.record_description = row
                    .try_get::<Option<String>, _>("description")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                content.root_cause = row
                    .try_get::<Option<String>, _>("rootCause")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                content.severity_name = row
                    .try_get::<Option<String>, _>("sevName")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if let Ok(Some(c)) = row.try_get::<Option<String>, _>("sevColor") {
                    if !c.trim().is_empty() {
                        content.severity_color = c;
                    }
                }
                content.state_name = row
                    .try_get::<Option<String>, _>("stName")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if let Ok(Some(c)) = row.try_get::<Option<String>, _>("stColor") {
                    if !c.trim().is_empty() {
                        content.state_color = c;
                    }
                }
            }
        }

        content
    }

    async fn record_push_log(&self, entry: PushLogEntry<'_>) -> Option<Uuid> {
        let project_id = entry.about.project_id?;
        let log_id = Uuid::new_v4();
        match sqlx::query(
            r#"INSERT INTO "PushNotificationLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "title", "body", "deviceType", "deviceName", "status", "statusMessage",
                   "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                   "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5, $6, $7, $8,
                   $9, $10, $11, $12,
                   $13, $14, $15, $16,
                   $17, $18, $19
               )"#,
        )
        .bind(log_id)
        .bind(project_id)
        .bind(fit(entry.title, 500))
        .bind(entry.body)
        .bind(entry.device_type.map(|s| fit(s, 100)))
        .bind(entry.device_name.map(|s| fit(s, 100)))
        .bind(entry.log_status)
        .bind(fit(entry.status_message, 500))
        .bind(entry.about.incident_id)
        .bind(entry.about.alert_id)
        .bind(entry.about.monitor_id)
        .bind(entry.about.scheduled_maintenance_id)
        .bind(entry.about.status_page_id)
        .bind(entry.about.status_page_announcement_id)
        .bind(entry.about.user_id)
        .bind(entry.about.team_id)
        .bind(entry.about.on_call_duty_policy_id)
        .bind(entry.about.on_call_duty_policy_escalation_rule_id)
        .bind(entry.about.on_call_duty_policy_schedule_id)
        .execute(&self.pool)
        .await
        {
            Ok(_) => Some(log_id),
            Err(err) => {
                tracing::warn!(
                    project_id = %project_id,
                    error = %err,
                    "Failed to record PushNotificationLog entry"
                );
                None
            }
        }
    }

    /// Sends one notification via [`ChannelDispatcher`] (or `send_web_push` / `send_unified_push`
    /// for browser & UnifiedPush devices), writing channel logs, using canonical signed
    /// `pageToken`/`keypadToken` links (`#14415`), and updating `UserOnCallLogTimeline` via CAS.
    #[allow(clippy::too_many_arguments)]
    async fn deliver_to_method(
        &self,
        channel_dispatcher: &ChannelDispatcher,
        page: &LoadedPageRow,
        content: &PageContent,
        timeline_id: Uuid,
        target: &DispatchTargetMethod,
        push_level_override: Option<&str>,
        message: &str,
        repeat_number: u32,
    ) -> Result<String, String> {
        let now = Utc::now();
        let signing_key = self.resolve_signing_key().await;
        let timeline_id_str = timeline_id.to_string();
        let page_token = if !signing_key.is_empty() {
            sign_page_link_token(&signing_key, &timeline_id_str, now)
        } else {
            None
        };
        let base_url = self.public_base_url.trim_end_matches('/');
        let ack_link = acknowledge_page_url(base_url, &timeline_id_str, page_token.as_deref());
        let pass_on_link = pass_on_page_url(base_url, &timeline_id_str, page_token.as_deref());
        let view_link = if page.is_test_page {
            format!(
                "{base_url}/dashboard/{}/on-call-duty/policies",
                page.project_id
            )
        } else if let Some(inc_id) = page.incident_id {
            format!(
                "{base_url}/dashboard/{}/incidents/{inc_id}",
                page.project_id
            )
        } else if let Some(alert_id) = page.alert_id {
            format!("{base_url}/dashboard/{}/alerts/{alert_id}", page.project_id)
        } else if let Some(ep_id) = page.incident_episode_id {
            format!(
                "{base_url}/dashboard/{}/incidents/episodes/{ep_id}",
                page.project_id
            )
        } else if let Some(ep_id) = page.alert_episode_id {
            format!(
                "{base_url}/dashboard/{}/alerts/episodes/{ep_id}",
                page.project_id
            )
        } else {
            format!("{base_url}/dashboard/{}", page.project_id)
        };

        let about = NotificationAbout {
            project_id: Some(page.project_id),
            user_id: Some(page.user_id),
            incident_id: page.incident_id,
            alert_id: page.alert_id,
            incident_episode_id: page.incident_episode_id,
            alert_episode_id: page.alert_episode_id,
            on_call_duty_policy_id: page.policy_id,
            on_call_duty_policy_escalation_rule_id: page.escalation_rule_id,
            user_on_call_log_timeline_id: Some(timeline_id),
            custom_channel: target.custom_channel_identity(),
            ..NotificationAbout::default()
        };

        let display_title = if content.record_title.trim().is_empty() {
            message.trim()
        } else {
            content.record_title.trim()
        };
        let clean_title = strip_duplicate_page_prefix(display_title);

        match target.channel {
            DispatchChannel::Email => {
                let mut vars = Map::new();
                vars.insert("projectName".to_string(), json!(content.project_name));
                vars.insert("passOnLink".to_string(), json!(pass_on_link));
                vars.insert("currentState".to_string(), json!(content.state_name));
                vars.insert("currentStateColor".to_string(), json!(content.state_color));
                vars.insert("currentStateTextColor".to_string(), json!("#ffffff"));
                vars.insert(
                    "resourcesAffected".to_string(),
                    json!(content.resources_affected),
                );
                vars.insert(
                    "rootCause".to_string(),
                    json!(escape_html(&content.root_cause)),
                );
                if let Some(n) = content.page_again_number.filter(|&n| n > 0) {
                    vars.insert(
                        "pageAgainInfo".to_string(),
                        json!(format!(
                            "Page again #{n}: this record has not been resolved yet."
                        )),
                    );
                }
                if let Some(ref by) = content.triggered_by_name {
                    vars.insert(
                        "personPageInfo".to_string(),
                        json!(format!("{by} paged you.")),
                    );
                }
                if let Some(ref note) = content.page_message {
                    vars.insert("personPageMessage".to_string(), json!(escape_html(note)));
                }
                if content.is_observer_page {
                    vars.insert(
                        "observerPageInfo".to_string(),
                        json!("FYI — you are being kept informed as an observer."),
                    );
                    vars.insert(
                        "observerPageWhy".to_string(),
                        json!("Responders are already handling this; marking it seen lets the team know you saw it."),
                    );
                }

                let (template_name, subject) = if page.is_test_page {
                    let subj = format!("[TEST] On-Call Test Page — {}", content.project_name);
                    vars.insert("productName".to_string(), json!("OneUptime"));
                    vars.insert(
                        "whatItTests".to_string(),
                        json!(if clean_title.is_empty() {
                            "This is a test page to confirm on-call notifications reach you."
                        } else {
                            clean_title
                        }),
                    );
                    vars.insert(
                        "sentBy".to_string(),
                        json!(content.triggered_by_name.as_deref().unwrap_or("OneUptime")),
                    );
                    vars.insert("acknowledgeLink".to_string(), json!(ack_link));
                    ("OnCallTestPage.hbs", subj)
                } else if page.incident_id.is_some() {
                    let num = if content.record_number.is_empty() {
                        String::new()
                    } else {
                        format!("{} ", content.record_number)
                    };
                    let subj = format!(
                        "ACTION REQUIRED: Incident {num}{} — {}",
                        fit(clean_title, 120),
                        content.project_name
                    );
                    vars.insert("incidentNumber".to_string(), json!(content.record_number));
                    vars.insert("incidentTitle".to_string(), json!(clean_title));
                    vars.insert("incidentSeverity".to_string(), json!(content.severity_name));
                    vars.insert(
                        "incidentSeverityColor".to_string(),
                        json!(content.severity_color),
                    );
                    vars.insert("incidentSeverityTextColor".to_string(), json!("#ffffff"));
                    vars.insert(
                        "incidentDescription".to_string(),
                        json!(escape_html(&content.record_description)),
                    );
                    vars.insert("incidentViewLink".to_string(), json!(view_link));
                    vars.insert("acknowledgeIncidentLink".to_string(), json!(ack_link));
                    ("AcknowledgeIncident.hbs", subj)
                } else if page.alert_id.is_some() {
                    let num = if content.record_number.is_empty() {
                        String::new()
                    } else {
                        format!("{} ", content.record_number)
                    };
                    let subj = format!(
                        "ACTION REQUIRED: Alert {num}{} — {}",
                        fit(clean_title, 120),
                        content.project_name
                    );
                    vars.insert("alertNumber".to_string(), json!(content.record_number));
                    vars.insert("alertTitle".to_string(), json!(clean_title));
                    vars.insert("alertSeverity".to_string(), json!(content.severity_name));
                    vars.insert(
                        "alertSeverityColor".to_string(),
                        json!(content.severity_color),
                    );
                    vars.insert("alertSeverityTextColor".to_string(), json!("#ffffff"));
                    vars.insert(
                        "alertDescription".to_string(),
                        json!(escape_html(&content.record_description)),
                    );
                    vars.insert("alertViewLink".to_string(), json!(view_link));
                    vars.insert("acknowledgeAlertLink".to_string(), json!(ack_link));
                    ("AcknowledgeAlert.hbs", subj)
                } else if page.incident_episode_id.is_some() {
                    let num = if content.record_number.is_empty() {
                        String::new()
                    } else {
                        format!("{} ", content.record_number)
                    };
                    let subj = format!(
                        "ACTION REQUIRED: Incident Episode {num}{} — {}",
                        fit(clean_title, 120),
                        content.project_name
                    );
                    vars.insert("episodeNumber".to_string(), json!(content.record_number));
                    vars.insert("incidentEpisodeTitle".to_string(), json!(clean_title));
                    vars.insert(
                        "incidentEpisodeSeverity".to_string(),
                        json!(content.severity_name),
                    );
                    vars.insert(
                        "incidentEpisodeSeverityColor".to_string(),
                        json!(content.severity_color),
                    );
                    vars.insert(
                        "incidentEpisodeSeverityTextColor".to_string(),
                        json!("#ffffff"),
                    );
                    vars.insert(
                        "incidentEpisodeDescription".to_string(),
                        json!(escape_html(&content.record_description)),
                    );
                    vars.insert("episodeViewLink".to_string(), json!(view_link));
                    vars.insert(
                        "acknowledgeIncidentEpisodeLink".to_string(),
                        json!(ack_link),
                    );
                    ("AcknowledgeIncidentEpisode.hbs", subj)
                } else if page.alert_episode_id.is_some() {
                    let num = if content.record_number.is_empty() {
                        String::new()
                    } else {
                        format!("{} ", content.record_number)
                    };
                    let subj = format!(
                        "ACTION REQUIRED: Alert Episode {num}{} — {}",
                        fit(clean_title, 120),
                        content.project_name
                    );
                    vars.insert("episodeNumber".to_string(), json!(content.record_number));
                    vars.insert("alertEpisodeTitle".to_string(), json!(clean_title));
                    vars.insert(
                        "alertEpisodeSeverity".to_string(),
                        json!(content.severity_name),
                    );
                    vars.insert(
                        "alertEpisodeSeverityColor".to_string(),
                        json!(content.severity_color),
                    );
                    vars.insert(
                        "alertEpisodeSeverityTextColor".to_string(),
                        json!("#ffffff"),
                    );
                    vars.insert(
                        "alertEpisodeDescription".to_string(),
                        json!(escape_html(&content.record_description)),
                    );
                    vars.insert("episodeViewLink".to_string(), json!(view_link));
                    vars.insert("acknowledgeAlertEpisodeLink".to_string(), json!(ack_link));
                    ("AcknowledgeAlertEpisode.hbs", subj)
                } else {
                    let subj = format!(
                        "ACTION REQUIRED: {} — {}",
                        fit(clean_title, 120),
                        content.project_name
                    );
                    vars.insert("title".to_string(), json!(clean_title));
                    vars.insert(
                        "message".to_string(),
                        json!(format!(
                            "<p>{}</p><p><a href=\"{}\">Acknowledge</a> | <a href=\"{}\">Escalate</a></p>",
                            escape_html(clean_title),
                            escape_html(&ack_link),
                            escape_html(&pass_on_link),
                        )),
                    );
                    ("SimpleMessage.hbs", subj)
                };

                vars.insert("subject".to_string(), json!(subject));
                vars.insert("preheader".to_string(), json!(fit(clean_title, 140)));

                let envelope = EmailEnvelope {
                    subject,
                    is_subject_literal: true,
                    template_type: Some(template_name.to_string()),
                    vars,
                    ..EmailEnvelope::default()
                };
                let out = channel_dispatcher
                    .send_email(&target.destination, envelope, &about, None)
                    .await;
                if out.sent {
                    Ok(out.status_message)
                } else {
                    Err(out.status_message)
                }
            }
            DispatchChannel::Sms => {
                let short_ack = self.create_short_link(&ack_link).await;
                let sms_body = if page.is_test_page {
                    format!(
                        "TEST page from OneUptime ({}): {}. Confirm: {}",
                        content.project_name,
                        fit(clean_title, 90),
                        short_ack
                    )
                } else if content.is_observer_page {
                    format!(
                        "OneUptime FYI ({}): {}. Mark seen: {}",
                        content.project_name,
                        fit(clean_title, 95),
                        short_ack
                    )
                } else {
                    format!(
                        "OneUptime ({}): {}. Ack: {}",
                        content.project_name,
                        fit(clean_title, 100),
                        short_ack
                    )
                };
                let out = channel_dispatcher
                    .send_sms(&target.destination, &sms_body, &about)
                    .await;
                if out.sent {
                    Ok(out.status_message)
                } else {
                    Err(out.status_message)
                }
            }
            DispatchChannel::Call => {
                let prompt_text = if page.is_test_page {
                    "Press 1 to acknowledge this test page.".to_string()
                } else if content.is_observer_page {
                    "Press 1 to mark this page as seen.".to_string()
                } else {
                    "Press 1 to acknowledge, or press 2 to escalate.".to_string()
                };
                let no_input_text = "No input received. Good bye.".to_string();
                let mut answers = Map::new();
                answers.insert(
                    "1".to_string(),
                    json!({
                        "sayMessage": if page.is_test_page {
                            "Thank you. This test page has been acknowledged. Good bye."
                        } else if content.is_observer_page {
                            "Thank you. This page has been marked as seen. Good bye."
                        } else {
                            "Thank you. This page has been acknowledged. Good bye."
                        }
                    }),
                );
                if !page.is_test_page && !content.is_observer_page {
                    answers.insert(
                        "2".to_string(),
                        json!({
                            "sayMessage": "This page has been escalated to the next responder. Good bye."
                        }),
                    );
                }
                answers.insert(
                    "default".to_string(),
                    json!({
                        "sayMessage": "Invalid input. Good bye."
                    }),
                );
                let prompt = CallKeypadPrompt {
                    say_message: prompt_text.clone(),
                    no_input_message: no_input_text.clone(),
                    timeout_in_seconds: 10,
                };
                let keypad_token = if !signing_key.is_empty() {
                    sign_on_call_keypad_jwt(
                        &signing_key,
                        Some(&timeline_id_str),
                        &answers,
                        Some(&prompt),
                        content.call_voice.as_deref(),
                        now,
                    )
                    .unwrap_or_default()
                } else {
                    String::new()
                };
                let gather_action =
                    call_gather_input_url(base_url, &timeline_id_str, &keypad_token);
                let spoken = if page.is_test_page {
                    format!(
                        "This is a test on-call page from One Uptime for project {}. {}. {}",
                        content.project_name, clean_title, prompt_text
                    )
                } else {
                    format!(
                        "This is an on-call page from One Uptime for project {}. {}. {}",
                        content.project_name, clean_title, prompt_text
                    )
                };
                let steps = [
                    TwimlStep::Gather {
                        action_url: gather_action,
                        num_digits: 1,
                        timeout_seconds: 10,
                        intro_message: spoken.clone(),
                        no_input_message: Some(no_input_text),
                    },
                    TwimlStep::Hangup,
                ];
                // NOTE: Pass `None` as the 5th arg (`voice`) to `ChannelDispatcher::make_call`
                // until `ou-workers/src/user_notifications.rs:1480,1494` fixes passing `voice`
                // into Twilio's 6th parameter (`voicemail_callback_url`). The voice is carried
                // inside `keypad_token` so gather callbacks speak in the chosen voice.
                let out = channel_dispatcher
                    .make_call(
                        &target.destination,
                        &spoken,
                        &steps,
                        &content.user_language,
                        None,
                        &about,
                    )
                    .await;
                if out.sent {
                    Ok(out.status_message)
                } else {
                    Err(out.status_message)
                }
            }
            DispatchChannel::Push => {
                let device_type = target.extra.as_deref().unwrap_or("");
                let push_title = if page.is_test_page {
                    "TEST: OneUptime On-Call Test Page".to_string()
                } else if content.is_observer_page {
                    format!("FYI: {}", fit(clean_title, 120))
                } else if repeat_number > 0 {
                    format!(
                        "On-Call Page (Repeat #{repeat_number}): {}",
                        fit(clean_title, 100)
                    )
                } else if !content.record_number.is_empty() {
                    format!("{} — {}", content.record_number, fit(clean_title, 120))
                } else {
                    fit(clean_title, 120)
                };
                let push_body = if page.is_test_page {
                    format!(
                        "Test page for {}. Tap to confirm pages reach you.",
                        content.project_name
                    )
                } else if let Some(ref note) = content.page_message {
                    format!("{} — {}", content.project_name, fit(note, 180))
                } else {
                    format!(
                        "Project: {} — {}",
                        content.project_name,
                        fit(clean_title, 180)
                    )
                };

                let (entity_type, entity_id, event_type_key, title_field) = if page.is_test_page {
                    (
                        "test-page",
                        timeline_id_str.clone(),
                        "on-call-test-page",
                        "title",
                    )
                } else if let Some(inc_id) = page.incident_id {
                    (
                        "incident",
                        inc_id.to_string(),
                        "incident-created",
                        "incidentTitle",
                    )
                } else if let Some(alert_id) = page.alert_id {
                    ("alert", alert_id.to_string(), "alert-created", "alertTitle")
                } else if let Some(ep_id) = page.incident_episode_id {
                    (
                        "incident-episode",
                        ep_id.to_string(),
                        "incident-episode-created",
                        "episodeTitle",
                    )
                } else if let Some(ep_id) = page.alert_episode_id {
                    (
                        "alert-episode",
                        ep_id.to_string(),
                        "alert-episode-created",
                        "episodeTitle",
                    )
                } else {
                    (
                        "test-page",
                        timeline_id_str.clone(),
                        "on-call-page",
                        "title",
                    )
                };

                let mut data: BTreeMap<String, String> = BTreeMap::new();
                data.insert("type".to_string(), event_type_key.to_string());
                data.insert("entityType".to_string(), entity_type.to_string());
                data.insert("entityId".to_string(), entity_id);
                data.insert("projectId".to_string(), page.project_id.to_string());
                data.insert("projectName".to_string(), content.project_name.clone());
                data.insert(title_field.to_string(), clean_title.to_string());
                data.insert("url".to_string(), view_link.clone());
                data.insert("acknowledgeUrl".to_string(), ack_link.clone());
                data.insert(
                    "userOnCallLogTimelineId".to_string(),
                    timeline_id_str.clone(),
                );
                if content.is_observer_page {
                    data.insert("isObserverPage".to_string(), "true".to_string());
                }

                let rule_wants_critical = match push_level_override.map(str::trim) {
                    Some(lvl) if lvl.eq_ignore_ascii_case("Standard") => false,
                    Some(lvl) if lvl.eq_ignore_ascii_case("Critical") => true,
                    _ => true,
                };
                let is_critical_delivery =
                    target.is_critical && rule_wants_critical && !content.is_observer_page;
                let level = if is_critical_delivery {
                    PushDeliveryLevel::Critical
                } else {
                    PushDeliveryLevel::Standard
                };
                let category_id = if page.is_test_page {
                    "ON_CALL_TEST_PAGE"
                } else if content.is_observer_page {
                    "ON_CALL_OBSERVER_PAGE"
                } else {
                    "ON_CALL_PAGE"
                };
                let env = self
                    .env
                    .clone()
                    .unwrap_or_else(|| EnvSource::from_process_env().unwrap_or_default());
                let (expo_client, via_relay, effective_send_url) =
                    if self.expo_push_client_overridden {
                        (
                            self.expo_push_client.clone(),
                            false,
                            self.expo_push_client.send_url.clone(),
                        )
                    } else {
                        build_expo_push_client(
                            env.get_non_empty("EXPO_ACCESS_TOKEN").as_deref(),
                            env.get_non_empty("PUSH_NOTIFICATION_RELAY_URL").as_deref(),
                        )
                    };
                let vapid_keys =
                    if classify_push_device_type(Some(device_type), &target.destination)
                        == PushTransportKind::WebPush
                    {
                        let enc_secret = self.encryption_secret.clone();
                        let prev_secret = self.previous_encryption_secret.clone();
                        load_or_create_vapid_keys_with_pool(
                            &self.pool,
                            env.get_non_empty("VAPID_PUBLIC_KEY").as_deref(),
                            env.get_non_empty("VAPID_PRIVATE_KEY").as_deref(),
                            move |plain| {
                                if enc_secret.is_empty() {
                                    Ok(plain.to_owned())
                                } else {
                                    Ok(ou_crypto::encrypt(plain, &enc_secret))
                                }
                            },
                            move |stored| {
                                let trimmed = stored.trim();
                                if trimmed.starts_with(ENCRYPTED_VALUE_PREFIX)
                                    && !self.encryption_secret.is_empty()
                                {
                                    ou_crypto::decrypt_with_rotation(
                                        trimmed,
                                        &self.encryption_secret,
                                        prev_secret.as_deref(),
                                    )
                                    .map_err(|e| e.to_string())
                                } else {
                                    Ok(trimmed.to_owned())
                                }
                            },
                        )
                        .await
                        .ok()
                        .flatten()
                    } else {
                        None
                    };
                let vapid_subject = env
                    .get_non_empty("VAPID_SUBJECT")
                    .unwrap_or_else(|| DEFAULT_VAPID_SUBJECT.to_owned());
                let webhook_ssrf_policy = self.effective_webhook_ssrf_policy(&env);
                let enforce_web_push_allowlist = !webhook_ssrf_policy.allow_private_networks;
                let push_tag = if page.is_test_page {
                    "oneuptime-test-page"
                } else if page.incident_id.is_some() {
                    "incident-created"
                } else if page.alert_id.is_some() {
                    "alert-created"
                } else if page.incident_episode_id.is_some() {
                    "incident-episode-created"
                } else if page.alert_episode_id.is_some() {
                    "alert-episode-created"
                } else {
                    "oneuptime-notification"
                };
                let msg = DevicePushMessage {
                    device_token: &target.destination,
                    device_type: Some(device_type),
                    title: &push_title,
                    body: &push_body,
                    url: Some(&view_link),
                    level,
                    sound_name: if is_critical_delivery {
                        target.critical_sound.as_deref()
                    } else {
                        None
                    },
                    volume: if is_critical_delivery {
                        target
                            .critical_volume
                            .map(|v| (f32::from(v) / 100.0).clamp(0.1, 1.0))
                    } else {
                        None
                    },
                    category_id: Some(category_id),
                    data,
                    tag: Some(push_tag),
                    icon: None,
                    badge: None,
                    require_interaction: !page.is_test_page,
                };
                // The page's push, sent here rather than by the channel dispatcher, counted for
                // OneUptime Health > Delivery as the Node release's push sender counted it, and
                // timed from its hand-over to the push service.
                let mut delivery = DeliveryDispatch::start(DeliveryChannel::Push)
                    .on_call_page(true)
                    .for_project(Some(page.project_id));
                let dispatch = send_push_to_device(
                    &msg,
                    &expo_client,
                    via_relay,
                    vapid_keys.as_ref(),
                    &vapid_subject,
                    enforce_web_push_allowlist,
                    &webhook_ssrf_policy,
                )
                .await;
                delivery.set_provider(push_provider(&dispatch));
                delivery.set_failure_reason(push_failure_reason(&dispatch));
                delivery.end_as_sent(dispatch.accepted);

                if dispatch.device_gone {
                    let _ =
                        deactivate_gone_push_device(&self.pool, &target.destination, None).await;
                }
                let log_status = if dispatch.accepted {
                    "Success"
                } else {
                    "Error"
                };
                let push_log_id = self
                    .record_push_log(PushLogEntry {
                        title: &push_title,
                        body: &push_body,
                        device_type: Some(device_type),
                        device_name: target.device_name.as_deref(),
                        log_status,
                        status_message: &dispatch.status_message,
                        about: &about,
                    })
                    .await;
                if dispatch.accepted {
                    if let (Some(cache), Some(ticket_id)) =
                        (&self.cache, dispatch.ticket_id.as_deref())
                    {
                        let pending = PendingExpoPushReceipt {
                            ticket_id: ticket_id.to_owned(),
                            device_token: target.destination.clone(),
                            push_log_id: push_log_id.map(|id| id.to_string()),
                            user_on_call_log_timeline_id: Some(timeline_id_str.clone()),
                            project_id: Some(page.project_id.to_string()),
                            user_id: Some(page.user_id.to_string()),
                            sent_at_ms: Utc::now().timestamp_millis(),
                            via_relay: dispatch.via_relay,
                            relay_url: dispatch.via_relay.then_some(effective_send_url),
                        };
                        let _ = enqueue_pending_expo_push_receipts(cache, &[pending]).await;
                    }
                    let _ = record_server_sending_outcome(
                        &self.pool,
                        &ServerSendingOutcome::success(ServerSendingChannel::Push),
                    )
                    .await;
                    Ok(dispatch.status_message)
                } else {
                    if dispatch.server_failure {
                        let _ = record_server_sending_outcome(
                            &self.pool,
                            &ServerSendingOutcome::failure(
                                ServerSendingChannel::Push,
                                dispatch.status_message.clone(),
                                dispatch.error_code.clone(),
                            ),
                        )
                        .await;
                    }
                    Err(dispatch.status_message)
                }
            }
            DispatchChannel::Telegram => {
                let short_ack = self.create_short_link(&ack_link).await;
                let short_pass = self.create_short_link(&pass_on_link).await;
                let html = if page.is_test_page {
                    format!(
                        "<b>[TEST] OneUptime On-Call Test Page</b>\n\nProject: {}\n{}\n\n<a href=\"{}\">Acknowledge test page</a>",
                        escape_html(&content.project_name),
                        escape_html(clean_title),
                        escape_html(&short_ack),
                    )
                } else {
                    format!(
                        "🚨 <b>OneUptime On-Call Page</b>\n\nProject: {}\n{}\n\n<a href=\"{}\">Acknowledge</a> | <a href=\"{}\">Escalate</a>",
                        escape_html(&content.project_name),
                        escape_html(clean_title),
                        escape_html(&short_ack),
                        escape_html(&short_pass)
                    )
                };
                let out = channel_dispatcher
                    .send_telegram(&target.destination, &html, Some("HTML"), &about)
                    .await;
                if out.sent {
                    Ok(out.status_message)
                } else {
                    Err(out.status_message)
                }
            }
            DispatchChannel::WhatsApp => {
                let short_ack = self.create_short_link(&ack_link).await;
                let short_view = self.create_short_link(&view_link).await;
                let template_id = if page.alert_id.is_some() {
                    WhatsAppTemplateId::AlertCreated
                } else if page.incident_episode_id.is_some() {
                    WhatsAppTemplateId::IncidentEpisodeCreated
                } else if page.alert_episode_id.is_some() {
                    WhatsAppTemplateId::AlertEpisodeCreated
                } else {
                    WhatsAppTemplateId::IncidentCreated
                };
                let built = build_on_call_whatsapp_page(
                    template_id,
                    &content.record_number,
                    clean_title,
                    &content.project_name,
                    &short_ack,
                    &short_view,
                );
                let out = channel_dispatcher
                    .send_whatsapp(
                        &target.destination,
                        &built.template_key,
                        &built.language_code,
                        &built.body_template,
                        &built.ordered_param_names,
                        &built.variables,
                        &built.preview_text,
                        &about,
                    )
                    .await;
                if out.sent {
                    Ok(out.status_message)
                } else {
                    Err(out.status_message)
                }
            }
            DispatchChannel::Slack => {
                let short_ack = self.create_short_link(&ack_link).await;
                let short_pass = self.create_short_link(&pass_on_link).await;
                let md = format!(
                    "🚨 *OneUptime On-Call Page* ({})\n\n{clean_title}\n\n<{short_ack}|Acknowledge> | <{short_pass}|Escalate>",
                    content.project_name
                );
                let out = channel_dispatcher
                    .send_workspace_dm(
                        "Slack",
                        &target.destination,
                        "OneUptime On-Call Page",
                        &md,
                        &about,
                    )
                    .await;
                if out.sent {
                    Ok(out.status_message)
                } else {
                    Err(out.status_message)
                }
            }
            DispatchChannel::MicrosoftTeams => {
                let short_ack = self.create_short_link(&ack_link).await;
                let short_pass = self.create_short_link(&pass_on_link).await;
                let md = format!(
                    "🚨 **OneUptime On-Call Page** ({})\n\n{clean_title}\n\n[Acknowledge]({short_ack}) | [Escalate]({short_pass})",
                    content.project_name
                );
                let out = channel_dispatcher
                    .send_workspace_dm(
                        "MicrosoftTeams",
                        &target.destination,
                        "OneUptime On-Call Page",
                        &md,
                        &about,
                    )
                    .await;
                if out.sent {
                    Ok(out.status_message)
                } else {
                    Err(out.status_message)
                }
            }
            DispatchChannel::Mattermost => {
                let short_ack = self.create_short_link(&ack_link).await;
                let short_pass = self.create_short_link(&pass_on_link).await;
                let md = format!(
                    "🚨 **OneUptime On-Call Page** ({})\n\n{clean_title}\n\n[Acknowledge]({short_ack}) | [Escalate]({short_pass})",
                    content.project_name
                );
                let out = channel_dispatcher
                    .send_workspace_dm(
                        "Mattermost",
                        &target.destination,
                        "OneUptime On-Call Page",
                        &md,
                        &about,
                    )
                    .await;
                if out.sent {
                    Ok(out.status_message)
                } else {
                    Err(out.status_message)
                }
            }
            DispatchChannel::Webhook | DispatchChannel::CustomChannel => {
                let event_name = if page.is_test_page {
                    "on-call.testPage.created"
                } else if page.incident_id.is_some() {
                    "on-call.incident.created"
                } else if page.alert_id.is_some() {
                    "on-call.alert.created"
                } else if page.incident_episode_id.is_some() {
                    "on-call.incidentEpisode.created"
                } else if page.alert_episode_id.is_some() {
                    "on-call.alertEpisode.created"
                } else {
                    "on-call.page"
                };
                let payload = json!({
                    "eventType": event_name,
                    "projectId": page.project_id.to_string(),
                    "projectName": content.project_name,
                    "executionLogId": page.execution_log_id.to_string(),
                    "userId": page.user_id.to_string(),
                    "userOnCallLogTimelineId": timeline_id_str,
                    "title": clean_title,
                    "recordNumber": content.record_number,
                    "severity": content.severity_name,
                    "state": content.state_name,
                    "viewUrl": view_link,
                    "acknowledgeUrl": ack_link,
                    "escalateUrl": pass_on_link,
                    "isObserverPage": content.is_observer_page,
                    "isTestPage": page.is_test_page,
                    "message": message,
                });
                // A custom channel is sent to only while custom channels are active; otherwise
                // the notification says why and nothing is sent.
                let out = if target.channel == DispatchChannel::CustomChannel {
                    channel_dispatcher
                        .send_custom_channel_page(
                            &target.destination,
                            target.secret.as_deref(),
                            Some(event_name),
                            &payload,
                            &about,
                        )
                        .await
                } else {
                    channel_dispatcher
                        .send_webhook(
                            &target.destination,
                            target.secret.as_deref(),
                            Some(event_name),
                            &payload,
                            &about,
                        )
                        .await
                };
                if out.sent {
                    Ok(out.status_message)
                } else {
                    Err(out.status_message)
                }
            }
        }
    }

    /// Loads `GlobalConfig` + `Project` fallback policy (`FallbackChannelPolicy`)
    /// and selects zero-rule fallback methods via Node's `choose_fallback_methods`
    /// (`#14110`: free channels first, else 1 paid channel SMS->Call->WhatsApp->Telegram,
    /// else 1 Webhook).
    pub(crate) async fn select_zero_rule_fallback<'a>(
        &self,
        project_id: Uuid,
        user_id: Uuid,
        available_methods: &'a [DispatchTargetMethod],
        eval_policy: UserRuleEvaluationPolicy,
    ) -> Result<Vec<&'a DispatchTargetMethod>, DomainError> {
        let push_turned_off: bool = sqlx::query_scalar(
            r#"SELECT COALESCE("disablePushNotifications", FALSE)
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_unavailable)?
        .unwrap_or(false);

        let proj_flags: Option<(bool, bool, bool, bool)> = sqlx::query_as(
            r#"SELECT COALESCE("enableSmsNotifications", FALSE),
                      COALESCE("enableCallNotifications", FALSE),
                      COALESCE("enableWhatsAppNotifications", FALSE),
                      COALESCE("enableTelegramNotifications", FALSE)
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_unavailable)?;

        let broken_workspace_rows: Vec<String> = sqlx::query_scalar(
            r#"SELECT DISTINCT "workspaceType"
               FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "brokenSince" IS NOT NULL"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let mut not_working_workspaces = HashSet::new();
        for ws in broken_workspace_rows {
            match ws.trim() {
                "Slack" => {
                    not_working_workspaces.insert(WorkspacePlatform::Slack);
                }
                "MicrosoftTeams" | "Microsoft Teams" => {
                    not_working_workspaces.insert(WorkspacePlatform::MicrosoftTeams);
                }
                "Mattermost" => {
                    not_working_workspaces.insert(WorkspacePlatform::Mattermost);
                }
                _ => {}
            }
        }

        let (sms_on, call_on, wa_on, tg_on) = proj_flags.unwrap_or((false, false, false, false));
        let fallback_policy = FallbackChannelPolicy {
            push_notifications_turned_off: push_turned_off,
            not_working_workspaces,
            enable_sms_notifications: sms_on,
            enable_call_notifications: call_on,
            enable_whatsapp_notifications: wa_on,
            enable_telegram_notifications: tg_on,
        };

        // A custom channel pages everyone only while custom channels are active (Node's
        // `getChannelsThatAreOn`, which reads none otherwise).
        let custom_channels_active = custom_channels_are_active(self.enterprise_features.as_ref());
        let rule_methods: Vec<UserNotificationMethod> = available_methods
            .iter()
            .filter(|m| {
                m.channel != DispatchChannel::CustomChannel
                    || (custom_channels_active && m.extra.as_deref() == Some("everyone"))
            })
            .map(|m| UserNotificationMethod {
                id: m.method_id.to_string(),
                project_id: project_id.to_string(),
                user_id: user_id.to_string(),
                channel: m.channel.to_notification_channel(),
                destination: m.destination.clone(),
                is_verified: m.is_verified,
                added_by_admin: m.added_by_admin,
                is_critical_alert_enabled: m.is_critical,
            })
            .collect();

        let chosen = choose_fallback_methods(
            &project_id.to_string(),
            &user_id.to_string(),
            &rule_methods,
            eval_policy,
            &fallback_policy,
        );

        let lookup: HashMap<(DispatchChannel, Uuid), &DispatchTargetMethod> = available_methods
            .iter()
            .map(|m| ((m.channel, m.method_id), m))
            .collect();

        let mut selected = Vec::new();
        for picked in chosen {
            if let Ok(mid) = Uuid::parse_str(&picked.id) {
                let ch = DispatchChannel::from_notification_channel(picked.channel);
                if let Some(&target) = lookup.get(&(ch, mid)) {
                    selected.push(target);
                }
            }
        }
        Ok(selected)
    }

    /// Inserts a `'Sending'` `UserOnCallLogTimeline` row, delivers through
    /// [`ChannelDispatcher`] (writing channel logs + billing + CAS timeline update),
    /// and ensures the timeline row settles via optimistic CAS.
    pub(crate) async fn deliver_one_timeline(
        &self,
        channel_dispatcher: &ChannelDispatcher,
        page: &LoadedPageRow,
        rule_id: Option<Uuid>,
        target: &DispatchTargetMethod,
        message: &str,
        repeat_number: u32,
    ) -> Result<bool, DomainError> {
        let content = self.load_page_content(page, message).await;
        let push_level_override: Option<String> = if target.channel == DispatchChannel::Push {
            if let Some(rid) = rule_id {
                sqlx::query_scalar(
                    r#"SELECT "pushNotificationLevel" FROM "UserNotificationRule"
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(rid)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten()
                .flatten()
            } else {
                None
            }
        } else {
            None
        };
        self.deliver_one_timeline_with_content(
            channel_dispatcher,
            page,
            &content,
            rule_id,
            target,
            push_level_override.as_deref(),
            message,
            repeat_number,
            false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn deliver_one_timeline_with_content(
        &self,
        channel_dispatcher: &ChannelDispatcher,
        page: &LoadedPageRow,
        content: &PageContent,
        rule_id: Option<Uuid>,
        target: &DispatchTargetMethod,
        push_level_override: Option<&str>,
        message: &str,
        repeat_number: u32,
        is_level_delivery: bool,
    ) -> Result<bool, DomainError> {
        let timeline_id = Uuid::new_v4();
        let timeline_id_str = timeline_id.to_string();
        let method_col = target.channel.timeline_column();
        let initial_msg = target
            .channel
            .sending_message(&target.destination, repeat_number);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "UserOnCallLogTimeline" (
                   "_id", "projectId", "userId", "userNotificationLogId",
                   "userNotificationRuleId", "onCallDutyPolicyId",
                   "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                   "onCallDutyPolicyEscalationRuleId", "userNotificationEventType",
                   "triggeredByIncidentId", "triggeredByAlertId",
                   "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId",
                   "status", "statusMessage", "{method_col}", "version",
                   "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES (
                   $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                   'Sending', $15, $16, 1, 'System', now(), now()
               )"#
        )))
        .bind(timeline_id)
        .bind(page.project_id)
        .bind(page.user_id)
        .bind(page.user_on_call_log_id)
        .bind(rule_id)
        .bind(page.policy_id)
        .bind(page.execution_log_id)
        .bind(page.execution_log_timeline_id)
        .bind(page.escalation_rule_id)
        .bind(fit(&page.event_type, 100))
        .bind(page.incident_id)
        .bind(page.alert_id)
        .bind(page.incident_episode_id)
        .bind(page.alert_episode_id)
        .bind(fit(&initial_msg, 500))
        .bind(target.method_id)
        .execute(&self.pool)
        .await
        .map_err(db_unavailable)?;
        let (initial_page_start, initial_scheduled_send) = self
            .resolve_initial_notification_timing(page, is_level_delivery)
            .await;
        let stored_in_cache = if let Some(cache) = self.cache.as_deref() {
            if let Some(ps) = initial_page_start {
                timing::store_page_start_of(cache, &timeline_id_str, ps).await
            } else if let Some(ss) = initial_scheduled_send {
                timing::store_due_time_of(cache, &timeline_id_str, ss).await
            } else {
                false
            }
        } else {
            false
        };
        if let Some(feed) = &self.paging_feed {
            feed.notifications_created(&[timeline_id]).await;
        }

        let delivery_res = self
            .deliver_to_method(
                channel_dispatcher,
                page,
                content,
                timeline_id,
                target,
                push_level_override,
                message,
                repeat_number,
            )
            .await;

        let (succeeded, final_status, final_msg) = match delivery_res {
            Ok(msg) => (true, "Sent", msg),
            Err(err_msg) => (false, "Error", err_msg),
        };

        // Ensure timeline row transitions via Node's 3-attempt optimistic CAS
        // (no-op if ChannelDispatcher / MailService already settled it).
        let written =
            record_timeline_send_result_from(&self.pool, timeline_id, final_status, &final_msg)
                .await;
        if let (Some(feed), Ok(Some(before))) = (&self.paging_feed, written) {
            feed.notification_status_written(timeline_id, final_status, Some(&before))
                .await;
        }
        if succeeded {
            self.record_accepted_notification_timing(
                page,
                target,
                &timeline_id_str,
                stored_in_cache,
                initial_page_start,
                initial_scheduled_send,
                Utc::now(),
            )
            .await;
        } else if stored_in_cache {
            if let Some(cache) = self.cache.as_deref() {
                let _ = timing::take_page_start_of(cache, &timeline_id_str).await;
                let _ = timing::take_due_time_of(cache, &timeline_id_str).await;
            }
        }
        Ok(succeeded)
    }

    /// Resolves the page start or scheduled send moment active as this notification is created:
    /// task-local timing first, then (for level deliveries only) the run's `LevelInFlight` entry
    /// in Valkey.
    async fn resolve_initial_notification_timing(
        &self,
        page: &LoadedPageRow,
        is_level_delivery: bool,
    ) -> (Option<PageStartMoment>, Option<ScheduledSendMoment>) {
        if let Some(ps) = timing::current_page_start() {
            return (Some(ps), None);
        }
        if let Some(ss) = timing::current_scheduled_send() {
            return (None, Some(ss));
        }
        if is_level_delivery {
            if let Some(cache) = self.cache.as_deref() {
                if let Some(level) =
                    level_in_flight(cache, &page.execution_log_id.to_string()).await
                {
                    if let Some(ps) = level.page_start.and_then(|s| {
                        Some(PageStartMoment {
                            started_at: s.started_at,
                            start: PageStartKind::parse(&s.start)?,
                        })
                    }) {
                        return (Some(ps), None);
                    }
                    if let Some(ss) = level.scheduled_send.and_then(|s| {
                        Some(ScheduledSendMoment {
                            due_at: s.due_at,
                            schedule: SendSchedule::parse(&s.schedule)?,
                        })
                    }) {
                        return (None, Some(ss));
                    }
                }
            }
        }
        (None, None)
    }

    /// Records `notification.time_to_send` or `notification.send.lag` once an on-call notification
    /// is accepted by its provider (`UserOnCallLogTimelineService.recordTimeToSend`).
    ///
    /// When the moment was stored in Valkey before delivery (`stored_in_cache == true`), it is
    /// ONLY taken atomically from Valkey: if `None` comes back, `NotificationHooks` already took
    /// and recorded it when `PgEmailStore` / `PgService` wrote `status = 'Sent'`, so we must not
    /// double-record. When no cache was available (or the store failed), we fall back to the
    /// resolved in-memory moment.
    #[allow(clippy::too_many_arguments)]
    async fn record_accepted_notification_timing(
        &self,
        page: &LoadedPageRow,
        target: &DispatchTargetMethod,
        timeline_id_str: &str,
        stored_in_cache: bool,
        initial_page_start: Option<PageStartMoment>,
        initial_scheduled_send: Option<ScheduledSendMoment>,
        sent_at: DateTime<Utc>,
    ) {
        let (page_start, scheduled_send) = if stored_in_cache {
            if let Some(cache) = self.cache.as_deref() {
                let ps = timing::take_page_start_of(cache, timeline_id_str).await;
                let ss = if ps.is_none() {
                    timing::take_due_time_of(cache, timeline_id_str).await
                } else {
                    None
                };
                (ps, ss)
            } else {
                (None, None)
            }
        } else {
            (initial_page_start, initial_scheduled_send)
        };
        let channel = target.channel.delivery_channel();
        let trigger_type = page.trigger_type();
        let custom_channel = target.custom_channel_identity();
        if let Some(ps) = page_start {
            timing::record_time_to_send(
                channel,
                ps,
                trigger_type,
                custom_channel.as_ref(),
                sent_at,
            );
        } else if let Some(ss) = scheduled_send {
            timing::record_send_lag(channel, ss, trigger_type, custom_channel.as_ref(), sent_at);
        }
    }

    /// Marks the run's line that paged the person as sent, once its page went out - only
    /// while it still says it is paging them (`Executing`), as `UserOnCallLogService` marks it
    /// - and tells the feed of the run's pages.
    async fn mark_step_sent(&self, step_id: Uuid) -> Result<(), DomainError> {
        let marked: Option<Uuid> = sqlx::query_scalar(
            r#"UPDATE "OnCallDutyPolicyExecutionLogTimeline"
               SET "status" = 'Notification Sent',
                   "statusMessage" = $2,
                   "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "status" = 'Executing'
                 AND "deletedAt" IS NULL
               RETURNING "_id""#,
        )
        .bind(step_id)
        .bind(ON_CALL_PAGE_SENT_STATUS_MESSAGE)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_unavailable)?;
        if let (Some(feed), Some(step_id)) = (&self.paging_feed, marked) {
            feed.step_status_written(step_id, Some("Executing")).await;
        }
        Ok(())
    }

    /// Loads eligible methods and delivers a single due rule or fallback execution
    /// on behalf of `UserOnCallLog:ExecutePendingExecutions` (`#14107`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_rule_delivery_for_pending_log(
        &self,
        page: &LoadedPageRow,
        rule_id: Option<Uuid>,
        rule_method_ids: &[(DispatchChannel, Uuid)],
        push_only_repeat: u32,
        is_fallback: bool,
        message: &str,
    ) -> Result<bool, DomainError> {
        let allow_unverified_admin_phone: bool = sqlx::query_scalar(
            r#"SELECT COALESCE("allowUnverifiedAdminPhoneNotifications", FALSE)
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_unavailable)?
        .unwrap_or(false);

        let eval_policy = UserRuleEvaluationPolicy {
            allow_unverified_admin_added_phone: allow_unverified_admin_phone,
        };
        let available_methods = self
            .load_user_methods(page.project_id, page.user_id, eval_policy)
            .await?;

        let selected: Vec<&DispatchTargetMethod> = if is_fallback {
            self.select_zero_rule_fallback(
                page.project_id,
                page.user_id,
                &available_methods,
                eval_policy,
            )
            .await?
        } else {
            let lookup: HashMap<(DispatchChannel, Uuid), &DispatchTargetMethod> = available_methods
                .iter()
                .map(|m| ((m.channel, m.method_id), m))
                .collect();
            let mut out = Vec::new();
            for (ch, mid) in rule_method_ids {
                if push_only_repeat > 0 && *ch != DispatchChannel::Push {
                    continue;
                }
                if let Some(&target) = lookup.get(&(*ch, *mid)) {
                    out.push(target);
                }
            }
            out
        };

        if selected.is_empty() {
            return Ok(false);
        }

        let channel_dispatcher = self.build_channel_dispatcher().await;
        for target in selected {
            let _ = self
                .deliver_one_timeline(
                    &channel_dispatcher,
                    page,
                    rule_id,
                    target,
                    message,
                    push_only_repeat,
                )
                .await?;
        }
        // At least one verified/eligible channel was selected and handed to the channel
        // transport (writing `UserOnCallLogTimeline` and channel logs); downstream transport
        // errors are recorded on `UserOnCallLogTimeline` / `EmailLog`, matching Node.
        Ok(true)
    }
}

impl LiveNotificationDispatcher {
    /// The person `page` reaches joins the channels of the record it pages for - an incident,
    /// an alert, or an incident or alert episode - whose rules add on-call responders, as soon
    /// as they are paged, without the page waiting for it
    /// (`UserNotificationRuleService.runWorkspaceRulesForOnCallNotification`). A test page is
    /// for no record, and somebody paged as an observer is kept informed, not pulled into the
    /// response (`isObserverRun`): neither joins anything.
    async fn add_to_record_channels(&self, page: &LoadedPageRow) {
        let Some(messaging) = self.workspace_messaging.clone() else {
            return;
        };
        if page.is_test_page {
            return;
        }
        let Some(record) = paged_record(page) else {
            return;
        };
        let pool = self.pool.clone();
        let (execution_log_id, user_id) = (page.execution_log_id, page.user_id.to_string());
        ou_model_hooks::state_changes::in_background(async move {
            let is_observer_run = sqlx::query_scalar::<_, bool>(
                r#"SELECT COALESCE("isObserverPage", FALSE) FROM "OnCallDutyPolicyExecutionLog"
                   WHERE "_id" = $1"#,
            )
            .bind(execution_log_id)
            .fetch_optional(&pool)
            .await;
            match is_observer_run {
                Ok(Some(true)) => return,
                Ok(_) => {}
                // Worded as a responder's page, as Node reads a run it cannot read.
                Err(err) => tracing::debug!(
                    execution_log_id = %execution_log_id,
                    error = %err,
                    "Could not read whether the run pages observers; adding its person as a responder."
                ),
            }
            messaging
                .invite_users(&record, &[user_id], WorkspaceInviteReason::OnCall)
                .await;
        })
        .await;
    }
}

/// The one record `page` is for, as its channels are found: none when it names none, or more
/// than one (`ON_CALL_INVITE_RECORD_MISSING_MESSAGE`, `ON_CALL_INVITE_RECORDS_MIXED_MESSAGE`).
fn paged_record(page: &LoadedPageRow) -> Option<WorkspaceRecord> {
    let named = [
        (page.incident_id, WorkspaceEventType::Incident),
        (page.alert_id, WorkspaceEventType::Alert),
        (
            page.incident_episode_id,
            WorkspaceEventType::IncidentEpisode,
        ),
        (page.alert_episode_id, WorkspaceEventType::AlertEpisode),
    ];
    let mut records = named
        .into_iter()
        .filter_map(|(id, event_type)| id.map(|id| (id, event_type)));
    let (id, event_type) = records.next()?;
    if records.next().is_some() {
        tracing::warn!(
            user_on_call_log_id = %page.user_on_call_log_id,
            "A page is for one record: an incident, an alert or an episode. Its person joins no channel."
        );
        return None;
    }
    Some(WorkspaceRecord::new(
        page.project_id.to_string(),
        event_type,
        id.to_string(),
    ))
}

#[async_trait]
impl NotificationDispatcher for LiveNotificationDispatcher {
    async fn dispatch_page(
        &self,
        project_id: &str,
        execution_log_id: &str,
        user_id: &str,
        message: &str,
    ) -> Result<bool, DomainError> {
        Ok(self
            .dispatch_page_outcome(project_id, execution_log_id, user_id, message)
            .await?
            .is_reached())
    }

    async fn dispatch_page_outcome(
        &self,
        project_id: &str,
        execution_log_id: &str,
        user_id: &str,
        message: &str,
    ) -> Result<DispatchPageOutcome, DomainError> {
        let (Ok(project_uuid), Ok(exec_uuid), Ok(user_uuid)) = (
            Uuid::parse_str(project_id.trim()),
            Uuid::parse_str(execution_log_id.trim()),
            Uuid::parse_str(user_id.trim()),
        ) else {
            return Ok(DispatchPageOutcome::Failed);
        };

        // 1. Load UserOnCallLog + ExecutionLog from PostgreSQL.
        type PageRowTuple = (
            Uuid,
            Uuid,
            Uuid,
            Uuid,
            Option<Uuid>,
            Uuid,
            Option<Uuid>,
            String,
            Option<Uuid>,
            Option<Uuid>,
            Option<Uuid>,
            Option<Uuid>,
            Option<String>,
            Option<Uuid>,
            Option<String>,
        );
        let row: Option<PageRowTuple> = sqlx::query_as(
            r#"SELECT u."_id", u."projectId", u."userId", u."onCallDutyPolicyExecutionLogId",
                      u."onCallDutyPolicyId", u."onCallDutyPolicyExecutionLogTimelineId",
                      u."onCallDutyPolicyEscalationRuleId", u."userNotificationEventType",
                      u."triggeredByIncidentId", u."triggeredByAlertId",
                      u."triggeredByIncidentEpisodeId", u."triggeredByAlertEpisodeId",
                      e."testPageRecordKind", e."testPageSeverityId", u."status"
               FROM "UserOnCallLog" u
               JOIN "OnCallDutyPolicyExecutionLog" e
                 ON e."_id" = u."onCallDutyPolicyExecutionLogId" AND e."deletedAt" IS NULL
               WHERE u."projectId" = $1
                 AND u."onCallDutyPolicyExecutionLogId" = $2
                 AND u."userId" = $3
                 AND u."deletedAt" IS NULL
               ORDER BY (u."status" = 'Scheduled') DESC, u."createdAt" DESC, u."_id" DESC
               LIMIT 1"#,
        )
        .bind(project_uuid)
        .bind(exec_uuid)
        .bind(user_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_unavailable)?;

        let Some(r) = row else {
            return Ok(DispatchPageOutcome::Failed);
        };
        let is_test_page = r.7.eq_ignore_ascii_case("Test Page") || r.12.is_some();
        let page = LoadedPageRow {
            user_on_call_log_id: r.0,
            project_id: r.1,
            user_id: r.2,
            execution_log_id: r.3,
            policy_id: r.4,
            execution_log_timeline_id: r.5,
            escalation_rule_id: r.6,
            event_type: r.7,
            incident_id: r.8,
            alert_id: r.9,
            incident_episode_id: r.10,
            alert_episode_id: r.11,
            is_test_page,
            test_page_severity_id: r.13,
        };
        // A page that starts now (`startUserNotificationRulesExecution`), not one promoted
        // from another policy's page, whose person was added as that one paged them.
        if r.14.as_deref() == Some(UserOnCallPageStatus::Scheduled.as_str()) {
            self.add_to_record_channels(&page).await;
        }

        // 2. Resolve rule type(s) & severity for this event.
        let (rule_types, is_incident_sev, severity_id) = self.resolve_rule_scope(&page).await?;

        // 3. Read GlobalConfig + Project notification flags.
        let allow_unverified_admin_phone: bool = sqlx::query_scalar(
            r#"SELECT "allowUnverifiedAdminPhoneNotifications"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_unavailable)?
        .unwrap_or(false);

        let disable_fallback: bool = sqlx::query_scalar(
            r#"SELECT "disableOnCallNotificationFallback"
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_unavailable)?
        .unwrap_or(false);

        let eval_policy = UserRuleEvaluationPolicy {
            allow_unverified_admin_added_phone: allow_unverified_admin_phone,
        };

        // 4. Load all eligible methods for this user.
        let available_methods = self
            .load_user_methods(project_uuid, user_uuid, eval_policy)
            .await?;
        let method_lookup: HashMap<(DispatchChannel, Uuid), &DispatchTargetMethod> =
            available_methods
                .iter()
                .map(|m| ((m.channel, m.method_id), m))
                .collect();

        // 5. Evaluate matching UserNotificationRule rows.
        //    Only rules that either opt out or reference a live, eligible method count as
        //    matched (`#14414` Finding 8: a dangling rule pointing to a deleted/unverified
        //    method must NOT silently suppress zero-rule fallback!).
        let rules = sqlx::query(
            r#"SELECT "_id", "notifyAfterMinutes", COALESCE("repeatEveryMinutes", 0) AS "repeatEveryMinutes",
                      COALESCE("isOptOut", false) AS "isOptOut",
                      "pushNotificationLevel",
                      "incidentSeverityId", "alertSeverityId",
                      "userEmailId", "userSmsId", "userCallId", "userPushId",
                      "userWhatsAppId", "userTelegramId", "userSlackId",
                      "userMicrosoftTeamsId", "userMattermostId",
                      "userWebhookId", "customNotificationChannelId"
               FROM "UserNotificationRule"
               WHERE "projectId" = $1 AND "userId" = $2
                 AND "ruleType" = ANY($3) AND "deletedAt" IS NULL
               ORDER BY "notifyAfterMinutes" ASC, "_id" ASC"#,
        )
        .bind(project_uuid)
        .bind(user_uuid)
        .bind(&rule_types)
        .fetch_all(&self.pool)
        .await
        .map_err(db_unavailable)?;

        let mut matched_any_live_rule = false;
        let mut has_delayed_or_repeating_rules = false;
        let mut claimed_keys: Vec<String> = Vec::new();
        let mut planned: Vec<(Option<Uuid>, Option<String>, &DispatchTargetMethod)> = Vec::new();
        let mut seen: HashSet<(DispatchChannel, Uuid)> = HashSet::new();

        for rule in &rules {
            let rule_id: Uuid = rule.try_get("_id").map_err(db_unavailable)?;
            let notify_after: i32 = rule.try_get("notifyAfterMinutes").unwrap_or(0);
            let repeat_every: i32 = rule.try_get("repeatEveryMinutes").unwrap_or(0);
            let opt_out: bool = rule.try_get("isOptOut").unwrap_or(false);
            let push_level: Option<String> = rule.try_get("pushNotificationLevel").ok().flatten();
            let inc_sev: Option<Uuid> = rule.try_get("incidentSeverityId").ok().flatten();
            let alert_sev: Option<Uuid> = rule.try_get("alertSeverityId").ok().flatten();
            let rule_sev = if is_incident_sev { inc_sev } else { alert_sev };
            if let Some(wanted) = severity_id {
                if rule_sev != Some(wanted) {
                    continue;
                }
            }
            if is_opted_out(Some(opt_out)) {
                return Ok(DispatchPageOutcome::Failed);
            }
            let candidates = [
                (
                    DispatchChannel::Email,
                    rule.try_get("userEmailId").ok().flatten(),
                ),
                (
                    DispatchChannel::Sms,
                    rule.try_get("userSmsId").ok().flatten(),
                ),
                (
                    DispatchChannel::Call,
                    rule.try_get("userCallId").ok().flatten(),
                ),
                (
                    DispatchChannel::Push,
                    rule.try_get("userPushId").ok().flatten(),
                ),
                (
                    DispatchChannel::WhatsApp,
                    rule.try_get("userWhatsAppId").ok().flatten(),
                ),
                (
                    DispatchChannel::Telegram,
                    rule.try_get("userTelegramId").ok().flatten(),
                ),
                (
                    DispatchChannel::Slack,
                    rule.try_get("userSlackId").ok().flatten(),
                ),
                (
                    DispatchChannel::MicrosoftTeams,
                    rule.try_get("userMicrosoftTeamsId").ok().flatten(),
                ),
                (
                    DispatchChannel::Mattermost,
                    rule.try_get("userMattermostId").ok().flatten(),
                ),
                (
                    DispatchChannel::Webhook,
                    rule.try_get("userWebhookId").ok().flatten(),
                ),
                (
                    DispatchChannel::CustomChannel,
                    rule.try_get("customNotificationChannelId").ok().flatten(),
                ),
            ];
            let live_methods: Vec<&DispatchTargetMethod> = candidates
                .into_iter()
                .filter_map(|(ch, mid_opt)| {
                    mid_opt.and_then(|mid| method_lookup.get(&(ch, mid)).copied())
                })
                .collect();
            if live_methods.is_empty() {
                // Rule references a deleted or unverified method — ignore it so fallback
                // or other live rules can still reach the responder (#14414 Finding 8).
                continue;
            }
            matched_any_live_rule = true;
            if repeat_every > 0 {
                has_delayed_or_repeating_rules = true;
            }
            if notify_after > 0 && !page.is_test_page {
                has_delayed_or_repeating_rules = true;
                continue;
            }
            for method in live_methods {
                if seen.insert((method.channel, method.method_id)) {
                    planned.push((Some(rule_id), push_level.clone(), method));
                }
            }
            claimed_keys.push(rule_id.to_string());
        }

        // 6. Zero-rule fallback via Node's `choose_fallback_methods` (#14110).
        if !matched_any_live_rule && (page.is_test_page || !disable_fallback) {
            let fallback_targets = self
                .select_zero_rule_fallback(project_uuid, user_uuid, &available_methods, eval_policy)
                .await?;
            if !fallback_targets.is_empty() {
                claimed_keys.push(FALLBACK_CLAIM_KEY.to_string());
            }
            for method in fallback_targets {
                if seen.insert((method.channel, method.method_id)) {
                    planned.push((None, None, method));
                }
            }
        }

        // Record executed rule claims + transition UserOnCallLog.status (`Executing` vs `Completed`).
        let now_str = Utc::now().to_rfc3339();
        for key in &claimed_keys {
            sqlx::query(
                r#"UPDATE "UserOnCallLog"
                   SET "executedNotificationRules" = jsonb_set(
                         COALESCE("executedNotificationRules", '{}'::jsonb),
                         ARRAY[$2::text],
                         to_jsonb($3::text),
                         TRUE
                       ),
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(page.user_on_call_log_id)
            .bind(key)
            .bind(&now_str)
            .execute(&self.pool)
            .await
            .map_err(db_unavailable)?;
        }

        if planned.is_empty() {
            if has_delayed_or_repeating_rules {
                sqlx::query(
                    r#"UPDATE "UserOnCallLog"
                       SET "status" = $2,
                           "statusMessage" = 'Waiting for scheduled notification rules.',
                           "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "status" IN ('Scheduled', 'Started')
                         AND "deletedAt" IS NULL"#,
                )
                .bind(page.user_on_call_log_id)
                .bind(UserOnCallPageStatus::Executing.as_str())
                .execute(&self.pool)
                .await
                .map_err(db_unavailable)?;
                self.mark_step_sent(page.execution_log_timeline_id).await?;
                return Ok(DispatchPageOutcome::WaitingForDelayedRules);
            }
            return Ok(DispatchPageOutcome::Failed);
        }

        // 7. Load rich record details once, insert UserOnCallLogTimeline ('Sending'),
        // deliver via ChannelDispatcher / WebPush / UnifiedPush, and CAS-settle.
        // Matching Node (`UserOnCallLogService.onCreateSuccess` + `UserNotificationRuleService`):
        // once a responder has eligible rule(s) or fallback channel(s) and each notification
        // timeline row is created and handed to the channel transport, `UserOnCallLog` transitions
        // to `Executing`/`Completed` and `OnCallDutyPolicyExecutionLogTimeline` transitions to
        // `"Notification Sent"` even if the downstream channel transport (e.g., unconfigured SMTP)
        // records an error on `UserOnCallLogTimeline` and `EmailLog`.
        let content = self.load_page_content(&page, message).await;
        let channel_dispatcher = self.build_channel_dispatcher().await;
        for (rule_id, push_level, target) in planned {
            let _ = self
                .deliver_one_timeline_with_content(
                    &channel_dispatcher,
                    &page,
                    &content,
                    rule_id,
                    target,
                    push_level.as_deref(),
                    message,
                    0,
                    true,
                )
                .await?;
        }

        let next_log_status = if has_delayed_or_repeating_rules {
            UserOnCallPageStatus::Executing.as_str()
        } else {
            UserOnCallPageStatus::Completed.as_str()
        };
        let next_log_msg = if has_delayed_or_repeating_rules {
            "Immediate notification rules executed; delayed rules pending."
        } else {
            "All notification rules executed."
        };
        sqlx::query(
            r#"UPDATE "UserOnCallLog"
               SET "status" = $2,
                   "statusMessage" = $3,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "status" IN ('Scheduled', 'Started')
                 AND "deletedAt" IS NULL"#,
        )
        .bind(page.user_on_call_log_id)
        .bind(next_log_status)
        .bind(next_log_msg)
        .execute(&self.pool)
        .await
        .map_err(db_unavailable)?;

        self.mark_step_sent(page.execution_log_timeline_id).await?;

        Ok(DispatchPageOutcome::Sent)
    }

    async fn dispatch_setup_reminder(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<(), DomainError> {
        let Some(mail) = &self.mail_service else {
            return Err(DomainError::ServiceUnavailable(
                SETUP_REMINDER_NOT_SENT_MESSAGE.to_string(),
            ));
        };
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let user_uuid = Uuid::parse_str(user_id.trim())
            .map_err(|_| DomainError::BadData("Invalid user ID.".to_string()))?;

        let user_row: Option<(Option<String>, String)> = sqlx::query_as(
            r#"SELECT "name", "email" FROM "User"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(user_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_unavailable)?;
        let Some((user_name, user_email)) = user_row else {
            return Err(DomainError::NotFound("User not found.".to_string()));
        };
        let user_email = user_email.trim().to_string();
        if user_email.is_empty() {
            return Err(DomainError::BadData(
                "This responder has no usable account email address.".to_string(),
            ));
        }

        let project_name: String = sqlx::query_scalar(
            r#"SELECT "name" FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_unavailable)?
        .unwrap_or_else(|| "your project".to_string());

        let greeting = user_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("there");
        let mut vars = Map::new();
        vars.insert("subject".to_string(), json!(SETUP_REMINDER_SUBJECT));
        vars.insert(
            "message".to_string(),
            json!(format!(
                "<p>Hi {},</p><p>Please finish setting up your on-call notification methods and rules in {} so on-call pages can reach you.</p>",
                escape_html(greeting),
                escape_html(&project_name),
            )),
        );

        let email = OutgoingEmail {
            to_email: user_email,
            envelope: EmailEnvelope {
                subject: SETUP_REMINDER_SUBJECT.to_string(),
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_string()),
                vars,
                ..EmailEnvelope::default()
            },
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            project_id: Some(project_uuid.to_string()),
            about: EmailAbout {
                user_id: Some(user_uuid.to_string()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };

        mail.send(&email, &options).await.map_err(|err| match err {
            EmailSendError::BadData(m) => DomainError::BadData(m),
            EmailSendError::ProjectBlocked(m) => DomainError::Forbidden(m),
            _ => DomainError::ServiceUnavailable(SETUP_REMINDER_NOT_SENT_MESSAGE.to_string()),
        })
    }

    async fn refresh_holiday_calendar(
        &self,
        calendar: &HolidayCalendarRecord,
    ) -> Result<(Vec<HolidayDates>, u16), DomainError> {
        let raw_url = calendar
            .calendar_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                encode_calendar_read_error(ExternalCalendarReadError::NotAllowed, None)
            })?;

        let (mut current_url, _host) = normalize_external_calendar_link(raw_url)
            .map_err(|_| encode_calendar_read_error(ExternalCalendarReadError::NotAllowed, None))?;
        let ssrf_policy = self.effective_calendar_ssrf_policy();

        let mut resp = None;
        for hop in 0..=MAX_HOLIDAY_CALENDAR_REDIRECTS {
            let resolved_ips = resolve_url_ips(&current_url).await.map_err(|_| {
                encode_calendar_read_error(ExternalCalendarReadError::Unreachable, None)
            })?;
            let validated = ssrf_policy
                .validate_url_and_ips(&current_url, &resolved_ips)
                .map_err(|err| match err {
                    SsrfError::ResolutionFailed(_) => {
                        encode_calendar_read_error(ExternalCalendarReadError::Unreachable, None)
                    }
                    _ => encode_calendar_read_error(ExternalCalendarReadError::NotAllowed, None),
                })?;

            let client = if let Some(url::Host::Domain(domain)) = validated.host() {
                ou_http_kit::trusting_process_roots(reqwest::Client::builder())
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(HOLIDAY_CALENDAR_FETCH_TIMEOUT)
                    .dns_resolver(Arc::new(PinnedDnsResolver::new(domain, resolved_ips)))
                    .build()
                    .map_err(|_| {
                        encode_calendar_read_error(ExternalCalendarReadError::Unreachable, None)
                    })?
            } else {
                self.http_client.clone()
            };

            let r = client
                .get(validated.as_str())
                .header(reqwest::header::ACCEPT, "text/calendar, text/plain;q=0.9")
                .send()
                .await
                .map_err(|err| {
                    if err.is_timeout() {
                        encode_calendar_read_error(ExternalCalendarReadError::Timeout, None)
                    } else {
                        encode_calendar_read_error(ExternalCalendarReadError::Unreachable, None)
                    }
                })?;

            let code = r.status().as_u16();
            if matches!(code, 301 | 302 | 303 | 307 | 308) {
                if hop >= MAX_HOLIDAY_CALENDAR_REDIRECTS {
                    return Err(encode_calendar_read_error(
                        ExternalCalendarReadError::TooManyRedirects,
                        Some(code),
                    ));
                }
                let loc = r
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        encode_calendar_read_error(
                            ExternalCalendarReadError::ServerError,
                            Some(code),
                        )
                    })?;
                let next_url = validated.join(loc).map_err(|_| {
                    encode_calendar_read_error(ExternalCalendarReadError::NotAllowed, None)
                })?;
                let (norm, _) =
                    normalize_external_calendar_link(next_url.as_str()).map_err(|_| {
                        encode_calendar_read_error(ExternalCalendarReadError::NotAllowed, None)
                    })?;
                current_url = norm;
                continue;
            }

            resp = Some(r);
            break;
        }

        let mut resp = resp.ok_or_else(|| {
            encode_calendar_read_error(ExternalCalendarReadError::TooManyRedirects, None)
        })?;
        let status = resp.status().as_u16();
        if !resp.status().is_success() {
            let code = match status {
                404 | 410 => ExternalCalendarReadError::NotFound,
                401 | 403 => ExternalCalendarReadError::AccessDenied,
                _ => ExternalCalendarReadError::ServerError,
            };
            return Err(encode_calendar_read_error(code, Some(status)));
        }

        if let Some(len) = resp.content_length() {
            if len as usize > MAX_HOLIDAY_CALENDAR_BYTES {
                return Err(encode_calendar_read_error(
                    ExternalCalendarReadError::TooLarge,
                    Some(status),
                ));
            }
        }

        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|err| {
            if err.is_timeout() {
                encode_calendar_read_error(ExternalCalendarReadError::Timeout, Some(status))
            } else {
                encode_calendar_read_error(ExternalCalendarReadError::Unreachable, Some(status))
            }
        })? {
            if buf.len().saturating_add(chunk.len()) > MAX_HOLIDAY_CALENDAR_BYTES {
                return Err(encode_calendar_read_error(
                    ExternalCalendarReadError::TooLarge,
                    Some(status),
                ));
            }
            buf.extend_from_slice(&chunk);
        }

        let text = String::from_utf8_lossy(&buf);
        let holidays = parse_ics_holidays_in_window(&text, Utc::now())?;
        Ok((holidays, status))
    }
}

impl LiveNotificationDispatcher {
    async fn resolve_rule_scope(
        &self,
        page: &LoadedPageRow,
    ) -> Result<(Vec<&'static str>, bool, Option<Uuid>), DomainError> {
        if let Some(inc_id) = page.incident_id {
            let sev: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "incidentSeverityId" FROM "Incident"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(inc_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_unavailable)?
            .flatten();
            return Ok((vec![PAGE_RULE_TYPES[0]], true, sev));
        }
        if let Some(ep_id) = page.incident_episode_id {
            let sev: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "incidentSeverityId" FROM "IncidentEpisode"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(ep_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_unavailable)?
            .flatten();
            return Ok((vec![PAGE_RULE_TYPES[1]], true, sev));
        }
        if let Some(alert_id) = page.alert_id {
            let sev: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "alertSeverityId" FROM "Alert"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(alert_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_unavailable)?
            .flatten();
            return Ok((vec![PAGE_RULE_TYPES[2]], false, sev));
        }
        if let Some(ep_id) = page.alert_episode_id {
            let sev: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "alertSeverityId" FROM "AlertEpisode"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(ep_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db_unavailable)?
            .flatten();
            return Ok((vec![PAGE_RULE_TYPES[3]], false, sev));
        }
        // Test page: check all 4 page rule types (optionally narrowed by testPageSeverityId).
        Ok((PAGE_RULE_TYPES.to_vec(), true, page.test_page_severity_id))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DispatchChannel {
    Push,
    Email,
    Slack,
    MicrosoftTeams,
    Mattermost,
    Sms,
    Call,
    WhatsApp,
    Telegram,
    Webhook,
    CustomChannel,
}

impl DispatchChannel {
    pub(crate) const fn timeline_column(self) -> &'static str {
        match self {
            Self::Push => "userPushId",
            Self::Email => "userEmailId",
            Self::Slack => "userSlackId",
            Self::MicrosoftTeams => "userMicrosoftTeamsId",
            Self::Mattermost => "userMattermostId",
            Self::Sms => "userSmsId",
            Self::Call => "userCallId",
            Self::WhatsApp => "userWhatsAppId",
            Self::Telegram => "userTelegramId",
            Self::Webhook => "userWebhookId",
            Self::CustomChannel => "customNotificationChannelId",
        }
    }

    pub(crate) const fn to_notification_channel(self) -> NotificationChannel {
        match self {
            Self::Push => NotificationChannel::Push,
            Self::Email => NotificationChannel::Email,
            Self::Slack => NotificationChannel::Slack,
            Self::MicrosoftTeams => NotificationChannel::MicrosoftTeams,
            Self::Mattermost => NotificationChannel::Mattermost,
            Self::Sms => NotificationChannel::Sms,
            Self::Call => NotificationChannel::Call,
            Self::WhatsApp => NotificationChannel::WhatsApp,
            Self::Telegram => NotificationChannel::Telegram,
            Self::Webhook => NotificationChannel::Webhook,
            Self::CustomChannel => NotificationChannel::CustomChannel,
        }
    }

    pub(crate) const fn from_notification_channel(ch: NotificationChannel) -> Self {
        match ch {
            NotificationChannel::Push => Self::Push,
            NotificationChannel::Email => Self::Email,
            NotificationChannel::Slack => Self::Slack,
            NotificationChannel::MicrosoftTeams => Self::MicrosoftTeams,
            NotificationChannel::Mattermost => Self::Mattermost,
            NotificationChannel::Sms => Self::Sms,
            NotificationChannel::Call => Self::Call,
            NotificationChannel::WhatsApp => Self::WhatsApp,
            NotificationChannel::Telegram => Self::Telegram,
            NotificationChannel::Webhook => Self::Webhook,
            NotificationChannel::CustomChannel => Self::CustomChannel,
        }
    }

    pub(crate) const fn delivery_channel(self) -> DeliveryChannel {
        match self {
            Self::Email => DeliveryChannel::Email,
            Self::Sms => DeliveryChannel::Sms,
            Self::Call => DeliveryChannel::Call,
            Self::Push => DeliveryChannel::Push,
            Self::WhatsApp => DeliveryChannel::WhatsApp,
            Self::Telegram => DeliveryChannel::Telegram,
            Self::Slack => DeliveryChannel::Slack,
            Self::MicrosoftTeams => DeliveryChannel::MicrosoftTeams,
            Self::Mattermost => DeliveryChannel::Mattermost,
            Self::Webhook => DeliveryChannel::Webhook,
            Self::CustomChannel => DeliveryChannel::CustomChannel,
        }
    }

    pub(crate) fn sending_message(self, destination: &str, repeat_number: u32) -> String {
        match self {
            Self::Email => format!("Sending email to {destination}."),
            Self::Sms => format!("Sending SMS to {destination}."),
            Self::Call => format!("Making a call to {destination}."),
            Self::WhatsApp => format!("Sending WhatsApp message to {destination}."),
            Self::Telegram => "Sending Telegram message.".to_string(),
            Self::Slack => "Sending Slack message.".to_string(),
            Self::MicrosoftTeams => "Sending Microsoft Teams message.".to_string(),
            Self::Mattermost => "Sending Mattermost message.".to_string(),
            Self::Push => {
                if repeat_number > 0 {
                    format!("Sending repeat push notification (#{repeat_number}).")
                } else {
                    "Sending push notification.".to_string()
                }
            }
            Self::Webhook | Self::CustomChannel => "Sending webhook notification.".to_string(),
        }
    }
}

pub(crate) struct DispatchTargetMethod {
    pub(crate) channel: DispatchChannel,
    pub(crate) method_id: Uuid,
    pub(crate) destination: String,
    pub(crate) extra: Option<String>,
    pub(crate) device_name: Option<String>,
    pub(crate) custom_channel_name: Option<String>,
    pub(crate) secret: Option<String>,
    pub(crate) is_critical: bool,
    pub(crate) critical_sound: Option<String>,
    pub(crate) critical_volume: Option<u8>,
    pub(crate) is_verified: bool,
    pub(crate) added_by_admin: bool,
}

impl DispatchTargetMethod {
    pub(crate) fn custom_channel_identity(&self) -> Option<CustomChannelIdentity> {
        if self.channel != DispatchChannel::CustomChannel {
            return None;
        }
        CustomChannelIdentity::of(
            self.method_id.to_string(),
            self.custom_channel_name.as_deref(),
        )
    }
}

pub(crate) struct LoadedPageRow {
    pub(crate) user_on_call_log_id: Uuid,
    pub(crate) project_id: Uuid,
    pub(crate) user_id: Uuid,
    pub(crate) execution_log_id: Uuid,
    pub(crate) policy_id: Option<Uuid>,
    pub(crate) execution_log_timeline_id: Uuid,
    pub(crate) escalation_rule_id: Option<Uuid>,
    pub(crate) event_type: String,
    pub(crate) incident_id: Option<Uuid>,
    pub(crate) alert_id: Option<Uuid>,
    pub(crate) incident_episode_id: Option<Uuid>,
    pub(crate) alert_episode_id: Option<Uuid>,
    pub(crate) is_test_page: bool,
    pub(crate) test_page_severity_id: Option<Uuid>,
}

impl LoadedPageRow {
    pub(crate) fn trigger_type(&self) -> Option<TriggerType> {
        if self.incident_id.is_some() {
            Some(TriggerType::Incident)
        } else if self.alert_id.is_some() {
            Some(TriggerType::Alert)
        } else if self.incident_episode_id.is_some() {
            Some(TriggerType::IncidentEpisode)
        } else if self.alert_episode_id.is_some() {
            Some(TriggerType::AlertEpisode)
        } else {
            None
        }
    }
}

struct PageContent {
    project_name: String,
    user_language: String,
    call_voice: Option<String>,
    record_number: String,
    record_title: String,
    record_description: String,
    root_cause: String,
    severity_name: String,
    severity_color: String,
    state_name: String,
    state_color: String,
    resources_affected: String,
    page_again_number: Option<i32>,
    page_message: Option<String>,
    is_observer_page: bool,
    triggered_by_name: Option<String>,
}

fn strip_duplicate_page_prefix(text: &str) -> &str {
    let trimmed = text.trim();
    for prefix in [
        "On-Call Page:",
        "on-call page:",
        "ON-CALL PAGE:",
        "OneUptime On-Call Page:",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let r = rest.trim();
            if !r.is_empty() {
                return r;
            }
        }
    }
    trimmed
}

#[cfg(test)]
fn decode_b64_flexible(raw: &str) -> Option<Vec<u8>> {
    let trimmed = raw.trim();
    URL_SAFE_NO_PAD
        .decode(trimmed)
        .or_else(|_| URL_SAFE.decode(trimmed))
        .or_else(|_| B64_STANDARD.decode(trimmed))
        .ok()
}

/// Assembles a standard RFC 5958 PKCS#8 v1 DER document for an EC P-256 keypair from
/// base64url/base64 VAPID public (65-byte uncompressed `0x04 || X || Y`) and private
/// (32-byte big-endian scalar) keys, as stored in `VAPID_PUBLIC_KEY` / `VAPID_PRIVATE_KEY`
/// or `"InstanceVapidKey"`.
#[cfg(test)]
pub(crate) fn assemble_p256_pkcs8_der(pub_b64: &str, priv_b64: &str) -> Option<Vec<u8>> {
    let pub_bytes = decode_b64_flexible(pub_b64)?;
    let priv_bytes = decode_b64_flexible(priv_b64)?;
    if pub_bytes.len() != 65 || pub_bytes[0] != 0x04 || priv_bytes.len() != 32 {
        return None;
    }
    let mut der = Vec::with_capacity(138);
    // SEQUENCE (135 bytes)
    der.extend_from_slice(&[0x30, 0x81, 0x87]);
    // INTEGER 0 (version)
    der.extend_from_slice(&[0x02, 0x01, 0x00]);
    // AlgorithmIdentifier: id-ecPublicKey (1.2.840.10045.2.1), prime256v1 (1.2.840.10045.3.1.7)
    der.extend_from_slice(&[
        0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86,
        0x48, 0xce, 0x3d, 0x03, 0x01, 0x07,
    ]);
    // OCTET STRING (109 bytes) wrapping ECPrivateKey SEQUENCE (107 bytes)
    der.extend_from_slice(&[0x04, 0x6d, 0x30, 0x6b]);
    // ECPrivateKey version INTEGER 1
    der.extend_from_slice(&[0x02, 0x01, 0x01]);
    // privateKey OCTET STRING (32 bytes)
    der.extend_from_slice(&[0x04, 0x20]);
    der.extend_from_slice(&priv_bytes);
    // [1] EXPLICIT BIT STRING (65-byte uncompressed public point, 0 unused bits)
    der.extend_from_slice(&[0xa1, 0x44, 0x03, 0x42, 0x00]);
    der.extend_from_slice(&pub_bytes);
    Some(der)
}

fn db_unavailable(err: sqlx::Error) -> DomainError {
    tracing::error!(error = %err, "live notification dispatcher: database error");
    DomainError::ServiceUnavailable(
        "Your request could not be completed right now. Please try again in a few minutes."
            .to_string(),
    )
}

fn fit(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

async fn resolve_url_ips(raw_url: &str) -> Result<Vec<IpAddr>, String> {
    let parsed = Url::parse(raw_url).map_err(|e| format!("Invalid URL: {e}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "URL is missing a host.".to_string())?;
    let bare = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    let addrs = tokio::net::lookup_host((bare, port))
        .await
        .map_err(|e| format!("Could not resolve host '{bare}': {e}"))?;
    let ips: Vec<IpAddr> = addrs.map(|sa| sa.ip()).collect();
    if ips.is_empty() {
        return Err(format!("DNS returned no addresses for '{bare}'."));
    }
    Ok(ips)
}

// ============================================================================
// RFC 5545 iCalendar (`.ics`) Parser & All-Day Recurrence Expander (#14417)
// ============================================================================

/// Parses an RFC 5545 iCalendar payload into deduplicated, sorted all-day [`HolidayDates`]
/// within the default window around `Utc::now()` (`[today - 90d, today + 365d]`).
pub fn parse_ics_holidays(ics: &str) -> Result<Vec<HolidayDates>, DomainError> {
    parse_ics_holidays_in_window(ics, Utc::now())
}

/// Parses an RFC 5545 iCalendar payload into deduplicated, sorted all-day [`HolidayDates`]
/// within `[now - EXTERNAL_CALENDAR_PAST_DAYS, now + EXTERNAL_CALENDAR_FUTURE_DAYS]`.
///
/// Parity with Node's `ExternalCalendarExpansion` + `HolidayCalendarUtil.fromCalendarEvents`:
/// - Unfolds RFC 5545 continuation lines (leading space/tab) and ignores nested `VALARM`.
/// - Keeps ONLY all-day events (`VALUE=DATE` / `YYYYMMDD`); timed meetings are ignored so a
///   mixed team calendar never turns a 1-hour meeting into a full-day holiday.
/// - Expands `RRULE` (`DAILY`, `WEEKLY`, `MONTHLY`, `YEARLY`, `INTERVAL`, `COUNT`, `UNTIL`,
///   `BYMONTH`, `BYMONTHDAY`, `BYDAY` including nth/negative ordinals like `4TH` / `-1MO`,
///   `BYSETPOS`, `WKST`), `RDATE`, `EXDATE`, `RECURRENCE-ID` overrides, and `STATUS:CANCELLED`.
/// - Enforces step limits (`50_000` per event / `200_000` total -> `TooComplex`), holiday span
///   cap (`<= 366` days), default name (`"Holiday"`), and total cap (`<= 1000`, keeping
///   upcoming holidays first and latest past holidays second).
pub fn parse_ics_holidays_in_window(
    ics: &str,
    now: DateTime<Utc>,
) -> Result<Vec<HolidayDates>, DomainError> {
    let normalized = ics.replace("\r\n", "\n").replace('\r', "\n");
    let mut unfolded: Vec<String> = Vec::new();
    for line in normalized.split('\n') {
        if let Some(rest) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            if let Some(prev) = unfolded.last_mut() {
                prev.push_str(rest);
                continue;
            }
        }
        unfolded.push(line.to_string());
    }

    let has_vcalendar = unfolded
        .iter()
        .any(|line| line.trim().eq_ignore_ascii_case("BEGIN:VCALENDAR"));
    if !has_vcalendar {
        return Err(encode_calendar_read_error(
            ExternalCalendarReadError::NotACalendar,
            None,
        ));
    }

    let today = now.date_naive();
    let window_start = today - Duration::days(EXTERNAL_CALENDAR_PAST_DAYS);
    let window_end = today + Duration::days(EXTERNAL_CALENDAR_FUTURE_DAYS);

    let mut raw_events: Vec<RawIcsEvent> = Vec::new();
    let mut current: Option<RawIcsEvent> = None;
    let mut nested_depth: usize = 0;

    for raw_line in &unfolded {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.eq_ignore_ascii_case("BEGIN:VEVENT") {
            current = Some(RawIcsEvent::default());
            nested_depth = 0;
            continue;
        }
        let Some(ev) = current.as_mut() else {
            continue;
        };
        if line.eq_ignore_ascii_case("END:VEVENT") {
            if let Some(finished) = current.take() {
                raw_events.push(finished);
            }
            nested_depth = 0;
            continue;
        }
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("BEGIN:") {
            nested_depth = nested_depth.saturating_add(1);
            continue;
        }
        if upper.starts_with("END:") {
            nested_depth = nested_depth.saturating_sub(1);
            continue;
        }
        if nested_depth > 0 {
            continue;
        }

        let Some((prop_part, value_part)) = line.split_once(':') else {
            continue;
        };
        let mut parts = prop_part.split(';');
        let prop_name = parts.next().unwrap_or("").trim().to_ascii_uppercase();
        let params: Vec<&str> = parts.collect();
        let value = value_part.trim();

        match prop_name.as_str() {
            "UID" => {
                if !value.is_empty() {
                    ev.uid = Some(value.to_string());
                }
            }
            "STATUS" => {
                if value.eq_ignore_ascii_case("CANCELLED") {
                    ev.cancelled = true;
                }
            }
            "DTSTART" => {
                ev.dtstart = parse_ics_temporal(value, &params);
            }
            "DTEND" => {
                ev.dtend = parse_ics_temporal(value, &params);
            }
            "DURATION" => {
                ev.duration = parse_ics_duration(value);
            }
            "SUMMARY" => {
                let unescaped = unescape_ics_text(value);
                let trimmed = unescaped.trim();
                if !trimmed.is_empty() {
                    ev.summary = Some(fit(trimmed, 100));
                }
            }
            "RRULE" => {
                if !value.is_empty() {
                    ev.rrule = Some(value.to_string());
                }
            }
            "RDATE" => {
                for item in value.split(',') {
                    if let Some(IcsTemporal::AllDay(day)) = parse_ics_temporal(item.trim(), &params)
                    {
                        ev.rdates.push(day);
                    }
                }
            }
            "EXDATE" => {
                for item in value.split(',') {
                    if let Some(day) = parse_ics_date_any(item.trim(), &params) {
                        ev.exdates.insert(day);
                    }
                }
            }
            "RECURRENCE-ID" => {
                ev.recurrence_id = parse_ics_date_any(value, &params);
            }
            _ => {}
        }
    }

    // Track (uid, recurrence_day) overrides so master recurrence instances on those dates
    // are replaced (or suppressed if the override has STATUS:CANCELLED).
    let mut overridden_instances: HashSet<(String, NaiveDate)> = HashSet::new();
    for ev in &raw_events {
        if let (Some(uid), Some(rec_day)) = (&ev.uid, ev.recurrence_id) {
            overridden_instances.insert((uid.clone(), rec_day));
        }
    }

    let mut total_steps: usize = 0;
    let mut expanded: Vec<(NaiveDate, NaiveDate, String)> = Vec::new();

    for ev in &raw_events {
        if ev.cancelled {
            continue;
        }
        // Only all-day events represent holidays; timed meetings are skipped (#14417 Finding 2).
        let Some(IcsTemporal::AllDay(start_day)) = ev.dtstart else {
            continue;
        };
        let span_days = compute_all_day_span_days(start_day, ev.dtend, ev.duration);
        let name = ev
            .summary
            .clone()
            .unwrap_or_else(|| HOLIDAY_DEFAULT_NAME.to_string());

        let mut start_dates: BTreeSet<NaiveDate> = BTreeSet::new();
        if let Some(ref rrule_str) = ev.rrule {
            if let Some(rule) = IcsRrule::parse(rrule_str) {
                let occs = expand_rrule_all_day(
                    start_day,
                    &rule,
                    window_start - Duration::days(span_days),
                    window_end,
                    &mut total_steps,
                )?;
                for d in occs {
                    start_dates.insert(d);
                }
            } else {
                start_dates.insert(start_day);
            }
        } else {
            start_dates.insert(start_day);
        }

        for &rd in &ev.rdates {
            start_dates.insert(rd);
        }

        for d in start_dates {
            if ev.exdates.contains(&d) {
                continue;
            }
            if ev.recurrence_id.is_none() {
                if let Some(ref uid) = ev.uid {
                    if overridden_instances.contains(&(uid.clone(), d)) {
                        continue;
                    }
                }
            }
            let end_day = d + Duration::days(span_days);
            // Keep occurrences intersecting [window_start, window_end].
            if end_day < window_start || d > window_end {
                continue;
            }
            expanded.push((d, end_day, name.clone()));
        }
    }

    expanded.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    expanded.dedup();

    // Enforce HOLIDAYS_PER_CALENDAR (1,000): keep upcoming (ends_on >= today) first,
    // then the most recent past holidays if room remains.
    if expanded.len() > HOLIDAYS_PER_CALENDAR {
        let mut upcoming: Vec<(NaiveDate, NaiveDate, String)> = Vec::new();
        let mut past: Vec<(NaiveDate, NaiveDate, String)> = Vec::new();
        for item in expanded {
            if item.1 >= today {
                upcoming.push(item);
            } else {
                past.push(item);
            }
        }
        upcoming.truncate(HOLIDAYS_PER_CALENDAR);
        let remaining = HOLIDAYS_PER_CALENDAR.saturating_sub(upcoming.len());
        if remaining > 0 && !past.is_empty() {
            let skip = past.len().saturating_sub(remaining);
            upcoming.extend(past.into_iter().skip(skip));
        }
        upcoming.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        expanded = upcoming;
    }

    let holidays = expanded
        .into_iter()
        .map(|(s, e, name)| HolidayDates {
            name: Some(name),
            starts_on: s.format("%Y-%m-%d").to_string(),
            ends_on: e.format("%Y-%m-%d").to_string(),
        })
        .collect();
    Ok(holidays)
}

#[derive(Debug, Default)]
struct RawIcsEvent {
    uid: Option<String>,
    cancelled: bool,
    dtstart: Option<IcsTemporal>,
    dtend: Option<IcsTemporal>,
    duration: Option<Duration>,
    summary: Option<String>,
    rrule: Option<String>,
    rdates: Vec<NaiveDate>,
    exdates: HashSet<NaiveDate>,
    recurrence_id: Option<NaiveDate>,
}

#[derive(Debug, Clone, Copy)]
enum IcsTemporal {
    AllDay(NaiveDate),
    DateTime(DateTime<Utc>),
}

/// Returns inclusive day offset (`0` for a 1-day holiday), clamped to `[0, HOLIDAY_MAX_LENGTH_IN_DAYS - 1]`.
fn compute_all_day_span_days(
    start_day: NaiveDate,
    end: Option<IcsTemporal>,
    duration: Option<Duration>,
) -> i64 {
    let midnight = |d: NaiveDate| NaiveDateTime::from(d).and_utc();
    let inclusive_end = match (end, duration) {
        (Some(IcsTemporal::AllDay(end_day)), _) => {
            let prev = end_day.pred_opt().unwrap_or(start_day);
            prev.max(start_day)
        }
        (Some(IcsTemporal::DateTime(end_dt)), _) => {
            let prev = (end_dt - Duration::nanoseconds(1)).date_naive();
            prev.max(start_day)
        }
        (None, Some(dur)) if dur > Duration::zero() => {
            let end_dt = ou_tz::later(midnight(start_day), Some(dur));
            (end_dt - Duration::nanoseconds(1))
                .date_naive()
                .max(start_day)
        }
        _ => start_day,
    };
    let max_offset = HOLIDAY_MAX_LENGTH_IN_DAYS - 1;
    (inclusive_end - start_day).num_days().clamp(0, max_offset)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RruleFreq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Debug, Clone, Copy)]
struct ByDaySpec {
    ordinal: Option<i32>,
    weekday: Weekday,
}

#[derive(Debug, Clone)]
struct IcsRrule {
    freq: RruleFreq,
    interval: u32,
    count: Option<usize>,
    until: Option<NaiveDate>,
    by_month: Vec<u32>,
    by_month_day: Vec<i32>,
    by_day: Vec<ByDaySpec>,
    by_set_pos: Vec<i32>,
    wkst: Weekday,
}

/// The longest interval a repeat is read with, in its own unit: days for two thousand years and
/// more. A calendar is somebody else's file, and may say any number.
const MAX_RRULE_INTERVAL: u32 = 1_000_000;

impl IcsRrule {
    fn parse(raw: &str) -> Option<Self> {
        let mut freq: Option<RruleFreq> = None;
        let mut interval: u32 = 1;
        let mut count: Option<usize> = None;
        let mut until: Option<NaiveDate> = None;
        let mut by_month: Vec<u32> = Vec::new();
        let mut by_month_day: Vec<i32> = Vec::new();
        let mut by_day: Vec<ByDaySpec> = Vec::new();
        let mut by_set_pos: Vec<i32> = Vec::new();
        let mut wkst = Weekday::Mon;

        for part in raw.split(';') {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let key = k.trim().to_ascii_uppercase();
            let val = v.trim();
            match key.as_str() {
                "FREQ" => {
                    freq = match val.to_ascii_uppercase().as_str() {
                        "DAILY" => Some(RruleFreq::Daily),
                        "WEEKLY" => Some(RruleFreq::Weekly),
                        "MONTHLY" => Some(RruleFreq::Monthly),
                        "YEARLY" => Some(RruleFreq::Yearly),
                        _ => None,
                    };
                }
                "INTERVAL" => {
                    if let Ok(n) = val.parse::<u32>() {
                        if n >= 1 {
                            interval = n.min(MAX_RRULE_INTERVAL);
                        }
                    }
                }
                "COUNT" => {
                    if let Ok(n) = val.parse::<usize>() {
                        count = Some(n);
                    }
                }
                "UNTIL" => {
                    until = parse_ics_date_any(val, &[]);
                }
                "BYMONTH" => {
                    for tok in val.split(',') {
                        if let Ok(m) = tok.trim().parse::<u32>() {
                            if (1..=12).contains(&m) {
                                by_month.push(m);
                            }
                        }
                    }
                }
                "BYMONTHDAY" => {
                    for tok in val.split(',') {
                        if let Ok(d) = tok.trim().parse::<i32>() {
                            if d != 0 && (-31..=31).contains(&d) {
                                by_month_day.push(d);
                            }
                        }
                    }
                }
                "BYDAY" => {
                    for tok in val.split(',') {
                        if let Some(spec) = parse_byday(tok.trim()) {
                            by_day.push(spec);
                        }
                    }
                }
                "BYSETPOS" => {
                    for tok in val.split(',') {
                        if let Ok(p) = tok.trim().parse::<i32>() {
                            if p != 0 {
                                by_set_pos.push(p);
                            }
                        }
                    }
                }
                "WKST" => {
                    if let Some(w) = parse_weekday_two(val) {
                        wkst = w;
                    }
                }
                _ => {}
            }
        }

        Some(Self {
            freq: freq?,
            interval,
            count,
            until,
            by_month,
            by_month_day,
            by_day,
            by_set_pos,
            wkst,
        })
    }
}

fn parse_weekday_two(s: &str) -> Option<Weekday> {
    match s.trim().to_ascii_uppercase().as_str() {
        "MO" => Some(Weekday::Mon),
        "TU" => Some(Weekday::Tue),
        "WE" => Some(Weekday::Wed),
        "TH" => Some(Weekday::Thu),
        "FR" => Some(Weekday::Fri),
        "SA" => Some(Weekday::Sat),
        "SU" => Some(Weekday::Sun),
        _ => None,
    }
}

fn parse_byday(tok: &str) -> Option<ByDaySpec> {
    let upper = tok.trim().to_ascii_uppercase();
    if upper.len() < 2 {
        return None;
    }
    let split_at = upper.len() - 2;
    let (ord_str, day_str) = upper.split_at(split_at);
    let weekday = parse_weekday_two(day_str)?;
    let ordinal = if ord_str.is_empty() {
        None
    } else {
        let n = ord_str.parse::<i32>().ok()?;
        if n == 0 || !(-53..=53).contains(&n) {
            return None;
        }
        Some(n)
    };
    Some(ByDaySpec { ordinal, weekday })
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (next_y, next_m) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
        return 30;
    };
    let Some(next_first) = NaiveDate::from_ymd_opt(next_y, next_m, 1) else {
        return 30;
    };
    (next_first - first).num_days().max(28) as u32
}

fn resolve_month_days(year: i32, month: u32, by_month_day: &[i32]) -> Vec<NaiveDate> {
    let dim = days_in_month(year, month) as i32;
    let mut out = BTreeSet::new();
    for &md in by_month_day {
        let day = if md > 0 { md } else { dim + 1 + md };
        if (1..=dim).contains(&day) {
            if let Some(d) = NaiveDate::from_ymd_opt(year, month, day as u32) {
                out.insert(d);
            }
        }
    }
    out.into_iter().collect()
}

fn resolve_byday_in_month(year: i32, month: u32, specs: &[ByDaySpec]) -> Vec<NaiveDate> {
    let dim = days_in_month(year, month);
    let mut by_wd: HashMap<Weekday, Vec<NaiveDate>> = HashMap::new();
    for d in 1..=dim {
        if let Some(date) = NaiveDate::from_ymd_opt(year, month, d) {
            by_wd.entry(date.weekday()).or_default().push(date);
        }
    }
    let mut out = BTreeSet::new();
    for spec in specs {
        let Some(list) = by_wd.get(&spec.weekday) else {
            continue;
        };
        match spec.ordinal {
            None => {
                for &d in list {
                    out.insert(d);
                }
            }
            Some(ord) if ord > 0 => {
                if let Some(&d) = list.get((ord - 1) as usize) {
                    out.insert(d);
                }
            }
            Some(ord) => {
                let back = (-ord) as usize;
                if back > 0 && back <= list.len() {
                    out.insert(list[list.len() - back]);
                }
            }
        }
    }
    out.into_iter().collect()
}

fn resolve_byday_in_year(year: i32, specs: &[ByDaySpec]) -> Vec<NaiveDate> {
    let mut by_wd: HashMap<Weekday, Vec<NaiveDate>> = HashMap::new();
    let Some(mut cur) = NaiveDate::from_ymd_opt(year, 1, 1) else {
        return Vec::new();
    };
    while cur.year() == year {
        by_wd.entry(cur.weekday()).or_default().push(cur);
        let Some(next) = cur.succ_opt() else {
            break;
        };
        cur = next;
    }
    let mut out = BTreeSet::new();
    for spec in specs {
        let Some(list) = by_wd.get(&spec.weekday) else {
            continue;
        };
        match spec.ordinal {
            None => {
                for &d in list {
                    out.insert(d);
                }
            }
            Some(ord) if ord > 0 => {
                if let Some(&d) = list.get((ord - 1) as usize) {
                    out.insert(d);
                }
            }
            Some(ord) => {
                let back = (-ord) as usize;
                if back > 0 && back <= list.len() {
                    out.insert(list[list.len() - back]);
                }
            }
        }
    }
    out.into_iter().collect()
}

fn apply_bysetpos(dates: Vec<NaiveDate>, by_set_pos: &[i32]) -> Vec<NaiveDate> {
    if by_set_pos.is_empty() || dates.is_empty() {
        return dates;
    }
    let mut out = BTreeSet::new();
    let len = dates.len();
    for &pos in by_set_pos {
        if pos > 0 {
            if let Some(&d) = dates.get((pos - 1) as usize) {
                out.insert(d);
            }
        } else if pos < 0 {
            let back = (-pos) as usize;
            if back > 0 && back <= len {
                out.insert(dates[len - back]);
            }
        }
    }
    out.into_iter().collect()
}

fn week_start_for(date: NaiveDate, wkst: Weekday) -> NaiveDate {
    let cur = date.weekday().num_days_from_monday() as i64;
    let start = wkst.num_days_from_monday() as i64;
    let diff = (cur - start).rem_euclid(7);
    date - Duration::days(diff)
}

fn expand_rrule_all_day(
    dtstart: NaiveDate,
    rule: &IcsRrule,
    window_start: NaiveDate,
    window_end: NaiveDate,
    total_steps: &mut usize,
) -> Result<Vec<NaiveDate>, DomainError> {
    let hard_end = match rule.until {
        Some(u) => u.min(window_end),
        None => window_end,
    };
    if dtstart > hard_end {
        return Ok(Vec::new());
    }
    let mut out: Vec<NaiveDate> = Vec::new();
    let mut emitted_count: usize = 0;
    let mut event_steps: usize = 0;

    let tick_step = |ev: &mut usize, tot: &mut usize| -> Result<(), DomainError> {
        *ev += 1;
        *tot += 1;
        if *ev > MAX_RECURRENCE_STEPS_PER_EVENT || *tot > MAX_RECURRENCE_STEPS_TOTAL {
            return Err(encode_calendar_read_error(
                ExternalCalendarReadError::TooComplex,
                None,
            ));
        }
        Ok(())
    };

    match rule.freq {
        RruleFreq::Daily => {
            let mut cur = dtstart;
            // Fast-forward only when COUNT is not set so COUNT remains exact.
            if rule.count.is_none() && cur < window_start {
                let gap = (window_start - cur).num_days();
                let step = i64::from(rule.interval);
                let jumps = gap / step;
                cur += Duration::days(jumps * step);
            }
            while cur <= hard_end {
                tick_step(&mut event_steps, total_steps)?;
                let matches_month =
                    rule.by_month.is_empty() || rule.by_month.contains(&cur.month());
                let matches_mday = rule.by_month_day.is_empty() || {
                    let dim = days_in_month(cur.year(), cur.month()) as i32;
                    let d = cur.day() as i32;
                    rule.by_month_day
                        .iter()
                        .any(|&md| (md > 0 && md == d) || (md < 0 && dim + 1 + md == d))
                };
                let matches_day = rule.by_day.is_empty()
                    || rule.by_day.iter().any(|b| b.weekday == cur.weekday());
                if matches_month && matches_mday && matches_day {
                    emitted_count += 1;
                    if cur >= window_start {
                        out.push(cur);
                    }
                    if rule.count.is_some_and(|c| emitted_count >= c) {
                        break;
                    }
                }
                cur += Duration::days(i64::from(rule.interval));
            }
        }
        RruleFreq::Weekly => {
            let mut wk = week_start_for(dtstart, rule.wkst);
            let weekdays: Vec<Weekday> = if rule.by_day.is_empty() {
                vec![dtstart.weekday()]
            } else {
                rule.by_day.iter().map(|b| b.weekday).collect()
            };
            if rule.count.is_none() && wk + Duration::days(6) < window_start {
                let gap_weeks = (window_start - wk).num_days() / 7;
                let step = i64::from(rule.interval);
                let jumps = (gap_weeks / step).saturating_sub(1);
                wk += Duration::days(jumps * step * 7);
            }
            while wk <= hard_end {
                tick_step(&mut event_steps, total_steps)?;
                let mut period_dates: Vec<NaiveDate> = Vec::new();
                for offset in 0..7 {
                    let cand = wk + Duration::days(offset);
                    if !weekdays.contains(&cand.weekday()) {
                        continue;
                    }
                    if !rule.by_month.is_empty() && !rule.by_month.contains(&cand.month()) {
                        continue;
                    }
                    period_dates.push(cand);
                }
                period_dates.sort();
                period_dates.dedup();
                let period_dates = apply_bysetpos(period_dates, &rule.by_set_pos);
                for cand in period_dates {
                    if cand < dtstart {
                        continue;
                    }
                    if cand > hard_end {
                        return Ok(out);
                    }
                    emitted_count += 1;
                    if cand >= window_start {
                        out.push(cand);
                    }
                    if rule.count.is_some_and(|c| emitted_count >= c) {
                        return Ok(out);
                    }
                }
                wk += Duration::days(i64::from(rule.interval) * 7);
            }
        }
        RruleFreq::Monthly => {
            let mut year = dtstart.year();
            let mut month = dtstart.month() as i32;
            if rule.count.is_none() && year < window_start.year() {
                let start_total = year * 12 + (month - 1);
                let win_total = window_start.year() * 12 + (window_start.month() as i32 - 1);
                let gap = (win_total - start_total).max(0);
                let step = rule.interval as i32;
                let jumps = (gap / step).saturating_sub(1);
                let jumped = start_total + jumps * step;
                year = jumped.div_euclid(12);
                month = jumped.rem_euclid(12) + 1;
            }
            loop {
                tick_step(&mut event_steps, total_steps)?;
                let Some(month_first) = NaiveDate::from_ymd_opt(year, month as u32, 1) else {
                    break;
                };
                if month_first > hard_end {
                    break;
                }
                if rule.by_month.is_empty() || rule.by_month.contains(&(month as u32)) {
                    let mut cands: Vec<NaiveDate> =
                        if !rule.by_day.is_empty() && !rule.by_month_day.is_empty() {
                            let md_set: HashSet<NaiveDate> =
                                resolve_month_days(year, month as u32, &rule.by_month_day)
                                    .into_iter()
                                    .collect();
                            resolve_byday_in_month(year, month as u32, &rule.by_day)
                                .into_iter()
                                .filter(|d| md_set.contains(d))
                                .collect()
                        } else if !rule.by_day.is_empty() {
                            resolve_byday_in_month(year, month as u32, &rule.by_day)
                        } else if !rule.by_month_day.is_empty() {
                            resolve_month_days(year, month as u32, &rule.by_month_day)
                        } else {
                            NaiveDate::from_ymd_opt(year, month as u32, dtstart.day())
                                .into_iter()
                                .collect()
                        };
                    cands.sort();
                    cands.dedup();
                    let cands = apply_bysetpos(cands, &rule.by_set_pos);
                    for cand in cands {
                        if cand < dtstart {
                            continue;
                        }
                        if cand > hard_end {
                            return Ok(out);
                        }
                        emitted_count += 1;
                        if cand >= window_start {
                            out.push(cand);
                        }
                        if rule.count.is_some_and(|c| emitted_count >= c) {
                            return Ok(out);
                        }
                    }
                }
                let next_total = year * 12 + (month - 1) + rule.interval as i32;
                year = next_total.div_euclid(12);
                month = next_total.rem_euclid(12) + 1;
            }
        }
        RruleFreq::Yearly => {
            let mut year = dtstart.year();
            if rule.count.is_none() && year < window_start.year() {
                let gap = window_start.year() - year;
                let step = rule.interval as i32;
                let jumps = (gap / step).saturating_sub(1);
                year += jumps * step;
            }
            while year <= hard_end.year() {
                tick_step(&mut event_steps, total_steps)?;
                let mut cands: Vec<NaiveDate> = Vec::new();
                if !rule.by_month.is_empty() {
                    let mut months = rule.by_month.clone();
                    months.sort();
                    months.dedup();
                    for m in months {
                        let month_cands =
                            if !rule.by_day.is_empty() && !rule.by_month_day.is_empty() {
                                let md_set: HashSet<NaiveDate> =
                                    resolve_month_days(year, m, &rule.by_month_day)
                                        .into_iter()
                                        .collect();
                                resolve_byday_in_month(year, m, &rule.by_day)
                                    .into_iter()
                                    .filter(|d| md_set.contains(d))
                                    .collect()
                            } else if !rule.by_day.is_empty() {
                                resolve_byday_in_month(year, m, &rule.by_day)
                            } else if !rule.by_month_day.is_empty() {
                                resolve_month_days(year, m, &rule.by_month_day)
                            } else {
                                NaiveDate::from_ymd_opt(year, m, dtstart.day())
                                    .into_iter()
                                    .collect()
                            };
                        cands.extend(month_cands);
                    }
                } else if !rule.by_day.is_empty() {
                    if rule.by_month_day.is_empty() {
                        cands.extend(resolve_byday_in_year(year, &rule.by_day));
                    } else {
                        let md_set: HashSet<NaiveDate> =
                            resolve_month_days(year, dtstart.month(), &rule.by_month_day)
                                .into_iter()
                                .collect();
                        cands.extend(
                            resolve_byday_in_month(year, dtstart.month(), &rule.by_day)
                                .into_iter()
                                .filter(|d| md_set.contains(d)),
                        );
                    }
                } else if !rule.by_month_day.is_empty() {
                    cands.extend(resolve_month_days(
                        year,
                        dtstart.month(),
                        &rule.by_month_day,
                    ));
                } else if let Some(d) =
                    NaiveDate::from_ymd_opt(year, dtstart.month(), dtstart.day())
                {
                    cands.push(d);
                }

                cands.sort();
                cands.dedup();
                let cands = apply_bysetpos(cands, &rule.by_set_pos);
                for cand in cands {
                    if cand < dtstart {
                        continue;
                    }
                    if cand > hard_end {
                        return Ok(out);
                    }
                    emitted_count += 1;
                    if cand >= window_start {
                        out.push(cand);
                    }
                    if rule.count.is_some_and(|c| emitted_count >= c) {
                        return Ok(out);
                    }
                }
                year += rule.interval as i32;
            }
        }
    }

    Ok(out)
}

fn parse_ics_date_any(value: &str, params: &[&str]) -> Option<NaiveDate> {
    match parse_ics_temporal(value, params)? {
        IcsTemporal::AllDay(d) => Some(d),
        IcsTemporal::DateTime(dt) => Some(dt.date_naive()),
    }
}

fn parse_ics_temporal(value: &str, params: &[&str]) -> Option<IcsTemporal> {
    let is_date_param = params
        .iter()
        .any(|p| p.trim().eq_ignore_ascii_case("VALUE=DATE"));

    if is_date_param || (value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit())) {
        let day = NaiveDate::parse_from_str(value, "%Y%m%d").ok()?;
        return Some(IcsTemporal::AllDay(day));
    }

    if let Some(stripped) = value.strip_suffix('Z').or_else(|| value.strip_suffix('z')) {
        let naive = NaiveDateTime::parse_from_str(stripped, "%Y%m%dT%H%M%S").ok()?;
        return Some(IcsTemporal::DateTime(Utc.from_utc_datetime(&naive)));
    }

    if let Ok(naive) = NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S") {
        return Some(IcsTemporal::DateTime(Utc.from_utc_datetime(&naive)));
    }

    None
}

/// Parses an RFC 5545 positive duration like `P1D`, `P2W`, `PT8H30M`, `P1DT12H`.
fn parse_ics_duration(raw: &str) -> Option<Duration> {
    let trimmed = raw.trim();
    if trimmed.starts_with('-') {
        return None;
    }
    let body = trimmed
        .strip_prefix('+')
        .unwrap_or(trimmed)
        .strip_prefix('P')
        .or_else(|| trimmed.strip_prefix('p'))?;
    if body.is_empty() {
        return None;
    }
    let mut in_time = false;
    let mut num_buf = String::new();
    let mut total_secs: i64 = 0;
    let mut parsed_any = false;
    for ch in body.chars() {
        if ch == 'T' || ch == 't' {
            in_time = true;
            continue;
        }
        if ch.is_ascii_digit() {
            num_buf.push(ch);
            continue;
        }
        let n: i64 = num_buf.parse().ok()?;
        num_buf.clear();
        let unit_secs = match (in_time, ch.to_ascii_uppercase()) {
            (false, 'W') => 7 * 86_400,
            (false, 'D') => 86_400,
            (true, 'H') => 3_600,
            (true, 'M') => 60,
            (true, 'S') => 1,
            _ => return None,
        };
        total_secs = total_secs.checked_add(n.checked_mul(unit_secs)?)?;
        parsed_any = true;
    }
    if !parsed_any || !num_buf.is_empty() {
        return None;
    }
    Duration::try_seconds(total_secs)
}

fn unescape_ics_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push(' '),
                Some(',') => out.push(','),
                Some(';') => out.push(';'),
                Some('\\') => out.push('\\'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page of nobody in particular, for the records named.
    fn page_for(records: [Option<Uuid>; 4]) -> LoadedPageRow {
        let [incident_id, alert_id, incident_episode_id, alert_episode_id] = records;
        LoadedPageRow {
            user_on_call_log_id: Uuid::nil(),
            project_id: Uuid::from_u128(7),
            user_id: Uuid::nil(),
            execution_log_id: Uuid::nil(),
            policy_id: None,
            execution_log_timeline_id: Uuid::nil(),
            escalation_rule_id: None,
            event_type: "Incident Created".to_string(),
            incident_id,
            alert_id,
            incident_episode_id,
            alert_episode_id,
            is_test_page: false,
            test_page_severity_id: None,
        }
    }

    #[test]
    fn a_page_adds_its_person_to_the_channels_of_the_one_record_it_is_for() {
        let id = Some(Uuid::from_u128(42));
        let cases = [
            ([id, None, None, None], WorkspaceEventType::Incident),
            ([None, id, None, None], WorkspaceEventType::Alert),
            ([None, None, id, None], WorkspaceEventType::IncidentEpisode),
            ([None, None, None, id], WorkspaceEventType::AlertEpisode),
        ];
        for (records, event_type) in cases {
            assert_eq!(
                paged_record(&page_for(records)),
                Some(WorkspaceRecord::new(
                    Uuid::from_u128(7).to_string(),
                    event_type,
                    Uuid::from_u128(42).to_string(),
                ))
            );
        }
        // A page for no record, or for two, adds nobody anywhere.
        assert_eq!(paged_record(&page_for([None; 4])), None);
        assert_eq!(paged_record(&page_for([id, id, None, None])), None);
    }

    fn utc_date(y: i32, m: u32, d: u32) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
        let nd = NaiveDate::from_ymd_opt(y, m, d).ok_or("invalid test date")?;
        Ok(NaiveDateTime::from(nd).and_utc())
    }

    #[test]
    fn parses_all_day_events_ignores_timed_meetings_and_expands_rrule_rdate_exdate_overrides(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let ics = concat!(
            "BEGIN:VCALENDAR\r\n",
            "VERSION:2.0\r\n",
            "PRODID:-//OneUptime//Holidays//EN\r\n",
            // Annual fixed holiday starting in 2020 -> must expand into 2026!
            "BEGIN:VEVENT\r\n",
            "UID:xmas@example.com\r\n",
            "DTSTART;VALUE=DATE:20201225\r\n",
            "DTEND;VALUE=DATE:20201226\r\n",
            "RRULE:FREQ=YEARLY\r\n",
            "SUMMARY:Christmas\r\n",
            "  Day\\, Observed\r\n",
            "BEGIN:VALARM\r\n",
            "TRIGGER:-PT15M\r\n",
            "DURATION:PT5M\r\n",
            "SUMMARY:Alarm text that must not overwrite VEVENT summary\r\n",
            "END:VALARM\r\n",
            "END:VEVENT\r\n",
            // US Thanksgiving: 4th Thursday of November (2026-11-26)
            "BEGIN:VEVENT\r\n",
            "UID:thanksgiving@example.com\r\n",
            "DTSTART;VALUE=DATE:20201126\r\n",
            "DTEND;VALUE=DATE:20201127\r\n",
            "RRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=4TH\r\n",
            "SUMMARY:Thanksgiving\r\n",
            "END:VEVENT\r\n",
            // US Memorial Day: last Monday of May (2026-05-25)
            "BEGIN:VEVENT\r\n",
            "UID:memorial@example.com\r\n",
            "DTSTART;VALUE=DATE:20200525\r\n",
            "DTEND;VALUE=DATE:20200526\r\n",
            "RRULE:FREQ=YEARLY;BYMONTH=5;BYDAY=-1MO\r\n",
            "SUMMARY:Memorial Day\r\n",
            "END:VEVENT\r\n",
            // Recurring holiday with EXDATE & RDATE & RECURRENCE-ID override
            "BEGIN:VEVENT\r\n",
            "UID:newyear@example.com\r\n",
            "DTSTART;VALUE=DATE:20260101\r\n",
            "DURATION:P2D\r\n",
            "RRULE:FREQ=YEARLY;COUNT=2\r\n",
            "EXDATE;VALUE=DATE:20270101\r\n",
            "RDATE;VALUE=DATE:20260619\r\n",
            "SUMMARY:New Year Holiday\r\n",
            "END:VEVENT\r\n",
            // Timed meeting MUST be ignored (#14417 Finding 2)
            "BEGIN:VEVENT\r\n",
            "UID:standup@example.com\r\n",
            "DTSTART:20260704T090000Z\r\n",
            "DTEND:20260704T100000Z\r\n",
            "SUMMARY:Team Standup\r\n",
            "END:VEVENT\r\n",
            // Cancelled holiday MUST be ignored
            "BEGIN:VEVENT\r\n",
            "UID:cancelled@example.com\r\n",
            "STATUS:CANCELLED\r\n",
            "DTSTART;VALUE=DATE:20260801\r\n",
            "DTEND;VALUE=DATE:20260802\r\n",
            "SUMMARY:Cancelled Day\r\n",
            "END:VEVENT\r\n",
            "END:VCALENDAR\r\n",
        );

        let now = utc_date(2026, 3, 1)?;
        let holidays = parse_ics_holidays_in_window(ics, now)?;
        assert!(
            !holidays
                .iter()
                .any(|h| h.name.as_deref() == Some("Team Standup")),
            "timed meetings must not be imported as holidays"
        );
        assert!(
            !holidays
                .iter()
                .any(|h| h.name.as_deref() == Some("Cancelled Day")),
            "cancelled events must not be imported"
        );
        assert!(holidays.iter().any(|h| {
            h.name.as_deref() == Some("New Year Holiday")
                && h.starts_on == "2026-01-01"
                && h.ends_on == "2026-01-02"
        }));
        assert!(holidays.iter().any(|h| {
            h.name.as_deref() == Some("New Year Holiday")
                && h.starts_on == "2026-06-19"
                && h.ends_on == "2026-06-20"
        }));
        assert!(
            !holidays.iter().any(|h| h.starts_on == "2027-01-01"),
            "EXDATE must exclude 2027-01-01"
        );
        assert!(holidays.iter().any(|h| {
            h.name.as_deref() == Some("Memorial Day")
                && h.starts_on == "2026-05-25"
                && h.ends_on == "2026-05-25"
        }));
        assert!(holidays.iter().any(|h| {
            h.name.as_deref() == Some("Thanksgiving")
                && h.starts_on == "2026-11-26"
                && h.ends_on == "2026-11-26"
        }));
        assert!(holidays.iter().any(|h| {
            h.name.as_deref() == Some("Christmas Day, Observed")
                && h.starts_on == "2026-12-25"
                && h.ends_on == "2026-12-25"
        }));

        let err = parse_ics_holidays_in_window("not an ics file", now)
            .err()
            .ok_or("expected invalid ics to fail")?;
        assert_eq!(
            parse_calendar_read_error(&err).0,
            ExternalCalendarReadError::NotACalendar
        );
        Ok(())
    }

    #[test]
    fn recurrence_id_override_replaces_master_occurrence() -> Result<(), Box<dyn std::error::Error>>
    {
        let ics = concat!(
            "BEGIN:VCALENDAR\r\n",
            "BEGIN:VEVENT\r\n",
            "UID:company-day@example.com\r\n",
            "DTSTART;VALUE=DATE:20260401\r\n",
            "DTEND;VALUE=DATE:20260402\r\n",
            "RRULE:FREQ=MONTHLY;COUNT=2\r\n",
            "SUMMARY:Company Day\r\n",
            "END:VEVENT\r\n",
            "BEGIN:VEVENT\r\n",
            "UID:company-day@example.com\r\n",
            "RECURRENCE-ID;VALUE=DATE:20260501\r\n",
            "DTSTART;VALUE=DATE:20260504\r\n",
            "DTEND;VALUE=DATE:20260505\r\n",
            "SUMMARY:Company Day Moved\r\n",
            "END:VEVENT\r\n",
            "END:VCALENDAR\r\n",
        );
        let holidays = parse_ics_holidays_in_window(ics, utc_date(2026, 4, 1)?)?;
        assert_eq!(holidays.len(), 2);
        assert_eq!(holidays[0].starts_on, "2026-04-01");
        assert_eq!(holidays[0].name.as_deref(), Some("Company Day"));
        assert_eq!(holidays[1].starts_on, "2026-05-04");
        assert_eq!(holidays[1].name.as_deref(), Some("Company Day Moved"));
        Ok(())
    }

    #[test]
    fn normalizes_webcal_and_parses_structured_calendar_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (norm, host) = normalize_external_calendar_link("webcal://CAL.Example.COM/us.ics#frag")
            .map_err(|e| format!("normalize failed: {e}"))?;
        assert_eq!(norm, "https://cal.example.com/us.ics");
        assert_eq!(host, "cal.example.com");
        assert!(normalize_external_calendar_link("ftp://example.com/a.ics").is_err());

        let err = encode_calendar_read_error(ExternalCalendarReadError::NotFound, Some(404));
        assert_eq!(
            parse_calendar_read_error(&err),
            (ExternalCalendarReadError::NotFound, Some(404))
        );
        Ok(())
    }

    #[test]
    fn assembles_valid_p256_pkcs8_der_for_vapid() -> Result<(), Box<dyn std::error::Error>> {
        // Test vector: private scalar = 1, public point = P-256 generator G.
        let mut priv_bytes = [0u8; 32];
        priv_bytes[31] = 1;
        let pub_bytes: [u8; 65] = [
            0x04, // uncompressed
            0x6b, 0x17, 0xd1, 0xf2, 0xe1, 0x2c, 0x42, 0x47, 0xf8, 0xbc, 0xe6, 0xe5, 0x63, 0xa4,
            0x40, 0xf2, 0x77, 0x03, 0x7d, 0x81, 0x2d, 0xeb, 0x33, 0xa0, 0xf4, 0xa1, 0x39, 0x45,
            0xd8, 0x98, 0xc2, 0x96, // Gx
            0x4f, 0xe3, 0x42, 0xe2, 0xfe, 0x1a, 0x7f, 0x9b, 0x8e, 0xe7, 0xeb, 0x4a, 0x7c, 0x0f,
            0x9e, 0x16, 0x2b, 0xce, 0x33, 0x57, 0x6b, 0x31, 0x5e, 0xce, 0xcb, 0xb6, 0x40, 0x68,
            0x37, 0xbf, 0x51, 0xf5, // Gy
        ];
        let der = assemble_p256_pkcs8_der(
            &URL_SAFE_NO_PAD.encode(pub_bytes),
            &URL_SAFE_NO_PAD.encode(priv_bytes),
        )
        .ok_or("failed to assemble PKCS#8 DER")?;
        let auth = ou_notifications::messaging_push::build_vapid_authorization(
            "https://fcm.googleapis.com/fcm/send/test",
            "mailto:oncall@example.com",
            &der,
            1_700_000_000,
        )?;
        assert!(auth.starts_with("vapid t="));
        assert!(auth.contains(", k="));
        Ok(())
    }

    /// Somebody else's calendar may say any number: its holidays are read, whatever they say.
    #[test]
    fn a_calendar_with_any_numbers_is_read() -> Result<(), Box<dyn std::error::Error>> {
        let now = utc_date(2026, 12, 17)?;
        for number in [
            "4294967295",
            "1000000",
            "99999999999999",
            "9223372036854775807",
        ] {
            let mut ics = "BEGIN:VCALENDAR\r\n".to_string();
            for freq in ["DAILY", "WEEKLY", "MONTHLY", "YEARLY"] {
                ics.push_str(&format!(
                    "BEGIN:VEVENT\r\nUID:{freq}\r\nDTSTART;VALUE=DATE:20261224\r\nRRULE:FREQ={freq};INTERVAL={number}\r\nSUMMARY:{freq}\r\nEND:VEVENT\r\n"
                ));
            }
            for unit in ["PREFIXD", "PREFIXW", "PTPREFIXH", "PTPREFIXS"] {
                let length = unit.replace("PREFIX", number);
                let length = if length.starts_with("PT") {
                    length
                } else {
                    format!("P{length}")
                };
                ics.push_str(&format!(
                    "BEGIN:VEVENT\r\nUID:{unit}\r\nDTSTART;VALUE=DATE:20261225\r\nDURATION:{length}\r\nSUMMARY:{unit}\r\nEND:VEVENT\r\n"
                ));
            }
            ics.push_str("END:VCALENDAR\r\n");
            let holidays = parse_ics_holidays_in_window(&ics, now)
                .map_err(|err| format!("{number}: {err}"))?;
            for name in [
                "DAILY",
                "WEEKLY",
                "MONTHLY",
                "YEARLY",
                "PREFIXD",
                "PTPREFIXS",
            ] {
                assert!(
                    holidays
                        .iter()
                        .any(|holiday| holiday.name.as_deref() == Some(name)),
                    "{number} {name}: {holidays:?}"
                );
            }
        }
        Ok(())
    }
}
