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
    reason, CustomChannelIdentity, DeliveryChannel, DeliveryConfig, DeliveryDestination,
    DeliveryDispatch, DeliveryOutcome, DeliveryProvider,
};
use ou_http_kit::ssrf::{PinnedDnsResolver, SsrfPolicy};
use ou_notifications::custom_channel::{
    build_custom_channel_notification_payload, build_personal_webhook_payload,
    record_custom_channel_health, send_custom_channel, ssrf_policy_from_webhook_env,
    CustomChannelConfig, CustomChannelNotificationInput, CustomChannelPerson,
    CustomChannelReference, MqttChannelConfig, PersonalWebhookRecord,
    CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE, DEFAULT_MQTT_CLIENT_ID_PREFIX, DEFAULT_MQTT_QOS,
    DEFAULT_MQTT_TOPIC_TEMPLATE,
};
use ou_notifications::delivery_reports::with_provider_config;
use ou_notifications::email::EmailFileAttachment;
use ou_notifications::email_log::{clip_text, redact_subscription_credentials, EmailAbout};
use ou_notifications::email_service::{EmailSendOptions, MailService, OutgoingEmail};
use ou_notifications::email_store::STUCK_NOTIFICATION_STATUS_MESSAGE;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::{
    is_retryable_webhook_status, send_signed_webhook, telegram_failure_reason,
    whatsapp_failure_reason, ExpoPlatform, ExpoPushClient, ExpoPushTarget, PushDeliveryLevel,
    SignedWebhookDelivery, TelegramClient, WhatsAppClient,
};
// A project's paid messaging - its channel switches, its balance and what each message costs -
// which the Notification service's internal send routes and the workflows check too.
pub use ou_notifications::project_messaging::{
    check_project_channel_gate_with_notice, deduct_project_messaging_balance,
    register_auto_recharge_handler, AutoRechargeHandler, ChannelGateOutcome, MessagingCostConfig,
    PaidMessagingChannel,
};
use ou_notifications::push_support::{
    build_expo_push_client, deactivate_gone_push_device, enqueue_pending_expo_push_receipts,
    load_or_create_vapid_keys_with_pool, push_failure_reason, push_provider, send_push_to_device,
    DevicePushMessage, PendingExpoPushReceipt, DEFAULT_VAPID_SUBJECT,
};
use ou_notifications::router::alt_callbacks::{
    alt_provider_status_callback_url, project_call_sms_config_to_alternative_config,
    provider_kind_db_name,
};
use ou_notifications::router::stores::ProjectCallSmsConfigRecord;
use ou_notifications::sending_health::{
    record_project_sending_outcome, record_server_sending_outcome, ProjectSenderType,
    ProjectSendingOutcome, ProjectSendingPart, ServerSendingChannel, ServerSendingOutcome,
};
use ou_notifications::slack::{
    build_slack_blocks, slack_failure_reason, BuiltSlackBlocks, SlackBlockInput, SlackClient,
};
use ou_notifications::smtp_egress::{HostResolver, SystemResolver};
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
pub use ou_notifications::telephony_config::count_sms_segments as sms_segment_count;
use ou_notifications::telephony_config::{
    fit_notification_sms_for_sending, load_server_telephony_config_with_pool,
    record_or_defer_owner_email, EmailRollupDecision, ServerTelephonyConfig,
};
use ou_notifications::voice_sms::{
    build_call_and_sms_gateway_payload, telephony_failure_reason, AlternativeTelephonyDispatcher,
    CallAndSmsGatewayClient, CallAndSmsGatewayEvent, GatewayPayloadInput, TelephonyError,
    TelephonyProviderKind, TwilioClient, TwimlStep,
};
use ou_notifications::webhook_address::{mask_webhook_address, mask_webhook_address_in};
use serde_json::{json, Map, Value};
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

/// What the SMPP sessions a dispatcher binds do with their SMSCs' delivery receipts: write
/// them to the SMS logs in `pool`, as every other provider report is written.
fn smpp_receipts_of(pool: &PgPool) -> Arc<dyn ou_notifications::smpp_session::SmppReceipts> {
    let service = Arc::new(ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    ));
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
    push_via_relay: bool,
    push_relay_url: String,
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
}

impl fmt::Debug for ChannelDispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelDispatcher")
            .field("has_mail_service", &self.mail_service.is_some())
            .field("has_cache", &self.cache.is_some())
            .field("billing_enabled", &self.billing_enabled)
            .field("costs", &self.costs)
            .field("has_global_twilio", &self.global_twilio.is_some())
            .field("push_via_relay", &self.push_via_relay)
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
        let (expo_push_client, push_via_relay, push_relay_url) =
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
        let smpp_receipts = smpp_receipts_of(&pool);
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
            push_via_relay,
            push_relay_url,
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

    /// Sends an on-call page to a custom channel, as [`Self::send_webhook`] sends it - while
    /// custom channels are active. While they are not, nothing is sent and nothing is logged as
    /// a webhook: the page's notification says why ([`CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE`]) and
    /// is counted as not sent, never as failed (Node's
    /// `CustomNotificationChannelDeliveryService.send`).
    pub async fn send_custom_channel_page(
        &self,
        webhook_url: &str,
        secret: Option<&str>,
        event_type: Option<&str>,
        payload: &Value,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        if !self.custom_channels_are_active() {
            // Not sent, for OneUptime Health > Delivery too (`recordNotSent`): it never reaches
            // the sender that counts the rest.
            let mut delivery = self.start_delivery(DeliveryChannel::CustomChannel, about);
            self.record_not_sent(
                &mut delivery,
                about.user_on_call_log_timeline_id,
                CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE,
            )
            .await;
            // With no time of its own: no provider was asked.
            delivery.end_untimed(DeliveryOutcome::NotSent);
            return ChannelDeliveryOutcome {
                sent: false,
                log_status: "Error".to_string(),
                status_message: CUSTOM_CHANNEL_NOT_ACTIVE_MESSAGE.to_string(),
                provider_id: None,
                cost_cents: 0,
            };
        }
        self.send_webhook_on(
            DeliveryChannel::CustomChannel,
            webhook_url,
            secret,
            event_type,
            payload,
            about,
        )
        .await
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

    /// Attaches a cache backend (used for Expo push receipt queueing in Valkey).
    #[must_use]
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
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
        self.push_via_relay = false;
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
        let mut builder = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30));
        if let Some(url::Host::Domain(domain)) = checked.host() {
            builder = builder.dns_resolver(Arc::new(PinnedDnsResolver::new(domain, ips)));
        }
        builder.build().map_err(|error| error.to_string())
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
                if trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) && !secret.is_empty() {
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
                if trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) && !secret.is_empty() {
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

    fn gateway_status_callback_url(
        &self,
        channel: &str,
        log_id: Option<Uuid>,
        token: &str,
    ) -> Option<String> {
        let lid = log_id.filter(|id| !id.is_nil())?;
        if self.public_base_url.is_empty() || token.is_empty() {
            return None;
        }
        Some(format!(
            "{}/notification/call-and-sms-gateway/status-callback/{channel}/{lid}/{token}",
            self.public_base_url
        ))
    }

    /// Sends an SMS with project channel gating, billing/balance checks, `SmsLog`
    /// persistence (pre-insert `'Sending'` -> CAS update `'Sent'`/`'Error'` + redacted
    /// subscription tokens), `AlternativeTelephonyDispatcher` + Twilio + Gateway +
    /// GlobalConfig support, high-risk country pricing, status callbacks, sending health,
    /// balance deduction, and `UserOnCallLogTimeline` CAS update.
    pub async fn send_sms(
        &self,
        to_number: &str,
        sms_text: &str,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let mut delivery = self.start_delivery(DeliveryChannel::Sms, about);
        let outcome = self
            .send_sms_measured(to_number, sms_text, about, &mut delivery)
            .await;
        delivery.end_as_sent(outcome.sent);
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_sms_measured(
        &self,
        to_number: &str,
        sms_text: &str,
        about: &NotificationAbout,
        delivery: &mut DeliveryDispatch,
    ) -> ChannelDeliveryOutcome {
        // A status page's subscriber is texted through the page's own config or the server's:
        // the project's default is not looked for.
        let named_config_only = about.is_to_status_page_subscriber;
        let project_cfg = match about.project_id {
            Some(pid) if !named_config_only || about.project_call_sms_config_id.is_some() => self
                .load_project_call_sms_config(pid, about.project_call_sms_config_id, false)
                .await
                .ok()
                .flatten(),
            _ => None,
        };
        let has_custom_provider = project_cfg.is_some();
        // A project's own provider account, or the server's (`setProvider`).
        delivery.set_on_project_settings(has_custom_provider);
        let cost_cents = self.costs.sms_cost_cents(to_number, sms_text);
        let should_charge = self.billing_enabled && !has_custom_provider;
        let logged_text = redact_subscription_credentials(sms_text);

        if let Some(pid) = about.project_id {
            match check_project_channel_gate_with_notice(
                &self.pool,
                pid,
                PaidMessagingChannel::Sms,
                cost_cents,
                should_charge,
                self.mail_service.as_ref(),
                &self.public_base_url,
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
                    self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                        .await;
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
                    self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                        .await;
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Ok(ChannelGateOutcome::LowBalance { .. }) => {
                    let msg = PaidMessagingChannel::Sms.low_balance_message().to_string();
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
                    self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                        .await;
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
                        let _ = self.record_send_result(tid, "Error", &msg).await;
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

        let server_cfg = if project_cfg.is_none() {
            Some(self.load_server_telephony_config().await)
        } else {
            None
        };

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
            } else if let Some(ref sc) = server_cfg {
                if let Some(ref alt) = sc.sms_alt_provider {
                    (
                        provider_kind_db_name(alt.kind).to_string(),
                        (!alt.from.is_empty()).then(|| alt.from.clone()),
                    )
                } else if sc.gateway.is_some() {
                    ("CallAndSmsGateway".to_string(), None)
                } else if let Some((_, _, from)) = sc.twilio_credentials(false) {
                    ("Twilio".to_string(), Some(from))
                } else if let Some((_, _, _, ref sms_from)) = self.global_twilio {
                    ("Twilio".to_string(), Some(sms_from.clone()))
                } else {
                    ("Twilio".to_string(), None)
                }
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

        // The address the provider reports how it ended on says whose account it went out on
        // (`withProviderConfig`), for OneUptime Health > Delivery.
        let twilio_cb = self
            .twilio_sms_status_callback_url(log_id, &callback_token)
            .map(|url| with_provider_config(&url, has_custom_provider));

        // Dispatch via project provider, or unified server telephony config (alt / gateway / GlobalConfig Twilio / env Twilio).
        let dispatch_res: Result<String, String> = if let Some((ref cfg, ref sms_from)) =
            project_cfg
        {
            if let Some(mut alt_cfg) = project_call_sms_config_to_alternative_config(cfg, false) {
                delivery.set_provider(alt_cfg.kind.delivery_provider());
                if alt_cfg.status_callback_url.is_none() {
                    if let Some(lid) = log_id.filter(|id| !id.is_nil()) {
                        alt_cfg.status_callback_url = alt_provider_status_callback_url(
                            &self.public_base_url,
                            alt_cfg.kind,
                            &lid.to_string(),
                            &callback_token,
                            false,
                        )
                        .map(|url| with_provider_config(&url, true));
                    }
                }
                // On the project's own account: what its provider reports later is counted on it.
                self.alternative_dispatcher
                    .dispatch_on(&alt_cfg, to_number, sms_text, false, true)
                    .await
                    .map(|r| {
                        r.external_id
                            .unwrap_or_else(|| format!("http-{}", r.status_code))
                    })
                    .map_err(|e| failed_with(delivery, &e))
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
                delivery.set_provider(DeliveryProvider::Twilio);
                client
                    .send_sms(to_number, sms_text, twilio_cb.as_deref())
                    .await
                    .map_err(|e| failed_with(delivery, &e))
            } else {
                Err("Project SMS provider configuration is incomplete.".to_string())
            }
        } else if let Some(ref sc) = server_cfg {
            if let Some(mut alt_cfg) = sc.sms_alt_provider.clone() {
                delivery.set_provider(alt_cfg.kind.delivery_provider());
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
                    .map_err(|e| failed_with(delivery, &e))
            } else if let Some((url, secret)) = sc.gateway_config() {
                delivery.set_provider(DeliveryProvider::SmsAndCallGateway);
                let gw = CallAndSmsGatewayClient::new(url, secret);
                let gw_cb = self.gateway_status_callback_url("sms", log_id, &callback_token);
                let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
                    event: CallAndSmsGatewayEvent::Sms,
                    id: log_id
                        .filter(|id| !id.is_nil())
                        .unwrap_or_else(Uuid::new_v4)
                        .to_string(),
                    sent_at: Utc::now(),
                    to: Some(to_number.to_owned()),
                    message: sms_text.to_owned(),
                    is_sensitive: false,
                    project: about.project_id.map(|p| (p.to_string(), String::new())),
                    actions: None,
                    in_language: None,
                    status_callback_url: gw_cb,
                });
                let out = gw.send(CallAndSmsGatewayEvent::Sms, &payload).await;
                if !out.delivered {
                    // The gateway's HTTP status (`of(Http, errorCode)`).
                    delivery.set_failure_reason(out.status_code.and_then(reason::of_http_status));
                }
                if out.delivered {
                    Ok(format!("gateway-http-{}", out.status_code.unwrap_or(200)))
                } else {
                    Err(if out.message.trim().is_empty() {
                        "Call and SMS gateway rejected SMS.".to_owned()
                    } else {
                        out.message
                    })
                }
            } else if let Some((sid, tok, from)) = sc.twilio_credentials(false) {
                let client = TwilioClient::new(sid, tok, from, self.twilio_base_url.clone());
                delivery.set_provider(DeliveryProvider::Twilio);
                client
                    .send_sms(to_number, sms_text, twilio_cb.as_deref())
                    .await
                    .map_err(|e| failed_with(delivery, &e))
            } else if let Some((ref sid, ref tok, _, ref sms_from)) = self.global_twilio {
                let client = TwilioClient::new(
                    sid.clone(),
                    tok.clone(),
                    sms_from.clone(),
                    self.twilio_base_url.clone(),
                );
                delivery.set_provider(DeliveryProvider::Twilio);
                client
                    .send_sms(to_number, sms_text, twilio_cb.as_deref())
                    .await
                    .map_err(|e| failed_with(delivery, &e))
            } else {
                Err("SMS provider is not configured.".to_string())
            }
        } else if let Some((ref sid, ref tok, _, ref sms_from)) = self.global_twilio {
            let client = TwilioClient::new(
                sid.clone(),
                tok.clone(),
                sms_from.clone(),
                self.twilio_base_url.clone(),
            );
            delivery.set_provider(DeliveryProvider::Twilio);
            client
                .send_sms(to_number, sms_text, twilio_cb.as_deref())
                .await
                .map_err(|e| failed_with(delivery, &e))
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
                if let Some((ref cfg, _)) = project_cfg {
                    if let (Some(pid), Ok(cid)) = (about.project_id, Uuid::try_parse(&cfg.id)) {
                        let _ = record_project_sending_outcome(
                            &self.pool,
                            &ProjectSendingOutcome {
                                project_id: pid,
                                sender_type: ProjectSenderType::CallSmsConfig,
                                sender_id: cid,
                                part: ProjectSendingPart::Sms,
                                succeeded: true,
                                failure_reason: None,
                                error_code: None,
                                at: Utc::now(),
                            },
                            self.mail_service.as_ref(),
                        )
                        .await;
                    }
                } else {
                    let _ = record_server_sending_outcome(
                        &self.pool,
                        &ServerSendingOutcome::success(ServerSendingChannel::Sms),
                    )
                    .await;
                }
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = self.record_send_result(tid, "Sent", &msg).await;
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
                if let Some((ref cfg, _)) = project_cfg {
                    if let (Some(pid), Ok(cid)) = (about.project_id, Uuid::try_parse(&cfg.id)) {
                        let _ = record_project_sending_outcome(
                            &self.pool,
                            &ProjectSendingOutcome {
                                project_id: pid,
                                sender_type: ProjectSenderType::CallSmsConfig,
                                sender_id: cid,
                                part: ProjectSendingPart::Sms,
                                succeeded: false,
                                failure_reason: Some(msg.clone()),
                                error_code: None,
                                at: Utc::now(),
                            },
                            self.mail_service.as_ref(),
                        )
                        .await;
                    }
                } else {
                    let _ = record_server_sending_outcome(
                        &self.pool,
                        &ServerSendingOutcome::failure(
                            ServerSendingChannel::Sms,
                            msg.clone(),
                            None,
                        ),
                    )
                    .await;
                }
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = self.record_send_result(tid, "Error", &msg).await;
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
        let mut delivery = self.start_delivery(DeliveryChannel::Call, about);
        let outcome = self
            .make_call_measured(
                to_number,
                plain_message,
                steps,
                language,
                voice,
                about,
                &mut delivery,
            )
            .await;
        delivery.end_as_sent(outcome.sent);
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    async fn make_call_measured(
        &self,
        to_number: &str,
        plain_message: &str,
        steps: &[TwimlStep],
        language: &str,
        voice: Option<&str>,
        about: &NotificationAbout,
        delivery: &mut DeliveryDispatch,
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
        // A project's own provider account, or the server's (`setProvider`).
        delivery.set_on_project_settings(has_custom_provider);
        let cost_cents = self.costs.call_cost_cents(to_number);
        let should_charge = self.billing_enabled && !has_custom_provider;
        let call_data = json!({
            "message": plain_message,
            "language": language,
            "stepCount": steps.len(),
        });

        if let Some(pid) = about.project_id {
            match check_project_channel_gate_with_notice(
                &self.pool,
                pid,
                PaidMessagingChannel::Call,
                cost_cents,
                should_charge,
                self.mail_service.as_ref(),
                &self.public_base_url,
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
                    self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                        .await;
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
                    self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                        .await;
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Ok(ChannelGateOutcome::LowBalance { .. }) => {
                    let msg = PaidMessagingChannel::Call.low_balance_message().to_string();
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
                    self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                        .await;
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
                        let _ = self.record_send_result(tid, "Error", &msg).await;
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

        let server_cfg = if project_cfg.is_none() {
            Some(self.load_server_telephony_config().await)
        } else {
            None
        };

        let callback_token = Uuid::new_v4().simple().to_string();
        let (provider_type_label, from_number): (String, Option<String>) =
            if let Some((ref cfg, _)) = project_cfg {
                (
                    cfg.provider_type
                        .clone()
                        .unwrap_or_else(|| "Twilio".to_string()),
                    cfg.twilio_primary_phone_number.clone(),
                )
            } else if let Some(ref sc) = server_cfg {
                if let Some(ref alt) = sc.call_alt_provider {
                    (
                        provider_kind_db_name(alt.kind).to_string(),
                        (!alt.from.is_empty()).then(|| alt.from.clone()),
                    )
                } else if sc.gateway.is_some() {
                    ("CallAndSmsGateway".to_string(), None)
                } else if let Some((_, _, from)) = sc.twilio_credentials(true) {
                    ("Twilio".to_string(), Some(from))
                } else if let Some((_, _, ref primary, _)) = self.global_twilio {
                    ("Twilio".to_string(), Some(primary.clone()))
                } else {
                    ("Twilio".to_string(), None)
                }
            } else if let Some((_, _, ref primary, _)) = self.global_twilio {
                ("Twilio".to_string(), Some(primary.clone()))
            } else {
                ("Twilio".to_string(), None)
            };

        // Pre-insert CallLog in 'Calling' state so status/AMD/answer callback URLs
        // carry the real CallLog UUID + statusCallbackToken (#14109, #14455).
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

        // The address the provider reports how it ended on says whose account it went out on
        // (`withProviderConfig`), for OneUptime Health > Delivery.
        let twilio_cb = self
            .twilio_call_status_callback_url(call_log_id, &callback_token)
            .map(|url| with_provider_config(&url, has_custom_provider));
        let twilio_amd = self.twilio_call_amd_callback_url(call_log_id, &callback_token, about);

        let dispatch_res: Result<String, String> = if let Some((ref cfg, _)) = project_cfg {
            if let Some(mut alt_cfg) = project_call_sms_config_to_alternative_config(cfg, true) {
                delivery.set_provider(alt_cfg.kind.delivery_provider());
                if let Some(lid) = call_log_id.filter(|id| !id.is_nil()) {
                    let lid_str = lid.to_string();
                    if alt_cfg.status_callback_url.is_none() {
                        alt_cfg.status_callback_url = alt_provider_status_callback_url(
                            &self.public_base_url,
                            alt_cfg.kind,
                            &lid_str,
                            &callback_token,
                            true,
                        )
                        .map(|url| with_provider_config(&url, true));
                    }
                    if alt_cfg.kind == TelephonyProviderKind::Plivo && alt_cfg.answer_url.is_none()
                    {
                        alt_cfg.answer_url = Some(format!(
                            "{}/notification/call/plivo-answer/{lid_str}/{callback_token}",
                            self.public_base_url.trim_end_matches('/')
                        ));
                    }
                    if alt_cfg.kind == TelephonyProviderKind::SipVoiceGateway {
                        alt_cfg.call_id = Some(lid_str);
                    }
                }
                self.alternative_dispatcher
                    .dispatch(&alt_cfg, to_number, plain_message, true)
                    .await
                    .map(|r| {
                        r.external_id
                            .unwrap_or_else(|| format!("http-{}", r.status_code))
                    })
                    .map_err(|e| failed_with(delivery, &e))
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
                delivery.set_provider(DeliveryProvider::Twilio);
                client
                    .make_call(
                        to_number,
                        steps,
                        language,
                        effective_voice,
                        twilio_cb.as_deref(),
                        twilio_amd.as_deref(),
                    )
                    .await
                    .map_err(|e| failed_with(delivery, &e))
            } else {
                Err("Project call provider configuration is incomplete.".to_string())
            }
        } else if let Some(ref sc) = server_cfg {
            if let Some(mut alt_cfg) = sc.call_alt_provider.clone() {
                delivery.set_provider(alt_cfg.kind.delivery_provider());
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
                    if alt_cfg.kind == TelephonyProviderKind::SipVoiceGateway {
                        alt_cfg.call_id = Some(lid_str);
                    }
                }
                self.alternative_dispatcher
                    .dispatch(&alt_cfg, to_number, plain_message, true)
                    .await
                    .map(|r| {
                        r.external_id
                            .unwrap_or_else(|| format!("http-{}", r.status_code))
                    })
                    .map_err(|e| failed_with(delivery, &e))
            } else if let Some((url, secret)) = sc.gateway_config() {
                delivery.set_provider(DeliveryProvider::SmsAndCallGateway);
                let gw = CallAndSmsGatewayClient::new(url, secret);
                let gw_cb = self.gateway_status_callback_url("call", call_log_id, &callback_token);
                let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
                    event: CallAndSmsGatewayEvent::Call,
                    id: call_log_id
                        .filter(|id| !id.is_nil())
                        .unwrap_or_else(Uuid::new_v4)
                        .to_string(),
                    sent_at: Utc::now(),
                    to: Some(to_number.to_owned()),
                    message: plain_message.to_owned(),
                    is_sensitive: false,
                    project: about.project_id.map(|p| (p.to_string(), String::new())),
                    actions: None,
                    in_language: None,
                    status_callback_url: gw_cb,
                });
                let out = gw.send(CallAndSmsGatewayEvent::Call, &payload).await;
                if !out.delivered {
                    // The gateway's HTTP status (`of(Http, errorCode)`).
                    delivery.set_failure_reason(out.status_code.and_then(reason::of_http_status));
                }
                if out.delivered {
                    Ok(format!("gateway-http-{}", out.status_code.unwrap_or(200)))
                } else {
                    Err(if out.message.trim().is_empty() {
                        "Call and SMS gateway rejected call.".to_owned()
                    } else {
                        out.message
                    })
                }
            } else if let Some((sid, tok, from)) = sc.twilio_credentials(true) {
                let client = TwilioClient::new(sid, tok, from, self.twilio_base_url.clone());
                let effective_voice =
                    voice.or_else(|| sc.twilio.as_ref().and_then(|t| t.call_voice.as_deref()));
                delivery.set_provider(DeliveryProvider::Twilio);
                client
                    .make_call(
                        to_number,
                        steps,
                        language,
                        effective_voice,
                        twilio_cb.as_deref(),
                        twilio_amd.as_deref(),
                    )
                    .await
                    .map_err(|e| failed_with(delivery, &e))
            } else if let Some((ref sid, ref tok, ref primary, _)) = self.global_twilio {
                let client = TwilioClient::new(
                    sid.clone(),
                    tok.clone(),
                    primary.clone(),
                    self.twilio_base_url.clone(),
                );
                delivery.set_provider(DeliveryProvider::Twilio);
                client
                    .make_call(
                        to_number,
                        steps,
                        language,
                        voice,
                        twilio_cb.as_deref(),
                        twilio_amd.as_deref(),
                    )
                    .await
                    .map_err(|e| failed_with(delivery, &e))
            } else {
                Err("Voice call provider is not configured.".to_string())
            }
        } else if let Some((ref sid, ref tok, ref primary, _)) = self.global_twilio {
            let client = TwilioClient::new(
                sid.clone(),
                tok.clone(),
                primary.clone(),
                self.twilio_base_url.clone(),
            );
            delivery.set_provider(DeliveryProvider::Twilio);
            client
                .make_call(
                    to_number,
                    steps,
                    language,
                    voice,
                    twilio_cb.as_deref(),
                    twilio_amd.as_deref(),
                )
                .await
                .map_err(|e| failed_with(delivery, &e))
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
                if let Some((ref cfg, _)) = project_cfg {
                    if let (Some(pid), Ok(cid)) = (about.project_id, Uuid::try_parse(&cfg.id)) {
                        let _ = record_project_sending_outcome(
                            &self.pool,
                            &ProjectSendingOutcome {
                                project_id: pid,
                                sender_type: ProjectSenderType::CallSmsConfig,
                                sender_id: cid,
                                part: ProjectSendingPart::Call,
                                succeeded: true,
                                failure_reason: None,
                                error_code: None,
                                at: Utc::now(),
                            },
                            self.mail_service.as_ref(),
                        )
                        .await;
                    }
                } else {
                    let _ = record_server_sending_outcome(
                        &self.pool,
                        &ServerSendingOutcome::success(ServerSendingChannel::Call),
                    )
                    .await;
                }
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = self.record_send_result(tid, "Sent", &msg).await;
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
                if let Some((ref cfg, _)) = project_cfg {
                    if let (Some(pid), Ok(cid)) = (about.project_id, Uuid::try_parse(&cfg.id)) {
                        let _ = record_project_sending_outcome(
                            &self.pool,
                            &ProjectSendingOutcome {
                                project_id: pid,
                                sender_type: ProjectSenderType::CallSmsConfig,
                                sender_id: cid,
                                part: ProjectSendingPart::Call,
                                succeeded: false,
                                failure_reason: Some(msg.clone()),
                                error_code: None,
                                at: Utc::now(),
                            },
                            self.mail_service.as_ref(),
                        )
                        .await;
                    }
                } else {
                    let _ = record_server_sending_outcome(
                        &self.pool,
                        &ServerSendingOutcome::failure(
                            ServerSendingChannel::Call,
                            msg.clone(),
                            None,
                        ),
                    )
                    .await;
                }
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = self.record_send_result(tid, "Error", &msg).await;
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
}

/// Browser Web Push / UnifiedPush presentation fields carried alongside [`ExpoPushTarget`]
/// (`PushNotificationMessage.tag`, `icon`, `badge`, `requireInteraction`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushPresentation {
    /// Browser notification replacement tag (`PushNotificationMessage.tag`).
    pub tag: Option<String>,
    /// Optional icon URL (`PushNotificationMessage.icon`).
    pub icon: Option<String>,
    /// Optional badge URL (`PushNotificationMessage.badge`).
    pub badge: Option<String>,
    /// Whether the browser keeps the notification on screen until dismissed.
    pub require_interaction: bool,
}

impl PushPresentation {
    /// Reads optional push presentation vars (`PUSH_TAG_VAR`, `PUSH_ICON_VAR`, `PUSH_BADGE_VAR`,
    /// `PUSH_REQUIRE_INTERACTION_VAR`) from `vars`.
    pub fn from_email_vars(vars: &Map<String, Value>) -> Self {
        let non_empty = |key: &str| {
            vars.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        Self {
            tag: non_empty(crate::owner_words::PUSH_TAG_VAR),
            icon: non_empty(crate::owner_words::PUSH_ICON_VAR),
            badge: non_empty(crate::owner_words::PUSH_BADGE_VAR),
            require_interaction: vars
                .get(crate::owner_words::PUSH_REQUIRE_INTERACTION_VAR)
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }
}

impl ChannelDispatcher {
    /// Sends a push notification dispatched by `device_type` (Browser Web Push with VAPID,
    /// UnifiedPush with RFC 8291, or Expo Push direct / OneUptime Push Relay), deactivates
    /// dead devices (`DeviceNotRegistered` / 404 / 410), enqueues pending Expo push receipts
    /// into Valkey, writes `"PushNotificationLog"`, updates server push sending health,
    /// and updates `"UserOnCallLogTimeline"` via CAS (`#14453` Findings 1–5).
    pub async fn send_push(
        &self,
        target: ExpoPushTarget,
        device_type: Option<&str>,
        device_name: Option<&str>,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        self.send_push_with_presentation(
            target,
            device_type,
            device_name,
            about,
            &PushPresentation::default(),
        )
        .await
    }

    /// Sends a push notification with browser Web Push / UnifiedPush presentation fields
    /// (`tag`, `icon`, `badge`, `requireInteraction`).
    pub async fn send_push_with_presentation(
        &self,
        target: ExpoPushTarget,
        device_type: Option<&str>,
        device_name: Option<&str>,
        about: &NotificationAbout,
        presentation: &PushPresentation,
    ) -> ChannelDeliveryOutcome {
        let mut delivery = self.start_delivery(DeliveryChannel::Push, about);
        let outcome = self
            .send_push_measured(
                target,
                device_type,
                device_name,
                about,
                presentation,
                &mut delivery,
            )
            .await;
        delivery.end_as_sent(outcome.sent);
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_push_measured(
        &self,
        target: ExpoPushTarget,
        device_type: Option<&str>,
        device_name: Option<&str>,
        about: &NotificationAbout,
        presentation: &PushPresentation,
        delivery: &mut DeliveryDispatch,
    ) -> ChannelDeliveryOutcome {
        let title = target.title.clone();
        let body = target.body.clone();
        let device_token = target.to.clone();
        let vapid_keys = if ou_notifications::push_support::classify_push_device_type(
            device_type,
            &device_token,
        ) == ou_notifications::push_support::PushTransportKind::WebPush
        {
            self.load_or_create_vapid_keys().await
        } else {
            None
        };
        let msg = DevicePushMessage {
            device_token: &device_token,
            device_type,
            title: &title,
            body: &body,
            url: target.url.as_deref(),
            level: target.level,
            sound_name: target.sound_name.as_deref(),
            volume: target.volume,
            category_id: target.category_id.as_deref(),
            data: target.data,
            tag: presentation.tag.as_deref(),
            icon: presentation.icon.as_deref(),
            badge: presentation.badge.as_deref(),
            require_interaction: presentation.require_interaction,
        };
        let dispatch = send_push_to_device(
            &msg,
            &self.expo_push_client,
            self.push_via_relay,
            vapid_keys.as_ref(),
            &self.vapid_subject,
            self.enforce_web_push_allowlist,
            &self.webhook_ssrf_policy,
        )
        .await;

        delivery.set_provider(push_provider(&dispatch));
        delivery.set_failure_reason(push_failure_reason(&dispatch));
        if dispatch.device_gone {
            let _ = deactivate_gone_push_device(&self.pool, &device_token, None).await;
        }

        let sent = dispatch.accepted;
        let log_status = if sent { "Success" } else { "Error" };
        let status_message = clip_text(&dispatch.status_message, MAX_STATUS_MSG_LEN);
        let provider_id = dispatch.ticket_id.clone();

        let push_log_id = Uuid::new_v4();
        let mut wrote_push_log = false;
        if let Some(project_id) = about.project_id {
            if sqlx::query(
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
            .bind(push_log_id)
            .bind(project_id)
            .bind(clip_text(&title, 500))
            .bind(&body)
            .bind(device_type.map(|s| clip_text(s, 100)))
            .bind(device_name.map(|s| clip_text(s, 100)))
            .bind(log_status)
            .bind(&status_message)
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
            .await
            .is_ok()
            {
                wrote_push_log = true;
            }
        }

        // Enqueue Expo/Relay ticket for async receipt polling (`#14453` Findings 3 & 5).
        if sent {
            if let (Some(cache), Some(ticket_id)) = (&self.cache, provider_id.as_deref()) {
                let pending = PendingExpoPushReceipt {
                    ticket_id: ticket_id.to_owned(),
                    device_token: device_token.clone(),
                    push_log_id: wrote_push_log.then(|| push_log_id.to_string()),
                    user_on_call_log_timeline_id: about
                        .user_on_call_log_timeline_id
                        .map(|id| id.to_string()),
                    project_id: about.project_id.map(|id| id.to_string()),
                    user_id: about.user_id.map(|id| id.to_string()),
                    sent_at_ms: Utc::now().timestamp_millis(),
                    via_relay: dispatch.via_relay,
                    relay_url: dispatch.via_relay.then(|| self.push_relay_url.clone()),
                };
                let _ = enqueue_pending_expo_push_receipts(cache, &[pending]).await;
            }
            let _ = record_server_sending_outcome(
                &self.pool,
                &ServerSendingOutcome::success(ServerSendingChannel::Push),
            )
            .await;
        } else if dispatch.server_failure {
            let _ = record_server_sending_outcome(
                &self.pool,
                &ServerSendingOutcome::failure(
                    ServerSendingChannel::Push,
                    status_message.clone(),
                    dispatch.error_code.clone(),
                ),
            )
            .await;
        }

        if let Some(tid) = about.user_on_call_log_timeline_id {
            let tl_status = if sent { "Sent" } else { "Error" };
            let _ = self
                .record_send_result(tid, tl_status, &status_message)
                .await;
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
        let mut delivery = self.start_delivery(DeliveryChannel::WhatsApp, about);
        let outcome = self
            .send_whatsapp_measured(
                to_number,
                template_name,
                language,
                body_template,
                var_order,
                vars,
                rendered_preview,
                about,
                &mut delivery,
            )
            .await;
        delivery.end_as_sent(outcome.sent);
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_whatsapp_measured(
        &self,
        to_number: &str,
        template_name: &str,
        language: &str,
        body_template: &str,
        var_order: &[String],
        vars: &HashMap<String, String>,
        rendered_preview: &str,
        about: &NotificationAbout,
        delivery: &mut DeliveryDispatch,
    ) -> ChannelDeliveryOutcome {
        let cost_cents = self.costs.whatsapp_default_cents;
        let should_charge = self.billing_enabled;

        if let Some(pid) = about.project_id {
            match check_project_channel_gate_with_notice(
                &self.pool,
                pid,
                PaidMessagingChannel::WhatsApp,
                cost_cents,
                should_charge,
                self.mail_service.as_ref(),
                &self.public_base_url,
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
                    self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                        .await;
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
                    self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                        .await;
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Ok(ChannelGateOutcome::LowBalance { .. }) => {
                    let msg = PaidMessagingChannel::WhatsApp
                        .low_balance_message()
                        .to_string();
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
                    self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                        .await;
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
                        let _ = self.record_send_result(tid, "Error", &msg).await;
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
                        let _ = self.record_send_result(tid, "Error", &msg).await;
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
                    let _ = self.record_send_result(tid, "Error", &msg).await;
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

        delivery.set_provider(DeliveryProvider::MetaWhatsApp);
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
                let _ = record_server_sending_outcome(
                    &self.pool,
                    &ServerSendingOutcome::success(ServerSendingChannel::WhatsApp),
                )
                .await;
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = self.record_send_result(tid, "Sent", &msg).await;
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
                delivery.set_failure_reason(whatsapp_failure_reason(&err));
                let msg = clip_text(&err.to_string(), MAX_STATUS_MSG_LEN);
                let _ = record_server_sending_outcome(
                    &self.pool,
                    &ServerSendingOutcome::failure(
                        ServerSendingChannel::WhatsApp,
                        msg.clone(),
                        None,
                    ),
                )
                .await;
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
                    let _ = self.record_send_result(tid, "Error", &msg).await;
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
        let mut delivery = self.start_delivery(DeliveryChannel::Telegram, about);
        let outcome = self
            .send_telegram_measured(chat_id, message_text, parse_mode, about, &mut delivery)
            .await;
        delivery.end_as_sent(outcome.sent);
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_telegram_measured(
        &self,
        chat_id: &str,
        message_text: &str,
        parse_mode: Option<&str>,
        about: &NotificationAbout,
        delivery: &mut DeliveryDispatch,
    ) -> ChannelDeliveryOutcome {
        let cost_cents = self.costs.telegram_default_cents;
        // Matches Node `TelegramService.ts:373` (`if (shouldChargeForMessage && messageCostInUSDCents > 0)`):
        // Telegram is free by default unless a per-message cost is configured.
        let should_charge = self.billing_enabled && cost_cents > 0;

        if let Some(pid) = about.project_id {
            match check_project_channel_gate_with_notice(
                &self.pool,
                pid,
                PaidMessagingChannel::Telegram,
                cost_cents,
                should_charge,
                self.mail_service.as_ref(),
                &self.public_base_url,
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
                    self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                        .await;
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
                    self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                        .await;
                    return ChannelDeliveryOutcome {
                        sent: false,
                        log_status: "Error".to_string(),
                        status_message: msg,
                        provider_id: None,
                        cost_cents: 0,
                    };
                }
                Ok(ChannelGateOutcome::LowBalance { .. }) => {
                    let msg = PaidMessagingChannel::Telegram
                        .low_balance_message()
                        .to_string();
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
                    self.record_not_sent(delivery, about.user_on_call_log_timeline_id, &msg)
                        .await;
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
                        let _ = self.record_send_result(tid, "Error", &msg).await;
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
                        let _ = self.record_send_result(tid, "Error", &msg).await;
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
                    let _ = self.record_send_result(tid, "Error", &msg).await;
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

        delivery.set_provider(DeliveryProvider::TelegramBotApi);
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
                let _ = record_server_sending_outcome(
                    &self.pool,
                    &ServerSendingOutcome::success(ServerSendingChannel::Telegram),
                )
                .await;
                if let Some(tid) = about.user_on_call_log_timeline_id {
                    let _ = self.record_send_result(tid, "Sent", &msg).await;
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
                delivery.set_failure_reason(telegram_failure_reason(&err));
                let msg = clip_text(&err.to_string(), MAX_STATUS_MSG_LEN);
                let _ = record_server_sending_outcome(
                    &self.pool,
                    &ServerSendingOutcome::failure(
                        ServerSendingChannel::Telegram,
                        msg.clone(),
                        None,
                    ),
                )
                .await;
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
                    let _ = self.record_send_result(tid, "Error", &msg).await;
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
        self.send_webhook_on(
            DeliveryChannel::Webhook,
            webhook_url,
            secret,
            event_type,
            payload,
            about,
        )
        .await
    }

    /// [`Self::send_webhook`], counted for OneUptime Health > Delivery on `channel`: a
    /// person's webhook (`Webhook`, on its own endpoint, as the Node release's `WebhookService`
    /// counted it), or a custom channel's (`CustomChannel`, the server's own).
    #[allow(clippy::too_many_arguments)]
    pub async fn send_webhook_on(
        &self,
        channel: DeliveryChannel,
        webhook_url: &str,
        secret: Option<&str>,
        event_type: Option<&str>,
        payload: &Value,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        let (config, provider) = if channel == DeliveryChannel::Webhook {
            (DeliveryConfig::Project, DeliveryProvider::Webhook)
        } else {
            (DeliveryConfig::Server, DeliveryProvider::CustomChannel)
        };
        let mut delivery = self
            .start_delivery(channel, about)
            .via(provider)
            .on_settings(config);
        let outcome = self
            .send_webhook_measured(webhook_url, secret, event_type, payload, about)
            .await;
        delivery.end_as_sent(outcome.sent);
        outcome
    }

    /// [`Self::send_webhook_on`]'s send: what it says of the endpoint's answer is its status
    /// alone, which the Node release's `WebhookService` counted no reason for.
    async fn send_webhook_measured(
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

        // The log is read by everyone who reads the project's notification logs, and a webhook's
        // address is its credential: the log keeps its scheme and host alone, and an error that
        // quotes it says no more.
        let logged_url = mask_webhook_address(webhook_url);
        let logged_error = |error: &str| {
            clip_text(
                &mask_webhook_address_in(error, webhook_url),
                MAX_STATUS_MSG_LEN,
            )
        };
        let (sent, log_status, status_code, resp_body, attempts, status_message) = match res {
            Ok(delivery) => {
                let attempts_i32 = i32::try_from(delivery.attempts.max(1)).unwrap_or(1);
                let message = webhook_answer_message(&delivery).unwrap_or_else(|| {
                    logged_error(
                        delivery
                            .error
                            .as_deref()
                            .unwrap_or("Webhook delivery failed."),
                    )
                });
                (
                    delivery.delivered,
                    if delivery.delivered {
                        "Success"
                    } else {
                        "Error"
                    },
                    delivery.status_code.map(i32::from),
                    delivery.response_body.as_deref().map(|body| {
                        truncated_for_webhook_log(body, MAX_LOGGED_WEBHOOK_BODY_LENGTH)
                    }),
                    attempts_i32,
                    message,
                )
            }
            Err(err) => (false, "Error", None, None, 1, logged_error(&err)),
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
            .bind(clip_text(&logged_url, 500))
            .bind(truncated_for_webhook_log(
                &req_body,
                MAX_LOGGED_WEBHOOK_BODY_LENGTH,
            ))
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
            let _ = self
                .record_send_result(tid, tl_status, &status_message)
                .await;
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
        self.send_workspace_dm_with_blocks(
            workspace_type,
            target_channel_or_user,
            title,
            markdown_message,
            None,
            about,
        )
        .await
    }

    /// [`Self::send_workspace_dm`], sending pre-built Slack Block Kit / Microsoft Teams Adaptive
    /// Card payloads (such as approval buttons) when `dm_blocks` is provided, and keeping the sent
    /// message in `"WorkspaceLiveMessage"` when `dm_blocks.live_message_key` is set so later
    /// refreshes edit it in place.
    pub async fn send_workspace_dm_with_blocks(
        &self,
        workspace_type: &str,
        target_channel_or_user: &str,
        title: &str,
        markdown_message: &str,
        dm_blocks: Option<&WorkspaceDirectMessageBlocks>,
        about: &NotificationAbout,
    ) -> ChannelDeliveryOutcome {
        // A workspace the counts have no channel for is not counted (`getDeliveryChannel`).
        let channel = workspace_delivery_channel(workspace_type);
        // To one person, through the workspace's own service (`WorkspaceUserNotificationService`).
        let mut delivery = self
            .start_delivery(channel.unwrap_or(DeliveryChannel::Slack), about)
            .via(workspace_delivery_provider(workspace_type))
            .to_destination(DeliveryDestination::DirectMessage)
            .on_settings(DeliveryConfig::Project);
        let outcome = self
            .send_workspace_dm_measured(
                workspace_type,
                target_channel_or_user,
                title,
                markdown_message,
                dm_blocks,
                about,
                &mut delivery,
            )
            .await;
        if channel.is_some() {
            delivery.end_as_sent(outcome.sent);
        }
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_workspace_dm_measured(
        &self,
        workspace_type: &str,
        target_channel_or_user: &str,
        title: &str,
        markdown_message: &str,
        dm_blocks: Option<&WorkspaceDirectMessageBlocks>,
        about: &NotificationAbout,
        delivery: &mut DeliveryDispatch,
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

        let mut kept_dm_target: Option<(String, String, Option<String>, Option<String>)> = None;

        let send_res: Result<(Option<String>, String), String> = match workspace_type {
            "Slack" => {
                let token_row: Option<(String, Option<String>)> = sqlx::query_as(
                    r#"SELECT "authToken", "workspaceProjectId" FROM "WorkspaceProjectAuthToken"
                       WHERE "projectId" = $1 AND "workspaceType" = 'Slack'
                         AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC LIMIT 1"#,
                )
                .bind(project_id)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten();
                let workspace_project_id = token_row.as_ref().and_then(|(_, wpid)| wpid.clone());
                match self.decrypt_secret(token_row.map(|(tok, _)| tok)) {
                    Some(auth_token) => {
                        let empty_uploads = HashMap::new();
                        let (fallback_text, built) = match dm_blocks {
                            Some(custom) => (
                                custom.notification_text.as_str(),
                                BuiltSlackBlocks {
                                    blocks: custom.slack_blocks.clone(),
                                    blocks_without_images: custom.slack_blocks.clone(),
                                },
                            ),
                            None => (
                                markdown_message,
                                build_slack_blocks(
                                    &[SlackBlockInput::Markdown(markdown_message.to_string())],
                                    &empty_uploads,
                                    false,
                                ),
                            ),
                        };
                        match self
                            .slack_client
                            .chat_post_message(
                                &auth_token,
                                target_channel_or_user,
                                fallback_text,
                                &built,
                                None,
                            )
                            .await
                        {
                            Ok(res) => {
                                kept_dm_target = Some((
                                    res.channel.clone(),
                                    res.ts.clone(),
                                    workspace_project_id,
                                    None,
                                ));
                                Ok((
                                    Some(res.ts.clone()),
                                    format!("Slack message sent ({}).", res.ts),
                                ))
                            }
                            Err(e) => {
                                delivery.set_failure_reason(slack_failure_reason(&e));
                                Err(e.to_string())
                            }
                        }
                    }
                    None => Err("Slack workspace token is not configured.".to_string()),
                }
            }
            "MicrosoftTeams" => {
                let token_row: Option<(String, Value, Option<String>)> = sqlx::query_as(
                    r#"SELECT "authToken", "miscData", "workspaceProjectId" FROM "WorkspaceProjectAuthToken"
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
                    Some((raw_token, misc, workspace_project_id)) => {
                        let service_url = misc.get("serviceUrl").and_then(Value::as_str);
                        let tenant_id = misc
                            .get("tenantId")
                            .or_else(|| misc.get("microsoftTeamsTenantId"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        // The server's app, by the names its settings give it.
                        let app_id = self
                            .env
                            .get_non_empty("MICROSOFT_TEAMS_APP_CLIENT_ID")
                            .or_else(|| {
                                misc.get("botId")
                                    .or_else(|| misc.get("appId"))
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                            });
                        let app_secret =
                            self.env.get_non_empty("MICROSOFT_TEAMS_APP_CLIENT_SECRET");

                        // Fetch a real Bot Framework access token when app credentials + tenantId
                        // are configured (Node `MicrosoftTeams.getBotAccessToken`), falling back
                        // to decrypted `authToken` for direct-token / mock test setups.
                        let bot_token_res: Result<String, String> =
                            match (tenant_id, app_id.as_deref(), app_secret.as_deref()) {
                                (Some(tid), Some(cid), Some(csec)) => self
                                    .teams_client
                                    .get_bot_access_token(tid, cid, csec)
                                    .await
                                    .map_err(|e| e.to_string()),
                                _ => self.decrypt_secret(Some(raw_token)).ok_or_else(|| {
                                    "Microsoft Teams bot credentials are not configured."
                                        .to_string()
                                }),
                            };

                        match bot_token_res {
                            Ok(bot_token) => {
                                // Check for a captured personal chat conversationId on the user's
                                // WorkspaceUserAuthToken first; otherwise open one with createConversation.
                                let captured_conv_id: Option<String> =
                                    if let Some(uid) = about.user_id {
                                        sqlx::query_scalar::<_, Option<Value>>(
                                            r#"SELECT "miscData" FROM "WorkspaceUserAuthToken"
                                           WHERE "projectId" = $1
                                             AND "userId" = $2
                                             AND "workspaceType" = 'MicrosoftTeams'
                                             AND "deletedAt" IS NULL
                                           ORDER BY "createdAt" DESC LIMIT 1"#,
                                        )
                                        .bind(project_id)
                                        .bind(uid)
                                        .fetch_optional(&self.pool)
                                        .await
                                        .ok()
                                        .flatten()
                                        .flatten()
                                        .and_then(|um| {
                                            um.get("personalConversationId")
                                                .or_else(|| um.get("conversationId"))
                                                .and_then(Value::as_str)
                                                .map(str::trim)
                                                .filter(|s| !s.is_empty())
                                                .map(str::to_owned)
                                        })
                                    } else {
                                        None
                                    };

                                let conversation_id_res: Result<String, String> =
                                    if let Some(conv) = captured_conv_id {
                                        Ok(conv)
                                    } else if let (Some(tid), Some(bid)) =
                                        (tenant_id, app_id.as_deref())
                                    {
                                        let bot_member_id = if bid.starts_with("28:") {
                                            bid.to_owned()
                                        } else {
                                            format!("28:{bid}")
                                        };
                                        self.teams_client
                                            .create_personal_conversation(
                                                service_url,
                                                &bot_token,
                                                &bot_member_id,
                                                target_channel_or_user,
                                                tid,
                                            )
                                            .await
                                            .map_err(|e| e.to_string())
                                    } else {
                                        Ok(target_channel_or_user.to_owned())
                                    };

                                match conversation_id_res {
                                    Ok(conv_id) => match dm_blocks {
                                        Some(custom) => {
                                            match self.teams_client.service_url_of(service_url) {
                                                Ok(resolved_url) => match self
                                                    .teams_client
                                                    .send_card(
                                                        &resolved_url,
                                                        &conv_id,
                                                        &bot_token,
                                                        &custom.teams_card,
                                                        Some(&custom.notification_text),
                                                    )
                                                    .await
                                                {
                                                    Ok(activity_id) => {
                                                        kept_dm_target = Some((
                                                            conv_id.clone(),
                                                            activity_id.clone(),
                                                            workspace_project_id,
                                                            Some(resolved_url),
                                                        ));
                                                        Ok((
                                                        Some(activity_id.clone()),
                                                        format!(
                                                            "Microsoft Teams message sent ({activity_id})."
                                                        ),
                                                    ))
                                                    }
                                                    Err(e) => Err(e.to_string()),
                                                },
                                                Err(e) => Err(e.to_string()),
                                            }
                                        }
                                        None => self
                                            .teams_client
                                            .send_proactive_card(
                                                service_url,
                                                &conv_id,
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
                                            .map_err(|e| e.to_string()),
                                    },
                                    Err(err) => Err(err),
                                }
                            }
                            Err(err) => Err(err),
                        }
                    }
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
                        // Node's MattermostConnection stores `{serverUrl, accessToken, teamId, botUserId}`
                        // as JSON inside `authToken`; fall back to plain token + `miscData` if not JSON.
                        let decrypted = self.decrypt_secret(Some(raw_token));
                        let parsed_conn = decrypted
                            .as_deref()
                            .and_then(|s| serde_json::from_str::<Value>(s.trim()).ok())
                            .filter(|v| v.is_object());

                        let access_token = parsed_conn
                            .as_ref()
                            .and_then(|c| c.get("accessToken").and_then(Value::as_str))
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .or(decrypted);
                        let server_url = parsed_conn
                            .as_ref()
                            .and_then(|c| c.get("serverUrl").and_then(Value::as_str))
                            .or_else(|| {
                                misc.get("serverUrl")
                                    .or_else(|| misc.get("mattermostServerUrl"))
                                    .and_then(Value::as_str)
                            })
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        let mut bot_user_id = parsed_conn
                            .as_ref()
                            .and_then(|c| c.get("botUserId").and_then(Value::as_str))
                            .or_else(|| misc.get("botUserId").and_then(Value::as_str))
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);

                        match (access_token, server_url) {
                            (Some(token), Some(base_url)) => {
                                let base = base_url.trim_end_matches('/');
                                // The server's address is checked once, and every request of
                                // the send goes to the address checked.
                                match self.pinned_client_for(base).await {
                                    Err(err) => {
                                        Err(format!("Mattermost server URL refused: {err}"))
                                    }
                                    Ok(http_client) => {
                                        // Resolve botUserId via `/api/v4/users/me` if not stored.
                                        if bot_user_id.is_none() {
                                            if let Ok(resp) = http_client
                                                .get(format!("{base}/api/v4/users/me"))
                                                .bearer_auth(&token)
                                                .send()
                                                .await
                                            {
                                                if resp.status().is_success() {
                                                    if let Ok(me) = resp.json::<Value>().await {
                                                        bot_user_id = me
                                                            .get("id")
                                                            .and_then(Value::as_str)
                                                            .map(str::to_owned);
                                                    }
                                                }
                                            }
                                        }

                                        // Open a direct message channel `[botUserId, targetUserId]`
                                        // via `POST /api/v4/channels/direct` (#14450 Finding 3).
                                        let channel_id_res: Result<String, String> = if let Some(
                                            ref bot_uid,
                                        ) =
                                            bot_user_id
                                        {
                                            match http_client
                                                .post(format!("{base}/api/v4/channels/direct"))
                                                .bearer_auth(&token)
                                                .json(&json!([bot_uid, target_channel_or_user]))
                                                .send()
                                                .await
                                            {
                                                Ok(resp) if resp.status().is_success() => {
                                                    let body: Value = resp
                                                        .json()
                                                        .await
                                                        .unwrap_or_else(|_| json!({}));
                                                    body.get("id")
                                                        .and_then(Value::as_str)
                                                        .filter(|s| !s.is_empty())
                                                        .map(str::to_owned)
                                                        .ok_or_else(|| {
                                                            "Mattermost direct channel response missing id."
                                                                .to_string()
                                                        })
                                                }
                                                Ok(resp) => Err(format!(
                                                "Mattermost direct channel API returned HTTP {}",
                                                resp.status()
                                            )),
                                                Err(err) => Err(err.to_string()),
                                            }
                                        } else {
                                            Ok(target_channel_or_user.to_owned())
                                        };

                                        match channel_id_res {
                                            Ok(channel_id) => {
                                                let post_url = format!("{base}/api/v4/posts");
                                                match http_client
                                                    .post(&post_url)
                                                    .bearer_auth(&token)
                                                    .json(&json!({
                                                        "channel_id": channel_id,
                                                        "message": markdown_message,
                                                    }))
                                                    .send()
                                                    .await
                                                {
                                                    Ok(resp) if resp.status().is_success() => {
                                                        let body: Value = resp
                                                            .json()
                                                            .await
                                                            .unwrap_or_else(|_| json!({}));
                                                        let pid = body
                                                            .get("id")
                                                            .and_then(Value::as_str)
                                                            .map(str::to_owned);
                                                        Ok((
                                                            pid,
                                                            "Mattermost message sent.".to_string(),
                                                        ))
                                                    }
                                                    Ok(resp) => Err(format!(
                                                        "Mattermost API returned HTTP {}",
                                                        resp.status()
                                                    )),
                                                    Err(err) => Err(err.to_string()),
                                                }
                                            }
                                            Err(err) => Err(err),
                                        }
                                    }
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

        // Keep sent interactive Slack / Microsoft Teams DMs in `WorkspaceLiveMessage` so
        // `refresh_playbook_approvals` edits every DM copy in place once someone decides
        // (`WorkspaceSecurityPlaybookApprovalMessages.keepDirectMessage`).
        if sent {
            if let (Some(custom), Some((channel_id, message_id, workspace_project_id, svc_url))) =
                (dm_blocks, kept_dm_target)
            {
                if let (Some(message_key), Some(content_hash)) = (
                    custom.live_message_key.as_deref(),
                    custom.content_hash.as_deref(),
                ) {
                    if !channel_id.is_empty()
                        && !message_id.is_empty()
                        && channel_id.len() <= 500
                        && message_id.len() <= 500
                    {
                        let mut data = Map::new();
                        data.insert("language".to_owned(), Value::String("en".to_owned()));
                        if let Some(uid) = about.user_id {
                            data.insert(
                                "directMessageUserId".to_owned(),
                                Value::String(uid.to_string()),
                            );
                        }
                        if let Some(wpid) = workspace_project_id.filter(|s| !s.is_empty()) {
                            data.insert("workspaceProjectId".to_owned(), Value::String(wpid));
                        }
                        if let Some(svc) = svc_url.filter(|s| !s.is_empty()) {
                            data.insert("serviceUrl".to_owned(), Value::String(svc));
                        }
                        let destination_type = if workspace_type == "MicrosoftTeams" {
                            "Chat"
                        } else {
                            "Channel"
                        };
                        if let Err(error) = sqlx::query(
                            r#"INSERT INTO "WorkspaceLiveMessage"
                                   ("_id", "projectId", "workspaceType", "messageKey",
                                    "destinationType", "channelId", "channelName", "teamId",
                                    "messageId", "contentHash", "messageData",
                                    "createdAt", "updatedAt", "version")
                               VALUES ($1, $2, $3, $4, $5, $6, '', NULL, $7, $8, $9, NOW(), NOW(), 1)"#,
                        )
                        .bind(Uuid::new_v4())
                        .bind(project_id)
                        .bind(workspace_type)
                        .bind(message_key)
                        .bind(destination_type)
                        .bind(&channel_id)
                        .bind(&message_id)
                        .bind(content_hash)
                        .bind(Value::Object(data))
                        .execute(&self.pool)
                        .await
                        {
                            tracing::error!(
                                %project_id,
                                workspace_type,
                                message_key,
                                error = %error,
                                "A playbook step's approval DM was sent, but OneUptime could not keep it in WorkspaceLiveMessage."
                            );
                        }
                    }
                }
            }
        }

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
            let _ = self
                .record_send_result(tid, tl_status, &status_message)
                .await;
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

/// Interactive Slack / Microsoft Teams direct message payload (e.g. playbook step approval buttons).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceDirectMessageBlocks {
    /// Slack Block Kit JSON blocks.
    pub slack_blocks: Vec<Value>,
    /// Microsoft Teams Adaptive Card JSON.
    pub teams_card: Value,
    /// Fallback / notification preview text.
    pub notification_text: String,
    /// Optional `WorkspaceLiveMessage.messageKey` to persist the sent DM for in-place refresh.
    pub live_message_key: Option<String>,
    /// Optional `WorkspaceLiveMessage.contentHash` stored with the kept DM.
    pub content_hash: Option<String>,
}

/// Extra delivery options for [`UserNotificationService::send_user_notification_with_options`].
#[derive(Debug, Clone, Default)]
pub struct UserNotificationDeliveryOptions {
    /// Never hold emails back for a rollup (`forceImmediate`).
    pub at_once: bool,
    /// File attachments on every sent email.
    pub attachments: Vec<EmailFileAttachment>,
    /// Optional interactive Slack & Microsoft Teams direct-message card payload.
    pub workspace_dm_blocks: Option<WorkspaceDirectMessageBlocks>,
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
        self.send_user_notification_with_options(req, &UserNotificationDeliveryOptions::default())
            .await
    }

    /// [`Self::send_user_notification`], with `attachments` on each of its
    /// emails. An email with an attachment is sent at once, never held back
    /// for a rollup, whose rows have no room for a file (Node's
    /// `NEVER_ROLLED_UP_EVENT_TYPES` keeps a cost report, which carries its
    /// figures as a CSV, out of rollups for that reason).
    pub async fn send_user_notification_with_attachments(
        &self,
        req: &SendUserNotificationRequest,
        attachments: &[EmailFileAttachment],
    ) -> Result<SendUserNotificationSummary, sqlx::Error> {
        self.send_user_notification_with_options(
            req,
            &UserNotificationDeliveryOptions {
                attachments: attachments.to_vec(),
                ..UserNotificationDeliveryOptions::default()
            },
        )
        .await
    }

    /// [`Self::send_user_notification`], sent at once: its emails are never held back for a
    /// rollup, nor counted towards one (Node's `forceImmediate`) - for a message that is urgent
    /// although its event type can be rolled up, such as a critical security case's, or a
    /// deadline's.
    pub async fn send_user_notification_at_once(
        &self,
        req: &SendUserNotificationRequest,
    ) -> Result<SendUserNotificationSummary, sqlx::Error> {
        self.send_user_notification_with_options(
            req,
            &UserNotificationDeliveryOptions {
                at_once: true,
                ..UserNotificationDeliveryOptions::default()
            },
        )
        .await
    }

    /// [`Self::send_user_notification`] with full delivery options (rollup bypass, attachments,
    /// browser push `tag`/`requireInteraction`, and interactive Slack/Teams DM blocks).
    pub async fn send_user_notification_with_options(
        &self,
        req: &SendUserNotificationRequest,
        options: &UserNotificationDeliveryOptions,
    ) -> Result<SendUserNotificationSummary, sqlx::Error> {
        self.send_user_notification_as(req, options).await
    }

    async fn send_user_notification_as(
        &self,
        req: &SendUserNotificationRequest,
        options: &UserNotificationDeliveryOptions,
    ) -> Result<SendUserNotificationSummary, sqlx::Error> {
        let attachments = options.attachments.as_slice();
        let at_once = options.at_once;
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

        // 1. Email (with EmailRollupWriter burst bundling for eligible owner notices, #14422 Finding 4)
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

                if !at_once
                    && attachments.is_empty()
                    && record_or_defer_owner_email(
                        pool,
                        req.project_id,
                        req.user_id,
                        &to_email,
                        &req.event_type,
                        &env,
                        Utc::now(),
                    )
                    .await
                        == EmailRollupDecision::DeferredToRollup
                {
                    record_outcome(&ChannelDeliveryOutcome {
                        sent: true,
                        log_status: "Deferred".to_string(),
                        status_message: "Deferred to email rollup.".to_string(),
                        provider_id: None,
                        cost_cents: 0,
                    });
                    continue;
                }

                let out = self
                    .dispatcher
                    .send_email_with_attachments(&to_email, env, attachments.to_vec(), &about, None)
                    .await;
                record_outcome(&out);
            }
        }

        // 2. SMS (shortened via GSM-7 NotificationSms to keep long owner texts within SMS budget, #14422 Finding 4)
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
            let fitted_sms = fit_notification_sms_for_sending(&req.sms_message);
            for phone in phones {
                let out = self.dispatcher.send_sms(&phone, &fitted_sms, &about).await;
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

        // 4. Push (never Critical for UserNotificationSetting; DND bypass is exclusive to on-call paging;
        //    includes entityType / entityId / projectId in data for mobile/web navigation, #14422 Finding 2)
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
            let push_data = derive_push_entity_data(req, &about);
            let push_presentation = PushPresentation::from_email_vars(&req.email_envelope.vars);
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
                    data: push_data.clone(),
                };
                let out = self
                    .dispatcher
                    .send_push_with_presentation(
                        target,
                        Some(&device_type),
                        device_name.as_deref(),
                        &about,
                        &push_presentation,
                    )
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
                        .send_workspace_dm_with_blocks(
                            "Slack",
                            &slack_uid,
                            &req.push_title,
                            &md,
                            options.workspace_dm_blocks.as_ref(),
                            &about,
                        )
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
                        .send_workspace_dm_with_blocks(
                            "MicrosoftTeams",
                            &teams_uid,
                            &req.push_title,
                            &md,
                            options.workspace_dm_blocks.as_ref(),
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
            let record = load_personal_webhook_record(pool, &about).await;
            let policy_id_str = about.on_call_duty_policy_id.map(|id| id.to_string());
            let rule_id_str = about
                .on_call_duty_policy_escalation_rule_id
                .map(|id| id.to_string());
            let mut payload = build_personal_webhook_payload(
                &req.event_type,
                Utc::now(),
                &req.project_id.to_string(),
                &req.user_id.to_string(),
                record.as_ref(),
                policy_id_str.as_deref(),
                rule_id_str.as_deref(),
                Some(&req.email_envelope.subject),
                Some(&req.sms_message),
            );
            if let (Some(case_id), Some(fields)) = (about.security_case_id, payload.as_object_mut())
            {
                fields.insert(
                    "securityCaseId".to_string(),
                    Value::String(case_id.to_string()),
                );
            }
            for (stored_url, raw_secret) in webhooks {
                // The address is kept encrypted at rest, as the secret is.
                let Some(url) = self.dispatcher.decrypt_secret(Some(stored_url)) else {
                    tracing::error!(
                        user_id = %req.user_id,
                        project_id = %req.project_id,
                        "A webhook notification method was not sent to: its address cannot be read with this server's ENCRYPTION_SECRET."
                    );
                    continue;
                };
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

        // 9. Custom Notification Channels (server-scoped, HTTP + MQTT, v1 payload, deliveryHealth;
        //    NEVER writes the channel's private URL into project-visible WebhookLog — #14456 F1/F2)
        //    Nothing while custom channels are not active (Node's `getChannelsThatAreOn`,
        //    which reads none then).
        if allow_non_chat
            && setting
                .try_get::<bool, _>("alertByCustomChannel")
                .unwrap_or(false)
            && self.dispatcher.custom_channels_are_active()
        {
            let rows = match sqlx::query(
                r#"SELECT "_id", "name", "webhookUrl", "secret", "transport", "deliveryHealth",
                          "mqttBrokerUrl", "mqttTopicTemplate", "mqttQos", "mqttRetain",
                          "mqttClientIdPrefix", "mqttUsername", "mqttPassword",
                          "mqttCaCertPem", "mqttClientCertPem", "mqttClientKeyPem"
                   FROM "CustomNotificationChannel"
                   WHERE "isEnabled" = TRUE
                     AND "deletedAt" IS NULL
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
            if !rows.is_empty() {
                let project_name: String = sqlx::query_scalar(
                    r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(req.project_id)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
                let user_row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                    r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(req.user_id)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten();
                let person = CustomChannelPerson {
                    id: req.user_id.to_string(),
                    name: user_row
                        .as_ref()
                        .and_then(|r| r.0.clone())
                        .unwrap_or_default(),
                    email: user_row
                        .as_ref()
                        .and_then(|r| r.1.clone())
                        .unwrap_or_default(),
                };
                for row in rows {
                    let Ok(cid) = row.try_get::<Uuid, _>("_id") else {
                        continue;
                    };
                    let cfg = self.dispatcher.custom_channel_config_from_row(cid, &row);
                    let payload = build_custom_channel_notification_payload(
                        &CustomChannelNotificationInput {
                            sent_at: Utc::now(),
                            channel: CustomChannelReference {
                                id: cid.to_string(),
                                name: cfg.name.clone(),
                            },
                            title: req.push_title.clone(),
                            message: req.push_body.clone(),
                            project: Some(CustomChannelReference {
                                id: req.project_id.to_string(),
                                name: project_name.clone(),
                            }),
                            user: person.clone(),
                            notification_type: req.event_type.clone(),
                            url: req.push_url.clone(),
                        },
                    );
                    // A custom channel is the server's own (`CustomNotificationChannelDeliveryService`).
                    let mut dispatch = DeliveryDispatch::start(DeliveryChannel::CustomChannel)
                        .via(DeliveryProvider::CustomChannel)
                        .to_custom_channel(CustomChannelIdentity::of(
                            cid.to_string(),
                            Some(cfg.name.as_str()),
                        ))
                        .for_project(Some(req.project_id));
                    let delivery = send_custom_channel(
                        &self.dispatcher.webhook_ssrf_policy,
                        &cfg,
                        "notification",
                        &payload,
                        None,
                    )
                    .await;
                    dispatch.end_as_sent(delivery.delivered);
                    record_custom_channel_health(
                        pool,
                        cid,
                        cfg.delivery_health.as_ref(),
                        &delivery,
                        Utc::now(),
                    )
                    .await;
                    let out = ChannelDeliveryOutcome {
                        sent: delivery.delivered,
                        log_status: if delivery.delivered {
                            "Success".to_string()
                        } else {
                            "Error".to_string()
                        },
                        status_message: delivery.status_message,
                        provider_id: delivery.mqtt_topic,
                        cost_cents: 0,
                    };
                    record_outcome(&out);
                }
            }
        }

        Ok(summary)
    }

    /// Ensures `user_id` has a `"UserNotificationSetting"` row for `event_type` with
    /// `alertByEmail = TRUE` (used by `ResourceOwnersAdded` and `ExceptionAssignmentNotifications`
    /// so new product switches start with email enabled until the user changes them).
    pub async fn ensure_default_email_notification_setting(
        pool: &PgPool,
        project_id: Uuid,
        user_id: Uuid,
        event_type: &str,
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
                      TRUE, FALSE, FALSE, FALSE,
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
        .bind(event_type)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Dispatches an exception-assigned notification respecting the recipient's
    /// `EVENT_EXCEPTION_ASSIGNED` channel preferences (`#14422` Finding 3):
    /// - Skips self-assignment (`assigned_by_user_id == Some(recipient_user_id)`).
    /// - Verifies the recipient is an active `TeamMember` of `project_id`.
    /// - Builds the valid dashboard link `{base_url}/dashboard/{project_id}/exceptions/{exception_id}`.
    /// - Ensures a default email setting exists if the user has not customized one yet.
    pub async fn send_exception_assigned_notification(
        &self,
        notice: &ExceptionAssignmentNotice<'_>,
    ) -> Result<SendUserNotificationSummary, sqlx::Error> {
        if notice.assigned_by_user_id == Some(notice.recipient_user_id) {
            return Ok(SendUserNotificationSummary::default());
        }
        let pool = self.dispatcher.pool();
        Self::ensure_default_email_notification_setting(
            pool,
            notice.project_id,
            notice.recipient_user_id,
            EVENT_EXCEPTION_ASSIGNED,
        )
        .await?;

        let base = self.dispatcher.public_base_url().trim_end_matches('/');
        let exception_link = format!(
            "{base}/dashboard/{}/exceptions/{}",
            notice.project_id, notice.exception_id
        );
        let title = if notice.exception_type.trim().is_empty() {
            "Exception"
        } else {
            notice.exception_type.trim()
        };
        let message = notice.exception_message.trim();
        let service_name = notice.service_name.unwrap_or("Unknown service").trim();
        let assigned_by = notice.assigned_by_name.unwrap_or("A team member").trim();
        let subject = format!("[OneUptime] Exception assigned to you: {title}");
        let summary_line = if message.is_empty() {
            format!("{assigned_by} assigned exception \"{title}\" ({service_name}) to you.")
        } else {
            format!(
                "{assigned_by} assigned exception \"{title}: {message}\" ({service_name}) to you."
            )
        };

        let mut vars = Map::new();
        vars.insert("subject".to_owned(), Value::String(subject.clone()));
        vars.insert("title".to_owned(), Value::String(title.to_owned()));
        let email_markdown = format!("{summary_line}\n\n[View Exception]({exception_link})");
        vars.insert(
            "message".to_owned(),
            Value::String(ou_markdown::email::render_email_markdown(&email_markdown)),
        );
        vars.insert(
            "serviceName".to_owned(),
            Value::String(service_name.to_owned()),
        );
        vars.insert("exceptionType".to_owned(), Value::String(title.to_owned()));
        vars.insert(
            "exceptionMessage".to_owned(),
            Value::String(message.to_owned()),
        );
        vars.insert(
            "assignedBy".to_owned(),
            Value::String(assigned_by.to_owned()),
        );
        vars.insert(
            "exceptionViewLink".to_owned(),
            Value::String(exception_link.clone()),
        );
        vars.insert("ctaUrl".to_owned(), Value::String(exception_link.clone()));
        vars.insert(
            "ctaText".to_owned(),
            Value::String("View Exception".to_owned()),
        );
        vars.insert(
            "pushEntityType".to_owned(),
            Value::String("ExceptionInstance".to_owned()),
        );
        vars.insert(
            "pushEntityId".to_owned(),
            Value::String(notice.exception_id.to_string()),
        );

        let sms_message = format!("OneUptime: {summary_line} {exception_link}");
        let req = SendUserNotificationRequest {
            project_id: notice.project_id,
            user_id: notice.recipient_user_id,
            event_type: EVENT_EXCEPTION_ASSIGNED.to_owned(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject,
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_owned()),
                vars,
                body: None,
                language: None,
            },
            sms_message: sms_message.clone(),
            call_message: summary_line.clone(),
            push_title: format!("Exception assigned: {title}"),
            push_body: summary_line,
            push_url: Some(exception_link),
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(notice.project_id),
                user_id: Some(notice.recipient_user_id),
                ..NotificationAbout::default()
            },
        };
        self.send_user_notification(&req).await
    }
}

/// Parameters for [`UserNotificationService::send_exception_assigned_notification`] (`#14422` Finding 3).
#[derive(Debug, Clone)]
pub struct ExceptionAssignmentNotice<'a> {
    pub project_id: Uuid,
    pub exception_id: Uuid,
    pub recipient_user_id: Uuid,
    pub assigned_by_user_id: Option<Uuid>,
    pub assigned_by_name: Option<&'a str>,
    pub exception_type: &'a str,
    pub exception_message: &'a str,
    pub service_name: Option<&'a str>,
}

/// Derives push notification navigation metadata (`entityType`, `entityId`, `projectId`)
/// from `req.email_envelope.vars` or `about` (`#14422` Finding 2).
fn derive_push_entity_data(
    req: &SendUserNotificationRequest,
    about: &NotificationAbout,
) -> BTreeMap<String, String> {
    // A push written as Node's `PushNotificationUtil` wrote it carries its own data
    // (`crate::owner_words::PUSH_DATA_VAR`), sent as it is.
    if let Some(Value::Object(own)) = req
        .email_envelope
        .vars
        .get(crate::owner_words::PUSH_DATA_VAR)
    {
        return own
            .iter()
            .filter_map(|(key, value)| value.as_str().map(|value| (key.clone(), value.to_owned())))
            .collect();
    }
    let mut data = BTreeMap::new();
    data.insert("projectId".to_owned(), req.project_id.to_string());
    if let (Some(et), Some(eid)) = (
        req.email_envelope
            .vars
            .get("pushEntityType")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty()),
        req.email_envelope
            .vars
            .get("pushEntityId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty()),
    ) {
        data.insert("entityType".to_owned(), et.to_owned());
        data.insert("entityId".to_owned(), eid.to_owned());
        return data;
    }
    if let Some(id) = about.incident_id {
        data.insert("entityType".to_owned(), "Incident".to_owned());
        data.insert("entityId".to_owned(), id.to_string());
    } else if let Some(id) = about.alert_id {
        data.insert("entityType".to_owned(), "Alert".to_owned());
        data.insert("entityId".to_owned(), id.to_string());
    } else if let Some(id) = about.incident_episode_id {
        data.insert("entityType".to_owned(), "IncidentEpisode".to_owned());
        data.insert("entityId".to_owned(), id.to_string());
    } else if let Some(id) = about.alert_episode_id {
        data.insert("entityType".to_owned(), "AlertEpisode".to_owned());
        data.insert("entityId".to_owned(), id.to_string());
    } else if let Some(id) = about.scheduled_maintenance_id {
        data.insert("entityType".to_owned(), "ScheduledMaintenance".to_owned());
        data.insert("entityId".to_owned(), id.to_string());
    } else if let Some(id) = about.monitor_id {
        data.insert("entityType".to_owned(), "Monitor".to_owned());
        data.insert("entityId".to_owned(), id.to_string());
    } else if let Some(id) = about.status_page_announcement_id {
        data.insert("entityType".to_owned(), "StatusPageAnnouncement".to_owned());
        data.insert("entityId".to_owned(), id.to_string());
    } else if let Some(id) = about.status_page_id {
        data.insert("entityType".to_owned(), "StatusPage".to_owned());
        data.insert("entityId".to_owned(), id.to_string());
    }
    data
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

async fn load_personal_webhook_record(
    pool: &PgPool,
    about: &NotificationAbout,
) -> Option<PersonalWebhookRecord> {
    if let Some(inc_id) = about.incident_id {
        if let Ok(Some(row)) = sqlx::query(
            r#"SELECT i."title", i."description", i."incidentNumber",
                      i."incidentNumberWithPrefix",
                      sev."name" AS "severityName",
                      st."name" AS "stateName"
               FROM "Incident" i
               LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId"
               LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId"
               WHERE i."_id" = $1 AND i."deletedAt" IS NULL"#,
        )
        .bind(inc_id)
        .fetch_optional(pool)
        .await
        {
            return Some(PersonalWebhookRecord::Incident {
                id: inc_id.to_string(),
                title: row
                    .try_get::<Option<String>, _>("title")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                description: row
                    .try_get::<Option<String>, _>("description")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                number: row
                    .try_get::<Option<i32>, _>("incidentNumber")
                    .ok()
                    .flatten()
                    .map(i64::from),
                number_with_prefix: row
                    .try_get::<Option<String>, _>("incidentNumberWithPrefix")
                    .ok()
                    .flatten(),
                severity: row
                    .try_get::<Option<String>, _>("severityName")
                    .ok()
                    .flatten(),
                state: row.try_get::<Option<String>, _>("stateName").ok().flatten(),
            });
        }
    }
    if let Some(alert_id) = about.alert_id {
        if let Ok(Some(row)) = sqlx::query(
            r#"SELECT a."title", a."description", a."alertNumber",
                      a."alertNumberWithPrefix",
                      sev."name" AS "severityName",
                      st."name" AS "stateName"
               FROM "Alert" a
               LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId"
               LEFT JOIN "AlertState" st ON st."_id" = a."currentAlertStateId"
               WHERE a."_id" = $1 AND a."deletedAt" IS NULL"#,
        )
        .bind(alert_id)
        .fetch_optional(pool)
        .await
        {
            return Some(PersonalWebhookRecord::Alert {
                id: alert_id.to_string(),
                title: row
                    .try_get::<Option<String>, _>("title")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                description: row
                    .try_get::<Option<String>, _>("description")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                number: row
                    .try_get::<Option<i32>, _>("alertNumber")
                    .ok()
                    .flatten()
                    .map(i64::from),
                number_with_prefix: row
                    .try_get::<Option<String>, _>("alertNumberWithPrefix")
                    .ok()
                    .flatten(),
                severity: row
                    .try_get::<Option<String>, _>("severityName")
                    .ok()
                    .flatten(),
                state: row.try_get::<Option<String>, _>("stateName").ok().flatten(),
            });
        }
    }
    if let Some(ep_id) = about.incident_episode_id {
        if let Ok(Some(row)) = sqlx::query(
            r#"SELECT e."title", e."description", e."episodeNumber",
                      e."episodeNumberWithPrefix",
                      sev."name" AS "severityName",
                      st."name" AS "stateName"
               FROM "IncidentEpisode" e
               LEFT JOIN "IncidentSeverity" sev ON sev."_id" = e."incidentSeverityId"
               LEFT JOIN "IncidentState" st ON st."_id" = e."currentIncidentStateId"
               WHERE e."_id" = $1 AND e."deletedAt" IS NULL"#,
        )
        .bind(ep_id)
        .fetch_optional(pool)
        .await
        {
            return Some(PersonalWebhookRecord::IncidentEpisode {
                id: ep_id.to_string(),
                title: row
                    .try_get::<Option<String>, _>("title")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                description: row
                    .try_get::<Option<String>, _>("description")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                number: row
                    .try_get::<Option<i32>, _>("episodeNumber")
                    .ok()
                    .flatten()
                    .map(i64::from),
                number_with_prefix: row
                    .try_get::<Option<String>, _>("episodeNumberWithPrefix")
                    .ok()
                    .flatten(),
                severity: row
                    .try_get::<Option<String>, _>("severityName")
                    .ok()
                    .flatten(),
                state: row.try_get::<Option<String>, _>("stateName").ok().flatten(),
            });
        }
    }
    if let Some(ep_id) = about.alert_episode_id {
        if let Ok(Some(row)) = sqlx::query(
            r#"SELECT e."title", e."description", e."episodeNumber",
                      e."episodeNumberWithPrefix",
                      sev."name" AS "severityName",
                      st."name" AS "stateName"
               FROM "AlertEpisode" e
               LEFT JOIN "AlertSeverity" sev ON sev."_id" = e."alertSeverityId"
               LEFT JOIN "AlertState" st ON st."_id" = e."currentAlertStateId"
               WHERE e."_id" = $1 AND e."deletedAt" IS NULL"#,
        )
        .bind(ep_id)
        .fetch_optional(pool)
        .await
        {
            return Some(PersonalWebhookRecord::AlertEpisode {
                id: ep_id.to_string(),
                title: row
                    .try_get::<Option<String>, _>("title")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                description: row
                    .try_get::<Option<String>, _>("description")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                number: row
                    .try_get::<Option<i32>, _>("episodeNumber")
                    .ok()
                    .flatten()
                    .map(i64::from),
                number_with_prefix: row
                    .try_get::<Option<String>, _>("episodeNumberWithPrefix")
                    .ok()
                    .flatten(),
                severity: row
                    .try_get::<Option<String>, _>("severityName")
                    .ok()
                    .flatten(),
                state: row.try_get::<Option<String>, _>("stateName").ok().flatten(),
            });
        }
    }
    None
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
