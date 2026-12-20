//! Postgres-backed and pluggable stores for notification router routes (`#13923`, `#13924`):
//! `ProjectCallSMSConfig`, `SmsLog`, `CallLog`, `WorkspaceNotificationLog`,
//! `IncomingCallPolicy` phone-number management, `User` / `UserPush` lookups for
//! `/server-test/*` and `/subscriber-notification-preview/*`, and status-page subscriber
//! preview queries.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::on_call_run_feed::{OnCallRunFeedNews, OnCallRunFeedRelay};
use ou_db_pg::{
    find_table, DatabaseRequestType, DbError, InteractionProps, PgRow, PgService, UpdateBy,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::email_log::clip_text;
use crate::email_settings::js_text;
use crate::notification_records::{
    record_keypad_answer, record_provider_report, KeypadAnswer,
    KEYPAD_ACKNOWLEDGEMENT_MOVES_ON_FROM, PROVIDER_REPORT_MOVES_ON_FROM,
};
use crate::on_call_answers::OnCallKeypadAnswersRelay;
use crate::push_support::{
    deactivate_gone_push_device, load_or_create_vapid_keys_via_service, VapidKeyPair,
};
use crate::router::EmailEventSecrets;
use crate::sending_health::{
    record_project_sending_outcome, record_server_sending_outcome, ProjectSendingOutcome,
    ServerSendingChannel, ServerSendingOutcome,
};
use crate::telegram_updates::{
    is_valid_verification_token_shape, is_verification_token_expired,
    mint_unusable_verification_value, TelegramVerificationOutcome,
};
use crate::telephony_config::{load_server_telephony_config_via_service, ServerTelephonyConfig};
use crate::twilio_numbers::{listed_numbers, TwilioNumbers, TwilioUse};
use crate::user_notification_rule_defaults::{
    add_default_notification_rules_for_verified_method, VerifiedNotificationMethod,
};

/// A project's saved `ProjectCallSMSConfig` row read as root for sending or webhook verification.
#[derive(Debug, Clone)]
pub struct ProjectCallSmsConfigRecord {
    pub id: String,
    pub project_id: String,
    pub provider_type: Option<String>,
    pub twilio_account_sid: Option<String>,
    pub twilio_auth_token: Option<String>,
    pub twilio_primary_phone_number: Option<String>,
    pub twilio_call_voice: Option<String>,
    pub provider_config: Option<Value>,
    pub provider_secrets: Option<String>,
}

/// A project's call and SMS configuration being tested, with the numbers a test may go out from.
#[derive(Debug, Clone)]
pub struct TestedCallSmsConfig {
    pub record: ProjectCallSmsConfigRecord,
    pub numbers: TwilioNumbers,
}

/// Fields written to `SmsLog` when an SMS is sent through `/sms/send`.
#[derive(Debug, Clone, Default)]
pub struct NewSmsLog {
    pub project_id: Option<String>,
    pub to_number: String,
    pub from_number: Option<String>,
    pub sms_text: String,
    pub status: String,
    pub status_message: Option<String>,
    pub provider_type: Option<String>,
    pub provider_message_id: Option<String>,
    pub status_callback_token: Option<String>,
    pub user_on_call_log_timeline_id: Option<String>,
    pub incident_id: Option<String>,
    pub alert_id: Option<String>,
    pub scheduled_maintenance_id: Option<String>,
    pub status_page_id: Option<String>,
    pub status_page_announcement_id: Option<String>,
    pub user_id: Option<String>,
    pub on_call_duty_policy_id: Option<String>,
    pub on_call_duty_policy_escalation_rule_id: Option<String>,
    pub on_call_duty_policy_schedule_id: Option<String>,
    pub team_id: Option<String>,
    pub sms_cost_in_usd_cents: Option<i32>,
}

/// The `TelegramLog` or `WhatsAppLog` row of a message an internal send route was posted, as
/// Node's `TelegramService` and `WhatsAppService` wrote it: to whom, what (or that it is
/// sensitive), how it went and why, what it cost, and what it is about.
#[derive(Debug, Clone, Default)]
pub struct NewMessageLog {
    pub project_id: Option<String>,
    /// The chat id (Telegram) or phone number (WhatsApp).
    pub to: String,
    /// The bot's username (Telegram) or the sending number (WhatsApp).
    pub from: Option<String>,
    pub message_text: String,
    pub status: String,
    pub status_message: Option<String>,
    pub provider_message_id: Option<String>,
    pub cost_in_usd_cents: i32,
    pub user_on_call_log_timeline_id: Option<String>,
    pub incident_id: Option<String>,
    pub alert_id: Option<String>,
    pub monitor_id: Option<String>,
    pub scheduled_maintenance_id: Option<String>,
    pub status_page_id: Option<String>,
    pub status_page_announcement_id: Option<String>,
    pub user_id: Option<String>,
    pub team_id: Option<String>,
    pub on_call_duty_policy_id: Option<String>,
    pub on_call_duty_policy_escalation_rule_id: Option<String>,
    pub on_call_duty_policy_schedule_id: Option<String>,
}

/// `SmsLog` row fields read by `POST /sms/status-callback/{smsLogId}/{token}`.
#[derive(Debug, Clone)]
pub struct SmsLogCallbackRecord {
    pub id: String,
    pub project_id: Option<String>,
    pub status: Option<String>,
    pub status_callback_token: Option<String>,
    pub user_on_call_log_timeline_id: Option<String>,
    /// When the log was written, as its provider took the message: how long its final status
    /// took (`getMillisecondsSince(smsLog.createdAt)`).
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Fields written to `CallLog` when a call is placed through `/call/make-call`.
#[derive(Debug, Clone, Default)]
pub struct NewCallLog {
    pub project_id: Option<String>,
    pub to_number: String,
    pub from_number: Option<String>,
    pub call_data: Value,
    pub status: String,
    pub status_message: Option<String>,
    pub provider_type: Option<String>,
    pub provider_call_id: Option<String>,
    pub status_callback_token: Option<String>,
    pub user_on_call_log_timeline_id: Option<String>,
    pub incident_id: Option<String>,
    pub alert_id: Option<String>,
    pub scheduled_maintenance_id: Option<String>,
    pub status_page_id: Option<String>,
    pub status_page_announcement_id: Option<String>,
    pub user_id: Option<String>,
    pub on_call_duty_policy_id: Option<String>,
    pub on_call_duty_policy_escalation_rule_id: Option<String>,
    pub on_call_duty_policy_schedule_id: Option<String>,
    pub team_id: Option<String>,
    pub call_cost_in_usd_cents: Option<i32>,
}

/// `CallLog` row fields read by `POST /call/status-callback/{callLogId}/{token}`.
#[derive(Debug, Clone)]
pub struct CallLogCallbackRecord {
    pub id: String,
    pub project_id: Option<String>,
    pub status: Option<String>,
    pub status_callback_token: Option<String>,
    pub user_on_call_log_timeline_id: Option<String>,
    /// When the log was written, as the call was placed: how long its outcome took.
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Fields written to `WorkspaceNotificationLog` when a Slack/Teams message is sent.
#[derive(Debug, Clone, Default)]
pub struct NewWorkspaceLog {
    pub project_id: Option<String>,
    pub workspace_type: String,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub thread_id: Option<String>,
    pub message: String,
    pub status: String,
    pub status_message: Option<String>,
    pub user_id: Option<String>,
    pub incident_id: Option<String>,
    pub alert_id: Option<String>,
}

/// Signed-in user contact details for `/server-test/*` and `/subscriber-notification-preview/send-test`.
#[derive(Debug, Clone)]
pub struct UserContactRecord {
    pub id: String,
    pub email: Option<String>,
    pub is_email_verified: bool,
    pub language: Option<String>,
}

/// A registered push device from `UserPush` for `/server-test/push`.
#[derive(Debug, Clone)]
pub struct UserPushDeviceRecord {
    pub id: String,
    pub device_token: String,
    pub device_name: String,
    pub device_type: String,
}

/// Incoming call policy ownership & Twilio configuration fields for `/phone-number/*`.
#[derive(Debug, Clone)]
pub struct PolicyPhoneOwnerRecord {
    pub id: String,
    pub project_id: String,
    pub project_call_sms_config_id: Option<String>,
    pub routing_phone_number: Option<String>,
    pub call_provider_phone_number_id: Option<String>,
}

/// A child `IncomingCallPolicyPhoneNumber` row for `/phone-number/{assign-existing,purchase,release}`.
#[derive(Debug, Clone)]
pub struct PolicyPhoneNumberRow {
    pub id: String,
    pub project_id: String,
    pub incoming_call_policy_id: String,
    pub project_call_sms_config_id: Option<String>,
    pub phone_number: String,
    pub call_provider_phone_number_id: Option<String>,
}

/// Summary of a status page and its subscriber counts for `/subscriber-notification-preview/*`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewStatusPageRecord {
    pub status_page_id: String,
    pub name: String,
    pub send_subscriber_notifications: bool,
    pub smtp_config_id: Option<String>,
    pub logo_file_id: Option<String>,
    pub footer_text: Option<String>,
    pub email_subscribers: u64,
    pub sms_subscribers: u64,
    pub webhook_subscribers: u64,
    pub slack_subscribers: u64,
    pub microsoft_teams_subscribers: u64,
}

/// Incident metadata loaded for `IncidentPublicNoteCreated` subscriber preview.
#[derive(Debug, Clone)]
pub struct PreviewIncidentRecord {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub description: String,
    pub is_private: bool,
    pub is_visible_on_status_page: bool,
    pub monitor_ids: Vec<String>,
    pub status_page_ids: Vec<String>,
}

/// Saved `WorkspaceProjectAuthToken` record for a project's Slack or Microsoft Teams workspace.
#[derive(Debug, Clone)]
pub struct WorkspaceAuthTokenRecord {
    pub auth_token: String,
    pub service_url: Option<String>,
}

/// Saved `GlobalConfig` Telegram settings read per-request.
#[derive(Debug, Clone, Default)]
pub struct GlobalTelegramConfig {
    pub bot_token: Option<String>,
    pub bot_username: Option<String>,
    pub webhook_secret_token: Option<String>,
    pub poll_for_updates: bool,
}

/// Saved `GlobalConfig` WhatsApp webhook/credentials read per-request.
#[derive(Clone, Default)]
pub struct GlobalWhatsAppConfig {
    pub access_token: Option<String>,
    pub phone_number_id: Option<String>,
    pub business_account_id: Option<String>,
    pub app_secret: Option<String>,
    pub webhook_verify_token: Option<String>,
}

/// Which settings are there, never what they hold.
impl std::fmt::Debug for GlobalWhatsAppConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlobalWhatsAppConfig")
            .field("has_access_token", &self.access_token.is_some())
            .field("phone_number_id", &self.phone_number_id)
            .field("business_account_id", &self.business_account_id)
            .field("has_app_secret", &self.app_secret.is_some())
            .field(
                "has_webhook_verify_token",
                &self.webhook_verify_token.is_some(),
            )
            .finish()
    }
}

/// Verified `UserTelegram` row claimed via `/start <code>`.
#[derive(Debug, Clone)]
pub struct ClaimedTelegramRow {
    pub id: String,
    pub project_id: String,
    pub user_id: String,
}

/// Outcome of `record_email_delivery_event`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmailDeliveryEventKind {
    Delivered,
    Bounced,
    Spam,
}

/// Parameters for attaching a phone number row to an `IncomingCallPolicy`.
#[derive(Debug, Clone)]
pub struct AttachPolicyPhoneNumber<'a> {
    pub project_id: &'a str,
    pub policy_id: &'a str,
    pub config_id: &'a str,
    pub phone_number: &'a str,
    pub provider_phone_number_id: &'a str,
    pub country_code: Option<&'a str>,
    pub area_code: Option<&'a str>,
}

/// Unified store trait backing non-email notification router handlers.
#[async_trait]
pub trait NotificationDataStore: Send + Sync + fmt::Debug {
    async fn find_call_sms_config(
        &self,
        config_id: &str,
    ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError>;

    async fn list_project_twilio_auth_tokens(
        &self,
        project_id: &str,
    ) -> Result<Vec<String>, DbError>;

    /// Refuses a caller whose project is not on the plan configurations of its own are sold on,
    /// as adding one would (`BillingPermissions.checkFeatureIsOnPlan`).
    async fn check_call_sms_config_plan(&self, _props: &InteractionProps) -> Result<(), DbError> {
        Ok(())
    }

    /// The configuration `config_id`, if `props` may read it in their project.
    async fn call_sms_config_to_test(
        &self,
        _config_id: &str,
        _props: &InteractionProps,
    ) -> Result<Option<TestedCallSmsConfig>, DbError> {
        Ok(None)
    }

    /// Whether a project has calls, or else SMS, turned on
    /// (`Project Settings > Notifications > Notification Channels`).
    async fn project_channel_is_on(
        &self,
        _project_id: &str,
        _calls: bool,
    ) -> Result<bool, DbError> {
        Ok(false)
    }

    async fn create_sms_log(&self, record: &NewSmsLog) -> Result<String, DbError>;

    /// Writes the `TelegramLog` of a message `/telegram/send` was posted: its id, or `None` for
    /// a message of no project, which no project's log lists (a store without a database
    /// keeps none).
    async fn create_telegram_log(
        &self,
        _record: &NewMessageLog,
    ) -> Result<Option<String>, DbError> {
        Ok(None)
    }

    /// Writes the `WhatsAppLog` of a message `/whatsapp/send` was posted that Meta did not take
    /// (one it took is kept by the WhatsApp status store, for its delivery reports): its id, or
    /// `None` for a message of no project.
    async fn create_whatsapp_log(
        &self,
        _record: &NewMessageLog,
    ) -> Result<Option<String>, DbError> {
        Ok(None)
    }

    async fn find_sms_log_for_callback(
        &self,
        sms_log_id: &str,
    ) -> Result<Option<SmsLogCallbackRecord>, DbError>;

    async fn update_sms_log_status(
        &self,
        sms_log_id: &str,
        status: &str,
        status_message: Option<&str>,
        error_code: Option<&str>,
    ) -> Result<(), DbError>;

    /// [`Self::update_sms_log_status`], only while the log still says `from`, in the same
    /// statement: whether this write moved it. Of two callbacks for one SMS at once, one
    /// writes and the other stops, so its final status is counted once.
    async fn move_sms_log_status(
        &self,
        sms_log_id: &str,
        from: Option<&str>,
        status: &str,
        status_message: Option<&str>,
        error_code: Option<&str>,
    ) -> Result<bool, DbError> {
        let _ = from;
        self.update_sms_log_status(sms_log_id, status, status_message, error_code)
            .await
            .map(|()| true)
    }

    async fn create_call_log(&self, record: &NewCallLog) -> Result<String, DbError>;

    async fn find_call_log_for_callback(
        &self,
        call_log_id: &str,
    ) -> Result<Option<CallLogCallbackRecord>, DbError>;

    async fn update_call_log_status(
        &self,
        call_log_id: &str,
        status: &str,
        status_message: Option<&str>,
        error_code: Option<&str>,
    ) -> Result<(), DbError>;

    async fn create_workspace_log(&self, record: &NewWorkspaceLog) -> Result<String, DbError>;

    async fn find_user_contact(&self, user_id: &str) -> Result<Option<UserContactRecord>, DbError>;

    async fn list_user_push_devices(
        &self,
        user_id: &str,
    ) -> Result<Vec<UserPushDeviceRecord>, DbError>;

    async fn find_incoming_call_policy(
        &self,
        policy_id: &str,
    ) -> Result<Option<PolicyPhoneOwnerRecord>, DbError>;

    async fn is_phone_number_attached(&self, phone_number: &str) -> Result<bool, DbError>;

    async fn attach_policy_phone_number(
        &self,
        params: &AttachPolicyPhoneNumber<'_>,
    ) -> Result<String, DbError>;

    async fn list_policy_phone_numbers(
        &self,
        policy_id: &str,
    ) -> Result<Vec<PolicyPhoneNumberRow>, DbError>;

    async fn delete_policy_phone_number(&self, row_id: &str) -> Result<(), DbError>;

    async fn clear_legacy_policy_phone_number(&self, policy_id: &str) -> Result<(), DbError>;

    async fn find_preview_incident(
        &self,
        project_id: &str,
        incident_id: &str,
    ) -> Result<Option<PreviewIncidentRecord>, DbError>;

    async fn list_preview_status_pages(
        &self,
        project_id: &str,
        monitor_ids: &[String],
        status_page_ids: &[String],
    ) -> Result<Vec<PreviewStatusPageRecord>, DbError>;

    /// Loads the server-wide decrypted `GlobalConfig.telegramBotToken`, if configured.
    async fn find_server_telegram_bot_token(&self) -> Result<Option<String>, DbError> {
        Ok(None)
    }

    /// Loads the server-wide decrypted `GlobalConfig.{metaWhatsAppAccessToken, metaWhatsAppPhoneNumberId}`.
    async fn find_server_whatsapp_credentials(&self) -> Result<Option<(String, String)>, DbError> {
        Ok(None)
    }

    /// Loads the project's saved `WorkspaceProjectAuthToken` (Slack / MicrosoftTeams).
    async fn find_workspace_auth_token(
        &self,
        _project_id: &str,
        _workspace_type: &str,
    ) -> Result<Option<WorkspaceAuthTokenRecord>, DbError> {
        Ok(None)
    }

    /// Lists `ProjectCallSMSConfig` rows matching a provider type (optionally scoped to one project).
    async fn list_call_sms_configs_by_provider(
        &self,
        _project_id: Option<&str>,
        _provider_type: &str,
    ) -> Result<Vec<ProjectCallSmsConfigRecord>, DbError> {
        Ok(Vec::new())
    }

    /// Looks up an `SmsLog` row by its provider-assigned message id (used by AWS SNS / Azure Event Grid callbacks).
    async fn find_sms_log_by_provider_message_id(
        &self,
        _provider_message_id: &str,
    ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
        Ok(None)
    }

    /// Looks up a `CallLog` row by its provider-assigned call id (used by Sinch voice callbacks).
    async fn find_call_log_by_provider_call_id(
        &self,
        _provider_call_id: &str,
    ) -> Result<Option<CallLogCallbackRecord>, DbError> {
        Ok(None)
    }

    /// Reads a `CallLog` row's stored `callData` JSON (for Plivo answer XML / Sinch SVAML).
    async fn find_call_log_call_data(&self, _call_log_id: &str) -> Result<Option<Value>, DbError> {
        Ok(None)
    }

    /// Records the provider-assigned message id on an `SmsLog` row after dispatch.
    async fn set_sms_log_provider_message_id(
        &self,
        _sms_log_id: &str,
        _provider_message_id: &str,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Records the provider-assigned call id on a `CallLog` row after dispatch.
    async fn set_call_log_provider_call_id(
        &self,
        _call_log_id: &str,
        _provider_call_id: &str,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Records what an SMS that went out on the server's account cost its project
    /// (`SmsLog.smsCostInUSDCents`).
    async fn set_sms_log_cost(
        &self,
        _sms_log_id: &str,
        _cost_in_usd_cents: i32,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Records what a call placed on the server's account cost its project
    /// (`CallLog.callCostInUSDCents`).
    async fn set_call_log_cost(
        &self,
        _call_log_id: &str,
        _cost_in_usd_cents: i32,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Loads unified server telephony configuration (env overrides then `GlobalConfig`).
    async fn load_server_telephony_config(&self) -> Result<ServerTelephonyConfig, DbError> {
        Ok(ServerTelephonyConfig::default())
    }

    /// Loads `GlobalConfig` Telegram settings (decrypted) per request.
    async fn load_global_telegram_config(&self) -> Result<GlobalTelegramConfig, DbError> {
        Ok(GlobalTelegramConfig::default())
    }

    /// Updates `GlobalConfig` Telegram fields on the zero UUID row.
    async fn save_global_telegram_config(
        &self,
        _bot_token: Option<&str>,
        _bot_username: Option<&str>,
        _webhook_secret_token: Option<&str>,
        _poll_for_updates: Option<bool>,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Loads `GlobalConfig` Meta WhatsApp secrets & credentials per request.
    async fn load_global_whatsapp_config(&self) -> Result<GlobalWhatsAppConfig, DbError> {
        Ok(GlobalWhatsAppConfig::default())
    }

    /// Keeps the WhatsApp settings `changes` holds on `GlobalConfig`; the others stay as they are.
    async fn save_global_whatsapp_config(
        &self,
        _changes: &GlobalWhatsAppConfig,
    ) -> Result<(), DbError> {
        Err(DbError::Database(
            "There is no database to keep the WhatsApp settings in".to_owned(),
        ))
    }

    /// Loads `GlobalConfig` email event webhook secrets per request.
    async fn load_global_email_event_secrets(&self) -> Result<EmailEventSecrets, DbError> {
        Ok(EmailEventSecrets::default())
    }

    /// Claims a Telegram `/start <code>` verification code for `chat_id`
    /// (`UserTelegramService.claimVerificationCode`): a code of OneUptime's shape that has
    /// not expired, on a pending row of a member of its project, bound once and burnt in
    /// the same statement.
    async fn claim_telegram_verification_code(
        &self,
        _code: &str,
        _chat_id: &str,
        _code_expiry_minutes: i64,
    ) -> Result<TelegramVerificationOutcome, DbError> {
        Ok(TelegramVerificationOutcome::Invalid)
    }

    /// Whether `user_id` is a member of `project_id`: an accepted invitation to one of its
    /// teams (`UserTelegramService.hasActiveProjectMembership`).
    async fn has_active_project_membership(
        &self,
        _project_id: &str,
        _user_id: &str,
    ) -> Result<bool, DbError> {
        Ok(false)
    }

    /// Adds the default notification rules of a Telegram method just verified
    /// (`UserNotificationRuleService.addDefaultNotificationRulesForVerifiedMethod`).
    async fn add_default_telegram_notification_rules(
        &self,
        _claimed: &ClaimedTelegramRow,
    ) -> Result<u32, DbError> {
        Ok(0)
    }

    /// Updates a `UserOnCallLogTimeline` row from a telephony/email delivery report
    /// (guarded so only `'Sending'` / `'Sent'` rows transition and acknowledged rows are preserved).
    async fn record_on_call_timeline_provider_report(
        &self,
        _timeline_id: &str,
        _status: &str,
        _status_message: &str,
    ) -> Result<bool, DbError> {
        Ok(false)
    }

    /// Returns whether a `UserOnCallLogTimeline` row is already acknowledged.
    async fn is_on_call_timeline_acknowledged(&self, _timeline_id: &str) -> Result<bool, DbError> {
        Ok(false)
    }

    /// Applies a provider keypress (`"1"` acknowledge, `"2"`/`"3"` pass on) as a key pressed on
    /// Twilio's call is applied: by the incidents domain once the server has set it
    /// ([`PgNotificationDataStore::with_keypad_answers`]); else to `UserOnCallLogTimeline`
    /// through the records' service - so its hooks draw the run's chat message and the step's
    /// channel list again - then to `UserOnCallLog` and `OnCallDutyPolicyExecutionLog` (used by
    /// Sinch `pie`, Azure ACS `RecognizeCompleted`, and SIP Voice Gateway DTMF).
    async fn apply_on_call_keypad_digit(
        &self,
        _timeline_id: &str,
        _digit: &str,
    ) -> Result<bool, DbError> {
        Ok(false)
    }

    /// Records a verified provider email delivery/bounce/spam event on `EmailLog`,
    /// `UserOnCallLogTimeline` (for bounces), and `GlobalConfig.serverSendingHealth`.
    async fn record_email_delivery_event(
        &self,
        _provider: &str,
        _kind: EmailDeliveryEventKind,
        _message_ids: &[String],
        _recipient: Option<&str>,
        _detail: Option<&str>,
        _code: Option<&str>,
    ) -> Result<u64, DbError> {
        Ok(0)
    }

    /// Records a real server sending outcome on `GlobalConfig.serverSendingHealth`.
    async fn record_server_sending_health(
        &self,
        _outcome: &ServerSendingOutcome,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Records a project telephony provider outcome on `ProjectCallSMSConfig.sendingHealth`.
    async fn record_project_call_sms_sending_health(
        &self,
        _project_id: &str,
        _config_id: &str,
        _outcome: &ProjectSendingOutcome,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Marks a dead push device unverified by exact `"deviceToken"` (`DeviceNotRegistered` / 404 / 410).
    async fn deactivate_push_device(&self, _device_token: &str) -> Result<u64, DbError> {
        Ok(0)
    }

    /// Loads or generates and persists the instance VAPID key pair (`InstanceVapidKey`).
    async fn load_or_create_vapid_keys(&self) -> Result<Option<VapidKeyPair>, DbError> {
        Ok(None)
    }

    /// Returns the backing PostgreSQL pool when this store is PostgreSQL-backed.
    fn pg_pool(&self) -> Option<&PgPool> {
        None
    }

    /// Returns the backing [`PgService`] when this store is PostgreSQL-backed.
    fn pg_service(&self) -> Option<&Arc<PgService>> {
        None
    }
}

/// PostgreSQL-backed [`NotificationDataStore`] using [`PgPool`] and [`PgService`].
#[derive(Clone)]
pub struct PgNotificationDataStore {
    pool: PgPool,
    service: Arc<PgService>,
    keypad_answers: OnCallKeypadAnswersRelay,
    run_feed: OnCallRunFeedRelay,
}

impl fmt::Debug for PgNotificationDataStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgNotificationDataStore")
            .finish_non_exhaustive()
    }
}

impl PgNotificationDataStore {
    /// Creates a new PostgreSQL store sharing `pool` and `service`.
    pub fn new(pool: PgPool, service: Arc<PgService>) -> Self {
        Self {
            pool,
            service,
            keypad_answers: OnCallKeypadAnswersRelay::default(),
            run_feed: OnCallRunFeedRelay::default(),
        }
    }

    /// The same, answering a key pressed on another provider's call through `answers` once
    /// the server fills it: as a key pressed on Twilio's call is answered.
    #[must_use]
    pub fn with_keypad_answers(mut self, answers: OnCallKeypadAnswersRelay) -> Self {
        self.keypad_answers = answers;
        self
    }

    /// Relays on-call run endings written directly by this store into `ou-domain-incidents`'
    /// record feed (`OnCallDutyPolicyExecutionLogService.addRunStatusToFeed`).
    #[must_use]
    pub fn with_run_feed(mut self, run_feed: OnCallRunFeedRelay) -> Self {
        self.run_feed = run_feed;
        self
    }

    /// Underlying PostgreSQL pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Underlying [`PgService`].
    pub fn service(&self) -> &Arc<PgService> {
        &self.service
    }
}

/// The table of the projects' own call and SMS configurations is not in the schema.
fn no_call_sms_config_table() -> DbError {
    DbError::Database("ProjectCallSMSConfig table missing".to_owned())
}

fn pg_string_field(row: &PgRow, key: &str) -> Option<String> {
    let val = row.get(key)?;
    if val.is_null() {
        return None;
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let Some(obj) = val.as_object() {
        if let Some(inner) = obj.get("value").and_then(Value::as_str) {
            let trimmed = inner.trim();
            return (!trimmed.is_empty()).then(|| trimmed.to_owned());
        }
    }
    let text = js_text(val);
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// What a page's notification says once the recipient's mail server refused its email for good,
/// as a carrier's report of an SMS is kept (`EmailEventRecorder.getPageBounceMessage`): On-Call
/// Readiness reads the code back, so the answer alone is cut to fit the column.
fn page_bounce_line(detail: Option<&str>, code: Option<&str>) -> String {
    const MAX_LENGTH: usize = 500;
    let mut line = "Delivery status: Bounced.".to_owned();
    let code = code.map(str::trim).unwrap_or_default();
    if !code.is_empty() && !code.contains(char::is_whitespace) {
        line.push_str(&format!(" Provider error code: {code}."));
    }
    let words: Vec<&str> = detail.unwrap_or_default().split_whitespace().collect();
    let answer = words.join(" ");
    let answer = answer.trim_end_matches(['.', ' ']);
    let around = " Provider error: .".len();
    let room = MAX_LENGTH.saturating_sub(line.len() + around);
    let answer = clip_text(answer, room);
    if !answer.is_empty() {
        line.push_str(&format!(" Provider error: {answer}."));
    }
    line
}

fn parse_uuid(raw: &str) -> Result<Uuid, DbError> {
    Uuid::try_parse(raw.trim()).map_err(|_| DbError::BadData(format!("Invalid UUID: {raw}")))
}

fn parse_opt_uuid(raw: Option<&String>) -> Option<Uuid> {
    raw.and_then(|s| Uuid::try_parse(s.trim()).ok())
}

#[async_trait]
impl NotificationDataStore for PgNotificationDataStore {
    fn pg_pool(&self) -> Option<&PgPool> {
        Some(&self.pool)
    }

    fn pg_service(&self) -> Option<&Arc<PgService>> {
        Some(&self.service)
    }

    async fn find_call_sms_config(
        &self,
        config_id: &str,
    ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
        let Ok(uuid) = parse_uuid(config_id) else {
            return Ok(None);
        };
        let table = find_table("ProjectCallSMSConfig")
            .ok_or_else(|| DbError::Database("ProjectCallSMSConfig table missing".to_owned()))?;
        let Some(row) = self
            .service
            .find_one_by_id(table, uuid, None, &InteractionProps::root())
            .await?
        else {
            return Ok(None);
        };
        let Some(id) = pg_string_field(&row, "_id") else {
            return Ok(None);
        };
        let Some(project_id) = pg_string_field(&row, "projectId") else {
            return Ok(None);
        };
        Ok(Some(ProjectCallSmsConfigRecord {
            id,
            project_id,
            provider_type: pg_string_field(&row, "providerType"),
            twilio_account_sid: pg_string_field(&row, "twilioAccountSID"),
            twilio_auth_token: pg_string_field(&row, "twilioAuthToken"),
            twilio_primary_phone_number: pg_string_field(&row, "twilioPrimaryPhoneNumber"),
            twilio_call_voice: pg_string_field(&row, "twilioCallVoice"),
            provider_config: row.get("providerConfig").cloned().filter(|v| !v.is_null()),
            provider_secrets: pg_string_field(&row, "providerSecrets"),
        }))
    }

    async fn list_project_twilio_auth_tokens(
        &self,
        project_id: &str,
    ) -> Result<Vec<String>, DbError> {
        let table = find_table("ProjectCallSMSConfig")
            .ok_or_else(|| DbError::Database("ProjectCallSMSConfig table missing".to_owned()))?;
        let mut query = Map::new();
        query.insert("projectId".to_owned(), Value::String(project_id.to_owned()));
        let mut select = Map::new();
        select.insert("twilioAuthToken".to_owned(), Value::Bool(true));
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                100,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let mut tokens = Vec::new();
        for row in &found.rows {
            if let Some(tok) = pg_string_field(row, "twilioAuthToken") {
                if !tokens.contains(&tok) {
                    tokens.push(tok);
                }
            }
        }
        Ok(tokens)
    }

    async fn check_call_sms_config_plan(&self, props: &InteractionProps) -> Result<(), DbError> {
        let table = find_table("ProjectCallSMSConfig").ok_or_else(no_call_sms_config_table)?;
        let create = DatabaseRequestType::Create;
        let rbac = self.service.rbac();
        rbac.check_billing_permissions(table, props, create, None)
    }

    async fn call_sms_config_to_test(
        &self,
        config_id: &str,
        props: &InteractionProps,
    ) -> Result<Option<TestedCallSmsConfig>, DbError> {
        let Ok(id) = parse_uuid(config_id) else {
            return Ok(None);
        };
        let table = find_table("ProjectCallSMSConfig").ok_or_else(no_call_sms_config_table)?;
        let mut select = Map::new();
        select.insert("_id".to_owned(), Value::Bool(true));
        let is_readable = self
            .service
            .find_one_by_id(table, id, Some(&select), props)
            .await?
            .is_some();
        if !is_readable {
            return Ok(None);
        }
        // Read as OneUptime only now, for the credentials the send needs.
        let Some(record) = self.find_call_sms_config(config_id).await? else {
            return Ok(None);
        };
        let select: Map<String, Value> = [
            "usedFor",
            "twilioPrimaryPhoneNumber",
            "twilioSecondaryPhoneNumbers",
            "twilioSmsPhoneNumbers",
        ]
        .into_iter()
        .map(|column| (column.to_owned(), Value::Bool(true)))
        .collect();
        let root = InteractionProps::root();
        let row = self
            .service
            .find_one_by_id(table, id, Some(&select), &root)
            .await?
            .unwrap_or_default();
        let field = |column: &str| pg_string_field(&row, column);
        let numbers = TwilioNumbers {
            used_for: TwilioUse::read(field("usedFor").as_deref()),
            primary: field("twilioPrimaryPhoneNumber"),
            secondary: listed_numbers(field("twilioSecondaryPhoneNumbers").as_deref()),
            sms: listed_numbers(field("twilioSmsPhoneNumbers").as_deref()),
        };
        Ok(Some(TestedCallSmsConfig { record, numbers }))
    }

    async fn project_channel_is_on(&self, project_id: &str, calls: bool) -> Result<bool, DbError> {
        let Ok(id) = parse_uuid(project_id) else {
            return Ok(false);
        };
        let is_on: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT CASE WHEN $2 THEN "enableCallNotifications" ELSE "enableSmsNotifications" END
               FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(calls)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(is_on.flatten().unwrap_or(false))
    }

    async fn create_sms_log(&self, record: &NewSmsLog) -> Result<String, DbError> {
        let id = Uuid::new_v4();
        let now: DateTime<Utc> = Utc::now();
        sqlx::query(
            r#"
            INSERT INTO "SmsLog" (
                "_id", "projectId", "toNumber", "fromNumber", "smsText",
                "status", "statusMessage", "providerType", "providerMessageId",
                "statusCallbackToken", "userOnCallLogTimelineId", "incidentId",
                "alertId", "scheduledMaintenanceId", "statusPageId",
                "statusPageAnnouncementId", "userId", "onCallDutyPolicyId",
                "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId",
                "teamId", "smsCostInUSDCents", "createdAt", "updatedAt", "version"
            ) VALUES (
                $1, $2, $3, $4, $5,
                $6, $7, $8, $9,
                $10, $11, $12,
                $13, $14, $15,
                $16, $17, $18,
                $19, $20,
                $21, $22, $23, $23, 1
            )
            "#,
        )
        .bind(id)
        .bind(parse_opt_uuid(record.project_id.as_ref()))
        .bind(&record.to_number)
        .bind(record.from_number.as_deref())
        .bind(&record.sms_text)
        .bind(&record.status)
        .bind(record.status_message.as_deref())
        .bind(record.provider_type.as_deref())
        .bind(record.provider_message_id.as_deref())
        .bind(record.status_callback_token.as_deref())
        .bind(parse_opt_uuid(record.user_on_call_log_timeline_id.as_ref()))
        .bind(parse_opt_uuid(record.incident_id.as_ref()))
        .bind(parse_opt_uuid(record.alert_id.as_ref()))
        .bind(parse_opt_uuid(record.scheduled_maintenance_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_announcement_id.as_ref()))
        .bind(parse_opt_uuid(record.user_id.as_ref()))
        .bind(parse_opt_uuid(record.on_call_duty_policy_id.as_ref()))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_escalation_rule_id.as_ref(),
        ))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_schedule_id.as_ref(),
        ))
        .bind(parse_opt_uuid(record.team_id.as_ref()))
        .bind(record.sms_cost_in_usd_cents.unwrap_or(0))
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(id.to_string())
    }

    async fn create_telegram_log(&self, record: &NewMessageLog) -> Result<Option<String>, DbError> {
        let Some(project_id) = parse_opt_uuid(record.project_id.as_ref()) else {
            return Ok(None);
        };
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TelegramLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "toChatId", "fromBotUsername", "messageText", "telegramMessageId",
                   "status", "statusMessage", "telegramCostInUSDCents",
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
        .bind(id)
        .bind(project_id)
        .bind(&record.to)
        .bind(record.from.as_deref())
        .bind(&record.message_text)
        .bind(record.provider_message_id.as_deref())
        .bind(&record.status)
        .bind(record.status_message.as_deref())
        .bind(record.cost_in_usd_cents)
        .bind(parse_opt_uuid(record.incident_id.as_ref()))
        .bind(parse_opt_uuid(record.alert_id.as_ref()))
        .bind(parse_opt_uuid(record.monitor_id.as_ref()))
        .bind(parse_opt_uuid(record.scheduled_maintenance_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_announcement_id.as_ref()))
        .bind(parse_opt_uuid(record.user_id.as_ref()))
        .bind(parse_opt_uuid(record.team_id.as_ref()))
        .bind(parse_opt_uuid(record.on_call_duty_policy_id.as_ref()))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_escalation_rule_id.as_ref(),
        ))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_schedule_id.as_ref(),
        ))
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(Some(id.to_string()))
    }

    async fn create_whatsapp_log(&self, record: &NewMessageLog) -> Result<Option<String>, DbError> {
        let Some(project_id) = parse_opt_uuid(record.project_id.as_ref()) else {
            return Ok(None);
        };
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "WhatsAppLog" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "toNumber", "fromNumber", "messageText", "whatsAppMessageId",
                   "status", "statusMessage", "whatsAppCostInUSDCents",
                   "incidentId", "alertId", "monitorId", "scheduledMaintenanceId",
                   "statusPageId", "statusPageAnnouncementId", "userId", "teamId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyScheduleId", "userOnCallLogTimelineId"
               ) VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   $3, $4, $5, $6,
                   $7, $8, $9,
                   $10, $11, $12, $13,
                   $14, $15, $16, $17,
                   $18, $19, $20, $21
               )"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(&record.to)
        .bind(record.from.as_deref())
        .bind(&record.message_text)
        .bind(record.provider_message_id.as_deref())
        .bind(&record.status)
        .bind(record.status_message.as_deref())
        .bind(record.cost_in_usd_cents)
        .bind(parse_opt_uuid(record.incident_id.as_ref()))
        .bind(parse_opt_uuid(record.alert_id.as_ref()))
        .bind(parse_opt_uuid(record.monitor_id.as_ref()))
        .bind(parse_opt_uuid(record.scheduled_maintenance_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_announcement_id.as_ref()))
        .bind(parse_opt_uuid(record.user_id.as_ref()))
        .bind(parse_opt_uuid(record.team_id.as_ref()))
        .bind(parse_opt_uuid(record.on_call_duty_policy_id.as_ref()))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_escalation_rule_id.as_ref(),
        ))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_schedule_id.as_ref(),
        ))
        .bind(parse_opt_uuid(record.user_on_call_log_timeline_id.as_ref()))
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(Some(id.to_string()))
    }

    async fn find_sms_log_for_callback(
        &self,
        sms_log_id: &str,
    ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
        let Ok(uuid) = parse_uuid(sms_log_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "status", "statusCallbackToken", "userOnCallLogTimelineId",
                   "createdAt"
            FROM "SmsLog"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(row.map(|r| SmsLogCallbackRecord {
            id: r.get::<Uuid, _>("_id").to_string(),
            project_id: r.get::<Option<Uuid>, _>("projectId").map(|u| u.to_string()),
            status: r.get::<Option<String>, _>("status"),
            status_callback_token: r.get::<Option<String>, _>("statusCallbackToken"),
            user_on_call_log_timeline_id: r
                .get::<Option<Uuid>, _>("userOnCallLogTimelineId")
                .map(|u| u.to_string()),
            created_at: r
                .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("createdAt")
                .ok()
                .flatten(),
        }))
    }

    async fn update_sms_log_status(
        &self,
        sms_log_id: &str,
        status: &str,
        status_message: Option<&str>,
        error_code: Option<&str>,
    ) -> Result<(), DbError> {
        let uuid = parse_uuid(sms_log_id)?;
        sqlx::query(
            r#"
            UPDATE "SmsLog"
            SET "status" = $2,
                "statusMessage" = COALESCE($3, "statusMessage"),
                "errorCode" = COALESCE($4, "errorCode"),
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .bind(status)
        .bind(status_message)
        .bind(error_code)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn move_sms_log_status(
        &self,
        sms_log_id: &str,
        from: Option<&str>,
        status: &str,
        status_message: Option<&str>,
        error_code: Option<&str>,
    ) -> Result<bool, DbError> {
        let uuid = parse_uuid(sms_log_id)?;
        let moved = sqlx::query(
            r#"
            UPDATE "SmsLog"
            SET "status" = $2,
                "statusMessage" = COALESCE($3, "statusMessage"),
                "errorCode" = COALESCE($4, "errorCode"),
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
              AND "status" IS NOT DISTINCT FROM $5
            "#,
        )
        .bind(uuid)
        .bind(status)
        .bind(status_message)
        .bind(error_code)
        .bind(from)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(moved.rows_affected() == 1)
    }

    async fn create_call_log(&self, record: &NewCallLog) -> Result<String, DbError> {
        let id = Uuid::new_v4();
        let now: DateTime<Utc> = Utc::now();
        sqlx::query(
            r#"
            INSERT INTO "CallLog" (
                "_id", "projectId", "toNumber", "fromNumber", "callData",
                "status", "statusMessage", "providerType", "providerCallId",
                "statusCallbackToken", "userOnCallLogTimelineId", "incidentId",
                "alertId", "scheduledMaintenanceId", "statusPageId",
                "statusPageAnnouncementId", "userId", "onCallDutyPolicyId",
                "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId",
                "teamId", "callCostInUSDCents", "createdAt", "updatedAt", "version"
            ) VALUES (
                $1, $2, $3, $4, $5,
                $6, $7, $8, $9,
                $10, $11, $12,
                $13, $14, $15,
                $16, $17, $18,
                $19, $20,
                $21, $22, $23, $23, 1
            )
            "#,
        )
        .bind(id)
        .bind(parse_opt_uuid(record.project_id.as_ref()))
        .bind(&record.to_number)
        .bind(record.from_number.as_deref())
        .bind(&record.call_data)
        .bind(&record.status)
        .bind(record.status_message.as_deref())
        .bind(record.provider_type.as_deref())
        .bind(record.provider_call_id.as_deref())
        .bind(record.status_callback_token.as_deref())
        .bind(parse_opt_uuid(record.user_on_call_log_timeline_id.as_ref()))
        .bind(parse_opt_uuid(record.incident_id.as_ref()))
        .bind(parse_opt_uuid(record.alert_id.as_ref()))
        .bind(parse_opt_uuid(record.scheduled_maintenance_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_id.as_ref()))
        .bind(parse_opt_uuid(record.status_page_announcement_id.as_ref()))
        .bind(parse_opt_uuid(record.user_id.as_ref()))
        .bind(parse_opt_uuid(record.on_call_duty_policy_id.as_ref()))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_escalation_rule_id.as_ref(),
        ))
        .bind(parse_opt_uuid(
            record.on_call_duty_policy_schedule_id.as_ref(),
        ))
        .bind(parse_opt_uuid(record.team_id.as_ref()))
        .bind(record.call_cost_in_usd_cents.unwrap_or(0))
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(id.to_string())
    }

    async fn find_call_log_for_callback(
        &self,
        call_log_id: &str,
    ) -> Result<Option<CallLogCallbackRecord>, DbError> {
        let Ok(uuid) = parse_uuid(call_log_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "status", "statusCallbackToken", "userOnCallLogTimelineId",
                   "createdAt"
            FROM "CallLog"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(row.map(|r| CallLogCallbackRecord {
            id: r.get::<Uuid, _>("_id").to_string(),
            project_id: r.get::<Option<Uuid>, _>("projectId").map(|u| u.to_string()),
            status: r.get::<Option<String>, _>("status"),
            status_callback_token: r.get::<Option<String>, _>("statusCallbackToken"),
            user_on_call_log_timeline_id: r
                .get::<Option<Uuid>, _>("userOnCallLogTimelineId")
                .map(|u| u.to_string()),
            created_at: r
                .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("createdAt")
                .ok()
                .flatten(),
        }))
    }

    async fn update_call_log_status(
        &self,
        call_log_id: &str,
        status: &str,
        status_message: Option<&str>,
        error_code: Option<&str>,
    ) -> Result<(), DbError> {
        let uuid = parse_uuid(call_log_id)?;
        sqlx::query(
            r#"
            UPDATE "CallLog"
            SET "status" = $2,
                "statusMessage" = COALESCE($3, "statusMessage"),
                "errorCode" = COALESCE($4, "errorCode"),
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .bind(status)
        .bind(status_message)
        .bind(error_code)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn create_workspace_log(&self, record: &NewWorkspaceLog) -> Result<String, DbError> {
        let id = Uuid::new_v4();
        let now: DateTime<Utc> = Utc::now();
        sqlx::query(
            r#"
            INSERT INTO "WorkspaceNotificationLog" (
                "_id", "projectId", "workspaceType", "channelId", "channelName",
                "threadId", "message", "status", "statusMessage", "userId",
                "incidentId", "alertId", "createdAt", "updatedAt", "version"
            ) VALUES (
                $1, $2, $3, $4, $5,
                $6, $7, $8, $9, $10,
                $11, $12, $13, $13, 1
            )
            "#,
        )
        .bind(id)
        .bind(parse_opt_uuid(record.project_id.as_ref()))
        .bind(&record.workspace_type)
        .bind(record.channel_id.as_deref())
        .bind(record.channel_name.as_deref())
        .bind(record.thread_id.as_deref())
        .bind(&record.message)
        .bind(&record.status)
        .bind(record.status_message.as_deref())
        .bind(parse_opt_uuid(record.user_id.as_ref()))
        .bind(parse_opt_uuid(record.incident_id.as_ref()))
        .bind(parse_opt_uuid(record.alert_id.as_ref()))
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(id.to_string())
    }

    async fn find_user_contact(&self, user_id: &str) -> Result<Option<UserContactRecord>, DbError> {
        let Ok(uuid) = parse_uuid(user_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT "_id", "email", "isEmailVerified", "language"
            FROM "User"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(row.map(|r| UserContactRecord {
            id: r.get::<Uuid, _>("_id").to_string(),
            email: r.get::<Option<String>, _>("email"),
            is_email_verified: r.get::<Option<bool>, _>("isEmailVerified").unwrap_or(false),
            language: r.get::<Option<String>, _>("language"),
        }))
    }

    async fn list_user_push_devices(
        &self,
        user_id: &str,
    ) -> Result<Vec<UserPushDeviceRecord>, DbError> {
        let Ok(uuid) = parse_uuid(user_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"
            SELECT "_id", "deviceToken", "deviceName", "deviceType"
            FROM "UserPush"
            WHERE "userId" = $1 AND "isVerified" = TRUE AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC
            "#,
        )
        .bind(uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let token = r.get::<Option<String>, _>("deviceToken")?;
                if token.trim().is_empty() {
                    return None;
                }
                Some(UserPushDeviceRecord {
                    id: r.get::<Uuid, _>("_id").to_string(),
                    device_token: token,
                    device_name: r
                        .get::<Option<String>, _>("deviceName")
                        .unwrap_or_else(|| "Device".to_owned()),
                    device_type: r
                        .get::<Option<String>, _>("deviceType")
                        .unwrap_or_else(|| "Expo".to_owned()),
                })
            })
            .collect())
    }

    async fn find_incoming_call_policy(
        &self,
        policy_id: &str,
    ) -> Result<Option<PolicyPhoneOwnerRecord>, DbError> {
        let Ok(uuid) = parse_uuid(policy_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "projectCallSMSConfigId", "routingPhoneNumber", "callProviderPhoneNumberId"
            FROM "IncomingCallPolicy"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(row.and_then(|r| {
            let project_id = r.get::<Option<Uuid>, _>("projectId")?.to_string();
            Some(PolicyPhoneOwnerRecord {
                id: r.get::<Uuid, _>("_id").to_string(),
                project_id,
                project_call_sms_config_id: r
                    .get::<Option<Uuid>, _>("projectCallSMSConfigId")
                    .map(|u| u.to_string()),
                routing_phone_number: r.get::<Option<String>, _>("routingPhoneNumber"),
                call_provider_phone_number_id: r
                    .get::<Option<String>, _>("callProviderPhoneNumberId"),
            })
        }))
    }

    async fn is_phone_number_attached(&self, phone_number: &str) -> Result<bool, DbError> {
        let child_exists: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM "IncomingCallPolicyPhoneNumber"
                WHERE "phoneNumber" = $1 AND "deletedAt" IS NULL
            )
            "#,
        )
        .bind(phone_number)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        if child_exists {
            return Ok(true);
        }
        let legacy_exists: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM "IncomingCallPolicy"
                WHERE "routingPhoneNumber" = $1 AND "deletedAt" IS NULL
            )
            "#,
        )
        .bind(phone_number)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(legacy_exists)
    }

    async fn attach_policy_phone_number(
        &self,
        params: &AttachPolicyPhoneNumber<'_>,
    ) -> Result<String, DbError> {
        let id = Uuid::new_v4();
        let now = Utc::now();
        sqlx::query(
            r#"
            INSERT INTO "IncomingCallPolicyPhoneNumber" (
                "_id", "projectId", "incomingCallPolicyId", "projectCallSMSConfigId",
                "phoneNumber", "callProviderPhoneNumberId", "countryCode", "areaCode",
                "phoneNumberPurchasedAt", "createdAt", "updatedAt", "version"
            ) VALUES (
                $1, $2, $3, $4,
                $5, $6, $7, $8,
                $9, $9, $9, 1
            )
            "#,
        )
        .bind(id)
        .bind(parse_uuid(params.project_id)?)
        .bind(parse_uuid(params.policy_id)?)
        .bind(parse_uuid(params.config_id)?)
        .bind(params.phone_number)
        .bind(params.provider_phone_number_id)
        .bind(params.country_code)
        .bind(params.area_code)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(id.to_string())
    }

    async fn list_policy_phone_numbers(
        &self,
        policy_id: &str,
    ) -> Result<Vec<PolicyPhoneNumberRow>, DbError> {
        let Ok(uuid) = parse_uuid(policy_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"
            SELECT "_id", "projectId", "incomingCallPolicyId", "projectCallSMSConfigId",
                   "phoneNumber", "callProviderPhoneNumberId"
            FROM "IncomingCallPolicyPhoneNumber"
            WHERE "incomingCallPolicyId" = $1 AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC
            "#,
        )
        .bind(uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(rows
            .into_iter()
            .filter_map(|r| {
                Some(PolicyPhoneNumberRow {
                    id: r.get::<Uuid, _>("_id").to_string(),
                    project_id: r.get::<Option<Uuid>, _>("projectId")?.to_string(),
                    incoming_call_policy_id: r
                        .get::<Option<Uuid>, _>("incomingCallPolicyId")?
                        .to_string(),
                    project_call_sms_config_id: r
                        .get::<Option<Uuid>, _>("projectCallSMSConfigId")
                        .map(|u| u.to_string()),
                    phone_number: r.get::<Option<String>, _>("phoneNumber")?,
                    call_provider_phone_number_id: r
                        .get::<Option<String>, _>("callProviderPhoneNumberId"),
                })
            })
            .collect())
    }

    async fn delete_policy_phone_number(&self, row_id: &str) -> Result<(), DbError> {
        let uuid = parse_uuid(row_id)?;
        sqlx::query(
            r#"
            UPDATE "IncomingCallPolicyPhoneNumber"
            SET "deletedAt" = NOW(), "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn clear_legacy_policy_phone_number(&self, policy_id: &str) -> Result<(), DbError> {
        let uuid = parse_uuid(policy_id)?;
        sqlx::query(
            r#"
            UPDATE "IncomingCallPolicy"
            SET "routingPhoneNumber" = NULL,
                "callProviderPhoneNumberId" = NULL,
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn find_preview_incident(
        &self,
        project_id: &str,
        incident_id: &str,
    ) -> Result<Option<PreviewIncidentRecord>, DbError> {
        let Ok(proj_uuid) = parse_uuid(project_id) else {
            return Ok(None);
        };
        let Ok(inc_uuid) = parse_uuid(incident_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "title", "description", "isPrivate", "isVisibleOnStatusPage"
            FROM "Incident"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
            "#,
        )
        .bind(inc_uuid)
        .bind(proj_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let Some(r) = row else {
            return Ok(None);
        };

        // Read incident's monitors from the join table if present; tolerate absent rows gracefully.
        let monitor_rows = sqlx::query(
            r#"
            SELECT "monitorId"
            FROM "IncidentMonitor"
            WHERE "incidentId" = $1
            "#,
        )
        .bind(inc_uuid)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let monitor_ids = monitor_rows
            .into_iter()
            .filter_map(|m| {
                m.try_get::<Uuid, _>("monitorId")
                    .ok()
                    .map(|u| u.to_string())
            })
            .collect();

        Ok(Some(PreviewIncidentRecord {
            id: r.get::<Uuid, _>("_id").to_string(),
            project_id: r.get::<Uuid, _>("projectId").to_string(),
            title: r.get::<Option<String>, _>("title").unwrap_or_default(),
            description: r
                .get::<Option<String>, _>("description")
                .unwrap_or_default(),
            is_private: r.get::<Option<bool>, _>("isPrivate").unwrap_or(false),
            is_visible_on_status_page: r
                .get::<Option<bool>, _>("isVisibleOnStatusPage")
                .unwrap_or(true),
            monitor_ids,
            status_page_ids: Vec::new(),
        }))
    }

    async fn list_preview_status_pages(
        &self,
        project_id: &str,
        monitor_ids: &[String],
        status_page_ids: &[String],
    ) -> Result<Vec<PreviewStatusPageRecord>, DbError> {
        let Ok(proj_uuid) = parse_uuid(project_id) else {
            return Ok(Vec::new());
        };

        let mut candidate_page_ids: HashSet<Uuid> = HashSet::new();
        for sp_id in status_page_ids {
            if let Ok(u) = parse_uuid(sp_id) {
                candidate_page_ids.insert(u);
            }
        }

        if !monitor_ids.is_empty() {
            let mon_uuids: Vec<Uuid> = monitor_ids
                .iter()
                .filter_map(|m| parse_uuid(m).ok())
                .collect();
            if !mon_uuids.is_empty() {
                let res_rows = sqlx::query(
                    r#"
                    SELECT DISTINCT "statusPageId"
                    FROM "StatusPageResource"
                    WHERE "projectId" = $1
                      AND "monitorId" = ANY($2)
                      AND "deletedAt" IS NULL
                    "#,
                )
                .bind(proj_uuid)
                .bind(&mon_uuids)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
                for row in res_rows {
                    if let Some(sp_id) = row.get::<Option<Uuid>, _>("statusPageId") {
                        candidate_page_ids.insert(sp_id);
                    }
                }
            }
        }

        if candidate_page_ids.is_empty() {
            return Ok(Vec::new());
        }

        let sp_uuids: Vec<Uuid> = candidate_page_ids.into_iter().collect();
        let page_rows = sqlx::query(
            r#"
            SELECT "_id", "name", "sendSubscriberNotifications", "smtpConfigId",
                   "logoFileId", "subscriberEmailNotificationFooterText"
            FROM "StatusPage"
            WHERE "projectId" = $1
              AND "_id" = ANY($2)
              AND "deletedAt" IS NULL
            ORDER BY "name" ASC
            "#,
        )
        .bind(proj_uuid)
        .bind(&sp_uuids)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let mut out = Vec::with_capacity(page_rows.len());
        for row in page_rows {
            let sp_id: Uuid = row.get("_id");
            let counts = sqlx::query(
                r#"
                SELECT
                    COUNT(*) FILTER (WHERE "subscriberEmail" IS NOT NULL AND "subscriberEmail" <> '') AS email_count,
                    COUNT(*) FILTER (WHERE "subscriberPhone" IS NOT NULL AND "subscriberPhone" <> '') AS sms_count,
                    COUNT(*) FILTER (WHERE "subscriberWebhook" IS NOT NULL AND "subscriberWebhook" <> '') AS webhook_count,
                    COUNT(*) FILTER (WHERE "slackIncomingWebhookUrl" IS NOT NULL AND "slackIncomingWebhookUrl" <> '') AS slack_count,
                    COUNT(*) FILTER (WHERE "microsoftTeamsIncomingWebhookUrl" IS NOT NULL AND "microsoftTeamsIncomingWebhookUrl" <> '') AS teams_count
                FROM "StatusPageSubscriber"
                WHERE "statusPageId" = $1
                  AND "projectId" = $2
                  AND "deletedAt" IS NULL
                  AND COALESCE("isUnsubscribed", FALSE) = FALSE
                  AND COALESCE("isSubscriptionConfirmed", TRUE) = TRUE
                "#,
            )
            .bind(sp_id)
            .bind(proj_uuid)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;

            out.push(PreviewStatusPageRecord {
                status_page_id: sp_id.to_string(),
                name: row.get::<Option<String>, _>("name").unwrap_or_default(),
                send_subscriber_notifications: row
                    .get::<Option<bool>, _>("sendSubscriberNotifications")
                    .unwrap_or(true),
                smtp_config_id: row
                    .get::<Option<Uuid>, _>("smtpConfigId")
                    .map(|u| u.to_string()),
                logo_file_id: row
                    .get::<Option<Uuid>, _>("logoFileId")
                    .map(|u| u.to_string()),
                footer_text: row.get::<Option<String>, _>("subscriberEmailNotificationFooterText"),
                email_subscribers: counts.get::<i64, _>("email_count").max(0) as u64,
                sms_subscribers: counts.get::<i64, _>("sms_count").max(0) as u64,
                webhook_subscribers: counts.get::<i64, _>("webhook_count").max(0) as u64,
                slack_subscribers: counts.get::<i64, _>("slack_count").max(0) as u64,
                microsoft_teams_subscribers: counts.get::<i64, _>("teams_count").max(0) as u64,
            });
        }

        Ok(out)
    }

    async fn find_server_telegram_bot_token(&self) -> Result<Option<String>, DbError> {
        let Some(table) = find_table("GlobalConfig") else {
            return Ok(None);
        };
        let mut select = Map::new();
        select.insert("telegramBotToken".to_owned(), Value::Bool(true));
        let Some(row) = self
            .service
            .find_one_by_id(table, Uuid::nil(), Some(&select), &InteractionProps::root())
            .await?
        else {
            return Ok(None);
        };
        Ok(pg_string_field(&row, "telegramBotToken"))
    }

    async fn find_server_whatsapp_credentials(&self) -> Result<Option<(String, String)>, DbError> {
        let Some(table) = find_table("GlobalConfig") else {
            return Ok(None);
        };
        let mut select = Map::new();
        select.insert("metaWhatsAppAccessToken".to_owned(), Value::Bool(true));
        select.insert("metaWhatsAppPhoneNumberId".to_owned(), Value::Bool(true));
        let Some(row) = self
            .service
            .find_one_by_id(table, Uuid::nil(), Some(&select), &InteractionProps::root())
            .await?
        else {
            return Ok(None);
        };
        let token = pg_string_field(&row, "metaWhatsAppAccessToken");
        let phone_id = pg_string_field(&row, "metaWhatsAppPhoneNumberId");
        Ok(match (token, phone_id) {
            (Some(t), Some(p)) => Some((t, p)),
            _ => None,
        })
    }

    async fn find_workspace_auth_token(
        &self,
        project_id: &str,
        workspace_type: &str,
    ) -> Result<Option<WorkspaceAuthTokenRecord>, DbError> {
        let Ok(_) = parse_uuid(project_id) else {
            return Ok(None);
        };
        let Some(table) = find_table("WorkspaceProjectAuthToken") else {
            return Ok(None);
        };
        let mut query = Map::new();
        query.insert("projectId".to_owned(), Value::String(project_id.to_owned()));
        query.insert(
            "workspaceType".to_owned(),
            Value::String(workspace_type.to_owned()),
        );
        let mut select = Map::new();
        select.insert("authToken".to_owned(), Value::Bool(true));
        select.insert("miscData".to_owned(), Value::Bool(true));
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let Some(row) = found.rows.first() else {
            return Ok(None);
        };
        let Some(auth_token) = pg_string_field(row, "authToken") else {
            return Ok(None);
        };
        let service_url = row
            .get("miscData")
            .and_then(Value::as_object)
            .and_then(|misc| {
                misc.get("serviceUrl")
                    .or_else(|| misc.get("service_url"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Ok(Some(WorkspaceAuthTokenRecord {
            auth_token,
            service_url,
        }))
    }

    async fn list_call_sms_configs_by_provider(
        &self,
        project_id: Option<&str>,
        provider_type: &str,
    ) -> Result<Vec<ProjectCallSmsConfigRecord>, DbError> {
        let Some(table) = find_table("ProjectCallSMSConfig") else {
            return Ok(Vec::new());
        };
        let mut query = Map::new();
        query.insert(
            "providerType".to_owned(),
            Value::String(provider_type.to_owned()),
        );
        if let Some(pid) = project_id {
            if parse_uuid(pid).is_err() {
                return Ok(Vec::new());
            }
            query.insert("projectId".to_owned(), Value::String(pid.to_owned()));
        }
        // Every project's config, as Node read them (`LIMIT_MAX`): a callback's secret may be the
        // last project's.
        let found = self
            .service
            .find_by(
                table,
                query,
                None,
                None,
                0,
                ou_wire::LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let mut out = Vec::with_capacity(found.rows.len());
        for row in &found.rows {
            let (Some(id), Some(pid)) = (
                pg_string_field(row, "_id"),
                pg_string_field(row, "projectId"),
            ) else {
                continue;
            };
            out.push(ProjectCallSmsConfigRecord {
                id,
                project_id: pid,
                provider_type: pg_string_field(row, "providerType"),
                twilio_account_sid: pg_string_field(row, "twilioAccountSID"),
                twilio_auth_token: pg_string_field(row, "twilioAuthToken"),
                twilio_primary_phone_number: pg_string_field(row, "twilioPrimaryPhoneNumber"),
                twilio_call_voice: pg_string_field(row, "twilioCallVoice"),
                provider_config: row.get("providerConfig").cloned().filter(|v| !v.is_null()),
                provider_secrets: pg_string_field(row, "providerSecrets"),
            });
        }
        Ok(out)
    }

    async fn find_sms_log_by_provider_message_id(
        &self,
        provider_message_id: &str,
    ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
        let trimmed = provider_message_id.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "status", "statusCallbackToken", "userOnCallLogTimelineId",
                   "createdAt"
            FROM "SmsLog"
            WHERE "providerMessageId" = $1 AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 1
            "#,
        )
        .bind(trimmed)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(row.map(|r| SmsLogCallbackRecord {
            id: r.get::<Uuid, _>("_id").to_string(),
            project_id: r.get::<Option<Uuid>, _>("projectId").map(|u| u.to_string()),
            status: r.get::<Option<String>, _>("status"),
            status_callback_token: r.get::<Option<String>, _>("statusCallbackToken"),
            user_on_call_log_timeline_id: r
                .get::<Option<Uuid>, _>("userOnCallLogTimelineId")
                .map(|u| u.to_string()),
            created_at: r
                .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("createdAt")
                .ok()
                .flatten(),
        }))
    }

    async fn find_call_log_by_provider_call_id(
        &self,
        provider_call_id: &str,
    ) -> Result<Option<CallLogCallbackRecord>, DbError> {
        let trimmed = provider_call_id.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "status", "statusCallbackToken", "userOnCallLogTimelineId",
                   "createdAt"
            FROM "CallLog"
            WHERE "providerCallId" = $1 AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT 1
            "#,
        )
        .bind(trimmed)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(row.map(|r| CallLogCallbackRecord {
            id: r.get::<Uuid, _>("_id").to_string(),
            project_id: r.get::<Option<Uuid>, _>("projectId").map(|u| u.to_string()),
            status: r.get::<Option<String>, _>("status"),
            status_callback_token: r.get::<Option<String>, _>("statusCallbackToken"),
            user_on_call_log_timeline_id: r
                .get::<Option<Uuid>, _>("userOnCallLogTimelineId")
                .map(|u| u.to_string()),
            created_at: r
                .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("createdAt")
                .ok()
                .flatten(),
        }))
    }

    async fn find_call_log_call_data(&self, call_log_id: &str) -> Result<Option<Value>, DbError> {
        let Ok(uuid) = parse_uuid(call_log_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT "callData"
            FROM "CallLog"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(row.and_then(|r| r.get::<Option<Value>, _>("callData")))
    }

    async fn set_sms_log_provider_message_id(
        &self,
        sms_log_id: &str,
        provider_message_id: &str,
    ) -> Result<(), DbError> {
        let Ok(uuid) = parse_uuid(sms_log_id) else {
            return Ok(());
        };
        sqlx::query(
            r#"
            UPDATE "SmsLog"
            SET "providerMessageId" = $2, "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .bind(provider_message_id)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn set_call_log_provider_call_id(
        &self,
        call_log_id: &str,
        provider_call_id: &str,
    ) -> Result<(), DbError> {
        let Ok(uuid) = parse_uuid(call_log_id) else {
            return Ok(());
        };
        sqlx::query(
            r#"
            UPDATE "CallLog"
            SET "providerCallId" = $2, "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .bind(provider_call_id)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn set_sms_log_cost(
        &self,
        sms_log_id: &str,
        cost_in_usd_cents: i32,
    ) -> Result<(), DbError> {
        let uuid = parse_uuid(sms_log_id)?;
        sqlx::query(
            r#"
            UPDATE "SmsLog"
            SET "smsCostInUSDCents" = $2, "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .bind(cost_in_usd_cents)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn set_call_log_cost(
        &self,
        call_log_id: &str,
        cost_in_usd_cents: i32,
    ) -> Result<(), DbError> {
        let uuid = parse_uuid(call_log_id)?;
        sqlx::query(
            r#"
            UPDATE "CallLog"
            SET "callCostInUSDCents" = $2, "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .bind(cost_in_usd_cents)
        .execute(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(())
    }

    async fn load_server_telephony_config(&self) -> Result<ServerTelephonyConfig, DbError> {
        Ok(
            load_server_telephony_config_via_service(&self.service, &|k| std::env::var(k).ok())
                .await,
        )
    }

    async fn load_global_telegram_config(&self) -> Result<GlobalTelegramConfig, DbError> {
        let Some(table) = find_table("GlobalConfig") else {
            return Ok(GlobalTelegramConfig::default());
        };
        let Some(row) = self
            .service
            .find_one_by_id(table, Uuid::nil(), None, &InteractionProps::root())
            .await?
        else {
            return Ok(GlobalTelegramConfig::default());
        };
        Ok(GlobalTelegramConfig {
            bot_token: pg_string_field(&row, "telegramBotToken"),
            bot_username: pg_string_field(&row, "telegramBotUsername"),
            webhook_secret_token: pg_string_field(&row, "telegramWebhookSecretToken"),
            poll_for_updates: row
                .get("telegramPollForUpdates")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    async fn save_global_telegram_config(
        &self,
        bot_token: Option<&str>,
        bot_username: Option<&str>,
        webhook_secret_token: Option<&str>,
        poll_for_updates: Option<bool>,
    ) -> Result<(), DbError> {
        let Some(table) = find_table("GlobalConfig") else {
            return Err(DbError::Database("GlobalConfig table missing".to_owned()));
        };
        let mut data = Map::new();
        if let Some(tok) = bot_token {
            data.insert("telegramBotToken".to_owned(), Value::String(tok.to_owned()));
        }
        if let Some(user) = bot_username {
            data.insert(
                "telegramBotUsername".to_owned(),
                Value::String(user.to_owned()),
            );
        }
        if let Some(sec) = webhook_secret_token {
            data.insert(
                "telegramWebhookSecretToken".to_owned(),
                Value::String(sec.to_owned()),
            );
        }
        if let Some(poll) = poll_for_updates {
            data.insert("telegramPollForUpdates".to_owned(), Value::Bool(poll));
        }
        if data.is_empty() {
            return Ok(());
        }
        let mut query = Map::new();
        query.insert("_id".to_owned(), Value::String(Uuid::nil().to_string()));
        self.service
            .update_by(table, UpdateBy::new(query, data, InteractionProps::root()))
            .await?;
        Ok(())
    }

    async fn load_global_whatsapp_config(&self) -> Result<GlobalWhatsAppConfig, DbError> {
        let Some(table) = find_table("GlobalConfig") else {
            return Ok(GlobalWhatsAppConfig::default());
        };
        let Some(row) = self
            .service
            .find_one_by_id(table, Uuid::nil(), None, &InteractionProps::root())
            .await?
        else {
            return Ok(GlobalWhatsAppConfig::default());
        };
        Ok(GlobalWhatsAppConfig {
            access_token: pg_string_field(&row, "metaWhatsAppAccessToken"),
            phone_number_id: pg_string_field(&row, "metaWhatsAppPhoneNumberId"),
            business_account_id: pg_string_field(&row, "metaWhatsAppBusinessAccountId"),
            app_secret: pg_string_field(&row, "metaWhatsAppAppSecret"),
            webhook_verify_token: pg_string_field(&row, "metaWhatsAppWebhookVerifyToken"),
        })
    }

    async fn save_global_whatsapp_config(
        &self,
        changes: &GlobalWhatsAppConfig,
    ) -> Result<(), DbError> {
        let Some(table) = find_table("GlobalConfig") else {
            return Err(DbError::Database("GlobalConfig table missing".to_owned()));
        };
        let data: PgRow = [
            ("metaWhatsAppAccessToken", &changes.access_token),
            ("metaWhatsAppPhoneNumberId", &changes.phone_number_id),
            (
                "metaWhatsAppBusinessAccountId",
                &changes.business_account_id,
            ),
            ("metaWhatsAppAppSecret", &changes.app_secret),
            (
                "metaWhatsAppWebhookVerifyToken",
                &changes.webhook_verify_token,
            ),
        ]
        .into_iter()
        .filter_map(|(column, value)| Some((column.to_owned(), Value::String(value.clone()?))))
        .collect();
        let mut query = Map::new();
        query.insert("_id".to_owned(), Value::String(Uuid::nil().to_string()));
        let written = self
            .service
            .update_by(table, UpdateBy::new(query, data, InteractionProps::root()))
            .await?;
        if written == 0 {
            return Err(DbError::BadData("Global Config not found".to_owned()));
        }
        Ok(())
    }

    async fn load_global_email_event_secrets(&self) -> Result<EmailEventSecrets, DbError> {
        let Some(table) = find_table("GlobalConfig") else {
            return Ok(EmailEventSecrets::default());
        };
        let Some(row) = self
            .service
            .find_one_by_id(table, Uuid::nil(), None, &InteractionProps::root())
            .await?
        else {
            return Ok(EmailEventSecrets::default());
        };
        let sns_allowed_topic_arns = pg_string_field(&row, "amazonSesEventTopicArns")
            .map(|raw| {
                raw.split([',', '\n', ';'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        Ok(EmailEventSecrets {
            sendgrid_verification_key: pg_string_field(&row, "sendgridEventWebhookVerificationKey"),
            mailgun_signing_key: pg_string_field(&row, "mailgunWebhookSigningKey"),
            postmark_basic_username: pg_string_field(&row, "postmarkWebhookUsername"),
            postmark_basic_password: pg_string_field(&row, "postmarkWebhookPassword"),
            resend_webhook_secret: pg_string_field(&row, "resendWebhookSigningSecret"),
            sns_allowed_topic_arns,
            sns_cert_pem_by_url: std::collections::HashMap::new(),
        })
    }

    async fn claim_telegram_verification_code(
        &self,
        code: &str,
        chat_id: &str,
        code_expiry_minutes: i64,
    ) -> Result<TelegramVerificationOutcome, DbError> {
        if !is_valid_verification_token_shape(code) {
            return Ok(TelegramVerificationOutcome::Invalid);
        }
        if is_verification_token_expired(code, Utc::now(), code_expiry_minutes) {
            return Ok(TelegramVerificationOutcome::Expired);
        }
        let db = |e: sqlx::Error| DbError::Database(e.to_string());
        let pending = sqlx::query(
            r#"SELECT "_id", "projectId", "userId" FROM "UserTelegram"
               WHERE "verificationCode" = $1 AND "isVerified" = FALSE AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(code)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let Some(row) = pending else {
            return Ok(TelegramVerificationOutcome::Invalid);
        };
        let id: Uuid = row.get("_id");
        let (Some(project_id), Some(user_id)): (Option<Uuid>, Option<Uuid>) =
            (row.get("projectId"), row.get("userId"))
        else {
            return Ok(TelegramVerificationOutcome::Invalid);
        };
        if !self
            .has_active_project_membership(&project_id.to_string(), &user_id.to_string())
            .await?
        {
            return Ok(TelegramVerificationOutcome::Invalid);
        }
        // Compare-and-set: of two chats that send one leaked link at once, only the
        // statement that still finds the code, unverified, binds the row - and burns the
        // code in the same statement, so it can never be used again.
        let updated = sqlx::query(
            r#"UPDATE "UserTelegram"
               SET "isVerified" = TRUE, "telegramChatId" = $2, "verificationCode" = $3,
                   "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1
                 AND "isVerified" = FALSE
                 AND "verificationCode" = $4
                 AND EXISTS (
                   SELECT 1 FROM "TeamMember"
                   WHERE "projectId" = $5 AND "userId" = $6
                     AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
                   FOR KEY SHARE
                 )"#,
        )
        .bind(id)
        .bind(chat_id)
        .bind(mint_unusable_verification_value())
        .bind(code)
        .bind(project_id)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        if updated.rows_affected() != 1 {
            return Ok(TelegramVerificationOutcome::AlreadyClaimed);
        }
        let claimed = sqlx::query(
            r#"SELECT "isVerified", "telegramChatId" FROM "UserTelegram"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let is_bound = claimed.is_some_and(|row| {
            row.get::<Option<bool>, _>("isVerified") == Some(true)
                && row.get::<Option<String>, _>("telegramChatId").as_deref() == Some(chat_id)
        });
        if !is_bound {
            return Ok(TelegramVerificationOutcome::AlreadyClaimed);
        }
        Ok(TelegramVerificationOutcome::Verified(ClaimedTelegramRow {
            id: id.to_string(),
            project_id: project_id.to_string(),
            user_id: user_id.to_string(),
        }))
    }

    async fn has_active_project_membership(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, DbError> {
        let (Ok(project_id), Ok(user_id)) = (parse_uuid(project_id), parse_uuid(user_id)) else {
            return Ok(false);
        };
        sqlx::query_scalar(
            r#"SELECT EXISTS (
                 SELECT 1 FROM "TeamMember"
                 WHERE "projectId" = $1 AND "userId" = $2
                   AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))
    }

    async fn add_default_telegram_notification_rules(
        &self,
        claimed: &ClaimedTelegramRow,
    ) -> Result<u32, DbError> {
        add_default_notification_rules_for_verified_method(
            &self.pool,
            &self.service,
            parse_uuid(&claimed.project_id)?,
            parse_uuid(&claimed.user_id)?,
            VerifiedNotificationMethod::Telegram(parse_uuid(&claimed.id)?),
        )
        .await
    }

    /// Written as Node's `recordProviderReport` writes it, through the records' service, whose
    /// hooks tell the record's feed of a page that could not be delivered or a call not
    /// answered, the step's channel list and the run's chat message.
    async fn record_on_call_timeline_provider_report(
        &self,
        timeline_id: &str,
        status: &str,
        status_message: &str,
    ) -> Result<bool, DbError> {
        let Ok(uuid) = parse_uuid(timeline_id) else {
            return Ok(false);
        };
        record_provider_report(
            &self.service,
            uuid,
            status,
            status_message,
            &PROVIDER_REPORT_MOVES_ON_FROM,
        )
        .await
    }

    async fn is_on_call_timeline_acknowledged(&self, timeline_id: &str) -> Result<bool, DbError> {
        let Ok(uuid) = parse_uuid(timeline_id) else {
            return Ok(false);
        };
        let acked: Option<bool> = sqlx::query_scalar(
            r#"
            SELECT (COALESCE("isAcknowledged", FALSE) OR "status" = 'Acknowledged')
            FROM "UserOnCallLogTimeline"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        Ok(acked.unwrap_or(false))
    }

    async fn apply_on_call_keypad_digit(
        &self,
        timeline_id: &str,
        digit: &str,
    ) -> Result<bool, DbError> {
        let Ok(uuid) = parse_uuid(timeline_id) else {
            return Ok(false);
        };
        let row = sqlx::query(
            r#"
            SELECT "userNotificationLogId", "onCallDutyPolicyExecutionLogId", "status"
            FROM "UserOnCallLogTimeline"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        let Some(row) = row else {
            return Ok(false);
        };
        let user_log_id: Option<Uuid> = row.get("userNotificationLogId");
        let exec_log_id: Option<Uuid> = row.get("onCallDutyPolicyExecutionLogId");
        let trimmed = digit.trim();
        // The server's incidents domain answers it as a key pressed on Twilio's call: the
        // notification, then the run and the record, credited to the person.
        if let Some(answers) = self.keypad_answers.get() {
            return match trimmed {
                "1" => {
                    answers
                        .acknowledge(
                            uuid,
                            &KEYPAD_ACKNOWLEDGEMENT_MOVES_ON_FROM,
                            "Acknowledged via phone keypad.",
                        )
                        .await
                }
                "2" | "3" => answers.pass_on(uuid).await,
                _ => Ok(false),
            };
        }
        if trimmed == "1" {
            // Written through the records' service, so the run's chat message and the step's
            // channel list are drawn again, as for a key pressed on Twilio's call.
            let acknowledged = KeypadAnswer::Acknowledged { at: Utc::now() };
            if !record_keypad_answer(
                &self.service,
                uuid,
                acknowledged,
                "Acknowledged via phone keypad.",
            )
            .await?
            {
                return Ok(false);
            }
            if let Some(uid) = user_log_id {
                let _ = sqlx::query(
                    r#"
                    UPDATE "UserOnCallLog"
                    SET "status" = 'Completed',
                        "statusMessage" = 'Acknowledged via phone keypad.',
                        "updatedAt" = NOW()
                    WHERE "_id" = $1 AND "deletedAt" IS NULL
                    "#,
                )
                .bind(uid)
                .execute(&self.pool)
                .await;
            }
            if let Some(eid) = exec_log_id {
                let ended = sqlx::query(
                    r#"
                    UPDATE "OnCallDutyPolicyExecutionLog"
                    SET "status" = 'Execution Completed',
                        "acknowledgedAt" = COALESCE("acknowledgedAt", NOW()),
                        "statusMessage" = 'Acknowledged via phone keypad.',
                        "updatedAt" = NOW()
                    WHERE "_id" = $1
                      AND "deletedAt" IS NULL
                      AND COALESCE("status", '') NOT IN (
                        'Execution Completed',
                        'Execution Completed - No One Notified'
                      )
                    "#,
                )
                .bind(eid)
                .execute(&self.pool)
                .await;
                if matches!(ended, Ok(res) if res.rows_affected() > 0) {
                    self.run_feed
                        .tell_run(eid, OnCallRunFeedNews::StatusWritten)
                        .await;
                }
            }
            return Ok(true);
        }
        if trimmed == "2" || trimmed == "3" {
            let msg = "User passed the page on via phone keypad.";
            if !record_keypad_answer(&self.service, uuid, KeypadAnswer::PassedOn, msg).await? {
                return Ok(false);
            }
            if let Some(uid) = user_log_id {
                let _ = sqlx::query(
                    r#"
                    UPDATE "UserOnCallLog"
                    SET "status" = 'Passed On',
                        "statusMessage" = $2,
                        "updatedAt" = NOW()
                    WHERE "_id" = $1 AND "deletedAt" IS NULL
                    "#,
                )
                .bind(uid)
                .bind(msg)
                .execute(&self.pool)
                .await;
            }
            if let Some(eid) = exec_log_id {
                let _ = sqlx::query(
                    r#"
                    UPDATE "OnCallDutyPolicyExecutionLog"
                    SET "status" = 'Executing',
                        "statusMessage" = $2,
                        "updatedAt" = NOW()
                    WHERE "_id" = $1
                      AND "deletedAt" IS NULL
                      AND COALESCE("status", '') NOT IN (
                        'Execution Completed',
                        'Execution Completed - No One Notified'
                      )
                    "#,
                )
                .bind(eid)
                .bind(msg)
                .execute(&self.pool)
                .await;
            }
            return Ok(true);
        }
        Ok(false)
    }

    async fn record_email_delivery_event(
        &self,
        provider: &str,
        kind: EmailDeliveryEventKind,
        message_ids: &[String],
        recipient: Option<&str>,
        detail: Option<&str>,
        code: Option<&str>,
    ) -> Result<u64, DbError> {
        let mut normalized_ids: Vec<String> = Vec::new();
        for raw in message_ids {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            normalized_ids.push(trimmed.to_owned());
            let bare = trimmed.trim_start_matches('<').trim_end_matches('>');
            if !bare.is_empty() && bare != trimmed {
                normalized_ids.push(bare.to_owned());
            }
            if let Some((prefix, _)) = bare.split_once('.') {
                if !prefix.is_empty() && !normalized_ids.iter().any(|x| x == prefix) {
                    normalized_ids.push(prefix.to_owned());
                }
            }
        }
        if normalized_ids.is_empty() {
            return Ok(0);
        }
        let target_status = match kind {
            EmailDeliveryEventKind::Delivered => "Delivered",
            EmailDeliveryEventKind::Bounced => "Bounced",
            EmailDeliveryEventKind::Spam => "Marked as Spam",
        };
        let allowed_prev: &[&str] = match kind {
            EmailDeliveryEventKind::Delivered => &["Success"],
            EmailDeliveryEventKind::Bounced | EmailDeliveryEventKind::Spam => {
                &["Success", "Delivered"]
            }
        };
        let status_msg = match (detail, code) {
            (Some(d), Some(c)) if !d.is_empty() && !c.is_empty() => {
                format!("{provider}: {d} ({c})")
            }
            (Some(d), _) if !d.is_empty() => format!("{provider}: {d}"),
            (_, Some(c)) if !c.is_empty() => format!("{provider}: {target_status} ({c})"),
            _ => format!("{provider}: {target_status}"),
        };
        let clipped_msg = clip_text(&status_msg, 500);
        let recip = recipient.map(str::trim).filter(|s| !s.is_empty());

        let updated_rows = sqlx::query(
            r#"
            UPDATE "EmailLog"
            SET "status" = $2,
                "statusMessage" = $3,
                "updatedAt" = NOW()
            WHERE "deletedAt" IS NULL
              AND "providerMessageId" = ANY($1)
              AND ($4::text IS NULL OR LOWER("toEmail") = LOWER($4))
              AND COALESCE("status", '') = ANY($5)
            RETURNING "_id", "userOnCallLogTimelineId", "projectSmtpConfigId", "projectId",
                      "createdAt"
            "#,
        )
        .bind(&normalized_ids)
        .bind(target_status)
        .bind(&clipped_msg)
        .bind(recip)
        .bind(allowed_prev)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let count = updated_rows.len() as u64;
        for row in &updated_rows {
            // How the mail service said it ended, for OneUptime Health > Delivery: counted as an
            // email of the server's own settings, as only theirs keep the mail service's id,
            // once, by the event that moved its log (`EmailEventRecorder.count`).
            let project_id = row
                .get::<Option<Uuid>, _>("projectId")
                .map(|id| id.to_string());
            crate::delivery_reports::count_email_event(
                kind == EmailDeliveryEventKind::Delivered,
                kind == EmailDeliveryEventKind::Spam,
                crate::delivery_reports::ReportedMessage {
                    provider: crate::delivery_reports::email_event_provider(provider),
                    config: ou_delivery_ledger::DeliveryConfig::Server,
                    is_on_call_page: row
                        .get::<Option<Uuid>, _>("userOnCallLogTimelineId")
                        .is_some(),
                    project_id: project_id.as_deref(),
                    written_at: row
                        .try_get::<Option<DateTime<Utc>>, _>("createdAt")
                        .ok()
                        .flatten(),
                },
                crate::delivery_reports::bounce_reason(code, detail),
            );
            if kind == EmailDeliveryEventKind::Bounced {
                if let Some(tid) = row.get::<Option<Uuid>, _>("userOnCallLogTimelineId") {
                    let _ = self
                        .record_on_call_timeline_provider_report(
                            &tid.to_string(),
                            "Error",
                            &page_bounce_line(detail, code),
                        )
                        .await;
                }
            }
            let is_server_email = row.get::<Option<Uuid>, _>("projectSmtpConfigId").is_none();
            if is_server_email {
                let outcome = match kind {
                    EmailDeliveryEventKind::Delivered => {
                        ServerSendingOutcome::success(ServerSendingChannel::Email)
                    }
                    EmailDeliveryEventKind::Bounced | EmailDeliveryEventKind::Spam => {
                        ServerSendingOutcome::recipient_refusal(
                            ServerSendingChannel::Email,
                            recip.unwrap_or(""),
                            &clipped_msg,
                            code.map(str::to_owned),
                        )
                    }
                };
                let _ = record_server_sending_outcome(&self.pool, &outcome).await;
            }
        }
        Ok(count)
    }

    async fn record_server_sending_health(
        &self,
        outcome: &ServerSendingOutcome,
    ) -> Result<(), DbError> {
        record_server_sending_outcome(&self.pool, outcome)
            .await
            .map_err(|e| DbError::Database(e.to_string()))
    }

    async fn record_project_call_sms_sending_health(
        &self,
        _project_id: &str,
        _config_id: &str,
        outcome: &ProjectSendingOutcome,
    ) -> Result<(), DbError> {
        record_project_sending_outcome(&self.pool, outcome, None)
            .await
            .map_err(|e| DbError::Database(e.to_string()))
    }

    async fn deactivate_push_device(&self, device_token: &str) -> Result<u64, DbError> {
        deactivate_gone_push_device(&self.pool, device_token, None)
            .await
            .map_err(|e| DbError::Database(e.to_string()))
    }

    async fn load_or_create_vapid_keys(&self) -> Result<Option<VapidKeyPair>, DbError> {
        load_or_create_vapid_keys_via_service(
            &self.service,
            std::env::var("VAPID_PUBLIC_KEY").ok().as_deref(),
            std::env::var("VAPID_PRIVATE_KEY").ok().as_deref(),
        )
        .await
        .map_err(|e| DbError::Database(e.to_string()))
    }
}
