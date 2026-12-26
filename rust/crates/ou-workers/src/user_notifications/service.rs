//! High-level `UserNotificationService` dispatching across enabled user notification channels.

use super::methods::NoticeMethods;
use super::notice::{Notice, NoticeOnItsWay};
use super::*;
use crate::executors::support::ExecutorDeps;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_notifications::email::EmailFileAttachment;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::workspace_bot_posts::MattermostDirectMessage;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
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

/// A direct message with buttons, as each workspace takes it (e.g. a playbook step's approval).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceDirectMessageBlocks {
    /// Slack Block Kit JSON blocks.
    pub slack_blocks: Vec<Value>,
    /// Microsoft Teams Adaptive Card JSON.
    pub teams_card: Value,
    /// The message in Mattermost. Without it, Mattermost is sent the text alone, which is not
    /// kept.
    pub mattermost: Option<MattermostDirectMessage>,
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
    /// The direct message with buttons sent in place of the text alone.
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
        let on_its_way = self
            .start_user_notification_with_options(req, options)
            .await?;
        Ok(on_its_way.ended().outside().await)
    }

    /// Tells `req` to its person behind whoever asks for it, by every method they have switched
    /// on at the same time: a provider that does not answer holds up neither the others nor
    /// whoever tells them. What they have switched on is read first; when it cannot be read,
    /// nothing is sent.
    pub async fn start_user_notification(
        &self,
        req: &SendUserNotificationRequest,
    ) -> Result<NoticeOnItsWay, sqlx::Error> {
        self.start_user_notification_with_options(req, &UserNotificationDeliveryOptions::default())
            .await
    }

    /// [`Self::start_user_notification`] for each of `messages`. One that fails keeps none of the
    /// others from their people; the first failure is the answer.
    pub(crate) async fn start_each(
        &self,
        messages: &[SendUserNotificationRequest],
    ) -> Result<(), sqlx::Error> {
        let mut started = Ok(());
        for message in messages {
            if let Err(error) = self.start_user_notification(message).await {
                started = started.and(Err(error));
            }
        }
        started
    }

    /// [`Self::start_user_notification`] with full delivery options.
    pub async fn start_user_notification_with_options(
        &self,
        req: &SendUserNotificationRequest,
        options: &UserNotificationDeliveryOptions,
    ) -> Result<NoticeOnItsWay, sqlx::Error> {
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
            return Ok(NoticeOnItsWay::default());
        };
        let active = self.dispatcher.custom_channels_are_active();
        let methods = NoticeMethods::read(pool, req, &setting, active).await?;
        let notice = Notice {
            dispatcher: self.dispatcher.clone(),
            req: req.clone(),
            about: NotificationAbout {
                project_id: Some(req.project_id),
                user_id: Some(req.user_id),
                ..req.about.clone()
            },
            options: options.clone(),
        };
        Ok(NoticeOnItsWay::start(notice, methods))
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
}

/// Derives push notification navigation metadata (`entityType`, `entityId`, `projectId`)
/// from `req.email_envelope.vars` or `about` (`#14422` Finding 2).
pub(super) fn derive_push_entity_data(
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

/// What a person's own webhook receives of a notification that is no page
/// (`UserNotificationSettingService.sendUserNotification`): what happened, in short, and the ids
/// of what it is about.
pub(super) fn webhook_summary(
    req: &SendUserNotificationRequest,
    about: &NotificationAbout,
    now: DateTime<Utc>,
) -> Value {
    let mut summary = Map::from_iter([
        ("eventType".to_string(), json!(req.event_type)),
        (
            "timestamp".to_string(),
            json!(now.to_rfc3339_opts(SecondsFormat::Millis, true)),
        ),
        ("projectId".to_string(), json!(req.project_id)),
        ("userId".to_string(), json!(req.user_id)),
        ("subject".to_string(), json!(req.email_envelope.subject)),
        ("message".to_string(), json!(req.sms_message)),
    ]);
    let ids = [
        ("incidentId", about.incident_id),
        ("alertId", about.alert_id),
        ("incidentEpisodeId", about.incident_episode_id),
        ("alertEpisodeId", about.alert_episode_id),
        ("monitorId", about.monitor_id),
        ("scheduledMaintenanceId", about.scheduled_maintenance_id),
        ("statusPageId", about.status_page_id),
        (
            "statusPageAnnouncementId",
            about.status_page_announcement_id,
        ),
        ("securityCaseId", about.security_case_id),
        ("onCallPolicyId", about.on_call_duty_policy_id),
        (
            "onCallPolicyEscalationRuleId",
            about.on_call_duty_policy_escalation_rule_id,
        ),
    ];
    for (key, id) in ids {
        if let Some(id) = id {
            summary.insert(key.to_string(), json!(id));
        }
    }
    Value::Object(summary)
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use serde_json::{json, Map};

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
