//! Where a person can be told of something: the methods of theirs that their setting for the
//! event switches on.

use super::{NotificationChannelsScope, SendUserNotificationRequest};
use ou_notifications::custom_channel::CustomChannelPerson;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

/// A person's methods for one notice. They are read before any of it is sent: a read that fails
/// sends nothing, so the whole notice can be tried again, and a person whose methods cannot be
/// read is never taken for one who has none.
#[derive(Default)]
pub(super) struct NoticeMethods {
    pub(super) emails: Vec<String>,
    pub(super) sms_phones: Vec<String>,
    pub(super) call_phones: Vec<String>,
    /// Token, kind and name of each device.
    pub(super) devices: Vec<(String, String, Option<String>)>,
    pub(super) whatsapp_phones: Vec<String>,
    pub(super) telegram_chats: Vec<String>,
    pub(super) slack_users: Vec<String>,
    pub(super) teams_users: Vec<String>,
    pub(super) mattermost_users: Vec<String>,
    /// Address and secret of each webhook, as they are stored.
    pub(super) webhooks: Vec<(String, Option<String>)>,
    pub(super) custom_channels: Option<CustomChannels>,
}

/// The server's custom channels, and what a message to them names.
pub(super) struct CustomChannels {
    pub(super) rows: Vec<PgRow>,
    pub(super) project_name: String,
    pub(super) person: CustomChannelPerson,
}

impl NoticeMethods {
    /// Reads what `setting` switches on of the channels `req` goes to.
    pub(super) async fn read(
        pool: &PgPool,
        req: &SendUserNotificationRequest,
        setting: &PgRow,
        custom_channels_are_active: bool,
    ) -> Result<Self, sqlx::Error> {
        let is_on = |column: &str| setting.try_get::<bool, _>(column).unwrap_or(false);
        let mut methods = Self::default();
        if req.channels != NotificationChannelsScope::ChatOnly {
            if is_on("alertByEmail") {
                methods.emails = addresses(
                    pool,
                    req,
                    r#"SELECT "email" FROM "UserEmail"
                       WHERE "projectId" = $1 AND "userId" = $2
                         AND "isVerified" = TRUE AND "deletedAt" IS NULL
                       ORDER BY "createdAt" ASC"#,
                )
                .await?;
            }
            if is_on("alertBySMS") {
                methods.sms_phones = addresses(
                    pool,
                    req,
                    r#"SELECT "phone" FROM "UserSMS"
                       WHERE "projectId" = $1 AND "userId" = $2
                         AND "isVerified" = TRUE AND "deletedAt" IS NULL
                       ORDER BY "createdAt" ASC"#,
                )
                .await?;
            }
            if is_on("alertByCall") {
                methods.call_phones = addresses(
                    pool,
                    req,
                    r#"SELECT "phone" FROM "UserCall"
                       WHERE "projectId" = $1 AND "userId" = $2
                         AND "isVerified" = TRUE AND "deletedAt" IS NULL
                       ORDER BY "createdAt" ASC"#,
                )
                .await?;
            }
            if is_on("alertByPush") {
                methods.devices = sqlx::query_as(
                    r#"SELECT "deviceToken", "deviceType", "deviceName" FROM "UserPush"
                       WHERE "projectId" = $1 AND "userId" = $2
                         AND "isVerified" = TRUE AND "deletedAt" IS NULL
                       ORDER BY "createdAt" ASC"#,
                )
                .bind(req.project_id)
                .bind(req.user_id)
                .fetch_all(pool)
                .await?;
            }
            // Only what has a template that Meta approved goes to WhatsApp.
            if is_on("alertByWhatsApp") && req.whatsapp.is_some() {
                methods.whatsapp_phones = addresses(
                    pool,
                    req,
                    r#"SELECT "phone" FROM "UserWhatsApp"
                       WHERE "projectId" = $1 AND "userId" = $2
                         AND "isVerified" = TRUE AND "deletedAt" IS NULL
                       ORDER BY "createdAt" ASC"#,
                )
                .await?;
            }
            if is_on("alertByTelegram") {
                methods.telegram_chats = addresses(
                    pool,
                    req,
                    r#"SELECT "telegramChatId" FROM "UserTelegram"
                       WHERE "projectId" = $1 AND "userId" = $2
                         AND "isVerified" = TRUE AND "deletedAt" IS NULL
                         AND "telegramChatId" IS NOT NULL"#,
                )
                .await?;
            }
            // A webhook needs no check of whose it is: each is eligible.
            if is_on("alertByWebhook") {
                methods.webhooks = sqlx::query_as(
                    r#"SELECT "webhookUrl", "secret" FROM "UserWebhook"
                       WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(req.project_id)
                .bind(req.user_id)
                .fetch_all(pool)
                .await?;
            }
            // None while custom channels are not active (`getChannelsThatAreOn`).
            if is_on("alertByCustomChannel") && custom_channels_are_active {
                methods.custom_channels = Some(custom_channels(pool, req).await?);
            }
        }
        if req.channels != NotificationChannelsScope::AllButChat {
            if is_on("alertBySlack") {
                methods.slack_users = addresses(
                    pool,
                    req,
                    r#"SELECT "slackUserId" FROM "UserSlack"
                       WHERE "projectId" = $1 AND "userId" = $2
                         AND "isVerified" = TRUE AND "deletedAt" IS NULL
                         AND "slackUserId" IS NOT NULL"#,
                )
                .await?;
            }
            if is_on("alertByMicrosoftTeams") {
                methods.teams_users = addresses(
                    pool,
                    req,
                    r#"SELECT "microsoftTeamsUserId" FROM "UserMicrosoftTeams"
                       WHERE "projectId" = $1 AND "userId" = $2
                         AND "isVerified" = TRUE AND "deletedAt" IS NULL
                         AND "microsoftTeamsUserId" IS NOT NULL"#,
                )
                .await?;
            }
            if is_on("alertByMattermost") {
                methods.mattermost_users = addresses(
                    pool,
                    req,
                    r#"SELECT "mattermostUserId" FROM "UserMattermost"
                       WHERE "projectId" = $1 AND "userId" = $2
                         AND "isVerified" = TRUE AND "deletedAt" IS NULL
                         AND "mattermostUserId" IS NOT NULL"#,
                )
                .await?;
            }
        }
        Ok(methods)
    }
}

/// The addresses `sql` finds for the project and the person of `req`.
async fn addresses(
    pool: &PgPool,
    req: &SendUserNotificationRequest,
    sql: &'static str,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(sql)
        .bind(req.project_id)
        .bind(req.user_id)
        .fetch_all(pool)
        .await
}

async fn custom_channels(
    pool: &PgPool,
    req: &SendUserNotificationRequest,
) -> Result<CustomChannels, sqlx::Error> {
    let rows = sqlx::query(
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
    .await?;
    let project_name: Option<String> = sqlx::query_scalar(
        r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(req.project_id)
    .fetch_optional(pool)
    .await?;
    let user: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(req.user_id)
    .fetch_optional(pool)
    .await?;
    let (name, email) = user.unwrap_or_default();
    Ok(CustomChannels {
        rows,
        project_name: project_name.unwrap_or_default(),
        person: CustomChannelPerson {
            id: req.user_id.to_string(),
            name: name.unwrap_or_default(),
            email: email.unwrap_or_default(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::super::{
        ChannelDispatcher, NotificationAbout, UserNotificationService, UserWhatsAppPayload,
        EVENT_INCIDENT_REMINDER,
    };
    use super::*;
    use crate::executors::owner_notifications::{
        start_telling_owner, DeliveryRowParams, OwnerDeliveryOutcome,
    };
    use crate::owner_dispatch::OwnerNotificationKind;
    use crate::test_helpers::{capture_mail_service, seed_row, unreachable_pg_pool};
    use chrono::Utc;
    use ou_config::EnvSource;
    use ou_db_pg::enterprise_features::EnterpriseFeatures;
    use ou_notifications::email_templates::EmailEnvelope;
    use serde_json::json;
    use sqlx::postgres::PgPoolOptions;
    use std::collections::HashMap;
    use std::sync::Arc;
    use uuid::Uuid;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// Each kind of method: the switch of a setting for it, and the table it is in.
    const KINDS: [(&str, &str); 11] = [
        ("alertByEmail", "UserEmail"),
        ("alertBySMS", "UserSMS"),
        ("alertByCall", "UserCall"),
        ("alertByPush", "UserPush"),
        ("alertByWhatsApp", "UserWhatsApp"),
        ("alertByTelegram", "UserTelegram"),
        ("alertBySlack", "UserSlack"),
        ("alertByMicrosoftTeams", "UserMicrosoftTeams"),
        ("alertByMattermost", "UserMattermost"),
        ("alertByWebhook", "UserWebhook"),
        ("alertByCustomChannel", "CustomNotificationChannel"),
    ];

    #[derive(Debug)]
    struct Licensed;

    impl EnterpriseFeatures for Licensed {
        fn is_feature_active(&self, _feature: &str) -> bool {
            true
        }
    }

    /// Ada, who is told of incidents by email and by what `switch` switches on.
    async fn ada(pool: &PgPool, project: &str, switch: &str) -> TestResult<Uuid> {
        let ada = seed_row(
            pool,
            project,
            "User",
            json!({ "name": "Ada Lovelace", "email": format!("{switch}@example.com") }),
        )
        .await?;
        let team = seed_row(pool, project, "Team", json!({ "name": "SRE" })).await?;
        seed_row(
            pool,
            project,
            "TeamMember",
            json!({ "teamId": team, "userId": ada, "hasAcceptedInvitation": true }),
        )
        .await?;
        seed_row(
            pool,
            project,
            "UserEmail",
            json!({ "userId": ada, "email": format!("{switch}@example.com"), "verificationCode": "1", "isVerified": true }),
        )
        .await?;
        seed_row(
            pool,
            project,
            "UserNotificationSetting",
            json!({ "userId": ada, "eventType": EVENT_INCIDENT_REMINDER, "alertByEmail": true, switch: true }),
        )
        .await?;
        Ok(Uuid::parse_str(&ada)?)
    }

    fn reminder(project_id: Uuid, user_id: Uuid) -> SendUserNotificationRequest {
        SendUserNotificationRequest {
            project_id,
            user_id,
            event_type: EVENT_INCIDENT_REMINDER.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: "Checkout down".to_string(),
                is_subject_literal: true,
                body: Some("<p>Checkout down</p>".to_string()),
                ..EmailEnvelope::default()
            },
            sms_message: "Checkout down".to_string(),
            call_message: "Checkout down".to_string(),
            push_title: "Checkout down".to_string(),
            push_body: "Checkout down".to_string(),
            push_url: None,
            whatsapp: Some(UserWhatsAppPayload {
                template_key: "oneuptime_incident_reminder_owner_notification".to_string(),
                body_template: "Checkout down".to_string(),
                var_order: Vec::new(),
                vars: HashMap::new(),
                preview_text: "Checkout down".to_string(),
            }),
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout::default(),
        }
    }

    /// Tells an owner `request`, and waits until she is told or cannot be told.
    async fn tell(
        pool: &PgPool,
        notices: &UserNotificationService,
        params: &DeliveryRowParams,
        request: &SendUserNotificationRequest,
    ) -> TestResult<OwnerDeliveryOutcome> {
        match start_telling_owner(pool, notices, params, request).await {
            Ok(settled) => Ok(settled.await?),
            Err(outcome) => Ok(outcome),
        }
    }

    /// Whichever of her methods cannot be read, an owner is told of nothing for now, the notice
    /// is kept as one to send, and she is told once it can be read.
    #[tokio::test]
    async fn an_owner_whose_methods_cannot_be_read_is_told_once_they_can() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = seed_row(&pool, "", "Project", json!({ "name": "Acme" })).await?;
        let project_id = Uuid::parse_str(&project)?;
        // A statement of the notices that names a column of a table in this schema fails.
        sqlx::raw_sql("CREATE SCHEMA away").execute(&pool).await?;
        let looks_there_first = pool
            .connect_options()
            .as_ref()
            .clone()
            .options([("search_path", "away,public")])
            .statement_cache_capacity(0);
        let (mail, sent) = capture_mail_service(&pool, false);
        let notices = UserNotificationService::new(
            ChannelDispatcher::new(
                PgPoolOptions::new()
                    .max_connections(2)
                    .connect_lazy_with(looks_there_first),
                Some(mail),
                &EnvSource::new(),
                false,
                "https://oneuptime.example.com",
            )
            .with_enterprise_features(Arc::new(Licensed)),
        );
        let status_of = async |row: Option<Uuid>| -> TestResult<String> {
            Ok(sqlx::query_scalar(
                r#"SELECT "status" FROM "OwnerNotificationDelivery" WHERE "_id" = $1"#,
            )
            .bind(row)
            .fetch_one(&pool)
            .await?)
        };

        for (switch, table) in KINDS {
            let ada = ada(&pool, &project, switch).await?;
            let request = reminder(project_id, ada);
            let params = DeliveryRowParams {
                project_id,
                kind: OwnerNotificationKind::IncidentReminder.as_str(),
                resource_id: Uuid::new_v4(),
                event_id: Uuid::new_v4(),
                occurrence: 1,
                user_id: ada,
                is_project_owner: false,
                writes_feed: false,
                now: Utc::now(),
            };

            let run = |sql: String| sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&pool);
            run(format!(r#"CREATE TABLE away."{table}" ()"#)).await?;
            let failed = tell(&pool, &notices, &params, &request).await?;
            let OwnerDeliveryOutcome::TransportFailed(row) = failed else {
                return Err(format!("{table}: {failed:?}").into());
            };
            assert_eq!(status_of(row).await?, "Pending", "{table}");
            assert!(sent.lock().await.is_empty(), "{table}");
            run(format!(r#"DROP TABLE away."{table}""#)).await?;

            assert_eq!(
                tell(&pool, &notices, &params, &request).await?,
                OwnerDeliveryOutcome::Delivered(row),
                "{table}"
            );
            assert_eq!(status_of(row).await?, "Sent", "{table}");
            let emails = std::mem::take(&mut *sent.lock().await);
            assert_eq!(emails.len(), 1, "{table}: {emails:?}");

            // Whether she was told already cannot be read: she is not told twice.
            assert_eq!(
                tell(&unreachable_pg_pool()?, &notices, &params, &request).await?,
                OwnerDeliveryOutcome::TransportFailed(None),
                "{table}"
            );
            assert!(sent.lock().await.is_empty(), "{table}");
        }
        Ok(())
    }
}
