//! Shared multi-channel notification delivery, channel log persistence,
//! messaging balance accounting, and `UserNotificationService::send_user_notification`
//! (`#14048`, matching Node's `UserNotificationSettingService.sendUserNotification`,
//! `SmsService`, `CallService`, `PushNotificationService`, `WhatsAppService`,
//! `TelegramService`, `WebhookService`, and `WorkspaceNotificationLogService`).
//!
//! Writes every channel's PostgreSQL log table (`EmailLog` via `MailService`,
//! `SmsLog`, `CallLog`, `PushNotificationLog`, `WhatsAppLog`, `TelegramLog`,
//! `WebhookLog`, `WorkspaceNotificationLog`), enforces project channel switches
//! and SMS/Call/WhatsApp/Telegram balance accounting, supports Twilio and all
//! alternative telephony providers via [`AlternativeTelephonyDispatcher`], and
//! updates `UserOnCallLogTimeline` using Node's 3-attempt optimistic CAS.

use crate::executors::support::ExecutorDeps;
use chrono::Utc;
use ou_config::EnvSource;
use ou_crypto::decrypt_with_rotation;
use ou_http_kit::ssrf::SsrfPolicy;
use ou_notifications::email_log::{clip_text, redact_subscription_credentials, EmailAbout};
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_store::STUCK_NOTIFICATION_STATUS_MESSAGE;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::{
    send_signed_webhook, ExpoPlatform, ExpoPushClient, ExpoPushTarget, ExpoRelayOutcome,
    PushDeliveryLevel, TelegramClient, WhatsAppClient,
};
use ou_notifications::router::alt_callbacks::{
    alt_provider_status_callback_url, project_call_sms_config_to_alternative_config,
};
use ou_notifications::router::stores::ProjectCallSmsConfigRecord;
use ou_notifications::slack::{build_slack_blocks, SlackBlockInput, SlackClient};
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::voice_sms::{
    AlternativeTelephonyDispatcher, TelephonyProviderKind, TwilioClient, TwimlStep,
};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use url::Url;
use uuid::Uuid;

/// Prefix of values encrypted by OneUptime (`ENCRYPTED_VALUE_PREFIX`).
const ENCRYPTED_VALUE_PREFIX: &str = "U2FsdGVkX1";

/// GlobalConfig singleton row ID (`ObjectID.getZeroObjectID()`).
const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// Maximum `statusMessage` length on channel log and timeline tables (`varchar(500)`).
const MAX_STATUS_MSG_LEN: usize = 500;

/// Default Expo Push send endpoint.
pub const DEFAULT_EXPO_SEND_URL: &str = "https://exp.host/--/api/v2/push/send";

/// Default Expo Push receipts endpoint.
pub const DEFAULT_EXPO_RECEIPTS_URL: &str = "https://exp.host/--/api/v2/push/getReceipts";

/// Default Slack Web API base URL.
pub const DEFAULT_SLACK_API_BASE_URL: &str = "https://slack.com/api";

/// Exact `UserNotificationSetting.eventType` string for SLA breach notifications
/// (`NotificationSettingEventType.SEND_INCIDENT_SLA_BREACHED_OWNER_NOTIFICATION`).
pub const EVENT_INCIDENT_SLA_BREACHED: &str =
    "Send notification when an incident I own misses an SLA deadline";

/// Exact `UserNotificationSetting.eventType` string for incident created owner notifications
/// (`NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION`).
pub const EVENT_INCIDENT_CREATED_OWNER: &str =
    "Send incident created notification when I am the owner of the incident";

/// Exact `UserNotificationSetting.eventType` string for alert created owner notifications
/// (`NotificationSettingEventType.SEND_ALERT_CREATED_OWNER_NOTIFICATION`).
pub const EVENT_ALERT_CREATED_OWNER: &str =
    "Send alert created notification when I am the owner of the alert";

/// Exact `UserNotificationSetting.eventType` string for postmortem mention notifications
/// (`NotificationSettingEventType.SEND_POSTMORTEM_MENTION_NOTIFICATION`).
pub const EVENT_POSTMORTEM_MENTION: &str =
    "Send notification when someone mentions me in a postmortem";

/// Exact `UserNotificationSetting.eventType` string for unresolved incident reminders.
pub const EVENT_INCIDENT_REMINDER: &str =
    "Send reminder notification when an incident I own is still open";

/// Exact `UserNotificationSetting.eventType` string for unresolved alert reminders.
pub const EVENT_ALERT_REMINDER: &str =
    "Send reminder notification when an alert I own is still open";

/// Exact `UserNotificationSetting.eventType` string for incomplete scheduled maintenance reminders.
pub const EVENT_SCHEDULED_MAINTENANCE_REMINDER: &str =
    "Send reminder notification when a scheduled maintenance event I own is still not complete";

/// Per-channel messaging costs in integer US cents parsed from environment variables.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessagingCostConfig {
    /// `SMS_DEFAULT_COST_IN_CENTS` (per segment).
    pub sms_default_cents: i32,
    /// `SMS_HIGH_RISK_COST_IN_CENTS` (per segment).
    pub sms_high_risk_cents: i32,
    /// `CALL_DEFAULT_COST_IN_CENTS_PER_MINUTE`.
    pub call_default_cents_per_min: i32,
    /// `CALL_HIGH_RISK_COST_IN_CENTS_PER_MINUTE`.
    pub call_high_risk_cents_per_min: i32,
    /// `WHATSAPP_TEXT_DEFAULT_COST_IN_CENTS` (per message).
    pub whatsapp_default_cents: i32,
    /// `TELEGRAM_TEXT_DEFAULT_COST_IN_CENTS` (per message).
    pub telegram_default_cents: i32,
}

impl MessagingCostConfig {
    /// Reads whole-cent messaging costs from `env` (defaulting to `0`).
    pub fn from_env(env: &EnvSource) -> Self {
        let read_i32 = |key: &str| -> i32 {
            env.get_non_empty(key)
                .and_then(|v| v.trim().parse::<i32>().ok())
                .unwrap_or(0)
                .max(0)
        };
        Self {
            sms_default_cents: read_i32("SMS_DEFAULT_COST_IN_CENTS"),
            sms_high_risk_cents: read_i32("SMS_HIGH_RISK_COST_IN_CENTS"),
            call_default_cents_per_min: read_i32("CALL_DEFAULT_COST_IN_CENTS_PER_MINUTE"),
            call_high_risk_cents_per_min: read_i32("CALL_HIGH_RISK_COST_IN_CENTS_PER_MINUTE"),
            whatsapp_default_cents: read_i32("WHATSAPP_TEXT_DEFAULT_COST_IN_CENTS"),
            telegram_default_cents: read_i32("TELEGRAM_TEXT_DEFAULT_COST_IN_CENTS"),
        }
    }
}

/// Counts SMS segments using GSM-7 (160 single / 153 multi) vs UCS-2 (70 single / 67 multi).
pub fn sms_segment_count(text: &str) -> u32 {
    if text.is_empty() {
        return 1;
    }
    let mut is_gsm7 = true;
    let mut gsm_units: usize = 0;
    let mut utf16_units: usize = 0;
    for ch in text.chars() {
        utf16_units = utf16_units.saturating_add(ch.len_utf16());
        if is_gsm7_basic(ch) {
            gsm_units = gsm_units.saturating_add(1);
        } else if is_gsm7_extended(ch) {
            gsm_units = gsm_units.saturating_add(2);
        } else {
            is_gsm7 = false;
        }
    }
    let (units, single, multi) = if is_gsm7 {
        (gsm_units, 160usize, 153usize)
    } else {
        (utf16_units, 70usize, 67usize)
    };
    if units <= single {
        1
    } else {
        let segs = units.div_ceil(multi);
        u32::try_from(segs.max(1)).unwrap_or(u32::MAX)
    }
}

fn is_gsm7_basic(ch: char) -> bool {
    matches!(
        ch,
        '@' | '£'
            | '$'
            | '¥'
            | 'è'
            | 'é'
            | 'ù'
            | 'ì'
            | 'ò'
            | 'Ç'
            | '\n'
            | 'Ø'
            | 'ø'
            | '\r'
            | 'Å'
            | 'å'
            | 'Δ'
            | '_'
            | 'Φ'
            | 'Γ'
            | 'Λ'
            | 'Ω'
            | 'Π'
            | 'Ψ'
            | 'Σ'
            | 'Θ'
            | 'Ξ'
            | 'Æ'
            | 'æ'
            | 'ß'
            | 'É'
            | ' '
            | '!'
            | '"'
            | '#'
            | '¤'
            | '%'
            | '&'
            | '\''
            | '('
            | ')'
            | '*'
            | '+'
            | ','
            | '-'
            | '.'
            | '/'
            | '0'..='9'
            | ':'
            | ';'
            | '<'
            | '='
            | '>'
            | '?'
            | '¡'
            | 'A'..='Z'
            | 'Ä'
            | 'Ö'
            | 'Ñ'
            | 'Ü'
            | '§'
            | '¿'
            | 'a'..='z'
            | 'ä'
            | 'ö'
            | 'ñ'
            | 'ü'
            | 'à'
    )
}

fn is_gsm7_extended(ch: char) -> bool {
    matches!(ch, '^' | '{' | '}' | '\\' | '[' | '~' | ']' | '|' | '€')
}

/// Correlation IDs recorded on every channel log table.
#[derive(Debug, Clone, Default)]
pub struct NotificationAbout {
    /// Owning project ID.
    pub project_id: Option<Uuid>,
    /// Target user ID.
    pub user_id: Option<Uuid>,
    /// Related incident ID.
    pub incident_id: Option<Uuid>,
    /// Related alert ID.
    pub alert_id: Option<Uuid>,
    /// Related incident episode ID.
    pub incident_episode_id: Option<Uuid>,
    /// Related alert episode ID.
    pub alert_episode_id: Option<Uuid>,
    /// Related monitor ID.
    pub monitor_id: Option<Uuid>,
    /// Related scheduled maintenance ID.
    pub scheduled_maintenance_id: Option<Uuid>,
    /// Related status page ID.
    pub status_page_id: Option<Uuid>,
    /// Related status page announcement ID.
    pub status_page_announcement_id: Option<Uuid>,
    /// Related team ID.
    pub team_id: Option<Uuid>,
    /// Related on-call policy ID.
    pub on_call_duty_policy_id: Option<Uuid>,
    /// Related escalation rule ID.
    pub on_call_duty_policy_escalation_rule_id: Option<Uuid>,
    /// Related on-call schedule ID.
    pub on_call_duty_policy_schedule_id: Option<Uuid>,
    /// Related `UserOnCallLogTimeline` row ID.
    pub user_on_call_log_timeline_id: Option<Uuid>,
    /// Optional explicit `ProjectCallSMSConfig` row ID (e.g. status page custom SMS config).
    pub project_call_sms_config_id: Option<Uuid>,
}

impl NotificationAbout {
    /// Projects into `ou_notifications::email_log::EmailAbout`.
    pub fn to_email_about(&self) -> EmailAbout {
        EmailAbout {
            project_smtp_config_id: None,
            incident_id: self.incident_id.map(|id| id.to_string()),
            alert_id: self.alert_id.map(|id| id.to_string()),
            monitor_id: self.monitor_id.map(|id| id.to_string()),
            scheduled_maintenance_id: self.scheduled_maintenance_id.map(|id| id.to_string()),
            status_page_id: self.status_page_id.map(|id| id.to_string()),
            status_page_announcement_id: self.status_page_announcement_id.map(|id| id.to_string()),
            user_id: self.user_id.map(|id| id.to_string()),
            team_id: self.team_id.map(|id| id.to_string()),
            on_call_duty_policy_id: self.on_call_duty_policy_id.map(|id| id.to_string()),
            on_call_duty_policy_escalation_rule_id: self
                .on_call_duty_policy_escalation_rule_id
                .map(|id| id.to_string()),
            on_call_duty_policy_schedule_id: self
                .on_call_duty_policy_schedule_id
                .map(|id| id.to_string()),
            user_on_call_log_timeline_id: self
                .user_on_call_log_timeline_id
                .map(|id| id.to_string()),
        }
    }
}

/// Which channel groups `send_user_notification` delivers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NotificationChannelsScope {
    /// Deliver on every enabled channel.
    #[default]
    All,
    /// Deliver only on workspace chat channels (Slack, Microsoft Teams, Mattermost).
    ChatOnly,
    /// Deliver on every enabled channel except workspace chat.
    AllButChat,
}

/// Paid channel subject to per-project enable switches and balance accounting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaidMessagingChannel {
    /// SMS messaging (`enableSmsNotifications`).
    Sms,
    /// Voice call (`enableCallNotifications`).
    Call,
    /// WhatsApp messaging (`enableWhatsAppNotifications`).
    WhatsApp,
    /// Telegram messaging (`enableTelegramNotifications`).
    Telegram,
}

impl PaidMessagingChannel {
    fn project_flag_column(self) -> &'static str {
        match self {
            Self::Sms => "enableSmsNotifications",
            Self::Call => "enableCallNotifications",
            Self::WhatsApp => "enableWhatsAppNotifications",
            Self::Telegram => "enableTelegramNotifications",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Sms => "SMS",
            Self::Call => "Call",
            Self::WhatsApp => "WhatsApp",
            Self::Telegram => "Telegram",
        }
    }
}

/// Result of checking a project's channel gate and messaging balance before send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelGateOutcome {
    /// Delivery may proceed.
    Allowed,
    /// Project is blocked (`Project.isBlocked = TRUE`).
    ProjectBlocked,
    /// Channel switch is disabled on the project.
    ChannelDisabled(String),
    /// Project messaging balance is lower than `cost_cents`.
    LowBalance {
        /// Current balance in US cents.
        current_cents: i32,
        /// Required cost in US cents.
        required_cents: i32,
    },
}

/// Outcome of a single channel delivery attempt.
#[derive(Debug, Clone)]
pub struct ChannelDeliveryOutcome {
    /// Whether the provider accepted the message.
    pub sent: bool,
    /// Status string recorded in the channel log table.
    pub log_status: String,
    /// Human-readable status message (clipped to 500 chars).
    pub status_message: String,
    /// Optional provider message/call ID.
    pub provider_id: Option<String>,
    /// Cost charged to the project in US cents (0 when unbilled or custom config).
    pub cost_cents: i32,
}

/// Optimistically transitions a `"UserOnCallLogTimeline"` row from `'Sending'`
/// (or `'Error'` with `STUCK_NOTIFICATION_STATUS_MESSAGE`) to `new_status`
/// using Node's 3-attempt CAS loop (`PgEmailStore::record_send_result` parity).
///
/// Never overwrites `'Acknowledged'`, `'Passed On'`, `'Not Answered'`, or an
/// earlier provider callback `'Error'`.
pub async fn record_timeline_send_result(
    pool: &PgPool,
    timeline_id: Uuid,
    new_status: &str,
    status_message: &str,
) -> Result<bool, sqlx::Error> {
    let clipped = clip_text(status_message, MAX_STATUS_MSG_LEN);
    for _ in 0..3 {
        let row: Option<(String, Option<String>, i32)> = sqlx::query_as(
            r#"SELECT "status", "statusMessage", "version"
               FROM "UserOnCallLogTimeline"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(timeline_id)
        .fetch_optional(pool)
        .await?;

        let Some((current_status, current_msg, version)) = row else {
            return Ok(false);
        };
        let can_update = current_status == "Sending"
            || (current_status == "Error"
                && current_msg.as_deref() == Some(STUCK_NOTIFICATION_STATUS_MESSAGE));
        if !can_update {
            return Ok(false);
        }

        let updated = sqlx::query(
            r#"UPDATE "UserOnCallLogTimeline"
               SET "status" = $2,
                   "statusMessage" = $3,
                   "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "status" = $4
                 AND "version" = $5
                 AND "deletedAt" IS NULL"#,
        )
        .bind(timeline_id)
        .bind(new_status)
        .bind(&clipped)
        .bind(&current_status)
        .bind(version)
        .execute(pool)
        .await?;

        if updated.rows_affected() == 1 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Checks whether a project allows sending on `channel` and has sufficient
/// messaging balance when `should_charge && cost_cents > 0`.
pub async fn check_project_channel_gate(
    pool: &PgPool,
    project_id: Uuid,
    channel: PaidMessagingChannel,
    cost_cents: i32,
    should_charge: bool,
) -> Result<ChannelGateOutcome, sqlx::Error> {
    let col = channel.project_flag_column();
    let sql = format!(
        r#"SELECT COALESCE("isBlocked", FALSE) AS "isBlocked",
                  COALESCE("{col}", FALSE) AS "enabled",
                  COALESCE("smsOrCallCurrentBalanceInUSDCents", 0) AS "balance"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Ok(ChannelGateOutcome::ChannelDisabled(
            "Project not found.".to_string(),
        ));
    };

    let is_blocked: bool = row.try_get("isBlocked").unwrap_or(false);
    if is_blocked {
        return Ok(ChannelGateOutcome::ProjectBlocked);
    }

    let enabled: bool = row.try_get("enabled").unwrap_or(false);
    if !enabled {
        let _ = sqlx::query(
            r#"UPDATE "Project"
               SET "notEnabledSmsOrCallNotificationSentToOwners" = TRUE,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL
                 AND COALESCE("notEnabledSmsOrCallNotificationSentToOwners", FALSE) = FALSE"#,
        )
        .bind(project_id)
        .execute(pool)
        .await;
        return Ok(ChannelGateOutcome::ChannelDisabled(format!(
            "{} notifications are not enabled for this project.",
            channel.label()
        )));
    }

    if should_charge && cost_cents > 0 {
        let balance: i32 = row.try_get("balance").unwrap_or(0);
        if balance < cost_cents {
            let _ = sqlx::query(
                r#"UPDATE "Project"
                   SET "lowCallAndSMSBalanceNotificationSentToOwners" = TRUE,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL
                     AND COALESCE("lowCallAndSMSBalanceNotificationSentToOwners", FALSE) = FALSE"#,
            )
            .bind(project_id)
            .execute(pool)
            .await;
            return Ok(ChannelGateOutcome::LowBalance {
                current_cents: balance,
                required_cents: cost_cents,
            });
        }
    }

    Ok(ChannelGateOutcome::Allowed)
}

/// Atomically deducts `cost_cents` from `"Project"."smsOrCallCurrentBalanceInUSDCents"`
/// after a provider accepted a billed message. Never fails the send on DB error.
pub async fn deduct_project_messaging_balance(
    pool: &PgPool,
    project_id: Uuid,
    cost_cents: i32,
) -> Option<i32> {
    if cost_cents <= 0 {
        return None;
    }
    let res: Result<Option<i32>, sqlx::Error> = sqlx::query_scalar(
        r#"UPDATE "Project"
           SET "smsOrCallCurrentBalanceInUSDCents" = "smsOrCallCurrentBalanceInUSDCents" - $2,
               "notEnabledSmsOrCallNotificationSentToOwners" = FALSE,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           RETURNING "smsOrCallCurrentBalanceInUSDCents""#,
    )
    .bind(project_id)
    .bind(cost_cents)
    .fetch_optional(pool)
    .await;
    match res {
        Ok(balance) => balance,
        Err(err) => {
            tracing::warn!(
                project_id = %project_id,
                cost_cents,
                "Failed to deduct messaging balance after delivery: {err}"
            );
            None
        }
    }
}

/// Logged and billed multi-channel notification dispatcher over PostgreSQL and
/// `ou-notifications` transports.
#[derive(Clone)]
pub struct ChannelDispatcher {
    pool: PgPool,
    mail_service: Option<Arc<MailService>>,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    billing_enabled: bool,
    costs: MessagingCostConfig,
    global_twilio: Option<(String, String, String, String)>,
    alternative_dispatcher: AlternativeTelephonyDispatcher,
    expo_push_client: ExpoPushClient,
    telegram_client: TelegramClient,
    whatsapp_client: WhatsAppClient,
    slack_client: SlackClient,
    teams_client: MicrosoftTeamsClient,
    twilio_base_url: Option<String>,
    webhook_ssrf_policy: SsrfPolicy,
    http_client: reqwest::Client,
    public_base_url: String,
}

impl fmt::Debug for ChannelDispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelDispatcher")
            .field("has_mail_service", &self.mail_service.is_some())
            .field("billing_enabled", &self.billing_enabled)
            .field("costs", &self.costs)
            .field("has_global_twilio", &self.global_twilio.is_some())
            .finish_non_exhaustive()
    }
}

impl ChannelDispatcher {
    /// Builds a [`ChannelDispatcher`] from worker [`ExecutorDeps`].
    pub fn from_executor_deps(deps: &ExecutorDeps) -> Self {
        let env = deps.env.as_ref();
        let mail = deps.effective_mail_service();
        Self::new(
            deps.pool.clone(),
            Some(mail),
            env,
            deps.billing_enabled,
            deps.public_base_url(),
        )
    }

    /// Constructs a [`ChannelDispatcher`] from explicit pool, optional mail service,
    /// environment, billing switch, and public base URL.
    pub fn new(
        pool: PgPool,
        mail_service: Option<Arc<MailService>>,
        env: &EnvSource,
        billing_enabled: bool,
        public_base_url: impl Into<String>,
    ) -> Self {
        let encryption_secret = env.get_non_empty("ENCRYPTION_SECRET").unwrap_or_default();
        let previous_encryption_secret = env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
        let costs = MessagingCostConfig::from_env(env);
        let global_twilio = match (
            env.get_non_empty("GLOBAL_TWILIO_ACCOUNT_SID"),
            env.get_non_empty("GLOBAL_TWILIO_AUTH_TOKEN"),
            env.get_non_empty("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER"),
        ) {
            (Some(sid), Some(token), Some(primary)) => {
                let sms_from = env
                    .get_non_empty("GLOBAL_TWILIO_SMS_PHONE_NUMBERS")
                    .and_then(|raw| {
                        raw.split(',')
                            .map(str::trim)
                            .find(|s| !s.is_empty())
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| primary.clone());
                Some((sid, token, primary, sms_from))
            }
            _ => None,
        };
        let expo_token = env.get_non_empty("EXPO_ACCESS_TOKEN");
        let http_client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default();
        Self {
            pool,
            mail_service,
            encryption_secret,
            previous_encryption_secret,
            billing_enabled,
            costs,
            global_twilio,
            alternative_dispatcher: AlternativeTelephonyDispatcher::new(),
            expo_push_client: ExpoPushClient::new(
                DEFAULT_EXPO_SEND_URL,
                DEFAULT_EXPO_RECEIPTS_URL,
                expo_token,
            ),
            telegram_client: TelegramClient::default(),
            whatsapp_client: WhatsAppClient::default(),
            slack_client: SlackClient::new(DEFAULT_SLACK_API_BASE_URL, true),
            teams_client: MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, true),
            twilio_base_url: None,
            webhook_ssrf_policy: SsrfPolicy::default(),
            http_client,
            public_base_url: public_base_url.into().trim_end_matches('/').to_string(),
        }
    }

    /// Overrides the Expo Push client (e.g. for mock servers in tests).
    #[must_use]
    pub fn with_expo_push_client(mut self, client: ExpoPushClient) -> Self {
        self.expo_push_client = client;
        self
    }

    /// Overrides the Telegram client.
    #[must_use]
    pub fn with_telegram_client(mut self, client: TelegramClient) -> Self {
        self.telegram_client = client;
        self
    }

    /// Overrides the WhatsApp client.
    #[must_use]
    pub fn with_whatsapp_client(mut self, client: WhatsAppClient) -> Self {
        self.whatsapp_client = client;
        self
    }

    /// Overrides the Slack client.
    #[must_use]
    pub fn with_slack_client(mut self, client: SlackClient) -> Self {
        self.slack_client = client;
        self
    }

    /// Overrides the Microsoft Teams client.
    #[must_use]
    pub fn with_teams_client(mut self, client: MicrosoftTeamsClient) -> Self {
        self.teams_client = client;
        self
    }

    /// Overrides the Twilio API base URL (for mock servers in tests).
    #[must_use]
    pub fn with_twilio_base_url(mut self, url: impl Into<String>) -> Self {
        self.twilio_base_url = Some(url.into());
        self
    }

    /// Overrides the SSRF policy applied to webhooks and alternative telephony providers.
    #[must_use]
    pub fn with_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.webhook_ssrf_policy = policy.clone();
        self.alternative_dispatcher =
            AlternativeTelephonyDispatcher::new().with_ssrf_policy(policy);
        self
    }

    /// Returns the attached `PgPool`.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Returns the attached `MailService`, if any.
    pub fn mail_service(&self) -> Option<&Arc<MailService>> {
        self.mail_service.as_ref()
    }

    /// Returns the installation public base URL.
    pub fn public_base_url(&self) -> &str {
        &self.public_base_url
    }

    /// Decrypts a SaltedAES encrypted secret column, returning plaintext unchanged.
    pub fn decrypt_secret(&self, value: Option<String>) -> Option<String> {
        let raw = value?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) && !self.encryption_secret.is_empty() {
            decrypt_with_rotation(
                trimmed,
                &self.encryption_secret,
                self.previous_encryption_secret.as_deref(),
            )
            .ok()
        } else {
            Some(trimmed.to_string())
        }
    }

    /// Sends an email via `MailService` (which writes `EmailLog` and calls
    /// `record_send_result` on `UserOnCallLogTimeline`).
    pub async fn send_email(
        &self,
        to_email: &str,
        envelope: EmailEnvelope,
        about: &NotificationAbout,
        email_server: Option<ou_notifications::email_settings::EmailServer>,
    ) -> ChannelDeliveryOutcome {
        let Some(mail) = &self.mail_service else {
            let msg = "Mail service is not configured.".to_string();
            if let Some(tid) = about.user_on_call_log_timeline_id {
                let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
            }
            return ChannelDeliveryOutcome {
                sent: false,
                log_status: "Error".to_string(),
                status_message: msg,
                provider_id: None,
                cost_cents: 0,
            };
        };

        let outgoing = OutgoingEmail {
            to_email: to_email.to_string(),
            envelope,
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            email_server,
            project_id: about.project_id.map(|id| id.to_string()),
            about: about.to_email_about(),
            ..EmailSendOptions::default()
        };
        match mail.send(&outgoing, &options).await {
            Ok(()) => ChannelDeliveryOutcome {
                sent: true,
                log_status: "Success".to_string(),
                status_message: "Email sent successfully.".to_string(),
                provider_id: None,
                cost_cents: 0,
            },
            Err(err) => {
                let msg = clip_text(&err.to_string(), MAX_STATUS_MSG_LEN);
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                }
                ChannelDeliveryOutcome {
                    sent: false,
                    log_status: "Error".to_string(),
                    status_message: msg,
                    provider_id: None,
                    cost_cents: 0,
                }
            }
        }
    }

    /// Resolves a project's `ProjectCallSMSConfig` row (explicit ID or project default).
    async fn load_project_call_sms_config(
        &self,
        project_id: Uuid,
        explicit_id: Option<Uuid>,
        is_call: bool,
    ) -> Result<Option<(ProjectCallSmsConfigRecord, Option<String>)>, sqlx::Error> {
        let default_col = if is_call {
            "isProjectDefaultForCalls"
        } else {
            "isProjectDefaultForSms"
        };
        let row = if let Some(cfg_id) = explicit_id {
            sqlx::query(
                r#"SELECT "_id", "projectId", "providerType", "twilioAccountSID", "twilioAuthToken",
                          "twilioPrimaryPhoneNumber", "twilioSmsPhoneNumbers", "twilioCallVoice",
                          "providerConfig", "providerSecrets"
                   FROM "ProjectCallSMSConfig"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(cfg_id)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?
        } else {
            let sql = format!(
                r#"SELECT "_id", "projectId", "providerType", "twilioAccountSID", "twilioAuthToken",
                          "twilioPrimaryPhoneNumber", "twilioSmsPhoneNumbers", "twilioCallVoice",
                          "providerConfig", "providerSecrets"
                   FROM "ProjectCallSMSConfig"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                   ORDER BY COALESCE("{default_col}", FALSE) DESC,
                            COALESCE("isProjectDefault", FALSE) DESC,
                            "createdAt" ASC
                   LIMIT 1"#
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(project_id)
                .fetch_optional(&self.pool)
                .await?
        };
        let Some(row) = row else {
            return Ok(None);
        };
        let id: Uuid = row.try_get("_id")?;
        let pid: Uuid = row.try_get("projectId")?;
        let provider_type: Option<String> = row.try_get("providerType").ok().flatten();
        let raw_sid: Option<String> = row.try_get("twilioAccountSID").ok().flatten();
        let raw_tok: Option<String> = row.try_get("twilioAuthToken").ok().flatten();
        let primary_phone: Option<String> = row.try_get("twilioPrimaryPhoneNumber").ok().flatten();
        let sms_phones: Option<String> = row.try_get("twilioSmsPhoneNumbers").ok().flatten();
        let call_voice: Option<String> = row.try_get("twilioCallVoice").ok().flatten();
        let provider_config: Option<Value> = row.try_get("providerConfig").ok().flatten();
        let raw_secrets: Option<String> = row.try_get("providerSecrets").ok().flatten();

        let rec = ProjectCallSmsConfigRecord {
            id: id.to_string(),
            project_id: pid.to_string(),
            provider_type,
            twilio_account_sid: self.decrypt_secret(raw_sid),
            twilio_auth_token: self.decrypt_secret(raw_tok),
            twilio_primary_phone_number: primary_phone,
            twilio_call_voice: call_voice,
            provider_config,
            provider_secrets: self.decrypt_secret(raw_secrets),
        };
        let sms_from = sms_phones
            .as_deref()
            .and_then(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .find(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| rec.twilio_primary_phone_number.clone());
        Ok(Some((rec, sms_from)))
    }

    /// Sends an SMS with project channel gating, billing/balance checks, `SmsLog`
    /// persistence (pre-insert `'Sending'` -> CAS update `'Sent'`/`'Error'` + redacted
    /// subscription tokens), `AlternativeTelephonyDispatcher` + Twilio support,
    /// balance deduction, and `UserOnCallLogTimeline` CAS update.
    pub async fn send_sms(
        &self,
        to_number: &str,
        sms_text: &str,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let project_cfg = match about.project_id {
            Some(pid) => self
                .load_project_call_sms_config(pid, about.project_call_sms_config_id, false)
                .await
                .ok()
                .flatten(),
            None => None,
        };
        let has_custom_provider = project_cfg.is_some();
        let segments = sms_segment_count(sms_text);
        let cost_per_seg = self.costs.sms_default_cents;
        let cost_cents = i32::try_from(segments)
            .unwrap_or(1)
            .saturating_mul(cost_per_seg);
        let should_charge = self.billing_enabled && !has_custom_provider;
        let logged_text = redact_subscription_credentials(sms_text);

        if let Some(pid) = about.project_id {
            match check_project_channel_gate(
                &self.pool,
                pid,
                PaidMessagingChannel::Sms,
                cost_cents,
                should_charge,
            )
            .await
            {
                Ok(ChannelGateOutcome::Allowed) => {}
                Ok(ChannelGateOutcome::ProjectBlocked) => {
                    let msg = "Project is blocked.".to_string();
                    let _ = self
                        .insert_sms_log(
                            to_number,
                            None,
                            &logged_text,
                            "Error",
                            &msg,
                            0,
                            None,
                            None,
                            None,
                            0,
                            about,
                        )
                        .await;
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Ok(ChannelGateOutcome::ChannelDisabled(msg)) => {
                    let _ = self
                        .insert_sms_log(
                            to_number,
                            None,
                            &logged_text,
                            "Error",
                            &msg,
                            0,
                            None,
                            None,
                            None,
                            0,
                            about,
                        )
                        .await;
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Ok(ChannelGateOutcome::LowBalance { .. }) => {
                    let msg = "Cannot send SMS because of low balance.".to_string();
                    let _ = self
                        .insert_sms_log(
                            to_number,
                            None,
                            &logged_text,
                            "Low Balance",
                            &msg,
                            0,
                            None,
                            None,
                            None,
                            0,
                            about,
                        )
                        .await;
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Low Balance".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Err(err) => {
                    let msg = clip_text(
                        &format!("Could not verify project SMS settings: {err}"),
                        MAX_STATUS_MSG_LEN,
                    );
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
            }
        }

        // Pre-insert `SmsLog` in `'Sending'` with a random callback token.
        let callback_token = Uuid::new_v4().simple().to_string();
        let (provider_type_label, from_number): (String, Option<String>) =
            if let Some((ref cfg, ref sms_from)) = project_cfg {
                (
                    cfg.provider_type
                        .clone()
                        .unwrap_or_else(|| "Twilio".to_string()),
                    sms_from.clone(),
                )
            } else if let Some((_, _, _, ref sms_from)) = self.global_twilio {
                ("Twilio".to_string(), Some(sms_from.clone()))
            } else {
                ("Twilio".to_string(), None)
            };

        let log_id = self
            .insert_sms_log(
                to_number,
                from_number.as_deref(),
                &logged_text,
                "Sending",
                "Sending SMS...",
                0,
                Some(&callback_token),
                Some(&provider_type_label),
                None,
                1,
                about,
            )
            .await
            .ok();

        // Dispatch via AlternativeTelephonyDispatcher (for non-Twilio project configs) or TwilioClient.
        let dispatch_res: Result<String, String> = if let Some((ref cfg, ref sms_from)) =
            project_cfg
        {
            if let Some(mut alt_cfg) = project_call_sms_config_to_alternative_config(cfg, false) {
                if alt_cfg.status_callback_url.is_none() {
                    if let Some(lid) = log_id.filter(|id| !id.is_nil()) {
                        alt_cfg.status_callback_url = alt_provider_status_callback_url(
                            &self.public_base_url,
                            alt_cfg.kind,
                            &lid.to_string(),
                            &callback_token,
                            false,
                        );
                    }
                }
                self.alternative_dispatcher
                    .dispatch(&alt_cfg, to_number, sms_text, false)
                    .await
                    .map(|r| {
                        r.external_id
                            .unwrap_or_else(|| format!("http-{}", r.status_code))
                    })
                    .map_err(|e| e.to_string())
            } else if let (Some(sid), Some(tok), Some(from)) = (
                cfg.twilio_account_sid.as_ref(),
                cfg.twilio_auth_token.as_ref(),
                sms_from.as_ref(),
            ) {
                let client = TwilioClient::new(
                    sid.clone(),
                    tok.clone(),
                    from.clone(),
                    self.twilio_base_url.clone(),
                );
                client
                    .send_sms(to_number, sms_text, None)
                    .await
                    .map_err(|e| e.to_string())
            } else {
                Err("Project SMS provider configuration is incomplete.".to_string())
            }
        } else if let Some((ref sid, ref tok, _, ref sms_from)) = self.global_twilio {
            let client = TwilioClient::new(
                sid.clone(),
                tok.clone(),
                sms_from.clone(),
                self.twilio_base_url.clone(),
            );
            client
                .send_sms(to_number, sms_text, None)
                .await
                .map_err(|e| e.to_string())
        } else {
            Err("SMS provider is not configured.".to_string())
        };

        let charged = if dispatch_res.is_ok() && should_charge {
            cost_cents
        } else {
            0
        };

        let outcome = match dispatch_res {
            Ok(msg_id) => {
                let msg = format!("SMS sent ({msg_id}).");
                if let Some(lid) = log_id {
                    self.finalize_sms_log(lid, "Sent", &msg, Some(&msg_id), charged, 1)
                        .await;
                }
                if let Some(pid) = about.project_id {
                    if charged > 0 {
                        let _ = deduct_project_messaging_balance(&self.pool, pid, charged).await;
                    }
                }
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = record_timeline_send_result(&self.pool, tid, "Sent", &msg).await;
                }
                ChannelDeliveryOutcome {
                    sent: true,
                    log_status: "Sent".to_string(),
                    status_message: msg,
                    provider_id: Some(msg_id),
                    cost_cents: charged,
                }
            }
            Err(err) => {
                let msg = clip_text(&err, MAX_STATUS_MSG_LEN);
                if let Some(lid) = log_id {
                    self.finalize_sms_log(lid, "Error", &msg, None, 0, 1).await;
                }
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                }
                ChannelDeliveryOutcome {
                    sent: false,
                    log_status: "Error".to_string(),
                    status_message: msg,
                    provider_id: None,
                    cost_cents: 0,
                }
            }
        };
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_sms_log(
        &self,
        to_number: &str,
        from_number: Option<&str>,
        sms_text: &str,
        status: &str,
        status_message: &str,
        cost_cents: i32,
        callback_token: Option<&str>,
        provider_type: Option<&str>,
        provider_message_id: Option<&str>,
        attempts: i32,
        about: &NotificationAbout,
    ) -> Result<Uuid, sqlx::Error> {
        let Some(project_id) = about.project_id else {
            return Ok(Uuid::nil());
        };
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SmsLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "toNumber", "fromNumber", "smsText", "status", "statusMessage",
                   "smsCostInUSDCents", "statusCallbackToken", "providerType",
                   "providerMessageId", "attempts",
                   "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                   "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId", "userOnCallLogTimelineId"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5, $6, $7,
                   $8, $9, $10, $11, $12,
                   $13, $14, $15, $16,
                   $17, $18, $19, $20,
                   $21, $22, $23, $24
               )"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(clip_text(to_number, 30))
        .bind(from_number.map(|s| clip_text(s, 30)))
        .bind(sms_text)
        .bind(status)
        .bind(clip_text(status_message, MAX_STATUS_MSG_LEN))
        .bind(cost_cents)
        .bind(callback_token)
        .bind(provider_type)
        .bind(provider_message_id)
        .bind(attempts)
        .bind(about.incident_id)
        .bind(about.alert_id)
        .bind(about.monitor_id)
        .bind(about.scheduled_maintenance_id)
        .bind(about.status_page_id)
        .bind(about.status_page_announcement_id)
        .bind(about.user_id)
        .bind(about.team_id)
        .bind(about.on_call_duty_policy_id)
        .bind(about.on_call_duty_policy_escalation_rule_id)
        .bind(about.on_call_duty_policy_schedule_id)
        .bind(about.user_on_call_log_timeline_id)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn finalize_sms_log(
        &self,
        log_id: Uuid,
        status: &str,
        status_message: &str,
        provider_message_id: Option<&str>,
        cost_cents: i32,
        attempts: i32,
    ) {
        if log_id.is_nil() {
            return;
        }
        let clipped = clip_text(status_message, MAX_STATUS_MSG_LEN);
        let cas = sqlx::query(
            r#"UPDATE "SmsLog"
               SET "status" = $2,
                   "statusMessage" = $3,
                   "providerMessageId" = COALESCE($4, "providerMessageId"),
                   "smsCostInUSDCents" = $5,
                   "attempts" = $6,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Sending'"#,
        )
        .bind(log_id)
        .bind(status)
        .bind(&clipped)
        .bind(provider_message_id)
        .bind(cost_cents)
        .bind(attempts)
        .execute(&self.pool)
        .await;
        if let Ok(res) = cas {
            if res.rows_affected() == 0 {
                let _ = sqlx::query(
                    r#"UPDATE "SmsLog"
                       SET "smsCostInUSDCents" = $2,
                           "attempts" = $3,
                           "providerMessageId" = COALESCE($4, "providerMessageId"),
                           "updatedAt" = NOW()
                       WHERE "_id" = $1"#,
                )
                .bind(log_id)
                .bind(cost_cents)
                .bind(attempts)
                .bind(provider_message_id)
                .execute(&self.pool)
                .await;
            }
        }
    }

    /// Places a voice call with project channel gating, billing/balance checks,
    /// `CallLog` persistence (`userOnCallLogTimelineId`), alternative telephony
    /// & Twilio `<Gather>` TwiML support, balance deduction, and timeline CAS.
    pub async fn make_call(
        &self,
        to_number: &str,
        plain_message: &str,
        steps: &[TwimlStep],
        language: &str,
        voice: Option<&str>,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let project_cfg = match about.project_id {
            Some(pid) => self
                .load_project_call_sms_config(pid, about.project_call_sms_config_id, true)
                .await
                .ok()
                .flatten(),
            None => None,
        };
        let has_custom_provider = project_cfg.is_some();
        let cost_cents = self.costs.call_default_cents_per_min;
        let should_charge = self.billing_enabled && !has_custom_provider;
        let call_data = json!({
            "message": plain_message,
            "language": language,
            "stepCount": steps.len(),
        });

        if let Some(pid) = about.project_id {
            match check_project_channel_gate(
                &self.pool,
                pid,
                PaidMessagingChannel::Call,
                cost_cents,
                should_charge,
            )
            .await
            {
                Ok(ChannelGateOutcome::Allowed) => {}
                Ok(ChannelGateOutcome::ProjectBlocked) => {
                    let msg = "Project is blocked.".to_string();
                    let _ = self
                        .insert_call_log(
                            to_number, None, &call_data, "Error", &msg, 0, None, None, None, 0,
                            about,
                        )
                        .await;
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Ok(ChannelGateOutcome::ChannelDisabled(msg)) => {
                    let _ = self
                        .insert_call_log(
                            to_number, None, &call_data, "Error", &msg, 0, None, None, None, 0,
                            about,
                        )
                        .await;
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Ok(ChannelGateOutcome::LowBalance { .. }) => {
                    let msg = "Cannot make a call because of low balance.".to_string();
                    let _ = self
                        .insert_call_log(
                            to_number,
                            None,
                            &call_data,
                            "Low Balance",
                            &msg,
                            0,
                            None,
                            None,
                            None,
                            0,
                            about,
                        )
                        .await;
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Low Balance".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Err(err) => {
                    let msg = clip_text(
                        &format!("Could not verify project call settings: {err}"),
                        MAX_STATUS_MSG_LEN,
                    );
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
            }
        }

        let callback_token = Uuid::new_v4().simple().to_string();
        let (provider_type_label, from_number): (String, Option<String>) =
            if let Some((ref cfg, _)) = project_cfg {
                (
                    cfg.provider_type
                        .clone()
                        .unwrap_or_else(|| "Twilio".to_string()),
                    cfg.twilio_primary_phone_number.clone(),
                )
            } else if let Some((_, _, ref primary, _)) = self.global_twilio {
                ("Twilio".to_string(), Some(primary.clone()))
            } else {
                ("Twilio".to_string(), None)
            };

        // Pre-insert CallLog in 'Calling' state so alternative-provider status/answer
        // callback URLs carry the real CallLog UUID + statusCallbackToken (#14109).
        let call_log_id = self
            .insert_call_log(
                to_number,
                from_number.as_deref(),
                &call_data,
                "Calling",
                "Placing call...",
                0,
                Some(&callback_token),
                Some(&provider_type_label),
                None,
                1,
                about,
            )
            .await
            .ok();

        let dispatch_res: Result<String, String> = if let Some((ref cfg, _)) = project_cfg {
            if let Some(mut alt_cfg) = project_call_sms_config_to_alternative_config(cfg, true) {
                if let Some(lid) = call_log_id.filter(|id| !id.is_nil()) {
                    let lid_str = lid.to_string();
                    if alt_cfg.status_callback_url.is_none() {
                        alt_cfg.status_callback_url = alt_provider_status_callback_url(
                            &self.public_base_url,
                            alt_cfg.kind,
                            &lid_str,
                            &callback_token,
                            true,
                        );
                    }
                    if alt_cfg.kind == TelephonyProviderKind::Plivo && alt_cfg.answer_url.is_none()
                    {
                        alt_cfg.answer_url = Some(format!(
                            "{}/notification/call/plivo-answer/{lid_str}/{callback_token}",
                            self.public_base_url.trim_end_matches('/')
                        ));
                    }
                }
                self.alternative_dispatcher
                    .dispatch(&alt_cfg, to_number, plain_message, true)
                    .await
                    .map(|r| {
                        r.external_id
                            .unwrap_or_else(|| format!("http-{}", r.status_code))
                    })
                    .map_err(|e| e.to_string())
            } else if let (Some(sid), Some(tok), Some(from)) = (
                cfg.twilio_account_sid.as_ref(),
                cfg.twilio_auth_token.as_ref(),
                cfg.twilio_primary_phone_number.as_ref(),
            ) {
                let effective_voice = voice.or(cfg.twilio_call_voice.as_deref());
                let client = TwilioClient::new(
                    sid.clone(),
                    tok.clone(),
                    from.clone(),
                    self.twilio_base_url.clone(),
                );
                client
                    .make_call(to_number, steps, language, None, None, effective_voice)
                    .await
                    .map_err(|e| e.to_string())
            } else {
                Err("Project call provider configuration is incomplete.".to_string())
            }
        } else if let Some((ref sid, ref tok, ref primary, _)) = self.global_twilio {
            let client = TwilioClient::new(
                sid.clone(),
                tok.clone(),
                primary.clone(),
                self.twilio_base_url.clone(),
            );
            client
                .make_call(to_number, steps, language, None, None, voice)
                .await
                .map_err(|e| e.to_string())
        } else {
            Err("Voice call provider is not configured.".to_string())
        };

        let charged = if dispatch_res.is_ok() && should_charge {
            cost_cents
        } else {
            0
        };

        match dispatch_res {
            Ok(call_id) => {
                let msg = format!("Call placed ({call_id}).");
                if let Some(lid) = call_log_id {
                    self.finalize_call_log(lid, "Success", &msg, Some(&call_id), charged, 1)
                        .await;
                }
                if let Some(pid) = about.project_id {
                    if charged > 0 {
                        let _ = deduct_project_messaging_balance(&self.pool, pid, charged).await;
                    }
                }
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = record_timeline_send_result(&self.pool, tid, "Sent", &msg).await;
                }
                ChannelDeliveryOutcome {
                    sent: true,
                    log_status: "Success".to_string(),
                    status_message: msg,
                    provider_id: Some(call_id),
                    cost_cents: charged,
                }
            }
            Err(err) => {
                let msg = clip_text(&err, MAX_STATUS_MSG_LEN);
                if let Some(lid) = call_log_id {
                    self.finalize_call_log(lid, "Error", &msg, None, 0, 1).await;
                }
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                }
                ChannelDeliveryOutcome {
                    sent: false,
                    log_status: "Error".to_string(),
                    status_message: msg,
                    provider_id: None,
                    cost_cents: 0,
                }
            }
        }
    }

    async fn finalize_call_log(
        &self,
        log_id: Uuid,
        status: &str,
        status_message: &str,
        provider_call_id: Option<&str>,
        cost_cents: i32,
        attempts: i32,
    ) {
        if log_id.is_nil() {
            return;
        }
        let clipped = clip_text(status_message, MAX_STATUS_MSG_LEN);
        let cas = sqlx::query(
            r#"UPDATE "CallLog"
               SET "status" = $2,
                   "statusMessage" = $3,
                   "providerCallId" = COALESCE($4, "providerCallId"),
                   "callCostInUSDCents" = $5,
                   "attempts" = $6,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Calling'"#,
        )
        .bind(log_id)
        .bind(status)
        .bind(&clipped)
        .bind(provider_call_id)
        .bind(cost_cents)
        .bind(attempts)
        .execute(&self.pool)
        .await;
        if let Ok(res) = cas {
            if res.rows_affected() == 0 {
                let _ = sqlx::query(
                    r#"UPDATE "CallLog"
                       SET "providerCallId" = COALESCE($2, "providerCallId"),
                           "callCostInUSDCents" = GREATEST("callCostInUSDCents", $3),
                           "updatedAt" = NOW(),
                           "version" = "version" + 1
                       WHERE "_id" = $1"#,
                )
                .bind(log_id)
                .bind(provider_call_id)
                .bind(cost_cents)
                .execute(&self.pool)
                .await;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_call_log(
        &self,
        to_number: &str,
        from_number: Option<&str>,
        call_data: &Value,
        status: &str,
        status_message: &str,
        cost_cents: i32,
        callback_token: Option<&str>,
        provider_type: Option<&str>,
        provider_call_id: Option<&str>,
        attempts: i32,
        about: &NotificationAbout,
    ) -> Result<Uuid, sqlx::Error> {
        let Some(project_id) = about.project_id else {
            return Ok(Uuid::nil());
        };
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CallLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "toNumber", "fromNumber", "callData", "status", "statusMessage",
                   "callCostInUSDCents", "statusCallbackToken", "providerType",
                   "providerCallId", "attempts",
                   "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                   "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId", "userOnCallLogTimelineId"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5, $6, $7,
                   $8, $9, $10, $11, $12,
                   $13, $14, $15, $16,
                   $17, $18, $19, $20,
                   $21, $22, $23, $24
               )"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(clip_text(to_number, 30))
        .bind(from_number.map(|s| clip_text(s, 30)))
        .bind(call_data)
        .bind(status)
        .bind(clip_text(status_message, MAX_STATUS_MSG_LEN))
        .bind(cost_cents)
        .bind(callback_token)
        .bind(provider_type)
        .bind(provider_call_id)
        .bind(attempts)
        .bind(about.incident_id)
        .bind(about.alert_id)
        .bind(about.monitor_id)
        .bind(about.scheduled_maintenance_id)
        .bind(about.status_page_id)
        .bind(about.status_page_announcement_id)
        .bind(about.user_id)
        .bind(about.team_id)
        .bind(about.on_call_duty_policy_id)
        .bind(about.on_call_duty_policy_escalation_rule_id)
        .bind(about.on_call_duty_policy_schedule_id)
        .bind(about.user_on_call_log_timeline_id)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Sends a push notification via `ExpoPushClient`, writes `"PushNotificationLog"`,
    /// and updates `"UserOnCallLogTimeline"` via CAS.
    pub async fn send_push(
        &self,
        target: ExpoPushTarget,
        device_type: Option<&str>,
        device_name: Option<&str>,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let title = target.title.clone();
        let body = target.body.clone();
        let res = match self.expo_push_client.send_batch(&[target]).await {
            Ok(ExpoRelayOutcome::Tickets(tickets)) => {
                if let Some(ok_ticket) = tickets.iter().find(|t| t.status == "ok") {
                    Ok(("Push notification sent.".to_string(), ok_ticket.id.clone()))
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
        };

        let (sent, log_status, status_message, provider_id) = match res {
            Ok((msg, id)) => (true, "Success", msg, id),
            Err(err) => (false, "Error", clip_text(&err, MAX_STATUS_MSG_LEN), None),
        };

        if let Some(project_id) = about.project_id {
            let _ = sqlx::query(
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
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(clip_text(&title, 500))
            .bind(&body)
            .bind(device_type.map(|s| clip_text(s, 100)))
            .bind(device_name.map(|s| clip_text(s, 100)))
            .bind(log_status)
            .bind(clip_text(&status_message, MAX_STATUS_MSG_LEN))
            .bind(about.incident_id)
            .bind(about.alert_id)
            .bind(about.monitor_id)
            .bind(about.scheduled_maintenance_id)
            .bind(about.status_page_id)
            .bind(about.status_page_announcement_id)
            .bind(about.user_id)
            .bind(about.team_id)
            .bind(about.on_call_duty_policy_id)
            .bind(about.on_call_duty_policy_escalation_rule_id)
            .bind(about.on_call_duty_policy_schedule_id)
            .execute(&self.pool)
            .await;
        }

        if let Some(tid) = about.user_on_call_log_timeline_id {
            let tl_status = if sent { "Sent" } else { "Error" };
            let _ = record_timeline_send_result(&self.pool, tid, tl_status, &status_message).await;
        }

        ChannelDeliveryOutcome {
            sent,
            log_status: log_status.to_string(),
            status_message,
            provider_id,
            cost_cents: 0,
        }
    }

    /// Sends a WhatsApp template message with project gate & billing, writes
    /// `"WhatsAppLog"` (with `"userOnCallLogTimelineId"`), deducts balance, and
    /// updates `"UserOnCallLogTimeline"` via CAS.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_whatsapp(
        &self,
        to_number: &str,
        template_name: &str,
        language: &str,
        body_template: &str,
        var_order: &[String],
        vars: &HashMap<String, String>,
        rendered_preview: &str,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let cost_cents = self.costs.whatsapp_default_cents;
        let should_charge = self.billing_enabled && cost_cents > 0;

        if let Some(pid) = about.project_id {
            match check_project_channel_gate(
                &self.pool,
                pid,
                PaidMessagingChannel::WhatsApp,
                cost_cents,
                should_charge,
            )
            .await
            {
                Ok(ChannelGateOutcome::Allowed) => {}
                Ok(ChannelGateOutcome::ProjectBlocked) => {
                    let msg = "Project is blocked.".to_string();
                    let _ = self
                        .insert_whatsapp_log(
                            to_number,
                            None,
                            rendered_preview,
                            "Error",
                            &msg,
                            0,
                            None,
                            0,
                            about,
                        )
                        .await;
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Ok(ChannelGateOutcome::ChannelDisabled(msg)) => {
                    let _ = self
                        .insert_whatsapp_log(
                            to_number,
                            None,
                            rendered_preview,
                            "Error",
                            &msg,
                            0,
                            None,
                            0,
                            about,
                        )
                        .await;
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Ok(ChannelGateOutcome::LowBalance { .. }) => {
                    let msg = "Cannot send WhatsApp message because of low balance.".to_string();
                    let _ = self
                        .insert_whatsapp_log(
                            to_number,
                            None,
                            rendered_preview,
                            "Low Balance",
                            &msg,
                            0,
                            None,
                            0,
                            about,
                        )
                        .await;
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Low Balance".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Err(err) => {
                    let msg = clip_text(&err.to_string(), MAX_STATUS_MSG_LEN);
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
            }
        }

        let creds: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "metaWhatsAppAccessToken", "metaWhatsAppPhoneNumberId"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();

        let (access_token, phone_number_id) = match creds {
            Some((tok, pid)) => match (
                self.decrypt_secret(tok),
                pid.filter(|s| !s.trim().is_empty()),
            ) {
                (Some(t), Some(p)) => (t, p),
                _ => {
                    let msg = "WhatsApp credentials are incomplete.".to_string();
                    let _ = self
                        .insert_whatsapp_log(
                            to_number,
                            None,
                            rendered_preview,
                            "Error",
                            &msg,
                            0,
                            None,
                            0,
                            about,
                        )
                        .await;
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
            },
            None => {
                let msg = "WhatsApp is not configured.".to_string();
                let _ = self
                    .insert_whatsapp_log(
                        to_number,
                        None,
                        rendered_preview,
                        "Error",
                        &msg,
                        0,
                        None,
                        0,
                        about,
                    )
                    .await;
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                }
                return ChannelDeliveryOutcome {
                    sent: false,
                    log_status: "Error".to_string(),
                    status_message: msg,
                    provider_id: None,
                    cost_cents: 0,
                };
            }
        };

        let log_id = self
            .insert_whatsapp_log(
                to_number,
                Some(&phone_number_id),
                rendered_preview,
                "Queued",
                "Sending WhatsApp message...",
                0,
                None,
                1,
                about,
            )
            .await
            .ok();

        match self
            .whatsapp_client
            .send_template_message(
                &access_token,
                &phone_number_id,
                to_number,
                template_name,
                language,
                body_template,
                var_order,
                vars,
            )
            .await
        {
            Ok(msg_id) => {
                let charged = if should_charge { cost_cents } else { 0 };
                let msg = format!("WhatsApp message sent ({msg_id}).");
                if let Some(lid) = log_id {
                    if !lid.is_nil() {
                        let _ = sqlx::query(
                            r#"UPDATE "WhatsAppLog"
                               SET "status" = 'Sent',
                                   "statusMessage" = $2,
                                   "whatsAppMessageId" = $3,
                                   "whatsAppCostInUSDCents" = $4,
                                   "updatedAt" = NOW(),
                                   "version" = "version" + 1
                               WHERE "_id" = $1"#,
                        )
                        .bind(lid)
                        .bind(clip_text(&msg, MAX_STATUS_MSG_LEN))
                        .bind(&msg_id)
                        .bind(charged)
                        .execute(&self.pool)
                        .await;
                    }
                }
                if let Some(pid) = about.project_id {
                    if charged > 0 {
                        let _ = deduct_project_messaging_balance(&self.pool, pid, charged).await;
                    }
                }
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = record_timeline_send_result(&self.pool, tid, "Sent", &msg).await;
                }
                ChannelDeliveryOutcome {
                    sent: true,
                    log_status: "Sent".to_string(),
                    status_message: msg,
                    provider_id: Some(msg_id),
                    cost_cents: charged,
                }
            }
            Err(err) => {
                let msg = clip_text(&err.to_string(), MAX_STATUS_MSG_LEN);
                if let Some(lid) = log_id {
                    if !lid.is_nil() {
                        let _ = sqlx::query(
                            r#"UPDATE "WhatsAppLog"
                               SET "status" = 'Error',
                                   "statusMessage" = $2,
                                   "updatedAt" = NOW(),
                                   "version" = "version" + 1
                               WHERE "_id" = $1"#,
                        )
                        .bind(lid)
                        .bind(&msg)
                        .execute(&self.pool)
                        .await;
                    }
                }
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                }
                ChannelDeliveryOutcome {
                    sent: false,
                    log_status: "Error".to_string(),
                    status_message: msg,
                    provider_id: None,
                    cost_cents: 0,
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_whatsapp_log(
        &self,
        to_number: &str,
        from_number: Option<&str>,
        message_text: &str,
        status: &str,
        status_message: &str,
        cost_cents: i32,
        whatsapp_message_id: Option<&str>,
        attempts: i32,
        about: &NotificationAbout,
    ) -> Result<Uuid, sqlx::Error> {
        let Some(project_id) = about.project_id else {
            return Ok(Uuid::nil());
        };
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "WhatsAppLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "toNumber", "fromNumber", "messageText", "status", "statusMessage",
                   "whatsAppCostInUSDCents", "whatsAppMessageId", "attempts",
                   "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                   "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId", "userOnCallLogTimelineId"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5, $6, $7,
                   $8, $9, $10,
                   $11, $12, $13, $14,
                   $15, $16, $17, $18,
                   $19, $20, $21, $22
               )"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(clip_text(to_number, 30))
        .bind(from_number.map(|s| clip_text(s, 30)))
        .bind(message_text)
        .bind(status)
        .bind(clip_text(status_message, MAX_STATUS_MSG_LEN))
        .bind(cost_cents)
        .bind(whatsapp_message_id)
        .bind(attempts)
        .bind(about.incident_id)
        .bind(about.alert_id)
        .bind(about.monitor_id)
        .bind(about.scheduled_maintenance_id)
        .bind(about.status_page_id)
        .bind(about.status_page_announcement_id)
        .bind(about.user_id)
        .bind(about.team_id)
        .bind(about.on_call_duty_policy_id)
        .bind(about.on_call_duty_policy_escalation_rule_id)
        .bind(about.on_call_duty_policy_schedule_id)
        .bind(about.user_on_call_log_timeline_id)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Sends a Telegram message with project gate & billing, writes `"TelegramLog"`,
    /// deducts balance, and updates `"UserOnCallLogTimeline"` via CAS.
    pub async fn send_telegram(
        &self,
        chat_id: &str,
        message_text: &str,
        parse_mode: Option<&str>,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let cost_cents = self.costs.telegram_default_cents;
        let should_charge = self.billing_enabled && cost_cents > 0;

        if let Some(pid) = about.project_id {
            match check_project_channel_gate(
                &self.pool,
                pid,
                PaidMessagingChannel::Telegram,
                cost_cents,
                should_charge,
            )
            .await
            {
                Ok(ChannelGateOutcome::Allowed) => {}
                Ok(ChannelGateOutcome::ProjectBlocked) => {
                    let msg = "Project is blocked.".to_string();
                    let _ = self
                        .insert_telegram_log(
                            chat_id,
                            None,
                            message_text,
                            "Error",
                            &msg,
                            0,
                            None,
                            0,
                            about,
                        )
                        .await;
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Ok(ChannelGateOutcome::ChannelDisabled(msg)) => {
                    let _ = self
                        .insert_telegram_log(
                            chat_id,
                            None,
                            message_text,
                            "Error",
                            &msg,
                            0,
                            None,
                            0,
                            about,
                        )
                        .await;
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Ok(ChannelGateOutcome::LowBalance { .. }) => {
                    let msg = "Cannot send Telegram message because of low balance.".to_string();
                    let _ = self
                        .insert_telegram_log(
                            chat_id,
                            None,
                            message_text,
                            "Low Balance",
                            &msg,
                            0,
                            None,
                            0,
                            about,
                        )
                        .await;
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Low Balance".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Err(err) => {
                    let msg = clip_text(&err.to_string(), MAX_STATUS_MSG_LEN);
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
            }
        }

        let cfg_row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "telegramBotToken", "telegramBotUsername"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();

        let (bot_token, bot_username) = match cfg_row {
            Some((tok, uname)) => match self.decrypt_secret(tok) {
                Some(t) => (t, uname),
                None => {
                    let msg = "Telegram bot token is not configured.".to_string();
                    let _ = self
                        .insert_telegram_log(
                            chat_id,
                            None,
                            message_text,
                            "Error",
                            &msg,
                            0,
                            None,
                            0,
                            about,
                        )
                        .await;
                    if let Some(tid) = about.user_on_call_log_timeline_id {
                        let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                    }
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
            },
            None => {
                let msg = "Telegram bot token is not configured.".to_string();
                let _ = self
                    .insert_telegram_log(
                        chat_id,
                        None,
                        message_text,
                        "Error",
                        &msg,
                        0,
                        None,
                        0,
                        about,
                    )
                    .await;
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                }
                return ChannelDeliveryOutcome {
                    sent: false,
                    log_status: "Error".to_string(),
                    status_message: msg,
                    provider_id: None,
                    cost_cents: 0,
                };
            }
        };

        match self
            .telegram_client
            .send_message(&bot_token, chat_id, message_text, parse_mode)
            .await
        {
            Ok(msg_id) => {
                let msg_id_str = msg_id.to_string();
                let charged = if should_charge { cost_cents } else { 0 };
                let msg = format!("Telegram message sent ({msg_id_str}).");
                let _ = self
                    .insert_telegram_log(
                        chat_id,
                        bot_username.as_deref(),
                        message_text,
                        "Sent",
                        &msg,
                        charged,
                        Some(&msg_id_str),
                        1,
                        about,
                    )
                    .await;
                if let Some(pid) = about.project_id {
                    if charged > 0 {
                        let _ = deduct_project_messaging_balance(&self.pool, pid, charged).await;
                    }
                }
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = record_timeline_send_result(&self.pool, tid, "Sent", &msg).await;
                }
                ChannelDeliveryOutcome {
                    sent: true,
                    log_status: "Sent".to_string(),
                    status_message: msg,
                    provider_id: Some(msg_id_str),
                    cost_cents: charged,
                }
            }
            Err(err) => {
                let msg = clip_text(&err.to_string(), MAX_STATUS_MSG_LEN);
                let _ = self
                    .insert_telegram_log(
                        chat_id,
                        bot_username.as_deref(),
                        message_text,
                        "Error",
                        &msg,
                        0,
                        None,
                        1,
                        about,
                    )
                    .await;
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = record_timeline_send_result(&self.pool, tid, "Error", &msg).await;
                }
                ChannelDeliveryOutcome {
                    sent: false,
                    log_status: "Error".to_string(),
                    status_message: msg,
                    provider_id: None,
                    cost_cents: 0,
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_telegram_log(
        &self,
        to_chat_id: &str,
        from_bot_username: Option<&str>,
        message_text: &str,
        status: &str,
        status_message: &str,
        cost_cents: i32,
        telegram_message_id: Option<&str>,
        attempts: i32,
        about: &NotificationAbout,
    ) -> Result<Uuid, sqlx::Error> {
        let Some(project_id) = about.project_id else {
            return Ok(Uuid::nil());
        };
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TelegramLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "toChatId", "fromBotUsername", "messageText", "telegramMessageId",
                   "status", "statusMessage", "telegramCostInUSDCents", "attempts",
                   "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                   "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5, $6,
                   $7, $8, $9, $10,
                   $11, $12, $13, $14,
                   $15, $16, $17, $18,
                   $19, $20, $21
               )"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(clip_text(to_chat_id, 100))
        .bind(from_bot_username.map(|s| clip_text(s, 100)))
        .bind(message_text)
        .bind(telegram_message_id)
        .bind(status)
        .bind(clip_text(status_message, MAX_STATUS_MSG_LEN))
        .bind(cost_cents)
        .bind(attempts)
        .bind(about.incident_id)
        .bind(about.alert_id)
        .bind(about.monitor_id)
        .bind(about.scheduled_maintenance_id)
        .bind(about.status_page_id)
        .bind(about.status_page_announcement_id)
        .bind(about.user_id)
        .bind(about.team_id)
        .bind(about.on_call_duty_policy_id)
        .bind(about.on_call_duty_policy_escalation_rule_id)
        .bind(about.on_call_duty_policy_schedule_id)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Sends a signed JSON webhook (`UserWebhook` / `CustomNotificationChannel`),
    /// writes `"WebhookLog"`, and updates `"UserOnCallLogTimeline"` via CAS.
    pub async fn send_webhook(
        &self,
        webhook_url: &str,
        secret: Option<&str>,
        event_type: Option<&str>,
        payload: &Value,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let req_body = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_string());
        let resolved_ips = resolve_url_ips(webhook_url).await;
        let res = match resolved_ips {
            Ok(ips) => send_signed_webhook(
                &self.webhook_ssrf_policy,
                webhook_url,
                ips,
                secret,
                event_type,
                payload,
                [Duration::from_millis(50), Duration::from_millis(100)],
            )
            .await
            .map_err(|e| e.to_string()),
            Err(err) => Err(err),
        };

        let (sent, log_status, status_code, resp_body, attempts, status_message) = match res {
            Ok(delivery) => {
                let attempts_i32 = i32::try_from(delivery.attempts.max(1)).unwrap_or(1);
                if delivery.delivered {
                    let msg = match delivery.status_code {
                        Some(code) => format!("Webhook delivered (HTTP {code})."),
                        None => "Webhook delivered.".to_string(),
                    };
                    (
                        true,
                        "Success",
                        delivery.status_code.map(i32::from),
                        None::<String>,
                        attempts_i32,
                        msg,
                    )
                } else {
                    let err_msg = delivery
                        .error
                        .unwrap_or_else(|| "Webhook delivery failed.".to_string());
                    (
                        false,
                        "Error",
                        delivery.status_code.map(i32::from),
                        None::<String>,
                        attempts_i32,
                        clip_text(&err_msg, MAX_STATUS_MSG_LEN),
                    )
                }
            }
            Err(err) => (
                false,
                "Error",
                None,
                None,
                1,
                clip_text(&err, MAX_STATUS_MSG_LEN),
            ),
        };

        if let Some(project_id) = about.project_id {
            let _ = sqlx::query(
                r#"INSERT INTO "WebhookLog" (
                       "_id", "createdAt", "updatedAt", "version", "projectId",
                       "webhookUrl", "requestBody", "responseStatusCode", "responseBody",
                       "status", "statusMessage", "attempts",
                       "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                       "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                       "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                       "onCallDutyPolicyScheduleId"
                   ) VALUES (
                       $1, NOW(), NOW(), 1, $2,
                       $3, $4, $5, $6,
                       $7, $8, $9,
                       $10, $11, $12, $13,
                       $14, $15, $16, $17,
                       $18, $19, $20
                   )"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(clip_text(webhook_url, 500))
            .bind(&req_body)
            .bind(status_code)
            .bind(resp_body.as_deref())
            .bind(log_status)
            .bind(clip_text(&status_message, MAX_STATUS_MSG_LEN))
            .bind(attempts)
            .bind(about.incident_id)
            .bind(about.alert_id)
            .bind(about.monitor_id)
            .bind(about.scheduled_maintenance_id)
            .bind(about.status_page_id)
            .bind(about.status_page_announcement_id)
            .bind(about.user_id)
            .bind(about.team_id)
            .bind(about.on_call_duty_policy_id)
            .bind(about.on_call_duty_policy_escalation_rule_id)
            .bind(about.on_call_duty_policy_schedule_id)
            .execute(&self.pool)
            .await;
        }

        if let Some(tid) = about.user_on_call_log_timeline_id {
            let tl_status = if sent { "Sent" } else { "Error" };
            let _ = record_timeline_send_result(&self.pool, tid, tl_status, &status_message).await;
        }

        ChannelDeliveryOutcome {
            sent,
            log_status: log_status.to_string(),
            status_message,
            provider_id: None,
            cost_cents: 0,
        }
    }

    /// Sends a direct message via Slack, Microsoft Teams, or Mattermost, writes
    /// `"WorkspaceNotificationLog"` (`actionType = 'SendMessage'`), and updates
    /// `"UserOnCallLogTimeline"` via CAS.
    pub async fn send_workspace_dm(
        &self,
        workspace_type: &str,
        target_channel_or_user: &str,
        title: &str,
        markdown_message: &str,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let Some(project_id) = about.project_id else {
            let msg = "Project ID is required for workspace messages.".to_string();
            return ChannelDeliveryOutcome {
                sent: false,
                log_status: "Error".to_string(),
                status_message: msg,
                provider_id: None,
                cost_cents: 0,
            };
        };

        let send_res: Result<(Option<String>, String), String> = match workspace_type {
            "Slack" => {
                let token_row: Option<String> = sqlx::query_scalar(
                    r#"SELECT "authToken" FROM "WorkspaceProjectAuthToken"
                       WHERE "projectId" = $1 AND "workspaceType" = 'Slack'
                         AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC LIMIT 1"#,
                )
                .bind(project_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| e.to_string())
                .ok()
                .flatten();
                match self.decrypt_secret(token_row) {
                    Some(auth_token) => {
                        let empty_uploads = HashMap::new();
                        let built = build_slack_blocks(
                            &[SlackBlockInput::Markdown(markdown_message.to_string())],
                            &empty_uploads,
                            false,
                        );
                        self.slack_client
                            .chat_post_message(
                                &auth_token,
                                target_channel_or_user,
                                markdown_message,
                                &built,
                                None,
                            )
                            .await
                            .map(|res| {
                                (
                                    Some(res.ts.clone()),
                                    format!("Slack message sent ({}).", res.ts),
                                )
                            })
                            .map_err(|e| e.to_string())
                    }
                    None => Err("Slack workspace token is not configured.".to_string()),
                }
            }
            "MicrosoftTeams" => {
                let token_row: Option<(String, Value)> = sqlx::query_as(
                    r#"SELECT "authToken", "miscData" FROM "WorkspaceProjectAuthToken"
                       WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams'
                         AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC LIMIT 1"#,
                )
                .bind(project_id)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten();
                match token_row {
                    Some((raw_token, misc)) => match self.decrypt_secret(Some(raw_token)) {
                        Some(bot_token) => {
                            let service_url = misc.get("serviceUrl").and_then(Value::as_str);
                            self.teams_client
                                .send_proactive_card(
                                    service_url,
                                    target_channel_or_user,
                                    &bot_token,
                                    title,
                                    markdown_message,
                                    &[],
                                )
                                .await
                                .map(|res| {
                                    (
                                        Some(res.activity_id.clone()),
                                        format!(
                                            "Microsoft Teams message sent ({}).",
                                            res.activity_id
                                        ),
                                    )
                                })
                                .map_err(|e| e.to_string())
                        }
                        None => Err("Microsoft Teams workspace token is empty.".to_string()),
                    },
                    None => Err("Microsoft Teams workspace token is not configured.".to_string()),
                }
            }
            "Mattermost" => {
                let token_row: Option<(String, Value)> = sqlx::query_as(
                    r#"SELECT "authToken", "miscData" FROM "WorkspaceProjectAuthToken"
                       WHERE "projectId" = $1 AND "workspaceType" = 'Mattermost'
                         AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC LIMIT 1"#,
                )
                .bind(project_id)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten();
                match token_row {
                    Some((raw_token, misc)) => {
                        let server_url = misc
                            .get("serverUrl")
                            .or_else(|| misc.get("mattermostServerUrl"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        match (self.decrypt_secret(Some(raw_token)), server_url) {
                            (Some(token), Some(base_url)) => {
                                let post_url =
                                    format!("{}/api/v4/posts", base_url.trim_end_matches('/'));
                                match self
                                    .http_client
                                    .post(&post_url)
                                    .bearer_auth(&token)
                                    .json(&json!({
                                        "channel_id": target_channel_or_user,
                                        "message": markdown_message,
                                    }))
                                    .send()
                                    .await
                                {
                                    Ok(resp) if resp.status().is_success() => {
                                        let body: Value =
                                            resp.json().await.unwrap_or_else(|_| json!({}));
                                        let pid = body
                                            .get("id")
                                            .and_then(Value::as_str)
                                            .map(str::to_owned);
                                        Ok((pid, "Mattermost message sent.".to_string()))
                                    }
                                    Ok(resp) => Err(format!(
                                        "Mattermost API returned HTTP {}",
                                        resp.status()
                                    )),
                                    Err(err) => Err(err.to_string()),
                                }
                            }
                            _ => Err("Mattermost workspace token or serverUrl is incomplete."
                                .to_string()),
                        }
                    }
                    None => Err("Mattermost workspace token is not configured.".to_string()),
                }
            }
            other => Err(format!("Unsupported workspace type: {other}")),
        };

        let (sent, log_status, thread_id, status_message) = match send_res {
            Ok((tid, msg)) => (true, "Success", tid, msg),
            Err(err) => (false, "Error", None, clip_text(&err, MAX_STATUS_MSG_LEN)),
        };

        let _ = sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "workspaceType", "actionType", "channelId", "threadId",
                   "message", "status", "statusMessage",
                   "incidentId", "alertId", "alertEpisodeId", "incidentEpisodeId",
                   "monitorId", "scheduledMaintenanceId", "statusPageId",
                   "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, 'SendMessage', $4, $5,
                   $6, $7, $8,
                   $9, $10, $11, $12,
                   $13, $14, $15,
                   $16, $17, $18,
                   $19, $20, $21
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(workspace_type)
        .bind(clip_text(target_channel_or_user, 500))
        .bind(thread_id.as_deref())
        .bind(markdown_message)
        .bind(log_status)
        .bind(clip_text(&status_message, MAX_STATUS_MSG_LEN))
        .bind(about.incident_id)
        .bind(about.alert_id)
        .bind(about.alert_episode_id)
        .bind(about.incident_episode_id)
        .bind(about.monitor_id)
        .bind(about.scheduled_maintenance_id)
        .bind(about.status_page_id)
        .bind(about.status_page_announcement_id)
        .bind(about.user_id)
        .bind(about.team_id)
        .bind(about.on_call_duty_policy_id)
        .bind(about.on_call_duty_policy_escalation_rule_id)
        .bind(about.on_call_duty_policy_schedule_id)
        .execute(&self.pool)
        .await;

        if let Some(tid) = about.user_on_call_log_timeline_id {
            let tl_status = if sent { "Sent" } else { "Error" };
            let _ = record_timeline_send_result(&self.pool, tid, tl_status, &status_message).await;
        }

        ChannelDeliveryOutcome {
            sent,
            log_status: log_status.to_string(),
            status_message,
            provider_id: thread_id,
            cost_cents: 0,
        }
    }
}

/// Optional WhatsApp template payload for [`SendUserNotificationRequest`].
#[derive(Debug, Clone)]
pub struct UserWhatsAppPayload {
    /// Meta-approved template key (e.g. `"oneuptime_incident_reminder_owner_notification"`).
    pub template_key: String,
    /// Template body with `{{1}}` placeholders.
    pub body_template: String,
    /// Ordered variable keys matching `body_template`.
    pub var_order: Vec<String>,
    /// Substitution values.
    pub vars: HashMap<String, String>,
    /// Plaintext summary logged in `WhatsAppLog.messageText`.
    pub preview_text: String,
}

/// Request payload for [`UserNotificationService::send_user_notification`] (`#14048`).
#[derive(Debug, Clone)]
pub struct SendUserNotificationRequest {
    /// Project ID.
    pub project_id: Uuid,
    /// Recipient user ID.
    pub user_id: Uuid,
    /// Exact `UserNotificationSetting.eventType` string.
    pub event_type: String,
    /// Which channel groups to deliver on.
    pub channels: NotificationChannelsScope,
    /// Email envelope (subject, template, vars, optional body/language).
    pub email_envelope: EmailEnvelope,
    /// Plaintext SMS body.
    pub sms_message: String,
    /// Spoken message for voice call.
    pub call_message: String,
    /// Push notification title.
    pub push_title: String,
    /// Push notification body.
    pub push_body: String,
    /// Optional URL opened by push notification tap.
    pub push_url: Option<String>,
    /// Optional Meta-approved WhatsApp template payload.
    pub whatsapp: Option<UserWhatsAppPayload>,
    /// Optional custom Telegram HTML body (synthesized from subject + SMS when `None`).
    pub telegram_html: Option<String>,
    /// Optional workspace chat markdown body (synthesized from subject + SMS when `None`).
    pub workspace_markdown: Option<String>,
    /// Correlation IDs written to channel log tables.
    pub about: NotificationAbout,
}

/// Summary returned by [`UserNotificationService::send_user_notification`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendUserNotificationSummary {
    /// Whether the user had an active membership + matching `UserNotificationSetting` row.
    pub setting_found: bool,
    /// Total channel delivery attempts made.
    pub attempted: u64,
    /// Deliveries accepted by their provider.
    pub succeeded: u64,
    /// Deliveries rejected or errored.
    pub failed: u64,
}

/// Implements Node's `UserNotificationSettingService.sendUserNotification` (`#14048`).
#[derive(Debug, Clone)]
pub struct UserNotificationService {
    dispatcher: ChannelDispatcher,
}

impl UserNotificationService {
    /// Wraps a [`ChannelDispatcher`].
    pub fn new(dispatcher: ChannelDispatcher) -> Self {
        Self { dispatcher }
    }

    /// Builds directly from worker [`ExecutorDeps`].
    pub fn from_executor_deps(deps: &ExecutorDeps) -> Self {
        Self::new(ChannelDispatcher::from_executor_deps(deps))
    }

    /// Returns the underlying [`ChannelDispatcher`].
    pub fn dispatcher(&self) -> &ChannelDispatcher {
        &self.dispatcher
    }

    /// Ensures `user_id` has a `"UserNotificationSetting"` row for
    /// [`EVENT_INCIDENT_SLA_BREACHED`], inheriting channel preferences from
    /// [`EVENT_INCIDENT_CREATED_OWNER`] with `alertByEmail = TRUE`.
    pub async fn ensure_incident_sla_breached_setting(
        pool: &PgPool,
        project_id: Uuid,
        user_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        let exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "UserNotificationSetting"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .bind(user_id)
        .bind(EVENT_INCIDENT_SLA_BREACHED)
        .fetch_one(pool)
        .await?;
        if exists {
            return Ok(());
        }

        type InheritedChannelFlags = (bool, bool, bool, bool, bool, bool, bool, bool, bool, bool);
        let inherited: Option<InheritedChannelFlags> = sqlx::query_as(
            r#"SELECT "alertBySMS", "alertByCall", "alertByPush", "alertByWhatsApp",
                          "alertByTelegram", "alertByWebhook", "alertBySlack",
                          "alertByMicrosoftTeams", "alertByMattermost", "alertByCustomChannel"
                   FROM "UserNotificationSetting"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3
                     AND "deletedAt" IS NULL
                   LIMIT 1"#,
        )
        .bind(project_id)
        .bind(user_id)
        .bind(EVENT_INCIDENT_CREATED_OWNER)
        .fetch_optional(pool)
        .await?;

        let (sms, call, push, wa, tg, wh, slack, teams, mm, custom) = inherited.unwrap_or((
            false, false, false, false, false, false, false, false, false, false,
        ));

        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" (
                   "_id", "createdAt", "updatedAt", "version",
                   "projectId", "userId", "eventType",
                   "alertByEmail", "alertBySMS", "alertByCall", "alertByPush",
                   "alertByWhatsApp", "alertByTelegram", "alertByWebhook",
                   "alertBySlack", "alertByMicrosoftTeams", "alertByMattermost",
                   "alertByCustomChannel"
               ) VALUES (
                   $1, NOW(), NOW(), 1,
                   $2, $3, $4,
                   TRUE, $5, $6, $7,
                   $8, $9, $10,
                   $11, $12, $13,
                   $14
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .bind(EVENT_INCIDENT_SLA_BREACHED)
        .bind(sms)
        .bind(call)
        .bind(push)
        .bind(wa)
        .bind(tg)
        .bind(wh)
        .bind(slack)
        .bind(teams)
        .bind(mm)
        .bind(custom)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Ensures `user_id` has a `"UserNotificationSetting"` row for
    /// [`EVENT_POSTMORTEM_MENTION`] defaulting to email + push enabled,
    /// matching Node's `PostmortemMentionNotification.ensureDefaultSetting`.
    pub async fn ensure_postmortem_mention_setting(
        pool: &PgPool,
        project_id: Uuid,
        user_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" (
                   "_id", "createdAt", "updatedAt", "version",
                   "projectId", "userId", "eventType",
                   "alertByEmail", "alertBySMS", "alertByCall", "alertByPush",
                   "alertByWhatsApp", "alertByTelegram", "alertByWebhook",
                   "alertBySlack", "alertByMicrosoftTeams", "alertByMattermost",
                   "alertByCustomChannel"
               )
               SELECT $1, NOW(), NOW(), 1,
                      $2, $3, $4,
                      TRUE, FALSE, FALSE, TRUE,
                      FALSE, FALSE, FALSE,
                      FALSE, FALSE, FALSE,
                      FALSE
               WHERE NOT EXISTS (
                   SELECT 1 FROM "UserNotificationSetting"
                   WHERE "projectId" = $2 AND "userId" = $3 AND "eventType" = $4
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .bind(EVENT_POSTMORTEM_MENTION)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Dispatches a user notification across every channel enabled in the user's
    /// membership-gated `"UserNotificationSetting"` row for `req.event_type`.
    pub async fn send_user_notification(
        &self,
        req: &SendUserNotificationRequest,
    ) -> Result<SendUserNotificationSummary, sqlx::Error> {
        let pool = self.dispatcher.pool();
        let row = sqlx::query(
            r#"SELECT s."alertByEmail", s."alertBySMS", s."alertByCall", s."alertByPush",
                      s."alertByWhatsApp", s."alertByTelegram", s."alertByWebhook",
                      s."alertBySlack", s."alertByMicrosoftTeams", s."alertByMattermost",
                      s."alertByCustomChannel"
               FROM "UserNotificationSetting" s
               WHERE s."projectId" = $1
                 AND s."userId" = $2
                 AND s."eventType" = $3
                 AND s."deletedAt" IS NULL
                 AND EXISTS (
                     SELECT 1 FROM "TeamMember" tm
                     WHERE tm."projectId" = $1
                       AND tm."userId" = $2
                       AND tm."hasAcceptedInvitation" = TRUE
                       AND tm."deletedAt" IS NULL
                 )
               LIMIT 1"#,
        )
        .bind(req.project_id)
        .bind(req.user_id)
        .bind(&req.event_type)
        .fetch_optional(pool)
        .await?;

        let Some(setting) = row else {
            return Ok(SendUserNotificationSummary::default());
        };

        let mut summary = SendUserNotificationSummary {
            setting_found: true,
            ..SendUserNotificationSummary::default()
        };
        let mut about = req.about.clone();
        about.project_id = Some(req.project_id);
        about.user_id = Some(req.user_id);

        let allow_non_chat = req.channels != NotificationChannelsScope::ChatOnly;
        let allow_chat = req.channels != NotificationChannelsScope::AllButChat;

        let mut record_outcome = |out: &ChannelDeliveryOutcome| {
            summary.attempted = summary.attempted.saturating_add(1);
            if out.sent {
                summary.succeeded = summary.succeeded.saturating_add(1);
            } else {
                summary.failed = summary.failed.saturating_add(1);
            }
        };

        // 1. Email
        if allow_non_chat && setting.try_get::<bool, _>("alertByEmail").unwrap_or(false) {
            let emails: Vec<String> = sqlx::query_scalar(
                r#"SELECT "email" FROM "UserEmail"
                   WHERE "projectId" = $1 AND "userId" = $2
                     AND "isVerified" = TRUE AND "deletedAt" IS NULL
                   ORDER BY "createdAt" ASC"#,
            )
            .bind(req.project_id)
            .bind(req.user_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();

            let prefs_url = format!(
                "{}/dashboard/{}/user-settings/notification-settings",
                self.dispatcher.public_base_url(),
                req.project_id
            );
            for to_email in emails {
                let mut env = req.email_envelope.clone();
                env.vars
                    .entry("notificationPreferencesUrl".to_string())
                    .or_insert_with(|| Value::String(prefs_url.clone()));
                let out = self
                    .dispatcher
                    .send_email(&to_email, env, &about, None)
                    .await;
                record_outcome(&out);
            }
        }

        // 2. SMS
        if allow_non_chat && setting.try_get::<bool, _>("alertBySMS").unwrap_or(false) {
            let phones: Vec<String> = sqlx::query_scalar(
                r#"SELECT "phone" FROM "UserSMS"
                   WHERE "projectId" = $1 AND "userId" = $2
                     AND "isVerified" = TRUE AND "deletedAt" IS NULL
                   ORDER BY "createdAt" ASC"#,
            )
            .bind(req.project_id)
            .bind(req.user_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            for phone in phones {
                let out = self
                    .dispatcher
                    .send_sms(&phone, &req.sms_message, &about)
                    .await;
                record_outcome(&out);
            }
        }

        // 3. Call
        if allow_non_chat && setting.try_get::<bool, _>("alertByCall").unwrap_or(false) {
            let phones: Vec<String> = sqlx::query_scalar(
                r#"SELECT "phone" FROM "UserCall"
                   WHERE "projectId" = $1 AND "userId" = $2
                     AND "isVerified" = TRUE AND "deletedAt" IS NULL
                   ORDER BY "createdAt" ASC"#,
            )
            .bind(req.project_id)
            .bind(req.user_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            let steps = [TwimlStep::Say {
                message: req.call_message.clone(),
            }];
            for phone in phones {
                let out = self
                    .dispatcher
                    .make_call(&phone, &req.call_message, &steps, "en", None, &about)
                    .await;
                record_outcome(&out);
            }
        }

        // 4. Push (never Critical for UserNotificationSetting; DND bypass is exclusive to on-call paging)
        if allow_non_chat && setting.try_get::<bool, _>("alertByPush").unwrap_or(false) {
            let devices: Vec<(String, String, Option<String>)> = sqlx::query_as(
                r#"SELECT "deviceToken", "deviceType", "deviceName"
                   FROM "UserPush"
                   WHERE "projectId" = $1 AND "userId" = $2
                     AND "isVerified" = TRUE AND "deletedAt" IS NULL
                   ORDER BY "createdAt" ASC"#,
            )
            .bind(req.project_id)
            .bind(req.user_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            for (token, device_type, device_name) in devices {
                let platform = if device_type.eq_ignore_ascii_case("ios") {
                    ExpoPlatform::Ios
                } else {
                    ExpoPlatform::Android
                };
                let target = ExpoPushTarget {
                    to: token,
                    title: req.push_title.clone(),
                    body: req.push_body.clone(),
                    url: req.push_url.clone(),
                    level: PushDeliveryLevel::Standard,
                    sound_name: None,
                    volume: None,
                    platform,
                    category_id: None,
                    data: BTreeMap::new(),
                };
                let out = self
                    .dispatcher
                    .send_push(target, Some(&device_type), device_name.as_deref(), &about)
                    .await;
                record_outcome(&out);
            }
        }

        // 5. WhatsApp (only when a Meta-approved template payload is provided)
        if allow_non_chat
            && setting
                .try_get::<bool, _>("alertByWhatsApp")
                .unwrap_or(false)
        {
            if let Some(ref wa) = req.whatsapp {
                let phones: Vec<String> = sqlx::query_scalar(
                    r#"SELECT "phone" FROM "UserWhatsApp"
                       WHERE "projectId" = $1 AND "userId" = $2
                         AND "isVerified" = TRUE AND "deletedAt" IS NULL
                       ORDER BY "createdAt" ASC"#,
                )
                .bind(req.project_id)
                .bind(req.user_id)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                for phone in phones {
                    let out = self
                        .dispatcher
                        .send_whatsapp(
                            &phone,
                            &wa.template_key,
                            "en",
                            &wa.body_template,
                            &wa.var_order,
                            &wa.vars,
                            &wa.preview_text,
                            &about,
                        )
                        .await;
                    record_outcome(&out);
                }
            }
        }

        // 6. Telegram
        if allow_non_chat
            && setting
                .try_get::<bool, _>("alertByTelegram")
                .unwrap_or(false)
        {
            let chats: Vec<String> = sqlx::query_scalar(
                r#"SELECT "telegramChatId" FROM "UserTelegram"
                   WHERE "projectId" = $1 AND "userId" = $2
                     AND "isVerified" = TRUE AND "deletedAt" IS NULL
                     AND "telegramChatId" IS NOT NULL"#,
            )
            .bind(req.project_id)
            .bind(req.user_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            let html = req.telegram_html.clone().unwrap_or_else(|| {
                let subj = if req.email_envelope.subject.trim().is_empty() {
                    "OneUptime notification"
                } else {
                    req.email_envelope.subject.trim()
                };
                format!(
                    "🔔 <b>{}</b>\n\n{}",
                    escape_html_basic(subj),
                    escape_html_basic(&req.sms_message)
                )
            });
            for chat_id in chats {
                let out = self
                    .dispatcher
                    .send_telegram(&chat_id, &html, Some("HTML"), &about)
                    .await;
                record_outcome(&out);
            }
        }

        // 7. Workspace Chat (Slack, Microsoft Teams, Mattermost)
        if allow_chat {
            let md = req.workspace_markdown.clone().unwrap_or_else(|| {
                let subj = if req.email_envelope.subject.trim().is_empty() {
                    "OneUptime notification"
                } else {
                    req.email_envelope.subject.trim()
                };
                format!("🔔 **{subj}**\n\n{}", req.sms_message)
            });
            if setting.try_get::<bool, _>("alertBySlack").unwrap_or(false) {
                let ids: Vec<String> = sqlx::query_scalar(
                    r#"SELECT "slackUserId" FROM "UserSlack"
                       WHERE "projectId" = $1 AND "userId" = $2
                         AND "isVerified" = TRUE AND "deletedAt" IS NULL
                         AND "slackUserId" IS NOT NULL"#,
                )
                .bind(req.project_id)
                .bind(req.user_id)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                for slack_uid in ids {
                    let out = self
                        .dispatcher
                        .send_workspace_dm("Slack", &slack_uid, &req.push_title, &md, &about)
                        .await;
                    record_outcome(&out);
                }
            }
            if setting
                .try_get::<bool, _>("alertByMicrosoftTeams")
                .unwrap_or(false)
            {
                let ids: Vec<String> = sqlx::query_scalar(
                    r#"SELECT "microsoftTeamsUserId" FROM "UserMicrosoftTeams"
                       WHERE "projectId" = $1 AND "userId" = $2
                         AND "isVerified" = TRUE AND "deletedAt" IS NULL
                         AND "microsoftTeamsUserId" IS NOT NULL"#,
                )
                .bind(req.project_id)
                .bind(req.user_id)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                for teams_uid in ids {
                    let out = self
                        .dispatcher
                        .send_workspace_dm(
                            "MicrosoftTeams",
                            &teams_uid,
                            &req.push_title,
                            &md,
                            &about,
                        )
                        .await;
                    record_outcome(&out);
                }
            }
            if setting
                .try_get::<bool, _>("alertByMattermost")
                .unwrap_or(false)
            {
                let ids: Vec<String> = sqlx::query_scalar(
                    r#"SELECT "mattermostUserId" FROM "UserMattermost"
                       WHERE "projectId" = $1 AND "userId" = $2
                         AND "isVerified" = TRUE AND "deletedAt" IS NULL
                         AND "mattermostUserId" IS NOT NULL"#,
                )
                .bind(req.project_id)
                .bind(req.user_id)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                for mm_uid in ids {
                    let out = self
                        .dispatcher
                        .send_workspace_dm("Mattermost", &mm_uid, &req.push_title, &md, &about)
                        .await;
                    record_outcome(&out);
                }
            }
        }

        // 8. User Webhooks (no isVerified column — always eligible)
        if allow_non_chat
            && setting
                .try_get::<bool, _>("alertByWebhook")
                .unwrap_or(false)
        {
            let webhooks: Vec<(String, Option<String>)> = sqlx::query_as(
                r#"SELECT "webhookUrl", "secret" FROM "UserWebhook"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(req.project_id)
            .bind(req.user_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            let payload = json!({
                "eventType": req.event_type,
                "timestamp": Utc::now().to_rfc3339(),
                "projectId": req.project_id.to_string(),
                "userId": req.user_id.to_string(),
                "subject": req.email_envelope.subject,
                "message": req.sms_message,
                "incidentId": about.incident_id.map(|id| id.to_string()),
                "alertId": about.alert_id.map(|id| id.to_string()),
            });
            for (url, raw_secret) in webhooks {
                let secret = self.dispatcher.decrypt_secret(raw_secret);
                let out = self
                    .dispatcher
                    .send_webhook(
                        &url,
                        secret.as_deref(),
                        Some(&req.event_type),
                        &payload,
                        &about,
                    )
                    .await;
                record_outcome(&out);
            }
        }

        // 9. Custom Notification Channels (server-scoped — CustomNotificationChannel has no projectId)
        if allow_non_chat
            && setting
                .try_get::<bool, _>("alertByCustomChannel")
                .unwrap_or(false)
        {
            let channels: Vec<(Option<String>, String)> = match sqlx::query_as(
                r#"SELECT "webhookUrl", "secret" FROM "CustomNotificationChannel"
                   WHERE "isEnabled" = TRUE
                     AND "deletedAt" IS NULL
                     AND "webhookUrl" IS NOT NULL
                   ORDER BY "name" ASC"#,
            )
            .fetch_all(pool)
            .await
            {
                Ok(rows) => rows,
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        user_id = %req.user_id,
                        project_id = %req.project_id,
                        "Failed to load enabled CustomNotificationChannel rows"
                    );
                    Vec::new()
                }
            };
            let payload = json!({
                "eventType": "notification",
                "timestamp": Utc::now().to_rfc3339(),
                "projectId": req.project_id.to_string(),
                "userId": req.user_id.to_string(),
                "title": req.push_title,
                "message": req.push_body,
                "incidentId": about.incident_id.map(|id| id.to_string()),
                "alertId": about.alert_id.map(|id| id.to_string()),
            });
            for (url_opt, raw_secret) in channels {
                if let Some(url) = url_opt.filter(|u| !u.trim().is_empty()) {
                    let secret = self.dispatcher.decrypt_secret(Some(raw_secret));
                    let out = self
                        .dispatcher
                        .send_webhook(
                            &url,
                            secret.as_deref(),
                            Some("notification"),
                            &payload,
                            &about,
                        )
                        .await;
                    record_outcome(&out);
                }
            }
        }

        Ok(summary)
    }
}

/// Resolves DNS IPs for a webhook URL ahead of SSRF validation.
pub async fn resolve_url_ips(raw_url: &str) -> Result<Vec<IpAddr>, String> {
    let parsed = Url::parse(raw_url).map_err(|e| format!("invalid webhook URL: {e}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "webhook URL is missing a host".to_string())?;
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
        .map_err(|e| format!("failed to resolve webhook host '{bare}': {e}"))?;
    let mut ips = Vec::new();
    for addr in addrs {
        if !ips.contains(&addr.ip()) {
            ips.push(addr.ip());
        }
    }
    if ips.is_empty() {
        return Err(format!("webhook host '{bare}' resolved to no IP addresses"));
    }
    Ok(ips)
}

fn escape_html_basic(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::{Json, Router};
    use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
    use ou_notifications::email_service::{EmailSendError, MailTransports};
    use ou_notifications::email_settings::{
        EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
        ServerEmailSettings,
    };
    use ou_notifications::email_store::PgEmailStore;
    use ou_notifications::email_templates::EmailRenderSettings;
    use parking_lot::Mutex;
    use tokio::net::TcpListener;

    #[derive(Debug, Default)]
    struct MockMailTransport {
        sent: Arc<Mutex<Vec<(String, String)>>>,
    }

    #[async_trait::async_trait]
    impl MailTransport for MockMailTransport {
        fn provider_name(&self) -> &'static str {
            "MockMail"
        }

        async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
            self.sent
                .lock()
                .push((message.to.clone(), message.subject.clone()));
            Ok(Some("mock-msg-id".to_string()))
        }
    }

    #[derive(Debug)]
    struct MockMailTransports {
        sent: Arc<Mutex<Vec<(String, String)>>>,
    }

    #[async_trait::async_trait]
    impl MailTransports for MockMailTransports {
        async fn transport(
            &self,
            _server: &EmailServer,
            _timeout: Option<Duration>,
        ) -> Result<Box<dyn MailTransport>, EmailSendError> {
            Ok(Box::new(MockMailTransport {
                sent: Arc::clone(&self.sent),
            }))
        }

        fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
            Box::new(MockMailTransport {
                sent: Arc::clone(&self.sent),
            })
        }
    }

    #[test]
    fn sms_segment_counting_matches_gsm7_and_ucs2() {
        assert_eq!(sms_segment_count(""), 1);
        assert_eq!(sms_segment_count(&"a".repeat(160)), 1);
        assert_eq!(sms_segment_count(&"a".repeat(161)), 2);
        assert_eq!(sms_segment_count(&"a".repeat(306)), 2);
        assert_eq!(sms_segment_count(&"a".repeat(307)), 3);
        // Emoji triggers UCS-2 (70/67)
        assert_eq!(sms_segment_count(&format!("🔔{}", "a".repeat(68))), 1);
        assert_eq!(sms_segment_count(&format!("🔔{}", "a".repeat(69))), 2);
    }

    #[tokio::test]
    async fn live_send_user_notification_writes_channel_logs_enforces_membership_and_bills(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let team_id = Uuid::new_v4();

        // Seed minimal GlobalConfig + Project + User + TeamMember + verified methods + settings.
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version", "telegramBotToken", "telegramBotUsername")
               VALUES ($1, NOW(), NOW(), 1, 'tg-token-test', 'oneuptime_bot')
               ON CONFLICT ("_id") DO UPDATE
               SET "telegramBotToken" = EXCLUDED."telegramBotToken",
                   "telegramBotUsername" = EXCLUDED."telegramBotUsername""#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "User" ("_id", "createdAt", "updatedAt", "version", "email", "name", "slug")
               VALUES ($1, NOW(), NOW(), 1, 'alice@example.com', 'Alice', $2)"#,
        )
        .bind(user_id)
        .bind(format!("alice-{}", user_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Project" (
                   "_id", "createdAt", "updatedAt", "version", "name", "slug",
                   "enableSmsNotifications", "enableCallNotifications",
                   "enableWhatsAppNotifications", "enableTelegramNotifications",
                   "smsOrCallCurrentBalanceInUSDCents"
               ) VALUES ($1, NOW(), NOW(), 1, 'Acme', $2, TRUE, TRUE, TRUE, TRUE, 50)"#,
        )
        .bind(project_id)
        .bind(format!("acme-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug")
               VALUES ($1, NOW(), NOW(), 1, $2, 'Oncall', $3)"#,
        )
        .bind(team_id)
        .bind(project_id)
        .bind(format!("oncall-{}", team_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "createdAt", "updatedAt", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(user_id)
        .execute(&pool)
        .await?;

        // Mock HTTP server for Twilio SMS, Expo Push, Telegram, Webhook.
        let app = Router::new()
            .route(
                "/2010-04-01/Accounts/{sid}/Messages.json",
                post(|| async { (StatusCode::CREATED, Json(json!({"sid": "SM_TEST_123"}))) }),
            )
            .route(
                "/push/send",
                post(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({"data": [{"status": "ok", "id": "expo-ticket-1"}]})),
                    )
                }),
            )
            .route(
                "/bottg-token-test/sendMessage",
                post(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({"ok": true, "result": {"message_id": 777}})),
                    )
                }),
            )
            .route(
                "/webhook",
                post(|| async { (StatusCode::OK, Json(json!({"received": true}))) }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        sqlx::query(
            r#"INSERT INTO "UserEmail" ("_id", "createdAt", "updatedAt", "version", "projectId", "userId", "email", "verificationCode", "isVerified")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, 'alice@example.com', '123456', TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserSMS" ("_id", "createdAt", "updatedAt", "version", "projectId", "userId", "phone", "verificationCode", "isVerified")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, '+15551234567', '123456', TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserPush" ("_id", "createdAt", "updatedAt", "version", "projectId", "userId", "deviceToken", "deviceType", "deviceName", "isVerified")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, 'ExponentPushToken[abc]', 'ios', 'Alice iPhone', TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserTelegram" ("_id", "createdAt", "updatedAt", "version", "projectId", "userId", "telegramChatId", "verificationCode", "isVerified")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, '987654321', '123456', TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserWebhook" ("_id", "createdAt", "updatedAt", "version", "projectId", "userId", "name", "webhookUrl")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, 'MyHook', $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .bind(format!("http://{addr}/webhook"))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "userId", "eventType",
                   "alertByEmail", "alertBySMS", "alertByPush", "alertByTelegram", "alertByWebhook"
               ) VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, TRUE, TRUE, TRUE, TRUE, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .bind(EVENT_INCIDENT_SLA_BREACHED)
        .execute(&pool)
        .await?;

        let sent_emails = Arc::new(Mutex::new(Vec::new()));
        let pg_service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let mail_service = Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(pg_service)),
            Arc::new(MockMailTransports {
                sent: Arc::clone(&sent_emails),
            }),
            ServerEmailEnvironmentReading {
                is_set: true,
                server_type: Some(EmailServerType::Sendgrid),
                settings: Some(ServerEmailSettings {
                    email_server_type: Some("Sendgrid".to_string()),
                    sendgrid_api_key: Some("SG.test".to_string()),
                    sendgrid_from_email: Some("alerts@example.com".to_string()),
                    sendgrid_from_name: Some("OneUptime".to_string()),
                    ..ServerEmailSettings::default()
                }),
                problems: Vec::new(),
                ignored: Vec::new(),
            },
            EmailRenderSettings::default(),
            "http://localhost/admin".to_string(),
        ));

        let mut env = EnvSource::new();
        env.set("GLOBAL_TWILIO_ACCOUNT_SID", "AC_TEST");
        env.set("GLOBAL_TWILIO_AUTH_TOKEN", "auth_test");
        env.set("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550001111");
        env.set("SMS_DEFAULT_COST_IN_CENTS", "10");
        env.set("TELEGRAM_TEXT_DEFAULT_COST_IN_CENTS", "5");

        let dispatcher = ChannelDispatcher::new(
            pool.clone(),
            Some(mail_service),
            &env,
            true,
            "http://localhost",
        )
        .with_twilio_base_url(format!("http://{addr}"))
        .with_expo_push_client(ExpoPushClient::new(
            format!("http://{addr}/push/send"),
            format!("http://{addr}/push/receipts"),
            None,
        ))
        .with_telegram_client(TelegramClient::new(format!("http://{addr}")))
        .with_ssrf_policy(SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![ou_http_kit::ssrf::AllowlistEntry::ExactHost(
                "127.0.0.1".to_string(),
            )],
            ..SsrfPolicy::default()
        });

        let svc = UserNotificationService::new(dispatcher);
        let req = SendUserNotificationRequest {
            project_id,
            user_id,
            event_type: EVENT_INCIDENT_SLA_BREACHED.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: "SLA breached: Incident #1".to_string(),
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_string()),
                vars: serde_json::Map::from_iter([
                    (
                        "subject".to_string(),
                        Value::String("SLA breached: Incident #1".to_string()),
                    ),
                    (
                        "message".to_string(),
                        Value::String("Response deadline missed.".to_string()),
                    ),
                ]),
                body: None,
                language: None,
            },
            sms_message: "Incident #1 missed SLA response deadline.".to_string(),
            call_message: "Incident #1 missed SLA response deadline.".to_string(),
            push_title: "SLA breached: Incident #1".to_string(),
            push_body: "Response deadline missed.".to_string(),
            push_url: None,
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(project_id),
                user_id: Some(user_id),
                ..NotificationAbout::default()
            },
        };

        let result = svc.send_user_notification(&req).await?;
        assert!(result.setting_found);
        assert_eq!(result.attempted, 5);
        assert_eq!(result.succeeded, 5);
        assert_eq!(result.failed, 0);

        // Verify all 5 channel log tables received rows!
        let email_cnt: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "EmailLog" WHERE "projectId" = $1"#)
                .bind(project_id)
                .fetch_one(&pool)
                .await?;
        let sms_cnt: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SmsLog" WHERE "projectId" = $1 AND "status" = 'Sent' AND "smsCostInUSDCents" = 10"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
        let push_cnt: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "PushNotificationLog" WHERE "projectId" = $1 AND "status" = 'Success'"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
        let tg_cnt: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "TelegramLog" WHERE "projectId" = $1 AND "status" = 'Sent' AND "telegramCostInUSDCents" = 5"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
        let wh_cnt: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "WebhookLog" WHERE "projectId" = $1 AND "status" = 'Success' AND "responseStatusCode" = 200"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
        assert_eq!(email_cnt, 1);
        assert_eq!(sms_cnt, 1);
        assert_eq!(push_cnt, 1);
        assert_eq!(tg_cnt, 1);
        assert_eq!(wh_cnt, 1);

        // Balance deducted: 50 - 10 (SMS) - 5 (Telegram) = 35 cents!
        let remaining: i32 = sqlx::query_scalar(
            r#"SELECT "smsOrCallCurrentBalanceInUSDCents" FROM "Project" WHERE "_id" = $1"#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(remaining, 35);

        server.abort();
        Ok(())
    }
}
