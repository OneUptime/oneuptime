//! Live [`NotificationDispatcher`] over PostgreSQL, `ou-notifications` transports,
//! `ou-http-kit` SSRF/DNS-pinning guards, and RFC 5545 iCalendar parsing.
//!
//! Dispatches on-call pages (`dispatch_page`), on-call setup reminders
//! (`dispatch_setup_reminder`), and external holiday calendar refreshes
//! (`refresh_holiday_calendar`).

use crate::page_links::{sign_page_link_token, PAGE_LINK_TOKEN_PARAM};
use crate::schedule_math::HolidayDates;
use crate::state::{
    DomainError, HolidayCalendarRecord, NotificationDispatcher, SETUP_REMINDER_NOT_SENT_MESSAGE,
};
use crate::twilio::TwilioAccountSource;
use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use ou_config::EnvSource;
use ou_http_kit::ssrf::{PinnedDnsResolver, SsrfPolicy};
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{
    EmailSendError, EmailSendOptions, MailService, OutgoingEmail,
};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::{
    ExpoPlatform, ExpoPushClient, ExpoPushTarget, PushDeliveryLevel, TelegramClient, WhatsAppClient,
};
use ou_notifications::rules::{
    choose_fallback_methods, is_method_eligible_for_delivery, is_opted_out, FallbackChannelPolicy,
    NotificationChannel, UserNotificationMethod, UserOnCallPageStatus, UserRuleEvaluationPolicy,
    WorkspacePlatform, FALLBACK_CLAIM_KEY,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::voice_sms::{sign_keypad_token, TwimlStep};
use ou_workers::user_notifications::{
    record_timeline_send_result, ChannelDispatcher, NotificationAbout,
};
use serde_json::{json, Map};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use url::Url;
use uuid::Uuid;

/// Prefix of values encrypted by OneUptime (`ENCRYPTED_VALUE_PREFIX`).
const ENCRYPTED_VALUE_PREFIX: &str = "U2FsdGVkX1";

/// Maximum external holiday calendar payload size: 2 MiB.
pub const MAX_HOLIDAY_CALENDAR_BYTES: usize = 2 * 1024 * 1024;

/// Timeout for fetching an external holiday calendar link.
const HOLIDAY_CALENDAR_FETCH_TIMEOUT: StdDuration = StdDuration::from_secs(15);

/// Subject used when sending an on-call setup reminder email.
pub const SETUP_REMINDER_SUBJECT: &str = "Finish setting up your on-call notifications";

/// Default Expo Push API send endpoint.
const DEFAULT_EXPO_SEND_URL: &str = "https://exp.host/--/api/v2/push/send";

/// Default Expo Push API receipts endpoint.
const DEFAULT_EXPO_RECEIPTS_URL: &str = "https://exp.host/--/api/v2/push/getReceipts";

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
    telegram_client: TelegramClient,
    whatsapp_client: WhatsAppClient,
    slack_client: SlackClient,
    teams_client: MicrosoftTeamsClient,
    twilio_base_url: Option<String>,
    webhook_ssrf_policy: SsrfPolicy,
    calendar_ssrf_policy: SsrfPolicy,
    http_client: reqwest::Client,
    billing_enabled: bool,
    public_base_url: String,
    signing_key: String,
    env: Option<EnvSource>,
}

impl fmt::Debug for LiveNotificationDispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveNotificationDispatcher")
            .field("has_mail_service", &self.mail_service.is_some())
            .field("twilio_accounts", &self.twilio_accounts)
            .field("webhook_ssrf_policy", &self.webhook_ssrf_policy)
            .field("calendar_ssrf_policy", &self.calendar_ssrf_policy)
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
        Self {
            pool,
            mail_service,
            twilio_accounts,
            encryption_secret: enc,
            previous_encryption_secret: previous_encryption_secret.filter(|s| !s.is_empty()),
            expo_push_client: ExpoPushClient::new(
                DEFAULT_EXPO_SEND_URL,
                DEFAULT_EXPO_RECEIPTS_URL,
                None,
            ),
            telegram_client: TelegramClient::default(),
            whatsapp_client: WhatsAppClient::default(),
            slack_client: SlackClient::new(DEFAULT_SLACK_API_BASE_URL, true),
            teams_client: MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, true),
            twilio_base_url: None,
            webhook_ssrf_policy: SsrfPolicy::default(),
            calendar_ssrf_policy: SsrfPolicy::default(),
            http_client,
            billing_enabled: false,
            public_base_url: "http://localhost".to_string(),
            signing_key,
            env: None,
        }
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
        // Populate GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER / GLOBAL_TWILIO_SMS_PHONE_NUMBERS
        // from GlobalConfig if not set in env, so server-wide Twilio calls/SMS work (#14109).
        if env
            .get_non_empty("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER")
            .is_none()
        {
            let gc_phones: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                r#"SELECT "twilioPrimaryPhoneNumber", "twilioSecondaryPhoneNumbers"
                   FROM "GlobalConfig"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(GLOBAL_CONFIG_ID)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten();
            if let Some((primary, secondary)) = gc_phones {
                if let Some(primary) = primary.filter(|s| !s.trim().is_empty()) {
                    env.set("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", primary);
                }
                if env
                    .get_non_empty("GLOBAL_TWILIO_SMS_PHONE_NUMBERS")
                    .is_none()
                {
                    if let Some(sec) = secondary.filter(|s| !s.trim().is_empty()) {
                        env.set("GLOBAL_TWILIO_SMS_PHONE_NUMBERS", sec);
                    }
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
        .with_expo_push_client(self.expo_push_client.clone())
        .with_telegram_client(self.telegram_client.clone())
        .with_whatsapp_client(self.whatsapp_client.clone())
        .with_slack_client(self.slack_client.clone())
        .with_teams_client(self.teams_client.clone())
        .with_ssrf_policy(self.webhook_ssrf_policy.clone());
        if let Some(ref base) = self.twilio_base_url {
            dispatcher = dispatcher.with_twilio_base_url(base.clone());
        }
        dispatcher
    }

    /// Overrides the SSRF policy used when fetching external holiday calendars (e.g., to
    /// allow loopback test servers).
    pub fn with_calendar_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.calendar_ssrf_policy = policy;
        self
    }

    /// Overrides the SSRF policy used when delivering user/custom webhooks.
    pub fn with_webhook_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.webhook_ssrf_policy = policy;
        self
    }

    /// Overrides the Expo Push client (e.g., pointing at a local mock server in tests).
    pub fn with_expo_push_client(mut self, client: ExpoPushClient) -> Self {
        self.expo_push_client = client;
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

    fn decrypt_secret(&self, stored: Option<String>) -> Option<String> {
        stored.and_then(|value| {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return None;
            }
            if trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) {
                ou_crypto::decrypt_with_rotation(
                    trimmed,
                    &self.encryption_secret,
                    self.previous_encryption_secret.as_deref(),
                )
                .ok()
                .filter(|s| !s.is_empty())
            } else {
                Some(trimmed.to_string())
            }
        })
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

        // Push
        let pushes: Vec<(Uuid, String, String, bool, bool)> = sqlx::query_as(
            r#"SELECT "_id", "deviceToken", "deviceType", "isVerified", "isCriticalAlertEnabled"
               FROM "UserPush"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_unavailable)?;
        for (id, token, device_type, is_verified, is_critical) in pushes {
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
                    secret: None,
                    is_critical,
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
                    secret: None,
                    is_critical: false,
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
                    secret: None,
                    is_critical: false,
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
                    secret: None,
                    is_critical: false,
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
                    secret: None,
                    is_critical: false,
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
                    secret: None,
                    is_critical: false,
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
                    secret: None,
                    is_critical: false,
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
                    secret: None,
                    is_critical: false,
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
                    secret: None,
                    is_critical: false,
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
            out.push(DispatchTargetMethod {
                channel: DispatchChannel::Webhook,
                method_id: id,
                destination: url,
                extra: None,
                secret: self.decrypt_secret(secret),
                is_critical: false,
                is_verified: true,
                added_by_admin: false,
            });
        }

        // CustomNotificationChannel (enabled + pageEveryoneByDefault or referenced by a rule)
        let custom_channels: Vec<(Uuid, Option<String>, String, bool)> = sqlx::query_as(
            r#"SELECT "_id", "webhookUrl", "secret", "pageEveryoneByDefault"
               FROM "CustomNotificationChannel"
               WHERE "isEnabled" = true AND "deletedAt" IS NULL
               ORDER BY "name" ASC, "_id" ASC"#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_unavailable)?;
        for (id, url, secret, pages_everyone) in custom_channels {
            if let Some(url) = url.filter(|u| !u.trim().is_empty()) {
                out.push(DispatchTargetMethod {
                    channel: DispatchChannel::CustomChannel,
                    method_id: id,
                    destination: url,
                    extra: Some(if pages_everyone {
                        "everyone".to_string()
                    } else {
                        "explicit".to_string()
                    }),
                    secret: self.decrypt_secret(Some(secret)),
                    is_critical: false,
                    is_verified: true,
                    added_by_admin: false,
                });
            }
        }

        Ok(out)
    }

    /// Sends one notification via [`ChannelDispatcher`] (writing the channel's log
    /// table, enforcing project switches/balance, using `AlternativeTelephonyDispatcher`
    /// where configured, rendering Node's Handlebars/TwiML/WhatsApp templates with
    /// signed `pageToken`/`keypadToken` links, and updating `UserOnCallLogTimeline`
    /// via optimistic CAS).
    async fn deliver_to_method(
        &self,
        channel_dispatcher: &ChannelDispatcher,
        page: &LoadedPageRow,
        timeline_id: Uuid,
        target: &DispatchTargetMethod,
        message: &str,
        repeat_number: u32,
    ) -> Result<String, String> {
        let now = Utc::now();
        let page_token = if !self.signing_key.is_empty() {
            sign_page_link_token(&self.signing_key, &timeline_id.to_string(), now)
        } else {
            None
        };
        let base_url = self.public_base_url.trim_end_matches('/');
        let ack_link = match &page_token {
            Some(tok) => format!(
                "{base_url}/api/notification/user-on-call-log/acknowledge/{timeline_id}?{PAGE_LINK_TOKEN_PARAM}={tok}"
            ),
            None => format!("{base_url}/api/notification/user-on-call-log/acknowledge/{timeline_id}"),
        };
        let pass_on_link = match &page_token {
            Some(tok) => format!(
                "{base_url}/api/notification/user-on-call-log/escalate/{timeline_id}?{PAGE_LINK_TOKEN_PARAM}={tok}"
            ),
            None => format!("{base_url}/api/notification/user-on-call-log/escalate/{timeline_id}"),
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
            ..NotificationAbout::default()
        };

        match target.channel {
            DispatchChannel::Email => {
                let project_name: String = sqlx::query_scalar(
                    r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(page.project_id)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten()
                .unwrap_or_else(|| "OneUptime".to_string());

                let (template_name, subject, view_link, kind_title_key, ack_key) =
                    if page.is_test_page {
                        (
                            "OnCallTestPage.hbs",
                            format!("OneUptime On-Call Test Page: {}", fit(message, 120)),
                            format!(
                                "{base_url}/dashboard/{}/on-call-duty/policies",
                                page.project_id
                            ),
                            "incidentTitle",
                            "acknowledgeIncidentLink",
                        )
                    } else if let Some(inc_id) = page.incident_id {
                        (
                            "AcknowledgeIncident.hbs",
                            format!("On-Call Page: {}", fit(message, 120)),
                            format!(
                                "{base_url}/dashboard/{}/incidents/{inc_id}",
                                page.project_id
                            ),
                            "incidentTitle",
                            "acknowledgeIncidentLink",
                        )
                    } else if let Some(alert_id) = page.alert_id {
                        (
                            "AcknowledgeAlert.hbs",
                            format!("On-Call Page: {}", fit(message, 120)),
                            format!("{base_url}/dashboard/{}/alerts/{alert_id}", page.project_id),
                            "alertTitle",
                            "acknowledgeAlertLink",
                        )
                    } else if let Some(ep_id) = page.incident_episode_id {
                        (
                            "AcknowledgeIncidentEpisode.hbs",
                            format!("On-Call Page: {}", fit(message, 120)),
                            format!(
                                "{base_url}/dashboard/{}/incidents/episodes/{ep_id}",
                                page.project_id
                            ),
                            "episodeTitle",
                            "acknowledgeEpisodeLink",
                        )
                    } else if let Some(ep_id) = page.alert_episode_id {
                        (
                            "AcknowledgeAlertEpisode.hbs",
                            format!("On-Call Page: {}", fit(message, 120)),
                            format!(
                                "{base_url}/dashboard/{}/alerts/episodes/{ep_id}",
                                page.project_id
                            ),
                            "episodeTitle",
                            "acknowledgeEpisodeLink",
                        )
                    } else {
                        (
                            "SimpleMessage.hbs",
                            format!("On-Call Page: {}", fit(message, 120)),
                            format!("{base_url}/dashboard/{}", page.project_id),
                            "incidentTitle",
                            "acknowledgeIncidentLink",
                        )
                    };

                let mut vars = Map::new();
                vars.insert("subject".to_string(), json!(subject));
                vars.insert("projectName".to_string(), json!(project_name));
                vars.insert(kind_title_key.to_string(), json!(message));
                vars.insert("title".to_string(), json!(message));
                vars.insert("description".to_string(), json!(escape_html(message)));
                vars.insert(
                    "message".to_string(),
                    json!(format!("<p>{}</p>", escape_html(message))),
                );
                vars.insert("incidentViewLink".to_string(), json!(view_link));
                vars.insert("alertViewLink".to_string(), json!(view_link));
                vars.insert("episodeViewLink".to_string(), json!(view_link));
                vars.insert(ack_key.to_string(), json!(ack_link));
                vars.insert("passOnLink".to_string(), json!(pass_on_link));
                vars.insert("preheader".to_string(), json!(fit(message, 140)));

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
                let sms_body = format!(
                    "OneUptime: {}. Acknowledge: {}",
                    fit(message, 120),
                    ack_link
                );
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
                let keypad_exp = (now + Duration::hours(1)).timestamp();
                let keypad_token = sign_keypad_token(
                    &self.signing_key,
                    &timeline_id.to_string(),
                    "on-call-keypad",
                    keypad_exp,
                );
                let gather_action = format!(
                    "{base_url}/api/notification/call/gather-input/{timeline_id}?keypadToken={keypad_token}"
                );
                let spoken = format!(
                    "This is an on-call page from OneUptime. {message}. Press 1 to acknowledge, or press 2 to escalate."
                );
                let steps = [
                    TwimlStep::Gather {
                        action_url: gather_action,
                        num_digits: 1,
                        timeout_seconds: 10,
                        intro_message: spoken.clone(),
                        no_input_message: Some("No input received. Goodbye.".to_string()),
                    },
                    TwimlStep::Hangup,
                ];
                let out = channel_dispatcher
                    .make_call(&target.destination, &spoken, &steps, "en", None, &about)
                    .await;
                if out.sent {
                    Ok(out.status_message)
                } else {
                    Err(out.status_message)
                }
            }
            DispatchChannel::Push => {
                let platform = if target
                    .extra
                    .as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case("ios"))
                {
                    ExpoPlatform::Ios
                } else {
                    ExpoPlatform::Android
                };
                let level = if target.is_critical {
                    PushDeliveryLevel::Critical
                } else {
                    PushDeliveryLevel::Standard
                };
                let title = if page.is_test_page {
                    "OneUptime Test Page".to_string()
                } else if repeat_number > 0 {
                    format!("OneUptime On-Call Page (Repeat #{repeat_number})")
                } else {
                    "OneUptime On-Call Page".to_string()
                };
                let push_target = ExpoPushTarget {
                    to: target.destination.clone(),
                    title,
                    body: message.to_string(),
                    url: Some(ack_link),
                    level,
                    sound_name: None,
                    volume: None,
                    platform,
                    category_id: Some(if page.is_test_page {
                        "ON_CALL_TEST_PAGE".to_string()
                    } else {
                        "ON_CALL_PAGE".to_string()
                    }),
                    data: BTreeMap::new(),
                };
                let out = channel_dispatcher
                    .send_push(push_target, target.extra.as_deref(), None, &about)
                    .await;
                if out.sent {
                    Ok(out.status_message)
                } else {
                    Err(out.status_message)
                }
            }
            DispatchChannel::Telegram => {
                let html = format!(
                    "🚨 <b>OneUptime On-Call Page</b>\n\n{}\n\n<a href=\"{}\">Acknowledge</a> | <a href=\"{}\">Escalate</a>",
                    escape_html(message),
                    escape_html(&ack_link),
                    escape_html(&pass_on_link)
                );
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
                let template_name = if page.incident_id.is_some() {
                    "oneuptime_created_incident"
                } else if page.alert_id.is_some() {
                    "oneuptime_created_alert"
                } else if page.incident_episode_id.is_some() {
                    "oneuptime_created_incident_episode"
                } else if page.alert_episode_id.is_some() {
                    "oneuptime_created_alert_episode"
                } else {
                    "oneuptime_created_incident"
                };
                let mut vars = HashMap::new();
                vars.insert("1".to_string(), message.to_string());
                vars.insert("2".to_string(), ack_link.clone());
                let out = channel_dispatcher
                    .send_whatsapp(
                        &target.destination,
                        template_name,
                        "en",
                        "{{1}} {{2}}",
                        &["1".to_string(), "2".to_string()],
                        &vars,
                        message,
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
                let md = format!(
                    "🚨 **OneUptime On-Call Page**\n\n{message}\n\n<{ack_link}|Acknowledge> | <{pass_on_link}|Escalate>"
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
                let md = format!(
                    "🚨 **OneUptime On-Call Page**\n\n{message}\n\n[Acknowledge]({ack_link}) | [Escalate]({pass_on_link})"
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
                let md = format!(
                    "🚨 **OneUptime On-Call Page**\n\n{message}\n\n[Acknowledge]({ack_link}) | [Escalate]({pass_on_link})"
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
                let event_name = if page.incident_id.is_some() {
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
                    "executionLogId": page.execution_log_id.to_string(),
                    "userId": page.user_id.to_string(),
                    "userOnCallLogTimelineId": timeline_id.to_string(),
                    "acknowledgeUrl": ack_link,
                    "escalateUrl": pass_on_link,
                    "message": message,
                });
                let out = channel_dispatcher
                    .send_webhook(
                        &target.destination,
                        target.secret.as_deref(),
                        Some(event_name),
                        &payload,
                        &about,
                    )
                    .await;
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

        let rule_methods: Vec<UserNotificationMethod> = available_methods
            .iter()
            .filter(|m| {
                m.channel != DispatchChannel::CustomChannel
                    || m.extra.as_deref() == Some("everyone")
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
        let timeline_id = Uuid::new_v4();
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

        let delivery_res = self
            .deliver_to_method(
                channel_dispatcher,
                page,
                timeline_id,
                target,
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
        let _ =
            record_timeline_send_result(&self.pool, timeline_id, final_status, &final_msg).await;
        Ok(succeeded)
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
        let mut any_succeeded = false;
        for target in selected {
            if self
                .deliver_one_timeline(
                    &channel_dispatcher,
                    page,
                    rule_id,
                    target,
                    message,
                    push_only_repeat,
                )
                .await?
            {
                any_succeeded = true;
            }
        }
        Ok(any_succeeded)
    }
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
        let (Ok(project_uuid), Ok(exec_uuid), Ok(user_uuid)) = (
            Uuid::parse_str(project_id.trim()),
            Uuid::parse_str(execution_log_id.trim()),
            Uuid::parse_str(user_id.trim()),
        ) else {
            return Ok(false);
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
        );
        let row: Option<PageRowTuple> = sqlx::query_as(
            r#"SELECT u."_id", u."projectId", u."userId", u."onCallDutyPolicyExecutionLogId",
                      u."onCallDutyPolicyId", u."onCallDutyPolicyExecutionLogTimelineId",
                      u."onCallDutyPolicyEscalationRuleId", u."userNotificationEventType",
                      u."triggeredByIncidentId", u."triggeredByAlertId",
                      u."triggeredByIncidentEpisodeId", u."triggeredByAlertEpisodeId",
                      e."testPageRecordKind", e."testPageSeverityId"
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
            return Ok(false);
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
        let rules = sqlx::query(
            r#"SELECT "_id", "notifyAfterMinutes", COALESCE("repeatEveryMinutes", 0) AS "repeatEveryMinutes",
                      COALESCE("isOptOut", false) AS "isOptOut",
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

        let mut matched_any_rule = false;
        let mut has_delayed_or_repeating_rules = false;
        let mut claimed_keys: Vec<String> = Vec::new();
        let mut planned: Vec<(Option<Uuid>, &DispatchTargetMethod)> = Vec::new();
        let mut seen: HashSet<(DispatchChannel, Uuid)> = HashSet::new();

        for rule in &rules {
            let rule_id: Uuid = rule.try_get("_id").map_err(db_unavailable)?;
            let notify_after: i32 = rule.try_get("notifyAfterMinutes").unwrap_or(0);
            let repeat_every: i32 = rule.try_get("repeatEveryMinutes").unwrap_or(0);
            let opt_out: bool = rule.try_get("isOptOut").unwrap_or(false);
            let inc_sev: Option<Uuid> = rule.try_get("incidentSeverityId").ok().flatten();
            let alert_sev: Option<Uuid> = rule.try_get("alertSeverityId").ok().flatten();
            let rule_sev = if is_incident_sev { inc_sev } else { alert_sev };
            if let Some(wanted) = severity_id {
                if rule_sev != Some(wanted) {
                    continue;
                }
            }
            matched_any_rule = true;
            if is_opted_out(Some(opt_out)) {
                return Ok(false);
            }
            if repeat_every > 0 {
                has_delayed_or_repeating_rules = true;
            }
            if notify_after > 0 && !page.is_test_page {
                has_delayed_or_repeating_rules = true;
                continue;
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
            let mut matched_method_for_rule = false;
            for (ch, mid_opt) in candidates {
                if let Some(mid) = mid_opt {
                    if let Some(&method) = method_lookup.get(&(ch, mid)) {
                        matched_method_for_rule = true;
                        if seen.insert((ch, mid)) {
                            planned.push((Some(rule_id), method));
                        }
                    }
                }
            }
            if matched_method_for_rule {
                claimed_keys.push(rule_id.to_string());
            }
        }

        // 6. Zero-rule fallback via Node's `choose_fallback_methods` (#14110).
        if !matched_any_rule && (page.is_test_page || !disable_fallback) {
            let fallback_targets = self
                .select_zero_rule_fallback(project_uuid, user_uuid, &available_methods, eval_policy)
                .await?;
            if !fallback_targets.is_empty() {
                claimed_keys.push(FALLBACK_CLAIM_KEY.to_string());
            }
            for method in fallback_targets {
                if seen.insert((method.channel, method.method_id)) {
                    planned.push((None, method));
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
            }
            return Ok(false);
        }

        // 7. Insert UserOnCallLogTimeline ('Sending'), deliver via ChannelDispatcher
        // (writing channel logs + billing), and CAS-settle to 'Sent' or 'Error'.
        let channel_dispatcher = self.build_channel_dispatcher().await;
        let mut any_succeeded = false;
        for (rule_id, target) in planned {
            if self
                .deliver_one_timeline(&channel_dispatcher, &page, rule_id, target, message, 0)
                .await?
            {
                any_succeeded = true;
            }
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

        Ok(any_succeeded)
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
            .ok_or_else(|| DomainError::BadData("Holiday calendar has no URL.".to_string()))?;

        let resolved_ips = resolve_url_ips(raw_url)
            .await
            .map_err(DomainError::BadData)?;
        let validated = self
            .calendar_ssrf_policy
            .validate_url_and_ips(raw_url, &resolved_ips)
            .map_err(|err| DomainError::BadData(format!("Calendar URL blocked: {err}")))?;

        let client = if let Some(url::Host::Domain(domain)) = validated.host() {
            ou_http_kit::trusting_process_roots(reqwest::Client::builder())
                .redirect(reqwest::redirect::Policy::none())
                .timeout(HOLIDAY_CALENDAR_FETCH_TIMEOUT)
                .dns_resolver(Arc::new(PinnedDnsResolver::new(domain, resolved_ips)))
                .build()
                .map_err(|err| {
                    DomainError::ServiceUnavailable(format!(
                        "Could not create HTTP client for holiday calendar: {err}"
                    ))
                })?
        } else {
            self.http_client.clone()
        };

        let mut resp = client
            .get(validated.as_str())
            .header(reqwest::header::ACCEPT, "text/calendar, text/plain;q=0.9")
            .send()
            .await
            .map_err(|err| {
                DomainError::ServiceUnavailable(format!(
                    "Could not reach holiday calendar URL: {err}"
                ))
            })?;

        let status = resp.status().as_u16();
        if !resp.status().is_success() {
            return Err(DomainError::ServiceUnavailable(format!(
                "Holiday calendar URL returned HTTP {status}."
            )));
        }

        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|err| {
            DomainError::ServiceUnavailable(format!("Failed reading holiday calendar body: {err}"))
        })? {
            if buf.len().saturating_add(chunk.len()) > MAX_HOLIDAY_CALENDAR_BYTES {
                return Err(DomainError::BadData(
                    "Holiday calendar exceeds the 2 MiB size limit.".to_string(),
                ));
            }
            buf.extend_from_slice(&chunk);
        }

        let text = String::from_utf8_lossy(&buf);
        let holidays = parse_ics_holidays(&text)?;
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
    pub(crate) secret: Option<String>,
    pub(crate) is_critical: bool,
    pub(crate) is_verified: bool,
    pub(crate) added_by_admin: bool,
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
// RFC 5545 iCalendar (`.ics`) Parser for Holiday Calendars
// ============================================================================

/// Parses an RFC 5545 iCalendar payload into deduplicated, sorted [`HolidayDates`].
///
/// Supports:
/// - CRLF / LF line endings and RFC 5545 line unfolding (continuation lines starting with space/tab)
/// - `BEGIN:VEVENT` .. `END:VEVENT` (ignoring nested `BEGIN:VALARM` .. `END:VALARM`)
/// - `DTSTART`, `DTEND`, `DURATION`, and `SUMMARY` (unescaping `\,`, `\;`, `\\`, `\n`/`\N`)
/// - All-day `VALUE=DATE` / `YYYYMMDD` events (where `DTEND` is exclusive per RFC 5545, so
///   inclusive end day is `DTEND - 1 day` clamped to `>= DTSTART`)
/// - Date-time `YYYYMMDDTHHMMSS[Z]` events with optional `TZID` parameter
pub fn parse_ics_holidays(ics: &str) -> Result<Vec<HolidayDates>, DomainError> {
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
        return Err(DomainError::BadData(
            "Invalid iCalendar payload: missing BEGIN:VCALENDAR.".to_string(),
        ));
    }

    let mut holidays: Vec<HolidayDates> = Vec::new();
    let mut in_vevent = false;
    let mut nested_depth: usize = 0;
    let mut dtstart: Option<IcsTemporal> = None;
    let mut dtend: Option<IcsTemporal> = None;
    let mut duration: Option<Duration> = None;
    let mut summary: Option<String> = None;

    for raw_line in &unfolded {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.eq_ignore_ascii_case("BEGIN:VEVENT") {
            in_vevent = true;
            nested_depth = 0;
            dtstart = None;
            dtend = None;
            duration = None;
            summary = None;
            continue;
        }
        if !in_vevent {
            continue;
        }
        if line.eq_ignore_ascii_case("END:VEVENT") {
            if let Some(start) = dtstart.take() {
                if let Some(holiday) =
                    build_holiday_from_event(start, dtend.take(), duration.take(), summary.take())
                {
                    holidays.push(holiday);
                }
            }
            in_vevent = false;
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
            "DTSTART" => {
                dtstart = parse_ics_temporal(value, &params);
            }
            "DTEND" => {
                dtend = parse_ics_temporal(value, &params);
            }
            "DURATION" => {
                duration = parse_ics_duration(value);
            }
            "SUMMARY" => {
                let unescaped = unescape_ics_text(value);
                let trimmed = unescaped.trim();
                if !trimmed.is_empty() {
                    summary = Some(fit(trimmed, 100));
                }
            }
            _ => {}
        }
    }

    holidays.sort_by(|a, b| {
        a.starts_on
            .cmp(&b.starts_on)
            .then_with(|| a.ends_on.cmp(&b.ends_on))
            .then_with(|| a.name.cmp(&b.name))
    });
    holidays.dedup();
    Ok(holidays)
}

#[derive(Debug, Clone, Copy)]
enum IcsTemporal {
    AllDay(NaiveDate),
    DateTime(DateTime<Utc>),
}

fn build_holiday_from_event(
    start: IcsTemporal,
    end: Option<IcsTemporal>,
    duration: Option<Duration>,
    summary: Option<String>,
) -> Option<HolidayDates> {
    let midnight = |d: NaiveDate| NaiveDateTime::from(d).and_utc();
    let fmt_day = |d: NaiveDate| d.format("%Y-%m-%d").to_string();
    match start {
        IcsTemporal::AllDay(start_day) => {
            // RFC 5545 all-day DTEND is exclusive (e.g., Dec 25..Dec 26 is Dec 25 only).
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
                    let end_dt = midnight(start_day) + dur;
                    (end_dt - Duration::nanoseconds(1))
                        .date_naive()
                        .max(start_day)
                }
                _ => start_day,
            };
            Some(HolidayDates {
                name: summary,
                starts_on: fmt_day(start_day),
                ends_on: fmt_day(inclusive_end),
            })
        }
        IcsTemporal::DateTime(start_dt) => {
            let end_dt = match (end, duration) {
                (Some(IcsTemporal::DateTime(dt)), _) => dt,
                (Some(IcsTemporal::AllDay(d)), _) => midnight(d),
                (None, Some(dur)) if dur > Duration::zero() => start_dt + dur,
                _ => start_dt + Duration::days(1),
            };
            if end_dt <= start_dt {
                return None;
            }
            let start_day = start_dt.date_naive();
            let end_day = (end_dt - Duration::nanoseconds(1))
                .date_naive()
                .max(start_day);
            Some(HolidayDates {
                name: summary,
                starts_on: fmt_day(start_day),
                ends_on: fmt_day(end_day),
            })
        }
    }
}

fn parse_ics_temporal(value: &str, params: &[&str]) -> Option<IcsTemporal> {
    let is_date_param = params
        .iter()
        .any(|p| p.trim().eq_ignore_ascii_case("VALUE=DATE"));
    let tzid = params.iter().find_map(|p| {
        let (k, v) = p.split_once('=')?;
        if k.trim().eq_ignore_ascii_case("TZID") {
            Some(v.trim().trim_matches('"'))
        } else {
            None
        }
    });

    if is_date_param || (value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit())) {
        let day = NaiveDate::parse_from_str(value, "%Y%m%d").ok()?;
        return Some(IcsTemporal::AllDay(day));
    }

    if let Some(stripped) = value.strip_suffix('Z').or_else(|| value.strip_suffix('z')) {
        let naive = NaiveDateTime::parse_from_str(stripped, "%Y%m%dT%H%M%S").ok()?;
        return Some(IcsTemporal::DateTime(Utc.from_utc_datetime(&naive)));
    }

    if let Ok(naive) = NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S") {
        if let Some(tz_name) = tzid {
            if let Ok(tz) = tz_name.parse::<Tz>() {
                if let Some(local) = tz
                    .from_local_datetime(&naive)
                    .earliest()
                    .or_else(|| tz.from_local_datetime(&naive).latest())
                {
                    return Some(IcsTemporal::DateTime(local.with_timezone(&Utc)));
                }
            }
        }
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
    Some(Duration::seconds(total_secs))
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

    #[test]
    fn parses_rfc5545_folded_all_day_duration_and_valarm_events(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let ics = concat!(
            "BEGIN:VCALENDAR\r\n",
            "VERSION:2.0\r\n",
            "PRODID:-//OneUptime//Holidays//EN\r\n",
            "BEGIN:VEVENT\r\n",
            "DTSTART;VALUE=DATE:20261225\r\n",
            "DTEND;VALUE=DATE:20261226\r\n",
            "SUMMARY:Christmas\r\n",
            "  Day\\, Observed\r\n",
            "BEGIN:VALARM\r\n",
            "TRIGGER:-PT15M\r\n",
            "DURATION:PT5M\r\n",
            "SUMMARY:Alarm text that must not overwrite VEVENT summary\r\n",
            "END:VALARM\r\n",
            "END:VEVENT\r\n",
            "BEGIN:VEVENT\r\n",
            "DTSTART;VALUE=DATE:20261225\r\n",
            "DTEND;VALUE=DATE:20261226\r\n",
            "SUMMARY:Christmas Day\\, Observed\r\n",
            "END:VEVENT\r\n",
            "BEGIN:VEVENT\r\n",
            "DTSTART;VALUE=DATE:20260101\r\n",
            "DURATION:P2D\r\n",
            "SUMMARY:New Year Holiday\r\n",
            "END:VEVENT\r\n",
            "BEGIN:VEVENT\r\n",
            "DTSTART:20260704T000000Z\r\n",
            "DTEND:20260705T000000Z\r\n",
            "SUMMARY:Independence Day\r\n",
            "END:VEVENT\r\n",
            "END:VCALENDAR\r\n",
        );

        let holidays = parse_ics_holidays(ics)?;
        assert_eq!(holidays.len(), 3);
        assert_eq!(holidays[0].name.as_deref(), Some("New Year Holiday"));
        assert_eq!(holidays[0].starts_on, "2026-01-01");
        assert_eq!(holidays[0].ends_on, "2026-01-02");
        assert_eq!(holidays[1].name.as_deref(), Some("Independence Day"));
        assert_eq!(holidays[1].starts_on, "2026-07-04");
        assert_eq!(holidays[1].ends_on, "2026-07-04");
        assert_eq!(holidays[2].name.as_deref(), Some("Christmas Day, Observed"));
        assert_eq!(holidays[2].starts_on, "2026-12-25");
        assert_eq!(holidays[2].ends_on, "2026-12-25");

        assert!(parse_ics_holidays("not an ics file").is_err());
        Ok(())
    }
}
