//! Postgres-backed and pluggable stores for notification router routes (`#13923`, `#13924`):
//! `ProjectCallSMSConfig`, `SmsLog`, `CallLog`, `WorkspaceNotificationLog`,
//! `IncomingCallPolicy` phone-number management, `User` / `UserPush` lookups for
//! `/server-test/*` and `/subscriber-notification-preview/*`, and status-page subscriber
//! preview queries.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::email_log::clip_text;
use crate::email_settings::js_text;
use crate::on_call_answers::OnCallKeypadAnswersRelay;
use crate::push_support::VapidKeyPair;
use crate::router::EmailEventSecrets;
use crate::sending_health::{ProjectSendingOutcome, ServerSendingOutcome};
use crate::telegram_updates::TelegramVerificationOutcome;
use crate::telephony_config::ServerTelephonyConfig;
use crate::twilio_numbers::TwilioNumbers;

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
    pub show_incidents_on_status_page: bool,
    pub smtp_config_id: Option<String>,
    pub logo_file_id: Option<String>,
    pub footer_text: Option<String>,
    pub email_subscribers: u64,
    pub sms_subscribers: u64,
    pub webhook_subscribers: u64,
    pub slack_subscribers: u64,
    pub microsoft_teams_subscribers: u64,
    pub custom_template_name: Option<String>,
    pub custom_template_subject: Option<String>,
    pub custom_template_body: Option<String>,
}

/// Caller-scoped result of resolving status pages for `/subscriber-notification-preview/*`.
#[derive(Debug, Clone, Default)]
pub struct PreviewStatusPagesResult {
    /// Matching status pages in the project that the caller is permitted to read.
    pub readable_pages: Vec<PreviewStatusPageRecord>,
    /// Count of matching status pages that would notify subscribers (`showIncidentsOnStatusPage`
    /// and `sendSubscriberNotifications` both true) which the caller is NOT permitted to read
    /// (`audience.hiddenStatusPageCount`).
    pub hidden_notifying_page_count: u64,
    /// Whether ANY matching status page in the project (readable or hidden) shows incidents,
    /// used to distinguish `NotificationsOff` vs `NoStatusPages` without leaking hidden page names.
    pub any_page_shows_incidents: bool,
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
    pub actor_user_id: Option<&'a str>,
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
        caller_props: &InteractionProps,
    ) -> Result<Option<PreviewIncidentRecord>, DbError>;

    async fn list_preview_status_pages(
        &self,
        project_id: &str,
        monitor_ids: &[String],
        status_page_ids: &[String],
        event_type: &str,
        caller_props: &InteractionProps,
    ) -> Result<PreviewStatusPagesResult, DbError>;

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
pub(super) fn no_call_sms_config_table() -> DbError {
    DbError::Database("ProjectCallSMSConfig table missing".to_owned())
}

pub(super) fn pg_string_field(row: &PgRow, key: &str) -> Option<String> {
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
pub(super) fn page_bounce_line(detail: Option<&str>, code: Option<&str>) -> String {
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

pub(super) fn parse_uuid(raw: &str) -> Result<Uuid, DbError> {
    Uuid::try_parse(raw.trim()).map_err(|_| DbError::BadData(format!("Invalid UUID: {raw}")))
}

pub(super) fn parse_opt_uuid(raw: Option<&String>) -> Option<Uuid> {
    raw.and_then(|s| Uuid::try_parse(s.trim()).ok())
}

mod pg_previews_and_events;
mod pg_store;

#[cfg(test)]
mod stores_unit_tests {
    use super::*;
    use crate::sending_health::{
        ProjectSenderType, ProjectSendingOutcome, ProjectSendingPart, ServerSendingChannel,
        ServerSendingOutcome,
    };
    use chrono::Utc;
    use ou_db_pg::PgRow;
    use serde_json::json;

    #[derive(Debug)]
    struct MinimalNotificationStore;

    #[async_trait]
    impl NotificationDataStore for MinimalNotificationStore {
        async fn find_call_sms_config(
            &self,
            _config_id: &str,
        ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
            Ok(None)
        }

        async fn list_project_twilio_auth_tokens(
            &self,
            _project_id: &str,
        ) -> Result<Vec<String>, DbError> {
            Ok(Vec::new())
        }

        async fn create_sms_log(&self, _record: &NewSmsLog) -> Result<String, DbError> {
            Ok("sms-1".to_owned())
        }

        async fn find_sms_log_for_callback(
            &self,
            _sms_log_id: &str,
        ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
            Ok(None)
        }

        async fn update_sms_log_status(
            &self,
            _sms_log_id: &str,
            _status: &str,
            _status_message: Option<&str>,
            _error_code: Option<&str>,
        ) -> Result<(), DbError> {
            Ok(())
        }

        async fn create_call_log(&self, _record: &NewCallLog) -> Result<String, DbError> {
            Ok("call-1".to_owned())
        }

        async fn find_call_log_for_callback(
            &self,
            _call_log_id: &str,
        ) -> Result<Option<CallLogCallbackRecord>, DbError> {
            Ok(None)
        }

        async fn update_call_log_status(
            &self,
            _call_log_id: &str,
            _status: &str,
            _status_message: Option<&str>,
            _error_code: Option<&str>,
        ) -> Result<(), DbError> {
            Ok(())
        }

        async fn create_workspace_log(&self, _record: &NewWorkspaceLog) -> Result<String, DbError> {
            Ok("ws-1".to_owned())
        }

        async fn find_user_contact(
            &self,
            _user_id: &str,
        ) -> Result<Option<UserContactRecord>, DbError> {
            Ok(None)
        }

        async fn list_user_push_devices(
            &self,
            _user_id: &str,
        ) -> Result<Vec<UserPushDeviceRecord>, DbError> {
            Ok(Vec::new())
        }

        async fn find_incoming_call_policy(
            &self,
            _policy_id: &str,
        ) -> Result<Option<PolicyPhoneOwnerRecord>, DbError> {
            Ok(None)
        }

        async fn is_phone_number_attached(&self, _phone_number: &str) -> Result<bool, DbError> {
            Ok(false)
        }

        async fn attach_policy_phone_number(
            &self,
            _params: &AttachPolicyPhoneNumber<'_>,
        ) -> Result<String, DbError> {
            Ok("row-1".to_owned())
        }

        async fn list_policy_phone_numbers(
            &self,
            _policy_id: &str,
        ) -> Result<Vec<PolicyPhoneNumberRow>, DbError> {
            Ok(Vec::new())
        }

        async fn delete_policy_phone_number(&self, _row_id: &str) -> Result<(), DbError> {
            Ok(())
        }

        async fn clear_legacy_policy_phone_number(&self, _policy_id: &str) -> Result<(), DbError> {
            Ok(())
        }

        async fn find_preview_incident(
            &self,
            _project_id: &str,
            _incident_id: &str,
            _caller_props: &InteractionProps,
        ) -> Result<Option<PreviewIncidentRecord>, DbError> {
            Ok(None)
        }

        async fn list_preview_status_pages(
            &self,
            _project_id: &str,
            _monitor_ids: &[String],
            _status_page_ids: &[String],
            _event_type: &str,
            _caller_props: &InteractionProps,
        ) -> Result<PreviewStatusPagesResult, DbError> {
            Ok(PreviewStatusPagesResult::default())
        }
    }

    #[tokio::test]
    async fn notification_data_store_defaults_and_helpers_behave_safely(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let wa_cfg = GlobalWhatsAppConfig {
            access_token: Some("secret-access-token".to_owned()),
            phone_number_id: Some("100200300".to_owned()),
            business_account_id: Some("999888777".to_owned()),
            app_secret: Some("super-secret".to_owned()),
            webhook_verify_token: Some("verify-secret".to_owned()),
        };
        let rendered = format!("{wa_cfg:?}");
        assert!(rendered.contains("has_access_token: true"));
        assert!(rendered.contains("has_app_secret: true"));
        assert!(rendered.contains("has_webhook_verify_token: true"));
        assert!(rendered.contains("100200300"));
        assert!(!rendered.contains("secret-access-token"));
        assert!(!rendered.contains("super-secret"));
        assert!(!rendered.contains("verify-secret"));

        let missing_err = no_call_sms_config_table();
        assert!(missing_err.to_string().contains("ProjectCallSMSConfig"));

        let mut row = PgRow::new();
        row.insert("null_col".to_owned(), Value::Null);
        row.insert("str_col".to_owned(), json!("  hello  "));
        row.insert("wrapped_col".to_owned(), json!({ "value": "  nested  " }));
        row.insert("empty_wrapped".to_owned(), json!({ "value": "   " }));
        row.insert("num_col".to_owned(), json!(42));
        row.insert("empty_str".to_owned(), json!("   "));
        assert_eq!(pg_string_field(&row, "missing"), None);
        assert_eq!(pg_string_field(&row, "null_col"), None);
        assert_eq!(pg_string_field(&row, "str_col").as_deref(), Some("hello"));
        assert_eq!(
            pg_string_field(&row, "wrapped_col").as_deref(),
            Some("nested")
        );
        assert_eq!(pg_string_field(&row, "empty_wrapped"), None);
        assert_eq!(pg_string_field(&row, "num_col").as_deref(), Some("42"));
        assert_eq!(pg_string_field(&row, "empty_str"), None);

        let store = MinimalNotificationStore;
        let props = InteractionProps::default();
        store.check_call_sms_config_plan(&props).await?;
        assert!(store
            .call_sms_config_to_test("cfg", &props)
            .await?
            .is_none());
        assert!(!store.project_channel_is_on("proj", false).await?);

        let msg_log = NewMessageLog {
            to: "+15551234567".to_owned(),
            message_text: "hi".to_owned(),
            status: "Sent".to_owned(),
            ..NewMessageLog::default()
        };
        assert!(store.create_telegram_log(&msg_log).await?.is_none());
        assert!(store.create_whatsapp_log(&msg_log).await?.is_none());
        assert!(
            store
                .move_sms_log_status("sms-1", Some("Sending"), "Sent", None, None)
                .await?
        );
        assert!(store.find_server_telegram_bot_token().await?.is_none());
        assert!(store.find_server_whatsapp_credentials().await?.is_none());
        assert!(store
            .find_workspace_auth_token("proj", "Slack")
            .await?
            .is_none());
        assert!(store
            .list_call_sms_configs_by_provider(Some("proj"), "Telnyx")
            .await?
            .is_empty());
        assert!(store
            .find_sms_log_by_provider_message_id("ext-1")
            .await?
            .is_none());
        assert!(store
            .find_call_log_by_provider_call_id("call-1")
            .await?
            .is_none());
        assert!(store.find_call_log_call_data("call-1").await?.is_none());
        store
            .set_sms_log_provider_message_id("sms-1", "ext-1")
            .await?;
        store
            .set_call_log_provider_call_id("call-1", "ext-2")
            .await?;
        store.set_sms_log_cost("sms-1", 10).await?;
        store.set_call_log_cost("call-1", 25).await?;
        assert!(store
            .load_server_telephony_config()
            .await?
            .twilio_credentials(false)
            .is_none());
        assert!(store
            .load_global_telegram_config()
            .await?
            .bot_token
            .is_none());
        store
            .save_global_telegram_config(Some("tok"), Some("bot"), Some("sec"), Some(true))
            .await?;
        assert!(store
            .load_global_whatsapp_config()
            .await?
            .access_token
            .is_none());
        assert!(store.save_global_whatsapp_config(&wa_cfg).await.is_err());
        assert!(store
            .load_global_email_event_secrets()
            .await?
            .sns_allowed_topic_arns
            .is_empty());
        assert!(matches!(
            store
                .claim_telegram_verification_code("code", "123", 15)
                .await?,
            TelegramVerificationOutcome::Invalid
        ));
        assert!(!store.has_active_project_membership("p", "u").await?);
        let claimed = ClaimedTelegramRow {
            id: "r1".to_owned(),
            project_id: "p".to_owned(),
            user_id: "u".to_owned(),
        };
        assert_eq!(
            store
                .add_default_telegram_notification_rules(&claimed)
                .await?,
            0
        );
        assert!(
            !store
                .record_on_call_timeline_provider_report("tl-1", "Delivered", "ok")
                .await?
        );
        assert!(!store.is_on_call_timeline_acknowledged("tl-1").await?);
        assert!(!store.apply_on_call_keypad_digit("tl-1", "1").await?);
        assert_eq!(
            store
                .record_email_delivery_event(
                    "sendgrid",
                    EmailDeliveryEventKind::Delivered,
                    &["m1".to_owned()],
                    Some("a@example.com"),
                    None,
                    None,
                )
                .await?,
            0
        );
        store
            .record_server_sending_health(&ServerSendingOutcome::success(ServerSendingChannel::Sms))
            .await?;
        store
            .record_project_call_sms_sending_health(
                "p",
                "c",
                &ProjectSendingOutcome {
                    project_id: Uuid::new_v4(),
                    sender_type: ProjectSenderType::CallSmsConfig,
                    sender_id: Uuid::new_v4(),
                    part: ProjectSendingPart::Sms,
                    succeeded: true,
                    failure_reason: None,
                    error_code: None,
                    at: Utc::now(),
                },
            )
            .await?;
        assert_eq!(store.deactivate_push_device("tok").await?, 0);
        assert!(store.load_or_create_vapid_keys().await?.is_none());
        assert!(store.pg_pool().is_none());
        assert!(store.pg_service().is_none());
        Ok(())
    }
}
