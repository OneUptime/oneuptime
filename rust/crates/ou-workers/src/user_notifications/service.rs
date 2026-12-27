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
    /// The language it is written in, which a kept message is drawn again in; English for none.
    pub language: Option<String>,
}

/// Extra delivery options for [`UserNotificationService::send_user_notification_with_options`].
#[derive(Debug, Clone, Default)]
pub struct UserNotificationDeliveryOptions {
    /// Never hold emails back for a rollup, nor count them towards one (`forceImmediate`): for a
    /// message that is urgent although its event type can be rolled up, such as a critical
    /// security case's. An event type that cannot wait needs no asking
    /// (`ou_notifications::rollup_category::NEVER_ROLLED_UP_EVENT_TYPES`).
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
                   "alertByCustomChannel", "createdByActorType"
               ) VALUES (
                   $1, NOW(), NOW(), 1,
                   $2, $3, $4,
                   TRUE, $5, $6, $7,
                   $8, $9, $10,
                   $11, $12, $13,
                   $14, 'System'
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
                   "alertByCustomChannel", "createdByActorType"
               )
               SELECT $1, NOW(), NOW(), 1,
                      $2, $3, $4::text,
                      TRUE, FALSE, FALSE, TRUE,
                      FALSE, FALSE, FALSE,
                      FALSE, FALSE, FALSE,
                      FALSE, 'System'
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
    #[cfg(any(test, feature = "testkit"))]
    pub async fn send_user_notification(
        &self,
        req: &SendUserNotificationRequest,
    ) -> Result<SendUserNotificationSummary, sqlx::Error> {
        self.send_user_notification_with_options(req, &UserNotificationDeliveryOptions::default())
            .await
    }

    /// [`Self::send_user_notification`], with `attachments` on each of its
    /// emails. An email with an attachment is sent at once, never held back
    /// for a rollup, whose rows have no room for a file.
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
                   "alertByCustomChannel", "createdByActorType"
               )
               SELECT $1, NOW(), NOW(), 1,
                      $2, $3, $4::text,
                      TRUE, FALSE, FALSE, FALSE,
                      FALSE, FALSE, FALSE,
                      FALSE, FALSE, FALSE,
                      FALSE, 'System'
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
    if let Some((kind, id)) = record_of(about) {
        data.insert("entityType".to_owned(), kind.to_owned());
        data.insert("entityId".to_owned(), id.to_string());
    }
    data
}

/// The record a notice is about, and what a push's data calls its kind.
fn record_of(about: &NotificationAbout) -> Option<(&'static str, Uuid)> {
    [
        ("Incident", about.incident_id),
        ("Alert", about.alert_id),
        ("IncidentEpisode", about.incident_episode_id),
        ("AlertEpisode", about.alert_episode_id),
        ("ScheduledMaintenance", about.scheduled_maintenance_id),
        ("Monitor", about.monitor_id),
        ("StatusPageAnnouncement", about.status_page_announcement_id),
        ("StatusPage", about.status_page_id),
    ]
    .into_iter()
    .find_map(|(kind, id)| Some((kind, id?)))
}

/// What a browser tells the push of a notice by: it shows one in the place of the last one with
/// the same tag. So the tag says of what kind the notice is - its `own` tag, else its event - and
/// what it is about: the record its `data` or `about` names, else the page it opens. News of one
/// record never takes away what was said of another.
pub(super) fn push_tag(
    own: Option<String>,
    req: &SendUserNotificationRequest,
    about: &NotificationAbout,
    data: &BTreeMap<String, String>,
) -> String {
    let kind = own.unwrap_or_else(|| req.event_type.clone());
    if ends_with_an_id(&kind) {
        return kind;
    }
    let record = data.get("entityId").cloned();
    let record = record.or_else(|| record_of(about).map(|(_, id)| id.to_string()));
    match record.or_else(|| req.push_url.clone()) {
        Some(record) => format!("{kind}-{record}"),
        None => kind,
    }
}

/// Whether `tag` names its record itself, as "runner-status-changed-{id}" does.
fn ends_with_an_id(tag: &str) -> bool {
    const ID_LENGTH: usize = 36;
    let id = tag
        .len()
        .checked_sub(ID_LENGTH)
        .and_then(|at| tag.get(at..));
    id.is_some_and(|id| Uuid::parse_str(id).is_ok())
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

    const RECORD: Uuid = Uuid::from_u128(7);

    /// A notice whose builder says no more of it than `vars`.
    fn notice_with(vars: Map<String, Value>) -> SendUserNotificationRequest {
        SendUserNotificationRequest {
            project_id: Uuid::from_u128(1),
            user_id: Uuid::from_u128(2),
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
        }
    }

    /// Each kind of record a notice can be about, by the name a push's data gives it.
    fn about_each_kind(id: Uuid) -> [(&'static str, NotificationAbout); 8] {
        let about = |set: fn(&mut NotificationAbout) -> &mut Option<Uuid>| {
            let mut about = NotificationAbout::default();
            *set(&mut about) = Some(id);
            about
        };
        [
            ("Incident", about(|about| &mut about.incident_id)),
            ("Alert", about(|about| &mut about.alert_id)),
            (
                "IncidentEpisode",
                about(|about| &mut about.incident_episode_id),
            ),
            ("AlertEpisode", about(|about| &mut about.alert_episode_id)),
            (
                "ScheduledMaintenance",
                about(|about| &mut about.scheduled_maintenance_id),
            ),
            ("Monitor", about(|about| &mut about.monitor_id)),
            (
                "StatusPageAnnouncement",
                about(|about| &mut about.status_page_announcement_id),
            ),
            ("StatusPage", about(|about| &mut about.status_page_id)),
        ]
    }

    #[test]
    fn derive_push_entity_data_covers_own_vars_explicit_vars_and_all_about_entities() {
        // 1. Explicit PUSH_DATA_VAR passthrough
        let mut own_vars = Map::new();
        own_vars.insert(
            crate::owner_words::PUSH_DATA_VAR.to_string(),
            json!({ "customKey": "customVal", "ignoredNum": 42 }),
        );
        let own = derive_push_entity_data(&notice_with(own_vars), &NotificationAbout::default());
        assert_eq!(own.get("customKey").map(String::as_str), Some("customVal"));
        assert!(!own.contains_key("ignoredNum"));

        // 2. pushEntityType + pushEntityId
        let mut exp_vars = Map::new();
        exp_vars.insert("pushEntityType".to_string(), json!("ExceptionInstance"));
        exp_vars.insert("pushEntityId".to_string(), json!("exc-1"));
        let exp = derive_push_entity_data(&notice_with(exp_vars), &NotificationAbout::default());
        assert_eq!(
            exp.get("entityType").map(String::as_str),
            Some("ExceptionInstance")
        );
        assert_eq!(exp.get("entityId").map(String::as_str), Some("exc-1"));

        // 3. All 8 NotificationAbout entity arms
        for (expected_type, about) in about_each_kind(RECORD) {
            let data = derive_push_entity_data(&notice_with(Map::new()), &about);
            assert_eq!(
                data.get("entityType").map(String::as_str),
                Some(expected_type)
            );
            assert_eq!(data.get("entityId"), Some(&RECORD.to_string()));
        }
    }

    /// The tag that the push of `req` about `about` is sent with.
    fn tag_of(
        own: Option<&str>,
        req: &SendUserNotificationRequest,
        about: &NotificationAbout,
    ) -> String {
        let data = derive_push_entity_data(req, about);
        push_tag(own.map(str::to_string), req, about, &data)
    }

    /// What it names it by: its record's id for a record of any kind, whether its builder gives
    /// the push data of its own or not.
    #[test]
    fn the_tag_of_a_push_names_the_record_it_is_about() {
        let plain = notice_with(Map::new());
        let event = &plain.event_type;
        for (kind, about) in about_each_kind(RECORD) {
            for (own, says) in [
                (None, event.as_str()),
                (Some("monitor-status"), "monitor-status"),
            ] {
                assert_eq!(
                    tag_of(own, &plain, &about),
                    format!("{says}-{RECORD}"),
                    "{kind}"
                );
            }
            // Data that says no more than what happened leaves it to what the notice is about.
            let mut vars = Map::new();
            vars.insert(
                crate::owner_words::PUSH_DATA_VAR.to_string(),
                json!({ "type": "owner-added" }),
            );
            let tag = tag_of(Some("owner-added"), &notice_with(vars), &about);
            assert_eq!(tag, format!("owner-added-{RECORD}"), "{kind}");
        }

        let mut vars = Map::new();
        vars.insert(
            crate::owner_words::PUSH_DATA_VAR.to_string(),
            json!({ "type": "alert-created", "entityType": "Alert", "entityId": RECORD }),
        );
        let (_, another) = &about_each_kind(Uuid::from_u128(8))[0];
        let tag = tag_of(Some("alert-created"), &notice_with(vars), another);
        assert_eq!(tag, format!("alert-created-{RECORD}"));
    }

    /// One without a record is told by the page it opens; one that names its record already is
    /// left as it is.
    #[test]
    fn a_push_about_no_known_record_goes_by_its_own_id_or_its_page() {
        let nothing = NotificationAbout::default();
        let mut req = notice_with(Map::new());
        assert_eq!(tag_of(Some("missed-call"), &req, &nothing), "missed-call");
        assert_eq!(tag_of(None, &req, &nothing), req.event_type);

        req.push_url = Some("https://oneuptime.example.com/dashboard/logs/1".to_string());
        assert_eq!(
            tag_of(Some("missed-call"), &req, &nothing),
            "missed-call-https://oneuptime.example.com/dashboard/logs/1"
        );

        let own = format!("runner-status-changed-{RECORD}");
        let (_, about) = &about_each_kind(Uuid::from_u128(8))[0];
        assert_eq!(tag_of(Some(&own), &req, about), own);
        // Neither the end of a word nor a letter of more than one byte is taken for an id.
        for no_id in [
            "a".repeat(40),
            format!("{}a", "ä".repeat(30)),
            String::new(),
        ] {
            assert!(!ends_with_an_id(&no_id), "{no_id}");
        }
    }
}
