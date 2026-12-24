//! High-level `UserNotificationService` dispatching across enabled user notification channels.

use crate::executors::support::ExecutorDeps;
use chrono::Utc;
use ou_delivery_ledger::{
    CustomChannelIdentity, DeliveryChannel, DeliveryDispatch, DeliveryProvider,
};
use ou_notifications::custom_channel::{
    build_custom_channel_notification_payload, build_personal_webhook_payload,
    record_custom_channel_health, send_custom_channel, CustomChannelNotificationInput,
    CustomChannelPerson, CustomChannelReference, PersonalWebhookRecord,
};
use ou_notifications::email::EmailFileAttachment;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::{ExpoPlatform, ExpoPushTarget, PushDeliveryLevel};
// A project's paid messaging - its channel switches, its balance and what each message costs -
// which the Notification service's internal send routes and the workflows check too.
use super::*;
use ou_notifications::telephony_config::{
    fit_notification_sms_for_sending, record_or_defer_owner_email, EmailRollupDecision,
};
use ou_notifications::voice_sms::TwimlStep;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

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

        if allow_non_chat {
            self.deliver_user_email_notifications(
                req,
                &setting,
                &about,
                attachments,
                at_once,
                &mut summary,
            )
            .await;
            self.deliver_user_sms_and_call_notifications(req, &setting, &about, &mut summary)
                .await;
            self.deliver_user_push_whatsapp_telegram_notifications(
                req,
                &setting,
                &about,
                &mut summary,
            )
            .await;
        }

        if allow_chat {
            self.deliver_user_workspace_chat_notifications(
                req,
                &setting,
                &about,
                options.workspace_dm_blocks.as_ref(),
                &mut summary,
            )
            .await;
        }

        if allow_non_chat {
            self.deliver_user_webhook_notifications(req, &setting, &about, &mut summary)
                .await;
            self.deliver_user_custom_channel_notifications(req, &setting, &about, &mut summary)
                .await;
        }

        Ok(summary)
    }

    fn record_summary_outcome(
        summary: &mut SendUserNotificationSummary,
        out: &ChannelDeliveryOutcome,
    ) {
        summary.attempted = summary.attempted.saturating_add(1);
        if out.sent {
            summary.succeeded = summary.succeeded.saturating_add(1);
        } else {
            summary.failed = summary.failed.saturating_add(1);
        }
    }

    async fn deliver_user_email_notifications(
        &self,
        req: &SendUserNotificationRequest,
        setting: &sqlx::postgres::PgRow,
        about: &NotificationAbout,
        attachments: &[EmailFileAttachment],
        at_once: bool,
        summary: &mut SendUserNotificationSummary,
    ) {
        // 1. Email (with EmailRollupWriter burst bundling for eligible owner notices, #14422 Finding 4)
        if !setting.try_get::<bool, _>("alertByEmail").unwrap_or(false) {
            return;
        }
        let pool = self.dispatcher.pool();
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
                Self::record_summary_outcome(
                    summary,
                    &ChannelDeliveryOutcome {
                        sent: true,
                        log_status: "Deferred".to_string(),
                        status_message: "Deferred to email rollup.".to_string(),
                        provider_id: None,
                        cost_cents: 0,
                    },
                );
                continue;
            }

            let out = self
                .dispatcher
                .send_email_with_attachments(&to_email, env, attachments.to_vec(), about, None)
                .await;
            Self::record_summary_outcome(summary, &out);
        }
    }

    async fn deliver_user_sms_and_call_notifications(
        &self,
        req: &SendUserNotificationRequest,
        setting: &sqlx::postgres::PgRow,
        about: &NotificationAbout,
        summary: &mut SendUserNotificationSummary,
    ) {
        let pool = self.dispatcher.pool();
        // 2. SMS (shortened via GSM-7 NotificationSms to keep long owner texts within SMS budget, #14422 Finding 4)
        if setting.try_get::<bool, _>("alertBySMS").unwrap_or(false) {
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
                let out = self.dispatcher.send_sms(&phone, &fitted_sms, about).await;
                Self::record_summary_outcome(summary, &out);
            }
        }

        // 3. Call
        if setting.try_get::<bool, _>("alertByCall").unwrap_or(false) {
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
                    .make_call(&phone, &req.call_message, &steps, "en", None, about)
                    .await;
                Self::record_summary_outcome(summary, &out);
            }
        }
    }

    async fn deliver_user_push_whatsapp_telegram_notifications(
        &self,
        req: &SendUserNotificationRequest,
        setting: &sqlx::postgres::PgRow,
        about: &NotificationAbout,
        summary: &mut SendUserNotificationSummary,
    ) {
        let pool = self.dispatcher.pool();
        // 4. Push (never Critical for UserNotificationSetting; DND bypass is exclusive to on-call paging;
        //    includes entityType / entityId / projectId in data for mobile/web navigation, #14422 Finding 2)
        if setting.try_get::<bool, _>("alertByPush").unwrap_or(false) {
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
            let push_data = derive_push_entity_data(req, about);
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
                        about,
                        &push_presentation,
                    )
                    .await;
                Self::record_summary_outcome(summary, &out);
            }
        }

        // 5. WhatsApp (only when a Meta-approved template payload is provided)
        if setting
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
                            about,
                        )
                        .await;
                    Self::record_summary_outcome(summary, &out);
                }
            }
        }

        // 6. Telegram
        if setting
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
                    .send_telegram(&chat_id, &html, Some("HTML"), about)
                    .await;
                Self::record_summary_outcome(summary, &out);
            }
        }
    }

    async fn deliver_user_workspace_chat_notifications(
        &self,
        req: &SendUserNotificationRequest,
        setting: &sqlx::postgres::PgRow,
        about: &NotificationAbout,
        workspace_dm_blocks: Option<&WorkspaceDirectMessageBlocks>,
        summary: &mut SendUserNotificationSummary,
    ) {
        let pool = self.dispatcher.pool();
        // 7. Workspace Chat (Slack, Microsoft Teams, Mattermost)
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
                        workspace_dm_blocks,
                        about,
                    )
                    .await;
                Self::record_summary_outcome(summary, &out);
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
                        workspace_dm_blocks,
                        about,
                    )
                    .await;
                Self::record_summary_outcome(summary, &out);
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
                    .send_workspace_dm("Mattermost", &mm_uid, &req.push_title, &md, about)
                    .await;
                Self::record_summary_outcome(summary, &out);
            }
        }
    }

    async fn deliver_user_webhook_notifications(
        &self,
        req: &SendUserNotificationRequest,
        setting: &sqlx::postgres::PgRow,
        about: &NotificationAbout,
        summary: &mut SendUserNotificationSummary,
    ) {
        // 8. User Webhooks (no isVerified column — always eligible)
        if !setting
            .try_get::<bool, _>("alertByWebhook")
            .unwrap_or(false)
        {
            return;
        }
        let pool = self.dispatcher.pool();
        let webhooks: Vec<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT "webhookUrl", "secret" FROM "UserWebhook"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(req.project_id)
        .bind(req.user_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        let record = load_personal_webhook_record(pool, about).await;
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
        if let (Some(case_id), Some(fields)) = (about.security_case_id, payload.as_object_mut()) {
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
                    about,
                )
                .await;
            Self::record_summary_outcome(summary, &out);
        }
    }

    async fn deliver_user_custom_channel_notifications(
        &self,
        req: &SendUserNotificationRequest,
        setting: &sqlx::postgres::PgRow,
        about: &NotificationAbout,
        summary: &mut SendUserNotificationSummary,
    ) {
        // 9. Custom Notification Channels (server-scoped, HTTP + MQTT, v1 payload, deliveryHealth;
        //    NEVER writes the channel's private URL into project-visible WebhookLog — #14456 F1/F2)
        //    Nothing while custom channels are not active (Node's `getChannelsThatAreOn`,
        //    which reads none then).
        if !setting
            .try_get::<bool, _>("alertByCustomChannel")
            .unwrap_or(false)
            || !self.dispatcher.custom_channels_are_active()
        {
            return;
        }
        let pool = self.dispatcher.pool();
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
        if rows.is_empty() {
            return;
        }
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
            let identity = CustomChannelIdentity::of(cid.to_string(), Some(cfg.name.as_str()));
            let about_channel = NotificationAbout {
                custom_channel: identity.clone(),
                ..about.clone()
            };
            if let Some(refused) = self
                .dispatcher
                .refuse_for_blocked_project(DeliveryChannel::CustomChannel, &about_channel)
                .await
            {
                Self::record_summary_outcome(summary, &refused);
                continue;
            }
            let payload =
                build_custom_channel_notification_payload(&CustomChannelNotificationInput {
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
                });
            // A custom channel is the server's own (`CustomNotificationChannelDeliveryService`).
            let mut dispatch = DeliveryDispatch::start(DeliveryChannel::CustomChannel)
                .via(DeliveryProvider::CustomChannel)
                .to_custom_channel(identity)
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
            Self::record_summary_outcome(summary, &out);
        }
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
mod unit_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn derive_push_entity_data_covers_own_vars_explicit_vars_and_all_about_entities() {
        let proj = Uuid::new_v4();
        let make_req = |vars: Map<String, Value>| SendUserNotificationRequest {
            project_id: proj,
            user_id: Uuid::new_v4(),
            event_type: EVENT_INCIDENT_CREATED_OWNER.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                vars,
                ..EmailEnvelope::default()
            },
            sms_message: String::new(),
            call_message: String::new(),
            push_title: String::new(),
            push_body: String::new(),
            push_url: None,
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout::default(),
        };

        // 1. Explicit PUSH_DATA_VAR passthrough
        let mut own_vars = Map::new();
        own_vars.insert(
            crate::owner_words::PUSH_DATA_VAR.to_string(),
            json!({ "customKey": "customVal", "ignoredNum": 42 }),
        );
        let own = derive_push_entity_data(&make_req(own_vars), &NotificationAbout::default());
        assert_eq!(own.get("customKey").map(String::as_str), Some("customVal"));
        assert!(!own.contains_key("ignoredNum"));

        // 2. pushEntityType + pushEntityId
        let mut exp_vars = Map::new();
        exp_vars.insert("pushEntityType".to_string(), json!("ExceptionInstance"));
        exp_vars.insert("pushEntityId".to_string(), json!("exc-1"));
        let exp = derive_push_entity_data(&make_req(exp_vars), &NotificationAbout::default());
        assert_eq!(
            exp.get("entityType").map(String::as_str),
            Some("ExceptionInstance")
        );
        assert_eq!(exp.get("entityId").map(String::as_str), Some("exc-1"));

        // 3. All 8 NotificationAbout entity arms
        let id = Uuid::new_v4();
        let empty = make_req(Map::new());
        let cases: Vec<(NotificationAbout, &str)> = vec![
            (
                NotificationAbout {
                    incident_id: Some(id),
                    ..NotificationAbout::default()
                },
                "Incident",
            ),
            (
                NotificationAbout {
                    alert_id: Some(id),
                    ..NotificationAbout::default()
                },
                "Alert",
            ),
            (
                NotificationAbout {
                    incident_episode_id: Some(id),
                    ..NotificationAbout::default()
                },
                "IncidentEpisode",
            ),
            (
                NotificationAbout {
                    alert_episode_id: Some(id),
                    ..NotificationAbout::default()
                },
                "AlertEpisode",
            ),
            (
                NotificationAbout {
                    scheduled_maintenance_id: Some(id),
                    ..NotificationAbout::default()
                },
                "ScheduledMaintenance",
            ),
            (
                NotificationAbout {
                    monitor_id: Some(id),
                    ..NotificationAbout::default()
                },
                "Monitor",
            ),
            (
                NotificationAbout {
                    status_page_announcement_id: Some(id),
                    ..NotificationAbout::default()
                },
                "StatusPageAnnouncement",
            ),
            (
                NotificationAbout {
                    status_page_id: Some(id),
                    ..NotificationAbout::default()
                },
                "StatusPage",
            ),
        ];
        for (about, expected_type) in cases {
            let data = derive_push_entity_data(&empty, &about);
            assert_eq!(
                data.get("entityType").map(String::as_str),
                Some(expected_type)
            );
            assert_eq!(data.get("entityId"), Some(&id.to_string()));
        }
    }
}
