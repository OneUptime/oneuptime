//! Live [`NotificationDispatcher`] over PostgreSQL, `ou-notifications` transports,
//! `ou-http-kit` SSRF/DNS-pinning guards, and RFC 5545 iCalendar parsing.
//!
//! Dispatches on-call pages (`dispatch_page`), on-call setup reminders
//! (`dispatch_setup_reminder`), and external holiday calendar refreshes
//! (`refresh_holiday_calendar`).

use crate::schedule_math::HolidayDates;
use crate::state::{
    DomainError, HolidayCalendarRecord, NotificationDispatcher, SETUP_REMINDER_NOT_SENT_MESSAGE,
};
use crate::twilio::TwilioAccountSource;
use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use ou_http_kit::ssrf::{PinnedDnsResolver, SsrfPolicy};
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{
    EmailSendError, EmailSendOptions, MailService, OutgoingEmail,
};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::{
    send_signed_webhook, ExpoPlatform, ExpoPushClient, ExpoPushTarget, ExpoRelayOutcome,
    PushDeliveryLevel, TelegramClient, WhatsAppClient,
};
use ou_notifications::rules::{
    is_method_eligible_for_delivery, is_opted_out, NotificationChannel, UserNotificationMethod,
    UserRuleEvaluationPolicy,
};
use ou_notifications::slack::{build_slack_blocks, SlackBlockInput, SlackClient};
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::voice_sms::{TwilioClient, TwimlStep};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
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
        Self {
            pool,
            mail_service,
            twilio_accounts,
            encryption_secret: encryption_secret.into(),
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
        }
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

    /// Resolves a usable `(account_sid, auth_token, from_number)` for SMS or Call delivery.
    async fn resolve_twilio_sender(
        &self,
        project_id: Uuid,
        is_sms: bool,
    ) -> Result<Option<(String, String, String)>, DomainError> {
        // 1. Project-level Twilio config (`ProjectCallSMSConfig`).
        type TwilioConfigRow = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let default_col = if is_sms {
            "isProjectDefaultForSms"
        } else {
            "isProjectDefaultForCalls"
        };
        let project_rows: Vec<TwilioConfigRow> = sqlx::query_as(&format!(
            r#"SELECT "providerType", "usedFor", "twilioAccountSID", "twilioAuthToken",
                      "twilioPrimaryPhoneNumber", "twilioSmsPhoneNumbers"
               FROM "ProjectCallSMSConfig"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "{default_col}" DESC, "createdAt" DESC, "_id" ASC"#
        ))
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_unavailable)?;

        for (provider, used_for, sid, token, primary, sms_nums) in project_rows {
            if provider
                .as_deref()
                .is_some_and(|p| !p.eq_ignore_ascii_case("Twilio") && !p.is_empty())
            {
                continue;
            }
            if let Some(found) = self.pick_twilio_from(
                used_for.as_deref(),
                sid,
                token,
                primary.as_deref(),
                sms_nums.as_deref(),
                is_sms,
            ) {
                return Ok(Some(found));
            }
        }

        // 2. Server-level GlobalConfig row.
        type GlobalTwilioRow = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let global_row: Option<GlobalTwilioRow> = sqlx::query_as(
            r#"SELECT "twilioUsedFor", "twilioAccountSID", "twilioAuthToken",
                      "twilioPrimaryPhoneNumber", "twilioSmsPhoneNumbers"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_unavailable)?;

        if let Some((used_for, sid, token, primary, sms_nums)) = global_row {
            if let Some(found) = self.pick_twilio_from(
                used_for.as_deref(),
                sid,
                token,
                primary.as_deref(),
                sms_nums.as_deref(),
                is_sms,
            ) {
                return Ok(Some(found));
            }
        }

        // 3. Fallback to `GLOBAL_TWILIO_*` env vars combined with `twilio_accounts`.
        if let Some(account) = self.twilio_accounts.server_account().await {
            let from_env = if is_sms {
                std::env::var("GLOBAL_TWILIO_SMS_PHONE_NUMBERS")
                    .ok()
                    .and_then(|s| first_phone(&s))
                    .or_else(|| {
                        std::env::var("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER")
                            .ok()
                            .filter(|s| !s.trim().is_empty())
                    })
            } else {
                std::env::var("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            };
            if let Some(from) = from_env {
                return Ok(Some((account.account_sid, account.auth_token, from)));
            }
        }

        Ok(None)
    }

    fn pick_twilio_from(
        &self,
        used_for: Option<&str>,
        sid: Option<String>,
        encrypted_token: Option<String>,
        primary: Option<&str>,
        sms_numbers: Option<&str>,
        is_sms: bool,
    ) -> Option<(String, String, String)> {
        let sid = sid?.trim().to_string();
        if sid.is_empty() {
            return None;
        }
        let token = self.decrypt_secret(encrypted_token)?;
        let used = used_for.unwrap_or("Calls and SMS");
        if is_sms && used.eq_ignore_ascii_case("Calls only") {
            return None;
        }
        if !is_sms && used.eq_ignore_ascii_case("SMS only") {
            return None;
        }
        let from = if is_sms {
            sms_numbers
                .and_then(first_phone)
                .or_else(|| primary.and_then(first_phone))
        } else {
            primary.and_then(first_phone)
        }?;
        Some((sid, token, from))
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
                });
            }
        }

        Ok(out)
    }

    /// Sends one notification via its channel's `ou-notifications` transport.
    async fn deliver_to_method(
        &self,
        page: &LoadedPageRow,
        timeline_id: Uuid,
        target: &DispatchTargetMethod,
        message: &str,
    ) -> Result<String, String> {
        match target.channel {
            DispatchChannel::Email => {
                let Some(mail) = &self.mail_service else {
                    return Err("Email service is not configured.".to_string());
                };
                let subject = if page.is_test_page {
                    "OneUptime On-Call Test Page".to_string()
                } else {
                    format!("On-Call Page: {}", fit(message, 120))
                };
                let mut vars = Map::new();
                vars.insert("subject".to_string(), json!(subject));
                vars.insert(
                    "message".to_string(),
                    json!(format!("<p>{}</p>", escape_html(message))),
                );
                let email = OutgoingEmail {
                    to_email: target.destination.clone(),
                    envelope: EmailEnvelope {
                        subject,
                        is_subject_literal: true,
                        template_type: Some("SimpleMessage.hbs".to_string()),
                        vars,
                        ..EmailEnvelope::default()
                    },
                    ..OutgoingEmail::default()
                };
                let options = EmailSendOptions {
                    project_id: Some(page.project_id.to_string()),
                    about: EmailAbout {
                        incident_id: page.incident_id.map(|id| id.to_string()),
                        alert_id: page.alert_id.map(|id| id.to_string()),
                        user_id: Some(page.user_id.to_string()),
                        on_call_duty_policy_id: page.policy_id.map(|id| id.to_string()),
                        on_call_duty_policy_escalation_rule_id: page
                            .escalation_rule_id
                            .map(|id| id.to_string()),
                        user_on_call_log_timeline_id: Some(timeline_id.to_string()),
                        ..EmailAbout::default()
                    },
                    ..EmailSendOptions::default()
                };
                mail.send(&email, &options)
                    .await
                    .map(|()| "Email sent successfully.".to_string())
                    .map_err(|err| err.to_string())
            }
            DispatchChannel::Sms => {
                let Some((sid, token, from)) = self
                    .resolve_twilio_sender(page.project_id, true)
                    .await
                    .map_err(|e| e.to_string())?
                else {
                    return Err("Twilio SMS sender is not configured.".to_string());
                };
                let client = TwilioClient::new(sid, token, from, self.twilio_base_url.clone());
                client
                    .send_sms(&target.destination, message, None)
                    .await
                    .map(|msg_sid| format!("SMS sent ({msg_sid})."))
                    .map_err(|err| err.to_string())
            }
            DispatchChannel::Call => {
                let Some((sid, token, from)) = self
                    .resolve_twilio_sender(page.project_id, false)
                    .await
                    .map_err(|e| e.to_string())?
                else {
                    return Err("Twilio voice sender is not configured.".to_string());
                };
                let client = TwilioClient::new(sid, token, from, self.twilio_base_url.clone());
                let steps = [TwimlStep::Say {
                    message: message.to_string(),
                }];
                client
                    .make_call(&target.destination, &steps, "en", None, None, None)
                    .await
                    .map(|call_sid| format!("Call placed ({call_sid})."))
                    .map_err(|err| err.to_string())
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
                let push_target = ExpoPushTarget {
                    to: target.destination.clone(),
                    title: if page.is_test_page {
                        "OneUptime Test Page".to_string()
                    } else {
                        "OneUptime On-Call Page".to_string()
                    },
                    body: message.to_string(),
                    url: None,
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
                match self.expo_push_client.send_batch(&[push_target]).await {
                    Ok(ExpoRelayOutcome::Tickets(tickets)) => {
                        if tickets.iter().any(|t| t.status == "ok") {
                            Ok("Push notification sent.".to_string())
                        } else {
                            let reason = tickets
                                .first()
                                .and_then(|t| t.message.clone())
                                .unwrap_or_else(|| "Push delivery rejected.".to_string());
                            Err(reason)
                        }
                    }
                    Ok(ExpoRelayOutcome::GoneDeactivate(msg)) => Err(msg),
                    Ok(ExpoRelayOutcome::InvalidPayload(msg)) => Err(msg),
                    Err(err) => Err(err.to_string()),
                }
            }
            DispatchChannel::Telegram => {
                let token: Option<String> = sqlx::query_scalar(
                    r#"SELECT "telegramBotToken" FROM "GlobalConfig"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(GLOBAL_CONFIG_ID)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| e.to_string())?
                .flatten();
                let Some(bot_token) = self.decrypt_secret(token) else {
                    return Err("Telegram bot token is not configured.".to_string());
                };
                self.telegram_client
                    .send_message(&bot_token, &target.destination, message, None)
                    .await
                    .map(|msg_id| format!("Telegram message sent ({msg_id})."))
                    .map_err(|err| err.to_string())
            }
            DispatchChannel::WhatsApp => {
                let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                    r#"SELECT "metaWhatsAppAccessToken", "metaWhatsAppPhoneNumberId"
                       FROM "GlobalConfig"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(GLOBAL_CONFIG_ID)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
                let Some((token, phone_id)) = row else {
                    return Err("WhatsApp is not configured.".to_string());
                };
                let (Some(access_token), Some(phone_number_id)) = (
                    self.decrypt_secret(token),
                    phone_id.filter(|s| !s.trim().is_empty()),
                ) else {
                    return Err("WhatsApp credentials are incomplete.".to_string());
                };
                let mut vars = HashMap::new();
                vars.insert("1".to_string(), message.to_string());
                self.whatsapp_client
                    .send_template_message(
                        &access_token,
                        &phone_number_id,
                        &target.destination,
                        "on_call_page",
                        "en",
                        "{{1}}",
                        &["1".to_string()],
                        &vars,
                    )
                    .await
                    .map(|msg_id| format!("WhatsApp message sent ({msg_id})."))
                    .map_err(|err| err.to_string())
            }
            DispatchChannel::Slack => {
                let token_row: Option<String> = sqlx::query_scalar(
                    r#"SELECT "authToken" FROM "WorkspaceProjectAuthToken"
                       WHERE "projectId" = $1 AND "workspaceType" = 'Slack'
                         AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC LIMIT 1"#,
                )
                .bind(page.project_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
                let Some(auth_token) = self.decrypt_secret(token_row) else {
                    return Err("Slack workspace token is not configured.".to_string());
                };
                let empty_uploads = HashMap::new();
                let built = build_slack_blocks(
                    &[SlackBlockInput::Markdown(message.to_string())],
                    &empty_uploads,
                    false,
                );
                self.slack_client
                    .chat_post_message(&auth_token, &target.destination, message, &built, None)
                    .await
                    .map(|res| format!("Slack message sent ({}).", res.ts))
                    .map_err(|err| err.to_string())
            }
            DispatchChannel::MicrosoftTeams => {
                let token_row: Option<(String, Value)> = sqlx::query_as(
                    r#"SELECT "authToken", "miscData" FROM "WorkspaceProjectAuthToken"
                       WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams'
                         AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC LIMIT 1"#,
                )
                .bind(page.project_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
                let Some((raw_token, misc)) = token_row else {
                    return Err("Microsoft Teams workspace token is not configured.".to_string());
                };
                let Some(bot_token) = self.decrypt_secret(Some(raw_token)) else {
                    return Err("Microsoft Teams workspace token is empty.".to_string());
                };
                let service_url = misc.get("serviceUrl").and_then(Value::as_str);
                self.teams_client
                    .send_proactive_card(
                        service_url,
                        &target.destination,
                        &bot_token,
                        "OneUptime On-Call Page",
                        message,
                        &[],
                    )
                    .await
                    .map(|res| format!("Microsoft Teams message sent ({}).", res.activity_id))
                    .map_err(|err| err.to_string())
            }
            DispatchChannel::Webhook | DispatchChannel::CustomChannel => {
                let resolved_ips = resolve_url_ips(&target.destination).await?;
                let payload = json!({
                    "eventType": "on_call_page",
                    "projectId": page.project_id.to_string(),
                    "executionLogId": page.execution_log_id.to_string(),
                    "userId": page.user_id.to_string(),
                    "userOnCallLogTimelineId": timeline_id.to_string(),
                    "message": message,
                });
                send_signed_webhook(
                    &self.webhook_ssrf_policy,
                    &target.destination,
                    resolved_ips,
                    target.secret.as_deref(),
                    Some("on_call_page"),
                    &payload,
                    [StdDuration::from_millis(50), StdDuration::from_millis(100)],
                )
                .await
                .map(|delivery| match delivery.status_code {
                    Some(code) => format!("Webhook delivered (HTTP {code})."),
                    None => "Webhook delivered.".to_string(),
                })
                .map_err(|err| err.to_string())
            }
        }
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
        type RuleRow = (
            Uuid,
            i32,
            bool,
            Option<Uuid>,
            Option<Uuid>,
            Option<Uuid>,
            Option<Uuid>,
            Option<Uuid>,
            Option<Uuid>,
            Option<Uuid>,
            Option<Uuid>,
            Option<Uuid>,
            Option<Uuid>,
            Option<Uuid>,
            Option<Uuid>,
        );
        let rules: Vec<RuleRow> = sqlx::query_as(
            r#"SELECT "_id", "notifyAfterMinutes", COALESCE("isOptOut", false),
                      "incidentSeverityId", "alertSeverityId",
                      "userEmailId", "userSmsId", "userCallId", "userPushId",
                      "userWhatsAppId", "userTelegramId", "userSlackId",
                      "userMicrosoftTeamsId", "userWebhookId", "customNotificationChannelId"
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
        let mut planned: Vec<(Option<Uuid>, &DispatchTargetMethod)> = Vec::new();
        let mut seen: HashSet<(DispatchChannel, Uuid)> = HashSet::new();

        for rule in &rules {
            let rule_sev = if is_incident_sev { rule.3 } else { rule.4 };
            if let (Some(wanted), Some(actual)) = (severity_id, rule_sev) {
                if wanted != actual {
                    continue;
                }
            }
            matched_any_rule = true;
            if is_opted_out(Some(rule.2)) {
                return Ok(false);
            }
            if rule.1 > 0 {
                continue;
            }
            let candidates = [
                (DispatchChannel::Email, rule.5),
                (DispatchChannel::Sms, rule.6),
                (DispatchChannel::Call, rule.7),
                (DispatchChannel::Push, rule.8),
                (DispatchChannel::WhatsApp, rule.9),
                (DispatchChannel::Telegram, rule.10),
                (DispatchChannel::Slack, rule.11),
                (DispatchChannel::MicrosoftTeams, rule.12),
                (DispatchChannel::Webhook, rule.13),
                (DispatchChannel::CustomChannel, rule.14),
            ];
            for (ch, mid_opt) in candidates {
                if let Some(mid) = mid_opt {
                    if let Some(&method) = method_lookup.get(&(ch, mid)) {
                        if seen.insert((ch, mid)) {
                            planned.push((Some(rule.0), method));
                        }
                    }
                }
            }
        }

        // 6. Fallback to verified/eligible methods when no explicit rules exist.
        if !matched_any_rule && (page.is_test_page || !disable_fallback) {
            for method in &available_methods {
                if method.channel == DispatchChannel::CustomChannel
                    && method.extra.as_deref() != Some("everyone")
                {
                    continue;
                }
                if seen.insert((method.channel, method.method_id)) {
                    planned.push((None, method));
                }
            }
        }

        if planned.is_empty() {
            return Ok(false);
        }

        // 7. Insert UserOnCallLogTimeline ('Started'), send, update to 'Sent' or 'Error'.
        let mut any_succeeded = false;
        for (rule_id, target) in planned {
            let timeline_id = Uuid::new_v4();
            let method_col = target.channel.timeline_column();
            sqlx::query(&format!(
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
                       'Started', 'Sending notification...', $15, 1, 'System', now(), now()
                   )"#
            ))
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
            .bind(target.method_id)
            .execute(&self.pool)
            .await
            .map_err(db_unavailable)?;

            let (new_status, status_message) = match self
                .deliver_to_method(&page, timeline_id, target, message)
                .await
            {
                Ok(msg) => {
                    any_succeeded = true;
                    ("Sent", msg)
                }
                Err(err_msg) => ("Error", err_msg),
            };

            sqlx::query(
                r#"UPDATE "UserOnCallLogTimeline"
                   SET "status" = $2, "statusMessage" = $3,
                       "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1"#,
            )
            .bind(timeline_id)
            .bind(new_status)
            .bind(fit(&status_message, 500))
            .execute(&self.pool)
            .await
            .map_err(db_unavailable)?;
        }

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
enum DispatchChannel {
    Push,
    Email,
    Slack,
    MicrosoftTeams,
    Sms,
    Call,
    WhatsApp,
    Telegram,
    Webhook,
    CustomChannel,
}

impl DispatchChannel {
    const fn timeline_column(self) -> &'static str {
        match self {
            Self::Push => "userPushId",
            Self::Email => "userEmailId",
            Self::Slack => "userSlackId",
            Self::MicrosoftTeams => "userMicrosoftTeamsId",
            Self::Sms => "userSmsId",
            Self::Call => "userCallId",
            Self::WhatsApp => "userWhatsAppId",
            Self::Telegram => "userTelegramId",
            Self::Webhook => "userWebhookId",
            Self::CustomChannel => "customNotificationChannelId",
        }
    }
}

struct DispatchTargetMethod {
    channel: DispatchChannel,
    method_id: Uuid,
    destination: String,
    extra: Option<String>,
    secret: Option<String>,
    is_critical: bool,
}

struct LoadedPageRow {
    user_on_call_log_id: Uuid,
    project_id: Uuid,
    user_id: Uuid,
    execution_log_id: Uuid,
    policy_id: Option<Uuid>,
    execution_log_timeline_id: Uuid,
    escalation_rule_id: Option<Uuid>,
    event_type: String,
    incident_id: Option<Uuid>,
    alert_id: Option<Uuid>,
    incident_episode_id: Option<Uuid>,
    alert_episode_id: Option<Uuid>,
    is_test_page: bool,
    test_page_severity_id: Option<Uuid>,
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

fn first_phone(raw: &str) -> Option<String> {
    raw.split([',', ';', '\n'])
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(str::to_string)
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
        a.starts_at
            .cmp(&b.starts_at)
            .then_with(|| a.ends_at.cmp(&b.ends_at))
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
            let ends_exclusive = inclusive_end.succ_opt().unwrap_or(inclusive_end);
            Some(HolidayDates {
                name: summary,
                starts_at: midnight(start_day),
                ends_at: midnight(ends_exclusive),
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
            Some(HolidayDates {
                name: summary,
                starts_at: start_dt,
                ends_at: end_dt,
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
        assert_eq!(
            holidays[0].starts_at,
            Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
                .single()
                .ok_or("valid")?
        );
        assert_eq!(
            holidays[0].ends_at,
            Utc.with_ymd_and_hms(2026, 1, 3, 0, 0, 0)
                .single()
                .ok_or("valid")?
        );
        assert_eq!(holidays[1].name.as_deref(), Some("Independence Day"));
        assert_eq!(holidays[2].name.as_deref(), Some("Christmas Day, Observed"));
        assert_eq!(
            holidays[2].starts_at,
            Utc.with_ymd_and_hms(2026, 12, 25, 0, 0, 0)
                .single()
                .ok_or("valid")?
        );
        assert_eq!(
            holidays[2].ends_at,
            Utc.with_ymd_and_hms(2026, 12, 26, 0, 0, 0)
                .single()
                .ok_or("valid")?
        );

        assert!(parse_ics_holidays("not an ics file").is_err());
        Ok(())
    }
}
