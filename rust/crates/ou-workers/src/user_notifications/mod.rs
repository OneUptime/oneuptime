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
use async_trait::async_trait;
use chrono::Utc;
use ou_cache::CacheBackend;
use ou_config::{js, EnvSource};
use ou_crypto::{decrypt_with_rotation, encrypt as encrypt_secret_value, read_stored_value};
use ou_db_pg::enterprise_features::{
    custom_channels_are_active, CommunityEditionFeatures, EnterpriseFeatures,
};
use ou_db_pg::milestones::{
    is_notification_delivered_status, ActivationMilestone, ProjectMilestones,
    ProjectMilestonesRelay,
};
use ou_db_pg::AccessChangeRelay;
use ou_delivery_ledger::{
    CustomChannelIdentity, DeliveryConfig, DeliveryDispatch, DeliveryOutcome, DeliveryProvider,
};
use ou_http_kit::ssrf::{pinned_client, SsrfPolicy};
use ou_notifications::blocked_projects::BlockedProjectCache;
use ou_notifications::custom_channel::{
    record_custom_channel_health, send_custom_channel, ssrf_policy_from_webhook_env,
    CustomChannelConfig, MqttChannelConfig, CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE,
    DEFAULT_MQTT_CLIENT_ID_PREFIX, DEFAULT_MQTT_QOS, DEFAULT_MQTT_TOPIC_TEMPLATE,
};
use ou_notifications::email::EmailFileAttachment;
use ou_notifications::email_log::{clip_text, EmailAbout};
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_store::{PgEmailStore, STUCK_NOTIFICATION_STATUS_MESSAGE};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::{
    is_retryable_webhook_status, ExpoPushClient, SignedWebhookDelivery, TelegramClient,
    WhatsAppClient,
};
use ou_notifications::notification_records::NotificationRecords;
// A project's paid messaging - its channel switches, its balance and what each message costs -
// which the Notification service's internal send routes and the workflows check too.
pub use ou_notifications::project_messaging::{
    check_project_channel_gate_with_notice, deduct_project_messaging_balance,
    register_auto_recharge_handler, AutoRechargeHandler, ChannelGateOutcome, MessagingCostConfig,
    PaidMessagingChannel,
};
use ou_notifications::push_support::{
    build_expo_push_client, load_or_create_vapid_keys_with_pool, DEFAULT_VAPID_SUBJECT,
};
use ou_notifications::router::stores::ProjectCallSmsConfigRecord;
use ou_notifications::slack::SlackClient;
use ou_notifications::smtp_egress::{HostResolver, SystemResolver};
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
pub use ou_notifications::telephony_config::count_sms_segments as sms_segment_count;
use ou_notifications::telephony_config::{
    load_server_telephony_config_with_pool, ServerTelephonyConfig,
};
use ou_notifications::voice_sms::{
    telephony_failure_reason, AlternativeTelephonyDispatcher, GatewayActionLinks, TelephonyError,
};
use ou_runtime::job_places::WaitsOutside;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use url::Url;
use uuid::Uuid;

mod blocked_project;
mod push_and_messaging;
mod service;
mod sms_and_call;
#[cfg(test)]
mod tests;
mod workspace_dm;

pub use ou_delivery_ledger::DeliveryChannel;
pub use push_and_messaging::PushPresentation;
pub use service::{
    ExceptionAssignmentNotice, SendUserNotificationRequest, SendUserNotificationSummary,
    UserNotificationDeliveryOptions, UserNotificationService, UserWhatsAppPayload,
    WorkspaceDirectMessageBlocks,
};

/// GlobalConfig singleton row ID (`ObjectID.getZeroObjectID()`).
const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// Maximum `statusMessage` length on channel log and timeline tables (`varchar(500)`).
const MAX_STATUS_MSG_LEN: usize = 500;
/// The most of a webhook's body its log keeps (`MAX_LOGGED_BODY_LENGTH`).
const MAX_LOGGED_WEBHOOK_BODY_LENGTH: usize = 2_000;

/// `text` as a webhook's log keeps it (`WebhookService`'s `truncate`): whole when it has at most
/// `max` characters (UTF-16 code units, as Node counts them), else its first `max` and a mark
/// that the rest was left out.
pub fn truncated_for_webhook_log(text: &str, max: usize) -> String {
    if js::utf16_len(text) <= max {
        return text.to_string();
    }
    format!("{}…[truncated]", js::substring(text, max))
}

/// What a webhook's log says of the endpoint's answer, in Node's words
/// (`WebhookService.postWebhook`): delivered, the status it kept answering after every attempt
/// (a status worth sending again for), or the status it answered. `None` when it gave no answer:
/// the log says why instead.
pub fn webhook_answer_message(delivery: &SignedWebhookDelivery) -> Option<String> {
    let code = delivery.status_code?;
    Some(if delivery.delivered {
        format!("Webhook delivered successfully (HTTP {code}).")
    } else if is_retryable_webhook_status(code) {
        format!(
            "Webhook endpoint returned status {code} after {} attempts.",
            delivery.attempts.max(1)
        )
    } else {
        format!("Webhook endpoint returned status {code}.")
    })
}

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

// Canonical NotificationSettingEventType constants (100% parity with Node NotificationSettingEventType.ts)
pub const EVENT_INCIDENT_NOTE_POSTED: &str =
    "Send incident note posted notification when I am the owner of the incident";
pub const EVENT_INCIDENT_STATE_CHANGED: &str =
    "Send incident state changed notification when I am the owner of the incident";
pub const EVENT_INCIDENT_OWNER_ADDED: &str =
    "Send notification when I am added as a owner to the incident";
pub const EVENT_INCIDENT_MEMBER_ADDED: &str =
    "Send notification when I am assigned to an incident as a member";

pub const EVENT_ALERT_NOTE_POSTED: &str =
    "Send alert note posted notification when I am the owner of the alert";
pub const EVENT_ALERT_STATE_CHANGED: &str =
    "Send alert state changed notification when I am the owner of the alert";
pub const EVENT_ALERT_OWNER_ADDED: &str =
    "Send notification when I am added as a owner to the alert";

pub const EVENT_ALERT_EPISODE_CREATED: &str =
    "Send alert episode created notification when I am the owner of the alert episode";
pub const EVENT_ALERT_EPISODE_NOTE_POSTED: &str =
    "Send alert episode note posted notification when I am the owner of the alert episode";
pub const EVENT_ALERT_EPISODE_STATE_CHANGED: &str =
    "Send alert episode state changed notification when I am the owner of the alert episode";
pub const EVENT_ALERT_EPISODE_OWNER_ADDED: &str =
    "Send notification when I am added as a owner to the alert episode";
pub const EVENT_ALERT_ADDED_TO_EPISODE: &str =
    "Send notification when a new alert is added to an alert episode I own";

pub const EVENT_INCIDENT_EPISODE_CREATED: &str =
    "Send incident episode created notification when I am the owner of the incident episode";
pub const EVENT_INCIDENT_EPISODE_NOTE_POSTED: &str =
    "Send incident episode note posted notification when I am the owner of the incident episode";
pub const EVENT_INCIDENT_EPISODE_STATE_CHANGED: &str =
    "Send incident episode state changed notification when I am the owner of the incident episode";
pub const EVENT_INCIDENT_EPISODE_OWNER_ADDED: &str =
    "Send notification when I am added as a owner to the incident episode";
pub const EVENT_INCIDENT_ADDED_TO_EPISODE: &str =
    "Send notification when a new incident is added to an incident episode I own";

pub const EVENT_MONITOR_OWNER_ADDED: &str =
    "Send notification when I am added as a owner to the monitor";
pub const EVENT_MONITOR_CREATED: &str =
    "Send monitor created notification when I am the owner of the monitor";
pub const EVENT_MONITOR_STATUS_CHANGED: &str =
    "Send monitor status changed notification when I am the owner of the monitor";
pub const EVENT_MONITOR_GROUP_OWNER_ADDED: &str =
    "Send notification when I am added as an owner of a monitor group";

pub const EVENT_SCHEDULED_MAINTENANCE_CREATED: &str =
    "Send event created notification when I am the owner of the event";
pub const EVENT_SCHEDULED_MAINTENANCE_NOTE_POSTED: &str =
    "Send event note posted notification when I am the owner of the event";
pub const EVENT_SCHEDULED_MAINTENANCE_OWNER_ADDED: &str =
    "Send notification when I am added as a owner to the event";
pub const EVENT_SCHEDULED_MAINTENANCE_STATE_CHANGED: &str =
    "Send event state changed notification when I am the owner of the event";

pub const EVENT_STATUS_PAGE_CREATED: &str =
    "Send status page created notification when I am the owner of the status page";
pub const EVENT_STATUS_PAGE_ANNOUNCEMENT_CREATED: &str =
    "Send status page announcement created notification when I am the owner of the status page";
pub const EVENT_STATUS_PAGE_OWNER_ADDED: &str =
    "Send notification when I am added as a owner to the status page";

pub const EVENT_PROBE_OWNER_ADDED: &str =
    "Send notification when I am added as a owner to the probe";
pub const EVENT_AI_AGENT_OWNER_ADDED: &str =
    "Send notification when I am added as a owner to the AI agent";
pub const EVENT_SLO_OWNER_ADDED: &str = "Send notification when I am added as a owner to the SLO";
/// Exact `UserNotificationSetting.eventType` string for SLO status change owner notifications
/// (`NotificationSettingEventType.SEND_SLO_OWNER_STATUS_CHANGE_NOTIFICATION`).
pub const EVENT_SLO_OWNER_STATUS_CHANGE: &str =
    "Send SLO status change notification when I am the owner of the SLO";
pub const EVENT_DATA_ASSET_OWNER_ADDED: &str =
    "Send notification when I am added as an owner of a table";
pub const EVENT_DATA_PIPELINE_OWNER_ADDED: &str =
    "Send notification when I am added as an owner of a pipeline";
pub const EVENT_DATA_STORE_OWNER_ADDED: &str =
    "Send notification when I am added as an owner of a data store";
pub const EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED: &str =
    "Send notification when I am added as an owner of a service or infrastructure";
pub const EVENT_DASHBOARD_OWNER_ADDED: &str =
    "Send notification when I am added as an owner of a dashboard";
pub const EVENT_WORKFLOW_OWNER_ADDED: &str =
    "Send notification when I am added as an owner of a workflow";
pub const EVENT_RUNBOOK_OWNER_ADDED: &str =
    "Send notification when I am added as an owner of a runbook";
pub const EVENT_RUNNER_OWNER_ADDED: &str =
    "Send notification when I am added as an owner of a runner";
pub const EVENT_ON_CALL_POLICY_OWNER_ADDED: &str =
    "Send notification when I am added as an owner of an on-call policy";
pub const EVENT_ON_CALL_SCHEDULE_OWNER_ADDED: &str =
    "Send notification when I am added as an owner of an on-call schedule";
pub const EVENT_INCOMING_CALL_POLICY_OWNER_ADDED: &str =
    "Send notification when I am added as an owner of an incoming call policy";
pub const EVENT_EXCEPTION_ASSIGNED: &str =
    "Send notification when an exception is assigned to me or to a team I am on";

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
    /// The security case a notice is about, which the person's webhook is told
    /// (`securityCaseId`).
    pub security_case_id: Option<Uuid>,
    /// A text to a status page's subscriber: it goes out through the page's own Call & SMS
    /// config (`project_call_sms_config_id`) or, without one, through the server's, never
    /// through the project's default config. Node's `SmsService` was handed the page's config
    /// or none (`ProjectCallSMSConfig.isProjectDefault`: "This does not affect status pages").
    pub is_to_status_page_subscriber: bool,
    /// Custom notification channel identity (`notification.custom_channel.id` and `.name`) for
    /// custom-channel pages and notifications.
    pub custom_channel: Option<CustomChannelIdentity>,
    /// The message holds a secret, as the code that proves whose a number is: an SMS, a call, a
    /// WhatsApp or Telegram message is then logged without its text, and a gateway told not to
    /// log it either (Node's `isSensitive`).
    pub is_sensitive: bool,
    /// The pages that acknowledge, escalate and resolve what a page is about, for a gateway that
    /// sends them on.
    pub page_links: Option<GatewayActionLinks>,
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
    Ok(
        record_timeline_send_result_from(pool, timeline_id, new_status, status_message)
            .await?
            .is_some(),
    )
}

/// [`record_timeline_send_result`], saying the status it moved the notification from when it
/// wrote it (`Sending`, or `Error` of the stuck check's verdict), and none when it did not.
///
/// Nothing is counted here: each sender counts what it sends for OneUptime Health > Delivery
/// as it sends it (`ou_delivery_ledger`), as the Node release's senders did.
pub async fn record_timeline_send_result_from(
    pool: &PgPool,
    timeline_id: Uuid,
    new_status: &str,
    status_message: &str,
) -> Result<Option<String>, sqlx::Error> {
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
            return Ok(None);
        };
        let can_update = current_status == "Sending"
            || (current_status == "Error"
                && current_msg.as_deref() == Some(STUCK_NOTIFICATION_STATUS_MESSAGE));
        if !can_update {
            return Ok(None);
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
            return Ok(Some(current_status));
        }
    }
    Ok(None)
}

/// Told of each notification of an on-call page (`UserOnCallLogTimeline`) whose send result a
/// [`ChannelDispatcher`] wrote: what Node's `UserOnCallLogTimelineService` hooks did on that
/// write - the record's feed, the step's channel list, the run's chat message - lives with the
/// paging engine, which this crate does not reach.
#[async_trait]
pub trait SendResultObserver: Send + Sync + fmt::Debug {
    /// The notification `timeline_id` was given `status`, having `status_before`.
    async fn send_result_written(&self, timeline_id: Uuid, status: &str, status_before: &str);
}

/// The words of a call's or an SMS's failure, `delivery` told why it failed as OneUptime
/// Health > Delivery counts it (Twilio's code, or the HTTP status a provider answered).
fn failed_with(delivery: &mut DeliveryDispatch, error: &TelephonyError) -> String {
    delivery.set_failure_reason(telephony_failure_reason(error));
    error.to_string()
}

/// The channel a direct message to a person in `workspace_type` is counted on, or `None` for
/// a workspace the counts name no channel for.
fn workspace_delivery_channel(workspace_type: &str) -> Option<DeliveryChannel> {
    match workspace_type {
        "Slack" => Some(DeliveryChannel::Slack),
        "MicrosoftTeams" => Some(DeliveryChannel::MicrosoftTeams),
        "Mattermost" => Some(DeliveryChannel::Mattermost),
        _ => None,
    }
}

/// The workspace's own service a direct message goes out through, as `notification.send.count`
/// names it (`getDeliveryProviderOfWorkspace`).
fn workspace_delivery_provider(workspace_type: &str) -> DeliveryProvider {
    match workspace_type {
        "Slack" => DeliveryProvider::Slack,
        "MicrosoftTeams" => DeliveryProvider::MicrosoftTeams,
        "Mattermost" => DeliveryProvider::Mattermost,
        _ => DeliveryProvider::None,
    }
}

/// The records in `pool`, read and written without hooks.
fn records_service_of(pool: &PgPool) -> Arc<ou_db_pg::PgService> {
    Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ))
}

/// What the SMPP sessions a dispatcher binds do with their SMSCs' delivery receipts: write
/// them to the SMS logs in `pool`, as every other provider report is written.
fn smpp_receipts_of(
    pool: &PgPool,
    service: Arc<ou_db_pg::PgService>,
) -> Arc<dyn ou_notifications::smpp_session::SmppReceipts> {
    Arc::new(
        ou_notifications::router::alt_callbacks::StoreSmppReceipts::new(Arc::new(
            ou_notifications::router::stores::PgNotificationDataStore::new(pool.clone(), service),
        )),
    )
}

/// Logged and billed multi-channel notification dispatcher over PostgreSQL and
/// `ou-notifications` transports.
#[derive(Clone)]
pub struct ChannelDispatcher {
    pool: PgPool,
    mail_service: Option<Arc<MailService>>,
    cache: Option<Arc<dyn CacheBackend>>,
    env: Arc<EnvSource>,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    billing_enabled: bool,
    costs: MessagingCostConfig,
    global_twilio: Option<(String, String, String, String)>,
    alternative_dispatcher: AlternativeTelephonyDispatcher,
    expo_push_client: ExpoPushClient,
    vapid_public_key: Option<String>,
    vapid_private_key: Option<String>,
    vapid_subject: String,
    enforce_web_push_allowlist: bool,
    telegram_client: TelegramClient,
    whatsapp_client: WhatsAppClient,
    slack_client: SlackClient,
    teams_client: MicrosoftTeamsClient,
    twilio_base_url: Option<String>,
    webhook_ssrf_policy: SsrfPolicy,
    /// Where the host names of the servers a message goes to are looked up (the system's
    /// resolver), so the address checked is the address the message is sent to.
    host_resolver: Arc<dyn HostResolver>,
    public_base_url: String,
    send_results: Option<Arc<dyn SendResultObserver>>,
    enterprise_features: Arc<dyn EnterpriseFeatures>,
    milestones: ProjectMilestonesRelay,
    /// Where it reads whether a project is blocked, and the answers this server keeps.
    records: Arc<dyn NotificationRecords>,
    blocked_projects: Arc<BlockedProjectCache>,
}

impl fmt::Debug for ChannelDispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelDispatcher")
            .field("has_mail_service", &self.mail_service.is_some())
            .field("has_cache", &self.cache.is_some())
            .field("billing_enabled", &self.billing_enabled)
            .field("costs", &self.costs)
            .field("has_global_twilio", &self.global_twilio.is_some())
            .field("push_via_relay", &self.expo_push_client.is_relay())
            .field("enterprise_features", &self.enterprise_features)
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
        .with_cache(Arc::clone(&deps.cache))
        .with_enterprise_features(Arc::clone(&deps.enterprise_features))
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
        let encryption_secret = env.encryption_secret_or_default();
        let previous_encryption_secret = env.previous_encryption_secret();
        let costs = MessagingCostConfig::from_settings(|key| env.get_non_empty(key));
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
        let relay_url_env = env.get_non_empty("PUSH_NOTIFICATION_RELAY_URL");
        let expo_push_client =
            build_expo_push_client(expo_token.as_deref(), relay_url_env.as_deref());
        let vapid_public_key = env.get_non_empty("VAPID_PUBLIC_KEY");
        let vapid_private_key = env.get_non_empty("VAPID_PRIVATE_KEY");
        let vapid_subject = env
            .get_non_empty("VAPID_SUBJECT")
            .unwrap_or_else(|| DEFAULT_VAPID_SUBJECT.to_owned());
        let webhook_ssrf_policy = ssrf_policy_from_webhook_env(
            env.get_non_empty("ALLOW_PRIVATE_NETWORK_WEBHOOKS")
                .as_deref(),
            env.get_non_empty("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST")
                .as_deref(),
        );
        let teams_cloud =
            MicrosoftTeamsCloud::parse(env.get_non_empty("MICROSOFT_TEAMS_CLOUD").as_deref())
                .unwrap_or(MicrosoftTeamsCloud::Commercial);
        let records = records_service_of(&pool);
        let smpp_receipts = smpp_receipts_of(&pool, Arc::clone(&records));
        Self {
            pool,
            mail_service,
            cache: None,
            env: Arc::new(env.clone()),
            encryption_secret,
            previous_encryption_secret,
            billing_enabled,
            costs,
            global_twilio,
            alternative_dispatcher: AlternativeTelephonyDispatcher::new()
                .with_ssrf_policy(webhook_ssrf_policy.clone())
                .with_smpp_receipts(smpp_receipts),
            expo_push_client,
            vapid_public_key,
            vapid_private_key,
            vapid_subject,
            enforce_web_push_allowlist: true,
            telegram_client: TelegramClient::default(),
            whatsapp_client: WhatsAppClient::default(),
            slack_client: SlackClient::new(DEFAULT_SLACK_API_BASE_URL, true),
            teams_client: MicrosoftTeamsClient::new(teams_cloud, true),
            twilio_base_url: None,
            webhook_ssrf_policy,
            host_resolver: Arc::new(SystemResolver),
            public_base_url: public_base_url.into().trim_end_matches('/').to_string(),
            send_results: None,
            enterprise_features: Arc::new(CommunityEditionFeatures),
            milestones: ProjectMilestonesRelay::new(),
            records: Arc::new(PgEmailStore::new(records)),
            blocked_projects: blocked_project::kept_answers(),
        }
    }

    /// Wires a shared [`ProjectMilestones`] recorder (`#14805`).
    #[must_use]
    pub fn with_milestones(self, milestones: Arc<ProjectMilestones>) -> Self {
        self.milestones.fill(milestones);
        self
    }

    fn milestones(&self) -> Arc<ProjectMilestones> {
        if let Some(existing) = self.milestones.get() {
            return Arc::clone(existing);
        }
        let created = Arc::new(ProjectMilestones::new(
            self.pool.clone(),
            AccessChangeRelay::new(),
            None,
        ));
        let _ = self.milestones.fill(created);
        self.milestones.get().cloned().unwrap_or_else(|| {
            Arc::new(ProjectMilestones::new(
                self.pool.clone(),
                AccessChangeRelay::new(),
                None,
            ))
        })
    }

    /// Asks `features` which Enterprise features work now: custom channels are sent to only
    /// while they are active. Without it, none is, as on the Community Edition.
    #[must_use]
    pub fn with_enterprise_features(mut self, features: Arc<dyn EnterpriseFeatures>) -> Self {
        self.enterprise_features = features;
        self
    }

    /// Whether anything may reach a custom channel now (Node's `CustomChannelEdition.isActive`):
    /// an Enterprise feature, active while the license includes it.
    pub fn custom_channels_are_active(&self) -> bool {
        custom_channels_are_active(self.enterprise_features.as_ref())
    }

    /// Sends an on-call page to a custom channel via `ou_notifications::custom_channel`
    /// (`send_custom_channel` + `record_custom_channel_health`), supporting both HTTP and
    /// MQTT transports, updating `CustomNotificationChannel.deliveryHealth`, and NEVER
    /// leaking admin host/response details into project `"WebhookLog"` (`A4-T5-11`, matching
    /// Node's `CustomChannelSender.ts` and `CustomChannelHealth.ts`).
    pub async fn send_custom_channel_page(
        &self,
        webhook_url: &str,
        secret: Option<&str>,
        event_type: Option<&str>,
        payload: &Value,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let channel = DeliveryChannel::CustomChannel;
        if !self.custom_channels_are_active() {
            return self
                .not_sent(channel, about, CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE)
                .await;
        }
        if let Some(refused) = self.refuse_for_blocked_project(channel, about).await {
            return refused;
        }

        let channel_id_opt = about
            .custom_channel
            .as_ref()
            .and_then(|cc| Uuid::parse_str(cc.id.as_str()).ok());
        let db_row = if let Some(cid) = channel_id_opt {
            sqlx::query(
                r#"SELECT "name", "transport", "webhookUrl", "secret", "isEnabled",
                          "deliveryHealth", "mqttBrokerUrl", "mqttTopicTemplate",
                          "mqttQos", "mqttRetain", "mqttClientIdPrefix",
                          "mqttUsername", "mqttPassword",
                          "mqttCaCertPem", "mqttClientCertPem", "mqttClientKeyPem"
                   FROM "CustomNotificationChannel"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(cid)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()
        } else {
            None
        };

        let (cfg, record_health) = if let (Some(cid), Some(row)) = (channel_id_opt, db_row) {
            let channel_name = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "the custom channel".to_string());
            if row.try_get::<Option<bool>, _>("isEnabled").ok().flatten() == Some(false) {
                let msg = format!(
                    "Not sent: {channel_name} is turned off. Your administrator can turn it on in the Admin Dashboard, under Settings > Notifications > Custom Channels."
                );
                let mut delivery = self.start_delivery(DeliveryChannel::CustomChannel, about);
                if about
                    .custom_channel
                    .as_ref()
                    .and_then(|c| c.name.as_deref())
                    .is_none()
                {
                    delivery = delivery.to_custom_channel(CustomChannelIdentity::of(
                        cid.to_string(),
                        Some(channel_name.as_str()),
                    ));
                }
                self.record_not_sent(&mut delivery, about.user_on_call_log_timeline_id, &msg)
                    .await;
                delivery.end_untimed(DeliveryOutcome::NotSent);
                return ChannelDeliveryOutcome {
                    sent: false,
                    log_status: "Error".to_string(),
                    status_message: msg,
                    provider_id: None,
                    cost_cents: 0,
                };
            }
            let cfg = self.custom_channel_config_from_row(cid, &row);
            let prev_health = cfg.delivery_health.clone();
            (cfg, Some((cid, prev_health)))
        } else {
            let name = about
                .custom_channel
                .as_ref()
                .and_then(|cc| cc.name.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "Custom Channel".to_string());
            let cfg = CustomChannelConfig {
                id: channel_id_opt,
                name,
                transport: "http".to_string(),
                webhook_url: (!webhook_url.trim().is_empty()).then(|| webhook_url.to_string()),
                secret: secret
                    .filter(|s| !s.trim().is_empty())
                    .map(ToString::to_string),
                delivery_health: None,
                mqtt: None,
            };
            (cfg, None)
        };

        let mut delivery = self
            .start_delivery(DeliveryChannel::CustomChannel, about)
            .via(DeliveryProvider::CustomChannel)
            .on_settings(DeliveryConfig::Server);
        if let Some(cid) = channel_id_opt {
            if about
                .custom_channel
                .as_ref()
                .and_then(|c| c.name.as_deref())
                .is_none()
                && !cfg.name.trim().is_empty()
            {
                delivery = delivery.to_custom_channel(CustomChannelIdentity::of(
                    cid.to_string(),
                    Some(cfg.name.as_str()),
                ));
            }
        }

        let cc_delivery = send_custom_channel(
            &self.webhook_ssrf_policy,
            &cfg,
            event_type.unwrap_or("on-call.page"),
            payload,
            Some([Duration::from_millis(50), Duration::from_millis(100)]),
        )
        .await;

        if let Some((cid, prev_health)) = record_health {
            record_custom_channel_health(
                &self.pool,
                cid,
                prev_health.as_ref(),
                &cc_delivery,
                Utc::now(),
            )
            .await;
        }

        if let Some(tid) = about.user_on_call_log_timeline_id {
            let tl_status = if cc_delivery.delivered {
                "Sent"
            } else {
                "Error"
            };
            let _ = self
                .record_send_result(tid, tl_status, &cc_delivery.status_message)
                .await;
        }

        delivery.end_as_sent(cc_delivery.delivered);
        ChannelDeliveryOutcome {
            sent: cc_delivery.delivered,
            log_status: if cc_delivery.delivered {
                "Success".to_string()
            } else {
                "Error".to_string()
            },
            status_message: cc_delivery.status_message,
            provider_id: cc_delivery.mqtt_topic,
            cost_cents: 0,
        }
    }

    /// Tells `observer` of each send result this dispatcher writes on an on-call page's
    /// notification.
    #[must_use]
    pub fn with_send_result_observer(mut self, observer: Arc<dyn SendResultObserver>) -> Self {
        self.send_results = Some(observer);
        self
    }

    /// Writes the send result of the on-call page's notification `timeline_id`
    /// ([`record_timeline_send_result`]), and tells the observer when it was written.
    async fn record_send_result(
        &self,
        timeline_id: Uuid,
        status: &str,
        status_message: &str,
    ) -> Result<bool, sqlx::Error> {
        self.write_send_result(timeline_id, status, status_message)
            .await
    }

    /// A notification deliberately not sent - its project blocked or not found, the channel
    /// turned off, too little balance - which OneUptime Health counts as not sent, never as
    /// failed (the Node release's `markNotSent`): the server did not fail it. Its on-call
    /// page's notification, when it has one, says why.
    async fn record_not_sent(
        &self,
        delivery: &mut DeliveryDispatch,
        timeline_id: Option<Uuid>,
        status_message: &str,
    ) {
        delivery.mark_not_sent();
        if let Some(timeline_id) = timeline_id {
            if let Err(err) = self
                .write_send_result(timeline_id, "Error", status_message)
                .await
            {
                tracing::error!(
                    error = %err,
                    timeline_id = %timeline_id,
                    "Could not record why a page's notification was not sent."
                );
            }
        }
    }

    /// What OneUptime Health > Delivery is told of one message about `about` on `channel`
    /// (`startDispatch`): an on-call page's notification when it has one, for its project, and
    /// which custom channel took it when `channel` is [`DeliveryChannel::CustomChannel`].
    fn start_delivery(
        &self,
        channel: DeliveryChannel,
        about: &NotificationAbout,
    ) -> DeliveryDispatch {
        let dispatch = DeliveryDispatch::start(channel)
            .on_call_page(about.user_on_call_log_timeline_id.is_some())
            .for_project(about.project_id);
        if channel == DeliveryChannel::CustomChannel {
            dispatch.to_custom_channel(about.custom_channel.clone())
        } else {
            dispatch
        }
    }

    /// Writes the send result and tells the observer.
    async fn write_send_result(
        &self,
        timeline_id: Uuid,
        status: &str,
        status_message: &str,
    ) -> Result<bool, sqlx::Error> {
        let before =
            record_timeline_send_result_from(&self.pool, timeline_id, status, status_message)
                .await?;
        if let Some(ref before_status) = before {
            if is_notification_delivered_status(status) {
                if let Ok(Some(project_id)) = sqlx::query_scalar::<_, Uuid>(
                    r#"SELECT "projectId" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
                )
                .bind(timeline_id)
                .fetch_optional(&self.pool)
                .await
                {
                    self.milestones().reach_in_background(
                        project_id.to_string(),
                        ActivationMilestone::FirstNotificationDelivered,
                        None,
                    );
                }
            }
            if let Some(observer) = &self.send_results {
                observer
                    .send_result_written(timeline_id, status, before_status)
                    .await;
            }
        }
        Ok(before.is_some())
    }

    /// Attaches a cache backend: the push receipts to ask for, and what a call says once it is
    /// answered, are kept there.
    #[must_use]
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.alternative_dispatcher =
            std::mem::take(&mut self.alternative_dispatcher).with_cache(Arc::clone(&cache));
        self.cache = Some(cache);
        self
    }

    /// Controls whether Web Push enforces the browser push host allowlist (disable only in tests).
    #[must_use]
    pub fn with_web_push_allowlist_enforced(mut self, enforce: bool) -> Self {
        self.enforce_web_push_allowlist = enforce;
        self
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

    /// Sends through the providers besides Twilio with `dispatcher` (one that asks a stand-in for
    /// them, in tests).
    #[must_use]
    pub fn with_alternative_dispatcher(
        mut self,
        dispatcher: AlternativeTelephonyDispatcher,
    ) -> Self {
        self.alternative_dispatcher = dispatcher;
        self
    }

    /// Looks the host names of the servers a message goes to up with `resolver` (a test's own,
    /// where the system's resolver knows nothing of its names).
    #[must_use]
    pub fn with_host_resolver(mut self, resolver: Arc<dyn HostResolver>) -> Self {
        self.host_resolver = resolver;
        self
    }

    /// A client for the server at `base`, pinned to the addresses its host name resolved to once
    /// they passed the SSRF policy (Node's `SafeWebhookRequest`): every request of a send goes to
    /// the address checked, so a host name that later resolves elsewhere changes nothing. `Err`
    /// says why the address is refused.
    async fn pinned_client_for(&self, base: &str) -> Result<reqwest::Client, String> {
        let ips = resolve_url_ips_with(self.host_resolver.as_ref(), base).await?;
        let checked = self
            .webhook_ssrf_policy
            .validate_url_and_ips(base, &ips)
            .map_err(|error| error.to_string())?;
        let builder = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30));
        pinned_client(builder, &checked, ips)
            .build()
            .map_err(|error| error.to_string())
    }

    /// Overrides the SSRF policy applied to webhooks and alternative telephony providers.
    #[must_use]
    pub fn with_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.webhook_ssrf_policy = policy.clone();
        self.alternative_dispatcher =
            std::mem::take(&mut self.alternative_dispatcher).with_ssrf_policy(policy);
        self
    }

    /// Returns the attached `PgPool`.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    fn custom_channel_config_from_row(
        &self,
        id: Uuid,
        row: &sqlx::postgres::PgRow,
    ) -> CustomChannelConfig {
        let name: String = row.try_get("name").unwrap_or_default();
        let transport: String = row
            .try_get::<Option<String>, _>("transport")
            .ok()
            .flatten()
            .unwrap_or_else(|| "http".to_string());
        // The address, the secrets and the certificates are kept encrypted at rest.
        let read = |column: &str| self.decrypt_secret(row.try_get(column).ok().flatten());
        let webhook_url = read("webhookUrl");
        let secret = read("secret");
        let delivery_health: Option<Value> = row.try_get("deliveryHealth").ok().flatten();
        let mqtt = if transport.trim().eq_ignore_ascii_case("mqtt") {
            read("mqttBrokerUrl")
                .filter(|u| !u.trim().is_empty())
                .map(|broker_url| {
                    let topic_template = row
                        .try_get::<Option<String>, _>("mqttTopicTemplate")
                        .ok()
                        .flatten()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| DEFAULT_MQTT_TOPIC_TEMPLATE.to_string());
                    let qos = row
                        .try_get::<Option<i32>, _>("mqttQos")
                        .ok()
                        .flatten()
                        .and_then(|q| u8::try_from(q).ok())
                        .unwrap_or(DEFAULT_MQTT_QOS);
                    let retain = row
                        .try_get::<Option<bool>, _>("mqttRetain")
                        .ok()
                        .flatten()
                        .unwrap_or(false);
                    let client_id_prefix = row
                        .try_get::<Option<String>, _>("mqttClientIdPrefix")
                        .ok()
                        .flatten()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| DEFAULT_MQTT_CLIENT_ID_PREFIX.to_string());
                    MqttChannelConfig {
                        broker_url,
                        topic_template,
                        qos,
                        retain,
                        client_id_prefix,
                        username: row.try_get("mqttUsername").ok().flatten(),
                        password: read("mqttPassword"),
                        ca_cert_pem: read("mqttCaCertPem"),
                        client_cert_pem: read("mqttClientCertPem"),
                        client_key_pem: read("mqttClientKeyPem"),
                    }
                })
        } else {
            None
        };
        CustomChannelConfig {
            id: Some(id),
            name,
            transport,
            webhook_url,
            secret,
            delivery_health,
            mqtt,
        }
    }

    /// Returns the attached `MailService`, if any.
    pub fn mail_service(&self) -> Option<&Arc<MailService>> {
        self.mail_service.as_ref()
    }

    /// Returns the installation public base URL.
    pub fn public_base_url(&self) -> &str {
        &self.public_base_url
    }

    /// A value a column keeps encrypted at rest, as its readers see it: decrypted, or as it is
    /// where it was stored before its column was kept encrypted. `None` when it is blank, or
    /// cannot be read with this server's secrets.
    pub fn decrypt_secret(&self, value: Option<String>) -> Option<String> {
        read_stored_value(
            value?.trim(),
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
        .filter(|read| !read.trim().is_empty())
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
        self.send_email_with_attachments(to_email, envelope, Vec::new(), about, email_server)
            .await
    }

    /// [`Self::send_email`], with `attachments` - a report's CSV - on the email.
    pub async fn send_email_with_attachments(
        &self,
        to_email: &str,
        envelope: EmailEnvelope,
        attachments: Vec<EmailFileAttachment>,
        about: &NotificationAbout,
        email_server: Option<ou_notifications::email_settings::EmailServer>,
    ) -> ChannelDeliveryOutcome {
        let Some(mail) = &self.mail_service else {
            let msg = "Mail service is not configured.".to_string();
            // Failed before any mail service was asked (`recordFailedBeforeSend`).
            ou_delivery_ledger::count_failed_before_send(
                self.start_delivery(DeliveryChannel::Email, about)
                    .on_settings(if email_server.is_some() {
                        DeliveryConfig::Project
                    } else {
                        DeliveryConfig::Server
                    }),
                None,
            );
            if let Some(tid) = about.user_on_call_log_timeline_id {
                let _ = self.record_send_result(tid, "Error", &msg).await;
            }
            return ChannelDeliveryOutcome {
                sent: false,
                log_status: "Error".to_string(),
                status_message: msg,
                provider_id: None,
                cost_cents: 0,
            };
        };

        // A state's or a severity's name is written in a shade of its colour that reads on
        // the email's card, as Node's jobs set it (`EmailColorUtil`), whatever the builder
        // gave beside the colour.
        let mut envelope = envelope;
        ou_notifications::email_color::shade_paired_text_colors(&mut envelope.vars);
        let outgoing = OutgoingEmail {
            to_email: to_email.to_string(),
            envelope,
            attachments,
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            email_server,
            project_id: about.project_id.map(|id| id.to_string()),
            about: about.to_email_about(),
            ..EmailSendOptions::default()
        };
        // The mail service writes the page's notification itself, and counts the email for
        // OneUptime Health > Delivery as it sends it.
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
                    let _ = self.write_send_result(tid, "Error", &msg).await;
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

    /// Resolves a project's `ProjectCallSMSConfig` row (explicit ID or strict per-channel default
    /// filtered by `usedFor`, `#14454` Finding 1). Never picks a non-default or incompatible-`usedFor`
    /// provider — returns `None` so OneUptime falls back to the server-wide provider.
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
        let used_for_filter = if is_call {
            "COALESCE(\"usedFor\", '') IN ('', 'Calls and SMS', 'Calls only', 'Calls', 'Both')"
        } else {
            "COALESCE(\"usedFor\", '') IN ('', 'Calls and SMS', 'SMS only', 'SMS', 'Both')"
        };
        let row = if let Some(cfg_id) = explicit_id {
            let sql = format!(
                r#"SELECT "_id", "projectId", "providerType", "twilioAccountSID", "twilioAuthToken",
                          "twilioPrimaryPhoneNumber", "twilioSmsPhoneNumbers", "twilioCallVoice",
                          "providerConfig", "providerSecrets"
                   FROM "ProjectCallSMSConfig"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                     AND {used_for_filter}
                   LIMIT 1"#
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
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
                     AND {used_for_filter}
                     AND (COALESCE("{default_col}", FALSE) = TRUE
                          OR COALESCE("isProjectDefault", FALSE) = TRUE)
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

    /// Whether the project's texts, or its calls, go out through an account of its own, which
    /// it then pays itself: its balance here is not asked for.
    pub async fn project_has_own_account(
        &self,
        project_id: Uuid,
        is_call: bool,
    ) -> Result<bool, sqlx::Error> {
        let account = self
            .load_project_call_sms_config(project_id, None, is_call)
            .await?;
        Ok(account.is_some())
    }

    async fn load_server_telephony_config(&self) -> ServerTelephonyConfig {
        let env = Arc::clone(&self.env);
        let secret = self.encryption_secret.clone();
        let prev = self.previous_encryption_secret.clone();
        load_server_telephony_config_with_pool(
            &self.pool,
            &move |k| env.get_non_empty(k),
            move |value| {
                let raw = value?;
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return None;
                }
                if trimmed.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX) && !secret.is_empty() {
                    decrypt_with_rotation(trimmed, &secret, prev.as_deref()).ok()
                } else {
                    Some(trimmed.to_owned())
                }
            },
        )
        .await
    }

    async fn load_or_create_vapid_keys(
        &self,
    ) -> Option<ou_notifications::push_support::VapidKeyPair> {
        let secret = self.encryption_secret.clone();
        let prev = self.previous_encryption_secret.clone();
        let enc_secret = secret.clone();
        load_or_create_vapid_keys_with_pool(
            &self.pool,
            self.vapid_public_key.as_deref(),
            self.vapid_private_key.as_deref(),
            move |plain| {
                if enc_secret.is_empty() {
                    Ok(plain.to_owned())
                } else {
                    Ok(encrypt_secret_value(plain, &enc_secret))
                }
            },
            move |stored| {
                let trimmed = stored.trim();
                if trimmed.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX) && !secret.is_empty() {
                    decrypt_with_rotation(trimmed, &secret, prev.as_deref())
                        .map_err(|e| e.to_string())
                } else {
                    Ok(trimmed.to_owned())
                }
            },
        )
        .await
        .ok()
        .flatten()
    }

    fn twilio_sms_status_callback_url(&self, log_id: Option<Uuid>, token: &str) -> Option<String> {
        let lid = log_id.filter(|id| !id.is_nil())?;
        if self.public_base_url.is_empty() || token.is_empty() {
            return None;
        }
        Some(format!(
            "{}/notification/sms/status-callback/{lid}/{token}#rc=3&rp=ct,5xx",
            self.public_base_url
        ))
    }

    fn twilio_call_status_callback_url(&self, log_id: Option<Uuid>, token: &str) -> Option<String> {
        let lid = log_id.filter(|id| !id.is_nil())?;
        if self.public_base_url.is_empty() || token.is_empty() {
            return None;
        }
        Some(format!(
            "{}/notification/call/status-callback/{lid}/{token}#rc=3&rp=ct,5xx",
            self.public_base_url
        ))
    }

    fn twilio_call_amd_callback_url(
        &self,
        log_id: Option<Uuid>,
        token: &str,
        about: &NotificationAbout,
    ) -> Option<String> {
        about.user_on_call_log_timeline_id?;
        let lid = log_id.filter(|id| !id.is_nil())?;
        if self.public_base_url.is_empty() || token.is_empty() {
            return None;
        }
        Some(format!(
            "{}/notification/call/amd-callback/{lid}/{token}",
            self.public_base_url
        ))
    }
}

/// Resolves DNS IPs for a webhook URL ahead of SSRF validation.
pub async fn resolve_url_ips(raw_url: &str) -> Result<Vec<IpAddr>, String> {
    resolve_url_ips_with(&SystemResolver, raw_url).await
}

/// [`resolve_url_ips`], looking the host name up with `resolver`.
pub async fn resolve_url_ips_with(
    resolver: &dyn HostResolver,
    raw_url: &str,
) -> Result<Vec<IpAddr>, String> {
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
    let addrs = resolver
        .resolve(bare)
        .outside()
        .await
        .map_err(|e| format!("failed to resolve webhook host '{bare}': {e}"))?;
    let mut ips = Vec::new();
    for ip in addrs {
        if !ips.contains(&ip) {
            ips.push(ip);
        }
    }
    if ips.is_empty() {
        return Err(format!("webhook host '{bare}' resolved to no IP addresses"));
    }
    Ok(ips)
}

fn escape_html_basic(s: &str) -> String {
    ou_config::escape::escape_html_basic(s)
}
