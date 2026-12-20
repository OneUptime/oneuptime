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
use serde_json::json;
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
